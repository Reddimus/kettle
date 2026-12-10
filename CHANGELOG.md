# Changelog

All notable changes to kettle. Format roughly follows
[Keep a Changelog](https://keepachangelog.com/); the project moves in small,
durable, fully-tested cycles (lint · build · test · docs · commit · CI).

## [Unreleased]

### Changed

- Settings, the command palette and other pickers, context menus, the find
  bar and confirmation dialogs ease in (140 ms) and out (110 ms) instead of
  appearing and vanishing at once, and the tab strip reflows when a tab opens
  or closes. Each shows on the first frame after the key or click, and
  `reduce-motion` snaps them all.

- Screenshots of translucent windows are faster.

- The quick terminal slides back out when hidden, in the same 150 ms and
  under the same settings as its slide in. A toggle mid-slide turns it around
  from where it is.

- The desktop notification for ignored config values now lists only the lines
  with an invalid value or no `=`, under its own heading. Unknown keys stay in
  the in-app config notice. The notification quotes no text from the file
  except its name and known keys, so a line with no `=` appears as its line
  number and reason, never its words.

- The Nix package now installs `LICENSE`, `NOTICE` and the third-party license
  files under `share/doc/kettle`. The Arch package now installs the PowerShell
  integration (`kettle.ps1`) with the other shell integrations.

- The Mermaid renderer's sketch library, `roughr-merman`, is updated from
  `0.12.6` to `0.12.8`. It now checks hand-drawn fill geometry for
  non-finite or non-advancing steps. Hand-drawn diagrams render as before.

### Fixed

- Resetting origin mode (`CSI ? 6 l`) homes the cursor, back tab (`CSI Z`)
  stops at the left margin with origin mode off, Forward and Back Index shift
  the scrolling region from any line, as DEC STD 070 specifies. DECRQM reports
  DECCOLM (`? 3`) as permanently reset instead of unrecognized (#1094, #1097,
  #1098, #1101).
- The toast for refused input names Kettle once, as `kettle: input not
  delivered`, instead of `Kettle: kettle: input not delivered` (#1093).
- `kettle ctl resize_window` and `kettle_resize_window` reduce a size larger
  than the renderer can draw and present, and report the size used as
  `applied`. A Linux CPU window resized past 256 MiB of pixels no longer
  loses its presenter, falls back to the GPU, or stalls the next resize
  (#1100).
- A `kettle ctl events` client that exits now frees its control connection at
  once. Eight that exited together used to lock every other control client out
  for up to 20 seconds.
- With the software renderer, a deleted large image no longer counts
  against the pane's image limit until the window redraws (#1109).
- On macOS the quick terminal's first show waited 300 ms before it started
  to slide in. It now starts at once.
- Kettle refuses OSC 8 hyperlinks with a C0 control byte in the address (#1081).
- Kettle refuses hyperlinks with invalid UTF-8 in their addresses instead of
  opening a rewritten address.
- In Settings, `Ctrl+d` then `Ctrl+u` returns to the row you started on.
- A refused paste shows an in-window notice even without a desktop notification service.
- Settings search clears the previous row's footer note and accessible Reset
  label when the query matches nothing.
- Control requests to a pane held open after its process exits now return
  `exited` and point to Restart and Close. `list_panes` reports the exit status.
- A config line with an empty key, such as `= 14`, was dropped without a
  diagnostic, so `kettle --check-config` reported no issues. It is now
  reported as `missing key`, like a line with no `=`.
- With an unknown `dark-theme` or `light-theme` name, `kettle --check-config`
  now shows the theme Kettle actually draws.
- Kettle ignores misspelt theme names in the config and keeps the earlier theme.
- Queries inside a DEC 2026 synchronized update (DECRQM, cursor position,
  DA1 and the rest) went unanswered until the update ended, up to 150 ms
  later, and DECRQM 2026 always answered `2`. Kettle now keeps parsing during
  an update and answers each query at once, in order: a cursor position
  report counts the text the update drew before it, and DECRQM 2026 answers
  `1` while an update is open. Only the screen waits: each pane keeps showing
  its last frame, images included, until ESU, the 150 ms timeout or 2 MiB of
  output. Resizing a pane ends its update (#1051).
- An out-of-range value in a semicolon-separated RGB color no longer resets
  colors or changes text styling.
- HEIF and AVIF previews now use the designated primary picture and apply
  the rotation and reflection reported for it. The FFmpeg decoder needs
  version 8.1 or later for multi-tile photos. Older releases could stretch
  one tile across the whole preview.
- On macOS, a failed or cancelled AVFoundation property load now stops
  the preview before Kettle reads the unavailable video properties.
- A self-update download that took longer than 20 seconds failed, so a slow
  connection could never update. Each download now gets 20 seconds plus one
  second per 64 KiB of its signed size.
- An unusable update lock could stop a managed install from launching, even
  for `--version` or `kettle ctl`. Kettle now skips startup recovery when it
  cannot acquire the lock. `kettle update` still reports the lock error.
- Prompts in bash, zsh, fish and PowerShell no longer re-scan every key
  binding. Bash, zsh and fish re-read and parsed the whole keymap and
  re-installed Kettle's command-correlation keys at each prompt, so that a
  key the user bound later would turn correlation off. They now compare
  one capture of the keymap with the one taken after the last install, and
  check again only when it changed. PowerShell read its key handlers twice
  and filtered them through two pipelines; it now reads them once and uses
  a loop. Under load on macOS, the prompt hook now takes about 2.8 ms
  instead of 7.7 ms in bash, 1.6 ms instead of 8.1 ms in zsh, 1.1 ms
  instead of 8 to 12 ms in fish, and 0.7 ms instead of 2.0 ms in
  PowerShell.
- On Linux, a `kettle_run` call with an empty working directory returned
  exit 2 without a diagnostic. It now returns exit 125 and reports the
  invalid directory.
- `kettle --check-update` used to print a failed check to stdout and exit
  successfully. It now prints the diagnostic to stderr and exits with code 1.
- The human-readable `kettle ctl list_tabs` and `list_panes` listings now
  escape control characters in titles. Before, a title could emit terminal
  controls or split a listing across extra lines.
- An empty or relative `TMPDIR` could put a fallback control socket in the
  launch directory, where clients started elsewhere could not find it.
  Kettle now uses its private directory under `/tmp` in that case.
- When a screenshot size was outside the CLI bounds, the completion message
  omitted the requested size. It now shows both the requested and rendered
  sizes whenever Kettle adjusts the grid.
- Getting Started said `Cmd+W` closes a pane on macOS. It closes the tab, as
  the keybinding reference says; the shortcut table now lists Close tab on its
  own row.
- A hovered link's status (its destination and open gesture) no longer cuts
  into the prompt. It sits at the bottom of the pane, and where the last row
  leaves it too little room, it used to cover part of that row, clipping the
  prompt, the cursor and what was being typed. Where its usual place would
  cover the row holding the visible text cursor, it now goes to the top of
  the pane, or just below the hovered link when the link fills the top row.
  Only when the link or the cursor blocks all of those does it keep its
  usual place, which never covers the link but can cover that row.

- On Unix, Settings can now save a config file whose group Kettle cannot
  keep, as can happen with a config created using `sudo`. The replacement
  may have [more restrictive permissions](docs/CONFIG.md#editing-the-config-from-inside-kettle-preferences-submenu).
- Kettle now reads its config when `~/.config/kettle` is your own symlink to
  a folder of yours, as GNU Stow makes by default or
  `ln -s ~/dotfiles/kettle ~/.config/kettle` does. Before, it ran on defaults
  and `--check-config` reported an "untrusted symbolic-link ancestor";
  Settings saved to the real file, but the next launch ignored it again, and
  the session could not be saved or restored. The link must sit in a folder
  only you can change and point straight at a folder of yours, not through
  another link. Any other link above Kettle's files is still refused.
- The Settings Theme row's `‹` and `›` now step the theme. Before, a click
  on either opened the theme picker. On every choice row, the area a chevron
  answers to is now a square as tall as the chip, with the chevron centred
  in it. It used to be a third of the chip, with the chevron at its outer
  edge, and on long values its hover covered part of the value. The
  chevrons, and the category strip's `<` `>`, are now drawn as icons, so
  they keep one size whatever the font, and the strip's arrow is centred in
  its box. A right click on `‹` or `›` now steps the way the chevron points,
  rather than always back.

- Output at the scrollback line cap (`scrollback`, 10,000 lines by default) no
  longer re-parses a stored history block on every line feed. Once history was
  full, each new line evicted the oldest one and read up to 4,096 stored
  records again, so 100,000 short lines took 3.78 s in a release build. They
  now take 0.014 s, close to the 0.010 s of history with no cap.

- Terminal and tab text render on OpenGL 3.3 drivers that expose compute
  shaders, including NVIDIA and Mesa.

- The theme picker no longer hangs Kettle when a configured theme name
  contains an emoji such as U+2764 U+FE0F (❤️). The status line shortened
  names by a different width measure than the one that checked the fit, so a
  shortened name never fit and the UI thread spun while the picker was open.

- Reconnect is no longer offered for an `ssh` session whose `-o` option sets
  the endpoint (`ProxyJump`, `HostName` and the like) in a spelling OpenSSH
  accepts but Kettle missed, such as `-o=ProxyJump=bastion` or a quoted
  keyword. Reconnecting such a session skipped the bastion. Kettle now reads
  the keyword the way OpenSSH's config reader does.

- Container sessions started with an exec option that takes a value no longer
  report that value as the container name. This covers kubectl's `--as-uid`,
  `--tls-server-name`, `--profile`, `--profile-output`, `--vmodule` and
  `--log-flush-frequency`, podman's `--preserve-fd`, and lxc-attach's
  `--pty-log` (`-L`). `--as-uid` and `--tls-server-name` also withhold
  Reconnect, because a session reopened without them would use a different
  identity or fail its TLS handshake.

- Settings saves no longer get undone by older spellings further down the
  config file. Saving OSC 52 now also replaces a `clipboard` line, the older
  spelling of `osc52`. Saving a shown tab bar now drops a
  `tab-position = hidden` or `tab-bar-position = hidden` line, which hid the
  bar again on the next load.

- A managed install on a read-only filesystem no longer fails every launch,
  `--version` and `kettle ctl` included, with "Read-only file system (os
  error 30)". Startup update recovery now skips a read-only install
  location, as it already skipped one Kettle cannot write to.

- `kettle show` and the `kettle_show` tool now name only Kettle's own media
  kinds in their summaries, so a free-form kind string from a reply, which
  could carry an escape sequence, is no longer printed. They give a page
  number only when it is within the page count, so a page index of
  4,294,967,295 no longer reads as page 0.

- SVG images whose `font-family` names contain digits, such as `'Font 1e-9'`
  or `Acme1e2e10000001`, are no longer refused or rewritten. Kettle's SVG
  check now leaves family names as written and ends a number at a second
  exponent, as usvg does.

- A media playback worker that reports frames larger than the size or frame
  rate a session asked for now ends that session. Before, the session held
  buffers sized to the worker's answer, up to nine times the memory it asked
  for.

- In Kitty graphics, `P=0` now means "no parent placement", which is the
  protocol's default. `a=T,…,P=0` places the image, and `U=1,P=0` creates a
  virtual placement instead of being refused. An animation frame (`a=f`)
  that cannot be stored is now refused before Kettle builds a full-size
  canvas for it, which cost about 7 ms per refused command on a 4096×4096
  image.

- In Bash, a `bind -x` widget such as fzf's Ctrl-R or Atuin's search no longer
  marks a command start (OSC 133;C) at the prompt. That early mark left the
  command run afterwards without one. A Bash started from inside a widget
  inherits the widget's `READLINE_LINE`, and it no longer leaves every
  command unmarked because of it. Bash 3.2 has no `READLINE_LINE` and is
  unchanged.

- In Fish, a singleton completion on a multi-line command line now keeps its
  trailing space. After a line continuation, the completion card reports an
  empty prefix instead of the previous line. The OSC 7 working-directory
  report now uses Fish's built-in `$hostname`, so it works on systems with no
  `hostname` command.

- `kettle --help` now says that `--list-keybinds` reads `--config`, else
  `--profile`, else the default config file, which is what it has always
  done. The man page now says the Codex function approves `kettle_show` by
  name, and it lists the handshake-free MCP 2026-07-28 revision the server
  answers.

### Security

- Updated `serde_json` from `1.0.154` to `1.0.157` (`RUSTSEC-2026-0649`,
  `RUSTSEC-2026-0650`). The fixed release validates a `RawValue` read from a
  map and bounds the stack depth when parsing a `Value`.

## [6.0.0] — 2026-12-02

### Added

- Modifier-hold tab-peek badges (`Cmd` on macOS, `Alt` on Linux) fade in over
  `0–255 ms` to show `1–9` tab numbers when held without reserving permanent
  inline width in the tab strip. Under `reduce-motion` they appear at full
  opacity after `255 ms`, without the fade.

- On Linux, Kettle now draws on the CPU by default and presents through
  shared memory (`wl_shm` on Wayland, MIT-SHM on X11), with no GPU driver
  loaded into the process. The new `renderer` key (`auto`, `cpu`, `gpu`; also
  in Settings > Graphics) chooses; `auto` keeps the GPU on macOS and Windows.
  On Linux `gpu-force-software = true` selects the CPU renderer. An explicit
  `renderer = gpu` can use a software wgpu adapter such as lavapipe. If wgpu
  fails to start, Kettle tries the CPU renderer. If the CPU presenter cannot
  start or recover, Kettle tries wgpu. `kettle --gpu-info` reports the configured
  renderer preference and the adapter found by its headless probe.

- On Linux and Windows the Menu key, the one beside the right Ctrl on PC
  keyboards, opens the terminal menu at the text cursor, as it does in GNOME
  Terminal and Terminator. Up and Down move through the menu, Enter picks a
  row and Escape closes it; while the menu is open no key reaches the program
  in the pane. Shift+F10 is left to the programs that use it. A
  `keybind = menu=unbind` line gives the key back to the program, and any
  key bound to `open_context_menu` (on macOS too) now opens the menu at the
  text cursor rather than under the mouse pointer.

- On Wayland the quick-terminal hotkey is now a real global shortcut: Kettle
  registers it with the desktop through the GlobalShortcuts portal (GNOME 48
  and later, KDE Plasma), which asks once to confirm it. Settings > Quick
  terminal shows the key the desktop holds, opens or names the desktop page
  for changing it, and turns it off with Delete. On GNOME each press passes
  an activation token that Kettle uses to raise and focus the quick terminal.
  Without the portal, a desktop
  shortcut that runs `kettle quick-terminal` still works. The quick terminal's
  size on Wayland is the configured percentage of the screen in both
  directions; the desktop places and animates it.

- The first plain text drag in each run shows selection gestures during the
  drag and for eight seconds afterward: Alt-drag for a rectangle (Option on
  macOS), and Shift-click to extend. The English and Spanish hint is a polite
  screen-reader status and leaves when focus, pane, selection or input changes.

- Scrolled to the very top of a history that has lost its oldest lines, a
  pane shows **Start of kept history · 10,000 lines** at its top right: where
  the history Kettle still holds begins and how many lines that is, so the
  history limit (`scrollback`, or `scrollback-bytes` in a wide pane) is
  visible where you run into it. It shows only there,
  never at a live prompt after Clear Scrollback, and without the count in a
  pane too narrow for it. Screen readers read it as text. No default changes:
  `scrollback` stays 10,000 lines.

- When the focused pane is scrolled back from its live output, screen
  readers are given a polite **Viewing history** status. It carries no line
  count, so scrolling further does not repeat it; the jump button beside it
  still says how far back the view is. Orca on GNOME speaks it once each
  time the pane leaves live output; VoiceOver and Narrator are not yet
  checked.

- Copied files and images paste in Wayland sessions without XWayland. Kettle
  reads `text/uri-list` (or GNOME's `x-special/gnome-copied-files`) and
  `image/png` through its own Wayland connection: it decides from the types
  the clipboard lists and reads what it chose once, within one two-second
  deadline, so a source that stops sending cannot hold the window. A copied
  link or remote file pastes its text; a damaged or oversize file list, or an
  image that cannot be read, pastes nothing and a notification says so.

- Middle-click pastes PRIMARY, and selecting text sets it, natively on Wayland
  where the compositor has the primary-selection protocol
  (`zwp_primary_selection_device_manager_v1`). Elsewhere PRIMARY still uses
  XWayland when it is running.

- A bell in the pane you are looking at now marks the active tab with the
  same bell a background tab gets, until you answer it: the next key, IME
  commit or paste in that pane, a click in it, or moving to another pane or
  tab. There is no timer, and switching to another app and back keeps it,
  so a bell that rang while you looked away is still there. Without a tab
  strip the window title starts with `[!] ` (the bell emoji on macOS).
  `bell = attention` and `bell = off` do not mark it; `force-no-bell`
  silences it with everything else.

- Program notifications (OSC 9, OSC 777, `kettle.notify`) show as a toast in
  the window while Kettle has focus, labelled with the tab they came from,
  with Show (go to that tab, pane or window) and ×. Escape dismisses the
  toast and still reaches the program. Screen readers announce it. While a
  Kettle window has focus nothing is sent to the desktop, on any platform;
  with none focused the desktop notification is sent as before, and one the
  desktop refuses or fails to deliver is shown in its window when you come
  back. A pane's notifications less than two seconds apart fold into one,
  and a repeat within five seconds is counted (`×3`) instead of shown again,
  for the toast and the desktop alike. See
  [Notifications](docs/CONFIG.md#notifications).

- The SSH launcher (Ctrl+Shift+S) also lists the `Host` aliases in
  `~/.ssh/config` (`%USERPROFILE%\.ssh\config` on Windows), marked "from
  ~/.ssh/config", after the configured `ssh-host` entries. The file is read
  each time the launcher opens and never written. Only literal aliases are
  kept: patterns, `Match` blocks and aliases with `@` or non-ASCII text are
  skipped, and `Include` is not followed. At most 256 KiB and 256 aliases are
  read, and a file anyone else can change is skipped. The aliases are not
  saved anywhere; one you connect to is, like a typed target, part of the
  tab's saved command and its title. Set `ssh-config-hosts = false` to turn
  this off. When a row's name or alias equals the typed text (ignoring case),
  that host is the first row. Otherwise a **Connect to "…"** row comes first
  and is selected, with the fuzzy matches below it, so typing `prod` connects
  to `prod` even when `~/.ssh/config` has `prod-db`.

- The SSH launcher saves and removes hosts. For a typed target that is not
  saved yet, a last row **Save "…" as a host…** asks for a name (starting
  from the target's host) and adds an `ssh-host` line to the active config
  file; a name that already has another target asks before it replaces it,
  and other lines with that name are removed. Typing a saved name exactly
  offers **Remove "…" from Kettle…**, which asks first and never touches
  `~/.ssh/config`. Neither row is reached by the mouse wheel, an Up press
  from the top or a hover: press Down to it or click it, and an open launcher
  whose host list changes goes back to its first row. If that host's own
  entry changed by hand since Kettle read the file, nothing is written, a
  notification says so, and the launcher or name editor keeps what you typed
  with a "not saved" or "not removed" line. After a write, the launcher
  reopens with "Saved" or "Removed" in its hint line, announced politely to
  screen readers.

- Settings › Appearance has a Minimum contrast row after Theme, for
  `minimum-contrast`: Off, 3, 4.5 or 7. A ratio set by hand in the
  config, such as 2.5, shows as it is until you step it.

- The theme picker shows more under its list. A sample card draws the
  highlighted theme as the terminal would: a prompt, an `ls -l` listing, a
  diff and all 16 palette colours, with your colour overrides and
  `minimum-contrast` applied. Its last line gives the contrast of the
  theme's text and of its least readable colour, with that colour's swatch,
  and marks a colour below 3:1. A status line says whether the theme
  follows the system, a schedule, a forced side or is fixed, names the dark
  and the light theme and marks the side a pick saves to, and has a
  Contrast button that steps `minimum-contrast` through Off, 3:1, 4.5:1
  and 7:1. The list now shows up to 14 rows when the window has room; on a
  short window the card goes first.

- The theme picker can change the theme for the appearance you are not in.
  Click the other side's name on its status line, such as "Light:" while
  the system is dark: the list moves to that theme, the window previews your
  picks, and Enter (the hint reads "save for light appearance") writes only
  `light-theme` and puts the window back on its dark theme. Screen readers
  offer both sides as radio buttons. Tab or Shift+Tab switches to the other
  side too (the hint reads "Tab: light theme"), while the arrows keep moving
  rows; with a fixed theme, which has no sides, Tab moves down a row and
  Shift+Tab now moves up one.

- A searchable list of every keyboard shortcut. Choose Help > Keyboard
  Shortcuts on macOS, Keyboard shortcuts in the new-tab ▾ menu on Linux and
  Windows, or "Show keyboard shortcuts" in the command palette: the palette
  opens listing only the commands that have a shortcut, each with its
  shortcut, and Enter runs the selected one. Its empty field reads "Search
  keyboard shortcuts…". The action is `show_keybinds` (alias
  `keyboard_shortcuts`) for a `keybind` line; it has no default shortcut.

- macOS has a Help menu, last in the menu bar, with Kettle Help (the README,
  as the palette's help command opens) and Keyboard Shortcuts. As in other Mac
  apps, its search field finds any menu command by name. The new-tab ▾ menu (≡
  in GNOME's header) gains Keyboard shortcuts and Help rows on Linux and
  Windows, and on macOS when the tabs are not in the title bar.

- The command palette's empty search field says "Type a command…" in grey
  until you type, in the UI language. When it does not fit beside the key
  hint, the hint is left out until you type; in a window too narrow for it
  alone, it is left out rather than cut off.

- Broadcast input has its own menu. The macOS Shell menu and the
  right-click menu have a Broadcast Input submenu (Enviar la entrada a varios
  paneles) with Off, Panes in This Tab, Panes in This Window and Panes in
  This Group. The current scope is checked, choosing the checked row stops
  broadcasting, and the broadcast chord's shortcut shows on the row it turns
  on. Panes in This Group is unavailable while the focused pane has no
  group. The checkmark also follows a group scope that ends because its last
  pane closed.

- Interactive Settings › Keybinds editor controls (`#981`): click/Enter/Space
  capture and rebind, Backspace/Delete unbind, Reset to defaults with full
  multi-chord conflict confirmation, search by action, config name, bound
  chord, or **Unbound**, and live macOS menu bar shortcut sync.

- Scrollbar match ticks for search results (`#979`), plus a 2 px left-gutter
  command exit-status bar and bounded 450 ms prompt-jump arrival wash (shown as
  a static tint under `reduce-motion`) (`#980`).

- Command palette natural-language synonyms (for example, `shortcuts`,
  `dark mode`, `clear`) (`#979`).

- Making the font larger or smaller, or resetting it, from the keyboard,
  the menus or Ctrl+scroll shows the new size and the grid it leaves, such
  as "Font size 14 · 80×24", in the middle of the window for a moment, the
  way a window resize shows its size. Screen readers announce the same
  text. `resize-overlay = never` turns it off along with the resize chip.

- Vi mode can select whole lines and blocks from the keyboard, as Vim does:
  `V` starts a line selection and `Ctrl+v` a block (rectangular) selection
  at the vi cursor, beside `v` for characters. Pressing another of the three
  turns the current selection into that kind, and the same key again ends
  it. `y` copies whole lines or the selected columns of each row.

- After a session restore on macOS and Linux, a shell that runs `clear` at
  startup no longer hides the restored output. The restored rows and the
  "Restored" divider stay on screen with the prompt below them, whichever
  order `clear` sends its sequences in. Only that first clear is affected;
  later clears work as before. A startup program that clears and then draws
  at fixed positions outside the alternate screen can draw over restored
  rows; `restore-scrollback-lines = 0` turns restored output off. Windows is
  unchanged.

- Renaming a tab and moving it to a new window no longer need the right-click
  menu or a tab drag. The command palette lists "Rename tab…" beside its
  existing "Move tab to new window", and on macOS the menu bar's Window menu
  has Rename Tab…, Move Tab Left, Move Tab Right and Move Tab to New Window.
  The move rows are unavailable while the window has one tab, and Move Tab to
  New Window also while `detachable-tabs = false`. No new default shortcuts.

- Each row of the theme picker shows a small strip of that theme's colours:
  its background, its text colour and six accent colours. In a narrow window
  the strip is dropped before a theme's name is shortened.

- When a program that uses the mouse, such as Vim, htop or tmux, takes a
  right-click, a short notice on its pane says to hold Shift to select text
  or open the menu. It shows once each time a program turns the mouse on, and
  at most once every 30 seconds in a window, and not at all with
  `putty-paste-style` on, where Shift+right-click pastes. The menu that
  Shift+right-click opens over such a program starts with a shorter
  reminder of both gestures. The menu widens to fit it within the window,
  the reminder uses the same contrast as shortcut labels, and a screen
  reader reads it as one item.

- The terminal context menu enables Copy only while the focused pane has
  a selection. After you clear the selection, the menu opens with focus
  on its first available action, usually Paste.

- Kettle draws box drawing, block elements, Powerline separators, the
  triangles ◢◣◤◥ and braille itself, to fit each cell, as Ghostty, WezTerm
  and kitty do. Lines are whole pixels sized from the font's underline, so
  boxes, tables and tree views join across cells and rows without soft edges
  or brighter dots at the joins, at any scale. Rounded corners, diagonals
  and Powerline curves are smooth, shades are even tones instead of the
  font's dither, and Powerline separators fill the row with no seam against
  the next segment. `builtin-box-drawing = false`, or the new Text /
  Rendering switch in Settings, keeps the font's glyphs.

- Hebrew, Arabic and other right-to-left text reads right to left. Each
  normal-screen line is shown in Unicode bidi display order, as in VTE and
  Konsole: brackets inside right-to-left text are mirrored and Arabic letters
  join, and in a font with a tatweel (U+0640) their strokes run unbroken from
  cell to cell even where its letters are narrower than a cell. Selection,
  links and mouse clicks follow the text as drawn, while copies, search and
  the program see it in its original order. Full-screen programs keep logical
  order, and `bidi = false` turns it off.

- Screen readers announce new command output (politely, the last lines of each
  batch, or a count for a flood), never the command just typed, and stay quiet
  for full-screen programs. Checked with Orca; macOS uses the system's
  announcement notification.

- Screen readers find each pane's place in its scrollback as a vertical scroll
  bar, and can move it a line at a time or straight to a line.

- The context menu's Read only row and the Preferences check boxes and
  choices reach screen readers as check box and radio menu items that carry
  whether they are on. On Linux and Windows their names no longer start with
  the check mark or dot drawn before them; on macOS the names keep the mark,
  because it is still how VoiceOver hears the state. The menu looks the same,
  and a row's shortcut is still given as its description.

- A zoomed pane keeps its titlebar and shows how many panes the zoom hides and
  the key that restores them, in English and Spanish.

- Config error notices explain ignored settings, suggest nearby setting names,
  and show expected types or ranges without exposing values. Open Config opens
  the affected file, with keyboard and screen-reader access. Clipboard notices
  no longer show an empty button.

- GNOME/Wayland windows now show their title in a Kettle header, even with one
  tab, with minimize/maximize/close buttons, tooltips and screen-reader actions.
  It is laid out and drawn as GNOME's own header bars are: round window
  buttons, and New Tab (+), Find and the main menu (≡) as GNOME's symbolic
  icons in flat buttons. A single tab is drawn as the window title, in
  GNOME's bold title face at its size (the bundled Fira Sans Bold, 11 pt) and
  shortened with an ellipsis when it does not fit, as other GNOME apps title
  their header bars; screen readers still find it as the selected tab, a
  second tab brings the tabs back, and `tab-bar = always` keeps the tab look.
  New Tab (+) leads the header, the main menu (≡) ends it, and a faint
  hairline separates the header from the terminal. The Find button opens
  and closes search and shows its shortcut on hover. Drag empty header
  space or the title to move,
  double-click to maximize, right-click for the window menu, or drag an edge to
  resize. KDE server frames and X11 frames stay native;
  `linux-titlebar-style = native` restores the previous header.

- Quieter tab strips follow the terminal background, with readable separators
  and visibly dimmed inactive windows. Larger, separated New Tab and options
  buttons show translated tooltips and shortcut hints, stay reachable in narrow
  windows, and no longer clip tab shortcuts with narrow terminal cells.

- Discover profiles, save and open named layouts, and launch SSH from the new-tab
  menu, macOS Shell menu and command palette. Profiles open separate windows;
  empty lists explain how to create a profile or save a layout.

- Risky paste confirmations now explain line and control counts, preview controls
  visibly, and offer Paste Without Controls while keeping line breaks. Cancel
  remains the default, with keyboard and screen-reader access to every choice.
  Program clipboard copies show a per-pane notice (disable with
  `osc52-notify = false`); blocked OSC 52 reads and writes explain the policy
  once per pane. Clipboard, paste choices, and screen-reader access are
  documented in [docs/CLIPBOARD-AND-PASTE.md](docs/CLIPBOARD-AND-PASTE.md).

- The Confirm paste dialog says why it asked and what it found. Its first
  sentence names the bracketed-paste end code in the text (`ESC[201~`, or
  `CSI 201~` for the one-character form), says when a receiving program has
  bracketed paste off and line breaks will arrive as Enter, or says that the
  policy is Always. The preview spells each control character in ASCII inside
  an outlined chip (`ESC`, `^C`, `CSI`) instead of a one-cell control picture,
  shows a tab as plain space, and moves to the most serious control when that
  lies beyond the first lines, so nothing before it (a harmless line, a run
  of tabs or of direction overrides) can hide an end code below it. Up to
  four findings say what each kind of control does in the current mode, with
  backspace and delete on separate rows: one that Kettle removes whichever
  button is chosen says so (the end code always; ESC and the signal keys
  inside a bracketed paste). When the text holds more than four kinds, the
  rows go to the end code and the ones that reach the program before the ones
  a bracketed paste removes. Text-direction formatting
  characters such as
  U+202E are listed and counted, and Paste without controls removes them.
  Counts of zero are gone. The
  four choices share one row when the window is wide enough and stack edge to
  edge otherwise; only the recommended one keeps the accent color. A policy
  line shows the setting in force with a "Paste settings…" link, which pastes
  nothing and opens Settings on the new Paste protection row. On Linux and
  Windows each choice has an Alt+letter access key, matched by the letter the
  keyboard layout types. Screen readers hear control characters as words
  ("control character escape"). See
  [Paste protection](docs/CLIPBOARD-AND-PASTE.md#paste-protection).

- Settings > Behavior has rows for Paste protection (`paste-protection`) and
  Clipboard access by programs (`osc52`: Off, Copy only, Read only, Copy and
  read).

- OSC 52 notices name the program in the pane's foreground when Kettle can
  tell which it is, on macOS and Linux: "A program copied 42 characters to
  the clipboard while vim was in the foreground". Kettle sees the pane, not
  the sender, so the notice does not claim the foreground program sent the
  request. Only the program's name is shown, sanitised and at most 32 columns
  wide; a shell at its prompt is not named. A refused read or copy now points
  at Settings > Behavior > Clipboard access by programs instead of listing
  config values.

- Links now highlight under the pointer and show their destination and opening
  gesture in a status pill. Quick-select hints include on-screen help, shorter
  labels that use nearby blank space, and entries in the Edit and terminal
  menus. Progress counters such as `158/158` no longer look like file links.

- Session restore now brings back recent terminal output with its colors and
  text styling, followed by a dated divider and a fresh shell prompt. Sessions
  settings control how much output survives; private storage is bounded to
  8 MiB, and remote output requires opting in.

- Follow the system light/dark appearance by default with Kettle Day and
  TokyoNight Night, including live Linux portal changes. Existing fixed-theme
  configs keep their look. Settings adds an Appearance choice; theme picks
  customize the active side while following the system. macOS material
  matches the active palette.

- Kettle Day, the default light theme: TokyoNight Day with darker text. Body
  text reaches 7:1 contrast with the background (TokyoNight Day's is 4.5:1),
  and the red, green, yellow, blue, magenta, cyan and white that prompts use
  reach at least 4.5:1 (some were 3:1), as does the accent drawn from its
  blue. Each colour keeps its hue; the background, selection background and
  the two background-tone slots (0 and 8) are TokyoNight Day's. Settings'
  Theme row lists it. `TokyoNight Day` itself keeps upstream's colours, so a
  config or picker choice that names it is unchanged.

- A quick terminal: `kettle quick-terminal`, a palette/menu/keybind action, or
  `quick-terminal-hotkey` (registered natively on macOS and X11) slides a
  dedicated window in from a screen edge. Its tabs and splits persist while
  hidden; it returns focus when toggled away, hides when another app is
  focused, respects Reduce Motion, and has its own Settings group.
- Failed commands keep their pane and final output with an exit-code banner.
  Restart with Enter or its button; close with Escape, the Close button, or
  the close-pane shortcut. `exit-behavior` also supports closing or holding
  every exit, and restart keeps the original command, directory and
  environment.
- Config typos and invalid values show a dismissible in-window notice with
  the file, line and key at startup and reload, while Kettle keeps running.
- Screen readers can select and close tabs and activate New tab and the New
  tab menu in horizontal and vertical tab strips.
- Bash, Zsh and Fish panes now load shell integration on first launch, without
  editing startup files. Set `shell-integration = off` to disable it.
- Completed commands leave success or failure ticks by the scrollbar, with
  their exit codes available to screen readers.
- `paste-protection` (`auto` by default) asks before a paste that contains a
  newline or control characters when the program has not turned on bracketed
  paste, with Paste, Paste as one line and Cancel, and Paste without controls
  when the text holds controls; `always` confirms every multi-line paste and
  `off` never asks. In bracketed mode, escape bytes in pasted text are
  neutralized so the paste cannot end it early.
- SGR 53 overline (and SGR 55 to clear it) is drawn like underline at the
  top of the cell.
- On macOS, a complete menu bar: Kettle (with Settings…), Shell, Edit, View
  and Window menus list every common action with the shortcut it is bound to
  in your config, in English and Spanish, and macOS lists Kettle's windows in
  the Window menu. Shortcuts chosen from the keyboard still go through
  Kettle's own key handling, so a program that owns the keyboard keeps its
  chords.
- `kettle ctl ui_geometry` reports `typed_echo`, counts for comparing builds
  while typing: keystroke echoes, echoes the shell wrote in two parts (as
  zsh-autosuggestions does when a key changes its suggestion), frames
  presented per keystroke, `output_frames` (those that painted the keystroke's
  echo), `intermediate_frames` (frames that showed the half-written state of a
  split echo), `late_superseded_frames` (frames replaced within one refresh
  rather than within 3 ms), `settled_echoes` (waits that ran to the 3 ms
  deadline) and `settled_early` (waits that ended when Kettle handled the
  wake of the echo's second write). They count only typed characters and
  backspaces sent to a pane with nothing left unpainted, and only that pane's
  output: Enter, Tab, arrows, control keys, pastes, other panes' output and
  type-ahead while a pane prints are left out. Counts only, never text.
- The right-click menu has **Previous Prompt** and **Next Prompt** rows after
  **Find…** once shell integration has marked a prompt in the pane. Each
  shows when a jump that way would move the view, with the chord it is bound
  to beside it (Ctrl+Up and Ctrl+Down by default, also Cmd+Up and Cmd+Down
  on macOS), and no chord once it is unbound.
- **Select Command Output** selects one finished command's output as whole
  rows, from the row after its command line to the next prompt, using the
  OSC 133 C and D marks shell integration sends. Right-click a row of the
  output to find it after **Select All**; the command palette's **Select
  output of last command** and the new `select_command_output` action take
  the newest command and scroll its first row into view. The action has no
  default chord on any platform. The rows are kept with each command's mark,
  within the same 2048 retained commands.
- Keyboard navigation reaches more of Kettle's own UI. Menus (right-click,
  submenus, the main menu and the new-tab dropdown) take Home, End, Page Up
  and Page Down, and Shift+Tab moves up. The command palette and the theme,
  layout and SSH pickers take Page Up and Page Down, and Shift+Tab moves up
  in the palette and layout picker. Ctrl+Page Down and Ctrl+Page Up switch
  Settings categories. Vi mode scrolls with Ctrl+U/Ctrl+D (half a screen) and
  Ctrl+B/Ctrl+F or Page Up/Page Down (a screen). With `vim-menu-nav` (on by
  default): `q` closes Settings, cancels a confirm dialog and gives a focused
  preview's keyboard back; confirm dialogs take `j`/`k` as Down and Up and
  `g`/`G` and Ctrl+D/Ctrl+U to scroll a long body; a focused preview takes
  `g`/`G` for a gallery's first and last page; and Ctrl+J or Ctrl+N in the
  Settings search field moves into the results. Letters still type into
  every text field, and keys reach the program in the pane whenever no Kettle
  overlay has the keyboard.
- More of the window answers the mouse. Double-clicking a tab renames it,
  and double-clicking a split divider evens out the panes inside that split.
  A tab's close button, and a middle-click on a tab, now close the tab on
  release, so dragging off cancels and a press on the close button never
  starts a tab drag. Over a pane's titlebar the pointer is the arrow (the
  closed hand while dragging a pane by it); right-clicking a titlebar opens
  Kettle's menu for that pane and middle-clicking only focuses it, so
  neither reaches a program that reports the mouse or pastes.
  Toast and notice buttons now act on release, including through `kettle ctl`.

### Changed

- A program that redraws the whole screen 60 times a second is shown at
  about 45 frames a second on Linux's CPU renderer, where Kettle showed about
  22. Sustained output is now painted less often only while Kettle cannot
  parse it as fast as it arrives, and each frame shapes less text: with
  grapheme clustering on, a row of plain ASCII is shaped as a whole rather
  than cell by cell, and rows that scroll or repeat reuse their shaped text.

- Text pastes of up to 64 MiB are accepted; before, a paste over 4 MiB was
  refused. The new `paste-max-bytes` key sets the limit, from 1 KiB to
  256 MiB, and a larger paste is still refused with a notice, never cut
  short. The paste reaches the program in small writes as fast as it reads
  them, so a large one does not stall the window; keys typed meanwhile wait
  behind it. The paste confirmation and bracketed-paste sanitizing apply at
  any size. See
  [Large pastes](docs/CLIPBOARD-AND-PASTE.md#large-pastes).

- Pasting is faster. Kettle prepares pasted text for the program about seven
  times faster than before (2 ms per MiB instead of 15), so on Linux a 1 MiB
  paste reaches the program in about 14 ms instead of 29.

- Native-rendered topbar chrome: macOS `macos-titlebar-style = tabs` renders
  its `22 pt` vertically inset joined `+ ▾` split pill from native SF Symbols
  (`plus`, `chevron.down`) with neutral hover and active fills; GNOME Wayland
  `linux-titlebar-style = tabs` renders a `46 px` header with `12 pt` rounded
  top corners when unmaximized, Yaru-scaled symbolic icons when reported by the
  XDG portal, a `+ ⌄` split button at widths `>= 520 pt`, active `≡` menu
  highlight, and matching rounded modal backdrop scrims.

- Closing asks first only when a program is running. `ask-before-closing` now
  defaults to `busy` (**When running**; it was `multiple-terminals`): closing a
  pane, tab or window, including with the titlebar close button or Alt+F4, asks
  when the PTY shows that any pane being closed runs a program other than an
  idle shell, such as `sleep 600`, an editor started from the shell, or a pane
  started as `vim`, `ssh` or a script. Idle shells close at once, however many
  panes or tabs close. A pane whose PTY cannot report its job counts as
  running unless shell integration shows its shell idle at a prompt. The new
  opt-in `busy-or-multiple` (**Running or
  multiple**) also asks when two or more panes would close (skipping wholly idle
  shell-integrated panes), and from the
  titlebar asks only for a one-pane window. `multiple-terminals`, `always` and
  `never` keep their meaning. The dialog's **Don't ask again** checkbox is a
  keyboard focus stop (reachable via Tab/Shift+Tab or arrow keys and toggled
  with Space/Enter) and writes
  `ask-before-closing = never` when you confirm. Settings, the Preferences menu
  and the command palette offer every mode, and the menu's `always` row now
  reads "Confirm close: always".

- Simplified `README.md`, `CONTRIBUTING.md`, user guides, and crate comments,
  moving clipboard, selection, link, and paste-protection details to
  `docs/CLIPBOARD-AND-PASTE.md`.

- In the macOS title bar strip (`macos-titlebar-style = tabs`), tabs are now
  centered horizontally on the window midline between symmetric end reserves and
  split drag lanes (moving Settings into the `+ ▾` dropdown so the titlebar
  drops the separate gear button). In the GNOME Wayland header
  (`linux-titlebar-style = tabs`), a single-tab window keeps the compact 46
  logical pixel header with a centered title, while opening two or more tabs
  adds a 36 logical pixel full-width tab row below it so equal-width tabs line
  up cleanly with pane splits regardless of window-button layout. In both
  strips, active and hovered tabs paint as rounded inset pills and a one-point
  hairline runs unbroken along the bottom of each strip row.

- Horizontal tabs no longer reserve an inline lane for `Cmd+1`–`Cmd+9` or
  `Alt+1`–`Alt+9` shortcut hints, keeping tab titles centered and leaving room
  for longer labels across platforms. Hovering a tab in a multi-tab strip shows
  its full title and go-to-tab shortcut in the tooltip (preserving the trailing
  shortcut after the ellipsis when a long title truncates). The tooltip and the
  modifier-hold badges take the shortcut from the key bindings on every
  platform: ⌘1 to ⌘9 on macOS, Alt+1 to Alt+9 on Linux, or whatever key you
  bound instead. `{n}` in `tab-format` remains available for opt-in permanent
  tab numbers.

- Settings boolean toggles now render fixed-size symbol switches (46×24 points
  at the default 14 px font: vertical bar when on, open ring when off, and a
  hollow track with an adjacent status word when unavailable) instead of
  text-width `On`/`Off` chips, keeping control widths uniform across languages
  and contrast-checked across bundled themes.

- Hot PTY read coalescing and slice-based zero-copy VT extraction reduce
  steady-state copies and heap churn under heavy output (`#978`).

- Settings boolean switches (`140 ms`) and `auto` overlay scrollbars (`120 ms`)
  ease smoothly via cubic ease-out when motion is allowed and snap immediately
  with zero idle wakeups once settled or under `reduce-motion` (`#980`).

- Active search matches now anchor across scrollback growth, and modal overlays
  (Settings, command palette, pickers, confirm dialogs) own keyboard focus and
  hide the underlying terminal cursor (`#979`, `#980`).

- Contributor docs, PR templates, CI supply-chain and fuzz lockfile auditing
  (`fuzz/Cargo.lock`), helper scripts, CLI help, and man page (`kettle.1`)
  synchronized with 6.0.0 (`#977`, `#984`).

- The first window appears sooner. On Linux with an NVIDIA GPU under GNOME,
  launch to the compositor's first frame went from 377 to 314 ms (median
  of 15 cold starts each); other GPUs and platforms were not measured. GPU
  setup no longer has wgpu build the shaders that validate indirect draws,
  which Kettle never issues, and the first window's renderer compiles five
  of its shaders at the same time as the rest of its setup instead of one
  after another (except on OpenGL). On Linux and FreeBSD, where Kettle tries
  Vulkan first, the first window's Vulkan instance is created while the
  config is applied and the window comes up. With `gpu-backend = gl`, a
  pinned GPU or a `gpu-power-preference` other than auto, and on macOS and
  Windows, the instance is still created when the window needs it.
  `kettle --gpu-info` now reports the adapter's own maximum buffer size; wgpu
  capped it at 4 GiB while it validated indirect calls. Kettle's device still
  asks for no more than before. On the same machine Kettle's idle memory
  rose by about 3 MiB, from 170 to 173 MiB, most likely the driver's
  allocations made while compiling on the other threads.

- Theme and default selections keep selected text at 7:1 in both focus
  states, including ANSI colours. A clean perimeter preserves selection
  visibility where the fill alone cannot. Explicit user selection colours
  retain the existing 4.5:1 policy and `minimum-contrast` handling.

- Settings is easier to read and to use with the pointer. Descriptions, footer
  hints and notes take four fifths of their label's contrast against the
  panel, held between 4.5:1 and 7:1 (TokyoNight Night 7.0:1 and Kettle Day
  5.7:1, up from 4.5:1). The highlighted row and category carry a bar at their
  left edge, at least 3:1 against the panel and their fill, so the fill can
  stay light and their text keeps its contrast (TokyoNight Night's highlighted
  label under GNOME's purple accent 7.0:1, up from 4.9:1). Every control is
  one height, at least 24 points at 1x and 2x with the default font, and keeps
  one width while its value changes; a choice's arrows stay at its ends. A
  changed setting shows a **Reset** button beside its value, and the
  highlighted row shows it dimmed when it already holds its default; on a
  narrow row it becomes an icon, and on the narrowest it is left out (Delete
  still resets). Screen readers get one Reset button for the highlighted row,
  named for the default it restores ("Reset Font size to 14 px"), and `kettle
  ctl ui_geometry` reports each row's Reset chip. Rows sit under group
  headings (Appearance: Colors and text, Window, Cursor), labels are bold,
  number, text and shortcut values sit in filled wells, Reset is joined to its
  control, and the key hints move into the sidebar when they fit. The panel is
  sized in logical pixels, so a 2x display shows as many rows as a 1x one (it
  showed about half before); a 1600x1000 window at the default font size shows
  all twelve Appearance rows.

- Colour emoji are sharp and whole. Each one is rasterized at exactly the size
  its cell draws it, averaged down from the font's largest bitmap of at most
  256 pixels per em, instead of stretching a font-size image on the GPU; Apple
  Color Emoji at 13 px had come out blocky with its top flattened. Emoji also
  keep a margin of 1/16 of the row (at least one pixel) from the rows above
  and below, and the block cursor draws the same image, so moving it onto an
  emoji no longer resizes it.

- Broadcast input now outlines every pane it reaches, not only the one you
  type in. The sending pane keeps a solid outline in the theme's yellow;
  each pane that receives its input, under the tab, window or group scope,
  gets a dashed outline in the same colour, and panes outside the scope, or
  read-only or held panes it skips, keep the normal divider. A window you
  are not typing in keeps showing its own scope, which is armed. The yellow
  is lifted to 3:1 against the pane background where a theme's own falls
  short (Catppuccin Latte's was about 2.2:1), and a receiving pane's
  outline, rounded corners included, is kept clear of the unfocused-pane
  dim. A group broadcast also outlines its members in other windows.
  Per-pane titlebars use the receive colours only on receiving panes, so a
  pane outside a group no longer looks like a member. Screen readers
  describe the sending pane as broadcasting and each receiving pane as
  receiving broadcast input, and `kettle ctl ui_geometry` reports each
  pane's `broadcast` role (`sending`, `receiving` or null).

- The **↓ N lines** pill of a scrolled-back pane now reads as the button it
  is. It has an outline that is at least 3:1 against the terminal on every
  bundled theme, in an opaque window and at the default 0.99 and 0.86
  opacities, a hover and a pressed state, and after the count it shows
  the key bound to `scroll_to_bottom` (Ctrl+End by default). The key follows
  a rebind and is left out when the action is unbound or the pane is too
  narrow; the count always shows. Like a native button it now acts when the
  press is released over it; a release anywhere else, or the pointer
  leaving the window, cancels it.
  Screen readers get the key as the button's shortcut, and `kettle ctl
  ui_geometry` reports the button's state and key hint.

- Text wins over an image when the clipboard offers both, on every platform:
  cells copied from a spreadsheet paste as text instead of the path of a
  picture of them. Before, the image won on macOS, Windows and X11. A paste
  reads copied files first, then text, then an image.

- `paste-files = off` pastes nothing for copied files, on every platform.
  Before, the paste fell through to the plain-text copy of the paths that
  file managers put beside the list (on macOS, the file's name), or to an
  image of the file.

- macOS gains the standard tab, window and select-all chords of Terminal,
  Safari, iTerm2 and Ghostty: `Shift+Cmd+]` and `Shift+Cmd+[` go to the next
  and previous tab, `Shift+Cmd+W` closes the window and `Cmd+A` selects all.
  Window › Next Tab and Previous Tab, Shell › Close Window and Edit › Select
  All show them, and so do the command palette and the keyboard-shortcut
  list. `Ctrl+PageDown`/`Ctrl+PageUp` and `Ctrl+Shift+Q` still work, and
  Linux and Windows keep exactly their chords. The `}` and `{` that AppKit
  reports for Shift+Cmd+] / [ are the same chord as the brackets, so
  rebinding or unbinding either spelling replaces the whole chord, and no
  list shows a brace. While a program owns the keyboard, Shift+Cmd+] / [
  reach it only when there is one tab, as Cmd+1-9 do; Shift+Cmd+W and Cmd+A
  stay Kettle's, as Cmd+W and Cmd+C do. Cmd+A selects the whole scrollback
  and screen, or in the alternate screen the screen the program drew; with
  Find or another text field open it selects that field's text. On macOS a
  shortcut hint now always shows the Cmd chord when an action has one,
  rather than whichever chord has the shorter name; checked against every
  default action, this changes no hint other than the four above.

- The command palette, the layout picker and the SSH launcher show up to 12
  rows at a time instead of 8 when the window has room; the theme picker
  keeps its 14.

- On a HiDPI display the command palette is as wide, in points, as at 1x:
  56% of the window, from 360 to 720 points. It was held to 720 pixels, so
  on a 2x Retina display a 1280-point window got a 360-point palette, about
  43 columns, too narrow for most command descriptions. The painted card,
  its query header, presses, accessibility and `ctl ui_geometry` all take
  one layout, so they agree at every scale. The theme, layout and SSH
  pickers keep their pixel widths.

- Command palette rows can carry a short description after the label, in
  secondary text, where the label leaves something out: which way a split's
  divider runs, where a new or duplicated tab or pane starts, that the
  prompt jumps and output selection need shell integration, and that help
  opens in the browser. A description is shown whole or not at all. The
  parenthetical notes that used to sit in five split labels moved there, or
  were dropped where they only repeated the label, and "About kettle" and
  "Open kettle help / README" read "About Kettle" and "Open Kettle help".
  For every query, between equally good matches, a command with a shortcut
  now ranks first, ahead of a shorter label without one: `split` lists Split
  right, Split down and Split automatically before Split up and Split left,
  in English and Spanish, and `tab` lists the tab commands that have
  shortcuts first. A search of four or more characters that matches fewer
  than three labels also searches descriptions. For a screen reader each
  command's name is its label, and its description is the shortcut in words
  ("Command T" for New tab on macOS, "Control Shift T" elsewhere; never
  glyphs), then the description; checked with Orca and in the macOS
  accessibility tree. On Linux each result also exposes its place among all
  results, not among the rows in view (AT-SPI `posinset`/`setsize`), which
  Orca reads as "1 of 6" after `split` when its "speak position in set"
  option is on; macOS's AccessKit adapter does not pass it on.

- With nothing typed, the command palette lists its commands under headings
  in order of use: Tabs (New tab, Close tab, Next tab, Previous tab first),
  Splits, Panes, Windows, Search and selection, Scrolling, Text size,
  Appearance, Terminal, Broadcast input, Previews, Layouts, profiles and SSH,
  Settings and Help. Profiles sit in their group and update rows under Help.
  Typing shows the ranked list without headings, and so does the
  keyboard-shortcut list. Arrows, Enter, the pointer and screen readers skip
  the headings; screen readers keep one flat list and hear a group's name
  after its first command. `ctl ui_geometry` leaves headings out of the
  picker's `rows`; each row's `index` is still its painted row, so the empty
  palette's first command has `index` 1, and a new `option` field gives the
  command index that selection, Enter and accessibility use (0 for it).

- The bell marker is a drawn bell instead of a triangle, which read as a
  warning: a round dome, a lip and a clapper, 11 pixels at 1x in the theme's
  yellow lifted to 3:1 against its tab, with the lip, the gap under it and
  the clapper on whole pixels so it stays crisp at 1x.

- The visual-bell flash follows `reduce-motion`: with motion held back (by
  the setting or the system's Reduce Motion under `auto`) the pane no longer
  flashes, and the bell mark on the tab shows the bell instead.

- The scrollbar is easier to find. A pane with history shows a faint channel
  the height of the terminal under its thumb, and scrolled back the bar
  widens to at least 10 px, its channel as wide as the thumb. The thumb is
  at least 40 px long, so it stays findable with 10,000 lines of history.
  Its colours are worked out per theme: at rest the thumb is at least 3:1
  against the background on every bundled theme (it was 1.55:1 on Kettle
  Day), and at least 4.5:1 while scrolled back or under the pointer. The
  one exception is Hot Dog Stand's active thumb, at 3.57:1 when the bar is
  translucent and blends in linear light, where reaching 4.5:1 would cover
  the text under it. Command ticks widen with the bar and stand out from
  the channel and from the thumb where they cross it. With
  `scrollbar = always` the bar no longer changes width when hovered, and an
  empty channel never widens. The bar is solid only where it fits in
  `window-padding-x` in an opaque window; elsewhere it and its ticks stay
  translucent so text under them shows. The bar stays inside a pane
  narrower than it. Screen readers get the bar's painted bounds. A fresh
  pane with no history still shows no scrollbar in `auto` mode, and
  `scrollbar = never` is unchanged.

- `ssh-host` entries whose target starts with `-` or contains whitespace,
  control or bidi characters, or whose name is longer than 128 bytes or holds
  control or bidi characters, are now ignored, and `--check-config` reports
  them. None of those targets could connect, but some of those names worked
  before and are now dropped: a name containing a tab, another control
  character or a bidi mark, and a name over 128 bytes. In the SSH launcher, a
  typed target that starts with `-` or contains whitespace or control
  characters shows only a row saying why it cannot be used; the hosts it would
  fuzzy-match are hidden, and Enter leaves the launcher open instead of
  starting `ssh`. The "No configured host matches" row is gone: the Connect row
  takes its place.

- The macOS menu bar reads like a Mac app's. View has one Enter Full Screen
  item, on Control-Command-F, that reads Exit Full Screen while the window
  is full screen; before, View listed Kettle's item and the system's both.
  F11 and the green button still toggle the same full screen. Shell lists
  Split Left and Split Up beside Split Right and Split Down. Window starts
  with the system's Minimize (Command-M) and Zoom and ends with Bring All to
  Front. Full screen, Minimize and Zoom work on a borderless window too, and
  Minimize and Zoom are off while the window is full screen, as in other
  apps. English titles are in title case: SSH Launcher…, Quick-Select Hints
  and Toggle Quick Terminal. A chord you bind yourself still wins over the
  menu's. When Command-M and Control-Command-F are not bound in Kettle, macOS
  takes them for the menu before Kettle sees them, so programs running in
  Kettle and keybind capture in Settings don't receive them.
- The key hint beside a picker's search field and its "No matching command"
  style messages are easier to read: they use the same clearer grey as menu
  shortcuts, at least 7:1 against the panel where the theme's own text
  reaches that, instead of about 4.5:1. Unavailable rows in right-click menus
  stay dimmed.
- The command palette and the theme, layout and SSH pickers show full rows (up
  to 12, or 14 in the theme picker) starting right under the search field when
  the list is longer than that, instead of six rows under an empty strip, and
  a thin scrollbar thumb at the right edge shows where in the list you are.
  The panel ends at its last row in a short window. The wheel and the arrow
  keys scroll as before; the strips that scrolled when hovered are gone.
  Right-click menus are unchanged.
- The command palette ranks a command by the best way the typed text fits
  its name, and leaves out names the text only lies scattered through while
  a closer match exists. "font" now lists the font-size commands and no
  longer puts "Focus next pane" first, "split" no longer lists the broadcast
  and close-confirmation rows, and "theme" marks the word in "Next theme"
  instead of the "t" of "Next". The SSH launcher and theme picker rank by the
  same better fit. A text that only fits scattered still lists everything it
  fits.

- On macOS, Kettle waits up to 3 ms before painting a typed echo from a pane
  whose echoes have been arriving in two writes, so both writes can land in
  one frame. The second write wakes Kettle, and Kettle paints when it handles
  that wake; only an echo that comes in one write waits the full 3 ms, and so
  does a key typed before the previous key's echo has arrived.
  zsh-autosuggestions redraws each key that changes its suggestion in two
  writes about a millisecond apart, first without the gray suggestion and
  then with the new one, and Kettle could present the first on its own for a
  whole refresh. A pane starts waiting when the echo of a typed character or
  backspace arrives in two writes within 3 ms, and stops 5 seconds after the
  last such echo. Only typed characters
  and backspaces wait: Enter, Tab, arrows and other control keys are painted
  at once, even in a pane that waits, and so is type-ahead while the pane is
  still printing. A paste of any length never starts a wait or teaches a pane
  to wait. Shells that echo each typed key in one write are painted at once,
  as before. `ui_geometry.typed_echo.settled_echoes` counts the waits that ran
  to their deadline, and `settled_early` those that ended at the second write.
  In a live comparison on macOS with zsh-autosuggestions, a build that always
  waited the full 3 ms, before the wait could end early, cut the frames that
  showed a half-written echo from about one per split echo to one in twenty.
  Ending the wait at the second write has not been measured live.

- The command palette names the broadcast chord's row after the scope it
  turns on, so with `broadcast-default = all` it reads "Broadcast input to
  every pane in window" instead of claiming the tab. Each scope is listed
  once in both languages. A new `broadcast_panes_in_tab` action always
  broadcasts to the focused tab, whatever `broadcast-default` says; it has no
  default chord. `broadcast-default = off` still keeps the chord from turning
  broadcast on.

- The profile menu is now called New Window with Profile (Nueva ventana con
  perfil), since each profile has always opened in a new window. In the
  macOS Shell menu it sits right below New Window.

- The size chip a window resize shows (`120×40`) is now as wide as its drawn
  text, measured from the same text it paints, rather than from a count of
  grid cells. That lets it fit the font size caption, and on any platform the
  plain `cols×rows` chip may be a pixel wider or narrower than before.

- When a window loses focus its selection turns a neutral grey, as a selection
  in an inactive macOS window does, instead of a dimmer shade of the same
  colour, so it changes colour as well as strength. The grey stays at least
  1.3:1 quieter than the focused colour and reaches 2:1 from the theme's
  background where selected text can keep 7:1 on it; where it cannot, a
  perimeter at 2:1 or more keeps the selection visible. With the window's
  background see-through (the macOS and Windows default), selection colours
  and that perimeter are now measured against the background as it shows over
  the desktop, not against the theme's solid colour. Where the background as
  shown would pass the selection itself, as TokyoNight Night's does over a
  white page below about 65% opacity, both colours stay those of an opaque
  window. Selection colours you set yourself (`selection-background` or
  `selection-foreground`) get no perimeter: in a see-through window their
  unfocused grey reaches about 2:1 where the focused colour leaves room for it
  (TokyoNight Night at 86% opacity: 1.85:1, from 1.31:1 before), and the
  focused colour moves a little further from the background, on the side it
  already sits, while selected text keeps at least 4.5:1. At Linux's 99%
  opacity they change by about 1%, and an opaque window, or one under macOS
  Reduce Transparency, keeps the focused colour they had.

- Background tabs in a top or bottom tab bar mark their state with a shape
  as well as a colour: a filled dot for new output, a ring when the output
  has stopped, and a drawn bell when the bell rang. The marks are larger,
  scale with the display instead of shrinking on Retina screens, and keep at
  least 3:1 contrast against the tab behind them, hovered or not. Vertical
  tabs keep the old dots until 6.1. Screen readers read the state after the
  tab's name, for example "build, bell rang".

- The active tab's bar is thicker (3 pixels, scaled) and keeps at least 3:1
  contrast against both the tab and the strip, in broadcast mode too. Over
  a wallpaper, some strip colours leave no colour at 3:1 against both (41
  bundled themes under the default `chrome-background = theme`), and the
  bar then takes the strongest contrast it can.
  Hovering a tab or a strip button now shades it more lightly, so the active
  tab stays the strongest mark in the strip.

- When closing a tab, window or pane would stop a program running in a
  single pane, the question names it: "The program sleep is still running."
  Only the program's name is shown, never its arguments. Shells, programs
  Kettle cannot read, and Windows keep the general wording.

- Kettle's own menus look more like the system's. The right-click menu and
  its submenus are rounded panels on a soft shadow, as the command palette,
  theme and other pickers now are too, and in all of them the highlighted row
  is a rounded, inset highlight instead of a full-width tint with an accent
  bar. An open submenu covers its parent's highlight and labels, shadow
  included, where the two overlap, and an open menu covers a notification
  beneath it. Fonts, row heights and where each row responds to the mouse are
  unchanged.
- The terminal's right-click menu offers Find… and Clear Scrollback, next to
  Copy, Paste and Select All. Before, they were only in the palette and the key
  bindings.
- Tab strips and menus are easier to read. Inactive tab titles and resting
  tab close buttons in a top or bottom tab bar, and menu shortcut hints, reach
  7:1 contrast where the theme's own text does (they stopped at 4.5:1); tab
  text still stays at least 3:1 in an unfocused window. A disabled menu row's
  hint stays dim. The tab close × (✕ in a side tab bar, still inside its
  chip), the new-tab +, the options ▾, GNOME's header ≡ and its window buttons
  are drawn larger, inside the same click targets.

- Text is larger by default on Linux, the BSDs and Windows: `font-size` is
  14 px there (was 13), close to GNOME Terminal's 11 pt and Windows
  Terminal's 12 pt. macOS keeps 13 px. A fresh window grows with the font to
  keep about 164x44 cells on a 1080p monitor. A maximized window on a 1366 px
  wide laptop fits 159 columns, past the 144 at which Claude Code's diff
  panel opens; a fresh window there stays within 90 % of the screen and fits
  143. A 1280-logical-pixel display gets 149 columns maximized. Reset font size
  returns to the platform default, or to the configured `font-size`. Settings
  and `--check-config` label font sizes in logical px.

- Inactive-pane text reserves contrast for antialiased glyph coverage, so
  bundled-font stems remain readable instead of falling just below 4.5:1.

- The terminal is inset 12 px from the window edge by default (was 8).
  `window-padding-x` and `window-padding-y` still set it. A fresh window
  grows by the extra padding to keep its grid where the monitor has room:
  about 164 columns on a 1080p monitor and, at macOS's 13 px font, 154 on a
  1366 px wide laptop.

- Detected URLs and paths are underlined only while hovered, as in most
  terminals, so a screen of links no longer looks busy, competes with a
  selection or hides which link is under the pointer. The new `link-underline`
  key's `always` value brings back the thin, dim resting line. OSC 8 links
  keep their dotted resting underline; hover, the destination pill,
  Cmd/Ctrl-click and quick-select hints are unchanged.

- Background opacity now works on GNOME, X11 and other Linux sessions that
  cannot blur windows. With window blur on, Kettle used to raise the opacity
  to 99% there, so the Settings slider seemed to do nothing; the window now
  keeps the configured opacity, as it does with blur off. The Linux default
  stays 99%. Wherever the session cannot blur (those Linux sessions, KDE
  Plasma on X11 included, and Windows without its system backdrop, such as
  Windows 10), the Settings Window blur switch reads **Unavailable** instead
  of On, without the accent fill and with a hollow knob, and says "This
  session cannot blur; saved setting: On. Opacity still applies." under it, in
  English and Spanish; it still turns blur off. On Wayland, while Kettle asks
  the compositor (up to about half a second), it reads **Checking…**, so it
  never shows On before Unavailable. The footer of the Window blur and
  Background opacity rows drops its hint about what blur needs.

- In Kettle's GNOME header bar the new-tab options button is the window's
  primary menu, named "Main menu" and placed at the end of the header as GNOME
  apps place it. It is drawn as GNOME's 16 px symbolic ≡ icon rather than a
  font glyph, so it looks the same whatever fonts are installed.

- A click in the terminal shows the cursor at once and restarts its blink,
  as a click does in GTK and macOS text views, whether the click selects,
  goes to a program that reads the mouse or opens the context menu. While
  you drag a selection the cursor stays solid, and it starts blinking again,
  visible, when you let go. Moving the pointer and scrolling leave the blink
  alone.

- The cursor stays visible for one whole blink period, 1.06 s at the default
  `cursor-blink-interval = 530`, after anything that restarts its blink: a
  key, a paste, a click in the terminal, focus, Reset, closing an overlay, a
  setting change, or a program switching the blink on or off (DEC mode 12).
  It used to go dark half a period (0.53 s) after any of them, so a glance
  or a screenshot just after touching the terminal could find no cursor.
  After the hold it blinks on and off with the same half-period as before,
  and typing keeps it solid. It still stops, visible, after
  `cursor-blink-timeout`, and `cursor-blink = false` is unchanged. On macOS
  the window server takes over an idle window's blink at the end of the hold
  at the earliest and shows the same timing. GTK text views hold their
  cursor for about one blink period after a key or a click in the same way.

- An unfocused window's selection in a theme's colours stays at least 2:1 from
  the background (was 1.5:1), by its fill or, where the fill must stay quieter
  to keep its text at 7:1, by its perimeter, so it stays visible while still
  quieter than the focused one.

- A theme selection colour too faint for 3:1 against the background is now
  strengthened as a deeper or lighter tint of its own hue, not greyed toward
  white or black: TokyoNight Night's default selection stays blue instead of
  turning slate (`#5d6781`). A theme's selection is strengthened only as far
  as its text keeps 7:1, and a perimeter makes up the rest; TokyoNight Night's
  `#283457` set as `selection-background` becomes `#4d64a6` in an opaque
  window. A selection across a status line or prompt keeps that one fill over
  every program-set background it stands out from. A cell whose background it
  does not stand out from, such as one that matches it, gets a fill of its
  own, so the selection no longer vanishes there. In a translucent window, the
  macOS and Windows default, the ratios are measured against the background as
  it shows over the desktop. Link underlines inside a selection or search
  match, hovered or not, are drawn at their 1 px resting weight in the colour
  of the text above them, not link blue or the hover accent.

- The paste confirmation puts its counts on their own line, keeps each count
  with its noun when wrapping, lists Paste without controls first after Cancel
  when the text holds controls, and shows a raw Paste in the warning colour.

- Delete or Backspace resets the highlighted setting to its default. The
  Settings footer lists this shortcut.

- The focused pane's title is bold as well as highlighted, so focus does not
  rest on colour alone.

- On Linux, `restore-session = auto` (the default) now reopens the previous
  session, as Ptyxis, GNOME's terminal, does. Set `restore-session = false` to
  open fresh windows as before.

- Large output is processed faster: plain ASCII skips the grapheme tables, and
  the session-log stripper keeps only its state while no log is open.

- Quick-select labels that do not fit in the blank space before a match go in
  the blank space after it instead of covering the match's first letters.

- The terminal's right-click menu shows Copy greyed out until something is
  selected, puts a divider between a link's actions and the clipboard's, and
  right-aligns submenu arrows.

- Selected and search-highlighted text, links and decorations stay readable;
  inactive windows use a subdued selection and a steady hollow cursor. Settings
  can hide or retain the unfocused cursor shape, and cursor shape/blink edits
  now apply to running panes.
- `copy-trim-whitespace` (on by default) drops trailing whitespace at each
  copied line's end, for blocks as well as stream selections; `false` copies
  the selection exactly as displayed, including block widths.
  README and Settings now explain Option/Alt block selection and Shift-click
  extension.

- `restore-session` now defaults to `auto`: on macOS it follows "Close windows
  when quitting an application" and restores when unchecked. Windows
  still opens fresh; Linux restores the previous session. `true`, `false` and
  legacy boolean spellings remain valid, and Settings offers all three choices.

- Automatic selection and search text colours meet 4.5:1 contrast against
  their highlight, including dim text and underlined links, while preserving
  readable cell colours and explicit highlight foregrounds.
- Horizontal tab strips draw larger + and ▾ controls and use at least 4.5:1
  contrast for control glyphs and inactive titles. A single tab hides its close
  button until hovered; every tab shows it again with multiple tabs.
- Joined emoji, skin tones, flags and VS16 emoji now share grapheme cells by
  default. Set `grapheme-clustering = false` in config or turn off Grapheme
  clustering in Settings > Text / Rendering for the previous scalar layout
  in new terminals. Applications can still toggle mode 2027; terminal resets
  restore each terminal's configured startup default.
- On macOS, top tabs share the title bar by default. Drag empty strip space
  or a lone tab to move the window. Double-click to use the system title bar
  action. A tab is
  at least `tab-min-width` wide, except with `scroll-tabbar = false` and in
  a window too narrow for even one tab; when more tabs are open than
  fit, the bar scrolls with its `‹ ›` buttons, the mouse wheel or a sideways
  swipe without switching tabs, and scrolls back to the current tab when you
  open, choose or close a tab, resize the window or move it to a display
  with another scale. After you close a tab with the pointer, the other tabs
  keep their size and place until the pointer leaves the bar, so you can
  close several in a row. `macos-titlebar-style = native` restores the
  separate caption; bottom, side and hidden tabs and borderless windows keep
  their previous chrome. Tab controls have at least 20 pt hit targets and
  4.5:1 glyph contrast.
- The tab strip appears only with more than one tab by default. Set
  `tab-bar = always` to keep it in a single-tab window.
- Search shows the current match and total (3/122) next to the query, has a
  Regex toggle beside Case (Case cycles on click), and draws other matches
  with stronger contrast.
- A focused selection in a theme's colours keeps at least 3:1 contrast against
  the background on every theme, by its fill or a perimeter. Search matches
  other than the current one, and selection colours you set yourself, keep 3:1
  by their fill against the theme's background colour.
- A pane scrolled into history shows a ↓ N lines button that returns to the
  live bottom, and the scrollbar's hover target is wider.
- `scrollback-bytes` defaults to 64 MB, so the default 10,000-line history
  fits at common window widths.
- Scrollback holds far less memory and resizes much faster at large histories.
  Rows leaving the bounded hot ring (`max(4 * lines, 256)` rows) move into
  LZ4-compressed immutable blocks (storing text, run-length attributes, and
  per-line layout metadata separately), and column changes recount regular cold
  lines from layout metadata without decoding cell arrays. In a maximized
  1600x1000 pane on Linux, 1,000,000 lines grow Kettle by 15.0 MiB (15.8 B/line,
  50.6 MiB total) instead of 2.31 GiB, print 2.1x faster (0.69 s vs 1.47 s), and
  reflow on shrink in 24.6 ms instead of 1.23 s (115.2 ms vs 2.63 s on widen).
  Trailing blanks with a background, attribute, or link remain preserved,
  `scrollback-bytes` keeps the same line cap as before, and search, selection,
  copy, and hyperlinks stay exact across cold history.
- The context menu puts the actions for what you clicked first (Copy, Paste,
  Select All, and Open or Copy Link on a link) and groups pane, tab, title
  and appearance commands into submenus, so it no longer scrolls. Each
  submenu row is described to screen readers as a submenu. On macOS,
  menus and the command palette write shortcuts as ⌘V, ⇧⌘D and ⌃⇧A.
- With grapheme clusters on (mode 2027), emoji ZWJ sequences and emoji with
  skin-tone modifiers draw as one glyph across the cluster's width, and emoji
  presentation fills the cell height like other emoji.
- The tab strip draws the active tab as a raised surface in the terminal's
  background with an accent edge, inactive tabs as muted labels without a
  fill, and activity as a dot before the title. The default `tab-format` is
  now `{title}`; set `tab-format = {n}: {title}` for the previous numbered
  labels.
- Settings opens as a centred two-pane window: categories in a sidebar, a
  search field that finds settings by name, description or config key, a
  one-line description under every setting (short enough in English and
  Spanish to show whole in a 1280x820 window at the default font size).
  Narrow windows fall back to a single pane.
- The command palette and the theme, layout and SSH pickers open as one
  centred card near the top of the window, with the query field above its
  results, and command labels highlight the characters that match the query.
  Narrow headers keep complete key-hint segments ending with Esc when they
  fit beside the full query; hints disappear when the query needs the space.
- On macOS, `Cmd+D` splits beside and `Shift+Cmd+D` splits below, as in
  iTerm2, Ghostty and Warp. `Shift+Cmd+D` no longer closes a pane; panes
  close with `Ctrl+Shift+W`, and `keybind = cmd+shift+d=close_pane` restores
  the old chord.
- Reopening Search selects the remembered query, so typing replaces it
  instead of appending to it.
- A tab with a single pane no longer draws a frame around it; pane borders
  appear once a tab is split, and while broadcast input is on.
- Right-clicking a tab opens a menu for that tab, with Rename Tab…,
  Duplicate Tab, Move Tab Left, Move Tab Right, Close Tab and Close Other
  Tabs, instead of the terminal's menu. Each acts on the tab you clicked, not
  the active one. Close Other Tabs asks once, under `ask-before-closing`, for
  all the tabs it would close, and closes only the panes it asked about, not
  a tab or split opened while the question was up.
- `kettle ctl ui_geometry` reports a context menu's `anchor` as what the
  menu was placed around (the pointer, or for a menu opened from the
  keyboard the text cursor's line) instead of the panel's corner, which
  `rect` already gives.
- Upgraded dependencies across product, fuzz and vendor lockfiles:
  `pin-project-lite` to `0.2.19` (replacing yanked `0.2.18`/`0.2.17`),
  `sysinfo` to `0.40.5` (handling fallible snapshot creation without panicking
  in `kettle-remote`), `read-fonts` to `0.47.0` (supporting GPOS mark-anchor
  format 1 and format 2 subtables in `kettle-render`), the `merman` family to
  `0.9.4` with `roughr-merman` `0.12.6`, `hayro`/`hayro-interpret`/
  `hayro-syntax` to `0.9.0` (retiring the vendored `hayro-syntax-0.8.0` copy
  now that upstream includes `LaurenzV/hayro#1510`), `resvg`/`usvg` to
  `0.50.0` (with `harfrust` `0.15.0`), `notify` to `9.0.0`, and compatible
  patch updates across Cargo, fuzz and vendor graphs.

### Security

- Updated `curve25519-dalek` from `5.0.0` to `5.1.0` (`RUSTSEC-2026-0620`,
  fixing an AVX-512 scalar multiplication arithmetic bug in `kettle-update`'s
  Ed25519 signature verification dependency).

- Bracketed paste marker scrubbing preserves the opening `\x1b[200~` header
  across dropped C1/control bytes, and one-line paste previews strip Unicode C1
  controls and bidi formatting characters (`#982`).

- Sandboxed Lua VMs (`Safe` / `Restricted`) disable `string.dump` and reject
  precompiled bytecode chunks across both Lua `load()` and Rust entry points
  (`#982`).

- Remote session detection (`ssh`, container runtimes) rejects empty or
  leading-dash host/user/container tokens and stops option parsing after `--`
  (`#982`).

- Animated WebP preflight checks the unrounded `ANMF` chunk chain on odd-sized
  chunks, `SliceSink` caps retained scratch capacity with geometric
  sequence-buffer growth, and `DeferredGraphics` charges its full retained
  buffer capacity against `transient_cpu_bytes` (`#982`).

- A Kettle built for a Unix other than Linux or macOS, which Kettle does not
  ship, now refuses to start a program in a pane. On those systems it could
  not find every file it had open, so a file left open above a limit that was
  lowered afterwards could have been passed on to the program. Linux and
  macOS are unchanged.

- `kettle video-frames` can no longer destroy a file that takes the output's
  name while the sheet is being written. Kettle used to check the name and
  then rename the sheet over it, so a video moved onto that name in between
  was lost to the JPEG. The sheet now trades names with whatever is there
  and removes the displaced file only when it is the one that was checked;
  anything else is put back, or, if it cannot be, kept beside the output
  under a name beginning `.kettle-`, and the command fails.
  Replacing the last sheet works as before. On a filesystem that cannot
  trade names the old file is moved aside first, and one that can neither
  rename exclusively nor hard-link is refused.

- On Linux, a program on the session bus could send Kettle a D-Bus message
  of up to 128 MiB and have Kettle set that much memory aside for it before
  reading it. The connections Kettle opens for desktop settings (light or
  dark, reduced motion, button layout), the global shortcut, notifications,
  the image viewer and showing a file in its folder now look at a message's
  declared length first and discard anything over 64 KiB without buffering
  it; a length past the 128 MiB the protocol allows still ends the
  connection, as before. The screen-reader connection, which a library
  opens, is not covered. The connections Kettle opens itself now need a
  session bus on a unix socket, which is the default on Linux desktops; a
  session bus reached only over TCP is no longer used for them.

- On macOS and Windows the clipboard is read on its own thread. A program that
  holds the clipboard and is slow to hand over its text could freeze the
  window for as long as it took; now the window waits at most two seconds for
  a clipboard read. A paste preview or a program's OSC 52 request then gives
  up, and an OSC 52 write never overtakes a read made before it. On Windows a
  paste gives up too. On macOS a paste you asked for still arrives if the
  clipboard answers within a minute, for example once you allow the paste when
  macOS asks. A notification says Kettle is waiting; typing or clicking in the
  window stops the wait, and pressing paste again keeps it. The paste lands
  only where it was asked for: if that pane, field or broadcast changed
  meanwhile, nothing is pasted and a notification says so. A clipboard preview
  waits two seconds in all, not two seconds per read. An OSC 52 write, or a
  copy in Kettle, made while a slow read holds the clipboard waits two seconds
  and is then dropped, never applied later. A program that never hands over
  its text still keeps the clipboard from Kettle, and every clipboard action
  gives up until that program answers or exits. Modal text fields, including
  the Find query, reject clipboard reads over 4 MiB and show a notice on
  rejection or timeout. Terminal text pastes use `paste-max-bytes` (64 MiB by
  default). macOS and Windows may copy the entire clipboard object into Kettle
  before Kettle can apply the limit.

- A PNG pasted from the Linux clipboard is read up to 64 MiB (the X11 route
  allowed 256 MiB) and decoded with limits set before any pixel memory is
  allocated: 16,384 pixels a side and 256 MiB, where the decoder's defaults
  had no side limit and allowed 512 MiB. On Wayland the image is decoded off
  the window thread and re-encoded, so the temporary file never carries the
  source's own bytes or metadata.

- Notification text from programs and scripts is stripped of Unicode bidi
  formatting characters, which could reorder what a notification says, as
  well as control characters, before it reaches the desktop, the toast or
  `protocol_notification` subscribers. On Linux, a body sent to a
  notification server that renders markup is escaped, so a program's text
  cannot become bold, a link or a local image there.

- The SSH launcher passes its target to `ssh` after `--`, as
  `ssh -t -- <target>`, so a target can never be read as an ssh option such
  as `-oProxyCommand=…`. Sessions saved earlier replay their stored command
  unchanged.

- A paste carrying a bracketed-paste end marker (`ESC [201~`) now asks first
  even where bracketed paste is on, as such text was made to escape it. Kettle
  still removes the marker whichever choice is made.

- Update pulldown-cmark to 0.13.6, fixing quadratic parsing of nested image
  wikilinks (RUSTSEC-2026-0433, #763), and async-executor to 1.14.1, replacing
  a yanked release.
- Update webpki-roots to 1.0.12, so the updater no longer trusts the Buypass,
  Certigna, DigiCert Trusted Root G4 and QuoVadis G3 roots that Mozilla
  removed, and zip to 9.9.0, which checks an archive's end-of-central-directory
  record and header lengths more strictly.
- Keep an atomically replaced file's group, clear macOS extended ACLs when
  repairing an owned private directory, and reject parent-directory
  components before repairing modes.
- Resolve trusted symlinks and Windows reparse points one component at a
  time, like realpath(3), following a link only when the directory holding
  it is trusted (at most 40 links and 4096 components). Relative dotfile
  links such as `../../dotfiles/kettle/config` keep loading.
- Leave a visible export in place when its creation check fails instead of
  unlinking a name in an untrusted parent, and charge queued directory
  entries against the shared removal budget as they are listed.
- Warnings about the config file no longer repeat what the file says. A
  setting Kettle ignores is reported by line number and, for a known setting,
  its name; a `trigger` whose pattern does not compile is reported by its
  position. Before, the warning on stderr quoted the rejected value, the
  unknown key or the whole line, which could be an `env` value, a trigger
  pattern and its command, or anything pasted into the file by mistake.
  `kettle --check-config` still prints the unknown keys and the rejected
  values.

### Fixed

- OSC 8 link addresses no longer grow memory past the scrollback budget.
  Kettle keeps an address of up to 4,096 bytes, the most it opens, and drops
  a longer one rather than shortening it, so its text does not open. Link
  addresses also share an allowance as large as `scrollback-bytes` (unbounded
  when `scrollback-bytes = 0`, while the 4,096-byte per-address cap still
  applies), and clearing history, resetting the terminal, lowering
  `scrollback`, or shrinking pane height releases removed hot-ring link charges
  immediately. Before, 10,000 lines carrying 64 KiB addresses held about
  636 MiB at the default history.

- A double-click selection no longer walks the whole scrollback on every
  frame. Kettle resolves the selected word or bracket block once and keeps it
  until the pane's text changes, so a double-click on an unmatched bracket at
  1,000,000 lines no longer costs 655 ms per frame. A bracket whose partner
  is more than 262,144 cells away is now selected alone, as an unmatched one
  is.

- Find reaches old scrollback sooner. Each event-loop turn now scans history for
  about 8 ms (roughly 6 ms for match navigation and the remainder for background
  counting; an in-progress slice can run past its deadline) instead of one
  bounded step per frame, so finding the oldest of 1,000,000 lines takes about
  200 frames instead of about 3,900 while the window keeps drawing between them.
  The match count finishes in about 650 frames instead of 5,300.

- Under `resize-overlay = after-first` (the default), entering or leaving
  fullscreen, or maximizing or restoring a window, no longer shows the
  `cols×rows` size chip, which stayed up for about 0.75 s after the window had
  settled. Resizing a window by hand still shows it, and so does the macOS zoom
  button.

- Erases (`EL 0`, `ED 0`), character edits (`ECH`, `ICH`, `DCH`), `VPA`, and
  linefeeds from a pending-wrap state now clear the pending wrap cleanly so
  subsequent output matches xterm instead of corrupting the last cell or
  wrapping an extra line.

- Vi motions `Last`, `FirstOccupied`, and `Middle` now clamp cleanly to grid
  bounds at wrapped bottom rows and one-line viewports scrolled to the top of
  history.

- The PTY input worker now polls for writability (`POLLOUT`) instead of sleeping
  a fixed 1 ms when the PTY buffer fills, and stops retrying immediately after
  hangup.

- Leaving macOS fullscreen no longer shows the size chip when Kettle puts
  back the window's earlier size after AppKit restored a different one.

- One mouse wheel notch now reaches a program that reports the mouse, such as
  Neovim, tmux or htop, as one wheel report instead of three, so it scrolls by
  its own setting (Neovim's default `mousescroll` moves three lines, not
  nine), as in xterm and GNOME Terminal. On macOS, slow clicks from a classic
  wheel also send one report. A trackpad sends one report per 20 physical
  pixels of travel. `scroll-multiplier` still sets how far
  Kettle's own scrollback and the alternate-scroll arrow keys move.

- OSC 52 copy notices dismiss after seven seconds or when you type in the pane.

- Fixed mouse hover tracking, stepper clicks, and submenu dwell and diagonal
  responsiveness across Settings, the theme picker, menus, and modal overlays,
  and dynamically grew rounded-surface buffers so complex modal and chrome
  scenes never clip or overflow. In Settings, clicking a choice's `‹` or `›`
  steps it backward or forward. The wheel scrolls a list longer than the panel
  instead of changing the row under the pointer; when the list fits, it steps a
  value only over its chip and never flips a switch.

- Single-command invalid Kitty `a=t` retransmissions preserve existing image
  data without emitting spurious `DeleteImages`, while predecoding single
  retransmits against the transient budget (`#981`).

- Chunked Kitty `a=t` retransmissions keep the existing image, its frames and
  its placements until the final chunk decodes, so an upload that fails or
  does not fit beside the old image leaves it in place (`#976`).

- macOS `AudioQueue` output stores callback userdata as `NonNull<Freed>` instead
  of `Box<Freed>` to avoid aliasing UB with the callback thread (`#982`).

- Search batching preserves forward progress across 512-match boundaries and
  combining marks, Linux `/proc` scans treat `PermissionDenied` and `ESRCH` as
  unavailable without failing sibling panes, `cursor_patch` checks every
  non-modal scene layer, confirmation dialogs and context menus cancel active
  IME composition, `kettle-ctl` releases activation slots via an RAII guard on
  handler panic, macOS updater canonicalizes bundle executables, `kettle-console`
  detaches quick-terminal launches, `--write-default-config` validates
  `--profile`, and `kettle.bash` sourcing is idempotent and `set -e`-safe when
  skipping empty completion labels (`#983`).

- A one-column symbol no longer draws over the next cell: `⚠` in Codex's
  `⚠ 1 warning` comes from the configured font again instead of STIX Two
  Math, a symbol the font lacks tries the system's monospaced face (Menlo on
  macOS) first, and a glyph still wider than its cell is scaled into it.

- A one-column terminal grid shows a wide character as a blank instead of
  crashing, and narrowing a grid to one column no longer hangs.

- A restored row no longer paints its background across the empty rest of the
  row when it follows a wrapped line or a narrower pane wraps it.

- A kitty animation that is stopped (`a=a,s=1`) keeps the loop count its client
  set, so running it again without `v` plays that many passes and stops instead
  of looping forever.

- `/copy` finds a fenced Mermaid diagram whose language tag is capitalized
  (```` ```Mermaid ````, ```` ```MERMAID ````), as GitHub reads it, instead of
  reporting no diagram.

- A restored line keeps its soft wrap when the row it wraps onto holds only
  blanks, so copying it adds no line break.

- Restored output keeps the text after a tab in its column.

- Restored output keeps blinking text's blink attribute.

- Restored output keeps the protection a program gave text with DECSCA
  (`CSI 1 " q`), so a selective erase (`CSI ? J`, `CSI ? K`) spares that text
  as it did before the restore.

- Restored output keeps the colors of the blank a wide character leaves at the
  end of a row it did not fit, and the row after it keeps its columns.

- With `restore-scrollback-remote` off, changing a pane's width no longer saves
  the output of a remote session that has ended.

- Screen readers can highlight a command palette or picker result by pressing
  or focusing it, and act on the highlighted result with the picker's Choose
  button. Selecting a result never runs it. Pressing a quick-select label acts
  on it, as typing the label does.

- Screen readers can open the link under the pointer by pressing it, as a
  Ctrl or Cmd click does.

- Screen readers hear a picker result's whole name when the panel is too
  narrow to show it.

- Screen readers treat the command palette, the pickers, Settings and title
  editing as modal dialogs, as they already treated confirmations.

- On Linux, screen readers report each Settings switch as checked or not
  checked.

- On Linux and Windows, screen readers hear each Settings row's place in the
  list, such as 3 of 12.

- A screen reader's cursor can reach Settings rows scrolled out of the panel;
  moving to one scrolls it into view.

- Selecting a Settings row with a screen reader no longer changes its value:
  the platforms send selection as a press. The row's Change button changes it,
  as a click on the row does.

- Screen readers find only tabs in the tab list; New Tab, the New Tab menu,
  Settings and the header buttons are in a toolbar beside it.

- The find bar's match count and status reach screen readers as one named
  status, with no unnamed second one.

- The New Tab button and the GNOME header's Find button act when released over them, like native buttons, so pressing one and dragging off cancels instead of opening a tab or toggling Find. A dialog, menu or picker that opens while one is held cancels it too.

- A scrollbar no longer stays lit and wide after the pointer leaves it for a pane whose program tracks pointer motion.

- The pointer shows the arrow, not the text cursor, over a scrollbar and while dragging it, and the text cursor comes back, and the bar narrows, as soon as a drag ends over text or outside the window.

- The pointer shows the text cursor over the command palette's field, the picker filters, the title editor and the Settings search and value fields, as it already did in Find.

- The pointer turns into a hand over a link only while a click would open it (Cmd or Ctrl held, or `link-single-click` on); a plain hover keeps the text cursor.

- Tabs, their close buttons and the title-bar buttons no longer light up or show the hand cursor under the command palette, Settings, a picker or a dialog, where a click would not reach them.

- A program that tracks the mouse no longer hears the pointer moving over the tab bar, the status bar or another split as motion at its edge.

- A Settings switch under the pointer now reacts like a button, on the
  highlighted option too, where the row's highlight hid any hover.

- Turning Window blur on where the session cannot blur, such as X11 without
  a compositor's blur, no longer makes Settings ask for a new window or a
  restart; the switch reads Unavailable.

- Reset in Settings no longer stops at a font size that only rounds to the
  default, such as 13.4 px from a font = Mono 13.4 line; it sets the real
  default and keeps the font family.

- Settings answers the pointer: options and categories light up under it,
  and Reset and choice controls react like dialog buttons, without moving
  the keyboard highlight.

- In light themes the highlighted Settings option and the open category now
  have a tint you can see (at least 1.3:1 against the panel); before, only
  the bar at their edge showed which was highlighted.

- A long value scrolled in a text field, such as a path in Settings' Image
  file prompt, no longer shows a cut-off sliver of a letter at the left edge
  that looked like a second caret.

- While you search Settings, its title reads "Search results" and no
  category is marked as open, since the results come from every category.

- Reset in Settings removes the option from your config file instead of
  writing today's default into it, so the option follows the platform's
  default (and later ones) and the file no longer gains a line with each
  reset. It saves in one step: a reset that cannot be saved leaves the file
  and the option as they were, and one saved but not confirmed on disk
  applies with a warning.

- In Settings search, Tab leaves a search with no matches, and clearing a
  search you didn't move into puts the highlight back on the option it was
  on, rather than on a match of something typed on the way.

- On macOS the Settings Window blur switch is as wide as the other switches;
  it kept room for an Unavailable state that macOS never shows.

- The Settings guide and Getting started now give Cmd+, as the macOS
  shortcut for Settings; they said Ctrl+, on every platform.

- The Settings Language row no longer repeats "Applies when Kettle restarts"
  in the footer while the choice is the running language; the footer speaks
  up once a restart is needed, as documented.

- On macOS, the Settings Keybinds page shows each action's Cmd shortcut, as
  the menus do; Previous tab read Ctrl+PageUp beside Next tab's Shift+Cmd+].

- When Settings refuses a shortcut key pressed without a modifier, the row
  now says "Add a modifier, Esc to cancel" instead of only sending a desktop
  notification.

- On macOS, choosing Settings… (Cmd+,) while Settings is open no longer
  sends it back to its first page and drops your search; it stays where it
  is.

- Settings keeps saying "Restart Kettle to apply graphics changes" after you
  close and reopen it, for as long as a renderer or GPU change is still
  waiting for a restart.

- In Settings, ← now turns a switch off and → turns it on, instead of both
  flipping it, and Space or Enter no longer steps a number up with no way
  back down.

- Settings takes Home, End, Page Up and Page Down to move through options
  and search results, and Shift+←/→ changes a number ten steps at a time.

- In Settings, `G`, `Ctrl+D` and `Ctrl+U` no longer land on a dimmed option
  that doesn't apply; like the arrows, they skip it.

- `tab-min-width` is measured in logical pixels, as documented. On a display
  with a scale above 100% tabs could shrink to a fraction of the width set
  (half on a Retina display) before the tab bar started to scroll.

- On Windows, Kettle could fail to open one of its own files, such as a
  saved session or a recording, when the file's permissions gave your account
  Modify rather than Full control. Before tightening the permissions it asked
  Windows for the right to change the file's owner, which Modify does not
  include, and Windows refused. It now asks for that right only when it has
  to move a file from the Administrators group to your account, so a file
  whose permissions Kettle may tighten opens, and its permissions are then
  limited to your account.

- On Linux a flag such as 🇯🇵 drew as two boxed letters, and some emoji such
  as ✅ drew in black and white, in tab titles, the GNOME header title and
  pane title bars. These titles now draw emoji in the same colour emoji font
  as the terminal. A title shortened to fit no longer cuts a flag, a skin
  tone or a joined emoji such as 👩‍💻 in half.

- A tab or pane title shortened to exactly fill its space could lose its
  last words and its ellipsis to a second line that the tab bar cut off.
  These titles now always stay on one line.

- Search matches and selections in right-to-left lines now cover every
  Arabic letter they hold. A letter drawn wider than its cell, such as a final
  ص or ث in Noto Sans Arabic or DejaVu Sans, reached past the highlight, into
  the window padding or the cells beside it, where the current match's dark
  text nearly vanished. The highlight now extends as far as the
  letters are drawn, for the current and other matches and for focused and
  unfocused selections, and its outline follows. Nothing changes with
  `bidi = false` or in lines without Arabic or right-to-left text.

- Selections and search matches now cover all of the ligature ﷽ (U+FDFD),
  which Arabic fonts draw many cells wide.

- Arabic text highlighted and drawn across another search match no longer
  leaves its ink past that match unhighlighted.

- Select Command Output no longer copies the next Bash prompt after output with no final newline, such as `printf done`; it stops where the output ends.

- On macOS, output a program writes just before it exits is no longer lost when Kettle is slow to read it, in panes and in `kettle exec`; a program that exits while its output is paused with Ctrl+S now finishes when output resumes or its pane closes.

- A recording to a file can start right after the previous recording to it stops, even if a pane was opening at that moment; it no longer reports the file as in use.

- Closing the search bar no longer moves the text. When the prompt was above
  the bottom of the window, as after `clear`, closing it pulled lines from
  the scrollback back onto the screen and pushed everything down, so you lost
  your place. Closing it now leaves the screen as it was before the bar
  opened, or, when a search found a match, keeps the top line on screen where
  it is.

- The current search match no longer has a line along its bottom edge. The
  line was the colour of the match's text and covered the lower part of
  letters such as g, j, p, q and y, so the text looked set low in its
  highlight. The current match already has its own colour; the line is now
  drawn only when a theme makes that colour too close in brightness to the
  other matches' to tell them apart, as about one bundled theme in five does.

- Kettle's whole-scrollback search function, used by its tests and fuzzing, now finds exactly what the find bar finds: matches across a soft wrap, `^`, `$` and `\b` only at real line edges, one match per accented cell, and both cells of a wide character.

- On Linux machines with many processors, about 12 or more, ffmpeg drew no
  video poster, video frame or HEIC/AVIF photo. Left to choose, it started
  filter and encoder threads for every processor, and their stacks and
  allocator arenas outgrew the media worker's 1 GiB address space before it
  wrote a picture. These one-shot decodes now run one filter thread and one
  encoder thread, as playback already did.

- A Mermaid diagram previewed from a Codex reply could come out changed: a
  space where Codex broke a word after a `/`, as in `/very/long`, or a line
  of its own where Codex wrapped before `-->`. Kettle now asks for `/copy`
  when the rows could be read either way.

- Pasting a video or document failed with "Operation not permitted" on a
  Linux file system that refuses a copy-on-write clone that way, as some
  sandboxes' tmpfs and overlayfs mounts do. Kettle now copies the bytes, as
  it already did where a file system makes no clones.

- The one-character form of the bracketed-paste end marker (U+009B followed
  by `201~`) opened the Confirm paste dialog and was then sent on by Paste
  and by Paste as one line. Both markers are now removed in that form too, in
  every mode.

- Inside a bracketed paste Kettle now drops the bytes a terminal turns into a
  signal before the program reads them: 0x03 (interrupt), 0x1A (suspend) and
  0x1C (quit), and 0x19 (delayed suspend) on macOS. A shell interrupted in the
  middle of a paste left bracketed mode and ran the rest as typed input.
  Alacritty, Ghostty and VTE neutralize the interrupt byte in pasted text too.

- With `vim-menu-nav`, `y` in the Confirm paste dialog sent the raw text even
  when it held control characters. A bare letter can be typed ahead of the
  dialog, so `y` now only takes Paste without controls, and only when that
  text cannot run a line: every receiving program has bracketed paste on, or
  the cleaned text has no line break. Otherwise, and when the recommended
  choice is the plain Paste, `y` does nothing: press Enter on the focused
  button, or use its access key.

- An answer given in the Confirm paste dialog while every receiving program
  had bracketed paste on was used even when one of them turned it off before
  the answer. The text then arrived outside bracketed paste: each line break
  as Enter, with `ESC` and the signal keys intact. Kettle now sends nothing
  in that case and asks again, describing the paste for the mode the program
  is in. The new question opens by saying the program stopped using bracketed
  paste after the answer, so nothing was pasted. A choice with no line break or control character left in it, such as
  Paste as one line, is sent as before.

- Up and Down in a confirmation whose buttons are stacked move focus from one
  button to the next. They only scrolled the text, which did nothing visible
  when it fit. A row of buttons keeps Up and Down for scrolling, except in the
  Confirm paste dialog, where they reach the Paste settings link above the
  row. PageUp, PageDown, Home and End scroll every confirmation.

- A crash, `kill -9`, power loss or a logout that hangs no longer loses the
  last changes to a saved session. Kettle saved every tab, split and window
  change at once, and every 2 seconds while busy, but the last `cd`, window
  move or output before Kettle went quiet reached disk only when something
  else happened; on macOS that was often not until you quit. It is now
  written within 2 seconds, and an idle Kettle still writes nothing and does
  not wake up. The saved output (`session.content`, up to 8 MiB) is no longer
  rewritten when nothing in it changed, and while output keeps arriving it is
  replaced at most every 30 seconds instead of every 2, and within about 4
  seconds after it stops. SESSION-RESTORE.md states the tested bounds.

- `kettle -e` and `kettle -d` launches, profile windows, `--new-process`
  launches, and a second Kettle process no longer reopen a copy of the saved
  session or replace it with their own windows. One process owns the
  session, the first started in restore mode without those options; the
  others open fresh, and `kettle --restore` there says why in a
  notification. `restore-scrollback-lines = 0` in a profile no longer
  deletes the main process's saved output.

- `kettle --config FILE` restores and saves a session of that file's own
  instead of sharing `session.json` with every other launch: two config
  files no longer overwrite each other's windows. Its files sit beside
  `session.json`, named by a digest of the config file's path. Its saved
  session used to be `session.json`, so the first `--config` launch after
  updating opens fresh; a `--config` naming the default config file keeps
  `session.json`.

- `session.json` and `session.content` are written under one lock, so another
  process can no longer pair its layout with this one's output. A save that
  timed out on the lock deleted `session.content`; it now changes neither file
  and is tried again at the next sweep.

- With `restore-scrollback-remote = false`, output from an `ssh` session that
  has ended was saved as local output once the pane counted as local again.
  It now stays out of the saved output until it has left the scrollback, and
  output after it is saved as usual.

- Screen readers on Linux and Windows heard nothing for the theme picker's
  footer: its contrast readout, with the least readable palette colour's
  number and a warning below 3:1, the theme mode and both sides' themes.
  Settings' "No settings match" was silent there too. Both were text labels
  that AT-SPI and UI Automation name from a value Kettle left empty; they now
  read the same text as VoiceOver on macOS, in the UI language.

- In Spanish, the keyboard-shortcut list opened with an empty field instead
  of "Buscar un atajo de teclado…": beside the Spanish key hint it did not
  fit even the widest picker, so it was left out at every window size. An
  empty picker field's placeholder now comes before the key hint: when both
  do not fit, the hint is left out until you type. The command palette's
  "Type a command…" follows the same rule, so it also shows in windows that
  used to keep only the hint.

- The new-tab ▾ menu's About row read "About kettle" ("Acerca de kettle"),
  while the macOS menu bar says "About Kettle". It now reads "About Kettle",
  and the update and agent-setup notices no longer start a sentence or clause
  with a lowercase "kettle".

- Control-server pointer files (`<pid>.alias.json`) no longer pile up in
  `~/.local/state/kettle/ctl` (`/run/user/<uid>/kettle/ctl` on Linux when it
  exists, `%LOCALAPPDATA%\kettle\ctl` on Windows). A Kettle whose
  environment puts its registry somewhere else, such as a test instance with
  a private `XDG_RUNTIME_DIR`, leaves one there so clients with a stripped
  environment still find it. One that crashed, was killed or quit with ⌘Q
  left it behind, and once the directory it pointed at was deleted nothing
  removed it, so thousands collected and every `kettle ctl` read them all. A
  starting control server now removes up to 256 per location whose server is
  gone, on a background thread. Pointers now record their server's start
  time, so a process that later gets the same pid does not keep one alive;
  one written by an earlier release goes once the entry it names is gone or
  belongs to a process that is gone. A running server's pointer stays.

- On macOS, quitting Kettle with ⌘Q, Quit in the app or Dock menu, or by
  logging out no longer leaves its control server's files behind. These
  quits end in AppKit's `exit()`, which ran none of the server's shutdown,
  so each left `<pid>.json` and `ctl-<pid>.sock` in the registry, and a
  `<pid>.alias.json` pointer for a Kettle whose registry is elsewhere, until
  a later Kettle's cleanup found them. Quitting, on every platform, now
  removes them first, before Kettle waits for the session write, so a client
  no longer finds a Kettle that is quitting. A Kettle stopped by a signal, or
  ended by Windows at logoff or shutdown, still leaves them to that cleanup.

- Kettle's own tests and smokes no longer read, prune or add to the control
  registry directory the OS names for the account that runs them. A Kettle
  under test with a private `XDG_RUNTIME_DIR` still published its pointer
  in, and pruned, `~/.local/state/kettle/ctl`, and `kettle mcp` and the
  `kettle` crate's unit tests looked for servers there, so a suite run inside
  Kettle could reach the Kettle it ran in. `KETTLE_TEST_OS_CTL_DIR`, for
  tests and smokes only, names the directory to use instead of every one the
  OS names; a value that is not an absolute path names none. On Windows,
  where the registry is that directory, it moves the registry too. The test
  suites and smokes set it, and the `kettle` crate's unit tests no longer
  look for a running Kettle at all.

- `run_command` output cut at its 512 KiB cap no longer ends with the spaces that came just before the cut.

- `run_command` no longer reports its output truncated when all that lay past the 512 KiB cap was blank space.

- On macOS, title-bar buttons no longer drag the window. AppKit moved the
  window with any press in the title bar, so a press on `▾`, `+` or a tab's
  close button that was dragged off came back over the button with the window,
  and a release there opened it instead of acting cleanly. Dragging a
  tab in a window with several tabs moved the window too, instead of
  reordering the tab or tearing it off. Empty title-bar space and a lone
  tab still move the window. Double-clicking empty space uses the system
  title bar action.

- The outlines of Settings' fields, choices and switches, the search
  field, the category arrows and an off switch's knob were about 1.5:1. They
  now keep 4.5:1 against the panel, and on the highlighted row against the
  highlight too, wherever the theme allows (all bundled themes but Hot Dog
  Stand in an sRGB blend, which keeps 3:1). The panel's own outline and
  sidebar divider keep 3:1.

- Tab titles stay legible on translucent backgrounds. Where needed, the
  active tab over a solid background uses up to 10% more opacity. Unfocused
  tabs keep readable titles, and their controls keep at least 3:1 contrast.

- The search bar's "No matches" fell to 4.45:1 on a translucent window,
  because the terminal showed through the bar. Over a translucent terminal
  the bar is now drawn opaque, in the colour it always had over the theme's
  background.

- The "↓ N lines" button's label reached 4.5:1 only at full ink, passing by
  a rounding step (4.503:1 in TokyoNight Night). It now keeps 4.5:1 at the
  edges of its strokes too. In a few themes the button's fill moves slightly
  toward the terminal to make room.

- On macOS, quitting with ⌘Q, the Dock's or the app menu's Quit, or by
  logging out or shutting down now saves the session on the way out, as
  closing the last window already did. Before, the restored session could
  miss whatever changed since the last background save (a directory, a
  split, a tab title), and a save still being written could be lost. The
  same quit now also deletes the private copies of pasted screenshots and of
  files opened in the image viewer, document viewer or video player, which
  were left behind. A slow disk or a hung network home holds a quit up for
  at most about 2 seconds; a session write that has not finished by then
  leaves the previous session file intact.

- A link no longer draws its hover underline across text you have selected.
  While a selection is being dragged, the links it passes over show no
  underline, "click to open" hint or hand cursor. Once the button is
  released, a selected link keeps its hint and hand cursor, and its underline
  comes back when the selection is cleared. ⌘-click and Ctrl+click still open
  it.

- Double-clicking a URL or path that wraps onto the next row selects all of it, from either row, instead of nothing.

- Starting a recording into a directory could fail with "resource
  temporarily unavailable" when a new pane opened at the same moment as
  recording retention removed an old file. Kettle now takes the next file
  name instead.

- In an unfocused window, the active tab's bar was the same colour as a
  hovered tab and reached only 1.5:1. It is now grey at 3:1 or more, with
  the same wallpaper exception as the bar itself, and vertical tabs follow
  window focus too.

- In a top or bottom tab bar, tab activity marks in several light themes,
  and the Silent mark in TokyoNight Night, fell below 3:1 contrast.
  Vertical tabs keep the old dots until 6.1.

- When the config file is saved while the theme picker previews a theme,
  such as by the picker's Contrast button or an edit in another app, the
  reload puts the preview back at once, so the window no longer briefly
  shows the saved theme under the picker.

- When `theme-schedule` switches sides while the theme picker is open, Esc
  now puts back the side the schedule switched to, as a system appearance
  change already did, and so does Enter for the side the window no longer
  wears. Before, Esc put back the theme from before the switch, and the
  window stayed on the old side until the next boundary.

- A scrolling picker (the command palette, theme, layout and SSH pickers) no
  longer leaves a blank part-row under its last result. It used to paint six
  whole rows in room for eight; it now fills its room with whole rows, and the
  last row it paints takes a click.

- On the highlighted row of the command palette and other pickers, the
  characters matching the query were drawn in the accent colour over the
  accent-tinted highlight, at about 3.5:1. They now keep at least 4.5:1 on
  every row in every bundled theme.

- On macOS, Kettle turns off AppKit's automatic window tabbing at launch.
  Kettle's tabs are its own, drawn inside one window, but AppKit's tabbing
  was left on, so under the "Prefer tabs when opening documents" system
  setting (by default, while in full screen) a new Kettle window, such as a
  tab moved to a new window, could open as an AppKit tab of another Kettle
  window, and AppKit could add its own tab items, a second Move Tab to New
  Window among them, to the Window menu.

- A screen of characters that no installed font covers no longer freezes the
  window for seconds, and terminal queries such as cursor-position reports
  are answered promptly while it draws. Finding no font for such a character
  used to shape it with every installed font, and again each time a row
  holding it was redrawn. Kettle now skips fonts whose character map shows
  they cannot supply it, and remembers the clusters (a character with any
  marks on it) that no font's map holds. The fonts chosen matched the
  previous behaviour for every character tested, alone and in a range of
  combining, emoji and right-to-left sequences.
- Settings no longer asks you to restart Kettle or open a new window after
  you change the background opacity of a window that already shows it, such
  as the 99% default on Linux. The note now appears only when the window was
  opened opaque and is turning translucent, or when blur is turned on in a
  window opened without it.
- The transient terminal-size chip uses an opaque chrome surface with readable
  text and outline in light, dark and custom themes, including translucent
  windows. Its accent follows the window's resolved accent.

- Broadcast keystrokes update each recipient pane's accessibility state only
  after that pane accepts the input, including keys delayed behind a media paste.
- Command-status marks follow scrollback and scroll-region changes instead of
  pointing at unrelated output. Media-paste receipts keep their click targets
  when a notice moves them, instead of returning the pane to live output.
- Settings switch labels fit beside their controls in narrow rows, and tooltip
  bounds update when the configured font changes.
- Profile discovery runs off the input thread for the new-tab menu, command
  palette and native macOS menu bar. A status message distinguishes discovery
  in progress from an empty list; open menus and palettes keep their choices
  stable until reopened. Profile launches also run off the input thread, and
  switching to a missing or unreadable cached profile keeps the current profile.
- Wayland tab tear-off accounts for the painted horizontal tab offset. Closing
  panes also releases their cached accessibility output state.
- Text and emoji variation selectors keep the surrounding grapheme's cell width
  correct across streamed input. Saving and restoring private keyboard modes
  keeps Backarrow negotiation as well as its value.
- macOS comparison checks clean up their owned windows after setup failures,
  and Linux UI checks compare captures with reviewed reference images.

- Screen readers read terminal text word by word. Orca's word echo repeated
  the whole row, prompt included, after every typed word, because Kettle's
  accessible text marked no word boundaries; terminal rows and text fields now
  do.
- Combining marks that their font does not position sit on their letter. In
  `Z̤̈`, which macOS draws in San Francisco because the bundled JetBrains Mono
  lacks the diaeresis below, the upper diaeresis no longer overlaps the
  capital and neither mark hangs off its right edge. Such marks stack above
  or below the letter by combining class, as HarfBuzz places marks for fonts
  without anchors; a stack too tall for the line stops a quarter line past
  its row, and a block cursor on the letter inverts the marks where they now
  sit. Marks the font places itself draw exactly as before.

- Screen readers echo typed words in the terminal again. A typed space used to
  reach them only with the next character, so Orca read fragments such as
  " e" aloud instead of the word. The cursor's row now keeps the blanks
  before the cursor, so each typed character is its own text insertion.

- A config notice no longer takes Enter and Escape from the terminal under
  it: a command typed while the notice is up runs, and Escape reaches the
  program in the pane. The notice answers those keys once a screen reader has
  moved focus to it; its buttons, the mouse and Edit Config work as before.

- On GNOME Wayland a window keeps repainting after it enters or leaves
  fullscreen. Mesa's vsync path could hold a frame with no word from the
  compositor, so the window (and its size chip) froze until something else
  redrew the screen. Wayland windows now present in mailbox mode, which the
  compositor still shows without tearing, once per refresh.

- A failed process's exit banner sits along the bottom of its pane instead of
  covering the first lines, where a short session's output and its error are.

- Emoji draw in colour: those written with U+FE0F, such as ❤️, ☺️ and keycaps,
  and on Linux default-emoji characters such as 😀 and ⌚, which a monochrome
  symbol font could claim first.

- Copy and paste of text work in Wayland sessions without XWayland, including
  GNOME, OSC 52 copies included.

- With grapheme clustering on, Indic spacing marks and conjuncts and Thai/Lao
  spacing vowels now reserve two cells, VS15 text variants of default emoji
  narrow to one, and standalone skin-tone modifiers occupy their own two
  cells. Cursor movement, wrapping and insertion follow the corrected widths.

- Programming ligatures and URLs draw every character again in grapheme
  mode: `//`, `->`, `!=`, `===` and the `::` in C++'s `std::cout` no longer
  lose their left half.
- With grapheme clustering (mode 2027) on, a block cursor over a single
  character whose glyph is wider than its cell, such as a Nerd Font icon, no
  longer cuts the icon off at the cell's edge.
- A new window whose shell clears the screen at startup no longer gains a
  blank line above the prompt when the window grows.
- Arch and Homebrew packages ship the renderer license texts from the
  release archive under `share/doc/kettle`, and the manual page describes
  the macOS self-update path and its Homebrew refusal.
- The test-support source scanner no longer lets a test-only enum variant
  hide the production variant after it, and scratch directories are removed
  only when their lifetime lock is free.
- Terminal images: encoded images are limited to PNG, JPEG and GIF before a
  decoder is built, Extended XMP segments and WebP payloads are bounded,
  replacing a PNG retires the old image state, and running out of graphics
  memory no longer drops ordinary control strings or reports the image as
  corrupt.
- Terminal state: a clipped URL query no longer turns into a local file link,
  widening keeps the right prompt row, clearing navigation marks keeps known
  shell state, `VDISCARD` is ordinary input on Linux, output backpressure no
  longer counts toward the end-of-file deadline, and recording retention
  scans are serialized across processes.
- Rendering: image culling uses the rendered extent, failed animation frames
  and decodes retry, atlas failures are reported once per frame, buffer
  growth checks the device limit, and titlebars, completion counts, compact
  scrubbers and settings categories keep stable, correctly measured widths.
- CLI and control: headless clipboard queries get their empty reply, a full
  semantic queue fails the run instead of losing replies, slow readers are no
  longer called stalled, stdin read failures exit non-zero, and the control
  endpoint checks directory ancestors, process ownership and registry bounds.
- Config, remote and update: `force-no-bell` no longer hides saved bell
  changes, keybind edits are batched, SSH reconnect is suppressed when
  `IdentitiesOnly` cannot be kept, and a macOS update verifies the bundle
  through the held staging directory and refuses to delete an unexpected
  displaced bundle.
- Media: memory-probe failures survive cleanup, playback cannot starve
  worker commands, delayed video tracks keep their start time, still-image
  rotation comes from the right stream, and structural limits apply before
  native measurement.
- Tabs and windows: vertical tabs stay clear of the status bar and search
  bar, a hidden vertical tab bar no longer takes terminal width, the docking
  marker follows the last visible tab, generated tab groups no longer collide
  across windows, and closing a scaled-zoom tab restores the window font.
- Input: Kitty keyboard mode gets release events for `send_keys`, keypad 5
  with Num Lock off and Windows AltGr; pending releases are dropped when
  reporting resets; and the mouse wheel runs focus cleanup when it switches
  tabs.
- Links and openers: a clicked link is checked against the pane it came from
  before opening, custom URL handlers are bounded while their children run,
  and the file manager's executable identity is verified.
- A detected link keeps a closing bracket that closes one opened in it, even after a stray closing bracket earlier in the link.
- A detected path ending in two or more dots, such as `/tmp/a..` or `/tmp/...`, no longer links a shorter path such as `/tmp/a`, `/tmp/` or the parent folder `/tmp/..`: quick select copies it, and a closing quote right after the dots, as in `"/tmp/a.."`, links that exact name. A `file://` link ending in two or more dots is no link either.
- Local file links whose names hold two dots in a row, such as `a..b.pdf` or a folder named `...`, open; only a `..` that names the parent folder is refused.
- A path on screen whose name holds a literal `%2e`, such as `/tmp/100%2e.pdf`, is a link. Quick select copies, rather than opens, a quoted path whose `%2e%2e` would name the parent folder if decoded again, as a clicked link refuses it.
- A link holding an invisible character, such as a zero-width space or a control that reverses text, is refused, also when it is percent-encoded in a file link or in a web link's host, path or query, and quick select copies such a path rather than opening it.
- Text that trails off after a bare scheme, such as `see https://...` or `see www...`, is no longer offered as a link or a quick-select URL, and a web link with no host is refused.
- URLs printed with an uppercase scheme, such as `HTTPS://`, `FILE://` or `WWW.`, are detected as links and quick-select URLs.
- A file name holding `www.`, such as `docs/www.example.com.txt`, links the file rather than a web address.
- The end of a quoted path that Kettle cannot read whole, such as `/tmp/report.pdf` in `"docs/a*b=/tmp/report.pdf"` or in `prefix'docs/a*b=/tmp/report.pdf'` and `pre"fix"=/tmp/report.pdf`, where a shell quote sits inside a word, is no longer offered as a file of its own. Paths are read against a line's quotes as a shell reads them, so a path after a closed string still links, as `src/main.rs` does in `echo "hello " src/main.rs`, while on a line a stray quote may have shifted, such as `x 'tis A='/tmp/example/a b/notes/my dir.txt'`, only a path from a root at the start of a word links.
- A relative path after a space inside quotes, such as `b/notes.txt` in `"a b/notes.txt"`, is no longer a link, since it may be the end of a quoted name: quick select copies it. A path from a root, as in `"see /tmp/report.pdf"`, still links.
- A path inside text shaped like a link Kettle does not open, such as `/tmp/a.pdf` in `vscode://open?file=/tmp/a.pdf`, is no longer a link of its own.
- On Windows, a file link whose name ends in a dot or a space is refused rather than opening the file Windows reads it as, such as `report.pdf` for `report.pdf..`.
- A path ending in a dotfile, such as `docs/.env` or a quoted `"docs/my dir/.env"`, is a link, and quick select no longer offers only the part after the space.
- A quoted path with a space whose extension is long or hyphenated, such as `"docs/annual report.swiftinterface"` or `"docs/my app.code-workspace"`, is a link.
- A file link naming a program in a Windows alternate data stream, such as `notes.txt:payload.exe::$DATA`, is refused like the program itself.
- Sessions: session files are checked for trust before restoring commands,
  sessions that restore would reject are not autosaved, and repeated restore
  failures no longer turn off saving.
- Lua: finalizers stay under the instruction watchdog and sandboxed `io.read`
  can no longer block the UI.
- Shells: fish paths keep their backslashes, the real default shell is
  detected on Windows instead of assuming PowerShell, and WSL working
  directories apply to ordinary new tabs.
- Settings: failed edits are no longer reported as applied, and closing a
  window restores an uncommitted theme preview. The reconnect refusal notice
  is translated.
- Terminal grid: widening keeps the history origin, height resizes no
  longer scan all scrollback, VS16 widening is limited to emoji-capable
  sequences, and erasing one half of a wide glyph marks its counterpart drawn.
- Shell integration: command-end and prompt-start markers are emitted before
  the prompt renders, PowerShell on Unix reports a hostname with its working
  directory, and the symbolic Shift-Tab binding needs Fish 4 or newer.
- Build and tooling: `just install` no longer installs stale binaries,
  `just screenshot` keeps output paths with spaces intact, the pre-commit
  doc exemption no longer skips files that builds or tests embed, and
  release verification accepts reruns of an already-public release.
- Docs: corrected drift in the supported DECRQSS list, the newline-mode
  Enter table, OSC 52 ordering, the GPU diagnostics cache override, and
  parser versions.
- Linux self-update refuses to overwrite a file the install never recorded,
  instead of backing it up and deleting it after the update, and counts
  generated files toward the recovery limit so a completed update can always
  be rolled back.
- Agent launch treats a primary group shared with another account as not
  private, Windows control directories are checked and created with a
  private ACL, Windows lock files are retired while still locked, and the
  Linux media worker can change only its own scheduling priority.
- Paste, PRIMARY paste and OSC 52 clipboard reads are bounded in size and
  time before their contents are collected, so a misbehaving clipboard owner
  can no longer block the UI or grow memory without limit.
- Opening Settings no longer waits for GPU detection, media tips are claimed
  off the UI thread, a trigger never reruns for a match it already handled,
  sessions save at most the 16 windows restore accepts, and screen readers
  get the same character boundaries as the caret.
- Kitty relative-placement chains deeper than eight are refused when
  defined, command output captures are reported unavailable after a column
  reflow instead of copying the wrong rows, offscreen screenshots no longer
  leave a truncated file when they fail, GPU setup keeps trying other
  backends when one device fails to open, and macOS audio decoding moved off
  the sound-control thread.
- A toast you hover, or focus with a screen reader, while it fades now shows
  at full strength, and afterwards stays at least three seconds more.
- On Linux, `reduce-motion = auto` now allows motion when the desktop has no
  reduced-motion setting, and follows GNOME's animations setting otherwise,
  also in a GNOME session without a Settings portal.
- With `reduce-motion = off`, the quick terminal slides in even when the
  system's Reduce Motion is on or cannot be read.
- On macOS the quick terminal slides in at the default top position too,
  instead of appearing at once below the menu bar.
- Hovering the only tab in a tab strip no longer moves its title as the close
  button appears.
- The resize chip no longer redraws an unchanged window about 30 times a
  second while it shows.
- Reduced motion now holds the starfield and animated background images still
  on their current frame; an image loaded meanwhile starts from its first
  frame when motion returns.

- Moving the pointer over a row in the command palette or the theme, layout
  or SSH picker now selects it, as the arrow keys do; a pointer that stays
  still never takes the selection from the keys, and the theme picker
  previews a hovered theme only once the pointer rests on it.
- The mouse wheel over the command palette and the theme, layout and SSH
  pickers scrolls the list without moving the selection; only a selection
  that scrolls out of view moves, to the nearest row still shown.
- Vi mode shows a small "Vi mode" chip in a corner of the pane, placed only
  over blank cells, so it never covers text.
- Quick-select hints with nothing on screen to label says "No hints here"
  for a moment instead of doing nothing.

- Context-menu submenus open once the pointer rests on their row for 200 ms
  (a click or Right opens one at once), and an open submenu stays while the
  pointer moves toward it across other rows, so a diagonal move no longer
  lands on a different submenu. It closes 300 ms after the pointer leaves
  the menu.
- Hovering a menu row that cannot run, such as Copy with nothing selected or
  the Shift hint's line, keeps the previous row lit instead of lighting
  nothing, so Enter still runs the row you see.
- Moving the pointer off a context menu, or out of the window, clears its
  highlight unless a submenu is open, as macOS and GTK menus do; the next
  Down or Up starts again from the top or the bottom.
- A context menu that does not fit below the pointer, or below the text
  cursor's line when opened from the keyboard, opens above it instead of
  sliding up over it, so the menu no longer covers the prompt it was opened
  for.

- In a narrow window, tabs whose titles share a start and an end no longer
  all read alike (`Tab …t-1`): a title with fewer than 16 columns to show
  keeps its start and ends with an ellipsis.
- Tooltips no longer pop up the moment the pointer crosses a button. The
  first one shows after the pointer rests for half a second, the next one at
  once while you move along the row, and a click hides it until the pointer
  leaves the button.
- The tab strip's overflow arrows light up and show the pointing hand under
  the pointer, and their tooltips say what a press does.
- A tab whose title is too long to show whole now shows the full title in a
  tooltip when the pointer rests on it. A tooltip too long for the window
  ends with an ellipsis rather than covering the tab or running off the
  window.
- The media viewer's and preview lane's header buttons light up under the
  pointer and take a press anywhere in a 24 by 24 point target, up from 25
  by 17.5 pixels. The header row grows only where the viewer has room; a
  viewer or lane that fitted before still fits. A collapsed lane's strip is
  tall enough for those targets where the terminal keeps its 5 rows, and a
  short lane's buttons no longer overlap the edge that resizes it.
- Those buttons have tooltips naming what they do and the key that does the
  same.
- A toast's Show and × buttons and its body, which a click answers as Show
  does, and the bad-config notice's Open Config and Dismiss, light up under
  the pointer.
- A tab dragged onto a tab-strip overflow arrow and held there scrolls the
  strip, so it can be moved past the tabs shown.

- macOS: `kettle --version`, `--help` and `kettle ctl` no longer warn about
  update leftovers. The app and `kettle update` remove bundles that earlier
  official updates provably displaced, and name any other leftover once,
  saying it is safe to delete (#951).
- Linux: an update that would have to write into a directory its group or
  other users can write, such as a `~/.local/share/doc/kettle` left `0775` by
  umask `002`, now stops before downloading anything and names the directories
  and the `chmod go-w` that fixes them, instead of failing part-way (#847).
- Linux: a self-update rollback that cannot restore one file still restores
  all the others, and `install.sh` can install over a rollback an older
  release left unfinished instead of refusing its installer files. A rollback
  waiting on a directory permission fix no longer makes every kettle command
  fail; the app and `kettle update` name the directory and its `chmod` (#846).

## Older releases

- [5.x](docs/changelog/CHANGELOG-5.x.md)
- [4.x](docs/changelog/CHANGELOG-4.x.md)
- [3.x](docs/changelog/CHANGELOG-3.x.md)
- [2.x](docs/changelog/CHANGELOG-2.x.md)
- [1.x](docs/changelog/CHANGELOG-1.x.md)
- [0.x](docs/changelog/CHANGELOG-0.x.md)
