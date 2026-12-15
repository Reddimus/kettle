# kettle 🫖

Kettle is a fast terminal for macOS, Linux and Windows 11 x64. Windows
support returns in 6.2.0 with native ConPTY.
Open tabs, split panes and restore sessions. On macOS and Linux, you can
also preview images, diagrams, documents and videos alongside your coding agents.

![Kettle on macOS with terminal output beside an SVG preview](docs/images/kettle-hero.png)

*Kettle 6.0 on macOS with TokyoNight Night. [Capture notes](docs/images/README.md)*

[![CI](https://github.com/Reddimus/kettle/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/Reddimus/kettle/actions/workflows/ci.yml)
[![Audit](https://github.com/Reddimus/kettle/actions/workflows/audit.yml/badge.svg?branch=main)](https://github.com/Reddimus/kettle/actions/workflows/audit.yml)
[![Latest release](https://img.shields.io/github/v/release/Reddimus/kettle?label=release&color=blue)](https://github.com/Reddimus/kettle/releases/latest)
[![MSRV](https://img.shields.io/badge/MSRV-1.95-blue?logo=rust)](Cargo.toml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Sponsor](https://img.shields.io/badge/Sponsor-GitHub%20Sponsors-ea4aaa?logo=githubsponsors&logoColor=white)](https://github.com/sponsors/Reddimus)

See [Configuration](docs/CONFIG.md#platform-titlebars) for platform titlebars
and how to switch to system window frames.

## See it in action

| Live theme picker & contrast preview | Command palette, splits, zoom & regex search |
| --- | --- |
| ![Live theme picker cycling across dark and light themes with contrast readout](docs/images/demo-themes.gif)<br>*Type to filter; each theme applies as you move and shows its contrast. `Esc` restores yours.* | ![Command palette opening splits, zooming a pane, and running live search](docs/images/demo-splits-search.gif)<br>*`Ctrl+Shift+K` finds the split commands, `Ctrl+Shift+X` zooms a pane, `Ctrl+Shift+F` searches.* |
| **Automatic shell integration & exit gutters** | **Typography, truecolor, emoji, ligatures & RTL** |
| ![Prompt navigation with green and red exit gutters, arrival wash, and jump pill](docs/images/demo-shell-integration.gif)<br>*Green and red marks show how each command ended; `Ctrl+Up`/`Ctrl+Down` (`Cmd+Up`/`Cmd+Down` on macOS) jump between prompts.* | ![SGR underlines, truecolor, box drawing, emoji, CJK, ligatures, RTL bidi, and OSC 8 links](docs/images/text-rendering.png) |

## Install

| Platform | Download ([releases](https://github.com/Reddimus/kettle/releases)) | Setup |
| --- | --- | --- |
| macOS 11+ | `kettle-macos-universal.zip` | Drag `kettle.app` to `~/Applications` |
| Linux (glibc 2.35+) | `kettle-linux-*.tar.gz` | Run the installer below |
| Windows 11 x64 (from 6.2.0) | `kettle-windows-x86_64.zip` | [Verify the ZIP and install with Windows PowerShell](docs/INSTALL.md#windows-11-x64) |

The Linux installer verifies the release signature and installs into
`~/.local` without `sudo`:

```sh
curl -fsSL https://raw.githubusercontent.com/Reddimus/kettle/main/scripts/install-online.sh | sh
```

See [Installation](docs/INSTALL.md) for Nix packages, source builds, SHA-256
verification, and uninstall steps.

By default, Kettle checks daily and installs signed updates for your next launch.
Run `kettle --check-update` to check now. See [Updates](docs/UPDATES.md#automatic-updates)
for `update-policy` options.

## Quick start

1. Launch Kettle from your application menu or run `kettle`.
2. Split the current pane with `Ctrl+Shift+E` (side by side) or `Ctrl+Shift+O`
   (top and bottom), or open a tab with `Ctrl+Shift+T`.
3. Open **Settings** with `Ctrl+,`. To set up a global hotkey window, configure
   **Quick terminal** there and run `kettle quick-terminal`.

Kettle loads [shell integration](docs/SHELL-INTEGRATION.md) automatically
for Bash, Zsh and Fish on macOS and Linux and for
[PowerShell on Windows](docs/SHELL-INTEGRATION.md#windows-installer).
Use [manual setup](docs/SHELL-INTEGRATION.md#enabling-it-manually-in-your-shell)
for macOS system Bash 3.2 or a shell inside WSL.

```mermaid
flowchart LR
    accTitle: Shell integration
    accDescr: Bash, Zsh, Fish and PowerShell send prompt and folder marks that drive exit gutters, prompt jumps, folder inheritance, and completion notices.
    shell["Bash, Zsh, Fish or PowerShell"] -->|"Automatic hooks"| marks["OSC 133 prompt marks<br/>OSC 7 working folder"]
    marks --> gutter["Green/red exit gutters"]
    marks --> jump["Ctrl+Up/Down (Cmd+Up/Down on macOS) prompt jump<br/>and Select Command Output"]
    marks --> cwd["New tabs and splits<br/>inherit current folder"]
    marks --> cards["Long-command<br/>completion notices"]
```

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
| Focus pane in a direction (Linux/Windows) | `Alt+Arrow` |
| Focus pane in a direction (macOS) | `Cmd+Opt+Arrow` or `Ctrl+Cmd+Arrow` |
| Zoom or unzoom the focused pane | `Ctrl+Shift+X` |
| Find in screen and scrollback | `Ctrl+Shift+F` |
| Find across panes and tabs | `Ctrl+Alt+Shift+F` or `Cmd+Shift+F` (macOS) |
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
  (macOS) or `Alt` (Linux/Windows) to peek `1–9` tab numbers, zoom any split,
  or mirror typing across panes while close confirmations guard only running commands
  (`ask-before-closing = busy`, with **Don't ask again**).
- **Session restore:** Automatically reopen windows, splits, directories, and
  recent output (remote panes stay excluded unless enabled). On Windows,
  set `restore-session = true` to enable this.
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
- **Safe clipboard, links, and large scrollback:** Automatic paste confirmation
  flags hidden control characters, configurable `paste-max-bytes` handles large
  pastes cleanly, LZ4-compressed cold scrollback with lazy reflow keeps
  million-line histories compact and fast to resize, and quick-select hints
  (`Ctrl+Shift+H`) open or copy on-screen URLs and paths.
  [Clipboard and paste](docs/CLIPBOARD-AND-PASTE.md) ·
  [Performance](docs/PERFORMANCE.md)

| Light mode, tabs, splits & quick-select hints (macOS) | Searchable Settings overlay (Linux / GNOME) |
| --- | --- |
| ![Kettle in TokyoNight Day light mode with three tabs, splits, and quick-select hint labels](docs/images/light-theme-workspace.png) | ![Kettle Settings overlay on Linux showing Appearance controls and keyboard navigation](docs/images/settings-appearance.png) |

## Agent previews

On macOS or Linux, enable **Settings → Agents → Agent previews** and follow
the setup for [Claude Code](docs/AGENT.md#kettles-claude-code-plugin),
[Codex](docs/AGENT.md#kettle-defines-it-for-you), or [agy on macOS](docs/AGENT.md#agys-native-plugin).

From any shell or script, run `kettle show plot.png` to place an image, diagram,
Markdown document, PDF, or video on the pane's media shelf, or run
`kettle show --inline plot.png` to embed a preview card beneath your command.
Click any card to inspect it, press `Esc` to close, or **Pin** it beside the terminal. Press `K` to
play or pause video and short GIF, APNG or WebP animations.

```mermaid
flowchart LR
    accTitle: How agent previews reach the screen
    accDescr: An agent or shell calls kettle show, the opt-in control server passes it to a sandboxed media worker, and the result appears beside the terminal.
    caller["Coding agent or shell<br/>Claude Code · Codex · agy · scripts"] -->|"kettle show / mcp / ctl"| ipc["Local IPC control server<br/>(opt-in, user-private socket)"]
    ipc --> worker["Sandboxed kettle-media-worker<br/>Seatbelt (macOS) · Landlock + seccomp (Linux)<br/>Images · SVG · Mermaid · Markdown · PDF · Video"]
    worker -->|"Bounded RGBA frames"| view["Pane shelf · Inline card<br/>Centered viewer · Pinned side lane"]
```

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
See [Source builds](docs/INSTALL.md#from-source) for platform prerequisites.

```sh
git clone https://github.com/Reddimus/kettle
cd kettle
just run        # build and launch Kettle
just test       # run the test suite
just gauntlet   # run pre-PR checks
```

### Architecture at a glance

Kettle separates untrusted byte parsing, terminal grid state, rendering, local
IPC, and media decoding across focused Rust workspace crates:

```mermaid
flowchart LR
    accTitle: Kettle's crates at a glance
    accDescr: PTY bytes flow through kettle-vt, kettle-core, and kettle-render into kettle-ui, which also uses the config, control, and update crates and an isolated media worker.
    pty["Shell / PTY"] --> vt["kettle-vt<br/>kitty · Sixel · iTerm2<br/>OSC 7 / 133 extractor"]
    vt --> core["kettle-core<br/>VT grid · LZ4 scrollback<br/>search · links · hints"]
    core --> render["kettle-render<br/>Metal on macOS · DX12 first on Windows<br/>Linux CPU default, GPU opt-in"]
    cfg["kettle-config &amp; kettle-i18n<br/>500+ themes · keybinds · EN/ES"] --> ui["kettle-ui<br/>multi-window · tabs · splits<br/>palette · settings · viewer"]
    ctl["kettle-ctl &amp; kettle-update<br/>local IPC · signed updates"] --> ui
    render --> ui
    ui <-->|"Bounded frames"| worker["kettle-media-worker<br/>macOS and Linux"]
```

See [Contributing](CONTRIBUTING.md) for crate ownership and the
[checks to run before a pull request](CONTRIBUTING.md#pull-request-checklist),
[Architecture](docs/ARCHITECTURE.md) for cross-crate invariants, and
[Testing](docs/TESTING.md) for strict and native test gates.

## Documentation

- **Setup:** [Getting started](docs/GETTING-STARTED.md) ·
  [Installation](docs/INSTALL.md) · [Updates](docs/UPDATES.md) ·
  [Troubleshooting](docs/GETTING-STARTED.md#6-troubleshooting)
- **Help:** [Support](SUPPORT.md)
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
