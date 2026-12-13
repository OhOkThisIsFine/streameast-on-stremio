"""Local Stremio TV add-on for StreamEast's public broadcasts."""

import argparse
import json
import logging
import re
import secrets
import sys
from dataclasses import dataclass, field
from datetime import datetime
from html import escape
from http.client import HTTPException, IncompleteRead
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import Event as Stop
from threading import Lock
from time import monotonic
from urllib.parse import parse_qs, unquote, urlsplit
from urllib.request import HTTPRedirectHandler, build_opener

import continuity
import diagnostics
import provider
from catalog import SOCKET_TIMEOUT
from playback import playlist, transport_stream
from schedule import Event

_LOG = logging.getLogger(__name__)
MANIFEST = {
    "id": "local.streameast.sports",
    "name": "StreamEast",
    "description": "Live sports and upcoming events from StreamEast's public schedule.",
    "version": "1.0.0",
    "types": ["tv"],
    "resources": ["catalog", "meta", "stream"],
    "idPrefixes": ["streameast:"],
    "catalogs": [{"type": "tv", "id": "sports", "name": "StreamEast",
                  "extra": [{"name": "search"}]}],
}


def event_id(event: Event) -> str:
    return "streameast:" + event.path.strip("/").replace("/", ":")


def status(event: Event) -> str:
    if event.live:
        return "LIVE"
    if event.start:
        return datetime.fromtimestamp(event.start).astimezone().strftime("%a %H:%M %Z")
    return "Upcoming"


def poster(event: Event) -> bytes:
    # Keep long team names legible on TV cards.
    title = re.split(r" - | vs\.? ", event.name, maxsplit=1, flags=re.IGNORECASE)
    lines = "".join(
        f'<text x="24" y="{158 + n * 43}" font-size="{min(32, 520 // len(line))}">'
        f'{escape(line)}</text>' for n, line in enumerate(title) if line
    )
    return f"""<svg xmlns="http://www.w3.org/2000/svg" width="480" height="270">
    <rect width="480" height="270" fill="#101b32"/>
    <circle cx="429" cy="221" r="131" fill="none" stroke="#1a2e4f" stroke-width="48"/>
    <g font-family="Arial,sans-serif" font-weight="bold" fill="#ffffff">
    <text x="24" y="51" font-size="25" fill="#61ebc5">{escape(event.sport)}</text>
    <text x="24" y="86" font-size="20">{escape(status(event))}</text>{lines}</g></svg>""".encode()


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


def read_media(url: str, stop: Stop | None = None, budget: int | None = None) -> bytes:
    with build_opener(NoRedirect).open(url, timeout=SOCKET_TIMEOUT) as response:
        if stop is None and budget is None:
            return response.read()
        expected = response.length
        if budget is not None and expected is not None and expected > budget:
            raise continuity.OverBudget(expected)
        body = bytearray()
        while stop is None or not stop.is_set():
            if budget is not None and len(body) >= budget:
                if expected == len(body):
                    return bytes(body)
                raise continuity.OverBudget(budget + 1, len(body))
            try:
                chunk = response.read1(-1 if budget is None else budget - len(body))
            except (OSError, HTTPException) as exc:
                if budget is not None:
                    partial = len(exc.partial) if isinstance(exc, IncompleteRead) else 0
                    raise continuity.SampleInterrupted(len(body) + partial) from exc
                raise
            if not chunk:
                if expected is not None and len(body) != expected:
                    if budget is not None:
                        raise continuity.SampleInterrupted(len(body))
                    raise OSError("Incomplete media segment")
                return bytes(body)
            body.extend(chunk)
        raise InterruptedError


INDEX = "index.m3u8"


@dataclass
class Channel:
    url: str
    backups: tuple[provider.Option, ...] = ()
    key: str = field(default_factory=lambda: secrets.token_urlsafe())
    # Keep only links advertised by the current upstream playlists.
    windows: dict[str, dict[str, str]] = field(default_factory=dict)
    retry_lock: Lock = field(default_factory=Lock)
    engine: continuity.Engine | None = None
    media: tuple[str, bytes] | None = None

    def _read(self, name: str, parent: str) -> tuple[str, bytes]:
        # An in-flight old playlist must not overwrite the replacement's links.
        windows = self.windows
        url = self.url if name == INDEX else windows[parent][name]
        if name.endswith(".ts") and self.engine and self.engine.parent == parent:
            return "video/mp2t", self.engine.segment(name, url)
        data = read_media(url)
        if name.endswith(".ts"):
            try:
                return "video/mp2t", transport_stream(data)
            except ValueError:
                diagnostics.report("Unsupported or invalid segment", url)
                raise
        try:
            body, links = playlist(data, url, scope=name)
        except ValueError:
            diagnostics.report("Unsupported or invalid playlist", url)
            raise
        if next(iter(links)).endswith(".ts"):
            if self.engine and windows is self.windows:
                body, links = self.engine.observe(name, body, links, refresh=True)
            self.media = (name, body)
        windows[name] = links
        return "application/vnd.apple.mpegurl", body

    def _handoff(self, name: str, *, refresh: bool = False) -> tuple[str, bytes]:
        engine = self.engine
        assert engine
        body, links = engine.replacement(name) if refresh else engine.emergency(name)
        self.windows = {**self.windows, name: links}
        self.backups = ()
        return "application/vnd.apple.mpegurl", body

    def get(self, name: str) -> tuple[str, bytes]:
        engine = self.engine
        if engine and name == engine.parent and (engine.switched or engine.pending):
            with self.retry_lock:
                if engine.switched and not engine.pending:
                    try:
                        return self._handoff(name, refresh=True)
                    except provider.FETCH_ERRORS:
                        engine.pending = True
                if engine.pending:
                    try:
                        return self._handoff(name)
                    except provider.FETCH_ERRORS:
                        if engine.switched:
                            raise
                        engine.pending = False
        windows = self.windows
        parent = ""
        if name != INDEX:
            parent = next((p for p, links in windows.copy().items() if name in links), "")
            if not parent:
                raise KeyError(name)
        try:
            return self._read(name, parent)
        except provider.FETCH_ERRORS:
            # Only serialize recovery. Normal media downloads can proceed concurrently.
            with self.retry_lock:
                if self.windows is not windows:
                    return self._read(name, parent)
                while self.backups:
                    option, self.backups = self.backups[0], self.backups[1:]
                    url = provider.resolve(option)
                    if not url:
                        continue
                    candidate = Channel(url)
                    try:
                        if parent:
                            candidate._read(INDEX, "")
                            if parent != INDEX:
                                candidate._read(parent, INDEX)
                        response = candidate._read(name, parent)
                    except (KeyError, *provider.FETCH_ERRORS):
                        # A different variant or expired sequence cannot fill this request.
                        continue
                    self.url, self.windows = url, candidate.windows
                    if engine and candidate.media:
                        playlist_name, body = candidate.media
                        engine.observe(playlist_name, body, self.windows[playlist_name])
                    return response
                if engine and engine.peers:
                    if name.endswith(".m3u8"):
                        return self._handoff(name)
                    # Never return an unrelated video segment under an advertised URI.
                    # The next playlist reload can signal a discontinuity safely.
                    engine.pending = True
                raise


class Addon:
    def __init__(self, preferred: str = ""):
        self.preferred = preferred
        self.mirrors: list[str] = []
        self.events: dict[str, Event] = {}
        self.channels: dict[str, dict[str, Channel]] = {}
        self.lock = Lock()

    def refresh(self) -> None:
        mirrors, games = provider.discover(self.preferred)
        with self.lock:
            self.mirrors = mirrors
            self.events = {event_id(g): g for g in games}
            self.channels = {k: v for k, v in self.channels.items() if k in self.events}

    def streams(self, game: Event, base: str) -> list[dict]:
        sources = provider.broadcasts(self.mirrors, game)
        with self.lock:
            channels = self.channels.setdefault(event_id(game), {})
            for source in sources:
                alternatives = [s.url for s in sources if s.url != source.url]
                channel = Channel(source.url, source.backups)
                channel.engine = continuity.Engine(alternatives, read_media, source.url)
                if previous := channels.get(source.name):
                    if previous.url == source.url and previous.engine and previous.engine.urls == alternatives:
                        continue
                    channel.key = previous.key
                    channel.windows = previous.windows.copy()
                channels[source.name] = channel
        return [
            {"name": "StreamEast", "description": source.name,
             "url": f"{base}/live/{channels[source.name].key}/index.m3u8",
             "behaviorHints": {"notWebReady": True}}
            for source in sources
        ]

    def route(self, path: str, base: str) -> tuple[str, bytes]:
        def meta(game: Event) -> dict:
            return {
                "id": event_id(game), "type": "tv", "name": f"{status(game)} · {game.name}",
                "genres": [game.sport], "posterShape": "landscape",
                "poster": f"{base}/poster/{event_id(game)}.svg",
                "description": f"{game.sport} · {status(game)} · {game.name}",
                "behaviorHints": {"isLive": True},
            }

        result: dict
        if path == "/diagnostics.json":
            with self.lock:
                sessions = [c.engine for group in self.channels.values() for c in group.values()
                            if c.engine and c.engine.primary.view]
            result = {"issues": diagnostics.snapshot(), "playback": [s.status() for s in sessions]}
        elif path == "/manifest.json":
            result = MANIFEST
        elif match := re.fullmatch(r"/catalog/tv/sports(?:/([^/]+))?\.json", path):
            self.refresh()
            search = parse_qs(match[1] or "").get("search", [""])[0].casefold()
            result = {"metas": [meta(g) for g in self.events.values()
                                if search in f"{g.sport} {g.name}".casefold()]}
        elif match := re.fullmatch(r"/(meta/tv|stream/tv)/(streameast:[\w:-]+)\.json", unquote(path)):
            if not self.events:
                self.refresh()
            game = self.events.get(match[2])
            if match[1] == "stream/tv":
                result = {"streams": self.streams(game, base) if game else []}
            else:
                result = {"meta": meta(game) if game else None}
        elif match := re.fullmatch(r"/poster/(streameast:[\w:-]+)\.svg", unquote(path)):
            return "image/svg+xml", poster(self.events[match[1]])
        elif match := re.fullmatch(r"/live/([\w-]+)/([\w.-]+)", path):
            with self.lock:
                channel = next((c for group in self.channels.values()
                                for c in group.values() if c.key == match[1]), None)
            if not channel:
                raise KeyError(path)
            return channel.get(match[2])
        else:
            raise KeyError(path)
        return "application/json", json.dumps(result).encode()


def make_server(port: int, preferred: str = "") -> ThreadingHTTPServer:
    addon = Addon(preferred)

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, format: str, *args) -> None:
            pass  # Avoid writing per-playback links into logs.

        def do_OPTIONS(self) -> None:
            self.send_response(204)
            self.send_header("Access-Control-Allow-Origin", "*")
            self.send_header("Access-Control-Allow-Methods", "GET, HEAD, OPTIONS")
            self.send_header("Access-Control-Allow-Headers", "*")
            self.end_headers()

        def do_HEAD(self) -> None:
            self.do_GET()

        def do_GET(self) -> None:
            try:
                mime, body = addon.route(urlsplit(self.path).path, base)
                code = 200
            except KeyError:
                code, mime, body = 404, "application/json", b'{"error":"Not found"}'
            except provider.FETCH_ERRORS as exc:
                _LOG.warning("StreamEast response unavailable (%s)", type(exc).__name__)
                code, mime, body = 502, "application/json", b'{"error":"Source unavailable"}'
            self.send_response(code)
            self.send_header("Content-Type", mime)
            self.send_header("Content-Length", str(len(body)))
            if urlsplit(self.path).path != "/diagnostics.json":
                self.send_header("Access-Control-Allow-Origin", "*")
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            if self.command != "HEAD":
                try:
                    self.wfile.write(body)
                except ConnectionError:
                    pass

    class Server(ThreadingHTTPServer):
        # On Windows SO_REUSEADDR permits a second launcher to take live requests.
        allow_reuse_address = sys.platform != "win32"

        def service_actions(self) -> None:
            now = monotonic()
            with addon.lock:
                for group in addon.channels.values():
                    for channel in group.values():
                        if channel.engine and channel.engine.last:
                            channel.engine.expire(now)

    server = Server(("127.0.0.1", port), Handler)
    base = f"http://127.0.0.1:{server.server_port}"
    return server


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=7000)
    parser.add_argument("--mirror", default="", help="Preferred listed origin, e.g. https://www.streameast.ga")
    args = parser.parse_args()
    with make_server(args.port, args.mirror.rstrip("/")) as server:
        print(f"Install in Stremio: http://127.0.0.1:{server.server_port}/manifest.json", flush=True)
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass
