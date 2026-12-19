# Rendering

Part of the [Architecture overview](../ARCHITECTURE.md). The `kettle-render`
modules, the CPU and GPU backends, GPU recovery, text, the render pass order
and the cursor layers.

## kettle-render module map

The crate root keeps the public API through re-exports. `lib.rs` owns the
`Renderer` state and its frame entry points; the main frame method
coordinates chrome painting, text preparation, uploads and presentation in one
ordered body. Test modules stay attached to the crate root, and the renderer's
source guards join the production parts of every module.

| Module | Responsibility |
| --- | --- |
| `gpu` | Device/adapter selection, display-handle ownership, surface setup, constructors, resize and recovery |
| `pipeline_build` | Background worker compilation of independent render pipelines during renderer setup |
| `backend` | The seam between building a frame and drawing it: `RendererBackend` and `preferred_backend`, the device handle and scene pass both backends share, each pipeline's GPU-or-CPU layer, glyphon's stand-ins, the CPU backend's draw list, its rasterizer (`SoftRaster`) and its window presenter seam (`CpuSurface`) |
| `cpu_raster` | Software equivalents of the eight wgpu pipelines over the same instance structs, the packed `CpuFramebuffer`/`CpuTarget` they draw into, sRGB tables and banded threads; parity-tested against lavapipe |
| `batching` | Shared pipelines, retained text damage keys, quad helpers, glyph emission and ordered scene encoding |
| `frame_cache` | Bounded generational memo tables for per-cell results kept across frames |
| `bidi_rows` | Per-row bidirectional display layouts cached per frame for rows with strong right-to-left text and shared with UI hit tests |
| `arabic_join` | Reciprocal Arabic seam ownership, base placement and coloured connector fragments |
| `emoji_raster` | Emoji bitmap clusters resampled at their exact cell-fitted pixel size |
| `mark_fallback` | Fallback placement for combining marks left unplaced by their shaping font's GPOS table |
| `cursor_marks` | Dedicated custom-glyph atlas for block-cursor positioned masks, moved marks and Arabic connectors |
| `terminal` | Pane projections, cell/run painting, selection/search projection, cursor glyphs, decorations and painted-card access |
| `selection_outline` | Exposed-edge inner outline quads for merged selection runs |
| `scrollback` | Scrollback jump-to-bottom pill, kept-history label, scrollbar geometry and vi-mode chip layout |
| `link_status` | Passive pane status-line layout for hovered links, hint legends and selection hints, kept clear of hint labels |
| `overlays` | Tab/status bars, menus, title editing, IME projections, toasts, receipts, confirmation projections and shared overlay state |
| `reveal` | Overlay open/close transition opacity and pixel offset applied after layout so hit tests see settled geometry |
| `tab_strip` | Horizontal tab content layout, activity/badge geometry and chrome scaling shared by painting and UI geometry |
| `header_icons` | Coverage-mask symbolic icons for the GNOME header and window-button discs, plus the Settings Reset icon and step chevrons |
| `header_title` | Centered, ellipsized GNOME header title shaped with the bundled Fira Sans Bold face |
| `theme_picker` | Theme picker footer wording, layout and colors, including the sample, contrast readout and minimum-contrast control |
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

### Renderer backends

A `Renderer` builds every frame the same way: instance lists for its quad,
glyph, image, rounded-surface, outline and starfield pipelines, plus text areas
for glyphon. Its `RendererBackend` decides what executes them.

- **Choice.** The `renderer` key (`auto`, `cpu`, `gpu`) picks it once, for
  window 1, through `preferred_backend`; later windows follow. `auto` is the
  CPU on Linux and the GPU elsewhere, and `gpu-force-software` also means the
  CPU on Linux. `cpu` on macOS or Windows is logged and ignored. A CPU
  presenter that cannot start falls back to the GPU; on Linux a GPU that
  cannot start falls back to the CPU.
- **`Cpu`** creates no wgpu instance, adapter, device or surface, so no GPU
  driver is loaded into the process; `kettle-ui` also skips the early Vulkan
  instance and the Settings adapter list. Each pipeline has a CPU twin
  (`backend::layers`). glyphon's `Cache`, `TextAtlas`, `Viewport` and
  `TextRenderer` are Kettle stand-ins (`backend::text`) that repeat glyphon
  0.12's layout, rasterization, atlas and blending step for step, so CPU text
  matches the GPU's.
- **One draw list.** `encode_scene_pass` draws into a `ScenePass`, either a
  wgpu render pass or a `CpuPass`, so both backends issue the same draws in
  the same order under the same scissors. `SoftRaster` runs the matching
  `cpu_raster` function for each draw. Pixels are packed `0xAARRGGBB`,
  sRGB-encoded and premultiplied in linear light, which is what an
  `Rgba8UnormSrgb` target holds and `wl_shm`'s ARGB8888 byte order. CPU frames
  are parity-tested against lavapipe.
- **Bands and caches.** A large draw runs on horizontal bands in parallel with
  a bit-identical result. A large image drawn unchanged two frames running
  (the wallpaper) is cached at its drawn size. Each draw's path is settled
  once per frame (`CpuRaster::plan`) and holds for the whole frame.
- **Damage (`backend::cpu_damage`).** A window frame repaints only what
  changed since the frame its buffer holds. A *signing* pass
  (`CpuPass::signing`) hashes every instance of every draw with everything its
  pipeline reads, including the glyph atlas's reuse epoch, an image's
  allocation and the rasterizer's chosen path, into the screen tiles it
  touches. Tiles whose hash changed are the damage. The presenter widens it by
  the buffer's age (`repaint_region`), the raster pass redraws each draw
  clipped to those rectangles (`CpuRaster::draw_clipped`), and only the
  frame's own damage is presented. A frame with no damage commits nothing.
  The glyph atlas bumps its epoch whenever a slot is freed or the packer
  resets, because a reused slot leaves instance bytes unchanged over new
  texels; image allocations are pinned weakly so an address cannot be reused
  while it is compared. A frame repaints in full when there is nothing to
  compare (the first, a resize, a format change), for a pending screenshot, or
  with `KETTLE_CPU_FULL_REPAINT=1`. Damage and timings are logged at trace
  level on `kettle_render::cpu_damage`.
- **Frame lifecycle.** A frame begins (`FrameDraw::begin`) only once the
  presenter has a buffer for it, so an attempt the compositor is not ready for
  (`Paced`) leaves caches and signatures untouched. A frame reported
  `Unchanged` is already on screen, so its cards and bidi rows are published
  at once. A window frame draws straight into the presenter's shared-memory
  buffer (`CpuSurface::present_frame`) with no scene copy, and winit's
  `pre_present_notify` runs as the commit's pre-commit hook.
- **The event loop.** All CPU presentation runs on winit's event-loop thread,
  the only thread that presents (a debug build panics on a second one). While
  the compositor still holds the last frame, the renderer returns
  `FrameOutcome::Paced`, the output stays dirty, and `about_to_wait` asks for
  the redraw when `cpu_frame_ready` allows, so the frame is drawn from the
  latest state. A frame the presenter held is committed by `flush_held_frame`
  when the loop wakes. `about_to_wait` merges `cpu_wake_deadline` into its
  `WaitUntil`, because winit 0.30 runs no `about_to_wait` under plain `Wait`
  for a wake that brought only a frame callback. An unusable presenter, or
  repeated failure after a CPU rebuild, switches that window to wgpu.
- **Sizes and memory.** Offscreen frames are capped, charged to the graphics
  budget before allocation and grown fallibly. A buffer the presenter rounds
  up (an integer-scale Wayland buffer) repeats the frame's last column and
  row.
- **Screenshots and GPU-only features.** `kettle --screenshot` draws on the
  configured backend through `backend::offscreen`, so on Linux by default with
  no adapter. The macOS cursor patch is GPU-only: a CPU renderer never
  attaches a cursor layer. `--gpu-info` reports the renderer preference and a
  headless adapter probe.

### CPU presentation (Linux)

`kettle_render::cpu_present::CpuPresenter` puts a CPU-drawn frame on a winit
window with no GPU driver in the process. It takes the same window and display
handles as a wgpu surface and exposes no wgpu type.

- **Wayland.** The presenter binds its own `wl_shm` and event queue on winit's
  `wl_display` and wraps winit's `wl_surface`. Each buffer is a sealed memfd
  with its own pool, so releasing it returns the memory. Frames are XRGB8888,
  or premultiplied ARGB8888 for a translucent window.
  - The window's display handle, and its surface where libwayland 1.23+ can
    tell (`wl_proxy_get_display`), must name the same `wl_display`; the
    constructor refuses a mismatch, which libwayland would otherwise turn
    into a process abort at the first frame callback.
  - At most three buffers exist. A buffer the compositor holds is never drawn
    into; a spare idle for a second is released, so an idle window holds one
    buffer and an occluded one none.
  - Each commit asks for a frame callback unless one is already out. A frame
    presented while it is out is deferred and its damage goes with the next
    commit. A callback that has not come within a second stops holding frames
    back. A deferred frame is flushed from `about_to_wait`, armed with
    `pending_deadline()`.
  - `pre_present_notify` runs only before a real commit, because winit
    attaches its own frame callback to the next commit, and before anything is
    staged on the surface. winit keeps the surface's scale and opaque region,
    so after a scale change the next frame is committed even if its pixels did
    not change.
- **X11.** softbuffer presents with MIT-SHM, falling back to `PutImage`. A
  depth-32 window keeps its alpha (asked on the window's own connection), and
  an opaque frame's alpha byte is forced to 0xff because the server keeps all
  32 bits. Without a compositing manager, uncovering a window sends `Expose`,
  which winit turns into a plain redraw with no damage, so the presenter
  watches `Expose` from a second connection (`ExposeWatcher`) and adds those
  rectangles to the next present. The watcher proves it reached the window's
  server by reading back a nonce written through winit's connection; without
  it, every present sends the whole buffer.
- **Fallback.** If the `wl_shm` presenter cannot start, softbuffer presents on
  Wayland: opaque only, always two buffers, ignoring the age it reports for a
  buffer older than the last resize.
- **Tests.** `cpu_present::proto_tests` drives the presenters against an
  in-process `wayland-server` compositor (`test_wl`) and an X server named by
  `KETTLE_TEST_X11_DISPLAY`. `examples/cpu_present_live.rs` covers what needs
  a real session.

### GPU context and recovery

Window 1 creates one wgpu `GpuContext` (instance, adapter, device, queue),
and later windows share it, each adding a surface through
`Renderer::new_with_gpu`. Live windows, `--gpu-info`, screenshots, offscreen
tests and recovery share one adapter policy:

- A config-pinned GPU (`gpu-vendor-id`, `-device-id`, `-name`) wins, and
  `gpu-backend` applies with or without it. The automatic backend order is
  DX12 on Windows, Metal on macOS and Vulkan elsewhere, probing one backend at
  a time, so a successful DX12 start never loads the Vulkan driver. A missing
  pin falls through to the power policy, so a stale portable config never
  blocks startup. GPU changes apply on the next launch, because every window
  shares the one adapter.
- Device limits keep the adapter's full 2D texture size but clamp every other
  default to what the adapter advertises, which lets graphics-only virtual GLES
  adapters with no compute work; Kettle has no compute pipeline. Every
  instance leaves out `VALIDATION_INDIRECT_CALL`, and
  `crates/kettle-test-support/tests/gpu_indirect_calls.rs` fails if an
  indirect draw or dispatch appears.
- A renderer that creates its device compiles several pipelines on worker
  threads while it builds text renderers. A renderer built on an existing
  device compiles on the calling thread, because wgpu error scopes are per
  thread and the caller may hold one, and so does GL, whose calls share one
  context lock.

Rendering is a UI transaction: `Renderer::render_frame*` returns `Presented`,
`RetryLater`, `Occluded` or `SurfaceLost`, and `kettle-ui` commits output
generations, the paint time and flood-pacing state only for `Presented`. The
two exceptions are visible startup windows, which are revealed before their
first redraw, and genuine device loss, where generations are committed without
presenting so a streaming PTY cannot spin during recovery. Surface timeouts
and `Outdated` keep damage and retry on a capped per-window deadline, armed
without a wake while hidden. wgpu's `Lost` recreates only that surface. Only
device loss, out-of-memory and internal GPU errors latch a `GpuFault`, after
which the event loop rebuilds every GPU renderer on a settle and backoff state
machine (the same GPU on another backend, then the surface-preferred GPU,
another hardware GPU, then software) without dropping PTYs. Each GPU window
keeps a CPU-side recovery snapshot of its fonts, cell scaling and pending
screenshot, which survives failed attempts. A CPU window keeps presenting
through the loss. Driver callbacks never do filesystem I/O; the event-loop
thread writes capped, rotated incident records without terminal content.

Every live frame calls winit's `pre_present_notify` after queue submission and
just before `present`, as compositor frame tracking requires. A live
screenshot renders the scene into a budgeted offscreen target, copies it in
the same submission, and hands the staging buffer to one bounded worker for
finite GPU waits and mapping; the event-loop thread never waits on a readback.
Two consecutive wait timeouts mark the shared device wedged and enter device
recovery. Cropping, PNG encoding, syncing and publication run in a fixed
two-worker persistence pool, and a cancellation and the no-replace publish
share one atomic final transition, so the destination is never a partial file.
A concurrent capture gets an explicit busy result.

## Text

### Cell-locked pane text

In the default `text-renderer = grid` mode, pane text is drawn by the
instanced glyph pipeline (`crates/kettle-render/src/glyphpipe.rs`), which pins
every glyph to its cell (`pane_origin + col × cell_w`), as Alacritty, kitty,
WezTerm and Ghostty do. `build_pane` still shapes each row with cosmic-text and
caches shaped lines, but `emit_pane_glyphs` emits one pinned instance per
glyph from a private mask and colour atlas rasterized through cosmic-text's
`SwashCache`. Its shader matches glyphon's, so antialiasing, gamma and colours
are identical and only X positions differ. Without pinning, any glyph whose
advance differs from the cell width (fallback CJK, colour emoji, ligatures, a
mismatched bold face) would shift every later glyph off the grid that
selection, the cursor and mouse hit tests use. `text-renderer = legacy` keeps
glyphon's continuous positions as a fallback.

- **Row shaping.** `ShapedRow` drops trailing spaces from the shaping input
  and adds one pad blank per bold or italic face the dropped cells used, so the
  baseline keeps every face's ascent and descent. The row key hashes the kept
  text and attributes. A changed row whose key another row had last frame (as
  when output scrolls) copies that shaped line instead of reshaping.
- **Face choice.** Nothing in the shaping stack consults
  `Emoji_Presentation`: cosmic-text takes the first family whose cmap has the
  codepoint. So the row builder adds per-cell spans. A codepoint that is text
  by default (one column alone, two with U+FE0F, read from the width table)
  asks for a monochrome text-symbol face; otherwise on macOS `⏺` U+23FA would
  draw Apple Color Emoji over the next column. A grapheme presented as emoji
  (`fonts::emoji_grapheme_ranges`) asks for the colour-emoji face across the
  whole grapheme, so flags, keycaps and ZWJ sequences shape in one face. Other
  symbols prefer the configured font, then the system monospaced face
  (`GraphemeTextCache::symbol_face`), ahead of cosmic-text's proportional
  cascade.
- **Emoji and symbol fitting.** Emoji ink is fitted into the cell less a small
  margin (`fonts::emoji_box`) on whole pixels (`fonts::fit_emoji_pixels`) and
  rasterized at exactly that size (`emoji_raster`) from a bounded bitmap
  strike or a supersampled outline; bitmap sizes are checked from their
  headers before decoding. A lone one-column symbol whose ink overruns its
  column is centred and, if wider, scaled down (`fonts::fitted_symbol`,
  `fit_symbol_pixels`); letters, box drawing, braille and Nerd Font icons are
  never fitted. Fitted images share the atlas's LRU and are dropped on any
  font, size or scale change.
- **Chrome text** (tab labels, the GNOME header title, pane titlebars, the tab
  tooltip) goes through `fonts::set_chrome_text`, which asks for the emoji face
  at regular weight, because colour-emoji faces have one weight and
  cosmic-text matches a named family only at the exact weight asked. Chrome
  labels are measured and shortened by whole graphemes
  (`labels::display_width`, `take_cols_front`, `take_cols_back`), and context
  menus use the same clamped panel size in the UI, the renderer and
  `ctl ui_geometry`.
- **Combining marks.** harfrust places a mark by combining class only when the
  font has no GPOS table at all, so a font with GPOS but no anchor for a pair
  leaves the mark where its outline sits (on macOS, JetBrains Mono lacks
  U+0324 and San Francisco's GPOS only kerns). `mark_fallback`
  (`crates/kettle-render/src/mark_fallback.rs`) finds marks no applied GPOS
  lookup anchored and places them by canonical combining class, as HarfBuzz's
  fallback does. Offsets are stored per row in `pane_mark_shifts` and never
  move a mark more than a quarter line past its row. Legacy panes keep the
  shaper's placement.
- **Built-in box drawing.** With `builtin-box-drawing` on (the default), box
  drawing, block elements, Powerline separators, the U+25E2–U+25E5 triangles
  and braille are drawn by `crates/kettle-render/src/builtin_glyphs.rs`
  instead of the font, whose outlines overlap at joins and fall short of tall
  rows. The shaper gets a blank in their place, so the font's glyph never
  joins a ligature or picks a fallback face. Each mask is exactly the cell's
  pixel rectangle, snapped as the rasterizer fills the background quad
  (`pixel_edge`), and strokes are placed by one integer rule from the cell
  size, so neighbouring cells tile at any fractional size.
- **Grid geometry never moves.** None of the fitting changes grid
  rectangles, so pointer hit tests, AccessKit, `ctl ui_geometry` and IME keep
  the same cells.

glyphon 0.12 re-rasterizes every cached custom glyph through whichever
`prepare` grows its atlas and panics if that prepare has no rasterizer, and
Kettle's chrome renderers share one atlas. So built-in masks never use glyphon
custom glyphs, and the cursor's moved-mark images get their own atlas
(`cursor_marks`) that grows only in its own prepare.

A block cursor over an emoji, fitted symbol, built-in glyph or moved mark
redraws those exact images in the cursor colour from the glyph pipeline's
cursor buffer (or the `cursor_marks` atlas) and hides the pane's copy, so
moving the cursor never changes an emoji's size or a mark's place.

### Arabic joining across cells

`kettle-core::bidi` chooses Arabic presentation forms in logical order and
reports visual joining sides only at RTL levels. Tatweel (U+0640) joins too;
joining characters from other scripts do not. Lam-alef stays two cells, each
row is independent, even across soft wraps, and a stored zero-width joiner is
join-causing, as in text shapers.

Grid and bidi Legacy rows carry those sides in `GridGlyphCell`, whose full
metadata is part of the shaped-row key. `arabic_join::JoinedRow` collects
joining images during the normal glyph walk and, once both bases are drawable,
anchors them against their visual neighbours. The visual-left cell owns each
seam and emits its two connector fragments once; each samples the middle of
its base face's tatweel, uses that cell's resolved colour and stops at the
shared cell edge. A face with no tatweel mask gets no bridge. The block cursor
reuses the same masks and connectors in cursor colour.

Because Arabic glyphs (and neutrals such as U+FDFD, drawn many cells wide) can
overhang their cells, the pane walk measures rows holding highlighted
right-to-left or Arabic cells with `batching::drawn_cell_spans`, which reads
raster placements without touching the atlas. `terminal::HighlightReach`
widens selection and search fills over text drawn past their ends, within the
pane's clip. Underlines, links and cursors stay on the cell grid. This repairs
connector gaps, not proportional widths, fallback baselines or contextual mark
shaping.

## Render pass order

Each frame draws every pane from a `PaneSnapshot` the UI captured under the
pane's terminal lock. While a DEC 2026 synchronized update is open, the UI
hands the renderer the pane's last snapshot again instead of a half-parsed
grid; see [Synchronized output](terminal-core.md#synchronized-output).
Per-pane text buffers, shaping keys and titlebar caches are indexed by the
process-global pane id in `PaneView`, so a rotated split or a moved tab keeps
its shaped rows. The bundled Regular face loads in `Renderer::new`; Bold and
Italic load once a frame needs them, which invalidates text cache keys.

Quads cover earlier text, and later text covers quads. Pane dimming covers
cell backgrounds, images and cards before terminal glyphs and decorations,
whose inactive colours already include the contrast floor. Preview lanes get
their pane's dimming after all lane content:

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

- **Wallpaper first.** The wallpaper (`bg_imgs`) or the procedural starfield
  (`starfield.rs`) draws at the very back, so cell and chrome quads composite
  opaquely over it; drawing it later would hide every cell background. Chrome
  strips resolve an opaque fill from `chrome-background`, so animation never
  bleeds through the tab or status bar. Inline images (`imgs`) draw over cell
  backgrounds.
- **Background animation.** The starfield's look is fixed in constants. Its
  tick reuses the animated-image machinery through a synthetic frame clock
  capped by `STARFIELD_FPS`, while star positions come from a continuous
  clock. The event loop stops waking for background animation while the
  window is minimized or occluded. Reduced motion stops the shared
  `background_clock` (`Renderer::set_background_motion`) so no wakes are asked
  for, and resuming continues from the held frame (`resumed_clock`).
- **Menus.** Each open menu level, and a picker's card, is a rounded panel
  with a shadow. The scene pass draws levels root first, each with its
  surfaces, quads, swatches and then its own labels (`menu_level_text`), so a
  submenu covers its parent wherever they overlap. A panel's surface must draw
  before its labels, or the opaque panel would blank the menu. Chrome quads,
  the paste receipt and toasts queued before the first level draw under every
  menu; their text, in the shared chrome-text pass, draws after every level
  but is cut out of each panel. Rows, hit tests and screen-reader bounds use
  `menu::row_height` and `context_menu_row_rects`.
- **Pickers.** The wheel scrolls the list only (`PickerView::scroll`); the
  selection moves only when it scrolls out of view. Each frame records where
  it drew the list (`remember_picker_scroll`), and the keys move it only as far
  as keeps the selection in view. The theme picker's footer
  (`crates/kettle-render/src/theme_picker.rs`) gets its words, layout and
  colours from `kettle-render`, so painting, hit tests and the AccessKit text
  all come from `theme_footer_layout`. Its labels are `Role::Label` nodes with
  the text as both label and value, because the AccessKit adapters name a
  label from its value on AT-SPI and UI Automation but show the label as the
  value on macOS.
- **Bounded shape batches.** Update toasts use their own rounded-surface
  instance batch so they cannot use up media-control capacity. A 32-instance
  shape pipeline draws player controls after lane images and confirmation
  shapes after Settings text, with signed-distance icons that need no
  terminal-font glyphs; playback progress updates only shape instances.
  Terminal quad instances never grow to carry modal styling.
- **Pane outlines** meeting a decorated macOS window's rounded corners use the
  separate instanced pipeline in `crates/kettle-render/src/outline.rs`, with a
  per-corner mask, so the minimal cell-quad instance carries no radius fields.

The pane and chrome quad layers differ only in blending, and the three image
layers not at all, so a renderer compiles one replacing and one blending quad
pipeline and one image pipeline (`SharedPipelines`) and each layer keeps only
its uniforms, instances and caches. glyphon's text renderers already share one
pipeline through its `Cache`, and its `TextRenderer` instances share one
`TextAtlas`.

### Text damage and uploads

The cursor's inverted glyph under a focused block cursor has its own
one-glyph renderer, so a blink leaves the pane buffer byte-identical; the
cursor glyph is prepared in both phases, and the off phase only skips its
draw range. A blink must never invalidate or stale-draw ordinary pane glyphs.
Only the focused blinking block uses that renderer: unfocused cursors are
steady quads, and an `unchanged` solid cursor recolours its pane glyph
directly.
The damage gate runs glyphon's whole-viewport `prepare` only when a pane row
reshaped, a chrome label changed or a text overlay is open; in grid mode pane
text never forces it.

Every GPU upload goes through `upload.rs`, which holds the renderer's only
`write_buffer` and `write_texture` calls, and a source guard fails on any
upload elsewhere. Each pipeline keeps a CPU copy of its buffers and writes only
changed bytes, so an unchanged frame, a blink edge included, writes nothing.
This matters on macOS, where every buffer write blits through a staging buffer
and the Apple driver keeps its blit pool resident, counted in the process
footprint, for as long as frames keep blitting. `ui_geometry.render_uploads`
counts what a window has written.

On a Metal or Vulkan adapter that is integrated or software (never on
Windows, and never GL), the quad and glyph pipelines write instances through a
`MappedRing` of up to three mapped vertex buffers instead of the queue; wgpu
remaps a buffer only after the frames that drew from it finish. When no spare
is free or its budget is refused, data that fits goes through the queue. On a
discrete GPU a mapped vertex buffer would sit in system memory and be read
across the bus on every draw, so the ring is not used there.

### Highlight and chrome contrast

Highlight ink resolves after ANSI, hyperlink and dim attributes, against the
fill actually painted. `theme::PaneSelectionFills` resolves the focused and
unfocused selection fills once per pane frame: the focused fill reaches 3:1
against the background by moving only in lightness
(`color::with_min_contrast_same_hue`), and the unfocused fill is the nearest
grey reaching 2:1 while staying apart from the focused one
(`SELECTION_FOCUS_SEPARATION`). A cell whose own background the fill does not
separate from gets its own fill. Theme selection colours hold text to a 7:1 floor;
user-configured selection colours and search keep the 4.5:1 path. When a fill
needs help separating from its backdrop, the renderer outlines only the
exposed perimeter of the selection's visual row runs, after bidi mapping. A translucent window's desktop is unknown, so
`theme::selection_backdrop_alpha` and `theme::selection_contrast_target`
measure against the worse of the background over white or black. In a dimmed
split, highlights resolve against backgrounds as the dimmer shows them.

Chrome text is Kettle's own, so it is held to its floors on screen whatever is
behind a translucent window. `color::Backing` takes the stored surface pixel
over black and over white (lifted on macOS by `color::MACOS_BACKDROP_LIFT`,
which shows translucent windows brighter), and `Colors::on` floors an ink
against both extremes without moving it to the other side of the surface.
Where no ink can reach the floor, `chrome::text_surface_alpha` makes a solid
surface slightly more opaque, up to `MAX_TEXT_SURFACE_RAISE`; over an image
or starfield the text is best effort. `chrome_contrast_sweep_tests` sweeps
every bundled theme at several opacities.

### Cursor patch

`Renderer::present_cursor_patch` (`crates/kettle-render/src/cursor_patch.rs`)
renders the pixels a blinking cursor changes, so a Core Animation layer on
macOS can blink them while Kettle submits no GPU work. It runs right after an
off-phase frame is on screen and never changes what the window shows. It
encodes the same scene twice more into small targets holding only the patch
rectangle, cursor on and cursor off, with a viewport offset so every pipeline
keeps its full-size uniforms and nothing is uploaded. A combine pass writes
the on pixel at alpha 1 where the two differ and transparent black elsewhere,
into a drawable of the layer's `CAMetalLayer` (`attach_cursor_layer`).

Composited over the off frame, the patch is exactly the on frame, so the mask
needs no prediction of what the cursor rasterizes to. The patch covers the
cursor quad and the inverted glyph's ink, at most four cells a side. Only Apple
Metal adapters may present one; other Macs return
`Ineligible(UnmeasuredGpu)`. The result is exact only under three conditions,
and a frame that may break one reports a `CursorPatchIneligible` reason and
keeps GPU blink:

- Every changed pixel is opaque in the on frame. On a translucent surface an
  inverted glyph whose ink leaves the block breaks this, and `Auto` or
  `Inherit` alpha modes, which leave the convention to the platform, are
  ineligible.
- The small targets hold exact crops of the full frame. Flat quads and
  nearest-sampled glyphs on whole pixels crop exactly; linearly filtered
  images, outline antialiasing, a wallpaper and the starfield do not, so they
  make a frame ineligible.
- The combine's sRGB decode and re-encode returns every byte unchanged.

Validation scopes cover configuring the layer surface and creating, encoding
and submitting the patch. Core Animation keeps the last presented patch after
a failed hand-off or detach, so the UI must hide the layer unless the latest
call returned `Presented`. Configuring the layer surface waits for the shared
device to go idle, so the macOS latency harness (`scripts/perf`) must cover a
hand-off after a cursor shape or size change.

## macOS cursor blink layer

The blink counts as animation, so it stops `cursor-blink-timeout` after the
last keystroke, paste, focus change, pointer press or settings change, always
on its visible phase; output does not restart it, as in kitty and Alacritty.
A selection drag holds the cursor solid (`cursor_held_steady`). Every restart
goes through `restart_blink`, which keeps the cursor visible for one whole
period before it first goes dark (`cursor_blink::restart_edge`), and the
scheduler wakes at the edge itself (`cursor_blink::wait_for_edge`). A DEC mode
12 change restarts the phase but keeps the timeout. The phase advances at the
timer edge before the redraw request, so a delayed Wayland frame callback
cannot queue the same phase twice.

During IME composition a visible block cursor becomes a thin caret so it
cannot hide the composed glyph. Preedit paints on an opaque layer above
terminal and card text, clipped to the pane, and empty `Ime::Preedit` events
count as no preedit, so they neither move the IME nor request a frame.

Each blink edge draws a frame, which keeps the GPU driver's render pool
active. On macOS an eligible idle cursor instead blinks in a Core Animation
layer (`macos-cursor-blink-layer`, on by default):

- **Hand-off.** `about_to_wait_inner` marks an edge that hides the cursor as a
  hand-off when the half-period before it drew only its own blink frame and
  nothing else will draw soon (`cursor_blink::handoff_allowed`: no bell,
  animation, timer, IME preedit, steady-cursor modal, deferred output,
  screenshot, resize, recovery or accessibility update). The off frame
  presents as usual, then `present_cursor_patch` renders the patch into a
  `CAMetalLayer` above wgpu's layer (`macos_cursor_layer`). Only
  `CursorPatchOutcome::Presented` may show the layer. A discrete opacity
  `CAKeyframeAnimation` then blinks it for exactly the half-periods the GPU
  scheduler would still have blinked (`cursor_blink::layer_plan`), ending
  visible, so Kettle presents nothing and does not wake for the blink.
- **Exit.** Any frame ends a layer blink. `redraw` first materializes the
  phase the animation shows (`cursor_blink::materialize`) unless a DEC mode 12
  change reset it, then presents with `presentsWithTransaction` inside one
  explicit `CATransaction` that also hides the layer, so new content never
  shows under a stale cursor. Focus loss, occlusion, a size or scale change
  and a renderer rebuild hide the layer at once.
- **Transactions.** `redraw` runs from winit's before-waiting observer, which
  fires after Core Animation's commit observer, so every layer change runs in
  an explicit transaction with implicit actions off and then flushes. The
  layer has no delegate and the animation no completion block, so nothing
  calls back into the app.
- **Fallback.** A layer that cannot be set up logs once under
  `kettle::cursor_blink` and keeps GPU blink for that window. Linux and
  Windows do not use the native cursor layer (they blink on the active
  renderer), and hidden, offscreen and vi cursors never ask for a patch.
- **Diagnostics.** `ui_geometry.cursor_blink` reports who draws the blink,
  the patch rectangle, the shown phase and the layer's counters, without
  drawing a frame.

The private `cursor_exit_log` observer serves the macOS latency harness in
`scripts/perf`. It binds the launch's first pane to its native window, counts
accepted non-modifier key-downs in that window, and writes exactly one record
per counted key: the frame timing for a key whose exit frame presented, or an
`input` record otherwise. It never changes scheduling or layer ownership, is
inert off macOS, and costs one cached boolean check when disabled.
