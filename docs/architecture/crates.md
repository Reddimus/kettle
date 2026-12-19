# Crates and code layout

Part of the [Architecture overview](../ARCHITECTURE.md). The crate dependency
graph, the localization, persistence and configuration crates, and where the
app's code lives inside `kettle-ui`.

## Crates

```mermaid
graph TD
    accTitle: Crate dependency graph
    accDescr: The kettle binary sits on kettle-ui and the control, update, media, kettle-media-native (Unix), and kettle-vt crates, and each arrow points to a crate the source depends on. Other direct edges the binary shares with kettle-ui are left out.
    bin["kettle (bin)<br/>CLI · entry · exec/ctl/mcp subcommands"] --> ui
    bin --> ctl
    bin --> update
    bin --> media
    bin -->|unix| mnative
    bin --> vt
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
    ctl["kettle-ctl<br/>agent control-plane: NDJSON protocol · CtlPolicy · local-IPC transport<br/>(Unix socket / Windows named pipe) · discovery + presence registries · blocking client"] --> state
    ctl --> media
    render["kettle-render<br/>CPU and wgpu backends · text shaping<br/>image and overlay rendering · --screenshot · offscreen self-test"] --> core
    render --> cfg
    render --> i18n
    render --> state
    core["kettle-core<br/>portable-pty · alacritty_terminal+vte · pump + parser workers<br/>regex/smart-case search · links · image/virtual/anim/relative registries"] --> vt
    core --> state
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
`locales/schema.toml`, `en.toml` and `es.toml`, validates them and generates a
`Text` enum for fixed messages plus one typed method per message with named
arguments. A missing key, a placeholder mismatch or a wrong argument fails the
build; nothing is parsed at run time. [Translating](../../TRANSLATING.md) covers
adding text.

- Each process picks one language at startup from the `language` key (`auto`
  reads the OS locale once) and passes an immutable `Translator` to the code
  that shows text. There is no global locale. A config reload keeps the
  language, except for the macOS menu bar, which follows it.
- Terminal content, user and shell names, config values, protocol text and
  notifications from plugins or terminal programs never pass through it.
- Crates below the UI return typed data, and `kettle-ui` words it. The CLI
  never takes a translator.
- Control-protocol JSON and logs stay English in every language. Where a
  notification repeats a log line, only the notification is translated.
- Measured text must be the translated text: hit tests, width budgets and IME
  placement use the same string the painter draws. The search bar, for
  example, sizes each control from its longest label in the UI's language,
  never narrower than in English.

`kettle-state` is the leaf persistence boundary shared by configuration,
sessions, the updater, recordings, logs, screenshots, pasted images and
diagnostics. Its rules:

- **Atomic, durable replacement.** A write stages a `create_new` file beside the
  destination, applies the final permissions or security descriptor to that
  open file, syncs it, publishes it, and on Unix syncs the parent directory.
  Symlink destinations are refused by default.
- **Private by construction.** Private files are `0600` and private
  directories `0700` on Unix. Windows creates them with an explicit
  owner-and-DACL descriptor granting only the effective user, before any
  content is written, and moves the already-secured staged file into place, so
  a permissive old DACL never reaches new private bytes. Only Kettle's own
  namespaces have existing modes repaired.
- **Handles, not paths.** Parent handles and file identities pin each directory
  across an open or publication, and children are derived from the held parent
  rather than resolved again. A failed creation is discarded through its open
  handle, so cleanup cannot delete a path swapped in after the create. Windows
  rejects reparse points, alternate data streams and Win32 alias spellings.
- **Crash remnants.** A process-wide best-effort reaper, not the writer,
  removes stale staged files, and only those whose creator PID is definitely
  dead and whose opened file proves current-user, single-link, regular-file
  identity. Its queue and tracked destinations are bounded.
- **Locks unlock explicitly.** Advisory locks and recordings unlock instead of
  relying on close: a child forked meanwhile, such as a new pane's shell
  between fork and exec, holds a copy of every descriptor, and `flock(2)`
  keeps the lock until one copy unlocks or the last one closes. Configuration
  persistence holds one lock across read, validate, backup and replace.
- **Deletes check identity.** Recording retention keeps a candidate locked
  while `kettle-state` proves the path still names the open file, then deletes
  that kernel object (Windows) or the verified leaf relative to its held
  parent (Unix).

Screenshots have two separate policies. UI and default screenshots are private
state under Kettle-owned, verified directories. An explicit ctl or MCP `path` is
a user-chosen export: its parent must exist but may be an ordinary directory.
Both write into owner-only staging and link the finished file into place
without replacing anything, so the requested name never shows partial content
or an inherited ACL (macOS ACLs can grant read access regardless of mode bits).
Neither overwrites or follows an existing leaf, and Unix cleanup never unlinks
a published export path. The export policy is never used implicitly.

Configuration reads carry provenance across the CLI and UI. Default and
named-profile paths open through `kettle-state`, which rejects writable or
untrusted directories, writable or multiply linked files and symlink
substitution, with macOS ACL and Windows DACL equivalents. Dotfile-manager
links still work: each link is followed only from a trusted parent others
cannot write, within a bounded number of links and path components, and a Unix
private path may also pass through platform root links such as macOS `/tmp`
and one user-owned link such as `~/.config/kettle`. The config watcher uses the
same verifier, so an unsafe directory cannot turn an edit into a `RunCommand`
trigger. An explicit `--config FILE` keeps bounded regular-file loading for
project or shared configs. A failed live read keeps the last good
configuration instead of falling back to defaults.

`kettle-update` composes the `kettle-state` primitives into one
managed-install transaction; [update verification](../UPDATES.md#verification-and-recovery)
covers the signed feed, archive checks and journal. Linux installs also keep
`share/kettle/install-files.json`, which binds the prefix and owner to the
path, mode, size and SHA-256 of every managed file and lists the directories
Kettle created. Install, update and uninstall walk paths without following
links and verify that record before changing anything, so uninstall removes
only recorded files and empty recorded directories, never a shared XDG prefix.
Before writing, the installer publishes `install-pending.json` naming every
file it is about to write; a retry or uninstall adopts a file that differs from
the record only when it matches that receipt, never because its bytes happen
to be equal. Changelog archives install only from manifest-verified files
named exactly `docs/changelog/CHANGELOG-<major>.x.md`. An update publishes the
media worker before the GUI in the same transaction, and a running old GUI
rejects the new worker at the build handshake. An older updater may deliver the
worker as a capsule, which the first new process promotes in a second
transaction under the same lock.

### Where the App's code lives

`kettle-ui`'s `App` (`crates/kettle-ui/src/app.rs`) owns every window and keeps
the process-global state, `UserEvent`, the `ApplicationHandler` dispatch and
small shared helpers. Per-window state lives in `window_state.rs`. Subsystem
methods live in `impl App` blocks under `crates/kettle-ui/src/app/`, each using
`use super::*;` to share the parent scope:

| Module | Holds |
| --- | --- |
| `startup` | event-loop startup, initial window and renderer setup, startup sizing and fonts |
| `windowing` | window lifecycle, native window helpers, tear-off, docking and tab transfer |
| `window_events` | the native window-event match, kept whole to preserve input dispatch order |
| `cpu_window` | windows drawn by the CPU renderer |
| `titlebar`, `linux_titlebar`, `native_menu` | shared titlebar geometry and gestures; Linux client decorations; the focused window's macOS menu facts |
| `quick_terminal` | the dedicated quick terminal |
| `keyboard`, `ime` | key encoding, bindings and program key ownership; composition and IME cursor geometry |
| `pointer`, `selection_hint` | mouse reporting, wheel, selection, pane and divider dragging, cursor icons; selection hints |
| `actions`, `broadcast` | action dispatch, pane and tab operations, zoom; the broadcast scope's single write path and menu rows |
| `layout` | content bands, pane and grid geometry, resize and PTY pixel sizes |
| `focus` | focus transitions, focus reports and completion cleanup |
| `output`, `frame_hold` | PTY output and lifecycle drains, wake gates, output generations; panes held by synchronized output |
| `redraw`, `scheduling`, `cursor` | overlay and frame construction; redraw deadlines and pacing; cursor blink and the native blink layer |
| `surface_motion` | overlay open and close transitions and tab-strip reflow; hit tests and accessibility see the settled surface |
| `gpu_recovery` | GPU loss, renderer recovery and initialization watchdogs |
| `notifications`, `notification_toast`, `notices`, `recording` | bell and input-rejection notices; program and Kettle notifications; persistent notices; recording output and shutdown |
| `clipboard`, `paste` | OSC 52 policy and channels; text, file and screenshot pastes, queue and receipts |
| `title`, `remote`, `links` | title editing and sanitization; remote process context and reconnect; link validation and opening |
| `ctl`, `ctl_snapshot`, `screenshots` | control requests and replies; bounded snapshot helpers; screenshot policy, paths and completion |
| `automation` | Lua hooks, the remote command spool and output triggers |
| `media`, `preview`, `preview_model` | shelf jobs and cards; viewer and lane interaction; preview, playback and lane projections |
| `search`, `completion` | search queries, editor and background scans; completion projection and hit tests |
| `menus`, `menu_pointer`, `chrome` | context-menu state and geometry; pointer and key choice in an open menu; tab and status chrome |
| `modals`, `pickers`, `hints`, `settings_text` | dialog ownership and input; picker projections; hint targets; translated Settings notes |
| `accessibility` | accessibility identifiers, projections, tree and actions |
| `config_reload`, `sessions`, `profiles` | config watchers, reloads and themes; session save and restore; profile discovery and launches |
| `exit` | the once-only exit teardown |
| `system_opener`, `update_toast` | bounded desktop launches; update notifications |

A quit through AppKit's `terminate:` (Cmd+Q, the Dock, logout, shutdown) never
returns from `run_app`: winit calls `ApplicationHandler::exiting`, then AppKit
calls `exit()`, which runs no destructors. So `exiting` runs the exit teardown
itself: it gives a running recording its tail, saves the session once more,
deletes pasted screenshots and viewer copies, and flushes notifications. Each
wait is capped (`app/exit.rs`), so a stalled disk or network home cannot hold a
quit, logout or shutdown for more than about two seconds; an abandoned session
write leaves the previous file whole, because every write is an atomic
replace. The same teardown runs after `run_app` returns, and a flag makes the
first call the only one.

The `*_tests.rs` files sit next to their subsystems, and `tests.rs` holds
shared fixtures. Guards that read the App's source use `app_source()`, which
joins `app.rs` and every production module.
