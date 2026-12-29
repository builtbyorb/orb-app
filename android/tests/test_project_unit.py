import importlib.util
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch


SPEC = importlib.util.spec_from_file_location(
    "project_bridge", Path(__file__).resolve().parents[1] / "tailnet/project_bridge.py"
)
bridge = importlib.util.module_from_spec(SPEC)
with patch.dict(os.environ):
    SPEC.loader.exec_module(bridge)


@unittest.skipUnless(shutil.which("systemd-analyze") and shutil.which("node"),
                     "systemd-analyze and Node.js are required")
class ProjectUnitTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="orb project ")
        self.addCleanup(temp.cleanup)
        runner = Path(temp.name) / "data" / "pip-runner"
        runner.mkdir(parents=True)
        unit = Path(temp.name) / "units" / "pip-runner.service"
        unit.parent.mkdir()
        self.enterContext(patch.multiple(bridge, RUNNER=runner, UNIT=unit,
                                         ORB_MARKER=runner / ".orb-managed"))
        self.systemctl = self.enterContext(patch.object(bridge, "systemctl"))
        self.node = shutil.which("node")

    def verify(self):
        return subprocess.run(["systemd-analyze", "--user", "verify", str(bridge.UNIT)],
                              capture_output=True, text=True)

    def test_installs_a_valid_unit_with_spaces_in_the_runner_path(self):
        bridge.write_unit(self.node)
        result = self.verify()
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_repairs_the_released_unit_and_preserves_runner_data(self):
        db = bridge.RUNNER / "runner.sqlite"
        db.write_bytes(b"saved history")
        bridge.ORB_MARKER.touch()
        bridge.write_unit(self.node)
        valid = bridge.UNIT.read_text()
        old = valid.replace("WorkingDirectory=" + str(bridge.RUNNER),
                            "WorkingDirectory=" + bridge.unit_argument(bridge.RUNNER))
        bridge.UNIT.write_text(old)
        self.assertNotEqual(self.verify().returncode, 0)
        self.assertTrue(bridge.repair_needed())

        bridge.write_unit(self.node)

        self.assertEqual(bridge.UNIT.read_text(), valid)
        self.assertFalse(bridge.repair_needed())
        self.assertEqual(db.read_bytes(), b"saved history")
        self.assertEqual(self.verify().returncode, 0)
        self.systemctl.assert_any_call("daemon-reload")

    def test_leaves_an_existing_pip_unit_unchanged(self):
        bridge.ORB_MARKER.touch()
        original = "[Unit]\nDescription=Pip Codex project queue\n"
        bridge.UNIT.write_text(original)

        bridge.write_unit(self.node)

        self.assertEqual(bridge.UNIT.read_text(), original)


if __name__ == "__main__":
    unittest.main()
