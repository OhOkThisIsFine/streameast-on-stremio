"""Exercise the release privacy check with synthetic paths only."""

import io
import sys
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path, PurePosixPath, PureWindowsPath
from tempfile import TemporaryDirectory
from unittest.mock import patch
from urllib.parse import quote
from zipfile import ZipFile

from scripts import check_paths

HOME = str(PurePosixPath("/", "home", "example-person"))


class ReleasePrivacyTests(unittest.TestCase):
    def test_profile_paths_without_echoing_the_match(self):
        examples = (
            str(PureWindowsPath("C:/", "Users", "example-person", "cache")),
            HOME,
            quote(str(PurePosixPath("/", "Users", "example-person", "git")), safe=""),
        )
        for example in examples:
            for encoding in ("utf-8", "utf-16-le", "utf-16-be"):
                with self.subTest(encoding=encoding):
                    output = io.StringIO()
                    with redirect_stdout(output), redirect_stderr(output):
                        result = check_paths.check(
                            [("binary", example.encode(encoding))]
                        )
                    self.assertEqual(result, 1)
                    self.assertNotIn("example-person", output.getvalue())


class WindowsPackageTests(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = Path(temp.name)
        self.enterContext(patch.object(check_paths, "ROOT", root))
        self.output = io.StringIO()
        self.enterContext(redirect_stdout(self.output))
        self.enterContext(redirect_stderr(self.output))
        (root / "README.md").write_text(
            "[**Download**][windows-zip]\n\n**Setup**\n\n---\n\n"
            "[windows-zip]: https://example.org/download.zip"
        )
        for script in ("Install-Stremio.ps1", "Start StreamEast.cmd"):
            (root / script).write_bytes(b"script")
        release = root / "target" / "release"
        release.mkdir(parents=True)
        for name in check_paths.BINARIES:
            (release / name).write_bytes(b"worker")
        self.path = root / "test.zip"

    def run_cli(self, *args):
        with patch.object(sys, "argv", ["check_paths.py", *args, str(self.path)]):
            return check_paths.main()

    def test_package_includes_only_the_windows_setup_files(self):
        self.assertEqual(self.run_cli("--build"), 0)
        self.assertEqual(self.run_cli(), 0)
        with ZipFile(self.path) as archive:
            self.assertCountEqual(
                archive.namelist(),
                [
                    "README.txt",
                    "Install-Stremio.ps1",
                    "Start StreamEast.cmd",
                    "streameast.exe",
                    "streameast-launcher.exe",
                ],
            )
            self.assertEqual(
                archive.read("README.txt").decode("utf-8-sig"), "Setup\r\n"
            )
        with self.assertRaises(FileExistsError):
            self.run_cli("--build")

    def test_rejects_modified_files_and_metadata(self):
        files = check_paths.release_files(check_paths.ROOT)
        for change in ("missing", "extra", "modified", "comment", "duplicate"):
            with self.subTest(change=change):
                changed = files.copy()
                if change == "missing":
                    del changed["Install-Stremio.ps1"]
                elif change == "extra":
                    changed["example-person.log"] = b"debug"
                elif change == "modified":
                    changed["streameast.exe"] = b"other"
                self.path.write_bytes(check_paths.package(changed))
                with ZipFile(self.path, "a") as archive:
                    if change == "comment":
                        archive.comment = HOME.encode()
                    elif change == "duplicate":
                        with self.assertWarns(UserWarning):
                            archive.writestr("streameast.exe", b"worker")
                with self.assertRaisesRegex(SystemExit, "ZIP differs"):
                    self.run_cli()
        self.assertNotIn("example-person", self.output.getvalue())

    def test_refuses_to_package_a_local_path(self):
        binary = check_paths.ROOT / "target" / "release" / "streameast.exe"
        binary.write_bytes(HOME.encode())
        self.assertEqual(self.run_cli("--build"), 1)
        self.assertFalse(self.path.exists())
        self.assertNotIn("example-person", self.output.getvalue())
