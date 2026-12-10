# macOS appearance gate

[`RELEASING.md`](RELEASING.md#macos-appearance-gate) requires a native run
before the release-cut pull request merges and lists the window and icon
checks. Unit and image tests can prove the material policy; they cannot prove
what AppKit actually draws. This page adds the titlebar-style checks, how to
drive the run, and what automated capture cannot reach.

Record each run in the release-cut pull request, including the checks that did
not run and why.

## Titlebar styles

Check both `macos-titlebar-style = tabs` (the default) and `native`. For tabs
in the titlebar, also check: light/dark and custom chrome backgrounds,
traffic-light clearance, a one-tab window whose centered tab sits between
symmetric end reserves and split drag lanes with `tab-bar = auto` (dragging and
double-clicking that tab act on the window), several tabs centered and
splitting their lane evenly, an overflowing strip scrolling between `‹ ›` with
the side drag lanes kept, the held widths after closing tabs with the pointer,
resize, fullscreen, empty-space dragging and the system double-click
preference, then tab reorder, tear-off and re-dock.

## Running it

Use the release-cut universal `.app`. The smokes below build
`target/release/kettle`; to check the candidate itself, run their scripts with
`--kettle` pointing at its binary.

- `just native-titlebar-smoke` starts a light theme under system Dark and
  checks the caption stays clear of the traffic lights at startup, after a
  resize and under the pointer. It also round-trips native, startup and
  borderless fullscreen.
- `just dock-menu-smoke` and `just modal-shortcuts-smoke` drive the Dock menu
  and modal shortcuts through the window server.
- `kettle ctl screenshot` and the `ui_geometry` control action give renderer
  frames and exact surface and content rectangles before and after resize and
  fullscreen. Renderer frames are not composited desktop captures.
- `just macos-update-smoke` is the [update gate](RELEASING.md#macos-update-gate).

For composited captures:

- Grant Screen Recording to the capturing process. Without it `screencapture`
  fails with `could not create image from display`.
- Raise and focus the window before capturing. A window that is not key shows
  neither its content nor its theme-matched caption, and macOS will not enter
  native fullscreen for an inactive app. A locked console never lets a window
  become key, so nothing captured from it counts.
- `screencapture -l<windowid>` reads only Kettle's own layer, so blur on and
  blur off give identical bytes. To judge blur, put an opaque Kettle window
  full of saturated text behind the candidate and take a composited capture.
- Measure the light-startup caption through the accessibility API: the title
  element must start to the right of the last traffic light.
- For Reduce Transparency, sample the mean color of a fixed terminal crop
  before, during and after the toggle. It must change without a relaunch and
  return to the original value.
- If another Kettle is running, select the candidate by bundle and process
  identity. `dock-menu-smoke` refuses to run beside another instance.
- Restore every system setting you change: appearance, Reduce Transparency,
  Dock magnification and auto-hide.

## Known limits

- **Dock icon pixels.** The Dock is filtered out of automation captures at the
  allowlist level, and app-window captures omit it. The Dock menu is reachable
  through accessibility, which `dock-menu-smoke` uses. Check the running and
  closed-but-pinned icons by eye, and render the bundle's 256 px `Assets.car`
  and `AppIcon.icns` to check their geometry.
- **Dock magnification** renders only under the pointer.
- **The app switcher** stays up only while Cmd-Tab is held, so app-scoped
  automation cannot capture it.
- **Reduce Transparency.** TCC refuses
  `defaults write com.apple.universalaccess`; toggle it in System Settings.
  Portable policy unit tests cover the state, not the live change.
- **Automation permission.** Smokes that drive System Events fail with -1743
  until the host grants it.
- **`icns-smoke`** needs Xcode 26.x. On a host without it, the macOS 26 CI icon
  job covers icon compilation.
- **Intel.** Rosetta does not stand in for physical Intel hardware.
