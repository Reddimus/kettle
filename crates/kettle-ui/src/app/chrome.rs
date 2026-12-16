//! Tab/status chrome and local update facts.

use super::*;

pub(super) fn tab_bar_height(cell_height: f32, pos: TabBarPos) -> f32 {
    let current = cell_height + 8.0;
    if pos.is_vertical() {
        current
    } else {
        current.max(cell_height + 12.0)
    }
}

impl App {
    /// True when the cursor is over the status bar. Used
    /// by `cursor_in_chrome_band` so the OS arrow icon overrides
    /// the terminal I-beam over the status strip too.
    pub(super) fn cursor_in_status_bar(&self, ws: &WindowState) -> bool {
        let h = self.status_bar_h(ws);
        if h <= 0.0 {
            return false;
        }
        let (_, sh) = ws
            .renderer
            .as_ref()
            .map(|r| r.surface_size())
            .unwrap_or((800, 600));
        let tab_top_h = if matches!(self.cfg.tab_bar_pos, TabBarPos::Top) {
            self.tab_bar_h(ws)
        } else {
            0.0
        };
        cursor_in_status_bar_band(
            ws.cursor.y as f32,
            h,
            sh as f32,
            self.cfg.status_bar,
            tab_top_h,
            self.search_bar_h(ws),
        )
    }

    /// Combined chrome-band hit-test. True when the cursor is over the tab
    /// bar or the status bar, which belong in the "OS arrow cursor" group.
    pub(super) fn cursor_in_chrome_band(&self, ws: &WindowState) -> bool {
        self.persistent_notices(ws).iter().any(|(_, toast)| {
            toast
                .geometry
                .hit_test(ws.cursor.x as f32, ws.cursor.y as f32)
                .is_some()
        }) || self.cursor_in_tab_bar(ws)
            || self.cursor_in_status_bar(ws)
            || self.update_toast_projection(ws).is_some_and(|toast| {
                toast
                    .geometry
                    .hit_test(ws.cursor.x as f32, ws.cursor.y as f32)
                    .is_some()
            })
            || self.notification_toast_projection(ws).is_some_and(|view| {
                view.overlay
                    .geometry
                    .hit_test(ws.cursor.x as f32, ws.cursor.y as f32)
                    .is_some()
            })
    }

    pub(super) fn cursor_in_tab_bar(&self, ws: &WindowState) -> bool {
        let h = self.tab_bar_h(ws);
        if h <= 0.0 {
            return false;
        }
        rect_contains(self.tab_band(ws, h), ws.cursor.x as f32, ws.cursor.y as f32)
    }

    /// Whether the active title edit takes over the full-width top bar rather
    /// than editing inline inside the target tab or pane titlebar.
    pub(super) fn title_edit_uses_top_bar(&self, ws: &WindowState) -> bool {
        ws.editing_title.is_some() && self.inline_title_edit_rect(ws).is_none()
    }

    /// Target rect for inline tab/pane title editing (Terminator-style) when
    /// the tab or pane titlebar is visible and wide enough; `None` falls back
    /// to the full-width top bar.
    pub(super) fn inline_title_edit_rect(&self, ws: &WindowState) -> Option<kettle_render::Rect4> {
        let state = ws.editing_title.as_ref()?;
        let scale = ws
            .window
            .as_ref()
            .map_or(ws.startup_scale, |w| w.scale_factor() as f32);
        let cw = self.overlay_text_cell_width(ws);
        let surface = Self::surface_size(ws).unwrap_or((800, 600));
        match (&state.scope, &state.target) {
            (TitleEditScope::Pane, TitleEditTarget::Pane(pane_id)) => {
                let base_tab_h = if tab_strip_visible(
                    self.cfg.tab_bar,
                    ws.mux.tabs.len(),
                    ws.dock_preview.is_some(),
                    false,
                    ws.macos_titlebar_tabs,
                ) {
                    self.tab_strip_height_for(ws, false)
                } else {
                    0.0
                };
                let bands = ContentBands {
                    tab_bar_h: base_tab_h,
                    status_bar_h: self.status_bar_h(ws),
                    vertical_title_edit_h: 0.0,
                };
                let base_area = self.area_with_bands(ws, bands);
                let tb = self.pane_partition(ws, base_area, *pane_id)?.titlebar?;
                inline_title_edit_fits(tb, surface, cw, scale).then_some(tb)
            }
            (TitleEditScope::Tab, TitleEditTarget::Tab(panes)) => {
                if !tab_strip_visible(
                    self.cfg.tab_bar,
                    ws.mux.tabs.len(),
                    ws.dock_preview.is_some(),
                    false,
                    ws.macos_titlebar_tabs,
                ) {
                    return None;
                }
                if lone_header_title(
                    ws.linux_titlebar,
                    ws.mux.tabs.len(),
                    (false, ws.dock_preview.is_some()),
                    self.cfg.tab_bar,
                    self.cfg.tab_bar_pos,
                ) {
                    return None;
                }
                let idx = ws.mux.tab_index_of_any_pane(panes)?;
                let height = self.tab_strip_height_for(ws, false);
                let rect = self.inline_tab_segment_rect(ws, idx, height)?;
                inline_title_edit_fits(rect, surface, cw, scale).then_some(rect)
            }
            _ => None,
        }
    }

    fn inline_tab_segment_rect(
        &self,
        ws: &WindowState,
        idx: usize,
        strip_h: f32,
    ) -> Option<kettle_render::Rect4> {
        let band = self.tab_band(ws, strip_h);
        let n = ws.mux.tabs.len();
        if idx >= n {
            return None;
        }
        if self.cfg.tab_bar_pos.is_vertical() {
            let (strip_x, strip_y, strip_w, sh) = band;
            let rows = (sh / strip_h).floor().max(0.0) as usize;
            let layout = side_tab_rows(n, ws.mux.active, rows);
            let shown = layout.first..layout.first + layout.shown;
            if !shown.contains(&idx) {
                return None;
            }
            let seg_y = strip_y + (layout.top + idx - layout.first) as f32 * strip_h;
            return Some((strip_x, seg_y, strip_w, strip_h));
        }
        let scale = ws
            .window
            .as_ref()
            .map_or(ws.startup_scale, |w| w.scale_factor() as f32);
        let button_layout = self.linux_button_layout(ws);
        let header_h = LINUX_HEADER_HEIGHT * scale;
        let two_row = ws.linux_titlebar && strip_h > header_h + 0.5;
        let (tab_row_y, tab_row_h) = if two_row {
            (band.1 + header_h, (strip_h - header_h).max(0.0))
        } else {
            (band.1, strip_h)
        };
        let (left_controls, right_controls) = if ws.linux_titlebar {
            button_layout.reservations(band.2, header_h.min(strip_h))
        } else {
            (0.0, 0.0)
        };
        let tab_lane = horizontal_tab_lane(band, (left_controls, right_controls));
        let mut strip_state = ws.titlebar_strip.get();
        let hold = rect_contains(band, ws.cursor.x as f32, ws.cursor.y as f32);
        let geom = if two_row {
            linux_two_row_tab_geometry_in(
                band,
                tab_row_y,
                tab_row_h,
                scale,
                (n, ws.mux.active),
                &button_layout,
                &self.cfg,
                (&mut strip_state, hold),
            )
        } else {
            horizontal_tab_geometry_in(
                tab_lane,
                scale,
                (ws.linux_titlebar, ws.macos_titlebar_tabs),
                (n, ws.mux.active),
                &self.cfg,
                (&mut strip_state, hold),
            )
        };
        let x0 = (if two_row { band.0 } else { tab_lane.0 }) + geom.lead;
        let now = std::time::Instant::now();
        let mut previous_tab = None;
        let mut target = None;
        for i in 0..=idx {
            let laid_x = geom
                .layout
                .xs
                .get(i)
                .copied()
                .flatten()
                .map_or(PARKED_TAB, |ox| x0 + ox);
            let laid_w = if i + 1 == n {
                geom.layout.last_width
            } else {
                geom.layout.width
            };
            let (x, seg_w) = match ws.mux.tabs.get(i) {
                Some(tab) => ws.surface_motion.tabs.place(
                    tab.focus,
                    (laid_x, laid_w),
                    PARKED_TAB,
                    now,
                    &mut previous_tab,
                ),
                None => (laid_x, laid_w),
            };
            if i == idx && laid_x != PARKED_TAB {
                target = Some((x, tab_row_y, seg_w, tab_row_h));
            }
        }
        target
    }

    pub(super) fn tab_bar_h(&self, ws: &WindowState) -> f32 {
        let show = tab_strip_visible(
            self.cfg.tab_bar,
            ws.mux.tabs.len(),
            ws.dock_preview.is_some(),
            self.title_edit_uses_top_bar(ws),
            ws.macos_titlebar_tabs,
        );
        if show { self.tab_strip_height(ws) } else { 0.0 }
    }

    /// Status-bar height (0 when off, cell_h + 6 px when
    /// enabled). Pair with `cfg.status_bar` (StatusBarMode) for
    /// position. Slightly shorter than the tab bar so the two strips
    /// read as distinct horizontal bands.
    pub(super) fn status_bar_h(&self, ws: &WindowState) -> f32 {
        match self.cfg.status_bar {
            kettle_config::StatusBarMode::Off => 0.0,
            _ => Self::cell_size(ws).map_or(22.0, |(_, ch)| ch + 6.0),
        }
    }

    pub(super) fn vertical_title_edit_h(&self, ws: &WindowState) -> f32 {
        if self.cfg.tab_bar_pos.is_vertical() && self.title_edit_uses_top_bar(ws) {
            self.tab_bar_h(ws)
        } else {
            0.0
        }
    }

    /// What a strip tooltip needs besides the window's own state.
    fn strip_tooltip_context(&self, ws: &WindowState, bar: &TabBar) -> StripTooltipContext<'_> {
        // The cell the strip fits tab titles by, as the renderer has it.
        let cell = self.overlay_text_cell_width(ws);
        StripTooltipContext {
            modal_open: self.pointer_modal_open(ws),
            bindings: &self.cfg.keybinds,
            tr: &self.ui_text,
            tab_format: &self.cfg.tab_format,
            tab_cell_width: if bar.in_titlebar {
                let scale = ws
                    .window
                    .as_ref()
                    .map_or(ws.startup_scale, |w| w.scale_factor() as f32);
                cell * kettle_render::titlebar_tab_text_scale(
                    bar.tab_row_height(),
                    self.overlay_text_line_height(ws),
                    scale,
                    !bar.lone_title,
                )
            } else {
                cell
            },
        }
    }

    /// Give `bar` the strip's tooltip in this frame: the hovered control's,
    /// once [`crate::tooltip::TooltipClock`] says it shows.
    fn attach_strip_tooltip(&self, ws: &WindowState, bar: &mut TabBar) {
        let now = std::time::Instant::now();
        // Most layouts have no tooltip showing: skip working one out.
        if ws.tooltip.shown(now).is_none() {
            return;
        }
        if let Some(tip) = shown_strip_tooltip(ws, bar, &self.strip_tooltip_context(ws, bar), now) {
            bar.tooltip = Some(tip.text);
            bar.tooltip_suffix = tip.suffix;
            bar.tooltip_anchor = tip.anchor;
        }
    }

    /// Give the frame's `bar` the tooltip of the lane button under the
    /// pointer, when the strip has none, once it shows. A strip hidden with
    /// one tab still carries it to the renderer.
    pub(super) fn attach_lane_tooltip(&self, ws: &WindowState, bar: &mut TabBar) {
        let shown = ws.tooltip.shown(std::time::Instant::now());
        if bar.tooltip.is_some() || !matches!(shown, Some(crate::tooltip::TooltipTarget::Media(..)))
        {
            return;
        }
        if let Some(tip) = self
            .lane_control_tooltip(ws)
            .filter(|tip| shown == Some(tip.target))
        {
            bar.tooltip = Some(tip.text);
            bar.tooltip_suffix = tip.suffix;
            bar.tooltip_anchor = tip.anchor;
        }
    }

    /// The tooltip of the Find bar button under the real pointer.
    pub(super) fn search_control_tooltip(&self, ws: &WindowState) -> Option<ChromeTooltip> {
        let geometry = self.search_geometry(ws)?;
        search_control_tooltip_for(
            ws,
            &geometry,
            self.non_search_modal_open(ws),
            &self.cfg.keybinds,
            &self.ui_text,
        )
    }

    /// Attach a due Find bar button tooltip onto `bar` when no higher-priority
    /// tooltip is already showing.
    pub(super) fn attach_search_tooltip(&self, ws: &WindowState, bar: &mut TabBar) {
        let shown = ws.tooltip.shown(std::time::Instant::now());
        if bar.tooltip.is_some()
            || !matches!(
                shown,
                Some(crate::tooltip::TooltipTarget::SearchControl(..))
            )
        {
            return;
        }
        if let Some(tip) = self
            .search_control_tooltip(ws)
            .filter(|tip| shown == Some(tip.target))
        {
            bar.tooltip = Some(tip.text);
            bar.tooltip_suffix = tip.suffix;
            bar.tooltip_anchor = tip.anchor;
        }
    }

    /// Tell the window's tooltip clock which strip control is under the
    /// pointer, after a pointer move set the strip's hover, and repaint when
    /// the tooltip shown changes.
    pub(super) fn sync_tooltip(&self, ws: &mut WindowState, bar: &TabBar) {
        let target = strip_tooltip_target(ws, bar, &self.strip_tooltip_context(ws, bar))
            .or_else(|| self.lane_control_tooltip(ws))
            .map(|tip| (tip.target, tip.rect));
        let target = target.or_else(|| {
            self.search_control_tooltip(ws)
                .map(|tip| (tip.target, tip.rect))
        });
        let pointer = ws.native_pointer.map(|p| (p.x as f32, p.y as f32));
        if ws.tooltip.hover(target, pointer, std::time::Instant::now())
            && let Some(window) = &ws.window
        {
            window.request_redraw();
        }
    }

    pub(super) fn tab_bar(&self, ws: &WindowState) -> TabBar {
        let height = self.tab_bar_h(ws);
        if height <= 0.0 {
            return TabBar::hidden();
        }
        self.tab_bar_at_height(ws, height)
    }

    pub(super) fn tab_bar_at_height(&self, ws: &WindowState, height: f32) -> TabBar {
        let band = self.tab_band(ws, height);
        let button_layout = self.linux_button_layout(ws);
        let scale = ws
            .window
            .as_ref()
            .map_or(ws.startup_scale, |w| w.scale_factor() as f32);
        let header_h = LINUX_HEADER_HEIGHT * scale;
        let (left_controls, right_controls) = if ws.linux_titlebar {
            button_layout.reservations(band.2, header_h.min(height))
        } else {
            (0.0, 0.0)
        };
        let tab_lane = horizontal_tab_lane(band, (left_controls, right_controls));
        let (x0, _, sw, _) = tab_lane;
        let y = band.1;
        let is_vertical = self.cfg.tab_bar_pos.is_vertical();
        // Left/Right strips route through a separate vertical-stacked path;
        // Top/Bottom use the `tab_strip_layout` flow below.
        if is_vertical {
            return self.tab_bar_vertical(ws, band, height);
        }
        if self.title_edit_uses_top_bar(ws) {
            let two_row = ws.linux_titlebar && height > header_h + 0.5;
            let control_band = if two_row {
                (band.0, band.1, band.2, header_h)
            } else {
                band
            };
            let window_controls = self.linux_window_controls(ws, control_band, &button_layout);
            let strip_w = if is_vertical {
                self.cfg.tab_bar_width
            } else {
                0.0
            };
            let strip_x = match self.cfg.tab_bar_pos {
                TabBarPos::Right => sw - strip_w,
                _ => x0,
            };
            return TabBar {
                window_controls,
                pressed_new_tab: false,
                pressed_new_tab_menu: false,
                new_tab_menu_open: false,
                new_tab_shortcut: None,
                tooltip: None,
                tooltip_suffix: None,
                tooltip_anchor: None,
                in_titlebar: ws.macos_titlebar_tabs,
                linux_header: ws.linux_titlebar,
                lone_title: false,
                header_height: if two_row { header_h } else { 0.0 },
                header_title_rect: None,
                recording_notice: String::new(),
                height,
                y,
                segments: Vec::new(),
                new_tab: (strip_x, y, strip_w, height),
                new_tab_menu: (0.0, 0.0, 0.0, 0.0),
                hovered_new_tab: false,
                hovered_new_tab_menu: false,
                search: (0.0, 0.0, 0.0, 0.0),
                hovered_search: false,
                pressed_search: false,
                search_open: false,
                broadcast: ws.mux.is_broadcast_on(),
                hovered_close_idx: None,
                pressed_close_idx: None,
                hovered_tab_idx: None,
                drag_cursor_x: None,
                drag_cursor_y: None,
                // The title-edit modal owns the bar — no drag can be live.
                tear_lift: 0.0,
                insert_marker: None,
                band,
                scroll_left: (0.0, 0.0, 0.0, 0.0),
                scroll_right: (0.0, 0.0, 0.0, 0.0),
                hovered_scroll_left: false,
                hovered_scroll_right: false,
                pressed_scroll_left: false,
                pressed_scroll_right: false,
                peek_badges: Vec::new(),
                new_tab_icon_mask: None,
                new_tab_menu_icon_mask: None,
                linux_new_tab_split_menu: (0.0, 0.0, 0.0, 0.0),
                hovered_linux_new_tab_split_menu: false,
                pressed_linux_new_tab_split_menu: false,
                linux_new_tab_split_menu_open: false,
                linux_yaru_icons: self.linux_yaru_icons(ws.linux_titlebar),
                linux_rounded_top_corners: Self::linux_rounded_top_corners(ws),
            };
        }
        let labels = ws.mux.tab_labels(&self.ui_text);
        let recording_notice = if ws.macos_titlebar_tabs {
            let raw = self.recorder.as_ref().is_some_and(|rec| rec.raw_input());
            recording_window_title(String::new(), self.recording_status(), raw)
                .trim()
                .to_owned()
        } else {
            String::new()
        };
        let n = labels.len().max(1);
        let lone_title = lone_header_title(
            ws.linux_titlebar,
            labels.len(),
            (self.title_edit_uses_top_bar(ws), ws.dock_preview.is_some()),
            self.cfg.tab_bar,
            self.cfg.tab_bar_pos,
        );
        let two_row = ws.linux_titlebar && !lone_title && height > header_h + 0.5;
        let control_band = if two_row {
            (band.0, band.1, band.2, header_h)
        } else {
            band
        };
        let window_controls = self.linux_window_controls(ws, control_band, &button_layout);
        let (tab_row_y, tab_row_h) = if two_row {
            (y + header_h, (height - header_h).max(0.0))
        } else {
            (y, height)
        };
        let header_title_rect =
            two_row.then(|| linux_header_title_rect(control_band, scale, &button_layout));
        let active = ws.mux.active;
        // A close with the pointer holds a title-bar strip while the pointer
        // stays on it; a lone GNOME title is no tab and is never held.
        let hold = !lone_title && rect_contains(band, ws.cursor.x as f32, ws.cursor.y as f32);
        let mut strip_state = ws.titlebar_strip.get();
        // Whoever lays the strip out when the pointer has left it (the
        // window's hold on AppKit, a hit test, a paint) lets the hold go, so
        // ask for the frame that shows the tabs split evenly again.
        let held = strip_state.held.is_some();
        let HorizontalTabGeometry {
            arrow_rect,
            plus_rect,
            split_menu_rect,
            search_rect,
            lead,
            strip,
            layout,
        } = if two_row {
            linux_two_row_tab_geometry_in(
                band,
                tab_row_y,
                tab_row_h,
                scale,
                (n, active),
                &button_layout,
                &self.cfg,
                (&mut strip_state, hold),
            )
        } else {
            horizontal_tab_geometry_in(
                tab_lane,
                scale,
                (ws.linux_titlebar, ws.macos_titlebar_tabs),
                (n, active),
                &self.cfg,
                (&mut strip_state, hold),
            )
        };
        ws.titlebar_strip.set(strip_state);
        if held
            && strip_state.held.is_none()
            && let Some(window) = &ws.window
        {
            window.request_redraw();
        }
        // Tab positions count from past the GNOME header's leading `+` or centered inset.
        let x0 = (if two_row { band.0 } else { x0 }) + lead;
        // Tabs scrolled out of view are parked off-screen (kept in the segment
        // list, idx-indexed, so reorder / dock / ghost logic is undisturbed).
        let now = std::time::Instant::now();
        let silence = std::time::Duration::from_millis(self.cfg.tab_silence_threshold_ms);
        // A tab opened or closed: the strip reflows (`TabMotion`).
        let mut previous_tab = None;
        let segments: Vec<TabSeg> = labels
            .iter()
            .enumerate()
            .map(|(i, label)| {
                let x = layout
                    .xs
                    .get(i)
                    .copied()
                    .flatten()
                    .map_or(PARKED_TAB, |x| x0 + x);
                // Per-tab activity marker. Active tabs short-circuit to
                // Normal (the focused-tab accent already signals "you are
                // here") unless the bell rang in the focused pane and the user
                // has not answered it.
                let activity = tab_render_activity(ws, i, now, silence);
                // The last tab yields the trailing `▾`/`+` button reservation
                // in the full-width-aligned layout, so it is narrower than the
                // rest; every other layout has `last_width == width`.
                let seg_w = if i + 1 == n {
                    layout.last_width
                } else {
                    layout.width
                };
                let (x, seg_w) = match ws.mux.tabs.get(i) {
                    Some(tab) => ws.surface_motion.tabs.place(
                        tab.focus,
                        (x, seg_w),
                        PARKED_TAB,
                        now,
                        &mut previous_tab,
                    ),
                    None => (x, seg_w),
                };
                let rect = (x, tab_row_y, seg_w, tab_row_h);
                // A tab narrowed below its close button's width has no room
                // for one: the button would reach past it onto the arrows.
                let hovered = chrome_pointer(ws).is_some_and(|(x, y)| rect_contains(rect, x, y));
                let mut full_label = kettle_config::template::fill(
                    &self.cfg.tab_format,
                    &[
                        ("n", &(i + 1).to_string()),
                        ("title", label.path.as_deref().unwrap_or(&label.text)),
                    ],
                );
                if i == active && !recording_notice.is_empty() {
                    full_label = format!("{recording_notice} {full_label}");
                }
                // Horizontal tabs omit inline go-to-tab hints so titles stay
                // centered and uncluttered; hovering a tab shows its shortcut
                // in the tooltip, and `{n}` in `tab-format` remains available.
                let hint: Option<String> = None;
                let cell_w = self.overlay_text_cell_width(ws);
                let cell_w = if ws.macos_titlebar_tabs {
                    cell_w
                        * kettle_render::titlebar_tab_text_scale(
                            tab_row_h,
                            self.overlay_text_line_height(ws),
                            scale,
                            !lone_title,
                        )
                } else {
                    cell_w
                };
                let activity_lane = kettle_render::activity_lane(activity, scale);
                // A strip's only tab shows its close button on hover alone,
                // in a lane laid out for it at rest too, so its title holds
                // still. A lone header title is no tab: no close button or
                // hint.
                let mut content = if n == 1 && !lone_title {
                    kettle_render::hover_close_tab_content_layout(
                        rect,
                        hovered,
                        self.cfg.close_button_on_tab,
                        activity_lane,
                        &full_label,
                        cell_w,
                    )
                } else {
                    kettle_render::horizontal_tab_content_layout(
                        rect,
                        n > 1,
                        self.cfg.close_button_on_tab,
                        activity_lane,
                        &full_label,
                        hint.as_deref(),
                        cell_w,
                    )
                };
                // GNOME centres a header bar's title on the window.
                if lone_title {
                    let window_width = band.0 + band.2;
                    content.title = centered_title_lane(content.title, window_width * 0.5);
                }
                let close = content.close;
                TabSeg {
                    idx: i,
                    rect,
                    title_rect: content.title,
                    hint: content.hint.zip(hint),
                    // ✕ hit zone = the trailing `height`-wide square.
                    close,
                    title: label.text.clone(),
                    path: label.path.clone(),
                    active: i == active,
                    activity,
                }
            })
            .collect();
        let segments_hovered = segments
            .iter()
            .find(|s| chrome_pointer(ws).is_some_and(|(x, y)| rect_contains(s.rect, x, y)))
            .map(|s| s.idx);
        let arrow_width = layout.arrow_width;
        let to_btn = |ox: Option<f32>| {
            ox.map_or((0.0, 0.0, 0.0, 0.0), |x| {
                (x0 + x, tab_row_y, arrow_width, tab_row_h)
            })
        };
        let (new_tab_icon_mask, new_tab_menu_icon_mask) = Self::titlebar_symbol_masks(ws, scale);
        let linux_new_tab_split_menu_open = ws.linux_titlebar
            && ws
                .context_menu
                .as_ref()
                .is_some_and(|menu| matches!(menu.origin, MenuOrigin::NewTab { compact: true }));
        let mut bar = TabBar {
            window_controls,
            pressed_new_tab: ws.pressed_new_tab,
            pressed_new_tab_menu: ws.pressed_new_tab_menu,
            new_tab_menu_open: ws.context_menu.as_ref().is_some_and(|menu| {
                if ws.linux_titlebar {
                    matches!(menu.origin, MenuOrigin::MainMenu)
                } else {
                    menu.origin.is_new_tab()
                }
            }),
            new_tab_shortcut: chrome_button_description(
                &self.cfg.keybinds,
                NewTabHoverTarget::Plus,
                &self.ui_text,
            ),
            tooltip: None,
            tooltip_suffix: None,
            tooltip_anchor: None,
            in_titlebar: ws.macos_titlebar_tabs,
            linux_header: ws.linux_titlebar,
            lone_title,
            header_height: if two_row { header_h } else { 0.0 },
            header_title_rect,
            recording_notice,
            height,
            y,
            segments,
            new_tab: plus_rect,
            new_tab_menu: arrow_rect,
            hovered_new_tab: ws.hovered_new_tab,
            hovered_new_tab_menu: ws.hovered_new_tab_menu,
            search: search_rect,
            hovered_search: ws.hovered_search,
            pressed_search: ws.pressed_search,
            search_open: ws.search.open,
            // Broadcast indicator on the active tab.
            broadcast: ws.mux.is_broadcast_on(),
            // Close hover and tab hover share the physical pointer geometry.
            hovered_close_idx: ws.hovered_close_idx,
            pressed_close_idx: pressed_tab_close_idx(ws),
            // The lone title has no hover state of its own to paint.
            hovered_tab_idx: segments_hovered.filter(|_| !lone_title),
            // While a tab-bar drag is in progress, hand
            // the renderer the cursor x so it paints a translucent
            // ghost of the dragged segment under the cursor.
            drag_cursor_x: if ws.tab_drag_active && ws.tab_drag_press.is_none() {
                Some(ws.cursor.x as f32)
            } else {
                None
            },
            drag_cursor_y: None,
            // Tear-off UX: pre-tear ghost escalation.
            tear_lift: self.tear_lift_for(ws),
            // Re-dock: vertical insertion line at the docked tab's landing slot,
            // anchored to the visible edge before or after the landing slot.
            insert_marker: ws.dock_preview.map(|idx| {
                let x = horizontal_tab_insert_x(&layout, idx, strip);
                (
                    x0 + x,
                    tab_row_y,
                    kettle_render::tab_drag::INSERT_MARKER_PX,
                    tab_row_h,
                )
            }),
            // Tear-off UX: the dock-highlight canvas.
            band,
            scroll_left: to_btn(layout.arrow_left),
            scroll_right: to_btn(layout.arrow_right),
            hovered_scroll_left: ws.hovered_scroll_arrow == Some(false),
            hovered_scroll_right: ws.hovered_scroll_arrow == Some(true),
            pressed_scroll_left: ws.pressed_scroll_arrow == Some(false)
                && ws.hovered_scroll_arrow == Some(false),
            pressed_scroll_right: ws.pressed_scroll_arrow == Some(true)
                && ws.hovered_scroll_arrow == Some(true),
            peek_badges: Vec::new(),
            new_tab_icon_mask,
            new_tab_menu_icon_mask,
            linux_new_tab_split_menu: split_menu_rect,
            hovered_linux_new_tab_split_menu: ws.hovered_linux_new_tab_split_menu,
            pressed_linux_new_tab_split_menu: ws.pressed_linux_new_tab_split_menu,
            linux_new_tab_split_menu_open,
            linux_yaru_icons: self.linux_yaru_icons(ws.linux_titlebar),
            linux_rounded_top_corners: Self::linux_rounded_top_corners(ws),
        };
        bar.peek_badges = self.horizontal_tab_peek_badges(ws, &bar);
        self.attach_strip_tooltip(ws, &mut bar);
        bar
    }

    fn linux_yaru_icons(&self, linux_titlebar: bool) -> bool {
        linux_titlebar
            && self
                .system_motion
                .get()
                .is_some_and(|motion| motion.is_yaru_icons())
    }

    fn linux_rounded_top_corners(ws: &WindowState) -> bool {
        ws.linux_titlebar
            && ws
                .window
                .as_ref()
                .is_some_and(|w| !w.is_maximized() && w.fullscreen().is_none())
    }

    #[allow(unused_variables)]
    fn titlebar_symbol_masks(
        ws: &WindowState,
        scale: f32,
    ) -> (
        Option<kettle_render::SymbolMask>,
        Option<kettle_render::SymbolMask>,
    ) {
        #[cfg(target_os = "macos")]
        if ws.macos_titlebar_tabs && !ws.linux_titlebar {
            return (
                crate::macos_symbols::rasterize_titlebar_symbol("plus", 13.0, scale),
                crate::macos_symbols::rasterize_titlebar_symbol("chevron.down", 10.5, scale),
            );
        }
        (None, None)
    }

    pub(super) fn title_edit_rect(&self, ws: &WindowState) -> kettle_render::Rect4 {
        if let Some(inline) = self.inline_title_edit_rect(ws) {
            return inline;
        }
        let (w, h) = ws
            .renderer
            .as_ref()
            .map(|r| r.surface_size())
            .unwrap_or((800, 600));
        let (sw, sh) = (w as f32, h as f32);
        let bar = self.tab_bar(ws);
        let row_h = ws.renderer.as_ref().map(|r| r.cell_h + 8.0).unwrap_or(24.0);
        let content_y = self.area(ws).1;
        let rect = title_edit_rect_for(
            self.cfg.tab_bar_pos.is_vertical(),
            bar.y,
            bar.height,
            content_y,
            sw,
            sh,
            row_h,
        );
        if ws.linux_titlebar {
            if bar.header_height > 0.0 {
                return (0.0, bar.tab_row_y(), sw, bar.tab_row_height());
            }
            let (left, right) = self.linux_button_layout(ws).reservations(sw, bar.height);
            return (
                rect.0 + left,
                rect.1,
                (rect.2 - left - right).max(0.0),
                rect.3,
            );
        }
        if let Some(band) = Self::macos_titlebar_band(ws) {
            (
                rect.0 + band.left,
                rect.1,
                (rect.2 - band.left).max(0.0),
                rect.3,
            )
        } else {
            rect
        }
    }

    /// Tab-bar layout for `TabBarPos::Left` / `Right`. Stacks segments
    /// vertically, each `cfg.tab_bar_width` × `tab_bar_h`, with the new-tab
    /// `+` below them. Rows that do not fit scroll; see [`side_tab_rows`].
    pub(super) fn tab_bar_vertical(&self, ws: &WindowState, band: Rect, height: f32) -> TabBar {
        let (strip_x, strip_y, strip_w, sh) = band;
        let labels = ws.mux.tab_labels(&self.ui_text);
        let active = ws.mux.active;
        let now = std::time::Instant::now();
        let silence = std::time::Duration::from_millis(self.cfg.tab_silence_threshold_ms);
        // While a top-bar title editor is active, it takes the window's top row
        // across both the strip and the panes; the strip starts below it.
        let lead = self.vertical_title_edit_h(ws);
        let strip_rows = ((sh - lead) / height).floor().max(0.0) as usize;
        let rows = strip_rows;
        let layout = side_tab_rows(labels.len(), active, rows);
        let row_y = |row: usize| strip_y + lead + row as f32 * height;
        // Rows scrolled out of view are parked off-screen, kept in the segment
        // list as the horizontal bar keeps its own.
        let shown = layout.first..layout.first + layout.shown;
        let segments: Vec<TabSeg> = labels
            .iter()
            .enumerate()
            .map(|(i, label)| {
                let seg_y = if shown.contains(&i) {
                    row_y(layout.top + i - layout.first)
                } else {
                    PARKED_TAB
                };
                let activity = tab_render_activity(ws, i, now, silence);
                let rect = (strip_x, seg_y, strip_w, height);
                let closable = self.cfg.close_button_on_tab && strip_w >= height;
                let close = tab_close_rect(strip_x + strip_w - height, seg_y, height, closable);
                TabSeg {
                    idx: i,
                    rect,
                    title_rect: tab_title_rect(rect, close, closable),
                    hint: None,
                    // ✕ hit zone = the trailing-right square of the
                    // segment (same axis convention as horizontal).
                    close,
                    title: label.text.clone(),
                    path: label.path.clone(),
                    active: i == active,
                    activity,
                }
            })
            .collect();
        // `+` is left out of a strip with no row to spare for it.
        let plus_y = if layout.plus < rows {
            row_y(layout.plus)
        } else {
            PARKED_TAB
        };
        let arrow = |row: usize| {
            if layout.arrows {
                (strip_x, row_y(row), strip_w, height)
            } else {
                (0.0, 0.0, 0.0, 0.0)
            }
        };
        let (menu, plus) = split_new_tab_button(
            (strip_x, plus_y, strip_w, height),
            height.min(strip_w * 0.5),
        );
        let hovered_tab_idx = segments
            .iter()
            .find(|s| chrome_pointer(ws).is_some_and(|(x, y)| rect_contains(s.rect, x, y)))
            .map(|s| s.idx);
        let mut bar = TabBar {
            window_controls: Vec::new(),
            pressed_new_tab: ws.pressed_new_tab,
            pressed_new_tab_menu: ws.pressed_new_tab_menu,
            new_tab_menu_open: ws
                .context_menu
                .as_ref()
                .is_some_and(|menu| menu.origin.is_new_tab()),
            new_tab_shortcut: chrome_button_description(
                &self.cfg.keybinds,
                NewTabHoverTarget::Plus,
                &self.ui_text,
            ),
            tooltip: None,
            tooltip_suffix: None,
            tooltip_anchor: None,
            in_titlebar: false,
            linux_header: false,
            lone_title: false,
            header_height: 0.0,
            header_title_rect: None,
            recording_notice: String::new(),
            height,
            y: strip_y,
            segments,
            new_tab: plus,
            new_tab_menu: menu,
            hovered_new_tab: ws.hovered_new_tab,
            hovered_new_tab_menu: ws.hovered_new_tab_menu,
            search: (0.0, 0.0, 0.0, 0.0),
            hovered_search: false,
            pressed_search: false,
            search_open: false,
            broadcast: ws.mux.is_broadcast_on(),
            hovered_close_idx: ws.hovered_close_idx,
            pressed_close_idx: pressed_tab_close_idx(ws),
            hovered_tab_idx,
            // A vertical strip's ghost rides the cursor's y down a fixed
            // column, so the main-axis coordinate is `y` here and `x` on the
            // horizontal bar. Using `x` here would pin the ghost to the top of
            // the strip and slide it sideways out of the bar.
            drag_cursor_x: None,
            drag_cursor_y: if ws.tab_drag_active && ws.tab_drag_press.is_none() {
                Some(ws.cursor.y as f32)
            } else {
                None
            },
            tear_lift: self.tear_lift_for(ws),
            // Re-dock: horizontal insertion line across the strip at the docked
            // tab's landing slot, or at the near edge of the rows shown when
            // that slot is scrolled out of view.
            insert_marker: ws.dock_preview.map(|idx| {
                let slot = idx.min(labels.len()).clamp(shown.start, shown.end);
                let iy = row_y(layout.top + slot - layout.first)
                    .min(strip_y + sh - kettle_render::tab_drag::INSERT_MARKER_PX)
                    .max(strip_y);
                (
                    strip_x,
                    iy,
                    strip_w,
                    kettle_render::tab_drag::INSERT_MARKER_PX,
                )
            }),
            // Tear-off UX: the dock-highlight canvas is the whole vertical strip.
            band,
            // `⌃` above the rows shown and `⌄` below them step to the previous
            // and next tab, which scrolls the strip.
            scroll_left: arrow(0),
            scroll_right: arrow(layout.plus.saturating_sub(1)),
            hovered_scroll_left: ws.hovered_scroll_arrow == Some(false),
            hovered_scroll_right: ws.hovered_scroll_arrow == Some(true),
            pressed_scroll_left: ws.pressed_scroll_arrow == Some(false)
                && ws.hovered_scroll_arrow == Some(false),
            pressed_scroll_right: ws.pressed_scroll_arrow == Some(true)
                && ws.hovered_scroll_arrow == Some(true),
            peek_badges: Vec::new(),
            new_tab_icon_mask: None,
            new_tab_menu_icon_mask: None,
            linux_new_tab_split_menu: (0.0, 0.0, 0.0, 0.0),
            hovered_linux_new_tab_split_menu: false,
            pressed_linux_new_tab_split_menu: false,
            linux_new_tab_split_menu_open: false,
            linux_yaru_icons: false,
            linux_rounded_top_corners: false,
        };
        self.attach_strip_tooltip(ws, &mut bar);
        bar
    }

    /// What a primary release does after a press on `+` or GNOME's Find
    /// (`release_strip_button`): `+` opens a tab and Find opens or closes
    /// Find, as its shortcut does, when the release lands back on the button.
    /// Native and ctl releases both come here.
    pub(super) fn act_on_strip_release(
        &mut self,
        ws: &mut WindowState,
        released: Option<NewTabHoverTarget>,
    ) {
        match released {
            Some(NewTabHoverTarget::Plus) => {
                let area = self.area(ws);
                let (cols, rows) = self.grid_of(ws, area);
                let geometry = self.pty_geometry_for_grid(ws, cols, rows);
                // Log a `+`-button new-tab spawn failure rather than
                // swallowing it, and fire TabAdd on success so Lua `TabAdd`
                // and dev-record see the new tab.
                let pre = self.focus_key(ws);
                match ws.mux.new_tab_geometry(&self.cfg, geometry, self.waker()) {
                    Ok(()) => {
                        self.note_focus_change(ws, pre);
                        self.fire_tab_add_event(ws);
                    }
                    Err(e) => log::warn!("could not open a new tab (+ button): {e}"),
                }
                // A second tab can bring the strip in, which takes room
                // from the panes.
                self.resize_all(ws);
            }
            Some(NewTabHoverTarget::Search) => self.toggle_header_find(ws),
            Some(NewTabHoverTarget::Menu | NewTabHoverTarget::SplitMenu) | None => {}
        }
        if let Some(window) = &ws.window {
            window.request_redraw();
        }
    }

    /// Close tab `idx` for a release over its close button, or a middle
    /// click on it, native or ctl. Both destroy as much as `Action::CloseTab`
    /// and so ask the same `ask-before-closing` question, naming the tab by a
    /// pane it holds since it need not be the focused one. Plugins hear of
    /// the close, and a title-bar strip then holds its tabs under the
    /// pointer. Says whether the window is closing with its last tab.
    pub(super) fn close_tab_with_pointer(
        &mut self,
        ws: &mut WindowState,
        idx: usize,
        bar: &TabBar,
    ) -> bool {
        let (panes, busy) = tab_close_scope(ws, idx);
        if let Some(anchor) = Some(ws.mux.tab_anchor_panes(idx)).filter(|a| !a.is_empty())
            && self.confirm_close(ws, panes, busy, ConfirmAction::CloseTabHolding(anchor))
        {
            return false;
        }
        // Closing a tab can shift focus to another (`reap_tabs`'s
        // bookkeeping): treat it as any focus change, so the cursor on the
        // now-active tab shows at once.
        let pre = self.focus_key(ws);
        let before = ws.titlebar_strip.get();
        if ws.mux.close_tab_at(idx) {
            // The last tab: save the (empty) session so the next launch
            // starts fresh, as the other exit paths do.
            self.fire_tab_close_event(ws, idx);
            self.save_session(ws);
            self.request_window_close(ws.seq);
            return true;
        }
        self.fire_tab_close_event(ws, idx);
        self.note_focus_change(ws, pre);
        hold_tabs_after_pointer_close(ws, bar, before);
        false
    }

    /// A primary press, native or ctl, on the body of tab `idx` at `at`,
    /// which it has just made the active tab. The second press of a
    /// double-click opens that tab's title editor and takes the press, so no
    /// drag arms; any other press is noted as a possible first.
    pub(super) fn double_click_tab(
        &mut self,
        ws: &mut WindowState,
        idx: usize,
        at: (f32, f32),
        event_loop: &ActiveEventLoop,
    ) -> bool {
        let now = std::time::Instant::now();
        let scale = ws
            .window
            .as_ref()
            .map_or(ws.startup_scale, |w| w.scale_factor() as f32);
        if tab_double_click(ws.tab_click.take(), now, idx, at, 4.0 * scale) {
            self.handle_action(ws, Action::EditTabTitle, event_loop);
            return true;
        }
        ws.tab_click = Some((now, idx, at.0, at.1));
        false
    }

    /// A press on an overflow arrow, native or ctl. A title-bar strip
    /// scrolls one tab and leaves the active tab as it is, as a browser's tab
    /// strip does; any other strip follows its active tab, so the selection
    /// moves one tab.
    pub(super) fn press_tab_scroll_arrow(
        &mut self,
        ws: &mut WindowState,
        bar: &TabBar,
        forward: bool,
    ) {
        ws.pressed_scroll_arrow = Some(forward);
        if bar.in_titlebar {
            let mut strip = ws.titlebar_strip.get();
            strip.scroll(if forward { 1 } else { -1 }, ws.mux.tabs.len());
            ws.titlebar_strip.set(strip);
            return;
        }
        let pre = self.focus_key(ws);
        if forward {
            ws.mux.next_tab();
        } else {
            ws.mux.prev_tab();
        }
        self.note_focus_change(ws, pre);
    }

    /// The wheel or a horizontal swipe over the strip, `step` tabs toward
    /// its end (negative: toward its start). An overflowing title-bar strip
    /// scrolls, staying put at either end; says whether it took the step,
    /// leaving any other strip to move the selection.
    pub(super) fn scroll_titlebar_strip(&self, ws: &WindowState, step: isize) -> bool {
        // Laid out first, so the scroll starts from what is on screen.
        if !wheel_scrolls_strip(&self.tab_bar(ws)) {
            return false;
        }
        let mut strip = ws.titlebar_strip.get();
        strip.scroll(step, ws.mux.tabs.len());
        ws.titlebar_strip.set(strip);
        true
    }

    /// Compose the status-bar contents (HH:MM:SS · theme ·
    /// focused-pane title). Returns `StatusBar::hidden` when the
    /// config has it off. The renderer's draw is a no-op on a
    /// hidden status bar so this is cheap even when never visible.
    /// Takes `ws` mutably only because `Mux::focused` does; nothing
    /// is mutated here.
    pub(super) fn build_status_bar(&mut self, ws: &mut WindowState) -> kettle_render::StatusBar {
        if matches!(self.cfg.status_bar, kettle_config::StatusBarMode::Off) {
            return kettle_render::StatusBar::hidden();
        }
        let h = self.status_bar_h(ws);
        let surface_h = ws
            .renderer
            .as_ref()
            .map(|r| r.surface_size().1 as f32)
            .unwrap_or(600.0);
        let tab_top_h = if matches!(self.cfg.tab_bar_pos, TabBarPos::Top) {
            self.tab_bar_h(ws)
        } else {
            0.0
        };
        let y = status_bar_y(
            surface_h,
            h,
            self.cfg.status_bar,
            tab_top_h,
            self.search_bar_h(ws),
        );
        // Compose text: local HH:MM:SS · theme · focused pane title.
        let (hh, mm, ss) = crate::wall_clock::now_local();
        let title = ws
            .mux
            .focused()
            .map(|p| p.title.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "kettle".to_string());
        // Cap the title at a character budget so a chatty
        // prompt that puts the full cwd in the window title
        // (e.g. `PROMPT_COMMAND='echo -ne "\033]0;$PWD\007"'`)
        // doesn't overflow the strip's 1-cell height. Pure helper
        // so we can drift-guard it in tests.
        let title_capped = cap_title_for_status_bar(&title, 60);
        let text = format!(
            "{hh:02}:{mm:02}:{ss:02}  ·  {}  ·  {title_capped}",
            self.ui_text.theme_name(&self.cfg.theme_name)
        );
        kettle_render::StatusBar { height: h, y, text }
    }

    /// The update notice this process shows, if any.
    pub(super) fn update_notice(&self) -> Option<crate::update_notice::Notice> {
        crate::update_notice::active_notice(&self.update_facts, self.update_restart_dismissed)
    }

    /// Read local update facts off the event loop, throttled on focus changes.
    pub(super) fn request_update_facts(&mut self, force: bool) {
        let now = std::time::Instant::now();
        if !force
            && self
                .update_facts_requested
                .is_some_and(|at| now.duration_since(at) < UPDATE_FACTS_THROTTLE)
        {
            return;
        }
        self.update_facts_requested = Some(now);
        if !self.update_facts_refresh.begin() {
            return;
        }
        let proxy = self.proxy.clone();
        let install = self.startup.update_install.clone();
        let policy = self.cfg.update_policy;
        if std::thread::Builder::new()
            .name("kettle-update-facts".into())
            .spawn(move || {
                let facts =
                    crate::update_check::read_facts(&install, policy, env!("CARGO_PKG_VERSION"));
                let _ = proxy.send_event(UserEvent::UpdateFacts(Box::new(facts)));
            })
            .is_err()
        {
            self.update_facts_refresh.complete();
            log::warn!("could not start update facts read");
        }
    }

    /// Refresh update facts without changing terminal geometry.
    pub(super) fn apply_update_facts(
        &mut self,
        ws: &mut WindowState,
        mut facts: crate::update_notice::UpdateFacts,
    ) {
        self.update_local_dismissals.apply(&mut facts);
        self.update_toast_unavailable = None;
        if self.update_facts != facts {
            let previous = self.update_notice();
            self.update_facts = facts;
            if previous != self.update_notice() {
                self.update_toast_retry = None;
            }
            self.redraw_for_update_notice(ws);
        }
    }

    fn redraw_for_update_notice(&mut self, ws: &mut WindowState) {
        for window in std::iter::once(&mut *ws).chain(self.windows.values_mut()) {
            window.accessibility_pending = true;
            if let Some(w) = &window.window {
                w.request_redraw();
            }
        }
    }

    /// Open the release page of the active notice. Opening does not dismiss
    /// it. False when no notice is active.
    pub(super) fn open_update_release(&mut self, ws: &mut WindowState) -> bool {
        let Some(url) = self
            .update_notice()
            .and_then(|notice| crate::update_notice::release_url(&notice.tag))
        else {
            return false;
        };
        self.open_url(ws, &url, LinkSource::Kettle);
        true
    }

    /// Dismiss the active notice: Available and Failed for every process,
    /// per tag; Restart pending for this process until it exits. False when
    /// no notice is active.
    pub(super) fn dismiss_update_notice(&mut self, ws: &mut WindowState) -> bool {
        self.dismiss_update_toast(ws);
        use crate::update_notice::NoticeKind;
        let Some(notice) = self.update_notice() else {
            return false;
        };
        match notice.kind {
            NoticeKind::Available => {
                crate::update_check::record_dismissed(&notice.tag);
                self.update_local_dismissals.available = Some(notice.tag.clone());
                self.update_facts.dismissed_available = Some(notice.tag);
            }
            NoticeKind::Failed => {
                crate::update_check::record_dismissed_failed(&notice.tag);
                self.update_local_dismissals.failed = Some(notice.tag.clone());
                self.update_facts.dismissed_failed = Some(notice.tag);
            }
            NoticeKind::RestartPending => self.update_restart_dismissed = true,
        }
        self.redraw_for_update_notice(ws);
        true
    }
}

/// Horizontal tab-bar layout. Tabs divide `strip` evenly and **fill the bar**
/// (two tabs each take half). There is intentionally no max width; tabs always
/// maximize width. When `scroll` is on and they would shrink below `min_w`, the
/// bar overflows: tabs stay at `min_w`, `‹ ›` arrow buttons (each `arrow_w`
/// wide) reserve the strip ends, and only whole tabs that fit between them are
/// shown, chosen so the active tab is visible (pinned to the trailing edge once
/// it scrolls past the first page). Pure (no `&self`, renderer, or winit), so
/// it is unit-testable.
pub(super) fn horizontal_tab_insert_x(layout: &TabStripLayout, index: usize, strip: f32) -> f32 {
    layout
        .xs
        .get(index)
        .copied()
        .flatten()
        .or_else(|| {
            layout
                .xs
                .iter()
                .enumerate()
                .take(index)
                .rev()
                .find_map(|(previous, x)| {
                    x.map(|x| {
                        x + if previous + 1 == layout.xs.len() {
                            layout.last_width
                        } else {
                            layout.width
                        }
                    })
                })
        })
        .or_else(|| layout.xs.iter().copied().flatten().next())
        .unwrap_or(0.0)
        .clamp(
            0.0,
            (strip - kettle_render::tab_drag::INSERT_MARKER_PX).max(0.0),
        )
}

pub(super) struct TabStripLayout {
    /// Per-tab width for every tab EXCEPT the last one.
    pub(super) width: f32,
    /// Width of the LAST tab. Equal to `width` in every layout except the
    /// full-width-aligned one, where the last tab yields the trailing `▾`/`+`
    /// button reservation so the other tab boundaries land on the same grid as
    /// vertical pane splits.
    pub(super) last_width: f32,
    /// On-screen left x per tab, or `None` when scrolled out of view.
    pub(super) xs: Vec<Option<f32>>,
    /// Left x of the `‹` / `›` scroll buttons when the bar overflows.
    pub(super) arrow_left: Option<f32>,
    pub(super) arrow_right: Option<f32>,
    /// The width of each scroll button, as laid out; 0 without them.
    pub(super) arrow_width: f32,
}

impl TabStripLayout {
    fn empty(n: usize) -> Self {
        Self {
            width: 0.0,
            last_width: 0.0,
            xs: vec![None; n.max(1)],
            arrow_left: None,
            arrow_right: None,
            arrow_width: 0.0,
        }
    }

    /// Every tab `width` wide from the strip's start, none scrolled away.
    fn even(n: usize, width: f32) -> Self {
        Self {
            width,
            last_width: width,
            xs: (0..n.max(1)).map(|i| Some(i as f32 * width)).collect(),
            arrow_left: None,
            arrow_right: None,
            arrow_width: 0.0,
        }
    }

    /// `slots` tabs `width` wide from `first`, between `‹` at the strip's
    /// start and `›` right after them, each `arrow` wide.
    fn scrolled(n: usize, (first, slots): (usize, usize), width: f32, arrow: f32) -> Self {
        let n = n.max(1);
        let xs = (0..n)
            .map(|i| (i >= first && i < first + slots).then(|| arrow + (i - first) as f32 * width))
            .collect();
        Self {
            width,
            last_width: width,
            xs,
            arrow_left: Some(0.0),
            arrow_right: Some(arrow + slots as f32 * width),
            arrow_width: arrow,
        }
    }
}

pub(super) fn tab_strip_layout(
    n: usize,
    active: usize,
    strip: f32,
    trailing_reserve: f32,
    arrow_w: f32,
    min_w: f32,
    scroll: bool,
) -> TabStripLayout {
    let n = n.max(1);
    if strip < 2.0 {
        return TabStripLayout::empty(n);
    }
    let strip = strip.max(1.0);
    let min_w = min_w.max(1.0);
    let reserve = trailing_reserve.max(0.0);
    // Preferred layout: divide the FULL bar width (the button-trimmed `strip`
    // PLUS the trailing `▾`/`+` reservation) evenly, so tab boundaries fall on
    // the same grid as vertical pane splits — with 2 tabs the tab1/tab2
    // boundary lands at the window centre, in line with a 50/50 split's
    // divider. Only the LAST tab is shortened to yield the button reservation
    // (its right edge stops at `strip`); every other tab is `even_full` wide.
    // Used whenever the shortened last tab still clears `min_w` (so no tab is
    // driven below the floor). `reserve == 0` degrades to plain even fill.
    let full = strip + reserve;
    let even_full = full / n as f32;
    let last_full = even_full - reserve;
    if last_full >= min_w {
        let xs = (0..n).map(|i| Some(i as f32 * even_full)).collect();
        return TabStripLayout {
            width: even_full,
            last_width: last_full,
            xs,
            arrow_left: None,
            arrow_right: None,
            arrow_width: 0.0,
        };
    }
    let even = strip / n as f32;
    if !scroll || even >= min_w {
        // Full-width alignment would shrink the last tab below `min_w`, so fall
        // back to the original behavior: tabs divide the button-trimmed `strip`
        // evenly and fill it, left-packed. (With scrolling off and many tabs,
        // width may fall below min_w — they just keep shrinking, no overflow.)
        let width = even;
        let xs = (0..n).map(|i| Some(i as f32 * width)).collect();
        return TabStripLayout {
            width,
            last_width: width,
            xs,
            arrow_left: None,
            arrow_right: None,
            arrow_width: 0.0,
        };
    }
    // Overflow: tabs at `min_w`, arrows reserve both ends, whole tabs only. A
    // strip with less than `min_w` between its arrows still shows the active
    // tab, narrowed to that room, rather than drawn over the arrows and buttons.
    let arrow_w = arrow_w.clamp(1.0, strip / 2.0);
    let room = (strip - 2.0 * arrow_w).max(0.0);
    let width = min_w.min(room);
    let count = if width > 0.0 {
        ((room / width).floor() as usize).clamp(1, n)
    } else {
        1
    };
    let first = first_shown_tab(n, active, count);
    let x0 = arrow_w;
    let xs = (0..n)
        .map(|i| {
            if i >= first && i < first + count {
                Some(x0 + (i - first) as f32 * width)
            } else {
                None
            }
        })
        .collect();
    TabStripLayout {
        width,
        last_width: width,
        xs,
        arrow_left: Some(0.0),
        arrow_right: Some(strip - arrow_w),
        arrow_width: arrow_w,
    }
}

/// The first of `count` consecutive tabs, out of `n`, that an overflowing tab
/// bar shows: page one while it holds the active tab, else the window that
/// ends at the active tab. Both bar directions scroll this way, so moving the
/// selection is how a bar scrolls.
fn first_shown_tab(n: usize, active: usize, count: usize) -> usize {
    let count = count.clamp(1, n.max(1));
    if active < count {
        0
    } else {
        (active + 1 - count).min(n.max(1) - count)
    }
}

/// Whether the wheel over `bar` scrolls it rather than moving the selection:
/// a title-bar strip that overflows, so it shows its arrows.
pub(super) fn wheel_scrolls_strip(bar: &TabBar) -> bool {
    bar.in_titlebar && bar.scroll_left.2 > 0.0 && bar.scroll_left.3 > 0.0
}

/// After a close with the pointer on a title-bar strip, hold the remaining
/// tabs' width and place while the pointer stays on the strip, as browsers
/// do, so the next tab's close button comes to rest under it. `before` is
/// the strip as laid out for the press; a plain strip is never held.
pub(super) fn hold_tabs_after_pointer_close(ws: &WindowState, bar: &TabBar, before: TitlebarStrip) {
    if !bar.in_titlebar {
        return;
    }
    let mut strip = ws.titlebar_strip.get();
    strip.held = before.held_after_close(ws.mux.tabs.len());
    ws.titlebar_strip.set(strip);
}

/// Where a tab bar parks the tabs it does not show: far off-screen on its
/// main axis, kept in the segment list so indices stay put.
pub(super) const PARKED_TAB: f32 = -100_000.0;

/// Whether a rendered tab segment is on screen rather than parked.
pub(super) fn tab_shown(seg: &kettle_render::TabSeg) -> bool {
    seg.rect.0 > PARKED_TAB / 2.0 && seg.rect.1 > PARKED_TAB / 2.0
}

/// Rows of a side tab bar with `rows` rows for its tabs and `+` (the update
/// chip's row not counted). While every tab and `+` fit, the tabs stack from
/// the top and `+` follows the last. Otherwise `⌃` and `⌄` rows bracket as
/// many whole tabs as fit, chosen by [`first_shown_tab`] so the active tab is
/// always shown, with `+` below `⌄`. A strip too short for the arrows shows
/// the active tab and `+` alone, and one with a single row (or less) the
/// active tab alone: `plus` is then `rows` or more, a row the strip lacks.
/// Pure, like [`tab_strip_layout`].
#[derive(Debug, PartialEq)]
pub(super) struct SideTabRows {
    /// The first tab shown, and how many are shown from it.
    pub(super) first: usize,
    pub(super) shown: usize,
    /// The row of the first tab shown: 1 below `⌃`, else 0.
    pub(super) top: usize,
    /// The row of `+`; `⌄` is the row above it when `arrows`.
    pub(super) plus: usize,
    pub(super) arrows: bool,
}

pub(super) fn side_tab_rows(n: usize, active: usize, rows: usize) -> SideTabRows {
    let n = n.max(1);
    if n < rows {
        return SideTabRows {
            first: 0,
            shown: n,
            top: 0,
            plus: n,
            arrows: false,
        };
    }
    if rows < 4 {
        let shown = rows.saturating_sub(1).clamp(1, n);
        return SideTabRows {
            first: first_shown_tab(n, active, shown),
            shown,
            top: 0,
            plus: shown,
            arrows: false,
        };
    }
    let shown = rows - 3;
    SideTabRows {
        first: first_shown_tab(n, active, shown),
        shown,
        top: 1,
        plus: shown + 2,
        arrows: true,
    }
}

/// Physical rectangles shared by paint, hit tests, AccessKit and ctl.
/// Reserve a leading gap, a gap between controls, and an outside drag margin.
pub(super) fn horizontal_new_tab_controls(
    band: kettle_render::Rect4,
    scale: f32,
    dropdown: bool,
) -> (kettle_render::Rect4, kettle_render::Rect4, f32) {
    let side = band.3.max(28.0 * scale);
    let gap = 4.0 * scale;
    let edge = 8.0 * scale;
    let reserve = side + edge + gap + if dropdown { side + gap } else { 0.0 };
    let y = band.1 + (band.3 - side).max(0.0) * 0.5;
    let plus_x = band.0 + band.2 - edge - side;
    let plus = if plus_x >= band.0 {
        (plus_x, y, side, side)
    } else {
        (0.0, 0.0, 0.0, 0.0)
    };
    let menu_x = plus_x - gap - side;
    let menu = if dropdown && plus.2 > 0.0 && menu_x >= band.0 {
        (menu_x, y, side, side)
    } else {
        (0.0, 0.0, 0.0, 0.0)
    };
    (menu, plus, reserve)
}

/// The live shortcut a strip control's tooltip names: whatever key runs the
/// control's action, so it follows a rebind and is gone when unbound.
pub(super) fn chrome_button_shortcut(
    bindings: &kettle_config::keybinds::Bindings,
    target: NewTabHoverTarget,
) -> Option<String> {
    kettle_config::keybinds::ui_hint_label(bindings, &chrome_button_action(target))
}

fn chrome_button_action(target: NewTabHoverTarget) -> Action {
    match target {
        NewTabHoverTarget::Search => Action::StartSearch,
        NewTabHoverTarget::Menu | NewTabHoverTarget::SplitMenu | NewTabHoverTarget::Plus => {
            Action::NewTab
        }
    }
}

pub(super) fn chrome_button_description(
    bindings: &kettle_config::keybinds::Bindings,
    target: NewTabHoverTarget,
    tr: &kettle_i18n::Translator,
) -> Option<String> {
    let macos = cfg!(target_os = "macos");
    kettle_config::keybinds::hint_trigger(bindings, &chrome_button_action(target), macos)
        .map(|trigger| trigger.spoken_label(macos, tr))
}

/// What a chrome tooltip says and the control it names. `anchor` is the
/// control's rect when it is not one of the strip's own buttons, which the
/// renderer finds from their hover state.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct ChromeTooltip {
    pub(super) target: crate::tooltip::TooltipTarget,
    pub(super) text: String,
    pub(super) suffix: Option<String>,
    pub(super) anchor: Option<kettle_render::Rect4>,
    /// Where the pointer names this control: a press hides its tooltip
    /// until the pointer leaves this. Everywhere in it, and nowhere outside
    /// it, the pointer names this target.
    pub(super) rect: kettle_render::Rect4,
}

/// Canonical trailing shortcut suffix kept visible after an ellipsis when a
/// tooltip truncates.
pub(super) fn tooltip_suffix(shortcut: Option<&str>) -> Option<String> {
    shortcut
        .filter(|key| !key.is_empty())
        .map(|key| format!("  {key}"))
}

/// Pair a tooltip label with its optional trailing shortcut suffix.
pub(super) fn tooltip_with_shortcut(
    label: impl Into<String>,
    shortcut: Option<&str>,
) -> (String, Option<String>) {
    let label = label.into();
    match tooltip_suffix(shortcut) {
        Some(suffix) => (format!("{label}{suffix}"), Some(suffix)),
        None => (label, None),
    }
}

/// Where a tab names its own title: the whole tab but its close button,
/// which sits at its trailing end and names nothing.
pub(super) fn tab_title_region(seg: &kettle_render::TabSeg) -> kettle_render::Rect4 {
    let (x, y, w, h) = seg.rect;
    if seg.close.2 > 0.0 && seg.close.3 > 0.0 {
        (x, y, (seg.close.0 - x).clamp(0.0, w), h)
    } else {
        seg.rect
    }
}

/// What a strip tooltip needs besides the window's own state.
pub(super) struct StripTooltipContext<'a> {
    /// A modal owns the pointer.
    pub(super) modal_open: bool,
    pub(super) bindings: &'a kettle_config::keybinds::Bindings,
    pub(super) tr: &'a kettle_i18n::Translator,
    /// What tab labels are made of, and the cell the strip fits them by.
    pub(super) tab_format: &'a str,
    pub(super) tab_cell_width: f32,
}

pub(super) fn search_control_tooltip_for(
    ws: &WindowState,
    geometry: &kettle_render::SearchBarGeometry,
    non_search_modal_open: bool,
    bindings: &kettle_config::keybinds::Bindings,
    tr: &kettle_i18n::Translator,
) -> Option<ChromeTooltip> {
    use kettle_render::SearchControl;
    if !ws.window_focused
        || !ws.search.open
        || ws.search.pressed_control.is_some()
        || non_search_modal_open
        || ws.context_menu.is_some()
        || ws.tab_drag_active
    {
        return None;
    }
    let pointer = ws.native_pointer?;
    let (x, y) = (pointer.x as f32, pointer.y as f32);
    let control = geometry
        .hit_test(x, y)
        .filter(|&c| c != SearchControl::Editor)?;
    let rect = geometry.control_rect(control);
    if rect.2 <= 0.0 || rect.3 <= 0.0 {
        return None;
    }
    let label = control.accessible_label(tr);
    let shortcut: Option<String> = match control {
        SearchControl::Previous => Some("Shift+Enter".to_string()),
        SearchControl::Next => Some("Enter".to_string()),
        SearchControl::Regex => {
            kettle_config::keybinds::ui_hint_label(bindings, &Action::ToggleSearchRegex)
        }
        SearchControl::Close => Some("Esc".to_string()),
        SearchControl::Editor
        | SearchControl::Wrap
        | SearchControl::Case
        | SearchControl::Invert => None,
    };
    let (text, suffix) = tooltip_with_shortcut(label, shortcut.as_deref());
    Some(ChromeTooltip {
        target: crate::tooltip::TooltipTarget::SearchControl(control),
        text,
        suffix,
        anchor: Some(rect),
        rect,
    })
}

/// The strip control under the pointer on `bar` that has a tooltip, and
/// what the tooltip says, whether or not it shows yet. Nothing in an
/// unfocused window, under a modal or menu, while a strip button is held, or
/// while a tab is dragged.
pub(super) fn strip_tooltip_target(
    ws: &WindowState,
    bar: &TabBar,
    context: &StripTooltipContext<'_>,
) -> Option<ChromeTooltip> {
    use crate::tooltip::TooltipTarget;
    let (bindings, tr) = (context.bindings, context.tr);
    if !ws.window_focused
        || context.modal_open
        || ws.context_menu.is_some()
        || ws.pressed_new_tab
        || ws.pressed_new_tab_menu
        || ws.pressed_linux_new_tab_split_menu
        || ws.pressed_search
        || ws.pressed_window_control.is_some()
        || ws.pressed_scroll_arrow.is_some()
        || ws.tab_drag_active
        || ws.dock_preview.is_some()
        || !matches!(ws.detach_drag, crate::detach::DragState::Idle)
    {
        return None;
    }
    let strip = |target, text, suffix, rect| {
        Some(ChromeTooltip {
            target,
            text,
            suffix,
            anchor: None,
            rect,
        })
    };
    if let Some(button) = hovered_window_control_button(&bar.window_controls) {
        return strip(
            TooltipTarget::WindowControl(button.action),
            button.label.clone(),
            None,
            button.rect,
        );
    }
    if ws.hovered_new_tab_menu && ws.linux_titlebar {
        return strip(
            TooltipTarget::NewTabMenu,
            tr.text(kettle_i18n::Text::A11yMainMenu).into(),
            None,
            bar.new_tab_menu,
        );
    }
    if let Some(tip) = scroll_arrow_tooltip(ws, bar, bindings, tr) {
        return Some(tip);
    }
    let target = if ws.hovered_search {
        Some(NewTabHoverTarget::Search)
    } else if ws.hovered_linux_new_tab_split_menu {
        Some(NewTabHoverTarget::SplitMenu)
    } else if ws.hovered_new_tab_menu {
        Some(NewTabHoverTarget::Menu)
    } else {
        ws.hovered_new_tab.then_some(NewTabHoverTarget::Plus)
    };
    let Some(target) = target else {
        return tab_title_tooltip(ws, bar, context);
    };
    let shortcut = chrome_button_shortcut(bindings, target);
    let text = new_tab_tooltip(Some(target), tr, shortcut.as_deref())?;
    let suffix = (!matches!(
        target,
        NewTabHoverTarget::Menu | NewTabHoverTarget::SplitMenu
    ))
    .then(|| tooltip_suffix(shortcut.as_deref()))
    .flatten();
    let (target, rect) = match target {
        NewTabHoverTarget::Menu => (TooltipTarget::NewTabMenu, bar.new_tab_menu),
        NewTabHoverTarget::SplitMenu => {
            (TooltipTarget::NewTabSplitMenu, bar.linux_new_tab_split_menu)
        }
        NewTabHoverTarget::Plus => (TooltipTarget::NewTab, bar.new_tab),
        NewTabHoverTarget::Search => (TooltipTarget::Search, bar.search),
    };
    strip(target, text, suffix, rect)
}

/// The tab under the pointer, off its close button, when hovering it has
/// something to reveal: on a multi-tab strip with a go-to-tab binding, the
/// full title followed by that shortcut; otherwise, the full title when the
/// strip shortened it. A lone title-bar title stands for the window and has
/// none.
fn tab_title_tooltip(
    ws: &WindowState,
    bar: &TabBar,
    context: &StripTooltipContext<'_>,
) -> Option<ChromeTooltip> {
    let pointer = ws.native_pointer?;
    let (x, y) = (pointer.x as f32, pointer.y as f32);
    if bar.lone_title || bar.height <= 0.0 {
        return None;
    }
    let seg = bar.segments.iter().find(|s| rect_contains(s.rect, x, y))?;
    if seg.close.2 > 0.0 && rect_contains(seg.close, x, y) {
        return None;
    }
    let full_title = seg.path.as_deref().unwrap_or(&seg.title);
    let shortcut = (bar.segments.len() > 1)
        .then(|| tab_goto_hint(context.bindings, seg.idx))
        .flatten();
    let (text, suffix) = if let Some(key) = shortcut {
        tooltip_with_shortcut(full_title, Some(&key))
    } else if kettle_render::tab_segment_label_cut(
        seg,
        context.tab_format,
        context.tab_cell_width,
        &bar.recording_notice,
    ) {
        (full_title.to_owned(), None)
    } else {
        return None;
    };
    Some(ChromeTooltip {
        target: crate::tooltip::TooltipTarget::TabTitle(seg.idx),
        text,
        suffix,
        anchor: Some(seg.rect),
        rect: tab_title_region(seg),
    })
}

/// The overflow arrow under the pointer, named for what a press on it does:
/// a title-bar strip scrolls and leaves the selected tab alone, any other
/// strip selects the previous or next tab, whose shortcut follows.
fn scroll_arrow_tooltip(
    ws: &WindowState,
    bar: &TabBar,
    bindings: &kettle_config::keybinds::Bindings,
    tr: &kettle_i18n::Translator,
) -> Option<ChromeTooltip> {
    use crate::tooltip::TooltipTarget;
    use kettle_i18n::Text;
    let forward = ws.hovered_scroll_arrow?;
    let rect = if forward {
        bar.scroll_right
    } else {
        bar.scroll_left
    };
    if rect.2 <= 0.0 || rect.3 <= 0.0 {
        return None;
    }
    let (label, action) = match (bar.in_titlebar, forward) {
        (true, false) => (Text::TabScrollLeft, None),
        (true, true) => (Text::TabScrollRight, None),
        (false, false) => (Text::TabScrollPrevious, Some(Action::PrevTab)),
        (false, true) => (Text::TabScrollNext, Some(Action::NextTab)),
    };
    let label = tr.text(label);
    let shortcut =
        action.and_then(|action| kettle_config::keybinds::ui_hint_label(bindings, &action));
    let (text, suffix) = tooltip_with_shortcut(label, shortcut.as_deref());
    Some(ChromeTooltip {
        target: if forward {
            TooltipTarget::ScrollForward
        } else {
            TooltipTarget::ScrollBack
        },
        text,
        suffix,
        anchor: Some(rect),
        rect,
    })
}

/// The strip's tooltip at `now`: the hovered control's, once the pointer has
/// rested on it or tooltips are warm, and never after a press on it until
/// the pointer leaves (see [`crate::tooltip::TooltipClock`]).
pub(super) fn shown_strip_tooltip(
    ws: &WindowState,
    bar: &TabBar,
    context: &StripTooltipContext<'_>,
    now: std::time::Instant,
) -> Option<ChromeTooltip> {
    strip_tooltip_target(ws, bar, context).filter(|tip| ws.tooltip.shown(now) == Some(tip.target))
}

pub(super) fn new_tab_tooltip(
    target: Option<NewTabHoverTarget>,
    tr: &kettle_i18n::Translator,
    shortcut: Option<&str>,
) -> Option<String> {
    let label = match target? {
        NewTabHoverTarget::Menu | NewTabHoverTarget::SplitMenu => {
            return Some(tr.text(kettle_i18n::Text::TabNewOptions).into());
        }
        NewTabHoverTarget::Plus => tr.text(kettle_i18n::Text::MenuNewTab),
        NewTabHoverTarget::Search => tr.text(kettle_i18n::Text::A11yHeaderFind),
    };
    Some(tooltip_with_shortcut(label, shortcut).0)
}

/// Split the trailing new-tab button into `(arrow_left, plus_right)`
/// hit-rects — the `▾` dropdown on the LEFT, the `+` on the RIGHT. `arrow_w` is
/// clamped to the button width so a degenerate (tiny) button can't yield a
/// negative `+` width. Pure → unit-tested and shared by the renderer geometry
/// + the click hit-test (single source of truth).
pub(super) fn split_new_tab_button(
    button: kettle_render::Rect4,
    arrow_w: f32,
) -> (kettle_render::Rect4, kettle_render::Rect4) {
    let (x, y, w, h) = button;
    let aw = arrow_w.clamp(0.0, w);
    ((x, y, aw, h), (x + aw, y, (w - aw).max(0.0), h))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum NewTabHoverTarget {
    Menu,
    /// The GNOME header's joined split dropdown beside `+`.
    SplitMenu,
    Plus,
    /// The GNOME header's Find button.
    Search,
}

/// Whether `(x, y)` is on the GNOME header's Find button, when it has one.
pub(super) fn search_button_at(bar: &TabBar, x: f32, y: f32) -> bool {
    bar.search.2 > 0.0 && bar.search.3 > 0.0 && rect_contains(bar.search, x, y)
}

/// A primary press on a click-style strip button: `+`, or the GNOME header's
/// Find. It arms the button, which shows pressed while the pointer stays on
/// it, and acts on its release (`release_strip_button`), as GTK and AppKit
/// buttons do. The `▾` (GNOME's `≡`) is a menu button and opens on press.
/// Says whether the press was on `+` or Find.
pub(super) fn press_strip_button(ws: &mut WindowState, bar: &TabBar, (x, y): (f32, f32)) -> bool {
    match new_tab_hover_target(bar, x, y) {
        Some(NewTabHoverTarget::Plus) => ws.pressed_new_tab = true,
        Some(NewTabHoverTarget::Search) => ws.pressed_search = true,
        _ => return false,
    }
    true
}

/// A primary release, native or ctl, after `press_strip_button` armed a
/// button: `None` when none is armed, so the release goes on to the rest of
/// the window. Otherwise the press ends, and the release names the button to
/// act on only when it lands back on that button while no modal owns the
/// pointer; dragging off cancels. `bar` gives the strip under the pointer.
pub(super) fn release_strip_button(
    ws: &mut WindowState,
    bar: impl FnOnce(&WindowState) -> TabBar,
) -> Option<Option<NewTabHoverTarget>> {
    let pressed = if ws.pressed_new_tab {
        NewTabHoverTarget::Plus
    } else if ws.pressed_search {
        NewTabHoverTarget::Search
    } else {
        return None;
    };
    ws.pressed_new_tab = false;
    ws.pressed_search = false;
    let bar = bar(ws);
    ws.held_buttons.end_own(0);
    let over = new_tab_hover_target(&bar, ws.cursor.x as f32, ws.cursor.y as f32);
    Some((over == Some(pressed) && !modal_owns_pointer(ws)).then_some(pressed))
}

/// A press on a tab that closes it: the primary button on its close button,
/// or the middle button anywhere on it. It arms the close, which acts on a
/// release back over the same place (`release_tab_close`), as a browser's
/// tab close does, so dragging off cancels and a press on the close button
/// never starts a tab drag. Says whether the press armed a close.
/// The tab index whose `✕` button is actively held down under the pointer.
fn pressed_tab_close_idx(ws: &WindowState) -> Option<usize> {
    let idx = ws.hovered_close_idx?;
    let (button, panes) = ws.pressed_tab_close.as_ref()?;
    (*button == 0 && ws.mux.tab_anchor_panes(idx) == *panes).then_some(idx)
}

pub(super) fn press_tab_close(
    ws: &mut WindowState,
    bar: &TabBar,
    (x, y): (f32, f32),
    button: u8,
) -> bool {
    let Some(idx) = tab_close_target(bar, (x, y), button) else {
        return false;
    };
    ws.pressed_tab_close = Some((button, ws.mux.tab_anchor_panes(idx)));
    true
}

/// The tab a press or release of `button` at `(x, y)` closes on `bar`: the
/// tab whose close button is under a primary press, or the tab under a
/// middle press.
pub(super) fn tab_close_target(bar: &TabBar, (x, y): (f32, f32), button: u8) -> Option<usize> {
    let seg = bar.segments.iter().find(|s| rect_contains(s.rect, x, y))?;
    match button {
        0 => rect_contains(seg.close, x, y).then_some(seg.idx),
        1 => Some(seg.idx),
        _ => None,
    }
}

/// The release of `button`, native or ctl, after `press_tab_close` armed a
/// close with it: `None` when none is armed, so the release goes on to the
/// rest of the window. Otherwise the press ends, and the release names the
/// tab to close only when it lands back where the press would close the
/// same tab, while no modal owns the pointer.
pub(super) fn release_tab_close(
    ws: &mut WindowState,
    button: u8,
    bar: impl FnOnce(&WindowState) -> TabBar,
) -> Option<Option<usize>> {
    let (_, panes) = ws
        .pressed_tab_close
        .take_if(|(pressed, _)| *pressed == button)?;
    let bar = bar(ws);
    let at = (ws.cursor.x as f32, ws.cursor.y as f32);
    Some(
        tab_close_target(&bar, at, button)
            .filter(|&idx| ws.mux.tab_anchor_panes(idx) == panes)
            .filter(|_| !modal_owns_pointer(ws)),
    )
}

#[cfg(test)]
mod strip_button_tests {
    use super::{NewTabHoverTarget, press_strip_button, release_strip_button};

    fn strip() -> kettle_render::TabBar {
        let mut bar = kettle_render::TabBar::hidden();
        bar.height = 28.0;
        bar.band = (0.0, 0.0, 800.0, 28.0);
        bar.search = (8.0, 0.0, 28.0, 28.0);
        bar.new_tab = (40.0, 0.0, 28.0, 28.0);
        bar.new_tab_menu = (68.0, 0.0, 20.0, 28.0);
        bar
    }

    fn at(ws: &mut crate::window_state::WindowState, (x, y): (f32, f32)) {
        ws.cursor = winit::dpi::PhysicalPosition::new(f64::from(x), f64::from(y));
    }

    /// `+` and Find act on a release back over themselves and nowhere else:
    /// pressing does nothing yet, dragging off and releasing cancels, and
    /// releasing over the other button does not run it. The `▾` is not
    /// theirs, and a release with nothing armed goes on to the window.
    #[test]
    fn plus_and_find_act_on_a_release_over_themselves() {
        let bar = strip();
        let mut ws = crate::window_state::WindowState::new(0, crate::mux::Mux::new());
        assert_eq!(release_strip_button(&mut ws, |_| strip()), None);
        assert!(
            !press_strip_button(&mut ws, &bar, (78.0, 14.0)),
            "the menu button"
        );
        assert!(
            !press_strip_button(&mut ws, &bar, (400.0, 14.0)),
            "empty strip"
        );
        for (button, target, other) in [
            ((54.0, 14.0), NewTabHoverTarget::Plus, (22.0, 14.0)),
            ((22.0, 14.0), NewTabHoverTarget::Search, (54.0, 14.0)),
        ] {
            ws.held_buttons.pressed(0, None, (0, 0));
            assert!(press_strip_button(&mut ws, &bar, button));
            assert!(
                ws.pressed_new_tab || ws.pressed_search,
                "{target:?} shows pressed"
            );
            at(&mut ws, button);
            assert_eq!(
                release_strip_button(&mut ws, |_| strip()),
                Some(Some(target))
            );
            assert!(!ws.pressed_new_tab && !ws.pressed_search);
            assert_eq!(ws.held_buttons.dragging(), None, "the press is over");
            assert_eq!(release_strip_button(&mut ws, |_| strip()), None, "once");
            // Press, drag off and release: cancelled.
            for off in [(400.0, 14.0), (54.0, 200.0), other] {
                assert!(press_strip_button(&mut ws, &bar, button));
                at(&mut ws, off);
                assert_eq!(
                    release_strip_button(&mut ws, |_| strip()),
                    Some(None),
                    "{target:?} released at {off:?}"
                );
            }
        }
        // A modal that opened while the button was held keeps the release.
        assert!(press_strip_button(&mut ws, &bar, (54.0, 14.0)));
        at(&mut ws, (54.0, 14.0));
        ws.palette_input = Some((crate::text_editor::TextEditor::default(), 0));
        assert_eq!(release_strip_button(&mut ws, |_| strip()), Some(None));
    }
}

/// What in the tab bar is under the pointer. A change between two pointer
/// moves calls for a redraw.
pub(super) type TabBarHover = (
    Option<usize>,
    Option<usize>,
    bool,
    bool,
    bool,
    bool,
    Option<bool>,
);

pub(super) fn tab_bar_hover(ws: &WindowState) -> TabBarHover {
    (
        ws.hovered_close_idx,
        ws.hovered_tab_idx,
        ws.hovered_new_tab,
        ws.hovered_new_tab_menu,
        ws.hovered_linux_new_tab_split_menu,
        ws.hovered_search,
        ws.hovered_scroll_arrow,
    )
}

/// The physical pointer where the window's chrome sees it: nowhere while a
/// modal owns the pointer. The modal takes every press there (it closes, or
/// ignores it), so no tab, `✕`, button or window control under it lights up
/// or takes the hand cursor.
pub(super) fn chrome_pointer(ws: &WindowState) -> Option<(f32, f32)> {
    ws.native_pointer
        .filter(|_| !modal_owns_pointer(ws))
        .map(|p| (p.x as f32, p.y as f32))
}

/// Point the tab bar's hover at what lies under the pointer on `bar`: a
/// tab, its `✕`, or one of the strip's buttons. Returns the strip button
/// hovered, if any, and whether the hover changed. While a modal owns the
/// pointer nothing in the strip is hovered, so opening one clears the hover
/// already shown.
pub(super) fn hover_tab_bar(
    ws: &mut WindowState,
    bar: &TabBar,
) -> (Option<NewTabHoverTarget>, bool) {
    let before = tab_bar_hover(ws);
    let (x, y) = (ws.cursor.x as f32, ws.cursor.y as f32);
    let modal = modal_owns_pointer(ws);
    ws.hovered_tab_idx = bar.hovered_tab_idx.filter(|_| !modal);
    ws.hovered_close_idx = hovered_close_button(&bar.segments, x, y).filter(|_| !modal);
    let target = new_tab_hover_target(bar, x, y).filter(|_| !modal);
    ws.hovered_new_tab = target == Some(NewTabHoverTarget::Plus);
    ws.hovered_new_tab_menu = target == Some(NewTabHoverTarget::Menu);
    ws.hovered_linux_new_tab_split_menu = target == Some(NewTabHoverTarget::SplitMenu);
    ws.hovered_search = target == Some(NewTabHoverTarget::Search);
    ws.hovered_scroll_arrow = scroll_arrow_at(bar, x, y).filter(|_| !modal);
    (target, tab_bar_hover(ws) != before)
}

/// The overflow arrow at `(x, y)`, from the rects a press uses: `Some(true)`
/// for forward, `Some(false)` for back.
pub(super) fn scroll_arrow_at(bar: &TabBar, x: f32, y: f32) -> Option<bool> {
    [(bar.scroll_left, false), (bar.scroll_right, true)]
        .into_iter()
        .find(|(arrow, _)| arrow.2 > 0.0 && arrow.3 > 0.0 && rect_contains(*arrow, x, y))
        .map(|(_, forward)| forward)
}

pub(super) fn new_tab_hover_target(bar: &TabBar, x: f32, y: f32) -> Option<NewTabHoverTarget> {
    if search_button_at(bar, x, y) {
        Some(NewTabHoverTarget::Search)
    } else if bar.new_tab_menu.2 > 0.0 && rect_contains(bar.new_tab_menu, x, y) {
        Some(NewTabHoverTarget::Menu)
    } else if bar.linux_new_tab_split_menu.2 > 0.0
        && rect_contains(bar.linux_new_tab_split_menu, x, y)
    {
        Some(NewTabHoverTarget::SplitMenu)
    } else if rect_contains(bar.new_tab, x, y) {
        Some(NewTabHoverTarget::Plus)
    } else {
        None
    }
}

/// Whether a pointer event belongs to the tab-bar chrome. `bar.height` is the
/// row height, not the full extent of a vertical strip, so using
/// `bar.y..bar.y + bar.height` silently makes every vertical row after the
/// first (including the new-tab button) non-interactive. `band` is the layout's
/// actual horizontal row or vertical column and is shared with rendering.
pub(super) fn tab_bar_pointer_region_contains(bar: &TabBar, x: f32, y: f32) -> bool {
    bar.height > 0.0 && rect_contains(bar.band, x, y)
}

/// Pure: when the mouse is over chrome (tab bar, status bar, update banner, or
/// any modal overlay), the OS cursor should be the standard arrow rather than
/// the text I-beam. Matches iTerm2 / WezTerm / Ghostty / kitty: chrome surfaces
/// are clickable, not selectable, so the I-beam is visually misleading there.
/// Returns `Some(Default)` for chrome, `None` to let the content-area caller
/// decide between `Pointer` (URL-hover) and `Text`.
pub(super) fn chrome_cursor_icon(in_chrome_band: bool, modal_open: bool) -> Option<CursorIcon> {
    if in_chrome_band || modal_open {
        Some(CursorIcon::Default)
    } else {
        None
    }
}

/// Pure: when the cursor is over a tab's `✕` close-button zone, override the
/// chrome `Default` with `Pointer` — the same "hand" icon every browser
/// (Chrome / Firefox / Safari) uses to telegraph "this glyph is clickable."
/// Composes with `chrome_cursor_icon`: close-hover wins over the bar's
/// `Default` so the affordance is visible the moment the cursor lands on
/// the close zone. Returns `None` when not over a close button so the
/// content-area decision still gets a chance.
pub(super) fn tab_close_hover_icon(over_close: bool) -> Option<CursorIcon> {
    if over_close {
        Some(CursorIcon::Pointer)
    } else {
        None
    }
}

/// Pure: while a tab-drag gesture is armed or in
/// progress, override every other cursor decision with the "holding
/// something" hand: `Grab` the moment a press arms the FSM (the gesture
/// could still resolve to a plain click), `Grabbing` once movement promotes
/// it to a real drag. In-window reorder and cross-window tear share
/// `detach::DragState`, so one helper covers both. `None` from `Idle`
/// defers to every other rule. No `detachable-tabs` re-check needed: the
/// press handler only arms the FSM when the config gate is on, so a
/// non-`Idle` state already implies it (see
/// `detachable_tabs_config_gates_all_detach_paths`).
pub(super) fn tab_drag_cursor_icon(state: &crate::detach::DragState) -> Option<CursorIcon> {
    match state {
        crate::detach::DragState::Idle => None,
        crate::detach::DragState::ArmedInside { .. } => Some(CursorIcon::Grab),
        crate::detach::DragState::DraggingInside { .. }
        | crate::detach::DragState::DraggingOutside { .. } => Some(CursorIcon::Grabbing),
    }
}

/// Pure: which tab segment's close-button (`✕`) rect contains the cursor,
/// if any. Walks `segments` once and returns the first hit (segments don't
/// overlap in the tab bar layout; cycle-tab-bar invariant). Used both to
/// drive the OS pointer-cursor swap and the renderer's hover-background
/// quad — the visual affordance that makes the `✕` read as a button rather
/// than a trailing character in the title text.
pub(super) fn hovered_close_button(
    segments: &[kettle_render::TabSeg],
    px: f32,
    py: f32,
) -> Option<usize> {
    let in_rect = |(rx, ry, rw, rh): (f32, f32, f32, f32)| {
        px >= rx && px < rx + rw && py >= ry && py < ry + rh
    };
    segments.iter().find(|s| in_rect(s.close)).map(|s| s.idx)
}

#[cfg(test)]
pub(super) fn cursor_in_tab_bar_band(y: f32, bar_h: f32, surface_h: f32, pos: TabBarPos) -> bool {
    if bar_h <= 0.0 {
        return false;
    }
    // Left/Right strips span the full window height, so every in-window y is in
    // the band. `cursor_in_tab_bar` checks x against the strip's edge.
    match pos {
        TabBarPos::Top => y >= 0.0 && y < bar_h,
        TabBarPos::Bottom => y >= (surface_h - bar_h) && y <= surface_h,
        TabBarPos::Left | TabBarPos::Right => y >= 0.0 && y <= surface_h,
    }
}

pub(super) fn status_bar_y(
    surface_h: f32,
    bar_h: f32,
    pos: kettle_config::StatusBarMode,
    tab_top_h: f32,
    search_h: f32,
) -> f32 {
    match pos {
        kettle_config::StatusBarMode::Top => tab_top_h,
        kettle_config::StatusBarMode::Bottom => surface_h - search_h - bar_h,
        kettle_config::StatusBarMode::Off => 0.0,
    }
}

/// Sibling of `cursor_in_tab_bar_band` for the status bar, so the
/// chrome-cursor logic treats both bars uniformly. The status strip is outside
/// every pane rect and the tab-bar band, so without this check hovering it
/// falls through to the "over a pane" branch and shows the I-beam.
pub(super) fn cursor_in_status_bar_band(
    y: f32,
    bar_h: f32,
    surface_h: f32,
    pos: kettle_config::StatusBarMode,
    tab_top_h: f32,
    search_h: f32,
) -> bool {
    if bar_h <= 0.0 {
        return false;
    }
    let bar_y = status_bar_y(surface_h, bar_h, pos, tab_top_h, search_h);
    match pos {
        kettle_config::StatusBarMode::Off => false,
        kettle_config::StatusBarMode::Top => y >= bar_y && y < bar_y + bar_h,
        kettle_config::StatusBarMode::Bottom => y >= bar_y && y <= bar_y + bar_h,
    }
}

/// Width of the strip that horizontal tab segments tile across, given the
/// surface width and the trailing new-tab button geometry.
///
/// `tab_bar()` lays segments out across this width, and the drag-to-reorder
/// handler hit-tests those rendered segments, so the drag target can't drift
/// from what is drawn. `arrow_w` is `0.0` when the dropdown is absent
/// (vertical bars). A fully reserved strip leaves no tab space.
pub(super) fn tab_segment_strip_width(surface_w: f32, plus_w: f32, arrow_w: f32) -> f32 {
    (surface_w - plus_w - arrow_w).max(0.0)
}

/// The shortest a focus change waits before reading the update facts again.
const UPDATE_FACTS_THROTTLE: std::time::Duration = std::time::Duration::from_secs(10);

/// The ✕ hit zone for one tab segment, or an EMPTY rect when the button is
/// configured off.
///
/// With `close-button-on-tab = false`, a full-size hit rect would still be
/// probed by the press handler, the `ctl` press handler, and the pointer-cursor
/// hover test. Clicking a tab's trailing square would then close it through an
/// invisible button, killing every pane in that tab. A zero-size rect fixes all
/// three, because every consumer tests with a strict `px < rx + rw`, which no
/// zero-width rect can satisfy. `tab_title_rect` reads `close.0` only when the
/// button is visible, so the reclaimed label space is unaffected.
pub(super) fn tab_close_rect(
    trailing_x: f32,
    y: f32,
    height: f32,
    close_visible: bool,
) -> kettle_render::Rect4 {
    if close_visible {
        (trailing_x, y, height, height)
    } else {
        (trailing_x, y, 0.0, 0.0)
    }
}

/// Text lane inside a tab segment. The close button is visible chrome, so the
/// label must be centered in the lane that remains before that button rather
/// than centered against the full segment and visually drifting under `✕`.
pub(super) fn tab_title_rect(
    segment: kettle_render::Rect4,
    close: kettle_render::Rect4,
    close_visible: bool,
) -> kettle_render::Rect4 {
    let (x, y, w, h) = segment;
    let left = x + 8.0;
    let right = if close_visible { close.0 } else { x + w - 8.0 };
    (left, y, (right - left).max(0.0), h)
}

/// Should the new-tab `▾` dropdown arrow be shown? Always yes. Besides the
/// shells, the dropdown carries Settings / Command palette / About rows
/// (Windows Terminal's bottom section), so it is never a pointless one-item
/// menu, even on a bash-only Ubuntu.
fn new_tab_dropdown_visible() -> bool {
    true
}

/// The empty title-bar space, in points, kept between the last tab (or `›`)
/// and the trailing controls so there is always somewhere to move the window
/// from and to double-click.
pub(super) const TITLEBAR_DRAG_LANE: f32 = 48.0;

/// The least the drag lane narrows to, in points, in a window too narrow for
/// a minimum-width tab beside the full lane.
pub(super) const TITLEBAR_DRAG_LANE_FLOOR: f32 = 16.0;

/// Per-side empty drag space, in points, reserved equally on both sides of
/// the centered macOS title-bar tab cluster so split tabs share the window's
/// midline while leaving generous drag affordance at both ends.
pub(super) const TITLEBAR_DRAG_LANE_SIDE: f32 = 24.0;

/// Minimum per-side drag reserve, in points, before a narrowing macOS window
/// falls back to the uncentered lane.
pub(super) const TITLEBAR_DRAG_LANE_SIDE_FLOOR: f32 = 8.0;

/// The room a title-bar strip lays its tabs out in, all in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct TitlebarLane {
    /// Between the leading and trailing controls: the tabs, the overflow
    /// arrows and the drag lane share it.
    pub(super) strip: f32,
    /// Each overflow arrow's width.
    pub(super) arrow: f32,
    /// `tab-min-width`, scaled.
    pub(super) min: f32,
    /// The drag lane, and the floor it may narrow to.
    pub(super) drag: f32,
    pub(super) floor: f32,
    /// `scroll-tabbar`: overflow and scroll rather than keep shrinking.
    pub(super) scroll: bool,
}

impl TitlebarLane {
    /// The drag lane's width in this strip for `n` tabs: whole while the
    /// room they need at the minimum fits beside it (see
    /// [`titlebar_tab_room`]), narrowing to its floor before a tab narrows
    /// below the minimum, and never wider than the strip.
    pub(super) fn drag_width(&self, n: usize) -> f32 {
        (self.strip - titlebar_tab_room(n, self.min, self.arrow, self.scroll))
            .min(self.drag)
            .max(self.floor)
            .min(self.strip)
            .max(0.0)
    }
}

/// The least room `n` title-bar tabs need without one narrowing below
/// `min`: all of them while they fit, one between both `arrow`-wide scroll
/// arrows once they overflow, and a single tab when there is one or they
/// cannot scroll.
pub(super) fn titlebar_tab_room(n: usize, min: f32, arrow: f32, scroll: bool) -> f32 {
    let min = min.max(1.0);
    if scroll && n > 1 {
        (n as f32 * min).min(min + 2.0 * arrow.max(0.0))
    } else {
        min
    }
}

/// Lay a title-bar strip's `n` tabs out, as the macOS title bar and the GNOME
/// header both do: they divide the room the drag lane leaves evenly, starting
/// at the strip's start, a lone tab included. Once they would be narrower
/// than the minimum (and `scroll-tabbar` is on) they stay at the minimum and
/// the strip scrolls: `‹` at its start, `›` right after the tabs shown, the
/// drag lane after that. `state` keeps where it is scrolled to: a new active
/// tab, tab count, strip width or minimum scrolls just far enough to show the
/// active tab, and the arrows and the wheel scroll it otherwise. While `hold`
/// (the pointer is on the strip) a hold that a close with the pointer left
/// keeps the remaining tabs' width and place. Pure apart from `state`, so
/// painting, hit tests, accessibility and ctl all read one layout.
pub(super) fn titlebar_tab_layout(
    n: usize,
    active: usize,
    lane: &TitlebarLane,
    state: &mut TitlebarStrip,
    hold: bool,
) -> TabStripLayout {
    let n = n.max(1);
    let active = active.min(n - 1);
    let strip = lane.strip;
    if strip.is_nan() || strip < 2.0 {
        state.held = None;
        state.slots = 0;
        state.seen = None;
        return TabStripLayout::empty(n);
    }
    let min = lane.min.max(1.0);
    let space = (strip - lane.drag_width(n)).max(0.0);
    let bits = strip.to_bits();
    if let Some(held) = state.held.take()
        && hold
        && held.tabs == n
        && held.strip == bits
        && let Some(layout) = held_tab_layout(n, active, &held, space)
    {
        state.held = Some(held);
        state.first = if held.slots > 0 { held.first } else { 0 };
        state.seen = Some((active, n, held.slots, bits));
        return layout;
    }
    let even = space / n as f32;
    let overflow = lane.scroll && n > 1 && even < min;
    let arrow = lane.arrow.min(space * 0.5).max(0.0);
    let room = space - 2.0 * arrow;
    let (layout, first, slots) = if !overflow {
        (TabStripLayout::even(n, even), 0, 0)
    } else if room < arrow.max(1.0) {
        // Too narrow for the arrows and a tab between them: the active tab
        // alone across the strip.
        let mut layout = TabStripLayout::empty(n);
        layout.width = space;
        layout.last_width = space;
        layout.xs[active] = Some(0.0);
        (layout, active, 0)
    } else {
        let width = min.min(room);
        let slots = ((room / width).floor() as usize).clamp(1, n);
        let mut first = state.first;
        if state.seen != Some((active, n, slots, bits)) {
            if active < first {
                first = active;
            } else if active >= first + slots {
                first = active + 1 - slots;
            }
        }
        let first = first.min(n - slots);
        (
            TabStripLayout::scrolled(n, (first, slots), width, arrow),
            first,
            slots,
        )
    };
    *state = TitlebarStrip {
        first,
        slots,
        width: layout.width,
        arrow: layout.arrow_width,
        strip,
        lead: 0.0,
        drag: lane.drag,
        floor: lane.floor,
        lane: (0, 0),
        seen: Some((active, n, slots, bits)),
        held: None,
    };
    layout
}

/// The layout a hold keeps: the held width and first tab, the closed tab's
/// successors moved up into its place. `None` when the active tab would not
/// show or the tabs no longer fit, which ends the hold.
fn held_tab_layout(
    n: usize,
    active: usize,
    held: &crate::window_state::HeldTabs,
    space: f32,
) -> Option<TabStripLayout> {
    if held.slots == 0 {
        return (n as f32 * held.width <= space + 0.5).then(|| TabStripLayout::even(n, held.width));
    }
    let first = held.first.min(n - 1);
    (active >= first && active < first + held.slots)
        .then(|| TabStripLayout::scrolled(n, (first, held.slots), held.width, held.arrow))
}

pub(super) fn centered_title_lane(lane: Rect, center: f32) -> Rect {
    let half = (center - lane.0).min(lane.0 + lane.2 - center).max(0.0);
    if half > 0.0 {
        (center - half, lane.1, half * 2.0, lane.3)
    } else {
        lane
    }
}

/// Whether Kettle's Linux header draws its only tab as the window's title,
/// the way GNOME apps title their header bars. Never while a title is being
/// edited or another window's tab is being docked into this one, both of
/// which show the tab; never off the top, where there is no header; and
/// never with `tab-bar = always`, which asks for the tab look.
pub(super) fn lone_header_title(
    linux_header: bool,
    tabs: usize,
    (editing, docking): (bool, bool),
    mode: TabBarMode,
    pos: TabBarPos,
) -> bool {
    linux_header
        && tabs == 1
        && !editing
        && !docking
        && mode != TabBarMode::Always
        && pos == TabBarPos::Top
}

pub(super) fn tab_strip_visible(
    mode: TabBarMode,
    tabs: usize,
    dock: bool,
    edit: bool,
    titlebar: bool,
) -> bool {
    titlebar
        || edit
        || match mode {
            TabBarMode::Off => false,
            TabBarMode::Auto => tabs > 1 || dock,
            TabBarMode::Always => true,
        }
}

pub(super) fn horizontal_tab_lane(band: Rect, reservations: (f32, f32)) -> Rect {
    (
        band.0 + reservations.0,
        band.1,
        (band.2 - reservations.0 - reservations.1).max(0.0),
        band.3,
    )
}

pub(super) struct HorizontalTabGeometry {
    pub arrow_rect: Rect,
    pub plus_rect: Rect,
    /// The GNOME header's joined split dropdown beside `+`, zero elsewhere.
    pub split_menu_rect: Rect,
    /// The GNOME header's Find button, zero elsewhere.
    pub search_rect: Rect,
    /// How far into the lane the tabs start: past the GNOME header's
    /// leading `+`, and zero on every other strip. `layout` positions count
    /// from there.
    pub lead: f32,
    pub strip: f32,
    pub layout: TabStripLayout,
}

/// The actual painted horizontal strip, also used to anchor a torn carrier.
/// A title-bar strip laid out here starts unscrolled and unheld; the window's
/// own strip goes through [`horizontal_tab_geometry_in`] with its state.
pub(super) fn horizontal_tab_geometry(
    lane: Rect,
    scale: f32,
    header: (bool, bool),
    tabs: (usize, usize),
    cfg: &Config,
) -> HorizontalTabGeometry {
    horizontal_tab_geometry_in(
        lane,
        scale,
        header,
        tabs,
        cfg,
        (&mut TitlebarStrip::default(), false),
    )
}

/// [`horizontal_tab_geometry`] for a window's own strip: a title-bar strip
/// scrolls and holds as `strip` says, and updates it (see
/// [`titlebar_tab_layout`]). Plain strips ignore it.
pub(super) fn horizontal_tab_geometry_in(
    lane: Rect,
    scale: f32,
    header: (bool, bool),
    tabs: (usize, usize),
    cfg: &Config,
    (state, hold): (&mut TitlebarStrip, bool),
) -> HorizontalTabGeometry {
    let (linux, titlebar) = header;
    let (n, active) = tabs;
    // `tab-min-width` is in logical pixels, as every other strip measure.
    let min = cfg.tab_min_width * scale;
    let drag = TITLEBAR_DRAG_LANE * scale;
    // A title bar's overflow arrows: as wide as its height, or the GNOME
    // header's buttons.
    let arrow = if linux {
        (LINUX_HEADER_BUTTON * scale).min(lane.3)
    } else {
        lane.3
    };
    let (arrow_rect, plus_rect, split_menu_rect, search_rect, lead, button_w) = if linux {
        let controls = linux_header_tab_controls(lane, scale, new_tab_dropdown_visible());
        (
            controls.menu,
            controls.plus,
            controls.split_menu,
            controls.search,
            controls.lead,
            controls.trail,
        )
    } else {
        let (menu, plus, reserve) = if titlebar {
            titlebar_new_tab_controls(lane, scale)
        } else {
            horizontal_new_tab_controls(lane, scale, new_tab_dropdown_visible())
        };
        (
            menu,
            plus,
            (0.0, 0.0, 0.0, 0.0),
            (0.0, 0.0, 0.0, 0.0),
            0.0,
            reserve,
        )
    };
    if titlebar && !linux {
        let lane_key = (lane.0.to_bits(), lane.2.to_bits());
        if hold
            && let Some(held) = state.held
            && held.tabs == n
            && held.lane == lane_key
        {
            let held_strip = f32::from_bits(held.strip);
            let titlebar_lane = TitlebarLane {
                strip: held_strip,
                arrow,
                min,
                drag: held.drag,
                floor: held.floor,
                scroll: cfg.scroll_tabbar,
            };
            let layout = titlebar_tab_layout(n, active, &titlebar_lane, state, true);
            if state.held.is_some() {
                state.lead = held.lead;
                state.drag = held.drag;
                state.floor = held.floor;
                state.lane = lane_key;
                return HorizontalTabGeometry {
                    arrow_rect,
                    plus_rect,
                    split_menu_rect,
                    search_rect,
                    lead: held.lead,
                    strip: held_strip,
                    layout,
                };
            }
        }
        let window_w = lane.0 + lane.2;
        let base_side = lane.0.max(button_w);
        let need = titlebar_tab_room(n, min, arrow, cfg.scroll_tabbar);
        let centered_span = window_w - 2.0 * base_side;
        let full_side = TITLEBAR_DRAG_LANE_SIDE * scale;
        let floor_side = TITLEBAR_DRAG_LANE_SIDE_FLOOR * scale;
        let (lead, strip, used_drag, used_floor, layout) =
            if centered_span >= need + 2.0 * floor_side {
                let drag_side = ((centered_span - need) * 0.5).clamp(floor_side, full_side);
                let side_reserve = base_side + drag_side;
                let lead = (side_reserve - lane.0).max(0.0);
                let strip = (window_w - 2.0 * side_reserve).max(0.0);
                let titlebar_lane = TitlebarLane {
                    strip,
                    arrow,
                    min,
                    drag: 0.0,
                    floor: 0.0,
                    scroll: cfg.scroll_tabbar,
                };
                (
                    lead,
                    strip,
                    0.0,
                    0.0,
                    titlebar_tab_layout(n, active, &titlebar_lane, state, hold),
                )
            } else {
                let strip = tab_segment_strip_width(lane.2, button_w, 0.0);
                let floor = TITLEBAR_DRAG_LANE_FLOOR * scale;
                let titlebar_lane = TitlebarLane {
                    strip,
                    arrow,
                    min,
                    drag,
                    floor,
                    scroll: cfg.scroll_tabbar,
                };
                (
                    0.0,
                    strip,
                    drag,
                    floor,
                    titlebar_tab_layout(n, active, &titlebar_lane, state, hold),
                )
            };
        state.lead = lead;
        state.drag = used_drag;
        state.floor = used_floor;
        state.lane = lane_key;
        return HorizontalTabGeometry {
            arrow_rect,
            plus_rect,
            split_menu_rect,
            search_rect,
            lead,
            strip,
            layout,
        };
    }
    let strip = tab_segment_strip_width(lane.2 - lead, button_w, 0.0);
    let layout = if titlebar {
        let lane = TitlebarLane {
            strip,
            arrow,
            min,
            drag,
            floor: TITLEBAR_DRAG_LANE_FLOOR * scale,
            scroll: cfg.scroll_tabbar,
        };
        titlebar_tab_layout(n, active, &lane, state, hold)
    } else {
        tab_strip_layout(n, active, strip, button_w, lane.3, min, cfg.scroll_tabbar)
    };
    HorizontalTabGeometry {
        arrow_rect,
        plus_rect,
        split_menu_rect,
        search_rect,
        lead,
        strip,
        layout,
    }
}

/// Centered Row 1 title lane for a two-row GNOME header bar.
pub(super) fn linux_header_title_rect(
    header_band: Rect,
    scale: f32,
    button_layout: &crate::window_buttons::ButtonLayout,
) -> Rect {
    let lane = horizontal_tab_lane(
        header_band,
        button_layout.reservations(header_band.2, header_band.3),
    );
    let controls = linux_header_tab_controls(lane, scale, new_tab_dropdown_visible());
    let left = lane.0 + controls.lead + 8.0;
    let right = (lane.0 + lane.2 - controls.trail - 8.0).max(left);
    let raw = (left, header_band.1, right - left, header_band.3);
    centered_title_lane(raw, header_band.0 + header_band.2 * 0.5)
}

/// Layout of a two-row GNOME header bar: Row 1 holds `+`, `🔍`, `≡`, window
/// controls, and the centered active title; Row 2 holds full-width tabs.
#[allow(clippy::too_many_arguments)]
pub(super) fn linux_two_row_tab_geometry_in(
    band: Rect,
    tab_row_y: f32,
    tab_row_h: f32,
    scale: f32,
    (n, active): (usize, usize),
    button_layout: &crate::window_buttons::ButtonLayout,
    cfg: &Config,
    (state, hold): (&mut TitlebarStrip, bool),
) -> HorizontalTabGeometry {
    let header_h = (tab_row_y - band.1).max(LINUX_HEADER_HEIGHT * scale);
    let header_band = (band.0, band.1, band.2, header_h);
    let header_lane = horizontal_tab_lane(
        header_band,
        button_layout.reservations(header_band.2, header_band.3),
    );
    let controls = linux_header_tab_controls(header_lane, scale, new_tab_dropdown_visible());
    let strip = band.2.max(0.0);
    let lane = TitlebarLane {
        strip,
        arrow: tab_row_h.max(1.0),
        min: cfg.tab_min_width * scale,
        drag: 0.0,
        floor: 0.0,
        scroll: cfg.scroll_tabbar,
    };
    let layout = titlebar_tab_layout(n, active, &lane, state, hold);
    HorizontalTabGeometry {
        arrow_rect: controls.menu,
        plus_rect: controls.plus,
        split_menu_rect: controls.split_menu,
        search_rect: controls.search,
        lead: 0.0,
        strip,
        layout,
    }
}

/// The lone tab a torn-off window's title bar paints, in its own `band`:
/// the tab its pointer grip is measured into, on every platform. In a title
/// bar it starts where the strip does and fills it up to the drag lane.
pub(super) fn tear_off_destination_tab(
    cfg: &Config,
    band: Rect,
    header: (bool, bool),
    scale: f32,
    buttons: &crate::window_buttons::ButtonLayout,
) -> Rect {
    if cfg.tab_bar_pos.is_vertical() || !header.1 {
        return band;
    }
    if header.0 {
        let header_h = LINUX_HEADER_HEIGHT * scale;
        if cfg.tab_bar == TabBarMode::Always && band.3 > header_h + 0.5 {
            return (band.0, band.1 + header_h, band.2, band.3 - header_h);
        }
        let reservations = buttons.reservations(band.2, band.3);
        let lane = horizontal_tab_lane(band, reservations);
        let geometry = horizontal_tab_geometry(lane, scale, header, (1, 0), cfg);
        return (
            lane.0 + geometry.lead + geometry.layout.xs[0].unwrap_or(0.0),
            band.1,
            geometry.layout.last_width,
            band.3,
        );
    }
    let geometry = horizontal_tab_geometry(band, scale, header, (1, 0), cfg);
    (
        band.0 + geometry.lead + geometry.layout.xs[0].unwrap_or(0.0),
        band.1,
        geometry.layout.last_width,
        band.3,
    )
}

/// How far along a torn window's title bar its pointer holds it: `in_tab`
/// into the lone tab the destination paints, which leaves room for the
/// macOS Settings gear and the Linux header's leading `+` and window buttons.
pub(super) fn titlebar_tear_off_grab_x(
    cfg: &Config,
    band: Rect,
    header: (bool, bool),
    scale: f32,
    buttons: &crate::window_buttons::ButtonLayout,
    in_tab: f64,
) -> f64 {
    let tab = tear_off_destination_tab(cfg, band, header, scale, buttons);
    let margin = (8.0 * scale).min(tab.2 * 0.5);
    f64::from(tab.0) + in_tab.clamp(f64::from(margin), f64::from((tab.2 - margin).max(margin)))
}

/// The shortcut shown in the tooltip for tab `index`: whatever key the
/// bindings give "go to tab N" (Cmd+N on macOS and Alt+N elsewhere by
/// default, or the user's own), so the tab bar teaches the shortcut on every
/// platform. Only the first nine tabs have one.
pub(super) fn tab_goto_hint(
    bindings: &kettle_config::keybinds::Bindings,
    index: usize,
) -> Option<String> {
    let index = u8::try_from(index).ok().filter(|index| *index < 9)?;
    kettle_config::keybinds::ui_hint_label(bindings, &Action::GotoTab(index))
}

pub(super) fn titlebar_new_tab_controls(band: Rect, scale: f32) -> (Rect, Rect, f32) {
    let (_, _, reserve) = horizontal_new_tab_controls(band, scale, true);
    let side = band.3.max(28.0 * scale);
    let menu_w = 28.0 * scale;
    let menu_x = band.0 + band.2 - 8.0 * scale - menu_w;
    let menu = if menu_x >= band.0 {
        (menu_x, band.1, menu_w, side)
    } else {
        (0.0, 0.0, 0.0, 0.0)
    };
    let plus_x = menu_x - side;
    let plus = if menu.2 > 0.0 && plus_x >= band.0 {
        (plus_x, band.1, side, side)
    } else {
        (0.0, 0.0, 0.0, 0.0)
    };
    (menu, plus, reserve)
}

pub(super) fn tab_render_activity(
    ws: &WindowState,
    index: usize,
    now: std::time::Instant,
    silence: std::time::Duration,
) -> RenderTabActivity {
    ws.mux
        .tabs
        .get(index)
        .map(|tab| {
            match crate::mux::classify_tab_activity(
                index == ws.mux.active,
                tab.bell,
                ws.mux.tab_focused_bell(index),
                tab.last_output_at,
                tab.last_seen_at,
                now,
                silence,
            ) {
                crate::mux::TabActivity::Normal => RenderTabActivity::Normal,
                crate::mux::TabActivity::Output => RenderTabActivity::Output,
                crate::mux::TabActivity::Bell => RenderTabActivity::Bell,
                crate::mux::TabActivity::Silent => RenderTabActivity::Silent,
            }
        })
        .unwrap_or(RenderTabActivity::Normal)
}

/// Keycap badge text for tab `index` (`0..9`) under the exact held modifier
/// set `held`, respecting user keybind overrides (e.g. `"1"` for `Cmd+1` or
/// `Alt+1`, `"F1"` for `Ctrl+F1`).
pub(super) fn tab_peek_label_for_held_mods(
    bindings: &kettle_config::keybinds::Bindings,
    held: kettle_config::keybinds::Mods,
    index: usize,
) -> Option<String> {
    if held.is_empty() || index >= 9 {
        return None;
    }
    let action = Action::GotoTab(index as u8);
    bindings
        .iter()
        .filter(|(trigger, bound)| *bound == &action && trigger.mods == held)
        .filter_map(|(trigger, _)| {
            let full = trigger.label();
            let keypart = if full.ends_with("++") || full == "+" {
                "+"
            } else {
                full.rsplit('+').next().unwrap_or("")
            };
            (!keypart.is_empty()).then(|| keypart.to_string())
        })
        .min_by_key(|keypart| {
            let alnum = keypart.len() == 1 && keypart.chars().all(|c| c.is_ascii_alphanumeric());
            (!alnum, keypart.len(), keypart.clone())
        })
}

impl App {
    /// Whether `ws` may currently display modifier-hold horizontal tab peek
    /// badges. Only checks `hovered_link_at_cursor` when `check_link_hover` is
    /// requested (event-driven; never called from `about_to_wait_inner`).
    pub(super) fn tab_hint_peek_eligible(&self, ws: &WindowState, check_link_hover: bool) -> bool {
        if !ws.window_focused
            || self.any_modal_open(ws)
            || ws.context_menu.is_some()
            || ws.editing_title.is_some()
            || ws.confirm_dialog.is_some()
            || self.cfg.tab_bar_pos.is_vertical()
            || ws.mux.tabs.len() <= 1
            || self.tab_bar_h(ws) <= 0.0
        {
            return false;
        }
        let held = super::keyboard::to_mods(ws.mods);
        if held.is_empty() {
            return false;
        }
        let limit = ws.mux.tabs.len().min(9);
        let any_bound = (0..limit)
            .any(|idx| tab_peek_label_for_held_mods(&self.cfg.keybinds, held, idx).is_some());
        if !any_bound {
            return false;
        }
        if check_link_hover
            && self.hovered_link_at_cursor(ws).is_some()
            && super::links::link_click_opens(self.cfg.link_single_click, ws.mods)
        {
            return false;
        }
        true
    }

    /// Synchronize `ws.tab_hint_peek` after modifier changes or eligibility
    /// transitions. Arms a `0..255 ms` fade-in when entering eligibility.
    pub(super) fn sync_tab_hint_peek(&mut self, ws: &mut WindowState, now: std::time::Instant) {
        let held = super::keyboard::to_mods(ws.mods);
        let limit = ws.mux.tabs.len().min(9);
        let has_mod_match = !held.is_empty()
            && (0..limit)
                .any(|idx| tab_peek_label_for_held_mods(&self.cfg.keybinds, held, idx).is_some());
        if !has_mod_match {
            if ws.tab_hint_peek.reset()
                && let Some(window) = &ws.window
            {
                window.request_redraw();
            }
            return;
        }
        if !self.tab_hint_peek_eligible(ws, true) {
            if ws.tab_hint_peek.suppress()
                && let Some(window) = &ws.window
            {
                window.request_redraw();
            }
            return;
        }
        if ws.tab_hint_peek.is_hidden() {
            ws.tab_hint_peek.begin(now);
        }
    }

    fn horizontal_tab_peek_badges(
        &self,
        ws: &WindowState,
        bar: &TabBar,
    ) -> Vec<kettle_render::TabPeekBadge> {
        let alpha = ws
            .tab_hint_peek
            .alpha(std::time::Instant::now(), !self.motion_allowed());
        if alpha <= 0.0 || bar.lone_title || !self.tab_hint_peek_eligible(ws, false) {
            return Vec::new();
        }
        let held = super::keyboard::to_mods(ws.mods);
        let scale = ws
            .window
            .as_deref()
            .map_or(ws.startup_scale, |w| w.scale_factor() as f32);
        let line_h = self.overlay_text_line_height(ws);
        let text_scale = if ws.macos_titlebar_tabs {
            kettle_render::titlebar_tab_text_scale(
                bar.tab_row_height(),
                line_h,
                scale,
                !bar.lone_title,
            )
        } else {
            1.0
        };
        let cell = (
            self.overlay_text_cell_width(ws) * text_scale,
            line_h * text_scale,
        );
        let inset_pill = bar.in_titlebar || bar.linux_header;
        bar.segments
            .iter()
            .filter_map(|seg| {
                let label = tab_peek_label_for_held_mods(&self.cfg.keybinds, held, seg.idx)?;
                let rect =
                    kettle_render::tab_peek_badge_rect(seg.rect, inset_pill, &label, cell, scale)?;
                Some(kettle_render::TabPeekBadge {
                    idx: seg.idx,
                    rect,
                    label,
                    alpha,
                })
            })
            .collect()
    }
}
