"""Check tracked files and Windows deliverables for local paths without printing matches."""

import argparse
import io
import os
import re
import subprocess
import sys
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo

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


def release_files(root: Path) -> dict[str, bytes]:
    guide, separator, _ = (
        (root / "README.md").read_text(encoding="utf-8").partition("\n---\n")
    )
    if not separator:
        raise ValueError("Missing README divider before developer links")
    # The reader already has the ZIP. Its download link belongs only on GitHub.
    guide = re.sub(r"(?m)^\[.+\]\[windows-zip\]\n\n", "", guide)
    text = guide.rstrip().replace("**", "").replace("`", "") + "\n"
    return {
        "README.txt": text.replace("\n", "\r\n").encode("utf-8-sig"),
        "Install-Stremio.ps1": (root / "Install-Stremio.ps1").read_bytes(),
        "Start StreamEast.cmd": (root / "Start StreamEast.cmd").read_bytes(),
        **{
            name: (root / "target" / "release" / name).read_bytes() for name in BINARIES
        },
    }


def package(files: dict[str, bytes]) -> bytes:
    # Fixed metadata keeps local paths, timestamps and extra fields out of the ZIP.
    buffer = io.BytesIO()
    with ZipFile(buffer, "w") as archive:
        for name, data in files.items():
            archive.writestr(ZipInfo(name), data, compress_type=ZIP_DEFLATED)
    return buffer.getvalue()


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--build", action="store_true", help="create a new Windows ZIP")
    parser.add_argument("archive", nargs="?", type=Path, help="ZIP to verify or create")
    args = parser.parse_args()
    if args.archive is None:
        if args.build:
            parser.error("--build requires a ZIP path")
        return check(checkout())

    files = release_files(ROOT)
    if check(files.items()):
        return 1
    expected = package(files)
    if args.build:
        with args.archive.open("xb") as output:
            output.write(expected)
    if args.archive.read_bytes() != expected:
        sys.exit("ZIP differs from the Windows package for this build.")
    print("ZIP matches the verified files and metadata.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
