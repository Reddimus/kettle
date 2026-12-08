# The gated workloads

Part of the [Performance overview](../PERFORMANCE.md). The committed instruction and allocation counts the CI gate holds.

[`scripts/perf/gate.py`](../../scripts/perf/gate.py) runs these on every pull
request that touches the measured code ([how the gate works and how to
refresh it](../testing/performance-gate.md#performance-gate)). The counts below are the committed
[baseline](../../scripts/perf/gate-baseline.json), measured in the CI job's
environment: Ubuntu 24.04 x86_64 (glibc 2.39), valgrind 3.22.0 and
`rustc 1.100.1`, every process on one CPU. Instructions and allocations are
per iteration. The gate does not
measure time; `cargo bench -p <crate> --bench gate` times the same workloads
natively, and the Criterion benches (`extract`, `parse`, `stream`, `frame`)
time them with statistics.

| Workload | Input per iteration | Instructions | Per byte | Allocations | Allocated bytes |
|---|---|---:|---:|---:|---:|
| `vt/extract/non_ascii_flood` | 1 MiB CJK, emoji, Cyrillic | 1,192,801 | 1.1 | 54 | 1,077,998 |
| `vt/extract/osc_spam` | 1 MiB of title, cwd and prompt OSCs | 86,475,099 | 82.5 | 92,355 | 33,834,213 |
| `vt/extract/plain_flood` | 1 MiB ASCII lines | 1,192,775 | 1.1 | 54 | 1,077,952 |
| `vt/extract/sgr_heavy` | 1 MiB of SGR-coloured words | 27,763,667 | 26.5 | 253 | 2,372,152 |
| `vt/kitty_delete/max_depth_relative_chain` | delete the root of the deepest relative chain | 669,751 |  | 287 | 52,216 |
| `vt/parse/full_redraw` | 100 repaints of 187x51 | 20,643,759 | 19.0 | 17 | 4,216 |
| `vt/parse/non_ascii_flood` | 1 MiB CJK, emoji, Cyrillic | 37,599,047 | 35.9 | 17 | 4,216 |
| `vt/parse/plain_flood` | 1 MiB ASCII lines | 4,609,259 | 4.4 | 17 | 4,216 |
| `vt/parse/sgr_heavy` | 1 MiB of SGR-coloured words | 100,403,773 | 95.8 | 47 | 528,488 |
| `core/diagram_copy/directives_64k` | 64 KiB of directive blocks | 22,328,465 | 340.7 | 16,428 | 3,243,867 |
| `core/diagram_copy/front_matter_64k` | 64 KiB of front-matter openers | 112,763,029 | 1720.7 | 189,967 | 5,973,425 |
| `core/kitty_delete/core_registry_max_depth_relative_chain` | cascade from the chain's root | 838,292 |  | 279 | 55,368 |
| `core/stream/full_redraw` | 100 repaints of 187x51 | 46,046,679 | 42.3 | 17 | 4,216 |
| `core/stream/log` | 12,000 coloured log lines | 127,685,333 | 171.1 | 12,650 | 5,733,700 |
| `core/stream/non_ascii_flood` | 1 MiB CJK, emoji, Cyrillic | 534,475,105 | 509.7 | 14,500 | 8,769,506 |
| `core/stream/plain_flood` | 1 MiB ASCII lines | 121,987,021 | 116.3 | 19,720 | 8,692,018 |
| `core/stream/sgr_heavy` | 1 MiB of SGR-coloured words | 300,112,781 | 286.2 | 2,345 | 3,847,114 |
| `render/frame/full_redraw` | 1600x1000, every row changed | 102,647,994 |  | 582 | 283,964 |
| `render/frame/scroll` | 1600x1000, one line scrolled | 26,755,494 |  | 1,878 | 765,380 |
| `render/frame/unchanged` | 1600x1000, nothing changed | 42,647,997 |  | 21 | 10,847 |
| `render/snapshot/full_screen` | capture a coloured 187x51 screen | 2,191,043 |  | 0 | 0 |

The probes run a copy of the release binary (symbols kept) at a fixed path,
with a fixed environment and only Kettle's bundled fonts. Their gated
instructions leave out the dynamic loader's own, listed beside them: mapping
and relocating the host's shared libraries, which follows those libraries'
builds rather than Kettle's code. Heap figures are DHAT's: every block
allocated, and the most live at once.

| Probe | Command | Instructions | Dynamic loader (reported) | Heap blocks | Heap bytes | Peak heap |
|---|---|---:|---:|---:|---:|---:|
| `startup` | `kettle --version` | 538,219 | 1,396,356 | 459 | 261,784 | 181,992 |
| `screenshot` | `kettle --screenshot` | 455,653,026 | 1,397,156 | 2,481 | 9,243,975 | 6,752,270 |
| `screenshot_menu` | `kettle --screenshot-menu` | 440,759,389 | 1,397,170 | 2,780 | 10,059,985 | 6,798,207 |

How to read them together:

- **Parse, then grid.** `vt/parse/*` is the extractor and the VT state
  machine alone; `core/stream/*` adds the grid and scrollback behind them.
  On ASCII the grid costs about 26 times the parse: writing cells, and
  moving every scrolled line into the compressed cold store, which leads a
  sampling profile of `core/stream/plain_flood`.
- **Frames.** `render/frame/unchanged` is the raster floor of a dense,
  coloured screen; `full_redraw` adds shaping every row. `scroll` shows the
  shaped-row reuse: one new row shaped, on lighter content.
- **Allocations.** The parse path allocates once per 64 KiB read, the
  stream path about once per line that scrolls into history, and a snapshot
  nothing once its buffers have grown.
