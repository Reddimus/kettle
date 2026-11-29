# kettle 🫖

[![CI](https://github.com/Reddimus/kettle/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/Reddimus/kettle/actions/workflows/ci.yml)
[![Audit](https://github.com/Reddimus/kettle/actions/workflows/audit.yml/badge.svg?branch=main)](https://github.com/Reddimus/kettle/actions/workflows/audit.yml)
[![Latest release](https://img.shields.io/github/v/release/Reddimus/kettle?label=release&color=blue)](https://github.com/Reddimus/kettle/releases/latest)
[![MSRV](https://img.shields.io/badge/MSRV-1.95-blue?logo=rust)](Cargo.toml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

Kettle is a fast, GPU-accelerated terminal for macOS and Linux. Open tabs and
split panes, restore previous sessions, and preview images, diagrams, documents,
and videos alongside your coding agents.

![Kettle on macOS with terminal output beside an SVG preview](docs/images/kettle-hero.png)

*TokyoNight Night on macOS. On GNOME/Wayland, Kettle renders a `46 px` rounded-top Yaru header (`+ ⌄` split button, `Find`, `≡`, portal window controls) and a full-width `36 px` multi-tab strip, using CPU rendering by default (`renderer = auto`); macOS and Windows use GPU rendering. Set `macos-titlebar-style = native` or `linux-titlebar-style = native` for system frames. [Capture notes](docs/images/README.md) · [Titlebar options](docs/CONFIG.md#platform-titlebars)*

## Install

| Platform | Download ([latest release](https://github.com/Reddimus/kettle/releases/latest)) | Setup |
| --- | --- | --- |
| macOS 11+ | `kettle-macos-universal.zip` | Drag `kettle.app` to `~/Applications` |
| Linux (glibc 2.35+) | `kettle-linux-*.tar.gz` | Run the installer below |

The Linux installer verifies the release signature and installs into
`~/.local` without `sudo`:

```sh
curl -fsSL https://raw.githubusercontent.com/Reddimus/kettle/main/scripts/install-online.sh | sh
```

See [Installation](docs/INSTALL.md) for Nix packages, source builds, SHA-256
verification, and uninstall steps. Windows builds ended with
[v3.3.0](docs/VERSION-HISTORY.md).

Kettle checks for signed updates daily by default and installs them for your
next launch. Run `kettle --check-update` to check immediately, or set
`update-policy = notify` or `update-policy = off` in your config. See
[Updates](docs/UPDATES.md) for details.

## Quick start

1. Launch Kettle from your application menu or run `kettle`.
2. Split the current pane with `Ctrl+Shift+E` (side by side) or `Ctrl+Shift+O`
   (top and bottom), or open a tab with `Ctrl+Shift+T`.
3. Open **Settings** with `Ctrl+,`. To set up a global hotkey window, configure
   **Quick terminal** there and run `kettle quick-terminal`.

Bash, Zsh, and Fish automatically receive prompt navigation, completed-command
status marks, and shell completion cards (macOS system Bash 3.2 requires
[manual setup](docs/SHELL-INTEGRATION.md)).

To edit settings in a file instead, run `kettle --write-default-config` to
create one, `kettle --config-path` to locate it, and `kettle --check-config`
to validate your edits. Saved changes reload live.

## Common keys

| Action | Key |
| --- | --- |
| New tab | `Ctrl+Shift+T` |
| Split left or right | `Ctrl+Shift+E` |
| Split top or bottom | `Ctrl+Shift+O` |
| Focus next or previous pane | `Ctrl+Shift+N` or `Ctrl+Shift+P` |
| Focus pane in a direction (Linux) | `Alt+Arrow` |
| Focus pane in a direction (macOS) | `Cmd+Opt+Arrow` or `Ctrl+Cmd+Arrow` |
| Zoom or unzoom the focused pane | `Ctrl+Shift+X` |
| Find in screen and scrollback | `Ctrl+Shift+F` |
| Toggle regex search | `Alt+R` (Linux/Windows), `Cmd+Alt+R` (macOS) |
| Command palette | `Ctrl+Shift+K` |
| Copy or paste | `Ctrl+Shift+C` or `Ctrl+Shift+V` |
| Settings | `Ctrl+,` |

On macOS, familiar `Cmd` shortcuts also work out of the box (`Cmd+T`, `Cmd+D`,
`Shift+Cmd+D`, `Cmd+C/V`, `Cmd+F`, `Cmd+,`). Open **Keyboard Shortcuts** from
the Help or new-tab menu, or run `kettle --list-keybinds`, to browse every bound
command. See [Getting started](docs/GETTING-STARTED.md) for more.

## Highlights

- **Tabs, splits, and broadcast input:** Drag tabs between windows, hold `Cmd`
  (macOS) or `Alt` (Linux) to peek `1–9` tab numbers, zoom any split, or mirror
  typing across panes while close confirmations guard only running commands
  (`ask-before-closing = busy`, with **Don't ask again**).
- **Session restore:** Automatically reopen windows, splits, directories, and
  recent output (remote panes stay excluded unless enabled).
  [Session restore](docs/SESSION-RESTORE.md)
- **Profiles, layouts, and SSH:** Launch isolated config profiles, save workspace
  layouts, and connect to SSH hosts right from the new-tab `+ ▾` / `+ ⌄` menu.
  [Profiles, layouts, and SSH](docs/GETTING-STARTED.md#profiles-layouts-and-ssh)
- **Appearance and accessibility:** Follow system light/dark mode across 500+
  themes with a bundled Nerd Font, minimum-contrast lifting, English/Spanish UI,
  and full screen-reader support. [Settings](docs/SETTINGS.md)
- **Graphics and recording:** Render kitty, iTerm2, and Sixel graphics, drag and
  drop media, or record terminal sessions cleanly.
  [Recording](docs/RECORDING.md)
- **Safe clipboard and links:** Automatic paste confirmation flags hidden
  control characters, and quick-select hints (`Ctrl+Shift+H`) open or copy
  on-screen URLs and paths. [Clipboard and paste](docs/CLIPBOARD-AND-PASTE.md)

## Agent previews

Enable **Settings → Agents → Agent previews**, then toggle the integration for
your agent:

- **Claude Code:** New panes load Kettle's plugin automatically.
- **Codex:** New `zsh` and `fish` panes wrap `codex`; approve Kettle's hooks
  when prompted.
- **agy (macOS):** Enable agy previews and run
  `kettle agent-setup --agent agy --install` for shelf previews.

From any shell or script, run `kettle show plot.png` to place an image, diagram,
PDF, or video on the pane's media shelf, or `kettle show --inline plot.png` to
embed a preview card directly beneath your command. Click any card to inspect
it, press `Esc` to close, or **Pin** it beside the terminal.

![An SVG chart in Kettle's centered viewer on Ubuntu](docs/images/media-viewer.png)

See [Automation and MCP](docs/AGENT.md) for version support, custom shell
wrappers, video controls, and the headless `kettle exec` runner.

## Privacy

Dropping or pasting media sends only its shell-quoted local path to the pane.
The control API (`kettle ctl`) and MCP server (`kettle mcp`) are off by default;
when enabled, local processes running under your user account can inspect panes
or, in `full` mode, run commands. Review the
[threat model](docs/AGENT.md#security--threat-model) before turning them on.

## Build from source

Building Kettle requires Rust 1.95 or newer and [just](https://github.com/casey/just).
Linux builds also need the packages listed under
[Source builds](docs/INSTALL.md#from-source).

```sh
git clone https://github.com/Reddimus/kettle
cd kettle
just run        # build and launch Kettle
just test       # run the test suite
just gauntlet   # run pre-PR checks
```

See [Contributing](CONTRIBUTING.md) for workflow guidelines and
[Testing](docs/TESTING.md) for strict and native test gates.

## Documentation

- **Setup:** [Getting started](docs/GETTING-STARTED.md) ·
  [Installation](docs/INSTALL.md) · [Updates](docs/UPDATES.md)
- **Customization:** [Configuration](docs/CONFIG.md) ·
  [Settings](docs/SETTINGS.md) · [Clipboard and paste](docs/CLIPBOARD-AND-PASTE.md)
- **Power features:** [Shell integration](docs/SHELL-INTEGRATION.md) ·
  [Automation and MCP](docs/AGENT.md) · [Lua plugins](docs/PLUGINS.md) ·
  [Session restore](docs/SESSION-RESTORE.md) · [Recording](docs/RECORDING.md)
- **Contributors:** [Architecture](docs/ARCHITECTURE.md) ·
  [Testing](docs/TESTING.md) · [Releasing](docs/RELEASING.md) ·
  [Security](SECURITY.md) · [Changelog](CHANGELOG.md)

## License

Kettle is licensed under the [MIT License](LICENSE). Third-party attributions
and assets live in [NOTICE](NOTICE).
