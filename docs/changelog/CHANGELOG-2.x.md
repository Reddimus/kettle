This archive is condensed to user-visible changes; for the full original notes, run `git show 2c484f7c28860a870e29964d0bd50adf6bf71ecd:docs/changelog/CHANGELOG-2.x.md`.

## [2.56.0] — 2026-08-09

### Security

- Another local user can no longer swap in your implicit config. The default
  and named-profile configs are loaded only when their folders and file are
  yours (owner, permissions, link count, macOS ACLs and Windows access masks are
  checked); a dotfile-manager symlink is followed only if the link itself is
  owned by you or root and has one link. Live reload uses the same rules and
  keeps the last good settings on refusal. An automatically loaded `init.lua`
  gets the same checks, and both Lua paths read once under the 4 MiB cap.
  `--config FILE` and `--lua-script FILE` stay explicit trust. (#188)

### Fixed

- Live config reload now says when it can't watch the config (a failed
  registration, or an exhausted inotify budget) instead of silently watching
  nothing; the remote-command watcher reports the same way. (#187)
- Crash reports are written again on machines where `<cache>/kettle` was left
  group-writable (`0775`) by an earlier run; Kettle repairs it. (#187)

## [2.55.0] — 2026-08-09

### Added

- `kettle mcp` serves MCP clients without the `initialize` handshake (MCP
  2026-07-28) as well as older ones, implements `server/discover`, and names
  the versions it speaks when it refuses one. (#183)

### Fixed

- The confirm bar (close, quit and keybind-reassign prompts) showed
  `[  Clos…`; the last button is whole and clickable again. (#164)
- With `tab-bar-position = left` or `right`, title editing showed no text or
  caret while Enter still committed it. (#165)
- Opening or closing a title edit resizes the panes, and resizes are coalesced
  to one per frame, so a pair of actions no longer sends two `SIGWINCH`s.
  (#168, #170)
- A confirmed paste or committed title edit goes to the pane it was opened
  over; if that pane closes, the prompt is dismissed instead. (#172, #175)
- On a `002` umask (the Debian and Ubuntu default), Kettle created
  `$XDG_RUNTIME_DIR/kettle` and `~/.config/kettle` as `0775` and then refused
  them, silently disabling single-instance activation, the remote-command
  watcher and the update-check throttle. Every Kettle directory is now created
  or repaired as `0700`, and the refusal names the `chmod` to run. (#180)
- Kettle no longer narrows a folder to `0700` just because it is named
  `kettle` (such as `~/Repos/kettle` holding a `--config` file); only its own
  folders under XDG bases, `~/.config`, `~/.local/state` or the temp root. It
  suggests `chmod 700` only for those. (#181)
- `--list-actions` lists every accepted alias, including `page_up`,
  `move_pane_left`, `bell_off` and `switch_to_tab_N`. (#177)

### Performance

- Panes without kitty images no longer scan their whole grid every frame
  (127 µs per pane on a 300x80 grid). (#176)

### Docs

- `docs/RELEASING.md` documents the release flow and its tag-signature
  requirement. The Nix flake stays without Intel Macs, which nixpkgs 26.11
  dropped; they use the universal binary or a source build. (#167)

## [2.54.0] — 2026-08-08

Fixes from a full-repository audit; the ledger is in
`docs/AUDIT-2026-08-07-FULL.md`.

### Fixed

- A Linux update killed partway through could not be recovered by its own
  recovery code; it now can, and backups are recorded before they appear.
- Shell integration no longer breaks the prompts it hooks: zsh works without
  `PROMPT_SUBST` and keeps existing `precmd`/`preexec` hooks; PowerShell keeps
  `$?` (failed commands showed a success prompt under starship) and any
  existing Enter binding; bash OSC 7 works on macOS bash 3.2.
- PowerShell reported failed commands as successful (`OSC 133;D;0`) when the
  prompt ran native commands, which misled notifications, `command_finished`
  and `run_command`. Both exit indicators are read first, and
  `$LASTEXITCODE` is restored.
- Terminal replies such as mouse reports can no longer land inside a bracketed
  paste.
- Broadcast encodes keys for each pane's own mode, sends key releases to every
  window, drops files on every window, and formats dropped paths for each
  pane's shell (a WSL pane gets a WSL path).
- macOS translucency no longer darkens edges. `background-darkness` works over
  a wallpaper and on reload, per-pane OSC 11 backgrounds no longer compound
  window opacity, and `minimum-contrast` measures against the real background.
- Glyphs no longer go permanently blank once the glyph atlas fills.
- `kettle exec` output, MCP capture and the plain-text session log now agree on
  where escape sequences end: CAN/SUB cancels a sequence, OSC payloads (window
  titles) stay out of the log, and UTF-8 is never split.
- Like OpenSSH, the first option wins: `ssh -l bob alice@h` is shown and
  reconnected as `bob`.
- Settings number rows no longer snap an out-of-range value on the first
  arrow press, and a rebind that can't be saved says so.
- `run_command` sets `output_truncated` when the 10,000-line cap drops output.

### Added

- `scripts/perf/macos-compare.sh` (`just macos-perf`) ranks Kettle against
  installed macOS terminals on startup, output floods, memory and idle CPU.
- `just shell-integration-check` runs the shell-integration snippets in real
  shells, including zsh with no options and macOS bash 3.2.

## [2.53.0] — 2026-08-07

### Added

- macOS keyboard defaults: Cmd shortcuts for copy, paste, tabs, windows,
  search, clearing scrollback, the command palette, Settings, font size,
  prompt jumps and tab selection, alongside the Ctrl+Shift keys. `Cmd+W`
  closes the tab and `Shift+Cmd+D` the split, as in Terminal, and `Cmd+K`
  clears scrollback. Option+arrows reach the program for word motion; pane
  focus moves with Ctrl+Cmd+arrows.
- `macos-option-as-alt = none|left|right|both` picks which Option key acts as
  Alt/Meta. The default `none` matches macOS, so Option types `å`, `é` and `—`
  again.

### Changed

- macOS: `Cmd+G` and `Cmd+Shift+G` are left for the system's Find Next and
  Previous; broadcast moved to Ctrl+Cmd+B.

### Fixed

- Update package extraction accepts macOS temporary folders
  (`/var/folders/...`) and refuses a pre-planted extraction folder.
- Very large high-DPI windows use the GPU's full texture limit instead of
  8192, so their right and bottom edges draw.
- The control socket's short fallback path is checked against the macOS/BSD
  socket path limit.

### Security

- Control sockets refuse a folder you don't own, unless it is a root-owned
  sticky shared folder such as `/tmp`.
- `event-listener` moved past RUSTSEC-2026-0221.

## [2.52.0] — 2026-08-06

### Changed

- Windows: with a near-black background (within 24 levels of black on every
  channel), the window appears at once instead of after the renderer starts:
  about 205–227 ms, down from 1068 ms. Other backgrounds still wait for the
  first frame, to avoid a flash.

### Added

- `RUST_LOG=info` logs renderer and startup phase timings.

## [2.51.0] — 2026-08-05

### Added

- Drag a pane by its titlebar to another place in its tab. The target pane
  shows which half the drop will take; Esc, opening an overlay or losing focus
  cancels. A titlebar press now focuses, and the release chooses between
  renaming and moving.

### Changed

- Windows benchmark harness: `-AllowForeignTerminalInstances` (smoke runs
  only) and `-AllowUnbalanced`, plus fixes to terminal-list parsing,
  foreground acquisition and readiness polling.

## [2.50.0] — 2026-08-05

### Added

- `move_split:{up,down,left,right}` moves the focused pane next to its
  neighbour in that direction, closing the gap it leaves.

### Fixed

- The benchmark harness accepts renderers whose colours are a few levels off,
  and works with WezTerm 20240203.

## [2.49.0] — 2026-08-05

### Fixed

- A named broadcast group reaches every window, for typing and pasting, and
  the paste-protection prompt checks every window the broadcast reaches. `tab`
  and `all` stay window-local.
- `kettle exec` could lose a short command's output, and `--record` could
  write a trace with only its header.

## [2.48.0] — 2026-08-05

### Added

- `lua-sandbox = restricted`, below `safe`: `kettle.send_text` and
  `kettle.exec_action` are refused, so a plugin can watch, notify and restyle
  but can't type into your shell. `safe` stays the default and guards against
  careless plugins, not hostile ones (`SECURITY.md` says so).

### Changed

- The broadcast key is a toggle. `broadcast-default` picks what it turns on:
  `group` (default, the active tab), `all` (the window) or `off` (disabled).
- These keys now take effect: `split-to-group` (a split joins its parent's
  group), `autoclean-groups` (drop a broadcast aimed at an empty group) and
  `always-split-with-profile` (a split repeats a `kettle -e` command).
- `rotate_cw` and `rotate_ccw` rotate the whole tab layout a quarter turn; the
  two directions undo each other, zoom is dropped first, and panes are resized.
- `move_tab_left` and `move_tab_right` wrap at the ends and are saved. Mouse
  drags still stop at the ends.
- `split-auto` (`Ctrl+Shift+A`) splits along the pane's longer side.
- The session is saved when a `cd`, divider drag or tab rename has made it
  stale, and isn't rewritten when nothing changed.
- The starfield background costs far less GPU time.

### Fixed

- `equalize-splits` works with more than 20 panes, keyboard resize no longer
  grows a tiny pane, and restored layouts keep their ratios; panes keep a
  minimum size in pixels instead.
- A session file replaced with different content of the same size is
  corrected.
- The keybind-conflict question inside Settings can be answered.
- A Lua callback that exhausts its instruction budget is retired for the
  session with one notification, instead of stalling every event; each
  callback has its own budget.
- Drag-to-reorder works on a vertical tab bar.
- Changing `scrollback` or `scrollback-bytes` applies to open panes, including
  decreases.
- Closing a window no longer erases the named layout (`--layout NAME`) it was
  opened from.
- Widening a pane, decreasing the font, closing a sibling split or un-zooming
  no longer throws away scrollback.
- Mouse mode 1000 no longer reports drags, and mode 1003 reports button-less
  motion, so hover works in Neovim, lazygit, btop and fzf.
- `Ctrl+Delete`, `Shift+Delete` and `Alt+Delete` keep their modifiers under
  the default `delete-binding = escape-sequence`.
- `Ctrl+Alt+<char>` sends Meta+Control for the whole control-character table
  (Emacs `C-M-f` works), and `Ctrl+Alt+[`, `]`, `_` and `Shift+P` no longer
  start an escape sequence.
- Confirming a close resizes the remaining panes.
- `kettle.bash` keeps `$?` for prompt segments after it.
- A minimized Windows window is no longer saved as a 160×120 stub.
- Dragging a tab moves it without reordering the others.
- Keybound actions no longer rewrite the session file each time, which froze
  the window while a scroll key was held.
- Translucent backgrounds no longer composite too bright, and translucent
  `--screenshot` and `ctl screenshot` images are correct.
- The benchmark harness no longer publishes the monitor's device path.

### Security

- The online installer's Ed25519 manifest check now has a test that fails if
  the check is removed.

## [2.47.0] — 2026-08-03

### Fixed

- A Linux self-update keeps track of files an earlier release installed and
  this one dropped, so uninstall still removes them.
- A rolled-back update removes the directories it created.
- `kettle exec` no longer emits invalid UTF-8 after a very long control
  string.
- All 148 CSS/X11 colour names work (`kettle --accent teal`, `orange`,
  `purple`); the original nine keep their values.
- `--check-config` lists `use-system-font` and `use_system_font` as one key.
- Reconnect and Re-attach keep the options that choose the endpoint
  (`ssh -p 2222 -J bastion -i key box`, `docker --context remote`,
  `kubectl -n prod`, `-c sidecar`, kubeconfig user and TLS flags), each
  single-quoted. When an option can't be reproduced safely
  (`-o ProxyCommand=…`, `-W`, `podman --remote`, a bearer token), the menu
  entry is left out instead.
- Option values are no longer mistaken for the host or container: combined
  short options (`ssh -vp 2222 box`, `ssh -luser box`,
  `kubectl exec -itc sidecar pod`), `kubectl exec --container`,
  `docker exec --env-file`, and `lxc-attach --name web`, `--name=web` and
  `-nweb`.
- `--` is read as each CLI reads it: `kubectl exec -f pod.yaml -- sh` no
  longer names `sh` as the container.
- Windows: an `ssh -i` path such as `C:\Program Files (x86)\...` keeps the
  Reconnect entry.
- `kettle-ctl` retires a connection after a timeout, cancellation or bad data
  instead of reading the old reply as the next one, and says the server may
  have run the request.
- One launcher click no longer opens two windows on a slow cold start.
- A reused process id no longer keeps a dead control server or a closed
  window's accent colour registered.
- Kitty images drawn over transparency are no longer darkened.
- Images past the 256th stored image still draw.
- `kettle mcp` no longer hangs when its client stops reading stdout.
- `install.json` with a version no installer would write is refused.
- `minimum-contrast` now applies to bold text under `bold-is-bright`.
- `background-darkness` was documented backwards: `0.0` is see-through and
  `1.0` fully covered, as in Terminator.

### Security

- A cwd reported by OSC 7 or OSC 9;9 is refused if it starts with two
  separators (a UNC path that could leak Windows credentials over SMB),
  contains a control character, or is too long.
- Windows: a directory where others can create files no longer counts as
  private.

## [2.46.0] — 2026-08-03

### Fixed

- `ask-before-closing` covers every close: the titlebar ✕, Alt+F4, the tab ✕
  and middle-clicking a tab.
- A confirmed close acts on what you clicked, even if tabs renumber or focus
  moves while the prompt waits; if the target is gone, nothing closes.
- The recording tail and `restore-session` no longer depend on how the window
  was closed.
- A pane title you set survives shell title updates and resets, and comes back
  after leaving ssh.
- `icon_bell` draws the bell in pane titlebars, cleared when you look at the
  pane.
- Lua URL handlers that return a URL open it, as `docs/examples/init.lua`
  documents. A handler that errors or declines falls through to Kettle, a bad
  pattern doesn't disable later handlers, and rewritten URLs are checked like
  the original.
- Background image settings ignore case (`background_image_mode = Tile`).
- `inactive_color_offset` dims unfocused text.
- `close-button-on-tab = false` also removes the hidden button's click area.
- The right-click menu adds Set Window Title, Split Auto and Zoom/Restore.

#### Terminator config import

- Sectioned Terminator files are read properly: `[global_config]`,
  `[keybindings]` and the default profile apply, `[layouts]` and other
  profiles don't, and section headers aren't reported as errors. Files without
  sections are Kettle's format, unchanged.
- `[keybindings]` imports (`new_tab = <Control><Shift>y`), and each imported
  binding replaces Kettle's default for that action. An empty accelerator
  disables the shortcut. Kettle's own `keybind =` stays additive.
- `group_all`, `group_tab_toggle` and `group_win_toggle` group panes instead
  of starting broadcast, grouping reaches every window, and
  `group_all_toggle` checks the pane you used it from.
- A malformed accelerator (`<>t`) binds nothing instead of the bare letter;
  GTK's `<Ctl>` works.
- Pango font descriptions split the style and size from the family
  (`DejaVu Sans Mono Bold 13`, `Regular`, and comma-separated family lists).
- `scrollback_lines` and `scrollback_infinite` work, with the boolean
  overriding the count.
- A colon-separated `palette` is no longer reported as malformed.
- One pair of quotes around a value is stripped
  (`background_color = "#1a1b26"`).
- A malformed section header stops settings applying until the next valid
  header.

#### Command line

- `--profile typo` no longer blocks `--list-profiles`, `--list-themes`,
  `--list-actions`, `--print-completions`, `--shell-integration` or
  `--check-update`. `--list-keybinds`, `--list-layouts`, `--list-ssh-hosts`
  and `--check-config` still refuse it.
- A `--layout NAME` launched with a command or folder override no longer
  overwrites the saved layout.
- Settings shows infinite scrollback as infinite, not `0`.

### Docs

- `docs/CONFIG.md` has a Syntax section: the `=` split, comments, `-`/`_`
  equivalence and quoting.

## [2.45.0] — 2026-08-01

### Fixed

- Recording retention deletes only files named exactly
  `kettle-session-<seconds>-<pid>-<counter>.cast`, and scans the folder in
  bounded memory.
- `cargo build -p kettle-core` builds on its own.
- Windows: a `PATHEXT` ending in `;` or holding non-ASCII entries no longer
  crashes Kettle, and extensions are appended (`foo.bar.EXE`) instead of
  replacing part of the name.
- Unix: looking up the login shell and home folder is thread-safe and handles
  missing fields; an empty shell means the default shell.
- Windows: expanding `REG_EXPAND_SZ` environment values no longer reads past
  the buffer, and falls back to the unexpanded text on failure.
- `kettle exec` reports a signal death as `128 + signal` (`143` for SIGTERM,
  `137` for SIGKILL, `130` for SIGINT).
- Windows: killing a child reported success and failure backwards; `kettle exec`
  now says when a child could not be terminated.
- A pane that fails to open no longer leaves its shell running.

## [2.44.0] — 2026-08-01

### Security

- Windows: Kettle no longer loads `conpty.dll` by bare name, which let a
  planted DLL in the working folder run inside Kettle.
- Unix: closing a pane no longer runs a half-typed command.
- Windows: pending updates carry the signed manifest and signature and are
  fully re-verified before install; equal-version and downgrade installs are
  refused.
- The control plane times out idle and slow clients, and checks the peer's
  user (Unix UID; Windows pipe owner).
- `base64`'s `simd-unsafe` feature is turned off.

### Added

- `modify-other-keys = enter|off`. Xterm `modifyOtherKeys` now follows what the
  application requests (levels 0–2, reset by RIS and DECSTR); `enter`, the
  default, keeps the modified-Enter fallback before negotiation.

### Fixed

- `kettle exec` reports exit 74 when its stdout pipe closes, instead of dying
  from `SIGPIPE`.
- Logging goes to stderr, so it no longer corrupts `kettle exec` output.
- `kettle exec --timeout` and MCP cancellation stay enforceable while output
  drains: a stalled stdout returns the child's code (or 124), cancellation
  returns 130, and dropped output is reported on stderr.
- Releases verify their assets and publish themselves; v2.43.0 had to be
  published by hand.

## [2.43.0] — 2026-07-28

### Changed

- GPU backend choice is the same everywhere (window, screenshots,
  `--gpu-info`, recovery): Windows tries DX12 first and starts Vulkan only if
  DX12 is unavailable, macOS prefers Metal, Linux prefers Vulkan, with the
  Wayland GLES fallback kept.
- `gpu-backend` works without pinning a GPU, an explicit low or high power
  preference wins, software adapters can be pinned, and an unavailable backend
  falls back with a log line instead of stopping startup.
- Linux release binaries build on Ubuntu 22.04 and need glibc 2.35, matching
  the documented installer floor.
- New `--remote-send` writes use `send-text-json <JSON_STRING>` lines, which
  keep backslashes, newlines, NUL and command-like text exactly; plain
  `send-text` still works. The `remote.cmd` file is capped at 1 MiB and 1,024
  operations per batch and is at-most-once; use `kettle ctl` for
  acknowledged results.
- Vi mode uses the terminal engine's own vi cursor and selection.

### Fixed

- Rendering: surface timeouts and occlusion no longer count as painted
  frames; surface and renderer failures back off instead of looping;
  `Lost` surfaces are recreated alone; device recovery keeps each window's
  font scale, accent and pending screenshot; hidden windows stop repainting.
- DA1 advertises clipboard writes (`52`) only when `osc52` allows them and a
  clipboard exists, and follows config reloads. Headless `kettle exec` never
  advertises it.
- OSC 52 targets `p` and `s` use the Linux PRIMARY selection.
- An update interrupted by power loss no longer leaves the binary at mode
  `0600`, and Linux rollback restores the old executable reliably.
- A pane whose reader thread can't start closes cleanly, and Windows pane
  teardown no longer freezes on `ClosePseudoConsole`.
- Moving between monitors with different DPI reflows the grid once.
- PTY resizes carry the grid and exact pixel size together on every path.
- Agent `send_keys` matches the kitty keyboard protocol: `ctrl+shift+c` keeps
  Shift, `ctrl+space` adds no text, and `G` reports Shift+`g`.
- Unix `kettle exec` keeps answering terminal queries after piped stdin ends,
  sending the configured EOF character only when the terminal is in canonical
  mode.
- Windows: a child that stops reading input no longer blocks protocol replies,
  timeouts or pane close.
- `kettle exec --timeout` works when the stdout reader stalls while the child
  is still running.
- Pasted screenshots enforce the 256 MiB limit on the final PNG and clean up
  safely.
- Windows private files (state, locks, recordings, logs, screenshots, crash
  reports) get a current-user-only ACL when created, refuse reparse points,
  and are replaced atomically.
- The Windows installer and uninstaller accept only a dedicated `kettle`
  prefix, never remove anything outside the managed tree, install
  transactionally with rollback and crash recovery, require a fixed local
  volume, and keep PowerShell profile encoding and attributes. A pending update
  no longer blocks uninstall.
- Windows pending updates are bound to every staged file and helper by size
  and SHA-256; updates from v2.36.0 on must include the package manifest.
- Typing and protocol replies go through a bounded per-pane writer, so replies
  aren't stuck behind a big paste. Pastes over 4 MiB are refused visibly
  instead of truncated.
- Lua side effects run in order from one queue (1,024 commands, 8 MiB of
  `send_text`), return whether they were queued, and a send stays with the pane
  it targeted. Registries accept only the nine events Kettle emits, with size
  limits.
- Prompt marks (OSC 133) and inline images survive scrollback eviction,
  limit changes, reset and reflow without pointing at the wrong rows.
- Sixel, kitty and iTerm2 images follow the active screen: modes 47, 1047 and
  1049 keep or clear alternate-screen images as xterm does, ED 2 clears only
  the active screen, and RIS clears both.
- Synchronized updates (DEC 2026) keep text and images in wire order.
- Images move with partial scroll regions (DECSTBM) and are cropped at the
  margins; column reflow clears regular placements but keeps kitty
  placeholders.
- Images are clipped to the pane, never drawing over padding, titlebars or
  other panes.
- Bottom pane titlebars no longer shift or clip the grid.
- Session restore is checked before anything opens: at most 16 windows, 256
  panes and 32 Mi pixels per window, with geometry clamped to the monitors.
- Kitty graphics delete supports every selector, with lowercase keeping data
  and uppercase freeing it, and placements honour source crop, cell size,
  pixel offsets, one-axis sizing and `C=1`.
- Linux self-update verifies and extracts from one in-memory archive.
- Nix: the flake has a lock file; Linux packages load Xcursor and XInput2 and
  install the desktop entry, icons, man page and shell integration; Darwin
  outputs drop Linux-only fixups.
- Homebrew's macOS install places the bundled docs correctly.

### Security

- Release signing refuses a key that doesn't match the shipped trust root.
- The Linux one-line installer bounds every download, requires the Ed25519
  signature for modern releases, checks the archive before extracting only
  regular files and folders, and refuses legacy releases without a matching
  checksum.
- Release archives are validated by one bounded extractor; release builds use
  pinned images, an exact toolchain and `--locked`, and publishing is split
  from signing.
- `wayland-scanner` and `quick-xml` updated past the RustSec advisories.

### Performance

- Hovering the right-click menu reuses the pane snapshots instead of
  re-preparing text.
- UI-only frames no longer lock every pane; tab activity and
  `scroll-on-output` use the reader's output counter.
- Remote-session detection runs on one bounded background scanner.
- Menu widths use display columns and cut at grapheme boundaries.

### Added

- A Windows performance harness comparing Kettle, Windows Terminal,
  Alacritty, WezTerm, Rio and Tabby, with release and smoke modes and
  sanitized public evidence.

## [2.42.0] — 2026-07-24

### Added

- Paste a screenshot into a pane: a bitmap on the clipboard (Win+Shift+S,
  Snipping Tool, Cmd+Shift+4, GNOME Screenshot) is saved as a PNG and its path
  pasted, with shell-aware quoting and WSL path translation. `paste-images`
  (also `paste-image`) is on by default; a copied file still wins.

  Pasted screenshots are owner-only files in a per-process folder (per-user
  Local App Data on Windows), limited in count and size, and deleted when
  Kettle exits; a crash's leftovers are cleaned on the next launch. A path in
  an old transcript won't resolve after Kettle closes.

## [2.41.0] — 2026-07-24

### Fixed

- Precision-touchpad and high-resolution-wheel scrolling work on Windows; the
  small steps used to round to nothing. Slow macOS and Wayland trackpad scrolls
  and `scroll-multiplier = 0.1` work too.
- Horizontal scrolling reaches programs as xterm buttons 6 and 7, and switches
  tabs over the tab bar.
- A read-only pane running a mouse-tracking program can still scroll its
  scrollback.
- Alternate scroll respects DEC mode 1007 (`CSI ?1007 l` turns it off).
- The control and agent wheel path is the same as a person's.

### Changed

- Tab switching, Ctrl+wheel zoom and menu scrolling move once per physical
  wheel notch, and Ctrl+wheel zoom no longer scrolls the pane mid-gesture.

### Added

- `send_mouse` accepts a fractional `wheel_delta`.

## [2.40.0] — 2026-07-23

### Fixed

- X11: a torn-off tab window no longer freezes mid-drag when the window
  manager ignores the move handoff.
- X11: dropping a torn window back on a tab bar docks reliably, and Esc
  cancels instead of docking. `KETTLE_TEAR_MANUAL_FOLLOW=1` forces the
  fallback for diagnosis.

### Changed

- The drop target shows an accent wash and border on every platform, with a
  3 px insertion marker.
- The dragged tab's ghost lifts and fades as you near the tear-off point.
- The pointer shows grab and grabbing cursors throughout a tab drag.

### Docs

- `CONTRIBUTING.md` describes the real release flow (`release.sh`, a PR, then
  `tag-release.sh`).

## [2.39.0] — 2026-07-23

### Security

- Windows control-plane connections are checked to come from the same user.
- Remote-session pane titles are sanitized for bidi and control characters
  like every other title.
- `ctl screenshot` refuses to overwrite an existing file or follow a planted
  symlink; screenshots and the remote-command file are owner-only.
- MCP rejects JSON nested deeper than 64 levels.
- The `curl | sh` installer no longer falls back to the same-origin checksum
  for v2.35.0 and later when the signed manifest can't be fetched.

### Fixed

- Windows: piped stdin works (`echo y | kettle update`), and `kettle.com`
  accepts `--new-process`.
- State and lock waits are bounded, and a staged temp file no longer leaks.
- Zoom and font size stay in sync, ANSI stripping across chunks is fixed, and
  vi-mode selections stay valid after reflow.
- A symlinked config file (GNU Stow, chezmoi, `ln -s`) loads again.

### Changed

- Overlays (right-click menu, Settings, search) no longer reshape their text
  on every redraw.
- Ten config keys that parsed but did nothing were removed or made to work;
  unknown keys still only warn.

## [2.38.2] — 2026-07-23

### Fixed

- Pane titlebars, the resize chip and hint labels use font fallback, so emoji
  and symbols (an agent's status glyph, `agent-badge`, the `icon-bell` bell)
  draw instead of a box.
- Turning ligatures off no longer turns off font fallback for terminal text.

## [2.38.1] — 2026-07-22

### Fixed

- Linux self-updates keep the 256x256 PNG launcher icon instead of switching
  to the SVG.

## [2.38.0] — 2026-07-22

### Added

- Search (`Ctrl+Shift+F`) has a Terminator-style bottom bar: Previous, Next,
  Wrap, case mode (Smart, Match, Ignore), Invert and Close. Wrap, case and
  invert are saved and also on a new Settings → Search page; queries are
  remembered per pane. Enter and Shift+Enter follow the configured direction;
  F3 and Shift+F3 are always Next and Previous.
- The control server and MCP add `dispatch_ui_key` for overlays (never typing
  into the pane), and `ui_geometry` reports the search bar.

### Changed

- Search patterns use strict Rust regex syntax (up to 4096 bytes); invalid
  patterns are reported, and very large ones say **Pattern too complex**.
- Search scans nearby lines first, then the rest in bounded steps, showing
  **Results limited** when it hits a limit, and keeps up with continuous
  output.

### Fixed

- Matches in scrollback and in soft-wrapped lines are highlighted and
  navigated correctly, including combining marks, emoji and wide characters.
  Closing search keeps the selected match in view.

## [2.37.0] — 2026-07-22

### Added

- Session recording works in every build: `--record PATH`,
  `--record-dir DIR`, `--record-raw-input`, the `KETTLE_RECORD*` variables,
  and config keys `record = off|on`, `record-dir` (default
  `<config-dir>/recordings`) and `record-raw-input = off|on`. Off by default;
  keystrokes are redacted unless raw input is on, which shows `[REC RAW]` in
  the title. Privacy limits stay (`0600`/`0700` files, no symlinks, 512 MiB per
  file, 50 files, 5 GiB, `[REC]` in the title). See
  [docs/RECORDING.md](../RECORDING.md).
- Installs with recording on update normally; the `local-dev-record` channel
  is retired.
- `update-check-interval-hours` (default 24, at least 1), and an hourly
  re-check in long-running sessions. Settings has an **Update check (hours)**
  field.

### Changed

- Automatic updates are on by default (`update-policy = auto`): a daily check
  installs signed releases (in place on Linux, staged on Windows until every
  window closes). The first automatic install explains how to opt out
  (`update-policy = off`; `notify` shows a banner only). The first launch makes
  no network request, and `KETTLE_PACKAGED` builds opt out.
- `just install-local-dev-record` is now `just install-recording`.

## [2.36.6] — 2026-07-22

### Fixed

- Tabs divide the full bar width, so with two tabs the boundary lines up with
  a centred split; only the last tab shrinks for the buttons.

## [2.36.5] — 2026-07-21

### Added

- Pasting a file copied in the file manager types its path (several files
  paste as space-separated paths), quoted for the pane's shell (POSIX,
  PowerShell or `cmd`) and translated for WSL panes. Drag-and-drop shares the
  quoting. `paste-files` (on by default) controls it.

### Fixed

- A typo saved into a live-reloaded config shows a desktop notification
  listing the ignored lines, once per change.
- A stray `C` and stale text while running Claude Code: a raw `0x9c` byte
  inside a UTF-8 character in a title no longer ends the control string.

## [2.36.4] — 2026-07-16

### Fixed

- Focused Wayland windows with recording on go idle instead of redrawing
  constantly, and Linux remote-session detection reads only Kettle's own
  process trees.

## [2.36.3] — 2026-07-16

### Fixed

- Tearing a tab into a second window no longer disconnects Kettle on Wayland:
  config reload reacts only to real changes and loads once for all windows,
  keeping each window's font zoom.

## [2.36.2] — 2026-07-16

### Fixed

- Window presence records are owner-only (`0600` in a `0700` folder), capped
  at 4 KiB and strictly validated.

## [2.36.1] — 2026-07-15

### Fixed

- Launching Kettle again from the desktop opens a new window in the running
  process instead of a second process; if that handoff fails, a separate
  process opens. Command-line launches stay separate, and `--new-process`
  forces it.
- Wayland frame presentation follows winit's lifecycle, and live screenshots
  no longer block the UI thread.
- Wayland disconnects and event-loop stalls write private, bounded diagnostics
  without terminal contents, command lines, environment values or paths.

### Changed

- Recording settings must match for a launch to join the running process;
  otherwise it opens its own.

## [2.36.0] — 2026-07-14

### Added

- The progressive kitty keyboard protocol: capability queries and CSI-u press,
  repeat and release for every key class, with alternate keys and associated
  text. Programs that don't ask keep xterm input. Flags are per screen.
- Input methods: IME composition draws at the terminal cursor and works in text
  overlays.
- Accessibility through AccessKit: the pane tree, titles, visible text, focus,
  read-only state and geometry, updated at most 10 times a second.
- Linux and Windows release archives carry a manifest of every file's size,
  SHA-256 and mode, checked before and after packaging.

### Fixed

- Control requests can't hang on a stalled peer.
- Windows: cancelling `kettle exec` ends the child's whole process tree.
- Shortcuts Kettle handles no longer leak kitty key releases to the program.
- Bottom input bars stay one line at narrow widths.
- A kitty keyboard mode-stack overflow no longer corrupts title state.

### Changed

- Release commits are signed.

## [2.35.0] — 2026-07-14

### Added

- `kettle update` updates official Windows and Linux installs. It checks a
  signed (Ed25519) manifest, the archive's size and SHA-256, safe extraction,
  installer ownership and a prefix lock, then replaces files atomically with a
  journal that rolls back an interrupted update. `--yes` skips the prompt,
  `--update` is an alias, and the automatic policy is `off|notify|auto`.
  Windows installs add a console launcher so `kettle` commands wait and return
  exit codes.
- Shortcuts Kettle doesn't bind reach programs: Kettle keeps `Ctrl+Shift+V`
  for paste, and other `V` combinations are encoded for the program.

### Changed

- Stable releases publish atomically from one signing job after the Windows,
  macOS, Linux x86_64 and Linux aarch64 packages finish, with an Ed25519-signed
  update manifest.
- The renderer moves to wgpu 30 with glyphon 0.12 and cosmic-text 0.19.

### Fixed

- Recording is bounded and private: a recording stops at 512 MiB and the title
  shows `[REC LIMIT]` or `[REC ERROR]`; managed folders keep at most 50 files or
  5 GiB of `kettle-session-*.cast`; symlinks are refused; and
  `kettle exec --record` exits 125 if it can't secure the file.
- Terminal graphics (control strings, kitty transmissions, images, animations,
  placements, GPU textures) have enforced per-resource and process-wide memory
  limits; an oversized unterminated control string is discarded and parsing
  recovers.
- The control plane rejects malformed or ambiguous traffic: exact versions and
  ids, capped sizes and connections, paged reads, explicit targets that never
  fall back to focus, private Unix sockets checked by user, and current-user
  Windows pipes.
- `kettle mcp` negotiates MCP `2025-11-25` or `2025-06-18`, runs four workers
  behind a 16-request queue with size caps, and cancels queued and running
  work.
- Config, session and updater state are written atomically. Settings edits
  keep the file's encoding (including BOM and UTF-16), line endings,
  permissions and comments, edit a dotfile-manager symlink's target, and refuse
  oversized, malformed or externally changed files.
- Self-update extraction is strict (size, count, path, link and name checks)
  and recovery resumes after interruption; Windows retries at most three times
  and quarantines a bad pending update so the old build starts.
- Linux source installs can't pose as stable packages, and desktop entries
  escape spaces, backslashes, `%`, `$`, quotes and backticks correctly.
- Unfocused windows no longer draw a hollow cursor (seen in Codex and Claude
  Code); the program's cursor state is restored on focus.
- The scrollbar no longer jumps when a drag starts and keeps a usable size on
  high-DPI screens.
- Windows: Start-menu launches work after upgrading from older custom
  shortcuts, and uninstalling a custom prefix leaves the default install alone.
- Homebrew and AUR files are generated from the verified archives and
  published as release assets.

## [2.34.4] — 2026-07-09

### Fixed

- Synchronized output (DEC 2026) flushes on time even with output queued, and
  flushes at once when the child exits.

## [2.34.3] — 2026-07-09

### Added

- Rare GPU fault diagnostics are written as JSONL under
  `<cache>/kettle/diagnostics/` (no terminal text, commands, environment or
  folders; 256 KiB each, newest ten kept).
- `kettle ctl read_screen` reports `selection_present` and `selection_range`,
  and `include_selection: true` adds the text (up to 256 KiB). `send_mouse`
  accepts `mods`.

### Fixed

- Windows: Codex CLI's footer no longer leaves a blinking block cursor at the
  bottom left.
- Windows: launching Kettle in the first minute after boot no longer panics.
- Shift+Home and Shift+End selections are no longer erased right away.
- PTY output memory is bounded, and a slow `kettle exec` reader slows the
  child instead of growing memory.
- `kettle --gpu-info` honors `--config`, `--profile`, GPU pins, power
  preference and `gpu-force-software`.
- Windows: shells keep the parent's session environment (virtualenvs,
  temporary `PATH` entries).
- Relative file links work with Windows drive-letter folders.
- A closed pipe no longer produces a false crash report.

## [2.34.2] — 2026-07-05

### Fixed

- In `less`, `man`, vim and other full-screen programs without mouse
  reporting, the wheel sends arrow keys; Shift+wheel still scrolls Kettle's
  scrollback. `kettle ctl send_mouse` behaves the same.
- A middle-click while a context menu is open closes the menu instead of
  pasting or closing a tab.
- Windows: Codex CLI's status row no longer shows a stray cursor.

## [2.34.1] — 2026-07-03

### Fixed

- The window no longer crashes over Remote Desktop and other adapters without
  copy support; in-window screenshots report an error there instead.
- Install docs point at the current release, and `release.sh` keeps them
  current.

## [2.34.0] — 2026-07-02

### Added

- The native titlebar (Windows DWM caption, Wayland Adwaita frame) follows the
  theme's darkness instead of the OS setting. `theme-mode = auto` without a
  schedule still follows the OS.

### Fixed

- GNOME Wayland titlebar buttons are Adwaita-styled again; the frame shows no
  title text, but the title still reaches the taskbar and Alt-Tab.
- Saving settings no longer empties an unreadable or non-UTF-8 config; it
  fails first.
- `Ctrl+Shift+Space` round-trips through the keybinding grammar, so the vi-mode
  default can be listed and rebound.
- `padding_x`, `padding_y`, `window_padding_x` and `window_padding_y` are
  validated like the hyphenated forms.
- A failed `custom-url-handler` falls back to the system opener.
- Agent `run_command` checks panes in all windows before calling one closed.
- Windows notifications use `tauri-winrt-notification` 0.7.3, removing a
  `quick-xml` advisory path.

## [2.33.1] — 2026-07-02

### Added

- GPU device-loss recovery rebuilds the renderer without restarting panes:
  first the configured GPU, then another adapter, then software rendering.
- `docs/VERSION-HISTORY.md` summarizes the release history.

### Fixed

- Synchronized updates (DEC 2026) flush on timeout instead of leaving stale
  text.
- The RustSec `ttf-parser` advisory is limited to the `glyphon`/`fontdb` path
  and checked in CI.

## [2.33.0] — 2026-06-29

### Added

- Keyboard selection: Shift+Home extends the selection to the top of the
  scrollback and Shift+End to the end; `select_all` selects everything (in the
  palette, with no default key). Also `select_to_top` and `select_to_bottom`.

### Changed

- Scrolling to the top or bottom moved to `Ctrl+Home` and `Ctrl+End`.
- The recording indicator in the title is ASCII `[REC]`, which every title
  font can show. `get_state` reports `window_title`.

## [2.32.3] — 2026-06-23

### Fixed

- Tabs and pane titlebars show the full folder name when the shell title is a
  truncated form of the OSC 7 folder (`..ine-server-go`, or Oh My Zsh's
  `..PI-1/platform`).
- Ctrl+Plus, Ctrl+Minus and Ctrl+0 change the font size even when Ubuntu or
  Wayland reports an unusual key.

## [2.32.2] — 2026-06-23

### Fixed

- Linux launchers are named `Kettle`.

## [2.32.1] — 2026-06-23

### Fixed

- Title editing appears in the tab area instead of covering terminal output on
  Ubuntu.
- Folder tab labels use the whole tab width before shortening, and labels are
  centred in their lane.

### Added

- `just install-local-dev-record` installs a local recording build on Linux.

## [2.32.0] — 2026-06-21

### Fixed

Terminal:

- Bracketed paste keeps newlines (multi-line pastes into vim, IPython and node
  were garbled); only unbracketed pastes convert them.
- `OSC 9;<n>` ConEmu commands (such as progress) no longer pop up
  notifications; plain `OSC 9` text still does.
- Legacy (X10/normal) mouse mode reports button release.
- Combining marks are kept on screen and in search, links and agent reads.
- iTerm2 `inline=0` file transfers aren't drawn as images; over-long control
  strings can't desync the parser; OSC 7 rejects sign-prefixed escapes.
- The vi-mode cursor and selection draw with the search bar closed.

Windows and robustness:

- A lost GPU no longer keeps the event loop spinning.
- Window manager focus changes update the focused window for remote and ctl
  commands, the update banner and agent targets.
- A multi-pane tab or window with one busy pane asks before closing.
- An emptied broadcast group falls back to the focused pane instead of
  dropping input, and a group broadcast always includes the visible pane.
- Sessions save and restore tab titles, broadcast groups and zoom.
- ctl discovery prunes only dead servers, Windows fails fast on a missing
  pipe, and a cancelled `run_command` frees its slot.
- A pane launched directly as `ssh` or `docker` is detected as remote, and a
  background job can't change the pane's folder label.

Config and UX:

- `accent_color` applies, `--check-config` flags background-image enum typos,
  an explicit colour such as `background = …` survives a later `theme =`, and
  a valid `trigger = REGEX :: cmd` isn't flagged.
- The broadcast key is `Ctrl+Shift+G` on Windows (Win+G opens the Game Bar),
  and `Ctrl+Shift+D` in menus scrolls down.
- `--screenshot` uses the default grid text renderer, and block selection
  draws the rectangle it copies.

### Security

- Window titles have control characters and bidirectional overrides (such as
  U+202E) replaced and their length capped.
- Recordings redact modifier+printable keys unless raw input is on.
- Reconnect commands validate and single-quote their values, and
  `ssh -l <user>` reconnects as that user.

### Docs

- `docs/SHELL-INTEGRATION.md` describes automatic shell integration.

## [2.31.0] — 2026-06-20

### Fixed

- A GPU reset no longer freezes or crashes Kettle: it logs the fault, stops
  painting the lost device and shows "GPU device lost — please reopen kettle".
- README screenshots show the current full-width tabs.

### Changed

- `KETTLE_RECORD` (or `--record`) may name a folder; each launch then writes a
  new `session-<unix>.cast` there.

## [2.30.1] — 2026-06-20

### Fixed

- The 2.30.0 automatic PowerShell integration caused an endless prompt loop (a
  blank screen with no input); fixed.

## [2.30.0] — 2026-06-19

### Added

- Automatic shell integration: the default PowerShell is started with Kettle's
  integration (after your `$PROFILE`, keeping oh-my-posh, posh-git and
  starship), so tabs follow `cd` with no setup. `shell-integration = auto`
  (default) or `off`. cmd.exe and an explicit `command =` are left alone.

### Fixed

- Tabs follow the live folder of a stock shell (such as cmd.exe) until the
  shell reports one itself.

## [2.29.0] — 2026-06-19

### Added

- OSC 9;9 (ConEmu "set working directory") is read as a cwd source alongside
  OSC 7.

### Fixed

- Windows: tab, window and pane titles show and follow the folder of a stock
  `pwsh` or `cmd`, reading it from the process, instead of the shell's
  `.exe` path. Pane titlebars fall back to the folder name too.

### Changed

- The app icon uses the TokyoNight Night colours (`#1a1b26`, `#7aa2f7`,
  `#c0caf5`).
- Docs and screenshots use TokyoNight Night.

## [2.28.0] — 2026-06-19

### Changed

- The default theme is TokyoNight Night (was Catppuccin Mocha) for configs
  without a `theme =` line.

### Fixed

- Tabs fill the bar and divide it evenly (two tabs each take half), so wide
  tabs can show the full path. `tab-max-width` is removed; `tab-min-width` and
  `scroll-tabbar` stay.
- Rebinding a key in Settings replaces the action's old chord (saved with an
  `unbind` line).

### Added

- A Settings → Tabs page for `tab-bar`, `tab-bar-position`, `tab-min-width`,
  `scroll-tabbar`, `close-button-on-tab` and `detachable-tabs`, and
  `scrollbar-width` on the Behavior page.

## [2.27.0] — 2026-06-19

### Fixed

- Linux: copying (and copy-on-select) also sets the X11 PRIMARY selection, so
  select then middle-click works.
- `kettle exec --json` flushes a trailing partial UTF-8 sequence instead of
  dropping it.
- Unix: the control client retries briefly on a refused connection instead of
  pruning a live server.

## [2.26.0] — 2026-06-19

### Added

- A wider overlay scrollbar: `scrollbar-width` (default `14` px, was 3), a
  faint track, dim at rest and brighter while scrolled back, hovered or
  dragged. `auto` shows it whenever a pane has scrollback.
- Folder tab labels fit their width: the full home-shortened path, else the
  folder name, else its tail with a leading `…`.
- `tab-min-width` and `tab-max-width`; past them the bar scrolls, and
  `scroll-tabbar` (now on by default) adds `‹ ›` buttons and wheel scrolling.

### Fixed

- Search, links and agent reads no longer insert a space after each wide (CJK
  or emoji) character.
- Agent `send_mouse` closing another window's last tab no longer closes the
  focused window.
- `rotate_focused_split` rotates the focused pane's own split in nested
  layouts.
- A kitty `a=d` delete no longer aborts another image's transmission.
- The **+** new-tab button fires the `tab_add` event.

### Changed

- `word_chars` and `word-chars` are no longer accepted: they mean the opposite
  of `word-delimiters` in Terminator. Use `word-delimiters` or
  `selection-word-chars`.

### Removed

- The unused tmux control-mode (`-CC`) parser.

## [2.25.1] — 2026-06-15

### Added

- `env = KEY=VALUE` (repeatable) sets environment variables for every pane,
  forwarded to WSL through `WSLENV`.
- `window-width` and `window-height` (cells) and `window-position-x` and
  `window-position-y` (pixels) place a new window; restored sessions still
  win.
- DA1 replies `CSI ? 6 ; 4 ; 52 c`, advertising Sixel and OSC 52.
- Programs can show desktop notifications with `OSC 9 ; message` or
  `OSC 777 ; notify ; title ; body`.
- File paths in output (absolute, Windows drive paths, and relative ones such
  as `crates/kettle-core/src/links.rs:12:3`) are links, opened with
  Ctrl/Cmd+click.
- `clipboard-paste-protection` (on by default) asks before pasting multi-line
  text into a pane without bracketed paste, such as a bare shell.

### Fixed

- The grid text renderer no longer redraws text on every cursor blink, and
  text no longer blanks after glyph-cache clears or misses layout changes.
- The default `gpu-power-preference` is `auto`; `high` and `low` remain.
- `theme-mode = auto` (or `system`, `follow-system`) follows OS appearance
  changes, unless a `theme-schedule` is set.
- Middle-click pastes the X11 PRIMARY selection on Linux, and PuTTY-style
  right-click paste honours `putty-paste-style-source-clipboard`.
- `detachable-tabs = false` disables tab tear-off and
  `move_tab_to_new_window`.
- The close confirmation's `[Cancel]` and `[Close]` buttons can be clicked.

### Docs

- `docs/CONFIG.md` lists `ask-before-closing`, `cell-width` and `cell-height`
  as working keys.

## [2.25.0] — 2026-06-14

### Fixed

- Text stays on the cell grid: each glyph is placed at its cell, so fallback
  fonts, emoji, CJK and ligatures no longer push the rest of the row out of
  line with the cursor and selection.
- Mouse selection includes a cell only once the pointer passes its middle, as
  in xterm.

### Added

- `text-renderer = grid|legacy` (default `grid`); `legacy` restores the old
  layout. See [CONFIG.md](../CONFIG.md).

## [2.24.1] — 2026-06-14

### Changed

- The starfield's look is fixed: much slower drift, and stars fade in from
  invisible as they approach. `starfield-speed`, `starfield-density` and
  `starfield-glow` are removed (now ignored as unknown keys).

## [2.24.0] — 2026-06-14

### Added

- `background-type = starfield`: a GPU-drawn starfield with almost no memory
  cost, tunable with `starfield-speed`, `starfield-density` and
  `starfield-glow`.
- Hovering a theme in Right-click → Theme previews it; leaving, Esc or
  clicking away reverts, and clicking commits.
- The Settings overlay works with the mouse: click to cycle forward,
  right-click to cycle back, wheel to adjust, click a category to switch,
  click outside to close.
- A Settings → Background page for the type, image path, animation mode and
  chrome colour.

### Changed

- Animated backgrounds play while unfocused (`background-animation` default
  is `always`) but freeze when minimized or hidden. `when-focused` restores the
  old behaviour.
- Long titles shorten gracefully: drop the size, then the group, then
  middle-ellipsize to keep the program name (`C:\Pr…\pwsh.exe`).

## [2.23.2] — 2026-06-14

### Fixed

- An animated wallpaper no longer uses 55–60% of a core: it redraws only when
  its frame changes (about 21% for an 8 fps loop). See
  [docs/PERFORMANCE.md](../PERFORMANCE.md).

## [2.23.1] — 2026-06-14

### Fixed

- Closing Settings, the palette, search or a menu no longer leaves it drawn
  until the next key.

### Changed

- The sample background (`docs/examples/space-starfield.gif`) is a slow
  forward-flight starfield.

## [2.23.0] — 2026-06-14

### Added

- `chrome-background` (`theme`, `auto`, `black`, `white`) sets the opaque tab
  bar and chrome colour over a wallpaper.
- Settings → Appearance shows Background (`background-type`) and Background
  animation (`background-animation`).
- [docs/BACKGROUNDS.md](../BACKGROUNDS.md) explains backgrounds and lists
  freely licensed wallpaper sources.
- Pin a GPU with `gpu-vendor-id`, `gpu-device-id` or `gpu-name`, or from the
  Settings → Graphics picker; a missing GPU falls back to the power policy.
  `gpu-backend` (`auto`, `dx12`, `vulkan`, `metal`, `gl`) and
  `gpu-force-software` are new too. GPU changes apply on the next launch.

### Changed

- The default GPU is the discrete one (`gpu-power-preference = high`); `low`
  gives the fastest cold start on dual-GPU laptops.

### Fixed

- The wallpaper draws behind everything, so the tab bar, titlebars, borders and
  cell backgrounds are opaque over it.

## [2.22.0] — 2026-06-13

### Added

- `background-image` plays animated GIF, APNG and WebP files.
- `background-animation = when-focused|always|off` (default `when-focused`).
  Frames decode once, follow the file's timing up to about 30 fps, and
  oversized animations fall back to the first frame.

## [2.21.1] — 2026-06-13

### Changed

- Output flood throughput is 2.0–2.4× higher: the paint rate steps down (60,
  30, 20 fps) during a sustained flood so the parser isn't starved. Typing
  still paints at once. ASCII reaches 4.57 MB/s, ahead of Windows Terminal,
  Alacritty and WezTerm on the reference machine.

## [2.21.0] — 2026-06-13

### Changed

- Startup is 2.2× faster (2202 ms to about 1000 ms): Kettle uses the
  integrated GPU by default. `gpu-power-preference = low|high|auto` (default
  `low`) chooses.
- Idle repaints such as cursor blink skip text preparation, and the blink is
  scheduled at its deadline; idle CPU with a blinking cursor drops from 28% to
  about 3.8%.
- Bold and italic faces load on first use.
- The window appears as soon as the renderer is ready; `window_state = hidden`
  still stays hidden.

### Added

- `scripts/perf/score.ps1` scores Kettle against other terminals.

## [2.20.0] — 2026-06-12

### Changed

- Much faster output: rendering works from a snapshot instead of holding the
  terminal lock for the whole frame, only changed lines are reshaped, the
  extractor skips plain text in bulk, wakeups are deduplicated, recording
  flushes in batches, and link scanning is debounced.

### Added

- `vim-menu-nav` (on by default): `j`/`k`, `g`/`G` and `Ctrl+d`/`Ctrl+u` in
  menus and Settings, `h`/`l` to go back or open (or step a Settings value),
  `y`/`n` in confirmations, and `Ctrl+j`/`Ctrl+k` (or `Ctrl+n`/`Ctrl+p`) in
  the command palette, layout picker and search. Mnemonics skip those letters.
  `vim-menu-nav = false` restores arrow-only navigation.
- Control plane and MCP: `send_keys` presses named keys and chords
  (`kettle ctl send_keys --keys "escape,:,w,q,enter"`, `kettle_send_keys`),
  `wait_for` waits for text, a regex or quiet output with a timeout
  (`kettle ctl wait_for --text "INSERT"`, `kettle_wait_for`), and
  `read_screen` reports `cursor_visible`.
- Resize overlay: a `cols×rows` chip while resizing (`always`, `never`,
  `after-first`; default `after-first`).
- Kettle's bash, zsh, fish and PowerShell integration reports the folder with
  OSC 7 on every prompt.
- OSC 7 accepts `kitty-shell-cwd://`, normalizes `/C:/…` paths, and ignores
  reports from other hosts (such as over ssh).
- `ask-before-closing` doesn't count panes idle at an integrated shell prompt.
- `trigger = REGEX :: cmd {1}` substitutes capture groups (`{0}` is the whole
  match) into the command's arguments, without a shell.
- `equalize_splits` gives every pane in the tab an equal share.

### Fixed

- `wait_for` notices a vanished client and keeps its target pane; the OSC 7
  host check uses the real hostname; `send_keys` normalizes `shift+letter` and
  honours `backspace-binding` and `delete-binding`; trigger substitution is
  single-pass; command tracking recovers under a custom `PROMPT_COMMAND`;
  CapsLock no longer disables vim navigation; `G` in a long theme list shows a
  full last page; and the resize chip survives DPI changes and reloads.

## [2.19.0] — 2026-06-12

### Added

- Live tab tear-off: drag a tab about 1.5 bar heights away from the tab bar
  and it becomes a live window at the source window's size, under the pointer
  and moved by the OS, so Snap Layouts, FancyZones and aero-snap work mid-drag.
  Output keeps streaming.
- Re-docking: drop a torn window on any Kettle window's tab bar to merge it
  at the marked slot. On Windows the dragged window turns translucent; a 2 px
  insertion line marks the slot, and a hidden single-tab bar appears for the
  drop.
- Dragging the tab of a single-tab window drags the whole window, which is how
  a torn window merges back.
- Tear-off and re-dock emit the `tab_moved` event.

### Changed

- Wayland keeps tearing off at release, since compositors don't allow
  client-side positioning. Esc before the tear cancels everywhere, and a small
  movement never tears.

### Fixed

- Esc during the OS move no longer merges the window, and X11 and macOS
  re-check the drop position.
- A window manager that accepts but ignores the move falls back to Kettle
  moving the window.
- The torn window sits correctly under the pointer for bottom and side tab
  bars.
- Hovering a single-tab window's bar no longer resizes its panes, and merges
  save the session.

## [2.18.0] — 2026-06-11

### Added

- One process hosts many windows. Dragging a tab out of the window opens it as
  a new window at the drop point, moving its panes live (programs keep
  running); Esc or focus loss cancels. `new_window` (`Ctrl+Shift+I`) opens in
  the same process, and the process exits with its last window.
- `move_tab_to_new_window` does the same live move from the keyboard (the only
  way on Wayland). `--tab-handoff` is deprecated.
- Session v2: `session.json` records every window's tabs and geometry and
  restores each at its position, clamped to the current monitors. Old files
  still load.
- Agent API: `get_state` adds `windows` and `focused_window`; `list_tabs` and
  `list_panes` cover every window with a `window` field; `--pane N` works
  across windows; new `tab_moved` event.
- Per-window accents, on by default: each window takes a distinct accent from
  the theme's pool (same project, same starting hue), coordinated across
  processes through `<runtime>/kettle/instances`. `accent-color = theme`
  (or `off`, `none`) opts out; a hex value or `--accent` pins it.
- The new-tab ▾ menu lists, as in Windows Terminal: PowerShell, Windows
  PowerShell, Command Prompt, WSL distros, Developer Command Prompt and
  Developer PowerShell for VS 2022, and Git Bash, then Settings…, Command
  palette and About kettle. `Ctrl+Shift+1..9` opens entry N
  (`new_tab_shell_N`). Menus show your current shortcut for each row, and the
  ▾ menu shows on every platform.
- An About panel (`about`): the `--version` output, update status, and rows
  to copy the version or open GitHub or the release.

### Fixed

- Holding a key no longer stutters: echo within 150 ms of a keystroke paints
  at once.
- `--layout`, `--restore` and `--tab-handoff` work again (broken since about
  2.15), and config reloads keep the `-m`, `-f`, `-b`, `-H` and `-T` overrides.
- The right-click menu's last row is no longer clipped at 9 or more rows.

### Changed

- The app icon drops its titlebar dots.

## [2.17.0] — 2026-06-10

### Added

- Terminator window flags: `-m/--maximise` (also `--maximize`),
  `-f/--fullscreen`, `-b/--borderless`, `-H/--hidden` and `-T/--title <t>`,
  plus `--list-layouts` and `--list-profiles`. The flags survive config
  reloads, and `-H` wins over `-m` and `-f`.
- `cursor-fg-color` and `cursor-bg-color`. The block cursor is solid and
  recolours the character under it (two cells for wide characters);
  `cursor-color` is the box colour.
- Terminator keybinding names: `page_up`, `page_down` and line variants,
  `switch_to_tab_N`, `toggle_read_only`, `read_only`. `search-wrap` (default
  `true`) controls wrap-around search.
- Read-only panes: a right-click check item, `toggle_read_only` and a palette
  row. A read-only pane ignores typing, paste, drops, broadcast, Lua
  `send_text`, `remote.cmd`, agent `send_text` and `run_command` (which return
  `read_only`), Reset and Clear scrollback, while output keeps showing. The
  titlebar shows `[RO]`, and `list_panes` reports it.
- Right-clicking a link offers **Open Link** and **Copy Link Address**.
- Themes can declare an `accent` (Catppuccin Mocha's is mauve `#cba6f7`),
  used for the active tab, focused border, titlebars and highlights.
  `accent-color = auto` picks a colour per working directory, like VS Code
  Peacock.

## [2.16.0] — 2026-06-09

### Added

- `kettle exec -- <argv…>` runs a command under a real PTY without a window,
  streams its output and returns its exit code (124 on `--timeout`, 125 for an
  internal error). `--strip-ansi` gives plain text, `--json` NDJSON events, and
  `--record <path.cast>` a recording. See [docs/AGENT.md](../AGENT.md).
- A control server, off by default: `agent-server = off | read-only | full`
  (or `--agent-server`) listens on a current-user Unix socket (`0600`) or
  Windows named pipe, never TCP. `kettle ctl` uses it: `get_state`,
  `list_tabs`, `list_panes`, `read_screen` and `subscribe` (read-only), plus
  `send_text` and `run_command` (full), which reports the exit code through
  OSC 133.
- `kettle mcp`, an MCP server on stdio with `kettle_run`, `kettle_list_panes`,
  `kettle_read_screen`, `kettle_send_text` and `kettle_run_command`. Add it to
  Claude Code with `claude mcp add kettle -- kettle mcp`; `kettle mcp
  --self-test` checks it.
- A pane an agent attaches to shows `agent-badge` (default `"[agent] "`) in
  its titlebar.

### Fixed

- `run_command` returns the real output and submits with CR; `kettle_run`
  always has a timeout; the Windows pipe refuses a squatted name; NDJSON lines
  are capped at 1 MiB; recordings keep UTF-8 split across reads.
- Hint labels no longer hang with a one-character alphabet, WSL shells are
  classified correctly, and scaled zoom no longer keeps a stale font.
- The search highlight, hint highlight and pane titlebars take their colours
  from the theme; `search-foreground` and `search-background` default to it.

## [2.15.1] — 2026-06-09

### Fixed

- A fresh window no longer overwrites the saved session that `--restore` and
  `restore-session = true` recover.
- Windows: the cache folder is `%LOCALAPPDATA%`, ignoring a stray `HOME`.
- Splitting a pane running `pwsh -EncodedCommand` (or `-e`) opens the pane's
  shell.
- A background image that failed to load retries at most every 3 seconds.
- A failure to save a runtime theme or setting shows a notification.
- `install.ps1` refreshes the Windows icon cache.

### Changed

- The app icon uses Catppuccin mauve `#cba6f7`.

## [2.15.0] — 2026-06-09

### Changed

- New windows open fresh by default. `restore-session = true` or `--restore`
  brings back the last session; it is still saved on exit, and `--layout NAME`
  still restores.
- The theme comes from the config's `theme =` line, and every runtime theme
  change is saved there. A saved session no longer overrides it.
- Windows: the config lives in `%APPDATA%\kettle`, even when `HOME` is set
  (Git Bash, MSYS). `XDG_CONFIG_HOME` still overrides everywhere.

### Fixed

- `--list-actions` lists `insert_pane_name` and `open_cwd_in_file_manager`.
- A background image that fails to load no longer leaves the previous one
  showing.
- `pwsh -NoExit -Command …` counts as interactive.

## [2.14.0] — 2026-06-09

### Changed

- The default theme and icon are Catppuccin Mocha (was TokyoNight Night).
- On Unix with only one shell, the new-tab ▾ menu is hidden.

### Fixed

- Directional pane focus moves to the adjacent pane on that side, as in
  Terminator and tmux, never a diagonal one.
- Splitting a pane running a tool such as Claude Code always opens a working
  shell instead of cloning a short-lived helper.
- Link underlines no longer ghost over scrollback, and clicking a link while
  scrolled opens the right one.

## [2.13.0] — 2026-06-08

### Fixed

- Bracketed paste strips end markers until none remain, so a crafted
  clipboard can't rebuild one.
- The cursor no longer draws over scrollback when scrolled back.
- Dragging a split divider resizes the programs' terminals.
- Mouse reports from the bottom row of a split with a titlebar stay inside the
  grid.
- Windows: `~/` in `background-image` expands from `USERPROFILE`.
- Sixel HLS colours are clamped; `FILE://` is accepted; base64 image payloads
  may contain whitespace; DECRQSS (`$q`) and XTGETTCAP (`+q`) are no longer
  taken for Sixel; a kitty animation with zero gaps no longer redraws forever.
- Lua's heap is capped at 256 MiB.
- `insert-pane-number` and `insert-pane-padded` work as names;
  `--check-config` accepts `palette = NAME`.
- Remote-session detection is deterministic; hint IP addresses must have
  octets 0–255; selecting a token that ends in a multi-byte character is exact.
- `KETTLE_RECORD_RAW_INPUT` is read as a boolean.
- `--check-config` accepts a trailing comma or empty entry in `font-feature`.
- `--screenshot` and `--screenshot-menu` can't be combined, and
  `kettle -e ""` is an error.
- Rebinding a chord in a different case (`ctrl+alt+r` and `Ctrl+Alt+R`) or a
  chord with `=` replaces the old line instead of adding a duplicate.

## [2.12.0] — 2026-06-08

### Fixed

- While scrolled back, vi-mode yank and hint detection read the visible rows,
  and cell backgrounds, underlines, strikethrough and the selection highlight
  line up with the text.
- `exit-action = hold` keeps the pane open after its shell exits, until you
  close it.
- WSL entries in the new-tab ▾ menu keep the current folder.
- Release notes are no longer repeated four times.

### Security

- Kitty image control strings are capped at 4 KiB, and `f=24` payloads are
  checked against their size before expansion.

## [2.11.0] — 2026-06-08

### Fixed

- Copying while scrolled back copies the rows you selected, and the highlight
  stays on them (it returned wrong, cut-off or empty text, most visibly in
  Claude Code).
- Output-driven repaints are capped at one per frame (about 16 ms), so
  programs that redraw without synchronized output (Claude Code) tear less and
  use less CPU. Typing and the cursor still paint at once.
- Developer recordings capture a session's first output and its final bytes on
  close.

## [2.10.0] — 2026-06-07

### Added

- Splitting or duplicating a pane opens the shell you're in, in the same
  folder: the pane's own launch command (WSL, ssh, a dropdown entry, `-e`), or
  a shell you started inside it (such as `wsl` typed into PowerShell), passing
  the folder to WSL with `wsl --cd`.
- Drag split dividers with the mouse to resize panes.

### Fixed

- Right-click menu: clicking a submenu row opens it, and Enter, Space and
  mnemonics work on every row type (new-tab entries, Lua items, config
  commands, themes, profiles).
- An unfocused pane whose program set its own background (OSC 11) paints it.
- The decoded wallpaper is freed when `background-type` is no longer `image`,
  and changing `background-blur` reloads it.
- A partly failed session restore no longer leaks shells.
- WSL splits put `--cd` in the right place (`wsl -d Ubuntu -- bash -l`).
- `--check-config` checks every alias the parser accepts (`cursor-shape`,
  `ibeam`, `scrollback-limit`, `background-color`, `foreground-color`,
  `tab-silence-threshold-ms`, `command-notify-threshold-ms`) and rejects `inf`
  and `nan` padding.
- A settings write that would leave a malformed value is rolled back.
- A file dropped behind an overlay is ignored, drag state is cleared on focus
  loss, and side mouse buttons close a lone context menu.
- Confirming the last tab or pane close exits at once.
- Unix tab handoff no longer loses data on a short write.
- Lua scripts have an instruction budget, so an endless loop can't freeze the
  window.
- The update check has an overall timeout.
- A theme picked in Settings survives an unclean exit.
- Windows: the update banner flashes the taskbar only when unfocused.

### Docs

- `docs/CONFIG.md` documents `theme-mode`, `theme-schedule` and its
  coordinates, `light-theme`, `dark-theme`, `allow-bold`, `bold-is-bright`,
  `clear-select-on-copy`, `invert-search`, `backspace-binding`,
  `delete-binding`, `login-shell`, `term`, `colorterm`, vertical tab bars and
  the action list. The theme count reads 500+.
- Correction: prebuilt release binaries, and Homebrew and AUR packages built
  from them, do check for updates; only source builds with `KETTLE_PACKAGED`
  leave it out. `update-check = false` turns it off anywhere.
- `docs/DEV-RECORD.md` warns that recordings capture screen output verbatim.

## [2.9.0] — 2026-06-06

### Added

- Settings → Appearance has a Theme row with popular themes (Catppuccin,
  Tokyo Night, Dracula, Gruvbox, Nord, Solarized, Rosé Pine, Everforest,
  Kanagawa, One Half, Ayu, Monokai Pro, Night Owl). ←/→ previews each and saves
  the choice.
- Terminator's own palettes are bundled as Terminator Linux, XTerm, Rxvt and
  Ambience, and 16 new upstream themes were added (532 in all).
- A developer-only session recorder (`--features dev-record` builds):
  `--record <path>` or `KETTLE_RECORD` writes an asciicast v2 file with
  output, resizes, redacted keystroke tokens (`--record-raw-input` for literal
  keys) and UI markers. The title shows `● REC`. Release builds don't include
  it.

### Fixed

- Windows: Kettle is a GUI app, so launching from Explorer or the Start menu no
  longer flashes a console. From a terminal it attaches to the parent console
  for CLI output without breaking pipes or redirects.
- Windows: the taskbar flash stops when you focus Kettle.
- With `cell-height` other than 1, text and the cursor stay aligned.

## [2.8.0] — 2026-06-06

### Fixed

- The close confirmation's Enter activates the focused button; Cancel has
  focus, so Enter cancels instead of closing.
- `--check-config` flags a malformed `theme-schedule`, a typo in
  `ask-before-closing`, typos in enum and colour keys (`status-bar`,
  `exit-action`, `backspace-binding`, `delete-binding`, `broadcast-default`,
  `theme-mode`, `background-type`, `lua-sandbox`, `accent-color`, the
  `title-*-color` keys, `light-theme`, `dark-theme`), and out-of-range
  `handle-size`, `tab-bar-width`, `background-darkness`, `cell-height`,
  `cell-width`, `inactive-color-offset`, `inactive-bg-color-offset`,
  `theme-schedule-lat` and `theme-schedule-long`. `padding-x` and `padding-y`
  now work.
- Config numbers reject `NaN` and `inf`.
- Settings' Window padding sets both `window-padding-x` and
  `window-padding-y`.
- The cell size is measured correctly at large fonts on high-DPI screens.
- Search ignores zero-width matches (`a*`, `^`, `\b`).
- Search, title and SSH inputs drop control characters, the fuzzy matcher
  handles characters such as `İ`, and `F0` and `F13`+ are rejected as keys.
- `ScaledZoom` starts from the current font size and restores it.
- Mouse reports clamp to the grid, and drags report only when crossing a cell
  (modes 1002 and 1003).
- Windows: minimizing no longer resizes every pane to 1×1.
- `login-shell = true` no longer passes `-l` to `pwsh`, `powershell` or
  `cmd`.
- Remote-session detection handles `ssh -J jump host`,
  `docker exec --privileged c sh` and `kubectl -n ns exec pod`.
- Keybind capture in Settings refuses a bare letter (only F-keys may be
  unmodified), so a mis-press can't take over typing.
- The new-tab ▾ menu can't freeze the window: `wsl.exe -l -q` has a 2 s limit,
  and the shell list is cached.
- Closed panes no longer leave zombie processes on Unix.
- The `=` key can be rebound (`keybind = ctrl+==increase_font_size`).
- Side mouse buttons no longer reach a program behind an open overlay.
- A title set with `EditTabTitle` shows in the tab bar.

### Security

- Sixel colour and number parsing can no longer overflow.
- Session restore opens at most 256 panes, `--tab-handoff-fd` rejects
  descriptors below 3, and received file descriptors are close-on-exec.
- Lua registries (`kettle.on`, `add_menu_item`, `add_url_handler`) are capped
  at 256 entries.

### Changed

- Release binaries are stripped of symbols and smaller.
- Rendering, blur, animation, theme lookup and remote-session polling
  allocate less per frame.

### Docs

- The man page lists every flag (including `--check-update` and
  `--write-default-config`), describes `--annotate` as one bottom caption, and
  gives the real macOS config path, `~/.config/kettle/config`.
- `docs/CONFIG.md` documents vi mode, `docs/INSTALL.md` marks Linux aarch64 as
  best-effort, and the Homebrew and AUR files point at v2.7.1.

## [2.7.1] — 2026-06-05

### Security

- Kitty images larger than the GPU texture limit are refused instead of
  aborting Kettle.
- Kitty `o=z` decompression is capped at 256 MiB.
- `file://` links must be local; a remote host (a Windows UNC path) is
  refused, and Open Folder refuses a non-local OSC 7 folder.

### Fixed

- Application keypad mode (DECKPAM) sends keypad sequences (`ESC O p` to
  `ESC O y`, `ESC O M` for Enter).
- `--check-config` checks every boolean key plus `focus`, `window-state` and
  `case-sensitive`. The example config's Terminator section uses full-line
  comments, since `#` after a value is part of it.
- A tiny tiled background no longer freezes the renderer.
- Sixel images without a size hint decode in linear time.
- Remote-session detection works on Windows (`ssh.exe`, `docker.exe`).
- `login-shell = true` no longer adds `-l` to the default Windows shell.
- Dragging a tab can reach the last slot.
- Vi-mode selections highlight the full width of panes wider than 256
  columns.
- `rgb:` colours scale by digit count (`rgb:f/8/0` is full red).
- Ctrl+Space sends NUL and Alt+Space sends ESC+space.
- In splits with titlebars, the pointer and the PTY size account for the
  titlebar.

## [2.7.0] — 2026-06-05

### Added

- A new-tab ▾ menu next to **+** lists detected shells (on Windows: Command
  Prompt, Windows PowerShell, PowerShell 7 and each WSL distro; elsewhere
  `$SHELL`, bash, zsh and fish) and opens one in the focused tab's folder.
- `--write-default-config` creates the config folder and writes the default
  config (honouring `--config` and `--profile`), refusing to overwrite.
- Back and Forward mouse buttons reach mouse-tracking programs (SGR buttons
  128 and 129).
- `open_update` and `dismiss_update` actions for the update banner (unbound
  by default).

### Fixed

- GPU initialization that hangs for 30 s exits with advice
  (`LIBGL_ALWAYS_SOFTWARE=1`, `WGPU_BACKEND=gl`) instead of an invisible
  window.
- The update banner sits above a bottom tab or status bar instead of covering
  it.
- Two images can no longer swap textures.
- Tab titles use the tab's full width.
- Failed shell spawns are logged, and `tab_add` fires only when a tab opens.
- `focus = sloppy` repaints at once when focus moves.
- UTF-16 configs (written by PowerShell 5.1's `>`) load.
- WSL shells get `COLORTERM`, `TERM_PROGRAM` and `TERM_PROGRAM_VERSION`
  through `WSLENV`.
- Kettle no longer advertises the kitty keyboard protocol, which it didn't
  implement yet.
- A lost GPU surface is reconfigured instead of freezing.
- Solid colours (cell backgrounds, cursor, highlights, chrome) are no longer
  washed out by a double sRGB conversion, which hit Neovim backgrounds and tab
  contrast.
- OSC 7 and `rgb:` colours with multi-byte characters no longer crash Kettle.

### Docs

- The README and example config describe the update checker,
  `--check-update`, `update-check` and `KETTLE_PACKAGED`.
  `docs/INSTALL.md` adds `-ExecutionPolicy Bypass` and macOS 15 Gatekeeper
  steps (System Settings → Open Anyway, or
  `xattr -dr com.apple.quarantine`).
- `docs/CONFIG.md` gives `icon-bell`'s default as `true`, and
  `docs/SETTINGS.md` lists Check for updates.

### Changed

- `just install-local` rebuilds and reinstalls in one step.

## [2.6.0] — 2026-06-04

### Added

- An update checker, notify-only: at most once a day Kettle checks GitHub and
  shows a dismissable banner (`⬆ kettle vX.Y.Z available — <url>`) and one
  notification. Click to open the release, right-click to dismiss; a dismissed
  version doesn't come back. It never checks on first launch, fails silently
  offline, and never downloads. `update-check = false` (also in Settings)
  turns it off, and `KETTLE_PACKAGED` builds leave it out.
  `kettle --check-update` checks now.

## [2.5.0] — 2026-06-03

### Fixed

- Open overlays (search, palette, SSH, Settings, layout picker, hints,
  confirm, title edit, vi mode) take mouse clicks and wheel instead of
  passing them to the pane, and sloppy focus pauses while one is open.
- Windows: the window appears only once painted, instead of as a blank
  rectangle during GPU startup. `window_state = hidden` stays hidden.
- Tab, menu and hint text buffers shrink back after use.
- `--layout` names can't leave the layouts folder.

### Docs

- `install-online.sh` names the supported architectures and suggests
  `nix run github:Reddimus/kettle`; `docs/INSTALL.md` adds a platform table and
  notes there's no winget or scoop package yet.
- README and `docs/INSTALL.md` show v2.4.1, and `release.sh` updates them.
- Settings and `docs/SETTINGS.md` use `cursor-style`.

## [2.4.1] — 2026-06-03

### Fixed

- The Settings overlay widens to fit its footer and the keybind-capture prompt
  instead of clipping them.

## [2.4.0] — 2026-06-01

### Fixed

- Link detection is no longer quadratic on screens full of URLs.
- A settings toggle collapses duplicate lines for a key into one.

### Docs

- Corrected notes that `focus = sloppy` and tab tear-off do nothing; both
  work.
- Install examples pin v2.3.2.

## [2.3.2] — 2026-06-01

### Fixed

- Unix: moving a tab to a new window no longer loses it when the socket send
  fails; Kettle falls back to the file handoff.
- Clipboard copy failures are logged on every copy path.

### Changed

- The macOS iconset is 8-bit RGBA, generated from the SVG.

### Docs

- `background-darkness` defaults to `0.5`, not `1.0`, as in Terminator.
- The README screenshot shows the current version.

## [2.3.1] — 2026-06-01

### Added

- macOS: `sticky = true` shows the window on every Space. The app's
  Info.plist adds a category and `CFBundleInfoDictionaryVersion`.

## [2.3.0] — 2026-06-01

### Added

- A Keybinds page in Settings: select an action, press Enter, then the new
  chord; it is bound and saved at once (Esc cancels).
- ARM64 Linux releases (`kettle-linux-aarch64.tar.gz`), detected by the
  one-line installer.

### Fixed

- Very wide or high-DPI grids can't overflow the PTY pixel size, the
  placeholder reader can't panic, and very large images can't overflow.
- The `title_changed` tracking drops closed panes instead of growing.
- The cursor stays steady while the title-edit bar, a confirmation or
  Settings is open.

### Security

- Kitty transmissions in flight are capped at 1 GiB in total, on top of the
  384 MiB per transmission.

### Changed

- Rendering, search and link detection allocate less.
- `release.sh` rolls back the version bump if the build fails.

### Docs

- The macOS config path is `~/.config`, not `~/Library/Application Support`.

## [2.2.0] — 2026-05-31

### Added

- A Settings overlay (`Ctrl+,` or right-click → Settings…) for common options:
  font size, opacity, padding, cursor, scrollbar, bell, scrollback,
  copy-on-select, focus mode and more. ↑/↓ move, ←/→ change, Tab switches
  category, Esc closes; changes apply at once and are saved.
- [Getting Started](../GETTING-STARTED.md) and [Settings panel](../SETTINGS.md)
  guides.

### Fixed

- Without a hardware GPU (WSLg, headless VMs, minimal Linux), Kettle falls
  back to software rendering (llvmpipe, lavapipe or WARP) with a warning.
- The confirm dialog is modal: other overlays replace it, and the mouse
  doesn't reach the pane behind.
- X11: middle-click and `paste_primary` paste the PRIMARY selection; other
  platforms use the clipboard. Every paste path shares the size limit,
  bracketed paste and broadcast.

### Changed

- `hide_from_taskbar` and `sticky` log a note where they can't apply
  (X11, Wayland), and Kettle warns when no clipboard is available.
- X11 `WM_CLASS` comes from the binary name (default `kettle`).

## [2.1.2] — 2026-05-30

### Fixed

- The launcher icon shows in GNOME and Ubuntu Super-key search:
  `install.sh` writes the absolute PNG path into the user launcher. You may
  need to log out and in once.

## [2.1.1] — 2026-05-30

### Fixed

- The icon shows in GNOME Super-key search: the PNG icons are 8-bit RGBA (the
  16-bit ones loaded blank), with new 16 and 24 px sizes.
- A resize on a very wide high-DPI grid no longer overflows.
- A kitty animation with no frames no longer crashes Kettle.
- Broadcast with no panes no longer targets a phantom pane.

### Added

- `scripts/gen-icons.sh` regenerates the PNG icons from the SVG (needs
  `rsvg-convert`).

## [2.1.0] — 2026-05-30

### Fixed

- Text renders at the right size on high-DPI displays (it was half size at
  200%), and Kettle rescales when moved between monitors.
- Windows and Linux: the window shows Kettle's icon in the titlebar, taskbar
  and Alt-Tab.

### Added

- WSL as the shell: `command = wsl.exe -d Ubuntu` (see `docs/CONFIG.md`);
  `login-shell` no longer adds `-l` to `wsl.exe`.
- The Lua `pane_close` event:
  `kettle.on('pane_close', function(pane_id) … end)`.

## [2.0.0] — 2026-05-30

### Changed

- Breaking: with no `shell` configured, Windows opens PowerShell 7+ instead of
  `cmd.exe` (from 1.47.0); set `shell =` to override.

### Added

- OSC 9;4 progress (`ESC ] 9 ; 4 ; <state> ; <pct> ST`, sent by pwsh 7
  `Write-Progress` with `$PSStyle.Progress.UseOSCIndicator = $true` and by
  `winget`) drives the Windows taskbar button for the focused pane: normal,
  error, indeterminate or paused, 0–100%. Other platforms ignore it.

Also includes the 1.47.0 changes: the close-split freeze fix and crash logs.
