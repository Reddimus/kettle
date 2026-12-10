This archive is condensed to user-visible changes; for the full original notes, run `git show aa51f714954341fecfe3a10b1c8ede7fca819c26:docs/changelog/CHANGELOG-5.x.md`.

## [5.9.0] — 2026-11-03

### Added

- Explain missing hook cards in MCP shelf receipts with fixed `card_reason`
  words and guidance, without exposing card text or unknown reason words
  (#760, #764).
- Document `agent-setup --launch-codex` and `--launch-claude` as stable
  wrapper interfaces, shown in help, that keep arguments, environment and the
  agent's exit status (#760).
- Add `agent-setup --print --form wrapper` for user startup files and
  `--form entry` for programs that start an agent themselves, such as ccx.
  Entry scripts refuse to run when named `claude` or `codex` (#760).

### Changed

- Report a user's own `claude` or `codex` function in
  `agent-setup --status`, and don't claim Codex cards when that function runs
  first. zsh and fish record `KETTLE_OWN_*` hints for status only; aliases are
  not checked, and the hints never affect admission (#760).
- Extend Linux cardless-launch notices to Claude Code version, executable and
  display-server failures, and Codex native card-preparation failures (#760).

### Fixed

- Keep new Linux windows under their original taskbar identity after an
  update replaces the running executable, including renamed builds.
- Include current Settings values in macOS accessibility row names.
- Match symbolic shortcuts such as imported Terminator `Ctrl+Plus` when Shift
  produces the symbol, keeping explicit Shift bindings and the layout's
  character.
- Report why a file's hook card is unavailable when its pickup is lost while
  Kettle waits for file metadata.
- Keep existing aliases when sourcing generated bash and zsh agent functions
  or wrappers, instead of failing to parse the function.
- Keep Fish command correlation on when the integration's source path
  contains `cx` or `ctrl-x`.
- Reconnect SSH sessions using the final `-F` configuration and keep login
  names containing `@`; offer no clone when source bindings or Match tags
  cannot be reproduced.
- Refuse to reconnect container sessions with relative client configuration
  paths.
- Treat PowerShell's `-ec` encoded-command alias as a one-shot command, while
  keeping `-NoExit` sessions interactive.
- Give cards to interactive Claude Code launches on Linux using
  `--dangerously-skip-permissions`, `--add-dir`, `--mcp-config`, `--ide`,
  `--debug` and the other supported interactive flags instead of falling back
  to the media shelf (#759, #761). `--strict-mcp-config` stays refused because
  it hides `kettle_show`.
- Say when an unknown option, `--bare`, `--safe-mode` or `--strict-mcp-config`
  leaves an interactive Claude Code launch without cards. The stderr notice
  never includes option values or prompts; images and diagrams still reach the
  media shelf (#759, #761).

## [5.8.2] — 2026-11-02

- No user-visible changes.

## [5.8.1] — 2026-11-02

### Fixed

- Update the coordinated Mermaid and SVG renderers, including inherited
  baselines in nested SVG text.
- Keep the notarized macOS archive within the existing updater's entry limit
  as bundled license notices grow, keeping every notice and the seal.

## [5.8.0] — 2026-11-01

### Added

- Opt-in Unicode 18 extended-grapheme cells with DEC mode 2027, off by
  default. Joined emoji, regional-indicator pairs, combining sequences and
  Indic conjuncts keep one leading cell through rendering, copying, search and
  reflow; a late VS16 can widen a cluster.
- DEC left/right margins, column editing, horizontal index, reverse
  wraparound, protected cells and selective erase, rectangular
  copy/fill/erase and attribute operations, mode save/restore, special colours
  and screen reverse. Status reports describe only supported modes.
- Software keyboard lock (KAM) and send/receive mode (SRM). Local echo
  reaches the terminal before the matching PTY write, rejected input is never
  echoed, and recovery actions still work while the keyboard is locked.
- Versioned command-begin/end correlation in the bundled shell integrations.
  Control clients can require it before submitting input; older integrations
  keep their fallback.

### Fixed

- Show update notices in a compact capsule with rounded Details and Close
  controls; longer messages use a rounded card with room for translated text
  and large fonts.
- Keep video moving through gaps in its audio timestamps.

## [5.7.1] — 2026-10-31

### Fixed

- Stop the cursor at the scroll margins for CUU, CUD, CPL and CNL whether or
  not origin mode is on, as xterm does; 5.7.0 did so only under origin mode.
- Save and restore origin mode with the cursor on DECSC/DECRC, `CSI s`/`CSI u`
  and mode 1049, keeping a restored cursor inside the margins.
- Reset the margins and home the cursor on DECALN (`ESC # 8`).
- Ignore a scroll region (DECSTBM) entirely below the screen, as xterm does.
- Honour linefeed/newline mode (LNM, mode 20): LF, VT and FF return to the
  first column, and Return sends CR LF.
- Save and restore the cursor with xterm's private mode 1048.
- Keep `Esc cancel` visible in the key hints of pickers and title editors in
  narrow windows; middle hints drop first.
- Announce the About panel to screen readers as "About Kettle".
- Let Linux screen readers read each Settings value and the text, caret and
  selection of title editor and picker fields, and let any screen reader move
  that caret or change that text.

## [5.7.0] — 2026-10-30

### Added

- Edit every modal text field like the search bar: titles, the command
  palette, SSH, the layout and theme pickers and Settings paths have a caret,
  selection, Home/End, word movement and deletion, cut/copy/paste, mouse
  placement and drag selection, horizontal scrolling and IME composition
  anywhere in the text.

### Changed

- Never let an older release become the latest once a newer one is published.
- Make secondary text and icons meet WCAG AA contrast (4.5:1 for text, 3:1 for
  icons) in every bundled theme: shortcut hints, About and update details,
  empty states, theme labels, tab titles, tab and toolbar buttons, search
  labels and completion details.
- Keep dimmed text in inactive panes readable, without making faint text
  clearer than in the active pane.
- Show scroll arrows on a menu too tall for its window.
- Spanish: "Editar grupo de paneles:", the shorter "Atajos" Settings tab where
  the full label cannot fit, and translated built-in theme names.
- Share one control-sequence stripper between `kettle exec` (and MCP
  `kettle_run`) and session logs. Session logs now also drop 8-bit C1
  sequences and a stray string terminator, and exec counts every byte toward
  its 64 KiB recovery bound.
- Update dependencies within their version requirements, including wgpu
  30.0.1 and notify 8.2.1.
- Decode kitty and iTerm2 images in stages, cutting the peak memory of a
  maximum-size image from about 392 MiB to 168 MiB, and hold each terminal to
  a 192 MiB decode ceiling so one pane's images can't make another's fail.
- Dismiss pickers, editors, hints and Settings consistently on an outside
  click, without the click also acting on what is under it; confirmation
  dialogs stay open. Long field labels end in an ellipsis instead of being
  clipped.
- List "Paste primary selection" in the command palette only on Linux.

### Fixed

- Refuse a symlinked update backup directory during recovery.
- Stop enumerating update and backup trees once they exceed their entry
  limits, and reject a stray backup file first.
- Let Windows update cleanup finish when the payload is exactly at its size
  limit.
- Keep two macOS updaters with different state directories from both
  replacing the app.
- Show Sixel HLS palette colours correctly, and refuse a Sixel image whose
  declared size cannot be reserved.
- Keep trailing spaces in `text:` key bindings.
- Make a theme or finite scrollback saved in Settings stick, instead of being
  overridden by a `palette = NAME` or `scrollback-infinite` line on the next
  load.
- Import Terminator punctuation shortcuts and `[keybindings]` full-screen
  accelerators.
- Follow the sun correctly near the poles, and apply a forced light or dark
  theme even when the solar schedule lacks coordinates.
- Say how to enable shell integration when an agent's `run_command` times out
  without it.
- Keep titles, prompt marks, clipboard writes and notifications working in
  every pane while other panes hold all image memory.
- Stop an image or control string refused for lack of memory from printing
  the rest of its payload as text.
- On macOS, remove update leftovers through descriptors held since their
  ownership check, so a tree renamed into their place is never deleted.
- On Linux, stop descendants that left the session with `setsid()` when
  `kettle exec` times out or is cancelled.
- Deliver end-of-file from `kettle exec` to a program reading a canonical
  line even when a terminal reply arrives first.
- Report a stdout write failure during `kettle exec`'s final output grace
  after a timeout or cancellation.
- Refuse `kettle exec` geometry over 4,096 columns or rows, or 262,144 cells,
  and read Linux process names as bytes during teardown.
- Show an artifact from the legacy agy edit tools only when its sidecar
  metadata says it is user-facing.
- Launch `kettle-console` without waiting when grouped short options include
  one that takes a value, such as `-mTwork`.
- Report a config file that cannot be looked up as a validation error in
  `kettle check-config`, and write the first-run config privately and
  atomically.
- Bound the SSH host table's name padding.
- In the MCP server, stop and report failure when writing to stdout fails,
  letting running tools stop their processes first; return a smaller-limit
  error instead of truncated control results; accept integers written as
  `5.0` or `5e0`.
- Check every parent directory of the media worker before trusting it, and
  on macOS keep refusing signature checks while any earlier check is stuck.
- Trust a sticky temporary directory for video frame export only when you or
  root own it, and keep staging names short.
- Notice a shell's exit even while it keeps output readable, and kill and
  reap shell probes that time out.
- Keep images anchored when a top-anchored scroll region moves them into
  history over several batches.
- Read legacy Escape-prefixed keys as one key, and keep Alt-Tab from
  consuming a completion request.
- Delete kitty images by relative z-index correctly, and allow replacing a
  placement whose chain passes through the placement it retires.
- Keep trailing dot components in file links, strip `(line)` and `(line,col)`
  suffixes, and recognize expanded Windows home directories.
- Revalidate a recording path after taking its lock.
- Bound the regex work in each forward-search step.
- Recognize grouped short options containing `-f`, and `<` or `>` right after
  them, in the zsh startup guard.
- Keep `ESC \` ending a message after a repeated ESC, and report working
  directories verbatim on Unix.
- Grow kitty upload buffers geometrically within their bound and charge the
  memory they actually allocate.
- Hold the staging lock until a state file is published.
- Refuse a Kettle state directory component that is another user's directory
  or symlink, while following your own symlinks.
- Run container reconnects with `/bin/sh` inside the container, and offer no
  reconnect when the session can't be reproduced (Docker TLS options, relative
  or drive-relative SSH identity and config paths, `-S` and `ControlPath`).
- Fix a crash when a pane closes after a font change and before the next
  frame.
- Apply PNG and APNG background limits before reading their metadata, and
  keep 32-bit Linux from overflowing on a 1080p wallpaper.
- Draw the cursor on its row's shaped baseline, draw no underline or
  strikeout on concealed cells, and keep glyph shaping offsets.
- Place the search caret, pointer and selection correctly inside ligatures.
- Size and place toasts and remote receipts from their measured text, and
  wrap long failure messages.
- Keep a confirmation dialog's focused button fully visible.
- Keep up to 30 combining marks per cell in snapshots, and the mask
  foreground on non-sRGB surfaces.
- Keep files that survived an interrupted Unix install in its provenance.
- Keep multi-line command buffers whole in Fish completion, and emit no
  command-start mark for an incomplete PowerShell command.
- Keep the PowerShell integration working when a profile turns on strict
  mode.
- Depend on Arch's `wayland` package, which provides `libwayland-client`.
- Bring the security, agent, recording and protocol docs in line with the
  code, and buffer partial output lines per pane in the example `init.lua`.
- Give each screenshot its own destination and report a failed capture.
- Keep a zoomed pane's font when duplicating it.
- Run custom URL handlers and the system opener off the event loop.
- Suppress startup titles only on Windows, where ConPTY causes them.
- Hit-test the status bar where it is drawn.
- Return focus to a restarted pane, and keep its directory for WSL launches.
- Redraw after a broadcast that scrolls a pane.
- Tie IME composition to its pane, end it on focus changes, and accept new
  input after a cancelled composition.
- Start recording before restored sibling windows open.
- Keep the new-tab button and tab overflow arrows in step with focus changes.
- Open a second theme picker from the first one's baseline, and keep
  configured theme overrides in previews.
- Run command deadlines before GPU recovery, and wake for the earliest of the
  animation, background and cursor-blink timers.
- Give a screen reader that attaches late a current accessibility tree.
- Keep search on the focused pane after a remote new tab or a tear-off.
- Keep wide and combining characters in trigger matches.
- Hide a vertical tab's close button when it cannot fit, and hit-test tabs,
  tear-off anchors and docking against the tab band as drawn.
- Keep an update notice dismissed in this window when an older update state
  arrives later.
- Keep live config reload working when re-registering its watcher fails.
- Stop reporting mouse motion to the terminal while a menu or dialog owns the
  pointer.
- Resize splits by dragging a divider through the control API.
- Submit `run_command` with exactly one carriage return whatever line ending
  it has.
- Keep a short window's menu at least one row tall, offer Ungroup when any
  pane in the tab is grouped, and accept Space typed as a character in
  Settings, toasts and dialogs.
- Reap layouts opened from the layout picker.
- Deliver keys typed behind a queued paste to the panes they were typed for
  when the broadcast scope changes.
- Hide sibling preview lanes behind the theater and fullscreen viewers.
- Bound a tab handoff to one deadline however it is fragmented.
- Tell Lua plugins `pane_close` for every pane that ends: with its tab, its
  window, or after its shell exits.
- Keep a torn-off tab's font zoom in its new window.
- Keep a client's control response when it half-closes its connection after
  sending a request.
- Wait to write shared session state until a scan of other running builds has
  completed, and clean up their stale sockets.
- Keep a replacement control alias when a stale one is pruned at the same
  time, and prune aliases whose server is gone.
- Refuse a control socket directory that other users can write unless it is
  sticky, saying how to fix it, and remove only a socket you own when binding.
- Stop advertising a control server whose process has exited.
- Never enqueue an audio buffer twice or write one already queued, and keep
  playback from seeking past the last frame.
- Refuse GIF frames larger than the image's screen before decoding, keep
  fractional frame delays, and apply image orientation before fitting.
- Render SVG text kerning, filters, stylesheets and trailing whitespace as
  browsers do, within the memory budget.
- Keep a video's presentation clock honest while frames are pending, and end
  the audio-tail allowance when the sound ends.
- Bound the Linux audio relay's queue.
- Keep the Linux media sandbox from reading or changing other processes'
  resource limits or aiming I/O signals at them.
- Keep runtime incident logs within their size cap after a write failure, and
  record exit incidents without raw error text.
- Send application-keypad sequences for Num Lock-off numpad navigation, use
  the layout's character for shifted keys, and keep wheel scrolling smooth in
  both directions.
- Name new SSH tabs from their destination, quote curly single quotes for
  PowerShell, and reopen closed WSL tabs in their directory.
- Repair read-only owned directories during cleanup through held descriptors.
- Keep every selected cell in split preview lanes.
- Keep the caret on character boundaries after edits, and collapse a
  selection with plain Left or Right.
- Refuse a session save larger than the limit instead of replacing the file.
- Keep Settings numbers within what the config accepts, and show pinned
  devices consistently.
- Clear a failed update's installing state, refresh update status when an
  install finishes, and count artifact download errors as request errors.
- Dismiss a paste receipt and a pending preview independently.
- Stop a Lua plugin's runaway `string.find`, `match`, `gmatch` or `gsub` in
  the safe and restricted sandboxes; the instruction limit now covers pattern
  matching.
- Refuse `io.tmpfile` in the safe and restricted sandboxes, as `io.open`
  already is.
- Give each URL handler callback its own instruction budget.
- Make `kettle-console` reject invalid options and show help or errors before
  returning, as `kettle` does.
- Include config-file recording settings when deciding whether a launch can
  reuse a running window.
- On Unix, export video frames through the output directory checked at the
  start.
- Reconnect a remote pane by running its client with literal arguments, so no
  shell parses host names or values.
- Refuse a JPEG whose decode would exceed the graphics budget before decoding
  it.
- Start kitty animation playback from the selected frame, and restart it when
  the same frame is selected again.
- Keep every cell of an image stretched across more Unicode placeholder cells
  than it has pixels.
- Bound title templates to 4 KiB.
- Reset modes, character sets and the saved cursor on a soft reset (DECSTR),
  and report terminfo capabilities with real escape bytes, so programs that
  probe for undercurl get it.
- Keep scrollback anchors when the window grows.
- Stop an X11 clipboard owner that keeps sending refused data from holding a
  paste.
- Remove a pasted image whose handoff fails after it was saved.
- Report an external viewer that cannot start.
- Stop PDF verification promptly when it is cancelled or runs out of time.
- Fit wide and right-to-left file names on file cards, and keep text aligned
  after a wide character clipped at the left edge.
- Keep desktop notifications working after one fails on Linux.
- Return a cancelled Wayland tab drag to its own window.
- Check a WebP wallpaper's chunk sizes, frame dimensions and memory budget
  before decoding it.
- Try other GPUs of the same model during device-loss recovery.
- Draw IME composition text on its own opaque layer above terminal text and
  inline cards.
- Keep the paste receipt clear of the update toast.
- Make an interrupted Unix uninstall resumable through a private journal of
  verified files.
- Answer OSC 52 clipboard reads in order with the writes before them.
- Show a "Detecting shells…" row in the shell menu instead of waiting, then
  run a held New Tab With Shell action when detection finishes.
- Deliver focus reports that arrive while terminal input is backed up, once
  and in order.
- Let the control API drag panes the same way the pointer does.
- Remove only staging directories an update recorded next to the macOS app.
- Bound the control server's inbox, each connection's queue and the work each
  UI frame takes from them, so a flood of requests can't stall the window.
- Release keys held in a terminal when its window loses focus, and never drop
  a key release owed to it when the paste queue is full.
- Read file-card metadata in the media worker instead of on the UI thread.
- Translate a pasted path for another WSL distribution only through a
  verified mount of the same file.
- Stop Wayland blur discovery from blocking the UI.
- Keep split layouts within the depth that saved sessions can load.
- Keep a concurrently saved session when a backup is recovered.
- Finish a file card whose metadata cannot be read, and keep size and
  explanation in `kettle show` replies for files.
- Leave a saved layout unchanged when another process holds its lock at
  startup.
- Refresh links and search highlights when output lands while a frame is
  being prepared.
- Align the control-message buffers of the legacy tab handoff, and bound the
  Windows access-control entry checks to each entry's size.
- Finish a `kettle exec` recording before returning from a timeout or
  cancellation.
- Keep a media render whose worker answered and exited cleanly when the
  waiting thread resumes late on a loaded machine.

### Security

- Stop PTY children from inheriting descriptors numbered above a lowered
  `RLIMIT_NOFILE` soft limit, and fail the spawn rather than leave any
  unchecked.
- On Linux, run each MCP `kettle_run` in its own supervising `kettle exec`
  process, so descendants that leave the session stop with the command on
  timeout or cancellation. `kettle exec` treats SIGTERM and SIGINT as a
  bounded cancellation (exit 130).

## [5.6.0] — 2026-10-28

### Added

- Open focused media previews' context menus with the mouse or keyboard,
  including in narrow splits.

### Changed

- Announce updates once per release and state in brief top-center toasts.
  Background windows wait; About keeps the status after the toast goes.

### Fixed

- Keep media-preview header expansion available in short and narrow panes.
- Route control-API mouse clicks to the centered media viewer and its menus.
- Deliver update-toast replies to the requesting window after focus changes.
- Keep default journey and treemap labels readable over coloured fills.
- Reopen the installed macOS build from the Dock without closing old
  terminals or adding a window on each repeated reopen.
- Start Linux video promptly when its audio begins later, and keep video
  usable if audio probing stalls.
- End audio at its last decoded sample after a seek.
- Fix Linux accessibility cache signals when panes or tabs change.
- Keep Venn set labels dark on the light checkerboard canvas.
- Use a light Mermaid palette over the checkerboard canvas.
- Keep slow system URL, Help and config launchers off the UI thread.
- Restore the parent menu's selected row and scroll position after leaving a
  submenu.
- Fix dark-theme contrast in event-model headings and event-model/Cynefin
  cards.
- Apply custom window title templates at filesystem roots and when the cwd is
  unknown.
- Keep Linux process scans updating other panes when one argv exceeds its cap.
- Keep Bash single-dash long options when detecting shells for splits.
- Reject shared sticky directories when trusting their contents, while still
  creating private files there safely.
- Offer no SSH Reconnect when a configuration tag cannot be reproduced, so
  reconnecting cannot silently pick another host.
- Keep Linux archives within existing updaters' entry limit while keeping all
  license files.

## [5.5.1] — 2026-10-21

### Fixed

- Large videos no longer stop after a few frames: FFmpeg's output encoding
  uses one thread inside the playback sandbox.

## [5.5.0] — 2026-10-20

### Added

- Codex launches get visual guidance through native prompt hooks. At the end
  of a turn, visuals the agent finished but didn't show appear from a bounded
  private inbox that never scans the repository. New hooks need Codex's own
  trust review.
- Optional agy previews through an explicitly installed native plugin. On
  macOS, agy's native visual artifact writes and edits also reach the media
  shelf; its Mermaid rendering stays. Its hooks don't support inline cards.

### Fixed

- Refresh the updater's TLS certificate verification and trust roots for
  RUSTSEC-2026-0381 and RUSTSEC-2026-0382.
- Remove Codex's private visual inbox when its MCP server receives SIGTERM,
  SIGINT or SIGHUP, or the CLI exits before stdio closes.
- Let programs run inside the signed macOS app request Apple Events
  permission, restoring editor/PDF synchronization. Media helpers stay
  unentitled.
- Accept agy's native artifact write/edit hook payloads, including the
  user-facing flag, so current CLI artifacts get automatic previews.
- Recognize agy's foreground TUI after it redirects stdout and stderr to its
  log. Print sessions and unknown launch modes still get no automatic
  previews.

## [5.4.0] — 2026-10-19

### Added

- Confirmations appear in a centered dialog with a heading, consequence text
  and rounded buttons. Cancel keeps initial focus for close prompts, buttons
  act on release, short windows scroll, Settings stays visible beneath the
  backdrop, and screen readers get only the question and its controls.
- Video cards open paused within 90% of their split, fitted without cropping,
  with a central Play button, compact controls and an accent timeline whose
  seek handle shows on hover or drag. Click the picture or press K to play or
  pause, T for a larger Theater view and F for fullscreen. Esc leaves
  fullscreen before closing.

### Fixed

- Keep agent media cards on after routine client updates: Codex 0.162 and
  later 0.x and Claude Code 2.1.280 and later 2.x use inline cards. A new
  major version needs a compatibility review first.

## [5.3.0] — 2026-10-17

### Added

- `kettle show --inline` prints a card under the command for any program in a
  Kettle pane: an image, SVG, Mermaid or Markdown file, a PDF page, a video, a
  file Kettle does not draw, or bytes on stdin. The command must write
  straight to its pane's terminal from the foreground; through a pipe, a file
  or tmux the item goes to the shelf alone and a note says why.
- HEIC and AVIF photos show, drawn in the confined media worker at the size
  needed and correctly rotated: by Apple's decoder on macOS (AVIF before
  macOS 13 by ffmpeg 7.1 or later) and by ffmpeg 7.1 or later on Linux. With
  an older ffmpeg, or none, they show as file cards.
- PDFs show: `kettle show report.pdf`, an agent's `kettle_show` or a preview
  link puts the first page on the shelf, and the preview pages with `‹ ›`,
  PageUp, PageDown, Home and End. `kettle show --page N`, the agent tool's
  `page` and the control API's `page_index` open another page. The menu and
  `↗` open a private copy in Preview on macOS, or Papers (else Evince) on
  Linux. The hayro renderer runs only in the confined media worker, with a
  fix for crafted files whose nested object streams overflowed its stack.
- A file Kettle does not draw (a document, an archive, audio, or a video with
  no decoder here) shows as a file card with its name, size and why nothing
  was drawn. Show in Finder (macOS) or Show in Folder (Linux) opens its
  folder. `kettle show` and the agent tools report it as `kind: "file"`.
- TIFF images show: the first image, 8 or 16 bits a channel. Floating-point
  TIFFs are not drawn.
- `kettle ctl schema` prints the control protocol's JSON Schema (draft
  2020-12) without a running Kettle: each public method's params and result,
  the error codes and the event messages.

### Fixed

- `list_panes` reports a Markdown file's diagram gallery as `markdown`, and
  the viewer names it "Markdown diagram".
- An agent's inline card shows once in its pane, even when a saved transcript
  is replayed.
- A file is classified by what it is even when its first letters spell an
  image signature: a Markdown file starting `BMI results` or `P1 tasks` shows
  its diagrams. A Graphviz DOT file is reported as a format Kettle does not
  draw instead of a garbled Mermaid flowchart.

## [5.2.0] — 2026-10-17

### Changed

- After an update, launching Kettle opens a window in the new version; windows
  already open keep the old one until they close (#575). While the old version
  runs, the new one leaves it the restorable session, pending remote commands
  and the old agent files. On macOS a Dock click still returns to the running
  app.
- Update notices are a small chip at the end of the tab bar instead of a
  full-width banner, so no pane is resized (#576). It reads "Update v5.2.0",
  "Restart for v5.2.0" or "Update failed", and a click opens a menu with the
  facts, the release notes and Dismiss. `open_update` and `dismiss_update`
  work from the command palette while a notice is active, About lists the
  update status, and screen readers can reach the chip. Opening the release
  notes no longer dismisses the notice.
- Drop the unmaintained `ttf-parser` (RUSTSEC-2026-0192); the vendored
  cosmic-text moves to fontdb 0.24.

### Fixed

- Keep a pane open, and Kettle running, when a program prints binary data,
  floods bells or titles, or stops reading the replies to its queries.
- Stop a rectangular selection dragged past a split's right edge from
  aborting Kettle, and a runaway Lua callback from escaping its budget.
- Render Mermaid sequence diagrams with a bare `%%` comment instead of hanging
  the media worker.
- On X11, paste text of 1 MiB or more that `xclip` put on the clipboard,
  instead of freezing for about 16 seconds and pasting nothing.
- Delete, erase and scroll only the cells and history a program asked for,
  clear both halves of a cut wide character, and copy wrapped wide characters
  from their own row.
- Move the cursor correctly in origin mode and inside scroll margins.
- Replace a reused Kitty image or named placement correctly, refuse cyclic
  placement updates, and share Kitty upload limits across both screens.
- Refuse OSC 8 link targets over 4 KiB cheaply, keep remote `user@host:/path`
  text from linking to a local file, and open a clicked link only inside the
  focused terminal.
- Keep reverse regex searches responsive on long lines, finish searches that
  need several passes, and keep F3 on its match after output moves it.
- Hold typing behind a screenshot paste until its path arrives, so Enter
  cannot run the command first; keep input-method commits with their pane.
- Type Windows AltGr and dead-key characters correctly, keep a Shift-drag
  selection after Shift is released, and count repeated clicks per pane.
- Retry missing glyphs once image memory frees up, keep glyph caches bounded
  in long sessions, and keep large scenes within the GPU's buffer limits.
- Draw the block cursor's character in its own face and height, keep
  confirmation buttons visible with `cell-width`, and scale transparent images
  without dark fringes.
- Finish an X11 tab tear-off when the window manager swallows the release,
  move Search with a docked tab, and drop a tab where it is shown.
- Restore later windows when the first one's command no longer exists, open
  restored windows at the size their budget counted, and save sessions off
  the UI thread.
- Keep every broken-session backup, even several in one second.
- Refuse negative window padding, save a rebind whole at the config size
  limit, and keep the current config when a reload cannot read its folder.
- Reload symlinked configs and profiles, and apply forced or scheduled themes
  at startup and on reload.
- Control API: `wait_for` matches text past the first page, `run_command`
  refuses while the shell is busy, and long output keeps its exit status.
- Time a Bash command line from its start, so long-command notifications fire
  and `run_command` reports the real duration, even for snippets an earlier
  version added to `~/.bashrc`.
- `kettle exec`: reap the process tree when its input writer cannot start,
  and keep control characters inside escapes with `--strip-ansi`.
- Keep agent integrations that another Kettle of the same version installed,
  and never wait for the install lock on the UI thread.
- Hold GIF frames and SVG, Mermaid and Markdown renders to their limits, play
  MP4 files with unusual display transforms, and refuse video durations that
  overflow.
- Bound decompressed Linux update archives, extension records included.
- Install the binaries just built when `CARGO_TARGET_DIR` is set, and suggest
  `kettle --write-default-config` on first run.
- Write crash logs even when stderr is closed, and report a startup stall
  when a hook blocks.
- Tabs in a side tab bar (`tab-position = left` or `right`) reorder by
  dragging.
- A left or right tab bar with more tabs than fit scrolls with `⌃ ⌄` buttons
  and the mouse wheel and keeps the active tab in view.
- Editing a tab title with a left or right tab bar no longer draws the first
  tab's name through the editor.
- In a window too narrow for one tab between the scroll arrows, the active
  tab narrows to fit instead of covering the arrows and `+`.
- Each release is announced, installed or reported as failed with at most one
  desktop notification across all Kettle processes, none of which requests
  attention. A failed automatic install is reported, in your language, only
  after three failed checks; the raw error goes to the log.
- Update checks no longer stop when the clock was ahead at the last check or
  `update-check.json` cannot be written.
- Dismissing an update notice in one window is no longer undone by a check in
  another.
- A window left open across an update no longer announces the version that
  update installed, or reports "update failed" for it on macOS (#574).
  Dismissing a notice no longer stops `update-policy = auto` from installing
  that release.
- A Linux update never installs a release that is not newer than the
  installed one.
- Remote and working-directory labels stay current on a busy machine; a
  process scan that runs out of time is retried with a longer budget.
- `kettle exec --timeout` on Linux no longer runs out of file descriptors
  tearing down several hundred processes and reports a timeout instead of
  exit 125. The cleanup warning names the error.

### Security

- Refuse a dropped or pasted file name that a shell could run as a command or
  read as another file: control characters, non-Unicode bytes, or `%` and `!`
  for `cmd`. A notice says why.
- Refuse config lines that contain a NUL byte; `--check-config` reports them.
- Keep session files owner-only even when another tool loosened them, and
  create private files on macOS without inherited ACL grants.
- Refuse Linux agent executables and npm files that another user may write
  through an ACL.
- Keep export cleanup inside its private staging folder.

## [5.1.0] — 2026-10-15

### Added

- Tear off and rejoin live tabs on supported Wayland desktops, including
  lone-tab windows, with cancellation and destination focus.
- Drop local files from Wayland file managers.
- Open image copies in Ubuntu's Loupe image viewer, with Eye of GNOME as a
  fallback.
- Move a live tab to another window from the command palette, including on
  Wayland, keeping its programs, splits and scrollback.
- Play Linux video sound through a PulseAudio-compatible service, with pause,
  per-video mute, synchronized frames and a visible video-only fallback.
- Show inline agent cards on Linux for Codex 0.162 and Claude Code started
  from a Kettle pane.
- Follow the desktop's reduced-motion preference on Linux, with live portal
  updates and explicit `reduce-motion` overrides.
- Center manual media previews within their split without resizing the
  terminal, or pin the preview beside the terminal, with keyboard navigation
  and focus return. `media-open-mode = lane` keeps the previous layout.

### Changed

- Paste multi-line text straight into a shell, without a confirmation.
  `clipboard-paste-protection` is retired and ignored.
- Open file links printed behind tmux, screen or zellij directly, as in a
  local pane. A path that is not on this computer gets a notice.
- Let Claude Code run `kettle_show` without a permission prompt, as Codex
  already does.
- Show macOS shortcuts with Cmd and Opt in menus, the command palette and
  Settings.
- Keep a pane's lines on screen when a split narrows it: wrapped lines take
  the empty rows below the prompt instead of pushing the top into scrollback.
- Print `kettle ctl: listening for events` on stderr once `kettle ctl events`
  is subscribed.

### Fixed

- Make the title editor, command palette, and theme, layout and SSH pickers
  readable in every bundled theme (renaming a pane in Dracula drew white on
  yellow at 1.08:1).
- Keep the saved workspace when a restored second window fails to open, and
  pass a Settings click to its confirmation dialog.
- Resize sibling windows when the update banner changes, and refresh what a
  screen reader reads after scrolling.
- Type the character an AltGr chord composes, and keep a closed tab's
  snapshot when reopening it fails.
- Keep WSL panes in the right directory when cloned or restored.
- Validate a saved session's size and encoding before overwriting it, and keep
  a dismissed update banner dismissed.
- Bound the update-check cache read, keep window padding from producing a
  negative terminal size, and keep display titles within 256 characters.
- Keep a control-API command's output once scrollback is full, write each
  pane's log to its own file, and reap trigger and URL-handler processes.
- Keep pinned previews open while searching, show recording indicators beside
  a custom window title, and translate the software-rendering title notice.
- Refuse a control-API screenshot of a pane in a background tab instead of
  capturing the whole window.
- Return to the tab you were viewing after confirming a pane's close, and stop
  `Ctrl`+wheel down from enlarging a size-5 font.
- Read a pane's command line with its empty arguments, and reconnect a
  duplicated kubectl or Podman session with its credential selectors and
  storage root.
- Recognize an agent's composer only when it is the one program under a
  nested shell.
- Save state files whose names are long enough to overflow the temporary
  name.
- Play a video whose sound cannot be decoded without its sound, and keep
  playing a 30 fps video's sound after its last frame.
- Report that a video ended only after its worker exited cleanly.
- Bound SVG text and CSS selector work by what each element holds, and reuse
  video frame buffers.
- Keep text after decomposed accents, common in macOS file names, in its own
  column; the block cursor draws those accents too.
- Update a preview's play and pause control at once, and show a wallpaper as
  soon as it decodes.
- Draw terminal text again once images free GPU memory, instead of leaving it
  blank.
- Sample cropped kitty images at their pixel centers, and brighten bold text
  from palette colours a program set at runtime.
- Keep wallpaper GIF frames and still images within the 64 MiB decode limit,
  and keep dark colours in a blurred wallpaper from turning black.
- Refuse a screenshot larger than the GPU texture limit with a clear message.
- Show the whole "Kettle" label in Codex's narrower card gutter, and blank
  cells instead of boxes for a card partly scrolled out of a full-screen
  program.
- Report each zsh command's real exit status, so failed commands are marked
  and notified again.
- Build the media worker in `just install-local`, `just install-recording` and
  the source-install steps.
- Keep the Homebrew-installed macOS app's code signature intact when the
  formula copies its documentation.
- Resize the terminal grid before telling the program.
- Finish a pane's exit on time when a background process keeps writing to its
  terminal after the shell has gone.
- Play kitty animations in Unicode-placeholder and relative placements, and
  stop redrawing once a finite animation has played.
- Keep a pane's `scrollback-bytes` budget after it is widened.
- Keep `log-strip-ansi` logs free of text inside a control sequence that
  follows a very long one, and recover from an unterminated sequence after
  64 KiB of multi-byte text.
- Open the whole file a bare path names, such as `out/report#1.pdf`.
- Report the full match when a regex search spans a very long wrapped line.
- Save Settings changes even when a config has an older spelling of the same
  key further down, such as `copy-on-selection` or `padding-x`.
- Save settings into the part of a Terminator-format config Kettle reads, not
  a trailing `[layouts]` or other ignored section.
- Refuse a settings save that would push the config past its 1 MiB limit.
- Give up on a config lock after half a second when another Kettle holds it,
  instead of freezing the window.
- Apply `keybind = ctrl+shift+1 = …` and its unbind to the `Ctrl+Shift+!`
  spelling winit reports for the same chord.
- List only profile names whose file opens under that name.
- Keep Wayland window dimensions at startup and when tearing off tabs.
- Open pasted screenshots in Kettle without changing the pasted command line.
- Keep Linux desktop notifications visible after sending them on GNOME.
- Paste copied Nautilus files without adding a carriage return to the
  filename.
- Define Kettle's `codex` and `claude` functions in zsh on Debian, Ubuntu and
  Fedora, whose stock `zshenv` mentions `NO_RCS` in a comment.
- Keep `kettle_show` available in Claude Code, which skipped the tool because
  its schema used a top-level `oneOf`.
- Update Rustls to 0.23.46 for upstream TLS fixes (RUSTSEC-2026-0346 to
  RUSTSEC-2026-0349).
- Paste a large screenshot without freezing the window; pastes made meanwhile
  land after it, in order.
- Load Lua modules with `require` in `safe` and `restricted` mode only from
  trusted absolute paths, never the directory Kettle was started in.
- Keep an older running Kettle from replacing a newer macOS app during an
  update.
- Report `kettle exec`'s stop code on macOS when the stop lands just after the
  command ends.
- Refuse `kettle_run` sizes over 512 columns or rows before starting it.
- Retry or uninstall a Linux install that a full disk interrupted, and keep
  `KETTLE_VERSION=latest` from installing a release older than signed
  manifests.
- Keep a trailing space in a directory name a shell reports with OSC 7.
- Open no second window for a bare launch that already opened its own after
  the running Kettle was slow to answer.

## [5.0.1] — 2026-10-13

### Fixed

- Keep light-themed macOS titles clear of the traffic lights while keeping
  native blur, including on macOS 27.
- Leave native fullscreen on the first toggle, including after using the
  green window button, and restore the last windowed size and position.
- Keep paths containing wide characters whole during double-click selection.
- Avoid signaling an already reaped Unix PTY child during pane teardown.
- Keep Command shortcuts from selecting hints, changing vi selection or
  activating menu mnemonics, and stop control-plane typing into a field
  covered by a menu or vi mode.
- Use the actual UTC calendar day for solar theme scheduling, including leap
  years.
- Recognize working-directory, prompt and completion OSCs after repeated
  escapes or intervening controls, and strip those escape prefixes correctly
  in session logs and `exec --strip-ansi`.
- Coordinate Linux installation and removal with the updater, and remove its
  idle lock during uninstall.
- Create missing private data directories with owner-only modes, so agent
  plugins install under a group-writable default umask.

## [5.0.0] — 2026-10-11

### Added

- Inline media cards for Claude Code: `kettle mcp --display`, launched by
  Kettle's Claude Code plugin, asks for a card under the `kettle_show` call.
  Kettle registers one only for Claude Code signed by Anthropic and running in
  the pane the item lands in; the plugin's hook prints it under the call,
  where Kettle paints the image. The model is told only that the media shows
  below the call.
- `kettle agent-setup --print` prints a `codex` shell function to review and
  add to your startup file (bash, zsh and fish, on macOS and Linux). In a
  Kettle pane with Codex CLI 0.159 or a later 0.x, an interactive session
  (fresh, `codex resume` or `codex fork`) gets this Kettle's display server
  for that launch, so `kettle_show` sends media to the pane's shelf; such a
  session does not appear in `codex agents`. Other Codex commands and versions
  run unchanged, and Kettle edits neither your startup files nor Codex's
  configuration. `--status` reports what a launch would get, including Claude
  Code's plugin and policy state, and `--uninstall` prints how to remove the
  function.
- The Codex launch function approves `kettle_show` by name for the launch,
  never the whole server, so media shows under any approval policy, including
  `approval_policy = "never"`.
- Codex shows a card under the call for media it sends with `kettle_show`. On
  macOS with Codex CLI 0.162, the launch function adds a `PostToolUse` hook
  that Codex asks you to trust once; until then, and with other versions,
  media goes to the shelf. A card's provenance tab names the harness that
  printed it.
- "Copy agent setup commands" in the palette (`copy_agent_setup`) copies the
  `codex` function for your shell. In English and Spanish.
- `add-kettle-to-path` (Settings → Agents): a new macOS or Linux pane whose
  `PATH` has no `kettle` gets the running Kettle's folder appended, after your
  own commands; `off` leaves `PATH` as configured.
- Codex previews (`agent-display-codex`, Settings → Agents → Codex previews;
  off by default, needs agent previews): new zsh and fish panes define `codex`
  themselves, so there is nothing to paste. zsh reads a Kettle-owned read-only
  `.zshenv` through a borrowed `ZDOTDIR`, and fish runs Kettle's code after
  your configuration (`fish -C`). A `codex` you define still wins, and
  `kettle agent-setup --status` says whether your saved settings turn it on.
- Claude Code previews (`agent-display-claude-code`, Settings → Agents →
  Claude Code previews; off by default, needs agent previews): Claude Code in
  a new pane gets Kettle's plugin, display server and card hook through
  `CLAUDE_CODE_PLUGIN_DIRS`. Kettle changes none of Claude Code's settings
  and adds nothing while Claude Code's managed policy forbids plugins from the
  environment. Settings says why a pane gets no plugin.
- `kettle ctl get_state` reports `caller`: whether the connecting process runs
  in one of this Kettle's panes, judged from the process tree, not from what
  the caller says. Every pane starts with `KETTLE_PANE_ID` and `KETTLE_PID`,
  set after your `env` entries; they are hints, never proof.
- `kettle ctl` and `kettle mcp` pick the Kettle they run inside first, then
  the one `KETTLE_PID` names, then the newest. A Kettle chosen by `--pid` or
  ancestry is the only one tried, and a client checks that the server is the
  process its registry entry names. Clients started with a stripped
  environment still find their server.
- Agent previews (`agent-display`, Settings → Agents → Agent previews, or
  `--agent-display on|off`) let agents show media without reading the screen
  or typing. On its own it starts a display-only control server that refuses
  reads with `display_only` and mutations with `read_only`. Turning it on
  applies at once; turning it off applies at restart. `--agent-server off`
  alone also turns previews off, and `get_state` reports
  `policy: {server, display}`.
- Inline cards draw in Grid and Legacy text modes with their own image budget,
  separate from terminal images; running out of it leaves text usable.
- Kitty graphics capability queries decode the image and reply with its id at
  once, keeping stored images and placements, with chunked transfers, quiet
  replies and synchronized output supported.
- Video paste receipts check the file's content first: text or still images
  named as videos get no video card, while movies renamed to another video
  suffix still work.
- `kettle show PATH` (or stdin, with no path or `-`; `--mermaid` for Mermaid)
  and the `show` control method send an image, SVG or Mermaid diagram to the
  media shelf of the pane they run in, needing only agent previews. Media too
  large for one request is refused, never cut short. A sender Kettle cannot
  place is labeled unverified with its program name and, on macOS, its code
  signer. Each pane keeps up to eight items (the least recently viewed goes
  first), `list_panes` reports them, showing the same file again replaces its
  item, and `--key` (an agent's `key`) names the item to replace. A push never
  opens anything on screen. Previews run on macOS and Linux; elsewhere the
  worker says `unsupported_platform`.
- `kettle_show` takes inline Mermaid source (`mermaid`) as well as a `path`,
  and the full MCP server (`kettle mcp`) offers it too. Its instructions match
  where the server runs: in a Kettle pane, in tmux, or elsewhere.
- `kettle mcp --display` offers agents one tool, `kettle_show`; it cannot read
  the screen, type or run anything.
- Quick select labels each inline card in the focused pane and opens it when
  picked, and screen readers hear each card as a button named for its title,
  kind, size and sender. In English and Spanish.
- Right-click an inline card for Open, and Open in Preview on macOS or Open in
  Image Viewer on Linux with Eye of GNOME. The viewer gets a private PNG copy
  of what Kettle shows, and only Apple's Preview or a root-owned
  `/usr/bin/eog` is used. Copies are kept to the newest 32 and 128 MiB and
  deleted when Kettle quits. The lane's `↗` does the same.
- The first inline card you see says "Click to open" for ten seconds, once:
  Kettle records it in `ui-tips.json` beside the config file.
- The pointer turns into a hand over a card a click would open, and the card
  gets an accent outline.
- Clicking an inline card opens its item in the pane's preview lane; the
  program behind it sees neither press nor release. Shift-click selects text,
  and the wheel, or a press on a card that appeared under the pointer less
  than half a second ago, acts as if the card weren't there.
- Preview lanes: `open_media_shelf` (palette: "Open media shelf";
  `Ctrl+Shift+Cmd+I` on macOS) opens a lane along the bottom of the focused
  pane, about 40% of it, on the newest item. The terminal shrinks so nothing
  is covered, and keys still go to it. The header browses (`‹`/`›`), opens
  the item outside (`↗`), collapses the lane to a strip (`▾`) or closes it
  (`×`). The terminal keeps at least 20 columns and 5 rows. Lanes are per
  pane and never saved. `preview-lane-side = right` opens lanes beside the
  terminal. Screen readers hear lanes and their buttons. A pane titlebar marks
  unopened items as `▣N`, and the window title counts them.
- A preview lane can show an SVG or Mermaid diagram's source (`≡`), redraw the
  picture on another background (`◐`), copy the picture or source (`⧉`) and
  re-read the file (`↻`); also as `preview_source`, `preview_canvas`,
  `preview_copy` and `preview_reload`. In English and Spanish.
- Zoom and pan a preview: `−` and `+`, a pinch, or Cmd+wheel (Ctrl+wheel off
  macOS) zoom at the pointer, the wheel or a drag pans, and `⤢` fits. Also as
  `preview_zoom_in`, `preview_zoom_out` and `preview_fit`.
- An agent's Mermaid card shows the new picture when its lane redraws it on
  another background.
- Preview a diagram an agent printed: `/copy` it in Claude Code or Codex and
  use `render_clipboard_as_diagram`, or select it and use
  `render_selection_as_diagram` (also on right-click). The agent's labels and
  wrapping are taken back off.
- Markdown diagram galleries: `kettle show notes.md`, an agent's
  `kettle_show`, a link or quick select opens a Markdown file's Mermaid
  diagrams (up to 32, each up to 64 KiB, in a file up to 1 MiB) as one
  gallery, as do several diagrams copied or selected together. Page with `‹`
  and `›`, Page Up and Page Down in a focused lane, or
  `preview_previous_diagram` and `preview_next_diagram`; `↻` re-reads at the
  diagram shown. The `show` method's `markdown_index` opens a page. In English
  and Spanish.
- `focus_preview` ("Focus preview") gives a preview lane the keyboard until
  Esc: arrows, `+`, `-`, `0` and `c` move, zoom, fit and copy.
- Drag a preview lane's edge to resize it; the terminal keeps at least 20
  columns and 5 rows.
- A zoomed preview sharpens a moment after it stops moving.
- Preview a file without an agent: `preview_link` (palette: "Preview a file
  in Kettle") labels the image, SVG and Mermaid files in the focused pane, and
  typing a label previews one; right-clicking a link to one offers "Preview in
  Kettle". A link from another machine's pane is refused, and one from behind
  tmux, screen or zellij is asked about first. Your preview goes ahead of
  agents'. In English and Spanish.
- `preview_clipboard_path` (palette: "Preview the copied file in Kettle";
  Shift+right-click "Preview Copied File") previews a copied file, path or
  `file://` link. `preview_next`, `preview_previous` and `close_preview`
  browse and close the focused pane's lane.
- Shift+right-click on selected text, or with nothing selected, opens the
  menu; off the selection it still extends it.
- The media worker classifies a file by content, raster or SVG, whatever its
  name, and says what it rendered. Kettle and its worker speak media protocol
  7; a worker from an older build is refused until Kettle restarts.
- `kettle ctl get_state` reports `media`: whether media previews are
  available (`available`, `worker_missing` or another fixed reason). Kettle
  looks for its media worker only beside its own executable and checks the
  file, and on macOS its code signature, before trusting it.
- `kettle-media-worker` is built with the workspace and ships beside the
  terminal in Unix packages. It closes inherited descriptors, turns off core
  dumps, lowers its resource limits and ends if its parent stalls; each job
  runs under deadlines and a 768 MiB memory limit.
- The media worker renders PNG, JPEG, WebP, BMP and a GIF's first frame,
  taking the format from the content, checking the size before decoding, and
  scaling down to fit without enlarging.
- The media worker renders Mermaid diagrams, every family merman 0.8.0 pins,
  in the pane's colours with bundled Fira Sans: `kettle show diagram.mmd`, a
  small one on stdin, or an agent's `kettle_show`.
- The media worker renders SVG with resvg, with no DTD, scripts, foreign
  content or outside references (files, network, data URLs). Documents that
  would expand, nest or allocate past fixed limits are refused up front.
  Results are at most 1024 pixels a side and a million pixels, and text uses
  bundled JetBrains Mono. A job can supply up to eight outline font files
  (32 MiB each, 128 MiB total); no host fonts are used. Results report
  `FontFallback`, `MissingGlyphs` and `uncovered_scripts`.
- Linux installers and package templates install the media worker with
  `kettle`, and updates replace the pair; the first restart after a Linux
  4.9-to-5.0 update installs the worker. macOS updates swap the whole bundle.
- `kettle ctl dispatch_ui_key` drives quick-select hint mode too.
- In quick-select hint mode (`Ctrl+Shift+H`), Shift while typing a label opens
  a path in the default app and copies a URL; a plain label opens a URL and
  copies everything else. A path resolves from the pane's directory and is
  copied instead when it names another machine's file, covers part of a name
  or climbs with `..`; behind tmux, screen or zellij Kettle asks first. On
  Windows path hints are copied.
- `language` (`auto`, `en`, `es`; Settings → Behavior → Language) chooses the
  language of Kettle's own text: Settings, menus, the macOS application and
  Dock menus, prompts, notifications and screen-reader names. The Linux
  desktop entry has Spanish too. CLI output stays English. `auto`, the
  default, follows the system locale; a change applies at restart.
- A theme picker: type to filter the 500+ bundled themes or move with the
  arrows, and the window previews the selection. Enter keeps it and Esc puts
  back the theme you started with. Unfiltered, it lists the current
  appearance first, each theme beside its closest match, tagged dark or light.
  Open it from the Settings Theme row, right-click → Theme…, the palette's
  "Choose theme…" or the `open_theme_picker` action.
- `kettle video-frames clip.webm -o sheet.jpg` and the full MCP server's
  `kettle_video_frames` return a contact sheet of a video's frames, each
  labeled with its time. Kettle reads GIF, APNG and animated WebP itself, and
  MP4 and QuickTime on macOS through AVFoundation; other videos need your own
  ffmpeg and ffprobe, found only in fixed trusted places and run contained.
  Kettle never installs them, and the display server never offers the tool.
  `--start` and `--end` narrow the window, `--at` takes one frame, `--count`
  takes 1 to 16 (9 by default), and `--max-edge` sets the longer edge, up to
  2560 pixels (1568 by default).
- Agents and `kettle show` can show a video as its middle-frame poster with a
  play glyph and its length; the lane, `kettle show` and `kettle_show` report
  its size, codec, length and sound. Quick select and the menus offer common
  video files. Without a decoder, the notice says to install ffmpeg.
- The media worker confines itself before reading a job (Landlock and seccomp
  on Linux, a Seatbelt profile on macOS) to the job's files and a trusted
  video decoder, with nothing to write or connect to. Video is decoded only
  inside it; on a Linux kernel without Landlock, videos are not shown while
  images and diagrams still are.
- A video card's menu and the lane's open button open the video in QuickTime
  Player on macOS or `/usr/bin/mpv` on Linux, never your default app, from a
  private, checked copy (up to 4 GiB, leaving 2 GiB free, quarantined on
  macOS, deleted when Kettle exits). It opens paused.
- Play a video in its lane with `▶` (Space while the lane has the keyboard, or
  `video_play`): up to 1080p and 30 frames a second, in a sandboxed worker. On
  macOS, MP4 and QuickTime play with sound kept in sync with the output
  device, Bluetooth included; `♪` (M, or `video_mute`) mutes it. Elsewhere
  your ffmpeg plays the picture only, and the footer says why there is no
  sound. `‖` pauses, the bar under the picture seeks, Left and Right step five
  seconds, and screen readers get the bar as a slider. Playback pauses when
  the lane is hidden, holds the last frame, and at most two lanes play at
  once. It never starts on its own; a control client or Lua script may pause
  or mute it, never play, move or unmute it.
- The `preview_play` action plays a silent eight-frame preview of a video
  until `■` stops it. With `video-preview-hover = on`, resting the pointer on
  the picture loops a played preview for up to four seconds, unless
  `reduce-motion` says otherwise: `auto`, the default, follows macOS's Reduce
  Motion and holds it back on Linux; `off` allows it there.
- `kettle ctl get_state` lists a worker's video decoders under `media.video`.

### Changed

- A pasted or dropped video's poster is made by the sandboxed media worker on
  macOS and Linux. macOS no longer asks Quick Look, so WebM and other videos
  AVFoundation cannot read get a poster when ffmpeg is installed. On Linux it
  comes from your ffmpeg, otherwise from your file manager's cached thumbnail
  when it matches the file.
- JSON replies from control, MCP and other commands keep their keys in the
  order Kettle writes them instead of alphabetically. `kettle exec --json`
  events keep their bytes.
- The control server checks each request's permission before anything else.
  A refusal comes before parameter errors, a failed `subscribe` no longer
  switches to the event stream, and a `read-only` refusal reads "This
  connection cannot perform control mutations."
- A media render no longer holds two copies of its source image while
  starting the worker.
- Building Kettle from source needs Rust 1.95 or newer (was 1.89).
- Image rendering reuses retired textures for same-size replacements and
  frees decoded pixels separately from the GPU cache.
- A clicked file link or path in a pane connected to another machine (ssh,
  mosh, a container or a remote client, also through `sh -c`, `env` or
  `sudo`) no longer opens the local file of the same name; Kettle says it
  names a file there. Behind tmux, screen or zellij, Kettle asks first. Web
  and mail links open as before.
- Kettle no longer opens programs or shortcuts from terminal links: a
  `file://` link, OSC 8 link or path to an `.exe`, `.app`, `.lnk`, `.desktop`,
  `.rdp`, script, executable without a document extension (`a.out`), macOS
  alias or Linux launcher is refused with a notification. Symlinks are judged
  by their target, names are read as Windows reads them (`payload.exe.`), and
  a custom URL handler gets a file link only after the check. A file link's
  `?query` or `#fragment` is no longer passed on, and one with an encoded `/`
  or `\` (`%2F`, `%5C`) is refused.
- `TRANSLATING.md` explains how Kettle's text is translated and reviewed;
  every Spanish message has been reviewed in context.
- The tab bar's numbered fallback label (`tab 2`) and an untitled pane's
  screen-reader name follow the UI language; `kettle ctl` keeps `tab 2`.
- The right-click menu's Theme submenu is now a Theme… row that opens the
  theme picker.
- Screen readers read a picker row's hint after its name, such as a command's
  shortcut or a theme's appearance.
- `next_theme`, `prev_theme` and ←/→ on the Settings Theme row stay with the
  current appearance and step through themes by likeness instead of by name.
  `toggle_light_dark` still switches appearance.
- Close confirmations name the tab or window and count correctly: "Close tab
  with 1 pane?", "Close window with 3 panes?". The paste prompt says "1 line"
  or "2 lines".

### Fixed

- `login-shell = true` with no `command` no longer crashes Kettle at launch
  on macOS and Linux; `login-shell` adds `-l` only to a shell a `command`
  names.
- `kettle mcp` lists its tools to clients on MCP 2026-07-28, including current
  Claude Code, by adding the `ttlMs` and `cacheScope` fields that revision
  requires.
- `kettle ctl send_mouse` with `button` `back` or `forward` reaches a
  mouse-tracking program as the physical Back and Forward buttons do.
- A mouse Back or Forward release reaches a program only after a press it
  received.
- Every mouse press a program receives gets exactly one release, in its own
  pane: across focus changes, with two buttons held, when Shift is pressed
  partway, and when Kettle ends a drag itself (focus loss, search or a menu
  opening, a read-only or reset pane, a tab moving windows).
- `kettle ctl`, `kettle mcp` and other control clients keep finding running
  servers after many sessions: servers unlink their socket on exit, and
  leftover sockets from earlier releases are cleaned up.
- A paste receipt and a pending video preview move with their tab when it is
  torn off, moved or docked.
- Dragging a tab onto another window docks where its tab bar is painted, and
  the split preview while dragging a pane matches the split it creates.
- Spanish: pasted-path receipts say "Ruta de imagen" and "Ruta de video", and
  "Ocultar el puntero al escribir" replaces "ratón".
- Automatic window accents follow a palette change that keeps the theme's
  name, and a window keeps a new accent after a GPU renderer rebuild.
- An opaque context menu, Settings panel or paste receipt over the cursor
  hides the whole cursor.
- macOS: a window move reported while Kettle handles a key event no longer
  aborts it.
- Kitty transmission and placement replies come after the image is actually
  stored or placed, with errors for missing images or parents, invalid data
  and refused storage; chunked replies keep their ids and quiet settings.
- Kitty animation frame uploads and composition reply after the animation
  updates and report the real one-based frame number. Invalid frames or
  rectangles leave pixels intact, and zero composition sizes use the full
  canvas.
- Torn-off windows reserve automatic accent colours even without the
  presence registry, closing a window frees its colour, and a full palette
  avoids the original window's colour.
- macOS: dragging a released single-tab window by its tab keeps the press
  point under the pointer and can dock into a sibling window in the same
  gesture.
- macOS: native caption drags of a single-tab window can rejoin another
  window when the tab bar is hidden, Escape cancels, and docking accounts for
  each display's scale.
- New Kitty image ids stay usable at the image-count and memory limits by
  reclaiming old images, unplaced ones first.
- Kitty relative placements use the exact parent named by `Q=`.
- Retransmitting a Kitty image id retires its old placements and animation
  with the first accepted chunk.
- Kitty frame composition uses the right offsets, new frames default to 40 ms,
  and edits with no delay keep the existing timing.
- Kitty root-frame edits refresh existing physical, virtual and relative
  placements.
- Kitty animation edits work while the GPU cache still references the pixels.
- Partial Kitty animation frames keep the full canvas size, and a frame that
  doesn't fit the memory quota is refused without changing the image.
- Small terminal images load when the remaining quota holds their decoded
  pixels, rather than the maximum image size.
- macOS: a video preview helper that exits before reading its request can no
  longer close Kettle.
- Linux: video posters cached by tumbler (Xfce's thumbnailer) are used.
- A video paste after an update replaced Kettle no longer sends the old
  build's request to the new build's helper; previews wait for a restart.
- Opening the current directory in the file manager works for a folder whose
  name holds a space or `#`.
- `file://` links and OSC 7 working directories are checked after decoding
  their escapes, so `.%2e`, `%2F%2Fhost`, `%00` and an encoded `/` (or `\` on
  Windows) are refused. A local WSL share is still accepted as a working
  directory.
- A path in quotes or backticks is one link and one quick-select target,
  spaces included: `"docs/annual report.pdf"`, Python's `File "/my app/x.py"`
  and `` `out/report #1.pdf` ``. Quoted prose such as `"see src/main.rs"`
  still links only the path inside it.
- A URL in Markdown code or emphasis (`` `https://…` ``, `**https://…**`) is
  linked without the trailing backtick or asterisks.
- A URL or path the terminal wrapped onto the next row is one link and one
  quick-select target. A program's own line breaks are never joined.
- A path that begins inside a longer token, such as `/bar.png` in
  `foo(1)/bar.png`, is no longer a link. Paths after a space, a bracket, `=`,
  or a list, chain or redirect separator (`PATH=/a:/b`, `&&/usr/bin/x`,
  `>/tmp/out`) still are.
- Quick-select hints and double-click selection take a relative path whole
  (`out/diagram.png`, `C:/out/diagram.png`), and `10.0.0.1/24` stays an
  address.
- A compact paste receipt in a remote pane shows its whole "Remote · local
  path" warning.
- A key that closes or replaces a modal ends an input-method composition
  there, so a late commit can't type into the terminal or the next modal.
- Dragging a pane onto another shows where it will land with the search bar
  closed.
- In the window, tab, pane and group title editors, the input method's
  candidate window opens at the caret.
- A Settings keybind row for an action with several shortcuts shows the same
  one on every launch, the one the palette and menus show.
