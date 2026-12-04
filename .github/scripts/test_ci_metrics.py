import importlib.util
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location("metrics", Path(__file__).with_name("ci-metrics.py"))
metrics = importlib.util.module_from_spec(spec)
spec.loader.exec_module(metrics)


class MetricsTests(unittest.TestCase):
    def test_percentiles_are_nearest_rank_and_preserve_missing_data(self):
        self.assertEqual(metrics.percentile([], 0.95), "")
        self.assertEqual(metrics.percentile([120, 60, 300, 240, 180], 0.5), 3)
        self.assertEqual(metrics.percentile([120, 60, 300, 240, 180], 0.95), 5)
        self.assertIsNone(metrics.duration(None, "2026-12-01T04:00:00Z"))

    def test_route_uses_jobs_that_ran(self):
        self.assertEqual(metrics.route([
            {"name": "CI / Required", "started_at": "2026-12-01T04:00:00Z", "conclusion": "success"},
            {"name": "Markdown", "started_at": "2026-12-01T04:00:00Z", "conclusion": "success"},
            {"name": "Test (Rust)", "started_at": "2026-12-01T04:00:00Z", "conclusion": "skipped"},
        ]), "markdown")
