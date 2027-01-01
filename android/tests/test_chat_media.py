import base64
from contextlib import closing
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import unittest
import uuid
from unittest.mock import patch

from test_project_unit import bridge


ANDROID = Path(__file__).resolve().parents[1]


class ChatMediaTest(unittest.TestCase):
    def test_sandbox_image_keeps_the_original_bytes_and_stays_inside_mnt_data(self):
        png = (ANDROID / "res/mipmap-hdpi/ic_launcher.png").read_bytes()
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / "screens").mkdir()
            (root / "screens/keyboard preview.png").write_bytes(png)
            (root / "outside.png").symlink_to(root / "screens/keyboard preview.png")
            with patch.object(bridge, "ARTIFACTS", root):
                result = bridge.chat_artifact("/mnt/data/screens/keyboard%20preview.png")
                self.assertEqual(base64.b64decode(result["image"]), png)
                with self.assertRaisesRegex(ValueError, "Invalid image reference"):
                    bridge.chat_artifact("/mnt/data/%2e%2e/private.png")
                with self.assertRaisesRegex(ValueError, "Invalid image reference"):
                    bridge.chat_artifact("/etc/private.png")
                with self.assertRaises(OSError):
                    bridge.chat_artifact("/mnt/data/outside.png")

    def test_previews_registered_project_images_without_following_paths_outside_it(self):
        png = (ANDROID / "res/mipmap-hdpi/ic_launcher.png").read_bytes()
        pid = str(uuid.uuid4())
        with tempfile.TemporaryDirectory() as temp:
            home = Path(temp)
            project, runner = home / "project folder", home / "pip-runner"
            project.mkdir()
            runner.mkdir()
            (project / "sandy shore.png").write_bytes(png)
            (home / "outside%20image.png").write_bytes(png)
            (home / "outside.txt").write_bytes(png)
            (home / "linked.png").symlink_to(home / "outside%20image.png")
            (project / "symlink.png").symlink_to(home / "outside%20image.png")
            with closing(sqlite3.connect(runner / "runner.sqlite")) as db, db:
                db.execute("CREATE TABLE projects(pid TEXT PRIMARY KEY, root TEXT)")
                db.execute("INSERT INTO projects VALUES (?, ?)", (pid, str(project)))

            def request(**payload):
                response = subprocess.check_output(
                    [sys.executable, ANDROID / "tailnet/project_bridge.py"],
                    input=json.dumps(payload),
                    text=True, env={**os.environ, "XDG_DATA_HOME": temp}, timeout=5,
                )
                return json.loads(response)

            def preview(url, project_id=pid):
                return request(mode="chat_artifact", pid=project_id, url=url)

            def approved(path):
                return request(mode="chat_external_image", path=path)

            result = preview(str(project / "sandy shore.png").replace(" ", "%20"))
            self.assertEqual(base64.b64decode(result["image"]), png)
            outside = str(home / "outside%20image.png")
            self.assertEqual(preview(outside.replace("%", "%25")), {"external_image": outside})
            self.assertEqual(base64.b64decode(approved(outside)["image"]), png)
            self.assertIn("unavailable", approved(str(home / "linked.png"))["error"])
            self.assertIn("unsupported", approved(str(home / "outside.txt"))["error"])
            self.assertIn("Invalid image", approved(f"{project}/../outside%20image.png")["error"])
            self.assertIn("absolute", approved("outside%20image.png")["error"])
            self.assertIn("Invalid project image", preview(f"{project}/%2e%2e/outside.png")["error"])
            self.assertIn("unavailable", preview(str(project / "symlink.png"))["error"])
            self.assertIn("unavailable", preview(str(project / "deleted.png"))["error"])
            self.assertIn("Open the project chat", preview(str(project / "sandy shore.png"), str(uuid.uuid4()))["error"])

    def test_replays_an_archived_png_without_a_running_service(self):
        project, image_id, missing_project, symlink_id, large_id = (
            str(uuid.uuid4()) for _ in range(5)
        )
        png = (ANDROID / "res/mipmap-hdpi/ic_launcher.png").read_bytes()
        with tempfile.TemporaryDirectory() as share:
            archive = Path(share) / "pip-runner" / "media" / project
            archive.mkdir(parents=True)
            (archive / image_id).write_bytes(png)
            (archive / symlink_id).symlink_to(archive / image_id)
            with (archive / large_id).open("wb") as oversized:
                oversized.truncate(32 * 1024 * 1024 + 1)

            def preview(pid, media_id):
                response = subprocess.check_output(
                    [sys.executable, ANDROID / "tailnet/project_bridge.py"],
                    input=json.dumps(dict(mode="chat_media", pid=pid, id=media_id)),
                    text=True, env={**os.environ, "XDG_DATA_HOME": share}, timeout=5,
                )
                return json.loads(response)

            self.assertEqual(base64.b64decode(preview(project, image_id)["image"]), png)
            self.assertIn("unavailable", preview(missing_project, image_id)["error"])
            self.assertIn("unavailable", preview(project, symlink_id)["error"])
            self.assertIn("too large", preview(project, large_id)["error"])
            self.assertIn("Invalid image reference", preview(project, "../runner.sqlite")["error"])
