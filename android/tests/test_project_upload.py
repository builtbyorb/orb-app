import importlib.util
import io
import pathlib
import unittest
from unittest.mock import patch
import tempfile

BRIDGE = pathlib.Path(__file__).resolve().parents[1] / "tailnet" / "project_bridge.py"
SPEC = importlib.util.spec_from_file_location("orb_project_bridge", BRIDGE)
bridge = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(bridge)


class ProjectUploadTest(unittest.TestCase):
    def test_mixed_upload_preserves_binary_and_next_command(self):
        text = "Some UTF-8 data: café".encode()
        image = b"\x89PNG\r\n\x1a\n" + b"\x00\xff" * 90000
        archive = b"PK\x03\x04" + b"\x00\x9f" * 70000
        source = io.BytesIO(text + image + archive + b'end\n{"op":"stop"}\n')
        job = {
            "item": {"files": [
                {"name": "notes.txt", "size": len(text)},
                {"name": "screen.png", "size": len(image), "thumbnail": "fixture-preview"},
                {"name": "assets.bin", "size": len(archive)},
            ]},
            "input": [{"type": "text", "text": "Read the attachments."}],
        }
        with tempfile.TemporaryDirectory() as temp:
            actual_path = pathlib.Path
            with patch.object(bridge.pathlib, "Path", side_effect=lambda *parts:
                              actual_path(temp, *parts[1:]) if parts[0] == "/var/tmp"
                              else actual_path(*parts)):
                staged = bridge.stage_upload(source, job)
            self.assertEqual(pathlib.Path(job["temp"]), staged)
            self.assertEqual(job["input"][1]["type"], "localImage")
            self.assertEqual(pathlib.Path(job["input"][1]["path"]).read_bytes(), image)
            self.assertEqual(job["item"]["files"][1]["thumbnail"], "fixture-preview")
            self.assertEqual(len(job["input"]), 2)
            self.assertEqual(next(staged.glob("*.bin")).read_bytes(), archive)
            self.assertIn("notes.txt", job["input"][0]["text"])
            self.assertIn("assets.bin", job["input"][0]["text"])
            self.assertIn("Read the attachments.", job["input"][0]["text"])
        self.assertEqual(source.readline(), b'{"op":"stop"}\n')

    def test_short_upload_removes_partial_staging(self):
        source = io.BytesIO(b"\x89PNG\r\n\x1a\npartial")
        job = {"item": {"files": [{"name": "image.png", "size": 2**20}]},
               "input": [{"type": "text", "text": ""}]}
        with tempfile.TemporaryDirectory() as temp:
            actual_path = pathlib.Path
            with patch.object(bridge.pathlib, "Path", side_effect=lambda *parts:
                              actual_path(temp, *parts[1:]) if parts[0] == "/var/tmp"
                              else actual_path(*parts)):
                with self.assertRaisesRegex(EOFError, "Incomplete attachment"):
                    bridge.stage_upload(source, job)
            self.assertEqual(list(pathlib.Path(temp).iterdir()), [])
