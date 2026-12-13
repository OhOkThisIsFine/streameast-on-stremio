"""Read the current directory and combine schedules across its distinct mirror sites."""

import logging
import re
from collections.abc import Iterable
from concurrent.futures import ThreadPoolExecutor
from http.client import HTTPException
from http.cookiejar import CookieJar
from urllib.parse import urlsplit
from urllib.request import HTTPCookieProcessor, HTTPRedirectHandler, build_opener

from schedule import Event, is_mirror, parse_directory, parse_mirror

DIRECTORY = "https://gostreameast.link/"
AGENT = "StreamEast-on-Stremio/1.0"
FETCH_ERRORS = (OSError, HTTPException, ValueError)
# The live catalog and first game lookup took 10 seconds together on Dec 12, 2026.
# Allow that much inactivity on any single socket before falling back.
SOCKET_TIMEOUT = 10
_LOG = logging.getLogger(__name__)


def _origin(url: str) -> str:
    parsed = urlsplit(url)
    return f"{parsed.scheme}://{parsed.netloc.lower()}"


def _site(origin: str) -> str:
    # www, bare and versioned domains are aliases of the same site.
    return re.sub(r"^https://(?:www|v[0-9]+)\.", "https://", origin)


class _Redirects(HTTPRedirectHandler):
    def __init__(self, mirrors: Iterable[str]):
        self.sites = {_site(m) for m in mirrors}

    def check(self, source: str, target: str) -> None:
        start, end = _site(source), _site(target)
        if start == end == DIRECTORY.rstrip("/"):
            return
        if is_mirror(source) and is_mirror(target):
            if start in self.sites and end in self.sites:
                return
            if not self.sites and start == end:
                return
        raise ValueError("Unexpected StreamEast destination")

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        # Even an anonymous page load may make a round trip through this site.
        # urllib retains the first request host through the redirect chain.
        source = _origin(req.full_url)
        if source == "https://auth.streamea.st":
            source = "https://" + req.origin_req_host
        target = _origin(newurl)
        if is_mirror(source) and target == "https://auth.streamea.st":
            self.check(source, source)
        else:
            self.check(source, target)
        return super().redirect_request(req, fp, code, msg, headers, newurl)


class Visit:
    """One anonymous visit. Check each redirect before requesting its destination."""

    def __init__(self, mirrors: Iterable[str] = ()) -> None:
        self.redirects = _Redirects(mirrors)
        self.http = build_opener(self.redirects, HTTPCookieProcessor(CookieJar()))
        self.http.addheaders = [("User-Agent", AGENT)]

    def page(self, url: str) -> tuple[str, str]:
        source = _origin(url)
        self.redirects.check(source, source)
        with self.http.open(url, timeout=SOCKET_TIMEOUT) as response:
            origin = _origin(response.url)
            self.redirects.check(source, origin)
            return origin, response.read().decode("utf-8", "replace")


def discover(preferred: str = "") -> tuple[list[str], list[Event]]:
    _, directory = Visit().page(DIRECTORY)
    mirrors, games = parse_directory(directory)
    if preferred:
        if preferred not in mirrors:
            raise ValueError("Preferred mirror is not on the current directory")
        mirrors.remove(preferred)
        mirrors.insert(0, preferred)
    if not mirrors:
        raise ValueError("No mirrors in the StreamEast directory")

    visit = Visit(mirrors)

    def load(mirror: str, path: str = "/"):
        try:
            origin, page = visit.page(mirror + path)
            visit.redirects.check(mirror, origin)
            menu, rows = parse_mirror(page)
            if rows or (menu if path == "/" else "se-live-matches" in page):
                return origin, menu, rows
        except FETCH_ERRORS as error:
            _LOG.warning("Mirror %s unavailable (%s)", mirror, type(error).__name__)
        return None

    homes: dict[str, list[Event]] = {}
    sports: dict[str, list[str]] = {}

    def sport_events(path: str):
        for mirror in sports[path]:
            result = load(mirror, path)
            if result and result[0] in homes:
                return result
        return None

    with ThreadPoolExecutor() as pool:
        # map yields directory order, even when a secondary mirror responds first.
        for result in pool.map(load, mirrors):
            if result is None:
                continue
            origin, menu, rows = result
            if origin in homes:
                continue
            homes[origin] = rows
            for path in menu:
                sports.setdefault(path, []).append(origin)
        if not homes:
            raise ValueError("No usable StreamEast mirror")
        # Shared menus need only one successful request per sport.
        for result in pool.map(sport_events, sports):
            if result:
                origin, _, rows = result
                homes[origin].extend(rows)

    # Prefer the first site's metadata, with its sport pages superseding home cards.
    events = {game.path: game for game in games}
    for rows in reversed(homes.values()):
        events.update((game.path, game) for game in rows)
    free = (event for event in events.values() if not event.premium)
    return list(homes), sorted(free, key=lambda e: (not e.live, e.start or 0, e.sport))
