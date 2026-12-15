# Acceptance checks

Part of the [Testing overview](../TESTING.md). Native acceptance procedures that need a real desktop, a real client or a published artifact.

Record each run's source, artifact, OS and what did not run in the pull
request or release notes that rely on it. Run the matching automated tests
first; each section says what they leave to a native check.

## Standing measurements

The macOS standing harness, its freeze protocol and its publication tool are
described in [`scripts/perf/README.md`](../../scripts/perf/README.md) and
[`scripts/perf/standing-method.md`](../../scripts/perf/standing-method.md).
Only the owner starts the shared A/A control, in a scheduled measurement
window; never start it from CI or a default recipe. The portable self-tests
cannot establish permission grants, native timing or an A/A pass.

## Modal text fields

The shared modal editor's tests inject the IME toggle and native
cancellation; they do not run a native IME. On macOS and Linux, compose a
phrase in each modal field, click elsewhere, and keep composing: only the new
phrase may commit, at the clicked position. Also check the native IME
candidate window, pointer drag and clipboard in those fields.

## Video viewer

The [media viewer smoke](live-ui-smokes.md#run-a-helper-directly) drives the
viewer with native X11 input, but Xvfb without a window manager does not prove
fullscreen presentation. Check the following on native Linux and macOS desktops.

- Open a video card in a split. The poster fits inside 90% of its split
  without cropping, with the central Play affordance and the controls beneath
  the picture: compact white Play/Pause and display icons on a dark strip, a
  full-width thin timeline in the theme accent, and a seek handle on hover.
- Click Play/Pause and the picture, press K, drag across the timeline, and
  seek with Left/Right while paused. The first timestamp and the picture and
  control geometry must not move when playback starts.
- In narrow and scaled layouts, targets stay usable, time labels stay visible
  and the picture stays uncropped.
- Toggle T between the pane-sized and window-sized views. Enter fullscreen with
  F: the first Esc restores the window and leaves the viewer open, the second
  closes it. Repeat with the Close and Pin controls while fullscreen. Opening
  and closing a viewer in a window that was already fullscreen leaves it
  fullscreen.
- Check the accessible names and toggle states of both size controls, in
  English and Spanish. The original pane keeps focus, and player keys never
  reach its terminal.

## Update toasts

Native checks must keep the terminal grid, cursor and pending input across
presentation, dismissal and Details, including in a background window, a narrow
window, Spanish and reduced motion. Also verify download-lock isolation,
failed-receipt retry, recovery from delivery-lock contention, closing the
owning window, and persistent dismissal.

## macOS Dock reopen

Run two compiled CLI versions in one private bundle. Replace its installed
executable while the old terminal stays open, then reopen from the actual Dock.
Verify the new version and PID, repeat without adding windows, and run a
command in the old PTY. A metadata-only version fixture does not prove this.

## Native command correlation

Build the candidate and run this on a macOS or Linux desktop. The output folder
must be new:

```sh
python3 scripts/check-command-correlation.py --kettle ./target/debug/kettle \
  --output /tmp/kettle-command-correlation-evidence
```

The harness copies the candidate, uses private startup files and history, and
runs each installed Bash, Zsh, Fish and PowerShell inside isolated Kettle
windows. `--shell NAME` selects one leg; missing default legs are reported as
skipped. The Linux build job runs it under Xvfb and macOS runs it on its
native desktop. Windows coverage comes from `just shell-integration-check`,
not this harness.

Shell behavior the harness works around:

- Readline disables bracketed paste while queued Bash commands run, so
  admission waits up to five seconds through `busy` replies and the strict
  Bash multiline refusal. Other errors, and any executed command's failure or
  timeout, are never retried.
- Fish 4.2 and later ask for the cursor position between the command-end mark
  and the next prompt, and read an Escape typed before that question as
  Alt+Escape. The Fish Vi check types Escape only at the drawn prompt.
- Ubuntu's Bash 5.2.21 can crash on `set -o vi` before its first prompt, so the
  Bash Vi fixtures select Vi at startup.
- Fish 3.7 under `--no-config` has no hook to reset the active key map after
  Vi, so the fixture selects the `default` map explicitly.
- A Fish repaint can reuse the cached prompt without running `fish_prompt`, so
  the withdrawal fixture emits that event itself.
- Bash 3.2 has no `bind -X`; it runs the legacy fallback and strict-refusal
  checks and skips the binding re-scan.

Unpaced typeahead above the platform's input limit can drop commands even
without Kettle; correlation does not make arbitrary terminal input lossless.

## ccx entry script

The [entry-script recipe](../AGENT.md#wrapping-your-own-claude-or-codex-function)
was verified on Ubuntu 26.04.1 with ccx 2.6.26 and Claude Code 2.1.317, using a
private profile and Xvfb. That does not cover other ccx or Claude Code
versions, macOS, background sessions or every content type.

To repeat the no-model card matrix with matching binaries:

```sh
cargo build -p kettle
cargo build --profile media-worker -p kettle-media-worker
env -u WAYLAND_DISPLAY xvfb-run -a python3 scripts/check-agent-cards-smoke.py \
  --kettle ./target/debug/kettle \
  --worker ./target/media-worker/kettle-media-worker --out /new/private/results
```

Redirect both ccx state and HOME when testing it: redirecting only
`CLAUDE_CONFIG_DIR` does not isolate ccx's write-back to the user's default
Claude files. Use fixture agents for flag and fallback coverage. Run a real
account prompt only with explicit approval, keep existing acknowledgement
preferences in the temporary profile, and stop on login or trust dialogs. Keep
credentials and raw account transcripts out of evidence. Native ownership tests
must see the host's real UIDs; a user namespace that reports `/` as UID 65534 is
not a valid substitute.

## Paste dialog and menus

Native acceptance still needs clipboard, PRIMARY and PuTTY-style text paste,
mixed bracketed and raw broadcast recipients, each of the three dialog
buttons, and hover, click and arrow-key menu navigation at 800x600 in English
and Spanish. Check VoiceOver and AccessKit nesting, resize and DPI changes, and
`kettle ctl ui_geometry` parent-panel bounds against the painted panels. Whether
VoiceOver speaks a toggled menu item's state without the mark is a live check.
On macOS, an unlocked session is needed for menu-bar mouse and keyboard use,
System Settings Services shortcuts and the window list.

## Published packages

After publication, check the Ubuntu archive in an isolated prefix and desktop
session. Verify its published digest and installed version, then use
Super-key search to launch the installed entry with recording off and on. Off
must create no recording. On must write a valid v2 cast with the expected
output marker, ordered timestamps and no input events, as mode 0600 in a
mode-0700 directory. Uninstall only that prefix.

On macOS, copy the previously published notarized app to a private writable
folder and run that copy's own `kettle update --yes` against the production
feed. Require the new version and source, verify the terminal and worker
identity and bundle trust, then require a second update to report that it is
current. This is separate from the candidate archive swap in
`just macos-update-smoke`.
