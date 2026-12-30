from contextlib import closing
from pathlib import Path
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
