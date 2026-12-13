"""Read the StreamEast directory and mirror schedules without executing page scripts."""

import re
from dataclasses import dataclass
from html.parser import HTMLParser


@dataclass(frozen=True)
class Event:
    path: str
    name: str
    sport: str
    live: bool
    start: int | None = None
    premium: bool = False


_ORIGIN = r"https://(?:(?:www|v[0-9]+)\.)?(?:the)?streameast\.(?:[a-z]+|(?:co|com|net|org)\.[a-z]{2})"
_EVENT = re.compile(rf"(?:{_ORIGIN})?(/([a-z0-9-]+)/[a-z0-9_-]+/)", re.IGNORECASE | re.ASCII)


def is_mirror(origin: str) -> bool:
    return re.fullmatch(_ORIGIN, origin, re.IGNORECASE | re.ASCII) is not None


def _timestamp(value: str) -> int | None:
    try:
        return int(value)
    except ValueError:
        return None


class _Schedule(HTMLParser):
    def __init__(self, directory: bool):
        super().__init__()
        self.directory = directory
        self.links: dict[str, None] = {}
        self.events: dict[str, Event] = {}
        self.containers: list[list[str]] = []
        self.card_depth = 0
        self.heading = ""
        self.reading = ""
        self.href = ""
        self.name = ""
        self.start: int | None = None
        self.live = False
        self.premium = False

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        attr = {key: value or "" for key, value in attrs}
        classes = attr.get("class", "").split()
        if tag in ("div", "a"):
            self.containers.append(classes)
            if ("match-card" if self.directory else "m-card") in classes:
                self.premium = attr.get("data-pro-only") == "1"
                self.card_depth = len(self.containers)
                self.href = attr.get("href", "")
                self.name = ""
                self.start = _timestamp(attr.get("data-time", ""))
                self.live = "m-card--live" in classes
        if tag == "h2" and self.directory:
            self.heading = ""
            self.reading = tag
        if tag == "a":
            href = attr.get("href", "")
            if self.directory and is_mirror(href.removesuffix("/")):
                if any("mirror-site-card" in c or "mirror-link-content" in c for c in self.containers):
                    self.links[href.rstrip("/").lower()] = None
            elif not self.directory and re.fullmatch(r"/[a-z0-9-]+-streams/", href):
                self.links[href] = None
            if self.card_depth and ("match-title-link" if self.directory else "m-card__link") in classes:
                self.href = href
                self.name = attr.get("aria-label", "")
                if not self.name:
                    self.reading = tag
        if tag == "span" and self.card_depth:
            if "m-card__title" in classes and not self.name:
                self.reading = tag
            if "data-ts" in attr:
                self.start = _timestamp(attr["data-ts"])
            if "live-status-badge" in classes:
                self.live = True

    def handle_data(self, data: str) -> None:
        if self.reading in ("a", "span"):
            self.name += data
        elif self.reading == "h2":
            self.heading += data

    def handle_endtag(self, tag: str) -> None:
        if tag == self.reading:
            self.reading = ""
        if tag in ("div", "a") and self.containers:
            if len(self.containers) == self.card_depth:
                self.card_depth = 0
                match = _EVENT.fullmatch(self.href)
                name = " ".join(self.name.split())
                if match and name:
                    path, slug = match.groups()
                    sport = self.heading.strip() or slug.replace("-", " ").upper()
                    self.events.setdefault(path, Event(path, name, sport, self.live, self.start, self.premium))
            self.containers.pop()

    def parse(self, html: str) -> tuple[list[str], list[Event]]:
        self.feed(html)
        self.close()
        return list(self.links), list(self.events.values())


def parse_directory(html: str) -> tuple[list[str], list[Event]]:
    """Return listed mirror origins and games keyed independently of their assigned mirror."""
    return _Schedule(directory=True).parse(html)


def parse_mirror(html: str) -> tuple[list[str], list[Event]]:
    """Return sport menu paths and games on a mirror home or sport page."""
    return _Schedule(directory=False).parse(html)
