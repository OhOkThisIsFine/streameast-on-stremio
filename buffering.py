"""Coalesce and cache validated media downloads within one live playback window."""

from collections.abc import Callable
from dataclasses import dataclass, field
from threading import Condition, Event, Thread
from time import monotonic


@dataclass
class _Transfer:
    url: str
    stop: Event = field(default_factory=Event)
    users: int = 0
    result: tuple[bytes, str] | None = None
    error: BaseException | None = None

    def done(self) -> bool:
        return self.result is not None or self.error is not None


class Buffer:
    """A player request may share an existing lookahead or a concurrent download."""

    def __init__(self, loader: Callable[[str, Event], bytes]):
        self._loader = loader
        self._changed = Condition()
        self._window: set[str] = set()
        self._jobs: dict[str, _Transfer] = {}
        self._ahead: _Transfer | None = None

    def retain(self, urls: set[str]) -> None:
        """Drop expired data, leaving downloads with active callers undisturbed."""
        with self._changed:
            self._window = set(urls)
            for url in self._jobs.keys() - self._window:
                job = self._jobs[url]
                if not job.users:
                    if not job.done():
                        job.stop.set()
                    del self._jobs[url]

    def _run(self, job: _Transfer) -> None:
        result = None
        error = None
        try:
            if not job.stop.is_set():
                result = self._loader(job.url, job.stop), job.url
        except BaseException as exc:  # noqa: BLE001 - relay any worker failure to all waiting callers
            error = exc
        with self._changed:
            if self._ahead is job:
                self._ahead = None
            if not job.stop.is_set():
                job.result, job.error = result, error
                if error is not None and not job.users:
                    del self._jobs[job.url]
            self._changed.notify_all()

    def _acquire(self, url: str, *, speculative: bool = False) -> _Transfer:
        job = self._jobs.get(url)
        if job is None:
            job = _Transfer(url)
            Thread(target=self._run, args=(job,), daemon=True).start()
            self._jobs[url] = job
        if not speculative:
            job.users += 1
        return job

    def _release(self, job: _Transfer) -> None:
        job.users -= 1
        if not job.users and (job.result is None or job.url not in self._window):
            if not job.done():
                job.stop.set()
            del self._jobs[job.url]

    def prefetch(self, url: str) -> None:
        """Speculate only on a single advertised segment. No persistent worker."""
        with self._changed:
            if self._ahead is None and url in self._window and url not in self._jobs:
                self._ahead = self._acquire(url, speculative=True)

    def fetch(self, url: str, backup: str | None = None, delay: float | None = None, *,
              timeout: float | None = None) -> tuple[bytes, str]:
        """One demand deadline covers the hedge delay and both transfers.

        The caller already deducted prefetch time from the playback runway.
        """
        started = monotonic()
        deadline = None if timeout is None else started + timeout

        def remaining() -> float | None:
            return None if deadline is None else max(0.0, deadline - monotonic())

        with self._changed:
            primary = self._acquire(url)
            alternate = None
            try:
                if backup and backup != url and delay is not None:
                    hedge = started + delay
                    if deadline is not None:
                        hedge = min(hedge, deadline)
                    self._changed.wait_for(primary.done, max(0.0, hedge - monotonic()))
                elif not self._changed.wait_for(primary.done, remaining()):
                    raise TimeoutError("Next segment missed its playlist deadline")
                if primary.result is None and backup and backup != url:
                    if remaining() == 0:
                        raise TimeoutError("Next segment missed its playlist deadline")
                    alternate = self._acquire(backup)
                    if not self._changed.wait_for(
                        lambda: primary.result or alternate.result or (primary.done() and alternate.done()),
                        remaining(),
                    ):
                        raise TimeoutError("Next segment missed its playlist deadline")
                    if primary.result is None and alternate.result:
                        if not primary.done():
                            primary.stop.set()
                        primary.result = alternate.result
                        primary.error = None
                        self._changed.notify_all()
                if primary.result is not None:
                    return primary.result
                assert primary.error is not None
                raise primary.error
            finally:
                self._release(primary)
                if alternate is not None:
                    self._release(alternate)
