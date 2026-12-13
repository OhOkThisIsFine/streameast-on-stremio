"""Offline checks for local provider diagnostics."""

import unittest
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from unittest.mock import patch

import diagnostics


class DiagnosticTests(unittest.TestCase):
    def setUp(self):
        self.enterContext(patch.object(diagnostics, "_counts", Counter()))

    def test_log_once_and_keep_only_reason_and_host(self):
        with self.assertLogs("diagnostics", level="WARNING") as logs:
            diagnostics.report("Unsupported player", "https://user:password@CDN.Example:443/path?private=yes#fragment")
            diagnostics.report("Unsupported player", "//cdn.example/another")
            diagnostics.report("Unsupported media host", "https://cdn.example/video")
        self.assertEqual([r.getMessage() for r in logs.records],
                         ["Unsupported player (cdn.example)", "Unsupported media host (cdn.example)"])
        self.assertEqual(diagnostics.snapshot(), [
            {"reason": "Unsupported player", "host": "cdn.example", "count": 2},
            {"reason": "Unsupported media host", "host": "cdn.example", "count": 1},
        ])

    def test_malformed_private_and_missing_inputs(self):
        urls = ["", "https://[broken", "/relative", "https://127.0.0.1/", "https://[::1]/",
                "https://bad%20host.example/", "file://local.example/path"]
        with self.assertLogs("diagnostics", level="WARNING") as logs:
            for url in urls:
                diagnostics.report("Bad reason: token=secret", url)
        self.assertEqual([r.getMessage() for r in logs.records], ["Unsupported source (unknown host)"])
        self.assertEqual(diagnostics.snapshot(), [{"reason": "Unsupported source", "host": "", "count": len(urls)}])

    def test_concurrent_counts_and_independent_snapshots(self):
        hosts = ["https://a.example", "https://b.example", "https://a.example"]
        with self.assertLogs("diagnostics", level="WARNING") as logs, ThreadPoolExecutor() as pool:
            list(pool.map(lambda url: diagnostics.report("Unsupported player", url), hosts))
        self.assertEqual(len(logs.records), 2)
        diagnostics.snapshot()[0]["count"] = 0
        self.assertEqual({d["host"]: d["count"] for d in diagnostics.snapshot()}, {"a.example": 2, "b.example": 1})
