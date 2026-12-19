# Clipboard and paste

Part of the [Architecture overview](../ARCHITECTURE.md). Clipboard backends,
private clipboard images and video receipts, and paste consent.

## Clipboard backends

`kettle-ui::clipboard` picks its backend from the window's raw display handle.
On Wayland, CLIPBOARD (text, file lists and PNG images) and PRIMARY text go
through Kettle's own Wayland bridge (`wayland::native::selection`). X11, macOS
and Windows use arboard.

The Wayland bridge shares the one data device it already owns for drag and
drop, because a compositor reports the selection to one data device per client
(Mutter sends it only to the first one created). It records the current offer,
flags for the types Kettle reads and the latest input serial while it
dispatches on the UI thread; no string from the source is stored. Reads send
`receive` for the recorded offer and read the pipe on the clipboard worker. A
selection Kettle owns is answered from memory, because its `send` event is
dispatched on the UI thread that is waiting for the read. Writes create a data
source authorized by the latest input serial, and a short-lived writer thread
answers `send` requests. Native Wayland selections need focus; no data-control
extension is used.

PRIMARY support is checked at each use, not once, because a compositor can
announce `zwp_primary_selection_device_manager_v1` after the worker starts and
the bridge can close. With that protocol the bridge binds one primary-selection
device per seat (`wayland::native::primary`). Without it, PRIMARY uses arboard
on XWayland, and if that is missing too, middle-click pastes CLIPBOARD.
CLIPBOARD errors never switch backends. Clipboard availability refreshes the
OSC 52 capability that DA1 reports for existing panes.

CLIPBOARD and PRIMARY stay separate for OSC 52. Automatic selection copy sets
both, and middle-click reads PRIMARY first. Every text path, including modal
fields, search, links and preview-source copy, shares the same worker, whose
queue holds one running and one waiting operation and refuses the rest at
once. Each request owns its reply channel, so a timed-out result cannot answer
a later request. A store waits for the worker's acknowledgment and is dropped,
never applied later, if its two-second deadline passes first; a store is never
applied ahead of a read made before it.

### What a paste reads

```mermaid
flowchart LR
    accTitle: What a paste reads and where it goes
    accDescr: A paste takes the first of a file list, text, or an image from the clipboard, and each kind reaches the pane through its own checks.
    paste["Paste"] --> read["Read the clipboard<br/>Wayland bridge or arboard,<br/>under a deadline"]
    read -->|"1. local files<br/>(paste-files = on)"| paths["Shell-quoted paths"]
    read -->|"2. text"| text["Size cap, then paste protection<br/>and the consent dialog"]
    read -->|"3. image, no text<br/>(paste-images = on)"| png["Private PNG file"]
    png -->|"its path"| paths
    paths --> pane["Pane input"]
    text --> pane
```

A paste takes one thing from the clipboard, in the same order on every
platform: a file list, then text, then an image (`clipboard::PasteContent`).
Text wins over an image because a source offering both, such as spreadsheet
cells, means the text. With `paste-files = off`, a clipboard holding local
files pastes nothing, not even the plain-text paths file managers add beside
the list. On Wayland the bridge is the only authority for CLIPBOARD (an X11
selection reaches it as an ordinary offer), and `wayland::offer` negotiates
from the offer's type list with no trial reads, sending `receive` only for
Kettle's constant type names:

| The offer lists | Policy | A paste gives |
|---|---|---|
| a file list of local files | `paste-files = on` | their quoted paths |
| a file list of local files | `paste-files = off` | nothing |
| a list of links or remote files | either | the offer's text, if any |
| a list of local files mixed with links or remote files | `paste-files = on` | the offer's text, if any |
| a list of local files mixed with links or remote files | `paste-files = off` | nothing |
| a malformed or oversize file list | `paste-files = on` | nothing, and a notice |
| a malformed or oversize file list | `paste-files = off` | nothing, and no notice |
| a text type | | the text, through paste protection |
| `image/png` and no text type | `paste-images = on` | the path of a re-encoded PNG |

`text/uri-list` is preferred over `x-special/gnome-copied-files`. The vendored
arboard URI classifier serves X11 lists, Wayland offers and Wayland drops, and
accepts empty and `localhost` authorities. A list is *malformed*, and refused
whole, when it is not UTF-8, is too large, has an entry that is not a URI, has
a local `file:` URI that is not exactly one absolute path (bad escapes, an
encoded `/` or NUL, `..`, a query, fragment, user or port) or names too many
files. A well-formed list with a non-local entry is *foreign*: Kettle types no
path from it, a drop refuses it, and a paste falls back to the offer's text.
Path pastes refuse control characters in filenames.

Each read is capped: terminal paste at `paste-max-bytes`, UI text fields and
paste previews at 4 MiB, OSC 52 at 1 MiB, file lists and PNGs at their own
caps. Each cap allows one extra byte, which is how an oversize paste is
reported.

### Read deadlines

Every clipboard read is bounded by a two-second deadline, but the backends
differ in what that deadline can stop:

- **Wayland.** All reads of one paste run on the clipboard worker under one
  absolute deadline. The worker `poll`s the pipe for no longer than the time
  left; it sets no receive timeout, which some systems refuse once the writer
  has closed with data still to read. A late result is dropped.
- **X11.** arboard is asked on the window thread, one format after another,
  each with its own deadline. A failed file-list read falls through to text,
  because xclip answers every request with its own type and other owners may
  leave unsupported requests unanswered.
- **macOS and Windows.** arboard runs on the clipboard worker
  (`clipboard::worker`), and the formats of one paste share one deadline. No
  deadline reaches into AppKit's `stringForType:` or Win32's
  `GetClipboardData`, so an owner that never answers holds the worker until
  it answers or exits, and the text cap bounds what Kettle keeps, not what a
  read holds. A request still queued when its caller stops waiting is never
  asked of the owner. If the worker has not started within two seconds of
  launch, the clipboard is unavailable for the session.

On macOS a paste the user asked for frees the window after the deadline but
still accepts an answer for one more minute (`clipboard::LateAnswer`), because
the system may be asking the user to allow the paste. A notification says the
paste is coming. The late answer is delivered only to an unchanged
`PasteDestination` (the same pane or broadcast recipients, with the same modal
and lane on top), the same rule paste consent follows. Any fresh input in that
window, or in a peer window holding a recipient of the same broadcast, drops
the wait first, so a paste never lands behind later input; a repeated paste
key for the same target joins the wait instead. OSC 52 reads and paste
previews keep the plain two-second bound.

### Images

A PNG from another program is untrusted. The window thread reads only the size
its header declares and reserves room for it (`reserve_png_from`), refusing
oversize images before anything is decoded or written. The `PngEncoder`
thread decodes with `image::Limits` set before the header is read and
re-encodes, so every file in `kettle-paste-*` is a PNG Kettle encoded, with no
ancillary chunk from the source. The X11 route decodes in the vendored arboard
under the same limits. An image that cannot be read, decoded or stored pastes
nothing and shows one notice; a clipboard with no image pastes nothing
quietly.

## Private clipboard images and video receipts

`paste_image::PastedImages` is a private, ephemeral file store with four
kinds, each with its own name prefix, file count and byte budget:

| Kind | Holds | Full store |
|---|---|---|
| `kettle-paste-` | PNGs pasted from the clipboard | refuses the paste |
| `kettle-open-` (`OPENED`) | PNG copies handed to the image viewer | drops its oldest copy older than `StoreKind::min_age` |
| `kettle-video-` (`VIDEOS`) | video copies handed to the player | drops its oldest copy older than five minutes |
| `kettle-document-` (`DOCUMENTS`) | PDF copies handed to the document viewer | drops its oldest copy older than five minutes |

Rules every kind follows:

- An empty bootstrap object creates and identifies the owner-private session
  directory before any content is written. Every file is then created
  relative to that held directory (`openat` on Unix; on Windows the directory
  denies delete-sharing), so a renamed or replaced path cannot redirect the
  bytes. A finished file is reopened through the held directory and must
  match its creator's kernel identity; the retained handle is the authority at
  shutdown and before any handoff to a viewer.
- The writer refuses a write that would cross the store's remaining budget
  and removes a failed file through its creating handle. A file that cannot be
  deleted stays counted (`StuckImage`) and is retried.
- The session directory is never deleted recursively. It is removed only when
  empty and only after its identity, owner and `0700` mode match what was
  created.
- At exit the App closes each store (`PastedImages::close`), so an open still
  on its way cannot leave a copy behind.
- Crash cleanup runs on a background thread and recognises only the four
  kinds' `kettle-<kind>-<pid>-<nonce>` directories with canonical children. A
  candidate must be older than 24 hours, its creator must be definitely dead,
  and every child must open as a private, single-link regular file before any
  deletion starts; anything else fails closed. PID reuse therefore delays
  reclamation instead of risking a live sibling. The scan is bounded in time
  and entries so a damaged namespace cannot delay startup.

### Pasted images and their receipts

The window thread only checks a bitmap and reserves room for its PNG
(`reserve_png`); one `PngEncoder` thread encodes in paste order and the window
keeps the result (`keep_png`). Pastes made meanwhile wait in a bounded queue,
so they land in order, and keys typed behind them have their own budget that
pastes never take.

Beside each kept PNG the UI holds a small renderer copy, scaled once. A
receipt can be built only by looking the exact path up in that table, and it
shows only after the initiating pane accepts its own path bytes, so a
broadcast accepted by another pane cannot put success chrome over a pane that
rejected the paste. File-list pastes, drag and drop, terminal output and typed
paths never reach that lookup, and a cancelled paste discards its preview so a
reused path cannot bring a thumbnail back. Receipts are pinned to their pane.
Paint, pointer blocking and accessibility share one geometry, and the
thumbnail has its own single-instance image pipeline so glyphs and labels
cannot cover each other.

### Video receipts

Pasting an explicit video file list shows the same receipt, but without the
managed-image trust root. The event loop only checks path syntax and pastes
normally. Once the initiating pane accepts the paste, a background thread
sends the first video path through a bounded queue to a receipt check: the
current executable, run as a hidden helper. The check requires a non-link
regular file whose file and parent chain no untrusted principal can change,
holds it open and compares identity, timestamps, size and a sampled SHA-256
when it opens the file and again before it answers. A changed, missing or
untrusted file gets no receipt. One 20-second deadline from the request
bounds the queue wait, checks and poster, so a loaded host drops the optional
receipt instead of keeping pending state. The hidden check dispatches before
update recovery and startup, so receipt work never takes install locks.

The check must be the same build as the GUI. On Linux the GUI starts
`/proc/self/exe`, which still names the running image after an update
replaced the file. Elsewhere every request carries the GUI's source identity
(`KETTLE_SOURCE_ID`, a hash of the Rust sources computed by the build script
without git) in a versioned frame; a check of another build exits with a skew
code, and the GUI logs once that previews wait for a restart. Before
answering, the check classifies at most 64 KiB of the file with
`kettle_media::video::sniff_video_container`, so text or still images with a
video suffix get no card.

The poster never comes from the GUI or the check. On macOS and Linux the GUI
sends the media worker ([Media worker](media.md)) an Auto job attested by the
device and inode the check opened. On Linux, when no decoder can make a
poster, the check opens the video's cached
[Freedesktop thumbnails](https://specifications.freedesktop.org/thumbnail-spec/latest/)
through the same trusted parent chain, and the worker checks each PNG's
`Thumb::URI` and `Thumb::MTime` before decoding it. Either poster is kept only
if a second check finds the same file, identity, size, time and sampled
contents. On Windows, where no media worker runs, the check asks
[IShellItemImageFactory](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nn-shobjidl_core-ishellitemimagefactory)
for the poster. No PNG or video byte is parsed in the GUI. The video card has
no open action, so the path is never reopened after validation.

### Copies for outside viewers

A card's menu, or the lane's `↗`, hands a private copy to an outside viewer,
never the original path. `media::external` checks the viewer before copying
and starts it under the store's lock once the copy is still Kettle's and exit
has not begun:

- **Images** go to Preview on macOS (checked against Apple's signature
  requirement), or root-owned `/usr/bin/loupe`, else `/usr/bin/eog`, on Linux.
  `media::external::loupe` resolves Loupe's unique session-bus name and checks
  its UID, process and held executable before sending the private PNG URI to
  that connection, so a bus alias cannot redirect it.
- **Videos** go to QuickTime Player (checked against Apple's signature
  requirement) or `/usr/bin/mpv`, which gets the copy's own file read-only as
  descriptor 3 so it plays what was checked. `media::external::video::Held`
  reopens the source as the worker did and checks its identity, its first
  64 KiB against the poster's digest and its container before copying, then
  checks the copy and the unchanged source.
- **PDFs** go to Preview, or `/usr/bin/papers`, else `/usr/bin/evince`; both
  are non-unique applications, so the program checked is the one that opens
  the file. A copy is kept only when its digest matches the one its pages were
  rendered under.

`private_copy`, shared by video and PDF copies, reserves room
(`reserve_copy`), clones the source where the filesystem can (`fclonefileat`
on macOS, `FICLONE` on Linux) or copies it in chunks while checking free
space, and runs the caller's check without holding the store. Only keeping
and marking the copy take the store's lock, so exit never waits on a large
copy.

## Paste consent

`kettle-config` owns the `paste-protection` policy. Before text reaches a pane,
`input::paste_payload` removes both bracketed-paste markers, in their 7-bit
and C1 forms, in every mode. Inside a bracketed paste it also removes every
other ESC byte and the signal bytes 0x03, 0x1A and 0x1C (and 0x19 on macOS).
Marker removal runs to a fixpoint and again after byte removal, because
removing bytes can join the halves of a C1 marker.

`paste_safety` scans the text once, in linear time, for the summary, the
findings and the control-free alternative. It removes whole escape and
control strings but keeps TAB, CR and LF. Findings are one per kind of
control, ranked so the end marker comes first. They are mode-aware through the
encoder's own predicate (`input::bracketed_paste_drops`): a finding is marked
removed only when the encoder strips that kind for every recipient. Bidi
formatting characters count as findings, but `PasteProtection::confirms` does
not ask for them alone. The preview is capped at a fixed width and three
lines, whatever the clipboard size.

A paste question is a `kettle-ui` confirmation carrying the bounded text, the
original pane, and the broadcast scope and recipients. `ConfirmDialogLayout`
lays out the buttons, preview, findings and policy link once, and painting,
pointer input, AccessKit and `ui_geometry` all use it; `ui_geometry` carries
only rectangles and fixed labels, so the text never leaves the process. The
recommended button never shares the warning colour, so it cannot look like
the destructive choice. Keys are decided by one function,
`confirm_key_outcome`: access keys need Alt, and a bare `y` activates only a
sanitising recommended button whose text cannot run a line.

Consent fails closed:

- Cancel (`cancel_confirm_dialog_in`) drops the dialog with its text, target
  and broadcast consent. Queued input that becomes ready while any
  confirmation is open is discarded (`drain_queued_pastes`), so typing cannot
  slip past an unanswered question.
- On an answer, `App::answer_text_paste` samples the broadcast scope,
  recipients and their modes once, and `text_paste_dispatch` decides on that
  snapshot. A changed scope or recipient set sends nothing. A question asked
  while every recipient was bracketed does not cover a recipient that has
  since turned bracketed paste off when the text has a line break or a
  control; Kettle asks again for the current modes (`PasteAsk::reasked`).

## OSC 52 notices

OSC 52 operations stay ordered in the terminal clipboard journal. The UI
records successful clipboard writes per pane, throttled to one notice per
interval, with separate read and write denial latches. A notice names the
pane's foreground program ("while NAME was in the foreground", because a
background job could be the real sender), looked up only when a notice is
about to show. Notices contain counts and policy text, never clipboard
contents, and never move terminal or IME geometry.
