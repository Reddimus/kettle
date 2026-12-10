# Session restore

Session restore reopens windows, tabs, splits, and working directories with
fresh shells or saved commands. Configure `restore-session` (`auto`, `true`, or
`false`) or force a single restore with `kettle --restore`. With `auto`, Linux
restores by default, macOS follows System Settings (**Close windows when
quitting an application** unchecked or unset), and Windows opens fresh. Named
layouts (`--layout NAME`) always restore independently.

![A relaunched Kettle window with its two side-by-side panes back in their folders, each showing its earlier commands in faint text above a Restored divider with the date and time, then a fresh prompt](images/session-restored.png)

*After a relaunch, each pane is back in its folder with its earlier output above the **Restored** divider.*

## When Kettle saves

Kettle writes session state incrementally so crashes, power loss, or forced
exits lose minimal context:

| Activity | Save timing |
| --- | --- |
| Tab, split, or window layout changes (and bound actions except scroll) | Saved immediately. |
| Directory changes (`cd`), divider drags, tab renames, window moves/resizes | Saved within 2 seconds. |
| Continuous output | Saved at most once every 30 seconds, plus within 4 seconds after output settles. |
| Clean quit | Saves both layout and recent output. |
| Idle or unchanged state | No polling or redundant disk writes. |

A sudden crash loses at most 2 seconds of state changes, 4 seconds of settled
output, or 32 seconds of continuous streaming output.

### Single-owner lock and custom configs

Only the first eligible window launched in restore mode (without `--profile`,
`--new-process`, `-e`, `-d`, or `--layout`) acquires `session.owner.lock` beside
`session.json`. Additional processes open fresh without overwriting the saved
session (a running secondary process does not take over when the owner exits).
After an update, a newly started build waits for the older owner to finish
saving before claiming the file.

Passing `--config FILE` gives that configuration its own isolated
`session-<digest>.json` (derived from the file's canonical path so aliases share
one session without leaking paths in filenames), obeying the same locking and
exclusion rules.

## Recent output

Kettle saves up to **1,000 rows per pane** from the primary screen and
scrollback within an **8 MiB** global budget (prioritizing recently focused
windows, then layout order; each row caps at 16 KiB including SGR colors). Set
`restore-scrollback-lines` (`0–10000`) in config or **Settings → Sessions**;
setting `0` disables saved output and deletes existing sidecar content.

- **Appearance:** Restored text preserves colors, attributes (`bold`, `italic`,
  `underline`, `blink`), and wide/combined glyphs (tabs expand to spaces to
  preserve columns) in a faint tint above a localized
  **Restored · YYYY-MM-DD HH:MM:SS** divider and a fresh shell prompt. It acts
  like normal scrollback and is never fed as shell input. Alternate-screen TUI
  state, images, and hyperlinks are not saved.
- **Startup `clear` protection:** On macOS and Linux, a shell startup `clear`
  (`ESC[2J` from top-left before any prompt/input/scroll/resize) clears only
  below the divider so restored output remains visible (`ESC[3J` still trims
  scrollback above the screen). Use `restore-scrollback-lines = 0` if a startup
  app draws at absolute screen positions outside the alternate screen.
- **Remote privacy:** Detected SSH and container panes are **excluded by
  default**, and remain excluded after `ssh` exits (even if the pane width
  resizes while those rows stay in view) until those rows scroll out, clear, or
  reset. Set `restore-scrollback-remote = true` only if you want remote output
  stored locally.

Saved output lives in `session.content` (or `NAME.content` for named layouts)
inside owner-only directories (`0600` files on Unix, protected user DACLs on
Windows), replaced atomically and removed once restored or disabled. Corrupt or
untrusted sidecars are ignored safely. Because Kettle cannot detect hidden
password prompts in terminal output, set `restore-scrollback-lines = 0` before
handling sensitive text (explicit recordings and logs have their own controls).

## File formats and upgrades

`session.json` keeps the format Kettle 5.9 wrote. Updating keeps the saved
windows, tabs, splits and directories, and 5.9 can still read a layout that
6.0 saved.

`session.content` is new in 6.0 and carries a version number. Kettle writes
version 2: each saved row holds its text with SGR, its soft wrap, its cell
boundaries and its DECSCA-protected cells. Kettle also reads version 1, which
6.0 pre-release builds wrote, with or without the protected cells. Text saved
without them restores unprotected. Every version goes through the same checks
on load: 8 MiB per file, 10,000 rows per pane, 16 KiB per row, printable text
and numeric SGR only, and cell and protection boundaries inside their row. A
file that fails them, or has any other version, is ignored: the layout
restores with empty panes, and the next save replaces the file.

Kettle 5.9 and earlier do not read or remove `session.content`. After a
downgrade, panes open empty and the file stays on disk. If a later 6.0 launch
finds the layout unchanged, it restores that older output. Set
`restore-scrollback-lines = 0` before downgrading to delete the file.
