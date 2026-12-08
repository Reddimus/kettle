# Kettle architecture

Kettle splits PTY streams through a dedicated image-protocol extractor ahead of
the VT engine, draws a shared terminal grid with its CPU or `wgpu` renderer,
and routes prompts, working directories, images, titles, and clipboard updates
to the UI over typed channels.

## Overview

The `kettle` binary is the CLI and process entry point. Start with the
[crate ownership table](../CLAUDE.md) to find the code responsible for a
change. The [crate graph](#crates) shows the dependencies between those
owners.

The UI process runs a winit event loop and can host multiple windows.
Each window manages tabs and split panes, and each pane has its own terminal
state and PTY. PTY pump and parser threads run inside the UI process. A
separate `kettle-media-worker` executable handles a preview job or playback
session and sends results back to the UI.

`kettle ctl` talks to the opt-in control server over a Unix socket or Windows
named pipe. The server checks the peer and method permissions before
dispatching to the app. The legacy remote spool is also local.
`--remote-send` appends commands to the file selected by `--remote-file`, and
a watching UI process claims a bounded batch under a shared advisory lock.
Delivery is at most once.

On the output path, a pump reads PTY bytes and hands them to the parser over
a bounded channel. The `kettle-vt` extractor handles graphics and shell
metadata before passing the remaining bytes to the VT parser. The parser
updates the grid and scrollback in `kettle-core`. The UI schedules a redraw,
and `kettle-render` builds a frame from terminal state and UI chrome. The
default renderer is CPU on Linux and GPU on macOS. Both backends use the
same draw order, and CPU frames go through a Wayland or X11 presenter.
See [Renderer backends](#renderer-backends) and [CPU presentation](#cpu-presentation-linux).

Terminal bytes are untrusted, so the extractor and parser enforce bounds.
Local IPC has its own admission policy for read, mutation, and display.
The updater verifies signed release metadata and checks archive paths and
sizes before installation. Media previews use authorized inputs and bounded
decoding in the worker, with confinement required for video, PDF, HEIF, and
AVIF. See the [extractor](#why-the-extractor-sits-in-front-of-the-vt-engine),
[update verification](UPDATES.md#verification-and-recovery), and
[media worker](#crates).

```mermaid
flowchart LR
    shell["Shell or terminal app"] -->|"PTY bytes"| pump
    ctl["kettle ctl"] -->|"Local IPC"| control
    send["kettle --remote-send"] --> spool["Remote spool file"]
    spool -->|"Claim batch"| app
    subgraph ui["Kettle UI process"]
        pump["PTY pump"] --> extract["Graphics and metadata extractor"]
        extract -->|"Remaining bytes"| vt["VT parser"]
        vt --> state["Terminal state"]
        control["Control server"] --> app["Window event loop"]
        extract -->|"Graphics and metadata"| app
        state --> render["Renderer: Linux CPU / macOS GPU by default"]
        app --> render
    end
    app -->|"Preview job"| media["Media worker process"]
    media -->|"Preview result"| app
    render --> desktop["Window presentation"]
```

- **Terminal core:** [Per-pane data flow](#per-pane-data-flow) ·
  [Search architecture](#search-architecture) ·
  [Kitty graphics pipeline](#kitty-graphics-pipeline) ·
  [Threading model](#threading-model)
- **Desktop & UI:** [UI module map](#where-the-apps-code-lives) ·
  [In-process multi-window](#in-process-multi-window) ·
  [Renderer modules](#kettle-render-module-map) ·
  [Render pass order](#render-pass-order)
- **Automation & media:** [Control plane](#agent-control-plane) ·
  [Inline media cards](#registered-inline-media-cards)

## Crates

```mermaid
graph TD
    bin["kettle (bin)<br/>CLI · entry · exec/ctl/mcp subcommands"] --> ui
    bin --> ctl
    bin --> update
    bin --> media
    ui["kettle-ui<br/>winit multi-window app · per-window tab/split mux · input<br/>regex search · SSH launcher · command palette · session<br/>context menu · Preferences submenu · settings overlay (Ctrl+,)"] --> render
    ui --> core
    ui --> cfg
    ui --> remote
    ui --> ctl
    ui --> state
    ui --> update
    ui --> i18n
    ui --> media
    i18n["kettle-i18n<br/>typed UI text catalogue · English and Spanish<br/>generated at build time · no runtime parsing"]
    ctl["kettle-ctl<br/>agent control-plane: NDJSON protocol · CtlPolicy · local-IPC transport<br/>(Unix socket / Windows named pipe) · discovery + presence registries · blocking client"]
    render["kettle-render<br/>CPU and wgpu backends · text shaping<br/>image and overlay rendering · --screenshot · offscreen self-test"] --> core
    render --> cfg
    render --> i18n
    core["kettle-core<br/>portable-pty · alacritty_terminal+vte · pump + parser workers<br/>regex/smart-case search · links · image/virtual/anim/relative registries"] --> vt
    cfg --> i18n
    cfg --> ctl
    cfg["kettle-config<br/>key=value config · 500+ themes · Nerd Font · keybinds<br/>bell · ssh-host · ssh_config Host aliases · fuzzy matcher<br/>command palette · atomic persist_config_toggle · ssh-host writers"] --> state
    vt["kettle-vt<br/>Extractor: Sixel · iTerm2 · OSC 7/133<br/>kitty: store/place/delete/z · Unicode placeholders<br/>animation (frames/control/compositing) · relative placements"]
    remote["kettle-remote<br/>SSH / Docker / Podman / kubectl / lxc detection<br/>pane-rooted process-tree walk · format_remote_title"]
    update["kettle-update<br/>signed feed verification · bounded archive extraction<br/>transactional managed-install updates"] --> state
    state["kettle-state<br/>durable atomic replacement · private state files<br/>cross-platform advisory file locks"]
    media["kettle-media<br/>bounded jobs and results · theme · caps<br/>source authorization · build handshake · binary frames<br/>worker availability client"]
    worker["kettle-media-worker (bin)<br/>early fd sweep · non-dumpable · rlimits<br/>watchdog · one job or playback session per process"] --> media
    worker --> mrender
    worker --> mnative
    mnative["kettle-media-native<br/>trusted user ffmpeg/ffprobe · contained runs<br/>exact frames by timestamp · deadlines"] --> media
    mrender["kettle-media-render<br/>held-handle source loads · raster decode under caps<br/>SVG sanitize · admission · resvg · straight RGBA<br/>no unsafe code"] --> media
```

Build `kettle-media-worker` in a separate Cargo invocation with
`--profile media-worker` so GUI clipboard codec features do not unify into the
worker's codec graph.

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
[MEDIA-PROTOCOL.md](MEDIA-PROTOCOL.md); installation recovery is documented in
[UPDATES.md](UPDATES.md).

`kettle-i18n` holds Kettle-owned UI text. Its build script reads
`locales/schema.toml`, `en.toml` and `es.toml`, validates them, and generates
Rust: a `Text` enum for fixed messages and one typed method per message with
named arguments. A missing key, a placeholder mismatch, or a wrong argument
fails the build; nothing is parsed at run time. Each process picks one language
at startup from the `language` key (`auto` reads the OS locale once) and passes
an immutable `Translator` to the code that shows text, so there is no global
locale; a config reload keeps it, and Settings says a change needs a restart. Terminal content, user and shell names, config values and
protocol text never pass through it. Settings, the command palette, the theme,
layout and SSH pickers, the right-click menu with its Preferences submenu, the new-tab
dropdown, the About panel, the close, paste and key-rebind confirmations, the
title editors, the search bar, the completion card, the paste receipts, the
update toast, the screen-reader names, Kettle's desktop notifications, the
macOS Dock menu and the macOS menu bar are on it. The menu bar is Kettle's own
(`macos_menu`): a pure, portable model defines the translated Kettle, Shell,
Edit, View, Window and Help menus (the Window menu carries the tab commands: next,
previous, rename, move left, right and to a new window; Help, registered with
`setHelpMenu` so macOS adds its menu search field, holds Kettle Help and
Keyboard Shortcuts; View's full-screen item and Window's Minimize, Zoom and
Bring All to Front carry AppKit's own selectors, so the system adds no second
full-screen item, and its title follows the focused window's state), actions, separators,
enabled and checked state and live Cmd shortcut hints (the hint-mode entry also displays its Ctrl binding).
The Shell menu's Broadcast Input submenu and the right-click menu's Broadcast
Input category share one row table (`app::broadcast::broadcast_rows`): Off,
Panes in This Tab, Panes in This Window and Panes in This Group, with the
current scope checked. The rows run the existing toggles, so the checked row
turns broadcast off, and the chord's action is the row for the scope it turns
on, which puts its hint there. The Group row stays checked for any group
target; when the focused pane is not in that group it runs
`ToggleBroadcastOff`. The menu-bar snapshot holds a `Copy` `BroadcastKind`
instead of the group's name. AppKit installation replaces winit's startup menu on `resumed`
and reconciles it after focused-window dispatch and config reload, registering
Services and the Windows menu each time. AppKit's automatic window tabbing is
turned off before the event loop launches AppKit
(`disable_automatic_window_tabbing`), since Kettle's tabs live inside one
NSWindow and AppKit could otherwise merge Kettle windows into native tabs
and add its own tab items to that Windows menu. Menu text follows the configured
language on reload; other UI surfaces still require a restart. The root NSMenu
only performs native application equivalents (unless the keymap owns them).
Kettle equivalents are declined so the original event reaches winit's modal
handlers, `resolve_keybind_action`, program-key yield rules and terminal writer,
with its physical key, layout, repeat and release intact. Mouse menu choices
send existing actions to the focused window through the event-loop proxy.
Full screen, Minimize and Zoom go the same way, by mouse or key equivalent: a
Kettle target answers `toggleFullScreen:`, `performMiniaturize:` and
`performZoom:` and sends `ToggleFullscreen` or a winit minimize or zoom, since
AppKit's own versions skip winit and do nothing on a borderless window.
Minimize and Zoom are off in full screen. Other commands with no existing
Kettle Action are omitted.
The Linux desktop entry carries its
Spanish beside its English; the CLI never takes a translator. Crates below the UI keep returning data: the
reconnect row for a detected remote session is worded in `kettle-ui` from
`kettle-remote`'s typed context. The palette ranks a query against the label shown and,
outside English, against the English label too, so a command name from the
docs still finds its command. Rows rank by how well the query lies in the
label, then commands with a shortcut first, then shorter labels, then registry
order. A command's optional description (`palette::description`) is painted
after its label, whole or not at all (`kettle_render::menu_row_description_left`
measures the painted text), and is searched only by a query of four or more
characters that matches fewer than three labels strongly. Screen readers get
the label as the option's name and the shortcut in words
(`Trigger::spoken_label`) plus the description as its description. The empty
palette lists the registry's groups (`palette::grouped_commands`, Tabs first)
under heading rows (`ContextMenuRow::heading`); a query and the
keyboard-shortcut list stay flat. The palette's selection counts commands, not
rows: `kettle_render::menu_row_option` and `menu_option_row` convert between
the two for the painter's highlight, a press, accessibility (one flat ListBox
whose option ids skip headings, the group's name read after its first command)
and `ctl ui_geometry`, which leaves headings out and reports both a row's
`index` and its `option`. The open picker is laid out once, by
`open_picker_menu`: the frame paints it and presses, the query header
(`ContextMenu::picker_header_rect`), accessibility and ctl measure it. The
palette's card is 360 to 720 points wide, scaled by the window's scale
factor (`PickerList::card_scale`); the other pickers keep their pixel limits. The search bar sizes each control from its
longest label in the UI's language, never narrower than in English, and paint
and hit testing share that geometry. Control-protocol JSON (`ui_geometry`)
keeps English labels in every language, and so do logs: where a notification
repeats a log line, the log keeps English and only the notification is
translated. Notifications from Lua plugins and terminal programs are shown as
they arrive.

`kettle-state` is the leaf persistence boundary shared by configuration,
sessions, and the updater. It stages with `create_new` beside the destination,
applies the final permissions/security descriptor to that open inode, syncs it
before publication, and syncs the parent directory on Unix. It preserves
existing permissions when asked and rejects symlink destinations by default.
Private files use mode `0600` on Unix. Before allocating a new staged name it
reclaims only exact same-destination temp names whose canonical creator PID is
definitively dead and whose opened object proves current-user ownership,
single-link regular-file identity, and no reparse/symlink substitution. Scan
and removal counts are bounded; live-PID, malformed, multi-link, and nonregular
lookalikes are untouched. Windows passes `CreateFileW` an explicit owner-and-DACL security
descriptor: the effective user owns the file and one protected ACE grants only
that user full access before any content is written. Existing leaves are
opened as reparse points and rejected; parent handles and file identities pin
the non-reparse parent across each open or publication. A failed creation is
discarded through its still-open handle, so cleanup cannot delete a path that
was swapped after the create.

Private directory creation requests `0700` for each missing ancestor and leaf.
Only recognized Kettle namespaces repair existing modes; unrelated directories
keep their permissions and remain subject to the usual trust checks.

Crash-remnant scans run through one process-wide best-effort reaper, not on the
caller that requested an atomic write. Its synchronous queue holds at most 32
destinations. The scheduler distinguishes in-flight work from completed work,
tracks at most 256 destinations in total, and expires completed keys after a
five-minute cooldown. Old completions are evicted before rejecting a new key;
spawn, queue, disconnect, and worker-guard failures cancel or complete the
reservation so a transient failure cannot suppress that destination forever.

Private Windows replacement moves that already-secured staged file into place,
so a permissive legacy destination DACL is never applied to new private bytes.
Permission-preserving replacement captures the old DACL while holding that
object against deletion, applies it to the staged handle, syncs that final
state, and then publishes that same object by handle. Hardening an existing
object requires effective-user ownership even when its DACL already looks
exact, because a different owner retains implicit authority to rewrite that
DACL. Elevated creation explicitly selects the user SID as owner instead of
trusting the token's possibly group-valued default owner. Win32 alias spellings
and alternate-data-stream leaves are rejected, and every child path is derived
from the already-held parent rather than resolved again through a mutable DOS
drive mapping. State and lock files, recordings, remote-command payloads,
terminal logs, screenshots, pasted images, and runtime/GPU/crash diagnostics
share these primitives. Advisory locks let callers serialize compound
operations; configuration persistence holds one across the complete read,
validate, backup, and replacement transaction. The kettle-state lock guards
and recordings unlock explicitly instead of relying on close: a child forked
meanwhile, such as a new pane's shell between fork and exec, holds a copy of
every descriptor, and flock(2) keeps a lock those copies share until one of
them unlocks or the last one closes.
Windows lock creation requests DELETE access and shares deletion from the
first handle while retaining the private creation checks. Retirement reopens
that held object and uses POSIX deletion while the exclusive lock remains
held. Volumes without POSIX deletion keep the reusable lock file; a waiter
holding a retired object receives the retryable retired-lock error.

Screenshot persistence has two deliberately separate policies. UI/default
screenshots are private state and therefore require Kettle-owned, verified
ancestors. An explicit ctl/MCP `path` is a user-selected export: its parent must
already exist, but it may be an ordinary user directory. Both policies stream
into owner-only staging; the requested leaf remains absent
until a complete, durably flushed inode is atomically linked without
replacement. Filesystems without hard-link support use the platform's atomic
no-replace rename operation instead.
Creation and publication pin the selected parent, derive both children from the
held object, and verify file identity. Unix keeps the payload in a held
owner-only staging directory, publishes with `linkat` or the
`renameat2`/`renameatx_np` fallback, and unlinks the payload only inside that
private directory. Directly created visible Unix exports are retained on
failure because an identity check cannot make pathname deletion conditional.
Because Darwin ACLs can grant
read access independently of mode bits, macOS first creates an empty owner-only,
ACL-free staging directory in the selected parent and secures the sibling there;
the requested name is never visible with an inherited ACL or partial content.
Windows denies parent deletion through publication, creates the sibling under a
protected current-user DACL, and rejects NUL, alternate-stream, and trailing
dot/space aliases before Win32 normalization can erase them. Neither policy
overwrites or follows an existing leaf. A writable export parent can still
rename or remove the staging name or published pathname; the open file object
remains the one Kettle created. Unix cleanup uses the held private staging
directory and never unlinks a published export pathname. Empty staging
directories are identity-checked and removed through the verified trusted parent
when available, or through the selected parent descriptor already held for
staging. Removal uses `unlinkat(..., AT_REMOVEDIR)`, so even in a writable parent
it can remove only an empty directory. Cleanup failure is
reported, but the pathname is not
a durable capability. This policy is not a substitute for private-state storage
and is never used implicitly.

Configuration reads carry provenance across the CLI/UI boundary. Default and
named-profile paths open through `kettle-state` while their verified parent
handles remain live; Unix rejects writable or untrusted directory edges,
writable or multiply-linked leaves, and symlink substitution. Dotfile-manager
links remain supported through a shared component-by-component resolver.
Each symbolic link or Windows junction is owner/link-count checked and followed
only from a trusted parent that others cannot write. Relative targets are
expanded before processing `..`; absolute targets restart at the root. The
resolved prefix contains no links. Resolution holds checked link parents,
follows at most 40 links, and budgets 4096 components across the original path
and all targets before the final file receives full-chain verification. macOS also
inspects each held object's extended ACL for mutation grants to untrusted
identities; Windows applies the equivalent owner, reparse-point, hard-link, and
mutation-DACL checks, including generic access masks. The config watcher uses
the same read-only directory verifier after a best-effort repair, so a safe
read-only mount can still reload and an unsafe directory cannot turn an edit
into a `RunCommand` trigger. An explicit `--config FILE` is represented as a
separate provenance value and intentionally retains bounded regular-file
loading for project/shared configs. A failed live read leaves the last
known-good configuration installed rather than replacing it with defaults.
Each Unix filesystem guard retains only the immediate-parent capability used for
relative operations; ancestor identities are recorded and the complete chain
is reopened and revalidated around publication. This keeps steady descriptor
use O(1) per guard rather than O(path depth) without weakening path-swap checks.

A Unix private path refuses ancestor links except platform root links, such as
macOS `/tmp`, and the user's own directory link, such as a dotfile manager's
`~/.config/kettle`. That link must belong to the effective user, have one name,
sit in a trusted directory others cannot write, and lead without a further link
or a `..` after a name to a trusted directory whose every edge is checked
before use. The config, `session.json` and other private state beside them then
work through it.

### Where the App's code lives

`kettle-ui`'s `App` (`crates/kettle-ui/src/app.rs`) owns every window and
keeps the process-global state, `UserEvent`, the `ApplicationHandler` dispatch
skeleton and small shared helpers. Per-window state remains in `window_state.rs`.
Subsystem methods live in `impl App` blocks under `crates/kettle-ui/src/app/`,
using `use super::*;` to share the parent scope:

| Module | Holds |
| --- | --- |
| `startup` | event-loop startup, initial window/renderer setup, startup sizing and fonts |
| `windowing` | window lifecycle, native window helpers, tear-off, docking and tab transfer |
| `window_events` | the native window-event match, kept intact with its input dispatch order |
| `keyboard`, `ime` | key encoding, bindings, program key ownership; composition and IME cursor geometry |
| `pointer` | mouse reporting, wheel, selection, pane and split-divider dragging, cursor icons |
| `actions` | action dispatch, pane/tab operations, scaled zoom and broadcast groups |
| `broadcast` | the broadcast scope's one write path, its action transitions and the Broadcast Input menu rows |
| `layout` | content bands, pane/grid geometry, resize and PTY pixel sizes |
| `focus` | focus transitions, focus reports and completion cleanup |
| `output` | PTY output and lifecycle drains, wake gates, output generations and per-window user events |
| `redraw`, `scheduling`, `cursor` | overlay/frame construction; redraw deadlines and pacing; cursor blink and native blink layer |
| `gpu_recovery` | GPU loss, renderer recovery and initialization watchdogs |
| `notifications`, `recording` | bell, desktop and input-rejection notices; recording output, status and shutdown |
| `clipboard`, `paste` | OSC 52 policy and channels; text, file and screenshot pastes, queue and receipts |
| `title`, `remote`, `links` | title editing and sanitization; remote process context and reconnect; link validation and opening |
| `ctl`, `ctl_snapshot`, `screenshots` | control requests and replies; bounded snapshot/page helpers; screenshot policy, paths and completion |
| `automation` | Lua hooks, the remote command spool and output triggers |
| `media`, `preview`, `preview_model` | shelf jobs and cards; viewer/lane interaction; preview, playback and lane projection helpers |
| `search`, `completion` | search queries, editor, background scans and pointer routing; completion projection and hit tests |
| `menus`, `chrome` | context-menu state, geometry and navigation; tab/status chrome and update facts |
| `modals`, `pickers`, `hints`, `settings_text` | dialog ownership and input; picker projections; hint targets; translated settings notes |
| `accessibility` | accessibility identifiers, projections, tree and actions |
| `config_reload`, `sessions` | config watchers, reloads and themes; session save and restore |
| `exit` | the once-only exit teardown, from `exiting` or after `run_app` |
| `system_opener`, `update_toast` | bounded desktop launches; transient update notifications |

Session saves pass their opt-in gate before snapshotting. One worker performs
serialization, comparison and durable replacement with one replaceable pending
snapshot; it holds no queue lock during filesystem work. Shutdown drains the
latest snapshot after any write already in progress and waits for completion.

A quit through AppKit's `terminate:` (Cmd+Q, the Dock's or app menu's Quit,
logout, shutdown) never returns from `run_app`: winit calls
`ApplicationHandler::exiting` and AppKit then calls `exit()`, which runs no
destructor. So `exiting` hands a running recording its tail, saves the session
once more through `save_session` and its gates when a window other than the
quick terminal still has tabs, and runs the exit teardown. It first waits at
most 300 ms for the recorder to write its tail, then deletes pasted screenshots
and the image, document and video viewer copies, then waits at most 1.5 s for
the session write (`SessionWriter::finish_timed`) and flushes notifications for
at most 250 ms, so a stalled disk or a hung network home cannot hold a quit,
logout or shutdown for more than about 2 s. A session write given up on leaves
the previous file whole, because each write is an atomic replace. The same
teardown runs after `run_app` returns; a flag makes the first call the only
one.

The `*_tests.rs` files sit next to their subsystems. `tests.rs` keeps shared
fixtures and includes the tests split out of its original body, preserving their
`app::tests` names and shared scope. Existing standalone test modules keep their
names too. Guards that read the App's source use `app_source()`, which joins
app.rs and all production modules, or include the specific owning module.

### Clipboard backends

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

### Private clipboard images and video receipts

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
(`kettle-media-worker`, see [Crates](#crates)), never from the GUI or the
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

## Agent control plane

The agent-first control surface (see [AGENT.md](AGENT.md) for the full
reference) is owned by **kettle-ctl**, a UI-free crate that defines the
control-plane protocol (NDJSON request/response/event), the local-IPC transport
(a Unix domain socket or a Windows named pipe), the discovery registry, and a
blocking client. It is **off by default**: nothing binds a socket or writes a
registry entry unless the operator opts in (`agent-server = read-only|full`,
`agent-display = true`, or their `--agent-server`/`--agent-display` launch
flags).

kettle-ctl also owns who may do what: `AgentServer` (kettle-config re-exports
it for the `agent-server` key), the `CtlPolicy` built from it and
`agent-display`, and the three method capabilities (Read, Mutate, Display).
`CtlPolicy::check` is the one authorization rule. In kettle-ui, each
connection thread admits a request with it before any other work, so only an
`AdmittedRequest` (private constructors, read-only accessors) can reach the App
or `wait_for`; `wait_for`'s screen probes are fixed `read_screen` requests made
from an admitted wait. The server and every connection share one
`SharedCtlPolicy`: the server mode is fixed for the process and display is one
atomic bit that can only turn on, so a live enable reaches open connections
without any of them re-reading config.

kettle-ctl also answers who is calling. `process` reads a process's pid,
parent, start instant and exit state from the OS (bounded `/proc/<pid>/stat`
on Linux, `proc_bsdinfo` on macOS, the process handle and a run-time
`NtQueryInformationProcess` on Windows). `identity` captures a connection's
peer from the kernel at accept, checks the client's first-request claim
against it, and walks at most 64 parent links on the connection thread. In
kettle-ui each pane records its child's identity right after spawning it,
before anything on the UI thread can reap that child, and the App matches a
checked chain against those identities across all windows. Only the
connection thread builds the evidence an `AdmittedRequest` carries.

`show` (kettle-ctl's `show` module) is parsed on that connection thread too,
after admission, into an owned `ShowRequest`; with it the request carries its
admission instant and the sender the kernel names, with the executable that
process runs (`process::executable`, rechecked against the pid's start), and
the program that asked: the sender, or for Kettle's own command line its
checked parent, with the code signature `kettle_ctl::signing` validates on
macOS. Every step is bound to the process's audit token, read again at the
end, whose pid version changes when the process runs another program: the
kernel's status for the running code (`CS_VALID`, kept only while every
loaded page matched its code directory) and the code directory hash it runs,
both from `csops_audittoken`; the file's signature and certificate chain
checked against a requirement without hashing the file again and with no
network lookup, before any signing information is read; and that file's code
directory hash equal to the kernel's. The program's path shown is the one read
inside that check. Requirements are Kettle's own constants, since one that
fails to parse makes the Security framework throw past its C interface. In
kettle-ui the `media` module routes it (`route`: the nearest live pane whose
child is an ancestor, else full control's pane or a hint naming this
Kettle, unverified), queues it (`queue`: one render, three waiting, one per
sender, a deadline from admission, and apart from those a slot for the
user's own request, which goes first), and renders it on the lane, one thread
started on first use that drives `WorkerClient::render_media_with_control`.
Each `Pane` owns its `Shelf`, so a shelf travels with its tab; completions
come back through `UserEvent::MediaRendered`, the item's pixels are charged
to the process preview account (releasing the least recently viewed off-screen
pixels when it is full), and only then is the push answered. `finish_show`
makes the item and `publish_show` puts any item on its shelf, registers its
card and answers, one door for both kinds of item.

A file shown by its path that the worker, classifying it (an Auto job),
refuses as one Kettle does not draw (`media::FileWhy::of_job`:
`UnsupportedMedia`; `CodecUnavailable`, `UnsupportedContainer` or
`BackendUnavailable`, no decoder here, though never `SandboxUnavailable`;
`FileTooLarge`) becomes an item for the file itself rather than a failure. A
job that asked for a kind (a PDF's page, a Markdown gallery's, Mermaid) and
failed keeps its failure: the file is not that kind. Kettle publishes an
`ItemKind::CheckingFile` placeholder and asks `MediaService::request_facts`
for metadata through `WorkerClient::file_facts`. The worker opens the path as
it opens a source (read-only, non-blocking, no controlling terminal), requires
a regular file, and for an `ExternalAttested` request the device and inode
the caller attested. Successful metadata changes the placeholder to
`ItemKind::File`; missing metadata changes it to `ItemKind::FailedFile` and
refuses the pending show reply with `WorkerUnavailable`, unless cancellation
or timeout supplies the error. The item's `ItemKind::File` carries its
`FileFacts` (length,
`PathIdentity`, why), its pixels are `ItemPixels::Undrawn`, which nothing
charges and eviction never picks, and its source is
`ItemSource::undrawn`, which holds the job for a reload and a digest of the
identity alone. `ShelfItem::card_image` gives its card the one page
`file_card::poster` draws (192×240, smoothed by 4×4 samples, charged once
and shared by every file card); `card_caption` says `file` and its size
(`kettle_ctl::show::size_label`, decimal units). The reply is
`ShowResult::file` (`kind: "file"`, no size, `file: {bytes, reason}`), and
`list_panes` says `pixels: "none"` with the same `file`. The lane shows no
picture, only why (its status line), and offers no canvas, zoom or copy;
its `↗` is `Outside::Reveal`.

The file-facts lane retains pending replies on the UI thread and sends the
worker a copy of the request with the original `RenderControl`. Its absolute
deadline includes the facts queue and the shared worker slot. Pending facts
contribute to the event-loop wake deadline; expired replies fail immediately,
and later worker completions are discarded. A waiting inline card retains only
its draft and launch witness. Completion reads the pane's current grid, cursor
column and cell size, builds the caption and card, and issues any native pickup
permit immediately before answering.

`media::external::reveal` shows such a file in its folder. `RevealTarget`
takes its path and identity from the item, and `hand_over` reopens the path
and requires a regular file with the same device and inode before anything
runs. On macOS `Revealer::Finder` runs `/usr/bin/open -R` on the path, with
fixed arguments. On Linux `Revealer::FileManager` (offered when the session
bus has a `org.freedesktop.FileManager1` service file) asks the bus for that
name's owner without starting it, has the bus start the desktop's file
manager when none runs, and sends `ShowItems` with the file's URI only to
the unique connection whose user is the user's own and whose process, read
from the kernel and read again before the call, runs one of the known file
managers at its system path, which only root may change
(`file_manager::permitted`). The bus helpers and their bounds are Loupe's
(`loupe::owner`, `bus_query`, `bounded`; a second per call, five overall).

A push that asks for an inline card (`ShowRequest::inline`) needs a verified
pane route. Harness cards from `kettle mcp --display` with
`--claude-card-hook` or `--codex-card-hook` have platform-specific admission:
on macOS the connection thread (`card_harness`) checks the requested harness
under its maker's signature (`Requirement::CLAUDE_CODE` or
`Requirement::CODEX`); on Linux a checked launch scope supplies a live grant
from `agent_launches`. CLI cards from `kettle show --inline` instead require
stdout to name the pane's terminal device, the sender's process group to be
the terminal's foreground group, and the alternate screen to be inactive.
These CLI checks run again when rendering completes. After the item is
published, `register_card` admits the owner against the `media::CardLedger`
(32 live cards per owner, four a second), mints a nonce from the OS random
source with unbiased digits and no
live collision, sizes the card for its harness's column and label
(`card_size`), builds its rows and caption (`card_message`, `card_caption`,
whose file name drops control,
format, private-use and zero-width characters), and registers it in the
pane's `kettle_render::InlineCards` (64 per pane) with a `CardPoster`: a weak
reference to the shelf item's pixels, so a card never holds the preview
account. A lane's render on another canvas replaces the item's pixels in
place, so `finish_lane_render` first moves the posters of the item's cards
(`CardLedger::cards_of`, at its generation) to the new pixels
(`InlineCards::set_poster`); a reload makes a new generation, which retires
them as any replacement does. The message rides back to the adapter in
`ShowResult::inline`; the MCP server keeps it in its `DisplaySession` for the
hook's one-time `kettle_card`, which is answered outside the tool queue.
When a hook session asked for a card and none came, `ShowResult::card_reason`
is an open string. The MCP shelf receipt emits only known reason words with
fixed sentences, or a generic sentence for an unknown word, without card text.
The renderer reports each frame's accepted cards (`Renderer::painted_cards`), and their items count
as visible when pixels are released. The tick retires cards whose harness
exited, whose pane closed, or whose item left the shelf or was replaced.

Codex has no plugin route. `kettle`'s `agent_setup` module prints a shell
function that hands each launch to `agent-setup --launch-codex`, which
classifies the arguments without a shell and execs `codex`, adding
per-launch `-c` server options to interactive sessions only. On macOS and
Linux, supported Codex launches also add a `PostToolUse` `mcp_tool` hook;
the display server then keys cards by Codex's call id, and
`kettle_card` hands each to that hook once, as for Claude Code.

`agent_setup` also exposes `--launch-claude` for Linux card admission. Both
launch flags are documented wrapper interfaces: original arguments and the
caller's environment pass through, and the agent supplies the exit status
(127 if it cannot start). `print_form` selects the existing function, a
customizable wrapper, or an experimental POSIX entry script rendered by
`codex_shell::wrapper_snippet` and `entry_script`. Each embeds this Kettle's
absolute path. The wrapper and entry check the pane and executable before
calling the launcher, otherwise they run the plain agent. The entry script
refuses filenames `claude` and `codex` with exit status 2 and a stderr message
to prevent resolving itself. Kettle edits none of the user's startup files or
agent configuration.

On Linux, `agent_setup::NoCard` names argument refusals, unreadable or
unsupported versions, executable-check failures, an unavailable display
server and a declined registration. `NoCard::notice` and `cardless_notice`
produce one stderr line before a cardless fallback, using fixed text and at
most a bounded plain option name. Claude's launcher maps every eligible
failure through it. Codex maps native `linux::prepare` failures through it;
its earlier version rejection still uses the older warning, and its
post-registration executable-change fallback remains silent. Noninteractive
Claude refusals and launches without an allowed plugin produce no cardless
notice. These diagnostics do not change admission.

Codex also receives hidden `kettle_agent_hook` calls at `UserPromptSubmit`
and `Stop`. The first supplies visual guidance and the private session inbox;
the second checks that inbox after the model has had a turn to call
`kettle_show`. The hidden tool rejects model-originated calls and is absent
from tool discovery. `agent_artifacts::Inbox` owns a temporary directory and
tracks file metadata, with 32 direct entries, 32 MiB per file and 128 render
attempts per session. It neither recurses nor reads files to calculate change
keys. A successful primary display marks the file as delivered. An unchanged
failed file is not retried. Normal card admission and display-only restrictions
apply to the fallback too. Codex owns trust approval for every new hook.
Primary and fallback previews share a stable inbox file key. Metadata is
captured before rendering, so a concurrent rewrite remains eligible for the
next preview. Deleted paths are pruned from the 32-entry deduplication cache.
Sorting costs O(n log n) time and O(n) space for n at most 32; no media bytes
are read for change detection. The stdio entry point explicitly releases the
inbox on shutdown because Rust does not drop static session values at exit.
Native Codex sends SIGTERM to its MCP process group before closing stdio.
On Unix, only the Codex card server installs a signal watcher for SIGTERM,
SIGINT and SIGHUP. The handler wakes a dedicated thread; that thread releases
the inbox and restores the signal's default termination behavior. No filesystem
work or mutex locking runs in the asynchronous signal handler. Removal holds
the session mutex so a concurrent EOF/signal cannot terminate before the other
closer finishes deleting the directory. EOF closes and joins the watcher.
SIGKILL and operating-system crashes cannot run cleanup.

`agy_plugin` stages an immutable native plugin through the same `owned_dir`
boundary. Explicit `agent-setup --agent agy --install` uses agy's installer;
it refuses to replace an existing plugin named `kettle`. Its `PreInvocation`
hook supplies ephemeral visual guidance. The `PostToolUse` adapter accepts
only successful native visual artifact writes or edits directly within the
reported artifact directory, with a 1 MiB event and 32 MiB file limit. On
current native CLIs, `write_file` supplies `Path` and explicit
`ArtifactMetadata.UserFacing`; `edit_file` supplies `Path`, with its user-facing
flag read from the native sidecar. That read accepts only a regular non-link
file up to 16 KiB, opens without following links or blocking on special files,
and requires a JSON boolean `userFacing: true`. The adapter also
accepts the legacy SDK write/edit names and their `TargetFile`/`IsArtifact`
fields. Native hook payloads, rather than the SDK's advertised tool list,
define this boundary. On
macOS the automatic fallback checks the nearest Google-signed agy ancestor,
its terminal input device, foreground group and kernel-reported launch mode.
agy saves its TUI output descriptors before redirecting stdout/stderr to its
log, so those descriptors cannot classify interactive sessions. Bounded XNU
arguments exclude print modes, subcommands and unknown flags; argument values
are neither logged nor treated as options. Process identities are rechecked
after metadata reads. It emits only the native
empty hook response; previews go to the shelf. MCP and fallback share stable
path/page keys to avoid duplicate shelf items. Both query the active Kettle's
internal `agent_display_status` before delivery, using the existing display-only
capability. The response contains only the agy integration flag; it exposes no
terminal content or geometry. This follows the active profile, explicit config,
launch policy and live settings, instead of rereading the default config file.
The probe has a one-second deadline, and the same checked connection delivers
the preview. No user agent configuration is rewritten directly.

`kettle-ctl` owns the card version floors used by Linux launch scopes and
the Codex launcher: Codex 0.162 and later in 0.x, and Claude Code 2.1.280 and
later in 2.x. Minor updates need no allowlist change. New major lines need
compatibility review. macOS keeps its signed-process admission for Claude.
Version admission does not establish that a client still prints the expected
hook label and indentation; native client acceptance verifies that separately.

Both the plugin and Codex's startup files are kept by `kettle-ui`'s
`owned_dir`: a set of files (`OwnedFiles`) written once, under a lock shared
by every Kettle using the root, into a directory named by an FNV hash of the
contents, read-only at every level of its nested layout, and checked again
before each use (`verify`: no links, read-only modes, trusted owner, no entry
it did not write, every file exactly as written); stale directories go by the
executable and version an identity reader finds in them.

Codex's startup is `kettle-ui`'s `codex_shell` module, which also renders
the `codex` function `kettle agent-setup --print` prints
(`codex_function`). With `agent-display-codex` and live agent previews, the
App's `reconcile_codex_shell`, run before the first pane and after each
reload, `prepare`s it, a manifest and a zsh `.zshenv` written under
`agent-shell` beside the plugins plus the fish code, and offers it; a
refusal (translocated, unavailable, unsupported) is what the Settings row
says. `Mux` hands the offered startup, its files checked again, to the spawn
as a `kettle_core::shell_startup::ShellStartup`. `kettle-core` owns the
mechanism, as it does PowerShell's: once the pane's environment is set, it
finds the shell the PTY will run the way the PTY does (`SHELL` when it can
run, otherwise the passwd shell) and, for zsh or fish with no arguments of
its own, adds `additions`. zsh gets `ZDOTDIR` pointing at the `.zshenv` plus
its original value, any bytes, and whether it was set, which the file
(`shell_startup::zshenv`) restores before anything else, unless a system
`zshenv` names `ZDOTDIR` or the `RCS` option outside a comment line; a bare `zsh` command is found
on the pane's `PATH` for that check. fish gets `-C` and the code, which the vendored
portable-pty passes to the default shell after its login `argv[0]`
(`shell_arg`).

The one-shot zsh and fish startup hooks also export `KETTLE_OWN_CODEX` and,
on Linux when offered, `KETTLE_OWN_CLAUDE`. They write `0:<pid>` for Kettle's
function and `1:<pid>` when the user's defined or autoloadable function wins,
using the defining shell's decimal PID (`$$` in zsh, `$fish_pid` in fish).
Aliases and fish abbreviations do not count as user functions; fish checks
only `functions -q`. If zsh defines Kettle's function under an alias, it
exports an empty marker because the alias may or may not reach that function.
`Mux::spawn_pane` strips both inherited variables for every new pane.
`codex_shell::agent_function_marker` takes the status command's parent shell
PID and accepts only exact `0:<pid>` and `1:<pid>` matches as
`AgentFunction::Kettle` and `Own`. Bare values, different PIDs, leading zeros,
signs, extra characters, empty and non-Unicode values are `Unchecked`; unknown
agent names do not read the environment. Child shells inherit the exported
value but read as `Unchecked` because their PID differs. This forgeable marker
is diagnostic only, never admission.
`agent_setup::launch_line` uses it only for fixed status text and never
prints its value. The Codex `Delivery:` line avoids promising cards when
the user's command runs first. There is no function-body inspection or
per-prompt hook; nested shells and shells started with arguments are not
checked by this startup mechanism.

Installation tries the shared lock without waiting. A busy lock sets a retry
250 ms later, which the event loop wakes for, and then both enabled offers are
installed again, so a suspended installer cannot hold the UI thread.

Kettle's Claude Code plugin is `kettle-ui`'s `agent_plugin` module. With
`agent-display-claude-code` and live agent previews, the App's
`reconcile_claude_plugin`, run before the first pane and after each reload,
builds the plugin's three files for this executable (`PluginFiles`). Under
a lock shared by every Kettle using the directory, it writes them once into
a contents-named directory under Kettle's data directory through a private
staging directory and a rename, removes stale plugins, then offers it and
checks it at once so Settings is current. `pane_environment` asks
`for_new_pane` before each spawn, with the pane's own `CLAUDE_CONFIG_DIR` and
`HOME`. That call checks Claude Code's managed policy (`PolicySources`,
cached until a source changes on disk, and never beside a source whose
metadata cannot be read) and verifies the directory without following links,
so a pane gets the plugin only after both pass. `CLAUDE_CODE_PLUGIN_DIRS`
then gets the directory first and keeps the pane's other entries, less any
Kettle plugin, which goes even when the pane gets none. The last refusal is
what the Settings footer reports.

`media::CardSightings` keeps the cards of the last presented frame by
spot, each with the time it appeared there and an instance number that is
never reused. AccessKit names a card by that instance, as a `Button` child of
its pane's `Terminal` node, so no node id carries a nonce, and an action for
an instance no longer on screen does nothing. On screen means in a pane the
active tab's layout shows now (`App::accessible_cards`), not merely in the
last frame, so an action queued before a tab switch or a zoom cannot reach a
card that has left view. Focusing a card focuses its pane and closes Search,
which would otherwise keep the keys (its query is remembered). A press of
any button, a key press, input-method text or a pane focus change moves
focus off a card. Quick select places cards with
`InlineCards::placements` on a snapshot taken under the same lock as the
text it scans, not from the last frame, and draws its labels with the
menus, above every card. A click, a quick-select label
and an accessibility action all open a card through `App::open_card`, which
refuses while a dialog or a menu owns the pointer and checks the
card's item is still on its pane's shelf. The renderer records each card it draws (`PaintedCard`: pane, nonce, the
part inside its pane) in `drawn_cards`, whose items eviction spares, and
copies them to `painted_cards` only once that frame is presented; `card_at`
finds the card on screen under a press. After each presented frame the App
notes when each card on screen first appeared at its spot (pane, nonce and
rect, so two printed copies settle apart) with `CardSightings::note`, and a
primary press on one settled for `CARD_SETTLE` is taken by `press_card`
before anything but dialogs and the preview lanes. `release_card` then opens that
card's item. Anything that takes the pointer while the button is held (a
dialog through `close_all_modals` or `install_confirm_dialog`, the context
menu, search) ends the card's press, as do focus loss and a new primary
press after a release that never came, and `release_card` also opens
nothing while a dialog is up. `note_card_hover` names the card
a press at the physical pointer would take (`native_pointer`, which a control
client's moves never set), for the hand cursor and the overlay's accent
outline (`Overlay::card_hover`, the whole `PaintedCard`, drawn only where that
frame drew that same card in that pane). The cursor icon as a whole, with the
hover state its hit tests set, and every native press, release and wheel step,
works from `native_pointer` too (`WindowState::resume_native_pointer`), so a
control client's moves change neither; with the physical pointer outside the
window, `sync_cursor_icon` sets nothing at all. A card that has not settled leaves
`card_settle_wake`, which `about_to_wait` folds into its deadline so a still
pointer gets the hand when the card settles, and a presented frame whose
cards changed marks the hover stale for the same recheck. The user opens a shelf with `open_media_shelf`, on `Shelf::latest()`, the item
published last (a replacement by key keeps its place in the list).
`media::CardsTip` puts the one-time tip on the first card a presented frame
showed with its image (`Renderer::shown_cards`: the card's poster reached
the GPU, which `CardScene::apply_upload_results` records beside each drawn
card) while no dialog, menu or viewer covers the cards. `InlineCards::set_tip`
names the card and `CardScene` draws the tip on a strip along its foot. At
that moment it creates `ui-tips.json` with `kettle_state::atomic_create_new`,
which writes the whole record to a staged file and publishes it by an
exclusive link, so of two Kettles running at once only the first to create
it shows the tip and neither ever sees it half written. Any entry already
there, a record or not, means no tip and is left alone. At start a record it
can read (through `kettle_state::open_trusted_file_read`: a regular file
only, no link followed, no blocking open) marks the tip done. It ends when
`open_card` runs or `TIP_TIME` passes, a deadline `about_to_wait` folds in.

Manual previews share one `PreviewPanel`, render queue and `LanePlayback`
across two presentations. `media::presentation` computes the centered frame
inside the owning terminal rectangle; it changes no `Mux` lane or PTY size.
`WindowState::preview_overlay` holds its pane, return focus and active control.
Projection, pointer routing, keyboard navigation and accessibility use the
same panel geometry. Four quads dim the window outside the frame after lane
images, before higher modal chrome; no media textures or decoders are copied.
Pinning clears modal ownership and opens a `Mux` lane around that same state.
Closing restores a live, visible origin and consumes the closing gesture.

Selection fill/ink pairs are cached in `kettle-render::theme`. Theme colours
use a 7:1 text floor; either user-configured selection colour retains the
legacy 4.5:1 path. Search uses that legacy path independently. The renderer
collects visual row runs after bidi mapping and draws only their union's
exposed perimeter when the fill needs help separating from its backdrop.
`App::selection_hint` owns the once-per-process gesture lesson, including its
window/pane owner and release deadline. Dispatch and idle scheduling reconcile
it; the shared `PaneStatus` projection supplies paint, diagnostics and the
polite accessibility Status without changing terminal dimensions or input.

A pane's geometry comes from one place: `kettle-ui`'s `pane_partition`
divides each split leaf `Mux::layout` hands out into a `PanePartition`, its
titlebar (on a tab showing more than one pane), its terminal with the
padding inside, and its preview lane, by a `LayoutStyle` of the window's
cells, padding and titlebar. Everything about a terminal (PTY sizes in
`resize_all`, split and restore prediction, pointer and IME mapping, the
scrollbar, selection autoscroll, overlays placed at the grid, the renderer's
`PaneView::terminal`, accessibility bounds and ctl `ui_geometry`) reads the
partition's `terminal`; structural questions (which pane is where, which
way is up, a drag's target, a screenshot's crop) read `Mux::leaves`. A
lane request (`Tab::lanes`, by pane: side, share and whether expanded) is
transient: never saved, cleared from a torn-off tab, and pruned with its
pane. `partition_leaf` carves the lane in whole terminal cells and keeps
the terminal at 20 columns and 5 rows at least; a lane without room to
expand (a right one needs 16 columns for its header, a bottom one 4 rows and
the room its header's buttons need above its resize edge) is a strip along
the body's bottom whichever its side, and one without room for that a badge
that changes nothing. The strip is as tall as its header's buttons need to be
24-point targets (`Metrics::with_lane_header`, from
`kettle_render::media_lane_header_room`) in whole terminal rows when the
terminal keeps its 5 rows with that, and one row when it does not; with
17.5 px rows in a 300 px leaf it takes two rows, leaving 15. Opening a lane into a badge is refused with a
notice. What a lane shows is `WindowState::preview_panels` (by
pane, the shelf item); `prune_previews`, on every pass of the event loop,
closes a lane whose pane closed or left the window or whose item left the
shelf. The App projects each visible lane into a
`kettle_render::MediaLanePanel` (display text and pixels, never a path).
A lane takes every press, plain pointer motion and the wheel over it, ahead
of inline cards and the receipt (a drag a press in the terminal began still
reaches the program); keys still go to the terminal, and modals open over it
without closing it, out of the pointer's and assistive technology's reach. kettle-render's `media_lane` lays it out (`media_lane_geometry`,
shared with the App's hit testing and accessibility: header controls close
and collapse, then, while the title keeps four columns, open outside,
previous and next, and the counter; the rows below only when expanded with
room), and the renderer draws lanes in their own layer (quads,
a lazily made image layer charged to the preview account, and a text
renderer) after the terminal's text and cursor and before its dimming,
scrollbar and every overlay, so a menu covers a lane whole. Each lane's
shaped text is kept by pane, enters the retained chrome damage key and is
reshaped when the font changes. Every quad a pane's cells add is clipped to
its terminal (`clip_quads`), so a snapshot still taller than a terminal that
has just shrunk paints nothing in its lane.

Every shelf item keeps what it was rendered from (`media::ItemSource`): the
job as a `JobSpec` (kind, theme, canvas, target, fonts, and its input), the
source's digest, and, for an SVG or a diagram read from a file, its text as
the worker read it (the protocol's `exact_source`). Bytes a request carried
are kept once, charged to the process preview account through
`GraphicsBudget::reserve_retained_cpu`, and shared by the queue, the render
lane and the shelf; a push whose bytes do not fit is refused as over
budget, and a file's text that does not fit is simply not kept. A file is
kept as its path and the authorization it was read under. Evicting an
item's pixels releases its charged bytes too. The render lane builds each
`Job` from its spec, copying the bytes under a transient charge, off the UI
thread. A shelf key is a `ShelfKey`: the key a `show` named, or a file's
native path, so two paths that print alike never replace each other.

A Markdown gallery's reply becomes a Mermaid item (`ItemSource::page`): a
`media::Gallery` keeps every page, each a `ChargedBytes` of its own behind
an `Arc`, and the item's source is the page shown, its spec a Mermaid job
over those bytes on the reply's theme, canvas and target, its digest that
page's, so canvas renders, sharper crops, the source view and a source copy
all work on the page as on any diagram the item carried. No room for the
pages refuses the reply as over budget. A gallery read from a file keeps
its path and the page shown (`reload_file`), which a reload reads again as
`MarkdownDiagrams { index }`; evicting the item's pixels gives back the
pages but keeps that path. `‹` and `›` on the detail line, Page Up, Page
Down, Home and End in a focused lane, and the palette's page actions call
`page_preview`, which asks for a page (`gallery_step`, counting from the
page asked for and not yet shown, or naming the first or last; a page
already on its way is not asked for again, `PreviewPanel::page` with the item's
generation, `page_waited_on`) as a lane render carrying it with a ticket
of its own (`LaneRender::page`, a `PageAsk`), on the canvas the user chose: a
gallery's page from the bytes kept, never the file; a PDF's page from the
bytes a request carried while they are kept, or, for a PDF shown by its path,
from its file read again (`ItemSource::page_spec`), which, as a reload,
happens only on the user's own gesture, never a control client's, and not
once the file is found changed. The counter shows that page while it renders. A canvas change while a page is waited on asks for that page again
on the new canvas under a new ticket, taking the waiting request's place,
since a newer lane render displaces a waiting one unsaid; the request it
supersedes, if already running, can then neither clear the wait nor stand
for it. `finish_lane_render` takes a page render only for the request its
lane waits on, or for the page it shows drawn again (`lane_takes_page`),
for that item and generation, and only if its digest is that page's (`lane_render_verdict`);
then the page becomes the item's source (`ItemSource::select`), with the
render's warnings, its cards show the new pixels, and, for another page,
the lane fits it and shows its source from the top, with no sharper pixels
of the last page. A page that fails, is withdrawn, or comes
back for a lane that moved on lets the wait go and leaves the page shown as
it was. Only a render that read a file can find it changed: a render of
bytes kept with another digest is of a page gone by, and is dropped.

A lane's header can switch to the item's source (`MediaLaneMode::Source`),
whose visible rows `media::display_rows` takes out of the text for the
room the lane has, with tabs expanded and characters that act shown as
U+FFFD; the wheel over a lane (its own `WindowState::lane_wheel`
accumulator) scrolls them. A raster's or an SVG's canvas is painted behind
its pixels; a diagram's colors follow its canvas, so `◐` renders it again
as a `Requester::Lane` push, a sender of its own (`Sender::Lane`), whose
result `finish_lane_render` takes only for the same item and generation
read from a source with the same digest (`lane_render_verdict`), keeping
the item's id, generation and place; a changed file is said in the lane
instead. Such a render never reads a file while a control request is
handled. `↻` (`reload_preview`) reads an item's file again as the user's
own pull (`pull_preview` with a `ReloadOf`): a fresh read with a new action
witness, under the item's key and title and on the canvas chosen for its
lane (`reload_of`), so the result replaces the item in place as
`Provenance::User`, and a file that now holds a diagram is drawn for the
background the lane showed; showing it again clears what the lane last
said. The worker read that path on this computer before, so the
pane's gate for files its output names adds nothing; the read is still
refused while a control request is handled. Copying goes to
`media::CopyService`, one thread with its own
clipboard handle for the life of the process, one copy running and one
waiting; a source copy shares the item's charged text rather than copying
it, and the lane says what came of it. A wheel over a lane scrolls it only
while no menu or dialog is open (`lane_takes_wheel`), from a wheel account
of the window's own that is emptied when a gesture ends, the wheel moves to
the terminal, or a lane closes; a source replaced under its key by a
shorter one shows from a row it has (`lane_source`), and source rows are
bounded in bytes as well as columns, so marks that take no column cannot
make one long.

A rendered still image zooms and pans through `kettle_render::MediaViewport`, which
the panel keeps and the renderer and the UI share: a zoom relative to the
item's fit, bounded to an eighth and 32 times it, and the image point at the
content's center, so a resized lane keeps showing the same part. Every
change places the image by one rule, an axis longer than the content
covering it and a shorter one centered, and `media_lane_geometry` reports
the fit, the placed image and the whole-pixel `content` that clips it; the
renderer draws the one image item it always did, clipped to that content,
with its canvas behind the part that shows. Over a rendered item the wheel
pans and, with Cmd held on macOS or Ctrl elsewhere, zooms at the pointer
(`lane_wheel`), as a pinch does; a primary press on the content arms a
`LaneDrag` that pans once it moves three logical pixels and owns the
pointer's motion and its release, natively and from a control client, until
the release, another press, a menu or dialog opening, or focus loss. A
control client's whole wheel steps zoom and pan as the wheel's lines do
(`lane_wheel_steps`).

An expanded lane resizes by the padding along the edge it shares with its
terminal (`MediaLaneGeometry::resize`, marked by a grip, with resize arrows
for the cursor). A press there arms a `LaneResize`; its motion moves the
edge through `Mux::drag_lane_edge`, which measures the pane in its own tab
and holds the share with `pane_partition::fraction_at_edge` so the terminal
keeps its floor and the lane its least: a drag never turns the lane into a
strip. The lane repaints at once, and the PTYs are resized at most every
33 ms, once more when the drag ends, and when a paused drag's interval is
up (`flush_lane_resize`, on the event loop's wait). A release, another
press, a menu or dialog, or focus loss ends it. The lanes otherwise set the
cursor too: a pointing hand over a control, a hand over a rendered item to
pan, grabbing while it pans.

`focus_preview` gives a lane the keyboard (`WindowState::preview_focus`, a
`media::PreviewFocus` of its pane and item). It is the last `KeyModal`
and `TextModal`, so another modal opened over it takes keys first, and
its branch in the key path comes before keybind resolution: every key
is the lane's, `media::preview_key` mapping Esc, the arrows, Space,
Page Up/Down, Home/End, the Menu key and Shift+F10, `+`/`=`, `-`, `0`,
`c`, `k` (play), `m` (mute), `t` (theater) and `f` (fullscreen), and
swallowing the rest, any Ctrl, Alt or Command chord
included, Option on macOS too (`held_modifiers`). `ui_owns_key` keeps
the releases of those presses from the PTY; a key the terminal already
had when the lane took the keyboard still sends its release, to the pane
focused when it comes, as every release does. It is no
pointer modal and not in `any_modal_open`: the pointer, the wheel and
file drops work elsewhere as ever. Entering ends an input method's composition and turns it off;
preedit and commits meanwhile are dropped, and leaving bumps the
composition generation and turns it back on. `send_keys` and `send_text`
to a pane in that window answer `busy` before encoding anything.
`check_preview_focus`, on each event-loop pass, gives the keyboard back
once the lane cannot use it: another modal on top, its pane no longer
focused, another item, or no room for its content; so do Esc, a press
outside the lane (a side button's too), a file drop, focus loss, and any
modal opening (`close_all_modals`, a confirmation), even one that closes
again within the same pass.

Zoomed past its own pixels, a lane asks the worker for the part in view at
the size shown (`media::crop`). Any change to the view, or to the lanes,
marks the lane's `LaneCrop` due once the view is quiet for 75 ms, or at
most 150 ms after the change began; `about_to_wait` asks then and wakes for
the next. `plan_crop` makes the target a box of the image's own shape, its
longer side the size shown and the other rounded up so the worker's fit
fills it, a raster's never past its own pixels and none past 4096 on an
edge, with the crop the part in view plus a two-pixel guard, shrinking the
box until an SVG's crop meets its ceiling; it asks only for a quarter more
detail than the lane holds. The render is a `Requester::Lane` with a
ticket, queued as `Sender::LaneTile` so it never displaces a render on
another canvas. It reads no file when a control client changed the view
last (a later change to the lane, such as a copy, leaves the view whose it
was) or its action led to the ask, once the file changed
(`ItemSource::changed`, which stays with the item whatever becomes of its
lane, until a reload replaces it; the lane's renders still waiting for it
are withdrawn, and a canvas change reads it no more either), or for
released bytes. An ask that needs
nothing, or finds the pixels it holds enough, drops the ticket it asked
before; a finished render on another canvas asks again. `finish_lane_crop` keeps only the last ticket's pixels, for the same
item and source, charged without evicting anything, as a `LaneTile` with
the part of the image they cover from the reply's layout. The renderer draws
the tile in place of the item's pixels only while it covers all of the view
(`MediaLaneGeometry::tile`), one image a lane either way; the shelf item's
own pixels never change, so copying copies them.

A diagram the user copied or selected comes through
`kettle_core::diagram_sources(text, width)`, linear in the text: every
Mermaid fence verbatim, a fence of another language being that language's
text (a fence inside it is none, and no diagram is looked for there),
closed as CommonMark closes one (its own mark, at
least as many, indented at most three columns past the opening, a tab
reaching the next multiple of four), up to an
unclosed one, which runs to the end, its body and all, so nothing after it
is a fence, or else the one diagram in the text. It starts
at the first header (any type the renderer detects, as a whole word) that
begins its paragraph or follows Claude's `mermaid` label or one of Codex's
exact notices, which also say whose reply it is, else at the first header
at all; the comments, directives and front matter directly above it come
with it, and a label or notice below it is its own text. A directive runs
from `%%{` to the first row whose first `}%%` ends it or is followed only by
a comment, blank rows and all, as Mermaid reads it; unclosed, its rows are
prose. Front matter opens a block (first
in the text, after a blank row, or under the label or a notice) and closes
at the next `---` as far indented; one whose rows are not all YAML, as
wrapped ones would not be, is refused rather than dropped, and a `---`
indented further is the YAML's text. A row of either that a wrap could have
made is refused too, since joining it could change a string, as is a header
a wrap could have made of the row above it; a header word inside front
matter or a directive is their text and starts nothing. All of this is
found in one pass, each block's end by a cursor that only moves forward, so
no row is looked at more than a bounded number of times. A reply's diagram runs over
blank rows while the next row is indented as far as its body, so prose back
at the message's indentation ends it; after an unindented body that prose
cannot be told from more diagram (`Unbounded`). A diagram with a row at the
left edge, where no reply on screen puts one, holds no wraps and is taken
as written, width or not; one that starts the text runs to its end, as
`/copy` leaves it. A harness's
bullet (Claude's `⏺`, Codex's `•`), prose and common indentation come off.
With a width, the pane's for a selection (`selected_diagram_sources`, which
also puts back the leading columns of a selection that starts inside a row,
and takes the lines a rectangle spans whole, as its sides would cut the
rows' indentation and ends),
hard wraps are joined back by inverting the harness's greedy word wrap: a
row indented less than the body that no wrapper of that harness, or of
either when it is unknown, could have kept on the row above is a
continuation, joined with the space it took: one, however many the wrapper
dropped, which Mermaid draws the same as a run. A row ending where Codex may
break inside a word (after a hyphen between letters or digits, or after a
slash whatever comes before it, unless a digit or a closing mark follows: it
may have broken a word or wrapped at a space after it), a full row a
too-long word could have been cut at, a row that would have fit (wrapped at
another width), and unindented
text are refused, never guessed; without a width, so is any row that some width the
rows fit in could have wrapped, by its shape or anywhere in an unindented
body, and in an unindented body with a width too, since the pane may have
been narrower when the agent wrapped it. Agents
indent a diagram's body consistently, so a body row back at the header's
indentation after a row long enough to wrap it is taken for a wrap. The
rules came from the S6 spike and its corpus is the test, with the
renderer's own corpus as a drift guard. The App's `preview_copied_diagram`
refuses a control client before reading the clipboard or the selection, and
`open_context_menu` probes neither for its rows while one drives it. One
source goes as Mermaid bytes through `admit_user_pull`, the same admission a
path pull uses; several become one `Gallery`, whose first goes the same way
with the gallery in its `Draft`, so its item keeps every page as a Markdown
gallery's does. More than 32 fences are refused (`TooMany`), never cut
short.

The user can pull a file into a lane too: `preview_link` runs quick select
with `hint_previews` keeping only the image, SVG, Mermaid, Markdown, PDF and video files
a pane names (a whole path, off Windows, or a local `file://` link), and the
right-click menu adds a "Preview in Kettle" row (`UrlHow::Preview`) on a
link to one. Both reach `preview_pane_link`, which passes the pane's
`link_gate` as opening the link would: a remote pane, or one that has gone,
is refused. `pull_preview` sends a `Source::user_pull`
carrying a `GuiActionWitness`, which only a user's gesture in the GUI makes,
as a `media::Push` whose `Requester::User` answers no client: it waits in
the queue's user slot (`Sender::User`), and a newer request takes its place
without a word. A failure before rendering (busy, out of time, no worker)
is kept in `MediaService::user_failures` (eight at most) until the App
tells it; one the render returns, `finish_show` tells at once. Both are
notifications. `pull_preview` refuses outright while a control client's
request is being handled (`App::ctl_driving`): a client may drive the UI
(`perform_action`, `dispatch_ui_key`, `send_mouse`), but its input never
stands for the user's gesture, which is what the witness asserts.
A finished pull lands on the shelf as `Provenance::User` and waits in
`App::previews_ready` (eight at most) for its window's next pass of the
event loop, which opens it in the pane's lane if the pane is still open.
`preview_clipboard_path` reaches the same two calls from the clipboard
(`copied_preview`): a file list a file manager copied goes straight to
`pull_preview` as this computer's, after a round trip through a file URL
that refuses a relative path, a share or `..`; one copied path or
`file://` link goes through `preview_pane_link` and the focused pane's
gate. Shift+right-click reads the clipboard to offer it as a menu row; a
plain right-click never does.

```mermaid
graph LR
    bin2["kettle (bin)"] --> exec["kettle exec<br/>headless one-shot<br/>(real PTY, no window)"]
    bin2 --> ctlcli["kettle ctl<br/>kettle-ctl client"]
    bin2 --> mcp["kettle mcp<br/>MCP bridge over stdio"]
    ctlcli --> ipc["local IPC<br/>(Unix socket /<br/>Windows named pipe)"]
    mcp --> ipc
    ipc --> srv["control SERVER<br/>(hosted in kettle-ui)"]
    srv -->|UserEvent::Ctl| app["App main thread<br/>(windows map)"]
    reg["discovery registry<br/>reserved kind field<br/>(&quot;gui&quot; today, &quot;muxd&quot; later)"] -.-> ipc
```

Two roles split cleanly across the bin and the GUI:

- The **GUI (kettle-ui)** hosts the control **server**. Requests arriving over
  the transport are dispatched on the App main thread via `UserEvent::Ctl`, so
  they observe and mutate the same per-window `Mux` trees the renderer reads —
  no separate lock on the pane tree.
- The **bin (kettle)** hosts the three opt-in entry points: `kettle exec` (a
  headless one-shot that runs a command under a real PTY and streams its output
  to stdout, no GUI), `kettle ctl` (the kettle-ctl client that drives a running
  kettle), and `kettle mcp` (the Model Context Protocol bridge that exposes both
  as native agent tools).

`kettle mcp` reads capped input lines on a dedicated thread through a
one-slot channel. The dispatcher monitors stdout while waiting for input,
so 30 seconds without delivery progress also ends a connection with stdin open.
On that failure it detaches blocked transport threads; the CLI exits with
status 1. Its writer blocks and consumes SIGPIPE and uses a private stdout
descriptor (with F_SETNOSIGPIPE on macOS, where pipe signals are process-wide),
so a closed pipe becomes a reported write failure and tool cancellation before
process exit.

Unix pipe writes are nonblocking. On Linux, decreases in queued pipe bytes
count as progress even before a whole pipe-buffer slot becomes writable.
Shutdown restores the inherited descriptor's original status flags.

On Linux, each MCP `kettle_run` command starts its own `kettle exec` child
through `/proc/self/exe`, which retains the running image after an executable
replacement. The server does not become
a subreaper: each child adopts only its command's orphans, so concurrent commands
cannot claim or kill each other's detached descendants. Argument boundaries are
preserved through `Command`, with `--cwd`, `--cols`, `--rows`, `--timeout`,
`--strip-ansi` (or default raw), and `--` before argv. The hidden internal
`--internal-capture-tail` switch selects the existing in-process capture engine,
disables stdin forwarding, and writes its final 1 MiB byte tail to stdout.
Tail delivery runs through the engine's output worker and completion checks,
so blocked delivery keeps cancellation, timeout and command-tree teardown active.
Conversion to lossy UTF-8 happens once in the parent, just as in direct capture;
startup diagnostics still appear in the capture. The existing MCP text cap,
exit codes, `structuredContent.exit_code`/`truncated`, and the separate control
command's `output_truncated` contract are unchanged.

The parent multiplexes stdout and stderr using nonblocking reads with bounded
64 KiB slices and independent 1 MiB tail buffers (at most one extra cap of
compaction slack each). Neither pipe can block draining the other or checking
cancellation. The child enforces the command timeout; the parent allows ten
additional seconds for startup, teardown and tail delivery, then kills a wedged
supervisor and returns 125 with an explicit unverified-teardown diagnostic.
An inherited ignored SIGCHLD or SA_NOCLDWAIT is refused before spawning, using
the same ownership check as media workers: autoreaping would allow PID reuse
before cancellation. MCP cancellation sends SIGTERM once, allowing five seconds
for the child's normal teardown; expiry escalates to SIGKILL and 125.
SIGTERM/SIGINT are blocked in the fork/exec handoff until the child has installed its cancellation handlers
and enabled adoption, so immediate cancellation cannot kill it before setup.
The same handoff arms Linux parent-death SIGTERM and checks the parent PID
afterwards: a server that dies before registration still queues cancellation.
Normal completion preserves escaped daemons; only imposed stops and failures
tear down the command tree. The direct child stays unreaped until final output
acknowledgement, and teardown caches its result before any later cleanup call.
Pipe EOF after supervisor exit and reaping after a forced kill each have a
250 ms bound. A process still unreaped at that bound transfers to a shared
background reaper, initialized before spawning a supervisor. The reaper polls
all retained children so a process stuck in kernel sleep cannot prevent another
from being reaped; no tool worker waits indefinitely for it. Supervisor stderr
is drained independently and is included only on supervisor transport/watchdog failures, without duplicating
ordinary command output. MCP still suppresses responses to cancelled calls.
macOS (which has no subreaper) and Windows retain the in-process MCP path.

The surface is multi-window aware: `get_state` reports
`{windows, focused_window}`; `list_tabs` / `list_panes` enumerate every
window and tag each entry with its `window`; `--pane N` resolves across
windows (pane ids are process-global); and a live tab tear-off emits a
`tab_moved` event (`{from_window, to_window, tab}`) on the subscription
feed.

Protocol v1 uses a typed method table as the authorization source of truth:
each method declares read/mutate capability and UI/connection execution. The
wire remains additive JSON, with exact `v: 1`, 1 MiB request and 768 KiB
response/event bounds, and snapshot paging for large live reads. Discovery
records are atomically replaced and private. Both sides authenticate the
documented same-user boundary before protocol bytes flow: Unix compares peer
credentials with the effective uid; Windows servers compare the client process
token-user SID and clients compare the pipe object's exact owner with their own
token-user SID. Windows pipes are created with exact token-user ownership and a
protected owner/SYSTEM/Administrators DACL; another administrator's connection
still fails the exact SID check. This is not a per-client consent boundary:
every same-user process receives the selected `read-only` or terminal-wide
`full` authority once the operator enables the server. The MCP bridge
negotiates `2025-11-25` or `2025-06-18` and
dispatches tool calls through a four-worker, 16-request bounded queue with
JSON-RPC cancellation tracking. The blocking control client reads frames
incrementally under method-aware deadlines, preserves events interleaved before
a response, and treats malformed frames or mismatched response ids as terminal
protocol errors. A request that ends before its response is read (a deadline,
a cancellation, an event bound, malformed data, a partly written request)
retires the connection, because the in-flight response would otherwise be
correlated to the next call. Retiring closes the transport and frees what the
abandoned exchange had buffered, so the server's connection slot is released
at once rather than when the caller drops the client. A request that never put
a byte on the wire leaves the connection usable, since the server never saw
it. Callers reconnect; a cancelled mutation may still have executed, and that
connection cannot report whether it did. Unix connections enter nonblocking mode
once, before cloning;
the transport restores ordinary blocking `Read`/`Write` semantics with
`poll(2)` and serializes complete deadline-aware writes through one
connection-wide gate. No operation toggles `O_NONBLOCK` on a shared open-file
description, while macOS retains the fd-level nonblocking behavior required to
make a full AF_UNIX send buffer deadline-aware. Windows client and accepted
server handles both use overlapped I/O; deadline/cancellation paths issue
`CancelIoEx` for the exact operation and drain its completion before releasing
the `OVERLAPPED`. Named-pipe `flush` is deliberately a no-op because
`FlushFileBuffers` on the server end waits for the client to drain buffered
bytes and would bypass the write deadline.

Bundled shell integrations announce command correlation version 1 with
`OSC 133;A;kettle=1;shell=NAME`; `A;kettle=0` explicitly withdraws support.
Unversioned duplicate prompt marks preserve the last announcement (Fish emits
one after its hook). A supported command start records `AwaitingPrompt`:
admission returns `busy` until the next prompt, so automatic calls cannot
mistake temporary absence for permission to use legacy matching. A fresh
legacy-only prompt restores fallback. Private editor bindings consume a bounded
32-digit hexadecimal token separately from the unchanged command buffer.
Matching `C;kettle=TOKEN` and `D;STATUS;kettle=TOKEN` markers drive a separate
bounded tracker; ordinary shell activity, notifications and subscriber events
retain their legacy handling. The tracker records the matching begin's clock
and absolute document row, so an earlier queued command cannot supply either.
A timeout or disconnected requester cancels the expected token without
interrupting the shell command. Controller admission arms the tracker before
enqueueing input and cancels it if input is rejected. Correlated boundaries
inside DEC 2026 share the bounded graphics marker journal, preserving their
text offsets before capture; their original receipt timestamps still determine
duration. Only a matching completion requests a semantic owner wake, including
when paint wakes are disabled for a hidden window.

`get_state.features.command_correlation` advertises the server version.
Strict clients preflight that feature before submitting `require_correlation`;
the server also rejects unsupported pane/integration/input combinations before
PTY writes. Legacy integrations keep the generation-based fallback. Editor
bindings already claimed by the owner disable the new capability. Integration
support assumes the shell is accepting ordinary command input, as the existing
control method does; it does not make arbitrary foreground programs into
shells. Queued foreground reads can consume later submissions: capability
advertisement does not reserve the input stream, and a timeout leaves the
command's execution uncertain.

The UI server caps admission at eight peers. Request inactivity is 30 seconds;
once a frame starts, its newline has an absolute five-second deadline that
slow-drip bytes cannot reset. Every response/event write has five seconds,
UI-dispatched replies have 610 seconds to accommodate the 600-second
`run_command` maximum, and subscribers get a bounded keepalive every 20
seconds. Registry/presence walks stop after 1,024 directory entries, JSON is
bounded during serialization, NDJSON readers preserve a scan offset, and UI
collection/grid/screen/key limits are checked before duplicate allocation or
enumeration.

Registry and presence records name their owner by pid *and* by that process's
OS-reported start time, so a pid the system later hands to an unrelated program
cannot keep a dead server advertised or a dead window's accent claimed. A
record without that token (an older build, an OS that cannot report one) keeps
the historical bare-pid answer rather than being pruned on suspicion. Records
are named on disk by their owner's pid, so pruning re-reads a file before
deleting it and does nothing unless it is still the record that was judged.
Otherwise the recycled pid's *new* owner, already registered at that path,
would lose an entry it can never rewrite, since a server registers once at
startup and never heartbeats. On Linux the
token is boot-relative while the fallback base directory can outlive a reboot;
that mismatch can only keep a leftover record, never delete a live one.

The discovery registry reserves a `kind` field — `"gui"` today — as the
forward-compat seam for the optional `kettle-muxd` session daemon (see
[MUX-SERVER-DESIGN.md](MUX-SERVER-DESIGN.md)): when `kettle-muxd` lands it can
re-host the same server side as `kind = "muxd"` without breaking any client.

App-owned modal input stays distinct from pane input. `send_keys` encodes keys
through the active terminal modes and writes them to the PTY;
`dispatch_ui_key` accepts a bounded, pre-parsed batch only while a supported
Kettle modal is open and never enters the PTY path. `ui_geometry` exposes the
search bar's rectangles, focused control, modes, status, target pane, and
truncation flag; its Search object deliberately omits the query and matched
terminal text.

The search bar owns the keyboard but not the pointer. It is a reserved lane
below the grid, so `App::any_modal_open` (keyboard, file drops,
focus-follows-mouse) includes it while `App::pointer_modal_open` (the mouse
arms and the cursor icon) does not; both derive from one
`non_search_modal` list so they cannot drift on anything else
(`modal_owns_pointer` answers `pointer_modal_open` for code that has only the
window). Chrome under a pointer modal takes no press, so it shows no hover:
`chrome_pointer` is `None` then, and `hover_tab_bar` clears the tab, `✕`,
button and window-control hover, with the hand cursor and tooltips they drive,
on the first frame after a modal opens. Shipped titlebars omit a separate
Settings gear (the strip press/release and hover helpers keep the gear slot
dormant unless a strip populates `settings_rect`). The pure
`search_pointer_route` decides each pointer event by geometry: a press inside
the lane goes to the bar's controls, a press above it is ordinary grid input,
and motion or release follow whichever gesture is live (an editor drag keeps
the bar). The native winit arms and the `send_mouse` control arms consult the
same helper. Because the grid is clickable, an open bar follows pane focus.
`note_focus_change` calls `retarget_search_to_focus`, which moves the query and
its toggles to the newly focused pane and scans that pane afresh without
toggling the lane. The old pane gets its remembered query and, with no result
focused, its pre-search viewport back. Reserving the lane shrinks the panes
above it, and a pane whose cursor sits above the new bottom loses only blank
lines. `WindowState::search_lane_pushed` adds up, per pane, the rows each
resize while the lane is open pushes off its primary screen into history,
starting with the lane's own (`Terminal::history_rows_pushed_by_last_resize`,
counted under the terminal lock). Closing the lane grows each pane with
`Terminal::try_resize_geometry_pulling_history`, taking back only those rows,
so lines above the lane stay put. A focused result's pane takes back no more
than it is scrolled up, keeping its first visible row. The right-click menu is
the one modal allowed to coexist with the bar; keys go to the menu while it is
up because its arm precedes search in the key handler.
The bar's AccessKit `Search` region has one polite `Status`
(`search_status_nodes`): the match count, then the search's own status when
the bar paints one (Wrapped, Invalid pattern), over both painted rects. Match
and No matches are left to the count, and a bar that shows neither has no
status node, so the live region always has a name.

Modal text fields and search share `kettle-ui::text_editor::TextEditor`: one
bounded UTF-8 string, a caret and an optional selection anchor on extended
grapheme boundaries, undo/redo, and a horizontal display-column offset. Title
(window, tab, pane and group), command, SSH, layout, theme and Settings path
fields use it. Left/Right, Home/End and Shift selection work in every field;
Option on macOS and Ctrl elsewhere move or delete words. The platform's
select-all, cut, copy and paste shortcuts use the existing clipboard. A failed
clipboard write keeps a cut selection. Inputs share search's 4 KiB byte ceiling
and single-line normalization; over-limit replacements leave the text intact.
Title editing refuses initial values over this limit, preserving oversized
restored titles instead of opening an empty editor.

`kettle-render::text_field` shapes modal editor projections with search's
shaping and grapheme-cluster helpers. Selection spans, caret positions,
horizontal scrolling and pointer stops all come from that shaped buffer.
Prefix and hint text have separate clipped slots of at most 30% of the field
each outside pickers. Picker headers keep the complete right-aligned key hint
only when it fits beside the query; otherwise they drop it. An empty query's
placeholder (`text_field_placeholder`) comes first: the hint is also dropped
while only that lets the placeholder fit whole, and the placeholder is left
out, never cut, when it does not fit alone. Other fields drop
hint segments before truncating the final segment with an ellipsis. Settings computes the inline
value slot from the same column budgets and scrolling layout as its row painter.
The UI projects IME preedit over the selected range or at the caret, retains
the suffix, and commits through the same editor. IME candidate placement shapes
the exact same projection, including preedit, rather than estimating text widths.
Native and control pointer routes both place the caret and extend drag selections
from those shaped stops. A pointer press ends composition before mapping into
committed text. `text_field_press_rect` says where a press reaches a field (a
picker's whole header, else the slot between prefix and hint), and the cursor
shows the I-beam over that same rect, as it does over open Settings' search box
and the find bar's editor.

The SSH launcher's rows come from one model, `SshRow` in
`kettle-ui::app::pickers`. A host whose name or alias equals the trimmed query
(ignoring ASCII case) comes first; otherwise a valid typed target comes first as
a Connect row, and an invalid one shows only a refusal row with the fuzzy
matches hidden. The fuzzy matches follow: configured `ssh-host` entries, then
the `Host` aliases of `~/.ssh/config`. Painting, keys, Tab, Enter, the pointer and AccessKit all read
that list, and `ssh_picker_hint` is the one key-hint builder. `kettle-config`'s
`ssh_config` module owns the parser, the path (`HOME`, or `USERPROFILE` on
Windows) and the reader, which opens the file through
`kettle_state::open_trusted_file_read_following_leaf` like the main config and
reads at most 256 KiB. The launcher reads it only on open and only with
`ssh-config-hosts` on, into window state that the next open replaces; the list
is never persisted or logged. A connected alias does reach the pane's argv,
and so the session file and titles, as a typed target does. Every launcher
spawn is `ssh -t -- <target>` from `mux::ssh_tab_argv`, which refuses a target
that `is_valid_ssh_target` rejects.

At most one action row ends that list: `SaveTyped` for a valid target no
configured name or target equals, or `Remove` when row 0 is the configured
host the query names. `SshRow::is_action` keeps them out of everything but a
deliberate Down or a press on the row: the Up wrap, the clamp after the list
shrinks, and the wheel limit in `apply_picker_pointer` all skip them, and a
hover only lights them (`PickerView::prelight`, painted as
`ContextMenuRow::prelit`) without selecting them. Save opens the title editor with
`TitleEditScope::SaveSshHost` and `TitleEditTarget::SshHost`, which no pane
exit makes stale. Remove and a Save over an existing name go through
`ConfirmAction::RemoveSshHost` and `ReplaceSshHost`, Cancel first. The
writes are `kettle_config::ssh_config::upsert_ssh_host` and
`remove_ssh_host`, built on the same `ConfigEdit` as the other config
writers. The upsert takes a `HostExpect` (absent, or a specific old target)
and checks it against the file as read under the lock, so a hand edit the
in-memory list has not reloaded yet is refused as `WouldBlock` rather than
overwritten. `submit_ssh_host_name` and `confirm_ssh_host_change` hold that
flow without the event loop, so tests drive it: on success `cfg.ssh_hosts`
changes in place and the launcher reopens with `ws.ssh_status`, which the
hint lane paints and the picker's accessibility projection announces as a
polite `Status` node over that lane; a failure keeps the name editor, or
reopens the launcher on what was typed with a "not saved" or "not removed"
status. Each window records the hosts its launcher shows
(`ws.ssh_hosts_shown`), and `sync_ssh_hosts`, run for every window on a
reload and after a write, sends a launcher whose list changed back to row 0,
so a selection cannot slide onto the action row. Failures are logged by
`ErrorKind` only.

Transient popups share one outside-press dispatch and consume the dismissing
click: context menus, the command palette, theme/layout pickers, SSH, title
editing and quick-select hints. The command palette and theme, layout and SSH
pickers share one top-centred rounded card below the top chrome. Its query header
and results use one geometry for paint, pointer input, control diagnostics,
AccessKit bounds and the IME caret. The fuzzy matcher scores each label by its
best alignment, and while any row matches strongly (each scattered piece of
the query starts a word, or a query of four or more characters runs
contiguously, as `screen` does in `fullscreen`) the palette leaves
out rows the query only lies scattered through. Command labels accent the
characters of the alignment that ranked the row; English alias matches in
Spanish have no accent unless the displayed label also matches. The whole card counts
as inside. A pointer that moves over a row selects it (`picker_hover`), the
quick-pick rule of editors: `PickerView::pointer_seen` is the pointer position
the picker last saw, set when it opens, on each of its keys
(`note_picker_keys`) and on each wheel step, so rows that scroll or change
under a still pointer are never selected and the keyboard's selection holds
until the pointer really moves. A row a hover may not select is lit instead.
The keyboard previews the theme it selects at once; a theme the pointer
selects previews once the pointer has rested on its row 150 ms
(`PickerView::pointer_preview`, which `theme_preview_change` waits for and
`about_to_wait_inner` wakes for), so a sweep across the list does not flash
themes. Each motion within the row starts the wait again, and leaving the
row or the window (`picker_pointer_left`) drops it until the pointer rests on
a row or a key previews. A click runs the row as
Enter does. Any pointer press cancels a keyboard-only hint. Settings closes
on a press outside its panel; an active path editor or keybinding capture instead
cancels only that capture on a press outside its focused row. Confirmation dialogs
keep their question and consume outside presses. The search lane and vi mode keep
their existing pointer behavior because they are not transient popups.

The pickers, Settings and title editing are modal `Dialog` nodes in the
accessibility tree, as the confirmation's `AlertDialog` is: each owns the
keyboard and the pointer while open. A node with a selected state never acts
on a `Click`: AccessKit's adapters turn selecting a selectable item (macOS
`setAccessibilitySelected:` and `AXPick`, AT-SPI `Selection.SelectChild`,
`DeselectChild` and `DeselectSelectedChild`, UIA `SelectionItem`, which needs
no Click support) into the same `Click` a press sends, with nothing to tell
them apart. Every enabled picker option has Focus and Click, and both only
highlight it, as the arrow keys do; the theme picker previews it as they do,
at once, since the selection takes the keyboard's bookkeeping
(`select_accessible_picker_option` calls `note_picker_keys`), so a hover
preview the pointer left pending never holds it back. The picker acts on its highlighted result only from
its Choose button ("Choose Split right"), a `Button` with no selected state
beside the list, bound to that result and painted nowhere, as a zero-width
line at the row's end: its Click gives the picker its own Enter
(`press_picker_enter`), as `picker_pointer` does for a click on the row, so
the SSH launcher's Save and Remove still open their own steps. Settings
follows the same rule: Focus and Click on a row only select it, and the
selected row's Change button (bound to the row's category and label, over its
painted control) changes it through `settings_adjust` as a left-click on the
row does, beside
the Reset button.
`accessibility_picker_request` maps a request to the value the picker's
selection holds (a command for the palette, a row elsewhere). Each
quick-select label that still matches what has been typed has a press too,
which runs `act_hint` without Shift, as typing the label does; labels have no
selected state. A dimmed label and a disabled placeholder have no press.
The hovered link's `Link` node has a press too, which opens the link under
the pointer through `open_pane_link`, as the click its status names does.

A node a screen reader can act on is bound to its target, not to its place:
its AccessKit id is a hash of the target (`accessibility_bound_id`), above
every modal kind's ids. A picker option's id comes from what it acts on, as
its builder names it in `ContextMenuRow::a11y_key` (the command, the layout,
the theme, the SSH row's kind and host or target), else from its whole name,
and how many options above it share that (`accessibility_picker_option_ids`).
It is bound before the label is fitted to the panel, so two long names that fit
to one painted label stay two results, and the option and its Choose button
are named with the whole name (`ContextMenuRow::a11y_name`). A
quick-select label's from its label, pane, cell and text (a card's cell, never
its nonce) and whether its quick select is for previews
(`bind_hint_accessibility` gives the window's labels these ids), and
the hovered link's from its status target and painted bounds. Adapters queue
requests against the tree they last received, so a request that arrives after
the view changed names a node the current view does not hold and is dropped,
where a place-based id would act on whatever took that place. The
accessibility key hashes what each bound id is made from (a picker row's
`a11y_key` and `a11y_name` through `hash_accessible_menu_rows`, each
quick-select label's bound id, the link status's target and bounds, a Settings
row's category and label), so a change that only rebinds a node, such as a
reload that moves an SSH host to another target, still republishes the tree.
Opening still
goes through `open_pane_link` and the picker's own Enter, with their checks.

The context menu retains its platform convention: left/middle presses outside
it, including in the terminal, dismiss and consume; an outside right press
dismisses and follows the ordinary right-click route to relocate/reopen the menu.
Changing OS windows dismisses the menu on focus loss and lets the new window
handle its own click. Other transient popups do not pass a dismissing click into
terminal selection, mouse reporting, pane focus or window chrome. Native and
control presses enter the same dispatcher; dismissal also ends composition and
editor dragging, and title dismissal schedules the chrome/PTY geometry resize.

Pane-bound bytes never block the App thread. Each pane owns two bounded input
lanes: user input (keys, mouse, focus, paste, Lua, legacy remote commands, and
control requests) and higher-priority terminal protocol replies. Both lanes
have 64-message channels and independent byte budgets; the worker advances a
message in at most 8 KiB writes and takes the next message only when the
current one is complete, so a reply never lands inside a paste. After each
message it prefers the other lane, so neither starves.
The enqueue boundary returns `PaneInputResult::{Queued, ReadOnly,
Backpressured, Oversize, Failed}`. GUI callers provide throttled visible
feedback for transient/size failures, read-only remains visible in pane chrome,
and a failed worker is sticky and closes the pane. Control RPCs preserve the
distinction as `read_only`, `busy`, `bad_params`, and `internal` errors. A
local terminal paste over `paste-max-bytes` (64 MiB default, up to 256 MiB) is
rejected before wrapping or fan-out; it is never silently shortened.

Terminal events reach the App through one bounded queue per pane, 1,024 deep,
which holds only replies to the program's queries. State events (bell, title,
cursor blinking, exit) are latched in `LatchedEvents`, the newest kept, and
taken when the App drains the pane; a reply that finds the queue full is
dropped until it drains. OSC 52 clipboard stores and loads instead use a
bounded ordered journal, drained by `take_clipboard_events`. Stores for the
same target coalesce only after the last load: every load is a read barrier,
even across clipboard targets that may alias. The journal allows 1,024 loads,
2,050 entries and 2 MiB of store text, with each store capped at 1 MiB.
Excess loads are refused; evicting an old store also drops reads that depend
on it, through the next store to that target, so they cannot observe unrelated
clipboard contents. Nothing a program prints can close its pane.

Reply loss is sticky, including OSC 52 loads refused by the clipboard journal
or removed with an evicted store. Headless exec checks this state so it cannot
report successful reply delivery after either bounded path loses a query.

## In-process multi-window

On macOS, `macos-titlebar-style = tabs` creates decorated windows with a
transparent titlebar, hidden native title and full-size content view. AppKit
retains traffic lights, shadow and rounded window mask. The top strip owns the
titlebar pixels, painting the same opaque chrome behind the controls and tabs.
`app::titlebar` queries AppKit's titlebar height and traffic-light frames, with
28 pt and 78 pt fallbacks, scaled to physical pixels. Fullscreen retains the
top band without the traffic-light inset. One tab remains visible and stands
for the title: its body is not a title-bar control, so AppKit drags the
window from it, and a second press within the double-click interval runs
`AppleActionOnDoubleClick` there too. Empty strip space starts a native window
drag; a double-click uses `AppleActionOnDoubleClick`, defaulting to zoom. Tabs
retain their separate reorder/tear-off/re-dock gestures.

`app::chrome::titlebar_tab_layout` lays out the macOS title bar strip, while
`linux_two_row_tab_geometry_in` handles multi-tab GNOME headers. On macOS,
tabs sit centered horizontally around the window midline inside symmetric end
reserves of `left_inset.max(controls_w)` plus a 24 pt drag lane
(`TITLEBAR_DRAG_LANE_SIDE`) on each side. Settings lives in the new-tab menu. When a window
narrows past what symmetric reserves can fit at `tab-min-width`, the right end
fixes to `+ ▾` plus the drag lane and the tab lane uses the full available
middle span; below `tab-min-width`, weighted `scroll-tabbar` overflow keeps
whole tabs at the minimum between `‹` and `›`, and each side drag lane narrows
toward `TITLEBAR_DRAG_LANE_SIDE_FLOOR` (8 pt) before a tab narrows. `titlebar_tab_room`
is the least room the tabs need at the minimum (all of them while they fit, one
between both arrows once they overflow). The window's
`TitlebarStrip` (a `Cell` on `WindowState`, so every `tab_bar` reads and
updates one strip) keeps the first tab shown: the arrows, the wheel and
horizontal swipes scroll it without touching the selection, and a change of
active tab, tab count, slots or strip width since the last layout (a held
one included), or `reveal_active_tab` (Go to Tab, any resize, a scale
change), scrolls just far enough to show the active tab. A close with the pointer records a
`HeldTabs` from the strip as laid out for the press; while the pointer stays
in the band, layouts keep that width and first tab so the next close button
lands under the pointer. Any other tab count or strip width, a new tab, any
other close, a resize, a scale change, scrolling or the pointer leaving ends
the hold, and the layout that lets it go asks for a frame. A window move or
the pointer leaving forgets a title-bar press, so a press after dragging the
window is never taken for a double-click. Plain strips keep
`tab_strip_layout`.

Solid tab/status chrome derives from `theme.background` (24% darker for dark
backgrounds, 6% for light ones); wallpaper modes still resolve through
`chrome-background`. Horizontal inactive separators and rounded hover/pressed
fills derive from strip and foreground with a 1.5:1 floor. Chrome text has
three roles in `chrome::Colors`: primary (`text`, at least 4.5:1), secondary
(`secondary`) and muted (`muted`: the foreground mixed 55% toward the
background, lifted back to 4.5:1). Secondary text moves the foreground toward
the background only until it reaches 7:1 (WCAG AAA), never below 4.5:1 and
never clearer than the foreground itself, so a theme whose own text is under
7:1 shows it undimmed. Inactive top and bottom tab titles, the resting close
glyph on those tabs and enabled menu shortcut, type and check hints are
secondary; a disabled menu row's hint stays muted, and a hovered close glyph
is primary on its chip. When `Overlay::window_focused` is false, tab text and
controls, secondary text included, dim to a 3:1 floor and the active accent
becomes a neutral line; a focused window keeps each role's own floor. The
existing focus-event redraw and retained text-area damage keys repaint both
transitions. The tab close glyph draws at 1.5 times the tab text
(`TAB_CLOSE_GLYPH_SCALE`; `✕` in side bars, `×` elsewhere), and `+`, `▾` and
GNOME's `≡` at 2 times (`TAB_CONTROL_GLYPH_SCALE`).
`tab_strip::control_glyph_metrics` caps each em at 90% of its button's shorter
side and its line at the button's height, so a glyph stays centred and
unclipped; click targets do not change.
`app::chrome::horizontal_new_tab_controls` keeps the plain strip's geometry.
The macOS titlebar instead joins `+` and a 28 pt dropdown with an internal
divider and shared hover fill at the trailing edge of the strip, leaving
Settings, the command palette, Shortcuts, Help, and About directly accessible
in that dropdown (`MenuOrigin::NewTab { compact: false }`).
A tear-off measures its grip into the destination window's centered lone tab
and clamps the grab offset inside that tab.
The menu owns its origin through shell-discovery replacement and submenu
navigation, supplies the accessible name and expanded/pressed state, and
clears with the menu. The AccessKit tab list holds only the tabs; the
strip's own buttons (New tab, the new-tab menu, and in the GNOME
header Find, the main menu and the window buttons) sit beside it in a
`Toolbar` named "Tab bar controls" (`tab_strip_roots`), and each container's
children follow the strip's screen order.
On macOS the dropdown uses the ComboBox role, mapped to AXPopUpButton, and a
toggled value for open state because this adapter drops HasPopup/expanded.
While the menu is open, only its popup remains in the strip's accessibility
tree; pressing it dismisses the menu. Compact-control glyph contrast uses the
same opaque background as the shared hover and open-menu fills.
Titlebar height
is at least 28 pt. These physical rectangles flow through `TabBar` to painting,
clicks, AccessKit and `ui_geometry`; content offsets and IME follow the same
band height. Tooltips use translated action names and the live keymap shortcut,
with shaped natural chrome metrics and window-clamped placement. Shortcut-hint
lanes and shaping both use natural chrome advance, independent of terminal
`cell-width`, including fixed-height macOS titlebar fitting.

`native`, non-top tabs and disabled tabs keep the separate AppKit caption and
content view below it. Borderless windows retain their sharp-alpha fallback.
Config reload synchronizes the native style before laying out the content.
Winit applies blur without frame subviews; Reduce Transparency makes the
window opaque. Native material synchronization preserves the full-size style's
transparent titlebar instead of restoring an opaque AppKit caption.

Windows applies the same raised surface and a contrast-checked text color
through DWM while requesting its system backdrop. Linux probes the live
Wayland registry before enabling Winit's KWin blur path. X11 and Wayland
compositors without that protocol keep the configured opacity without blur,
as Windows does without its backdrop; Kettle's 99% Linux default keeps text
readable until a user lowers it. The live window and an offscreen capture draw
the same scene pass over a transparent clear, so no live-only layer changes
the configured alpha. Settings replaces the Window blur description
with an unavailable note once the probe has answered, and drops the footer's
blur hint on the Window blur and Background opacity rows, in the projection
that paint, hit tests and accessibility share.

The shared tab band supplies painting, pointer hit tests, accessibility, ctl
geometry, IME placement, docking and tear-off placement. Content and status
bands reserve its height once; the traffic-light inset restricts tab and dock
geometry without shifting terminal columns. Tab text fits within the fixed
band even at large terminal font zoom. Title-editor shaping, measurement,
scrolling and pointer slots use the same band scale. Startup initializes this
policy before exact-grid sizing or spawning a pane, using the display scale
until native measurements exist. Recording notices travel separately from
configurable title substitutions and take priority when fitting a label.
The native style retains its previous content origin below AppKit's caption.

The generated application icon uses the historical, font-independent `>_`
mark on every platform. Dark appearance uses a TokyoNight blue system-masked
field, an inset dark face, and a blue mark; light appearance swaps those two
colors exactly. The inset is 24 px in the 256 px macOS rendition and its 24 px
radius follows the system mask instead of competing with it. Icon Composer
owns the adaptive outer mask and lighting. Linux and Windows retain compatible
pre-rounded assets; their live Windows/X11 icon switches with the active theme.
macOS never decodes that icon: an AppKit window has no icon of its own, and
winit's macOS backend drops whatever it is given.
The 16 px raster uses a thicker optical-size version of the same two strokes.
Xcode's asset compiler emits `Assets.car`, the `CFBundleIconName`
metadata, and a loose previous-release `.icns` for the macOS 11 deployment
target. Finder, the closed and running Dock item, and the app switcher therefore
resolve the same adaptive asset.
The native visual result remains a release gate rather than something inferred
from SVG source or a Linux generator test.

Every kettle window lives in one process. `App` holds
`windows: BTreeMap<u64, WindowState>`
(`crates/kettle-ui/src/window_state.rs`) — every per-window field (the
winit window, its renderer, its `Mux` tab/split tree, input + overlay
state) lives in `WindowState`, while `App` keeps the process globals
(config, event-loop proxy, ctl server, Lua VM).

Both window constructors measure the font before creating the window
(`StartupFonts` in `kettle-render`) and size a fresh window through one rule
(`startup_surface` in `app.rs`). An explicit `window-width`/`window-height`
opens at exactly that grid. An unset axis keeps the 160×45 default grid's pixel
size, converted with a baseline cell in **logical** pixels
(`startup_inner_size`) so HiDPI gets the same grid. The cell is 8×16 px at
macOS's 13 px default font and scales with the 14 px default elsewhere
(`startup_geometry_cell`), so the larger font keeps the grid. With neither set,
the default grid is fitted to the
primary monitor, or the largest one on Wayland, at 90 % × 85 %
(`default_startup_inner_size`), so a fresh window on a 1080p monitor clears the
~144 columns agent TUIs want without becoming a screen-wide canvas on an
ultrawide. On a 1366 px wide laptop the fit leaves 154 columns at macOS's
13 px font but 143 at the 14 px default elsewhere, which needs the window
maximized (159 columns). At 1280 logical px, 14 px gives 134 columns fresh
and 149 maximized. The restore
planner's fallback surface for a saved window without geometry is the same rule
in physical pixels. Restored geometry and explicit new-window geometry are
applied after these attributes and still win.

Wayland constructors request the first redraw instead of presenting inline.
Winit paints its decoration subsurfaces before `RedrawRequested`; committing
the main buffer earlier lets the compositor clip those decorations out of the
initial geometry, shrinking the grid at startup and on each tear-off. Other
backends retain their immediate first paint and visibility policy.

The first window's fonts load while the event loop starts. `run_with` starts
the `kettle-font-preload` thread (`font_preload.rs`) before it builds the event
loop. The thread enumerates the system fonts, loads the bundled face and
resolves the text-presentation face (`PreparedFonts` in `kettle-render`), none
of which needs a display. While it waits for the config, it shapes the cell
probe in the compiled-in family, so cosmic-text's matches and faces for it are
loaded; once the config arrives, it does the same for the configured family if
that differs. Bold is not warmed: the first styled cell loads the bundled bold
faces, which clears cosmic-text's match cache. On macOS the thread raises
itself to the user-initiated QoS class: a thread spawned from the main thread
starts at a lower class, and joining it does not raise it. The first window
joins the thread and only measures the cell at the monitor's scale. If the thread could
not start, the first window loads the fonts itself, as every later window does.
A renderer given fonts measured for another scale or size measures them again
(`StartupFonts::remeasure`) instead of enumerating the system fonts a second
time.

Window 1's Vulkan instance is created the same way where Vulkan is its first
GPU attempt: on Linux and FreeBSD (where wgpu has Vulkan), with the default
backend order or `gpu-backend = vulkan`, no GPU pin and an Auto power
preference (`early_vulkan_instance_applies_for`). Once the config and its
command-line overrides are read, `run_with` starts `EarlyGpuInstance` on the
`kettle-gpu-init` thread with the event loop's display handle, the instance
that attempt would create itself. Window 1's renderer joins it inside the
hung-driver watchdog. Only its first Vulkan attempt uses it; every other
attempt, and every later Vulkan attempt, creates its own. If the thread could
not start (or, where panics unwind, panicked), the attempt creates the instance
itself. The thread hands the instance over through a rendezvous, so one nobody
took, such as when startup fails before window 1's renderer, is destroyed by
that thread; its owner waits for that up to two seconds and otherwise leaves the
thread to finish. `gpu-backend = gl`, a pin, macOS and Windows never start it,
so they never load the Vulkan driver early.

On macOS, an eligible first pane starts after `App` construction and before
`run_app`, while AppKit finishes launching. The order is font preload,
event-loop build, application setup, display read and font measurement,
first pane, AppKit launch completion, window, then GPU. A pure `startup_plan`
decides whether the launch may restore and preserves the command/directory
override before spawning consumes it. An override suppresses restoration,
including named-layout writes. Without an override, session restore, layouts
and tab handoffs use the resumed path. Pre-launch also requires Normal or
Hidden state, no configured position, a surface that fits the monitor, and
agreement between the primary NSScreen scale and `mainScreen`'s scale.
Linux keeps the resumed path. Later windows keep their existing construction
path. A rejected monitor fit retains the font system for measurement at the
resumed monitor's scale. Window or renderer creation failures hang up the
children through their owned handles.

PTY output before `run_app` parses into the existing grid. The waker sends
through winit's proxy, which queues the wake until after `Resumed`; the bounded
terminal event queue and existing recorder backpressure still apply. The
pre-launch pane supplies the window's exact surface and measured fonts.
`resumed_inner` skips its session load, font measurement and spawn, compares
the startup monitor, and warns if it changed. `display_read`, `path=pre_launch`,
optional `monitor_match`, and `fonts_wait_ms` extend the startup diagnostics.

A separate opt-in `kettle::pty_geometry=info` diagnostic observes the first
Unix PTY immediately after creation, before child spawn or any correction.
The recording clock starts before openpty; the creation timestamp and initial
read follow openpty before command setup. It retains at most 64 resize attempts, including no-ops and failures, and
reads final native geometry after a three-second recording deadline. The UI
merges that deadline into its existing wait schedule, including for hidden
windows; it starts no observer thread. Early teardown emits an incomplete
record. One provisional `native_pty_v1` JSON line after `native_pty=` contains
version, clock, process/pane
linkage, timestamps, geometries, fixed outcomes/reasons and numeric errors.
It contains no command, directory, environment, title or terminal data.
The harness joins decimal-string application PID and focused pane ID, then
checks the wrapper session ID against the native child PID. The child
observation belongs to the harness. A no-call no-op has signal_sent=false; a
native call has unknown signal delivery. Strict startup checks join this data and
verify coverage through its two-second interval; complete recording alone
is not evidence of correct geometry. This diagnostic remains off in ordinary
launches and performance measurements until observer cost is checked.

Startup marks its phases in `startup_trace` (`kettle-ui`): `main`, `run_with`,
the built event loop, the loaded config, the built `App`, the font thread's
enumerated and ready fonts, `Resumed`, the start and end of the first window's
wait for the font thread and cell measurement, including its own full font load
without a thread, the first pane's spawn, the created window, the ready GPU,
the reveal and the first frame.
The two font-thread phases print `thread=fonts`. Each mark is one atomic
store of the raw monotonic clock, the first time only: `CLOCK_UPTIME_RAW` on
macOS, the clock the macOS standing harness uses, and `CLOCK_MONOTONIC` on
Linux. The first frame is the first one the window startup created presents,
not one that timed out or found the window occluded, and not a restored
secondary window's. The stamps print once, in the order they happened, under
the `kettle::startup` log target, so `RUST_LOG=warn,kettle::startup=info` shows
them without turning on anything else. They print at that first frame; a window
that starts hidden prints them at the end of its startup, without a first
frame, and a startup that exits before any frame prints how far it got.

A no-argument GUI launch first uses the private activation endpoint under the
per-user runtime/state directory. One advisory lock elects a primary. The
endpoint accepts versioned `open_window`, `focus_or_open`, and
`toggle_quick_terminal` requests capped at 8 KiB. A quick-terminal toggle
may carry a Wayland activation token of up to 4,096 bytes. The endpoint
verifies same-user peers, while the connecting secondary authenticates the
primary before sending its launch identity. Accepted clients run in independent
workers (at most 16), and every frame read/write has a five-second deadline, so
one incomplete or unread connection cannot serialize later launches. A
capacity-32 handoff reaches the winit thread, and
the secondary exits only after that thread confirms OS-window creation. Because
the window opens before the response is written, delivery is at-least-once and
every request carries a per-launch idempotency key: the primary remembers what
it did for that key (bounded, expiring) and answers a retry from the record, so
a response lost to a slow cold start cannot open a second window for one click.
A retry that arrives while the first attempt is still in the handler waits for
its outcome instead of racing it. The wait is shorter than one frame deadline,
because the requester's read deadline started earlier and an answer after that
deadline would be written to nobody. A busy,
incompatible, timed-out, or failed request falls back to a separate process so
a launcher click is never discarded. User-supplied arguments bypass activation;
`--new-process` provides a discoverable isolation escape hatch for an otherwise
default launch. Dev-record builds also compare a bounded path fingerprint and
raw-input policy before joining, preventing recording-policy drift without
putting a user path on the wire.

Each build, named by its source hash, elects its own primary under its own lock
and endpoint, so after an update the first launch of the new build becomes its
primary while the old one keeps its windows. A new primary removes the
activation files of builds whose lock is free, and while another build's
primary is alive it leaves shared per-user state to it: the restorable session,
pending remote commands, and older agent files.

On macOS, the delegate's reopen event reads the captured bundle's current
version off the UI thread. NSWorkspace creates a new instance of the newer
on-disk bundle without substituting a running app. Its internal
`--reopen` request uses the same election, identity and idempotency rules, but
focuses an existing window before opening one. A single in-flight lookup or
launch coalesces repeated Dock events. Old windows and PTYs remain alive.

- **Take-out/put-back dispatch** — the `ApplicationHandler` entry points
  remove the addressed window from the map, run the inner handlers with
  disjoint `&mut App` + `&mut WindowState` borrows, then reinsert it.
  Window closes route through a single funnel
  (`pending_window_closes: BTreeSet<window id>` →
  `finish_window_dispatch`). A request can be consumed only by the window id
  that produced it, including when ctl dispatch temporarily checks out a
  mapped sibling. The funnel exits the event loop only when no windows remain.
- **One GPU context** — the wgpu `GpuContext { instance, adapter,
  device, queue }` is created with window 1 and shared; each subsequent
  window gets its own surface via `Renderer::new_with_gpu` (synchronous —
  no adapter request, no watchdog needed). Live windows, `--gpu-info`,
  screenshots, offscreen tests, detection, and recovery share one adapter
  policy. A config-pinned GPU (`gpu-vendor-id` /
  `-device-id` / `-name`, set via Settings → Graphics) wins; `gpu-backend`
  applies with or without that physical pin. Auto backend order is deterministic
  (DX12 first on Windows, Metal on macOS, Vulkan elsewhere), and unavailable
  explicit backends log an observable fallback to native order. The common
  unpinned Auto path enables and probes one backend at a time, so successful
  Windows DX12 startup does not initialize the Vulkan ICD. Pins and explicit
  low/high preference use one cross-backend enumeration; low/high ranks the
  physical GPU before backend and preserves the platform-preferred adapter for
  equal-class ties. Live instances retain winit's event-loop-owned
  `OwnedDisplayHandle` so the GLES fallback can present under Wayland without
  keeping window 1 alive. An absent pin
  (eGPU unplugged, driver swap) falls through to the power policy, so a stale
  portable config never prevents startup. Because the device/surface graph
  can't hot-swap and every window shares the one adapter, GPU changes apply on
  the next launch (the settings panel shows a "restart to apply" hint).
  Device creation retains the adapter's full 2D texture dimension for large
  high-DPI surfaces but clamps every other WebGPU default to the adapter's
  advertised limit. That common policy covers live windows, screenshots,
  offscreen checks, and renderer tests. It permits graphics-only virtual GLES
  adapters that advertise zero compute workgroups without inflating Kettle's
  resource envelope to every hardware maximum; Kettle has no compute pipeline.
  Every instance leaves out wgpu's `VALIDATION_INDIRECT_CALL`, so no device
  builds its two indirect-argument validation compute pipelines; Kettle issues
  no indirect draw or dispatch, and
  `crates/kettle-test-support/tests/gpu_indirect_calls.rs` fails if one
  appears. A renderer that creates its device (window 1, the first renderer a
  GPU recovery rebuilds on a new device, and test-only headless renderers)
  compiles the outline, first rounded-surface,
  presentation, starfield and glyph pipelines on worker threads with clones of
  that device while it builds the text renderers and shared pipelines, and
  joins each where it used to build it. The glyph pipeline only compiles
  there: its budgeted atlases and buffers are still made after the image
  layers, so the graphics budget is charged in the same order. Their errors
  reach the device's uncaptured-error handler. A renderer built on an
  existing device (windows 2..N, recovery's surface repairs and its other
  windows) builds every pipeline on the calling thread as before, since
  wgpu's error scopes are per thread and a caller may hold one; so does GL,
  whose device calls all wait on one context lock.
  A fatal wgpu error latches one bounded in-memory `GpuFault`; the event loop
  then rebuilds every renderer on a pure settle/backoff state machine
  (same physical GPU through an alternate backend → surface-preferred GPU →
  another physical hardware GPU → software) without dropping PTYs.
  Driver callbacks never perform filesystem I/O. The event-loop thread writes
  capped, rotated, terminal-content-free JSONL incident records under the
  per-user cache. Surface acquisition treats both `Success` and `Suboptimal`
  outcomes as renderable; a suboptimal frame is submitted and presented before
  the surface is reconfigured for the next acquisition. Rendering is a UI
  transaction: `Renderer::render_frame*` returns `Presented`, `RetryLater`,
  `Occluded`, or `SurfaceLost`, and the normal `kettle-ui` render path commits
  output-generation counters, the paint timestamp, and flood-pacing state only
  for `Presented`. Candidate output-generation maps are recycled and swapped on
  commit, so this correctness boundary adds no steady-state per-frame
  allocation. Visible startup windows are a lifecycle exception: they are
  revealed immediately after renderer initialization, before the first redraw.
  Genuine device loss is the other deliberate exception: the redraw guard
  snapshots output generations without presentation so a streaming PTY cannot
  spin while the GPU renderers are being recovered. Paint scheduling uses the
  same occluded/minimized/explicitly-invisible predicate as animation and retry
  scheduling, retains terminal damage while hidden, and repaints on restore.
  Transport wakeups are a separate concern: an opt-in recorder or Lua output
  sidechannel keeps them enabled so its bounded queue can drain, but those
  event-loop wakes do not authorize a hidden-window paint.
  Device loss stops and rebuilds only the windows on the GPU: a CPU window
  beside them, kept after another window's presenter fell back to the shared
  device, keeps presenting through the loss and any failed rebuild, and a lost
  device that no window draws on is dropped, leaving the process CPU-only.
  Before releasing a failed device, every GPU window retains a CPU-only
  recovery snapshot of its live font family/size, cell scaling, and any queued
  screenshot completion. The snapshot survives failed adapter escalations; an
  all-or-nothing successful rebuild reapplies it at the window's current
  monitor scale and size, invalidates stale pane snapshots, and reflows every
  nonzero surface exactly once. The window accent is not in the snapshot: the
  App's accent claim is its only source, can change while a window has no
  renderer, and is applied to every replacement renderer.
  Timeout and `Outdated` retain damage and enter a capped, deadline-driven
  per-window retry. Hidden, minimized, or compositor-occluded windows leave that
  repair armed without a wake deadline. wgpu 30 `Lost` recreates the affected
  surface/renderer through `Instance::create_surface` while keeping the healthy
  shared device; only the device-lost callback, out-of-memory, or internal GPU
  errors enter process-wide adapter/device recovery. Other render errors rebuild
  the affected renderer's retained resources on their own capped backoff.
- **Presentation and readback respect the window-system boundary** — every live
  frame calls winit's `pre_present_notify` after queue submission and
  immediately before `present`, which is required for correct compositor frame
  tracking. A live screenshot renders one scene into a process-budgeted,
  transient offscreen target before swapchain acquisition, copies that texture
  in the same submission when a drawable exists (or in its own submission when
  it does not), then hands the staging buffer to one bounded worker for finite
  GPU waits (at most two, each bounded to five seconds), mapping, and conversion.
  Each screenshot target and padded readback allocation is capped at 256 MiB.
  The target, staging buffer, and their separate process-budget reservations are admitted
  before encoding and travel with that job until submission completion or
  device loss; one wait timeout retains rather than undercounts them, while two
  consecutive timeouts classify the shared device as wedged and enter ordinary
  device recovery. Once readback reaches bounded CPU memory, those GPU objects
  and reservations drop immediately; crop, PNG encoding, inode sync, and atomic
  publication run in one process-wide fixed two-worker persistence pool shared
  by every window and replacement renderer. Thus one cancelled
  save stuck in the filesystem cannot retain capture admission indefinitely,
  while the pool bounds stranded CPU buffers. This makes
  capture independent of Metal occlusion and surface `COPY_SRC` without
  weakening the retained terminal-image limit. The event-loop thread never
  waits for a GPU readback; targets known hidden/minimized fail promptly, while
  a backend that cannot report those states falls back to the bounded control
  timeout. Encoding and the staged-inode durability flush remain cancellable;
  cancellation and publication use one atomic final transition immediately
  before the no-replace link/rename, so the destination is never a partial
  file. A finite post-commit grace period reports an uncertain destination
  instead of blocking a control thread indefinitely if publication itself
  stalls. Publication errors distinguish "not published" from
  "destination may exist" after durability, verification, or staging-cleanup
  failure. A wedged worker explicitly wakes the event loop after destroying the
  device, and genuine wgpu loss callbacks use the same process-wide wake, so an
  occluded application enters recovery. A concurrent GPU capture receives an
  explicit busy result; persistence accepts at most two jobs.
- **Runtime diagnostics are phase-only** — a watchdog observes fixed event-loop
  phase names (`resumed`, `gpu_init`, `window_event`, `redraw`, `user_event`,
  `about_to_wait`) and writes one private, rotated record after a bounded stall.
  An event-loop backend error writes the same record shape on exit. Records
  include only version, pid, display backend, phase, elapsed time, window count,
  and a sanitized bounded error; terminal bytes, commands, environment values,
  and paths never cross this boundary. The logging subscriber bridges both
  `log` and `tracing`, preserving winit's Wayland protocol error in stderr and
  the journal.
- **PTY wakeups fan out** to all windows, gated per window by a per-pane
  output-generation counter — plain output emits no `TermEvent`, so the
  counter is the only reliable "this pane has new bytes" signal. The reader
  publishes that counter with release ordering before requesting its per-pane
  gate for text, images, animation, progress, and notification side channels;
  parser callbacks never bypass this ordered path.
- **Filesystem notifications are hints, not commands** — the config and legacy
  remote-command watchers observe a containing directory so atomic replacement
  remains portable, then require the exact target path and a create, modify, or
  remove event. Non-mutating access events are rejected: on Linux, reading a
  watched file can itself emit `Access(Open)`, so treating access as a change
  creates a reload feedback loop. Each watcher also has a one-in-flight atomic
  latch. Config changes settle for 75 ms through winit's `WaitUntil` control
  flow, with no event-thread sleep, then load and compile process-wide state
  once before applying renderer changes to every window. The latch re-arms
  immediately before the read so a racing genuine edit is not lost. Remote
  commands share an advisory lock between sender append and receiver claim.
  Processes watching the same spool compete for batches: the first claimant
  receives each batch, regardless of launch order. Use a distinct
  `--remote-file` path for each receiving process and its senders to target it.
  Current `--remote-send` writers encode each exact argument as one
  `send-text-json <JSON_STRING>` line, preserving literal backslash escapes,
  LF, CR, NUL, and command-looking text without allowing payload lines to
  become operations. The receiver accepts the older lossy `send-text` form for
  direct-writer compatibility; malformed JSON contributes only to the
  coalesced unknown-line count, and diagnostics never include payload content.
  The spool is capped at 1 MiB and a claimed batch at 1,024 operations; an
  over-limit batch is rejected before any retained prefix is dispatched, and
  unknown-line diagnostics are coalesced. A busy lock or backpressured pane
  arms an event-loop deadline rather than sleeping. A claim reads and
  truncates one batch under the lock, then dispatches its parsed commands from
  an ordered in-memory FIFO before claiming another batch. This makes notification
  coalescing safe but the legacy file transport deliberately **at-most-once**:
  process failure after claim can lose the claimed suffix. `kettle ctl` is the
  acknowledged alternative and returns only after enqueue success or a typed
  input error.
- **Pane ids are process-global** (the `NEXT_PANE_ID` atomic), so the
  agent control plane and the session file address panes unambiguously
  across windows.
- **Per-window accents (Peacock), on by default** — `accent-color =
  auto` (the default) gives each new window a theme-pool hue that no live
  window holds, while one remains. A theme switch, or a palette edit that keeps
  the theme name, keeps every window's pool slot and maps it onto the new pool,
  so windows shift together; a smaller pool can map two slots to one hue until
  a window is reopened. Each window records the pool's eight input colors, a
  fixed array compared every frame without allocating, and a tab leaving a
  window brings the source's accent up to date before the torn window avoids
  it.
  Process-local claims are authoritative: each
  `WindowAccent` owns a live color handle, and `App` keeps weak references
  to those handles. A checked-out window retains its reservation; closing
  it or switching to a pinned accent releases it. Allocation prunes expired
  handles and theme changes update the live color. The pool has at most eight
  entries, so selection takes linear time in the tracked claim slots and
  external entries. The claim vector reuses its peak capacity; temporary
  selection storage is linear in the surviving claims and external entries.
  A full pool reuses the least-used hue, with the project's seed breaking ties.
  A torn window excludes its opener's actual RGB when the pool has another
  distinct color, even at saturation. The source color travels with the live
  tab and is claimed before the new window is revealed or first painted.
  Best-effort
  cross-process dedupe goes through a presence registry in kettle-ctl
  (`crates/kettle-ctl/src/presence.rs`: one `<pid>-w<seq>.json` per
  window under `<runtime base>/kettle/instances`, a sibling of the ctl
  discovery dir; RAII guard, dead-owner pruning, best-effort). The directory and
  leaves are current-user private on Unix; reads are no-follow and capped at
  4 KiB, and version, filename identity, PID, owner start-time token, and
  `#rrggbb` fields are validated before a claim participates in color
  selection.
  Creation, color updates, and removal use one presence writer with at most
  1,024 admitted claims and one pending color per claim. Preview updates replace
  pending colors without waiting for disk; local ownership and renderer changes
  stay synchronous. Closing cancels pending colors; reopening the same filename
  reuses its slot so an old removal cannot erase the replacement claim.
  Admission or worker-start failure keeps local ownership working without a
  cross-process claim.
  `accent-color = theme|off|none` opts out; a hex value pins one color.

## Search architecture

Search crosses core, UI, and renderer boundaries without materializing the
whole scrollback buffer:

- **`kettle-core` owns matching.** `CompiledSearch` enforces the 4096-byte
  UTF-8 input cap and compiles Rust regex syntax, retrying syntactically
  invalid expressions as escaped literal text. Valid expressions retain
  regex semantics; complexity-limit failures remain errors and do not fall
  back to literals. It then runs
  `regex-automata`'s meta engine over a bounded terminal-grid adapter. The meta
  engine retains Rust leftmost-first behavior and Unicode assertions such as
  word boundaries. Compilation admits at most 512 KiB of Thompson NFA, 256 KiB
  of one-pass state, a 256 KiB hybrid cache, and 40 KiB of DFA state. It uses
  `WhichCaptures::Implicit`, so only the implicit whole-match capture is built;
  subgroup captures are unnecessary because the UI consumes grid spans, not
  capture values. A syntactically valid expression that exceeds an engine
  ceiling is **Pattern too complex**, distinct from Invalid pattern. Public
  `SearchPoint`/`SearchSpan` coordinates use signed lines so historical rows
  (negative in the engine's coordinate system) are not discarded. Bounds,
  direction, wrap outcome, layout snapshots, scan tokens, and truncation are
  explicit values rather than sentinel integers. Materialization maps soft
  wraps, wide cells, combining marks, variation selectors, and ZWJ sequences
  back to grid spans. Regex matches that consume no bytes are suppressed in
  the engine's single leftmost-first pass; consequently, a nullable alternative
  that wins with an empty match can shadow a later consuming alternative at
  the same position.
  `search`/`search_with`, the whole-buffer call that tests and the fuzz
  harness use, runs the find bar's exact-count scan (`SearchCountScan`) to the
  end, so it returns the same `SearchSpan`s the find bar counts and stops
  where that count is limited.
- **`kettle-ui` owns interaction and scheduling.** Each `WindowState` has one
  search state and an in-memory per-pane query map. An open search bar follows
  focus and carries its query to the newly focused pane, where closing it
  stores that query; with the bar closed, each pane keeps its own remembered
  query. No search state is process-global. Navigation and visible highlights
  use separate `CompiledSearch` instances so alternating work slices cannot
  discard each other's saved offsets. Both receive the same scan token and
  reset on query, output, or layout changes. The exact-count scan has an
  independent scheduler deadline after the typing pause, even when nearby
  navigation has already found a match. Ordinals compare complete grid spans
  because combining marks can give distinct matches the same start cell.
  The Unicode editor moves, selects, and deletes by grapheme boundary. A scan
  token combines pane output generation, query revision, and terminal layout.
  Query changes and reflow restart work from a fresh viewport anchor. Plain PTY
  output preserves and advances an existing chunk cursor so a continuously
  writing process cannot starve deep-history search. Because rows can drift,
  only a non-navigation scan schedules fresh verification after 500 ms quiet.
  If output interrupts an explicit Previous/Next operation, its ordering cannot
  be reconstructed by the default-direction retry; it remains Results limited
  until the user explicitly retries navigation.
- **Work is hybrid and bounded.** Typing searches at most 1000 physical lines
  around the viewport immediately. When that finds nothing, a 500 ms idle
  deadline advances through nominal 1000-line history ranges; explicit
  Next/Previous starts the same resumable traversal immediately. Each
  event-loop turn holds the grid lock for about `SEARCH_TURN_BUDGET` (8 ms):
  the traversal runs bounded core work slices for three quarters of it and
  the exact count for the rest, each at least one slice per turn. Searching
  1,000,000 lines of 160 columns takes about 200 turns, against about 3,900
  at one slice per turn. The slices themselves cost about a microsecond per
  row, since they inspect every column, blank ones included. Nearby highlights cover the visible
  viewport plus 100 physical lines on each side.
  One synchronous regex invocation receives at most 64 KiB of UTF-8. One
  bounded core call has the same 64 KiB aggregate text ceiling plus limits of
  262,144 inspected terminal cells and 256 complete logical-line haystacks.
  Reaching an aggregate work ceiling returns an exact continuation at the first
  unscanned hard logical line; it never splits a complete logical line, never
  sets Results limited, and the UI resumes it with the next slice. The nearby
  phase and visible projection each run at most one such core work slice per
  turn, and the background traversal and exact count as many as fit their
  share of the turn's budget; visible projection yields to foreground
  navigation and resumes on the next turn.

  A single soft-wrapped logical haystack is separately capped at 256 physical
  rows, 64 KiB of UTF-8, and 262,144 inspected cells (including spacer/context
  inspection). Reaching one of those capacities inside the logical line is an
  accuracy barrier: exact matches wholly before it may still be painted, but
  traversal stops immediately, returns no continuation past uninspected cells,
  and reports **Results limited** instead of a definitive first, last, wrap, or
  miss. One projection retains at most 65,536 spans. Retained search memory is
  therefore independent of total history size.
- **`kettle-render` owns layout and drawing.** One responsive bottom lane uses
  one row on wide windows and as many additional rows as needed on narrow
  windows, so every control remains present without painting over pane cells,
  or the status bar. Highlight
  projection consumes sorted signed spans in a single pass with the visible
  cells (`O(cells + spans)`). The active result uses the theme search colors;
  nearby results use the normal selection treatment. The bar intentionally
  renders statuses such as Searching, Match, Wrapped, Start, End, No match,
  Invalid pattern, Pattern too complex, Query too long, and Results limited
  rather than an eagerly computed global count.

Opening captures a viewport-relative anchor. Closing preserves the selected
match at the same screen row (or restores the pre-open offset when there was no
selection), which prevents the bar's reserved rows from making content jump.
Wrap, case mode (Smart/Match/Ignore), and invert are persisted through the same
config transaction as Settings. All editor and navigation input is handled
before pane encoding, so it is not forwarded to tmux, AstroNvim, Codex CLI,
Claude Code CLI, or other programs in the PTY. Native keyboard, IME,
accessibility, and renderer behavior still requires platform-specific evidence.

## Per-pane data flow

```mermaid
sequenceDiagram
    participant Shell
    participant PTY as portable-pty
    participant Pump as blocking pump
    participant Reader as parser thread
    participant Ext as kettle-vt Extractor
    participant VT as vte + alacritty Term
    participant Side as images/prompts/cwd
    participant Input as bounded two-lane input worker
    participant Proxy as EventProxy
    participant UI as winit loop
    participant GPU as wgpu/glyphon

    Shell->>PTY: stdout bytes
    PTY->>Pump: read()
    Pump->>Reader: bounded recycled buffer
    Reader->>Ext: feed(bytes)
    Ext-->>Side: Image/DeleteImages/VirtualImage/Animation/<br/>RelativePlacement/Prompt(OSC133)/Cwd(OSC7)
    Ext->>VT: Pass(bytes) → Processor::advance(&mut Term)
    VT->>Input: DSR/DA/OSC replies (priority lane)
    VT->>Proxy: Title/Bell/Clipboard/ColorRequest/Wakeup
    Proxy->>UI: EventLoopProxy.send_event(Wakeup)
    UI->>UI: request_redraw() (coalesced)
    UI->>GPU: render_frame(panes, images+placeholder/relative tiles, tabbar, overlay)
    GPU->>UI: present
    UI->>Input: key / mouse / paste / focus bytes (user lane)
    Input->>PTY: bounded nonblocking chunks
```

The blocking PTY `read()` runs on a small pump thread so the parser thread can
still wake at a DEC 2026 synchronized-update deadline while no bytes arrive.
Their handoff is a four-slot synchronous channel with recycled 64 KiB buffers:
output flood applies bounded backpressure instead of growing an unbounded
queue. Pump-thread creation failure is logged and closes the pane through its
normal exit event instead of leaving the parser parked on a senderless channel.
The parser force-ends an omitted synchronized update at its deadline before
returning any simultaneously ready chunk, so a sustained output queue cannot
starve the flush. EOF/disconnect flushes immediately because no terminator can
still arrive. The parser then bumps the output generation and wakes the UI for
the now-visible frame after releasing the terminal lock.

### Output generation and grid reads

`Terminal::output_generation` is a cache-invalidation and paint-scheduling
counter, not an exact grid revision. Parsing can commit several grid chunks
before `publish_output_if_ready` increments it once and requests an output wake.
A reader between commit and publication can therefore see new cells with the
old counter. Publishing under the last grid lock would not make earlier chunks
in that read atomic, nor make a reader's separate counter and grid reads atomic.
The reader audit found a lost invalidation at the frame boundary. Previously,
`redraw` updated the link/search caches, then sampled a newer output generation
for the candidate frame. A grid commit could precede a cache check while its
publication followed that check. The cache kept its old result, but presenting
the later generation made the queued output wake look already painted. With no
other redraw source, the old links or search highlights could persist. The same
late cutoff could strand an accessibility update or an output-activity edge.
Moving only the writer's increment under a grid lock would not close the wider
race between those separate frame phases.

The frame now uses one generation cutoff before all pane maintenance and grid
captures. Each fresh snapshot retains that same cutoff; reused snapshots retain
their original cutoff. After presentation, a second generation check defers
another paint if publication raced any reader. This also covers publication
coalesced into an already-delivered wake before the late latch acknowledgement.
It follows the normal output-paint budget instead of opening an immediate
repaint loop. The grid itself stays protected by its mutex.

The individual readers behave as follows:

| Reader | Sampling and effect of an unpublished grid commit |
| --- | --- |
| Renderer snapshots (`App::redraw`, `PaneSnapshot::capture_with_card_marks`) | Samples the candidate generations before any pane maintenance or grid capture and commits them only for `FrameOutcome::Presented`. New cells captured under an old counter cause another paint after publication. A counter sampled before locking cannot describe cells newer than the captured grid: publication follows the corresponding grid unlock. |
| Context-menu snapshot reuse (`pane_snapshots_match_current_layout`, `stage_output_generations_for_frame`) | Can reuse old pixels during the interval, but stages the cached generations, including the previously committed background-pane values. The full-frame cutoff leaves publication pending and invalidates reuse; sampling a live counter after reuse would violate this rule. |
| Damage tracking (`Renderer::build_pane_cells`, grid glyph preparation) | Receives copied cells and compares row text/attributes and layout. It does not read terminal output generations or consume Alacritty damage. The UI's generation gate schedules frames; surface failures retain the prior committed generation. |
| Search (`App::update_search`, `search_step_match`, `CompiledSearch`) | Updates sample before the grid lock; navigation samples while locked. Existing UI highlights/focus can lag during the interval, then the frame retry observes the published token, clears them and restarts or verifies work. Core regex continuations additionally compare the materialized haystack and bounds, so a same-token in-place rewrite cannot resume offsets into old text. Output-drifted background jobs retain their documented quiet-verification/Results limited policy. |
| Links (`scan_links`) | Samples the generation before its grid reads. An unchanged key can briefly retain the previous links; a new scan can tag newer links with an old counter. The frame retry observes publication and scans again. Geometry and viewport movement have separate key fields. |
| Recording and session logging (PTY reader raw tap, `dispatch_output_chunks`) | Consume ordered raw byte queues before grid parsing. Neither uses a grid/generation pair; drain, backpressure and final-output acknowledgement govern delivery. |
| Control API (`ctl_read_screen`, `screen_text_of`, automation and command-result screen reads) | Copies cells, dimensions, cursor and selection under the grid mutex. No output-generation key is returned or used to suppress a read. Paging checks a content-derived snapshot identifier and rejects changed data between pages. |
| Accessibility (`accessibility_key`, `publish_accessibility_if_due`, `accessibility_tree`) | Samples the key before `screen_text` locks the grid. An unchanged key can briefly retain the prior tree; the frame retry observes the changed key and schedules another update. The update throttle retains a pending deadline, so throttling cannot consume the final change. |
| Output activity and scroll-on-output (`App::redraw`, `window_has_new_output`) | Compare the counter with the last observed/painted value. Publication follows mutation and precedes the wake, and the frame cutoff/recheck preserves a retry for delayed activity or scrolling. Hidden panes retain a dirty wake; GPU recovery rebuilds snapshots. |

Unlike that counter, the engine's `Grid::revision` is exact: every mutable
access to a row or cell, scroll, resize, reset and history change moves it,
under the grid mutex, and no two grids share a value. A double-click
(semantic) selection keeps the range it resolved to with the revision and
its ends, so `Selection::to_range`, which every frame calls through the
snapshot and the cursor layer, walks the grid only after a change.
Each walk (bracket match, and each end of the word) inspects at most
`MAX_SEMANTIC_EXPANSION_CELLS` (2^18) cells, so the walk after a change stays
about a millisecond whatever the history holds.

The required order is grid commit, generation increment, then gated wake.
A frame must retain the generation sampled before any dependent cache check or
capture, and recheck after presentation; reused snapshots retain their original
tag. Sampling a live generation after those reads could mark older state
current and lose an invalidation. The commit-hook search regression exercises
matcher tolerance with saved forward and reverse regex work before the real
publication helper runs. The UI frame regression exercises the lost link-cache
invalidation and the post-presentation retry under that interleaving.

### Scrollback row storage

The vendored `alacritty_terminal` grid keeps history in three tiers behind
`Storage` (see [compact scrollback design](design/scrollback-compaction.md) and
[Performance](PERFORMANCE.md)):

1. **Screen.** Visible rows store a full-width `Row<Cell>` for every column and
   are never compact, so code that slices a row (`row[..]`) is restricted to
   the screen (debug builds assert it).
2. **Bounded compact hot ring.** The newest `H = max(4 * lines, 256)` history
   rows stay in the grid's ring buffer as compact `Row<Cell>`s. When a scroll
   moves a row into history, it drops the trailing run of `Cell::default()`
   cells while keeping one default cell to stand for the run (a blank with a
   background, attribute, hyperlink, or combining marks stays). The full-width
   buffer returns to the cleared bottom screen row, while retired compact
   buffers join up to 32 spare allocations reused via `GridCell::take_cells`,
   `GridCell::clear_cells`, and `Row::recycle`. The hot ring absorbs `Line(-1)`
   writes and recent reflows so histories up to `H` rows cost no more than
   compact rows alone.
3. **Cold store (`grid/cold/`).** Rows scrolling past `H` leave the hot ring in
   order on the parser thread and are encoded as logical lines into immutable
   **format-2 blocks**. Each block holds three LZ4-compressed frames (stored raw
   when compression does not shrink them): a UTF-8 **text frame** with `\n`
   after a line's last record, a run-length cell-map **layout frame** with
   optional trailing-empty and extra-row tail fields, and an interned
   **attribute frame**, plus a per-block **link table** sharing the cells' own
   `Hyperlink` allocations. A block seals at 64 KiB of text, 256 KiB of
   attributes and links, 128 KiB of layout, or 4,096 records; long lines split
   into segments at 65,536 cells or 256 KiB of text. The decoder validates every
   varint, length, table index, and UTF-8 boundary and fails closed with no
   `unsafe` code. Whole-line positions, counts, and block prefix sums are 64-bit
   so signed `Line` coordinates, `history_size`, `history_origin`, and
   `display_offset` remain exact across eviction and resize. Eviction drops
   whole blocks or head-trims the oldest line by rows, and promotion moves only
   a bounded suffix of rows (`pull + H - hot` before a taller screen pull,
   `lines + H - hot` after widening), never whole long or open lines.

**Lazy column-change reflow.** On a width change between widths of at least two
columns, the open block seals and the cold pass recounts every regular cold line
from its layout frame alone (`grid/cold/rewrap.rs` and the direct layout-byte
fast path), decoding zero cells and building zero rows for ordinary lines. Lines
whose state differs from the natural layout (head-trimmed oldest line, cut
trailing blanks, erased continuation rows, or surviving printed leading spacers)
store a small entry in a per-block side table that drops once a later resize
makes the line natural again. If the newest cold line is open into the hot ring,
`step_open` decodes only the blocks overlapped by its sub-row carry (or lone
leading spacer) to seed the hot pass, passing `rows_above` so screen-fill
padding and cursor math match the full history. Irregular lines (such as stray
`WRAPLINE` from `DCH`/`ICH` on wrapped rows) and the line immediately following
each irregular run fall back to the grid's own reflow loop (`reference.rs`).
One-column and non-reflowing resizes promote cold history into the ring first.
Clearing partial wraps bumps a per-block epoch instead of scanning cold history.

**Reads and fixed read memory.** Per-frame viewport readers (`display_iter`, the
inline-card band around the viewport, and placeholder scanning) still index
`grid[line]` directly: every `&mut` path that moves the view or the content
under it fills a **view window** holding owned `Row<Cell>` copies for the
viewport plus 16 rows on each side, pinning no blocks. Code that walks history
reads through `Grid::with_row`, `visit_rows`, `visit_rows_rev`,
`visit_cells_after`, `visit_cells_before`, `row_end`, `row_ends`,
`row_occupied`, and `row_is_clear`: the engine's copy, searches, and vi motions,
as well as Kettle's find-bar search, row and logical-line text, screen-reader
output, quick-select hints, Smart Selection, links, session save and reflow
boundaries, control-API scrapes, and command marks. Metadata calls answer from
layout records, and `visit_rows` decodes one block at a time into a single
reused scratch row. Read caches are allocated lazily on the first cold read
(keeping the store's fixed footprint at or under 1 KiB per pane): a hard
**2 MiB LRU decoded-block cache** (blocks larger than 2 MiB are used from
scratch and not cached) and a 1 MiB parsed-layout cache. Direct `Index<Line>`
access to a cold row outside the view window falls back to a **bounded arena**
holding at most `lines + 32` rows (cleared on the next mutation, counted by
`Grid::cold_fallback_reads`, and debug-asserted against overflow; deep readers
never hit it).

`scrollback-bytes` still derives the history line cap from the screen's
full-width inline-row estimate, keeping the retained line count unchanged while
cold compression stores ordinary lines in far less memory (see
[CONFIG.md](CONFIG.md) for the separate per-cell and OSC 8 bounds).

OSC 8 links live outside cells as shared allocations (`Hyperlink`), capped at
4,096 bytes for the URI and 256 bytes for the `id` (`MAX_HYPERLINK_URI_BYTES`,
`MAX_HYPERLINK_ID_BYTES`). A URI over `MAX_HYPERLINK_URI_BYTES` or an
over-budget link is refused with a shared empty `Hyperlink::refused` sentinel
rather than truncated, while an `id` over `MAX_HYPERLINK_ID_BYTES` is dropped
and replaced with a generated id. Each pane's `HyperlinkBudget` charges each
kept link its URI, `id`, and 128 bytes of overhead up to `scrollback-bytes`
(unbounded when `0`). Cold blocks track live records per link and prune dead
links across eviction, promotion, narrowing, and trimming without decoding,
returning charges as soon as the last live cell holding a link leaves history
(including immediately on clear or reset).

### Output paint pacing

Output paints at most once per frame budget, derived from the monitor's
refresh rate (`output_frame_budget_for_refresh`). Under a sustained flood the
budget stretches to about 30 and then 20 frames a second
(`effective_output_budget`), so fewer snapshots take the `Term` lock the PTY
reader needs. A paint counts toward the flood only while some pane's parser
is behind its output (`PtyReadProgress::pending_chunks`): output parsed as it
arrives, such as a program redrawing the whole screen 60 times a second,
paints at the monitor's rate.

### Typed echo

Output within `TYPING_ECHO_WINDOW` (150 ms) of a keystroke skips the output
coalescer and requests a redraw at once. `request_redraw` is not paced to the
display on macOS: winit dispatches the redraw in the same run-loop pass, and
the Metal surface presents FIFO with up to three drawables. A shell that
answers one key with two writes therefore gets two frames, and the first stays
on screen for a whole refresh. zsh-autosuggestions in its default async mode does
this on each key that changes the suggestion: the first write erases the old
gray suggestion, the second, about a millisecond later, draws the new one.

`crate::typed_echo` handles it in two parts. Each output publication is
stamped in the pane's `OutputWakeGate`, waking or not
(`Terminal::output_published_at`). The PTY reader stores the stamp before the
`Release` increment of the output generation, so a reader that acquires a
generation and then reads the stamp gets that publication's time or a later
one's. The diagnostics then judge splits by publication time, not by when the
UI thread sees a wake, which can be after a whole frame of rendering. A
frame's generations are sampled under each pane's terminal lock during
capture, because the staged cutoff above predates the capture.
`ui_geometry.typed_echo` reports the counts.

Both parts follow one keystroke at a time. `note_keystroke`, which every
keystroke stamp goes through, records the panes the key reached. It keeps
only those that took typed text (a printable character or a backspace,
`typed_echo::is_typed_text`) and whose output the window had all painted. A
paste of any length, and keys replayed in one block after a paste, are never
typed text. An echo is the first wake that carries new output of one of those
panes, so output from a sibling pane, and type-ahead into a pane that is still
printing, are neither counted nor learned from. Enter, Tab, arrows and control
keys are left out too: Enter prints a newline, runs the command and draws the
prompt in separate writes in any shell, so learning from it would settle every
shell.

On macOS, a pane whose typed-text echo split within `ECHO_SETTLE` (3 ms) keeps
its later typed-text echoes settled for `SPLIT_MEMORY` (5 s). Such an echo is
held at its first wake instead of painting at once. It paints when the UI
thread handles the wake its second write raises, or at its first wake plus
`ECHO_SETTLE`, whichever comes first.

The settle is event-driven:
- `note_keystroke` records each followed pane's output generation with the
  key: the key's baseline.
- The first wake leaves the pane's output latch closed. Arming the settle
  reopens it (`plan_typed_echo_paint`), acknowledging first and reading the
  generation after, so the second write either shows in that read or raises
  a fresh wake.
- The typed Wakeup arm hands each wake to the armed settle. Once every
  learned pane the key reached is two publications past its baseline, the
  frame is requested (`settled_early`). That includes a pane of a broadcast
  that had not published yet at the first wake, whose latch each wake
  reopens until it completes. A pane whose echoes do not split is not waited
  for.
- If every write landed before the UI thread reached the first wake, the
  echo paints at once without arming, and counts as neither kind of settle.
- `about_to_wait` waits once, for the deadline. No step polls the
  generations.
- The probe never saw more than two writes for one key. A third would land
  after the paint and count as an intermediate frame.

Reopening the latch early keeps the output coalescer's latch rule. The latch
gates wakes, not output, so opening it early can add a wake but never lose
one. It is reopened only inside the typing window, where the coalescer is
already bypassed, and only for panes still short of their second write: at
most two extra wakes per pane and keystroke. The app's shared wake latch is
cleared before each Wakeup fans out, so a publication during that Wakeup
queues the next one. The redraw still acknowledges every pane before its
snapshot; that leaves an open latch open and clears a pending one, as for
any wake that races a frame.

Counting publications cannot tell whose they are:
- A key sent before the previous key's echo in that pane had published
  shares its baseline. The previous echo's write would be counted as this
  echo's first, and this echo's own first write as its second. zsh-autosuggestions does this in a burst, cancelling one
  key's suggestion fetch when the next key arrives. `key_sent` marks such a
  pane's baseline uncertain, and only the deadline releases its settle.
- The settle can still reach two publications before the echo's second write.
  The first write can be split across two PTY reads, each of which
  publishes. The previous key's late write, its suggestion arriving after
  this key went out to a pane that looked quiet, can land after this key's
  baseline. An asynchronous prompt redraw, such as a theme's async git
  status, can publish in between. Each releases the settle early, and the
  echo's real second write then paints in a frame of its own, as without the
  settle. Releasing at the number of publications seen when the pane's split
  was learned was considered and not adopted: it cannot tell those
  publications apart either.
- A later keystroke whose echo joins the armed paint adds its learned panes
  to the armed key's, and the paint then follows that keystroke. It waits for
  every pane of both keys, so neither echo paints half-written.
- A pane that closes mid-settle is never complete, and the deadline paints.

An echo that arrives in one write still waits the full `ECHO_SETTLE`: until
the deadline nothing tells it apart from the first half of a split. In the
live A/B below, about three in four typed echoes in a learned pane were
single writes, so early release shortens only the remaining quarter. Shells
that write each echo once never arm the settle and pay nothing.

A deadline scaled to the pane's recent split gaps (twice the largest in the
last 5 s, between 1 and 3 ms) was considered and not adopted. On a replay of
the headless probe (792 keys, runs concatenated per key gap, so the 5 s window
spans runs), it shortened the deadline for 190 of 787 keys in learned panes,
saving about 0.28 ms per single-write echo. It also let 7 of 187 split echoes
outlast their deadline, against 4 with the fixed 3 ms.

The settle is a single phase (`Idle`, `Armed { deadline, key }`, `Queued`)
with these rules:
- The deadline is never extended. A deadline that is due counts as the
  deadline (`settled_echoes`), even if the echo has also completed, whether
  `about_to_wait` or a wake finds it.
- `about_to_wait` checks it under the coalescer's guards. With nothing
  pending the check returns before them. A hidden window or a pending frame
  recovery cancels it rather than waking for a redraw that would return
  early. A settle that already requested its frame was counted when it
  requested it. While armed it asks for one wake, at the deadline, never
  sooner than 100 µs from now, so a timer that fires early cannot spin the
  loop.
- `Queued` ends when the next redraw callback begins, even one that returns
  early, so a failed redraw is not retried every turn.
- A typed wake that finds it `Queued` requests the redraw again.
- Output after a later keystroke that would not settle on its own (Enter,
  Tab, a key into another pane) paints at once instead of waiting for the
  armed paint. A paste is not a keystroke: it never arms the settle, and its
  output takes the ordinary output path.

A live A/B on macOS measured the fixed 3 ms settle, before early release. It
ran on 2026-11-13 at 60 Hz, in oh-my-zsh with async zsh-autosuggestions, with
keys paced 33 and 50 ms apart. Each build ran 8 runs of 132 keys on
suggestion-changing text and 8 on text that matches no history; the
autosuggestions figures below are from the first set. It confirmed both
effects:
- Without the settle, about one intermediate frame reached the screen per
  split echo: 244 over 238 split echoes.
- With it, 12 over 235 (0.05 per split, 95% fewer), and frames per echo fell
  from 1.30 to 1.08. The residue is about one per run: the first split after
  a cold start, which is not settled by design.
- Plain zsh never split and never settled (0 settles in 1042 echoes).

The A/B also found the cost. In the autosuggestions shell, 99% of echoes on
suggestion-changing text were settled, each waiting the full 3 ms, single
writes included. That failed the preregistered criterion of no cost for
single-write echoes. Early release was added after the A/B, first by polling
and then event-driven as described above. Neither has been measured live, so
how much sooner a split echo paints is not known.

`ECHO_SETTLE` comes from a headless PTY probe of oh-my-zsh with
zsh-autosuggestions: 97% of 192 split echoes spanned 3 ms or less. It stays
below the 4 ms minimum output budget. Windows keeps the immediate path, since
its timers are too coarse for the deadline. X11 and Wayland keep it too until
it is measured there.

### Character protection

A cell's protection bit is separate from its visual SGR attributes. DECSCA
selects DEC protection, while SPA/EPA select ISO protection; the terminal
tracks the current erasure policy as xterm does. DECSEL and DECSED honor the
bit, and ISO protection also applies to ordinary EL, ED and ECH. Selective
display erasure acts on the visible grid without rotating rows into history;
the existing ordinary ED path remains in use when ISO protection is inactive.
Text protection does not attach a protection attribute to image placements.

Protected blanks count as occupied cells so reflow preserves their attributes.
Overwriting a wide glyph clears protection from its erased counterpart instead
of retaining a protected blank. Cursor save/restore carries the attribute;
RIS and DECSTR reset the current protection state. Erasure remains inclusive
of the physical cursor cell when autowrap is pending.

### Rectangular text operations

DECCRA snapshots a source rectangle before writing its destination, including
cell colours, protection, combining marks and hyperlinks. Both rectangles use
the active text page; page numbers clamp to that single page. Defaults and
oversized coordinates clip to the page, with origin mode translating and
limiting coordinates to the scrolling region. Margins otherwise do not clip
rectangles. These controls leave the cursor, pending wrap and history alone.

DECFRA accepts the DEC ASCII/Latin-1 ranges and fills cells using the current
rendition. DECERA erases character attributes using the current erase
background, regardless of protection. DECSERA preserves visual attributes and
honors DEC protection, while ignoring ISO protection. Partial wide glyphs are
cleared as whole glyphs; copying a partial source glyph produces a blank.
Replacing a wrapped wide glyph also clears its linked leading spacer without
changing unrelated preceding-row protection. Destination line-wrap attributes
remain in place. The controls operate on text cells; they do not duplicate or
relocate retained graphics placements. VT levels below four ignore them.

DECCARA and DECRARA change cell rendition without changing cursor state,
text, colours, protection, hyperlinks or retained graphics. DECSACE selects
stream extent (0/1) or rectangular extent (2). Stream changes skip undrawn
cells, including trailing blanks created by ordinary erasure. Printed spaces,
interior erasures, rectangular fills/erasures/copies and alignment cells are
included. Rectangle changes include blank cells. A private drawn flag records
this distinction without changing the existing trailing-blank reflow policy.
The blink attribute is retained by SGR, attribute operations, copies and
reports; text continues to render steadily. Slow and fast blink share this
protocol attribute. RIS and DECSTR reset the selected attribute extent.

XTSAVE and XTRESTORE retain one snapshot per implemented private mode. Unknown
modes, fixed modes, cursor-save actions and parser-owned synchronized updates
are excluded. Repeated saves replace the prior value and resets clear the
cache. Mode 41 explicitly negotiates the MoreFix tab rule: enabled wraps then
advances to the next tab, disabled leaves a pending wrap untouched. Before a
program negotiates mode 41, Kettle retains its existing wrap-only tab rule.

DECNKM (66) and DECKPAM/DECKPNM operate on the same keypad flag. DECBKM
(67) selects BS or DEL for legacy Backarrow input, for both native keys and
`send_keys`. Its explicit negotiation overrides the configured startup
Backspace binding until RIS or DECSTR; Kitty and modifyOtherKeys sequences
retain their protocol encodings. Mode save/restore retains both the live
Backarrow value and its negotiation flag. Saving and immediately restoring an
unnegotiated terminal preserves the configured startup binding. The bounded
mode cache stores Backarrow's two flags and MoreFix's optional negotiation
state alongside ordinary boolean mode snapshots; RIS and DECSTR clear it.

DECNCSM (95) is available at VT level 5. It suppresses the display-clear
side effect of DECCOLM while retaining its cursor home and full-width/full-
height margin reset. In lower conformance levels the mode is unrecognized.
Without it, clearing also invalidates visible selections and retained graphics;
with it, wide cells, text selections and graphics survive. DECCOLM never
changes the pane or window geometry. RIS and DECSTR clear DECNCSM.

Device reports describe the emulated terminal: no printer, locked user-defined
keys, no DEC locator, zero macro space, no link
errors and no DEC multi-session transport. Reports honor the selected VT level.
DECRQSS reports the normal display and absent status line. Recognized fixed
ANSI modes and horizontal cursor coupling report permanently reset; unknown
modes remain unrecognized. Identity, checksums, title disclosure and window
geometry policies are unchanged. Keyboard hardware status (DSR 26) is refused:
the backend does not model the physical language, readiness or DEC keyboard
type described by the [DEC keyboard report](https://vt100.net/docs/vt510-rm/DSR-KBD.html).

ANSI KAM (2) inhibits text, paste, IME commits and synthetic key batches for
the target pane. App actions, including Reset terminal, remain available.
Mouse and focus reports, terminal replies, and releases for previously sent
presses retain their existing routes. A locked keyboard returns the existing
`busy` control error without consuming completion or input generations.
Startup and RIS unlock the keyboard; DECSTR also unlocks it.

ANSI SRM (12) is set by default: keyboard input is sent without local echo.
Resetting it attaches a bounded echo ticket to each accepted input message.
KAM and SRM are checked together under the terminal lock, held through the
non-blocking queue commit; completion uses the same admission transaction.
The terminal lock is released before completion effects are classified.
The input worker submits that ticket to the parser and waits for its receipt
before its first PTY write. Refused or discarded queued messages have no echo;
queue depth and byte bounds are unchanged. The echo shares the input's byte
allocation, and the reader parses it from there in pieces of one PTY read
(64 KiB), taking the graphics gate and terminal lock for one piece at a time,
so a pasted echo of any size leaves redraws and new input waiting for one
piece at most. The receipt follows the last piece. Only the first echo allocates a
second VT/UTF-8 processor, so a partial child control cannot absorb typed text.
Switching sources commits the prior source's synchronized update before the
other stream mutates the shared grid; an idle source retains the ordinary
parser deadline. Hard reset invalidates the other stream's unfinished parser
state, including a reset followed by re-enabling echo in the same read. Echo bytes bypass the child graphics extractor and private
raw-output taps. Session logs and recordings continue to capture child output
without implicitly recording keyboard input. DECSTR preserves SRM; RIS sets it.
The input owner explicitly enables these modes through runtime capabilities.
Raw `kettle exec` stdin remains a PTY transport: KAM reports permanently reset
and SRM permanently set, and attempts to change them are ignored.

### Column editing and reverse wraparound

DECIC and DECDC shift columns across the scrolling region only when the
cursor begins within both sets of margins. DECBI and DECFI move by one
column or shift the region at its horizontal edge. They use the same bounded
horizontal-edit helpers as ICH/DCH, retaining wide-cell pairing, cursor state,
surrounding columns and history. Intersecting selections, including a linked
leading spacer in history, are invalidated; selections outside the affected
cells survive. Linked spacers are retired before any row shifts, and DECBI
uses physical single-column movement independently of reverse-wrap modes.
Rectangle selection invalidation also follows affected cells rather than
whole rows. Retained image placements stay anchored.

Mode 45 reverse-wraps across recorded line continuations; mode 1045 also
wraps around the scrolling region. Both require autowrap. A pending forward
wrap consumes the first backward step. RIS and DECSTR reset both modes,
and DECRQM reports them. Partial-width continuations use a separate internal
flag, so they do not join full rows during copying or reflow. Its position
follows horizontal margin changes while its logical line state survives.
Rectangle operations retain destination continuation state and omit source
continuation annotations. Cell flags use 32 bits with the legacy bit values
unchanged; the cell still fits its existing 24-byte cap on 64-bit targets.
Control snapshots retain their existing Boolean attribute fields.

### Unicode 18 grapheme cells

DECSET/DECRST 2027 enables/disables extended-grapheme output; DECRQM reports
its current state. New terminals enable it by default. Set
`grapheme-clustering = false` to start new terminals with scalar cells instead.
RIS and DECSTR restore the configured default captured when the terminal was
created. Config reloads affect only future terminals, preserving both the live
mode and reset default of existing terminals. It is separate from saved cursor
state. Changing the mode does not reinterpret existing cells. With the mode
disabled, output keeps its per-codepoint layout.

The engine uses generated Unicode 18 GCB, InCB, Extended_Pictographic,
Emoji_Modifier_Base, emoji-variation base and joining General_Category=Mc tables,
plus the Mc intersection with Indic_Syllabic_Category=Virama or Invisible_Stacker,
with all 853 official GraphemeBreakTest vectors. Its finite streaming boundary
state survives PTY splits independently of retained text. The product, vendor
validation and fuzz graphs all pin Unicode 18 width tables in `unicode-width` 0.2.3;
the Unicode 17 segmentation dependency used by other interfaces does not decide
terminal cluster boundaries.

A cluster occupies its leading cell and its recorded wide spacer, with at most
30 trailing scalars in the existing cell extra storage. Until the first shaping
base arrives, retention reserves three slots for that base and two presentation
tails. Excess prefix scalars are dropped, preserving the retained text order.
The first base then stays before the final two slots, so later variation
selectors and ZWJ/spacing tails cannot evict it. Base-led clusters retain the
full existing capacity. Beyond the cap, the latest variation selector or ZWJ
and its following spacing scalar replace the final slots; other excess scalars
are dropped while boundary and width state still advance. The pure cluster-width
calculator and streaming input share the same finite width accumulator. A
General_Category=Mc mark after a measured base makes the cluster two cells,
except for the generated Virama/Invisible_Stacker intersection: a final virama
adds no column. InCb is unchanged; Grantha's InCb=Extend virama does not become
a conjunct linker. Other positive-width scalars add their widths, capped at two,
including Indic consonants after a virama and the Thai/Lao Lo spacing vowels. Emoji ZWJ chains
keep the first emoji's width, and regional-indicator pairs remain two cells.
VS16 widens a registered variation base only when it immediately follows that
base and the base contributes to the cluster width. An immediately following
VS15 narrows a contributing two-cell registered variation base to one cell,
including East Asian Wide bases. The accumulator retains the preceding width,
also capped at two, so narrowing preserves other contributions such as Prepend
number signs before applying the cluster's two-cell cap. Intervening scalars
end selector eligibility even when they exceed the retained-text limit.

Mode 2027 gives each GCB=Prepend scalar, U+A8FA DEVANAGARI CARET, U+17A4 KHMER
INDEPENDENT VOWEL QAA and U+17D8 KHMER SIGN BEYYAL a one-cell contribution,
matching the selected application-side width reference for these singletons.
This is terminal policy, not a Unicode column-count requirement or a promise of
arbitrary `wcswidth` string equality: the cluster cap remains two cells. The
legacy mode-off path keeps `unicode-width` scalar contributions. Shaping-base
selection remains separate: Prepend anchors to its following base, A8FA is a
spacing base for stored `GRAPHEME` cells, and soft hyphen keeps its previous
formatting-base behavior. The renderer uses `grapheme_shaping_base_offset` only
for those cells' prefix and cursor anchors. Raw row graphemes and emoji
classification keep `grapheme_base_offset`'s scalar-width base selection, so a
zero-width A8FA attached in scalar mode cannot change emoji font selection or
ink fitting. Stored cell metadata selects this distinction after mode changes.

An unattached Fitzpatrick modifier forces a new two-cell cluster and resets
the boundary context. Emoji modifier bases and Extended_Pictographic bases
retain their attached modifiers. One additional terminal tailoring joins a
Sinhala al-lakuna + ZWJ + Sinhala consonant continuation (including
rakaransaya): the pinned UCD excludes Sinhala consonants from InCB=Consonant.
The unmodified UAX boundary state still passes the official vectors.

The first scalar's attributes apply to the whole cell. A changed width
repaints the anchor and its spacer, wrapping the complete cluster when needed
and inserting only the additional spacer in insertion mode. At a nonwrapping
right edge, an already-placed narrow cluster stays clipped with its actual
text, without a synthetic selector or an orphan wide cell. Narrowing clears
the spacer, backs up the cursor, cancels pending wrap and removes only the
extra inserted cell in insertion mode. DECSLRM bounds all these operations.
Cursor/grid edits and ignored Unicode controls end
the append context. The ASCII cluster shortcut commits its boundary and width
state after writing the base, so insertion and bottom-margin scrolling cannot
clear the newly opened cluster. REP repeats
the complete retained cluster and leaves its final cell open to combining input.

The `GRAPHEME` cell flag survives copying and reflow without enlarging the cell.
Rows containing these cells carry explicit grid ownership through shaping
metadata, including neighboring legacy cells. Mode 2027 flags every printed
cell, so on the grid renderer a row whose cells are all single ASCII scalars,
which draws the same either way, is shaped as a whole instead; per-cell spans
make shaping a row several times dearer. Prefixes remain in their original
text order; shaping and cursor overlays anchor the first spacing base, and word
and bracket navigation classify that base. Both renderer settings use those
positions for stored clusters even after mode 2027 is disabled. Legacy rows
without grapheme metadata retain continuous glyph positions when another row
in the pane contains a cluster. The row key
includes that geometry. Unsupported joined emoji use one replacement glyph
instead of decomposed images. VS15 selects a verified monochrome face, with a
replacement when none covers the cluster. These display fallbacks preserve the
stored text for copying and search. Cluster ink and its cursor overlay stay
inside the reserved columns; cached cursor frames use the row's actual display
choice. Fallback checks rasterize without populating another unbounded bitmap
cache and run only for changed rows.

### Synchronized graphics publication

Graphics controls inside DEC 2026 use the same atomic commit boundary. While
an update is open, the extractor retains each complete Sixel, Kitty, or iTerm2
display control string without decoding it. Kitty capability queries and their
continuations answer immediately through the PTY reply channel. Each deferred
display control inserts a bounded, out-of-band VTE marker at the current
synchronized byte offset. PTY bytes cannot forge a
marker. When VTE commits the buffered text, marker callbacks first apply the
terminal engine's preceding screen/cursor journal events and then replay that
one graphics control against the exact buffer and cursor state at its wire
position. Image cursor movement therefore precedes later buffered text. The
reader suppresses its normal generation increment and redraw wake while an
update is pending; a close, deadline, or EOF publishes only after every marker
has replayed. The marker and deferred-control queues each cap at 256 entries.
Overflow or a journal/marker mismatch is sticky for that update and fails
closed by clearing both buffer-local graphics stores and resynchronizing the
extractor to the engine's active screen.

Output-trigger snapshots drain a separate bounded copy of the terminal's row
mutation journal under the grid lock. Consumed matches move with retained rows
inside scroll regions; rows lost from a region lose their consumed spans.
Full-screen scrolling into history retains the absolute document identities.
If this journal overflows, previously consumed text stays suppressed regardless
of its position until a later screen reset or cache eviction, since lost
movements cannot prove a new occurrence.

DEC mode 69 enables left/right scrolling margins. The engine clips cursor
movement and edits to the applicable margins and applies vertical scrolls
inside their rectangle without rotating whole rows into history. A wide glyph
straddling a boundary is cleared as a unit, including its outside half, so the
grid retains valid lead/spacer pairs. Partial-width scrolls have a distinct
journal event carrying both column bounds; ordinary scrolls also carry those
bounds while mode 69 is enabled, even when they span the full page. Graphics
replay moves and vertically clips only placements wholly inside that rectangle.
Images crossing a margin stay stationary, as with top/bottom margins. Text
selections outside the rectangle survive; intersecting selections are cleared.
Partial-width wrapping does not join whole rows for reflow or copying.
Seven-bit DECSCL selections reset terminal state and gate these margins at
level 4; DECRQSS reports the selected level and seven-bit encoding. The reply
transport remains UTF-8 strings, so requests for raw eight-bit C1 replies are
ignored without changing the selected level or clearing terminal state.

The optional raw-output tap has an explicit delivery policy. Lua output hooks
use a bounded best-effort sender and may drop under plugin backpressure;
recording and `kettle exec` use lossless delivery. `kettle exec` pairs that
policy with a four-slot queue, so a slow stdout pipe blocks the PTY reader before
it takes the terminal lock and bounds memory without creating a lock cycle.
Terminal construction starts that reader first and waits for the pump before
spawning the child. A thread can still be descheduled between announcing
readiness and entering `read`, so Unix hands Kettle's parent-side slave
descriptor to the pump after spawn. The pump retains it until it reads the first
bytes, or a non-reaping child-status probe proves the command exited silently.
This makes short-command capture an ownership guarantee rather than relying on
the scheduler or the OS to retain output written before a read is pending.
The spawned child marks every descriptor it inherited above stderr
close-on-exec before `exec`. macOS asks the kernel which descriptors are open
instead of trying each number up to the soft limit, so a pane opens just as
fast when Kettle inherits a 1,048,576-descriptor limit from its launcher.
If that list is unavailable or full, macOS sweeps to `kern.maxfilesperproc`;
lowered process limits cannot exclude descriptors that are already open.
Rendered stdout commands cross a second four-slot queue to a dedicated writer,
keeping blocking OS writes off the lifecycle thread. The writer hands each
rendered command to the sink in one `write_all`. The Unix sink is an unbuffered
descriptor, so a `--json` event costs one syscall rather than the roughly 30
that `writeln!` of a `serde_json::Value` issues (one per formatter piece), and a
stop has one write to interrupt. It can still cut a line whose write is blocked
in the OS when `process::exit` runs. Events serialize from borrowed structs into
a reused line buffer, and a chunk that is already valid UTF-8 is borrowed rather
than copied. The structs declare their fields alphabetically, so each line keeps
the sorted keys and exact bytes the `serde_json::Value` maps they replaced
produced, now that Kettle's JSON maps keep insertion order instead. The lifecycle counts
admitted commands and polls their completion plus the final flush/join; timeout
and cancellation therefore remain observable after child exit, while ordinary
completion still drains losslessly. Between turns the lifecycle waits on the
raw-output and event channels, or on the writer queue when that is full,
rather than sleeping a fixed 8 ms: each macOS PTY read is at most 1 KiB, so a
fixed sleep per drain capped output near 0.35 MiB/s. The wait still returns
within 8 ms to keep timeout and cancellation checks on schedule.
Every stdout write and flush returns through a worker-outcome channel to the
lifecycle thread. A genuine write/flush failure is not an abandonment: Kettle
diagnoses it on stderr, terminates and reaps the owned process scope, finalizes
any recording, and returns 74 (`EX_IOERR`) when teardown is verified (125
otherwise) instead of the child's status. A deadline
that finds a merely stalled consumer retains the separate bounded-abandonment
contract and its `stdout was not fully delivered` warning, and returns 124 when
teardown is verified even if the direct child already reported success: the
deadline covers the complete lossless-delivery operation. On a stop the
lifecycle queues the final Finish command when nothing is held back ahead of
it and waits at most `FINAL_WRITE_GRACE` (250 ms) for the worker to confirm
it. The worker confirms only after writing and flushing Finish, which follows
every earlier command, so confirmation proves the consumer took all output,
including the JSON exit event, before `process::exit`. The warning fires
exactly when that confirmation does not arrive.

PTY completion is a separate platform contract. The core reader publishes
`Reading`, orderly `Eof`, sticky `Failed`, or `EofTimeout` before its sole
raw-output sender drops, so a disconnected channel cannot relabel an
unexpected read error as success. Failure does not discard earlier admitted
chunks: completion waits for the parser handoff, raw channel, and stdout worker
to drain, then returns 125.
If the parser itself disappears while its source counter still names work only
that parser could retire, the disconnected transport fails immediately rather
than preserving an impossible pending count forever.
Unix construction closes a separate race before this completion policy begins.
The pump is running before the child is spawned, then retains Kettle's slave
descriptor. On macOS it keeps it until the direct child has exited and nothing
is left to read on the master: the last close of a slave there can discard
output still unread, since an exiting child waits about half a second for the
reader and then drops its tail, so a reader that had fallen behind lost a
program's last output while the descriptor went at the first read. Holding it
keeps the child's own close from being the last; once the exit is seen and the
master is empty, the pump releases it and EOF follows, or the bounded wait
below covers a descendant that keeps its own slave open. While it is held, an
exiting child waits for its unread output without limit, and SIGKILL does not
end that wait, so a child whose output is stopped (Ctrl+S, `tcflow`) stays in
its exit until output resumes; a keypress resumes it under the default
`ixany`. A session leader with stopped output waits the same way while a
descendant holds the slave, even with no descriptor of Kettle's open. The
descriptor sits in a slot the pane shares with the pump from before the pump
first runs. Closing the pane, on the teardown thread, and `kettle exec`, before
it signals the process tree, restart the stopped output from the master
(`tcflow(TCOON)`) and then close the descriptor; the pump, draining, takes the
output and the child's exit completes. Linux keeps unread output across the
last close, so it releases the descriptor at the first read as before, and a
child that closes its terminal still hangs the master up.
Linux waits on the master and a pidfd in one `poll`; macOS registers
master readability and `NOTE_EXIT` in one kqueue. Other Unix targets use a
bounded exponential `poll` plus non-reaping `waitid(WNOWAIT)` fallback. The
primary paths are event-driven, so a quiet long-running pane does not incur a
timer wake. In the windowed UI, pane reaping is similarly ordered: the event
drain latches the reader's exit event and applies `exit-action` before
`Mux::reap` may remove the pane. A direct `try_wait` in `reap` would consume the
status too early, while the upstream `ChildExit(status)` notification can
precede the final PTY drain; neither is a lifecycle boundary. Only the ordered
`Exit` event can drop the pane after preceding bytes have been parsed and
drained. They need not have been presented in a frame first. A held pane whose
status was not ready at that boundary is polled once per second until it is
collected; the grid remains visible, but no zombie is retained indefinitely.
Unix has no elapsed-time success fallback: it requires that orderly EOF, with a
five-second no-EOF bound that fails status 125. The pump retains its child
observer after startup and drains every readable master chunk until that bound,
so a `setsid()` descendant retaining the slave cannot park GUI exit policy or
the headless lifecycle forever. Direct-child exit is observed without reaping
through `waitid(WNOWAIT)`; the retained zombie remains a Linux identity anchor
until ordinary output/recording completion. ConPTY may retain its output handle
after the final repaint, so a bounded quiet interval starts an asynchronous
pseudoconsole close while the reader remains live, after a Job Object accounting
query proves that no same-console descendant remains able to write. Windows
still requires the resulting EOF and reader-channel disconnect before headless
success; a stuck close fails after five seconds. The windowed path independently
waits on a duplicated child-process handle only for interactive panes. The
single process edge is a semantic wake, independent of output generation and
window visibility; the event loop owns both deadlines instead of keeping the
observer thread asleep. It begins ConPTY close after five seconds and starts a
second five-second bound only after the close worker was created. A failed
worker start is an explicit retry state, never a false "close in progress" that
could apply Hold while the master remained live. If the lifecycle exits while
that close is still blocked, the
close worker—not `Terminal::drop`—publishes reader stop after
`ClosePseudoConsole` really returns. Reader status, source generation, and
pending work occupy one atomic state word, so the quiet check cannot combine
fields from different moments. A stdout command already accepted by the writer
remains non-idle until its OS-facing write returns. The final source-progress
sample is therefore taken behind an authoritative disconnect, when no new pump
read can race it. Linux process teardown uses the session created for the PTY
as its ownership boundary, and the `kettle exec` command line is also a child
subreaper: a descendant that left the session with `setsid()` is reparented to
it when its parent exits, and teardown kills and reaps every such adopted child
outside Kettle's own session until none remains, while a running command's
exited adoptees are reaped every 250 ms. Normal completion preserves live
escaped descendants and retains the bounded EOF wait for inherited PTY writers.
The direct child stays unreaped until final output acknowledgement, so a late
timeout, cancellation or delivery failure can still authenticate teardown.
Repeated teardown returns its cached result without signalling the child again;
unverified cleanup returns 125. Unix `kettle exec` maps SIGTERM and SIGINT to the same
bounded cancellation path as MCP (130 on verified teardown, otherwise 125).
Setup first resets an inherited ignored `SIGCHLD`, so the kernel never reaps an adopted child before the sweep
signals it, and a killed session member counts as exited only once its pidfd
reports that every thread has; when adoption cannot be set up, teardown is
reported unverified. Session membership survives reparenting and cannot be
joined by an unrelated process. Before any numeric group signal or session scan,
teardown stops the original leader through its pidfd and revalidates its PID plus
start time; that unreaped anchor prevents the kernel from recycling the
session/group ids. If the anchor cannot be proven, numeric targeting is refused.
Each discovered member is then opened and revalidated through its own pidfd, so
PID reuse cannot redirect a signal. Scanning all session members also covers
children created by non-leader threads and workers which closed their PTY
descriptor. The complete procfs
inspection has explicit time and process bounds and reports when it exhausts
them. SIGSTOP delivery is acknowledged through each retained identity before a
scan is called stable, so a still-running member cannot fork after the final
scan. If procfs or pidfds are unavailable, teardown says that the complete
session could not be proven, refuses unauthenticated numeric targeting, and
returns an unverified outcome that the exec lifecycle surfaces as status 125
rather than a successful timeout/cancellation. On
Windows, the vendored ConPTY backend
creates an opted-in headless command suspended, assigns a kill-on-close Job
Object, and resumes only after assignment succeeds; timeout containment exists
before arbitrary child code can create a descendant. The Job handle is shared
infallibly by cloned killers, Job termination errors are never normalized as an
already-exited direct process, and spawn rollback waits for the suspended child
to terminate before returning an assignment/resume error. Process completion is
determined by a zero-time handle wait before reading the exit status, because
the Win32 `STILL_ACTIVE` value is also a valid process exit code (259).
Its independent PTY writer arbiter gives the bounded 64-message terminal-reply
lane priority over forwarded stdin and incremental Unix VEOF injection. Reply
admission and the arbiter's final reply recheck plus one nonblocking VEOF
attempt share a short ordering gate. The producer holds it only for
`try_send`; the arbiter drops it before yielding or retrying. An admitted reply
therefore cannot be overtaken by an EOF attempt based on a stale empty-channel
observation, while PTY capacity can never extend the critical section. Reply
queue overflow and disconnect fail the command explicitly. The semantic-event
queue cannot: state events are latched, the newest kept, and a reply that finds
it full is dropped. The guarantee begins at
reply admission; a query generated after the kernel accepted a VEOF cannot
retroactively overtake that byte.
Unix permits exactly one live `PtyStdin` arbiter handle per terminal. Duplicated
PTY descriptors share one open-file description, so independently restoring
`O_NONBLOCK` from overlapping handles would let an older drop change a newer
handle's I/O mode. Lease setup rolls back on failure, successful drop restores
the captured flags before releasing the lease, and a restoration failure
latches the terminal closed to future stdin handles rather than treating the
still-nonblocking state as a new baseline.
Windows ConPTY also forwards piped input. Its caller-owned pipe writer alone is
put into `PIPE_NOWAIT` and advances in bounded 1 KiB steps; the synchronous
handle passed into `CreatePseudoConsole` is unchanged. Windows anonymous pipes
do not provide the Unix-style PTY EOF half-close used by canonical VEOF
planning, so an EOF-waiting child must use an explicit input delimiter or a
finite command timeout.
GUI development recording subscribes to the same fan-out used by normal redraw
and close drains, so consuming output for a recorder cannot steal it from Lua or
skip a pane's final bytes. The shared asciicast writer stops at a complete event
boundary before `record-max-bytes` (512 MiB by default). Managed directories use
private unique files, active file locks, and namespace-scoped retention bounded
by `record-max-files` / `record-max-directory-bytes` (50 files / 5 GiB by
default); explicit paths are locked before truncation. The three budgets are
process-wide and republished on config reload, because the writer is shared and
its call sites hold no `Config`.

Asciicast events and per-pane session-log chunks use the same bounded
persistence transport: 128 messages, a 4 MiB aggregate reservation, and 128 KiB
per item. Producers use only nonblocking admission. A full queue closes that
capture explicitly, drains writes already accepted, and publishes an overload
state to the CLI or GUI; worker-side write/flush failure publishes the parallel
I/O state. Saturation deliberately does not attempt an in-band marker: the full
queue cannot guarantee that marker admission, so pretending otherwise would
reintroduce a silent loss. The GUI instead displays `[REC INCOMPLETE]` plus a
desktop notification, the CLI writes an explicit incomplete-trace diagnostic,
and pane logging emits its own stop notification. The worker owns secure
recording/session-log open, timed flush, and file
destruction, so neither the GUI event loop, the exec lifecycle, nor the parser
can enter filesystem I/O. Complete cast records are buffered as a batch and a
short write is truncated back to its prior file boundary, preserving a valid
NDJSON prefix. `flush_deadline` compatibility now returns no caller wake because
the worker waits on that precise deadline itself.

Ordinary `kettle exec` completion starts recorder finalization and polls it from
normal lifecycle turns alongside stdout completion, retaining timeout and
cancellation checks. It joins only after the worker reports finished and marks
an over-bound finalization as I/O failure. An imposed stop performs only a
zero-duration completion probe, reports an unfinished trace as failed, and
detaches the worker; it never waits in a join.

The input worker is a separate per-pane boundary from the output pump/parser
pair. Ordinary user input messages are capped at 4 MiB + 64 B
(`MAX_USER_INPUT_MESSAGE_BYTES`), with a `MAX_QUEUED_USER_INPUT_BYTES`
aggregate budget (4 MiB + 64 KiB + 64 B) that keeps interactive headroom;
terminal pastes may be up to `paste-max-bytes` (64 MiB default, up to 256 MiB)
plus the bracketed-paste envelope, with paste bytes beyond one ordinary message
charged against `MAX_QUEUED_PASTE_EXCESS_BYTES` (up to 256 MiB + envelope
total). Separately, the app-wide queue buffering pastes behind an in-flight
clipboard image encode sizes to `max(paste-max-bytes, 64 MiB)` and reserves a
separate 16 MiB allowance for interactive keys so a full-size paste cannot
starve typing.
Protocol replies have a separate 2 MiB message/aggregate budget and a 64-reply
depth. A reply that exceeds the aggregate byte budget or queue depth is dropped
and logged once per run of drops, so a program that stops reading cannot turn
its query flood into the loss of the session. A single reply larger than 2 MiB
fails the input worker and closes the pane.
Broadcast fan-out returns the strongest result across its targets and scrolls
only panes that accepted the write. Paste fan-out builds at most one raw and
one bracketed immutable payload regardless of pane count.

## kitty graphics pipeline

The biggest VT extension. Decoding lives in `kettle-vt::kitty` (pure,
heavily unit-tested); per-terminal registries live on `kettle-core::Terminal`
and are populated by the parser worker; the renderer reads them each frame.

`kettle-vt::GraphicsLimits` is the single allocation envelope for this path.
Escape sequences are capped at 16 MiB; kitty transmissions at 96 MiB with at
most eight/128 MiB in flight; decoded images and individual textures at 64 MiB;
animation payloads at 128 frames/128 MiB; and placements at 256. RAII leases
charge Kettle-owned decoded buffers, image textures, custom glyph atlases, and
instance buffers to a 256 MiB terminal/window scope and 512 MiB process
accounts. A separate 192 MiB transient CPU ceiling is shared by each terminal's
active/inactive screens, partial transmissions, escape storage above 64 KiB,
queries, upload staging, and animation decode scopes. Transient leases charge
both that ceiling and the 512 MiB process CPU account; retained pixels have
separate scope counters. A refusal rolls back both charges and keeps the existing
protocol refusal/reply behavior. Independent terminals share only the process
account, so one terminal at its transient ceiling leaves room for another decode
unless other process allocations exhaust that account.

The maximum-size Kitty extractor regressions measure 176,160,750 bytes with
1-byte and 4 KiB protocol chunks, 180,355,038 bytes with seven 11 MiB chunks,
a 15 MiB chunk and the remainder, 192,937,966 bytes with a full 16 MiB
final sequence, and 192,937,970 bytes when replaying that upload from a
synchronized-output journal. Replay consumes the saved sequence allocation
and its lease directly, keeping the live PTY parser separate from protocol
dispatch. The worst peak is just under 184 MiB: 96 MiB accumulated
transmission + 72 MiB base64 output + 16 MiB sequence (plus four framing bytes
in the synchronized case).
Rounding up to 184 MiB and adding 8 MiB headroom keeps the ceiling at 192 MiB.
Kitty accumulates payloads in separately allocated segments that never resize.
Small initial segments grow geometrically up to 1 MiB per new segment, keeping
metadata bounded even with 1-byte chunks. Each segment's capacity is charged
before allocation; the final segment is capped by the remaining transmission
allowance. No payload reallocation retains an old and a new copy at once.
Base64 filtering uses a fixed 4 KiB stack block, without a whitespace-free payload
copy, reading across segment boundaries even when a base64 quartet spans
allocations. The accumulator and its lease drop before inflation; compressed
bytes and their lease drop before image decoding. Inflation grows geometrically
under its cap, charging old capacity during moving reallocations. It keeps
capacity charged and compacts any unused capacity only after releasing compressed
input. iTerm2 uses the same bounded base64 filtering on a single bounded OSC body,
with no separate payload accumulator. Sixel has no intermediate base64 or inflated buffer;
its old/new canvas overlap during geometric growth and final compaction already
uses retained image leases and remains bounded by the image and process limits.
All transmission, inflate, image, in-flight, dimension, and work limits still
apply; file/shm Kitty media remain unsupported. Decoder scratch remains charged:
non-JPEG codecs use the per-image bound, while JPEG uses the existing checked
input/geometry estimate and can refuse on either transient or process pressure.
Decoders reserve before allocation. Pixels and their CPU lease share
one `Arc<PixelBuffer>`; retaining a pixel handle keeps its allocation charged
even after its last `ImageData` wrapper is dropped. Read-only access cannot
detach the lease or resize the buffer. Copy-on-write reserves a second image
while retaining the original snapshot's charge. Encoded images parse their headers once
with the decoder's existing dimension and working-allocation limits, then
reserve the actual RGBA output size before decoding pixels. The separate
conservative scratch reservation follows the codec bounds above;
unused output capacity does not consume the retained-image quota. Consuming an
already-RGBA8 decoded buffer avoids an extra full-image copy. Partial animation
frames compose onto a full base-sized canvas. If neither a background/edit frame
nor that canvas can be obtained, the request leaves the stored image and frames
unchanged; the decoded patch cannot substitute for the canvas. Before uploads,
each image layer derives its live set from the complete drawable frame,
including images drawn later. The GPU and CPU layers share the live-set rule: a
fully clipped placement, or an image no texture can hold, is not live, so it
cannot keep a reservation a visible image needs. Root-frame edits refresh the active screen's physical,
virtual, and relative placement bases through one shared core helper, including
synchronized replay. Placement geometry, appended frames, frame selection, and
the playback clock survive the refresh. Frame composition uses uppercase `X`/`Y`
for the source and lowercase `x`/`y` for the destination. Appended frames default
to 40 ms when `z` is omitted or zero; root frames retain their zero default.
Edits without a nonzero `z` preserve existing frame timing, and negative gaps
remain gapless. Matching numeric ids in the inactive
screen remain independent. The update walks each active registry once and
clones pixel handles without copying image payloads, taking O(placements +
animation frames) time and O(1) extra metadata beyond the animation snapshot.
Relative parent resolution preserves `(image id, placement id)` keys in both
concrete origins and relative-chain edges. One metadata-only resolver serves
render-time tiles and live/synchronized spatial deletion. Nonzero `Q=` selects
only the named placement. Omitted/zero `Q=` selects the smallest concrete
placement id, or the smallest relative id when there is no concrete parent.
A virtual prototype without visible cells has no concrete origin and cannot
shadow a physical parent in this default selection.
Virtual placeholder cells resolve their omitted placement id using the existing
smallest-prototype rule; only registered prototypes contribute origins, and
minimum coordinates are accumulated separately for each prototype. Physical
anonymous placements retain the first actual origin rather than combining two
placements' coordinates. Registry locks are acquired separately after the grid/
geometry snapshot; origin preparation adds no pixel owners. Empty relative
registries return immediately. Preparation takes expected O(placements + cells)
time and O(placements) metadata, and each chain retains the eight-hop bound.
The image-only public `resolve_chain` helper remains available for compatibility;
terminal callers use the keyed resolver.

Image-id retransmission separates parsed command metadata from interpretation.
The stored image is retired, with a deletion callback, only once its replacement
has decoded: a single command is decoded before retirement, and a chunked
upload when its final chunk arrives. Until then the old image and the buffered
upload are both charged, and a replacement that cannot be decoded beside the
old image is refused. Kitty instead frees the old image when the upload starts.
Core releases physical, virtual, relative, and animation owners through the
existing deletion cascade before the replacement is admitted; unrelated partial
uploads survive. A stale partial frame of the same image is cancelled when the
upload starts and its slot can serve the new upload. Synchronized replay applies each chunk immediately,
rather than retaining a vector of decoded image owners until parsing completes.
A checked extractor epoch invalidates pending work when callbacks reset graphics,
switch screens, or feed a newer graphics command. Raw output is emitted once with
its original terminator before the callback. Encoded payload headers still parse
once in the existing decoder; command preparation borrows the payload. Retirement
uses existing placement/relative metadata and never copies pixel buffers. Strong
external snapshots retain their real leases and can still cause refusal. A
replacement that fails to decode leaves the old image in place; one refused at
admission, after retirement, does not restore it. Self-composition drops its source handle after copying the
rectangle, so it does not force an otherwise unnecessary canvas copy.

Retired textures with exactly the dimensions of a new image transfer their
texture, sampler bind groups and existing GPU lease to that image; incompatible
and excess textures are released before new allocations. An unused transfer is
released on every upload exit, including instance-buffer admission failure.
Frame preparation takes expected O(placements + cached textures) time and
O(placements + retired textures) temporary metadata, with no texture sorting.
Cache identities use weak pixel-allocation pins: their control blocks cannot
be reused while cached, but CPU pixels and their leases can be released. A
composition with only weak cache pins transfers the pixel buffer and lease to
a fresh allocation key without copying pixels or reserving extra quota. A
racing strong upgrade takes the fallible copy-on-write path; refusal preserves
the destination's pixels and key. Composition takes O(clipped patch pixels)
time with exclusive pixel ownership, or O(canvas bytes + clipped patch pixels)
with a retained strong snapshot, and uses at most one extra canvas allocation.
An oversized, unterminated control
string is quarantined for at most one additional 64 KiB recovery window before
the extractor returns to ground state. The 256-placement limit applies to
inline terminal images; the independent wallpaper pipeline permits up to 4096
tile instances and batches consecutive tiles that share a texture.

Kitty placement intent stays attached to each placement rather than being
rounded into cells once. The core re-resolves source crop (`x/y/w/h`),
destination columns/rows (`c/r`), in-cell offsets (`X/Y`), one-axis
aspect-preserving sizing, and `C=1` cursor suppression against the current
cell/pixel geometry after a DPI change. Deletion covers every spatial/id
selector plus frame deletion, distinguishes lowercase retain-data from
uppercase free-data, and feeds the actual removed placement keys back into the
decoder before later APCs in the same PTY read are parsed.
Regular and placeholder placements use the grid's monotonic `history_origin`
plus their grid-relative row, not a reusable `history_size + line` coordinate.
Snapshots carry that origin to the renderer; the parser prunes a placement only
when its half-open row span is wholly older than retained history, including
after a synchronized-update timeout, and resize performs the same cleanup after
history-limit changes. Placeholder projection adds `display_iter`'s already
scrollback-relative line exactly once.

Before upload, each inline image draw instance is clipped on the CPU to the
intersection of the pane interior and exact terminal grid. The destination and
source UV rectangles move by the same normalized fractions, preserving pixel
scale while excluding padding, borders, top/bottom pane titlebars, sibling
panes, and window chrome. Fully outside, degenerate, non-finite, and zero-line
viewport placements produce zero-sized indexed slots so existing same-texture
batch offsets remain stable. The independent wallpaper pass has no pane clip.

The active graphics registries are buffer-local. Mode 47 switches to and from a
persistent alternate graphics store. Mode 1047 preserves that store on entry
and clears it on exit. Mode 1049 saves/restores the text cursor, clears
alternate graphics on entry, and preserves them on exit. Every mode parks and
restores the primary Sixel/Kitty/iTerm2 registries and switches the extractor
between independent Kitty image-id stores. ED 2 clears only the active
registries/store; RIS clears both and returns graphics extraction to primary.

The vendored terminal engine reports these committed mutations through an
authoritative journal in parser execution order, rather than making the image
extractor infer terminal state from bytes. Each terminal retains at most 256
events. Compatible adjacent scrolls coalesce while preserving the first and
last monotonic screen-top ids; overflow is sticky until the next drain. The
parser worker drains the journal after each text chunk; during DEC 2026 replay,
it also drains through the matching unforgeable marker before applying the
deferred graphics control at that exact ordering point. A natural close and
forced timeout/EOF use the same replay path. If either bounded journal
overflows, a marker does not match its deferred control, or the final
active-screen snapshot disagrees with the applied sequence, Kettle clears both
graphics buffers and resynchronizes extraction to the engine's active screen.

Scroll events carry direction, page margins, count, pre/post screen-top ids,
and screen height. A placement wholly inside the margins moves with the text;
if the move crosses a margin, its destination height and normalized source
range are permanently cropped by the same fraction. That range composes with
any existing Kitty source rectangle. The original Kitty placement parameters
remain attached to the fragment: a later monitor/DPI change re-resolves the
source rectangle and horizontal/natural geometry, reapplies the composed crop
to the new full destination height, and preserves the fragment's post-scroll
document anchor and fractional y offset. Removed pixels therefore stay removed
without freezing natural-size or one-axis-auto geometry at the old monitor's
cell dimensions. A placement already crossing a margin stays at its visual row.
Top-anchored scrolling uses the complete monotonic screen-top delta, so
coalescing more scrolls than the page height still preserves document anchors;
rows fixed outside the region are reanchored to keep their viewport position.

Column reflow clears regular/relative placements whose document rows cannot be
mapped exactly, but retains virtual prototypes and animations because the
Unicode placeholder cells themselves are reflowed by the grid.

Kitty capability queries (`a=q,i=`) decode direct RGB/RGBA, compressed data,
and supported encoded images without retaining or replacing an image. Their
separate partial accumulator shares the existing transmission ceilings;
temporary decoded pixels use a fresh retained scope under the same process
account while transient storage shares the terminal ceiling, so a full terminal
retained quota does not prevent a capability probe. All
temporary leases are released before the reply. Typed query results become
`Chunk::GraphicsReply` and use the existing `EventProxy` PTY-write channel in
wire order. Queries and their continuations bypass DEC 2026 graphics deferral;
they answer immediately even when later device attributes wait for the
synchronized update to end. `q=1` suppresses success and `q=2` all replies.
File, temporary-file, and shared-memory queries return unsupported; queries
require a nonzero image id. Retransmission retires the old
image and its placement/animation owners after the replacement pixels decode.
Relative rendering and spatial deletion resolve the exact `(P, Q)` parent key.

Ordinary transmit/placement commands use a typed result separating partial
uploads, stored images, refusals, and placements awaiting Core admission. Numeric
reply identity and effective quiet mode travel with the command accumulator and
pending placement, never with retained pixels or renderer snapshots. First-chunk
identity survives completion; only nonzero continuation quiet settings replace
the previous setting. `GraphicsReply` shares the existing PTY reply transport
with capability queries. Anonymous commands have no reply obligation.

Physical placement exposes `Result<Option<GraphicsEventBatch>, ...>` so accepted
`C=1` placement remains successful without a cursor-generated batch. Virtual and
relative placement reply only after Core inserts the corresponding registry
entry. A refused replacement restores the prior decoder definition only when
the original screen/epoch and attempted definition still match; it cannot
restore definitions cleared by reflow. Successful admission retains the new
relative definition if reflow cleared it between decoding and admission, while
preserving any newer definition. Explicit parent keys use direct map
lookups, while an unspecified parent placement searches the existing bounded
registries. Completion metadata is consumed before retaining the placement.

Synchronized replay receives the required PTY reply sink and sends ordinary
replies after actual admission. The existing synchronized-output timeout flushes
a pending upload when a child waits for a reply before closing the update;
capability queries still bypass deferral. Frame uploads (`f`) and composition
(`c`) use the same typed completion transport. The extractor emits the animation
refresh before its reply, so Core refreshes its registries before a waiting child
receives completion, including synchronized replay. A successful frame upload
reports its actual one-based frame number; composition replies omit that field.

Frame uploads require an existing root. Edits address existing one-based frames;
zero, omitted, or beyond-last upload selectors append a frame. An appended patch
uses a transparent canvas unless `Y` supplies a color or `c` selects an existing
background frame.
Decoding and background copies use a temporary retained scope under the same
process account, then transfer the completed frame into the terminal scope only
after admission. Frame composition validates both rectangles before mutation;
zero or omitted dimensions select the complete source canvas. A transient crop
charges process memory without competing with retained pixels. In-place edits
reuse an unshared allocation, while existing renderer snapshots trigger the
shared copy-on-write path. Missing frames, overlapping self-copies, invalid
rectangles, and unavailable storage return typed errors without changing pixels.
Animation controls cannot create playback state before a root exists, and invalid
current-frame selectors leave playback selection unchanged.

Kitty transmission decodes once into a temporary retained scope under the existing
process account, sharing its terminal's transient ceiling. At retained-byte or
active image-count pressure, extraction requests an admission plan before publishing the new image. The Core handler adds metadata
for physical, virtual, relative, animation, and inactive-screen owners without
cloning pixels. Weak allocation witnesses allow planning to read current strong
owner counts without retaining pixels; current scope usage also reflects snapshots
released after request creation. Core holds its registry guards in the existing
images -> virtuals -> animations -> relatives -> inactive order through planning
and removal, without acquiring Term. Candidates are ordered by unplaced status,
then creation order; a count slot must come from the active screen. Allocation
aliases count once, and external render snapshots keep their pixel charge. If
eligible owners cannot release enough bytes and a slot, existing images remain
intact. A successful plan
removes the selected registries and relative descendants before transferring the
staged reservation atomically into the shared terminal scope, without copying
pixels. The process account must also have room for the staged decode; exhaustion
there can refuse a transmission before any eviction.
Synchronous `Extractor::feed_with` feedback releases the chosen owners before
admission completes. The collecting `feed` API omits quota requests because they
cannot be acted on after it returns; an upload that still lacks space is refused.

For N image roots, A pixel allocations, P placement/frame owners, and E relative
edges, metadata collection and batch removal take O(N + A + P + E) expected time,
with O(N log N) candidate ordering and O(N + A + P + E) temporary space. This is an
algorithmic bound, not a measured renderer or quiet-window performance result.

```mermaid
graph LR
    apc["APC G payload"] --> kit["kittyState::feed"]
    kit -->|"a=t/T, a=p"| place["images registry<br/>(at cursor, z-ordered)"]
    kit -->|"a=p,U=1"| virt["virtuals registry<br/>rows×cols box"]
    kit -->|"a=f / a=a / a=c"| anim["anims registry<br/>frames + AnimationState"]
    kit -->|"a=p,P=,Q="| rel["relatives registry<br/>(parent, h, v)"]
    grid["U+10EEEE cells<br/>(fg=id, diacritics=row/col)"] --> ph["placeholder_tiles()<br/>resolve_run + source rect"]
    virt --> ph
    anim --> clk["current_frame(clock)<br/>swaps Placement.img"]
    rel --> rt["relative_tiles()<br/>resolve_chain(depth≤8)"]
    grid --> rt
    place & ph & rt & clk --> draw["render_frame: shared texture + per-instance UVs"]
```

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

## kettle-render module map

The crate root preserves the public API through re-exports. `lib.rs` owns the
`Renderer` state and its three frame entry points. The main frame method still
coordinates chrome painting, retained text preparation, uploads and presentation
in one ordered body; extracting new helpers from that body is separate from
moving existing items.

| Module | Responsibility |
| --- | --- |
| `gpu` | Device/adapter selection, display-handle ownership, surface setup, constructors, resize and recovery |
| `backend` | The seam between building a frame and drawing it: `RendererBackend` and `preferred_backend`, the device handle and scene pass both backends share, each pipeline's GPU-or-CPU layer, glyphon's stand-ins, the CPU backend's draw list, its rasterizer (`SoftRaster`) and its window presenter seam (`CpuSurface`) |
| `cpu_raster` | Software equivalents of the eight wgpu pipelines over the same instance structs, the packed `CpuFramebuffer`/`CpuTarget` they draw into, sRGB tables and banded threads; parity-tested against lavapipe |
| `batching` | Shared pipelines, retained text damage keys, quad helpers, glyph emission and ordered scene encoding |
| `arabic_join` | Reciprocal Arabic seam ownership, base placement and coloured connector fragments |
| `terminal` | Pane projections, cell/run painting, selection/search projection, cursor glyphs, decorations and painted-card access |
| `overlays` | Tab/status bars, menus, title editing, IME projections, toasts, receipts, confirmation projections and shared overlay state |
| `update_toast` | Theme-derived toast surfaces and control contrast, using shared rounded geometry |
| `completion` | Completion projections, card layout, visible rows, selection and scroll chrome |
| `search` | Search projections, responsive bar layout, shaped editor clusters and pointer stops |
| `text_field` | Modal editor projections, clipped text slots and shared shaped paint/pointer/IME geometry |
| `settings` | Settings projections, display lines, scrolling layout and hit testing |
| `geometry` | GPU-free rectangle, viewport, placement, selection, cell-position and size-limit helpers, with focused unit tests |
| `labels` | Display-column measurement, fitting and title/path truncation |
| `fonts` | Startup font preparation, fallback selection, cell measurement, metrics and runtime font changes |
| `theme` | Chrome/terminal color derivation, contrast caching, visual bell and surface alpha policy |
| `background` | Decoded wallpaper state, bounded decode worker and animation scheduling |
| `screenshot` | Live capture requests, cancellation, bounded workers, readback, cropping and atomic persistence |
| `capture` | Synthetic screenshot scenes (`kettle --screenshot`, drawn on the configured backend: the CPU renderer by default on Linux, through `backend::offscreen`), GPU diagnostic render fixtures and the offscreen GPU self-test |
| `quad`, `glyphpipe`, `imgpipe`, `outline`, `rounded_surface`, `starfield`, `present`, `upload` | Existing GPU pipelines, presentation conversion and retained/mapped uploads; the glyph, image and starfield modules also hold their CPU twins |
| `builtin_glyphs` | Box drawing, block elements, Powerline separators, triangles and braille rasterized from each cell's pixel rectangle; stroke widths and pixel snapping |
| `chrome`, `color`, `confirm` | Existing contrast policy, terminal color resolution and final confirmation layout/text |
| `snapshot`, `cursor_policy`, `cursor_patch` | Lock-free terminal projections, cursor compatibility policy and native cursor patch rendering |
| `card_marks`, `inline_cards`, `card_scene` | Complete card marks, registered-card recognition and card draw lists |
| `bg_image`, `media_lane`, `media_transport`, `media_viewport` | Image decoding, preview lane layout/text, player chrome and zoom/pan |
| `cpu_present` (Linux) | Presents a CPU-drawn `u32` framebuffer with damage: a Kettle-owned `wl_shm` presenter on Wayland, softbuffer on X11 and as the Wayland fallback |

Existing test modules remain attached to the crate root so their test names stay
stable. The renderer source-guard helper joins the production portions of the
root and extracted modules, excluding test-only items from each file.

### Renderer backends

A `Renderer` builds every frame the same way: the instance lists for its
quad, glyph, image, rounded-surface, outline and starfield pipelines and the
text areas for glyphon. Its `RendererBackend` decides what executes them.

- **Choice.** The `renderer` key (`auto`, `cpu`, `gpu`) picks it once, for
  window 1, through `preferred_backend`; later windows follow. `auto` is the
  CPU on Linux and the GPU elsewhere; on Linux `gpu-force-software` also
  means the CPU; `cpu` on macOS or Windows is logged and ignored. A CPU
  presenter that cannot start falls back to the GPU. On Linux a GPU that
  cannot start, or that is only llvmpipe or lavapipe, falls back to the CPU.
- **`Gpu`** is wgpu, as before.
- **`Cpu`** creates no wgpu instance, adapter, device or surface, so no GPU
  driver is loaded into the process. kettle-ui skips the early Vulkan
  instance and the Settings adapter list for it, which would load one. Each pipeline is a CPU twin
  (`backend::layers`) that keeps a copy of its instances and textures. The
  glyph pipeline shares its atlas packer and slot cache with the GPU path
  and keeps its atlases in memory. glyphon's `Cache`, `TextAtlas`,
  `Viewport` and `TextRenderer` are Kettle stand-ins (`backend::text`). On the
  CPU they repeat glyphon 0.12 step for step:
  - `prepare` runs glyphon's layout pass.
  - It rasterizes each new key through `SwashCache` (or the custom-glyph
    callback) into `CpuTextAtlas`, which caches, evicts and grows as
    glyphon's mask and colour atlases do.
  - It places and clips each glyph to its `TextBounds` as `prepare_glyph`
    does.
  - `draw_cpu_text` then blends the glyphs as glyphon's shader does in its
    `Accurate` colour mode: a mask in its sRGB-decoded colour, a colour raster
    as is, both straight-alpha over the sRGB scene.
- **One draw list.** `encode_scene_pass` draws into a `ScenePass`, a wgpu
  render pass or a `CpuPass`, so both backends issue the same draws in the
  same order under the same scissors. `CpuPass` records each draw and hands
  it to the CPU rasterizer, `SoftRaster`, which calls the matching
  `cpu_raster` function with the pipeline's blend state, textures and
  scissor. Pixels are packed `0xAARRGGBB`, sRGB-encoded and premultiplied in
  linear light: what an `Rgba8UnormSrgb` scene target holds, and `wl_shm`'s
  ARGB8888 byte order. CPU and lavapipe frames agree within 2 per channel.
- **Threads and caches.** A draw covering many pixels runs on horizontal
  bands at once (one per 400k frame pixels, at most 8 and at most the host's
  parallelism); the result is bit-identical. A large image drawn unchanged
  two frames running (the wallpaper) is cached at its drawn size and copied
  after that, since its four-tap filter costs 30–40 ms a full-screen frame.
  The cache holds one image. Each draw's choice is settled once a frame
  (`CpuRaster::plan`) and holds for the whole frame: an entry a draw of the
  frame is drawn from is not replaced by a later draw in the same frame,
  which stays a candidate for the next.
- **Damage tracking (`backend::cpu_damage`).** A window frame repaints only
  what changed since the frame its buffer holds.
  - Before drawing, the scene pass runs once more as a *signing* pass
    (`CpuPass::signing`): every instance of every draw is hashed with what its
    pipeline reads (its bytes, the pipeline, screen size and scissor, the
    glyph atlas's dimensions and reuse epoch, an image's allocation, a glyphon
    raster's id, and the rasterizer's choice of path from `CpuRaster::plan`,
    such as drawing a wallpaper from its cache), and folded in draw order into
    every 32x32 tile its footprint (`cpu_raster::rasterize`) touches.
  - Tiles whose hash differs from the last drawn frame's are the damage,
    reduced to at most 12 rectangles. The presenter widens it by the buffer's
    age (`repaint_region`); the raster pass clears those rectangles, made
    disjoint, and draws each draw once per rectangle with its scissor
    intersected (`CpuRaster::draw_clipped`); the frame's own damage is
    presented. A frame with no damage commits nothing.
  - The frame begins (`FrameDraw::begin`: the rasterizer's per-frame caches
    advance and the signing pass runs) only once the presenter has a buffer
    for it. An attempt the compositor is not ready for (`Paced`), or that
    finds every buffer busy, leaves the caches and the signature as they
    were, so a wallpaper stays cached however many attempts fall between two
    frames.
  - A frame the presenter reports `Unchanged` (no damage, nothing waiting
    for a commit) is already on screen: what it painted (its cards and bidi
    rows, which can differ while its pixels do not, as for two tabs alike but
    for the pane and card they show) is published at once, or, with a frame
    still held, handed to that frame's commit.
  - A frame is repainted in full when no frame can be compared (the first, a
    resize, a format change, a buffer rounded past the scene), for a pending
    screenshot, and when `KETTLE_CPU_FULL_REPAINT=1` is set, the diagnostic
    switch. A whole-grid scroll changes every row, so it repaints the pane.
  - The glyph atlas bumps its epoch (unique across pipelines) when a slot is
    freed or the packer resets, because a reused slot leaves an instance's
    bytes unchanged over new texels. Image allocations are pinned weakly
    for the frame that is compared with, so an address cannot be reused and
    an edited image moves (as for the GPU image cache).
  - Per-frame damage, repainted area and the signing and raster times are
    logged at trace level on the `kettle_render::cpu_damage` target.
- **Frame tail.** A window frame is drawn straight into the presenter's
  shared-memory buffer (`CpuSurface::present_frame`), with no scene copy, and
  winit's `pre_present_notify` runs as the commit's pre-commit hook. A
  translucent window gets premultiplied ARGB buffers, as the GPU's
  `PreMultiplied` surface does. An offscreen CPU renderer draws into its own
  `CpuFramebuffer` and converts to straight alpha for a `PostMultiplied`
  surface. A pending screenshot converts directly from the borrowed scene into
  one fallibly allocated RGBA buffer. Its graphics reservation stays with the
  persistence worker until the PNG is saved or the job fails.
- **The window loop.** All of it runs on winit's event-loop thread, the
  only thread that presents (a debug build panics on a second one).
  - A frame is not drawn while the compositor still holds the last one:
    the renderer returns `FrameOutcome::Paced`, the output stays dirty, and
    `about_to_wait` asks for the redraw once `cpu_frame_ready` says the
    frame can be drawn, so it is drawn from the latest state instead of
    being drawn, held and drawn over.
  - A frame the presenter did hold (`has_held_frame`, a race with the
    callback) is committed by `flush_held_frame` when the loop wakes. The
    pre-present hook runs only for a real commit, and painted cards move to
    a frame only when it is committed: a held frame's at its flush, never an
    unchanged frame's.
  - For both, `about_to_wait` merges `cpu_wake_deadline` into its
    `ControlFlow::WaitUntil`, so the wake that brings only the presenter's
    frame callback runs an iteration (see below).
  - The idle-release deadline is recomputed on every wake and released
    when due; it is never clamped later. A deadline that is not in the
    future gets a 16 ms floor, only as a guard against spinning.
  - `Occluded` is forwarded to `set_occluded`. CPU window initialization
    acquires and presents a buffer before the renderer is accepted. X11 without
    MIT-SHM requires the full image request to fit the negotiated limit.
    An unusable presenter or a repeated failure after a CPU rebuild switches
    the affected window to wgpu.
- **Sizes and memory.** The presenter gets the scale with every resize and
  scale change. A buffer it rounds up (an integer-scale Wayland buffer is a
  multiple of the scale) repeats the frame's last column and row. Offscreen
  frames are capped at 256 MiB, charged to the graphics budget before they
  are allocated and grown fallibly; a shrink or an alpha-mode change gives
  the memory back.
- **Screenshots.** `kettle --screenshot` draws its synthetic scenes on the
  configured backend through `backend::offscreen`: on the CPU by default on
  Linux, with no adapter, and on the GPU exactly as before elsewhere.
- **GPU-only.** The macOS cursor patch: a CPU renderer never attaches a
  cursor layer. `--gpu-info` reports the configured renderer preference and
  the result of a headless wgpu adapter probe.

### CPU presentation (Linux)

`kettle_render::cpu_present::CpuPresenter` puts a CPU-drawn frame on a winit
window with no GPU driver in the process. It takes the window and display
handles the wgpu surface takes and exposes no wgpu type. The renderer asks for
a buffer, repaints the region the buffer's age requires (`repaint_region`),
and presents the frame's own damage.

- **Wayland.** The presenter binds its own `wl_shm` and event queue on
  winit's `wl_display` and wraps winit's `wl_surface`. Each buffer is a sealed
  memfd with its own `wl_shm_pool`, so releasing it returns the memory. Frames
  are XRGB8888, or premultiplied ARGB8888 for a translucent window, and are
  damaged with `wl_surface.damage_buffer`.
  - The window must be on the display's connection. Its own display handle
    must name the same `wl_display`, and where libwayland 1.23+ can say
    (`wl_proxy_get_display`), so must its surface. A mismatch is an error
    from the constructor; libwayland would otherwise abort the process at the
    first frame callback.
  - `wl_shm` is bound at v2 where offered and released with the presenter,
    and the registry is destroyed through `wl_fixes` right after the bind, so
    recreating the presenter leaves nothing on the connection. A compositor
    without either keeps one registry and one `wl_shm` per presenter.
  - At most three buffers exist. A buffer the compositor still holds is never
    drawn into, and a new one is allocated instead of waiting. A spare idle
    for a second is released, so an idle window holds one buffer, and an
    occluded one holds none. The idle deadline is never in the past: a spare
    the compositor still holds is checked again a second later, for up to
    ten seconds. While occluded, a buffer the compositor releases late goes
    at the next dispatch.
  - Each commit asks for a frame callback unless one is already out, so a
    hidden surface keeps at most one. A frame presented while it is out is
    deferred, and its damage goes out with the next commit. A callback that
    has not come within a second stops holding frames back.
  - A caller that stops drawing with a frame deferred flushes it in
    `about_to_wait` and arms `ControlFlow::WaitUntil` with
    `pending_deadline()`. Under plain `ControlFlow::Wait`, winit 0.30 does
    not run `about_to_wait` for a wake that brought only the presenter's
    frame callback, and the frame stays off screen until an unrelated event.
    With any deadline armed, every wake runs an iteration.
  - Dropping a frame drawn into a deferred frame's buffer drops the deferred
    frame too. Its damage is kept and goes out with the next frame, which
    repaints that buffer in full.
  - winit's `pre_present_notify` is passed to `present_with`. It runs only
    before a real commit, because winit attaches its own frame callback to
    the next commit at once. It runs before anything is staged on the
    surface, so a hook that unwinds leaves no pending attach for winit's next
    commit. Frames are presented on winit's event-loop thread, where winit
    commits the same surface.
  - winit keeps the surface's scale state (`set_buffer_scale` or the
    fractional-scale viewport) and its opaque region. Buffers are always in
    physical pixels. winit stages a scale change on the surface for the next
    commit, so after a scale change the next frame is committed (in full)
    even when the buffer's size and pixels did not change.
- **X11.** softbuffer presents with MIT-SHM, falling back to `PutImage`. A
  window with a depth-32 visual keeps its alpha; other windows are opaque.
  The depth is asked on the window's own connection, not `$DISPLAY`. On a
  depth-32 window the alpha byte of an opaque frame is set to 0xff before it
  is sent, since the server keeps all 32 bits and winit's
  `set_transparent(false)` does nothing on X11. X11 gives no frame callbacks,
  so pacing is the caller's.
  - Without a compositing manager the server keeps no copy of what another
    window covers: uncovering it sends `Expose`, which winit turns into a
    plain `RedrawRequested` (merged with any Kettle requested). That frame
    has no damage there, and MIT-SHM sends only the rectangles it is given,
    so the presenter selects `Expose` on the window from a second connection
    of its own (`ExposeWatcher`; winit reads every event on its connection)
    and adds each exposed rectangle to the next present, from the retained
    buffer, which still holds those pixels. A round trip before each present
    makes every `Expose` sent before winit's redraw arrive first.
  - The watcher connects to `$DISPLAY` (where Xlib opened winit's display;
    tests use `KETTLE_TEST_X11_DISPLAY` only) and must prove it reached the
    window's server: a nonce written on the window through winit's
    connection must read back through its own. Without a watcher, every
    present sends the whole buffer. The `PutImage` fallback sends the whole
    image on every present anyway.
- **Fallback.** If the `wl_shm` presenter cannot start, softbuffer presents on
  Wayland: opaque only, always two buffers. Its reported age is ignored for a
  buffer that predates the last resize, because softbuffer 0.4 keeps that age
  across the reallocation. A size past the limits is refused with
  `FrameError::TooLarge`, as on the native path, and every present counts as
  a commit, since softbuffer commits even with no damage.
- **Tests.** `cpu_present::proto_tests` runs the presenters against an
  in-process `wayland-server` compositor (`test_wl`), which records each
  commit's pixels and damage and holds callbacks and buffers until a test
  lets them go, and against an X server named by `KETTLE_TEST_X11_DISPLAY`
  (skipped when unset). `examples/cpu_present_live.rs` covers what needs a
  real session: the last frame of a burst, an abandoned draw and a minimized
  window, with screenshots on Wayland.

### Arabic joining across cells

`kettle-core::bidi` chooses Arabic presentation forms in logical order and
reports their visual joining sides only at RTL levels. U+0640 tatweel also
participates; joining characters from other scripts do not. Lam-alef remains
two cells. Each row is independent, including across soft wraps. A
zero-width joiner stored with a cell is join causing, as in text shapers: the
letter on either side of it takes its joined form even when the letter on the
other side cannot join, and then only that one cell reports a joining side.

Grid and bidi Legacy rows carry these sides in `GridGlyphCell`, whose full
metadata participates in the shaped-row key. `arabic_join::JoinedRow` collects
joining images during the normal glyph walk, without a glyph prepass or linear
cell searches. After both bases are known to be drawable, it anchors them
against reciprocal visual neighbours using the cell's full column width.
Marks move with their base but never supply connector metrics. A face without
a mask for its own U+0640 keeps its original placement and gets no bridge.

The visual-left cell owns each seam and emits its two fragments once. Each
fragment samples the middle column of its base face's tatweel, uses that
cell's resolved foreground (including selection/search), and stops at the
shared cell edge. Fragments never overlap into a neighbour, even when colours
match. Hidden/card cells and row ends cannot be partners. The block cursor
reuses these positioned masks and connector samples in cursor colour in both
renderers; its cache distinguishes natural masks from stretched samples.

A wide final still overhangs its open side, and a wide isolated letter its
right, so highlight fills in bidi rows follow the drawn text. Arabic text that
is not strong right-to-left counts too: the bismillah ligature U+FDFD is a
bidi neutral that Arabic faces draw many cells wide, so it can sit in a row
without a layout or in a layout's left-to-right text. After shaping, the pane
walk measures each row holding highlighted right-to-left or Arabic cells once
with `batching::drawn_cell_spans`: the same grid emit through a source that
reads raster placements and never rasterizes into or evicts from the atlas.
A row without cell metadata reports each glyph at the column its text starts
in. `terminal::HighlightReach` takes each run of highlighted visual cells
(selection and search together) and widens the fills at its ends over the
right-to-left or Arabic text drawn past them, inside both the pane rect that
clips its quads and the pixel columns its glyph scissor keeps; text drawn
across a whole run reaches on past it, in that run's fill, and two runs
reaching into one gap meet halfway. Selection runs carry the x their widened
sides moved to, and the outline traces those, joining runs only where moved
sides meet. Underlines, links and cursors stay on the cell grid, and other
left-to-right text, `bidi = false` and the alternate screen are untouched.

This repairs connector gaps, not proportional glyph widths, fallback
baselines, or contextual mark shaping. Preferring a metric-compatible Arabic
face (option D) remains a separate follow-up; font selection is unchanged.

## Render pass order

The renderer's per-pane text buffers, per-row shaping keys, style keys, and
titlebar caches are indexed by the process-global pane id carried in
`PaneView`. Visible pane order can change when a split is rotated, a tab moves
between windows, or a pane is re-tiled; the renderer swaps cache slots to keep
already-shaped rows attached to the same terminal pane instead of the same
screen index.

Font loading is also staged on the live renderer path. The bundled Regular face
is loaded during `Renderer::new` so the first visible frame can measure and draw
normal terminal text. Bundled Bold, Italic, and Bold Italic are loaded once the
snapshot contains styled text or the frame draws bold chrome (Settings, the
focused pane's title, a dialog, the media receipt or a media lane), then text
cache keys are invalidated so future shaping sees the complete family. Headless
screenshot paths still load the full family because they render a single static
image and do not benefit from a later warm-up frame.

Each frame uses the same wgpu render-pass encoder. Quads cover earlier
text; later text covers their pixels. Pane dimming covers cell backgrounds,
inline images and complete cards before terminal glyphs and decorations,
whose inactive colours already include the text contrast floor. The cached
inactive ink resolver checks partial glyph coverage in the surface's blend
mode, including output rounding, while retaining the original contrast cap
for intentionally faint program text. Active-pane
decorations stay in the cell pass below cursor quads. Color glyphs blend their
bitmap RGB toward the pane dimming backdrop in their shader, preserving bitmap
alpha. Preview lanes receive
their owning pane's dimming after all lane content is drawn:

```mermaid
flowchart LR
    clear["Clear color"] --> wallpaper["Wallpaper"]
    wallpaper --> base["Pane bases and terminal/chrome quads"]
    base --> outlines["Pane outlines"]
    outlines --> images["PTY images: sixel, Kitty, iTerm2"]
    images --> cards["Card bases and letterboxed posters"]
    cards --> owned["Card decoration and labels"]
    owned --> dim["Pane dimming"]
    dim --> decorations["Inactive terminal underlines and strikeouts"]
    decorations --> glyphs["Grid pane glyphs and inactive Legacy pane glyphs"]
    glyphs --> text["Chrome text and active Legacy pane text"]
    text --> cursor["Fallback cursors and focused cursor glyph"]
    cursor --> lanes["Preview lane surfaces, images and text"]
    lanes --> overlay["Lane dimming and scrollbar"]
    overlay --> chrome["Settings surfaces, pre-menu chrome quads, receipt image and toast surfaces"]
    chrome --> levels["Each menu level in turn: surfaces, quads, swatches, labels"]
    levels --> post["Post-level quads: picker caret and selection"]
    post --> labels["Chrome and settings text"]
```

Update toasts use a separate instance of the existing rounded-surface pipeline
for their body and two controls. Its bounded batch cannot consume media-control
capacity. It draws after the receipt image and before every open menu level, so
an open menu covers a toast; the toast's text is in the shared chrome-text pass
after the levels, cut out of each menu panel. Surface uploads are
retained and counted with the other pipelines. Shared toast geometry supplies
the rounded contour for pointer ownership and hover pauses, while accessibility
keeps rectangular control bounds.

**Cell-locked pane text.** In the default `text-renderer = grid` mode,
pane cell text is drawn by `glyph_pipeline`
(`crates/kettle-render/src/glyphpipe.rs`), an instanced glyph renderer that pins
every glyph to its grid cell (`pane_origin + col × cell_w`), the
Alacritty / kitty / WezTerm / Ghostty model. `build_pane` still shapes each row
with cosmic-text and reuses the per-line shaping cache, but instead of handing
the whole `Buffer` to glyphon, `emit_pane_glyphs` walks the laid-out glyphs and
emits one pinned instance each, rasterized through cosmic-text's own `SwashCache`
into a private mask+color atlas. Without pane dimming, the fragment shader
matches glyphon's
(mask = `sRGB→linear(fg) · coverage`, color = straight sample of an sRGB atlas),
so antialiasing, gamma and theme colors are identical. Ordinary glyphs differ
only in X position. Emoji presentation fits its ink to the cell rectangle
less a margin of 1/16 of the row (at least one pixel) above and below
(`fonts::emoji_box`), preserving aspect ratio. All images in an emoji cluster
share one fit of their combined ink bounds, preserving shaped combining-mark
offsets, and the fit lands on whole pixels (`fonts::fit_emoji_pixels`): each
image's edges are the union's scaled edges rounded, so touching images still
touch, and each keeps at least one pixel inside the fitted rectangle. Each
image is then rasterized at exactly that size (`emoji_raster`): a colour
bitmap face's largest strike up to 256 ppem, read unscaled, or an outline
drawn at four times the target (at most 512 ppem), averaged down by area as
premultiplied linear light. Bitmap glyph dimensions are checked from sbix/CBDT
headers before decoding, with the decoded pixel count checked again afterward.
Sparse CBLC source indices whose interpretation differs between parsers are
refused, retaining the shaped-size fallback.
COLR's encoded RGB is unpremultiplied before conversion to linear light and
premultiplied again after encoding. The output retains Swash's alpha encoding,
matching the normal `RasterGlyph::from_swash` upload, which passes its bytes
through unchanged (COLR premultiplied, PNG bitmaps straight). A glyph whose strikes are all above 256 ppem, or
whose source would exceed 2^20 pixels, has no bounded source and keeps its
shaped-size image. The atlas keys it as `SlotKey::Emoji { key, size }`
with the subpixel bins cleared; the shaped-size image is never uploaded, only
its placement, from a cache of at most 16,384 entries. The instance draws it
1:1, so the nearest-neighbour atlas sampler is exact. Both caches are dropped
with the rest of the glyph cache on any font size, scale or family change; the
fitted slots share the slot map's 131,072-entry LRU bound and the colour
atlas's growth and eviction. When a fitted image is unavailable the cluster
falls back to its shaped-size images scaled into the same place.
A one-column symbol drawn alone (`fonts::fitted_symbol`: the arrow, technical,
geometric, miscellaneous-symbol and dingbat blocks; never letters, box drawing,
braille or the Private Use Area's Nerd Font icons) whose ink passes its column
by more than an eighth of a column is centred in it, and scaled down at its
aspect ratio into the cell's emoji box when it is wider than the column
(`fonts::fit_symbol_pixels`), from an image rasterized at that size as above.
Before that, the row builder asks for a symbol's face: the configured font
when it has the symbol, else the system's monospaced face (Menlo, DejaVu Sans
Mono, Consolas), and for a text-presentation codepoint then the text-symbol
faces (`GraphemeTextCache::symbol_face`), ahead of cosmic-text's cascade,
which starts with proportional faces.
The emit records each emoji cluster's instance range, and each fitted
symbol's, by buffer line and grid column. A block cursor on that cell redraws those very instances through the
glyph pipeline's cursor buffer (a monochrome image takes the cursor text
colour) and hides the pane's copy, as it does for a built-in glyph, so moving
the cursor cannot change an emoji's size, crop or baseline. A cell the pane did
not draw as an emoji cluster, such as a replacement character, or a cluster of
more images than the buffer's eight, keeps the glyphon cursor pass. Cursor
images are resolved before the prepare gate. An unchanged emoji retains its
damage key; switching between pane images and glyphon vertices invalidates it,
so leaving an emoji cannot reuse stale glyphon vertices. This prevents glyph drift. Without
pinning, a glyph whose advance
differs from the cell width (fallback-font CJK / color emoji / some symbols,
ligature clusters, a mismatched-width bold/italic face) shifts every following
glyph off the `col × cell_w` grid that the selection highlight, cursor and mouse
hit-testing all use. `ShapedRow` cuts trailing U+0020 cells from the
shaping input. Interior spaces, spaces carrying combining marks, and other
space characters stay. An inked row gets one pad blank in each distinct
bold/italic face used by the cut cells, with attributes from `run_attrs` and
a fixed colour. These blanks preserve the maximum ascent and descent used
for the baseline, including when font variant families have different metrics.
A completely blank row shapes empty text. The row key hashes the retained
text and attributes plus the pad face mask, so recolouring only the cut
blanks leaves it unchanged. A changed row whose key another row had last
frame, as when output scrolls, takes a copy of that row's shaped line and
mark offsets, copied before any row is rewritten; one whose key an earlier
row has this frame takes that row's line once it is shaped. Only the other
changed rows are shaped. Background and decoration quads still cover
every cell. The grid pass has its own damage gate. Pane
text/style/geometry changes refresh glyph instances. A cursor blink changes
only what is drawn: the cursor's quads are built and uploaded in both phases,
and the off phase skips their instance range and the cursor-glyph pass at draw
time. A steady frame re-draws the retained instance buffer. A blink must never
invalidate or stale-draw ordinary pane glyphs.

**Combining marks the font does not place.** harfrust positions a mark from
the shaping font's GPOS anchors and, like HarfBuzz, places marks by combining
class only for a font with no GPOS table at all. A font with GPOS but no
anchor for a pair leaves the mark where its outline sits. On macOS the bundled
JetBrains Mono lacks U+0324, so cosmic-text shapes `Z\u{324}\u{308}` in San
Francisco, whose GPOS only kerns: its diaeresis stayed at lowercase height
inside the capital. `mark_fallback` (`crates/kettle-render/src/mark_fallback.rs`)
finds such marks once a row is shaped and laid out. A mark keeps its place
when the shaper moved it (any offset), or when a mark-to-base,
mark-to-ligature or mark-to-mark lookup that shaping applies anchors it: the
lookups of the GPOS features harfrust applies by default (`abvm`, `blwm`,
`curs`, `dist`, `kern`, `mark`, `mkmk`) and of any the user turns on, minus
those turned off, in any script. When one of those lookups is contextual,
every lookup counts, since the lookups it calls are not followed. `read-fonts`
reads the table; a table that cannot be read leaves the marks alone. Each mark
glyph is matched to a scalar of the cluster's canonical decomposition, through
the font's cmap or, for marks GSUB replaced one for one (JetBrains Mono's
`.case` forms), in canonical order when exactly as many remain; marks the
shaper composed into the base (`A\u{301}` drawn as `Aacute`) are found by
recomposing as harfrust does and are not counted. Its canonical
combining class (from `icu_normalizer`) decides its place, as in
HarfBuzz's fallback: above classes stack upward from the top of the base's
ink, below classes downward from its bottom, 1/16 em apart except the
attached classes, centred on the base's ink or aligned to its left or right
edge, double marks centred on the end of its advance. A below mark never
rises and an above mark drawn higher than needed sinks only halfway. Marks of
other classes (overlays, nukta, virama, fixed-position classes), marks with
no known scalar, emoji clusters and inkless bases such as a space are left
alone, and a mark anchored to a mark that moved moves with it.

The offsets are stored in ems per row in `pane_mark_shifts`, beside the row
keys, so steady frames and zooms reuse them and only a reshaped row recomputes
them. A row past the buffer's height, as while a pane shrinks ahead of its
terminal, has no layout yet and is placed once a relayout gives it one.
Outline bounds and GPOS answers are kept per glyph in a bounded `MarkCache`,
so rows of the same marks ask each question once; it starts over when the
feature settings change. The grid emit applies the offsets: the horizontal one
through the glyph's `x_offset` before cell locking, the vertical one to the
rasterized image in whole pixels rounded away from the base, and never more
than a quarter line past the row, so a long stack cannot cover the rows around
it. Legacy panes keep the shaper's placement, since glyphon draws most of
their text.

The focused block cursor's inverted glyph is a glyphon pass, and glyphon
places only a whole shaped buffer, so over a moved mark the pane's copy would
show beside an inverted one left where the font drew it. When the cursor's
cell holds a moved mark, `build_pane` runs the grid emit for that one cell
(`batching::moved_cell_images`), and the cursor pass draws those images, in
the cursor's text colour, as glyphon custom glyphs instead of the shaped
text. They have an atlas of their own (`cursor_marks`): glyphon asks again
for every cached custom raster when an atlas grows and panics on `None`, and
the shared atlas grows during prepares that cannot answer. The cursor's atlas
grows only in its own prepare, which keeps every mask it handed out, and is
replaced by a fresh one, ids and masks included, once it holds 4,096 rasters.
The images join the cursor glyph's damage key, and the cursor patch takes its
ink from them.

**Built-in box drawing.** With `builtin-box-drawing` on (the default), Kettle
draws box drawing (U+2500–U+257F), block elements (U+2580–U+259F), the
Powerline separators U+E0B0–U+E0BF, the triangles U+25E2–U+25E5 and braille
(U+2800–U+28FF) itself, as Ghostty, WezTerm, kitty and Alacritty do, instead of
taking them from the font, whose outlines overlap their neighbours at joins,
fall short of tall rows and dither shades. `build_pane` records each such cell
(its glyph, its colour after bold, dim, selection, search, contrast and
unfocused-cursor resolution, and its device-pixel rectangle) and gives the
shaper a blank in its place, so the font's glyph is never drawn, never joins a
ligature and never chooses a fallback face for the row. A cell with combining
marks or two columns keeps the font. `crates/kettle-render/src/builtin_glyphs.rs`
rasterizes a coverage mask exactly the size of the cell's pixel rectangle, whose
edges are snapped the way the rasterizer fills the cell's background quad
(`pixel_edge`): first to the rasterizer's 1/256 px vertex grid, then to the
pixels whose centres it covers. Neighbouring cells therefore tile at any
fractional cell size, including edges just past a pixel centre. Light
strokes are the face's underline thickness rounded up to whole device pixels
(at least one) and heavy strokes twice that; each is placed by one integer rule
from the cell's width or height alone, so lines in a column or a row land on
the same pixels in every cell and join without seams or doubled antialiasing.
Double lines are two light strokes with a light gap. Arcs, diagonals and
Powerline curves are antialiased, and arcs meet their straight arms on pixel
centres where the curve has the line's full coverage. Shades are even
25/50/75% coverage. The masks share the glyph pipeline's mask atlas and its LRU
slot cache under a `SlotKey::Builtin` key (glyph, cell pixel size, stroke
widths), so steady frames rasterize nothing and a font, size, scale or
cell-size change clears them with every other slot. `emit_pane_glyphs` emits
them in both text renderer modes; Legacy panes otherwise drawn by glyphon get a
glyph range of their own for them. A per-pane hash of the recorded cells joins
the pane's text damage, since a change to them reshapes nothing. Under a focused
block cursor the cell's glyph is drawn again in the cursor text colour from a
one-instance cursor buffer in the glyph pipeline, at the place in the pass
order where the glyphon cursor glyph would be, and only in the blink's on
phase. During that phase, with no IME preedit, the normal pane instance for
the cursor cell is omitted and disjoint scissors exclude its pixel rectangle
from normal Grid and Legacy text, including neighbouring font overhang.
The mask, cursor instance and exclusion share the same quantized cell bounds.
Partly covered pixels (a shade, an arc's edge) therefore show only cursor
colours, while decorations, images and pane outlines keep their original pass
order. The off phase and IME restore normal pane ink. The cursor instance only
looks up the slot the pane resolved for the same cell and never allocates: it
is resolved after the pane instances are uploaded, when an allocation could
evict a slot they still draw from. Built-in masks do not use glyphon 0.12's
custom glyphs: a growing glyphon atlas re-rasterizes every cached custom glyph
through whichever `prepare` grew it,
and panics when that prepare has no rasterizer, and Kettle's chrome renderers
share one atlas. Moved-mark cursor images instead use the dedicated atlas
described above.

Legacy panes containing emoji and inactive Legacy panes also use this glyph
pipeline, retaining glyphon's
continuous positions instead of pinning to cells. Glyphon's color shader does
not accept a tint, so this route keeps bitmap dimming separate from the
contrast floor applied to ordinary text. Focus and dimming settings participate
in the glyph damage key, including when text colours stay at the contrast floor.
Grapheme-mode rows use their explicit cluster positions in both renderer
settings. Emoji ZWJ and skin-tone sequences require one visible raster image;
unsupported compositions draw one replacement while grid text stays intact.
Non-emoji ZWJ clusters retain all their shaped images.
The sizing changes do not alter grid rectangles, so pointer hit testing,
AccessKit, `ctl ui_geometry` and terminal IME placement retain the same cells.

Every GPU upload goes through `upload.rs`, which holds the renderer's only
`write_buffer` and `write_texture` calls. Each pipeline keeps an exact CPU copy
of what its buffers hold and writes only the bytes that changed, so a frame
whose content did not change, a blink edge included, writes nothing to the GPU.
The grid's glyph instances keep no copy, since they are uploaded only behind
the grid's own damage gate. This matters for memory on macOS: every buffer
write copies through a staging buffer with a blit, and the Apple GPU driver
keeps its blit pool (about 112 MiB, counted in the process's footprint)
resident while frames keep blitting; one 16-byte write per frame is enough to
hold it. The render pool (about 168 MiB) stays while any frame draws.
`ui_geometry.render_uploads` counts what a window has written, and a source
guard fails on any upload outside `upload.rs`.

Where the CPU and GPU share memory, instances that did change skip the queue
too. The renderer asks wgpu for `MAPPABLE_PRIMARY_BUFFERS` only on a Metal or
Vulkan adapter that is integrated or software, and never on Windows, where
the path is untested: on a discrete GPU a mapped vertex buffer sits in system
memory and every draw reads it across the bus, and GL cannot map one. On such a device the quad and glyph pipelines write
their instances through a `MappedRing` of up to three vertex buffers. The CPU
copies a frame's instances into a mapped spare, unmaps it and draws from it,
and maps the buffer it replaced again; wgpu completes that map only once the
frames that drew from it have finished. The renderer polls after the main
and menu glyphon prepares, immediately before instance uploads. Metal can
have three drawables outstanding at that point. The ring's three-buffer cap
bounds memory; callbacks, rather than frame-count assumptions, control reuse.
When every spare is still in flight or a new spare's GPU budget reservation
is refused, data that fits goes through the queue into the unmapped current
buffer. This keeps text drawing under budget pressure. A missing or smaller
current buffer still fails the upload without exceeding the budget. In grid mode, pane text no
longer forces the glyphon prepare, since it is not a glyphon area there and
the prepare rewrites the chrome's vertices through the queue. So a pane that
keeps printing cached glyphs on Apple silicon can draw each line without a
blit when a mapped spare is available. Queue fallback can retain the blit
pool; its release while output continues must be established by measurement. A glyph drawn for the first
time, a changed chrome label, and the cursor over a visible glyph still write
through the queue. `render_uploads` reports `mapped_uploads`, `mapped_writes`
and `mapped_bytes`, plus `chrome_prepares` for main/menu prepares, excluding
the cursor renderer. Buffers retain their high-water capacities. A dense 6K
window with about 39,000 glyphs can retain three 4 MiB buffers, compared with
about 3.6 MiB for the previous single glyph buffer. The 120x36 gate grid does
not measure this large-window cost. `text-renderer = legacy` keeps the continuous-glyphon pane path
(pass 4) as a rollback escape hatch; pass 3 is then an empty no-op.

The pane and chrome quad layers (`pane_bases`, `quads`, `pane_dimming`,
`text_decorations`, `overlay_quads` and `menu_quads`) differ only in
blending, and the three image
layers (`bg_imgs`, `imgs` and `media_receipt_img`) not at all. A renderer
therefore compiles one replacing and one blending quad pipeline and one image
pipeline (`SharedPipelines`), and each layer keeps only its own uniform, bind
group, instance buffer and, for images, texture cache and budget
reservations. That is 3 quad and image pipelines per window instead of one
per layer. The
offscreen self-test and `--screenshot`, which draw one frame, keep the
standalone constructors. glyphon already shares one pipeline between the
three text renderers through its `Cache`.

Pass 0 is the **background (wallpaper)** in its own pipeline, drawn at the very
back so the cell/chrome quads (pass 1) composite *opaquely on top* of it, the
standard kitty / WezTerm / Alacritty layering. The wallpaper lives in `bg_imgs`
(a decoded image texture), separate from the **inline** sixel/kitty/iTerm2
images in `imgs` (pass 2, which sit over cell backgrounds). Drawing the
wallpaper after the quads would hide every cell background under an opaque
wallpaper. The chrome strips resolve an opaque fill via `chrome-background`
(theme / auto-from-wallpaper / black / white), so the animation cannot bleed
through the tab bar / status bar.

**Procedural starfield.** When `background-type = starfield`, pass 0 instead
draws `starfield` (`crates/kettle-render/src/starfield.rs`), a fullscreen
triangle showing a slow forward-flight star field. Once per frame the CPU
resolves each star's position, size, and brightness from a continuous clock and
uploads them with the resolution in one uniform. The WGSL fragment shader only
computes each pixel's distance and glow falloff. It is a **fixed built-in
example**. The look (speed `0.009`, `NSTARS = 55`, glow, and the fade-in: center
stars fully invisible, cubic `prog³` proximity ramp) is baked into constants in
`starfield.rs`, not config-driven. With no decoded frames it needs ~zero memory,
stays true-color (no GIF banding), loops perfectly, and is crisp at any
resolution. It is mutually exclusive with `bg_imgs` and composites identically
(chrome opaque on top). The animation tick reuses the GIF machinery via a
**synthetic fps clock**: `bg_current_frame_index` / `bg_anim_interval_ms`
quantize the continuous drift to a ~10 fps cap (`STARFIELD_FPS`), so the
existing edge-trigger + wake-scheduling in `App::about_to_wait_inner` advance it
at low idle cost. The clock that places the stars stays continuous, so each
repaint shows the exact position. The animated background (starfield or image)
plays by default even when unfocused, but the event loop **freezes the wake
when the window is minimized or occluded** (`window_occluded` +
`is_minimized`), so a hidden window costs zero idle. Reduced motion holds it:
before it schedules or draws a frame, the app passes `motion_allowed` to
`Renderer::set_background_motion`, which stops the shared `background_clock`
at that moment, so a repaint shows the same frame and `background_is_animating`
asks for no wakes. When motion returns, each clock moves on by the part of the
pause it lived through (`resumed_clock`): playback resumes from the held
frame, and an image decoded during the hold starts on its first frame.
`background-animation = off` still shows frame 0.

The **settings overlay is mouse-driven**: `kettle_render::settings_hit_test`
recomputes the panel geometry from the SAME `settings_display_lines` + panel math
the draw uses (single source of truth) and maps a cursor position to a category
tab / field row / outside; `App::settings_mouse` dispatches that into the existing
`settings_adjust` (left-click = cycle forward, right-click = back, wheel =
adjust). The Background settings page edits the image path through an inline text
prompt (`SettingsTextEdit`) and gates inapplicable rows (`settings::field_disabled`).

The menu chrome and menu text passes own the right-click context menu so its
labels land **on top of** the panel background. If a level's opaque rounded
panel surface drew after its labels, in the dimming pass (`overlay_quads`) or
a later surface batch, it would paint over them and leave the menu blank.

Each open menu level, and a picker's card, is a rounded panel (about 10
logical pixels) on a shadow of four concentric low-opacity rounded layers,
with the highlighted row drawn as an inset rounded selection, and a prelit row
(one a hover lights without selecting) as the same inset at half its accent. A picker whose
results overflow also gets a decorative scrollbar thumb, a rounded pill in the
gap between the selection's right inset and the border, drawn after the
selection; its rows fill the panel from the header down, since pickers scroll
with the keys and the wheel and keep no arrow strips. The wheel scrolls the
list only (`PickerView::scroll`): the selection stays while it is in view, and
one the list scrolls past moves to the nearest row in view the wheel may
select, or to the first one past a view that holds none, such as a one-row
view on a group heading, so each detent moves the list on. Each frame records where it drew the list (`remember_picker_scroll`),
and the keys move it from there only as far as keeps the selection in view
(`picker_scroll_offset_from`). The panel's
border is blended over the panel colour and drawn opaque, because the shader
leaves the fill out of the border band; a translucent border would let the
level beneath show through the edge. These are
`RoundedSurface` instances from `overlays::menu_level_surfaces`; separators,
the picker's header divider and a context menu's scroll arrows stay flat quads. The scene
pass draws the levels root first, one layer each: the level's surfaces, its
quads, its swatches, then its labels in a `TextRenderer` of its own
(`menu_level_text`, ranges in `menu_level_draws`). A submenu therefore covers
its parent's selection, labels and edge wherever it overlaps them, shadow
included, as it does when clamped against the window edge. The chrome quads
queued before the first level, the receipt thumbnail and the toasts draw before
the levels, so an open menu covers them; their text, in the shared menu text
pass (hint labels, receipts, completion, toasts), still draws after every level
and is cut out of each panel, a picker's header included. Only the radii, shadow and
selection inset follow the scale factor: rows, paddings, hit testing and
screen-reader bounds keep `menu::row_height` and the row walk
`context_menu_row_rects`, which the UI's tests hold to the painted rows.

The theme picker's card also holds a footer under its rows
(`ContextMenu::picker_footer`, `crates/kettle-render/src/theme_picker.rs`): a
sample of the highlighted theme with its contrast readout, and a status line
with the theme mode, both sides' themes and a minimum-contrast button. The UI
fills in `ThemePickerFooter` from the config and decides, with
`theme_footer_height` and the footer's own minimum columns, whether the card
and how many status lines fit; kettle-render owns the words, layout and
colours, so painting, the button's hit test and the footer's AccessKit text
all come from `theme_footer_layout` and `theme_footer_description`. That text
is a `Role::Label` built by `static_text_node`, which sets it as both label and
value: the locked adapters name a label from its value on AT-SPI and UI
Automation and show its label as the value on macOS, so a label alone reads
as an empty name to Orca and Narrator. Each side
on the status line is a `slot_chips` target in that layout, and the same rect
is its AccessKit radio button's bounds (`theme_footer_slots` gives its words);
the two radios sit in one radio group, and the layout's `contrast_button` rect
is an AccessKit button whose click runs `step_picker_contrast`, as a press does.
The footer's nodes take the top indices of the picker's id range, above every
row's. A press, Tab or a screen reader's click sets `ThemePickerState::slot`, which
re-seats the list on that side's theme but leaves the preview's baseline
alone; at Enter, `theme_commit_plan` picks the key to save and, for the side
the window is not on, leaves the baseline so the closed picker puts the
window's theme back. When the system or the schedule switches sides under an
open picker, `App::wear_followed_theme` rebases that baseline on the new
side's theme, so Esc and such an Enter put back the side the window wears
now. Sample
text goes through the same `MinimumContrastCache::resolve` as cell text. The
card, its palette squares, marks and the button outline are swatch-layer
rounded surfaces; each footer line is a rich-text buffer whose words and
colours feed the chrome damage hash, because a new value or sample can change
a line in place.

The cursor pass draws the inverted glyph **under a focused solid
block cursor** in its own 1-glyph renderer, on top of the block quad and the
pane text and card layers, and below lanes, menus and the paste receipt, so
an opaque overlay hides the whole terminal cursor. Decoupling it from the pane text buffer — rather than
recoloring the glyph in-place — means a cursor blink leaves the pane
buffer byte-identical, and because the cursor glyph is prepared in both blink
phases too, a blink edge prepares no text at all. The **damage gate** can skip
the expensive
whole-viewport `text_renderer.prepare` (which re-encodes every visible
glyph's vertices) and its paired `atlas.trim`: `build_pane` reports
whether any row reshaped, and `prepare` runs only when a pane row
changed, a chrome label changed, or a text overlay is open. The 6–9
passes are cheap no-ops while idle (empty/unchanged buffers). The
`TextRenderer` instances share one `TextAtlas` and `Viewport` —
glyphon batches glyphs by atlas, not by renderer, so each pass reuses
already-cached glyphs (the cursor glyph is part of the visible pane
text, so its bitmap is already resident).

Terminal highlight ink resolves after ANSI, hyperlink and dim attributes,
against the opaque fill actually painted. Readable user ink precedes readable
cell ink; automatic fallback chooses the highest contrast of the theme's
selection foreground and neutrals plus white and black. A focused selection
fill short of 3:1 moves only in HSL lightness
(`color::with_min_contrast_same_hue`). `theme::PaneSelectionFills` resolves
the focused and unfocused fills once per pane frame against the default
background, and the row's selection quad paints that fill. A selected cell or
non-current search match keeps it wherever it meets the fill's ratio (3:1, or
2:1 unfocused) against the cell's own background; only a cell it does not
separate from resolves a fill against that background, painted over the row
quad, and its ink resolves against that fill. A selection over a status line
therefore stays one colour, and a plain selection draws one quad per row.
The unfocused fill is the grey nearest the background that reaches 2:1, kept
between the background and the focused fill and at least 1.3:1 from the
focused fill (`SELECTION_FOCUS_SEPARATION`), so it gives up 2:1 where the
focused fill stops short.
The desktop behind a translucent window is not known to the renderer, so
`theme::selection_backdrop_alpha` decides whether one shows at all (not on an
opaque surface, a covering wallpaper, or a window the OS draws opaque, which
kettle-ui reports as `Overlay::window_opaque` from macOS Reduce Transparency).
When one does, the row fills are measured against the background over white
or black (`theme::selection_contrast_target`), whichever leaves the selection
less contrast, unless that composite passes the selection, when they are
measured against the background itself; the focused fill strengthens away
from it on its own side, only while its text keeps 4.5:1 and its light or
dark ink. Default cells are still recognised by the
background colour as drawn. In a dimmed split, highlights
resolve against backgrounds as the pane dimmer shows them, because highlight
fills paint above the dimmer. A link underline on a highlight reuses the
cell's resolved text ink. Per-frame colour caches include these decisions and
both selection fills. Highlight fills in dimmed splits and highlight
decorations use the post-dimmer decoration pass, with fills before underlines
and strikeouts. Unfocused cursors use steady quads
outside the focused cursor's blink range; `unchanged` solid cursors recolour
their pane glyph directly. Only the focused blinking block uses the separate
cursor-glyph renderer. Live cursor defaults and clipboard padding policy stay
in the terminal engine; Kettle's bounded copy helper applies the same policy
to manual copy, copy on selection and vi yank.

Chrome text is different: Kettle chooses it, so it is held to its floors on
screen. A surface left at alpha `a` shows its stored pixel plus `1 - a` of
whatever is behind the window, which can be anything from black to white. The
stored pixel is `a` times the colour with straight alpha (how macOS is
presented) or on a plain target, and the encoding of `a` times its linear light
when premultiplied on an sRGB target; `color::Backing` takes the darker over
black and the lighter over white, so it covers every path. macOS shows a
translucent window a few levels brighter at both ends than that, so there the
backdrop is lifted by `color::MACOS_BACKDROP_LIFT`, derived from one
dark-appearance capture in the 6.0.0 comparison; elsewhere
`PLATFORM_BACKDROP_LIFT` is zero. `Colors::on` floors an ink chosen against
the surface's own colour against both extremes, one 8-bit level wider each way
for the GPU's and the window server's rounding. The ink stays on its side of
the surface, so light text stays light. An opaque surface is unchanged, and an
ink that already clears both extremes does not move; Linux's default 0.99
window is translucent, so inks resolved exactly to the floor there move by up
to 7 levels. The active horizontal tab is the terminal surface at the window's
opacity. Where no ink can clear the text floor over that span,
`chrome::text_surface_alpha` makes it more opaque, by at most
`MAX_TEXT_SURFACE_RAISE` (0.1) and only over a solid background; over an image,
starfield or transparent background, and past the cap, the text is best effort.
At the default 0.86 that raises three mid-tone themes, five on macOS. The search
bar, which was 98% opaque, is drawn opaque over a translucent terminal in the
colour it has over the theme's background, so its labels do not depend on the
backdrop. Horizontal tabs show configured go-to-tab shortcuts in hover tooltips and fade in keycap peek badges (`0`–`255 ms` hold, clipping overlapping title bounds, or snapping at `255 ms` under `reduce-motion`) while holding a matching go-to-tab modifier rather than reserving inline hint lanes, so resting titles stay centered whether focused or unfocused. These labels are swept over every bundled
theme at 0.86, 0.7, 0.43, 0.99 and opaque in `chrome_contrast_sweep_tests`.
The tab accent bar, the jump-to-bottom pill's fill and terminal text, including
`minimum-contrast`, are still resolved against the opaque colour.

### Cursor patch

`Renderer::present_cursor_patch` (`crates/kettle-render/src/cursor_patch.rs`)
renders the pixels a blinking cursor changes, so a Core Animation layer on
macOS can blink them while Kettle submits no GPU work. It runs right after an
off-phase frame is on screen and never changes what the window shows. It
encodes the same scene twice more into small targets that hold only the patch
rect, cursor on and cursor off. Both are `encode_scene_pass` with a window:
the viewport maps the whole scene 1:1 with the window's top-left at the
target's origin, so every pipeline keeps its full-size screen uniform, the
glyph pipeline's pane scissors move with it, and nothing is uploaded. A combine
pass writes the on pixel at alpha 1 where the two differ and transparent black
elsewhere, into a drawable of the layer's `CAMetalLayer`
(`attach_cursor_layer`, a second wgpu surface in the main surface's format).

Composited over the off frame, the patch is the on frame: an opaque pixel is
the on frame's, and a clear one shows the off frame, which equals the on frame
wherever the cursor changed nothing. So the mask needs no prediction of what
the cursor rasterizes to. The patch rect is the cursor quad's pixel bounds
united with the inverted glyph's ink (placed as glyphon places it), at most
four cells a side. Only Apple Metal adapters may present a patch;
Intel/AMD Macs return `Ineligible(UnmeasuredGpu)` until their rasterization
has been measured. The result is exact under three conditions, and a frame
that may break one reports a `CursorPatchIneligible` reason and keeps GPU
blink:

- Every changed pixel is opaque in the on frame. On a translucent window, one
  whose surface is `PreMultiplied` or `PostMultiplied` and whose scene is not
  proven opaque, an inverted glyph whose ink leaves the block breaks this.
  An `Opaque` surface shows the scene's colour and ignores its alpha, so the
  patch's on colour at alpha 1 is exact there. Where every changed pixel has
  alpha 1, premultiplied and straight colour agree, which is why the one
  combine serves all three conventions; `Auto` and `Inherit`, which leave the
  convention to the platform, are ineligible.
- The small targets hold exact crops of the full frame. On an Apple M5 Max
  flat quads and nearest-sampled glyphs on whole pixels crop exactly, except a
  quad edge within 1/256 px of a pixel centre: the rasterizer snaps vertices to
  1/256 px, and the offset viewport rounds them differently before the snap.
  Linearly filtered images, the outlines' SDF antialiasing and the starfield's
  fragment position do not crop exactly, so an image or outline over the patch,
  a wallpaper and the starfield make a frame ineligible.
- The combine's sRGB decode and re-encode returns every byte, measured for all
  256 values in RGBA and BGRA.

The patch targets are cached by size (two textures of the patch rect, a few
tens of KiB at most for a normal font) and freed with the layer. The first
hand-off and every patch-size change configure the layer surface. wgpu waits
for the shared device to become idle during configure, so another window's
GPU work can delay the UI thread. C2's latency gate must cover a hand-off
after a cursor shape or ink-size change.

Validation scopes cover configure and patch resource creation, encoding and
submission. A validation failure clears the cached configuration; rejected
submissions also drop the patch pipeline and targets. The acquired drawable
is discarded before present. Core Animation keeps the last presented patch
after a failed hand-off or detach. The UI must hide the layer unless the
latest call returned `Presented`; detach does not clear its contents.

C2 calls `present_cursor_patch` after an off-phase `Presented` frame, with
the same config. Renderer geometry and compositing setters invalidate that
frame record. Headless tests substitute an offscreen capture for a present.
The UI owns layer visibility, geometry, animations and synchronized exits.

## macOS cursor blink layer

A blinking cursor draws a frame every half-period, keeping the GPU driver's
render pool active. On macOS an eligible idle cursor can instead blink in a
Core Animation layer, with `macos-cursor-blink-layer` on by default.

- **Hand-off.** `about_to_wait_inner` marks an edge that hides the cursor as a
  hand-off when the half-period before it drew nothing but its own blink frame,
  and nothing else will draw soon: no bell, program or background animation,
  autoscroll, resize chip, media receipt or completion timer, no IME preedit,
  no modal holding the cursor steady, and no deferred output, screenshot,
  resize, frame recovery or accessibility update
  (`cursor_blink::handoff_allowed`). That edge's frame is the hand-off frame:
  the renderer first presents the off phase as usual. The app then calls
  `present_cursor_patch` with that frame's config to render the cursor patch,
  the pixels that differ between the on and off phases, into a small
  `CAMetalLayer` directly above wgpu's Metal layer (`macos_cursor_layer`,
  installed at the first hand-off). Only `CursorPatchOutcome::Presented(PatchRect)` permits showing the layer.
  Ineligible and failed results keep it hidden; a lost surface retires the
  layer so a later attempt can attach it again. After a successful patch, the layer moves
  over the cursor and a discrete opacity `CAKeyframeAnimation` blinks it:
  hidden for the first half-period, then alternating, for exactly the
  half-periods the GPU scheduler would still have blinked before
  `cursor-blink-timeout` (`cursor_blink::layer_plan`). The animation ends on a
  hidden half-period and the layer's model opacity is 1, so the cursor then
  rests visible with no wake, as the GPU blink stops on its visible phase.
  Kettle presents nothing and does not wake for the blink. The driver can
  then release its render pool. After a restart the first edge that hides the
  cursor is the end of its hold, so the layer never animates a hold: its plan
  starts where the hold ends, and a restart during a layer blink ends it with
  an exit frame that draws the new hold.
- **Entry needs no synchronization.** The animation starts hidden, so the
  patch first shows at the next edge. A frame arriving more than half a
  half-period after its edge keeps GPU blink, leaving time for the drawable.
- **Exit.** While the layer blinks, the scheduler neither flips the phase nor
  wakes for it, and any frame ends the blink. `redraw` first materializes the
  phase the animation shows (`cursor_blink::materialize`, which replays the
  scheduler's edges with on-time wakes), unless a writer changed `last_blink`
  since the hand-off (`reset_blink_phase`, a DEC mode 12 change), whose phase
  wins. The exit frame then presents with `presentsWithTransaction` inside one
  explicit `CATransaction` that also hides the layer, so new content never
  shows under a stale cursor and the old frame never shows with no cursor.
  `reset_blink_phase` requests that frame while the layer blinks, so a layer
  blink never outlives new activity. Turning the key off retires the layer
  after a presented exit frame.
  Focus loss, occlusion, a size or scale change and a renderer rebuild hide
  it immediately. A resize stretches the Metal layer's last frame until the
  resize's own frame presents, which may retry, and a scale change makes the
  patch the wrong size. Either can leave the cursor absent until the next
  frame, since a patch that no longer matches the frame beneath would show
  misplaced.
- **Transactions.** `redraw` runs from winit's before-waiting run-loop
  observer, which fires after Core Animation's own commit observer, so a change
  left to an implicit transaction would wait for the next wake. Every layer
  change therefore runs in an explicit transaction with implicit actions off,
  then flushes. The layer has no delegate and the animation no completion
  block, so nothing calls back into the app.
- **Exactness.** The patch holds opaque pixels only where the two phases
  differ, so compositing it over the off frame reproduces the on frame byte
  for byte, and over the on frame changes nothing. The layer shares the Metal
  layer's pixel format, colorspace and scale, and sits on device-pixel edges.
  An inverted glyph that overhangs a block cursor in a translucent window has
  no opaque on-phase pixel to show, so the renderer reports the patch
  ineligible and GPU blink continues. A refused hand-off waits for a frame
  other than a blink frame before retrying. Hidden, offscreen and vi cursors
  do not request patches.
- **Fallback.** A layer or surface that cannot be set up logs once under
  `kettle::cursor_blink` and keeps the GPU blink for that window. Linux and
  Windows keep the GPU blink.
- **Diagnostics.** `ui_geometry.cursor_blink` reports who draws the blink, the
  patch rect, the phase the screen shows and the layer's counters. Reading it
  draws no frame, so it can watch a layer blink without ending it.

The private `cursor_exit_log` observer binds the launch's initial pane to its
native NSWindow number before the first frame. It emits one capability line,
then counts accepted nonmodifier native key-downs in that window from one.
Calibration consumes sequences 1 through 6. Input routing retains the actual
pane and sequence when that key requests an active-layer exit. Coalesced keys
keep the first requester's identity; later keys still consume sequences.
Other windows, key-up, PTY bytes, control requests and redraws never increment
this counter. Every counted key gets exactly one record. A key that cannot
end a layer blink (calibration, an inactive layer, an unknown pane) gets an
`input` record at once. So does a key coalesced into another key's frame, a
pending key whose layer is hidden without a frame, and a key whose frame
presents untimed. An eligible key that asks for no frame is recorded at the
next key or before the event loop waits. Extra input therefore stays visible
to the harness even when it ends no blink.

A successful joined exit records `CLOCK_UPTIME_RAW` at `redraw` entry, before
phase materialization and scene preparation, and after `end_exit_frame` has
restored synchronized presentation, committed and flushed the transaction.
Formatting and the single stderr write follow that endpoint. Failed frames
emit nothing and retain the requesting key for a retry. Exits no key caused
emit no wire record. The observer does not change scheduling or layer ownership.
Records retain duplicate submissions and extra keys for the harness to reject.
`total_frame_us` rounds the complete frame duration up to microseconds; the
existing aggregate still measures its original render/transaction region.
The wire is inert off macOS. Disabled hooks check a cached boolean and perform
no context reads, clock queries, formatting or writes.

## Threading model

Profile menus and actions on every platform read one event-loop-owned
`profile_inventory` cache, including the new-tab dropdown, terminal Profile
submenu, command palette, profile cycling and macOS menu bar. One owned worker
runs the bounded `Config::try_list_profiles` scan at startup, on config reload,
and after five-second idle polls to notice profile additions/removals that do
not touch the active config; a stalled scan has no completion-time guarantee.
A one-slot request channel coalesces invalidations, and a single latest-result
slot coalesces event-loop notifications. Redraw and pointer
dispatch only construct a menu from the latest completed cache. Completion updates
the inventory and native macOS menu model only. Open in-app menus and palettes keep
their opening snapshot, including rows, query, selection, typeahead and all saved
parent viewports; reopening takes the latest completed cache. Before the first
successful completion, non-action localized menu status and a pinned palette
status band explain that no completed profile snapshot was available at opening.
The band includes the full reopening explanation and Run/Select/Esc guidance;
it wraps independently of the editor and stays outside ranked actions and result
scrolling. The renderer's optional `ContextMenu::status` owns measured lines and
shared band/header/card bounds for painting, pointer containment, accessibility
dialog bounds and control diagnostics. At constrained heights the palette can
drop supplementary guidance, use compact status, or replace the decorative
input prefix with Esc when a status band cannot fit. The full accessible
explanation remains available. Ready snapshots have no band and retain the
existing picker layout. Accessibility also retains its independent full
input description and polite Status node.
The first successful completion publishes readiness even for an empty result.
Failures are logged and retain the last successful cache, including an
unconsumed successful worker result. Before any success, failures leave the
snapshot unavailable; Next/Previous Profile does not claim that no profiles
exist. The fallible config enumerator preserves the existing file/name
validation, link following, sorting and scan/profile caps. A missing profiles
directory is an empty scan; other root lookup, directory access, iteration,
metadata and cap failures return errors. Successful scans may also be empty. The Vec-returning
`Config::list_profiles` remains the compatibility wrapper for CLI callers and
returns an empty list on error. No permission repair policy or cap is added.
Shutdown disconnects the inventory worker without waiting on a potentially
stalled filesystem. Separate-process profile launches acquire one nonblocking
validation permit shared across all windows of an App; occupied admission
reports a localized notification. The launch worker revalidates exact name
membership with `Config::try_list_profiles` before spawning. RAII returns
admission on validation/spawn/thread-start failure, and a successfully started
child is retained before admission is released. The same already-started
worker then waits for that child independently of the validation permit, so
long-lived profile windows do not block later validations. There is no scan
completion-time guarantee or new limit on profile files or live children.

The [2026-11-01 scaling diagnostics](SCALING-2026-11-01.md) retain the current
per-pane readers, renderer-owned font systems and bounded search slices. The
host did not qualify for calibrated standings. Thread and process-memory
observations, the incomplete 64-PTY campaign and pending-search controls do not
justify a shared read pump, shared mutable font system or search worker. This
is a decision to defer those changes pending measurements, not a performance
non-regression claim.

- **Main thread** — winit event loop, *all* GPU work, every window's
  tab/split tree (the `windows` map; dispatch is take-out/put-back, see
  above), input encoding, search/SSH overlays, session save/restore,
  cursor-blink and visual-bell timers (scheduled via
  `ControlFlow::WaitUntil` only while something animates, so an idle
  terminal does no work). The blink itself counts as animation, so it stops
  `cursor-blink-timeout` after the last keystroke, paste, focus change,
  pointer press in the terminal, or settings change, always on its visible
  phase. A selection drag holds the cursor solid (`cursor_held_steady`) and
  its release restarts the blink. Output does not restart it,
  as in kitty and Alacritty. Every restart goes through `restart_blink`, which
  shows the cursor and records the phase's edge one half-period ahead
  (`cursor_blink::restart_edge`). The next edge falls a half-period after the
  recorded one, so the cursor stays visible for one whole period before it
  first goes dark, and the half-period cadence resumes there. The scheduler's
  wake counts to the edge itself (`cursor_blink::wait_for_edge`), so the hold
  costs one wake, at its end. A DEC mode 12 change restarts the phase the same
  way but leaves the timeout running. Blink phase advances at the timer edge
  before the redraw request, so a delayed Wayland frame callback cannot enqueue
  the same phase repeatedly. On macOS an idle window hands the blink to the
  window server after one quiet half-period and stops waking for it (see
  "macOS cursor blink layer"). Empty `Ime::Preedit` events normalize to absent
  state and
  do not reposition IME or request another frame unless visible preedit state
  actually changed. Terminal preedit has an opaque layer above terminal and card
  text. Its background follows the larger of the terminal-cell width and shaped
  text width, with glyphs clipped to that background and the pane. During
  composition, a visible terminal cursor becomes a thin caret so a solid block
  cannot hide the composition glyph. The visual bell is per pane: `drain_events`
  stamps each
  ringing pane in `WindowState::bell_flashes`, the frame builder turns each
  stamp into a `PaneView::bell_flash` ramp (`bell_flash_ramp`: instant on,
  quadratic ease-out over `BELL_FLASH_DURATION`), the idle loop keeps the
  ~30 fps wake alive while any stamp is younger than that and drops expired
  stamps with one erasing repaint, and `kettle-render` washes only that
  pane's rect under its text at `bell_flash_alpha`, which converts the
  configured CIE L* step (`bell-flash-intensity`, scaled by the ramp) into a
  linear-light alpha via `perceptual_wash_alpha` so every theme moves by the
  same visible amount.
- **The focused-bell mark** — a bell in the focused pane of the active tab
  sets `Pane::focused_bell` (for `bell = visual` or `both`), which marks the
  active tab (`classify_tab_activity`), the pane's titlebar and, with no
  strip, the native title. `record_bell_answer` clears it when the pane
  accepts a key, IME commit or paste, a pointer press in the pane clears it,
  and `App::sync_focused_bell`, run on every drain and window dispatch,
  clears it on any pane focus has left and repaints when the marked pane
  changes. OS window focus never clears it. The flash is held back by
  `motion_allowed` (`bell_flashes`); the mark is not.
- **Program notifications are routed before they reach the desktop.** OSC
  9/777 and `kettle.notify` go to `App::notify_from_program`. Their text is
  sanitized there (`notification_router::sanitize_text`: controls and bidi
  formatting characters removed, whitespace collapsed, capped at grapheme
  boundaries), as is the source tab title. `notification_router::Router`
  applies a per-source 2 s cooldown, which folds a burst into its newest
  message with a count and delivers it when the cooldown ends
  (`take_due`, woken by `next_due`), and 5 s identical-message suppression,
  both before `route` picks a toast (some Kettle window has focus) or the
  desktop (none has). A toast joins the window's `notification_toast::ToastQueue`
  (one visible, three waiting; repeats and overflow are counted on toasts,
  never by evicting the visible one), is painted through the update toast's
  painter as one of the overlay's notices, and keeps its time in the update
  toast's `ToastClock`. A paused clock (hover or assistive focus) reports full
  opacity, and resuming leaves at least three seconds, so a toast caught
  mid-fade shows whole and later fades from the start; each tick compares
  the opacity drawn before it with the one after and repaints once when a
  pause changed it (`ToastClock::needs_frame`). A desktop delivery is
  remembered in `PendingDesktop` (64 entries, 60 s) under the id the worker reports
  failures with, so a refused or failed one is queued as a toast in its own
  window. No path logs or stores the text.
- **One process-wide desktop-notification worker** — every OSC 9/777, Lua,
  command-completion, and internal diagnostic toast enters a 64-message
  `try_send` queue. The worker preserves order while calling the OS backend.
  Notification services are allowed to block or fail without holding winit's
  event loop; saturation drops later notifications and logs once per saturated
  interval instead of freezing terminal rendering, input, or control replies.
  Backend panics are caught per message so one platform failure cannot silently
  disconnect the dispatcher. The worker handle remains process-owned, and a
  normal GUI exit gives admitted messages a bounded 250 ms flush. If the OS
  service remains hung, Kettle favors a prompt exit over guaranteed desktop
  notification delivery. Linux retains one D-Bus sender connection across
  notifications: GNOME removes an app's notifications when that sender exits.
  Each call has a one-second reply timeout; a failed connection is replaced
  on the next message. Linux asks the server's capabilities once per
  connection and escapes `&`, `<` and `>` in bodies when it renders body
  markup. A tracked (program) notification the backend refuses, errors on or
  panics in is reported back to the UI by id only, over a bounded channel
  that wakes the event loop (`UserEvent::DesktopNotificationFailed`). macOS
  and Windows keep their native backends.
- **Monitor-DPI transitions are one layout transaction per window.** winit
  delivers Windows `WM_DPICHANGED` as `ScaleFactorChanged` before the
  `SetWindowPos`-driven physical `Resized`. The renderer adopts the new glyph
  scale in the first event, while a per-window coalescer defers surface, grid,
  recorder, and PTY resizing until the usable physical size arrives. An
  `about_to_wait` fallback commits from the live inner size only if no resize
  arrived. Zero-sized/minimized windows and renderer or GPU recovery retain the
  pending transition, so Kettle never sends an intermediate grid or duplicate
  `SIGWINCH` merely because a window crossed mixed-DPI monitors.
- **PTY geometry is one versioned grid-and-pixel transaction.** The UI derives
  exact text-area pixels from fractional renderer metrics and computes each
  restored or newly split leaf before spawning its child, so the process sees
  the correct initial winsize. Removal is the same transaction in reverse:
  reaping a pane whose child exited promotes its sibling into the whole
  rectangle, so the reap marks a resize and requests the frame that flushes it.
  Without that the survivor is painted at its new size from a live layout while
  its PTY keeps the geometry it had inside the split, and the child is never
  signalled. Grid reflow, image-cell conversion, and the
  published pixel extent use one `Term`-then-geometry lock order and cannot mix
  two resize generations. Desired geometry is tracked separately from the last
  native geometry that succeeded, which makes a failed native resize retryable
  on the next layout pass. Windows clamps ConPTY rows/columns to its signed
  16-bit boundary and skips synchronous `ResizePseudoConsole` calls when only
  the advisory pixel extent changed; Unix still publishes pixel-only winsize
  changes.
- **A codepoint Unicode renders as text is asked for a text face.** Nothing in
  the shaping stack consults `Emoji_Presentation`: cosmic-text takes the first
  family in its cascade whose cmap has the codepoint, and on macOS that is Apple
  Color Emoji for anything the text faces lack. So `⏺` U+23FA, which is one cell
  wide and text by default, would draw a square colour bitmap over a one-cell
  slot and cover the next column. The row builder therefore adds a per-cell span
  requesting a monochrome symbol face for those codepoints. Which codepoints
  those are is read out of the width table rather than a vendored list: every
  `Emoji_Presentation=Yes` codepoint is East Asian Wide, and `unicode-width`
  also widens an emoji-capable codepoint when U+FE0F follows, so one column
  alone and two with U+FE0F means exactly `Emoji=Yes, Emoji_Presentation=No`.
  The face is resolved once at renderer init from a short per-platform list, and
  a system with none of them keeps the platform cascade it had.
- **A grapheme presented as emoji is asked for the colour-emoji face**: one
  carrying U+FE0F, or a default-emoji base without U+FE0E
  (`fonts::emoji_grapheme_ranges`). The span covers the whole grapheme, so a
  flag's two regional indicators, a keycap or a ZWJ sequence is shaped in one
  face. Without it cosmic-text takes each codepoint from the first face in its
  cascade that has it, and on Linux FreeSans comes before Noto Color Emoji with
  regional indicators drawn as boxed letters. The grid's row builder adds the
  span per row. Tab labels, the GNOME header title, pane titlebars and the tab
  tooltip set their text through `fonts::set_chrome_text`, whose span asks for
  the face at regular weight: colour-emoji faces have one weight, and
  cosmic-text takes a named family only at exactly the weight asked for, so a
  bold title would otherwise get a bold text face. Chrome labels are measured
  and shortened by whole graphemes (`labels::display_width`,
  `take_cols_front` and `take_cols_back`), and a grapheme presented as emoji
  measures at least its emoji-sequence width, as the colour face draws it: a
  keycap or a text symbol with U+FE0F is two columns, though it sums to one by
  codepoint. `set_chrome_text` keeps the lines `set_text` gives the text and
  adds the spans per line, only on graphemes that are two columns as emoji
  sequences: U+FE0F after a base it does not apply to stays in the text face.
- **One parser thread plus one blocking pump thread per pane** — the pump reads
  the PTY master into a bounded recycled-buffer channel; the parser applies
  `Extractor::feed`, records image/side-channel chunks, drives text chunks into
  the `alacritty_terminal::Term` (behind a `Mutex` shared with the renderer),
  and wakes the UI. This split preserves parser deadlines without unbounded
  buffering. **Teardown invariant** (`Terminal::Drop`,
  `crates/kettle-core/src/term.rs`): it runs on the UI thread (a pane close drops the owned
  `Pane.term`), so it must **never `join()`** these workers. On Windows a
  ConPTY `read()` only unblocks once the pseudoconsole is *closed*, while
  `ClosePseudoConsole` itself can wait for conout to drain. Joining a worker or
  destroying that master on the UI thread can therefore make the window "not
  responding". Drop closes the writer when immediately available, moves child
  kill/reap and master destruction to a detached teardown worker, and
  **detaches** the parser handle. Unix checks cached child status before
  signaling, so it never signals a PID whose child was already reaped. Before starting that worker, Drop switches
  the pump into direct discard/drain mode; an interruptible bounded handoff
  lets it bypass a full parser queue, so draining cannot depend on parser or UI
  progress. The pump remains live while the worker closes the master; only
  after that close returns does the worker publish the reader stop flag. This
  is required before Windows 11 24H2, where
  [`ClosePseudoConsole`](https://learn.microsoft.com/en-us/windows/console/closepseudoconsole)
  may wait indefinitely if the output pipe is not closed
  or continuously drained. Windows 11 24H2 returns from that API immediately,
  but uses the same safe ordering. The workers own only moved values or `Arc`
  clones (no borrow of `Terminal`) and exit on their own. If teardown thread
  creation fails, Kettle logs, stops the reader cooperatively, and intentionally
  retains the native handles rather than entering an unbounded platform close
  on the UI thread.
- Output floods use a per-pane atomic wake gate and a per-window paint state
  machine. A renderable pane publishes at most one pending event-loop wake.
  Hidden, minimized, occluded, or renderer-unavailable panes retain paint
  damage without a redraw deadline and publish one paint wake when
  renderability returns. If a pane has an opt-in recorder/Lua output
  sidechannel, transport wakes remain enabled while hidden so its bounded queue
  drains; the visibility/recovery guards still prevent those wakes from
  entering presentation. The paint pacer
  advances `deferred → queued → presenting → idle` only after a presented
  frame; a failed presentation returns to `deferred` without a busy deadline.
  The pane latch stays closed throughout a deferred interval and reopens only
  when a real frame is about to snapshot generations. The one exception is a
  settled typed echo, inside the typing window where the pacer is bypassed:
  it reopens its panes' latches when it arms (see [Typed echo](#typed-echo)). A queued wake that was
  already covered by a presented frame is acknowledged and then resampled,
  closing the race between the stale check and rearm. Visibility, recovery,
  reap, and renderer guards run before the pacer can enter `presenting`, so an
  early return cannot strand the state machine or create a near-zero wake loop.
  Per-pane
  registries (`images`, `virtuals`, `anims`, `relatives`, `prompts`, `cwd`)
  are `Arc<Mutex<…>>` snapshotted cheaply for rendering; a running kitty
  animation schedules a ~30 fps redraw tick (otherwise idle, no CPU). The
  extractor caps in-flight sequences (16 MiB) so a hostile stream can't hang
  or OOM — the cap is security-relevant: an SSH session into a constrained
  container can otherwise OOM-kill kettle by emitting unbounded image data.
- **Context-menu redraws are terminal-lock-free when safe.** Pointer/keyboard
  highlight changes arm a one-shot snapshot-reuse hint. Before taking the fast
  path, the UI compares every visible pane's stable id, atomic output
  generation, columns, rows, order and required card-mark collection with the
  pooled snapshot keys. Any
  intervening input/user event clears the hint, active pointer gestures disable
  reuse, and any key mismatch falls back to the full drain/snapshot path.
  Opening a menu also ends selection/scrollbar/split/tab gestures so
  `CursorMoved` cannot mutate terminal state behind it. A reused snapshot
  stages its exact visible-pane output generations into the presentation
  transaction while preserving the last committed generations for background
  panes, so racing output stays pending. It also carries the captured
  cursor-blink bit; both overlay construction and the event-loop blink
  scheduler use it instead of reacquiring the focused `Term`.
  Renderer text damage excludes the highlighted menu row but includes labels,
  enabled state, theme colors, anchor, and scroll window. The renderer still
  walks the cached snapshots and rebuilds its quad batches; the optimization
  avoids terminal capture and retained-text preparation, not all frame work.
  Menu measurement uses Unicode display columns with grapheme-safe ellipsis.
  The UI, renderer, and agent geometry endpoint consume the same clamped panel
  dimensions and expose or hit-test only rows that fit completely. Pointer
  hit-testing streams separator flags without a temporary collection, and the
  wheel clamp finds its final fitting suffix in one reverse pass; both are
  O(menu items).
- **System launchers** run off the UI thread for URL clicks, Help and config
  editing, with at most four active launches. Local file-link checks have a
  separate four-worker limit. Admission and launcher failures retain each
  action's logging and notification policy.
- **Lua VM** is parked on the App struct (single-threaded
  `LuaEngine`) — `mlua`'s `send` feature makes the handle `Send + Sync`
  but kettle never clones it across threads. Event hooks
  (`LuaEvent::Startup` / `TabAdd` / `TabClose` / `Bell` / `Output` /
  `PaneClose` / `PaneFocus` / `TitleChanged` / `UrlClicked`) fire
  synchronously on the App thread. Lua side-effects (`SendText`,
  `ExecAction`, `Notify`, `SetTheme`) first enter the Lua engine's
  bounded queue, then move immediately into one process-wide App FIFO.
  Both boundaries cap the queue at 1,024 commands and pending `SendText` at
  8 MiB; each `send_text` call is capped at 1 MiB. Side-effect calls return a
  Lua boolean reporting admission to the first queue, not eventual delivery.
  The App runs at most 16
  commands and 1 MiB of sends per event-loop turn. A backpressured head is
  retained byte-for-byte and retried on a 10–250 ms exponential deadline, so
  later actions cannot overtake it. Its target pane is latched on first
  attempt and a closed target is dropped visibly rather than rerouted.
  Registries are closed and bounded: only the nine emitted event names are
  accepted, with 256 callbacks per event, 256 menu items, and 256 URL
  handlers; menu labels are capped at 1 KiB, URL handler names at 256 bytes,
  and URL patterns at 4 KiB before Rust allocation. Registration returns a
  Lua admission boolean and a rejected entry does not mutate the registry. A
  broken Lua plugin
  `log::warn`s and is skipped — it never aborts the terminal
  ("broken plugin can't take down kettle" contract).
- **Broadcast fan-out** (via the `BroadcastScope` enum) is App-side
  target selection: on every keystroke the App
  walks `compute_broadcast_targets(scope, focus, in_tab, all)` and
  computes each target's effective keyboard mode independently before encoding.
  In particular, the pre-negotiation modified-Enter policy samples that pane's
  live Unix PTY line discipline plus foreground process group, or Windows OSC
  133 command state, and pairs it with the bounded background process snapshot.
  Only a narrow allowlist of known agent composers receives the unnegotiated
  fallback; nested shells, readline clients, unknown process trees, and stale
  Unix snapshots fail closed to plain Enter. A composer and the shell's own line
  editor in the same broadcast group therefore receive the safe encoding for
  their own context rather than the focused pane's encoding. The App then queues
  the encoded bytes to each target pane's input worker. The reader threads of
  the receiving panes pick up the echo through their
  normal byte-stream path.
- **Adaptive directional focus** is decided only for a physical non-macOS
  `Alt+Arrow` keybind. The App asks `Mux::pane_in_direction`, the same
  edge-overlap geometry used by `focus_dir`: a real neighbour consumes the
  chord and receives focus, while an outside-edge press stays unconsumed and is
  encoded for the PTY. Only visible panes count: zoom collapses `Mux::layout`
  to the focused pane, so `pane_in_direction` answers `None` in every
  direction and a zoomed tab passes the chord through exactly like a one-leaf
  tab (with or without a stale persisted zoom bit). The routing decision is one
  App helper shared with the `dispatch_keybind` control route, which reports
  `terminal_fallthrough` instead of dispatching and never writes PTY bytes. A
  two-set press/release ledger ensures that
  once any repeated press reaches the PTY, terminal ownership stays sticky
  through its release; otherwise the UI-owned press suppresses that release.
  Menu, automation and customized-action dispatch remain explicit application
  actions; a trigger the config binds itself never falls through. The macOS
  `Cmd+Opt+Arrow` / `Ctrl+Cmd+Arrow` defaults take the program-owned route
  below instead.
- **Program-owned keys** (`keybind-yield = auto`) extend the same routing
  helper. A handful of default (trigger, action) pairs carry a rule
  (`program_key_rule`): `Shift+Arrow` resize is program-first, and prompt
  jumps, scrolling, `Shift+Home/End` and tab switching go to the program only
  when Kettle's action would do nothing and the view is at the bottom. Pane
  focus (`Ctrl+Shift+N/P`, and `Cmd+Opt+Arrow` / `Ctrl+Cmd+Arrow` on macOS)
  does the same when the visible layout offers no pane to move to, and only
  while the pane's keyboard mode encodes the chord as itself: the key encoder
  must produce bytes that differ from the same key with any one modifier
  released (`chord_reaches_program_distinctly`), which plain legacy mode
  cannot do for `Ctrl+Shift+N` or for any Command chord. A
  trigger the config binds itself (`Config::keybinds_declared`) never yields,
  and nothing yields while broadcast input is on or the pane cannot take
  input. The decision reads one `KeyboardClaims` snapshot from the focused
  pane's terminal, and only after a pair matched: the keyboard protocol
  (kitty flags or `modifyOtherKeys`), mouse reporting, the alternate screen,
  scrollback position, whether a prompt jump would move the view, and whether
  shell integration shows the shell at its prompt (`shell_at_prompt`: a prompt
  mark and no command started since). A program owns the keyboard on the
  alternate screen or with mouse reporting, or with a keyboard protocol away
  from the prompt, so a fish prompt that pushes its own kitty flags keeps
  Kettle's chords, while a program reached over ssh is recognised by the modes
  it sets. Process names are never consulted. The search bar keeps only the
  adaptive focus rule, since the program cannot receive a key while the bar
  has the keyboard.
- **Allocation hot-paths**: the copies on the `App::drain_events` and
  `App::redraw` paths are load-bearing. `LuaEvent::Output(id, bytes)` copies the
  byte slice into a fresh `Vec<u8>` for the Lua callback (no
  shared ownership because mlua's `IntoLuaMulti` consumes the
  argument); `ContextMenuRow.label` clones the visible row text
  each frame the menu is open (~533 clones/frame in the worst
  case — the theme picker with nothing typed). Theme rows also carry a
  fixed-size swatch array, parsed once per bundled theme into a
  process-wide cache and copied per frame, so the picker never re-parses
  themes while it is open. The menu allocation is bounded
  by user interaction (only allocates while a menu or picker is OPEN) so
  the steady-state allocator pressure is zero. A `Cow<'static, str>`
  refactor of `ContextMenuRow.label` is the natural next step if
  this ever shows up in a profile; today it's not measurable
  against winit's per-frame work.
- **Synchronization and unsafe-code audit**: unsafe code is confined to narrow
  OS FFI/handle ownership boundaries (Windows named pipes/window APIs, libc
  `sendmsg`/`recvmsg`/SCM_RIGHTS, signal setup, `pre_exec`, raw-fd
  adoption, and the macOS libproc/`sysctl` process walk in
  `kettle-remote/src/macos.rs`, the only module that crate allows unsafe code
  in) plus UTF-8 conversion after an explicit valid-prefix check. Each
  site documents its ownership or validity contract. Native media adds
  AVFoundation/CoreMedia object and buffer lifetimes, AudioQueue output,
  PulseAudio output and sandbox setup. Dynamic-symbol conversions use
  `transmute` in `kettle-ctl/src/process.rs` (Windows process queries) and
  `kettle-media-native/src/pulse.rs`, and `transmute_copy` in the native
  macOS sandbox loader. Custom `Send` implementations cover the Windows
  `CtlListener`'s owned pipe `HANDLE`, native audio `Output` handles, and
  AVFoundation `Frames` and `AudioFrames`. AVFoundation's `Keep` implements
  both `Send` and `Sync` to share asset lifetime and atomic reference counts,
  without concurrent calls through the asset. Every unsafe block and
  `unsafe impl` carries a `// SAFETY:` comment stating its invariant, and
  the workspace denies `clippy::undocumented_unsafe_blocks`. Per-pane
  `Arc<Mutex<...>>` are contended only on PTY read or App snapshot; lock-hold
  times are O(bytes), designed to stay well under one frame's budget per drain
  even on fast scrolling.

## Transcript control stripping

`kettle-vt::control` owns the allocation-free streaming control kernel and
`kettle_vt::AnsiStripper`. Exec (including MCP `kettle_run`) and session logs
use that one stripper; their former public paths re-export it. `ControlParser`
classifies each byte as text or a typed control event (start, continuation,
end, cancellation, or bounded recovery), including executed C0 controls.
It handles ESC intermediates, CSI, OSC, DCS/SOS/PM/APC, ground-position C1
introducers, and unshielded ST. UTF-8 continuations cannot dispatch controls
in any state and follow their lead's output disposition across recovery.
The 64 KiB budget counts every byte after ESC, including its follower and
UTF-8 continuations; a C1 introducer counts as the equivalent ESC follower.
The overflowing byte is dropped, and a fresh ESC resets the budget. Text runs
are appended directly to the caller's buffer without an intermediate copy.

The extractor and private-output filter retain their existing bulk scanners.
They deliberately differ from transcript stripping: C1 introducers pass
through, high bytes keep an escape prefix pending, malformed non-ST escapes
remain inside private completions, and private recovery begins after the
whole bulk run that crosses its cap. That last rule depends on feed boundaries.
Sharing their transitions still requires policy hooks for bulk admission,
privacy, and recovery, with exact emitted-chunk differential coverage.
Test-only probes in `kettle-vt/src/control/tests.rs` pin each of those
differences, so a later port has to change them on purpose.

## Why the extractor sits *in front of* the VT engine

The vendored VT engine has no image/graphics support and ignores OSC 7/133. The
`Extractor` is a small state machine that pulls Sixel (DCS), APC `G`, and OSC
1337 image sequences, plus OSC 7 (cwd) and OSC 133 (shell
integration), out of the byte stream. It also consumes Kettle's bounded private
OSC 777 completion metadata before the VT engine can see it. A separate bounded
filter removes only that private sequence from logs and output hooks once per
PTY read; parser chunking can therefore never flood their bounded queues.
Unhandled payloads retain their bytes and BEL/ST terminators. Repeated ESC and
ignored bytes keep escape parsing active; C0 controls execute immediately,
except CAN/SUB, which cancel it. Consumed sequences leave no pending escape in
the engine. Raw output remains byte-exact, except private completions and
overlong escape prefixes: beyond 64 KiB, only their executed controls survive.

Completion protocol v4 adds two bounded presentation hints to the v3 sequenced
envelope. Fish and PowerShell capture the replacement token and current-line
input prefix before their first replacement, then retain both while cycling.
The VT parser bounds token hints at 128 bytes and prefix hints at 1024 bytes.
Unsafe, malformed, or oversized presentation hints degrade to no emphasis or
alignment instead of hiding safe candidates. The renderer may emphasize the
first ASCII case-insensitive label occurrence (or exact non-ASCII occurrence)
and derive the command's start column, but
neither hint can filter, rank, quote, insert, or execute a candidate. Versions
1 through 3 keep their existing wire shape and render without emphasis from the
grid edge.
Unsafe candidate labels are omitted. An unsafe optional description is reduced
to an empty string instead of removing its safe label, so the shell's selected
candidate stays the selected row in Kettle's card.

The completion card uses one geometry function for paint, pointer blocking, and
AccessKit. It prefers to grow upward from the editable command column with its
bottom edge a half cell above the first prompt row. When the upper lane cannot
fit the requested page and the lower lane can show more, it flips below the
final wrapped command row without leaving the terminal grid. The terminal pairs
a request's captured cursor with that reply's input prefix. Ordinary cycling
keeps the pair stable. UI-only dismissal across Ctrl-L, focus changes, shell clears, pointer
dismissal, or a grace timeout hides the card without discarding that pair, so a
same-prefix reply cannot jump to a cursor moved by candidate insertion. A real
editor mutation or command boundary retires both halves. A shell that
re-captures completion after a singleton replacement updates both halves
together. Geometry clamps the card back inside the grid near the right edge.
The header is part of the list container, not an option.
Candidate bounds begin below it, the selected row retains one row of lookahead,
and a prompt without enough space suppresses the card rather than covering
terminal input. A text-and-Tab remote batch discards its stale pre-typing cursor
anchor and uses the safe grid-edge fallback.

Only the 7-bit introducers (`ESC P` / `ESC _` / `ESC ]`) open a control string.
The 8-bit C1 equivalents `0x90` / `0x9f` / `0x9d` are passed through as text,
which is a deliberate refusal rather than an omission — an implementation was
built, reviewed twice, and rejected.

In a UTF-8 stream a raw C1 byte is not distinguishable from mojibake, and the
cost of guessing wrong is the rest of the line. `0x9d` is `¥` in CP437, so a
Windows console program in a legacy codepage printing `¥100 units` hands the
extractor the exact bytes an OSC introducer would produce; the implementation
measured 32 bytes of that line reaching the grid as 7. Narrowing the guess by
requiring a plausible next byte does not help, because a digit is precisely
what follows a currency sign. Recognising the values also means a second scan
pass over every byte of every PTY read, which measured ~1.9× on plain ASCII —
paid by everyone, for a form nothing emits: every terminal library in ordinary
use writes the 7-bit sequences.

The audited gap this leaves is real and small: an application that emits a
Sixel, a kitty image, or an OSC 7 cwd report with a raw C1 introducer gets no
image and no cwd update. None is known to. If one appears, the honest fix is
a mode the host opts into (S8C1T, `ESC SP G`), not a heuristic applied to
every byte of untrusted output.

OSC 133 prompt marks are not raw grid line numbers. The small vendored grid
patch maintains a monotonic `history_origin` whenever retained history is
evicted or cleared; Kettle combines it with the current history size and row to
form a stable document-row id. Prompt navigation converts retained ids back to
display offsets, prunes only ids older than the current origin, clears marks on
reset/reflow where identity cannot be preserved, and leaves normal-screen
marks untouched while the alternate screen is active. A resize may rebase the
latest active prompt when it is provably a single row: widening is safe, while
narrowing is safe only if the cursor remains on the same row. Other reflows
still clear the ring rather than guessing which history row survived.

Completed-command marks use the same ids. Each entry of their 2048-command
ring holds the prompt row, the exit code and the output rows `output..end`:
the cursor's row at OSC 133 C and at D, or the row below it when the cursor is
past the first column. In that case D also keeps the cursor's column, unless a
wrap is pending at the right margin, and a hash of the row's text from there
on: the next prompt can follow the output on its last row. The selection
stops before that column only once that text has changed, so a prompt that
starts on another row leaves the row whole. A scroll moves that span only
when every row in it moves by the same amount, which checking the span's ends
and the screen and region edges inside it proves; any other scroll empties
the span and keeps the tick. Reflow, reset and a journal overflow clear the
ring. Select Command Output converts the span back to grid lines under the
term lock.

Vi mode deliberately stays inside `alacritty_terminal`: Kettle toggles
`TermMode::VI`, dispatches native `ViMotion`, uses the engine's vi cursor and
selection, and renders the captured native state. The UI's `ViState` stores
only the owning pane and whether visual selection is active; the visual kind
(`v`, `V`, Ctrl-v) is the engine selection's own `SelectionType`. This single-owner
model keeps viewport following, reflow, scrollback rotation, and selection
invalidation consistent with the grid. The renderer marks the mode from the
captured `PaneSnapshot::vi_mode` with a chip (`scrollback::vi_mode_chip`) in the
kept-history label's lane and style: top right, else bottom right above the
jump button, placed only where `rect_covers_text` finds no text, cursor or
selection under it, and left out when both places are covered. It looks for
them where the frame drew them: in a row with right-to-left text, at the
visual columns of that frame's bidi layout (`PaneBidi`), not at their
logical cells.

## Key design choices

| Concern | Choice | Why |
|---|---|---|
| VT engine | `alacritty_terminal` + `vte` | Battle-tested vs vttest/vim/tmux; avoids re-deriving the xterm long tail. |
| Images/OSC | in-house `Extractor` ahead of the engine | Adds Sixel/kitty/iTerm2 + OSC 7/133 without forking the engine. |
| Text | `glyphon` (cosmic-text) + a cell-locked instanced glyph pass | Pure-Rust shaping + fallback + GPU atlas; ligatures + Nerd glyphs. Pane text is pinned to the cell grid via `glyphpipe.rs` using cosmic-text's `SwashCache`; glyphon still draws chrome / menus / the cursor glyph. |
| Window/GPU | `winit` + `wgpu` | One codebase for X11/Wayland/Win32/Cocoa; offscreen self-test in CI. |
| PTY | `portable-pty` | Uniform Unix + Windows ConPTY. |
| Config | Ghostty `key = value` | Ships the Ghostty theme set verbatim; familiar to users. |

Correctness is guarded by an extensive workspace test suite —
end-to-end VT-conformance driving this exact `vte`+`alacritty_terminal`
path, plus pure-unit coverage of the kitty decoder / placeholder /
animation / relative logic, the fuzzy matcher and command palette.
See [TESTING.md](TESTING.md) for the per-crate breakdown
(run `cargo test --workspace` for today's count — it grows ~1/cycle).

Leave macOS Ctrl+Option+Arrow available to VoiceOver. Keep Cmd+[ and Cmd+] out
of the default pane-navigation bindings while the keybind grammar lacks
physical-key triggers that could avoid keyboard-layout and zoom conflicts.

Keep bundled shell integration MIT-compatible: implement OSC 7/133 behavior
from the protocols rather than copying GPL-derived shell scripts.

The main solid-quad instance remains deliberately minimal because terminal
cell backgrounds dominate it. Pane outlines that meet a decorated macOS
window's rounded bottom corners use the separate instanced pipeline in
`crates/kettle-render/src/outline.rs`: one outline per affected pane, a per-corner
mask so internal split corners stay square, and derivative-based antialiasing.
This avoids adding radius/mask fields to every cell quad and keeps other
platforms on their exact existing four-strip path. The UI supplies only the
native decoration/fullscreen policy; the renderer owns pane geometry and is
therefore responsible for selecting which pane corners touch the surface.

On macOS, window-scoped AppKit observers retain the last logical client rectangle across
fullscreen. A generation-tagged event restores it after the native delegate
finishes, converting through the restored style so a temporary caption adds no
height. Observers are removed
before their window drops; fullscreen startup leaves AppKit's first restore alone.

## Terminator-parity subsystems

The per-pane right-click context menu supports
hover-to-highlight, disabled-row hiding, scrollable submenus, mnemonics,
and atomic config write-back via `persist_config_toggle`; its
**Preferences ▸** submenu wires 13 runtime toggles. `--check-config` echoes
opt-in keys, and an opt-in pre-commit hook (`.githooks/pre-commit`) catches
clippy / fmt / test / shellcheck / rustdoc regressions at commit time.
A submenu restores its parent's selected row and scroll position when it closes.
Hover goes through the pure `app/menu_pointer.rs`: a submenu row opens after a
200 ms dwell (a click or Right opens it at once), and an open submenu holds
while the pointer crosses its parent's other rows inside the triangle from the
pointer's last position to the side of the submenu it faces (the two corners
that bound the submenu seen from there, so a submenu that opened over its
parent, or that the pointer approaches from below, counts too), giving way
300 ms after the pointer leaves that triangle or comes to rest. A pointer off
every panel (off the window included, until it moves in the window again,
whatever its last position there was over) starts the same wait, and at its
end every submenu closes; a submenu opened from the keyboard, with a pointer
that was never over the menu, stays. A
pointer at rest sends no events, so `about_to_wait` wakes once at the pending
deadline
(`context_menu_pointer_tick`); nothing redraws until the hover changes.
Hovering a row that cannot run (a disabled Copy, an information line) leaves
the highlight where it was, so the lit row is always one Enter can run.
A pointer that leaves the menu's panels, or the window, with no submenu open
clears the highlight, as macOS and GTK menus do: the overlay and `ctl`
report no row (`usize::MAX`, `null`), Enter runs nothing, and the next arrow
starts from the first or last row. A menu opened under the pointer, as a
right-click opens it, counts as entered there, so a first motion off it
clears the highlight too. A pointer that was never over the menu, as with one
opened from the keyboard, leaves the highlight alone.
`place_context_menu` opens a menu below its anchor and flips it above when it
does not fit there, as GTK and macOS do. A right-click's anchor is the pointer,
and a menu too tall for either side slides onto the window. A menu opened
from the keyboard is anchored on the text cursor's line: too tall for either
side, it takes the roomier one and is held short enough to leave the line in
view (`ContextMenuSession::root_max_h`), and scrolls; with not one complete row
of room beside the line it does not open, rather than cover the line or run
off the window. A resize places it again beside the cursor's line once the
terminals have reflowed (`follow_line_menu`), closing it if no row fits; a
move closes its open submenus, which hung off its rows where they were, and
leaves lit the row that opened them (`place_menu_root`).
A right-click on a tab segment, native or through `ctl`, opens that tab's
menu (`open_tab_menu`): Rename Tab…, Duplicate Tab, Move Tab Left/Right and
Close Tab, as ordinary action rows. Like the terminal's menu it leaves an open
Find bar, and its search, in place (`close_modals_for_context_menu`). The menu records the tab by the panes it
holds (`ContextMenuSession::tab`), so a shell exiting meanwhile cannot
retarget it, and the menu closes once that tab is gone
(`dismiss_orphaned_tab_menu`, checked each event-loop turn).
`step_tab_menu_row` finds the tab wherever it has moved and `act_on_menu_tab`
runs the row on it: Close asks as the tab's ✕ does, Move uses
`Mux::nudge_tab` and leaves the active tab active,
and Rename and Duplicate bring the tab forward first. Close Other Tabs, a row
no action runs (`ContextMenuItem::CloseOtherTabs`), asks once with
`confirm_close` over all the other tabs' panes and busy count
(`other_tabs_close_scope`). The question records those panes
(`ConfirmAction::CloseOtherTabs { keep, panes }`), and on acceptance
`Mux::close_tabs_except` closes only them: a tab all of whose panes were asked
about closes whole, last first, a tab split since loses only its old panes, and
a tab opened since stays. The kept tab ends active.

Other additions:

- **kettle-remote crate** (SSH / Docker / Podman / kubectl / lxc
  detection) — drives per-pane title prefixes and the right-click "Clone
  session" entry. A detected context carries the options that select the
  endpoint (ssh port / ProxyJump / identity / config file; container client
  context, daemon address, namespace, config file, in-pod container) so the
  reconnect command reproduces the original session rather than whatever the
  client's defaults reach; an option that cannot be reproduced faithfully
  suppresses the menu entry instead. SSH keeps the last `-F` config path,
  the first login/port values, and splits a plain destination at its final `@`.
  Source-address/interface bindings and Match tags suppress cloning when their
  selection cannot be reproduced. SSH and container configuration paths must be
  absolute because the original client's working directory is not retained.
  Windows retains the cross-platform
  `sysinfo` snapshot. One coalescing worker owns process enumeration for all
  windows and wakes the event loop only after publishing a complete latest
  snapshot. The app polls on redraw, at most every 200 ms, so a blinking
  cursor keeps the scan running while a window sits idle; Linux and macOS
  therefore walk only the pane trees. Linux starts from known PTY child PIDs
  and follows bounded `/proc/<pid>/task/*/children` trees, including children
  created by non-leader threads. macOS follows `proc_listchildpids` from the
  same PIDs and reads argv from `KERN_PROCARGS2`. A buffer smaller than that
  argument area silently receives its tail, the environment, so the walk asks
  for the exact size first and treats a read that still fills the buffer as
  incomplete. Each scan is capped by 1 MiB per file or argument area, 4 MiB
  aggregate Linux argv, child-list and client environment content (whole
  argument areas on macOS), 4096 nodes, 1024 Linux task-file
  reads, bounded argv count/decoded bytes, and a 25 ms deadline; an
  incomplete scan never replaces the last applied state. An argv past the
  per-process caps holds back only its own pane, which keeps its previous
  state while every other pane still updates.
  Cwd is read on demand only for each pane's selected local foreground pid,
  while detected remotes, direct nonlocal clients, and nested WSL sessions
  suppress the misleading host cwd. Per-pane detection reuses scanner-owned
  BFS scratch, idle windows receive explicit redraw/title events, and
  Split/Duplicate consumes the cached foreground-shell result rather than
  walking processes on the input path. The public full-snapshot API remains
  available for one-shot callers. Reconnect launches a separate client pane
  directly with literal arguments and shell integration disabled. The executable
  path and original invocation name are separate: Unix preserves `argv[0]` for
  multicall clients. Linux's ` (deleted)` marker after an update resolves to
  the replacement at the original absolute path, preserving the invocation
  separately; if that file is missing, the original invocation is the fallback.
  During the bounded scan, Linux reads `/proc/<pid>/environ` and macOS reuses
  its already-read `KERN_PROCARGS2` buffer. Detection reads cached values, so
  environment capture shares the scan's aggregate byte and time limits.
  Only same-user clients can supply connection variables, with a 1 MiB
  per-process read limit. The retained allowlists are kubectl's `KUBECONFIG`; Docker's
  `DOCKER_HOST`, `DOCKER_CONTEXT`, `DOCKER_CONFIG`, `DOCKER_TLS_VERIFY`, and
  `DOCKER_CERT_PATH`; and Podman's `CONTAINER_HOST` and `CONTAINER_CONNECTION`.
  SSH and lxc capture no extra environment. Captured values override pane
  configuration; absent allowlisted variables are removed from the child.
  Unreadable, oversized, invalid, or cwd-dependent connection environments refuse
  reconnect through the existing failure notice instead of selecting defaults.
  This refusal notice uses the UI language; its diagnostic log stays in English.
  Debug output redacts captured values. Each reconnected pane owns its captured
  environment and invocation name in memory. Duplicate pane/tab, splits that
  clone the command, undo-close, and exit-action restart reuse those settings;
  live pane/tab moves carry them into the destination window. A split that
  falls back to the configured shell drops the client settings. Session and
  layout snapshots save reconnected panes with an empty command, so restore
  opens the configured shell without persisting private environment values or
  replaying a client against a different endpoint.
  Windows retains its current environment behavior. Treat detected process
  arguments as untrusted: validate fields against their specific character sets
  and a 512-byte limit, then reject controls again before direct spawning.
- **named-broadcast-groups subsystem** (`BroadcastScope` enum with
  per-tab / per-window / cross-tab named scopes). `App::set_broadcast_scope`
  is the only writer of a window's scope: the actions and the stale-group
  cleanup (`hoover_groups`, `hoover_mapped_groups`, run from redraw, close
  and title edits) go through it, so a change always redraws the window and
  resyncs the macOS menu's checkmark. It returns early when the scope is
  unchanged, which keeps the per-frame cleanup free. A source scan
  (`the_broadcast_scope_has_one_writer`) keeps it the only writer.
- **right-click drill-in submenu UX** (Theme + Profile + Preferences).
- **vertical tab strips** and a **wgpu offscreen-scene screenshot path**.
- **in-app Settings overlay** (`Ctrl+,`) with a full **interactive keybind
  editor** — a keyboard-navigable preferences panel with live persist + reload
  (see the dedicated subsection below).

Theme scheduling never queries IP geolocation or OS location services; solar
schedules use explicitly configured coordinates. Evaluate schedules from the
current wall clock so sleep does not turn them into elapsed-time countdowns.

Close-confirmation dialogs open with Cancel focused, and Enter activates the
focused button. While a dialog is open, consume its keyboard input before
application bindings or terminal input so another close chord cannot bypass it.
The shared confirmation layout centers a bounded panel in the owning window,
with a heading, consequence text, and equal-width buttons. It applies the
window scale once and keeps body text at least 14 logical pixels. Text wraps;
short windows scroll the body, or the whole dialog when its controls cannot
fit. Keyboard focus scrolls its button into view. Painting, pointer targets,
and accessibility use the same geometry.

A bounded shape pipeline serves player controls and confirmations without
enlarging terminal-cell instances. Its 32-instance buffer draws two ordered
ranges in the existing render pass: player shapes after lane images, and
confirmation shapes after all Settings text. Signed-distance shapes draw the
player's white icons without depending on terminal-font glyphs. The central
affordance uses a 48-logical-pixel circle and the same play geometry, with a
small rightward optical offset and vertically centered visible bounds. Its
visible triangle height is about 42% of the circle; transport Play and Pause
share an 18-logical-pixel visible height in a 24-pixel icon canvas. The larger
invisible hit targets remain independent of that icon canvas and of terminal
text size. Duration metadata reserves the longest timestamp before playback,
without exposing a seek action until a session exists. Elapsed-time digit
changes therefore keep the picture and controls in place. A dark strip
provides consistent contrast across themes; its thin seek track reveals the
handle on hover or drag. Progress follows the active theme accent, adjusted
only when necessary to retain 3:1 contrast against the strip. Playback
progress and hover update only shape instances, retaining prepared text.
Retained confirmation text follows that final range.
Settings retains its geometry and content beneath the dimming. Inactive dialogs
skip text preparation; closing clears their text once. Terminal quad instances
do not grow to carry modal styling.

Primary-button presses arm a button; only a release inside that same unchanged
button activates it. Dragging off, resizing, or losing focus cancels the press.
Space activates on release; Enter activates once on press. Closing-key repeats
and captured pointer releases remain consumed after dismissal. Outside clicks
never reach the terminal. Opening a question ends existing terminal mouse
gestures by sending each program its owed release once. A key release for a
press already sent to the terminal retains its terminal ownership. AccessKit
exposes a modal alert dialog, its heading,
description, and buttons; background nodes and queued background actions are
excluded until the question closes.

Closing uses `ask-before-closing` and samples each closed pane's PTY at close
time (`Terminal::foreground_job` compares master `tcgetpgrp` against child/leader
process groups in `modals.rs::sample_lone_pane_job`). Under the default `busy`
mode, idle shells close without asking across single panes, splits, and multiple
tabs; only panes actively running a non-shell command prompt. A pane whose PTY
cannot report a foreground job (`LonePaneJob::Unknown`) counts as running
unless OSC 133 shows its shell idle (`close_pane_job`). Close dialogs
offer a **Don't ask again** checkbox that persists `ask-before-closing = never`
on confirmation. `WindowEvent::CloseRequested` gates through
`titlebar_close_consults_policy`.

Use the tab rectangles produced by `App::tab_bar` for painting, hit-testing and
reorder targets. Do not reconstruct tab indices from an independently calculated
equal-width strip.

See [CHANGELOG.md](../CHANGELOG.md) for the change-by-change history.

### Plugin system

```mermaid
flowchart TD
    A["init.lua (auto-load)"]
    A --> B["LuaEngine"]
    B -->|registers| C["kettle.on / notify / set_theme<br/>send_text / exec_action<br/>add_url_handler / add_menu_item"]
    B --> D["App.lua_engine"]
    D -->|fire_event| E["Startup · Bell · TabAdd · TabClose ·<br/>Output(bytes) ·<br/>PaneFocus(prev?, cur) ·<br/>TitleChanged(pane, str) ·<br/>UrlClicked(uri)"]
    D --> F["LuaCommand queue"]
    F -->|drain| G["App dispatch:<br/>SendText · ExecAction ·<br/>Notify · SetTheme"]
```

`lua-sandbox = safe` (default) nils unsafe stdlib APIs (os.execute,
io.open, etc); `trusted` mode opt-in. Neither of those is a containment
boundary — `kettle.send_text` types into the shell and a newline runs the
line — so `restricted` is the level for a plugin you have not read: it
refuses `send_text` and `exec_action` and leaves the rest working. See
[PLUGINS.md](PLUGINS.md) for the Lua API.
The auto-loaded `init.lua` therefore shares the implicit-config trust policy:
its requested and resolved directories and opened leaf must reject untrusted
mutation. `--lua-script FILE` is explicit provenance and may intentionally run
a project-local or shared script. Both paths read once through a held handle
with a 4 MiB cap, so a path replacement cannot bypass the size decision.

Limit native Lua URL-pattern matching to a conservative work estimate of
2,000,000 units across the handler chain because the Lua instruction hook cannot
interrupt `string.match`. Skip malformed or over-budget patterns and continue
considering later handlers.

In safe and restricted VMs, the four public string pattern APIs use a shared
20,000,000-step budget for each top-level invocation or callback. The engine
resets it alongside the instruction watchdog, including for iterators retained
across callbacks. Matching, replacement scanning, and expanded output bytes
consume this budget. Exhaustion sets the watchdog's out-of-band flag, so
protected calls cannot hide it and runaway event callbacks are retired.
Trusted VMs retain Lua's native string functions.

### Settings overlay + interactive keybind editor

A keyboard-navigable, non-technical-friendly preferences panel — the overlay
evolution of the right-click **Preferences ▸** submenu. Opens via **Ctrl+,** or
right-click ▸ **Settings…**. `crates/kettle-ui/src/settings.rs` is the *pure*
catalogue (categories → fields, free functions over `&Config`, unit-tested
without a window); `app.rs` owns the live `SettingsNav` state + input routing +
persistence; `kettle-render` draws it through the **same menu pipeline**
(the menu chrome and menu text passes above). Every value edit writes straight to the
user's config via the atomic `persist_pref` → `persist_config_toggle` path and
live-reloads, so changes take effect without hand-editing the file. The
**Keybinds** category is a full interactive rebinder: activating a row captures
the next chord and appends a `keybind = <chord>=<action>` line via
`kettle_config::append_keybind`.

```mermaid
stateDiagram-v2
    [*] --> Closed
    Closed --> Browsing: Ctrl+, / right-click ▸ Settings…
    Browsing --> Browsing: ↑/↓ select field · Tab/⇧Tab switch category
    Browsing --> EditValue: ←/→ step · Space/Enter toggle-or-cycle
    EditValue --> Browsing: persist_pref(key,value) → reload_config()
    Browsing --> Capturing: Space/Enter on a Keybind row
    Capturing --> Browsing: Esc cancels
    Capturing --> Browsing: chord → keybinds.insert + append_keybind()
    Browsing --> Closed: Esc
    Closed --> [*]
```

Categories are **Appearance · Background · Behavior · Search · Tabs · Graphics ·
Keybinds**; field kinds are **Toggle · Choice · Number · Keybind · Text**. Field
values are always read fresh from `Config`, so an external edit / live-reload is
reflected immediately, and an unknown catalogue key degrades to "—" rather than
panicking (`settings::read`, guarded by the `catalogue_keys_are_all_readable`
drift test). See [`docs/SETTINGS.md`](SETTINGS.md) for the per-field reference.

Every Kettle list reads its movement keys from one table,
`crates/kettle-ui/src/list_keys.rs`: `list_move` for lists whose letters are
free (menus, Settings rows and search results) and `text_list_move` for lists
under a text field (the palette and the theme, layout and SSH pickers), which
leaves letters and the caret's Home and End to the field. `vim-menu-nav` adds
its letters there, so a new list gets the same keys by calling it. The same
module holds the page arithmetic (`page_rows`, `page_target`) that Settings,
the pickers and the menus share.

### Per-pane titlebar

Renders ONLY when a tab has >1 pane (single-pane tab uses the OS
window title). Layout:

```
┌─────────────────────────────────────────────────┐  ← per-pane bar
│  [group] pane title   80x24   🔔                │     (top OR bottom
├─────────────────────────────────────────────────┤      per cfg)
│                                                 │
│              cell content                       │  ← cell-grid render
│              (shifted by bar height)            │
│                                                 │
└─────────────────────────────────────────────────┘
```

Three color variants based on broadcast state: transmit (focused
source), receive (a pane the broadcast reaches), inactive (idle). The
pane outlines follow the same roles: the sending pane solid in the
broadcast yellow, receivers dashed in it, the rest the divider colour.
`app::broadcast::BroadcastRoles` resolves them each frame from the
scope's targets for the outlines, the screen-reader descriptions and
`ui_geometry`. Click on the bar
focuses the pane; click again opens `EditPaneTitle`. `EditPaneGroup`
action edits the broadcast-group label.

The bar is chrome, so no press on it reaches the pane's program
(`press_pane_drag`, by `pane_titlebar_press`): the primary button arms a
pane drag, the secondary focuses the pane and opens the terminal menu, and
the middle button only focuses it, without pasting. The pointer is the
arrow over the bar and `Grabbing` while a drag carries a pane
(`pane_titlebar_cursor_icon`), ahead of a divider's resize cursor, since
the bar takes the press first. A second primary press on the same split
divider within 400 ms and four logical pixels on each axis runs
`Mux::equalize_split` on that split. Moving the divider during a resize
clears the first press and lets the next press start a new drag.

### Background image

```mermaid
flowchart LR
    A["cfg.background_image<br/>+ background_blur"] --> B["Decode worker<br/>decode_bg_image_frames<br/>(bounded still / animated frames)"]
    B --> C["Optional box blur<br/>3-pass separable"]
    C --> D["Later render frame installs<br/>matching result<br/>cache key: path + blur radius"]
    D --> E["imgpipe"]
    E --> F["Render BEFORE pane<br/>backgrounds with UV-mode<br/>dispatch (stretch /<br/>tile / center / scale)"]
```

During rendering, `Renderer::request_bg_image_reload` submits decoding to a
worker keyed by `(path, blur_radius)`. `decode_bg_image_frames_with_blur`
decodes bounded still or animated frames (8192 pixels per edge, up to 128
animation frames and 128 MiB of animation RGBA) and applies the optional blur.
On a later frame, `apply_bg_image_worker_result` installs only a result matching
the pending job and current configuration. Successful results stay cached;
failed decodes are eligible for retry after three seconds. Frames render via
the cell-image pipeline. UV-modes + align-horiz/vert configurable.
See [CONFIG.md](CONFIG.md) for wallpaper settings.

### Detachable tabs (Chromium-style live tear-off + re-dock)

Tab tear-off is a live, in-process move: the tab's panes — PTYs,
scrollback, running programs — transfer untouched into a new window in
the same process. The tear follows the Chromium model: it
happens **mid-drag at a distance threshold**, the torn window appears
instantly under the pointer, and a native move loop or manual-follow
carries it from there.

```mermaid
flowchart TD
    A["mouse-down on a tab"] --> B["detach::DragState FSM<br/>armed"]
    B --> C["CursorMoved drives it<br/>(distance = click-vs-drag,<br/>band distance = tear decision)"]
    C -->|"≥1.5×bar_h from the tab band"| D["Mux::detach_tab →<br/>open_window(AdoptTab)<br/>source size, cursor − grab"]
    D --> E["Native OS move on Windows/X11;<br/>manual-follow on macOS or<br/>when native handoff is unavailable"]
    E -->|"Moved or carrier CursorMoved"| G["dock hit-test vs sibling<br/>tab bands (z-order-verified<br/>on Windows) → insertion<br/>marker + translucency"]
    G -->|"release on a band"| H["attach_tab at the slot;<br/>emptied window closes via<br/>the pending_window_close funnel"]
    G -->|"release elsewhere"| I["independent window"]
    C -->|"Esc / focus loss<br/>before the tear"| F["cancel (tab stays put)"]
```

The dispatch paths use winit 0.30.13; platform acceptance includes a live
drag walkthrough in addition to portable geometry and ownership tests:

- **Tear threshold** is pure Euclidean distance from the tab *band*
  (`tear_threshold_crossed`), so the hysteresis is uniform in every
  direction and dragging along the strip still reorders.
- The torn window is positioned `cursor − grab` (grab = pointer offset
  into the dragged segment, frame-relative) and **re-anchored from the
  live `GetCursorPos` right before the handoff** — the pointer keeps
  sliding during the ~100ms window creation, and the Windows modal loop
  anchors at the *current* cursor.
- **Drop detection**: winit synthesizes a `WM_LBUTTONUP` to the torn
  window when the Windows modal loop exits (`WM_EXITSIZEMOVE`); on
  X11 the first client pointer event after the WM's grab ends serves
  the same role. Manual-follow commits on the carrier's real left release.
  A 120s `about_to_wait` failsafe abandons orphaned tracking.
- **Re-dock hit-testing** runs on the torn window's `Moved` stream
  (`WM_WINDOWPOSCHANGED` keeps firing inside the modal loop), preferring
  the live cursor over the frame+grab approximation everywhere a query
  source exists — `GetCursorPos` on Windows and x11rb
  `QueryPointer` on X11. The approximation alone misses: the WM anchors
  its move grab at the *press* position while `grab` is computed at
  *tear* time, a drift a session recording measured at 55-86px under
  Mutter — more than the whole band. The latched target's strip paints a
  cross-platform accent **wash + pane-edge border + capped insertion
  marker** (`kettle_render::tab_drag`); on Windows the dragged window
  additionally goes translucent (`WS_EX_LAYERED` + `LWA_ALPHA`, verified
  compatible with the wgpu flip-model swapchain); a hidden single-tab
  `auto` bar **materializes** while hovered so the drop target is
  visible.
- **Frozen-drag rescue (X11)**: a native handoff the WM accepts but never
  acts on (e.g. `_NET_WM_MOVERESIZE` racing a just-created, unmapped
  window) would leave the torn window frozen mid-air once the pointer
  leaves the capture-holding source window's bounds. An `about_to_wait`
  tick (`torn_drag_pointer_tick`, 16ms while active) therefore polls the
  real pointer, demotes a stalled handoff on
  travel-without-`Moved` evidence (a single incidental placement `Moved`
  is not proof of health), carries the torn window itself, and keeps the
  dock hit-test live. Commit-time revalidation distinguishes an
  Esc-cancel from a real drop by PHYSICAL button state — the X11
  `QueryPointer` button mask, the same tell the Windows release path
  reads via `GetAsyncKeyState` — because position heuristics cannot: Esc
  moves the frame, never the pointer, and the WM's restore `Moved`
  re-syncs any frame-anchor estimate before the commit event arrives.
- **Cursor + pre-tear affordance**: the OS cursor shows
  `Grab`/`Grabbing` for the whole armed/dragging gesture (first in the
  `sync_cursor_icon` priority chain so it cannot flicker mid-drag), and
  the reorder ghost's shadow/opacity escalate with `TabBar::tear_lift`
  (0→1 over the band-to-threshold distance) so the tear point is
  telegraphed instead of springing a new window unannounced.
- A **lone-tab** window's tab drags the whole window with dock tracking,
  without recreating its window or PTYs. On macOS both new tears and
  subsequent lone-tab gestures use manual-follow. AppKit's
  [`performDrag(with:)`](https://developer.apple.com/documentation/appkit/nswindow/performdrag%28with%3A%29)
  requires the original mouse-down event; winit's handoff receives the
  current mouseDragged event at Kettle's tear threshold. The lone-tab
  manual anchor is computed from the original press, and the threshold-crossing
  motion immediately moves the window and updates the insertion target.
  A coalesced first motion followed directly by release therefore needs no
  additional move event to complete docking. Windows/X11 retain native
  whole-window movement when available and the diagnostic manual-follow
  override is unset; an unavailable handoff falls back to manual-follow.
- Native macOS **caption drags** of a lone-tab window join the same dock
  tracking, including when `tab-bar = auto` hides its strip. Window-scoped
  AppKit observers qualify the original pointer event before a `Moved` event
  arms tracking; programmatic moves do not arm it. AppKit continues moving
  the window. A bounded pointer tick observes release or cancellation and
  closes an emptied donor through the normal window-dispatch funnel. These
  gestures never enter the failed-handoff manual rescue. Multi-tab captions,
  disabled detaching, `tab-bar = off`, and pointer-owning modals retain ordinary
  native movement. Both the client-release and polling paths revalidate a
  caption's final latch and cancellation before transferring its tab.
  Drag coordinates use one logical desktop on macOS, then convert into each
  target's physical client coordinates for the existing band hit-test.
  Windows and X11 keep their physical desktop coordinates.
- **Wayland** uses advertised data-device and toplevel-drag protocols on
  Winit's existing connection. A private per-drag MIME capability identifies
  same-process tabs; no tab data or filenames cross the drag source. New
  carriers attach before mapping; mapped lone windows attach after start and
  temporarily hide CSD to prevent its subsurfaces intercepting a rejoin.
  Cancel restores the original tab index, or keeps the carrier if its source
  closed. Unsupported compositors retain tear-at-release and the chooser.

The keyboard `move_tab_to_new_window` action (alias `detach_tab`)
performs the same live in-process move. `move_tab_to_window` opens the shared
keyboard-accessible menu with live same-process destinations. Rows share a
snapshot of the source tab's pane IDs; selection revalidates both windows and
resolves those IDs before using the existing docking path. Closing a destination
leaves the source intact. An emptied source closes normally.

On Wayland, `wayland` shares Winit's display but owns its protocol queue.
Its reader wakes the event loop after socket reads, including Winit-only reads;
it sleeps when idle. Recent native presses identify the source window and seat
for `xdg_activation_v1`. Requests retain both windows until completion, expire
after two seconds, and revalidate the destination before activation. Transfer
reveals the destination; only native focus events update focus while the source
remains open. Live-window checks take O(n log n) time and O(n) space.
A completed owned drag gives a two-second, one-use activation permit for its
recipient surface. A held primary press remains eligible until release;
multiple pointer seats use the chooser rather than guessing the press's seat.

External `text/uri-list` drops negotiate Copy only. At most two owned pipe
readers accept 1 MiB, 32 local paths and 16 KiB per URI within two seconds.
Parsing is linear in bounded input bytes and preserves Unix filename bytes.
Delivery rechecks the original pane, broadcast scope, input generation, modal
and preview focus, then uses the shared quoted/bracketed paste and video
receipt paths. Workers wake the event loop and are canceled and joined at
shutdown; an idle window has no drop polling timer.


Kettle no longer sends cross-process
handoffs (Unix SCM_RIGHTS socketpair + the JSON-file fallback), which
respawned shells rather than moving live PTYs. The deprecated `--tab-handoff`
and `--tab-handoff-fd` flags remain only to receive a handoff from an older
Kettle.

### Session restore

Per-pane working directory + tab/split tree are captured live as the
user works and atomically written to `session.json`. A pane's working
directory is the shell's last OSC 7 report, else the OS's read of the shell
process. Labels, splits, new tabs, and ctl all use that one value. The
session is **multi-window**: `Session` carries `windows: Vec<SWindow {
tabs, active, geometry }>` and restore reopens *every* window at its
(monitor-clamped) saved position. Replay on the next
launch follows `restore-session = auto` by default. On macOS, `auto` reads
`NSQuitAlwaysKeepsWindows` from the app's NSUserDefaults domain, then the global
domain. A true value keeps windows; false corresponds to the checked "Close
windows when quitting an application" box. If neither domain sets a value,
windows are kept. On Linux `auto` restores (no system setting exists; GNOME's
Ptyxis restores by default); on Windows it is false. `true` always enables
restore and `false` always opens fresh; legacy boolean spellings still work.
`--restore` enables restore for one launch and `--layout NAME` remains independent.
The session is saved only in restore mode, so a fresh window never clobbers a
saved layout. Privacy rules and crash recovery prompts do not change.

Only one process restores and writes the default session. Any launch with
arguments runs as its own process, and the activation lock cannot tell which
one owns the session: an `-e` or `--profile` process that starts first holds
it, and a bare launch it refuses then runs beside it with no lock. So the
owner holds `session.owner.lock` beside `session.json` from startup until it
exits (`DefaultSessionClaim`). Profile, `--new-process`, `-e`, `-d`,
quick-terminal and `--layout` launches never take it. A launch whose restore
mode is off takes it only once restore mode is on, so it cannot hold the
session it will not restore, and it creates no file meanwhile; it removes a
leftover output file only under a lock held for that and released. A launch
that finds it held is a secondary for life: no restore, no write, no cleanup
of either file, no sweep wake, and no takeover when the owner exits. Another
build's primary (#575) is the exception, as before: a newer build waits for it
to exit, then takes the lock. `default_session_restoring` (restore mode, then
ownership) gates the load and every save, and the content cleanup asks the
same claim, so they cannot disagree. An explicit `--restore` the launch cannot
honour opens fresh with a translated notification.

A `--config FILE` launch's default session is that file's own
(`launch_session_path`, chosen once at startup and given to the claim, the
writer and the load): `session-<digest>.json` beside `session.json`, the
digest being 32 hex digits of SHA-256 over the file's canonical path, with
the same `.content`, `.json.lock` and `.owner.lock` siblings and rules. A
`--config` that names the default config file keeps `session.json`.

Saving has three triggers. Gestures save at the end of dispatch: tab, split
and window changes, and every key-bound action except scrolling. A sweep
catches what no gesture announces (a `cd`, a divider, a window move, output)
at most every `SESSION_SWEEP` (2 s), on event-loop turns that run anyway. Any
window event except a redraw, and any user event, marks the session touched;
after every window's turn, a touched session whose sweep is not yet due asks
for one wake at the end of the interval (`SessionSweep`). The wake carries no
event and asks for nothing more, and an idle Kettle gets no events, so a
change before going quiet is written within 2 s and idle stays idle. Quitting
saves once more through the same gates and waits at most 1.5 s for the write.

Save Layout reuses the title editor's single-line field and all of its layout,
IME, hit-test, control-geometry and accessibility projections. It captures the
same multi-window snapshot as automatic saving, excluding the quick terminal,
and uses the named-layout writer with strict filename validation and visible
failure feedback. It does not change the current automatic save destination.
Profile launches use separate processes because configuration is application-wide.
The dropdown, native Shell submenu and palette share profile launch entries from
the shared profile inventory. The palette snapshots that cache and its readiness
when it opens, so ranking, row activation and geometry use the same list until
reopening. Inventory completion does not replace choices under the pointer.

Before creating any native window, renderer, or PTY, restore validates the
entire normalized session: at most 16 non-empty windows and 256 pane leaves,
with no surface above 32 Mi pixels and no more than 64 Mi pixels
across all restored windows. Every saved rectangle is clamped to the current
monitor layout. The first approved geometry is applied before native creation,
and restored windows remain hidden until a frame is presented, avoiding a
default-size flash and attacker-controlled partial restore.

```mermaid
sequenceDiagram
    autonumber
    participant Shell as Shell (PTY)
    participant Core as kettle-core
    participant App as App (event loop)
    participant W as Session writer thread
    participant FS as session.json + session.content
    participant Next as App (next launch)

    Note over App,W: Gestures save at once
    App->>App: tab / split / window change, key-bound action
    App->>W: SaveJob (content key unchanged → Keep, else Write)

    Note over Shell,App: Changes no gesture announces
    Shell->>Core: output, OSC 7 cwd
    Core->>App: Wakeup user event → session touched
    App->>App: sweep due (2 s since the last)? sweep on this turn
    App->>App: otherwise ask for one wake at last sweep + 2 s
    App->>W: SaveJob from the sweep<br/>(streaming output at most every 30 s)

    Note over W,FS: One lock across both files
    W->>FS: session.json.lock, then session.json if its bytes changed
    W->>FS: session.content if its bytes changed<br/>(staged, synced, renamed, directory synced)
    W-->>App: SessionResave on a stale file or a failed save

    Note over Next,FS: Next launch, if it holds session.owner.lock
    Next->>Next: resolved restore-session OR --restore?<br/>(else open a fresh single-pane window)
    Next->>FS: read session.json, then session.content if its digest matches
    FS-->>Next: windows → tab trees + per-pane cwds
    Next->>Core: spawn shell per pane<br/>(working_directory = saved cwd)
    Note over Core,Next: Pane reappears in same<br/>tab/split/cwd as last exit
```

Four notable invariants preserved by this flow:

- **Durable private write** — `session.json` is staged beside its destination,
  synced, atomically replaced, and followed by a parent-directory sync. It is
  mode `0600` on Unix (including when replacing a permissive legacy file), and
  a symbolic-link destination is refused. A power loss cannot expose a
  truncated/partial JSON snapshot.
- **OSC 7 catchup** — kettle parses the shell's OSC 7 stream
  continuously, not just at startup; pane cwd updates the moment
  the user `cd`s.
- **No replay of failed spawns** — if a saved cwd is gone (deleted /
  unmounted), the pane spawns in `$HOME` and logs a warning instead
  of aborting the whole restore.
- **Two on-disk vintages** — `validated_restore_windows()` reads both the
  `windows` array and the legacy single-window top-level fields, and
  save dual-writes window 1 into those legacy fields, so an older
  kettle can still read a new `session.json`. (`resumed_inner` takes only
  the consumed-once CLI fields; a wholesale `mem::take` of the
  CLI-options struct would silently disable the `--layout` /
  `--restore` / `--tab-handoff` loads.)

See the [version history](VERSION-HISTORY.md) for the shipped session-restore
hardening ledger.

## Archived Windows performance evidence boundary

Kettle 4.0 removed the Windows PowerShell comparison suite from `scripts/perf/`.
The complete final harness is archived at the `v3.3.0` tag. This section keeps
its implementation history; none of the paths or commands below are part of the
current test or release architecture.

The archived suite was a release-evidence system, not a collection of ad-hoc
timers. Its orchestrator created a new result directory, resolved and read-locked
every production harness script and generated comparator configuration,
recorded their SHA-256 identities, and held those locks until the live run
finished. Release evidence compared a clean current checkout with an exact
executable from a verified prior release; both candidates carried full
source-commit and binary identities.

```mermaid
flowchart LR
    O["perf-all.ps1<br/>lock harness + configs<br/>capture machine/display/toolchain"] --> S["Williams-balanced<br/>terminal schedules"]
    S --> P["startup / idle / latency /<br/>throughput / hover / monitor probes"]
    P --> C["current-user named pipes<br/>nonce + exact client PID<br/>bounded binary/JSON frames"]
    W["pinned WSL launcher +<br/>pinned vtebench source"] --> R["locked Windows relay<br/>private binary stderr frame"]
    R --> C
    C --> E["raw JSON and DAT evidence"]
    E --> V["retained no-follow snapshot<br/>strict UTF-8 + bounded tree"]
    V --> G["score.ps1<br/>schema + provenance +<br/>statistics gates"]
    G --> U["sanitized JSON-only bundle<br/>exact-handle revalidation"]
```

Several archived boundaries were deliberate:

- Live result transfer never trusted a predictable temporary pathname.
  Throughput and vtebench relays used current-user-only named pipes, random
  capabilities, exact client-process ancestry, bounded frames, strict UTF-8
  where the payload is textual, and finite connect/read/process deadlines.
- WSL vtebench inherited terminal output so the emulator received the real
  workload, while a separate binary control frame carried only the exit status
  and bounded DAT evidence back to the locked Windows relay. The Windows WSL
  launcher, relay, Linux source revision, built binary, and workload runner were
  part of the recorded toolchain rather than ambient command-name lookups.
- Scoring opened a bounded, no-follow snapshot of every authoritative input and
  retained identity locks for the full evaluation. Duplicate or
  case-equivalent JSON keys, byte-order marks, invalid UTF-8, oversized files,
  reparse points, and post-open identity changes were fatal.
- Publication copied only the allowlisted JSON result set into a newly created
  staging tree. The sanitizer retained exact handles, revalidated the complete
  tree after the move, and rolled back if a path, stream, child set, or content
  identity changed. Raw evidence remained private and was never modified in
  place.
- Physical-display identity accepted WMI only as a same-instance
  monitor/connection pair with an explicitly physical Windows output
  technology. Miracast and indirect display paths were excluded. If that
  connection was absent, the fallback bound one desktop source to one active
  physical CCD monitor/connection pair, required its exact
  `GUID_DEVINTERFACE_MONITOR` class, derived a single registry location from
  that strict path, and validated the complete EDID and CCD identifiers. It
  never mixed WMI monitor identity with a CCD connection or scanned registry
  instances by model. The scorer distrusted the serialized acquisition,
  reconstructed unique monitor/connection/screen mappings, and re-applied the
  physical allowlist; missing, ambiguous, synthetic, or inconsistent evidence
  remained unidentified.
- Display topology was part of the run identity. Only the dedicated transition
  probe could move Kettle between the two pinned EDID-backed screens; any other
  topology change invalidated release evidence. Virtual or fallback displays
  could exercise the manifest and synthetic protocol paths but could not
  support a comparative release claim.

At `v3.3.0`, `docs/TESTING.md` defines the suite's validation gates and
`docs/PERFORMANCE.md` defines the claims that could be made from a passing run.

### Video viewer presentation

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


## Extended terminal colours

OSC 4 palette indices remain 0 through 255. Its indices 256 through 260 and
OSC 5 indices 0 through 4 alias five separate internal slots (269 through 273)
for bold, underline, blink, reverse and italic colours. Dynamic foreground,
background and cursor remain slots 256 through 258; internal dim slots are
unchanged. OSC 105 resets only special colours. Queries preserve their original
OSC prefix, index and BEL/ST terminator.

OSC 6 and 106 select the five attribute colour modes and mode 5, which permits
attribute colours to override explicit ANSI colours. All start disabled. These
OSC resources persist through RIS and DECSTR, like existing OSC colour values.
Rendering applies blink, bold, underline, then italic foreground precedence;
reverse selects the background before SGR inversion. Bold and italic colour
modes suppress their corresponding font style. Stored cell attributes remain
unchanged, and the default-off path preserves existing rendering.

The standard-library parser accepts X colour-space names `rgbi`, `CIEXYZ`,
`CIExyY`, `CIEuvY`, `CIELab`, `CIELuv` and `TekHVC`, in addition to existing
`rgb:` and hash forms. Conversion uses a fixed D65 white point, the sRGB matrix
and transfer function, rounding to 8-bit channels after channel clipping.
It does not consult an X server display profile or implement its gamut mapping.
Lab/Luv chromatic components follow Xcms's normalization by 100; Lab uses the
continuous CIE inverse below L*=8 rather than the historical Xlib low-light
formula. TekHVC uses its red reference and 7.50725 chroma scale. The xyY/uvY zero-luminance and Luv/HVC zero-lightness cases
map to black; undefined nonzero-luminance chromaticity is rejected.

Each floating component is at most 48 ASCII bytes with absolute value at most
one million; only finite decimal/exponent values are accepted. RGB intensities
and CIExyY/CIEuvY luminance are bounded to 0..1, lightness to 0..100, and xy
chromaticity to the physical triangle. CIEXYZ accepts nonnegative components
up to one million before conversion and channel clipping. Invalid
specifications leave the previous colour unchanged.
The no-std parser retains its existing integer RGB syntax.


### Screen reverse video

DEC private mode 5 reverses default foreground/background and ANSI pairs 0/7
and 8/15. Other palette entries and explicit RGB colours retain their values.
The colour table carries this display mapping in its existing mode byte;
terminal cell attributes and the `u32` input-mode contract stay unchanged.
OSC sets, queries and resets address displayed slots, including updates made
while reverse video is active. The renderer resolves mapped defaults for pane
backgrounds, both text paths, cursor overlays and inactive-pane dimming.
A theme cursor matching the original foreground follows it to the original
background. Explicit OSC 12 cursor colours retain their set/query round trip,
including a value equal to the normal foreground.

DECRQM and private-mode save/restore recognize mode 5. DECSTR preserves it, as
XTerm does; RIS restores normal video while retaining the other OSC resources.
Mode changes fully damage the terminal without reinterpreting stored text,
protection, grapheme payloads or retained images.

### Settings layout

`kettle-ui::settings` owns the field catalogue, descriptions, bounded search
editor and stable category/field identities. Search projects matching fields
in catalogue order; edits still use the original config key and persistence
path. `kettle-render::settings_layout` owns the centered panel, responsive
panes, visible rows, value chips, search field, grouped headings and pinned
footer rectangles. Rendering, mouse hit tests, inline editing/IME, AccessKit
bounds and `ctl ui_geometry` consume that layout with chrome font metrics,
independent of terminal cell scaling. Diagnostics expose category, row, chip,
label, description and search rectangles without the search query or values.

Narrow category strips reserve overflow-arrow rectangles with target category
indices. Pointer clicks and wheel notches resolve through `SettingsLayout`,
then apply the same category transition in `SettingsNav`. Short panels reduce
padding and omit the repeated title; the shortest panels place Search and the
category strip side by side. Group headings are omitted when needed to retain
a complete focused field. Picker geometry similarly reduces outer spacing to
retain its header and one result. The renderer uses `visible_resize_overlay`
for both size-chip text preparation and drawing, suppressing it under Settings
or a picker card. After a font-size action kettle-ui sets
`Overlay::resize_overlay_text` to the translated size and grid; the chip is
sized from the shaped text, and the same string is a polite live region.
The chip is static: the resize or font change that shows it draws it, and
`about_to_wait_inner` wakes once at its expiry (`resize_chip_wait`) for the
frame that erases it, rather than redrawing it at the ~30 fps animation tick.
Under `after-first`, `window_resize_chip` skips a resize that enters or leaves
fullscreen or maximized (winit's live state at each committed resize; macOS
reads fullscreen only) and clears a chip left up from before it. A commit at
the size the window already had leaves the chip as it is: a native fullscreen
exit that restores the saved frame commits that size twice.

### Paste consent and context-menu nesting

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

### Automatic shell startup and command outcomes

`kettle-ui::shell_integration` extends the core `shell_startup` launch additions
with immutable files verified by `owned_dir`. It composes with agent startup,
clears borrowed launch state at each shell's bootstrap, and loads the canonical
bundled hooks. No startup files belonging to the user are changed.
The per-file verification read limit is 64 KiB, covering the Fish integration.
Startup variants are content-addressed. Under the install lock each launch
refreshes the verified directory's mtime; cleanup preserves every variant used
within 24 hours and up to four older variants. The recent variants take priority
over the count limit because starting shells may still reference them.

Automatic Bash uses `--posix` and `ENV`, with `--login` for actual login shells.
Its startup file disables POSIX mode and `inherit_errexit`, restores the user's
`ENV`, clears exported helpers, then sources the login profiles or interactive
rcfile according to the invocation flags before loading hooks. User startup is
sourced at top level so its declarations retain their normal scope. macOS system
Bash 3.2.57 ignores this `ENV` route and reads normal startup even with `--posix`;
Kettle leaves `/bin/bash` and `/usr/bin/bash` untouched there. Those shells retain
login state and logout processing and can use manually installed hooks.
Fish removes only Kettle's entry from the current `XDG_DATA_DIRS`, preserving
changes from earlier user snippets. Zsh wrappers accept readable text or compiled
`.zwc` startup files, as the core `.zshenv` wrapper does.

The core reader stores bounded known command outcomes separately from prompt
navigation, anchored to primary-grid document rows at command start. The UI
captures outcomes into render snapshots and returns target monotonic prompt rows
from `Terminal::jump_to_prompt_row` so prompt jumps trigger a bounded 450 ms
arrival wash (or a wake-once static tint under `reduce-motion`) without shifting
text layout. `scrollbar::command_tick_rect` places a tick across the scrollbar's
column alongside a 2 px left-gutter exit-status bar on visible command rows
(contrast-checked theme green on zero, red on non-zero). Settings switches and
`auto` scrollbars ease via cubic ease-out (`140 ms` / `120 ms`) when motion is
allowed and snap with zero idle wakeups once settled; the resize chip remains
static and wake-once. `kettle_render::pane_scrollbar_geometry` gives that
column, the thumb and the pointer's hit strip to rendering, the pointer,
AccessKit and control diagnostics alike, so each sees the bar as it is painted,
widened or not. Terminal grid, text hit tests and IME layout do not change.

## Process exits and persistent chrome notices

The UI applies exit policy only after ordered PTY EOF or the existing bounded
Windows drain. A successful direct-child status closes `close-on-success`
panes; failures and `hold` panes retain their grids and release the child handle.
A late status is polled on the existing bounded held-child cadence.
`ProcessLaunch` retains a clone of the actual spawn command builder in memory,
including cwd, invocation name and environment. Held-pane restart replays it
with the same pane ID and split placement; failed spawn preserves the old pane.
The snapshot is never serialized or logged.

Persistent exit banners and config diagnostics reuse the update-toast painter.
Their overlay rectangles are projected once for paint, pointer hit testing,
AccessKit and `ctl ui_geometry`; they do not reserve terminal rows or move IME
coordinates. Config diagnostics retain tokenizer source lines and raw key names,
exclude values, and cap the notice at three entries plus a remaining count.
Tab accessibility uses the renderer's `TabBar` segments and control rectangles
on either axis, with pane anchors to reject stale actions after tabs close.

## Quick terminal

`kettle-ui::quick_terminal` owns a pure visibility/focus-return model and screen
geometry. `App` owns one optional quick-window sequence alongside its regular
windows, so hiding preserves the same Mux and PTYs. The event-loop integration
reuses window construction, renderer initialization, focus reports and frame
scheduling. A 150 ms slide in on show and out on hide uses the shared system
motion preference; no worker mutates window geometry. The slide out is the
slide in played backwards, so a toggle mid-slide turns it around where the
window is. Slides start at the toggle: on macOS a window wholly off the screen
is occluded and presents no frame, so a new window cannot paint until the
slide brings it on screen. A slide out hides the window once it is off the
screen, then parks it on its frame for a show that does not slide. The quick
workspace is excluded from normal saved sessions. The cold-launch quick-window
identity is assigned when App is built, before Lua startup actions or session
snapshots. Existing window activation paths update the same
visibility/focus-return model. macOS screen selection, placement and animation use logical AppKit points, moving before resizing so
mixed screen scales cannot reinterpret destination dimensions. AppKit keeps a
floating window's top below the menu bar, so the target's top is the visible
frame's, and a top slide starts wholly above the screen at the pop-up menu
level, returning to the floating level once it settles or hides.

`kettle quick-terminal` uses `kettle-ctl` activation with a validated
`toggle_quick_terminal` action and the existing per-launch idempotency key,
private endpoint, bounded queue and confirmation timeout. A lost reply cannot
toggle twice. A bounded desktop-issued Wayland activation token travels only
with a quick toggle and is consumed through the existing Wayland bridge; it is
never logged. An expired or absent token cannot bypass compositor focus policy.
A new primary starts directly in its quick window. Native hotkey
registrations are scoped resources: Carbon handlers on the macOS main thread,
and an X11 connection whose passive grabs end when the registration drops.
Settings capture reads physical modifiers, including composing Option, and
canonicalizes shifted US punctuation to base keys plus Shift before persistence
and native registration.
Native callbacks only enqueue an event-loop toggle. On Wayland, a dedicated
`kettle-shortcuts` thread drives async zbus, with Registry registration before
other portal calls. A trusted app-wide file lock arbitrates across build primaries;
waiters poll for takeover. A portable model gates repeats until Deactivated and
resets on session/connection loss. Commands coalesce through shared desired state,
while bounded, generation-tagged activations carry tokens outside Debug events.
The window-less event drain consumes tokens through the existing Wayland bridge
and republishes Settings/accessibility. Request signals are subscribed before
calls, with bounded bodies and sender/session/request validation. Bind outcomes
persist a private, bounded, desktop/chord-scoped prompt suppression record;
response 2 is deliberately treated as ambiguous. Configuration only loses its v2
action on an unsupported-method error. A nonempty preference change keeps the
existing session or pending dialog. Desktop-owned trigger text is bounded and
sanitized; absence means unknown, not unbound. Wayland size ignores Position and
skips Kettle's slide. Tokenless activation is best effort under compositor policy.
Windows and unsupported Wayland desktops retain the CLI desktop-shortcut fallback.


Link hover and hint chrome use `kettle-render::PaneStatus` projections from the
focused terminal rectangle. `link_status_layout` shares destination elision and
avoidance bounds across painting, AccessKit and `ui_geometry`: the hovered
link's cells, then the row holding the visible text cursor
(`Terminal::visible_cursor_row`). When the bottom edge or the usual placement
would cover that row, the top edge is tried first (top left, top right, then
just below the link). Only if all three are blocked does the usual placement
apply, and it can cover that row.
Hint chips share `hint_label_rect`. The legend wraps and moves clear of bottom-row chips when
space permits. Quick select with nothing to label shows "No hints here" in
the legend's place for three seconds (`NoHintsNotice`, `no_hints_status`),
which the scheduler expires and which a screen reader hears as a polite
status. All are passive overlays, so they reserve no terminal cells and
do not change pointer grid mapping or terminal IME placement. A hover records
`LinksScanKey` at native pointer movement and becomes invalid on viewport or
focus changes. Typing, wheel input, pointer exit and focus events explicitly
dismiss it. Modifier presses preserve it so the advertised opening gesture
remains visible. A selection drag suspends hover in `link_under_native_pointer`,
and `link_rects` clears the hover flag of a link group any of whose cells is
selected, leaving its status and hand cursor. The hand also needs
`link_click_opens`, the test the press makes (`link-single-click`, or Ctrl or
Cmd held), so a plain hover keeps the I-beam and a modifier change re-syncs the
cursor. Hint actions and their legend share `hint_action`; OSC 8
captions use the URI rather than their displayed text. The underlines
themselves are pane quads: `terminal::link_decoration` picks each line from
the link's hover state, its source and `link-underline`, and pane quads are
rebuilt every frame, so a reloaded mode repaints without a cache key.

## Disposable session content

`kettle-core::restore` snapshots the primary grid (including its history while
an alternate screen is active), generating printable text and SGR from cells.
The raw PTY stream is never persisted for this feature. Hyperlinks and other
controls cannot enter the snapshot. Validated UTF-8 cell boundaries and each
cell's grapheme mode preserve widths even across DEC 2027 changes; replay
generates its own mode controls, then restores the new shell's configured mode.
DECSCA protection is not SGR, so each row saves it as runs of cell indexes;
replay generates `CSI 1 " q` and `CSI 0 " q` around those runs and turns
protection off before the row ends, so nothing the new shell writes is
protected.
Rows, encoded bytes and pane/window counts
are bounded. `kettle-ui::session_content` stores a versioned, SHA-256-bound
sidecar next to the session layout through `kettle-state` private durable writes.
It writes version 2, whose rows are `[text, wrapped, cells, protected]`, and
also reads version 1, whose rows may lack `protected`. A loaded file of either
version is brought to the current form, with no protected runs where the file
had none, before the same validation.
The digest prevents applying an old sidecar to a changed layout; it is not an
authentication mechanism. Content remains untrusted and is validated again on
load. One coalescing writer thread serializes layout, content and
output-disable cleanup; an interrupted pair safely loses content rather than
applying it to another layout.

A save builds a `ContentKey` before it walks any grid, without a grid lock:
the layout hash, `restore-scrollback-lines` and `-remote`, the window order,
and per pane its id, output and geometry generations, whether it counts as
remote, and where its last remote session ended. The generations are sampled
first, so output racing a snapshot changes the next key rather than hiding in
this one. `ContentThrottle` then decides: the exit save, a stale file, the
first save and a changed binding (layout hash or either setting) write; an
unchanged key keeps the file (`ContentJob::Keep`, no grid walk); a sweep that
sees the previous sweep's key writes, because the output went quiet; a save 30
seconds after the last write writes; anything else is put off and asks for the
sweep's wake. Gestures follow the same rules except the quiet one, so they
cannot bypass the interval. The writer's single pending slot folds jobs: a
newer session wins, and a `Keep` never replaces a `Write` or `Remove` still
waiting. The writer holds the content file it last wrote open, with its size,
time and a digest of its bytes; a `Write` of the same bytes to the same file is
skipped, and a `Keep` that finds the file deleted or replaced reports it.

Both files are written under one hold of `session.json.lock`, so another
writer cannot pair its layout with this content in between. A lock timeout or a
failed `session.json` write changes neither file; a failed content write
removes the old content only when `session.json` was just replaced. A stale
file or a failed save sets a flag the next save reads, taking a fresh snapshot,
and wakes the UI thread (`UserEvent::SessionResave`), at most three failures
in a row.

With `restore-scrollback-remote = false`, a remote pane saves no rows. When a
pane stops counting as remote (or restore replays output saved as remote), it
records the document row just past the bottom of its primary screen
(`kettle_core::restore::primary_end_row`, numbered from
`Grid::history_origin`). Rows before it stay out of the saved output while any
of them remains in the grid, and rows after it save as local
(`snapshot_from`). Rows leave only from the grid's old end: eviction, a
scrollback clear, or a reset.

Restore consumes content in window, tab and DFS leaf order. Each terminal
parses validated content and a localized divider before its PTY reader or child
starts, then resets attributes for the fresh shell. Restored rows therefore use
the normal grid, scrollback, search, selection, accessibility, control geometry
and IME paths. No chrome or terminal rectangle changes. A successful startup
restore removes its sidecar; later session saves capture the current grid again.

Off Windows, `kettle-core::term::seed_restored_content` then arms a one-shot
restore clear guard in the vendored engine (`term/restore_clear_guard.rs`) at
the cursor row below the divider. The anchor is a stable row identity
(history origin plus history size plus screen line), which ED 3's history
purge leaves unchanged, stamped with the grid geometry. The first ED 2 on the
primary screen with the cursor at the home position consumes the guard: it
erases from the anchor row down and puts the cursor there, so a startup
`clear` in any of its byte orders keeps the restored rows in view. ED 3
never touches the guard. Any other erase (ED 0/1, ED 2 away from home, ISO
or DEC selective erase), a primary-screen scroll, the alternate screen, RIS,
DECALN, DECCOLM and the first OSC 133 A prompt mark (applied in wire order
through the synchronized-output marker queue) disarm it, after which the
engine behaves as upstream. User input reaches it through an atomic flag:
`Pane::record_user_input`, which every user-input writer calls, sets it
without locking the terminal, and the engine reads it under the terminal
lock when it next parses output, decides an ED 2 or resizes. Focus reports
bypass that path and do not disarm. A resize before any output re-anchors
to the reflowed cursor row; after output it disarms, and a geometry change
that bypassed `Term::resize` fails the stamp check and falls back to the
upstream clear. Windows stays unarmed because ConPTY's repaint behaviour has
not been verified against the guard.

System appearance is observed independently of a window's rendered palette.
Linux appearance and reduced motion share a bounded XDG Settings worker
transport (`kettle-ui/src/portal_settings.rs`): subscriptions precede snapshots,
owner changes invalidate state, and retries and shutdown stay off the UI thread.
Reduced motion reads `org.freedesktop.appearance reduced-motion`; only where the
portal has none does `motion::SystemMotion` start a second watch, on GNOME's
`org.gnome.desktop.interface enable-animations` through the same portal
(`Preference::resolve`). Where the portal has neither key, or there is no
portal, a GNOME-like session (`XDG_CURRENT_DESKTOP`) reads GNOME's own switch
with the first `gsettings` on an absolute `PATH` entry that the process may
run (as `faccessat` decides it for the effective user) and that starts: the
search moves past one that cannot be started, such as a script whose
interpreter is missing, all within the read's deadline and stop, so an
unusable one earlier in `PATH` cannot hide a working one. The search yields
one item per `PATH` entry, hit or miss, and the deadline and stop are checked
before each entry is looked at, so a lookup held past either (a hung mount)
is the last one that search starts. The one that ran
is kept for the refreshes until it no longer starts; one that never started
is not kept, so each refresh searches again and finds a later fix
(`motion/gnome_local.rs`, `Preference::linux`). Finding `gsettings` and the read run on the watch's
own thread. The first answer is due two seconds after the watch starts,
lookup included, and is no longer pending then even if the thread is still
held in the filesystem; each later read has two seconds and 64 bytes of
output. A read's child is killed and reaped when it overruns or the watch is
dropped, and no child starts past a read's deadline or after the stop. The
read is repeated every 30 seconds so a change applies, and a failed one keeps
the last answer. Dropping the watch never waits on the filesystem: it stops
the thread and joins it within half a second, and otherwise leaves a thread
held in a lookup or spawn to end on its own. A watch distinguishes a pending first answer, which holds motion
back until the desktop answers or a bounded call fails, from an unavailable
one. Under `auto` the portal watch starts on the first event-loop turn, the
portal's GNOME watch as soon as the portal says it has no `reduced-motion`,
and the local read once neither has an answer (`SystemMotion::prepare`), so
that wait ends before the first motion. A desktop that says nothing allows
motion.
That worker and every other session-bus connection Kettle opens itself (global
shortcuts, notifications, the image viewer and file-manager hand-offs) connect
through `kettle-ui/src/dbus_bound.rs`, which reads each message's 16-byte
primary header first and discards a message declaring more than 64 KiB before
zbus sizes a buffer for it (one declaring more than the protocol's 128 MiB
still ends the connection); the AccessKit screen-reader connections are opened
inside that crate and are not covered (see `docs/AUDIT-DEFERRED.md`).
macOS observes system appearance separately because forcing NSWindow appearance
to match the palette suppresses winit's window appearance notifications.
Both sources enter the existing theme synchronization and all-window redraw
path; colour-scheme reports use the resulting palette's lightness.

### Linux Wayland header bar

`linux-titlebar-style = tabs` draws a native-looking libadwaita header bar when
Wayland negotiates client decorations. With one tab, no title edit, `tab-bar`
not `always`, and the bar at the top, `lone_header_title` keeps a single 46
logical pixel row (`TabBar::lone_title = true`, `header_height = 0.0`): `+` and
Find/`≡`/window controls flank the window title in bundled Fira Sans Bold
(`header_title`), and any dock preview paints its tab and insertion marker inside
that existing 46 logical pixel header without resizing panes. When multiple tabs
are open, or with `tab-bar = always` or an inline tab-title edit,
`linux_two_row_tabs` switches to an 82 logical pixel two-row header
(`header_height = 46 * scale` for the `AdwHeaderBar` row plus
`LINUX_TAB_ROW_HEIGHT = 36 * scale` for `AdwTabBar`):
the `AdwHeaderBar` row plus `LINUX_TAB_ROW_HEIGHT = 36 * scale` for `AdwTabBar`):
Row 1 keeps `+`, Find, `≡`, `window_controls`, and the window-centered active
tab title in `TabBar::header_title_rect` (`prepare_header_title_in`), while Row 2
lays out tabs across the full `0..width` span via `linux_two_row_tab_geometry_in`
so an even number of tabs aligns directly with equal pane splits regardless of
left/right/split window-button placement. `linux_title_space` restricts header
drag/double-click/menu handling to Row 1 (`y < tab_row_y()`), and `header_hairline_rects`
draws both the Row 1–Row 2 divider hairline and the bottom strip hairline.
The shared `WindowState::macos_titlebar_tabs` flag retains its historical name;
`linux_titlebar` identifies windows that also need Kettle window controls.
For the lone title, the painter skips the tab surface, accent line and hover
fill and resolves the title against the header (`tab_strip::tab_paint_state`);
the strip drops the close button and hint, and `linux_title_space` routes
presses on the title like empty header space. The header title is shaped in
Fira Sans Bold, registered under a family of its own so no installed font
matches it, at GNOME's 11 pt, centred on the header and fitted to its lane by
measured width with the tab strip's own shortenings; only Linux builds embed the
face. `+`, Find and the main menu are GNOME's `tab-new`, `edit-find` and
`open-menu` symbolic icons, rasterized as coverage masks (`header_icons`) in
34-point flat buttons, 7 points from the lane's ends and 6 apart, as
libadwaita lays out a header.
Find (`TabBar::search`) toggles the search bar through `toggle_header_find`
from a press, ctl or AccessKit, shows toggled while Find is open and gives way
first in a narrow Row 1 title lane. `header_hairline_rects` draws one-point
lines, 1.5:1 against the header and the terminal, along the header's bottom
edges. In the two-row GNOME header and in the macOS title bar strip
(`tab_strip::inset_pill_tabs`) the active and hovered tabs paint as pills inset
from Row 2 / the band's top and bottom and 3 points from the tab's sides
(`tab_pill_rect`), all four corners rounded, with the active accent a 2-point
bar inside the pill (`tab_pill_accent_rect`); the hit rects still span the row,
and the hairline runs unbroken under the pills, painted after the strip's
buttons (`HorizontalTabQuads::separator`). Other strips keep band-high tabs.
`TabBar::header_height`, `TabBar::header_title_rect`, and `TabBar::window_controls`
carry physical coordinates to painting, pointer routing, AccessKit, and `kettle ctl ui_geometry`.
carries the same physical rectangles, localized names and hover/press state
to painting, pointer routing, AccessKit and
`kettle ctl ui_geometry`. Terminal layout, status/search bands, title editing
and IME candidate positioning continue to use the shared content area. Startup
size correction adds the header before renderer creation, preserving explicit
grid dimensions. The strip uses `resolve_chrome_bg`. Window controls follow
libadwaita: 34-point targets 3 points apart, the outermost 7 points from the
header's end (`window_buttons::ButtonLayout::reservations`), each a 24-point
disc of the header's foreground (10 % at rest, 15 % hovered, 30 % pressed,
floored at 1.15:1, 1.4:1 and 2:1) under its symbolic glyph, 1.5 to 2 points
wide. Glyphs and the title retain 4.5:1 contrast when focused and 3:1 when an
unfocused window fades the header; tab titles keep 4.5:1 when dimmed, since
they still name the tabs, and horizontal tab bars keep resting titles centered while showing configured go-to-tab shortcuts in hover tooltips and fading in keycap peek badges (`0`–`255 ms`) on modifier hold.
Outer corners remain square.

Stock winit cannot report whether the compositor granted server-side
decorations, so Kettle decides by desktop: on Wayland, when `XDG_CURRENT_DESKTOP`
names GNOME or another Mutter-based desktop (which offer no server frame), the
window is created without decorations and Kettle draws the header; elsewhere
winit keeps negotiating the compositor's frame, and X11 keeps the window
manager's. Once the window exists, its display handle confirms Wayland, and
reloads keep `is_decorated()` equal to "Kettle does not own the header". Without
a tiled-state query, maximized and fullscreen windows drop the resize band. No
text renderer or font dependency is added; the title face is a bundled asset.

Primary presses on empty space or a lone title call `drag_window`; a second
nearby press within 400 ms toggles maximize. Secondary presses call `show_window_menu`; middle
presses are consumed. The 6 logical pixel inner resize band takes priority over
header input and uses `drag_resize_window`, except when maximized, fullscreen
or non-resizable. Tiled windows retain the band because tiled state is not
available. Native window controls activate on release over
the originally pressed control, and so do `+` and Find
(`press_strip_button` / `release_strip_button`; `release_settings_gear` stays
wired if a strip configures a gear): each
shows pressed while the pointer stays on it, and a release anywhere else
cancels. A tab's close works the same way (`press_tab_close` /
`release_tab_close`, sharing `tab_close_target`): the primary button on its
`✕`, or the middle button anywhere on the tab, arms the close with the tab's
panes, and only a release where that press would close the same tab closes
it, through `close_tab_with_pointer` and its `ask-before-closing` question.
A press on a `✕` therefore never starts a tab drag. A second primary press
on a tab's body within `CHROME_DOUBLE_CLICK` and a few pixels of the first
(`double_click_tab`) opens `EditTabTitle` instead of arming the drag.
A modal that takes the pointer while any of these is held ends its press
(`WindowState::cancel_button_presses`), so the release does nothing even after
the modal has closed, and so does the next primary press, native or ctl, so a
press whose release never came cannot take a later click's release. Notice
and toast buttons, including the actionable notification body, arm on primary
press in native input and `ctl`. Release activates only over the same unchanged
target. Moving off it, a layout change, a modal opening, focus loss, or leaving
the window cancels the press. The `▾` (GNOME's `≡`) is a menu button and opens
on press, as GTK's and AppKit's do. The overflow arrows step on press. Close
follows the native `CloseRequested` confirmation policy. AccessKit exposes
the same actions. Synthetic control input can activate buttons but does not
impersonate a compositor drag serial.
The shared `portal_settings.rs` watcher also reads GNOME button-layout beside
reduced-motion and color-scheme, with bounded parsing and live updates.
Left/right lanes, order and omissions
share the control geometry. Missing or invalid settings use the default right
minimize, maximize/restore, close order.

Profile switching reads a bounded config snapshot before changing the active
path or trust mode. A missing or refused cached target leaves the active profile
in place. The reload consumes that same path-bound snapshot, so deletion after
the read cannot replace it with defaults. This preserves the existing config
reload work; profile directory enumeration runs on the inventory worker.
Inventory refresh preserves a manually scrolled menu viewport, independently of
its highlighted row. Resize and keyboard navigation still keep selection visible.

### Settings geometry and sections

`kettle-render::settings_layout` receives device-pixel metrics, surface size and
an explicit backing scale. It lays out in logical pixels, then scales every
rectangle for painting, pointer input, inline editors, accessibility and ctl.
The panel uses 72% width (560-980 logical pixels) and 84% height (360-820), with
a 16-pixel surface margin. Font metrics do not determine the backing scale.

The UI catalogue keeps fields flat and records each section heading's first
field. Reordering preserves config keys, not numeric field positions. Search
projects fields in catalogue order and displays category headings instead of
section headings. Rendered `groups` and ctl groups contain visible-projection
`first_row` indices and full heading bands. AX search derives the category
from that row while retaining category-based node IDs; browsing sections use
a separate node kind and retain field IDs and inline editors as children.

Settings hints retain key/action pairs through wrapping and rich-text shaping.
The shaping cache includes runs, resolved colors, font metrics, width, height
and family, so a theme change with identical strings refreshes the hint inks.
