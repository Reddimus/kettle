# Agent control plane

Part of the [Architecture overview](../ARCHITECTURE.md). How `kettle ctl` and agents reach a running Kettle: protocol, policy, transport and discovery.

The agent-first control surface (see [AGENT.md](../AGENT.md) for the full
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
    accTitle: Control-plane entry points
    accDescr: kettle exec runs headless, while kettle ctl and kettle mcp reach the control server inside kettle-ui over local IPC.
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
enqueueing input and cancels it if input is rejected. The parser applies a DEC
2026 synchronized update as it arrives, so correlated boundaries inside one
apply in wire order with the text around them; their receipt timestamps
determine duration. Only a matching completion requests a semantic owner wake, including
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
[MUX-SERVER-DESIGN.md](../MUX-SERVER-DESIGN.md)): when `kettle-muxd` lands it can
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
