# Performance

The table is the short version: what is measured, where, and what holds it
in place. Instruction and allocation counts are **gated in CI** on every
change to the measured code ([how the gate works](#the-ci-performance-gate));
the rest are measured runs, recorded with their version, host and conditions
in the [measurement history](#measurement-history).
[Profiling](performance/profiling.md) shows where time goes inside a frame.

## Results

| Workload | Hardware | Baseline | Tolerance | Detail |
|---|---|---|---|---|
| VT parser over a 1 MiB ASCII flood (extractor + state machine) | Ubuntu 24.04 x86_64, the CI job's image, under callgrind on one CPU | 4.6 million instructions per MiB | gated: +2% instructions, allocations exact | [gated workloads](performance/gate-workloads.md) |
| Output into a 187x51 grid with full scrollback (ASCII, coloured, CJK and emoji, log, full-screen redraw) | same | 122.0 million instructions per MiB of ASCII | gated: +2% instructions, allocations exact | [gated workloads](performance/gate-workloads.md) |
| CPU-renderer frame, 1600x1000: all rows changed, one line scrolled, nothing changed | same | 102.6 million, 26.8 million and 42.6 million instructions per frame | gated: +2% instructions, allocations exact | [gated workloads](performance/gate-workloads.md) |
| `kettle --version`, `--screenshot`, `--screenshot-menu` (the `just bench` probes) | same | 0.5 million, 455.7 million and 440.8 million instructions after loading; 6.4 MiB peak heap for `--screenshot` | gated: +2% instructions, +1% heap | [gated workloads](performance/gate-workloads.md) |
| 1,000,000 lines of output into scrollback | i9-10900K, Ubuntu 26.04, headless GNOME | 0.69 s, +15.0 MiB (15.8 B/line), 24.6 ms to narrow; 6.0.0 before cold storage: 1.47 s, +2,367 MiB | measured, 6 runs | [cold scrollback storage](performance/v6.md#v600--cold-scrollback-storage-and-lazy-reflow-linux) |
| 16 MiB paste into a bracketed-paste reader | i9-10900K, Ubuntu 26.04 | 209.7 ms (76 MiB/s); Ghostty 389.7 ms | measured, 3 runs | [large pastes](performance/v6.md#v600--large-pastes-and-full-screen-redraw-linux) |
| Full-screen redraw 60 times a second for 5 s | i9-10900K, CPU renderer | 224 frames shown of 300 updates; before: 111 | measured, 3 runs | [full-screen redraw](performance/v6.md#a-full-screen-redraw-60-times-a-second) |
| Launch to first frame, idle memory (`renderer = auto`) | i9-10900K, headless GNOME, 1600x1000 | 652.7 ms; 35.8 MiB PSS idle | measured, 5 runs | [Linux comparison](performance/v6.md#linux-headless-wayland-comparison-quiet-load-ubuntu-2604) |
| VT extractor, 1 MiB ASCII flood | i9-10900K / Apple M5 Max | 26.4 / 40.5 GiB/s | measured, Criterion | [extractor throughput](performance/v6.md#vt-extractor-throughput-cargo-bench---locked--p-kettle-vt---bench-extract) |

Instruction counts stand in for CPU time because they repeat exactly on a
shared runner, where wall-clock time does not; a regression in time that
does not show in instructions (cache misses, contention) is what the
measured runs below are for.

## The CI performance gate

[`scripts/perf/gate.py`](../scripts/perf/gate.py) is the gate. CI runs it in
[`perf-gate.yml`](../.github/workflows/perf-gate.yml) on pull requests and
`main` pushes that touch the measured crates, the vendored engines, the Cargo
manifests and lock, or the gate itself. It is not a required check. Run it
locally on Linux with valgrind installed: `just perf-gate`.

It measures two things:

- **Workloads.** Each `gate` bench in `kettle-vt`, `kettle-core` and
  `kettle-render` runs its workloads under callgrind, counting only the
  measured iterations, with a counting allocator.
- **Probes.** `kettle --version`, `--screenshot` and `--screenshot-menu` run
  under callgrind and DHAT. The dynamic loader's own instructions are
  reported but not gated.

The counts are compared with
[`scripts/perf/gate-baseline.json`](../scripts/perf/gate-baseline.json),
which was measured in the CI job's environment: Ubuntu 24.04 x86_64,
valgrind 3.22.0 and `rustc 1.100.1`, every process on one CPU. A run in any
other environment prints its counts and does not compare them; in CI that
mismatch fails the job.

| Metric | Tolerance over the baseline |
|---|---|
| Instructions (workloads and probes) | +2% |
| Allocations | exact |
| Allocated bytes and peak live bytes | +1% |
| Probe heap blocks, heap bytes and peak heap | +1% |
| Estimated cycles, loader instructions, wall time, peak RSS, binary size | reported only |

The tolerances live in the baseline's `tolerance` object, and a workload can
override them. The gate fails on a count above its tolerance (`regressed`),
a workload the baseline does not know (`no baseline`), or a changed
iteration count (`changed`). A count below its tolerance (`improved`)
passes, but asks for a refreshed baseline so the gain is kept.

See [Performance gate](testing/performance-gate.md) for why the counts do
not flake and how to refresh the baseline, and
[The gated workloads](performance/gate-workloads.md) for every committed
count.

## Run the benchmarks

The benches live in each crate's `benches/` directory. The `gate` benches
hold the gate's workloads; the others are Criterion benches.

| Crate | Criterion benches | Gate workloads |
|---|---|---|
| `kettle-vt` | `extract`, `parse` | `gate` |
| `kettle-core` | `stream`, `diagram_copy`, `relative_delete` | `gate` |
| `kettle-render` | `frame` | `gate` |
| `kettle-remote` | `scan` | |

```sh
cargo bench --locked -p kettle-vt --bench extract   # one Criterion bench
cargo bench -p kettle-core --bench gate             # gate workloads, timed natively
```

`just bench` runs `scripts/bench.sh`, which times the three probes five
times each:

```sh
cargo build --release -p kettle
./scripts/bench.sh
```

`scripts/bench.sh` requires GNU `time` (on macOS, `gtime` from
`brew install gnu-time`). Output goes to stdout; pipe
to a file or markdown table as you like. Its
[methodology](performance/v1.md#methodology-notes) and
[exclusions](performance/v1.md#legacy-microbench-exclusions) are recorded
with the 1.x numbers.

Kettle 4.0+ maintains macOS and Linux comparators in-tree
([`scripts/perf/README.md`](../scripts/perf/README.md); `just linux-perf`,
`just macos-perf`, `just macos-standing`), while Windows results remain
archival from the
[v3.3.0 source tree](https://github.com/Reddimus/kettle/tree/v3.3.0/scripts/perf).
To see where time goes, build with the `profiling` feature and record a
trace; see [Profiling](performance/profiling.md).

## Measurement history

Each page keeps its runs with their version, host and conditions:

- [6.0.0](performance/v6.md): cold scrollback storage, large pastes and
  full-screen redraw, candidate checks, first-window GPU start-up on Linux,
  and compact scrollback rows.
- [5.0.0](performance/v5.md): release checks and the media worker's bounds.
- [4.x](performance/v4.md): macOS standings for 4.5.2 through 4.7.0, and
  context-menu interaction latency.
- [Archived Windows measurements](performance/windows-archive.md): the
  four-terminal comparator smoke and the six-terminal gate, from before 4.0.
- [2.x](performance/v2.md): the cross-terminal harness and the 2.x
  performance work.
- [1.x and the bench script](performance/v1.md): the original Linux and
  Windows baselines, how to read them, and the `bench.sh` methodology.
