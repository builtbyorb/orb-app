const fs = require("node:fs"),
  path = require("node:path"),
  { execFile } = require("node:child_process"),
  rt = require("./runtime");
const quote = (s) => "'" + s.replaceAll("'", "'\\''") + "'";
const script = (name) =>
  fs.readFileSync(path.join(__dirname, name + ".py"), "utf8");
const str = { type: "string" },
  int = { type: "integer" };
function spec(name, description, actions, properties) {
  return {
    type: "function",
    name,
    deferLoading: false,
    description,
    inputSchema: {
      type: "object",
      additionalProperties: false,
      required: ["action"],
      properties: { action: { type: "string", enum: actions }, ...properties },
    },
  };
}
const specs = [
  require("./todo-tool").spec,
  spec(
    "pip_notes",
    "Project docs vault. List links, read, create or write UTF-8 Markdown or JSON Canvas. Paths relative to docs. Supply complete text and last read version for write. Preserve unknown fields.",
    ["list", "read", "create", "write"],
    { path: str, text: str, version: str },
  ),
  spec(
    "pip_desktop",
    "Operate only the selected project desktop. Requires Full access. Use open to start and show the selected desktop when requested. Use screenshot to see pixels and verify actions. Use x,y in screenshot pixels. Drag from x,y to toX,toY. Positive delta scrolls down. Key accepts shortcuts such as ctrl+l. Type inserts text. Open apps using the desktop UI.",
    [
      "status",
      "open",
      "screenshot",
      "move",
      "click",
      "drag",
      "scroll",
      "type",
      "key",
    ],
    {
      x: int,
      y: int,
      toX: int,
      toY: int,
      button: { type: "string", enum: ["left", "middle", "right"] },
      double: { type: "boolean" },
      delta: int,
      key: str,
      text: str,
    },
  ),
];
function invoke(h, args, q) {
  const remote = !!h.ssh;
  return new Promise((resolve, reject) => {
    const proc = execFile(
      remote ? "ssh" : args[0],
      remote ? [...h.ssh, args.map(quote).join(" ")] : args.slice(1),
      { timeout: 30000, maxBuffer: 16 * 1024 * 1024 },
      (e, out, err) => {
        if (e)
          return reject(
            Error(err.trim().slice(-320) || "Host operation failed"),
          );
        try {
          const r = JSON.parse(out);
          if (r?.error) throw Error(r.error);
          resolve(r);
        } catch (e) {
          reject(e);
        }
      },
    );
    proc.stdin.on("error", () => {});
    proc.stdin.end(JSON.stringify(q));
  });
}
async function docs(p, h, q, permission) {
  if (
    !["list", "read", "graph"].includes(q.action) &&
    !["workspace", "full"].includes(permission)
  )
    throw Error("Choose workspace or full access to edit notes.");
  return invoke(h, ["python3", "-c", script("project-docs")], {
    ...q,
    root: p.root,
  });
}
async function desktop(p, h, q, permission, active, launch) {
  if (permission !== "full")
    throw Error("Desktop control requires Full access.");
  const id = p.desktop;
  if (!id) throw Error("Select a desktop in the project toolbar first.");
  const d = (await rt.list(h)).find((d) => d.id === id);
  if (!d || !active() || id !== p.desktop)
    throw Error("Selected desktop or project changed or unavailable.");
  if (q.action === "open") {
    await launch();
    return { name: d.name, action: "opening" };
  }
  if (q.action === "status") return { name: d.name, state: d.state };
  if (d.state !== "running")
    throw Error("Open the selected desktop to start it.");
  if (q.action === "screenshot") {
    try {
      const screenshot = await invoke(
        h,
        [
          "/bin/sh",
          "-c",
          'if [ ! -x "$HOME/.local/bin/orb-desktop" ]; then echo null; exit 0; fi; exec "$HOME/.local/bin/orb-desktop" --screenshot "$1"',
          "orb-desktop",
          id,
        ],
        q,
      );
      if (screenshot) return { ...screenshot, name: d.name };
    } catch (error) {
      // Older hosts only have the original in-container capture path.
      if (!error.message.startsWith("Unknown argument.")) throw error;
    }
  }
  const r = await invoke(
    h,
    [
      "podman",
      "exec",
      "-i",
      "--user",
      "abc",
      id,
      "/usr/bin/python3",
      "-c",
      script("desktop-control"),
    ],
    q,
  );
  return { ...r, name: d.name };
}
module.exports = { specs, docs, desktop };
