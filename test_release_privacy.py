"""Exercise the release privacy check with synthetic paths only."""

import io
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path, PurePosixPath, PureWindowsPath
from tempfile import TemporaryDirectory
from urllib.parse import quote
from zipfile import ZIP_DEFLATED, ZipFile

from scripts.check_paths import BINARIES, check, package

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
                        result = check([("binary", example.encode(encoding))])
                    self.assertEqual(result, 1)
                    self.assertNotIn("example-person", output.getvalue())

    def test_zip_checks_metadata_and_compressed_contents(self):
        home = HOME.encode()
        with TemporaryDirectory() as temp:
            path = Path(temp) / "release.zip"
            for leak in ("none", "metadata", "contents"):
                with ZipFile(path, "w", compression=ZIP_DEFLATED) as archive:
                    if leak == "metadata":
                        archive.comment = home
                    archive.writestr(BINARIES[0], b"/build/src/main.rs")
                    archive.writestr(BINARIES[1], home if leak == "contents" else b"ok")
                output = io.StringIO()
                with redirect_stdout(output), redirect_stderr(output):
                    self.assertEqual(check(package(path)), int(leak != "none"))
                self.assertNotIn("example-person", output.getvalue())
