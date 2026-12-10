# Cross-terminal performance checks

`gate.py` is different from the rest of this directory: it compares Kettle
with its own committed baseline, not with other terminals, by callgrind
instruction counts and allocation counts that do not vary between runs. CI
runs it on every change to the measured crates; see
[Performance gate](../../docs/testing/performance-gate.md#performance-gate).

Kettle keeps native comparison checks for the two supported desktop platforms.
Both commands write machine-readable results under `target/perf-results/`.
They build Kettle with `cargo build --locked --release` and use the executable
Cargo reports. Pass `--kettle-bin PATH` or set `KETTLE_BIN` to measure an
existing executable. `--no-build` alone uses `target/release/kettle`.

## Linux

`linux-compare.sh` compares Kettle with Terminator and Ghostty. Alacritty joins
the run when installed. It measures startup and ASCII/SGR floods, then records
advisory Kettle-only resize and scroll evidence.

```sh
just linux-perf
# or
scripts/perf/linux-compare.sh --runs 7 \
  --out-dir target/perf-results/linux-release-candidate
```

The run requires `hyperfine`, Terminator, Ghostty, and a graphical X11 or
Wayland session. Kettle must beat Terminator and remain within 10 percent of
Ghostty on each comparison timing.

## macOS

`macos-compare.sh` compares Kettle with the installed macOS terminal set. It
records Hyperfine startup results, native maximum-RSS and quiet-CPU samples,
and applies the top-half rank gate. `macos-compare-score-self-test.py` covers
the scorer without launching applications.

```sh
just macos-perf
just macos-compare-score-self-test
```

## macOS A/V sync

`macos-avsync.py` measures how far a video's sound and picture drift apart
while it plays in a lane, using real presentation times rather than decoder
timestamps. It plays a fixture out loud: 70 s of black at 30 frames a
second, with white frame pairs and 20 ms 1 kHz clicks at seeded irregular
intervals (seed 216, distinct spacings of 18 to 77 frames). `avsync-probe`
(`macos-avsync/avsync-probe.swift`) streams the
lane's picture and the system's sound through ScreenCaptureKit, both
stamped on the host clock. For each flash it records when the window server
displayed it, and for each click when the system mix had it.

```sh
just macos-avsync               # three runs
just macos-avsync --runs 5
just macos-avsync-self-test     # GUI-free; CI runs it
```

Each run launches a Kettle of its own with an isolated configuration. The
script presses the lane's play control natively, gives the lane the keyboard
through ctl, and steps the video back five seconds with a native Left at
14, 28 and 42 s from capture start. A control client may neither start nor
step a video, which is
why those presses are native. The sync error is E = t_video_display −
t_audio_output, positive when the sound is early, and the target is
−125 ms ≤ E ≤ +45 ms after ITU-R BT.1359-1's detectability thresholds. That
target must hold for every pair from a segment's recovery onwards. Each play
or seek starts a segment. Recovery begins at the first pair whose band and
all later bands in that segment meet the target. At least five such pairs
are required. An unmatched flash or click counts in the segment containing
its onset and fails that segment if it occurs at or after recovery.

Each E is a band, not a point. A click's output time is its time in the
tap plus the output device's latency and stream latency. Where that tap
time falls between the mix and its I/O, a safety offset and an I/O buffer
apart, is not known. So each E spans that interval, at the device's rate,
and a pass needs the whole band inside the target. A reported stream latency
of zero is valid. If a latency component is unavailable, analysis stops
before reporting a band for that capture or writing the batch summary.
The panel's own response is not in the flash's time.

At 30 frames a second on a 60 Hz display, each flash meets the same phase
of the refresh until the next seek. A run therefore samples one phase per
segment; the seeks and the runs sample the spread.

The worker is staged beside a copy of Kettle and signed with the machine's
one Developer ID Application identity (`--sign-identity` names another),
since Kettle runs only a worker its own signing requirement accepts. The
terminal that runs the measurement needs Screen Recording; the probe runs
under that grant. Nothing else may play meanwhile, the clicks are heard,
and the window must stay uncovered. Results go to
`target/perf-results/avsync/<UTC time>/`: a `result.json` for each run and
a `summary.json`. Each capture's sound is every app's, so it is deleted once
judged. What stays is each frame's display time and mean luma, each sound
buffer's time and length, the device's latency and the judged bands.

## macOS standing

`macos-standing.py` measures what the comparator above cannot resolve. It
times each launch on one monotonic clock instead of polling, so startup
differences below 100 ms are visible. It reports memory as `phys_footprint`,
the Activity Monitor figure, which includes GPU driver memory that resident
set size leaves out. Workloads:

- `startup`: spawn to the first on-screen window, and to the child's first
  instruction
- `idle`: CPU share, wakeups per second, and memory of a window left alone
- `flood-memory`: memory while and after printing 32 MiB of seeded text that
  is the same on every run, in lines narrower than the grid. A 100 ms
  timeline runs from launch until 20 s after the text ends, and every
  terminal gets the same columns: the peak, memory 3 s after the end, and
  memory 20 s after it. 20 s falls after Kettle's 10 s and kitty's 15 s
  blink timeouts plus the roughly 1 s the GPU driver takes to release its
  pools, so it shows memory once blinking has stopped. A flood that never
  finishes is an error.
- `vtebench`: Alacritty's vtebench at a pinned revision. On macOS its
  scripts cannot read the window size, so they run from a copy with
  upstream's unmerged fix
  ([alacritty/vtebench#46](https://github.com/alacritty/vtebench/pull/46)).
  vtebench itself stores whole milliseconds per sample, which let two
  terminals 7 % apart share a median, so the harness builds a copy
  (`vtebench-us`) whose one sample line records microseconds. The patch
  must match exactly once or the build stops. A run stops if any benchmark
  comes back without samples.

Every terminal runs with its default configuration on a 120x36 grid. A
terminal can start its child before its first resize (Ghostty sometimes starts
it at the previous window's size), so every payload waits, up to 5 s, for its
terminal to reach 120x36 before its workload runs; startup rounds, whose child
must start at once, wait after their one-second hold instead. Every round
records the grid it settled at, and the grid it started at when that differs.
A smaller grid does less work, so a round that never reached 120x36 fails, and
a terminal whose first launch in a session does not reach it refuses the
session there. Ghostty 1.3 opens a
new window at the last Ghostty window's frame, which it keeps in the user
default `NSWindowLastPosition`, and ignores `window-width`/`window-height`
while that is set, so a tiled Ghostty window would set the measured Ghostty's
grid. A session that measures Ghostty saves that default, clears it before
every Ghostty launch, and puts the saved value back when the session ends.
A keeper process holds the saved value and makes every change, so no clear
can still be in flight when the value goes back; it also puts the value back
if the run ends any other way, SIGKILL included. It first waits for a
measured Ghostty still running to close, since a closing Ghostty writes its
own frame; the launch probe stops its terminal as soon as the harness is gone,
so that wait is short. Until the value is back, the session folder's
`ghostty-frame-restore.txt` holds the command that restores it by hand. The
user's own Ghostty windows are never touched, but a frame they write during a
session is replaced by the saved one at its end.

Helpers under `macos-standing/` are compiled into `target/perf-tools/` on
first use, which needs the Xcode command line tools, and vtebench is cloned
and built there too.

Each workload runs one script, reused for every launch; values that change
per launch go in a file the script sources, since macOS assesses a script the
first time it runs and a script per launch would add that cost to every
terminal's shell time. One discarded warm-up launch per terminal (`--warmup`) comes
before the startup rounds. Idle and flood windows are brought to the front by
pid before sampling, as a click would, and an idle round counts only if its
window was frontmost when settling began, midway through sampling, and at the
end. Each launch records the machine's thermal state and Low Power Mode.

`--startup-phases` runs Kettle's startup rounds with
`RUST_LOG=warn,kettle::startup=info` and records each phase Kettle stamps (from
`main` through the built event loop, `Resumed`, the first pane's spawn, the
window and the GPU to the first frame, plus the font thread's
`fonts_enumerated` and `fonts_ready` and the first window's wait for it, from
`fonts_join_start` to `fonts_joined`) as `phase_<name>_ms` since the launch
probe spawned it, plus the pane's startup path. The format is pinned by
`macos-standing/startup-phases.fixture`, which Kettle's own tests share. Other
terminals launch unchanged, and only startup rounds are stamped.

Eligible macOS launches also stamp `display_read` and report `path=pre_launch`.
The path summary appends `monitor_match` when a pre-launch comparison exists
and `fonts_wait_ms` when both font-join endpoints exist. These fields are
optional; old phase logs remain readable. Font wait and GPU duration must be
computed per round from paired endpoints, not by subtracting phase medians.

`RUST_LOG=warn,kettle::startup=info,kettle::pty_geometry=info` also turns on
Kettle's native PTY geometry diagnostic, the provisional `native_pty_v1` record
described in [Multi-window](../../docs/architecture/multi-window.md). It is off
by default, including with `--startup-phases`. Capture stderr in a private
per-launch file and keep it out of public standing artifacts;
[Retained startup and native diagnostics](#retained-startup-and-native-diagnostics)
checks it.
`--startup-phases b` stamps only the B side of an A/B, so one build on both
sides measures what the stamps themselves cost. It is a diagnostic: the
session never counts, so `--combine` never publishes from it. Every terminal
launches without the harness's own `RUST_LOG`, so a filter set in the shell
never changes what a terminal logs.

Startup rows also report the paired difference in milliseconds, B-A in an A/B
and Kettle minus the best other terminal in a standing, since a ratio alone
hides the absolute gain.

`--kettle-b-config LINE` gives the B side of an A/B extra config lines, with
the same binary unless `--kettle-b` is also given. `--kettle-variant
NAME=LINES` adds an unranked Kettle entry, for example
`opaque=background-opacity = 1;window-blur = false`. `--footprint-detail`
records the `footprint` tool's graphics categories at each flood offset; it
walks the address space and can perturb the process, so a session that uses
it never counts. Extra config lines are recorded in `results.json` only as a
digest, since a line can carry a path or other private value; the text goes in
the local manifest. `--flood-offsets` sets the flood columns (default `3,20`:
done+3 and done+20), and sessions with different offsets never combine.

### Keystroke to screen

`--workloads latency` adds a keystroke-to-screen workload. It is never in the
default list: it posts key presses, and it needs the machine to itself and two
macOS grants for its probe. Prepare it explicitly with
`--latency-check --rebuild-latency-probe` before the grant/source freeze.
This builds a scratch bundle, signs and verifies it, runs its pure self-test,
then publishes it with a private version-2 build receipt outside the seal.
`--rebuild-latency-probe` is valid only with `--latency-check`. Later checks
reuse the verified app. Normal runs never rebuild, re-sign or request grants.
An absent, legacy, malformed, incomplete or changed cache is refused before
check, request, self-test or measurement. A legacy source-only receipt cannot
be promoted from cached bytes. It needs one explicit trusted rebuild.

The receipt binds the source and exact generated plist, compiler and SDK
identities, build command, executable, bundle paths/modes/bytes, identifier,
empty entitlement set, seal and signature requirement. A valid signature on
a replacement app is insufficient. Preparation publishes the receipt last
under a preparation/use lock, so interruption cannot accept a half-built app.
A campaign holds that lock and revalidates outside each probe invocation's
measured epoch. File identities around hashing also detect replacement during
use. A private locked invocation lease lets the probe stop posting and exit
on cancellation or owner exit; the harness reaps its own `open` child.

`tool_hashes.latency-probe` identifies the verified bundle bytes.
`tool_artifacts.latency-probe` and latency rows retain its bundle/executable
hashes, separate source hash, identifier, CDHash and signing mode. Absolute
paths, signing identity, team and certificate details remain in the private
receipt and local manifest. These checks cover harness-owned builds and
accidental or concurrent replacement. They do not attest against a same-user
attacker who can replace both the receipt and the harness.

macOS keys grants to the probe signature. An ad-hoc rebuild may require new
grants, including the private window-picker approval. Freeze the producer
before the owner grants it. `--latency-sign-identity` selects a local
certificate as an explicit owner choice; use the same choice on subsequent
checks and campaigns. Refusal does not repair a cache or prompt. The probe
posts nothing while another window covers the measured block.

- **The payload.** Every terminal runs the same `keyblock`, reading
  `/dev/tty` in raw mode with the cursor hidden and steady. Each byte it
  reads toggles a 16x4-cell reverse-video block in one `write()`, and a
  32-byte record logs when it read and when it wrote.
- **The probe.** `KettleLatencyProbe.app` (`latency-probe.swift`) runs through
  `open` as an agent app, so it holds its own grants and never takes focus.
  It calibrates the block from 6 guarded toggles, then streams just that
  rectangle of the display through ScreenCaptureKit, so compositing,
  translucency and blur are inside the measurement. It posts `j` at the HID
  tap (`--latency-inject pid` posts to the terminal instead, for comparison).
  A key's latency runs from its post to the display time of the first frame
  with at least 95 % of the block flipped, censored at `--latency-censor-ms`
  (500).
- **Guards.** Before every key the measured window itself must be the
  frontmost window (not just its app), with no window in front of its block,
  and no other input may have arrived since the last key; if focus changes
  during a key, the round stops. The key's time is taken after these checks,
  just before it is posted. The probe posts nothing after a deadline the
  harness sets and exits there, so it never outlives its round. A round that
  fails is recorded with its reason, and so is one whose keys did not reach
  the payload one byte each.
- **Halves.** The payload's record for the same key splits it into an input
  half (post to read) and an output half (write to display).
- **What else runs.** A standing adds Kettle opaque and unblurred
  (`kettle-opaque`, off with `--no-latency-kettle-opaque`) and bare-window
  floors (`--latency-floors`, default `ca,metal-sync,metal-nosync`) that show
  the pipeline's cost without a terminal. Both are reported beside the
  terminals and never ranked. An A/B measures its two builds only.

Defaults are 10 rounds, 20 discarded and 100 measured keys per round
(`--latency-rounds`, `--latency-warmup`, `--latency-keys`). The row reports
the mean of the round (launch) means with a Student-t interval over rounds,
since one launch's keys share a window and a GPU state. Median, p95, p99 and
the two halves come from every counted key of the session. Kettle is ranked on
the mean against the fastest other terminal: the difference in ms has a
Student-t interval on the per-round differences, the ratio is the geometric
mean of the per-round ratios with a t interval on their logs, as elsewhere,
and the claim rule applies as for every other row. A censored key counts at the censor bound, in
every figure. A row with more than 1 % of its keys censored is unranked, and
an entry that lost 3 or more of 10 rounds is not measured; the other entries
still are. An A/B needs both sides ranked, and its gate is in ms: a change
counts when both sessions' difference intervals exclude 0 on the same side
and the smaller difference is at least the larger of 1 ms and twice the
latency A/A's. A change not aimed at latency passes when every difference
interval tops out at +1 ms or less.

Latency counts on its own: a lost latency round never costs the session its
other rows, nor a lost idle round the latency rows, and a refresh rate that
changed mid-session voids latency. When a
whole rotation of latency rounds fails in a row (an alert over the windows,
lost grants), the rest of the workload is recorded as not run. Each round also
records how long after ScreenCaptureKit delivered the frame it was displayed:
about 13 ms on a 60 Hz display, since a frame is handed over before its
scheduled display time.

### Memory during typing

Every terminal block-latency round starts the owned native observer before
probe calibration. It queries current footprint every 100 ms on absolute
`CLOCK_UPTIME_RAW` deadlines, writes bounded JSONL to a file, and is stopped
and reaped before the launch helper releases the terminal. The observer never
signals the target. It reuses the memory, process-lifetime and exact-window
focus checks used by printing and blink observation. These queries and window
checks add scheduler work; their cost requires an excluded pilot before freeze.

`typing_start_ns` is the first measured key's post after calibration and the
20 warmup keys. `typing_end_ns` is completion of the last measured key's
post-sample guard, after its two-frame stability check. Gaps between measured
keys belong to the epoch. Calibration, warmup, the final gap and post-run hold
do not. Censored keys remain in this epoch and in timing statistics at their
bound. The block payload bytes, six calibration flips and timing classifier
rules stay unchanged. Native synthetic tests execute the same campaign loops
with virtual time and frames.

`typing_footprint_mib` is the median of current-footprint queries wholly inside
that epoch. A query crossing either boundary is excluded. The descriptive
`typing_observed_peak_mib` is the maximum current footprint in those queries;
`typing_max_footprint_mib` is the kernel's process lifetime maximum, which can
include earlier allocations. Neither descriptive maximum is a ranking gate.
Floors have no terminal memory row. The opaque variant can have a memory row
and remains unranked.

The probe exports `typing_epoch` with its PID, window ID, successful guard
status, Mach-nanosecond bounds and converted raw-clock bounds. Bracketed
Mach/raw-clock checks before calibration and after capture must each span at
most 1 ms and their offsets must agree within 1 ms. The conversion is checked
before joining the probe epoch to native queries. The raw timestamps and
checks are retained rather than treating two clock names as interchangeable.

A valid memory row needs at least five queries, at least 80% of the expected
100 ms samples and no uncovered edge or interior gap over 250 ms. Native
query bounds, cadence, process identity and window/focus evidence must be
valid. Tiny diagnostic campaigns can have valid timing and insufficient memory
duration. Missing memory coverage invalidates only the memory scalar. Timing
failures still invalidate memory. `--memory-sample-ms` accepts 50..1000 for
these collectors; a nondefault typing cadence is diagnostic and cannot count.
The existing flood cadence is unchanged.

Rows retain `typing_sample_interval_ms`, `typing_sample_count`,
`typing_expected_samples`, `typing_coverage`, `typing_memory_valid` and
`typing_memory_reason`, plus per-metric coverage and capability entries.
`typing_timeline` retains unrounded bytes, counters and query/focus timestamps.
`typing_artifacts` maps probe JSON, memory JSONL, keyblock log and launch context
to relative names and SHA-256 digests. `typing_timeline_artifact` and
`typing_timeline_sha256` identify the memory file directly. Session metadata
records the method and verified probe bundle identity. A source hash alone
cannot calibrate typing memory.

Analysis uses scalar medians, paired log-ratio intervals and absolute MiB
differences for this row. It never uses key-cluster timing intervals or an ms
gate. The summary and combined reports retain the typed row for publication
consumers. Old sessions without typing memory keep their existing outputs.

Before A/A, run an excluded observer-on/off pilot with the same terminal,
sealed config, verified probe, payload, seed, display and timing settings.
Predeclare the paired launches per terminal, 100 measured keys and 20
warmups, with paired order balanced between observer on and off. Size the
pairs from an earlier pilot's spread for 90% power to show equivalence when
the true difference is zero; ten pairs allow no invalid pair. Retain every
attempt and failure; do not select favorable launches or pool terminals. The
diagnostic runner omits only the observer request on its off arm and marks
both arms as observer-control data, never as standings or ordinary A/A.
Sessions use `meta.kind = "observer-pilot"` and remain noncountable.
`--combine` and `--aa` refuse them; `--observer-control` dispatches them to
`observer-equivalence.json` without changing the startup stamp-control path.

```sh
python3 scripts/perf/macos-standing.py --no-build \
  --kettle /Applications/kettle.app/Contents/MacOS/kettle --peers ghostty,kitty \
  --observer-pilot typing --observer-pairs 10 --out-dir TYPING-PILOT
python3 scripts/perf/macos-standing.py --no-build \
  --kettle /Applications/kettle.app/Contents/MacOS/kettle --peers ghostty,kitty \
  --observer-pilot printing --observer-pairs 10 --out-dir PRINTING-PILOT
python3 scripts/perf/macos-standing.py --no-build \
  --kettle /Applications/kettle.app/Contents/MacOS/kettle --peers ghostty,kitty \
  --observer-pilot blink --observer-pairs 10 --blink-validation BLINK.json \
  --blink-cursor-rect 1,2,3,4 --blink-shape block --blink-timeout 0 \
  --out-dir BLINK-PILOT
python3 scripts/perf/macos-standing.py --observer-control TYPING-PILOT \
  --out-dir TYPING-REPORT
```

Use validation evidence matching each terminal/setup for blink, as described
below. `--observer-pairs` defaults to 10 and requires at least 2. Pair i rotates
the terminal list by i, with consecutive on/off launches on even pairs and
off/on on odd pairs. Both arms use seed `SEED*1000+i`. Typing forces block
latency without floors or Kettle opaque. A/B, cursor/other workloads and
conflicting round counts refuse. `--rounds`, if supplied, must equal twice
`--observer-pairs`; per-workload round overrides refuse.
Cancellation retains the attempted row before stopping. A typing on arm
whose observer/context never became available is a failed arm, even if timing
survived. No countable invocation offers a sampler-off option.

For each terminal, the pilot passes when the paired on-minus-off difference's
Student-t 90% interval (two one-sided tests at 5% each) lies inside its bound:
-1 to +1 ms of launch-mean latency for typing, +/-0.5 MiB of `printing_mib`
for printing, and +/-0.01 percentage points of `cpu_percent` and +/-0.1/s of
`wakeups_per_second` for blink. An interval that merely contains zero is not
enough, and every terminal must pass. A typing pair counts only if its on
arm's observer covered the whole typing epoch (`typing_memory_valid`). Up to
5% of the declared pairs, rounded down, may be invalid, and only when the
evidence proves the desktop interrupted; [Observer pilots](../../docs/perf-standing-schema.md#observer-pilots)
lists the reasons, the attribution rules and the report fields. Off arms keep
only the queries their checks need and waive the coverage rule, recorded as
`coverage_waived: "observer-pilot off arm"`; typing off arms start no
observer. Fix a failed method and repeat the excluded pilot before freeze, and
do not change the cadence after the A/A. The pilot is a perturbation check, not
a product gate or proof of unchanged noise on later dates.

### Statistics

Rounds rotate the terminal order. Startup (time to window and to shell), idle
(CPU, wakeups, memory) and flood (peak, done+3, done+20) report medians,
because launches have cold outliers; other numbers a round records are kept
but never compared. vtebench reports each benchmark's mean sample per round,
then the mean over rounds, and a geometric mean per round. Kettle is compared
with the best other terminal round by round: the geometric mean of the
per-round ratios, a Student-t 95 % interval on their logs, and the number of
rounds Kettle won. A cold outlier widens that interval rather than moving a
median, so it can only make a claim harder. A terminal's own median carries
the distribution-free order-statistic (sign-test) interval, and its own mean a
Student-t interval. Idle rows count only rounds in which the terminal was
frontmost, since blinking cursors run only in a focused window.

The Student-t interval retains nominal 95 % coverage in the repository
self-test simulations. An A/A also judges vtebench's benchmarks together: each at the
Bonferroni level for the 12 of them (1 - 0.05/12), the geometric mean at 95 %.
Judged each at 95 %, an A/A with no real difference fails most of the time.
Every gate still comes from the 95 % half-width.

Publication defaults are 30 startup, 5 idle, 5 flood, 5 vtebench and 10
latency rounds, 10 s per vtebench benchmark (upstream's default), a 30 s idle
window and the 256-descriptor limit the Dock gives apps. `--rounds` overrides
every count.

### Typed analysis and current statistics

New runs write schema 3 (`evidence_contract = hc-v1`,
`meta.statistics_policy = current`), and `analysis.json` records each metric's
contract and statistics. Reading a session never rewrites it, and sessions
with only schema-1/2 data keep their original output bytes. The estimators
are the ones in [Statistics](#statistics) and no others. [The analysis
schema](../../docs/perf-standing-schema.md) has the metric contracts, field
names, pairwise ordering, optional-metric validity and absence rules.

### Managed config closure and assets

Each new campaign records `meta.config_closures` alongside the existing
extra-text `meta.configs` digests. A closure contains a resolver version,
a template digest, logical asset roles with byte sizes and SHA-256 digests,
and a digest of that record. It covers each Kettle side and variant, the
Ghostty managed file, and all peer config-bypass arguments and grid overrides.
The extra-text digests and default generated config bytes remain unchanged.
Existing schema-1/2/3 result files retain their report bytes when read.

The Kettle registry comes from `kettle-config`'s parser. Its only consumed
file-valued setting is `background-image`, including `background_image` and
case variants. The last assignment wins, including an empty assignment.
The tokenizer strips one matched pair of quotes and trims whitespace. Full-line
comments are ignored; a `#` inside a value is literal. `record-dir` is an
output directory and is refused when nonempty in a countable managed config.
Theme and font settings select bundled themes and system font families; they
are not paths. This closure does not snapshot OS fonts or the terminal app.
Terminal and method identities remain separate.

The managed `xdg/kettle` directory allows empty regular `remote.cmd` and
`remote.cmd.lock` runtime spool files. Nonempty spools, links and other entries
refuse. The managed XDG root may also hold an empty `kitty`, `wezterm` or
`alacritty` directory, which those peers can create although their own config
is bypassed (kitty does on every launch); anything inside one refuses. When Ghostty is measured, both `config` and `config.ghostty` under
`$HOME/Library/Application Support/com.mitchellh.ghostty` must be absent or
empty regular files. Ghostty 1.3 reads them after the managed XDG files and
the macOS app cannot bypass them with CLI config flags. The closure seals
their state and rechecks every row. Any unsafe file or change refuses with
"config closure: Ghostty user config would apply". Presence, size and SHA-256
stay in the private local manifest. Unmeasured Ghostty is not checked.

A leading `~/` resolves using the renderer's HOME, USERPROFILE, APPDATA order.
Other relative references resolve against the pinned app launch cwd, which is
the harness invocation directory. They do not resolve against the generated
config directory. Environment substitutions are refused. The harness follows
asset symlinks only to bounded, readable regular files, checks the opened inode
and read stability, and captures the bytes under their full SHA-256 address.
Dangling links, directories, FIFOs, oversized files and unstable reads refuse
the campaign before any row runs. The v1 capture limit is 64 MiB per asset.
This bound does not certify that an image decoder can render the asset.

For example, with two explicit app bundles and an asset in the invocation
folder:

```sh
python3 scripts/perf/macos-standing.py --no-build \
  --kettle A.app/Contents/MacOS/kettle \
  --kettle-b B.app/Contents/MacOS/kettle \
  --kettle-b-config 'background-image = ./wallpaper.png' \
  --out-dir CAMPAIGN
```

The generated B file points to its private captured asset. Changing the source
file afterward does not change the consumed bytes. Source changes observed at
cleanup are recorded privately. Changing B's captured asset in a later campaign
is an intentional B-only difference. A must still match the A/A baseline.
An A/A must have identical effective closure on both sides. Combined sessions
must share every closure. A control without closure evidence cannot certify a
new captured setup. The public digest normalizes generated asset paths to
logical roles, so an identical setup in another campaign directory compares
equally. Other settings and earlier overridden assignments remain hashed.

Consumed inputs remain in `private-config/` beside raw results. Directories
are private and sealed configs/assets are read-only. Every collection callback
is bracketed by checks outside its measured interval. A changed sealed file or
an added config dependency stops collection, preserves completed raw data and
the invalid collected row, and prevents a countable final result. These checks
cover accidental or concurrent persistent changes at the boundaries; they do
not establish an adversarial same-user trust root.

Countable Kettle extras are section-free declarative settings, bounded at
1 MiB. Kettle has no include syntax, so includes, including recursive cycles,
are refused rather than interpreted by a separate resolver. Nonempty unknown
keys and dynamic settings such as commands, environment assignments, triggers,
keybindings and scripts are refused. Session restoration and automatic profile
splitting are also refused when enabled. New file-reference types require a
parser audit before admission. Arbitrary Lua or dependency-bearing configs
need a separate declared-input contract before they can count.

Every launch pins an isolated XDG config root. This also blocks Kettle's
automatic `init.lua` discovery, which uses its default config directory even
with an explicit `--config`. Ghostty receives only the generated file. Alacritty
uses `/dev/null`, kitty uses `NONE`, and WezTerm uses its config-skip flag.
Kettle's launch ends with AppKit's `-ApplePersistenceIgnoreState YES`, which
`-e` passes to the payload as ignored arguments. Kettle before 4.8.0 keeps
AppKit's saved state on, so a round the harness stops counts as a crash and
AppKit holds the next launch at a modal "reopen windows?" alert. The flag skips
only that restore. Peer config-directory/file environment overrides are removed. These generated
peer layouts support no includes or user Lua; added files or changed contents
fail the boundary check. Native peer isolation and background-image rendering
still need an excluded functional pilot on the actual installed apps.

`local-manifest.json` retains original/resolved paths, source identity, rewrite
mappings and generated templates. It is written atomically with mode 0600.
Public JSON and Markdown contain only digests, sizes and logical roles for
these inputs. Closure refusals never print config text or source paths.
The manifest and `private-config/` are private audit artifacts, never public
report input. Review them before sharing a campaign directory.

### Sessions, preflight and labels

A run first checks the machine and refuses battery power, Low Power Mode, a
locked screen, a load of 2.0 or more (after waiting up to `--wait-quiet`
minutes), a Time Machine backup, local changes under `scripts/perf`, a build
or review tool (including `codex` and `claude`) using 10 % CPU or more, or a
measured terminal that is already open. It waits for load and busy tools to
settle first. Every such tool found is recorded. A
state it cannot read (a failed `ps`, an unknown power mode) refuses too.
`--preflight-only` runs just this check. `--allow-noisy` runs anyway and marks
the session not countable. When the shell running the harness lives inside
one of the measured terminals, pass that terminal's pid as `--host-pid`: it
must be an ancestor of the harness, only it may stay open, and it is recorded
in the results.

The harness never signals a process itself. It asks the launch probe that
started a terminal to stop it: the probe has not yet reaped that terminal, so
its pid cannot belong to anything else, and it deletes the pid file the moment
it does reap it. The self-test bans name-based signals under `scripts/perf`.

Kettle must be inside an `.app` bundle, because a bare binary skips AppKit's
bundle-only work and idles differently from what users run. Left at its
default, the harness builds the checkout and measures Cargo's executable inside
an ad-hoc signed copy of the installed app. Pass `--kettle PATH` (also
`--kettle-bin PATH`) to select an existing executable. To prepare one for an
A/B comparison, use `--make-bundle BINARY APP`. `--allow-bare` measures a
bare binary for diagnostics, and such a session never counts.

A session counts only if its preflight was clean, Kettle ran from a bundle,
and every requested round finished without an error and with its values. A
terminal that does not stop when asked, or that its launch probe had to kill,
fails its round; a probe that stops responding is killed with its process
group. Each run writes a new directory and refuses one that already holds a
session. `results.json` is rewritten after every
row, so an interrupted session keeps its data but not its standing. It records
the harness version, each terminal's version, hash and signature, the display
mode, power state and per-row load. The harness version is a hash of what a
session runs: every file under `scripts/perf` as it is on disk, except the
ones no session runs or reads (this README, the two self-tests, the test
fixtures under `macos-standing/`, the other perf tools, Python's
`__pycache__` and `.DS_Store`). A merge that changes only those keeps a set
of sessions comparable, and any file nobody listed counts. A session refuses
to start while those files differ from the commit: an edit, an untracked or
ignored file (a sourceless `.pyc` here would replace a standard module), or
a change a Git index flag hides.
Each terminal's path and signing team go in `local-manifest.json` beside the
results, never into `results.json` or anything combined from it.
`--combine DIR...` merges sessions into `combined.md` and `combined.json`:

- every countable session must share the same setup: harness version,
  terminal binaries, machine, macOS build, display, descriptor limit, round
  counts, durations and configs. A change starts a new session set;
- the published value for each terminal is the median of its estimates in
  countable sessions, with the range; every session's own estimates are kept
  alongside for diagnosis;
- a row's comparison in a session counts only when at least 80 % of its
  rounds are paired (idle rounds that lost focus have no pair);
- labels read only the first countable session on each of the first 3
  dates, so later sessions never change them. Kettle's label is "1st" only
  when all 3 have the ratio's interval below 1 and Kettle lower in at least
  80 % of rounds; "tied 1st" when none has Kettle clearly behind; otherwise a
  rank of 2nd or lower, marked "(varies)" when sessions disagree;
- for A/B sessions, a change counts when the first 2, on different dates, both
  exclude 1 on the same side. `--aa DIR` adds each metric's gate from an A/A
  session: the larger of 3 % and twice the A/A interval's half-width. The A/A
  must itself be a countable session of one build and config against itself,
  with the same setup and baseline config as the A/B sessions (its round
  counts may differ, since fewer rounds only widen its gates); an A/A whose
  interval excludes 1 invalidates that metric's verdict, and a row the A/A did
  not measure gets no verdict.
- a round with no value is dropped from its pair, but a zero is a value: two
  zeros tie, and anything over a zero is infinitely worse.

`--combine` also reads 4.7.0's results layout, rebuilding vtebench means from
its `.dat` files.

```sh
just macos-standing-session 480-s1 --host-pid <pid>
just macos-standing --kettle /path/to/A.app/Contents/MacOS/kettle \
  --kettle-b /path/to/B.app/Contents/MacOS/kettle --no-build --workloads startup
just macos-standing --combine target/perf-results/sessions/*-480-s*
```

`just macos-standing-self-test` checks the parsing, the statistics, the claim
rule, the preflight parsers and the vtebench patches without a desktop. Run it
again under `TZ=Pacific/Kiritimati` to cover the date boundary. Passing
fixtures are not measurement evidence.

## Shared probe

`kettle-live-probes.py` owns the bounded Kettle resize and scroll probes used by
the platform scripts. Those timings are useful regression evidence but are not
cross-terminal claims unless the peer tools measure the same boundary.

### Retained startup and native diagnostics

These modes read retained files and print diagnostic JSON to stdout. They
launch nothing, post no keys, change no input, and always report
`diagnostic_only: true` and `countable: false`. Inputs must be bounded,
owner-private regular files; invalid input gets a generic refusal, and reports
leave out paths, raw stderr, launch and pane identities and payload text.

```sh
python3 scripts/perf/macos-standing.py --startup-input results.json --startup-grid-policy child
python3 scripts/perf/macos-standing.py --startup-phase-input startup.stderr
python3 scripts/perf/macos-standing.py --native-layer-input analysis.json
python3 scripts/perf/macos-standing.py --trace-input echo.log
```

- `--startup-input FILE...` re-checks the measured Kettle startup rows
  (`kettle`, `kettle-a`, `kettle-b`; warmups excluded) under
  `--startup-grid-policy`. `settled`, the default, checks the settled grid;
  `child` also requires the child's start grid to be 120x36; `native` also
  requires a complete native PTY history. Old rows that leave out a matching
  start grid cannot satisfy `child`.
- To join native PTY evidence to one retained launch row, add the native log
  and the shell wrapper's observation:

  ```sh
  python3 scripts/perf/macos-standing.py --startup-input one-row.json --startup-grid-policy native \
    --startup-native-log kettle.log --startup-child-observation child-observation.json
  ```

  The input needs exactly one Kettle launch row with its settled grid,
  `started_ns` and decimal-string `launch_id` and `pane_id`. The wrapper
  records the kernel's grid, holds for two seconds, writes its observation once
  with mode 0600, then execs the shell. Strict acceptance needs the recording
  to cover the child's whole interval plus two seconds, the initial, final,
  child and settled grids to equal the target with matching pixel sizes, and
  every resize event to be a no-op that made no native call. Errors, missing
  events or endpoints, geometry changes, SIGWINCH, wrong identities and
  overflow fail. Missing native evidence is unavailable, never a pass.
- `--startup-phase-input FILE...` reads one retained stderr file per round,
  the `startup phase=` and `startup path=` lines that `--startup-phases`
  captures. It reports font join wait (`fonts_joined - fonts_join_start`),
  font slack (`resumed - fonts_ready`), config overlap
  (`fonts_ready - config_loaded`), GPU initialization
  (`gpu_ready - window_created`) and event-loop construction
  (`event_loop_built - run_with`) as median, p95, maximum and coverage. Each
  interval comes from one round's paired endpoints, never from subtracting
  medians; a conflicting or malformed endpoint makes it unavailable.
  `--startup-started-ns N` gives one file's launch origin. No first-output time
  is reported: a first-frame present or a key's output time cannot certify
  displayed first output.
- `--native-layer-input FILE...` re-checks the `analysis.json` of
  `just cursor-blink-layer-smoke`. Samples must lie between 1.5 s after the
  handoff and the timeout, span at least 3 s at the declared cadence, and
  leave no gap over 1.5 periods; counters must
  not regress; recomputed aggregates must match; and the reload and the key
  must each add exactly the expected exits and handoffs. The verdict is `pass`
  only within the footprint, wakeup and CPU thresholds (80 MiB, 0.5 wakeups/s
  and 0.02 % CPU by default; `--native-layer-max-footprint-mib`,
  `--native-layer-max-wakeups`, `--native-layer-max-cpu-percent`), and
  otherwise `fail`, `incomplete`, `unavailable` or `malformed`. No missing
  sample is reconstructed.
- `--trace-input FILE...` reports echo trace capability as unavailable:
  Kettle emits no private echo trace yet.

### Paced printing and launch blink window

The four default workloads remain `startup,idle,flood-memory,vtebench`. Select
`output-memory` or `blink-window` explicitly. Both default to ten rounds, with
`--output-memory-rounds` and `--blink-rounds` overrides. These collectors use
an owned native observer at absolute 100 ms deadlines. It writes bounded JSONL
with query start/end times, cumulative counters, process start identity, and
timestamped focus/window checks. It never signals the target. The launch
helper owns and reaps the observer before releasing its target PID, including
when the target exits unexpectedly. Existing idle and flood observers are
unchanged.

Printing emits 80 numbered lines, at absolute deadlines 0 through 7900 ms,
then records completion at or after 8000 ms. Every line is `NN: The quick
brown fox jumps over the lazy dog 0123456789` followed by a newline, NN 01
through 80. The complete payload is byte-pinned. The grid, activation, target
window and first successful observer query must be ready before the output
barrier opens. The first query wholly at or after began+6 s supplies
`printing_mib` and the same query supplies descriptive lifetime
`printing_max_mib`. Its completion must precede done and be no later than
began+6.25 s. Known focus loss anywhere in the output interval invalidates the
result. No later sample substitutes for a designated query that lost focus.
Both focus checks must bracket the query, stay within 250 ms of the
corresponding query boundary, and advance beyond the preceding sample's focus
checks. All lines and the done marker are required; line completion lateness
over 250 ms or a schedule outside 8..8.25 s fails.

Blink observes a quiet payload with shipped cursor behavior. It changes no
cursor escape sequences or defaults. The interval is launch+2.5..+8.5 s;
readiness and activation must finish before the first boundary. It divides
cumulative CPU/wakeup deltas by the actual endpoint query span. Endpoint current
footprint and descriptive current interval median/peak remain separate from
lifetime maximum. Coverage must reach 80%, including endpoint coverage, with
no uncovered gap or query lateness over 250 ms. Every retained query must have
valid exact-window checks. Alternate `--blink-settle` or `--blink-window` values
are diagnostic and cannot count under this method.

`blink_activity` is `verified`, `disabled-default`, or `unproven`. Only verified
setup evidence permits active-blink comparisons. Use `--blink-disabled-default`
to name terminals whose shipped cursor does not blink; their quiet-window
numbers stay descriptive. Missing, malformed or mismatched validation leaves
the setup unproven. Unknown display identity cannot certify a setup.

Run `--blink-validate-only` in a separate owner measurement window, with
explicit bundles, `--no-build`, a fresh `--out-dir`, and these metadata flags:

- `--blink-cursor-rect x,y,width,height`, a cursor-only crop in window points
  determined in an excluded pilot, at most 256 points in each dimension.
- `--blink-shape NAME`, the shipped cursor shape.
- `--blink-timeout SECONDS`, the shipped timeout, or 0 for none.

The dedicated probe's `--blink-check` mode requires only Screen Recording. It
posts no keys, clicks or pointer motion, performs no block calibration, and
requests no grants. It uses the same verified bundle invocation through `open`,
preparation/use lock and private invocation lease as latency. The receipt is
verified before and after capture; lease loss cancels capture.
`--memory-sample-ms` accepts 50..1000 ms. The default is 100; overrides
change the method identity and are diagnostic. Idle and flood ignore this flag.

The probe bundle's grant attribution must pass the live preparation pilot
before freeze. The capture uses the launch helper's exact window and a 100 ms
cursor-area stream. It hashes complete pixels; idle stream notifications
confirm unchanged complete pixels. Partial/stopped frames never refresh them.
Evidence retains frame hashes, arrival/observation timestamps, native display
dimensions/refresh, crop, shape, timeout, and launch-origin boundaries.
Exactly two stable states and repeated transitions near both ends, with no
stopped interior interval, are required. This strict pixel rule can leave
noisy or antialiased captures unproven; inspect the pilot rather than relaxing
the rule after seeing results.

Pass the resulting JSON with `--blink-validation FILE` for a counted
invocation, using the same crop/shape/timeout flags. Binary bytes, sealed
location-independent configuration closure, display, interval and native
display identity must match. A validation certifies one build, so a Kettle A/B
repeats the flag once per side; each row takes the first named file that
verifies its own setup, and a row no file verifies stays unproven. A post-set
validation uses `--blink-validation-before FILE`, repeated the same way, to
retain each side's prior content hash. A named file that cannot be read stops
the invocation before any launch. Both validation artifacts and their linkage
must be inspected before publication.
Separate validation supports the unchanged setup, not continuous phase
observation in every counted round. Counted runs never capture pixels. No A/A,
gate or live pilot has been established by synthetic fixtures.

The printing and observer helpers prepare separately. The blink probe uses
the receipt-v2 verified preparation/use path. Both new workloads launch from
the canonical session directory through the sealed managed configuration
closure, with row checks before and after collection. Printing publication
remains an explicit owner choice.

Imported blink frames require integer observation and arrival timestamps,
nondecreasing arrivals and strictly increasing observations. An arrival must
precede its observation by at most 250 ms. Linkage IDs contain decimal digits;
linkage digests are null or 64 lowercase hexadecimal digits. Public evidence
projects only these validated fields. Trace read failures use logical errors;
trace paths and files remain in the private session directory.

### Cursor-exit latency

`--workloads latency-cursor` measures Kettle A/B with a visible blinking block
cursor at row 2, column 3. `--latency-payload cursor` maps selected `latency`
to this workload. Select `latency,latency-cursor` with the default block payload
to collect both once. Duplicate selection is refused. Cursor rounds rotate
only Kettle entries; floors, opaque variants and peers remain block-only.
The cursor row is diagnostic and unranked. Ranked latency keeps its hidden,
steady cursor and existing block bytes, classifier and timing guards.

The first six calibration flips stay hidden and steady. After accepting the
sixth after-image, the probe sends `ENABLE\n` through a private mode-0600 FIFO.
The cursor payload waits on standard input, which must be its session's
controlling terminal, because macOS `poll()` reports `POLLNVAL` for a
`/dev/tty` descriptor; reads and writes still use `/dev/tty`, so the bytes are
unchanged.
The payload enables the cursor without reading another key or consuming a
sequence, then atomically acknowledges `ENABLED <cursor_enabled_ns>\n` in
`CLOCK_UPTIME_RAW`. The handshake has a five-second limit inside the common
probe deadline. Early, missing, changed or duplicate acknowledgments fail.
The first stream key waits 2000 ms after that timestamp. Subsequent warmup and
measured keys use seeded uniform 2000..2400 ms gaps after stable completion.

`--cursor-rounds` defaults to 10, with 20 warmup and 100 measured keys per
round. `--rounds` also overrides cursor rounds. `--latency-gap-ms MIN:MAX` and
`--latency-first-gap-ms` override the selected latency methods. Cursor gaps
must be at least 1500 ms and at most 5000 ms; the first gap is bounded by
10000 ms. Block defaults remain 100..300 ms and zero initial delay. The common
budget includes setup, calibration, first delay, maximum gaps, censoring and
frame confirmation. Python waits 15 seconds past the probe deadline; the
launch helper has at least 60 seconds more than that deadline. Posting still
checks the invocation lease and deadline under its gate after native queries.
The cursor mode starts no typing-memory observer.

`--cursor-exit-logs` is legal only with cursor latency. It captures diagnostic
stderr under `warn,kettle::cursor_blink=info`, where a capable Kettle emits
`cursor_exit_v1` JSON records: one capability record, then one input or exit
record per key ([the analysis schema](../../docs/perf-standing-schema.md#cursor-input-and-exit-coverage)
has the sequence rules). An exit's time covers the complete exit render,
present, hide, transaction commit and flush; a renderer subphase or an
aggregate `ui_geometry` counter cannot stand in for it.

Missing capability on a legacy binary means unavailable timings. A capable
empty or partial stream fails, as do duplicate, excess, shifted, wrong-pane,
wrong-launch, torn and invalid-duration records. Warmup records stay raw but
only measured keys contribute to p50/p95/max. Summary and combine pool keys,
never per-round p95s. Any incomplete counted round leaves the pooled exit gate
unavailable. The cursor gate requires the cursor latency difference CI upper bound
at most +1 ms and complete measured total-frame p95 at most 4000 us. Legacy
unavailable exits cannot pass that gate. Cursor A/A uses its own namespace and
gap method; block A/A cannot supply its control.

Each cursor row, including returned error rows, links retained files by relative
basename and SHA-256 in `cursor_artifacts`. Raw artifacts retain the probe JSON,
binary keyblock log, launch identity,
cursor acknowledgment, private producer context and captured exit JSONL.
Cursor results carry `latency_payload`, gap settings, capability, expected,
stream and measured counts, raw exit records, microsecond percentiles and
`cursor_exit_valid`. The JSONL fixtures and fixed output fixtures under
`macos-standing/` document parser examples. Native integration and excluded
focus and calibration pilots must pass before measurement claims.

## Frozen shared control and publication

The full method is in [standing-method.md](standing-method.md). Finish the
measurement helpers, producer agreements, portable tests and excluded native
pilots before collecting a control. Record the final on-disk runtime hash,
verified probe bundle digest, config closures and owner decisions. Runtime
code includes the analysis and fill helpers. A parser fixture does not prove
that an application emits its optional capability.

`--combine DIR... --aa CONTROL --out-dir NEW` compares each metric's method
with one ordinary control. A campaign containing both latency modes can
calibrate a block-only standing or a cursor-only A/B. Counts and entry lists
may differ. Payload, clocks, sampler, relevant tool artifacts, baseline config
closure, machine, OS, display and fd limit must match. All declared control
pairs must be valid. Known A/A failures block publication; missing or
mismatched metrics report `A/A missing` individually. All-zero and unbounded
rate controls remain uncalibrated.

New frozen reports write `combined.json`, `combined.md`, `aa-coverage.json`
and `publication-values.json`. Historical schema-1/2 reports retain their
whole-file formatting, values and exclusions. They cannot feed the new
publication helper. Old schema-3 previews without the frozen evidence contract
also retain their reader behavior and cannot feed that helper.

The first eligible session on each of the first three standing dates, or two
A/B dates, supplies published values, so extra dates cannot improve a label or
change the published median. Latency publication needs complete key counts and
pools only measured keys; latency distributions and exit-frame percentiles
stay diagnostic. Enabling exit logging changes the method, so it cannot reuse
the ordinary cursor control. [Combine and gates](../../docs/perf-standing-schema.md#combine-and-gates)
has the row fields and gate dispatch.

Analysis, combine, publication, fill and factcheck all use the estimators and
intervals in [Statistics](#statistics).

The fill interface accepts `{{cell:ID|UNIT}}` tokens. It substitutes a cell's
single rounded display value and refuses unknown or duplicate IDs, wrong units
and unavailable required values. Both fill and factcheck rerun combine from
original sessions and the shared control. An edited JSON file cannot replace
a missing control. Factcheck compares the entire rendered document and runs
independent arithmetic for session estimates, typing sample selection and
pooled percentiles.

```sh
python3 scripts/perf/macos-standing-publication.py fill \
  --template TABLE.md --values COMBINED/publication-values.json \
  --sessions SESSION1 SESSION2 SESSION3 --aa CONTROL --document FILLED.md
python3 scripts/perf/macos-standing-publication.py factcheck \
  --template TABLE.md --values COMBINED/publication-values.json \
  --sessions SESSION1 SESSION2 SESSION3 --aa CONTROL --document FILLED.md
```

The [example template](macos-standing/publication-template.fixture) illustrates
A/B cells. The automated self-test creates its own template rather than reading
this example. A filled document still needs real data and independent
review; the pipeline makes no numerical product claim by itself.
