#!/usr/bin/env python3
"""Check the performance gate's parsing, tolerance and baseline rules without valgrind."""

import importlib.util
import json
from pathlib import Path
import re
import unittest
import unittest.mock


HERE = Path(__file__).resolve().parent
SPEC = importlib.util.spec_from_file_location("perf_gate", HERE / "gate.py")
gate = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(gate)

CALLGRIND = """# callgrind format
version: 1
creator: callgrind-3.22.0
cmd:  gate --run vt/extract/plain_flood
events: Ir Dr Dw I1mr D1mr D1mw ILmr DLmr DLmw
fn=(1) kettle_test_support::perf_gate::kettle_perf_gate_measured
0 10 4 2 1 1 0 1 0 0
totals: 1000 300 200 10 20 5 2 3 1
"""

DHAT = """==4242== DHAT, a dynamic heap analysis tool
==4242== Total:     1,234,567 bytes in 8,901 blocks
==4242== At t-gmax: 345,678 bytes in 1,200 blocks
==4242== At t-end:  0 bytes in 0 blocks
==4242== Reads:     2,000,000 bytes
"""

ENV = {"system": "Linux", "machine": "x86_64", "rustc": "rustc 1.100.0", "valgrind": "valgrind-3.22.0"}


def result(**workload):
    entry = {"iterations": 4, "bytes": 0, "instructions": 1000, "allocs": 10, "alloc_bytes": 100,
             "peak_live_bytes": 50, **workload}
    return {"schema": gate.SCHEMA, "environment": dict(ENV), "workloads": {"vt/a": entry},
            "probes": {"startup": {"instructions": 500, "heap_blocks": 3, "heap_bytes": 30,
                                   "heap_peak_bytes": 20, "wall_ms": 1.5}}}


class ParseTests(unittest.TestCase):
    def test_callgrind_totals_are_read_by_event_name(self):
        counts = gate.parse_callgrind(CALLGRIND)
        self.assertEqual(counts["Ir"], 1000)
        self.assertEqual(counts["DLmw"], 1)

    def test_older_callgrind_summary_line_is_accepted(self):
        counts = gate.parse_callgrind("events: Ir\nsummary: 77\n")
        self.assertEqual(counts, {"Ir": 77})

    def test_callgrind_without_totals_is_an_error(self):
        with self.assertRaises(gate.GateError):
            gate.parse_callgrind("events: Ir\n")

    def test_self_cost_is_summed_per_object_without_call_costs(self):
        text = """events: Ir
ob=/usr/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2
fn=_dl_relocate_object
0 700
cob=/usr/lib/x86_64-linux-gnu/libc.so.6
cfn=memcpy
calls=3 0
0 50
0 25
ob=/tmp/kettle-perf-gate-abcdefgh/exe/kettle
fn=main
0 200
ob=/usr/lib/x86_64-linux-gnu/libc.so.6
fn=memcpy
0 50
summary: 1025
"""
        costs = gate.self_cost_by_object(text)
        self.assertEqual(costs["/usr/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2"], 725)
        self.assertEqual(costs["/tmp/kettle-perf-gate-abcdefgh/exe/kettle"], 200)
        self.assertEqual(costs["/usr/lib/x86_64-linux-gnu/libc.so.6"], 50)
        self.assertEqual(sum(costs.values()), gate.parse_callgrind(text)["Ir"] - 50)
        self.assertTrue(gate.is_dynamic_loader("/lib64/ld-linux-x86-64.so.2"))
        self.assertTrue(gate.is_dynamic_loader("/usr/lib/aarch64-linux-gnu/ld-linux-aarch64.so.1"))
        self.assertFalse(gate.is_dynamic_loader("/usr/lib/x86_64-linux-gnu/libc.so.6"))

    def test_compressed_object_names_are_resolved(self):
        text = "events: Ir\nob=(1) /lib/ld-linux-x86-64.so.2\nfn=(1) a\n0 5\nob=(2) /k\nfn=(2) b\n0 7\nob=(1)\nfn=(3) c\n0 1\n"
        self.assertEqual(gate.self_cost_by_object(text), {"/lib/ld-linux-x86-64.so.2": 6, "/k": 7})

    def test_estimated_cycles_weights_cache_levels(self):
        counts = gate.parse_callgrind(CALLGRIND)
        # 1500 accesses, 35 L1 misses of which 6 reach memory.
        self.assertEqual(gate.estimated_cycles(counts), (1500 - 35) + 5 * (35 - 6) + 35 * 6)
        self.assertIsNone(gate.estimated_cycles({"Ir": 5}))

    def test_dhat_summary(self):
        self.assertEqual(gate.parse_dhat(DHAT), {
            "heap_bytes": 1234567, "heap_blocks": 8901, "heap_peak_bytes": 345678,
        })
        with self.assertRaises(gate.GateError):
            gate.parse_dhat("==1== no summary here\n")

    def test_workload_list(self):
        self.assertEqual(gate.parse_workload_list("vt/a\t16\t1048576\n\ncore/b\t2\t0\n"), [
            {"name": "vt/a", "iterations": 16, "bytes": 1048576},
            {"name": "core/b", "iterations": 2, "bytes": 0},
        ])

    def test_cargo_executables_name_their_package(self):
        lines = [
            {"reason": "compiler-artifact", "package_id": "path+file:///repo/crates/kettle-vt#6.0.0",
             "target": {"name": "gate"}, "executable": "/t/release/deps/gate-1"},
            {"reason": "compiler-artifact", "package_id": "kettle-core 6.0.0 (path+file:///repo)",
             "target": {"name": "gate"}, "executable": "/t/release/deps/gate-2"},
            {"reason": "compiler-artifact", "package_id": "path+file:///repo/crates/kettle-vt#6.0.0",
             "target": {"name": "extract"}, "executable": "/t/release/deps/extract-3"},
            {"reason": "compiler-artifact", "package_id": "path+file:///repo/crates/kettle-vt#6.0.0",
             "target": {"name": "gate"}, "executable": None},
            {"reason": "compiler-artifact", "package_id": "path+file:///repo/crates/x#kettle-render@6.0.0",
             "target": {"name": "gate"}, "executable": "/t/release/deps/gate-4"},
            {"reason": "build-finished", "success": True},
        ]
        messages = "\n".join(json.dumps(line) for line in lines) + "\nnot json\n"
        self.assertEqual(gate.cargo_executables(messages, "gate"), [
            ("kettle-vt", Path("/t/release/deps/gate-1")),
            ("kettle-core", Path("/t/release/deps/gate-2")),
            ("kettle-render", Path("/t/release/deps/gate-4")),
        ])


class HermeticTests(unittest.TestCase):
    def test_the_environment_inherits_nothing(self):
        with gate.scratch_root() as raw:
            env = gate.hermetic_env(Path(raw))
            self.assertEqual(env["PATH"], "/usr/bin:/bin")
            self.assertEqual(set(env), {"PATH", "HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME",
                                        "XDG_CACHE_HOME", "XDG_RUNTIME_DIR", "FONTCONFIG_FILE",
                                        "LANG", "LC_ALL"})
            for key, value in env.items():
                if key not in ("PATH", "LANG", "LC_ALL"):
                    self.assertTrue(value.startswith(raw), key)

    def test_the_scratch_path_has_one_length_whatever_tmpdir_says(self):
        import os
        with unittest.mock.patch.dict(os.environ, {"TMPDIR": "/nonexistent/longer/tmpdir"}):
            with gate.scratch_root() as first, gate.scratch_root() as second:
                self.assertEqual(len(first), len(second))
                if os.path.isdir("/tmp"):
                    self.assertTrue(first.startswith("/tmp/kettle-perf-gate-"))


class SelectionTests(unittest.TestCase):
    def test_a_workload_prefix_builds_only_its_package(self):
        self.assertEqual(gate.packages_for("vt/parse"), ("kettle-vt",))
        self.assertEqual(gate.packages_for("render/"), ("kettle-render",))
        self.assertEqual(gate.packages_for(""), gate.GATE_PACKAGES)
        self.assertEqual(gate.packages_for("stream"), gate.GATE_PACKAGES)
        self.assertEqual(gate.packages_for("other/x"), gate.GATE_PACKAGES)


class CompareTests(unittest.TestCase):
    def setUp(self):
        self.baseline = gate.baseline_from(result(), None)

    def verdicts(self, now):
        return {(row["name"], row["metric"]): row["verdict"] for row in gate.compare(self.baseline, now)}

    def test_identical_counts_pass(self):
        rows = gate.compare(self.baseline, result())
        self.assertTrue(rows)
        self.assertEqual(gate.failures(rows), [])

    def test_instructions_within_tolerance_pass_and_beyond_it_fail(self):
        self.assertEqual(self.verdicts(result(instructions=1020))[("vt/a", "instructions")], "ok")
        self.assertEqual(self.verdicts(result(instructions=1021))[("vt/a", "instructions")], "regressed")
        self.assertEqual(self.verdicts(result(instructions=979))[("vt/a", "instructions")], "improved")

    def test_one_more_allocation_fails(self):
        verdicts = self.verdicts(result(allocs=11))
        self.assertEqual(verdicts[("vt/a", "allocs")], "regressed")

    def test_a_workload_override_widens_only_its_own_tolerance(self):
        self.baseline["workloads"]["vt/a"]["tolerance"] = {"allocs": {"abs": 2}}
        self.assertEqual(self.verdicts(result(allocs=12))[("vt/a", "allocs")], "ok")
        self.assertEqual(self.verdicts(result(allocs=13))[("vt/a", "allocs")], "regressed")

    def test_new_workloads_and_changed_iterations_fail(self):
        now = result()
        now["workloads"]["vt/new"] = dict(now["workloads"]["vt/a"])
        self.assertEqual(self.verdicts(now)[("vt/new", "-")], "no baseline")
        self.assertEqual(self.verdicts(result(iterations=8))[("vt/a", "iterations")], "changed")

    def test_a_workload_that_did_not_run_is_reported_but_passes(self):
        now = result()
        del now["workloads"]["vt/a"]
        rows = gate.compare(self.baseline, now)
        self.assertIn(("vt/a", "-", "not run"), [(r["name"], r["metric"], r["verdict"]) for r in rows])
        self.assertEqual(gate.failures(rows), [])

    def test_reported_metrics_never_fail(self):
        self.baseline["workloads"]["vt/a"]["estimated_cycles"] = 100
        rows = gate.compare(self.baseline, result(estimated_cycles=200))
        row = next(r for r in rows if r["metric"] == "estimated_cycles")
        self.assertEqual(row["verdict"], "worse")
        self.assertEqual(gate.failures(rows), [])

    def test_probe_heap_regression_fails(self):
        now = result()
        now["probes"]["startup"]["heap_peak_bytes"] = 30
        self.assertEqual(self.verdicts(now)[("startup", "heap_peak_bytes")], "regressed")

    def test_zero_baseline_counts_flag_any_growth(self):
        baseline = gate.baseline_from(result(allocs=0), None)
        rows = gate.compare(baseline, result(allocs=1))
        row = next(r for r in rows if r["metric"] == "allocs")
        self.assertEqual(row["verdict"], "regressed")
        self.assertEqual(gate.fmt_change(row), "new")


class BaselineTests(unittest.TestCase):
    def test_baseline_keeps_only_deterministic_counts(self):
        now = result(best_ns=123, retained_bytes=-5)
        baseline = gate.baseline_from(now, None)
        self.assertNotIn("best_ns", baseline["workloads"]["vt/a"])
        self.assertNotIn("retained_bytes", baseline["workloads"]["vt/a"])
        self.assertNotIn("wall_ms", baseline["probes"]["startup"])
        self.assertEqual(baseline["tolerance"], gate.DEFAULT_TOLERANCE)

    def test_update_keeps_the_previous_tolerances(self):
        previous = gate.baseline_from(result(), None)
        previous["tolerance"] = {"instructions": {"rel": 0.05, "abs": 0}}
        previous["workloads"]["vt/a"]["tolerance"] = {"allocs": {"abs": 1}}
        baseline = gate.baseline_from(result(instructions=2000), previous)
        self.assertEqual(baseline["tolerance"], {"instructions": {"rel": 0.05, "abs": 0}})
        self.assertEqual(baseline["workloads"]["vt/a"]["tolerance"], {"allocs": {"abs": 1}})
        self.assertEqual(baseline["workloads"]["vt/a"]["instructions"], 2000)

    def test_environment_mismatch_is_not_comparable(self):
        baseline = gate.baseline_from(result(), None)
        self.assertIsNone(gate.comparable(baseline, result()))
        other = result()
        other["environment"]["rustc"] = "rustc 1.101.0"
        self.assertIn("rustc", gate.comparable(baseline, other))
        baseline["schema"] = 0
        self.assertIn("schema", gate.comparable(baseline, result()))

    def test_the_committed_baseline_is_well_formed(self):
        path = gate.DEFAULT_BASELINE
        if not path.exists():
            self.skipTest("no baseline committed yet")
        baseline = json.loads(path.read_text(encoding="utf-8"))
        self.assertEqual(baseline["schema"], gate.SCHEMA)
        self.assertTrue(baseline["workloads"])
        for name, entry in baseline["workloads"].items():
            for metric in gate.WORKLOAD_METRICS:
                self.assertIsInstance(entry.get(metric), int, f"{name} {metric}")
        for name, entry in baseline["probes"].items():
            for metric in gate.PROBE_METRICS:
                self.assertIsInstance(entry.get(metric), int, f"{name} {metric}")

    def test_the_baseline_was_measured_with_the_workflows_toolchain(self):
        path = gate.DEFAULT_BASELINE
        if not path.exists():
            self.skipTest("no baseline committed yet")
        workflow = (gate.ROOT / ".github/workflows/perf-gate.yml").read_text(encoding="utf-8")
        pinned = re.findall(r"(?m)^\s+toolchain: (\S+)$", workflow)
        self.assertEqual(len(pinned), 1, pinned)
        baseline = json.loads(path.read_text(encoding="utf-8"))
        self.assertTrue(baseline["environment"]["rustc"].startswith(f"rustc {pinned[0]} "),
                        "bump the workflow toolchain and the baseline together")
        self.assertEqual(baseline["environment"]["machine"], "x86_64")


class ReportTests(unittest.TestCase):
    def test_report_lists_failures_and_every_workload(self):
        baseline = gate.baseline_from(result(), None)
        now = result(instructions=1100, best_ns=4000, bytes=1 << 20)
        report = gate.markdown(now, gate.compare(baseline, now), True)
        self.assertIn("**FAIL**", report)
        self.assertIn("| `vt/a` | instructions | 1,000 | 1,100 | +10.00% | regressed |", report)
        self.assertIn("| `vt/a` | 4 | 275 |", report)
        self.assertIn("MiB/s", report)
        self.assertIn("| `startup` | 500 | - |", report)


if __name__ == "__main__":
    unittest.main()
