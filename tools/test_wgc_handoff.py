"""Regression checks for host-only monitor timing attribution."""
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

spec = importlib.util.spec_from_file_location("handoff", Path(__file__).with_name("analyze-wgc-handoff.py"))
tool = importlib.util.module_from_spec(spec)
spec.loader.exec_module(tool)


def sample():
    points = (1_000, 1_100, 1_120, 1_120, 351_120, 351_150, 351_190)
    return dict(event="capture_ready", trace_id="A", source=44, source_time_known=True,
                source_present_us=900, capture_ready_us=351_200,
                wgc_handoff=dict(zip(tool.STAMPS, points), sequence=5, read_retries=3))


class HandoffTest(unittest.TestCase):
    def test_retries_and_equal_timestamps(self):
        report = tool.summarize([sample()])
        self.assertEqual(report["spans_us"]["receive_to_read_lock"]["max"], 350_000)
        self.assertEqual(report["spans_us"]["post_to_receive"]["max"], 0)
        self.assertEqual(report["retried_frames"], 1)
        self.assertEqual(report["measured_over_100ms"][0]["age_us"], 350_300)

    def test_unknown_is_not_zero(self):
        row = sample()
        row["source_present_us"] = 1001
        result = tool.summarize([row, {"event": "capture_ready"}])
        self.assertEqual(result["unprofiled"], 1)
        self.assertEqual(result["unknown_present"], 1)
        self.assertEqual(result["spans_us"]["present_to_dequeue"], {"n": 0})
        self.assertIsNone(result["measured_over_100ms"][0]["age_us"])

    def test_malformed_timing(self):
        for key, val in (("sequence", 0), ("read_retries", -1), ("received_us", 1119),
                         ("readable_us", True), ("dequeued_us", None), ("copied_us", 351201)):
            row = sample()
            row["wgc_handoff"][key] = val
            with self.subTest(key=key), self.assertRaises(ValueError):
                tool.summarize([row])

    def test_reused_capture_identity(self):
        with self.assertRaises(ValueError):
            tool.summarize([sample(), sample()])

    def test_motion_and_integrity(self):
        header = dict(event="trace_begin", trace_id="A", unix_origin_us=1_000_000, steady_origin_us=0)
        footer = dict(event="trace_end", lost_events=0, size_limit_reached=False, write_failed=False)
        with tempfile.TemporaryDirectory() as tmp:
            log = Path(tmp) / "host.jsonl"
            scene = Path(tmp) / "motion.csv"
            scene.write_text("begin,1000000\nend,31000000\n", encoding="utf-8")
            def save(*rows):
                log.write_text("".join(json.dumps(r) + "\n" for r in rows), encoding="utf-8")
            row = sample()
            row["capture_ready_us"] = 15_000_000
            save(header, row, footer)
            result = tool.analyze(log, scene)
            self.assertEqual(result["move"]["measured"], 1)
            self.assertEqual(result["scroll"]["measured"], 0)
            for records in ((header, row), (header, row, dict(footer, lost_events=1)),
                            (header, dict(row, trace_id="B"), footer), (header, footer, row)):
                save(*records)
                with self.assertRaises(ValueError):
                    tool.analyze(log)


if __name__ == "__main__":
    unittest.main()
