# Profiling

Part of the [Performance overview](../PERFORMANCE.md). The `tracing` spans on the output-to-frame path and how to record them.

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
