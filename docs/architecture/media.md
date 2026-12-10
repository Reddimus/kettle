# Media worker and inline media

Part of the [Architecture overview](../ARCHITECTURE.md). The media crates and worker process, registered inline media cards, and the video viewer.

Build `kettle-media-worker` in a separate Cargo invocation with
`--profile media-worker` so GUI clipboard codec features do not unify into the
worker's codec graph.

```mermaid
flowchart LR
    accTitle: Media crates and processes
    accDescr: kettle-ui hands a job to the kettle-media client, which starts a checked worker beside Kettle, and the worker holds its inputs, confines itself, and renders them into bounded RGBA.
    subgraph gui["Kettle process"]
        ui["kettle-ui<br/>job queue, shelf, cards, viewer"] --> client["kettle-media client<br/>frames, caps, build handshake"]
        platform["kettle media_platform<br/>worker beside the executable,<br/>signature checked on macOS"] -.-> client
    end
    subgraph worker["kettle-media-worker process, one job"]
        hold["Hold the files<br/>the job names"] --> confine["kettle-media-native sandbox<br/>Landlock + seccomp, or Seatbelt"]
        confine --> render["kettle-media-render<br/>raster, SVG, Mermaid,<br/>PDF, video stills"]
    end
    client -->|"Hello, then Job"| hold
    render -->|"Rendered: RGBA and digest"| client
```

`kettle-media` defines the media protocol for agent visuals: bounded jobs and
results, the effective theme, caps, source authorization (an external request
can only carry an attested path; a GUI user pull needs an explicit action
witness), the build handshake and the binary frames between the GUI and a
media worker. It opens no files and starts no process itself. Its `client`
answers whether media previews are available, from a background check that
never blocks the caller; the filesystem, signature and process work comes from
a `WorkerPlatform` its caller supplies, so the crate keeps its unsafe-code ban.
The `kettle` binary supplies one (`media_platform`): the worker beside the
running executable, recorded at startup, never from `PATH` or the working
directory, with its file checked and, on macOS, its code signature checked
against Kettle's own requirement. `kettle-ui` receives the configured client
and reports it in `get_state`, with the video decoders a worker here has
(`kettle_media::video::DECODERS`: AVFoundation then ffmpeg on macOS, ffmpeg on
Linux) and that no GStreamer is used. A worker that passes these checks reads as
available; each render still requires the matching build handshake. Kettle and every worker share one
build identity, the source hash its build script computes
(`crates/kettle/build_support/source_id.rs`). `kettle-media-worker` is that
worker, a separate executable shipped beside the terminal on Unix that serves
one job per process. Before a job's media or fonts are read, it opens the
files the job names (`kettle_media_render::source::hold_inputs`, checked as
rendering checks them, and admitted on that thread: rendering then reads
each through its own handle, positionally from its start, keeps a failed
file's failure and refuses any path the job never named) and confines
itself to them with
`kettle_media_native::sandbox` (Landlock and a seccomp filter on every
thread on Linux, a parameterized Seatbelt profile on macOS), adding a
trusted decoder's programs and the trees they load from
(`Decoders::sandbox_needs`, each program's package prefix from
`tools::library_tree`); the watchdog thread confines itself to nothing when
it starts and reports whether it did, and a job counts as confined only if
it did. A video, PDF, HEIF or AVIF job in a worker that could not confine
every thread is refused with `SandboxUnavailable`; other kinds still render. It
renders through `kettle-media-render`: the source is read once
through one held descriptor, the format comes from the content, the decoded
size is checked before any pixel is decoded, and the image is fitted into the
job's target box as straight RGBA. An SVG is parsed with no DTD, rewritten so
it refers to nothing outside itself, admitted on its expanded size and on
every layer resvg would allocate, and only then rendered. A per-job font
database combines the bundled face with held-read snapshots of explicitly
named regular files; only the requested collection face is inserted, with its
index preserved and bounded metadata. The worker does no host font discovery
and refuses embedded SVG/color/bitmap glyph formats. Actual shaped glyphs
produce fallback and missing-script warnings; databases are isolated across
jobs. Raster images, SVG and Mermaid diagrams are rendered, Markdown
diagram galleries and PDF pages too, and so is an Auto job: one held snapshot
of a file, classified by its bytes as raster, PDF, SVG, Markdown or Mermaid and
rendered as that, with a typed reply that says which. A PDF page is drawn by
hayro (`pdf.rs`), pinned exactly from crates.io, on white and placed
as an SVG is; the worker renders one only when it confined itself, since hayro
parses the document in-process and is younger than the rest. A gallery is the Mermaid fences
of one CommonMark document (pulldown-cmark, shared with merman-render), at most 32 of at most 64 KiB each in at most 1 MiB; its
reply carries every page, the document as read and its digest beside the
one page rendered, so later pages render from those bytes and one gallery
is one version of the file. Video stills are laid out here too
(`stills.rs`): which instants a job asks for, each frame's tile size, and the
poster or sheet with each frame's time. The source is held rather than read
(`source::Held`): an open descriptor, the identity it had when opened and
its first bytes, which classify it. An animated GIF, APNG or WebP is decoded
here (`animation.rs`); a video container needs a decoder this crate does not
have and returns `BackendUnavailable` unless the worker supplies one. A HEIF
or AVIF still (`still.rs`), known by its file-type box's brands alone
(`kettle_media::video::still_image`, within the first 4 KiB), is drawn only
in a confined worker by `VideoDecoder::still_image`, a method whose default
answers `CodecUnavailable`, then checked and fitted as a raster, its layout
keeping the still's own size.

Default journey and treemap labels gain a contrasting text outline through
merman's public SVG postprocessor. One semantic preparation and the original
deadline cover style inspection, layout and paint. Authored themes, paint or
classes opt out; font-only settings retain the outline. Shapes, typography and
layout stay unchanged. XML edits are collected in document order and written
once, in O(S + N) time and O(S + N) space for SVG bytes S and nodes N.

`kettle-media-native` supplies the decoders, as `Decoders`: on macOS
AVFoundation first for MP4 and QuickTime, behind the `avfoundation`
feature only the worker turns on (the GUI links the crate for its ACL check
and must not load the frameworks), then the user's own ffmpeg and ffprobe.
Its unsafe code is libc and Objective-C calls, each with a SAFETY comment.
AVFoundation demuxes in the worker and decodes in Apple's decoder service;
it opens the held file by descriptor and returns each frame's actual time.
Beside it `imageio` draws HEIF and AVIF stills through ImageIO, declared
by hand (`CGImageSourceCreateWithData` and the rest, linked from the
framework): from the bytes held, its declared size checked before anything
decodes, as a thumbnail no longer than asked with its orientation applied,
drawn into sRGB by the same `pixels` the video frames use. It needs nothing
beyond the worker's base sandbox: confined, ImageIO scales in software
rather than with the hardware scaler, within 2 levels of it on average. A
still ImageIO cannot read (AVIF before macOS 13) goes to ffmpeg, as a video
AVFoundation cannot read does; a still ImageIO found broken stays a parse
failure (`still_falls_through`).
ffmpeg and ffprobe are never bundled or linked: Kettle's launcher finds them
in fixed places and names them in the worker's environment
(`KETTLE_MEDIA_DECODER`), which no request can set, and they are trusted
only when no one but the user or root could have put them there. Each run is a child
of the worker in its process group, contained so it starts no process of its
own, with a fixed argument list, a fresh descriptor of the held file as its
only input, stderr discarded, its output read up to an exact size and a
deadline. ffprobe describes the streams and lists the packets around each
instant, which gives the frame actually showing there; ffmpeg then decodes
each frame by its own timestamp. The renderer lays the frames out and checks
the held file is unchanged afterwards. An Auto job, what Show sends for a
file, classifies a held file's first bytes, so a video shown to the user
becomes its poster (the middle frame fitted to the lane's box) with the same
decoders and its metadata, never read whole. The `kettle` crate's `video_frames`
module takes those stills for a model to read: `kettle video-frames` and the
full MCP server's `kettle_video_frames` open the file in their own process,
start their own worker through the same client and launcher the GUI uses,
and encode the sheet as one JPEG sized to its destination (any size for the
command's file, the 768 KiB response line for MCP) with a text index of each
frame's time. The command publishes its file from a private sibling without a
step that can destroy another file: the output's name is examined, then
exchanged with the sibling's (`renameat2` `RENAME_EXCHANGE` on Linux,
`renameatx_np` `RENAME_SWAP` on macOS), and what the exchange displaced is
removed only when it is the file examined and the output's name holds the
sheet, and exchanged back otherwise; if something else has already moved the
displaced file off the private name, there is nothing to put back and the
sheet stays. Nothing is published unless, just before it moves, the private
name still holds the sheet Kettle wrote. A free name is taken with an
exclusive rename. Where the exchange is refused (`EINVAL`, `ENOTSUP`,
`ENOSYS`, `EXDEV`), and on Windows, which has none, the old output moves
aside to a private name, the sibling takes the free name by an exclusive
rename or a hard link, and the old output is then removed; this is not
atomic, and a filesystem with neither step is refused before anything
moves. Once a name has been exchanged or moved, every removal first checks
that the name still holds the expected file; the check and the removal are
two steps, as no system removes a name only while it holds a given file, so
a file moved onto one of the command's unpredictable private names between
them is not protected. On Windows no worker exists, so this path runs only
in tests.
Mermaid goes through merman 0.9.4, pinned exactly with its layout and
painting family, under a resource-constrained policy and a two-second
`OperationControl` deadline that starts before its fonts load. Kettle
measures every label itself (`svg::text_host`, with `text_metrics`,
`text_wrap`, `text_rows` and a bounded `text_cache`) from the job's own font
database, which adds bundled Fira Sans for proportional labels, so layout and
painting use the same faces; a measurement merman made any other way refuses
the diagram. The theme canvas follows the pane's palette; white and checkerboard
canvases use a light palette. `RootBackgroundPostprocessor` sets merman's
otherwise-white background to the pane's, white, or transparent, respectively. Event-model
and Cynefin cards use background-tinted palette colors; explicit diagram colors
take precedence. Event-model headings also map text color to SVG fill. The SVG
it produces takes the outside-SVG path in a generated
mode: its style sheets are lowered by `svg::generated_css`, with simplecss as
usvg reads them; a declaration the checker cannot read, an element whose
attributes fail the checks (such as a gantt's today line far off the chart)
is left out rather than refusing the diagram; the first element with each id
owns it, written or not, so a later one loses the id and a reference never
moves to it; and relative font sizes, from attributes and style sheets alike,
are resolved against the inherited size to absolute pixels within the number
bound, or left out; and admission, the layer checks and
resvg follow unchanged. The rendered item keeps the Mermaid source as its
source text and digest. A video's item keeps its file as its source and,
as its digest, the first 64 KiB and the file's identity, with the
`VideoInfo` the worker read (its own size, length, codec, rate, sound and
container) beside the poster; no codec runs in the GUI, which only draws the
poster, its play glyph and length, and compares bytes when it copies the
file for the permitted player. The lane can play a silent preview the user
starts (`media::preview`): one VideoStills job asks for eight frames from
across the video as a four-by-two sheet, each frame within 384 pixels
(`kettle_media::video::edge_for_tiles` finds the sheet's edge), under a
two-second `RenderControl` with a reply limit of that sheet's size, through
its own queue sender (`Sender::LanePreview`), so it never displaces the
lane's other renders. The reply is checked against the job (a sheet laid out
as asked, one to eight frames, each within the edge), charged to the preview
account and held by the lane, never the item: frames are UV rectangles of
that one sheet, drawn where the poster is, so the texture uploads once. A
frame shows for its eighth of the video, between a twelfth of a second and
half a second, one step at a time with no catching up, paused while the
lane is hidden; the preview ends when the lane closes, shows another item,
or the item changes, and a stopped one keeps its frames to play again; one
let go while its frames are made cancels their job however it goes, its
window included, and frames that come after their two seconds are refused.
A new preview starts only from the user's own gesture, never while a
control request or a Lua script's action is handled. A hover loop
(`video-preview-hover`, held back by `reduce-motion`) only replays frames a
user-started preview left: the real pointer (`native_pointer`) resting still
on the picture, out from under any menu or dialog, plays them for at most
four seconds, once a rest. Linux reads the standardized Settings
portal preference lazily, off the UI thread. One cancellable watcher shares
an atomic value across windows and uses the existing coalesced waker. Signals
that overlap the initial read trigger bounded reconciliation; owner loss or
invalid data restores the conservative no-motion fallback. Screen readers
hear the lane's notices and that a preview is being made, but not each
frame's time.

Linux sound uses the same worker executable in a separate PCM-only role.
The confined FFmpeg worker reads encoded media and sends timestamped, fixed-size
PCM through a four-credit parent relay. A first-audio-packet probe has a 1 KiB
reply cap and takes at most one second, capped at half the remaining opening
budget. A slow scan leaves video usable without sound. Whole PCM packets of leading silence
prime the audio clock before a delayed track; the feeder fills the remaining
fraction from the real packet timestamp. This keeps video moving without buffering
the whole gap or discarding audio samples. The broker alone connects to the local
PulseAudio-compatible service before confinement; it never accepts a media file.
Both workers share the session's 768 MiB footprint budget and caller-driven lease.
Their queues, commands and clock feedback stay off the GUI thread. Stream writes
use PulseAudio credit, not the later hardware presentation clock. They request
60 ms of buffering and cap negotiated storage and recovery credit at 160 ms;
invalid credit retires the output. The hardware clock remains the A/V clock. Pause corks
output, per-stream mute preserves time, and every seek retires the old generation.
Missing sound output leaves video usable with its existing Unavailable notice.

The lane plays the video itself on the user's gesture (`media::playback`),
in a worker of its own: `WorkerClient::play` opens a playback session
(`kettle_media::session`) on three threads of the session's, never the render
slot, sized to the lane's picture, and the worker serves it (`play`):
confined to the file and its decoder before reading it, it opens paused on
its first frame, and paces every frame at its time from a decoder that fills
three session buffers, with bounded decoder prebuffering. FFmpeg playback bounds
input decoding to two threads, filtering to one, and raw-video output encoding
to one. The output limit also applies without audio: automatic frame threading
can exhaust the Linux worker's 1 GiB address-space limit after a few large
frames. The resource limits remain unchanged. Sounding external playback uses two
contained FFmpeg helpers, each with a metadata-first tee and one raw pipe.
Their independent timestamp readers prevent video queue pressure from holding
up the next PCM timestamp across an interior gap. Both inputs are separately
reopened and identity-checked. The existing CPU allowance is divided between
them, one quarter for audio and the remainder for video; their sum never
increases the playback ceiling. Descendant memory remains within the session
footprint budget. Each raw pipe has two queued packets, with video and PCM
output queues bounded at two and eight packets. A common stop path kills both
helpers. Audio-only cancellation keeps video usable. Before a startup failure
can fall back to video-only decoding, both attempted helpers must be reaped;
an unreaped child remains a resource failure. Video disposal cancels both helpers
unless its consumer has actually reached EOF; helper completion alone does
not imply that queued pictures were consumed. A validated clean audio EOF,
including an empty stream after a seek beyond its samples, retains the
supported audio status.

The client keeps the newest frame, waking
the window once until it looks; the lane makes it an image on the preview
account (the frame it replaces gives its pixels back for the next) and draws
it where the poster is, at the video's size, so the image pipeline hands each
frame the last one's texture and writes it once. A playback outlives its
session: pausing keeps it, but the end, a failure, a seek (always a new
session) or a third lane playing lets it go, keeping the last frame and the
position, so Play opens a new one there. At most two lanes have a session; a
hidden lane's pauses, and stays paused until the user plays it again (a
control client or a script can be what showed it); the window comes round
each second to keep its
sessions, so a stalled loop loses them, and the worker ends a session after
five seconds without word. A session's opening is also what says whether
Kettle can play a video: Opened and a first frame, or the failure saying why
(`UnsupportedContainer`, `CodecUnavailable`, `BackendUnavailable`,
`SandboxUnavailable`), which the lane says in its footer; the `VideoProbe`
job tag stays reserved and is refused, a second open being only a slower
copy of the first. The client's `render` runs one job in a
fresh worker under startup and job deadlines, with the worker in its own
process group, killed before it is reaped; `render_with_control` adds
cancellation and one absolute deadline its caller owns. The GUI media shelf
(`kettle-ui/src/media/`), video previewer (`kettle-ui/src/video_preview.rs`),
and `kettle video-frames` call them for bounded decoding and frame extraction.
Worker protocol and admission limits are documented in
[MEDIA-PROTOCOL.md](../MEDIA-PROTOCOL.md); installation recovery is documented in
[UPDATES.md](../UPDATES.md).

## Registered inline media cards

The GUI registers cards only after an admitted display render completes;
ordinary terminal output cannot create a registration. A pane owns its `InlineCards` registry, so moving a tab preserves
its terminal, registrations and poster pixels together. No media worker starts
while opening an ordinary terminal window.

`kettle-vt` owns the shared marker codec and Kitty combining-mark table.
`kettle-core` projects long placeholder clusters to spaces in text reads,
search and terminal copy paths. Four-mark Kitty placeholders retain their
existing meaning. `kettle-render` collects complete marks separately from the
four-mark terminal cell copy, recognizes a registered footprint and paints its
geometry. Unregistered clusters use an owned fallback glyph and background;
a registered cluster with incomplete context, such as a card partly scrolled
out of a full-screen program, draws blank cells. Accepted
cells suppress raw placeholder ink, terminal decoration and cursor ink.
A card shows once per pane: when its text is printed again (a replayed
transcript, a harness's reprint after a resize), only the lowest complete copy
in the captured band, the latest one, is accepted, and the others draw blank.
A newer copy outside the band does not hide an older one in view.

`kettle show --inline` registers a third kind of card, the command line's,
whose whole text Kettle builds (`kettle_render::cli_card_text`: a fixed
`kettle show` label, the rows four columns in for the provenance tab, the
caption, CR LF line ends) and the command prints itself, so no pickup or
hook is involved. Its text must reach the pane's screen and nothing that
captures output, so the server reads the sender's standard output from the
kernel (`/proc/<pid>/fd/1` on Linux, `proc_pidfdinfo` on macOS) and requires
the pane's own terminal device, the pane's foreground process group and no
alternate screen, when the request arrives and again once the render is done.
The card belongs to the pane's own child, so a script's cards outlive the
script and the per-owner limits count per pane; no launch scope applies, so
it retires only with its pane, its item or that child.

Capture copies the viewport first and, only for a pane with registrations,
at most 13 retained terminal rows above and below it. This band covers a
12-row card and its label and caption without scanning scrollback. Offscreen
label, caption, gutter and marker cells still participate in recognition when
a card intersects the viewport. An overwrite invalidates the footprint in the
same captured frame. Only viewport cells are suppressed or painted. The
context vector and mark vectors retain their capacity between captures.

The additional context cost is O(columns) with a fixed 26-row bound,
independent of scrollback depth. Viewport collection takes priority under the
shared 4,096-cell and 32,768-mark caps. If visible marks overflow, capture
keeps complete runs of placeholder rows starting with the lowest. The label
and caption separate adjacent card bodies. Registries are capped at 64 entries;
recognition groups collected marks once, rather than walking terminal history
for every registration. Adjacent fallback cells with the same background
share a quad, clipped to their pane and terminal grid.

Preview pixels use independent process-wide 128 MiB CPU and GPU accounts;
ordinary terminal image accounts retain their existing limits. The renderer
admits a preview image layer when the first poster needs it. A refused preview
allocation leaves terminal drawing available and paints a typed unavailable
status; a later frame can retry after capacity returns. It never retains a
stale poster in place of the current card state. Per-frame card scene buffers,
label buffers and shaping keys are pooled. Pending cards use static skeleton
bars and a localized loading label, without animation deadlines.

Cards have an opaque base, a letterboxed poster, selection tint, a frame and
owned Kettle and caller labels. The Kettle badge follows the first visible
gutter row; a secondary caller label appears when another complete row fits.
Pending and unavailable status labels stay within the visible card body,
including a one-row intersection. Their rectangles are recomputed from the
current grid snapshot and clipped to the pane. Terminal selection and scrolling
remain terminal operations. The GUI registers cards for published shelf items
and returns the message the harness prints. A press released over the same card
opens its item in the centered viewer, or in the lane with
`media-open-mode = lane`, unless a dialog, menu or viewer owns the pointer.

### Linux agent card scopes

`kettle-ctl::agent_launch` owns bounded launch evidence and one-use pickup
permits. The checked Kettle launcher passes held ELF descriptors over the
private display connection before exec. The GUI duplicates only that peer's
descriptors and binds the launch PID/start, executable identity and original
pane child. The npm route additionally checks Node and its immediate native
child. Executable and npm metadata checks inspect access ACLs through the
open descriptor before accepting private-group write bits. Named users other
than the owner or root, and named groups other than that private group, must
have no effective write grant. The primary-group scan requires an exhaustive
local passwd database: every `passwd:` NSS source must be `files`, `systemd`,
`altfiles`, or `extrausers`; delegated `compat` enumeration is refused. Missing `nsswitch.conf` uses glibc's
`files` default; unknown sources, duplicate passwd rules, malformed or
unreadable configuration, and files over 64 KiB refuse the exception. A clean
`getpwent` EOF alone cannot establish that NSS enumerated every account.
This is owner-enabled local provenance, not
vendor authentication.

Rendering retains a launch witness and rechecks it before registering a card.
Hook pickup consumes its permit before checking the current native parent and
pane generation. Permits expire after five seconds; storage is capped at 64
launches and 128 pickups. No permit reaches model content or geometry/state
responses. Background registration and pickup do not draw a frame. Existing
macOS signature admission remains separate.

## Video viewer presentation

A video uses the same shelf item, sandboxed playback session and rendering
pipeline as a pinned preview. Opening keeps the 90% split frame and padding.
The overlay owns only presentation state: Theater uses 90% of the window surface
without changing pane or PTY sizes, and native fullscreen
is restored on close or pin only if entered by that viewer. Video posters and
frames share an aspect-preserving fit that can upscale; still images retain the
native-pixel cap. A decorative central Play affordance shares the picture's hit
target; playback briefly shows feedback using its existing gesture timestamp.
Controls follow the bottom edge of the fitted picture through letterboxing,
reserving their row before playback so the picture does not jump when it starts.
For portrait video, the centered row can extend into the side letterboxing to
retain seeking and time. A short viewer keeps its picture and header controls
instead of reserving a row that would leave no picture.
The hit target routes through the existing play action, including its native
user file access guard. Controls take priority over the picture, so scrubbing
never toggles playback. The backdrop reuses the projected viewer rectangle;
painting and hit testing therefore share the presentation's geometry.
Post-terminal effects (inactive-lane dimming, scrollbars and focus decoration)
are clipped around that rectangle. Each affected quad yields at most four
disjoint pieces in blend order, keeping the pass count unchanged and clipping
time and storage linear in the existing overlay count.

The interaction model follows YouTube's documented distinction between
[window-adaptive sizing and Theater mode](https://support.google.com/youtube/answer/6052392?hl=en)
and [fullscreen and player keyboard controls](https://support.google.com/youtube/answer/7631406?hl=en).
Kettle uses K, Space, T, F and Esc within the focused viewer. It opens paused,
keeps controls visible, and preserves terminal input ownership. It does not
implement YouTube's streaming, recommendation or advertising behavior.

Update toasts keep delivery separate from update policy and facts. A bounded
per-state receipt and expiring claim use `update-toasts.json` and their own lock,
so a download cannot block delivery. I/O runs off the event loop; only a
presented foreground frame acknowledges delivery. One lazy worker retries failed
receipts, coalescing them into at most three version watermarks. Late receipts
never erase a newer claim or downgrade a watermark. An interruption or write
failure before persistence can replay a notice. Closing a window releases its
unpresented claim and clears overlay ownership. Shared paint/input geometry adapts to large
fonts without changing PTY layout. About retains the untimed information.
Local fact reads coalesce refresh requests into one read at a time, skipping an
older result when a refresh arrived while it was in flight.
