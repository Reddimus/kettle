# Bounded media protocol

## Ownership

`kettle-media` is a leaf crate whose only dependency is `sha2`. It opens no files and starts no process
itself: its client reaches the filesystem and the worker only through a platform its caller supplies.
Input limits apply when validating or encoding a job
and when decoding its frame. For paths, the worker later checks the opened object's size and
permissions using the job kind's input cap. External attestations are declarations from the
caller, not proof established by this crate.

`ExternalRequest` and the private-channel `Job` use different source types and frame kinds.
External paths carry only dev/ino attestations. GUI user pulls require an explicit action
witness. Decoding a private-channel UserPull never creates a GUI witness, and changing its
frame kind to an external request makes decoding fail.

The worker answers Ready only after setup. `check_ready` compares version, source hash and
protocol version, requiring the local protocol too. It returns RestartRequired on mismatch.
`check_peer_failure(UnknownMethod)` returns ReverseSkew with the older-GUI wording. Neither
helper retries. The GUI's worker launcher owns setup sequencing and
verification of which spawned worker supplied a reply.

Callers outside the GUI never speak this protocol. `kettle show` and
`kettle_show` send the control method `show` (inline `mermaid` text, or a
`path` with its `dev`/`ino`, plus `kind: "mermaid"` to render a file as a
diagram), which [Automation and MCP](AGENT.md#showing-media) describes; the GUI
turns it into an `ExternalRequest` with an `ExternalAttested` path or inline
bytes, and Mermaid text or `kind: "mermaid"` selects the Mermaid job kind
rather than Auto.

## Wire version 10

The header is 11 bytes: `KMED`, u16 LE protocol version 10, a frame kind, then u32 LE payload
length. No padding or compression is permitted. Binary data and UTF-8 strings have u32 LE
byte lengths. Lists have u32 LE counts. Integers and f64 bit patterns use LE. Boolean and
optional-value discriminants are exactly 0 or 1. Floats must satisfy the field validators.
Native paths carry tag 0 for Unix bytes or tag 1 for Windows UTF-16LE, and the receiving
platform refuses the other encoding.

| Kind | Direction | Payload order |
| --- | --- | --- |
| 1 Hello | Parent to worker | Version text, source hash hex text, u16 build protocol |
| 2 Ready | Worker to parent | Same BuildId representation |
| 3 ExternalRequest | External to parent | Kind, restricted source, theme, canvas, target, fonts |
| 4 Job | Parent to worker | Kind, worker source, theme, canvas, target, fonts |
| 5 Rendered | Worker to parent | Width, height, RGBA blob, 32 digest bytes, optional path identity, display lines, fence count, optional index, fence sources, script names, warning codes, layout, optional exact source, optional video result, optional document page (zero-based page and page count, u32 each, for PDF and paginated Markdown), animation tag and its payload |
| 6 Failure | Worker to parent | One fixed error-code byte |
| 7 DetectedRendered | Worker to parent | One media-kind byte, then exactly the Rendered payload |
| 8 PlayOpen | Parent to worker | Worker source, max width u32, max height u32, start ms u64, max frame rate u32, sound byte: 0 off, 1 on, 2 muted |
| 9 PlayCommand | Parent to worker | One command byte: 0 play, 1 pause, 2 heartbeat, 3 close, 4 mute, 5 unmute |
| 10 Opened | Worker to parent | Video result's fixed fields, width u32, height u32, frame rate u32, start ms u64, sound status byte |
| 11 VideoFrame | Worker to parent | Sequence u64, presentation ms u64, width u32, height u32, RGBA blob |
| 12 PlayState | Worker to parent | One state byte: 0 playing, 1 paused, 2 ended |
| 13 AudioState | Worker to parent | One sound status byte: the session's sound changed from what Opened said |
| 14 PCM | Parent/worker only | Subtype, generation and the fixed fields below |
| 15 FileFactsRequest | Parent to worker | Generation u64, worker path source (inline bytes refused) |
| 16 FileFactsReply | Worker to parent | Generation u64, optional path identity: presence byte, then dev u64, ino u64, size u64, modification seconds i64 and nanoseconds u32 |

The metadata-only exchange is Hello, Ready, one FileFactsRequest and one
FileFactsReply, then worker exit. `MediaService::request_facts` uses
`WorkerClient::file_facts` to obtain file-card metadata without rendering.
The request uses the worker source's normal path authorization and must name
a regular file; the reply echoes the shelf generation. An absent identity
means metadata could not be obtained or the source failed its checks, rather
than an empty file. Both frames are private to the parent/worker channel and
are refused in the external direction. Startup, cancellation, resource and
cleanup limits are shared with rendering; the parent's 500 ms metadata
deadline starts before writing the request after Ready, bounded further by
the caller's deadline. The worker also arms a 500 ms watchdog on receipt.

PCM subtypes are Open (0: generation/start/end frames u64, muted boolean),
Block (1: generation/sequence/start frame u64, 7680-byte stereo f32le/48 kHz
blob), End (2: generation/next sequence u64), and Feedback (3: generation/consumed
count u64, optional played frame u64, clock age u32 microseconds, done/failed
booleans). Each block is 20 ms; samples must be finite. Clock age is at most
250 ms. Four cumulative credits bound queued blocks. Generations, sequence,
nonoverlapping times and phase are checked again by the receiving role.
External tools cannot send PCM frames. A PCM broker accepts no media path or
encoded format.

Job-kind tags 0 through 10 are Mermaid, Svg, Raster, MarkdownDiagrams, VideoProbe,
VideoStills, Auto, CachedThumbnail, PdfPage, Animation and MarkdownPage. An Auto job asks the worker to classify the
source by its bytes. PdfPage (job tag 8) adds the page's index from 0 as a u32; its input
cap is 64 MiB for a file it reads, and 32 MiB, a raster's, for bytes the job carries, as a
parent frame holds no more. CachedThumbnail adds the SHA-256 of the video's file URI (32 bytes), the video's
modification time in seconds as a signed i64 and its nanoseconds as a u32 below one billion;
it has the Raster kind's input cap and deadline.
MarkdownDiagrams (tag 3) indexes nonempty Mermaid fences in document order.
MarkdownPage (tag 10) indexes laid-out pages. Both add one zero-based index
byte below 32. Only the viewer can request MarkdownPage or Animation.
Media-kind tags 0 through 5 are Raster, Svg, Mermaid, Markdown, Video and Pdf: what a
DetectedRendered reply actually rendered. VideoStills (job tag 5) adds count u8,
edge u32, start f64, optional end f64, optional single-frame time f64 and a layout:
tag 0 for a poster, which requires count 1, or tag 1 for a sheet followed by its
column count u8, from 1 to the frame count, and
a labels boolean. Single-frame time requires count 1, start 0 and no end time. Interval
times must be finite, nonnegative and ordered. The still-count cap is 16. A worker job's
edge cap is 4096, room for a lane's poster or sheet; the video-frame contract holds a
model's own requests to 2560 before they become jobs.

Sound status tags 0 through 5 are Ready (the video's own sound plays with it,
unless muted), NoTrack (the video has none), DecoderSilent (the decoder plays
no playable sound), Unsupported (its sound cannot be
played here), Unavailable (this machine's output could not play it) and Off
(none was asked for). An Opened that says Ready for a video without sound is
refused. A sound byte asks for sound and starts none: only Play makes a sound.

Only a video reply carries a video result. Its presence flag is 1, followed by
duration ms u64, width and height u32 as shown, rotation u16 (0, 90, 180
or 270 degrees clockwise), a codec byte (0 unknown, then H.264, HEVC, VP8, VP9, AV1, MPEG-4,
MPEG-2, ProRes, MJPEG, QuickTime Animation, Theora, GIF, APNG and WebP), an optional frame
rate in frames per thousand seconds (its flag, then u32, which must be 0 without the flag),
an audio boolean, a container byte (0 for an animated image, then the sniffed families in
`video::VideoContainer` order from 1), a count of 1 to 16 samples, each a requested and an
actual time in ms u64 within the duration, and a tolerance ms u32. Sides are at most 16384,
the duration about a year and the frame rate 1000 fps. The samples are in the order the
frames are laid out, and an actual time is the frame shown, which a decoder may take from up
to the tolerance away from the time asked: every sample is within the tolerance, and the
tolerance is within the duration. Both checks run in the borrowed pass, before any pixel is
copied.

Every rendered payload ends with an animation tag byte. Tag 0 carries nothing.
Tag 1 marks an animated raster poster returned by Auto or Raster. Only an
internal Animation job (tag 9, no parameters) returns tag 2. It adds a column
count u8, frame count u32, cumulative frame end times in microseconds (one
u64 per frame) and total plays u32 (0 repeats forever). Both codecs reject
external Animation requests. The client checks the reply against the job.

The sheet holds 2 to 120 equal tiles in row-major order, with 1 to as many
columns as frames. Width and height divide exactly by the column and row
counts. Unused cells are transparent. End times must increase from zero and
stay within the video duration limit. Sheet edges are at most 2048 pixels
and RGBA data at most 16 MiB. Playback and still sampling both use 100 ms
for GIF delays under 20 ms and zero delays in APNG or WebP.

Kinds 8 through 14 serve playback after Hello and Ready. Linux PCM traffic is
private to the decoder, parent relay and PCM broker. PlayOpen names the video file as a job
names its source (inline bytes are refused: a decoder reads a file); frames fit within its max width and height,
a room of at most 1920 on a side, and are at most 1920 on a side and 1920 * 1080 pixels; it starts within any video's length and
asks for 1 to 30,000 frames per thousand seconds. Opened carries the video result's fixed
fields (duration through container, with no samples), the size frames will have and their
rate, within the same bounds, and the time playback starts, within the duration.
VideoFrame's size is checked against those bounds first, then its blob must be exactly
width * height * 4 bytes, so a frame claiming more is refused before any pixel is held;
its presentation time is at most about a year. Unknown command and state bytes do not
decode.

Source tag 0 carries a bounded byte blob. Mermaid, SVG and Markdown bytes require UTF-8.
Tag 1 carries a native path followed by authorization tag 0 and dev/ino u64 values, or
private-channel authorization tag 1 with no payload. ExternalRequest refuses tag 1.
Theme stores background, foreground, all 16 palette colors and accent as four-byte RGBA
colors, then its dark flag. Canvas tags 0/1/2 mean theme/white/checker. Target stores width
u32, height u32, scale f64, optional crop of x/y/width/height u32. Crop lies within the target
box. Each font stores a native path and u32 face index. At most eight entries
are accepted. These paths are explicit job inputs, not font names or paths
derived from SVG content. SVG font loading and its byte limits are below.

Path identity stores dev, ino and size u64, signed seconds i64, then nanoseconds u32 below
one billion. Rendered rows use straight RGBA, without premultiplication. There is no stride
field. The byte count must equal checked width * height * 4. Digests refer to source content,
so the codec cannot verify them from returned pixels alone.

A Rendered layout stores the source's own width and height as f64 (a raster's pixels, an
SVG's user units), then two rectangles of x/y/width/height u32 in target-box pixels: the
fitted image, centered in the box, and the region the returned pixels cover (the fitted
image, or the crop asked for). The extents must be finite and positive, both rectangles
nonempty and within u32, and the pixels no wider or taller than the region they cover: an
SVG held to its pixel ceiling covers its region more sparsely. The optional exact source is
a textual kind's input exactly as it was read, from the snapshot the digest covers (an SVG
file, a Mermaid diagram's source or a Markdown document, never the generated SVG), at most
2 MiB; a raster
returns none. A DetectedRendered reply is held to its kind on encode, on decode and when
the parent takes it: an SVG, Mermaid or Markdown reply must carry its source, within that
kind's input cap (2 MiB, 64 KiB, 1 MiB), and a raster or video reply must carry none. Its
pixels must also fit the SVG ceiling below, checked before they are read; a plain reply is
held to the ceiling of the kind the parent asked for.
Display lines may drop carriage returns and clip long lines; the exact source does
neither.

Encoding validates first, measures with checked lengths, then requests one exact frame
capacity. Decoding validates the header and the entire borrowed payload before requesting
owned storage. That pass checks trailing bytes too. The second pass measures each requested
byte copy and list capacity. The per-direction budgets include list element storage, rather
than treating serialized length as the only allocation bound. Allocation statistics do not
measure allocator rounding, caller-owned input or simultaneous stream buffering. Stream
readers buffer at most one capped frame and then invoke the same decoder; the
worker process counts both that buffer and the owned result toward its
footprint accounting.

## Digest

SHA-256 comes from the `sha2` crate the workspace already uses; a value computed
independently pins the framing. The input is exactly:

```text
"kettle-media-content-v1\0"
u64 LE content length
content bytes
u8 identity-present
if present: dev, ino, size, mtime seconds, mtime nanoseconds
```

The four first identity fields are eight bytes each, nanoseconds four bytes. This prevents
identical bytes read from different file versions from sharing a path cache key. The caller
supplies metadata from the held source descriptor and proves unchanged identity
and content while reading. SHA-256 here does not establish file authorization or worker identity.

## Fixed failures and bounds

Failure bytes 0 through 28 are pinned in `FailureCode` and round-trip tests.
`code`, `reason` and `model_message` give the model fixed errors without paths,
source bytes or parser diagnostics. `WorkerUnavailable` (26) means a missing or
unverifiable worker. `SandboxUnavailable` (27) gives `backend_unavailable` with
reason `sandbox`. An unconfined worker decodes no video and draws no PDF,
HEIF or AVIF still. `PdfPasswordRequired` (28) gives `pdf_password_required`.
Codec and backend identities and platform package hints stay out of failure
strings. The protocol refuses free-form failure payloads.

The wire protocol caps string/list metadata at 64 bytes each for version
and source hash hex, 32 uncovered script names of 64 UTF-8 bytes, and at most 16 warnings from four
fixed variants. Native path length is a byte limit on both supported encodings. Empty build
names and hashes are refused; hex letter case is preserved, and exact build equality is
intentional. Changing tags, layouts or acceptance rules requires a protocol version decision
and updated golden fixtures.

Version 2 added the Auto job tag and the DetectedRendered frame to version 1. Version 3
appends the layout and the exact source to every Rendered payload, so a zoomed preview can
ask for the crop it shows and the GUI can copy a diagram's source as it was.
Version 4 added stills layouts, video metadata and sample times.
Version 5 added CachedThumbnail jobs bound to a video's URI and modification time.
Version 6 added playback sessions, commands, video frames and playback state.
Version 7 added playback sound requests, sound status and mute controls.
Version 8 added private PCM broker frames for Linux playback sound.
Version 9 added the PdfPage job, the Pdf media kind and page metadata for PDF replies.
Version 10 adds Animation and MarkdownPage jobs, the animation tag and Markdown page metadata. Every PDF reply
identifies a page. Markdown replies identify either a document page or a diagram
in a gallery of fences, never both. Each index is below its count, with at most
32 pages or diagrams for Markdown. The index must match the request, or be
zero for Auto. Other media kinds carry neither.
No version negotiates, so a peer with a different version is `RestartRequired` either way.

## Build identity and worker availability

Every Kettle binary takes its identity from one build helper,
`crates/kettle/build_support/source_id.rs`: a hash of files under `crates/`
and `vendor/` (through links) and the workspace `Cargo.toml` and `Cargo.lock`,
by relative path and contents, read without git. Generated `vendor/target/`,
`vendor/*/target/` and `vendor/*/Cargo.lock` are excluded; the vendor
workspace's `vendor/Cargo.lock` is included. A checkout and an exported source
tree of the same files agree; any source edit changes it; a rebuild, or the same source
built elsewhere, keeps it. The helper is under `crates/`, so it hashes itself.
`kettle`'s build script emits it as `KETTLE_SOURCE_HASH` (16 hex digits) and,
unchanged for the video-preview worker, as `KETTLE_SOURCE_ID`
(`<version> (<hash>)`). `BuildId::from_embedded(version, source_hash)` builds
the handshake identity from `CARGO_PKG_VERSION` and `KETTLE_SOURCE_HASH`, never
from the git commit. It is a compatibility token, not an attestation: a
worker's authenticity comes from the checks below and the signed release.

`client::WorkerClient` answers whether media previews are available.
`availability()` returns the last answer at once (`Checking` before the first
check finishes) and, when no check is running, starts one in the background, so
a replaced or removed worker shows on the next ask. A check inspects the worker
file, verifies its signature unless this exact file already passed, and
inspects it again, refusing a file that changed meanwhile. The file identity is
device, inode, size, modification time and status time, so an in-place rewrite
that keeps the modification time is still noticed. Failures are not cached.

The platform comes from the caller through `client::WorkerPlatform`. The
`kettle` binary's `media_platform` records the worker's path at startup:
`kettle-media-worker` beside the running executable, with links in the
executable's path resolved, so a renamed or deleted executable does not move it
and a Homebrew link finds its install. On macOS that is
`kettle.app/Contents/MacOS/kettle-media-worker`. `PATH`, the working directory,
`argv[0]`, the environment and the configuration are never consulted, and no
other directory is searched. Windows and other platforms report
`unsupported_platform`.

The worker must be a regular executable file, not a link, without set-id bits,
owned by the user or root, and neither it nor its directory may be writable by
group or others. On macOS neither may carry an ACL entry that allows anyone
more than reading (deny entries are fine); on Linux an entry that grants write
shows in the group mode bits, which are already refused. On macOS
`/usr/bin/codesign --verify --strict` must pass every architecture against this
requirement, and every architecture's signature must carry the hardened
runtime flag (`codesign --display` is asked about each one the universal
header lists):

```
anchor apple generic and identifier "org.kettle.terminal.media-worker"
and certificate 1[field.1.2.840.113635.100.6.2.6] exists
and certificate leaf[field.1.2.840.113635.100.6.1.13] exists
and certificate leaf[subject.OU] = "<kettle_update::APPLE_TEAM_IDENTIFIER>"
```

That is Apple's chain to a Developer ID Application certificate issued to
Kettle's team, under the worker's own identifier; the app's identifier is
`org.kettle.terminal`, so the app's requirement is not reused. Each `codesign`
run has a 30 second deadline; one that outlasts it is killed and reported as
`check_failed`, so a stuck tool cannot hold the answer at `checking`. A killed
run that has not exited a second later, as uninterruptible I/O can cause, is
left to a reaper, and no `codesign` run starts until it exits, so at most one
is ever left behind. Unsigned,
ad-hoc and other teams' workers fail it; there is no flag, variable or
fallback that accepts them. A local or Nix build on macOS therefore reports
`unverified_worker` until a development signing policy is chosen. On Linux the
package install checked the worker's bytes against the signed release; there
is no signature to check at run time.

These checks keep a stray, half-installed or foreign file from running as the
worker. A program running as the same user can rewrite a user-owned install,
including Kettle itself, so it is outside what they can stop.

`kettle ctl get_state` reports the answer as `media`:
`{"availability": "checking"}`, `{"availability": "available"}` or `{"availability": "unavailable", "reason":
<code>}`. Codes are fixed, never a path or tool output:

| Code | Meaning |
| --- | --- |
| `unsupported_platform` | This platform has no media worker |
| `no_install_location` | The running executable's directory could not be established |
| `worker_missing` | No worker beside the executable |
| `unsafe_worker_file` | The worker or its directory failed the file checks, or could not be read |
| `unverified_worker` | The signature check failed, or the file changed while it ran |
| `check_failed` | The check could not run |
| `stuck_workers` | Two killed workers would not exit, so media is off until Kettle restarts |
| `not_configured` | The GUI was started without a media client |

Availability describes the installed worker's file/platform checks. It starts
no worker; each render separately requires the matching Ready, valid result
and clean process exit. The GUI uses the worker for media shelf items, file
previews and video receipt posters.

## Running a job

```mermaid
sequenceDiagram
    accTitle: One render job
    accDescr: The GUI starts a fresh worker, trades Hello for Ready, sends one Job, and keeps the single reply only when end of file and a clean exit follow it.
    participant G as GUI job thread
    participant W as Fresh kettle-media-worker
    G->>W: start with no arguments, in its own process group
    G->>W: Hello with version, source hash and protocol
    alt another build
        W-->>G: Failure RestartRequired, then exit 9
    else same build
        W-->>G: Ready, within 5 s of the start
        G->>W: Job, then close stdin
        Note over W: hold inputs, confine, render under a watchdog
        W-->>G: Rendered, DetectedRendered or Failure, within the job's deadline
        W-->>G: end of file, then exit 0
    end
```

`WorkerClient::render(job)` runs one job in a fresh worker, one job at a time,
on the caller's thread (never the UI's). It checks the worker again first, the
same check availability runs, inside the startup deadline, and refuses without
starting anything once two workers have been stuck. The GUI's media lane and
video receipt poster threads call `render_media_with_control` for cancellation
and an absolute deadline.

The platform starts the worker with `client::worker_command`: no arguments, an
empty environment (Kettle's own platform then adds only
`KETTLE_MEDIA_DECODER`, naming a trusted ffmpeg when it finds one), `/` as the working directory, stdin and stdout piped,
stderr discarded, and on Unix a process group of its own. Two threads move the
bytes, so no blocked read or write can hold a deadline: one writes Hello, then
the job once Ready has matched, then closes stdin; the other reads the first
frame under Ready's own cap (`wire::read_frame_within`, 149 bytes, checked
from the header before any payload is allocated), then the reply, then end of
file. The caller's thread watches the clock:

- **Ready within 5 s of the start, the check and the start included.** The
  worker is checked and started on a helper thread, so a check or a start that
  blocks (an executable on a stalled network filesystem) cannot hold the
  caller; a worker that starts
  too late is killed by the helper, and while such a start is still running
  no other begins. A worker that never answers is killed
  and, once reaped, retried once; total startup is at most 10 s. A Ready from
  another build is `RestartRequired`, never retried. Before a job, only a
  handshake refusal (`RestartRequired`, `UnknownMethod`) counts, and only with
  end of file after it and an exit rather than a crash.
- **The reply within the job's deadline** (`JobKind::render_deadline`), 2 s
  for a raster and 3 s for other kinds and for Auto, which may turn out to be
  SVG, counted from before the job is written. A missed deadline kills the
  worker: `RenderTimeout`, unless it ended by itself as the deadline passed,
  when its exit says why. Nothing is retried after Ready.
- **A reply counts only** when end of file follows it with nothing between,
  and the worker then exits 0 by itself. A reply followed by more bytes, a
  second frame, a crash or a non-zero exit is discarded.
- **An Auto job needs a typed reply.** Only DetectedRendered says what an Auto
  job turned out to be, so a plain Rendered reply to one is
  `WorkerUnavailable`. A job of an explicit kind accepts a plain reply, or a
  typed one of that same kind; a typed reply naming another kind is
  `WorkerUnavailable` too.
- **A refusal** keeps the worker's code only when a worker can mean it (input,
  file, render, skew and unavailability codes, a video's container, codec,
  decoder and sandbox among them); a code naming GUI or agent state becomes
  `WorkerUnavailable`.
- **An exit without a usable reply** says why: 4 (the worker's watchdog) is
  `RenderTimeout`, 9 is `RestartRequired`, a signal (a CPU, file-size or memory
  limit, a crash, or a playback worker ending its session after its lease
  lapsed) is `RenderResource`, and anything else, including a
  protocol violation, is `WorkerUnavailable`. While it waits, the caller's
  thread also looks at the worker every 25 ms, so an exit is seen even when
  something the worker started still holds its stdout and no frame comes.

`render_media_with_control(job, control)` returns the actual kind beside the
pixels, and `render_with_control` the pixels alone. Their `RenderControl`
carries a cancellation flag and an optional absolute deadline, shared with
whoever owns the job, and optionally a reply limit (`limit_reply`): a caller
that knows how large a right answer can be has a reply frame longer than that
refused from its header, before its payload is held, as `RenderResource`. The deadline covers everything: waiting for the job
before it, checking and starting the worker, both startup attempts, and the
reply; it only ever shortens the budgets above. A cancelled or expired job
never starts a worker or a cold-start retry, not even one whose file check
was still running when the job was interrupted, and a running one is killed
and reaped as a missed deadline is, holding the one-at-a-time slot until
then. That includes a worker that has replied but not yet exited: the wait
for its clean exit ends at the interruption, not after the cleanup budget.
Cancellation is `RenderError::Cancelled`, which no rendering failure is; an
expired deadline is `RenderTimeout`.

Stopping a worker gives it 250 ms to exit by itself, then kills its process
group and gives it 250 ms more. A worker reaped after the kill with any status
but `SIGKILL` ended by itself first, and that exit is its answer, so one that
exits 9 just as the startup deadline passes is `RestartRequired`, not a cold
start to retry. The platform kills the group before it reaps
the worker, even one that exited by itself (it checks with `waitid(WNOWAIT)`
first), so nothing the worker started outlives it and a process group id that
could already be someone else's is never signalled. No worker starts while
exited children reap themselves (an inherited ignored `SIGCHLD`, or
`SA_NOCLDWAIT`), since one could vanish and its group id be reused before
Kettle sees it exit; a worker something else reaped anyway reads as lost and
is never signalled again, by a kill or otherwise. A worker that will not exit after the kill, as one
stuck in uninterruptible I/O on a network filesystem can, is kept and
counted, and reaped at a later check once it does exit; after two, media is
off for the life of the process (`stuck_workers`). The pipe threads end when
the worker's pipes close; nothing joins them, so none can hang the caller.

`kettle` restores SIGPIPE's default action for its command line, so a write
to a worker that has died must not raise it. The writer thread first asks the
platform to guard its writes: on Linux, where the signal goes to the writing
thread, it is blocked there; on macOS, where it goes to the whole process,
the platform marks the worker's stdin pipe `F_SETNOSIGPIPE` when it starts
the worker. Either way the write fails with `EPIPE` instead.

**Memory.** While it waits, the caller's thread also measures the worker and
everything in its process group on a fixed 25 ms schedule (a slow probe skips
ticks rather than shifting them): that is everything a group kill reaches,
including a grandchild whose parent has exited. On macOS the group comes from
`proc_listpgrppids` and each member's physical footprint from
`proc_pid_rusage`, as Activity Monitor reports it; on Linux from each thread's
`children` list plus a scan of `/proc` for the group at most once a second
(every 100 ms on a kernel without those lists, where the scan is the only way
to find a new child), and each member's resident pages from `statm`, read as
bytes since a command name need not be UTF-8. A member counts, toward the sum
and toward the 64-process cap, only if it is still in the group once
measured, so a pid reused in between is not counted and a remembered one that
has exited is forgotten.
The sum may count shared pages twice, which errs toward stopping the job. Above
768 MiB the worker's group is killed: `RenderResource`, never retried, before
Ready, after it, or while a worker that has replied is exiting (a reply does
not excuse memory held on the way out). A live worker that cannot be measured, or a tree of more than
64 processes, fails the job closed (`WorkerUnavailable`) rather than count as
nothing; one that exited as it was measured does not. Sampling is protection,
not proof: an allocation can cross the limit briefly between samples.

The GUI charges retained source bytes and gallery pages to the process preview
account, admits jobs through its bounded queue, and cancels queued or active jobs
when their client disconnects or their pane goes away.

### Playing a video

`WorkerClient::play` opens a playback session (`kettle_media::session`) in a
fresh worker of its own and returns at once: three threads of the session's,
never the caller's, and never the render slot, start the worker within the
same startup deadline, send Hello, then PlayOpen once Ready matches, and wait
6 s for Opened. For the rest of the session the worker's process group is
measured every 25 ms and killed above 768 MiB, as a render's is. On Linux the
PCM broker and decoder share this limit; the broker occupies no extra session slot. At most two
sessions are open at once (a third is `WorkerUnavailable`); one being closed
no longer counts. The reader takes each frame straight into a buffer of the
size the session opened at, keeps only the newest one the caller has not
taken (with two spare buffers for those to come), and wakes the caller once
until it looks. The latest Play or Pause, and apart from it the latest Mute
or Unmute, replace any command of their kind not yet sent, so only the
latest of each wish goes out and a Mute never takes a Pause's place. The
session keeps its sound as Opened says it, and as an AudioState says it
went; an AudioState that gives sound to a session without it, or says Ready
at all, breaks the stream. The writer sends a heartbeat each second while the
caller has kept the session within 3 s: a caller whose event loop stalls lets
the worker's 5 s lease lapse, and the worker ends the session. Dropping the
session sends Close and lets the worker exit within the cleanup budget, or
kills its group; until it exits it decodes at most the frame it had begun,
and another session or job may start beside it, as beside a cancelled
render's worker on its way out. A refusal keeps the worker's code as a
render's does, through the same functions: before Ready only a handshake
refusal's, from a worker that then exits rather than crashes, and after it
only from a worker that then exits 0; only with nothing after it; otherwise
the worker's exit says why. A worker whose
output closes before the session ends fails it, even with exit 0, as one
that exits without a reply fails a render; a frame of another size, or a
footprint over the limit, is what it is for a render.

## The worker executable

`crates/kettle-media-worker` builds `kettle-media-worker`, a separate
executable with no command-line interface, logging or UI. Its build script
embeds the same `KETTLE_SOURCE_HASH` as `kettle`'s, from the same helper, so
both binaries of one source answer with one `BuildId`. On Linux and macOS:

1. **Early setup, the first statement of `main`.** Before any argument,
   environment variable or input is read, and before any thread, hook or
   library starts, it closes every descriptor above stderr and sets the core
   size limit to 0. Linux uses `close_range(3, ~0, 0)`; where the kernel or a
   seccomp policy refuses that, it closes each descriptor `/proc/self/fd`
   lists (not each number below the descriptor limit, which a parent can
   lower below a descriptor it already holds). macOS has no `close_range`; it
   closes each descriptor the kernel lists for the process
   (`proc_pidinfo(PROC_PIDLISTFDS)`), refusing a list that fills its buffer. Linux also clears the dumpable flag
   (`PR_SET_DUMPABLE`). Only `EBADF` is tolerated; any other failure exits 8.
2. **A panic hook** that writes `media worker panic` to stderr and nothing
   else: no message, payload, location, backtrace or crash file. The GUI will
   discard the worker's stderr anyway.
3. **Resource limits**, each lowered to its value or to an inherited soft or
   hard limit that is already lower, never raised: CPU 5 s (soft; the hard
   limit is 12 hours until the first frame after Ready says what this worker
   is for), regular-file size 0, descriptors 32, and on Linux address space
   1 GiB (macOS does not enforce one). A job pins CPU to 5 s, soft and hard,
   as it arrives, before a byte of its input is read; a playback session pins
   it to 30 s and a second for each second of video left once it is open.
   Failure exits 8.
4. **A watchdog thread** that exits 4 when the current phase's deadline
   passes, whatever the main thread is blocked on: 5 s from start until Ready
   is written, 5 s from Ready until the job arrives, and the job kind's
   deadline from the job until its reply is written: 2 s for a raster and 3 s
   for any other kind. An Auto job starts with 3 s and, once classified,
   narrows to its kind's deadline, still counted from its arrival, so learning
   the kind never restarts the clock; a HEIF or AVIF still never narrows it,
   its kind being in the reply alone. A parent that stalls or dies cannot keep
   the worker alive. A watchdog that cannot start exits 8.
5. **One job, or one session.** Hello must carry this build's identity. A
   different build, or a frame header of another protocol version, is answered
   `RestartRequired` and exits 9. Ready follows, then one Job and one reply,
   then exit 0; or one FileFactsRequest and one FileFactsReply under the
   500 ms metadata deadline, then exit 0; or one PlayOpen and the playback
   session below. The reply to an Auto job is DetectedRendered; to any other,
   Rendered. A frame out of order, cut short or that does not decode is
   answered `BadParams` (or `TooLarge`) and exits 2; a parent that closes stdin
   between frames ends the worker quietly with 0. stdout carries frames only, through one writer.

The reply is the job rendered by `kettle-media-render` (below), or its fixed
failure. Exit codes 4, 8 and 9 mean what they mean for the video-preview worker. On
other platforms the binary exits 8 at once, and nothing starts it there. The
worker is shipped on Linux and macOS as the required `kettle-media-worker`
executable beside `kettle` (in `Contents/MacOS` in the macOS bundle), and
started for production media jobs. It is built separately with the
`media-worker` profile (`opt-level = 3`, `panic = "unwind"`).
The feature `test-faults` lets a test job make it panic, for the panic test,
or pause either side of its classification, for the deadline tests; no shipped
build enables it.

## A playback session

A video the user plays runs in a worker of its own, started as any other, whose
first frame after Ready is PlayOpen. The worker holds the file it names, checked
as rendering checks a source, and confines itself to that file and its decoder's
programs before reading a byte of it, exactly as a video job does: where the
sandbox cannot be applied the session is refused `SandboxUnavailable`, and no
decoder runs unconfined. It sniffs the container from the file's first bytes,
then opens it with its decoders (ffmpeg on Linux; on macOS also AVFoundation,
first) within 5 s: Opened, then the first frame at the start asked for (one
past the video's last frame shows that frame, at the video track's own end
where the file's sound runs on), then PlayState `Paused`. Each decoder keeps
to the rate asked: ffmpeg's `fps` filter drops frames before they are
scaled and passes on the frame left at the end, and AVFoundation, which gives every frame, keeps at most one in each
slot of the rate's frame length counted from the first, a frame counting from
an eighth of a frame early as container times are rounded
(`video::FrameSlots`), so a video faster than the rate plays at it and one no
faster keeps every frame. A player decodes the sound too when it can and the
session asked for it (`audio::AudioSource`): AVFoundation reads the first
audio track through a reader of its own over the same asset, from the same
start, as interleaved stereo 32-bit floats at 48 kHz, each block placed on
the video's timeline and none before the last one ended, a buffer of more
than a quarter of a second or with a sample that is not a number refused;
FFmpeg produces timestamped RGBA and stereo f32le/48 kHz PCM through three
anonymous pipes: bounded framecrc metadata, pixels and fixed 20 ms PCM blocks.
Concurrent readers keep any one pipe from blocking the others. Both streams
retain the same origin across seeks; codec padding is trimmed to the declared
presentation end, and a leading-audio gap starts with a black video frame.
Track-end fields or a bounded packet lookup distinguish a valid audio tail
from a stalled video decoder. A seek starts fresh workers and a new PCM generation.

On Linux the parent relays PCM on background threads to a second copy of the
same verified worker. This permanent PCM-only role accepts no encoded media or
paths. Four cumulative credits bound outstanding blocks; sequence, generation,
range and finite samples are checked at each hop. Only caller-kept commands
renew either worker's lease; PCM and clock feedback are not heartbeats. Commands
sent during decoder opening are retained for the later broker, then forwarded
once, without replay on clock feedback. The
broker loads `libpulse.so.0` (PulseAudio 15 or newer), connects only to the local
UID's Pulse socket, disables shared-memory pools, then confines itself before
reading PCM. It never changes user audio configuration. Pause corks its stream;
mute affects only that stream. Close retires the queue and closes both workers.
Missing output or broker failure leaves video playing with an Unavailable notice.

The worker plays sound on macOS, confined with the sound
grant when sound was asked for and with Apple's decoder alone, so no
external decoder ever runs with that grant (a video Apple's decoder turns
down is refused, and Kettle opens it again asking for none; it asks for none
from the first for a container other than MP4 or QuickTime): a thread of
its own feeds an output queue
20 ms at a time from the decoded sound, filling the sound's gaps and all
that follows its end with silence so the queue's clock runs as long as the
session. It queues a complete piece before the first start; an early Play
waits for decoded PCM without uncorking an empty output. It plays, pauses,
mutes and unmutes as the command reader hears each command,
whatever the session's thread is doing, so a Pause or Mute is heard at once
even while a frame's write is held; Close or the parent leaving ends it,
its output disposed before the worker exits. The watchdog and the lease,
which end a worker whose session thread is stuck, end the process at once,
and its output with it. Paused, the sound has no clock:
frames played again wait for a fresh one. While it plays, each frame goes out
40 ms before its sound is heard (what the parent takes to show it): what
the queue has played less, on macOS, its output device's presentation latency (the
device's latency, safety offset, I/O buffer and output stream latency, at
most 3 s, asked again each second as the default device may change). Linux
uses Pulse's hardware presentation time directly, without subtracting latency
again. Pulse is asked for 60 ms of total device and stream buffering. Hardware
timestamps older than 250 ms are withheld, including time spent in the
parent's feedback slot; a
frame the sound has passed by more than a frame is dropped, only for a
newer frame already waiting behind it, so never the video's last, which the
lane holds; while the queue's clock is lost the frames wait for it; the end waits for
the last of the sound as for the last frame, and past the video's last
frame no stall is counted. A queue that refuses a piece or to play, gives no
clock for a second while playing (from its start or once it lost it), or a
feeding thread that stops, leaves
the session silent: AudioState says Unavailable and the frames go out on the
session's own clock from there. Where no output can be made, Opened
says Unavailable, NoTrack for a video without sound, and Off when none was
asked for. DecoderSilent remains a wire status for a decoder with no playable sound. A session that cannot open answers with the
failure and exits 0; one whose first frame is not written within 5 s (a
write the parent held past that included) answers `RenderTimeout`, and its
watchdog ends it a second later if that answer is held up too.

The parent then sends commands, one byte each and nothing larger: Play and
Pause, answered with the state they leave the session in, Heartbeat, Close,
and Mute and Unmute, which neither play nor pause. A thread of their own
reads them from the moment the worker is confined, the decoder's opening
included, and keeps the latest Play or Pause, the latest Mute or Unmute, and
when the last command came rather than queueing them behind frames, so none
waits on a write, a full queue or the opening. Play and Pause also move the
decoder's gate as the reader hears them, and Close or the parent leaving ends
it, whatever the session's thread is doing: the gate follows the latest
command, and after a Pause only a frame already begun finishes.
While it plays, every frame goes out in order at its time on the worker's
clock, set when the first frame after Play is written (a Play the reader
took before the first frame's write ended, the first of any sent again,
counts as before that frame),
never early; a frame
whose write ends more than a frame past its time (a slow decoder, or a parent
that stopped reading for a while) sets the clock again where it ended, so the
frames after keep their spacing and the session runs behind rather than
bursting to catch up: a silent video has nothing to keep up with. Each frame is numbered from 0, carries its time in the video, and is
written straight from the buffer it was decoded into. The decoder takes frames into
three buffers at most, the first at once (none once the session was closed
while it opened) and each after it only while the session plays, asked once a buffer is free: a Pause stops it before its next
frame (one already begun finishes), so a paused session decodes nothing and
holds three frames. After the
last frame comes PlayState `Ended` and exit 0. A seek is a new session.

A session ends when:

- the parent sends Close or closes stdin (exit 0, at once; should the
  session's thread be held, in a write the parent no longer reads or in the
  decoder's opening, the command reader moves the watchdog past it and ends
  the process with 0 half a second later);
- the parent sends anything but a command, or a frame that does not decode
  (`BadParams` or `TooLarge`, exit 2);
- no command comes for 5 s (the parent sends a heartbeat each second),
  counted from when the reader took the last one, however long it then
  waited behind a write, and held by a thread of its own so it runs out on
  time whatever the session's thread is held on: the worker kills its own
  process group, its decoder with it, needing nothing from the parent; a
  worker that does not lead its group just exits. Once the parent has sent
  Close or closed stdin the lease is over, and the session ends with 0 as
  above;
- the session's thread does not come round for 5 s once its first frame is
  out (before it, the open's 5 s and a second), a frame or state the parent
  does not read included: the watchdog exits 4;
- a playing session gets no frame for 5 s and two frame lengths
  (`RenderTimeout`), the decoder fails (its failure: ffmpeg exiting other
  than 0 after a frame is `RenderParse`, and killed by a signal, its
  processor-time limit, `RenderResource`), or the file is no longer what was
  opened, checked on each pass of the session's loop, at least four times a
  second, opening, paused or playing, and before Ended, and once the decoder
  has opened it or failed to (`Changed`, whatever the decoder said). A stall
  or a decoder's failure on a file that changed meanwhile is `Changed` too.

The worker's CPU time is pinned to 30 s and a second for each second of video
left once it is open; an ffmpeg decoder gets its own limit, set before it runs:
30 s and four seconds for each second left.

## Rendering a job

`crates/kettle-media-render` is what the worker renders with, in safe code
(`forbid(unsafe_code)`). It reads its source and writes nothing: no file is
created, written, renamed or removed, and it starts no process and opens no
socket; a source guard test holds it to that, and the worker's file-size limit
of 0 backs it up. Every size is checked before the work it would cost, so the
worker's limits and the client's deadlines and memory limit are a second
bound, not the only one. An empty target box, one over 4096 pixels on an
edge, a scale that is not a positive finite number, or a crop that is empty or
leaves the box, is `BadParams`. Raster, SVG, Mermaid, MarkdownDiagrams, MarkdownPage,
Auto, PdfPage and Animation jobs are rendered, and so are VideoStills jobs on animated images and,
through the worker's external decoder, on video, and CachedThumbnail jobs.
VideoProbe is `UnsupportedMedia`: a playback session's opening (Opened and a
first frame, or the failure saying why) is what says whether Kettle can play
a video, and a probe would only open it twice. On Windows, where
no worker runs, every job is `UnsupportedPlatform`.

**Stills jobs.** The source is held, not read: a file is opened as any other
is and only its first 64 KiB are read, which say what it is by content,
never by name. A GIF, PNG or WebP is an animation. It is read whole, under
the raster cap, through the held descriptor, and checked unchanged after;
it is decoded by the image crate's animation decoders twice, first for its
frame delays and then for the frames the stills show, each resized to its
tile as it is kept. A single
frame lasts 0 ms, and a PNG that does not animate is `UnsupportedMedia`.
More than 10,000 frames, or more than two billion decoded pixels over both
passes, is `RenderResource`, and the job has 2.5 s. A frame is scaled to
its tile with premultiplied alpha, so a transparent pixel's hidden color
never shows. Other bytes are
`UnsupportedMedia`.

A sniffed video container is decoded from the held file; inline video
bytes are `UnsupportedMedia`, since a decoder reads a file and the worker
writes none. On macOS, MP4 and QuickTime go first to AVFoundation, in the
worker: the asset is opened through `/dev/fd/N` on a fresh descriptor with
the sniffed MIME type, references outside the file forbidden and the VP9
decoder registered; its properties load asynchronously within the deadline,
and one batch request to an image generator, with the track's display
transform applied, returns each frame with its actual time, each within
a quarter of the gap to its neighbours, so no two instants take the keyframe
between them (a single instant exactly); a frame longer than the gap still
starts where it starts, outside its instant's share. At the deadline
the batch is cancelled. Each frame is drawn at exactly the tile size in sRGB
and un-premultiplied. A container it does not read is
`UnsupportedContainer`, and a codec it cannot decode `CodecUnavailable`;
either, or a stream it fails on, goes to the external decoder when there is
one.

The external decoder is the user's own ffmpeg, with ffprobe beside it,
which Kettle finds in the fixed places (Homebrew, `/usr/local/bin`,
`/usr/bin`, NixOS's system profile, then the Nix profile under `HOME`) and
names when it starts the worker, in the worker's environment as
`KETTLE_MEDIA_DECODER`; no job or request names one, and the worker trusts it
again. With no decoder to try, the job is `BackendUnavailable`. ffprobe
describes the streams (the first video stream that is not cover art; the
size as shown, its pixel aspect and display rotation applied; the codec,
frame rate and whether there is audio) and lists the packets from the
keyframe before each instant to a second, or 32 frames when that is longer,
past it, so frames a stream stores out of order are seen; with no duration it
lists the whole stream's, which then gives its length. Time bases wider than
32 bits are no time base. Each still is the frame showing at its instant,
the last frame starting at or before it (the first of any starting in the
same microsecond), decoded by that frame's own timestamp, so its actual time
is that frame's start. When the remaining instants would miss the deadline at
the pace so far, each takes its frame's keyframe instead, with the
keyframe's time. A stream whose packets carry no timestamps is sought by
time: each frame's actual time is its instant, and the tolerance is one
frame's length, or the duration when that is shorter. A frame that is not
exactly the tile size in RGBA, a byte short or over, is `RenderParse`, or
`CodecUnavailable` when ffmpeg's codec list says it cannot decode the codec;
a codec list that fails says nothing. A decoder past the deadline, or a codec
list still coming at it, is `RenderTimeout`; a file changed while it was
decoded is `Changed`. A video's digest covers its first 64 KiB and the held
file's identity, since hashing the whole file would cost more than the job
has.

Each still is the frame showing at the middle of its equal share of the
window (`start_s` to `end_s`, the duration by default), or at `at_s`, clamped
to the duration. Its actual time is that frame's start, and the tolerance
is the farthest any frame's start is from its instant. A tile keeps the picture's shape and is as large as
the edge allows after 4-pixel gaps around and between tiles, never larger
than the picture; a poster has no gaps. Transparent pixels are flattened
onto a dark gray, so the reply is opaque. A sheet asked for labels marks
each tile's lower left with the time shown (`mm:ss`, `h:mm:ss` from an hour,
tenths under a minute). The reply is Video, with the video result described
above.

**Cached thumbnails.** A CachedThumbnail job's source is a PNG from the
freedesktop.org thumbnail cache, which the Linux paste receipt falls back to
when no decoder can make a poster. It renders exactly as a raster, but only
once it is shown to be the thumbnail of the video the job names: its
`Thumb::URI` text, hashed, must equal the job's digest, and its
`Thumb::MTime` must be the job's time, in whole seconds or with a fraction
(tumbler writes one) that agrees with the nanoseconds to its own precision,
truncated or rounded. Text after the image data is not read. A thumbnail of
another file, of the video before it last changed, or one that names neither
is `Changed`; anything but a PNG is `UnsupportedMedia`; one over 4096 pixels
on a side or 16 Mi pixels, judged from its header before its text is read, is
`RenderResource`. All of that is checked before a pixel is decoded. A
rounding that would carry past the largest second matches nothing. Being a
raster, a cached thumbnail renders even where the worker's sandbox cannot be
applied, as any raster does.

**Auto jobs.** The source is held, and its first 64 KiB are read through
the held descriptor. Without an image signature, `%PDF-` at byte zero
selects the PDF renderer. A later signature in the first KiB selects it
only if the file exceeds the Auto snapshot limit or no other kind claims
the snapshot. This lets text and SVG mention PDF headers. A
video container there, and no image signature, is a video: its poster is the frame in the middle of the video, fitted into the
job's box as a raster is and never larger than the picture, taken by the
worker's decoders from the held file exactly as a stills job's are, and the
reply is Video with the video result; it is reported as video once a
decoder takes it, and without one it is `BackendUnavailable`. However large
the video, it is never read whole. Anything else is read once, through the
same descriptor, under the larger of the raster and SVG caps, and that one
snapshot is both classified and rendered, so a file replaced in between
cannot be classified as one thing and rendered as another. Content with the
signature of a raster format Kettle draws (PNG, JPEG, GIF, WebP, BMP, TIFF) is a
raster, whatever the file is called; an animated GIF, PNG or WebP shown this
way is its first frame. A BMP's signature is the two letters `BM`, so it also
needs one of the header sizes the decoder reads, and text that starts
`BMI results` or `P1 tasks` (a PNM's signature) is still text. A format
Kettle does not draw is no raster either, and is never reported as one on
its way to `UnsupportedMedia`. Otherwise UTF-8 markup whose first element, past an optional
byte-order mark and the prolog (the XML declaration, processing
instructions, comments and a document type declaration), is `svg` is SVG.
That root is found by one scan, before the SVG cap applies or the parser
runs. Other markup can introduce a Markdown document, such as a README
with a logo. The worker parses UTF-8 within the 1 MiB Markdown limit and
looks for structure such as headings with prose, fenced code, tables or
task lists. A nonempty Mermaid fence identifies Markdown even after a DOT
example. A plain opening title or horizontal rule keeps a structured document
in Markdown. The worker tries Mermaid first when labels or state dividers
look like Markdown, even when a semicolon separates diagram statements.
If parsing fails, it can still show the document from the same snapshot.
It reports Markdown before drawing its first page. Other markup
is `UnsupportedMedia`. A Graphviz DOT graph (an optional `strict`, then `graph` or `digraph`, an
optional name and `{`, after DOT's comments) is `UnsupportedMedia`: Mermaid's
flowchart detector would take any text that starts `graph`. A bare `graph`
whose name starts the next line is read as Mermaid's header with no
direction instead, since `graph` then `A{Is it?}` on the next line is a
Mermaid flowchart; DOT files conventionally name their graph on the
keyword's line. Any
other UTF-8 text that is not markup goes
to the Mermaid renderer, which recognizes a diagram with its own
preprocessing as it parses it and answers `UnsupportedMedia` for text that is
not one, so the Mermaid kind is reported once the diagram has rendered.
Bytes that are not UTF-8 are `UnsupportedMedia`. The actual kind's own cap applies before
anything decodes the snapshot, so SVG content over 2 MiB is refused as an
explicit SVG job's would be: `FileTooLarge` from a file and `TooLarge`
inline. SVG behind a document type declaration is classified as SVG and then
refused by the parser (`RenderParse`), as an explicit SVG job is.

**PDF pages.** A PDF is read whole under its 64 MiB cap
(`FileTooLarge` beyond it). hayro, pinned exactly, draws the page asked for (an Auto job's first) on white, fitted to the
target box within the vector ceiling exactly as an SVG is, a crop included; the
reply says which page it is of how many. hayro parses the document in the
worker's own process and is younger than the rest of what it runs, so a PDF
renders only in a confined worker: unconfined it is `SandboxUnavailable`, as a
video is. Its render cannot be cancelled, so the job's deadline, CPU limit and
memory watch bound it; a corpus of public test documents renders page 1 well
inside them, and the one that would not is killed at the deadline. A PDF
with an empty user password opens normally. If the reader reports that a
password is required, the worker returns `PdfPasswordRequired`. Kettle never
requests a password. Other decryption errors give `UnsupportedMedia`, a
broken document gives `RenderParse` and a page past the last gives
`IndexOutOfRange`. Page and diagram indices share the same error message.
A font the document does not embed is drawn with the
standard fonts compiled in, never one read from the system; a font hayro cannot
use is reported as `MissingGlyphs`.

**Markdown documents.** The worker parses headings, paragraphs, emphasis,
code, links, lists, tasks, quotes, rules, tables and Mermaid fences. It
ignores raw HTML, uses image alt text and fetches no linked content.
It lays out at most 32 pages and draws just the requested page through
the SVG renderer. The reply carries `page`, the complete document as
`exact_source`, display lines and the digest of the same snapshot.

Auto opens a file containing only headings and Mermaid diagrams as a gallery.
The same fallback applies if layout exceeds 32 pages, 1,200 blocks,
65,536 text, code or image events, or a table exceeds 12 columns or
200 data rows. A gallery returns the individual diagram sources and
the displayed fence's index instead of `page`. If no diagrams remain
available after a layout limit, the preview is refused. Markdown accepts
up to 1 MiB and 32 nonempty Mermaid fences of up to 64 KiB each. Blank
fences do not count. Exceeding a limit gives `FileTooLarge` from a file
or `TooLarge` inline. A page or diagram past the end is `IndexOutOfRange`.

**The source.** Inline bytes over the job kind's inline cap (32 MiB for a
raster, a PDF page or an Auto job, 2 MiB for an SVG) are `TooLarge`. A path is opened once, read-only, non-blocking and
without becoming a controlling terminal, and everything after that is decided
from the open descriptor, never the path:

| The file at the path | Answer |
|---|---|
| missing, or any open failure but permission | `FileNotFound` |
| not readable | `FilePermission` |
| a directory, FIFO, socket or device (a FIFO with no writer does not block) | `FileNotRegular` |
| an external request's attested device and inode differ from the open file | `Changed` |
| larger than the cap when opened, or more than the cap read | `FileTooLarge` |
| a different identity or size after the read than when opened | `Changed` |
| a symbolic link at the leaf, or group-writable | followed, accepted |

The descriptor reads at most the cap plus one byte, so an oversized file is
never read whole. Renaming another file over the path after the open changes
nothing: the open file is read. The source is not a snapshot: a same-size
rewrite that restores its modification time between the two checks is not
seen. The digest is taken over the bytes read and that file's identity
(device, inode, size and modification time), as [Digest](#digest) frames it.

**Raster decoding.** The format comes from the content's signature, never the
name or extension. PNG, JPEG, WebP, BMP, TIFF and GIF are decoded; any other
format is `UnsupportedMedia`. Four containers are read before their
decoder sees them. A BMP header, a WebP extended header's canvas, any GIF
frame, or a TIFF's first image, that declares an image past the caps below is
`RenderResource` (their
decoders would refuse some of these with a parse error instead; a GIF frame
can be larger than the screen it belongs to, and the decoder allocates the
first one at its own size). In a WebP, every lossy
bitstream must declare the size it fills: a still image's must match the
canvas, and an animation frame's must match that frame, with the chunk after
a frame's alpha plane being that bitstream. A mismatch is `RenderParse`,
before the decoder can allocate for the larger size or write past a smaller
buffer. Then, before a pixel is decoded, the decoder reports the image's
dimensions and its native decoded size, and both are checked: an edge over
8192 pixels, RGBA over 64 MiB, or a native size over 64 MiB (a 16-bit image
needs more) is `RenderResource`. The codec's own limits are set to the same
values, but they are best effort. A TIFF yields its first image only: a first
directory of more than 512 entries is `RenderResource` before it is read, and
floating-point samples, whose values have no range to map to colors
faithfully, are `UnsupportedMedia`. A GIF or an animated WebP yields its first
frame only. Content that does not decode is `RenderParse`.

**HEIF and AVIF stills.** An Auto job whose first 4 KiB hold an ISO-BMFF
file-type box (after any `free`, `skip` or `wide` padding) with a HEIF brand
(`heic`, `heix`, `heim`, `heis`, `mif1`, `msf1`) or an AVIF one (`avif`,
`avis`) is a still (`video::still_image`), reported as `raster` in its reply
and never before it is drawn, so the worker's watchdog keeps an Auto job's
3 s rather than a raster's 2 s while the decoder has its own 2.5 s; a movie's
brands never make one, and a still's never make a video.
Kettle's own code reads nothing of it but those brands. Only a confined
worker draws one (`SandboxUnavailable` otherwise), with the platform's own
decoder (`VideoDecoder::still_image`), from the bytes read under the raster
cap. On macOS that is ImageIO, which checks the primary image's size before
decoding and draws it as a thumbnail no longer than the box's longer side,
its EXIF orientation applied, in sRGB, within the base sandbox; a still it
cannot read (AVIF before macOS 13) goes to the worker's trusted ffmpeg, as a
video AVFoundation cannot read does. Elsewhere it is that ffmpeg alone, from
7.1 (`CodecUnavailable` before, and for bytes with no file, which it never
reads). FFprobe identifies the primary stream or tile grid by its default
disposition and checks its dimensions. FFmpeg applies the display matrix its demuxer
reports for that item, including reflections, before scaling. Multi-tile grids
need FFmpeg 8.1 or later to assemble the tiles. FFprobe 9 or later reports the
grid's display matrix. With an older probe, Kettle reads the oriented
dimensions from the same grid graph's zero-frame header. FFmpeg before
8.1 and unversioned builds return `CodecUnavailable` for grids.
FFmpeg bypasses grid assembly for a single tile. Kettle maps the member
stream directly only when ffprobe can report grid transforms and confirms
one member covering the entire picture, zero offsets, and no grid or member
display matrix. Other single-tile grids return `CodecUnavailable`. A
still declaring an edge past 16384 pixels or more
than 64 megapixels is `FileTooLarge` before anything decodes it
(`video::still_size_drawn`), and it is drawn no larger than the box nor
enlarged (`video::still_fit`). What comes back is
checked (a size within the bound, RGBA of exactly that size) and fitted as a
raster is, its layout keeping the still's own size. A decoder that reads no
stills is `CodecUnavailable`, and a worker with none at all
`BackendUnavailable`; the GUI shows a still it could not draw as a file
card.

**Fitting.** The image is scaled down to fit inside the target box, keeping
its aspect ratio, each edge rounded and kept between 1 pixel and the box. It
is never enlarged: an image smaller than the box keeps its own size, since
enlarging adds no detail, only pixels to hold, and the GUI scales what it
paints. It is resampled (triangle filter) with premultiplied alpha, so a
transparent pixel's hidden color does not bleed into its neighbours, and
returned as straight RGBA in which every fully transparent pixel is all zero.
Resampling filters each input row once and keeps it only while an output row
needs it, so beside the decoded image and the result it holds a few rows,
never a full-size working copy. A crop is in target box coordinates, with the
fitted image centered in the box: it returns just that region, transparent
wherever the image does not reach. The canvas color
is the GUI's to draw behind the result, and the scale is for vector content: a
raster target is already in device pixels.

**SVG: sanitizing.** The source must be UTF-8 (`RenderParse` otherwise). It
is parsed once with at most 500,000 nodes (`RenderResource` past that) and no
DTD: a document type declaration, and with it any entity, is `RenderParse`.
The root must be an SVG-namespace `svg` element. The document is then written
back, so usvg only ever sees the rewritten text:

| In the source | Written back |
|---|---|
| elements outside the SVG namespace (editor metadata) | dropped, with their content |
| `script`, `foreignObject`, `tref` | dropped, with their content (a `switch` falls back to its next child) |
| `<style>` elements and `style` attributes | resolved here and written as presentation attributes (below); none of the document's CSS reaches usvg |
| `href` or `xlink:href` naming a local fragment (`#id`) | kept: the plain one when both do, as usvg prefers it |
| any other `href` (`file:`, `http:`, `data:`, a path) | removed |
| other namespaced attributes (`xlink:title`, `xml:base`, ...) | dropped (`xml:space` kept): usvg reads attributes by local name |
| a property `url(#id)` | kept |
| a property naming anything else | the attribute, or the declaration, removed |
| a backslash, or an unclosed `url(`, in a property | `RenderParse` |
| a selector other than a type or `*` with `.class` and `#id` parts (a combinator, pseudo-class or attribute selector), an at-rule, any `!` in a declaration, or a property name other than lower-case letters and hyphens | `RenderParse` |
| a selector over 1,024 bytes or with more than 64 class/id parts | `RenderResource` |
| selector comparisons, class-list bytes scanned per class part, and declarations applied, cumulatively over 10,000,000 | `RenderResource`, charged before matching; a lower bound times elements is checked before applying CSS |
| more than 256 attributes on one element | `RenderResource`, counted in one pass before any parser runs: the parser compares each attribute with all before it |
| a presentation property value over 1,024 bytes | `RenderParse`: usvg parses an inherited value again for every element it reaches |
| a font size other than a number with an absolute unit (`em`, `ex`, `%`, or a keyword such as `larger` or `xx-large`) | `RenderParse`: usvg scales each by the parent's size, and a chain multiplies past any bound |
| a percentage past 1000% | `RenderParse`: viewports nest, each scaling the next |
| a dash list of more than 64 entries | `RenderParse`: usvg keeps a copy for every element it applies to |
| a `font-family`, `font-variation-settings` or `font-feature-settings` over 256 bytes | `RenderParse`: usvg copies them into every positioned piece of text |
| `inherit` for a clip, mask, filter or marker | `RenderParse`: it takes a reference from the parent |
| a filter other than `none` or one `url(#id)` (a list, or a function such as `blur()`) | `RenderParse`: resvg runs a list on one layer with results of different sizes |
| an `feConvolveMatrix` order over 64 | `RenderParse` (usvg multiplies the two in 32 bits) |
| a duplicate `id` | `RenderParse`: usvg resolves a duplicate by its first or last element depending on the reference |
| a number in a property or declaration past 10,000,000 | `RenderParse` |
| a non-zero number below 1e-6 | written as `0` |
| event attributes, comments, processing instructions | dropped |

Style sheets inside a dropped subtree are dropped with it and never affect
kept elements. CSS is applied here, the way usvg applies it: an element's presentation
attributes, then the matching rules in ascending specificity (a later rule
winning a tie), then its `style` attribute, each declaration replacing the
value before it, and only presentation properties applying; the `marker`
shorthand sets all three marker properties and the `font` shorthand its parts
(one usvg could not read is left out, as usvg leaves it). `mix-blend-mode`,
`isolation` and `font-kerning`, which usvg reads from CSS but ignores as
attributes, are written in a `style` attribute composed here from the
keywords usvg reads, and any other value is left out. Comments are removed
first. The winners are written as attributes, so usvg's CSS engine never
sees the document's CSS (only the composed keyword `style` above): which elements a rule reaches, how often it matches again in `use`
copies, and how it splits a property name are no longer questions.

The number bounds keep the products usvg forms directly and then unwraps (a
marker's size times a stroke width, a radius times a scale) finite and
non-zero; the rounding noise editors write (about 6e-17) becomes the zero it
stands for. They cannot rule out every derived value rounding away (a tiny
width added to a far coordinate); the guard below answers those. A
unit that begins with `e` (`2em`) is read as a unit, not an exponent. Hex colors,
fragment names and identifiers (`id`, `class`, filter result names) are not
read as numbers.

The writer escapes `&`, `<`, `>` and quotes itself, and tabs and line breaks
in attributes, so values reach usvg exactly as they were parsed. A rewritten
document over 8 MiB is `RenderResource`. usvg then parses it with no
resources directory and with image resolvers that return nothing for data
and string references alike, so even a reference the rewrite missed reads no
file and no network.

**SVG: structure.** Before usvg, the document's cost once its references are
expanded is counted: one unit per element, plus every number its attributes
hold (path data, point lists and filter tables alike; identifiers such as
`id` and `class` aside), a unit per 64 bytes of attribute text and filter
input-name copies (including the previous result name for an omitted or
unknown `in` or `in2`), and the
characters of its text times the text elements it sits in (usvg copies what
each of them sets into every positioned piece), plus, for a text element, its
spans times its characters (usvg shapes the whole chunk once per span), and
for a text path, its characters times its path's vertices, a point list or a
shape's included (each character is laid against every segment), plus a target's whole cost each
time it is referenced (`use`, paint servers, clips, masks, filters, `feImage`,
text paths and linked templates), plus, on a shape that can carry markers,
its vertices times the most expensive marker (a path's vertices are its
numbers: an `H` or `V` takes one). This runs on the rewritten text, where
CSS is already attributes. Paint is counted without following which
declaration wins: the paint an element is drawn with is one declared on it
or an ancestor.
Every element's paint context reaches all of those (its own references, then
its parent's context, and every paint server the document uses where it
declares `context-fill` or `context-stroke`); a shape is charged for its
context once, text (a link inside text included) twelve times per character
(usvg copies a piece's paint for the span, its laid-out chunk and its
flattened outline, each with up to three decorations), and a `use` once per
piece in its copy. A `use` copy inherits marker properties from the `use`; other
targets inherit from where they are defined. Each of these is
`RenderResource`:

- more than 125,000 elements;
- an expanded cost over 1,000,000 units;
- an expanded nesting deeper than 256 (usvg and resvg recurse that deep);
- more than 8 viewports (`svg`, `symbol`) nested, references followed: a
  percentage takes its size from the viewport around it;
- a filter of more than 64 primitives: usvg looks up each primitive's input
  among those before it;
- a text element of more than 20,000 characters, or a gradient of more than
  256 stops: usvg's layout and its stop compaction are quadratic in them;
- a marker that could hold markers: one whose content, or what it references,
  sets a marker property, or one that inherits one. usvg allows such nesting,
  and it multiplies per vertex at every level.

A reference cycle is `RenderParse`, through paint contexts as well: usvg
recurses through a pattern whose content may draw with that pattern without
end, so a pattern defined under an element whose paint names it is refused
whatever its own content declares.

**SVG: layers.** The image is fitted inside the target box keeping its aspect
ratio, then, without a crop, within 1024 pixels a side and 1,048,576 pixels
(`MAX_SVG_RENDERED_EDGE`, `MAX_SVG_RENDERED_PIXELS`); the result may be
smaller than the box. A crop selects target-box pixels around the centered
image at the full fitted size, and must itself fit those limits, or it is
`BadParams`. Before the canvas is allocated, the following resvg 0.50.0
surfaces are counted, each time they are used, against 4,194,304 pixels
(`MAX_SVG_LAYER_PIXELS`):

- an isolated group's layer at its transformed bounds, with 2 pixels of
  padding per side only without filters, clamped to the current rendering
  context. The initial context spans -2 to +3 canvas widths and heights.
  Filtered groups first remove rotation/skew and transform both the bounds
  and clipping context into the intermediate layer's coordinates;
- each filter primitive's result at the layer's size (an input that is the
  source graphic copies the whole layer, and every result lives until the
  filter ends), plus a layer-sized charge and drawing step per merge input
  for its possible copy or color conversion and compositing, and what an
  `feImage` renders;
- both input surfaces of blend, composite and displacement primitives,
  for possible source copies or shared-result color conversion beside the
  primitive's output;
- a clip's canvas and mask at the layer's size, for every clip in a chain
  and every clipped group inside one;
- a mask's canvas and masks at the layer's size, and its content, for every
  mask in a chain;
- a pattern tile at its own transformed size, for every fill and stroke that
  uses it, and its content.

Past that is `RenderResource`, and so is drawing more than 1,000,000 nodes,
which bounds the drawing whatever the structural count allowed. A transform
that is not finite is `RenderParse`, and so are a filter or primitive
rectangle reaching past 16,777,216 pixels on its layer (tiny-skia's integer
conversion of it unwraps), a list of filters on one element, and an image
node, which nothing may load. Pixels are not time, and filter scratch
buffers and path tessellation are not counted: the worker's deadline and the
client's memory limit still stand behind this, as they do behind any CPU-time
cost in usvg or resvg below these bounds.

The admission above is built from usvg's and resvg's source as pinned, and
it refuses what it cannot follow rather than guess. It is not a proof that
neither library can panic on some input it allows, so usvg's parsing,
resvg's rendering and the raster decoders run inside a guard that answers a
panic as `RenderParse`. That takes unwinding: the worker is built with the
`media-worker` profile (release, unwinding) for that reason. A build that
aborts on panic instead leaves the worker as the crash boundary: the panic
ends only the worker, the job fails, and Kettle is untouched. The fuzzing
that follows this work aims at what remains.

**SVG: fonts.** The worker discovers no host fonts. Every generic family maps
to the bundled JetBrains Mono face. A job may additionally name at most eight
regular font files, 32 MiB each and 128 MiB in total
(`MAX_FALLBACK_FONT_BYTES`, `MAX_FALLBACK_FONT_TOTAL_BYTES`). Each file uses
the source loader's held, read-only, non-blocking descriptor and before/after
identity checks; a leaf symlink is followed, while a FIFO, directory or device
is `FileNotRegular`. File failures use the same fixed codes as source files.
The font list has no dev/ino attestation field. Raster jobs ignore it.

After sanitizing and structural admission, the worker builds a per-job font
database from those byte snapshots and the shared bundled face. Only the
requested face is parsed and inserted, preserving its TTC/OTC index; it never
enumerates every face in an untrusted collection. An invalid face index or
font is `RenderParse`. The selected face must have outline data and usable
metrics. Embedded SVG, color and bitmap glyph tables (`SVG `, `COLR`, `CPAL`,
`CBDT`, `CBLC`, `sbix`, `EBDT`, `EBLC`, `EBSC`, `bdat`, `bloc`) are refused
as `RenderParse`, even if their data is malformed: usvg's embedded-glyph paths
would otherwise bypass the document's restricted resolvers.

Selected-face metadata is bounded before name decoding or shaping: 128 sorted,
unique table records, a 64 KiB name table, 512 name records, 4,096 UTF-8 bytes
per selected name, 64 variation axes and 64 cmap encoding records. Exceeding
a bound is `RenderResource`; duplicate or unsorted table tags, empty selected
names or control characters in them are `RenderParse`. Family selection uses
the English or first available typographic family, falling back to the legacy
family; PostScript name falls back to that family if absent. Classification
retains weight, style, stretch and fixed-pitch metadata. Font names in the SVG
only query this database; neither resolver loads additional bytes. Fallback
prefers a face covering the requested character, then matching style, stretch
and weight, with supplied order breaking ties. Other remaining faces are
also tried because usvg reshapes the whole run but asks about only its first
missing character. No face survives into another job's database.

`FontFallback` means a supplied face was used for a non-missing shaped glyph,
including a face selected directly by family name. `MissingGlyphs` means a
painted, visible text span contains a missing non-control, non-whitespace
character. `uncovered_scripts` contains its sorted, unique Unicode script
names, including Common, Inherited or Unknown when applicable. Coverage walks
text in the document and retained patterns, masks, clips and filter-image
roots, charging visited nodes, glyphs and missing-glyph characters against
1,000,000 units. More than 32 scripts or excess traversal is
`RenderResource`, not a truncated success. These report the actual shaped
result; they do not promise complete fallback across differently shaped
clusters, a limitation of the pinned usvg shaper. Font outlines, shaping
scratch and tessellation are not part of the layer-pixel model. The 3 s
deadline and 768 MiB process-group limit still bound those costs.

**SVG: result.** resvg's premultiplied pixels come back as straight RGBA,
rounded, with every fully transparent pixel all zero. The result carries the
source as display lines: at most 2,000 lines of at most
4,096 bytes, cut at a character boundary, with `SourceDisplayClipped` when
anything was left out. As for a raster, the canvas is the GUI's to draw
behind the result, and the target's scale is unused (the box is already in
device pixels). The worker prepares only the bundled database before Ready.
Explicit font reads, per-job setup and shaping are inside the job deadline.
The digest still identifies source content and identity, not the pixels,
theme or fallback font bytes; a future render cache must also key those inputs.

## Separate worker process boundary

Production uses a separate O3 `kettle-media-worker` executable. The parent resolves it only
from its installation and verifies it as above, and validates build equality after startup.
No search through PATH or cwd, and no re-exec of the terminal for the new worker.

`kettle-media-worker` and the GUI client own the spawn/deadline/footprint/reap lifecycle,
safe decoding (`kettle-media-render`), and contained video/still decoding (`kettle-media-native`):
setup sequencing, one startup-only retry, no retry after Ready, fd sweep and non-dumpable setup,
minimal environment, neutral cwd, null stderr, process groups, rlimits, self-sandbox, bounded pipe
progress, aggregate child/decoder footprint monitoring, and bounded reaping/abandonment. They enforce
decoded-raster caps before codec allocation, device and preview-account caps before upload, SVG
amplification caps, source identity revalidation, and a no-write policy, alongside atomic two-binary
packaging and update checks.
