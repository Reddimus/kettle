# Configuration reference

Locate your configuration file with `kettle --config-path`, or validate your
settings and print resolved defaults with `kettle --check-config`.

Kettle checks `$XDG_CONFIG_HOME/kettle/config` first on every platform, falling
back to `~/.config/kettle/config` on Unix/macOS and `%APPDATA%\kettle\config` on
Windows (ignoring MSYS/WSL `HOME` so desktop and shell launches match). Default
and `--profile` configs require non-world/group-writable parent directories (Kettle
repairs overly permissive Kettle directories before loading) and files that only
you can write (on Linux, a `0664` file created under `umask 002` is accepted when
its group is your single-member private group and no POSIX ACL grants another user
or group write access; otherwise Kettle refuses it with a `chmod go-w` hint).
Configs reload live on save, keeping the previous valid configuration if a reload
fails. On Unix and
macOS the `kettle` folder may be your own symlink into a dotfiles repository, as
GNU Stow or `ln -s` makes it, when the link sits in a folder only you can change
and points straight at a folder of yours, not through another link. Passing
`--config FILE` trusts that explicit path within a 1 MiB regular-file limit.

```mermaid
flowchart TD
    accTitle: Where Kettle's settings come from
    accDescr: Kettle reads one config file over its built-in defaults, applies launch flags last, and rereads the file after each change, keeping the running settings when a reread is refused.
    pick["One file: --config FILE,<br/>else --profile NAME, else the default path"] --> read{"Read the file"}
    read -->|"Read, or missing"| values["File values over built-in defaults<br/>(bad lines skipped and named in a notice)"]
    read -->|"Refused at launch"| defaults["Built-in defaults, with a notice"]
    values --> flags["Launch flags win, such as<br/>--accent, -T, or --agent-server"]
    defaults --> flags
    flags --> running["Running settings"]
    running -->|"Save, Settings change,<br/>Reload config, or profile switch"| reread{"Read the file again"}
    reread -->|"Read, or missing"| values
    reread -->|"Refused: unsafe folder, over 1 MiB,<br/>or not a regular file"| keep["Keep the running settings<br/>and show a notice"]
```

### Syntax

- Write one `key = value` per line (`=` splits key and value; surrounding
  whitespace trims; repeatable keys append).
- Lines starting with `#` are comments (`#` inside a value is literal, so `#rrggbb`
  colors work).
- Hyphens and underscores are interchangeable (`scroll-on-output` equals
  `scroll_on_output`).
- One matched outer quote pair (`"..."` or `'...'`) is stripped; mismatched or
  inner quotes stay intact. Wrap twice to keep literal outer quotes.
- Booleans accept `true`/`yes`/`on`/`1`/`enabled`/`enable`/`y` and
  `false`/`no`/`off`/`0`/`disabled`/`disable`/`n` (case-insensitive). Out-of-range
  numeric values clamp at parse time and flag diagnostics in `--check-config`.

### Colour values

Anywhere a key takes a colour, all of these work:

| Form | Example |
|---|---|
| `#rrggbb` | `#7aa2f7` |
| `#rgb` (each digit doubled) | `#7af` |
| bare hex | `7aa2f7` |
| `0xRRGGBB` | `0x7AA2F7` |
| `rgb:R/G/B` (X11/xterm, 1–4 hex digits per channel) | `rgb:7a/a2/f7` |
| a named colour | `teal`, `orange`, `dodgerblue` |

Names are the 148 CSS Color Level 4 colours — the same list X11's `rgb.txt`
uses — matched case-insensitively, so `DodgerBlue` and `dodgerblue` are the
same. Two are kettle's own long-standing values rather than CSS's, because
configs were written against them: `green` is `#008000` and `gray`/`grey` is
`#bebebe`.

## Keys

| Key | Type | Default | Notes |
|---|---|---|---|
| `theme` | string | `TokyoNight Night` | Any bundled theme (`kettle --list-themes`). A `theme` line without `theme-mode` keeps a fixed theme for compatibility. Picker and Settings picks write here in `explicit` mode; other modes save those picks to the active `light-theme` or `dark-theme` side |
| `language` | `auto`\|`en`\|`es` | `auto` | The language of Kettle's own text: Settings, menus (the macOS menu bar's application menu and the Dock menu among them), prompts, notifications and screen-reader names. `auto` follows the operating system's locale; a Spanish locale of any region selects Spanish, anything else English. Read at startup, so a change applies when Kettle restarts; a config reload keeps the running language. Config keys and values, logs, the CLI (its help, listings, completions and default config, byte for byte) and control-protocol JSON stay English. Spanish uses neutral Latin American; per-message review status is tracked in [`es.review.toml`](../crates/kettle-i18n/locales/es.review.toml) |
| `font-family` | string | `JetBrainsMono Nerd Font` | Bundled; falls back to system fonts |
| `font-family-bold` / `-italic` / `-bold-italic` | string | — | Per-style family overrides (fall back to `font-family`) |
| `font-size` | float | `13` macOS; `14` elsewhere | Logical pixels, `5`–`72`. macOS matches its other terminals at 13. Linux, the BSDs and Windows start larger because their terminals size text in points at 96 DPI (GNOME Terminal's 11 pt is about 14.7 px, Windows Terminal's 12 pt is 16 px). With the bundled font a 14 px cell is 8.4×17.5 px, so a maximized 1366 px wide screen fits 159 columns, and a 1280-logical-pixel display fits 149 (139 at 15 px). Reset font size (`Cmd+0`/`Ctrl+0`) returns to this value |
| `cell-width` / `cell-height` | float 0.5–3.0 | `1.0` | Multiplier applied to measured terminal cell width / height. Values are clamped at parse time and reload live with font metric changes |
| `text-renderer` | enum | `grid` | `grid` \| `legacy`. `grid` pins every glyph to its terminal cell (`col × cell_w`) so fallback-font glyphs, emoji, symbols, and ligatures cannot drift away from selection, cursor, or mouse hit testing. `legacy` restores the older continuous layout for diagnosing renderer regressions; grapheme-mode rows still follow their grid-owned cluster positions. Both modes fit emoji presentation to the cell height and width and draw grapheme-mode ZWJ and skin-tone sequences as one glyph or one replacement |
| `builtin-box-drawing` | bool | `true` | Kettle draws box drawing (U+2500–U+257F), block elements (U+2580–U+259F), the Powerline separators U+E0B0–U+E0BF, the triangles ◢◣◤◥ and braille (U+2800–U+28FF) itself, from each cell's pixel rectangle, instead of taking them from the font. Lines are whole device pixels sized from the font's underline thickness (heavy lines twice that), so they join across cells and rows without seams or brighter overlaps; arcs, diagonals and Powerline curves are antialiased; shades are 25/50/75% coverage, blended like text antialiasing; separators fill the full cell height. They take the cell's text colour, including bold, dim, selection and cursor colours. A cell carrying combining marks, or two columns wide, keeps the font. `false` draws every one of them with the font. Reloads live |
| `background` / `foreground` | color | from theme | Hex/`#rgb`/`rgb:`/X11 name |
| `cursor-color` | color | from theme | The block cursor color. `cursor-bg-color` and `cursor_bg_color` are aliases |
| `cursor-fg-color` | color | from theme | The glyph color under a focused block cursor. The block is filled with `cursor-color` and its glyph is recolored to this value |
| `selection-background` / `selection-foreground` | color | from theme | Theme/default selections keep text at 7:1 in both focus states, with an exposed-edge outline where the fill alone misses 3:1 active / 2:1 inactive separation. Setting either colour explicitly retains the previous 4.5:1 text policy and foreground precedence. `minimum-contrast` applies afterward. See [Selection and history controls](#selection-and-history-controls) |
| `palette` | `N=#RRGGBB` | from theme | Repeatable, `N` = 0..15 |
| `search-foreground` / `search-background` | color | from theme | Current search-match + quick-select highlight. The background defaults to the theme's yellow `palette[3]`. Search text follows the selection contrast rule: a readable explicit foreground has priority, then readable cell ink, then the strongest fallback. Quick-select labels default to the theme background |
| `scrollback` | int / `infinite` | `10000` | Line-count history cap; `0`, `infinite` or `unlimited` = effectively unbounded before the byte cap is applied. Once older lines have been dropped, the top of the history is labelled **Start of kept history** with the number of lines the pane holds |
| `scrollback-bytes` (`scrollback-byte-limit`, `scrollback-memory`) | bytes with optional `K`/`M`/`G`, `KiB`/`MiB`/`GiB`, or `0` | `64000000` | Per-pane scrollback memory budget (64 MB by default; the 10,000-line cap still applies). Includes the active screen, protects visible rows, and trims oldest history by reducing the effective line cap. `0` disables the byte cap and uses `scrollback` only. The budget is an **estimate over the inline grid**: it does not walk each cell's optional heap storage (combining marks, underline color, hyperlink), because that would mean touching every cell on the PTY reader's path. Those are separately bounded — combining marks are capped per cell, and OSC 8 link addresses (at most 4,096 bytes each) get an allowance of their own as large as this budget, after which new links show as plain text that does not open until older ones leave the history — so actual usage exceeds the configured value by a bounded factor rather than an unbounded one. The estimate counts every history line at the pane's full width, while hot history rows store only their cells up to a blank end and older rows move into compressed cold blocks (see [Scrollback row storage](architecture/terminal-core.md#scrollback-row-storage)), so a pane keeps the same number of lines in much less resident memory |
| `window-padding-x` / `window-padding-y` | float | `12` | Inner padding (px), `0` or more |
| `window-width` / `window-height` | int cells | unset | Initial fresh-window terminal grid size. Normal windows request a minimum of 320 × 200 logical pixels, wider for a vertical tab bar. Width is clamped `[20, 400]`, height `[8, 200]`. Unset, a fresh window opens at a `160x45` baseline (about 164 columns at the default font and padding) fitted to 90 % × 85 % of the monitor. On a 1366 px wide laptop that fit leaves about 154 columns at macOS's 13 px font, past the 144 Claude Code's fullscreen diff panel needs to auto-open (see [TERMINAL-CLIENT-COMPATIBILITY.md](TERMINAL-CLIENT-COMPATIBILITY.md#claude-code-diff-panel)); at the 14 px default elsewhere it leaves 143, and the panel opens once the window is maximized (159 columns). A 1280×720 or 1280×800 logical display gets 134 columns fresh and 149 maximized. If only one dimension is set, the other comes from that same `160x45` baseline, and an explicit value is honoured as typed rather than fitted. The font is measured before the window opens, so a set dimension opens at exactly that many cells. An unset dimension keeps the `160x45` baseline's pixel size, converted in logical pixels with an 8×16 px cell at macOS's 13 px font, scaled to about 8.6×17.2 px for the 14 px default elsewhere, so a HiDPI display gets the same grid and the default window (1304×744 px on macOS and 1403×800 px elsewhere, plus any titlebar band) holds about 164x44 cells at the default font and padding. Applied only as the startup seed; restored session geometry and explicit new-window geometry take precedence. For an ~800×600 px window, set `window-width = 98` / `window-height = 35` on macOS, or `92` / `33` at the 14 px default elsewhere (798×602 px before any titlebar band) |
| `window-position-x` / `window-position-y` | int px | unset | Initial fresh-window position in physical pixels. Negative coordinates are valid for monitors left/above the primary display. Applied only as the startup seed; restored sessions and explicit new-window placement take precedence |
| `background-opacity` | float | `0.86` macOS/Windows; `0.99` elsewhere | 0..1. Solid backgrounds request an alpha surface below `1.0`; transparent backgrounds use `background-opacity × background-darkness`; image backgrounds always allow decoded image alpha; starfield stays opaque because its shader covers the surface. macOS and Windows default to visible native material; other targets stay at 99% whether compositor blur is available or not. A lower value applies with or without blur, so GNOME and X11 show the transparency you set. Set this to `1.0` and `window-blur = false` for a fully opaque window. On macOS, the titlebar tab strip is opaque theme chrome; `macos-titlebar-style = native` keeps AppKit's opaque caption following the selected light or dark appearance |
| `window-blur` | bool | `true` | Ask the window system to blur content behind Kettle. macOS keeps material behind the content and an opaque theme-matched titlebar band, follows the selected light or dark appearance, and becomes opaque when Reduce Transparency is enabled. Windows requests the system backdrop and palette-matches its DWM caption. Without that backdrop the window keeps the configured opacity without blur. Other targets default to 99% opacity. Linux enables blur only when the active Wayland compositor advertises KWin's blur protocol. X11 (including KDE Plasma) and other Wayland sessions (including GNOME) keep the configured opacity without blur. Wherever blur is unavailable, Settings says so under the switch. A newly opened window is required when changing from an opaque startup surface |
| `cursor-style` | `block`\|`underline`\|`bar` (`beam`) | `block` | `beam` is an alias for `bar` |
| `cursor-unfocused-style` | `hollow`\|`hidden`\|`unchanged` | `hollow` | Steady cursor in unfocused windows and split panes: hollow block, hidden, or the terminal-selected shape. Respects DEC cursor hiding and cursor colour. Applies live |
| `cursor-style-blink` (`cursor-blink`, `cursor_blink`) | bool | `true` | Cursor blinks while the window is focused. After anything that restarts the blink (typing, a click in the terminal, focus; see `cursor-blink-timeout`) the cursor stays visible for one whole blink period, twice `cursor-blink-interval`, before it first goes dark, so it never disappears half a second after you touch the terminal. The short alias `cursor-blink` is the spelling the right-click Preferences submenu writes back |
| `bell` | `off`\|`visual`\|`attention`\|`both` | `both` | What `BEL` does. `visual`: the pane that rang flashes (unless `reduce-motion` holds motion back), and a bell in the pane you are looking at marks the active tab with a bell until you answer it: the next key, IME commit or paste that pane takes, a click in it, or focus moving to another pane or tab. Switching to another app and back does not clear it. With no tab strip to show it (one tab under `tab-bar = auto` off the macOS and GNOME titlebars, or `tab-bar = off`), the window title starts with `[!] ` (the bell emoji on macOS) instead. `attention`: window attention (taskbar/dock urgency) while the window is unfocused. Bells in background tabs and panes are marked in every mode; see [Notifications](#notifications) |
| `bell-flash-intensity` (`bell_flash_intensity`) | float 0–1 | `0.03` | Peak strength of the visual-bell flash as a step of CIE L\* lightness (a fraction of the 0–100 scale): `0.03` lifts a dark theme's background by 3 L\* and dips a light theme's by 3 L\* on the frame the bell rings, then eases out to nothing over 300 ms. Only the pane that rang flashes, under its text. Defined perceptually rather than as an alpha because the renderer blends in linear light, where one alpha reads very differently per theme (a `0.10` alpha would be a +22 L\* jump on TokyoNight). The most frequent bell in practice is an empty Tab completion, which does not warrant more than a barely-there cue; raise this (`0.06`–`0.10`) for a stronger flash, `1` paints the foreground solid, or set `0` to drop the flash while keeping window attention and the tab/titlebar bell marks. Full-pane flashes are also the part of a terminal most likely to affect a photosensitive user |
| `osc52-notify` | bool | `true` | Announce successful OSC 52 clipboard writes at most once every five seconds per pane. The notice clears after seven seconds, on keyboard input to that pane, or via Dismiss. `false` silences successful-write notices. Blocked reads and writes still notify once per direction per pane. Notices name the foreground program safely without exposing clipboard text. See [OSC 52 clipboard access](CLIPBOARD-AND-PASTE.md#clipboard-access-by-programs-osc-52) |
| `osc52` (`clipboard`) | `off`\|`copy`\|`paste`\|`both` | `copy` | OSC 52 clipboard policy. `copy` allows programs to set the clipboard but **not** read it (a remote read is a clipboard-exfiltration risk); `paste`/`both` enable read. Target `c` uses the regular clipboard; target `p`/`s` uses Linux PRIMARY without cross-target fallback (platforms without a separate selection use their one clipboard). DA1 advertises clipboard extension `52` only when writes are enabled and the platform clipboard is available; live reload updates that advertisement for existing panes. Live in Settings > Behavior > Clipboard access by programs (Off, Copy only, Read only, Copy and read) |
| `macos-option-as-alt` | `none`\|`left`\|`right`\|`both` | `none` | Selects which macOS Option key behaves as terminal Alt **for keys that produce text**. `none` preserves normal macOS composition on both sides, so Option-produced symbols and accented characters reach the PTY without a Meta/ESC prefix. Keys that compose no character — Return, Backspace, Delete, the arrows, Home/End, Page Up/Down, Insert and the F-keys — always carry `Alt` to the PTY, on every setting and from either side, because there is no composition for the policy to protect: `⌥⌫` is `ESC DEL` (readline's `backward-kill-word`), `⌥←`/`⌥→` are word-wise motions, and `⌥↩` is Alt+Return, the newline chord in Codex, Claude Code and zsh's emacs keymap. kitty draws the same line. A selected side uses the unmodified key character and keeps `Alt` for keybinds, legacy xterm encoding, Kitty keyboard encoding, and modifier parameters. Ctrl+Option and Cmd+Option chords keep `Alt` in every mode, matching macOS's suppression of Option composition for those chords — they keep it for keybind matching and Kitty encoding; a Cmd-bearing chord has no legacy PTY encoding and is not written at all (see [`TERMINAL-CLIENT-COMPATIBILITY.md`](TERMINAL-CLIENT-COMPATIBILITY.md)). Applies to existing windows on live reload. The key remains parseable but is reported inert on non-macOS platforms so one shared config works everywhere |
| `modify-other-keys` (`modify_other_keys`) | `auto`\|`always`\|`off` | `auto` | Controls only Kettle's modified-Enter fallback before an application queries or sets a keyboard protocol. `auto` recognizes Codex, Claude Code, Gemini, and OpenCode. On Unix/macOS it requires noncanonical input and a fresh foreground process-group match to either the direct launch identity or the background process snapshot. On Windows it requires a running command with one unambiguous shell-child branch containing a recognized composer, or a direct composer launch; helper forks below that composer are supported. Nested shells, readline/libedit programs, SSH/WSL transports, wrappers, and snapshots without a recognized composer receive plain Enter, preventing the literal `;2;13~` suffix an unsolicited xterm sequence can leave behind. Use `always` for an unrecognized or unobservable client, including one inside SSH/WSL; legacy `enter` is its alias. `off` removes the fallback. All modes still honor application-selected xterm levels and Kitty CSI-u, which take precedence. Reloads live, and GUI, control-plane `send_keys`, and broadcast input evaluate the policy separately for each target pane |
| `keybind-yield` (`keybind_yield`) | `auto`\|`off` | `auto` | Which default chords a program in the pane gets while it owns the keyboard: its screen is the alternate screen or has mouse reporting on, or it negotiated the kitty keyboard protocol or xterm `modifyOtherKeys` while shell integration does not show the shell at its prompt (a fish prompt's own kitty flags do not count). `auto` gives such a program `Shift+Arrow` (split resize) always, so Codex's `Shift+Left` (answer a queued question) and Neovim's `Shift+Arrow` motions work. It also gives it jump to prompt (`Ctrl+Up/Down`, `Cmd+Up/Down` on macOS), scrolling (`Shift+PageUp/PageDown`, `Ctrl+Shift+Up/Down`, `Ctrl+Home/End`), `Shift+Home/End`, tab switching (`Ctrl+PageUp/PageDown`, `Ctrl+Shift+PageUp/PageDown`, `Alt+1`-`9`, and `Cmd+1`-`9` and `Shift+Cmd+]/[` on macOS), but only when Kettle's action would do nothing (no prompt to jump to, nothing to scroll, one tab, no selection to extend) and the view is not scrolled into history. Pane focus (`Ctrl+Shift+N/P`, and `Cmd+Opt+Arrow`/`Ctrl+Cmd+Arrow` on macOS) goes to it the same way when focus has nowhere to go (a zoomed split, one pane, or no pane on that side) and its keyboard protocol sends the chord as itself. Copy, every other chord (among them `Shift+Cmd+W` and `Cmd+A` on macOS), and every chord while broadcast input is on stay Kettle's, as does a chord you bind yourself, even to its default action. `off` keeps every default chord Kettle's, as in 4.8. See [Keys a program shares with Kettle](TERMINAL-CLIENT-COMPATIBILITY.md#keys-a-program-shares-with-kettle) |
| `paste-images` (`paste-image`) | bool | `on` | Turn a clipboard bitmap into an owner-only temporary PNG and paste its quoted path. A bitmap is pasted only when the clipboard offers no file list and no text: text wins on every platform. Kettle keeps at most 64 files and 256 MiB of final PNG data per process, rejects source buffers above 256 MiB, removes partial writes, and deletes successful files at exit. On Linux, on native Wayland and X11 alike, a copied PNG is read up to 64 MiB within two seconds, decoded with limits set before any pixel is allocated (16,384 px a side, 256 MiB) and re-encoded; one that cannot be read or stored pastes nothing and shows a notice. `off` disables bitmap materialization without changing ordinary file paste. See [Clipboard and paste](architecture/clipboard.md#private-clipboard-images-and-video-receipts) for the descriptor, identity, and crash-cleanup model |
| `paste-image-preview` (`paste_image_preview`) | bool | `on` | After the initiating pane accepts its own Kettle-created bitmap path, show a pane-local thumbnail receipt. It expands for four seconds, then contracts until its 30-second lifetime ends. Hover pauses that timer, but a two-minute hard limit always removes the receipt. The newest media paste replaces the previous receipt, and later keyboard, paste, or control input dismisses it because the command line may have changed. The card reports the image dimensions and never claims the client attached or opened it. With the macOS or Linux media worker, click to preview the PNG using `media-open-mode`. Otherwise a click dismisses the receipt. `×` always dismisses it. Both actions leave the command line unchanged. Remote panes warn that the path is local. `off` avoids creating or retaining preview pixels without disabling bitmap-to-path paste. Arbitrary paths are never previewed |
| `paste-files` | bool | `on` | Paste copied files as shell-quoted local paths. WSL panes receive translated `/mnt/…` paths. `off` also suppresses the plain-text copy of the paths that file managers may provide. Drag and drop remains available. Linux limits and text fallback are described in [Clipboard and paste](CLIPBOARD-AND-PASTE.md#linux-and-wayland-limits) |
| `paste-video-preview` (`paste_video_preview`) | bool | `on` | Show the same pane-local receipt for an explicitly copied or dropped video path after that pane accepts the paste. The first video gets a bounded poster; a batch reports its count. On macOS and Linux the poster comes from the sandboxed media worker, through the decoders a shown video uses (AVFoundation on macOS, then your ffmpeg); on Linux, a video no decoder can read falls back to its integrity-checked Freedesktop thumbnail-cache entry, which the worker reads. Windows uses the Shell thumbnail API. Without a poster the receipt keeps its generic one. Kettle itself never decodes video, scans terminal text, or opens a video from the card; clicking its body or `×` only dismisses the receipt. Two background threads feed an eight-job queue. A hidden check validates the file with a two-second deadline and one fresh-child retry after a deadline failure (on macOS and Linux it decodes nothing; on Windows it also asks the Shell for the poster); if a child cannot be reaped, that queue thread retires. One 20-second deadline from the paste bounds the checks and the poster, and pending receipt state expires two seconds after it. Preview eligibility requires a trusted non-link regular file and parent chain. Sources that fail the platform trust checks keep normal path paste but get no receipt; on Unix this includes files writable by another user or a shared group, and hard-linked files. The check holds the source open and revalidates it before it answers (on Windows, around the Shell call); on macOS and Linux a poster is kept only when a second check finds the same file with the same sampled contents. A video is decoded only inside the worker's sandbox; a cached thumbnail is an image, so like any image it renders in the bounded worker even where the sandbox cannot be applied. `off` leaves path paste unchanged and skips poster work |
| `record` | `off`\|`on` | `off` | Arm the session recorder at launch, writing an asciicast trace of the window session. **Off by default.** Recording captures on-screen output verbatim — review a trace before sharing it. `--record PATH` / `--record-dir DIR` / `KETTLE_RECORD*` override this for a single launch. The window title carries `[REC]` while active. See [RECORDING.md](RECORDING.md) |
| `record-dir` | path | `<config-dir>/recordings` | Directory that `record = on` writes per-session traces into (collision-safe `kettle-session-*.cast` files; mode `0600` and directory mode `0700` on Unix, or a protected current-user file DACL on Windows). Ignored when recording is off or an explicit `--record PATH` is given |
| `record-raw-input` | bool | `off` | Capture RAW typed characters (**including passwords**) instead of redacted key tokens while recording. A separate, explicit opt-in from `record`; off by default. The title shows `[REC RAW]` while active |
| `record-max-bytes` | bytes with optional `K`/`M`/`G`, `KiB`/`MiB`/`GiB` | `536870912` (512 MiB) | Largest single cast; the session stops at an event boundary before it and the title shows `[REC LIMIT]`. Minimum `1024`; anything lower (zero included) is rejected rather than read as "unlimited", because a cast that cannot hold its own header would stop the recorder from ever starting |
| `record-max-files` | positive integer | `50` | Kettle-owned casts kept in the managed recording directory; oldest unlocked pruned first |
| `record-max-directory-bytes` | bytes with optional `K`/`M`/`G`, `KiB`/`MiB`/`GiB` | `5368709120` (5 GiB) | Total budget for Kettle-owned casts in that directory, pruned oldest-first. Minimum `1048576` (1 MiB): retention deletes to fit, so a bare `500` meaning 500 MB would wipe the directory, and is rejected instead |
| `tab-bar` | `off`\|`auto`\|`always` | `auto` | Show the tab bar (`always`, `auto` for 2+ tabs while keeping a centered title in macOS/GNOME headers, or `off`) |
| `macos-titlebar-style` | `tabs`\|`native` | `tabs` | macOS only: integrate tabs and joined SF Symbols `+ ▾` into the transparent titlebar (`tabs`) or restore a separate AppKit caption (`native`). See [Platform titlebars](#platform-titlebars) |
| `linux-titlebar-style` | `tabs`\|`native` | `tabs` | Linux Wayland only: draw Kettle's rounded-top GNOME Yaru header (`+ ⌄`, title, Find, `≡`, portal window controls) with a 36 px multi-tab row (`tabs`), or use winit's titleless frame (`native`). See [Platform titlebars](#platform-titlebars) |
| `tab-bar-position` (`tab-position`) | `top`\|`bottom`\|`left`\|`right`\|`hidden` | `top` | Where the tab bar sits. `left`/`right` render a **vertical** tab strip (its width is `tab-bar-width`); when its tabs don't fit the window's height it scrolls with `⌃ ⌄` buttons and the mouse wheel, keeping the active tab in view. `hidden` forces the bar off regardless of `tab-bar` |
| `tab-bar-width` | float 40–600 px | `180` | Width of the vertical tab strip when `tab-bar-position = left`/`right`. Clamped `[40, 600]`; ignored for `top`/`bottom` bars |
| `tab-min-width` | float 40–600 logical px | `120` | Minimum width of a top or bottom tab, in logical pixels (points on macOS), so it is the same size at every display scale. Tabs divide and fill their lane evenly: in the macOS title bar they center inside symmetric end reserves (traffic-light inset and `+ ▾` plus a 24 pt drag lane per side) before falling back to asymmetric drag-lane clearance; in Kettle's two-row GNOME header they divide the full window width evenly across the lower tab row. Once tabs would shrink below this minimum, the bar overflows and (with `scroll-tabbar`) scrolls. In a macOS title bar too narrow for its tabs at the minimum (one tab between the scroll arrows once they overflow), each side drag lane narrows to an 8 logical pixel floor, and only then does a tab narrow. Clamped `[40, 600]` |
| `scroll-tabbar` | bool | `true` | When horizontal tabs would shrink below `tab-min-width`, keep them at that width and scroll the bar with `‹ ›` arrow buttons + the mouse wheel (active tab kept in view). In a title bar `‹` sits at the strip's start and `›` just after the last tab shown, before the drag lane; the arrows, the wheel and a horizontal swipe scroll it one tab at a time without changing the active tab, and a new tab, a tab chosen from the keyboard, a close, a resize or a display-scale change scrolls the active tab back into view. A plain strip scrolls by moving the active tab instead. The arrows light and show the pointing hand under the pointer, and their tooltips say what a press does: Previous Tab and Next Tab with their shortcuts, or Scroll Tabs Left and Right in a title bar. A tab dragged onto an arrow and held there scrolls the strip a tab toward it every 0.4 seconds, so it can be dropped past the tabs shown. `false` lets them keep shrinking to fit instead. A side bar's rows can't shrink, so it always scrolls |
| `unfocused-split-opacity` | float 0.1–1 | `0.7` | Dim level of unfocused split panes |
| `scroll-multiplier` (`mouse-scroll-multiplier`) | float 0.1–50 | `1.0` | Mouse-wheel scroll-speed multiplier (1.0 ≈ 3 lines/notch) for Kettle's own scrollback and for the arrow keys the wheel sends a full-screen program under alternate scroll, such as `less` or `man`. Regardless of the multiplier, a program that reports the mouse, such as Neovim, tmux or htop, gets one wheel report per notch or per 20 physical px of trackpad travel and scrolls by its own setting (Neovim's `mousescroll`). On macOS, a slow click from a classic wheel can send one report even when its delta is smaller than a notch. Pixel deltas on every platform and fractional notch deltas on Linux and Windows accumulate toward whole reports. Scrollback and alternate scroll accumulate fractional lines across events, so small multipliers stay usable |
| `disable-mousewheel-zoom` | bool | `false` | When `true`, Ctrl+wheel does NOT change the font size. Useful for users who accidentally scroll-zoom on a laptop touchpad. The keyboard IncreaseFontSize / DecreaseFontSize / ResetFontSize chords still work |
| `smart-copy` | bool | `true` | `true` preserves the existing clipboard when there is no selection. `false` replaces it with empty text on every Ctrl+Shift+C. This is separate from `copy-on-select`, which controls automatic copying after selection |
| `menu-item` (repeatable, `menu-item = LABEL = CMD`) | string | none | Add a row to the right-click context menu that writes `CMD\n` to the focused pane's PTY when clicked. Repeatable — each `menu-item = …` line appends one row. Use `menu-item = Clear screen = clear`, `menu-item = Open editor = $EDITOR ~/.bashrc`, etc. For richer behavior (Lua callbacks, conditional rows) use `kettle.add_menu_item(label, callback)` from `init.lua` — see [`docs/examples/init.lua`](examples/init.lua) |
| `handle-size` | int -1–50 px | `-1` | Split-divider stroke width. `-1` = use the theme default (1 px). Higher values give a chunkier divider — useful on high-DPI displays where 1 px is hard to see |
| `geometry-hinting` | bool | `false` | When `true`, request an approximate 8×16 logical-pixel resize increment. This is not recomputed from the active font metrics, so it does not guarantee integral terminal rows/columns and does not track font zoom. X11 honors the hint; Wayland support varies by compositor; macOS ignores it, and Kettle does not currently apply a native Windows increment |
| `focus` | `click`\|`sloppy`\|`system` | `click` | Focus-follows-mouse policy. `click` (default) — focus on click. `sloppy` — focus on cursor movement; pane under the cursor becomes focused without clicking. `system` — kettle treats this as `click` (winit doesn't expose the OS-level focus policy, so the OS-managed mode falls back to explicit-click behavior) |
| `minimum-contrast` | float 0–21 | `0.0` | WCAG 2.0 minimum contrast ratio of cell text against its background; `0` = off. `4.5` ≈ WCAG AA, `7.0` ≈ AAA. Foreground is lifted toward white/black as needed. Settings › Appearance and the theme picker's Contrast button step it through Off, 3, 4.5 and 7 |
| `window-title-format` (`title-format`) | string | `{title} — kettle` | OS title template: `{title}` uses the pane title, cwd basename, or `kettle`; `{cwd}` abbreviates home; `{tab}` is 1-based. `{{`/`}}` escape braces. Native titlebars omit Private Use/Nerd Font glyphs; tabs and pane titles retain them |
| `tab-format` (`tab-title-format`) | string | `{title}` | Per-tab label template — placeholders `{n}` (1-based tab index), `{title}` (focused pane title). Horizontal tabs show enabled close buttons on every tab when multiple tabs are open; a single tab shows its close button only on hover. Horizontal tabs keep shortcut chords out of the resting tab title lane, fade in configured `1`–`9` go-to-tab badges over `0`–`255 ms` while holding a go-to-tab modifier (snapping at `255 ms` under `reduce-motion`), and show the full title and shortcut in the hover tooltip when multiple tabs are open (use `{n}` in `tab-format` for inline numbers). Close buttons appear when space permits |
| `scrollbar` | `never`\|`auto`\|`always` | `auto` | Per-pane overlay scrollbar. `auto` shows it whenever the pane has scrollback history: a dim thumb in a faint channel the height of the terminal at rest, easing smoothly (120 ms, or snapping under `reduce-motion`) to a wider, brighter state while scrolled back or while the pointer hovers or drags it. `always` also draws the empty channel with no history, and keeps one width while there is history. Its colours are worked out per theme: the thumb is at least 3:1 against the background at rest and 4.5:1 while scrolled back or under the pointer. Click or drag the thumb to scroll |
| `scrollbar-width` | float 2–40 logical px | `6` | Overlay-thumb width at rest. Kettle scales it for display DPI, widens the bar to at least 10 logical px while scrolled back, hovered or dragged (with `scrollbar = always`, whenever there is history), and keeps a separate invisible hit strip of at least 12 logical px that reaches the pane's edge. The thumb is at least 40 logical px long. Dragging preserves the pointer's position inside the thumb |
| `split-divider-color` | color | theme `palette[8]` | Pane border/divider color for *inactive* panes. While broadcast input is on, a pane that receives it is outlined dashed in the broadcast colour instead; other panes keep this color |
| `focused-split-color` (`split-divider-color-focused`) | color | theme `palette[4]` | Border color for the *focused* pane — the "here am I" accent. Pane borders are drawn only when a tab has more than one pane, or while broadcast input is on. While broadcast input is on, the broadcast outlines take its place (see **Broadcast** under [Keybind grammar](#keybind-grammar)); the configured color is restored when broadcast turns off |
| `cursor-blink-interval` | int ms | `530` | Cursor blink half-period: how long the cursor stays on, and then off, while it blinks. A restart of the blink first holds the cursor visible for two half-periods (1060 ms by default), then the on and off phases alternate. Clamped to `50`-`5000` |
| `cursor-blink-timeout` | int s | `10` | Stop blinking after this many seconds without typing, leaving the cursor visible. Typing, pasting, clicking in the terminal, refocusing, or changing a setting restarts the blink, each time holding the cursor visible for one whole blink period first (see `cursor-blink-interval`), and the cursor stays solid while you drag a selection; output, moving the pointer and scrolling do not, as in kitty and Alacritty. `0` blinks for as long as the window is focused. Clamped to `0`-`3600`. The default matches GTK's cursor blink timeout, which Terminator follows. An idle window that stops drawing lets macOS release the GPU memory it holds while drawing. On macOS an idle window stops drawing its blink sooner, at an on-to-off edge after one quiet half-period (see `macos-cursor-blink-layer`), and the timeout still stops the blink on its visible phase |
| `macos-cursor-blink-layer` | bool | `true` | macOS only. Once a focused window has drawn nothing but its cursor blink for one half-period, the window server blinks the cursor in a Core Animation layer: Kettle presents no frame and does not wake until something else changes, such as typing, output, focus, a resize or a setting, which returns the blink to Kettle. macOS then releases the GPU driver memory a drawing window holds. Each blink looks the same either way. An inverted glyph that overhangs a block cursor in a translucent window, and any failure to set up the layer, keep the redrawn blink. `false` redraws the window at every blink. Applies on live reload. The key is parsed but reported inert on other platforms, so one shared config works everywhere |
| `tab-silence-threshold-ms` (`tab-silence-threshold`) | int ms | `10000` | An inactive tab whose unseen output went quiet for this long transitions from the filled `Output` dot to the `Silent` ring on a top or bottom tab bar (vertical tabs show a dim dot). Clamped `[1000, 600_000]` |
| `command-notify-threshold-ms` (`command-notify-threshold`) | int ms | `5000` | Minimum command duration before Kettle fires a desktop notification when an OSC 133 D (CommandEnd) event arrives **while the window is unfocused**. `0` disables. Requires shell integration because the shell emits the event. Clamped `[0, 86_400_000]` |
| `copy-on-select` | bool | `true` | Copy on mouse release, `Shift+Home`, `Shift+End` or Select All |
| `copy-trim-whitespace` | bool | `true` | Drop trailing whitespace at the end of each copied line, whether the program printed it or it is cell padding. Spaces inside a line are kept. `false` copies the selection exactly as displayed, including rectangular block widths. Applies to manual copy, copy on selection and vi-mode yank; live in Settings |
| `update-policy` | `off`\|`notify`\|`auto` | `auto` | Stable-channel behavior after the first-launch privacy skip: no automatic request, a brief top-center update toast, or an authenticated background install used on the next launch. **`auto` is the default** (kettle keeps itself current, oh-my-zsh style); set `off` to opt out. Official installer ownership is required for installation. See [UPDATES.md](UPDATES.md) |
| `update-check-interval-hours` | int hours | `24` | How often the background check may contact the release feed. Default 24 (daily); floored at 1. `update-policy = off` disables checking regardless |
| `update-check` (`check-for-updates`) | bool | compatibility alias | Legacy setting mapped to `notify` (`true`) or `off` (`false`). `update-policy` wins regardless of line order. `kettle --check-update` always performs a one-shot check |
| `restore-session` (`restore_session`) | `auto`\|`true`\|`false` | `auto` | Reopen the previous session (windows, tabs, splits, working dirs). On macOS, `auto` follows the system setting "Close windows when quitting an application": restore when unchecked. Kettle reads `NSQuitAlwaysKeepsWindows` in the app domain first, then the global domain; an absent value means keep windows. On Linux, `auto` restores, as GNOME's Ptyxis does by default; on Windows it means `false`. `true` always enables restore; `false` opens fresh. Legacy boolean spellings (`on`/`off`, `yes`/`no`, etc.) still work. The session is saved only in restore mode (or with `--restore`), so a fresh window never clobbers a saved layout. Changes are saved within 2 seconds, output that keeps arriving at most every 30 seconds, and nothing while idle. Only one Kettle process restores and saves the session, the first started in restore mode without `--profile`, `--new-process`, `-e`, `-d` or `--layout`; `kettle --config FILE` has a session of that file's own, beside `session.json` under a digest of its path; see [SESSION-RESTORE.md](SESSION-RESTORE.md). `--restore` enables restore for one launch; `--layout NAME` restores a named workspace independently. Recent primary-screen output also survives under the bounded private output settings below; layout recovery prompts and restore limits still apply |
| `restore-scrollback-lines` (`restore_scrollback_lines`) | int 0–10000 | `1000` | Recent primary-screen and scrollback rows saved per pane in restore mode, bounded to 8 MiB across the session. `0` disables output persistence and removes the old content file. Each row is capped at 16 KiB of UTF-8 text and SGR. Oversized numeric values clamp to 10000 and produce a config diagnostic. See [SESSION-RESTORE.md](SESSION-RESTORE.md) |
| `restore-scrollback-remote` (`restore_scrollback_remote`) | bool | `false` | Include detected remote/SSH/container panes in saved output. Off by default because server output may contain sensitive data that should not be copied to local disk without opting in. A pane stays excluded after `ssh` exits until the remote session's rows have left its scrollback. Layout and working-directory restore are unchanged |
| `agent-server` | `off`\|`read-only`\|`full` | `off` | The agent control server mode. **Off by default.** When enabled, kettle starts a local-IPC control server that an AI agent / `kettle ctl` / `kettle mcp` can use to read the screen and drive panes (`read-only` reads / lists / subscribes; `full` also sends text + runs commands). Security: local-only — a Unix domain socket (mode `0600`) or a Windows named pipe (current-user DACL); no TCP. `--agent-server <mode>` is the per-launch override. `agent-server` applies at launch; a reload does not change it. See [docs/AGENT.md](AGENT.md) |
| `agent-display` (alias `agent_display`) | bool | `false` | On macOS and Linux agents can show media on the calling pane's shelf with `show` or `kettle show`. Windows has no media worker. On its own this setting starts the server for display only, refusing reads (`display_only`) and mutations (`read_only`). `agent-server = full` includes display. Enabling previews here or in Settings → Agents applies at once, even to open connections. Disabling takes effect on the next launch. `--agent-display on\|off` overrides this setting for one launch. `--agent-server off` alone also disables display. A reload never overrides either flag. See [AGENT.md](AGENT.md#showing-media) |
| `agent-display-codex` (alias `agent_display_codex`) | bool | `false` | Codex previews: the zsh or fish a new pane starts defines `codex` as the function `kettle agent-setup --print` prints: zsh through a Kettle-owned, read-only `.zshenv` and a borrowed `ZDOTDIR` it puts back, fish through code run after your configuration (`fish -C`). Needs `agent-display`. Your own `codex` function (defined or autoloadable) still wins, and `kettle agent-setup --status` reports it. Aliases are not checked; fish abbreviations do not suppress Kettle's function. Other shells use the printed function; panes already open keep what they started with. See [Wrapping your own claude or codex function](AGENT.md#wrapping-your-own-claude-or-codex-function). |
| `agent-display-agy` (alias `agent_display_agy`) | bool | `false` | agy previews: enables the explicitly installed native display plugin and its visual guidance. Install with `kettle agent-setup --agent agy --install`; start a new agy session afterwards. Explicit artifact fallback requires a signed macOS agy TUI with foreground terminal input. MCP display also supports Linux. Delivery uses the media shelf; native agy hooks cannot print Kettle inline cards. Needs `agent-display`. |
| `add-kettle-to-path` (alias `add_kettle_to_path`) | `auto`\|`off` | `auto` | macOS and Linux: a new pane whose `PATH`, after the configured `env`, has no executable `kettle` gets the running Kettle's folder appended, after every entry, so `kettle show`, `kettle mcp` and `kettle agent-setup` work there; it is never put in front of your commands, and never a translocated copy's folder (run Kettle from `/Applications` first). Only absolute entries are looked in, and an empty `PATH` (which means the working directory) is left as it is. `off` leaves the `PATH` as configured. Panes already open keep theirs. |
| `video-preview-hover` (alias `video_preview_hover`) | bool | `off` | Loop a video's silent preview while the pointer rests on its lane, for at most four seconds, from frames the lane already holds; it never starts decoding. Held back by `reduce-motion`. Applies live. |
| `reduce-motion` (alias `reduce_motion`) | `auto`\|`on`\|`off` | `auto` | Whether Kettle avoids motion it would start on its own: the video hover preview, the visual-bell flash (the bell mark on the tab still shows), the toasts' fade, the quick terminal's slide in and out, the 140 ms open and 110 ms close of the command palette and other pickers, context menus, Settings, the find bar and confirmation dialogs, the 140 ms tab strip reflow when a tab opens or closes, the 140 ms Settings toggle and 120 ms scrollbar ease (all snapping immediately), the 450 ms prompt-jump arrival wash (shown as a static tint instead of fading), and an animated background (a starfield or animated image holds the frame it shows). `auto` follows macOS Reduce Motion, or on Linux the Settings portal's reduced-motion preference and, where the portal has none, GNOME's animations setting (`enable-animations`), read through the portal or, in a GNOME session it does not answer for, with `gsettings`; where the desktop says neither, motion is allowed. `on` always avoids it; `off` never. A preview the user starts plays either way. Applies live. |
| `media-open-mode` (alias `media_open_mode`) | `overlay`\|`lane` | `overlay` | How manual previews open. `overlay` centers within 90% of the owning split without resizing its terminal. Esc or a backdrop click closes it; Pin moves the same preview into a lane. Applies to newly opened previews. |
| `preview-lane-side` (alias `preview_lane_side`) | `bottom`\|`right` | `bottom` | Where new preview lanes open. `bottom` keeps the terminal's columns, `right` keeps its rows. See **Media** under keybind actions for sizing. |
| `agent-display-claude-code` (alias `agent_display_claude_code`) | bool | `false` | Claude Code previews: Claude Code started in a new pane gets Kettle's own plugin (the display server and the hook that prints inline cards) through `CLAUDE_CODE_PLUGIN_DIRS`. Needs `agent-display`. Kettle writes the plugin into its own data directory, checks it before every new pane, and offers nothing while Claude Code's managed policy forbids plugins from the environment; it changes none of Claude Code's settings. On Linux, Kettle also offers a `claude` launch function for cards. Your own `claude` function (defined or autoloadable) still wins, and `kettle agent-setup --status` reports it. Aliases are not checked; fish abbreviations do not suppress Kettle's function. See [Wrapping your own claude or codex function](AGENT.md#wrapping-your-own-claude-or-codex-function). Panes already open keep what they started with. See [Kettle's Claude Code plugin](AGENT.md#kettles-claude-code-plugin) |
| `agent-badge` | string | `"[agent] "` | The per-pane titlebar prefix shown while an agent connection has the pane attached. Set to any glyph you like (`agent-badge = 🤖 `); empty disables it |
| `scroll-on-keystroke` (`scroll-on-input`) | bool | `true` | Jump back to the bottom when the user types while scrolled back |
| `scroll-on-output` | bool | `false` | Jump back to the bottom when new output arrives while scrolled back. Off by default so a chatty background job does not interrupt reading old output |
| `mouse-hide-while-typing` (`mouse-hide`) | bool | `true` | Hide the OS mouse cursor while typing and show it again on mouse movement |
| `word-delimiters` (`selection-word-chars`, `semantic-escape-chars`) | string | engine default | Characters that delimit a word for double-click selection. Leave empty for the engine default. For example, `()[]{}` makes `/` part of a word so paths and URLs select as one unit |
| `font-feature` | string | — | OpenType feature(s), repeatable / comma-list. Forms: `liga`, `+calt`, `-liga`, `liga off`, `ss01`, `cv01=2`, `zero 1`. Applied on top of the ligature toggle |
| `command` / `shell` | string | `$SHELL` on Unix, PowerShell on Windows | Program to launch. Windows tries `pwsh.exe`, then `powershell.exe`, then `%ComSpec%` |
| `ssh-host` | `name=user@host` | — | Repeatable; named target for the `Ctrl+Shift+S` SSH launcher, which can also add and remove these lines (see [SSH launcher](#ssh-launcher)). The name is a label of 1–128 bytes with no `=` and no control or bidi characters; interior spaces are fine. The target is at most 512 bytes, cannot start with `-` and cannot contain whitespace, control or bidi characters; Kettle passes it to `ssh` after `--`. Entries that break these rules are ignored and reported by `--check-config` |
| `ssh-config-hosts` | bool | `true` | The SSH launcher also lists the `Host` aliases in `~/.ssh/config` (`%USERPROFILE%\.ssh\config` on Windows), read each time the launcher opens. See [SSH launcher](#ssh-launcher). `false` stops Kettle reading that file |
| `keybind` | `trigger=action` | built in map | Repeatable |
| `accent-color` | `auto` \| `theme` \| color | **`auto`** | The UI-chrome accent — active-tab strip, focused-pane border, per-pane titlebars, drag ghost, settings/menu highlights. **`auto` (the default) is Peacock behavior, per *window***: each window claims a distinct hue from the theme's accent pool, seeded by the working directory (same project → same starting hue, stable across launches) and live-deduped against every other kettle window — including other kettle processes — so two open windows never share a hue while the pool has a free one. A theme switch keeps each window's pool slot. **`theme`** (also `off`/`none`) opts out: every window uses the theme's signature accent (the default TokyoNight Night's blue `#7aa2f7`, matching the app icon; Catppuccin Mocha instead uses its mauve `#cba6f7`; `palette[4]` for themes without an `accent`). A `#rrggbb`/`#rgb`/`0xRRGGBB`/X11 color pins one color for every window (skips the dedupe). CLI `--accent COLOR` wins over the config. `palette[3]` broadcast yellow and the cursor are not affected by design |
| `status-bar` (`statusbar`) | `off\|top\|bottom` | `off` | Show a thin strip at the configured edge with `HH:MM:SS` in local time, the theme, and the focused pane title. Disabled by default. Aliases: `none` / `false` = off, `on` / `true` = bottom |
| `trigger` | regex \[`:: cmd args`\] | — | Repeatable. Triggers run only while the window is unfocused: a match against any of its panes' output then requests attention. `^` and `$` anchor to each row of output. A 2 second throttle coalesces storms. With ` :: cmd args`, Kettle spawns the argv directly without a shell; `{0}` and `{1}` substitute capture values but cannot add arguments |
| `resize-overlay` (`resize_overlay`) | `always`\|`never`\|`after-first` | `after-first` | Show a centered `cols×rows` chip while resizing, and the new font size with the grid (`Font size 14 · 80×24`) after making the font larger, smaller or resetting it. `after-first` skips the initial window placement and entering or leaving fullscreen or maximized (on macOS, fullscreen only: the green button's zoom still shows the chip); `never` disables both |
| `theme-mode` (`theme_mode`) | `explicit`\|`light`\|`dark`\|`auto` (`system`/`follow-system`) | `auto` (or `explicit` when `theme` is set without a mode) | How the active theme is picked. `explicit` uses `theme`; `light`/`dark` force `light-theme`/`dark-theme`; `auto` follows the OS light/dark preference (XDG Settings portal on Linux, native appearance on macOS/Windows); no preference or unavailable detection selects dark. If `theme-schedule` is set, the schedule owns the switch instead |
| `light-theme` / `dark-theme` | string | `Kettle Day` / `TokyoNight Night` | The two themes `theme-mode` switches between (also swapped by `Action::ToggleLightDark`; lookup is case insensitive). Any bundled theme name (`kettle --list-themes`). Kettle Day is TokyoNight Day with darker text: foreground 7:1 and ANSI colours 1–7 and 9–15 at least 4.5:1 against its background. `TokyoNight Day` itself keeps upstream's colours |
| `theme-schedule` | string | — | Scheduled light/dark switch for `theme-mode = auto`; when present, it takes precedence over OS appearance following. Either two `HH:MM <role>` entries in local time (`role` = `dark`/`light`), comma-separated — e.g. `19:00 dark,07:00 light` — or `auto` (aliases `sunrise/sunset`, `solar`) for sunrise/sunset (needs `theme-schedule-lat`/`-long`) |
| `theme-schedule-lat` / `theme-schedule-long` | float | — | Latitude `[-90, 90]` / longitude `[-180, 180]` for `theme-schedule = auto` sunrise/sunset. Out-of-range values are discarded (the schedule stays unset) |
| `grapheme-clustering` | bool | `true` | Start new terminals with Unicode grapheme cells (mode 2027): joined emoji, skin tones, flags and VS16 sequences share a cluster. Indic spacing vowels and conjuncts, plus Thai/Lao spacing vowels, reserve two cells; a trailing virama stays narrow. Prepend signs, Devanagari caret and the Khmer QAA/BEYYAL singletons contribute one cell each, with a two-cell cluster cap. Registered VS15 text sequences narrow default emoji to one. Unattached skin-tone modifiers occupy two cells. `false` keeps scalar cells. Applications can toggle mode 2027; RIS and DECSTR restore the startup default. Reload affects only terminals created afterwards |
| `bidi` | bool | `true` | Show normal-screen lines in Unicode Bidirectional Algorithm display order with a left-to-right paragraph ("implicit" mode, as in VTE and Konsole). Hebrew and Arabic read right to left, brackets inside them are mirrored, and Arabic letters take their joined forms. Each line is laid out on its own, and bidi control characters are ignored. Stored text, copy, search, the PTY, mouse reports and screen readers stay in logical order. Full-screen programs (the alternate screen) keep logical order, which VTE does not. `false` shows every line in logical order. Reloads live |
| `allow-bold` | bool | `true` | When `false`, suppress the SGR bold attribute. Useful with fonts that have no bold face |
| `bold-is-bright` | bool | `false` | When `true`, bold text using a palette 0–7 color is remapped to the bright 8–15 variant (xterm convention) |
| `clear-select-on-copy` | bool | `false` | When `true`, the selection highlight is cleared right after a copy (some users prefer the selection to disappear once captured) |
| `invert-search` | bool | `false` | Flip the search bar's default step direction: `Enter` searches backward and `Shift+Enter` forward. Previous, Next, `Shift+F3`, and `F3` keep their literal directions |
| `search-wrap` | bool | `true` | Wrap from the last match to the first and back. When `false`, navigation stops at the buffer ends |
| `vim-menu-nav` | bool | `true` | Vim-style navigation in kettle's menus and overlays. Lists without a text field (context menus and submenus, the main menu and new-tab dropdown, Settings rows and search results) take `j`/`k` (wrapping), `g`/`G` and `Ctrl+d`/`Ctrl+u` (half page); in menus `h` = back/close and `l` = drill in/activate, while in Settings `h`/`l` step the highlighted value, `/` focuses search and `q` closes. Confirm dialogs take `y`/`n`, `q` to cancel, `h`/`l` to move focus, `j`/`k` as the arrows, and `g`/`G` and `Ctrl+d`/`Ctrl+u` to scroll a long body. Text-input overlays (the palette, the theme, layout and SSH pickers, and the search bar, where they step through matches) use `Ctrl+j`/`Ctrl+k` (or `Ctrl+n`/`Ctrl+p`) so letters keep typing; in the Settings search field `Ctrl+j`/`Ctrl+n` move into the results. A preview lane holding the keyboard takes `q` to give it back and `g`/`G` for a gallery's first and last page. Menu mnemonics skip the nav letters while enabled. `false` restores plain key navigation: arrows, `Home`/`End`, `Page Up`/`Page Down` and `Tab`/`Shift+Tab` work either way |
| `backspace-binding` | `ascii-del`\|`control-h`\|`escape-sequence`\|`auto` | `ascii-del` | Startup byte(s) the Backspace key sends; an application can override them with DEC mode 67 until terminal reset. `ascii-del` = `0x7f` (the modern default); `control-h` = `0x08` for hosts expecting the old binding |
| `delete-binding` | `ascii-del`\|`control-h`\|`escape-sequence`\|`auto` | `escape-sequence` | Byte(s) the Delete key sends. `escape-sequence` = the standard `CSI 3~` |
| `login-shell` | bool | `false` | Launch the shell a `command` names as a login shell (`-l`). On macOS and Linux your default shell already starts as a login shell, with `-` and its name as `argv[0]`, so it needs no flag; on Windows the default shells (pwsh, powershell, cmd) take no `-l`, so `login-shell` leaves them alone. Ignored for `wsl.exe` (where `-l` means "list distros" — see the WSL note below) |
| `shell-integration` (alias `shell_integration`) | `auto`\|`off` | `auto` | New panes load hooks for the default shell or a bare shell command (Bash, Zsh or Fish on macOS and Linux, [PowerShell on Windows](SHELL-INTEGRATION.md#windows-installer)). User startup runs once before the hooks. Each bootstrap clears its borrowed environment. Bash uses `--posix`/`ENV` and preserves login state. Bash startup-only flags also receive hooks. macOS system Bash 3.2 needs manual setup. Zsh uses a private `ZDOTDIR`. Fish removes its injected `XDG_DATA_DIRS` entry while preserving user edits. Scripts, other arguments, SSH, sudo and other wrappers are left alone. `off` disables automatic hooks. Legacy `on`/`true` and `false` still work. See [manual setup](SHELL-INTEGRATION.md#enabling-it-manually-in-your-shell). |
| `completion-overlay` | `auto`\|`off` | `auto` | Present shell-owned candidates in a detached card aligned with the command's first editable column and never at the cursor. Kettle prefers the lane above the command and flips the card below its final wrapped row when that shows more results. The card stays inside the active pane's terminal grid and never covers the command, pane title, or tab bar. If neither lane fits or the pane is narrower than 20 columns, no card is drawn. Wrapped input falls back to the first grid column. `auto` replaces only stock Fish or PowerShell bindings, never custom bindings, and stays off inside tmux/screen. Bash and Zsh provide cooperative helpers. The shell still owns matching and edits. Changes apply to new shells so an existing wrapper never becomes invisible mid-session |
| `term` | string | `xterm-256color` | The `TERM` value exported to the PTY |
| `colorterm` | string | `truecolor` | The `COLORTERM` value exported to the PTY (advertises 24-bit color) |
| `env` | `KEY=VALUE` | — | Repeatable; exports user environment variables to every spawned pane. Names must use portable env syntax (`[A-Za-z_][A-Za-z0-9_]*`), empty values are allowed, and later duplicates win. Kettle still owns terminal identity vars through `term`, `colorterm`, `TERM_PROGRAM`, and `TERM_PROGRAM_VERSION`, and sets `KETTLE_PANE_ID` and `KETTLE_PID` after these entries so they cannot be overridden; user vars are also appended to `WSLENV` for Windows → WSL launches |

SSH pane titles show the destination after skipping option operands, including
`-p`, `-J`, and `-i` (for example, `ssh -p 2222 alice@server` shows `ssh alice@server`).

### SSH launcher

The SSH launcher (`Ctrl+Shift+S`, or the `ssh` action) lists the `ssh-host`
entries, then the `Host` aliases in `~/.ssh/config` (with the hint
`from ~/.ssh/config`), each best match first. The first row, which Enter
connects to without any navigation, depends on what you typed (trimmed):

- When a row's name or alias equals it, ignoring ASCII case, that host is the
  first row and there is no Connect row.
- Otherwise, when it is a valid target, **Connect to "…"** is the first row and
  is selected, and the fuzzy matches follow it. Typing `prod` while
  `~/.ssh/config` has `prod-db` connects to `prod`; press Down to pick
  `prod-db`.
- Otherwise it is not a valid target (it starts with `-`, or contains
  whitespace, control or bidi characters): only a disabled refusal row shows,
  the fuzzy matches are hidden, and Enter starts nothing. An `ssh-host` name
  with a space, typed in full, is still listed alone as that host.

Enter connects to the selected row as `ssh -t -- <target>`. Tab completes to
the selected host, or from the Connect row to the best match below it.

**Saving and removing hosts.** One action row ends the list when it applies.
The mouse wheel, an Up press from the first row, a hover, and a selection
moved after the list shrank never land on it: press Down to it, or click it.

- **Save "…" as a host…** shows when the typed text is a valid target that no
  `ssh-host` name or target equals, ignoring ASCII case. It asks for a name,
  starting from the target's host (`me@db.example.com:2222` suggests
  `db.example.com`), and adds `ssh-host = NAME=TARGET` to the active config
  file: the `--config` or `--profile` file when one is in use, otherwise the
  default one. A name that already has another target asks first
  (**Replace**, with Cancel as the default) and then rewrites that line in
  place; other lines with the same name are removed. To change a host's
  target, type the new target, choose Save, and give the same name.
- **Remove "…" from Kettle…** shows when the typed text is exactly an
  `ssh-host` name, ignoring ASCII case. It asks first (**Remove**, with Cancel
  as the default), then deletes that name's lines with that target. Kettle
  never writes `~/.ssh/config`, so an imported alias has no Remove row.

Both check that host's own entry in the file as it is when they write. A Save
is refused if the name now has an entry Kettle had not read (for example one
added by hand that has not been reloaded yet), a Replace if the name no longer
has the target the question showed, and a Remove if the name and target are
gone; changes to other lines do not matter. A change to the file made while
the write itself runs is refused too. Nothing is then written, a notification
says so, and the launcher (or, for a plain Save, the name editor) stays on
what you typed with `"…" was not saved` or `"…" was not removed` in the hint
lane; try again once the config has reloaded. The write keeps comments, line
endings and the file's encoding, lands where Kettle reads it in a
Terminator-style file, and keeps a `.bak` of the file as it was before Kettle
first changed it. After a write the launcher reopens, on the saved host after
a save or empty after a removal, with `Saved "…"` or `Removed "…"` in place
of the key hint until you type; screen readers hear it as a polite status.
Any other window's open launcher goes back to its first row, since its list
changed. Logs name the kind of failure only, never a host, a target or a
path.

**What is read.** Only when `ssh-config-hosts` is on (the default), and only
when the launcher opens: `$HOME/.ssh/config`, or `%USERPROFILE%\.ssh\config`
on Windows (a Git Bash `HOME` is ignored there). Kettle never writes that file.
Kettle keeps literal `Host` aliases made of ASCII letters,
digits and `. _ ~ + : -` that do not start with `-`. Patterns (`*`,
`?`, `!`, `,`), quoted names with spaces, aliases containing `@`, and
non-ASCII aliases are skipped. Kettle follows `Include` at file scope, under
`Host *` or under `Match all`. It skips conditional includes. Relative paths
start at the SSH config directory, and `~/` starts at your home directory. An alias equal to an `ssh-host` name or target, ignoring
case, is shown once, as the `ssh-host` row; aliases that differ only in case
are one alias.

**Bounds and permissions.** The launcher follows up to 32 included files,
four levels deep, and scans up to 2,048 directory entries for globs. Across
all files it reads up to 256 KiB, stopping at a complete line. At most 256 aliases
of at most 255 bytes each are kept. The file is opened the way Kettle opens its
own config: a symlinked dotfile is followed only through trusted folders, and
the file is skipped if anyone other than you, root or an administrator can
change it or a folder above it, if it has more than one hard link, or if it is
not a regular file. A skip leaves the imported list empty (configured `ssh-host`
entries stay), shows a diagnostic banner in the launcher, and logs a fixed
reason, never the path or any alias. A missing file is not an error.

**Privacy.** The list of imported aliases is never saved: not to the config, the
session file or the log. While the launcher is open, its rows are visible to
screen readers and to local `kettle ctl` clients through the accessibility
tree, as configured names already are. Connecting is different: the alias you
connect to becomes part of the pane's command (`ssh -t -- <alias>`), which the
session file stores so the tab can be restored, and it appears in the tab title
and the window title, as a typed target always has. Set
`ssh-config-hosts = false` to keep Kettle from reading the file at all.

`kettle --list-ssh-hosts` prints only the `ssh-host` entries in the config; it
never reads `~/.ssh/config`.

### Scrollback search

`Ctrl+Shift+F` opens a responsive search bar at the bottom of the
window. It shows the current match position and exact total beside the query (for example, `3/122`), **No matches** when empty, and **Counting…** while its bounded count scan is incomplete. Its controls are Editor, Previous, Next, Wrap, Case, Regex, Invert, and Close;
`search-wrap`, `search-case-sensitive`, and `invert-search` are also available
in **Settings → Search**. Changes made from either surface persist to the config.

To search other panes, press `Ctrl+Alt+Shift+F` or `Cmd+Shift+F` on macOS
(**Find Across Panes & Tabs**). It carries over the open search bar's text
and looks for it literally in the current window, starting with this pane
and tab. Choose a row and press `Enter` to jump there. If output changes
or a resize makes the match ambiguous, choose again from the refreshed
results. The picker checks recent output (about 2,000 rows per pane, less
for long lines) and lists up to 16 results per pane and 64 overall.
Use the search bar in one pane for older history or a regex.

Patterns use Rust regex syntax through `regex-automata`'s meta engine and are
limited to **4096 UTF-8 bytes**. A pattern that **fails to parse** is retried as
a literal, so searching for `call(x` or a bare `(` finds that text on screen
instead of reporting an error. Regex is on by default; click **Regex** or press
`Alt+R` on Linux and Windows, `Cmd+Alt+R` on macOS
(`toggle_search_regex`, rebindable) to switch to literal text. Hover or focus the
Regex control to see its currently bound shortcut. Windows AltGr composition
continues to type into the query.
This toggle is local to the open window's search and does not change a config key.
In regex mode a pattern that **does** parse keeps regex meaning, so `a|b` and
`^row` work as expected. Literal mode finds punctuation such as `call(x)` and
`arr[0]` exactly. Clicking **Case** cycles Smart, Match and Ignore. Engine construction is bounded to a
**512 KiB NFA**, **256 KiB one-pass state**, **256 KiB hybrid cache**, and
**40 KiB DFA**. A syntactically valid expression that exceeds an applicable
ceiling shows **Pattern too complex**. Kettle asks the engine for its implicit
whole-match capture only (`WhichCaptures::Implicit`); parentheses still group
normally, but subgroup capture values are neither built nor exposed because
search only needs the whole grid span.

Highlights require a consuming match, so zero-width results such as bare `^`,
`$`, or `\b` are suppressed in the engine's single leftmost-first pass. Rust
alternative priority still applies: a nullable alternative that wins with an
empty match can shadow a later consuming alternative at the same position. The
editor supports grapheme-aware selection, caret movement, deletion, Home/End,
platform copy/cut/paste shortcuts, and horizontal scrolling. Control characters
in inserted text are rejected; pasted tabs and newlines normalize to spaces.

Typing scans up to 1000 physical lines around the viewport immediately. If that
bounded pass has no match, a 500 ms idle retry walks the remaining history in
1000-line chunks without blocking the event loop. The 1000-line range is a
navigation bound, not permission for one long synchronous call: exact core
work slices run for about 6 ms of each event-loop turn (at least one) and yield
only between complete hard logical lines. The continuation resumes on a later
turn without showing Results limited. A search through 1,000,000 lines takes
about 200 turns.

Chunk progress is kept while a PTY keeps producing output. Because rows can
shift during that pass, Kettle verifies a non-navigation scan again from a fresh
viewport anchor once output has been quiet for 500 ms, and only then reports a
definitive boundary or miss. If output interrupts an explicit Previous/Next
operation, that operation stays **Results limited** until the user retries it.
Silently starting a quiet retry in the default direction would verify a
different navigation request.

Visible highlighting scans the viewport plus 100 physical lines on each side.
One regex-engine invocation receives at most **64 KiB of UTF-8**. One aggregate
bounded call has the same **64 KiB** text ceiling and may inspect at most
**262,144 terminal cells** across at most **256 complete logical-line
haystacks**. Reaching an aggregate work ceiling produces the exact resumable
yield described above.

A single soft-wrapped logical haystack is separately bounded to **256 physical
rows**, **64 KiB of UTF-8**, and **262,144 inspected cells**. If that capacity
ends inside the logical line, it is an immediate accuracy barrier: Kettle does
not skip the uninspected cells, returns no continuation beyond them, and reports
**Results limited** instead of claiming a definitive first, last, wrap, or
no-match state. One nearby projection retains at most **65,536 match spans**.
Signed grid coordinates keep negative scrollback rows valid. After a typing
pause, a separate scan retains up to 65,536 spans for the exact total and
current match number. The 8 ms turn budget gives navigation three quarters and
counting one quarter. Counting restarts on output, query changes or reflow
and shows **Results limited** if a capacity barrier prevents an exact count.
Navigation and visible highlights keep independent progress. Search state
belongs to the OS window, which remembers the last query per pane.

`Enter` follows the configured default direction and `Shift+Enter` reverses it;
`F3` / `Shift+F3` are always Next / Previous, and so are `Cmd+G` / `Shift+Cmd+G`
(`Ctrl+G` / `Ctrl+Shift+G` on Linux and Windows). Repeating `start_search`
returns to the query and selects it. Clicking a button runs it without taking
focus from the query. A button acts when released over it, so moving off before
releasing cancels, and Space or Enter on a focused toggle or Close acts once
however long it is held. Wrap and Invert keep the current match; Case searches
again from it. `Escape` closes the bar without snapping the viewport away from
the selected result. Search input is Kettle UI chrome and is not sent to tmux,
AstroNvim, Codex CLI, Claude Code CLI, or any other program in the PTY.

The query edits like a native text field: word movement and deletion with
`Option` on macOS or `Ctrl` elsewhere, `Cmd+Left` / `Cmd+Right` and
`Cmd+Backspace` / `Cmd+Delete` for the line ends on macOS, and undo with
`Cmd+Z` / `Shift+Cmd+Z` (`Ctrl+Z` / `Ctrl+Shift+Z` on Linux and Windows).
Typing or holding Backspace undoes in one step. On macOS, `Ctrl+A` / `E` / `B` / `F` /
`D` / `H` work as in its text fields, and `Ctrl+K` deletes to the end when
`vim-menu-nav` is off; with it on (the default), `Ctrl+J` / `K` / `N` / `P`
step through matches. `Shift+Left` / `Shift+Right` and `Shift+Home` /
`Shift+End` select in the query, so the split resize and select-to-top or
bottom bound to them work once the bar closes or a button has focus.

Kettle's other shortcuts keep working while the bar is open: a new tab, font
zoom, tab switching (`Alt+1`…`9` on Linux and Windows), split focus, vertical
split resize, scrolling, and the rest. The bar follows focus to another pane.
Shortcuts that type into the terminal do nothing while the bar is open: `text:`
bindings, `send_newline`, `paste_primary`, and the pane-number inserts. Paste
goes into the query, and Copy takes the query's selection if it has one,
otherwise the text selected in the grid. On Linux and Windows, `Ctrl+Shift+A`
still splits the pane and `Ctrl+Shift+X` toggles zoom.

### Auto light/dark theme switching

With neither `theme` nor `theme-mode` set, Kettle follows the system appearance
using `Kettle Day` for light and `TokyoNight Night` for dark. No preference
or unavailable detection selects the dark side. Kettle Day is a bundled theme
derived from TokyoNight Day: it keeps that theme's background, selection
background and background-tone slots (0 and 8) but darkens its text colours,
selected text included, along their own hue, so body text reaches 7:1 and the
ANSI colours prompts use reach 4.5:1 (WCAG AA). `TokyoNight Day` and every
other bundled theme keep upstream's colours, and `palette = N=#hex` and
`foreground` lines still override any of them. Existing configs that set
`theme` without `theme-mode` keep their fixed theme, including named `palette`
presets. An explicit mode always wins, regardless of line order. An unknown
name in `theme`, `light-theme` or `dark-theme` is ignored, so the earlier theme
choice or the default stays in effect.

![The same cargo test output in TokyoNight Night on a dark background and in Kettle Day on a light background](images/theme-dark-light.png)

*The two defaults: TokyoNight Night for a dark system (left) and Kettle Day for a light one (right).*

Settings → Appearance → Appearance offers **Follow system**, **Light**, **Dark**
and **Fixed theme**, mapped to `theme-mode = auto | light | dark | explicit`.
Fixed theme keeps the palette currently on screen. The theme picker header says
which appearance you are choosing; picks in the picker or Settings save to the
active `light-theme` or `dark-theme` while keeping the mode. A preview's own
lightness does not change the destination. Fixed mode saves picks to `theme`.

Linux reads and subscribes to the XDG Settings portal's
`org.freedesktop.appearance color-scheme` off the UI thread, with bounded calls
and retries. macOS material and titlebar appearance match the active palette,
including a custom light palette chosen for the system's dark side. The native
titlebar strip uses the theme background, independently of wallpaper chrome. Live
changes repaint all windows and update terminal colour-scheme reports.

Set `theme-mode = auto` (or `system` / `follow-system`) to enable following in
an existing fixed-theme config, and optionally customize the pair:

```ini
theme-mode  = auto
light-theme = Kettle Day
dark-theme  = TokyoNight Night
```

Add `theme-schedule` when you want kettle to ignore OS appearance changes and
switch by time. With a schedule, `ToggleLightDark` changes the current theme
until the next scheduled switch and leaves the saved mode alone.

```ini
theme-mode     = auto
light-theme    = Kettle Day
dark-theme     = TokyoNight Night
# dark at 19:00, light at 07:00
theme-schedule = 19:00 dark,07:00 light
```

…or compute sunrise/sunset from your location using the current UTC calendar date:

```ini
theme-mode          = auto
light-theme         = Kettle Day
dark-theme          = TokyoNight Night
theme-schedule      = auto
# e.g. Long Beach, CA
theme-schedule-lat  = 33.77
theme-schedule-long = -118.19
```

### Launching WSL / Ubuntu as your shell (Windows)

On Windows you can point kettle at a WSL distribution instead of
PowerShell or `cmd.exe` by setting `command` to the `wsl.exe` launcher:

```ini
# Open your default WSL distro
command = wsl.exe

# Or pick a specific distro
command = wsl.exe -d Ubuntu

# Start in your Linux home directory (not the Windows cwd)
command = wsl.exe -d Ubuntu --cd ~
```

kettle runs `wsl.exe` over ConPTY just like any other shell, so colors,
resizing, UTF-8, and mouse reporting all work. Run `wsl -l -v` in
PowerShell to see your installed distro names.

> **Note:** `login-shell = true` is ignored for `wsl.exe` — passing `-l`
> to `wsl` means "list distributions", which would exit immediately
> instead of opening a shell. To get a Linux *login* shell, ask for it
> inside the distro: `command = wsl.exe -d Ubuntu -- bash -l`.

### Quick terminal

`kettle quick-terminal` toggles a dedicated borderless window in the running
instance over the private activation channel, or starts Kettle directly in that
window. The first toggle creates it; later toggles reuse its tabs, splits and
running programs. Normal windows keep their own workspace. The action
`toggle_quick_terminal` is also in the command palette, the macOS View menu,
and the keybind map, for example `keybind = ctrl+grave=toggle_quick_terminal`.

| Key | Type | Default | Notes |
|---|---|---|---|
| `quick-terminal-position` | `top` \| `bottom` \| `left` \| `right` \| `center` | `top` | Screen edge, or centered; Wayland delegates placement to the desktop |
| `quick-terminal-size` | integer percent, 1-100 | `40` | Top/bottom use this fraction of screen height and full width; left/right use this fraction of width and full height; center and Wayland use this fraction of both dimensions |
| `quick-terminal-hotkey` | modified key chord, `none` or empty | unset | Use a chord such as `ctrl+grave` or `cmd+escape`. Set `none` or leave the value empty to clear it. In Settings, press Delete or Backspace to clear it or Esc to cancel capture |
| `quick-terminal-animation` | bool | `true` | Slide into view on show and back out on hide, 150 ms each way, unless `reduce-motion` holds motion back (`on`, or the system's Reduce Motion under `auto`; `off` slides either way). A toggle mid-slide turns it around. `false` makes it instant. Kettle does not slide on Wayland |
| `quick-terminal-autohide` | bool | `true` | Hide when another application gains focus. Switching to another Kettle window keeps it visible |

On macOS and X11, each show selects the screen under the pointer (the active
screen on macOS), requests placement above normal windows and focuses the
terminal. Toggling it again hides it and returns focus to the previous app or
Kettle window. Wayland presentation and focus follow the desktop rules below.
When you switch apps yourself, autohide keeps focus in the app you selected. Hidden tabs
and splits keep running; the quick workspace is not saved into normal session
restore. Position and size changes apply on the next show. Hotkey changes
register on reload.

macOS registers global shortcuts through Carbon `RegisterEventHotKey`, without
Accessibility permission. X11 uses passive root-window `XGrabKey` registrations,
including CapsLock and NumLock variants. Windows registers global shortcuts
through Win32 `RegisterHotKey` with `MOD_NOREPEAT` (US virtual-key positions,
matching macOS). An unavailable or already-taken chord
shows a translated notice. macOS excludes the window from its Window menu and
window cycling; Windows skips its taskbar entry and Alt-Tab and X11 requests skip-taskbar
and skip-pager hints.

On **Wayland**, Kettle registers the hotkey with the desktop through the
GlobalShortcuts portal (GNOME 48 and later, KDE Plasma). Choose a chord in
Settings > Quick terminal: the desktop asks once, in its own dialog, to confirm
it and may let you pick a different key. From then on the desktop owns the
shortcut, and the Settings row shows the key it reports, or **Desktop managed**
when it reports none. Change it in the desktop's shortcut settings: on GNOME 50,
Settings > Apps > Kettle > Global Shortcuts; where the desktop supports it,
Enter on the row opens that page. Delete on the row turns the shortcut off.
Changing `quick-terminal-hotkey` afterwards does not move a shortcut the desktop
already holds. If you cancel the desktop's dialog, Kettle does not ask again by
itself; Enter on the row asks again. With several Kettle versions running, one
registers the shortcut and another takes over when it quits. The desktop
identifies Kettle by its `kettle.desktop` entry, which the installers add.

Focus follows the desktop. GNOME passes an activation token with each press,
which Kettle uses to raise and focus the quick terminal. KDE sends none: Kettle
still asks for focus, but the desktop may keep the window behind, and the
Settings row says so.

Wayland lets the desktop place windows. Kettle sizes the quick terminal to the
configured percentage of the screen in both directions (100% maximizes it),
whatever `quick-terminal-position` says; position, stacking, workspaces and any
animation are the desktop's, so Kettle's own slide does not run there. Hiding
minimizes the window, and the desktop chooses what gets focus next.

Without the portal, add a desktop shortcut that runs `kettle quick-terminal`.
Desktop launchers should supply `XDG_ACTIVATION_TOKEN` (for a custom `.desktop`
launcher, set `StartupNotify=true`) so the running instance can take focus.

On **Windows**, OS-reserved chords (such as some `Win+` combinations) and chords
already held by another app show the same translated notice. To launch Kettle
with a shortcut when it is not yet running, create a separate desktop shortcut
that runs `kettle quick-terminal` instead of editing the Start menu shortcut.

### Extended keys

Both kebab-case and underscore spellings are accepted for every key in this
table. For example, `show-titlebar` and `show_titlebar` are equivalent.

| Key | Type | Default | Notes |
|---|---|---|---|
| `window-state` | enum | `normal` | Launch state: `normal` \| `maximise` (`maximize`) \| `fullscreen` \| `hidden`. Honored by winit's `with_maximized` / `with_fullscreen` / `set_visible(false)` |
| `renderer` | enum | `auto` | What draws the frames: `auto` \| `cpu` \| `gpu` (also `automatic`, `software`, `wgpu`). `auto` draws on the CPU on Linux and presents through shared memory (`wl_shm` on Wayland, MIT-SHM on X11), with no GPU driver loaded, and uses the GPU on macOS and Windows. `cpu` asks for the CPU renderer, which exists on Linux only; elsewhere it is logged and the GPU is used. `gpu` uses wgpu with the `gpu-*` keys below, except that on Linux `gpu-force-software = true` selects the CPU renderer. X11 can use PutImage when MIT-SHM is unavailable and the frame fits one server request. If CPU presentation cannot start or recover, Kettle tries wgpu. On Linux, a failed startup with `renderer = gpu` tries the CPU renderer. An explicit wgpu renderer can use a software adapter such as llvmpipe or lavapipe. New windows inherit the running renderer, with a wgpu fallback if their CPU presenter fails. **Applies on next launch** |
| `gpu-power-preference` | enum | `auto` | GPU preference at startup: `auto` (surface/platform preference — **default**) \| `low` (low-power / usually integrated) \| `high` (high-performance / often discrete). Used when no specific GPU is pinned (`gpu-device-id` below). Auto uses deterministic native backend order: DX12 first on Windows, Metal on macOS, Vulkan elsewhere. Explicit `low`/`high` ranks the requested physical GPU class before backend, so a lower-ranked backend cannot make the opposite GPU class win; equal-class ties preserve the platform-preferred adapter. On a dual-GPU laptop `high` may wake the discrete GPU; use it only when you want that render headroom. Also surfaced in Settings → Graphics |
| `gpu-device-id` / `gpu-vendor-id` | hex u32 | `0` / `0` | Pin a *specific* adapter by its PCI device + vendor id (e.g. `0x2191` / `0x10de`). Both ids at `0` plus an empty `gpu-name` means use `gpu-power-preference`. Easiest set via Settings → Graphics → GPU device; detected software adapters with zero PCI ids remain pinnable by `gpu-name`. The resolver falls back to the power-preference policy if the pin is absent (eGPU unplugged, driver swap) so a stale pin never fails startup. **Applies on next launch** |
| `gpu-name` | string | — | Display name of the pinned GPU; also a fallback match if the `(vendor,device)` pair no longer enumerates. Written by the settings picker |
| `gpu-backend` | enum | `auto` | Select the graphics backend independently of a GPU pin: `auto` \| `dx12` \| `vulkan` \| `metal` \| `gl`. `auto` uses DX12 → Vulkan → GL on Windows, Metal first on macOS, and Vulkan → GL elsewhere. An unavailable explicit backend emits a warning and falls back to native order so a portable config still starts. **Applies on next launch** |
| `gpu-force-software` | bool | `false` | Force wgpu's software/fallback adapter (slow; for debugging GPU-driver issues). On Linux it selects the CPU renderer instead (see `renderer`), which is faster than a software GPU adapter and loads no driver. **Applies on next launch.** You rarely need it for resilience: Kettle auto-recovers from a lost graphics device — a driver TDR/reset, a Remote Desktop console↔session transition, or VRAM exhaustion — by rebuilding the renderer on a backoff. Recovery tries another backend on the same GPU, the surface-preferred GPU, another physical hardware GPU, then software rendering, while panes and their PTYs keep running throughout. When recovery lands on software, the window title shows a "software rendering (GPU unavailable)" notice |
| `borderless` | bool | `false` | Hide OS chrome (`winit::WindowAttributes::with_decorations(false)`). Useful for tiling WMs |
| `always-on-top` | bool | `false` | Keep window above others (`winit::Window::set_window_level(AlwaysOnTop)`) |
| `hide-on-lose-focus` | bool | `false` | Quake-style auto-hide. Wayland defers to compositor; Linux X11 + macOS + Windows hide directly |
| `show-titlebar` | bool | `true` | Per-pane titlebar; renders only when a tab has >1 pane (a single-pane tab uses the OS window title instead). Also the grab handle for dragging a pane elsewhere in its tab — with it off, use `move_split:{up,down,left,right}`. A click focuses the pane and a second click renames it; a right-click opens the terminal menu for that pane, and a middle-click only focuses it. No click on a titlebar reaches the program in the pane |
| `title-at-bottom` | bool | `false` | Per-pane titlebar position |
| `title-hide-sizetext` | bool | `false` | Hide the `WxH` size annotation in the titlebar |
| `icon-bell` | bool | `true` | Render a bell glyph in a split pane's titlebar when the pane rang BEL: a pane you were not looking at until you focus it, the focused pane until you answer it (see `bell`) |
| `title-transmit-bg-color` / `-fg-color` | color | `focused-split-color` → window accent / theme `cursor-text` | Focused-pane (broadcast-source) titlebar colors; unset values follow the active theme cascade |
| `title-receive-bg-color` / `-fg-color` | color | window accent / theme `cursor-text` | Titlebar colors of a pane that receives broadcast input; unset values follow the active theme cascade |
| `title-inactive-bg-color` / `-fg-color` | color | theme `palette[8]` / theme foreground | Idle-pane titlebar colors; unset values follow the active theme cascade |
| `background-type` | enum | `solid` | `solid` \| `transparent` \| `image` \| `starfield` (a zero-config procedural starfield that needs no `background-image`; a fixed built-in example whose look is not tunable). Surfaced in Settings → Background. See **[BACKGROUNDS.md](BACKGROUNDS.md)** |
| `background-image` | path | — | Wallpaper image (for `background-type = image`). Supports PNG/JPEG/WebP/BMP/GIF, **animated GIF / APNG / animated WebP** (plays as a moving background — see `background-animation`). Choose a file in Settings → Background or use Shift+Enter to edit the path (`~/` works). Curated sources in **[BACKGROUNDS.md](BACKGROUNDS.md)** |
| `chrome-background` | enum | `theme` | When a wallpaper (`image` or `starfield`) is set, the opaque fill of the window chrome strips (tab bar, status bar) so the background never bleeds through them: `theme` (the theme's chrome color — default) \| `auto` (the background's average color, kept readable under the tab text; black over the starfield) \| `black` \| `white`. Without a wallpaper, strips use a slightly darker theme background instead of the ANSI bright-black colour, in every mode |
| `background-animation` | enum | `always` | How an animated background (a `starfield` or an animated `background-image`) plays: `always` (`on`/`true`, the default; animate even when unfocused, but still freeze when the window is minimized/occluded) \| `when-focused` (`focused`, animate only while focused, zero idle otherwise — battery-friendly) \| `off` (`static`/`false`, freeze on first frame). While `reduce-motion` holds motion back, `always` and `when-focused` hold the frame showing when motion stopped and schedule no frames; `off` still shows the first frame. Surfaced in Settings → Background |
| `background-image-mode` | enum | `stretch_and_fill` | `stretch_and_fill` \| `tile` \| `center` \| `scale` (aspect-preserving fit) |
| `background-image-align-horiz` | enum | `center` | `left` \| `center` \| `right` (applies to `center` + `scale` modes) |
| `background-image-align-vert` | enum | `middle` | `top` \| `middle` \| `bottom` |
| `background-blur` | bool | `false` | CPU-side 3-pass separable box blur at decode (approximates Gaussian) |
| `background-darkness` | float 0..1 | `0.5` | Opacity of the terminal background over a transparent, image, or starfield backdrop. `0.0` is fully see-through; `1.0` hides the backdrop. Only applies when `background-type` is not `solid` |
| `inactive-color-offset` / `inactive-bg-color-offset` | float 0..1 | `1.0` / `1.0` | How far an unfocused pane recedes. Both are read with `unfocused-split-opacity`, and the strongest value wins. Kettle composites one overlay rather than reshaping each glyph |
| `exit-behavior` | `close`\|`close-on-success`\|`hold` | `close-on-success` | Close successful processes; retain failed processes and their output with an exit-code banner along the bottom of the pane, under the output. Enter or Restart runs the original command with its launch directory and environment in the same pane. Escape or Close dismisses the pane; the close chord also works. `close` closes every exit; `hold` retains every exit. Reload applies to future exits |
| `exit-action` | enum | unset | Compatibility policy: explicit `close`, `hold`, or `restart` (same argv and current working directory in a new tab). A command that exited within a second is held, its output showing, and respawned after a wait of 1 s that doubles with each quick exit in a row up to 30 s; closing the held pane cancels the respawn. `exit-behavior` takes precedence when both are present. Duplicate exit notifications are coalesced |
| `broadcast-default` | `all`\|`group`\|`off` | `group` | Scope enabled by the broadcast chord. `group` targets the active tab, `all` targets every pane in the window, and `off` prevents the chord from enabling broadcast. Kettle waits for the chord instead of starting a window in an input-mirroring state |
| `split-to-group` | bool | `false` | A new split joins the broadcast group of the pane it came from, so splitting a grouped pane widens the group instead of quietly dropping out of it |
| `autoclean-groups` | bool | `true` | Forget a broadcast group after its last pane closes. This prevents a stale group target from claiming a later pane that reuses the same name |
| `always-split-with-profile` | bool | `false` | Repeat the parent pane's direct launch command in a new split instead of opening a shell. Ordinary shell panes are cloned either way |
| `force-no-bell` | bool | `false` | Silence every bell path regardless of `bell`: visual flash, window attention, the tab activity mark and the active tab's and window title's bell mark |
| `visible-bell` / `urgent-bell` | bool / bool | `—` | Legacy aliases for the unified `bell` key. Together they map to `both`; individually they map to `visual` or `attention`. An explicit `bell = …` setting wins regardless of file order |
| `log-strip-ansi` | bool | `false` | Strip ANSI escape sequences from the per-pane session log (`Action::ToggleSessionLog`) before writing. `true` → log is plain-text (CSI / OSC / single-char ESC all stripped); `false` → raw stream is preserved (`cat`-replayable in a terminal) |
| `search-case-sensitive` | enum | `smart` | `smart` ignores case until the query contains uppercase. `always` / `sensitive` forces matching case; `never` / `insensitive` always ignores it. `case-sensitive = true/false` remains accepted as an alias |
| `use-custom-url-handler` / `custom-url-handler` | bool / program | `false` / unset | Open links with the configured program. At most four handlers can run at once. When all four are busy, Kettle shows a notice. If the program fails to launch, Kettle tries the system opener |
| `link-single-click` | bool | `false` | Single-click opens URLs (default needs `Ctrl`/`Cmd`+click). Hover shows the destination and the current opening gesture; the pill clears on pointer exit, scrolling, typing or focus loss. The pointer is a hand only while a click would open the link |
| `link-underline` (alias `link_underline`) | `hover`\|`always` | `hover` | When detected URLs and paths are underlined. `hover` draws no line at rest and the solid accent line while the pointer is over the link; `always` also draws a thin, dim line at rest. Explicit OSC 8 links keep their dotted resting line in both modes, since their text need not look like a link. Hover, the destination pill, the opening gesture and quick-select hints are the same in both modes. Applies live |
| `disable-mouse-paste` | bool | `false` | Block middle-click paste |
| `paste-protection` | enum | `auto` | Confirm unbracketed pastes containing line breaks or control characters (`auto`), every multi-line paste (`always`), or never (`off`). Bracketed-paste end markers (`ESC[201~` / `CSI 201~`) always trigger confirmation unless `off`. Live in **Settings → Behavior → Paste protection**. See [Paste protection](CLIPBOARD-AND-PASTE.md#paste-protection) |
| `clipboard-paste-protection` | bool | — | Retired legacy key; accepted and ignored. Use `paste-protection` for the current policy |
| `paste-max-bytes` | bytes with optional `K`/`M`/`G`, `KiB`/`MiB`/`GiB` | `67108864` (64 MiB) | Largest text paste, from `1KiB` to `256MiB`. A larger paste is refused with a notice, never cut short. The paste reaches the program in small writes as fast as it reads them, so a large one does not stall the window, but keys typed meanwhile wait behind it. See [Large pastes](CLIPBOARD-AND-PASTE.md#large-pastes) |
| `putty-paste-style` | bool | `false` | Right-click pastes instead of opening the context menu. By default it uses the same PRIMARY-first source as middle-click paste on Linux and falls back to the regular clipboard on platforms without PRIMARY |
| `putty-paste-style-source-clipboard` | bool | `false` | When `putty-paste-style = true`, source right-click paste from the regular system clipboard instead of Linux PRIMARY |
| `close-button-on-tab` | bool | `true` | Show close buttons on tabs. Horizontal: every tab when multiple tabs are open; only on hover with a single tab, when space permits. Vertical: every tab. A close button, like a middle-click anywhere on a tab, closes its tab on release, so dragging off cancels |
| `new-tab-after-current-tab` | bool | `false` | Insert vs append behavior when creating a new tab |
| `detachable-tabs` | bool | `true` | Allow cross-window tab tear-off / re-dock and the `move_tab_to_new_window` / `move_tab_to_window` actions. `false` keeps in-window tab switching and reordering but disables detach |
| `ask-before-closing` | enum | `busy` | When closing a pane, tab, or window asks first: `busy` (or `running` / `when-running`), `busy-or-multiple`, `multiple-terminals`, `always`, or `never`. `busy` (default) asks when the PTY reports that any pane being closed runs a program other than an idle interactive shell, such as a job started from the shell or a pane started as `vim` or `ssh`; idle shells close without asking, however many panes or tabs close. A pane whose PTY cannot report its foreground job counts as running unless [shell integration](SHELL-INTEGRATION.md) shows its shell idle at a prompt. `busy-or-multiple` also asks when two or more panes would close and any of them is not idle at a [shell-integration](SHELL-INTEGRATION.md) prompt; panes without integration never count as idle for this check. `multiple-terminals` asks only in that multi-pane case. `always` asks on every close unless every pane being closed has exited or is idle at an integrated prompt, and `never` never asks. The titlebar close button and Alt+F4 follow `busy` and `always`; under `busy-or-multiple` they ask only for a one-pane window, and under `multiple-terminals` they never ask. **Don't ask again** in the dialog sets `ask-before-closing = never` when you confirm the close. Editable in **Settings → Behavior → Ask before closing** and **Preferences ▸**. |
| `lua-sandbox` | enum | `safe` | Lua plugin trust level. `restricted` blocks `kettle.send_text` and `kettle.exec_action`. `safe` also removes command and file APIs from the Lua standard library, but a plugin can still run a command by typing it into the pane. `trusted` restores the command and file APIs (`os.execute`, `io.open`, `io.popen`, `loadfile`, `dofile`); the `debug` library and native C-module loading stay unavailable at every level because the VM is always mlua's safe state. Read any plugin before enabling it. See [Lua plugins](PLUGINS.md) |

Close confirmations appear in a centered dialog with Cancel focused. Enter
activates the focused button, Space activates on release, and Esc cancels. Tab,
Shift+Tab, Left, or Right moves focus through the **Don't ask again** checkbox
and the buttons; Up moves from a button to the checkbox and Down returns to
Cancel. Enter or Space on the checkbox toggles it. Clicking outside the dialog
leaves the question open. A button activates when the pointer is released
inside the button where the press began. In short windows, use the wheel,
Page Up/Page Down, or Home/End to scroll the dialog; in a confirmation with
only a row of buttons, Up/Down scroll it too.

The automatically discovered `<config-dir>/init.lua` uses the same trusted
directory and leaf checks as the default config because even `safe` Lua can type
commands into the shell. A dotfile-manager link remains supported only when the
link itself has trusted ownership and one name, and its resolved target passes
the same checks. `--lua-script FILE` is the explicit-path escape hatch for
project or shared scripts; it retains the 4 MiB bounded read and is a deliberate
trust grant, just as `--config FILE` is for configuration.

In `safe` and `restricted` mode, `require` keeps preloaded modules but searches
only absolute `package.path` templates. Imported files must pass the same
directory and leaf checks and the 4 MiB read cap. Relative templates, including
launch-directory discovery, are ignored; use an absolute module path.

`kettle --gpu-info` honors the GPU settings above, including `--config` and
`--profile`, without opening a window. It reports the configured renderer
preference and the backend and adapter selected by a headless wgpu probe,
including whether the probe fell back to a software adapter.
Screenshots honor the loaded configuration through the same policy. The CI
offscreen GPU self-test deliberately uses `Config::default()` so a developer's
machine configuration cannot make the repository gate nondeterministic.

When a fatal GPU error occurs, Kettle writes fault-only recovery records under
`%LOCALAPPDATA%\kettle\diagnostics\` on Windows or
`$XDG_CACHE_HOME/kettle/diagnostics/` (normally
`~/.cache/kettle/diagnostics/`) on Unix. The JSONL schema records Kettle and
adapter versions, fault type, recovery escalation, and outcome. It never records
terminal text, commands, environment variables, or working directories. Each
incident is capped at 256 KiB and the newest ten are retained.

### Extended key status

Kettle accepts several legacy keys so older configuration files do not fail on
unknown names. Some already map to current behavior; others remain parsed but
inert so the compatibility boundary is explicit.

#### Effectively wired — kettle's behavior already matches the documented setting

| Key | Why it's a "no-op" but works |
|---|---|
| `sticky` (X11 _NET_WM_STATE_STICKY) | **macOS is fully wired** — `sticky = true` calls `crates/kettle-ui/src/app/windowing.rs::set_visible_on_all_spaces`, which sets `NSWindowCollectionBehavior::CanJoinAllSpaces \| Stationary` on the underlying NSWindow, pinning the window to every Space. **X11 / Wayland are not wired** — winit 0.30 exposes no portable "stick to all workspaces" API (the X11 `_NET_WM_STATE_STICKY` hint has no winit binding and Wayland has no equivalent), so on those platforms the key is logged (not silently dropped) and `always-on-top` is the closest available cross-platform substitute |

#### Won't implement

| Key | Rationale |
|---|---|
| `cursor-color-default` | Kettle uses one setting: set `cursor-color` to override it or remove the line to return to the theme |
| `http-proxy` | Parsed but not consumed. Update traffic is process-wide and does not inherit a per-profile terminal proxy |
| `audible-bell` | Kettle ships no audio bell; use `bell = visual`, `attention`, or `both` |

#### Genuine future work — parsed for forward-compat

The remaining keys parse cleanly but are not yet wired. A future implementation
moves a key into the main table without changing its parser arm.

| Key | Intended behavior | Why it is future work |
|---|---|---|
| `extra-styling` | Render bold/italic with styled-font features even when palette lacks variants | Render glyph-attribute change |
| `enabled-plugins` | Terminator plugin-enable list | Kettle loads `<config-dir>/init.lua` instead; use `lua-sandbox` to set its trust level |
| `hide-from-taskbar` | Suppress from OS taskbar | winit Windows-only natively; cross-platform requires per-platform extensions |
| `title-font` / `title-use-system-font` / `use-system-font` / `use-theme-colors` | Per-pane titlebar font + theme-color overrides | Multi-cycle per-pane font system |

### Link detection

Kettle underlines the URLs and file paths it finds in a pane's text, and the
underline and the destination pill show exactly what a click opens. Quotes are
read as a shell reads them: a string closes at the next quote of its kind (a
backslash escapes a `"` inside double quotes), whitespace and the separators
`;`, `&`, `|`, `<` and `>` outside strings separate words, and an apostrophe
after a letter or digit (`can't`) opens nothing unless a later `'` closes it as
a shell would (`prefix'a b'`). A path opens only when its word holds no quote
(`src/main.rs`, `--out=/tmp/x.png`, `src/main.rs` in `echo "hello " src/main.rs`,
`/tmp/c.txt` in `key="a/b";other=/tmp/c.txt`); when it is the whole text of a
quoted string (`{"file":"/tmp/c.txt"}`); or when it starts from a root at the
start of a word (`/tmp/x.log` in `/tmp/x.log"`). A closed string glued to more
of its word keeps the word quoted, so nothing opens in
`cat pre"fix"=/tmp/report.pdf`, which a shell reads as `prefix=/tmp/report.pdf`. Inside quoted prose, a path from a root that
ends the string opens too (`"see /tmp/report.pdf"`). Any other piece of a
quoted string, or of a word that holds a quote, is not underlined and quick
select only copies it: `/tmp/report.pdf` in `prefix'docs/a*b=/tmp/report.pdf'`,
`b/notes.txt` in `"a b/notes.txt"`. Text between such an apostrophe and the `'`
that closes it may or may not be quoted, and opens only a path from a root at
the start of a word. A stray quote can shift every string on its line, so a line
where one may have done so is uncertain as a whole: one holding a quote that
never closes, an apostrophe that could close a string (`users'`) with no `'`
closing it, or a string that runs on into more of its word after it closes
(`"a"b`, `"$src"/a.txt`). On such a line only a path from a root at the start of
a word opens, and relative and quoted paths are copied: nothing opens in
`x 'tis A='/tmp/example/a b/notes/my dir.txt'`.

### Selection and history controls

Theme and default selection colours resolve their fill and text together to
keep selected text at **7:1** in focused and unfocused windows, including ANSI,
indexed, truecolour and dim text. The focused fill keeps the theme's hue and
saturation; the unfocused fill is neutral grey and at least 1.3:1 quieter.
A fill aims for 3:1 against the terminal background when focused, and 2:1
when unfocused. If the fill falls short, the outline aims for 3:1 in either
focus state. The outline follows the selected region's exposed
edges, including rectangular selections and reordered text, without boxes
around individual cells or lines between adjacent selected rows.

Setting either `selection-background` or `selection-foreground` explicitly
in user configuration retains the previous selection policy for both colours:
a 4.5:1 text floor, active fill separation of 3:1, and a neutral unfocused fill
aiming for 2:1 while staying 1.3:1 quieter. This applies after theme changes
and to profile colour overrides too. A theme file's selection entries are
theme colours, not explicit user overrides. A readable user
`selection-foreground` takes priority, then readable cell ink; otherwise
Kettle chooses the strongest of the theme selection foreground, theme
foreground, theme background, white and black. An unreadable explicit colour
falls back as before. The optional `minimum-contrast` setting applies after
resolution under both policies; zero does not disable the selection floor.

A selected cell with a program-set background keeps the pane's fill where
it separates sufficiently from that background. Otherwise its fill is
resolved against the cell's background, under the same text policy.
Unfocused splits resolve against their dimmed backgrounds. Text, underlines,
strikeouts and link decorations use the effective fill; links retain their
dotted or solid underline shape but use selected ink at 1 px thickness.
Search highlights retain their existing 4.5:1 text policy independently of
selection: non-current matches use the previous active-fill rule, and the
current match uses its search fill and gives a readable `search-foreground`
first priority.

With `background-opacity` below `1.0`, Kettle measures separation against the
background as it would show over white for a lighter selection, or black for
a darker one. If that backdrop would pass the selection itself, it measures
against the theme background instead. An opaque surface, macOS Reduce
Transparency, the starfield or a covering wallpaper uses the background
colour directly. Selection fills remain opaque, so their text contrast does
not depend on the desktop. Explicit user fills retain the existing
translucency tradeoffs, including stopping short of fill separation to keep
text readable and focus states distinct.

Once per run, the first plain primary-button drag that selects text shows
**Alt-drag: rectangular selection · Shift-click: extend selection**
(**Option-drag** on macOS). The hint stays throughout the drag and for eight
seconds after release, then leaves. Focus loss, a pane switch, a modal,
typing or removing the selection dismisses it permanently for that run.
The selection hint comes first. A hovered link's open gesture follows on the
same line if both fit. Quick-select instructions take priority over both. The
hint reserves no terminal cells or pointer input. A screen reader receives one
polite Status announcement with the full instructions. Copy's accessible
description also includes the selection gestures. English and Spanish use
the same physical modifiers regardless of `macos-option-as-alt`.

The terminal context menu enables **Copy** only when the focused pane has
selected text. After a plain click clears the selection, reopening the menu
focuses its first available action, usually **Paste**.

Copy drops trailing whitespace at the end of each copied line by default.
`copy-trim-whitespace = false` includes every selected cell, trailing spaces
and padding included. Blocks copy one selected column slice per row, separated by
newlines, without joining wrapped rows. Stream selections join soft wraps.
Copy uses a conservative 16 MiB byte budget; a selection that exceeds it
leaves the clipboard unchanged.
See [Selecting and copying text](CLIPBOARD-AND-PASTE.md#selecting-and-copying-text)
for mouse modifiers and copy rules, and [Settings](SETTINGS.md) for live cursor
and copy controls.

A pane scrolled into history shows a bottom-right **↓ 1,234 lines** button.
Click it to return that pane to live output. After the count it shows the key
bound to `scroll_to_bottom` (**Ctrl+End** by default, **⌃End** on macOS). The
key follows a rebind, and is left out when the action is unbound or the pane
is too narrow for both: the count always shows. The button has an outline at
least 3:1 against the terminal, a hover and a pressed state, and acts when the
press is released over it; a release anywhere else, or the pointer leaving the
window, cancels it. In a translucent window the outline keeps 3:1 against
whatever desktop shows through at `background-opacity` 0.86 and above; below
that, on some themes no colour can, and it takes the white or black that
comes closest. A toast, the search bar, a paste receipt or a dialog over the
button takes the pointer, and the button shows no hover there. It disappears at the
bottom and when a pane is too small to fit its count. It remains available
with `scrollbar = never`. Screen readers get it as a button with that key as
its shortcut, and a polite **Viewing history** status when the focused pane
leaves live output. Orca on GNOME speaks the status once each time the pane
leaves live output, not again as it scrolls further; VoiceOver and Narrator
are not yet checked.

Scrolled to the very top of a history that has lost its oldest lines, a pane
shows **Start of kept history · 10,000 lines** at its top right: where the
history Kettle still holds begins, and how many lines that is. The lines are
gone because `scrollback` or `scrollback-bytes` dropped them, or because the
history was cleared; the count is what the pane holds now, which is the
history limit once that limit is what drops lines: `scrollback`, or in a pane
wide enough for `scrollback-bytes` to bind first, fewer lines. A pane too narrow for
the count shows the label alone, and a pane with nothing dropped, or back at
its live output, shows none.
The scrollbar keeps its configured width at rest and grows to at least 10
logical pixels while the pane is scrolled back or the pointer hovers or drags
it, in a channel as wide as the thumb; with `scrollbar = always` it keeps that
width whenever there is history. Its thumb is at least 40 logical pixels long,
and its hit strip is at least 12 logical pixels wide and reaches the pane's
edge. Over that strip, and while dragging the bar, the pointer is the arrow
rather than the text cursor, except where a program using the mouse takes the
click. All sizes scale with display DPI. The bar is painted solid only when, at
its widest and with its 2-pixel edge, it fits in `window-padding-x` and the
window is opaque (`background-opacity = 1`). Otherwise it is translucent, at
most 90% cover, so text under it stays visible; it still shows in the same
colours over the background. Command ticks on the bar are painted the same
way. In a pane narrower than the bar, the bar narrows to fit.


## Notifications

A program can ask for a notification with OSC 9 (`printf '\e]9;Build finished\a'`)
or OSC 777 (`printf '\e]777;notify;Title;Body\a'`), and a Lua script with
`kettle.notify(title, body)`. Where it shows depends on where you are:

- **A Kettle window has focus**: a toast at the top of that window, under
  the tab strip, names the tab it came from ("build: Build finished"). No
  desktop notification is sent, on any platform. If it came from another
  tab, pane or window, **Show** goes there; clicking the toast does too.
  × or Escape dismisses it, and Escape still reaches the program, so it never
  costs you a keystroke in vim or the shell. It stays for 7 seconds of time
  you can see it, not counting time the window is in the background, behind
  a dialog or under the pointer, and fades out only when motion is allowed.
  Under the pointer or assistive focus it shows at full strength, even if
  it had begun to fade, and afterwards it stays at least 3 more seconds.
  Screen readers announce it politely. With assistive focus on its Show or
  Dismiss button, Enter, Space, Tab and Escape answer the toast. Show and ×
  light up under the pointer, as a dialog's buttons do, and so does the rest
  of the toast, which a click answers as Show does.
- **No Kettle window has focus**: a desktop notification, as before, and
  the window asks for attention. If the desktop refuses it or the delivery
  fails (a D-Bus error on Linux, a toast error on Windows), the toast is
  shown in its window when you return to it. macOS does not report a
  notification the system hid, so there that cannot be detected yet.

One toast shows at a time and three wait behind it. The same message from
the same pane within five seconds is counted on its toast (`×3`) rather
than shown or sent again, and a pane's messages less than two seconds
apart are folded into one, its newest, shown when the two seconds are up
with a count of the others ("2 more notifications"); this applies to desktop
notifications too, so a flood never fills the desktop queue. When more wait
than fit, the oldest waiting one is dropped and counted on the toast on
screen, never that toast itself.

Notification text is terminal output and is treated as such: control and
Unicode bidi formatting characters are removed, whitespace runs collapse,
and it is shortened to fit three lines. It is never written to a log or
saved. On Linux, markup in a body is escaped before it reaches a
notification server that would render it. Kettle's own messages (a failed
paste, a config problem, a long command finishing) still go to the desktop.

## Editing the config from inside kettle (Preferences submenu)

Right-click → **Preferences ▸** changes six common settings at runtime. Its
`Advanced…` row opens the config file with the operating system's default app
for everything else:

| Submenu row | Config key written |
|---|---|
| Scrollbar (radio: always/auto/hidden) | `scrollbar` |
| Cursor blink (✓) | `cursor-blink` |
| Copy on select (✓) | `copy-on-select` |
| Bell (radio: off/visual/attention/both) | `bell` |
| Mouse-hide while typing (✓) | `mouse-hide-while-typing` |
| Confirm close (radio: always/when running/running or multiple/multiple terminals/never) | `ask-before-closing` |
| Font size + / − | (live-only; `font-size` not auto-persisted yet) |
| Advanced… | opens the active configuration file (`--config FILE` or `--profile NAME`), falling back to the platform default resolved by `kettle --config-path`, with the default app |

Each click both mutates the running `Config` (the change takes effect
immediately) and atomically rewrites the matching line in the config file via
the `kettle_config::persist_config_toggle` helper. Non-target comments, blank
lines, and key order are preserved; the targeted line is replaced (and
duplicate assignments for that key are collapsed), or appended if it does not
exist. The writer preserves the file's existing LF/CRLF convention, UTF-8 BOM
or UTF-16 encoding, and Unix permissions. If the OS refuses to keep the original
group with `EPERM`, the replacement uses its own group, keeps the owner's
read, write, and execute bits, clears special mode bits, and grants the group
and other classes only the permissions both originally had. A symlinked config
is resolved once and its regular target is replaced, leaving the dotfile-manager
link intact.

The complete read, validation, backup, and replacement transaction holds a
per-target advisory lock, which serializes Kettle's own writers. Immediately
before staging, Kettle compares the current bytes with those originally read
and refuses an external change observed by that comparison. An editor that does
not honor the lock can still race after the comparison; portable filesystems do
not provide a content-based compare-and-swap. Files over 1 MiB, non-regular
targets, and an in-app edit that introduces additional config diagnostics are
refused; unrelated diagnostics already present in the hand-edited file do not
block a valid preference change. The first successful in-app edit creates an exact,
encoding-preserving `<resolved-config>.bak` if it does not already exist (the
default path is `~/.config/kettle/config.bak`); later edits never replace that
snapshot.

## Keybind grammar

`trigger` = `+`-joined modifiers and one key. Recognized modifier names:

- `shift`
- `ctrl` / `control` / `ctl` / `primary` — `primary` is GTK's portable
  spelling and appears in Terminator configs. It means Control on the desktops
  Terminator runs on, so kettle reads it as Control everywhere rather than
  moving the binding to a different key on one platform
- `alt` / `opt` / `option`
- `super` / `cmd` / `command` / `win` / `windows` / `meta` / `logo` —
  all aliases for the same Super-key bit, so a chord copied from a
  macOS / Windows / Linux config works without renaming.

Keys: any single printable character is a valid key — letters `a`..`z`,
**digits** `0`..`9` (e.g. `alt+1`..`alt+9` for `goto_tab:N`), and **punctuation**
(e.g. `ctrl+,` for `open_settings`). Plus the named keys: `f1`..`f12`,
`up`/`down`/`left`/`right`, `page_up`/`page_down` (aliases `pageup`/`pagedown`,
`prior`/`next`), `home`/`end`, `enter` (alias `return`), `tab`,
`escape` (alias `esc`), `backspace` (alias `bs`), `delete` (alias `del`),
`menu` (aliases `context_menu`, `contextmenu`, `apps`: the Menu key beside the right Ctrl
on PC keyboards; macOS never reports it), and the symbolic
names `plus`/`minus`/`equal` for `+`/`-`/`=`.

GTK's accelerator syntax works too, unchanged from a Terminator config:
`<Primary><Shift>t` is the same binding as `ctrl+shift+t`.
A symbol binding such as `<Control>plus` also matches the Shift needed to
produce `+` on the active layout. An explicit Shift chord takes precedence;
Shift on letters or on a symbol the layout produces without Shift remains
distinct. This needs the native event's unmodified layout character.

A typo'd modifier (`cttrl+t`, `supre+t`) is rejected outright and
flagged by `kettle --check-config` — it doesn't silently degrade
into a bare-key binding.

`action` is one of:

**Tabs**: `new_tab`, `close_tab`, `next_tab` (`Ctrl+PageDown`, and
`Shift+Cmd+]` on macOS), `previous_tab` (`Ctrl+PageUp`, and `Shift+Cmd+[`
on macOS), `move_tab_left`, `move_tab_right`, `goto_tab:N` (1-based, N is the tab
number — `goto_tab:1` is the first tab), `new_tab_shell_N` (1-based —
open the Nth entry of the new-tab `▾` dropdown; `Ctrl+Shift+1..9` by
default), `undo_close_tab` (also
`reopen_tab` / `restore_tab` — restore the most recently-closed tab
from a bounded LIFO ring of 10), `duplicate_tab` (clone the focused
pane's argv + cwd into a new tab — `ssh prod` clones to a second
`ssh prod`).

**Splits**: `new_split:right` (also `split_right` / `split_vert`),
`new_split:down` (also `split_down` / `split_horiz`), `new_split:left`
(also `split_left`) and `new_split:up` (also `split_up`), which put the
new pane left of or above the focused one, `split_auto`
(pick by aspect ratio), `close_pane` (also `close_surface` /
`close_term`). New splits inherit the focused cwd; direct agent/editor
launches split to a shell prompt there, while `duplicate_pane` clones the
focused pane's exact argv + cwd into a right-side split.

**Focus + resize**: `focus_next`, `focus_prev`,
`goto_split:{up,down,left,right}`, `resize_{up,down,left,right}`,
`move_split:{up,down,left,right}` (move the focused pane beside its neighbour
in that direction),
`toggle_zoom` (also `toggle_split_zoom`), `rotate_cw` / `rotate_ccw`
(turn the whole tab's split layout a quarter turn; every pane moves to where
turning the screen would have put it, and the two
directions undo each other), `equalize_splits` (also `balance_splits`; give
every pane in the tab an equal share). With the mouse, drag a divider to
resize its split, or double-click it to even out the panes inside that split.

**Window**: `new_window` (opens another window **in this process**, so
tabs can move live between windows), `close_window` (`Ctrl+Shift+Q`, and
`Shift+Cmd+W` on macOS), `toggle_fullscreen`, `toggle_quick_terminal`, `move_tab_to_new_window` (tear the focused tab out
into its own window LIVE — running programs keep running; dragging a tab
past the tab bar does the same with the mouse, Chromium-style: the live
window rides the pointer, and dropping it on another
kettle window's tab bar merges it there; also in the command palette and,
with Move Tab Left / Right, in the macOS Window menu), `move_tab_to_window` (choose another
window in this process without restarting the tab; also available in the
command palette, including on Wayland), `open_settings`
(`settings` — the Ctrl+, overlay), `layout_picker`, `about` (also
`show_about` — version, update status, GitHub link), `screenshot`
(`take_screenshot` / `terminalshot`).

**Editing**: `copy` (`copy_to_clipboard`), `paste`
(`paste_from_clipboard`), `select_all` (select the whole scrollback + screen, replacing any
selection; in the alternate screen, which keeps no scrollback, the screen the
program drew. `Cmd+A` on macOS, in the command palette, no default chord
elsewhere. With Find or another text field open, `Cmd+A` selects that field's
text instead),
`select_to_top`
(`select_to_first_line`) and `select_to_bottom` (`select_to_last_line`) —
extend the selection to the top / bottom of the buffer, bound by default to
**Shift+Home** / **Shift+End** (Shift+click still extends to the click point).
**Ctrl+Home** / **Ctrl+End** scroll to the top / bottom instead.
`select_command_output` selects the newest finished command's output as whole
rows, from its OSC 133 C and D marks (see
[SHELL-INTEGRATION.md](SHELL-INTEGRATION.md#selecting-a-commands-output));
in the command palette and the right-click menu, bindable, no default chord.

**Search + jump**: `start_search` (`search`), `start_global_search` (`global_search`),
`toggle_search_regex`, `prev_prompt`
(`jump_to_prompt_prev`), `next_prompt` (`jump_to_prompt_next`).

**Scrollback**: `scroll_line_up`, `scroll_line_down`, `scroll_page_up`,
`scroll_page_down`, `scroll_to_top`, `scroll_to_bottom`,
`clear_history` (also `clear_scrollback` / `clear_buffer` — wipes
scrollback only; keep the visible screen unlike `reset`).

**Broadcast**: `broadcast_all` (type to every pane in the window),
`broadcast_off`, `broadcast_group` (type to every pane in the focused pane's
named group — **in every window**, since a group is a set you declared and
`group_all` already spans them; typing and pasting both follow it),
`broadcast_panes_in_tab` (type to every pane in the focused tab, whatever
`broadcast-default` says; no default chord). The default
`Ctrl+Cmd+B` (macOS), `Ctrl+Shift+G` (Windows), or `Super+G` (elsewhere) chord
is `broadcast_tab`, which **toggles** —
pressing it again turns broadcast off, so you never have to reach for a second
chord to stop. Which scope it turns *on* is `broadcast-default`, and the
command palette names the chord's row after that scope. Under
`broadcast-default = off` the chord can only turn broadcast off.

While broadcast is on, the pane you type in is outlined solid in theme
`palette[3]` (yellow), in place of `focused-split-color`, and every pane its
input reaches, in the tab, the window or the group (in any window), is
outlined dashed in the same colour; per-pane titlebars use the
`title-receive-*` colours on those panes only. A read-only pane, or one held
after its shell exited, receives nothing and keeps `split-divider-color`. A
window you are not typing in keeps showing its own scope: it is armed and
broadcasts as soon as it has the focus. The yellow is moved in its own hue
until it reaches 3:1 against the opaque pane background (a program's OSC 11
background included); over a translucent window or a wallpaper that
background is an approximation of what shows through.

The macOS **Shell** menu and the right-click menu offer the same scopes in a
**Broadcast Input** submenu: **Off**, **Panes in This Tab**, **Panes in This
Window** and **Panes in This Group**. The current scope is checked, and
choosing the checked row turns broadcast off. The chord's hint shows on the
row it turns on: the tab under `group`, the window under `all`, and no row
under `off`. **Panes in This Group** stays checked while any group is the
target; when the focused pane is in another group or none, choosing it turns
broadcast off, and choosing it again broadcasts to the focused pane's group.
It is unavailable while the focused pane has no group: greyed in the menu bar,
hidden in the right-click menu.

A second Kettle process is its own broadcast domain. Use one process with
several windows when a group needs to span those windows.

**Grouping** is separate from broadcasting: first put panes in a group, then
choose whether to broadcast to that group.
`group_all` / `ungroup_all` / `group_all_toggle` put every pane into the group
named `All`; `group_tab` and `group_win` assign a named group to the focused
tab or window (prompting for the name), while `group_tab_toggle` and
`group_win_toggle` toggle a generated one.

**Font**: `increase_font_size` (`zoom_in`), `decrease_font_size`
(`zoom_out`), `reset_font_size` (`zoom_normal`).

**Themes**: `next_theme`, `prev_theme` (`previous_theme`), `toggle_light_dark`
(swap between `light-theme` and `dark-theme`). `next_theme` and `prev_theme`
step through the bundled themes of the current theme's appearance, dark or
light, each followed by the most similar one, so a step never flips between a
light and a dark palette. `open_theme_picker` opens the theme picker: type to
filter every bundled theme by name, or move through them with the arrows (a
page at a time with Page Up and Page Down), and the window previews the
selected theme. Enter keeps it and writes it to the
config file; Esc restores the theme you started with. With nothing typed it
lists the current theme's appearance first, in the same look order, and the
other appearance after it, and each row says whether its theme is dark or light
and shows a strip of its colours. The command palette lists it as "Choose
theme…" and the right-click menu as "Theme…", and Enter or a click on the
Settings Theme row opens it.

**Titles**: `edit_window_title`, `edit_tab_title`, `edit_pane_title` (open the
inline rename overlay for the OS window / active tab / focused pane). None has
a default key. `edit_tab_title` is also "Rename tab…" in the command palette
and Rename Tab… in the macOS Window menu; all three are in the right-click
menu as Set Window / Tab / Pane Title…, and a tab's own right-click menu has
Rename Tab… for that tab. Double-clicking a tab renames it too. Edit a tab or pane title
in place when it fits. If the title is hidden or too narrow, use the editor
that opens across the top of the window.

**Media**: `open_media_shelf` opens the focused pane's newest shelf item,
or closes its open preview. Clicking an inline card opens that item. By
default, the viewer is centered within 90% of its split, with visible padding,
and leaves terminal rows, columns and scroll position unchanged. It owns
window input: Tab selects controls, Enter activates, arrows move the picture
or seek video, and Esc closes. A primary backdrop click closes without
reaching the terminal. Video waits for Play.

Choose **Pin** (or P) to keep the same item, zoom and playback in a lane.
Only then does the terminal resize. `media-open-mode = lane` opens directly
in that layout. A new lane takes about 60% of the pane for Markdown and PDF
pages, 40% for other items. It shrinks as needed to leave the terminal
20 columns and 5 rows. If the lane and terminal no longer fit side by side
or stacked, the lane becomes a bottom strip with 24-point buttons, or a
single row if taller buttons would cost the terminal its
5 rows. A pane too small for the strip gets a notice. A bottom lane's
buttons stay clear of its resize handle.
Keys still go to the terminal while a lane shows. Drag the lane's edge
beside the terminal, marked by a short grip, to give it more or less of the
pane: the terminal keeps its 20 columns and 5 rows and the lane its least,
and the program in the pane sees its new size as you drag. The lane's header browses
the shelf (`‹`/`›`), opens the item outside (`↗`), collapses or expands the
lane (`▾`/`▴`) and closes it (`×`). For SVG, Mermaid and Markdown it also
shows the source the item was rendered from (`{}`, and `◧` back to the
picture), a row per line, with tabs expanded and characters that would
reorder or hide text shown as `�`; the wheel scrolls the source, and a
sideways swipe, or the wheel with Shift held, scrolls it sideways. The
picture zooms with `−` and `+`, a pinch, or the wheel with Cmd held on
macOS and Ctrl elsewhere, at the pointer, from an eighth of its fit to 32
times it. Drag or scroll to pan. Double-click a picture to zoom to 200% at the
pointer or return to fit. `⤢` also fits the picture.
Zoomed past the pixels the lane holds, the picture sharpens a moment after
it stops moving: the part in view is drawn again at the size shown (a
raster up to its own pixels), read from its file again only when you
zoomed or panned it yourself, and not at all once the file changed.
`◐` cycles through the pane background, white, dark (images and SVGs)
and a checkerboard. Transparent SVG line art starts on a contrasting
background. Diagrams redraw from the same source to match the background.
If the file changed, the lane warns you and keeps the original picture. `⧉` copies the picture, or the
source while the source shows, exactly as it was read. An item read from a
file has `↻`, which reads the file again and shows what it holds now, in the
same place on the shelf.

GIF, APNG and animated WebP start as still images. Use **Play animation**,
`Space` or `K` in the focused viewer to play or pause. Hiding the viewer
pauses playback until you resume. You can zoom and pan while it plays.
Copy uses the original still. Up to two animations can play at once.
Clips that exceed 120 frames, 67,108,864 decoded pixels or two seconds of
preparation stay still. Longer clips may play at lower resolution.

Markdown previews show text, tables, code and embedded Mermaid diagrams on
up to 32 pages. A diagram with invalid syntax shows its source in place,
ending in `…` if it doesn't fit. Switch to source to copy the full document.
Files containing just headings and diagrams open as a gallery.
If the [layout limits](MEDIA-PROTOCOL.md#rendering-a-job) are exceeded and the
file has Mermaid diagrams, the viewer labels the gallery **diagrams only**.
Use `‹` and `›` on the detail line to turn a page or step through a gallery,
including diagrams copied together. Kettle draws each page from the same
Markdown snapshot and keeps the previous image until the new one is ready.
`↻` reloads the file at the page or diagram shown.

Where the header is too narrow, these give way,
open outside first, then zoom out, zoom in and fit, copy, browsing, the
background and the source, and reload last. Each of these buttons takes a
press anywhere in a target at least 24 by 24 points. Where the lane has the
room, the header row (and a gallery's detail line) grows to that height; where
it has only the room it always needed, the buttons reach into the padding
above and the line of text below instead, so a lane or viewer that fitted
before still fits. One case stays short: in a bottom lane at its least height
showing a gallery, the buttons above the page buttons are about 18 points
tall, because the room they would need is the edge that resizes the lane or
the page buttons themselves. The button under the pointer lights, unless it would do nothing (browsing
past either end). Resting the pointer on a button (not on a video's
picture, which a click plays as Play does) shows its name in a tooltip, with the key that does the same while the lane holds the keyboard
(`+`, `-`, `0`, `C`, `K`, `M`, `T`, `F`, Page Up and Page Down, and in the
centred viewer `P`, and Esc for × except in fullscreen, where Esc leaves
fullscreen), or otherwise the shortcut bound to its action. A press or the wheel over a lane never
reaches the terminal, and menus and dialogs open over it without closing it.
The command palette lists it as "Open media shelf". On macOS its default
chord is `Ctrl+Shift+Cmd+I`; elsewhere it has no default binding.
`preview_link` (`preview-link`) is quick select for previews: it labels the
image (PNG, JPEG, WebP, BMP, GIF, TIFF, HEIF, AVIF), SVG, Mermaid (`.mmd`,
`.mermaid`), Markdown (`.md`, `.markdown`), PDF and video files the focused pane names, by their extension, as a
whole path (not on Windows, where path hints are never resolved) or a local
`file://` link.
Type a label to render that file in the configured preview presentation,
which opens when it is ready (see **Media** above). The default viewer owns
keyboard input; choose **Pin** or `media-open-mode = lane` to keep the preview
beside the terminal. An already open preview keeps its presentation. A link
from another machine's pane is refused. Behind tmux, screen or zellij, whose
server runs on this computer, it renders as it would locally.
A control client can open this quick select but not pick from it: only your
own key press or click reads a file. With nothing to label it says so; a
file that cannot be previewed (gone, unreadable, too large, not an image, or
previews unavailable) is explained in a notification. The right-click menu
offers the same as "Preview in Kettle" on a link to such a file. The command
palette lists it as "Preview a file in Kettle"; it has no default binding.
`preview_clipboard_path` (`preview-clipboard-path`) previews the file the
clipboard names using the configured preview presentation: the first image,
SVG, Mermaid, Markdown, PDF or video file a file manager copied, or else one
copied path
(resolved from the pane's folder; quotes and a shell's backslash escapes
around it are undone) or `file://` link. A copied path or link meets the
focused pane's gate, as one in its output would; a file a file manager copied
is this computer's. On Windows only a drive path counts, never a
`\\host\share` path.
Shift+right-click offers it too, as "Preview Copied File", when the
clipboard names such a file; only Shift+right-click reads the clipboard for
that. As with `preview_link`, a control client cannot have it read a file.
The palette lists it as "Preview the copied file in Kettle".
`render_clipboard_as_diagram` (`render-clipboard-as-diagram`) renders the
Mermaid diagram on the clipboard using the configured preview presentation,
as `/copy` in Claude Code or Codex leaves it: each ```` ```mermaid ```` fence
as written, several as one gallery paged with the `‹` and `›` on the preview's
detail line (at most 32: more are refused, never cut short), or else the
diagram in the text, from its front matter, directives or header to its end,
with the harness's bullet, label, notice, leading and trailing prose and
common indentation taken off. `render_selection_as_diagram`
(`render-selection-as-diagram`) does the same for the selected text, and also
joins back the rows the agent's UI wrapped at the pane's width; where a wrap
cannot be told from a new line for sure, as for text wrapped at another
width or a word Codex may have broken at a hyphen, it refuses and suggests
`/copy` rather than guess, and where an unindented diagram's end cannot be
told from the prose after it, it asks for just the diagram. The right-click
menu offers "Preview Selected Diagram" when the selection holds a diagram,
and Shift+right-click offers "Preview Copied Diagram" when the clipboard
does. Neither has a default binding, and a control client cannot have either
read the clipboard or a selection, nor have a menu it opens look at them for
its rows. The palette lists them as "Preview the copied diagram in Kettle"
and "Preview the selected diagram in Kettle". `copy_agent_setup`
(`copy-agent-setup`, palette: "Copy agent setup commands", no default
binding) puts on the clipboard the `codex` function `kettle agent-setup
--print` prints, for the shell new panes start (`shell`, else `SHELL`; bash,
zsh or fish, on macOS and Linux), naming this Kettle's own path; a
notification says it was copied, or why not: another shell, a translocated
copy whose path would not last, or a clipboard Kettle could not reach. `preview_next`,
`preview_previous` and `close_preview` browse and close the focused pane's
lane as its `›`, `‹` and `×` do ("Next preview", "Previous preview" and
"Close media preview" in the palette), `preview_next_page` and
`preview_previous_page` show the next or previous page of a PDF, Markdown
document or diagram gallery as
the `›` and `‹` on its detail line, PageDown and PageUp do ("Next page in
preview" and "Previous page in preview"; `preview_next_diagram` and
`preview_previous_diagram`, their first names, still bind), and `preview_source`,
`preview_canvas`, `preview_copy`, `preview_reload`, `preview_zoom_in`,
`preview_zoom_out` and `preview_fit` as its `{}`, `◐`, `⧉`, `↻`, `+`, `−` and
`⤢` do ("Show preview source", "Next preview canvas", "Copy preview",
"Reload preview", "Zoom preview in", "Zoom preview out" and "Fit preview to
lane"), and `preview_play` ("Play or stop the silent preview") plays a
video's silent preview, eight frames from across it shown in turn, until it
or the lane's `■` stops it; it never starts while Kettle handles a control
request or a Lua script's action. `video_play` ("Play or pause the video") works as
the lane's `▶` and `‖` do: the video plays in the lane, with its sound, from
where it stands, and pauses; it too never starts while Kettle handles a
control request or a Lua script's action. `video_mute` ("Mute or unmute the
video") works like the sound button, including before playback starts.
A control client or Lua script may mute a video, but never unmute it. Hover
over the timeline to see the time. Click or drag to seek on release. `focus_preview` ("Focus preview") gives the focused pane's expanded
lane the keyboard, and its footer says "Keyboard: preview": the arrows move
the picture (or scroll a source), Page Up and Page Down show the previous
and next page of a PDF, Markdown document or gallery, Home and End (or `g` and `G` with
`vim-menu-nav`) its first and last, `+` and
`-` zoom, `0` fits it (or shows a source
from its start), `c` copies, Space or `k` plays or pauses a video or animated
GIF/APNG/WebP (or stops a video's silent preview), `m` mutes or unmutes a
video's sound, `t` toggles theater mode,
`f` toggles fullscreen, and the Context Menu key or Shift+F10 opens the
preview menu. Left and Right step a video five seconds while it shows
in the lane, and every other key and chord, Enter,
digits and Kettle's own shortcuts included, does nothing, so nothing typed
reaches the program in the pane (Option chords count on macOS). Esc (or `q`
with `vim-menu-nav`), a click outside the lane, a file drop, another menu or dialog opening, or the
lane closing, collapsing or changing item gives the keyboard back; the
pointer and the wheel work as ever elsewhere, and an input method stays off
meanwhile. None has a default binding.

Hint labels use the shortest prefix-free codes, with the easiest keys assigned
from the bottom of the viewport. Blank cells before a match hold its label;
at column zero blank cells after it are used when available. Without space the
label overlays the match start. A translated legend explains the available
plain-label and Shift-label actions and Esc cancellation. Explicit OSC 8 captions
use their stored destination. When nothing on screen can be labelled,
**No hints here** shows along the bottom of the pane for three seconds
instead. Quick-select hints is also available in the
macOS Edit menu, the palette (with its current binding), and the terminal context
menu when a link or path is visible. This adds no configuration keys.

**Modals + UI**: `command_palette` (`palette`), `show_keybinds`
(`keyboard_shortcuts`; the palette listing only commands that have a shortcut,
with each shortcut; also Help > Keyboard Shortcuts on macOS and the new-tab
dropdown's Keyboard shortcuts row), `hint_mode` (`hints` /
`quick_select`; labels the URLs, paths (a quoted or backticked path may hold
spaces), git hashes and IP addresses on screen:
type a label to open a URL or copy anything else, or hold Shift while typing it
to copy a URL or open a path in the default app, resolved from that pane's
directory. A path is copied instead when it names another machine's file (a
detected ssh, mosh or container session), when the label marks only part of a
name, such as `out/report` in `out/report#1.pdf` or a relative path after a
space inside quotes (`b/notes.txt` in `"a b/notes.txt"`, which may be a quoted
name's end), when it holds a character
that hides text, such as a zero-width joiner, or when it climbs with `..`.
Behind tmux, screen or zellij a path opens as it would locally; one that is
not on this computer, as when an ssh inside tmux printed it, gets a notice.
Kettle does
not look the path up itself, so printed text cannot make it reach a network
mount. On Windows path hints are always copied),
`new_ssh` (`ssh`), `context_menu`
(`open_context_menu`: the right-click menu, opened at the text cursor
rather than under the mouse pointer, below the cursor's line or, when it does
not fit there, above it, never over it; `Menu` on Linux and Windows, and
bindable to any key on macOS). Up and Down move the highlight, which
starts on the first row it can act on, Enter picks it and Escape closes the
menu; while it is open no key reaches the program in the pane. Shift+F10,
the other common menu key, has no default because full-screen programs use
it. Under the Kitty keyboard protocol a program that asks for every key no
longer receives the Menu key; `keybind = menu=unbind` gives it back.

**Vi-mode**: `toggle_vi_mode` (`vi_mode` / `vi`) — enter keyboard-driven
copy/navigation mode (default `Ctrl+Shift+Space`): `h`/`j`/`k`/`l` move,
`0`/`$`/`g`/`G`/`H`/`M`/`L` jump, `Ctrl+u`/`Ctrl+d` scroll half a screen and
`Ctrl+b`/`Ctrl+f` (or `Page Up`/`Page Down`) a whole one with the cursor,
`v` starts a visual selection, `V` a
line selection and `Ctrl+v` a block selection (pressing another of the three
switches the selection to that kind, the same one again ends it), `y` yanks it
to the clipboard, `Esc` exits. See `man kettle` for the full keymap. While it
is on, a small **Vi mode** chip sits at the pane's top right (under the
"Start of kept history" label when that shows), or at its bottom right above
the jump-to-bottom button when text or the cursor is at the top; it only ever
sits over blank, unselected cells, so with text in both places it stays hidden.

**Misc**: `reset` (RIS — full terminal reset including engine state;
like `clear_history`, it acts on Kettle's terminal, not the program in it,
so it also works on a read-only pane),
`reload_config`, `detach_tab` (alias of `move_tab_to_new_window`),
`text:BYTES` (send literal text to the focused pane, as though typed — so
while broadcast is on it reaches every pane in scope, exactly as typing the
same bytes would).

`text:` takes a payload rather than a name, so it is spelled out here rather
than listed by `--list-actions`. Escapes: `\n` `\r` `\t` `\e` `\a` `\b` `\f`
`\v` `\0` `\xHH` (hex, `00`–`7f`) and `\\`. An `=` must be written `\x3d`,
because a `keybind` line is split on its last `=`. Anything else after a
backslash is an error rather than a literal backslash, so `--check-config`
names the line. The payload is capped at 256 bytes: this is a chord, not a
paste.

```ini
# What macOS text fields do, for terminal apps that only speak Control codes.
# `#` starts a comment only at the beginning of a line, so these cannot carry a
# trailing one — anything after the payload would become part of the payload.
# ^U — delete to start of line (bound by default on macOS)
keybind = cmd+backspace = text:\x15
# ^A — start of line
keybind = cmd+left      = text:\x01
# ^E — end of line
keybind = cmd+right     = text:\x05
```

Only the first is bound by default, and only on macOS. The other two are left
out because `^A` increments the number under the cursor in Vim's normal mode,
which edits the buffer silently. `^U` merely scrolls there. Turn the default
off with `keybind = cmd+backspace=unbind`.

> This list covers the common actions. For the **complete** set of bindable
> action names, including every alias, run `kettle --list-actions`. It prints a
> table that lives beside the parser rather than the parser itself, so a test
> in CI derives every name the parser accepts and fails if the table omits one.
> Each alias appears once, in its underscore spelling; hyphens and underscores
> are interchangeable everywhere (`bell_off` and `bell-off` both parse). What
> cannot be enumerated — the parametric `goto_tab:N`, `switch_to_tab_N`,
> `new_tab_shell_N` and `text:BYTES`, and the `unbind` sentinel — is printed as
> trailing notes.

The action `unbind` (also `none`, `null`, `false`, or an empty string) removes
the default binding for that trigger — useful when a default like
`Ctrl+Shift+C` collides with a chord your shell or another tool wants.
Example: `keybind = ctrl+shift+c=unbind`.

See [`kettle.example.config`](kettle.example.config).

## Settings display text

The Settings panel uses sentence case for labels and display values. Config
values keep their existing spelling. For example, `gpu-backend = auto` displays
as **Automatic**, while `gpu-backend = dx12` displays as **DirectX 12**.
GPU device labels resolve ID-only and name-only pins against detected adapters;
**Automatic** means no adapter is pinned.
`scrollback-bytes = 120MB` displays as **120 MB** under **Scrollback memory**.
**Update check interval** displays hours as **24 h**. The panel also displays
`13 px`, `6 px`, `10 s`, and `99%`. See [SETTINGS.md](SETTINGS.md).

Unknown keys, invalid values and malformed lines at startup and reload also
appear in a dismissible in-window notice. It names the config filename, source
line and key for up to three settings, followed by `+N more`. Each line explains
the problem: unknown settings can suggest a nearby known key or alias, invalid
values show the expected type or range when available (for example, `font-size`
expects a number from 5 to 72), and malformed lines identify a missing `=`.
Values are omitted, including environment values. Filenames and keys have
control characters removed and are limited to 64 characters each.

**Open Config** opens the file named by the notice with the operating system's
default app, using the same mechanism as **Advanced…**. It and **Dismiss**
light up under the pointer. If a screen reader
moves focus to the notice, Enter opens the file and Escape dismisses it. While
the terminal retains focus, those keys go to the running shell or program. Both
buttons remain available to screen readers. The terminal grid and IME cursor
do not move.
Valid settings still apply. Dismissing a notice keeps it hidden until the
diagnostics change. Use `kettle --check-config` for the complete diagnostics.

### Tab-strip appearance and controls

Solid tab strips use the theme background darkened by 24% for dark backgrounds
or 6% for light backgrounds. The active tab joins the terminal background,
including its transparency, and keeps an accent line. In the macOS title bar
strip and the GNOME header the active and hovered tabs are rounded pills inset
in the strip, the active one with its accent line inside it, and a one-point
hairline separates the whole strip from the panes below; each tab still takes
clicks and drags across the full strip height. Wallpaper strips retain
`chrome-background` behaviour. Solid strips no longer use ANSI bright black;
`chrome-background = theme` selects that colour only with a wallpaper.

Horizontal New Tab Options and New Tab controls each have a hit area of at
least 28 by 28 points (growing with a taller strip), a 4 point gap, an 8 point outside margin, and rounded hover and
pressed feedback. Their tooltips follow the UI language; New Tab also shows
its current configured shortcut. A tooltip shows once the pointer has rested
on its control for half a second, and at once on the next control within a
second of the last tooltip going away. A click hides it until the pointer
leaves the control. The same timing applies to every tooltip in the strip, the
GNOME header bar and the media viewer. At 420 by 260 points, overflow keeps the
active title visible alongside both controls. Closing or renaming tabs uses
the same layout as pointer actions and accessibility.

A tab title too long for its tab is shortened with an ellipsis. A title
derived from the working directory keeps its last folder, and a title that
looks like a path keeps its end. Any other title keeps both ends when at least
16 columns of it show, and only its start in a narrower tab, so tabs whose
titles differ near the start still read apart. Resting the pointer on a
shortened tab shows its whole title, or its whole working directory, in a
tooltip. A long tooltip wraps at the window's width and goes on the side of
the control it names with more room; only one with more lines than fit there
keeps the lines that fit and ends with an ellipsis. It never covers the
control or leaves the window.

When a window loses focus on macOS or Linux, tab text and controls dim toward
their backgrounds while retaining at least 3:1 contrast, and the active accent
line becomes neutral. Focused labels and controls retain at least 4.5:1;
separators and hover fills retain at least 1.5:1. The tab strip does not take
keyboard focus from the terminal; tab-selection shortcuts remain available.

## Profiles and named layouts in the UI

See [Profiles, layouts, and SSH](GETTING-STARTED.md#profiles-layouts-and-ssh)
and [Session restore](SESSION-RESTORE.md)
for the new-tab menu, macOS Shell menu and command palette routes. Profile
choices follow `kettle --list-profiles` from the default config directory's
`profiles/*.config`, including when launched with `--config FILE`. They launch
separate processes/windows. The empty Create Profile action opens that directory.
Named layouts use `layouts/*.json` beside the default config; Save Layout
replaces an existing name and excludes quick-terminal windows.

Optional `keybind` actions
`save_layout` (name prompt), `open_layout_picker` (Open Layout) and
`open_profiles_directory` (create/open the profiles directory) expose the same
routes. `ssh` opens the SSH launcher; `ssh-host = name=target` supplies its
configured targets, and `ssh-config-hosts` adds the aliases in `~/.ssh/config`
(see [SSH launcher](#ssh-launcher)). Save names accept 1–128 ASCII letters, digits, `.`, `_` and
`-`, except `.` and `..`. Restore policy remains controlled by `restore-session`
and the launch flags described above.

## Platform titlebars

- **macOS (`macos-titlebar-style = tabs`):** Integrates tabs into a transparent
  AppKit titlebar (matching the measured bar height, at least `28 pt`) with
  symmetric traffic-light reserves, `24 pt` side drag lanes, and a `22 pt`
  vertically inset joined `+ ▾` split pill rendered from native SF Symbols
  (`plus`, `chevron.down`) with neutral hover fills and no separate Settings gear
  (`Settings`, `Command Palette`, `Keyboard Shortcuts`, `Help`, and `About` live
  in `▾`). One tab centers cleanly; narrow windows fall back to the `+ ▾` +
  drag-lane reserve and `8 pt` side lanes before scrolling. Setting `native`
  restores a separate AppKit caption, and `tab-bar = off`, non-top positions, or
  `borderless = true` retain normal frames.
- **Linux / GNOME Wayland (`linux-titlebar-style = tabs`):** On compositors
  without server-side decorations (`XDG_CURRENT_DESKTOP`), draws a `46 px` header
  (`12 pt` rounded top corners when unmaximized) with symbolic icons scaled to
  Yaru weights when reported by the XDG portal (`+ ⌄` split button at widths
  `>= 520 pt`, centered title, `Find`, `≡` main menu, and portal-ordered window
  controls) plus a full-width `36 px` tab strip when 2+ tabs are open or
  `tab-bar = always`. Drag the title or empty header space to move the window,
  double-click to maximize or restore it, or right-click for the compositor
  menu. A `6 px` inner border
  resizes when unmaximized. KDE, wlroots compositors, and X11 keep their own
  frames, and `native` selects winit's titleless Adwaita header. The quick
  terminal stays borderless with either titlebar style.

![Kettle's GNOME header with the new-tab split button, the title, Find, the main menu and the close button, above a strip of three tabs with the last one active](images/linux-tabs-header.png)

*`linux-titlebar-style = tabs` on GNOME with three tabs open.*
