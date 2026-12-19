# Agent control plane

Part of the [Architecture overview](../ARCHITECTURE.md). How `kettle ctl`,
`kettle mcp` and agents reach a running Kettle: ownership, policy, the
protocol and transport, discovery, `show` requests and agent integrations.
[AGENT.md](../AGENT.md) is the user reference for every method, flag and
integration.

## Ownership and policy

`kettle-ctl` is a UI-free crate that owns the control-plane protocol (NDJSON
requests, responses and events), the local-IPC transport (a Unix domain
socket or Windows named pipe), the discovery registry and a blocking client.
The control server is **off by default**: nothing binds a socket or writes a
registry entry until the operator opts in with `agent-server = read-only|full`,
`agent-display = true` or the matching launch flags.

`kettle-ctl` also owns who may do what: `AgentServer` (re-exported by
`kettle-config`), the `CtlPolicy` built from it and `agent-display`, and the
three method capabilities (Read, Mutate, Display). `CtlPolicy::check` is the
one authorization rule. Each connection thread in `kettle-ui` admits a request
with it before any other work, so only an `AdmittedRequest` (private
constructors, read-only accessors) can reach the App or `wait_for`. The server
and every connection share one `SharedCtlPolicy`: the server mode is fixed for
the process, and display is one atomic bit that can only turn on, so enabling
it reaches open connections without rereading config.

It also answers who is calling. `process` reads a process's pid, parent,
start instant and exit state from the OS, and `identity` captures a
connection's peer from the kernel at accept, checks the client's
first-request claim against it, and walks a bounded number of parent links on
the connection thread. Each pane records its child's identity right after
spawning it, before the UI thread could reap it, and the App matches a checked
chain against those identities across all windows. Only the connection thread
builds the evidence an `AdmittedRequest` carries.

## Entry points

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

- The **GUI (`kettle-ui`)** hosts the control server. Requests are dispatched
  on the App's main thread as `UserEvent::Ctl`, so they see and change the same
  per-window `Mux` trees the renderer reads, with no separate lock.
- The **`kettle` binary** hosts the three entry points: `kettle exec` (a
  headless one-shot under a real PTY, no window), `kettle ctl` (the client)
  and `kettle mcp` (the Model Context Protocol bridge that exposes both as
  agent tools).

The surface is multi-window aware: pane ids are process-global, `list_tabs`
and `list_panes` tag every entry with its `window`, and a tab tear-off emits a
`tab_moved` event.

## Protocol and transport

Protocol v1's typed method table is the authorization source of truth: each
method declares its capability and whether it runs on the UI or the
connection. The wire is additive JSON with an exact `v: 1`, bounded request,
response and event sizes, and snapshot paging for large live reads.

- **Same-user boundary.** Both sides authenticate before protocol bytes flow.
  Unix compares peer credentials with the effective uid. Windows servers check
  the client's token-user SID, clients check the pipe's exact owner, and pipes
  get a protected owner, SYSTEM and Administrators DACL, so another
  administrator still fails the SID check. This is not per-client consent:
  every same-user process gets the selected authority once the operator
  enables the server.
- **Bounds.** The server admits a few peers at once, with an inactivity
  timeout, an absolute deadline per request frame that slow-drip bytes cannot
  reset, a deadline per write, a longer deadline for UI-dispatched replies
  that covers `run_command`'s maximum, and a keepalive for subscribers.
  Registry walks, JSON and UI collections are bounded before allocation.
- **Client retirement.** The blocking client reads frames under method-aware
  deadlines and keeps events that arrive before a response. A request that
  ends before its response is read (a deadline, cancellation, malformed data,
  a partly written request) retires the connection, because the late response
  would otherwise answer the next call; a request that never reached the wire
  leaves it usable. A cancelled mutation may still have run.
- **Unix I/O.** A connection enters nonblocking mode once, before cloning;
  the transport restores blocking semantics with `poll(2)` and serializes
  writes through one gate, so nothing toggles `O_NONBLOCK` on a shared
  open-file description.
- **Windows I/O.** Both ends use overlapped I/O, and a deadline or
  cancellation issues `CancelIoEx` for the exact operation and drains its
  completion before releasing the `OVERLAPPED`. Named-pipe `flush` is a no-op
  on purpose: `FlushFileBuffers` on the server end waits for the client to
  drain and would bypass the write deadline.

**Discovery.** Registry and presence records are private, atomically replaced
and name their owner by pid *and* OS-reported start time, so a recycled pid
cannot keep a dead server advertised. Pruning rereads a record before deleting
it, because files are named by pid and the recycled pid's new owner may
already have registered there; a server registers once and never heartbeats. A
record without a start time keeps the bare-pid answer rather than being pruned
on suspicion. The registry's `kind` field (`"gui"` today) is the seam for the
optional session daemon in [MUX-SERVER-DESIGN.md](../MUX-SERVER-DESIGN.md).

**Command correlation.** Bundled shell integrations announce version 1 with
`OSC 133;A;kettle=1;shell=NAME` (`A;kettle=0` withdraws it). After a
supported command starts, admission returns `busy` until the next prompt, so
an automatic call cannot mistake a missing prompt for permission to use legacy
matching. Private editor bindings carry a bounded token, and matching
`C;kettle=TOKEN` and `D;STATUS;kettle=TOKEN` markers drive a separate tracker
that records the matching start's clock and document row. Controller admission
arms the tracker before queueing input and cancels it if input is refused; a
timeout cancels the token without interrupting the command. Only a matching
completion wakes the owner, even for a hidden window.
`get_state.features.command_correlation` advertises the version, and strict
clients check it before `require_correlation`. Correlation assumes the shell is
reading ordinary command input; a foreground program can still consume later
submissions.

**Modal input.** `send_keys` encodes keys through the pane's terminal modes and
writes them to the PTY. `dispatch_ui_key` accepts a bounded batch only while a
supported Kettle modal is open and never reaches the PTY. A control client's
pointer moves never set `native_pointer`, and its input never stands for a
user gesture (`App::ctl_driving`), so it cannot trigger file reads that need
one. `ui_geometry` reports rectangles and state but never search queries,
matched text, clipboard or paste contents.

## `kettle mcp`

`kettle mcp` reads capped input lines on a dedicated thread and dispatches
tool calls through a small bounded worker pool with JSON-RPC cancellation
tracking. The dispatcher watches stdout progress while waiting for input, so a
stalled consumer ends the connection even with stdin open. The writer uses a
private stdout descriptor and consumes SIGPIPE (with `F_SETNOSIGPIPE` on
macOS, where pipe signals are process-wide), so a closed pipe becomes a
reported write failure and tool cancellation. Unix pipe writes are nonblocking
and shutdown restores the inherited descriptor's flags.

On Linux each `kettle_run` command starts its own `kettle exec` child through
`/proc/self/exe`, which keeps the running image after an update replaced the
file. The server is not a subreaper: each child adopts only its own command's
orphans, so concurrent commands cannot kill each other's descendants. The
parent drains stdout and stderr with bounded nonblocking reads into
independent tail buffers, so neither pipe can block the other or cancellation.

- The child enforces the command timeout; the parent allows extra time for
  startup, teardown and tail delivery, then kills a wedged supervisor and
  reports an unverified teardown (125).
- An inherited ignored `SIGCHLD` or `SA_NOCLDWAIT` is refused before spawning,
  because autoreaping would allow PID reuse before cancellation.
- SIGTERM and SIGINT stay blocked across fork and exec until the child has
  installed its handlers and enabled adoption, and Linux parent-death SIGTERM
  is armed in the same handoff, so an early cancellation cannot kill the child
  before setup.
- Children still unreaped after a short bound move to one shared background
  reaper, so no tool worker waits forever on a process stuck in the kernel.

macOS, which has no subreaper, and Windows keep the in-process path.

## Show requests

`show` (`kettle-ctl`'s `show` module) is parsed on the connection thread after
admission into an owned `ShowRequest`, which carries its admission time and
the sender the kernel names, with the executable it runs
(`process::executable`, rechecked against the pid's start). On macOS the
program that asked is checked with `kettle_ctl::signing`, and every step is
bound to the process's audit token, read again at the end:

- the kernel's status for the running code (`CS_VALID`) and its code
  directory hash, from `csops_audittoken`;
- the file's signature and certificate chain against a requirement, without
  rehashing the file or any network lookup;
- the file's code directory hash equal to the kernel's.

Requirements are Kettle's own constants, because one that fails to parse makes
the Security framework throw past its C interface.

In `kettle-ui` the `media` module routes the request (`route`: the nearest
live pane whose child is an ancestor of the sender, else full control's pane
or an unverified hint), queues it (`queue`: one render, a few waiting, one per
sender, a deadline from admission, and a separate slot for the user's own
request, which goes first) and renders it on one lane thread. Completions
return as `UserEvent::MediaRendered`; the item's pixels are charged to the
preview account (evicting the least recently viewed off-screen pixels) before
the push is answered. `finish_show` makes the item and `publish_show` puts it
on its pane's `Shelf`, registers its card and answers, one door for every
item. [Shelf and preview lanes](media.md#shelf-and-preview-lanes) covers what
happens next.

A file shown by path that the worker refuses to draw (`media::FileWhy::of_job`:
unsupported media, password-protected PDF (`PdfPasswordRequired`), no decoder
here, too large; never `SandboxUnavailable`)
becomes an item for the file itself rather than a failure. A job that asked
for a specific kind (a PDF page, Mermaid) keeps its failure, since the file is
not that kind. Kettle publishes a placeholder and asks the worker for the
file's metadata (`WorkerClient::file_facts`); the worker opens it as a source
and, for an attested request, requires the attested device and inode. The
resulting `ItemKind::File` has no pixels to charge, and its `↗` reveals the
file through `media::external::reveal`, which reopens the path and requires
the same device and inode before running Finder (`/usr/bin/open -R`) or, on
Linux, asking a verified file manager over D-Bus (`file_manager::permitted`).

## Inline cards and agent integrations

A push that asks for an inline card (`ShowRequest::inline`) needs a verified
pane route:

- **Harness cards** from `kettle mcp --display` with `--claude-card-hook` or
  `--codex-card-hook` are admitted on macOS by checking the harness's
  signature on the connection thread (`card_harness`), and on Linux by a live
  launch grant from `agent_launches`
  ([Linux agent card scopes](media.md#linux-agent-card-scopes)).
- **CLI cards** from `kettle show --inline` need stdout on the pane's terminal,
  the foreground process group and no alternate screen, checked again when
  rendering completes.

`register_card` then admits the owner against the `media::CardLedger` (a cap
and a rate per owner), mints a nonce from the OS random source, builds the
card's rows and caption (stripping control, format, private-use and
zero-width characters from the file name) and registers it in the pane's
`kettle_render::InlineCards` with a `CardPoster`: a weak reference to the
shelf item's pixels, so a card never holds the preview account. The MCP server
keeps the message in its `DisplaySession` for the hook's one-time
`kettle_card`, answered outside the tool queue. A card retires when its
harness exits, its pane closes or its item leaves the shelf.

Each integration is staged by Kettle and never edits the user's startup files
or agent configuration ([AGENT.md](../AGENT.md#display-only-kettle-mcp---display)
describes them for users):

- **`owned_dir`** keeps every generated plugin and startup file: written once,
  under a lock shared by every Kettle using the root, into a directory named by
  a hash of its contents, read-only at every level, and verified before each
  use (no links, read-only modes, trusted owner, nothing it did not write).
  Installation tries the lock without waiting and retries on a timer, so a
  suspended installer cannot hold the UI thread.
- **Claude Code** gets a plugin from `agent_plugin`. `reconcile_claude_plugin`
  builds it before the first pane and after each reload, and
  `for_new_pane` checks Claude Code's managed policy (`PolicySources`) and the
  directory before each spawn, so a pane gets the plugin through
  `CLAUDE_CODE_PLUGIN_DIRS` only after both pass.
- **Codex** has no plugin route. `agent_setup` prints a shell function that
  hands each launch to `agent-setup --launch-codex`, which classifies the
  arguments without a shell and execs `codex` with per-launch server options
  for interactive sessions. `codex_shell` stages the zsh and fish startup that
  defines it, and `kettle-core::shell_startup` adds it only for a plain zsh or
  fish, restoring the user's `ZDOTDIR` before anything else. Codex also
  receives hidden `kettle_agent_hook` calls at `UserPromptSubmit` and `Stop`;
  the tool rejects model-originated calls and is absent from discovery. Its
  session inbox (`agent_artifacts::Inbox`) is bounded and tracks metadata only,
  never reading media to detect changes. On Unix, the Codex card server's
  signal handler only wakes a thread that releases the inbox, so no
  filesystem work or locking runs in the handler.
- **agy** gets a native plugin from `agy_plugin`. Its `PostToolUse` adapter
  accepts only successful user-facing artifact writes inside the reported
  artifact directory, reading the native sidecar without following links. It
  checks the active Kettle's internal `agent_display_status` before delivery,
  so it follows the live profile and settings.
- **Version floors** for Linux launch scopes and the Codex launcher live in
  `kettle-ctl`. A new major version needs compatibility review, and passing
  the floor does not prove the client still prints the expected hook output.

The startup hooks export `KETTLE_OWN_CODEX` (and on Linux `KETTLE_OWN_CLAUDE`)
to say whether Kettle's function or the user's own won.
`codex_shell::agent_function_marker` accepts only an exact `0:<pid>` or
`1:<pid>` for the asking shell's parent. The marker is forgeable, so it is
diagnostic only and never used for admission.
