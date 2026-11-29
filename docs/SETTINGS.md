# Settings overlay

kettle has a built-in **Settings** panel so you can change the common options
without editing a config file. Open it with **Cmd+,** on macOS or **Ctrl+,**
elsewhere, or **right-click → Settings…**. Opening it again while it is open
leaves it as it is, on the same option and search.

The centered window has a category sidebar and a search field. The right pane
shows the category title, a short description under each option, and a value
control. On/Off switches are all one size and show their state without
words: off, an outlined track with the knob at the left and an open ring;
on, a filled track with a white knob at the right and a bar. The filled
track keeps 3:1 contrast against the panel and the knob against the track
in every theme. Choices have arrows, and quantities
show their units. A control keeps one width while its value changes. The
highlighted option has a bar at its left edge as well as a tint, which stands
out from the panel (at least 1.3:1) in light and dark themes alike. An option
you have changed shows a **Reset** button beside its value; the highlighted
option shows it dimmed when it already holds its default. Reset removes the
option's lines from your config file, older spellings and the Terminator keys
it reads in their place included (`clipboard` for Clipboard access,
`update-check` for Updates, `visible_bell`, `urgent_bell` and `force_no_bell`
for Bell, `scrollback_infinite` for Scrollback lines), so the option follows
Kettle's default from then on, including one that differs by platform, such as the font size.
Where another line still decides the value, such as a `theme` line for
Appearance or a `font` line for Font size, Reset adds the default after it and
keeps that line. Reset saves in one step: if the file cannot be saved, the
file and the option stay as they were. If it is saved but the system cannot
confirm it reached the disk, the reset applies and a notification warns that
it could be lost if the computer stops suddenly. Reset keeps lines of spaces
or tabs; it takes only the one empty line Kettle added before a setting it
appended.
Where a row is too narrow for the word, Reset shows as an anticlockwise-arrow icon, and on
the narrowest rows it is left out (Delete still resets). Below a panel width
of 640 pixels, categories become a
horizontal strip above the options. When categories overflow, click the left
or right overflow arrow, or scroll over the strip, to page toward earlier or
later categories. The selected category stays visible. Long labels, descriptions
and values shorten with an ellipsis.

## Finding an option

Click **Search settings**, or press **Cmd+F** on macOS or **Ctrl+F** elsewhere.
With `vim-menu-nav` enabled, **/** also focuses the search field. Type to match
labels, descriptions or config keys across every category. Matching ignores
case and Spanish accents. While a query is typed the title reads **Search
results** and no category is marked as open. Results stay grouped by category; **Enter** or
**Down** moves from the search field into the results. Normal navigation and
value editing work there too; Home, End and the page keys stop at the first
and last results. A search with no matches shows **No settings
match**; **Tab** then leaves the search for the next category. **Esc** clears
the query; another **Esc** closes Settings. A search cleared from its field,
without moving into a result, leaves the highlight where it was when the field
was focused, on a result chosen before that included. Clicking a
category clears the search and opens that category. Focusing Search through
assistive technology cancels any pending keybinding capture.

## Navigating

| Key | Action |
|---|---|
| ↑ / ↓ | Move between options (skips options that don't apply) |
| Home / End | First / last option |
| Page Up / Page Down | Move a page: the options in view, less one |
| ← / → | Change the highlighted option; ← turns a switch off and → turns it on |
| Shift+← / Shift+→ | Change a number ten steps at a time |
| Delete / Backspace | Reset the highlighted setting to its default, as its Reset button does (not the theme, GPU, quick-terminal hotkey or text rows) |
| Space / Enter | Toggle / cycle the highlighted option; on the Theme row, open the theme picker. Numbers change with the arrows only |
| Tab / Shift+Tab | Next / previous category |
| Esc | Clear a search query, or close if the query is empty |

The panel is also fully **mouse-driven**. Under the pointer, an option or a
category lights up with a faint tint of the theme's selection colour, without
the bar that marks the highlighted option, and Reset, a choice's ‹ › control
and a switch darken or lighten like a dialog button, on the highlighted option
too; the highlight itself stays where the
keyboard put it. **Left-click** a row to cycle its
value forward, **right-click** to cycle back, **scroll-wheel** over a row to
adjust it, **left-click Reset** to restore a changed row's default, **click
a category** to switch pages, and **click outside** the panel to close. A
right-click or the wheel over Reset acts on the row as anywhere else on it.
Screen readers get one Change button for the highlighted row ("Change Font
size"), over its value control, which changes the row as a left-click on it
does (Space does the same to a switch, a choice or a text row; a number steps
up, as → steps it), and one Reset button, named for the row and the default it restores ("Reset Font size
to 14 px") and marked unavailable while the row holds that default. Pressing,
focusing or selecting a row with a screen reader only highlights it: the
platforms send the same request for selecting a row as for pressing it, so a
row's own press never changes its value. While a shortcut row captures a
chord, its Change button is unavailable. Each row is read with its value
(a choice's current choice, a switch's On or Off); on Linux a switch is also
reported checked or not checked. The locked macOS and Windows adapters cannot
carry that state on a list row, so VoiceOver and Narrator hear the On or Off.
On Linux and Windows each row also gives its place among the rows the list
shows, such as 3 of 12; the locked macOS adapter does not pass that on.
Rows scrolled out of the panel stay reachable with a screen reader's cursor;
moving to one selects it and scrolls it into view. (A left-click on a keybind
row, or its Change button, starts capture; on the image-path row it opens an
inline text prompt, and on the Theme row the theme picker.)

With **`vim-menu-nav`** on (the default), the panel also takes vim keys:
`j`/`k` move between options, `h`/`l` change the highlighted option, `g`/`G`
jump to the first/last option, `Ctrl+d`/`Ctrl+u` move half the options in view, and
Shift+`h`/`l` change a number ten steps at a time. Like
the arrows, these jumps skip options that don't apply, as does a new category
opened with Tab or a click. The
same scheme works in the right-click context menu and the new-tab dropdown,
where `h` closes or pops a submenu and `l` drills in or activates. `y`/`n`
answer confirm dialogs. In the Confirm paste dialog `y` only takes Paste
without controls, and only when that text cannot run a command by itself:
every receiving program has bracketed paste on, or the text is one line.
Otherwise `y` does nothing, so a letter typed ahead cannot run anything.
Text-input overlays with a selection (palette, search, layout picker) step
with `Ctrl+j`/`Ctrl+k` (or `Ctrl+n`/`Ctrl+p`) so plain letters keep typing. Turn it off with `vim-menu-nav = false`.

Changes are written to your config file, shown by `kettle --config-path`. Most
apply immediately. A failed save reports that the setting was not applied; an inline
text edit stays open so you can retry. GPU changes apply after restarting Kettle. Completion changes
apply to new shells. Text / Rendering has a Grapheme clustering toggle (on by
default); it applies only to new terminals. Its Built-in box drawing toggle (on
by default, `builtin-box-drawing`) applies at once. Opacity, background type, and blur apply at once
when the window can already show them; only an opaque window turning translucent, or blur turned on in
a window opened without it, needs a new window.
The footer lists the keys, each beside what it does, with a dot between one
key and the next; a narrow window wraps the list between keys. Below it, the
footer shows dependencies for the focused row and pending changes. Notes
keep reserved space below scrolling fields when space permits. In short windows,
the panel reduces spacing and hides the repeated category title to retain the
focused option. At the shortest supported heights, Search and categories share
one header row, and result group headings give way to the editable option.

Labels and display values use sentence case. Theme and GPU names retain their
spelling. Quantities use a space before the unit, for example `13 px`, `6 px`,
`120 MB`, `24 h`, and `10 s`. Percentages use `99%`. Config tokens do not change.
Labels and descriptions sit to the left of the value controls. The active
category uses the same selection highlight as menus. Search, category controls,
and the right pane footer stay in place while the focused option scrolls into
view. The panel uses 72% of the window width (560-980 logical pixels) and 84% of
its height (360-820 logical pixels), with at least 16 pixels of margin on each side.

The panel uses logical pixels for its size limits, margins, spacing, strokes and
sidebar breakpoint, multiplied by the window's backing scale. Font size is
independent of that scale. The sidebar appears when the panel is at least 640
logical pixels wide. Hints move below its categories only when all categories
and complete key/action pairs fit; otherwise they wrap between pairs in the
content footer. Notices remain in the content footer.

With the default bundled font and no notice, Appearance shows 12 rows on the
1600x968 Linux rendering surface, 10 at 1280x820 on Linux and macOS, and 8 at
640x820. Those counts apply at both 1x and 2x. A notice can reduce the count;
navigation keeps the selected field visible under its section heading.
Bundled-family field labels, headings and the title use the bundled bold face
on the first Settings frame. Custom font families depend on their installed
faces. Number and text values have filled wells; choices retain outlines.
Reset shares an outline with its number or choice, while switches keep a
four-logical-pixel gap. Free text, Theme, GPU pin, and the quick-terminal
hotkey have no Reset.

## What's in the panel

### Appearance

#### Colors and text

| Option | Config key | Notes |
|---|---|---|
| Appearance | `theme-mode` | Follow system (default), Light, Dark or Fixed theme. Fixed theme keeps the current palette; existing configs with `theme` alone remain fixed |
| Theme | `theme`, `light-theme` or `dark-theme` | curated list: Kettle's default pair (TokyoNight Night, Kettle Day) and the most popular themes; ←/→ and the wheel live-preview each, stepping through the popular themes of the current theme's appearance (dark or light) from one look to the most similar next. Enter, Space or a click opens the [theme picker](#theme-picker), which searches the full 500+-theme bundle. `NextTheme`/`PrevTheme` and a `theme =` line in your config reach every theme too |
| Minimum contrast | `minimum-contrast` | Off (default) · 3 · 4.5 · 7, each a ratio to 1; lifts terminal text colours toward white or black until each reads at that ratio on its background. A ratio set by hand in the config (such as 2.5) shows as it is until you step it. The theme picker's **Contrast:** button steps the same values |
| Font size | `font-size` | 6–72 px |

#### Window

| Option | Config key | Notes |
|---|---|---|
| Background opacity | `background-opacity` | 20–100% (stored as 0.0–1.0) |
| Window blur | `window-blur` | native backdrop blur where the window system supports it; changing the startup surface requires a new window. Where the session cannot blur (GNOME and other Wayland compositors without KWin's blur protocol, X11 including KDE Plasma on X11, and Windows without its system backdrop, such as Windows 10), the switch is unfilled with a hollow knob and **Unavailable** shows beside it, the row says "This session cannot blur; saved setting: On. Opacity still applies.", the footer drops its blur hint on this row and Background opacity, and background opacity still works. The switch still turns blur off, and turning it on there asks for no new window, since one would not blur either. On Wayland, for the moment (at most half a second) while Kettle asks the compositor, **Checking…** shows beside the switch instead. The switch keeps the same size as every other switch in every state |
| Window padding | `window-padding-x` | 0–40 px |
| Show pane titlebars | `show-titlebar` | On / Off |

#### Cursor

| Option | Config key | Notes |
|---|---|---|
| Cursor shape | `cursor-style` | Block · Bar · Underline; applies to running panes immediately |
| Unfocused cursor | `cursor-unfocused-style` | Hollow (default) · Hidden · Unchanged; windows and inactive split panes; applies live |
| Cursor blink | `cursor-blink` | On / Off |
| Stop blinking after | `cursor-blink-timeout` | 0–3600 s in 5 s steps; `0` never stops. Dimmed while blink is off |

### Text / Rendering

| Option | Config key | Notes |
|---|---|---|
| Grapheme clustering | `grapheme-clustering` | On / Off — joins emoji families, skin tones, flags, Indic/Thai/Lao clusters, and VS16/VS15 sequences in new terminals (mode 2027) |
| Built-in box drawing | `builtin-box-drawing` | On / Off — draws pixel-aligned box-drawing, block, Powerline, and braille glyphs directly rather than from the font; applies live |

### Background

Options that don't apply to the chosen type are dimmed and skipped; the page
dims its backdrop so the **live** wallpaper previews around the panel. See
[BACKGROUNDS.md](BACKGROUNDS.md).

| Option | Config key | Notes |
|---|---|---|
| Background | `background-type` | Solid color · Image · Starfield (animated) · Transparent |
| Image file | `background-image` | the wallpaper path — **editable inline** here (Enter to open the prompt, type a path, Enter to save). Only for `image` |
| Animation | `background-animation` | Always (default) · When focused · Off — how a starfield / animated image plays; reduced motion holds it still |
| Interface bar color | `chrome-background` | Theme · Automatic (from wallpaper) · Black · White |

### Behavior

#### General

| Option | Config key | Notes |
|---|---|---|
| Language | `language` | Automatic · English · Español; each language is named in itself. Applies when Kettle restarts, and the footer says so once the choice differs from the running language |
| Bell | `bell` | Off · Visual flash · Attention · Visual flash and attention. Visual also marks the active tab while a bell in the pane you are looking at is unanswered |
| Completion overlay | `completion-overlay` | Automatic · Off; applies to new shells |
| Updates | `update-policy` | Off · Notify · Install automatically (config default: `auto`) |
| Update check interval | `update-check-interval-hours` | 1–720 h — how often the background check runs (default 24 = daily) |

#### Mouse and keyboard

| Option | Config key | Notes |
|---|---|---|
| Focus mode | `focus` | Click to focus · Follows mouse · System default |
| Hide mouse while typing | `mouse-hide-while-typing` | On / Off |
| Vim menu navigation | `vim-menu-nav` | On / Off — hjkl & friends in menus/overlays (see [Navigating](#navigating)) |

#### Scrolling

| Option | Config key | Notes |
|---|---|---|
| Scrollbar | `scrollbar` | Hidden · Automatic · Always |
| Scrollbar width | `scrollbar-width` | 2–40 px — the overlay scrollbar's thumb/track width |
| Scrollback lines | `scrollback` | 0–100000 |
| Scrollback memory | `scrollback-bytes` | 0–1024 MB; 0 disables the byte cap |

#### Clipboard

| Option | Config key | Notes |
|---|---|---|
| Copy on selection | `copy-on-select` | On / Off; its description lists Option/Alt-drag for blocks and Shift-click to extend |
| Trim trailing spaces on copy | `copy-trim-whitespace` | On (default) drops trailing whitespace at each copied line's end. Off copies the selection exactly as displayed |
| Paste protection | `paste-protection` | Automatic (default) · Always · Off: when Kettle asks before pasting text. The Confirm paste dialog's "Paste settings…" link opens Settings on this row |
| Clipboard access by programs | `osc52` | Off · Copy only (default) · Read only · Copy and read: what OSC 52 lets a program in a pane do with the clipboard. Read only and Copy and read let a remote program read it |

### Search

| Option | Config key | Notes |
|---|---|---|
| Wrap at boundaries | `search-wrap` | On / Off — when on, Next after the last result wraps to the first (and Previous wraps in reverse) |
| Case mode | `search-case-sensitive` | **Smart** (ignore case until uppercase) · **Match** (always case-sensitive) · **Ignore** (always case-insensitive) |
| Invert default direction | `invert-search` | On / Off — flips `Enter` to backward and `Shift+Enter` to forward; explicit Next / Previous do not change |

These are the same persistent controls shown in the `Ctrl+Shift+F` bottom bar.
The bar also has Previous, Next, and Close controls and a grapheme-aware editor.
It accepts strict Rust regular expressions up to 4096 UTF-8 bytes and reports a
compact state instead of an eager global match count. Valid expressions beyond
the engine-size ceiling show **Pattern too complex**. **Results limited** means
a pathological logical line, output-interrupted explicit navigation, or the
65,536-span nearby projection made ordering uncertain; ordinary work-budget
yields resume without that warning. See
[CONFIG.md#scrollback-search](CONFIG.md#scrollback-search) for shortcuts,
history-scan bounds, and TUI behavior.

### Tabs

| Option | Config key | Notes |
|---|---|---|
| Tab bar | `tab-bar` | Hidden · Automatic (multiple tabs) · Always |
| Tab bar position | `tab-bar-position` | Top · Bottom (Left/Right vertical bars are config-only for now) |
| Minimum tab width | `tab-min-width` | 40–600 logical px — tabs fill the bar evenly; below this the bar overflows and scrolls |
| Scrollable tab bar | `scroll-tabbar` | On / Off — `‹ ›` arrows + wheel scroll when tabs overflow |
| Close button on tabs | `close-button-on-tab` | On / Off |
| Detachable tabs | `detachable-tabs` | On / Off — drag a tab out into its own window |

### Graphics

| Option | Config key | Notes |
|---|---|---|
| Renderer | `renderer` | Automatic · CPU · GPU. **Default: Automatic** (the CPU on Linux, the GPU elsewhere). CPU is Linux-only. Applies on the next launch; every window follows the first one's renderer |
| GPU preference | `gpu-power-preference` | Automatic · Low power (integrated) · High performance. **Default: Automatic** (platform/wgpu chooses). Pick `high` only when you want dedicated-GPU render headroom on hybrid hardware |
| GPU device | `gpu-device-id` + `gpu-vendor-id` + `gpu-name` | Pin a *specific* detected GPU, or **Automatic**. The list is the GPUs found on this machine |
| GPU backend | `gpu-backend` | Automatic · DirectX 12 · Vulkan · Metal · OpenGL |
| Force software rendering | `gpu-force-software` | On / Off — debugging fallback (slow) |

A footer line shows the **Active GPU** in use right now, or, for windows drawn
on the CPU, **Active renderer: CPU** with its presenter. On the CPU renderer the
GPU device list holds only **Automatic**: listing adapters would load a GPU
driver into the process. Renderer and GPU changes take effect on the **next
launch** (the GPU/surface graph can't hot-swap). While a saved graphics setting
differs from the one Kettle started with, the footer says "Restart Kettle to
apply graphics changes.", however the change was made and however often
Settings is reopened, until Kettle restarts or the setting is put back. A
recovery from a lost GPU device builds the new device with the saved GPU
settings, so the note goes then for each one the device it got honours; a
pin, backend or power preference the recovery passed over, and a renderer
change, still wait. A
background opacity, type or blur change that this window was not opened able
to show says "Restart Kettle or open a new window to apply pending changes."
instead. The GPU picker persists the selection per application.

### Agents

| Option | Config key | Notes |
|---|---|---|
| Agent previews | `agent-display` | On / Off — lets AI agents show media in Kettle without reading the screen or typing. Turning it on applies at once, also for agents already connected; turning it off applies when Kettle restarts |
| Claude Code previews | `agent-display-claude-code` | On / Off: Claude Code started in a new pane gets Kettle's plugin. On Linux, Kettle also offers a `claude` launch function for cards. Needs agent previews; a `claude` function you define or can autoload still wins, and `kettle agent-setup --status` reports it. Aliases are not checked; fish abbreviations do not suppress Kettle's function. See [Wrapping your own claude or codex function](AGENT.md#wrapping-your-own-claude-or-codex-function). Panes already open keep what they started with |
| Codex previews | `agent-display-codex` | On / Off: zsh and fish started in a new pane define `codex`, which starts Codex with Kettle's display server. Needs agent previews; a `codex` function you define or can autoload still wins, and `kettle agent-setup --status` reports it. Aliases are not checked; fish abbreviations do not suppress Kettle's function. See [Wrapping your own claude or codex function](AGENT.md#wrapping-your-own-claude-or-codex-function). Panes already open keep what they started with |
| agy previews | `agent-display-agy` | On / Off — enables Kettle's explicitly installed agy display plugin. Install with `kettle agent-setup --agent agy --install`, then start a new agy session. Visual artifacts reach the media shelf; agy does not support Kettle inline hook cards. Needs agent previews |
| Add kettle to PATH | `add-kettle-to-path` | Automatic / Off — a new pane on macOS or Linux whose `PATH` has no `kettle` gets this Kettle's folder appended, after your commands. Panes already open keep theirs |

The footer explains the row's effect right now: what turning it on or off does;
that a restart is needed to turn previews off; that a launch option
(`--agent-display off`, or `--agent-server off` alone) keeps them off; that
`agent-server = full` already includes previews; or that Kettle could not start
its agent server. On the Claude Code row it says what the setting applies to,
that agent previews must be on, or why new panes get no plugin: Claude Code's
managed settings forbid plugins from the environment, Kettle is running from
a temporary translocated copy, Kettle could not write or check its plugin, or
the system cannot run the check yet. Agent control itself (`agent-server`)
stays in the config file, because it grants reading and typing and applies at
launch.

### Keybinds

Rebind common actions interactively and search them by name, config action,
bound chord, or **Unbound**. Each row shows the chord currently bound to that
action, matching the menus and command palette (on macOS the `Cmd` chord where
available). Press **Enter**, **Space**, or click a row, then press the new chord
you want. Pressing **Backspace** or **Delete** without modifiers while capturing
unbinds the action; pressing **Delete** or **Backspace** while highlighted (or
clicking **Reset**) restores Kettle's default chords for that action. Rebinding to
a chord already owned by another action opens a confirmation dialog instead of
stealing it silently. Pressing **Esc** cancels capture, and a non-F/Menu key
without a modifier shows **Add a modifier, Esc to cancel**.

Actions are grouped across panes, tabs, tools, scrolling, text size, and
clipboard:

- **Panes:** Split right, Split down, Close pane, Zoom pane, Focus left pane, Focus right pane, Focus pane above, Focus pane below, Equalize splits
- **Tabs:** New tab, Close tab, Next tab, Previous tab, New window, Close window
- **Tools:** Search, Command palette, Open settings, Theme picker, Connect via SSH, Quick-select hints, Toggle Vi mode, Reload config
- **Scrolling:** Previous prompt, Next prompt, Clear scrollback
- **Text size:** Increase font size, Decrease font size, Reset font size
- **Clipboard:** Copy, Paste, Select all

### Sessions

| Option | Config key | Notes |
|---|---|---|
| Restore session | `restore-session` | Automatic: macOS window settings; restores on Linux; off on Windows. On and Off override this |
| Restored output lines | `restore-scrollback-lines` | 0–10000 per pane, default 1000; 0 removes saved output. Primary screen plus scrollback, 8 MiB total |
| Save remote output | `restore-scrollback-remote` | Off by default; opt in to storing remote output locally |

See [Session restore](SESSION-RESTORE.md) for what survives and its privacy limits.

### Quick terminal

| Option | Config key | Notes |
|---|---|---|
| Global hotkey | `quick-terminal-hotkey` | Chord to toggle the quick terminal; Delete clears. On Wayland (GNOME/KDE), registers via the GlobalShortcuts portal and shows the desktop-managed shortcut |
| Position | `quick-terminal-position` | Top · Bottom · Left · Right · Center (Wayland compositors choose placement) |
| Size | `quick-terminal-size` | 1–100% in 5% steps — screen percent (height at top/bottom, width at left/right, both at center; 100% requests maximization on Wayland) |
| Animation | `quick-terminal-animation` | On / Off — slide into view unless motion is reduced |
| Hide when switching apps | `quick-terminal-autohide` | On / Off — hide when another app gains focus while keeping tabs and splits running |

## Beyond the panel

The panel covers the most-used options; kettle has many more config keys
(themes, colors, keybinds, shell command, SSH hosts, triggers, plugins, …).
For those, edit the config file directly — the full reference is in
[CONFIG.md](CONFIG.md). You can jump straight to it from kettle with
**right-click → Preferences ▸ Advanced… (open config with default app)**.
The pre-negotiation Enter fallback `modify-other-keys = auto|always|off` is one of
these config-only options; edits still reload immediately for every open pane.

### Theme picker

The theme picker lists every bundled theme. Type part of a name to filter them,
or move with ↑/↓; the window wears the selected theme while you browse. Moving
the pointer onto a row selects it too, and the window wears that theme once
the pointer rests there for a moment, so sweeping across the list does not
flash every theme (moving off the row first leaves the window's theme as it
was); a still pointer never takes the selection from the keys. Enter
keeps it and writes it to your config file, and Esc puts back the theme you
started with, or, if the system or the schedule switched sides while the
picker was open, that side's theme. The prompt names the side a pick saves
to: **light theme:** or **dark theme:**. Following the system saves a pick
to the active side and keeps following. Forced Light/Dark modes also update their own side; Fixed
theme writes `theme`, and there Tab and Shift+Tab move down and up a row. With
`theme-schedule` set, the schedule picks the side, so a pick saves to the side
it wears now, whatever the mode. To change the other side's theme, press Tab
or Shift+Tab (the hint reads "Tab: light theme" or "Tab: dark theme", and a
narrow header leaves that part out first), or click its name on the status
line under the list: the list moves to that side's theme, clearing anything
typed, and the window previews it, and Enter (shown as "save for light
appearance" or "save for dark appearance") writes `light-theme` or
`dark-theme` only and puts the window back on the theme it wore. Esc still
puts back the theme you started
with. With nothing typed, the themes of your current theme's appearance come
first, each followed by the most similar one, so the arrows never jump
between a dark and a light palette until the end of the list; each
row says whether its theme is dark or light and shows a strip of its colours
(background, text and six accent colours), and your current theme is ticked.
When the window is too narrow for every row's strip, no row shows one, so names
are never shortened for it. Open it from the Settings **Theme** row (Enter or a
click), **right-click → Theme…**, the command palette's **Choose theme…**, or
the bindable `open_theme_picker` action. Opened from Settings, it covers the
panel and returns to it when it closes.

Under the list, a sample card shows the highlighted theme as the terminal
would draw it: a prompt, an `ls -l` listing, a diff and all 16 palette
colours, in the theme's own colours with your colour overrides and
`minimum-contrast` applied. Its last line reads the contrast of the theme's
text and of its least readable palette colour (slots 1-7 and 9-15) against
its background, with that colour's swatch and number; a warning dot follows
when it is below 3:1, and with a minimum contrast set it also counts the
colours the terminal lifts. Below the card, a status line says how the theme is
chosen (**Follow system**, **Follow schedule** when `theme-schedule` is set,
Light, Dark or Fixed theme) and names the dark and the light theme, with a
dot and an underline on the side a pick saves to (a click on a side chooses
it; a screen reader offers both as radio buttons in one group); a fixed theme
shows only **Theme:**. The **Contrast:** button on it (a button to a screen
reader too) steps `minimum-contrast` through Off, 3:1, 4.5:1 and 7:1 and
saves it at once, like the Settings row. It is not part of the preview: Esc
puts back the theme only, not the contrast. The footer gives way so the list
keeps at least four rows: on a short window the card is left out first, then
one status line. A window too narrow for them leaves them out rather than
cutting them, except that a long mode label (such as Spanish "Seguir el
sistema" beside "Contraste: Desactivado") is shortened with "…" to make room
for the button on a narrow picker. The list shows up to 14 rows, and a
screen reader reads the card and status as one line.

> **Tip:** for keybinds beyond the curated list (or to unbind a default),
> edit the config file directly (`keybind = ctrl+shift+e = split_right`,
> `keybind = ctrl+shift+e = unbind`) and check your effective bindings any
> time with `kettle --list-keybinds`.

While Settings or a picker is open, the transient window-size chip is hidden.
Picker cards reduce their outer spacing on short windows so the query header
and at least one result remain visible down to a 120-pixel window height.

The default **Scrollback memory** is **64 MB** per pane. The separate default
**Scrollback lines** cap remains 10,000; either cap can trim the oldest history.
The search bar's **Regex** button (`Alt+R` on Linux and Windows, `Cmd+Alt+R`
on macOS) changes the current search between regex and literal text without
changing a saved preference.
