# Performance gate

Part of the [Testing overview](../TESTING.md). How the CI performance gate measures, why it does not flake, and how to refresh its baseline.

[`scripts/perf/gate.py`](../../scripts/perf/gate.py) (`just perf-gate`, CI's
[`perf-gate.yml`](ci.md#performance-gate-perf-gateyml)) measures the output path's
hot code and the `just bench` probes, and compares them with
[`scripts/perf/gate-baseline.json`](../../scripts/perf/gate-baseline.json).
[The gated workloads](../performance/gate-workloads.md#the-gated-workloads) lists the workloads.

| Measured | How | Gated |
|---|---|---|
| Instructions in each workload's measured iterations | callgrind, `--toggle-collect` on the measured region | yes, +2% |
| Allocations, allocated bytes and peak live bytes in that region | a counting global allocator in the gate binary | allocations exact; bytes +1% |
| Instructions of `kettle --version`, `--screenshot`, `--screenshot-menu` | callgrind over the whole process, less the dynamic loader's own | yes, +2% |
| Heap blocks, heap bytes and peak heap of those probes | DHAT | yes, +1% |
| The dynamic loader's instructions in those probes | callgrind, per object file | reported |
| Estimated cycles (simulated caches of fixed size) | callgrind `--cache-sim` | reported |
| Time per iteration, throughput, probe wall time and peak RSS | native runs, best or median of 5 | reported |
| Release binary size | file size | reported |

**Why it does not flake.** Callgrind and the allocator count work, not time,
so the same binary gives the same counts on any runner. The gate removes the
other sources of variation: every process runs on one CPU, so the CPU
renderer draws in one band and spawns no threads; the cache simulation uses
fixed cache sizes; and the toolchain is pinned. Every process also runs
hermetically: a fixed environment that inherits nothing (`PATH=/usr/bin:/bin`,
`LANG=C.UTF-8`, a private home), a working directory and scratch paths of
the same length on every host, and, for the probes, a copy of the binary at a
fixed path, since process start reads the executable's own path. A
fontconfig file naming an empty directory means the renderer loads Kettle's
bundled fonts and none of the runner's. Across repeated runs of one build, on
x86_64 and on arm64, instruction counts were identical for most workloads and
moved at most 0.05% where a randomly seeded hash map is in the measured path;
allocation and heap counts were identical.

What the probes still take from the host is its shared libraries. Every
Kettle process loads libX11 and libX11-xcb as it starts (a constructor in
`tiny-xlib`, which kettle-render uses to query X11 visuals). Whether
`libX11-xcb.so.1` is installed changes `kettle --version` by 7 allocations
and 13 KiB of peak heap, so the job installs both libraries explicitly, and
a local measurement needs them too. Mapping and relocating those libraries is
the dynamic loader's work, about 1.4 million instructions in every probe
and most of `kettle --version`, and it follows the builds of the host's
libraries rather than Kettle's code. The gate leaves the loader's own
instructions out of the probes' gated count and reports them beside it.

The baseline records the environment it was measured in: OS, architecture,
`rustc` and valgrind. A run anywhere else prints its counts and does not
compare them, so the gate cannot pass or fail on a different machine's
numbers; in CI that mismatch fails the job.

Run it on Linux with valgrind installed:

```sh
just perf-gate                        # build, measure, compare
just perf-gate --only core/stream     # some workloads; no probes
just perf-gate --skip-probes          # skip the release build
just perf-gate --no-valgrind          # any OS: allocation counts and timings, not compared
just perf-gate --keep-profiles DIR    # also keep every callgrind and DHAT profile in DIR
cargo bench -p kettle-core --bench gate   # one crate's workloads, timed natively
```

To find what moved a count, compare profiles: CI keeps them in its artifact
(`profiles/`). `callgrind_annotate` reads a `.callgrind` file, and DHAT's
viewer (`dh_view.html`, shipped with valgrind) opens a `.dhat.json` one. The
probe binary keeps its symbols for this; that changes no code that runs.

The report is a Markdown table on stdout (and in the job summary in CI). A
row appears for every count outside its tolerance: `regressed` fails, and
`improved` passes but asks for a refreshed baseline, so the gain is kept.

**Refreshing the baseline.** Refresh it in the change that moves the counts,
and say why in the commit message. Counts depend on the generated code, so
take them from CI's environment: every run of `perf-gate.yml` uploads
`gate-baseline.json`, the baseline its counts would make (with the committed
tolerances), as the `perf-gate-<sha>-<attempt>` artifact. Copy that file over
`scripts/perf/gate-baseline.json`. To measure it locally instead, use the
job's environment: an `ubuntu:24.04` container on an x86_64 host, with
valgrind and the workflow's Linux packages (libX11-xcb included) from apt and
the workflow's Rust toolchain from rustup, then `just perf-gate --update`. Bumping the pinned
toolchain needs a refreshed baseline in the same pull request.

Tolerances live in the baseline's `tolerance` object, per metric as a
relative `rel` and an absolute `abs` allowance. A workload can override them
with its own `tolerance` object; give the reason in the commit that adds it.

**Adding a workload.** Add a `Workload` to the crate's `benches/gate.rs`, with
its setup outside the measured iteration, then refresh the baseline. A
workload the baseline does not know fails as `no baseline`, and changing a
workload's iteration count fails as `changed`, so a baseline cannot silently
fall behind the code. Keep the iteration under a few hundred million
instructions: callgrind, with its cache simulation, runs 25 to 50 times
slower than native, and far slower still through large reallocations, which
is why the diagram-copy workloads use 64 KiB inputs.
