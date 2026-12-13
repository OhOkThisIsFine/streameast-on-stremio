"""Demand-driven playback buffer and independent feed monitoring for one channel."""

from collections.abc import Callable
from concurrent.futures import FIRST_COMPLETED, ThreadPoolExecutor, wait
from dataclasses import dataclass
from threading import Event, Lock, Thread
from time import monotonic

import alignment
import diagnostics
import playback
import timeline
from buffering import Buffer
from catalog import FETCH_ERRORS
from handoff import Switch

# One basic MPEG-TS header's worth of optional sampling per delivered packet.
TS_HEADER = 4
TS_PACKET = 188


class OverBudget(OSError):
    def __init__(self, required: int, spent: int = 0):
        super().__init__("Sample exceeds earned credit")
        self.required = required
        self.spent = spent


class SampleInterrupted(OSError):
    def __init__(self, spent: int):
        super().__init__("Incomplete sample")
        self.spent = spent


class LiveEdgeFailure(OSError):
    """The player can still be given a replacement before advertising a broken URI."""


@dataclass(frozen=True)
class View:
    body: bytes
    links: dict[str, str]
    window: timeline.Window

    @property
    def edge(self) -> timeline.Segment:
        return self.window.segments[-1]

    def startup(self) -> "View":
        """Allow mpv's observed three-segment live start to cover three target durations."""
        segments = self.window.segments
        if not self.window.live or len(segments) <= 3:
            return self
        # RFC 8216 §6.3.3 recommends starting at least three target durations
        # from live. Never shorten the advertised window below that length.
        reserve = 3 * self.window.target
        buffered = sum(item.duration for item in segments[-3:])
        visible = self.window.duration
        end = len(segments)
        while buffered < reserve and end > 3 and visible - segments[end - 1].duration >= reserve:
            visible -= segments[end - 1].duration
            end -= 1
            buffered += segments[end - 3].duration
        if end == len(segments):
            return self
        last = segments[end - 1].name.encode() + b"\n"
        body = self.body[:self.body.index(last) + len(last)]
        links = {s.name: self.links[s.name] for s in segments[:end]}
        return View(body, links, timeline.Window(segments[:end], self.window.target, True))

    def stable_names(self, previous: "View | None") -> "View":
        """A sliding playlist can move its first program-date tag onto an existing URI."""
        if not previous:
            return self
        existing = {s.sequence: s for s in previous.window.segments if s.sequence is not None}
        aliases = {}
        for s in self.window.segments:
            if s.sequence is None or not (old := existing.get(s.sequence)) or s.name == old.name:
                continue
            # The same NHL resource varied by one millisecond on a refresh.
            # Never relax clock alignment across different media URLs.
            if (s.clock is not None and old.clock is not None
                    and abs(round(s.clock * 1000) - round(old.clock * 1000)) <= 1
                    and s.duration == old.duration and s.discontinuity == old.discontinuity
                    and self.links[s.name] == previous.links[old.name]):
                aliases[s.name] = old.name
        if not aliases:
            return self
        body = ("\n".join(aliases.get(line, line) for line in self.body.decode().splitlines()) + "\n").encode()
        links = {aliases.get(key, key): value for key, value in self.links.items()}
        window = timeline.parse(body)
        assert window
        return View(body, links, window)


@dataclass
class Peer:
    url: str
    view: View | None = None
    checked: float = 0
    advanced: float = 0
    transfer: float = 0
    playlist_time: float = 0
    failures: int = 0
    sample_size: int = 0
    sampled: float = 0
    evidence: alignment.Evidence | None = None

    def stale(self, now: float) -> bool:
        return bool(self.view and self.view.window.live and now - self.advanced >= self.view.window.duration)

    def update(self, view: View, now: float) -> bool:
        moved = not self.view or self.view.edge.name != view.edge.name
        gap = bool(self.view and moved and (not view.window.get(self.view.edge.name)
                                             or self.view.edge.discontinuity != view.edge.discontinuity))
        if gap:
            self.evidence = None
        self.view = view
        self.checked = now
        if moved:
            self.advanced = now
            self.failures = 0
        return gap

    def kind(self, now: float) -> str:
        if self.stale(now) or self.failures:
            return "unreliable"
        return self.evidence.kind if self.evidence else "unverified"

    def headroom(self) -> float:
        """Seconds of published media beyond the HLS live start and playlist fetch."""
        if not self.view:
            return float("-inf")
        return self.view.window.duration - 3 * self.view.window.target - self.playlist_time


Loader = Callable[[str, Event | None, int | None], bytes]


class Engine:
    """Network and fingerprint work runs outside the state lock. No polling at idle."""

    def __init__(self, urls: list[str], read: Loader, original: str = ""):
        self.original = original
        self.urls = list(dict.fromkeys(urls))
        self.order = list(dict.fromkeys([original, *self.urls]))
        self.peers = [Peer(url) for url in self.urls]
        self.primary = Peer("")
        self.read = read
        self.lock = Lock()
        self.buffer = Buffer(self._download)
        self.parent = ""
        self.probing = False
        self.last = ""
        self.play_until = 0.0
        self.delivered = self.sampled = self.playlists = self.transferred = 0
        self.switches = self.rescues = 0
        self.used: set[str] = set()
        self.preferred: Peer | None = None
        self.switched: Peer | None = None
        self.splice: Switch | None = None
        self.pending = False
        self.last_access = 0.0
        self.availability: dict[str, float] = {}
        self.retired: dict[str, tuple[str, float]] = {}
        self.rollbacks = self.edge_errors = self.stalls = self.misses = 0
        self.last_delivery: float | None = None
        self.longest_gap = 0.0
        self.startup_rejections = 0
        self.startup_bytes = 0

    def select(self) -> tuple[str, dict[str, bytes]]:
        """Probe playlists concurrently and reuse mpv's first segment for the winner."""
        if not self.peers:
            return self.original, {}
        candidates = [Peer(self.original), *self.peers]

        def probe(peer: Peer):
            pages: dict[str, bytes] = {}
            started = monotonic()
            view = self._fetch_view(peer, standby=False, pages=pages)
            return view, pages, monotonic() - started

        pool = ThreadPoolExecutor()
        pending = {pool.submit(probe, p): p for p in candidates}
        ready: dict[str, dict[str, bytes]] = {}
        deadline = None
        try:
            while pending:
                remaining = None if deadline is None else max(0, deadline - monotonic())
                done, _ = wait(pending, timeout=remaining, return_when=FIRST_COMPLETED)
                if not done:
                    break
                for task in done:
                    peer = pending.pop(task)
                    try:
                        view, pages, elapsed = task.result()
                    except FETCH_ERRORS:
                        peer.failures += 1
                        continue
                    if not view.window.live:
                        peer.failures += 1
                        continue
                    peer.update(view, monotonic())
                    peer.playlist_time = elapsed
                    ready[peer.url] = pages
                    self.startup_bytes += sum(map(len, pages.values()))
                    if deadline is None:
                        # Stop waiting for stragglers at the HLS half-target reload interval.
                        deadline = monotonic() + view.window.target / 2
        finally:
            pool.shutdown(wait=False, cancel_futures=True)
        for peer in pending.values():
            peer.failures += 1
        self.startup_rejections = len(candidates) - len(ready)
        for peer in sorted(candidates, key=Peer.headroom, reverse=True):
            if not peer.view:
                continue
            view = peer.view.startup()
            first = view.window.segments[-3:][0]
            url = view.links[first.name]
            self.buffer.retain({url})
            started = monotonic()
            try:
                self.buffer.fetch(url, timeout=view.window.target)
            except FETCH_ERRORS:
                peer.failures += 1
                self.startup_rejections += 1
                continue
            self.original = peer.url
            self.last_access = monotonic()
            self.primary = Peer(peer.url, transfer=monotonic() - started)
            self.peers = [p for p in candidates if p is not peer]
            self.urls = [p.url for p in self.peers]
            return peer.url, ready[peer.url]
        # The regular channel path can still resolve the original mirror backups.
        return self.original, {}

    def _prune(self, now: float) -> None:
        for name, (_, deadline) in list(self.retired.items()):
            if now >= deadline:
                del self.retired[name]

    def _remember(self, old: View | None, view: View, now: float) -> None:
        # RFC 8216 §6.2.2. Keep only the validated addresses, never a second video buffer.
        self._prune(now)
        if old:
            for name in old.links.keys() - view.links.keys():
                self.retired[name] = old.links[name], now + self.availability.pop(name)
        duration = view.window.duration
        for item in view.window.segments:
            self.retired.pop(item.name, None)
            self.availability[item.name] = max(self.availability.get(item.name, 0), duration + item.duration)

    def late_segment(self, name: str) -> bytes:
        with self.lock:
            self._prune(monotonic())
            if name not in self.retired:
                self.misses += 1
                raise KeyError(name)
            url, _ = self.retired[name]
        return self.buffer.fetch(url)[0]

    def expire(self, now: float) -> None:
        """Release media bytes after an entire live window with no segment demand."""
        with self.lock:
            self._prune(now)
            if self.last_access and self.primary.view and now - self.last_access >= self.primary.view.window.duration:
                self.last = ""
                self.last_access = 0
                self.play_until = 0
                self.buffer.retain(set())
                for peer in self.peers:
                    peer.evidence = None

    def status(self) -> dict:
        now = monotonic()
        with self.lock:
            return {
                "activeSource": self.order.index(self.switched.url if self.switched else self.original) + 1,
                "sourceCount": len(self.order), "startupRejections": self.startup_rejections,
                "startupPlaylistBytes": self.startup_bytes,
                "deliveredBytes": self.delivered, "sampleBytes": self.sampled,
                "standbyPlaylistBytes": self.playlists, "mediaBytes": self.transferred,
                "alignedRecoveries": self.rescues, "emergencySwitches": self.switches,
                "lastDeliverySecondsAgo": round(now - self.last_delivery, 2) if self.last_delivery is not None else None,
                "longestDeliveryGapSeconds": round(self.longest_gap, 2),
                "playlistRegressions": self.rollbacks, "liveEdgeErrors": self.edge_errors,
                "stalledPlaylists": self.stalls, "unknownSegments": self.misses,
                "lastSequence": self.primary.view.edge.sequence if self.primary.view else None,
                "playlistAgeSeconds": round(now - self.primary.advanced, 2) if self.primary.view else None,
                "alternatives": [
                    {"state": p.kind(now), "codec": p.evidence.codec if p.evidence else "",
                     "bitrate": p.evidence.bitrate if p.evidence else 0,
                     "offsetSeconds": p.evidence.offset if p.evidence else None}
                    for p in self.peers if p is not self.switched
                ],
            }

    def _fetch_view(self, peer: Peer, *, standby: bool = True, pages: dict[str, bytes] | None = None) -> View:
        url = peer.url
        for master in (True, False):
            raw = self.read(url, None, None)
            if pages is not None:
                pages[url] = raw
            if standby:
                with self.lock:
                    self.playlists += len(raw)
            body, links = playback.playlist(raw, url, scope=peer.url)
            window = timeline.parse(body)
            if window:
                return View(body, links, window).stable_names(peer.view)
            if master:
                url = next(iter(links.values()))
        raise ValueError("Nested master playlist")

    def _download(self, url: str, stop: Event) -> bytes:
        start = monotonic()
        with self.lock:
            owner = next((p for p in self.peers if p is not self.switched and p.view
                          and url in p.view.links.values()), self.primary)
        try:
            raw = self.read(url, stop, None)
            with self.lock:
                self.transferred += len(raw)
            if stop.is_set():
                raise InterruptedError
            try:
                data = playback.transport_stream(raw)
            except ValueError:
                diagnostics.report("Unsupported or invalid segment", url)
                raise
        except FETCH_ERRORS:
            if not stop.is_set():
                with self.lock:
                    owner.failures += 1
            raise
        with self.lock:
            owner.transfer = monotonic() - start
            owner.failures = 0
        return data

    def _prepare_edge(self, previous: View, view: View) -> None:
        """Check the first new segment while the player can still accept a playlist cut."""
        with self.lock:
            if not self.peers or not self.last or self.last != previous.edge.name or not view.window.live:
                return
            following = view.window.following(self.last)
            if not following or self._aligned(following, monotonic()):
                return
            url = view.links[following.name]
            self.buffer.retain({previous.links[self.last], url})
        try:
            # One advertised target duration is the time to produce the next segment.
            # A stalled producer must not consume a series of full mirror timeouts.
            self.buffer.fetch(url, timeout=view.window.target)
        except FETCH_ERRORS as exc:
            with self.lock:
                self.edge_errors += 1
            raise LiveEdgeFailure from exc

    def observe(self, parent: str, body: bytes, links: dict[str, str], *,
                refresh: bool = False) -> tuple[bytes, dict[str, str]]:
        window = timeline.parse(body)
        if window is None:
            return body, links
        with self.lock:
            view = View(body, links, window)
            previous = self.primary.view if parent == self.parent else None
            if refresh and not self.last and not self.switched:
                view = view.startup()
                body, links, window = view.body, view.links, view.window
            if refresh and previous:
                view = view.stable_names(previous)
                before, after = previous.edge.sequence, view.edge.sequence
                if previous.window.live and before is not None and after is not None and after < before:
                    self.rollbacks += 1
                    view = previous
                body, links, window = view.body, view.links, view.window
        if refresh and previous:
            self._prepare_edge(previous, view)
        now = monotonic()
        with self.lock:
            self._remember(self.primary.view, view, now)
            self.parent = parent
            if self.primary.update(view, now):
                self.preferred = None
                for peer in self.peers:
                    peer.evidence = None
            self.used.intersection_update(links)
            # RFC 8216 §6.2.1 requires a new segment within 1.5 target durations.
            if window.live and self.peers and now - self.primary.advanced >= 1.5 * window.target:
                self.stalls += 1
                self.pending = True
            elif window.live and self.last and (following := window.following(self.last)):
                # At the live edge the successor often appears only on a reload.
                ahead = self._plan(following, links[following.name], now)[0]
                self.buffer.retain({links[self.last], ahead})
                self.buffer.prefetch(ahead)
        return body, links

    def _choose_probe(self, now: float) -> Peer | None:
        eligible = [p for p in self.peers if p is not self.switched and
                    (not p.view or now - p.checked >= p.view.window.target)]
        if not eligible:
            return None
        # Rotate playlist refreshes even if one feed has already been verified.
        return min(eligible, key=lambda p: (p.checked, p.failures))

    def _check(self, peer: Peer, view: View, item: timeline.Segment, data: bytes | None) -> None:
        try:
            fresh = self._fetch_view(peer)
            now = monotonic()
            with self.lock:
                peer.update(fresh, now)
                if peer.stale(now) or not fresh.window.live or data is None:
                    # Rescued segments cannot be used as reference samples.
                    peer.sampled = now
                    return
                credit = self.delivered // TS_PACKET * TS_HEADER - self.sampled
                # Rotate sample opportunities. Playlist checks continue between samples.
                if any(p.sampled < peer.sampled and not p.failures and not p.stale(now)
                       and p is not self.switched for p in self.peers):
                    return
            candidate = alignment.sample_point(view.window, item, fresh.window)
            if not candidate:
                with self.lock:
                    peer.sampled = now
                return
            url = fresh.links[candidate.name]
            if url == view.links[item.name]:
                # Same resource is evidence of identity but provides no redundant path.
                other = data
            else:
                expected = peer.sample_size or round(len(data) * candidate.duration / item.duration)
                if credit < expected:
                    with self.lock:
                        peer.sampled = now
                    return
                start = monotonic()
                try:
                    raw = self.read(url, None, credit)
                except SampleInterrupted as exc:
                    with self.lock:
                        self.sampled += exc.spent
                    raise
                except OverBudget as exc:
                    with self.lock:
                        self.sampled += exc.spent
                        peer.sample_size = exc.required
                        peer.sampled = now
                    return
                with self.lock:
                    self.sampled += len(raw)
                    peer.sample_size = len(raw)
                    peer.transfer = monotonic() - start
                other = playback.transport_stream(raw)
            evidence = alignment.identify(item, data, candidate, other)
            with self.lock:
                current = self.primary.view
                if current and current.window.get(item.name) and peer.view is fresh:
                    peer.evidence = evidence
                    peer.sampled = now
        except FETCH_ERRORS:
            with self.lock:
                peer.failures += 1
                peer.checked = monotonic()
                peer.evidence = None
        finally:
            with self.lock:
                self.probing = False

    def _aligned(self, item: timeline.Segment, now: float) -> tuple[Peer, str] | None:
        options = []
        for peer in self.peers:
            evidence = peer.evidence
            if peer is self.switched or not peer.view or not evidence or peer.failures or peer.stale(now):
                continue
            other = evidence.locate(item, peer.view.window)
            if other:
                url = peer.view.links[other.name]
                if self.primary.view and url not in self.primary.view.links.values():
                    options.append((peer, url))
        return min(options, key=lambda pair: (pair[0] is not self.preferred, pair[0].transfer), default=None)

    def _plan(self, item: timeline.Segment, url: str, now: float) -> tuple[str, str | None, float | None]:
        found = self._aligned(item, now)
        if not found:
            return url, None, None
        peer, other = found
        evidence = peer.evidence
        assert evidence
        slow = self.primary.transfer > item.duration
        lighter = 0 < evidence.bitrate < evidence.primary_rate
        first, backup = self.primary, peer
        if peer is self.preferred or self.primary.failures or (slow and lighter and peer.transfer < self.primary.transfer):
            first, backup = peer, self.primary
            url, other = other, url
        # Time until previously delivered media should run out, less the measured
        # time needed for recovery. Without timing evidence retry only on failure.
        runway = self.play_until - now
        delay = None
        if self.play_until and backup.transfer and first.transfer:
            delay = max(0.0, runway - backup.transfer)
        return url, other, delay

    def segment(self, name: str, url: str) -> bytes:
        with self.lock:
            view = self.primary.view
            item = view.window.get(name) if view else None
            if not view or not item or view.links.get(name) != url:
                raise KeyError(name)
            next_item = view.window.following(name) if view.window.live else None
            plan = self._plan(item, url, monotonic())
            ahead = self._plan(next_item, view.links[next_item.name], monotonic())[0] if next_item else None
            # Keep only current and next media in memory. Repeated player requests
            # coalesce with the one speculative download.
            keep = {url, plan[0]}
            if plan[1]:
                keep.add(plan[1])
            if ahead:
                keep.add(ahead)
            self.buffer.retain(keep)
            # A second new segment can arrive in the same update. Bound its wait
            # too when a separate broadcast is available for a playlist cut.
            timeout = view.window.target if self.peers and self.last and view.window.live and not plan[1] else None
        try:
            data, winner = self.buffer.fetch(*plan, timeout=timeout)
        except FETCH_ERRORS as exc:
            if not timeout:
                raise
            with self.lock:
                self.edge_errors += 1
            raise LiveEdgeFailure from exc
        now = monotonic()
        with self.lock:
            if view is not self.primary.view and (not self.primary.view or name not in self.primary.view.links):
                return data
            if name in self.used:
                return data
            self.used.add(name)
            self.delivered += len(data)
            if self.last and self.last_delivery is not None:
                self.longest_gap = max(self.longest_gap, now - self.last_delivery)
            self.last_delivery = now
            follows = view.window.following(self.last)
            self.play_until = min(max(now, self.play_until) + item.duration, now + view.window.duration)
            if not follows or follows.name != name:
                self.play_until = now + item.duration
            self.last, self.last_access = name, now
            if winner != url:
                self.preferred = next((p for p in self.peers if p.view and winner in p.view.links.values()), None)
                self.rescues += 1
            else:
                self.preferred = None
            if next_item:
                # A rescue may have changed which server should supply the successor.
                ahead = self._plan(next_item, view.links[next_item.name], now)[0]
                self.buffer.retain(keep | {ahead})
                self.buffer.prefetch(ahead)
            peer = self._choose_probe(now) if not self.probing and view.window.live else None
            if peer:
                self.probing = True
                reference = data if winner == url else None
                Thread(target=self._check, args=(peer, view, item, reference), daemon=True).start()
        return data

    def emergency(self, parent: str) -> tuple[bytes, dict[str, str]]:
        """Replace a failed broadcast at a playlist boundary, never mid-segment."""
        now = monotonic()
        with self.lock:
            old = self.primary.view
            order = sorted(self.peers, key=lambda p: (
                p.kind(now) == "unreliable", p.failures, not (p.evidence and p.evidence.verified),
                p.kind(now) != "delayed", -p.headroom(), p.transfer,
            ))
        for peer in order:
            if peer is self.switched:
                continue
            try:
                fresh = self._fetch_view(peer)
                if not fresh.window.live:
                    continue
                with self.lock:
                    peer.update(fresh, monotonic())
                    if peer.stale(monotonic()):
                        continue
                    evidence = peer.evidence
                start = None
                if old and evidence:
                    last = old.edge
                    after = timeline.Segment("", last.duration,
                                             last.clock + last.duration if last.clock is not None else None,
                                             last.sequence + 1 if last.sequence is not None else None,
                                             last.discontinuity)
                    start = evidence.locate(after, fresh.window, emergency=True)
                switch = Switch(old.window if old else None, fresh.window, start)
                body = switch.rewrite(fresh.body)
                window = timeline.parse(body)
                assert window is not None
                # Confirm actual media before announcing an independent handoff.
                first = fresh.links[window.segments[0].name]
                self.buffer.retain({first})
                self.buffer.fetch(first, timeout=window.target)
            except FETCH_ERRORS:
                with self.lock:
                    peer.failures += 1
                continue
            with self.lock:
                if self.original and self.switched is None:
                    self.peers.append(Peer(self.original, failures=1))
                self.switched = peer
                self.splice = switch
                self.primary = Peer(peer.url, view=old)
                self.last = ""
                self.play_until = 0
                self.preferred = None
                self.pending = False
                self.switches += 1
                for p in self.peers:
                    p.evidence = None
            links = {s.name: fresh.links[s.name] for s in window.segments}
            self.observe(parent, body, links)
            return body, links
        raise OSError("No alternate broadcast available")

    def replacement(self, parent: str) -> tuple[bytes, dict[str, str]]:
        assert self.switched and self.splice
        peer = self.switched
        fresh = self._fetch_view(peer, standby=False)
        body = self.splice.rewrite(fresh.body)
        with self.lock:
            peer.update(fresh, monotonic())
        window = timeline.parse(body)
        assert window is not None
        links = {s.name: fresh.links[s.name] for s in window.segments}
        return self.observe(parent, body, links, refresh=True)
