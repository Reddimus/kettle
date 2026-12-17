# Getting started with kettle

Set up Kettle, learn everyday shortcuts, and customize its appearance.

## 1. Install

- **Linux (no `sudo` required):**
  Check the [Linux installer requirements](INSTALL.md#linux) before running the installer.

  ```sh
  curl -fsSL https://raw.githubusercontent.com/Reddimus/kettle/main/scripts/install-online.sh | sh
  ```

  Press **Super** and type **kettle** to launch.
- **macOS:** Download `kettle-macos-universal.zip`, extract it, and drag
  `kettle.app` into `~/Applications` (or `/Applications` if writable). Official
  releases are Developer ID signed and notarized.
- **Windows 11 x64** returns in 6.2.0. Follow the
  [PowerShell installation steps](INSTALL.md#windows-11-x64), then open
  Kettle from the Start menu.

See [INSTALL.md](INSTALL.md) for Nix packages, SHA-256 verification, and
source builds.

## 2. Your first window

Kettle opens directly into your default shell. To run `kettle` CLI subcommands
from another terminal on macOS without adding it to `PATH`, call
`~/Applications/kettle.app/Contents/MacOS/kettle`.

A single-tab window hides the tab strip by default on X11 and other non-titlebar
desktops. Opening a second tab reveals it, and `tab-bar = always` keeps it
visible. Horizontal and vertical strips expose titles, close buttons, `+`, and
the options menu to screen readers.

See [Platform titlebars](CONFIG.md#platform-titlebars) for the macOS tab layout
and GNOME/Wayland window controls.

![Kettle's GNOME header with the new-tab button, the title, Find, the main menu and the close button, above a strip of three tabs](images/linux-tabs-header.png)

*A window on GNOME with three tabs open.*

Hold `Cmd` (macOS) or `Alt` (Linux or Windows) to show `1–9` tab badges.
By default, closing asks for confirmation only when a foreground command
is running. Use **Don't ask again** to disable the prompt.

If your shell or `-e` command exits with a non-zero code, the pane stays open
with **"Process exited with code N"**. Press `Enter` or click **Restart** to
re-run it with its original directory and environment, or press `Esc` / click
**Close** to dismiss it. Set `exit-behavior = hold` to keep every exited pane
open, or `exit-behavior = close` to close even failed exits automatically.

### Profiles, layouts, and SSH

Open the `▾` menu beside **New tab**, the macOS **Shell** menu, or the command
palette (`Ctrl+Shift+K`) for workspace tools:

- **Profiles (`New Window with Profile` / `--profile NAME`):** Launches a
  separate window and process so per-profile fonts, themes, and settings apply
  cleanly. If you have none yet, **Create Profile…** opens your `profiles/`
  directory; drop a `NAME.config` file there and reopen the menu.
- **Layouts (`Save Layout…` / `Open Layout…` / `--layout NAME`):** Saves open
  windows, tabs, splits, and working directories, excluding quick terminals.
  Reopening a layout starts fresh shells in those directories. Kettle can also
  restore [recent output](SESSION-RESTORE.md#recent-output) from the last session.
- **SSH launcher (`Ctrl+Shift+S`):** Search configured `ssh-host` entries and
  `Host` aliases from `~/.ssh/config`, or type a target such as
  `me@db.example.com` and press `Enter` to connect. Select **Save "…" as a
  host…** or **Remove "…" from Kettle…** with `Down` and `Enter` to manage
  saved entries (Kettle never modifies `~/.ssh/config`).
- **Broadcast input (`Ctrl+Cmd+B` on macOS, `Ctrl+Shift+G` on Windows, `Super+G`
  elsewhere):** Mirror keystrokes to a tab, window, or group. Sending panes
  show a solid broadcast outline and receiving panes show a dashed outline; use
  the menu or **Stop broadcasting input** to disarm it (unfocused windows keep
  their own broadcast armed until refocused).

See [Session restore](SESSION-RESTORE.md) for relaunch recovery and
[Configuration](CONFIG.md#profiles-and-named-layouts-in-the-ui) for file paths
and layout naming rules.

## 3. Customize appearance and settings

Press **Cmd+,** on macOS or **Ctrl+,** elsewhere (or right-click → **Settings…**)
to open **Settings**:

- `↑` / `↓` — move between options
- `←` / `→` — adjust the selected value or toggle switches
- `Tab` — switch categories (including **Agents** and **Keybinds**, where you
  can record shortcuts interactively by pressing a key chord)
- `Esc` — close the panel

![The Settings overlay on its Keybinds page: each action with its shortcut, and a footer saying Enter rebinds the highlighted one](images/settings-keybinds.png)

Settings save automatically and most apply live. See [Settings](SETTINGS.md#when-changes-apply)
for timing and [Configuration](CONFIG.md#settings-display-text) for invalid-setting notices.

**Change the font family.** Step **Font family** on the Appearance page
through your installed monospaced fonts. For a font it does not list, edit the
config file: if it does not exist, run `kettle --write-default-config`. In the
command palette (`Ctrl+Shift+K` or `Shift+Cmd+P` on macOS), choose **Open
config file with default app**. Set `font-family = Hack` (use the name of an
installed font), then save the file. If the font does not update, choose
**Reload config** in the palette. See [Configuration](CONFIG.md#keys) for more
font options.

## 4. Splits, tabs, and navigation

| Action | Shortcut |
| --- | --- |
| Split left / right | `Ctrl+Shift+E`, or `Cmd+D` (macOS) |
| Split top / bottom | `Ctrl+Shift+O`, or `Shift+Cmd+D` (macOS) |
| New tab | `Ctrl+Shift+T`, or `Cmd+T` (macOS) |
| Close pane | `Ctrl+Shift+W` |
| Close tab | `Cmd+W` (macOS). On Linux and Windows, use the tab's close button (×) or [bind close_tab](CONFIG.md#keybind-grammar) |
| Focus pane in direction (Linux) | `Alt+Arrow` (also on Windows) |
| Focus pane in direction (macOS) | `Cmd+Opt+Arrow` or `Ctrl+Cmd+Arrow` |
| Cycle panes | `Ctrl+Shift+N` / `Ctrl+Shift+P` |
| Resize focused split | `Shift+Arrow` (yielded to interactive TUIs when running) |
| Next / previous tab | `Ctrl+PageDown` / `Ctrl+PageUp`, or `Shift+Cmd+]` / `Shift+Cmd+[` (macOS) |
| Search screen + scrollback | `Ctrl+Shift+F`, or `Cmd+F` (macOS) |
| Find Across Panes & Tabs | `Ctrl+Alt+Shift+F`, or `Cmd+Shift+F` (macOS) |
| Settings | `Ctrl+,`, or `Cmd+,` (macOS) |
| Command palette | `Ctrl+Shift+K`, or `Shift+Cmd+P` (macOS) |

![Splitting panes from the command palette, searching their output, and zooming one pane](images/demo-splits-search.gif)

*`Ctrl+Shift+K` finds the split commands, `Ctrl+Shift+X` zooms a pane, `Ctrl+Shift+F` searches.*

Run `kettle --list-keybinds` or pick **Keyboard Shortcuts** in the Help or
new-tab menu to inspect every active shortcut. Empty-query command palettes
group actions by task and match descriptions once you type four or more
characters.

Kettle fits the initial window size to your screen. See [Configuration](CONFIG.md#keys)
to set a different size, or press `Ctrl+Shift+X` to zoom a split temporarily.

- On Linux and Windows, `Alt+Arrow` focuses a pane
  in that direction if one exists. Otherwise the keystroke passes straight
  to the terminal program (such as Codex word navigation). When a pane is zoomed
  or alone, `Alt+Arrow` always reaches the app. On macOS, `Option+Arrow` stays
  free for the terminal while pane focus uses `Cmd+Opt+Arrow` or
  `Ctrl+Cmd+Arrow`.
- **Context menu:** Right-click a tab for Rename, Duplicate, Move Left/Right,
  Close, and Close Other Tabs. Right-click a pane for Copy, Paste, Select All,
  Command Output selection, and Open/Copy Link over URLs and paths. Press
  `Right` or hover to open submenus, and press `Left` or `Esc` to return.
- **Mouse:** Double-click a tab to rename it, middle-click it to close it, and
  drag it to reorder it or out of the window to tear it off. Drag a split
  divider to resize it, or double-click it to even out the panes inside that
  split. Drag a pane by its titlebar to move it within the tab.
- **Safe paste and links:** Press `Cmd+V` / `Ctrl+Shift+V` to paste; Kettle
  prompts before unbracketed control payloads reach the pane. See
  [Clipboard and paste](CLIPBOARD-AND-PASTE.md) for selection modifiers, links,
  and dialog controls.

## 5. Search screen and scrollback

Press `Ctrl+Shift+F` to search the active pane. Extend the search to recent
output across this window with `Ctrl+Alt+Shift+F` (`Cmd+Shift+F` on macOS).
Choose a result and press `Enter` to jump to it. See
[Scrollback search](CONFIG.md#scrollback-search) for regex behavior and limits.

![The search bar under a pane of test results, with FAILED found 4 of 4 times, the current match in orange and the others in blue](images/search-bar.png)

- `Enter` / `Shift+Enter` steps in the current / reverse direction; `F3` /
  `Shift+F3` and `Cmd+G` / `Shift+Cmd+G` (`Ctrl+G` / `Ctrl+Shift+G` on Linux
  and Windows) always step next / previous.
- **Regex** (`Alt+R`, `Cmd+Alt+R` on macOS) switches regex vs. literal mode,
  **Case** cycles Smart / Match / Ignore, **Wrap** toggles boundary wrapping,
  **Invert** reverses default direction, and `Esc` closes the bar while keeping
  the active match visible.

While searching, keyboard focus stays in the query box (`Ctrl+Z`/`Cmd+Z` undoes
edits and `Ctrl+Shift+C` copies selected query text first), while you can still
scroll, select text, or click another split to move search there.

When you scroll up into history, Kettle retains up to **10,000 lines** per pane
within a **64 MB** inline-grid budget estimate by default (`scrollback` and
`scrollback-bytes`), compressing older rows in cold storage so ordinary lines
use far less resident memory. It marks the top once trimmed with **Start of
kept history**, and shows a **↓ N lines** button at the bottom right
(`Ctrl+End` by default) to snap back to live output. See
[Scrolling settings](SETTINGS.md#scrolling) and [key bindings](CONFIG.md#keys).

## 6. Troubleshooting

- **Config changes have no effect:** Run `kettle --config-path` to find the
  active file, then `kettle --check-config` to check its syntax.
- **Glyphs are missing or drawn as boxes:** Set `font-family` to an installed
  font that includes those glyphs.
- **Colors or keys break over SSH:** Check that the remote session has
  `TERM=xterm-256color` and matching terminfo. Use `ssh-host` to save the
  destination for the SSH launcher.
- **Prompt jumps or command marks are missing:** Check
  [shell integration](SHELL-INTEGRATION.md#automatic-integration). The macOS
  system Bash 3.2 and WSL shells need the
  [manual hook](SHELL-INTEGRATION.md#enabling-it-manually-in-your-shell).
  For PowerShell, see [Windows integration](SHELL-INTEGRATION.md#windows-installer).

- **Change text size:** Use **Settings → Appearance → Font size**, or press
  `Ctrl++` / `Ctrl+-` (`Cmd++` / `Cmd+-` on macOS).
- **Reset to defaults:** Find your config path with `kettle --config-path`,
  remove or rename the file, and restart Kettle.
- **Report a crash or GPU fault:** Attach the latest log from
  `$XDG_STATE_HOME/kettle/crash/` (`~/.local/state/kettle/crash/`) or GPU
  diagnostics from `$XDG_CACHE_HOME/kettle/diagnostics/`
  (`~/.cache/kettle/diagnostics/`, which contains adapter metadata only, with no
  terminal output). On Windows, look under `%LOCALAPPDATA%\kettle\crash\`
  and `%LOCALAPPDATA%\kettle\diagnostics\`.
