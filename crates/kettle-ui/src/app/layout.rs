use super::*;

/// Terminator parity (`key_zoom_in` / `key_zoom_out` via
/// Ctrl+wheel): pure decision for whether the wheel notch should resize
/// the font.
///
///   * `ctrl` — Ctrl modifier held (the canonical zoom modifier across
///     gnome-terminal, Terminator, xterm-via-ctrl-shift-plus, etc.).
///   * `notches` — whole detents drained from `WheelAccum`; sign drives
///     the zoom direction, zero short-circuits. Deliberately detents and
///     not scaled lines: one physical notch must be one font step
///     regardless of `scroll-multiplier`, and a sub-detent touchpad event
///     must not zoom at all.
///   * `disabled` — `cfg.disable_mousewheel_zoom`. Opt-out for users
///     who scroll-zoom by accident (laptop touchpads + a Ctrl-meta
///     remap is a common collision).
///
/// Returns `Some(+1)` to grow, `Some(-1)` to shrink, `None` for no-op.
/// Extracted as a pure helper so the policy is unit-testable without
/// constructing a full App + winit event loop.
pub(super) fn should_zoom_font(ctrl: bool, notches: i32, disabled: bool) -> Option<i32> {
    if !ctrl || disabled || notches == 0 {
        None
    } else if notches > 0 {
        Some(1)
    } else {
        Some(-1)
    }
}

/// Fallback vertical-strip width used by layout helpers; production uses
/// cfg.tab_bar_width.
#[allow(dead_code)] // doc-only reference + layout-helper test fixture; production uses cfg.tab_bar_width
pub const VERTICAL_TAB_STRIP_W: f32 = 180.0;

/// Whether a font-size change shows the size chip: always, unless the user
/// turned the chip off. `after-first` only skips the window's first
/// placement, which a font change never is.
pub(super) fn font_size_chip_shown(mode: kettle_config::ResizeOverlayMode) -> bool {
    mode != kettle_config::ResizeOverlayMode::Never
}

/// The size chip's text after a font-size change, such as "Font size 14 ·
/// 80×24". The size is written as a person would: whole sizes without a
/// decimal separator, others to one decimal place with the language's
/// separator ("13.5", "13,5"). Settings shows the configured size rounded
/// to whole pixels, so it has no separator to match.
pub(super) fn font_size_chip_label(
    tr: &kettle_i18n::Translator,
    size: f32,
    (cols, rows): (usize, usize),
) -> String {
    let size = (size * 10.0).round() / 10.0;
    tr.font_size_chip(&tr.decimal(size), cols as u64, rows as u64)
}

/// After a font-size change the user asked for, the size chip names the new
/// size and the grid it leaves, `sized` as `(size, (cols, rows))`, unless
/// `resize-overlay = never` or there is no renderer to size. Screen readers
/// hear the same text.
pub(super) fn font_size_chip(
    ws: &mut WindowState,
    (mode, tr): (kettle_config::ResizeOverlayMode, &kettle_i18n::Translator),
    sized: Option<(f32, (usize, usize))>,
    now: std::time::Instant,
) {
    let Some((size, (cols, rows))) = sized else {
        return;
    };
    if !font_size_chip_shown(mode) {
        return;
    }
    ws.resize_overlay = Some((cols as u16, rows as u16, now));
    ws.resize_overlay_label = Some(font_size_chip_label(tr, size, (cols, rows)));
    ws.accessibility_pending = true;
}

/// Whether the window is fullscreen or, outside macOS, maximized: a size the
/// window manager sets in one step. macOS leaves zoom out because winit
/// answers `is_maximized` there by briefly restyling a borderless window.
pub(super) fn window_snapped(window: &winit::window::Window) -> bool {
    window.fullscreen().is_some() || (!cfg!(target_os = "macos") && window.is_maximized())
}

/// After a window resize committed at `size` with the grid `(cols, rows)`,
/// show the size chip or end one that is up. `snapped` is whether the window
/// is now fullscreen or maximized (`window_snapped`). `after-first` shows the
/// chip while someone resizes the window, not for its first placement and not
/// when it enters or leaves fullscreen or maximized: those land in one step,
/// so the chip would only outlast the change. A chip still up from an earlier
/// resize or font change would name a grid the window no longer has, so it
/// goes too. A commit at the size the window already had changes nothing: a
/// native fullscreen exit can commit its restored size twice.
pub(super) fn window_resize_chip(
    ws: &mut WindowState,
    mode: kettle_config::ResizeOverlayMode,
    size: (u32, u32),
    (cols, rows): (usize, usize),
    snapped: bool,
    now: std::time::Instant,
) {
    use kettle_config::ResizeOverlayMode as Mode;
    let was_snapped = std::mem::replace(&mut ws.resize_snapped, snapped);
    if ws.resized_to.replace(size) == Some(size) {
        return;
    }
    let shown = match mode {
        Mode::Never => false,
        Mode::Always => true,
        Mode::AfterFirst => {
            ws.seen_first_resize
                && now.saturating_duration_since(ws.spawned_at)
                    > std::time::Duration::from_millis(1500)
                && !was_snapped
                && !snapped
        }
    };
    ws.seen_first_resize = true;
    if shown {
        ws.resize_overlay = Some((cols as u16, rows as u16, now));
        ws.resize_overlay_label = None;
    } else if ws.resize_overlay.take().is_some() && ws.resize_overlay_label.take().is_some() {
        ws.accessibility_pending = true;
    }
}

/// The tab bar's band: where it draws and where a dragged tab docks. A bottom
/// bar sits above the search bar and a bottom status bar. A side strip excludes
/// search and status bands, so the docking target matches what is painted.
pub(super) fn tab_band_rect(
    surface: (u32, u32),
    pos: TabBarPos,
    height: f32,
    strip_width: f32,
    search_height: f32,
    top_status_height: f32,
    bottom_status_height: f32,
) -> Rect {
    let (sw, sh) = (surface.0 as f32, surface.1 as f32);
    match pos {
        TabBarPos::Top => (0.0, 0.0, sw, height),
        TabBarPos::Bottom => (
            0.0,
            sh - search_height - bottom_status_height - height,
            sw,
            height,
        ),
        TabBarPos::Left | TabBarPos::Right => (
            if pos == TabBarPos::Left {
                0.0
            } else {
                sw - strip_width
            },
            top_status_height,
            strip_width,
            (sh - top_status_height - search_height - bottom_status_height).max(0.0),
        ),
    }
}

/// Pure helper that computes the pane-content rect from the surface size, bar
/// metrics, and the edge each bar occupies.
///
/// Returns `(x, y, width, height)` in pixel coordinates.
///
/// A `TabBarPos::Left` or `Right` strip claims a per-side width slice
/// (`VERTICAL_TAB_STRIP_W`, 180 px) rather than a per-edge height.
///
/// Pure (no `&self`, renderer, or winit) so the layout math can be unit-tested
/// without constructing a full App. `App::area` calls
/// [`content_rect_for_with_strip`] directly with the configured strip width.
#[allow(dead_code)]
// production callers use content_rect_for_with_strip; this wrapper drives the layout-math drift guards (app.rs:9411+)
pub(super) fn content_rect_for(
    surface: (u32, u32),
    tab_bar_h: f32,
    status_bar_h: f32,
    tab_bar_pos: kettle_config::TabBarPos,
    status_bar_mode: kettle_config::StatusBarMode,
) -> Rect {
    content_rect_for_with_strip(
        surface,
        ContentBands {
            tab_bar_h,
            status_bar_h,
            ..ContentBands::default()
        },
        tab_bar_pos,
        status_bar_mode,
        VERTICAL_TAB_STRIP_W,
    )
}

/// Horizontal chrome bands that reduce the pane-content area.
#[derive(Clone, Copy, Default)]
pub(super) struct ContentBands {
    pub(super) tab_bar_h: f32,
    pub(super) status_bar_h: f32,
    pub(super) vertical_title_edit_h: f32,
}

impl ContentBands {
    pub(super) fn for_restore(
        mut self,
        mode: TabBarMode,
        tabs: usize,
        cell_height: f32,
        pos: TabBarPos,
    ) -> Self {
        if matches!(mode, TabBarMode::Auto) {
            self.tab_bar_h = if tabs > 1 {
                tab_bar_height(cell_height, pos)
            } else {
                0.0
            };
        }
        self
    }
}

/// The panes' area: `content` with the search lane, `search_reserved` high
/// while Find is open, kept off its bottom. The bar is painted at the bottom
/// of the surface, so nothing a pane draws, a jump button included, lands
/// under it.
pub(super) fn pane_area(content: Rect, search_reserved: f32) -> Rect {
    let (x, y, width, height) = content;
    (x, y, width, (height - search_reserved).max(0.0))
}

/// Explicit strip-width variant, so callers with `cfg.tab_bar_width` in scope
/// can pass it through. The non-`_with_strip` wrapper above keeps the same
/// signature for code paths without a Config.
pub(super) fn content_rect_for_with_strip(
    surface: (u32, u32),
    bands: ContentBands,
    tab_bar_pos: kettle_config::TabBarPos,
    status_bar_mode: kettle_config::StatusBarMode,
    strip_w: f32,
) -> Rect {
    let (sw, sh) = (surface.0 as f32, surface.1 as f32);
    let tb_on_top = matches!(tab_bar_pos, kettle_config::TabBarPos::Top);
    let tb_on_bottom = matches!(tab_bar_pos, kettle_config::TabBarPos::Bottom);
    let tb_on_left = matches!(tab_bar_pos, kettle_config::TabBarPos::Left);
    let tb_on_right = matches!(tab_bar_pos, kettle_config::TabBarPos::Right);
    let sb_on_top = matches!(status_bar_mode, kettle_config::StatusBarMode::Top);
    let sb_on_bottom = matches!(status_bar_mode, kettle_config::StatusBarMode::Bottom);

    // Vertical: status bar and title editing claim y-bands (status is always
    // horizontal in v1); the persistent tab strip claims only an x-band.
    let top_offset = (if tb_on_top { bands.tab_bar_h } else { 0.0 })
        + (if sb_on_top { bands.status_bar_h } else { 0.0 })
        + (if tb_on_left || tb_on_right {
            bands.vertical_title_edit_h.max(0.0)
        } else {
            0.0
        });
    let bot_offset = (if tb_on_bottom { bands.tab_bar_h } else { 0.0 })
        + (if sb_on_bottom {
            bands.status_bar_h
        } else {
            0.0
        });
    let left_offset = if tb_on_left && bands.tab_bar_h > 0.0 {
        strip_w
    } else {
        0.0
    };
    let right_offset = if tb_on_right && bands.tab_bar_h > 0.0 {
        strip_w
    } else {
        0.0
    };
    let content_h = (sh - top_offset - bot_offset).max(1.0);
    let content_w = (sw - left_offset - right_offset).max(1.0);
    (left_offset, top_offset, content_w, content_h)
}

/// Pure cols/rows-that-fit math for a terminal rect, shared by `grid_of`. The
/// terminal is already clear of the pane's titlebar and lane, so only the
/// padding comes off. `max(1)` keeps a degenerate tiny pane at ≥ 1×1.
pub(super) fn grid_dims_px(size: (f32, f32), cell: (f32, f32), pad: (f32, f32)) -> (usize, usize) {
    let (w, h) = size;
    let (cw, ch) = cell;
    let (pad_x, pad_y) = pad;
    let cols = ((w - pad_x * 2.0) / cw).floor().max(1.0) as usize;
    let rows = ((h - pad_y * 2.0) / ch).floor().max(1.0) as usize;
    (cols, rows)
}

/// Round a fractional renderer cell metric only after multiplying by the
/// complete grid dimension. ConPTY and Unix `winsize` pixel fields are `u16`,
/// but truncating each cell first compounds the error across every row/column
/// (9.6 px × 100 columns must report 960 px, not 900 px).
pub(super) fn pty_pixel_extent(cell: f32, count: usize) -> u16 {
    let cell = if cell.is_finite() {
        f64::from(cell.max(1.0))
    } else {
        1.0
    };
    let count = count.min(u16::MAX as usize) as f64;
    (cell * count).round().clamp(1.0, f64::from(u16::MAX)) as u16
}

pub(super) fn pty_pixel_size(cell: (f32, f32), grid: (usize, usize)) -> (u16, u16) {
    (
        pty_pixel_extent(cell.0, grid.0),
        pty_pixel_extent(cell.1, grid.1),
    )
}

/// The surface size, in physical pixels, whose content area holds exactly
/// `grid` cells of `cell` inside `pad` and the chrome `bands` describe.
///
/// `content_rect_for_with_strip` subtracts fixed bands, so their total is read
/// off a probe surface and added back. Half a pixel of slack before rounding
/// up keeps float error from costing a column; the slack stays under a cell.
pub(super) fn surface_for_grid(
    grid: (usize, usize),
    cell: (f32, f32),
    pad: (f32, f32),
    bands: ContentBands,
    tab_bar_pos: kettle_config::TabBarPos,
    status_bar: kettle_config::StatusBarMode,
    strip_w: f32,
) -> (u32, u32) {
    const PROBE: u32 = 1 << 16;
    let (_, _, content_w, content_h) =
        content_rect_for_with_strip((PROBE, PROBE), bands, tab_bar_pos, status_bar, strip_w);
    let chrome_w = PROBE as f32 - content_w;
    let chrome_h = PROBE as f32 - content_h;
    let width = grid.0 as f32 * cell.0 + pad.0 * 2.0 + chrome_w;
    let height = grid.1 as f32 * cell.1 + pad.1 * 2.0 + chrome_h;
    (
        (width + 0.5).ceil().max(1.0) as u32,
        (height + 0.5).ceil().max(1.0) as u32,
    )
}

/// How long the transient `cols×rows` chip stays up after the last resize
/// event. Ghostty `resize-overlay` parity, using Ghostty's
/// `resize-overlay-duration` default.
pub(crate) const RESIZE_OVERLAY_DURATION: std::time::Duration =
    std::time::Duration::from_millis(750);

impl App {
    fn cell_px(&self, ws: &WindowState) -> (u16, u16) {
        ws.renderer
            .as_ref()
            .map(|r| {
                (
                    r.cell_w.round().clamp(1.0, u16::MAX as f32) as u16,
                    r.cell_h.round().clamp(1.0, u16::MAX as f32) as u16,
                )
            })
            .unwrap_or((8, 16))
    }

    /// The cell size in physical pixels: the renderer's, or the one measured
    /// before it existed.
    pub(super) fn cell_size(ws: &WindowState) -> Option<(f32, f32)> {
        ws.renderer
            .as_ref()
            .map(|r| (r.cell_w, r.cell_h))
            .or(ws.startup_cell)
    }

    /// The surface size in physical pixels: the renderer's, or the one chosen
    /// before it existed.
    pub(super) fn surface_size(ws: &WindowState) -> Option<(u32, u32)> {
        ws.renderer
            .as_ref()
            .map(|r| r.surface_size())
            .or(ws.startup_surface)
    }

    pub(super) fn content_bands(&self, ws: &WindowState) -> ContentBands {
        ContentBands {
            tab_bar_h: self.tab_bar_h(ws),
            status_bar_h: self.status_bar_h(ws),
            vertical_title_edit_h: self.vertical_title_edit_h(ws),
        }
    }

    pub(super) fn area(&self, ws: &WindowState) -> Rect {
        self.area_with_bands(ws, self.content_bands(ws))
    }

    fn area_with_bands(&self, ws: &WindowState, bands: ContentBands) -> Rect {
        let surface = Self::surface_size(ws).unwrap_or((800, 600));
        // Delegate to the pure helper, threading
        // `cfg.tab_bar_width` so a user-configured strip width
        // is honored.
        let content = content_rect_for_with_strip(
            surface,
            bands,
            self.cfg.tab_bar_pos,
            self.cfg.status_bar,
            self.cfg.tab_bar_width,
        );
        pane_area(content, self.search_bar_h(ws))
    }

    /// The columns and rows that fit in `terminal`, a pane's terminal (or a
    /// whole area with nothing carved from it), inside its padding.
    pub(super) fn grid_of(&self, ws: &WindowState, terminal: Rect) -> (usize, usize) {
        let (cw, ch) = Self::cell_size(ws).unwrap_or((8.0, 16.0));
        let (_, _, w, h) = terminal;
        grid_dims_px((w, h), (cw, ch), (self.cfg.padding_x, self.cfg.padding_y))
    }

    pub(super) fn pty_geometry_for_grid(
        &self,
        ws: &WindowState,
        columns: usize,
        rows: usize,
    ) -> PtyGeometry {
        let fractional_cell = Self::cell_size(ws).unwrap_or((8.0, 16.0));
        let (pixel_width, pixel_height) = pty_pixel_size(fractional_cell, (columns, rows));
        PtyGeometry::new(columns, rows, pixel_width, pixel_height)
    }

    fn pty_geometry_for_terminal(&self, ws: &WindowState, terminal: Rect) -> PtyGeometry {
        let (columns, rows) = self.grid_of(ws, terminal);
        self.pty_geometry_for_grid(ws, columns, rows)
    }

    pub(super) fn prospective_split_geometry(
        &self,
        ws: &WindowState,
        dir: Dir,
        new_first: bool,
    ) -> PtyGeometry {
        // The new pane's leaf in a tab one pane larger, with no lane of its own.
        let area = self.area(ws);
        let leaf = ws
            .mux
            .prospective_split_rect(dir, new_first, area)
            .unwrap_or(area);
        let metrics = self
            .layout_style(ws)
            .metrics(ws.mux.active_pane_count().saturating_add(1));
        let terminal = crate::pane_partition::partition_leaf(leaf, metrics, None).terminal;
        self.pty_geometry_for_terminal(ws, terminal)
    }

    pub(super) fn restore_geometries(
        &self,
        ws: &WindowState,
        session: &crate::session::Session,
    ) -> Vec<Vec<PtyGeometry>> {
        // A restored tab has no lanes: each pane's terminal is its leaf less
        // its titlebar.
        let bands = self.content_bands(ws).for_restore(
            if ws.macos_titlebar_tabs {
                TabBarMode::Always
            } else {
                self.cfg.tab_bar
            },
            session.tabs.len(),
            Self::cell_size(ws).map_or(16.0, |(_, height)| height),
            self.cfg.tab_bar_pos,
        );
        let area = self.area_with_bands(ws, bands);
        let style = self.layout_style(ws);
        let terminal = |leaf: Rect, panes: usize| {
            crate::pane_partition::partition_leaf(leaf, style.metrics(panes), None).terminal
        };
        session
            .tabs
            .iter()
            .map(|tab| {
                let rectangles = tab.root.leaf_rects(area);
                let pane_count = rectangles.len();
                let mut geometries: Vec<_> = rectangles
                    .into_iter()
                    .map(|leaf| self.pty_geometry_for_terminal(ws, terminal(leaf, pane_count)))
                    .collect();
                if tab.zoomed
                    && let Some(focused_index) =
                        (!geometries.is_empty()).then(|| tab.focus.min(geometries.len() - 1))
                    && let Some(focused) = geometries.get_mut(focused_index)
                {
                    // Measured as `Mux::layout` shows it: the whole area,
                    // with the titlebar a split's pane keeps while zoomed.
                    *focused = self.pty_geometry_for_terminal(ws, terminal(area, pane_count));
                }
                geometries
            })
            .collect()
    }

    pub(super) fn pane_snapshots_match_current_layout(&self, ws: &WindowState) -> bool {
        if ws.renderer.is_none() || ws.pane_snapshots.len() != ws.pane_snapshot_keys.len() {
            return false;
        }
        let area = self.area(ws);
        let layout = self.pane_layout(ws, area);
        let current = layout.iter().filter_map(|(id, partition)| {
            let pane = ws.mux.panes.get(id)?;
            let (columns, screen_lines) = self.grid_of(ws, partition.terminal);
            Some((*id, pane.term.output_generation(), columns, screen_lines))
        });
        pane_snapshot_keys_match(&ws.pane_snapshot_keys, current)
            && ws
                .pane_snapshot_keys
                .iter()
                .zip(&ws.pane_snapshots)
                .all(|((id, ..), snap)| {
                    ws.mux.panes.get(id).is_some_and(|pane| {
                        snap.captures_card_marks() == pane.inline_cards.needs_marks()
                    })
                })
    }

    /// Which way `split_auto` should cut the focused pane.
    ///
    /// Terminator's rule is the pane's LONGER axis: a wide pane splits into a
    /// left/right pair, a tall one into top/bottom. Every user-facing
    /// description promises this (`docs/CONFIG.md` "pick by aspect ratio", the
    /// palette's "Split automatically", the context-menu row, and the default
    /// Ctrl+Shift+A binding).
    ///
    /// Ties go to a vertical cut, the same as `split_down`, so the default
    /// binding keeps that meaning where the aspect ratio favours neither side.
    pub(super) fn auto_split_dir(&self, ws: &WindowState) -> Dir {
        let area = self.area(ws);
        let rect = ws
            .mux
            .active_focus()
            .and_then(|focus| {
                ws.mux
                    .leaves(ws.mux.active, area)
                    .into_iter()
                    .find(|(id, _)| *id == focus)
            })
            .map_or(area, |(_, leaf)| leaf);
        if rect.2 > rect.3 {
            Dir::Horizontal
        } else {
            Dir::Vertical
        }
    }

    /// How this window measures its panes: its cells and padding, and the
    /// titlebar a pane shows beside another.
    pub(super) fn layout_style(&self, ws: &WindowState) -> LayoutStyle {
        let cell = Self::cell_size(ws).unwrap_or((8.0, 16.0));
        let padding = (self.cfg.padding_x, self.cfg.padding_y);
        let titlebar = self
            .cfg
            .show_titlebar
            .then(|| ws.renderer.as_ref().map(|r| r.cell_h + 6.0).unwrap_or(20.0));
        // A lane keeps the room its header's buttons need to be full
        // pointer targets, measured as the lane lays them out.
        let scale = ws
            .window
            .as_ref()
            .map_or(ws.startup_scale, |window| window.scale_factor() as f32);
        let lane_header = kettle_render::media_lane_header_room(
            (
                self.overlay_text_cell_width(ws),
                self.overlay_text_line_height(ws),
            ),
            scale,
        );
        LayoutStyle::new(cell, padding, titlebar, self.cfg.title_at_bottom)
            .or_else(|| LayoutStyle::new((8.0, 16.0), padding, titlebar, self.cfg.title_at_bottom))
            .unwrap_or_else(LayoutStyle::fallback)
            .with_lane_header(lane_header)
    }

    /// The active tab's panes laid out over `area`, each divided between its
    /// titlebar, terminal and preview lane.
    pub(super) fn pane_layout(&self, ws: &WindowState, area: Rect) -> Vec<(u64, PanePartition)> {
        ws.mux.layout(ws.mux.active, area, self.layout_style(ws))
    }

    /// The partition of `pane_id` in the active tab.
    pub(super) fn pane_partition(
        &self,
        ws: &WindowState,
        area: Rect,
        pane_id: u64,
    ) -> Option<PanePartition> {
        self.pane_layout(ws, area)
            .into_iter()
            .find(|(id, _)| *id == pane_id)
            .map(|(_, partition)| partition)
    }

    /// The terminal of `pane_id` in the active tab: its grid with the
    /// padding around it, clear of the titlebar and lane.
    pub(super) fn pane_terminal(&self, ws: &WindowState, area: Rect, pane_id: u64) -> Option<Rect> {
        self.pane_partition(ws, area, pane_id)
            .map(|partition| partition.terminal)
    }

    /// The focused pane's terminal.
    pub(super) fn focused_terminal(&self, ws: &WindowState, area: Rect) -> Option<Rect> {
        self.pane_terminal(ws, area, ws.mux.active_focus()?)
    }

    /// Resize every pane's PTY to match its tile in the layout.
    pub(super) fn resize_all(&mut self, ws: &mut WindowState) {
        self.resize_all_pulling_history(ws, &std::collections::HashMap::new());
    }

    /// `resize_all`, where a pane in `history_pulls` that gains rows takes at
    /// most that many back from its history (see
    /// `Terminal::try_resize_geometry_pulling_history`).
    pub(super) fn resize_all_pulling_history(
        &mut self,
        ws: &mut WindowState,
        history_pulls: &std::collections::HashMap<u64, usize>,
    ) {
        // Never synthesize a layout from the helper fallbacks while the
        // renderer is temporarily absent during GPU recovery. Existing PTYs
        // retain their last good geometry; the atomic renderer rebuild calls
        // this once with the real surface and fractional cell metrics.
        if ws.renderer.is_none() {
            return;
        }
        let (cw, ch) = self.cell_px(ws);
        let fractional_cell = ws
            .renderer
            .as_ref()
            .map(|r| (r.cell_w, r.cell_h))
            .unwrap_or((f32::from(cw), f32::from(ch)));
        let area = self.area(ws);
        let mut plan: Vec<(u64, usize, usize, u16, u16)> = Vec::new();
        let style = self.layout_style(ws);
        for ti in 0..ws.mux.tabs.len() {
            // Each PTY gets the rows and columns of its pane's terminal, clear
            // of its titlebar and lane.
            for (id, partition) in ws.mux.layout(ti, area, style) {
                let (cols, rows) = self.grid_of(ws, partition.terminal);
                let (pixel_width, pixel_height) = pty_pixel_size(fractional_cell, (cols, rows));
                plan.push((id, cols, rows, pixel_width, pixel_height));
            }
        }
        let mut native_resize_failed = false;
        for (id, cols, rows, pixel_width, pixel_height) in plan {
            let history_pull = history_pulls.get(&id).copied().unwrap_or(usize::MAX);
            let Some(p) = ws.mux.panes.get_mut(&id) else {
                continue;
            };
            let resized = p.term.try_resize_geometry_pulling_history(
                PtyGeometry::new(cols, rows, pixel_width, pixel_height),
                history_pull,
            );
            note_search_lane_resize(
                &mut ws.search_lane_pushed,
                ws.search.open,
                id,
                p.term.history_rows_pushed_by_last_resize(),
            );
            if p.term.history_rows_pushed_by_last_resize().is_none() {
                ws.prompt_jump_highlights.remove(&id);
            }
            if let Err(error) = resized {
                native_resize_failed = true;
                log::warn!(
                    "pane {id} PTY resize failed; a bounded deadline retry is scheduled: {error:#}"
                );
            }
        }
        ws.pty_resize_retry
            .record_result(std::time::Instant::now(), native_resize_failed);
        // The window, its font or its splits changed what a zoomed lane
        // shows.
        self.lanes_moved(ws);
    }

    /// Reconfigure only the presentation surface without reflowing PTY grids.
    /// Used while macOS native fullscreen exit holds terminal reflow so Metal
    /// draws at the live view size instead of stretching the last fullscreen
    /// frame across the transition.
    pub(super) fn resize_surface_only(&mut self, ws: &mut WindowState, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        if self.window_gpu_lost(ws) || ws.frame_recovery.renderer_rebuild_pending() {
            return;
        }
        if ws
            .renderer
            .as_ref()
            .is_none_or(|r| r.surface_size() == (width, height))
        {
            return;
        }
        Self::hide_cursor_layer(ws);
        if let Some(r) = ws.renderer.as_mut() {
            r.resize(width, height);
        }
        if let Some(window) = &ws.window {
            window.request_redraw();
        }
    }

    pub(super) fn apply_window_resize(&mut self, ws: &mut WindowState, width: u32, height: u32) {
        // Never reconfigure a dead surface. A Resized event after a GPU device
        // loss would otherwise drive a surface configure on the lost device. The
        // grid resize below still runs so the layout is correct if the user
        // reopens.
        let gpu_lost = self.window_gpu_lost(ws);
        if !gpu_lost
            && !ws.frame_recovery.renderer_rebuild_pending()
            && let Some(r) = ws.renderer.as_mut()
        {
            r.resize(width, height);
        }
        self.reclamp_context_menu(ws, (width as f32, height as f32));
        self.resize_all(ws);
        // The reflow can move the line a keyboard-opened menu sits beside.
        self.follow_line_menu(ws);
        let grid = self.grid_of(ws, self.area(ws));
        let snapped = ws.window.as_deref().is_some_and(window_snapped);
        window_resize_chip(
            ws,
            self.cfg.resize_overlay,
            (width, height),
            grid,
            snapped,
            std::time::Instant::now(),
        );
    }

    /// After a font-size change the user asked for, from a key, a menu or
    /// Ctrl+wheel; see `font_size_chip`. The renderer already measures
    /// cells at the new size, so the grid is the one the panes are about to
    /// take.
    pub(super) fn show_font_size_chip(&mut self, ws: &mut WindowState) {
        let size = ws.renderer.as_ref().map(|r| r.font_size());
        let sized = size.map(|size| (size, self.grid_of(ws, self.area(ws))));
        font_size_chip(
            ws,
            (self.cfg.resize_overlay, &self.ui_text),
            sized,
            std::time::Instant::now(),
        );
    }

    pub(super) fn commit_window_resize(&mut self, ws: &mut WindowState, width: u32, height: u32) {
        ws.frame_recovery.expedite(std::time::Instant::now());
        self.apply_window_resize(ws, width, height);
        // Record the new grid size into the asciicast trace.
        if self.recorder.is_some() {
            let (cols, rows) = self.grid_of(ws, self.area(ws));
            if let Some(rec) = self.recorder.as_mut() {
                rec.record_resize(cols as u16, rows as u16);
            }
        }
        if let Some(window) = &ws.window {
            window.request_redraw();
        }
    }

    pub(super) fn dpi_resize_renderer_ready(&self, ws: &WindowState) -> bool {
        ws.renderer.is_some()
            && !self.window_gpu_lost(ws)
            && !ws.frame_recovery.renderer_rebuild_pending()
    }

    /// Visible terminal cursor cell for IME composition/candidate placement.
    pub(super) fn terminal_cursor_cell(&self, ws: &WindowState) -> Option<(usize, usize)> {
        let pane = ws.mux.active_focus().and_then(|id| ws.mux.panes.get(&id))?;
        let term = pane.term.term.lock().ok()?;
        let content = term.renderable_content();
        ime_cursor_cell(
            content.cursor.point,
            content.display_offset,
            term.grid().screen_lines(),
        )
    }

    pub(super) fn overlay_text_line_height(&self, ws: &WindowState) -> f32 {
        ws.renderer
            .as_ref()
            .map(|renderer| renderer.overlay_text_line_height())
            .unwrap_or(self.menu_cell(ws).1)
    }

    pub(super) fn overlay_text_cell_width(&self, ws: &WindowState) -> f32 {
        ws.renderer
            .as_ref()
            .map(|renderer| renderer.overlay_text_cell_width())
            .unwrap_or(self.menu_cell(ws).0)
    }
}

/// The viewport `(row, column)` for IME composition and candidate placement
/// of a cursor at grid `point`, in a view scrolled back `display_offset`
/// lines over `screen_lines` rows: its grid line moved by the offset, or
/// `None` while the view is scrolled far enough that its row is out of it.
pub(super) fn ime_cursor_cell(
    point: kettle_core::Point,
    display_offset: usize,
    screen_lines: usize,
) -> Option<(usize, usize)> {
    let row = point.line.0 + display_offset as i32;
    (0..screen_lines as i32)
        .contains(&row)
        .then_some((row as usize, point.column.0))
}
