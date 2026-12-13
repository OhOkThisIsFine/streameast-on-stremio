"""Find each free server across the current mirrors and resolve it on demand."""

import json
import logging
import os
import re
import subprocess
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, replace
from functools import cache
from html import unescape
from pathlib import Path
from urllib.parse import urljoin, urlsplit

import diagnostics
from catalog import AGENT, DIRECTORY, FETCH_ERRORS, Visit, discover, is_mirror
from schedule import Event

__all__ = ["DIRECTORY", "FETCH_ERRORS", "Broadcast", "Option", "Visit", "broadcasts", "discover", "resolve"]

_LOG = logging.getLogger(__name__)


@dataclass(frozen=True)
class Option:
    origin: str
    path: str
    name: str


@dataclass(frozen=True)
class Broadcast:
    name: str
    url: str
    backups: tuple[Option, ...] = ()


@cache
def _library(url: str) -> str:
    # The independent JS runner checks the exact content hash before loading the library.
    return Visit().page(url)[1]


def _report_player(origin: str, html: str) -> None:
    # The site also embeds an invisible sign-in frame and an unrelated chat.
    for frame in re.findall(r"<iframe\b[^>]*>", html, re.IGNORECASE):
        if re.search(r"\shidden(?:\s|=|>)|display\s*:\s*none|live chat", frame, re.IGNORECASE):
            continue
        source = re.search(r"""\bsrc=["']([^"']+)""", frame, re.IGNORECASE)
        if not source:
            continue
        url = urljoin(origin, unescape(source[1]))
        host = urlsplit(url)
        if host.hostname == "auth.streamea.st":
            continue
        if host.path.lower().endswith("/clearkeyembed.php"):
            diagnostics.report("Unsupported protected player", url)
        else:
            diagnostics.report("Unsupported embedded player", url)
        return
    diagnostics.report("Unsupported player", origin)


def _native_url(origin: str, html: str) -> str | None:
    boot = re.search(r"var\s+_seEsBoot\s*=\s*(\{.*?\})\s*;", html)
    script = re.search(r'src="(/js/se-es-main\.js(?:\?[^"]*)?)"', html)
    if not boot or not script:
        _report_player(origin, html)
        return None
    config = json.loads(boot[1])
    endpoint = config.get("hs")
    if endpoint != "https://hs.embedse.com/v/hs":
        diagnostics.report("Unsupported player host", endpoint if isinstance(endpoint, str) else origin)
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
        diagnostics.report("Player version or Node error", origin)
        return None
    url = json.loads(process.stdout).get("url")
    if isinstance(url, str) and url.startswith("https://hs.embedse.com/"):
        return url
    if isinstance(url, str) and url:
        diagnostics.report("Unsupported playlist host", url)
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
            name = " ".join(unescape(label[1]).split())
            if name:
                choices[link[1]] = name
    return choices


def resolve(option: Option, page: str | None = None) -> str | None:
    """Use a fresh page for a backup so its playback link has not aged."""
    try:
        if page is None:
            host, page = Visit().page(option.origin + option.path)
            if host != option.origin:
                return None
        return _native_url(option.origin, page)
    except FETCH_ERRORS as error:
        _LOG.warning("Broadcast unavailable on %s (%s)", option.origin, type(error).__name__)
        return None


def broadcasts(mirrors: list[str], game: Event) -> list[Broadcast]:
    if game.premium:
        return []

    def menu(mirror: str):
        try:
            origin, page = Visit(mirrors).page(mirror + game.path)
            if is_mirror(origin):
                return origin, page
        except FETCH_ERRORS as error:
            _LOG.warning("Game unavailable on %s (%s)", mirror, type(error).__name__)
        return None

    # Keep both number and label. A mirror may use the same number for another feed.
    groups: dict[tuple[str, str], list[Option]] = {}
    pages: dict[str, str] = {}
    with ThreadPoolExecutor() as pool:
        for result in pool.map(menu, dict.fromkeys(mirrors)):
            if not result:
                continue
            origin, page = result
            if origin in pages:
                continue
            pages[origin] = page
            choices = _choices(game.path, page)
            if not choices and "se-player-root" in page and not re.search(r"<a\b[^>]*stream-alt-item", page):
                choices = {game.path + "1": game.sport}
            for path, name in choices.items():
                key = (path, name.casefold())
                groups.setdefault(key, []).append(Option(origin, path, name))

        def select(options: list[Option]) -> tuple[str, list[Option]] | None:
            for index, option in enumerate(options):
                first = pages[option.origin] if option.path == game.path + "1" else None
                url = resolve(option, first)
                if url:
                    return url, options[index:]
            return None

        # map preserves the preferred mirror's order even when it finishes last.
        feeds: dict[str, Broadcast] = {}
        labels: set[str] = set()
        for selected in pool.map(select, groups.values()):
            if not selected:
                continue
            url, working = selected
            previous = feeds.get(url)
            if previous:
                feeds[url] = replace(previous, backups=previous.backups + tuple(working))
                continue
            name = working[0].name
            suffix = 2
            while name.casefold() in labels:
                name = f"{working[0].name} ({suffix})"
                suffix += 1
            labels.add(name.casefold())
            feeds[url] = Broadcast(name, url, tuple(working[1:]))
    return list(feeds.values())
