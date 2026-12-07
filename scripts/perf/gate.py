#!/usr/bin/env python3
"""Performance gate: exact instruction and allocation counts against a stored baseline.

Builds the `gate` bench of kettle-vt, kettle-core and kettle-render and runs
each workload under callgrind, collecting only the measured region
(`kettle_test_support::perf_gate`). It then runs the `scripts/bench.sh`
probes (`kettle --version`, `--screenshot`, `--screenshot-menu`) under
callgrind and DHAT. Instruction counts stand in for CPU time and allocation
counts for memory. Both are exact for a given binary, so the gate can hold a
tolerance of a few percent on a shared runner. Wall-clock time and peak RSS
are measured too, natively, and only reported.

Every process runs on one CPU: the CPU renderer bands large draws across the
available parallelism, and one band keeps the counts independent of the host.
The probes are hermetic too: a copy of the binary at a fixed-length path, run
from a fixed-length working directory with a fixed environment and nothing
inherited, so process start does the same work on every host. What they still
read from the host is its shared libraries: every Kettle process loads libX11
and libX11-xcb when it starts, so the job installs both.

The baseline (`scripts/perf/gate-baseline.json`) holds counts from one
environment: the CI job's Linux image, toolchain and valgrind. A run in any
other environment reports its numbers but does not compare them. See
docs/TESTING.md ("Performance gate") for running it and refreshing the baseline.
"""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import platform
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
DEFAULT_BASELINE = ROOT / "scripts/perf/gate-baseline.json"
SCHEMA = 1

GATE_PACKAGES = ("kettle-vt", "kettle-core", "kettle-render")
# Workload names start with their package's prefix.
PACKAGE_PREFIXES = {"vt": "kettle-vt", "core": "kettle-core", "render": "kettle-render"}
# The render workloads build their overlay from `Overlay::default()`.
GATE_FEATURES = "kettle-render/test-defaults"
MEASURED_FUNCTION = "kettle_perf_gate_measured"

# Simulated caches for the estimated-cycle figure. Fixed sizes, not the
# host's, so the figure does not depend on the runner's CPU.
CACHE_GEOMETRY = ("--I1=32768,8,64", "--D1=32768,8,64", "--LL=8388608,16,64")

WORKLOAD_METRICS = ("instructions", "allocs", "alloc_bytes", "peak_live_bytes")
PROBE_METRICS = ("instructions", "heap_blocks", "heap_bytes", "heap_peak_bytes")
# Reported beside the gated metrics and kept in the baseline for context.
REPORTED_METRICS = ("estimated_cycles", "loader_instructions")

DEFAULT_TOLERANCE = {
    "instructions": {"rel": 0.02, "abs": 0},
    "estimated_cycles": {"rel": 0.02, "abs": 0},
    "allocs": {"rel": 0.0, "abs": 0},
    "alloc_bytes": {"rel": 0.01, "abs": 0},
    "peak_live_bytes": {"rel": 0.01, "abs": 0},
    "heap_blocks": {"rel": 0.01, "abs": 0},
    "heap_bytes": {"rel": 0.01, "abs": 0},
    "heap_peak_bytes": {"rel": 0.01, "abs": 0},
}

PROBES = (
    ("startup", ["--version"]),
    ("screenshot", ["--screenshot", "{tmp}/shot.png"]),
    ("screenshot_menu", ["--screenshot-menu", "{tmp}/menu.png"]),
)


class GateError(Exception):
    """A setup or measurement failure, as opposed to a regression."""


# --- parsing ---------------------------------------------------------------


def parse_callgrind(text: str) -> dict[str, int]:
    """The event totals of a callgrind output file, by event name."""
    events = None
    totals = None
    for line in text.splitlines():
        if line.startswith("events:"):
            events = line.split(":", 1)[1].split()
        elif line.startswith(("totals:", "summary:")) and totals is None:
            totals = [int(value) for value in line.split(":", 1)[1].split()]
    if not events or totals is None:
        raise GateError("callgrind output has no events or totals line")
    counts = dict(zip(events, totals))
    for event in events:
        counts.setdefault(event, 0)
    return counts


def self_cost_by_object(text: str) -> dict[str, int]:
    """Instructions (the first event) each object file executed itself, from
    a callgrind output file written with `--compress-strings=no`. A cost line
    after `calls=` is the callee's inclusive cost, so it is skipped."""
    costs: dict[str, int] = {}
    names: dict[str, str] = {}
    current = function_object = "???"
    after_call = False
    for line in text.splitlines():
        if line.startswith("ob="):
            spec = line[3:].strip()
            match = re.match(r"\((\d+)\)\s*(.*)", spec)
            if match:
                if match[2]:
                    names[match[1]] = match[2]
                current = names.get(match[1], match[2])
            else:
                current = spec
        elif line.startswith("fn="):
            function_object = current
        elif line.startswith("calls="):
            after_call = True
        elif line[:1].isdigit() or line[:1] in "+-*":
            if after_call:
                after_call = False
                continue
            fields = line.split()
            if len(fields) >= 2:
                costs[function_object] = costs.get(function_object, 0) + int(fields[1])
    return costs


def is_dynamic_loader(path: str) -> bool:
    name = path.rsplit("/", 1)[-1]
    return name.startswith(("ld-linux", "ld64.so", "ld.so"))


def estimated_cycles(counts: dict[str, int]) -> int | None:
    """Ir + 5 x LL hits + 35 x memory accesses, iai-callgrind's weights."""
    needed = ("Ir", "Dr", "Dw", "I1mr", "D1mr", "D1mw", "ILmr", "DLmr", "DLmw")
    if not all(event in counts for event in needed):
        return None
    accesses = counts["Ir"] + counts["Dr"] + counts["Dw"]
    l1_misses = counts["I1mr"] + counts["D1mr"] + counts["D1mw"]
    ram = counts["ILmr"] + counts["DLmr"] + counts["DLmw"]
    return (accesses - l1_misses) + 5 * (l1_misses - ram) + 35 * ram


_DHAT_LINE = re.compile(r"^==\d+== (Total|At t-gmax|At t-end):\s+([\d,]+) bytes in ([\d,]+) blocks", re.M)


def parse_dhat(stderr: str) -> dict[str, int]:
    """Heap totals from DHAT's summary on stderr."""
    found = {label: (int(nbytes.replace(",", "")), int(blocks.replace(",", "")))
             for label, nbytes, blocks in _DHAT_LINE.findall(stderr)}
    if "Total" not in found or "At t-gmax" not in found:
        raise GateError("DHAT printed no heap summary")
    return {
        "heap_bytes": found["Total"][0],
        "heap_blocks": found["Total"][1],
        "heap_peak_bytes": found["At t-gmax"][0],
    }


def parse_workload_list(text: str) -> list[dict]:
    workloads = []
    for line in text.splitlines():
        if not line.strip():
            continue
        name, iterations, nbytes = line.split("\t")
        workloads.append({"name": name, "iterations": int(iterations), "bytes": int(nbytes)})
    return workloads


def cargo_executables(messages: str, target_name: str) -> list[tuple[str, Path]]:
    """(package name, executable) for every built target named `target_name`."""
    found = []
    for line in messages.splitlines():
        try:
            message = json.loads(line)
        except json.JSONDecodeError:
            continue
        if not isinstance(message, dict) or message.get("reason") != "compiler-artifact":
            continue
        target, executable = message.get("target") or {}, message.get("executable")
        if target.get("name") == target_name and executable:
            found.append((package_name(message["package_id"]), Path(executable)))
    return found


def package_name(package_id: str) -> str:
    """The package name in a Cargo package ID, in either spelling:
    `kettle-vt 6.0.0 (path+file:///repo/crates/kettle-vt)` or
    `path+file:///repo/crates/kettle-vt#6.0.0` (`...#name@6.0.0` when the
    directory has another name)."""
    if " " in package_id:
        return package_id.split(" ", 1)[0]
    url, _, fragment = package_id.partition("#")
    if "@" in fragment:
        return fragment.split("@", 1)[0]
    return url.rstrip("/").rsplit("/", 1)[-1]


# --- comparison ------------------------------------------------------------


def tolerance_for(baseline: dict, kind: str, name: str, metric: str) -> dict:
    tolerance = dict(DEFAULT_TOLERANCE.get(metric, {"rel": 0.0, "abs": 0}))
    tolerance.update(baseline.get("tolerance", {}).get(metric, {}))
    override = baseline.get(kind, {}).get(name, {}).get("tolerance", {}).get(metric)
    if override:
        tolerance.update(override)
    return tolerance


def compare(baseline: dict, result: dict) -> list[dict]:
    """One row per gated metric: its baseline, its value and a verdict."""
    rows = []
    for kind, metrics in (("workloads", WORKLOAD_METRICS), ("probes", PROBE_METRICS)):
        expected = baseline.get(kind, {})
        measured = result.get(kind, {})
        for name in sorted(set(expected) | set(measured)):
            if name not in measured:
                rows.append({"kind": kind, "name": name, "metric": "-", "verdict": "not run"})
                continue
            if name not in expected:
                rows.append({"kind": kind, "name": name, "metric": "-", "verdict": "no baseline"})
                continue
            base, now = expected[name], measured[name]
            if kind == "workloads" and base.get("iterations") != now.get("iterations"):
                rows.append({"kind": kind, "name": name, "metric": "iterations",
                             "baseline": base.get("iterations"), "value": now.get("iterations"),
                             "verdict": "changed"})
                continue
            for metric in metrics + REPORTED_METRICS:
                if base.get(metric) is None or now.get(metric) is None:
                    continue
                tolerance = tolerance_for(baseline, kind, name, metric)
                rows.append(judge(kind, name, metric, base[metric], now[metric], tolerance,
                                  gated=metric in metrics))
    return rows


def judge(kind, name, metric, base, now, tolerance, *, gated=True) -> dict:
    ceiling = base * (1 + tolerance["rel"]) + tolerance["abs"]
    floor = base * (1 - tolerance["rel"]) - tolerance["abs"]
    if now > ceiling:
        verdict = "regressed" if gated else "worse"
    elif now < floor:
        verdict = "improved"
    else:
        verdict = "ok"
    change = (now - base) / base if base else (0.0 if now == base else float("inf"))
    return {"kind": kind, "name": name, "metric": metric, "baseline": base, "value": now,
            "change": change, "allowed": tolerance, "verdict": verdict}


FAILING = {"regressed", "no baseline", "changed"}


def failures(rows: list[dict]) -> list[dict]:
    return [row for row in rows if row["verdict"] in FAILING]


# --- reporting -------------------------------------------------------------


def fmt_count(value) -> str:
    return "-" if value is None else f"{value:,}"


def fmt_change(row: dict) -> str:
    change = row.get("change")
    if change is None:
        return ""
    if change == float("inf"):
        return "new"
    return f"{change:+.2%}"


def markdown(result: dict, rows: list[dict], compared: bool, note: str = "") -> str:
    lines = ["## Performance gate", ""]
    if note:
        lines += [note, ""]
    env = result["environment"]
    pinning = "one CPU" if env.get("one_cpu") else "not pinned to one CPU"
    lines.append(f"`{env.get('rustc', '?')}`, `{env.get('valgrind') or 'no valgrind'}`, "
                 f"{env.get('system')} {env.get('machine')}, {env.get('libc') or 'unknown libc'}, {pinning}.")
    lines.append("")
    if compared:
        bad = failures(rows)
        lines.append(f"**{'FAIL' if bad else 'PASS'}**: {len(bad)} failing of "
                     f"{sum(1 for row in rows if row['metric'] in WORKLOAD_METRICS + PROBE_METRICS)} "
                     "gated counts.")
        lines.append("")
        interesting = [row for row in rows if row["verdict"] != "ok"]
        if interesting:
            lines += ["| Workload | Metric | Baseline | Now | Change | Verdict |",
                      "|---|---|---:|---:|---:|---|"]
            for row in interesting:
                lines.append(f"| `{row['name']}` | {row['metric']} | {fmt_count(row.get('baseline'))} "
                             f"| {fmt_count(row.get('value'))} | {fmt_change(row)} | {row['verdict']} |")
            lines.append("")
    lines += ["### Workloads", "",
              "| Workload | Iter | Instr / iter | Est. cycles / iter | Allocs / iter | Bytes / iter "
              "| Peak live | Time / iter | Throughput |",
              "|---|---:|---:|---:|---:|---:|---:|---:|---:|"]
    for name, w in sorted(result["workloads"].items()):
        n = w["iterations"]

        def per(key, w=w, n=n):
            return fmt_count(None if w.get(key) is None else round(w[key] / n))

        seconds = w.get("best_ns", 0) / 1e9 / n if w.get("best_ns") else None
        time_text = "-" if seconds is None else f"{seconds * 1e6:,.1f} us"
        throughput = ("" if not seconds or not w.get("bytes")
                      else f"{w['bytes'] / seconds / (1 << 20):,.1f} MiB/s")
        lines.append(f"| `{name}` | {n} | {per('instructions')} | {per('estimated_cycles')} "
                     f"| {per('allocs')} | {per('alloc_bytes')} | {fmt_count(w.get('peak_live_bytes'))} "
                     f"| {time_text} | {throughput} |")
    if result.get("probes"):
        lines += ["", "### `scripts/bench.sh` probes", "",
                  "| Probe | Instructions | Loader (reported) | Heap blocks | Heap bytes | Peak heap "
                  "| Wall (median) | Max RSS (median) |",
                  "|---|---:|---:|---:|---:|---:|---:|---:|"]
        for name, p in sorted(result["probes"].items()):
            wall = "-" if p.get("wall_ms") is None else f"{p['wall_ms']:.1f} ms"
            rss = "-" if p.get("max_rss_kib") is None else f"{p['max_rss_kib'] / 1024:.1f} MiB"
            lines.append(f"| `{name}` | {fmt_count(p.get('instructions'))} "
                         f"| {fmt_count(p.get('loader_instructions'))} | {fmt_count(p.get('heap_blocks'))} "
                         f"| {fmt_count(p.get('heap_bytes'))} | {fmt_count(p.get('heap_peak_bytes'))} "
                         f"| {wall} | {rss} |")
        if result.get("binary_bytes"):
            lines += ["", f"Release `kettle` binary, symbols kept: {result['binary_bytes']:,} bytes "
                      "(reported, not gated)."]
    lines += ["", "Instruction and allocation counts are gated; time, throughput and RSS are "
              "measured natively on a shared runner and only reported."]
    return "\n".join(lines) + "\n"


def baseline_from(result: dict, previous: dict | None) -> dict:
    """The deterministic part of `result`, with `previous`'s tolerances."""
    keep_workload = ("iterations", "bytes") + WORKLOAD_METRICS + REPORTED_METRICS
    keep_probe = PROBE_METRICS + REPORTED_METRICS
    baseline = {
        "schema": SCHEMA,
        "environment": result["environment"],
        "tolerance": (previous or {}).get("tolerance", DEFAULT_TOLERANCE),
        "workloads": {},
        "probes": {},
    }
    for kind, keep in (("workloads", keep_workload), ("probes", keep_probe)):
        for name, values in sorted(result.get(kind, {}).items()):
            entry = {key: values[key] for key in keep if values.get(key) is not None}
            override = (previous or {}).get(kind, {}).get(name, {}).get("tolerance")
            if override:
                entry["tolerance"] = override
            baseline[kind][name] = entry
    return baseline


def comparable(baseline: dict, result: dict) -> str | None:
    """Why `result` cannot be compared with `baseline`, or None if it can."""
    if baseline.get("schema") != SCHEMA:
        return f"baseline schema {baseline.get('schema')} is not {SCHEMA}"
    want, have = baseline.get("environment", {}), result["environment"]
    for key in ("system", "machine", "rustc", "valgrind"):
        if want.get(key) != have.get(key):
            return f"baseline {key} is {want.get(key)!r}, this run's is {have.get(key)!r}"
    return None


# --- running ---------------------------------------------------------------


def pin_to_one_cpu():
    """preexec_fn: run the child on the lowest CPU this process may use."""
    if hasattr(os, "sched_setaffinity"):
        os.sched_setaffinity(0, {min(os.sched_getaffinity(0))})


def run(cmd, *, env=None, cwd=None, pin=True, timeout=3600) -> subprocess.CompletedProcess:
    result = subprocess.run(
        [str(part) for part in cmd], cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        encoding="utf-8", errors="replace", timeout=timeout,
        preexec_fn=pin_to_one_cpu if pin else None,
    )
    if result.returncode != 0:
        raise GateError(f"{' '.join(map(str, cmd))} exited {result.returncode}:\n{result.stderr[-4000:]}")
    return result


def environment(valgrind: str | None) -> dict:
    rustc = subprocess.run(["rustc", "--version"], cwd=ROOT, stdout=subprocess.PIPE,
                           encoding="utf-8", check=True).stdout.strip()
    libc = " ".join(platform.libc_ver()).strip()
    env = {"system": platform.system(), "machine": platform.machine(), "rustc": rustc,
           "valgrind": None, "libc": libc, "one_cpu": hasattr(os, "sched_setaffinity")}
    if valgrind:
        env["valgrind"] = subprocess.run([valgrind, "--version"], stdout=subprocess.PIPE,
                                         encoding="utf-8", check=True).stdout.strip()
    return env


def packages_for(only: str) -> tuple[str, ...]:
    """The packages whose workloads `--only` can select: one when it names a
    workload prefix such as `vt/`, every package otherwise."""
    prefix = only.split("/", 1)[0] if "/" in only else None
    return (PACKAGE_PREFIXES[prefix],) if prefix in PACKAGE_PREFIXES else GATE_PACKAGES


def build_gate_binaries(cargo_env: dict, packages: tuple[str, ...]) -> list[tuple[str, Path]]:
    selected = [arg for package in packages for arg in ("-p", package)]
    features = ["--features", GATE_FEATURES] if "kettle-render" in packages else []
    built = run(["cargo", "bench", "--locked", "--no-run", "--message-format=json-render-diagnostics",
                 *selected, *features, "--bench", "gate"],
                cwd=ROOT, env=cargo_env, pin=False)
    binaries = cargo_executables(built.stdout, "gate")
    if sorted(name for name, _ in binaries) != sorted(packages):
        raise GateError(f"expected a gate bench in each of {packages}, Cargo built {binaries}")
    return binaries


def build_kettle(cargo_env: dict) -> Path:
    # The release profile with its symbols kept, so a kept profile names
    # Kettle's functions; symbols do not change the code that runs.
    built = run(["cargo", "build", "--locked", "--release", "-p", "kettle", "--bin", "kettle",
                 "--message-format=json-render-diagnostics"], cwd=ROOT,
                env={**cargo_env, "CARGO_PROFILE_RELEASE_STRIP": "none"}, pin=False)
    found = [path for _, path in cargo_executables(built.stdout, "kettle")]
    if len(found) != 1:
        raise GateError(f"expected one kettle executable, Cargo built {found}")
    return found[0]


def callgrind(valgrind: str, cmd: list, scratch: Path, *, toggle: bool, env=None,
              keep: Path | None = None) -> dict[str, int]:
    out = scratch / "callgrind.out"
    out.unlink(missing_ok=True)
    args = [valgrind, "--tool=callgrind", f"--callgrind-out-file={out}", "--dump-instr=no",
            "--dump-line=no", "--compress-strings=no", "--compress-pos=no", "--cache-sim=yes",
            *CACHE_GEOMETRY]
    if toggle:
        args.append(f"--toggle-collect=*{MEASURED_FUNCTION}*")
    result = run([*args, *cmd], env=env, cwd=scratch)
    keep_file(out, keep)
    text = out.read_text(encoding="utf-8", errors="replace")
    counts = parse_callgrind(text)
    counts["_loader"] = sum(ir for path, ir in self_cost_by_object(text).items()
                            if is_dynamic_loader(path))
    counts["_stdout"] = result.stdout
    return counts


def keep_file(path: Path, keep: Path | None):
    """Copy a profile to `keep`, when the run keeps them."""
    if keep is not None:
        keep.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(path, keep)


def profile_name(name: str) -> str:
    return name.replace("/", "__")


def measure_workload(binary: Path, workload: dict, valgrind: str | None, scratch: Path,
                     samples: int, env: dict, keep: Path | None = None) -> dict:
    entry = dict(workload)
    if valgrind:
        kept = keep / f"{profile_name(workload['name'])}.callgrind" if keep else None
        counts = callgrind(valgrind, [binary, "--run", workload["name"]], scratch, toggle=True,
                           env=env, keep=kept)
        if counts.get("Ir", 0) == 0:
            raise GateError(f"callgrind counted no instructions in {MEASURED_FUNCTION} for "
                            f"{workload['name']}; was the function renamed or inlined?")
        entry["instructions"] = counts["Ir"]
        entry["estimated_cycles"] = estimated_cycles(counts)
        reported = json.loads(counts["_stdout"].strip().splitlines()[-1])
        entry.update({key: reported[key] for key in ("allocs", "alloc_bytes", "peak_live_bytes",
                                                     "retained_bytes")})
    if samples:
        native = run([binary, "--run", workload["name"], "--samples", samples], env=env,
                     cwd=scratch)
        reported = json.loads(native.stdout.strip().splitlines()[-1])
        entry["best_ns"] = reported["best_ns"]
        for key in ("allocs", "alloc_bytes", "peak_live_bytes", "retained_bytes"):
            entry.setdefault(key, reported[key])
    return entry


def scratch_root() -> tempfile.TemporaryDirectory:
    """A private directory whose path has the same length on every host:
    `/tmp/kettle-perf-gate-` and eight random characters, whatever TMPDIR
    says. Every path a measured process sees is built under it."""
    base = "/tmp" if os.path.isdir("/tmp") else None
    return tempfile.TemporaryDirectory(prefix="kettle-perf-gate-", dir=base)


def hermetic_env(scratch: Path) -> dict:
    """The whole environment of every measured process, inherited from
    nothing: no user config, no display, a fixed PATH and locale, and a
    fontconfig file that names one empty directory, so the renderer loads
    Kettle's bundled fonts and nothing from the runner's image."""
    home = scratch / "home"
    fonts = scratch / "fonts"
    for directory in (home, fonts, scratch / "config", scratch / "data", scratch / "cache",
                      scratch / "runtime"):
        directory.mkdir(parents=True, exist_ok=True)
    (scratch / "runtime").chmod(0o700)
    conf = scratch / "fonts.conf"
    conf.write_text(f'<?xml version="1.0"?>\n<fontconfig><dir>{fonts}</dir></fontconfig>\n',
                    encoding="utf-8")
    return {"PATH": "/usr/bin:/bin", "HOME": str(home),
            "XDG_CONFIG_HOME": str(scratch / "config"), "XDG_DATA_HOME": str(scratch / "data"),
            "XDG_CACHE_HOME": str(scratch / "cache"), "XDG_RUNTIME_DIR": str(scratch / "runtime"),
            "FONTCONFIG_FILE": str(conf), "LANG": "C.UTF-8", "LC_ALL": "C.UTF-8"}


def native_probe(cmd: list, env: dict, samples: int, cwd: Path) -> tuple[float, int]:
    """Median wall-clock milliseconds and median max RSS (KiB) over `samples` runs."""
    walls, rss = [], []
    for _ in range(samples):
        start = time.perf_counter()
        child = subprocess.Popen([str(part) for part in cmd], env=env, cwd=cwd,
                                 stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                 preexec_fn=pin_to_one_cpu)
        _, status, usage = os.wait4(child.pid, 0)
        walls.append((time.perf_counter() - start) * 1e3)
        child.returncode = os.waitstatus_to_exitcode(status)
        if child.returncode != 0:
            raise GateError(f"{cmd} exited {child.returncode}")
        # ru_maxrss is KiB on Linux.
        rss.append(usage.ru_maxrss)
    return statistics.median(walls), int(statistics.median(rss))


def measure_probes(built: Path, valgrind: str | None, scratch: Path, samples: int,
                   env: dict, keep: Path | None = None) -> dict:
    # Process start reads the executable's own path (`current_exe`, the
    # install check), so the probes run a copy at a fixed-length path.
    kettle = scratch / "exe" / "kettle"
    kettle.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(built, kettle)
    probes = {}
    for name, args in PROBES:
        cmd = [kettle, *(arg.format(tmp=scratch) for arg in args)]
        entry = {}
        if valgrind:
            counts = callgrind(valgrind, cmd, scratch, toggle=False, env=env,
                               keep=keep / f"{name}.callgrind" if keep else None)
            # The dynamic loader maps and relocates the host's shared
            # libraries (libX11 and its dependencies at every start): its
            # count follows their builds, not Kettle, so it is reported and
            # left out of the gated count.
            entry["instructions"] = counts["Ir"] - counts["_loader"]
            entry["loader_instructions"] = counts["_loader"]
            entry["estimated_cycles"] = estimated_cycles(counts)
            dhat_out = scratch / "dhat.out"
            dhat = run([valgrind, "--tool=dhat", f"--dhat-out-file={dhat_out}", *cmd], env=env,
                       cwd=scratch)
            keep_file(dhat_out, keep / f"{name}.dhat.json" if keep else None)
            entry.update(parse_dhat(dhat.stderr))
        if samples:
            entry["wall_ms"], entry["max_rss_kib"] = native_probe(cmd, env, samples, scratch)
        probes[name] = entry
    return probes


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--baseline", type=Path, default=DEFAULT_BASELINE)
    parser.add_argument("--out", type=Path, help="write this run's full result here as JSON")
    parser.add_argument("--update", action="store_true",
                        help="replace the baseline with this run's counts, keeping its tolerances")
    parser.add_argument("--propose", type=Path,
                        help="write the baseline this run would make here, for review or adoption")
    parser.add_argument("--only", default="",
                        help="run only workloads whose name contains this, and no probes")
    parser.add_argument("--skip-probes", action="store_true", help="skip the release-binary probes")
    parser.add_argument("--no-valgrind", action="store_true",
                        help="native allocation counts and timings only; reports, never compares")
    parser.add_argument("--samples", type=int, default=5,
                        help="native timing samples per workload and probe; 0 skips timing")
    parser.add_argument("--keep-profiles", type=Path,
                        help="keep each callgrind and DHAT profile here, for callgrind_annotate "
                             "or DHAT's viewer")
    args = parser.parse_args(argv)

    valgrind = None if args.no_valgrind else shutil.which("valgrind")
    if not args.no_valgrind and (platform.system() != "Linux" or not valgrind):
        print("gate.py: the gate counts instructions with valgrind on Linux. Elsewhere, pass "
              "--no-valgrind for allocation counts and timings.", file=sys.stderr)
        return 2
    cargo_env = dict(os.environ)
    try:
        result = {"schema": SCHEMA, "environment": environment(valgrind), "workloads": {}, "probes": {}}
        with scratch_root() as raw:
            scratch = Path(raw)
            env = hermetic_env(scratch)
            keep = args.keep_profiles.resolve() if args.keep_profiles else None
            for _, binary in build_gate_binaries(cargo_env, packages_for(args.only)):
                listed = run([binary, "--list"]).stdout
                for workload in parse_workload_list(listed):
                    if args.only not in workload["name"]:
                        continue
                    started = time.monotonic()
                    result["workloads"][workload["name"]] = measure_workload(
                        binary, workload, valgrind, scratch, args.samples, env,
                        keep / "workloads" if keep else None)
                    print(f"gate: {workload['name']} ({time.monotonic() - started:.1f} s)",
                          file=sys.stderr, flush=True)
            if not args.skip_probes and not args.only and platform.system() == "Linux":
                kettle = build_kettle(cargo_env)
                result["binary_bytes"] = kettle.stat().st_size
                started = time.monotonic()
                result["probes"] = measure_probes(kettle, valgrind, scratch, args.samples, env,
                                                  keep / "probes" if keep else None)
                print(f"gate: probes ({time.monotonic() - started:.1f} s)", file=sys.stderr, flush=True)
    except (GateError, OSError, subprocess.SubprocessError) as error:
        print(f"gate.py: {error}", file=sys.stderr)
        return 2

    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")

    previous = json.loads(args.baseline.read_text(encoding="utf-8")) if args.baseline.exists() else None
    targets = [path for path in (args.propose, args.baseline if args.update else None) if path]
    if targets:
        if not valgrind or args.only or args.skip_probes:
            print("gate.py: a baseline needs valgrind counts for every workload and probe",
                  file=sys.stderr)
            return 2
        proposed = json.dumps(baseline_from(result, previous), indent=2) + "\n"
        for path in targets:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(proposed, encoding="utf-8")
            print(f"gate.py: wrote {path}", file=sys.stderr)
    note, rows = "", []
    if previous is None:
        note = "No baseline to compare with."
    elif not valgrind:
        note = "Native run: allocation counts and timings only, not compared with the baseline."
    else:
        note = comparable(previous, result) or ""
        if note:
            note = f"Not compared: {note}. Refresh the baseline in the CI environment."
        else:
            if args.only or args.skip_probes:
                previous = {**previous,
                            "workloads": {k: v for k, v in previous["workloads"].items()
                                          if k in result["workloads"]},
                            "probes": previous["probes"] if result["probes"] else {}}
            rows = compare(previous, result)
    compared = bool(rows)
    report = markdown(result, rows, compared, note)
    print(report)
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary, "a", encoding="utf-8") as handle:
            handle.write(report)
    if args.update or not valgrind:
        return 0
    if previous is None or not compared:
        # A missing baseline or a different environment cannot pass silently.
        return 1
    return 1 if failures(rows) else 0


if __name__ == "__main__":
    sys.exit(main())
