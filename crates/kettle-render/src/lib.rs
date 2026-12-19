//! GPU renderer for pane grids, chrome, text, images, and overlays.
//!
//! Draw order is part of the contract: backgrounds and chrome, inline images,
//! pane text, scrollbars, then menu chrome and text. Changing
//! it can break transparency, clipping, or overlay readability. See
//! `docs/architecture/rendering.md` for the full pipeline.
//!
//! [`capture_png`] renders an offscreen representative frame;
//! [`offscreen_selftest`] validates shader and pipeline creation without a
//! window surface.

mod arabic_join;
mod backend;
pub use backend::{BackendChoice, HeldFrameFlush, RendererBackend, preferred_backend};
#[cfg(test)]
mod arabic_join_tests;
mod background;
mod batching;
mod capture;
mod completion;
// Presents CPU-drawn frames over wl_shm or X11 SHM, with no GPU driver.
#[cfg(target_os = "linux")]
pub mod cpu_present;
mod emoji_raster;
mod fonts;
mod geometry;
mod gpu;
mod labels;
mod link_status;
mod mark_fallback;
pub use link_status::{
    PaneStatus, avoid_hint_labels, hint_legend_layout, link_status_layout, selection_hint_layout,
};
mod overlays;
mod screenshot;
mod scrollback;
mod search;
mod selection_outline;
#[cfg(test)]
use labels::overlay_label_cols;
pub use scrollback::{
    HistoryView, KeptHistoryLabel, PaneScrollbar, ScrollbackPill, ScrollbackPillHint,
    ScrollbackPillState, ScrollbarState, kept_history_label, pane_scrollbar_geometry,
    pane_scrollbar_geometry_eased, scrollback_pill, scrollback_pill_hint, scrollbar_draw_width,
    scrollbar_hit_rect, scrollbar_hit_width,
};
mod text_field;
pub use text_field::{
    TextFieldLayout, TextFieldOverlay, text_field_cell_width, text_field_labels,
    text_field_placeholder, text_field_rects,
};
mod header_icons;
pub use header_icons::SymbolMask;
mod header_title;
mod settings;
mod tab_strip;
mod terminal;
pub use tab_strip::{
    HorizontalTabContent, activity_lane, horizontal_tab_content_layout,
    hover_close_tab_content_layout, tab_peek_badge_rect, tab_text_scale, titlebar_tab_text_scale,
};
mod theme;
mod theme_picker;
pub use theme_picker::{
    FooterHover, FooterInk, FooterLine, FooterRun, MINIMUM_CONTRAST_STEPS, Readability,
    ThemeFollow, ThemeFooterLayout, ThemePickerFooter, ThemeSlot, contrast_button_text,
    minimum_contrast_token, step_minimum_contrast, theme_follow_label, theme_footer_description,
    theme_footer_height, theme_footer_layout, theme_footer_min_columns, theme_footer_slots,
    theme_readability,
};

use background::{BgImageAnim, BgImageWorker, background_clock, starfield_time};
#[cfg(test)]
use background::{BgImageJob, BgImageResult};
#[cfg(test)]
use batching::cell_locked_glyph_offset;
use batching::{
    GlyphPositioning, MenuLevelDraw, SharedPipelines, builtin_glyph_at, builtin_glyph_instance,
    clip_quads, completion_text_damage_key, context_menu_text_damage_key, emit_cell_locked_glyphs,
    pane_outline, prepared_text_areas_damage_key, push_ime_preedit_quads, rect,
    text_bounds_for_rect, text_layout_damage_key, text_overlay_requires_continuous_prepare,
};
pub use bg_image::BgImageError;
pub use capture::{
    DebugScene, capture_png, capture_png_with, capture_png_with_annotation, offscreen_selftest,
    offscreen_selftest_with_config, render_tab_bar_preview_to_png,
};
#[cfg(test)]
use capture::{SCREENSHOT_DEMO_VERSION, screenshot_meter, screenshot_text_buffer};
use completion::{
    COMPLETION_BORDER, COMPLETION_PAD_COLUMNS, COMPLETION_SCROLL_W, completion_header_columns,
    completion_header_count, completion_header_label, completion_match_span,
    completion_panel_geometry, completion_scroll_thumb, push_completion_selection_quads,
};
#[cfg(test)]
use completion::{
    COMPLETION_MAX_COLUMNS, COMPLETION_MIN_COLUMNS, COMPLETION_RAIL_W, CompletionPanelPlacement,
    MAX_COMPLETION_ROWS,
};
pub use completion::{
    CompletionOverlay, CompletionOverlayRow, completion_overlay_rect, completion_overlay_row_rects,
};
pub use fonts::{
    PreparedFonts, StartupFonts, bundled_cell_size, clamp_font_size, metrics_for, pane_metrics,
};
#[cfg(test)]
use fonts::{TEXT_SYMBOL_PROBE, resolve_text_symbol_family};
use fonts::{font_features, load_bundled_font, measure_cell};
use geometry::{
    MACOS_WINDOW_CORNER_RADIUS_POINTS, OUTLINE_BOTTOM_LEFT, OUTLINE_BOTTOM_RIGHT,
    background_image_rect, cell_locked_pen_x, centered_text_origin, fair_placement_quotas,
    ime_preedit_rect, inline_image_clip, inline_placement_geometry, live_surface_dimensions,
    pane_backdrop_rect, pane_bottom_window_corner_mask, pane_titlebar_rect,
    placement_intersects_clip, placement_viewport_row, rect_covers_surface, rects_overlap,
    row_thumb_floor, selection_row_span, visible_selection_rows,
};
pub use geometry::{Rect4, cap_axis_cells, pane_grid_origin};
#[cfg(test)]
use geometry::{glyph_grid_col, snapshot_viewport_top};
pub use gpu::{
    AdapterEscalation, AdapterSelection, EarlyGpuInstance, FrameOutcome, GpuAdapterInfo,
    GpuAdapterKey, GpuContext, GpuFault, RendererRecoveryState, detect_gpus,
    enumerate_adapter_infos, escalation_for_attempt, gpu_info, pin_match_rank_fields,
};
#[cfg(test)]
use gpu::{
    BackendPlatform, MAX_RECOVERY_ADAPTER_ATTEMPTS, adapter_priority_for,
    backend_attempt_order_for, backend_rank_for, can_probe_native_backend_directly,
    effective_backend, has_gpu_pin, recovery_candidate_indices, should_query_preferred_adapter,
    try_adapter_candidates,
};
use gpu::{latch_gpu_fault, live_device_limits, resolve_headless_adapter};
use labels::{fit_key_hint, fit_single_line_label, middle_ellipsis, take_cols_front};
/// Size of the strip's `+`, `▾` and `≡` glyphs relative to tab text.
pub(crate) const TAB_CONTROL_GLYPH_SCALE: f32 = 2.0;
/// Space around the size chip's text, in pixels.
const RESIZE_CHIP_PAD: f32 = 14.0;
/// Size of a tab's close `×` relative to its title.
pub(crate) const TAB_CLOSE_GLYPH_SCALE: f32 = 1.5;

pub use labels::{
    display_width, fit_pane_titlebar_title, fit_tab_segment_title, tab_segment_label,
    tab_segment_label_cut,
};
#[cfg(test)]
use labels::{fit_tab_path, fit_tab_title};
#[cfg(test)]
use overlays::input_bar_colors;
pub use overlays::{
    ConfirmDialogButton, ConfirmDialogDetail, ConfirmDialogFinding, ConfirmDialogOverlay,
    ContextMenu, ContextMenuRow, HintLabel, ImePreedit, LAYOUT_PICKER_ICON,
    MediaPasteReceiptGeometry, MediaPasteReceiptHit, MediaPasteReceiptKind,
    MediaPasteReceiptOverlay, MenuStatus, MenuToggle, NotificationGeometry, Overlay,
    PickerScrollbarGeometry, PromptJumpHighlightOverlay, StatusBar, THEME_PICKER_ICON,
    TITLE_EDIT_ICON, TabActivity, TabBar, TabPeekBadge, TabSeg, TitleEditOverlay,
    UpdateToastGeometry, UpdateToastHit, UpdateToastOverlay, WindowControl, WindowControlButton,
    context_menu_row_rects, format_media_size, global_search_picker_prefix, hint_label_rect,
    layout_picker_prefix, media_paste_receipt_geometry, menu, menu_option_row, menu_row_chars,
    menu_row_description_left, menu_row_option, notification_geometry,
    notification_geometry_with_notices, notification_geometry_with_notices_scaled,
    persistent_notice_geometry, persistent_notice_geometry_at_bottom, picker_scrollbar_geometry,
    picker_scrollbar_offset_for_y, tab_drag, theme_picker_prefix, title_edit_prefix,
    toast_text_rows, update_toast_columns, update_toast_geometry,
};
use overlays::{
    MAX_LANE_IMAGES, NEW_TAB_MENU_GLYPH, NEW_TAB_PLUS_GLYPH, context_menu_panel_width,
    media_paste_receipt_text, menu_chrome_quads, push_input_bar, push_resize_overlay_chrome,
    scroll_arrow_glyphs, toast_buffer_text,
};
#[cfg(test)]
use overlays::{
    context_menu_clip_indicators, media_paste_receipt_compact_title, remote_warning_columns,
};
#[cfg(test)]
use screenshot::{
    MAX_SCREENSHOT_PERSISTENCE_JOBS, ScreenshotPersistencePermit, ScreenshotPersistencePool,
    create_screenshot_file, crop_screenshot, persist_screenshot_file_if,
    persist_screenshot_file_with_steps, screenshot_publication_error_message,
    screenshot_target_bytes, wait_for_screenshot_submission_with,
};
pub use screenshot::{
    ScreenshotCancellation, ScreenshotOutputPolicy, ScreenshotRecoveryWake, ScreenshotRequest,
};
use screenshot::{ScreenshotWorker, unpremultiply_rgba8};
#[cfg(test)]
use screenshot::{persist_screenshot_file, persist_screenshot_file_with_flush};
pub use search::{
    MAX_SEARCH_MATCH_TICKS, SearchBarGeometry, SearchCaseMode, SearchControl, SearchEditorCluster,
    SearchMatchTick, SearchOverlay, SearchStatus, search_bar_columns, search_bar_geometry,
    search_match_label,
};
use search::{
    SEARCH_FOCUSED_FILL_ALPHA, SEARCH_SEGMENTS, cluster_spans, cluster_stops, search_bar_segments,
    search_editor_body, segment_clusters, shape_search_segment, stop_x,
};
#[cfg(test)]
use search::{
    SearchBarSegment, SearchBarWidths, drop_cols_front, grapheme_clusters, merge_clusters,
    starts_right_to_left,
};
#[cfg(test)]
use search::{search_bar_text, search_editor_label, search_focused_label};
#[cfg(test)]
use settings::SettingsTextKind;
use settings::settings_text_items;
pub use settings::{
    SettingsControl, SettingsCursorPreview, SettingsHintLine, SettingsHit, SettingsHover,
    SettingsLayout, SettingsOverlay, SettingsPanelGeometry, SettingsResetChip, SettingsRow,
    SettingsRowGeometry, SettingsScrollbarGeometry, settings_control_height,
    settings_cursor_preview_rect, settings_hit_test, settings_hit_test_with_text_width,
    settings_layout, settings_panel_geometry, settings_scrollbar_geometry,
    settings_scrollbar_offset_for_y, settings_scrollbar_thumb, settings_switch_size,
    settings_value_rect,
};
pub use terminal::{HighlightRect, LinkRect, PaintedCard, PaneBroadcast, PaneView};
use terminal::{
    PendingCursorGlyph, cursor_glyph_damage_key, cursor_glyph_top, invalidate_pane_titlebar_texts,
};
#[cfg(test)]
use terminal::{
    ShapedRow, ime_cursor_shape, push_cell_decorations, push_underline_quads, run_attrs,
    search_highlight_at,
};
use theme::{
    CellHighlight, CompletionPalette, MinimumContrastCache, background_has_wallpaper,
    completion_palette_with_colors, composed_bg_alpha, confirm_dialog_border_color,
    desired_alpha_mode, dim_blend, final_scene_is_uniformly_opaque, gc, inactive_pane_amount,
    needs_postmultiplied_presentation, pane_border_style, pane_inactive_amount, pick_titlebar_bg,
    resolve_chrome_bg, resolved_cell_foreground_cached, resolved_highlight_foreground_cached, srgb,
    srgb_encode, surface_clear_color,
};
#[cfg(test)]
use theme::{attributed_foreground, completion_palette, resolved_cell_foreground};
pub use theme::{bell_flash_alpha, confirm_dialog_text_color, window_requires_alpha_surface};
#[cfg(test)]
use theme::{completion_selection_surface, solid_blend};

mod bg_image;

mod card_marks;

mod card_scene;

mod inline_cards;

pub use card_scene::duration_label;

pub use inline_cards::{
    CardHarness, CardPlacement, CardPoster, CardRefusal, CardSpec, InlineCards, MAX_CARD_COLUMNS,
    MAX_PANE_CARDS, cli_card_text,
};

mod chrome;

mod color;

mod confirm;

pub use confirm::{ConfirmDetailLayout, ConfirmDialogLayout, access_key_index};

mod cpu_raster;

mod cursor_marks;

mod cursor_patch;

mod frame_cache;

mod cursor_policy;

mod builtin_glyphs;

mod glyphpipe;

#[cfg(test)]
mod headless_tests;
#[cfg(test)]
mod selection_contrast_gpu_tests;
#[cfg(test)]
mod visual_parity_tests;

mod imgpipe;

mod media_lane;

mod media_transport;

mod media_viewport;

mod outline;

mod pipeline_build;

mod present;

mod quad;

mod reveal;
#[cfg(test)]
mod reveal_frame_tests;
pub use reveal::{OverlayMotion, Reveal};
use reveal::{reveal_images, reveal_quads, reveal_surfaces, reveal_text, run_color};
mod rounded_surface;
mod update_toast;

mod snapshot;

mod bidi_rows;

mod starfield;

mod upload;

pub use cursor_patch::{CursorPatchFailure, CursorPatchIneligible, CursorPatchOutcome, PatchRect};

pub use upload::{RenderUploads, UploadCounts};

pub use bg_image::{
    BgFrame, BgImage, bg_current_frame, decode_bg_image, decode_bg_image_frames,
    decode_bg_image_frames_with_blur, decode_bg_image_with_blur,
};

pub use bidi_rows::PaintedBidi;
pub use snapshot::{PaneSnapshot, SnapCell};

use std::sync::Arc;

use alacritty_terminal::term::cell::Flags;

use anyhow::{Result, anyhow};

use glyphon::cosmic_text::{
    Align, AttrsList, AttrsOwned, BufferLine, FeatureTag, FontFeatures, LineEnding, Wrap, fontdb,
};

use glyphon::{
    Attrs, Buffer as TextBuffer, Color as GColor, Family, FontSystem, Metrics, Resolution, Shaping,
    Style, SwashCache, TextArea, TextBounds, Weight,
};

// glyphon's GPU objects, behind the backend seam (see `backend::text`).
use backend::text::{Cache, TextAtlas, TextRenderer, Viewport};

use backend::RenderDevice;
use backend::layers::{
    ImageLayer, ImageSharedLayer, OutlineLayer, PresentLayer, QuadLayer, RoundedSurfaceLayer,
    StarfieldLayer,
};

// `kettle_config::TextRenderer` (the grid|legacy mode enum) is aliased so it
// doesn't collide with glyphon's `TextRenderer` (the renderer) imported above.
use kettle_config::{Config, Rgb, ScrollbarMode, TextRenderer as TextRendererMode};

use kettle_i18n::{Language, Text, Translator};

use raw_window_handle::{DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle};

pub use color::{
    dim as dim_color, lightness, perceptual_wash_alpha, relative_luminance, reply_for_query,
    reply_for_text_area_size, resolve, resolve_query,
};

use glyphpipe::{GlyphClip, GlyphInstance, GlyphPipeline, RasterGlyph};

use outline::{OutlineInstance, OutlinePipeline};

use quad::{QuadInstance, QuadPipeline};

/// The production source of the renderer modules, excluding test-only items.
#[cfg(test)]
fn production_source() -> String {
    let production = [
        kettle_test_support::production_source(include_str!("lib.rs")),
        kettle_test_support::production_source(include_str!("terminal.rs")),
        kettle_test_support::production_source(include_str!("fonts.rs")),
        kettle_test_support::production_source(include_str!("overlays.rs")),
        kettle_test_support::production_source(include_str!("batching.rs")),
        kettle_test_support::production_source(include_str!("arabic_join.rs")),
        kettle_test_support::production_source(include_str!("theme.rs")),
        kettle_test_support::production_source(include_str!("search.rs")),
        kettle_test_support::production_source(include_str!("text_field.rs")),
        kettle_test_support::production_source(include_str!("completion.rs")),
        kettle_test_support::production_source(include_str!("settings.rs")),
        kettle_test_support::production_source(include_str!("geometry.rs")),
        kettle_test_support::production_source(include_str!("gpu.rs")),
        kettle_test_support::production_source(include_str!("background.rs")),
        kettle_test_support::production_source(include_str!("screenshot.rs")),
        kettle_test_support::production_source(include_str!("labels.rs")),
        kettle_test_support::production_source(include_str!("capture.rs")),
    ]
    .join("\n");
    assert!(
        !production.contains("fn production_source()"),
        "the production slice retained its own helper"
    );
    assert!(
        !production.contains("#[test]"),
        "the production slice retained a test function"
    );
    assert!(
        !production.contains("#[cfg(test)]"),
        "the production slice retained a test-only item"
    );
    production
}

#[cfg(test)]
mod font_reload_tests;

#[cfg(test)]
mod dim_blend_tests;

#[cfg(test)]
mod context_menu_row_width_tests;

#[cfg(test)]
mod picker_chrome_tests;

/// The search segment buffer a text field's placeholder is shaped into; the
/// field itself uses the first three (prefix, editor, hint).
const TEXT_FIELD_PLACEHOLDER_SEGMENT: usize = 3;
const _: () = assert!(TEXT_FIELD_PLACEHOLDER_SEGMENT < SEARCH_SEGMENTS);

pub use media_lane::{
    MediaCanvas, MediaLaneEdge, MediaLaneFrame, MediaLaneGeometry, MediaLaneHit, MediaLaneMode,
    MediaLanePanel, MediaLanePlay, MediaLaneScrubber, MediaLaneSender, MediaLaneSound,
    MediaLaneSource, MediaLaneTile, media_lane_control_enabled, media_lane_geometry,
    media_lane_geometry_scaled, media_lane_header_room,
};

pub use media_viewport::{MAX_MEDIA_ZOOM, MEDIA_ZOOM_STEP, MIN_MEDIA_ZOOM, MediaViewport};

pub struct Renderer {
    /// `None` only for the headless renderer tests build: it draws into the
    /// offscreen capture target alone.
    surface: Option<wgpu::Surface<'static>>,
    /// The shared GPU context, or the CPU backend's frame state.
    device: RenderDevice,
    /// Shared CPU/GPU retained-resource scope for this renderer window.
    graphics_budget: kettle_core::GraphicsBudget,
    config: wgpu::SurfaceConfiguration,
    supported_alpha_modes: Vec<wgpu::CompositeAlphaMode>,

    font_system: FontSystem,
    /// The face to request for a codepoint Unicode renders as text by default,
    /// when this system has one. `None` leaves such cells on the platform
    /// fallback cascade.
    text_symbol_family: Option<&'static str>,
    /// The colour-emoji face to request for a grapheme carrying U+FE0F, when
    /// this system has one.
    emoji_family: Option<&'static str>,
    grapheme_text_cache: fonts::GraphemeTextCache,
    swash: SwashCache,
    atlas: TextAtlas,
    viewport: Viewport,
    text_renderer: TextRenderer,
    /// Cell-locked pane-text renderer (the default `text-renderer=grid`
    /// path). Pins every glyph to its grid cell so fallback/ligature/CJK glyphs
    /// can't drift off the `col*cell_w` grid that selection / cursor / hit-testing
    /// use. glyphon's `text_renderer` above still draws chrome / titlebars /
    /// menus / the cursor glyph (none of which are grid-locked).
    glyph_pipeline: GlyphPipeline,
    /// Pooled per-frame scratch for the glyph instances emitted into
    /// `glyph_pipeline` (high-water-mark reuse like `quad_scratch`).
    glyph_instances: Vec<GlyphInstance>,
    /// Pooled per-pane scissor ranges paired with `glyph_instances`, so each
    /// pane's text is clipped to its own rect at draw time (persists across idle
    /// frames alongside the instance buffer).
    glyph_clips: Vec<GlyphClip>,
    /// The emoji clusters in `glyph_instances`, so the block cursor draws a
    /// cluster from the pane's own images (see `PaneEmojiCell`).
    emoji_cells: Vec<terminal::PaneEmojiCell>,
    /// Where the block cursor redraws an emoji cluster from the pane's own
    /// images (`[x, y, w, h]`), or `None` when glyphon draws its glyph.
    cursor_emoji_bounds: Option<[f32; 4]>,
    /// Pooled per-run scratch: byte offset of each cell's base scalar.
    /// Attached zero-width marks share their base cell's column. Reused
    /// across runs/frames to keep the glyph-emit walk allocation-free.
    glyph_char_starts: Vec<u32>,
    /// Cell-locked glyph instance buffer needs a forced upload after the GPU
    /// pipeline is cleared, even if pane text/layout hashes did not change.
    /// Without this, a font/scale/cache invalidation can drop the live draw
    /// count to zero and cursor-only frames keep presenting blank pane text.
    grid_glyphs_dirty: bool,
    /// Text-area / grid-glyph layout damage key. Cursor blink must not
    /// be part of this key: a blink changes cursor quads / cursor glyph only,
    /// never pane text glyph instances. Geometry, cell metrics, renderer mode,
    /// font shaping inputs, and pane viewport dimensions do belong here because
    /// cached glyph vertices/text areas become stale even when row contents did
    /// not reshape.
    last_text_layout_key: Option<u64>,
    /// Bundled Regular is loaded eagerly; styled faces are loaded on first
    /// bold/italic terminal content so first-window startup pays for one face,
    /// not the full family.
    bundled_style_faces_loaded: bool,
    /// Pane id currently occupying each per-pane buffer/cache slot.
    pane_buffer_ids: Vec<Option<u64>>,
    pane_buffers: Vec<TextBuffer>,
    /// Pooled scratch for `build_pane`'s per-cell style runs,
    /// reused across frames. Both the Vec backing store AND each run's `String`
    /// buffer are recycled (the builder writes into slots by index rather than
    /// pushing fresh `String`s), so a busy colored pane no longer mints dozens–
    /// hundreds of `String` allocations on the 60 fps render hot path. Same
    /// high-water-mark pooling as `pane_buffers`.
    span_scratch: Vec<(String, Rgb, bool, bool)>,
    /// Pooled scratch for `build_pane`'s line-break indices.
    span_breaks_scratch: Vec<usize>,
    /// Per-frame cache for WCAG foreground lifts. Visible grids repeat a small
    /// palette across thousands of cells, while the lift itself performs a
    /// bisection with many nonlinear color conversions.
    minimum_contrast_cache: MinimumContrastCache,
    /// How opaque this frame shows a pane's default background over the
    /// desktop (`1.0` when nothing shows through), for selection contrast.
    selection_backdrop_alpha: f64,
    chrome_colors: chrome::Colors,
    /// Per-pane, per-row content keys for the line-level shaping cache.
    /// `build_pane` hashes each grid row's style runs (text, fg, bold, italic).
    /// A row whose key matches last frame is skipped entirely, so its
    /// `BufferLine` keeps its shaped and laid-out caches and an idle blink
    /// repaint does not re-shape visible text. Grown and truncated in lockstep
    /// with `pane_buffers`, because the keys describe what is in the buffer at
    /// that index.
    pane_line_keys: Vec<Vec<u64>>,
    /// Per-pane key over the inputs that change how a row SHAPES
    /// without changing its run tuples — font-family variants, ligature
    /// toggle, font-features, shaping mode. On mismatch the pane's row keys
    /// are wiped so every row re-sets via `reset_new` (the only path that
    /// updates a `BufferLine`'s internal shaping mode).
    pane_style_keys: Vec<u64>,
    /// Each pane's row bidi layouts, grown and truncated with `pane_buffers`.
    pane_bidi: Vec<bidi_rows::PaneBidi>,
    /// Each pane's per-row fallback mark placements
    /// (`mark_fallback::line_shifts`), recomputed only when a row reshapes and
    /// kept in step with `pane_line_keys`.
    pane_mark_shifts: Vec<Vec<mark_fallback::LineShifts>>,
    /// Glyph bounds and GPOS answers behind `pane_mark_shifts`.
    mark_cache: mark_fallback::MarkCache,
    /// Each pane's cells that Kettle draws itself this frame (box drawing,
    /// blocks, Powerline, braille; see `builtin_glyphs`), and a hash of them
    /// so that a change to them alone re-emits the glyph instances. Grown and
    /// truncated with `pane_buffers`.
    pane_builtins: Vec<Vec<builtin_glyphs::BuiltinCell>>,
    pane_builtin_keys: Vec<u64>,
    /// Line widths for those glyphs at the current face, size and scale.
    builtin_strokes: builtin_glyphs::Strokes,
    /// The one buffer every built-in mask cache miss is drawn into.
    builtin_mask: Vec<u8>,
    /// The row layouts the last frame drew, and those of the last frame
    /// presented, for pointer hit tests.
    drawn_bidi: Vec<PaintedBidi>,
    painted_bidi: Vec<PaintedBidi>,
    /// Pooled scratch for assembling one row's text.
    line_text_scratch: String,
    /// Chrome-label caches (titlebar / tab / status / glyph
    /// buttons) gate their `Buffer::set_text` (which re-shapes
    /// unconditionally) on text equality. Text-only keys are sound while the
    /// font family is stable; this key invalidates them all when it changes.
    chrome_style_key: u64,
    /// Hash of the chrome label text shaped last frame
    /// (titlebars, tab labels, status, resize chip). When it is unchanged AND
    /// no pane row reshaped AND no overlay is open, the whole-viewport glyphon
    /// `prepare` (which re-encodes EVERY visible glyph's vertices) is skipped
    /// and the cached vertex buffers are re-rendered as-is.
    last_chrome_hash: u64,
    /// Set before a fallible shared-atlas text prepare and cleared only after
    /// every text renderer succeeds. Buffer/damage caches are updated while
    /// the frame is assembled, so this latch forces a retry after an error
    /// instead of accepting partially retained vertices as current.
    text_prepare_dirty: bool,
    /// Whether any text overlay (settings, palette, search, menu, ...) was open
    /// the previous frame. The `need_prepare` damage gate forces a glyphon
    /// prepare while an overlay is open. On the frame an overlay closes, the
    /// gate would otherwise see no overlay and no change, skip the prepare, and
    /// keep drawing the closed panel's cached text until the next keystroke.
    /// This flag lets the close transition force one clearing prepare.
    last_overlay_open: bool,
    /// Dedicated renderer + 1-line buffer for the focused
    /// solid-block cursor's foreground glyph, drawn in its own pass on top of
    /// the cursor block quad. Decoupling it from the pane text buffer is what
    /// lets a blinking BLOCK cursor (the default) skip the whole-viewport
    /// `prepare` between content changes — the block toggles a quad + a single
    /// glyph, not a buffer reshape. Shares `atlas`/`viewport` like
    /// `menu_text_renderer`.
    cursor_glyph_renderer: TextRenderer,
    cursor_glyph_buffer: TextBuffer,
    /// Set during the focused pane's `build_pane` when a solid block cursor is
    /// visible; consumed (and reset) each frame in `render_frame_with_status`.
    pending_cursor_glyph: Option<PendingCursorGlyph>,
    /// Vertex/layout key last prepared into `cursor_glyph_renderer`. Stable
    /// cursor frames (including menu hover) can render its retained vertices;
    /// any main text prepare still forces a refresh in case the shared atlas
    /// repacked.
    cursor_glyph_cache: terminal::CursorGlyphCache,
    /// The surface rectangles of the cursor glyph's images when its cluster
    /// has fallback-placed marks (`mark_fallback::cursor_images`) and they
    /// are drawn as glyphon custom glyphs; empty when glyphon draws the
    /// shaped buffer. Kept with the retained vertices for the cursor patch.
    cursor_mark_images: Vec<[i32; 4]>,
    /// The atlas and renderer that draw those images, made on first use.
    cursor_marks: Option<cursor_marks::CursorMarks>,
    /// glyphon's pipeline cache, for atlases made after startup.
    glyphon_cache: Cache,
    /// Last text shaped into each `pane_titlebar_buffers` slot.
    pane_titlebar_texts: Vec<String>,
    /// Last text shaped into each `tab_buffers` slot.
    tab_texts: Vec<String>,
    /// Last text shaped into each `hint_buffers` slot. Quick-select labels are
    /// byte-stable while the overlay is open, so this gate skips re-shaping up
    /// to ~100 of them on every blink/keystroke redraw (cheap under no-fallback
    /// shaping, real work under Advanced).
    hint_texts: Vec<String>,
    /// Last text shaped into `tab_close_buffer` / `tabbar_buffer`
    /// / `new_tab_arrow_buffer` / `status_bar_buffer`. The first three are
    /// constant glyphs, so after frame 1 these gates always hold.
    tab_close_text: String,
    tabbar_text: String,
    new_tab_arrow_text: String,
    /// Last text shaped into the overflow scroll-arrow buffers; it changes
    /// only when the bar moves between a side and the top or bottom.
    scroll_left_text: String,
    scroll_right_text: String,
    status_bar_text: String,
    /// Ghostty parity: the transient resize chip's text buffer and its
    /// equality gate (re-shaped only when the grid size changes).
    scrollback_buffers: Vec<TextBuffer>,
    /// Last text shaped into each `scrollback_buffers` slot; `None` until
    /// one is, or after a font reload.
    scrollback_shaped: Vec<Option<String>>,
    resize_overlay_buffer: TextBuffer,
    resize_overlay_text: String,
    update_toast_buffers: Vec<TextBuffer>,
    update_toast_text: Vec<String>,
    /// Input-method preedit buffer and equality gate.
    ime_buffer: TextBuffer,
    ime_quads: QuadLayer,
    ime_text_renderer: TextRenderer,
    ime_prepared: bool,
    ime_text: String,
    /// Pooled scratch for the per-frame cell/UI quad list, so
    /// `render_frame_with_status` does not allocate a fresh `Vec` of
    /// `panes*16+256` `QuadInstance`s every frame. Taken and cleared at the
    /// top of the frame, returned after the GPU upload; same high-water pooling
    /// as `span_scratch`.
    quad_scratch: Vec<QuadInstance>,
    /// Where the focused pane's blinking cursor sits in the uploaded `quads`,
    /// so the off phase can skip it at draw time. The cursor is always built
    /// and uploaded; a blink edge changes only this draw. `None` when no
    /// cursor can blink (none drawn, or vi mode, which never blinks).
    cursor_quad_range: Option<std::ops::Range<u32>>,
    /// Text prepares run so far, one per glyphon prepare call (the pane, menu
    /// and cursor-glyph renderers). Steady frames, blink edges included,
    /// should add none.
    text_prepares: u64,
    chrome_prepares: u64,
    /// Pane rows shaped so far. A row whose content another row showed last
    /// frame takes that row's shaped line and is not counted.
    rows_shaped: u64,
    /// Frames presented to the window so far.
    frames_presented: u64,
    /// What the frame on screen drew, so `present_cursor_patch` can encode
    /// the same scene again. `None` from the start of every frame until it
    /// is presented. Headless tests record the capture in place of a present.
    last_scene: Option<cursor_patch::SceneFacts>,
    /// The cursor patch's combine pipeline and on/off targets, built at the
    /// first hand-off and freed on detach.
    cursor_patch: Option<cursor_patch::PatchPipeline>,
    /// The Core Animation layer the UI placed over the cursor.
    #[cfg(target_os = "macos")]
    cursor_layer: Option<cursor_patch::CursorLayerSurface>,
    /// Terminator parity, per-pane-titlebar: one TextBuffer per pane
    /// for the title text drawn in the titlebar quad (see
    /// `pick_titlebar_bg`). Reused across redraws to amortize
    /// allocation; trimmed/grown alongside pane_buffers.
    pane_titlebar_buffers: Vec<TextBuffer>,
    tab_buffers: Vec<TextBuffer>,
    tab_hint_buffers: std::collections::HashMap<usize, TextBuffer>,
    tab_peek_badge_buffers: Vec<TextBuffer>,
    tab_peek_badge_texts: Vec<String>,
    hint_buffers: Vec<TextBuffer>,
    pane_status_buffers: Vec<TextBuffer>,
    /// Last text shaped into each `pane_status_buffers` slot, gated like
    /// `scrollback_shaped`.
    pane_status_shaped: Vec<Option<String>>,
    /// One text buffer per row of the right-click context menu. Reused
    /// across openings to amortize allocation; trimmed when the row
    /// count shrinks for a smaller menu.
    context_menu_buffers: Vec<TextBuffer>,
    /// Last shaped text per menu row; unchanged rows skip reshaping.
    context_menu_texts: Vec<String>,
    context_menu_match_keys: Vec<u64>,
    /// Dropdown-parity: one buffer per row's right-aligned shortcut
    /// hint (empty-hint rows shape nothing). Pooled like its sibling.
    context_menu_hint_buffers: Vec<TextBuffer>,
    /// Last text shaped into each `context_menu_hint_buffers` slot.
    context_menu_hint_texts: Vec<String>,
    /// One buffer per row's description (a palette command's secondary
    /// text after its label); rows without one shape nothing.
    context_menu_description_buffers: Vec<TextBuffer>,
    /// Last text shaped into each `context_menu_description_buffers` slot.
    context_menu_description_texts: Vec<String>,
    /// The theme picker footer's lines, and what each was last shaped from.
    theme_footer_buffers: Vec<TextBuffer>,
    theme_footer_keys: Vec<u64>,
    /// Every footer line's key together, for the chrome's damage hash.
    theme_footer_key: u64,
    /// Shaped settings slots, truncated to the shared layout's visible text.
    settings_buffers: Vec<TextBuffer>,
    settings_texts: Vec<u64>,
    /// Separate shaping pools for completion command tokens and secondary
    /// descriptions so command labels stay crisp and descriptions muted.
    completion_buffers: Vec<TextBuffer>,
    completion_texts: Vec<String>,
    /// Match spans and selection state change glyph colors even when label text
    /// matches, so reshape invalidation must track both.
    completion_spans: Vec<Option<(usize, usize)>>,
    completion_selected: Vec<bool>,
    /// Emphasis color is baked into each shaped buffer rather than supplied by
    /// `TextArea`, so live theme or accent changes must trigger a reshape.
    completion_emphasis_colors: Vec<Rgb>,
    completion_description_buffers: Vec<TextBuffer>,
    completion_description_texts: Vec<String>,
    /// Card header: `Completions · fish` on the left, the match count on the
    /// right. Part of the list container, never a candidate row.
    completion_header_buffer: TextBuffer,
    completion_header_text: String,
    completion_count_buffer: TextBuffer,
    completion_count_text: String,
    media_receipt_title_buffer: TextBuffer,
    media_receipt_title_text: String,
    media_receipt_detail_buffer: TextBuffer,
    media_receipt_detail_text: String,
    media_receipt_dismiss_buffer: TextBuffer,
    tabbar_buffer: TextBuffer,
    /// The `▾` new-tab dropdown-arrow glyph, in its own buffer
    /// (drawn left of `+`) so it lands precisely in `new_tab_menu` and the `+`
    /// stays put in `new_tab`. Unused when the dropdown is disabled.
    new_tab_arrow_buffer: TextBuffer,
    tab_tooltip_buffer: TextBuffer,
    tab_tooltip_text: String,
    tab_tooltip_suffix: Option<String>,
    /// The line cap, wrap width and text size the tooltip was shaped for.
    tab_tooltip_fit: (usize, u32, u32),
    /// The GNOME header's icons and window-button discs, by icon and side.
    header_icon_masks: header_icons::IconMasks,
    /// Whether the bundled title face is in `font_system`; `None` until the
    /// first lone GNOME-header title asks for it.
    header_title_face: Option<bool>,
    /// The lone GNOME-header title as shaped, what it was fitted from, and
    /// its width; `header_title_scratch` measures the candidates.
    header_title_buffer: TextBuffer,
    header_title_scratch: TextBuffer,
    header_title_key: Option<header_title::HeaderTitleKey>,
    header_title_width: f32,
    tab_bell_mask: tab_strip::BellMask,
    /// The tab bar's overflow scroll-arrow glyphs (`‹ ›` across a top or
    /// bottom bar, `⌃ ⌄` down a side one), each in its own buffer, reshaped
    /// only when the glyph changes. Drawn only while the bar overflows.
    scroll_left_buffer: TextBuffer,
    scroll_right_buffer: TextBuffer,
    /// Single shared `✕` glyph buffer placed into each tab's `seg.close` via
    /// per-tab `TextArea`s so color (dim at rest, red on hover) and position
    /// stay independent of tab title text.
    tab_close_buffer: TextBuffer,
    search_segment_buffers: Vec<TextBuffer>,
    search_segment_texts: Vec<String>,
    /// Selection span and baked colour currently shaped into
    /// `search_segment_buffers[1]`, so changing selection, theme, or reveal
    /// alpha reshapes the editor segment.
    search_editor_selection: Option<(usize, usize, GColor)>,
    /// Glyph boundaries of the query painted last frame, as (query byte,
    /// window x). Empty while the search lane is closed.
    search_editor_stops: Vec<(usize, f32)>,
    /// The clusters of the query painted last frame, in query bytes and
    /// window x. Empty while the search lane is closed.
    search_editor_clusters: Vec<SearchEditorCluster>,
    /// Whether the query painted last frame reads right to left.
    search_editor_rtl: bool,
    /// Status-bar text. Single line, reused every frame
    /// via `set_text` — same one-buffer pattern `tabbar_buffer` uses
    /// for tab labels. Stays at length 0 when the status bar is off.
    status_bar_buffer: TextBuffer,

    /// Pane interiors, drawn with replace blending so overlapping panes do
    /// not compound their configured transparency.
    pane_bases: QuadLayer,
    quads: QuadLayer,
    /// Rounded pane outlines used only where a decorated native window clips
    /// an outer pane corner. Kept out of `QuadInstance`: cell backgrounds
    /// dominate that buffer, and paying a larger instance for every cell to
    /// fix at most two window corners would be the wrong hot-path trade-off.
    pane_outlines: OutlineLayer,
    /// Pane backgrounds, images and cards dim before contrast-resolved text.
    pane_dimming: QuadLayer,
    text_decorations: QuadLayer,
    /// Preview-lane dimming and scrollbars draw after lane content.
    overlay_quads: QuadLayer,
    /// Third quad pass drawn after the overlay quads, for overlay chrome
    /// (context menu, settings panel, confirm bar, resize chip, and similar).
    /// It draws between `overlay_quads` and `menu_text_renderer`, so the panels
    /// sit above pane dimming and the main text while their own labels land
    /// *on top of* the panel bg.
    menu_quads: QuadLayer,
    /// Dedicated TextRenderer for the text drawn over `menu_quads`
    /// (settings lines, the resize chip, hint labels, ...; menu rows have
    /// `menu_level_text`). Shares
    /// `atlas` + `viewport` with `text_renderer` (glyphon allows multiple
    /// renderers against one atlas); rendered after `menu_quads` so menu labels
    /// sit above the panel bg.
    menu_text_renderer: TextRenderer,
    rounded_surfaces: RoundedSurfaceLayer,
    toast_surfaces: RoundedSurfaceLayer,
    /// Every open menu or picker level's shadow, panel and selection, drawn
    /// level by level (`menu_level_draws`).
    menu_surfaces: RoundedSurfaceLayer,
    /// Menu row swatches, drawn above the row highlight and below row text.
    menu_swatch_surfaces: RoundedSurfaceLayer,
    /// Each open menu level's slice of `menu_surfaces`, `menu_quads` and
    /// `menu_swatch_surfaces`, root first.
    menu_level_draws: Vec<MenuLevelDraw>,
    /// Each open menu level's labels, drawn after that level's chrome and
    /// before the next level, so a submenu covers its parent's text.
    menu_level_text: Vec<TextRenderer>,
    card_surface_count: u32,
    transport_surface_count: u32,
    viewer_bg_surface_count: u32,
    viewer_transport_surface_count: u32,
    settings_surface_count: u32,
    confirmation_text_renderer: TextRenderer,
    confirmation_text: confirm::ConfirmText,
    confirmation_labels_prepared: bool,
    imgs: ImageLayer,
    card_base: QuadLayer,
    card_cursors: QuadLayer,
    card_cursor_quad_range: Option<std::ops::Range<u32>>,
    card_decoration: QuadLayer,
    card_posters: Option<ImageLayer>,
    /// The preview lanes: their panels' quads, their images (charged to the
    /// preview account like card posters, made on first use) and their text,
    /// drawn above the terminal and below every overlay.
    lane_quads: QuadLayer,
    lane_img: Option<ImageLayer>,
    animation_slots: Vec<(u64, bool, usize)>,
    lane_text_renderer: TextRenderer,
    /// Each lane's text, by pane, kept while its lane shows.
    lane_texts: std::collections::HashMap<u64, media_lane::LaneText>,
    /// Whether the lane text renderer last prepared any text, so closing the
    /// last lane prepares it once more, empty.
    lane_labels_prepared: bool,
    /// Centered floating media viewer layer, drawn above pinned lanes and pane
    /// scrollbars/dimming so other panes' pinned lanes dim behind its backdrop.
    viewer_quads: QuadLayer,
    viewer_img: Option<ImageLayer>,
    viewer_text_renderer: TextRenderer,
    viewer_labels_prepared: bool,
    card_image_shared: ImageSharedLayer,
    card_frames: Vec<inline_cards::CardFrame>,
    card_scene: card_scene::CardScene,
    /// The cards the last frame drew, presented or not: the next frame
    /// draws them again, so their shelf items' pixels must stay.
    drawn_cards: Vec<PaintedCard>,
    /// The cards on screen: those of the last frame presented. A press there
    /// is the card's, so a frame that never reached the screen leaves them.
    painted_cards: Vec<PaintedCard>,
    /// For each of `painted_cards`, whether that frame showed its image.
    painted_shown: Vec<bool>,
    card_text_renderer: TextRenderer,
    card_label_buffers: Vec<TextBuffer>,
    card_label_texts: Vec<String>,
    card_labels_prepared: bool,
    /// Single-instance overlay pipeline drawn between menu chrome and menu
    /// text, so the receipt thumbnail cannot cover its own status labels.
    media_receipt_img: ImageLayer,
    /// Dedicated pipeline for the **background image (wallpaper)**, drawn at
    /// the very back, between the surface clear and the cell/chrome `quads`
    /// pass. Cell backgrounds (selection, syntax, TUI panels), chrome (tab bar /
    /// status bar / per-pane titlebars), and pane borders therefore composite
    /// OPAQUELY on top of the wallpaper (the standard kitty / wezterm /
    /// alacritty layering). Inline kitty / sixel images stay in `imgs`, drawn
    /// *after* the quads so they sit over cell backgrounds.
    bg_imgs: ImageLayer,
    /// Procedural starfield wallpaper (`background-type = starfield`),
    /// drawn in the same back-most slot as `bg_imgs`. Stateless on the GPU side
    /// (just a per-frame uniform); the only state is `starfield_started`.
    starfield: StarfieldLayer,
    presentation: PresentLayer,
    /// Playback clock for the starfield drift — its `background_clock` feeds
    /// the shader's continuous `time` so motion is smooth-valued even though
    /// we repaint at a low fps cap.
    starfield_started: std::time::Instant,
    /// When reduced motion stopped the animated backgrounds, while it holds
    /// them (`set_background_motion`): the starfield and an animated image
    /// show the frame of that moment and ask for no frames.
    background_held: Option<std::time::Instant>,
    /// Terminator parity, bg-image: decoded background-image cache, keyed on
    /// `(path, blur_radius)` so a `background-blur` toggle re-decodes even when
    /// the image path is unchanged.
    // The value is bounded to 64 MiB per frame and 128 MiB per animation. It
    // is freed (`= None`) when config moves away from `background-type = image`
    // so a large wallpaper doesn't stay resident after the user turns it off.
    //
    // A failed decode is cached as `frames.is_empty()`. Caching the failed key
    // (a) stops rendering the previous wallpaper after the path changes to a
    // broken one, and (b) stops re-attempting the failing decode every frame.
    // Holds all frames of an animated background (GIF/APNG/WebP), one for a
    // still image, plus per-frame gaps and the playback clock origin, so the
    // render loop swaps in the already-decoded frame per `bg_current_frame`.
    bg_image_cache: Option<BgImageAnim>,
    /// When the current bg-image (path, blur) FAILED to
    /// decode, the earliest `Instant` to retry — throttling self-heal to ≥3s so
    /// a broken/corrupt path isn't re-decoded every frame. `None` once a decode
    /// succeeds (the loaded wallpaper never re-decodes) or while no bg image is
    /// configured.
    bg_image_retry_at: Option<std::time::Instant>,
    /// Lazy, single-consumer decode worker (same shape as
    /// `screenshot_worker`): offloads `bg_image::decode_bg_image_frames_with_blur`
    /// off the render thread so an animated/blurred wallpaper's decode+blur
    /// (tens of ms per frame, up to 128 frames) never stalls a frame the
    /// winit event loop and every window's render pass depend on.
    bg_image_worker: Option<BgImageWorker>,
    bg_image_redraw: Option<Arc<dyn Fn() + Send + Sync>>,
    /// The `(path, blur_radius, generation)` key of the job currently in flight
    /// on `bg_image_worker`, if any. Matching on generation prevents an
    /// already-queued obsolete decode from satisfying a reload submitted after
    /// `invalidate_bg_image_cache`.
    bg_image_pending: Option<(String, u32, u64)>,
    bg_image_generation: u64,

    /// `Arc<str>` so `render_frame_with_status`'s per-frame
    /// `self.font_family.clone()` (needed to satisfy the borrow checker while
    /// `&mut self.font_system` is held alongside ~20 `Family::Name(&family)`
    /// reads) is a refcount bump, not a heap alloc + memcpy at 60fps. `Arc<str>`
    /// derefs to `str`, so every `Family::Name(&family)` site is unchanged.
    font_family: Arc<str>,
    font_size: f32,
    metrics: Metrics,
    pub cell_w: f32,
    pub cell_h: f32,
    /// Terminator parity (`cell_width` / `cell_height`):
    /// multiplicative scale applied to the measured cell metrics.
    /// `(1.0, 1.0)` is the default — measured dimensions unchanged.
    /// `(1.0, 1.5)` would space lines 50% taller; useful for users
    /// with strong vision needs or fonts whose default leading is
    /// too tight. Range clamped to `[0.5, 3.0]` at the config-parse
    /// layer (kettle-config/src/lib.rs:cell-width/cell-height arms).
    pub cell_scale_w: f32,
    pub cell_scale_h: f32,
    pub scale: f32,
    /// Multi-window (Peacock): the per-window accent the App resolved
    /// (theme pool slot + live dedupe across windows and processes). `None`
    /// falls back to the static `cfg.resolved_accent(theme)` — pinned hex or
    /// the theme signature. The offscreen `--screenshot` renderer never sets
    /// one, so hero renders stay cfg-governed.
    accent_override: Option<Rgb>,
    /// Whether the current OS window has rounded content corners. The UI owns
    /// fullscreen/decorations state and refreshes this before every frame.
    rounded_window_corners: bool,
    /// Pending live-scene screenshot request; completion runs through the bounded
    /// capture worker.
    /// When `Some`, the next `render_frame` call renders the prepared scene to
    /// a bounded offscreen texture, copies it into a staging buffer, and
    /// dispatches a PNG encode off-thread. `App::dispatch` for
    /// `Action::TakeScreenshot` sets this via `set_pending_screenshot()` after
    /// computing the path with `session_screenshot_path`.
    pub pending_screenshot: Option<ScreenshotRequest>,
    /// Lazy, single-consumer readback worker. Screenshot capture must never
    /// block the winit event-loop thread: Wayland can disconnect clients that
    /// stop dispatching while output globals are changing. The worker owns the
    /// finite GPU wait, mapping, PNG encoding, and file write.
    screenshot_worker: Option<ScreenshotWorker>,
    screenshot_retirements: screenshot::ScreenshotRetirements,
}

#[cfg(test)]
mod live_screenshot_tests;

/// The async background-image decode worker. `render_frame` must never block
/// the render thread on `decode_bg_image_frames_with_blur` (see
/// `Renderer::request_bg_image_reload` / `Renderer::apply_bg_image_worker_result`).
/// Pure CPU + `std::sync::mpsc`, so unlike `ScreenshotWorker`, which needs a
/// real `wgpu::Device`, this is fully unit-testable without a GPU.
#[cfg(test)]
mod bg_image_worker_tests;

#[cfg(test)]
mod starfield_time_tests;

#[cfg(test)]
mod background_motion_tests;

impl Renderer {
    pub fn render_frame(
        &mut self,
        panes: &[PaneView<'_>],
        tabbar: &TabBar,
        cfg: &Config,
        overlay: &Overlay,
    ) -> Result<FrameOutcome> {
        self.render_frame_with_status(panes, tabbar, cfg, overlay, &StatusBar::hidden())
    }

    /// Extended `render_frame` variant that also draws the status-bar strip.
    /// The bare `render_frame` shim passes a hidden status bar.
    pub fn render_frame_with_status(
        &mut self,
        panes: &[PaneView<'_>],
        tabbar: &TabBar,
        cfg: &Config,
        overlay: &Overlay,
        status: &StatusBar,
    ) -> Result<FrameOutcome> {
        self.render_frame_with_status_and_pre_present(panes, tabbar, cfg, overlay, status, || {})
    }

    /// Live-window renderer variant. `pre_present` is invoked after drawing
    /// and queue submission, immediately before the surface is presented. The
    /// winit caller uses this seam for `Window::pre_present_notify`; offscreen
    /// callers keep using the no-op wrappers above.
    pub fn render_frame_with_status_and_pre_present<F>(
        &mut self,
        panes: &[PaneView<'_>],
        tabbar: &TabBar,
        cfg: &Config,
        overlay: &Overlay,
        status: &StatusBar,
        pre_present: F,
    ) -> Result<FrameOutcome>
    where
        F: FnOnce(),
    {
        kettle_core::profile_span!("render_frame", panes = panes.len());
        // Uploads below replace what the GPU holds before this frame reaches
        // the screen, so no hand-off may re-encode the previous one.
        self.last_scene = None;
        self.set_background_compositing(cfg);
        let theme = &cfg.theme;
        // OSC 11 (set default background) override from the focused pane.
        // The engine stores it in `Colors[257]`; the renderer needs it for
        // the surface clear-color (chrome regions: window padding, gaps
        // between panes, tab-bar background) so a program-driven bg flip
        // reaches the *whole* window rather than just cells with explicit
        // `Named(Background)`. Same precedence the OSC 11 query path
        // returns — override wins, theme is fallback.
        let default_bg = panes
            .iter()
            .find(|p| p.focused)
            .and_then(|p| color::resolve_query(257, theme, &p.snap.colors))
            .unwrap_or(theme.background);
        // The active horizontal tab is the terminal's own surface: as
        // translucent as the window, unless its text needs it a little more
        // opaque. Over Kettle's own wallpapers it never is: the tab would
        // show as a seam.
        let active_tab_alpha = chrome::text_surface_alpha(
            default_bg,
            composed_bg_alpha(cfg),
            color::PLATFORM_BACKDROP_LIFT,
            cfg.background_type == kettle_config::BackgroundType::Solid,
        );
        let active_tab_backing = color::Backing::translucent(
            default_bg,
            active_tab_alpha,
            color::PLATFORM_BACKDROP_LIFT,
        );
        let translucent_window = composed_bg_alpha(cfg) < 1.0;
        let pad_x = cfg.padding_x;
        let pad_y = cfg.padding_y;
        let cw = self.cell_w;
        let ch = self.cell_h;
        let metrics = self.metrics;
        // Chrome sets some text in the bundled family's Bold face: Settings'
        // headings and labels, the focused pane's title, a dialog's heading
        // and the media receipt's title. Load it before they are shaped, or
        // cosmic-text takes the nearest bold face it has, which on macOS is
        // a proportional system sans.
        if overlay.settings.is_some()
            || overlay.confirm_dialog.is_some()
            || overlay.media_paste_receipt.is_some()
            || !overlay.media_lanes.is_empty()
            || (cfg.show_titlebar && panes.iter().any(|p| p.focused && p.titlebar.is_some()))
        {
            self.ensure_bundled_style_faces();
        }
        let family = self.font_family.clone();
        let sw = self.config.width as f32;
        let sh = self.config.height as f32;

        // Terminator parity, per-pane-titlebar: hoisted alongside
        // buffer allocation so the titlebar text-setting block below
        // can reference it. Same condition as the titlebar quad
        // render (see `pick_titlebar_bg`): the layout gave a pane a titlebar,
        // as it does in a split and for a zoomed pane of one.
        let pane_titlebar_h: f32 =
            if cfg.show_titlebar && panes.iter().any(|p| p.titlebar.is_some()) {
                ch + 6.0
            } else {
                0.0
            };
        let menu_cw = self.overlay_text_cell_width();
        // The chrome-label caches below compare TEXT only, which is sound while
        // the font family is stable, so invalidate them all once when it
        // changes (config reload with a new `font-family`).
        {
            use std::hash::{Hash, Hasher};
            let mut h = std::hash::DefaultHasher::new();
            family.hash(&mut h);
            let k = h.finish();
            if self.chrome_style_key != k {
                self.chrome_style_key = k;
                self.card_label_texts.clear();
                invalidate_pane_titlebar_texts(&mut self.pane_titlebar_texts);
                self.tab_texts.clear();
                self.tab_peek_badge_texts.clear();
                self.tab_tooltip_text.clear();
                self.tab_tooltip_suffix = None;
                self.tab_tooltip_fit = (0, 0, 0);
                self.tab_close_text.clear();
                self.tabbar_text.clear();
                self.new_tab_arrow_text.clear();
                self.scroll_left_text.clear();
                self.scroll_right_text.clear();
                self.status_bar_text.clear();
                self.resize_overlay_text.clear();
                self.update_toast_text.iter_mut().for_each(String::clear);
                // The overlay text caches are touched only while their overlay
                // is open, so a font-family reload that lands while one is
                // closed, or that keeps the same labels, would leave glyphs
                // shaped in the old family.
                // Quick-select hint buffers stay allocated; an empty label
                // forces each one to reshape on its next fill.
                for label in &mut self.hint_texts {
                    label.clear();
                }
                self.scrollback_shaped.fill(None);
                self.pane_status_shaped.fill(None);
                self.context_menu_texts.clear();
                self.context_menu_hint_texts.clear();
                self.context_menu_description_texts.clear();
                self.settings_texts.clear();
                self.completion_texts.clear();
                self.completion_spans.clear();
                self.completion_selected.clear();
                self.completion_emphasis_colors.clear();
                self.completion_description_texts.clear();
                self.completion_header_text.clear();
                self.completion_count_text.clear();
                self.media_receipt_title_text.clear();
                self.media_receipt_detail_text.clear();
                self.lane_texts
                    .values_mut()
                    .for_each(media_lane::LaneText::invalidate);
                self.search_segment_texts.iter_mut().for_each(String::clear);
                self.search_editor_selection = None;
            }
        }
        // Ensure one text buffer per pane.
        while self.pane_buffers.len() < panes.len() {
            let b = TextBuffer::new(&mut self.font_system, metrics);
            self.pane_buffers.push(b);
        }
        // The line-key / style-key pools live and die with `pane_buffers`,
        // because a key must always describe the content actually shaped into
        // the buffer at the same index.
        while self.pane_line_keys.len() < panes.len() {
            self.pane_line_keys.push(Vec::new());
        }
        while self.pane_style_keys.len() < panes.len() {
            self.pane_style_keys.push(0);
        }
        while self.pane_bidi.len() < panes.len() {
            self.pane_bidi.push(bidi_rows::PaneBidi::default());
        }
        while self.pane_mark_shifts.len() < panes.len() {
            self.pane_mark_shifts.push(Vec::new());
        }
        while self.pane_builtins.len() < panes.len() {
            self.pane_builtins.push(Vec::new());
        }
        while self.pane_builtin_keys.len() < panes.len() {
            self.pane_builtin_keys.push(0);
        }
        // Parallel grow for per-pane titlebar buffers.
        while self.pane_titlebar_buffers.len() < panes.len() {
            let b = TextBuffer::new(&mut self.font_system, metrics);
            self.pane_titlebar_buffers.push(b);
        }
        while self.pane_titlebar_texts.len() < panes.len() {
            self.pane_titlebar_texts.push(String::new());
        }
        while self.pane_buffer_ids.len() < panes.len() {
            self.pane_buffer_ids.push(None);
        }
        for (i, pane) in panes.iter().enumerate() {
            let pane_id = pane.id;
            if self.pane_buffer_ids[i] == Some(pane_id) {
                continue;
            }
            if let Some(j) = (i + 1..self.pane_buffer_ids.len())
                .find(|&j| self.pane_buffer_ids[j] == Some(pane_id))
            {
                self.pane_buffer_ids.swap(i, j);
                self.pane_buffers.swap(i, j);
                self.pane_line_keys.swap(i, j);
                self.pane_style_keys.swap(i, j);
                self.pane_bidi.swap(i, j);
                self.pane_mark_shifts.swap(i, j);
                self.pane_builtins.swap(i, j);
                self.pane_builtin_keys.swap(i, j);
                self.pane_titlebar_buffers.swap(i, j);
                self.pane_titlebar_texts.swap(i, j);
            } else {
                self.pane_buffer_ids[i] = Some(pane_id);
                self.pane_line_keys[i].clear();
                self.pane_style_keys[i] = 0;
                self.pane_bidi[i].clear();
                self.pane_mark_shifts[i].clear();
                self.pane_builtins[i].clear();
                self.pane_builtin_keys[i] = 0;
                self.pane_titlebar_texts[i].clear();
            }
        }
        // Release buffers for panes that have closed. The grow loops above
        // only extend, so without this the pools stay at the session's
        // high-water pane count: a 6-way split closed back to one pane keeps
        // 5 idle TextBuffers (with their shaped glyph runs) for the rest of
        // the session. Truncation is safe: every later loop indexes by
        // enumerate position `< panes.len()`.
        self.pane_buffers.truncate(panes.len());
        self.pane_buffer_ids.truncate(panes.len());
        self.pane_line_keys.truncate(panes.len());
        self.pane_style_keys.truncate(panes.len());
        self.pane_bidi.truncate(panes.len());
        self.pane_mark_shifts.truncate(panes.len());
        self.pane_builtins.truncate(panes.len());
        self.pane_builtin_keys.truncate(panes.len());
        self.pane_titlebar_buffers.truncate(panes.len());
        self.pane_titlebar_texts.truncate(panes.len());
        // Write each pane's title into its titlebar
        // buffer NOW (before the later loops borrow self
        // immutably). pane_titlebar_h was computed earlier as
        // either 0.0 or ch+6.0; only do the mutation when active.
        if pane_titlebar_h > 0.0 {
            for (i, pv) in panes.iter().enumerate() {
                let Some((_, _, rw, titlebar_h)) = pv.titlebar else {
                    continue;
                };
                let title: &str = if pv.title.trim().is_empty() {
                    "kettle"
                } else {
                    pv.title
                };
                // Label layout: "  [group]  TITLE  WxH  <bell>". The group pill
                // appears for a named group (the brackets give it visual weight
                // without a separate quad), WxH unless cfg.title_hide_sizetext,
                // and the bell when cfg.icon_bell && pv.bell. To fit the pane
                // width, `fit_pane_titlebar_title` sheds the size text, then the
                // group tag, then middle-ellipsizes the title (keeping the
                // program/leaf name).
                let group = pv.group_name.filter(|g| !g.is_empty());
                let size_text = (!cfg.title_hide_sizetext)
                    .then(|| format!("{}x{}", pv.size_cols, pv.size_rows));
                let bell = (cfg.icon_bell && pv.bell).then_some("\u{1F514}");
                // Chrome text keeps its natural advance whatever `cell-width`
                // does to the grid, so the budget is in its columns.
                let budget = (rw / self.overlay_text_cell_width().max(1.0))
                    .floor()
                    .max(1.0) as usize;
                let label = fit_pane_titlebar_title(
                    group,
                    pv.title_prefix,
                    title,
                    pv.title_path,
                    size_text.as_deref(),
                    bell,
                    budget,
                );
                let buf = &mut self.pane_titlebar_buffers[i];
                buf.set_metrics(metrics);
                buf.set_size(Some(rw), Some(titlebar_h));
                // One line, fitted in columns above: a label that fills the
                // width can shape a fraction of a pixel wider, and wrapping
                // would drop its tail to a row the strip clips.
                buf.set_wrap(Wrap::None);
                // `Buffer::set_text` re-shapes unconditionally, so gate it on
                // text change and a steady title costs nothing. The focused
                // pane's title is bold as well as tinted, a cue that does not
                // rest on colour alone; a NUL, which no title holds, marks it
                // in the key so a focus change reshapes.
                let key = if pv.focused {
                    format!("\u{0}{label}")
                } else {
                    label.clone()
                };
                if self.pane_titlebar_texts[i] != key {
                    // Use Advanced shaping, like every other chrome buffer. The
                    // title is shell-controlled OSC 0/2 text (agents such as
                    // Claude Code lead with a status glyph) and the label can
                    // carry the 🔔 bell. Basic skips cosmic-text's platform
                    // font fallback (Segoe UI Emoji/Symbol, Noto), so any
                    // glyph outside the bundled Nerd Font would render as tofu.
                    let attrs = Attrs::new().family(Family::Name(&family));
                    let attrs = if pv.focused {
                        attrs.weight(Weight::BOLD)
                    } else {
                        attrs
                    };
                    fonts::set_chrome_text(buf, &label, &attrs, self.emoji_family);
                    self.pane_titlebar_texts[i] = key;
                }
                buf.shape_until_scroll(&mut self.font_system, false);
            }
        }

        // Pre-size the per-frame quad/image vectors so the 60fps hot path
        // avoids realloc churn (borders + per-pane chrome + cell-background
        // quads dominate `quads`). Capacities are rough upper-of-typical
        // estimates; outliers still grow. `quads` reuses the pooled
        // `quad_scratch` (cleared, capacity kept from the prior frame) and
        // returns to it after the GPU upload below.
        let mut quads: Vec<QuadInstance> = std::mem::take(&mut self.quad_scratch);
        self.cursor_quad_range = None;
        self.card_cursor_quad_range = None;
        quads.clear();
        quads.reserve(panes.len() * 16 + 256);
        let mut pane_outlines: Vec<OutlineInstance> = Vec::with_capacity(panes.len());
        let mut pane_bases: Vec<QuadInstance> = Vec::with_capacity(panes.len() + 1);
        if !background_has_wallpaper(cfg) {
            let base_y = if tabbar.linux_rounded_top_corners
                && tabbar.height > 0.0
                && cfg.tab_bar_pos == kettle_config::TabBarPos::Top
            {
                tabbar.height
            } else {
                0.0
            };
            pane_bases.push(rect(
                0.0,
                base_y,
                sw,
                (sh - base_y).max(0.0),
                default_bg,
                composed_bg_alpha(cfg) as f32,
            ));
        }
        // Third quad pass, drawn after `over` so the right-click context
        // menu's chrome sits on top of every other UI element. Each menu
        // level's slice of it draws between that level's rounded surfaces and
        // its labels (`menu_level_draws`).
        //
        // The per-frame buffers below (menu_q / over / image items /
        // image-live sets) are deliberately allocated fresh each frame, unlike
        // the pooled `quad_scratch` / `span_scratch`. They are small and usually
        // near-empty (no open context menu, a handful of panes, no cell images),
        // so the allocation is trivial; high-water pooling is reserved for the
        // large per-cell `quads` / `spans` buffers, where it pays off.
        use kettle_config::BackgroundType;
        let mut ime_q: Vec<QuadInstance> = Vec::with_capacity(2);
        let mut menu_q: Vec<QuadInstance> = Vec::with_capacity(64);
        let mut pane_dim = Vec::with_capacity(panes.len());
        let mut decorations = Vec::new();
        // Drawn after lane content: lane dimming and scrollbar thumbs.
        let mut over: Vec<QuadInstance> = Vec::with_capacity(panes.len() * 4 + 8);
        let mut media_receipt_item = None;
        let mut lane_items: Vec<imgpipe::ImageItem> = Vec::with_capacity(overlay.media_lanes.len());
        let mut lane_q: Vec<QuadInstance> = Vec::new();
        // The wallpaper is always one retained item in its own back-most pass;
        // tile mode repeats UVs in the sampler instead of rebuilding a quad per
        // tile on every frame.
        let mut wallpaper = None;
        // When `chrome-background = auto`, the average color of the
        // currently-displayed wallpaper frame, used to tint the chrome strips.
        // Computed once from the displayed frame below (only when auto is set).
        let mut bg_frame_avg: Option<Rgb> = None;
        // Starfield's fragment shader writes alpha 1 over the whole surface.
        // Image backgrounds prove this separately from the selected frame's
        // cached alpha scan and its destination geometry below.
        let mut opaque_wallpaper_covers_surface =
            matches!(cfg.background_type, BackgroundType::Starfield);

        // Terminator parity, bg-image: when cfg.background_type = Image +
        // cfg.background_image is set, decode once, cache, and push the
        // wallpaper into its own back-most pass. The
        // `decode_bg_image_frames_with_blur` helper handles the
        // file-not-found / decode-error paths gracefully.
        if matches!(cfg.background_type, BackgroundType::Image) && !cfg.background_image.is_empty()
        {
            let want = cfg.background_image.clone();
            // The worker decodes through `decode_bg_image_frames_with_blur`,
            // so cfg.background_blur takes effect at load time. Radius 8 is a
            // reasonable default for the on/off toggle Terminator's bool config
            // exposes; a follow-up could expose a `background_blur_radius`
            // numeric for finer control.
            let blur_radius: u32 = if cfg.background_blur { 8 } else { 0 };
            // Reload when the path OR the blur radius changes, so toggling
            // `background-blur` on a still-loaded image takes effect.
            let need_reload = match self.bg_image_cache.as_ref() {
                None => true,
                // Reload when the (path, blur) key changed, OR when the cached
                // entry is a FAILED decode (`frames` empty) and the throttle has
                // elapsed. A transient read error or an in-place file fix
                // self-heals, but THROTTLED (≥3s between attempts) so a broken
                // or corrupt path is NOT re-decoded every frame. A successful
                // decode clears the throttle, so the happy path never re-decodes.
                Some(c) => {
                    c.path != want
                        || c.blur != blur_radius
                        || (c.frames.is_empty()
                            && self
                                .bg_image_retry_at
                                .is_some_and(|t| std::time::Instant::now() >= t))
                }
            };
            if need_reload {
                // (Re)decode ALL frames (one for a still image; many for an
                // animated GIF/APNG/WebP) off the render thread. An animated,
                // blurred wallpaper's decode+blur can take tens of ms PER FRAME
                // (up to 128 frames), which would stall the winit event loop and
                // every window's render pass. `request_bg_image_reload` just
                // (re)submits the job to `bg_image_worker`; the result lands on
                // a LATER frame via `apply_bg_image_worker_result` below.
                self.request_bg_image_reload(&want, blur_radius);
            }
            // Pick up a finished decode (if any) before selecting the frame
            // to display. A cheap `try_recv` no-op when nothing has finished.
            self.apply_bg_image_worker_result(&want, blur_radius);
            // Select the frame to display now. A still image (1 frame) or
            // `background-animation = off` shows frame 0; otherwise the
            // playback clock loops through frames at their own gaps, and
            // reduced motion stops that clock. Focus does NOT gate the index
            // (so an output-driven repaint while unfocused still shows the
            // time-correct frame, no jump); focus only gates whether the
            // render loop PROACTIVELY wakes to animate, via
            // `background_is_animating` feeding the anim tick.
            let held = self.background_held;
            let bg_frame: Option<(&kettle_core::ImageData, bool)> = self
                .bg_image_cache
                .as_ref()
                .filter(|c| !c.frames.is_empty())
                .map(|c| {
                    let idx = if c.frames.len() > 1
                        && cfg.background_animation != kettle_config::BackgroundAnimation::Off
                    {
                        bg_image::bg_current_frame(
                            &c.gaps,
                            background_clock(held, c.started).as_millis(),
                        )
                    } else {
                        0
                    };
                    let idx = idx.min(c.frames.len() - 1);
                    (
                        &c.frames[idx],
                        c.opaque_frames.get(idx).copied().unwrap_or(false),
                    )
                });
            if let Some((data, frame_is_opaque)) = bg_frame {
                // Sample the displayed frame's average color for
                // `chrome-background = auto`. Sampled + alpha-aware, so it's a
                // few microseconds even on a 4K frame; only when auto is set.
                if cfg.chrome_background == kettle_config::ChromeBackground::Auto {
                    bg_frame_avg = Some(color::average_color(data.rgba.as_slice()));
                }
                // Terminator parity, bg-image: UV-mode variants.
                // background-image-mode
                // controls how the decoded image fills the surface.
                //
                //   stretch_and_fill (default): one quad covering the
                //                               whole surface (image
                //                               is stretched).
                //   tile:                       tile the original-size
                //                               image across the
                //                               surface (preserves
                //                               aspect; visible seams
                //                               at the tile boundaries).
                //   center / scale:             single image quad at
                //                               its natural size,
                //                               centered. `scale`
                //                               adds proportional fit.
                let img_w = data.width as f32;
                let img_h = data.height as f32;
                if cfg.background_image_mode == "tile" {
                    wallpaper = Some(imgpipe::ImageItem::tiled(sw, sh, data.clone()));
                    opaque_wallpaper_covers_surface = frame_is_opaque;
                } else {
                    let rect @ [x, y, w, h] = background_image_rect(
                        cfg.background_image_mode.as_str(),
                        cfg.background_image_align_horiz.as_str(),
                        cfg.background_image_align_vert.as_str(),
                        [sw, sh],
                        [img_w, img_h],
                    );
                    wallpaper = Some(imgpipe::ImageItem::full(x, y, w, h, data.clone()));
                    opaque_wallpaper_covers_surface =
                        frame_is_opaque && rect_covers_surface(rect, [sw, sh]);
                }
            }
        } else {
            // Config no longer requests an image background
            // (type switched away, or path cleared) — drop the decoded RGBA so
            // a large wallpaper isn't pinned for the rest of the
            // session. Re-enabling re-decodes via the need_reload path above.
            self.bg_image_cache = None;
            self.bg_image_retry_at = None; // reset the self-heal throttle
            self.bg_image_pending = None;
            // The worker requests a redraw when a late result is published.
            if let Some(worker) = self.bg_image_worker.as_ref() {
                while worker.try_recv().is_some() {}
            }
        }

        // The opaque fill color for the window chrome strips (tab bar, status
        // bar, new-tab button). Solid strips derive from the terminal background;
        // wallpaper strips follow `chrome-background`.
        let chrome_strip_bg = resolve_chrome_bg(cfg, theme, bg_frame_avg);

        // Status-bar background. The text is uploaded alongside
        // `tabbar_buffer.set_text` further down so the same text-renderer
        // pass handles both.
        if status.height > 0.0 {
            quads.push(rect(0.0, status.y, sw, status.height, chrome_strip_bg, 1.0));
            // One-px line on the side facing the pane grid so the
            // strip reads as distinct chrome, not as terminal output.
            // The line goes on the BOTTOM of a top-positioned status
            // bar and the TOP of a bottom-positioned one.
            let line_y = if status.y < 1.0 {
                status.height - 1.0
            } else {
                status.y
            };
            quads.push(rect(0.0, line_y, sw, 1.0, theme.background, 0.7));
        }

        // Tab bar background + per-segment chrome (text added later).
        if tabbar.height > 0.0 {
            let by = tabbar.y;
            // Vertical tabs: when the strip
            // is vertical (TabBarPos::Left/Right), paint the bar
            // background as a column matching the strip rect
            // instead of a full-width horizontal stripe.
            if cfg.tab_bar_pos.is_vertical() {
                let (x, y, width, height) = tabbar.band;
                quads.push(rect(x, y, width, height, chrome_strip_bg, 1.0));
            }
            // Broadcast's warning yellow or the window's accent, at 3:1 on
            // the active tab and the strip where the colours allow it; grey
            // in an unfocused window.
            let tab_accent = chrome::tab_accent(
                if tabbar.broadcast {
                    theme.palette[3]
                } else {
                    self.ui_accent(cfg, theme)
                },
                chrome_strip_bg,
                default_bg,
                theme.foreground,
                overlay.window_focused,
            );
            let mut strip_separator = Vec::new();
            if !cfg.tab_bar_pos.is_vertical() {
                let tabs = tab_strip::horizontal_tab_quads(
                    tabbar,
                    (0.0, by, sw, tabbar.height),
                    theme,
                    (default_bg, active_tab_alpha as f32),
                    chrome_strip_bg,
                    tab_accent,
                    cfg.tab_bar_pos,
                    self.scale,
                );
                strip_separator = tabs.separator;
                // Replacing the shared base avoids applying terminal alpha twice.
                // Wallpaper panes blend their tint over the wallpaper instead.
                if background_has_wallpaper(cfg) {
                    quads.extend(tabs.surface);
                } else {
                    pane_bases.extend(tabs.surface);
                }
                quads.extend(tabs.chrome);
            } else {
                for s in &tabbar.segments {
                    // Vertical tabs: use the
                    // segment's own y/h (from the UI's tab-bar layout) instead of
                    // the strip-wide `by`/`tabbar.height`. For
                    // horizontal layouts the values match; for
                    // vertical they're per-row.
                    let (x, seg_y, w, seg_h) = s.rect;
                    if s.active {
                        quads.push(rect(x, seg_y, w, seg_h, default_bg, 1.0));
                        // The same bar as a horizontal strip's: broadcast's
                        // warning yellow (the active tab is the one typing
                        // goes from) or the window's accent, grey while the
                        // window is unfocused.
                        quads.push(rect(
                            x,
                            seg_y,
                            (3.0 * self.scale).round(),
                            seg_h,
                            tab_accent,
                            1.0,
                        ));
                    } else if tabbar.hovered_tab_idx == Some(s.idx) {
                        let hover_bg =
                            chrome::strip_hover(chrome_strip_bg, theme.foreground, false);
                        quads.push(rect(x, seg_y, w, seg_h, hover_bg, 1.0));
                    }
                    // Thin separator on the right (horizontal) or
                    // bottom (vertical) of each segment. For vertical,
                    // the UI's tab-bar layout stacks rows top-to-bottom,
                    // so the separator goes ALONG the bottom edge of
                    // each row instead of the right edge.
                    if cfg.tab_bar_pos.is_vertical() {
                        quads.push(rect(x, seg_y + seg_h - 1.0, w, 1.0, theme.background, 0.5));
                    } else {
                        quads.push(rect(x + w - 1.0, seg_y, 1.0, seg_h, theme.background, 0.5));
                    }
                    // Activity indicator dot — a small disc-
                    // approximation in the lower-left of any *inactive*
                    // segment whose tab has produced output (cyan) or
                    // rung the terminal bell (yellow) since the user last
                    // looked at it. Terminator's Activity / Urgent
                    // Watcher affordance, surfaced inline on the tab bar
                    // so a user driving long-running jobs in background
                    // tabs sees the cue without polling each tab.
                    let dot_color = match s.activity {
                        TabActivity::Bell => Some(theme.palette[3]),
                        TabActivity::Output => Some(theme.palette[6]),
                        // Silent is the "your watched output
                        // stopped" state. Dim palette[8] — same color
                        // the inactive-pane border + chrome surfaces use,
                        // so it reads as "low-urgency, FYI" rather than
                        // the Output-arrived nudge.
                        TabActivity::Silent => Some(theme.palette[8]),
                        TabActivity::Normal => None,
                    };
                    if let Some(c) = dot_color {
                        let r = (seg_h * 0.18).clamp(3.0, 6.0);
                        let dx = x + 6.0;
                        let dy = seg_y + seg_h - r * 2.0 - 4.0;
                        // Render the dot as a small square. wgpu has no circle
                        // primitive here, and a 6x6 to 12x12 square at high
                        // opacity reads as a "bullet" at typical tab-bar sizes
                        // (kitty / iTerm2 do the same in their text-only
                        // inactive-tab indicators).
                        quads.push(rect(dx, dy, r * 2.0, r * 2.0, c, 1.0));
                    }
                    // Close-button chip — drawn at *all* times so the user
                    // can see the close zone is a button without having to
                    // hover-discover it. Chrome / Firefox / Safari tab
                    // convention: the `✕` always has a subtle background
                    // chip, and hover bumps it to the destructive-action
                    // color (red). The chip is a small rounded-feeling
                    // square (no shader for actual rounded corners; we get
                    // the chip feel from the pad + opacity choice).
                    //
                    // Terminator parity, terminatorlib/config.py:81
                    // `close_button_on_tab`: when false, skip the close
                    // chip + the ✕ glyph entirely. Tab is still closable
                    // via Ctrl+Shift+W; just the visual chrome is removed.
                    if !cfg.close_button_on_tab {
                        continue;
                    }
                    let (cx, cy, ccw, cch) = s.close;
                    let pad = 5.0_f32;
                    let inner_w = (ccw - pad * 2.0).max(0.0);
                    let inner_h = (cch - pad * 2.0).max(0.0);
                    let hovered = tabbar.hovered_close_idx == Some(s.idx);
                    let pressed = tabbar.pressed_close_idx == Some(s.idx);
                    let (chip_color, chip_alpha) = if pressed {
                        (theme.palette[1], 1.0)
                    } else if hovered {
                        // Hover: bright destructive-action red.
                        (theme.palette[1], 0.85)
                    } else if s.active {
                        // Inactive close on the *active* tab — slightly
                        // more visible since the active tab has a brighter
                        // surface and the chip needs more contrast.
                        (theme.palette[8], 0.55)
                    } else {
                        // Inactive tab: very subtle chip, just enough to
                        // distinguish the close button from the title text.
                        (theme.foreground, 0.12)
                    };
                    if inner_w > 0.0 && inner_h > 0.0 {
                        quads.push(rect(
                            cx + pad,
                            cy + pad,
                            inner_w,
                            inner_h,
                            chip_color,
                            chip_alpha,
                        ));
                    }
                }
            }
            // New-tab control group. The dropdown and `+` keep independent
            // hit targets and hover surfaces, while the rest-state background
            // unifies them as one trailing action cluster.
            //
            // A permanent two-pixel accent cap closes the right edge. It
            // mirrors the active tab's two-pixel leading accent and prevents
            // the `+` from reading like an unfinished rectangle at the window
            // boundary. Two *physical* pixels stays crisp at every scale.
            // Use the
            // new_tab rect's own y/h (set to the
            // strip-bottom row for vertical layouts).
            // Paint the union of [▾ | +] when the dropdown arrow is
            // present so there's no unpainted gap behind it; otherwise just the
            // `+` button. The GNOME header's `+` and `≡` sit at opposite ends.
            let (nx, ny, nw, nh) = tabbar.new_tab;
            let (mx, _, mw, _) = tabbar.new_tab_menu;
            for (x, y, w, h) in
                tab_strip::new_tab_control_fills(tabbar.new_tab, tabbar.new_tab_menu)
            {
                quads.push(rect(x, y, w, h, chrome_strip_bg, 1.0));
            }
            let accent = if tabbar.broadcast {
                theme.palette[3]
            } else {
                self.ui_accent(cfg, theme)
            };
            if cfg.tab_bar_pos.is_vertical() {
                if (tabbar.hovered_new_tab_menu || tabbar.pressed_new_tab_menu) && mw > 0.0 {
                    let alpha = if tabbar.pressed_new_tab_menu {
                        0.28
                    } else {
                        0.14
                    };
                    quads.push(rect(mx, ny, mw, nh, accent, alpha));
                }
                if tabbar.hovered_new_tab || tabbar.pressed_new_tab {
                    let alpha = if tabbar.pressed_new_tab { 0.28 } else { 0.14 };
                    quads.push(rect(nx, ny, nw, nh, accent, alpha));
                }
                if mw > 0.0 {
                    quads.push(rect(nx, ny + 6.0, 1.0, (nh - 12.0).max(0.0), accent, 0.45));
                }
                let cap_x = if matches!(cfg.tab_bar_pos, kettle_config::TabBarPos::Left) {
                    nx
                } else {
                    nx + nw - 2.0
                };
                quads.push(rect(cap_x, ny, 2.0, nh, accent, 1.0));
            } else {
                let joined = tabbar.in_titlebar && !tabbar.linux_header;
                quads.extend(tab_strip::joined_new_tab_quads(
                    tabbar,
                    chrome_strip_bg,
                    theme.foreground,
                    self.scale,
                ));
                for (bounds, hovered, pressed, toggled) in [
                    (
                        tabbar.new_tab_menu,
                        tabbar.hovered_new_tab_menu,
                        tabbar.pressed_new_tab_menu,
                        tabbar.new_tab_menu_open,
                    ),
                    (
                        tabbar.new_tab,
                        tabbar.hovered_new_tab,
                        tabbar.pressed_new_tab,
                        false,
                    ),
                    (
                        tabbar.search,
                        tabbar.hovered_search,
                        tabbar.pressed_search,
                        tabbar.search_open,
                    ),
                ] {
                    if (joined && (bounds == tabbar.new_tab || bounds == tabbar.new_tab_menu))
                        || (tabbar.linux_header
                            && tabbar.linux_new_tab_split_menu.2 > 0.0
                            && bounds == tabbar.new_tab)
                    {
                        continue;
                    }
                    if bounds.2 > 0.0
                        && let Some(fill) = tab_strip::flat_button_fill(
                            chrome_strip_bg,
                            theme.foreground,
                            hovered,
                            pressed,
                            toggled,
                        )
                    {
                        tab_strip::rounded_fill(
                            &mut quads,
                            bounds,
                            6.0 * self.scale,
                            (true, true),
                            (fill, 1.0),
                            None,
                        );
                    }
                }
                // The GNOME header's `+`, Find and `≡` are GNOME's 16 px
                // symbolic icons, drawn rather than shaped, in the ink the
                // strip's glyphs have: the accent while hovered, at 4.5:1
                // focused and 3:1 unfocused, against the fill they sit on.
                if tabbar.linux_header {
                    for button in tab_strip::header_icon_buttons(tabbar) {
                        let background = tab_strip::flat_button_fill(
                            chrome_strip_bg,
                            theme.foreground,
                            button.hovered,
                            button.pressed,
                            button.toggled,
                        )
                        .unwrap_or(chrome_strip_bg);
                        let background = if matches!(button.icon, header_icons::HeaderIcon::TabNew)
                            && tabbar.linux_new_tab_split_menu.2 > 0.0
                        {
                            tab_strip::linux_split_plus_background(
                                tabbar,
                                chrome_strip_bg,
                                theme.foreground,
                            )
                        } else {
                            background
                        };
                        let ink = self.chrome_colors.tab_text(
                            theme.foreground,
                            background,
                            overlay.window_focused,
                        );
                        header_icons::push_header_icon_styled(
                            &mut quads,
                            button.icon,
                            button.rect,
                            ink,
                            self.scale,
                            tabbar.linux_yaru_icons,
                            &mut self.header_icon_masks,
                        );
                    }
                    if tabbar.linux_new_tab_split_menu.2 > 0.0
                        && tabbar.linux_new_tab_split_menu.3 > 0.0
                    {
                        let background = tab_strip::linux_split_menu_background(
                            tabbar,
                            chrome_strip_bg,
                            theme.foreground,
                        );
                        let ink = self.chrome_colors.tab_text(
                            theme.foreground,
                            background,
                            overlay.window_focused,
                        );
                        header_icons::push_header_icon_styled(
                            &mut quads,
                            header_icons::HeaderIcon::ChevronDown,
                            tabbar.linux_new_tab_split_menu,
                            ink,
                            self.scale,
                            tabbar.linux_yaru_icons,
                            &mut self.header_icon_masks,
                        );
                    }
                } else {
                    for (mask_opt, rect, menu) in [
                        (tabbar.new_tab_icon_mask.as_ref(), tabbar.new_tab, false),
                        (
                            tabbar.new_tab_menu_icon_mask.as_ref(),
                            tabbar.new_tab_menu,
                            true,
                        ),
                    ] {
                        if let Some(mask) = mask_opt
                            && rect.2 > 0.0
                        {
                            let bg = if tabbar.in_titlebar {
                                tab_strip::titlebar_joined_control_ink_bg(
                                    tabbar,
                                    chrome_strip_bg,
                                    theme.foreground,
                                    menu,
                                )
                            } else {
                                chrome_strip_bg
                            };
                            let ink = self.chrome_colors.tab_text(
                                theme.foreground,
                                bg,
                                overlay.window_focused,
                            );
                            header_icons::push_mask_rect(&mut quads, mask, rect, ink);
                        }
                    }
                }
            }
            // The overflow arrows prelight like the strip's other flat
            // buttons while the pointer is over them.
            for (bounds, fill) in
                tab_strip::scroll_arrow_fills(tabbar, chrome_strip_bg, theme.foreground)
            {
                tab_strip::rounded_fill(
                    &mut quads,
                    bounds,
                    6.0 * self.scale,
                    (true, true),
                    (fill, 1.0),
                    None,
                );
            }
            // The header's or title bar's hairline goes over the band-high
            // button fills above, so it runs unbroken under the whole strip.
            quads.extend(strip_separator);
            // Drag-in-progress ghost. While the user holds a
            // left button down on the tab bar, paint a
            // translucent overlay copy of the active segment centered
            // at the cursor x. The underlying segments still snap to
            // their target positions via `move_active_tab`; the ghost
            // gives the bar a "you're picking this tab up" affordance
            // so the snap doesn't read as a confusing teleport. Push
            // to `over` (post-text) so the ghost sits above the live
            // segment text. Drawn only when both a drag is active
            // *and* there's an active segment to copy from.
            if let Some(active_seg) = tabbar.segments.iter().find(|s| s.active)
                && let Some((ghost_x, ghost_y)) = {
                    let (seg_x, seg_y, seg_w, seg_h) = active_seg.rect;
                    // Clamp the ghost so the box doesn't slide entirely off
                    // either end of the strip — same idea as
                    // `context_menu_geometry`'s anchor clamp. A vertical bar
                    // rides the cursor's y down a fixed column; a horizontal
                    // one rides x along its segment row.
                    tabbar
                        .drag_cursor_x
                        .map(|cx| ((cx - seg_w * 0.5).clamp(0.0, (sw - seg_w).max(0.0)), seg_y))
                        .or_else(|| {
                            tabbar.drag_cursor_y.map(|cy| {
                                (seg_x, (cy - seg_h * 0.5).clamp(0.0, (sh - seg_h).max(0.0)))
                            })
                        })
                }
            {
                let (_, _, seg_w, seg_h) = active_seg.rect;
                // Pre-tear escalation: the ghost "lifts off" as the cursor
                // approaches the tear threshold (bigger/darker shadow, fading
                // body), so a release reads as "this will tear" instead of
                // surprising the user with a new window. `tear_lift` is 0 for a
                // plain reorder.
                let lift = tabbar.tear_lift.clamp(0.0, 1.0);
                let shadow_off =
                    tab_drag::GHOST_SHADOW_OFFSET_PX + tab_drag::GHOST_SHADOW_OFFSET_LIFT_PX * lift;
                let shadow_alpha =
                    tab_drag::GHOST_SHADOW_ALPHA + tab_drag::GHOST_SHADOW_ALPHA_LIFT * lift;
                let bg_alpha = tab_drag::GHOST_BG_ALPHA - tab_drag::GHOST_BG_ALPHA_LIFT * lift;
                // Soft drop shadow under the ghost (same trick as
                // `menu_chrome_quads`'s context menu).
                over.push(rect(
                    ghost_x + shadow_off,
                    ghost_y + shadow_off,
                    seg_w,
                    seg_h,
                    Rgb::new(0, 0, 0),
                    shadow_alpha,
                ));
                // Ghost background — theme.background, translucent enough
                // that the bar shows through and it reads as a floating
                // preview rather than a real new tab.
                over.push(rect(
                    ghost_x,
                    ghost_y,
                    seg_w,
                    seg_h,
                    theme.background,
                    bg_alpha,
                ));
                // Accent strip on the left edge, in the same color the live
                // active segment uses (palette[3] yellow under broadcast,
                // otherwise `ui_accent`), so the ghost matches its source
                // segment.
                let accent = if tabbar.broadcast {
                    theme.palette[3]
                } else {
                    self.ui_accent(cfg, theme)
                };
                over.push(rect(
                    ghost_x,
                    ghost_y,
                    tab_drag::GHOST_ACCENT_W_PX,
                    seg_h,
                    accent,
                    1.0,
                ));
            }
            // Re-dock insertion marker: an accent line between segments
            // showing where a torn-off window's tab will dock. Pushed to
            // `over` so it sits above segment backgrounds AND text (a thin
            // line under text would vanish behind a long title). Rect comes
            // oriented from the UI (vertical line for horizontal bars,
            // horizontal line for vertical bars).
            if let Some((ix, iy, iw, ih)) = tabbar.insert_marker {
                let accent = self.ui_accent(cfg, theme);
                // Dock-target highlight: wash the tab-strip row in translucent
                // accent plus a border on the pane-facing edge (below the
                // header row when a two-row GNOME header carries tabs).
                let (bx0, by0, bw0, bh0) = (
                    tabbar.band.0,
                    tabbar.band.1 + tabbar.header_height,
                    tabbar.band.2,
                    (tabbar.band.3 - tabbar.header_height).max(0.0),
                );
                if bw0 > 0.0 && bh0 > 0.0 {
                    over.push(rect(
                        bx0,
                        by0,
                        bw0,
                        bh0,
                        accent,
                        tab_drag::DOCK_HIGHLIGHT_WASH_ALPHA,
                    ));
                    // Border on the pane-facing edge: bottom for a top bar,
                    // top for a bottom bar, right for a left bar, left for
                    // a right bar — taken from `tab-bar-position` directly
                    // (shape inference misreads a tall `tab-bar-width` next
                    // to a short window).
                    let bp = tab_drag::DOCK_HIGHLIGHT_BORDER_PX;
                    let (ex, ey, ew, eh) = match cfg.tab_bar_pos {
                        kettle_config::TabBarPos::Top => (bx0, by0 + bh0 - bp, bw0, bp),
                        kettle_config::TabBarPos::Bottom => (bx0, by0, bw0, bp),
                        kettle_config::TabBarPos::Left => (bx0 + bw0 - bp, by0, bp, bh0),
                        kettle_config::TabBarPos::Right => (bx0, by0, bp, bh0),
                    };
                    over.push(rect(
                        ex,
                        ey,
                        ew,
                        eh,
                        accent,
                        tab_drag::DOCK_HIGHLIGHT_BORDER_ALPHA,
                    ));
                }
                over.push(rect(ix, iy, iw, ih, accent, 1.0));
                // Square end-caps (the activity-dot "bullet" idiom — this
                // renderer has no curves) so the marker reads as a placed
                // pin rather than a stray hairline.
                let cap = tab_drag::INSERT_MARKER_CAP_PX;
                if iw < ih {
                    let cx0 = ix + iw * 0.5 - cap * 0.5;
                    over.push(rect(cx0, iy - cap * 0.5, cap, cap, accent, 1.0));
                    over.push(rect(cx0, iy + ih - cap * 0.5, cap, cap, accent, 1.0));
                } else {
                    let cy0 = iy + ih * 0.5 - cap * 0.5;
                    over.push(rect(ix - cap * 0.5, cy0, cap, cap, accent, 1.0));
                    over.push(rect(ix + iw - cap * 0.5, cy0, cap, cap, accent, 1.0));
                }
            }
        }

        // Per-pane grid + dividers/border.
        // Idle perf: true if ANY pane reshaped a row this frame.
        let mut any_pane_text_changed = false;
        // Reset the focused-cursor glyph; the focused pane's `build_pane` re-sets
        // it this frame if a solid block cursor is visible.
        self.pending_cursor_glyph = None;
        // Colour results stay while the last two frames used them, so a
        // static pane resolves each distinct cell once, not every frame.
        self.minimum_contrast_cache.end_frame();
        self.chrome_colors.end_frame();
        self.selection_backdrop_alpha = theme::selection_backdrop_alpha(
            cfg,
            self.config.alpha_mode,
            opaque_wallpaper_covers_surface,
            overlay.window_opaque,
        );
        // Inline image instances share one renderer/window budget. Allocate it
        // across panes before iterating so pane order cannot monopolize all
        // slots. Offscreen placements consume no quota.
        // Terminator parity (terminatorlib/config.py:74
        // `handle_size`): split-divider width in px. -1 means
        // "use theme default" (1.0 here), 0 draws no border (see
        // below), and 1-50 are used as-is. Clamping was already done
        // at parse time.
        let bw = if cfg.handle_size < 0 {
            1.0
        } else {
            cfg.handle_size as f32
        };
        let image_clip_for = |pane: &PaneView<'_>| {
            pane_backdrop_rect(pane.terminal, bw).and_then(|body| {
                inline_image_clip(
                    body,
                    pane_grid_origin(pane.terminal, (pad_x, pad_y)),
                    (pane.snap.columns, pane.snap.screen_lines),
                    (cw, ch),
                )
            })
        };
        let placement_limit = self.graphics_budget.limits().placements;
        let visible_placement_counts = panes
            .iter()
            .map(|pane| {
                let clip = image_clip_for(pane);
                let origin = pane_grid_origin(pane.terminal, (pad_x, pad_y));
                pane.images
                    .iter()
                    .filter(|placement| {
                        placement_intersects_clip(pane.snap, placement, origin, (cw, ch), clip)
                    })
                    .count()
            })
            .collect::<Vec<_>>();
        let placement_quotas = fair_placement_quotas(&visible_placement_counts, placement_limit);
        let mut img_items = Vec::with_capacity(placement_quotas.iter().sum());
        let mut card_frames = std::mem::take(&mut self.card_frames);
        card_frames.resize_with(panes.len(), inline_cards::CardFrame::default);
        card_frames.truncate(panes.len());
        let mut card_scene = std::mem::take(&mut self.card_scene);
        card_scene.clear();
        let mut drawn_cards = std::mem::take(&mut self.drawn_cards);
        drawn_cards.clear();
        self.drawn_bidi.clear();
        let linear = self.config.format.is_srgb();
        let scrollbar_colors = self.chrome_colors.scrollbar(theme, linear);
        let scale = self.scale;
        let pane_bar_ease = |pane_id: u64| -> Option<f32> {
            overlay
                .scrollbar_ease
                .iter()
                .find(|(id, _)| *id == pane_id)
                .map(|&(_, t)| t)
        };
        let pane_bar = |pv: &PaneView<'_>| {
            let interacting = overlay.scrollbar_hovered_pane == Some(pv.id)
                || (pv.focused && overlay.scrollbar_active);
            scrollback::pane_scrollbar_geometry_eased(
                pv.terminal,
                scale,
                cfg,
                pv.snap.screen_lines,
                pv.snap.history_size,
                pv.snap.display_offset,
                interacting,
                pane_bar_ease(pv.id),
            )
        };
        // A lone pane is outlined while broadcast reaches it: this window
        // broadcasts, or another window's group broadcast reaches one of its
        // panes.
        let broadcast_outlined =
            tabbar.broadcast || panes.iter().any(|pv| pv.broadcast != PaneBroadcast::Off);
        let broadcast_dash = geometry::broadcast_dash(self.scale, bw);
        for (i, pv) in panes.iter().enumerate() {
            let (rx, ry, rw, rh) = pv.rect;
            // Pane separators / focus border. Both colors are config-
            // overridable: `split-divider-color` for inactive panes
            // (defaults to theme `palette[8]`, the dim color) and
            // `focused-split-color` for the focused pane (defaults to the
            // resolved accent).
            //
            // While broadcast / group-input mode is on, every visible pane the
            // focused pane's input reaches is outlined in theme palette[3]
            // (yellow, the warning slot the tab-bar accent uses), lifted to 3:1
            // on that pane's own background: the sending pane solid, each receiving
            // pane dashed (`pane_border_style`). The scope may be the tab, the
            // window or a named group, so receivers are not simply "the other
            // panes"; the UI resolves each pane's role from the scope's
            // targets. The tab-bar indicator alone is not enough, because with
            // `tab-bar = auto` and one tab open the tab bar is hidden. Panes
            // outside the scope keep their normal divider color.
            // Measured against the backdrop this pane paints inside its
            // outline, which follows the pane's own OSC 11 colour.
            let border = pane_border_style(
                cfg,
                theme,
                self.ui_accent(cfg, theme),
                color::pane_background(theme, &pv.snap.colors),
                pv.focused,
                pv.broadcast,
            );
            let corner_mask =
                pane_bottom_window_corner_mask(pv.rect, (sw, sh), self.rounded_window_corners);
            if !geometry::pane_border_visible(panes.len(), broadcast_outlined) {
                // A lone pane has nothing to be told apart from: no frame,
                // as in other terminals. Its 1 px inset stays, so geometry
                // and hit tests do not move when a split appears.
            } else if bw <= 0.0 {
                // A zero handle size means no pane border. Do not send a
                // degenerate outline to the shader: derivative AA can otherwise
                // give a mathematical zero-width centreline visible coverage.
            } else if corner_mask == 0 && border.dashed {
                quads.extend(
                    geometry::dashed_outline_rects(pv.rect, bw, broadcast_dash)
                        .map(|(x, y, w, h)| rect(x, y, w, h, border.color, 1.0)),
                );
            } else if corner_mask == 0 {
                let border = border.color;
                quads.push(rect(rx, ry, rw, bw, border, 1.0));
                quads.push(rect(rx, ry + rh - bw, rw, bw, border, 1.0));
                quads.push(rect(rx, ry, bw, rh, border, 1.0));
                quads.push(rect(rx + rw - bw, ry, bw, rh, border, 1.0));
            } else {
                let mut outline = pane_outline(
                    pv.rect,
                    border.color,
                    bw,
                    MACOS_WINDOW_CORNER_RADIUS_POINTS * self.scale,
                    corner_mask,
                );
                if border.dashed {
                    (outline.dash, outline.gap) = broadcast_dash;
                }
                pane_outlines.push(outline);
            }

            // Per-pane titlebar background quad. Drawn
            // ABOVE the pane's border + BELOW the pane's content.
            // Color picks from the cfg.title_*_bg_color variants
            // based on focus + broadcast group state.
            if pane_titlebar_h > 0.0 {
                let bar_bg = pick_titlebar_bg(
                    cfg,
                    theme,
                    self.ui_accent(cfg, theme),
                    pv.focused,
                    pv.broadcast == PaneBroadcast::Receiving,
                );
                if let Some((x, y, w, h)) = pane_titlebar_rect(pv.rect, pv.titlebar, bw) {
                    quads.push(rect(x, y, w, h, bar_bg, 1.0));
                }
            }

            let pane_has_search = overlay
                .search
                .as_ref()
                .map_or(pv.focused, |search| search.target_pane == Some(pv.id));
            let grid_origin = pane_grid_origin(pv.terminal, (pad_x, pad_y));
            let card_frame = &mut card_frames[i];
            if let Some(cards) = pv.inline_cards {
                cards.recognize_into(pv.snap, card_frame);
                let drawn_before = card_scene.drawn.len();
                if let Some(pane_body) = pane_backdrop_rect(pv.terminal, bw)
                    && let Some(clip) = inline_image_clip(
                        pane_body,
                        grid_origin,
                        (pv.snap.columns, pv.snap.screen_lines),
                        (cw, ch),
                    )
                {
                    let accent = self.ui_accent(cfg, theme);
                    let palette = self.chrome_colors.completion(theme, accent);
                    card_scene.append(
                        cards,
                        card_frame,
                        pv.snap,
                        &card_scene::CardGeometry {
                            grid_origin: [grid_origin.0, grid_origin.1],
                            cell: [cw, ch],
                            clip,
                            scale: self.scale,
                            tr: pv.tr,
                        },
                        &card_scene::CardColors {
                            gutter_background: theme.background,
                            surface: palette.panel_bg,
                            border: palette.border,
                            skeleton: palette.divider,
                            selection: theme.selection_background,
                        },
                    );
                }
                drawn_cards.extend(card_scene.drawn[drawn_before..].iter().map(
                    |&(nonce, rect)| PaintedCard {
                        pane: pv.id,
                        nonce,
                        rect,
                    },
                ));
            } else {
                card_frame.clear();
            }
            let cursor_focused =
                if let Some(preview) = overlay.settings.as_ref().and_then(|s| s.cursor_preview) {
                    overlay.window_focused && pv.focused && !preview.preview_unfocused
                } else {
                    overlay.window_focused && pv.focused && !overlay.modal_owns_focus()
                };
            any_pane_text_changed |= self.build_pane(
                i,
                pv,
                cfg,
                pane_inactive_amount(pv, panes.len(), cfg),
                &family,
                overlay.window_focused,
                cursor_focused,
                pv.focused && overlay.ime_preedit.is_some(),
                if pane_has_search {
                    &overlay.highlights
                } else {
                    &[]
                },
                if pv.focused { &overlay.links } else { &[] },
                &mut quads,
                &mut decorations,
                &mut pane_bases,
                card_frame,
                &mut card_scene.base,
                &mut card_scene.cursors,
            );
            if self.pane_bidi[i].any() {
                let rows = self.pane_bidi[i].rows();
                self.drawn_bidi.push(PaintedBidi::new(pv.terminal, rows));
            }

            // Image placements, anchored history-aware so they scroll.
            {
                let quota = placement_quotas[i];
                let image_clip = image_clip_for(pv);
                let mut draw = |p: &kettle_core::Placement| {
                    let Some(image_clip) = image_clip else {
                        return;
                    };
                    let Some(row) = placement_viewport_row(pv.snap, p) else {
                        return;
                    };
                    let ((x, y, width, height), clip) =
                        inline_placement_geometry(grid_origin, row, (cw, ch), p, image_clip);
                    // Placements shift below the titlebar so a Kitty/Sixel
                    // image at row zero cannot overlap the pane chrome.
                    img_items.push(imgpipe::ImageItem::placement(
                        [x, y, width, height],
                        p.img.clone(),
                        p.source_rect,
                        p.source_crop,
                        clip,
                    ));
                };
                if quota > 1 {
                    // Select in the app's class-interleaved order first, then
                    // sort that fair subset for correct pane-local compositing.
                    let mut ordered = pv
                        .images
                        .iter()
                        .filter(|placement| {
                            placement_intersects_clip(
                                pv.snap,
                                placement,
                                grid_origin,
                                (cw, ch),
                                image_clip,
                            )
                        })
                        .take(quota)
                        .collect::<Vec<_>>();
                    ordered.sort_by_key(|placement| placement.z);
                    for placement in ordered {
                        draw(placement);
                    }
                } else if quota == 1
                    && let Some(placement) = pv.images.iter().find(|placement| {
                        placement_intersects_clip(
                            pv.snap,
                            placement,
                            grid_origin,
                            (cw, ch),
                            image_clip,
                        )
                    })
                {
                    draw(placement);
                }
            }

            // Search coordinates belong to the pane captured when the lane
            // opened, even if focus changes through automation or pane reap.
            // Match fills are resolved against each cell in the terminal walk.
            // Underline the current match as well when its fill is too close to
            // the other matches' to set it apart. Only then: the line covers the
            // descenders of the match's own text, which then looks set low.
            if pane_has_search
                && overlay.highlights.iter().any(|hl| hl.active)
                && theme::current_match_needs_underline(
                    cfg,
                    theme,
                    &mut self.minimum_contrast_cache,
                )
            {
                for hl in overlay.highlights.iter().filter(|hl| hl.active) {
                    let ink = theme::highlight_colors_cached(
                        CellHighlight::Search(true),
                        cfg,
                        theme,
                        theme.foreground,
                        theme.background,
                        &mut self.minimum_contrast_cache,
                    )
                    .0;
                    let height = (2.0 * self.scale).min(ch);
                    let target = if pane_inactive_amount(pv, panes.len(), cfg) > 0.0 {
                        &mut decorations
                    } else {
                        &mut quads
                    };
                    // A match over reordered text covers several runs.
                    let runs = self.pane_bidi[i].row(hl.row as i32).map_or_else(
                        || std::iter::once(hl.col..hl.col + hl.width).collect(),
                        |map| map.visual_runs(hl.col..=hl.col + hl.width.saturating_sub(1)),
                    );
                    for run in runs {
                        target.push(rect(
                            grid_origin.0 + run.start as f32 * cw,
                            grid_origin.1 + (hl.row + 1) as f32 * ch - height,
                            run.len() as f32 * cw,
                            height,
                            ink,
                            1.0,
                        ));
                    }
                }
            }
            if pv.focused {
                // Quick-select hint label chips, with the menus on top of
                // everything, inline cards included: a card's label sits on
                // its poster and provenance tab. Hint mode closes any menu
                // first, so nothing else is up there. A chip is cut to its
                // pane, as its label is, so one at the last column never
                // covers the next pane.
                let text_cw = self.overlay_text_cell_width();
                for (index, hint) in overlay.hint_labels.iter().enumerate() {
                    let (x0, y0, w, h) =
                        overlay.hint_bounds.get(index).copied().unwrap_or_else(|| {
                            hint_label_rect(hint, pv.terminal, (cw, ch), text_cw, (pad_x, pad_y))
                        });
                    let (x1, y1) = (x0 + w, y0 + h);
                    if x1 > x0 && y1 > y0 {
                        menu_q.push(rect(
                            x0,
                            y0,
                            x1 - x0,
                            y1 - y0,
                            if hint.dim {
                                theme.palette[8]
                            } else {
                                cfg.search_background.unwrap_or(theme.palette[3])
                            },
                            if hint.dim { 0.6 } else { 0.96 },
                        ));
                    }
                }
            }
            if !pv.focused && panes.len() > 1 {
                let amount = inactive_pane_amount(cfg);
                if amount > 0.0 {
                    if pv.broadcast == PaneBroadcast::Off || bw <= 0.0 {
                        let (x, y, w, h) = pv.terminal;
                        pane_dim.push(rect(x, y, w, h, theme.background, amount));
                    } else {
                        // A receiving pane recedes like any unfocused pane,
                        // but its broadcast outline, rounded corners and all,
                        // does not: dimmed, it would lose the 3:1 it was
                        // lifted to.
                        pane_dim.extend(
                            geometry::dim_clear_of_outline(
                                pv.terminal,
                                pv.rect,
                                bw,
                                MACOS_WINDOW_CORNER_RADIUS_POINTS * self.scale,
                                corner_mask,
                            )
                            .into_iter()
                            .map(|(x, y, w, h)| rect(x, y, w, h, theme.background, amount)),
                        );
                    }
                    for lane in overlay.media_lanes.iter().filter(|lane| lane.pane == pv.id) {
                        let (x, y, w, h) = lane.rect;
                        over.push(rect(x, y, w, h, theme.background, amount));
                    }
                }
            }
            if cfg.scrollbar != ScrollbarMode::Never {
                // The scrollbar runs the height of the terminal it scrolls,
                // clear of the titlebar and lane. Width and minimum thumb are
                // logical pixels scaled to the surface DPI; input reads the
                // same geometry and a larger invisible hit strip. The
                // two-state look needs no fade timer or idle redraws.
                let bar = pane_bar(pv);
                let ease = pane_bar_ease(pv.id);
                if bar.channel {
                    // The channel runs above and below the thumb, not under
                    // it, so a translucent thumb shows over the background
                    // alone, as its colour was resolved.
                    let (x, top, w, h) = bar.track_rect;
                    let (ink, alpha) =
                        scrollbar_colors.track_eased(bar.state, ease, bar.opaque, linear);
                    let (gap_top, gap_bottom) = bar
                        .thumb_rect
                        .map_or((top + h, top + h), |(_, y, _, th)| (y, y + th));
                    for (from, to) in [(top, gap_top), (gap_bottom, top + h)] {
                        if to > from {
                            over.push(rect(x, from, w, to - from, ink, alpha));
                        }
                    }
                }
                if let Some((x, y, w, h)) = bar.thumb_rect {
                    let (ink, alpha) =
                        scrollbar_colors.thumb_eased(bar.state, ease, bar.opaque, linear);
                    over.push(rect(x, y, w, h, ink, alpha));
                }
            }
        }

        // Result ticks remain visible even when the scrollbar thumb is hidden.
        // They lie across the bar as it is drawn, widening with it. On a drawn
        // bar each part of a tick takes the colour that stands out against
        // what it lies on, the channel or the thumb, and is painted as the bar
        // is: solid, or a layer a glyph under it still shows through. With no
        // bar (`never`, or `auto` before any history) a tick lies on the
        // background alone and keeps its palette colour, solid, as before.
        for pv in panes {
            if pv.snap.alt_screen {
                continue;
            }
            let bar = pane_bar(pv);
            let column = (bar.track_rect.0, bar.track_rect.2);
            for mark in &pv.snap.command_marks {
                let Some(tick) = kettle_core::scrollbar::command_tick_rect(
                    pv.terminal,
                    column,
                    self.scale,
                    pv.snap.history_origin,
                    pv.snap.history_size + pv.snap.screen_lines,
                    *mark,
                ) else {
                    continue;
                };
                let success = mark.exit_code == 0;
                if !bar.channel {
                    let [x, y, w, h] = tick;
                    let color = theme.palette[if success { 2 } else { 1 }];
                    over.push(rect(x, y, w, h, color, 1.0));
                    continue;
                }
                for ((x, y, w, h), on) in scrollback::tick_pieces(tick, bar.thumb_rect) {
                    let (ink, alpha) =
                        scrollbar_colors.tick_paint(bar.state, on, success, bar.opaque);
                    over.push(rect(x, y, w, h, ink, alpha));
                }
            }
            if let Some(search) = &overlay.search
                && search.target_pane == Some(pv.id)
                && !search.match_ticks.is_empty()
            {
                let total = pv.snap.history_size + pv.snap.screen_lines;
                let linear = self.config.format.is_srgb();
                let accent = self.ui_accent(cfg, theme);
                let match_ink = theme.palette[3];
                let unfocused_pair = if bar.channel {
                    Some([
                        scrollbar_colors.custom_tick_paint(
                            bar.state,
                            scrollback::TickSurface::Channel,
                            match_ink,
                            theme.background,
                            linear,
                            bar.opaque,
                        ),
                        scrollbar_colors.custom_tick_paint(
                            bar.state,
                            scrollback::TickSurface::Thumb,
                            match_ink,
                            theme.background,
                            linear,
                            bar.opaque,
                        ),
                    ])
                } else {
                    None
                };
                let focused_pair = if bar.channel {
                    Some([
                        scrollbar_colors.custom_tick_paint(
                            bar.state,
                            scrollback::TickSurface::Channel,
                            accent,
                            theme.background,
                            linear,
                            bar.opaque,
                        ),
                        scrollbar_colors.custom_tick_paint(
                            bar.state,
                            scrollback::TickSurface::Thumb,
                            accent,
                            theme.background,
                            linear,
                            bar.opaque,
                        ),
                    ])
                } else {
                    None
                };
                let mut draw_search_tick = |match_tick: SearchMatchTick| {
                    let Some(tick) = kettle_core::scrollbar::search_tick_rect(
                        pv.terminal,
                        column,
                        self.scale,
                        pv.snap.history_origin,
                        total,
                        match_tick.row,
                        match_tick.focused,
                    ) else {
                        return;
                    };
                    if !bar.channel {
                        let [x, y, w, h] = tick;
                        let color = if match_tick.focused {
                            accent
                        } else {
                            match_ink
                        };
                        over.push(rect(x, y, w, h, color, 1.0));
                        return;
                    }
                    let pair = if match_tick.focused {
                        focused_pair
                            .as_ref()
                            .expect("bar channel colors initialized")
                    } else {
                        unfocused_pair
                            .as_ref()
                            .expect("bar channel colors initialized")
                    };
                    for ((x, y, w, h), on) in scrollback::tick_pieces(tick, bar.thumb_rect) {
                        let (ink, alpha) = pair[on as usize];
                        over.push(rect(x, y, w, h, ink, alpha));
                    }
                };
                // Draw regular match ticks first so the focused match renders cleanly above them.
                for &match_tick in search.match_ticks.iter().filter(|tick| !tick.focused) {
                    draw_search_tick(match_tick);
                }
                for &match_tick in search.match_ticks.iter().filter(|tick| tick.focused) {
                    draw_search_tick(match_tick);
                }
            }
        }

        // The card a click would open: an accent outline just inside its
        // visible part, over its frame. Static, so there is no motion to
        // reduce.
        // Only over that same card, drawn there by this frame: one that
        // moved, or another card in its place, leaves no outline behind.
        if let Some(card) = overlay.card_hover
            && drawn_cards.contains(&card)
        {
            let [x, y, width, height] = card.rect;
            let edge = (2.0 * self.scale)
                .round()
                .max(1.0)
                .min(width / 2.0)
                .min(height / 2.0);
            let accent = self.ui_accent(cfg, theme);
            over.push(rect(x, y, width, edge, accent, 1.0));
            over.push(rect(x, y + height - edge, width, edge, accent, 1.0));
            over.push(rect(x, y + edge, edge, height - 2.0 * edge, accent, 1.0));
            over.push(rect(
                x + width - edge,
                y + edge,
                edge,
                height - 2.0 * edge,
                accent,
                1.0,
            ));
        }
        self.card_frames = card_frames;
        self.drawn_cards = drawn_cards;
        self.card_scene = card_scene;
        if self.card_posters.is_none() && !self.card_scene.posters.is_empty() {
            // Preview pressure cannot prevent a text window. Retry admission
            // on the next actual frame after another preview releases space.
            self.card_posters = self.card_image_shared.layer_with_instance_limit(
                self.device.handle(),
                kettle_core::GraphicsBudget::previews(),
                4096,
            );
        }
        if let Some(posters) = &mut self.card_posters {
            posters.prepare_frame(self.device.handle(), &self.card_scene.posters);
            posters.upload(self.device.handle(), [sw, sh], &self.card_scene.posters);
            self.card_scene
                .apply_upload_results(posters.drawn_item_indices());
        } else {
            self.card_scene.apply_upload_results(std::iter::empty());
        }

        if let Some(((dx, dy, dw, dh), dragging)) = overlay.active_split_divider
            && dw > 0.0
            && dh > 0.0
        {
            let accent = self.ui_accent(cfg, theme);
            let alpha = if dragging { 0.95 } else { 0.65 };
            over.push(rect(dx, dy, dw, dh, accent, alpha));
        }

        // Terminator parity: the drop hint for a pane being dragged elsewhere
        // in its tab. Pushed to `over` — above pane content and the unfocused
        // dim, below the tab bar and every modal — so it reads as a preview of
        // the layout rather than a piece of chrome. Same wash-plus-border
        // treatment as the tab-bar dock target, so the two drag affordances
        // look like the same idea.
        if let Some((hx, hy, hw, hh)) = overlay.pane_drop_hint
            && hw > 0.0
            && hh > 0.0
        {
            let accent = self.ui_accent(cfg, theme);
            over.push(rect(
                hx,
                hy,
                hw,
                hh,
                accent,
                tab_drag::DOCK_HIGHLIGHT_WASH_ALPHA,
            ));
            // A border on all four sides, unlike the tab bar's single
            // pane-facing edge: this rect floats inside a pane rather than
            // sitting against the window edge, so one edge would not read as an
            // outline at all. Clamped so a hint narrower than two borders still
            // paints something instead of two overlapping bars.
            let bp = tab_drag::DOCK_HIGHLIGHT_BORDER_PX
                .min(hw / 2.0)
                .min(hh / 2.0);
            for (bx, by, bw, bh) in [
                (hx, hy, hw, bp),
                (hx, hy + hh - bp, hw, bp),
                (hx, hy, bp, hh),
                (hx + hw - bp, hy, bp, hh),
            ] {
                over.push(rect(bx, by, bw, bh, accent, 1.0));
            }
        }

        // Visual bell: a brief wash over the pane that rang (replaces an
        // audible beep). It sits in the `quads` pass, under the text, so
        // glyphs stay crisp and only cell backgrounds lift. The peak is
        // `bell-flash-intensity`, a step of CIE L* rather than an alpha: the
        // quad pipeline blends in linear light, where "alpha 0.10 of the
        // foreground" was a +21.7 L* jump on a dark theme and a -3 L* dip on
        // a light one. `pv.bell_flash` is the decay ramp; it scales the step
        // before the alpha is derived so the fade is perceptually linear too.
        // `0.0` opts out of the flash while leaving the rest of the bell
        // (window attention, tab dot, titlebar glyph) alone.
        for pv in panes {
            if pv.bell_flash <= 0.0 {
                continue;
            }
            let (rx, ry, rw, rh) = pv.rect;
            let alpha = bell_flash_alpha(theme, cfg, pv.bell_flash);
            if alpha > 0.0 {
                quads.push(rect(rx, ry, rw, rh, theme.foreground, alpha));
            }
        }
        // Prompt-jump arrival wash sits under the text pass like visual bell so
        // prompt glyphs remain sharp while guiding the eye to the destination row.
        for highlight in &overlay.prompt_jump_highlights {
            let alpha = highlight.alpha.clamp(0.0, 1.0);
            if alpha <= 0.0 {
                continue;
            }
            let Some(pv) = panes.iter().find(|pv| pv.id == highlight.pane) else {
                continue;
            };
            if pv.snap.alt_screen {
                continue;
            }
            let grid_origin = pane_grid_origin(pv.terminal, (pad_x, pad_y));
            let Some(row_y) =
                geometry::visible_abs_row_y(pv.snap, highlight.row, grid_origin.1, ch)
            else {
                continue;
            };
            let top = row_y.max(pv.terminal.1);
            let bottom = (row_y + ch).min(pv.terminal.1 + pv.terminal.3);
            if bottom > top && pv.terminal.2 > 0.0 {
                let accent = self.ui_accent(cfg, theme);
                quads.push(rect(
                    pv.terminal.0,
                    top,
                    pv.terminal.2,
                    bottom - top,
                    accent,
                    alpha,
                ));
            }
        }
        // Visible OSC 133 command exit-status indicator: a crisp left-gutter
        // bar in `quads` (under glyphs) clamped to `pad_x` so narrow/zero
        // horizontal padding never obscures column-0 characters.
        for pv in panes {
            if pv.snap.alt_screen || pv.snap.command_marks.is_empty() {
                continue;
            }
            let gutter_w = (2.0 * self.scale)
                .round()
                .max(1.0)
                .min(pad_x.max(0.0))
                .min(pv.terminal.2);
            if gutter_w <= 0.0 {
                continue;
            }
            let grid_origin = pane_grid_origin(pv.terminal, (pad_x, pad_y));
            let pane_bg = color::pane_background(theme, &pv.snap.colors);
            let ok_color =
                color::with_min_contrast(theme.palette[2], pane_bg, chrome::ICON_CONTRAST);
            let err_color =
                color::with_min_contrast(theme.palette[1], pane_bg, chrome::ICON_CONTRAST);
            let term_bottom = pv.terminal.1 + pv.terminal.3;
            for mark in &pv.snap.command_marks {
                let Some(row_y) = geometry::visible_abs_row_y(pv.snap, mark.row, grid_origin.1, ch)
                else {
                    continue;
                };
                let top = row_y.max(pv.terminal.1);
                let bottom = (row_y + ch).min(term_bottom);
                if bottom > top {
                    let color = if mark.exit_code == 0 {
                        ok_color
                    } else {
                        err_color
                    };
                    quads.push(rect(pv.terminal.0, top, gutter_w, bottom - top, color, 1.0));
                }
            }
        }

        // Search uses a responsive RESERVED lane. The app subtracts the public
        // `search_bar_geometry(...).reserved_height` from pane layout; paint and
        // hit-testing then consume these exact same rectangles. Other legacy
        // modals remain single-line overlays.
        let confirmation_layout = overlay.confirm_dialog.as_ref().map(|dialog| {
            ConfirmDialogLayout::new(
                (sw, sh),
                (
                    self.overlay_text_cell_width(),
                    self.overlay_text_line_height(),
                ),
                self.scale,
                dialog,
            )
        });
        // The search lane draws each control's text in its own area:
        // (segment index, left, top, clip bounds).
        let mut search_segment_places: Vec<(usize, f32, f32, TextBounds, Option<Rgb>)> = Vec::new();
        self.search_editor_stops.clear();
        self.search_editor_clusters.clear();
        self.search_editor_rtl = false;
        // A dialog or text field that is closing no longer hides the bar.
        let confirm_live = overlay.confirm_dialog.is_some() && !overlay.motion.confirm.closing;
        let text_field_live = overlay.text_field.is_some() && !overlay.motion.text_field.closing;
        let search_quads_start = quads.len();
        if !confirm_live
            && !text_field_live
            && let Some(search) = overlay.search.as_ref()
        {
            let cw = self.overlay_text_cell_width();
            let geometry = search_bar_geometry(sw, sh, cw, ch, &search.tr);
            let row_h = geometry.reserved_height / geometry.rows.max(1) as f32;
            let accent = cfg.search_background.unwrap_or(theme.palette[3]);

            let (bar_fill, bar_alpha) = search::search_bar_layer(
                theme,
                translucent_window,
                self.config.format.is_srgb(),
                &mut self.chrome_colors,
            );
            quads.push(rect(
                geometry.rect.0,
                geometry.rect.1,
                geometry.rect.2,
                geometry.rect.3,
                bar_fill,
                bar_alpha as f32,
            ));
            // A distinct editor well survives low-contrast themes. All button
            // rectangles get a subtle surface; the focused one uses the same
            // accent as the active terminal match, and the one under the
            // pointer is lifted so it reads as clickable.
            quads.push(rect(
                geometry.editor.0,
                geometry.editor.1 + 2.0,
                geometry.editor.2,
                (geometry.editor.3 - 4.0).max(1.0),
                theme.background,
                0.72,
            ));
            // Hover lifts a button toward the text color; a press held over it
            // sinks toward the background instead.
            let tint_of = |control: SearchControl| -> Option<(Rgb, f32)> {
                let over = search.hovered == Some(control);
                if over && search.pressed == Some(control) {
                    Some((theme.background, 0.45))
                } else if over {
                    Some((theme.foreground, 0.14))
                } else {
                    None
                }
            };
            for control in SearchControl::ALL {
                let control_rect = geometry.control_rect(control);
                if control != SearchControl::Editor {
                    quads.push(rect(
                        control_rect.0,
                        control_rect.1 + 2.0,
                        control_rect.2,
                        (control_rect.3 - 4.0).max(1.0),
                        if search.focused == control {
                            accent
                        } else {
                            theme.background
                        },
                        if search.focused == control {
                            SEARCH_FOCUSED_FILL_ALPHA
                        } else {
                            0.28
                        },
                    ));
                    if let Some((tint, alpha)) = tint_of(control) {
                        quads.push(rect(
                            control_rect.0,
                            control_rect.1 + 2.0,
                            control_rect.2,
                            (control_rect.3 - 4.0).max(1.0),
                            tint,
                            alpha,
                        ));
                    }
                }
            }
            // Shape every label first: the caret and selection are placed
            // from the editor's shaped glyphs, not from a cell grid, so they
            // stay on the text whatever width a fallback font gives it.
            // cosmic-text centers each line's glyphs in the line height, so a
            // line as tall as the row, placed at the row's top, is centered.
            let segment_metrics = Metrics::new(metrics.font_size, row_h.max(metrics.font_size));
            let linear = self.config.format.is_srgb();
            let editor_cols = search_bar_columns(geometry.editor.2, cw).max(1);
            let (_, skip) = search_editor_body(search, editor_cols);
            let editor_bg = search::search_segment_fill(
                theme,
                accent,
                Some(SearchControl::Editor),
                search.focused,
                None,
                linear,
                &mut self.chrome_colors,
            );
            let (editor_sel_fill, editor_sel_ink) = self.chrome_colors.selection(theme, editor_bg);
            let editor_sel_alpha = overlay.motion.search.alpha();
            let mut editor_left = geometry.editor.0 + cw;
            let mut editor_clusters = Vec::new();
            for (index, segment) in search_bar_segments(search, geometry, cw)
                .into_iter()
                .enumerate()
            {
                let shaped = segment.shaped_text();
                let is_editor = segment.control == Some(SearchControl::Editor);
                let selection = if is_editor {
                    search::clamped_editor_selection(&segment.text, search.selection, skip).map(
                        |(start, end)| (start, end, run_color(editor_sel_ink, editor_sel_alpha)),
                    )
                } else {
                    None
                };
                let text_differs = self.search_segment_texts[index] != shaped;
                let text_changed =
                    text_differs || (is_editor && self.search_editor_selection != selection);
                if text_differs {
                    self.search_segment_texts[index] = shaped.into_owned();
                }
                if is_editor {
                    self.search_editor_selection = selection;
                }
                shape_search_segment(
                    &mut self.font_system,
                    &mut self.search_segment_buffers[index],
                    &segment,
                    segment_metrics,
                    Family::Name(&family),
                    text_changed,
                    selection,
                );
                if segment.control == Some(SearchControl::Editor) {
                    editor_left = segment.left;
                    self.search_editor_rtl = segment.rtl;
                    editor_clusters =
                        segment_clusters(&self.search_segment_buffers[index], &segment);
                }
                let background = search::search_segment_fill(
                    theme,
                    accent,
                    segment.control,
                    search.focused,
                    segment.control.and_then(tint_of),
                    linear,
                    &mut self.chrome_colors,
                );
                let color = Some(self.chrome_colors.text(
                    if segment.control == Some(search.focused)
                        && search.focused != SearchControl::Editor
                    {
                        theme.cursor_text
                    } else if (segment.rect == geometry.count && search.match_total == Some(0))
                        || (segment.rect == geometry.status
                            && search.status == SearchStatus::NoMatch)
                    {
                        theme.palette[1]
                    } else {
                        theme.foreground
                    },
                    background,
                ));
                let (x, y, w, h) = segment.rect;
                if w > 0.0 && h > 0.0 && !self.search_segment_texts[index].is_empty() {
                    search_segment_places.push((
                        index,
                        segment.left,
                        y,
                        TextBounds {
                            left: x as i32,
                            top: y as i32,
                            right: (x + w) as i32,
                            bottom: (y + h) as i32,
                        },
                        color,
                    ));
                }
            }

            // The visible query's clusters and caret positions, in query bytes
            // and window pixels. The UI hit-tests clicks against the same lists.
            let clusters = editor_clusters;
            let stops = cluster_stops(&clusters);
            self.search_editor_clusters = clusters
                .iter()
                .map(|cluster| SearchEditorCluster {
                    start: skip + cluster.start,
                    end: skip + cluster.end,
                    left: editor_left + cluster.left,
                    right: editor_left + cluster.right,
                    ..*cluster
                })
                .collect();
            self.search_editor_stops = stops
                .iter()
                .map(|&(byte, x)| (skip + byte, editor_left + x))
                .collect();
            // Keep marks a pixel inside the editor. A slot under two pixels
            // wide collapses the range instead of inverting it.
            let lowest = geometry.editor.0 + 1.0;
            let highest = (geometry.editor.0 + geometry.editor.2 - 1.0).max(lowest);
            let inside = |x: f32| x.max(lowest).min(highest);
            // The selection goes under the caret, so a caret at either end of
            // it stays whole.
            let mut search_selection_spans = Vec::new();
            if let Some((a, b)) = search.selection {
                let (start, end) = if a <= b { (a, b) } else { (b, a) };
                for (left, right) in cluster_spans(
                    &clusters,
                    start.saturating_sub(skip),
                    end.saturating_sub(skip),
                ) {
                    let (left, right) = (inside(editor_left + left), inside(editor_left + right));
                    if right > left {
                        search_selection_spans.push((left, right));
                        quads.push(rect(
                            left,
                            geometry.editor.1 + 2.0,
                            right - left,
                            (geometry.editor.3 - 4.0).max(1.0),
                            editor_sel_fill,
                            1.0,
                        ));
                    }
                }
            }
            if search.focused == SearchControl::Editor {
                // A two-pixel underline leaves query glyphs unobscured while
                // still giving the editor a strong keyboard-focus affordance.
                quads.push(rect(
                    geometry.editor.0,
                    geometry.editor.1 + geometry.editor.3 - 2.0,
                    geometry.editor.2,
                    2.0,
                    accent,
                    1.0,
                ));
                let byte = search.cursor_byte.min(search.query.len());
                let stop = stop_x(&self.search_editor_stops, byte);
                // A final RTL stroke can reach the left edge. Leave a pixel
                // between it and the bar in the padding, keeping hit tests
                // and selection on the shaped boundary.
                let center = if self.search_editor_clusters.last().is_some_and(|cluster| {
                    cluster.rtl && cluster.end == byte && (cluster.left - editor_left).abs() < 0.5
                }) {
                    stop - 2.0
                } else {
                    stop
                };
                let caret_x = inside(center) - 1.0;
                let on_selection = search_selection_spans
                    .iter()
                    .any(|&(left, right)| (caret_x + 2.0).min(right) - caret_x.max(left) > 1.0);
                let caret_ink = if on_selection {
                    editor_sel_ink
                } else {
                    self.chrome_colors.text(theme.foreground, editor_bg)
                };
                quads.push(rect(
                    caret_x,
                    geometry.editor.1 + ((geometry.editor.3 - ch) * 0.5).max(0.0),
                    2.0,
                    ch.min(geometry.editor.3),
                    caret_ink,
                    1.0,
                ));
            }
        }

        reveal_quads(&mut quads[search_quads_start..], overlay.motion.search);

        // A closing field must not overwrite buffers a rendered search bar will draw.
        let field_layout = overlay
            .text_field
            .as_ref()
            .filter(|_| {
                !confirm_live
                    && !(overlay.motion.text_field.closing && !search_segment_places.is_empty())
            })
            .map(|field| {
                let picker = overlay
                    .context_menu
                    .as_ref()
                    .is_some_and(|menu| menu.picker_header_height > 0.0);
                let (field_bg, slot_ink) = if let Some(set) =
                    overlay.settings.as_ref().filter(|set| !set.search_focused)
                {
                    let accent = self.ui_accent(cfg, theme);
                    let palette = settings::settings_colors(
                        theme,
                        accent,
                        self.config.format.is_srgb(),
                        &mut self.chrome_colors,
                    );
                    let bg = if set.hover == Some(SettingsHover::Value(set.focused_row)) {
                        settings::settings_pressable(palette.well)
                    } else if set.rows.get(set.focused_row).is_some_and(|row| {
                        matches!(
                            row.control,
                            SettingsControl::Value
                                | SettingsControl::Text
                                | SettingsControl::Number
                        )
                    }) {
                        palette.well
                    } else {
                        theme.background
                    };
                    let ink = settings::settings_text_color(
                        set,
                        settings::SettingsTextKind::Value(set.focused_row),
                        &palette,
                        theme,
                        &mut self.chrome_colors,
                    );
                    (bg, Some(ink))
                } else if overlay.settings.is_none() && !picker {
                    // Standalone input bars sit on `push_input_bar`'s fill, not `theme.background`.
                    let bg = self.chrome_colors.text(theme.palette[8], theme.foreground);
                    (bg, Some(self.chrome_colors.text(theme.foreground, bg)))
                } else {
                    (theme.background, None)
                };
                let (sel_fill, sel_ink) = self.chrome_colors.selection(theme, field_bg);
                let sel_color = run_color(sel_ink, overlay.motion.text_field.alpha());
                let cw = self.overlay_text_cell_width();
                let layout = text_field::prepare_text_field_with_selection(
                    &mut self.font_system,
                    &mut self.search_segment_buffers[1],
                    field,
                    cw,
                    metrics,
                    &family,
                    Some(sel_color),
                );
                let cw = text_field_cell_width(field, cw, metrics.line_height);
                let (prefix, hint) = text_field::text_field_labels(field, cw);
                let placeholder = text_field::text_field_placeholder(field, cw);
                for (index, text) in [
                    (0, prefix.as_str()),
                    (2, hint.as_str()),
                    (TEXT_FIELD_PLACEHOLDER_SEGMENT, placeholder.as_str()),
                ] {
                    text_field::shape_field_label(
                        &mut self.font_system,
                        &mut self.search_segment_buffers[index],
                        text,
                        field.rect.3,
                        metrics,
                        &family,
                    );
                }
                // These buffers are shared with search; invalidate its text cache.
                for text in &mut self.search_segment_texts {
                    text.clear();
                }
                self.search_editor_selection = None;
                let sel_key = search::clamped_editor_selection(&field.text, field.selection, 0)
                    .map(|(start, end)| (start, end, sel_color));
                (layout, picker, slot_ink, sel_fill, sel_ink, sel_key)
            });

        let tab_row_h = tabbar.tab_row_height();
        let (tab_metrics, tab_cw, tab_ch) = if tabbar.in_titlebar {
            let text_scale = tab_strip::titlebar_tab_text_scale(
                tab_row_h,
                metrics.line_height,
                self.scale,
                tab_strip::inset_pill_tabs(tabbar),
            );
            let tab_metrics = Metrics::new(
                metrics.font_size * text_scale,
                metrics.line_height * text_scale,
            );
            (
                tab_metrics,
                self.overlay_text_cell_width() * text_scale,
                tab_metrics.line_height,
            )
        } else {
            (metrics, self.overlay_text_cell_width(), ch)
        };
        // `+`, `▾`, `≡` and `×` are small shapes at text size; draw them
        // larger so the strip's controls read as controls. `+` and `▾` share
        // one size fitted to the smaller of their buttons: GNOME's header
        // centres short buttons in a taller band, and a narrow side bar
        // splits its last row in two.
        let control_box = [tabbar.new_tab, tabbar.new_tab_menu]
            .into_iter()
            .filter(|button| button.2 > 0.0 && button.3 > 0.0)
            .fold((tab_row_h, tab_row_h), |(w, h), button| {
                (w.min(button.2), h.min(button.3))
            });
        let control_metrics =
            tab_strip::control_glyph_metrics(tab_metrics, TAB_CONTROL_GLYPH_SCALE, control_box);
        let control_ch = control_metrics.line_height;
        let close_metrics = tab_strip::control_glyph_metrics(
            tab_metrics,
            TAB_CLOSE_GLYPH_SCALE,
            (tab_row_h, tab_row_h),
        );
        let close_ch = close_metrics.line_height;
        // Tab-bar text: one buffer per segment + the `+` button.
        let have_tabs = tabbar.height > 0.0 && !tabbar.segments.is_empty();
        self.tab_hint_buffers.retain(|&index, _| {
            have_tabs
                && !tabbar.lone_title
                && tabbar.segments.get(index).is_some_and(|s| s.hint.is_some())
        });
        if have_tabs {
            while self.tab_buffers.len() < tabbar.segments.len() {
                let b = TextBuffer::new(&mut self.font_system, metrics);
                self.tab_buffers.push(b);
            }
            // The label cache lives and dies with `tab_buffers`.
            while self.tab_texts.len() < tabbar.segments.len() {
                self.tab_texts.push(String::new());
            }
            self.tab_texts.truncate(tabbar.segments.len());
            // Shrink the pool when tabs close, matching
            // `pane_buffers`/`settings_buffers`. Otherwise it stays at the
            // session's peak tab count (open 50, close to 5 → 50 shaped-text
            // buffers retained).
            self.tab_buffers.truncate(tabbar.segments.len());
            for (bi, s) in tabbar.segments.iter().enumerate() {
                let (_, _, title_w, title_h) = s.title_rect;
                // The GNOME header's lone title is the window's title, in
                // GNOME's bold sans at its title size, not a tab label.
                if tabbar.lone_title {
                    self.prepare_header_title(
                        s,
                        &cfg.tab_format,
                        &tabbar.recording_notice,
                        &family,
                    );
                    continue;
                }
                if let Some((hint_rect, hint)) = &s.hint {
                    let buf = self
                        .tab_hint_buffers
                        .entry(bi)
                        .or_insert_with(|| TextBuffer::new(&mut self.font_system, metrics));
                    buf.set_metrics(tab_metrics);
                    buf.set_size(Some(hint_rect.2), Some(hint_rect.3));
                    buf.set_text(
                        hint,
                        &Attrs::new().family(Family::Name(&family)),
                        Shaping::Advanced,
                        None,
                    );
                    buf.shape_until_scroll(&mut self.font_system, false);
                }
                // chars that fit: explicit title lane, ~cell_w each. The lane
                // excludes fixed tab chrome such as the close button, so
                // fitting and visual centering share the same coordinate space.
                //
                // The budget tracks the *actual* segment width, so a wide tab
                // shows its full title and ellipsizes only when it doesn't fit.
                // `fixed_w` reserves room for the non-title part of the format
                // (e.g. "{n}: "), so the title ellipsizes to keep the WHOLE
                // label inside the segment.
                let label = tab_segment_label(s, &cfg.tab_format, tab_cw, &tabbar.recording_notice);
                let buf = &mut self.tab_buffers[bi];
                buf.set_metrics(tab_metrics);
                buf.set_size(Some(title_w), Some(title_h));
                // One line, as the pane titles: see there.
                buf.set_wrap(Wrap::None);
                // Re-shape only when the label actually changed.
                if self.tab_texts[bi] != label {
                    fonts::set_chrome_text(
                        buf,
                        &label,
                        &Attrs::new().family(Family::Name(&family)),
                        self.emoji_family,
                    );
                    self.tab_texts[bi] = label;
                }
                buf.shape_until_scroll(&mut self.font_system, false);
            }
            while self.tab_peek_badge_buffers.len() < tabbar.peek_badges.len() {
                self.tab_peek_badge_buffers
                    .push(TextBuffer::new(&mut self.font_system, tab_metrics));
            }
            self.tab_peek_badge_buffers
                .truncate(tabbar.peek_badges.len());
            self.tab_peek_badge_texts.truncate(tabbar.peek_badges.len());
            for (pi, badge) in tabbar.peek_badges.iter().enumerate() {
                if badge.alpha <= 0.0 {
                    continue;
                }
                let buf = &mut self.tab_peek_badge_buffers[pi];
                buf.set_metrics(tab_metrics);
                buf.set_size(Some((badge.rect.2 + 8.0).max(1.0)), None);
                if self.tab_peek_badge_texts.get(pi).map(String::as_str)
                    != Some(badge.label.as_str())
                {
                    buf.set_text(
                        &badge.label,
                        &Attrs::new().family(Family::Name(&family)),
                        Shaping::Advanced,
                        None,
                    );
                    if pi < self.tab_peek_badge_texts.len() {
                        self.tab_peek_badge_texts[pi].clone_from(&badge.label);
                    } else {
                        self.tab_peek_badge_texts.push(badge.label.clone());
                    }
                }
                buf.shape_until_scroll(&mut self.font_system, false);
            }
            if !tabbar.lone_title
                && let Some(title_rect) = tabbar.header_title_rect
                && title_rect.2 > 0.0
                && let Some(active) = tabbar.segments.iter().find(|s| s.active)
            {
                self.prepare_header_title_in(
                    active,
                    title_rect.2,
                    &cfg.tab_format,
                    &tabbar.recording_notice,
                    &family,
                );
            }
            // Shared `✕` glyph buffer for every tab's close button.
            // Sized once; positioned per-tab via TextArea below.
            self.tab_close_buffer.set_metrics(close_metrics);
            self.tab_close_buffer
                .set_size(Some(tab_row_h), Some(tab_row_h));
            // Constant glyph, shaped once per font family.
            let close_glyph = if cfg.tab_bar_pos.is_vertical() {
                "✕"
            } else {
                "×"
            };
            if self.tab_close_text != close_glyph {
                self.tab_close_buffer.set_text(
                    close_glyph,
                    &Attrs::new().family(Family::Name(&family)),
                    Shaping::Advanced,
                    None,
                );
                self.tab_close_text = close_glyph.into();
            }
            self.tab_close_buffer
                .shape_until_scroll(&mut self.font_system, false);
            // `+` button glyph.
            self.tabbar_buffer.set_metrics(control_metrics);
            self.tabbar_buffer
                .set_size(Some(tabbar.new_tab.2), Some(tab_row_h));
            // Constant glyph, shaped once per font family.
            if self.tabbar_text != NEW_TAB_PLUS_GLYPH {
                self.tabbar_buffer.set_text(
                    NEW_TAB_PLUS_GLYPH,
                    &Attrs::new().family(Family::Name(&family)),
                    Shaping::Advanced,
                    None,
                );
                self.tabbar_text = NEW_TAB_PLUS_GLYPH.into();
            }
            self.tabbar_buffer
                .shape_until_scroll(&mut self.font_system, false);
            // The `▾` dropdown arrow, shaped in its own buffer so it
            // lands inside `new_tab_menu` (left of `+`). Skipped when disabled,
            // and in the GNOME header, whose `≡` is drawn, not shaped.
            if tabbar.new_tab_menu.2 > 0.0 && !tab_strip::main_menu_icon(tabbar) {
                self.new_tab_arrow_buffer.set_metrics(control_metrics);
                self.new_tab_arrow_buffer
                    .set_size(Some(tabbar.new_tab_menu.2), Some(tab_row_h));
                // Constant glyph, shaped once per font family.
                let glyph = NEW_TAB_MENU_GLYPH;
                if self.new_tab_arrow_text != glyph {
                    self.new_tab_arrow_buffer.set_text(
                        glyph,
                        &Attrs::new().family(Family::Name(&family)),
                        Shaping::Advanced,
                        None,
                    );
                    self.new_tab_arrow_text = glyph.into();
                }
                self.new_tab_arrow_buffer
                    .shape_until_scroll(&mut self.font_system, false);
            }
            // Overflow scroll-arrow glyphs, `‹` / `›` across a top or bottom
            // bar and `⌃` / `⌄` down a side one, each shaped in its own buffer
            // and sized to its button rect. Present only while the bar
            // overflows.
            let (back, forward) = scroll_arrow_glyphs(cfg.tab_bar_pos.is_vertical());
            if tabbar.scroll_left.2 > 0.0 {
                self.scroll_left_buffer.set_metrics(tab_metrics);
                self.scroll_left_buffer
                    .set_size(Some(tabbar.scroll_left.2), Some(tabbar.scroll_left.3));
                if self.scroll_left_text != back {
                    self.scroll_left_buffer.set_text(
                        back,
                        &Attrs::new().family(Family::Name(&family)),
                        Shaping::Advanced,
                        None,
                    );
                    self.scroll_left_text = back.into();
                }
                self.scroll_left_buffer
                    .shape_until_scroll(&mut self.font_system, false);
            }
            if tabbar.scroll_right.2 > 0.0 {
                self.scroll_right_buffer.set_metrics(tab_metrics);
                self.scroll_right_buffer
                    .set_size(Some(tabbar.scroll_right.2), Some(tabbar.scroll_right.3));
                if self.scroll_right_text != forward {
                    self.scroll_right_buffer.set_text(
                        forward,
                        &Attrs::new().family(Family::Name(&family)),
                        Shaping::Advanced,
                        None,
                    );
                    self.scroll_right_text = forward.into();
                }
                self.scroll_right_buffer
                    .shape_until_scroll(&mut self.font_system, false);
            }
        }

        // Status-bar text. Single buffer, single
        // line; sized to surface width so cosmic-text doesn't wrap
        // an overlong status string.
        if status.height > 0.0 && !status.text.is_empty() {
            self.status_bar_buffer.set_metrics(metrics);
            self.status_bar_buffer
                .set_size(Some(sw - 16.0), Some(status.height));
            // The status line changes at most once a second (the HH:MM:SS
            // clock), so don't re-shape it on every painted frame.
            if self.status_bar_text != status.text {
                self.status_bar_buffer.set_text(
                    &status.text,
                    &Attrs::new().family(Family::Name(&family)),
                    Shaping::Advanced,
                    None,
                );
                self.status_bar_text.clear();
                self.status_bar_text.push_str(&status.text);
            }
            self.status_bar_buffer
                .shape_until_scroll(&mut self.font_system, false);
        }

        // Each scrolled-back pane's jump button, and the label at the top
        // of a history that has lost its oldest lines. The pointer,
        // AccessKit and `ui_geometry` lay both out with the same calls.
        let scrollback_text_cell = (
            self.overlay_text_cell_width(),
            self.overlay_text_line_height(),
        );
        let scrollback_hint = panes
            .iter()
            .any(|pane| pane.snap.display_offset > 0)
            .then(|| scrollback_pill_hint(&cfg.keybinds))
            .flatten();
        let scrollback_pills: Vec<(u64, ScrollbackPill)> = panes
            .iter()
            .filter_map(|pane| {
                let pill = scrollback_pill(
                    pane.terminal,
                    pane.snap.display_offset,
                    self.scale,
                    scrollback_text_cell,
                    cfg.scrollbar_width,
                    scrollback_hint.as_deref(),
                    &pane.tr,
                )?;
                Some((pane.id, pill))
            })
            .collect();
        let kept_history_labels: Vec<KeptHistoryLabel> = panes
            .iter()
            .filter_map(|pane| {
                kept_history_label(
                    pane.terminal,
                    pane.snap.history_view(),
                    self.scale,
                    scrollback_text_cell,
                    cfg.scrollbar_width,
                    &pane.tr,
                )
            })
            .collect();
        // The chip that says a pane is in vi mode, where it hides no text:
        // under the kept-history label, or above the jump button. Text and
        // the cursor are where this frame's bidi layouts (`build_pane`) drew
        // them.
        let empty_bidi = bidi_rows::PaneBidi::default();
        let vi_mode_chips: Vec<scrollback::ViModeChip> = panes
            .iter()
            .enumerate()
            .filter(|(_, pane)| pane.snap.vi_mode)
            .filter_map(|(index, pane)| {
                let bidi = self.pane_bidi.get(index).unwrap_or(&empty_bidi);
                let kept = kept_history_label(
                    pane.terminal,
                    pane.snap.history_view(),
                    self.scale,
                    scrollback_text_cell,
                    cfg.scrollbar_width,
                    &pane.tr,
                )
                .map(|label| label.rect);
                let jump = scrollback_pills
                    .iter()
                    .find(|(id, _)| *id == pane.id)
                    .map(|(_, pill)| pill.rect);
                let origin = pane_grid_origin(pane.terminal, (pad_x, pad_y));
                scrollback::vi_mode_chip(
                    pane.terminal,
                    self.scale,
                    scrollback_text_cell,
                    cfg.scrollbar_width,
                    kept,
                    jump,
                    |rect| {
                        scrollback::rect_covers_text(
                            pane.snap,
                            bidi,
                            origin,
                            (self.cell_w, self.cell_h),
                            rect,
                        )
                    },
                    &pane.tr,
                )
            })
            .collect();
        // One buffer per text, in paint order: each button's count and then
        // its key, then each label, then each vi-mode chip.
        let scrollback_texts: Vec<(&str, f32)> = scrollback_pills
            .iter()
            .flat_map(|(_, pill)| {
                std::iter::once((pill.label.as_str(), pill.rect.3)).chain(
                    pill.hint
                        .as_ref()
                        .map(|hint| (hint.text.as_str(), pill.rect.3)),
                )
            })
            .chain(
                kept_history_labels
                    .iter()
                    .map(|label| (label.label.as_str(), label.rect.3)),
            )
            .chain(
                vi_mode_chips
                    .iter()
                    .map(|chip| (chip.label.as_str(), chip.rect.3)),
            )
            .collect();
        while self.scrollback_buffers.len() < scrollback_texts.len() {
            self.scrollback_buffers
                .push(TextBuffer::new(&mut self.font_system, metrics));
            self.scrollback_shaped.push(None);
        }
        self.scrollback_buffers.truncate(scrollback_texts.len());
        self.scrollback_shaped.truncate(scrollback_texts.len());
        for ((buffer, shaped), (text, height)) in self
            .scrollback_buffers
            .iter_mut()
            .zip(&mut self.scrollback_shaped)
            .zip(&scrollback_texts)
        {
            buffer.set_metrics(metrics);
            buffer.set_size(None, Some(*height));
            // `Buffer::set_text` re-shapes unconditionally, so gate it on
            // text change: a chip shown while output streams costs nothing.
            if shaped.as_deref() != Some(*text) {
                buffer.set_text(
                    text,
                    &Attrs::new().family(Family::Name(&family)),
                    Shaping::Advanced,
                    None,
                );
                *shaped = Some((*text).to_owned());
            }
            buffer.shape_until_scroll(&mut self.font_system, false);
        }

        // Ghostty `resize-overlay` parity: shape the transient size chip's
        // text ("120×40"). Drawn later in the menu pass so it sits above pane
        // content; the equality gate means a live resize only re-shapes when
        // the GRID size actually changed.
        if let Some(label) = overlay.visible_resize_label() {
            // Metrics/size stay OUTSIDE the text gate: a DPI change can re-show
            // the chip with an UNCHANGED label, and gating them would leave the
            // glyphs shaped at the old monitor's scale. Both calls early-out
            // when unchanged, like the other chrome buffers.
            self.resize_overlay_buffer.set_metrics(metrics);
            // One line, never wrapped: a caption wider than the window at a
            // large font is drawn smaller instead (below).
            self.resize_overlay_buffer.set_size(None, Some(ch * 2.0));
            if self.resize_overlay_text != label {
                self.resize_overlay_buffer.set_text(
                    &label,
                    &Attrs::new().family(Family::Name(&family)),
                    Shaping::Advanced,
                    None,
                );
                self.resize_overlay_text = label;
            }
            self.resize_overlay_buffer
                .shape_until_scroll(&mut self.font_system, false);
            let width = self
                .resize_overlay_buffer
                .layout_runs()
                .map(|run| run.line_w)
                .fold(0.0_f32, f32::max);
            // The chip's padding inside, and as much again to the window edge.
            let room = (sw - 4.0 * RESIZE_CHIP_PAD).max(1.0);
            if width > room {
                let fit = room / width;
                self.resize_overlay_buffer
                    .set_metrics(glyphon::Metrics::new(
                        metrics.font_size * fit,
                        metrics.line_height * fit,
                    ));
                self.resize_overlay_buffer
                    .shape_until_scroll(&mut self.font_system, false);
            }
        }

        let tab_tooltip = tabbar.tooltip.as_ref().map(|text| {
            let anchor = tab_strip::tooltip_anchor(tabbar);
            // As many lines as fit beside the control it names; a longer
            // text ends in an ellipsis.
            let max_lines = tab_strip::tooltip_max_lines(anchor, (sw, sh), tab_ch, self.scale);
            let wrap_width = (sw - 16.0 * self.scale).max(1.0);
            self.tab_tooltip_buffer.set_metrics(tab_metrics);
            self.tab_tooltip_buffer.set_size(Some(wrap_width), None);
            let fit = (
                max_lines,
                wrap_width.to_bits(),
                tab_metrics.font_size.to_bits(),
            );
            if self.tab_tooltip_text != *text
                || self.tab_tooltip_suffix != tabbar.tooltip_suffix
                || self.tab_tooltip_fit != fit
            {
                tab_strip::shape_tooltip(
                    &mut self.font_system,
                    &mut self.tab_tooltip_buffer,
                    text,
                    tabbar.tooltip_suffix.as_deref(),
                    &Attrs::new().family(Family::Name(&family)),
                    self.emoji_family,
                    max_lines,
                );
                self.tab_tooltip_text.clone_from(text);
                self.tab_tooltip_suffix.clone_from(&tabbar.tooltip_suffix);
                self.tab_tooltip_fit = fit;
            }
            self.tab_tooltip_buffer
                .shape_until_scroll(&mut self.font_system, false);
            let width = self
                .tab_tooltip_buffer
                .layout_runs()
                .map(|r| r.line_w)
                .fold(0.0, f32::max);
            let lines = self.tab_tooltip_buffer.layout_runs().count().max(1) as f32;
            tab_strip::tooltip_rect(anchor, (sw, sh), (width, tab_ch * lines), self.scale)
        });
        let toast_count = usize::from(overlay.update_toast.is_some()) + overlay.notices.len();
        while self.update_toast_buffers.len() < toast_count * 3 {
            self.update_toast_buffers
                .push(TextBuffer::new(&mut self.font_system, metrics));
            self.update_toast_text.push(String::new());
        }
        self.update_toast_buffers.truncate(toast_count * 3);
        self.update_toast_text.truncate(toast_count * 3);
        for (notice_index, toast) in overlay
            .update_toast
            .iter()
            .chain(&overlay.notices)
            .enumerate()
        {
            let texts = [&toast.message, &toast.details, &toast.close];
            let rects = [
                toast.geometry.message,
                toast.geometry.details,
                toast.geometry.close,
            ];
            let text_cell_width = self.overlay_text_cell_width();
            for (i, (text, rect)) in texts.into_iter().zip(rects).enumerate() {
                let slot = notice_index * 3 + i;
                let buffer = &mut self.update_toast_buffers[slot];
                buffer.set_metrics(metrics);
                buffer.set_size(Some(rect.2), Some(rect.3));
                let (displayed, wrap) = toast_buffer_text(text, rect.2, text_cell_width, i == 0);
                buffer.set_wrap(wrap);
                if self.update_toast_text[slot] != displayed {
                    buffer.set_text(
                        &displayed,
                        &Attrs::new().family(Family::Name(&family)),
                        Shaping::Advanced,
                        None,
                    );
                    self.update_toast_text[slot] = displayed.into_owned();
                }
                buffer.shape_until_scroll(&mut self.font_system, false);
            }
        }

        // Context-menu row labels (one buffer per row, separators skipped)
        // + right-aligned shortcut hints (dropdown-parity).
        {
            let row_count: usize = overlay
                .context_menu_parents
                .iter()
                .chain(overlay.context_menu.iter())
                .map(ContextMenu::text_buffer_count)
                .sum();
            while self.context_menu_buffers.len() < row_count {
                let b = TextBuffer::new(&mut self.font_system, metrics);
                self.context_menu_buffers.push(b);
            }
            // The label cache lives and dies with `context_menu_buffers` but
            // grows off ITS OWN length (like `tab_texts`/`tab_buffers`), not the
            // buffer pool's. The font-family invalidation above clears only the
            // `_texts` caches, not the heavier buffer pools, so the two could
            // otherwise reach different lengths and panic on indexing below.
            while self.context_menu_texts.len() < row_count {
                // Empty sentinel — same trick `hint_buffers`/`hint_texts` use —
                // so a fresh slot's first fill isn't skipped by the equality
                // gate below (unless the row's own label is also empty).
                self.context_menu_texts.push(String::new());
            }
            while self.context_menu_hint_buffers.len() < row_count {
                let b = TextBuffer::new(&mut self.font_system, metrics);
                self.context_menu_hint_buffers.push(b);
            }
            while self.context_menu_hint_texts.len() < row_count {
                self.context_menu_hint_texts.push(String::new());
            }
            while self.context_menu_description_buffers.len() < row_count {
                let b = TextBuffer::new(&mut self.font_system, metrics);
                self.context_menu_description_buffers.push(b);
            }
            while self.context_menu_description_texts.len() < row_count {
                self.context_menu_description_texts.push(String::new());
            }
            // Shrink to the current row count so a small menu after a large
            // one (common with dynamic Lua menus) doesn't keep the peak's worth
            // of shaped-glyph buffers.
            self.context_menu_buffers.truncate(row_count);
            self.context_menu_texts.truncate(row_count);
            self.context_menu_hint_buffers.truncate(row_count);
            self.context_menu_hint_texts.truncate(row_count);
            self.context_menu_description_buffers.truncate(row_count);
            self.context_menu_description_texts.truncate(row_count);
            let mut row_base = 0;
            // Every level fades with the menu, matched characters included.
            let match_alpha = overlay.motion.menu.alpha();
            for menu in overlay
                .context_menu_parents
                .iter()
                .chain(overlay.context_menu.iter())
            {
                // The App's clamped width is authoritative when present; all
                // render passes share this helper so text, chrome, and hit testing
                // cannot drift by a fractional cell after ellipsis.
                let panel_w = context_menu_panel_width(menu, menu_cw);
                let accent = self.ui_accent(cfg, theme);
                let linear = self.config.format.is_srgb();
                self.context_menu_match_keys.resize(row_count, 0);
                // Row height matches a comfortable click target (~28-32 px
                // on default cell metrics).
                let row_h = menu::row_height(ch);
                for (index, row) in menu.rows.iter().enumerate() {
                    let i = row_base + index;
                    if row.separator {
                        continue;
                    }
                    let buf = &mut self.context_menu_buffers[i];
                    buf.set_metrics(metrics);
                    buf.set_size(Some(panel_w), Some(row_h));
                    // Re-shape only when the row's label actually changed. An open
                    // menu's rows are byte-stable, so blink/hover-driven redraws
                    // need no reshape.
                    let matched_color = overlays::menu_match_color(
                        overlays::menu_row_selected(menu, index),
                        theme,
                        accent,
                        &mut self.chrome_colors,
                        linear,
                    );
                    let match_key = overlays::menu_match_key(row, matched_color, match_alpha);
                    if self.context_menu_texts[i] != row.label
                        || self.context_menu_match_keys[i] != match_key
                    {
                        let base = Attrs::new().family(Family::Name(&family));
                        if row.matched_chars.is_none() {
                            buf.set_text(&row.label, &base, Shaping::Advanced, None);
                        } else {
                            let spans = overlays::menu_label_spans(row);
                            buf.set_rich_text(
                                spans.iter().map(|(text, matched)| {
                                    (
                                        *text,
                                        if *matched {
                                            overlays::menu_match_attrs(
                                                &base,
                                                matched_color,
                                                match_alpha,
                                            )
                                        } else {
                                            base.clone()
                                        },
                                    )
                                }),
                                &base,
                                Shaping::Advanced,
                                None,
                            );
                        }
                        self.context_menu_match_keys[i] = match_key;
                        self.context_menu_texts[i].clone_from(&row.label);
                    }
                    buf.shape_until_scroll(&mut self.font_system, false);
                    if !row.hint.is_empty() {
                        let hb = &mut self.context_menu_hint_buffers[i];
                        hb.set_metrics(metrics);
                        hb.set_size(Some(panel_w), Some(row_h));
                        if self.context_menu_hint_texts[i] != row.hint {
                            hb.set_text(
                                &row.hint,
                                &Attrs::new().family(Family::Name(&family)),
                                Shaping::Advanced,
                                None,
                            );
                            self.context_menu_hint_texts[i].clone_from(&row.hint);
                        }
                        hb.shape_until_scroll(&mut self.font_system, false);
                    }
                    if !row.description.is_empty() {
                        let db = &mut self.context_menu_description_buffers[i];
                        db.set_metrics(metrics);
                        db.set_size(Some(panel_w), Some(row_h));
                        if self.context_menu_description_texts[i] != row.description {
                            db.set_text(
                                &row.description,
                                &Attrs::new().family(Family::Name(&family)),
                                Shaping::Advanced,
                                None,
                            );
                            self.context_menu_description_texts[i].clone_from(&row.description);
                        }
                        db.shape_until_scroll(&mut self.font_system, false);
                    }
                }
                if let Some(status) = &menu.status {
                    let band = menu.status_rect().expect("status band");
                    for (index, line) in status.lines.iter().enumerate() {
                        let i = row_base + menu.rows.len() + index;
                        let slot = status.line_rect(band, index);
                        let buffer = &mut self.context_menu_buffers[i];
                        buffer.set_metrics(metrics);
                        buffer.set_size(Some(slot.2), Some(slot.3));
                        buffer.set_wrap(Wrap::None);
                        if self.context_menu_texts[i] != *line
                            || self.context_menu_match_keys[i] != 0
                        {
                            buffer.set_text(
                                line,
                                &Attrs::new().family(Family::Name(&family)),
                                Shaping::Advanced,
                                None,
                            );
                            self.context_menu_texts[i].clone_from(line);
                        }
                        // A slot can alternate between a matched row and status.
                        self.context_menu_match_keys[i] = 0;
                        buffer.shape_until_scroll(&mut self.font_system, false);
                    }
                }
                row_base += menu.text_buffer_count();
            }
        }

        // The theme picker's footer: one buffer per line, its runs in their
        // own colours. A line is reshaped when its words or colours change,
        // which a new selection does by changing the sample theme.
        {
            let lines = overlay
                .context_menu
                .as_ref()
                .and_then(|menu| {
                    Some((
                        menu.picker_footer.as_ref()?,
                        menu.picker_footer_layout(&overlay.tr, (menu_cw, ch))?,
                    ))
                })
                .map(|(footer, layout)| {
                    layout
                        .lines
                        .into_iter()
                        .map(|line| {
                            let runs: Vec<(String, Rgb)> = line
                                .runs
                                .into_iter()
                                .map(|run| {
                                    let ink = theme_picker::footer_ink(
                                        run.ink,
                                        footer,
                                        theme,
                                        &mut self.chrome_colors,
                                        &mut self.minimum_contrast_cache,
                                    );
                                    (run.text, ink)
                                })
                                .collect();
                            (line.bounds, runs)
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            while self.theme_footer_buffers.len() < lines.len() {
                self.theme_footer_buffers
                    .push(TextBuffer::new(&mut self.font_system, metrics));
            }
            self.theme_footer_buffers.truncate(lines.len());
            self.theme_footer_keys.resize(lines.len(), 0);
            // Every run has a colour of its own, so each fades with the
            // picker; an opaque alpha keys as a footer that never faded.
            let alpha = overlay.motion.menu.alpha();
            for (i, (bounds, runs)) in lines.iter().enumerate() {
                use std::hash::{Hash, Hasher};
                let mut hash = std::hash::DefaultHasher::new();
                for (text, ink) in runs {
                    text.hash(&mut hash);
                    (ink.r, ink.g, ink.b).hash(&mut hash);
                }
                if alpha < u8::MAX {
                    alpha.hash(&mut hash);
                }
                metrics.font_size.to_bits().hash(&mut hash);
                metrics.line_height.to_bits().hash(&mut hash);
                bounds.2.to_bits().hash(&mut hash);
                family.hash(&mut hash);
                let key = hash.finish();
                let buf = &mut self.theme_footer_buffers[i];
                if self.theme_footer_keys[i] != key {
                    buf.set_metrics(metrics);
                    buf.set_size(Some(bounds.2.max(1.0)), Some(ch * 2.0));
                    let base = Attrs::new().family(Family::Name(&family));
                    buf.set_rich_text(
                        runs.iter().map(|(text, ink)| {
                            (text.as_str(), base.clone().color(run_color(*ink, alpha)))
                        }),
                        &base,
                        Shaping::Advanced,
                        None,
                    );
                    self.theme_footer_keys[i] = key;
                }
                buf.shape_until_scroll(&mut self.font_system, false);
            }
            self.theme_footer_key = {
                use std::hash::{Hash, Hasher};
                let mut hash = std::hash::DefaultHasher::new();
                self.theme_footer_keys.hash(&mut hash);
                hash.finish()
            };
        }

        // Shape the same clipped slots used by painting and pointer input.
        if let Some(set) = &overlay.settings {
            let layout = settings_layout(
                set,
                (cw, self.overlay_text_line_height()),
                (sw, sh),
                self.overlay_text_cell_width(),
                self.scale,
            );
            let lines = settings_text_items(set, &layout, self.overlay_text_cell_width());
            while self.settings_buffers.len() < lines.len() {
                self.settings_buffers
                    .push(TextBuffer::new(&mut self.font_system, metrics));
            }
            self.settings_texts.resize(lines.len(), 0);
            self.settings_buffers.truncate(lines.len());
            let accent = self.ui_accent(cfg, theme);
            let palette = settings::settings_colors(
                theme,
                accent,
                self.config.format.is_srgb(),
                &mut self.chrome_colors,
            );
            for (i, item) in lines.iter().enumerate() {
                let style = settings::SettingsTextStyle {
                    metrics,
                    family: &family,
                    color: if item.runs.is_empty() {
                        settings::settings_text_color(
                            set,
                            item.kind,
                            &palette,
                            theme,
                            &mut self.chrome_colors,
                        )
                    } else {
                        self.chrome_colors.text(theme.foreground, theme.background)
                    },
                    description: palette.description,
                    alpha: overlay.motion.settings.alpha(),
                };
                settings::shape_settings_text(
                    &mut self.font_system,
                    &mut self.settings_buffers[i],
                    &mut self.settings_texts[i],
                    item,
                    &style,
                );
            }
        }

        if let Some(completion) = &overlay.completion
            && let Some(geometry) = completion_panel_geometry(completion, (cw, ch))
                .map(|geometry| geometry.with_text_cell_width(cw, self.overlay_text_cell_width()))
        {
            let text_cw = self.overlay_text_cell_width();
            let accent = self.ui_accent(cfg, theme);
            let palette = self.chrome_colors.completion(theme, accent);
            let count = geometry.rows;
            while self.completion_buffers.len() < count {
                let mut buffer = TextBuffer::new(&mut self.font_system, metrics);
                buffer.set_wrap(Wrap::None);
                self.completion_buffers.push(buffer);
            }
            while self.completion_texts.len() < count {
                self.completion_texts.push(String::new());
            }
            while self.completion_spans.len() < count {
                self.completion_spans.push(None);
            }
            while self.completion_selected.len() < count {
                self.completion_selected.push(false);
            }
            while self.completion_emphasis_colors.len() < count {
                self.completion_emphasis_colors.push(Rgb::new(0, 0, 0));
            }
            while self.completion_description_buffers.len() < count {
                let mut buffer = TextBuffer::new(&mut self.font_system, metrics);
                buffer.set_wrap(Wrap::None);
                self.completion_description_buffers.push(buffer);
            }
            while self.completion_description_texts.len() < count {
                self.completion_description_texts.push(String::new());
            }
            self.completion_buffers.truncate(count);
            self.completion_texts.truncate(count);
            self.completion_spans.truncate(count);
            self.completion_selected.truncate(count);
            self.completion_emphasis_colors.truncate(count);
            self.completion_description_buffers.truncate(count);
            self.completion_description_texts.truncate(count);

            let count_source = completion_header_count(completion);
            let (header_columns, count_columns) =
                completion_header_columns(&geometry, &count_source);
            let header_line =
                fit_single_line_label(&completion_header_label(completion), header_columns);
            let count_line = fit_single_line_label(&count_source, count_columns);
            self.completion_header_buffer.set_metrics(metrics);
            self.completion_header_buffer.set_size(
                Some((header_columns as f32 * text_cw).max(1.0)),
                Some(geometry.header.3),
            );
            if self.completion_header_text != header_line {
                self.completion_header_buffer.set_text(
                    &header_line,
                    &Attrs::new().family(Family::Name(&family)),
                    Shaping::Advanced,
                    None,
                );
                self.completion_header_text = header_line;
            }
            self.completion_header_buffer
                .shape_until_scroll(&mut self.font_system, false);
            self.completion_count_buffer.set_metrics(metrics);
            self.completion_count_buffer.set_size(
                Some((count_columns as f32 * text_cw).max(1.0)),
                Some(geometry.header.3),
            );
            if self.completion_count_text != count_line {
                self.completion_count_buffer.set_text(
                    &count_line,
                    &Attrs::new().family(Family::Name(&family)),
                    Shaping::Advanced,
                    None,
                );
                self.completion_count_text = count_line;
            }
            self.completion_count_buffer
                .shape_until_scroll(&mut self.font_system, false);

            for line_index in 0..count {
                let candidate_index = geometry.first + line_index;
                let candidate = &completion.candidates[candidate_index];
                let selected = completion.selected == Some(candidate_index);
                // Completion labels are dominated by paths, whose tail is the
                // discriminating part; keep both ends.
                let line = middle_ellipsis(&candidate.label, geometry.label_columns);
                let span = completion
                    .token
                    .as_deref()
                    .and_then(|token| completion_match_span(&line, token));
                let emphasis_color = if selected {
                    palette.selected_emphasis
                } else {
                    palette.emphasis
                };
                let buffer = &mut self.completion_buffers[line_index];
                buffer.set_metrics(metrics);
                buffer.set_size(Some(geometry.label_w), Some(geometry.row_h));
                if self.completion_texts[line_index] != line
                    || self.completion_spans[line_index] != span
                    || self.completion_selected[line_index] != selected
                    || (span.is_some()
                        && self.completion_emphasis_colors[line_index] != emphasis_color)
                {
                    let base = Attrs::new().family(Family::Name(&family));
                    match span {
                        // Only the matched run carries an explicit color. The
                        // text around it keeps the text area's default, so the
                        // selected/unselected label color stays in one place.
                        Some((start, end)) => {
                            let emphasis = base.clone().color(gc(emphasis_color));
                            buffer.set_rich_text(
                                [
                                    (&line[..start], base.clone()),
                                    (&line[start..end], emphasis),
                                    (&line[end..], base.clone()),
                                ],
                                &base,
                                Shaping::Advanced,
                                None,
                            );
                        }
                        None => buffer.set_text(&line, &base, Shaping::Advanced, None),
                    }
                    self.completion_texts[line_index] = line;
                    self.completion_spans[line_index] = span;
                    self.completion_selected[line_index] = selected;
                    self.completion_emphasis_colors[line_index] = emphasis_color;
                }
                buffer.shape_until_scroll(&mut self.font_system, false);

                let description =
                    fit_single_line_label(&candidate.description, geometry.description_columns);
                let buffer = &mut self.completion_description_buffers[line_index];
                buffer.set_metrics(metrics);
                buffer.set_size(Some(geometry.description_w.max(1.0)), Some(geometry.row_h));
                if self.completion_description_texts[line_index] != description {
                    buffer.set_text(
                        &description,
                        &Attrs::new().family(Family::Name(&family)),
                        Shaping::Advanced,
                        None,
                    );
                    self.completion_description_texts[line_index] = description;
                }
                buffer.shape_until_scroll(&mut self.font_system, false);
            }
        }

        let notifications = notification_geometry_with_notices_scaled(
            overlay.update_toast.as_ref().map(|toast| toast.geometry),
            &overlay.notices,
            overlay.media_paste_receipt.as_ref(),
            overlay.completion.as_ref(),
            (cw, ch),
            self.overlay_text_cell_width(),
            self.overlay_text_line_height(),
            self.scale,
        );
        if overlay.confirm_dialog.is_none()
            && let Some(receipt) = &overlay.media_paste_receipt
            && let Some(geometry) = notifications.receipt
        {
            let (title, detail) =
                media_paste_receipt_text(receipt, &geometry, self.overlay_text_cell_width());
            self.media_receipt_title_buffer.set_metrics(metrics);
            self.media_receipt_title_buffer
                .set_size(Some(geometry.title_rect.2), Some(geometry.title_rect.3));
            if self.media_receipt_title_text != title {
                self.media_receipt_title_buffer.set_text(
                    &title,
                    &Attrs::new()
                        .family(Family::Name(&family))
                        .weight(Weight::BOLD),
                    Shaping::Advanced,
                    None,
                );
                self.media_receipt_title_text = title;
            }
            self.media_receipt_title_buffer
                .shape_until_scroll(&mut self.font_system, false);

            self.media_receipt_dismiss_buffer.set_metrics(metrics);
            self.media_receipt_dismiss_buffer
                .set_size(Some(geometry.dismiss_rect.2), Some(geometry.dismiss_rect.3));
            self.media_receipt_dismiss_buffer
                .shape_until_scroll(&mut self.font_system, false);

            if let Some(detail_rect) = geometry.detail_rect {
                self.media_receipt_detail_buffer.set_metrics(metrics);
                self.media_receipt_detail_buffer
                    .set_size(Some(detail_rect.2), Some(detail_rect.3));
                if self.media_receipt_detail_text != detail {
                    self.media_receipt_detail_buffer.set_text(
                        &detail,
                        &Attrs::new().family(Family::Name(&family)),
                        Shaping::Advanced,
                        None,
                    );
                    self.media_receipt_detail_text = detail;
                }
                self.media_receipt_detail_buffer
                    .shape_until_scroll(&mut self.font_system, false);
            } else {
                self.media_receipt_detail_text.clear();
            }
        } else {
            self.media_receipt_title_text.clear();
            self.media_receipt_detail_text.clear();
        }

        // Each shown lane's text, kept by pane; a lane gone takes its text.
        self.lane_texts
            .retain(|pane, _| overlay.media_lanes.iter().any(|lane| lane.pane == *pane));
        for lane in &overlay.media_lanes {
            let Some(geometry) = media_lane_geometry_scaled(
                lane,
                (cw, ch),
                (self.overlay_text_cell_width(), self.metrics.line_height),
                self.scale,
            ) else {
                continue;
            };
            let glyph_width = self.overlay_text_cell_width();
            let font_system = &mut self.font_system;
            self.lane_texts
                .entry(lane.pane)
                .or_insert_with(|| media_lane::LaneText::new(font_system, metrics))
                .shape(font_system, metrics, &family, lane, &geometry, glyph_width);
        }

        self.pane_status_buffers
            .truncate(overlay.pane_statuses.len());
        self.pane_status_shaped
            .truncate(overlay.pane_statuses.len());
        while self.pane_status_buffers.len() < overlay.pane_statuses.len() {
            self.pane_status_buffers
                .push(TextBuffer::new(&mut self.font_system, metrics));
            self.pane_status_shaped.push(None);
        }
        for ((status, buffer), shaped) in overlay
            .pane_statuses
            .iter()
            .zip(&mut self.pane_status_buffers)
            .zip(&mut self.pane_status_shaped)
        {
            buffer.set_metrics(metrics);
            buffer.set_size(Some((status.rect.2 - 12.0).max(0.0)), Some(status.rect.3));
            buffer.set_wrap(Wrap::None);
            // Gated like the scrollback chips: a link status shown while
            // output streams or the cursor blinks is not reshaped.
            if shaped.as_deref() != Some(status.text.as_str()) {
                buffer.set_text(
                    &status.text,
                    &Attrs::new().family(Family::Name(&family)),
                    Shaping::Advanced,
                    None,
                );
                *shaped = Some(status.text.clone());
            }
            buffer.shape_until_scroll(&mut self.font_system, false);
            menu_q.insert(
                0,
                rect(
                    status.rect.0,
                    status.rect.1,
                    status.rect.2,
                    status.rect.3,
                    theme.background,
                    1.0,
                ),
            );
        }

        // Quick-select hint label glyphs (one buffer per label).
        if !overlay.hint_labels.is_empty() {
            while self.hint_buffers.len() < overlay.hint_labels.len() {
                let b = TextBuffer::new(&mut self.font_system, metrics);
                self.hint_buffers.push(b);
                // A fresh buffer holds no shaped text; the empty sentinel
                // keeps the equality gate below from skipping its first fill.
                self.hint_texts.push(String::new());
            }
            // Quick-select labels every visible link, so
            // densities swing widely (50 → 5 → 100); shrink the pool to the
            // current label count instead of pinning it at the peak.
            self.hint_buffers.truncate(overlay.hint_labels.len());
            self.hint_texts.truncate(overlay.hint_labels.len());
            let text_cw = self.overlay_text_cell_width();
            for (i, hint) in overlay.hint_labels.iter().enumerate() {
                let n = hint.label.chars().count().max(1) as f32;
                let buf = &mut self.hint_buffers[i];
                // Metrics/size stay outside the text gate (same DPI-change
                // hazard as the resize chip above); both early-out when
                // unchanged. The gate spares a ~100-label reshape on every
                // blink-driven redraw while the overlay is open. The label
                // keeps its natural advance on narrowed cells and never wraps
                // below its chip.
                buf.set_metrics(metrics);
                buf.set_size(Some(n * text_cw + 2.0), Some(ch));
                buf.set_wrap(Wrap::None);
                if self.hint_texts[i] != hint.label {
                    buf.set_text(
                        &hint.label,
                        &Attrs::new().family(Family::Name(&family)),
                        Shaping::Advanced,
                        None,
                    );
                    self.hint_texts[i].clone_from(&hint.label);
                }
                buf.shape_until_scroll(&mut self.font_system, false);
            }
        }
        if let Some(preedit) = &overlay.ime_preedit {
            self.ime_buffer.set_metrics(metrics);
            self.ime_buffer.set_size(None, Some(ch));
            if self.ime_text != preedit.text {
                self.ime_buffer.set_text(
                    &preedit.text,
                    &Attrs::new().family(Family::Name(&family)),
                    Shaping::Advanced,
                    None,
                );
                self.ime_text.clone_from(&preedit.text);
            }
            self.ime_buffer
                .shape_until_scroll(&mut self.font_system, false);
        } else {
            self.ime_text.clear();
        }
        let focus_pane = panes.iter().find(|p| p.focused);
        let focus_origin = focus_pane.map(|p| p.terminal);
        let ime_geometry = focus_pane
            .zip(overlay.ime_preedit.as_ref())
            .map(|(pane, preedit)| {
                let pane_bg = color::pane_background(theme, &pane.snap.colors);
                let (ime_fill, ime_ink) = self.chrome_colors.selection(theme, pane_bg);
                let shaped_width = self
                    .ime_buffer
                    .layout_runs()
                    .map(|run| run.line_w)
                    .fold(0.0_f32, f32::max);
                let rect = ime_preedit_rect(
                    preedit,
                    pane_grid_origin(pane.terminal, (pad_x, pad_y)),
                    (cw, ch),
                    (shaped_width, metrics.line_height),
                );
                let bounds = push_ime_preedit_quads(
                    &mut ime_q,
                    rect,
                    pane.terminal,
                    ime_fill,
                    cfg.search_background.unwrap_or(theme.palette[3]),
                );
                (rect, bounds, ime_ink)
            });

        // Assemble text areas (panes + tab bar + search).
        self.viewport.update(
            self.device.handle(),
            Resolution {
                width: self.config.width,
                height: self.config.height,
            },
        );
        // Theme foreground — used by tab bar text and other chrome below
        // (where there's no specific pane to take an OSC 10 override from).
        let fg = theme.foreground;
        let text_layout_key =
            text_layout_damage_key(panes, cfg, (sw, sh), (cw, ch), pane_titlebar_h);
        let text_layout_changed = self.last_text_layout_key != Some(text_layout_key);
        self.last_text_layout_key = Some(text_layout_key);
        let builtin_cursor = self
            .pending_cursor_glyph
            .as_ref()
            .and_then(|cursor| cursor.builtin);
        // A mapped instance buffer becomes writable again only through a poll
        // (or a submit) after the frames that drew from it have finished.
        if let Some(gpu) = self.device.gpu().filter(|gpu| gpu.mapped_uploads()) {
            let _ = gpu.device.poll(wgpu::PollType::Poll);
        }
        // Cell-locked pane text has its OWN damage gate. A cursor blink
        // can force `need_prepare` via `cursor_char_changed` for the separate
        // cursor glyph pass, but it must not clear/re-upload pane glyph
        // instances. Only pane text changes and layout/style damage refresh the
        // glyph pipeline. Legacy panes use it only while dimmed, preserving
        // their continuous layout. The same gate clears unused instances.
        let grid_upload_needed =
            self.grid_glyphs_dirty || any_pane_text_changed || text_layout_changed;
        if grid_upload_needed {
            let mut gi = std::mem::take(&mut self.glyph_instances);
            let mut gc = std::mem::take(&mut self.glyph_clips);
            gi.clear();
            gc.clear();
            self.emit_pane_glyphs(panes, cfg, &mut gi, &mut gc);
            self.grid_glyphs_dirty =
                !self
                    .glyph_pipeline
                    .upload(self.device.handle(), [sw, sh], &gi);
            self.glyph_instances = gi;
            self.glyph_clips = gc;
        }
        let mut areas: Vec<TextArea> = Vec::with_capacity(panes.len() + 2);
        // Menu text lives in its own areas vec, prepared by a dedicated
        // `menu_text_renderer.prepare(...)` after the main
        // `text_renderer.prepare(...)`. In one shared pass the menu's bg /
        // shadow / border / highlight would cover its text; the split gives
        // the menu its own bg→border→highlight→text pipeline at the end of the
        // render pass.
        // Pre-size for the menu / settings-overlay rows it collects.
        let mut menu_areas: Vec<TextArea> = Vec::with_capacity(48);
        let mut ime_areas: Vec<TextArea> = Vec::with_capacity(1);
        let mut toast_surfaces = Vec::new();
        for (notice_index, toast) in overlay
            .update_toast
            .iter()
            .chain(&overlay.notices)
            .enumerate()
        {
            let geometry = toast.control_geometry();
            let text_line_height = self.overlay_text_line_height();
            let alpha = toast.opacity.clamp(0.0, 1.0);
            let accent = self.ui_accent(cfg, theme);
            let palette = update_toast::palette(theme, accent, &mut self.chrome_colors);
            toast_surfaces.extend(update_toast::surfaces(toast, &palette));

            for (i, area) in [geometry.message, geometry.details, geometry.close]
                .into_iter()
                .enumerate()
            {
                let (ax, ay, aw, ah) = area;
                menu_areas.push(TextArea {
                    buffer: &self.update_toast_buffers[notice_index * 3 + i],
                    left: if i == 0 {
                        ax
                    } else {
                        let width = self.update_toast_buffers[notice_index * 3 + i]
                            .layout_runs()
                            .map(|run| run.line_w)
                            .fold(0.0, f32::max);
                        ax + (aw - width).max(0.0) * 0.5
                    },
                    top: if i == 0 {
                        ay + (ah
                            - self.update_toast_buffers[notice_index * 3 + i]
                                .layout_runs()
                                .count()
                                .max(1) as f32
                                * text_line_height)
                            .max(0.0)
                            * 0.5
                    } else {
                        ay + (ah - text_line_height).max(0.0) * 0.5
                    },
                    scale: 1.0,
                    bounds: TextBounds {
                        left: ax.ceil() as i32,
                        top: ay.ceil() as i32,
                        right: (ax + aw).floor() as i32,
                        bottom: (ay + ah).floor() as i32,
                    },
                    default_color: {
                        let ink = palette.text_for(i, toast.hovered, toast.pressed);
                        GColor::rgba(ink.r, ink.g, ink.b, (alpha * 255.0).round() as u8)
                    },
                    custom_glyphs: &[],
                });
            }
        }
        if !scrollback_texts.is_empty() {
            // The button is opaque; its edge meets the terminal, which shows
            // the desktop through a translucent window.
            let terminal = color::Backing::translucent(
                theme.background,
                composed_bg_alpha(cfg),
                color::PLATFORM_BACKDROP_LIFT,
            );
            let pill_colors =
                self.chrome_colors
                    .scrollback_pill(theme, self.config.format.is_srgb(), terminal);
            let mut buffers = self.scrollback_buffers.iter();
            let mut text = |origin: (f32, f32), (x, y, w, h): Rect4, ink: Rgb| {
                if let Some(buffer) = buffers.next() {
                    menu_areas.push(TextArea {
                        buffer,
                        left: origin.0,
                        top: origin.1,
                        scale: 1.0,
                        bounds: TextBounds {
                            left: x as i32,
                            top: y as i32,
                            right: (x + w) as i32,
                            bottom: (y + h) as i32,
                        },
                        default_color: GColor::rgb(ink.r, ink.g, ink.b),
                        custom_glyphs: &[],
                    });
                }
            };
            for (pane, pill) in &scrollback_pills {
                let surface = pill_colors.surface(ScrollbackPillState::of(
                    *pane,
                    overlay.scrollback_pill_hovered,
                    overlay.scrollback_pill_pressed,
                ));
                scrollback::scrollback_pill_quads(&mut menu_q, pill, surface, self.scale);
                text(pill.text_origin, pill.rect, surface.ink);
                if let Some(hint) = &pill.hint {
                    text(hint.text_origin, pill.rect, surface.ink);
                }
            }
            for label in &kept_history_labels {
                let rest = pill_colors.rest;
                scrollback::kept_history_label_quads(&mut menu_q, label, rest.fill);
                text(label.text_origin, label.rect, rest.ink);
            }
            for chip in &vi_mode_chips {
                let rest = pill_colors.rest;
                scrollback::vi_mode_chip_quads(&mut menu_q, chip, rest.fill);
                text(chip.text_origin, chip.rect, rest.ink);
            }
        }
        if let Some(bounds) = tab_tooltip {
            let fill = theme.background;
            let edge = chrome::tab_detail(fill, theme.foreground, false);
            tab_strip::rounded_fill(
                &mut menu_q,
                bounds,
                5.0 * self.scale,
                (true, true),
                (edge, 1.0),
                None,
            );
            let (x, y, w, h) = bounds;
            tab_strip::rounded_fill(
                &mut menu_q,
                (x + 1.0, y + 1.0, w - 2.0, h - 2.0),
                4.0 * self.scale,
                (true, true),
                (fill, 1.0),
                None,
            );
            let ink = self.chrome_colors.text(theme.foreground, fill);
            menu_areas.push(TextArea {
                buffer: &self.tab_tooltip_buffer,
                left: x + 8.0 * self.scale,
                top: y + 4.0 * self.scale,
                scale: 1.0,
                bounds: text_bounds_for_rect(bounds),
                default_color: gc(ink),
                custom_glyphs: &[],
            });
        }
        // Ghostty parity: the transient resize chip, centered and drawn in the
        // menu pass (last) so it reads over any pane content.
        if overlay.visible_resize_overlay().is_some() {
            // Sized from the text shaped above, which may be a translated
            // font-size caption rather than `cols×rows`.
            let label_w = self
                .resize_overlay_buffer
                .layout_runs()
                .map(|run| run.line_w)
                .fold(0.0_f32, f32::max)
                .max(cw);
            let pad = RESIZE_CHIP_PAD;
            let chip_w = (label_w.ceil() + pad * 2.0).min(sw);
            // A caption drawn smaller to fit gets a chip as much shorter.
            let fit = (self.resize_overlay_buffer.metrics().font_size / metrics.font_size).min(1.0);
            let chip_h = ch * fit + pad;
            let cx = (sw - chip_w) / 2.0;
            let cy = (sh - chip_h) / 2.0;
            let acc = self.ui_accent(cfg, theme);
            let ink = push_resize_overlay_chrome(
                &mut menu_q,
                (cx, cy, chip_w, chip_h),
                theme,
                acc,
                &mut self.chrome_colors,
            );
            menu_areas.push(TextArea {
                buffer: &self.resize_overlay_buffer,
                left: cx + pad,
                top: cy + pad / 2.0,
                scale: 1.0,
                bounds: TextBounds {
                    left: cx as i32,
                    top: cy as i32,
                    right: (cx + chip_w) as i32,
                    bottom: (cy + chip_h) as i32,
                },
                default_color: gc(ink),
                custom_glyphs: &[],
            });
        }
        let mut receipt_surfaces: Vec<rounded_surface::RoundedSurface> = Vec::new();
        if overlay.confirm_dialog.is_none()
            && let Some(receipt) = &overlay.media_paste_receipt
            && let Some(geometry) = notifications.receipt
        {
            let rgba = |c: Rgb, a: f32| {
                [
                    c.r as f32 / 255.0,
                    c.g as f32 / 255.0,
                    c.b as f32 / 255.0,
                    a,
                ]
            };
            let accent = self.ui_accent(cfg, theme);
            let palette = self.chrome_colors.completion(theme, accent);
            let (x, y, width, height) = geometry.rect;
            let border_w = (1.0 * self.scale).round().max(1.0);
            let radius = (8.0 * self.scale).min(width * 0.5).min(height * 0.5);
            for &(spread, drop, alpha) in overlays::MENU_SHADOW_LAYERS.iter().rev() {
                let (spread, drop) = (spread * self.scale, drop * self.scale);
                receipt_surfaces.push(rounded_surface::RoundedSurface {
                    pos: [x - spread, y - spread + drop],
                    size: [width + 2.0 * spread, height + 2.0 * spread],
                    fill: rgba(Rgb::new(0, 0, 0), alpha),
                    stroke: [0.0; 4],
                    params: [radius + spread, 0.0, 0.0, 0.0],
                });
            }
            // The receipt is also captured as a standalone review artifact.
            // Keep its surface opaque so terminal text beneath the card cannot
            // bleed into that crop.
            receipt_surfaces.push(rounded_surface::RoundedSurface {
                pos: [x, y],
                size: [width, height],
                fill: rgba(palette.panel_bg, 1.0),
                stroke: rgba(palette.border, 1.0),
                params: [radius, border_w, 0.0, 0.0],
            });
            let rail_color = if receipt.remote {
                palette.warning
            } else {
                palette.emphasis
            };
            let rail_w = (3.0 * self.scale).round().max(2.0);
            let rail_inset = (radius * 0.5).round().max(border_w);
            menu_q.push(rect(
                x + border_w,
                y + rail_inset,
                rail_w,
                (height - 2.0 * rail_inset).max(0.0),
                rail_color,
                1.0,
            ));

            let dismiss = geometry.dismiss_rect;
            let dismiss_bg = if receipt.dismiss_hovered {
                media_transport::hover_fill(palette.divider, palette.label)
            } else {
                palette.divider
            };
            let dismiss_radius = (4.0 * self.scale)
                .min(dismiss.2 * 0.45)
                .min(dismiss.3 * 0.45);
            receipt_surfaces.push(rounded_surface::RoundedSurface {
                pos: [dismiss.0, dismiss.1],
                size: [dismiss.2, dismiss.3],
                fill: rgba(dismiss_bg, 1.0),
                stroke: [0.0; 4],
                params: [dismiss_radius, 0.0, 0.0, 0.0],
            });

            if let Some(preview_rect) = geometry.preview_rect {
                // A quiet matte keeps transparent screenshots legible and
                // gives the generic video poster a deliberate frame.
                menu_q.push(rect(
                    preview_rect.0 - border_w,
                    preview_rect.1 - border_w,
                    preview_rect.2 + 2.0 * border_w,
                    preview_rect.3 + 2.0 * border_w,
                    theme.background,
                    1.0,
                ));
                if let Some(image) = receipt.image.as_ref() {
                    media_receipt_item = Some(imgpipe::ImageItem::placement(
                        [
                            preview_rect.0,
                            preview_rect.1,
                            preview_rect.2,
                            preview_rect.3,
                        ],
                        image.clone(),
                        None,
                        None,
                        [x, y, width, height],
                    ));
                }
                if matches!(receipt.kind, MediaPasteReceiptKind::Video { .. }) {
                    let badge = (36.0 * self.scale)
                        .min(preview_rect.2 * 0.48)
                        .min(preview_rect.3 * 0.68);
                    let badge_rect = (
                        preview_rect.0 + (preview_rect.2 - badge) * 0.5,
                        preview_rect.1 + (preview_rect.3 - badge) * 0.5,
                        badge,
                        badge,
                    );
                    let icon_side = badge * 0.56;
                    toast_surfaces.push(rounded_surface::RoundedSurface {
                        pos: [badge_rect.0, badge_rect.1],
                        size: [badge_rect.2, badge_rect.3],
                        fill: [0.0, 0.0, 0.0, 1.0],
                        stroke: [0.0, 0.0, 0.0, 1.0],
                        params: [badge * 0.5, 0.0, 4.0, card_scene::PLAY_SCRIM_ALPHA],
                    });
                    toast_surfaces.push(rounded_surface::RoundedSurface {
                        pos: [
                            badge_rect.0 + (badge - icon_side) * 0.5,
                            badge_rect.1 + (badge - icon_side) * 0.5,
                        ],
                        size: [icon_side, icon_side],
                        fill: [1.0, 1.0, 1.0, 1.0],
                        stroke: [1.0, 1.0, 1.0, 1.0],
                        params: [0.0, 0.0, 1.0, 0.0],
                    });
                }
            }

            let title = geometry.title_rect;
            menu_areas.push(TextArea {
                buffer: &self.media_receipt_title_buffer,
                left: title.0,
                top: title.1,
                scale: 1.0,
                bounds: text_bounds_for_rect(title),
                default_color: gc(palette.label),
                custom_glyphs: &[],
            });
            if let Some(detail) = geometry.detail_rect {
                menu_areas.push(TextArea {
                    buffer: &self.media_receipt_detail_buffer,
                    left: detail.0,
                    top: detail.1,
                    scale: 1.0,
                    bounds: text_bounds_for_rect(detail),
                    default_color: gc(palette.description),
                    custom_glyphs: &[],
                });
            }
            let dismiss_ink = self.chrome_colors.text(theme.foreground, dismiss_bg);
            menu_areas.push(TextArea {
                buffer: &self.media_receipt_dismiss_buffer,
                left: dismiss.0 + (dismiss.2 - self.overlay_text_cell_width()).max(0.0) * 0.5,
                top: dismiss.1 + (dismiss.3 - self.metrics.line_height).max(0.0) * 0.5,
                scale: 1.0,
                bounds: text_bounds_for_rect(dismiss),
                default_color: gc(dismiss_ink),
                custom_glyphs: &[],
            });
        }
        // The preview lanes: floating centered viewers paint as elevated rounded
        // modals with a full-window dim backdrop; pinned lanes fill their split
        // seamlessly with a divider along the shared seam. Drawn in their own
        // layer above the terminal and below every overlay, so a menu or dialog
        // covers a lane's text as well as its frame.
        let mut transport_surfaces: Vec<rounded_surface::RoundedSurface> = Vec::new();
        let mut lane_areas: Vec<TextArea> = Vec::with_capacity(overlay.media_lanes.len() * 8);
        let mut viewer_bg_surfaces: Vec<rounded_surface::RoundedSurface> = Vec::new();
        let mut viewer_q: Vec<QuadInstance> = Vec::new();
        let mut viewer_items: Vec<imgpipe::ImageItem> = Vec::new();
        let mut animation_slots = Vec::new();
        let mut viewer_transport_surfaces: Vec<rounded_surface::RoundedSurface> = Vec::new();
        let mut viewer_areas: Vec<TextArea> = Vec::new();
        // Inside the pane's focus border, as the terminal's backdrop is.
        let lane_border = if cfg.handle_size < 0 {
            1.0
        } else {
            cfg.handle_size as f32
        };
        let rgba = |c: Rgb, a: f32| {
            [
                c.r as f32 / 255.0,
                c.g as f32 / 255.0,
                c.b as f32 / 255.0,
                a,
            ]
        };
        for lane in &overlay.media_lanes {
            let accent = self.ui_accent(cfg, theme);
            let palette = self.chrome_colors.completion(theme, accent);
            let (x, y, width, height) = lane.rect;
            let border_w = (1.0 * self.scale).round().max(1.0);
            let is_centered_viewer = lane.pin_label.is_some();
            let is_fullscreen_viewer = is_centered_viewer
                && x <= 0.5
                && y <= 0.5
                && width >= sw - 0.5
                && height >= sh - 0.5;
            let (q_out, items_out, surfaces_out, areas_out) = if is_centered_viewer {
                (
                    &mut viewer_q,
                    &mut viewer_items,
                    &mut viewer_transport_surfaces,
                    &mut viewer_areas,
                )
            } else {
                (
                    &mut lane_q,
                    &mut lane_items,
                    &mut transport_surfaces,
                    &mut lane_areas,
                )
            };
            let viewer_bg_start = viewer_bg_surfaces.len();
            let mut viewer_bg_backdrop_end = viewer_bg_start;
            let q_start = q_out.len();
            let items_start = items_out.len();
            let transport_start = surfaces_out.len();
            let areas_start = areas_out.len();
            if is_centered_viewer {
                if !is_fullscreen_viewer {
                    // Full-window dim scrim sits behind the floating viewer's
                    // soft shadow and rounded corners so no corner gap bleeds.
                    viewer_bg_surfaces.push(rounded_surface::RoundedSurface {
                        pos: [0.0, 0.0],
                        size: [sw, sh],
                        fill: rgba(Rgb::new(0, 0, 0), 0.35),
                        stroke: [0.0; 4],
                        params: [0.0; 4],
                    });
                    viewer_bg_backdrop_end = viewer_bg_surfaces.len();
                    let radius = (overlays::MENU_PANEL_RADIUS * self.scale)
                        .min(width * 0.5)
                        .min(height * 0.5);
                    // One smooth falloff avoids rounding the faded shadow into the
                    // backdrop once per layer over the whole viewer.
                    let spread = 10.0 * self.scale;
                    viewer_bg_surfaces.push(rounded_surface::RoundedSurface {
                        pos: [x - spread, y - 4.0 * self.scale],
                        size: [width + 2.0 * spread, height + 2.0 * spread],
                        fill: rgba(Rgb::new(0, 0, 0), 0.23),
                        stroke: [0.0; 4],
                        params: [
                            radius + spread,
                            14.0 * self.scale,
                            rounded_surface::SHAPE_SHADOW,
                            0.0,
                        ],
                    });
                    viewer_bg_surfaces.push(rounded_surface::RoundedSurface {
                        pos: [x, y],
                        size: [width, height],
                        fill: rgba(palette.panel_bg, 1.0),
                        stroke: rgba(palette.border, 1.0),
                        params: [radius, border_w, 0.0, 0.0],
                    });
                } else {
                    q_out.push(rect(x, y, width, height, palette.panel_bg, 1.0));
                }
            } else {
                let inner = (
                    x + lane_border,
                    y + lane_border,
                    (width - 2.0 * lane_border).max(0.0),
                    (height - 2.0 * lane_border).max(0.0),
                );
                q_out.push(rect(
                    inner.0,
                    inner.1,
                    inner.2,
                    inner.3,
                    palette.panel_bg,
                    1.0,
                ));
                let seam_w = if lane.focused {
                    (2.0 * self.scale).round().max(1.0)
                } else {
                    border_w
                };
                let seam_color = if lane.focused {
                    palette.emphasis
                } else {
                    palette.border
                };
                match lane.edge {
                    Some(MediaLaneEdge::Left) => {
                        q_out.push(rect(inner.0, inner.1, seam_w, inner.3, seam_color, 1.0));
                    }
                    Some(MediaLaneEdge::Top) | None => {
                        q_out.push(rect(inner.0, inner.1, inner.2, seam_w, seam_color, 1.0));
                    }
                }
            }
            let Some(geometry) = media_lane_geometry_scaled(
                lane,
                (cw, ch),
                (self.overlay_text_cell_width(), self.metrics.line_height),
                self.scale,
            ) else {
                continue;
            };
            let transport_paint = media_transport::paint(
                lane,
                &geometry,
                palette,
                overlay.media_pointer,
                overlay.media_scrubbing,
                self.scale,
            );
            if let Some(paint) = transport_paint {
                surfaces_out.extend(paint.shapes);
            }
            // Each button's rounded pill chip, lit while the pointer is over a
            // button that would act, as the player's buttons are.
            let raw_hovered = overlay
                .media_pointer
                .and_then(|(px, py)| geometry.hit_test(px, py));
            let hovered =
                raw_hovered.filter(|hit| media_lane::media_lane_control_enabled(lane, *hit));
            for (button, hit) in geometry.chip_controls() {
                let Some(button) = button else {
                    continue;
                };
                if geometry
                    .transport
                    .is_some_and(|transport| button.1 >= transport.1)
                {
                    continue;
                }
                let fill = if hovered == Some(hit) {
                    media_transport::hover_fill(palette.divider, palette.label)
                } else {
                    palette.divider
                };
                let (cx, cy, cw_chip, ch_chip) = geometry.chip(button);
                if cw_chip > 0.0 && ch_chip > 0.0 {
                    let chip_radius = (3.0 * self.scale).min(cw_chip * 0.35).min(ch_chip * 0.35);
                    surfaces_out.push(rounded_surface::RoundedSurface {
                        pos: [cx, cy],
                        size: [cw_chip, ch_chip],
                        fill: rgba(fill, 1.0),
                        stroke: [0.0; 4],
                        params: [chip_radius, 0.0, 0.0, 0.0],
                    });
                    if hit == MediaLaneHit::Copy {
                        let ink = if hovered == Some(hit) {
                            palette.chip_hover_emphasis
                        } else {
                            palette.chip_emphasis
                        };
                        let size = (12.0 * self.scale).min(0.75 * cw_chip.min(ch_chip)).round();
                        let offset = (size * 0.25).round();
                        let left = (cx + (cw_chip - size) * 0.5).round();
                        let top = (cy + (ch_chip - size) * 0.5).round();
                        for pos in [[left + offset, top], [left, top + offset]] {
                            surfaces_out.push(rounded_surface::RoundedSurface {
                                pos,
                                size: [size - offset; 2],
                                fill: rgba(fill, 1.0),
                                stroke: rgba(ink, 1.0),
                                params: [size / 6.0, size / 9.0, 0.0, 0.0],
                            });
                        }
                    }
                }
            }
            // A muted video's sound button: draw the strike-through in the
            // surface layer AFTER the opaque rounded chip so it stays visible.
            if let (Some(MediaLaneSound::Muted), Some(button)) = (lane.sound, geometry.sound)
                && geometry
                    .transport
                    .is_none_or(|transport| button.1 < transport.1)
            {
                let thick = (1.5 * self.scale).round().max(1.0);
                let glyph = self.overlay_text_cell_width();
                let strike_color = if hovered == Some(MediaLaneHit::Sound) {
                    palette.chip_hover_muted
                } else {
                    palette.chip_muted
                };
                surfaces_out.push(rounded_surface::RoundedSurface {
                    pos: [
                        button.0 + ((button.2 - glyph) / 2.0).max(0.0).round(),
                        button.1 + ((button.3 - thick) / 2.0).round(),
                    ],
                    size: [glyph.min(button.2).round(), thick],
                    fill: rgba(strike_color, 1.0),
                    stroke: [0.0; 4],
                    params: [thick * 0.5, 0.0, 0.0, 0.0],
                });
            }
            if let Some(focus) = lane
                .focused_control
                .filter(|r| geometry.transport.is_none_or(|transport| r.1 < transport.1))
                && Some(focus) != geometry.open_outside_cta
            {
                let chip = geometry.chip(focus);
                let ring = if chip.2 > 0.0 && chip.3 > 0.0 {
                    chip
                } else {
                    focus
                };
                let line = (2.0 * self.scale)
                    .max(1.0)
                    .min(ring.2 / 2.0)
                    .min(ring.3 / 2.0);
                let ring_radius = (3.5 * self.scale).min(ring.2 * 0.35).min(ring.3 * 0.35);
                surfaces_out.push(rounded_surface::RoundedSurface {
                    pos: [ring.0, ring.1],
                    size: [ring.2, ring.3],
                    fill: [0.0; 4],
                    stroke: rgba(palette.emphasis, 1.0),
                    params: [ring_radius, line, 0.0, 0.0],
                });
            }
            // A rounded pill grip in the middle of the edge that resizes the
            // lane says it can be dragged, lighting up under pointer hover.
            if let Some((rx, ry, rw, rh)) = geometry.resize {
                let (long, thick) = (32.0 * self.scale, (3.0 * self.scale).round().max(2.0));
                let grip = if rw > rh {
                    (rx + (rw - long) / 2.0, ry + (rh - thick) / 2.0, long, thick)
                } else {
                    (rx + (rw - thick) / 2.0, ry + (rh - long) / 2.0, thick, long)
                };
                let grip_color = if raw_hovered == Some(MediaLaneHit::Resize) {
                    palette.emphasis
                } else {
                    palette.divider
                };
                surfaces_out.push(rounded_surface::RoundedSurface {
                    pos: [grip.0, grip.1],
                    size: [grip.2, grip.3],
                    fill: rgba(grip_color, 1.0),
                    stroke: [0.0; 4],
                    params: [thick * 0.5, 0.0, 0.0, 0.0],
                });
            }
            if let Some((cx, cy, cw_cta, ch_cta)) = geometry.open_outside_cta {
                let cta_fill = if hovered == Some(MediaLaneHit::OpenOutside) {
                    media_transport::hover_fill(palette.divider, palette.label)
                } else {
                    palette.divider
                };
                let cta_radius = (6.0 * self.scale).min(cw_cta * 0.35).min(ch_cta * 0.45);
                let (stroke, width) = if lane.focused_control == geometry.open_outside_cta {
                    (palette.emphasis, (2.0 * self.scale).max(1.0))
                } else {
                    (palette.border, border_w)
                };
                surfaces_out.push(rounded_surface::RoundedSurface {
                    pos: [cx, cy],
                    size: [cw_cta, ch_cta],
                    fill: rgba(cta_fill, 1.0),
                    stroke: rgba(stroke, 1.0),
                    params: [cta_radius, width, 0.0, 0.0],
                });
            }
            if geometry.full
                && lane.shows_status()
                && let Some(text) = self.lane_texts.get(&lane.pane)
            {
                let icon_w = (36.0 * self.scale).round();
                let icon_h = (44.0 * self.scale).round();
                let status = text.status_rect(&geometry, self.metrics.line_height);
                let icon_y = (status.1 - 8.0 * self.scale - icon_h).round();
                if icon_y >= geometry.image_area.1 + 8.0 * self.scale
                    && geometry.image_area.2 >= icon_w + 16.0 * self.scale
                {
                    let icon_x =
                        (geometry.image_area.0 + (geometry.image_area.2 - icon_w) * 0.5).round();
                    let icon_r = (5.0 * self.scale).round();
                    surfaces_out.push(rounded_surface::RoundedSurface {
                        pos: [icon_x, icon_y],
                        size: [icon_w, icon_h],
                        fill: rgba(palette.divider, 0.55),
                        stroke: rgba(palette.border, 1.0),
                        params: [icon_r, border_w, 0.0, 0.0],
                    });
                    let bar_h = (2.0 * self.scale).round().max(1.5);
                    let bar_pad = (8.0 * self.scale).round();
                    for (row, frac) in [(0.36_f32, 0.58_f32), (0.54, 0.78), (0.72, 0.66)] {
                        let bar_w = ((icon_w - 2.0 * bar_pad) * frac).max(4.0);
                        surfaces_out.push(rounded_surface::RoundedSurface {
                            pos: [icon_x + bar_pad, (icon_y + icon_h * row).round()],
                            size: [bar_w, bar_h],
                            fill: rgba(palette.description, 0.75),
                            stroke: [0.0; 4],
                            params: [bar_h * 0.5, 0.0, 0.0, 0.0],
                        });
                    }
                }
            }
            // A zoomed image reaches past the content, which clips it; its
            // canvas is drawn behind the part that shows. A preview's frame
            // is part of its sheet, in the item's place.
            let pixels = match &lane.frame {
                Some(frame) => Some((&frame.sheet, Some(frame.source))),
                None => lane.image.as_ref().map(|image| (image, None)),
            };
            if let (Some(image_rect), Some(shown), Some((image, source))) =
                (geometry.image, geometry.shown(), pixels)
            {
                let (ix, iy, iw, ih) = shown;
                match lane.canvas {
                    MediaCanvas::Theme => {
                        q_out.push(rect(ix, iy, iw, ih, theme.background, 1.0));
                    }
                    MediaCanvas::White => {
                        q_out.push(rect(ix, iy, iw, ih, Rgb::new(255, 255, 255), 1.0));
                    }
                    MediaCanvas::Dark => {
                        q_out.push(rect(ix, iy, iw, ih, media_lane::DARK_MATTE, 1.0))
                    }
                    MediaCanvas::Checker => {
                        q_out.push(rect(ix, iy, iw, ih, Rgb::new(0xee, 0xee, 0xee), 1.0));
                        let square = (8.0 * self.scale).round().max(4.0);
                        for (sx, sy, sw, sh) in media_lane::checker_squares(shown, square) {
                            q_out.push(rect(sx, sy, sw, sh, Rgb::new(0xcc, 0xcc, 0xcc), 1.0));
                        }
                    }
                }
                // The sharper pixels when they cover what is in view, else
                // the lane's own: one image a lane either way.
                let (rect, pixels) = match (geometry.tile, lane.tile.as_ref()) {
                    (Some(rect), Some(tile)) => (rect, &tile.image),
                    _ => (image_rect, image),
                };
                let content = geometry.content;
                let source = source.map(|(x, y, width, height)| kettle_core::ImageSourceRect {
                    x: x as f32,
                    y: y as f32,
                    width: width as f32,
                    height: height as f32,
                });
                if lane.frame.is_some() && lane.play.is_some_and(MediaLanePlay::is_animation) {
                    animation_slots.push((lane.pane, is_centered_viewer, items_out.len()));
                }
                items_out.push(imgpipe::ImageItem::placement(
                    [rect.0, rect.1, rect.2, rect.3],
                    pixels.clone(),
                    source,
                    None,
                    [content.0, content.1, content.2, content.3],
                ));
            }
            // A playing video's compact bar: the track, hover preview marker,
            // the part played in the accent, and a knob where the video is.
            if let (Some(bar), Some(track)) = (&lane.scrubber, geometry.scrubber)
                && geometry.transport.is_none()
            {
                let thick = (3.0 * self.scale).round().max(2.0);
                let top = track.1 + ((track.3 - thick) / 2.0).round();
                let along = if bar.duration_ms == 0 {
                    0.0
                } else {
                    (bar.position_ms.min(bar.duration_ms) as f64 / bar.duration_ms as f64) as f32
                };
                let played = (track.2 * along).round();
                q_out.push(rect(track.0, top, track.2, thick, palette.divider, 1.0));
                if bar.seekable
                    && raw_hovered == Some(MediaLaneHit::Scrub)
                    && let Some((px, _)) = overlay.media_pointer
                    && let Some(hover_frac) = geometry.scrub_at(px)
                {
                    let hover_w = (track.2 * hover_frac as f32).round();
                    if hover_w > played {
                        q_out.push(rect(
                            track.0 + played,
                            top,
                            hover_w - played,
                            thick,
                            palette.label,
                            0.28,
                        ));
                    }
                    let tick_w = (2.0 * self.scale).round().max(1.0);
                    let tick_h = (thick * 2.4).round().max(thick + 2.0).min(track.3);
                    let tick_x = (track.0 + hover_w - tick_w * 0.5)
                        .clamp(track.0, track.0 + (track.2 - tick_w).max(0.0));
                    q_out.push(rect(
                        tick_x,
                        track.1 + ((track.3 - tick_h) / 2.0).round(),
                        tick_w,
                        tick_h,
                        palette.label,
                        0.85,
                    ));
                }
                q_out.push(rect(track.0, top, played, thick, palette.emphasis, 1.0));
                let knob = (thick * 2.0).max(4.0);
                let knob_height = (track.3 * 0.6).round().max(thick);
                q_out.push(rect(
                    media_lane::knob_left(track, played, knob),
                    track.1 + ((track.3 - knob_height) / 2.0).round(),
                    knob,
                    knob_height,
                    palette.emphasis,
                    1.0,
                ));
            }
            // Source rows sit on the pane's background, as a terminal's do.
            if lane.mode == MediaLaneMode::Source && geometry.full {
                let (sx, sy, sw, sh) = geometry.image_area;
                q_out.push(rect(sx, sy, sw, sh, theme.background, 1.0));
            }
            if let Some(text) = self.lane_texts.get(&lane.pane) {
                let sender_color = if lane.sender.unverified {
                    palette.warning
                } else {
                    palette.description
                };
                areas_out.extend(text.areas(
                    &geometry,
                    lane.collapsed || !geometry.full,
                    lane.mode,
                    lane.position,
                    lane.page,
                    lane.play,
                    lane.sound,
                    lane.view.is_fit(),
                    hovered,
                    media_lane::LaneTextColors {
                        label: gc(palette.label),
                        description: gc(palette.description),
                        sender: gc(sender_color),
                        chip_emphasis: gc(palette.chip_emphasis),
                        chip_muted: gc(palette.chip_muted),
                        chip_hover_emphasis: gc(palette.chip_hover_emphasis),
                        chip_hover_muted: gc(palette.chip_hover_muted),
                    },
                    self.overlay_text_cell_width(),
                    self.metrics.line_height,
                ));
            }
            if is_centered_viewer && !is_fullscreen_viewer {
                let reveal = overlay.motion.media_viewer;
                reveal_surfaces(
                    &mut viewer_bg_surfaces[viewer_bg_start..viewer_bg_backdrop_end],
                    reveal,
                    true,
                );
                reveal_surfaces(
                    &mut viewer_bg_surfaces[viewer_bg_backdrop_end..],
                    reveal,
                    false,
                );
                reveal_quads(&mut q_out[q_start..], reveal);
                reveal_images(&mut items_out[items_start..], reveal);
                reveal_surfaces(&mut surfaces_out[transport_start..], reveal, false);
                reveal_text(&mut areas_out[areas_start..], reveal);
            }
        }
        if let Some(completion) = &overlay.completion
            && let Some(geometry) = completion_panel_geometry(completion, (cw, ch))
                .map(|geometry| geometry.with_text_cell_width(cw, self.overlay_text_cell_width()))
        {
            let text_cw = self.overlay_text_cell_width();
            let (x, y, width, height) = geometry.rect;
            let accent = self.ui_accent(cfg, theme);
            let palette = self.chrome_colors.completion(theme, accent);
            let border = COMPLETION_BORDER;
            // Three restrained steps of pure black. Enough depth to lift the
            // detached card off similar-colored terminal content without a
            // blurred halo, and cheap enough to stay in the quad list.
            for (offset, alpha) in [(1.0_f32, 0.30_f32), (2.0, 0.18), (3.0, 0.10)] {
                menu_q.push(rect(
                    x + offset,
                    y + offset,
                    width,
                    height,
                    Rgb::new(0, 0, 0),
                    alpha,
                ));
            }
            menu_q.push(rect(x, y, width, height, palette.panel_bg, 1.0));
            menu_q.push(rect(x, y, width, border, palette.border, 1.0));
            menu_q.push(rect(
                x,
                y + height - border,
                width,
                border,
                palette.border,
                1.0,
            ));
            menu_q.push(rect(x, y, border, height, palette.border, 1.0));
            menu_q.push(rect(
                x + width - border,
                y,
                border,
                height,
                palette.border,
                1.0,
            ));
            let (_, list_y, _, list_h) = geometry.list_rect();
            let scroll = completion_scroll_thumb(completion, &geometry);
            // The indicator stays continuously visible, so the selection
            // surface stops short of its lane instead of painting over it.
            let scroll_inset = if scroll.is_some() {
                COMPLETION_SCROLL_W
            } else {
                0.0
            };
            if let Some(divider_x) = geometry.divider_x {
                menu_q.push(rect(divider_x, list_y, 1.0, list_h, palette.divider, 1.0));
            }
            let text_dy = ((geometry.row_h - ch) * 0.5).round();
            let clip = |left: f32, right: f32| TextBounds {
                left: left.floor() as i32,
                top: y.floor() as i32,
                right: right.ceil() as i32,
                bottom: (y + height).ceil() as i32,
            };
            for row in 0..geometry.rows {
                let candidate_index = geometry.first + row;
                let row_y = geometry.list_top + row as f32 * geometry.row_h;
                let selected = completion.selected == Some(candidate_index);
                push_completion_selection_quads(
                    &mut menu_q,
                    selected,
                    &geometry,
                    row_y,
                    scroll_inset,
                    &palette,
                );
                menu_areas.push(TextArea {
                    buffer: &self.completion_buffers[row],
                    left: geometry.label_x,
                    top: row_y + text_dy,
                    scale: 1.0,
                    bounds: clip(geometry.label_x, geometry.label_x + geometry.label_w),
                    default_color: gc(if selected {
                        palette.selected_label
                    } else {
                        palette.label
                    }),
                    custom_glyphs: &[],
                });
                menu_areas.push(TextArea {
                    buffer: &self.completion_description_buffers[row],
                    left: geometry.description_x,
                    top: row_y + text_dy,
                    scale: 1.0,
                    bounds: clip(
                        geometry.description_x,
                        geometry.description_x + geometry.description_w,
                    ),
                    default_color: gc(if selected {
                        palette.selected_description
                    } else {
                        palette.description
                    }),
                    custom_glyphs: &[],
                });
            }
            if let Some((thumb_y, thumb_h)) = scroll {
                let track_x = (x + width - border - COMPLETION_SCROLL_W).round();
                menu_q.push(rect(
                    track_x,
                    list_y,
                    COMPLETION_SCROLL_W,
                    list_h,
                    palette.scroll_track,
                    1.0,
                ));
                menu_q.push(rect(
                    track_x,
                    thumb_y,
                    COMPLETION_SCROLL_W,
                    thumb_h,
                    palette.scroll_thumb,
                    1.0,
                ));
            }
            let (header_columns, count_columns) =
                completion_header_columns(&geometry, &completion_header_count(completion));
            let header_dy = ((geometry.header.3 - ch) * 0.5).round();
            let header_x = geometry.label_x;
            let count_x =
                x + width - COMPLETION_PAD_COLUMNS as f32 * cw - count_columns as f32 * text_cw;
            menu_areas.push(TextArea {
                buffer: &self.completion_header_buffer,
                left: header_x,
                top: geometry.header.1 + header_dy,
                scale: 1.0,
                bounds: clip(header_x, header_x + header_columns as f32 * text_cw),
                default_color: gc(palette.header),
                custom_glyphs: &[],
            });
            menu_areas.push(TextArea {
                buffer: &self.completion_count_buffer,
                left: count_x,
                top: geometry.header.1 + header_dy,
                scale: 1.0,
                bounds: clip(count_x, count_x + count_columns as f32 * text_cw),
                default_color: gc(palette.header),
                custom_glyphs: &[],
            });
        }
        for (i, pv) in panes.iter().enumerate() {
            let (rx, ry, rw, rh) = pv.terminal;
            let grid_origin = pane_grid_origin(pv.terminal, (pad_x, pad_y));
            // Per-pane OSC 10 default-fg: glyphon's `default_color` is the
            // fallback when a span lacks an explicit color. Almost every
            // cell does carry an explicit color via `Attrs::color`, but
            // whitespace / IME composition / chrome strings ride the
            // default. Matches the OSC 11 chrome path —
            // engine override (Colors[256]) wins, theme is fallback.
            let pane_fg =
                color::resolve_query(256, theme, &pv.snap.colors).unwrap_or(theme.foreground);
            // Glyphon's color shader ignores foreground tint. Inactive legacy
            // panes use our pipeline at their original layout positions so
            // bitmap dimming and ordinary text contrast remain independent.
            if cfg.text_renderer == TextRendererMode::Legacy {
                if pane_inactive_amount(pv, panes.len(), cfg) > 0.0
                    || pv.snap.has_graphemes()
                    || self.pane_bidi.get(i).is_some_and(|bidi| bidi.any())
                    || pv.snap.has_emoji()
                {
                    continue;
                }
                areas.push(TextArea {
                    buffer: &self.pane_buffers[i],
                    left: grid_origin.0,
                    // The legacy and cell-locked paths share the exact same
                    // title-position-aware terminal-grid origin.
                    top: grid_origin.1,
                    scale: 1.0,
                    bounds: TextBounds {
                        left: rx as i32,
                        top: ry as i32,
                        right: (rx + rw) as i32,
                        bottom: (ry + rh) as i32,
                    },
                    default_color: GColor::rgb(pane_fg.r, pane_fg.g, pane_fg.b),
                    custom_glyphs: &[],
                });
            }
        }
        // Render per-pane titlebar chrome for split panes. Push TextAreas for the
        // `pane_titlebar_buffers` shaped earlier in this pass.
        if pane_titlebar_h > 0.0 {
            for (i, pv) in panes.iter().enumerate() {
                let Some((rx, ry, rw, titlebar_h)) = pv.titlebar else {
                    continue;
                };
                // Matching fg variant for the three states, derived from the
                // theme so the title text stays readable + on-theme. The
                // focused and broadcast bars default to the window accent (see
                // `pick_titlebar_bg`), so their text is the dark
                // `theme.cursor_text`; the inactive bar is the dark `palette[8]`
                // surface, so its text is the light `theme.foreground`. Explicit
                // `title-*-fg-color` config still overrides.
                let receiving = pv.broadcast == PaneBroadcast::Receiving;
                let fg = if pv.focused {
                    cfg.title_transmit_fg_color.unwrap_or(theme.cursor_text)
                } else if receiving {
                    cfg.title_receive_fg_color.unwrap_or(theme.cursor_text)
                } else {
                    cfg.title_inactive_fg_color.unwrap_or(theme.foreground)
                };
                let background = pick_titlebar_bg(
                    cfg,
                    theme,
                    self.ui_accent(cfg, theme),
                    pv.focused,
                    receiving,
                );
                let fg = self.chrome_colors.text(fg, background);
                let text_top = ry + 2.0;
                let text_bot = ry + titlebar_h;
                areas.push(TextArea {
                    buffer: &self.pane_titlebar_buffers[i],
                    left: rx,
                    top: text_top,
                    scale: 1.0,
                    bounds: TextBounds {
                        left: rx as i32,
                        // Clamp to ≥0 so a pane flush against the
                        // window top can't hand glyphon a negative clip bound.
                        top: (text_top - 2.0).max(0.0) as i32,
                        right: (rx + rw) as i32,
                        bottom: text_bot as i32,
                    },
                    default_color: GColor::rgb(fg.r, fg.g, fg.b),
                    custom_glyphs: &[],
                });
            }
        }
        if have_tabs {
            let ty = tabbar.tab_row_y() as i32;
            let tb = (tabbar.tab_row_y() + tabbar.tab_row_height()) as i32;
            let close_w = self
                .tab_close_buffer
                .layout_runs()
                .next()
                .map_or(tab_cw, |run| run.line_w);
            let badge_accent = if tabbar.broadcast {
                theme.palette[3]
            } else {
                self.ui_accent(cfg, theme)
            };
            for (bi, s) in tabbar.segments.iter().enumerate() {
                let (tx, ty_px, tw, th) = s.title_rect;
                // A lone GNOME-header title sits on the header, centred on
                // it, in the header's text colour: 4.5:1, and in an
                // unfocused window faded halfway as GNOME fades its header,
                // at no less than 3:1.
                if tabbar.lone_title {
                    let ink =
                        self.chrome_colors
                            .tab_text(fg, chrome_strip_bg, overlay.window_focused);
                    let (left, top) = header_title::header_title_origin(
                        s.title_rect,
                        self.header_title_width,
                        header_title::header_title_metrics(self.scale).line_height,
                    );
                    areas.push(TextArea {
                        buffer: &self.header_title_buffer,
                        left,
                        top,
                        scale: 1.0,
                        bounds: text_bounds_for_rect(s.title_rect),
                        default_color: gc(ink),
                        custom_glyphs: &[],
                    });
                    continue;
                }
                let (painted_active, painted_hover) = tab_strip::tab_paint_state(tabbar, s);
                let tab_background = tab_strip::tab_title_background(
                    painted_active,
                    painted_hover,
                    cfg.tab_bar_pos.is_vertical(),
                    default_bg,
                    chrome_strip_bg,
                    theme.foreground,
                );
                let tab_backing = if painted_active && !cfg.tab_bar_pos.is_vertical() {
                    active_tab_backing
                } else {
                    color::Backing::opaque(tab_background)
                };
                let title_fg = self.chrome_colors.tab_title(
                    fg,
                    tab_background,
                    tab_backing,
                    s.active || cfg.tab_bar_pos.is_vertical(),
                    overlay.window_focused,
                );
                let tab_title_rect = if tab_strip::inset_pill_tabs(tabbar) {
                    tab_strip::tab_pill_title_lane(
                        s.title_rect,
                        self.scale,
                        cfg.tab_bar_pos == kettle_config::TabBarPos::Bottom,
                        tab_ch,
                    )
                } else {
                    s.title_rect
                };
                let (centered_left, label_top) = tab_strip::tab_label_origin(
                    tab_title_rect,
                    &self.tab_texts[bi],
                    (tab_cw, tab_ch),
                );
                let peek_badge = if overlay.window_focused {
                    tabbar
                        .peek_badges
                        .iter()
                        .enumerate()
                        .find(|(_, b)| b.idx == s.idx && b.alpha > 0.0)
                } else {
                    None
                };
                let safe_left_after_badge = peek_badge
                    .map(|(_, badge)| badge.rect.0 + badge.rect.2 + (3.0 * self.scale).round());
                let title_left_bound = safe_left_after_badge
                    .filter(|&safe| centered_left < safe)
                    .map_or(tx as i32, |safe| (tx as i32).max(safe.ceil() as i32))
                    .min((tx + tw) as i32);
                areas.push(TextArea {
                    buffer: &self.tab_buffers[bi],
                    left: centered_left,
                    top: label_top,
                    scale: 1.0,
                    bounds: TextBounds {
                        left: title_left_bound,
                        top: ty_px as i32,
                        right: (tx + tw) as i32,
                        bottom: (ty_px + th) as i32,
                    },
                    default_color: gc(title_fg),
                    custom_glyphs: &[],
                });
                // The Cmd+N hints are for the keyboard in a focused window.
                // An unfocused one keeps their lane, so nothing moves when
                // focus returns, but does not paint them.
                if overlay.window_focused
                    && let Some((hint_rect, _)) = &s.hint
                {
                    let hint_fg = self.chrome_colors.tab_hint(fg, tab_background, tab_backing);
                    areas.push(TextArea {
                        buffer: &self.tab_hint_buffers[&bi],
                        left: hint_rect.0,
                        top: tab_title_rect.1 + ((tab_title_rect.3 - tab_ch) * 0.5).max(0.0),
                        scale: 1.0,
                        bounds: text_bounds_for_rect(*hint_rect),
                        default_color: gc(hint_fg),
                        custom_glyphs: &[],
                    });
                }
                if !cfg.tab_bar_pos.is_vertical()
                    && let Some(marker) = tab_strip::activity_marker_rect(
                        s.rect,
                        tab_title_rect,
                        centered_left,
                        s.activity,
                        self.scale,
                    )
                    && !safe_left_after_badge.is_some_and(|safe| marker.0 < safe)
                    && let Some(ink) = chrome::activity_ink(theme, s.activity)
                {
                    let ink =
                        self.chrome_colors
                            .tab_marker(ink, tab_background, overlay.window_focused);
                    tab_strip::activity_marker_quads(
                        &mut quads,
                        s.activity,
                        marker,
                        self.scale,
                        (ink, tab_background),
                        &mut self.tab_bell_mask,
                    );
                }
                if let Some((pi, badge)) = peek_badge
                    && let Some(buf) = self.tab_peek_badge_buffers.get(pi)
                {
                    let (badge_fill, badge_ink) = tab_strip::tab_peek_badge_colors(
                        theme,
                        badge_accent,
                        tab_background,
                        tab_backing,
                        &mut self.chrome_colors,
                    );
                    tab_strip::push_tab_peek_badge_quads(
                        &mut quads,
                        badge.rect,
                        badge_fill,
                        tab_background,
                        badge.alpha,
                        self.scale,
                    );
                    let label_w = buf
                        .layout_runs()
                        .map(|r| r.line_w)
                        .fold(0.0_f32, f32::max)
                        .min(badge.rect.2);
                    let label_left = badge.rect.0 + ((badge.rect.2 - label_w) * 0.5).max(0.0);
                    let label_top = badge.rect.1 + ((badge.rect.3 - tab_ch) * 0.5).max(0.0);
                    let alpha_u8 = (badge.alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
                    areas.push(TextArea {
                        buffer: buf,
                        left: label_left,
                        top: label_top,
                        scale: 1.0,
                        bounds: text_bounds_for_rect(badge.rect),
                        default_color: GColor::rgba(
                            badge_ink.r,
                            badge_ink.g,
                            badge_ink.b,
                            alpha_u8,
                        ),
                        custom_glyphs: &[],
                    });
                }
                // `✕` close glyph — separate text area so we can color
                // it independently of the title. Bright on hover, dim
                // at rest (still readable, but visually subordinate to
                // the title text). Centered inside `seg.close`.
                //
                // Skipped when cfg.close_button_on_tab is
                // false (matches the quad branch above).
                if !cfg.close_button_on_tab {
                    continue;
                }
                if s.close.2 <= 0.0 {
                    continue;
                }
                let (cx, cy, ccw, cch) = s.close;
                let hovered = tabbar.hovered_close_idx == Some(s.idx);
                let pressed = tabbar.pressed_close_idx == Some(s.idx);
                if (hovered || pressed) && !cfg.tab_bar_pos.is_vertical() {
                    tab_strip::rounded_fill(
                        &mut quads,
                        tab_strip::close_hover_rect(
                            s.close,
                            tab_strip::inset_pill_tabs(tabbar),
                            self.scale,
                        ),
                        6.0 * self.scale,
                        (true, true),
                        (
                            color::over(
                                tab_background,
                                theme.foreground,
                                if pressed { 0.14 } else { 0.06 },
                                false,
                            ),
                            1.0,
                        ),
                        None,
                    );
                }
                let close_fg = if hovered {
                    // Dark glyph (theme.cursor_text) on the theme-red
                    // close chip (palette[1]) — higher contrast than white on the
                    // Mocha pink-red, and tracks the theme instead of a literal.
                    theme.cursor_text
                } else {
                    // Rest: dim chrome — readable but secondary.
                    theme.palette[8]
                };
                let close_background = self.chrome_colors.close_background(
                    theme,
                    default_bg,
                    chrome_strip_bg,
                    (s.active, hovered),
                    self.config.format.is_srgb(),
                );
                // The hover chip is opaque; a resting glyph sits on the tab.
                let (close_fg, close_background, close_backing) = if cfg.tab_bar_pos.is_vertical() {
                    (
                        close_fg,
                        close_background,
                        color::Backing::opaque(close_background),
                    )
                } else if hovered {
                    let background = color::over(tab_background, theme.foreground, 0.06, false);
                    (
                        self.chrome_colors.text(fg, background),
                        background,
                        color::Backing::opaque(background),
                    )
                } else {
                    (
                        self.chrome_colors.secondary(fg, tab_background),
                        tab_background,
                        tab_backing,
                    )
                };
                let close_fg = self.chrome_colors.tab_close(
                    close_fg,
                    close_background,
                    close_backing,
                    overlay.window_focused,
                );
                let (close_left, close_top) =
                    centered_text_origin((cx, cy, ccw, cch), (close_w, close_ch));
                areas.push(TextArea {
                    buffer: &self.tab_close_buffer,
                    left: close_left,
                    top: close_top,
                    scale: 1.0,
                    bounds: text_bounds_for_rect(s.close),
                    default_color: GColor::rgb(close_fg.r, close_fg.g, close_fg.b),
                    custom_glyphs: &[],
                });
            }
            if !tabbar.lone_title
                && let Some(title_rect) = tabbar.header_title_rect
                && title_rect.2 > 0.0
                && !tabbar.segments.is_empty()
            {
                let ink = self
                    .chrome_colors
                    .tab_text(fg, chrome_strip_bg, overlay.window_focused);
                let (left, top) = header_title::header_title_origin(
                    title_rect,
                    self.header_title_width,
                    header_title::header_title_metrics(self.scale).line_height,
                );
                areas.push(TextArea {
                    buffer: &self.header_title_buffer,
                    left,
                    top,
                    scale: 1.0,
                    bounds: text_bounds_for_rect(title_rect),
                    default_color: gc(ink),
                    custom_glyphs: &[],
                });
            }
            let (nx, ny, nw, nh) = tabbar.new_tab;
            let toolbar_accent = if tabbar.broadcast {
                theme.palette[3]
            } else {
                self.ui_accent(cfg, theme)
            };
            let plus_fg = if tabbar.hovered_new_tab && !(tabbar.in_titlebar && !tabbar.linux_header)
            {
                toolbar_accent
            } else {
                fg
            };
            let toolbar_background = |colors: &mut chrome::Colors, hovered, pressed| {
                if hovered && !cfg.tab_bar_pos.is_vertical() {
                    chrome::strip_hover(chrome_strip_bg, theme.foreground, pressed)
                } else if hovered {
                    colors.surface(
                        chrome_strip_bg,
                        toolbar_accent,
                        0.14,
                        self.config.format.is_srgb(),
                    )
                } else {
                    chrome_strip_bg
                }
            };
            let background = if tabbar.in_titlebar && !tabbar.linux_header {
                tab_strip::joined_control_background(
                    tabbar,
                    chrome_strip_bg,
                    theme.foreground,
                    false,
                )
            } else {
                toolbar_background(
                    &mut self.chrome_colors,
                    tabbar.hovered_new_tab,
                    tabbar.pressed_new_tab,
                )
            };
            let plus_fg = self
                .chrome_colors
                .tab_text(plus_fg, background, overlay.window_focused);
            let plus_w = self
                .tabbar_buffer
                .layout_runs()
                .next()
                .map_or(tab_cw, |run| run.line_w);
            // The cap owns the outside two pixels. Center against the remaining
            // content box so it does not make the glyph read one pixel right.
            let plus_content = if matches!(cfg.tab_bar_pos, kettle_config::TabBarPos::Left) {
                (nx + 2.0, ny, (nw - 2.0).max(0.0), nh)
            } else {
                (
                    nx,
                    ny,
                    if cfg.tab_bar_pos.is_vertical() {
                        (nw - 2.0).max(0.0)
                    } else {
                        nw
                    },
                    nh,
                )
            };
            let (plus_left, plus_top) = centered_text_origin(plus_content, (plus_w, control_ch));
            if tabbar.new_tab_icon_mask.is_none() {
                // The GNOME header's `+` is drawn with the strip's quads instead.
                if !tabbar.linux_header {
                    areas.push(TextArea {
                        buffer: &self.tabbar_buffer,
                        left: plus_left,
                        top: plus_top,
                        scale: 1.0,
                        bounds: text_bounds_for_rect(tabbar.new_tab),
                        default_color: GColor::rgb(plus_fg.r, plus_fg.g, plus_fg.b),
                        custom_glyphs: &[],
                    });
                }
            }
            // The `▾` dropdown arrow glyph, at `new_tab_menu` (left
            // of `+`). Only present when the dropdown is enabled; the GNOME
            // header's `≡` is drawn with the strip's quads instead.
            if tabbar.new_tab_menu.2 > 0.0 && !tab_strip::main_menu_icon(tabbar) {
                let (ax, ay, aw, ah) = tabbar.new_tab_menu;
                let arrow_fg = if tabbar.hovered_new_tab_menu
                    && !(tabbar.in_titlebar && !tabbar.linux_header)
                {
                    toolbar_accent
                } else {
                    fg
                };
                let background = if tabbar.in_titlebar && !tabbar.linux_header {
                    tab_strip::joined_control_background(
                        tabbar,
                        chrome_strip_bg,
                        theme.foreground,
                        true,
                    )
                } else {
                    toolbar_background(
                        &mut self.chrome_colors,
                        tabbar.hovered_new_tab_menu,
                        tabbar.pressed_new_tab_menu,
                    )
                };
                let arrow_fg =
                    self.chrome_colors
                        .tab_text(arrow_fg, background, overlay.window_focused);
                let arrow_w = self
                    .new_tab_arrow_buffer
                    .layout_runs()
                    .next()
                    .map_or(tab_cw, |run| run.line_w);
                let (arrow_left, arrow_top) =
                    centered_text_origin((ax, ay, aw, ah), (arrow_w, control_ch));
                if tabbar.new_tab_menu_icon_mask.is_none() {
                    areas.push(TextArea {
                        buffer: &self.new_tab_arrow_buffer,
                        left: arrow_left,
                        top: arrow_top,
                        scale: 1.0,
                        bounds: text_bounds_for_rect(tabbar.new_tab_menu),
                        default_color: GColor::rgb(arrow_fg.r, arrow_fg.g, arrow_fg.b),
                        custom_glyphs: &[],
                    });
                }
            }
            // Overflow scroll-arrow glyphs: `‹` / `›` at the ends of a top or
            // bottom strip, `⌃` / `⌄` centered in their rows on a side one.
            let vertical = cfg.tab_bar_pos.is_vertical();
            for (rect, buffer) in [
                (tabbar.scroll_left, &self.scroll_left_buffer),
                (tabbar.scroll_right, &self.scroll_right_buffer),
            ] {
                if rect.2 <= 0.0 {
                    continue;
                }
                let (ax, _, aw, _) = rect;
                let glyph_w = buffer.layout_runs().next().map_or(tab_cw, |run| run.line_w);
                let (left, top) = tab_strip::scroll_arrow_origin(rect, vertical, glyph_w, tab_ch);
                let bounds = if vertical {
                    text_bounds_for_rect(rect)
                } else {
                    TextBounds {
                        left: ax as i32,
                        top: ty,
                        right: (ax + aw) as i32,
                        bottom: tb,
                    }
                };
                // Resolved against the hover fill the arrow sits on.
                let background = tab_strip::scroll_arrow_fills(tabbar, chrome_strip_bg, fg)
                    .find(|(button, _)| *button == rect)
                    .map_or(chrome_strip_bg, |(_, fill)| fill);
                areas.push(TextArea {
                    buffer,
                    left,
                    top,
                    scale: 1.0,
                    bounds,
                    default_color: gc(self.chrome_colors.tab_text(
                        fg,
                        background,
                        overlay.window_focused,
                    )),
                    custom_glyphs: &[],
                });
            }
        }
        let search_areas_start = areas.len();
        for (index, left, top, bounds, color) in search_segment_places {
            let color = color.unwrap_or(fg);
            areas.push(TextArea {
                buffer: &self.search_segment_buffers[index],
                left,
                top,
                scale: 1.0,
                bounds,
                default_color: GColor::rgb(color.r, color.g, color.b),
                custom_glyphs: &[],
            });
        }
        reveal_text(&mut areas[search_areas_start..], overlay.motion.search);
        // Status-bar text area. Left-padded 8 px, baseline
        // nudged 3 px below the strip top so descenders don't clip.
        if status.height > 0.0 && !status.text.is_empty() {
            areas.push(TextArea {
                buffer: &self.status_bar_buffer,
                left: 8.0,
                top: status.y + 3.0,
                scale: 1.0,
                bounds: TextBounds {
                    left: 0,
                    top: status.y as i32,
                    right: self.config.width as i32,
                    bottom: (status.y + status.height) as i32,
                },
                default_color: gc(self.chrome_colors.text(fg, chrome_strip_bg)),
                custom_glyphs: &[],
            });
        }
        for (status, buffer) in overlay.pane_statuses.iter().zip(&self.pane_status_buffers) {
            menu_areas.push(TextArea {
                buffer,
                left: status.rect.0 + 6.0,
                top: status.rect.1,
                scale: 1.0,
                bounds: text_bounds_for_rect(status.rect),
                default_color: gc(if status.selection_hint {
                    color::with_min_contrast(theme.foreground, theme.background, 7.0)
                } else {
                    theme.foreground
                }),
                custom_glyphs: &[],
            });
        }

        for bounds in &overlay.hint_bounds {
            overlays::exclude_menu_text(&mut menu_areas, *bounds);
        }
        tab_strip::window_control_quads(
            &mut quads,
            tabbar,
            theme.foreground,
            chrome_strip_bg,
            self.scale,
            overlay.window_focused,
            &mut self.chrome_colors,
            &mut self.header_icon_masks,
        );
        // Hint labels over the focused pane, drawn with the menus, above
        // their chips and every card.
        if let Some((frx, fry, frw, frh)) = focus_origin {
            let focus_grid_origin = pane_grid_origin((frx, fry, frw, frh), (pad_x, pad_y));
            // Hint-label text follows the theme background (dark on
            // the theme-yellow chip) unless overridden.
            let lab = cfg.search_foreground.unwrap_or(theme.background);
            for (i, hint) in overlay.hint_labels.iter().enumerate() {
                menu_areas.push(TextArea {
                    buffer: &self.hint_buffers[i],
                    left: focus_grid_origin.0 + hint.col as f32 * cw,
                    top: focus_grid_origin.1 + hint.row as f32 * ch,
                    scale: 1.0,
                    bounds: TextBounds {
                        left: frx as i32,
                        top: fry as i32,
                        right: (frx + frw) as i32,
                        bottom: (fry + frh) as i32,
                    },
                    default_color: GColor::rgb(lab.r, lab.g, lab.b),
                    custom_glyphs: &[],
                });
            }
            if let Some((rect, bounds, ime_ink)) = ime_geometry {
                ime_areas.push(TextArea {
                    buffer: &self.ime_buffer,
                    left: rect.0,
                    top: rect.1,
                    scale: 1.0,
                    bounds,
                    default_color: gc(ime_ink),
                    custom_glyphs: &[],
                });
            }
        }

        // Each open menu level, root first, is its own layer: its rounded
        // shadow, panel and selection, then its flat chrome quads and
        // swatches, then its labels in a text renderer of its own. A submenu
        // therefore covers its parent's selection, labels and edge wherever
        // it overlaps them, shadow included. The chrome text already in
        // `menu_areas` draws after every level, so it is cut out of each
        // panel instead.
        let mut menu_surfaces: Vec<rounded_surface::RoundedSurface> = Vec::new();
        let mut menu_swatches: Vec<rounded_surface::RoundedSurface> = Vec::new();
        let mut menu_level_draws: Vec<MenuLevelDraw> = Vec::new();
        let mut menu_level_areas: Vec<Vec<TextArea>> = Vec::new();
        let menu_levels: Vec<&ContextMenu> = overlay
            .context_menu_parents
            .iter()
            .chain(overlay.context_menu.iter())
            .collect();
        let surfaced_from = menu_levels
            .len()
            .saturating_sub(overlays::MENU_SURFACE_LEVELS);
        let linear = self.config.format.is_srgb();
        let mut menu_row_base = 0;
        for (level, menu) in menu_levels.into_iter().enumerate() {
            // A picker's card includes its header.
            overlays::exclude_menu_text(&mut menu_areas, menu.card_rect());
            let accent = self.ui_accent(cfg, theme);
            let surfaces_start = menu_surfaces.len() as u32;
            if level >= surfaced_from {
                let mut surfaces = overlays::menu_level_surfaces(
                    menu,
                    theme,
                    accent,
                    (menu_cw, ch),
                    self.scale,
                    &mut self.chrome_colors,
                    linear,
                );
                if overlay.picker_scrollbar_active
                    && overlays::picker_scroll_thumb(menu, (menu_cw, ch), self.scale).is_some()
                    && let Some(thumb) = surfaces.last_mut()
                {
                    let c = self.chrome_colors.icon(theme.foreground, theme.background);
                    thumb.fill = [
                        f32::from(c.r) / 255.0,
                        f32::from(c.g) / 255.0,
                        f32::from(c.b) / 255.0,
                        1.0,
                    ];
                }
                menu_surfaces.extend(surfaces);
            }
            let quads_start = menu_q.len() as u32;
            menu_q.extend(menu_chrome_quads(
                menu,
                theme,
                accent,
                menu_cw,
                ch,
                &mut self.chrome_colors,
            ));
            let swatches_start = menu_swatches.len() as u32;
            let room = overlays::MENU_SWATCH_SURFACES.saturating_sub(menu_swatches.len());
            menu_swatches.extend(
                overlays::menu_swatch_surfaces([menu], theme, menu_cw, ch)
                    .into_iter()
                    .take(room),
            );
            // The theme picker's footer: its divider and underline are flat
            // chrome; its card, squares and marks draw with the swatches.
            let footer_layout = menu.picker_footer.as_ref().and_then(|footer| {
                Some((
                    footer,
                    menu.picker_footer_layout(&overlay.tr, (menu_cw, ch))?,
                ))
            });
            if let Some((footer, layout)) = &footer_layout {
                let fc =
                    theme_picker::footer_colors(footer, theme, accent, &mut self.chrome_colors);
                if let Some((x, y, w, h)) = layout.divider {
                    menu_q.push(rect(x, y, w, h, theme.palette[8], 0.65));
                }
                if let Some((x, y, w, h)) = layout.slot_underline {
                    menu_q.push(rect(x, y, w, h, fc.underline, 1.0));
                }
                let room = overlays::MENU_SWATCH_SURFACES.saturating_sub(menu_swatches.len());
                menu_swatches.extend(
                    theme_picker::footer_surfaces(layout, footer, &fc, self.scale)
                        .into_iter()
                        .take(room),
                );
            }
            let reveal = overlay.motion.menu;
            reveal_surfaces(&mut menu_surfaces[surfaces_start as usize..], reveal, false);
            reveal_quads(&mut menu_q[quads_start as usize..], reveal);
            reveal_surfaces(&mut menu_swatches[swatches_start as usize..], reveal, false);
            menu_level_draws.push(MenuLevelDraw {
                surfaces: surfaces_start..menu_surfaces.len() as u32,
                quads: quads_start..menu_q.len() as u32,
                swatches: swatches_start..menu_swatches.len() as u32,
            });
            // Row labels, laid out by the same row walk as the chrome.
            let panel_w = context_menu_panel_width(menu, menu_cw);
            let mut areas = Vec::new();
            for (i, (ax, row_y, _, row_h)) in overlays::context_menu_row_rects(menu, (menu_cw, ch))
            {
                let row = &menu.rows[i];
                if row.separator {
                    continue;
                }
                let background = overlays::menu_row_fill(
                    menu,
                    i,
                    theme,
                    accent,
                    &mut self.chrome_colors,
                    linear,
                );
                let fg = overlays::menu_row_text_color(
                    menu,
                    row,
                    theme,
                    background,
                    &mut self.chrome_colors,
                );
                let bounds = TextBounds {
                    left: ax as i32,
                    top: row_y as i32,
                    right: (ax + panel_w) as i32,
                    bottom: (row_y + row_h) as i32,
                };
                areas.push(TextArea {
                    buffer: &self.context_menu_buffers[menu_row_base + i],
                    left: ax + 16.0,
                    top: row_y + 6.0,
                    scale: 1.0,
                    bounds,
                    default_color: GColor::rgb(fg.r, fg.g, fg.b),
                    custom_glyphs: &[],
                });
                // A description, whole or not at all, after the label in the
                // hint's colour.
                if let Some(left) = overlays::menu_row_description_left(row, ax, panel_w, menu_cw) {
                    let description_fg = if row.enabled {
                        self.chrome_colors.secondary(theme.foreground, background)
                    } else {
                        self.chrome_colors.muted(theme.foreground, background)
                    };
                    areas.push(TextArea {
                        buffer: &self.context_menu_description_buffers[menu_row_base + i],
                        left,
                        top: row_y + 6.0,
                        scale: 1.0,
                        bounds,
                        default_color: GColor::rgb(
                            description_fg.r,
                            description_fg.g,
                            description_fg.b,
                        ),
                        custom_glyphs: &[],
                    });
                }
                // Dropdown-parity: the right-aligned shortcut hint, quieter
                // than its label; a disabled row's hint dims with it.
                if !row.hint.is_empty() {
                    let hint_fg = if row.enabled {
                        self.chrome_colors.secondary(theme.foreground, background)
                    } else {
                        self.chrome_colors.muted(theme.foreground, background)
                    };
                    let hint_w =
                        unicode_width::UnicodeWidthStr::width(row.hint.as_str()) as f32 * menu_cw;
                    areas.push(TextArea {
                        buffer: &self.context_menu_hint_buffers[menu_row_base + i],
                        left: overlays::menu_hint_left(ax, panel_w, hint_w),
                        top: row_y + 6.0,
                        scale: 1.0,
                        bounds,
                        default_color: GColor::rgb(hint_fg.r, hint_fg.g, hint_fg.b),
                        custom_glyphs: &[],
                    });
                }
            }
            // The pinned status band is part of this level's card, so its
            // lines draw with the level's own labels.
            if let Some(status) = &menu.status {
                let band = menu.status_rect().expect("status band");
                let fg = self
                    .chrome_colors
                    .secondary(theme.foreground, theme.background);
                for index in 0..status.lines.len() {
                    let (x, y, w, h) = status.line_rect(band, index);
                    areas.push(TextArea {
                        buffer: &self.context_menu_buffers[menu_row_base + menu.rows.len() + index],
                        left: x,
                        top: y,
                        scale: 1.0,
                        bounds: TextBounds {
                            left: x as i32,
                            top: y as i32,
                            right: (x + w) as i32,
                            bottom: (y + h) as i32,
                        },
                        default_color: GColor::rgb(fg.r, fg.g, fg.b),
                        custom_glyphs: &[],
                    });
                }
            }
            if let Some((_, layout)) = &footer_layout {
                for (line, buffer) in layout.lines.iter().zip(&self.theme_footer_buffers) {
                    let (x, y, w, h) = line.bounds;
                    areas.push(TextArea {
                        buffer,
                        left: line.left,
                        top: line.top,
                        scale: 1.0,
                        bounds: TextBounds {
                            left: x as i32,
                            top: y as i32,
                            right: (x + w) as i32,
                            bottom: (y + h) as i32,
                        },
                        default_color: gc(theme.foreground),
                        custom_glyphs: &[],
                    });
                }
            }
            reveal_text(&mut areas, reveal);
            menu_level_areas.push(areas);
            menu_row_base += menu.text_buffer_count();
        }

        // Settings surfaces use the menu layer, before all modal text.
        let mut settings_surfaces = Vec::new();
        let settings_quads_start = menu_q.len();
        let settings_areas_start = menu_areas.len();
        if let Some(set) = &overlay.settings {
            let text_cw = self.overlay_text_cell_width();
            let line = self.overlay_text_line_height();
            let layout = settings_layout(set, (cw, line), (sw, sh), text_cw, self.scale);
            let acc = self.ui_accent(cfg, theme);
            let palette = settings::settings_colors(
                theme,
                acc,
                self.config.format.is_srgb(),
                &mut self.chrome_colors,
            );
            let settings::SettingsColors {
                selected,
                border,
                control,
                focus,
                hover,
                ..
            } = palette;
            let rgba = |c: Rgb, a| {
                [
                    c.r as f32 / 255.0,
                    c.g as f32 / 255.0,
                    c.b as f32 / 255.0,
                    a,
                ]
            };
            let rounded_top_backdrop = tabbar.linux_rounded_top_corners
                && tabbar.height > 0.0
                && cfg.tab_bar_pos == kettle_config::TabBarPos::Top;
            settings_surfaces.push(modal_backdrop_surface(
                rgba(theme.background, set.backdrop_alpha()),
                rgba(theme.background, 0.0),
                (sw, sh),
                self.scale,
                rounded_top_backdrop,
            ));
            let mut shape = |r: Rect4, fill: Rgb, alpha, stroke: Rgb, border, radius| {
                settings_surfaces.push(rounded_surface::RoundedSurface {
                    pos: [r.0, r.1],
                    size: [r.2, r.3],
                    fill: rgba(fill, alpha),
                    stroke: rgba(stroke, 1.0),
                    params: [radius * self.scale, border * self.scale, 0.0, 0.0],
                });
            };
            shape(layout.rect, theme.background, 1.0, border, 1.0, 6.0);
            if let Some(side) = layout.sidebar_rect {
                shape(
                    (
                        side.0 + side.2 - self.scale,
                        side.1 + 12.0 * self.scale,
                        self.scale,
                        side.3 - 24.0 * self.scale,
                    ),
                    border,
                    1.0,
                    border,
                    0.0,
                    0.0,
                );
            }
            // Focus shows as a bar, not only as the light fill.
            let bar = settings::settings_focus_bar_width(line / self.scale) * self.scale;
            if let Some(Some(r)) = set
                .highlighted_category()
                .and_then(|index| layout.category_rects.get(index))
            {
                shape(*r, selected, 1.0, selected, 0.0, 4.0);
                shape(
                    settings::settings_focus_bar(*r, bar, self.scale),
                    focus,
                    1.0,
                    focus,
                    0.0,
                    0.0,
                );
            }
            // The pointer's prelight: no bar, and never the open category.
            if let Some(SettingsHover::Category(index)) = set.hover
                && let Some(Some(r)) = layout.category_rects.get(index)
            {
                shape(*r, hover, 1.0, hover, 0.0, 4.0);
            }
            for (next, arrow) in [
                (false, layout.category_previous),
                (true, layout.category_next),
            ] {
                if let Some((_, rect)) = arrow {
                    let fill = if set.hover == Some(SettingsHover::Arrow(next)) {
                        settings::settings_pressable(theme.background)
                    } else {
                        theme.background
                    };
                    shape(rect, fill, 1.0, control, 1.0, 4.0);
                }
            }
            shape(
                layout.search_rect,
                theme.background,
                1.0,
                if set.search_focused { focus } else { control },
                1.0,
                4.0,
            );
            for row in &layout.rows {
                let row_fill = settings::settings_row_fill(set, row.index);
                match row_fill {
                    settings::SettingsRowFill::Focused => {
                        shape(row.rect, selected, 1.0, selected, 0.0, 4.0);
                        shape(
                            settings::settings_focus_bar(row.rect, bar, self.scale),
                            focus,
                            1.0,
                            focus,
                            0.0,
                            0.0,
                        );
                    }
                    settings::SettingsRowFill::Hovered => {
                        shape(row.rect, hover, 1.0, hover, 0.0, 4.0);
                    }
                    settings::SettingsRowFill::Panel => {}
                }
                let data = &set.rows[row.index];
                for surface in settings::settings_row_surfaces(
                    row,
                    data,
                    &palette,
                    theme.background,
                    (row_fill, set.hover),
                    self.scale,
                ) {
                    shape(
                        surface.rect,
                        surface.fill,
                        1.0,
                        surface.stroke,
                        surface.width / self.scale,
                        surface.radius / self.scale,
                    );
                }
                if let Some(reset) = row.reset
                    && reset.icon
                {
                    let chip = if set.hover == Some(SettingsHover::Reset(row.index)) {
                        settings::settings_pressable(theme.background)
                    } else {
                        theme.background
                    };
                    header_icons::push_header_icon(
                        &mut menu_q,
                        header_icons::HeaderIcon::Reset,
                        reset.rect,
                        self.chrome_colors.text(theme.foreground, chip),
                        self.scale,
                        &mut self.header_icon_masks,
                    );
                }
            }
            for chevron in
                settings::settings_chevrons(set, &layout, &palette, theme, &mut self.chrome_colors)
            {
                header_icons::push_header_icon(
                    &mut menu_q,
                    chevron.icon,
                    chevron.rect,
                    chevron.ink,
                    self.scale,
                    &mut self.header_icon_masks,
                );
            }
            for (_, r) in layout.groups.iter().skip(1) {
                shape(
                    (r.0, r.1 + 8.0 * self.scale, r.2, self.scale),
                    border,
                    1.0,
                    border,
                    0.0,
                    0.0,
                );
            }
            for surface in settings::settings_cursor_preview_surfaces(
                set, &layout, &palette, theme, focus, self.scale,
            ) {
                shape(
                    surface.rect,
                    surface.fill,
                    1.0,
                    surface.stroke,
                    surface.width / self.scale,
                    surface.radius / self.scale,
                );
            }
            if let Some(thumb) = settings::settings_scrollbar_thumb(&layout, set.rows.len()) {
                let thumb_color = if set.hover == Some(SettingsHover::Scrollbar) {
                    self.chrome_colors.icon(theme.foreground, theme.background)
                } else {
                    overlays::picker_scroll_thumb_color(theme, &mut self.chrome_colors)
                };
                shape(
                    thumb,
                    thumb_color,
                    1.0,
                    thumb_color,
                    0.0,
                    thumb.2 * 0.5 / self.scale,
                );
            }
            let items = settings_text_items(set, &layout, text_cw);
            for (i, item) in items.iter().enumerate() {
                let color = settings::settings_text_color(
                    set,
                    item.kind,
                    &palette,
                    theme,
                    &mut self.chrome_colors,
                );
                menu_areas.push(TextArea {
                    buffer: &self.settings_buffers[i],
                    left: item.rect.0,
                    top: item.rect.1,
                    scale: 1.0,
                    bounds: text_bounds_for_rect(item.rect),
                    default_color: GColor::rgb(color.r, color.g, color.b),
                    custom_glyphs: &[],
                });
            }
            // The backdrop dims in place; the panel and everything on it move.
            let reveal = overlay.motion.settings;
            let (backdrop, panel) = settings_surfaces.split_at_mut(1);
            reveal_surfaces(backdrop, reveal, true);
            reveal_surfaces(panel, reveal, false);
            reveal_quads(&mut menu_q[settings_quads_start..], reveal);
            reveal_text(&mut menu_areas[settings_areas_start..], reveal);
        }

        let field_quads_start = menu_q.len();
        let field_areas_start = menu_areas.len();
        if let (Some(field), Some((layout, picker, slot_ink, sel_fill, sel_ink, _))) =
            (&overlay.text_field, &field_layout)
        {
            let (picker, slot_ink, sel_fill, sel_ink) = (*picker, *slot_ink, *sel_fill, *sel_ink);
            if overlay.settings.is_none() && !picker {
                push_input_bar(
                    &mut menu_q,
                    field.rect,
                    theme,
                    theme.palette[field.accent_palette.min(15)],
                    &mut self.chrome_colors,
                );
            }
            for &(x, y, w, h) in &layout.selection {
                menu_q.push(rect(x, y, w, h, sel_fill, 1.0));
            }
            let (x, y, w, h) = layout.caret;
            let on_selection = layout
                .selection
                .iter()
                .any(|&(sx, _, sw, _)| (x + w).min(sx + sw) - x.max(sx) > w * 0.5);
            let caret_ink = if on_selection {
                sel_ink
            } else {
                slot_ink.unwrap_or_else(|| {
                    overlays::text_field_slot_color(picker, 1, theme, fg, &mut self.chrome_colors)
                })
            };
            menu_q.push(rect(x, y, w, h, caret_ink, 1.0));
            let cw =
                text_field_cell_width(field, self.overlay_text_cell_width(), metrics.line_height);
            let slots = text_field_rects(field, cw);
            for (index, slot) in slots.into_iter().enumerate() {
                menu_areas.push(TextArea {
                    buffer: &self.search_segment_buffers[index],
                    left: if index == 1 { layout.text_left } else { slot.0 },
                    top: slot.1,
                    scale: 1.0,
                    bounds: TextBounds {
                        left: slot.0 as i32,
                        top: slot.1 as i32,
                        right: (slot.0 + slot.2) as i32,
                        bottom: (slot.1 + slot.3) as i32,
                    },
                    default_color: {
                        let color = slot_ink.unwrap_or_else(|| {
                            overlays::text_field_slot_color(
                                picker,
                                index,
                                theme,
                                fg,
                                &mut self.chrome_colors,
                            )
                        });
                        GColor::rgb(color.r, color.g, color.b)
                    },
                    custom_glyphs: &[],
                });
            }
            let placeholder = text_field::text_field_placeholder(field, cw);
            if !placeholder.is_empty() {
                let slot = slots[1];
                let color = overlays::picker_header_secondary_color(theme, &mut self.chrome_colors);
                menu_areas.push(TextArea {
                    buffer: &self.search_segment_buffers[TEXT_FIELD_PLACEHOLDER_SEGMENT],
                    left: layout.text_left,
                    top: slot.1,
                    scale: 1.0,
                    bounds: TextBounds {
                        left: slot.0 as i32,
                        top: slot.1 as i32,
                        right: (slot.0 + slot.2) as i32,
                        bottom: (slot.1 + slot.3) as i32,
                    },
                    default_color: GColor::rgb(color.r, color.g, color.b),
                    custom_glyphs: &[],
                });
            }
        }

        reveal_quads(&mut menu_q[field_quads_start..], overlay.motion.text_field);
        reveal_text(
            &mut menu_areas[field_areas_start..],
            overlay.motion.text_field,
        );

        let mut confirmation_surfaces = Vec::new();
        let mut confirmation_colors = None;
        let confirmation_quads_start = menu_q.len();
        let mut confirmation_backdrops = 0;
        if let (Some(dialog), Some(layout)) = (&overlay.confirm_dialog, &confirmation_layout) {
            // The recommended button, the link and the focus ring take an
            // accent that cannot be mistaken for the warning colour beside
            // them.
            let window_accent = self.ui_accent(cfg, theme);
            let accent = confirm::dialog_accent(theme, window_accent, dialog);
            let detail_colors = confirm::detail_colors(theme, accent);
            self.confirmation_text.prepare(
                &mut self.font_system,
                &family,
                layout,
                run_color(detail_colors.warning, overlay.motion.confirm.alpha()),
            );
            let rgba = |color: Rgb, alpha: f32| {
                [
                    color.r as f32 / 255.0,
                    color.g as f32 / 255.0,
                    color.b as f32 / 255.0,
                    alpha,
                ]
            };
            let black = Rgb::new(0, 0, 0);
            if sw > 0.0 && sh > 0.0 {
                let rounded_top_backdrop = tabbar.linux_rounded_top_corners
                    && tabbar.height > 0.0
                    && cfg.tab_bar_pos == kettle_config::TabBarPos::Top;
                confirmation_surfaces.push(modal_backdrop_surface(
                    rgba(black, 0.45),
                    rgba(black, 0.0),
                    (sw, sh),
                    self.scale,
                    rounded_top_backdrop,
                ));
                confirmation_backdrops = 1;
            }
            let mut shape = |rect: Rect4,
                             fill: Rgb,
                             alpha: f32,
                             stroke: Rgb,
                             stroke_alpha: f32,
                             radius: f32,
                             border: f32| {
                if rect.2 > 0.0 && rect.3 > 0.0 {
                    confirmation_surfaces.push(rounded_surface::RoundedSurface {
                        pos: [rect.0, rect.1],
                        size: [rect.2, rect.3],
                        fill: rgba(fill, alpha),
                        stroke: rgba(stroke, stroke_alpha),
                        params: [radius, border, 0.0, 0.0],
                    });
                }
            };
            shape(
                layout.rect,
                theme.background,
                1.0,
                confirm_dialog_border_color(theme),
                1.0,
                6.0 * layout.unit,
                layout.unit,
            );
            let foreground = confirm_dialog_text_color(theme);
            let mut colors = confirm::ConfirmTextColors {
                text: gc(foreground),
                link: gc(detail_colors.link),
                checkbox_check: gc(foreground),
                buttons: Vec::with_capacity(layout.buttons.len()),
            };
            let focus = confirm::focus_ring_color(theme, window_accent, dialog);
            let focus_ring = |rect: Rect4, grow: f32| {
                confirm::intersect(
                    (
                        rect.0 - grow,
                        rect.1 - grow,
                        rect.2 + grow * 2.0,
                        rect.3 + grow * 2.0,
                    ),
                    layout.rect,
                )
            };
            if let Some(detail) = &layout.detail {
                // The preview sits in an inset box, and each control token
                // in a chip: an outline and a faint fill mark it apart from
                // typed text without relying on its colour.
                shape(
                    detail.preview_rect,
                    detail_colors.preview_fill,
                    1.0,
                    confirm_dialog_border_color(theme),
                    1.0,
                    4.0 * layout.unit,
                    layout.unit,
                );
                for chip in self.confirmation_text.chips(layout) {
                    shape(
                        chip,
                        detail_colors.chip_fill,
                        1.0,
                        detail_colors.warning,
                        1.0,
                        3.0 * layout.unit,
                        layout.unit,
                    );
                }
                let link = detail.link_rect;
                if dialog.link_hovered && link.2 > 0.0 && link.3 > 0.0 {
                    shape(
                        focus_ring(link, 2.0 * layout.unit),
                        focus,
                        0.14,
                        black,
                        0.0,
                        4.0 * layout.unit,
                        0.0,
                    );
                    let underline_h = layout.unit.max(1.0);
                    menu_q.push(rect(
                        link.0,
                        link.1 + link.3 - underline_h,
                        link.2,
                        underline_h,
                        focus,
                        0.9,
                    ));
                }
                if layout.link_stop() == Some(dialog.focus_idx) && link.2 > 0.0 && link.3 > 0.0 {
                    shape(
                        focus_ring(link, 3.0 * layout.unit),
                        black,
                        0.0,
                        focus,
                        1.0,
                        5.0 * layout.unit,
                        2.0 * layout.unit,
                    );
                }
            }
            if let (Some(checked), Some(hit_rect), Some(box_rect)) =
                (dialog.dont_ask_again, layout.checkbox, layout.checkbox_box)
            {
                let (fill, stroke, check_ink) =
                    confirm::checkbox_colors(theme, accent, checked, dialog.dont_ask_again_hovered);
                shape(
                    box_rect,
                    fill,
                    1.0,
                    stroke,
                    1.0,
                    3.0 * layout.unit,
                    layout.unit,
                );
                if layout.checkbox_stop() == Some(dialog.focus_idx)
                    && hit_rect.2 > 0.0
                    && hit_rect.3 > 0.0
                {
                    shape(
                        focus_ring(hit_rect, 3.0 * layout.unit),
                        black,
                        0.0,
                        focus,
                        1.0,
                        4.0 * layout.unit,
                        2.0 * layout.unit,
                    );
                }
                colors.checkbox_check = gc(check_ink);
            }
            for (index, &rect) in layout.buttons.iter().enumerate() {
                let (fill, label) = confirm::button_colors(theme, accent, dialog, index);
                let stroke = color::with_min_contrast(fill, theme.background, 3.0);
                shape(rect, fill, 1.0, stroke, 1.0, 6.0 * layout.unit, layout.unit);
                if index == dialog.focus_idx && rect.2 > 0.0 && rect.3 > 0.0 {
                    shape(
                        focus_ring(rect, 4.0 * layout.unit),
                        black,
                        0.0,
                        focus,
                        1.0,
                        8.0 * layout.unit,
                        2.0 * layout.unit,
                    );
                }
                colors.buttons.push(gc(label));
            }
            for line in self.confirmation_text.underlines(layout, dialog) {
                let ink = match line.role {
                    confirm::TextRole::Button(index) => colors.buttons[index],
                    _ => colors.link,
                };
                shape(
                    line.rect,
                    Rgb::new(ink.r(), ink.g(), ink.b()),
                    1.0,
                    black,
                    0.0,
                    0.0,
                    0.0,
                );
            }
            confirmation_colors = Some(colors);
            if layout.max_scroll > 0 {
                let region = if layout.whole_scroll {
                    layout.rect
                } else {
                    layout.body_rect
                };
                let color = color::with_min_contrast(theme.foreground, theme.background, 3.0);
                if layout.scroll_offset > 0 {
                    shape(
                        confirm::intersect(
                            (
                                region.0 + region.2 - 20.0 * layout.unit,
                                region.1,
                                20.0 * layout.unit,
                                2.0 * layout.unit,
                            ),
                            region,
                        ),
                        color,
                        1.0,
                        black,
                        0.0,
                        0.0,
                        0.0,
                    );
                }
                if layout.scroll_offset < layout.max_scroll {
                    shape(
                        confirm::intersect(
                            (
                                region.0 + region.2 - 20.0 * layout.unit,
                                region.1 + region.3 - 2.0 * layout.unit,
                                20.0 * layout.unit,
                                2.0 * layout.unit,
                            ),
                            region,
                        ),
                        color,
                        1.0,
                        black,
                        0.0,
                        0.0,
                        0.0,
                    );
                }
            }
        }
        let mut confirmation_areas = match (&confirmation_layout, &confirmation_colors) {
            (Some(layout), Some(colors)) => self.confirmation_text.areas(layout, colors),
            _ => Vec::new(),
        };
        {
            // The backdrop dims in place; the dialog moves.
            let reveal = overlay.motion.confirm;
            let (backdrop, dialog) = confirmation_surfaces.split_at_mut(confirmation_backdrops);
            reveal_surfaces(backdrop, reveal, true);
            reveal_surfaces(dialog, reveal, false);
            reveal_quads(&mut menu_q[confirmation_quads_start..], reveal);
            reveal_text(&mut confirmation_areas, reveal);
        }

        let label_count = self.card_scene.labels.len();
        if self.card_label_buffers.len() < label_count {
            self.card_label_buffers.resize_with(label_count, || {
                TextBuffer::new(&mut self.font_system, metrics)
            });
        }
        if self.card_label_texts.len() < label_count {
            self.card_label_texts.resize_with(label_count, String::new);
        }
        for (index, label) in self.card_scene.labels.iter().enumerate() {
            let [_, _, width, height] = label.rect;
            let scale = label.scale;
            // Guard against IEEE-754 rounding (e.g., 5.9999995 -> 6) so exact
            // 6-column gutter labels like "Kettle" never truncate to "Kett…".
            let columns = (width / (cw * scale).max(1.0) + 1e-3).floor().max(1.0) as usize;
            let text = fit_single_line_label(&label.text(), columns);
            let buffer = &mut self.card_label_buffers[index];
            buffer.set_metrics(metrics);
            buffer.set_wrap(Wrap::None);
            buffer.set_size(Some(width / scale), Some(height / scale));
            if self.card_label_texts[index] != text {
                buffer.set_text(
                    &text,
                    &Attrs::new().family(Family::Name(&family)),
                    Shaping::Advanced,
                    None,
                );
                self.card_label_texts[index] = text;
            }
            buffer.shape_until_scroll(&mut self.font_system, false);
        }
        let card_areas: Vec<TextArea> = if self.card_scene.labels.is_empty() {
            Vec::new()
        } else {
            let card_palette = self
                .chrome_colors
                .completion(theme, self.ui_accent(cfg, theme));
            let card_primary = resolved_cell_foreground_cached(
                card_palette.label,
                card_palette.panel_bg,
                CellHighlight::None,
                (false, false),
                cfg,
                theme,
                &mut self.minimum_contrast_cache,
            );
            let card_muted_base = if theme.foreground == theme.background {
                theme.foreground
            } else {
                self.chrome_colors.muted(theme.foreground, theme.background)
            };
            let card_muted = resolved_cell_foreground_cached(
                card_muted_base,
                theme.background,
                CellHighlight::None,
                (false, false),
                cfg,
                theme,
                &mut self.minimum_contrast_cache,
            );
            self.card_scene
                .labels
                .iter()
                .enumerate()
                .map(|(index, label)| {
                    let [x, y, width, height] = label.rect;
                    let ink_width =
                        display_width(&self.card_label_texts[index]) as f32 * cw * label.scale;
                    let ink = match label.color {
                        card_scene::CardLabelColor::Primary => card_primary,
                        card_scene::CardLabelColor::Muted => card_muted,
                        card_scene::CardLabelColor::OnDarkScrim => Rgb::new(255, 255, 255),
                    };
                    TextArea {
                        buffer: &self.card_label_buffers[index],
                        left: x + ((width - ink_width) * 0.5).max(0.0),
                        top: y + (height - metrics.line_height * label.scale).max(0.0) * 0.5,
                        scale: label.scale,
                        bounds: TextBounds {
                            left: x.ceil() as i32,
                            top: y.ceil() as i32,
                            right: (x + width).floor() as i32,
                            bottom: (y + height).floor() as i32,
                        },
                        default_color: GColor::rgb(ink.r, ink.g, ink.b),
                        custom_glyphs: &[],
                    }
                })
                .collect()
        };

        // Skip the whole-viewport glyphon `prepare` when nothing that feeds the
        // text renderers changed this frame. `prepare` re-encodes EVERY visible
        // glyph's vertices + does atlas housekeeping; on an idle repaint (a
        // cursor blink, a bell-flash decay, a focus-dim toggle) the text is
        // byte-identical, so we re-render the cached vertex buffers as-is and
        // only rebuild/upload the cheap quad list. Skipping is conservative.
        // ANY pane row reshape in legacy mode (where pane text is a glyphon
        // area), ANY chrome label or damage-key change, or an open text
        // overlay without its own damage key forces the prepare, so a stale
        // frame is impossible. `atlas.trim()` (below) is gated the same
        // way, because trimming without a following prepare would clear the
        // in-use set and let a later prepare evict still-displayed glyphs out
        // from under the cached vertices.
        let non_context_text_overlay_open = text_overlay_requires_continuous_prepare(overlay);
        let overlay_open = non_context_text_overlay_open || overlay.context_menu.is_some();
        let chrome_hash = {
            use std::hash::{Hash, Hasher};
            let mut h = std::hash::DefaultHasher::new();
            self.card_label_texts[..label_count].hash(&mut h);
            prepared_text_areas_damage_key(&card_areas).hash(&mut h);
            self.pane_titlebar_texts.hash(&mut h);
            self.tab_texts.hash(&mut h);
            self.header_title_key.hash(&mut h);
            for segment in &tabbar.segments {
                segment.hint.as_ref().map(|(_, text)| text).hash(&mut h);
            }
            tabbar.peek_badges.len().hash(&mut h);
            for badge in &tabbar.peek_badges {
                badge.idx.hash(&mut h);
                badge.label.hash(&mut h);
                badge.alpha.to_bits().hash(&mut h);
                badge.rect.0.to_bits().hash(&mut h);
                badge.rect.1.to_bits().hash(&mut h);
                badge.rect.2.to_bits().hash(&mut h);
                badge.rect.3.to_bits().hash(&mut h);
            }
            self.tabbar_text.hash(&mut h);
            self.status_bar_text.hash(&mut h);
            self.tab_close_text.hash(&mut h);
            self.new_tab_arrow_text.hash(&mut h);
            tabbar.tooltip.hash(&mut h);
            tabbar.tooltip_suffix.hash(&mut h);
            self.tab_tooltip_fit.hash(&mut h);
            self.scroll_left_text.hash(&mut h);
            self.scroll_right_text.hash(&mut h);
            self.resize_overlay_text.hash(&mut h);
            // Retained buffers keep their addresses: hash what they show.
            for (text, _) in &scrollback_texts {
                text.hash(&mut h);
            }
            self.update_toast_text.hash(&mut h);
            self.ime_text.hash(&mut h);
            for status in &overlay.pane_statuses {
                status.text.hash(&mut h);
            }
            prepared_text_areas_damage_key(&areas).hash(&mut h);
            prepared_text_areas_damage_key(&ime_areas).hash(&mut h);
            // Completion buffers are retained while the card is static. Hash
            // both their geometry and their shaped source strings: glyphon
            // keeps each buffer at the same address when a same-size candidate
            // list changes, so the text-area identity alone cannot detect new
            // labels or descriptions.
            prepared_text_areas_damage_key(&menu_areas).hash(&mut h);
            field_layout
                .as_ref()
                .and_then(|(_, _, _, _, _, key)| *key)
                .hash(&mut h);
            menu_level_areas.len().hash(&mut h);
            for areas in &menu_level_areas {
                prepared_text_areas_damage_key(areas).hash(&mut h);
            }
            prepared_text_areas_damage_key(&confirmation_areas).hash(&mut h);
            self.confirmation_text.key().hash(&mut h);
            bytemuck::cast_slice::<rounded_surface::RoundedSurface, u8>(&settings_surfaces)
                .hash(&mut h);
            bytemuck::cast_slice::<rounded_surface::RoundedSurface, u8>(&confirmation_surfaces)
                .hash(&mut h);
            completion_text_damage_key(
                &self.completion_header_text,
                &self.completion_count_text,
                &self.completion_texts,
                &self.completion_description_texts,
                &self.completion_spans,
                &self.completion_selected,
                &self.completion_emphasis_colors,
            )
            .hash(&mut h);
            self.media_receipt_title_text.hash(&mut h);
            self.media_receipt_detail_text.hash(&mut h);
            prepared_text_areas_damage_key(&lane_areas).hash(&mut h);
            prepared_text_areas_damage_key(&viewer_areas).hash(&mut h);
            // Retained like the receipt's: a buffer keeps its address when
            // the viewer moves to another item, so hash what it shows.
            for lane in &overlay.media_lanes {
                lane.pane.hash(&mut h);
                if let Some(text) = self.lane_texts.get(&lane.pane) {
                    text.shaped().hash(&mut h);
                }
            }
            if let Some(menu) = overlay.context_menu.as_ref() {
                let accent = self.ui_accent(cfg, theme);
                let linear = self.config.format.is_srgb();
                let alpha = overlay.motion.menu.alpha();
                for (index, row) in menu.rows.iter().enumerate() {
                    let matched = overlays::menu_match_color(
                        overlays::menu_row_selected(menu, index),
                        theme,
                        accent,
                        &mut self.chrome_colors,
                        linear,
                    );
                    overlays::menu_match_key(row, matched, alpha).hash(&mut h);
                }
            }
            for parent in &overlay.context_menu_parents {
                context_menu_text_damage_key(Some(parent), theme.foreground, theme.background)
                    .hash(&mut h);
            }
            // Footer lines keep their buffers when only their colours change.
            self.theme_footer_key.hash(&mut h);
            context_menu_text_damage_key(
                overlay.context_menu.as_ref(),
                theme.foreground,
                theme.background,
            )
            .hash(&mut h);
            h.finish()
        };
        let chrome_changed = chrome_hash != self.last_chrome_hash;
        self.last_chrome_hash = chrome_hash;
        // A built-in glyph under the block cursor. The pane emits the same
        // cell with the same mask, so the cursor only looks up the slot the
        // pane resolved and never allocates: an allocation here, after the
        // upload, could evict a slot the uploaded pane instances still draw.
        let cursor_glyph = builtin_cursor.and_then(|cell| {
            let clip = self.pending_cursor_glyph.as_ref()?.clip;
            let slot = self
                .glyph_pipeline
                .resident(cell.key(self.builtin_strokes)?)?;
            let instance = builtin_glyph_at(&cell, slot);
            let rect = [clip.0, clip.1, clip.2, clip.3];
            let pane = self.glyph_clips.iter().find(|pane| pane.rect == rect)?;
            // Retain the uploaded index across visibility changes and cursor moves;
            // only the pane's copy is omitted while its cursor copy draws.
            let index = (pane.start..pane.start + pane.count).find(|&index| {
                let glyph = &self.glyph_instances[index as usize];
                glyph.pos == instance.pos
                    && glyph.size == instance.size
                    && glyph.uv == instance.uv
                    && glyph.kind == instance.kind
            })?;
            Some((vec![instance], rect, index..index + 1))
        });
        // An emoji cluster under the block cursor: the very instances the
        // pane uploaded, so the cursor cannot resize, crop or move it. A
        // monochrome image in it takes the cursor's text colour. A cell the
        // pane did not draw as an emoji cluster (a replacement character, a
        // missing glyph) keeps the glyphon cursor pass.
        let emoji_cursor = cursor_glyph
            .is_none()
            .then(|| {
                let cursor = self.pending_cursor_glyph.as_ref()?;
                terminal::emoji_cursor_images(
                    &self.emoji_cells,
                    &self.glyph_instances,
                    cursor.emoji?,
                    cursor.color,
                )
            })
            .flatten();
        self.cursor_emoji_bounds = emoji_cursor.as_ref().and_then(|(glyphs, _, _)| {
            let x0 = glyphs.iter().map(|g| g.pos[0]).reduce(f32::min)?;
            let y0 = glyphs.iter().map(|g| g.pos[1]).reduce(f32::min)?;
            let x1 = glyphs
                .iter()
                .map(|g| g.pos[0] + g.size[0])
                .reduce(f32::max)?;
            let y1 = glyphs
                .iter()
                .map(|g| g.pos[1] + g.size[1])
                .reduce(f32::max)?;
            Some([x0, y0, x1 - x0, y1 - y0])
        });
        if self.cursor_emoji_bounds.is_some() {
            self.cursor_mark_images.clear();
            if let Some(marks) = self.cursor_marks.as_mut() {
                marks.hide();
            }
        }
        let cursor_glyph = cursor_glyph.or(emoji_cursor);
        self.glyph_pipeline.set_cursor(
            self.device.handle(),
            cursor_glyph
                .as_ref()
                .map(|(glyphs, rect, range)| (glyphs.as_slice(), *rect, range.clone())),
        );
        // When the cursor moves to a DIFFERENT glyph, force the main prepare so
        // that glyph is freshly resident in the atlas before the cursor pass
        // reuses its bitmap (otherwise the 1-glyph cursor prepare could be the
        // one that grows/repacks the atlas, invalidating the cached pane
        // vertices we're about to re-render). A char change almost always
        // coincides with a content change (so the prepare runs anyway); this
        // only adds a prepare for the rare move-without-output case.
        // A cursor glyph that rasterizes anything can be the allocation that
        // grows or evicts the shared atlas, at any new character, emoji
        // presentation, colour or subpixel position, and grid output no longer
        // prepares the chrome on its own. So a visible cursor glyph never
        // prepares alone: whenever its key changes, the chrome and pane text
        // that share the atlas are prepared with it. Only an ordinary space
        // or an empty cell is known to rasterize nothing (other whitespace,
        // such as U+1680 OGHAM SPACE MARK, can draw a stroke), and a blink
        // leaves the key as it was.
        let cursor_metrics = pane_metrics(self.metrics.font_size, self.cell_h);
        let cursor_glyph_key =
            cursor_glyph_damage_key(self.pending_cursor_glyph.as_ref(), cursor_metrics, &family);
        let pane_emoji_cursor = self.cursor_emoji_bounds.is_some();
        let cursor_glyph_changed = self
            .cursor_glyph_cache
            .changed(cursor_glyph_key, pane_emoji_cursor);
        // A built-in cursor glyph is drawn from the glyph pipeline's atlas,
        // so it cannot grow glyphon's.
        let cursor_char_changed = cursor_glyph_changed
            && self
                .pending_cursor_glyph
                .as_ref()
                .is_some_and(|c| c.builtin.is_none() && c.text != " " && c.text != "\0");
        // The frame an overlay CLOSES (`overlay_open` flips true→false) must
        // still prepare once, or the closed panel's cached text vertices keep
        // rendering until the next keystroke. Open overlays are covered above;
        // this covers the close edge.
        let overlay_changed = overlay_open != self.last_overlay_open;
        self.last_overlay_open = overlay_open;
        // In the default grid mode the glyph pipeline draws pane text from its
        // own atlas, behind its own gate below, so output leaves every glyphon
        // vertex as it was. Preparing anyway would rewrite the chrome's
        // unchanged vertices through the queue on every frame of output.
        let glyphon_pane_text_changed =
            any_pane_text_changed && cfg.text_renderer == TextRendererMode::Legacy;
        let need_prepare = self.text_prepare_dirty
            || glyphon_pane_text_changed
            || chrome_changed
            || text_layout_changed
            || non_context_text_overlay_open
            || cursor_char_changed
            || overlay_changed;
        let need_cursor_prepare = self.pending_cursor_glyph.is_some()
            && builtin_cursor.is_none()
            && (need_prepare || cursor_glyph_changed);
        // The glyphon cursor vertices are not refreshed while the cursor sits
        // on a built-in glyph, so they must not be trusted afterwards.
        if cursor_glyph_key.is_none() || builtin_cursor.is_some() {
            self.cursor_glyph_cache.clear();
            self.cursor_mark_images.clear();
            if let Some(marks) = self.cursor_marks.as_mut() {
                marks.hide();
            }
        }
        let preparing_text = need_prepare || need_cursor_prepare;
        if preparing_text {
            // Every glyphon renderer shares the atlas. Arm the retry latch even
            // for a cursor-only prepare so a partial atlas mutation cannot
            // leave otherwise-retained pane or menu vertices looking current.
            self.text_prepare_dirty = true;
        }
        if need_prepare {
            // Glyph rasterization into the atlas and vertex upload.
            kettle_core::profile_span!("text_prepare");
            self.chrome_prepares += 1;
            self.text_prepares += 1;
            // Buffer and damage caches above have already advanced to this
            // frame. Any `?` return leaves the retry latch set for the next
            // redraw.
            self.text_renderer.prepare(
                self.device.handle(),
                &mut self.font_system,
                &mut self.atlas,
                &self.viewport,
                areas,
                &mut self.swash,
            )?;
            if !ime_areas.is_empty() || self.ime_prepared {
                self.chrome_prepares += 1;
                self.text_prepares += 1;
                let has_preedit = !ime_areas.is_empty();
                self.ime_text_renderer.prepare(
                    self.device.handle(),
                    &mut self.font_system,
                    &mut self.atlas,
                    &self.viewport,
                    ime_areas,
                    &mut self.swash,
                )?;
                self.ime_prepared = has_preedit;
            }
            // Second TextRenderer prepare, for the menu pass (context menu,
            // settings, completion, and other top-layer text). Empty
            // `menu_areas` is fine; glyphon's prepare handles a zero-area
            // batch as a no-op.
            self.chrome_prepares += 1;
            self.text_prepares += 1;
            if !card_areas.is_empty() || self.card_labels_prepared {
                self.chrome_prepares += 1;
                self.text_prepares += 1;
                let has_labels = !card_areas.is_empty();
                self.card_text_renderer.prepare(
                    self.device.handle(),
                    &mut self.font_system,
                    &mut self.atlas,
                    &self.viewport,
                    card_areas,
                    &mut self.swash,
                )?;
                self.card_labels_prepared = has_labels;
            }
            if !lane_areas.is_empty() || self.lane_labels_prepared {
                self.chrome_prepares += 1;
                self.text_prepares += 1;
                let has_labels = !lane_areas.is_empty();
                self.lane_text_renderer.prepare(
                    self.device.handle(),
                    &mut self.font_system,
                    &mut self.atlas,
                    &self.viewport,
                    lane_areas,
                    &mut self.swash,
                )?;
                self.lane_labels_prepared = has_labels;
            }
            if !viewer_areas.is_empty() || self.viewer_labels_prepared {
                self.chrome_prepares += 1;
                self.text_prepares += 1;
                let has_labels = !viewer_areas.is_empty();
                self.viewer_text_renderer.prepare(
                    self.device.handle(),
                    &mut self.font_system,
                    &mut self.atlas,
                    &self.viewport,
                    viewer_areas,
                    &mut self.swash,
                )?;
                self.viewer_labels_prepared = has_labels;
            }
            if !confirmation_areas.is_empty() || self.confirmation_labels_prepared {
                self.chrome_prepares += 1;
                self.text_prepares += 1;
                let has_labels = !confirmation_areas.is_empty();
                self.confirmation_text_renderer.prepare(
                    self.device.handle(),
                    &mut self.font_system,
                    &mut self.atlas,
                    &self.viewport,
                    confirmation_areas,
                    &mut self.swash,
                )?;
                self.confirmation_labels_prepared = has_labels;
            }
            self.menu_text_renderer.prepare(
                self.device.handle(),
                &mut self.font_system,
                &mut self.atlas,
                &self.viewport,
                menu_areas,
                &mut self.swash,
            )?;
            // One renderer per open menu level, drawn between that level's
            // chrome and the next level. Renderers past the open levels are
            // kept for reuse and are not drawn.
            while self.menu_level_text.len() < menu_level_areas.len() {
                self.menu_level_text
                    .push(TextRenderer::new(&mut self.atlas, self.device.handle()));
            }
            for (renderer, areas) in self.menu_level_text.iter_mut().zip(menu_level_areas) {
                self.chrome_prepares += 1;
                self.text_prepares += 1;
                renderer.prepare(
                    self.device.handle(),
                    &mut self.font_system,
                    &mut self.atlas,
                    &self.viewport,
                    areas,
                    &mut self.swash,
                )?;
            }
        }
        // Prepare the focused solid-block cursor's inverted glyph only when its
        // text/position/style changed. A main text prepare also forces this tiny
        // prepare because both renderers share an atlas that may have repacked.
        // Menu-highlight and other quad-only frames reuse retained vertices.
        if let Some((gx, gy, gcolor, gclip, gtext, gattrs, baseline, gmarks)) = self
            .pending_cursor_glyph
            .as_ref()
            .map(|c| {
                (
                    c.x,
                    c.y,
                    c.color,
                    c.clip,
                    c.text.as_str(),
                    c.attrs.as_attrs(),
                    c.row_baseline,
                    c.marks.as_slice(),
                )
            })
            .filter(|_| need_cursor_prepare && self.cursor_emoji_bounds.is_none())
        {
            self.cursor_glyph_buffer.set_metrics(cursor_metrics);
            // The cursor draws its own glyph last, over the pane's, so it has
            // to reach the same answer the pane did. Both halves matter: skip
            // the override and it paints a colour square over a text circle;
            // ignore the cell's variation selector and it paints a text circle
            // over the colour square the user explicitly asked for.
            self.cursor_glyph_buffer
                .set_text(gtext, &gattrs, Shaping::Advanced, None);
            // Shaped left to right like the pane row it overdraws: the cell
            // already holds its mirrored or joined form.
            for line in &mut self.cursor_glyph_buffer.lines {
                line.set_ltr_override(true);
            }
            self.cursor_glyph_buffer
                .shape_until_scroll(&mut self.font_system, false);
            let (left, top, scale) = fonts::emoji_cursor_transform(
                &self.cursor_glyph_buffer,
                &mut self.font_system,
                &mut self.swash,
                (gx, gy, gclip.2, self.cell_h),
            )
            .unwrap_or_else(|| {
                (
                    gx,
                    cursor_glyph_top(gy, baseline, &self.cursor_glyph_buffer),
                    1.0,
                )
            });
            let bounds = TextBounds {
                left: gclip.0 as i32,
                top: gclip.1 as i32,
                right: (gclip.0 + gclip.2) as i32,
                bottom: (gclip.1 + gclip.3) as i32,
            };
            // Moved marks and joined Arabic cells reuse the pane's positioned
            // masks and connectors as custom glyphs (see `cursor_marks`).
            let marked = !gmarks.is_empty() && scale == 1.0;
            let area = TextArea {
                buffer: &self.cursor_glyph_buffer,
                left,
                top,
                scale,
                bounds,
                default_color: GColor::rgb(gcolor.r, gcolor.g, gcolor.b),
                custom_glyphs: &[],
            };
            self.text_prepares += 1;
            self.cursor_glyph_renderer.prepare(
                self.device.handle(),
                &mut self.font_system,
                &mut self.atlas,
                &self.viewport,
                (!marked).then_some(area),
                &mut self.swash,
            )?;
            self.cursor_mark_images.clear();
            if marked {
                if self
                    .cursor_marks
                    .as_ref()
                    .is_none_or(|marks| !marks.has_room(gmarks))
                {
                    self.cursor_marks = Some(cursor_marks::CursorMarks::new(
                        self.device.handle(),
                        &self.glyphon_cache,
                        self.config.format,
                        &mut self.font_system,
                    ));
                }
                if let Some(marks) = self.cursor_marks.as_mut() {
                    self.text_prepares += 1;
                    marks.prepare(
                        self.device.handle(),
                        &mut self.font_system,
                        &mut self.swash,
                        &self.viewport,
                        gmarks,
                        GColor::rgb(gcolor.r, gcolor.g, gcolor.b),
                        bounds,
                    )?;
                }
                self.cursor_mark_images
                    .extend(gmarks.iter().map(|image| image.rect));
            } else if let Some(marks) = self.cursor_marks.as_mut() {
                marks.hide();
            }
            // Commit the retained-vertex key only after prepare succeeds. A
            // transient atlas/device error must retry rather than treating
            // stale vertices as current on the next frame.
            self.cursor_glyph_cache.record(cursor_glyph_key, false);
        }
        if pane_emoji_cursor {
            // This key describes the pane images, not glyphon vertices. The
            // backend comparison above forces a prepare when switching back.
            self.cursor_glyph_cache.record(cursor_glyph_key, true);
        }
        if preparing_text {
            self.text_prepare_dirty = false;
        }
        self.pane_bases
            .upload(self.device.handle(), [sw, sh], &pane_bases);
        self.quads.upload(self.device.handle(), [sw, sh], &quads);
        self.pane_dimming
            .upload(self.device.handle(), [sw, sh], &pane_dim);
        self.text_decorations
            .upload(self.device.handle(), [sw, sh], &decorations);
        self.ime_quads
            .upload(self.device.handle(), [sw, sh], &ime_q);
        self.pane_outlines
            .upload(self.device.handle(), [sw, sh], &pane_outlines);
        // Return the scratch to the pool (keeps its capacity for next
        // frame). Last use of `quads` is the upload just above.
        self.quad_scratch = quads;
        // Wallpaper goes into its own back pipeline; inline images into
        // `imgs`. Prepare all layers before uploading: protect their complete
        // draw lists, transfer only needed exact-size retired textures, and
        // release the rest before admitting new allocations.
        self.card_base
            .upload(self.device.handle(), [sw, sh], &self.card_scene.base);
        self.card_cursors
            .upload(self.device.handle(), [sw, sh], &self.card_scene.cursors);
        self.card_decoration
            .upload(self.device.handle(), [sw, sh], &self.card_scene.decoration);
        self.bg_imgs
            .prepare_frame(self.device.handle(), wallpaper.as_slice());
        self.imgs.prepare_frame(self.device.handle(), &img_items);
        self.media_receipt_img
            .prepare_frame(self.device.handle(), media_receipt_item.as_slice());
        if self.lane_img.is_none() && !lane_items.is_empty() {
            // Preview pressure cannot prevent a frame: without room a lane
            // paints its frame and text, and tries again next frame.
            self.lane_img = self.card_image_shared.layer_with_instance_limit(
                self.device.handle(),
                kettle_core::GraphicsBudget::previews(),
                MAX_LANE_IMAGES,
            );
        }
        if let Some(lanes) = &mut self.lane_img {
            lanes.prepare_frame(self.device.handle(), &lane_items);
        }
        if self.viewer_img.is_none() && !viewer_items.is_empty() {
            self.viewer_img = self.card_image_shared.layer_with_instance_limit(
                self.device.handle(),
                kettle_core::GraphicsBudget::previews(),
                2,
            );
        }
        if let Some(viewer) = &mut self.viewer_img {
            viewer.prepare_frame(self.device.handle(), &viewer_items);
        }
        let wallpaper_upload_complete =
            self.bg_imgs
                .upload_retained(self.device.handle(), [sw, sh], wallpaper.as_slice());
        opaque_wallpaper_covers_surface &= wallpaper_upload_complete;
        // Refresh the procedural starfield's per-frame uniform (just
        // resolution + the continuous `time` clock; the look is baked into the
        // shader) when it's the active wallpaper.
        if matches!(
            cfg.background_type,
            kettle_config::BackgroundType::Starfield
        ) {
            let clock = background_clock(self.background_held, self.starfield_started);
            self.starfield.upload(
                self.device.handle(),
                [sw, sh],
                starfield_time(cfg.background_animation, clock),
            );
        }
        self.imgs.upload(self.device.handle(), [sw, sh], &img_items);
        self.media_receipt_img.upload(
            self.device.handle(),
            [sw, sh],
            media_receipt_item.as_slice(),
        );
        if let Some(lanes) = &mut self.lane_img {
            lanes.upload(self.device.handle(), [sw, sh], &lane_items);
        }
        self.lane_quads
            .upload(self.device.handle(), [sw, sh], &lane_q);
        if let Some(viewer) = &mut self.viewer_img {
            viewer.upload(self.device.handle(), [sw, sh], &viewer_items);
        }
        self.animation_slots = animation_slots;
        self.viewer_quads
            .upload(self.device.handle(), [sw, sh], &viewer_q);
        if let Some(viewer) = overlay.media_viewer_rect {
            quad::exclude_rect(&mut over, viewer);
        }
        self.overlay_quads
            .upload(self.device.handle(), [sw, sh], &over);
        let mut all_rounded = Vec::with_capacity(
            self.card_scene.surfaces.len()
                + transport_surfaces.len()
                + viewer_bg_surfaces.len()
                + viewer_transport_surfaces.len()
                + receipt_surfaces.len()
                + settings_surfaces.len()
                + confirmation_surfaces.len(),
        );
        self.card_surface_count = self.card_scene.surfaces.len() as u32;
        all_rounded.extend_from_slice(&self.card_scene.surfaces);
        self.transport_surface_count = transport_surfaces.len() as u32;
        all_rounded.extend_from_slice(&transport_surfaces);
        self.viewer_bg_surface_count = viewer_bg_surfaces.len() as u32;
        all_rounded.extend_from_slice(&viewer_bg_surfaces);
        self.viewer_transport_surface_count = viewer_transport_surfaces.len() as u32;
        all_rounded.extend_from_slice(&viewer_transport_surfaces);
        self.settings_surface_count = (receipt_surfaces.len() + settings_surfaces.len()) as u32;
        all_rounded.extend_from_slice(&receipt_surfaces);
        all_rounded.extend_from_slice(&settings_surfaces);
        all_rounded.extend_from_slice(&confirmation_surfaces);
        self.rounded_surfaces
            .upload(self.device.handle(), [sw, sh], &all_rounded);
        self.toast_surfaces
            .upload(self.device.handle(), [sw, sh], &toast_surfaces);
        self.menu_surfaces
            .upload(self.device.handle(), [sw, sh], &menu_surfaces);
        self.menu_swatch_surfaces
            .upload(self.device.handle(), [sw, sh], &menu_swatches);
        self.menu_level_draws = menu_level_draws;
        self.menu_quads
            .upload(self.device.handle(), [sw, sh], &menu_q);

        let target_size = [self.config.width.max(1), self.config.height.max(1)];
        let scene_is_opaque = final_scene_is_uniformly_opaque(cfg, opaque_wallpaper_covers_surface);
        let needs_presentation =
            needs_postmultiplied_presentation(self.config.alpha_mode, scene_is_opaque);
        // What this frame's scene pass draws, kept once the frame is on screen
        // for a cursor-layer hand-off (`present_cursor_patch`).
        let scene_facts = cursor_patch::SceneFacts {
            target_size,
            cursor_on: overlay.cursor_visible,
            translucent: self.config.alpha_mode != wgpu::CompositeAlphaMode::Opaque
                && !scene_is_opaque,
            alpha_mode: self.config.alpha_mode,
            background: cfg.theme.background,
            background_type: cfg.background_type,
        };
        let screenshot_request = self.pending_screenshot.take().and_then(|request| {
            if request.is_cancelled() {
                Self::complete_screenshot_error(
                    request,
                    "screenshot request was cancelled".to_string(),
                );
                None
            } else {
                Some(request)
            }
        });
        if !needs_presentation {
            // A target retained from a previous translucent configuration or
            // animation frame should not keep a full-surface texture charged
            // while the completed scene is provably alpha 1 everywhere.
            self.presentation.discard_target();
        }

        // Borrowed, not cloned: this runs every GPU frame.
        let gpu = match &self.device {
            RenderDevice::Gpu(gpu) => gpu,
            RenderDevice::Cpu(_) => {
                return self.submit_cpu_frame(
                    backend::CpuFrameRequest {
                        target_size,
                        cursor_on: overlay.cursor_visible,
                        needs_presentation,
                        need_prepare,
                        scene_facts,
                        screenshot: screenshot_request,
                    },
                    cfg,
                    pre_present,
                );
            }
        };
        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("kettle-encoder"),
            });
        // Screenshot capture owns an offscreen render. Do this before touching
        // the swapchain: Metal intentionally refuses `nextDrawable` for an
        // occluded NSWindow, but a control-plane screenshot still has a complete
        // terminal scene to render. The extra pass exists only for a capture;
        // ordinary visible frames retain their previous single-pass path.
        let prepared_screenshot = if let Some(request) = screenshot_request {
            match self.create_screenshot_target(target_size) {
                Ok(capture) => {
                    if let Err(error) = self.encode_gpu_scene_pass(
                        &capture.view,
                        target_size,
                        cfg,
                        overlay.cursor_visible,
                        None,
                        &mut encoder,
                    ) {
                        Self::complete_screenshot_error(
                            request,
                            format!("screenshot render failed: {error}"),
                        );
                        return Err(error);
                    }
                    Some(Ok(self.prepare_texture_screenshot(
                        capture,
                        request,
                        &mut encoder,
                        true,
                    )))
                }
                Err(error) => {
                    Self::complete_screenshot_error(request, error);
                    None
                }
            }
        } else {
            None
        };

        let Some(acquired) = self
            .surface
            .as_ref()
            .map(wgpu::Surface::get_current_texture)
        else {
            // Headless (tests): the offscreen capture is the whole frame.
            self.submit_offscreen_screenshot(encoder, prepared_screenshot);
            if need_prepare {
                self.atlas.trim();
            }
            // Test-only: a headless capture substitutes for a presented frame.
            // A production Occluded frame never grants a hand-off.
            self.last_scene = Some(scene_facts);
            self.commit_painted_cards();
            return Ok(FrameOutcome::Occluded);
        };
        let (frame, reconfigure_after_present) = match acquired {
            wgpu::CurrentSurfaceTexture::Success(t) => (t, false),
            // The frame is usable, but no longer matches the underlying
            // surface. Present it once, then refresh the swapchain before the
            // next acquire as required by wgpu 30's explicit outcome model.
            wgpu::CurrentSurfaceTexture::Suboptimal(t) => (t, true),
            // Occluded and Timeout are benign transient states, not device
            // loss. On macOS the Metal backend returns `Occluded` on every
            // acquire while the window is minimized/occluded (gfx-rs/wgpu#8309;
            // an occluded `nextDrawable` hangs ~1s, so the HAL short-circuits
            // before it). Treating that as a failure would falsely latch
            // `gpu_lost` for a minimized window with active output. Skip the
            // frame without reconfiguring; reconfiguring an occluded surface
            // can itself hang.
            wgpu::CurrentSurfaceTexture::Occluded => {
                self.submit_offscreen_screenshot(encoder, prepared_screenshot);
                if need_prepare {
                    self.atlas.trim();
                }
                return Ok(FrameOutcome::Occluded);
            }
            wgpu::CurrentSurfaceTexture::Timeout => {
                self.submit_offscreen_screenshot(encoder, prepared_screenshot);
                if need_prepare {
                    self.atlas.trim();
                }
                return Ok(FrameOutcome::RetryLater);
            }
            // Outdated means the existing surface is still valid but its
            // configuration no longer matches the window. Reconfigure that
            // surface, retain damage, and let the UI's bounded retry scheduler
            // decide when to acquire again.
            wgpu::CurrentSurfaceTexture::Outdated => {
                self.configure_surface();
                self.submit_offscreen_screenshot(encoder, prepared_screenshot);
                if need_prepare {
                    self.atlas.trim();
                }
                return Ok(FrameOutcome::RetryLater);
            }
            // wgpu 30 explicitly requires a Lost surface to be recreated with
            // Instance::create_surface; configuring the old object cannot
            // recover it. This is a per-window failure, not evidence that the
            // process-wide device shared by every renderer is lost.
            wgpu::CurrentSurfaceTexture::Lost => {
                self.submit_offscreen_screenshot(encoder, prepared_screenshot);
                if need_prepare {
                    self.atlas.trim();
                }
                return Ok(FrameOutcome::SurfaceLost);
            }
            // The uncaptured-error callback already logs the validation
            // details. Return an ordinary render error so the UI rebuilds this
            // renderer's retained resources on a bounded schedule rather than
            // consuming damage or escalating a healthy shared device.
            wgpu::CurrentSurfaceTexture::Validation => {
                self.submit_offscreen_screenshot(encoder, prepared_screenshot);
                if need_prepare {
                    self.atlas.trim();
                }
                return Err(anyhow!("surface acquisition validation error"));
            }
        };
        let surface_view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        // This texture is presentation-only. Allocate it only after the
        // compositor actually vends a drawable: an occluded screenshot has no
        // need for it, and a retained-image cap must not gate an independent
        // 6K transient capture. If visible presentation cannot allocate, still
        // submit the already encoded screenshot before scheduling recovery.
        if needs_presentation
            && !self.presentation.ensure_target(
                backend::DeviceRef::gpu(&gpu.device, &gpu.queue),
                target_size[0],
                target_size[1],
            )
        {
            self.submit_offscreen_screenshot(encoder, prepared_screenshot);
            if need_prepare {
                self.atlas.trim();
            }
            return Err(anyhow!(
                "GPU graphics budget exhausted while creating the presentation target"
            ));
        }
        let scene_view = if needs_presentation {
            self.presentation
                .gpu()
                .and_then(present::PresentationPipeline::scene_view)
                .expect("presentation target ensured after surface acquisition")
        } else {
            &surface_view
        };
        self.encode_gpu_scene_pass(
            scene_view,
            target_size,
            cfg,
            overlay.cursor_visible,
            None,
            &mut encoder,
        )?;
        if needs_presentation {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("kettle-presentation-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &surface_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if let Some(presentation) = self.presentation.gpu() {
                presentation.draw(&mut pass);
            }
        }
        kettle_core::profile_span!("gpu_submit_present");
        let submission = gpu.queue.submit(std::iter::once(encoder.finish()));
        self.dispatch_prepared_screenshot(prepared_screenshot, submission);
        pre_present();
        // The dispatch took `&mut self`, so borrow the queue again. Nothing
        // replaces `self.device`, so this is the context the frame used.
        let Some(gpu) = self.device.gpu() else {
            return Err(anyhow!("the GPU context went away before present"));
        };
        gpu.queue.present(frame);
        if reconfigure_after_present {
            self.configure_surface();
        }
        // Only trim when we prepared this frame (see the `need_prepare` gate):
        // trimming clears the glyph in-use set, so a trim with no following
        // prepare would let the next prepare evict glyphs the cached vertices
        // still point at.
        if need_prepare {
            self.atlas.trim();
        }
        self.frames_presented += 1;
        self.last_scene = Some(scene_facts);
        self.commit_painted_cards();
        Ok(FrameOutcome::Presented)
    }
}

#[cfg(test)]
mod shaped_row_tests;

#[cfg(test)]
mod pane_window_corner_tests;

#[cfg(test)]
mod broadcast_border_tests;

/// Underline styles must not render pixel-identical to a plain line. Pure
/// functions, no GPU needed.
#[cfg(test)]
mod underline_style_tests;

#[cfg(test)]
mod gpu_tests;

#[cfg(test)]
mod gpu_startup_tests;

#[cfg(test)]
mod present_mode_tests;

#[cfg(test)]
mod bidi_render_tests;

#[cfg(test)]
mod builtin_glyph_render_tests;

#[cfg(test)]
mod screenshot_demo_tests;

#[cfg(test)]
#[allow(
    clippy::field_reassign_with_default,
    reason = "stepwise field set reads more clearly than a 80-field struct literal here"
)]
mod pick_titlebar_bg_tests {
    use super::pick_titlebar_bg;
    use kettle_config::{Config, Rgb, Theme};

    /// Drift guard. The focused titlebar must NEVER fall
    /// through to the historic hardcoded `#c80003` Terminator red.
    ///
    /// Cascade order (`Config::resolved_accent` folds accent-color + the
    /// theme accent together):
    ///   1. explicit `title_transmit_bg_color = #hex`
    ///   2. `focused_split_color` (split-border override)
    ///   3. resolved accent = explicit `accent-color` → Peacock auto →
    ///      `theme.accent` (the theme's signature accent — Catppuccin Mocha's
    ///      mauve; `palette[4]` for themes without one)
    ///
    /// Unfocused panes use the theme-derived fallbacks pinned by the next two
    /// tests.
    #[test]
    fn focused_titlebar_uses_accent_cascade_when_unset() {
        let theme = Theme::by_name("Default"); // falls back to Catppuccin Mocha
        let mut cfg = Config::default();
        cfg.title_transmit_bg_color = None;
        cfg.focused_split_color = None;
        cfg.accent_color = None;
        // Default fallback is the theme's signature accent (Mocha mauve), not
        // the hardcoded `#c80003` red nor a bare `palette[4]`.
        let bg = pick_titlebar_bg(&cfg, &theme, cfg.resolved_accent(&theme), true, false);
        assert_eq!(bg, theme.accent);
        assert_eq!(
            theme.accent,
            Rgb::new(0xcb, 0xa6, 0xf7),
            "Mocha accent = mauve"
        );
        assert_ne!(
            bg,
            Rgb::new(0xc8, 0x00, 0x03),
            "the hardcoded Terminator red MUST NOT be the focused-titlebar fallback"
        );
        // 3. accent_color wins over the theme accent.
        let accent = Rgb::new(0x00, 0xaa, 0x00);
        cfg.accent_color = Some(accent);
        assert_eq!(
            pick_titlebar_bg(&cfg, &theme, cfg.resolved_accent(&theme), true, false),
            accent
        );
        // 2. focused_split_color wins over accent_color.
        let split = Rgb::new(0xff, 0x88, 0x00);
        cfg.focused_split_color = Some(split);
        assert_eq!(
            pick_titlebar_bg(&cfg, &theme, cfg.resolved_accent(&theme), true, false),
            split
        );
        // 1. explicit title_transmit_bg_color wins over all (preserves
        //    the Terminator-look pin for any user who set it).
        let pinned = Rgb::new(0xc8, 0x00, 0x03);
        cfg.title_transmit_bg_color = Some(pinned);
        assert_eq!(
            pick_titlebar_bg(&cfg, &theme, cfg.resolved_accent(&theme), true, false),
            pinned
        );
    }

    /// Unfocused + non-broadcast derives from the theme's surface
    /// `palette[8]`, not a hardcoded `#c0bebf` grey that clashes with dark
    /// themes like the Catppuccin Mocha default. An explicit
    /// `title-inactive-bg-color` still wins.
    #[test]
    fn unfocused_titlebar_derives_from_theme_surface() {
        let theme = Theme::by_name("Default");
        let mut cfg = Config::default();
        cfg.title_inactive_bg_color = None;
        assert_eq!(
            pick_titlebar_bg(&cfg, &theme, cfg.resolved_accent(&theme), false, false),
            theme.palette[8]
        );
        let pinned = Rgb::new(0x33, 0x33, 0x33);
        cfg.title_inactive_bg_color = Some(pinned);
        assert_eq!(
            pick_titlebar_bg(&cfg, &theme, cfg.resolved_accent(&theme), false, false),
            pinned
        );
    }

    /// Unfocused + broadcast mirrors the focused cascade
    /// (`title-receive-bg-color → resolved accent`), not a hardcoded `#0076c9`
    /// Terminator blue. The resolved accent defaults to the theme's signature
    /// accent (Mocha mauve). An explicit value still wins.
    #[test]
    fn broadcast_titlebar_derives_from_theme_accent() {
        let theme = Theme::by_name("Default"); // Catppuccin Mocha
        let mut cfg = Config::default();
        cfg.title_receive_bg_color = None;
        cfg.accent_color = None;
        assert_eq!(
            pick_titlebar_bg(&cfg, &theme, cfg.resolved_accent(&theme), false, true),
            theme.accent
        );
        // accent_color wins over the theme fallback.
        let accent = Rgb::new(0x12, 0x34, 0x56);
        cfg.accent_color = Some(accent);
        assert_eq!(
            pick_titlebar_bg(&cfg, &theme, cfg.resolved_accent(&theme), false, true),
            accent
        );
    }
}

/// Build the fullscreen modal backdrop quad, rounding top outer corners on
/// Linux CSD frames so dimming scrims never paint square notches past the header.
fn modal_backdrop_surface(
    fill: [f32; 4],
    stroke: [f32; 4],
    (sw, sh): (f32, f32),
    scale: f32,
    rounded_top: bool,
) -> rounded_surface::RoundedSurface {
    rounded_surface::RoundedSurface {
        pos: [0.0, 0.0],
        size: [sw, sh],
        fill,
        stroke,
        params: if rounded_top {
            [12.0 * scale, 0.0, rounded_surface::SHAPE_TOP_ROUNDED, 0.0]
        } else {
            [0.0, 0.0, 0.0, 0.0]
        },
    }
}

#[cfg(test)]
mod live_surface_dimension_tests;

#[cfg(test)]
mod cap_axis_cells_tests;

#[cfg(test)]
mod clamp_font_size_tests;

#[cfg(test)]
mod renderer_recovery_state_tests;

#[cfg(test)]
mod hidpi_scale_tests;

#[cfg(test)]
mod titlebar_glyph_fallback_tests;

#[cfg(test)]
mod pane_buffer_lifecycle_tests;

#[cfg(test)]
mod search_bar_tests;

#[cfg(test)]
mod chrome_contrast_sweep_tests;

#[cfg(test)]
mod scrollbar_tests;

#[cfg(test)]
mod completion_panel_tests;

#[cfg(test)]
mod startup_fonts_tests;

#[cfg(test)]
mod title_fit_tests;

#[cfg(test)]
mod settings_hit_test_tests;

#[cfg(test)]
mod background_image_geometry_tests;

#[cfg(test)]
mod inline_placement_budget_tests;

#[cfg(test)]
mod attributed_foreground_tests;

#[cfg(test)]
mod background_darkness_tests;

#[cfg(test)]
mod selection_row_span_tests;

#[cfg(test)]
mod run_attrs_tests;

#[cfg(test)]
mod settings_panel_cols_tests;

#[cfg(test)]
mod settings_reset_layout_tests;

#[cfg(test)]
mod settings_switch_tests;

#[cfg(test)]
mod text_layout_damage_tests;

#[cfg(test)]
mod glyph_cell_lock_tests;

#[cfg(test)]
mod mark_fallback_tests;

#[cfg(test)]
mod paragraph_separator_shaping_tests;

#[cfg(test)]
mod fallback_walk_tests;

#[cfg(test)]
mod emoji_shaping_tests;

#[cfg(test)]
mod emoji_fit_tests;

#[cfg(test)]
mod symbol_fit_tests;

#[cfg(test)]
mod theme_picker_tests;
#[cfg(test)]
mod update_toast_tests;

#[cfg(test)]
mod scrollback_pill_tests;

#[cfg(test)]
mod settings_hierarchy_tests;

#[cfg(test)]
mod settings_state_tests;
