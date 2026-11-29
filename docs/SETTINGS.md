# Settings overlay

Kettle includes a visual **Settings** panel for everyday customization without
editing config files. Open it with `Ctrl+,` (`Cmd+,` on macOS) or right-click
→ **Settings…**.

A search bar and category sidebar sit alongside the options pane (on narrow
windows under 640 px, categories become a scrollable horizontal strip). Changed
settings display a **Reset** control beside them (or an arrow icon on narrow
rows), and highlighted rows show its label dimmed when already at default.

## Finding an option

Click **Search settings** or press `Cmd+F` (`Ctrl+F` on Linux) to search by
label, description, or config key across every category, ignoring case and
Spanish accents. With `vim-menu-nav` enabled, `/` also focuses search.

- Press `Enter` or `Down` to move into matching results and edit them directly.
- Press `Esc` to clear the query, or `Esc` again to close Settings (clicking a
  category clears search and switches pages).
- Focusing Search via a screen reader cancels any pending keybinding capture.

## Navigating

| Key | Action |
| --- | --- |
| `↑` / `↓` | Move between options (skips unavailable rows) |
| `←` / `→` | Step or toggle the highlighted value |
| `Delete` / `Backspace` | Reset the highlighted option (except Theme, GPU, Keybinds, and text rows) |
| `Space` / `Enter` | Toggle/cycle the option, edit text/shortcuts, or open the Theme picker |
| `Tab` / `Shift+Tab` | Next / previous category |
| `Esc` | Clear search query, or close Settings |

Every control is also mouse-driven: left-click cycles forward, right-click
cycles backward, scrolling over a row adjusts it, **Reset** restores defaults,
and clicking outside closes the panel. Screen readers expose a dedicated Reset
button on the active row naming its default value.

- **Vim navigation (`vim-menu-nav = true` by default):** Use `j`/`k` to move,
  `h`/`l` to adjust values (or step into/out of menus), `g`/`G` to jump to the
  top/bottom, and `Ctrl+d`/`Ctrl+u` to page. `y`/`n` answer confirmation
  dialogs (guarded in [paste confirmation](CLIPBOARD-AND-PASTE.md#keyboard-and-screen-reader-access)),
  and `Ctrl+j`/`Ctrl+k` or `Ctrl+n`/`Ctrl+p` step inside text-entry pickers.

## When changes apply

Settings write straight to your config file (`kettle --config-path`). If saving
fails, the change does not apply and inline editors stay open to retry.

- Most changes take effect immediately across open panes.
- **Applies on restart:** Graphics backend/device changes (`GPU`) and `Language`.
- **Applies to new shells or panes:** `Completion overlay` and `Agents` shell
  hooks (`Grapheme clustering` applies to new panes).
- **Window backdrop limits:** Switching an opaque window to translucent, or
  enabling `Window blur` on a window created without it, requires a new window.

A compact footer pairs available shortcuts with actions and displays dependency
notes, pending-restart warnings, and active GPU details, adapting spacing on
short windows down to 120 px height.

## What's in the panel

### Appearance

| Option | Config key | Notes |
| --- | --- | --- |
| Appearance | `theme-mode` | `Follow system` (default), `Light`, `Dark`, or `Fixed theme`. |
| Theme | `theme`, `light-theme`, `dark-theme` | Cycle curated matching themes with `←`/`→`, or open the [Theme picker](#theme-picker) for all 500+ themes. |
| Minimum contrast | `minimum-contrast` | `Off` · `3` · `4.5` · `7`. Lifts terminal text colors to meet WCAG contrast against the background (custom values show until stepped). |
| Font size | `font-size` | `6–72 px`. |
| Background opacity | `background-opacity` | `20–100%` (stored as `0.0–1.0`). |
| Window blur | `window-blur` | Native backdrop blur where supported; reads **Unavailable** (hollow knob) on X11, GNOME/unsupported Wayland, or Windows 10 while keeping opacity working. |
| Window padding | `window-padding-x` | `0–40 px` (writes both X and Y). |
| Cursor shape | `cursor-style` | `Block` · `Bar` · `Underline` (live). |
| Unfocused cursor | `cursor-unfocused-style` | `Hollow` (default) · `Hidden` · `Unchanged` (live). |
| Cursor blink | `cursor-blink` | `On` / `Off`. |
| Stop blinking after | `cursor-blink-timeout` | `0–3600 s` in 5 s steps (`0` never stops). |
| Show pane titlebars | `show-titlebar` | `On` / `Off`. |

### Background

Unavailable rows dim automatically and the panel dims its backdrop so
wallpapers and animated starfields preview live behind it. See
[BACKGROUNDS.md](BACKGROUNDS.md).

| Option | Config key | Notes |
| --- | --- | --- |
| Background | `background-type` | `Solid color` · `Image` · `Starfield` (animated) · `Transparent`. |
| Image file | `background-image` | Inline path editor (`Enter` to edit/save; only for `image`). |
| Animation | `background-animation` | `Always` · `When focused` · `Off`. |
| Interface bar color | `chrome-background` | `Theme` · `Automatic` (from wallpaper) · `Black` · `White`. |

### Behavior

| Option | Config key | Notes |
| --- | --- | --- |
| Language | `language` | `Automatic` · `English` · `Español` (applies on restart). |
| Scrollbar | `scrollbar` | `Hidden` · `Automatic` · `Always`. |
| Completion overlay | `completion-overlay` | `Automatic` · `Off` (applies to new shells). |
| Scrollbar width | `scrollbar-width` | `2–40 px`. |
| Bell | `bell` | `Off` · `Visual flash` · `Attention` · `Visual flash and attention` (marks tab until answered). |
| Scrollback lines | `scrollback` | `0–100000`. |
| Scrollback memory | `scrollback-bytes` | `0–1024 MB` (`0` disables byte cap; default `64 MB` alongside 10,000 lines). |
| Copy on selection | `copy-on-select` | `On` / `Off`. |
| Trim trailing spaces on copy | `copy-trim-whitespace` | `On` (default) drops line-end trailing spaces. |
| Paste protection | `paste-protection` | `Automatic` · `Always` · `Off` ([Clipboard and paste](CLIPBOARD-AND-PASTE.md#paste-protection)). |
| Clipboard access by programs | `osc52` | `Off` · `Copy only` · `Read only` · `Copy and read` ([OSC 52](CLIPBOARD-AND-PASTE.md#clipboard-access-by-programs-osc-52)). |
| Hide mouse while typing | `mouse-hide-while-typing` | `On` / `Off`. |
| Focus mode | `focus` | `Click to focus` · `Follows mouse` · `System default`. |
| Updates | `update-policy` | `Off` · `Notify` · `Install automatically` (default `auto`). |
| Update check interval | `update-check-interval-hours` | `1–720 h` (default `24 h`). |
| Vim menu navigation | `vim-menu-nav` | `On` / `Off`. |

### Sessions

| Option | Config key | Notes |
| --- | --- | --- |
| Restore session | `restore-session` | `Automatic` (macOS setting / Linux on / Windows off) · `On` · `Off`. |
| Restored output lines | `restore-scrollback-lines` | `0–10000` per pane (default `1000`, `8 MiB` total; `0` clears saved output). |
| Save remote output | `restore-scrollback-remote` | `On` / `Off` (default `Off` for SSH/container privacy). |

See [Session restore](SESSION-RESTORE.md) for privacy rules and save timing.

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
| GPU preference | `gpu-power-preference` | `Automatic` (default) · `Low power` · `High performance`. |
| GPU device | `gpu-device-id`, `gpu-vendor-id`, `gpu-name` | Pin a detected GPU or `Automatic`. |
| GPU backend | `gpu-backend` | `Automatic` · `DirectX 12` · `Vulkan` · `Metal` · `OpenGL`. |
| Force software rendering | `gpu-force-software` | `On` / `Off` (slow debugging fallback). |

The footer shows your **Active GPU**; GPU changes take effect on full restart.

### Agents

| Option | Config key | Notes |
| --- | --- | --- |
| Agent previews | `agent-display` | `On` / `Off`. Master switch for media cards/shelf (`agent-server = full` implies this). Turning on applies immediately; turning off needs a restart. |
| Codex previews | `agent-display-codex` | `On` / `Off`. Defines a `codex` wrapper in new `zsh`/`fish` panes (user-defined `codex` functions still win; see [AGENT.md](AGENT.md#wrapping-your-own-claude-or-codex-function)). |
| agy previews | `agent-display-agy` | `On` / `Off`. Enables the native agy display plugin after `kettle agent-setup --agent agy --install` (shelf previews only). |
| Add kettle to PATH | `add-kettle-to-path` | `Automatic` / `Off`. Appends Kettle's directory to `PATH` in new panes when missing (skipped for translocated macOS copies). |
| Claude Code previews | `agent-display-claude-code` | `On` / `Off`. Injects Kettle's plugin into new Claude Code panes (and a `claude` function on Linux; respects managed policies). |

The full `agent-server` permission setting stays config-only because it controls
screen reading and key injection at startup. See [AGENT.md](AGENT.md).

### Keybinds

Select any action (`split right/down`, `close pane`, `tabs`, `search`,
`palette`, `settings`, `zoom`, `copy`, `paste`), press `Enter`, then press your
desired shortcut chord (`Esc` cancels capture). Changes write `keybind = …`
lines directly to config. For extra actions or unbinding defaults, edit your
config file ([CONFIG.md](CONFIG.md)) and run `kettle --list-keybinds`.

## Theme picker

Open the interactive theme picker from **Settings → Appearance → Theme**,
right-click → **Theme…**, the command palette (**Choose theme…**), or
`open_theme_picker`.

- **Browse and preview:** Type to filter all 500+ bundled themes or step with
  `↑`/`↓` to preview them live across the window. Themes matching your current
  dark/light polarity appear first, sorted by similarity; each row shows its
  color palette strip when space permits. Press `Enter` to save or `Esc` to
  revert.
- **Light, dark, and scheduled themes:** In `Follow system`, `Light`, `Dark`, or
  scheduled mode (`theme-schedule`), picks save to `light-theme` or `dark-theme`
  for the active side. Press `Tab`/`Shift+Tab` (or click the theme name in the
  bottom status line) to edit and preview the opposite side directly, or switch
  **Appearance** to `Fixed theme` to save `theme` (`Tab` steps rows there).
- **Preview card and Contrast button:** Below the list (omitted on very short
  windows so at least four rows stay visible), a sample terminal card renders a
  prompt, `ls -l`, diff, and all 16 palette colors with your overrides applied,
  plus readability contrast ratios. Click **Contrast:** on the bottom bar to
  step `minimum-contrast` (`Off` / `3:1` / `4.5:1` / `7:1`) immediately (`Esc`
  reverts the theme, not the contrast step).
