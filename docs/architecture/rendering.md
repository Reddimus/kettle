# Rendering

Part of the [Architecture overview](../ARCHITECTURE.md). The `kettle-render` modules, the CPU and GPU backends, the render pass order and the cursor layers.

## kettle-render module map

The crate root preserves the public API through re-exports. `lib.rs` owns the
`Renderer` state and its three frame entry points. The main frame method still
coordinates chrome painting, retained text preparation, uploads and presentation
in one ordered body; extracting new helpers from that body is separate from
moving existing items.

| Module | Responsibility |
| --- | --- |
| `gpu` | Device/adapter selection, display-handle ownership, surface setup, constructors, resize and recovery |
| `backend` | The seam between building a frame and drawing it: `RendererBackend` and `preferred_backend`, the device handle and scene pass both backends share, each pipeline's GPU-or-CPU layer, glyphon's stand-ins, the CPU backend's draw list, its rasterizer (`SoftRaster`) and its window presenter seam (`CpuSurface`) |
| `cpu_raster` | Software equivalents of the eight wgpu pipelines over the same instance structs, the packed `CpuFramebuffer`/`CpuTarget` they draw into, sRGB tables and banded threads; parity-tested against lavapipe |
| `batching` | Shared pipelines, retained text damage keys, quad helpers, glyph emission and ordered scene encoding |
| `arabic_join` | Reciprocal Arabic seam ownership, base placement and coloured connector fragments |
| `terminal` | Pane projections, cell/run painting, selection/search projection, cursor glyphs, decorations and painted-card access |
| `overlays` | Tab/status bars, menus, title editing, IME projections, toasts, receipts, confirmation projections and shared overlay state |
| `update_toast` | Theme-derived toast surfaces and control contrast, using shared rounded geometry |
| `completion` | Completion projections, card layout, visible rows, selection and scroll chrome |
| `search` | Search projections, responsive bar layout, shaped editor clusters and pointer stops |
| `text_field` | Modal editor projections, clipped text slots and shared shaped paint/pointer/IME geometry |
| `settings` | Settings projections, display lines, scrolling layout and hit testing |
| `geometry` | GPU-free rectangle, viewport, placement, selection, cell-position and size-limit helpers, with focused unit tests |
| `labels` | Display-column measurement, fitting and title/path truncation |
| `fonts` | Startup font preparation, fallback selection, cell measurement, metrics and runtime font changes |
| `theme` | Chrome/terminal color derivation, contrast caching, visual bell and surface alpha policy |
| `background` | Decoded wallpaper state, bounded decode worker and animation scheduling |
| `screenshot` | Live capture requests, cancellation, bounded workers, readback, cropping and atomic persistence |
| `capture` | Synthetic screenshot scenes (`kettle --screenshot`, drawn on the configured backend: the CPU renderer by default on Linux, through `backend::offscreen`), GPU diagnostic render fixtures and the offscreen GPU self-test |
| `quad`, `glyphpipe`, `imgpipe`, `outline`, `rounded_surface`, `starfield`, `present`, `upload` | Existing GPU pipelines, presentation conversion and retained/mapped uploads; the glyph, image and starfield modules also hold their CPU twins |
| `builtin_glyphs` | Box drawing, block elements, Powerline separators, triangles and braille rasterized from each cell's pixel rectangle; stroke widths and pixel snapping |
| `chrome`, `color`, `confirm` | Existing contrast policy, terminal color resolution and final confirmation layout/text |
| `snapshot`, `cursor_policy`, `cursor_patch` | Lock-free terminal projections, cursor compatibility policy and native cursor patch rendering |
| `card_marks`, `inline_cards`, `card_scene` | Complete card marks, registered-card recognition and card draw lists |
| `bg_image`, `media_lane`, `media_transport`, `media_viewport` | Image decoding, preview lane layout/text, player chrome and zoom/pan |
| `cpu_present` (Linux) | Presents a CPU-drawn `u32` framebuffer with damage: a Kettle-owned `wl_shm` presenter on Wayland, softbuffer on X11 and as the Wayland fallback |

Existing test modules remain attached to the crate root so their test names stay
stable. The renderer source-guard helper joins the production portions of the
root and extracted modules, excluding test-only items from each file.

### Renderer backends

A `Renderer` builds every frame the same way: the instance lists for its
quad, glyph, image, rounded-surface, outline and starfield pipelines and the
text areas for glyphon. Its `RendererBackend` decides what executes them.

- **Choice.** The `renderer` key (`auto`, `cpu`, `gpu`) picks it once, for
  window 1, through `preferred_backend`; later windows follow. `auto` is the
  CPU on Linux and the GPU elsewhere; on Linux `gpu-force-software` also
  means the CPU; `cpu` on macOS or Windows is logged and ignored. A CPU
  presenter that cannot start falls back to the GPU. On Linux a GPU that
  cannot start, or that is only llvmpipe or lavapipe, falls back to the CPU.
- **`Gpu`** is wgpu, as before.
- **`Cpu`** creates no wgpu instance, adapter, device or surface, so no GPU
  driver is loaded into the process. kettle-ui skips the early Vulkan
  instance and the Settings adapter list for it, which would load one. Each pipeline is a CPU twin
  (`backend::layers`) that keeps a copy of its instances and textures. The
  glyph pipeline shares its atlas packer and slot cache with the GPU path
  and keeps its atlases in memory. glyphon's `Cache`, `TextAtlas`,
  `Viewport` and `TextRenderer` are Kettle stand-ins (`backend::text`). On the
  CPU they repeat glyphon 0.12 step for step:
  - `prepare` runs glyphon's layout pass.
  - It rasterizes each new key through `SwashCache` (or the custom-glyph
    callback) into `CpuTextAtlas`, which caches, evicts and grows as
    glyphon's mask and colour atlases do.
  - It places and clips each glyph to its `TextBounds` as `prepare_glyph`
    does.
  - `draw_cpu_text` then blends the glyphs as glyphon's shader does in its
    `Accurate` colour mode: a mask in its sRGB-decoded colour, a colour raster
    as is, both straight-alpha over the sRGB scene.
- **One draw list.** `encode_scene_pass` draws into a `ScenePass`, a wgpu
  render pass or a `CpuPass`, so both backends issue the same draws in the
  same order under the same scissors. `CpuPass` records each draw and hands
  it to the CPU rasterizer, `SoftRaster`, which calls the matching
  `cpu_raster` function with the pipeline's blend state, textures and
  scissor. Pixels are packed `0xAARRGGBB`, sRGB-encoded and premultiplied in
  linear light: what an `Rgba8UnormSrgb` scene target holds, and `wl_shm`'s
  ARGB8888 byte order. CPU and lavapipe frames agree within 2 per channel.
- **Threads and caches.** A draw covering many pixels runs on horizontal
  bands at once (one per 400k frame pixels, at most 8 and at most the host's
  parallelism); the result is bit-identical. A large image drawn unchanged
  two frames running (the wallpaper) is cached at its drawn size and copied
  after that, since its four-tap filter costs 30–40 ms a full-screen frame.
  The cache holds one image. Each draw's choice is settled once a frame
  (`CpuRaster::plan`) and holds for the whole frame: an entry a draw of the
  frame is drawn from is not replaced by a later draw in the same frame,
  which stays a candidate for the next.
- **Damage tracking (`backend::cpu_damage`).** A window frame repaints only
  what changed since the frame its buffer holds.
  - Before drawing, the scene pass runs once more as a *signing* pass
    (`CpuPass::signing`): every instance of every draw is hashed with what its
    pipeline reads (its bytes, the pipeline, screen size and scissor, the
    glyph atlas's dimensions and reuse epoch, an image's allocation, a glyphon
    raster's id, and the rasterizer's choice of path from `CpuRaster::plan`,
    such as drawing a wallpaper from its cache), and folded in draw order into
    every 32x32 tile its footprint (`cpu_raster::rasterize`) touches.
  - Tiles whose hash differs from the last drawn frame's are the damage,
    reduced to at most 12 rectangles. The presenter widens it by the buffer's
    age (`repaint_region`); the raster pass clears those rectangles, made
    disjoint, and draws each draw once per rectangle with its scissor
    intersected (`CpuRaster::draw_clipped`); the frame's own damage is
    presented. A frame with no damage commits nothing.
  - The frame begins (`FrameDraw::begin`: the rasterizer's per-frame caches
    advance and the signing pass runs) only once the presenter has a buffer
    for it. An attempt the compositor is not ready for (`Paced`), or that
    finds every buffer busy, leaves the caches and the signature as they
    were, so a wallpaper stays cached however many attempts fall between two
    frames.
  - A frame the presenter reports `Unchanged` (no damage, nothing waiting
    for a commit) is already on screen: what it painted (its cards and bidi
    rows, which can differ while its pixels do not, as for two tabs alike but
    for the pane and card they show) is published at once, or, with a frame
    still held, handed to that frame's commit.
  - A frame is repainted in full when no frame can be compared (the first, a
    resize, a format change, a buffer rounded past the scene), for a pending
    screenshot, and when `KETTLE_CPU_FULL_REPAINT=1` is set, the diagnostic
    switch. A whole-grid scroll changes every row, so it repaints the pane.
  - The glyph atlas bumps its epoch (unique across pipelines) when a slot is
    freed or the packer resets, because a reused slot leaves an instance's
    bytes unchanged over new texels. Image allocations are pinned weakly
    for the frame that is compared with, so an address cannot be reused and
    an edited image moves (as for the GPU image cache).
  - Per-frame damage, repainted area and the signing and raster times are
    logged at trace level on the `kettle_render::cpu_damage` target.
- **Frame tail.** A window frame is drawn straight into the presenter's
  shared-memory buffer (`CpuSurface::present_frame`), with no scene copy, and
  winit's `pre_present_notify` runs as the commit's pre-commit hook. A
  translucent window gets premultiplied ARGB buffers, as the GPU's
  `PreMultiplied` surface does. An offscreen CPU renderer draws into its own
  `CpuFramebuffer` and converts to straight alpha for a `PostMultiplied`
  surface. A pending screenshot converts directly from the borrowed scene into
  one fallibly allocated RGBA buffer. Its graphics reservation stays with the
  persistence worker until the PNG is saved or the job fails.
- **The window loop.** All of it runs on winit's event-loop thread, the
  only thread that presents (a debug build panics on a second one).
  - A frame is not drawn while the compositor still holds the last one:
    the renderer returns `FrameOutcome::Paced`, the output stays dirty, and
    `about_to_wait` asks for the redraw once `cpu_frame_ready` says the
    frame can be drawn, so it is drawn from the latest state instead of
    being drawn, held and drawn over.
  - A frame the presenter did hold (`has_held_frame`, a race with the
    callback) is committed by `flush_held_frame` when the loop wakes. The
    pre-present hook runs only for a real commit, and painted cards move to
    a frame only when it is committed: a held frame's at its flush, never an
    unchanged frame's.
  - For both, `about_to_wait` merges `cpu_wake_deadline` into its
    `ControlFlow::WaitUntil`, so the wake that brings only the presenter's
    frame callback runs an iteration (see below).
  - The idle-release deadline is recomputed on every wake and released
    when due; it is never clamped later. A deadline that is not in the
    future gets a 16 ms floor, only as a guard against spinning.
  - `Occluded` is forwarded to `set_occluded`. CPU window initialization
    acquires and presents a buffer before the renderer is accepted. X11 without
    MIT-SHM requires the full image request to fit the negotiated limit.
    An unusable presenter or a repeated failure after a CPU rebuild switches
    the affected window to wgpu.
- **Sizes and memory.** The presenter gets the scale with every resize and
  scale change. A buffer it rounds up (an integer-scale Wayland buffer is a
  multiple of the scale) repeats the frame's last column and row. Offscreen
  frames are capped at 256 MiB, charged to the graphics budget before they
  are allocated and grown fallibly; a shrink or an alpha-mode change gives
  the memory back.
- **Screenshots.** `kettle --screenshot` draws its synthetic scenes on the
  configured backend through `backend::offscreen`: on the CPU by default on
  Linux, with no adapter, and on the GPU exactly as before elsewhere.
- **GPU-only.** The macOS cursor patch: a CPU renderer never attaches a
  cursor layer. `--gpu-info` reports the configured renderer preference and
  the result of a headless wgpu adapter probe.

### CPU presentation (Linux)

`kettle_render::cpu_present::CpuPresenter` puts a CPU-drawn frame on a winit
window with no GPU driver in the process. It takes the window and display
handles the wgpu surface takes and exposes no wgpu type. The renderer asks for
a buffer, repaints the region the buffer's age requires (`repaint_region`),
and presents the frame's own damage.

- **Wayland.** The presenter binds its own `wl_shm` and event queue on
  winit's `wl_display` and wraps winit's `wl_surface`. Each buffer is a sealed
  memfd with its own `wl_shm_pool`, so releasing it returns the memory. Frames
  are XRGB8888, or premultiplied ARGB8888 for a translucent window, and are
  damaged with `wl_surface.damage_buffer`.
  - The window must be on the display's connection. Its own display handle
    must name the same `wl_display`, and where libwayland 1.23+ can say
    (`wl_proxy_get_display`), so must its surface. A mismatch is an error
    from the constructor; libwayland would otherwise abort the process at the
    first frame callback.
  - `wl_shm` is bound at v2 where offered and released with the presenter,
    and the registry is destroyed through `wl_fixes` right after the bind, so
    recreating the presenter leaves nothing on the connection. A compositor
    without either keeps one registry and one `wl_shm` per presenter.
  - At most three buffers exist. A buffer the compositor still holds is never
    drawn into, and a new one is allocated instead of waiting. A spare idle
    for a second is released, so an idle window holds one buffer, and an
    occluded one holds none. The idle deadline is never in the past: a spare
    the compositor still holds is checked again a second later, for up to
    ten seconds. While occluded, a buffer the compositor releases late goes
    at the next dispatch.
  - Each commit asks for a frame callback unless one is already out, so a
    hidden surface keeps at most one. A frame presented while it is out is
    deferred, and its damage goes out with the next commit. A callback that
    has not come within a second stops holding frames back.
  - A caller that stops drawing with a frame deferred flushes it in
    `about_to_wait` and arms `ControlFlow::WaitUntil` with
    `pending_deadline()`. Under plain `ControlFlow::Wait`, winit 0.30 does
    not run `about_to_wait` for a wake that brought only the presenter's
    frame callback, and the frame stays off screen until an unrelated event.
    With any deadline armed, every wake runs an iteration.
  - Dropping a frame drawn into a deferred frame's buffer drops the deferred
    frame too. Its damage is kept and goes out with the next frame, which
    repaints that buffer in full.
  - winit's `pre_present_notify` is passed to `present_with`. It runs only
    before a real commit, because winit attaches its own frame callback to
    the next commit at once. It runs before anything is staged on the
    surface, so a hook that unwinds leaves no pending attach for winit's next
    commit. Frames are presented on winit's event-loop thread, where winit
    commits the same surface.
  - winit keeps the surface's scale state (`set_buffer_scale` or the
    fractional-scale viewport) and its opaque region. Buffers are always in
    physical pixels. winit stages a scale change on the surface for the next
    commit, so after a scale change the next frame is committed (in full)
    even when the buffer's size and pixels did not change.
- **X11.** softbuffer presents with MIT-SHM, falling back to `PutImage`. A
  window with a depth-32 visual keeps its alpha; other windows are opaque.
  The depth is asked on the window's own connection, not `$DISPLAY`. On a
  depth-32 window the alpha byte of an opaque frame is set to 0xff before it
  is sent, since the server keeps all 32 bits and winit's
  `set_transparent(false)` does nothing on X11. X11 gives no frame callbacks,
  so pacing is the caller's.
  - Without a compositing manager the server keeps no copy of what another
    window covers: uncovering it sends `Expose`, which winit turns into a
    plain `RedrawRequested` (merged with any Kettle requested). That frame
    has no damage there, and MIT-SHM sends only the rectangles it is given,
    so the presenter selects `Expose` on the window from a second connection
    of its own (`ExposeWatcher`; winit reads every event on its connection)
    and adds each exposed rectangle to the next present, from the retained
    buffer, which still holds those pixels. A round trip before each present
    makes every `Expose` sent before winit's redraw arrive first.
  - The watcher connects to `$DISPLAY` (where Xlib opened winit's display;
    tests use `KETTLE_TEST_X11_DISPLAY` only) and must prove it reached the
    window's server: a nonce written on the window through winit's
    connection must read back through its own. Without a watcher, every
    present sends the whole buffer. The `PutImage` fallback sends the whole
    image on every present anyway.
- **Fallback.** If the `wl_shm` presenter cannot start, softbuffer presents on
  Wayland: opaque only, always two buffers. Its reported age is ignored for a
  buffer that predates the last resize, because softbuffer 0.4 keeps that age
  across the reallocation. A size past the limits is refused with
  `FrameError::TooLarge`, as on the native path, and every present counts as
  a commit, since softbuffer commits even with no damage.
- **Tests.** `cpu_present::proto_tests` runs the presenters against an
  in-process `wayland-server` compositor (`test_wl`), which records each
  commit's pixels and damage and holds callbacks and buffers until a test
  lets them go, and against an X server named by `KETTLE_TEST_X11_DISPLAY`
  (skipped when unset). `examples/cpu_present_live.rs` covers what needs a
  real session: the last frame of a burst, an abandoned draw and a minimized
  window, with screenshots on Wayland.

### Arabic joining across cells

`kettle-core::bidi` chooses Arabic presentation forms in logical order and
reports their visual joining sides only at RTL levels. U+0640 tatweel also
participates; joining characters from other scripts do not. Lam-alef remains
two cells. Each row is independent, including across soft wraps. A
zero-width joiner stored with a cell is join causing, as in text shapers: the
letter on either side of it takes its joined form even when the letter on the
other side cannot join, and then only that one cell reports a joining side.

Grid and bidi Legacy rows carry these sides in `GridGlyphCell`, whose full
metadata participates in the shaped-row key. `arabic_join::JoinedRow` collects
joining images during the normal glyph walk, without a glyph prepass or linear
cell searches. After both bases are known to be drawable, it anchors them
against reciprocal visual neighbours using the cell's full column width.
Marks move with their base but never supply connector metrics. A face without
a mask for its own U+0640 keeps its original placement and gets no bridge.

The visual-left cell owns each seam and emits its two fragments once. Each
fragment samples the middle column of its base face's tatweel, uses that
cell's resolved foreground (including selection/search), and stops at the
shared cell edge. Fragments never overlap into a neighbour, even when colours
match. Hidden/card cells and row ends cannot be partners. The block cursor
reuses these positioned masks and connector samples in cursor colour in both
renderers; its cache distinguishes natural masks from stretched samples.

A wide final still overhangs its open side, and a wide isolated letter its
right, so highlight fills in bidi rows follow the drawn text. Arabic text that
is not strong right-to-left counts too: the bismillah ligature U+FDFD is a
bidi neutral that Arabic faces draw many cells wide, so it can sit in a row
without a layout or in a layout's left-to-right text. After shaping, the pane
walk measures each row holding highlighted right-to-left or Arabic cells once
with `batching::drawn_cell_spans`: the same grid emit through a source that
reads raster placements and never rasterizes into or evicts from the atlas.
A row without cell metadata reports each glyph at the column its text starts
in. `terminal::HighlightReach` takes each run of highlighted visual cells
(selection and search together) and widens the fills at its ends over the
right-to-left or Arabic text drawn past them, inside both the pane rect that
clips its quads and the pixel columns its glyph scissor keeps; text drawn
across a whole run reaches on past it, in that run's fill, and two runs
reaching into one gap meet halfway. Selection runs carry the x their widened
sides moved to, and the outline traces those, joining runs only where moved
sides meet. Underlines, links and cursors stay on the cell grid, and other
left-to-right text, `bidi = false` and the alternate screen are untouched.

This repairs connector gaps, not proportional glyph widths, fallback
baselines, or contextual mark shaping. Preferring a metric-compatible Arabic
face (option D) remains a separate follow-up; font selection is unchanged.

## Render pass order

Each frame draws every pane from a `PaneSnapshot` the UI captured under the
pane's terminal lock. While a DEC 2026 synchronized update is open the UI
hands the renderer the pane's last snapshot again, images included, instead
of capturing a grid the parser is part way through; see
[Synchronized output](terminal-core.md#synchronized-output). Both backends draw
it like any other snapshot.

The renderer's per-pane text buffers, per-row shaping keys, style keys, and
titlebar caches are indexed by the process-global pane id carried in
`PaneView`. Visible pane order can change when a split is rotated, a tab moves
between windows, or a pane is re-tiled; the renderer swaps cache slots to keep
already-shaped rows attached to the same terminal pane instead of the same
screen index.

Font loading is also staged on the live renderer path. The bundled Regular face
is loaded during `Renderer::new` so the first visible frame can measure and draw
normal terminal text. Bundled Bold, Italic, and Bold Italic are loaded once the
snapshot contains styled text or the frame draws bold chrome (Settings, the
focused pane's title, a dialog, the media receipt or a media lane), then text
cache keys are invalidated so future shaping sees the complete family. Headless
screenshot paths still load the full family because they render a single static
image and do not benefit from a later warm-up frame.

Each frame uses the same wgpu render-pass encoder. Quads cover earlier
text; later text covers their pixels. Pane dimming covers cell backgrounds,
inline images and complete cards before terminal glyphs and decorations,
whose inactive colours already include the text contrast floor. The cached
inactive ink resolver checks partial glyph coverage in the surface's blend
mode, including output rounding, while retaining the original contrast cap
for intentionally faint program text. Active-pane
decorations stay in the cell pass below cursor quads. Color glyphs blend their
bitmap RGB toward the pane dimming backdrop in their shader, preserving bitmap
alpha. Preview lanes receive
their owning pane's dimming after all lane content is drawn:

```mermaid
flowchart LR
    accTitle: Draw order of one frame
    accDescr: A frame draws from the clear color and wallpaper up through panes, images, cards, text, preview lanes, and menus, with chrome text last.
    clear["Clear color"] --> wallpaper["Wallpaper"]
    wallpaper --> base["Pane bases and terminal/chrome quads"]
    base --> outlines["Pane outlines"]
    outlines --> images["PTY images: sixel, Kitty, iTerm2"]
    images --> cards["Card bases and letterboxed posters"]
    cards --> owned["Card decoration and labels"]
    owned --> dim["Pane dimming"]
    dim --> decorations["Inactive terminal underlines and strikeouts"]
    decorations --> glyphs["Grid pane glyphs and inactive Legacy pane glyphs"]
    glyphs --> text["Chrome text and active Legacy pane text"]
    text --> cursor["Fallback cursors and focused cursor glyph"]
    cursor --> lanes["Preview lane surfaces, images and text"]
    lanes --> overlay["Lane dimming and scrollbar"]
    overlay --> chrome["Settings surfaces, pre-menu chrome quads, receipt image and toast surfaces"]
    chrome --> levels["Each menu level in turn: surfaces, quads, swatches, labels"]
    levels --> post["Post-level quads: picker caret and selection"]
    post --> labels["Chrome and settings text"]
```

Update toasts use a separate instance of the existing rounded-surface pipeline
for their body and two controls. Its bounded batch cannot consume media-control
capacity. It draws after the receipt image and before every open menu level, so
an open menu covers a toast; the toast's text is in the shared chrome-text pass
after the levels, cut out of each menu panel. Surface uploads are
retained and counted with the other pipelines. Shared toast geometry supplies
the rounded contour for pointer ownership and hover pauses, while accessibility
keeps rectangular control bounds.

**Cell-locked pane text.** In the default `text-renderer = grid` mode,
pane cell text is drawn by `glyph_pipeline`
(`crates/kettle-render/src/glyphpipe.rs`), an instanced glyph renderer that pins
every glyph to its grid cell (`pane_origin + col × cell_w`), the
Alacritty / kitty / WezTerm / Ghostty model. `build_pane` still shapes each row
with cosmic-text and reuses the per-line shaping cache, but instead of handing
the whole `Buffer` to glyphon, `emit_pane_glyphs` walks the laid-out glyphs and
emits one pinned instance each, rasterized through cosmic-text's own `SwashCache`
into a private mask+color atlas. Without pane dimming, the fragment shader
matches glyphon's
(mask = `sRGB→linear(fg) · coverage`, color = straight sample of an sRGB atlas),
so antialiasing, gamma and theme colors are identical. Ordinary glyphs differ
only in X position. Emoji presentation fits its ink to the cell rectangle
less a margin of 1/16 of the row (at least one pixel) above and below
(`fonts::emoji_box`), preserving aspect ratio. All images in an emoji cluster
share one fit of their combined ink bounds, preserving shaped combining-mark
offsets, and the fit lands on whole pixels (`fonts::fit_emoji_pixels`): each
image's edges are the union's scaled edges rounded, so touching images still
touch, and each keeps at least one pixel inside the fitted rectangle. Each
image is then rasterized at exactly that size (`emoji_raster`): a colour
bitmap face's largest strike up to 256 ppem, read unscaled, or an outline
drawn at four times the target (at most 512 ppem), averaged down by area as
premultiplied linear light. Bitmap glyph dimensions are checked from sbix/CBDT
headers before decoding, with the decoded pixel count checked again afterward.
Sparse CBLC source indices whose interpretation differs between parsers are
refused, retaining the shaped-size fallback.
COLR's encoded RGB is unpremultiplied before conversion to linear light and
premultiplied again after encoding. The output retains Swash's alpha encoding,
matching the normal `RasterGlyph::from_swash` upload, which passes its bytes
through unchanged (COLR premultiplied, PNG bitmaps straight). A glyph whose strikes are all above 256 ppem, or
whose source would exceed 2^20 pixels, has no bounded source and keeps its
shaped-size image. The atlas keys it as `SlotKey::Emoji { key, size }`
with the subpixel bins cleared; the shaped-size image is never uploaded, only
its placement, from a cache of at most 16,384 entries. The instance draws it
1:1, so the nearest-neighbour atlas sampler is exact. Both caches are dropped
with the rest of the glyph cache on any font size, scale or family change; the
fitted slots share the slot map's 131,072-entry LRU bound and the colour
atlas's growth and eviction. When a fitted image is unavailable the cluster
falls back to its shaped-size images scaled into the same place.
A one-column symbol drawn alone (`fonts::fitted_symbol`: the arrow, technical,
geometric, miscellaneous-symbol and dingbat blocks; never letters, box drawing,
braille or the Private Use Area's Nerd Font icons) whose ink passes its column
by more than an eighth of a column is centred in it, and scaled down at its
aspect ratio into the cell's emoji box when it is wider than the column
(`fonts::fit_symbol_pixels`), from an image rasterized at that size as above.
Before that, the row builder asks for a symbol's face: the configured font
when it has the symbol, else the system's monospaced face (Menlo, DejaVu Sans
Mono, Consolas), and for a text-presentation codepoint then the text-symbol
faces (`GraphemeTextCache::symbol_face`), ahead of cosmic-text's cascade,
which starts with proportional faces.
The emit records each emoji cluster's instance range, and each fitted
symbol's, by buffer line and grid column. A block cursor on that cell redraws those very instances through the
glyph pipeline's cursor buffer (a monochrome image takes the cursor text
colour) and hides the pane's copy, as it does for a built-in glyph, so moving
the cursor cannot change an emoji's size, crop or baseline. A cell the pane did
not draw as an emoji cluster, such as a replacement character, or a cluster of
more images than the buffer's eight, keeps the glyphon cursor pass. Cursor
images are resolved before the prepare gate. An unchanged emoji retains its
damage key; switching between pane images and glyphon vertices invalidates it,
so leaving an emoji cannot reuse stale glyphon vertices. This prevents glyph drift. Without
pinning, a glyph whose advance
differs from the cell width (fallback-font CJK / color emoji / some symbols,
ligature clusters, a mismatched-width bold/italic face) shifts every following
glyph off the `col × cell_w` grid that the selection highlight, cursor and mouse
hit-testing all use. `ShapedRow` cuts trailing U+0020 cells from the
shaping input. Interior spaces, spaces carrying combining marks, and other
space characters stay. An inked row gets one pad blank in each distinct
bold/italic face used by the cut cells, with attributes from `run_attrs` and
a fixed colour. These blanks preserve the maximum ascent and descent used
for the baseline, including when font variant families have different metrics.
A completely blank row shapes empty text. The row key hashes the retained
text and attributes plus the pad face mask, so recolouring only the cut
blanks leaves it unchanged. A changed row whose key another row had last
frame, as when output scrolls, takes a copy of that row's shaped line and
mark offsets, copied before any row is rewritten; one whose key an earlier
row has this frame takes that row's line once it is shaped. Only the other
changed rows are shaped. Background and decoration quads still cover
every cell. The grid pass has its own damage gate. Pane
text/style/geometry changes refresh glyph instances. A cursor blink changes
only what is drawn: the cursor's quads are built and uploaded in both phases,
and the off phase skips their instance range and the cursor-glyph pass at draw
time. A steady frame re-draws the retained instance buffer. A blink must never
invalidate or stale-draw ordinary pane glyphs.

**Combining marks the font does not place.** harfrust positions a mark from
the shaping font's GPOS anchors and, like HarfBuzz, places marks by combining
class only for a font with no GPOS table at all. A font with GPOS but no
anchor for a pair leaves the mark where its outline sits. On macOS the bundled
JetBrains Mono lacks U+0324, so cosmic-text shapes `Z\u{324}\u{308}` in San
Francisco, whose GPOS only kerns: its diaeresis stayed at lowercase height
inside the capital. `mark_fallback` (`crates/kettle-render/src/mark_fallback.rs`)
finds such marks once a row is shaped and laid out. A mark keeps its place
when the shaper moved it (any offset), or when a mark-to-base,
mark-to-ligature or mark-to-mark lookup that shaping applies anchors it: the
lookups of the GPOS features harfrust applies by default (`abvm`, `blwm`,
`curs`, `dist`, `kern`, `mark`, `mkmk`) and of any the user turns on, minus
those turned off, in any script. When one of those lookups is contextual,
every lookup counts, since the lookups it calls are not followed. `read-fonts`
reads the table; a table that cannot be read leaves the marks alone. Each mark
glyph is matched to a scalar of the cluster's canonical decomposition, through
the font's cmap or, for marks GSUB replaced one for one (JetBrains Mono's
`.case` forms), in canonical order when exactly as many remain; marks the
shaper composed into the base (`A\u{301}` drawn as `Aacute`) are found by
recomposing as harfrust does and are not counted. Its canonical
combining class (from `icu_normalizer`) decides its place, as in
HarfBuzz's fallback: above classes stack upward from the top of the base's
ink, below classes downward from its bottom, 1/16 em apart except the
attached classes, centred on the base's ink or aligned to its left or right
edge, double marks centred on the end of its advance. A below mark never
rises and an above mark drawn higher than needed sinks only halfway. Marks of
other classes (overlays, nukta, virama, fixed-position classes), marks with
no known scalar, emoji clusters and inkless bases such as a space are left
alone, and a mark anchored to a mark that moved moves with it.

The offsets are stored in ems per row in `pane_mark_shifts`, beside the row
keys, so steady frames and zooms reuse them and only a reshaped row recomputes
them. A row past the buffer's height, as while a pane shrinks ahead of its
terminal, has no layout yet and is placed once a relayout gives it one.
Outline bounds and GPOS answers are kept per glyph in a bounded `MarkCache`,
so rows of the same marks ask each question once; it starts over when the
feature settings change. The grid emit applies the offsets: the horizontal one
through the glyph's `x_offset` before cell locking, the vertical one to the
rasterized image in whole pixels rounded away from the base, and never more
than a quarter line past the row, so a long stack cannot cover the rows around
it. Legacy panes keep the shaper's placement, since glyphon draws most of
their text.

The focused block cursor's inverted glyph is a glyphon pass, and glyphon
places only a whole shaped buffer, so over a moved mark the pane's copy would
show beside an inverted one left where the font drew it. When the cursor's
cell holds a moved mark, `build_pane` runs the grid emit for that one cell
(`batching::moved_cell_images`), and the cursor pass draws those images, in
the cursor's text colour, as glyphon custom glyphs instead of the shaped
text. They have an atlas of their own (`cursor_marks`): glyphon asks again
for every cached custom raster when an atlas grows and panics on `None`, and
the shared atlas grows during prepares that cannot answer. The cursor's atlas
grows only in its own prepare, which keeps every mask it handed out, and is
replaced by a fresh one, ids and masks included, once it holds 4,096 rasters.
The images join the cursor glyph's damage key, and the cursor patch takes its
ink from them.

**Built-in box drawing.** With `builtin-box-drawing` on (the default), Kettle
draws box drawing (U+2500–U+257F), block elements (U+2580–U+259F), the
Powerline separators U+E0B0–U+E0BF, the triangles U+25E2–U+25E5 and braille
(U+2800–U+28FF) itself, as Ghostty, WezTerm, kitty and Alacritty do, instead of
taking them from the font, whose outlines overlap their neighbours at joins,
fall short of tall rows and dither shades. `build_pane` records each such cell
(its glyph, its colour after bold, dim, selection, search, contrast and
unfocused-cursor resolution, and its device-pixel rectangle) and gives the
shaper a blank in its place, so the font's glyph is never drawn, never joins a
ligature and never chooses a fallback face for the row. A cell with combining
marks or two columns keeps the font. `crates/kettle-render/src/builtin_glyphs.rs`
rasterizes a coverage mask exactly the size of the cell's pixel rectangle, whose
edges are snapped the way the rasterizer fills the cell's background quad
(`pixel_edge`): first to the rasterizer's 1/256 px vertex grid, then to the
pixels whose centres it covers. Neighbouring cells therefore tile at any
fractional cell size, including edges just past a pixel centre. Light
strokes are the face's underline thickness rounded up to whole device pixels
(at least one) and heavy strokes twice that; each is placed by one integer rule
from the cell's width or height alone, so lines in a column or a row land on
the same pixels in every cell and join without seams or doubled antialiasing.
Double lines are two light strokes with a light gap. Arcs, diagonals and
Powerline curves are antialiased, and arcs meet their straight arms on pixel
centres where the curve has the line's full coverage. Shades are even
25/50/75% coverage. The masks share the glyph pipeline's mask atlas and its LRU
slot cache under a `SlotKey::Builtin` key (glyph, cell pixel size, stroke
widths), so steady frames rasterize nothing and a font, size, scale or
cell-size change clears them with every other slot. `emit_pane_glyphs` emits
them in both text renderer modes; Legacy panes otherwise drawn by glyphon get a
glyph range of their own for them. A per-pane hash of the recorded cells joins
the pane's text damage, since a change to them reshapes nothing. Under a focused
block cursor the cell's glyph is drawn again in the cursor text colour from a
one-instance cursor buffer in the glyph pipeline, at the place in the pass
order where the glyphon cursor glyph would be, and only in the blink's on
phase. During that phase, with no IME preedit, the normal pane instance for
the cursor cell is omitted and disjoint scissors exclude its pixel rectangle
from normal Grid and Legacy text, including neighbouring font overhang.
The mask, cursor instance and exclusion share the same quantized cell bounds.
Partly covered pixels (a shade, an arc's edge) therefore show only cursor
colours, while decorations, images and pane outlines keep their original pass
order. The off phase and IME restore normal pane ink. The cursor instance only
looks up the slot the pane resolved for the same cell and never allocates: it
is resolved after the pane instances are uploaded, when an allocation could
evict a slot they still draw from. Built-in masks do not use glyphon 0.12's
custom glyphs: a growing glyphon atlas re-rasterizes every cached custom glyph
through whichever `prepare` grew it,
and panics when that prepare has no rasterizer, and Kettle's chrome renderers
share one atlas. Moved-mark cursor images instead use the dedicated atlas
described above.

Legacy panes containing emoji and inactive Legacy panes also use this glyph
pipeline, retaining glyphon's
continuous positions instead of pinning to cells. Glyphon's color shader does
not accept a tint, so this route keeps bitmap dimming separate from the
contrast floor applied to ordinary text. Focus and dimming settings participate
in the glyph damage key, including when text colours stay at the contrast floor.
Grapheme-mode rows use their explicit cluster positions in both renderer
settings. Emoji ZWJ and skin-tone sequences require one visible raster image;
unsupported compositions draw one replacement while grid text stays intact.
Non-emoji ZWJ clusters retain all their shaped images.
The sizing changes do not alter grid rectangles, so pointer hit testing,
AccessKit, `ctl ui_geometry` and terminal IME placement retain the same cells.

Every GPU upload goes through `upload.rs`, which holds the renderer's only
`write_buffer` and `write_texture` calls. Each pipeline keeps an exact CPU copy
of what its buffers hold and writes only the bytes that changed, so a frame
whose content did not change, a blink edge included, writes nothing to the GPU.
The grid's glyph instances keep no copy, since they are uploaded only behind
the grid's own damage gate. This matters for memory on macOS: every buffer
write copies through a staging buffer with a blit, and the Apple GPU driver
keeps its blit pool (about 112 MiB, counted in the process's footprint)
resident while frames keep blitting; one 16-byte write per frame is enough to
hold it. The render pool (about 168 MiB) stays while any frame draws.
`ui_geometry.render_uploads` counts what a window has written, and a source
guard fails on any upload outside `upload.rs`.

Where the CPU and GPU share memory, instances that did change skip the queue
too. The renderer asks wgpu for `MAPPABLE_PRIMARY_BUFFERS` only on a Metal or
Vulkan adapter that is integrated or software, and never on Windows, where
the path is untested: on a discrete GPU a mapped vertex buffer sits in system
memory and every draw reads it across the bus, and GL cannot map one. On such a device the quad and glyph pipelines write
their instances through a `MappedRing` of up to three vertex buffers. The CPU
copies a frame's instances into a mapped spare, unmaps it and draws from it,
and maps the buffer it replaced again; wgpu completes that map only once the
frames that drew from it have finished. The renderer polls after the main
and menu glyphon prepares, immediately before instance uploads. Metal can
have three drawables outstanding at that point. The ring's three-buffer cap
bounds memory; callbacks, rather than frame-count assumptions, control reuse.
When every spare is still in flight or a new spare's GPU budget reservation
is refused, data that fits goes through the queue into the unmapped current
buffer. This keeps text drawing under budget pressure. A missing or smaller
current buffer still fails the upload without exceeding the budget. In grid mode, pane text no
longer forces the glyphon prepare, since it is not a glyphon area there and
the prepare rewrites the chrome's vertices through the queue. So a pane that
keeps printing cached glyphs on Apple silicon can draw each line without a
blit when a mapped spare is available. Queue fallback can retain the blit
pool; its release while output continues must be established by measurement. A glyph drawn for the first
time, a changed chrome label, and the cursor over a visible glyph still write
through the queue. `render_uploads` reports `mapped_uploads`, `mapped_writes`
and `mapped_bytes`, plus `chrome_prepares` for main/menu prepares, excluding
the cursor renderer. Buffers retain their high-water capacities. A dense 6K
window with about 39,000 glyphs can retain three 4 MiB buffers, compared with
about 3.6 MiB for the previous single glyph buffer. The 120x36 gate grid does
not measure this large-window cost. `text-renderer = legacy` keeps the continuous-glyphon pane path
(pass 4) as a rollback escape hatch; pass 3 is then an empty no-op.

The pane and chrome quad layers (`pane_bases`, `quads`, `pane_dimming`,
`text_decorations`, `overlay_quads` and `menu_quads`) differ only in
blending, and the three image
layers (`bg_imgs`, `imgs` and `media_receipt_img`) not at all. A renderer
therefore compiles one replacing and one blending quad pipeline and one image
pipeline (`SharedPipelines`), and each layer keeps only its own uniform, bind
group, instance buffer and, for images, texture cache and budget
reservations. That is 3 quad and image pipelines per window instead of one
per layer. The
offscreen self-test and `--screenshot`, which draw one frame, keep the
standalone constructors. glyphon already shares one pipeline between the
three text renderers through its `Cache`.

Pass 0 is the **background (wallpaper)** in its own pipeline, drawn at the very
back so the cell/chrome quads (pass 1) composite *opaquely on top* of it, the
standard kitty / WezTerm / Alacritty layering. The wallpaper lives in `bg_imgs`
(a decoded image texture), separate from the **inline** sixel/kitty/iTerm2
images in `imgs` (pass 2, which sit over cell backgrounds). Drawing the
wallpaper after the quads would hide every cell background under an opaque
wallpaper. The chrome strips resolve an opaque fill via `chrome-background`
(theme / auto-from-wallpaper / black / white), so the animation cannot bleed
through the tab bar / status bar.

**Procedural starfield.** When `background-type = starfield`, pass 0 instead
draws `starfield` (`crates/kettle-render/src/starfield.rs`), a fullscreen
triangle showing a slow forward-flight star field. Once per frame the CPU
resolves each star's position, size, and brightness from a continuous clock and
uploads them with the resolution in one uniform. The WGSL fragment shader only
computes each pixel's distance and glow falloff. It is a **fixed built-in
example**. The look (speed `0.009`, `NSTARS = 55`, glow, and the fade-in: center
stars fully invisible, cubic `prog³` proximity ramp) is baked into constants in
`starfield.rs`, not config-driven. With no decoded frames it needs ~zero memory,
stays true-color (no GIF banding), loops perfectly, and is crisp at any
resolution. It is mutually exclusive with `bg_imgs` and composites identically
(chrome opaque on top). The animation tick reuses the GIF machinery via a
**synthetic fps clock**: `bg_current_frame_index` / `bg_anim_interval_ms`
quantize the continuous drift to a ~10 fps cap (`STARFIELD_FPS`), so the
existing edge-trigger + wake-scheduling in `App::about_to_wait_inner` advance it
at low idle cost. The clock that places the stars stays continuous, so each
repaint shows the exact position. The animated background (starfield or image)
plays by default even when unfocused, but the event loop **freezes the wake
when the window is minimized or occluded** (`window_occluded` +
`is_minimized`), so a hidden window costs zero idle. Reduced motion holds it:
before it schedules or draws a frame, the app passes `motion_allowed` to
`Renderer::set_background_motion`, which stops the shared `background_clock`
at that moment, so a repaint shows the same frame and `background_is_animating`
asks for no wakes. When motion returns, each clock moves on by the part of the
pause it lived through (`resumed_clock`): playback resumes from the held
frame, and an image decoded during the hold starts on its first frame.
`background-animation = off` still shows frame 0.

The **settings overlay is mouse-driven**: `kettle_render::settings_hit_test`
recomputes the panel geometry from the SAME `settings_display_lines` + panel math
the draw uses (single source of truth) and maps a cursor position to a category
tab / field row / outside; `App::settings_mouse` dispatches that into the existing
`settings_adjust` (left-click = cycle forward, right-click = back, wheel =
adjust). The Background settings page edits the image path through an inline text
prompt (`SettingsTextEdit`) and gates inapplicable rows (`settings::field_disabled`).

The menu chrome and menu text passes own the right-click context menu so its
labels land **on top of** the panel background. If a level's opaque rounded
panel surface drew after its labels, in the dimming pass (`overlay_quads`) or
a later surface batch, it would paint over them and leave the menu blank.

Each open menu level, and a picker's card, is a rounded panel (about 10
logical pixels) on a shadow of four concentric low-opacity rounded layers,
with the highlighted row drawn as an inset rounded selection, and a prelit row
(one a hover lights without selecting) as the same inset at half its accent. A picker whose
results overflow also gets a decorative scrollbar thumb, a rounded pill in the
gap between the selection's right inset and the border, drawn after the
selection; its rows fill the panel from the header down, since pickers scroll
with the keys and the wheel and keep no arrow strips. The wheel scrolls the
list only (`PickerView::scroll`): the selection stays while it is in view, and
one the list scrolls past moves to the nearest row in view the wheel may
select, or to the first one past a view that holds none, such as a one-row
view on a group heading, so each detent moves the list on. Each frame records where it drew the list (`remember_picker_scroll`),
and the keys move it from there only as far as keeps the selection in view
(`picker_scroll_offset_from`). The panel's
border is blended over the panel colour and drawn opaque, because the shader
leaves the fill out of the border band; a translucent border would let the
level beneath show through the edge. These are
`RoundedSurface` instances from `overlays::menu_level_surfaces`; separators,
the picker's header divider and a context menu's scroll arrows stay flat quads. The scene
pass draws the levels root first, one layer each: the level's surfaces, its
quads, its swatches, then its labels in a `TextRenderer` of its own
(`menu_level_text`, ranges in `menu_level_draws`). A submenu therefore covers
its parent's selection, labels and edge wherever it overlaps them, shadow
included, as it does when clamped against the window edge. The chrome quads
queued before the first level, the receipt thumbnail and the toasts draw before
the levels, so an open menu covers them; their text, in the shared menu text
pass (hint labels, receipts, completion, toasts), still draws after every level
and is cut out of each panel, a picker's header included. Only the radii, shadow and
selection inset follow the scale factor: rows, paddings, hit testing and
screen-reader bounds keep `menu::row_height` and the row walk
`context_menu_row_rects`, which the UI's tests hold to the painted rows.

The theme picker's card also holds a footer under its rows
(`ContextMenu::picker_footer`, `crates/kettle-render/src/theme_picker.rs`): a
sample of the highlighted theme with its contrast readout, and a status line
with the theme mode, both sides' themes and a minimum-contrast button. The UI
fills in `ThemePickerFooter` from the config and decides, with
`theme_footer_height` and the footer's own minimum columns, whether the card
and how many status lines fit; kettle-render owns the words, layout and
colours, so painting, the button's hit test and the footer's AccessKit text
all come from `theme_footer_layout` and `theme_footer_description`. That text
is a `Role::Label` built by `static_text_node`, which sets it as both label and
value: the locked adapters name a label from its value on AT-SPI and UI
Automation and show its label as the value on macOS, so a label alone reads
as an empty name to Orca and Narrator. Each side
on the status line is a `slot_chips` target in that layout, and the same rect
is its AccessKit radio button's bounds (`theme_footer_slots` gives its words);
the two radios sit in one radio group, and the layout's `contrast_button` rect
is an AccessKit button whose click runs `step_picker_contrast`, as a press does.
The footer's nodes take the top indices of the picker's id range, above every
row's. A press, Tab or a screen reader's click sets `ThemePickerState::slot`, which
re-seats the list on that side's theme but leaves the preview's baseline
alone; at Enter, `theme_commit_plan` picks the key to save and, for the side
the window is not on, leaves the baseline so the closed picker puts the
window's theme back. When the system or the schedule switches sides under an
open picker, `App::wear_followed_theme` rebases that baseline on the new
side's theme, so Esc and such an Enter put back the side the window wears
now. Sample
text goes through the same `MinimumContrastCache::resolve` as cell text. The
card, its palette squares, marks and the button outline are swatch-layer
rounded surfaces; each footer line is a rich-text buffer whose words and
colours feed the chrome damage hash, because a new value or sample can change
a line in place.

The cursor pass draws the inverted glyph **under a focused solid
block cursor** in its own 1-glyph renderer, on top of the block quad and the
pane text and card layers, and below lanes, menus and the paste receipt, so
an opaque overlay hides the whole terminal cursor. Decoupling it from the pane text buffer — rather than
recoloring the glyph in-place — means a cursor blink leaves the pane
buffer byte-identical, and because the cursor glyph is prepared in both blink
phases too, a blink edge prepares no text at all. The **damage gate** can skip
the expensive
whole-viewport `text_renderer.prepare` (which re-encodes every visible
glyph's vertices) and its paired `atlas.trim`: `build_pane` reports
whether any row reshaped, and `prepare` runs only when a pane row
changed, a chrome label changed, or a text overlay is open. The 6–9
passes are cheap no-ops while idle (empty/unchanged buffers). The
`TextRenderer` instances share one `TextAtlas` and `Viewport` —
glyphon batches glyphs by atlas, not by renderer, so each pass reuses
already-cached glyphs (the cursor glyph is part of the visible pane
text, so its bitmap is already resident).

Terminal highlight ink resolves after ANSI, hyperlink and dim attributes,
against the opaque fill actually painted. Readable user ink precedes readable
cell ink; automatic fallback chooses the highest contrast of the theme's
selection foreground and neutrals plus white and black. A focused selection
fill short of 3:1 moves only in HSL lightness
(`color::with_min_contrast_same_hue`). `theme::PaneSelectionFills` resolves
the focused and unfocused fills once per pane frame against the default
background, and the row's selection quad paints that fill. A selected cell or
non-current search match keeps it wherever it meets the fill's ratio (3:1, or
2:1 unfocused) against the cell's own background; only a cell it does not
separate from resolves a fill against that background, painted over the row
quad, and its ink resolves against that fill. A selection over a status line
therefore stays one colour, and a plain selection draws one quad per row.
The unfocused fill is the grey nearest the background that reaches 2:1, kept
between the background and the focused fill and at least 1.3:1 from the
focused fill (`SELECTION_FOCUS_SEPARATION`), so it gives up 2:1 where the
focused fill stops short.
The desktop behind a translucent window is not known to the renderer, so
`theme::selection_backdrop_alpha` decides whether one shows at all (not on an
opaque surface, a covering wallpaper, or a window the OS draws opaque, which
kettle-ui reports as `Overlay::window_opaque` from macOS Reduce Transparency).
When one does, the row fills are measured against the background over white
or black (`theme::selection_contrast_target`), whichever leaves the selection
less contrast, unless that composite passes the selection, when they are
measured against the background itself; the focused fill strengthens away
from it on its own side, only while its text keeps 4.5:1 and its light or
dark ink. Default cells are still recognised by the
background colour as drawn. In a dimmed split, highlights
resolve against backgrounds as the pane dimmer shows them, because highlight
fills paint above the dimmer. A link underline on a highlight reuses the
cell's resolved text ink. Per-frame colour caches include these decisions and
both selection fills. Highlight fills in dimmed splits and highlight
decorations use the post-dimmer decoration pass, with fills before underlines
and strikeouts. Unfocused cursors use steady quads
outside the focused cursor's blink range; `unchanged` solid cursors recolour
their pane glyph directly. Only the focused blinking block uses the separate
cursor-glyph renderer. Live cursor defaults and clipboard padding policy stay
in the terminal engine; Kettle's bounded copy helper applies the same policy
to manual copy, copy on selection and vi yank.

Chrome text is different: Kettle chooses it, so it is held to its floors on
screen. A surface left at alpha `a` shows its stored pixel plus `1 - a` of
whatever is behind the window, which can be anything from black to white. The
stored pixel is `a` times the colour with straight alpha (how macOS is
presented) or on a plain target, and the encoding of `a` times its linear light
when premultiplied on an sRGB target; `color::Backing` takes the darker over
black and the lighter over white, so it covers every path. macOS shows a
translucent window a few levels brighter at both ends than that, so there the
backdrop is lifted by `color::MACOS_BACKDROP_LIFT`, derived from one
dark-appearance capture in the 6.0.0 comparison; elsewhere
`PLATFORM_BACKDROP_LIFT` is zero. `Colors::on` floors an ink chosen against
the surface's own colour against both extremes, one 8-bit level wider each way
for the GPU's and the window server's rounding. The ink stays on its side of
the surface, so light text stays light. An opaque surface is unchanged, and an
ink that already clears both extremes does not move; Linux's default 0.99
window is translucent, so inks resolved exactly to the floor there move by up
to 7 levels. The active horizontal tab is the terminal surface at the window's
opacity. Where no ink can clear the text floor over that span,
`chrome::text_surface_alpha` makes it more opaque, by at most
`MAX_TEXT_SURFACE_RAISE` (0.1) and only over a solid background; over an image,
starfield or transparent background, and past the cap, the text is best effort.
At the default 0.86 that raises three mid-tone themes, five on macOS. The search
bar, which was 98% opaque, is drawn opaque over a translucent terminal in the
colour it has over the theme's background, so its labels do not depend on the
backdrop. Horizontal tabs show configured go-to-tab shortcuts in hover tooltips and fade in keycap peek badges (`0`–`255 ms` hold, clipping overlapping title bounds, or snapping at `255 ms` under `reduce-motion`) while holding a matching go-to-tab modifier rather than reserving inline hint lanes, so resting titles stay centered whether focused or unfocused. These labels are swept over every bundled
theme at 0.86, 0.7, 0.43, 0.99 and opaque in `chrome_contrast_sweep_tests`.
The tab accent bar, the jump-to-bottom pill's fill and terminal text, including
`minimum-contrast`, are still resolved against the opaque colour.

The main solid-quad instance remains deliberately minimal because terminal
cell backgrounds dominate it. Pane outlines that meet a decorated macOS
window's rounded bottom corners use the separate instanced pipeline in
`crates/kettle-render/src/outline.rs`: one outline per affected pane, a per-corner
mask so internal split corners stay square, and derivative-based antialiasing.
This avoids adding radius/mask fields to every cell quad and keeps other
platforms on their exact existing four-strip path. The UI supplies only the
native decoration/fullscreen policy; the renderer owns pane geometry and is
therefore responsible for selecting which pane corners touch the surface.

### Cursor patch

`Renderer::present_cursor_patch` (`crates/kettle-render/src/cursor_patch.rs`)
renders the pixels a blinking cursor changes, so a Core Animation layer on
macOS can blink them while Kettle submits no GPU work. It runs right after an
off-phase frame is on screen and never changes what the window shows. It
encodes the same scene twice more into small targets that hold only the patch
rect, cursor on and cursor off. Both are `encode_scene_pass` with a window:
the viewport maps the whole scene 1:1 with the window's top-left at the
target's origin, so every pipeline keeps its full-size screen uniform, the
glyph pipeline's pane scissors move with it, and nothing is uploaded. A combine
pass writes the on pixel at alpha 1 where the two differ and transparent black
elsewhere, into a drawable of the layer's `CAMetalLayer`
(`attach_cursor_layer`, a second wgpu surface in the main surface's format).

Composited over the off frame, the patch is the on frame: an opaque pixel is
the on frame's, and a clear one shows the off frame, which equals the on frame
wherever the cursor changed nothing. So the mask needs no prediction of what
the cursor rasterizes to. The patch rect is the cursor quad's pixel bounds
united with the inverted glyph's ink (placed as glyphon places it), at most
four cells a side. Only Apple Metal adapters may present a patch;
Intel/AMD Macs return `Ineligible(UnmeasuredGpu)` until their rasterization
has been measured. The result is exact under three conditions, and a frame
that may break one reports a `CursorPatchIneligible` reason and keeps GPU
blink:

- Every changed pixel is opaque in the on frame. On a translucent window, one
  whose surface is `PreMultiplied` or `PostMultiplied` and whose scene is not
  proven opaque, an inverted glyph whose ink leaves the block breaks this.
  An `Opaque` surface shows the scene's colour and ignores its alpha, so the
  patch's on colour at alpha 1 is exact there. Where every changed pixel has
  alpha 1, premultiplied and straight colour agree, which is why the one
  combine serves all three conventions; `Auto` and `Inherit`, which leave the
  convention to the platform, are ineligible.
- The small targets hold exact crops of the full frame. On an Apple M5 Max
  flat quads and nearest-sampled glyphs on whole pixels crop exactly, except a
  quad edge within 1/256 px of a pixel centre: the rasterizer snaps vertices to
  1/256 px, and the offset viewport rounds them differently before the snap.
  Linearly filtered images, the outlines' SDF antialiasing and the starfield's
  fragment position do not crop exactly, so an image or outline over the patch,
  a wallpaper and the starfield make a frame ineligible.
- The combine's sRGB decode and re-encode returns every byte, measured for all
  256 values in RGBA and BGRA.

The patch targets are cached by size (two textures of the patch rect, a few
tens of KiB at most for a normal font) and freed with the layer. The first
hand-off and every patch-size change configure the layer surface. wgpu waits
for the shared device to become idle during configure, so another window's
GPU work can delay the UI thread. C2's latency gate must cover a hand-off
after a cursor shape or ink-size change.

Validation scopes cover configure and patch resource creation, encoding and
submission. A validation failure clears the cached configuration; rejected
submissions also drop the patch pipeline and targets. The acquired drawable
is discarded before present. Core Animation keeps the last presented patch
after a failed hand-off or detach. The UI must hide the layer unless the
latest call returned `Presented`; detach does not clear its contents.

C2 calls `present_cursor_patch` after an off-phase `Presented` frame, with
the same config. Renderer geometry and compositing setters invalidate that
frame record. Headless tests substitute an offscreen capture for a present.
The UI owns layer visibility, geometry, animations and synchronized exits.

## macOS cursor blink layer

A blinking cursor draws a frame every half-period, keeping the GPU driver's
render pool active. On macOS an eligible idle cursor can instead blink in a
Core Animation layer, with `macos-cursor-blink-layer` on by default.

- **Hand-off.** `about_to_wait_inner` marks an edge that hides the cursor as a
  hand-off when the half-period before it drew nothing but its own blink frame,
  and nothing else will draw soon: no bell, program or background animation,
  autoscroll, resize chip, media receipt or completion timer, no IME preedit,
  no modal holding the cursor steady, and no deferred output, screenshot,
  resize, frame recovery or accessibility update
  (`cursor_blink::handoff_allowed`). That edge's frame is the hand-off frame:
  the renderer first presents the off phase as usual. The app then calls
  `present_cursor_patch` with that frame's config to render the cursor patch,
  the pixels that differ between the on and off phases, into a small
  `CAMetalLayer` directly above wgpu's Metal layer (`macos_cursor_layer`,
  installed at the first hand-off). Only `CursorPatchOutcome::Presented(PatchRect)` permits showing the layer.
  Ineligible and failed results keep it hidden; a lost surface retires the
  layer so a later attempt can attach it again. After a successful patch, the layer moves
  over the cursor and a discrete opacity `CAKeyframeAnimation` blinks it:
  hidden for the first half-period, then alternating, for exactly the
  half-periods the GPU scheduler would still have blinked before
  `cursor-blink-timeout` (`cursor_blink::layer_plan`). The animation ends on a
  hidden half-period and the layer's model opacity is 1, so the cursor then
  rests visible with no wake, as the GPU blink stops on its visible phase.
  Kettle presents nothing and does not wake for the blink. The driver can
  then release its render pool. After a restart the first edge that hides the
  cursor is the end of its hold, so the layer never animates a hold: its plan
  starts where the hold ends, and a restart during a layer blink ends it with
  an exit frame that draws the new hold.
- **Entry needs no synchronization.** The animation starts hidden, so the
  patch first shows at the next edge. A frame arriving more than half a
  half-period after its edge keeps GPU blink, leaving time for the drawable.
- **Exit.** While the layer blinks, the scheduler neither flips the phase nor
  wakes for it, and any frame ends the blink. `redraw` first materializes the
  phase the animation shows (`cursor_blink::materialize`, which replays the
  scheduler's edges with on-time wakes), unless a writer changed `last_blink`
  since the hand-off (`reset_blink_phase`, a DEC mode 12 change), whose phase
  wins. The exit frame then presents with `presentsWithTransaction` inside one
  explicit `CATransaction` that also hides the layer, so new content never
  shows under a stale cursor and the old frame never shows with no cursor.
  `reset_blink_phase` requests that frame while the layer blinks, so a layer
  blink never outlives new activity. Turning the key off retires the layer
  after a presented exit frame.
  Focus loss, occlusion, a size or scale change and a renderer rebuild hide
  it immediately. A resize stretches the Metal layer's last frame until the
  resize's own frame presents, which may retry, and a scale change makes the
  patch the wrong size. Either can leave the cursor absent until the next
  frame, since a patch that no longer matches the frame beneath would show
  misplaced.
- **Transactions.** `redraw` runs from winit's before-waiting run-loop
  observer, which fires after Core Animation's own commit observer, so a change
  left to an implicit transaction would wait for the next wake. Every layer
  change therefore runs in an explicit transaction with implicit actions off,
  then flushes. The layer has no delegate and the animation no completion
  block, so nothing calls back into the app.
- **Exactness.** The patch holds opaque pixels only where the two phases
  differ, so compositing it over the off frame reproduces the on frame byte
  for byte, and over the on frame changes nothing. The layer shares the Metal
  layer's pixel format, colorspace and scale, and sits on device-pixel edges.
  An inverted glyph that overhangs a block cursor in a translucent window has
  no opaque on-phase pixel to show, so the renderer reports the patch
  ineligible and GPU blink continues. A refused hand-off waits for a frame
  other than a blink frame before retrying. Hidden, offscreen and vi cursors
  do not request patches.
- **Fallback.** A layer or surface that cannot be set up logs once under
  `kettle::cursor_blink` and keeps the GPU blink for that window. Linux and
  Windows keep the GPU blink.
- **Diagnostics.** `ui_geometry.cursor_blink` reports who draws the blink, the
  patch rect, the phase the screen shows and the layer's counters. Reading it
  draws no frame, so it can watch a layer blink without ending it.

The private `cursor_exit_log` observer binds the launch's initial pane to its
native NSWindow number before the first frame. It emits one capability line,
then counts accepted nonmodifier native key-downs in that window from one.
Calibration consumes sequences 1 through 6. Input routing retains the actual
pane and sequence when that key requests an active-layer exit. Coalesced keys
keep the first requester's identity; later keys still consume sequences.
Other windows, key-up, PTY bytes, control requests and redraws never increment
this counter. Every counted key gets exactly one record. A key that cannot
end a layer blink (calibration, an inactive layer, an unknown pane) gets an
`input` record at once. So does a key coalesced into another key's frame, a
pending key whose layer is hidden without a frame, and a key whose frame
presents untimed. An eligible key that asks for no frame is recorded at the
next key or before the event loop waits. Extra input therefore stays visible
to the harness even when it ends no blink.

A successful joined exit records `CLOCK_UPTIME_RAW` at `redraw` entry, before
phase materialization and scene preparation, and after `end_exit_frame` has
restored synchronized presentation, committed and flushed the transaction.
Formatting and the single stderr write follow that endpoint. Failed frames
emit nothing and retain the requesting key for a retry. Exits no key caused
emit no wire record. The observer does not change scheduling or layer ownership.
Records retain duplicate submissions and extra keys for the harness to reject.
`total_frame_us` rounds the complete frame duration up to microseconds; the
existing aggregate still measures its original render/transaction region.
The wire is inert off macOS. Disabled hooks check a cached boolean and perform
no context reads, clock queries, formatting or writes.
