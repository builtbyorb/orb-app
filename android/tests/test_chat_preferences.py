import concurrent.futures
import json
import os
import pathlib
import subprocess
import sys
import tempfile
import unittest


BRIDGE = pathlib.Path(__file__).resolve().parents[1] / "tailnet" / "project_bridge.py"
PROJECT = "11111111-1111-1111-1111-111111111111"
OTHER_PROJECT = "22222222-2222-2222-2222-222222222222"


class ChatPreferencesTest(unittest.TestCase):
    def setUp(self):
        self.data = tempfile.TemporaryDirectory()
        self.addCleanup(self.data.cleanup)

    def request(self, changes=None, defaults=None, pid=PROJECT):
        result = subprocess.check_output(
            [sys.executable, str(BRIDGE)],
            input=json.dumps({
                "mode": "chat_preferences", "pid": pid,
                "changes": changes or {}, "defaults": defaults or {},
            }),
            env=dict(os.environ, XDG_DATA_HOME=self.data.name),
            text=True, timeout=10,
        )
        return json.loads(result)

    def test_legacy_defaults_cannot_replace_existing_selections(self):
        first = {"model": "first", "effort": "high", "desktop": "a" * 64}
        self.assertEqual(self.request(defaults=first), {"preferences": first})
        self.assertEqual(self.request(defaults={"model": "second"}), {"preferences": first})
        self.assertEqual(self.request(pid=OTHER_PROJECT), {"preferences": {}})

    def test_separate_clients_merge_desktop_and_chat_edits(self):
        with concurrent.futures.ThreadPoolExecutor() as clients:
            desktop = clients.submit(self.request, {"desktop": "b" * 64})
            model = clients.submit(self.request, {"model": "selected", "effort": "high"})
            self.assertIn("preferences", desktop.result())
            self.assertIn("preferences", model.result())
        self.assertEqual(self.request()["preferences"], {
            "desktop": "b" * 64, "model": "selected", "effort": "high",
        })
        self.assertIsNone(self.request({"desktop": None})["preferences"]["desktop"])

    def test_permissions_and_secrets_are_outside_the_shared_schema(self):
        self.assertIn("error", self.request({"permission": "full"}))
        self.assertIn("error", self.request({"desktop": "../../invalid"}))
        self.assertEqual(self.request()["preferences"], {})
