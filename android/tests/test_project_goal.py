from contextlib import closing
import json
import os
from pathlib import Path
import shutil
import sqlite3
import tempfile
import unittest
from unittest.mock import patch

from test_project_unit import bridge


@unittest.skipUnless(shutil.which("node") and shutil.which("codex"), "Node and Codex CLI required")
class ProjectGoalTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="orb-goal-test-")
        self.addCleanup(temp.cleanup)
        runner = Path(temp.name) / "runner"
        shutil.copytree(Path(bridge.__file__).parent / "orb-codex", runner)
        self.root = str(Path(temp.name))
        self.pid = "dbada172-6955-4ff0-8b73-9bec6330c958"
        self.second = "dbada172-6955-4ff0-8b73-9bec6330c959"
        self.db = runner / "runner.sqlite"
        with closing(sqlite3.connect(self.db)) as db, db:
            db.executescript("CREATE TABLE projects(pid TEXT PRIMARY KEY, root TEXT, thread TEXT);"
                             "CREATE TABLE queue(id TEXT PRIMARY KEY, pid TEXT);")
            db.executemany("INSERT INTO projects VALUES(?,?,NULL)",
                           [(self.pid, self.root), (self.second, self.root)])
        self.enterContext(patch.object(bridge, "RUNNER", runner))
        codex_home = Path(temp.name) / "codex"
        codex_home.mkdir()
        self.enterContext(patch.dict(os.environ, {"CODEX_HOME": str(codex_home)}))

    def goal(self, action, **fields):
        return bridge.project_goal({"pid": self.pid, "root": self.root, "action": action} | fields)

    def checked(self, response):
        self.assertNotIn("error", response, json.dumps(response))
        return response["goal"]

    def test_fresh_goal_survives_separate_codex_processes(self):
        self.assertIsNone(self.checked(self.goal("get")))
        created = self.checked(self.goal("create", objective="Build and verify the Android preview."))
        self.assertEqual(self.checked(self.goal("get"))["objective"], created["objective"])
        self.assertEqual(self.checked(self.goal("pause"))["status"], "paused")
        self.assertEqual(self.checked(self.goal("resume"))["status"], "active")
        self.assertIsNone(self.checked(self.goal("get", pid=self.second)))
        with self.assertRaisesRegex(ValueError, "Open this project"):
            self.goal("get", root=self.root + "/other")
        self.assertIn("already has a goal", self.goal("create", objective="Other")["error"])
        self.assertIsNone(self.checked(self.goal("clear")))
        self.assertIsNone(self.checked(self.goal("get")))

    def test_old_app_server_explains_missing_goal_support(self):
        with closing(sqlite3.connect(self.db)) as db, db:
            db.execute("UPDATE projects SET thread=? WHERE pid=?", ("old-thread", self.pid))
        (bridge.RUNNER / "codex-client.js").write_text(
            "module.exports = class {"
            "  ready = Promise.resolve();"
            "  async call() { throw Error('Method not found: thread/goal/get'); }"
            "  close() {}"
            "};",
            encoding="utf-8",
        )
        self.assertIn("This host does not support Codex goals", self.goal("get")["error"])

    def test_first_goal_cannot_replace_inflight_first_prompt(self):
        with closing(sqlite3.connect(self.db)) as db, db:
            db.execute("INSERT INTO queue VALUES (?,?)", ("pending", self.pid))
        with patch.object(bridge, "run_node", return_value={"newThread": "other", "goal": {}}):
            with self.assertRaisesRegex(ValueError, "chat changed"):
                self.goal("create", objective="Build the Android preview.")
        with closing(sqlite3.connect(self.db)) as db, db:
            self.assertIsNone(db.execute("SELECT thread FROM projects WHERE pid=?", (self.pid,)).fetchone()[0])
