# Session recording

Kettle can record a session to an [asciicast v2](https://docs.asciinema.org/manual/asciicast/v2/)
trace that replays with `asciinema play`. Recording is a **runtime toggle
present in every build** — off by default, enabled per-launch with a flag or
persistently with a config key. (The same asciicast writer also backs the
headless `kettle exec --record` command.)

> **Recording captures on-screen output verbatim.** A terminal cannot tell a
> secret from normal output, so review a `.cast` before sharing it. See
> [Privacy](#privacy) below.

## Enabling

Per-launch (one-shot, wins over the config keys):

```sh
kettle --record /tmp/session.cast
# or via the environment:
KETTLE_RECORD=/tmp/session.cast kettle
# create the directory if missing and allocate a unique cast per launch:
kettle --record-dir /tmp/kettle-records
KETTLE_RECORD_DIR=/tmp/kettle-records kettle
```

Persistently, in your config file (`<config-dir>/kettle/config`):

```ini
record = on
# where traces are written (default <config-dir>/recordings):
record-dir = ~/.cache/kettle/records

# Optional retention overrides; unset keeps the default. Always write a unit:
# record-max-bytes needs at least 1KiB, and record-max-directory-bytes at least
# 1MiB, so a bare number meant as megabytes is rejected rather than obeyed.
record-max-bytes = 64MiB
record-max-files = 20
record-max-directory-bytes = 1GiB
```

Target precedence is fixed: `--record`, `--record-dir`, `KETTLE_RECORD`,
`KETTLE_RECORD_DIR`, then the `record`/`record-dir` config keys. `--record PATH`
and `KETTLE_RECORD=PATH` treat an existing directory as a managed directory and
any other path as an explicit file.
`--record-dir` / `KETTLE_RECORD_DIR` / `record-dir` always mean a directory,
including when it does not exist yet. Empty environment variables are ignored.
`record = on` with no explicit path records into `<config-dir>/recordings`.

The `record-max-*` keys bound the app's recorder. `kettle exec --record` does
not read the config file, so it always uses the defaults.

On Linux, a **source install** can wire a recording directory into the Super-key
launcher so desktop launches record automatically:

```sh
just install-recording                 # ~/.cache/kettle/records
just install-recording /path/to/records
# equivalently: ./scripts/install.sh --record-dir=/path/to/records
```

This sets `KETTLE_RECORD_DIR` in the generated `.desktop` entry. It is refused on
a self-updating **release** install because the `.desktop` `Exec=` line is
regenerated from the template on every update, which would silently drop the
wiring — use the config key `record = on` there instead (it lives in the config
file and survives updates, the same effect).

## Storage bounds and ownership

Managed recording directories are created with mode `0700` on Unix. Each cast
uses a collision-safe `kettle-session-<time>-<pid>-<counter>.cast` name,
`create_new`, an exclusive active-file lock, and owner-only permissions:
`0600` on Unix or a protected current-user DACL on Windows. Two launches in the
same second therefore cannot truncate or interleave one another. Kettle
overwrites an explicit file, but secures and locks it before truncating it; a
second active writer is refused. Unix symbolic links and Windows reparse-point
files or parent directories are refused before an explicit or managed
recording file is opened.

Each session stops at a complete NDJSON event boundary before
`record-max-bytes` (512 MiB by default). When space permits, its last event is
a `kettle:record_limit` marker. The native
title changes from `[REC]` to `[REC LIMIT]`. Recording events cross a bounded
128-message / 4 MiB persistence queue; if that queue fills, capture stops,
already-admitted events drain, the title changes to `[REC INCOMPLETE]`, and a
desktop notification says that the trace is incomplete. A startup, write,
flush, or bounded-finalization failure uses `[REC ERROR]` and emits one desktop
notification. None of these conditions terminates the terminal session.

Kettle stops capture instead of adding an in-band overload marker. A full
queue cannot guarantee room for that marker, and a dropped marker would leave
the loss silent. The persistent title and desktop notification (or the
explicit `kettle exec` stderr diagnostic) signal the stop out of band instead,
and the cast holds every complete event accepted before capture stopped.

The GUI starts recording asynchronously: a worker owns secure target
initialization, writes, timed flushes and final close, keeping filesystem I/O
off the GUI event loop and PTY parser. `kettle exec --record` instead initializes
its target synchronously, including opening, securing, locking, truncating and
flushing the header, before creating the PTY. It fails closed if initialization
fails, so the child never runs without its requested trace. These startup
filesystem operations can block and are outside the execution timeout and
lifecycle cancellation polling. After initialization, a worker owns exec's
recording writes, flushes and final close too. It buffers complete NDJSON
records and rolls a failed batch back to the preceding committed boundary,
so an early stop retains a replayable valid-JSON prefix rather than a partial
event.

Starting a managed recording prunes the managed namespace toward
`record-max-files` and `record-max-directory-bytes` (50 files and 5 GiB by
default). Kettle removes the oldest unlocked files first and never removes an
active file. Pre-existing `session-*.cast` files, unrelated files,
symlinks, and unrecognized names are not managed or deleted. If
active/unreadable files keep the managed namespace above its budget, recording
continues and the condition is logged rather than deleting uncertain data.
Kettle refuses a symbolic-link recording file or directory, and the Linux
installer refuses a symbolic-link `--record-dir`.

A file is managed only when its name matches what Kettle generates *exactly*:
`kettle-session-<seconds>-<pid>-<counter>.cast`, where all three middle fields
are non-empty decimal digits. Sharing the prefix and the extension is not
enough — a file you name `kettle-session-notes.cast` and leave in the recording
directory is never a deletion candidate. Note what this does and does not
promise: it narrows the set to names Kettle could have produced, but a file
that matches the generated shape exactly is still eligible regardless of who
wrote it. Keep files you care about out of the recording directory, or give
them a name outside that shape.

Retention examines the directory in bounded batches — it holds only the oldest
candidates in memory at a time and walks forward until the budgets are met or
every managed file has been considered. A directory with a very large number of
recordings therefore costs bounded memory at startup, not memory proportional
to the directory.

Bare Super-key/desktop launches join the existing primary Kettle process and
open another window in its shared recording. The activation handshake compares
a bounded fingerprint of the file/directory target plus the raw-input policy;
it never transmits the recording path. A mismatch opens a separate process
instead of silently recording to the wrong destination or changing redaction.
Use `kettle --new-process` when an intentionally isolated default session is
needed.

> **Shared recorder.** The trace writer lives in `kettle-core` (the
> `asciicast` feature, compiled into every build), so it backs two front-ends:
> the GUI's `--record` / `record = on` (full trace — output, input tokens, and
> `m` markers) and the headless `kettle exec --record run.cast` (output-only —
> no window, no keystroke or marker channel). Both use the same no-link
> checks, private-file writer, and 512 MiB default event boundary, but only
> the GUI reads `record-max-bytes` — `kettle exec` loads no config file.
> `kettle exec` fails closed with status 125 if the requested file cannot be
> secured before the child is started; a later disk/write failure stops
> capture without killing an already running child. Completion, timeout and
> cancellation give the recording worker up to two seconds to flush and close.
> A healthy worker is joined and releases the cast's lock before exec returns;
> a worker that fails or exceeds this grace reports an incomplete trace and is
> detached. This can add up to two seconds to stop teardown. See [AGENT.md](AGENT.md) for
> `kettle exec`.

## What it captures

| asciicast code | kettle records |
|---|---|
| `o` | terminal output (verbatim) |
| `r` | grid resize (`COLSxROWS`) |
| `i` | keystroke **tokens** — named keys / chords (`Enter`, `Ctrl+c`), printables redacted |
| `m` | kettle UI/UX markers (`kettle:tab_add`, `kettle:focus_out`, `kettle:paste len=N`, …) |

The `m` markers capture state the PTY output stream can't — kettle's own tab
bar, overlays, and focus — across both **interactive** (tab add/close) and
**non-interactive** (window focus) transitions. Agent control actions are
annotated here too: while recording, each method an agent runs over the control
server lands as a `kettle:agent <method> conn=N` marker (see
[AGENT.md](AGENT.md)).

## Privacy

A terminal cannot reliably identify passwords, so recording is conservative
by default:

- **Output is captured verbatim and cannot be redacted.** The `o` channel
  records everything the terminal displays — a terminal can't tell a secret from
  normal output — so anything printed or echoed on screen during recording
  (`cat ~/.ssh/id_rsa`, `env` showing `AWS_SECRET_ACCESS_KEY`, a token echoed by
  a CLI, or a password at a prompt that left echo on) lands in the trace in
  cleartext. This is the largest exposure surface — **review/scrub a `.cast`
  before sharing it.**
- **Keystrokes are redacted to tokens.** A typed password is recorded as its
  length + timing (`······`), never the characters. `--record-raw-input`
  or `KETTLE_RECORD_RAW_INPUT=1` opts into literal capture of printable key
  text while recording is enabled. These overrides also apply when
  `record = on` selects the recording target from the config; no CLI or
  environment target is required. Use `record-raw-input = on` for a persistent
  opt-in with a config-selected target. ⚠ The trace can then contain typed
  secrets.
  Named keys and modifier chords remain tokens (for example `Enter` and
  `Ctrl+c`), so this is not a byte-exact PTY input stream. Leave it off unless
  you need unredacted printable key text. The window title shows **`[REC RAW]`**
  while raw capture is active so it is never silent.
- **Paste events record only length**, in a `kettle:paste len=N` marker.
  Pasted text echoed by the shell or application still appears in the output.
- The native window title carries **`[REC]`** while capture is active and
  retains the limit/overload/I/O stop states described above. Borderless and
  fullscreen modes can hide OS title decorations, so overload and recording
  errors also emit a desktop notification when the platform notification
  service is available.
- The trace file is local-only (`0600` on Unix; protected current-user DACL on
  Windows); kettle never uploads it. Writes are best-effort — a full disk
  disables the recorder, it never crashes kettle.

## Data flow

```mermaid
flowchart LR
  accTitle: Recording data flow
  accDescr: PTY output, redacted keystroke tokens, and UI markers enter a bounded recorder whose worker writes an asciicast file.
  PTY[PTY output] --> FAN["Shared output fan-out<br/>redraw + close drains"]
  KBD[Keystrokes] --> TOK["redacted token"]
  UI["Tabs / focus / paste"] --> MRK["UI marker"]
  FAN --> REC["Bounded recorder admission"]
  FAN --> LUA["Lua output hooks"]
  TOK --> REC
  MRK --> REC
  REC --> WORKER["Persistence worker<br/>timed flush + close"]
  WORKER -->|"asciicast v2 NDJSON"| FILE[("session.cast")]
  FILE --> PLAY["asciinema play"]
```
