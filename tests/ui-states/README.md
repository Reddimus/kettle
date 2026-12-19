# Linux UI baselines

These 80 synthetic window captures cover ten states, English and Spanish,
dark and light themes, and default (1280x820) and narrow (640x820) windows.
They contain fixture output and isolated application state.

The initial images come from the successful Linux CI job in
[run 42383598778](https://github.com/Reddimus/kettle/actions/runs/42383598778),
artifact `ui-states-42383598778-1`. Its actual checkout is
`679f3362ebc5d666e94ed4887e6b6c8798614991`, whose tree
`d9c5ff5f6c14bb52c8908bd856bcf5a20edaab6f` equals PR #820 head
`34cc7a8e7d4af8eed5c53c9aac42eaf2461a5466`. The tested binary SHA-256 is
`98417207e751aeb307193825416eefe2c40840d04964b99a52cfdd502dff37a7`.
The run's Windows job failed unrelated command-mark and teardown tests; the
Linux state capture and its owned cleanup completed successfully. This
provenance does not imply that the whole workflow passed.
The Linux job used Weston 13.0.0 headless/GL, scale 1, Mesa 25.2.8 llvmpipe,
and only the repository's bundled JetBrains Mono and Fira Sans fonts.
The artifact retains the environment, source/font hashes, all 80 fixture
records, and the completed process cleanup receipt.

The 24 `palette-empty`, `palette-query` and `theme-picker` captures were
replaced by PR #855 from the Linux CI job in
[run 43502436986](https://github.com/Reddimus/kettle/actions/runs/43502436986),
artifact `ui-states-43502436986-1`, in the same environment: pickers fill their
rows and show a scrollbar thumb, and the palette drops weak matches. The PR
description shows each before and after.

Seven `settings` captures were then replaced by PR #862 from the Linux CI job
in [run 43527358684](https://github.com/Reddimus/kettle/actions/runs/43527358684),
artifact `ui-states-43527358684-1`, in the same environment: Settings control
outlines now keep 3:1 against the panel, and the footer separates its hint
groups with "·". The PR description shows each before and after.

The 16 `settings` and `theme-picker` captures were replaced by PR #857
from the Linux CI job in
[run 43529693080](https://github.com/Reddimus/kettle/actions/runs/43529693080),
artifact `ui-states-43529693080-1`, in the same environment: the theme picker
gains its sample card and footer, and Settings its Minimum contrast row. The PR
description shows each before and after.

The 16 `palette-empty` and `palette-query` captures were then replaced by PR
#884 from the Linux CI job in
[run 43673528850](https://github.com/Reddimus/kettle/actions/runs/43673528850),
artifact `ui-states-43673528850-1`, in the same environment: the palette shows
up to 12 rows, groups the empty list under headings with Tabs first, adds a
short description where a label does not say it all (whole or hidden), and
ranks commands with a shortcut first. The PR description shows each before and
after.

The eight `settings` captures were then replaced by PR #887 from the Linux CI
job in
[run 43917753647](https://github.com/Reddimus/kettle/actions/runs/43917753647),
artifact `ui-states-43917753647-1`, in the same environment: descriptions and
key hints reach about 7:1, the focused row carries an accent bar, the changed
Appearance row (and any other changed row) shows a Reset chip, value controls
are taller and fixed-width, and Window blur reads Unavailable with the saved
setting in its description. The PR description shows each before and after.

The eight `settings` captures were then replaced by PR #975 from the Linux CI
job in
[run 46152207849](https://github.com/Reddimus/kettle/actions/runs/46152207849),
artifact `ui-states-46152207849-1`, in the same environment: toggle rows use
a fixed-size symbol switch (vertical bar when on, open ring when off), and
unavailable switches show their status word (`Unavailable` / `No disponible`)
beside the hollow track. The PR description shows each before and after.

The eight `settings` captures were replaced again for the 6.0.0 release from
the Linux CI job in
[run 46500416221](https://github.com/Reddimus/kettle/actions/runs/46500416221),
artifact `ui-states-46500416221-1`, in the same environment: with
`vim-menu-nav` on (the default), the Settings footer reads `Esc/q close`
because `q` now closes Settings. The previous baselines still passed the
threshold; the refresh keeps them equal to what 6.0.0 draws.

Three other refreshes account for 24 of the current PNGs:

| Current captures | Source |
| --- | --- |
| 4 narrow `splits` and 4 narrow English `search-matches` / `search-nomatch` | Resting scrollbar channel, commit `ae85987dd`, [run 43575181401](https://github.com/Reddimus/kettle/actions/runs/43575181401). That commit also refreshed the four narrow Spanish search images. |
| All 8 Spanish `search-matches` / `search-nomatch` | Reviewed Spanish search text, commit `5ad350864`, [run 43610239746](https://github.com/Reddimus/kettle/actions/runs/43610239746). |
| All 8 `theme-picker` | Commit `32e819565` refreshed these and the eight Settings images during the [6.0.0 release qualification](https://github.com/Reddimus/kettle/pull/823). |

PR #1014 replaced the eight Settings PNGs from `32e819565` with the choice
chip and category-strip chevrons in `c5e85202e`. They matched the archived PNGs
byte for byte before lossless PNG recompression. Artifact `ui-states-47451774369-1`
records checkout
`787774b941fbd5c4e0ee1e5e17ec1c864a274216`, Weston 14.0.2 headless/GL
at scale 1, Mesa `26.2.4-1ubuntu1~26.04.1` llvmpipe (LLVM 22.1.2),
Kettle CPU/`wl_shm` and the eight bundled fonts. Three Settings images
exceeded the previous pixel threshold in that run.
[CI run 47451774369](https://github.com/Reddimus/kettle/actions/runs/47451774369)

All 80 committed PNGs were subsequently losslessly recompressed (PNG filter 0,
zlib level 9) with identical IHDR metadata and bit-exact decoded RGBA pixel
buffers; the commits above retain the original CI capture provenance.

The eight `settings` captures were then replaced by PR #1141 from the Linux CI
job in
[run 48643012554](https://github.com/Reddimus/kettle/actions/runs/48643012554),
artifact `ui-states-48643012554-1`, in the same environment (Weston 14.0.2
headless/GL, Mesa `26.2.4-1ubuntu1~26.04.1` llvmpipe, the eight bundled
fonts): Appearance gains a Font family row between Minimum contrast and Font
size. They were recompressed the same lossless way, with identical decoded
pixels. The PR description shows each before and after.

The eight `settings` captures were then replaced by PR #1195 from the Linux CI
job in
[run 50426065240](https://github.com/Reddimus/kettle/actions/runs/50426065240),
artifact `ui-states-50426065240-1` (merge commit
`757ebb3eaf1ada45add0fdb4f28b810aa48c160b`, head `4b6503bb5`), in the same
environment (Weston 14.0.2 headless/GL, Mesa `26.2.4-1ubuntu1~26.04.1`
llvmpipe, the eight bundled fonts): Appearance adds `‹`/`›` stepper chevrons on
numeric rows (Font size, Background opacity, Window padding) and includes the
two-cell focused/unfocused cursor preview pill. They were recompressed the same
lossless way (PNG filter 0, zlib level 9), with identical decoded pixels.

The states pin these visible arrangements:

| State | Expected content |
| --- | --- |
| `default` | Fixture text, prompt, and normal window |
| `palette-empty` | Up to 12 rows grouped under headings, Tabs first, with shortcut hints and a description where it fits |
| `palette-query` | Commands matching `split`: word-start and contiguous matches only, bound directions first, with descriptions where they fit |
| `palette-nomatch` | Empty-result message with the query retained |
| `settings` | Appearance controls, including Minimum contrast, Font family, `‹`/`›` steppers on numeric rows, and the two-cell cursor preview pill, with 3:1 control outlines, responsive navigation and a footer whose hint groups are separated by "·" |
| `search-matches` | Match highlight, count and search controls |
| `search-nomatch` | Search query and no-match state |
| `tabs` | Three tabs with one active tab |
| `splits` | Three nonoverlapping panes and active-pane border |
| `theme-picker` | Theme rows with their colour swatches, light/dark labels, a scrollbar thumb and active selection, then a sample card with its contrast readout and a footer with the appearance mode, the side being edited and the Contrast button (the narrow window drops the swatches and, where the rows need the room, the sample) |

CI regenerates these files through the private Wayland runner and compares
each name against this directory. The existing thresholds remain 24 per
channel and at most 0.5 percent changed pixels; a size mismatch or missing
baseline fails. A baseline update must explain the intended visual change
and show its before/after images. Do not copy a failing capture over a baseline
to make the comparison pass. The fixture comparison does not establish native
GNOME/KDE behavior, macOS pixel parity, IME or accessibility acceptance.
