# Clipboard and paste

Part of the [Architecture overview](../ARCHITECTURE.md). Clipboard backends, private clipboard images and video receipts, and paste consent.

## Clipboard backends

`kettle-ui::clipboard` selects its backend from the window's raw display
handle: on Wayland, CLIPBOARD text, file lists and PNG images, and PRIMARY
text, go through the native Wayland bridge (`wayland::native::selection`);
X11, macOS and Windows use arboard. The worker asks its provider whether it
serves PRIMARY at each use, not once: a compositor announces
`zwp_primary_selection_device_manager_v1` after the worker has started, and
the bridge can close. Where the compositor has that protocol the bridge binds
one primary-selection device per seat beside the data device
(`wayland::native::primary`), reads it for a middle-click paste and writes it
when text is selected. Where it has none, PRIMARY bypasses the worker in both
directions and uses arboard on XWayland; missing arboard then leaves PRIMARY
unavailable, and middle-click pastes CLIPBOARD. CLIPBOARD errors do not switch
backends.
A compositor reports the selection to one data device per client (Mutter sends
it only to the first one created), and the bridge already owns that device for
drag and drop, so the clipboard shares it instead of binding a second device
that would never hear of a selection. The bridge records the current offer,
the types it lists that Kettle reads (a flag each for `text/uri-list`,
`x-special/gnome-copied-files` and `image/png`, and the preferred text type;
no string from the source is stored) and the latest input serial while it
dispatches on the UI thread. A selection is kept when it lists any of them. Reads run on the clipboard worker: they send `receive` for the recorded
offer and read the pipe; Wayland proxies are safe to use from that thread. A
selection Kettle owns is answered from memory, because its `send` event is
dispatched on the UI thread that is waiting for the read. Writes create a data
source on the bridge queue, authorized by the latest input serial; `send`
requests are answered by a short-lived writer thread that gives up after five
seconds. Clipboard availability refreshes OSC 52's DA1 capability for panes
that already exist.

CLIPBOARD and PRIMARY stay separate for OSC 52. Automatic selection copy sets
both; middle-click retains its PRIMARY-first text behavior. All text paths,
including modal fields, search, links and preview-source copy, share the same
native worker. Its queue allows one running operation and one waiting operation;
a full queue refuses immediately. Stores wait for the native queue's
acknowledgment, so a stalled compositor cannot accumulate unbounded pending
text; an expired store is refused before it changes a selection. Blocking Wayland loads run off the UI thread,
with the same two-second absolute deadline used for arboard reads. Each request
owns its reply channel, so a timed-out result cannot answer a later request.
The Wayland read caps bytes while it reads the selection pipe and checks the
deadline before every read; invalid UTF-8 is replaced after the cap. Terminal
paste uses `paste-max-bytes` (64 MiB default, 1 KiB to 256 MiB), UI text fields
and paste previews keep a 4 MiB acquisition cap, and OSC 52 keeps its 1 MiB cap
(each with the extra-byte acquisition allowance); policy, ordered journal,
marker scrubbing, bracketed paste and paste protection stay in their existing
layers.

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

A paste takes one thing from the clipboard, in one order on every platform: a
file list, then text, then an image (`clipboard::PasteContent`). Text wins
over an image because a source that offers both, such as spreadsheet cells,
means the text. With `paste-files = off`, a clipboard that holds local files
pastes nothing: not the list, and not the plain-text copy of the paths that
file managers add beside it. arboard is asked one format at a time in that
order. On Wayland the bridge is the authority for CLIPBOARD and arboard is not
asked as well: an X11-owned selection reaches a focused Wayland client as an
ordinary offer. There `wayland::offer` negotiates from the offer's type list,
with no trial reads, and `receive` is only ever sent one of Kettle's constant
type names:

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

`text/uri-list` is read in preference to `x-special/gnome-copied-files`, which
is the same list after a `copy` or `cut` line. The vendored arboard URI
classifier serves X11 clipboard lists, Wayland offers and Wayland drops.
It accepts empty and `localhost` authorities for local paths. A received
list is *malformed*, and refused whole,
when it is not UTF-8, exceeds 1 MiB, has an entry over 16 KiB or one that is
not a URI, has a local `file:` URI that is not exactly one absolute path (a
bad escape, an encoded `/` or NUL, a `..` segment, a query, a fragment, user
information or a port), or names more than 32 local files. A well-formed list
with an entry that is not a local file (another scheme, or a `file:` URI on
another host) is *foreign*: Kettle types no path from it, a drop refuses it,
and a paste falls back to the offer's text. With `paste-files = off` a foreign
list that also names a local file pastes nothing.

| Read | Size cap | Then |
|---|---|---|
| text | `paste-max-bytes` (64 MiB default, up to 256 MiB) for terminal paste, or 4 MiB for UI text fields and paste previews, plus the extra byte that reports an oversize paste | paste protection |
| file list | 1 MiB, 32 local files, 16 KiB a URI | shell quoting; a name that cannot be typed exactly pastes nothing |
| PNG | 64 MiB, on Wayland and X11 | decode limits below |

Where and for how long a paste reads depends on the backend:

- **Wayland.** Every read of one paste runs on the clipboard worker under one
  absolute two-second deadline. The worker waits on the selection pipe with
  `poll` for no longer than the time left, then reads; it sets no receive
  timeout, which some systems refuse once the writer has closed with data
  still to read. A source that stalls costs the window thread that one
  deadline and no more, and a result that arrives late is dropped.
- **X11.** arboard is asked on the window thread, one format after another:
  the file list, the text, then the image. Each read has its own two-second
  deadline. A text or image timeout ends the paste. A failed file-list
  transfer falls through to text because xclip answers every request with
  its own type and other owners may leave unsupported requests unanswered.
  When the URI list is received, its classification follows the offer
  table above.
- **macOS and Windows.** arboard is created and asked on the clipboard
  worker thread (`clipboard::worker`), in the same order. The formats of one
  paste share its deadline, two seconds, and once it has passed no further
  format is asked for. No deadline reaches into AppKit's
  `stringForType:` or Win32's `GetClipboardData`, so an owner that never
  answers keeps the worker, and every later request times out, until it
  answers or exits. A request still queued when its caller stops waiting
  is not asked of the owner. The text cap is checked once the system has
  handed the text over, so it bounds what Kettle keeps, not what a read
  holds (`docs/AUDIT-DEFERRED.md`).

  On macOS a paste the user asked for (a terminal paste, a modal field, the
  find bar) frees the window after those two seconds and still takes the
  answer if it comes within a minute more (`clipboard::LateAnswer`): the
  system may be waiting for the user to allow the paste. The minute is
  measured on `Instant`, which does not advance while the Mac sleeps. A
  notification says the paste is coming; the notification worker cannot
  withdraw a notice, so its text states the rule, not a state. Each window's
  turn looks for the answer (`App::poll_clipboard_wait`). A terminal paste
  is delivered only to an unchanged `PasteDestination`: the same pane, or
  the same broadcast scope reaching the same panes in every window, with the
  same modal and preview lane on top, the rule a paste confirmation's
  consent follows. A field's paste goes to its modal while that modal is on
  top. An answer whose destination changed without input in the window (a
  menu-bar tab switch, another window's broadcast, a pane that exited) is
  dropped, and a notification says why when there was an answer to lose or an
  error to report (an empty clipboard stays quiet, and a timeout still
  reports timeout). A fresh key press, a click, a non-zero scroll wheel
  event, a drop, input-method text, a control client's UI key, or an
  assistive-technology edit, selection, focus or press in that window, or in
  any peer window holding a recipient pane of a cross-window broadcast
  group, drops the wait first, so a paste never lands behind later input. A
  key that pastes into the same waiting target (the paste chord for that
  modal field or the find bar, or a Paste or Paste Selection keybind when no
  modal holds the keyboard for a pane wait) joins the wait instead of asking
  the clipboard again. Once nobody waits for a paste, the worker asks its
  owner for no further format.

  A program's read (OSC 52) and paste previews keep the two-second bound. On
  the worker (Wayland, macOS, Windows), a preview reads the file list and the
  text under one deadline and stops after the first timeout; on the caller
  thread (X11), a file-list timeout is treated as no list and the text keeps
  its own two-second read, matching a normal paste. Shift+right-click reads
  the clipboard once for both of its rows. Stores are not queued past their caller: an OSC 52
  store, or Kettle's own copy, waits at most two seconds for the worker,
  and a store still queued when its deadline passes is dropped, never
  applied later over newer clipboard contents. While a read holds the
  worker, whether a late paste or one the user stopped waiting for, a store
  is therefore served after it only if that read ends within the store's
  two seconds; otherwise it is dropped and logged. Order holds either way: a
  store is never applied ahead of a read made before it. Windows keeps the
  two-second bound for every read. On macOS and Windows the clipboard is
  unavailable for the session if its worker has not started within two
  seconds of launch; it is not retried.

A PNG from another program is untrusted. The window thread reads only the size
its header declares, for `reserve_png_from`, which refuses a side over 16,384
px or more than 256 MiB as RGBA8 before anything is decoded or written. The
`PngEncoder` thread decodes it with `image::Limits` set before the decoder
reads the header (the same side limit, and `max_alloc` of 256 MiB, which the
decoded buffer is charged against before it is allocated) and re-encodes it,
so every file in `kettle-paste-*` is a PNG Kettle encoded, with no ancillary
chunk from the source. The room reserved for a waiting source is at least its
own size, so the store's 256 MiB budget bounds the sources in the queue. The
X11 route decodes in the vendored arboard under the same limits. An image that
cannot be read, decoded or stored pastes nothing and shows one notice, on
every backend: over the read cap or the decode limits, undecodable, or
offered and never sent (the timeout notice). A clipboard with no image at all
pastes nothing quietly. Preview
image copies keep their arboard worker. Native Wayland selections require
focus, and no data-control extension is required.

## Private clipboard images and video receipts

Pasted clipboard bitmaps add a narrower ephemeral-file lifecycle on top of
those primitives. One process owns at most 64 PNG handles and 256 MiB of final
encoded PNG bytes; the streaming writer refuses a write that would cross the
remaining aggregate budget and removes a failed/partial object through its
creating handle. The window thread only checks a bitmap and reserves its
PNG's room (`reserve_png`); one `PngEncoder` thread encodes in paste order and
the window keeps the result (`keep_png`). Pastes made meanwhile wait in a
bounded queue behind it, so they land in order: 64 entries, pastes up to
`paste-max-bytes` or 64 MiB in all (whichever is larger), and keys typed
behind them in 16 MiB that pastes never take.
An empty bootstrap object establishes and identifies the owner-private session
directory before any clipboard content is written.
Every Unix PNG is then created with `openat` beneath that held descriptor, so a
rename/path replacement cannot redirect screenshot bytes; Windows pins the
directory name by denying delete-sharing before real PNG creation. A successful
object is reopened relative to the held session directory (`/proc/self/fd` or
`/dev/fd` on Unix) and must match the creator's kernel identity before that
creator is released; the retained handle and descriptor-relative path are the
authority used at shutdown. The session directory is never recursively
deleted: Windows transitions from the lifetime pin through an identity-matched
cooperative handle to a DELETE-capable handle, then marks that exact empty
directory for deletion; Unix compares the held
device/inode, owner, and `0700` mode immediately before removing the empty name
beneath the sticky or private scratch root. The remaining Unix check/remove
window is limited to the same effective UID; sticky/private parent policy
prevents a different principal from replacing the session name.

The UI keeps a separate, bounded renderer copy beside each retained PNG: at
most 256 by 160 RGBA pixels, scaled once when the paste file is created. A
receipt can be constructed only by resolving the exact path back through that
retained-image table, and it is shown only after the initiating pane accepts
its own path bytes. A broadcast accepted only by another pane cannot put
success chrome over an initiating pane that rejected the paste. File-list
paste, ordinary drag and drop, terminal output, and arbitrary path text never
enter that one-shot lookup. Cancelling or rejecting the bitmap paste discards
its preview, so reusing the managed path later cannot resurrect a thumbnail.
Receipt state is window-local and pane-pinned; moving focus never projects it
over another split. Paint, pointer blocking, and accessibility all use the same
geometry result, while the image has its own single-instance GPU pipeline so
terminal glyphs cannot cover the thumbnail and the thumbnail cannot cover its
labels. Before handing the private path to the OS launcher, Kettle reopens the
PNG through the held session directory and requires it to match the retained
kernel identity. The owner-only session directory prevents another principal
from replacing the name between that check and the path-based launch.

Explicit video file lists use the same receipt geometry without sharing the
managed-image trust root. The event loop only classifies absolute path syntax
and pastes it normally. Once the initiating pane accepts the paste, one of two
background threads sends the first video path through a bounded eight-job queue
to a receipt check: the current executable, run as a hidden helper. The check
requires a non-link regular file whose file and parent chain reject mutation by
an untrusted principal. It holds the file open and compares kernel identity,
timestamps, size, and a bounded first/middle/last SHA-256 sample when it opens
the file and again before it answers. On macOS and Linux it decodes nothing;
on Windows it also asks the Shell for the poster (below). Each check has a
two-second deadline. A deadline failure gets one fresh-child retry; other
failures remain final. If a child cannot be reaped, its queue thread sends a
failure for the current receipt and retires instead of risking another job
beside an unbounded child. A changed, missing, or untrusted source gets no
receipt. The check answers with the file's size and its device, inode and
modification time and the sampled fingerprint; on Linux also the video's
cached thumbnails (below), and on Windows the poster itself, at most 256 by
160 RGBA pixels. The parent reads
the answer up to the longest frame the check can send.

On macOS and Linux the poster comes from the media worker
(`kettle-media-worker`, see [Crates](crates.md#crates)), never from the GUI or the
check. The GUI sends an
Auto job on the checked path, attested by the device and inode the check
opened, so the worker reads only that file, under its sandbox, with its
decoders: AVFoundation on macOS, then the user's ffmpeg. The GUI keeps the
result only when it is a video's and the worker's path identity equals the
check's, so a file changed in between gets no poster. On Linux, when no
decoder can make one (none installed, the codec or container unsupported, no
sandbox, or a stream the decoder fails on), the video's cached thumbnails
stand in. The check computes the video's file URI and its MD5, as the
[Freedesktop thumbnail standard](https://specifications.freedesktop.org/thumbnail-spec/latest/)
names cache entries, opens each size's PNG through the same held, trusted
parent chain, and names each with the device and inode it opened, largest
first. The GUI sends each in turn as a CachedThumbnail job held to that inode
and to the video's URI and the modification time the check saw. The worker
reads the PNG's `Thumb::URI` and `Thumb::MTime` before it decodes a pixel; a
cached thumbnail is a raster, so, like any raster, it renders in the bounded
worker even where the sandbox cannot be applied. Either poster is kept only
when a second check finds the same file, device, inode, size, modification
time and sampled contents, still held as the first check held it: the worker
read the file on its own, so a video rewritten in place with its time
restored, replaced, or made writable by another user since gets no poster. No
PNG or video byte is parsed in the GUI. On Windows, where no media worker
runs, the check asks
[IShellItemImageFactory](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nn-shobjidl_core-ishellitemimagefactory)
in a fresh STA. A checked video without a poster keeps a generic receipt.

One deadline, 20 seconds from the request, bounds a receipt's queue wait,
checks and poster: no check attempt or render starts after it, and each waits
no longer than it. Pending window state has a 22-second deadline: that
deadline and finite slack for cleanup and dispatch. An unusually loaded host drops the optional receipt rather than retaining pending
state indefinitely. The video card has no open action, so the parent never
reopens the path after validation. A primary press on its body or dismiss
target consumes the hidden terminal click and removes the card. The hidden
check dispatches before update recovery and application startup, so receipt
work never takes install locks or launches an update helper.

The check must be the same build as the GUI that starts it, and an update can
replace Kettle's executable while it runs. On Linux the GUI starts
`/proc/self/exe`, which names the running image even after its file was
renamed or deleted. Elsewhere it starts the path it was launched from, so
every request carries the GUI's source identity in a versioned frame
(`KTLVPIN2`), which `main` records before the check dispatch: the version and
a hash of the Rust sources (every file under `crates/`, the workspace
`Cargo.toml` and `Cargo.lock`), computed by kettle's build script without git
(`KETTLE_SOURCE_ID`), so builds of different sources differ while a rebuild or
reinstall of the same source, in a checkout, a tarball or a Nix sandbox, does
not. A check of another build, or one that sees an older frame, exits with its
own skew code; the GUI does not retry it, logs once that previews wait for a
restart, and shows no video card. Its answer is a versioned frame too
(`KTLVPOU2`).

Before answering, the check reads at most 64 KiB from its retained file and
uses `kettle_media::video::sniff_video_container`. This pure, allocation-free
classifier recognizes ISO-BMFF/QuickTime, Matroska/WebM by their EBML DocType,
RIFF AVI, FLV, MPEG program/elementary/transport streams, Ogg and ASF. Work is
linear in the bounded prefix with constant auxiliary storage. Complete inspected
header fields and declared file extents identify a family; they do not prove
that the file has a video track or that a platform supports its codec. The
background caller owns the prefix buffer and file I/O. Filename extensions
still schedule receipt candidates cheaply on the event loop, but text or
still-image containers with video suffixes receive no card. Movie content with
another supported video suffix can receive a card.

The same store, as a second `PastedImages` of kind `paste_image::OPENED`,
holds the PNG copies a card menu hands to the image viewer: prefix
`kettle-open-`, 32 files and 128 MiB, and, since the viewer reads its copy
when it opens it, it drops its oldest copies to make room (`drop_oldest`, for
as much as the new PNG can take) instead of refusing, numbering on past its
file count. A copy stays at least a minute (`StoreKind::min_age`) so its
viewer can read it; a store full of newer copies refuses another, which the
user hears as busy. A copy it cannot delete stays counted against the bounds
(`StuckImage`) and cleanup tries it again. At exit the App closes the store
(`PastedImages::close`), so an open still on its way cannot leave a copy
behind. The App holds it behind a mutex so `media::external` can write
off the window thread; `hand_over` checks the viewer, writes the copy, marks
it downloaded through the held handle (`mark_downloaded`), checks it is still
the file Kettle wrote (`path_still_matches`) and starts the viewer, all under
that lock, and at most two opens are prepared at once.

Linux prefers root-owned `/usr/bin/loupe`, falling back to `/usr/bin/eog`.
`media::external::loupe` starts Loupe without a filename when necessary,
resolves its unique session-bus name, and checks its UID, process instance and
held executable before sending the private PNG URI to that connection's
`org.freedesktop.Application.Open`. Alias replacement cannot redirect it.
Startup takes at most five seconds; calls take one second, replies at most
4 KiB and the URI at most 16 KiB. Failed startup cleans up only its own child.

A third `PastedImages`, of kind `paste_image::VIDEOS` (prefix
`kettle-video-`, 8 files and 8 GiB, oldest dropped once five minutes old),
holds the copies of video files a card menu or the lane's `↗` hands to the
video player, each named `NNNN.<ext>` with the extension of the container
its bytes are (`VideoContainer::extension`); a store accepts only its own
kind's extensions, in names and in the crash sweep. `begin` makes room and
names the next file and `finish` keeps it (length, a fresh handle that is
the same file, the caller's check, the session still held), shared by
`save_rgba` and the video copies. A video copy is made without holding the
store: `reserve_copy` sets aside its name, place and bytes (counted against
the bounds until it is kept or given back, its name taken at once so two
copies made together never share one) with its own handle on the session
directory; `Reservation::copy` then clones the held source where the file
system makes one (`fclonefileat` on macOS, made owner-only with `fchmodat`
before it is opened; `FICLONE` into a new owner-only file on Linux) or
copies it a 1 MiB chunk at a time with `pread` and `pwrite`, asking before
every chunk whether to end and whether what the store's byte copies have
left to write (`Pending`, shared by copies made at once) still fits with
2 GiB free, and asking again before and after a clone. The caller checks
the copy against the source, also without the store, and discards one that
is not what was shown; `keep_copy` keeps it
through `finish`, or discards it, with the directory cleanup left for it,
once the store has closed. `release` gives back a reservation whose copy
failed, and `remove` deletes a kept copy that never reached the player.
`media::external::video` owns the rest: `Player` (QuickTime Player,
verified by Apple's signature requirement, or `/usr/bin/mpv`, trusted as
the image viewers are), what each `plays`, and `start`, which gives mpv the
copy's own file read-only as descriptor 3 (`pin`) so it plays what was
checked; `VideoSource`, built from the shelf item's path, digest, title and
the worker's `VideoInfo`; and `Held`, which reopens the file as the worker
did and checks its identity, its first 64 KiB against the poster's digest,
and its sniffed container before anything is copied, then checks the copy
the same way and the source unchanged. The App holds the store in a
`media::external::PrivateCopies`; its `close` sets the flag a copy asks
about and then takes the store, which nothing holds while a copy is made or
checked, so exit waits only on Kettle's own temporary directory; `start`
asks the flag last, just before the spawn. `private_copy`, shared by the
video and document copies, reserves the copy, makes it and runs the
caller's check without the store, then keeps and marks it under the store,
releasing or deleting it on any failure; `copy_failure` turns why it
failed into the notice. `watch` waits for what was started (`open` on macOS,
mpv or a newly started image viewer on Linux) and reports one that exits with an error. Nothing in the GUI parses video: what a video is
comes from the worker, and its bytes are only compared.

A fourth `PastedImages`, of kind `paste_image::DOCUMENTS` (prefix
`kettle-document-`, `.pdf` only, 8 files and 512 MiB, oldest dropped once
five minutes old), holds the copies of PDFs a card menu or the lane's `↗`
hands to the document viewer, in its own `PrivateCopies`.
`media::external::document` owns `Reader` (Preview, verified as the image
viewer is; Papers at `/usr/bin/papers`, else Evince at `/usr/bin/evince`,
each trusted as the image viewers are and given the copy's path: both are
non-unique applications, so a launch never forwards its file to one already
running, and the program checked is the one that opens it) and `DocumentSource`, which a PDF item gives as its file and digest or
its held bytes and digest, and nothing once its bytes were released.
`Outside::of` sends a PDF there, never to the image viewer. A file is
reopened as a video's is and copied only while its identity is the one
shown and it is no larger than `MAX_PDF_BYTES`; held bytes are first
checked to have the digest shown, then written by `Reservation::write`,
which goes through the same chunked path as a byte copy (`Origin::Bytes`,
read through `ChunkSource`), keeping the same 2 GiB free. Either copy is
read back whole through `kettle_media::content_digest_read` and kept only
when its digest, with the shown identity, is the one the pages were
rendered under, and a file's identity is checked again after the copy.
`hand_over` checks the viewer before copying and hands the copy over under
the store's lock once it is still Kettle's and exit has not begun.

Crash cleanup recognizes only the four store kinds'
`kettle-<kind>-<canonical-pid>-<canonical-u128-nonce>` directories:
`kettle-paste-` (pasted PNGs, children `0001.png` through `0064.png`),
`kettle-open-` (viewer PNG copies, up to `999999.png`), `kettle-video-` (player
copies with their container's extension) and `kettle-document-` (PDF copies),
each with canonical zero-padded children. Cleanup runs on a background
thread so a damaged namespace cannot delay event-loop/window creation. It stops
after 250 ms, 8,192 root entries, 64 stale attempts, or 32 successful sessions
per kind; each session is capped at its kind's file count (64 pasted images,
32 viewer copies, 8 videos or 8 documents). A candidate must be older than 24 hours,
its creator must be definitively dead (`ESRCH` on Unix; queryable
non-`STILL_ACTIVE`/invalid PID on Windows), and every child must open relative
to the held directory as a current-user/private, non-reparse, single-link
regular file. Handles for all children are acquired before deletion begins;
unknown, malformed, linked, nonregular, untrusted, live-PID, or
time-indeterminate candidates fail closed. PID reuse therefore delays
reclamation rather than risking a live sibling.

`kettle-update` composes those primitives into one managed-install
transaction. Kettle 4.0 uses that transaction for supported Linux installs.
Windows distribution ended after 3.3.0; the Windows updater description below
records the final supported design rather than current install architecture.
Its complete source, including `scripts/install.ps1`, is archived at the
`v3.3.0` tag.

The archived Windows path named archive/helper/backup/quarantine state from one
exact decimal PID-and-epoch-nanoseconds id. Its schema-3 pending capsule carried
the exact signed release document and signature, selected asset digest, inner
package manifest, and retained archive/helper identities. The helper rechecked
that capsule against the compiled Ed25519 key and freshness window after taking
the update and running locks, read the actually installed version from the held
PE version resource, and accepted only a strict upgrade.

The Linux path and archived Windows path parse the digest-verified archive
directly and materialize its manifest-verified members into immutable byte
buffers; transaction publication
never returns to an extracted pathname. The release grammar is capped at 128
entries and 512 MiB. Before a backup pathname can appear, the schema-2 journal
durably records a transaction-bound `backing_up` intent with the destination's
prior size and hash. Recovery accepts an absent or partial backup only for that
one intent and only while the live destination still matches the recorded prior
bytes; established backups must exactly match the journal's paths, sizes, and
hashes before rollback or cleanup. Rollback also compares each live destination
with the recorded replacement fingerprint and preserves later writes on
conflict. A committed journal retains the last-known-good bytes until a process
at the target version reaches the managed startup checkpoint.

The Linux install plan keeps fixed payload files in one explicit map. It adds
changelog archives only from manifest-verified files named exactly
`docs/changelog/CHANGELOG-<major>.x.md`, where `<major>` is `0` or a decimal
without a leading zero. It sorts those entries and installs them with mode
`0644`. Other files or nested directories below `docs/changelog/` make the
package unsafe instead of creating a new install destination.

Linux retains the open descriptor-relative parent until each destination
snapshot leaf is opened; a `/proc/self/fd/...` capability can therefore never
be converted into a dangling path that misclassifies an existing file as new.
Linux installer layouts add a second, user-visible provenance layer at
`share/kettle/install-files.json`: it binds the normalized prefix and owner to
the sorted path/mode/size/SHA-256 identity of every managed file and records
only directories that Kettle created. Install, authenticated update, and
uninstall walk components without following links, validate owner/write modes,
and verify the complete prior record before mutation. Uninstall consequently
unlinks only recorded leaves and removes only recorded empty directories; it
does not recursively delete a shared XDG prefix or adopt a legacy tree. Before
it writes, the installer publishes an owner-only `install-pending.json` receipt
naming every file it is about to write, and removes it once the new record is
verified. A failed publish records what it did replace when that record would
be complete; a retry or uninstall accepts a file that differs from its record,
or has none, only when it matches the receipt. Equal bytes alone never adopt a
file. A self-update rollback that could not finish leaves its journal, which
the installer reads as the same kind of receipt: files matching the bytes it
shows the update left in each entry's state join `install-pending.json`, and
the journal and its matching backups are retired before the installer writes
anything. Startup
and explicit update first authenticate the marker, layout, prefix ownership, and
update journal under the update lock; they recover an incomplete transaction
before checking file-content provenance, so the old record cannot strand the
recovery data after a crash between publication and provenance replacement.
Linux updates preflight both binaries and publish the worker before the GUI
inside that transaction. A running old GUI rejects a new worker at the build
handshake. The 4.9 updater carries inert worker bytes and metadata as
shell-integration data; the first new process recovers its update journal,
then promotes the recorded matching capsule into the sibling binary path in
a second transaction under the same lock. A prepared migration rolls back
before retry. Missing or unusable migration data leaves text startup usable.
Once the worker exists, steady startup skips capsule and provenance hashing.
The archived Windows lock order was update then running; the helper released
running then update after durable commit and pending-record removal, before
asking a fully qualified system PowerShell to execute the exact
archive-verified `install.ps1` while a no-write/no-delete handle remained held.
The PowerShell installer implemented the same byte-range and sharing contract
while retaining non-reparse directory handles from the drive root through the
prefix, so validation and
leaf-only mutation cannot be redirected through an exchanged ancestor.
The archived Windows installer separately protected permanent state: every
created root, managed directory, coordination file, staged payload, and
published file had an explicit protected DACL for the initiating identity,
SYSTEM, and Administrators.
It held and validated the fixed-volume ancestor chain before root creation,
rejected untrusted replacement rights, and required that exact ACL on an
existing root. An opt-in legacy migration from a trusted external installer
accepted only the bounded known tree before replacing inherited ACLs.
On archived Windows installs, a pending helper could not replace the mapped
`kettle.exe`/`kettle.com` images until the old process released its
running-install guard and exited, so that process could not transparently
re-exec the replacement and still propagate its eventual status. A bare GUI
handoff could exit zero, but any invocation with arguments printed that no
requested work ran and exited 75 (`EX_TEMPFAIL`). This kept help/version,
configuration checks, CLI subcommands, and MCP launchers truthful while the
verified update waited for other windows to close.
After extraction, the supported Linux updater and archived Windows updater
verify any inner package manifest that is present. Signed release archives from
v2.36.0 onward must contain that manifest; older archives may omit it for
compatibility, but do not bypass verification when one is present.

Managed-recording retention also deletes through these primitives. It keeps
the candidate locked while `kettle-state` proves the path still identifies the
open private object; Windows marks that kernel object for deletion through a
reopened handle, while Unix unlinks the verified leaf relative to its held
parent directory.

## Paste consent and context-menu nesting

Text paste consent is a `kettle-ui` confirmation action carrying bounded text,
the original pane, and the broadcast scope and recipient set. Consent fails
closed if that scope changes. Queued input behind a paste cannot pass through
an unanswered confirmation. `kettle-config` owns the `paste-protection` policy;
`input::paste_payload` removes both bracketed-paste markers, in their 7-bit and
C1 forms, in every mode, and inside bracketed wrappers every other ESC byte and
the signal bytes 0x03, 0x1A and 0x1C (0x19 too on macOS). Marker removal is one
stack pass to a fixpoint, run again after the byte removal, which can join the
halves of a C1 marker.
`paste_safety` scans Unicode code points in linear time for the summary, the
findings and the control-removing alternative. It removes whole escape/control
strings, retaining TAB/CR/LF even within malformed strings. `findings` returns
at most one entry per kind of control, ranked by an enum's derived order with
the end marker first; that order picks the control the preview is anchored on
and the four rows shown. With more than four kinds, rows go first to the end
markers and the kinds that reach the program, then to ESC and the signal bytes
a bracketed paste removes, and the rows chosen stay in ranked order.

Preview work is capped at 160 columns and three lines whatever the clipboard
size. Columns count what is drawn: a tab is four (it is shown as spaces), a
chip is as wide as its letters (`ESC` and `CSI` three, `^C` two, a
direction-formatting character such as `U+202E` six), and any other
character one, wide ones included. The window opens at the start of the text
and moves, with at most 40 columns of lead-in, only when it ends before the
anchor does.

A paste question carries a `PasteQuestion` beside the generic dialog state: a
`kettle_render::ConfirmDialogDetail` (preview with token ranges, summary,
findings, policy text, link, and the description assistive technology reads),
one access key per button, and the recommended button. `ConfirmDialogLayout`
resolves all of it: buttons in one row of equal widths inside 480 units, else
one row of natural widths in a dialog widened to at most 800 units, else one
full-width stack; the preview box, a chip per token, the findings rows and the
pinned policy line with its link. The link is the focus stop after the last
button and the first in focus order. The same layout serves painting, pointer
input, AccessKit and `ui_geometry`, which carries rectangles and the fixed
labels only; the reason, preview and findings never leave the process. The
painter refines each chip and access-key underline from the shaped glyphs, so
a fallback face that leaves the cell grid moves them with the letters. The
recommended button and the link use the window's accent unless its hue is the
warning colour's (a window's accent can be the theme's red); then they take
the first palette colour of another hue, so the recommended and the
destructive choice never look alike. The summary's counts share a line while
they fit, and like the policy line drop their separator where a line breaks.
The dialog adds no IME caret.

Keys are decided by one function, `confirm_key_outcome`, over the dialog, the
logical key, the modifiers and three flags (`vim-menu-nav`, stacked, macOS);
`confirm_dialog_key` only carries the outcome out. Access keys need Alt and
compare the logical key only. A bare letter never sends the text as it is:
`y` activates only a sanitising recommended button, and only when its text
cannot run a line (no recipient was unbracketed when Kettle asked, or the
text has no line break). What a stop does is
`confirm_stop_action`: Cancel, the Settings link, or the dialog's action for
that button. `answer_confirm_stop` answers the question with a stop as far as
the window goes and returns what the app still does: for the link it runs the
Cancel routine and returns Settings on the `paste-protection` row, which
`resolve_confirm_button` opens. Cancel is `cancel_confirm_dialog_in`: it drops
the dialog, and with it the pending text, target and broadcast consent. It
does not touch the paste queue. Queued input that comes ready while any
confirmation is open is discarded by `drain_queued_pastes`
(`confirmation_refuses_queued_input`); what is still waiting afterwards is
judged on its own. `close_all_modals` calls the same Cancel routine, so the
link behaved this way before it was made explicit.

Findings are mode-aware through the encoder's own predicate,
`input::bracketed_paste_drops`: a row is marked removed when the encoder
strips that kind for every recipient (the markers always; ESC and the signal
bytes when no recipient is unbracketed), and the raw Paste is destructive
when a control survives it or the text carries an end marker. Bidirectional
formatting characters are a finding, counted with the controls and removed
by `without_controls`; `PasteProtection::confirms` does not ask for them
alone. `ui_geometry`'s confirmation object is built by `confirmation_json`.

The action records whether the question was asked for an unbracketed
recipient. When it is answered, `App::answer_text_paste` samples the broadcast
scope, the recipients and their modes once, and `text_paste_dispatch` decides
on that snapshot: nothing is sent when the scope or the recipient set changed;
a question asked with every recipient bracketed does not cover a recipient
that has since turned bracketed paste off, if the chosen text has a line
break or a control in it (`paste_answer`), so Kettle sends nothing and returns
the question again for the modes of now, its reason led by a sentence saying
why (`PasteAsk::reasked`). Otherwise the same snapshot encodes
the paste. A mode change between that sample and the write is not covered; the
snapshot decides, as it does for a paste Kettle never asked about.
Path pastes retain their stricter rejection of control characters in filenames.

OSC 52 operations remain ordered in the terminal clipboard journal. The UI
records successful platform clipboard writes in per-pane notice state, with a
five-second successful-copy interval and separate lifetime read/write denial
latches. A notice names the pane's foreground program through the close
question's label (`argv[0]`'s base name, sanitised, at most 32 columns, `None`
for an interactive shell), looked up only when a notice is about to show,
after the throttle. The foreground program is not necessarily the sender (a
background job in the pane can write OSC 52), so the text says "while NAME
was in the foreground". A refusal names the Settings row by its translated
label and category. The pane's dismissible notice uses the persistent notice painter and
its shared word wrapper, geometry, hit tests and polite AccessKit status. Held
process banners take precedence. Notice content contains counts and policy text,
never clipboard contents, and never moves terminal or IME geometry.

Context menus keep ancestor levels and their physical anchors while a submenu
is open. The app supplies each panel to the renderer in stacking order and
uses the same geometry for pointer input, AccessKit bounds and `ui_geometry`.
Ancestor text is clipped under child panels. AccessKit nests the child Menu
under the expanded parent MenuItem, with actions on visible ancestor rows.
Menus have no editable text or IME caret; paste consent reuses the existing
confirmation layout and IME ownership rules.

A row that toggles a setting, such as Read only or a Preferences choice,
carries a `MenuToggle` (check box or radio, on or off) beside its label. The
painted label still starts with the state's marker (`✓ `, two spaces, `● ` or
`○ `), built from that state, so the two cannot drift. AccessKit gets a
MenuItemCheckBox or MenuItemRadio with the toggled state. A row's shortcut is
set as AccessKit's keyboard shortcut and kept as its description: the locked
adapters (`accesskit_macos` 0.27, `accesskit_unix` 0.24 through
`accesskit_atspi_common` 0.21, `accesskit_windows` 0.35) do not pass the
shortcut property to the platform, so the description is what screen readers
announce. AT-SPI has CheckMenuItem and RadioMenuItem with the checked state,
and UIA has check box and radio button controls, so on Linux and Windows the
name drops the marker. On macOS both toggle roles are AXMenuItem, the adapter
sets no AXMenuItemMarkChar, and the state is only the item's boolean AXValue,
which VoiceOver is not known to speak for a menu item; there the name keeps
the painted marker (`MENU_TOGGLE_MARK_IN_NAME`), as it always has, so the
state is still read. Separators stay out of the tree, because AccessKit's
only separator role, Splitter, is an AXSplitter on macOS.
