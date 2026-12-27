#!/usr/bin/env python3
"""Capture Kettle's UI states as PNGs, and optionally compare them to baselines.

    scripts/capture-ui-states.py [--kettle PATH] [--out DIR] [--states a,b]
                                 [--languages en,es] [--themes dark,light]
                                 [--sizes default,narrow] [--compare DIR]
                                 [--geometry-only [--geometry-height PX]]

Each state starts from a fresh, isolated Kettle: a private 0700 HOME and XDG
directories, `record = false`, and a config written only for this run, so the
developer's own config, sessions and recordings are never read or written. The
state is reached through `kettle ctl` (actions and UI keys, never a desktop
input path) and captured with `kettle ctl screenshot`, which renders the
window's own frame: no desktop, other windows or OS decorations.

With --compare, every capture is checked against the PNG of the same name in
DIR. A pixel differs when any channel differs by more than --channel-tolerance;
a state fails when more than --max-changed percent of its pixels differ, or when
the sizes differ. A missing baseline is reported, not created.
Output and baseline directories must be disjoint, including resolved symlink
aliases and ancestor/descendant paths. Output must not be a symlink.
--geometry-only asserts state and layout
from ui_geometry and saves JSON instead of PNGs; it cannot be used with --compare.
"""
from __future__ import annotations

import argparse
import importlib.util
import json
import math
import os
import shlex
import shutil
import sys
import tempfile
import time
from pathlib import Path
from typing import Callable, Dict, List, Optional, Tuple

ROOT = Path(__file__).resolve().parent.parent
FIXTURE_LINES = 40
FIXTURE_TEXT = (
    "printf '\\033[2J\\033[3J\\033[H'; "
    f"for i in $(seq 1 {FIXTURE_LINES}); do printf 'line %02d: error warning info https://example.org/p%d\\n' "
    "\"$i\" \"$i\"; done; printf '%s%s\\n' UI_STATES_ READY"
)
READY = "UI_STATES_READY"


def load_live_smoke():
    spec = importlib.util.spec_from_file_location(
        "kettle_live_ui_smoke", ROOT / "scripts" / "check-live-ui-smoke.py")
    if spec is None or spec.loader is None:
        raise SystemExit("cannot load scripts/check-live-ui-smoke.py")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


def type_text(live, text: str) -> None:
    live.json_ctl("dispatch_ui_key", {"keys": list(text)})


def action(live, name: str) -> None:
    live.json_ctl("perform_action", {"action": name})


# name -> steps run on a fresh Kettle that already shows the fixture text.
STATES: Dict[str, Callable] = {
    "default": lambda live: None,
    "palette-empty": lambda live: action(live, "command_palette"),
    "palette-query": lambda live: (action(live, "command_palette"), type_text(live, "split")),
    "palette-nomatch": lambda live: (action(live, "command_palette"), type_text(live, "qqzzxx")),
    "settings": lambda live: action(live, "open_settings"),
    "search-matches": lambda live: (action(live, "start_search"), type_text(live, "error")),
    "search-nomatch": lambda live: (action(live, "start_search"), type_text(live, "zzzqqq")),
    "tabs": lambda live: (action(live, "new_tab"), action(live, "new_tab")),
    "splits": lambda live: (action(live, "split_right"), action(live, "split_down")),
    "theme-picker": lambda live: action(live, "open_theme_picker"),
}

SIZES: Dict[str, Tuple[int, int]] = {"default": (1280, 820), "narrow": (640, 820)}


def write_config(path: Path, language: str, theme: str, shell: Path) -> None:
    # Use the Linux baseline accents in every checkout. Automatic accents depend on the launch directory.
    name, accent = ("Kettle Day", "#016b90") if theme == "light" else ("TokyoNight Night", "#7dcfff")
    lines = [
        "record = false",
        "restore-session = false",
        "check-for-updates = false",
        f"language = {language}",
        f"theme = {name}",
        f"accent-color = {accent}",
        "cursor-blink = false",
        "window-title-format = {title}",
        # Every tab and split runs the same plain shell (see capture_state).
        f"command = {shell}",
    ]
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


def private_env(home: Path) -> Dict[str, Optional[str]]:
    env: Dict[str, Optional[str]] = {"HOME": str(home)}
    for name, sub in (("XDG_CONFIG_HOME", ".config"), ("XDG_DATA_HOME", ".local/share"),
                      ("XDG_STATE_HOME", ".local/state"), ("XDG_CACHE_HOME", ".cache"),
                      ("XDG_RUNTIME_DIR", "run")):
        d = home / sub
        d.mkdir(parents=True, exist_ok=True, mode=0o700)
        env[name] = str(d)
    env["KETTLE_CONFIG"] = None
    return env


def assert_geometry(geometry, name: str, dimensions: Tuple[int, int]) -> None:
    """Check the fixed state matrix in physical surface coordinates."""
    surface = dict(x=0, y=0, **geometry["surface"])

    def inside(rect, parent, label):
        assert all(math.isfinite(rect[key]) for key in ("x", "y", "width", "height")), label
        assert rect["width"] > 0 and rect["height"] > 0, f"{label}: empty rectangle"
        for axis, extent in (("x", "width"), ("y", "height")):
            # Layout uses f32 coordinates; allow one physical pixel at shared edges.
            assert rect[axis] >= parent[axis] - 1, f"{label}: outside {axis} origin"
            assert rect[axis] + rect[extent] <= parent[axis] + parent[extent] + 1, (
                f"{label}: outside {extent}"
            )

    inside(surface, surface, "surface")
    # resize_window requests winit PhysicalSize; the renderer reports physical pixels.
    actual = (surface["width"], surface["height"])
    assert actual == dimensions, f"surface {actual} != requested {dimensions}"
    scale = geometry["scale_factor"]
    assert math.isfinite(scale) and scale > 0, "invalid backing scale"
    content = geometry["content"]
    inside(content, surface, "content")
    panes = geometry["panes"]
    assert len(panes) == (3 if name == "splits" else 1), "wrong pane count"
    assert sum(pane["focused"] is True for pane in panes) == 1, "pane focus is missing or duplicated"
    for index, pane in enumerate(panes):
        inside(pane["rect"], content, "pane")
        inside(pane["terminal"], pane["rect"], "terminal")
        for other in panes[:index]:
            a, b = pane["rect"], other["rect"]
            assert any(a[axis] + a[extent] <= b[axis] + 1 or
                       b[axis] + b[extent] <= a[axis] + 1
                       for axis, extent in (("x", "width"), ("y", "height"))), "panes overlap"

    bar = geometry["tab_bar"]
    if bar["height"] > 0:
        inside(bar["band"], surface, "tab band")
        for control in ("new_tab", "new_tab_menu"):
            inside(bar[control], bar["band"], control)
        assert len(bar["segments"]) == (3 if name == "tabs" else 1), "wrong tab count"
        assert sum(tab["active"] is True for tab in bar["segments"]) == 1, "active tab is missing"
        for tab in bar["segments"]:
            if tab["rect"]["x"] < -1000:  # the native checker also skips parked overflow tabs
                assert not tab["active"], "active tab is parked offscreen"
                continue
            inside(tab["rect"], bar["band"], "tab")
        if bar["in_titlebar"]:
            assert bar["y"] == bar["band"]["y"] == 0, "titlebar moved from top"
            assert bar["band"]["x"] > 0 or geometry["fullscreen"], "tabs overlap traffic lights"
            assert content["y"] >= bar["height"], "content overlaps titlebar"
            assert bar["height"] >= 20 * scale, "titlebar is too short"
            for control in ("new_tab", "new_tab_menu"):
                assert min(bar[control]["width"], bar[control]["height"]) >= 20 * scale, (
                    f"{control}: titlebar hit target is too small"
                )
    else:
        assert name != "tabs", "three-tab strip is hidden"

    expected = ("palette" if name.startswith("palette-") else
                "search" if name.startswith("search-") else
                {"settings": "settings", "theme-picker": "theme_picker"}.get(name))
    active = {key for key, value in geometry["modals"].items() if value}
    assert active == ({expected} if expected else set()), f"unexpected modals: {active}"
    if expected in ("palette", "theme_picker"):
        picker = geometry["picker"]
        inside(picker["rect"], surface, "picker")
        inside(picker["rows_rect"], picker["rect"], "picker results")
        assert picker["rows"], "picker has no visible rows"
        for row in picker["rows"]:
            inside(row["rect"], picker["rows_rect"], "picker row")
        assert any(row["enabled"] for row in picker["rows"]) == (name != "palette-nomatch"), (
            "picker match state is wrong"
        )
        if name == "palette-query":
            # "split" matches multiple commands in both fixture languages.
            row_height = picker["rows"][0]["rect"]["height"]
            if picker["rows_rect"]["height"] + 0.01 >= 2 * row_height:
                assert sum(row["enabled"] for row in picker["rows"]) >= 2, "missing split results"
    elif expected == "settings":
        settings = geometry["settings"]
        inside(settings["rect"], surface, "settings")
        for key in ("content_rect", "search_rect"):
            inside(settings[key], settings["rect"], key)
        assert settings["rows"], "settings has no visible rows"
        assert settings["focused_row"] == 0, "Settings did not open at Appearance"
        for row in settings["rows"]:
            inside(row["rect"], settings["content_rect"], "settings row")
            if row.get("reset_rect"):
                inside(row["reset_rect"], row["rect"], "settings reset")
            steps = row["step_rects"]
            # Appearance, Theme, Minimum contrast, Font family and both cursor
            # styles are choices.
            if row["index"] in (0, 1, 2, 3, 9, 10) or steps:
                assert steps and len(steps) == 2, "settings choice needs two steps"
                chip = row["chip_rect"]
                inside(chip, row["rect"], "settings choice chip")
                width = min(chip["height"], chip["width"] / 3)
                ends = (chip["x"], chip["x"] + chip["width"] - width)
                for step, x in zip(steps, ends):
                    inside(step, chip, "settings choice step")
                    assert all(abs(step[key] - value) <= 0.01 for key, value in (
                        ("x", x), ("y", chip["y"]), ("width", width), ("height", chip["height"])
                    )), "settings choice steps must fill opposite chip ends"
        groups = settings["groups"]
        row_indices = {row["index"] for row in settings["rows"]}
        starts = [group["first_row"] for group in groups]
        # Short panels can drop the heading to fit a single focused row.
        if groups or len(settings["rows"]) > 1:
            assert starts == [i for i in (0, 5, 9) if i in row_indices], (
                "wrong visible Appearance group headings"
            )
        for index, group in enumerate(groups):
            assert group["first_row"] in row_indices, "settings group has no first row"
            inside(group["rect"], settings["content_rect"], "settings group")
            for other in [row["rect"] for row in settings["rows"]] + [g["rect"] for g in groups[:index]]:
                a, b = group["rect"], other
                assert any(a[axis] + a[extent] <= b[axis] + 0.01 or
                           b[axis] + b[extent] <= a[axis] + 0.01
                           for axis, extent in (("x", "width"), ("y", "height"))), "settings group overlaps another item"
            row = next(row for row in settings["rows"] if row["index"] == group["first_row"])
            assert group["rect"]["y"] + group["rect"]["height"] <= row["rect"]["y"] + 0.01, "settings group follows its first row"
        # The fixture's theme line changes the focused Appearance row, so that
        # row shows an enabled Reset chip, not the dimmed one a row at its
        # default would show.
        focused = [row for row in settings["rows"] if row.get("index") == settings.get("focused_row")]
        assert focused, "settings has no focused row"
        assert focused[0].get("reset_rect"), "the changed focused row has no Reset"
        assert focused[0].get("reset_enabled") is True, "the changed focused row's Reset is dimmed"
    elif expected == "search":
        search = geometry["search"]
        inside(search["rect"], surface, "search")
        assert content["y"] + content["height"] <= search["rect"]["y"] + 1, (
            "terminal content overlaps search"
        )
        matched = name == "search-matches"
        assert search["has_match"] is matched, "search match state is wrong"
        assert search["status"] in ({"Match", "Wrapped"} if matched else {"No matches"}), (
            f"unexpected search status: {search['status']}"
        )
        count = search["count"]
        counts = (f"{i}/{FIXTURE_LINES}" for i in range(1, FIXTURE_LINES + 1)) if matched else ("No matches",)
        assert count in counts, f"unexpected match count: {count}"
        assert {control["name"] for control in search["controls"]} == {
            "editor", "previous", "next", "wrap", "case", "regex", "invert", "close"
        }, "search controls missing"
        for control in search["controls"]:
            inside(control["rect"], search["rect"], control["name"])


def capture_state(smoke, kettle: str, out: Path, name: str, language: str, theme: str,
                  size: str, dimensions: Tuple[int, int], geometry_only: bool = False) -> Path:
    label = f"{name}.{language}.{theme}.{size}"
    with tempfile.TemporaryDirectory(prefix="kettle-ui-states-") as raw:
        scratch = Path(raw)
        os.chmod(scratch, 0o700)
        home = scratch / "home"
        home.mkdir(mode=0o700)
        # `command` names a program, so the shell's flags live in a wrapper,
        # and a fixed prompt and title live in its rc file: images must not
        # carry the account's shell setup, the host name or the scratch path.
        rc = scratch / "shell.rc"
        rc.write_text("PS1='$ '\nPROMPT_COMMAND='printf \"\\033]0;shell\\007\"'\n",
                      encoding="utf-8")
        shell = scratch / "shell.sh"
        shell.write_text(f"#!/bin/sh\nexec bash --noprofile --rcfile {shlex.quote(str(rc))} -i\n",
                         encoding="utf-8")
        os.chmod(shell, 0o700)
        cfg = scratch / "kettle.cfg"
        write_config(cfg, language, theme, shell)
        env = private_env(home)
        with smoke.LiveKettle(kettle, cfg, scratch / "kettle.log", extra_env=env) as live:
            width, height = dimensions
            live.json_ctl("resize_window", {"width": width, "height": height})
            smoke.live_shell_command(live, FIXTURE_TEXT, READY, timeout_ms=15000)
            STATES[name](live)
            # Screenshots need a rendered frame. New shells also change tab and pane titles.
            if not geometry_only or name in {"tabs", "splits"}:
                time.sleep(0.6)
            if geometry_only:
                target = out / f"{label}.geometry.json"
                # Search can still be scanning when the control request returns.
                deadline = time.monotonic() + 3
                while True:
                    geometry = live.json_ctl("ui_geometry")
                    search = geometry.get("search")
                    if not isinstance(search, dict) or (
                        search.get("status") != "Searching\u2026" and search.get("count") != "Counting\u2026"
                    ):
                        break
                    if time.monotonic() >= deadline:
                        break
                    time.sleep(0.05)
                target.write_text(json.dumps(geometry, indent=2) + "\n", encoding="utf-8")
                assert_geometry(geometry, name, dimensions)
                return target
            target = out / f"{label}.png"
            live.screenshot(target)
    try:
        width, height, _ = smoke.read_rgba_png_scanlines(target)
    except (OSError, SystemExit) as error:
        raise ValueError(f"invalid screenshot: {error}") from error
    if (width, height) != dimensions:
        raise ValueError(f"PNG size {(width, height)} != requested {dimensions}")
    return target


def compare(path: Path, baseline: Path, dimensions: Tuple[int, int],
            channel_tolerance: int, max_changed: float) -> str:
    if not baseline.exists():
        return "no baseline"
    from PIL import Image, ImageChops  # optional dependency, compare mode only

    try:
        with Image.open(path, formats=["PNG"]) as shot, Image.open(baseline, formats=["PNG"]) as ref:
            if shot.size != dimensions:
                return f"PNG size {shot.size} != requested {dimensions}"
            if shot.size != ref.size:
                return f"size {shot.size} != baseline {ref.size}"
            a, b = shot.convert("RGBA"), ref.convert("RGBA")
    except OSError as error:
        return f"invalid PNG: {error}"
    red, green, blue, alpha = ImageChops.difference(a, b).split()
    peak = ImageChops.lighter(ImageChops.lighter(red, green), ImageChops.lighter(blue, alpha))
    over = sum(count for delta, count in enumerate(peak.histogram()) if delta > channel_tolerance)
    share = 100.0 * over / (a.size[0] * a.size[1])
    return "ok" if share <= max_changed else f"{share:.2f}% of pixels changed"


def directory_contains(parent: Path, child: Path) -> bool:
    if parent == child or parent in child.parents:
        return True
    # realpath preserves case on macOS, even on case-insensitive volumes.
    return parent.exists() and any(
        candidate.exists() and parent.samefile(candidate)
        for candidate in (child, *child.parents)
    )


def main(*, smoke_loader=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--kettle", default=str(ROOT / "target" / "release" / "kettle"))
    ap.add_argument("--out", default=str(ROOT / "target" / "ui-states"))
    ap.add_argument("--states", default=",".join(STATES))
    ap.add_argument("--languages", default="en")
    ap.add_argument("--themes", default="dark")
    ap.add_argument("--sizes", default="default")
    ap.add_argument("--compare", default="")
    ap.add_argument("--geometry-only", action="store_true",
                    help="assert UI state geometry and save JSON instead of PNGs (no Pillow)")
    ap.add_argument("--geometry-height", type=int, metavar="PX",
                    help="request this physical window height in geometry-only mode (default: 820)")
    ap.add_argument("--channel-tolerance", type=int, default=24)
    ap.add_argument("--max-changed", type=float, default=0.5)
    args = ap.parse_args()

    unknown = [s for s in args.states.split(",") if s not in STATES]
    if unknown:
        raise SystemExit(f"unknown states: {', '.join(unknown)}; known: {', '.join(STATES)}")
    sizes = args.sizes.split(",")
    if any(size not in SIZES for size in sizes):
        ap.error(f"unknown size in {args.sizes}; choose from {', '.join(SIZES)}")
    if args.geometry_height is not None and (not args.geometry_only or args.geometry_height <= 0):
        ap.error("--geometry-height requires --geometry-only and a positive pixel height")
    output_path = Path(args.out)
    out = output_path.resolve()
    baseline = Path(args.compare).resolve() if args.compare else None
    if baseline is not None and (
            directory_contains(out, baseline) or directory_contains(baseline, out)):
        raise SystemExit("--out and --compare directories overlap; use disjoint directories")
    if output_path.is_symlink():
        raise SystemExit("--out must not be a symlink; use a directory directly")
    if args.geometry_only and baseline is not None:
        ap.error("--geometry-only cannot compare PNG baselines")
    if out.exists():
        shutil.rmtree(out)
    out.mkdir(parents=True, mode=0o700)
    smoke = (smoke_loader or load_live_smoke)()
    failures: List[str] = []
    results = []
    for language in args.languages.split(","):
        for theme in args.themes.split(","):
            for size in sizes:
                width, height = SIZES[size]
                dimensions = (width, args.geometry_height or height)
                for name in args.states.split(","):
                    label = f"{name}.{language}.{theme}.{size}"
                    try:
                        shot = capture_state(smoke, args.kettle, out, name, language, theme,
                                             size, dimensions, geometry_only=args.geometry_only)
                        if args.geometry_only:
                            verdict = "geometry ok"
                        elif baseline is not None:
                            verdict = compare(shot, baseline / shot.name, dimensions,
                                              args.channel_tolerance, args.max_changed)
                        else:
                            verdict = "captured"
                    except (AssertionError, KeyError, TypeError, ValueError) as error:
                        verdict = f"{'geometry' if args.geometry_only else 'capture'}: {error}"
                    filename = label + (".geometry.json" if args.geometry_only else ".png")
                    if verdict not in ("captured", "ok", "geometry ok"):
                        failures.append(f"{filename}: {verdict}")
                    results.append({"file": filename, "result": verdict})
                    print(f"{filename}: {verdict}", flush=True)
    (out / "ui-states.json").write_text(json.dumps(results, indent=1) + "\n", encoding="utf-8")
    if failures:
        print("ui-states: " + "; ".join(failures), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
