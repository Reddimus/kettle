This archive is condensed to user-visible changes; for the full original notes, run `git show aa51f714954341fecfe3a10b1c8ede7fca819c26:docs/changelog/CHANGELOG-3.x.md`.

## [3.3.0] — 2026-08-24

### Changed

- 3.3.0 is the final supported Windows release. It keeps the x86_64 archive,
  installer and signed update target so existing clients receive the
  end-of-life notice. When a signed 4.0-or-newer manifest has no Windows
  target, Kettle shows the release page instead of failing silently or
  offering an install.

## [3.2.1] — 2026-08-24

### Fixed

- macOS: with a light theme, the window title no longer sits across the
  traffic lights, clipped at the window edge. Every new window gets the fix.

## [3.2.0] — 2026-08-23

### Added

- `kettle update` works on macOS. The universal archive ships in the signed
  update manifest as `universal-apple-darwin`. The new bundle is extracted
  beside the running one, checked with `codesign` and `spctl`, then swapped in
  one atomic step; nothing is written into the bundle you are running.
  Extraction refuses symlinks planted mid-update, and bundle folders are
  created `0755` whatever the umask. A Homebrew copy, an app translocated out
  of Downloads and an ad-hoc-signed local build are refused with the next step
  to take.
- `dispatch_ui_key` types into every modal text field (command palette,
  Settings path prompt, layout picker, SSH launcher, title editors and
  Search), reports which one it typed into, and stops if that modal closes
  mid-batch.
- Control and MCP screenshots accept `crop_x`, `crop_y`, `crop_width` and
  `crop_height` in window-relative physical pixels; Kettle crops before
  writing the file.
- A pasted clipboard screenshot shows a thumbnail card in its pane. It shrinks
  after four seconds, expires after 30 seconds (two minutes at most while
  hovered) and expands on hover; click it to open the PNG or `×` to dismiss.
  The newest paste replaces the card, later input removes it, and remote
  sessions get a warning. `paste-image-preview = off` keeps image paste
  without the card.
- Copied and dropped videos show a poster thumbnail card; batches show their
  count and remote panes keep the local-path warning. The card is
  informational and a click dismisses it. `paste-video-preview = off` turns it
  off.

### Changed

- The search bar labels say what they do: `Wrap: On` instead of `[x] Wrap`,
  `Case: Smart ›` to show it cycles, and `Enter: Next` / `Enter: Prev` instead
  of `[x] Invert`. The query lost its `[ ]` brackets, groups are two columns
  apart, and a plain `Match` status is no longer printed.

### Fixed

- A session that fails to restore is moved aside instead of being overwritten
  by the next save. Saves now respect the limits loading enforces (16
  windows, 256 panes, a total-area cap), and a tab that fails to rebuild (a
  command not yet on `PATH`, a process limit) also keeps the file. Restored
  focus lands on the right tab.
- `kettle_run` says why a command never started instead of a bare
  `exit code: 125`.
- One Sixel image can no longer freeze a pane for minutes; a total
  column-write cap refuses it in under half a second.
- A session log no longer stops for good when a program never ends an escape
  sequence; the stripper gives up after 64 KiB and resumes.
- A window out of file descriptors no longer releases every other window's
  accent colour.
- OSC 7 and OSC 9;9 working-directory reports check the 8 KiB limit before
  converting the body.
- `docs/CONFIG.md` gave `0.8` as the `inactive-color-offset` default; it is
  `1.0`.
- A double-width character in a one-column pane (`kettle exec --cols 1`, a
  very narrow split) no longer crashes every window; grids are at least two
  columns.
- The one-line installer (`install-online.sh`) no longer lets the
  `releases/latest` redirect choose an old release that predates signed
  manifests and skip the signature check. A version picked by the channel
  must meet the signed-manifest floor; naming an old release yourself still
  works.
- A system-wide Linux install (`KETTLE_PREFIX=/usr/local` under sudo) starts
  for normal users instead of failing with `Permission denied`.
- Two graphics frames wrapped in DEC 2026 synchronized updates in one read no
  longer print the second one as text.
- `--check-config` names a misspelled or skipped section (settings under
  `[[work]]` instead of `[[default]]`, say) and how many settings it left
  unapplied, instead of reporting OK.
- GTK's `<Primary>` modifier, common in Terminator configs, binds Control
  instead of nothing.
- The Arch and Homebrew packages no longer install `kettle-light-256.png` into
  a `hicolor/light-256xlight-256/apps/` folder no icon theme reads.
- A search query that isn't valid regex, such as `call(x` or `(`, is searched
  as literal text instead of reporting an error. Valid regex keeps its
  meaning, so `call(x)` and `arr[0]` still don't match that literal text.
- Windows: a cold video thumbnail provider that times out gets one retry
  instead of dropping the paste card.
- Selection drags auto-scroll from a small zone inside the pane edge, so a
  full-height pane can drag-select downward; tiny pointer jitter is ignored.
  Opening a modal or releasing the button copies the selection first when
  copy-on-select is on, Shift+right-drag included.
- The titlebar `✕` and `Alt+F4` close the window immediately. The close
  actions (`Ctrl+Shift+W`, `Ctrl+Shift+Q`, the tab `✕`, middle-click) still
  follow `ask-before-closing`, and `ask-before-closing = always` still asks on
  the titlebar. The policy is also a radio group under right-click
  **Preferences ▸**.
- The visual bell flash peaks at 10% instead of 18% and is set with
  `bell-flash-intensity` (0 to 1); `0` drops the flash but keeps window
  attention.
- Command (Super) chords send nothing to the program unless it negotiated the
  kitty keyboard protocol, so `Cmd+Left` no longer leaves `1D` on the command
  line and an unbound `Cmd+A` no longer types `a`. Bound chords such as
  `Ctrl+Cmd+Arrow` and `Cmd+Up`/`Cmd+Down` still work. `send_keys` names a
  token it can't encode and whether the pane's mode was why.
- `Alt+Escape`, `Alt+Tab`, `Ctrl+Alt+Backspace` and `Ctrl+Alt+Space`
  (`ESC NUL`) keep both modifiers, as in xterm. `Ctrl+Shift+Tab` and
  `Alt+Shift+Tab` reach `modifyOtherKeys` instead of collapsing to `CSI Z`.
- The close confirmation is readable: its text meets WCAG AA on the red bar
  (it was 1.6:1 on TokyoNight Night). With `vim-menu-nav` on, the key help
  shows `y`/`n`.
- Command chords no longer type their letter into modal text fields (title
  editors, command palette, SSH launcher, layout picker, Settings path
  prompt): `⌘V` while renaming a tab gave `v`, and in the palette the stray
  letter changed which command Enter ran. Option still composes accents.
- AltGr characters (Ctrl+Alt on Windows), such as `@`, `ł` and `€`, type in
  modal fields.
- An IME commit is no longer dropped because a modifier is held, as when
  committing with `⌘Space`.
- IME input in the title editor obeys the 4 KiB cap.
- A pasted bidi override can no longer reverse the window title in the OS
  titlebar or switcher.
- In Search, other Command chords no longer type their letter (`⌘Q` added a
  `q`).
- Paste (`⌘V` or `Ctrl+V`) works in modal text fields.
- Backspace in modal fields deletes a whole emoji or accented character.
- Modal text fields are capped at 4 KiB, like the search bar.

## [3.1.1] — 2026-08-18

### Changed

- New windows default to native window material: 86% opacity with native blur
  on macOS and Windows, and 99% on Linux with a blur hint on supported
  compositors. Preferences adjusts opacity in one-point steps. Set
  `background-opacity = 1.0` and `window-blur = false` for a fully opaque
  window.

## [3.1.0] — 2026-08-17

### Added

- Shell completions can show in an IDE-style card above the command, or
  below it when there is no room. Fish and PowerShell publish completions
  automatically when Tab isn't customized; Bash and Zsh can use the
  cooperative bridge. The shell still does matching, quoting, insertion and
  cycling. The card aligns with the start of the input and has a
  source/count header, a scroll indicator and shortened paths that keep the
  file name. Protocol v4 adds the replacement token and line prefix; v1 to v3
  still work. Automatic bindings stay off inside tmux and screen, and mode
  changes apply to new shells.
- Set `background-opacity` below `1.0` and `window-blur = true` for native
  background material behind translucent content. macOS follows Reduce
  Transparency, Windows uses its system backdrop, and Linux blurs only when
  Wayland offers KWin's blur protocol; elsewhere the live window is clamped to
  99% opacity so text stays readable.

### Fixed

- Unsupported Linux blur no longer leaves pane backgrounds as transparent as
  configured; they get the same 99% floor.
- Native titlebars no longer show the desktop as a clear strip. macOS keeps an
  opaque caption that follows light or dark; Windows uses a palette-matched
  caption.
- The first PowerShell completion card shows after a focus change, and a bare
  `pwsh[.exe]` or `powershell[.exe]` gets automatic integration.
- Every platform uses the two-stroke `>_` icon; macOS gets adaptive light and
  dark artwork, and Windows and X11 update the live icon when the theme
  changes.
- Completion replies can't outlive the command that asked for them: other
  input cancels them, and delays, custom bindings, focus loss and backpressure
  no longer put the shell and card out of step.
- Transparent startup uses the window's effective alpha. Settings say which
  options need a new window, and a failed config write no longer claims a
  restart will apply it.
- Completion cards no longer show stale or mismatched rows: the highlighted
  row is what Fish or PowerShell inserts, `~user` and `--help` candidates
  work, an ambiguous first Tab doesn't edit a common prefix, a PowerShell
  provider error clears the card, and the card stays aligned after Ctrl-L or
  focus loss. Bash keeps UTF-8 labels whole.
- `background-type = starfield` stays opaque whatever `background-opacity` and
  `background-darkness` say.
- macOS native material follows the renderer's transparency decision.
- A click on a completion card dismisses it without reaching the terminal
  behind it.
- Linux and Windows: the default `Alt+Arrow` focus chords move to a
  neighbouring pane, otherwise pass the key to the program (Codex's
  previous-message editor, say). A zoom that hides panes keeps them a no-op.
  Custom actions and macOS's `Ctrl+Cmd+Arrow` are unchanged.
- Shift+Enter no longer prints `;2;13~` after you leave an interactive CLI.
  The new default `modify-other-keys = auto` sends the fallback encoding only
  to a recognized agent composer (Codex, Claude Code, Gemini or OpenCode).
  Nested shells, readline programs, SSH and WSL, and wrappers get plain Enter;
  `always` (alias `enter`) forces the fallback, and negotiated xterm or kitty
  modes still win.
- The icon is now a `>(_)~` terminal-kettle mark, with a crisp `>_` variant at
  16 px on Linux and Windows; on macOS the system draws the only outer curve.

## [3.0.1] — 2026-08-13

### Fixed

- macOS: the Dock icon's terminal face has a wider safe area, so its blue
  frame no longer thins to a hairline.

## [3.0.0] — 2026-08-13

### Added

- Official macOS packages are Developer ID signed, notarized, stapled and
  Gatekeeper-checked.

### Fixed

- macOS: the focused-pane accent follows the window's rounded lower corners
  instead of being cut off. The new-tab dropdown and `+` get hover states and a
  separator, and every row of a vertical tab bar takes clicks.
- The Dock, Finder and app switcher show the same Kettle icon on current
  macOS.
- RUSTSEC-2026-0253 (`lru 0.16.4`, through glyphon) is not reachable from
  Kettle; CI holds that review until glyphon accepts `lru >=0.18.2` (#207).
- A live screenshot no longer times out while macOS marks the window
  occluded. The file appears whole and owner-only, never partially written,
  and a stalled filesystem gets a reply saying the file may exist instead of a
  hang.
- macOS 26+: the system draws the icon's only rounded mask, and the titlebar
  matches the theme colour with no seam. macOS 11 to 15 keep a pre-rounded
  `.icns`.
- A desktop notification can no longer freeze every window. Notifications are
  sent from one worker with a 64-message queue; if the OS service hangs, later
  ones are dropped with a warning, and exit waits at most 250 ms.
- The Linux online installer retries transient network failures twice,
  ignoring your curl config, and still fails if the signed manifest can't be
  verified.
- Kettle can create a GPU device on Parallels' virtual adapter. Native Windows
  ARM64 source builds are documented.
- Windows updates retry a file briefly locked by a scanner (up to 250 ms)
  instead of leaving a committed update unconfirmed.
- Mouse wheel input in a split goes to the pane under the pointer without
  moving keyboard focus.
- Selection drags past the window's top or bottom keep auto-scrolling, and a
  drag stays on the pane it started in.
- One window's close request can no longer close a different window, so an
  exiting CLI pane can't make other windows disappear.
- `kettle exec` no longer reports exit 0 before Unix PTY output arrives, which
  left stdout empty or a recording with only its header. An explicit deadline
  returns 124 even if the command already exited 0. A pane closes or restarts
  (`exit-action`) only after its final output, held panes collect the exit
  status, Windows timeouts also stop the command's descendants, and Linux
  cleanup can't signal a reused PID. (#201)
- An explicit `kettle ctl screenshot --json '{"path":"PATH"}'` can save under
  an ordinary `0755` or `0775` folder. The folder must already exist, and the
  new file is owner-only and never overwrites one. Default locations keep the
  stricter rules.
