# Running the gates

Part of the [Testing overview](../TESTING.md). What each `just` gate runs, the focused recipes, renderer backends, host requirements and the control registry.

## Main gates

The MCP unit tests in `crates/kettle/src/mcp_tools.rs` include
`a_card_reason_is_a_fixed_word_with_a_fixed_line` for fixed ASCII wording,
distinct lines under 256 bytes, and excluded characters.
`a_shelf_result_says_why_there_is_no_card` checks all three known reasons,
unknown-word privacy, and unchanged receipts when no card was requested.
`a_show_result_accepts_old_clients_and_unknown_card_reasons` covers missing
and future reason words during deserialization.
`a_card_result_carries_none_of_the_cards_text` checks receipt privacy even
with a reason set. `the_instructions_follow_the_placement` pins the guidance
to say once that no card shows, without retrying or changing anything.
Run these with `cargo test -p kettle --bin kettle mcp`.

The `kettle-core` tests selected by `regression_clipboard_` cover the clipboard
journal's load limit and byte-budget eviction. Both must latch reply loss even
when the ordinary reply channel is empty, and draining must not clear it.
The Unix MCP tests selected by `regression_real_pipe_` use a saturated OS pipe:
a reader draining 128 bytes every 20 ms must stay alive beyond the test stall
limit, while an unread pipe must time out and restore stdout's status flags.
Run the real-pipe tests on both Linux and macOS; Linux also exercises queued-byte
observations before a whole pipe-buffer slot becomes writable. Portable short
write and stopped-writer tests remain in the MCP suite. Run offline with
`cargo test -j 2 --locked --offline -p kettle-core regression_clipboard_` and
`cargo test -j 2 --locked --offline -p kettle regression_real_pipe_`, then run
the full suites with `cargo test -j 2 --locked --offline -p kettle-core -p kettle`.

`regression_one_byte_pipe_reads_keep_a_small_response_alive` fills a real Unix
pipe, queues a 512-byte response, and drains one byte every 100 ms for twice
the shortened stall limit before collecting the remaining response. Its unread
control, `regression_unread_pipe_stalls_a_small_response`, must still time out.
Run both on native Linux and macOS; macOS exercises the one-byte fallback when
an atomic write cannot fit, while Linux retains queued-byte progress tracking.
The media worker's `continuous_due_frames_` tests run in child processes with
a real 200 ms watchdog. A presentation budget longer than that deadline requires
renewal after successful writes; a shorter budget requires Close to be handled
between batches. Run offline with:

```sh
export CARGO_INCREMENTAL=0 RUST_TEST_THREADS=2
cargo test -j 2 --locked --offline -p kettle-media-worker continuous_due_frames_
cargo test -j 2 --locked --offline -p kettle --bin kettle small_response
cargo test -j 2 --locked --offline -p kettle-media-worker -p kettle
```

On Linux, `file_hook_card_reports_a_lost_pickup_after_metadata_wait` and
`file_hook_card_reports_a_changed_root_after_metadata_wait` in `kettle-ui`
admit a live native fixture, wait for file metadata, then clear or replace the
pane root before publication. They check that the successful file receipt
reports `pane_cannot` when no card pickup can be issued. The portable file-card
tests retain command-line delivery, current geometry and metadata-failure coverage.
The theme-picker smoke uses a separate private configuration fixture (a native
private directory on Windows), then archives its final config with the artifacts.
Its helper regressions check Unix mode 0700 under umask 002, independence from
artifact-directory permissions, and cleanup after failed entry on Windows.
The split-titlebar smoke uses a non-login POSIX shell on Unix, so user startup
files cannot replace its controlled titles. The theme context-menu check scrolls
its row into view on short surfaces. Underline probes exclude the surface's
one-pixel focus outline while retaining interior underline and leak detection.
The Git streaming helper checks that both output pipes close after success and
consumer failure.

`video_preview::tests::a_parent_timeout_does_not_wait_for_inherited_pipes`
exercises physical timeout pipe cleanup after a retained direct child is stopped
and reaped. Two sibling fixture children inherit one anonymous stdout pipe;
the controlled holder acknowledges successful stdout writes before collection
and after collection returns or its three-second observation window expires.
Parent control EOF then releases the holder for stdout EOF and reader closure.
This covers post-reap descriptor lifetime, not shell ancestry or total launch
time. The existing stalled-helper, absolute-cutoff and retry tests retain
real-launch and request-deadline coverage.

The MCP stdio integration suite exercises Codex guidance, turn-end-only fallback,
one artifact per hook, deduplication after primary display, stable replacement
keys and shutdown cleanup through the real server process and a fixture control
transport. Inbox unit tests cover rotated filenames, in-flight rewrites, links,
FIFOs, oversized entries and bounded directories. These checks do not substitute
for native Codex hook trust and rendered-card acceptance.
Unix process regressions also send SIGTERM, SIGINT and SIGHUP while stdin holds
an unfinished request. Each must remove the private inbox, preserve a linked
durable original, and retain the signal termination status. This exercises
native Codex's signal-before-transport-close shutdown order, beyond clean EOF.
A barrier-controlled destructor regression verifies that simultaneous closers
serialize resource removal before either caller can report cleanup complete.
The agy process fixture deliberately disables the default config while enabling
the active controller's policy, then switches that live policy off. This covers
profile/config selection and makes default-file shortcuts fail the regression.
Native agy payload regressions cover `write_file` with `Path` and explicit
`ArtifactMetadata.UserFacing`, plus `edit_file` with `Path`, as captured from
agy 1.4.3 hooks. Plugin tests exercise the emitted matcher against those names.
Edits preserve the native sidecar's user-facing flag; private, missing,
malformed, oversized and linked sidecars receive no automatic preview.
The SDK's startup tool list can still advertise legacy names; use captured
native hook inputs to verify the adapter contract. A headless payload probe
does not substitute for foreground provenance and rendered-shelf acceptance.
Native macOS process tests cover terminal input with stdout/stderr redirected,
kernel launch arguments, wrong terminal devices, exited/reused identities and
argv/environment separation. Mode tests exclude every print alias, subcommands,
unknown flags and incomplete options. Native agy TUI acceptance must additionally
observe an artifact-only edit update the existing shelf item without an MCP call.

`python3 scripts/test-release.py` parses the macOS app and helper permission
manifests and executes the real workflow signing loop with fixture binaries.
It requires an Apple Events purpose message, limits the app to that entitlement,
and keeps nested helpers unentitled. Native signed acceptance must also verify
editor/PDF synchronization and preserve macOS's per-destination consent review.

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
  Python 3 on Unix, with output under `target/diagnostics`.
- `just mermaid-check`: compiles diagrams in tracked Markdown.
  Run after diagram changes; needs Python, npx, and Chrome/Chromium on Unix.
  Missing rendering tools skip locally unless required mode is enabled.

The strict gate requires `cargo-deny`, `cargo-audit`, `cargo-shear`, `zizmor`,
`lychee`, `shellcheck`, `ruff`, and `typos`. Missing tools fail their commands. The audit recipe fetches the advisory database
into `target/advisory-db`. Supply-chain scans can need network access.
The Mermaid helper can fetch its CLI through npx.
Do not assume either gate is offline.

## Focused recipes

`cargo test -p kettle --test source_id --test build_freshness` checks GUI/worker
identity and Cargo caching. On Unix, the Cargo fixture also edits, renames and
deletes linked sources and creates missing targets. Unchanged source-only
libraries must stay cached; the executable refreshes its Git status each build.
The fixtures also prove that `vendor/target`, `vendor/*/target`, and package-local
vendor lockfiles do not change identity, while vendored source and the vendor
workspace lockfile still count. Cargo's recursive directory watches can rerun
the build scripts after generated files change; those watches remain necessary
to detect new, renamed, and deleted sources. Generated contents are never read
by the source hash walker.

`cargo test -p kettle adopted_scan_` exercises the Linux child-list scanner with
portable fixtures for work limits, deadlines, and continuation past live children.
Linux CI must also run the native exec teardown tests. The `kettle-state` test
`private_create_falls_back_without_clobbering_or_relaxing_permissions` injects
unsupported hard links and exercises the native atomic rename fallback,
no-clobber behavior, and private-directory checks.

The active-fork teardown fixture deliberately starts more slowly than its
300 ms exec timeout. An injected test sink waits for eight complete PID records
before entering the lifecycle loop, so teardown runs against an active session
instead of racing fixture startup. This checks timeout cleanup, not startup
latency; production exec code and its timeout remain unchanged.

The Linux MCP supervisor regressions must run on a native Linux runner with
`setsid`, `sh`, `sleep`, procfs and pidfds available:

```sh
cargo test -p kettle --test mcp_supervisor
cargo test -p kettle --test exec exec_sigterm_and_sigint_follow_bounded_cancellation
```

`mcp_supervisor_preserves_setsid_on_exit_and_stops_on_timeout_and_cancel` launches `sleep 300`
under `setsid`, uses the PID the fixture prints (pinned with a pidfd), and checks
daemon survival on normal exit, and containment on timeout and cancellation
separately. The fixture redirects daemon stdio away from the PTY. Cancellation
still emits no MCP reply. `cancelling_one_mcp_supervisor_preserves_the_other_tree_and_output`
keeps two commands alive together, cancels one, verifies the other's exact PID
is alive, then checks its complete output and normal-exit daemon survival.
`exec_normal_exit_preserves_escaped_daemon` also checks the real CLI. The
SIGTERM regression checks that real `kettle exec` exits 130 and leaves no escaped sleep process;
the stdout-failure regression checks server shutdown cancels supervised tools.
`server_death_stops_supervisor_and_escaped_command` kills the MCP server with
SIGTERM and SIGKILL and requires both its supervisor and the escaped command
to stop without waiting for the 600-second timeout.
These are native Linux tests, not soft skips on failure. On the former
in-process implementation the escaped sleep survives timeout and cancellation;
the former CLI signal disposition also exits by SIGTERM instead of returning
130. Those pre-change Linux failures require Linux execution to demonstrate.

Portable Unix coverage includes `exec_internal_capture_preserves_raw_strip_tail_and_status`,
`exec_sigterm_and_sigint_follow_bounded_cancellation`, and
`mcp_capture_matches_internal_in_process_capture`. They pin the byte tail cap,
raw/stripped output, nonzero status, cwd, geometry, startup diagnostics and exact
MCP text/structured content, including existing truncation semantics.
`exec::supervisor::tests::supervisor_*` also run on Unix: both pipes
under pressure, ignored SIGTERM escalation, outer timeout, inherited writers,
argument boundaries, and refusal to spawn with autoreaping SIGCHLD.
`supervisor_reaps_a_child_that_exits_after_kill_grace` injects delayed
termination after the bounded wait and uses WNOWAIT to require the background
owner to reap the eventual exit. `process_tree_teardown_is_idempotent_after_direct_child_reap`
requires repeated teardown to retain its original verified result.
`real_mcp_stdout_failure_returns_failure_status` closes a real stdout pipe and
requires numeric exit 1 rather than SIGPIPE on every Unix host.
`normal_completion_reserves_pid_until_output_acknowledgement` runs in an
isolated Unix process (with adoption enabled on Linux) and verifies the child is
still waitable at final output submission, then exercises acknowledgement,
cancellation, timeout and output failure. The Linux parent-death startup-race
unit test requires SIGTERM pending when registration discovers a lost parent.

`supervisor_command_uses_stable_linux_executable` checks the generated Linux
launch command on every Unix host. Native Linux coverage in
`mcp_supervisor_runs_after_server_executable_is_replaced` copies and starts an
MCP server, atomically replaces its executable with a different program, and
requires two later commands to run through the server's original image.
`exec_internal_capture_cancels_during_tail_delivery` waits for captured bytes
to reach an unread pipe after command exit, then requires SIGTERM to produce
exit 130 without reading the tail. The native Linux test
`internal_capture_tail_delivery_keeps_setsid_contained` adds a detached daemon
and checks containment during cancellation, timeout, and broken-pipe failure.

Linux runtime containment cannot be certified by these portable tests. If the Linux target standard library is installed, try
`cargo check --locked --offline -p kettle --target x86_64-unknown-linux-gnu`;
a missing cross C compiler can still block dependency build scripts. Record
that limitation and run the native suite in Linux CI.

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

The live smoke recipes appear once in the [Live UI smokes](live-ui-smokes.md#live-ui-smokes)
table. Choose the row that matches the behavior you changed.
Do not run every interactive smoke for a documentation-only edit.

## What strict and full mean

`gauntlet` is the core Rust gate. It also runs the live-helper, UI-state, titlebar,
Wayland-trace, shell, VM-launcher, and fuzz-workspace checks.
Its media subgate enables `test-worker` and `test-faults`, which ordinary
workspace tests do not enable.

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

`backend::cpu_tests` drives the CPU backend through the real frame path, with
no GPU: draw order and scissors, the rasterizer and presenter seams, the
translucent presentation pass, resize, screenshots, the glyph atlas's CPU
copy and the CPU text layout. On Linux,
`no_gpu_driver_is_loaded_by_a_cpu_renderer` renders in a fresh test process and
fails when any Vulkan loader, Mesa, LLVM or NVIDIA library, or a `/dev/dri`
node, is mapped. It runs the same check on a GPU child to prove the check sees
a driver. `backend::text::parity_tests` renders the same text areas through
glyphon on a headless device and through the CPU text path over a
translucent frame, and fails when any channel differs by more than 2. Its
cases cover Latin at several sizes and fractional positions, bold and italic,
CJK, Arabic, colour emoji, custom glyphs, scaled areas, `TextBounds` and
scissor clipping, translucent text and Spanish Settings strings. The CJK,
Arabic and emoji cases need the host's Noto faces when `KETTLE_REQUIRE_GPU` is
set. Run them with `cargo test -p kettle-render --lib backend::`.

On Linux, `gl_capture_renders_grid_and_tab_text` compares the default
screenshot in grid and legacy text modes on OpenGL and CPU with the normal
per-channel limit of 2. Linux CI also runs it under desktop GLSL 330. To
repeat that check with Mesa, run
`MESA_GL_VERSION_OVERRIDE=3.3 MESA_GLSL_VERSION_OVERRIDE=330 KETTLE_REQUIRE_GPU=1 cargo test -p kettle-render --lib gl_capture_renders_grid_and_tab_text -- --nocapture`.

`backend::cpu_parity_tests` renders whole scenes (grid text with colours and
box drawing, a selection, a translucent window, the starfield) on both
backends through `headless_tests::capture` and fails when any channel differs
by more than 2. It needs a GPU adapter (lavapipe in CI); set
`KETTLE_CPU_PARITY_DUMP=<dir>` to save each pair as PNGs. The same module
drives the window path through a fake `CpuSurface`: the frame is drawn into
the presenter's buffer, `pre_present` runs once at the commit, and opacity,
idle release, occlusion, resize and scale reach the presenter. It also covers
the presenter's pacing contract: a held (deferred) frame runs `pre_present`
only when `flush_held_frame` commits it; painted cards move only on a real
commit, never on an unchanged or held frame; a frame built while the
compositor still holds the last one is not drawn (`FrameOutcome::Paced`)
until `cpu_frame_ready`, and a screenshot waits for the frame that is drawn;
and a buffer rounded up past the window repeats its edge. The chrome scene
compares a tab title, which only the CPU text compositor draws, and
`screenshot_scenes_draw_the_same_on_the_cpu_and_the_gpu` renders the four
`kettle --screenshot` scenes with `renderer = cpu` and `renderer = gpu`. On
Linux the `--screenshot` integration tests (`bell_visual`, `menu_visual`,
`scrollbar_visual`) use the default renderer, which is the CPU.
`backend::cpu_draw::tests` checks that banding and the wallpaper cache leave
pixels unchanged.

On Linux every CPU parity check, the visual-parity replays included, draws
its GPU side on lavapipe: the CPU renderer's limits are measured against it,
and a hardware driver may round blends a few codes differently. A host that
prefers a hardware adapter still compares against lavapipe, and runs each
visual fixture on its own adapter first. A host without lavapipe reports the
comparison as skipped. Elsewhere parity uses the host's adapter.

`backend::cpu_damage_tests` (Linux) is the damage-tracking equivalence
harness. It drives a real CPU window renderer through seeded random
sessions of typing, cursor moves and blinks, selection drags, scrolling,
resizes, themes, opacity, Settings, tab switches, splits, toasts, the
search bar, small and large translucent image placements and a second large
image drawn over the first, the starfield, font size, HiDPI scale, two tabs
that look alike but show different pending cards and bidi rows, the
bidi switch, bursts of output that land in one frame (URLs that soft-wrap
over three rows and scroll the grid, sometimes after a clear or stopping
mid-line), and a hovered link's underline over such a URL. Frames go to a fake surface that behaves as one of the
presenters, with the presenter's own buffer-age history, and every pixel the
renderer must repaint is filled with garbage first:

- **Wayland** (odd seeds): up to three buffers that a model compositor holds
  and releases; frame callbacks that come late, so attempts are paced and
  drawn again, and drawn frames are sometimes held until a later flush or
  commit; no commit for a frame with nothing new (`Unchanged`); and a
  compositor that takes from each commit only what it damages.
- **X11** (even seeds): one retained buffer, presents that send only their
  rectangles, and other windows that cover and uncover random parts of the
  window, whose pixels the model server then drops (`Expose`).

After every frame drawn, the buffer must equal a full repaint of the same
frame by a second rasterizer that draws only the frames drawn, byte for
byte. Whenever no frame is held, the screen (the compositor's or the X
server's copy) must equal it too, and the cards and bidi rows on screen must
be the ones that frame painted. `KETTLE_DAMAGE_SEEDS` and
`KETTLE_DAMAGE_STEPS` (default 4 and 80) lengthen the run. Negative controls
require the harness to fail a presenter that ignores buffer age and an X11
presenter that never sends exposed pixels again. Targeted tests check that a
paced attempt leaves the image cache alone, that a second image never takes
the cache from the first in mid-frame, that switching between tabs that
look alike puts the new tab's card and bidi rows on screen, and that floods
of wrapped URLs under a moving hover equal full repaints on both presenters. The module also
checks that typing and a blink repaint a few cells at scale 1 and 2, and that
`KETTLE_CPU_FULL_REPAINT`'s switch repaints every frame whole.
`damage_frame_cost` (ignored) times a typed character and a blink at
1600x1000 and 3840x2160 with and without damage tracking; run it with
`--ignored --nocapture` in an optimized build.

`cpu_present::tests` and `cpu_present::proto_tests` test the Linux presenter.
The protocol tests run it against an in-process Wayland compositor
(`cpu_present::test_wl`, wayland-server) that records each commit's pixels
and damage and holds frame callbacks and buffers until the test lets them
go. They need libwayland-client at run time and skip without it. The X11
tests check that opaque frames on a depth-32 window are sent with alpha
0xff, and that pixels another window covered and uncovered are sent again
by an unchanged frame. They need an X server named by
`KETTLE_TEST_X11_DISPLAY` (for example `Xvfb :91 -screen 0 640x480x24` and
`KETTLE_TEST_X11_DISPLAY=:91`) with no compositing manager, and skip when
that is unset. The depth-32 test needs the server's Composite extension
(without it Xvfb offers no depth-32 visual). They read only that variable,
never `DISPLAY` (the presenter's exposure watcher too), so they cannot draw
on a desktop session.

## Host requirements and skipped tests

Use a non-root account. Root can bypass the permission checks under test.
Use an init process for container runs so killed fixture children get reaped.
Linux portal tests require `dbus-daemon`; their private-bus fixture waits for
a successful socket connection, since a socket pathname can exist before the
daemon starts accepting connections.

The `term::command_marks::tests` fixtures feed the original OSC 133/CSI wire
through the terminal's bounded pump queue and real extractor, VT parser,
mutation journal and synchronized-update path. A test-only launch hook drains
native output separately; a raw-output tap verifies exact input bytes. On Unix,
the same wires also run through a native PTY and must produce the same visible
text and relative command rows. ConPTY interprets child output and emits its own
VT stream, so its native fixtures check text/outcomes and reply forwarding,
without treating that stream as a byte-preserving scroll oracle. Native Windows
CI is required to accept this fixture change; portable passes alone do not prove
ConPTY behavior.

The command-output tests parse their wires into a bare engine through the same
extractor and VT parser, applying each scroll journal before the next mark, so
they need no pseudoterminal; only the reflow test opens one, because reflow is
the `Terminal`'s work. The fixtures open one terminal at a time and retry a
failed open a few times: on macOS, opening `/dev/ptmx` fails now and then with
errno -6 while other threads or processes open pseudoterminals at the same
moment, with far fewer in use than `kern.tty.ptmx_max` allows.

Native PTY tests need permission to create Unix PTYs or Windows ConPTYs.
Restricted sandboxes can skip those tests.

The full workspace suite includes offscreen wgpu tests.
Most parser, state, and UI-decision tests need no GPU or child process.
An adapter-less host can skip GPU coverage, so inspect the test output.
A passing Cargo summary with a skip is reduced coverage. Renderer tests print a
`*_GPU_SKIP` marker without an adapter, and a marker such as
`EMOJI_FONT_SKIP` or `ARABIC_FONT_SKIP` when the host lacks a face they need.
`KETTLE_ARABIC_FONT_DIR` can point the Arabic tests at a folder holding
`NotoSansArabic-Regular.ttf` and `DejaVuSans.ttf` without installing them.
Real-decoder tests in `kettle-media-native` and `kettle-media-worker` pass
without running when no trusted ffmpeg is installed. On Linux, the HEIF and
AVIF still tests need ffmpeg 7.1 or later. The two-image HEIF fixture checks
primary selection, rotation and reflection by all four corners. The grid
fixture checks whole-image assembly on ffmpeg 8.1 or later and the
unsupported-decoder result on older releases. Two single-tile fixtures
check a 64x64 full-frame tile and a cropped, transformed tile. ImageIO draws
both. FFmpeg draws the full-frame tile when the probe supports grid
transforms and returns `CodecUnavailable` for the cropped fixture.
Native decoder deadline fixtures use isolated children with held input pipes
and a 30-second fail-safe; the tested deadline remains 300 ms.

Linux GPU tests need a Vulkan loader and a hardware or software adapter.
`libvulkan1` and `mesa-vulkan-drivers` provide the CI software path.
macOS uses Metal. Windows uses an available wgpu backend.
Offscreen tests need an adapter but do not need a visible display.
Live smokes need a usable window-system session as well.

For private-path and trusted-decoder changes, repeat focused tests under
umask `002`. Fixtures must create private roots explicitly rather than inherit
ambient permissions: `kettle_test_support::private_tempdir`,
`create_private_dir_all` and `write_private_file` do. Existing unrelated
directories must keep their modes.

A test that writes a program and then runs it creates it with
`kettle_test_support::write_executable_fixture` or `copy_executable_fixture`.
Otherwise a child that another test thread forks can hold the file open for
writing until it execs, and Linux refuses to run it (`ETXTBSY`).

`staged_replacement_and_discard_remove_reservations_in_a_writable_parent` creates
an explicitly mode-0775 export parent and checks that replacement and discarded
exports leave only the destination. Unix cleanup removes the identity-matching
empty reservation through the held selected-parent descriptor when private-parent
verification is unavailable. The `screenshot_demo_tests` destination fixtures
are explicitly mode 0600 on Unix; their parents keep their created permissions.
Session loading and restore-recovery fixtures also set mode 0600 explicitly,
so they exercise recovery rather than the trusted reader's writable-file refusal.
The macOS `private_creation_has_no_inherited_acl_before_first_hardening` fixture
sets its searchable private-state parent to mode 0755 before seeding its ACL.
Repeat these tests under both umask `022` and `002`.

`kettle-state`'s Windows-only
`private_directory_creation_uses_a_protected_current_user_dacl` checks both
levels of a newly created directory tree through `READ_CONTROL` handles,
verifies the current-user owner and protected full-access DACL, and creates
child directories and files. Read-only verification must query the held
directory rather than use the file-only `ReOpenFile` ACL-mutation path.
`a_legacy_file_granting_only_modify_is_hardened` gives a file one protected
Modify entry, confirms that the owner is then granted `WRITE_DAC` and refused
`WRITE_OWNER`, and requires `open_existing_private_file` to harden and return
it. The Administrators-owned cases of
`the_hardening_plan_follows_owner_and_dacl` run only when the token's default
owner is Administrators; otherwise the test says so and stops there. No test
performs the owner migration itself: it needs a file owned by Administrators,
with a DACL that is already exact, opened by a token whose default owner is
not Administrators. The exclusive hardening handle is classified again, and
`a_plan_needing_more_than_the_handle_holds_is_refused_as_busy` pins that a
plan needing `WRITE_OWNER` on a handle opened without it is refused as
`ResourceBusy`; the replacement between the two opens that leads there is not
raced in a test.
`staged_replacement_preserves_open_destination_handles` checks atomic
replacement while an existing reader retains the old bytes. The renderer's
`offscreen_screenshot_replaces_an_open_file_in_the_system_temp_directory`
exercises the same open-tempfile destination used by `bell_visual`,
`menu_visual`, and `scrollbar_visual`, without needing a GPU. These tests run
in the existing `windows-latest` workspace test job; a pass on Unix does not
verify the Windows `FileRenameInfoEx` replacement semantics.

`kettle-state`'s `trusted_leaf_follow_` tests cover relative config and Lua
dotfile targets, writable link parents, link loops, and the link/component
budgets. Run these on Unix and Windows; the Windows junction-chain test also
checks a junction replaceable through an Everyone-writable parent. File-symlink
tests report a skip when Windows does not grant the required privilege; the
junction test still runs without that privilege. The supplementary-group query
test simulates 257 groups without changing the process credentials.

On Unix, `kettle-state`'s `private_file_apis_follow_the_users_own_directory_link`
reads and writes private files through a symlinked `~/.config/kettle`, absolute
and relative. `private_helpers_refuse_unsafe_targets_of_the_users_directory_link`
refuses such a link to a file, through a second link, behind a group-writable
directory, stepping back out of one with `..`, or with two names;
`private_helpers_reject_untrusted_symlink_ancestors_before_mutating` refuses one
in a group-writable directory.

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
  the account's registry, as before; the variable moves only the directory
  the OS names.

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
