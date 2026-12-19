# Settings overlay

Kettle includes a built-in **Settings** panel for everyday customization without
editing config files. Open it with **Cmd+,** on macOS or **Ctrl+,** elsewhere,
or right-click → **Settings…**.

![The Settings overlay searching for font: results from the Appearance and Keybinds categories, beside the category sidebar and above the key hints](images/settings-search.png)

A search bar and category sidebar sit alongside the options pane (on narrow
windows under 640 px, categories wrap into a scrollable horizontal strip).
Changed settings display a **Reset** control (or an anticlockwise arrow on
narrow rows) that removes overrides cleanly while keeping comments and spacing;
highlighted default rows show **Reset** dimmed.

## Finding an option

Click **Search settings** or press **Cmd+F** on macOS (**Ctrl+F** elsewhere, or
`/` with `vim-menu-nav`) to search labels, descriptions, and config keys across
every category, ignoring case and Spanish accents.

- Press `Enter` or `Down` (or `Ctrl+j`/`Ctrl+n` with `vim-menu-nav`) to move
  into matching results and edit them directly.
- Press `Esc` to clear the query, or `Esc` again to close Settings (clicking a
  category clears search and switches pages).
- With Search focused, `Ctrl+Page Down` and `Ctrl+Page Up` open the next or
  previous category and keep the query in the field. Edit the query or press
  `Down`, `Enter`, or `Tab` from the field to return to the results.
- Focusing Search via a screen reader cancels any pending keybinding capture.

## Navigating

| Key | Action |
| --- | --- |
| `↑` / `↓` | Move between options (skips unavailable rows) |
| `Home` / `End` | First / last option |
| `Page Up` / `Page Down` | Move one page less one row |
| `←` / `→` | Step or toggle the highlighted value (`Shift` steps numbers by ten; on rows where `0` means no limit, a step down stops on the smallest limit first) |
| `Delete` / `Backspace` | Reset the highlighted option, except Theme and GPU |
| `Space` / `Enter` | Toggle/cycle the option, edit numbers/text/shortcuts, open the OS file picker for **Background → Image or GIF file**, or open the Theme picker |
| `0`–`9` | Start typing a value directly on a focused numeric option (clamped to its bounds on `Enter` or when clicking away) |
| `Tab` / `Shift+Tab`, `Ctrl+Page Down` / `Ctrl+Page Up` | Next / previous category |
| `Esc` | Cancel an inline edit, clear search query, or close Settings |

Every control also works with the mouse. Left-click toggles a switch or steps
a choice forward, and right-click steps it back; on choices and numbers, `‹`
and `›` step backward or forward under either button and mute at each option's
bounds. Left-clicking a numeric row outside `‹` and `›` opens inline editing
with its value highlighted; right-clicking outside `‹` and `›` steps it back by
one. Left-clicking away commits valid changes (clamped to the option's bounds, and
keeping the editor open if saving fails). For `background-opacity`, inline
editing also accepts `0.0`–`1.0` (including bare `1` for `100%`) alongside
percentages. Clicking the Theme row anywhere but its `‹` and `›` opens the
Theme picker, clicking **Background → Image or GIF file** opens the OS file
picker, and clicking another text or shortcut row starts editing it. The wheel
scrolls the list when it is longer than the panel. When the list fits, the
wheel steps a value only while the pointer is on its chip, and it never flips a
switch. **Reset** restores the default (and discards the draft if clicked while
editing), and clicking outside closes the panel. Screen readers expose dedicated
**Change** and **Reset** controls on the active row naming its default value.

- **Vim navigation (`vim-menu-nav = true` by default):** Use `j`/`k` to move,
  `h`/`l` to adjust values (or step into/out of menus), `g`/`G` to jump to the
  top/bottom, `Ctrl+d`/`Ctrl+u` to move half a page, and `q` to close
  Settings. `y`/`n` answer confirmation dialogs (guarded in
  [paste confirmation](CLIPBOARD-AND-PASTE.md#keyboard-and-screen-reader-access)),
  where `q` cancels too, and `Ctrl+j`/`Ctrl+k` or `Ctrl+n`/`Ctrl+p` step
  inside text-entry pickers.

## When changes apply

Settings write straight to your config file (`kettle --config-path`). If saving
fails, the change does not apply and inline editors stay open to retry, whether
committed with `Enter` or by clicking away.

- Most changes take effect immediately across open panes.
- **Applies on restart:** Graphics (`Renderer`, GPU preference/backend/pin,
  `gpu-force-software`) and `Language`.
- **Applies to new shells or panes:** `Completion overlay` and `Agents` shell
  hooks (`Grapheme clustering` applies to new panes).
- **Window backdrop limits:** Switching an opaque window to translucent, or
  enabling `Window blur` on a window created without it, requires a new window.

A compact footer pairs available shortcuts with actions and displays dependency
notes, pending-restart warnings, and active renderer/GPU details, adapting
spacing down to 120 px window height.

## Motion

Settings and Kettle's other overlays ease in and out, so you can see where
they come from. Each one shows on the first frame after your key or click,
already most of the way in, and takes input at once.

| Surface | Opens (140 ms) | Closes (110 ms) |
| --- | --- | --- |
| Settings, confirmation dialogs | Fades in and rises into place; the dim behind it fades in | Fades out and sinks |
| Command palette and other pickers, context menus | Fades in and drops into place | Fades out and rises |
| Find bar | Fades in and slides up from the bottom edge | Fades out and slides down |
| Tabs | A new tab grows in and the others make room | The tabs after it close the gap (140 ms) |

All of them snap when [`reduce-motion`](CONFIG.md#keys) holds motion back:
`on`, or the system's Reduce Motion under `auto`.

## What's in the panel

### Appearance

#### Colors and text

| Option | Config key | Notes |
| --- | --- | --- |
| Appearance | `theme-mode` | `Follow system` (default), `Light`, `Dark`, or `Fixed theme`. |
| Theme | `theme`, `light-theme`, `dark-theme` | Cycle curated matching themes with `←`/`→` or the row's `‹`/`›`, or open the [Theme picker](#theme-picker) for all 500+ themes. |
| Minimum contrast | `minimum-contrast` | `Off` · `3` · `4.5` · `7`. Lifts terminal text colors to meet WCAG contrast against the background (custom values show until stepped). |
| Font family | `font-family` | Installed monospaced fonts and the bundled `JetBrainsMono Nerd Font`, by name. A family the config names stays listed even when it is not installed. Bold and italic families stay in the [config file](CONFIG.md#keys). |
| Font size | `font-size` | `6–72 px`. |

#### Window

| Option | Config key | Notes |
| --- | --- | --- |
| Background opacity | `background-opacity` | `20–100%` (stored as `0.0–1.0`). |
| Window blur | `window-blur` | Native backdrop blur where supported. Shows **Checking…** while probing Wayland and **Unavailable** (hollow knob) on X11, unsupported Wayland sessions such as GNOME, or Windows without a system backdrop. Opacity still works. |
| Window padding | `window-padding-x` | `0–40 px` (writes both X and Y). |
| Show pane titlebars | `show-titlebar` | `On` / `Off`. |

#### Cursor

The preview shows focused and unfocused cursors side by side. Changes to
shape, blink and unfocused style also apply to the terminal behind Settings.

| Option | Config key | Notes |
| --- | --- | --- |
| Cursor shape | `cursor-style` | `Block` · `Bar` · `Underline` (live). |
| Unfocused cursor | `cursor-unfocused-style` | `Hollow` (default) · `Hidden` · `Unchanged` (live). |
| Cursor blink | `cursor-blink` | `On` / `Off`. |
| Stop blinking after | `cursor-blink-timeout` | `0–3600 s` in 5 s steps (`0` never stops). |

### Text / Rendering

| Option | Config key | Notes |
| --- | --- | --- |
| Grapheme clustering | `grapheme-clustering` | `On` / `Off` — joins emoji families, skin tones, flags, Indic/Thai/Lao clusters, and VS16/VS15 sequences in new terminals (mode 2027). |
| Built-in box drawing | `builtin-box-drawing` | `On` / `Off` — draws pixel-aligned box-drawing, block, Powerline, and braille glyphs directly rather than from the font (live). |

### Background

Unavailable rows dim automatically and the panel dims its backdrop so
wallpapers and animated starfields preview live behind it. See
[BACKGROUNDS.md](BACKGROUNDS.md).

| Option | Config key | Notes |
| --- | --- | --- |
| Background | `background-type` | `Solid color` · `Image / GIF` · `Starfield` (animated) · `Transparent`. |
| Image or GIF file | `background-image` | Opens the OS file picker (PNG, JPEG, WebP, BMP, GIF, APNG; `Shift+Enter` or portal-less sessions edit the path inline; drag-and-drop and `Reset` also work). |
| Animation | `background-animation` | `Always` · `When focused` · `Off` (`reduce-motion` pauses motion). |
| Interface bar color | `chrome-background` | `Theme` · `Automatic` (from wallpaper) · `Black` · `White`. |

### Behavior

#### General

| Option | Config key | Notes |
| --- | --- | --- |
| Language | `language` | `Automatic` · `English` · `Español` (applies on restart). |
| Bell | `bell` | `Off` · `Visual flash` · `Attention` · `Visual flash and attention` (marks tab until answered). |
| Completion overlay | `completion-overlay` | `Automatic` · `Off` (applies to new shells). |
| Ask before closing | `ask-before-closing` | `When running` (`busy`, default) · `Running or multiple` · `Multiple terminals` · `Always` · `Never` ([modes](CONFIG.md#extended-keys)). |
| Updates | `update-policy` | `Off` · `Notify` · `Install automatically` (default `auto`). |
| Update check interval | `update-check-interval-hours` | `1–720 h` (default `24 h`). |

#### Mouse and keyboard

| Option | Config key | Notes |
| --- | --- | --- |
| Focus mode | `focus` | `Click to focus` · `Follows mouse` · `System default`. |
| Hide mouse while typing | `mouse-hide-while-typing` | `On` / `Off`. |
| Vim menu navigation | `vim-menu-nav` | `On` / `Off`. |

#### Scrolling

| Option | Config key | Notes |
| --- | --- | --- |
| Scrollbar | `scrollbar` | `Hidden` · `Automatic` · `Always`. |
| Scrollbar width | `scrollbar-width` | `2–40 px`. |
| Scrollback lines | `scrollback` | `0–100000`. |
| Scrollback memory | `scrollback-bytes` | `0–1024 MB` (`0` disables byte cap; default `64 MB` alongside 10,000 lines). |

#### Clipboard

| Option | Config key | Notes |
| --- | --- | --- |
| Copy on selection | `copy-on-select` | `On` / `Off`. |
| Trim trailing spaces on copy | `copy-trim-whitespace` | `On` (default) drops line-end trailing spaces. |
| Paste protection | `paste-protection` | `Automatic` · `Always` · `Off` ([Clipboard and paste](CLIPBOARD-AND-PASTE.md#paste-protection)). |
| Clipboard access by programs | `osc52` | `Off` · `Copy only` · `Read only` · `Copy and read` ([OSC 52](CLIPBOARD-AND-PASTE.md#clipboard-access-by-programs-osc-52)). |

### Search

| Option | Config key | Notes |
| --- | --- | --- |
| Wrap at boundaries | `search-wrap` | `On` / `Off`. |
| Case mode | `search-case-sensitive` | `Smart` (sensitive if uppercase) · `Match` · `Ignore`. |
| Invert default direction | `invert-search` | `On` / `Off` (flips `Enter` and `Shift+Enter` only). |

These mirror the persistent search-bar defaults (`Ctrl+Shift+F`), while the
bar's own **Regex** toggle (`Alt+R`, `Cmd+Alt+R` on macOS) switches per search.
See [CONFIG.md#scrollback-search](CONFIG.md#scrollback-search) for scan limits.

### Tabs

| Option | Config key | Notes |
| --- | --- | --- |
| Tab bar | `tab-bar` | `Hidden` · `Automatic` · `Always`. |
| Tab bar position | `tab-bar-position` | `Top` · `Bottom` (Left/Right side strips are config-only). |
| Minimum tab width | `tab-min-width` | `40–600 px` (scrolls below this threshold). |
| Scrollable tab bar | `scroll-tabbar` | `On` / `Off` (`‹ ›` buttons and wheel scrolling on overflow). |
| Close button on tabs | `close-button-on-tab` | `On` / `Off`. |
| Detachable tabs | `detachable-tabs` | `On` / `Off` (cross-window tab tear-off). |

### Graphics

| Option | Config key | Notes |
| --- | --- | --- |
| Renderer | `renderer` | `Automatic` (CPU on Linux, GPU elsewhere) · `CPU` (Linux-only) · `GPU`. Applies on full restart; new windows use the running renderer, and fall back to the GPU if the CPU renderer cannot start for them. |
| GPU preference | `gpu-power-preference` | `Automatic` (default) · `Low power` · `High performance`. |
| GPU device | `gpu-device-id`, `gpu-vendor-id`, `gpu-name` | Pin a detected GPU or `Automatic`. |
| GPU backend | `gpu-backend` | `Automatic` · `DirectX 12` · `Vulkan` · `Metal` · `OpenGL`. |
| Force software rendering | `gpu-force-software` | `On` / `Off`. On Linux it selects the CPU renderer, even with `Renderer` set to `GPU`; elsewhere it uses a slow software GPU adapter for debugging. |

The footer shows **Active GPU** (or **Active renderer: CPU** on Linux's CPU
renderer, where `GPU device` stays `Automatic` so GPU drivers are not loaded).
Renderer and GPU changes take effect on full restart; pending background
changes note whether a new window or full restart is needed.

### Agents

Agent previews and automatic `PATH` setup for new panes apply on macOS and
Linux. On Windows the [installer](INSTALL.md#windows-11-x64) manages the user
`PATH` and media previews are unavailable.

| Option | Config key | Notes |
| --- | --- | --- |
| Agent previews | `agent-display` | `On` / `Off`. Master switch for media cards/shelf (`agent-server = full` implies this). Turning on applies immediately; turning off needs a restart. |
| Claude Code previews | `agent-display-claude-code` | `On` / `Off`. Injects Kettle's plugin into new Claude Code panes (and a `claude` function on Linux; user functions still win). |
| Codex previews | `agent-display-codex` | `On` / `Off`. Defines a `codex` wrapper in new `zsh`/`fish` panes (user-defined `codex` functions still win; see [AGENT.md](AGENT.md#wrapping-your-own-claude-or-codex-function)). |
| agy previews | `agent-display-agy` | `On` / `Off`. Enables the native agy display plugin after `kettle agent-setup --agent agy --install` (shelf previews only). |
| Add kettle to PATH | `add-kettle-to-path` | `Automatic` / `Off`. Appends Kettle's directory to `PATH` in new panes when missing (skipped for translocated macOS copies). |

The full `agent-server` permission setting stays config-only because it controls
screen reading and key injection at startup. See [AGENT.md](AGENT.md).

### Keybinds

Searchable by action name, config action, chord, or `Unbound`. Select any row
(including `split right/down`, `close pane`, `tabs`, `search`, `palette`,
`settings`, `zoom`, `copy`, `paste`), press `Enter` or `Space`, and press your
desired chord (`Esc` cancels; bare non-function keys ask for a modifier). Press
`Backspace` or `Delete` while capturing to unbind, or while highlighted (or click
**Reset**) to restore defaults; conflicting chords prompt before reassigning.
Changes write `keybind = …` lines to your config—see [CONFIG.md](CONFIG.md) and
`kettle --list-keybinds` for additional actions.

### Sessions

| Option | Config key | Notes |
| --- | --- | --- |
| Restore session | `restore-session` | `Automatic` (macOS system setting; on Linux; off Windows) · `On` · `Off`. |
| Restored output lines | `restore-scrollback-lines` | `0–10000` lines per pane (default `1000`; `8 MiB` total cap across primary screen and scrollback). |
| Save remote output | `restore-scrollback-remote` | `On` / `Off` (`Off` by default; opt in to saving remote scrollback locally). |

See [SESSION-RESTORE.md](SESSION-RESTORE.md) for what survives and privacy limits.

### Quick terminal

| Option | Config key | Notes |
| --- | --- | --- |
| Global hotkey | `quick-terminal-hotkey` | Chord to toggle the quick terminal (`Delete` clears; uses the Wayland GlobalShortcuts portal on GNOME/KDE). |
| Position | `quick-terminal-position` | `Top` · `Bottom` · `Left` · `Right` · `Center` (compositors may override on Wayland). |
| Size | `quick-terminal-size` | `1–100%` in `5%` steps (`100%` requests maximization on Wayland). |
| Animation | `quick-terminal-animation` | `On` / `Off`: slide in on show and out on hide (skipped when reduced motion is active, and on Wayland). |
| Hide when switching apps | `quick-terminal-autohide` | `On` / `Off` (hides on focus loss while keeping tabs and splits running). |

## Theme picker

Open the interactive theme picker from **Settings → Appearance → Theme**,
right-click → **Theme…**, the command palette (**Choose theme…**), or
`open_theme_picker`.

- **Browse and preview:** Type to filter all 500+ bundled themes or step with
  `↑`/`↓` (`Page Up`/`Page Down` a page at a time, `Ctrl+j`/`Ctrl+k` with
  `vim-menu-nav`), or rest the pointer briefly, to preview them live across the
  window.
  Themes matching your current dark/light polarity appear first, sorted by
  similarity; each row shows its color palette strip when space permits. Press
  `Enter` to save or `Esc` to revert.
- **Light, dark, and scheduled themes:** In `Follow system`, `Light`, `Dark`, or
  scheduled mode (`theme-schedule`), picks save to `light-theme` or `dark-theme`
  for the active side. Press `Tab`/`Shift+Tab` (or click the theme name in the
  bottom status line) to edit and preview the opposite side directly, or switch
  **Appearance** to `Fixed theme` to save `theme` (`Tab` steps rows there).
- **Preview card and Contrast button:** Below the list (omitted on very short
  windows down to `120 px` height so at least four rows stay visible), a sample
  terminal card renders a prompt, `ls -l`, diff, and all 16 palette colors with
  your overrides and `minimum-contrast` applied, plus readability contrast
  ratios. Click **Contrast:** on the bottom bar to step `minimum-contrast`
  (`Off` / `3:1` / `4.5:1` / `7:1`) immediately (`Esc` reverts the theme, not the
  contrast step).

> **Tip:** For actions the Settings list omits, including unbinding their
> default chords, edit your config file (`keybind = ctrl+shift+e = unbind`) and
> run `kettle --list-keybinds` ([CONFIG.md](CONFIG.md)). While Settings or a picker
> is open, the transient window-size chip stays hidden.
