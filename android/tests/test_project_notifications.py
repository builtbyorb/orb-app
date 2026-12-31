from contextlib import closing
import json
from pathlib import Path
import sqlite3
import tempfile
import unittest
import uuid
from unittest.mock import patch

from test_project_unit import bridge


class ProjectNotificationsTest(unittest.TestCase):
    def test_reports_completed_and_failed_prompts_after_initial_sync(self):
        project = str(uuid.uuid4())
        historical = str(uuid.uuid4())
        current = str(uuid.uuid4())
        queued = str(uuid.uuid4())
        failed = str(uuid.uuid4())
        stopped = str(uuid.uuid4())
        steered = str(uuid.uuid4())
        with tempfile.TemporaryDirectory() as temp, patch.object(bridge, "RUNNER", Path(temp)):
            path = Path(temp) / "runner.sqlite"
            with closing(sqlite3.connect(path)) as db:
                db.executescript("""
                    CREATE TABLE projects(pid TEXT PRIMARY KEY, root TEXT);
                    CREATE TABLE messages(id TEXT PRIMARY KEY, pid TEXT, data TEXT, revision INTEGER);
                    CREATE TABLE queue(id TEXT PRIMARY KEY, pid TEXT, started INTEGER);
                """)
                db.execute("INSERT INTO projects VALUES (?,?)", (project, "/home/user/Orb Studios"))
                revision = 0

                def message(id, role, **fields):
                    nonlocal revision
                    revision += 1
                    db.execute("INSERT INTO messages VALUES (?,?,?,?)",
                               (id, project, json.dumps(dict(role=role, **fields)), revision))

                message(historical, "user")
                message(current, "user")
                db.execute("INSERT INTO queue VALUES (?,?,1)", (current, project))
                db.commit()
                baseline = bridge.project_notifications(None, [])
                self.assertEqual(baseline, {"cursor": 2, "pending": [current], "notifications": []})

                message(steered, "user", steered=True)
                message(str(uuid.uuid4()), "assistant", text="Finished")
                db.execute("DELETE FROM queue WHERE id=?", (current,))
                message(failed, "user")
                message(str(uuid.uuid4()), "error", text="Turn failed")
                message(stopped, "user")
                message(str(uuid.uuid4()), "error", text="Stopped")
                message(queued, "user")
                db.execute("INSERT INTO queue VALUES (?,?,1)", (queued, project))
                db.commit()
                next_batch = bridge.project_notifications(baseline["cursor"], baseline["pending"])
                self.assertEqual(next_batch["pending"], [queued])
                self.assertEqual({n["id"]: n["failed"] for n in next_batch["notifications"]},
                                 {current: False, failed: True})
                self.assertTrue(all(row["project"] == "Orb Studios" for row in next_batch["notifications"]))

                db.execute("DELETE FROM queue WHERE id=?", (queued,))
                db.commit()
                last = bridge.project_notifications(next_batch["cursor"], next_batch["pending"])
                self.assertEqual([row["id"] for row in last["notifications"]], [queued])
                self.assertEqual(last["pending"], [])
                self.assertFalse(bridge.project_notifications(last["cursor"], [])["notifications"])
