"""Check the launcher against real loopback listeners without opening the desktop app."""

import json
import sys
import unittest
from pathlib import Path
from unittest.mock import Mock, patch
from urllib.request import urlopen

import addon
import launcher

APP = Path("Stremio") / "stremio-shell-ng.exe"


class LauncherTests(unittest.TestCase):
    def test_serves_until_exit_and_releases_port(self):
        server = addon.make_server(0)
        port = server.server_port

        def check_service():
            with urlopen(f"http://127.0.0.1:{port}/manifest.json") as response:
                self.assertEqual(json.load(response)["id"], addon.MANIFEST["id"])

        with (
            patch.object(addon, "make_server", return_value=server),
            patch.object(launcher, "start") as start,
            patch.object(launcher, "wait_for_instance", side_effect=lambda app: check_service()) as handoff,
        ):
            start.return_value.wait.side_effect = check_service
            launcher.launch(APP, port)
            start.assert_called_once_with(APP)
            handoff.assert_called_once_with(APP)
        with addon.make_server(port):
            pass

    def test_second_launch_leaves_first_listener_running(self):
        with addon.make_server(0) as first, patch.object(launcher, "start") as start:
            launcher.launch(APP, first.server_port)
            start.assert_called_once_with(APP)
            start.return_value.wait.assert_not_called()
            self.assertGreaterEqual(first.fileno(), 0)

    def test_failure_to_start_app_releases_port(self):
        server = addon.make_server(0)
        with (
            patch.object(addon, "make_server", return_value=server),
            patch.object(launcher, "start", side_effect=FileNotFoundError),
            self.assertRaises(FileNotFoundError),
        ):
            launcher.launch(APP, server.server_port)
        self.assertEqual(server.fileno(), -1)

    def test_helper_failure_still_opens_app(self):
        with (
            patch.object(addon, "make_server", side_effect=PermissionError),
            patch.object(launcher, "start") as start,
            self.assertRaises(PermissionError),
        ):
            launcher.launch(APP)
        start.assert_called_once_with(APP)

    @unittest.skipUnless(sys.platform == "win32", "Windows tray handoff")
    def test_handoff_tracks_only_the_installed_app(self):
        import psutil

        original = Mock(info={"name": APP.name})
        original.exe.return_value = str(APP)
        other = Mock(info={"name": APP.name})
        other.exe.return_value = str(Path("Other") / APP.name)
        gone = Mock(info={"name": APP.name})
        gone.exe.side_effect = psutil.NoSuchProcess(1)
        with patch.object(psutil, "process_iter", return_value=[gone, other, original]):
            launcher.wait_for_instance(APP)
        original.wait.assert_called_once_with()
        other.wait.assert_not_called()
