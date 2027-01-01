# Changelog

All notable changes to kettle. Format roughly follows
[Keep a Changelog](https://keepachangelog.com/). Entries up to 2026-12-10 are
condensed to user-visible changes; for the full original notes, run
`git show 7efe58c74d54c1de018c7f39dc4c265c7a7bd273:CHANGELOG.md`.

## [Unreleased]

### Changed

- Long runs of colored terminal output need fewer temporary allocations.
- With a screen reader active, rewriting a line with alternating spaces and
  letters no longer copies the entire line for each space.
- Kitty image uploads allocate less memory for continuation chunks.

### Fixed

- Screen reader announcements no longer lose the start of a line when output
  arrives in pieces, or repeat earlier text when a carriage return and newline
  arrive separately after a pane gains focus. Restoring a word after an
  overwrite announces it once. Scrolling and resizing keep unread edits
  separate from unchanged status lines, clipped text and command echoes.
  Wrapped words stay together in one-column panes. Short replies keep
  their first letters across wraps, refreshes and resizes, even when a
  program overwrites text, replaces a wide character or clears part of a
  line with spaces or an erase command. Blanking a wide character or
  separate rectangles leaves unchanged text silent. Narrowing a pane no
  longer repeats the end of a long line when its start leaves scrollback.
  Blank padding no longer inflates burst counts, which include
  edits near the bottom of tall panes. Replacing a wide character after focus
  returns no longer hides the next character. Narrowing a pane with scrollback
  disabled no longer risks a crash.
  Turning accessibility off stops output tracking in every pane, including
  tabs moved into that window later.
- Typing after narrowing a pane no longer overwrites a wide character that
  wrapped at the new right edge. Widening with the cursor on the top row no
  longer inserts a blank row when that row fits into a line in scrollback.
- Shift+click and Shift+Home or End extend a plain click's selection anchor
  again, including in scrollback. At the live bottom, programs that own the
  keyboard keep Shift+Home and Shift+End after a click.
- Sixel and iTerm2 images scroll with the text and keep fine detail on
  fractional cell grids. Resizing no longer brings back cleared image rows.
- Kitty graphics commands can delete anonymous images by visibility, position
  or z-index.
- A UTF-8 character split across terminal reads no longer swallows a following
  letter, space or newline.
- Undoing a numeric Settings edit now preserves values reloaded from disk.
  Screen readers can still set the original value after a reload.
  Theme picker labels for screen readers omit the decorative dot and colon.
  A delayed background picker no longer clears unrelated edits. Scrollback
  limits below 1 MiB can step down to unlimited.
- Window and tab group shortcuts avoid unrelated broadcasts after a tab move
  or a manual name change. Sessions remember which window groups Kettle created.
  Older sessions keep their window groups alongside ungrouped or docked tabs.
- Find Across Panes and Tabs discards stale results after partial scrolling
  without history. Home paths on Unix preserve literal backslashes.
- Switching media clears the old preview. Leaving fullscreen restores theater
  mode for videos. Stills return to the pane as soon as they fit.
  A preview lane too small to show its contents keeps its previous item.
  Space controls playback even when a focused control becomes unavailable.
  Closing the viewer's pane keeps accessibility focus on a valid element.
- The renderer reports initial GPU surface failures and releases the old
  DirectX 12 swapchain before retrying. Linux video workers initialize their
  signal masks. Clipboard image decoding on Windows and Linux and terminal
  color parsing now enforce size limits.
- Linux keeps its D-Bus connections when a message uses an unfamiliar
  header field or flag. Accessibility connections now grow their receive
  buffers as data arrives.
- Updated `zbus` (vendored 5.19.3 and registry 6.12.0) to fix a D-Bus
  object-tree locking deadlock (`RUSTSEC-2026-0752`).
- Windows releases clipboard memory on failed copies and retries smaller
  writes when a ConPTY pipe has little space left.
- On macOS, Kettle retries a transient PTY allocation failure when several
  terminals open at once.
- A closed diagnostic pipe no longer interrupts child cleanup in `kettle exec`
  or `kettle mcp`. On macOS, timeouts and cancellation also stop separate
  process groups in the same session when token-based signaling is available.
- `kettle mcp --self-test` now fails when its PTY command cannot start or
  exits unsuccessfully.
- Bash integration preserves existing `DEBUG` traps and handles `histappend`
  on Bash 3.2.
- Updates follow only HTTPS redirects. Linux `latest` installs check the signed
  release date and require a package manifest. On macOS, Kettle clears inherited
  permissions on new private directories only where other users cannot replace them.
- Restored Rust 1.101 compatibility, fixed a Windows installer test race and
  documented `kettle ctl show` in the Linux manual.

## [6.2.1] — 2026-12-22

### Changed

- Updated `windows` and `windows-sys` to `0.101.0` across Windows crates and
  `fuzz/Cargo.lock`, aligning direct `windows-sys` usage with `zip 9.10.0`.
- Updated `tracing` (`0.1.45`), `tracing-subscriber` (`0.3.24`), `tar`
  (`0.4.47`), `zip` (`9.10.0`), and `swash` (`0.2.11`).

### Fixed

- Avoided a Windows PowerShell 5.1 `Start-Process` fast-exit race in
  `scripts/check-windows-installer.ps1` by running child checks directly
  through `System.Diagnostics.Process`.

## [6.2.0] — 2026-12-19

### Added

- Windows 11 x64 support returns with a [per-user ZIP installer](docs/INSTALL.md#windows-11-x64),
  a console launcher and signed updates. The media viewer and `kettle show`
  still require macOS or Linux.
- **Windows quick-terminal hotkey:** `quick-terminal-hotkey` now registers
  natively on Windows through Win32 `RegisterHotKey` with `MOD_NOREPEAT`
  (resolving character keys against the active keyboard layout with
  `VkKeyScanW`) and shows the existing notice when a chord is reserved or
  already taken.
- Play and pause short GIF, APNG and animated WebP images in the media
  viewer with `Space` or `K`. Zoom and pan while they play. Cards stay still.
- **Settings → Background** now opens the native OS file picker (`NSOpenPanel`
  sheet on macOS, XDG Desktop Portal `FileChooser` on Linux, and
  `IFileOpenDialog` on Windows) for **Image or GIF file** (PNG, JPEG, WebP,
  BMP, GIF, and APNG), with drag-and-drop onto the Background page, Reset/Clear
  support, inline decode-error feedback, and automatic fallback to inline path
  editing (`Shift+Enter` or portal-less sessions).
- **Find Across Panes & Tabs** (`Cmd+Shift+F` on macOS, `Ctrl+Alt+Shift+F`
  everywhere, Command Palette, and macOS Edit menu) searches across every split
  and tab in the active window (current tab first), carries over any active Find
  query, and jumps directly to the matching pane and row.
- **Inline tab and pane title editing:** renaming a tab or pane now edits inline
  inside its tab or pane titlebar when visible and wide enough, falling back to
  the full-width top bar when narrow or hidden.
- **Live cursor preview in Settings:** **Settings → Appearance** now shows a
  live two-cell focused/unfocused cursor preview pill and lets the terminal
  cursor behind Settings update shape, blink, and unfocused style live as you
  adjust cursor preferences.
- [Open Kettle with Ctrl+Alt+T](docs/INSTALL.md#open-kettle-with-ctrlaltt).
  The Linux desktop entry now tells `xdg-terminal-exec` how to pass a
  command, title and directory, so Ubuntu 25.04 and later can use Kettle as
  the default terminal.

### Changed

- Numeric options in Settings now show `‹` and `›` stepper arrows (muted at
  each option's bounds) and support direct inline editing: click a value or
  press `Space`/`Enter` to highlight and replace it, or type `0`–`9` on a
  focused row. `background-opacity` also accepts `0.0`–`1.0` (including bare
  `1` for `100%`), decimal commas and thousands-grouped numbers parse cleanly,
  values clamp to each option's bounds on `Enter` or left-clicking away, and
  clicking **Reset** while editing discards the draft.
- `kettle ctl --help` now lists the `show` method, and the duplicate
  `Zenbones Light` theme entry now resolves to `Zenbones`.
- With `histappend` enabled, Bash panes save commands at each prompt so
  new shells can recall them before the original pane closes. See
  [Bash history across panes](docs/SHELL-INTEGRATION.md#bash-history-across-panes)
  for the exit-only setting.
- `kettle show` previews Markdown text, lists, tables, code and embedded
  Mermaid diagrams on up to 32 pages. List numbers stay with headings
  and diagrams across page breaks. Diagram collections and documents
  that exceed layout limits can open as galleries. In the `show` method,
  `markdown_index` selects diagrams in document order, including those
  nested in lists or on a page with text. New lanes
  give Markdown and PDF pages more room for reading. Light themes use
  stronger contrast for Markdown text, media details and sender warnings.
  Markdown links stay legible against both the page and tinted backgrounds.
- Media cards show transparent images on a checkerboard and adapt SVG
  backgrounds to the artwork. Double-click a picture to zoom or fit it.
  Hover over a video's timeline to see a timestamp or drag to seek. Videos
  with playable audio offer a mute button before playback. For unsupported
  files, the viewer shows a folder button with a keyboard focus ring
  when there's room below the instructions.
  The viewer casts a smooth shadow as it opens and closes. Expired cards
  keep their caption and a single inactive marker.
- Updated `kettle update`'s HTTP/TLS client (`ureq` 3.6.0) to enforce total
  connection deadlines across proxy `CONNECT` and TCP fallback attempts and to
  enable hybrid post-quantum TLS key exchange (`X25519MLKEM768`) by default.

### Fixed

- **macOS quick-terminal hotkey:** Fixed the Carbon hotkey event constant so
  the quick terminal toggles on key press instead of once on release.
- **Inline text selection & UI polish:** Inline editors (Find bar, prompt bars,
  and Settings edits) now enforce readable selection-fill and text contrast
  across all bundled themes, preserve caret and IME preedit legibility over
  selections, avoid overwriting an active Find bar with a closing text-field
  animation, draw undercurls without clipping at the cell bottom, avoid forcing
  bold/italic faces onto color emoji, give focused Settings search its focus
  stroke, keep update-toast pressed text readable, and avoid panicking when a
  GPU surface reports no preferred swapchain formats.
- **Wayland, Linux & shutdown stability:** Wayland clipboard shutdown now runs
  cleanly before `wl_display` teardown, caps concurrent send threads, removes
  devices on global removal, and cancels bounded reads on close; Linux D-Bus
  notification setup times out after 1 s instead of hanging; image-paste PNG
  encoding stops promptly on exit; media playback cancels decode threads and
  drops Linux audio brokers cleanly on close or failure; and vendored X11
  `INCR` clipboard reads grow buffers geometrically up to the configured cap.
- **Animations, motion & interaction:** Fixed overdue redraw spin loops and
  stale pane snapshots during terminal animations, guarded scrollbar ease and
  bell flashes behind `reduce-motion` and active-tab visibility, avoided
  dropping `zoomed` state inconsistently or firing stale `ScaledZoom` /
  `EditWindowTitle` / duplicate-tab session writes, fixed alternate-scroll on
  read-only panes, fixed submenu anchor offset and pending-hover cancellation,
  gated Find-bar hover behind open modals, preserved active IME cancellation on
  pointer clicks, kept Fish agent wrappers inactive when `KETTLE_PANE_ID` is
  empty, and closed accessibility-tree identity, focus, and hash gaps
  (including separate modal kind IDs and chaining notification toasts during
  paste confirmation).
- **Config & parsing:** Guarded solar theme-transition math against
  non-finite inputs, handled `scrollback = 0` and empty resets for
  `exit-action`, `theme-mode`, and `update-policy`, ignored invalid config
  reloads cleanly without clearing active state, and hardened Unix install,
  packaging, smoke, and shell-integration scripts (including signal traps and
  atomic Windows ZIP staging).
- Narrow media previews shorten long filenames in the middle and hide
  dimensions that don't fit beside the page buttons.
- Clicking a pasted image receipt dismisses it when the media viewer is
  unavailable. The PNG and pasted path stay in place.
- On GNOME Wayland, double-clicking the title or empty header maximizes
  the window and double-clicking again restores it.
- Screenshots of a covered window show the viewer, menus and tabs in their
  final positions, even if the window hasn't drawn them yet.
- Successive Kitty images scroll into view at the bottom of the terminal
  or a scrolling region, including images that fit exactly against a margin.
  Tall images stop at the top margin without scrolling away extra text.
- Natural-size Kitty graphics keep sharp edges on fractional cell grids,
  even after scrolling part of an image out of view.
- Multipage cards reject replies for the wrong page or diagram and keep the
  initial page number visible in narrow captions as the thumbnail follows
  page changes. When a page needs a file read, the viewer explains how to
  turn it locally.
- Pinned videos keep their playback buttons as the lane widens and use
  compact spacing to fit the timeline and clock in narrow or short lanes.
  Hovering over the timeline keeps elapsed time visible. The seek time
  beside the pointer hides when the window loses focus.
- The media viewer draws the Copy icon even when the font lacks the symbol.
- Password-protected PDFs explain why they need a separate PDF reader.
- The Find caret leaves the last letter of a right-to-left query clear.
- A malformed Mermaid diagram no longer hides the rest of a Markdown page.
- Kettle recognizes standalone Mermaid diagrams with concurrent states,
  dashes or task lists in labels, and comments or quoted keys in YAML front matter.
- Sixel images keep their pixel dimensions when their edges fall between
  terminal cells.
- Images sent by `kitten icat` now display when the final Base64 chunk
  omits padding, including animated GIF frames.
- **Theme switching & Settings:** `NextTheme`, `PrevTheme`, and
  `ToggleLightDark` now persist cleanly under `theme-mode = auto` instead of
  reverting on config reload. A scheduled toggle lasts until the next
  transition and keeps the saved mode. Unrelated settings changes no longer
  restart animated backgrounds. Settings **Font family** and **Quick terminal
  hotkey** now support Reset/Clear (with Delete/Backspace), `font-family` no
  longer falls back to the GPU "not detected" label, Settings category tabs are
  exposed as a `TabList`/`Tab` group to screen readers, `agent-display-agy`
  shows the parent-toggle footer hint when agent previews are off, and hovered
  Settings value/text chips compute contrast against the pressable well.
- **Security & trust boundaries:**
  - `kettle-media-render` now checks WebP EXIF orientation using the bounded
    container scan instead of letting the decoder follow an untrusted chunk
    length, bounds SVG presentation-attribute matching, and refuses
    caller-supplied `fallback_fonts` on external media requests.
  - Lua plugins in `safe` and `restricted` modes no longer expose
    `package.searchpath`; `restricted` mode also omits the filesystem
    `package.searchers` loader, and runaway event callbacks have newly
    registered handlers retired alongside them.
  - On Windows, `kettle-ctl` named-pipe clients now set
    `SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS`, track live server instances
    when reopening a pipe, report peer-closed errors promptly, and read
    discovery/presence files through trusted-file checks; `kettle-state`
    restricts the `NT SERVICE` allowance to `TrustedInstaller`; `kettle update`
    verifies executable digests on rollback handoff too; and `install.ps1`
    pre-validates staged entries with exclusive handles before changing prefix
    ACLs, checks conflicting switches and junction/file identities, keeps
    integration removal ordered before advancing the install schema, and cleans
    up incomplete registrations.
  - On Unix, terminal PTY reader polling duplicates its `OwnedFd` instead of
    borrowing a raw descriptor across drop; `file://` URL validation checks
    local paths and rejects malformed Windows drive-relative paths; recording
    discards failed private files safely; `XDG_ACTIVATION_TOKEN` is filtered
    for valid tokens; SSH ports validate as non-zero 16-bit numbers; and
    `video_preview` requires absolute `XDG_CACHE_HOME`/`HOME` paths.
  - macOS `KERN_PROCARGS2` inspection in `kettle-ctl` now probes the full
    argument-area size and respects pointer alignment (preventing tail
    truncation and empty-`argv[0]` shifts); the Linux media sandbox now blocks
    POSIX message queue syscalls (`mq_*`) and restricts `sched_setaffinity` to
    the calling process; OSC 9;9 rejects `..` traversal and invalid WSL share
    names; and OSC 7 host matching handles short vs. qualified local hostnames
    symmetrically while refusing distinct domains.
- **Prompt navigation, selection, SSH launcher, and window sizing:**
  - `Previous Prompt` / `Next Prompt` now preserve prompt marks across column
    reflows (splits and resizes), step through on-screen prompts without
    sticking at the bottom, avoid false Zsh startup opt-outs on words containing
    `rcs` or trailing `#` comments in `/etc/zshenv`, and appear in the macOS
    Edit menu (`Cmd+Up` / `Cmd+Down`).
  - `Shift+Home`, `Shift+End`, and `Select All` now honor `copy-on-select`.
  - The selection hint stays clear of the jump-to-bottom button in scrollback.
  - On macOS, `kettle ctl send_mouse` honors Option-drag for rectangular
    selections and Shift-click to extend them.
  - SSH Launcher now follows bounded, unconditional `~/.ssh/config` `Include` directives
    (tilde, relative, and glob patterns with cycle/depth guards) and surfaces a
    clear status message when `~/.ssh/config` is skipped for permissions or
    read errors instead of showing a silent empty list.
  - Non-quick windows now enforce a minimum inner size (`320×200`, widening for
    vertical tab bars) with defensive chrome clamping so tiny windows cannot
    overlap titlebar controls or collapse Settings.
- **Media & configuration:** Animated-image probing now guards decoder header
  reads, refuses still WebP and over-duration animations early, keeps video
  playing when audio fails mid-playback, avoids misclassifying UTF-8 SVG,
  Markdown, and Mermaid files containing `%PDF-` past byte 0 as PDFs, and
  reports descriptor exhaustion as `RenderResource`. `quick-terminal-position`
  and `quick-terminal-hotkey = none` now parse case-insensitively. An empty
  hotkey clears the binding. A malformed chord keeps the previous one.
  PowerShell shell integration leaves `Ctrl+x` chords untouched in Vi edit mode.

## [6.1.3] — 2026-12-13

### Fixed

- On Linux, trusted user files (including `~/.config/kettle/config`,
  `~/.ssh/config`, Lua plugins, pasted video previews, and Linux agent card
  launches) now accept `0664` / `0775` files owned by a provable single-member
  user private group (`umask 002`), including stock Ubuntu desktops where
  `/etc/nsswitch.conf` lists `sss` with `sssd` unconfigured. Files writable by
  a shared group, another user, or a POSIX ACL are still refused and now print
  the exact `chmod go-w` fix when you own the file.
- The media worker now starts on Intel when built from source with the
  macOS 27 SDK. It previously tried to load a missing Swift CoreMedia library.
- Scrollbar tick helpers (`command_tick_rect` and `search_tick_rect`) now
  return `None` on non-finite inputs instead of panicking on NaN terminal
  height, and `thumb_with_min` returns `None` instead of degenerate geometry
  (#1162).
- `RowBidi::guard_after(usize::MAX)` now saturates instead of overflowing in
  debug builds or wrapping to column 0 in release builds (#1163).
- Copied Markdown fences whose language tag starts with `mermaid` followed by
  punctuation (such as `mermaid-foo`) are no longer treated as Mermaid diagrams,
  matching the diagram gallery (#1165).

## [6.1.2] — 2026-12-11

### Fixed

- In search and other text fields, the arrow keys and Backspace now treat
  Unicode 18 grapheme clusters such as Balinese conjuncts as one character.
- Resizing a pane while reading scrollback keeps the same logical line at
  the top, even when the view starts partway through a wrapped line.
- Faint selections in unfocused windows have a clearer grey outline,
  especially over translucent backgrounds.
- Automatic Bash shell integration (`bash --posix` startup) now restores
  `HISTFILE` from POSIX's `~/.sh_history` back to `~/.bash_history` (and
  `MAILCHECK` to `60`) unless inherited from the environment, so Bash panes in
  Kettle share command history with Terminator, GNOME Terminal, and other
  terminals.
- On Linux, the online installer checks the install prefix and standard
  destinations before downloading. The installer and uninstaller identify
  group- or world-writable directories by path and mode, and show the
  `chmod go-w` command for directories you own. `kettle update` also gives
  this guidance for a group-writable prefix or `share/kettle`.
- Explicit OSC 8 links and autodetected URLs with unsafe schemes or targets
  (such as `javascript:`, `vscode:`, `data:`, non-local or traversal `file://`,
  or control/zero-width escapes) are no longer surfaced as clickable links or
  quick-select hints, while keeping their cells covered so caption text is not
  autodetected in their place (#1145).

## [6.1.1] — 2026-12-11

### Fixed

- Sweeping the pointer rapidly across cascading context-menu submenus no longer
  freezes the highlight or leaves stale submenus behind for 150–400 ms.
  Vertical motion across parent rows updates the highlight and closes the prior
  submenu at once while preserving diagonal aim into an open submenu, and
  crossing a divider no longer resets the switch timer.
- Pointer motion over context menus, pickers, Settings, confirmation dialogs,
  and terminals with visible links avoids redundant overlay rebuilds, snapshot
  recaptures, and unchanged-hover redraws.

## [6.1.0] — 2026-12-10

### Added

- Settings > Appearance has a **Font family** row. It steps through the
  installed monospaced fonts and the bundled font, keeps a family the config
  names even when it is not installed, and applies at once.

### Changed

- Settings, the command palette and pickers, context menus, the find bar and
  confirmation dialogs ease in and out instead of appearing and vanishing at
  once, and the tab strip reflows when a tab opens or closes. `reduce-motion`
  snaps them all.
- The quick terminal slides back out when hidden, and a toggle mid-slide turns
  it around. On macOS its first show no longer waits 300 ms to start.
- Screenshots of translucent windows are faster.
- The desktop notification for ignored config values lists only lines with an
  invalid value or no `=`, by line number and reason, without quoting the
  file. Unknown keys stay in the in-app config notice.
- The Nix package installs `LICENSE`, `NOTICE` and the third-party license
  files under `share/doc/kettle`, and the Arch package installs the PowerShell
  integration (`kettle.ps1`).
- The Mermaid sketch library `roughr-merman` is updated to 0.12.8, which
  checks hand-drawn fill geometry. Diagrams render as before.
- Shell integration prompts are faster: bash, zsh and fish rescan key bindings
  only when they change, and PowerShell reads its key handlers once per
  prompt.
- Output into a full scrollback history is much faster, also with the view
  scrolled to the top of long wrapped lines.
- With `exit-action = restart`, a command that exits within a second is held
  with its output showing and respawned after a wait that starts at 1 s and
  doubles up to 30 s, instead of respawning in a loop. Closing the held pane
  cancels the respawn.

### Fixed

- Resetting origin mode (`CSI ? 6 l`) homes the cursor, back tab (`CSI Z`)
  stops at the left margin with origin mode off, Forward and Back Index shift
  the scrolling region from any line, and DECRQM reports DECCOLM as
  permanently reset, as DEC STD 070 specifies (#1094, #1097, #1098, #1101).
- The toast for refused input reads `kettle: input not delivered` instead of
  naming Kettle twice (#1093). A refused paste shows an in-window notice even
  without a desktop notification service.
- `kettle ctl resize_window` and `kettle_resize_window` reduce a size larger
  than the renderer can draw and report the size used as `applied`. A Linux
  CPU window resized past 256 MiB of pixels no longer loses its presenter
  (#1100).
- A `kettle ctl events` client that exits frees its control connection at
  once, instead of locking other clients out for up to 20 seconds.
- With the software renderer, a deleted large image no longer counts against
  the pane's image limit until the window redraws (#1109).
- Kettle refuses OSC 8 hyperlinks whose address holds a C0 control byte or
  invalid UTF-8, instead of opening a rewritten address (#1081).
- In Settings, `Ctrl+d` then `Ctrl+u` returns to the row you started on, and a
  search that matches nothing clears the previous row's footer and Reset
  label.
- Control requests to a pane held open after its process exits return `exited`
  and point to Restart and Close, and `list_panes` reports the exit status.
- A config line with an empty key, such as `= 14`, is reported as
  `missing key` instead of dropped silently.
- An unknown theme name in the config is ignored and the earlier theme kept,
  and `kettle --check-config` shows the theme Kettle actually draws.
- Queries inside a DEC 2026 synchronized update (DECRQM, cursor position, DA1
  and the rest) are answered at once and in order, and DECRQM 2026 answers `1`
  while an update is open. Only the screen waits for the update to end
  (#1051).
- An out-of-range value in a semicolon-separated RGB color no longer resets
  colors or changes text styling.
- HEIF and AVIF previews show the primary picture with its rotation and
  reflection instead of stretching one tile. Multi-tile photos need FFmpeg 8.1
  or later.
- On macOS, a failed or cancelled AVFoundation load stops the preview cleanly,
  and a media preview no longer fails now and then because its decoder process
  died before it started.
- A self-update download gets 20 seconds plus one second per 64 KiB of its
  signed size, so a slow connection can update.
- A managed install no longer fails every launch, `--version` and `kettle ctl`
  included, when its update lock is unusable or it sits on a read-only
  filesystem. `kettle update` still reports the lock error.
- On Linux, a `kettle_run` call with an empty working directory returns exit
  125 and names the invalid directory.
- `kettle --check-update` prints a failed check to stderr and exits with code
  1.
- The human-readable `kettle ctl list_tabs` and `list_panes` listings escape
  control characters in titles.
- An empty or relative `TMPDIR` no longer puts the fallback control socket in
  the launch directory; Kettle uses its private directory under `/tmp`.
- When Kettle adjusts a screenshot's grid, the completion message shows both
  the requested and rendered sizes.
- A hovered link's status no longer covers the row holding the text cursor: it
  moves to the top of the pane, or below the link.
- On Unix, Settings can save a config file whose group Kettle cannot keep,
  such as one created with `sudo`; the replacement may have [more restrictive
  permissions](docs/CONFIG.md#editing-the-config-from-inside-kettle-preferences-submenu).
- Kettle reads its config when `~/.config/kettle` is your own symlink to a
  folder of yours, as GNU Stow makes. The link must sit in a folder only you
  can change and point straight at a folder of yours; other links above
  Kettle's files are still refused.
- In Settings, the Theme row's `‹` and `›` step the theme instead of opening
  the picker, a right click steps the way the chevron points, and each chevron
  answers in a square zone that no longer covers long values.
- Terminal and tab text render on OpenGL 3.3 drivers that expose compute
  shaders, including NVIDIA and Mesa.
- The theme picker no longer hangs Kettle when a configured theme name
  contains an emoji such as ❤️.
- Reconnect is no longer offered for an `ssh` session whose `-o` option sets
  the endpoint in a spelling Kettle missed, such as `-o=ProxyJump=bastion`;
  reconnecting it skipped the bastion.
- Container sessions started with an exec option that takes a value, such as
  kubectl's `--as-uid` or podman's `--preserve-fd`, no longer report that
  value as the container name. `--as-uid` and `--tls-server-name` also
  withhold Reconnect.
- Settings saves are no longer undone by older spellings further down the
  config: saving OSC 52 replaces a `clipboard` line, and showing the tab bar
  drops a `tab-position = hidden` or `tab-bar-position = hidden` line.
- `kettle show` and `kettle_show` name only Kettle's own media kinds in their
  summaries and give a page number only when it is in range.
- SVG `font-family` names with digits are no longer refused or rewritten, the
  SVG `font` shorthand resets font variations, and Mermaid labels with numbers
  and hyphens wrap where Merman wraps them.
- A media playback worker that reports frames larger than the session asked
  for now ends that session instead of holding oversized buffers.
- In Kitty graphics, `P=0` means no parent placement, as the protocol says,
  and an animation frame that cannot be stored is refused before Kettle builds
  its canvas.
- iTerm2 inline images (OSC 1337) take the requested `width` and `height` in
  cells, pixels or percent, and `preserveAspectRatio=0` fills the box. They
  were drawn at their own pixel size.
- In Bash, a `bind -x` widget such as fzf's Ctrl-R or Atuin no longer marks a
  command start at the prompt, which left the next command unmarked, and a
  Bash started from inside a widget no longer leaves every command unmarked.
- In Fish, a completion on a multi-line command line keeps its trailing space,
  the completion card reports an empty prefix after a line continuation, and
  the OSC 7 report works without a `hostname` command.
- Mouse reports in DEC mode 1005 encode buttons and coordinates as UTF-8, up
  to column and row 2015.
- In a pane scrolled back into history, the IME composition and candidate
  window follow the cursor's row as shown.
- A press on the shell completion card, including one sent through
  `kettle ctl`, only dismisses it, so it no longer selects text, opens a link
  or reaches the program under it.
- A zoomed pane's title bar takes clicks, and on HiDPI displays a title-bar
  drag starts after the same distance as at 1x.
- After the command palette's list reloads under the selection, Enter runs the
  highlighted row.
- When a program has rewritten its process title, the close question shows
  only its name, not the paths or URLs after it.
- With `custom-url-handler`, at most four handlers run at once; while all four
  are busy, Kettle shows a notice instead of opening the link.
- In Settings, stepping down a value that has an unlimited setting stops at
  its smallest number before unlimited.
- Quick-select labels, pane titles and menu shortcuts are no longer clipped
  when `cell-width` is not 1, the Settings Reset label is no longer cut at
  fractional display scales, and persistent notices scale with the display.
- An image the terminal accepted at the per-image size limit draws instead of
  being refused by the renderer.
- A background GIF frame with a delay of zero or under 20 ms shows for 100 ms,
  as browsers show it, instead of playing about five times too fast.
- The starfield background keeps moving smoothly after Kettle has run for a
  long time.
- On Linux, the quick terminal stays borderless on launch and after a title
  bar style change.
- On Wayland, `toggle_window_visibility` minimizes a focused window.
- On Unix, a relative command such as `scripts/build` runs from the tab's
  working directory. On Windows, command lookup skips directories in `PATH`.
- On Linux, a pasted `file://localhost/` URI becomes an absolute path, a
  pasted file list holds at most 32 paths, and an X11 clipboard that refuses a
  format still pastes its text.
- `kettle --help` says that `--list-keybinds` reads `--config`, else
  `--profile`, else the default config. The man page says the Codex function
  approves `kettle_show` by name and lists the MCP 2026-07-28 revision.
  Getting Started says `Cmd+W` closes the tab on macOS.

### Security

- Updated `serde_json` from `1.0.154` to `1.0.157` (`RUSTSEC-2026-0649`,
  `RUSTSEC-2026-0650`), which validates a `RawValue` read from a map and
  bounds the stack depth when parsing a `Value`.

## [6.0.0] — 2026-12-02

### Added

- Holding Cmd (macOS) or Alt (Linux) fades in tab numbers 1–9 as badges, and
  tabs no longer reserve room for shortcut hints. Hovering a tab shows its
  full title and go-to-tab shortcut; `{n}` in `tab-format` still gives
  permanent numbers.
- On Linux, Kettle draws on the CPU by default and presents through shared
  memory, with no GPU driver in the process. The new `renderer` key (`auto`,
  `cpu`, `gpu`; also in Settings > Graphics) chooses, `auto` keeps the GPU on
  macOS and Windows, and `gpu-force-software = true` selects the CPU on Linux.
  Each renderer falls back to the other if it cannot start, and
  `kettle --gpu-info` reports the choice.
- On Linux and Windows the Menu key opens the terminal menu at the text
  cursor, as in GNOME Terminal. `keybind = menu=unbind` gives the key to the
  program, and any key bound to `open_context_menu` opens the menu at the text
  cursor.
- On Wayland the quick-terminal hotkey is a global shortcut registered through
  the GlobalShortcuts portal (GNOME 48 and later, KDE Plasma), shown and
  changed in Settings > Quick terminal. Without the portal, a desktop shortcut
  that runs `kettle quick-terminal` still works.
- The first plain text drag in each run shows a hint for rectangle selection
  (Alt-drag, Option on macOS) and Shift-click extension.
- Scrolled to the top of a history that has dropped its oldest lines, a pane
  shows **Start of kept history · 10,000 lines**, so the `scrollback` limit is
  visible where you reach it.
- Screen readers hear a polite **Viewing history** status when the focused
  pane scrolls back from live output.
- On Wayland without XWayland, copy and paste of text (OSC 52 included),
  copied files and PNG images work through Kettle's own Wayland connection,
  within a two-second deadline.
- Middle-click paste and selection use PRIMARY natively on Wayland compositors
  with the primary-selection protocol.
- A bell in the pane you are looking at marks the active tab until you answer
  it with a key, paste, click or by moving away. Without a tab strip the
  window title starts with `[!] `. `bell = attention` and `bell = off` do not
  mark it.
- Program notifications (OSC 9, OSC 777, `kettle.notify`) show as a toast in
  the window while Kettle has focus, with Show and ×, and go to the desktop
  only when no Kettle window has focus. Repeats are folded and counted. See
  [Notifications](docs/CONFIG.md#notifications).
- The SSH launcher (Ctrl+Shift+S) also lists the literal `Host` aliases in
  `~/.ssh/config`, read each time it opens and never written; `Include` is not
  followed, and `ssh-config-hosts = false` turns this off. A
  **Connect to "…"** row comes first unless a host matches the typed text
  exactly.
- The SSH launcher can save a typed target as an `ssh-host` line and remove a
  saved host. It never touches `~/.ssh/config`.
- Settings › Appearance has a Minimum contrast row for `minimum-contrast`:
  Off, 3, 4.5 or 7.
- The theme picker shows a sample card of the highlighted theme with its
  contrast, a colour strip on each row, a status line naming the dark and
  light themes, and a Contrast button that steps `minimum-contrast`. It shows
  up to 14 rows.
- The theme picker can set the theme for the appearance you are not in: click
  the other side's name or press Tab, and Enter saves only that side's
  `light-theme` or `dark-theme`.
- A searchable list of keyboard shortcuts opens from Help > Keyboard Shortcuts
  on macOS, the new-tab ▾ menu on Linux and Windows, or the palette's "Show
  keyboard shortcuts". Its action is `show_keybinds` (alias
  `keyboard_shortcuts`), with no default shortcut.
- macOS has a Help menu with Kettle Help, Keyboard Shortcuts and the system's
  menu search, and the new-tab ▾ menu gains Keyboard shortcuts and Help rows.
- The command palette's empty field shows "Type a command…", and the shortcut
  list's "Search keyboard shortcuts…", in the UI language. The key hint gives
  way when both don't fit.
- A Broadcast Input submenu in the macOS Shell menu and the right-click menu
  chooses Off, Panes in This Tab, Panes in This Window or Panes in This Group.
- Settings › Keybinds is an editor: click, Enter or Space to rebind, Backspace
  or Delete to unbind, Reset to defaults with conflict confirmation, and
  search by action, config name, chord or **Unbound**. The macOS menu bar
  follows the changes (#981).
- Search results mark the scrollbar (#979). Finished commands get a 2 px
  exit-status bar in the left gutter and success or failure ticks by the
  scrollbar, with exit codes for screen readers, and a prompt jump briefly
  tints where it lands (#980).
- The command palette understands synonyms such as `shortcuts`, `dark mode`
  and `clear` (#979).
- Changing the font size shows the new size and grid, such as "Font size 14 ·
  80×24", for a moment. `resize-overlay = never` turns it off.
- Vi mode selects lines with `V` and blocks with `Ctrl+v`, as Vim does.
- Session restore brings back recent output with its colours and styles under
  a dated divider and a fresh prompt, even when the shell runs `clear` at
  startup. Sessions settings bound how much is kept (8 MiB of private
  storage), remote output is opt-in, and `restore-scrollback-lines = 0` turns
  it off.
- The command palette has "Rename tab…", and the macOS Window menu has Rename
  Tab…, Move Tab Left, Move Tab Right and Move Tab to New Window.
- When a mouse-reporting program such as Vim or tmux takes a right-click, a
  short notice says to hold Shift to select text or open the menu (not with
  `putty-paste-style`).
- Kettle draws box drawing, block elements, Powerline separators, ◢◣◤◥ and
  braille itself, fitted to each cell, so boxes and tables join without seams.
  `builtin-box-drawing = false`, or Settings > Text / Rendering, keeps the
  font's glyphs.
- Right-to-left text such as Hebrew and Arabic shows in Unicode bidi display
  order on the normal screen, with mirrored brackets and joined Arabic
  letters, while copies, search and the program keep logical order.
  `bidi = false` turns it off.
- Screen readers politely announce new command output and stay quiet for
  full-screen programs.
- Screen readers find each pane's scrollback position as a scroll bar they can
  move.
- Check box and radio rows in the context menu and Preferences reach screen
  readers with their state.
- A zoomed pane keeps its title bar and shows how many panes the zoom hides
  and the key that restores them.
- Config typos and invalid values show a dismissible in-window notice at
  startup and reload, with the file, line, key, nearby setting names and the
  expected type, but not the value. Open Config opens the file.
- GNOME/Wayland windows get a Kettle header bar drawn like GNOME's own, with
  window buttons, New Tab, Find and the main menu (≡); a single tab shows as
  the window title. KDE and X11 keep native frames, and
  `linux-titlebar-style = native` restores the previous header.
- Profiles, saved layouts and the SSH launcher are reachable from the new-tab
  menu, the macOS Shell menu and the command palette.
- `paste-protection` (`auto` by default) asks before a paste with a newline or
  control characters when the program has not turned on bracketed paste;
  `always` asks for every multi-line paste and `off` never asks. Settings >
  Behavior has rows for it and for `osc52` (Clipboard access by programs).
- The Confirm paste dialog says what it found: a bracketed-paste end code,
  line breaks that will arrive as Enter, or control characters, spelled as
  chips such as `ESC` and `^C`. Paste without controls keeps line breaks and
  removes direction overrides such as U+202E. Cancel stays the default, and on
  Linux and Windows each choice has an Alt+letter access key. See [Paste
  protection](docs/CLIPBOARD-AND-PASTE.md#paste-protection).
- A program's clipboard copy (OSC 52) shows a per-pane notice naming the
  foreground program where Kettle can tell, which goes after seven seconds or
  when you type; `osc52-notify = false` turns it off. A refused OSC 52 read or
  write is explained once per pane. See
  [docs/CLIPBOARD-AND-PASTE.md](docs/CLIPBOARD-AND-PASTE.md).
- Links highlight under the pointer and show their destination and open
  gesture in a status pill. Quick-select hints show help and shorter labels
  and are in the Edit and terminal menus; counters such as `158/158` are no
  longer file links.
- Kettle follows the system light or dark appearance by default, with Kettle
  Day and TokyoNight Night, including live changes from the Linux portal.
  Configs with a fixed theme keep their look.
- Kettle Day, the new default light theme, is TokyoNight Day with darker text:
  body text at 7:1 and prompt colours at 4.5:1 or more. `TokyoNight Day` keeps
  upstream's colours.
- A quick terminal slides in from a screen edge with `kettle quick-terminal`,
  an action or `quick-terminal-hotkey` (registered natively on macOS and X11).
  It keeps its tabs while hidden, hides when another app takes focus, respects
  Reduce Motion and has its own Settings group.
- A failed command keeps its pane and output with an exit-code banner along
  the bottom: Enter restarts it with the same command, directory and
  environment, and Escape closes it. `exit-behavior` can also close or hold on
  every exit.
- Screen readers can select and close tabs and use New tab and its menu.
- Bash, Zsh and Fish load shell integration on first launch without editing
  startup files; `shell-integration = off` turns it off.
- SGR 53 overline is drawn, and SGR 55 clears it.
- macOS has a complete menu bar (Kettle, Shell, Edit, View, Window) listing
  every common action with your configured shortcut, in English and Spanish.
- `kettle ctl ui_geometry` reports `typed_echo`, counts for comparing typed
  echo between builds; it never includes text.
- The right-click menu has **Previous Prompt** and **Next Prompt** once shell
  integration has marked a prompt.
- **Select Command Output** selects one finished command's output as whole
  rows: right-click the output, or use the palette's
  **Select output of last command** or the `select_command_output` action (no
  default chord).
- More of Kettle's UI works from the keyboard: menus take Home, End, Page Up
  and Page Down, pickers page, Ctrl+Page Up and Ctrl+Page Down switch Settings
  categories, and vi mode scrolls with Ctrl+U, Ctrl+D, Ctrl+B and Ctrl+F. With
  `vim-menu-nav` (on by default), `q`, `j`/`k` and `g`/`G` work in Settings,
  dialogs and previews.
- More of the window answers the mouse: double-click a tab to rename it or a
  split divider to even out its panes, tab close buttons and middle-click act
  on release, and right-clicking a pane's title bar opens Kettle's menu for
  that pane.

### Changed

- Linux's CPU renderer shows a full-screen 60 fps redraw at about 45 frames a
  second instead of 22, and large output is processed faster with fewer copies
  (#978).
- Text pastes of up to 64 MiB are accepted (was 4 MiB); `paste-max-bytes` sets
  the limit, from 1 KiB to 256 MiB, and a larger paste is refused, never cut
  short. Large pastes reach the program without stalling the window, and
  preparing a paste is about seven times faster. See [Large
  pastes](docs/CLIPBOARD-AND-PASTE.md#large-pastes).
- `ask-before-closing` now defaults to `busy` (**When running**; it was
  `multiple-terminals`): closing asks only when a pane runs a program other
  than an idle shell, and names that program. The new `busy-or-multiple` also
  asks when two or more panes would close, and **Don't ask again** writes
  `ask-before-closing = never`.
- With `macos-titlebar-style = tabs`, macOS draws the `+ ▾` pill with SF
  Symbols and centres the tabs, moving Settings into the ▾ menu. With
  `linux-titlebar-style = tabs`, the GNOME header is 46 px with rounded top
  corners, and two or more tabs add a full-width tab row below it.
- Settings switches are fixed-size symbol switches instead of On/Off text.
  They and `auto` overlay scrollbars ease when they change and snap under
  `reduce-motion` (#980).
- The current search match stays on its text as scrollback grows, and overlays
  such as Settings and the palette take keyboard focus and hide the terminal
  cursor (#979, #980).
- The first window appears sooner, and `kettle --gpu-info` reports the
  adapter's own maximum buffer size.
- Selections are easier to see and read. Selected text keeps 7:1 and the
  selection 3:1 against the background on every theme, with a perimeter where
  the fill alone cannot, and a faint theme selection deepens in its own hue.
  An unfocused window shows a neutral grey selection at 2:1 or more and a
  steady hollow cursor. Translucent windows are measured as shown over the
  desktop, and your own `selection-background` and `selection-foreground` keep
  4.5:1 text with no perimeter.
- Settings is easier to read and point at: hints have more contrast, the
  highlighted row has an edge bar, controls share one height and keep their
  width, rows sit under group headings, and the panel is sized in logical
  pixels, so a 2x display shows as many rows as 1x. A changed setting shows a
  **Reset** button.
- Colour emoji are rasterized at the size their cell draws them, so they are
  sharp and whole and keep a margin from the rows around them.
- Broadcast input outlines every pane it reaches: solid yellow on the sender
  and dashed on receivers, in other windows too for a group. Screen readers
  and `kettle ctl ui_geometry` report each pane's `broadcast` role (`sending`,
  `receiving` or null).
- A pane scrolled into history shows a **↓ N lines** button with the
  `scroll_to_bottom` key (Ctrl+End by default). It acts on release, like a
  native button.
- Text wins over an image when the clipboard holds both, on every platform, so
  spreadsheet cells paste as text. Copied files still come first.
- `paste-files = off` pastes nothing for copied files on every platform,
  instead of their paths or an image.
- macOS adds `Shift+Cmd+]` and `Shift+Cmd+[` for the next and previous tab,
  `Shift+Cmd+W` to close the window and `Cmd+A` to select all. Linux and
  Windows keep their chords.
- The command palette and the theme, layout and SSH pickers open as one
  centred card with the query on top, show up to 12 full rows (14 in the theme
  picker) with a scrollbar thumb, and highlight matched characters. On HiDPI
  displays the palette is as wide in points as at 1x.
- Palette rows can carry a short description, and the palette ranks by the
  best fit of the typed text, commands with a shortcut first among equal
  matches. With nothing typed it lists commands under headings;
  `kettle ctl ui_geometry` leaves headings out of `rows` and adds an `option`
  field. Screen readers hear each command's shortcut in words and, on Linux,
  its place among all results. "About kettle" reads "About Kettle".
- The palette names the broadcast row after the scope it turns on, and a new
  `broadcast_panes_in_tab` action always broadcasts to the focused tab (no
  default chord).
- The profile menu is now New Window with Profile, below New Window in the
  macOS Shell menu.
- Background tabs mark new output with a dot, stopped output with a ring and a
  bell with a drawn bell, at least 3:1 against the tab, and screen readers
  read the state after the name. Vertical tabs keep the old dots.
- The visual bell no longer flashes under `reduce-motion`; the tab's bell mark
  shows instead.
- The scrollbar is easier to find: a faint channel under the thumb, a wider
  bar while scrolled back, and a thumb at least 40 px long and 3:1 against the
  background on every bundled theme.
- `ssh-host` entries whose target starts with `-` or holds whitespace, control
  or bidi characters, or whose name is over 128 bytes or holds control or bidi
  characters, are ignored and reported by `--check-config`. Some names that
  worked before are dropped, and the SSH launcher refuses such a typed target.
- The macOS menu bar follows Mac conventions: one Enter Full Screen item on
  Control-Command-F, Minimize, Zoom and Bring All to Front in Window, Split
  Left and Split Up in Shell, and title-case names. When Command-M and
  Control-Command-F are not bound in Kettle, macOS takes them for the menu.
- Hints and shortcut labels in menus, pickers and tabs reach 7:1 contrast
  where the theme allows (was 4.5:1), Settings control outlines reach 4.5:1,
  and inactive-pane text keeps its contrast with antialiasing.
- On macOS, Kettle waits up to 3 ms to paint a typed echo that the shell
  writes in two parts, as zsh-autosuggestions does, so a half-drawn echo no
  longer flashes. Other keys and pastes paint at once.
- The active tab's bar is thicker and keeps 3:1 against the tab and the strip,
  grey in an unfocused window. Hover shades more lightly, and tab titles stay
  legible over translucent backgrounds.
- Kettle's menus and pickers are rounded panels on a soft shadow with a
  rounded row highlight.
- The terminal's right-click menu puts the actions for what you clicked first,
  offers Find… and Clear Scrollback, enables Copy only with a selection, and
  groups pane, tab, title and appearance commands into submenus. macOS menus
  write shortcuts as ⌘V.
- `font-size` defaults to 14 px on Linux, the BSDs and Windows (was 13); macOS
  keeps 13 px. A fresh window grows to keep about 164×44 cells on a 1080p
  monitor.
- The terminal is inset 12 px from the window edge by default (was 8);
  `window-padding-x` and `window-padding-y` still set it.
- Detected URLs and paths are underlined only while hovered;
  `link-underline = always` brings back the resting line. OSC 8 links keep
  their dotted underline.
- Background opacity works on Linux sessions that cannot blur. There the
  Settings Window blur switch reads **Unavailable**, and changing opacity no
  longer asks for a restart.
- A click in the terminal shows the cursor and restarts its blink, and after a
  key, paste, click or focus the cursor stays visible for a whole blink period
  (1.06 s by default) before blinking.
- Delete or Backspace resets the highlighted setting.
- The focused pane's title is bold as well as highlighted.
- `restore-session` defaults to `auto`: macOS follows "Close windows when
  quitting an application", Linux reopens the previous session and Windows
  opens fresh. `true` and `false` still work.
- Quick-select labels that don't fit before a match go after it.
- Settings can hide or keep the cursor shape in unfocused windows, and cursor
  shape and blink changes apply to running panes.
- `copy-trim-whitespace` (on by default) drops trailing whitespace from each
  copied line; `false` copies exactly what is shown.
- Grapheme clustering is on by default, so joined emoji, skin tones, flags and
  VS16 emoji share cells and draw as one glyph. `grapheme-clustering = false`
  restores the old layout.
- On macOS, top tabs share the title bar by default;
  `macos-titlebar-style = native` restores the separate caption. Tabs keep
  `tab-min-width`, and the bar scrolls when more tabs are open than fit.
- The tab strip appears only with more than one tab by default;
  `tab-bar = always` keeps it.
- The tab strip follows the terminal background and draws the active tab as a
  raised surface and inactive tabs without a fill, with larger +, ▾ and close
  controls. The default `tab-format` is now `{title}`; set
  `tab-format = {n}: {title}` for numbered labels.
- Search shows the current match and total (3/122) and has a Regex toggle.
- `scrollback-bytes` defaults to 64 MB, so the default 10,000-line history
  fits at common widths.
- Scrollback uses far less memory and reflows much faster: older lines are
  stored LZ4-compressed, so 1,000,000 lines take about 15 MiB instead of 2.3
  GiB.
- Settings opens as a centred two-pane window with a category sidebar, a
  search field that finds settings by name, description or key, and a
  description under every setting.
- On macOS, `Cmd+D` splits beside and `Shift+Cmd+D` splits below.
  `Shift+Cmd+D` no longer closes a pane: use `Ctrl+Shift+W`, or
  `keybind = cmd+shift+d=close_pane` for the old chord.
- Reopening Search selects the previous query, so typing replaces it.
- A single-pane tab no longer draws a frame; borders appear once a tab is
  split or broadcasting.
- Right-clicking a tab opens a menu for that tab: Rename, Duplicate, Move
  Left, Move Right, Close and Close Other Tabs.
- `kettle ctl ui_geometry` reports a context menu's `anchor` as what it was
  placed around, not the panel's corner.
- Dependencies are updated, among them `pin-project-lite` 0.2.19 (replacing
  yanked releases), `sysinfo` 0.40.5, `read-fonts` 0.47.0, `merman` 0.9.4,
  `hayro` 0.9.0, `resvg`/`usvg` 0.50.0 and `notify` 9.0.0.

### Security

- Updated `curve25519-dalek` from `5.0.0` to `5.1.0` (`RUSTSEC-2026-0620`),
  fixing an AVX-512 arithmetic bug in the updater's Ed25519 signature check.
- Bracketed paste scrubbing keeps the opening `\x1b[200~` header, and one-line
  paste previews strip C1 controls and bidi formatting (#982).
- Sandboxed Lua (`Safe`, `Restricted`) disables `string.dump` and rejects
  precompiled bytecode (#982).
- Remote session detection rejects empty or leading-dash host, user and
  container names and stops reading options at `--` (#982).
- Animated WebP checks and image scratch buffers are bounded more tightly
  (#982).
- A Kettle built for a Unix other than Linux or macOS refuses to start
  programs, because there it cannot close every file it has open.
- `kettle video-frames` no longer destroys a file that takes the output's name
  while the sheet is written.
- On Linux, Kettle's own D-Bus connections discard messages over 64 KiB
  without buffering them. They now need a session bus on a Unix socket; a
  TCP-only session bus is no longer used.
- On macOS and Windows the clipboard is read on its own thread, so a slow
  clipboard owner can no longer freeze the window. Reads give up after two
  seconds (a macOS paste you asked for waits up to a minute), and Kettle's
  text fields refuse clipboard reads over 4 MiB. Paste, PRIMARY paste and OSC
  52 reads are bounded in size and time on every platform.
- A PNG pasted from the Linux clipboard is read up to 64 MiB and decoded
  within 16,384 pixels a side and 256 MiB. On Wayland it is re-encoded, so the
  temporary file carries none of the source's metadata.
- Notification text is stripped of control and bidi formatting characters, and
  on Linux markup in a body is escaped.
- The SSH launcher runs `ssh -t -- <target>`, so a target can never be read as
  an option. Saved sessions replay their stored command.
- A paste holding a bracketed-paste end marker (`ESC [201~`) asks first even
  under bracketed paste, and the marker is always removed.
- Updated `pulldown-cmark` to 0.13.6, fixing quadratic parsing of nested image
  wikilinks (RUSTSEC-2026-0433, #763), and `async-executor` to 1.14.1,
  replacing a yanked release.
- Updated `webpki-roots` to 1.0.12, dropping the Buypass, Certigna, DigiCert
  Trusted Root G4 and QuoVadis G3 roots Mozilla removed, and `zip` to 9.9.0,
  which checks archive headers more strictly.
- Private files keep their group when replaced atomically, macOS extended ACLs
  are cleared when repairing a private directory, and parent-directory
  components are refused.
- Trusted symlinks and Windows reparse points are resolved one component at a
  time, following a link only inside a trusted directory. Relative dotfile
  links keep loading.
- A failed export check leaves the file in place instead of unlinking a name
  in an untrusted directory, and directory removal stays within its budget.
- Config warnings no longer quote the file: they give the line number and, for
  a known setting, its name. `kettle --check-config` still prints unknown keys
  and rejected values.

### Fixed

- OSC 8 link addresses over 4,096 bytes are dropped, and all addresses share
  an allowance of `scrollback-bytes`, so links can no longer grow memory past
  the scrollback budget.
- A double-click selection no longer rescans the whole scrollback each frame.
  A bracket whose partner is more than 262,144 cells away is selected alone.
- Find reaches old scrollback and finishes its match count much sooner.
- Entering or leaving fullscreen and maximizing no longer show the size chip;
  resizing by hand still does.
- Erases, character edits, `VPA` and line feeds clear a pending wrap as xterm
  does.
- Vi motions `Last`, `FirstOccupied` and `Middle` stay within the grid.
- One wheel notch reaches a mouse-reporting program as one report instead of
  three, and a trackpad sends one per 20 pixels. `scroll-multiplier` still
  sets Kettle's own scrolling.
- Hover, stepper clicks and submenu timing work across Settings, menus and
  overlays. In Settings, the wheel scrolls a long list instead of changing the
  row under the pointer.
- Kitty `a=t` retransmissions keep the existing image until the new one
  decodes (#976, #981).
- Search no longer stalls at 512-match boundaries or combining marks,
  confirmation dialogs and menus cancel IME composition, on Linux a process
  Kettle cannot inspect no longer fails the lookup for other panes,
  `--write-default-config` checks `--profile`, and `kettle.bash` can be
  sourced twice or under `set -e` (#983).
- A one-column symbol such as `⚠` no longer draws over the next cell.
- A one-column grid shows a wide character as blank instead of crashing, and
  narrowing to one column no longer hangs.
- A stopped Kitty animation (`a=a,s=1`) keeps its loop count, so running it
  again plays that many passes instead of looping forever.
- Restored output keeps soft wraps, tab columns, blink, DECSCA protection and
  the colours of wide-character padding, and row backgrounds no longer spread
  across empty space.
- With `restore-scrollback-remote = false`, output from an ended remote
  session is no longer saved once the pane counts as local again.
- Screen readers can highlight and choose picker results and press
  quick-select labels and links, and hear a result's whole name in a narrow
  panel. The palette, pickers, Settings and title editing are modal dialogs,
  the tab list holds only tabs, and the find bar's count is one status.
- Screen readers on Linux and Windows hear Settings switch states and row
  positions ("3 of 12"), the theme picker's footer and "No settings match".
  They reach Settings rows scrolled out of view, and selecting a row no longer
  changes it.
- Screen readers read terminal text word by word and echo typed words.
- The pointer follows what a click would do: an arrow over scrollbars, a text
  cursor in text fields, a hand over a link only when a click opens it, and no
  hover effects through an overlay. New Tab and GNOME's Find button act on
  release, and a mouse-tracking program no longer hears motion over the tab
  bar or another split.
- In Settings, a switch reacts to hover, ← turns it off and → on, and Space or
  Enter no longer steps a number up with no way back. Home, End, Page Up and
  Page Down move through rows, Shift+←/→ changes a number ten steps, and `G`,
  `Ctrl+D` and `Ctrl+U` skip dimmed rows.
- Reset in Settings removes the line from your config instead of writing
  today's default, saves in one step, and reaches the real default font size.
- Settings fixes: the highlighted row is visible in light themes, a search
  titles itself "Search results", Tab leaves a search with no matches, a
  scrolled text field shows no sliver of a letter, a key without a modifier is
  refused in place, the restart note for graphics changes survives reopening,
  the Language row stops repeating its note, and on macOS Keybinds show Cmd
  chords and Cmd+, keeps Settings where it is.
- `tab-min-width` is measured in logical pixels.
- On Windows, Kettle opens its own files when your account has Modify rather
  than Full control over them.
- On Linux, tab, header and pane titles draw emoji in colour and no longer cut
  a flag or joined emoji in half, and a shortened title stays on one line.
- Selections and search matches in right-to-left lines cover every Arabic
  letter, including wide final forms and ﷽.
- On macOS, output a program writes just before it exits is no longer lost, in
  panes and in `kettle exec`, and a program that exits while paused with
  Ctrl+S finishes when output resumes.
- Starting a recording no longer fails as "in use" or "resource temporarily
  unavailable" when a pane opens at the same moment.
- Closing the search bar no longer moves the text.
- The current search match no longer has a line under it, except in themes
  where its colour is too close to the other matches'.
- On Linux machines with about 12 or more processors, ffmpeg again draws video
  posters, frames and HEIC/AVIF photos.
- When a Mermaid diagram in a Codex reply could be read two ways, Kettle asks
  for `/copy` instead of rendering a changed diagram, and `/copy` finds a
  fence tagged `Mermaid` or `MERMAID`.
- Pasting a video or document no longer fails with "Operation not permitted"
  where the filesystem refuses copy-on-write clones.
- The one-character bracketed-paste end marker (U+009B `201~`) is removed in
  every mode, and inside a bracketed paste the signal bytes 0x03, 0x1A, 0x1C
  (and 0x19 on macOS) are dropped.
- In the Confirm paste dialog, `y` under `vim-menu-nav` takes only Paste
  without controls and only when that text cannot run a line, an answer given
  before a program turned bracketed paste off is not used, and Up and Down
  move between stacked buttons.
- Session changes reach disk within 2 seconds, so a crash or power loss no
  longer loses the last `cd`, move or output. An idle Kettle writes nothing.
- `kettle -e`, `kettle -d`, profile windows, `--new-process` launches and a
  second Kettle process no longer copy or replace the saved session; the first
  process started in restore mode owns it.
- `kettle --config FILE` keeps its own session beside `session.json` instead
  of sharing it, so the first `--config` launch after upgrading opens fresh.
- `session.json` and `session.content` are written under one lock, and a save
  that times out on it changes neither file.
- Control-server pointer files no longer pile up: a starting server removes
  stale ones, and quitting on any platform, ⌘Q included, removes the server's
  own files.
- `run_command` output cut at its 512 KiB cap drops trailing spaces, and is
  not reported truncated when only blanks were cut.
- On macOS, title-bar buttons no longer drag the window, and dragging a tab
  reorders or tears it off instead of moving the window.
- The search bar's "No matches", the **↓ N lines** label and the palette's
  matched characters keep 4.5:1 contrast, translucent windows included.
- On macOS, quitting saves the session on the way out and deletes the private
  copies of pasted screenshots and viewed files, waiting at most about 2
  seconds.
- A link's hover underline no longer draws across a selection.
- Double-clicking a URL or path that wraps selects all of it.
- In the theme picker, saving the config while previewing keeps the preview,
  and Esc after a `theme-schedule` switch restores the scheduled side.
- On macOS, AppKit's automatic window tabbing is off, so new Kettle windows no
  longer open as AppKit tabs.
- A screen of characters no installed font covers no longer freezes the
  window.
- The size chip is opaque and readable on every theme.
- Broadcast keystrokes update a pane's accessibility state only after it
  accepts the input.
- Command-status marks follow scrollback and scroll-region changes, and
  media-paste receipts keep their click targets.
- Settings switch labels fit in narrow rows, and tooltips resize with the
  font.
- Profile discovery and launches run off the input thread, and a missing
  cached profile keeps the current one.
- Wayland tab tear-off accounts for the tab strip's offset.
- Variation selectors keep grapheme widths right across streamed input, and
  saving private keyboard modes keeps Backarrow negotiation.
- Combining marks that their font does not position sit on their letter.
- A config notice no longer takes Enter and Escape from the terminal unless a
  screen reader has focused it.
- On GNOME Wayland a window keeps repainting after it enters or leaves
  fullscreen.
- Emoji written with U+FE0F, and on Linux default emoji such as 😀, draw in
  colour.
- With grapheme clustering on, Indic and Thai/Lao spacing marks take two
  cells, VS15 narrows a default emoji to one, and a lone skin-tone modifier
  takes two.
- Programming ligatures and URLs draw every character in grapheme mode.
- A block cursor over a glyph wider than its cell, such as a Nerd Font icon,
  no longer clips it.
- A new window whose shell clears at startup no longer gains a blank line when
  it grows.
- Arch and Homebrew packages ship the renderer license texts, and the man page
  describes macOS self-update.
- Terminal images: only PNG, JPEG and GIF are decoded, Extended XMP and WebP
  payloads are bounded, and running out of graphics memory no longer drops
  control strings or reports the image as corrupt.
- Terminal state: a clipped URL query no longer becomes a file link, widening
  keeps the right prompt row, `VDISCARD` is ordinary input on Linux, and
  output backpressure no longer counts toward the end-of-file deadline.
- Rendering: images are culled by their drawn extent, failed animation frames
  retry, and title bars, counts and Settings categories keep stable widths.
- CLI and control: headless clipboard queries get a reply, a full semantic
  queue fails the run, slow readers are not called stalled, stdin failures
  exit non-zero, and the control endpoint checks directory ancestors,
  ownership and registry bounds.
- `force-no-bell` no longer hides saved bell changes, SSH reconnect is
  withheld when `IdentitiesOnly` cannot be kept, and a macOS update verifies
  the bundle through its staging directory and refuses to delete an unexpected
  displaced bundle.
- Media: delayed video tracks keep their start time, and still-image rotation
  comes from the right stream.
- Vertical tabs stay clear of the status and search bars, a hidden vertical
  bar takes no width, the docking marker follows the last visible tab, tab
  groups no longer collide across windows, and closing a scaled-zoom tab
  restores the font.
- Kitty keyboard mode reports releases for `send_keys`, keypad 5 with Num Lock
  off and Windows AltGr.
- A clicked link is checked against its pane before opening, custom URL
  handlers are bounded, and the file manager's identity is verified.
- Link detection keeps a closing bracket that closes one opened in the link,
  detects uppercase schemes such as `HTTPS://`, and no longer offers text
  after a bare scheme (`see https://...`). Paths with dots (`a..b.pdf`,
  `/tmp/a..`, `%2e`), dotfiles, `www.` in a file name, long extensions and
  quotes are read as written or as a shell reads them.
- Links holding an invisible character, Windows file links ending in a dot or
  a space, and alternate data streams naming a program are refused, and quick
  select copies such a path instead of opening it.
- Session files are checked for trust before restoring commands, and repeated
  restore failures no longer turn off saving.
- Lua finalizers stay under the watchdog, and sandboxed `io.read` can no
  longer block the UI.
- Fish paths keep their backslashes, Windows detects the real default shell,
  and WSL working directories apply to new tabs.
- Settings no longer reports failed edits as applied, and closing a window
  restores an uncommitted theme preview.
- Widening the grid keeps the history origin, height resizes no longer scan
  all scrollback, and erasing half of a wide glyph redraws the other half.
- Shell integration emits command-end and prompt-start markers before the
  prompt draws, PowerShell on Unix reports its hostname, and the Shift-Tab
  binding needs Fish 4 or later.
- Linux self-update refuses to overwrite a file it never installed, and a
  completed update can always be rolled back.
- Agent launch treats a primary group shared with another account as not
  private, Windows control directories get a private ACL, and the Linux media
  worker can change only its own priority.
- Opening Settings no longer waits for GPU detection, a trigger never reruns
  on a match it handled, sessions save at most 16 windows, and screen readers
  get the caret's character boundaries.
- Kitty placement chains deeper than eight are refused, command output capture
  is unavailable after a column reflow instead of copying the wrong rows, a
  failed offscreen screenshot leaves no partial file, and GPU setup tries
  other backends when one device fails.
- A toast you hover or focus shows at full strength and stays at least three
  more seconds.
- On Linux, `reduce-motion = auto` allows motion when the desktop has no
  setting and follows GNOME's animations setting otherwise.
- Reduced motion holds the starfield and animated backgrounds on their current
  frame.
- Hovering the only tab no longer moves its title.
- In the palette and pickers, the pointer selects the row it moves over, and
  the wheel scrolls without moving the selection.
- Vi mode shows a small "Vi mode" chip over blank cells.
- Quick select with nothing to label says "No hints here".
- Context-menu submenus open after a 200 ms rest and stay open while the
  pointer heads for them. Hovering a disabled row keeps the previous
  highlight, leaving the menu clears it, and a menu that doesn't fit below
  opens above.
- In a narrow window, tab titles keep their start and end with an ellipsis.
- The first tooltip waits half a second, a long tab title shows in a tooltip,
  and overflow arrows, toast and notice buttons and media viewer header
  buttons light up under the pointer. Media header buttons have 24×24 point
  targets and tooltips.
- A tab dragged onto a tab-strip overflow arrow scrolls the strip.
- macOS: `kettle --version`, `--help` and `kettle ctl` no longer warn about
  update leftovers; the app and `kettle update` remove bundles that earlier
  updates displaced (#951).
- Linux: an update that would write into a directory its group or other users
  can write stops before downloading and names the `chmod go-w` that fixes it
  (#847).
- Linux: a self-update rollback restores every file it can, `install.sh` can
  install over an unfinished rollback, and a rollback waiting on a permission
  fix no longer breaks every kettle command (#846).

## Older releases

- [5.x](docs/changelog/CHANGELOG-5.x.md)
- [4.x](docs/changelog/CHANGELOG-4.x.md)
- [3.x](docs/changelog/CHANGELOG-3.x.md)
- [2.x](docs/changelog/CHANGELOG-2.x.md)
- [1.x](docs/changelog/CHANGELOG-1.x.md)
- [0.x](docs/changelog/CHANGELOG-0.x.md)
