# Screenshots and animations

All visuals in this directory are captured from Kettle 6.0.0 or later with
isolated settings (`record = false`, `restore-session = false`) and no personal
environment state. PNGs are recompressed losslessly.

## Hero and Linux captures

- `kettle-hero.png` — native macOS 6.0.0 window (`macos-titlebar-style = tabs`,
  TokyoNight Night, 1380x757 points) with real `cargo test` output beside the
  pinned [terminal-pipeline.svg](terminal-pipeline.svg) preview lane.
- `media-viewer.png` — native Ubuntu 6.0.0 window showing the centered SVG media
  viewer opened from `kettle show`.

To reproduce the `kettle-hero.png` layout in an installed signed app, save this
as `capture.ini` and launch `kettle --config "$PWD/capture.ini"`:

```ini
theme = TokyoNight Night
background-opacity = 1.0
media-open-mode = lane
preview-lane-side = right
agent-display = true
```

Run `kettle show docs/images/terminal-pipeline.svg --title Pipeline` from the
repository to put this card on the media shelf, then open the shelf from the
command palette:

![The From shell to screen card: three boxes for shell and PTY, terminal state, and GPU renderer, joined by arrows, above a note that a separate worker decodes media](terminal-pipeline.svg)

A local macOS build shows no preview, because its media worker is unsigned (see
[From source](../INSTALL.md#from-source)). Capture the 1380x757-point window,
titlebar included and shadow omitted, with the OS screenshot tool
(`screencapture -o -l <window-id>` on macOS). `--screenshot` renders a synthetic
test fixture and does not capture native chrome.

## Feature gallery and animated demos

These assets are captured directly from Kettle 6.0.0's GPU renderer via the
isolated `kettle ctl` automation path (matching `scripts/capture-ui-states.py`):

- `demo-themes.gif` — interactive Theme Picker cycling through dark and light
  themes (`TokyoNight Night`, `TokyoNight Day`, `Catppuccin Mocha`,
  `Gruvbox Dark`, `Rose Pine`, `Solarized Light`, `Nord`) with live contrast
  readout.
- `demo-splits-search.gif` — Command Palette, vertical and horizontal splits,
  pane zoom (`Zoomed` indicator), and live regex search with scrollbar ticks.
- `demo-shell-integration.gif` — automatic OSC 133 shell integration with
  green/red exit-status gutters, `Ctrl+Up`/`Ctrl+Down` prompt-jump highlight
  wash, and the jump-to-bottom pill.
- `text-rendering.png` — SGR text attributes (including colored curly underlines
  and overline), 16/256/truecolor palettes, box drawing, Braille, Powerline
  glyphs, color emoji, CJK alignment, combining marks, programming ligatures,
  Arabic/Hebrew RTL bidi, and OSC 8 hyperlinks.
- `light-theme-workspace.png` — `TokyoNight Day` light theme with three native
  tabs, split panes, and active Quick-Select Hints (`Ctrl+Shift+H`).

## Docs page captures

These come from the `main` build after 6.0.0 (commit `aa51f7149`). The Linux
ones run `scripts/capture-ui-states.py`'s private, `kettle ctl`-driven capture
(1280x820, dark theme) inside a private headless GNOME Shell session
(`gnome-shell --headless --wayland`, a private D-Bus with dconf and the desktop
portals, `XDG_CURRENT_DESKTOP=GNOME`), so Kettle draws its GNOME header. That
session's portal reports only a Close button.

- `linux-tabs-header.png` (1280x124) — the top of the `tabs` state.
- `search-bar.png` (1280x308) — the bottom of a search: the fixture prints 36
  `test parser::case_NN ... ok` lines, every ninth one `FAILED`, and its ready
  marker concealed (SGR 8); the search finds `FAILED`, and `Shift+Enter` makes
  the last match current.
- `starfield-background.png` (1280x392) — the top of the `default` state with
  that fixture and `background-type = starfield` added to the config.
- `theme-dark-light.png` (832x141) — `kettle --config FILE --screenshot OUT`
  with `theme = TokyoNight Night`, then `theme = Kettle Day`; the left pane of
  each (x 2-414, y 31-172), side by side with an 8 px gap.

These come from commit `d1a9b471f` in the same GNOME session, with a Bash
prompt that shows the folder name:

- `linux-version.png` (720x400) — a new 720x400 window after
  `kettle --version`.
- `session-restored.png` (880x300) — with `restore-session = true`, a window
  split side by side where each pane ran `cd` and `cat`; Kettle was stopped
  with `SIGTERM` after its session save, then relaunched and resized to
  880x300.
- `settings-keybinds.png` (960x600) — **Settings**, then `Tab` eight times to
  the Keybinds page.

These come from PR #1141's build in the same GNOME session, with only the
bundled fonts and a Bash prompt that shows the folder name:

- `settings-appearance.png` (1280x820) — **Settings** on the Appearance page,
  opened from a `kettle` folder, with `accent-color = #7dcfff`.
- `settings-search.png` (960x600) — **Settings**, `Ctrl+F`, then `font`.

These come from commit `7efe58c74` or are crops of other images:

- `paste-protection.png` (700x368) — the paste dialog in a 1000x640 window
  under `xvfb-run` with a private `xclip` clipboard (headless GNOME Shell has
  no keyboard, so nothing can set its clipboard), after `clear` and a paste of
  `make test`, `ESC[201~` and `rm -rf build` into Bash.
- `macos-version.png` (828x88) — the top left of `kettle-hero.png`.
- `palette-spanish.png` (1010x282) — the top of
  `tests/ui-states/linux/palette-query.es.dark.default.png`.
