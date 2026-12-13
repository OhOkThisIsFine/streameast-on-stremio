"""Exercise the per-channel buffer with deterministic, in-memory transfers."""

import unittest
from concurrent.futures import ThreadPoolExecutor
from threading import Event
from unittest.mock import Mock, patch

from buffering import Buffer


class BufferTests(unittest.TestCase):
    def test_retained_hit_skips_backup_and_expired_data_is_removed(self):
        load = Mock(side_effect=[b"first", b"fresh"])
        buffer = Buffer(load)
        buffer.retain({"a"})
        self.assertEqual(buffer.fetch("a", "b"), (b"first", "a"))
        self.assertEqual(buffer.fetch("a", "b", 0), (b"first", "a"))
        buffer.retain(set())
        buffer.retain({"a"})
        self.assertEqual(buffer.fetch("a"), (b"fresh", "a"))
        self.assertEqual([c.args[0] for c in load.call_args_list], ["a", "a"])

    def test_no_duplicate_lookahead_or_second_speculative_stream(self):
        seen = []
        started, release = Event(), Event()

        def load(url, stop):
            seen.append(url)
            started.set()
            release.wait()
            return b"packet"

        buffer = Buffer(load)
        buffer.retain({"a", "b"})
        buffer.prefetch("ignored")
        buffer.prefetch("a")
        started.wait()
        buffer.prefetch("a")
        buffer.prefetch("b")
        release.set()
        self.assertEqual(buffer.fetch("a"), (b"packet", "a"))
        self.assertEqual(seen, ["a"])

    def test_expired_speculation_is_cancelled(self):
        started, stopped = Event(), Event()

        def load(url, stop):
            started.set()
            stop.wait()
            stopped.set()
            return b"stale"

        buffer = Buffer(load)
        buffer.retain({"a"})
        buffer.prefetch("a")
        started.wait()
        buffer.retain({"b"})
        stopped.wait()

    def test_concurrent_readers_keep_inflight_segment_across_refresh(self):
        entered, shared, release = Event(), Event(), Event()
        loads = []

        def load(url, stop):
            loads.append(stop)
            entered.set()
            release.wait()
            return b"packet"

        buffer = Buffer(load)
        acquire = buffer._acquire

        def watch(url):
            job = acquire(url)
            if job.users == 2:
                shared.set()
            return job

        buffer.retain({"a"})
        with patch.object(buffer, "_acquire", watch), ThreadPoolExecutor() as pool:
            first = pool.submit(buffer.fetch, "a")
            entered.wait()
            second = pool.submit(buffer.fetch, "a")
            shared.wait()
            buffer.retain({"b"})
            cancelled = loads[0].is_set()
            release.set()
            self.assertFalse(cancelled)
            self.assertEqual(first.result(), (b"packet", "a"))
            self.assertEqual(second.result(), first.result())
        self.assertEqual(len(loads), 1)
        buffer.fetch("a")
        self.assertEqual(len(loads), 2)

    def test_running_prefetch_races_at_playback_deadline_and_winner_is_cached(self):
        started, stopped = Event(), Event()
        calls = []

        def load(url, stop):
            calls.append(url)
            if url == "primary":
                started.set()
                stop.wait()
                stopped.set()
            return url.encode()

        buffer = Buffer(load)
        buffer.retain({"primary"})
        buffer.prefetch("primary")
        started.wait()
        result = buffer.fetch("primary", "backup", delay=0)
        stopped.wait()
        self.assertEqual(result, (b"backup", "backup"))
        self.assertEqual(buffer.fetch("primary"), result)
        self.assertEqual(calls, ["primary", "backup"])

    def test_primary_can_win_after_backup_started(self):
        raced, stopped = Event(), Event()

        def load(url, stop):
            if url == "b":
                raced.set()
                stop.wait()
                stopped.set()
            else:
                raced.wait()
            return url.encode()

        self.assertEqual(Buffer(load).fetch("a", "b", delay=0), (b"a", "a"))
        stopped.wait()

    def test_stalled_race_shares_one_deadline_and_cancels_both_transfers(self):
        # A five-second playlist target, with the backup due after two seconds.
        target, delay = 5, 2
        entered = {"a": Event(), "b": Event()}
        stops = {}
        waits = []

        def load(url, stop):
            stops[url] = stop
            entered[url].set()
            stop.wait()
            return b"too late"

        def advance(predicate, duration):
            self.assertFalse(predicate())
            entered["b" if waits else "a"].wait()
            waits.append(duration)
            clock.return_value += duration
            return False

        buffer = Buffer(load)
        buffer.retain({"a", "b"})
        with (
            patch("buffering.monotonic", return_value=0) as clock,
            patch.object(buffer._changed, "wait_for", side_effect=advance),
            self.assertRaises(TimeoutError),
        ):
            buffer.fetch("a", "b", delay=delay, timeout=target)
        self.assertEqual(waits, [delay, target - delay])
        self.assertEqual(set(stops), {"a", "b"})
        self.assertTrue(all(stop.is_set() for stop in stops.values()))
        self.assertFalse(buffer._jobs)

    def test_expired_hedge_never_starts_an_unused_backup(self):
        target = 5

        def load(url, stop):
            stop.wait()
            return b"too late"

        buffer = Buffer(load)
        with (
            patch("buffering.monotonic", side_effect=[0, 0, target]),
            patch.object(buffer._changed, "wait_for", return_value=False) as wait,
            patch.object(buffer, "_acquire", wraps=buffer._acquire) as acquire,
            self.assertRaises(TimeoutError),
        ):
            buffer.fetch("a", "b", delay=target * 2, timeout=target)
        self.assertEqual(wait.call_args.args[1], target)
        acquire.assert_called_once_with("a")

    def test_errors_do_not_poison_the_cache(self):
        load = Mock(side_effect=[OSError("primary"), ValueError("alternate"), OSError("again"), b"recovered"])
        buffer = Buffer(load)
        buffer.retain({"a", "b"})
        with self.assertRaisesRegex(OSError, "primary"):
            buffer.fetch("a", "b")
        self.assertEqual(buffer.fetch("a", "b"), (b"recovered", "b"))
        self.assertEqual([c.args[0] for c in load.call_args_list], ["a", "b", "a", "b"])

    def test_losing_backup_already_needed_by_other_reader_is_left_running(self):
        entered, shared, release = Event(), Event(), Event()

        def load(url, stop):
            if url == "b":
                entered.set()
                release.wait()
                self.assertFalse(stop.is_set())
            else:
                shared.wait()
            return url.encode()

        buffer = Buffer(load)
        acquire = buffer._acquire

        def watch(url):
            job = acquire(url)
            if job.users == 2:
                shared.set()
            return job

        with patch.object(buffer, "_acquire", watch), ThreadPoolExecutor() as pool:
            other = pool.submit(buffer.fetch, "b")
            entered.wait()
            try:
                self.assertEqual(buffer.fetch("a", "b", delay=0), (b"a", "a"))
            finally:
                release.set()
            self.assertEqual(other.result(), (b"b", "b"))
