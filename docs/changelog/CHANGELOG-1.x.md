This archive is condensed to user-visible changes; for the full original notes, run `git show 2c484f7c28860a870e29964d0bd50adf6bf71ecd:docs/changelog/CHANGELOG-1.x.md`.

## [1.47.0] — 2026-05-29

### Added

- Crash logs: a panic now writes its message and backtrace to stderr and to a
  file under `%LOCALAPPDATA%\kettle\crash\` on Windows, or
  `$XDG_STATE_HOME/kettle/crash/` (`~/.local/state/kettle/crash/`) on Unix.
  A Start-menu launch no longer hides a panic.

### Changed

- With no `shell` configured, Windows now opens PowerShell 7+ (`pwsh.exe`),
  falling back to Windows PowerShell 5.1 (`powershell.exe`), then `%ComSpec%`
  or `cmd.exe`. A Microsoft Store `pwsh` is found too. Set `shell = cmd.exe`
  to keep the old default.

### Fixed

- Closing a split pane (`Ctrl+Shift+W`) no longer freezes the window on
  Windows 11. Pane teardown no longer waits on the shell's reader thread.

### Docs

- The README's Windows install now leads with `install.ps1` (its
  `-WithShellIntegration` and `-Uninstall` flags, and
  `-ExecutionPolicy Bypass`), and adds a platform matrix and a First launch
  walkthrough.

## [1.46.3] — 2026-05-23

### Fixed

- Windows: CLI output (`kettle --version`, `kettle --shell-integration
  powershell >> $PROFILE`) reaches pipes and redirects again. Kettle now hides
  its console window only when launched from Explorer or the Start menu, which
  can show a brief console flash.

### Docs

- `CONTRIBUTING.md` explains that Windows 11 Smart App Control blocks unsigned
  build scripts (`os error 4551`), how to turn it off, and the winget
  alternative (`winget install Casey.Just`).

## [1.46.2] — 2026-05-23

### Added

- `install.ps1 -WithShellIntegration` adds the PowerShell shell integration to
  `$PROFILE` inside marked `# >>> kettle shell-integration (managed by
  install.ps1)` / `# <<< …` lines. Re-running skips it, and
  `install.ps1 -Uninstall` removes the block.

### Docs

- `docs/SHELL-INTEGRATION.md` shows the working PowerShell setup:
  `Add-Content $PROFILE (Get-Content kettle.ps1 -Raw)` against
  `%LOCALAPPDATA%\Programs\kettle\shell-integration\kettle.ps1`.

## [1.46.1] — 2026-05-23

### Added

- Windows installer `scripts/install.ps1`, bundled in the Windows zip. It
  installs per user, without UAC, into `%LOCALAPPDATA%\Programs\kettle\`,
  adds a Start menu shortcut so Windows Search finds Kettle, adds the folder to
  `PATH` (`-NoPath` skips it), and registers an Add/Remove Programs entry.
  `-Uninstall` reverses it; `-Prefix <dir>` installs portably. `just install`
  works on Windows too.

### Fixed

- Windows: launching from the Start menu no longer opens a second, empty
  console window.
- Closing a split (`Ctrl+Shift+W`) redraws at once and updates pane focus,
  which mitigates a reported crash on Windows 11 with DX12.

### Known issues

- Windows: CLI output no longer reaches PowerShell pipes or redirects (fixed in
  1.46.3). `& kettle.exe --version` may print nothing; use
  `Start-Process kettle -ArgumentList '--version' -Wait -NoNewWindow
  -RedirectStandardOutput out.txt` or cmd (see `docs/INSTALL.md`).

## [1.46.0] — 2026-05-23

### Added

- PowerShell shell integration: `kettle --shell-integration powershell` (also
  `pwsh` or `ps1`) prints `shell-integration/kettle.ps1`, which adds OSC 133
  prompt marks through the `prompt` function and PSReadLine. It keeps
  starship, oh-my-posh and posh-git prompts, and loading it twice is harmless.
- Right-click **Preferences ▸** submenu: scrollbar (always, auto, hidden),
  cursor blink, copy on select, hide mouse while typing, bell (off, visual,
  attention, both), font size up and down, and **Advanced…** to open the
  config in `$EDITOR`. Changes apply at once and are written back to the
  config file, keeping comments, blank lines and order; the first write saves
  `<config>.bak`.
- Right-click **Theme ▸** (every bundled theme) and **Profile ▸** (from
  `<config-dir>/profiles/*.config`) submenus. Esc steps back out.
- Right-click menu navigation: type a row's letter to pick it, or type a
  prefix (750 ms window) to jump to it; hovering highlights a row; long menus
  scroll with the wheel or arrows and show ▲/▼ markers.
- Right-click menu hides rows that can't run (Copy without a selection, for
  example), like Terminator. **Ungroup This Tab** appears only when the pane
  has a group.
- Remote session detection: running `ssh`, `docker exec`, `podman exec`,
  `kubectl exec` or `lxc-attach` in a pane changes its title (for example
  `ssh user@host` or `docker: foo`) within about 200 ms. The right-click menu
  then offers **Reconnect ssh user@host** or **Re-attach docker container**
  (or podman, kubectl, lxc), which types the command into the pane.
- Named broadcast groups: `create_group`, `group_tab`, `group_win`,
  `ungroup_tab` and `ungroup_win` (hyphen forms too) tag the pane, tab or
  window with a group name, shown as `[name]` in the pane titlebar.
  `toggle_broadcast_group` sends typing to every pane in the focused pane's
  group, across tabs; `toggle_broadcast_window` sends it to every pane in the
  window. The right-click menu adds **Set Group…**, **Group This Tab…** and
  **Ungroup This Tab**.
- Terminator broadcast names: `group_all_toggle` (per tab),
  `group_tab_toggle` (group) and `group_win_toggle` (window).
- `take_screenshot` (also `terminalshot`, `screenshot`) saves the focused pane
  as `<cache>/kettle/shots/kettle-<secs>-<pid>.png` and shows a desktop
  notification with the path. `--screenshot=PATH` still captures the window.
- `ask-before-closing` now works: with `multiple_terminals` (the default) or
  `always`, closing a window, tab or pane asks first in a bar at the bottom.
  Cancel has focus; Tab or ←/→ move, Enter confirms, Esc cancels.
  `ClosePane` asks only with `always`.
- Vertical tabs: `tab-bar-position = left` or `right` draws the tabs in a side
  strip, `tab-bar-width` sets its width (default 180, 40–600), and Terminator's
  `tab-position` / `tab_position` is accepted.
- `light-theme` and `dark-theme`, and the `toggle_light_dark` action (also
  `toggle_theme_variant`) to swap between them.
- `theme-schedule = 18:00 dark, 06:00 light` switches theme at those UTC
  times. `theme-schedule = sunrise/sunset` (also `sunrise-sunset`, `solar` or
  `auto`) with
  `theme-schedule-lat` (-90 to 90) and `theme-schedule-long` (-180 to 180,
  also `theme-schedule-lon` or `theme-schedule-longitude`) switches at local
  sunrise and sunset. Both coordinates are required. Kettle makes no network or
  location requests for this. The theme changes only at a boundary, not at
  startup.
- `theme-mode` (`explicit`, `light`, `dark`, `auto`, `system`,
  `follow-system`) is accepted.
- `palette = NAME` picks a bundled theme, as `theme = NAME` does; underscores
  match spaces (`solarized_dark`). `palette = N=#hex` still sets one slot.
- Lua events `pane_focus` (previous pane or `nil`, current pane),
  `title_changed` (pane, title) and `url_clicked` (URL).
- Layout picker (`layout_picker`, also `layout_launcher` or
  `open_layout_picker`): lists `<config-dir>/layouts/*.json`, filters as you
  type, and Enter opens a new Kettle with `--layout NAME`. With none saved,
  it suggests `kettle --save-layout NAME`.
- Actions: `send_newline` types a literal newline; `scaled_zoom` (also
  `toggle_scaled_zoom`) zooms the pane and enlarges the font 1.5×;
  `edit_config` (also `open_config`, `preferences`,
  `preferences_keybindings`) opens the config file in your editor; `help`
  (also `show_help`, `open_help`) opens the README; `insert_pane_name` (also
  `insert_name`, `insert_term_name`) types the pane title; `open_cwd` (also
  `open_cwd_in_file_manager`) opens the pane's folder in the file manager.
  Every action name added in this release also has a hyphenated form.
- `toggle_session_log` (also `start_logger`, `stop_logger`) records a pane's
  output to `<cache>/kettle/logs/kettle-<secs>-<pid>.log`.
  `log-strip-ansi = true` writes plain text instead of raw escape sequences.
- `command-notify-threshold-ms` (default 5 s, `0` turns it off): when Kettle
  is unfocused and a command runs longer than this, a desktop notification
  shows the pane, duration and exit code. Needs shell integration.
- `menu-item = LABEL = CMD` (repeatable) adds a right-click row that types
  `CMD` and Enter into the pane.
- `trigger = REGEX :: cmd arg1 arg2` runs a command when output matches. The
  command is split on spaces and never passed to a shell. A pattern with a
  literal `::` must be written `:[:]`.
- `search-case-sensitive` (`smart` by default, `always`, `never`) and
  Terminator's `case-sensitive = true|false`.
- Ctrl+mouse wheel changes the font size, even when a program has mouse
  reporting on. `disable-mousewheel-zoom = true` turns it off.
- `homogeneous-tabbar = false` sizes each tab to its title, falling back to
  equal widths when they don't fit.
- `smart-copy = false`: copying with no selection empties the clipboard.
- `cell-width` and `cell-height` (0.5–3.0) now scale the cell size.
- `force-no-bell = true` now silences the bell whatever `bell` says.
- `hide_from_taskbar` works on Windows.
- Terminator config spellings, with underscores or hyphens: `custom_command`,
  `use_custom_command`
  (`false` falls back to `$SHELL`), `copy_on_selection`, `mouse_autohide`,
  `word_chars`, `background-color`, `foreground-color`, `cursor-shape`
  (`ibeam` and `i-beam` mean bar), `cursor-blink` (for `cursor-style-blink`),
  `full-screen`,
  `visible_bell` and `urgent_bell` (combined into `bell`; an explicit `bell`
  wins). `enabled_plugins` and `audible_bell` are accepted and ignored.
- Terminator keybinding names: `new_terminator` (new window), `cycle_next`
  and `cycle_prev` (tabs).
- `scripts/bench.ps1` measures startup time and peak memory on Windows.
- `just` recipes run on Windows; Unix-only recipes say to use the prebuilt
  zip.
- `docs/examples/init.lua` shows the whole Lua API and its sandbox limits.

### Changed

- `install-online.sh` checks for a SHA-256 tool before downloading and says
  how to install one.
- Profile cycling sorts `<config-dir>/profiles/*.config` case-insensitively.
- macOS: `sticky = true` has no effect and logs a note.

### Fixed

- The focused pane's titlebar follows the theme's accent colour instead of a
  fixed red (`#c80003`). `title_transmit_bg_color` still overrides it.

### Docs

- `docs/INSTALL.md` adds a First run section with each OS's config path
  (`~/.config/kettle/config`, `~/Library/Application Support/kettle/config`,
  `%APPDATA%\kettle\config`), and the example config starts with a quick-find
  index.
- `docs/CONFIG.md` documents `handle-size`, `geometry-hinting` and `focus` as
  working, editing the config from the Preferences submenu, and the
  `cursor-blink` alias.

## [1.45.1] — 2026-05-22

### Fixed

- When a split's shell exits, focus moves to the neighbouring pane instead of
  the tab's first pane.
- Data loss: when one pane of a two-pane tab exited, the whole tab closed,
  taking the surviving pane with it. The tab now stays.

## [1.45.0] — 2026-05-22

### Fixed

- Closing a pane moves focus to its nearest neighbour, as tmux, WezTerm and
  kitty do, instead of the tab's first pane.
- `paste-primary` now goes through the same path as `paste`: the 4 MiB paste
  limit, bracketed paste (so vim no longer runs pasted text as commands) and
  broadcast.

### Security

- Inline images (kitty graphics, iTerm2 OSC 1337) are limited to
  8192×8192 pixels and 256 MiB decoded; oversized dimensions are refused
  instead of overflowing.
- Kitty graphics limits: 384 MiB per chunked transmission, 32 transmissions in
  flight, 64 stored images, 256 frames per image, and 64 entries for
  animations, virtual and relative placements.
- `background-image` uses the same 8192×8192 / 256 MiB decode limit.
- Kettle refuses to read a session file over 16 MiB (renaming it to
  `.json.toobig.<unix-seconds>`), a config over 1 MiB (falling back to
  defaults) and an `init.lua` over 4 MiB.
- Lua scripts are limited to 1 MiB per `kettle.send_text`, 8 KiB per
  `kettle.notify` field and 1024 queued commands. The Lua `debug` library
  stays unavailable in both sandbox modes.

### Changed

- `install-online.sh` tells you when no SHA-256 tool is installed, instead of
  reporting a failed verification.
- `release.sh` works in forks without `flake.nix`.

### Docs

- `docs/CONFIG.md` lists the keys that parse but do nothing yet.
- `SECURITY.md` lists every resource limit.

## [1.44.0] — 2026-05-22

### Fixed

- Releases build Linux artifacts again. v1.43.0 shipped only macOS and Windows
  artifacts, so the online installer could not use it; v1.44.0 replaces it as
  the latest release. The Arch `PKGBUILD` and Homebrew formula now trail the
  tag by one release.

## [1.43.0] — 2026-05-22

### Fixed

- Packaging: `flake.nix`, the Arch `PKGBUILD` and the Homebrew formula had
  stayed at 1.3.5; they now carry 1.42.0, and `release.sh` keeps `flake.nix`
  in step with each release.

### Known issues

- The release job failed before uploading Linux artifacts, so 1.43.0 has only
  macOS and Windows downloads. Use 1.44.0.

## [1.42.0] — 2026-05-22

### Fixed

- After `scripts/install.sh`, GNOME Activities and Super-key search show the
  Kettle icon again. Install and `--uninstall` refresh the icon cache only
  when the icon folder has an `index.theme`, and remove the broken cache an
  earlier install left.

### Changed

- `install.sh` refreshes `${PREFIX}/share/kettle/install.sh` on every install,
  so `--uninstall` matches the installed version, and `--uninstall` removes it.
- `--check-config` adds `(force-no-bell overrides)` to the `bell:` line when
  `force-no-bell` is set, and describes triggers as `(window-urgency action)`.

## [1.41.0] — 2026-05-22

- Contributor tooling only: the pre-commit hook shows its run time and runs
  shellcheck on staged scripts, and `release.sh` no longer runs the command in
  its error hint.

## [1.40.0] — 2026-05-22

- Contributor tooling only: an opt-in pre-commit hook
  (`git config core.hooksPath .githooks`) runs fmt, clippy and tests on
  commits that touch code. `--no-verify` skips it.

## [1.39.0] — 2026-05-22

- Contributor tooling only: `just gauntlet-strict` adds `cargo deny` and
  `cargo machete` to the gauntlet before a release.

## [1.38.0] — 2026-05-22

### Changed

- `--check-config` shows `status-bar: Top|Bottom` when the status bar is on.
- The example config (`kettle --print-default-config`) includes a commented
  `status-bar = off`.

### Docs

- `docs/CONFIG.md` documents `force-no-bell`.
- The example config and man page no longer mention internal development
  history.

## [1.37.0] — 2026-05-22

### Fixed

- `exit-action = restart` no longer opens two new tabs when a shell exits.

### Changed

- `--check-config` shows the opt-in settings you have set: `accent`,
  `bell: force-no-bell=true`, `triggers: N pattern(s)`, `lua: sandbox=Trusted`,
  `bg-image: PATH (mode, blur, darkness)` and `window-flags` (state,
  borderless, always-on-top).
- The example config includes commented `accent-color`, `force-no-bell` and
  `trigger` entries. A trigger is `trigger = REGEX`, with no second `=`.
- `install-online.sh`'s pinned-version example uses v1.36.0.

## [1.36.0] — 2026-05-22

### Fixed

- `kettle --version` no longer shows a stale commit when only another crate
  changed.

### Docs

- The man page lists more default keys: Alt+1..9 (go to tab), F11
  (fullscreen), Ctrl+0 (reset font size), Shift+Arrow (resize),
  Shift+PgUp/PgDn (page scroll) and Shift+Home/End (scroll to top or bottom).
- `SECURITY.md` covers Lua sandbox escapes and the tab tear-off handoff.

## [1.35.0] — 2026-05-22

### Docs

- The man page documents `--remote-send`, `--remote-file`, `--toggle`,
  `--profile`, `--layout`, `--accent`, `--lua-script` and `--annotate`, so
  `man kettle` matches `kettle --help`.
- README and `docs/INSTALL.md` pin v1.34.0 in their install examples.

## [1.34.0] — 2026-05-22

### Fixed

- `exit-action = restart` starts the new shell at the window's size instead of
  80×24.
- The Lua `tab_add` event fires for every new tab: from remote control, from
  `NewWindow` when it falls back to a tab, and from `exit-action = restart`.
- The Lua `tab_close` event fires when a tab closes from its ✕ button or moves
  to a new window.

## [1.33.0] — 2026-05-22

### Added

- `exit-action = restart` works: when a shell exits, Kettle starts a new one
  with the same command and folder in a new tab.
- The remote-control `new-tab` command opens a tab (it was accepted but did
  nothing).

### Docs

- `docs/INSTALL.md` pins v1.32.0 in its examples.

## [1.32.0] — 2026-05-22

### Docs

- The man page documents `--tab-handoff PATH` and `--tab-handoff-fd FD`.
- `docs/CONFIG.md` adds a table of the Terminator-compatible keys, and the
  example config gains a matching section.

## [1.31.0] — 2026-05-22

### Changed

- On Unix, **Move Tab to New Window** hands the tab to the new window over an
  inherited socket (`--tab-handoff-fd FD`) instead of a temporary file. The
  split layout and folders carry over; the shells restart.

## [1.30.0] — 2026-05-22

### Added

- `edit_pane_group` (also `edit_group`) opens an **Edit pane group:** box. The
  pane titlebar shows the group as `[name]` before the title; an empty name
  clears it.

## [1.29.0] — 2026-05-22

### Added

- **Move Tab to New Window** (`MoveTabToNewWindow`) opens the tab in a new
  Kettle window, keeping its splits and folders with fresh shells, on every
  platform. It writes the tab to a temporary file read with
  `--tab-handoff PATH`.

## [1.28.0] — 2026-05-22

- Internal groundwork for dragging tabs between windows; no user-visible
  change.

## [1.27.0] — 2026-05-22

- Internal groundwork for dragging tabs between windows; no user-visible
  change.

## [1.26.0] — 2026-05-22

- Internal groundwork for dragging tabs between windows; no user-visible
  change.

## [1.25.0] — 2026-05-22

### Added

- `background-blur` blurs `background-image` once, when the image loads.

### Changed

- Editing a pane title opens the edit box at that pane's titlebar instead of
  the bottom of the window.

## [1.24.0] — 2026-05-22

- No user-visible changes.

## [1.23.0] — 2026-05-22

- No user-visible changes.

## [1.22.0] — 2026-05-22

### Added

- `background-image-align-horiz` and `background-image-align-vert` position
  the image in the `center` and `scale` modes.

## [1.21.0] — 2026-05-22

### Added

- Clicking the focused pane's titlebar edits its title; clicking another
  pane's titlebar focuses it first.
- `background-image-mode`: `stretch_and_fill` (default), `tile`, `center` or
  `scale`.

## [1.20.0] — 2026-05-22

### Added

- `background-image` draws behind the terminal when `background-type = image`,
  showing through padding and transparent cells.
- Pane titlebars use `title-receive-bg-color` and `title-receive-fg-color`
  for panes receiving broadcast input.

## [1.19.0] — 2026-05-22

### Added

- **Move Tab to New Window** (`MoveTabToNewWindow`) opens a new Kettle window
  in the focused pane's folder and closes the tab. It is the keyboard
  alternative to dragging a tab out, which Wayland cannot do.
- `title-at-bottom` puts pane titlebars at the bottom of the pane.
- Pane titlebars show `title  WxH  🔔`. `title-hide-sizetext` hides the size
  and `icon_bell` hides the bell.

### Fixed

- Pane content now starts below the pane titlebar instead of under it.

## [1.18.0] — 2026-05-22

### Added

- Pane titlebars show the pane title, coloured for focused or unfocused
  panes; an empty title shows `kettle`.

## [1.17.0] — 2026-05-22

### Added

- Lua `output` event: plugins can watch each pane's output. It costs nothing
  when no script listens.
- `show-titlebar = true` draws a titlebar strip on each pane when a tab has
  more than one pane, coloured by the `title_*_bg_color` keys.
- `background-darkness` dims the background when `background-type` is
  `transparent` or `image`.
- `background-image` loads PNG, JPEG, WebP, BMP and GIF files, expands `~`,
  and is skipped if missing.

## [1.16.0] — 2026-05-22

### Added

- `kettle.add_menu_item(label, callback)` adds Lua entries to the right-click
  menu.
- `lua-sandbox = safe|trusted`. `safe`, the default, removes `os.execute`,
  `os.exit`, `os.remove`, `io.open`, `io.popen`, `loadfile`, `dofile` and
  `package.loadlib` from Lua. `trusted` keeps them.

## [1.15.0] — 2026-05-22

### Added

- `kettle.set_theme(name)` switches theme from Lua (case-insensitive; unknown
  names are ignored with a warning).
- `kettle.add_url_handler(name, pattern, callback)` routes clicked URLs that
  match a Lua pattern to your callback, before `custom-url-handler` and the
  system opener. The first match wins.

## [1.14.0] — 2026-05-22

### Added

- `~/.config/kettle/init.lua` loads at startup without `--lua-script`.
- `kettle.notify(title, body?)` shows a desktop notification.
- The edit-title box is visible: a yellow bar at the bottom shows the prompt,
  your text and the cursor.

## [1.13.0] — 2026-05-22

### Added

- Lua events fire: `startup` (once the first pane is ready), `bell` (per
  belled pane), `tab_add` and `tab_close` (with the tab index).
- `EditWindowTitle`, `EditTabTitle` and `EditPaneTitle` open an edit box filled
  with the current title. Enter applies, Esc cancels.

## [1.12.0] — 2026-05-22

### Added

- `invert-search` reverses the search direction.
- `geometry-hinting` resizes the window in whole cells.
- `focus = sloppy`: focus follows the mouse.
- Lua `kettle.on(event, callback)` registers event handlers. Several handlers
  can share an event, and an error in one doesn't stop the others.

## [1.11.0] — 2026-05-22

### Added

These Terminator-compatible keys now take effect:

- `force-no-bell` silences the bell, its dot and its flash.
- `close-button-on-tab = false` hides the tab ✕.
- `new-tab-after-current-tab` opens new tabs next to the active one instead of
  at the end.
- `link-single-click` opens links with a single click.
- `disable-mouse-paste` turns off middle-click paste.
- `putty-paste-style` makes right-click paste instead of opening the menu.
- `use-custom-url-handler` and `custom-url-handler` open clicked URLs (and
  hint-mode URLs) with your program, still checking that the URL is safe, and
  fall back to the system opener.
- `backspace-binding` and `delete-binding` (`ascii-del`, `control-h`,
  `escape-sequence`, `automatic`) change what unmodified Backspace and Delete
  send.
- `handle-size` sets the split divider width in pixels (default 1).
- `allow-bold = false` draws bold text as regular; `bold-is-bright` draws bold
  in the bright colours.
- `inactive-bg-color-offset` dims unfocused panes' background, together with
  `unfocused-split-opacity`.
- `broadcast-default` sets broadcast at startup.
- `exit-action = hold` keeps the pane open after its shell exits. `restart` is
  accepted but not yet working (it arrives in 1.33.0); `close` is the default.
- `EditWindowTitle`, `EditTabTitle` and `EditPaneTitle` set a placeholder title
  (the edit box arrives in 1.13.0).

## [1.10.0] — 2026-05-22

### Added

- `term` and `colorterm` set `TERM` and `COLORTERM` for the shell;
  `login-shell` starts it as a login shell (`-l`).
- `window-state` (maximized, fullscreen or hidden) applies at startup.
  `hide-on-lose-focus` hides the window when it loses focus, Quake-style;
  `--toggle` brings it back.
- Actions that now work: `ZoomInAll`, `ZoomOutAll`, `ZoomNormalAll` (font size
  in every pane); `InsertPaneNumber` and `InsertPanePadded` (type the pane's
  index); `ScrollPageUpHalf` and `ScrollPageDownHalf`; `PastePrimary`;
  `ToggleWindowVisibility`.
- `ToggleScrollbar` cycles the scrollbar: never, always, auto.
- `RotateCw` and `RotateCcw` rotate the focused split.
- `NextProfile` and `PrevProfile` cycle through
  `<config-dir>/profiles/*.config`.

## [1.9.0] — 2026-05-22

### Added

- About 70 Terminator config keys are accepted, in kebab-case or with
  underscores, so a copied Terminator config passes `--check-config`. Most
  have no effect yet; later releases wire them up. `borderless` and
  `always-on-top` work now.
  - Window: `borderless`, `always-on-top`, `hide-on-lose-focus`, `sticky`,
    `hide-from-taskbar`, `window-state`, `focus`, `handle-size`,
    `geometry-hinting`, `extra-styling`.
  - Tabs: `close-button-on-tab`, `new-tab-after-current-tab`,
    `title-at-bottom`, `scroll-tabbar`, `homogeneous-tabbar`;
    `tab-bar-position` accepts `hidden` (as `tab-bar = off`), and `left` or
    `right` (drawn at the top for now).
  - Rendering: `allow-bold`, `bold-is-bright`, `cursor-color-default`,
    `use-system-font`, `use-theme-colors`.
  - Mouse and paste: `link-single-click`, `disable-mousewheel-zoom`,
    `clear-select-on-copy`, `disable-mouse-paste`, `putty-paste-style`,
    `smart-copy`, `putty-paste-style-source-clipboard`.
  - Bell: `force-no-bell`, `icon-bell`.
  - Search and environment: `invert-search`, `term`, `colorterm`.
  - Shell: `login-shell`, `exit-action` (close, restart, hold),
    `ask-before-closing` (always, multiple_terminals, never).
  - Keys: `backspace-binding`, `delete-binding`.
  - Groups: `broadcast-default` (all, group, off), `split-to-group`,
    `autoclean-groups`.
  - URLs: `use-custom-url-handler`, `custom-url-handler`.
  - Unfocused panes: `inactive-color-offset`, `inactive-bg-color-offset`.
  - Pane titlebar: `show-titlebar`, `title-hide-sizetext`,
    `title-use-system-font`, `title-font`, and
    `title-{transmit,receive,inactive}-{fg,bg}-color`.
  - Background image: `background-type` (solid, image, transparent),
    `background-image`, `background-image-mode`,
    `background-image-align-horiz`, `background-image-align-vert`,
    `background-blur`, `background-darkness`.
  - Other: `cell-height`, `cell-width`, `http-proxy`,
    `always-split-with-profile`, `detachable-tabs`.
- 18 actions, listed by `--list-actions`: `RotateCw`, `RotateCcw`,
  `ToggleScrollbar`, `EditWindowTitle`, `EditTabTitle`, `EditPaneTitle`,
  `InsertPaneNumber`, `InsertPanePadded`, `NextProfile`, `PrevProfile`,
  `ZoomInAll`, `ZoomOutAll`, `ZoomNormalAll`, `ResetAndClear`,
  `ScrollPageUpHalf`, `ScrollPageDownHalf`, `PastePrimary`,
  `ToggleWindowVisibility`. Only `ResetAndClear` (reset and clear history)
  works yet. 13 of them are in the command palette (`Ctrl+Shift+K`).

## [1.8.0] — 2026-05-21

### Added

- `kettle --lua-script PATH` runs a Lua 5.4 file at startup with a `kettle`
  API: `kettle.version()`, `kettle.config_path()`, `kettle.theme()`,
  `kettle.send_text(s)` (types into the focused pane) and
  `kettle.exec_action(name)` (runs any action by its keybinding name). Script
  errors are logged and don't stop Kettle. Lua is built in; no system Lua is
  needed.
- A parser for tmux control mode (`tmux -CC`). Integration with Kettle's tabs
  is not done yet (#42).

### Docs

- `docs/TMUX-CC-DESIGN.md` and `docs/MUX-SERVER-DESIGN.md` describe planned
  tmux control-mode integration and a detachable mux server (#44).

## [1.7.8] — 2026-05-21

### Fixed

- The pointer over the status bar is an arrow, not a text I-beam.

## [1.7.7] — 2026-05-21

### Fixed

- The Quake-style `--toggle` hotkey now focuses a visible but unfocused window
  instead of hiding it. Hidden: show and focus. Focused: hide.

## [1.7.6] — 2026-05-21

### Fixed

- Remote control refuses a command file over 1 MB instead of reading it all
  into memory.
- A vi-mode yank with no clipboard (for example over SSH without a display)
  logs a warning instead of failing silently.

## [1.7.5] — 2026-05-21

### Fixed

- `--profile NAME` now applies to `--check-config`, `--list-keybinds`,
  `--list-ssh-hosts`, `--config-path`, `--screenshot` and `--screenshot-menu`,
  not just the window. The order is `--config FILE`, then `--profile NAME`,
  then the default path.

## [1.7.4] — 2026-05-21

### Fixed

- The status bar cuts long pane titles at 60 characters with `…` instead of
  hiding the rest.
- `--check-config` reports an invalid `trigger` regex and exits non-zero,
  instead of the trigger silently never firing.

## [1.7.3] — 2026-05-21

- Same code as 1.7.2, re-tagged so the release includes the Linux tarball that
  1.7.2 lacks. Use this release instead of 1.7.2.

## [1.7.2] — 2026-05-21

### Fixed

- Remote control clears the `--remote-file` at startup, so a new window no
  longer types commands left over from an earlier window or crash.

### Known issues

- The release has no Linux tarball; use 1.7.3.

## [1.7.1] — 2026-05-21

### Docs

- The man page covers vi mode (`Ctrl+Shift+Space` to enter; `h`, `j`, `k`,
  `l`, `0`, `$`, `g`, `G`, `H`, `M`, `L`, `v`, `y`, Esc) and the Quake-style
  `kettle --toggle`.
- `docs/CONFIG.md` documents `accent-color`, `status-bar` and `trigger`.

## [1.7.0] — 2026-05-21

### Added

- `kettle --toggle` shows or hides the running Kettle window, raising and
  focusing it when shown, for a Quake-style dropdown. Bind it to a global
  hotkey in your desktop: GNOME custom shortcuts, KDE shortcuts,
  `bindsym $mod+grave exec kettle --toggle` in Sway,
  `bind = SUPER, grave, exec, kettle --toggle` in Hyprland, Karabiner,
  Raycast or Hammerspoon on macOS, PowerToys or AutoHotKey on Windows.
- The remote-control file accepts `toggle-window`. `new-tab` is recognized
  but does nothing yet.

## [1.6.0] — 2026-05-21

### Added

- Remote control: `kettle --remote-send TEXT` types `TEXT` (`\n` becomes a
  newline) into the focused pane of a running Kettle, then exits.
  `--remote-file PATH` picks the command file (default
  `<config-dir>/kettle/remote.cmd`), so separate windows can use separate
  channels. The file holds one `send-text TEXT` command per line; `#` comments
  and blank lines are skipped, and unknown commands are logged and ignored.
  With several windows on one file, the last writer wins.

## [1.5.0] — 2026-05-21

### Added

- Vi mode for the focused pane (`Ctrl+Shift+Space`, or the `toggle_vi_mode`,
  `vi_mode`, `vi` or `scrollback_vi` action): a magenta cursor moves with
  `h`/`j`/`k`/`l` or the arrows, `0` or `^` (line start), `$` (line end), `g`
  or `H` (top), `G` or `L` (bottom) and `M` (middle). `v` starts a selection,
  `y` copies it and leaves vi mode, Esc leaves. It moves within the visible
  screen only.

## [1.4.0] — 2026-05-21

### Added

- Smart selection: double-clicking a URL, file path, IPv4 address or git SHA
  selects all of it; anything else selects a word as before.
- `trigger = REGEX`: when output in an unfocused window matches, Kettle asks
  for attention (dock bounce, taskbar flash, urgency hint), at most every 2 s.
  Patterns with `|` work.
- `--layout NAME` saves and restores the session in
  `<config-dir>/layouts/<NAME>.json`, so several workspaces don't overwrite
  each other. Names can't leave that folder.
- `--profile NAME` loads `<config-dir>/profiles/<NAME>.config` instead of the
  default config. `--config FILE` wins when both are given. A profile replaces
  the whole config.
- `accent-color` colours the active tab, the focused pane border and the
  dragged-tab ghost, to tell windows apart. `--accent COLOR` overrides it for
  one launch.
- `--annotate TEXT` adds a caption strip to `--screenshot` and
  `--screenshot-menu` images.
- `status-bar = off | top | bottom` (off by default) shows the time in UTC,
  the theme and the focused pane's title. It takes one row from each pane and
  is not drawn in screenshots.

## [1.3.11] — 2026-05-21

### Fixed

- The man page lists the real default keys: `Alt+Arrow` focuses a pane
  (`Ctrl+Shift+Arrow` scrolls), and `Ctrl+Shift+PgUp`/`PgDn` move a tab. Undo
  close tab, duplicate tab and duplicate pane have no default key; use the
  command palette (`Ctrl+Shift+K`). It also adds `Ctrl+Shift+I` (new window),
  `Ctrl+Shift+Q` (close window), `Ctrl+Shift+A` (auto split),
  `Ctrl+Shift+N`/`P` (next or previous pane), `Ctrl+Shift+Up`/`Down` (scroll a
  line), `Ctrl+Shift+Plus`/`-` (font size) and `Shift+Super+G` (broadcast
  off).

## [1.3.10] — 2026-05-21

### Added

- `man kettle`: a man page installed by `scripts/install.sh` (under
  `~/.local/share/man/man1`, or `${PREFIX}/share/man/man1` with `--prefix`;
  `--uninstall` removes it), the Linux tarball, the Arch package and the Homebrew formula.

### Changed

- Release builds stop if the tag and `Cargo.toml` versions differ.

## [1.3.9] — 2026-05-21

### Changed

- The release binary shrinks from 30.7 MB to 24.7 MB. Inline images decode
  PNG, JPEG and GIF only; the clipboard is text-only.

## [1.3.8] — 2026-05-21

### Fixed

- Session restore logs `WARN session restore: tab N failed to rebuild and was
  skipped: <error>` instead of dropping a tab silently.

### Docs

- The bug-report template asks for `kettle --gpu-info` output for rendering
  bugs.

## [1.3.7] — 2026-05-21

### Added

- `kettle --gpu-info` prints the GPU backend, adapter, adapter type, driver,
  PCI vendor and device ids, and texture, buffer and bind-group limits as
  `Key: value` lines, then exits.

## [1.3.6] — 2026-05-21

### Added

- Package templates: a Homebrew formula (`packaging/homebrew/kettle.rb`), an
  AUR `PKGBUILD` for `kettle-bin` (`yay -S kettle-bin` or
  `paru -S kettle-bin`), and a Nix flake (`nix run github:reddimus/kettle`,
  `nix profile install`, and a dev shell). Each pins the release's SHA-256s.
- `scripts/bench.sh` and `docs/PERFORMANCE.md` give measured startup, memory
  and render numbers.
- A `Justfile` for source builds (`just gauntlet`, `just test`,
  `just install`).

### Docs

- `docs/INSTALL.md` covers every install path (`curl | sh` with
  `KETTLE_PREFIX`, Homebrew, AUR, Nix) and checking a download's SHA-256.

## [1.3.5] — 2026-05-21

### Added

- A translucent copy of the tab follows the pointer while you drag to reorder
  tabs.
- `install-online.sh` reads `KETTLE_PREFIX` (default `~/.local/`), for example
  `curl -fsSL .../install-online.sh | KETTLE_VERSION=v1.3.5
  KETTLE_PREFIX=/usr/local sh`.

## [1.3.4] — 2026-05-21

### Security

- Every release artifact has a `.sha256` file next to it
  (`kettle-linux-x86_64.tar.gz.sha256`, `kettle-macos-universal.zip.sha256`,
  `kettle-windows-x86_64.zip.sha256`).
- `install-online.sh` checks the SHA-256 before extracting and stops on a
  mismatch. Releases up to v1.3.3 have no `.sha256`, so for those it only
  warns.

### Docs

- `docs/INSTALL.md` explains checking a download with `sha256sum`, `shasum` or
  `Get-FileHash`.
- The README gains status badges, and the project adopts a
  `CODE_OF_CONDUCT.md` (Contributor Covenant 2.1).

## [1.3.3] — 2026-05-21

### Added

- Inactive tabs whose output has stopped for `tab-silence-threshold-ms`
  (default 10 s, 1000–600000) show a dim silence dot, useful for watching long
  jobs. A bell dot still wins.
- One-line Linux installer:
  `curl -fsSL https://raw.githubusercontent.com/Reddimus/kettle/main/scripts/install-online.sh | sh`.
  It downloads the latest release, checks it, and runs the bundled
  `install.sh --skip-build`. `KETTLE_VERSION=v1.3.3 sh` pins a version.

### Changed

- Building from source needs Rust 1.89.

### Docs

- The README leads with the one-line installer, with macOS, Windows and source
  builds as alternatives.

## [1.3.2] — 2026-05-21

### Fixed

- The right-click menu was blank; its labels now draw above its background.

### Added

- `kettle --screenshot-menu PATH` saves a screenshot with the right-click menu
  open, like `--screenshot`, honoring `--cols`, `--rows` and `--config`.

## [1.3.1] — 2026-05-21

### Changed

- Each tab's `✕` always sits on a visible button background, which turns red
  on hover.
- The right-click menu is redesigned: a drop shadow, the theme's background, a
  subtle border, a soft highlight with an accent strip, and roomier rows.
- Building from source needs Rust 1.89 (was 1.88), so older toolchains get a
  clear error.

## [1.3.0] — 2026-05-21

### Fixed

- `Ctrl+Shift+W` in a split closes the pane, not the whole tab.

### Added

- Hovering a tab's `✕` shows a red button and a pointer cursor.
- Right-click opens a menu: Copy, Paste, Split Right, Split Down, Close Pane
  and New Tab. ↑/↓/Tab move, Enter or Space picks, Esc or a click outside
  closes; it stays on screen near edges. Shift+right-click still extends a
  selection.
- Inactive tabs show a yellow dot after a bell and a cyan dot after new output.
- `undo_close_tab` (also `reopen_tab`, `restore_tab`) reopens one of the last
  10 closed tabs with the same program and folder. It has no default key; for
  example add `keybind = ctrl+shift+t=undo_close_tab`.
- `DuplicateTab` and `DuplicatePane` open the focused pane's program (an
  `ssh prod` session, for example) in the same folder, in a new tab or split.
  They're in the command palette, with no default keys.
- Drag a tab to reorder it.

## [1.2.1] — 2026-05-21

### Fixed

- `--help` keeps the indented examples for `--print-default-config`,
  `--shell-integration` and `--print-completions`.
- The zsh example for `--print-completions` writes to
  `"${fpath[1]}/_kettle"`, where zsh finds it.

### Added

- Release archives include `CHANGELOG.md`.

### Security

- `SECURITY.md` explains how to report a vulnerability privately and what is
  in scope.

## [1.2.0] — 2026-05-20

Three optional lines now finish setup after install:

```sh
kettle --print-default-config > ~/.config/kettle/config
kettle --shell-integration bash >> ~/.bashrc
kettle --print-completions bash >> ~/.bashrc
```

### Added

- `kettle --print-completions <bash|zsh|fish|elvish|powershell>` prints a
  tab-completion script, for example
  `kettle --print-completions fish > ~/.config/fish/completions/kettle.fish`.
  New flags complete automatically.
- `kettle --shell-integration <bash|zsh|fish>` prints the OSC 133 snippet for
  your rc file (`>> ~/.bashrc`, `>> ~/.zshrc`,
  `>> ~/.config/fish/config.fish`). The snippets are built in, and an unknown
  shell is an error.
- Release archives include the `shell-integration/` snippets: `kettle/` in
  the Linux tarball, `Contents/Resources/` in the macOS app, next to the
  `.exe` on Windows.

### Changed

- `install.sh` ends by suggesting `kettle --print-default-config` and
  `kettle --shell-integration bash`.

## [1.1.0] — 2026-05-20

### Added

- `kettle --print-default-config` prints the commented example config, so
  `kettle --print-default-config > ~/.config/kettle/config` creates a starter
  file without the source tree.
- When no config file exists, `kettle --check-config` prints a `hint:` line
  with the exact command to create one at your config path.
- The README shows a screenshot of Kettle (`docs/images/kettle-hero.png`).

### Changed

- Building from source needs Rust 1.88 or newer, with a clear error on older
  toolchains.

### Docs

- The README describes Kettle as ready for daily use and links the latest
  release's Linux tarball, macOS app and Windows zip.

## [1.0.1] — 2026-05-20

### Added

- Icons on macOS and Windows: the `.app` has `kettle.icns` for Finder, the Dock
  and ⌘-Tab, and its version comes from `Cargo.toml`; the `.exe` embeds
  `kettle.ico` (16 to 256 px) for Explorer, the taskbar and Alt-Tab, and the
  zip also ships the `.ico`.

## [1.0.0] — 2026-05-20

First release marked ready for daily use. Highlights since 0.1.0: a
Ghostty-compatible config (`key = value`) with 500+ bundled themes and
TokyoNight Night as the default; Terminator-style splits and tabs with
broadcast input; search, command palette and theme picker; session
save and restore; kitty, Sixel and iTerm2 images; URL, path and IP detection;
OSC 7, OSC 8, OSC 52 and OSC 133 support; GPU rendering through wgpu
(Vulkan, Metal, DX12); Linux desktop integration; and a universal macOS
binary.

### Added

Install and desktop:

- `scripts/install.sh` installs without `sudo`: the binary to
  `~/.local/bin/kettle`, a launcher to `~/.local/share/applications/`, and
  icons to `~/.local/share/icons/hicolor/`. It works from a clone (building
  first) or from an extracted release tarball, and `--uninstall` removes
  everything.
- A terminal-style SVG icon with PNG sizes from 32 to 256, in the Linux
  tarball.
- Linux windows set `WM_CLASS` and Wayland `app_id` to `kettle`, so docks
  match them to the launcher.
- macOS release builds are universal (`x86_64` and `aarch64`); before, the
  "universal" zip held one architecture.

Command line:

- `kettle --version` includes the git commit, with `+dirty` for builds with
  uncommitted changes, and `--check-config` starts with the same
  `kettle:  <version> (<sha>)` line. `RUST_LOG=info` logs it at startup.
- `--config FILE` picks the config file for the window, live reload,
  `--config-path`, `--check-config`, `--screenshot`, `--list-keybinds` and
  `--list-ssh-hosts`. A missing, unreadable or non-file path is an error.
- `-e/--exec CMD …` runs a command in the first tab instead of the shell
  (`kettle -e ssh -t host`), and `-d/--working-directory DIR` sets its folder,
  overriding a saved session. A missing folder or a file is an error.
- `kettle --list-keybinds` prints the effective keymap (defaults plus your
  overrides and unbinds), aligned, with `Goto tab N` and `Ctrl+Plus`,
  `Ctrl+Minus` and `Ctrl+Equal` labels.
- `kettle --list-actions` lists every action name for `keybind`, plus the
  `goto_tab:N` form and `unbind`.
- `kettle --list-ssh-hosts` lists the configured `ssh-host = name=user@host`
  entries, or `(no ssh-host entries configured)`.
- `kettle --screenshot <out.png> [--cols --rows]` renders a frame offscreen to
  a PNG. Sizes are limited to the GPU texture size (the message says when it
  capped them), the file must end in `.png`, and `background-opacity` is kept.
- `--check-config` reports much more: unknown keys, malformed numbers,
  colours, enum values, theme names, `keybind` lines, `font-feature` and
  `ssh-host` entries, lines without `=`, values outside their range, and
  unreadable files (as `i/o error:`), exiting non-zero on any issue. It also
  shows the settings in effect (cursor, bell, OSC 52, contrast, scrolling,
  mouse, tabs, titles, `word-delimiters`, `window:` padding and opacity,
  `splits:` colours, `font-features:` and `font-styles:`). Empty values are
  not flagged.

Terminal and input:

- VT conformance: IRM, DECTCEM, LNM, DECCKM, DECKPAM/DECKPNM, mouse-tracking
  modes, XTWINOPS `CSI 18 t` and `CSI 14 t`, DSR `CSI 5 n`, DA1, and focus
  reporting (DEC ?1004).
- Programs can query colours with OSC 4, 10, 11 and 12 (replies use
  `rgb:RRRR/GGGG/BBBB`), and setting them
  takes effect: OSC 10 (text), OSC 11 (background, including padding and the
  tab bar) and OSC 12 (cursor).
- Programs control the cursor: DECSCUSR shapes (with a new hollow block),
  `CSI ?25 l` to hide it (also when unfocused), and DEC mode 12 to blink.
- Underline styles (`\e[4m`, double `\e[21m` or `\e[4:2m`, curly `\e[4:3m`,
  dotted `\e[4:4m`, dashed `\e[4:5m`; the last three draw as a single line),
  SGR 58 underline colour, strikethrough and dim text are drawn.
- Modified keys follow xterm: `Ctrl+Right`, `Ctrl+Delete`, `Shift+Tab`
  (`CSI Z`), and modified arrows, F-keys, Insert, Delete, PageUp, PageDown,
  Home and End. `Ctrl+Backspace` sends BS (0x08), and `Ctrl+@`, `Ctrl+^`,
  `Ctrl+_` and `Ctrl+/` send their control codes.
- `TERM_PROGRAM_VERSION` is set alongside `TERM_PROGRAM=kettle`.
- OSC 1 (icon name) sets the tab title, as in other tabbed terminals.
- kitty graphics: transmit-only storage, place by id, delete, z-index,
  Unicode placeholders, relative placements, and animation with frame
  compositing.

Tabs, panes and windows:

- Tab bar: a ✕ per tab, a **+** button, middle-click to close, an accent on
  the active tab, `tab-bar` (`off`, `auto`, `always`) and `tab-bar-position`
  (`top`, `bottom`). The mouse wheel over the tab bar switches tabs.
- `tab-format` (also `tab-title-format`, default `{n}: {title}`) and
  `window-title-format` (also `title-format`, with `{title}`, `{cwd}` and
  `{tab}`; `{{` and `}}` are literal braces). The window title follows the active pane.
- Before a program sets a title, tabs and the window show the folder name;
  `kettle -e PROG` shows the program name, and SSH tabs show
  `ssh <target>`.
- New tabs and splits open in the focused pane's folder (via OSC 7).
- Pane zoom (`Ctrl+Shift+X`), dimming of unfocused panes
  (`unfocused-split-opacity`, default 0.7), `split-divider-color` and
  `focused-split-color` (also `split-divider-color-focused`).
- `Alt+1..9` goes to tab 1 to 9; `keybind = alt+5=goto_tab:5` binds it.
- `move_tab_left` and `move_tab_right` (`Ctrl+Shift+PgUp`/`PgDn`) move the
  tab.
- `scroll_line_up` and `scroll_line_down` on `Ctrl+Shift+Up`/`Down`.
- `clear_history` (also `clear_scrollback`, `clear_buffer`) sends `CSI 3 J` to
  clear scrollback without resetting the screen; it has no default key.
- `NewWindow` (`Ctrl+Shift+I`) opens a real new window with the same
  `--config`.
- Session restore brings back each tab's focused pane, and a theme picked at
  runtime persists across restarts.
- Broadcast input shows a yellow accent on the active tab and on the focused
  pane's border.

Selection, mouse and clipboard:

- Alt+drag selects a block. Shift+click and right-click extend a selection.
  Dragging past the pane edge scrolls.
- `word-delimiters` (also `selection-word-chars`, `semantic-escape-chars`)
  sets what a double-click selects.
- Shift bypasses a program's mouse tracking, so you can still select and
  scroll.
- Middle-click pastes. Dropping files types their shell-quoted paths.
- `mouse-hide-while-typing` (also `mouse-hide`, default on) hides the pointer
  while typing, and typing clears the selection.
- The pointer is a hand over Ctrl-clickable links and an arrow over the tab
  bar and overlays.
- The scrollbar can be clicked and dragged.
- `osc52 = off|copy|paste|both` (also `clipboard`, default `copy`).

Search, palette and other overlays:

- Search (`Ctrl+Shift+F`) is a regex with smart case; an invalid pattern
  searches literally. It scrolls to each match.
- Command palette (`Ctrl+Shift+K`) with fuzzy matching; the SSH launcher
  (`Ctrl+Shift+S`) matches host names fuzzily too.
- Hint mode (`Ctrl+Shift+H`) labels visible URLs, paths, git hashes and IPs;
  type a label to open or copy it.
- `next_theme` and `prev_theme` cycle the bundled themes.
- Opening an overlay closes any other.

Config:

- `scroll-multiplier` (also `mouse-scroll-multiplier`, 0.1–50),
  `scroll-on-keystroke` (also `scroll-on-input`, default true) and
  `scroll-on-output` (default false).
- `minimum-contrast` lifts text to a WCAG contrast ratio (`4.5` ≈ AA).
- `scrollbar = never|auto|always`, `cursor-blink-interval` and
  `copy-on-select`.
- `font-feature` takes OpenType tags (`liga`, `+calt`, `cv01=2`, `zero on`);
  per-style families `font-family-bold`, `font-family-italic` and
  `font-family-bold-italic`; and a ligature toggle.
- `bell = off|visual|attention|both`.
- `keybind = TRIGGER = unbind` (or `none`, `null`, `false`, empty) removes a
  default binding.
- `cursor-style = beam` means `bar`.
- `win`, `windows`, `meta` and `logo` mean Super in keybindings, and an
  unknown modifier is rejected instead of binding the bare key.
- Booleans accept `yes`/`no`, `on`/`off`, `1`/`0`, `enabled`/`disabled` and
  more; enum values, action names and theme names ignore case.
- Number limits: `font-size` 5–72, `background-opacity` 0–1,
  `unfocused-split-opacity` 0.1–1, `scroll-multiplier` 0.1–50,
  `minimum-contrast` 0–21, `cursor-blink-interval` 50–5000, `scrollback` at
  most 10 million lines (`infinite`, `unlimited` or `0` for the maximum).

### Changed

- Split keys match Terminator: `Ctrl+Shift+O` splits top and bottom,
  `Ctrl+Shift+E` left and right, and the `split_horiz` and `split_vert`
  action names match.
- `Shift+Arrow` resizes panes; `Ctrl+Shift+Arrow` no longer does.
- `CloseWindow` closes the window (it closed a tab), and `ToggleBroadcastAll`
  covers only the active tab.
- `Reset` (`Ctrl+Shift+R`) also clears the selection and closes overlays.
- Splitting a zoomed pane leaves zoom so both halves show.
- `--list-themes` and theme cycling sort case-insensitively.
- The command palette includes hint mode, tab moves, and line and page
  scrolling.
- Session saves are atomic and failures are logged. A corrupted
  `session.json` is renamed to `<path>.broken.<unix-seconds>` with a warning.
- Config reload reacts only to the config file, applies `font-family`, and
  logs malformed values.

### Fixed

- `background-opacity` makes the window transparent.
- `selection-foreground` is applied.
- `font-feature = LIGA on` works (tags are lowercased).
- URLs ending in a balanced `)` (Wikipedia links) stay whole.
- OSC 7 folders with non-ASCII names decode correctly.
- Tab titles truncate by display width, so CJK and emoji titles fit.
- `Ctrl+Plus` and `Ctrl+Minus` work with Shift held on US layouts.
- Paste and `scroll-on-keystroke` reach every pane in a broadcast group, and
  paste and file drops use bracketed paste when a program asked for it.
- Closing the last tab with a middle-click, or the window with `CloseWindow`,
  saves the session first.
- Focus no longer jumps to another tab when an earlier tab closes.
- The cursor appears at once after a focus change, typing, closing an
  overlay, `Reset` or closing a tab, instead of waiting for the blink.
- Very large windows no longer freeze drawing; the surface is clamped to the
  GPU limit.
- `kettle --list-themes | head` no longer panics on a closed pipe.
- A config file with a UTF-8 byte-order mark loads correctly.
- Empty values: `font-family =` and `theme =` keep the previous value, per-style
  families clear, `command =` falls back to `$SHELL`, and `ssh-host` entries
  with an empty half are dropped.
- `XDG_CONFIG_HOME=""` no longer yields a relative config path.
- If a saved folder no longer exists, the shell starts in your home folder on
  every OS (`HOME`, then `USERPROFILE`, then `APPDATA`), skipping empty or
  non-directory values.
- Session restore accepts theme names in any case and stores the canonical
  name; `--check-config` shows the theme actually used.
- The bundled theme list ignores OS and editor leftovers (`.DS_Store`,
  `Thumbs.db`, backups, lock and autosave files).
- `palette = N=#hex` in the config covers slots 0–15; `--check-config` flags
  higher slots, which only programs can set.
- The workspace `repository` URL points at `Reddimus/kettle`.

### Security

- Clicked links are checked first: only `http(s)`, `ftp(s)`, `mailto` and
  `file://` open, and custom schemes, control characters, `file://` path
  traversal and very long URLs are refused.
- OSC 52 clipboard reads are denied by default, and writes are capped at
  1 MiB.
- Local paste is capped at 4 MiB.
- Bracketed paste strips injected start (`\x1b[200~`) and end markers.

### Docs

- The example config documents every key, and notes that `#` starts a comment
  only at the start of a line.
- The README keybinding table adds `Ctrl+Shift+S`, `Ctrl+Shift+K`,
  `Ctrl+Shift+H`, `Ctrl+Shift+A`, `Ctrl+Shift+I`, `Ctrl+Shift+X`,
  `Ctrl+Up`/`Down`, `Ctrl+Shift+PgUp`/`PgDn` and `Alt+1..9`, and links
  `docs/SHELL-INTEGRATION.md`.
- `docs/CONFIG.md` documents boolean aliases, number limits and the broadcast
  override of `focused-split-color`.
- The fish shell-integration snippet emits OSC 133 `D` with the exit status.
- `NOTICE` credits kitty, Terminator and Ghostty as design sources, and
  `CONTRIBUTING.md` explains how to contribute.
