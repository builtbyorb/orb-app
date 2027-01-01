from contextlib import closing
from pathlib import Path
import json
import sqlite3
import tempfile
import unittest
import uuid
from unittest.mock import patch

from test_project_unit import bridge


class CompletedTurnsTest(unittest.TestCase):
    def test_completion_only_after_the_turn_leaves_the_queue(self):
        project, other, finished, running, queued, steered, unseen = (
            str(uuid.uuid4()) for _ in range(7)
        )
        turns = [
            {"id": key, "pid": project, "steer": key == steered}
            for key in (finished, running, queued, steered, unseen)
        ]
        turns.append({"id": finished, "pid": other})
        with tempfile.TemporaryDirectory() as folder, patch.object(bridge, "RUNNER", Path(folder)):
            with closing(sqlite3.connect(Path(folder) / "runner.sqlite")) as db, db:
                db.executescript("CREATE TABLE accepted (id TEXT, pid TEXT);"
                                 "CREATE TABLE queue (id TEXT, pid TEXT, started INTEGER);")
                db.executemany("INSERT INTO accepted VALUES (?,?)",
                               [(key, project) for key in (finished, running, queued, steered)])
                db.executemany("INSERT INTO queue VALUES (?,?,?)",
                               [(running, project, 1), (queued, project, 0)])
            self.assertEqual(bridge.completed_turns(turns),
                             {"done": [finished], "unknown": [unseen, finished]})
            with closing(sqlite3.connect(Path(folder) / "runner.sqlite")) as db, db:
                db.execute("DELETE FROM queue WHERE id=?", (running,))
            self.assertEqual(bridge.completed_turns(turns)["done"], [finished, running, steered])

    def test_recent_project_activity_tracks_prompts_and_finished_replies(self):
        first, second, unused = (str(uuid.uuid4()) for _ in range(3))
        with tempfile.TemporaryDirectory() as folder, patch.object(bridge, "RUNNER", Path(folder)):
            path = Path(folder) / "runner.sqlite"
            with closing(sqlite3.connect(path)) as db, db:
                db.executescript("""
                    CREATE TABLE projects (pid TEXT PRIMARY KEY);
                    CREATE TABLE queue (pid TEXT, started INTEGER);
                    CREATE TABLE messages (pid TEXT, data TEXT, revision INTEGER);
                    CREATE INDEX perProject ON messages(pid, revision);
                """)
                db.executemany("INSERT INTO projects VALUES (?)", [(first,), (second,), (unused,)])
                db.execute("INSERT INTO queue VALUES (?, 1)", (first,))
                db.executemany("INSERT INTO messages VALUES (?, ?, ?)", [
                    (first, json.dumps({"role": role}), revision)
                    for role, revision in [("user", 1), ("assistant", 3), ("tool", 4)]
                ] + [(second, json.dumps({"role": "user"}), 2)])
            self.assertEqual(bridge.recent_project_activity(), {first: 1, second: 2})
            with closing(sqlite3.connect(path)) as db, db:
                db.execute("DELETE FROM queue")
            self.assertEqual(bridge.recent_project_activity(), {first: 3, second: 2})
