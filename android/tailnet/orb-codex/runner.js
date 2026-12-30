// Per-user service. No TCP listener. Only the IPC connection belongs to the editor.
process.umask(0o077);
const fs = require("node:fs"),
  net = require("node:net"),
  path = require("node:path"),
  { randomUUID: uid } = require("node:crypto");
const Client = require("./codex-client"),
  { collect } = require("./chat-events");
const db = new (require("node:sqlite").DatabaseSync)("runner.sqlite");
db.exec(`PRAGMA journal_mode=WAL;
CREATE TABLE IF NOT EXISTS projects(pid TEXT PRIMARY KEY,root TEXT,thread TEXT,paused INTEGER DEFAULT 0);
CREATE TABLE IF NOT EXISTS queue(id TEXT PRIMARY KEY,pid TEXT,data TEXT,started INTEGER DEFAULT 0);
CREATE TABLE IF NOT EXISTS messages(id TEXT PRIMARY KEY,pid TEXT,data TEXT,revision INTEGER);
CREATE INDEX IF NOT EXISTS perProject ON messages(pid,revision);
CREATE TABLE IF NOT EXISTS accepted(id TEXT PRIMARY KEY,pid TEXT);
`);
const stmt = (s) => db.prepare(s);
const project = (pid) => stmt("SELECT * FROM projects WHERE pid=?").get(pid);
const workers = new Map(),
  peers = new Set();
let revision = stmt("SELECT coalesce(max(revision),0) n FROM messages").get().n;
function tx(fn) {
  db.exec("BEGIN IMMEDIATE");
  try {
    fn();
    db.exec("COMMIT");
  } catch (e) {
    db.exec("ROLLBACK");
    throw e;
  }
}
function send(peer, data) {
  if (peer.destroyed) return;
  if (peer.writableLength > 32 * 1024 * 1024) return peer.destroy();
  return peer.write(JSON.stringify(data) + "\n");
}
function broadcast(pid, data) {
  for (const peer of peers) if (peer.pid === pid) send(peer, data);
}
function rows(pid, list) {
  const upsert = stmt(
    "INSERT INTO messages VALUES(?,?,?,?) ON CONFLICT(id) DO UPDATE SET data=excluded.data,revision=excluded.revision",
  );
  tx(() => {
    for (const r of list) upsert.run(r.id, pid, JSON.stringify(r), ++revision);
  });
  broadcast(pid, { type: "rows", rows: list, revision });
}
function pending(pid) {
  return stmt("SELECT data FROM queue WHERE pid=? AND started=0 ORDER BY rowid")
    .all(pid)
    .map((x) => JSON.parse(x.data));
}
function state(pid) {
  const job = workers.get(pid);
  return {
    type: "state",
    running: !!job,
    turn: job?.client.turn,
    thread: project(pid)?.thread,
    queue: pending(pid).map((x) => x.item),
  };
}
function notify(pid) {
  broadcast(pid, state(pid));
}
function cleanup(job) {
  if (/^\/var\/tmp\/pip-[0-9a-f-]{36}$/.test(job.temp || ""))
    fs.promises.rm(job.temp, { recursive: true, force: true }).catch(() => {});
}
const callbacks = new Map();
async function board(pid, args, permission, tool, desktop) {
  const peer = [...peers].reverse().find((x) => x.pid === pid && !x.destroyed);
  if (!peer) {
    if (tool === "pip_notes")
      return require("./project-tools").docs(
        project(pid),
        {},
        args,
        permission,
      );
    throw Error("This tool requires a connected Pip window.");
  }
  const request = uid();
  return new Promise((resolve, reject) => {
    const timer = setTimeout(
      () => done({ error: "Pip tool timed out" }),
      45000,
    );
    function done(m) {
      callbacks.delete(request);
      clearTimeout(timer);
      if (m.error) reject(Error(m.error));
      else resolve(m.result);
    }
    callbacks.set(request, { peer, done });
    send(peer, { type: "tool", request, args, permission, tool, desktop });
  });
}
function user(item, steered = false) {
  return {
    id: item.id,
    role: "user",
    text: item.text,
    files: item.files,
    steered,
  };
}
async function continueGoal(client, settings, event, remember, canContinue) {
  let lastUsage;
  let unchanged = 0;
  while (canContinue()) {
    let response;
    try {
      response = await client.call("thread/goal/get", { threadId: client.thread });
    } catch (error) {
      if (/method not found|unknown (?:method|request)|not implemented|goals? (?:is|are) disabled/i.test(error.message))
        return;
      throw error;
    }
    const goal = response?.goal;
    if (goal?.status !== "active" || !canContinue()) return;
    // Avoid a tight loop if the server reports successful turns without recording work.
    const usage = JSON.stringify([goal.createdAt, goal.tokensUsed, goal.timeUsedSeconds]);
    unchanged = usage === lastUsage ? unchanged + 1 : 0;
    if (unchanged >= 3)
      throw Error("Goal continuation stopped after three turns without recorded work. The goal is still active.");
    lastUsage = usage;
    await client.start(client.thread, settings, [{
      type: "text",
      text: "Continue working toward the active thread goal. Verify the requested outcome before marking the goal complete. If a genuine blocker prevents further progress, report it and use the goal's blocked state when applicable.",
      text_elements: [],
    }], event, remember);
  }
}

async function pump(pid) {
  const p = project(pid);
  if (!p || workers.has(pid) || p.paused) return;
  const job = pending(pid)[0];
  if (!job) return notify(pid);
  const { item, input, desktop } = job;
  const client = new Client({ id: "local" }, p.root, async (args, permission, tool, target) => {
    if (!job.orbDesktop || tool !== "pip_desktop")
      return board(pid, args, permission, tool, target);
    if (permission !== "full" || target !== desktop || !/^[a-f0-9]{64}$/.test(desktop))
      throw Error("Full access and the selected desktop are required.");
    const tools = require("./project-tools");
    const runtime = require("./runtime");
    const active = () => workers.get(pid) === running && !client.current?.stopped;
    return tools.desktop({ ...p, desktop }, {}, args, permission, active, async () => {
      const item = (await runtime.list({})).find(row => row.id === desktop);
      if (!item || !active()) throw Error("Selected desktop unavailable.");
      if (item.state !== "running") await runtime.command({}, ["start", desktop]);
      if (active()) broadcast(pid, { type: "desktop-open", desktop });
    });
  });
  const running = { client, jobs: [job] };
  workers.set(pid, running);
  stmt("UPDATE queue SET started=1 WHERE id=?").run(item.id);
  rows(pid, [user(item)]);
  notify(pid);
  const archive = async ({ data, ...f }) => {
    await fs.promises.mkdir("media/" + pid, { recursive: true });
    await fs.promises.writeFile("media/" + pid + "/" + f.id, data, {
      flag: "wx",
    });
    return { ...f, size: data.length, worker: true };
  };
  const stream = collect(
    (list) => rows(pid, list),
    archive,
    () => notify(pid),
  );
  try {
    const settings = { ...item.settings, desktop };
    const remember = async (thread) => {
      stmt("UPDATE projects SET thread=? WHERE pid=?").run(thread, pid);
      notify(pid);
    };
    await client.start(p.thread || undefined, settings, input, stream.event, remember);
    const canContinue = () => {
      const current = project(pid);
      return workers.get(pid) === running && current && !current.paused && !pending(pid).length;
    };
    await continueGoal(client, settings, stream.event, remember, canContinue);
  } catch (e) {
    running.error = e.message;
  } finally {
    await running.steering?.catch(() => {});
    await stream.finish();
    if (running.error)
      rows(pid, [{ id: uid(), role: "error", text: running.error }]);
    stmt("DELETE FROM queue WHERE pid=? AND started=1").run(pid);
    for (const j of running.jobs) cleanup(j);
    client.close();
    workers.delete(pid);
    if (!project(pid).paused && pending(pid).length) pump(pid);
    else notify(pid);
  }
}
async function handle(peer, m) {
  if (m.op === "join") {
    if (!/^[a-f0-9-]{36}$/.test(m.pid) || !path.isAbsolute(m.root))
      throw Error("Invalid project");
    stmt("INSERT OR IGNORE INTO projects(pid,root,thread) VALUES(?,?,?)").run(
      m.pid,
      m.root,
      m.thread || null,
    );
    if (project(m.pid).root !== m.root) throw Error("Project folder changed");
    // Catch up before subscribing to live events. Recheck edits made during drain.
    let since = m.revision || 0;
    const read = stmt("SELECT rowid AS n,data FROM messages WHERE pid=? AND revision>? AND revision<=? AND rowid>? ORDER BY rowid LIMIT 128");
    do {
      const end = revision;
      let cursor = 0;
      while (!peer.destroyed) {
        const batch = read.all(m.pid, since, end, cursor);
        const more = batch.length === 128;
        const ok = send(peer, {
          type: "history", rows: batch.map(x => JSON.parse(x.data)),
          revision: more ? since : end
        });
        if (!ok && !peer.destroyed) await new Promise(resolve => {
          function resume() {
            peer.off("close", resume);
            peer.off("drain", resume);
            resolve();
          }
          peer.once("close", resume);
          peer.once("drain", resume);
        });
        if (!more) break;
        cursor = batch.at(-1).n;
      }
      if (peer.destroyed) return;
      since = end;
    } while (since < revision);
    peer.pid = m.pid;
    send(peer, state(m.pid));
    return;
  }
  const pid = peer.pid;
  if (!pid) throw Error("Join a project first");
  if (m.op === "answer") {
    const cb = callbacks.get(m.request);
    if (cb?.peer === peer) cb.done(m);
    return;
  }
  if (m.op === "media") {
    if (!/^[a-f0-9-]{36}$/.test(m.id)) throw Error("Invalid preview");
    return fs.promises.readFile("media/" + pid + "/" + m.id, "base64");
  }
  if (m.op === "clear") {
    if (workers.has(pid)) throw Error("Stop the active chat first");
    pending(pid).forEach(cleanup);
    tx(() => {
      for (const name of ["projects", "accepted", "queue", "messages"])
        stmt("DELETE FROM " + name + " WHERE pid=?").run(pid);
    });
    await fs.promises.rm("media/" + pid, { recursive: true, force: true });
    return;
  }
  if (m.op === "stop") {
    stmt("UPDATE projects SET paused=1 WHERE pid=?").run(pid);
    workers.get(pid)?.client.stop();
  } else if (m.op === "resume") {
    stmt("UPDATE projects SET paused=0 WHERE pid=?").run(pid);
    pump(pid);
  } else if (m.op === "dequeue") {
    for (const j of pending(pid))
      if (m.all || j.item.id === m.id) {
        stmt("DELETE FROM queue WHERE id=? AND started=0").run(j.item.id);
        cleanup(j);
      }
  } else if (m.op === "submit") {
    const { job } = m,
      { item } = job;
    if (stmt("SELECT id FROM accepted WHERE id=?").get(item.id)) return;
    if (m.steer) {
      const current = workers.get(pid);
      if (
        !current ||
        current.steering ||
        !m.turn ||
        current.client.turn !== m.turn
      )
        throw Error("Turn changed. Draft preserved.");
      current.steering = current.client.steer(job.input, m.turn);
      try {
        await current.steering;
        current.jobs.push(job);
        rows(pid, [user(item, true)]);
        stmt("INSERT INTO accepted VALUES(?,?)").run(item.id, pid);
      } finally {
        current.steering = null;
      }
    } else {
      tx(() => {
        stmt("INSERT INTO accepted VALUES(?,?)").run(item.id, pid);
        stmt("INSERT INTO queue(id,pid,data) VALUES(?,?,?)").run(
          item.id,
          pid,
          JSON.stringify(job),
        );
        stmt("UPDATE projects SET paused=0 WHERE pid=?").run(pid);
      });
      pump(pid);
    }
  } else throw Error("Unknown operation");
  notify(pid);
}
for (const x of stmt("SELECT * FROM queue WHERE started=1").all()) {
  cleanup(JSON.parse(x.data));
  rows(x.pid, [
    {
      id: uid(),
      role: "error",
      text: "Worker restarted during this turn. Check the result before retrying.",
    },
  ]);
  stmt("DELETE FROM queue WHERE id=?").run(x.id);
}
const socket = "runner.sock";
fs.rmSync(socket, { force: true });
net
  .createServer((peer) => {
    peers.add(peer);
    peer.on("error", () => peer.destroy());
    peer.on("close", () => {
      peers.delete(peer);
      for (const cb of callbacks.values())
        if (cb.peer === peer) cb.done({ error: "Pip disconnected" });
    });
    require("node:readline")
      .createInterface({ input: peer })
      .on("error", () => peer.destroy())
      .on("line", (line) => {
        let m;
        try {
          m = JSON.parse(line);
        } catch {
          return peer.destroy();
        }
        handle(peer, m).then(
          (result) => {
            if (m.seq) send(peer, { seq: m.seq, result });
          },
          (e) => send(peer, { seq: m.seq, error: e.message }),
        );
      });
  })
  .listen(socket, () => {
    for (const { pid } of stmt("SELECT DISTINCT pid FROM queue").all())
      pump(pid);
  });
