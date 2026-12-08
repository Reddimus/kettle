# Archived Windows measurements

Part of the [Performance overview](../PERFORMANCE.md). The Windows comparator runs from before Kettle 4.0 removed the Windows suite.

## Archived Windows comparator smoke, four terminals

Not release evidence, and the reasons are recorded rather than implied: a
position-only rotation instead of a Williams square (`-AllowUnbalanced`), four
terminals instead of six, and another session's Kettle running throughout
(`-AllowForeignTerminalInstances`, PIDs in the manifest). Windows Terminal was
excluded because it is single-instance and a session was open; Rio was excluded
because it fails startup readiness on its SECOND launch of a run, reproducibly,
for reasons not yet understood. Read these as a smoke reading on a busy machine,
not as quiet-machine numbers.

Medians, eight samples per terminal, zero misses. Startup is end-to-end: launch
until a child shell has run inside the terminal and its painted marker is on
screen, so it includes a constant child-startup cost common to all four.

| metric | kettle | alacritty | wezterm | tabby | kettle's rank |
|---|---|---|---|---|---|
| input latency, median | **68.59 ms** | 94.23 | 135.01 | 76.88 | **1 of 4** |
| input latency, p95 | **124.06 ms** | 175.16 | 204.17 | 200.47 | **1 of 4** |
| input latency, p99 | **139.09 ms** | 197.52 | 244.72 | 225.52 | **1 of 4** |
| idle CPU | **0.0000%** | 0.00 / 0.26 | 0.51 / 0.00 | 0.25 / 0.51 | **1 of 4** |
| startup (see below) | 6883 / 5652 ms | 4995 / 3463 | 4637 / 3408 | 15737 / 11827 | 3 of 4 |
| fresh working set | 335.8 / 335.9 MB | 147.7 / 147.5 | 203.3 / 203.4 | 741.2 / 745.0 | 3 of 4 |

Two values mean two independent runs (`20260805-134952`, `20260805-142330`);
latency was measured once, over 40 samples per terminal with nothing censored.

What this says plainly:

- **Input latency is Kettle's win, and it is not marginal.** It leads at every
  percentile, and its p99 (139 ms) is better than every peer's p95. That is the
  number a user meets on each keystroke.
- **Idle CPU: Kettle measured exactly 0.0000% in both runs**, while Alacritty and
  WezTerm each drifted above zero in one of the two.
- **Memory is where Kettle is still behind.** Measured directly, root process
  only, same workload: **Kettle 321.5 MB, Alacritty 121.1 MB, WezTerm 152.8 MB.**

  Sampling the working set every 25 ms and aligning it against the phase log
  attributes it, and the answer is not what a terminal's memory usually implies:

  | phase | delta |
  |---|---|
  | process/runtime init | +21 MB |
  | | +17 MB |
  | adapter selection (DX12) | +21 MB |
  | glyphon `Cache::new` — the FIRST pipeline creation | **+182 MB** |
  | starfield pipeline | +46 MB |
  | glyph pipeline | +21 MB |

  The steps come from one run and the 321.5 MB from another, so they total to
  that run's own final figure (~318 MB) rather than to 321.5 exactly; the spread
  between runs is a few MB. What matters is the SHAPE, and it is stable: about
  312 of those ~318 MB arrive during GPU initialisation, and the terminal itself
  adds only ~7 MB after it. The 182 MB step is the DX12 shader compiler being
  loaded and run for the first time — not an allocation Kettle makes.

  Four plausible causes are ruled out, so nobody re-suspects them: scrollback
  (10000 -> 100 moved the total by ~0; history grows lazily, as in Alacritty),
  config and features (a minimal profile measured within 1 MB of the full one),
  the font system (~25-30 ms and small), and the glyph atlas (glyphon starts at
  256x256 and grows on demand).

  What IS closable: the starfield pipeline costs a measured 46 MB and is built
  unconditionally, though every use of it is already gated on
  `background-type = starfield`. Not compiling shaders a session will never use
  is right on principle; it is tracked, and it does not change the ranking.

  Startup needs care, because the suite's number is an end-to-end readiness
  figure and a reader will mistake it for "time until a window appears". A direct
  window-appearance probe on a quiet machine, three runs each with these same
  configs, gives the narrower truth:

  | | Alacritty | WezTerm | Kettle |
  |---|---|---|---|
  | window visible, median, BEFORE | 502 ms | 696 ms | 1068 ms |
  | window visible, median, AFTER | 407 ms | 524 ms | **215 ms** |

  Kettle was last by ~370-570 ms. It is now first, and the fix was not to make
  renderer init faster -- it was to stop hiding the window through it. Its own phase
  timings (`RUST_LOG=info`, added for exactly this question) account for it:
  pre-main ~40-106 ms, window create + post-create setup ~17 ms, accessibility
  ~5 ms, **GPU init ~700 ms** (adapter ~390, device ~85, and ~172 ms for
  everything after the device -- surface, fonts and pipelines together), first
  paint and reveal ~100 ms. `FontSystem::new()` was the obvious suspect and is
  not the problem at ~46 ms, including with this profile's `font-family =
  Cascadia Mono`, which forces a system-font lookup the bundled default never
  exercises; loading the bundled font on top of it is unmeasurable.

  Those phase boundaries are worth stating precisely, because a review caught
  all three being sloppy: the window figure stopped before post-create setup
  while the GPU figure was derived by subtraction (so that setup was charged to
  the GPU), the post-device figure silently contained the separately-logged font
  time (inviting a double-count), and the "font system" figure covered the
  bundled-font load as well as the constructor the analysis singled out.

  Roughly two thirds of that was GPU initialisation with the window hidden for
  all of it. Kettle hid for a good reason: a window shown before its first
  painted frame shows the class's stock WHITE brush, and most of a second of
  white is a worse greeting than a late window.

  The window is now revealed immediately -- but only when the configured
  background is within 24 levels of black on every channel, because an unpainted
  window is BLACK and that is the only case where the pre-paint frame cannot be
  told from what follows. `#101010` against black is four levels on one channel.
  Anything with visible colour, light or dark, keeps the old hide-until-painted
  path unchanged, and light-theme startup is accordingly still ~839-920 ms.

  Setting the window class background brush to the terminal's own colour was
  tried first and is kept as a best effort, but the reveal deliberately does NOT
  depend on it: with `#f0e8d8` configured the pre-paint window still sampled
  `0,0,0`, because winit owns `WM_ERASEBKGND`. Trusting the brush would have
  handed light-theme users a black flash instead of a white one.

  One caveat for anyone re-measuring: the FIRST launch after a driver shader-cache
  reset measured pipelines+atlas at 4218 ms against 165 ms warm. Discard it.
- **Throughput produced no data.** The channel between the probe and its workload
  child timed out on connection. It is the one comparative metric missing here,
  and it is not being claimed either way.

So on the metrics that were measured, Kettle beats every peer on latency, ties
best on idle CPU, now leads time-to-window (see the startup section below --
these suite figures predate that change and are an end-to-end readiness number,
not time-to-window), and trails on memory.

## Archived Windows six-terminal and physical-display gate

This campaign was designed before Windows support ended. It remains a precise
record of the intended evidence standard, but it is not a Kettle 4.0 release
gate and no completed release claim came from it. The contract below retains
its original present tense so the archived procedure stays exact.

The Windows harness measures Kettle, Windows Terminal, Alacritty, WezTerm, Rio,
and Tabby in one interleaved session. `-Mode release` is the publication gate;
`-Mode smoke` is explicitly non-release evidence and allows shortened/skipped
probes or manifest-only discovery. Release mode pins PowerShell 7, the
release-candidate binary and source identity, every executable, exact raw sample
counts, all workload hashes, and the complete display topology. Schema 4 also
binds both candidates to one reviewed comparator campaign: official release
assets, expanded tree identities, executable bytes/hashes/signatures, versions,
and roles must match the tracked release contract. Confirmed staged trees stay
read-leased for the full run. The installed Windows Terminal package is
revalidated separately, then its exact `WindowsTerminal.exe` Appx host is
hash-validated, read-leased for the full run, and executed directly. Release
evidence rejects `PATH`, `KETTLE_PERF_WT_EXE`, App Execution Alias, or other
launcher indirection; standalone smoke probes retain ambient discovery only as
explicitly advisory evidence.

### Running a comparator session on a working machine

Two harness defects used to make a run impossible here, and both are fixed:

- **The readiness check demanded a byte-exact marker colour.** Rio renders a
  truecolor background a few levels off what it was given -- `48,89,94` comes
  back as `59,89,94` -- so readiness timed out after 30s and aborted the run for
  a reason unrelated to performance. Alacritty is byte-exact, which is why it
  went unnoticed. The check now allows a bounded per-channel tolerance; see
  `Test-KettlePerfPaintedMarkerCapture` for why 16 is the number.
- **The isolated WezTerm config set a field that WezTerm 20240203 rejects.** An
  unknown field makes WezTerm open a configuration-error window alongside the
  terminal, so the launcher saw two windows and refused the run as ambiguous.

Three more were found while getting a session to complete on a shared machine:

- **Readiness spent its deadline scanning pixels in PowerShell.** The poll walks
  the captured region for the marker colour; a match can stop early, a MISS
  cannot -- and a miss is what every poll before the window paints is.
  Interpreted, that walk over 1024x384 measured **2,585 ms** here, so a 30s
  deadline bought about eight looks and a terminal that painted late was reported
  as one that never painted. Compiled (`CountPixelsNearColor`) the same worst
  case is **89.8 ms**, a 29x cut; the deadline now measures the terminal rather
  than the harness. The timeout also reports the slowest capture and how much of
  the deadline went on capturing, so the two failure modes stop looking alike.
- **Two probes asserted a window reached the foreground on the next
  instruction.** `SetForegroundWindow` is refusable and its effect is not
  immediately observable, so that is a race -- and it loses whenever another
  application owns the foreground. Startup and throughput now use a bounded
  acquire-and-confirm helper.
- **`pwsh -File perf-all.ps1 -Terminals a,b,c` passed one literal string.**
  `-File` does not parse array syntax, and the resulting one-element list failed
  hundreds of lines later inside the schedule generator. A `ValidateSet` now
  rejects it at the boundary. Pass a real array under `pwsh -Command`.

The remaining environmental precondition is narrower than it was. The harness
refuses to start when a comparator is already running, because a terminal that
joins a running instance opens no new window and the launch would fail as an
unexplained timeout. That reasoning does not apply to terminals whose pinned
launch arguments force a fresh process, so `-AllowForeignTerminalInstances`
(smoke only) lifts it for exactly those, and the manifest records the tolerated
PIDs -- attribution never depended on the process name, but contention is real
and those samples are not quiet-machine numbers.

Kettle, Alacritty, WezTerm, Rio, and Tabby receive run-local configs with the
same font, scrollback, colors, opacity, padding, cursor, and disabled effects.
The installed Windows Terminal has no per-launch settings-file switch, so its
configuration is recorded but its numbers are advisory. Confirmed release
claims use only the four isolated peers: Alacritty, WezTerm, Rio, and Tabby.

Startup no longer stops at the first HWND. A common PowerShell 7 child waits for
an atomic GO marker, paints and flushes a nonce-derived truecolor rectangle,
requires the terminal's `CSI 5 n` → `CSI 0 n` parser round trip, and atomically
publishes READY. The timer stops only after exact client placement plus both the
validated READY marker and painted pixels. Startup polling captures a top-left
ROI capped at 1024×384 instead of transferring an entire high-resolution frame.
Process-tree/CIM attribution runs after that endpoint and is reported
separately, with each placement and readiness milestone retained for audit.

The hover regression has two Kettle legs: the common 1280×800 comparator client
and a `native-display` client derived from the selected monitor's working area.
Both use real foreground pointer movement and poll only the context-menu ROI
over 200 samples in blocks of 20. This software-capture boundary includes
dispatch, redraw, GPU submission, composition, and PrintWindow cost; it is
comparative evidence, not input-to-photon measurement.

Release evidence requires the target screen to map to one active EDID-backed
physical monitor and fit the requested client. The mandatory transition probe
also requires a second eligible physical screen and measures recovery with the
context menu closed and open. Display bounds, DPI, refresh, EDID, connection,
and primary mapping must remain identical at every probe boundary. A continuous
Windows `DisplaySettingsChanged` subscription also records intervening changes,
so switching away and later returning to the original topology still
invalidates the run. The probe deliberately moves Kettle between the two pinned
screens; any operator-initiated switch or topology change outside it invalidates
the entire result. A virtual/default 1024×768 desktop can run synthetic or
manifest smoke checks but cannot produce release evidence.

The 2026-07-27 inspection after the reported monitor switches is exactly that
blocked case: Windows exposes only default `\\.\DISPLAY1` at 1024×768, and no
physical PnP monitor is present. The desktop cannot fit the required 1280×800
client or supply two EDID-backed screens, so no current six-terminal win/loss
or release claim is recorded. Reconnect a stable two-monitor physical desktop
and start a new run; returning to the old topology cannot rescue samples taken
across a switch.

The source recording is useful only as machine-local diagnostic evidence. Its
626×548 H.264 stream contains 121 frames over 4.095979 seconds at exactly
30 fps; adjacent frame timestamps are 33.333–33.334 ms apart, with none over
40 ms. Cursor motion best predicts the highlight seven frames later
(233.3 ms; 37/56 exact row matches and 0.411-row mean absolute error). Together
with the matching idle PTY trace, that points to input/event-to-paint/present
latency rather than encoder cadence or parser output pressure. It is not
comparator or release evidence.

Physical-monitor identity acquisition is versioned and fail-closed. WMI is
accepted only when one monitor and one physical connection share the exact
instance identity. Miracast and indirect wired/virtual connections remain
ineligible for release evidence even when they expose plausible EDID data. If
the WMI connection is absent, the fallback accepts only one active physical CCD
path for the desktop source, uses both its monitor and connection evidence,
requires the exact `GUID_DEVINTERFACE_MONITOR` class, derives one registry key
from that strict device-interface name, and validates the complete EDID header,
block count, checksums, manufacturer, and product against the CCD identifiers.
It never searches the registry for a matching model or combines sources. The
scorer independently reconstructs that mapping and revalidates connection
technology. Missing, duplicate, malformed, synthetic, or inconsistent evidence
leaves the screen unidentified and therefore cannot pass a release gate.
Trusted schema-4 evidence is type-exact: flags must be JSON booleans and output
technologies must be JSON integers, so PowerShell-coercible strings, 0/1
surrogates, and integral floating-point tokens are rejected.

The vtebench leg pins the Windows WSL engine, one exact registered
distribution, and the Linux Rustup, Cargo, `timeout`, `setsid`, and `script`
executables by canonical path, SHA-256, and version. Its clean source/build
signature is checked before and after every terminal leg, every phase has a
finite deadline, and timed-out descendants are terminated by their exact Linux
process group. Typed-latency rows likewise bind the exact Windows workload
shell path and hash. These identities are baseline compatibility requirements,
not descriptive metadata.

Startup, idle/fresh-memory, typed latency blocks, and throughput rounds use
seeded Williams-balanced schedules so position and predecessor effects are
balanced. Throughput begins only after the exact terminal window acknowledges a
locked, unpredictable GO capability and records its client-pixel and
console-cell geometry. It times console-write start through the terminal's DSR
response, not just writer acceptance. Every visit runs the exact
ASCII/SGR/Unicode payloads once, and the score derives a paired per-round
geometric-mean composite.

The release decision comes from raw paired observations. Deterministic
10,000-resample, 90% paired-cluster bootstrap intervals apply practical margins
to startup, idle CPU, fresh working set, latency, and throughput. An uncertain
interval never establishes a win. The authoritative peer rule confirms a win
from at least three of four confirmed metric wins with at most one confirmed
loss, so its unused fourth metric may be uncertain; the aggregate rule likewise
requires at least three confirmed peer wins and at most one confirmed loss.
Each series must also remain within 10% absolute fitted first-to-last drift and
20% normalized peak-to-peak spread. Every throughput round must remain positive
after its 5% margin. A mandatory same-machine baseline must match the
environment and pass paired non-inferiority for every required metric; because
that is an all-metrics gate, baseline uncertainty fails closed.

Release scoring pairs a `current` candidate built from the clean checkout with
a `baseline` candidate taken from a previously verified signed release
archive. The baseline is an external binary pinned by exact SHA-256 and full
ancestor commit; both candidates run through the current, byte-identical
harness and isolated configurations on the same stable machine session.

The raw result directory is private audit evidence. Use
`sanitize-results.ps1` to publish a separate schema-2 JSON-only bundle with
local paths, commands, monitor serials, device and hardware IDs, EDID
fingerprints, adapter LUIDs, source/target IDs, and connector instances replaced
by type-separated HMAC tokens keyed with a cryptographically random secret that
is discarded instead of published. Tokens correlate equal values only within
one bundle and cannot be brute-forced from the public run id. Source/stage
identities, reparse rejection, bounded flat-file publication, and atomic
directory rename keep that sanitizer fail-closed. Credential-like property
names are normalized across common case and separator variants, and values of
any JSON shape are tokenized. Publication accepts only the reviewed fixed
harness filenames; custom JSON evidence is rejected until its name and schema
receive an explicit sanitizer review, preventing source filenames from leaking
user or credential text.
Exact historical commands, sample counts, margins, validation steps, and
caveats are in the
[`v3.3.0` performance README](https://github.com/Reddimus/kettle/blob/v3.3.0/scripts/perf/README.md).

No fresh Windows release comparison is claimed. The full campaign never
completed on the required physical displays before Windows support ended.
GUI-free PowerShell self-tests and manifest smoke runs validated the harness
logic, but they did not substitute for live GPU, input, or monitor-transition
measurements.
