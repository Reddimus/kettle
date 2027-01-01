# CI

Part of the [Testing overview](../TESTING.md). Every checked-in workflow, what it runs, and how to read its evidence.

This map describes the checked-in workflow definitions, not a claim that a
particular revision has passed them. Open the linked YAML for exact commands,
path filters, permissions, and artifact retention.
All schedule times below are UTC.
A path-filtered workflow may not run for a source-only change outside its filter.

## Core matrix: `ci.yml`

[.github/workflows/ci.yml](../../.github/workflows/ci.yml) runs on every PR and push
to `main`. PRs restore Rust caches by job, platform, and toolchain. Only pushes
to `main` save them, so PR copies do not compete with shared caches.

Development and test builds use `line-tables-only` debug information to keep
hosted-runner artifacts within disk limits while retaining source locations in
backtraces. These workflow overrides apply to the dev and test profiles.

| Job ID | Host | What it runs |
| --- | --- | --- |
| `fish-shell-integration` | Ubuntu 24.04 | Default shell fixtures with Fish 3.7.x, Fish-only checks on 4.2.1 and 4.9.3, and Apple payload tests |
| `macos-26-release-icon` | macOS 26 | Release AppIcon compilation with Xcode 26.x and retained assets |
| `build` | Ubuntu, macOS, Windows latest | Stable workspace and native checks described below |
| `msrv` | Ubuntu latest | Locked workspace build and tests with Rust 1.95 |
| `nightly` | Ubuntu latest | Workspace build/tests with current nightly; nonblocking early warning |
| `aarch64-linux` | Ubuntu latest | ARM64 GNU cross-build; nonblocking early warning |

The `build` matrix runs formatting, locked workspace build, warnings-denied
Clippy, and tests. The stable workspace build and tests [disable optimization
for the app, renderer and UI](../../.github/ci-build.toml) to shorten compilation.
Release builds and local Cargo defaults stay unchanged.

For build bottlenecks, open `cargo-timing.html` from the
host's `cargo-timings` artifact within seven days. It shows crate build times
and parallelism. The matrix checks the media stub separately. Fault tests reuse
workspace dependencies and run every media worker test target. Clippy checks
the worker on its own.
It validates Justfile parsing and current-platform recipe visibility.
Each OS tests and lints the [clipboard and PTY patches](coverage.md#vendor-coverage).
It also runs shell snippets in installed native interpreters and the live-helper
and Wayland-trace self-tests.

The `build` job allows 75 minutes on Linux, 60 minutes on Windows, and 90 minutes
on macOS.
The macOS budget covers cold-cache compilation, native helper suites and both
optimized binaries. Its agent CLI smoke uses the release binary already built
in that job, invoking the same script as `just agent-cli-smoke` without a second
release build. All mandatory PTY, JSON and MCP probes remain enabled.

Linux adds these checks inside `build`:

- Vendored parser tests and Clippy, plus live clipboard tests on private X
  servers. CI requires Xvfb and xclip. The paste, OpenGL 3.3 glyph and
  [X11 presentation](gates.md#renderer-backends) checks reuse workspace
  binaries. Every named live test must run and pass.
- Tracked-file audit, required Mermaid rendering, and generated icons.
- Package templates, update-manifest, draft-asset, release-script, package/media
  installation, and online-installer fixtures.
- Fuzz guards and live-probe/menu-screenshot fixtures.
- Warnings-denied workspace rustdoc.
- Independent release application and media-worker builds.
- Native image-paste routes under Xvfb with the pinned offline composer client.
- Simulated launch-scoped cards and centered media viewer under Xvfb.
- Isolated Linux install/uninstall, including the online path when available.
- Hidden main/alternate/split job-control fixtures and negative controls.
- A windowed Xvfb GPU launch plus offscreen GPU-info, menu, and PNG checks.
- Centered confirmation dialogs and command correlation in native shells
  under Xvfb.
- Required search-history, text-presentation, split-exit-resize, window-app-id,
  program-keys, color-scheme, steady-uploads, selection-autoscroll and raw-paste
  live steps. Raw paste uses a disposable X11 clipboard. Linux CI and
  qualification install Symbola so the U+23FA pixel check cannot skip for
  lack of a monochrome font. Artifacts are retained on failure.
- Headless Wayland UI states compared with the Linux golden images.

macOS adds these checks inside `build`:

- Comparator scoring, standing-method, and A/V-sync self-tests. The
  [A/V-sync fixtures](../../scripts/perf/README.md#macos-av-sync) cover missing
  clicks and flashes at seek boundaries and unavailable output latency.
- Release AppIcon compilation through the Xcode-selection helper.
- Update-manifest and release-script fixtures, including native-only cases.
- Package-manifest and media-installation fixtures.
- Independent release application and worker builds.
- Native image-paste routes with the pinned offline composer client.
- Modal-shortcut and light-titlebar native checks.
- Required Kettle-owned agent CLI probes; unavailable third-party clients skip.
- Hidden zsh job-control fixtures and negative controls.
- Offscreen GPU-info, menu, and PNG checks on the runner's Metal adapter.
- UI-state geometry via
  `capture-ui-states.py --geometry-only --geometry-height 640` (`en`/`es`,
  dark/light themes, and default/narrow sizes; artifacts uploaded).

The Windows `build` job also runs the following checks.

- Native Python and Cargo metadata execution for both advisory scope guards.
- Native ConPTY vendor coverage and PowerShell shell integration.
- Package-manifest extraction fixtures under Windows filesystem semantics.
- A multi-resolution ICO resource check.
- A release build and piped version output through PowerShell.
- [Isolated Windows installer tests](supply-chain.md#windows-installer) with
  `scripts/check-windows-installer.ps1`.

On all three hosts, the CLI smoke builds the release binaries with `--locked`
and runs introspection and error-path checks on the `kettle` executable Cargo
reports. It verifies the exact Git revision and dirty state.
Cross-compilation does not establish native ARM runtime behavior.

The MSRV and nightly jobs need software Vulkan because workspace tests include
offscreen rendering. Their build/test result is separate from live desktop
acceptance. The nightly job here is not the timed libFuzzer workflow.

## Workflow syntax: `actionlint.yml`

[.github/workflows/actionlint.yml](../../.github/workflows/actionlint.yml)
runs for PRs and `main` pushes touching workflows, labeler configuration, or
Dependabot configuration.

The Mermaid parser, layout and paint dependencies are grouped for coordinated
review. Their exact family contract remains enforced by renderer tests; an
individual dependency resolving successfully does not approve a family upgrade.

- Job `actionlint` rejects external action/workflow references without immutable
  40-character commit SHAs, installs shellcheck, and runs pinned actionlint.
- It checks workflow syntax and embedded shell blocks on Ubuntu.
- It does not execute every workflow or prove runner-specific behavior.

## Static checks: `static-checks.yml`

[.github/workflows/static-checks.yml](../../.github/workflows/static-checks.yml)
runs on every PR and `main` push, in about a minute on Ubuntu, and compiles
nothing. `just static-checks` runs the same steps locally.

- zizmor, offline, analyzes workflows for template injection, persisted
  credentials, cache poisoning and excessive permissions. `.github/zizmor.yml`
  records the one disabled audit and why.
- ShellCheck checks standalone `*.sh`/`*.bash` scripts and the pre-commit hook
  at warning severity; actionlint covers workflow run blocks.
- typos checks spelling with the reasoned allowlist in `_typos.toml`.
- Ruff checks Python syntax, undefined names, and unused imports and variables
  with `ruff.toml`. It does not enforce formatting.
- lychee checks local Markdown links, images and heading fragments without
  network access. The tracked-file audit checks link targets but strips
  fragments.

## Deep checks: `deep-checks.yml`

[.github/workflows/deep-checks.yml](../../.github/workflows/deep-checks.yml) runs
Sundays at 07:00, on manual dispatch, and when the workflow itself changes.
Its three jobs are advisory: they point at work rather than gate merges.

- `coverage` runs `just coverage` and uploads HTML and LCOV. GPU and decoder
  tests that skip without their host count as uncovered, so read it for
  uncovered branches in limits and refusal paths, not for a percentage.
  Child fixtures that change `umask` must restore it before returning: LLVM
  writes profiles at process exit. The missing-parent creation fixture is
  covered by this job. Leaving its `0400` mask active creates a profile without
  owner-read permission; with Rust 1.99.1's LLVM 23, merging that profile traps.
  Its unit test also compares ordinary file creation before and after the
  fixture, so leaked process state fails without coverage instrumentation.
- `mutants` runs one of 26 weekly `cargo-mutants` slices over kettle-vt,
  kettle-media, kettle-config, kettle-update and kettle-state; a dispatch can
  name any `k/n` shard. A surviving mutant is a lead to check, not a failure;
  a failing unmutated baseline fails the job. A test that kills a mutant does
  not replace checking that a regression test fails against its original bug.
- `asan` runs `just sanitizer-test` on Ubuntu x86_64 with the pinned fuzz
  nightly and an instrumented standard library. System libraries stay
  uninstrumented.

## Performance gate: `perf-gate.yml`

[.github/workflows/perf-gate.yml](../../.github/workflows/perf-gate.yml) runs on
PRs and `main` pushes that touch the measured crates (`kettle`, `kettle-vt`,
`kettle-core`, `kettle-render` and the crates they load for the probes), the
vendored engines, Cargo manifests and the lock, or the gate itself, and on
manual dispatch. It is not a required check.

- Job `gate` runs `scripts/perf/gate.py` on Ubuntu 24.04 with valgrind from the
  image and Rust 1.100.1, pinned because the counts depend on the generated
  code. It fails on a count over its tolerance, an unknown workload, or an
  environment that differs from the baseline's.
- It uploads the full result and a proposed baseline for 30 days. See
  [Performance gate](performance-gate.md#performance-gate) for reading and refreshing them.

## Advisories: `audit.yml`

[.github/workflows/audit.yml](../../.github/workflows/audit.yml) runs for PRs and
`main` pushes touching Cargo manifests/locks, the lru and D-Bus scope
scripts/tests, or this workflow. It also runs daily at 06:00.

- Job `pull-request-audit` runs only for PRs. It checks the lru and D-Bus
  exception scopes and audits the product, vendor and fuzz lock graphs with
  read-only permissions.
- Job `trusted-audit` runs for pushes/schedules. Its matrix covers `product`,
  `vendor-validation` and `fuzz`; RustSec reports checks/issues in this trusted
  job.
- Trusted legs also run explicit warnings-denied audit commands so a scheduled
  report cannot leave an affected graph green merely because an issue opened.

The product command explicitly ignores `RUSTSEC-2026-0253` under the scope guard.
It also ignores the maintenance-only notices `RUSTSEC-2026-0370`,
`RUSTSEC-2026-0371` and `RUSTSEC-2026-0372` for the exact reviewed D-Bus graph.
`scripts/check-dbus-scope.py` verifies exact package versions, registry
sources, the [patched zbus 5](../../vendor/README.md#zbus-5193) path and every
reverse dependency across all targets. Linux tests cover header extensions.
Cargo audit checks registry releases but skips local paths. All other
advisories and warnings reported by `cargo audit --deny warnings` fail the
job. The vendor and fuzz graphs inherit none of these exceptions.
Read the Cargo audit configuration and guard before changing an exception.
A changed or resolved dependency path must trigger reassessment and cleanup.

## Dependency policy: `deny.yml` and `shear.yml`

[.github/workflows/deny.yml](../../.github/workflows/deny.yml) runs on PRs and
`main` pushes touching Cargo manifests/locks, `deny.toml`, or itself.
It also runs Sundays at 06:00.

- Job `cargo-deny` has `product` and `vendor-validation` matrix entries.
- Each checks licenses, sources, and bans against its manifest.
- Advisory scanning belongs to the audit workflow.

[.github/workflows/shear.yml](../../.github/workflows/shear.yml) runs on PRs and
`main` pushes touching Cargo manifests/locks, Rust sources or itself, plus
Sundays at 06:00. It compiles nothing.

- Job `shear` runs pinned cargo-shear with `--locked --deny-warnings` on Ubuntu.
- It reports declared normal, dev and build dependencies no code uses, and Rust
  files no module includes. Reviewed false positives live under each crate's
  `[package.metadata.cargo-shear]`; a stale entry there also fails.
- cargo-shear replaced cargo-machete, which missed an unused `kettle-render`
  dev-dependency.

## Timed fuzzing: `fuzz.yml`

[.github/workflows/fuzz.yml](../../.github/workflows/fuzz.yml) runs daily at
07:41, on manual dispatch, and for its fuzz-related PR path filter.
See [Fuzzing](fuzzing.md#fuzzing) for targets, durations, limits, and reproduction.

- Job `plan` tests the planner and emits its target matrix.
- Job `fuzz` runs each target on Ubuntu with the pinned nightly, restored
  corpus, sweep seeds, optional dictionary, and sanitizer runtime limits.
  Targets share Rust dependencies but keep separate corpora. Only the first
  matrix entry on a scheduled `main` run saves the Rust cache.
- Job `report` runs only after a failed scheduled plan/fuzz result and opens
  or updates the tracking issue. PR and dispatch failures do not use it.

Linux CI package setup rewrites Azure HTTP entries in direct sources and mirror
lists to the Ubuntu HTTPS archive, bounds network waits and omits recommendations.
When the runner has an `ubuntu.sources` file, both the update and installation
use only that file so an unrelated package feed cannot block the build.
Required Xauthority, fonts and cross-linker headers remain explicit dependencies.

## Native Linux audio: `linux-audio.yml`

[.github/workflows/linux-audio.yml](../../.github/workflows/linux-audio.yml)
runs on manual dispatch, pushes to `main`, and PRs touching media crates, the
audio checker, root Cargo files, or the workflow.

- Job `audio` installs ffmpeg and PulseAudio on Ubuntu.
- It builds the worker independently in the `media-worker` profile.
- It builds matching worker, decoder, and audio-output test executables and
  passes Cargo's JSON artifact records to `scripts/check-linux-audio.py`.
- The checker requires native playback, including video before a delayed audio
  track, and preserves its results as artifacts.
- Its decoder tests use a stand-in probe to check video-only fallback when
  audio probing stalls.

This native service path is stronger evidence than parser-only audio fixtures.
It still does not replace listening on the release user's hardware.

## Native macOS window: `native-window.yml`

[.github/workflows/native-window.yml](../../.github/workflows/native-window.yml)
runs on manual dispatch, pushes to `main`, and PRs touching `kettle-ui`, the
named native checker helpers, modal-shortcut helper, live-UI helper, or the
workflow.

- Job `titlebar` runs on macOS 26.
- It runs checker unit tests, builds a debug Kettle fixture, and drives the
  native caption/fullscreen check in the logged-in user's session.
- It preserves JSON, logs, and PNG evidence even after failure.

The modal-shortcut helper is in the trigger filter; this job does not run that
helper. The core CI macOS leg runs it separately.
Do not infer release-bundle acceptance from this debug fixture.

## Linux UI qualification: `ui-qualification.yml`

[.github/workflows/ui-qualification.yml](../../.github/workflows/ui-qualification.yml)
runs only on manual dispatch. It builds one release binary, binds it to the
source tree and the live-UI helper's hash, and has three fresh runner
allocations each run every scenario in
[`scripts/qualify-live-ui.py`](../../scripts/qualify-live-ui.py) 100 times
against that same artifact. Under Xvfb, `steady-uploads` checks screenshots
only. The campaign also checks selection autoscroll and multiline paste.
Use `--isolated-clipboard` only on a disposable desktop. The paste test
replaces its clipboard.

- A failed case stops its allocation without a retry. Forced cleanup at the
  deadline always fails qualification.
- A nonzero exit passes only with a matching witness of the signal that
  teardown sent to the live process-group leader; crashes and unwitnessed
  signals fail.
- The `qualification` job rejects missing allocations, changed artifacts,
  failures, incomplete rounds, or fewer than 300 successes per scenario. Logs,
  screenshots and receipts upload even when a job fails.

Dispatch it against the final candidate, then inspect the
`ui-qualification-result` and the three shard artifacts. A pass qualifies that candidate only; a changed helper or
binary needs a fresh run. Promote a scenario into the required Linux build job
in a separate reviewed change. Xvfb results do not establish physical-GPU or
desktop-focus coverage.

## Nix package: `nix.yml`

[.github/workflows/nix.yml](../../.github/workflows/nix.yml) runs on every PR and
push to `main`.

- Job `check` runs on Ubuntu 24.04 with upstream Nix installed by the action.
- It evaluates all supported systems without updating the lockfile.
- It builds the x86_64 Linux cargo-test, package-content and license checks.
- It launches the installed package under Xvfb, then explicitly builds the
  package without creating a result symlink.

[flake.nix](../../flake.nix) limits its sandboxed Rust tests to `kettle-vt` and
`kettle-remote`. The sandbox's root ancestry does not meet positive private-path
fixtures' ownership policy. Native CI remains responsible for the full workspace.

The package-content derivation compares installed desktop assets, icons, man
page, and shell snippets against the checked-in sources, including modes and
file count. The runtime derivation checks the installed package's dynamic GUI
libraries under Xvfb without borrowing `LD_LIBRARY_PATH`.
Other-system evaluation is not a native package build or runtime pass.

## Release pipeline: `release.yml`

[.github/workflows/release.yml](../../.github/workflows/release.yml) runs on
`v*` tag pushes and manual dispatch. Publication jobs require a `v` tag ref.
The jobs execute in this order:

1. `pretest` runs locked workspace tests and direct vendor tests on Ubuntu
   24.04. It checks that no shipped binary enables fuzzing features.
   On a release tag, it requires a GitHub-verified annotated tag at current
   `origin/main`, with matching Cargo, Nix, and changelog versions.
2. `package` waits for pretest. Its required matrix builds Linux x86_64,
   Linux aarch64, macOS universal and Windows x86_64 from `v6.2.0`. The Unix
   packages include the separate worker. Native legs also run the vendor suites.
3. `finalize` waits for all packages. The protected signer verifies the complete
   platform set and extracted packages, signs the canonical update feed with
   the production trust root, and renders package-manager metadata.
4. `publish` waits for finalization. It re-verifies the staged set without the
   signing secret, uploads a complete draft, checks the exact remote assets,
   and publishes once.
5. `promote` waits for publication on a tag. It points GitHub's latest release
   at the highest published stable `vMAJOR.MINOR.PATCH` release, never at an
   older one; drafts and prereleases do not qualify.
6. `upgrade` waits for publication and promotion on push-triggered runs and
   calls the reusable upgrade workflow against the new release.

Both Linux GNU packages build on Ubuntu 22.04.
The workflow rejects glibc requirements above 2.35 in the binaries.
The aarch64 package is cross-built; packaging is not native runtime acceptance.
The macOS leg runs on macOS 26, builds both architectures, compiles icons,
signs nested code and the app, notarizes, and staples the bundle.
After extracting the ZIP, it checks both architectures of the terminal and
worker against the app's minimum macOS version and verifies that the worker
links the system CoreMedia framework.

The Windows job builds the MSVC [ZIP](../RELEASING.md#windows-packages) and
tests the package on Windows.

From `v6.2.0` the finalized set contains 14 files. The four archives, update
manifest and detached signature each have a SHA-256 sidecar. The Homebrew
formula and Arch `PKGBUILD` complete the set.
Every platform package is required before publication.
An upgrade failure happens after publication and needs follow-up; it cannot
retroactively block the release that has already become public.

## Published upgrades: `upgrade.yml`

[.github/workflows/upgrade.yml](../../.github/workflows/upgrade.yml) is callable
from another workflow and supports manual dispatch with `to` and optional
`from` release tags.

- Job `linux` has Ubuntu 24.04 x86_64 and ARM runner entries. It installs the
  older release with that release's installer into a private prefix, updates
  to the newest release, checks a second update is a no-op, then uninstalls.
- Job `macos` checks out the selected release and runs the published notarized
  archive swap/seal smoke.

Linux requires `to` to be the newest published stable release.
When `from` is empty, it selects the previous stable tag.
These jobs need published assets and network access.
They exercise the deployed Linux and macOS packages. Windows installer tests
run separately and do not exercise a published Windows update.

## Review and repository maintenance

[Greptile settings](../../.greptile/config.json) enable advisory reviews on PRs,
pushes and rebases. Automatic approval and PR-description edits are disabled.

[.github/workflows/claude-review.yml](../../.github/workflows/claude-review.yml)
handles PR opened/synchronize/reopened/ready-for-review events.

- Job `review` runs only when `CLAUDE_REVIEW_ENABLED=true`, for non-draft PRs
  opened by `Reddimus` from the same repository. It needs available service quota.
- It may post concrete inline findings; it does not build or test the product.
- Its error-reporting step surfaces suppressed review failures.

[.github/workflows/review-fallback.yml](../../.github/workflows/review-fallback.yml)
handles Greptile's PR comments, manual dispatch, and changes to its own script.

- Job `fallback` runs when the Greptile App reports exhausted review credits on
  an open, non-draft PR that targets the default branch. It labels the PR
  `review:greptile-quota-fallback` and requests a CodeRabbit review of the
  observed head. Dispatch it with a PR number to retry after a rate limit.
- Job `tests` runs `.github/scripts/review-fallback.test.cjs` when the script
  or workflow changes.

[.github/workflows/labeler.yml](../../.github/workflows/labeler.yml) handles
`pull_request` opened/synchronize/reopened events.

- Job `label` adds path-based labels using `.github/labeler.yml`.
- It runs only for branches in this repository and skips Dependabot, whose
  token is read-only; Dependabot labels its own PRs.
- It reads changed paths without checking out PR code and does not remove labels.
- This is repository automation, not test evidence.

[.github/workflows/stale.yml](../../.github/workflows/stale.yml) runs daily at
06:30 and on manual dispatch.

- Job `stale` marks issues after 90 inactive days and PRs after 60 days.
- It closes them after another 14 days, subject to exemption labels.
- It is tracker maintenance, not a product validation gate.

## Interpreting CI evidence

Check the job and step, not only the workflow badge.
A green matrix can include an explicitly skipped native prerequisite or an
optional early-warning check. Read the output for the behavior you intend to claim.

Keep the failing input or artifact directory when reporting a failure.
Include the exact revision and runner, and say whether the result came from
portable fixtures, software GPU rendering, native hardware, or a package.
A passing old commit is not evidence for a changed candidate.
