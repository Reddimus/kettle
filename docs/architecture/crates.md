# Crates and code layout

Part of the [Architecture overview](../ARCHITECTURE.md). The crate dependency graph, notes on the localization, persistence and configuration crates, and where the app's code lives inside `kettle-ui`.

## Crates

```mermaid
graph TD
    accTitle: Crate dependency graph
    accDescr: The kettle binary sits on kettle-ui and the control, update, and media crates, and each arrow points to a crate the source depends on.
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
| `surface_motion` | overlay open/close transitions and the tab strip's reflow, timed with `motion::Transition`; the renderer applies each surface's `Overlay::motion` reveal (opacity, offset) after layout, so hit tests and accessibility see the settled surface |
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
