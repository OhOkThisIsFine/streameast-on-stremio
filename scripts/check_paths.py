"""Check tracked files and Windows deliverables for local paths without printing matches."""

import os
import re
import subprocess
import sys
from pathlib import Path
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[1]
BINARIES = ("streameast.exe", "streameast-launcher.exe")
PROFILE = re.compile(
    rb"(?:[a-z]:/+(?:users|documents and settings)|/(?:users|home))/+[^/\s]"
)


def normalize(data: bytes) -> bytes:
    # The ASCII path prefixes also occur in UTF-16 strings in Windows binaries.
    return (
        data.replace(b"\0", b"")
        .lower()
        .replace(b"\\", b"/")
        .replace(b"%5c", b"/")
        .replace(b"%2f", b"/")
    )


def local_paths() -> set[bytes]:
    roots = {ROOT, Path.home()}
    for var in ("CARGO_HOME", "RUSTUP_HOME", "USERPROFILE"):
        if value := os.getenv(var):
            roots.add(Path(value).resolve())
    return {
        normalize(str(root).encode(encoding))
        for root in roots
        if root.parent != root
        for encoding in ("utf-8", "utf-16-le")
    }


def check(files) -> int:
    prefixes = local_paths()
    failures = 0
    count = 0
    for name, content in files:
        count += 1
        data = normalize(content)
        if PROFILE.search(data) or any(prefix in data for prefix in prefixes):
            failures += 1
            print(f"Local path detected in {name}", file=sys.stderr)
    print(f"Checked {count} items for local paths, {failures} flagged.")
    return int(bool(failures))


def checkout():
    names = subprocess.check_output(["git", "ls-files", "-z"], cwd=ROOT)
    for raw in names.split(b"\0"):
        if raw:
            name = os.fsdecode(raw)
            yield name, (ROOT / name).read_bytes()
    for name in BINARIES:
        yield name, (ROOT / "target" / "release" / name).read_bytes()


def package(path: Path):
    with ZipFile(path) as archive:
        if not set(BINARIES).issubset(archive.namelist()):
            raise ValueError("Missing Windows release binaries")
        yield "ZIP comment", archive.comment
        for index, item in enumerate(archive.infolist(), 1):
            # Archive names and comments may themselves contain personal data.
            yield (
                f"ZIP entry {index} metadata",
                item.filename.encode() + item.extra + item.comment,
            )
            yield f"ZIP entry {index}", archive.read(item)


if __name__ == "__main__":
    if len(sys.argv) > 2:
        sys.exit("Usage: python scripts/check_paths.py [archive.zip]")
    sys.exit(check(package(Path(sys.argv[1])) if len(sys.argv) == 2 else checkout()))
