# Deferred audit work

Open work a contributor should know about. Each entry names the gap, why it is
deferred, and what closes it.

## Security and boundaries

- **D-Bus maintenance notices.** The product graph accepts the informational
  unmaintained notices RUSTSEC-2026-0370/0371/0372 for `zvariant`,
  `zvariant_derive` and `zbus_names`, which zbus 5 pulls in.
  `scripts/check-dbus-scope.py` guards their exact reverse graph and registry
  sources; `cargo audit --deny warnings` stays enforced for every other notice,
  and the vendor-validation and fuzz graphs have no waiver. zbus 6 drops the
  three crates, but `accesskit_unix` and `atspi` still require zbus 5, so moving
  Kettle's own zbus alone would ship both majors and keep the crates. Close
  when an `accesskit_unix` release builds on zbus 6: move it and Kettle's zbus
  together (porting `dbus_bound` to zbus 6's transport), then remove the three
  audit ignores and `scripts/check-dbus-scope.py`.
- **Upstream `lru` advisory.** `Cargo.lock` pins `lru 0.16.4` through
  `glyphon 0.12.0`, and `audit.yml` and `just audit` ignore RUSTSEC-2026-0253.
  The glyphon path does not call the affected `pop()`, and a fork would add
  supply-chain surface. Close #207 when glyphon accepts `lru >=0.18.2`, and
  remove the audit ignores and `scripts/check-lru-scope.py` together.
- **Mermaid renderer family held at 0.9.4.** `kettle-media-render` pins merman
  0.9.4 from upstream's `release/0.9.x` line, which takes compatible and
  security fixes. Later releases drop the Presentation and host-theme API that
  Kettle's diagram colors use, move the semantic JSON the label contrast check
  reads behind a feature the dependency contract does not admit, and roughly
  double merman-render. 0.9.4's resource policy already refuses deep nesting
  with `RenderResource`, behind the worker's deadline, watchdog and CPU and
  address-space limits. Close by moving the family to a reviewed 0.12 or later
  release, with its license notices and
  `crates/kettle-media-render/tests/dependency_contract.rs`.
- **`skrifa` held at 0.49 with resvg/usvg 0.50 and hayro 0.9.** Kettle pins
  `skrifa` to the version usvg builds
  (`crates/kettle-media-render/tests/dependency_contract.rs`), and
  `hayro-font` uses the same one. `skrifa` 0.50 needs resvg/usvg 0.51 and
  hayro 0.10 together. resvg 0.51 renders filters with a new crate, replaces
  fontdb lookup with a `FontResolver` trait and bounds unfiltered layers to
  their visible area, so the SVG admission that mirrors resvg's allocation
  geometry needs a port and a fresh audit. Close by moving resvg, usvg,
  `skrifa` and hayro together after that audit.
- **`setsid()` descendants on macOS.** macOS has no child subreaper, so
  `kettle exec` and the in-process MCP `kettle_run` path cannot adopt
  descendants that leave the PTY session, and a timeout or cancellation can
  leave them running. Linux runs each MCP command under a supervising
  `kettle exec` child whose subreaper stops escaped descendants
  (`crates/kettle/src/exec_supervisor.rs`, tested in
  `crates/kettle/tests/mcp_supervisor.rs`). On every platform a normal exit
  deliberately leaves detached daemons running.

  No mechanism available to an unprivileged app gives reliable ownership
  without changing what the command may do. kqueue fork events and parent
  links race the scheduler; inherited environment marks and descriptors can be
  dropped; responsible-process and coalition ids are not per command without
  private API or privilege; new audit sessions need root; `ptrace` cannot
  follow forks. Two routes remain:

  - The Endpoint Security descendants client (macOS 27 and later) needs the
    restricted `com.apple.developer.endpoint-security.client` entitlement,
    which Kettle does not hold, and leaves macOS 11 to 26 uncovered.
  - A per-command Seatbelt profile that denies `mach-lookup` of a
    per-command name is inherited and cannot be dropped, and `sandbox_check`
    finds its members. But inside it every command that applies its own
    Seatbelt profile fails, including `sandbox-exec`, a nested `kettle exec`
    and the media worker's confinement, and `exec` of a set-user-id binary
    (`sudo`, `ps`, `top`) fails with `EPERM`. Shipping it, even as an opt-in,
    is a maintainer decision on that trade-off. Teardown would still be a
    scan, stop and rescan loop.

  Close with native macOS timeout, cancellation and concurrent-command
  isolation tests, including a fixture that double-forks and calls `setsid()`
  at once.
- **D-Bus messages sized before they are read, on the accessibility
  connections.** `zbus` resizes its receive buffer to a message's declared
  length (up to 128 MiB) before reading the body, and any peer on a bus can
  address a message to a connection's unique name. The connections Kettle opens
  itself read through `crates/kettle-ui/src/dbus_bound.rs`, which drops a
  message longer than 64 KiB after reading its header. The session-bus and
  accessibility-bus connections that `accesskit_unix` opens for the
  screen-reader tree use zbus's own transport, so Kettle cannot bound them
  without vendoring `accesskit_unix` or zbus. Close when zbus reads against a
  configurable limit and `accesskit_unix` uses it, or when `accesskit_unix`
  accepts a caller's connection.
- **Paths and commands in log lines.** Many log calls outside tests print a
  path with `.display()`, and the trusted-directory and private-file errors
  from `kettle-state` name the directory they refused; a path under the home
  directory carries the account name. Five calls print a command: the
  configured `custom-url-handler` when it fails to start or cannot be reaped
  (`app/links.rs`, `app/system_opener.rs`), the argv of a shell tab that fails
  to open (`app/actions.rs`), and, at `info`, the command an agent sends
  through `run_command` (`app/ctl.rs`). Logs go to stderr, where a service
  manager or a pasted bug report can keep them. Deferred because there is no
  shared path form for logs (`abbreviate_home` serves tab titles), and the
  choice between `~`, the file name and an opt-in full path belongs to one
  change across every crate. Close with one shared helper, those calls and the
  `kettle-state` error texts moved to it, the five command lines reduced to a
  fixed reason or a byte count, and a test per crate that captures the log and
  finds neither a home directory nor a command in it.
- **Windows metadata-only handles survive legacy hardening.**
  `open_existing_private_file` in `crates/kettle-state/src/private.rs`
  hardens a broad legacy file while holding it with no sharing, which refuses
  the open while any handle with data or delete access survives. Windows does
  not apply sharing to a handle holding only `READ_CONTROL`, `WRITE_DAC` or
  `WRITE_OWNER`, so a principal the old DACL granted one of those can keep
  such a handle across the rewrite and change the permissions afterwards. No
  user-mode call revokes another process's handle. Close with a hardening path
  that does not rely on the sharing check, such as copying the data into a new
  private file and replacing the original through a held handle, with a
  Windows test that keeps a `WRITE_DAC`-only handle open across the call.
- **`scripts/install.ps1` deduplication and shipped test/fault-injection seams.**
  The Windows installer duplicates C# and PowerShell helpers and
  ships `$IntegrationTestRoot` and `KETTLE_INSTALLER_*` hooks. Deferred because
  a full rewrite should land in its own Windows-tested change. Close by merging
  the duplicated C#/PowerShell helpers and removing or stripping those hooks
  from the packaged script.

## Terminal and protocol

- **Extractor policy hooks for the streaming control kernel.** Exec/MCP and
  session logs share `kettle-vt::control` and its stripper. `Extractor` and
  `PrivateOutputFilter` keep their own bulk scanners: C1 refusal, high-byte
  escape prefixes, private non-ST ESC handling and recovery after an over-cap
  bulk run differ from the stripper, and the private recovery boundary depends
  on feed chunking, so a byte-only replacement would change output. Close with
  run-aware policy hooks and a frozen extractor oracle comparing emitted chunks
  exactly across the existing vectors, edge splits and random bytes.
- **`kettle exec` JSON exit event after a late stop.** Once the final `Finish`
  event is queued, a timeout or cancellation can still pick a stop status while
  the blocking final write is in progress (`WorkerOutput` in
  `crates/kettle/src/exec.rs`), so the exit event can report the child's status
  while the process returns 124, 130 or 74. A blocking `write` to an inherited
  stdout cannot be cancelled portably: non-blocking mode is shared with every
  holder of the pipe, and reopening it as a separate description works only on
  Linux. A characterization test keeps the current behavior. Close with a
  cancellable writer on a descriptor Kettle owns and a JSON regression in which
  the event and the returned status agree under a blocked stdout.
- **Activation claimed just before its confirmation times out.** A running
  window can claim a launch's request just as the launcher's five-second wait
  ends; the launcher then opens standalone, so two windows appear
  (`crates/kettle-ui/src/activation_server.rs`,
  `crates/kettle-ctl/src/activation.rs`). An "in progress" reply would fix new
  launchers, but installed launchers cannot decode it. This needs a protocol
  decision: acknowledge the claim at once and give up the completion
  guarantee, or accept a rare duplicate window from old launchers. A
  characterization test keeps the current behavior.

## Performance

- **Menu-hover redraws still read placement grids.**
  `crates/kettle-ui/src/app/redraw.rs` collects Kitty placeholder and relative
  placements before deciding to reuse pane snapshots, so a menu highlight with
  virtual placements visible takes the terminal lock and scans the grid again.
  Deferred until a profile shows the cost; the fix caches placement projections
  with the snapshot generation.
- **Synchronous X11 pointer queries during tab drags.**
  `crates/kettle-ui/src/app/windowing.rs` queries the pointer with a blocking
  X11 round trip on the event loop while a tab is dragged, which a
  high-latency forwarded X connection turns into stalls. Local X servers answer
  within the 16 ms tick. The fix needs an asynchronous query on a dedicated
  connection.
- **PTY worker consolidation.** `crates/kettle-core/src/term.rs` uses a parser
  thread plus a blocking read pump per pane. Queues are bounded and buffers
  recycled, and the split keeps DEC 2026 deadlines safe from blocked reads.
  Close with large-pane-count measurements that justify the design, or a
  shared or async reader that keeps deadlines, per-pane backpressure, Unix
  portability and ConPTY teardown.
- **Font sharing and lazy loading.** Each renderer owns a `FontSystem`
  (`crates/kettle-render/src/lib.rs`); `crates/kettle-ui/src/font_preload.rs`
  preloads the first window's fonts. Close after profiling shows whether
  sharing or lazy loading is worthwhile.
- **Search traversal off the event loop.** `crates/kettle-ui/src/app/search.rs`
  advances retained-history searches in bounded slices after an idle deadline.
  Close with evidence that the slices meet latency goals, or a worker that
  snapshots safely, releases terminal locks before UI work and rejects stale
  results, keeping the core text, cell and haystack budgets and the projection
  cap.

## Testing

- **Two macOS benchmark harness gaps.** `scripts/perf/macos-compare.sh` loses
  its cleanup path when AppleScript times out after creating a window for an
  already-running app, and `scripts/perf/macos-standing/latency-probe.swift`
  checks focus only between samples, so a focus round trip during one passes.
  Both affect only manual benchmark runs. Close with a per-launch window
  identity recorded before the AppleScript reply, and an activation observer
  around each sample.
- **App testability.** Event handlers under `crates/kettle-ui/src/app/` still
  act on `App` and `WindowState` directly, and many guards read source text.
  Close by returning typed outcomes from the input, frame and lifecycle
  handlers, and replacing source-text guards with behavioral tests where an
  outcome makes them observable.
- **macOS search speech.** Spoken search-result and caret feedback has not
  been observed with VoiceOver.

## Platform

- **Native clipboard acquisition can exceed paste bounds.** macOS and Windows
  ask the clipboard on a worker thread that the window stops waiting for after
  two seconds (`crates/kettle-ui/src/clipboard.rs`); on macOS the answer to a
  paste the user asked for is still taken for a minute after that, since the
  system may be waiting for the user to allow it. That bounds the wait, not
  the memory:

  - On macOS, AppKit fetches a whole flavor before any size check
    (`vendor/arboard-3.6.1/src/platform/osx.rs`), and no AppKit call gives a
    flavor's size without fetching it. The pasteboard's own cap, just under
    256 MiB, is the only bound. Images arrive as the whole TIFF flavor and
    decode under the `image` crate's defaults, not the Linux reader's limits.
  - On Windows, `GetClipboardData` copies the whole object before the
    vendored reader can size it (`vendor/arboard-3.6.1/src/platform/windows.rs`),
    for text, images and file lists alike.
  - An owner that never answers holds the worker, so every clipboard request
    returns `Timeout` until it answers or exits. On Windows the stalled thread
    also keeps the clipboard open for other programs.

  Bounding memory needs the read in a helper process with a memory cap (a
  footprint limit on macOS, a job object on Windows). On macOS that changes
  which process the system sees reading the clipboard, so it needs a live
  check of paste permission: with Kettle's paste permission set to ask, copy
  text in another app, press Command-V in Kettle, and note whether an alert
  appears and whether an answer after five seconds pastes. Close with native
  tests that prove a bounded footprint without reordering OSC 52: an oversized
  string and image on a private named pasteboard on macOS, and a
  second-process owner of a large `CF_UNICODETEXT` and `CF_DIBV5` on Windows
  CI.
- **Windows MCP stdout progress.** `crates/kettle/src/mcp.rs` uses a blocking
  writer on Windows. A slow reader can make progress without a write returning
  before the 30-second stall limit, so the server can misclassify it as
  stalled. Close with a nonblocking or cancellable writer and native Windows
  tests for a one-byte slow reader and an unread pipe.
- **Non-sRGB GPU swapchain rendering mismatch.** The `quad`, `outline`,
  `rounded_surface`, `starfield`, and `imgpipe` pipelines assume an sRGB
  swapchain, so non-sRGB GPU swapchains render with mismatched color encoding.
  Deferred because almost all supported GPUs expose an sRGB swapchain. Close by
  branching on `is_srgb` or rendering via an `Rgba8UnormSrgb` intermediate
  target.
