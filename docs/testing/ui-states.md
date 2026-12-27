# UI states

Part of the [Testing overview](../TESTING.md). Golden-image captures of Kettle's own UI, the private Linux runner, and macOS geometry checks.

`just ui-states` captures Kettle's own UI states as PNGs: the default window,
the command palette (empty, with a query, with no match), Settings, Search
(matches and no match), three tabs, splits and the theme picker. Each state
starts a fresh Kettle with a private HOME and XDG directories and
`record = false`, reaches the state through `kettle ctl` (actions and UI
keys), and captures it with `kettle ctl screenshot`, which renders the
window's own frame without the desktop or other windows. Each fixture uses
its baseline accent color so the launch directory cannot change it. Add
`--languages en,es`, `--themes dark,light` and `--sizes default,narrow` for
the full matrix; files are named `state.language.theme.size.png` under
`target/ui-states`.

`--compare DIR` checks each capture against the PNG of the same name in
`DIR`: a pixel differs when a channel moves by more than
`--channel-tolerance` (24), and a state fails when more than `--max-changed`
percent (0.5) of its pixels differ or its size changed. A missing baseline is
reported, never created. [UI baselines](../TESTING.md#ui-baselines) says how to
update the committed Linux baselines.

The resolved `--out` and `--compare` directories must be disjoint: equal,
nested and symlink-aliased paths are refused before any output is deleted, so
`--compare target/ui-states` fails against the default output. The final
component of `--out` must not be a symlink.

`just ui-states-self-test` runs headless tests of the capture
script, the geometry assertions and the private Linux runner's process
handling. It runs in `gauntlet` and the CI matrix without starting Kettle or
Weston. Only the pixel comparison test requires Pillow.

## macOS geometry

On macOS CI, `--geometry-only --geometry-height 640` runs every state in
English and Spanish, dark and light, at 1280x640 and 640x640, and saves
`*.geometry.json` and `ui-states.json` under `target/ui-state-geometry`. It
asserts the surface size at any backing scale and the layout each state
should have: in-bounds content and terminal rectangles, panes and split
separation, tabs and titlebar clearance, the expected modal and picker rows,
Settings rows and chips, and the Search controls and match state. Failures
return nonzero and keep the offending JSON. It needs a native graphical session
and a built Kettle, but captures no PNGs and cannot use `--compare`.

## Private Linux runner

Linux CI calls `scripts/run-ui-states-wayland.py` for the 80-state matrix. To
run it on a prepared Linux host with a built Kettle:

```sh
python3 scripts/run-ui-states-wayland.py --kettle ./target/release/kettle \
  --out target/ui-states --diagnostics target/ui-wayland-environment
```

It starts a private headless Weston (GL renderer, 1600x1000, scale 1) and a
private D-Bus daemon, removes inherited desktop, shell, agent and Kettle
configuration, and gives each fixture private HOME, XDG and runtime
directories. No global desktop input or socket is used.

The baselines depend on the environment, so the runner checks it rather than
trusting requests:

- Fontconfig sees only `assets/fonts`; the runner checks `fc-list` against the
  repository fonts and records their hashes.
- GLVND is restricted to Mesa, and Weston's log must show headless
  GL/llvmpipe.
- Kettle runs with `renderer = auto`, and its log must show the CPU renderer
  and `wl_shm` presenter before and after the screenshots.

A different renderer, presenter or font fallback fails the run. Keep baselines
from different compositor and font environments separate.

Startup defaults to 20 seconds (`--startup-timeout`, at most 60) and the
whole matrix to 900 seconds (`--run-timeout`). The runner signals only
processes whose identity it has verified, reaps every child it adopts, and
fails the run if cleanup cannot finish. The `ui-states-*` CI artifact keeps
the captures and `ui-wayland-environment/run-*` diagnostics even on failure:
source and binary hashes, package versions, the private environment, font
inventory, GPU and Weston details, and fixture logs.

This headless gate does not establish native GNOME or KDE behavior, macOS pixel
parity, IME or accessibility acceptance.
