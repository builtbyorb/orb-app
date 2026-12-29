"""Orb's SSH transport for the installed Pip runner protocol."""
import json
import os
import pathlib
import re
import shutil
import socket
import sqlite3
import subprocess
import sys
import threading
import time
import uuid

HOME = pathlib.Path.home()
SHARE = pathlib.Path(os.environ.get("XDG_DATA_HOME", HOME / ".local/share"))
RUNNER = SHARE / "pip-runner"
os.environ["PATH"] += os.pathsep + os.pathsep.join(str(HOME / path) for path in (
    ".local/bin", ".codex/packages/standalone/current/bin", ".npm-global/bin", ".cargo/bin"
))
PROJECT = re.compile(r"[a-f0-9-]{36}")
DESKTOP = re.compile(r"[a-f0-9]{64}")
SERVICE = "pip-runner.service"
UNIT = pathlib.Path(os.environ.get("XDG_CONFIG_HOME", HOME / ".config")) / "systemd/user" / SERVICE


def systemctl(*args):
    done = subprocess.run(["systemctl", "--user", *args], capture_output=True,
                          text=True, timeout=12)
    if done.returncode:
        raise RuntimeError(done.stderr.strip() or "Couldn’t start the Orb Codex user service.")


def connect_runner(runner):
    try:
        runner.connect(str(RUNNER / "runner.sock"))
    except (FileNotFoundError, ConnectionRefusedError):
        if not UNIT.is_file():
            raise RuntimeError("Install Orb Codex or start the existing Pip runner on this host.")
        systemctl("start", SERVICE)
        deadline = time.monotonic() + 5
        while True:
            try:
                runner.connect(str(RUNNER / "runner.sock"))
                return
            except (FileNotFoundError, ConnectionRefusedError):
                if time.monotonic() >= deadline:
                    raise RuntimeError("Orb Codex started but its socket is unavailable.")
                time.sleep(0.1)


def install(files):
    os.umask(0o077)
    # Keep existing Pip code and data together with its original supervisor.
    marker = RUNNER / ".orb-managed"
    if (RUNNER / "runner.js").is_file() and not marker.is_file():
        with socket.socket(socket.AF_UNIX) as runner:
            connect_runner(runner)
        return
    node = shutil.which("node")
    if not node or subprocess.run([node, "-e", "require('node:sqlite')"],
                                  capture_output=True, timeout=8).returncode:
        raise RuntimeError("Orb Codex needs Node.js with node:sqlite on the host.")
    if not shutil.which("codex"):
        raise RuntimeError("Install and sign in to Codex CLI on this host first.")
    systemctl("show", "--property=Version")
    RUNNER.mkdir(mode=0o700, parents=True, exist_ok=True)
    marker.touch()
    names = ("runner.js", "codex-client.js", "chat-events.js", "project-tools.js",
             "runtime.js", "todo-tool.js", "desktop-control.py", "project-docs.py")
    # Commit the runner entry point last so an interrupted install remains retryable.
    for name in (*names[1:], names[0]):
        target = RUNNER / name
        if not target.exists():
            temp = RUNNER / (".orb-" + str(uuid.uuid4()))
            try:
                temp.write_text(files[name], encoding="utf-8")
                try:
                    os.link(temp, target)
                except FileExistsError:
                    pass
            finally:
                temp.unlink(missing_ok=True)
    write_unit(node)
    with socket.socket(socket.AF_UNIX) as runner:
        connect_runner(runner)


def write_unit(node):
    UNIT.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    if UNIT.exists():
        return
    # systemd expands specifiers even in quoted arguments.
    quote = lambda value: '"' + str(value).replace('%', '%%').replace('\\', '\\\\').replace('"', '\\"') + '"'
    try:
        with UNIT.open("x", encoding="utf-8") as unit:
            unit.write("[Unit]\nDescription=Orb Codex background runner\n"
                       "[Service]\nWorkingDirectory=" + quote(RUNNER) +
                       "\nExecStart=" + quote(node) + " runner.js\n"
                       "Environment=" + quote("PATH=" + os.environ["PATH"]) +
                       "\nRestart=on-failure\nUMask=0077\n"
                       "[Install]\nWantedBy=default.target\n")
    except FileExistsError:
        pass
    systemctl("daemon-reload")
    systemctl("enable", SERVICE)



def emit(data):
    print(json.dumps(data, ensure_ascii=False), flush=True)


def read_db(path, query):
    if not path.is_file():
        return []
    with sqlite3.connect(path.as_uri() + "?mode=ro", uri=True) as db:
        return db.execute(query).fetchall()


def catalog():
    known = {}
    for base in ("org.craftmatrix.pip", "pip-native"):
        entries = read_db(SHARE / base / "pip.sqlite3",
                          "SELECT p.value, project.name, root FROM project LEFT JOIN prefs p "
                          "ON p.key='runner-id.'||project.id")
        for pid, name, root in entries:
            known[root] = (pid, name)
    projects = []
    roots = set()
    for pid, root in read_db(RUNNER / "runner.sqlite", "SELECT pid,root FROM projects ORDER BY root"):
        if PROJECT.fullmatch(pid) and pathlib.Path(root).is_dir():
            candidate, name = known.get(root, (None, pathlib.Path(root).name or root))
            projects.append(dict(pid=pid, root=root, name=name, preferred=candidate == pid))
            roots.add(root)
    for root, (pid, name) in known.items():
        if root not in roots and pathlib.Path(root).is_dir():
            # Match Pip's runner ID when it has already assigned one.
            projects.append(dict(pid=pid if pid and PROJECT.fullmatch(pid) else str(
                uuid.uuid5(uuid.NAMESPACE_URL, "orb-project:" + root)), root=root, name=name))
    return projects


def run_node(source, data, timeout):
    node = RUNNER / "node"
    exe = str(node) if node.is_file() else shutil.which("node")
    if not exe:
        raise RuntimeError("Pip’s Node runtime is missing on this host.")
    answer = subprocess.run([exe, "-e", source], cwd=RUNNER, input=json.dumps(data),
                            capture_output=True, text=True, timeout=timeout, check=True)
    return json.loads(answer.stdout)


MODELS = """
const Client = require('./codex-client');
const root = JSON.parse(require('fs').readFileSync(0, 'utf8'));
const client = new Client({id:'local'}, root);
client.models().then(models => console.log(JSON.stringify({models})),
                     error => console.log(JSON.stringify({error:error.message})))
  .finally(() => client.close());
"""

# Reuse Pip's full-access gate, inventory allowlist and existing desktop input/screenshot code.
DESKTOP_TOOL = """
const tools = require('./project-tools');
const runtime = require('./runtime');
const {root, desktop, args} = JSON.parse(require('fs').readFileSync(0, 'utf8'));
tools.desktop({root, desktop}, {}, args, 'full', () => true, async () => {
    const item = (await runtime.list({})).find(row => row.id === desktop);
    if (!item) throw Error('Desktop unavailable');
    if (item.state !== 'running') await runtime.command({}, ['start', desktop]);
}).then(result => console.log(JSON.stringify({result})),
        error => console.log(JSON.stringify({error:error.message})));
"""


def bridge(join):
    if not PROJECT.fullmatch(join["pid"]):
        raise ValueError("Invalid project ID.")
    with socket.socket(socket.AF_UNIX) as runner:
        connect_runner(runner)
        runner.sendall((json.dumps(join) + "\n").encode())

        def forward():
            try:
                while data := sys.stdin.buffer.read1(65536):
                    runner.sendall(data)
            except OSError:
                pass
            finally:
                try:
                    runner.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass

        threading.Thread(target=forward, daemon=True).start()
        while data := runner.recv(65536):
            sys.stdout.buffer.write(data)
            sys.stdout.buffer.flush()


def main():
    req = json.loads(sys.stdin.buffer.readline())
    mode = req.pop("mode")
    if mode == "install":
        install(req["files"])
        emit(dict(projects=catalog(), installed=True))
        return
    if mode == "catalog":
        emit(dict(projects=catalog(), installed=(RUNNER / "runner.js").is_file()))
        return
    root = pathlib.Path(req["root"])
    if not root.is_absolute() or not root.is_dir():
        raise ValueError("Choose an existing absolute project folder on this host.")
    if mode == "chat":
        bridge(dict(req, op="join", seq=1))
    elif mode == "register":
        projects = catalog()
        entry = next((p for p in projects if p["root"] == str(root) and p.get("preferred")), None)
        entry = entry or next((p for p in projects if p["root"] == str(root)), None)
        emit(dict(project=entry or dict(pid=str(uuid.uuid5(uuid.NAMESPACE_URL, "orb-project:" + str(root))),
                                       root=str(root), name=root.name or str(root))))
    elif mode == "models":
        emit(run_node(MODELS, str(root), 20))
    elif mode == "tool" and DESKTOP.fullmatch(req["desktop"]):
        emit(run_node(DESKTOP_TOOL, req, 38))
    else:
        raise ValueError("Unsupported project request.")


try:
    main()
except (OSError, ValueError, KeyError, sqlite3.Error, subprocess.SubprocessError, RuntimeError) as error:
    emit(dict(error=str(error)))
