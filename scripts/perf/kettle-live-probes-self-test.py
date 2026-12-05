#!/usr/bin/env python3
"""GUI-free regression tests for the live scrollback probe."""

from __future__ import annotations

import importlib.util
import json
from pathlib import Path
import unittest
import tempfile
import subprocess
import sys
from unittest.mock import Mock
from unittest.mock import patch


SCRIPT = Path(__file__).with_name("kettle-live-probes.py")
SPEC = importlib.util.spec_from_file_location("kettle_live_probes", SCRIPT)
if SPEC is None or SPEC.loader is None:
    raise RuntimeError(f"cannot load {SCRIPT}")
PROBES = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(PROBES)


class ResizeProbeTests(unittest.TestCase):
    def resize(self, times):
        live = Mock()
        with patch.object(PROBES.time, "perf_counter", side_effect=times), \
                patch.object(PROBES, "wait_for_surface", return_value={}):
            return PROBES.resize_probe(live, len(times) // 2)

    def test_single_sample_is_both_the_median_and_p95(self):
        result = self.resize([0, 0.007])
        self.assertEqual(result["median_ms"], 7)
        self.assertEqual(result["p95_ms"], 7)

    def test_both_comparator_scores_keep_the_inclusive_resize_p95(self):
        resize = self.resize([0, 0.101, 0, 0.001])
        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw)
            terminals = ("kettle", "terminator", "ghostty")
            rows = [{"command": name, "median": index} for index, name in enumerate(terminals, 1)]
            timings = root / "timings.json"
            timings.write_text(json.dumps({"results": rows}), encoding="utf-8")
            samples = root / "samples.tsv"
            samples.write_text("kettle\t1\nterminator\t2\nghostty\t3\n", encoding="utf-8")
            empty = root / "empty.tsv"
            empty.touch()
            live = root / "live.json"
            live.write_text(json.dumps({
                "resize": resize,
                "scrollback_navigation": {
                    "page_up_median_ms": 15,
                    "page_down_median_ms": 16,
                    "max_observed_display_offset": 24,
                },
            }), encoding="utf-8")
            for platform in ("linux", "macos"):
                with self.subTest(platform=platform):
                    source = SCRIPT.with_name(f"{platform}-compare.sh").read_text(encoding="utf-8")
                    scorer = source.rsplit("<<'PY'", 1)[1].split("\n", 1)[1].split("\nPY\n", 1)[0]
                    score = root / f"{platform}-score.json"
                    args = [timings, timings, timings, samples, root / "rss.json"]
                    if platform == "macos":
                        args.extend([samples, root / "idle.json", empty, empty])
                    run = subprocess.run(
                        [sys.executable, "-", *args, live, score], input=scorer,
                        capture_output=True, text=True, timeout=10,
                    )
                    self.assertEqual(run.returncode, 0, run.stderr)
                    summary = json.loads(score.read_text(encoding="utf-8"))["kettle_live"]
                    self.assertEqual(summary["resize_median_ms"], 51)
                    self.assertEqual(summary["resize_p95_ms"], 96)


class StartupTests(unittest.TestCase):
    def test_probe_uses_posix_shell_and_echo_cannot_complete_scrollback(self):
        with tempfile.TemporaryDirectory() as raw:
            live = PROBES.LiveKettle(Path('kettle'), Path('config'), Path(raw) / 'log')
            process = Mock(pid=123)
            process.poll.return_value = None
            with patch.object(PROBES.subprocess, 'Popen', return_value=process) as launch,                  patch.object(live, 'ctl', return_value=subprocess.CompletedProcess([], 0)):
                live.__enter__()
            self.assertEqual(launch.call_args.args[0][-2:], ['-e', '/bin/sh'])
        fixture = Mock()
        def echoed(method, params, timeout):
            sent = fixture.ctl.call_args_list[0].kwargs['params']['text']
            return {'matched': params['text'] in sent}
        fixture.json_ctl.side_effect = echoed
        with self.assertRaisesRegex(SystemExit, 'generator timed out'):
            PROBES.make_scrollback(fixture)
        command = fixture.ctl.call_args_list[0].kwargs['params']['text']
        output = subprocess.run(['/bin/sh', '-c', command], check=True, capture_output=True, text=True).stdout
        self.assertIn('KETTLE_PERF_SCROLL_1600', output)
        self.assertEqual(output.splitlines()[-1], 'KETTLE_PERF_SCROLL_DONE')

    def test_readiness_failure_reaps_kettle(self):
        with tempfile.TemporaryDirectory() as raw:
            live = PROBES.LiveKettle(Path('kettle'), Path('config'), Path(raw) / 'log')
            child = Mock()
            child.poll.return_value = None
            for error in (subprocess.TimeoutExpired('ctl', 2), SystemExit('not ready')):
                child.reset_mock()
                with self.subTest(error=type(error).__name__), patch.object(PROBES.subprocess, 'Popen', return_value=child), \
                        patch.object(live, 'ctl', side_effect=error):
                    with self.assertRaises(type(error)):
                        live.__enter__()
                    child.terminate.assert_called_once()
                    child.wait.assert_called_once_with(timeout=5)


class FakeLive:
    def __init__(self, no_op: str | None = None, page_down_offset: int = 0) -> None:
        self.offset = 0
        self.no_op = no_op
        self.page_down_offset = page_down_offset

    def ctl(self, method, *, params, timeout):
        assert method == "perform_action"
        action = params["action"]
        if action == self.no_op:
            return
        if action == "scroll_page_up":
            self.offset += 24
        elif action == "scroll_page_down":
            self.offset = self.page_down_offset
        elif action == "scroll_to_bottom":
            self.offset = 0
        else:
            raise AssertionError(action)

    def json_ctl(self, method, *, timeout):
        assert method == "read_screen"
        return {"display_offset": self.offset}


class ScrollbackProbeTests(unittest.TestCase):
    def probe(self, live):
        with patch.object(PROBES, "make_scrollback"):
            return PROBES.scrollback_probe(live, 2)

    def test_page_down_no_op_is_rejected(self):
        with self.assertRaisesRegex(SystemExit, "scroll_page_down"):
            self.probe(FakeLive(no_op="scroll_page_down"))

    def test_page_down_must_restore_bottom(self):
        with self.assertRaisesRegex(SystemExit, "scroll_page_down"):
            self.probe(FakeLive(page_down_offset=1))

    def test_scroll_to_bottom_no_op_is_rejected(self):
        with self.assertRaisesRegex(SystemExit, "scroll_to_bottom"):
            self.probe(FakeLive(no_op="scroll_to_bottom"))

    def test_working_navigation_records_each_cycle(self):
        result = self.probe(FakeLive())
        self.assertEqual(result["final_display_offset"], 0)
        self.assertEqual(len(result["page_up_samples_ms"]), 2)
        self.assertEqual(len(result["page_down_samples_ms"]), 2)


if __name__ == "__main__":
    unittest.main()
