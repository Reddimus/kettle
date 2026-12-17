# Manual / interactive checks

Part of the [Testing overview](../TESTING.md). Checks that still need a person at a real desktop.

Use these for behavior that fixtures or synthetic input cannot establish.
Run the relevant automated smoke first; do not repeat its scripted steps here.
Use the exact release bundle for release acceptance.
Record the OS, display backend, GPU, renderer mode, scale, and application build.
Keep failures and skipped areas with the evidence.

## Native macOS page-up qualification

Run the bounded reproduction against an identified binary:

```sh
launchctl asuser "$(id -u)" python3 scripts/check-pageup-stress.py \
  --kettle /path/to/kettle.app/Contents/MacOS/kettle --out-dir /private/tmp/pageup-run
```

The default is ten fresh windows and 200 page-up/down pairs: 100 control
actions, 50 keybinding dispatches and 50 native Shift+Page Up/Down pairs.
Each window must first contain 1,600 confirmed output lines; an echoed shell
command is not readiness. Every up must enter scrollback and every down must
restore offset zero. The fixture uses `/bin/sh` without user startup files.
Keep the desktop unlocked and allow the owned window to take focus. Native
input is refused if that window cannot be identified as frontmost.

The new output directory retains executable/script hashes, build version,
OS, process identities, before/after JSON, visible PNGs, load and failure
evidence. `--windows` accepts 1 through 30. The portable negative controls run
in `just script-fixture-self-test`. Passing this bounded check is not a
root-cause explanation for earlier unidentified intermittent failures.

## Terminal applications and physical input

- [ ] Use your actual editor, pager, multiplexer, and agent TUI with its normal
  configuration. Check repaint, mouse use, icons, truecolor, and undercurl.
- [ ] Try physical Enter and modified Enter, word/line deletion, selection,
  paste, and held keys. Confirm modal dismissal does not leak a repeat.
- [ ] Check real client focus and theme changes. Synthetic recorders cannot
  prove that a third-party client interprets the reports correctly.
- [ ] Use an installed terminal conformance tool for VT screens that matter
  to the change. Record the tool and failing screen, not just "VT checked."

## Selection, search, and clipboard ownership

- [ ] Drag beyond each pane edge with the physical pointer. Check autoscroll
  speed, reverse direction, release outside the pane, and exact copied text.
- [ ] Inspect search highlights in long scrollback, soft-wrapped text, wide
  characters, and a narrow window. Check the physical shortcuts you use.
- [ ] Paste through the native menu, keyboard, and primary/middle-click routes
  available on the host. Check interoperability with another desktop app.
- [ ] Check desktop clipboard lifetime after the source application exits.
  A control-plane paste does not establish native clipboard ownership.

## Images, cards, and video

- [ ] Display real Sixel, Kitty, and iTerm2 images in split panes. Scroll,
  resize, change scale, and cross screen modes; inspect clipping at every edge.
- [ ] Put pane titlebars at both top and bottom. Images must stay out of
  padding, titlebars, sibling panes, and window chrome.
- [ ] Use the supported installed clients for inline cards and attachment
  receipts. Check pending, ready, unavailable, compact, and hover states.
- [ ] On Linux, check launch-scoped cards on the actual GNOME Wayland desktop.
  The simulated agent fixture does not prove official-client acceptance.
- [ ] Run `kettle show --inline` on a PNG, an SVG and a Mermaid file and click
  each card. Then pipe it (`| cat`), run it as a background job and in a pane
  too narrow for a card: each must put the item on the shelf and say why.
- [ ] Play and seek video through the shipped worker. Listen for audio, check
  pause/resume, output-device changes, and recovery after a device disappears.
- [ ] Page through a long PDF with `‹` `›`, Page Up/Down and Home/End, then open
  it outside Kettle: Preview on macOS, Papers or Evince on GNOME. The ignored
  `preview_opens_a_marked_copy_live` and `papers_opens_a_copy_live` tests in
  `kettle-ui` open a one-page PDF copy for you to look at.
- [ ] Show a file Kettle does not draw, such as a `.docx` or an MP3, and use
  Show in Finder (macOS) or Show in Folder (GNOME) from its card's menu and the
  viewer's `↗`. The file manager must open its folder with that file selected.
- [ ] Show an iPhone HEIC photo, which is a grid of tiles, and an AVIF: on
  macOS, and on Linux with ffmpeg 8.1 or later. Older ffmpeg releases
  show a file card for the grid. Untiled stills need ffmpeg 7.1 or later.

## Window system and appearance

- [ ] Move between monitors and scales. Inspect text, cursor, split borders,
  titlebars, menus, and the first content row after resize or fullscreen.
- [ ] Check real minimize/restore, occlusion, window close, and focus changes.
  Verify other OS windows survive and keep working.
- [ ] On Linux, run `cargo run --release -p kettle-render --example
  cpu_present_live` on Wayland, then with `WAYLAND_DISPLAY` unset on X11, and
  with `--softbuffer` for the Wayland fallback. It checks every frame of the
  CPU presenter against a reference, resizes, switches between opaque and
  translucent frames, floods presents, and samples PSS with two, one and no
  buffers. It prints `CPU_PRESENT_RESULT` and exits 1 on any failure.
  `--maximize` skips the resizes and measures at the maximized size.
- [ ] Drag and tear off tabs with the native pointer, redock them, and cancel
  a gesture. Control-plane movement alone does not test that gesture.
- [ ] On macOS, inspect decorated and borderless windows with blur on/off,
  then toggle Reduce Transparency. Check corners, seam, traffic lights,
  caption, and drag region by sight.
- [ ] Inspect Finder and Dock icons from the exact packaged app.
  Compilation or an offscreen icon image is not installed appearance proof.

Use [APPEARANCE-GATE.md](../APPEARANCE-GATE.md) for the release capture contract.
Keep matching-commit icon artifacts when the local Xcode version cannot compile
release assets. Borrowed CI assets do not count as local compilation.

## Shell integration and completion

- [ ] Use your configured shell with the shipped snippet from
  [SHELL-INTEGRATION.md](../SHELL-INTEGRATION.md). Check cwd and prompt navigation.
- [ ] Exercise your plugins, custom bindings, Vi mode, Unicode candidates,
  directory completion, cycling, dismissal, and redraw with a long command.
- [ ] Confirm completion neither opens a competing pager nor changes a custom
  binding unexpectedly. Native fixture success covers only its supplied setup.

## Unix suspend/resume compatibility

`just job-control-smoke` covers offline suspend/resume fixtures.
Use the real client only when checking actual client behavior.
Choose its installed executable explicitly:

```sh
python3 scripts/check-job-control-smoke.py --kettle ./target/release/kettle --codex /absolute/path/to/codex --shell zsh --configured-shell --cycles 100
```

`/absolute/path/to/codex` is a placeholder for your installed executable.
The opt-in check uses local client configuration and authentication.
It starts an idle session and submits no model prompt.
After the suspend/resume cycles it sends the client's `/quit` command and
verifies shell editing again; Ctrl+C can clear an idle composer without exiting.
A trust or login dialog fails readiness; the harness does not approve it.
Use a trusted working directory and inspect failure text before sharing it.

- [ ] Type and edit before launch, while suspended, after background/foreground
  transitions, and after exit. Include the main and alternate screens.
- [ ] Check your real shell/editor combination and split layout. Preserve
  binary versions and launch settings when assigning a fault to Kettle/client.

The harness uses PTY/control input rather than physical keyboard events.
Check physical chords separately when native event routing is the suspected
failure. Unix job control has no equivalent Windows acceptance leg.

## Automation surfaces and real integrations

- [ ] Connect the actual agent/MCP client and check permissions, refusal text,
  disconnect/reconnect, and the UI result of its requested operation.
- [ ] Inspect redaction and user-facing receipts before publishing evidence.
  A passing MCP self-test does not prove the host client's configuration.
- [ ] Check real SSH/tmux nesting and local versus remote path opening in a
  disposable session. The fixture cannot model every remote desktop policy.
- [ ] Check the SSH launcher's `~/.ssh/config` import with a scratch `HOME`
  only, never your own: create `$HOME/.ssh` at `0700` and a `0600` `config`
  with two `Host` lines, then start Kettle with that `HOME` and press
  `Ctrl+Shift+S`. Both aliases show `from ~/.ssh/config`; typing a third name
  offers **Connect to "…"**; `-oX` shows the refusal row. Repeat with
  `ssh-config-hosts = false` (no aliases) and on Windows with `USERPROFILE`.
  Run VoiceOver on macOS and Orca on Linux against the same fixture. Keep personal
  SSH aliases out of screenshots and test artifacts.
- [ ] Check Save and Remove with the same scratch `HOME` and a scratch
  `--config` file. Type `me@db.example.com`, press Down to the Save row and
  Enter: the name editor suggests `db.example.com`; Enter adds the
  `ssh-host` line and reopens the launcher on it with `Saved "…"` announced.
  Save a new target under the same name and confirm the Replace question
  starts on Cancel. Type the name exactly, press Down to Remove and confirm:
  the line goes and `~/.ssh/config` is unchanged. Check that the wheel, Up
  from the first row and a hover never select either action row, and that a
  host added to the file by hand before the reload makes Save refuse.

See [AGENT.md](../AGENT.md) for the control and agent surfaces.
Keep large request/response examples there rather than duplicating them here.

## Responsiveness and release packages

- [ ] During sustained output, resize, select, switch tabs, type, and close a
  pane. Check perceived responsiveness and cleanup on the real desktop.
- [ ] Test installed Ubuntu and macOS release packages with the relevant
  manual areas above. Record the actual package identity.
- [ ] Check post-update launch, native signing, desktop integration, and
  uninstall on the target host when those paths changed.

Use [PERFORMANCE.md](../PERFORMANCE.md) for measurement tools and limitations.
Do not infer a latency or memory improvement from a responsive-looking demo.
See [PERFORMANCE.md](../PERFORMANCE.md) for the standing benchmark publication
gates.
