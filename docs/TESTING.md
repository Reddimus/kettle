# Testing

This page is the quick start: what to run before a pull request, what CI
requires, and how UI baselines work. The [deep dives](#deep-dives) hold the
reference for each gate, harness and workflow.

## Quick start

Prerequisites: Rust stable (MSRV 1.95) with `rustfmt` and `clippy`, Python 3,
Git, `just`, and platform build dependencies in
[Installation](INSTALL.md#from-source). Run all recipes from the repository root
(`just --list` shows recipes for your OS):

```sh
cargo test -p <crate>    # while working on one crate
cargo fmt -p <crate>     # format the crate you changed
cargo fmt --all --check  # verify workspace formatting
just gauntlet            # run the standard pre-PR gate
```

| Main gate | When to run it | Scope |
| --- | --- | --- |
| `just gauntlet` | Before a PR | Formatting, locked build/tests/Clippy, core feature check, rustdoc, media test features, and helper fixture self-tests. |
| `just gauntlet-strict` | Releases and supply-chain edits (Unix) | Adds the extra repository checks CI runs: patched vendor checks, `deny`/`audit`/`shear`, static checks, tracked-file audit, fuzz guards, Mermaid checks, and release fixtures. |
| `just gauntlet-full` | Packaging, installer, or renderer edits (Linux or macOS) | Adds `full-native-gates` for your OS (release build, native tools, GPU adapter, and graphical session). |

A few focused recipes cover common edits:

- **Docs:** `just links` checks local Markdown links, images and heading
  fragments offline with lychee. `just mermaid-check` compiles diagrams.
  `just static-checks` runs lychee with zizmor, ShellCheck, Ruff and typos.
- **UI:** `just ui-states` captures Kettle's own UI states; see
  [UI baselines](#ui-baselines).
- **Hot paths:** `just perf-gate` measures the output path against the
  committed baseline on Linux; see [Performance](PERFORMANCE.md).

Always note any skipped check and the reason. Platform-specific checks:
[GPU rendering](testing/gates.md#renderer-backends),
[live UI smokes](testing/live-ui-smokes.md) and
[installers and packages](testing/supply-chain.md#real-packages-and-published-assets).
See [Running the gates](testing/gates.md),
[Focused recipes](testing/gates.md#focused-recipes) and
[What strict and full mean](testing/gates.md#what-strict-and-full-mean).

## What CI requires

The [core matrix](testing/ci.md#core-matrix-ciyml), `ci.yml`, runs on every
pull request and push to `main`:

- **`build`** runs stable workspace checks on Ubuntu, macOS, and Windows:
  formatting, a locked build, warnings-denied Clippy, and tests. Linux adds
  the Wayland golden-image comparison, desktop smokes, and software GPU
  checks. macOS adds UI-state geometry, native shortcut and titlebar smokes,
  and offscreen Metal checks. Windows adds native ConPTY and PowerShell
  coverage, a release CLI smoke and
  [isolated installer checks](testing/supply-chain.md#windows-installer).
- **`msrv`** runs the locked workspace build and tests with Rust 1.95 on
  Ubuntu.
- **`nightly`** and **`aarch64-linux`** are nonblocking early warnings.

Other workflows cover static checks, deep checks, scheduled dependency
audits, the performance gate, extended fuzz runs, packaging and releases. A
path-filtered workflow may not run for a change outside its filter. See
[CI](testing/ci.md) for every workflow and
[Interpreting CI evidence](testing/ci.md#interpreting-ci-evidence) for what
each result covers.

## UI baselines

`just ui-states` captures Kettle's own UI states as PNGs from a fresh,
isolated Kettle: the default window, the command palette, Settings, Search,
tabs, splits and the theme picker.

The committed Linux baselines live in
[`tests/ui-states/linux`](../tests/ui-states/linux): 80 PNGs, each state in
English and Spanish, dark and light, at the default and a narrow width.
[`tests/ui-states/README.md`](../tests/ui-states/README.md) records their
provenance and expected content. Linux CI captures fresh images under a
private headless Weston and compares them by name. A pixel differs when a
channel moves by more than 24. A state fails when more than 0.5 percent of
its pixels differ, its size changed, or its baseline is missing. macOS CI
checks geometry, not pixels.

To update a baseline:

1. Make the UI change. Take fresh captures from the same environment: the
   `ui-states-*` artifact of the Linux CI run keeps them even when the
   comparison fails, or run `scripts/run-ui-states-wayland.py` on a prepared
   Linux host.
2. Replace only the PNGs whose change you intended, in the pull request that
   changes the UI.
3. Record the source commit, CI run and environment in
   `tests/ui-states/README.md`.
4. Put the before and after images in the pull request description, and
   re-run the comparison.

Do not copy a failing capture over a baseline to make the comparison pass.
See [UI states](testing/ui-states.md) for the capture options, the private
Wayland runner and the macOS geometry mode.

## What runs where

- **Unit and integration tests.** Unit tests live near the implementation.
  Larger suites use child modules or a crate's `tests/` directory. The
  terminal harness feeds a real grid without a desktop or child process.
  See [What the tests cover](testing/coverage.md#what-the-tests-cover) and the
  [selection and replay harness](testing/coverage.md#end-to-end-harness-selection-copy-and-cast-replay).
- **Terminal conformance.** `just conformance` runs pinned esctest2 and
  ucs-detect against a live 80x25 window. The standard gate and CI exercise
  the adapter fixtures. Run the two suites locally for a conformance result.
  See [Terminal conformance](testing/conformance.md).
- **Fuzzing.** Regular crate tests run deterministic sweeps. On Unix the
  standard gate checks the fuzz workspace, and strict checks the target
  plan and feature isolation. Timed libFuzzer runs use a separate Ubuntu
  workflow on a schedule, on matching PRs, and on demand. See [Fuzzing](testing/fuzzing.md).
- **UI states and live smokes.** Golden-image checks compare fresh UI
  captures with committed Linux baselines. Live smokes drive real windows
  and check specific behavior such as search, resize, and keyboard input.
  The standard gate exercises both harnesses through headless fixtures.
  See [UI states](testing/ui-states.md) and [Live UI smokes](testing/live-ui-smokes.md).
- **Performance.** The [performance gate](testing/performance-gate.md) fails a pull
  request whose hot paths or `just bench` probes run more instructions or
  allocate more than the committed baseline allows. Run `just bench` and the
  Criterion benches for local timings. macOS CI checks the measurement helpers
  with self-tests.
  See [Responsiveness and release packages](testing/manual-checks.md#responsiveness-and-release-packages)
  and [Performance](PERFORMANCE.md).

```mermaid
flowchart LR
    accTitle: What each test gate runs
    accDescr: gauntlet-full includes gauntlet-strict, which includes gauntlet, while CI, fuzzing, and separate local runs cover the rest.
    focused["cargo test -p CRATE"] --> subset["Crate unit and integration tests"]
    full["just gauntlet-full"] --> strict["just gauntlet-strict"]
    strict --> standard["just gauntlet"]
    standard --> rust["Workspace unit and integration tests"]
    standard --> fixtures["Conformance, UI-state and live-smoke helper fixtures"]
    standard --> fuzzcheck["Unix fuzz workspace checks"]
    strict --> extra["Vendor, dependency, static, documentation and release checks"]
    full --> native["Current-OS packaging, GPU and selected live UI smokes"]
    matrix["CI build matrix"] --> rust
    matrix --> fixtures
    matrix --> desktop["Linux golden images, macOS geometry and native smokes"]
    fuzz["Ubuntu fuzz workflow"] --> timed["Timed libFuzzer runs"]
    local["Separate local runs"] --> conformance["Live terminal conformance"]
    local --> perf["Performance measurements"]
```

For a flaky test, keep the failed run's logs and artifacts, reproduce the
failure, and fix its cause. A passing rerun does not erase a failure.

## Deep dives

- [Running the gates](testing/gates.md): what each gate runs, focused recipes,
  renderer backends, host requirements and skipped tests, and the control
  registry.
- [Test coverage](testing/coverage.md): where each crate's tests live, drift
  guards and source scans, vendor coverage, the selection and replay harness,
  and the diagram gate.
- [Feature regression checks](testing/regressions.md): where to add a
  regression test, and each feature's focused tests and live checks.
- [UI states](testing/ui-states.md): captures, comparison, the private Wayland
  runner and macOS geometry checks.
- [Live UI smokes](testing/live-ui-smokes.md): smokes against real windows, how
  to run a helper and how to read its result.
- [Terminal conformance](testing/conformance.md): esctest2 and ucs-detect,
  and their reference results.
- [Performance gate](testing/performance-gate.md): what it measures, why it
  does not flake, and how to refresh its baseline.
- [Fuzzing](testing/fuzzing.md): what CI runs and how to run it locally.
- [Supply-chain fixture gates](testing/supply-chain.md): release, package and
  installer fixtures and the release trust boundary.
- [Manual / interactive checks](testing/manual-checks.md): checks that need a
  person at a real desktop.
- [CI](testing/ci.md): every workflow and how to read its evidence.
- [Accessibility checks](testing/accessibility.md): Settings values, static
  text names and accessibility tree semantics.
- [Acceptance checks](testing/acceptance.md): native acceptance procedures
  that need a real desktop, client or published package.
