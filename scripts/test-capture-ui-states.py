#!/usr/bin/env python3
"""Headless behavioral coverage for the UI regression gate."""

import contextlib
import copy
import importlib.util
import io
import json
import os
from pathlib import Path
import subprocess
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch


spec = importlib.util.spec_from_file_location(
    "capture_ui_states", Path(__file__).with_name("capture-ui-states.py")
)
capture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(capture)
ROOT = Path(__file__).resolve().parent.parent


class PathSafetyTests(unittest.TestCase):
    def symlink(self, alias, target):
        try:
            alias.symlink_to(target, target_is_directory=True)
        except (OSError, NotImplementedError):
            if os.name == "nt":
                self.skipTest("directory symlinks require Windows symlink privileges")
            raise

    def exercise(self, out, baseline, root, *, default_out=False):
        baseline.mkdir(parents=True, exist_ok=True)
        saved = baseline / "default.en.dark.default.png"
        saved.write_bytes(b"irreplaceable baseline bytes")
        sentinel = root / "unrelated"
        sentinel.write_bytes(b"keep")
        existed = out.exists()
        marker = out / ".output-sentinel"
        if existed:
            marker.write_bytes(b"keep output until validation succeeds")
        comparisons = []

        def shot(_smoke, _kettle, directory, *_args):
            result = directory / saved.name
            result.write_bytes(b"new capture bytes")
            return result

        def compare(actual, expected, *_args):
            comparisons.append((actual.resolve(), expected.resolve()))
            return "ok"

        argv = ["capture-ui-states.py", "--states", "default", "--compare", str(baseline)]
        if not default_out:
            argv += ["--out", str(out)]
        with patch.object(capture, "ROOT", root), patch("sys.argv", argv), \
                patch.object(capture, "load_live_smoke") as loader, \
                patch.object(capture, "capture_state", side_effect=shot) as shots, \
                patch.object(capture, "compare", side_effect=compare), \
                patch.object(capture.shutil, "rmtree", wraps=capture.shutil.rmtree) as delete, \
                contextlib.redirect_stdout(io.StringIO()):
            try:
                status = capture.main()
                diagnostic = ""
            except SystemExit as error:
                status = error.code
                diagnostic = str(error)
            except OSError as error:
                status = 1
                diagnostic = str(error)
        # Separate subtests keep all observable failures visible in the red run.
        for label, actual, expected in (
            ("baseline bytes", saved.read_bytes() if saved.exists() else None,
             b"irreplaceable baseline bytes"),
            ("helper loads", loader.call_count, 0),
            ("output deletions", delete.call_count, 0),
            ("output existence", out.exists(), existed),
            ("old output bytes", marker.read_bytes() if marker.exists() else None,
             b"keep output until validation succeeds" if existed else None),
            ("captures", shots.call_count, 0),
            ("comparisons", comparisons, []),
            ("unrelated bytes", sentinel.read_bytes(), b"keep"),
        ):
            with self.subTest(observation=label):
                self.assertEqual(actual, expected)
        with self.subTest(observation="clear rejection"):
            self.assertNotEqual(status, 0)
            self.assertIn("overlap", diagnostic)

    def test_rejects_equal_nested_and_symlink_aliases_before_side_effects(self):
        for kind in ("equal", "normalized", "out-ancestor", "baseline-ancestor",
                     "missing-out-child", "symlink-equal", "symlink-out-ancestor",
                     "symlink-baseline-ancestor", "symlink-parent", "compare-alias-equal",
                     "compare-alias-descendant", "default-relative"):
            with self.subTest(kind=kind), tempfile.TemporaryDirectory(dir=ROOT) as raw:
                root = Path(raw)
                baseline = root / "baseline"
                baseline.mkdir()
                out = baseline
                if kind == "normalized":
                    out = baseline / ".." / "baseline"
                elif kind in ("out-ancestor", "symlink-out-ancestor"):
                    out = root / "output"
                    baseline = out / "baselines"
                elif kind in ("baseline-ancestor", "symlink-baseline-ancestor"):
                    out = baseline / "output"
                    out.mkdir()
                elif kind == "missing-out-child":
                    out = baseline / "not-yet-created"
                elif kind == "default-relative":
                    baseline = root / "target" / "ui-states"
                    out = baseline
                if kind.startswith("symlink"):
                    out.mkdir(parents=True, exist_ok=True)
                    alias = root / "alias"
                    if kind == "symlink-parent":
                        self.symlink(alias, root)
                        out = alias / "baseline"
                    else:
                        self.symlink(alias, out)
                        out = alias
                elif kind.startswith("compare-alias"):
                    alias = root / "alias"
                    if kind == "compare-alias-descendant":
                        out = root / "output"
                        baseline = out / "baselines"
                    baseline.mkdir(parents=True, exist_ok=True)
                    self.symlink(alias, baseline)
                    baseline = alias
                with contextlib.ExitStack() as cleanup:
                    # The default output is absolute; the baseline spelling is relative.
                    if kind == "default-relative":
                        cleanup.callback(os.chdir, Path.cwd())
                        os.chdir(root)
                        baseline = Path("target/ui-states")
                    self.exercise(out, baseline, root, default_out=kind == "default-relative")

    def test_rejects_final_output_symlink_without_overlap_before_side_effects(self):
        for use_compare in (False, True):
            for default_out in (False, True):
                with self.subTest(compare=use_compare, default_out=default_out), \
                        tempfile.TemporaryDirectory(dir=ROOT) as raw:
                    root = Path(raw)
                    target = root / "saved-output"
                    target.mkdir()
                    saved = target / "default.en.dark.default.png"
                    saved.write_bytes(b"saved target bytes\x00\xff")
                    nested = target / "nested" / "sentinel"
                    nested.parent.mkdir()
                    nested.write_bytes(b"nested target bytes\x00\xfe")
                    baseline = root / "disjoint-baseline"
                    baseline.mkdir()
                    baseline_file = baseline / saved.name
                    baseline_file.write_bytes(b"saved baseline bytes\x00\xfd")
                    out = root / "target" / "ui-states" if default_out else root / "shots"
                    out.parent.mkdir(parents=True, exist_ok=True)
                    self.symlink(out, target)
                    link_stat = out.lstat()
                    link_text = out.readlink()
                    target_stat = target.stat()
                    argv = ["capture-ui-states.py", "--states", "default"]
                    if not default_out:
                        argv += ["--out", str(out)]
                    if use_compare:
                        argv += ["--compare", str(baseline)]

                    def shot(_smoke, _kettle, directory, *_args):
                        path = directory / saved.name
                        path.write_bytes(b"new capture bytes")
                        return path

                    with patch.object(capture, "ROOT", root), patch("sys.argv", argv), \
                            patch.object(capture, "load_live_smoke") as loader, \
                            patch.object(capture, "capture_state", side_effect=shot) as shots, \
                            patch.object(capture, "compare", return_value="ok") as compare, \
                            patch.object(capture.shutil, "rmtree",
                                         wraps=capture.shutil.rmtree) as delete, \
                            contextlib.redirect_stdout(io.StringIO()):
                        try:
                            status = capture.main()
                            diagnostic = ""
                        except SystemExit as error:
                            status, diagnostic = error.code, str(error)
                        except OSError as error:
                            status, diagnostic = 1, str(error)
                    for label, actual, expected in (
                        ("target bytes", saved.read_bytes() if saved.exists() else None,
                         b"saved target bytes\x00\xff"),
                        ("nested target bytes", nested.read_bytes() if nested.exists() else None,
                         b"nested target bytes\x00\xfe"),
                        ("target identity", (target.stat().st_dev, target.stat().st_ino),
                         (target_stat.st_dev, target_stat.st_ino)),
                        ("symlink exists", out.is_symlink(), True),
                        ("symlink identity", (out.lstat().st_dev, out.lstat().st_ino),
                         (link_stat.st_dev, link_stat.st_ino)),
                        ("symlink destination", out.readlink(), link_text),
                        ("baseline bytes", baseline_file.read_bytes(),
                         b"saved baseline bytes\x00\xfd"),
                        ("helper loads", loader.call_count, 0),
                        ("output deletions", delete.call_count, 0),
                        ("captures", shots.call_count, 0),
                        ("comparisons", compare.call_count, 0),
                        ("output manifest", (target / "ui-states.json").exists(), False),
                    ):
                        with self.subTest(observation=label):
                            self.assertEqual(actual, expected)
                    with self.subTest(observation="clear rejection"):
                        self.assertNotEqual(status, 0)
                        self.assertIn("--out", diagnostic)
                        self.assertIn("symlink", diagnostic)

    def test_disjoint_sibling_with_shared_prefix_compares_without_blessing(self):
        with tempfile.TemporaryDirectory(dir=ROOT) as raw:
            root = Path(raw)
            out, baseline = root / "shots", root / "shots-saved"
            out.mkdir()
            (out / "stale").write_bytes(b"old output")
            baseline.mkdir()
            saved = baseline / "default.en.dark.default.png"
            saved.write_bytes(b"saved")
            def shot(_smoke, _kettle, directory, *_args, **_kwargs):
                path = directory / saved.name
                path.write_bytes(b"different")
                return path
            with patch("sys.argv", ["capture-ui-states.py", "--out", str(out),
                                    "--compare", str(baseline), "--states", "default"]), \
                    patch.object(capture, "load_live_smoke"), \
                    patch.object(capture, "capture_state", side_effect=shot), \
                    patch.object(capture, "compare", return_value="no baseline") as compare, \
                    contextlib.redirect_stdout(io.StringIO()), \
                    contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(capture.main(), 1)
            self.assertFalse((out / "stale").exists())
            self.assertEqual(saved.read_bytes(), b"saved")
            compare.assert_called_once_with(out / saved.name, saved, (1280, 820), 24, 0.5)
            self.assertEqual(json.loads((out / "ui-states.json").read_bytes())[0]["result"],
                             "no baseline")

    def test_existing_case_aliases_on_case_insensitive_filesystems(self):
        for kind in ("equal", "out-ancestor", "baseline-ancestor"):
            with self.subTest(kind=kind), tempfile.TemporaryDirectory(dir=ROOT) as raw:
                root = Path(raw)
                baseline = root / "baseline"
                baseline.mkdir()
                alias = root / "BASELINE"
                if not alias.exists():
                    self.skipTest("requires a case-insensitive filesystem")
                out = alias
                if kind == "out-ancestor":
                    baseline = baseline / "saved"
                elif kind == "baseline-ancestor":
                    out = alias / "output"
                    out.mkdir()
                self.exercise(out, baseline, root)


def move_reset_to_another_row(geometry):
    """Only a row other than the focused, changed Appearance row has an
    enabled Reset chip."""
    rows = geometry["settings"]["rows"]
    rows[1].update(reset_rect=dict(rows[0]["reset_rect"], y=rows[1]["rect"]["y"] + 2),
                   reset_enabled=True)
    rows[0].update(reset_rect=None, reset_enabled=None)


def geometry_fixture(name, scale=1, narrow=False, height=820):
    width = (640 if narrow else 1280) / scale
    height /= scale
    def rect(x, y, w, h):
        return dict(x=x * scale, y=y * scale, width=w * scale, height=h * scale)
    content = rect(0, 28, width, height - 28)
    pane = dict(id=1, focused=True, rect=content.copy(), terminal=content.copy())
    modal = ("palette" if name.startswith("palette-") else
             "search" if name.startswith("search-") else
             name if name in ("settings", "theme-picker") else None)
    modal = "theme_picker" if modal == "theme-picker" else modal
    g = dict(surface=dict(width=int(width * scale), height=int(height * scale)), scale_factor=scale,
             content=content, panes=[pane], fullscreen=False,
             modals={key: key == modal for key in
                     ("palette", "search", "settings", "theme_picker")},
             tab_bar=dict(in_titlebar=True, height=28 * scale, y=0,
                          band=rect(78, 0, width - 78, 28),
                          new_tab=rect(width - 28, 0, 28, 28),
                          new_tab_menu=rect(width - 56, 0, 28, 28),
                          segments=[dict(rect=rect(78, 0, 100, 28), active=True)]))
    if name == "tabs":
        tab_width = min(100, (width - 78 - 56) / 3)
        g["tab_bar"]["segments"] = [dict(rect=rect(78 + i * tab_width, 0, tab_width, 28),
                                         active=i == 2) for i in range(3)]
    if name == "splits":
        half = (height - 28) / 2
        g["panes"] = [dict(id=i, focused=i == 2, rect=r, terminal=r.copy())
                      for i, r in enumerate((rect(0, 28, width / 2, 2 * half),
                                             rect(width / 2, 28, width / 2, half),
                                             rect(width / 2, 28 + half, width / 2, half)))]
    if modal in ("palette", "theme_picker"):
        g["picker"] = dict(rect=rect(40, 80, width - 80, height - 100),
                           rows_rect=rect(48, 130, width - 96, height - 160),
                           rows=[dict(rect=rect(48, 130, width - 96, 30),
                                      enabled=name != "palette-nomatch")])
        if name == "palette-query":
            g["picker"]["rows"].append(dict(rect=rect(48, 160, width - 96, 30), enabled=True))
    if modal == "settings":
        g["settings"] = dict(rect=rect(20, 40, width - 40, height - 60),
                             content_rect=rect(30, 100, width - 60, height - 130),
                             search_rect=rect(30, 50, width - 60, 30),
                             focused_row=0,
                             groups=[dict(first_row=0, rect=rect(30, 100, width - 60, 24))],
                             rows=[dict(index=0, rect=rect(30, 130, width - 60, 30),
                                        chip_rect=rect(width - 125, 131, 92, 24),
                                        step_rects=[rect(width - 125, 131, 24, 24),
                                                    rect(width - 57, 131, 24, 24)],
                                        reset_rect=rect(width - 200, 132, 60, 26),
                                        reset_enabled=True),
                                   dict(index=1, rect=rect(30, 160, width - 60, 30),
                                        chip_rect=rect(width - 125, 161, 92, 24),
                                        step_rects=[rect(width - 125, 161, 24, 24),
                                                    rect(width - 57, 161, 24, 24)],
                                        reset_rect=None, reset_enabled=None)])
    if modal == "search":
        matched = name == "search-matches"
        g["search"] = dict(rect=rect(0, height - 30, width, 30), has_match=matched,
                           status="Match" if matched else "No matches",
                           count="1/40" if matched else "No matches",
                           controls=[dict(name=key, rect=rect(i * 40, height - 30, 40, 30))
                                     for i, key in enumerate(("editor", "previous", "next", "wrap",
                                                              "case", "regex", "invert", "close"))])
        g["content"]["height"] -= 30 * scale
        g["panes"][0]["rect"]["height"] -= 30 * scale
        g["panes"][0]["terminal"]["height"] -= 30 * scale
    return g


class GeometryTests(unittest.TestCase):
    def run_fixture(self, name, geometry, raw, size="default", height=None):
        directory = Path(raw)
        out = directory / "output"
        events = []
        replies = [geometry]
        if name.startswith("search-"):
            pending = {"count": "Counting\u2026"} if name == "search-matches" else {"status": "Searching\u2026"}
            replies.append(dict(geometry, search=dict(geometry["search"], **pending)))

        class Live:
            def __enter__(self):
                return self
            def __exit__(self, *_args):
                pass
            def json_ctl(self, method, params=None):
                events.append((method, params))
                return copy.deepcopy(replies.pop()) if method == "ui_geometry" else {}
            def screenshot(self, _target):
                raise AssertionError("geometry-only must not capture PNGs")
        smoke = SimpleNamespace(LiveKettle=lambda *_args, **_kwargs: Live(),
                                live_shell_command=lambda *_args, **_kwargs: None)
        temporary_directory = tempfile.TemporaryDirectory
        with patch("sys.argv", ["capture-ui-states.py", "--out", str(out),
                                "--states", name, "--geometry-only", "--sizes", size,
                                *(["--geometry-height", str(height)] if height else [])]), \
                patch.object(capture, "load_live_smoke", return_value=smoke), \
                patch.object(capture, "time") as clock, \
                patch.object(capture.tempfile, "TemporaryDirectory",
                             side_effect=lambda **kwargs: temporary_directory(dir=directory, **kwargs)), \
                contextlib.redirect_stdout(io.StringIO()), \
                contextlib.redirect_stderr(io.StringIO()):
            clock.monotonic.side_effect = [0, 0.1, 10]
            status = capture.main()
        evidence = out / f"{name}.en.dark.{size}.geometry.json"
        self.assertIn(("resize_window", {"width": capture.SIZES[size][0],
                                         "height": height or 820}), events)
        self.assertEqual(json.loads(evidence.read_bytes()), geometry)
        self.assertEqual(list(out.glob("*.png")), [])
        self.assertFalse(replies)
        waits = name.startswith("search-") or name in ("tabs", "splits")
        self.assertEqual(clock.sleep.call_count, int(waits))
        return status, json.loads((out / "ui-states.json").read_bytes())

    def test_all_states_at_both_scales_and_widths(self):
        for name in capture.STATES:
            for scale in (1, 2):
                for narrow in (False, True):
                    with self.subTest(name=name, scale=scale, narrow=narrow), \
                            tempfile.TemporaryDirectory(dir=ROOT) as raw:
                        geometry = geometry_fixture(name, scale, narrow, height=640)
                        status, results = self.run_fixture(name, geometry, raw,
                                                           "narrow" if narrow else "default", height=640)
                        self.assertEqual(status, 0)
                        self.assertEqual(results[0]["result"], "geometry ok")

    def test_settings_groups_validate_first_rows_and_nonoverlapping_bounds(self):
        for scale in (1, 2):
            for narrow in (False, True):
                good = geometry_fixture("settings", scale, narrow)
                dimensions = capture.SIZES["narrow" if narrow else "default"]
                capture.assert_geometry(good, "settings", dimensions)
                for mutate in (
                    lambda g: g["settings"].pop("groups"),
                    lambda g: g["settings"].update(groups=[]),
                    lambda g: g["settings"]["groups"][0].update(first_row=99),
                    lambda g: g["settings"]["groups"][0]["rect"].update(x=-10),
                    lambda g: g["settings"]["groups"][0]["rect"].update(y=130 * scale),
                    lambda g: g["settings"]["groups"].append(copy.deepcopy(g["settings"]["groups"][0])),
                ):
                    bad = copy.deepcopy(good)
                    mutate(bad)
                    with self.assertRaises((AssertionError, KeyError)):
                        capture.assert_geometry(bad, "settings", dimensions)

    def test_bad_geometry_fails_and_keeps_diagnostics(self):
        cases = (
            ("default", lambda g: g["surface"].update(width=0)),
            ("default", lambda g: g["surface"].update(width=2560, height=1640)),
            ("default", lambda g: g["surface"].update(height=819)),
            ("default", lambda g: g.update(scale_factor=-1)),
            ("default", lambda g: g["panes"][0]["terminal"].update(width=2000)),
            ("default", lambda g: g["panes"][0].update(focused=False)),
            ("default", lambda g: g["tab_bar"]["band"].update(x=0)),
            ("default", lambda g: g["tab_bar"]["new_tab"].update(width=1)),
            ("default", lambda g: g["content"].update(y=0)),
            ("tabs", lambda g: g["tab_bar"]["segments"].pop()),
            ("tabs", lambda g: g["tab_bar"]["segments"][2]["rect"].update(x=-100000)),
            ("splits", lambda g: g["panes"].pop()),
            ("splits", lambda g: g["panes"][1].update(rect=g["panes"][0]["rect"].copy())),
            ("palette-empty", lambda g: g["modals"].update(palette=False)),
            ("palette-query", lambda g: g["picker"]["rect"].update(x=-10)),
            ("palette-query", lambda g: g["picker"]["rows"].pop()),
            ("palette-empty", lambda g: g["picker"].update(rows=[])),
            ("palette-nomatch", lambda g: g["picker"]["rows"][0].update(enabled=True)),
            ("settings", lambda g: g["settings"]["search_rect"].update(y=800)),
            ("settings", lambda g: g["settings"]["rows"][0].pop("step_rects")),
            ("settings", lambda g: g["settings"]["rows"][1].update(step_rects=None)),
            ("settings", lambda g: g["settings"]["rows"][0]["step_rects"].pop()),
            ("settings", lambda g: g["settings"]["rows"][0]["step_rects"].reverse()),
            ("settings", lambda g: g["settings"]["rows"][0]["step_rects"][1].update(
                g["settings"]["rows"][0]["step_rects"][0])),
            ("settings", lambda g: g["settings"]["rows"][0]["reset_rect"].update(x=-10)),
            ("settings", lambda g: g["settings"]["rows"][0].update(reset_rect=None)),
            # The changed Appearance row's chip is there but dimmed.
            ("settings", lambda g: g["settings"]["rows"][0].update(reset_enabled=False)),
            ("settings", move_reset_to_another_row),
            ("search-matches", lambda g: g["search"].update(has_match=False)),
            ("search-nomatch", lambda g: g["search"].update(has_match=True)),
            ("search-nomatch", lambda g: g["search"].update(status="Searching\u2026")),
            ("search-nomatch", lambda g: g["search"].update(status="Invalid pattern")),
            ("search-matches", lambda g: g["search"].update(status="No matches")),
            ("search-matches", lambda g: g["search"].update(count="Counting\u2026")),
            ("search-matches", lambda g: g["search"].update(count="0/40")),
            ("search-matches", lambda g: g["search"].update(count="1/39")),
            ("search-nomatch", lambda g: g["search"].update(count="1/40")),
            ("search-matches", lambda g: g["search"]["controls"].pop()),
            ("search-matches", lambda g: g["panes"][0]["rect"].update(height=792)),
            ("theme-picker", lambda g: g["picker"]["rows"][0]["rect"].update(width=2000)),
        )
        for index, (name, mutate) in enumerate(cases):
            with self.subTest(index=index, name=name), tempfile.TemporaryDirectory(dir=ROOT) as raw:
                geometry = geometry_fixture(name)
                mutate(geometry)
                status, results = self.run_fixture(name, geometry, raw)
                self.assertEqual(status, 1)
                self.assertIn("geometry:", results[0]["result"])

    def test_overflow_can_park_inactive_tabs(self):
        geometry = geometry_fixture("tabs", scale=2, narrow=True)
        geometry["tab_bar"]["segments"][0]["rect"]["x"] = -100000
        with tempfile.TemporaryDirectory(dir=ROOT) as raw:
            status, _ = self.run_fixture("tabs", geometry, raw, "narrow")
            self.assertEqual(status, 0)

    def test_requested_width_is_physical_at_both_scales(self):
        for scale in (1, 2):
            geometry = geometry_fixture("default", scale)
            with self.subTest(scale=scale), tempfile.TemporaryDirectory() as raw:
                status, rows = self.run_fixture("default", geometry, raw, size="narrow")
                self.assertEqual(status, 1)
                self.assertIn("surface (1280, 820) != requested (640, 820)", rows[0]["result"])

    def test_single_visible_settings_row_can_omit_heading_and_value_rows_have_no_steps(self):
        geometry = geometry_fixture("settings")
        settings = geometry["settings"]
        settings["rows"][1].update(index=4, step_rects=None)
        capture.assert_geometry(geometry, "settings", (1280, 820))
        settings["rows"].pop()
        settings["groups"].clear()
        capture.assert_geometry(geometry, "settings", (1280, 820))


class ScreenshotTests(unittest.TestCase):
    def test_standalone_captures_pin_the_baseline_accents(self):
        with tempfile.TemporaryDirectory() as raw:
            cfg = Path(raw) / "kettle.cfg"
            for theme, accent in (("dark", "#7dcfff"), ("light", "#016b90")):
                capture.write_config(cfg, "en", theme, Path("sh"))
                self.assertIn(f"accent-color = {accent}", cfg.read_text(encoding="utf-8").splitlines())

    @unittest.skipUnless(importlib.util.find_spec("PIL"), "PNG comparison requires Pillow")
    def test_comparison_counts_each_pixel_once_across_all_channels(self):
        from PIL import Image

        with tempfile.TemporaryDirectory() as raw:
            base, shot = Path(raw) / "base.png", Path(raw) / "shot.png"
            image = Image.new("RGBA", (5, 1))
            image.save(base)
            image.putdata([(25, 0, 0, 0), (0, 25, 0, 0), (0, 0, 25, 0), (0, 0, 0, 25), (24, 24, 24, 24)])
            image.save(shot)
            self.assertEqual(capture.compare(shot, base, image.size, 24, 80), "ok")
            self.assertEqual(capture.compare(shot, base, image.size, 24, 0), "80.00% of pixels changed")
            self.assertEqual(capture.compare(shot, base, image.size, 23, 0), "100.00% of pixels changed")

    def test_png_verdicts_through_the_capture_command(self):
        smoke = capture.load_live_smoke()
        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw)
            ref = root / "base" / "default.en.dark.default.png"
            ref.parent.mkdir()
            smoke.write_image_receipt_fixture(ref, 20, 10)
            png = ref.read_bytes()
            out = root / "out"
            class Live:
                def json_ctl(self, *_args):
                    pass
                def screenshot(self, path):
                    if payload is not None:
                        path.write_bytes(payload)

            for label, payload, expected, baseline, verdict in (
                ("bring-up", png, (20, 10), None, "captured"),
                ("no output", None, (20, 10), None, "invalid screenshot"),
                ("text", b"fixture", (20, 10), None, "not a PNG"),
                ("header only", png[:33], (20, 10), None, "missing PNG end"),
                ("no end", png[:-12], (20, 10), None, "missing PNG end"),
                ("bad checksum", png[:-1] + bytes([png[-1] ^ 1]), (20, 10), None, "checksum"),
                ("both wrong size", png, (40, 10), ref.parent, "!= requested"),
                ("missing baseline directory", png, (20, 10), root / "absent", "no baseline"),
            ):
                argv = ["capture", "--states", "default", "--out", str(out)]
                if baseline:
                    argv.extend(["--compare", str(baseline)])
                with self.subTest(label=label), patch("sys.argv", argv), \
                        patch.dict(capture.SIZES, default=expected), patch.object(capture.time, "sleep"), \
                        patch.object(smoke, "LiveKettle", return_value=contextlib.nullcontext(Live())), \
                        patch.object(smoke, "live_shell_command"), \
                        contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                    self.assertEqual(capture.main(smoke_loader=lambda: smoke), int(verdict != "captured"))
                    row, = json.loads((out / "ui-states.json").read_bytes())
                    self.assertIn(verdict, row["result"])
                    self.assertEqual(row["file"], ref.name)
            self.assertFalse((root / "absent").exists())

    @unittest.skipIf(os.name == "nt", "CI capture steps run on Unix")
    def test_linux_step_requests_comparison_with_or_without_baselines(self):
        workflow = (ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        step = workflow.split("      - name: UI states (Linux)\n")[1].split("      - name:")[0]
        self.assertIn("if: runner.os == 'Linux'", step)
        shell = step.split("        run: |\n")[1]
        with tempfile.TemporaryDirectory() as raw:
            baseline = Path(raw) / "tests/ui-states/linux"
            for present in (False, True):
                if present:
                    baseline.mkdir(parents=True)
                result = subprocess.run(["bash", "-ec", 'python3() { printf "%s\\n" "$@"; }\n' + shell],
                                        cwd=raw, capture_output=True, encoding="utf-8", check=True)
                args = result.stdout.splitlines()
                self.assertIn("scripts/run-ui-states-wayland.py", args)
                self.assertEqual(args[args.index("--compare") + 1], "tests/ui-states/linux")

    @unittest.skipIf(os.name == "nt", "CI geometry step runs on macOS")
    def test_macos_step_requests_native_geometry(self):
        workflow = (ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        step = workflow.split("      - name: UI state geometry (macOS)\n")[1].split("      - name:")[0]
        self.assertIn("if: runner.os == 'macOS'", step)
        shell = step.split("        run: |\n")[1]
        result = subprocess.run(["bash", "-ec", 'launchctl() { printf "%s\\n" "$@"; }\n' + shell],
                                capture_output=True, encoding="utf-8", check=True)
        args = result.stdout.splitlines()
        self.assertIn("scripts/capture-ui-states.py", args)
        self.assertIn("--geometry-only", args)
        self.assertEqual(args[args.index("--geometry-height") + 1], "640")
        self.assertNotIn("--compare", args)


if __name__ == "__main__":
    unittest.main()
