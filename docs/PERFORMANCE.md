# Performance

The table is the short version: what is measured, where, and what holds it
in place. Instruction and allocation counts are **gated in CI** on every
change to the measured code ([Performance gate](#the-gated-workloads)); the
rest are measured runs, recorded with their version, host and conditions in
the sections below. [Profiling](#profiling) shows where time goes inside a
frame.

| Workload | Hardware | Baseline | Tolerance | Detail |
|---|---|---|---|---|
| VT parser over a 1 MiB ASCII flood (extractor + state machine) | Ubuntu 24.04 x86_64, the CI job's image, under callgrind on one CPU | 4.6 million instructions per MiB | gated: +2% instructions, allocations exact | [gated workloads](#the-gated-workloads) |
| Output into a 187x51 grid with full scrollback (ASCII, coloured, CJK and emoji, log, full-screen redraw) | same | 122.0 million instructions per MiB of ASCII | gated: +2% instructions, allocations exact | [gated workloads](#the-gated-workloads) |
| CPU-renderer frame, 1600x1000: all rows changed, one line scrolled, nothing changed | same | 102.6 million, 26.8 million and 42.6 million instructions per frame | gated: +2% instructions, allocations exact | [gated workloads](#the-gated-workloads) |
| `kettle --version`, `--screenshot`, `--screenshot-menu` (the `just bench` probes) | same | 0.5 million, 455.7 million and 440.8 million instructions after loading; 6.4 MiB peak heap for `--screenshot` | gated: +2% instructions, +1% heap | [gated workloads](#the-gated-workloads) |
| 1,000,000 lines of output into scrollback | i9-10900K, Ubuntu 26.04, headless GNOME | 0.69 s, +15.0 MiB (15.8 B/line), 24.6 ms to narrow; 6.0.0 before cold storage: 1.47 s, +2,367 MiB | measured, 6 runs | [cold scrollback storage](#v600--cold-scrollback-storage-and-lazy-reflow-linux) |
| 16 MiB paste into a bracketed-paste reader | i9-10900K, Ubuntu 26.04 | 209.7 ms (76 MiB/s); Ghostty 389.7 ms | measured, 3 runs | [large pastes](#v600--large-pastes-and-full-screen-redraw-linux) |
| Full-screen redraw 60 times a second for 5 s | i9-10900K, CPU renderer | 224 frames shown of 300 updates; before: 111 | measured, 3 runs | [full-screen redraw](#a-full-screen-redraw-60-times-a-second) |
| Launch to first frame, idle memory (`renderer = auto`) | i9-10900K, headless GNOME, 1600x1000 | 652.7 ms; 35.8 MiB PSS idle | measured, 5 runs | [Linux comparison](#linux-headless-wayland-comparison-quiet-load-ubuntu-2604) |
| VT extractor, 1 MiB ASCII flood | i9-10900K / Apple M5 Max | 26.4 / 40.5 GiB/s | measured, Criterion | [extractor throughput](#vt-extractor-throughput-cargo-bench---locked--p-kettle-vt---bench-extract) |

Instruction counts stand in for CPU time because they repeat exactly on a
shared runner, where wall-clock time does not; a regression in time that
does not show in instructions (cache misses, contention) is what the
measured runs below are for.

To run the measured comparisons locally, see **Reproducing** and
**Methodology** below; Kettle 4.0+ maintains macOS and Linux comparators
in-tree, while Windows results remain archival from the
[v3.3.0 source tree](https://github.com/Reddimus/kettle/tree/v3.3.0/scripts/perf).

## The gated workloads

[`scripts/perf/gate.py`](../scripts/perf/gate.py) runs these on every pull
request that touches the measured code ([how the gate works and how to
refresh it](TESTING.md#performance-gate)). The counts below are the committed
[baseline](../scripts/perf/gate-baseline.json), measured in the CI job's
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

## Profiling

The path from PTY output to a presented frame carries `tracing` spans,
compiled only into a build with the `profiling` feature. Record them as a
Chrome trace and open it in [Perfetto](https://ui.perfetto.dev) or
`chrome://tracing`:

```sh
cargo build --release -p kettle --features profiling
KETTLE_TRACE=/tmp/kettle-trace.json target/release/kettle
```

| Span | Thread | Covers |
|---|---|---|
| `pty_output` (`bytes`, `child`) | PTY parser | one PTY read, or local output: the extractor pass and everything below it |
| `term_lock` | parser, UI | waiting for the pane's terminal lock |
| `vt_parse` (`bytes`) | parser | the VT parser and the grid updates it drives, which interleave |
| `graphics_apply` | parser | applying the parse's graphics journal |
| `redraw` | UI | one window redraw |
| `snapshot` | UI | copying a pane's visible grid under its lock |
| `render_frame` (`panes`) | UI | building and drawing one frame |
| `build_pane` (`pane`) | UI | a pane's quads, and its rows shaped or reused |
| `emit_pane_glyphs` | UI | glyph instances for every pane |
| `text_prepare` | UI | glyph rasterization into the atlas and vertex upload |
| `cpu_present`, `cpu_damage_sign`, `cpu_raster` | UI | the CPU renderer: hand-off, damage signature, drawing |
| `gpu_submit_present` | UI | GPU queue submission and presentation |

Self time is what a span spends outside its children: `pty_output`'s is
the extractor pass and the output bookkeeping around the parse, and
`render_frame`'s is chrome, overlays and the pass encoding around the pane
spans.

**Cost.** Without the feature, `kettle_core::profile_span!` expands to
nothing, so a default build carries no span code and its field expressions are
never evaluated. With the feature but no `KETTLE_TRACE`, each span is a
disabled `tracing` callsite, a level check and a branch. Counted with
callgrind on the render gate workloads (arm64 Linux), the frame spans then
add 86 to 267 instructions to a 30 to 84 million instruction frame. A span
inside `PaneSnapshot::capture` cost its per-cell copy 11% more instructions
by changing how it compiled, so the `snapshot` span sits in the caller. The
trace file is flushed at most every 100 ms, so it may lose its last 100 ms
when Kettle exits.

The benches keep their symbols (`[profile.bench]`), so a sampling profiler
can also be pointed at one workload: `cargo bench -p kettle-core --bench gate
--no-run`, then `perf record` or `samply` on `<gate binary> --run
core/stream/plain_flood --samples 500`.

## v6.0.0 — cold scrollback storage and lazy reflow (Linux)

History older than the bounded hot ring (`max(4 * lines, 256)` rows, 256 rows
for the 51-row benchmark pane) moves into LZ4-compressed immutable blocks, and
column changes recount regular cold lines from block layout metadata without
decoding cell arrays (see
[Scrollback row storage](ARCHITECTURE.md#scrollback-row-storage) and
[scrollback-compaction.md](design/scrollback-compaction.md)).

Measured on 2026-12-02 on an i9-10900K (31 GB, Ubuntu 26.04.1, GNOME Shell
50.1, RTX 2080) with isolated release builds of `04ae39bb5` (before, compact
history rows only) and `55deaf462` (after, cold scrollback storage and lazy
reflow), each run in a fresh private headless GNOME Shell session at 1600x1000
maximized (51 rows of 187 columns) with `scrollback = 2000000` and
`scrollback-bytes = 0`.
Each run started below 1-minute load 2.0 and 0.7 busy cores; every measured
phase saw under 0.32 cores of foreign CPU (three runs over the 0.5-core gate
were rejected and re-run). The two builds ran interleaved in seeded shuffled
order, six accepted runs per workload (36 runs total). Medians (min..max):

### End-to-end scrollback workload (10k, 100k, and 1M lines)

| Workload | Build | Print (s) | Memory (MiB, delta, B/line) | Memory after (MiB) | Shrink reflow (ms) | Grow reflow (ms) | Search from key (ms) |
|---|---|---:|---|---:|---:|---:|---:|
| 10,000 lines | before | 0.0188 (0.0174..0.0201) | 63.4 (+28.1, 2945.4 B/l) | 66.1 | 29.6 (29.0..30.2) | 61.2 (59.4..64.2) | **42.4** (41.8..43.4) |
| 10,000 lines | after | **0.0128** (0.0116..0.0186) | **43.4** (+7.9, 827.3 B/l) | **46.1** | **18.5** (17.5..19.2) | **38.5** (36.7..39.5) | 63.2 (63.1..63.7) |
| 100,000 lines | before | 0.1477 (0.1410..0.1657) | 276.7 (+241.2, 2529.4 B/l) | 413.5 | 142.4 (140.6..145.6) | 306.6 (298.0..319.1) | **223.4** (220.1..234.1) |
| 100,000 lines | after | **0.0755** (0.0734..0.0956) | **43.8** (+8.3, 86.6 B/l) | **46.8** | **19.1** (18.3..19.2) | **44.2** (43.6..46.6) | 329.4 (324.7..342.3) |
| 1,000,000 lines | before | 1.4701 (1.4136..1.5661) | 2402.5 (+2366.9, 2481.9 B/l) | 4088.8 | 1226.9 (1213.9..1253.1) | 2630.1 (2614.2..2685.6) | **2105.2** (2094.2..2180.6) |
| 1,000,000 lines | after | **0.6918** (0.6767..0.7156) | **50.6** (+15.0, 15.8 B/l) | **57.6** | **24.6** (23.9..25.2) | **115.2** (113.0..117.3) | 3247.1 (3210.4..3344.0) |

All 6/6 runs in both arms found the top marker in post-resize search. Against
the same harness's five-terminal panel at 1,000,000 lines (medians from an
earlier round on the same host):

| Terminal | Print (s) | Memory (MiB, delta, B/line) | Shrink reflow (ms) | Grow reflow (ms) | Search found |
|---|---:|---|---:|---:|---|
| **Kettle (after)** | **0.6918** | **50.6 (+15.0, 15.8 B/l)** | **24.6** | 115.2 | **6/6 (3247.1 ms)** |
| Ghostty | 0.7627 | 215.8 (+45.8, 48.1 B/l) | 591.8 | 398.7 | 0/5 |
| Ptyxis | 1.1706 | 174.5 (+18.7, 19.6 B/l) | 82.2 | **73.3** | 0/4 |
| Terminator | 1.2269 | 64.1 (+20.4, 21.4 B/l) | 162.6 | 115.7 | 0/4 |
| GNOME Terminal | 1.2302 | 42.4 (+20.4, 21.4 B/l) | 162.4 | 116.2 | 0/4 |
| Konsole | 3.1673 | 1686.3 (+1598.9, 1676.6 B/l) | 227.2 | 217.4 | 0/4 |

- **Memory and throughput.** At 1M lines, process memory growth drops from
  +2,366.9 MiB (2,481.9 B/line) to +15.0 MiB (15.8 B/line), and post-resize
  resident memory drops from 4,088.8 MiB to 57.6 MiB. Printing is 2.13x faster
  because evicted rows compress into blocks instead of churning hundreds of
  megabytes of row buffers.
- **Resize.** Narrowing 1M lines drops from 1,226.9 ms to 24.6 ms (50x faster),
  and widening back drops from 2,630.1 ms to 115.2 ms (22.8x faster).
- **Search.** Post-resize search scans cold history sequentially through the
  block decoder (3,247.1 ms vs 2,105.2 ms on uncompressed rows at 1M lines).
  Off-lock search over cold text frames is tracked as later follow-up work in
  [scrollback-compaction.md](design/scrollback-compaction.md).

### In-process scaling, corpus compression, and cold-pass ceilings

Run on the same host in release mode (`-- --ignored --nocapture`, see
[Testing](TESTING.md)):

- **10k / 100k / 1M scaling (`scrollback_scaling_10k_100k_1m`).** Print:
  5.70 ms / 55.57 ms / 555.40 ms (exponents 0.994 and 1.000); total history
  memory (cold + 630,784 B hot ring): 704,574 B / 1,419,009 B / 8,134,115 B
  (7.50 B/line cold at 1M; exponents 0.531 and 0.758); search: 16.97 ms /
  168.20 ms / 1,713.28 ms (exponents 1.002 and 1.008). Every exponent stays
  below the 1.1 ceiling.
- **Small history (`history_never_costs_more_than_without_the_store`).** Across
  1 to `H + 200` lines of `seq` and 100-character lines at 190 columns, excess
  above an unstored grid is 0 bytes (920 B fixed store footprint, allocated
  lazily on first cold row).
- **20-corpus compression (`bench_corpus_bytes_per_line_ceilings`, 100k lines,
  120 columns).** All 20 corpora from
  [scrollback-compaction.md](design/scrollback-compaction.md) section 7.2 pass
  their `+20%` ceilings (with a 5.0 B/line floor for `combining` at 4.14 B/line
  due to fixed per-block metadata across 367 blocks): e.g. `c31` 7.53,
  `source` 14.95, `compiler` 9.36, `log100` 33.20, `truecolor` 22.95,
  `ls_color` 69.14, `cjk` 121.75, `emojiseq` 148.56, `links_repeat` 46.45,
  `readline_dch` 10.48 B/line.
- **1M and 10M cold-pass recount (`bench_cold_pass_1m_and_10m`, 120 to 77
  columns, 10 distinct physical copies for 10M, 0/0 ordinary decodes):**

| Corpus | Blocks (1M) | 1M cold pass (ms) | 10M cold pass (ms) | Ceiling (1M / 10M) |
|---|---:|---:|---:|---|
| `c31` | 1541 | 5.19 | 54.64 | <= 50 / 500 ms |
| `log100` | 1504 | 5.21 | 54.19 | <= 50 / 500 ms |
| `source` | 452 | 4.43 | 44.11 | <= 50 / 500 ms |
| `cjk` | 2755 | 9.98 | 100.65 | <= 50 / 500 ms |
| `deccara_wide` | 2681 | 20.41 | 206.00 | <= 50 / 500 ms |
| `emojiseq` | 7937 | 119.19 | 1196.99 | <= 300 / 3000 ms |

- **Full-grid 1M width change.** `bench_filler_1m_grid_width_change`:
  120 to 77 in 17.96 ms, 77 to 120 in 7.42 ms, 0 ordinary cold decodes.
  `bench_1m_grid_width_change_decode_causes`: 17.40 ms narrow / 12.10 ms widen
  with 0 ordinary decodes, carry decodes equal to overlapped blocks (`1 == 1`),
  irregular decodes limited to the irregular run plus its following line
  (`1 block, 3 rows`), and widening promotion bounded to 170 rows (`<= 280`).
- **What this does not say.** The end-to-end table measures one ASCII workload
  on Linux under headless GNOME Shell; macOS and Windows UI timings and
  resident-byte `scrollback-bytes` accounting were not measured here.

## v6.0.0 — large pastes and full-screen redraw (Linux)

Measured on 2026-12-01 on an i9-10900K (31 GB, Ubuntu 26.04.1, GNOME Shell
50.1) with release builds of `c1f769789` (before) and `ac3e88e2b` (after,
`paste-max-bytes` and redraw/shaping improvements), each run in a fresh private
headless GNOME Shell session at
1600x1000 with the window maximized (51 rows of 187 columns). Each run
started at a 1-minute load under 2 with under 0.7 busy cores, and every
measured phase saw under 0.5 cores of other CPU. The two builds ran
interleaved in a seeded shuffled order, three runs each; values are
medians. The other terminals' figures come from the same harness in an
earlier panel round; Ghostty 1.4.0, run again in this session as a check,
came within about 10% of its figures there.

### Pasting into a raw bracketed-paste reader

Time from the paste key to the reader seeing the end marker, end to end:
the clipboard read, Kettle's checks and encoding, and the program reading.

| Size | Before | After | MiB/s before → after | Ghostty (this session) | Other terminals |
|---|---:|---:|---:|---:|---:|
| 64 KiB | 4.2 ms | **3.1 ms** | 15 → 20 | 3.3 ms | 3.0–3.8 ms |
| 1 MiB | 28.8 ms | **13.5 ms** | 35 → 74 | 26.8 ms | 15.2–24.3 ms |
| 4 MiB | 106.8 ms | **51.1 ms** | 37 → 78 | 95.4 ms | not measured |
| 16 MiB | refused (over 4 MiB) | **209.7 ms** | — → 76 | 389.7 ms | 395–436 ms |

The other terminals are GNOME Terminal, Ptyxis, Terminator and Ghostty;
Konsole asks before every paste, so its times are not comparable.

- **Encoding.** Before, Kettle spent about 15 ms per MiB on the UI thread
  encoding the paste, pushing every byte and checking it against the
  bracketed-paste markers. Copying plain runs whole makes it about 1.5 ms per
  MiB, with byte-for-byte the same output. After the change, the first byte
  of a 16 MiB paste arrives in 124 ms, against 144 ms for Ghostty; most of
  that is the clipboard owner sending the text.
- **Memory.** Peak resident memory during the paste, above the proportional
  memory before it, in MiB. About 7 MiB of it is the difference between the
  two measures, as the 64 KiB paste shows. A 16 MiB paste holds the clipboard
  text, its encoded copy and, briefly, the copy into the input queue. The
  proportional memory after each paste was back within 4 MiB of where it
  started.

  | Size | Before | After |
  |---|---:|---:|
  | 64 KiB | 7.1 | 6.8 |
  | 1 MiB | 9.7 | 8.8 |
  | 4 MiB | 21.8 | 18.5 |
  | 16 MiB | 10.7 (read 4 MiB, then refused) | 55.1 |

- **Limit.** `paste-max-bytes` (64 MiB by default, at most 256 MiB) bounds
  that memory whatever owns the clipboard.

### A full-screen redraw 60 times a second

Frames the compositor showed while a program rewrote all 51 rows 60 times a
second for 5 s (300 updates), counted on a screen cast.

| Renderer | Before | After | Other terminals |
|---|---:|---:|---:|
| CPU (`wl_shm`, the default) | 111 frames (107–117) | **224** (210–228) | Ghostty 203.5 (this session) |
| CPU, at 1, 10 and 50 tabs | 115, 113, 107 | **229, 243, 239** | 186–204 at 50 tabs |
| GPU (`renderer = gpu`, NVIDIA Vulkan) | 109 (107–113) | **211** (205–215) | |

The median interval between frames fell from 40.5 ms to 21.0 ms on the CPU
renderer.

Where the frame time went, from `perf` on a build with symbols:

1. **Output pacing.** Sustained output stretched the paint budget to about 30,
   then 20 frames a second, to give the PTY reader the `Term` lock during a
   flood. A program redrawing the screen counted as a flood, even though
   Kettle parsed each update as it came. The pacing now backs off only while
   a parser is behind its output.
2. **Shaping.** With grapheme clustering (mode 2027, on by default) every
   printed cell carries its grid position into the shaper, so every row was
   shaped cell by cell. Building those spans and shaping took about half of
   the UI thread's time. A row of single ASCII scalars is now shaped as a
   whole on the grid renderer, which draws it the same. Rows whose content
   another row had last frame, or an earlier row has this frame, reuse that
   row's shaped line. This redraw shapes 7 rows a frame instead of 51.
3. **Rasterization and presentation** were not the limit: 1.3–1.6 ms to draw
   a nearly full frame and 0.4 ms to compute its damage. After the change,
   rasterizing glyphs is the largest cost (about a third of the frame's CPU),
   and a frame takes 6–7 ms of CPU across threads.

The 16 MiB print at 1, 10 and 50 tabs (0.12–0.14 s), the 32 MiB prints at
line lengths from 80 B to 1 MB and new-tab latency were unchanged within their
run-to-run variation. Memory at 1, 10 and 50 tabs rose by 1–2 MiB (34.6, 44.3
and 70.6 MiB before; 36.6, 44.8 and 72.4 MiB after).

## v6.0.0 — 2026-11-29 candidate checks

Measured on release build `68fa3888129a` (`kettle 6.0.0`, post-`#978`–`#983`).

### Release artifact sizes

| Platform | Binary | Size (bytes) |
|---|---|---:|
| macOS arm64 | `kettle` (`--release`) | 31,217,808 |
| macOS arm64 | `kettle-media-worker` (`--profile media-worker`) | 31,376,432 |
| Linux x86_64 | `kettle` (`--release`) | 43,529,544 |
| Linux x86_64 | `kettle-media-worker` (`--profile media-worker`) | 38,063,920 |

### VT extractor throughput (`cargo bench --locked -p kettle-vt --bench extract`)

Criterion medians (100 samples, 64 KiB chunks):

| Benchmark | Apple M5 Max (`macOS 27.3`, `load1 9.46`) | Intel i9-10900K (`Linux 7.0.0`, `load1 2.81`) |
|---|---|---|
| `extractor_feed/plain_flood` | 24.107 µs (40.510 GiB/s) | 36.947 µs (26.432 GiB/s) |
| `extractor_feed/sgr_heavy` | 1.0687 ms (935.71 MiB/s) | 1.4236 ms (702.45 MiB/s) |
| `extractor_feed/osc_spam` | 24.039 ms (41.599 MiB/s) | 7.7056 ms (129.78 MiB/s) |
| `extractor_feed/non_ascii_flood` | 23.530 µs (41.505 GiB/s) | 36.002 µs (27.127 GiB/s) |
| `kitty_delete/max_depth_relative_chain` | 26.868 µs | 43.165 µs |

### macOS peer comparison (loaded host, non-countable)

Measured with `scripts/perf/macos-standing.py --wait-quiet 0 --allow-noisy`
using an isolated ad-hoc signed bundle copy on `Mac17,6` (Apple M5 Max, macOS
27.3 `26C5047e`, 120×36 grid, default configs, fd soft limit 256; 5 startup
rounds, 3 idle/flood-memory/vtebench rounds). Because the host was under active
load (`load_start` 15.09, limit 2.0, with `rustc` and `swift-frontend` active),
this run is marked **`countable: false`** (not a quiet-load standing).

- **Startup (5 rounds):** `window_ms` median **181.81 ms** (`179.92–194.78`,
  1/5: Alacritty 198.58, WezTerm 206.99, Ghostty 233.99, kitty 320.28; lower in
  5/5); `child_ms` median **90.03 ms** (`84.50–91.68`, 1/5: WezTerm 130.05,
  Ghostty 156.09, Alacritty 185.03, kitty 299.60; lower in 5/5).
- **Idle (3 rounds):** Windows were not activated frontmost (`frontmost: 0/3`
  for all five terminals), so standing idle metrics report `-`. Unfocused raw
  medians: Kettle `0.0067%` CPU, `0.70/s` wakeups, `39.49 MiB` footprint
  (`39.41–39.58`; Alacritty `38.59`, WezTerm `48.88`, kitty `63.95`, Ghostty
  `234.92`).
- **32 MiB flood memory (3 rounds):** Kettle peaked at `396.42 MiB` mid-flood
  (WezTerm 262.33, kitty 286.99, Ghostty 290.30, Alacritty 371.88), then
  settled to **77.55 MiB** at +3 s (1/5 median: Alacritty 79.00, WezTerm 81.83,
  Ghostty 242.25, kitty 286.91; lower in 2/3) and **70.69 MiB** at +20 s
  (1/5 in 3/3 rounds: Alacritty 71.78, WezTerm 74.95, kitty 82.02, Ghostty
  238.74).
- **vtebench (3 rounds, loaded host):** Geometric mean Kettle **17.3 ms** (3/5:
  Ghostty 11.3, Alacritty 14.3, Kettle 17.3, kitty 21.4, WezTerm 44.0).
- **Skipped on macOS:** Countable quiet-load standing (`load >= 2.0`),
  `just macos-avsync`, and `--workloads latency` (Screen Recording was
  unavailable).

### Linux headless Wayland comparison (quiet load, Ubuntu 26.04)

Measured on an i9-10900K desktop (RTX 2080 driver `595.99.02`, Ubuntu Linux
`7.0.0-44-generic`):

- **`scripts/bench.sh` (`load1 2.18`):** `--version` × 5: `0.00 s` (`8.2–8.7 MB`
  peak RSS); `--screenshot` × 5: `0.19, 0.07, 0.07, 0.07, 0.07 s`
  (`18.3–18.8 MB` peak RSS); `--screenshot-menu` × 5: `0.07 s × 5`
  (`18.8–19.1 MB` peak RSS).
- **Private headless GNOME Wayland (`1600x1000`, 5 interleaved rounds, `load1 0.79 -> 1.11`):**
  comparing `renderer = auto` (`CPU, presenting with wl_shm`) vs
  `renderer = gpu` (Vulkan RTX 2080), medians with min–max range:

| Metric | `renderer = auto` (CPU/`wl_shm`) | `renderer = gpu` (NVIDIA Vulkan) |
|---|---:|---:|
| `ctl` ready (`ctl_ms`) | **643.6 ms** (602.1–667.0) | 980.5 ms (959.9–984.6) |
| First frame (`first_frame_ms`) | **652.7 ms** (609.5–674.6) | 977.8 ms (957.3–982.0) |
| Shell prompt ready (`ready_ms`) | **645.6 ms** (604.2–669.2) | 982.6 ms (962.2–986.9) |
| Idle PSS 3 s after launch | **35.77 MiB** (35.66–35.98) | 147.19 MiB (146.81–147.67) |
| PSS 4 s after `seq 1 100000` | **39.22 MiB** (38.68–39.62) | 151.12 MiB (150.68–151.71) |
| Growth from `seq` | **+3.56 MiB** (2.91–3.69) | +3.93 MiB (3.88–4.04) |
| 50 MiB ASCII `cat` end-to-end | 0.510 s (0.509–0.511) | 0.510 s (0.410–0.511) |

- **Skipped on Linux:** `scripts/perf/linux-compare.sh` (`hyperfine` and
  `ghostty` are not installed on the Linux host).

## v6.0.0 — first-window GPU init on Linux (NVIDIA)

Measured on 2026-11-18 on an Ubuntu 26.04.1 host with GNOME Shell 50.1, an
NVIDIA RTX 2080 (driver 595.99.02) and an i9-10900K. Each run was a cold
start: a fresh private headless `gnome-shell --headless --wayland
--virtual-monitor 1600x1000` session, with a fresh HOME and cache, so the
NVIDIA shader cache started empty every time. `window_ms` runs from the
launch to the compositor's first frame for the window, and `ready_ms` to the
fixture shell's first prompt. These were release builds, run at nice 10, 15
runs per variant, interleaved one per round in a seeded shuffled order.
Every run started at a 1-minute load under 2 with under 0.7 busy cores, no
run was rejected for foreign CPU, and none failed. Medians, with the range:

| build | `window_ms` | `ready_ms` |
|---|---|---|
| `main` before this change (`1415a82b1`) | 377 (372-386) | 23 |
| this change | 314 (304-329) | 32 |

An earlier set of the same size compared measurement-only builds of the
first version of this change:

| build | `window_ms` | `ready_ms` |
|---|---|---|
| `main` (`1415a82b1`) | 377 (371-390) | 23 |
| the change | 316 (303-329) | 32 |
| without the early Vulkan instance | 325 (314-335) | 23 |
| the early instance started after the first pane, not in `run_with` | 325 (317-344) | 23 |

In that set:

- **No indirect-call validation, and five pipelines compiled on worker
  threads: −52 ms.** Adapter and device setup fell from 252.8 to 234.8 ms,
  and the renderer's setup after the device (surface, fonts and pipelines)
  from 76.5 to 43.1 ms.
- **The early Vulkan instance: −9 ms more.** Adapter and device setup,
  the wait for the instance included (a median 114 ms), fell from 234.8 to
  213.0 ms. The instance shares the CPU with the font and pane-spawn work,
  though, so the window is created later (34.6 against 26.2 ms), and the
  shell's first prompt moves from 23 to 32 ms, still about 280 ms before
  the first frame shows it. Started after the first pane instead, it gains
  nothing.

In the final set, adapter and device setup took 214.2 ms against 252.8 ms
on `main`, and the setup after the device 43.8 against 77.1 ms. A screenshot
1.5 s after the first frame was pixel-identical between the two builds.

- **Idle memory rises by about 3 MiB.** The same protocol, run in full on
  the same host (5 runs each, interleaved), put idle PSS at a median 169.8
  MiB (169.6-170.2) on `main` and 173.0 MiB (172.8-173.4) with this change,
  and 213.3 against 216.5 MiB after `seq 1 100000`; the 50 MiB `cat` took
  the same time (0.407 and 0.408 s). By mapping, anonymous memory grew by
  12.2 MiB and the main thread's heap shrank by 7.7. The likely cause, not
  verified further: the driver allocates while it compiles, and on the
  worker threads those allocations land in glibc's per-thread malloc arenas,
  which keep more of it than the main heap. A measurement-only build of the first version without the early
  instance idled at 175.4 MiB, so the pipeline threads, not the early
  instance, carry the cost; that build differed in other ways, so this is
  indicative only.
- **What this does not say.** Mesa, Intel and AMD drivers, X11, warm shader
  caches, macOS and Windows were not measured. Adapter and device setup is
  still 214 ms of the 314.

## v6.0.0 — compact scrollback rows (Linux)

History rows stop storing the blank cells that end them (see
[Scrollback row storage](ARCHITECTURE.md#scrollback-row-storage)). Measured
2026-11-18 on an Ubuntu 26.04 host (GNOME Shell 50.1, RTX 2080, i9-10900K)
in a fresh private headless GNOME Shell per run: the window maximized to
1600x1000, PSS of Kettle's own processes 3 s after launch and 4 s after
`seq 1 100000`, and a bash-timed `cat` of two 50 MiB files: 69-character
lines, and lines of 5 to 150
characters. Release builds of `1415a82b` (base) and the branch (new), nine
rounds interleaved, every run under 0.05 cores of foreign CPU. Medians:

| | base | new |
|---|---|---|
| idle | 169.0 MiB | 166.8 MiB |
| after `seq 1 100000` | 212.3 MiB | **169.2 MiB** |
| growth from `seq` | 43.3 MiB | **2.4 MiB** |
| `cat`, 69-character lines | 0.410 s | 0.395 s |
| `cat`, 5–150 characters | 0.358 s | **0.384 s** |

- An earlier set with a third arm, the branch with compaction switched off,
  gave 166.0, 164.0 and 166.1 MiB idle and 209.3, 166.5 and 209.4 MiB after
  `seq` (base, new, off). PSS of shared libraries moves a few MiB between
  sets, so compare within a set.
- The `seq` growth lands in the terminal thread's malloc arena (anonymous
  mappings: 59.7 to 18.4 MiB). The 2 MiB at idle is in `[heap]`: maximizing
  grows the grid, which created 1,000 cache rows at full width before.
- Lines of mixed length scroll 7 to 12% slower end to end (7.3%, 8.8% and
  11.6% in three sets); lines of one length do not. The off arm matched base
  for both files, so the cost is compaction's. The parser alone, 50 MiB into
  a 190x53 terminal with 10,000 lines of history, seven runs each, on a
  spawned thread as Kettle parses: 69-character lines 252 to 236 ms, mixed
  lines 272 to 301 ms, `seq` 21.0 to 11.1 ms. The mixed case stays about
  10% slower however many spare allocations the grid keeps (32, 64 or 128)
  and however close a spare must fit, so it is not allocation; it is not
  yet explained.

## 5.0.0 — release checks

Measured on the release candidate (`1fec1dd4`, the 5.0.0 code before its
version bump), built with the release profile for arm64, on an M5 Max that
was running other long jobs. No quiet window was available, as
for 4.9.0 (decided 2026-10-02), so these are checks against budgets, not
standings, and the plan's launch-timing and text-latency A/B were skipped.

### A lane's video A/V sync (macOS)

`just macos-avsync` ran three times, each in a Kettle of its own, through
the built-in speakers. Those report a device latency of 60 frames, a stream
latency of 690, a safety offset of 48 and an I/O buffer of 512, at 48 kHz:
15.6 ms added to each click's tap time, and a band of 11.7 ms
(scripts/perf/README.md explains the band). Each run pressed play natively
and then sought back five seconds three times, natively. That made
12 segments and 84 flash/click pairs.

| | Result |
|---|---|
| Pairs outside −125 to +45 ms | 0 of 84 |
| Bands, all segments | −19.8 to +10.2 ms |
| First pair after a press or seek | 257 to 943 ms later, the next flash; inside the target in every segment |
| Sound buffers missing or out of order | none |

At 30 frames a second on this 60 Hz display, a segment keeps the vsync
phase it starts with, so the twelve segments sampled twelve phases; the
widest single segment spanned 28 ms. Earlier trial runs through a USB
converter (12.75 ms reported latency) gave −13.6 to +14.8 ms while a full
gauntlet loaded the machine.

What this does not say: the panel's own response is not in a flash's time.
One display and one output device were measured, and Bluetooth output was
not. On Linux, ffmpeg plays the picture alone, so there is no sync to
measure there.

### Size and idle memory

- `kettle`: 27,195,120 bytes, against 25,665,936 for the arm64 slice of the
  installed 4.9.0. That is +1.53 MB, inside the 10 MB budget.
- `kettle-media-worker` (`--profile media-worker`): 24,890,304 bytes,
  packaged beside `kettle` and reported apart from it.
- Idle memory 10 s after launch, two rounds alternating with 4.9.0: 4.9.0
  had 103.2 and 103.5 MB resident and 5.0 had 104.3 and 104.0 MB; both had a
  physical footprint of 49 MB, the figure Activity Monitor shows. No worker
  runs while Kettle is idle.

## 5.0.0 — media worker bounds (policy, not measurements)

Distribution builds compile the worker separately with `--profile media-worker`.
Report its artifact size separately from the terminal. First-restart Linux
migration reads the install record and capsule once; steady startup with an
installed worker does not hash the install tree. This is an implementation
property, not a measured startup-time claim.

The media worker renders raster images, SVG and video stills under fixed bounds, and this
section records them as policy: nothing here is a timing claim, and none of
these limits was calibrated on a quiet machine. Every bound is checked
before the work it would cost, so a hostile input is refused rather than
slowed down.

- **Raster:** 32 MiB encoded, 8192 pixels a side and 64 MiB decoded, both
  checked from the decoder's header before any pixel; resizing holds a few
  rows beside the result, never a full-size working copy.
- **SVG:** 2 MiB of source; 125,000 elements, nesting 256 deep and 1,000,000
  units of work with references expanded; at most 1024 pixels a side and a
  million pixels out; 4,194,304 pixels of layers, filter results, masks,
  clips and pattern tiles in all; 1,000,000 nodes drawn.
- **Process:** a 2 s (raster) or 3 s (other kinds) job deadline, a 5 s CPU
  limit, and a 768 MiB limit on the memory the worker and everything it
  started hold, sampled every 25 ms.
- **SVG fonts:** at most eight explicit regular files, 32 MiB each and 128 MiB
  total; only one selected collection face per entry, with bounded metadata
  and no host discovery. Reads and per-job setup are inside the 3 s deadline.
  Coverage scans retained text/resource roots once, with a one-million-unit
  traversal cap; each fallback search examines at most nine loaded faces.

- **Video stills:** at most 16 frames and a 4096-pixel edge (2560 for a
  model's own request), a 2.5 s budget inside the 3 s deadline. Animations:
  10,000 frames and two billion decoded pixels over both passes, one full
  frame held at a time beside the kept tiles. External decoder: each run
  starts a fresh ffmpeg or ffprobe with two decoder threads; ffprobe's
  output is capped at 64 KiB for a description and 2 MiB (6 MiB for a stream
  with no duration) for packets, a frame's output at exactly its size plus
  one byte. When the frames left would miss the budget at the pace so far,
  each remaining frame takes its keyframe, which decodes at once, and its
  reported time says so. AVFoundation takes all frames in one cancellable
  batch, each within a quarter of the gap to its neighbours. A model sheet
  is a JPEG tried at qualities 90 down to 50, then shrunk a quarter at a
  time to 320 pixels, until its whole MCP response fits 768 KiB.

- **A lane's silent preview:** one stills job of eight frames, each at most
  384 pixels on its longer side, laid four by two: at most 1556 by 780 pixels
  (a square video), 4.9 MB of RGBA, 2.8 MB for a 16:9 one, held once per lane
  on the preview account and drawn by UV rectangle, so its texture uploads
  once. The reply is refused from its header past that sheet's size plus
  64 KiB. Frames must come within two seconds of the user's gesture, queueing
  and the worker's start included; a frame shows for between a twelfth of a
  second and half a second, with no catching up, and none while the lane is
  hidden. These are bounds, not measurements: the plan's S-K latency, CPU and
  memory measurement of the preview was skipped for this release (no quiet
  machine, as decided on 2026-10-02), so no budget is claimed to pass.
- **A lane's video playback:** frames at most 1920 on a side and 1920 by 1080
  pixels (8.3 MB of RGBA), fitted to the lane's picture and never enlarged,
  at most 30 a second: at most 249 MB a second across the worker's pipe,
  for the largest lane. The worker holds three frame buffers a session, the
  client the newest frame and two spares; the lane makes each frame an image
  on the preview account and the image pipeline hands it the last frame's
  texture, one texture write a frame and no texture made. At most two
  sessions run at once, each worker group measured every 25 ms and killed
  above 768 MiB; a session's CPU time is 30 s and a second for each second of
  video left, and its ffmpeg's 30 s and four. A paused session decodes
  nothing; a hidden lane's pauses. These are bounds, not measurements: the
  plan's text-latency A/B of playback was skipped for this release (no quiet
  machine, as decided on 2026-10-02), so no budget is claimed to pass.

Area is not a time model: filter cost per pixel varies by primitive, and
path tessellation, font shaping/outline scratch and filter scratch buffers
are not counted. File byte limits do not measure allocator capacity. The deadline
is what bounds time. These ceilings are meant to come down as the hostile
corpus and real agent output are measured.

## 4.7.0 — macOS standing

Measured on 2026-09-28 with `scripts/perf/macos-standing.py`, using the same
settings as the 4.6.0 standing below. Kettle is the shipped, notarized 4.7.0
installed in `/Applications`. The load average was 1.2 at the start. The host
and peer versions are unchanged from the 4.6.0 table.

| metric | Kettle | rank | field |
|---|---:|---|---|
| time to window | 212.9 ms | 3 / 5 | WezTerm 173.1, Alacritty 180.6, **Kettle 212.9**, Ghostty 241.2, kitty 291.8 |
| time to shell | 260.7 ms | 2 / 5 | WezTerm 230.0, **Kettle 260.7**, Alacritty 288.5, Ghostty 295.1, kitty 409.5 |
| idle memory | **34.5 MiB** | **1 / 5** | **Kettle**, Alacritty 35.9, WezTerm 43.9, kitty 57.4, Ghostty 230.3 |
| idle CPU | 0.033 % | 3 / 4 frontmost | kitty 0.025, Alacritty 0.030, **Kettle 0.033**, Ghostty 0.45; WezTerm 0.012, never frontmost |
| idle wakeups | **0.5 /s** | **tied 1st** | **Kettle 0.5**, Alacritty 0.5, kitty 0.6, WezTerm 1.5, Ghostty 86.4 |
| vtebench geometric mean | **12.8 ms** | **1 / 5** | **Kettle**, Alacritty 17.7, Ghostty 21.0, kitty 26.3, WezTerm 43.2 |
| memory 3 s after a 32 MiB flood | 366.5 MiB | 5 / 5 | Alacritty 76.0, WezTerm 77.5, Ghostty 240.9, kitty 279.5, **Kettle** |

Idle rows use the rounds where the window was frontmost: 4 of 5 for Kettle,
kitty and Ghostty, and all 5 for Alacritty. WezTerm was never frontmost, so
its row uses all 5 rounds and is left out of the CPU rank. Kettle's geometric
mean was the lowest in all 5 rounds, at 12.7 to 13.3 ms against Alacritty's
17.2 to 18.4.

vtebench, median milliseconds per sample (lower is better):

| benchmark | Kettle | Alacritty | Ghostty | kitty | WezTerm |
|---|---:|---:|---:|---:|---:|
| cursor_motion | **14.0** | **14.0** | 20.5 | 18.0 | 20.0 |
| dense_cells | **21.0** | 24.0 | 38.0 | 28.0 | 31.0 |
| light_cells | **7.0** | 8.0 | 13.0 | 10.0 | 29.0 |
| medium_cells | **8.0** | 9.0 | 16.0 | 11.0 | 38.0 |
| scrolling | **15.0** | 44.0 | 26.0 | 104.0 | 64.0 |
| scrolling_bottom_region | **16.0** | 17.0 | 32.0 | 44.0 | 69.0 |
| scrolling_bottom_small_region | **24.0** | 38.0 | 31.0 | 38.5 | 80.0 |
| scrolling_fullscreen | **7.0** | **7.0** | 13.0 | 27.0 | 28.0 |
| scrolling_top_region | **21.0** | 56.0 | 29.0 | 48.0 | 67.0 |
| scrolling_top_small_region | **17.0** | 36.0 | 29.0 | 45.0 | 75.0 |
| sync_medium_cells | **9.0** | 12.0 | 18.0 | 19.5 | 52.0 |
| unicode | 9.0 | **8.0** | 9.0 | 10.0 | 24.0 |

Compare terminals within this table, not with the 4.6.0 one. With the same
peer binaries and the same harness, Alacritty's geometric mean was 14.8 ms in
the 4.6.0 run and 17.7 ms here, and Ghostty's 17.0 and 21.0. Kettle's own
change between the releases is the paired A/B below.

### 4.6.0 against 4.7.0 on the same machine

The notarized 4.6.0 app against the notarized 4.7.0 app, as a paired A/B
(`--kettle-b`) at a soft limit of 256 descriptors: 30 launches, 8 idle
rounds, 5 flood rounds and 10 vtebench rounds. Every idle sample was taken
frontmost. Ratios are the median paired B/A with a 10,000-resample bootstrap
95 % interval. The vtebench columns are the geometric mean of the
per-benchmark medians, as in the table above; its ratio pairs each round's
geometric mean.

| metric | 4.6.0 | 4.7.0 | change (95 % CI) |
|---|---:|---:|---|
| time to window | 195.2 ms | 197.2 ms | +0.9 % (−0.5 to +3.0 %) |
| time to shell | 272.1 ms | 233.6 ms | −13.6 % (−14.6 to −12.3 %) |
| idle wakeups | 1.5 /s | 0.5 /s | −67 % |
| idle CPU | 0.036 % | 0.034 % | −8 % (−23 to 0 %) |
| idle memory | 34.9 MiB | 34.8 MiB | −0.3 % |
| memory 3 s after a flood | 367.0 MiB | 366.9 MiB | −0.1 % (−0.9 to 0 %) |
| vtebench geometric mean | 14.8 ms | 13.8 ms | −11.2 % (−15.0 to −6.6 %) |

- **Time to shell** fell because the first shell now starts before the window
  and the GPU are set up (#379). Time to window did not change.
- **Idle wakeups** fell because the event-loop watchdog now sleeps while the
  loop is idle (#377).
- **vtebench** moved only on the scroll-region benchmarks, which now rotate a
  region's rows in one step (#376): `scrolling_top_region` −51 %,
  `scrolling_top_small_region` −40 % and `scrolling_bottom_small_region`
  −21 %. The interval of every other benchmark includes no change.
- **Memory after a flood** did not change. The sample falls inside the 10 s
  blink window that starts at launch, so Kettle is still drawing and holds its
  Metal memory. #378 stops output from restarting the blink, which helps a
  window that keeps printing after that, not this sample.

### The shipped app idles differently from a local build

The 4.6.0 standing measured a local release build run as a bare executable.
The shipped app runs from its bundle, and it differs from a local build in two
figures.

- **Idle CPU.** The same local build idled at 0.001 % CPU and 0.3 wakeups a
  second as a bare executable, and at 0.036 % and 0.5 inside a copy of the
  app bundle (8 rounds each). Only an app with a bundle identifier gets
  AppKit's persistent UI ("Resume"), and it kept flushing the application's
  restorable state while idle. Kettle does not use it, since it restores its
  own session. #388 turns it off: inside the bundle, idle CPU fell from
  0.036 % to 0.001 % (B/A 0.029, 95 % CI 0.025 to 0.031) and wakeups from 0.5
  to 0.35 a second, near the bare executable's 0.3. That change is not in
  4.7.0.
- **Time to window.** The notarized release binary opened its window in
  195.0 ms against a local build's 174.9 ms (B/A 1.107, 95 % CI 1.079 to
  1.185, 8 launches). What costs the difference is not settled. The local
  build inside the bundle opened in 189.6 ms against 185.1 bare (B/A 1.010,
  0.945 to 1.084), but turning off persistent UI inside the bundle cut time to
  window by 7 % (B/A 0.926, 0.872 to 0.986). These runs started at load
  averages from 1.4 to 18, and the bare build alone measured 174.9 and
  185.1 ms in two of them.

## Unreleased — macOS standing for 4.6.0

Measured with `scripts/perf/macos-standing.py` (`just macos-standing`), not the
comparator in the next section. The standing tool:

- times the window from the window server and the shell from inside it, on one
  monotonic clock, instead of polling every 100 ms;
- reports memory as `phys_footprint`, the figure Activity Monitor shows, which
  includes the GPU driver memory that resident size leaves out;
- samples idle 20 to 30 s after launch and records whether the window was
  frontmost, because Kettle, Ghostty and kitty blink only when focused. Kettle
  stops blinking after 10 s without activity and kitty after 15 s, so of the
  three only Ghostty is still blinking when sampled;
- runs vtebench at a pinned revision, from a copy of its scripts with their
  window-size lookup fixed for macOS (#374).

**Corrected 2026-09-27.** The first version of this section ran vtebench's
scripts unchanged. On macOS they cannot read the window size: `ps` pads the tty
name and `tput` reads the size from a pipe. So in every terminal, 8 of the 12
benchmarks ran on the wrong input:
- `cursor_motion` and `light_cells` printed nothing and were dropped;
- `dense_cells` became 26 cursor-home escapes repeated to 1 MiB;
- `scrolling_fullscreen` printed 26 bytes;
- the four region benchmarks set no scroll region, or one fixed to end at
  row 24.

That version reported Kettle tied 1st on the geometric mean and a `dense_cells`
gap of 9 to 5 ms. Neither holds. The vtebench figures below are a rerun of the
same build with the fix, all 12 benchmarks over 5 rounds. The fix mirrors
upstream's unmerged
[alacritty/vtebench#46](https://github.com/alacritty/vtebench/pull/46).

The same correction fixes the cause given for flood memory under Reading the
losses: Kettle was still inside its launch blink window when sampled, whether
or not output counts as activity. The vtebench correction left the other
figures unchanged.

**Corrected 2026-09-28: idle CPU and startup.** Kettle in this section is a
local release build run as a bare executable, not the shipped app. On macOS
that changes two sets of figures:
- **Idle CPU and wakeups.** The notarized 4.6.0 app idled at 0.036 % CPU and
  1.5 wakeups a second, not 0.003 % and 1.3. AppKit's persistent UI runs only
  for an app in a bundle, and it kept flushing the application's restorable
  state while idle. See
  [The shipped app idles differently from a local
  build](#the-shipped-app-idles-differently-from-a-local-build). Kettle's 1st
  place on idle CPU does not hold for the app people install.
- **Startup.** Measured with 4.7.0 builds, the notarized release binary opens
  its window about 20 ms (11 %) later than a local build and starts the shell
  about 3.5 % later. The 161.3 and 256.0 ms here are a local build's.

The A/B below compared the installed 4.5.2 app with the same bare build, so
its 4.6.0 column has the same limits. Idle memory is the same either way
(34.6 MiB bare, 34.8 MiB shipped, both 4.7.0); vtebench was not compared this
way.

Host: **Apple M5 Max, 18 cores, 48 GB, macOS 26.6.2 (25G83)**. Kettle is a
release build of `88894429`, which has every 4.6.0 change. Every terminal runs
its default configuration from a 120x36 request, with Kettle's agent server,
session restore and update check off and kitty and Ghostty set to quit with
their last window. Every terminal inherits the file-descriptor limit of 256
that the Dock gives GUI apps. 5 rounds per workload, with the starting terminal
rotated each round.

| terminal | version |
|---|---|
| Alacritty | 0.17.0 |
| Ghostty | 1.3.1 (15212) |
| kitty | 0.49.1 |
| WezTerm | 20240203-110809-5046fc22 |

| metric | Kettle | rank | field |
|---|---:|---|---|
| time to window | 161.3 ms | tied 1st | WezTerm 159.9, Alacritty 160.9, **Kettle 161.3**, Ghostty 203.5, kitty 272.6 |
| time to shell | 256.0 ms | 2 / 5 | WezTerm 226.2, **Kettle 256.0**, Ghostty 265.5, Alacritty 283.8, kitty 386.1 |
| idle memory | **35.7 MiB** | **1 / 5** | **Kettle**, Alacritty 36.7, WezTerm 45.2, kitty 58.4, Ghostty 231.7 |
| idle CPU | **0.003 %** | **1 / 5** | **Kettle**, WezTerm 0.01, kitty 0.02, Alacritty 0.04, Ghostty 0.55 |
| idle wakeups | 1.3 /s | 3 / 5 | Alacritty 0.5, kitty 0.6, **Kettle 1.3**, WezTerm 1.6, Ghostty 88.7 |
| vtebench geometric mean | 15.3 ms | 2 / 5 | Alacritty 14.8, **Kettle 15.3**, Ghostty 17.0, kitty 22.1, WezTerm 44.8 |
| memory 3 s after a 32 MiB flood | 365.6 MiB | 5 / 5 | Alacritty 77.5, WezTerm 78.2, Ghostty 242.5, kitty 278.8, **Kettle** |

The three fastest windows appear within 1.4 ms of each other, less than any of
the three moved between rounds, so that is a tie rather than a win. On
vtebench, Alacritty's geometric mean was lower than Kettle's in all 5 rounds,
by 2 to 6 %.

vtebench, median milliseconds per sample (lower is better):

| benchmark | Kettle | Alacritty | Ghostty | kitty | WezTerm |
|---|---:|---:|---:|---:|---:|
| cursor_motion | 16.0 | **12.0** | 18.0 | 16.0 | 20.0 |
| dense_cells | 23.0 | **21.0** | 33.0 | 24.0 | 30.0 |
| light_cells | **7.0** | **7.0** | 10.0 | 9.0 | 29.0 |
| medium_cells | **8.0** | **8.0** | 13.0 | 9.0 | 38.0 |
| scrolling | **16.0** | 40.0 | 21.0 | 95.0 | 68.0 |
| scrolling_bottom_region | 16.0 | **13.0** | 26.0 | 42.0 | 75.5 |
| scrolling_bottom_small_region | 31.5 | 30.0 | **25.0** | 33.0 | 83.0 |
| scrolling_fullscreen | 7.0 | **6.0** | 10.0 | 22.0 | 31.0 |
| scrolling_top_region | 44.0 | 43.0 | **24.0** | 36.5 | 74.0 |
| scrolling_top_small_region | 31.0 | 27.0 | **23.0** | 33.0 | 82.0 |
| sync_medium_cells | **10.0** | **10.0** | 14.0 | 16.0 | 52.0 |
| unicode | 10.0 | **7.0** | **7.0** | 8.0 | 24.0 |

### 4.5.2 against 4.6.0 on the same machine

The installed, notarized 4.5.2 against the same `88894429` build, as a paired
A/B (`--kettle-b`) at a soft limit of 1,048,576 descriptors, the limit a shell
started from VS Code or another Node-based tool passes on. Ratios are the median
paired B/A with a 10,000-resample bootstrap 95 % interval. Every idle sample was
taken with the window frontmost.

| metric | 4.5.2 | 4.6.0 | change (95 % CI) |
|---|---:|---:|---|
| time to window | 314.8 ms | 199.6 ms | −39 % (−36 to −40 %) |
| time to shell | 391.4 ms | 273.1 ms | −31 % (−29 to −46 %) |
| idle memory | 348.8 MiB | 35.7 MiB | −90 % (−90 %) |
| idle CPU | 2.35 % | 0.003 % | −99.9 % (−99.9 %) |
| idle wakeups | 4.1 /s | 1.3 /s | −68 % (−66 to −69 %) |

Three changes produced this:

- **Spawns no longer sweep the descriptor limit (#339).** Before `exec`, the
  child marked every descriptor number up to the soft limit close-on-exec, one
  `fcntl` each. At 1,048,576 that was about 100 ms per pane. On macOS the child
  now asks the kernel which descriptors are open and marks only those, and the
  limit no longer shows: alternating startup runs of the same build measured a
  time to window of 192.5 and 191.9 ms at 256 against 197.4 and 189.8 ms at
  1,048,576.
- **The idle process scan reads only pane processes (#341).** SSH and
  shell-directory detection refreshed argv and cwd for every process on the
  machine, about 600 here, on each redraw; a blinking cursor redraws twice a
  second. It now walks each pane's own process tree through libproc.
- **The cursor stops blinking after 10 s without activity (#347).** While a
  window presents frames, even just a blink, macOS keeps about 310 MiB of Metal
  driver memory allocated to it, counted in `phys_footprint` but not in
  resident size. A window that stops drawing releases it. The timeout is
  configurable, and `0` restores the old endless blink.

### Reading the losses

- **Kettle leads 1 of the 12 vtebench benchmarks, ties for the lead in 3, and
  trails in 8.** It leads `scrolling`, at 16 ms to Ghostty's 21, and ties
  Alacritty on `light_cells`, `medium_cells` and `sync_medium_cells`. The
  widest gaps are the scroll-region benchmarks, which Ghostty leads:
  `scrolling_top_region` takes 44 ms to Ghostty's 24, and the two small-region
  benchmarks 31 and 31.5 ms to 23 and 25. `unicode` takes 10 ms to 7, and
  `cursor_motion` 16 to Alacritty's 12. In `dense_cells`, 26 full grids with
  new colors and attributes in every cell, Kettle is 2nd at 23 ms to
  Alacritty's 21.
- **Time to shell trails WezTerm.** Kettle's shell starts in 256.0 ms to
  WezTerm's 226.2, although the two windows appear within 1.4 ms of each other.
- **Idle wakeups trail Alacritty and kitty.** A frontmost idle Kettle window
  wakes 1.3 times a second, against Alacritty's 0.5 and kitty's 0.6.
- **Memory right after a flood is the cost of the blinking cursor.** The
  sample comes 3 s after the flood ends, about 3.5 s after launch, which is
  inside the 10 s blink window that starts when the window takes focus. So
  Kettle is still blinking and still holds the Metal memory. In a separate
  probe of the same flood, sampled past the timeout, Kettle settled at 57 and
  70 MiB 13 s after the output ended and at 53 and 64 MiB after 25 s, in two
  runs, below Alacritty's and WezTerm's figures at 3 s. Alacritty and WezTerm
  do not blink by default, so they had released it by the 3 s sample.

### What this measurement does NOT say

- **Input latency was not measured.**
- **Terminal.app and iTerm2 are not in the field.** The standing tool starts
  each terminal's own binary with a command to run, and sets the grid through
  flags or a config file it writes. It has no launch path for Terminal.app or
  iTerm2.
- **Kettle's grid is 123x35, not 120x36.** `window-width` and `window-height`
  are converted to pixels with an 8×16 px baseline before font metrics exist,
  so the request lands 0.35 % short in cell count. Every other terminal reports
  exactly 120x36.
- **WezTerm was not frontmost.** Its window was behind another app at the end
  of all five idle rounds. Its default cursor does not blink, so focus should
  not change its figure, but it was not measured frontmost. One Alacritty
  round and one Ghostty round also ended behind another app; their medians
  above use the frontmost rounds.
- **One machine, not idle.** The load average was 3.2 at the start of the
  standing, 3.3 at the start of the vtebench rerun, and 5.1 at the start of the
  A/B. Absolute startup times also shift
  between runs in ways load does not explain: the same build took 161.3 ms in
  the standing and about 192 ms in the later descriptor-limit runs, which
  launched only Kettle and started at a lower load (2.6 and 2.8 where
  recorded). Compare terminals within one table, where every round interleaves
  them under the same conditions.

## Unreleased — macOS comparator, first measured standing

**Superseded by the 4.6.0 standing above.** This comparator polls for
completion every 100 ms, so its timings move in steps of about 100 ms, and it
reports maximum resident size, which leaves out GPU driver memory. In the A/B
above, an idle 4.5.2 window was 101 MiB resident while its footprint, the
figure Activity Monitor shows, was 349 MiB. Its figures stay here as the record
of what was measured then, but its memory conclusion does not hold: resident
size hid the Metal driver memory that Kettle's endless cursor blink kept
allocated until #347.

The first macOS comparison Kettle has ever had. Windows and Linux comparator
legs existed; macOS did not, so no claim about Kettle's standing among macOS
terminals could be checked. `scripts/perf/macos-compare.sh` (`just macos-perf`)
closes that gap.

Host: **Apple M5 Max, 18 cores, 48 GB, macOS 26.6.1 (build 25G76, Darwin
25.6.0)**. 7 runs with 2 warmups per timing workload; Kettle built `--release`.
Every peer launched by an empirically verified command form; peers that could
not be driven are recorded as skips with reasons rather than dropped.

Peer builds measured, since a benchmark without them is not reproducible:

| terminal | version |
|---|---|
| Alacritty | 0.17.0 (94e7c88), Homebrew cask |
| kitty | 0.48.2 |
| WezTerm | 20240203-110809-5046fc22 |
| Terminal.app | macOS 26.6.1 system build |
| Ghostty, iTerm2 | not measured — see the skips below |

Measured against the **binary actually being released**, not an earlier commit.
The updater carried a production change after the first measurement, so rather
than argue it could not touch these paths, the comparator was simply re-run.

| metric | kettle | rank | field |
|---|---|---|---|
| startup | 0.336 s | **3 / 5** | wezterm 0.228, alacritty 0.233, **kettle**, kitty 0.551, terminal 1.017 |
| ascii flood | 0.339 s | **3 / 5** | alacritty 0.228, wezterm 0.233, **kettle**, kitty 0.662, terminal 1.102 |
| ansi/underline flood | 0.559 s | **3 / 5** | alacritty 0.450, wezterm 0.450, **kettle**, kitty 0.871, terminal 1.264 |
| max RSS | **105.9 MiB** | **1 / 4** | **kettle**, wezterm 111.9, kitty 122.3, alacritty 127.4 |
| idle CPU | **0.00 %** | **1 / 5** | **kettle**, alacritty, kitty, terminal, wezterm — all 0.00 % |

**Top-half on 5 of 5 eligible metrics**, and outright first on two of them.

Every number above comes from one run of `just macos-perf`, so the table is
reproducible as a whole rather than assembled from several.

### One rank moved when the peer binary changed, and it is worth saying why

An earlier run recorded the ansi/underline flood at **2 / 5**, with Kettle at
0.543 s ahead of Alacritty's 0.548 s. That run could not use Alacritty's
Homebrew cask — it would not open a window — so it measured a build made from
source. The cask now launches (0.17.0) and posts **0.450 s** on the same
workload, which puts Kettle third rather than second.

The honest reading is that the earlier second place was an artifact of the peer
build, not a Kettle regression: Kettle's own figure moved only 0.543 → 0.559 s
across the two runs, well inside the spread of a machine that is not idle. The
table above uses the cask, because that is what a user comparing terminals on
macOS would actually install.

### The memory result overturns what the Windows numbers implied

`docs/PERFORMANCE.md`'s Windows section records Kettle at ~335 MB against
Alacritty's ~148 MB, and attributes ~182 MB of it to the DX12 shader compiler
being loaded and run for the first time — "not an allocation Kettle makes."

That attribution predicted the gap would not transfer to Metal. It did not.
On macOS Kettle is the **lightest** terminal measured, at 105.9 MiB against
WezTerm's 111.9, kitty's 122.3 and Alacritty's 127.4. The same binary, the same
workload, the opposite ranking — because the cost was never Kettle's.

Three separate comparator runs agree on both the value and the ordering: 103.7,
103.9 and 105.9 MiB, Kettle first every time. The spread across runs is smaller
than the gap to second place, so this is not a single lucky sample.

### Idle CPU was the one loss, and finding out why was the point

The first run measured Kettle at **2.60 %** while every competitor measured
**0.00 %** — the only metric it lost, and a regression against its own 0.0000 %
on Windows. The comparator existed to surface exactly that.

The cause was a feedback loop Kettle created against itself, not a busy timer.
Cursor blink — the obvious suspect — was ruled out by measurement: disabling it
still read 2.6 %, while disabling only the remote-command watcher read 0.0 %. A
symbolized sample gave the chain:

    user_event -> poll_pending_remote_commands -> claim_remote_command_batch
      -> open_private_file -> fchmod

The private-file helper called `fchmod(0600)` unconditionally, **including when
the file was already 0600**. macOS FSEvents reports that no-op chmod as both
`INODE_META_MOD` and `ITEM_MODIFIED`, so the watcher woke for the event it had
just caused — hundreds of self-events per second on an idle window.

Hardening now runs only when the mode is not already exactly `0600`; every
ownership, regular-file, hard-link and special-permission check is unchanged.

    before: 2.8, 2.7, 2.6, 2.6, 2.4 %   median 2.6 %
    after:  0.1, 0.0, 0.0, 0.0, 0.0 %   median 0.0 %

A live `--remote-send` is still consumed in 20.3 ms, so responsiveness was not
traded for the idle number. The table above is the re-run after this fix.

### What this measurement does NOT say

- **Input latency was not measured.** Driving keystroke-to-paint across
  AppleScript-only terminals is its own problem and is deliberately out of scope.
  Its absence is not a pass. This matters, because input latency is Kettle's
  strongest published result on Windows and it is unverified here.
- **Ghostty is missing from every metric.** It measured fine during harness
  development, then stopped launching a window on this machine entirely — it
  answers `--version` but `open -a Ghostty` will not start it. That is a peer
  environment fault, not a Kettle or harness fault, but it removes Kettle's
  closest architectural peer from the field and the numbers above are weaker for
  it. Re-run on a machine with a healthy Ghostty before treating the ranking as
  settled.
- **iTerm2 is missing.** Its AppleScript interface times out on this machine
  (AppleEvent −1712) through `create window`, `write text`, and `open -a` alike.
- **Terminal.app has no RSS figure**, because `/usr/bin/time -l` would measure
  `osascript` rather than the detached process it spawns.
- **Alacritty is the Homebrew cask, 0.17.0, and it is ad-hoc-signed.**
  `codesign -dv` reports `flags=0x2(adhoc)`, and Homebrew has deprecated the cask
  for exactly that Gatekeeper failure mode, disabling it on 2026-09-01. During
  harness development it would not open a window at all and had to be built from
  source; it launches now. That instability is the reason the ansi-flood rank
  differs between runs, and it is worth noting that the failure mode Alacritty is
  living with here is precisely the one PR #156 exists to prevent for Kettle.
- The machine was not idle. Apple's `MediaAnalysis` and `replayd` daemons were
  active throughout. Kettle's own run-to-run variance was small (startup stddev
  ~0.003 s), and all peers shared the same conditions, but these are not
  quiet-machine numbers.

A metric counts only when Kettle **and at least one real competitor** were both
measured, so the harness cannot certify a standing it did not actually measure.
Five of five metrics were eligible here; none were excluded for lack of a
competitor.

## Unreleased — context-menu interaction latency

Context-menu row hover used to take the full frame path: every pointer crossing
locked and copied all visible terminal grids, ran terminal maintenance, and
forced both glyphon text renderers to prepare because any open overlay marked
the whole text frame dirty. On a high-DPI 5120x2160 desktop that work sits
directly on the input-to-present critical path.

Menu-only redraws now validate and reuse the pooled pane snapshots by pane id,
output generation, grid dimensions, and order. The fast path performs no
terminal mutex acquisition or viewport copy; a cursor-blink bit captured in the
snapshot avoids hidden locks in both overlay construction and the event-loop
blink scheduler. Opening a menu cancels any pointer gesture that could otherwise
change terminal selection or scrollback without advancing output generation.
Full non-output frames also no longer lock every pane merely to poll scrollback
depth: tab activity and `scroll-on-output` follow the reader's lock-free output
generation. The terminal grid is locked only when that opt-in scroll behavior
must move a pane after real output, and in-place/alternate-screen updates now
count correctly instead of being invisible to a history-growth proxy.
The renderer hashes menu text and layout separately from its highlighted row,
so hover reuses the main, menu, and stable block-cursor text vertices. It still
walks the cached cells and rebuilds/uploads the frame's quad batches; this is a
snapshot-and-text fast path, not a retained scene graph. Output, resize, pane
reorder, or an active gesture fails closed to the full path; menu text, theme,
enabled-state, anchor, and scroll-window changes force text preparation without
recapturing an otherwise-current terminal snapshot. Cross-terminal
frame-latency numbers belong to the machine-local benchmark artifact and are
not claimed by portable unit tests. Menu width is measured in Unicode display
columns and truncated at grapheme boundaries. Drawing, pointer hit-testing, and
agent geometry use one clamped panel height, so a partially clipped row cannot
be activated through otherwise blank bottom pixels. Pointer hit-testing streams
row kinds instead of allocating a temporary vector, and wheel-scroll clamping
computes the final fitting suffix in one reverse pass. Both remain O(items) for
the theme picker's 533 rows, which share the menu panel.

The remote-context poll submits the newest roots for all panes and windows to
one background worker. A single-slot wake plus replaceable pending/result state
coalesces bursts; process enumeration and procfs I/O never run on the winit
thread, and a completion event repaints affected idle windows. Per-pane
detection reuses scanner-owned BFS queue and visited storage. Linux follows
bounded `task/*/children` edges (including non-leader thread children), charges
all attempted reads to a 4 MiB aggregate ceiling, and caps nodes, task files,
argv count, decoded argv bytes, and scan time (25 ms). Oversized, budget-limited,
or deadline-limited scans never replace the last complete applied state. It
reads `/proc/<pid>/cwd` only for the selected local foreground pid; detected
remotes, direct nonlocal clients, and nested WSL sessions never install a
misleading host cwd. Split/duplicate reads the latest foreground-shell result
from this cache instead of scanning on the input path.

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

## v2.25.1 — grid cursor-blink regression fix

The grid renderer fix keeps cell-locked pane glyph uploads on their own damage
gate. Cursor blink no longer participates in that gate: a blink updates cursor
quads and the separate cursor-glyph pass only, while pane text/style/geometry
damage still refreshes grid glyph instances. This preserves the v2.25.0 idle
intent (no full pane glyph re-upload for a blink) and closes the prompt-glyph
disappear/reappear regression covered by the new offscreen `➜  ~` pixel test.

This release also makes `gpu-power-preference = auto` the default again. That is
the least surprising cross-platform policy: single-GPU machines report their
only adapter without pretending a discrete GPU was selected, while hybrid
laptops can still opt into `high` for dedicated-GPU headroom or `low` for
integrated/battery-friendly startup.

**Ubuntu local desktop smoke, v2.25.1 snapshot**
(`kettle 2.25.1 (5596f3aabbb7)`, `text-renderer = grid`,
`gpu-power-preference = auto`, timing medians over 3 Hyperfine runs with 1
warmup, RSS medians over 3 `/usr/bin/time -f %M` runs, real X11/Wayland
desktop):

| workload | kettle | Terminator | Ghostty | Alacritty |
|---|---:|---:|---:|---:|
| launch terminal, run `/bin/true`, close | 167 ms | 324 ms | 481 ms | 148 ms |
| launch terminal, print ~4 MiB ASCII, close | 282 ms | 394 ms | 562 ms | 257 ms |
| launch terminal, print 35k SGR/underline lines, close | 311 ms | 482 ms | 580 ms | 274 ms |
| max RSS while printing ~4 MiB ASCII | 140.7 MiB | 72.7 MiB | 168.3 MiB | 109.2 MiB |

These are smoke numbers rather than a full latency suite, but they exercise the
current release binary on the adapter the default policy chooses on this
machine. Kettle beats Terminator and Ghostty on startup, plain ASCII flood, and
SGR/underline flood timing probes; it remains close to Alacritty for the flood
paths. The RSS row is advisory evidence: Kettle is below Ghostty for this
lifecycle and above Terminator/Alacritty, so memory work remains open. The JSON
for this run is under `target/perf-results/linux-local-20260618-0025/`.
The same run recorded Kettle-only live control-plane medians of 21.0 ms for
resize settle, 33.0 ms for page-up scrollback navigation, and 33.9 ms for
page-down scrollback navigation.

**Memory follow-up, 2026-06-18 (`13ffdda` → local font-source patch).** The
bundled JetBrains Mono Nerd Font faces are still embedded for out-of-box
AstroNvim/Neovim icon coverage, but `fontdb` now receives the embedded
`&'static [u8]` faces through `Source::Binary(Arc<...>)` instead of cloning each
face into a fresh `Vec<u8>`. On this Ubuntu/Iris Xe machine, the same Kettle-only
ASCII-flood lifecycle dropped grid-mode max-RSS from a pre-change median of
about **138.6 MiB** to **136.5 MiB**. Legacy mode measured the same shape
at **136.1 MiB**, confirming the remaining gap is not grid-renderer-specific.
Forced software Vulkan stayed materially worse at **160.2 MiB**. This closes the
duplicated-font-bytes footgun, but Kettle still remains above Terminator on RSS,
so the newly added byte-budget scrollback cap still needs a refreshed RSS pass;
atlas bounds and GPU buffer residency remain the next memory levers after that.

Reproduce and gate this Ubuntu peer comparison with:

```sh
just linux-perf
# or:
scripts/perf/linux-compare.sh --runs 7 --out-dir target/perf-results/linux-v2.25.1
```

The script writes Hyperfine JSON for startup, ASCII flood, and SGR/underline
flood timing probes, advisory `linux-rss-flood.json`, advisory
`linux-kettle-live.json`, and `linux-score.json`. It fails if Kettle is slower
than Terminator or more than 10% slower than Ghostty on any cross-terminal
timing workload. The Kettle-live probe launches a real grid-renderer window,
times `resize_window` until `ui_geometry` settles, generates underlined
scrollback content, and times `scroll_page_up/down` viewport movement. Those
live medians include `kettle ctl` round-trip overhead and are Kettle-only
regression evidence until a reliable peer-terminal GUI driver is added. The
whole Linux suite is desktop-local by design because it needs installed GUI
terminal peers and a real X11/Wayland session.

## v2.25.0 — cell-locked glyph rendering: no hot-path regression

The cell-locked glyph pipeline (`text-renderer = grid`, the new default) replaces
glyphon's per-pane `Buffer`/`prepare` for pane text with `emit_pane_glyphs` + an
instanced glyph pass. The concern was the render hot path, so it was measured
directly. The pane-shaping cache (`pane_line_keys`) and the lock-free snapshot
pipeline are unchanged, so PTY parsing (the throughput path) is untouched by
design — and the measurements bear that out.

**Throughput — grid vs legacy, same release binary, both orderings** (Surface
Book 3, discrete GPU per the live config; the archived
[`throughput.ps1`](https://github.com/Reddimus/kettle/blob/v3.3.0/scripts/perf/throughput.ps1), MB/s,
median of 5). Run-to-run variance was ~10 % and the *second* run of each pair was
always faster regardless of mode (GPU clock warm-up), so the orderings are
averaged to cancel that bias:

| payload | grid | legacy | Δ |
|---|---|---|---|
| ascii | 1.45 | 1.54 | −6 % |
| sgr-heavy | 1.15 | 1.23 | −6 % |
| unicode/CJK | 2.58 | 2.63 | −2 % |

The deltas sit inside the ±10 % inter-run noise — i.e. **no significant
throughput regression**. (The absolute numbers are well below the v2.21.x
integrated-GPU figures below because the live config pins the discrete NVIDIA
`gpu-power-preference = high`, which trades cold-start + flood throughput for the
discrete path — a config choice, not a code change.)

**Idle CPU** (60 s, blinking cursor, solid background): **4.56 %** in grid mode —
unchanged from the v2.21.0 present-bound floor (~3.8 %), confirming that the grid
path's per-blink re-emit costs essentially nothing (it runs on the same
`need_prepare` damage gate as the glyphon prepare it replaces). **Fresh working
set** 293 MB (≈ the 307 MB documented below). **Startup** is unchanged in
character — discrete-GPU-wake-dominated (~2–3 s on this dual-GPU laptop); the new
pipeline adds only a single shader-module compile + two small atlas textures at
`Renderer::new`.

Net: kettle remains a throughput-and-footprint competitor (beats WezTerm, trades
with Alacritty, behind Windows Terminal's shared-process model), and the
cell-locked renderer is at parity with the path it replaces.

## v2.23.x — re-verification + the animated-background idle fix

Re-ran the archived
[`perf-all.ps1`](https://github.com/Reddimus/kettle/blob/v3.3.0/scripts/perf/perf-all.ps1)
against **Alacritty** and **WezTerm**. The archived
[`score.ps1`](https://github.com/Reddimus/kettle/blob/v3.3.0/scripts/perf/score.ps1)
is the committed "kettle in the top half" gate.

**Throughput is unchanged and still leads the dedicated competitors.** The
v2.23.x changes (the wallpaper render pass, the GPU-default flip) don't touch the
PTY parse path, and a re-run confirmed it — kettle **beats Alacritty and WezTerm
on all three payloads** (ascii / sgr / unicode), behind only Windows Terminal's
shared-process class. See the v2.21.1 table below for the calm-machine numbers
(the re-run was on a dev box loaded with this very session + a dozen MCP
processes, which depresses every terminal's absolute numbers but preserves the
ranking: kettle 4.32 / 3.67 / 6.99 vs Alacritty 2.48 / 2.57 / 5.24 and WezTerm
2.83 / 2.51 / 4.75 MB/s).

**Animated-background idle fixed (the real find).** An animated `background-image`
was repainting at a fixed 30 fps regardless of the GIF's own frame rate — and,
worse, `request_redraw` was called *level-triggered* every event-loop iteration,
so winit redrew continuously (vsync-bound). Measured **~55–60 % of a core** idle
while a focused animated wallpaper was visible. The fix makes the bg redraw
**edge-triggered** (request a redraw only when the displayed frame index changes)
and wakes the loop at the GIF's own frame boundary (`bg_next_frame_ms`) — so it
repaints at the GIF's fps, not 30 fps. Measured **20.9 %** for the same 8 fps
loop (~2.7× less), and a non-animated background or solid theme stays at the
~3.8 % present-bound idle from v2.21.0. Animating a full-surface wallpaper still
costs one `present()` per frame (inherent to a wgpu flip-model swapchain); the
fix removes the *wasted* repaints, not the necessary ones.

**Honest weak axis: cold start.** kettle's wgpu device + pipeline + font init
makes startup ~1 s on the integrated GPU and ~1.9–2.2 s on the discrete one —
slower than Alacritty/WezTerm/WT (~0.26–0.48 s). The v2.23.0 **default flip to
the discrete GPU** (more render headroom for wallpapers/large windows) widened
that gap by ~1 s at the time; current v2.25.1 builds default back to
`gpu-power-preference = auto`, with `low` available for an explicit integrated
adapter preference and `high` for dedicated-GPU headroom. So on the
equal-weighted `score.ps1` composite (throughput + startup + idle + memory),
kettle leads on throughput and on memory-vs-WT but trails on startup; it is a
**throughput-and-footprint leader, not a cold-start leader**.

## v2.20.0 — the cross-terminal benchmark harness + the perf overhaul

v2.20.0 added the committed harness this doc previously listed as an open
follow-up (`scripts/perf/` — one pinned methodology applied to every
terminal) and a seven-part performance overhaul driven by what it measured.
All numbers below: Surface Book 3 (Intel Iris Plus, Win11 26200), release
builds, identical 1280×800 windows, medians of 5 runs, deterministic
generated payloads written from *inside* each terminal in 32 KiB chunks
(the termbench principle — the terminal's own parse+render path is the
bottleneck being measured, not a pipe).

### Throughput (parse + render under flood)

| payload | v2.19.0 | v2.20.0 | **kettle v2.21.1** | Windows Terminal | Alacritty 0.17 | WezTerm |
|---|---:|---:|---:|---:|---:|---:|
| ascii (16 MB) | 0.55 | 1.90 | **4.57 MB/s** | 4.33 | 3.59 | 2.56 |
| sgr-heavy (6.1 MB) | 0.42 | 1.63 | **3.70 MB/s** | 4.12 | 3.06 | 2.67 |
| unicode/CJK (4.3 MB) | 0.80 | 3.48 | **7.00 MB/s** | 9.04 | 5.79 | 5.03 |
| post-flood working set (terminal+conhost+shell) | 241.5 MB | 485.7 MB | 638.1 MB | 2977.7 MB | 396.6 MB | 411.4 MB |

**v2.21.1 is 2.0–2.4× faster than v2.20.0** and flips kettle from *last* of these
four to **#1 on ascii (4.57 > WT 4.33 > Alacritty 3.59 > WezTerm 2.56)** and **#2
on sgr/unicode** — beating Alacritty and WezTerm on all three payloads, behind
only Windows Terminal (and only on sgr/unicode; WT runs in a shared
`windowingBehavior = useExisting` process, so its "terminal" is a different
measurement class). The win came from the v2.21.1 **adaptive output-paint
budget**: under a sustained flood kettle painted at 60 fps, grabbing each pane's
`Term` mutex ~60×/s for an O(cells) snapshot — the same lock the PTY reader needs
to parse — so on a CPU-contended box the parser was starved. Stretching the paint
budget to 30→20 fps during a flood (content is unreadable scrolling anyway; a
brief burst and all keystroke echo stay at 60 fps) hands the lock and cores back
to the reader. The post-flood working set rose (faster consumption accumulates
scrollback sooner — the byte-budget-scrollback cap and atlas-bound follow-ups below
address it); it still stays ~4.7× leaner than Windows Terminal under the same
flood.

Earlier honest position (now superseded by v2.21.1): at v2.20.0 kettle was last
of the four, ~1.3–2.5× behind, with row-damage tracking listed as the lever.
Adaptive flood-throttling captured most of that gap without the full row-damage
rewrite, which remains the tracked lever for closing the residual WT sgr/unicode
gap and for steady (non-flood) render cost.

What the overhaul changed (each lands with a regression guard):

1. **Lock-free rendering (P2)** — the renderer previously held every
   pane's terminal mutex across the whole GPU frame (shaping +
   `get_current_texture` + present), starving the PTY reader. It now
   works from a pooled `PaneSnapshot` captured under the lock in
   microseconds.
2. **Per-line shaping cache (P1)** — cosmic-text re-shaped 100 % of the
   visible viewport on every painted frame (`set_rich_text` resets all
   lines). Pane text now keeps one `BufferLine` per grid row keyed by its
   content; an idle blink frame re-shapes zero rows, a cursor move one.
   Chrome labels (titlebar/tab/status, and quick-select hints since
   v2.38.2) gained the same equality gates.
3. **SIMD extractor (P3)** — the image-protocol front stage walked the
   stream byte-by-byte; it now `memchr`-scans to the next ESC/ST/BEL and
   bulk-copies plain runs. `cargo bench -p kettle-vt` pins it (the first
   criterion benches in the repo).
4. **Wakeup dedup (P4)** — floods enqueued one event-loop wakeup per
   64 KiB read; a per-pane atomic gate now allows one pending wake while
   renderable, retains paint damage while hidden or recovering, and publishes
   one restore paint wake. An opt-in recorder/Lua output sidechannel keeps
   transport wakes serviceable while hidden so its bounded queue drains, but
   visibility/recovery guards still prohibit presentation. A per-window paint
   state machine keeps failed presents retryable without a zero-delay wake
   loop.
5. **Recorder batching (P5)**, **link-scan debounce (P6)**, **session-log
   lock skip (P7)** — per-frame/per-read costs off the hot paths.

### Startup, idle CPU, memory at rest

| | kettle v2.19.0 | **kettle v2.20.0** | Windows Terminal | Alacritty | WezTerm |
|---|---:|---:|---:|---:|---:|
| spawn → first visible window (median of 5) | 2189 ms | 2202 ms | 268 ms¹ | 277 ms | 506 ms |
| fresh working set (tree) | 306.9 MB | 306.8 MB | —¹ | 201.7 MB | 166.7 MB |
| idle CPU, 60 s, cursor blinking | 55.89 % | **28.28 %** | —¹ | 0.36 % | 0.52 % |

¹ Windows Terminal on this machine runs `windowingBehavior = useExisting`:
`wt.exe` opens a window inside the already-running process, so its
"startup" is not a cold process start and its working set / idle CPU are
not attributable to one window (the harness deliberately refuses to
measure or kill a shared instance).

The idle cost **halved** (the P1 cache removed the full-viewport reshape
that ran on every blink frame) but remains far above Alacritty/WezTerm:
each blink frame still rebuilds the full quad list and glyphon vertex
data. The fix is row-level damage tracking + persistent GPU cell buffers
— the tracked follow-up below. Startup (~2.2 s) is GPU-adapter init +
the embedded font set + 500 themes, untouched by this change and now tracked
with a number against it.

### Input latency

The archived
[`latency.ps1`](https://github.com/Reddimus/kettle/blob/v3.3.0/scripts/perf/latency.ps1)
uses SendInput to send a key, then polls
client-only `PrintWindow(PW_RENDERFULLCONTENT)` until the pixels change beyond
an auto-calibrated blink-noise floor. Capture cost bounds resolution at
~5–15 ms, so these are **comparative between terminals captured the same
way**, not absolute input-to-photon numbers. The probe requires an
INTERACTIVE session: Windows does not let a background process steal
foreground, and the script refuses to inject keystrokes unless the
spawned terminal verifiably holds focus. In the autonomous v2.20.0 run
only WezTerm took foreground — its guarded 20-sample dataset is in
`target/perf-results/v2.20.0/latency.json` (median ≈116 ms by this
capture method) — while kettle, Windows Terminal and Alacritty failed
the foreground guard, so no cross-terminal comparison is published; that
needs an interactive session.

### Historical methodology

Run the archived PowerShell commands from the
[`v3.3.0` performance tree](https://github.com/Reddimus/kettle/tree/v3.3.0/scripts/perf),
not from a 4.0 checkout.

The prior release baseline must first be acquired and pinned with the
`-KettleCandidate baseline`, `-KettleExe`, `-SkipKettleBuild`,
`-ExpectedKettleCommit`, and `-ExpectedKettleSha256` arguments documented in
the archived `scripts/perf/README.md`. The orchestrator builds
the current candidate, creates and locks isolated configs, and runs probes in
the pinned order. Do not replace it with direct probe invocations when
interpreting the historical results. The archived manifest-only mode validated
discovery and schema paths only. It did not exercise a native GPU window or
physical-display interaction.

### Retired Windows performance gate

The planned Windows performance gate required a sanitized bundle derived from a
clean same-machine release run. It excluded advisory Windows
Terminal and uses paired bootstrap intervals against the four isolated peers.
It requires at least three confirmed primary peer wins, at most one confirmed
loss, all throughput rounds positive after the 5% margin, bounded drift, both
context-menu legs, vtebench, two-screen monitor-transition evidence, and stable
start/end display topology. Uncertain evidence never contributes a confirmed
win, but an unused fourth metric or peer may be uncertain under those explicit
3-of-4 and 3-of-4-peer count rules. When a compatible baseline is supplied,
every required Kettle metric must be non-inferior; missing or uncertain
baseline evidence fails closed.

For monitor-transition evidence, every eligible display pair is ranked by
meaningful DPI, refresh, and screen/working-area size contrast, with an ordinal
device-pair tie-break. The scorer reconstructs that ranking from start topology
and validates exact closed/open sample keys, alternating endpoints, captures,
DPI/refresh readings, menu state, stable geometry, and all raw-derived
summaries. Each state and the combined result must keep p95 at or below 1000 ms
and maximum at or below 2000 ms; all six summaries must also remain within
`max(100 ms, 25% of baseline)` against the mandatory same-machine baseline.
Fresh-memory and idle-CPU evidence likewise requires unique,
nonoverlapping included/excluded PID sets and identical included membership
before and after the idle interval.

Linux desktop performance work should also run `just linux-perf` when Terminator
and Ghostty are installed. That gate is intentionally narrower than the Windows
suite, but it directly protects the Ubuntu requirement that Kettle beat
Terminator and stay close to Ghostty on launch, ASCII-flood, and SGR/underline
flood probes. The same run now records Kettle-only live resize and underlined
scrollback-navigation medians; these fail the run if the UI state does not move
correctly, but remain advisory for speed until equivalent Terminator/Ghostty
automation exists.

### v2.21.0 — startup 2.2× faster, damage-aware idle, corrected root causes

v2.21.0 corrected two root-cause attributions this doc previously got wrong, by
*measuring* instead of guessing:

- **Startup was discrete-GPU wake, not "500 themes."** The 500 bundled themes
  cost zero startup time (they are parsed lazily — only the active theme parses
  at boot). The real ~1.5 s cost was `Renderer::new` requesting the wgpu adapter
  with `PowerPreference::HighPerformance`, which on this dual-GPU laptop wakes
  the **discrete NVIDIA** from its low-power state. Defaulting to the low-power
  (integrated) adapter cut **spawn → first-visible-window from 2202 ms to
  ~999 ms (median of 5)**. The then-new `gpu-power-preference` key (`low`
  default at v2.21.0 | `high` | `auto`) let a discrete-only/desktop user opt
  back in; current releases default to `auto`. Trade-off: the
  integrated adapter's buffers live in **system RAM**, so the measured fresh
  working set rose from 306.8 MB (discrete, GPU memory hidden in VRAM) to
  ~471 MB (integrated, GPU memory now counted) — an honest number, comparable to
  how Alacritty/WezTerm are measured.

- **Idle CPU is `present()`-bound, not `prepare`-bound.** With a blinking cursor
  idle CPU is ~3.8 % (down from 28 % via the deadline-scheduled blink). The
  residual is the **two vsync `present()`s per second a blinking cursor
  requires** on the integrated GPU — *not* glyphon `prepare`. v2.21.0 still adds
  damage-aware rendering (an idle frame skips the whole-viewport `prepare`
  + `atlas.trim` when no row reshaped, no chrome label changed, and no overlay
  is open; the block cursor's inverted glyph is drawn in a dedicated 1-glyph
  pass so a blink leaves the pane buffer byte-identical) — this is the right
  damage architecture and pays off on larger grids / faster GPUs / battery, but
  on this small-window, present-bound benchmark it does not move the number.
  Sub-1 % idle would require not presenting per blink (e.g. a cursor-only
  partial update), which a full-surface wgpu swapchain cannot express.

Other v2.21.0 renderer trims: only the Regular font face loads at boot (Bold /
Italic / Bold Italic defer to first styled text); pane text/title caches are
keyed by process-global pane id (preserved across tab moves / split reorders);
visible windows reveal as soon as the surface is configured; cursor blink wakes
at the configured half-period deadline.

### Known follow-ups (tracked)

- Throughput row-level damage + persistent GPU cell buffers: capture and upload
  only changed rows, shrinking the per-frame snapshot lock-hold that contends
  with the PTY parser under flood. v2.21.0 landed the *idle*-side damage gate (skip
  `prepare` when nothing changed); the *flood*-side capture/upload damage is the
  remaining piece and the lever most likely to close the throughput gap.
- Glyph-atlas growth under sustained unicode flood (the post-flood WS
  delta above) — bound with an LRU / size cap.
- Byte-budget scrollback now has an initial `scrollback-bytes` cap: Kettle keeps
  the legacy `scrollback` line-count key and derives the effective history line
  limit from the byte budget, including the visible screen. Follow-up: rerun the
  Linux peer RSS matrix and Windows/WSL checks with the default 10,000,000-byte
  cap.
- Bundled font duplicate-copy fixed after `13ffdda`: embedded faces are now
  registered with `fontdb::Source::Binary(Arc<&'static [u8]>)` instead of
  `.to_vec()` copies. Keep this as a regression invariant because reverting it
  quietly adds resident heap copies for Regular at startup and Bold / Italic /
  Bold Italic when styled text first appears.

---

## Historical numbers (v1.x — kept for reference)

Real measurements from kettle's release binary, captured across two
reference platforms:

- **Linux baseline** — Ubuntu, 8-core x86_64, software-Vulkan via
  `mesa-vulkan-drivers` (matches what `.github/workflows/ci.yml`'s
  `--screenshot` smoke runs on).
- **Windows 11 reference** — Surface Book 3, x64 + Intel Iris Plus
  Graphics (DX12 / Vulkan adapter via wgpu), Win11 26200.

Reproducible:
- Linux / macOS: `scripts/bench.sh` (GNU `time -f '%e %M'` based).
- Windows: the archived `scripts/bench.ps1` from
  [v3.3.0](https://github.com/Reddimus/kettle/blob/v3.3.0/scripts/bench.ps1)
  (`System.Diagnostics.Process` based; uses `PeakWorkingSet64` for peak memory,
  captured at exit).

Both scripts build a release binary if one isn't present, then run
each measurement five times and print the wall-clock + peak-memory
for each invocation.

## Numbers

### Linux baseline (v1.3.8, commit `1026858`)

> Captured at v1.3.8 (the Linux box wasn't available for a re-bench at later
> cuts). There's been no major architectural change to the render/startup paths
> since, so these may still be in the same ballpark on a current release —
> whose version may differ — but treat them as "what we measured then" and run
> `scripts/bench.sh` for a fresh data point on your own machine.

| Measurement | Value | Notes |
|---|---:|---|
| Release binary size | 24.7 MB | Includes embedded JetBrains Mono Nerd Font + ~500 themes. Trimmed ~6 MB by narrowing `image` features to PNG/JPEG/GIF (was pulling AVIF/`rav1e` + EXR + WebP + HDR + TIFF + …) and disabling `arboard`'s image-clipboard default feature |
| `kettle --version` startup | < 10 ms wall, 5.0 MB peak RSS | Cold (no warm pages); 5 runs all rounded to 0.00 s |
| `kettle --screenshot OUT.png` | ≈ 250–270 ms wall, 236 MB peak RSS | Includes wgpu adapter init, offscreen Vulkan device, font system load, full GPU text + quad pipelines |
| `kettle --screenshot-menu OUT.png` | ≈ 240–250 ms wall, 236 MB peak RSS | Same as above + the second TextRenderer / menu_quads pass; identical memory footprint, ~10 ms faster on the GPU pipeline warmup pattern |

### Windows 11 reference (captured at v1.46.0)

> Captured on a Surface Book 3 (Intel Iris Plus Graphics, x64,
> Windows 11 build 26200) the day the v1.46.0 release was cut (a fixed data
> point. To reproduce it, use `scripts/bench.ps1` from the
> [v3.3.0 source tree](https://github.com/Reddimus/kettle/blob/v3.3.0/scripts/bench.ps1),
> not a 4.0 checkout. wgpu
> picked the **Vulkan** backend (Intel driver, integrated GPU) — the
> same selection a user with the same hardware would see. Wall-clock
> via .NET `Process.ExitTime - StartTime`; peak working set sampled
> at 5ms granularity via `Process.WorkingSet64` polling (the
> `PeakWorkingSet64` property is documented in .NET but returns 0
> once the process exits on Win11; see the archived script's docstring for why
> the harness polls instead).

| Measurement | Value | Notes |
|---|---:|---|
| Release binary size | 21.3 MB (22,370,304 bytes) | `kettle.exe` MSVC release build with embedded Win11 .ico via `winresource`. Slightly smaller than the Linux x86_64 binary (24.7 MB) — likely because MSVC's `panic=abort` codegen + LTO eliminates more unwind tables than gnu-stable did in the Linux baseline build above |
| `kettle --version` startup | ≈ 95-110 ms wall, 4-9 MB peak working set | Cold process spawn floor. Higher than Linux's <10 ms because Windows CreateProcess pays Defender real-time scan + image-load overhead. After warm-cache (Defender has hashed the .exe), drops to ~50-70 ms |
| `kettle --screenshot OUT.png` | ≈ 2.1-3.0 s wall, 377-389 MB peak working set | wgpu Vulkan adapter init + offscreen device + font system load + first font-atlas glyph upload. The first run is the slowest (~3 s — Defender cold-scan); runs 2-5 settle to 2.1-2.2 s |
| `kettle --screenshot-menu OUT.png` | ≈ 2.0-2.1 s wall, 381-389 MB peak working set | Same as above + the second TextRenderer / menu_quads pass. Peak WS higher than Linux software-Vulkan (236 MB) because Windows DX12/Vulkan adapter via wgpu keeps more state resident in the process's WS than Mesa software-Vulkan does on Linux. On a real-GPU Linux box with a hardware Vulkan driver, the comparable Windows-vs-Linux number is expected to be much closer |

## What the numbers mean

- **Startup is fast.** `--version` is a single `clap::Parser::parse`
  + a `println!`; under 10 ms on Linux. Windows adds process-spawn
  + Defender real-time scan overhead the first time the .exe is
  invoked from a directory (the install advice to "add the
  unzip folder to PATH" lets Defender hash + cache the binary once,
  after which startup matches the Linux floor).
- **GPU init is the screenshot cost.** ~250 ms wall for a single
  96×28 frame is almost entirely `wgpu::Instance::request_adapter` +
  `Adapter::request_device` + the first font-atlas glyph upload.
  The live windowed run pays this *once* per session; thereafter
  every frame is a sub-millisecond redraw against the warm
  pipeline. On Windows, wgpu's DX12 backend is typically 1.5-2×
  faster than software-Vulkan on the Linux CI runner.
- **Peak RSS / working set ~ 236 MB on Linux.** Looks high for a
  terminal but is dominated by:
  - The bundled JetBrains Mono Nerd Font set (~50 MB of glyph data).
    Newer builds load Regular at renderer startup and defer Bold/Italic/Bold
    Italic until styled terminal text needs them.
  - The 500+ bundled themes (Ghostty + iTerm2-Color-Schemes set).
  - The wgpu adapter (software-Vulkan in the headless path; the
    GPU driver on a real machine pages most of this out).
  - The font atlas + glyph cache (one entry per visible glyph,
    grows on first render of each codepoint).

  A live windowed kettle session at idle measures ≈80–120 MB on the
  same machine; the headless `--screenshot` peak is an overestimate
  for the steady-state windowed case because software-Vulkan keeps
  more state resident than a hardware adapter would. Windows DX12
  pages the wgpu adapter state to GPU-private memory, so the
  Windows working-set number undercounts the "real" footprint by
  comparison.
- **Extra windows cost VRAM, not a second GPU device (v2.18.0).**
  In-process multi-window shares one `wgpu` device/queue across
  every window (the handles are ref-counted), so opening a second
  window does *not* repeat the adapter/device init above. Each
  additional window owns only its surface and text atlas: roughly
  **17–25 MB of swapchain** (resolution-dependent) plus
  **4–16 MB of glyph atlas** per window, in VRAM. The process-side
  costs that dominate the tables — font set, themes, VT state —
  are paid once regardless of window count, and the per-window
  output-generation counter means only windows with new output
  repaint.
- **Typed echo bypasses the output coalescer (v2.18.0).** PTY output
  paints are capped at one per-monitor frame budget so multi-read
  bursts (build logs, streaming output) settle into single frames. When the
  current monitor reports a usable refresh rate, the deadline reserves 250 µs
  of scheduling headroom and remains clamped to 4–33.333 ms; the fallback is
  16.667 ms. This is a scheduling policy, not a claim of lower live latency:
  the two-monitor performance campaign remains the acceptance test.
  Keystroke echo used to ride the same `WaitUntil` deadline, and
  Windows' ~16 ms timer granularity made held-key repeat visibly
  stutter; echo output now requests a redraw immediately
  (`request_redraw` is vsync-coalesced, so it can't outpace the
  display) while non-input bursts still coalesce to one paint per
  frame budget. Text and parser side channels first publish one release-ordered
  output generation and then request a per-pane atomic wake gate. That latch
  stays closed through a deferred interval; redraw reopens it immediately
  before taking the candidate-frame snapshot. If a queued wake was already
  covered by a presented frame, Kettle acknowledges and resamples it so output
  racing the rearm is retained rather than silently closing the gate.

## Reproducing

### Linux / macOS

```sh
cargo build --release -p kettle
./scripts/bench.sh
```

`scripts/bench.sh` requires GNU `time` (on macOS, `gtime` from
`brew install gnu-time`). Output goes to stdout; pipe
to a file or markdown table as you like.

### Historical Windows 11 reproduction

Use the benchmark and instructions from the
[`v3.3.0` source tree](https://github.com/Reddimus/kettle/tree/v3.3.0).
The Windows script and `just bench` recipe are not present in 4.0.

On macOS expect different numbers from the Linux baseline: startup is generally
faster on arm64, the headless GPU path uses Metal instead of software Vulkan,
and the binary size differs because the universal macOS build contains both
architectures.

## Legacy microbench exclusions

The current `scripts/bench.sh` microbenchmark and archived Windows
`scripts/bench.ps1` do not automate live peer windows, display transitions,
input latency, or GPU presentation. The retired Windows campaign described
above applied one pinned methodology to Kettle, Windows Terminal, Alacritty,
WezTerm, Rio, and Tabby. It never completed the physical-display gate required
for release evidence.

Still outside the automated release evidence are photodiode-grade
input-to-photon latency, long-duration GPU atlas/residency behavior, battery
energy, and thermal throttling. Any result from the legacy scripts is historical
or diagnostic evidence, not a substitute for a valid release-mode comparator
campaign.

## Methodology notes

- **5-run minimum.** Wall-clock and RSS both have system jitter; the
  bench scripts run each measurement 5× and emit all five so the
  spread is visible.
- **Fresh-process start.** Each invocation is a fresh `exec` /
  `CreateProcess`; we don't benchmark inside a long-lived process
  because the user pays process start-up at every launch. A new process
  does not clear the OS file or GPU driver caches, and `bench.sh` runs
  `--version` before sampling, so these are warm-cache starts, not
  first launches after boot.
- **`/usr/bin/time -v` for RSS** (Linux/macOS): `Maximum resident
  set size` reports peak resident memory in KB; we convert to MB
  in the table above.
- **`PeakWorkingSet64` for working set** (Windows): the
  .NET `Process.PeakWorkingSet64` property is populated by Win32
  `PSAPI.GetProcessMemoryInfo` and is comparable to Linux's max
  RSS — peak resident pages in physical memory for the lifetime
  of the process.
