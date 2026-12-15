# Clipboard, selection, links, and paste

## Selecting and copying text

| Gesture | Action |
| --- | --- |
| Drag | Select text. Drag past the top or bottom edge to scroll through history. |
| Double- or triple-click | Select a word or path, or a whole line. |
| `Option+drag` (macOS) or `Alt+drag` | Select a rectangular block. |
| `Shift+click` (then drag) | Extend from the anchor or start a selection, bypassing app mouse reporting. Combine with `Option`/`Alt` for a block. |
| `Shift+right-click` | Extend to the pointer when clicking outside the selection; right-clicking inside opens the context menu. |

If an app captures the mouse, Kettle can briefly show an in-pane hint to hold
`Shift` for terminal selection and the context menu.

With `copy-on-select = true` (the default), Kettle copies text when you
release a drag, double- or triple-click, extend with `Shift+Home` or
`Shift+End`, or use Select All. On Linux it also updates `PRIMARY` for
middle-click paste. To copy manually, use `Cmd+C` on macOS,
`Ctrl+Shift+C`, **Copy** in the menu, or vi-mode yank. With nothing selected,
explicit copy leaves the clipboard untouched unless `smart-copy = false`.

- **Whitespace and wrapping:** Stream selections join soft-wrapped lines, while
  blocks keep each row's column slice separate. Trailing spaces are trimmed by
  default; set `copy-trim-whitespace = false` to preserve them.
- **Brackets and long words:** Double-clicking a bracket selects through its
  matching bracket. Kettle looks up to 262,144 cells away for the partner
  (about 1,300 rows of 200 columns); past that, the bracket is selected alone,
  as an unmatched one is. A double-clicked word runs at most that far from the
  click in each direction. Vi-mode bracket motions have no such limit.
- **Safety and appearance:** Selections larger than 16 MiB leave the clipboard
  unchanged. Unfocused windows use a neutral highlight and, by default, a steady
  hollow cursor unless the running program hides it. Find all copy and cursor
  options in **Settings → Behavior** and **Settings → Appearance**.

## Links and quick-select hints

`Cmd+click` (macOS) or `Ctrl+click` opens a detected URL or path; set
`link-single-click = true` to open with a plain click. Hovering a link shows an
accent underline and a tooltip with the destination and open gesture, at the
bottom of the pane clear of the link. Where that would cover the row with the
text cursor (your prompt and what you are typing), it goes to the top
instead, or just below the link when the link fills the top row. Only if the
link or the cursor blocks those too does it stay put, over that row. The
cursor becomes a hand when you hold `Cmd` or `Ctrl` for the open gesture, or
when single-click opening is enabled. Detected URLs and paths stay unstyled at rest unless
`link-underline = always` adds a subtle line, while explicit OSC 8 hyperlinks
keep a dotted underline. Selecting across a link hides hover decoration on the
selected portion.

An OSC 8 address may be up to 4,096 bytes long, the most Kettle opens; VTE
stops at 2,083 and Ghostty at about 2,048. A longer address is dropped, not
shortened, since a shortened address would open somewhere else: its text
shows without the dotted underline, does not open, and is not detected as a
URL of its own. Link addresses also share an allowance as large as
`scrollback-bytes` (unbounded when `scrollback-bytes = 0`, though the 4,096-byte
per-address cap still applies); once a pane's links hold that much, new ones are
dropped the same way until older ones leave the scrollback.

When links or paths are visible on screen, press `Ctrl+Shift+H` (or choose
**Quick-select hints** from the palette or menu) to overlay short key labels:

- Type a label to open a URL or copy a path/token.
- Hold `Shift` on the final key to invert the action (copy a URL, or open a
  local path or inline card). Press `Esc` to cancel.
- Labels avoid obscuring text whenever blank margin space is available, and skip
  ratios (`a/b`), counters (`158/158`), and words like `read/write`.

## Smart pasting

Focus the window and press `Cmd+V` on macOS or `Ctrl+Shift+V` on Linux and Windows.
Kettle checks the clipboard in the same priority order on every platform:

1. **Copied files (`paste-files = on`):** Inserts shell-quoted local paths.
   Turning this off ignores copied file lists (including plain-text path
   fallbacks added by file managers), though explicit drag-and-drop still inserts
   paths. Kettle never uploads files or alters their lifetime.
2. **Text:** Takes priority over images so spreadsheet cells paste as text.
3. **Bitmap images (`paste-images = on`):** Saves clipboard screenshots as
   private PNGs in an owner-only folder under the system temp directory (such as
   `$TMPDIR/kettle-paste-*/0001.png`, or Local App Data on Windows) and inserts
   the quoted path. Sessions retain up to 64 PNGs / 256 MiB until exit and sweep
   stale folders from dead processes on startup. Note that remote shells cannot
   access local temporary paths automatically.

Accepted image and video pastes display a temporary receipt. With a working
media worker on macOS or Linux, click an image receipt to inspect the PNG.
On Windows or without the worker, clicking dismisses it. Video receipts
always dismiss on click. Closing a receipt leaves the pasted path and file
intact. Typing or pasting new media also dismisses the receipt.
Disable receipts with `paste-image-preview = false` and
`paste-video-preview = false`.

### Linux and Wayland limits

On Wayland, Kettle reads text, file lists (`text/uri-list` or GNOME's
`x-special/gnome-copied-files`), and PNGs directly over the compositor
connection, using XWayland only as a fallback for `PRIMARY` middle-click when the
compositor lacks `primary-selection`. X11 enforces the same caps and two-second
read deadline:

| Format | Limit and fallback behavior |
| --- | --- |
| Text | `paste-max-bytes`: 64 MiB by default, 256 MiB at most. |
| Copied files | 1 MiB, 32 local paths, and 16 KiB per URI. `file:///` and `file://localhost/` name local paths. Lists with links or remote `file:` URIs use the clipboard's text. With `paste-files = off`, a mixed list that also names local files pastes nothing. A malformed list that Kettle receives pastes nothing and shows a notice when `paste-files = on`. |
| PNG | 64 MiB encoded, capped before pixel allocation at 16,384 px per side and 256 MiB decoded. Images are re-encoded cleanly without source metadata. Unreadable images paste nothing and show a notice. |

If an X11 file-list request fails, Kettle still tries the text format. An X11
owner may answer a request for any format with its own type.

### Large pastes

Kettle pastes text of up to `paste-max-bytes` (64 MiB by default,
configurable from 1 KiB to 256 MiB). A larger paste is refused with a notice
rather than cut short, since a truncated command, patch or encoded file can do
more harm than none.

- **Delivery:** Kettle writes the paste to the program in small chunks as fast
  as the program reads them, so the window stays responsive. Keys you type
  meanwhile wait behind the paste; they never land inside it.
- **Memory:** until the program has read the paste, Kettle holds about one
  copy of it (briefly a few while encoding it). On Wayland the selection read
  stops at the limit; on macOS and Windows the platform clipboard API can still
  allocate the full source payload briefly before Kettle refuses an oversize
  paste.
- **Behind a pasted image:** pastes made while a clipboard image is still
  being encoded wait for it, up to `paste-max-bytes` or 64 MiB in all,
  whichever is larger. Keys typed meanwhile wait in 16 MiB of their own, so a
  paste of the largest size never crowds them out.
- **Same protections at any size:** the confirmation rules and bracketed-paste
  sanitizing below apply to every byte, however large the paste.

## Paste protection

Configure `paste-protection` in your config file or **Settings → Behavior**:

| Policy | When Kettle asks for confirmation |
| --- | --- |
| `auto` (default) | Text contains a line break or control character (other than `Tab`) while any writable pane lacks bracketed paste, **or** text contains a bracketed-paste end marker (`ESC[201~` / `CSI 201~`) in any mode. |
| `always` | Any line break (`CR`/`LF`) or bracketed-paste end marker, even inside bracketed paste. |
| `off` | Never ask before pasting. |

Here the dialog stops a paste that hides an end marker before `rm -rf build`:

![The Confirm paste dialog: it explains that the text contains ESC[201~, the code that ends a bracketed paste, previews make test and rm -rf build with the escape shown as an ESC badge, lists the finding, and offers Cancel, Paste without controls, Paste as one line and a red Paste button](images/paste-protection.png)

- **Preview and findings:** The dialog shows up to three lines and 160 columns,
  rendering control characters as outlined ASCII badges (`ESC`, `BEL`, `DEL`,
  `^C`, `CSI`, `U+202E`). If a severe control falls farther down, an ellipsis
  jumps directly to it so leading text cannot hide an escape payload. Below the
  preview, counts and up to four findings explain what each sequence would do,
  and a **Paste settings…** link lets you change the policy immediately without
  pasting.
- **Mode safety:** Whichever choice you pick, Kettle strips bracketed-paste end
  markers (`ESC[201~` / `CSI 201~`) and removes embedded `ESC` plus signal bytes
  (`0x03`, `0x1A`, `0x1C`, and `0x19` on macOS) inside bracketed payloads so a
  shell cannot be interrupted mid-paste. If a pane leaves bracketed paste while
  the dialog is open, unsafe confirmation choices abort and reopen the prompt.

| Choice | What reaches the terminal |
| --- | --- |
| **Cancel** | Sends nothing (focused by default). |
| **Paste without controls** | Recommended when controls appear. Strips C0 controls (except `Tab`/`CR`/`LF`), `DEL`, C1 controls, Unicode direction marks/overrides, and complete `ESC`/`CSI`/`OSC` sequences (unterminated sequences consume to the end). |
| **Paste as one line** | Replaces line endings and non-`Tab` ASCII controls with spaces (escaped payload text can remain). |
| **Paste** | Sends the original text under normal rules. Highlighted in red if controls reach the pane or an end marker was present. |

### Keyboard and screen-reader access

The dialog scales between 480 and 800 units, stacks buttons cleanly when
narrow, and never creates a text-input caret.

- Use `Tab`/`Shift+Tab`, arrow keys, `Enter`, and `Esc` to navigate, and
  `PageUp`/`PageDown`/`Home`/`End` to scroll long text.
- On Linux and Windows, press `Alt` and the underlined letter for each action
  (`C`/`W`/`O`/`P`/`S` in English, `C`/`S`/`U`/`P`/`G` in Spanish, matched by
  active keyboard layout).
- With `vim-menu-nav`, `N` or `Q` cancels, `H`/`L` move focus, `J`/`K` act as
  the down and up arrows, `G` and `Shift+G` scroll long text to its start and
  end and `Ctrl+D`/`Ctrl+U` by half pages, and `Y` selects **Paste without
  controls** only when recommended and single-line or bracketed so accidental
  typeahead cannot run a command.
- Screen readers receive an alert dialog announcing the reason, counts,
  findings, active policy, and spoken control names.

## Clipboard access by programs (OSC 52)

Programs can interact with the clipboard via OSC 52, governed by `osc52` in
**Settings → Behavior**: `copy` (default, write-only), `paste` (read-only),
`both`, or `off`. Note that enabling reads lets remote programs inspect your
clipboard.

When `osc52-notify = true` (default), successful writes show a notice at most
once every five seconds per pane. It clears after seven seconds, when keyboard
input reaches that pane, or when you click Dismiss. The notice names the
foreground program (sanitized, up to 32 columns, omitted at an idle shell prompt)
without exposing clipboard contents. Blocked attempts display one notice
pointing to the setting. Set `osc52-notify = false` to silence write notices.
