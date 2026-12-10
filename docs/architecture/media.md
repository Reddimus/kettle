# Media worker and inline media

Part of the [Architecture overview](../ARCHITECTURE.md). The media crates and
worker process, inline media cards and the video viewer.
[MEDIA-PROTOCOL.md](../MEDIA-PROTOCOL.md) is the home for the wire format,
job kinds, limits, the worker's setup and playback sessions; this page covers
how the pieces fit and why.

Build `kettle-media-worker` in a separate Cargo invocation with
`--profile media-worker`, so the GUI's clipboard codec features do not unify
into the worker's codec graph.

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

## Crates and the process boundary

Media is decoded out of process because the inputs are untrusted and the
decoders are large. Each crate has one job:

- **`kettle-media`** defines the protocol: bounded jobs and results, the
  theme, caps, source authorization, the build handshake and the binary
  frames. An external request can carry only an attested path; a GUI user pull
  needs an explicit action witness. The crate opens no files and starts no
  process. Its client gets the filesystem and process work from a
  `WorkerPlatform` its caller supplies, so the crate keeps its unsafe-code ban,
  and it answers whether previews are available from a background check that
  never blocks.
- **`media_platform`** in the `kettle` binary is that platform. It runs only
  the worker beside the running executable, recorded at startup, never one
  from `PATH` or the working directory, and on macOS checks its code signature
  against Kettle's own requirement. Kettle and every worker share one build
  identity (`crates/kettle/build_support/source_id.rs`); a mismatch means
  restart, not a retry.
- **`kettle-media-worker`** serves one job or playback session per process.
  Before reading any media or font it opens every file the job names
  (`kettle_media_render::source::hold_inputs`), then confines itself to them
  with `kettle_media_native::sandbox` (Landlock and seccomp on every thread on
  Linux, a parameterized Seatbelt profile on macOS), adding a trusted
  decoder's programs and library trees (`Decoders::sandbox_needs`). Rendering
  reads only through those held handles and refuses any path the job never
  named. A job counts as confined only if every thread, the watchdog included,
  confined itself; a video, PDF, HEIF or AVIF job in an unconfined worker is
  refused with `SandboxUnavailable`.
- **`kettle-media-render`** has no unsafe code. It takes the format from the
  content, checks the decoded size before decoding any pixel and fits the
  result into the job's box as straight RGBA. An SVG is parsed without a DTD,
  rewritten to refer to nothing outside itself and admitted on its expanded
  size and every layer resvg would allocate before rendering. Each job gets
  its own font database (the bundled faces plus held snapshots of explicitly
  named files) and no host font discovery. Mermaid goes through merman,
  pinned exactly, under a deadline that starts before fonts load; Kettle
  measures every label itself from the job's fonts, so layout and paint agree,
  and a diagram measured any other way is refused. PDF pages go through hayro,
  pinned exactly, only in a confined worker, because hayro parses in process
  and is younger than the rest.
- **`kettle-media-native`** supplies the video and still decoders
  (`Decoders`). On macOS AVFoundation comes first, behind the `avfoundation`
  feature that only the worker enables (the GUI links the crate for its ACL
  check and must not load the frameworks), and ImageIO draws HEIF and AVIF
  stills. ffmpeg and ffprobe are never bundled or linked: the launcher finds
  them in fixed places and names them in `KETTLE_MEDIA_DECODER`, which no
  request can set, and trusts them only when no one but the user or root
  could have placed them. Each run is a contained child with a fixed argument
  list, a fresh descriptor of the held file as its only input, and output
  read to an exact size before a deadline.

Merman's SVG is checked like any other SVG, in a generated mode: its style
sheets are lowered by `svg::generated_css`, a declaration or element that
fails the checks is left out instead of refusing the whole diagram, the first
element with each id keeps it, and relative font sizes resolve to absolute
pixels. The diagram canvas follows the pane's palette
(`RootBackgroundPostprocessor`); explicit diagram colours win.

`kettle video-frames` and the MCP `kettle_video_frames` tool start their own
worker through the same client and launcher, and encode the stills sheet as
one JPEG with a text index of frame times. The command publishes its output
by exchanging names with a private sibling (`renameat2` `RENAME_EXCHANGE` on
Linux, `renameatx_np` `RENAME_SWAP` on macOS), so it never destroys a file it
did not examine; where the exchange is refused it falls back to a non-atomic
move-aside, and a filesystem that supports neither is refused before anything
moves. Windows has no worker, so that path runs only in tests there.

## Lane preview and playback

The GUI never runs a codec. A video's shelf item keeps the file as its source,
the first 64 KiB plus the file identity as its digest, and the `VideoInfo` the
worker read; the GUI only draws the poster, its play glyph and length.

A silent preview starts only from the user's own gesture, never while a
control request or a Lua action is handled. It is one `VideoStills` job for a
four-by-two sheet of eight frames, sent through its own queue sender
(`Sender::LanePreview`) so it never displaces the lane's other renders. The
reply is checked against the job, charged to the preview account and held by
the lane, not the item. Frames are UV rectangles of that one sheet, so the
texture uploads once. The hover loop (`video-preview-hover`, held back by
`reduce-motion`) only replays frames a user-started preview left. On Linux the
reduced-motion preference comes from the Settings portal, read lazily off the
UI thread.

Playback (`media::playback`) runs in a worker of its own, opened paused on its
first frame, through `WorkerClient::play`. The client keeps only the newest
frame and wakes the window once until it looks; the lane hands each frame the
previous one's texture. At most two lanes hold a session, and a hidden lane
pauses. The window renews its sessions every second and the worker ends a
session after five seconds without word, so a stalled event loop loses its
sessions instead of leaking workers. A session's opening is also the playback
capability check, so the reserved `VideoProbe` job tag is refused.

FFmpeg playback limits decoding, filtering and raw-video output to a fixed
number of threads, even without audio: automatic frame threading can exhaust
the Linux worker's 1 GiB address-space limit after a few large frames. Sound
on Linux goes through a second, PCM-only copy of the worker that alone talks
to PulseAudio; [A playback session](../MEDIA-PROTOCOL.md#a-playback-session)
covers both workers, their credits and their shared footprint budget. Missing
sound leaves video playing with an Unavailable notice.

## Registered inline media cards

An inline card is a block of Kitty placeholder cells whose footprint the GUI
has registered. Registration happens only after an admitted display render
completes, so ordinary terminal output cannot create a card. A pane owns its
`InlineCards` registry, so moving a tab moves its terminal, registrations and
poster pixels together. Opening an ordinary window starts no media worker.

- `kettle-vt` owns the marker codec and the Kitty combining-mark table.
  `kettle-core` reads long placeholder clusters as spaces in text reads,
  search and copy; four-mark Kitty placeholders keep their meaning.
- `kettle-render` collects complete marks apart from the terminal cell copy,
  recognises a registered footprint and paints the card. Accepted cells hide
  raw placeholder ink, decoration and the cursor. An unregistered cluster gets
  a fallback glyph, and a registered one with incomplete context (a card
  partly scrolled out of a full-screen program) draws blank.
- A card shows once per pane. When its text is printed again (a replayed
  transcript, a reprint after resize), only the lowest complete copy in the
  captured band is accepted.
- Capture reads the viewport and, only for a pane with registrations, a fixed
  band of retained rows above and below it, enough for a 12-row card with its
  label and caption, so recognition never scans scrollback. Cells and marks
  are capped, viewport first, and registries are capped per pane.

`kettle show --inline` registers a card whose whole text Kettle builds
(`kettle_render::cli_card_text`) and the command prints itself, so no pickup
or hook is involved. Its text must reach the pane's screen and nothing that
captures output, so the server reads the sender's standard output from the
kernel (`/proc/<pid>/fd/1` on Linux, `proc_pidfdinfo` on macOS) and requires
the pane's own terminal, its foreground process group and no alternate screen,
both when the request arrives and after the render. The card belongs to the
pane's child, so it retires only with its pane, its item or that child.

Preview pixels use their own process-wide CPU and GPU accounts, separate from
terminal images. A refused preview allocation leaves terminal drawing working,
paints a typed unavailable status and retries on a later frame; it never shows
a stale poster. Pending cards use static skeleton bars, so they set no
animation deadlines. Selection and scrolling over a card stay terminal
operations. A press released over the same card opens its item in the viewer,
or the lane with `media-open-mode = lane`, unless a dialog, menu or viewer owns
the pointer.

### Linux agent card scopes

`kettle-ctl::agent_launch` owns bounded launch evidence and one-use pickup
permits that tie a card to the agent process a Kettle pane launched. The
checked launcher passes held ELF descriptors over the private display
connection before exec, and the GUI binds the launch PID and start time,
executable identity and original pane child; the npm route also checks Node
and its native child. A private-group write bit on the executable or npm
metadata is accepted only when the ACLs (read through the open descriptor)
grant no other user or group write access, and only when the passwd database
can be enumerated exhaustively: every `passwd:` NSS source must be `files`,
`systemd`, `altfiles` or `extrausers`, and anything else refuses the
exception. This is owner-enabled local provenance, not vendor authentication.

Rendering keeps a launch witness and rechecks it before registering a card.
Hook pickup consumes its permit before checking the current parent and pane
generation. Permits expire after five seconds, storage is capped, and no
permit reaches model content or geometry and state replies. macOS signature
admission is separate.

## Video viewer presentation

A video in the viewer uses the same shelf item, sandboxed playback session and
rendering pipeline as a pinned preview. The overlay owns only presentation
state: Theater mode uses 90% of the window without changing pane or PTY
sizes, and native full screen is undone on close only if the viewer entered
it. The interaction follows YouTube's split between
[window-adaptive sizing and Theater mode](https://support.google.com/youtube/answer/6052392?hl=en)
and its [player keyboard controls](https://support.google.com/youtube/answer/7631406?hl=en):
K, Space, T, F and Esc in the focused viewer. It opens paused, keeps controls
visible and leaves terminal input ownership alone.

Video frames use an aspect-preserving fit that can upscale; still images keep
the native-pixel cap. The controls follow the bottom of the fitted picture and
reserve their row before playback, so the picture does not jump when it
starts; a viewer too short for the row keeps its picture instead. Controls take
priority over the picture, so scrubbing never toggles playback, and the
picture's click goes through the normal play action with its file-access
guard. Paint and hit testing share the projected viewer rectangle, and
post-terminal effects (lane dimming, scrollbars, focus decoration) are clipped
around it.
