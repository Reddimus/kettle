# UI states

Part of the [Testing overview](../TESTING.md). Golden-image captures of Kettle's own UI, the committed Linux baselines, and macOS geometry checks.

`just ui-states` captures Kettle's own UI states as PNGs: the default window,
the command palette (empty, with a query, with no match), Settings, Search
(matches and no match), three tabs, splits and the theme picker. Each state
starts a fresh Kettle with a private HOME and XDG directories and
`record = false`, reaches the state through `kettle ctl` (actions and UI
keys), and captures it with `kettle ctl screenshot`, which renders the
window's own frame without the desktop or other windows. Add
`--languages en,es`, `--themes dark,light` and `--sizes default,narrow` for
the full matrix; files are named `state.language.theme.size.png` under
`target/ui-states`. Capture-only runs validate each Kettle RGBA PNG and its
requested physical dimensions without Pillow.

`--compare DIR` checks each capture against the PNG of the same name in
`DIR`: a pixel differs when a channel moves by more than
`--channel-tolerance` (24), and a state fails when more than `--max-changed`
percent (0.5) of its pixels differ or its size changed. A missing baseline is
reported, never created. A change to a baseline belongs in the pull request
that changes the UI, with the before and after images in its description.
The committed Linux baselines in `tests/ui-states/linux` cover the full
80-state matrix. Their source, rendering environment, and expected visible
states are recorded in `tests/ui-states/README.md`. Linux CI compares fresh
private-Wayland captures against them; macOS retains its separate 80-state
geometry assertions without PNG comparison. A new baseline does not prove the
comparison ran: retain the actual capture-and-compare CI result for that tree.

The resolved `--out` and `--compare` directories must be disjoint. Equality,
ancestor/descendant paths, and symlink aliases are rejected before deleting
output or loading the live helper. Use a separate capture directory when
comparing; `--compare target/ui-states` overlaps the default output and fails.
The final component of `--out` must not be a symlink, even without `--compare`
or with a disjoint baseline directory. Rejection preserves the symlink and its
target before any output deletion or live-helper loading.

`just ui-states-self-test` runs stdlib-only headless regression tests, including
baseline preservation and injected geometry fixtures at 1x/2x backing scales
and default/narrow widths. It also tests the private Linux environment with
injected process/system boundaries: inherited desktop/config removal, socket
survival across fixture runtime overrides, font/GPU/compositor rejection,
startup/run failures, retained diagnostics, and identity-checked cleanup.
The real runner lifecycle also handles 240 synthetic adopted PTY exits across
80 cases, bursts above 32, failure cleanup, and nested subreaper scopes.
It runs in `gauntlet` and the CI matrix without starting Kettle or Weston.

On macOS CI, `--geometry-only --geometry-height 640` runs all ten states in
English/Spanish and dark/light at 1280x640 and 640x640, saving `*.geometry.json` and
`ui-states.json` under `target/ui-state-geometry`. It asserts positive in-bounds
content and terminal rectangles on a surface of exactly the requested physical
size at any backing scale, pane count/focus and split separation, tab
count/active state and titlebar clearance, the expected modal, picker rows and
no-match state, visible Appearance group headings, paired choice-chip end zones,
Settings rows/search bounds and a Reset chip inside its row
(the fixture's theme line changes the focused Appearance row), and Search
controls, match state and reserved space. Geometry failures return nonzero
and retain the offending JSON. This mode needs a native graphical session and
the built Kettle, but does not capture PNGs or require Pillow. It cannot use
`--compare`. The existing native caption/fullscreen and other UI smoke
assertions remain separate gates.

Linux CI calls `scripts/run-ui-states-wayland.py` for the same 80-state matrix.
The hosted Linux dependency step installs Weston, Fontconfig and Mesa through
the existing dependency installer. Other Xvfb smoke checks keep their existing
environment. To run the private matrix on a prepared Linux host with an already
built Kettle:

```sh
python3 scripts/run-ui-states-wayland.py --kettle ./target/release/kettle \
  --out target/ui-states --diagnostics target/ui-wayland-environment
```

The runner rejects other platforms before creating directories or processes.
It starts a private headless Weston with the GL renderer and a 1600x1000,
scale-1 output, plus a private D-Bus daemon without service activation paths.
Both session and system bus addresses point into this private session; extra
XDG config/data search directories are private and empty.
It removes inherited desktop, shell, agent and Kettle config overrides, uses
private HOME/XDG directories, removes `DISPLAY` and `WAYLAND_SOCKET`, and gives
clients an absolute private `WAYLAND_DISPLAY`. That socket remains reachable
when each fixture supplies its own 0700 `XDG_RUNTIME_DIR`. The existing helper
still owns Kettle, its explicit control-server launch and PTY cleanup; fixture
configs retain `record = false`. No global desktop input or socket is used.
Each fixture pins the accent color used by its Linux CI baseline, so the
launch directory does not change the captured accent.

Private Fontconfig configuration includes only `assets/fonts`, with no system
config includes. The runner verifies `fc-list` against the repository TTF set
and records every hash, including all four JetBrains Mono faces and the four
bundled Fira Sans faces. Software-rendering environment settings are requests:
the runner restricts GLVND to Mesa and checks Weston's actual headless
GL/llvmpipe log and version. Each fixture uses `renderer = auto` and the runner separately verifies
Kettle's CPU and `wl_shm` selection in its log before and after screenshots.
A different renderer, a different presenter, or Fontdb's system-directory
fallback fails the run. Diagnostic parsers accept LF and CRLF line endings
and preserve the original raw logs.

Startup defaults to 20 seconds (`--startup-timeout`, maximum 60); the matrix
defaults to 900 seconds (`--run-timeout`, maximum 900). Native queries have
20-second limits, `ps` has a 2-second limit, and process termination uses
3-second TERM/KILL waits. A run timeout unwinds the live helper so it can clean
up its PTYs. Weston and D-Bus use recorded direct PIDs and stable pidfd handles;
Weston's own desktop-shell child is recorded by direct parent and executable,
and a child-subreaper scope permits waiting if it outlives Weston. Signals
require an identity check. Failure to verify identity or finish cleanup fails
the run and preserves diagnostics. Child logs have a 16 MiB file limit.
The helper freezes Kettle before killing PTYs, so their unreaped exits can pass
to the outer subreaper when Kettle exits. After every fixture teardown, including
failed startup, the runner drains these newly adopted direct children while
excluding baseline children, recorded services and Weston's recorded clients
by stable identity. It tries `waitpid` before signaling and retains each PID,
identity, wait PID/status and post-wait diagnostic. Final cleanup uses the same
drain after stopping the services and cleaning Weston's clients. Each drain
retains at most 32 adopted handles per batch, processes at most 32 batches, and
shares a 30-second wait/inventory budget; inventory reads are capped at 64 KiB.
Each post-wait `ps` probe retains its separate 2-second limit. Exhaustion or
cleanup errors fail the run and retain receipts; they do not waive ownership
checks or accept surviving children. Nested scopes keep subreaping enabled
until the final owner closes.

The `ui-states-*` CI artifact includes captures and separate
`ui-wayland-environment/run-*` diagnostics even on failure: a native manifest
with source HEAD/diff digest, untracked-source and binary hashes, OS/Python and
package versions, private environment, font inventory/hashes, GPU diagnostics,
Weston backend/renderer/version, fixture logs and PID/wait/ps receipts. Private
scratch directories are removed after success and retained on failure; their
paths are in the manifest. Output, baseline and diagnostics directories must
be disjoint. Linux CI always compares with `tests/ui-states/linux` at
1280x820 and 640x820. An absent directory or missing baseline fails the gate.
Omit `--compare` for a local capture-only run. Keep baselines from different
compositor and font environments separate.

The initial 80 Linux baselines are checked in under `tests/ui-states/linux`.
[Their provenance](../../tests/ui-states/README.md) records hosted CI run
42383598778, its exact source and binary, bundled fonts, headless Weston GL and
llvmpipe environment, and completed owned-process cleanup. That run's Linux
capture passed; its unrelated Windows failures remain documented. CI now
compares captures with these baselines. Review any baseline update in an
explained PR with before/after artifacts, and re-run the comparison gate.
Portable fixture tests do not establish pixel equality. This headless Linux
gate also does not establish native GNOME/KDE behavior, macOS pixel parity,
IME or accessibility acceptance. Native geometry and pixel evidence must
identify the exact capture script, build and environment used.
