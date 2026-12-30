import base64
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
import uuid


ANDROID = Path(__file__).resolve().parents[1]


class ChatMediaTest(unittest.TestCase):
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
