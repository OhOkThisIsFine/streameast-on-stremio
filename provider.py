"""Discover games and request the site's native HLS output for free broadcasts."""

import json
import logging
import os
import re
import subprocess
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from functools import cache
from html import unescape
from http.client import HTTPException
from http.cookiejar import CookieJar
from pathlib import Path
from urllib.parse import urlsplit
from urllib.request import HTTPCookieProcessor, build_opener

from schedule import Event, parse_directory, parse_mirror

DIRECTORY = "https://gostreameast.link/"
AGENT = "StreamEast-on-Stremio/1.0"
FETCH_ERRORS = (OSError, HTTPException, ValueError)
_LOG = logging.getLogger(__name__)


@dataclass(frozen=True)
class Broadcast:
    name: str
    url: str


class Visit:
    """One anonymous visit. The directory and mirrors redirect to versioned hosts."""

    def __init__(self) -> None:
        self.http = build_opener(HTTPCookieProcessor(CookieJar()))
        self.http.addheaders = [("User-Agent", AGENT)]

    def page(self, url: str) -> tuple[str, str]:
        with self.http.open(url) as response:
            target = urlsplit(response.url)
            if target.scheme != "https":
                raise ValueError("Expected HTTPS")
            return "https://" + target.netloc, response.read().decode("utf-8", "replace")


def _try_pages(visit: Visit, mirrors: list[str], path: str):
    for mirror in mirrors:
        try:
            origin, html = visit.page(mirror + path)
            if re.fullmatch(r"https://(?:v\d+|www)\.(?:the)?streameast\.[a-z]+", origin):
                yield origin, html
        except FETCH_ERRORS as error:
            _LOG.warning("Mirror %s unavailable (%s)", mirror, type(error).__name__)


def discover(preferred: str = "") -> tuple[list[str], list[Event]]:
    visit = Visit()
    _, directory = visit.page(DIRECTORY)
    mirrors, games = parse_directory(directory)
    if preferred:
        if preferred not in mirrors:
            raise ValueError("Preferred mirror is not on the current directory")
        mirrors.remove(preferred)
        mirrors.insert(0, preferred)
    if not mirrors:
        raise ValueError("No mirrors in the StreamEast directory")

    # Mirrors replicate the same site. Merge the directory with one complete sport menu.
    events = {game.path: game for game in games}
    sports = []
    for origin, homepage in _try_pages(visit, mirrors, "/"):
        sports, featured = parse_mirror(homepage)
        if not sports and not featured:
            continue
        mirrors = [origin, *(m for m in mirrors if m.split(".", 1)[1] != origin.split(".", 1)[1])]

        events.update((e.path, e) for e in featured)
        break

    def sport_events(path: str) -> list[Event]:
        for _, page in _try_pages(visit, mirrors, path):
            if "se-live-matches" in page or "data-mac-id" in page:
                return parse_mirror(page)[1]
        return []

    with ThreadPoolExecutor() as pool:
        for rows in pool.map(sport_events, sports):
            events.update((e.path, e) for e in rows)
    free = (event for event in events.values() if not event.premium)
    return mirrors, sorted(free, key=lambda e: (not e.live, e.start or 0, e.sport))


@cache
def _library(url: str) -> str:
    # The independent JS runner checks the exact content hash before loading the library.
    return Visit().page(url)[1]


def _native_url(origin: str, html: str) -> str | None:
    boot = re.search(r"var\s+_seEsBoot\s*=\s*(\{.*?\})\s*;", html)
    script = re.search(r'src="(/js/se-es-main\.js(?:\?[^"]*)?)"', html)
    if not boot or not script:
        return None
    config = json.loads(boot[1])
    if config.get("hs") != "https://hs.embedse.com/v/hs":
        return None
    message = {"library": _library(origin + unescape(script[1])), "config": config,
               "origin": origin, "userAgent": AGENT}
    process = subprocess.run(
        ["node", "--permission", "--allow-net", "--disallow-code-generation-from-strings",
         str(Path(__file__).with_name("native.cjs"))],
        input=json.dumps(message), text=True, capture_output=True, check=False,
        creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
        env={k: os.environ[k] for k in ("SystemRoot", "PATH") if k in os.environ},
    )
    if process.returncode:
        _LOG.warning("Player changed or Node.js failed. Check the player version and Node.js 26.")
        return None
    url = json.loads(process.stdout).get("url")
    if isinstance(url, str) and url.startswith("https://hs.embedse.com/"):
        return url
    return None


def _choices(path: str, html: str) -> dict[str, str]:
    choices = {}
    for attrs, body in re.findall(r"<a\b([^>]*)>(.*?)</a>", html, re.DOTALL):
        classes = re.search(r'class="([^"]+)"', attrs)
        if not classes or "stream-alt-item" not in classes[1].split():
            continue
        if "stream-alt-item-pro" in classes[1] or "stream-alt-free-badge" not in body:
            continue
        link = re.search(r'href="([^"]+)"', attrs)
        label = re.search(r'<span class="stream-alt-name">([^<]+)</span>', body)
        if link and label and re.fullmatch(re.escape(path) + r"\d+", link[1]):
            choices[link[1]] = unescape(label[1]).strip()
    return choices


def broadcasts(mirrors: list[str], game: Event) -> list[Broadcast]:
    visit = Visit()
    for origin, page in _try_pages(visit, mirrors, game.path):
        choices = _choices(game.path, page)
        if choices or "se-player-root" in page:
            break
    else:
        return []

    if not choices:
        choices = {game.path + "1": game.sport}

    def resolve(path: str) -> Broadcast | None:
        try:
            if path == game.path + "1":
                host, html = origin, page
            else:
                host, html = visit.page(origin + path)
                if host != origin:
                    return None
            url = _native_url(host, html)
            return Broadcast(choices[path], url) if url else None
        except FETCH_ERRORS as error:
            _LOG.warning("Could not load %s (%s)", choices[path], type(error).__name__)
            return None

    with ThreadPoolExecutor() as pool:
        return [stream for stream in pool.map(resolve, choices) if stream]
