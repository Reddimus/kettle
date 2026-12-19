use super::*;

/// Output that lands within this window of a keystroke is ECHO and paints
/// immediately, skipping the coalescer, so key repeat doesn't stutter. Long
/// enough to bridge OS key-repeat intervals (~33ms at default rates) plus
/// ConPTY echo latency; short enough that an unrelated burst (a build log
/// kicking in a beat after you pressed Enter twice) re-enters the coalescer
/// quickly.
pub(super) const TYPING_ECHO_WINDOW: std::time::Duration = std::time::Duration::from_millis(150);

/// Whether a pane whose typed echoes split waits `typed_echo::ECHO_SETTLE`
/// before painting them (see `crate::typed_echo`). macOS only: its presents
/// are not paced to the display, so a split echo paints as two frames. The
/// same may hold on X11 and Wayland, but it is unmeasured there, and Windows
/// timers are too coarse for a 3 ms deadline (the reason for the bypass
/// above).
pub(super) const ECHO_SETTLE_ENABLED: bool = cfg!(target_os = "macos");

/// Pure (drift-tested in `typed_echo_bypasses_the_output_coalescer`): is
/// `now` inside the typing-echo window after the last keystroke?
pub(super) fn collect_search_match_ticks(
    count_spans: Option<&[kettle_core::SearchSpan]>,
    count_complete: bool,
    visible_spans: &[kettle_core::SearchSpan],
    focused: Option<kettle_core::SearchSpan>,
    history_origin: u64,
    history_size: usize,
) -> Vec<kettle_render::SearchMatchTick> {
    let complete_count = count_complete.then_some(count_spans).flatten();
    let use_complete_count = complete_count.is_some_and(|spans| !spans.is_empty());
    let span_count = if use_complete_count {
        complete_count.map_or(0, <[kettle_core::SearchSpan]>::len)
    } else {
        count_spans.map_or(0, <[kettle_core::SearchSpan]>::len) + visible_spans.len()
    };
    if span_count == 0 && focused.is_none() {
        return Vec::new();
    }
    let Ok(history_i64) = i64::try_from(history_size) else {
        return Vec::new();
    };
    let to_row = |line: i32| -> Option<u64> {
        let rel = i64::from(line).checked_add(history_i64)?;
        (rel >= 0).then(|| history_origin.saturating_add(rel as u64))
    };
    let focused_row = focused.and_then(|span| to_row(span.start.line));
    let mut rows: Vec<(u64, bool)> =
        Vec::with_capacity(span_count + usize::from(focused_row.is_some()));
    if use_complete_count {
        if let Some(spans) = complete_count {
            for span in spans {
                if let Some(row) = to_row(span.start.line) {
                    rows.push((row, focused == Some(*span) || focused_row == Some(row)));
                }
            }
        }
    } else {
        for span in count_spans
            .into_iter()
            .flatten()
            .chain(visible_spans.iter())
        {
            if let Some(row) = to_row(span.start.line) {
                rows.push((row, focused == Some(*span) || focused_row == Some(row)));
            }
        }
    }
    if let Some(row) = focused_row {
        rows.push((row, true));
    }
    if rows.is_empty() {
        return Vec::new();
    }
    rows.sort_unstable_by_key(|(row, _)| *row);
    let mut deduped: Vec<kettle_render::SearchMatchTick> = Vec::with_capacity(rows.len());
    for (row, is_focused) in rows {
        if let Some(last) = deduped.last_mut()
            && last.row == row
        {
            last.focused |= is_focused;
        } else {
            deduped.push(kettle_render::SearchMatchTick {
                row,
                focused: is_focused,
            });
        }
    }
    let limit = kettle_render::MAX_SEARCH_MATCH_TICKS;
    if deduped.len() <= limit {
        return deduped;
    }
    let n = deduped.len();
    let mut indices: Vec<usize> = (0..limit).map(|i| (i * (n - 1)) / (limit - 1)).collect();
    if let Some(focused_idx) = deduped.iter().position(|t| t.focused)
        && indices.binary_search(&focused_idx).is_err()
        && let Some((slot, _)) = indices
            .iter()
            .enumerate()
            .min_by_key(|(_, idx)| idx.abs_diff(focused_idx))
    {
        indices[slot] = focused_idx;
        indices.sort_unstable();
    }
    indices.into_iter().map(|i| deduped[i]).collect()
}

pub(super) fn collect_search_match_ticks_cached(
    s: &crate::search_input::SearchState,
    history_origin: u64,
    history_size: usize,
) -> Vec<kettle_render::SearchMatchTick> {
    let key = crate::search_input::SearchTickCacheKey {
        count_token: s.count_scan.as_ref().map(|scan| scan.token),
        count_complete: s.count_scan.as_ref().is_some_and(|scan| scan.complete),
        count_len: s.count_scan.as_ref().map_or(0, |scan| scan.spans.len()),
        visible_key: s.visible_key,
        visible_len: s.visible.len(),
        focused: s.focused,
        history_origin,
        history_size,
    };
    if let Some(cached) = s.tick_cache.borrow().as_ref()
        && cached.key == key
    {
        return cached.ticks.clone();
    }
    let ticks = collect_search_match_ticks(
        s.count_scan.as_ref().map(|scan| scan.spans.as_slice()),
        key.count_complete,
        &s.visible,
        s.focused,
        history_origin,
        history_size,
    );
    *s.tick_cache.borrow_mut() = Some(crate::search_input::SearchTickCache {
        key,
        ticks: ticks.clone(),
    });
    ticks
}

pub(super) fn typed_recently(
    now: std::time::Instant,
    last_typed: Option<std::time::Instant>,
    window: std::time::Duration,
) -> bool {
    last_typed.is_some_and(|t| now.saturating_duration_since(t) < window)
}

pub(super) fn pane_snapshot_keys_match(
    cached: &[(u64, u64, usize, usize)],
    current: impl IntoIterator<Item = (u64, u64, usize, usize)>,
) -> bool {
    let mut current = current.into_iter();
    for cached_key in cached {
        match current.next() {
            Some(current_key) if *cached_key == current_key => {}
            _ => return false,
        }
    }
    current.next().is_none()
}

pub(super) fn cached_pane_cursor_blinking(
    active_pane: Option<u64>,
    keys: &[(u64, u64, usize, usize)],
    snapshots: &[PaneSnapshot],
) -> Option<bool> {
    let active_pane = active_pane?;
    keys.iter()
        .position(|(pane_id, ..)| *pane_id == active_pane)
        .and_then(|index| snapshots.get(index))
        .map(|snapshot| snapshot.cursor_blinking)
}

pub(super) fn pane_cursor_blinking_with<F>(
    active_pane: Option<u64>,
    keys: &[(u64, u64, usize, usize)],
    snapshots: &[PaneSnapshot],
    use_pane_snapshots: bool,
    live: F,
) -> bool
where
    F: FnOnce(u64) -> Option<bool>,
{
    let Some(active_pane) = active_pane else {
        return true;
    };
    if use_pane_snapshots {
        return cached_pane_cursor_blinking(Some(active_pane), keys, snapshots).unwrap_or(true);
    }
    live(active_pane).unwrap_or(true)
}

/// Surfaces whose hover-only redraws change only overlay chrome and may reuse
/// the cached terminal pane snapshots when [`context_menu_snapshot_reuse_safe`]
/// and layout/output generation checks also hold.
pub(super) fn hover_snapshot_reuse_surface(ws: &WindowState) -> bool {
    ws.context_menu.is_some()
        || ws.palette_input.is_some()
        || ws.theme_picker_input.is_some()
        || ws.layout_picker_input.is_some()
        || ws.global_search_input.is_some()
        || ws.ssh_input.is_some()
        || ws.settings_nav.is_some()
}

/// Snapshot reuse is safe only when the open menu, picker, or Settings panel
/// owns the pointer.
///
/// These gesture states can mutate terminal selection, scrollback, or layout
/// from a `CursorMoved` event. Cursor movement is intentionally allowed to
/// preserve the one-shot menu-hover hint, so an active gesture must block the
/// fast path even when output generation and grid dimensions still match.
pub(super) fn context_menu_snapshot_reuse_safe(ws: &WindowState) -> bool {
    !ws.selecting
        && ws.scrollbar_drag_offset.is_none()
        && ws.dragging_split.is_none()
        && !ws.held_buttons.any()
        && !ws.tab_drag_active
        && ws.tab_drag_press.is_none()
        && ws.drag_press.is_none()
        && ws.pane_drag.is_none()
        && matches!(&ws.detach_drag, crate::detach::DragState::Idle)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct MediaOverlayInteraction {
    pub(super) viewer_rect: Option<Rect>,
    pub(super) pointer: Option<(f32, f32)>,
    pub(super) scrubbing: bool,
}

pub(super) fn split_divider_highlight_rect(
    seam: &crate::mux::SplitSeam,
    bw: f32,
    scale: f32,
    dragging: bool,
) -> Rect {
    let thickness = ((if dragging { 3.0 } else { 2.0 }) * scale).max(bw).round();
    let half = (thickness * 0.5).floor();
    match seam.dir {
        crate::mux::Dir::Horizontal => (seam.pos - half, seam.rect.1, thickness, seam.rect.3),
        crate::mux::Dir::Vertical => (seam.rect.0, seam.pos - half, seam.rect.2, thickness),
    }
}

/// The pane's status line: the selection hint, or else the hovered link's
/// status, which keeps clear of the link (`hovered_bounds`) and, where the
/// pane leaves room, of the row holding the visible text cursor
/// (`cursor_row`).
pub(super) fn terminal_pane_status(
    pane: Rect,
    cell: (f32, f32),
    selection_hint: Option<kettle_render::PaneStatus>,
    hovered_link: Option<&kettle_core::Link>,
    gesture: &str,
    hovered_bounds: impl FnOnce(usize) -> Vec<Rect>,
    cursor_row: impl FnOnce() -> Option<Rect>,
) -> Option<kettle_render::PaneStatus> {
    if let Some(mut status) = selection_hint {
        if hovered_link.is_some() {
            status.append_selection_link_gesture(cell.0, gesture);
        }
        return Some(status);
    }
    let link = hovered_link?;
    kettle_render::link_status_layout(
        pane,
        cell,
        &link_status_target(&link.uri),
        gesture,
        &hovered_bounds(link.group),
        cursor_row(),
    )
}

/// The row of the focused pane holding its text cursor, across the pane:
/// `None` while the cursor is hidden or scrolled out of view.
pub(super) fn cursor_row_rect(
    pane: Rect,
    grid_origin: (f32, f32),
    cell_height: f32,
    row: Option<usize>,
) -> Option<Rect> {
    row.map(|row| {
        (
            pane.0,
            grid_origin.1 + row as f32 * cell_height,
            pane.2,
            cell_height,
        )
    })
}

pub(super) fn media_overlay_interaction(
    ws: &WindowState,
    media_lanes: &[kettle_render::MediaLanePanel],
) -> MediaOverlayInteraction {
    let viewer_rect = ws.preview_overlay.and_then(|open| {
        media_lanes
            .iter()
            .find(|lane| lane.pane == open.pane)
            .map(|lane| lane.rect)
    });
    let pointer = (ws.window_focused && !non_search_modal(ws))
        .then_some(ws.native_pointer)
        .flatten()
        .map(|p| (p.x as f32, p.y as f32));
    MediaOverlayInteraction {
        viewer_rect,
        pointer,
        scrubbing: ws.lane_drag.is_some_and(|drag| drag.scrub.is_some()),
    }
}

pub(super) fn sync_scrollbar_ease_with(
    ws: &mut WindowState,
    scrollbar: kettle_config::ScrollbarMode,
    motion_allowed: bool,
    now: std::time::Instant,
) {
    if scrollbar == kettle_config::ScrollbarMode::Never {
        ws.last_scrollbar_targets.clear();
        ws.scrollbar_ease.clear();
        return;
    }
    if !motion_allowed {
        ws.scrollbar_ease.clear();
    }
    let active_focus = ws.mux.active_focus();
    let hover = ws.scrollbar_hover;
    let dragging = ws.scrollbar_drag_offset.is_some();
    let mux = &ws.mux;
    ws.last_scrollbar_targets
        .retain(|&pane_id, _| pane_visible_in_active_tab(mux, pane_id));
    ws.scrollbar_ease
        .retain(|&pane_id, _| pane_visible_in_active_tab(mux, pane_id));
    let Some(tab) = ws.mux.tabs.get(ws.mux.active) else {
        return;
    };
    tab_any_pane(tab, |id| {
        let Some(pane) = ws.mux.panes.get(&id) else {
            return false;
        };
        let Ok(term) = pane.term.term.try_lock() else {
            return false;
        };
        let alt_screen = term.mode().contains(kettle_core::TermMode::ALT_SCREEN);
        let scrollable = !alt_screen && term.grid().history_size() > 0;
        let off = term.grid().display_offset();
        drop(term);
        if !scrollable {
            ws.scrollbar_ease.remove(&id);
            ws.last_scrollbar_targets.remove(&id);
            return false;
        }
        let interacting = hover == Some(id) || (active_focus == Some(id) && dragging);
        let target = off > 0 || interacting;
        if !motion_allowed {
            ws.last_scrollbar_targets.insert(id, target);
            return false;
        }
        if let Some(prev) = ws.last_scrollbar_targets.insert(id, target)
            && prev != target
        {
            let from = ws
                .scrollbar_ease
                .get(&id)
                .and_then(|ease| ease.value_at(now))
                .unwrap_or(if prev { 1.0 } else { 0.0 });
            let to = if target { 1.0 } else { 0.0 };
            ws.scrollbar_ease.insert(
                id,
                crate::window_state::ScrollbarEase {
                    from,
                    to,
                    started: now,
                },
            );
        }
        false
    });
}

impl App {
    pub(super) fn overlay(&self, ws: &WindowState, reuse_pane_snapshots: bool) -> Overlay {
        let preedit_state = ws.ime_preedit.as_ref().filter(|(text, _)| !text.is_empty());
        let preedit = preedit_state.map(|(text, _)| text.as_str());
        let with_preedit = |input: &crate::text_editor::TextEditor| {
            let mut projected = input.text().to_string();
            if let Some(preedit) = preedit {
                let range = input.selection().unwrap_or(input.cursor()..input.cursor());
                projected.replace_range(range, preedit);
            }
            projected
        };
        // Hovering any segment of a link wrapped across rows lights them all.
        // The selection is read only while a link is hovered, so a frame with
        // no hover takes no extra terminal lock.
        let hovered_group = self.hovered_link_at_cursor(ws).map(|link| link.group);
        let links = link_rects(
            &ws.links,
            hovered_group,
            hovered_group.and_then(|_| focused_selection_range(ws)),
        );

        use kettle_i18n::Text as T;
        let tr = &self.ui_text;
        let ssh_status = ssh_status_line(ws).map(str::to_string);
        let (ssh_query, ssh_hint) = match &ws.ssh_input {
            Some((query, _)) => (
                Some(with_preedit(query)),
                ssh_picker_hint(ssh_header_status_line(ws), tr),
            ),
            None => (None, String::new()),
        };

        let (palette_query, palette_hint) = match &ws.palette_input {
            Some((query, _)) => (
                Some(with_preedit(query)),
                picker_hint(
                    tr,
                    &[
                        ("Enter", T::PickerHintRun),
                        ("Tab/↑↓", T::PickerHintSelect),
                        ("Esc", T::PickerHintCancel),
                    ],
                ),
            ),
            None => (None, String::new()),
        };

        // Terminator parity (layoutlauncher.py): build the layout picker's
        // query and hint the same way as the command palette. An empty
        // layouts dir is fine; the picker shows a "No saved layouts" row
        // hinting `kettle --layout NAME`.
        let (layout_picker_query, layout_picker_hint) = match &ws.layout_picker_input {
            Some((query, _)) => (
                Some(with_preedit(query)),
                picker_hint(
                    tr,
                    &[
                        ("Enter", T::PickerHintSpawn),
                        ("Tab/↑↓", T::PickerHintSelect),
                        ("Esc", T::PickerHintCancel),
                    ],
                ),
            ),
            None => (None, String::new()),
        };
        let global_search_query = ws
            .global_search_input
            .as_ref()
            .map(|(query, _)| with_preedit(query));
        let (theme_picker_query, theme_picker_hint) = match &ws.theme_picker_input {
            Some(state) => (
                Some(with_preedit(&state.query)),
                picker_hint(
                    tr,
                    &theme_picker_hints(self.theme_picker_key_for(ws), self.theme_pick_key(), true),
                ),
            ),
            None => (None, String::new()),
        };
        let hint_labels: Vec<HintLabel> = match &ws.hint_state {
            Some((targets, typed)) => targets
                .iter()
                .map(|t| HintLabel {
                    row: t.row,
                    col: t.col,
                    label: t.label.clone(),
                    dim: !typed.is_empty() && !t.label.starts_with(typed.as_str()),
                })
                .collect(),
            None => Vec::new(),
        };
        let mut hint_bounds = Vec::new();
        if let Some(pane) = self.focused_terminal(ws, self.area(ws)) {
            let cell = Self::cell_size(ws).unwrap_or((8.0, 16.0));
            hint_bounds = hint_labels
                .iter()
                .map(|label| {
                    kettle_render::hint_label_rect(
                        label,
                        pane,
                        cell,
                        self.overlay_text_cell_width(ws),
                        (self.cfg.padding_x, self.cfg.padding_y),
                    )
                })
                .collect();
        }
        let mut pane_statuses = Vec::new();
        let terminal_rect = self.focused_terminal(ws, self.area(ws));
        let status_cell = (
            self.overlay_text_cell_width(ws),
            self.overlay_text_line_height(ws),
        );
        if let Some(pane) = terminal_rect {
            if let Some((targets, _)) = &ws.hint_state {
                if let Some(mut status) = kettle_render::hint_legend_layout(
                    pane,
                    status_cell,
                    &self.hint_legend(ws, targets),
                ) {
                    kettle_render::avoid_hint_labels(&mut status, pane, &hint_bounds);
                    pane_statuses.push(status);
                }
            } else if let Some(status) = no_hints_status(
                &ws.no_hints_notice,
                ws.mux.active_focus(),
                pane,
                status_cell,
                std::time::Instant::now(),
                tr,
            ) {
                pane_statuses.push(status);
            } else {
                let mut status = terminal_pane_status(
                    pane,
                    status_cell,
                    self.selection_hint_status(ws, pane, status_cell, std::time::Instant::now()),
                    self.hovered_link_at_cursor(ws),
                    link_open_gesture(
                        &self.ui_text,
                        self.cfg.link_single_click,
                        cfg!(target_os = "macos"),
                    ),
                    |group| {
                        let (cw, ch) = ws
                            .renderer
                            .as_ref()
                            .map_or((8.0, 16.0), |r| (r.cell_w, r.cell_h));
                        let padding = (self.cfg.padding_x, self.cfg.padding_y);
                        let origin = kettle_render::pane_grid_origin(pane, padding);
                        ws.links
                            .iter()
                            .filter(|l| l.group == group)
                            .map(|l| {
                                (
                                    origin.0 + l.start_col as f32 * cw,
                                    origin.1 + l.row as f32 * ch,
                                    (l.end_col + 1 - l.start_col) as f32 * cw,
                                    ch,
                                )
                            })
                            .collect()
                    },
                    || {
                        let ch = ws.renderer.as_ref().map_or(16.0, |r| r.cell_h);
                        let padding = (self.cfg.padding_x, self.cfg.padding_y);
                        let row = ws
                            .mux
                            .active_focus()
                            .and_then(|id| ws.mux.panes.get(&id))
                            .and_then(|focused| focused.term.visible_cursor_row());
                        cursor_row_rect(
                            pane,
                            kettle_render::pane_grid_origin(pane, padding),
                            ch,
                            row,
                        )
                    },
                );
                if let Some(hint) = status.as_mut().filter(|status| status.selection_hint)
                    && let Some(id) = ws.mux.active_focus()
                    && let Some(jump) = self.scrollback_pill_for(ws, id, pane)
                {
                    let top = self
                        .kept_history_label_for(ws, id, pane)
                        .map_or(pane.1, |label| label.rect.1 + label.rect.3);
                    hint.place_scrolled_selection(status_cell, jump.rect, top);
                }
                pane_statuses.extend(status);
            }
        }
        let terminal_surface = terminal_surface_available(ws);
        let completion = self.completion_overlay_projection(ws, terminal_surface);
        let media_paste_receipt = self.media_paste_receipt_overlay_projection(
            ws,
            terminal_surface,
            std::time::Instant::now(),
        );
        // Lanes stay drawn under every modal, which paints over them; their
        // room in the pane stays carved either way.
        let media_lanes = self.preview_lane_projections(ws);
        let media_interaction = media_overlay_interaction(ws, &media_lanes);
        let ime_preedit = preedit.filter(|_| terminal_surface).and_then(|text| {
            let (row, col) = self.terminal_cursor_cell(ws)?;
            Some(ImePreedit {
                text: text.to_string(),
                row,
                col,
            })
        });

        let window_focused = ws.window_focused;
        let window_opaque = ws
            .native_material
            .as_ref()
            .is_some_and(|material| material.window_opaque());
        // Brighten the focused pane's scrollbar while the pointer is on the
        // gutter or the thumb is being dragged (overlay-scrollbar feel). The
        // scrolled-back case is decided per-pane in the renderer from the snapshot.
        let scrollbar_active = ws
            .scrollbar_hover
            .is_some_and(|pane| ws.mux.active_focus() == Some(pane))
            || ws.scrollbar_drag_offset.is_some();
        // Cursor blink is the *intersection* of the user config and the
        // running app's wishes — programs flip it via DEC private mode 12
        // (`CSI ?12 h/l`), which the engine tracks per-pane on its
        // `cursor_style().blinking`. Read the active pane's live state so
        // editors like vim that disable blink for their own cursor are
        // honored even when the global config wants blink. (Goes through
        // `active_focus` + `panes.get` so the `overlay()` builder stays a
        // pure `&self` reader.)
        let pane_blink = self.pane_cursor_blinking(ws, reuse_pane_snapshots);
        let blink_enabled = self.cfg.cursor_blink && pane_blink;
        let cursor_visible = if !blink_enabled || !window_focused || cursor_held_steady(ws) {
            true
        } else {
            ws.blink_on
        };
        // The transient resize chip. `about_to_wait` drives the expiry
        // repaint and clears the state.
        let resize_overlay = ws
            .resize_overlay
            .and_then(|(c, r, t)| (t.elapsed() < RESIZE_OVERLAY_DURATION).then_some((c, r)));

        let context_menu = self
            .context_menu_overlay(ws)
            .or_else(|| self.picker_menu(ws));
        // Marshal the in-progress Edit-title state for
        // the render layer so the user sees what they're typing. The
        // title-edit rect is app chrome, never a bottom overlay over terminal
        // rows.
        let edit_title: Option<kettle_render::TitleEditOverlay> =
            ws.editing_title.as_ref().map(|s| {
                let label = title_edit_label(s.scope, &self.ui_text);
                kettle_render::TitleEditOverlay {
                    label: label.to_string(),
                    input: with_preedit(&s.input),
                    hint: picker_hint(
                        &self.ui_text,
                        &[
                            ("Enter", kettle_i18n::Text::EditHintApply),
                            ("Esc", kettle_i18n::Text::PickerHintCancel),
                        ],
                    ),
                    rect: self.title_edit_rect(ws),
                }
            });
        // Project the App's confirm_dialog into the
        // renderer's projection (so it shows even when no
        // search is open — confirm modals are independent).
        let confirm_dialog_early = ws.confirm_dialog.as_ref().map(|dialog| {
            let mut overlay = confirm_dialog_overlay(dialog, tr);
            if let Some(layout) = self.confirmation_layout(ws) {
                let (x, y) = (ws.cursor.x as f32, ws.cursor.y as f32);
                let hover = ws.native_pointer.map_or(ws.confirm_hover, |pointer| {
                    confirm_dialog_button_hit(&layout, pointer.x as f32, pointer.y as f32)
                });
                overlay.hover_idx = hover.filter(|&index| index < overlay.buttons.len());
                overlay.dont_ask_again_hovered = hover.is_some() && hover == layout.checkbox_stop();
                overlay.link_hovered = hover.is_some() && hover == layout.link_stop();
                if overlay.pressed_idx.is_none() {
                    overlay.pressed_idx = confirm_release_target(dialog.armed_press, &layout, x, y);
                }
            }
            overlay
        });
        // Project the settings overlay (independent of search, like
        // the confirm dialog). Values are read from the live Config so the
        // panel reflects the current state (incl. external reloads).
        let settings_overlay = self.settings_overlay_projection(ws).map(|mut set| {
            set.hover = self.settings_hover(ws, &set);
            set
        });
        // Terminator parity: only a LIVE drag with a latched target paints a
        // hint. An armed-but-unmoved press is still a click, and a live drag
        // over a seam has no target to preview.
        let pane_drop_hint = ws
            .pane_drag
            .as_ref()
            .filter(|drag| drag.live)
            .and_then(|drag| drag.target)
            .map(|(_, rect, dir, before)| crate::mux::pane_drop_preview(rect, dir, before));
        let active_split_divider = self.active_split_divider_rect(ws);
        let picker_scrollbar_active =
            ws.picker_scrollbar_hover || ws.picker_scrollbar_drag.is_some();
        let card_hover = ws.card_hover;
        let micro_now = std::time::Instant::now();
        let motion_allowed = self.motion_allowed();
        let prompt_jump_highlights: Vec<kettle_render::PromptJumpHighlightOverlay> = ws
            .prompt_jump_highlights
            .iter()
            .filter_map(|(&pane, &highlight)| {
                let alpha = crate::window_state::prompt_jump_alpha_at(
                    highlight,
                    motion_allowed,
                    micro_now,
                )?;
                Some(kettle_render::PromptJumpHighlightOverlay {
                    pane,
                    row: highlight.row,
                    alpha,
                })
            })
            .collect();
        let scrollbar_ease: Vec<(u64, f32)> = if motion_allowed {
            ws.scrollbar_ease
                .iter()
                .filter_map(|(&pane, &ease)| Some((pane, ease.value_at(micro_now)?)))
                .collect()
        } else {
            Vec::new()
        };
        let s = &ws.search;
        // Both literals list every field: a defaulted overlay would paint
        // English and drop state such as the pane drop hint.
        if !s.open {
            return Overlay {
                tr: self.ui_text,
                text_field: self.modal_text_projection(ws),
                search: None,
                highlights: Vec::new(),
                links,
                ssh_query,
                ssh_hint,
                ssh_status,
                palette_query,
                palette_hint,
                layout_picker_query,
                layout_picker_hint,
                global_search_query,
                theme_picker_query,
                theme_picker_hint,
                edit_title,
                hint_labels,
                hint_bounds,
                pane_statuses,
                ime_preedit,
                completion,
                media_paste_receipt,
                media_lanes,
                media_viewer_rect: media_interaction.viewer_rect,
                media_pointer: media_interaction.pointer,
                media_scrubbing: media_interaction.scrubbing,
                card_hover,
                window_focused,
                window_opaque,
                scrollbar_active,
                scrollbar_hovered_pane: ws.scrollbar_hover,
                scrollback_pill_hovered: ws.scrollback_pill_hover,
                scrollback_pill_pressed: ws.scrollback_pill_press,
                cursor_visible,
                resize_overlay,
                resize_overlay_text: resize_overlay.and(ws.resize_overlay_label.clone()),
                update_toast: self.update_toast_projection(ws),
                notices: self
                    .persistent_notices(ws)
                    .into_iter()
                    .map(|(_, toast)| toast)
                    .chain(
                        self.notification_toast_projection(ws)
                            .map(|view| view.overlay),
                    )
                    .collect(),
                context_menu,
                context_menu_parents: self.context_menu_parent_overlays(ws),
                confirm_dialog: confirm_dialog_early,
                settings: settings_overlay,
                prompt_jump_highlights,
                scrollbar_ease,
                pane_drop_hint,
                active_split_divider,
                picker_scrollbar_active,
                motion: kettle_render::OverlayMotion::default(),
            };
        }
        let mut highlights = Vec::new();
        let mut tick_grid_state = None;
        if let Some(pane_id) = s.target_pane
            && let Some(pane) = ws.mux.panes.get(&pane_id)
            && let Ok(term) = pane.term.term.lock()
        {
            use kettle_core::Dimensions as _;
            let display_offset = term.grid().display_offset();
            let screen_lines = term.screen_lines();
            let last_column = term.last_column().0;
            tick_grid_state = Some((term.grid().history_origin(), term.grid().history_size()));
            let offset = i32::try_from(display_offset).unwrap_or(i32::MAX);
            let visible_top = -offset;
            let visible_bottom = i32::try_from(screen_lines.saturating_sub(1))
                .unwrap_or(i32::MAX)
                .saturating_sub(offset);
            for span in &s.visible {
                let first_line = span.start.line.max(visible_top);
                let last_line = span.end.line.min(visible_bottom);
                if first_line > last_line {
                    continue;
                }
                let active = s.focused == Some(*span);
                for line in first_line..=last_line {
                    let start_col = if line == span.start.line {
                        span.start.column
                    } else {
                        0
                    };
                    let end_col = if line == span.end.line {
                        span.end.column.min(last_column)
                    } else {
                        last_column
                    };
                    if end_col < start_col {
                        continue;
                    }
                    if let Some(rect) = HighlightRect::from_grid_span(
                        line,
                        display_offset,
                        screen_lines,
                        start_col,
                        end_col.saturating_sub(start_col).saturating_add(1),
                        active,
                    ) {
                        highlights.push(rect);
                    }
                }
            }
        }
        let match_ticks = if let Some((history_origin, history_size)) = tick_grid_state {
            collect_search_match_ticks_cached(s, history_origin, history_size)
        } else {
            Vec::new()
        };
        let confirm_dialog = confirm_dialog_early;
        let mut search_query = s.query().to_string();
        let mut search_cursor = s.editor.cursor();
        let mut search_selection = s.editor.selection().map(|range| (range.start, range.end));
        if let Some((preedit, selection)) = preedit_state {
            let replace = s.editor.selection().unwrap_or(search_cursor..search_cursor);
            search_query.replace_range(replace.clone(), preedit);
            search_cursor = replace
                .start
                .saturating_add(ime_preedit_focus(preedit, *selection));
            search_selection = None;
        }
        let search_horizontal_scroll = self
            .search_geometry(ws)
            .and_then(|geometry| {
                let renderer = ws.renderer.as_ref()?;
                let columns = kettle_render::search_bar_columns(
                    geometry.editor.2,
                    renderer.overlay_text_cell_width(),
                )
                .max(1);
                Some(crate::search_input::SearchEditor::visible_scroll_for(
                    &search_query,
                    search_cursor,
                    s.editor.horizontal_scroll(),
                    columns.saturating_sub(2),
                ))
            })
            .unwrap_or_else(|| s.editor.horizontal_scroll());
        Overlay {
            tr: self.ui_text,
            text_field: self.modal_text_projection(ws),
            search: Some(kettle_render::SearchOverlay {
                tr: self.ui_text,
                target_pane: s.target_pane,
                query: search_query,
                cursor_byte: search_cursor,
                selection: search_selection,
                horizontal_scroll: search_horizontal_scroll,
                wrap: s.wrap,
                case_mode: map_search_case_mode(s.case_mode),
                regex: s.regex,
                regex_shortcut: kettle_config::keybinds::ui_hint_label(
                    &self.cfg.keybinds,
                    &Action::ToggleSearchRegex,
                ),
                match_position: s
                    .count_scan
                    .as_ref()
                    .map_or(0, |scan| scan.position(s.focused)),
                match_total: s
                    .count_scan
                    .as_ref()
                    .filter(|scan| scan.complete && !scan.limited)
                    .map(|scan| scan.spans.len()),
                match_limited: s.count_scan.as_ref().is_some_and(|scan| scan.limited),
                invert: s.invert,
                status: displayed_search_status(s, std::time::Instant::now()),
                focused: s.focused_control,
                hovered: s.hovered_control,
                pressed: s.pressed_control,
                match_ticks,
            }),
            highlights,
            links,
            ssh_query,
            ssh_hint,
            ssh_status,
            palette_query,
            palette_hint,
            layout_picker_query,
            layout_picker_hint,
            global_search_query,
            theme_picker_query,
            theme_picker_hint,
            edit_title,
            hint_labels,
            hint_bounds,
            pane_statuses,
            ime_preedit,
            completion: None,
            media_paste_receipt: None,
            media_lanes,
            media_viewer_rect: media_interaction.viewer_rect,
            media_pointer: media_interaction.pointer,
            media_scrubbing: media_interaction.scrubbing,
            card_hover,
            window_focused,
            window_opaque,
            scrollbar_active,
            scrollbar_hovered_pane: ws.scrollbar_hover,
            scrollback_pill_hovered: ws.scrollback_pill_hover,
            scrollback_pill_pressed: ws.scrollback_pill_press,
            cursor_visible,
            resize_overlay,
            resize_overlay_text: resize_overlay.and(ws.resize_overlay_label.clone()),
            update_toast: None,
            notices: self
                .persistent_notices(ws)
                .into_iter()
                .map(|(_, toast)| toast)
                .chain(
                    self.notification_toast_projection(ws)
                        .map(|view| view.overlay),
                )
                .collect(),
            context_menu,
            context_menu_parents: self.context_menu_parent_overlays(ws),
            confirm_dialog,
            settings: settings_overlay,
            prompt_jump_highlights,
            scrollbar_ease,
            pane_drop_hint,
            active_split_divider,
            picker_scrollbar_active,
            motion: kettle_render::OverlayMotion::default(),
        }
    }

    fn active_split_divider_rect(&self, ws: &WindowState) -> Option<(Rect, bool)> {
        if self.pointer_modal_open(ws) || ws.context_menu.is_some() {
            return None;
        }
        let (path, dragging) = if let Some(drag) = ws.dragging_split.as_ref() {
            (drag.path.as_slice(), true)
        } else {
            let path = ws.hovered_split_seam.as_deref()?;
            (path, false)
        };
        let area = self.area(ws);
        let seams = ws.mux.split_seams(ws.mux.active, area);
        let seam = seams.iter().find(|seam| seam.path.as_slice() == path)?;
        let scale = ws
            .window
            .as_ref()
            .map_or(ws.startup_scale, |w| w.scale_factor() as f32);
        let bw = self.cfg.handle_size as f32;
        Some((
            split_divider_highlight_rect(seam, bw, scale, dragging),
            dragging,
        ))
    }

    pub(super) fn redraw(&mut self, ws: &mut WindowState) {
        // A frame while the window server blinks the cursor ends that blink.
        // Bring the app's phase to where the animation is first, so the frame
        // draws what the screen shows. The harness timer includes this work.
        let cursor_exit_frame = if ws.cursor_exit_log.enabled {
            ws.cursor_exit_log.begin_frame(
                ws.blink_layer.is_active(),
                crate::cursor_exit_log::raw_now_ns(),
            )
        } else {
            None
        };
        Self::materialize_layer_blink(ws, std::time::Instant::now());
        // This callback answers any settled-echo request, even if it returns
        // before drawing.
        ws.typed_echo.redraw_started();
        kettle_core::profile_span!("redraw");
        #[cfg(target_os = "linux")]
        {
            let previous = ws.linux_titlebar;
            self.sync_macos_titlebar(ws);
            if previous != ws.linux_titlebar {
                self.resize_all(ws);
            }
        }
        // Flush any pending chrome-geometry change before painting. A title
        // edit materialises a chrome strip (see `tab_bar_h`), so opening or
        // closing one changes the content rectangle and the PTYs must follow.
        // Doing it here rather than at each transition coalesces the
        // close-then-open pair that every modal opener performs: the child sees
        // one resize to the final geometry, or none at all when the geometry is
        // unchanged end to end, because `try_resize_geometry` already skips a
        // no-op.
        // Consume the flag only when the resize can happen. `resize_all`
        // returns early while the renderer is absent (GPU recovery), so
        // taking the flag then would drop the geometry change and the PTYs
        // would never hear of it. Leaving it set defers the resize to the
        // first frame after the renderer is rebuilt.
        if ws.pending_resize && ws.renderer.is_some() {
            ws.pending_resize = false;
            self.resize_all(ws);
        }
        // Keep the OS titlebar in step with the active palette.
        // Compare-only when nothing changed; independent of GPU health, so it
        // runs before the device-lost early-return below.
        self.maybe_sync_native_theme(ws);
        self.maybe_sync_color_scheme(ws);
        if let (Some(material), Some(window)) = (&ws.native_material, &ws.window) {
            material.sync(window, &self.cfg);
        }
        // If the GPU device was lost (a driver TDR/reset) or hit an uncaptured
        // error (VRAM exhaustion under memory pressure), rendering against it
        // cannot succeed. The wgpu error handlers installed by
        // `kettle_render::install_gpu_error_handlers` turn the fault into a
        // logged event and this flag instead of a `panic=abort` crash. A
        // window on that device stops painting so the surface-reconfigure
        // loop does not spin; about_to_wait_inner drives renderer recovery on
        // a bounded backoff. A CPU window never used the device and paints on.
        if self.window_gpu_lost(ws) {
            let title = self.ui_text.text(kettle_i18n::Text::WindowTitleGpuLost);
            if ws.last_title != title {
                if let Some(w) = &ws.window {
                    w.set_title(title);
                }
                ws.last_title = title.to_string();
            }
            // Nothing is painted on the dead device, but pending PTY output
            // must still be marked seen and the output pacer reset. Otherwise
            // `window_has_new_output` stays true forever and a streaming pane
            // spins the event loop at 30-60 Hz during a TDR, burning CPU and
            // battery. With both cleared, the loop quiesces to
            // ControlFlow::Wait between output bursts. (`about_to_wait_inner`
            // also short-circuits animation wakes while lost.)
            ws.output_pacer.reset();
            ws.seen_output_gen.clear();
            for (id, p) in &ws.mux.panes {
                ws.seen_output_gen.insert(*id, p.term.output_generation());
            }
            return;
        }
        // Scheduled theme transitions are time-driven rather than terminal
        // output. Keep this lock-free maintenance outside the snapshot-reuse
        // branch so a stream of menu-hover frames cannot defer a boundary
        // crossing indefinitely.
        self.poll_theme_schedule(ws);
        // B (Peacock): resolve/refresh this window's accent claim (cheap in
        // the steady state; full pool walk only on first frame/theme switch).
        self.sync_window_accent(ws);
        // A menu, picker, or Settings hover changes only overlay chrome. When
        // no output, pane order, or grid dimensions changed, keep the prior
        // render snapshots and bypass every terminal-locking maintenance pass
        // below. The one-shot hint is invalidated by any intervening non-hover
        // event.
        let system_motion_allowed = self.motion_allowed();
        let reuse_pane_snapshots = std::mem::take(&mut ws.reuse_pane_snapshots_once)
            && hover_snapshot_reuse_surface(ws)
            && context_menu_snapshot_reuse_safe(ws)
            && self.torn_drag.is_none()
            && !ws.term_animation_active
            && !visible_terminal_animation(&ws.mux)
            && self.pane_snapshots_match_current_layout(ws);
        if !prepare_output_frame(ws, reuse_pane_snapshots, |ws| {
            if !reuse_pane_snapshots {
                sync_scrollbar_ease_with(
                    ws,
                    self.cfg.scrollbar,
                    system_motion_allowed,
                    std::time::Instant::now(),
                );
                self.drain_events(ws);
                self.poll_remote_contexts(ws);
                self.poll_focus_event(ws);
                self.poll_title_event(ws);
                if ws.ime_preedit.is_some() || modal_editor(ws).is_some() {
                    self.update_ime_cursor_area(ws);
                }
                // Reflect the focused pane's OSC 9;4 progress onto the OS
                // taskbar button (pwsh 7 / Windows Terminal parity). No-op off Windows.
                self.poll_taskbar_progress(ws);
                // Process restart requests only after the pane iteration releases
                // its mutable borrow. Lifecycle-only wakes use this same helper in
                // about-to-wait, so hidden windows do not strand a Restart action.
                self.process_pending_pane_restarts(ws);
                // Reflect the active pane (incl. after tab/focus switches).
                self.sync_window_title(ws);
                // Capture a just-exited pane's final output before reap drops
                // its sidechannel — otherwise the shell's last line is lost from the trace.
                self.flush_recorder_output(ws);
                let reaped = ws.mux.reap();
                if reaped.layout_changed {
                    ws.dragging_split = None;
                }
                self.fire_closed_pane_events(ws);
                // `clear_stale_title_edit` mutates `ws.editing_title`, so it is
                // evaluated into a binding rather than placed on the right of the
                // `||` where a reaped layout would short-circuit past it and
                // strand a title edit pinned to a pane that no longer exists.
                let stale_title = clear_stale_title_edit(&ws.mux, &mut ws.editing_title);
                if reaped.layout_changed || stale_title {
                    ws.pending_resize = true;
                    if let Some(window) = &ws.window {
                        window.request_redraw();
                    }
                }
                self.hoover_groups(ws);
                if reaped.mux_empty {
                    return false;
                }
                ws.search_queries
                    .retain(|pane_id, _| ws.mux.panes.contains_key(pane_id));
                // Track output without locking every terminal on every blink or
                // UI-only frame. The reader publishes `output_generation` after its
                // terminal mutation, so a changed generation is cheap and, unlike
                // `history_size()`, also catches in-place and alternate-screen
                // output. Only the opt-in scroll-on-output action takes a grid lock.
                let want_sob = self.cfg.scroll_on_output;
                // Track which panes produced output this frame so
                // we can latch their tab's `last_output_at`. Collected here
                // and dispatched after the borrow ends — same shape as the
                // `bell_panes` collection in `drain_events`.
                let mut output_panes: Vec<u64> = Vec::new();
                for (&pane_id, pane) in ws.mux.panes.iter_mut() {
                    let generation = pane.term.output_generation();
                    let advanced =
                        output_generation_advanced(pane.last_output_generation, generation);
                    if advanced {
                        output_panes.push(pane_id);
                    }
                    if want_sob
                        && advanced
                        && let Ok(mut t) = pane.term.term.lock()
                    {
                        t.scroll_display(Scroll::Bottom);
                    }
                    pane.last_output_generation = Some(generation);
                }
                for id in output_panes {
                    ws.mux.touch_tab_output(id);
                }
                // Auto-scroll while a selection stays at or beyond the focused
                // pane's top or bottom edge.
                // Pure `selection_autoscroll_lines` chooses the per-frame rate;
                // scrolling the viewport here naturally re-fires `update_selection`
                // below to anchor the selection's end to the new visible line.
                if ws.selecting {
                    let area = self.area(ws);
                    if let Some(pane_id) = ws.selecting_pane
                        && let Some(rect) = self.pane_terminal(ws, area, pane_id)
                    {
                        let scale = ws
                            .window
                            .as_ref()
                            .map_or(1.0, |window| window.scale_factor() as f32);
                        let lines = if ws.selection_autoscroll_edge != 0 {
                            i32::from(ws.selection_autoscroll_edge)
                        } else {
                            selection_autoscroll_lines(
                                ws.cursor.y as f32,
                                rect.1,
                                rect.1 + rect.3,
                                scale,
                                ws.selection_dragged,
                            )
                        };
                        if lines != 0 {
                            if take_autoscroll_step(
                                std::time::Instant::now(),
                                &mut ws.last_autoscroll_tick,
                            ) {
                                if let Some(p) = ws.mux.panes.get(&pane_id)
                                    && let Ok(mut t) = p.term.term.lock()
                                {
                                    t.scroll_display(Scroll::Delta(lines));
                                }
                                // Re-anchor the selection's end at the (now-moved)
                                // cursor row so the highlight grows in step with the
                                // scroll, not stuck on the original click-time row.
                                self.update_selection(ws, area);
                            }
                        } else {
                            ws.last_autoscroll_tick = None;
                        }
                    } else {
                        // The owner may still exist in an inactive tab. Preserve
                        // copy-on-select before invalidating the gesture.
                        self.finish_selection_gesture(ws);
                    }
                }
                self.update_search(ws);
                self.update_links(ws);
                // Link set may have changed (scroll, output, mode flip) — re-sync
                // the cursor icon so a URL scrolling out from under a held Ctrl
                // doesn't leave the pointer-hand icon stuck on a now-empty cell.
                // Deduped via `last_cursor_icon` so this is a cheap per-frame
                // recheck when nothing changed.
                self.sync_cursor_icon(ws);
            }
            true
        }) {
            return;
        }
        self.sync_settings_cursor_preview(ws);
        if ws.settings_nav.is_some()
            && let Some(renderer) = ws.renderer.as_mut()
        {
            renderer.poll_bg_image_result(&self.cfg);
        }
        let mut overlay = self.overlay(ws, reuse_pane_snapshots);
        remember_picker_scroll(ws, overlay.context_menu.as_ref());
        // Search and completion state are semantic accessibility state. Reuse
        // the exact projection this frame will draw instead of rebuilding the
        // full overlay twice for the accessibility key and tree. Snapshot reuse
        // skips pane maintenance, not semantic publication: a pending update
        // must not be stranded by a run of context-menu hover frames.
        self.publish_accessibility_if_due(ws, &overlay);
        let area = self.area(ws);
        // A failed acquire/render owns the next GPU attempt until its one-shot
        // deadline is polled in about_to_wait. This gate also stops unrelated
        // cursor/input/output redraw requests from bypassing the backoff. Do
        // the non-GPU state maintenance above, but neither snapshot terminal
        // contents nor touch an invisible surface except for one explicit
        // offscreen capture. That exception may bypass a transient retry, never
        // a pending renderer rebuild.
        let screenshot_may_render_offscreen = ws.renderer.as_ref().is_some_and(|renderer| {
            ws.window.as_ref().is_some_and(|window| {
                pending_screenshot_may_render_offscreen(
                    renderer.has_pending_screenshot(),
                    window.is_minimized(),
                    ws.window_shown,
                    window.is_visible(),
                )
            })
        });
        let recovery_blocks_render = ws.frame_recovery.renderer_rebuild_pending()
            || (ws.frame_recovery.has_pending() && !screenshot_may_render_offscreen);
        let render_hidden = window_is_render_hidden(ws);
        if !ws.dpi_resize.render_allowed()
            || recovery_blocks_render
            || (render_hidden && !screenshot_may_render_offscreen)
        {
            return;
        }

        if ws.renderer.is_none() {
            return;
        }

        // An offscreen screenshot may be the only frame while hidden.
        let motion_allowed = !render_hidden && system_motion_allowed;
        // The strip reflows from where the last frame drew it when a tab
        // opened or closed since; the layout below places each tab.
        ws.surface_motion
            .tabs
            .sync(ws.mux.tabs.len(), std::time::Instant::now(), motion_allowed);
        let mut tabbar = self.tab_bar(ws);
        self.attach_lane_tooltip(ws, &mut tabbar);
        self.attach_search_tooltip(ws, &mut tabbar);
        if tabbar.tooltip.is_none()
            && ws.context_menu.is_none()
            && ws.lane_drag.is_none()
            && !ws.tab_drag_active
            && let Some((x, y)) = overlay.media_pointer
            && let Some(lane) = overlay.media_lanes.iter().find(|lane| {
                lane.scrubber.is_some()
                    && rect_contains(lane.rect, x, y)
                    && self.preview_is_reachable(ws, lane.pane)
            })
            && let Some(bar) = &lane.scrubber
            && let Some(geometry) = self.preview_lane_geometry(ws, lane)
            && let Some((time, anchor)) = timeline_tooltip(&geometry, bar, (x, y))
        {
            tabbar.tooltip = Some(time);
            tabbar.tooltip_anchor = Some(anchor);
        }
        if render_hidden
            || self.cfg.tab_bar_pos.is_vertical()
            || ws.editing_title.is_some()
            || tabbar.segments.len() != ws.mux.tabs.len()
        {
            ws.surface_motion.tabs.forget();
        } else {
            ws.surface_motion.tabs.remember(
                ws.mux
                    .tabs
                    .iter()
                    .zip(&tabbar.segments)
                    .map(|(tab, segment)| (tab.focus, segment.rect)),
            );
        }
        // Build status bar BEFORE the &mut renderer borrow
        // since `build_status_bar` reads ws.mux / self.cfg
        // immutably.
        let status = self.build_status_bar(ws);
        let layout = self.pane_layout(ws, area);
        let focus = ws.mux.active_focus();
        let zoom_badge = self.active_zoom_badge(ws);
        let surface_menu_key = crate::app::surface_motion::MenuKey::of(ws);
        let surface_search_lane = self
            .search_geometry(ws)
            .map(|geometry| geometry.reserved_height);
        let window = ws.window.clone();

        // Re-open each pane's output latch only when this window is about to
        // sample generations for a real frame. Keeping the latch closed across
        // the entire deferred frame budget collapses a fast reader's many
        // chunks into one event-loop wake without losing output that races the
        // snapshot below. This must follow every early-return guard: entering
        // Presenting without attempting a frame would strand the pacer and
        // schedule a near-zero recovery loop. A settled typed echo reopened its
        // panes' latches when it armed; acknowledging an open latch leaves it
        // open (see `plan_typed_echo_paint`).
        self.acknowledge_output_wakes(ws);
        // A settled echo paints in this frame, whatever requested it.
        ws.typed_echo.frame_sampled();
        // Is this paint flushing coalesced PTY output? Retained until the
        // frame outcome so the flood detector advances only after
        // presentation (see `effective_output_budget`).
        let was_coalescing_paint = ws.output_pacer.begin_frame();
        // Whether some pane's parser is behind its output: chunks read from
        // the PTY that it has not parsed yet. Only then does painting less
        // often help the flood, by leaving the reader the `Term` lock and the
        // cores; output that comes in time, such as a full-screen redraw 60
        // times a second, paints at the monitor's rate.
        let parser_behind = output_parser_behind(ws);

        // Capture each visible pane's renderable state into a pooled snapshot
        // under the Term lock, then drop the guard at once (a microsecond-scale
        // flat copy per pane). The renderer works from the snapshots, so the
        // GPU frame (shaping, surface acquire, submit, present; milliseconds)
        // never holds a Term mutex. Holding them across the frame starves the
        // PTY parser on `term.lock()` under output flood. Also pass the pane's
        // title so the per-pane titlebar can render it.
        //
        // A pane that a DEC 2026 synchronized update holds keeps its last
        // snapshot, images and scrollbar marks included: the parser applies
        // the update as it arrives, so its grid may be half drawn.
        let mut snaps = std::mem::take(&mut ws.pane_snapshots);
        let mut snapshot_keys = std::mem::take(&mut ws.pane_snapshot_keys);
        let mut pool = (!reuse_pane_snapshots).then(|| {
            crate::app::frame_hold::SnapshotPool::new(
                std::mem::take(&mut snaps),
                std::mem::take(&mut snapshot_keys),
            )
        });
        let drawn: Vec<u64> = layout.iter().map(|(id, _)| *id).collect();
        let mut metas = Vec::with_capacity(layout.len());
        ws.typed_echo.begin_capture();
        let home = crate::mux::home_dir_string();
        for (id, r) in &layout {
            if let Some(p) = ws.mux.panes.get(id) {
                // Each protocol registry has its own defensive cap. Interleave
                // all three before renderer-side visibility culling so a busy
                // class cannot hide the others, while offscreen entries do not
                // consume the smaller frame-wide draw quota.
                let images = || {
                    let per_class_limit = kettle_core::GraphicsLimits::default().placements;
                    round_robin_bounded(
                        [
                            p.term.placements(),
                            p.term.placeholder_tiles(),
                            p.term.relative_tiles(),
                        ],
                        per_class_limit.saturating_mul(3),
                    )
                };
                let si = metas.len();
                let (snapshot_ready, imgs) = match pool.as_mut() {
                    // A reused snapshot draws the images and marks it was
                    // drawn with, as a held one does.
                    None => match snaps.get(si) {
                        Some(snapshot) => (true, p.term.upgrade_placements(&snapshot.images)),
                        None => (false, Vec::new()),
                    },
                    Some(pool) => {
                        let output_generation = ws.pending_output_gen.get(id).copied().unwrap_or(0);
                        let Some((snapshot, key, _held, imgs)) = crate::app::frame_hold::pane_frame(
                            pool,
                            (*id, p),
                            output_generation,
                            &drawn,
                            &mut ws.typed_echo,
                            images,
                        ) else {
                            continue;
                        };
                        snaps.push(snapshot);
                        snapshot_keys.push(key);
                        (true, imgs)
                    }
                };
                if snapshot_ready {
                    let cwd = p.term.current_dir_or_native();
                    let mut title_parts = pane_title_parts(
                        &self.cfg.agent_badge,
                        p.agent_attached,
                        p.read_only,
                        &p.title,
                        p.title_is_placeholder,
                        cwd.as_deref(),
                        home.as_deref(),
                    );
                    title_parts
                        .prefix
                        .push_str(&media_shelf_badge(p.media_shelf.unseen()));
                    if let Some(badge) = zoom_badge.as_deref().filter(|_| Some(*id) == focus) {
                        title_parts.prefix.insert_str(0, badge);
                    }
                    metas.push((
                        *id,
                        *r,
                        Some(*id) == focus,
                        imgs,
                        title_parts.prefix,
                        title_parts.title,
                        title_parts.path,
                        snaps[si].columns as u16,
                        snaps[si].screen_lines as u16,
                        // Terminator parity (`icon_bell`): the pane's own bell
                        // latch drives its titlebar bell indicator, and so does
                        // an unanswered bell in the focused pane.
                        p.bell || p.focused_bell(),
                        ws.bell_flashes
                            .get(id)
                            .map_or(0.0, |rang| bell_flash_ramp(rang.elapsed())),
                        p.group_name.clone(),
                    ));
                }
            }
        }
        snaps.truncate(metas.len());
        snapshot_keys.truncate(metas.len());
        let captured_at = std::time::Instant::now();
        let capture_paints_output = ws.typed_echo.capture_paints_output(&ws.seen_output_gen);
        // Hand the renderer borrows into `metas` (which lives
        // for the whole frame) instead of a second per-pane clone of the images
        // Vec / title String / group_name. `snap` borrows the pooled snapshot
        // the same way; both outlive `panes`, which drops before the pool
        // returns to `ws.pane_snapshots`.
        // An on-to-off edge the scheduler marked hands the blink to the window
        // server (macOS) if this frame still draws the off phase with nothing
        // holding the cursor. Only a successful main present lets the renderer
        // draw the patch into the layer's surface afterward.
        let blink_handoff = ws.blink_layer.take_pending_handoff()
            && self.cfg.macos_cursor_blink_layer
            && !overlay.cursor_visible
            && overlay.window_focused
            && overlay.ime_preedit.is_none()
            && Self::pane_cursor_layer_eligible(ws)
            && Self::ensure_cursor_layer(ws);
        // Which panes broadcast input reaches, read fresh each frame so
        // scope, focus, split, close and zoom changes outline at once.
        let broadcast_roles = self.broadcast_roles(ws);
        let panes: Vec<PaneView> = metas
            .iter()
            .zip(snaps.iter())
            .map(
                |(
                    (id, r, f, imgs, prefix, title, path, cols, rows, bell, bell_flash, group_name),
                    snap,
                )| {
                    PaneView {
                        id: *id,
                        rect: r.leaf,
                        terminal: r.terminal,
                        titlebar: r.titlebar,
                        snap,
                        focused: *f,
                        images: imgs.as_slice(),
                        inline_cards: ws.mux.panes.get(id).map(|pane| &pane.inline_cards),
                        tr: self.ui_text,
                        title_prefix: prefix.as_str(),
                        title: title.as_str(),
                        title_path: path.as_deref(),
                        size_cols: *cols,
                        size_rows: *rows,
                        bell: *bell,
                        bell_flash: *bell_flash,
                        group_name: group_name.as_deref(),
                        broadcast: broadcast_roles.of(*id),
                    }
                },
            )
            .collect();
        // Whether anything covers the cards, for the tip: no dialog, menu or
        // viewer over them.
        let cards_uncovered = !self.pointer_modal_open(ws);
        // Whether this frame's overlay carries the notification toast, read
        // before the renderer borrow.
        let notification_toast_shown = self.notification_toast_projection(ws).is_some();
        let painted_link_hover = self.hovered_link_at_cursor(ws).map(|link| link.group);
        // Surfaces that opened or closed since the last frame start their
        // transitions here, after the projection served accessibility: a
        // closing surface drawn again is not on the screen's semantics.
        ws.surface_motion.apply(
            &mut overlay,
            &crate::app::surface_motion::Frame {
                now: std::time::Instant::now(),
                motion: motion_allowed,
                scale: window
                    .as_ref()
                    .map_or(ws.startup_scale, |window| window.scale_factor() as f32),
                menu: surface_menu_key,
                search_lane: surface_search_lane,
                media_viewer_fullscreen: ws.preview_overlay.is_some_and(|open| open.fullscreen),
            },
        );
        // Status bar state is built BEFORE the &mut
        // renderer borrow (the helpers read other window state immutably).
        let Some(renderer) = ws.renderer.as_mut() else {
            drop(panes);
            ws.pane_snapshots = snaps;
            ws.pane_snapshot_keys = snapshot_keys;
            ws.output_pacer.presentation_failed();
            return;
        };
        // AppKit clips a decorated window's bottom corners after the Metal
        // scene is drawn. Tell the renderer to replace the square pane-border
        // strips at those two outer corners with one concentric antialiased
        // outline. Borderless/fullscreen windows have square content surfaces;
        // every non-macOS platform deliberately stays on the existing path.
        // Use live native state: AppKit's green button bypasses our actions,
        // and a config reload cannot retrofit an existing window's decorations.
        let live_fullscreen = window
            .as_ref()
            .is_some_and(|window| window.fullscreen().is_some());
        let live_decorated = window.as_ref().is_some_and(|window| window.is_decorated());
        renderer.set_rounded_window_corners(rounded_window_corner_policy(
            cfg!(target_os = "macos"),
            live_decorated,
            live_fullscreen,
        ));
        self.sync_background_motion(renderer, std::time::Instant::now());
        // Any frame while the window server blinks the cursor ends that blink.
        // The frame presents in one Core Animation transaction with hiding the
        // layer, so the screen never shows new content under a stale cursor,
        // or the old frame with no cursor.
        let layer_exit = ws.blink_layer.is_active();
        let exit_started = std::time::Instant::now();
        let mut layer_exit_presented = false;
        if layer_exit && let Some(layer) = &ws.cursor_layer {
            layer.begin_exit_frame();
        }
        if let Some(window) = window.as_ref() {
            let window = Arc::downgrade(window);
            renderer.ensure_background_redraw(move || {
                if let Some(window) = window.upgrade() {
                    window.request_redraw();
                }
            });
        }
        let frame_started = std::time::Instant::now();
        let frame_result = renderer.render_frame_with_status_and_pre_present(
            &panes,
            &tabbar,
            &self.cfg,
            &overlay,
            &status,
            || {
                if let Some(window) = &window {
                    window.pre_present_notify();
                }
            },
        );
        let frame_time = frame_started.elapsed();
        // A card has been seen once a frame showing it reached the screen.
        let presented = matches!(&frame_result, Ok(FrameOutcome::Presented));
        if presented
            && ws
                .card_sightings
                .note(renderer.painted_cards(), std::time::Instant::now())
        {
            // Assistive technology names each card on screen, and the
            // pointer may rest on one that moved or arrived.
            ws.accessibility_pending = true;
            ws.card_hover_stale = true;
        }
        if presented {
            // A closing viewer can still be painted after a new item opens.
            for pane in renderer.failed_animation_panes() {
                let painted = overlay
                    .media_lanes
                    .iter()
                    .find(|lane| lane.pane == pane)
                    .and_then(|lane| lane.frame.as_ref());
                let current = ws
                    .lane_previews
                    .get(&pane)
                    .filter(|preview| preview.is_animation())
                    .and_then(crate::media::LanePreview::frame);
                if let Some((painted, current)) = painted.zip(current)
                    && Arc::ptr_eq(&painted.sheet.rgba, &current.sheet.rgba)
                {
                    ws.lane_previews.remove(&pane);
                    if let Some(panel) = ws.preview_panels.get_mut(&pane) {
                        panel.notice = Some(crate::window_state::LaneNotice::AnimationFailed);
                    }
                    ws.accessibility_pending = true;
                    if let Some(window) = &window {
                        window.request_redraw();
                    }
                }
            }
        }
        if presented && overlay.update_toast.is_some() {
            self.update_toast_presented(ws.seq);
        }
        // The toast's time starts once a frame showing it reached the screen.
        if presented
            && notification_toast_shown
            && let Some(toast) = ws.notification_toasts.visible_mut()
        {
            toast.clock.presented = true;
        }
        // The first card a user ever sees says a click opens it, once its
        // image is on screen with nothing over it: a card that loads in
        // place, or that a dialog or the viewer uncovers, qualifies then.
        if presented && cards_uncovered {
            let proxy = self.proxy.clone();
            self.cards_tip.begin(
                renderer.shown_cards().map(|card| (card.pane, card.nonce)),
                move |claimed| {
                    let _ = proxy.send_event(UserEvent::CardsTipClaimed(claimed));
                },
            );
        }
        // The Settings hover the window shows, for the next pointer move to
        // compare with (`track_settings_hover`). A frame the gate held back,
        // or one that did not present, leaves the one still on screen.
        if presented {
            ws.settings_hover = overlay
                .settings
                .as_ref()
                .filter(|_| !overlay.motion.settings.closing)
                .and_then(|set| set.hover);
        }
        if presented {
            ws.hovered_link_group = painted_link_hover;
        }
        ws.surface_motion.keep(&mut overlay, motion_allowed);
        // C1 records only a presented scene. Reuse that scene immediately,
        // before any renderer setter can invalidate it, and with the same cfg.
        let cursor_patch = if blink_handoff && matches!(&frame_result, Ok(FrameOutcome::Presented))
        {
            Some(renderer.present_cursor_patch(&self.cfg))
        } else {
            None
        };
        // Return the snapshot pool (cell-Vec capacity recycles next frame).
        drop(panes);
        ws.pane_snapshots = snaps;
        ws.pane_snapshot_keys = snapshot_keys;
        match frame_result {
            Ok(outcome) => {
                let presented = apply_output_generation_outcome(
                    outcome,
                    &mut ws.seen_output_gen,
                    &mut ws.pending_output_gen,
                );
                match outcome {
                    FrameOutcome::Presented => {
                        debug_assert!(presented);
                        // Commit the rest of the frame transaction only after
                        // presentation. Updating the output generation before
                        // presenting would lose terminal damage whenever
                        // surface acquisition times out.
                        ws.frame_recovery.presented();

                        // Fallback reveal: normal startup reveals as soon as
                        // renderer init succeeds, then paints immediately.
                        // Keep this guard so any future path that reaches a
                        // rendered frame while still hidden cannot leave a
                        // visible-state window invisible forever. No-op after
                        // the first reveal and for `window_state = hidden`.
                        if !ws.window_shown {
                            if let Some(w) = &ws.window {
                                w.set_visible(true);
                            }
                            ws.window_shown = true;
                            if ws.startup_window {
                                crate::startup_trace::mark(
                                    crate::startup_trace::Phase::WindowRevealed,
                                );
                            }
                            log::info!(
                                "startup: window revealed at first paint, working set {:.1} MiB",
                                process_working_set_mb()
                            );
                        }
                        // The first frame is the first one the startup window
                        // presents: a frame that timed out or found the window
                        // occluded is not.
                        if ws.startup_window {
                            crate::startup_trace::mark(crate::startup_trace::Phase::FirstFrame);
                            crate::startup_trace::flush();
                        }
                        let presented_at = std::time::Instant::now();
                        ws.last_paint = Some(presented_at);
                        ws.output_pacer.presented();
                        // Judge the previous typed frame against this one
                        // before this one takes its place.
                        observe_typed_echo(ws, presented_at);
                        ws.typed_echo.frame_presented(
                            captured_at,
                            typed_recently(presented_at, ws.last_typed, TYPING_ECHO_WINDOW),
                            capture_paints_output,
                            ws.last_typed,
                            ws.output_frame_budget,
                        );
                        // Track sustained-flood depth. A frame that flushed
                        // coalesced output while a parser was behind bumps the
                        // counter; any other paint resets it. Failed
                        // presentation does neither because no output was
                        // actually flushed to the display.
                        ws.flood_paints = if was_coalescing_paint && parser_behind {
                            ws.flood_paints.saturating_add(1)
                        } else {
                            0
                        };
                        ws.blink_layer.note_presented(std::time::Instant::now());
                        if layer_exit {
                            // Commits with this frame's present in
                            // `end_exit_frame` below.
                            if let Some(layer) = &ws.cursor_layer {
                                layer.hide();
                            }
                            layer_exit_presented = true;
                        } else if blink_handoff {
                            if let Some(patch) = cursor_patch {
                                self.start_layer_blink(ws, patch, window.as_deref());
                            } else {
                                ws.blink_layer.failed_handoff();
                            }
                        }
                    }
                    FrameOutcome::RetryLater => {
                        debug_assert!(!presented);
                        ws.output_pacer.presentation_failed();
                        // A backend acquire timeout may already have blocked
                        // for close to a second; Outdated has just
                        // reconfigured the existing surface. In either case,
                        // retain damage and let the one-shot backoff schedule
                        // the next acquire.
                        ws.frame_recovery
                            .schedule_transient_retry(std::time::Instant::now());
                    }
                    FrameOutcome::Paced => {
                        debug_assert!(!presented);
                        // A CPU window's compositor still shows the last
                        // frame, so nothing was drawn and the damage stays.
                        // The presenter tick asks for the redraw once the
                        // frame callback comes (`tick_cpu_presenter`).
                        ws.output_pacer.paced();
                    }
                    FrameOutcome::Occluded => {
                        debug_assert!(!presented);
                        ws.output_pacer.presentation_failed();
                        // The wgpu result can precede winit's OS occlusion
                        // event. Keep a slow self-healing deadline for a
                        // spurious/transient result, while the state machine
                        // becomes fully quiescent as soon as the window system
                        // confirms hidden/minimized/occluded state.
                        ws.frame_recovery
                            .schedule_occluded_retry(std::time::Instant::now());
                    }
                    FrameOutcome::SurfaceLost => {
                        debug_assert!(!presented);
                        ws.output_pacer.presentation_failed();
                        // wgpu 30 requires Instance::create_surface here.
                        // Rebuild only this renderer on the healthy shared
                        // device; genuine device loss is handled separately by
                        // the process-wide recovery guard.
                        ws.frame_recovery
                            .schedule_renderer_rebuild(std::time::Instant::now());
                    }
                }
            }
            Err(e) => {
                ws.output_pacer.presentation_failed();
                log::warn!("render error: {e}");
                // Fallible glyph preparation can advance retained renderer
                // damage keys before returning (for example AtlasFull). A
                // plain redraw could therefore reuse inconsistent caches and
                // strand terminal damage. Rebuild the affected renderer on a
                // bounded schedule unless the device callback already routed
                // this failure into process-wide recovery.
                if !self.window_gpu_lost(ws) {
                    ws.frame_recovery
                        .schedule_renderer_rebuild(std::time::Instant::now());
                }
            }
        }
        if presented {
            defer_output_racing_frame(ws);
            // Output published while this frame rendered supersedes it.
            observe_typed_echo(ws, std::time::Instant::now());
        }
        // A frame that did not present leaves the layer blinking over the
        // off-phase frame beneath it, which is still what the screen shows.
        if layer_exit && let Some(layer) = &ws.cursor_layer {
            layer.end_exit_frame();
        }
        let cursor_exit_end = if cursor_exit_frame.is_some() && layer_exit_presented {
            crate::cursor_exit_log::raw_now_ns()
        } else {
            None
        };
        if layer_exit_presented {
            let exit_time = exit_started.elapsed();
            ws.blink_layer.exited(exit_time);
            if ws.cursor_exit_log.enabled {
                if let Some(line) = ws.cursor_exit_log.finish_frame(
                    cursor_exit_frame,
                    layer_exit_presented,
                    cursor_exit_end,
                ) {
                    crate::cursor_exit_log::emit_line(&line);
                }
            } else {
                log::info!(target: CURSOR_BLINK_LOG, "exit_frame_us={} render_frame_us={}",
                    exit_time.as_micros(), frame_time.as_micros());
            }
            if !self.cfg.macos_cursor_blink_layer {
                Self::retire_cursor_layer(ws);
            }
        }
    }

    pub(super) fn request_all_window_redraws(&self, ws: &WindowState) {
        if let Some(window) = &ws.window {
            window.request_redraw();
        }
        for (&seq, window) in &self.windows {
            if seq != ws.seq
                && let Some(native) = &window.window
            {
                native.request_redraw();
            }
        }
    }
}
