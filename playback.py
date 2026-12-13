"""Translate native HLS playlists and MPEG transport streams for Stremio."""

import gzip
import re
import zlib
from hashlib import sha256
from io import BytesIO
from urllib.parse import urljoin, urlsplit

from PIL import Image

import diagnostics

_MEDIA_HOST = re.compile(
    r"(?:(?:[a-z0-9-]+\.)*(?:tiktokcdn(?:-us|-eu)?|embedse)\.com"
    r"|images-wixmp-7ef3383b5fd80a9f5a5cc686\.wixmp\.com)(?::443)?",
    re.IGNORECASE | re.ASCII,
)
_TAGS = {
    "#EXT-X-VERSION", "#EXT-X-INDEPENDENT-SEGMENTS", "#EXT-X-TARGETDURATION",
    "#EXT-X-MEDIA-SEQUENCE", "#EXT-X-PLAYLIST-TYPE", "#EXT-X-ENDLIST",
    "#EXT-X-DISCONTINUITY", "#EXT-X-DISCONTINUITY-SEQUENCE", "#EXT-X-PROGRAM-DATE-TIME",
}


def playlist(data: bytes, base: str, *, scope: str = "") -> tuple[bytes, dict[str, str]]:
    """Return local relative paths and their upstream URLs, scoped to this playlist."""
    lines = data.decode("utf-8-sig").splitlines()
    if not lines or lines[0] != "#EXTM3U":
        raise ValueError("Expected an HLS playlist")
    output = [lines[0]]
    links: dict[str, str] = {}
    suffix = ""
    pending = ""
    sequence = None
    timestamp = ""
    for line in lines[1:]:
        line = line.strip()
        if not line:
            continue
        if line.startswith("#"):
            tag, _, arg = line.partition(":")
            if not tag.startswith("#EXT"):
                continue
            if "URI=" in arg.upper():
                raise ValueError("Embedded URI unsupported")
            if tag in ("#EXTINF", "#EXT-X-STREAM-INF"):
                kind = ".ts" if tag == "#EXTINF" else ".m3u8"
                if not arg or pending or (suffix and suffix != kind):
                    raise ValueError("Invalid or mixed playlist")
                suffix, pending = kind, line
            elif tag == "#EXT-X-MEDIA-SEQUENCE":
                if links or sequence is not None or not arg.isdecimal():
                    raise ValueError("Invalid media sequence")
                sequence = int(arg)
            elif tag == "#EXT-X-PROGRAM-DATE-TIME":
                timestamp = arg
            elif tag not in _TAGS:
                raise ValueError("Unsupported HLS tag")
            output.append(line)
            continue
        url = urljoin(base, line)
        parsed = urlsplit(url)
        if not pending:
            raise ValueError("Missing segment or variant tag")
        if parsed.scheme != "https" or not _MEDIA_HOST.fullmatch(parsed.netloc):
            diagnostics.report("Unsupported media host", url)
            raise ValueError("Unexpected media URI")
        if suffix == ".m3u8" and parsed.hostname != "hs.embedse.com":
            diagnostics.report("Unsupported playlist host", url)
            raise ValueError("Unexpected playlist host")
        if suffix == ".ts" and parsed.path.lower().endswith(".m3u8"):
            raise ValueError("Nested media playlist")
        # Keep local names stable when the same broadcast gets new signed URLs.
        # Never guess a segment from its position in a moving live window.
        identity = url
        if scope and suffix == ".m3u8":
            identity = f"{scope}:{len(links)}:{pending}"
        elif scope and sequence is not None:
            identity = f"{scope}:{sequence}:{timestamp}:{pending}"
            sequence += 1
        name = sha256(identity.encode()).hexdigest() + suffix
        links[name] = url
        output.append(name)
        pending = timestamp = ""
    if pending or not links:
        raise ValueError("Missing media URI")
    return ("\n".join(output) + "\n").encode(), links


def _png_payload(data: bytes) -> bytes:
    # Some feeds place TS after the 1x1 image's IDAT chunk, before the IEND trailer.
    if data[16:24] == b"\0\0\0\1\0\0\0\1" and data[37:41] == b"IDAT":
        start = 33 + 12 + int.from_bytes(data[33:37], "big")
        if data[start:start + 1] == b"G" and data[-8:-4] == b"IEND":
            return data[start:-12]
    # Apply Pillow's pixel budget to the image and to the expanded RGB payload.
    budget = Image.MAX_IMAGE_PIXELS
    with Image.open(BytesIO(data), formats=["PNG"]) as image:
        if not budget or image.width * image.height > budget:
            raise ValueError("Image exceeds pixel budget")
        rgb = image.convert("RGB").tobytes()
    # KWP1 carries raw TS. The gzip variant has an opaque eight-byte prefix.
    offset = 4 if rgb.startswith(b"KWP1") else 8
    size = int.from_bytes(rgb[offset:offset + 4], "big")
    start = offset + 4
    if not size or start + size > len(rgb):
        raise ValueError("Invalid media length")
    payload = rgb[start:start + size]
    if offset == 4:
        return payload
    with gzip.GzipFile(fileobj=BytesIO(payload), mode="rb") as stream:
        decoded = stream.read(budget * 3 + 1)
    if len(decoded) > budget * 3:
        raise ValueError("Media exceeds RGB budget")
    return decoded


def transport_stream(data: bytes) -> bytes:
    """Validate raw TS or recover it from the native player’s RGB representation."""
    if data.startswith(b"\x89PNG\r\n\x1a\n"):
        try:
            data = _png_payload(data)
        except (OSError, EOFError, zlib.error, Image.DecompressionBombError) as exc:
            raise ValueError("Invalid media image") from exc
    # Every 188-byte MPEG-TS packet starts with sync byte 0x47.
    if not data or len(data) % 188 or data[::188].strip(b"\x47"):
        raise ValueError("Invalid MPEG transport stream")
    return data
