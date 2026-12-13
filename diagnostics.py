"""Session-only counts for unsupported playback sources."""

import logging
import re
from collections import Counter
from threading import Lock
from typing import LiteralString
from urllib.parse import urlsplit

_LOG = logging.getLogger(__name__)
_counts: Counter[tuple[str, str]] = Counter()
_lock = Lock()


def _hostname(url: str) -> str:
    try:
        parts = urlsplit(url)
        host = (parts.hostname or "").removesuffix(".")
    except ValueError:
        return ""
    # Accept DNS names only. Numeric addresses, paths and single labels stay out.
    if parts.scheme not in ("", "http", "https") or not re.fullmatch(
        r"(?:[a-z0-9](?:[a-z0-9-]*[a-z0-9])?\.)+[a-z][a-z0-9-]*", host
    ):
        return ""
    return host


def report(reason: LiteralString, url: str = "") -> None:
    """Supply a fixed reason, never exception text or data from a provider."""
    if not re.fullmatch(r"[A-Za-z][A-Za-z _-]*", reason):
        reason = "Unsupported source"
    host = _hostname(url)
    with _lock:
        _counts[reason, host] += 1
        first = _counts[reason, host] == 1
    if first:
        _LOG.warning("%s (%s)", reason, host or "unknown host")


def snapshot() -> list[dict]:
    with _lock:
        return [{"reason": reason, "host": host, "count": count}
                for (reason, host), count in _counts.items()]
