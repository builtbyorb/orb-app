const crypto = require("node:crypto"),
  path = require("node:path");
const uid = () => crypto.randomUUID(),
  screenshotLimit = 16 * 1024 * 1024;
const policyNames = ["workspace", "read", "full"];
const bounded = (s, n = 12000) =>
  s?.length > n ? s.slice(0, n) + "\n…" : s || "";
function tool(i) {
  const titles = {
    commandExecution: i.command || "Command",
    fileChange: "Edit " + (i.changes || []).map((x) => x.path).join(", "),
    mcpToolCall: i.server + " / " + i.tool,
    dynamicToolCall:
      i.tool === "pip_todo"
        ? "ToDo · " + (i.arguments?.action || "Board")
        : ["pip_notes", "pip_desktop"].includes(i.tool)
          ? (i.tool === "pip_notes" ? "Notes" : "Desktop") +
            " · " +
            i.arguments?.action
          : i.tool,
    webSearch: "Search " + (i.query || ""),
    imageView: "View " + i.path,
    imageGeneration: "Generate image",
    collabAgentToolCall: i.tool || "Agent",
    computerUse: "Computer use",
  };
  const title = titles[i.type];
  if (!title) return;
  const detail =
    i.aggregatedOutput ||
    i.error?.message ||
    (i.changes || []).map((x) => x.diff).join("\n") ||
    i.result?.content
      ?.map?.((c) => c.text)
      .filter(Boolean)
      .join("\n") ||
    (i.tool === "pip_todo" &&
      (i.contentItems?.map((x) => x.text).join("\n") ||
        JSON.stringify(i.arguments))) ||
    i.savedPath ||
    "";
  return {
    title: bounded(title, 1024),
    text: bounded(detail),
    exit: i.exitCode,
  };
}
function attachment(name, data) {
  const head = data.subarray(0, 12).toString("hex");
  const mime = head.startsWith("89504e470d0a1a0a")
    ? "image/png"
    : head.startsWith("ffd8ff")
      ? "image/jpeg"
      : /^52494646.{8}57454250/.test(head)
        ? "image/webp"
        : head.startsWith("47494638")
          ? "image/gif"
          : null;
  return { id: uid(), name: path.basename(name), data, mime };
}

exports.attachment = attachment;
exports.collect = function (publish, archive, onTurn) {
  const items = [],
    rows = new Map(),
    dirty = new Set(),
    raw = new WeakMap();
  let timer;
  function flush() {
    clearTimeout(timer);
    timer = null;
    if (dirty.size) publish([...dirty]);
    dirty.clear();
  }
  const captures = new Map();
  function capture(row, data) {
    if (captures.has(row) || typeof data.image !== "string") return;
    row.screenshot = true;
    const details = [
      data.name,
      data.width && data.height && data.width + " × " + data.height,
    ]
      .filter(Boolean)
      .join(" · ");
    if (details) row.text = bounded(details, 200);
    const task = (async () => {
      if (data.image.length > screenshotLimit * 1.34)
        throw Error("Screenshot too large");
      const bytes = Buffer.from(data.image, "base64");
      const file = attachment(
        "Screenshot-" + new Date().toISOString().replaceAll(":", "-") + ".jpg",
        bytes,
      );
      if (file.mime !== "image/jpeg") throw Error("Invalid screenshot");
      row.files = [await archive(file)];
    })()
      .catch(() => {
        row.captureError = true;
      })
      .then(() => {
        dirty.add(row);
        flush();
      });
    captures.set(row, task);
  }
  function event(method, q) {
    if (method === "turn/started") onTurn(q.turn.id);
    const i = q.item,
      k = i?.id || q.itemId;
    if (!k) return;
    let row = rows.get(k);
    if (method === "pip/screenshot") {
      if (!row) {
        row = {
          id: uid(),
          role: "tool",
          title: "Desktop · screenshot",
          text: "",
          status: "running",
        };
        items.push(row);
        rows.set(k, row);
      }
      capture(row, q);
      return;
    }
    if (
      method === "item/agentMessage/delta" ||
      (method === "item/completed" && i?.type === "agentMessage")
    ) {
      row ??= { role: "assistant", id: uid(), text: "" };
      row.text = method.endsWith("/delta")
        ? row.text + q.delta
        : i.text || row.text;
    } else if (i && ["item/started", "item/completed"].includes(method)) {
      const info = tool(i);
      if (!info) return;
      row ??= { id: uid(), role: "tool", text: "" };
      if (
        i.type === "imageGeneration" &&
        typeof i.result === "string" &&
        i.result.length > 128 &&
        i.result.length < 45000000
      ) {
        const b = Buffer.from(
          i.result.replace(/^data:image[^,]*,/, ""),
          "base64",
        );
        if (attachment("image", b).mime) raw.set(row, b);
      }
      if (i.tool === "pip_desktop" && i.arguments?.action === "screenshot") {
        const url = i.contentItems?.find(
          (x) => x.type === "inputImage",
        )?.imageUrl;
        if (!captures.has(row) && url?.startsWith("data:image/jpeg;base64,"))
          capture(row, { image: url.slice(23) });
        if (i.success === false)
          info.text = bounded(
            i.contentItems?.find((x) => x.type === "inputText")?.text,
          );
      }
      if (!info.text) info.text = row.text;
      Object.assign(row, info, {
        status: method === "item/started" ? "running" : i.status || "completed",
      });
    } else if (row && /\/outputDelta$/.test(method))
      row.text = bounded(row.text + q.delta);
    else return;
    if (!rows.has(k)) {
      rows.set(k, row);
      items.push(row);
    }
    dirty.add(row);
    if (!timer) timer = setTimeout(flush, 35);
  }

  return {
    event,
    async finish() {
      await Promise.allSettled(captures.values());
      for (const row of rows.values()) {
        if (row.status === "running") {
          row.status = "interrupted";
          dirty.add(row);
        }
        if (row.title === "Generate image") {
          try {
            let bytes = raw.get(row);
            if (!bytes && path.isAbsolute(row.text)) {
              const fs = require("node:fs/promises");
              const file = await fs.realpath(row.text);
              const dir = path.join(process.env.CODEX_HOME || path.join(require("node:os").homedir(), ".codex"), "generated_images");
              if (file.startsWith(dir + path.sep) && (await fs.stat(file)).isFile()) {
                const data = await fs.readFile(file);
                if (attachment(file, data).mime) bytes = data;
              }
            }
            if (bytes) {
              row.files = [
                await archive(attachment(row.text || "image.png", bytes)),
              ];
              dirty.add(row);
            }
          } catch {
            row.previewError = true;
            dirty.add(row);
          }
        }
      }
      flush();
    },
  };
};
