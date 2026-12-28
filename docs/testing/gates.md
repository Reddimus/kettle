# Running the gates

Part of the [Testing overview](../TESTING.md). What each `just` gate runs, the focused recipes, renderer backends, host requirements and the control registry.

## Main gates

- `just gauntlet`: checks formatting, locked workspace build/test/Clippy,
  default-feature core Clippy, rustdoc, media test features, and helper fixtures.
  Run before a PR; needs the source-build tools and native libraries.
- `just gauntlet-strict`: adds vendor tests, deny/audit/shear, the advisory
  scope guard, the static checks, tracked-file audit, fuzz guards, Mermaid,
  and release fixtures. Run before releases or supply-chain changes; install
  the tools listed below.
- `just gauntlet-full`: runs strict plus `full-native-gates` for this OS.
  Run after packaging, installer, or renderer work and before a release;
  needs release builds, native tools, a GPU adapter, and a graphical session.
- `just fuzz-check`: checks formatting and lints the fuzz workspace on stable.
  Run after changing fuzz entry points; Unix only, with a notice on Windows.
- `just fuzz-guard`: tests the planner and target table, then checks that
  shipped binaries exclude fuzzing features. Run after fuzz or feature changes;
  needs Python, Bash, and Cargo on Unix.
- `just vendor-check`: directly tests and lints the patched parser and PTY
  crates and checks the clipboard patch. Run after vendor changes;
  needs the native Rust toolchain and Python on the current OS.
- `just tracked-audit`: runs its self-test and audits every tracked path.
  Run after file, asset, manifest, or documentation changes; needs Git and
  Python on Unix, with output under `target/diagnostics`.
- `just mermaid-check`: compiles diagrams in tracked Markdown.
  Run after diagram changes; needs Python, npx, and Chrome/Chromium on Unix.
  Missing rendering tools skip locally unless required mode is enabled.

On macOS, all three gates need Python 3.13 or newer. Even the headless live
UI tests use `os.waitid` to observe child exits without reaping them. On other
platforms, the strict gate needs Python 3.11 or newer for `tomllib`.

The strict gate also requires
`cargo-deny`, `cargo-audit`, `cargo-shear`, `zizmor`,
`lychee`, `shellcheck`, `ruff`, and `typos`. Missing tools fail their commands. The audit recipe fetches the advisory database
into `target/advisory-db`. Supply-chain scans can need network access.
The Mermaid helper can fetch its CLI through npx.
Do not assume either gate is offline.

## Focused recipes

Use these to isolate a failure or validate the area you changed:

| Recipe | What it checks; when to use it | Prerequisites |
| --- | --- | --- |
| `just test` | Workspace unit and integration tests | Rust and native build dependencies |
| `just clippy` | Warnings-denied workspace lint | Clippy and native build dependencies |
| `just core-default-features-check` | Core without features enabled by sibling crates | Clippy |
| `just media-protocol-test` | Stub worker and injected worker panic paths | Rust; builds test-only features |
| `just doc` | Workspace rustdoc with warnings denied | Rustdoc |
| `just shell-integration-check` | Executes shipped snippets and path fixtures | Python; installed native shells |
| `just live-ui-helper-selftest` | Harness parsing, readiness, and command-generation fixtures | Python; no desktop |
| `just native-titlebar-self-test` | Native checker admission and diagnostic fixtures | Python; no desktop |
| `just wayland-first-frame-self-test` | First-frame trace classification | Python; no compositor |
| `just vm-launcher-test` | QEMU launcher's command and network boundary | Python; no guest disk |
| `just script-fixture-self-test` | Live-probe timing, menu-capture ownership, and CI workflow fixtures | Unix and Python; no desktop |
| `just deny` | License, source, and ban policy for both lock graphs | cargo-deny |
| `just audit` | RustSec scans of the product, vendor and fuzz graphs | cargo-audit and advisory database access |
| `just lru-scope` | Reviewed dependency path for the advisory exception | Python, Cargo metadata |
| `just dbus-scope` | Exact all-target D-Bus graph for maintenance-only exceptions | Python, Cargo metadata |
| `just shear` | Unused normal, dev and build dependencies; Rust files no module includes | cargo-shear |
| `just static-checks` | All five checks below, as the static-checks workflow runs them | The five tools below |
| `just zizmor` | Workflow analysis: injection, persisted credentials, cache poisoning, permissions | zizmor; offline |
| `just links` | Local Markdown links, images and heading fragments | lychee; offline |
| `just shell-lint` | Standalone shell scripts and the pre-commit hook at warning severity | ShellCheck |
| `just python-lint` | Python syntax, undefined names, unused imports and variables (`ruff.toml`) | Ruff |
| `just typos` | Spelling in code and docs, with the reasoned allowlist in `_typos.toml` | typos |
| `just coverage` | Advisory line coverage for the limit-heavy crates, under `target/coverage` | cargo-llvm-cov, llvm-tools-preview |
| `just mutants SHARD` | Advisory mutation testing of one `k/n` slice, under `target/mutants` | cargo-mutants; hours for a full run |
| `just sanitizer-test` | AddressSanitizer over Unix transport, state-file and PTY watcher tests | Linux x86_64, nightly-2026-11-30 with rust-src |

[Feature regression checks](regressions.md) gives the focused test filters for
each feature. The live smoke recipes appear once in the
[Live UI smokes](live-ui-smokes.md#smoke-map) table. Choose the row that
matches the behavior you changed. Do not run every interactive smoke for a
documentation-only edit.

## What strict and full mean

`gauntlet` is the core Rust gate. It also runs the live-helper, UI-state, titlebar,
Wayland-trace, shell, VM-launcher, and fuzz-workspace checks.
The media subgate tests the stub worker and fault injection in their own
packages. The workspace also enables the stub through a dev-dependency.

`gauntlet-strict` adds the direct vendor and repository-integrity gates.
It does not prove that an installed application works on a desktop.
It does not require a published macOS update archive.

`gauntlet-full` adds the explicit native dependency list in Justfile.
Both Unix hosts check icons, package templates, release/package fixtures,
online-installer fixtures, offscreen GPU output, and CLI behavior.
Both also run touchpad, split-exit resize, text-presentation, and line-edit
smokes against real windows.

Linux adds isolated installer checks and the Xvfb launch smoke.
macOS adds the Xcode icon compiler, modal shortcuts, native titlebar, Dock menu,
agent CLI probes, and the comparator, standing, and A/V-sync self-tests.
Other-OS legs are reported as not applicable.
A current-OS pass still needs the other native CI legs before release.

## Renderer backends

Run `cargo test --locked -p kettle-render --lib -- backend:: cpu_raster::parity_tests`
for the backend and raster tests. Use `cpu_present::` for the Linux presenter tests.

- **CPU backend** (`backend::cpu_tests`) drives the real frame path with no
  GPU. On Linux, `no_gpu_driver_is_loaded_by_a_cpu_renderer` fails when a CPU
  renderer maps a Vulkan loader, Mesa, LLVM or NVIDIA library, or a
  `/dev/dri` node.
- **CPU/GPU parity** compares text, raster pipelines and whole scenes within
  two levels per channel by default. Hardware drivers round blends differently,
  so comparisons use lavapipe on Linux, a software adapter (normally WARP) on
  Windows and the host adapter on macOS. Linux skips parity without lavapipe.
  With `KETTLE_REQUIRE_GPU` set, the CJK, Arabic and emoji cases also require
  matching fonts. Set `KETTLE_CPU_PARITY_DIR` to an existing directory to save
  text and raster frames and their differences as PNGs.
  `KETTLE_CPU_PARITY_DUMP=<dir>` saves scene crops where a channel differs by
  more than two.
- **Damage tracking** (`backend::cpu_damage_tests`, Linux) drives a real CPU
  window renderer through seeded random sessions against model Wayland (odd
  seeds) and X11 (even seeds) presenters, filling every pixel it must repaint
  with garbage first. After every drawn frame the buffer, and the screen
  whenever no frame is held, must equal a full repaint byte for byte.
  `KETTLE_DAMAGE_SEEDS` and `KETTLE_DAMAGE_STEPS` (default 4 and 80) lengthen
  the run. The ignored `damage_frame_cost` times typing and blinks with and
  without damage tracking; run it with `--ignored --nocapture` in an
  optimized build.
- **Linux presenter** (`cpu_present::tests`, `cpu_present::proto_tests`) runs
  against an in-process Wayland compositor that needs libwayland-client at run
  time and skips without it. The X11 tests skip when `KETTLE_TEST_X11_DISPLAY`
  is unset. Run them on a private X server with Composite and no compositing
  manager. CI uses `-noreset` so Xvfb stays ready between connections.

  ```sh
  xvfb-run -a -s '-screen 0 640x480x24 -noreset' \
    sh -c 'exec env -u DISPLAY KETTLE_TEST_X11_DISPLAY="${DISPLAY:?}" "$@"' sh \
    cargo test -p kettle-render --lib cpu_present::proto_tests::x11
  ```

On Linux, `gl_capture_renders_grid_and_tab_text` compares OpenGL and CPU
screenshots, and CI also runs it under desktop GLSL 330. To repeat that check
with Mesa:

```sh
MESA_GL_VERSION_OVERRIDE=3.3 MESA_GLSL_VERSION_OVERRIDE=330 KETTLE_REQUIRE_GPU=1 \
  cargo test -p kettle-render --lib gl_capture_renders_grid_and_tab_text -- --nocapture
```

On Linux the `--screenshot` integration tests (`bell_visual`, `menu_visual`,
`scrollbar_visual`) use the default renderer, which is the CPU.

## Host requirements and skipped tests

Use a non-root account. Root can bypass the permission checks under test.
Use an init process for container runs so killed fixture children get reaped.
Linux portal tests need `dbus-daemon` and an account entry for the test UID.

Native PTY tests need permission to create Unix PTYs or Windows ConPTYs.
Restricted sandboxes can skip those tests. ConPTY interprets child output and
emits its own VT stream, so Windows fixtures check text and outcomes rather
than exact bytes, and only native Windows CI proves ConPTY behavior. On macOS,
concurrent PTY opens can return either sign of `ENXIO`. Kettle retries
only the allocation, before starting the child. Core and UI tests allow
more time for competing opens on shared runners.

The full workspace suite includes offscreen wgpu tests.
Most parser, state, and UI-decision tests need no GPU or child process.
An adapter-less host can skip GPU coverage, so inspect the test output.
A passing Cargo summary with a skip is reduced coverage:

- Renderer tests print a `*_GPU_SKIP` marker without an adapter, and a marker
  such as `EMOJI_FONT_SKIP` or `ARABIC_FONT_SKIP` when the host lacks a face
  they need. `KETTLE_REQUIRE_GPU=1` turns a GPU skip into a failure, as
  `KETTLE_REQUIRE_AUDIO=1` does for the sound tests.
  `KETTLE_ARABIC_FONT_DIR` can point the Arabic tests at a folder holding
  `NotoSansArabic-Regular.ttf` and `DejaVuSans.ttf` without installing them.
- Inline-card GPU tests print `INLINE_CARD_GPU_ACCEPTANCE` when they ran and
  `INLINE_CARD_GPU_SKIPPED` when the adapter cannot exercise them. Require
  acceptance for both Grid and Legacy cases you claim to have tested.
- Real-decoder tests in `kettle-media-native` and `kettle-media-worker` pass
  without running when no trusted ffmpeg is installed. On Linux, HEIF and
  AVIF stills need ffmpeg 7.1 or later, and the HEIF grid fixture needs 8.1
  or later; older releases check the unsupported-decoder result instead.

Linux GPU tests need a Vulkan loader and a hardware or software adapter.
`libvulkan1` and `mesa-vulkan-drivers` provide the CI software path.
macOS uses Metal. Windows uses an available wgpu backend.
Offscreen tests need an adapter but do not need a visible display.
Live smokes need a usable window-system session as well.

For private-path and trusted-decoder changes, repeat focused tests under
umask `002` as well as `022`. Fixtures must create private roots explicitly
rather than inherit ambient permissions: `kettle_test_support::private_tempdir`,
`create_private_dir_all` and `write_private_file` do. Existing unrelated
directories must keep their modes.

A test that writes a program and then runs it creates it with
`kettle_test_support::write_executable_fixture` or `copy_executable_fixture`.
Otherwise a child that another test thread forks can hold the file open for
writing until it execs, and Linux refuses to run it (`ETXTBSY`).

Windows private-file tests in `kettle-state` (protected DACLs, hardening,
replacement while a reader holds the file open) run in the `windows-latest`
workspace job. A Unix pass does not verify Windows ACLs or
`FileRenameInfoEx` replacement. The `trusted_leaf_follow_` link tests run on
Unix and Windows; Windows file-symlink cases report a skip without the
symlink privilege, while the junction cases still run.

## The account's control registry

A Kettle with its control server on registers in the directory its
environment names (`$XDG_RUNTIME_DIR/kettle/ctl` first on Unix). It also
publishes a `<pid>.alias.json` pointer, prunes dead ones, and lets clients
look for servers in the directory the OS names for the account: the user
database's home `~/.local/state/kettle/ctl`, `/run/user/<uid>/kettle/ctl` on
Linux, the Local AppData known folder on Windows. A private `XDG_RUNTIME_DIR`
moves only the first. `KETTLE_TEST_OS_CTL_DIR` moves the second: an absolute
path stands in for every directory the OS names, and any other value (empty,
relative, `none`) leaves none. On Windows the two are one directory, and the
only variable that moves it, `LOCALAPPDATA`, moves everything else kept there,
so an absolute value moves the registry as well. It exists for tests and
smokes, and every build reads it, since smokes drive release builds.

- Integration tests start `kettle` through
  `kettle_test_support::isolate_ctl_registry(&mut command, root)`, which sets
  it to `root/os-ctl` and, on Unix, `XDG_RUNTIME_DIR` to `root/run`. On
  Windows the registry is then `root/os-ctl` itself; `LOCALAPPDATA` stays the
  account's, and with it Kettle's presence claims. Call it after any
  `env_clear`. `tests_isolate_every_kettle_that_reaches_the_control_registry`
  refuses a test file that runs `kettle mcp`, `ctl`, `show` or `agent-setup`
  and starts a `kettle` without isolating that launch; each launch in a
  function needs its own call.
- The `kettle` crate's unit tests run in the developer's environment, so the
  crate looks for a running Kettle only through `ctl_discovery`, which finds
  none under `cfg(test)`. `only_this_module_looks_for_a_running_kettle`
  refuses a direct lookup anywhere else. `kettle-ui` tests start a control
  server through `ctl_server::start_private_for_tests`, which passes both
  directories in.
- Smokes that start Kettle with its control server on set it too. The live
  harness (`LiveKettle` in `check-live-ui-smoke.py`) points it at one private
  directory per run, removed at exit: its `kettle ctl` calls run in the
  harness's own environment and reach a Kettle given private XDG directories
  through the alias there. Scripts whose Kettle and `kettle ctl` share one
  environment set it to `none`. `test-script-regressions.py` refuses a script
  that starts a control server without the variable or the harness. A smoke
  that keeps the developer's `HOME` and XDG directories still registers in
  the account's registry; the variable moves only the directory the OS names.

To confirm on macOS that no test reaches the account's registry, run the
suites under a sandbox that kills any process touching it and denies the rest
of Kettle's state directory. `ps` is set-user-id, which a sandboxed process
may not run, so it runs outside the sandbox:

```sh
profile="$TMPDIR/kettle-ctl-tripwire.sb"
cat > "$profile" <<EOF
(version 1)
(allow default)
(allow process-exec (literal "/bin/ps") (with no-sandbox))
(deny file-read* file-write* (subpath "$HOME/.local/state/kettle"))
(deny file-read* file-write* (subpath "$HOME/.local/state/kettle/ctl")
  (with send-signal SIGKILL))
EOF
sandbox-exec -f "$profile" cargo test --no-fail-fast \
  -p kettle-ctl -p kettle-ui -p kettle -p kettle-test-support
```

A test binary that ends with `SIGKILL`, or a test whose `kettle` child died
that way, reached the registry. The sandbox also refuses set-user-id bits, so
`media_platform::tests::files::unsafe_worker_files_are_refused` fails there,
and only there.

Report the exact command, revision, host, and skipped coverage in a PR.
Distinguish an offscreen render from a native window, and a fixture from an
installed-package check. Do not claim another platform passed from compilation.
