"""Exercise the X11 launcher without manipulating the user's systemd or input devices."""
from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch


loader = SourceFileLoader("rhremote_server", str(Path(__file__).resolve().parents[1] / "server/linux/rhremote-server"))
server = module_from_spec(spec_from_loader(loader.name, loader))
loader.exec_module(server)


class LauncherTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.home = Path(folder.name)
        self.enterContext(patch.dict(os.environ, {"HOME": folder.name, "DISPLAY": ":33"}, clear=True))
        self.access = self.enterContext(patch.object(os, "access", return_value=True))
        self.run = self.enterContext(patch.object(subprocess, "run"))
        self.run.return_value.returncode = 3  # inactive
        self.listening = self.enterContext(patch.object(server, "listening", return_value=False))

    def test_generated_files_are_private_and_existing_configuration_is_preserved(self):
        directory = server.prepare()
        config = directory / "sunshine.conf"
        apps = directory / "apps.json"
        self.assertEqual(directory.stat().st_mode & 0o777, 0o700)
        self.assertEqual(config.stat().st_mode & 0o777, 0o600)
        self.assertEqual(apps.stat().st_mode & 0o777, 0o600)
        self.assertEqual(json.loads(apps.read_text())["apps"][0]["name"], "Desktop")
        self.assertIn("capture = x11", config.read_text())
        config.write_text("custom")
        apps.write_text("existing")
        server.prepare()
        self.assertEqual((config.read_text(), apps.read_text()), ("custom", "existing"))

    def test_enable_persists_the_resolved_directory_across_login(self):
        base = self.home / "other config"
        os.environ["XDG_CONFIG_HOME"] = str(base)
        server.start(enable=True)
        environment = self.run.call_args_list[1].args[0]
        self.assertIn("RHREMOTE_SUNSHINE_CONFIG=" + str(base / "sunshine"), environment)
        del os.environ["XDG_CONFIG_HOME"]
        self.assertEqual(server.config_directory(), base / "sunshine")
        os.environ["RHREMOTE_SUNSHINE_CONFIG"] = str(self.home / "override")
        self.assertEqual(server.config_directory(), self.home / "override")

    def test_one_time_start_does_not_replace_saved_settings(self):
        os.environ["XDG_CONFIG_HOME"] = "relative"
        self.assertEqual(server.config_directory(), self.home / ".config/sunshine")
        os.environ["RHREMOTE_SUNSHINE_CONFIG"] = str(self.home / "temporary")
        server.start()
        self.assertFalse(server.saved_directory().exists())

    def test_invalid_configuration_directory_never_reaches_systemd(self):
        for value in ["relative", "/tmp/test\nport = 1", "/tmp/#test", "/tmp/test=value"]:
            os.environ["RHREMOTE_SUNSHINE_CONFIG"] = value
            with self.assertRaises(RuntimeError):
                server.start()
        self.run.assert_not_called()

    def test_wayland_and_missing_input_backends_are_rejected(self):
        os.environ["XDG_SESSION_TYPE"] = "wayland"
        with self.assertRaisesRegex(RuntimeError, "X11"):
            server.start()
        os.environ["XDG_SESSION_TYPE"] = "x11"
        self.access.return_value = False
        with self.assertRaisesRegex(RuntimeError, "uinput"):
            server.start()
        self.run.assert_called_once()

    def test_xtest_allows_keyboard_and_mouse_without_uinput(self):
        self.access.return_value = False
        self.run.return_value = subprocess.CompletedProcess([], 0, b'{"capabilities":{"xtest":true}}')
        self.assertTrue((server.prepare() / "sunshine.conf").exists())

    def test_occupied_companion_port_prevents_launch(self):
        self.listening.side_effect = lambda port: port == 47995
        with self.assertRaisesRegex(RuntimeError, "端口"):
            server.start()
        self.run.assert_called_once()


if __name__ == "__main__":
    unittest.main()
