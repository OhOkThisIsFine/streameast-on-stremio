import gzip
import unittest
from io import BytesIO
from unittest.mock import patch

from PIL import Image

from playback import playlist, transport_stream

BASE = "https://hs.embedse.com/live/main.m3u8"
HEADER = "#EXTM3U\n#EXT-X-VERSION:3\n"
SEGMENT = "#EXTINF:6,\n"
VARIANT = "#EXT-X-STREAM-INF:BANDWIDTH=1000000\n"
PACKET = b"\x47" + bytes(187)


def wrap(header: bytes, payload: bytes, size: int | None = None) -> bytes:
    count = len(payload) if size is None else size
    rgb = header + count.to_bytes(4, "big") + payload
    # The last row includes extra bytes outside the declared payload.
    rgb += bytes(3 - len(rgb) % 3)
    buffer = BytesIO()
    Image.frombytes("RGB", (len(rgb) // 3, 1), rgb).save(buffer, format="PNG")
    return buffer.getvalue()


class PlaybackTests(unittest.TestCase):
    def test_media_playlist_replaces_segments_and_preserves_sequence(self):
        tags = HEADER + "#EXT-X-TARGETDURATION:6\n#EXT-X-MEDIA-SEQUENCE:42\n"
        first = "https://p16-common-sign.tiktokcdn-us.com/a.image?x=1&y=2"
        second = "https://p16.tiktokcdn-eu.com/b.image"
        data = (tags + SEGMENT + first + "\n" + SEGMENT + second).encode()
        rewritten, links = playlist(data, BASE)
        a, b = links
        self.assertRegex(a, r"^[0-9a-f]+\.ts$")
        self.assertEqual(links, {a: first, b: second})
        self.assertEqual(rewritten.decode(), tags + SEGMENT + a + "\n" + SEGMENT + b + "\n")
        self.assertEqual(playlist(data, BASE), (rewritten, links))

    def test_wix_host_is_exact_and_only_serves_https_segments(self):
        host = "images-wixmp-7ef3383b5fd80a9f5a5cc686.wixmp.com"
        url = f"https://{host}/image"
        rewritten, links = playlist((HEADER + SEGMENT + url).encode(), BASE)
        name, = links
        self.assertEqual(links[name], url)
        self.assertTrue(name.endswith(".ts"))
        self.assertEqual(rewritten.decode(), HEADER + SEGMENT + name + "\n")
        for line in (
            VARIANT + url, SEGMENT + f"http://{host}/image", SEGMENT + f"https://{host}:8443/image",
            SEGMENT + f"https://other.{host}/image", SEGMENT + "https://images-wixmp-other.wixmp.com/image",
        ):
            with self.subTest(line=line), self.assertRaises(ValueError):
                playlist((HEADER + line).encode(), BASE)

    def test_master_playlist_resolves_relative_variant(self):
        data = (HEADER + VARIANT + "low/main.m3u8?sport=live\n").encode()
        rewritten, links = playlist(data, BASE)
        name, = links
        self.assertEqual(links[name], "https://hs.embedse.com/live/low/main.m3u8?sport=live")
        self.assertRegex(name, r"^[0-9a-f]+\.m3u8$")
        self.assertEqual(rewritten.decode(), HEADER + VARIANT + name + "\n")

    def test_rejects_incomplete_mixed_or_unsupported_playlists(self):
        for line in (
            "", "a.ts", SEGMENT, SEGMENT + "other.m3u8", SEGMENT + SEGMENT + "a.ts",
            VARIANT + "other.m3u8\n" + SEGMENT + "a.ts",
            '#EXT-X-KEY:METHOD=AES-128,URI="k"\n' + SEGMENT + "a.ts",
            '#EXT-X-MAP:URI="init"\n' + SEGMENT + "a.ts",
            '#EXT-X-STREAM-INF:URI="init"\nother.m3u8',
        ):
            with self.subTest(line=line), self.assertRaises(ValueError):
                playlist((HEADER + line).encode(), BASE)
        with self.assertRaises(ValueError):
            playlist(b"<html>Error</html>", BASE)

    def test_rejects_unknown_or_non_https_hosts(self):
        for url in (
            "http://a.tiktokcdn.com/a", "https://tiktokcdn.com.evil.invalid/a",
            "//127.0.0.1/a", "//notembedse.com/a", "//example.org@a.embedse.com/a",
            "//hs.embedse.com:1234/a", "file:///a.ts",
        ):
            with self.subTest(url=url), self.assertRaises(ValueError):
                playlist((HEADER + SEGMENT + url).encode(), BASE)

    def test_transport_stream_and_png_wrappers(self):
        stream = PACKET * 3
        self.assertEqual(transport_stream(stream), stream)
        self.assertEqual(transport_stream(wrap(b"KWP1", stream)), stream)
        self.assertEqual(transport_stream(wrap(b"abcdefgh", gzip.compress(stream))), stream)
        pixel = BytesIO()
        Image.new("RGBA", (1, 1)).save(pixel, format="PNG")
        png = pixel.getvalue()
        self.assertEqual(transport_stream(png[:-12] + stream + png[-12:]), stream)

    def test_gzip_budget_limits_expanded_payload(self):
        data = wrap(b"abcdefgh", gzip.compress(PACKET * 3))
        with Image.open(BytesIO(data)) as image:
            budget = image.width * image.height
        with patch.object(Image, "MAX_IMAGE_PIXELS", budget), self.assertRaisesRegex(ValueError, "RGB"):
            transport_stream(data)

    def test_rejects_non_video_and_corrupt_packets(self):
        for data in (
            b"", b"<html>", b"\x89PNG\r\n\x1a\n", PACKET + bytes(188), PACKET[:-1],
            b"junk" + PACKET, wrap(b"KWP1", bytes(188)), wrap(b"KWP1", PACKET, size=376),
            wrap(b"abcdefgh", b"not gzip"), wrap(b"abcdefgh", gzip.compress(PACKET)[:-1]),
        ):
            with self.subTest(size=len(data)), self.assertRaises(ValueError):
                transport_stream(data)
