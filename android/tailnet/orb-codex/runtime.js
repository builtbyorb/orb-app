const { execFile, spawn } = require("child_process"),
  net = require("net"),
  http = require("http"),
  crypto = require("crypto");
const image = "lscr.io/linuxserver/webtop:ubuntu-xfce",
  label = "io.pip.desktop=selkies1";
const random = () => crypto.randomBytes(24).toString("hex");
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
function command(host, args, password, progress) {
  const remote = !!host.ssh;
  const quote = (s) => "'" + s.replaceAll("'", "'\\''") + "'";
  const line =
    (password ? "read -r PASSWORD && export PASSWORD && " : "") +
    "podman " +
    args.map(quote).join(" ");
  return new Promise((resolve, reject) => {
    const child = execFile(
      remote ? "ssh" : "podman",
      remote ? [...host.ssh, line] : args,
      {
        timeout: ["run", "pull"].includes(args[0]) ? 1200000 : 30000,
        env:
          password && !remote
            ? { ...process.env, PASSWORD: password }
            : process.env,
      },
      (error, out, err) =>
        error
          ? reject(
              Error(
                (error.killed
                  ? "Podman timed out. Refresh to check the server before retrying."
                  : err
                      .trim()
                      .replace(/[a-f0-9]{48,}/gi, "…")
                      .slice(-450)) ||
                  "Podman request failed. Check Podman and SSH access.",
              ),
            )
          : resolve(out.trim()),
    );
    if (progress) {
      const seen = new Set();
      const lines = require("node:readline").createInterface({
        input: child.stderr,
        crlfDelay: Infinity,
      });
      lines.on("line", (line) => {
        const match = line.match(/Copying blob (?:sha256:)?([a-f0-9]{8,})/i);
        if (match) {
          seen.add(match[1]);
          progress(
            1,
            "Downloading image · " +
              seen.size +
              " layer" +
              (seen.size === 1 ? "" : "s") +
              " reported",
          );
        } else if (/Copying config/i.test(line))
          progress(1, "Reading image configuration");
        else if (/Writing manifest/i.test(line))
          progress(1, "Writing image manifest");
        else if (/retrying|retry in/i.test(line))
          progress(1, "Registry retry in progress");
      });
    }
    child.stdin.on("error", () => {});
    child.stdin.end(remote && password ? password + "\n" : "");
  });
}
function name(input) {
  const n = String(input || "").trim();
  if (!/^[a-zA-Z0-9][a-zA-Z0-9._ -]{0,47}$/.test(n))
    throw Error(
      "Use 1–48 letters, numbers, spaces, dots, dashes or underscores.",
    );
  return "pip-desk-" + Buffer.from(n).toString("hex");
}
async function list(host) {
  const rows = await command(host, [
    "ps",
    "-a",
    "--no-trunc",
    "--filter",
    "label=" + label,
    "--format",
    "{{.ID}} {{.Names}} {{.State}}",
  ]);
  return rows
    .split("\n")
    .flatMap((line) => {
      const m = line.match(/^([a-f0-9]{64}) pip-desk-([a-f0-9]+) (\S+)$/);
      return m
        ? [{ id: m[1], name: Buffer.from(m[2], "hex").toString(), state: m[3] }]
        : [];
    })
    .sort((a, b) => a.name.localeCompare(b.name));
}
async function limits(host, id) {
  const data = await command(host, [
    "inspect",
    "--format",
    "{{.HostConfig.CpuQuota}} {{.HostConfig.CpuPeriod}} {{.HostConfig.Memory}} {{.HostConfig.PidsLimit}}\n{{range .Config.Env}}{{println .}}{{end}}",
    id,
  ]);
  const [quota, period, bytes, pids] = data
    .split("\n")[0]
    .split(" ")
    .map(Number);
  const fps = data.match(/^SELKIES_FRAMERATE=(.*)$/m)?.[1] || "24,8-30";
  return {
    cpu: quota > 0 ? quota / (period || 100000) : 0,
    ram: bytes / 1048576,
    pids,
    fps: Number(fps.split(/[-,]/).at(-1)),
    threaded: /^SELKIES_CPU_ENCODE_THREADING=true/m.test(data),
  };
}
function flags(s, old = {}) {
  const result = [];
  for (const [k, min, max] of [
    ["cpu", 0.25, 1024],
    ["ram", 512, 1048576],
    ["pids", 256, 65536],
    ["fps", 8, 120],
  ]) {
    if (s[k] === old[k] && k in old) continue;
    if (
      !Number.isFinite(s[k]) ||
      s[k] < min ||
      s[k] > max ||
      !Number.isInteger(s[k] * (k === "cpu" ? 4 : 1))
    )
      throw Error("Invalid " + k + " limit.");
    if (k === "cpu") result.push("--cpus=" + s.cpu);
    if (k === "ram")
      result.push(
        "--memory=" + s.ram + "m",
        "--memory-swap=" + s.ram * 2 + "m",
      );
    if (k === "pids") result.push("--pids-limit=" + s.pids);
    if (k === "fps")
      result.push("-e", "SELKIES_FRAMERATE=" + s.fps + ",8-" + s.fps);
  }
  if (typeof s.threaded !== "boolean") throw Error("Invalid encoder mode.");
  if (s.threaded !== old.threaded)
    result.push("-e", "SELKIES_CPU_ENCODE_THREADING=" + s.threaded);
  return result;
}
async function configure(host, d, s) {
  const old = await limits(host, d.id),
    args = flags(s, old);
  if (!args.length) return false;
  if (d.state === "running" && (old.ram !== s.ram || old.pids !== s.pids)) {
    const usage = await command(host, [
      "exec",
      d.id,
      "cat",
      "/sys/fs/cgroup/memory.current",
      "/sys/fs/cgroup/pids.current",
    ]);
    const [bytes, count] = usage.split(/\s+/).map(Number);
    if (old.ram !== s.ram && s.ram * 1048576 <= bytes)
      throw Error(
        "RAM limit is below current usage. Close apps or stop the desktop first.",
      );
    if (old.pids !== s.pids && s.pids <= count)
      throw Error("Process limit is below current usage.");
  }
  await command(host, ["update", ...args, d.id]);
  const saved = await limits(host, d.id);
  if (Object.keys(old).some((k) => saved[k] !== s[k]))
    throw Error("Podman did not apply every limit. Reopen Edit to review.");
  return (
    d.state === "running" && (s.fps !== old.fps || s.threaded !== old.threaded)
  );
}
async function create(host, n, settings, progress = () => {}) {
  const containerName = name(n),
    options = flags(settings);
  const cached = await command(host, ["images", "--quiet", image]);
  if (!cached) {
    progress(1, "Downloading Ubuntu XFCE · first use on this server");
    await command(host, ["pull", image], undefined, progress);
    progress(1, "Image downloaded");
  } else progress(1, "Using cached Ubuntu XFCE image");
  progress(2, "Applying resource limits and starting Podman");
  return command(
    host,
    [
      "run",
      "-d",
      "--pull=never",
      "--name",
      containerName,
      "--label",
      label,
      "--shm-size=512m",
      "-p",
      "127.0.0.1::3000",
      "-v",
      "/config",
      "-e",
      "CUSTOM_USER=pip",
      "-e",
      "PASSWORD",
      ...options,
      "-e",
      "SELKIES_ENCODER=vp8enc",
      "-e",
      "SELKIES_UI_SHOW_SIDEBAR=false",
      "-e",
      "SELKIES_FRAME_ANCESTORS=vscode-webview:,vscode-file:",
      image,
    ],
    random(),
  );
}
async function tunnel(host, port) {
  if (!host.ssh) return { port, close() {} };
  const tmp = net.createServer();
  await new Promise((r, j) => tmp.once("error", j).listen(0, "127.0.0.1", r));
  const local = tmp.address().port;
  await new Promise((r) => tmp.close(r));
  const proc = spawn(
    "ssh",
    [
      "-N",
      "-T",
      "-o",
      "ControlMaster=no",
      "-o",
      "ControlPath=none",
      "-o",
      "ExitOnForwardFailure=yes",
      "-o",
      "ServerAliveInterval=20",
      "-L",
      "127.0.0.1:" + local + ":127.0.0.1:" + port,
      ...host.ssh,
    ],
    { stdio: ["ignore", "ignore", "pipe"] },
  );
  let err = "";
  proc.stderr.on("data", (d) => (err = (err + d).slice(-300)));
  proc.on("error", (e) => (err = e.message));
  return {
    port: local,
    close: () => proc.kill(),
    check() {
      if (proc.exitCode !== null || !proc.pid)
        throw Error(err || "SSH disconnected");
    },
  };
}
// Only the per-tab loopback endpoint knows the Basic credential. Never send it to the webview.
async function connect(host, id, onState, progress = () => {}) {
  progress(4, "Checking the private desktop port");
  const addr = await command(host, ["port", id, "3000/tcp"]);
  if (!/^127\.0\.0\.1:\d+$/.test(addr))
    throw Error("Expected a private loopback port.");
  const pass = await command(host, [
    "inspect",
    "--format",
    "{{range .Config.Env}}{{println .}}{{end}}",
    id,
  ]);
  const pw = pass.match(/^PASSWORD=([0-9a-f]{48})$/m)?.[1];
  if (!pw) throw Error("Missing desktop credentials");
  const authorization = "Basic " + Buffer.from("pip:" + pw).toString("base64");
  progress(4, host.ssh ? "Opening SSH tunnel" : "Opening loopback connection");
  const link = await tunnel(host, Number(addr.split(":")[1]));
  const sockets = new Set(),
    prefix = "/" + random() + "/";
  const server = http.createServer();
  let origin,
    closed = false,
    active = 0;
  function close() {
    closed = true;
    server.close();
    for (const s of sockets) s.destroy();
    link.close();
  }
  function track(s) {
    sockets.add(s);
    s.on("error", () => s.destroy());
    s.on("close", () => sockets.delete(s));
  }
  server.on("connection", track);
  function route(req, res, head) {
    const ws = !!head;
    if (
      "http://" + req.headers.host !== origin ||
      !req.url.startsWith(prefix) ||
      (req.headers.origin && req.headers.origin !== origin) ||
      (ws && req.headers.origin !== origin)
    )
      return res.destroy();
    const headers = {
      ...req.headers,
      host: "127.0.0.1:" + link.port,
      authorization,
    };
    if (headers.origin) headers.origin = "http://" + headers.host;
    delete headers.cookie;
    delete headers.referer;
    const up = http.request({
      hostname: "127.0.0.1",
      port: link.port,
      path: "/" + req.url.slice(prefix.length),
      method: req.method,
      headers,
    });
    up.on("error", () => res.destroy());
    up.on("response", (r) => {
      if (ws) {
        r.resume();
        res.destroy();
        return;
      }
      delete r.headers["www-authenticate"];
      r.headers["referrer-policy"] = "no-referrer";
      res.writeHead(r.statusCode, r.headers);
      r.pipe(res);
    });
    if (ws) {
      up.on("upgrade", (r, s, buf) => {
        if (closed || res.destroyed) return s.destroy();
        track(s);
        res.write(
          "HTTP/1.1 101 Switching Protocols\r\n" +
            Object.entries(r.headers)
              .map(([k, v]) => k + ": " + v)
              .join("\r\n") +
            "\r\n\r\n",
        );
        if (buf.length) res.write(buf);
        if (head.length) s.write(head);
        active++;
        onState(true);
        s.on("close", () => {
          res.destroy();
          if (!--active && !closed) onState(false);
        });
        res.on("close", () => s.destroy());
        res.pipe(s).pipe(res);
      });
      up.end();
    } else req.pipe(up);
  }
  server.on("request", route);
  server.on("upgrade", route);
  try {
    await new Promise((r, j) =>
      server.once("error", j).listen(0, "127.0.0.1", r),
    );
    origin = "http://127.0.0.1:" + server.address().port;
    for (let i = 0; i < 90; i++) {
      if (i % 5 === 0)
        progress(
          5,
          "Waiting for the web service · check " + (i + 1) + " of 90",
        );
      link.check?.();
      const ready = await fetch(origin + prefix, {
        signal: AbortSignal.timeout(1200),
        redirect: "manual",
      })
        .then(async (r) => {
          await r.body?.cancel();
          return r.ok;
        })
        .catch(() => false);
      if (ready) return { url: origin + prefix, close };
      await wait(400);
    }
    throw Error("Selkies did not become ready. Retry or check Podman logs.");
  } catch (e) {
    close();
    throw e;
  }
}
async function maxPreset(host) {
  const info = await command(host, [
    "info",
    "--format",
    "{{.Host.CPUs}} {{.Host.MemTotal}}",
  ]);
  const [cpu, bytes] = info.split(/\s+/).map(Number);
  const settings = {
    cpu: Math.min(cpu, 1024),
    ram: Math.min(Math.floor(bytes / 1048576), 1048576),
    pids: 65536,
    fps: 120,
    threaded: true,
  };
  flags(settings);
  return settings;
}
module.exports = {
  maxPreset,
  limits,
  configure,
  command,
  list,
  create,
  name,
  connect,
};
