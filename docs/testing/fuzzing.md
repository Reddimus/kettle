# Fuzzing

Part of the [Testing overview](../TESTING.md). Deterministic sweeps in the crate tests and timed libFuzzer runs.

The byte-processing contracts have deterministic in-process sweeps and
cargo-fuzz entry points. The sweeps run with ordinary crate tests.
The libFuzzer targets live in [fuzz/](../../fuzz/) with a separate lockfile.
They do not add libFuzzer to the product graph.
Native render and ffprobe coverage runs on Linux and macOS, not Windows.

[targets.json](../../fuzz/targets.json) defines the schedule and seed crates.
[scripts/fuzz-plan.py](../../scripts/fuzz-plan.py) turns that table into the
workflow matrix and rejects names that differ from `fuzz/Cargo.toml`.
The times below are minutes per target, not total workflow duration.

| Target | Seed crate | Contract | Nightly / Sunday |
| --- | --- | --- | --- |
| `term` | `kettle-core` | PTY parsing, resize, cold history (tiny hot ring and tiny/product caps with `ColdStore::check_invariants`), selection, search, and replies stay bounded | 20 / 60 |
| `vt` | `kettle-vt` | Whole and chunked extraction agree; images and accounting stay bounded | 20 / 60 |
| `images` | `kettle-vt` | Image decoders, completion metadata, and inline markers obey their limits | 10 / 10 |
| `wire` | `kettle-media` | Directional decode budgets, round-trip bytes, and stream decoding agree | 20 / 20 |
| `session` | `kettle-media` | Session pixels match the requested size and decoded bytes | 10 / 10 |
| `sniff` | `kettle-media` | Video and HEIF/AVIF still prefix sniffing handles arbitrary bytes and declared lengths | 10 / 10 |
| `render` | `kettle-media-render` | Worker renders fit the box and satisfy the parent's reply checks | 20 / 60 |
| `pdf` | `kettle-media-render` | A PDF page, at the page each input picks, passes the same checks | 20 / 60 |
| `ffprobe` | `kettle-media-native` | Descriptions, rates, rotation, codecs, and packet indexes parse safely | 10 / 10 |
| `ctl` | `kettle-ctl` | Request framing and serialization agree; pages stay bounded | 10 / 10 |
| `update` | `kettle-update` | Signatures, asset names, hashes, and archive paths obey trust rules | 10 / 10 |
| `config` | `kettle-config` | BOM/line endings preserve parsing; keybinds and colors round-trip | 10 / 10 |
| `cold_codec` | `kettle-core` | Cold scrollback rows round-trip exactly; layouts and regularity match a scan; regular lines rewrap as the grid's reflow does | 10 / 10 |
| `cold_decode` | `kettle-core` | The cold scrollback decoder fails closed on arbitrary and damaged blocks | 10 / 10 |

The `cold_*` entry points live in the vendored engine
(`vendor/alacritty_terminal-0.26.0/src/grid/cold/fuzzing.rs`), whose own tests
run them as sweeps. They write no seeds; the planner seeds only Kettle crates,
so the table names `kettle-core`, which builds on the engine.

## What CI runs

[.github/workflows/fuzz.yml](../../.github/workflows/fuzz.yml) uses
`nightly-2026-11-30` and cargo-fuzz 0.13.2.
It runs at 07:41 UTC daily.
Sunday uses each target's Sunday time and minimizes every corpus.
Only `term`, `vt`, `render`, and `pdf` get the longer Sunday duration.

A matching PR runs every target for 60 seconds.
The PR path filter covers the workflow, `fuzz/**`, the planner,
`crates/kettle-test-support/src/mutate.rs`, crate fuzzing modules, and the
vendored cold scrollback module.
It does not trigger on every ordinary parser source edit.

Manual dispatch accepts space-separated target names; empty means all targets.
The default duration is 3,600 seconds per target.
Positive requested durations are capped at 18,000 seconds.
The planner rejects unknown target names and invalid durations.
Each target job gets its requested runtime rounded up to minutes plus
30 minutes for build, seed, and minimization overhead.
At most six target jobs run in parallel.

Each run restores a prior corpus and adds deterministic sweep seeds.
`KETTLE_FUZZ_CORPUS` names the seed output root.
A matching file in `fuzz/dict/` supplies a target dictionary.
The run uses these libFuzzer limits:

- Maximum input: 262,144 bytes.
- Resident-memory limit: 2,560 MiB.
- Per-input timeout: 30 seconds.

PRs consume cached corpora but do not save them.
Scheduled and dispatched runs save corpora, including after a failure.
Failed targets upload finding inputs from their artifact directory for 30 days.
A failed scheduled plan or fuzz job opens or updates one tracking issue.
A failure without an input artifact may be a planning, build, or seeding error.

## Run locally

Use `just fuzz-check` for the stable format/lint gate on Unix.
Use `just fuzz-guard` after changing target registration or feature wiring.
Those checks do not replace a timed sanitizer run.
On Windows, `fuzz-check` only prints that the targets are Unix-only.

For a timed run, install the workflow's pinned nightly and cargo-fuzz version.
The following example seeds the media targets and runs `render` for five minutes:

```sh
cargo install cargo-fuzz --version 0.13.2 --locked
KETTLE_FUZZ_CORPUS=$PWD/fuzz/corpus cargo test --locked -p kettle-media -p kettle-media-render -p kettle-media-native --lib fuzzing
cargo +nightly-2026-11-30 fuzz run render fuzz/corpus/render -- -dict=fuzz/dict/render.dict -max_total_time=300 -max_len=262144 -rss_limit_mb=2560 -timeout=30
```

For another target, seed its crate from the table and select that target.
Use its dictionary only if the matching dictionary exists.
Reproduce a saved finding with the same pinned nightly:

```sh
cargo +nightly-2026-11-30 fuzz run <target> <input>
```

`<target>` is a table entry; `<input>` is the saved finding file.
Keep the input and error report while reducing the case.
Add a focused regression through the ordinary crate tests after fixing it.
A successful short local run does not prove an input space is safe.
