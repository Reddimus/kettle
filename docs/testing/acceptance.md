# Acceptance and qualification records

Part of the [Testing overview](../TESTING.md). Dated acceptance runs, qualification scopes and the standing publication contract.

## Standing publication contract

The standing method has portable parser/statistical fixtures and separate
native measurement requirements. Use
[scripts/perf/standing-method.md](../../scripts/perf/standing-method.md) as the
complete freeze, control, pilot, and publication protocol.
Do not copy its owner invocation into an automatic gate.

Run the portable suite in the normal timezone and the date-boundary timezone:

```sh
just macos-standing-self-test
TZ=Pacific/Kiritimati just macos-standing-self-test
```

These tests cover result compatibility, statistical rules, identities, coverage,
publication extraction, method matching, and rejection of incomplete artifacts.
Schema compatibility checks use explicit unittest comparisons so optimization
cannot remove the assertions.
Synthetic fixture values are not measurement or acceptance evidence.

The publication tool is
`scripts/perf/macos-standing-publication.py`.
Its fill and factcheck modes both require original session directories and a
matching ordinary shared control. They regenerate the typed extraction before
using it. The template lives at
`scripts/perf/macos-standing/publication-template.fixture`.
There is no preview waiver for missing raw evidence.

The local report recipes do analysis rather than launch the ordinary control:

- `just macos-standing-control-report`: combines sessions against a supplied A/A
  control; provide the required control and session arguments from Justfile.
- `just macos-standing-observer-report`: analyzes stamp or observer equivalence;
  provide its input and output arguments.
- `just macos-standing-publication`: explicit fill/factcheck entry point;
  provide the publication tool's required arguments.

Before freeze, finish the harness changes, required repository gates, native
and portable CI, and independent review on the fixed candidate.
Keep path/mode/content identities and verify owned children are reaped.
Do not change runtime harness code during an open measurement set.

Only the owner starts the ordinary shared A/A in a scheduled measurement window.
Functional permissions, focus/visibility, before/after blink, timestamps,
observer cost, and real cursor-exit production need native pilots.
A parser fixture cannot establish TCC grants or native timing capability.

Cursor-exit tests validate identities, complete frames, calibration/warmup
handling, hashes, and pooled costs. Empty or missing native evidence cannot
become a pass merely because its parser accepts the format.
Keep the raw per-key evidence and the matching method identity.
Native exit publication remains diagnostic until producer perturbation is
independently validated under the standing protocol.

Do not start the owner control from CI or a default just recipe.
Do not claim calibrated performance, an A/A pass, or publication acceptance
from the portable self-test alone.

Linux X11 smoke helpers remove inherited `WAYLAND_DISPLAY` and `WAYLAND_SOCKET`
from their child environments. This keeps windows and input inside the selected
X11 display, including Xvfb launched from a Wayland desktop.

The media viewer smoke also exercises video with native X11 input: opening stays
paused, the padded 90% split viewer expands the picture without cropping, picture clicks and K toggle
playback, Left/Right seek while paused, and T switches to a padded Theater view without
changing terminal contents. A 1920x1080 fixture also plays to its last frame
without further input or control polling. The worker process-boundary test
`real_ffmpeg_plays_large_frames_to_the_end` exercises the same failure under
production resource limits with a real trusted FFmpeg. Small fixtures alone do
not catch automatic output-encoder threading exhausting the address space.
Native fullscreen transitions and restoration require
a desktop compositor and must be checked on each native platform; Xvfb without a
window manager does not prove fullscreen presentation. Renderer regressions also
check that short viewers retain a picture and portrait video retains seeking
and time by using the available letterbox width.

For native video acceptance, open a video card in a split and check that its
poster fits inside 90% of its owning split without cropping. Check the central
Play affordance and controls beneath the picture. Check the compact white
Play/Pause and display icons on their dark strip, the full-width thin timeline
in the theme accent, and the seek handle on hover. Click Play/Pause and the
picture, press K, then drag across the timeline's hit area and seek with
Left/Right while paused. Check narrow and scaled layouts: targets stay usable,
time labels stay visible, and the picture remains uncropped. GPU tests verify
that progress and timeline hover reuse prepared text. Pixel checks at 1x,
1.25x, and 2x verify the central Play's vertical alignment, optical offset,
and size; all bundled themes retain a visible accent. Check the initial
timestamp and unchanged picture/control geometry when playback starts. Tests with narrow layouts cross elapsed-time digit boundaries; larger text retains fixed
icon sizes, and an active silent preview shows Stop. Toggle T and check the
pane-sized and window-sized views. Enter fullscreen with F; the first Esc must
restore the window while leaving the viewer open, and the second must close
it. Repeat with the Close and Pin controls while fullscreen. Finally, open and
close a viewer in a window that was already fullscreen: it must leave that
window fullscreen. Check the accessible names and toggle states for both size
controls, including Spanish. Preserve the original pane focus and verify that
player keys do not reach its terminal.

Update-toast tests use injected clocks for foreground expiry and hover pauses
(a toast paused mid-fade is drawn whole and resumes with time to read it),
and private cache fixtures for concurrent claims, restart persistence, abandoned
claims, contention recovery and failed writes. An unreadable record must remain
byte-identical. Native checks must retain terminal grid, cursor and
pending input across presentation, dismissal and Details, including background,
narrow-window, Spanish and reduced-motion cases.
Also verify download-lock isolation, failed-receipt retry, automatic recovery
from delivery-lock contention, window-owner closure and persistent dismissal.
On X11, xdotool/xwininfo exercise manual re-docking and closing background
windows through the control API. Large-font warnings and hyphenated version
tokens are checked against the actual text shaper.
Short notices use a content-sized capsule; two-row notices retain inline
controls and longer notices stack them in a rounded card. Geometry tests cover
fractional scales, translated labels and large fonts. GPU checks verify clear
corners, text above the fill, focused-control fading, retained uploads and
complete removal. Pointer ownership, hover pauses and cursor feedback share
the rounded body's hit test; inset controls retain rectangular click targets.

The media-native runner also tests refused child termination: it must not report
cleanup until the recorded child is reaped. Optional audio fallback requires
that confirmation; otherwise playback opening fails and the parent stops the
worker group.

For macOS Dock reopen, run two compiled CLI versions in one private bundle.
Replace its installed executable while the old terminal stays open, then
reopen from the actual Dock. Verify the new version and PID, repeat without
adding windows, and run a command in the old PTY. A metadata-only version
fixture does not prove this behavior. Portable activation tests cover the
focus-or-open request, recording identity and default-launch compatibility.

The Linux window-app-ID smoke copies the selected binary to a private
`kettle-fork` executable, reads its native `WM_CLASS`, unlinks only that copy,
and creates another window in the same process. Both windows must retain
`kettle-fork`, rather than adopting Linux's ` (deleted)` executable suffix.
Control clients use the untouched input binary, and the fixture reaps its
process before removing its private configuration. Portable Rust tests cover
unavailable paths and a cached executable path surviving replacement. X11 and
Wayland receive the same startup identity through winit's shared name field;
the X11 test does not establish a native Wayland compositor observation.

### Shared modal editing and dismissal

`kettle-ui` tests exercise the shared editor on ASCII, combining marks, emoji
ZWJ sequences and CJK, then wire title, command, SSH, layout, theme and Settings
path state through the same editor accessors. They cover keyboard commands,
clipboard failure, selection replacement and mid-string IME projections. Native
macOS modifier tests apply every Option-as-Alt policy before word commands in
each modal field. Title and Settings path initialization tests reject oversized
ASCII and UTF-8 values and accept values at the byte cap. Pointer composition
tests model an AppKit phrase surviving winit's IME toggle and require explicit
native cancellation between disable and enable before caret movement. They reject
a queued old commit and accept fresh composition at the new caret. Run
`cargo test -j 2 --locked --offline -p kettle-ui review_pointer_cancels_platform_composition_before_moving_caret`
for this regression. These tests inject the toggle and native cancellation; they
do not run a native IME. For native verification, compose a phrase, click elsewhere
in each modal field, and continue composing; only the new phrase should commit at
the clicked position. The shared outside-press mutation sink is exercised for
every transient popup,
Settings capture and confirmation, including the context menu's right-click
exception. Native and control input both use this sink.

`kettle-render::text_field` tests load the bundled fonts without a GPU and
compare caret and selection placement with the shaped pointer stops, including
long scrolled inputs, grapheme clusters, CJK and RTL. Fitting RTL text must keep
all shaped clusters visible and retain its full selection width at every caret
boundary, including Home and stale logical scroll offsets. Localized prefix/hint slot
tests cover English and Spanish at narrow widths. Picker-header tests check the
full, shortened and Esc-only hint at exact and fractional width boundaries,
using the complete projected query even when it is scrolled. No picker fallback
ellipsizes the final action. UI tests pass the actual localized palette, theme,
layout and SSH hint strings through the renderer, preserving theme's Esc restore
action. Unsupported hint shapes retain whole-or-drop behavior. Settings value-slot tests compare
the editor's start with the fitted label and gap at terminal cell-width scales
0.5, 1 and 2, including narrow panels and wide labels. These unit checks do not
replace native IME candidate-window, pointer drag, clipboard and live-GPU checks
on macOS and Linux; record those separately when run.

### Independent FFmpeg stream progress

The native `kettle-media-native` FFmpeg tests include a real Matroska fixture
with a 1.6 s interior audio gap. The test holds video after 400 ms and requires
a post-gap PCM timestamp without consuming future pictures. The shared decoder
stalls at the two-second test deadline; independent contained helpers pass.
A separate short-audio fixture checks that a seek past its samples keeps a
supported status and returns clean audio EOF. A deterministic queued-video
regression verifies cancellation after the video helper has already ended;
it fails when helper EOF is mistaken for consumer EOF.
Other tests retain timestamp/sample continuity across seeks, delayed audio,
audio before video, and video progress after PCM cancellation. The fallback
stand-in records both attempted helper PIDs and verifies both are reaped before
the replacement video-only session is accepted. Metadata tests reject wrong
stream kinds, malformed headers, out-of-order timestamps and oversized packets.

Three short macOS probes of the interior-gap test observed at most two helpers.
The complete test invocations took 0.11--0.15 s and 0.04 s of reported user plus
system CPU. The largest sampled simultaneous helper RSS sum was about 29 MiB;
sampling can miss the true peak, and these small-fixture measurements do not
establish steady-state or large-video throughput. Production footprint limits
and the aggregate playback CPU allowance remain in force.

### Native command correlation

Build the candidate and run this on a macOS or Linux desktop. The output
folder must be new:

```sh
python3 scripts/check-command-correlation.py --kettle ./target/debug/kettle \
  --output /tmp/kettle-command-correlation-evidence
```

The harness uses private startup files and history paths, copies the candidate
binary, and exercises each available Bash, Zsh, Fish and PowerShell interpreter
inside isolated Kettle windows. It checks exit/status propagation, persistent
shell variables and positional arguments, eight earlier queued command lines,
stale and untagged completions, multiline input, synchronized-output capture,
Zsh Vi command mode, Fish Vi normal mode, read-only rejection, timeout recovery
and pane-closure errors. Bash Vi and Fish editor-hook withdrawal check
strict refusal before a side effect. Bash 3.2 checks legacy fallback and strict
refusal before the fixture side effect. Results and owned-process identities
remain in the evidence directory. `--shell NAME` selects an installed test leg;
unavailable default legs are explicitly skipped.

Readline disables bracketed paste while queued Bash commands execute. The
admission helper waits at most five seconds through busy responses and the
specific strict Bash multiline refusal, which writes no input. It records
all admission attempts. Other shells, single-line requests and unrelated
parameter errors are not retried; a permanently disabled paste mode still
fails. An executed command's failure or timeout is returned without retry.
Portable regressions cover these boundaries. A delayed native Bash prompt
provides a control for the transition before Readline enables paste again.

`run_command` returns at the command-end mark, before the shell draws its next
prompt, and Fish 4.2 and later ask for the cursor position in that gap. Fish
4.2 reads an Escape typed before the question together with the reply's ESC as
Alt+Escape, and inserts the rest of the reply as command-line text. The Fish
Vi check therefore types Escape only at the drawn prompt, where Fish has
re-enabled the Kitty keyboard protocol and Escape arrives as `CSI 27 u`. A
portable regression covers the wait.

The Linux build job runs it under Xvfb; macOS runs it on its native desktop.
Windows runs the PowerShell token, native-status, bounded-input and binding
ownership and post-installation binding-replacement fixtures through
`just shell-integration-check`, alongside portable
parser, controller and client tests. This Unix desktop harness does not claim
live Windows console coverage.

Raw unpaced typeahead above the platform input limit is a separate limit:
a direct macOS Zsh/PTY control dropped the target from a 48-line burst without
Kettle or tokens, while an eight-line control delivered all commands.
Correlation does not make arbitrary terminal input lossless. Keep that failed
stress evidence separate from correlation acceptance.

Characterization tests retain two legacy constraints: an activation claimed
before confirmation times out cannot be rolled back, and a JSON exit event
already blocked in the inherited stdout sink retains its original child code
after a late stop. These tests document the existing contracts; they do not
claim either race was fixed.

The synchronized-output regression previously returned exit status 1 with an
empty capture in Bash, Zsh and Fish. Correlated boundaries now share the
bounded DEC 2026 marker journal: portable tests cover byte-offset anchors,
explicit and forced flush, original marker times, cancellation and overflow.
The native probe also leaves synchronization active through command completion
and requires the command's text in its successful capture. A matching
completion wakes the semantic owner even when paint wakes are disabled;
stale or duplicate completions do not create that wake.

Command checks retry explicit `busy` refusals before input is written. A
supported shell waiting for its next prompt returns `busy` for both strict and
automatic submissions. Unsupported capability and other errors fail the check;
a timeout is never retried by this harness.

Fish's native recorder trace confirms its own `A;click_events=1` follows the
bundled integration's versioned A. The capability tracker preserves that
legacy duplicate while recognizing explicit `A;kettle=0` withdrawal, including
without an intervening C. Portable extractor/tracker tests cover every chunk
split and BEL/ST; the native Fish editor-hook regression fails with the old
stale capability. Bash Vi refusal fixtures select Vi at shell startup, preserve
stock key bindings and exit explicitly. Ubuntu Bash 5.2.21 can crash on `set -o vi`
before its first Readline prompt even without Kettle integration; startup
`-o vi` avoids that interpreter bug. The fixture does not delete a Readline
prefix during initialization. Fish stock-prefix checks compare bindings before
and after installation: Fish 3.7 uses `fish_clipboard_copy` where newer Vi
maps use `fish_vi_dec`. Bash 3.2 also runs the legacy fallback and strict-refusal checks.

Bash prompt revalidation accepts both `bind -X` display formats used by
Readline 5.2 and 5.3. Function and macro inventories are checked separately
from shell callbacks: an owner macro containing the same text as the callback
stays owned. The positive fixture installs the integration and revalidates it
across repeated prompts; it fails with the old colon-rejecting guard.

The re-scan fixture runs the Bash, Zsh and Fish prompt hooks three times with a
counter around the shell's binding command. Unchanged bindings must not be
installed again after the first prompt. An unrelated owner binding costs one
reinstall, after which prompts skip it again, and a reserved chord the owner
binds must bring `kettle=0` at the following prompt. Bash 3.2 has no `bind -X`
and skips it. Zsh also restores a deleted or replaced Kettle widget on the
next prompt, even when its key binding is unchanged.

The PowerShell prompt-handler fixture counts `Where-Object` calls and
key-handler reads through function proxies: one prompt reads the handlers
once, filters none through a pipeline, and publishes key masks 0 to 3 for the
four Tab and Shift+Tab ownership combinations.

The Bash widget fixture runs a `bind -x` key at the prompt and then a command,
and requires the one 133;C to come with the command. It starts the shell with
`READLINE_LINE` in its environment, as Bash exports it to a shell a widget
starts, and requires a 133;C for a command typed before any widget, the one
that still sees the inherited value. It needs Bash 4 or later,
whose Readline sets `READLINE_LINE` while a widget runs. On macOS the shipped
Bash 3.2 skips it and a newer Bash on `PATH` runs it.

The native Fish fixture explicitly selects the `default` map after returning
from Vi to Emacs. Fish 3.7 under `--no-config` has no variable-change hook to
reset the active map; leaving it in `insert` removes ordinary Enter handling.
The native failure path captures screen/state and a screenshot before closing
the fixture, preserving the original failure even if diagnostics fail.

The Fish withdrawal fixture explicitly emits `fish_prompt` after changing the
binding. A repaint alone can reuse the cached prompt without running that hook,
so it cannot establish a new integration capability. Capability reflects the
last hook announcement; it does not reserve future editor state. Native paired
runs use the same hook announcement and show old-build admission versus
new-build refusal before the fixture side effect. Disabled ZLE is separately
refused and covered by the native Zsh fixture.

Ownership fixtures also preserve longer owner sequences underneath reserved
chords in Bash, Zsh and Fish. All three previously advertised support for these
sequences; the guards now refuse correlation before installing any conflicting
binding. Fish inspects complete binding records, including prefix overlap and
mode changes, rather than querying only exact chords.

A native automatic-submission regression delays Fish's prompt hook by 200 ms
and queues eight earlier commands. The old path entered legacy fallback between
D and A and returned an earlier command's exit code 0 and output. The corrected
path refuses input while awaiting the next prompt, then returns only the target
command with exit code 1. Portable capability-state tests retain fresh legacy
fallback and versioned/legacy duplicate transitions. The Fish Vi fixture uses a
private 10 ms Escape delay, waits beyond it, and records the actual active map.

## Linux UI qualification

The manual `Linux UI qualification` workflow builds one release binary and
binds it to the exact source tree and live-UI helper hashes. Three fresh hosted
runner allocations download that same artifact. Each runs 100 repetitions of
all seven scenarios: search-history, text-presentation, split-exit-resize,
program-keys, color-scheme, steady-uploads, and window-app-id. The steady-uploads
scenario uses `--screenshots-only` under Xvfb.

Case artifact directories are resolved before invoking a scenario, so recorder
paths remain valid when a PTY starts in a different working directory. A native
relative-output regression covers the same command shape used by the workflow.

Each scenario starts fresh fixtures and records their PIDs, pre-cleanup state
and actual exit codes. Normal Unix teardown records the signals it sends while
the unreaped process-group leader is still alive. This distinguishes Linux's
normal SIGKILL after freezing the owned group from an unexpected kill. A
nonzero exit can qualify only with a matching live-root signal witness and no
pre-cleanup failure; crashes and unwitnessed signals still fail.
A failed case stops its allocation without retrying. At the deadline, cleanup
freezes and records the supervisor and its descendants through stable process
handles before killing those exact instances, including separate PTY sessions.
Linux child-subreaper containment also drains orphaned descendants after a
supervisor exits. Forced cleanup always fails qualification; its ownership and
closure receipt is retained. Transient inventory failures retry within an
eight-second deadline and remain in the failed receipt. Native regressions
exercise an unresponsive tree and an unrelated decoy that must survive. Case logs, screenshots,
receipts and every completed count are uploaded even when a job fails. The
collector rejects missing allocations, changed artifacts, failures, incomplete
rounds or fewer than 300 successes per scenario. A successful workflow is
qualification evidence for its recorded candidate, not automatic promotion of
any scenario. Preserve failures and restart after fixing their cause.

Dispatch against the final integrated candidate, then download and inspect the
`ui-qualification-result` and three shard artifacts. Promote passing scenarios
only in a separately reviewed change to their existing required Linux job.
Physical GPU and desktop-focus claims require their own native evidence.

[Qualification run 41314378019](https://github.com/Reddimus/kettle/actions/runs/41314378019)
passed all six scenarios 300 times each across three fresh allocations, using
one binary (`1bad2c889198707e03f2013bc91a1f59ce34462ee6e5e65fd6631cf9757f6579`)
and helper (`0017cdd9571ee366b35699b9337045e865b4f6e8a894b3da6bb0520c2d357ae9`).
All 1,800 case receipts passed with closed fixtures, no timeout and no forced
cleanup. The qualified source was `83900fc2`, tree `c2774768`, preserved by the
normal merge at `35a66745`. The earlier teardown-classification and relative
recorder-path failures remain recorded in runs 41308288788 and 41311723497;
none of their counts contributes to qualification. These six steps now gate
the existing required Linux build job. Steady-uploads retains screenshots-only
scope, and these Xvfb results do not establish physical-GPU or desktop-focus
coverage. These hashes identify that historical run, rather than qualifying
later changed helper bytes. A subsequent macOS native run exposed a pending
`CLD_STOPPED` event returned by `waitid` despite `WEXITED`; a stopped child is
not an exit. The exit probe now accepts only exited, killed or dumped events.
The native regression leaves the stop event unconsumed, and the qualification
supervisor fixtures run in both required Unix CI legs. Changed candidates need
fresh qualification receipts; counts are never inherited from an older helper. Native
steady-uploads also checks paced printing. Its measured command and output
repeat a completed warm-up exactly, after an alternate round has scrolled the
old completion marker away. A changed marker is not evidence of a warm glyph
cache. Each round records counters before any assertion; queue-write refusal
and the mapped-work minimum remain enforced. An earlier native run recorded two
texture writes with different warm-up and measured markers; three diagnostic
reruns passed, so that observation does not establish a persistent renderer bug.

The search-history probe waits for focused-match pixel rectangles as well as
match status and the expected visible row. Search may defer viewport highlights
to another frame after navigation; accepting its earlier status produced a
false failure despite a highlighted subsequent screenshot. Portable regressions
cover that transition and still require failure when rectangles never appear.
The qualification supervisor's native pilot exercises its cleanup path; it does
not count toward hosted Linux qualification.

The rounded-toast follow-up received a fresh qualification at
[run 41337919259](https://github.com/Reddimus/kettle/actions/runs/41337919259):
all six scenarios passed 300 times each across three fresh runner allocations.
All 1,800 individual receipts had closed fixtures, no timeout and no forced
cleanup. Source `532cf329`, tree `cf9956a8`, produced binary
`192e479e3643bd1721a2561f12f19930da3dd99b2337ec9e8e33509bc321b6ca`
with helper
`ecb567319447e7ca2a67ba4c46316e10d0e7d8b6003a24c1c24635e9e94a2fc8`.
The normal merge at `f765718c` preserved that exact tree. Earlier qualification
runs retain their recorded source and helper identities.

## Scaling diagnostic scope

[The 2026-11-01 scaling observations](../SCALING-2026-11-01.md) cover PTY, native
window and retained-history states. They retain failed admissions and startup
outliers and are explicitly excluded from calibrated performance standings.

## Configured-session and desktop acceptance, 2026-11-01

On native macOS, a configured AstroNvim/LazyVCS copy completed a five-minute,
60-cycle disposable-repository edit/write/scroll soak, followed by clean and
configured split checks. Codex CLI 0.166.0 and Claude Code 2.1.260 accepted a
synthetic image through native Command-V in ready composers. Both showed
`[Image #1]`, and Kettle displayed its image receipt and preview. No model
prompt was submitted.

In an isolated Ubuntu ARM64 GNOME Wayland desktop, real Super-key search
launched the installed desktop entry with recording off and on. Off produced
no recording. On displayed the recording indicator and wrote a valid v2 cast
containing the output marker, ordered timestamps and no input events. The
closed file was mode 0600 in a mode-0700 directory. The installed debug source
build was stripped only in its owned installer staging copy; allocated ELF
sections and entry point matched the frozen original. This is source-install
acceptance, not proof of the final published release package. All desktop and
recording fixtures closed.

Real Japanese Romaji IME checks committed `nihongo` as Japanese text exactly
once, moved the composition caret, cancelled a later composition and changed
focus between owned windows without committing into either receiver. These
were native composition events rather than injected Unicode. Enabled/current
input sources, clipboard, input-menu and dictation settings were restored.
A separate native search-field run committed `nihongo` as `日本語`, moved its
caret and selected `本`. A later converted composition was cancelled through
both IME stages without changing the committed query. The raw terminal
receiver remained empty until an intentional key after search closed. Input
sources, clipboard and the changed input-menu and dictation settings were
restored. Spoken search-result and caret feedback still needs its own
assistive-technology observation.

Native key events also exercised a fixture configured to send Backspace as
0x08. DEC mode 67 set sent 0x08, reset sent 0x7f, and DECSTR/RIS restored the
configured 0x08. Mode 66 changed keypad 1 between `ESC O q` and `1`. KAM
blocked terminal input and local echo while native New Tab and Close Tab
recovery remained usable. After unlocking, SRM reset echoed accepted input
once; SRM set delivered input without local echo. These receipts identify the
pre-toast application source; hosted CI and later renderer checks retain
their separate artifact identities.

The release-cut candidate requires separate appearance and update acceptance.

Actual macOS VoiceOver was also started. Its owned caption window displayed
`Copy version info` and menu-item contextual help while the isolated About
panel was focused. The accessibility tree labels that menu `About Kettle`.
The automatic spoken parent-panel name remains unverified: caption sequences
captured the item and help text, while VoiceOver's own accessibility-tree query
timed out. No audio recording or complete speech-output certification is
claimed. VoiceOver was turned off again, and input sources, clipboard and the
changed utility navigation state were restored.


The post-toast integrated macOS run passed seven available live scenarios,
including foreground idle and paced-printing upload checks. Invoking-process
native-event preflight denied access, so program-key ownership, native line
editing and the page-up stress run were skipped in that invocation. Keep these
skips distinct from the earlier native run and hosted Linux qualification.
Any later manual acceptance must identify its actual source and artifact.

After publication, validate Ubuntu desktop acceptance against the actual public
archive in an isolated prefix and desktop session. Verify its published digest
and installed version, then use Super-key search to launch the installed entry
with recording off and on. Off must create no recording. On must produce a
valid v2 cast with the expected output marker, ordered timestamps and no input
events; the file must be mode 0600 in a mode-0700 directory. Retain archive,
installed executable, launcher, recording and fixture-closure identities.
Uninstall only that prefix and close the owned desktop session. Source-install
and rehearsal observations remain separate from this publication check.


The signed main preflight for 5.8 used the universal 5.7.1 candidate from
[run 41343253350](https://github.com/Reddimus/kettle/actions/runs/41343253350)
at `f765718cfed0`. Its application, vendored, asset, packaging and verification
script sources are unchanged in the 5.8.0 version cut; workspace versions and
release documentation are separate metadata. The same signed bundle passed
modal-shortcut, native-titlebar, Dock-menu and update-toast smokes and six
composited appearance modes. Its system preferences were restored and all
seven owned appearance windows closed.

The manually launched debug run passed nine scenarios before page navigation
failed with an unfocused window. A signed main run passed its first two
scenarios, then its split-size shell probe received an unexpected leading `r`
and failed before measuring the resize; the remaining seven suite cases were
unrun in that invocation. Those interruptions and the separate native-access
skips remain diagnostic evidence. No terminal root-cause fix is claimed and
none of those partial counts contributes to hosted Linux qualification.

The `macos-signing` environment permits `main` and version tags. The branch
rehearsal [41355144293](https://github.com/Reddimus/kettle/actions/runs/41355144293)
passed release pretests, then macOS signing was rejected before a runner
started because the cut branch was outside that policy. The remaining jobs
were stopped and their evidence retained. Keep the protection policy intact:
use the main appearance preflight with unchanged application code for the
version/documentation cut, then run a nonpublishing signed rehearsal of the exact final 5.8.0 `main`
commit before creating its tag. That final gate before tagging requires all ten native
scenarios, 200 page-navigation pairs across ten fresh windows, the four window
and toast smokes, six composited appearance modes, restored preferences and
closed fixtures. Retain its exact source and package identities separately.

For macOS publication acceptance, copy the previously published notarized app
to a private writable folder and run that copy's own `kettle update --yes`
against the production signed feed. Require the new version and source, verify
the resulting terminal/worker identity and bundle trust, then require a second
update to report that it is current. Preserve the original app and your existing
installation. Record this separately from the candidate archive swap smoke.


Renderer dependency upgrades retain one exact Mermaid family and matching resvg/usvg
versions. The dependency contract rejects either half of a split SVG update.
SVG 0.49 inherits parent baselines in formatted spans; native text metric tests
compare that offset with the raw baseline shift. Filter-layer admission follows
the renderer's rotation/skew decomposition before measuring intermediate layers.

## ccx entry-script acceptance

The 2026-11-03 native acceptance ran on an Ubuntu 26.04.1 test host at
`4d0206a1c1e040e89a5c0b8bade02cc862c58ddd`, with its matching debug terminal
and media-worker build. It used private HOME and XDG state and isolated Xvfb
windows.

| Check | Observed result |
|---|---|
| Native `just gauntlet` | Passed, including ownership-dependent tests |
| Matching terminal/worker card smoke | Scoped cards passed; unscoped controls returned shelf with `not_launched` |
| Printed wrapper and entry forms | Twelve alias-preservation, parsing, argument and exit-status cases passed |
| Existing `codex()` function with fixture agent | One rendered card and the expected `CODEX_HOME`; the backup function returned shelf with `not_launched` |
| Installed ccx 2.6.26 with fixture agent | Five interactive cases passed through its separate PTY: fresh, `--session-id`, `--resume`, `--continue`, and `--continue --fork-session`; each card retired when its session ended |
| ccx non-session calls | `--version`, `auth status`, and `-p --no-session-persistence -- <prompt>` reached the plain fallback with their arguments |
| Real ccx and Claude Code 2.1.317 | A `kettle_show` call on a sample SVG was delivered as a card; one settled card and rendered colored pixels were captured |

The real-client result covers Claude Code 2.1.317 only. It does not establish
real-client acceptance for 2.1.318, other ccx versions, macOS, background
sessions, or every content type.

To repeat the no-model card matrix with matching binaries:

```sh
cargo build -p kettle
cargo build --profile media-worker -p kettle-media-worker
env -u WAYLAND_DISPLAY xvfb-run -a python3 scripts/check-agent-cards-smoke.py \
  --kettle ./target/debug/kettle \
  --worker ./target/media-worker/kettle-media-worker --out /new/private/results
```

See the [entry-script recipe](../AGENT.md#wrapping-your-own-claude-or-codex-function)
for ccx. Redirect both ccx state and HOME when testing it: redirecting only
`CLAUDE_CONFIG_DIR` does not isolate ccx's write-back to the user's default
Claude files. Use fixture agents for flag and fallback coverage. Run a real
account prompt only with explicit approval, preserve existing acknowledgement
preferences in the temporary profile, and stop on login or trust dialogs.
Keep credentials and raw account transcripts out of evidence; retain only the
matching tool receipt fields, card geometry, screenshot, source revision, and
owned-process cleanup result. Native ownership tests must see the host's real
UIDs; a user namespace that reports `/` as UID 65534 is not a valid substitute.

### Settings window regression coverage

`kettle-render` settings tests check proportional panel sizing, sidebar versus
single-pane placement at 1280x820, 800x600 and 560x600, nonoverlapping slots,
focused-row scrolling, pinned notes, category/search/chip hits and editor
rectangles. English, Spanish and pseudo-localized text must fit their clipped
slots. `kettle-ui` settings tests check label/description/config-key search,
Spanish accent folding, catalogue grouping, focus routing and disabled rows;
AccessKit tests cover row descriptions and the search text input. Every field
must have a short description in both catalogues, and `kettle-i18n` checks
schema and Spanish draft status coverage. These pure tests do not establish
live rendering or native screen-reader acceptance.

Pointer regression tests walk reachable categories from the initial selection,
and apply overflow-arrow clicks and wheel paging through `SettingsNav` in both
directions. Short-window tests cover the focused Settings editor and a picker
header plus its selected result at 120 pixels, including 24- and 46-pixel top
chrome for pickers. Accessibility action tests focus Search during chord
capture and then type into the query. Resize-chip tests cover Settings, all
four pickers, and a picker card without a query projection. The translated
layout test includes the pseudo-locale only with debug assertions, so its
English and Spanish cases also compile and run in release mode.

Run these checks offline with the local Cargo cache:

```sh
cargo test -j 2 --locked --offline -p kettle-ui -p kettle-render --lib settings_
cargo test -j 2 --locked --offline -p kettle-ui -p kettle-render --lib short_
cargo test -j 2 --locked --offline -p kettle-ui --lib accessibility_search_focus_cancels_capture
cargo test -j 2 --locked --offline -p kettle-render --release settings_slots_fit_english_spanish_and_measured_pseudo_text
cargo test -j 2 --locked --offline -p kettle-ui -p kettle-render --no-fail-fast
```

### macOS menu bar regression coverage

`cargo test -p kettle-ui macos_menu` runs the pure menu model on every platform:
English and Spanish structure, translated titles and separators, action mapping
(the Window menu's Rename Tab… and Move Tab to New Window among it, the move
rows off for a lone tab or `detachable-tabs = false`), Cmd-only hints following remaps and unbinds, and focused-window availability.
`cargo test -p kettle-ui menu_paste_availability` exercises writable local and
cross-window broadcast recipients, read-only focus, and group exclusions using
the same recipient selection as paste delivery.
Source guards check that AppKit only performs native application and Services equivalents,
leaving Kettle shortcuts on the original keyboard dispatch and terminal-writer
path, and that resume, focus/selection dispatch and config reload reconcile the
menu while retaining Services and Windows registration.
`automatic_window_tabbing_is_off_before_the_event_loop_exists` checks that
`run_with` turns AppKit's automatic window tabbing off once, before the event
loop is built, and `move_tab_rows_agree_with_the_wrapping_mux_at_every_position`
pins Move Tab Left / Right as enabled wherever `Mux::nudge_active_tab` moves the
tab, the first and last tab included, since the move wraps.
`help_menu_is_last_and_flagged_with_help_and_shortcuts` checks that Help is the
last menu, flagged for `setHelpMenu`, and holds Kettle Help and Keyboard
Shortcuts in English and Spanish. `menu_bar_follows_macos_conventions` checks
one full-screen item, on Control-Command-F unless the keymap owns it and titled
for the focused window's state; all four splits; the native Minimize, Zoom and
Bring All to Front; and English title case.
`native_window_items_route_through_kettle_in_both_menus` checks that full
screen, Minimize and Zoom keep AppKit's selectors but route through Kettle and
winit, in the visible menu and the key-equivalent menu alike, with Minimize and
Zoom off in full screen.
`cargo test -p kettle-ui --test macos_menu_native` runs the production menu subclass
on the process main thread on macOS. It dispatches synthetic AppKit key events
to native commands and a nested, registered Services menu, checks disabled
Services items, and verifies that enabled and disabled Kettle equivalents are
declined. It uses a process-local Services fixture without installing a Quick
Action; other platforms report this test as skipped. The harness-free executable
also honors a test-name substring filter.
Existing keyboard tests exercise program-ownership yielding and terminal
encoding. These checks do not establish physical keyboard delivery or live
Quick Action invocation; an unlocked macOS session is needed for mouse,
keyboard, System Settings Services shortcuts and window list acceptance.

The command palette's ranking runs on every platform with
`cargo test -p kettle-config --lib -- fuzzy palette`:
`score_rates_the_best_alignment_not_the_first`,
`strong_alignments_start_words_and_run_contiguously` and
`long_inputs_fall_back_to_the_first_match` pin the best-alignment scorer and
its bounded fallback, `weak_matches_drop_out_when_a_strong_one_exists` the
weak-match cutoff, and `highlights_follow_the_ranking_alignment` the marked
characters. `split_ranks_bound_directions_first` pins `split` in English and
`dividir` in Spanish (bound directions, then Split automatically, before the
unbound ones), `descriptions_match_only_after_labels` the description search,
and `spoken_label_names_each_key_in_words` the spoken shortcut. In
`kettle-render`, `palette_description_is_whole_or_hidden` holds a description
two columns after its label and clear of the hint, or hidden; `kettle-ui`'s
`every_description_fits_the_default_palette` shows every description whole at
1280x820 in English, Spanish and the pseudo-locale with either hint notation
at both default fonts (cells measured from the bundled font with
`kettle_render::bundled_cell_size`), `palette_options_describe_shortcut_then_description`
pins what screen readers hear and `palette_options_report_their_place_among_all_results`
the set size and position. `the_restate_rule_catches_paraphrase` and
`common_queries_rank_shortcut_commands_first` pin the description rule and
ranking beyond `split`. Headings: `groups_are_contiguous_in_order_and_lead_with_the_common_commands`
(kettle-config), `heading_rows_get_a_divider_above_and_are_not_options`
(kettle-render), and in `kettle-ui`
`empty_palette_starts_with_tabs_then_splits_and_a_query_has_no_headings` and
`selection_and_accessibility_skip_the_headings`.
`palette_card_is_sized_in_points_and_other_pickers_keep_pixels` and
`the_open_palette_is_sized_in_points_at_2x` hold the palette's card and header
at 720 points (1440 pixels) at 2x, with descriptions in view, and the other
pickers at their pixel limits. For picker geometry, `kettle-ui`'s
`palette_shows_twelve_rows_at_1280x820`,
`overflowing_picker_rows_start_at_the_header_and_fill_the_panel` and
`picker_rows_and_wheel_scroll_all_four_modal_projections` hold painted rows,
hit testing and accessibility to one layout, and `kettle-render`'s
`picker_scroll_thumb_stays_in_the_right_gap_and_tracks_the_offset` and
`picker_scroll_thumb_is_drawn_last_at_three_to_one` pin the scrollbar thumb.
`bound_only_palette_lists_every_bound_command_with_its_shortcut` and
`enter_in_the_shortcut_list_runs_the_selected_bound_row` cover the Keyboard
Shortcuts list, and `the_shortcut_list_shows_its_placeholder_in_a_standard_window`
its placeholder in a standard window's header in both languages; `kettle-render`'s
`an_empty_picker_header_gives_its_hint_up_before_its_placeholder` holds the rule
that the key hint gives way to an empty query's placeholder.
`picker_key_hint_slot_is_secondary_text` pins the header key
hint's colour without a GPU; `a_picker_header_paints_its_key_hint_as_secondary_text`
and `an_empty_picker_query_paints_its_placeholder` check the frame and print
`PICKER_HEADER_GPU_SKIP` when no GPU adapter exists.

### Paste protection and compact context menus

`cargo test -p kettle-config paste_protection` exercises every C0 byte and the
three config policies; `cargo test -p kettle-ui paste` checks paste preview,
flattening and ESC neutralization, the C1 markers and each signal byte the
encoder drops, the dialog's reason sentences, findings rows, preview anchoring
on a late end marker, access keys (the typed letter only; none on macOS),
focus order with the Settings link, `y` under `vim-menu-nav`, an answer given
after a pane leaves bracketed paste (`text_paste_dispatch`, with a real pane
whose mode is switched and whose input is captured), and the AccessKit tree
against the layout. Keys are tested through `confirm_key_outcome` with
real `Key` values, and what a key sends through a pane with captured input;
`ui_geometry` privacy is tested by serialising a dialog whose every text
field holds a canary. What a stop does to the window is `answer_confirm_stop`
and what an answered paste does is `text_paste_dispatch`; both are tested
directly. One source-order guard remains where no seam reaches `App`: the
paste entry points.
`every_paste_button_projects_its_own_flag_and_sends_its_own_text` is the
detector for an AArch64 code-generation fault in rustc stable 1.99.1 and
1.100.0, and nightly 1.102.0 (LLVM 23), at `opt-level = 1` (see
`ConfirmButton::destructive`); it only detects on arm64 hosts.
`cargo test -p kettle-render confirm` covers the row and stack arrangements
at several widths and scales, the pinned policy line,
the height cap, chips, access-key underlines and token contrast in every
theme; one of its tests shapes text with the system fonts. `cargo test -p
kettle-ui osc52` covers notices that name the program. `cargo test -p kettle-ui context_menu` and
`cargo test -p kettle-render menu` cover menu grouping, nested accessibility,
shared geometry, panel flipping and clipping ancestor text under submenus.
`cargo test -p kettle-ui menu_text_tests` builds the real Read only row and
Preferences submenu, projects them, and checks that check boxes and radios
reach AccessKit with their state while the painted labels keep their marks,
in the open panel and in a parent panel; the name is unmarked except on
macOS, where it keeps the mark. `cargo test -p kettle-ui
a_toggle_row_keeps_its_marker` checks both namings on any host.
Whether VoiceOver speaks a toggled menu item's state without the mark is
still a live check on macOS.
Native acceptance still needs clipboard, PRIMARY and PuTTY-style text paste,
mixed bracketed/raw broadcast recipients, each of the three dialog buttons,
and hover/click/arrow-key menu navigation at 800x600 in English and Spanish.
Check VoiceOver/AccessKit nesting, resize/DPI changes, and `kettle ctl
ui_geometry` parent-panel bounds against the painted panels. No headless unit
test substitutes for that rendering and assistive-technology pass.

### First-launch shell integration

`cargo test -p kettle-ui shell_integration` exercises the checked private
startup files with native modern Bash, Zsh and Fish when installed.
It checks competing startup variants, compiled-only Zsh startup, earlier Fish
`conf.d/00-env.fish` changes, and one-time loading before child shells. The Bash
`ENV` tests check login state, logout processing, profile selection, suppression
flags, custom rcfiles, restored `ENV`, disabled POSIX/`inherit_errexit` modes and
startup declaration scope. On macOS, native system Bash 3.2 tests verify the
untouched fallback with both default and explicit login launches; a separately
installed modern Bash exercises automatic injection. Missing native interpreters
are reported as skips. `owned_dir::tests::recent_variants_` checks the 24-hour
mtime boundary, reuse refresh and the four-expired-variant cap.
`cargo test -p kettle-core automatic_tests` checks launch construction and the
macOS fallback without a PTY. Command outcome tests cover duplicate and
unknown statuses, bounded retention and shared DPI-aware scrollbar rectangles;
`repeated_output_starts_are_one_command` checks the reader's actual OSC path.
Accessibility tests check English/Spanish exit-code descriptions against that
geometry. Native UI/GPU acceptance still requires rendered ticks on each OS;
headless source and geometry checks do not establish visual acceptance.

`kettle-render`'s `scrollbar_tests` pin the pane scrollbar.
`scrollbar_colours_meet_their_floors_on_every_bundled_theme` sweeps every
bundled theme in both blend modes, solid and translucent: the rest thumb 3:1
against the background and 2:1 against its channel, the active thumb 4.5:1
and 3:1 against its channel, the channel 1.5:1 and at rest at most 1.6:1, and
no translucent layer over 90% cover.
`command_ticks_stand_out_on_the_channel_and_the_thumb_on_every_bundled_theme`
holds ticks, solid and translucent, to 3:1 against the channel and the
background, or against the thumb where they cross it, and
`ticks_split_at_the_thumb_edges` cuts a tick at the thumb's edges. The
geometry tests cover the scrolled-back width and full-height channel, the
rest channel only with history, `always`'s steady width, the 40 logical px
thumb at 1x and 2x, the edge-touching hit strip, the jump button's clearance
at widths 2-40, when the bar paints solid, and, in
`narrow_and_short_panes_keep_the_bar_inside` and `an_empty_pane_draws_no_bar`,
panes narrower or shorter than the bar at 1x and 2x.
`headless_tests::a_pane_with_history_paints_its_thumb_channel_and_ticks`
samples the thumb, channel and ticks on the channel and on the thumb in
rendered frames, at rest and scrolled back, on TokyoNight Night and Kettle
Day at 1x and 2x, solid and translucent, away from any glyph. Linux UI state
captures whose panes have history, such as the narrow `search-matches`,
`search-nomatch` and `splits` states, show the rest channel.
`kettle-ui`'s `scrollbar_tests` check that the pointer grabs the thumb the
renderer draws and that the AccessKit ScrollBar bounds are its painted
channel.

Chrome state regression coverage includes the auto tab default, exit-policy
status matrix, replay of original launch environment and cwd in the same pane,
source-located config diagnostics and notice limits, persistent-notice hit
geometry, and tab-list titles, selection and controls on both strip axes.
These unit and PTY tests do not establish live rendering or screen-reader
acceptance; native UI checks remain required on each platform.
