# kettle — task runner for common dev workflows.
#
# Install `just` from https://just.systems (Rust ecosystem standard):
#
#   cargo install just         # or `brew install just`, `apt install just`,
#                              # `winget install Casey.Just` on Windows
#
# Run `just` (no args) to see the recipe list; `just <recipe>` to run.
# `just gauntlet` mirrors the CI matrix job's *core Rust gate*
# (fmt/clippy/build/test/doc) on every OS — the fast loop to run before
# every commit. It deliberately does NOT cover the packaging/installer/
# update-manifest/GPU-render checks `.github/workflows/ci.yml` also runs
# (those need a release build, platform-specific tooling, or a GPU
# adapter that isn't always available locally). `just gauntlet-full`
# adds every one of those CI-only checks so a green `gauntlet-full` is
# the closest local match to "every ci.yml step passed" — run it before
# a release cut or before touching packaging/*, scripts/install*,
# scripts/*manifest*.{py,ps1}, or the renderer, not just before a
# routine commit.
#
# The supported development hosts are Linux and macOS. Platform-neutral Cargo
# recipes still parse on Windows so the hosted compile/test leg can use them,
# but Windows-only installer, performance, and live-UI recipes were retired
# with the Windows distribution in 4.0.0. Two patterns remain:
#
#   - `export RUSTDOCFLAGS := "-D warnings"` below makes the env
#     var visible to all recipes without a shell-prefix (`FOO=bar
#     cmd` is bash-only; just's `export` is shell-agnostic).
#   - `[unix]`, `[linux]`, and `[macos]` recipe attributes gate native checks.

# Use Windows PowerShell (preinstalled on every Windows 10+
# machine) as the recipe shell on Windows. Just's default is `sh` which
# requires Git Bash on PATH — not a thing on a fresh Win11 install.
# `-NoLogo -Command` suppresses the PS startup banner and accepts a
# script body. Recipes available on Windows run cargo, python, just, or
# @echo, all of which work in PowerShell 5.1+.
#
# Native-command exit codes: just halts the recipe if any single line
# returns non-zero (just's default --shell-arg flag is `-c` which
# preserves native exit codes), so we don't need `$ErrorActionPreference
# = 'Stop'` injection inside every recipe.
set windows-shell := ["powershell.exe", "-NoLogo", "-Command"]

# Surface rustdoc-lint denials to every recipe (doc, gauntlet) without a
# bash-only `FOO=bar cmd` prefix. Just exports this at recipe entry as a
# real env var, which works under bash, zsh, PowerShell, and cmd.
export RUSTDOCFLAGS := "-D warnings"

# OS-appropriate temp dir for default screenshot output.
# Just has no `tempdir()` builtin (cache/data/config-directory yes;
# temp deliberately omitted since temp semantics vary across OSes).
# The `if os_family()` ternary picks `%TEMP%` on Windows (always
# set) and `/tmp` on Linux/macOS (always present), so the
# `screenshot` / `menu` recipes can default to a writable location
# everywhere.
TMPDIR := if os_family() == "windows" { env_var("TEMP") } else { "/tmp" }

scope_python := if os_family() == "windows" { "python" } else { "python3" }

# Default recipe: show the list when `just` is invoked with no args.
default:
    @just --list

# === Daily dev loop ================================================

# Format every crate's source in place (matches `cargo fmt` defaults
# enforced by .editorconfig + the CI fmt --check step).
fmt:
    cargo fmt --all

# `clippy -D warnings` across the whole workspace, all targets
# (lib + bins + tests + benches + examples). Same flag set the CI
# `ci.yml` `cargo clippy` step uses.
clippy:
    cargo clippy --workspace --all-targets -- -D warnings

# Build `kettle-core` on its own with DEFAULT features.
#
# A workspace build cannot see this: kettle-ui and the bin crate both enable
# `asciicast`, so any accidental dependence on an optional dependency compiles
# there and fails only for someone building the crate alone. Feature
# unification makes `--workspace` structurally unable to catch it, so the
# check has to name the crate.
core-default-features-check:
    cargo clippy -p kettle-core --all-targets -- -D warnings

# `cargo test --workspace` — runs the complete workspace unit and integration
# suite. Use the command's summary for the current count.
test:
    cargo test --workspace

# The media protocol against its feature-gated stub worker, and the media
# worker with its feature-gated panic fault, which the workspace test and
# clippy commands do not build. ci.yml runs the same commands.
media-protocol-test:
    cargo clippy --locked -p kettle-media --all-targets --features test-worker -- -D warnings
    cargo test --locked -p kettle-media --features test-worker
    cargo clippy --locked -p kettle-media-worker --all-targets --features test-faults -- -D warnings
    cargo test --locked -p kettle-media-worker --features test-faults

# The fuzz targets (fuzz/, a workspace of its own) format, compile and lint
# on stable with the entry points' feature on, so a change to what they call
# shows here rather than in the nightly fuzz run. Running them needs a
# nightly and cargo-fuzz (docs/TESTING.md, Fuzzing). The media renderer the
# targets call is Unix-only.
[unix]
fuzz-check:
    cargo fmt --manifest-path fuzz/Cargo.toml --check
    cargo clippy --locked --manifest-path fuzz/Cargo.toml --bins --target-dir target/fuzz-check -- -D warnings

[windows]
fuzz-check:
    @echo "fuzz-check: the fuzz targets are Unix-only"

# `cargo doc` with `-D warnings` — rustdoc has its own warning class
# (broken intra-doc-links, missing docs on public items) that
# `clippy -D warnings` doesn't catch. CI runs this on Linux only
# (rustdoc is platform-agnostic); same here. RUSTDOCFLAGS exported
# at the top.
doc:
    cargo doc --workspace --no-deps

# === Supply chain ==================================================

# `cargo deny check` — supply-chain gate covering duplicate-version bans,
# allowed licenses, and crates.io-only sources in both the product and direct
# vendor-test lock graphs. CI runs this on every Cargo.lock change via
# `.github/workflows/deny.yml`. Local runs mirror CI exactly so a green
# `just deny` means the workflow will not catch a new policy issue.
# Requires `cargo install cargo-deny` (one-time).
deny:
    cargo deny check licenses sources bans
    cargo deny --manifest-path vendor/Cargo.toml check licenses sources bans

# RustSec advisory coverage for all three committed lock graphs. The product
# graph retains narrowly guarded upstream exceptions; the vendor and fuzz
# graphs have no product exceptions. Missing cargo-audit is a hard command
# failure.
audit: lru-scope dbus-scope
    cargo audit --deny warnings --db target/advisory-db --url https://github.com/RustSec/advisory-db.git --ignore RUSTSEC-2026-0253 --ignore RUSTSEC-2026-0370 --ignore RUSTSEC-2026-0371 --ignore RUSTSEC-2026-0372
    cargo audit --deny warnings --db target/advisory-db --url https://github.com/RustSec/advisory-db.git --file vendor/Cargo.lock
    cargo audit --deny warnings --db target/advisory-db --url https://github.com/RustSec/advisory-db.git --file fuzz/Cargo.lock

# `cargo shear` — finds declared dependencies (normal, dev and build) that no
# code uses, and Rust files no module includes. CI runs it in
# `.github/workflows/shear.yml`. Known false positives are listed under each
# crate's `[package.metadata.cargo-shear]`. Requires `cargo install cargo-shear`.
shear:
    cargo shear --locked --deny-warnings

# Workflow analysis: template injection, persisted credentials, cache
# poisoning, excessive permissions. Offline, so it never queries GitHub.
# Configured by `.github/zizmor.yml`. Requires zizmor.
zizmor:
    zizmor --offline .github/workflows

# Local Markdown links, images and heading fragments, without network access.
# The tracked-file audit checks inline link targets but not their fragments.
# Requires lychee.
links:
    lychee --offline --no-progress --include-fragments --exclude-path vendor --exclude-path target '**/*.md'

# ShellCheck for standalone shell scripts and the pre-commit hook; actionlint
# already covers workflow run blocks. zsh and fish files are out of its scope.
shell-lint:
    git ls-files -z '*.sh' '*.bash' ':!vendor' | xargs -0 shellcheck --severity=warning .githooks/pre-commit

# Python correctness subset from `ruff.toml`. Formatting is not enforced.
# Requires ruff.
python-lint:
    ruff check scripts

# Spelling in code and docs, with the reasoned allowlist in `_typos.toml`.
# Requires typos.
typos:
    typos

# The repository-wide static checks `.github/workflows/static-checks.yml` runs.
static-checks: zizmor links shell-lint python-lint typos

# Line coverage for the crates whose limits and refusal paths matter most, as
# HTML (target/coverage/html) and LCOV (target/coverage/lcov.info). Advisory:
# GPU and decoder tests that skip without their host count as uncovered, so
# read it for uncovered branches, not for a percentage. Requires
# cargo-llvm-cov and the llvm-tools-preview component.
coverage:
    cargo llvm-cov clean --workspace
    cargo llvm-cov --locked --no-report -p kettle-vt -p kettle-core -p kettle-media -p kettle-state -p kettle-config -p kettle-update -p kettle-ctl -p kettle-remote
    cargo llvm-cov report --html --output-dir target/coverage
    cargo llvm-cov report --lcov --output-path target/coverage/lcov.info

# Mutation testing for the parser, protocol, config, update and state crates.
# SHARD picks one slice (k/n) so a scheduled job covers the set in turns;
# results land in target/mutants. A surviving mutant marks behavior no test
# pins: a lead to check, not a failure. Requires cargo-mutants.
mutants SHARD="0/1":
    mkdir -p target/mutants
    cargo mutants --no-shuffle --shard {{SHARD}} --timeout-multiplier 3 --output target/mutants -p kettle-vt -p kettle-media -p kettle-config -p kettle-update -p kettle-state

# AddressSanitizer over Unix FFI lifecycle tests: the control transport,
# private state files, and PTY watcher teardown. Uses the fuzz workflow's
# pinned nightly and rebuilds the standard library instrumented. Linux x86_64
# only; needs the nightly's rust-src component.
[linux]
sanitizer-test:
    RUSTFLAGS="-Zsanitizer=address" cargo +nightly-2026-09-24 test -Zbuild-std --target x86_64-unknown-linux-gnu --locked --target-dir target/asan -p kettle-ctl -p kettle-state --lib
    RUSTFLAGS="-Zsanitizer=address" cargo +nightly-2026-09-24 test -Zbuild-std --target x86_64-unknown-linux-gnu --locked --target-dir target/asan -p kettle-core --lib unix_pty_watcher

# Run every retained unit target, doctest, and warnings-denied clippy target
# owned by the patched parser crates. These crates are deliberately outside the
# product workspace, so `cargo test --workspace` cannot cover them. The
# committed vendor validation lock keeps this direct test graph reproducible.
vendor-parser-check:
    cargo test --locked --manifest-path vendor/Cargo.toml --target-dir target/vendor-check -p vte --features ansi
    cargo clippy --locked --manifest-path vendor/Cargo.toml --target-dir target/vendor-check -p vte --all-targets --features ansi -- -D warnings
    cargo test --locked --manifest-path vendor/Cargo.toml --target-dir target/vendor-check -p alacritty_terminal
    cargo clippy --locked --manifest-path vendor/Cargo.toml --target-dir target/vendor-check -p alacritty_terminal --all-targets -- -D warnings

# Exercise the patched portable-pty package on the current native platform.
# Run this on both Unix and Windows: only Windows compiles and executes the
# PIPE_NOWAIT/ConPTY regression, while Linux covers the retained Unix package
# surface. `serde_support` also pins backward compatibility for the added
# containment field. CI runs both native legs.
vendor-pty-check:
    cargo test --locked --manifest-path vendor/Cargo.toml --target-dir target/vendor-check -p portable-pty --features serde_support
    cargo clippy --locked --manifest-path vendor/Cargo.toml --target-dir target/vendor-check -p portable-pty --all-targets --features serde_support -- -D warnings

# The clipboard backport has display-free Linux tests; other hosts check format.
vendor-clipboard-check:
    python3 scripts/check-arboard-uri-list.py

# Complete direct validation for all patched crates on the current OS.
vendor-check: vendor-parser-check vendor-pty-check vendor-clipboard-check

# Audit every Git-tracked path: index/worktree object identity, path/case
# uniqueness, UTF-8/LF hygiene, manifests, Markdown links, and binary font/image
# bounds. The focused self-test pins that a missing Markdown target is fatal.
# The JSON ledger is written under ignored target/diagnostics.

# Verify the generated platform icon set against the canonical geometry model.
# The check compares the Linux SVG, the native AppIcon.icon document and its
# SVG artwork, 17 decoded PNGs, all 7 ICO resolutions, and required PNG
# mode/bit depth; it ignores only
# encoder-dependent compression and chunk ordering. Skips without Pillow so a
# contributor is not blocked; CI and `gauntlet-full` pass
# --require-tooling so the gate cannot quietly stop running.
[unix]
icons-check:
    python3 scripts/test-gen-icons.py
    python3 scripts/gen-icons.py --check

[unix]
icons-check-required:
    python3 scripts/test-gen-icons.py
    python3 scripts/gen-icons.py --check --require-tooling

[unix]
tracked-audit:
    python3 scripts/test-audit-tracked-files.py
    python3 scripts/audit-tracked-files.py --output target/diagnostics/tracked-files-audit.json

# Fuzzing: the run planner's tests, the target table against fuzz/Cargo.toml,
# and no shipped binary built with a crate's `fuzzing` entry points.
[unix]
fuzz-guard:
    python3 scripts/test-fuzz-plan.py
    scripts/check-no-fuzzing-feature.sh

# Compile every ```mermaid block in tracked Markdown. A diagram that does not
# parse renders as a red error panel on GitHub, which reads as a broken
# document rather than a broken snippet — one shipped that way unnoticed.
# Skips without a Node toolchain or a Chrome unless KETTLE_MERMAID_REQUIRED=1,
# which CI sets so the gate cannot quietly stop running.
[unix]
mermaid-check:
    python3 scripts/check-mermaid.py

# Run the macOS bundle updater against a real, notarized release archive.
# Unit tests cover staging, refusal, and swap with a stub verifier, because
# nothing in CI can notarize a synthesized bundle. This is the complement: it
# proves a published archive still satisfies codesign and spctl after plain zip
# extraction, which is the assumption the whole design rests on. Downloads the
# archive once into target/diagnostics/ and caches it. macOS only.
[unix]
macos-update-smoke TAG="":
    ./scripts/check-macos-update-smoke.sh {{TAG}}

# Guard the accepted RUSTSEC-2026-0253 warning while #207 is open. The
# affected `LruCache::pop()` method is not used by glyphon 0.12.0, but any
# dependency-path or reviewed-version change fails until reachability is
# reassessed. Resolution also fails with cleanup instructions, so an obsolete
# advisory ignore cannot linger silently.
lru-scope:
    {{scope_python}} scripts/test-lru-scope.py
    {{scope_python}} scripts/check-lru-scope.py

dbus-scope:
    {{scope_python}} scripts/test-dbus-scope.py
    {{scope_python}} scripts/check-dbus-scope.py

# === Packaging & release metadata ==================================
# Local entry points for CI's packaging and release-metadata checks.
# `just gauntlet` skips them; `gauntlet-full` below runs them.

# Validate the Homebrew/AUR package templates and their renderer
# (scripts/render-package-templates.py). At an exact clean release tag,
# default `--auto` mode also checks the published assets; feature
# branches validate source rendering without comparing against an older
# tag that happens to share the current Cargo version. Mirrors CI's
# Linux-only "Package template lockstep" step; the script is portable
# Bash 3.2 + Python 3 and also runs unmodified on macOS.
[unix]
package-templates:
    ./scripts/check-package-templates.sh

# Hermetic unit tests for scripts/make-update-manifest.py (the signed
# update-manifest generator). Mirrors CI's Linux-only "Signed update
# manifest generator" step.
[unix]
update-manifest-test:
    python3 scripts/test-update-manifest.py

# Validate the exact GitHub draft-release shape and local size/SHA-256 binding
# used by the token-only publisher job.
[unix]
release-assets-test:
    python3 scripts/test-verify-release-assets.py

# Execute release.sh against a disposable Git repository. The fixture pins the
# exact live-document anchors and proves historical tag/download references are
# immutable across a version bump.
[unix]
release-script-test:
    python3 scripts/test-release.py

# Hermetic package manifest, archive packing and macOS ZIP compaction tests.
# Mirrors CI's native "Inner package manifest generator and verifier" step.
[unix]
package-manifest-test:
    python3 scripts/test-package-manifest.py
    python3 scripts/test-install-media.py

# Hermetic Linux/POSIX tests for install-online.sh. A private fake curl serves
# authenticated fixtures so the safe archive path, modern no-downgrade policy,
# sidecar parser, and malicious tar rejection run without network access.
[unix]
online-installer-test:
    python3 scripts/test-install-online.py

# Compile the maintained Icon Composer package through the same Xcode asset
# pipeline the release uses. Require Assets.car, a loose AppIcon.icns fallback,
# and both plist keys: without any one of them Finder, a closed Dock item, or
# the running application can silently fall back to different artwork. Xcode's
# actool ships with macOS only; other OS recipes classify this as inapplicable.
# Output lands under
# `{{TMPDIR}}` like the `screenshot`/`menu` recipes.
[macos]
icns-smoke:
    #!/usr/bin/env bash
    set -euo pipefail
    command -v xcrun >/dev/null 2>&1 \
      || { echo "error: icns-smoke requires Xcode's actool on macOS" >&2; exit 1; }
    out=$(mktemp -d "{{TMPDIR}}/kettle-app-icon.XXXXXX")
    scripts/compile-macos-app-icon.sh "$out"

[linux]
icns-smoke:
    @echo "icns-smoke requires macOS Xcode actool and is not a Linux gate."

# === Builds ========================================================

# Dev build (fast incremental) — what `cargo build` would do anyway,
# scoped to the workspace.
build:
    cargo build --workspace --all-targets

# Release build of just the binary crate — what gets shipped in the
# release tarballs. Use this to test the same artifact CI would build.
release:
    cargo build --locked --release -p kettle

# Separate profile and invocation preserve worker unwinding and image features.
[unix]
media-worker:
    cargo build --locked --profile media-worker -p kettle-media-worker

# === Verification gauntlet =========================================

# Execute the shipped snippets rather than merely checking that their source
# text is non-empty. macOS supplies the stock zsh configuration and Bash 3.2
# needed for those regressions; Windows runs each installed PowerShell host.
[unix]
shell-integration-check:
    python3 scripts/check-shell-integration.py
    python3 scripts/test-shell-integration-paths.py

[windows]
shell-integration-check:
    python scripts/check-shell-integration.py

# Exercise the macOS QEMU launcher with a fake executable so CI can verify its
# network boundary without booting or reading the private guest disk.
[unix]
vm-launcher-test:
    python3 scripts/test-vm-launcher.py

[windows]
vm-launcher-test:
    python scripts/test-vm-launcher.py

# GUI-free checks for macos-standing.py's vtebench parsing, statistics, claim
# rule, preflight parsers, and summary tables.
[unix]
macos-standing-self-test:
    python3 scripts/perf/macos-standing-self-test.py

# GUI-free checks for macos-avsync.py's capture analysis (pairing, the
# latency band, recovery, refusals) and avsync-probe's pure helpers.
[macos]
macos-avsync-self-test:
    python3 scripts/perf/macos-avsync.py --self-test
    tmp=$(mktemp -d) && swiftc -O -swift-version 5 -o "$tmp/avsync-probe" scripts/perf/macos-avsync/avsync-probe.swift && "$tmp/avsync-probe" --self-test; status=$?; rm -rf "$tmp"; exit $status

# GUI-free checks for the live-probe timing rules and menu-screenshot's
# window ownership, with fake tools standing in for the desktop.
[unix]
script-fixture-self-test:
    python3 scripts/test-pre-commit.py
    python3 scripts/test-just-recipes.py
    python3 scripts/perf/kettle-live-probes-self-test.py
    python3 scripts/test-pageup-stress.py
    python3 scripts/test-menu-screenshot.py
    python3 scripts/check-stress-live.py --self-test
    python3 scripts/test-script-regressions.py
    python3 scripts/test-qualify-live-ui.py
    python3 scripts/test-linux-checks.py
    python3 scripts/test-newest-release.py

# Live stress: binary floods, resize storms, hundreds of tabs, huge pastes
# and titles, config churn, hostile media and parallel control clients
# against a debug build. Each scenario must leave Kettle alive and answering;
# see the script. Needs a desktop session; S6 borrows and restores the
# clipboard.
[unix]
stress-live *scenarios:
    cargo build --locked -p kettle -p kettle-media-worker
    python3 scripts/check-stress-live.py --kettle target/debug/kettle --out-dir target/diagnostics/stress-live {{scenarios}}

# Pin the eligibility rule in macos-compare.sh's embedded scorer: Kettle-only
# measurements cannot count as competitive evidence. The fixture is GUI-free
# and portable even though the comparator it guards is macOS-specific.
[unix]
macos-compare-score-self-test:
    python3 scripts/perf/macos-compare-score-self-test.py

# The CI matrix job's core Rust gate (fmt/clippy/build/test/doc) plus
# the live-UI-helper, native shell-integration, and VM-launcher fixtures.
# This is the fast pre-commit loop; run it before every commit. It does NOT
# cover the packaging/installer/update-manifest/GPU-render checks ci.yml
# also runs; see `gauntlet-full` below for those.
gauntlet: grapheme-tables-check bidi-tables-check conformance-adapter-self-test live-ui-helper-selftest ui-states-self-test native-titlebar-self-test wayland-first-frame-self-test quick-terminal-portal-self-test shell-integration-check vm-launcher-test fuzz-check
    cargo fmt --all --check
    cargo clippy --locked --workspace --all-targets -- -D warnings
    # Feature unification hides a crate that leans on an optional dependency,
    # so the workspace lint above structurally cannot catch it.
    cargo clippy --locked -p kettle-core --all-targets -- -D warnings
    cargo build --locked --workspace --all-targets
    cargo test --locked --workspace --no-fail-fast
    just media-protocol-test
    cargo doc --locked --workspace --no-deps
    @echo ""
    @echo "GAUNTLET PASSED — core Rust gate green. Run 'just gauntlet-full' for required current-OS native gates."

# Strict gate: gauntlet + direct patched-crate validation + supply-chain
# hygiene (the cargo-deny, cargo-audit, and cargo-shear checks CI runs as
# separate workflows, and the RUSTSEC scope guards), the repository-wide
# static checks, plus the documentation gates. `mermaid-check` fails open
# without Node or Chrome, so it is safe in a tier people run locally; CI sets
# KETTLE_MERMAID_REQUIRED=1 so it cannot quietly stop running there. Run
# `just gauntlet-strict` before a release cut so all CI gates pass locally
# first. Requires cargo-audit, cargo-deny, cargo-shear, zizmor, lychee,
# shellcheck, ruff, and typos (one-time). CI supplements the current-OS
# vendor check with Linux + Windows native vendor legs.
[unix]
gauntlet-strict: gauntlet vendor-check deny audit lru-scope shear static-checks tracked-audit fuzz-guard mermaid-check release-script-test
    @echo ""
    @echo "STRICT GAUNTLET PASSED — core, patched crates, RustSec product/vendor audits, release preparation, the lru scope, deny (with the ttf-parser ban), shear, static checks, tracked-file audit, fuzzing guards, and mermaid rendering are green."

# The FULL CI-equivalent gate: gauntlet-strict plus every packaging,
# installer, update-manifest, and GPU-render check ci.yml runs that
# `gauntlet`/`gauntlet-strict` don't touch. `full-native-gates` runs the set
# reachable on the current OS and prints what it cannot run here. Every
# listed dependency performs a real check, and missing required tooling
# fails. Needs a release build (several dependencies exercise
# target/release/kettle); `release` runs once and is shared across every
# recipe that needs it. Run this before a release cut, or before any change
# to packaging/*, scripts/install*, scripts/*manifest*.{py,ps1}, or the
# renderer; `gauntlet`/`gauntlet-strict` alone won't catch a regression
# there.
[unix]
gauntlet-full: gauntlet-strict full-native-gates
    @echo ""
    @echo "CURRENT-OS FULL GAUNTLET PASSED — every required native gate listed above is green."
    @echo "This is not a PASS for native legs on other operating systems."

[linux]
full-native-gates: icons-check-required package-templates update-manifest-test release-assets-test package-manifest-test online-installer-test linux-installer-smoke headless-gpu-smoke gpu-render-smoke cli-smoke confirmation-smoke touchpad-scroll-smoke split-exit-resize-smoke text-presentation-smoke line-edit-chords-smoke window-app-id-smoke
    @echo "NOT APPLICABLE on Linux: macOS actool and native appearance gates."

[macos]
full-native-gates: icons-check-required package-templates update-manifest-test release-assets-test package-manifest-test online-installer-test icns-smoke gpu-render-smoke cli-smoke touchpad-scroll-smoke split-exit-resize-smoke text-presentation-smoke line-edit-chords-smoke modal-shortcuts-smoke native-titlebar-smoke dock-menu-smoke macos-compare-score-self-test macos-standing-self-test macos-avsync-self-test agent-cli-smoke
    @echo "NOT APPLICABLE on macOS: Linux installer and Xvfb gates."

# === End-to-end smoke ==============================================

# Headless parser/command-generation guards for the cross-platform live UI
# harness. In particular, this rejects authenticated-agent false positives when
# a shell command fails but an old native exit code and echoed prompt remain.
[unix]
live-ui-helper-selftest:
    python3 scripts/check-live-ui-smoke.py self-test

[windows]
live-ui-helper-selftest:
    python scripts/check-live-ui-smoke.py self-test

# Render the canonical "kettle in a terminal" screenshot — exercises
# configured renderer through PNG encoding (CPU by default on Linux,
# wgpu on macOS and Windows).
# Default OUT lands in the OS temp dir (`TMPDIR`, set at the top of this
# Justfile to `/tmp` on Linux/macOS and `$env:TEMP` on Windows). Pass
# `OUT=path` to override. `cargo run` handles the `.exe` suffix on Windows.
screenshot OUT=(TMPDIR / "kettle.png"):
    cargo run --release -p kettle -- --screenshot {{if os_family() == "windows" { "'" + replace(OUT, "'", "''") + "'" } else { quote(OUT) }}}
    @echo {{if os_family() == "windows" { "'wrote " + replace(OUT, "'", "''") + "'" } else { quote("wrote " + OUT) }}}

# Headless output/baseline safety and injected UI geometry fixtures; no build or GUI.
ui-states-self-test:
    {{scope_python}} scripts/test-capture-ui-states.py
    {{scope_python}} scripts/test-ui-wayland-environment.py

# Capture Kettle's UI states (default, palette, settings, search, tabs, splits,
# theme picker) as PNGs through `kettle ctl`, each from a fresh isolated Kettle
# (private HOME/XDG directories, `record = false`); never a desktop input path.
# Pass `--languages en,es --themes dark,light --sizes default,narrow` for the
# full matrix and `--compare DIR` to check against baselines. Needs a release
# build and a desktop session. Output: target/ui-states.
[unix]
ui-states *ARGS: release
    python3 scripts/capture-ui-states.py --kettle target/release/kettle {{ARGS}}

# Render the synthetic right-click context menu — useful for visually
# verifying menu rendering changes. Pixel-level CI smoke
# (tests/menu_visual.rs) covers the regression class; this gives you
# a PNG to eyeball when tweaking colors / padding / etc.
menu OUT=(TMPDIR / "kettle-menu.png"):
    cargo run --release -p kettle -- --screenshot-menu {{if os_family() == "windows" { "'" + replace(OUT, "'", "''") + "'" } else { quote(OUT) }}}
    @echo {{if os_family() == "windows" { "'wrote " + replace(OUT, "'", "''") + "'" } else { quote("wrote " + OUT) }}}

# Run a real windowed kettle under Xvfb for a few seconds and assert it
# neither panics nor exits with an unexpected code. `xvfb-run` is
# Linux/X11-only (no macOS/Windows equivalent), so this self-skips with
# a clear message elsewhere rather than failing on missing tooling.
# Mirrors CI's Linux-only "Headless GPU smoke" step. Needs a release
# binary.
[linux]
headless-gpu-smoke: release
    #!/usr/bin/env bash
    set -euo pipefail
    if ! command -v xvfb-run >/dev/null 2>&1; then
      echo "error: headless-gpu-smoke requires xvfb-run on Linux" >&2
      exit 1
    fi
    export LIBGL_ALWAYS_SOFTWARE=1
    fixture=$(mktemp -d "{{TMPDIR}}/kettle-headless-smoke.XXXXXX")
    # Kettle seals its shell-integration files read-only under HOME.
    trap 'chmod -R u+w "$fixture" 2>/dev/null; rm -rf "$fixture"' EXIT
    mkdir -m 700 "$fixture/home" "$fixture/config-home"
    printf '%s\n' 'renderer = gpu' 'record = false' 'restore-session = false' > "$fixture/kettle.cfg"
    rc=0
    env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET HOME="$fixture/home" \
      XDG_CONFIG_HOME="$fixture/config-home" RUST_LOG=info xvfb-run -a timeout 10 \
      ./target/release/kettle --config "$fixture/kettle.cfg" -e /bin/sh > "$fixture/kettle.log" 2>&1 || rc=$?
    if { [ "$rc" -ne 124 ] && [ "$rc" -ne 0 ]; } ||
      grep -qiE 'panic|thread .* panicked' "$fixture/kettle.log" ||
      ! grep -qE 'renderer: GPU$' "$fixture/kettle.log"; then
      cat "$fixture/kettle.log"
      exit 1
    fi
    echo "headless GPU run OK (exit $rc)"

[macos]
headless-gpu-smoke:
    @echo "headless-gpu-smoke requires Linux/Xvfb and is not a macOS gate."

# Bundle of ci.yml's Linux/macOS-only offscreen render smokes:
# `--gpu-info` (adapter resolution + key:value output shape),
# `--screenshot-menu` (the blank-menu regression class),
# and `--screenshot` (the full text+quad+image render + PNG encode
# path). Needs a release binary; LIBGL_ALWAYS_SOFTWARE is a harmless
# no-op outside Linux's software-Vulkan path. Mirrors CI's
# "--gpu-info diagnostic smoke", "--screenshot-menu visual regression",
# and "--screenshot end-to-end" steps (all `runner.os != 'Windows'`).
[unix]
gpu-render-smoke: release
    #!/usr/bin/env bash
    set -euo pipefail
    export LIBGL_ALWAYS_SOFTWARE=1
    # A private directory, for the reason headless-gpu-smoke gives.
    out_dir=$(mktemp -d "{{TMPDIR}}/kettle-gpu-render-smoke.XXXXXX")
    ./target/release/kettle --gpu-info | tee "$out_dir/gpu-info.txt"
    grep -qE '^Renderer preference: (auto|cpu|gpu)$' "$out_dir/gpu-info.txt"
    grep -qE '^Software adapter fallback: (yes|no)$' "$out_dir/gpu-info.txt"
    grep -qE '^Backend:[[:space:]]+' "$out_dir/gpu-info.txt"
    grep -qE '^Adapter:[[:space:]]+' "$out_dir/gpu-info.txt"
    grep -qE '^Max texture:[[:space:]]+[0-9]+ px / side$' "$out_dir/gpu-info.txt"
    ./target/release/kettle --screenshot-menu "$out_dir/kettle-menu.png"
    head -c 4 "$out_dir/kettle-menu.png" | xxd | grep -q "8950 4e47"
    # Floor at 40 KB — well above the byte-identical blank-menu
    # regression, well below the typical 55+ KB the real render outputs.
    size=$(wc -c < "$out_dir/kettle-menu.png")
    test "$size" -gt 40000 \
      || { echo "kettle-menu.png is too small ($size bytes) — likely the blank-menu regression"; exit 1; }
    echo "screenshot-menu OK ($size bytes)"
    ./target/release/kettle --screenshot "$out_dir/kettle-ci.png"
    head -c 4 "$out_dir/kettle-ci.png" | xxd | grep -q "8950 4e47"
    size=$(wc -c < "$out_dir/kettle-ci.png")
    test "$size" -gt 10000 \
      || { echo "kettle-ci.png is too small ($size bytes)"; exit 1; }
    echo "screenshot OK ($size bytes)"
    echo "gpu-render-smoke PASSED (gpu-info + screenshot-menu + screenshot)"

# Faithful local mirror of ci.yml's "CLI smoke (all OSes)" step: drives
# every introspection flag (--version, --help, --check-config,
# --list-themes/--actions/--keybinds/--ssh-hosts, --print-default-config,
# --profile, --shell-integration, --print-completions, --config-path)
# and asserts both the happy-path output shape and the error-path exit
# codes. Rebuilds the debug binary so a prior checkout cannot make the smoke
# report success against stale code.
# Artifacts land in a private {{TMPDIR}}/kettle-cli-smoke.* directory instead
# of a CI runner's throwaway workspace. The CI script's `$RUNNER_OS` branch
# collapses to the non-Windows binary path — Git Bash on Windows
# resolves the extensionless name to `kettle.exe` on its own, so this
# also works if invoked under Git Bash, hence [unix] rather than a hard
# OS check.
[unix]
cli-smoke:
    #!/usr/bin/env bash
    set -euo pipefail
    # The shared helper always rebuilds from Cargo.lock and compares the full
    # 12-character Git/dirty identity before the legacy shell assertions below.
    python3 scripts/check-cli-smoke.py
    umask 077
    out_dir=$(mktemp -d "{{TMPDIR}}/kettle-cli-smoke.XXXXXX")
    # Every config assertion below describes an empty CI-style profile. Keep
    # it independent of the developer machine: a real ~/.config/kettle made
    # the "no config" hint disappear and failed this smoke on Ubuntu.
    export XDG_CONFIG_HOME="$out_dir/xdg-config"
    rm -rf "$XDG_CONFIG_HOME"
    KETTLE_CI_BIN="./target/debug/kettle"
    cargo build --locked -q -p kettle
    # --version exercises the build.rs git-SHA capture.
    "$KETTLE_CI_BIN" --version | tee "$out_dir/kettle-version.txt"
    grep -E '^kettle [0-9]+\.[0-9]+\.[0-9]+ \([0-9a-f]+(\+dirty)?\)' "$out_dir/kettle-version.txt"
    # --help: pin clap's usage prelude plus the load-bearing flags.
    "$KETTLE_CI_BIN" --help > "$out_dir/kettle-help.txt"
    grep -qE '^Usage: kettle' "$out_dir/kettle-help.txt"
    grep -q -- '--config' "$out_dir/kettle-help.txt"
    grep -q -- '--screenshot' "$out_dir/kettle-help.txt"
    grep -q -- '--gpu-info' "$out_dir/kettle-help.txt"
    grep -q -- '--shell-integration' "$out_dir/kettle-help.txt"
    grep -q -- '--print-completions' "$out_dir/kettle-help.txt"
    grep -q -- '--print-default-config' "$out_dir/kettle-help.txt"
    # --check-config falls back to defaults + "status: OK" with no config.
    "$KETTLE_CI_BIN" --check-config | grep -E '^kettle:  [0-9]'
    "$KETTLE_CI_BIN" --check-config \
      | grep -E '^hint: +kettle --print-default-config > '
    "$KETTLE_CI_BIN" --config-path
    # --list-themes should always be 500+ entries (bundled iTerm2-Color-Schemes).
    "$KETTLE_CI_BIN" --list-themes > "$out_dir/themes.txt"
    test "$(wc -l < "$out_dir/themes.txt")" -gt 400
    # --list-actions: every action name + aliases.
    "$KETTLE_CI_BIN" --list-actions > "$out_dir/actions.txt"
    test "$(wc -l < "$out_dir/actions.txt")" -gt 50
    # --list-keybinds: the default Terminator-compatible chord set.
    "$KETTLE_CI_BIN" --list-keybinds > "$out_dir/keybinds.txt"
    test "$(wc -l < "$out_dir/keybinds.txt")" -gt 40
    # --list-ssh-hosts with none configured emits an explicit fallback line.
    "$KETTLE_CI_BIN" --list-ssh-hosts \
      | grep -E '^\(no ssh-host entries configured\)$'
    # --print-default-config emits the embedded example config; round-trip
    # it through --check-config.
    "$KETTLE_CI_BIN" --print-default-config > "$out_dir/k.cfg"
    test "$(wc -l < "$out_dir/k.cfg")" -gt 50
    "$KETTLE_CI_BIN" --config "$out_dir/k.cfg" --check-config \
      | grep -E '^status: +OK'
    # --profile NAME must be honored by every introspection flag, not
    # silently ignored in favor of the default path. Write a profile with
    # a deliberately malformed value under a scratch XDG_CONFIG_HOME
    # (never the user's real config dir) and assert --check-config's
    # exit code goes non-zero.
    mkdir -p "$XDG_CONFIG_HOME/kettle/profiles"
    echo 'font-size = not_a_number' > "$XDG_CONFIG_HOME/kettle/profiles/cibad.config"
    out=$("$KETTLE_CI_BIN" --profile cibad --check-config 2>&1) && \
        { echo "--profile cibad --check-config exited 0 (should be non-zero on malformed font-size)"; \
          echo "$out"; \
          exit 1; }
    if echo "$out" | grep -q 'font-size'; then
        echo "--profile cibad --check-config surfaces malformed font-size"
    else
        echo "--profile cibad output missing 'font-size' diagnostic"
        echo "$out"
        exit 1
    fi
    # --shell-integration <shell>: every known shell emits a non-trivial
    # snippet containing the OSC 133 marker; an unknown shell errors.
    for sh in bash zsh fish powershell; do
      "$KETTLE_CI_BIN" --shell-integration "$sh" > "$out_dir/k.${sh}"
      grep -q "OSC 133" "$out_dir/k.${sh}"
      test "$(wc -l < "$out_dir/k.${sh}")" -gt 8
    done
    if "$KETTLE_CI_BIN" --shell-integration tcsh 2>/dev/null; then
      echo "expected --shell-integration tcsh to error"; exit 1
    fi
    # --print-completions <shell>: every known shell mentions `kettle`;
    # an unknown shell errors.
    for sh in bash zsh fish powershell; do
      "$KETTLE_CI_BIN" --print-completions "$sh" > "$out_dir/k.completions.${sh}"
      test "$(wc -c < "$out_dir/k.completions.${sh}")" -gt 200
      grep -q "kettle" "$out_dir/k.completions.${sh}"
    done
    if "$KETTLE_CI_BIN" --print-completions tcsh 2>/dev/null; then
      echo "expected --print-completions tcsh to error"; exit 1
    fi
    # A missing --config / --working-directory path must exit non-zero,
    # not silently fall back to defaults.
    typo="$out_dir/kettle-ci-definitely-no-such-path-$RANDOM"
    rm -rf "$typo"
    if "$KETTLE_CI_BIN" --config "$typo" --config-path 2>/dev/null; then
      echo "expected --config $typo to exit nonzero"; exit 1
    fi
    if "$KETTLE_CI_BIN" --working-directory "$typo" --config-path 2>/dev/null; then
      echo "expected --working-directory $typo to exit nonzero"; exit 1
    fi
    # Happy path: the bootstrap config round-trips through --config-path
    # (basename-only match, since path-separator style varies by OS).
    "$KETTLE_CI_BIN" --config "$out_dir/k.cfg" --config-path \
      | grep -qE 'k\.cfg$'
    rm -rf "$XDG_CONFIG_HOME"
    echo "cli-smoke PASSED"

# Reproduce the docs/PERFORMANCE.md local baseline. Runs each measurement
# five times through the Unix timing harness.
[unix]
bench:
    ./scripts/bench.sh

# Compare Kettle against installed Linux peer terminals using Hyperfine.
# Terminator and Ghostty are required, Alacritty is included when present.
# This is desktop-local by design (needs a graphical Linux session) and gates
# the Ubuntu "better than Terminator, close to Ghostty" requirement across
# startup, ASCII flood, and SGR/underline flood timings, plus advisory RSS
# output under target/perf-results/linux-local/.
[unix]
linux-perf:
    ./scripts/perf/linux-compare.sh

# Compare Kettle against installed macOS peer terminals using Hyperfine, native
# max-RSS accounting, quiet-window CPU samples, and a top-half rank gate. This
# is desktop-local by design and writes target/perf-results/macos-local/.
[macos]
macos-perf:
    ./scripts/perf/macos-compare.sh

# Measure Kettle's standing against installed macOS terminals with exact
# timing (no polling), Activity Monitor memory (phys_footprint), idle CPU and
# wakeups, and vtebench. Pass `--kettle-b PATH` to compare two Kettle builds.
# Each run writes a new directory under target/perf-results/macos-standing/.
[macos]
macos-standing *ARGS:
    python3 scripts/perf/macos-standing.py {{ARGS}}

# Measure a lane's A/V sync: each run launches a Kettle of its own, plays a
# flash/click fixture out loud, and judges every flash against its click
# (scripts/perf/README.md). Nothing else may play, the window must stay
# uncovered, and the terminal that runs it needs Screen Recording. Results go
# under target/perf-results/avsync/.
[macos]
macos-avsync *ARGS: release media-worker
    python3 scripts/perf/macos-avsync.py run --kettle ./target/release/kettle --worker ./target/media-worker/kettle-media-worker {{ARGS}}

# One publication session against the installed app, with the publication
# defaults, into a new target/perf-results/sessions/<date-time>-<LABEL>/.
# Merge sessions with `just macos-standing --combine DIR...`.
[macos]
macos-standing-session LABEL *ARGS:
    python3 scripts/perf/macos-standing.py --kettle /Applications/kettle.app/Contents/MacOS/kettle --no-build --label {{LABEL}} --out-dir target/perf-results/sessions/$(date +%F-%H%M%S)-{{LABEL}} {{ARGS}}

[linux]
macos-perf:
    @echo "macos-perf is a macOS desktop benchmark."

# Live smoke of media lanes under Xvfb: an image, an SVG, a Mermaid diagram
# and a video shown and rendered in lanes, the video played and stepped with
# native X input (a control client may do neither), the worker's sandbox
# flags, and a Spanish lane for review. Needs xvfb-run, ffmpeg and X11/XTest;
# results go under target/diagnostics/lane-media-smoke/.
[linux]
lane-media-smoke: release media-worker
    env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET xvfb-run -a -s "-screen 0 1600x1000x24" env LIBGL_ALWAYS_SOFTWARE=1 python3 scripts/check-lane-media-smoke.py --kettle ./target/release/kettle --worker ./target/media-worker/kettle-media-worker

# === Install / uninstall ===========================================

# Drop a build under ~/.local/ (scripts/install.sh — Linux
# only). Same path the `install-online.sh` curl|sh wrapper
# uses for online installs.
#
[linux]
install:
    ./scripts/install.sh

# Remove everything `just install` placed.
[linux]
uninstall:
    ./scripts/install.sh --uninstall

# Build the current release binary and reinstall it in one step, so the desktop
# launcher and PATH resolve to this build. `just install`
# alone installs whatever is already in target/release/ (which may be stale or
# absent); this recipe rebuilds first, closing the "built but forgot to reinstall"
# gap. Run after any change you want reflected in the installed app — and after
# every release cut — to keep the installed app synced to the repo.
#
# Build where install.sh reads, regardless of the caller's CARGO_TARGET_DIR.
[private]
[linux]
install-build:
    cargo build --locked --release -p kettle --target-dir target
    cargo build --locked --profile media-worker -p kettle-media-worker --target-dir target

[linux]
install-local: install-build
    ./scripts/install.sh --skip-build
    @echo "local install synced to the current release build"

# Linux install that auto-records each Super-key launch into a local asciicast
# directory (the desktop launcher gets KETTLE_RECORD_DIR wired in). Recording
# now ships in every build, so this is a normal release build — equivalently,
# set `record = on` + `record-dir` in the config file.
[linux]
install-recording RECORD_DIR=(env_var("HOME") / ".cache/kettle/records"): install-build
    ./scripts/install.sh --skip-build --record-dir={{quote(RECORD_DIR)}}
    @printf 'recording install synced to %s\n' {{quote(RECORD_DIR)}}

# Exercise scripts/install.sh's real install/uninstall paths (default
# per-user prefix, custom --prefix, the release-tarball layout,
# --record-dir validation, and — once the current tag is published —
# the curl|sh online installer) inside an isolated temp prefix that
# never touches the real ~/.local. Needs a release binary (copies and
# restores target/release/kettle around the run). Mirrors CI's
# Linux-only "Linux installer smoke" step.
[unix]
linux-installer-smoke: release media-worker
    ./scripts/check-linux-installers.sh

# === Misc ==========================================================

# Run kettle in a real window (Linux: needs X11 / Wayland; macOS: native).
# The media worker is built and placed beside the binary, so previews work
# on Linux; macOS refuses a worker without the release signature.
[unix]
run: release media-worker
    cp target/media-worker/kettle-media-worker target/release/kettle-media-worker
    target/release/kettle

[windows]
run:
    cargo run --release -p kettle

# Capture a screenshot of the right-click context menu via
# scrot + xdotool. Useful for visual regression of the context-menu
# UX overhaul. Output lands in `target/menu-shots/`. Pass
# `--name <slug>` to label the file; `--hold` to leave kettle running.
#
# Linux-only by design — uses xdotool / scrot which only
# exist on X11. Windows / macOS can use the offscreen `just menu`
# recipe instead (the tests/menu_visual.rs pixel-level CI smoke
# covers the same regression class without needing a real desktop).
[unix]
menu-shot *ARGS:
    ./scripts/menu-screenshot.sh {{ARGS}}

# Start a real kettle window with `text-renderer = grid`, capture live
# screenshots through `kettle ctl screenshot`, and assert cursor blink changes
# only a cursor-sized region. This needs a visible Linux X11/Wayland or unlocked
# macOS Aqua session and complements the CI offscreen renderer tests.
[unix]
live-render-smoke: release
    KETTLE_BIN=./target/release/kettle ./scripts/check-live-render-smoke.sh

# Drive a real grid-renderer window through shell, optional Codex/Claude CLI,
# tmux, and clean/configured Neovim marker + split states. Captures
# PNG/readback artifacts under target/diagnostics/agent-tui-*. Set
# KETTLE_AGENT_AUTH_SMOKE=1 to include real Codex/Claude marker prompts and a
# live Claude Code `/diff` panel probe at 93 and 160 columns.
# `--cargo-release` selects Cargo's reported executable, including custom target
# directories/triples, instead of assuming `target/release`.
[unix]
agent-tui-smoke:
    python3 scripts/check-live-ui-smoke.py --cargo-release --shell-mode native agent-tui

# Exercise Kettle's non-interactive PTY, JSON-event, and MCP agent surfaces,
# plus bounded probes for installed Codex, Claude, Neovim, and tmux clients.
# The Kettle-owned probes are mandatory; unavailable third-party tools are
# reported as explicit skips. macOS CI runs this recipe against the release
# binary. KETTLE_BIN may override the binary for diagnostics or fixtures.
[unix]
agent-cli-smoke: release
    KETTLE_BIN="${KETTLE_BIN:-./target/release/kettle}" ./scripts/check-agent-cli-smoke.sh

# Native light captions must remain separate from their traffic lights.
[macos]
native-titlebar-smoke: release
    launchctl asuser $(id -u) python3 scripts/check-native-titlebar.py --kettle ./target/release/kettle --out-dir target/diagnostics/native-titlebar-$(date +%Y%m%d-%H%M%S)

# Native checker semantics can be tested without a desktop.
native-titlebar-self-test:
    {{scope_python}} scripts/test-native-titlebar.py

# Pure fixture isolation and focus-oracle checks; starts no desktop services.
quick-terminal-portal-self-test:
    {{scope_python}} scripts/check-quick-terminal-portal.py --self-test

[unix]
wayland-first-frame-self-test:
    python3 scripts/check-wayland-first-frame.py self-test

[windows]
wayland-first-frame-self-test:
    python scripts/check-wayland-first-frame.py self-test

# Command chords must not act as ordinary hint, vi or menu letters.
[macos]
modal-shortcuts-smoke: release
    launchctl asuser $(id -u) python3 scripts/check-modal-shortcuts.py --kettle ./target/release/kettle --out-dir target/diagnostics/modal-shortcuts-$(date +%Y%m%d-%H%M%S)

# Drive broader live UI interactions: multiline text entry, scrollback wheel,
# selection drag, tab creation, context-menu split dispatch, and screenshots.
[unix]
interaction-smoke *ARGS:
    python3 scripts/check-live-ui-smoke.py --cargo-release interaction {{ARGS}}

# Reproduce the Unicode tables from the pinned, licensed offline inputs.
[unix]
grapheme-tables-check:
    python3 -X warn_default_encoding -W error::EncodingWarning scripts/test-grapheme-tables.py

[windows]
grapheme-tables-check:
    python -X warn_default_encoding -W error::EncodingWarning scripts/test-grapheme-tables.py

# Reproduce the bidi display tables (mirroring, Arabic joining and forms).
[unix]
bidi-tables-check:
    python3 -X warn_default_encoding -W error::EncodingWarning scripts/test-bidi-tables.py

[windows]
bidi-tables-check:
    python -X warn_default_encoding -W error::EncodingWarning scripts/test-bidi-tables.py

# Verify that conformance adapters retain assertions and geometry restrictions.
[unix]
conformance-adapter-self-test:
    python3 scripts/test-conformance.py

[windows]
conformance-adapter-self-test:
    python scripts/test-conformance.py

# Run esctest2 in a live 80x25 window and compare its failures with
# scripts/conformance-esctest-expected.txt. Local only: it fetches esctest2 at
# a pinned commit and needs a desktop (Linux: wrap it in `xvfb-run -a`).
[unix]
conformance-esctest: release
    python3 scripts/check-conformance.py esctest --kettle ./target/release/kettle

# Measure Unicode width handling with ucs-detect, pinned, in a live window.
[unix]
conformance-ucs *ARGS: release
    python3 scripts/check-conformance.py ucs --kettle ./target/release/kettle {{ARGS}}

# Both terminal conformance suites; docs/TESTING.md records the results.
[unix]
conformance: conformance-esctest conformance-ucs

# Confirm centered modal focus and input isolation using a private X11 display.
[linux]
confirmation-smoke: release
    env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET LIBGL_ALWAYS_SOFTWARE=1 xvfb-run -a python3 scripts/check-confirmation-smoke.py --kettle ./target/release/kettle --out target/diagnostics/confirmations-$(date +%Y%m%d-%H%M%S)

# Exercise a pointer-held selection at both vertical pane edges. macOS uses the
# native pointer; Linux and Windows use the same portable control path that
# drives the production selection handler.
[macos]
selection-autoscroll-smoke:
    python3 scripts/check-live-ui-smoke.py --cargo-release selection-autoscroll

[linux]
selection-autoscroll-smoke:
    python3 scripts/check-live-ui-smoke.py --cargo-release selection-autoscroll

# Replace the desktop clipboard with a generated bitmap, drive the real Paste
# action, and capture expanded, compact, and hover-expanded receipt frames.
# Artifacts land under target/diagnostics/image-paste-receipt-*.
[unix]
image-paste-receipt-smoke *ARGS:
    python3 scripts/check-live-ui-smoke.py --cargo-release image-paste-receipt {{ARGS}}

# Copy two generated local videos, drive the real Paste action, and capture the
# bounded native-poster receipt. Requires ffmpeg and a graphical session.
# Artifacts land under target/diagnostics/video-paste-receipt-*.
[unix]
video-paste-receipt-smoke *ARGS:
    python3 scripts/check-live-ui-smoke.py --cargo-release video-paste-receipt {{ARGS}}

# Focus only the cross-pane hover-wheel contract and require no surface-copy
# support. Useful on virtual GLES adapters that render normally but cannot copy
# a live swapchain image into the screenshot pipeline.
[unix]
hover-wheel-smoke:
    python3 scripts/check-live-ui-smoke.py --cargo-release hover-wheel

# Terminate one detached window's child through the PTY reap path and prove the
# sibling OS window and its pane remain live. Linux requires X11 + xdotool; the
# helper forces winit's X11 backend because Wayland has no portable independent
# top-level-window inventory.
[unix]
window-close-isolation-smoke:
    python3 scripts/check-live-ui-smoke.py --cargo-release window-close-isolation

# Keep new Linux windows under their original desktop identity after an update.
[linux]
window-app-id-smoke:
    xvfb-run -a python3 scripts/check-live-ui-smoke.py --cargo-release window-app-id

# Reproduce a Windows Precision Touchpad gesture: a stream of sub-detent wheel
# deltas (the units winit actually reports) instead of pre-quantized whole
# lines. Guards against each such event rounding to zero on its own, which
# leaves touchpad scrolling dead. Drives `wheel_delta`, the only synthetic
# path that runs the real accumulator; the integer `wheel_lines` form enters
# downstream of the conversion and cannot reproduce it. Artifacts under
# target/diagnostics/touchpad-scroll-*.
[unix]
touchpad-scroll-smoke: release
    python3 scripts/check-live-ui-smoke.py --cargo-release touchpad-scroll

# Reproduce and guard the multi-tab mouse-click visual state. Captures full
# window PNGs and tab geometry JSON under target/diagnostics/tabbar-click-*.
[unix]
tabbar-click-smoke: release
    KETTLE_BIN=./target/release/kettle ./scripts/check-tabbar-click-smoke.sh

# Terminator parity: drag a terminal to another position in its tab. Drives the
# press/move/release through the control plane and checks the gesture reaches
# the tree -- the pure drop-zone geometry is unit-tested in mux.rs, but only a
# live window shows that a titlebar press ever gets there.
#
# Drive the shared pane-drag gesture through ctl send_mouse and verify the layout.
[unix]
pane-drag-smoke: release
    KETTLE_BIN=./target/release/kettle ./scripts/check-pane-drag-smoke.sh

# Tear-off regression guards, two tiers. The ctl tier
# proves the mouseless move_tab_to_new_window tear + tab_moved broadcast; the
# live tier drives xdotool REAL pointer input through the full gesture
# (tear -> follow -> re-dock merge -> Esc cancel), because `maybe_tear_off`
# and re-dock only respond to native winit pointer events — synthetic
# `ctl send_mouse` cannot reach them by design. Live tier is X11-desktop-only
# (skips cleanly elsewhere); artifacts under target/diagnostics/tearoff-*.
[unix]
tearoff-smoke: release
    python3 scripts/check-live-ui-smoke.py --cargo-release tearoff
    KETTLE_BIN=./target/release/kettle ./scripts/check-tearoff-live-smoke.sh

# Reproduce cwd-derived title recovery for shell-truncated tab titles.
# Captures list_panes/list_tabs/ui_geometry under target/diagnostics/tab-title-*.
[unix]
tab-title-smoke:
    python3 scripts/check-live-ui-smoke.py --cargo-release tab-title

# Reproduce cwd-derived split titlebars at both pane edges and verify their
# focused/receiving/inactive PNG colors against ui_geometry-derived samples.
# Captures screenshots/list_panes/ui_geometry/analysis under split-titlebar-*.
[unix]
split-titlebar-smoke:
    python3 scripts/check-live-ui-smoke.py --cargo-release split-titlebar

# Print the bullet Claude Code heads its messages with and prove it is drawn
# from a monochrome face, not a colour-emoji one. Background and foreground are
# both greys, so any pixel in the glyph's own cell whose channels differ came
# from a colour face. Captures the PNG and the sampled cell under
# target/diagnostics/text-presentation-*.
[unix]
text-presentation-smoke:
    python3 scripts/check-live-ui-smoke.py --cargo-release text-presentation

# Update delivery, expiry, About, dismissal and restart persistence in a private cache.
[unix]
update-toast-smoke:
    python3 scripts/check-live-ui-smoke.py --cargo-release update-toast

# Compatibility alias.
[unix]
update-chip-smoke: update-toast-smoke

# Split a pane, close the split by letting its own shell exit, and prove the
# surviving pane's grid AND tty winsize come back to their pre-split values.
# The tree work is unit-tested in mux.rs and both reap sites are pinned by a
# source guard; what needs a live window is that a self-exiting PTY drives a
# real TIOCSWINSZ on the pane that inherits its space. Captures list_panes
# sizes, the stty readback, and a PNG under target/diagnostics/split-exit-resize-*.
[unix]
split-exit-resize-smoke:
    python3 scripts/check-live-ui-smoke.py --cargo-release split-exit-resize

# A window whose content is not changing writes nothing to the GPU, read from
# ui_geometry.render_uploads: five screenshots of an unchanged window, a
# focused window blinking for 2 s, and the same after 2 MiB of output add no
# buffer or texture writes and no text prepares (the blink adds frames only).
# Where instances go through mapped buffers (shared memory), a window printing
# a line every 100 ms adds mapped writes with flat buffer/texture writes
# and main/menu text prepares.
# Without window focus (Xvfb) only the screenshot phase runs. Artifacts under
# target/diagnostics/steady-uploads-*.
[unix]
steady-uploads-smoke:
    python3 scripts/check-live-ui-smoke.py --cargo-release steady-uploads

# macOS: once a focused window idles for a blink half-period, the window server
# blinks the cursor in a Core Animation layer and Kettle presents nothing. Reads
# ui_geometry.cursor_blink, which draws no frame: the hand-off over the cursor
# cell, footprint, wakeups and CPU while the layer blinks, the rest at the
# timeout, and the exits a reload and a key cause. `--pixels` also compares
# screencapture frames with the layer on and off; it needs Screen Recording for
# the terminal that runs it. Artifacts under target/diagnostics/cursor-blink-layer-*.
cursor-blink-layer-self-test:
    python3 scripts/check-cursor-blink-layer-smoke-self-test.py

[macos]
cursor-blink-layer-smoke *ARGS: cursor-blink-layer-self-test release
    python3 scripts/check-cursor-blink-layer-smoke.py --kettle ./target/release/kettle {{ARGS}}

# Hunt for the intermittent "split never loads" report. On demand only: it is a
# hunt, not a contract, so it is in no gate. The default fixture is a free
# shell-churn process; `just split-repro --claude` drives a real Claude Code
# pane. Exit 2 means it reproduced and printed a capture directory holding the
# cloned argv, the child pid, a process tree, and any swallowed split error.
[unix]
split-repro *ARGS:
    python3 scripts/check-split-repro.py --kettle ./target/release/kettle {{ARGS}}

# Exercise shell editing across Unix job control without an authenticated client.
[unix]
job-control-smoke: release
    python3 scripts/check-job-control-smoke.py --kettle "${CARGO_TARGET_DIR:-./target}/release/kettle" --background
    python3 scripts/check-job-control-smoke.py --kettle "${CARGO_TARGET_DIR:-./target}/release/kettle" --alternate --background
    python3 scripts/check-job-control-smoke.py --kettle "${CARGO_TARGET_DIR:-./target}/release/kettle" --negative-controls

# Reproduce app-level zoom keybind matching without compositor key injection.
# Captures dispatch_keybind/ui_geometry under target/diagnostics/zoom-keybind-*.
[unix]
zoom-keybind-smoke:
    python3 scripts/check-live-ui-smoke.py --cargo-release zoom-keybind

# Prove the adaptive Alt+Arrow routing through the real keybind resolver: a
# single pane, an outer edge, and a zoomed split (toggle_zoom and scaled_zoom)
# all report terminal_fallthrough, while a visible neighbour dispatches Focus*.
# Captures dispatch JSON under target/diagnostics/alt-arrow-zoom-*.
[unix]
alt-arrow-zoom-smoke:
    python3 scripts/check-live-ui-smoke.py --cargo-release alt-arrow-zoom

# Prove pane-focus chords with nowhere to go reach the program that owns the
# keyboard: in a zoomed split, Ctrl+Shift+N/P (and Cmd+Opt/Ctrl+Cmd+Arrow on
# macOS) report terminal_fallthrough while a kitty-protocol recorder owns the
# pane, stay Kettle's once it falls back to legacy encoding, and still move
# focus unzoomed. Ctrl+Shift+X always unzooms. Captures dispatch JSON under
# target/diagnostics/zoomed-layout-keys-*.
[unix]
zoomed-layout-keys-smoke:
    python3 scripts/check-live-ui-smoke.py --cargo-release zoomed-layout-keys

# Prove focus reports (DEC mode 1004) follow the pane that holds the keyboard:
# a recorder that enabled them hears CSI O when a split or a new tab takes
# focus and CSI I when it returns, once per change, and nothing on zoom.
# Captures the recorded bytes under target/diagnostics/pane-focus-reports-*.
[unix]
pane-focus-reports-smoke:
    python3 scripts/check-live-ui-smoke.py --cargo-release pane-focus-reports

# Prove a program following the colour scheme (DEC mode 2031, as Claude Code's
# automatic theme does) hears Kettle's theme flip: a recorder turns the mode on
# and asks once (CSI ? 996 n), then each toggle_light_dark must reach it as
# CSI ? 997 ; 2 n or ; 1 n. Captures the recorded bytes under
# target/diagnostics/color-scheme-*.
[unix]
color-scheme-smoke:
    python3 scripts/check-live-ui-smoke.py --cargo-release color-scheme

# Prove the theme picker previews the selected theme, restores the opening one
# on Esc, keeps a typed match on Enter and writes it to the config file, opens
# over Settings from the Theme row, and is the right-click menu's Theme… row.
theme-picker-smoke:
    python3 scripts/check-live-ui-smoke.py --cargo-release theme-picker

# Prove a Shift-picked path hint opens straight from a local pane and from
# behind tmux alike (a private tmux server, killed afterwards). The path names
# a missing file, so nothing opens either way.
remote-links-smoke:
    python3 scripts/check-live-ui-smoke.py --cargo-release remote-links

# Prove a multi-line paste into a shell without bracketed paste runs with no
# confirmation. macOS restores all captured formats; other hosts require
# --isolated-clipboard on a disposable desktop.
raw-paste-smoke *ARGS:
    python3 scripts/check-live-ui-smoke.py --cargo-release raw-paste {{ARGS}}

# Prove a default chord a program also uses goes to the program while it owns
# the keyboard: a byte recorder takes kitty flags and the alternate screen in a
# split, Shift+Left reaches it as ESC [1;2D (a real key press on macOS) without
# moving the split, and once it lets go Shift+Left resizes again and sends it
# nothing. Captures dispatch JSON and the recorded bytes under
# target/diagnostics/program-keys-*.
[unix]
program-keys-smoke:
    python3 scripts/check-live-ui-smoke.py --cargo-release program-keys

# Prove the grid stays mouse-interactive under an open search bar: drag
# selection, bar-control clicks, the bar's Copy chord, a right-click menu that
# leaves the bar open, focus-following across splits, Kettle's shortcuts while
# the bar is open, and Esc.
# Captures geometry/screen JSON under target/diagnostics/search-selection-*.
[unix]
search-selection-smoke *ARGS:
    python3 scripts/check-live-ui-smoke.py --cargo-release search-selection {{ARGS}}

# Prove the visual bell washes only the pane that rang and fades: a two-pane
# split rings BEL, the live frame must lighten that pane's body while the
# sibling pane and tab bar stay byte-identical, and the settled frame must
# match the baseline. Captures PNG/analysis under target/diagnostics/bell-flash-*.
[unix]
bell-flash-smoke:
    python3 scripts/check-live-ui-smoke.py --cargo-release bell-flash

# Prove a fresh window is sized for agent TUIs at the shipped font, padding and
# tab bar: with no window-width/height a pane must report at least 144x33
# cells (checked on a monitor >= 1366x768 logical px at macOS's 13 px font,
# >= 1440x900 at the 14 px default elsewhere) and the surface must not exceed
# the 160x45 target (1304 px wide on macOS and 1403 px elsewhere with the
# default 12 px padding), while window-width = 100 / window-height = 30 with an
# always-shown tab bar opens at exactly 100x30. Captures geometry/PNG under
# target/diagnostics/default-window-size-*.
[unix]
default-window-size-smoke:
    python3 scripts/check-live-ui-smoke.py --cargo-release default-window-size

# Prove both backspace chords end to end: the text: action and, on macOS, the
# Cmd+Backspace default; plus Option word-delete inside the search bar.
# Captures dispatch/ui_geometry JSON under target/diagnostics/line-edit-chords-*.
[unix]
line-edit-chords-smoke:
    python3 scripts/check-live-ui-smoke.py --cargo-release line-edit-chords

# Prove the macOS Dock context menu end to end through the real Dock: the
# New Window / New Tab rows and the open-window title list are read back with
# accessibility, then New Window is clicked and the window count checked over
# the control plane. Needs an unlocked Aqua session, and refuses to run while
# another kettle is up (two instances own two identically named Dock tiles).
[macos]
dock-menu-smoke:
    launchctl asuser $(id -u) python3 scripts/check-live-ui-smoke.py --cargo-release dock-menu

# Reproduce underline scrolling with git diff | delta under repeated j/k input.
# Captures PNG frames and read_cells JSON under target/diagnostics/underline-scroll-*.
[unix]
underline-scroll-smoke:
    python3 scripts/check-live-ui-smoke.py --cargo-release underline

# Clean every build artifact — `cargo clean` plus any temp PNGs
# the screenshot / menu / bench recipes may have left in the OS
# temp dir.
#
[unix]
clean:
    cargo clean
    rm -f /tmp/kettle.png /tmp/kettle-menu.png /tmp/kettle-bench.png /tmp/kettle-bench-menu.png

# Analysis only. The owner runs the ordinary shared A/A explicitly, in a
# scheduled measurement window, after the standing-method freeze checklist.
[unix]
macos-standing-control-report control +sessions:
    python3 scripts/perf/macos-standing.py --combine {{sessions}} --aa "{{control}}"

# Diagnostic stamp or typing/printing/blink observer equivalence; no app launch.
[unix]
macos-standing-observer-report input output:
    python3 scripts/perf/macos-standing.py --observer-control "{{input}}" --out-dir "{{output}}"

# Explicit fill/factcheck only; both require raw sessions and a shared control.
[unix]
macos-standing-publication +args:
    python3 scripts/perf/macos-standing-publication.py {{args}}
