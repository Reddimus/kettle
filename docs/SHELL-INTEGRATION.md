# Shell integration (OSC 133)

Kettle uses **OSC 133** semantic prompt marks to jump cleanly between commands,
display exit-status ticks on the scrollbar, power shell completion cards, and
skip unnecessary close confirmations on idle prompts. Marks are stripped ahead
of the terminal grid so they never corrupt output.

| Action | Default shortcut |
| --- | --- |
| Jump to previous prompt | `Ctrl+Up`, or `Cmd+Up` on macOS |
| Jump to next prompt | `Ctrl+Down`, or `Cmd+Down` on macOS |

Rebind these with `keybind = ctrl+up=prev_prompt` / `next_prompt`. When prompt
history exists, **Previous Prompt** and **Next Prompt** also appear in the
context menu below **Find…**.

## Automatic integration

Kettle loads bundled hooks for new Bash, Zsh and Fish panes on macOS and
Linux, and for PowerShell on Windows. The default is `shell-integration = auto`
(`true` also works). Set `shell-integration = off` to turn it off. For macOS system Bash 3.2,
use the [manual Bash snippet](#enabling-it-manually-in-your-shell).

The hooks emit OSC 7 working directories and OSC 133 prompt and command marks.
Kettle loads them without editing your startup files:

- **Zsh:** Uses a borrowed, owner-checked `ZDOTDIR` that sources your startup
  files (`.zshenv`, `.zprofile`, `.zshrc`, `.zlogin`, including `.zwc` files),
  restores your original `ZDOTDIR`, and appends Kettle's hooks cleanly at the
  end. (A system `/etc/zshenv` that resets `ZDOTDIR` or `-f` skips injection.)
- **Bash:** Uses `--posix` with a private `ENV` wrapper at launch so startup
  paths are never shell-expanded, then restores normal mode and your `ENV`,
  sources standard login/interactive files (`/etc/profile`, `.bash_profile` /
  `.bash_login` / `.profile`, `/etc/bash.bashrc`, `.bashrc` / `--rcfile`), honors
  `--noprofile` / `--norc`, and loads Kettle's hooks. Explicit `--posix` flags,
  `POSIXLY_CORRECT`, or macOS system Bash 3.2.57 (which ignores `ENV`) launch
  untouched; use the manual setup below there.
- **Fish:** Prepends a private `vendor_conf.d` directory via `XDG_DATA_DIRS`,
  cleans its own temporary entries after startup, and installs hooks at the
  first prompt after your own config runs.
- **PowerShell on Windows:** Loads the bundled hook after your profile for
  the default PowerShell or an explicit `pwsh` or `powershell` command
  without arguments. No [profile edit](#windows-installer) is needed.

Kettle checks ownership and permissions on its private Unix wrappers.
It leaves scripts, other commands and WSL launchers alone. Configure WSL
shells [inside the distribution](#enabling-it-manually-in-your-shell).

## Bash history across panes

With `shopt -s histappend`, Kettle's Bash hook appends new commands to
`$HISTFILE` after your prompt hooks run. A new Bash pane or terminal reading
the same file can recall them immediately. Open shells keep their own Up
arrow and `!!` history. Commands from another terminal appear only after
that shell writes them.

Bash still applies `HISTCONTROL` and `HISTIGNORE`. Kettle leaves saving to
Bash if you use `erasedups` or add another prompt hook after Kettle's.
To keep writes until shell exit, set `env = KETTLE_BASH_HISTORY=exit` in
Kettle's config and open a new pane. Your own hooks still run.

## Completed-command marks

Finished commands emitting `OSC 133;D` paint status ticks along the scrollbar
track (and a slim left-gutter indicator inside horizontal padding when present):
thin green for exit `0`, thicker red for non-zero, hidden on alternate screens,
and visible even when the scrollbar thumb hides. Ticks adapt to
contrast/translucency, announce exit codes in your UI language to screen
readers, and appear in `kettle ctl ui_geometry` (`command_marks`). Kettle keeps
up to **2,048** commands per pane and drops invalid marks on column reflow or
eviction.

## Selecting a command's output

Right-click inside a finished command's output and choose **Select Command
Output**, run **Select output of last command** from the palette, or bind
`select_command_output` (for example, `keybind = ctrl+alt+o=select_command_output`).
Kettle selects full rows between `OSC 133;C` and `D` (including partial lines at
either end and surviving rows if scrollback trimmed earlier lines, stopping before
an inline Bash prompt and including Zsh's `PROMPT_SP` mark when emitted before
`D`), scrolling the top row into view if needed. Commands without `C`, empty
output, scroll-region splits, or alternate screens offer no selection.

## Enabling it manually in your shell

Use manual installation for WSL shells, custom shell wrapper commands,
macOS system Bash 3.2, or when `shell-integration = off`. The snippets are
idempotent.

### One-liner (recommended)

Kettle embeds the canonical snippets inside its binary. Append the one for
your shell:

```sh
kettle --shell-integration bash       >> ~/.bashrc
kettle --shell-integration zsh        >> ~/.zshrc
kettle --shell-integration fish       >> ~/.config/fish/config.fish
kettle --shell-integration powershell >> $PROFILE       # PowerShell 5+ / 7+
```

Kettle starts the default Unix shell as a login shell. Bash reads the first
readable `~/.bash_profile`, `~/.bash_login`, or `~/.profile`, not `~/.bashrc`
automatically. If that active login startup file does not already source
`~/.bashrc`, add this line to it (create `~/.bash_profile` only if none exists):

```sh
[ -r "$HOME/.bashrc" ] && . "$HOME/.bashrc"
```

Start a new shell (for example, open a new Kettle pane) after installing.

The same scripts ship at `shell-integration/kettle.{bash,zsh,fish,ps1}`. Use
`kettle --shell-integration` rather than copying hook source into configs so
updates stay in one place.

## Codex's launch function

With `agent-display-codex = true` on macOS or Linux, Kettle's Zsh and Fish
startup helpers also define a `codex` wrapper function so `codex` automatically
connects to Kettle's display server ([AGENT.md](AGENT.md#kettle-defines-it-for-you)).

## Completion list

With `completion-overlay = auto`, Fish and PowerShell share completion
candidates inside an IDE-style popup above or below your command line (flipping
whichever side has more space, aligning to the first editable column, or hiding
below 20 columns). Your shell still owns candidate ranking, quoting, and
insertion; Kettle never invents completions.

- **Safeguards and bounds:** Protocol v4 tags prompt sessions and `Tab` keys so
  delayed PTY output, focus changes, alternate screens, scrollback, or custom
  user `Tab` bindings (including inside `tmux`/`screen`) never desynchronize
  editing. Fish and PowerShell retain up to 2,048 candidates (64 rows per page,
  256 KiB total); Fish's first `Tab` on multi-candidate results opens the list
  without mutating your line.
- **Bash & Zsh bridge:** Because Bash and Zsh completion widgets vary widely,
  custom widgets can call `kettle_completion_show` (up to 64 rows) and
  `kettle_completion_clear`. Set `completion-overlay = off` to keep stock `Tab`
  behavior for new shells.

The snippets also emit `OSC 7` working directories on prompt so tab titles and
new splits/tabs inherit your folder cleanly (verified by hostname so SSH remotes
never overwrite local paths).

### Windows installer

To add the hook to `$PROFILE`, append `-WithShellIntegration` to the
[Windows install command](INSTALL.md#windows-11-x64). The installer marks
the block for removal. Use the same PowerShell host to uninstall.
Custom PSReadLine `Tab` bindings keep their behavior.

## Marks

The four `OSC 133` marks bracket each command and tell Kettle both where prompts
sit and whether a command is actively running (`C` seen without matching `D`):

```mermaid
sequenceDiagram
    accTitle: Shell marks around one command
    accDescr: The shell marks the prompt, its folder, the start of input, and the command's start and exit code, and Kettle tracks idle and busy from them.
    autonumber
    participant Shell
    participant Kettle
    Shell->>Kettle: OSC 133#59;A — prompt start
    Note over Kettle: jump target for<br/>Ctrl+Up / Ctrl+Down
    Shell->>Kettle: OSC 7 — current working directory
    Note over Kettle: hostname validated against this machine,<br/>so an ssh session's remote cwd is never adopted
    Shell->>Kettle: OSC 133#59;B — end of prompt, input starts
    Note over Kettle: pane is idle at a prompt →<br/>close skips the confirm dialog
    Shell->>Kettle: OSC 133#59;C — command started
    Note over Kettle: pane counts as busy
    Shell->>Kettle: OSC 133#59;D#59;code — finished, with exit code
    Note over Kettle: back to idle
```

- `OSC 133;A` — prompt start
- `OSC 133;B` — prompt end / user input start
- `OSC 133;C` — command execution start
- `OSC 133;D;<code>` — command exit status
- `OSC 7` — working directory (`file://host/...` or `kitty-shell-cwd://host/...`,
  validated against the local/starting hostname so SSH sessions do not override
  local paths).

The default `ask-before-closing = busy` asks the PTY whether a program is
running, so it needs no integration: idle shells close without asking, and panes
running `vim`, `ssh`, or another job ask first. When the PTY cannot report a
pane's foreground job, `busy` falls back to integration: the pane counts as
running unless its shell is idle at a prompt. `busy-or-multiple` uses that
same PTY check, including for a one-pane close. For multi-pane closes, both
`busy-or-multiple` and `multiple-terminals` also ask if any pane lacks an
idle prompt mark. `always` asks for any close unless every pane has exited
or is idle at an integrated prompt. See
[`ask-before-closing`](CONFIG.md#extended-keys).

### Command correlation

Bundled integrations advertise correlation v1 (`A;kettle=1;shell=NAME` when stock
Emacs/Windows editor bindings are free; Bash Vi mode and Bash 3.2 fall back) so
`run_command` can bracket submitted commands with begin/end tokens cleanly.
Passing `require_correlation: true` fails closed unless
`get_state.features.command_correlation == 1` and an interactive prompt is
ready; timeouts never prove whether a command ran, so inspect pane state before
retrying side-effecting commands.
