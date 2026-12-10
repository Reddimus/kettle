This archive is condensed to user-visible changes; for the full original notes, run `git show aa51f714954341fecfe3a10b1c8ede7fca819c26:docs/changelog/CHANGELOG-4.x.md`.

## [4.9.0] — 2026-10-02

### Added

- `RUST_LOG=warn,kettle::startup=info` prints how long each startup phase
  took, from `main` to the first frame.
- `keybind-yield` (`auto` by default) decides which default chords a program
  in the pane gets while it owns the keyboard; `off` keeps every default chord
  Kettle's, as in 4.8.
- Kettle answers XTVERSION (`kettle(<version>)`), DECXCPR, DECRQSS (SGR,
  scroll region, cursor shape), XTGETTCAP (truecolor, styled and coloured
  underlines, cursor shapes, palette size) and DECRQM for modes 47 and 1047.
  Claude Code now draws with synchronized output, and Neovim finds truecolor
  without `COLORTERM` (over ssh) and draws undercurls.
- Programs can follow Kettle's light or dark theme: `CSI ? 996 n` answers the
  scheme, and DEC mode 2031 reports every change of theme colours, whether
  from `theme-mode = auto`, `toggle_light_dark` or a picked theme. Claude
  Code's automatic theme switches with Kettle.
- `macos-cursor-blink-layer` (`true` by default, macOS only): once a window
  draws nothing but its cursor blink, the window server blinks the cursor and
  Kettle stops drawing. `false` redraws at every blink. `ui_geometry` reports
  who draws the blink under `cursor_blink`.

### Changed

- macOS: an eligible first shell starts before AppKit finishes launching,
  sized to the exact configured grid. Restored sessions and later windows
  start as before.
- Reading `ui_geometry`, or closing a control connection that attached no
  pane, no longer requests a frame. Agents and resize probes must request an
  action when they need a repaint.
- Settings use consistent value text and unit spacing, stable label columns,
  separate label and value ellipses in narrow panels, evenly spaced category
  names, and contextual dependency and timing notes.
- Recolouring trailing blank cells, such as a reverse-video block or a
  prompt's padding, no longer reshapes the row's text.
- A blinking cursor no longer re-uploads shapes or re-prepares text on each
  blink.
- A window whose content is not changing writes nothing to the GPU. On macOS
  the driver then releases its blit pool: memory 3 s after a burst of output
  drops from 365 MiB to 236 MiB.
- On GPUs that share memory with the CPU (Apple silicon, integrated or
  software Vulkan), changed quads and glyphs are written straight into memory
  the GPU reads instead of through a staging upload. Output in the default
  grid text mode no longer re-prepares unchanged chrome text.
- Fonts load on a thread while the event loop starts; the first window waits
  only for font work that is still unfinished. New windows (`Cmd+N`) load
  fonts as before.
- A new window builds each quad and image pipeline once instead of once per
  layer, and macOS no longer decodes the window icon, which it ignores.
- `Shift+Arrow` reaches a program that owns the keyboard (alternate screen,
  mouse reporting, or the kitty protocol or `modifyOtherKeys` away from the
  prompt) instead of resizing a split, so Codex's `Shift+Left`/`Shift+Right`
  and Neovim's `Shift+Arrow` motions work. Jump to prompt, scrolling,
  `Shift+Home/End` and tab switching reach such a program when Kettle's action
  would do nothing. Shell prompts, broadcast input and your own bindings are
  unchanged.
- `Ctrl+Shift+-` and `Ctrl+Shift+_` no longer shrink the font, so `Ctrl+_`
  (undo in Claude Code, zsh, bash and emacs) reaches the program. `Ctrl+-` and
  `Cmd+-` still shrink it.
- When focus has nowhere to go (a zoomed split, a one-pane tab, or no pane on
  that side), `Ctrl+Shift+N/P`, and `Cmd+Opt+Arrow` and `Ctrl+Cmd+Arrow` on
  macOS, reach a program that owns the keyboard if its keyboard protocol sends
  the chord.

### Fixed

- `theme-schedule` switches at its time even while the window draws nothing,
  instead of at the next repaint.
- Focus reports (DEC mode 1004: tmux `focus-events`, Neovim
  `FocusGained`/`FocusLost`, Codex, Claude Code) follow pane and tab focus, not
  only window focus.
- Underlines under detected paths and URLs stay on their text after a pane
  resizes without new output (zooming, splitting or resizing the window).
- A diagnostic incident appears in `<cache>/kettle/diagnostics` only once it
  is complete.
- Holding a key that closes a Kettle modal (Enter in the command palette, a
  dialog, the layout picker or SSH launcher; Escape in vi mode or a Settings
  field) no longer acts again on key repeat, nor does the Escape that cancels a
  drag. Inside a modal, keys that activate, toggle or pick act once per press
  (Space on a Settings toggle, a hint letter, `v` in vi mode); moving keys
  still repeat.
- A cursor position report (`CSI 6 n`) under origin mode counts rows from the
  top margin, as xterm does.
- macOS `Option+Return` is `Alt+Return`, so it adds a newline in Codex, Claude
  Code and zsh's emacs keymap. Where no keyboard mode encodes it, `Alt+Return`
  sends `ESC CR` instead of a bare CR.
- `Ctrl+Shift+Space` toggles vi mode in and out; no `space` chord matched a
  key press before.
- Resizing a split in a zoomed tab no longer moves the hidden panes.
- `Ctrl+Shift+X` on a one-pane tab does nothing instead of setting a hidden
  zoom. Scaled zoom still enlarges the font there.
- An `Alt+Arrow` chord you bind yourself stays Kettle's on Linux and Windows
  even with no pane in that direction.
- Decreasing the font at size 5 no longer raises it to 6.
- Holding a toggle chord (vi mode, zoom, fullscreen, broadcast, read-only and
  the rest) toggles once.
- A control-socket embedder that reconnects as soon as Kettle closes its
  connection is no longer refused when all eight connection slots are in use.

## [4.8.0] — 2026-09-28

### Added

- `split_left` and `split_up` (Ghostty's `new_split:left` and `new_split:up`)
  put the new pane left of or above the focused one. No default keys.
- The right-click menu adds Split Left, Split Up, Close Tab, New Window, Close
  Window, Set Tab Title…, Set Pane Title… and Reset Terminal.
- In the search bar, `Cmd+G` / `Shift+Cmd+G` (`Ctrl+G` / `Ctrl+Shift+G` on
  Linux) step to the next or previous match, and the find shortcut pressed
  again selects the query. Buttons show hover and pressed states.
- The search query has undo and redo (`Cmd+Z` / `Shift+Cmd+Z`, or `Ctrl+Z` /
  `Ctrl+Shift+Z` on Linux). On macOS, `Cmd+Backspace` / `Cmd+Delete` delete to
  the ends of the query, `Ctrl+A` / `E` / `B` / `F` / `D` / `H` work as in any
  macOS text field, and `Ctrl+K` deletes to the end when `vim-menu-nav` is off.

### Changed

- An idle macOS window uses about 97% less CPU and wakes about 30% less often:
  Kettle turns off macOS window restoration ("Resume"), which never reopened
  its windows anyway. `restore-session` is the setting that reopens them.

### Fixed

- Text shaping carries an upstream cosmic-text fix for lines holding several
  bidi paragraphs, such as right-to-left text after a paragraph separator.
- Kettle's shortcuts work while the search bar is open. On Linux,
  `Ctrl+Shift+A` and `Ctrl+Shift+X` split and zoom again instead of selecting
  or cutting the query, and `Alt+1`…`9` switch tabs instead of typing a digit.
- The search bar's text is centered in its buttons and editor, and the query
  no longer jumps a column when the caret moves.
- Clicking a search button no longer takes focus from the query, and buttons
  act on release. Wrap and Invert keep the current match, and Case searches
  again from it.
- CJK and emoji in a search query no longer push the controls out of place,
  and the caret and selection sit on the glyphs.
- Space presses a focused search button instead of typing a space, and its
  label is readable on the accent color. Holding Space or Enter on a toggle or
  Close acts once and no longer types into the terminal after the bar closes.
- The search status no longer flashes `Searching…` on each keystroke of a
  query with no match.
- A search that restarted after output stopped no longer sticks at
  `Searching…` when no match is on screen; it goes on through the history.
- Reset, Clear Scrollback, and Reset and Clear act on the terminal instead of
  typing `ESC c` or `CSI 3 J` into the program, and work on a read-only pane.

## [4.7.0] — 2026-09-28

### Changed

- Scrolling inside a scroll region (`vim`, `less`, status-line TUIs) is up to
  twice as fast.
- An idle window wakes about 0.3 times a second instead of 1.3.
- A confirm bar draws its destructive button, such as Close or Delete, with a
  bold label.
- Output no longer restarts the cursor blink after `cursor-blink-timeout`;
  only typing, pastes, focus and settings changes do, as in kitty and
  Alacritty.
- The first shell starts before the window and GPU are set up, about 50 ms
  sooner.
- `window-width` and `window-height` open a window at exactly that grid (a
  120x36 request used to open at 123x35). The default window keeps its size.

### Fixed

- `theme-schedule` times and the status-bar clock use local time instead of
  UTC.
- An explicit `font-family` or `font-size` wins over Terminator-style
  `font = Mono 10` wherever the lines sit, and the `font` size is clamped to 5
  to 72 points. `--check-config` flags an out-of-range `font` size.
- A `trigger` pattern's `^` and `$` anchor to each row of output instead of
  the whole screen.
- `background-animation = off` freezes the starfield instead of jumping it on
  each repaint.
- Quick-select hint labels use the new font after a font-family change.
- Zooming all panes after a scaled zoom keeps the new size when you leave the
  scaled zoom.
- A mistyped `--profile` is reported with `--gpu-info` and `--config-path`
  even when `--check-update` is also given.
- Disabled menu items and shortcut hints keep 45% of the text color, about
  3:1 contrast on TokyoNight instead of 1.6:1.
- `scripts/gen-starfield.py` writes a 1280×720 loop that fits the 128 MiB
  animation cap, so all 32 frames play; the BACKGROUNDS `ffmpeg` example fits
  too.
- A Lua plugin refuses to load if Kettle cannot remove the unsafe standard
  functions from its sandbox, as documented.
- `just install`, `uninstall`, `install-local` and `install-recording` run only
  on Linux.

## [4.6.0] — 2026-09-27

### Added

- `cursor-blink-timeout` stops the cursor blink after 10 seconds without
  typing or output, leaving the cursor visible; `0` keeps blinking. An idle
  macOS window then drops from about 350 MiB to about 35 MiB and nearly zero
  CPU.

### Changed

- `kettle exec --json` streams large output 3 to 5 times faster with about 70%
  less CPU.
- On macOS, SSH and shell-directory checks read only each pane's own
  processes; an idle window with a blinking cursor uses about 80% less CPU.

### Fixed

- `kettle exec` without `--cwd`, and the MCP `kettle_run` tool without a
  `cwd`, run in the current directory as documented, not your home directory.
  So does `--cwd DIR` when DIR is deleted just as the command starts.
- `kettle exec` accepts a non-UTF-8 working directory on Linux.
- `kettle exec` and the MCP tools built on it stream large output about 100
  times faster on macOS (8 MiB used to take 23 seconds).
- `kettle exec --timeout` warns about undelivered stdout only when output was
  dropped, and a timed-out `--json` run always ends with its exit event.
- A command with an enormous argument list, such as `nvim $(git ls-files)`,
  no longer freezes SSH labels and shell directories in other panes.
- macOS: new tabs, splits and windows no longer pause about 100 ms each when
  Kettle starts from a shell with a high open-file limit (as VS Code sets).

## [4.5.2] — 2026-09-26

### Fixed

- New splits, tabs and duplicates open where the shell is now, and labels keep
  up. A shell that never reports its directory is read from the OS, which can
  lag a `cd` by about 200 ms.
- Directory reports from local shells are no longer dropped after macOS
  renames the host on a network change.

## [4.5.1] — 2026-09-22

### Fixed

- Clipboard pastes fall back correctly for empty or non-text Linux selections
  and keep images and files on macOS.

## [4.5.0] — 2026-09-20

### Added

- Select, copy, follow links, scroll and use mouse reporting while search
  stays open. Clicking another split moves the search there. Copy uses the
  query selection when present, otherwise the grid selection.

### Changed

- The visual bell flashes only the ringing pane and fades over 300 ms.
  `bell-flash-intensity` now measures a CIE L\* lightness step instead of
  blend alpha; the default is `0.03`, so custom values may need raising. Use
  `0.06`-`0.10` for a stronger flash, `0` to disable, or `1` for solid
  foreground.
- Fresh windows target `160x45` cells, fitted within 90% of monitor width and
  85% of height. Explicit sizes and restored geometry win. Set
  `window-width = 98` and `window-height = 35` for the previous size.

### Fixed

- On Linux, zoomed panes pass `Alt+Arrow` to the terminal. Unzooming restores
  directional focus between visible panes.
- Explicit window sizes use logical pixels, keeping columns on HiDPI.
- Linux session scans tolerate processes exiting while `/proc` is read.
- Linux timeout cleanup allows a delayed stop acknowledgement within its 500 ms
  budget.
- Update rustls to fix RUSTSEC-2026-0285.

## [4.4.0] — 2026-09-10

### Added

- `record-max-bytes`, `record-max-files` and `record-max-directory-bytes`
  override the recording retention defaults (512 MiB, 50 files, 5 GiB).
  `record-max-bytes` has a 1 KiB floor and `record-max-directory-bytes` a
  1 MiB floor, so a bare `500` meant as 500 MB can't delete every cast.

## [4.3.1] — 2026-09-04

### Fixed

- Linux self-update installs every manifest-verified
  `docs/changelog/CHANGELOG-<major>.x.md` archive, not only `3.x`, and rejects
  other names and nested entries.
- Unsafe terminal URLs no longer echo their payload into logs.
- Modal overlays appear in the accessibility tree and move accessibility focus
  to the control that owns keyboard input. Confirmations stay above other
  bottom-bar overlays.
- Settings scroll to keep the focused row visible in short windows and
  ellipsize long rows in narrow ones.
- Search selection and pointer mapping account for the painted caret, and
  quick-select keeps paths and URLs containing wide glyphs.
- Large sixel images that fit the configured byte budget are accepted; Kitty
  root-frame edits replace the root instead of appending a duplicate frame.
- Update extraction, activation, config-path and control-directory edge cases
  fail safely without unbounded reads, busy loops, relative private paths or
  mismatched ownership checks.

### Changed

- Minimum contrast is cached per color pair each frame: a 100,000-cell,
  four-color workload went from 76.93 ms to 1.21 ms.
- Glyph-atlas evictions coalesce freed regions in batches, layout-picker
  entries are read once per open, and Kitty deletes skip snapshots when there
  are no relative placements.

## [4.3.0] — 2026-09-04

### Added

- macOS: `Cmd+Opt+Arrow` moves pane focus, as in iTerm2 and Ghostty.
  `Ctrl+Cmd+Arrow` keeps working. `Ctrl+Opt+Arrow` is left to VoiceOver, and
  `Cmd+[` / `Cmd+]` are not bound because brackets need Option on many
  European layouts; `Ctrl+Shift+N` / `Ctrl+Shift+P` cycle panes everywhere.
  Bare `Option+Arrow` still reaches the shell as word motion. Linux and
  Windows keep `Alt+Arrow`.

### Changed

- Deleting a Kitty relative-placement chain walks each relation once instead
  of rescanning every remaining one.
- Windows stays retired: 3.3.0 is the final Windows package.

## [4.2.0] — 2026-09-02

### Added

- macOS: right-click Kettle's Dock icon for New Window and New Tab, above the
  list of open windows.

## [4.1.0] — 2026-08-28

### Fixed

- macOS: `Opt+Backspace` (`ESC DEL`) deletes a word and `Opt+Arrow` moves by
  one again under every `macos-option-as-alt` setting. Option now always acts
  as Alt on Backspace, Delete, arrows, Home/End, Page Up/Down, Insert and
  F-keys; keys that produce text are unchanged, so `⌥e` still composes `´`.
  Word editing in the search bar works too. Neovim leaves `<M-BS>` unmapped
  in every terminal; `vim.keymap.set("i", "<M-BS>", "<C-w>")` adds it. See
  [Terminal client compatibility](../TERMINAL-CLIENT-COMPATIBILITY.md).

### Added

- macOS: `Cmd+Backspace` deletes to the start of the line, through the
  default `keybind = cmd+backspace = text:\x15` (`^U`, as in Ghostty and
  iTerm2). In Vim's normal mode `^U` scrolls, so
  `keybind = cmd+backspace=unbind` gives the chord back. `Cmd+Left` and
  `Cmd+Right` are documented one-line opt-ins.
- `backspace` and `delete` (aliases `bs`, `del`) are bindable keys.
- The `text:BYTES` action types a literal byte string into the focused pane,
  with `\n` `\r` `\t` `\e` `\a` `\b` `\f` `\v` `\0` `\xHH` and `\\` escapes
  and a 256-byte cap. Write `=` as `\x3d`, since a `keybind` line splits on
  its last `=`.

## [4.0.1] — 2026-08-25

### Fixed

- The `⏺` (U+23FA) bullet Claude Code prints is a circle again, not a
  two-cell coloured square. Characters Unicode renders as text use a
  monochrome symbol face; colour emoji are unchanged.
- Closing a split by typing `exit` gives its rows back to the remaining pane,
  so a full-screen program there (Claude Code, say) repaints at the new size.
- Splitting away from an agent no longer opens a pane that vanishes. A POSIX
  shell running a script file (`bash /tmp/hook.sh`) counts as non-interactive,
  so the split starts the configured shell instead of re-running a deleted
  script; `bash --rcfile …`, `zsh -o vi` and `bash -s` stay interactive.
- A split that fails to start logs at `error` and raises a desktop notice
  instead of doing nothing visible.

## [4.0.0] — 2026-08-24

### Changed

- Windows support ends with 3.3.0, the final Windows release; it keeps its
  x86_64 archive and installer so the end-of-life notice reaches existing
  clients. 4.0.0 removes the Windows package, installer and update target.
- The command palette, layout picker and SSH launcher show matches as a
  scrollable vertical list that keeps the selection visible.
