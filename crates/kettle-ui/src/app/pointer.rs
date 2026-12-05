//! Mouse reporting to programs, the wheel, scrollbars and text selection.

use super::*;

pub(super) fn release_button_target<T: PartialEq>(
    armed: Option<T>,
    reached: Option<T>,
) -> Option<T> {
    reached.filter(|target| armed.as_ref() == Some(target))
}

/// A selection point from the pointer, kept on the pane's grid. The pointer
/// can sit past the last column, over a neighboring split; the point stays on
/// the last column, taking its right half, so a drag past the edge selects
/// through it. Then converted to grid-absolute, as `viewport_point_to_grid`.
fn selection_point_to_grid(
    mut viewport: kettle_core::Point,
    mut side: kettle_core::Side,
    dimensions: &impl Dimensions,
    display_offset: usize,
) -> (kettle_core::Point, kettle_core::Side) {
    if viewport.column > dimensions.last_column() {
        viewport.column = dimensions.last_column();
        side = kettle_core::Side::Right;
    }
    viewport.line.0 = viewport.line.0.clamp(0, dimensions.bottommost_line().0);
    (viewport_point_to_grid(viewport, display_offset), side)
}

impl App {
    /// A press on a pane's titlebar. The titlebar is Kettle's chrome, not
    /// the terminal, so no button pressed there reaches the pane's program:
    /// the primary button arms a pane drag (`arm_pane_drag`), the secondary
    /// opens Kettle's menu for that pane, and the middle button only focuses
    /// it, pasting nothing.
    pub(super) fn press_pane_drag(&mut self, ws: &mut WindowState, button: u8) -> bool {
        let (px, py) = (ws.cursor.x as f32, ws.cursor.y as f32);
        let Some(pane) = self.pane_at_titlebar_click(ws, px, py) else {
            return false;
        };
        let press = pane_titlebar_press(button);
        let pre = self.focus_key(ws);
        if press == PaneTitlebarPress::Drag {
            arm_pane_drag(ws, pane);
        } else {
            ws.mux.focus_pane(pane);
        }
        self.note_focus_change(ws, pre);
        if press == PaneTitlebarPress::Menu {
            let offer_copied = ws.mods.shift_key();
            self.open_context_menu(ws, px, py, offer_copied);
        }
        if let Some(window) = &ws.window {
            window.request_redraw();
        }
        true
    }

    pub(super) fn drag_pane(&mut self, ws: &mut WindowState) -> bool {
        if ws.pane_drag.is_none() {
            return false;
        }
        let area = self.area(ws);
        let was_live = ws.pane_drag.as_ref().is_some_and(|drag| drag.live);
        if update_pane_drag(ws, area)
            && let Some(window) = &ws.window
        {
            window.request_redraw();
        }
        // The press became a drag: the closed hand, now rather than on the
        // next move.
        if !was_live && ws.pane_drag.as_ref().is_some_and(|drag| drag.live) {
            self.sync_cursor_icon(ws);
        }
        true
    }

    pub(super) fn release_pane_drag(
        &mut self,
        ws: &mut WindowState,
        button: u8,
        event_loop: &ActiveEventLoop,
    ) -> bool {
        if button != 0 {
            return false;
        }
        let Some((moved, rename)) = finish_pane_drag(ws) else {
            return false;
        };
        if moved {
            self.resize_all(ws);
            self.save_session(ws);
        } else if rename {
            self.handle_action(ws, Action::EditPaneTitle, event_loop);
        }
        // The hand the drag held goes with it.
        self.sync_cursor_icon(ws);
        if let Some(window) = &ws.window {
            window.request_redraw();
        }
        true
    }

    /// Clear the focused pane's selection (called when the user types —
    /// every modern terminal does this so a stale highlight doesn't
    /// confuse the next copy/paste). No-op when nothing is selected.
    pub(super) fn clear_selection_on_input(&mut self, ws: &mut WindowState) {
        self.dismiss_selection_hint(ws);
        if let Some(p) = ws.mux.focused()
            && let Ok(mut t) = p.term.term.lock()
            && t.selection.is_some()
        {
            t.selection = None;
        }
    }

    /// Terminal pane addressed by a wheel event. Pointer ownership is
    /// independent of keyboard focus: a split under the cursor wins, while
    /// chrome/gaps/out-of-window coordinates fall back to the focused pane.
    /// Modal, tab-bar and Ctrl-zoom handling run before this helper is used.
    pub(super) fn wheel_target(&self, ws: &WindowState) -> Option<(u64, Rect)> {
        // The pane under the pointer is found by its whole leaf; the wheel
        // then scrolls that pane's terminal.
        let area = self.area(ws);
        let layout = self.pane_layout(ws, area);
        let leaves: Vec<(u64, Rect)> = layout
            .iter()
            .map(|(id, partition)| (*id, partition.leaf))
            .collect();
        let (pane, _) = wheel_target_at(
            &leaves,
            ws.mux.active_focus(),
            ws.cursor.x as f32,
            ws.cursor.y as f32,
        )?;
        layout
            .into_iter()
            .find(|(id, _)| *id == pane)
            .map(|(id, partition)| (id, partition.terminal))
    }

    /// Start a scrollbar drag and return the pointer's offset inside the thumb.
    pub(super) fn scrollbar_jump(
        &mut self,
        ws: &mut WindowState,
        area: Rect,
        px: f32,
        py: f32,
    ) -> Option<f32> {
        self.scrollbar_at(ws, area, px, py, true, None)
    }

    /// Map a pointer position to a viewport jump on the focused pane's
    /// scrollbar. With `require_zone`, only the DPI-scaled invisible hit strip
    /// counts. During a drag X is ignored and `grab_offset` keeps the pointer at
    /// the same position inside the thumb instead of snapping to its top edge.
    pub(super) fn scrollbar_at(
        &mut self,
        ws: &mut WindowState,
        area: Rect,
        px: f32,
        py: f32,
        require_zone: bool,
        grab_offset: Option<f32>,
    ) -> Option<f32> {
        if self.cfg.scrollbar == kettle_config::ScrollbarMode::Never {
            return None;
        }
        let terminal = self.focused_terminal(ws, area)?;
        let scale = ws
            .window
            .as_ref()
            .map(|window| window.scale_factor() as f32)
            .unwrap_or(1.0);
        scroll_focused_pane_by_scrollbar(
            &self.cfg,
            ws,
            terminal,
            scale,
            (px, py),
            require_zone,
            grab_offset,
        )
    }

    /// The pane whose scaled scrollbar hit strip contains the pointer.
    /// Hover feedback follows the pointer even before that pane takes focus.
    pub(super) fn scrollbar_pane_at(
        &self,
        ws: &WindowState,
        area: Rect,
        px: f32,
        py: f32,
    ) -> Option<u64> {
        if self.cfg.scrollbar == kettle_config::ScrollbarMode::Never {
            return None;
        }
        let scale = ws
            .window
            .as_ref()
            .map_or(1.0, |window| window.scale_factor() as f32);
        self.pane_layout(ws, area)
            .into_iter()
            .find_map(|(pane, partition)| {
                let hit = kettle_render::scrollbar_hit_rect(
                    partition.terminal,
                    scale,
                    self.cfg.scrollbar_width,
                );
                scrollbar_hit_contains(hit, px, py).then_some(pane)
            })
    }

    /// Overlay-scrollbar hover-brighten: point `scrollbar_hover` at the pane
    /// whose bar is under the pointer, repainting only on the enter/leave
    /// edge so it costs nothing while the pointer is elsewhere. A drag holds
    /// the hover it started with until its release. The hover is the physical
    /// pointer's (`scrollbar_hover_pointer`), so with the pointer outside the
    /// window no bar is hovered.
    pub(super) fn update_scrollbar_hover(&self, ws: &mut WindowState) {
        if ws.scrollbar_drag_offset.is_some() {
            return;
        }
        let area = self.area(ws);
        let hover = scrollbar_hover_pointer(ws)
            .and_then(|(px, py)| self.scrollbar_pane_at(ws, area, px, py));
        if hover != ws.scrollbar_hover {
            ws.scrollbar_hover = hover;
            if let Some(w) = &ws.window {
                w.request_redraw();
            }
        }
    }

    pub(super) fn px_to_point(
        &self,
        ws: &WindowState,
        rect: Rect,
        px: f32,
        py: f32,
    ) -> (kettle_core::Point, kettle_core::Side) {
        let (cw, ch) = ws
            .renderer
            .as_ref()
            .map(|r| (r.cell_w, r.cell_h))
            .unwrap_or((8.0, 16.0));
        // `rect` is the pane's terminal, clear of its titlebar and lane, so
        // the grid starts inside its padding, as the renderer draws it.
        let (col, line, side) = px_to_cell(
            px,
            py,
            rect,
            (cw, ch),
            (self.cfg.padding_x, self.cfg.padding_y),
        );
        // A row drawn in bidi display order: the pointer is over a visual
        // cell, and selection, links and mouse reports want the logical one.
        let map = usize::try_from(line)
            .ok()
            .and_then(|row| super::links::painted_row_bidi(ws, rect, row));
        let (col, side) = bidi_point(map, col, side);
        (
            kettle_core::Point::new(kettle_core::Line(line), kettle_core::Column(col)),
            side,
        )
    }

    /// The structured token under viewport cell (`row`, `col`), as its first
    /// and last cells in grid coordinates.
    pub(super) fn smart_selection_for_cell(
        &self,
        ws: &WindowState,
        row: usize,
        col: usize,
    ) -> Option<(kettle_core::Point, kettle_core::Point)> {
        use kettle_core::Dimensions;
        let pane = ws.mux.panes.get(&ws.mux.active_focus()?)?;
        let term = pane.term.term.lock().ok()?;
        if row >= term.screen_lines() {
            return None;
        }
        let point = viewport_point_to_grid(
            kettle_core::Point::new(kettle_core::Line(row as i32), kettle_core::Column(col)),
            term.grid().display_offset(),
        );
        kettle_core::hints::selection_at(term.grid(), point.line.0, col)
    }

    /// Install a `Simple` selection from grid point `start` to `end`
    /// inclusive in the focused pane. Returns true if the
    /// selection was set, false if there's no focused pane or the lock
    /// failed (in which case the caller falls through to its normal
    /// `begin_selection` path).
    pub(super) fn apply_smart_selection(
        &mut self,
        ws: &mut WindowState,
        area: Rect,
        start: kettle_core::Point,
        end: kettle_core::Point,
    ) -> bool {
        // `area` is unused but kept in the signature to mirror
        // `begin_selection`'s API; future viewport-aware variants may
        // need it for clamping.
        let _ = area;
        clear_selection_gesture(ws);
        let Some(pane) = ws.mux.focused() else {
            return false;
        };
        let Ok(mut t) = pane.term.term.lock() else {
            return false;
        };
        // Both ends are grid-absolute already, so a double-click while
        // scrolled back selects (and copies) the token the user clicked.
        let mut sel = kettle_core::Selection::new(
            kettle_core::SelectionType::Simple,
            start,
            kettle_core::Side::Left,
        );
        sel.update(end, kettle_core::Side::Right);
        t.selection = Some(sel);
        // Like Semantic, a smart selection resolves on press; the
        // caller treats `selecting=false` so motion doesn't extend it.
        true
    }

    pub(super) fn begin_selection(
        &mut self,
        ws: &mut WindowState,
        area: Rect,
        ty: kettle_core::SelectionType,
    ) {
        let dragging = matches!(
            ty,
            kettle_core::SelectionType::Simple | kettle_core::SelectionType::Block
        );
        let Some(pane_id) = ws.mux.active_focus() else {
            clear_selection_gesture(ws);
            return;
        };
        let Some(rect) = self.pane_terminal(ws, area, pane_id) else {
            clear_selection_gesture(ws);
            return;
        };
        let mut installed = false;
        {
            let (vp, side) = self.px_to_point(ws, rect, ws.cursor.x as f32, ws.cursor.y as f32);
            if let Some(pane) = ws.mux.panes.get(&pane_id)
                && let Ok(mut t) = pane.term.term.lock()
            {
                // Store the grid-absolute point (viewport − display_offset)
                // so a selection started while scrolled back anchors on the
                // history row the user sees, not the active screen.
                let (p, side) = selection_point_to_grid(vp, side, &*t, t.grid().display_offset());
                // The anchor carries the pointer's sub-cell side so a Simple/Block
                // drag trims the start cell when the press lands in its right half
                // (Semantic/Lines ignore the side — they snap to token bounds).
                t.selection = Some(kettle_core::Selection::new(ty, p, side));
                installed = true;
            }
        }
        if installed && dragging {
            arm_selection_gesture(ws, pane_id, 0);
        } else {
            clear_selection_gesture(ws);
        }
    }

    /// Click count for the press at `(row,col)` within ~400 ms of the last.
    pub(super) fn click_count(ws: &mut WindowState, row: usize, col: usize) -> u8 {
        let now = std::time::Instant::now();
        let pane = ws.mux.active_focus();
        let n = match ws.last_click {
            Some((t, p, r, c, n))
                if p == pane
                    && r == row
                    && c == col
                    && now.duration_since(t) < std::time::Duration::from_millis(400) =>
            {
                n % 3 + 1
            }
            _ => 1,
        };
        ws.last_click = Some((now, pane, row, col, n));
        n
    }

    pub(super) fn copy_selection(&mut self, ws: &mut WindowState) {
        let target = ws.selecting_pane.or_else(|| ws.mux.active_focus());
        let sel = target
            .and_then(|id| ws.mux.panes.get(&id))
            .and_then(|p| p.term.term.lock().ok())
            .map(|t| {
                kettle_core::selection_text_for_copy(
                    &t,
                    16 * 1024 * 1024,
                    self.cfg.copy_trim_whitespace,
                )
            })
            .transpose();
        let sel = match sel {
            Ok(text) => text.flatten().filter(|s| !s.is_empty()),
            Err(_) => {
                log::warn!("selection copy: selection exceeds the 16 MiB limit");
                return;
            }
        };
        let sel = match copy_clipboard_decision(sel, true) {
            Ok(selection) => selection,
            Err(error) => {
                log::warn!("selection copy: could not prepare text: {error}");
                return;
            }
        };
        if let (Some(s), Some(cb)) = (sel, self.clipboard.as_mut()) {
            // Linux selections also own PRIMARY for middle-click paste.
            #[cfg(target_os = "linux")]
            if let Err(e) = cb.set_selection(true, s.clone()) {
                log::warn!("clipboard set PRIMARY failed (selection copy): {e}");
            }
            // Log clipboard failures so a broken clipboard is diagnosable,
            // matching the vi-mode yank path.
            if let Err(e) = cb.set_text(s) {
                log::warn!("clipboard set_text failed (selection copy): {e}");
            }
        }
    }

    /// Commit copy-on-select before another UI surface takes pointer ownership,
    /// then disarm every selection gesture latch. The ordering matters because
    /// `copy_selection` uses `selecting_pane` to preserve the pane the drag
    /// started in rather than whichever pane gained focus meanwhile.
    pub(super) fn finish_selection_gesture(&mut self, ws: &mut WindowState) {
        if self.cfg.copy_on_select
            && selection_copy_owner(ws.selecting, ws.selecting_pane).is_some()
        {
            self.copy_selection(ws);
        }
        // The drag held the cursor solid (`cursor_held_steady`); its blink
        // starts again from the visible phase rather than wherever the timer
        // had run to underneath.
        if ws.selecting {
            self.reset_blink_phase(ws);
        }
        clear_selection_gesture(ws);
        self.sync_selection_hint(ws, std::time::Instant::now());
    }

    pub(super) fn update_selection(&mut self, ws: &mut WindowState, area: Rect) {
        if !ws.selecting {
            return;
        }
        let Some(pane_id) = ws.selecting_pane else {
            self.finish_selection_gesture(ws);
            return;
        };
        let Some(rect) = self.pane_terminal(ws, area, pane_id) else {
            // A tab switch can make the owning pane temporarily absent from
            // the active layout while its selection is still available in
            // the mux. Commit copy-on-select before dropping that ownership.
            self.finish_selection_gesture(ws);
            return;
        };
        let (vp, side) = self.px_to_point(ws, rect, ws.cursor.x as f32, ws.cursor.y as f32);
        let Some(pane) = ws.mux.panes.get(&pane_id) else {
            // A removed pane has nothing left to copy, but using the shared
            // transition keeps invalidation ordered with every other exit.
            self.finish_selection_gesture(ws);
            return;
        };
        if let Ok(mut t) = pane.term.term.lock() {
            // Convert to grid-absolute before the mutable `selection`
            // borrow so the dragged end-point tracks scrollback too.
            let (p, side) = selection_point_to_grid(vp, side, &*t, t.grid().display_offset());
            if let Some(sel) = t.selection.as_mut() {
                // The drag end carries the pointer's sub-cell side so the
                // boundary cell is included only once the pointer crosses its
                // midpoint (xterm/Alacritty parity) — not always.
                sel.update(p, side);
            }
        }
        self.sync_selection_hint(ws, std::time::Instant::now());
    }

    pub(super) fn begin_or_extend_mouse_selection(&mut self, ws: &mut WindowState, area: Rect) {
        ws.selection_hint_plain = false;
        // The grid press is the newer gesture: drop any editor selection so
        // the search bar's Copy shortcut reaches the grid selection instead.
        if ws.search.open {
            ws.search.editor.clear_selection();
        }
        // Pointer gestures read the keys physically held: on macOS Option
        // selects a rectangle (Terminal.app, Ghostty) whether or not
        // `macos-option-as-alt` makes it Meta for typing.
        let held = super::keyboard::held_modifiers(ws);
        if held.shift_key() && !held.alt_key() && self.extend_selection_to_cursor(ws, area, 0) {
            return;
        }
        let cell = self.cursor_cell(ws);
        let clicks = cell.map(|(r, c)| Self::click_count(ws, r, c)).unwrap_or(1);
        let kind = selection_kind(clicks, held.alt_key());
        let mut smart_selected = false;
        if clicks == 2
            && !held.alt_key()
            && let Some((row, col)) = cell
            && let Some((start, end)) = self.smart_selection_for_cell(ws, row, col)
            && self.apply_smart_selection(ws, area, start, end)
        {
            smart_selected = true;
        }
        if !smart_selected {
            self.begin_selection(ws, area, kind);
        }
        ws.selection_hint_plain =
            super::selection_hint::plain_selection_hint_gesture(clicks, held, ws.selecting);
        if self.cfg.copy_on_select
            && (smart_selected
                || matches!(
                    kind,
                    kettle_core::SelectionType::Semantic | kettle_core::SelectionType::Lines
                ))
        {
            self.copy_selection(ws);
        }
    }

    /// Extend the existing selection to the cursor point (Shift+Click).
    /// Returns `true` when a selection was present *and* extended — the
    /// caller falls back to a fresh `begin_selection` when no selection
    /// existed (so Shift+Click on empty space starts a normal selection).
    /// Matches xterm / Alacritty / iTerm2: Shift+Click anchors the
    /// existing selection's start and pulls the end to the click.
    /// Where the pointer is against the focused pane's selection: `None`
    /// when nothing is selected (the empty selection a click leaves is
    /// nothing), else whether the pointer is on it.
    pub(super) fn pointer_on_selection(&self, ws: &WindowState, area: Rect) -> Option<bool> {
        let rect = self.focused_terminal(ws, area)?;
        let (vp, _) = self.px_to_point(ws, rect, ws.cursor.x as f32, ws.cursor.y as f32);
        let pane = ws.mux.active_focus().and_then(|id| ws.mux.panes.get(&id))?;
        let term = pane.term.term.lock().ok()?;
        let point = viewport_point_to_grid(vp, term.grid().display_offset());
        let range = term.selection.as_ref()?.to_range(&term)?;
        Some(range.contains(point))
    }

    pub(super) fn extend_selection_to_cursor(
        &mut self,
        ws: &mut WindowState,
        area: Rect,
        button: u8,
    ) -> bool {
        let rect = match self.focused_terminal(ws, area) {
            Some(r) => r,
            None => return false,
        };
        let (vp, side) = self.px_to_point(ws, rect, ws.cursor.x as f32, ws.cursor.y as f32);
        if let Some(pane_id) = ws.mux.active_focus() {
            let extended = if let Some(pane) = ws.mux.panes.get(&pane_id)
                && let Ok(mut t) = pane.term.term.lock()
            {
                // Grid-absolute end-point so Shift+Click extends to the
                // right history row while scrolled back.
                let (p, side) = selection_point_to_grid(vp, side, &*t, t.grid().display_offset());
                if let Some(sel) = t.selection.as_mut() {
                    // Sub-cell side so Shift+Click lands the boundary on the
                    // same half-cell rule as a drag.
                    sel.update(p, side);
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if extended {
                // Enter drag mode so a follow-up mouse-move keeps extending —
                // matches every Mac/Linux text-control: shift-click, then drag.
                arm_selection_gesture(ws, pane_id, button);
                return true;
            }
        }
        false
    }

    /// Forward a mouse event to the app via the active tracking protocol.
    /// Returns `true` when it was consumed (so kettle skips local handling).
    /// Whether a mouse event at `cur` should be reported to a tracking app,
    /// given the `last` reported cell. Motion (1002/1003) coalesces to cell
    /// crossings; a press/release (`motion == false`) always reports. Pure so
    /// the coalescing rule is unit-tested without a live PTY.
    pub(super) fn motion_should_report(
        motion: bool,
        last: Option<(usize, usize)>,
        cur: (usize, usize),
    ) -> bool {
        !(motion && last == Some(cur))
    }

    pub(super) fn send_mouse(
        &mut self,
        ws: &mut WindowState,
        btn: u8,
        pressed: bool,
        motion: bool,
    ) -> bool {
        self.report_mouse(ws, btn, pressed, motion).consumed()
    }

    /// Send a mouse event to the terminal it belongs to and say what it did.
    /// A press goes to the focused pane, and a program that gets one keeps
    /// it: that button's drag and its one release go to the same pane,
    /// wherever focus has gone since, so no program is left holding half a
    /// click and no other gets a release it never had the press for. The
    /// newest press owns the drag, so a gesture of Kettle's own started
    /// since takes it. Hover goes to the focused pane, and only while the
    /// pointer is over that pane's terminal.
    pub(super) fn report_mouse(
        &mut self,
        ws: &mut WindowState,
        btn: u8,
        pressed: bool,
        motion: bool,
    ) -> MouseReport {
        let held = match (pressed, motion) {
            (false, _) => match ws.held_buttons.take(btn) {
                Some(held) if held.pane.is_some() => Some(held),
                // No program had its press: Kettle's own gesture did, or
                // nothing did, so no program gets its release.
                _ => return MouseReport::Declined,
            },
            (true, true) => ws.held_buttons.dragging(),
            (true, false) => None,
        };
        if let Some(held) = held {
            let Some(pane) = held.pane else {
                return MouseReport::Declined;
            };
            let rect = self.pane_terminal(ws, self.area(ws), pane);
            let at = MouseAt::Held {
                rect,
                cell: held.cell,
            };
            let button = if motion { held.button } else { btn };
            return self.send_mouse_to(ws, pane, at, button, pressed, motion);
        }
        let Some(pane_id) = ws.mux.active_focus() else {
            return MouseReport::Declined;
        };
        let Some(rect) = self.focused_terminal(ws, self.area(ws)) else {
            return MouseReport::Declined;
        };
        // Motion outside the pane is not the program's, and motion over a
        // lane is the lane's: only a drag the program's own press began
        // follows the pointer there (above).
        if !hover_reaches_pane(motion, rect, (ws.cursor.x as f32, ws.cursor.y as f32)) {
            return MouseReport::Declined;
        }
        if motion && self.preview_lane_under_pointer(ws) {
            return MouseReport::Declined;
        }
        let report = self.send_mouse_to(ws, pane_id, MouseAt::Pointer(rect), btn, pressed, motion);
        if pressed && !motion {
            // The press is the button's gesture now: the program's if it got
            // it, else Kettle's own.
            let (pane, cell) = match (report, ws.last_mouse_cell) {
                (MouseReport::Written, Some((pane, row, col))) => (Some(pane), (row, col)),
                _ => (None, (0, 0)),
            };
            if let Some(stale) = ws.held_buttons.pressed(btn, pane, cell) {
                self.release_held(ws, stale);
            }
            if !self.ctl_driving {
                raise_mouse_override_hint(
                    ws,
                    pane_id,
                    (btn, report),
                    &self.cfg,
                    std::time::Instant::now(),
                );
            }
        }
        report
    }

    /// Send each held button `which` names its release now, in the pane its
    /// press went to, at the cell that pane last saw. Kettle is ending the
    /// gesture (focus left the window, a menu or search took the pointer,
    /// the pane's tab is leaving, or the button was pressed again after a
    /// release that went elsewhere), and the program must not be left
    /// holding a press. Kettle's own gestures just end.
    pub(super) fn release_held_buttons(
        &mut self,
        ws: &mut WindowState,
        which: impl FnMut(&crate::held_buttons::Held) -> bool,
    ) {
        for held in ws.held_buttons.take_where(which) {
            self.release_held(ws, held);
        }
    }

    /// Send `held`'s program its release at the cell it last saw.
    pub(super) fn release_held(&mut self, ws: &mut WindowState, held: crate::held_buttons::Held) {
        let Some(pane) = held.pane else {
            return;
        };
        let at = MouseAt::Held {
            rect: None,
            cell: held.cell,
        };
        self.send_mouse_to(ws, pane, at, held.button, false, false);
    }

    /// Release the held buttons of every pane in tab `idx` before it leaves
    /// this window, whose events can no longer reach it.
    pub(super) fn release_held_buttons_in_tab(&mut self, ws: &mut WindowState, idx: usize) {
        let panes = ws.mux.tab_pane_ids(idx);
        self.release_held_buttons(ws, |held| {
            held.pane.is_some_and(|pane| panes.contains(&pane))
        });
    }

    pub(super) fn send_mouse_to(
        &mut self,
        ws: &mut WindowState,
        pane_id: u64,
        at: MouseAt,
        btn: u8,
        pressed: bool,
        motion: bool,
    ) -> MouseReport {
        if motion && self.pointer_modal_open(ws) {
            return MouseReport::Swallowed;
        }
        let held = matches!(at, MouseAt::Held { .. });
        // A held button's pane that left the screen gets its release, but
        // no drag: the pointer is nowhere over it.
        if matches!(at, MouseAt::Held { rect: None, .. }) && pressed {
            return MouseReport::Swallowed;
        }
        self.sync_pane_focus_reports(ws);
        if search_bar_blocks_mouse_report(
            self.cursor_in_search_bar(ws),
            pressed,
            motion,
            ws.held_buttons.any(),
        ) {
            return MouseReport::Swallowed;
        }
        // Shift bypasses mouse tracking so kettle handles the event locally
        // (the xterm convention). Without it, a TUI in mouse mode (htop, vim,
        // tmux) consumes every click and the user cannot select text.
        // Returning `false` lets the caller run selection, scrollbar, and
        // extend logic as if tracking were off. A button whose press the
        // program got keeps its motion and release there, Shift or not.
        if ws.mods.shift_key() && !held {
            return MouseReport::Declined;
        }
        // VTE input-enabled parity: a read-only pane gets
        // no mouse-tracking reports either. Returning false falls through to
        // kettle-local handling, so selection / scrollback still work for the
        // user — the same degradation VTE applies when input is disabled.
        if ws.mux.panes.get(&pane_id).is_some_and(|p| p.read_only) {
            return MouseReport::Declined;
        }
        let mode = self
            .pane_mode(ws, pane_id)
            .unwrap_or(kettle_core::TermMode::empty());
        let (track, sgr) = input::mouse_tracking(mode);
        if track == input::MouseTracking::Off {
            return MouseReport::Declined;
        }
        // `motion_is_reported` owns the per-mode rule; see its comment for why
        // it is stated positively.
        if motion && !input::motion_is_reported(track, held) {
            {
                // A held button means the application owns the gesture even
                // though this mode does not report the motion itself, so
                // consume it. With no button held the pointer is only
                // hovering, and kettle's own hover, scrollbar-drag and
                // link-hover handling must still run.
                return if held {
                    MouseReport::Swallowed
                } else {
                    MouseReport::Declined
                };
            }
        }
        let (row, col) = match at {
            MouseAt::Pointer(rect)
            | MouseAt::Held {
                rect: Some(rect), ..
            } => self.cursor_cell_in_rect(ws, rect),
            MouseAt::Held { rect: None, cell } => cell,
        };
        // Cell-motion coalescing: a drag that stays inside one cell must not
        // re-report. xterm fires a 1002/1003 motion event only when the
        // pointer crosses into a new cell; without this a fast drag emits one
        // SGR report per pixel of travel, flooding the TUI.
        // Press/release always report (the guard is motion-only) and refresh
        // the baseline, so the next motion is compared against the right cell.
        let last = ws
            .last_mouse_cell
            .and_then(|(pane, row, col)| (pane == pane_id).then_some((row, col)));
        if !Self::motion_should_report(motion, last, (row, col)) {
            return MouseReport::Swallowed;
        }
        let seq = input::mouse_encode(sgr, btn, pressed, motion, col, row, ws.mods);
        let Some(pane) = ws.mux.panes.get(&pane_id) else {
            return MouseReport::Declined;
        };
        // A release takes the room the program's input keeps for releases,
        // so it always lands behind its press.
        let result = if pressed || motion {
            pane.feed_pointer_input(&seq)
        } else {
            pane.feed_mouse_release(&seq)
        };
        Self::dismiss_media_paste_receipt_after_input(ws, pane_id, result);
        if !result.is_queued() {
            // The program never got it: a press it missed leaves no button
            // held, so no release follows.
            self.report_input_result(result);
            return MouseReport::Swallowed;
        }
        ws.last_mouse_cell = Some((pane_id, row, col));
        ws.held_buttons.told(pane_id, (row, col));
        MouseReport::Written
    }

    /// The shared wheel ladder, downstream of quantization.
    ///
    /// Both the real winit `MouseWheel` event and the ctl/MCP `send_mouse`
    /// injections land here so the two cannot drift apart, and automation
    /// exercises the same terminal the user does.
    ///
    /// `steps.notches` drives discrete consumers (one action per physical
    /// detent, independent of `scroll-multiplier`); `steps.lines` drives
    /// continuous ones; `steps.report_lines`/`report_cols` are the wheel
    /// reports a mouse-reporting program gets (see `input::wheel_route`).
    /// Returns whether the wheel was consumed.
    pub(super) fn dispatch_wheel(
        &mut self,
        ws: &mut WindowState,
        steps: input::WheelSteps,
    ) -> bool {
        self.drop_clipboard_wait(ws);
        self.sync_pane_focus_reports(ws);
        if self.confirm_wheel(ws, steps.lines) {
            return true;
        }
        // Wheel over an open context menu scrolls its rows, one row per notch
        // (Terminator menu UX). It pre-empts every other wheel dispatch so a
        // 512-entry Theme submenu scrolls instead of leaking through to the
        // pane, tab bar, or font zoom. Swallowed even mid-detent, so a slow
        // touchpad gesture can't leak past the menu while its residue builds.
        if ws.context_menu.is_some() {
            if steps.notches != 0 {
                // Wheel up = notches > 0 = scroll up = decrement
                // offset; wheel down = notches < 0 = scroll down.
                self.scroll_context_menu(ws, -(steps.notches as isize));
            }
            return true;
        }
        if self.picker_pointer(ws, PickerPointer::Wheel(-(steps.notches as isize)), None) {
            return true;
        }
        // A wheel over a lane is the lane's: it pans a rendered item or
        // scrolls a source, and reaches nothing behind it.
        if self.lane_takes_wheel(ws) {
            self.wheel_steps_over_lane(ws, steps);
            return true;
        }
        // Wheel over a settings field adjusts it (up = forward, down = backward).
        // A wheel outside the panel does not dismiss it; it falls through to the
        // modal swallow below. One field step per detent, so a touchpad can't
        // blow through a 512-entry Theme list.
        if ws.settings_nav.is_some()
            && steps.notches != 0
            && self.settings_mouse(ws, steps.notches.signum(), false)
        {
            return true;
        }
        // Search owns the wheel, but uses it for local scrollback
        // browsing so users can inspect nearby historical matches.
        // Never encode tracking/alternate-scroll bytes into the TUI
        // behind the lane.
        if ws.search.open {
            if steps.lines != 0 {
                self.scroll_search_viewport(ws, steps.lines);
            }
            return true;
        }
        // Any other open modal swallows the wheel too, so Ctrl+wheel can't zoom
        // the font and a plain or Shift wheel can't scroll the pane or cycle tabs
        // behind it. The context menu consumed its wheel above, so it is `None`
        // here and `modal_swallows_pointer` reduces to "any modal open".
        if modal_swallows_pointer(self.any_modal_open(ws), ws.context_menu.is_some()) {
            return true;
        }
        // Wheel over the tab bar cycles tabs (kitty / iTerm2 /
        // Ghostty parity). Each detent moves one
        // tab regardless of `scroll-multiplier` so the gesture
        // stays predictable — multiple lines from a fast scroll
        // collapse to a single tab change, like the real apps.
        //
        // A horizontal swipe over the bar cycles too: the strip has no
        // independent scroll offset (`tab_strip_layout` derives its window from
        // the ACTIVE tab), so moving the selection IS how the bar scrolls.
        // Positive = "backwards" on both axes, matching winit's documented
        // convention that +Y scrolls up and +X scrolls left.
        //
        // A title-bar strip that overflows scrolls instead, one tab per
        // step, as a browser's tab strip does, and leaves the selection be.
        if self.cursor_in_tab_bar(ws) && ws.mux.tabs.len() > 1 {
            let step = if steps.notches != 0 {
                steps.notches
            } else {
                steps.cols
            };
            if step != 0 && self.scroll_titlebar_strip(ws, if step > 0 { -1 } else { 1 }) {
                if let Some(w) = &ws.window {
                    w.request_redraw();
                }
            } else if step != 0 {
                let pre = self.focus_key(ws);
                if step > 0 {
                    ws.mux.prev_tab();
                } else {
                    ws.mux.next_tab();
                }
                self.note_focus_change(ws, pre);
                if let Some(w) = &ws.window {
                    w.request_redraw();
                }
            }
            return true;
        }
        // Terminator parity: Ctrl+wheel resizes the font. It runs BEFORE the
        // mouse-tracking pass-through so it works even when a TUI like tmux or
        // htop has mouse tracking on, as in gnome-terminal, Terminator, and
        // xterm. `cfg.disable_mousewheel_zoom = true` opts out for users who
        // scroll-zoom by accident on a touchpad. The step size matches the
        // keyboard IncreaseFontSize / DecreaseFontSize actions.
        let zoom_owns_wheel = ws.mods.control_key() && !self.cfg.disable_mousewheel_zoom;
        if let Some(sign) = should_zoom_font(
            ws.mods.control_key(),
            steps.notches,
            self.cfg.disable_mousewheel_zoom,
        ) && let Some(r) = ws.renderer.as_mut()
        {
            // Step logical size, not the now-physical
            // cell_h (which would double-apply the DPI scale).
            let new = if sign > 0 {
                r.font_size() + 1.0
            } else {
                r.font_size() - 1.0
            };
            r.set_font_size(new);
            ws.scaled_zoom_prev_font_size = None;
            self.show_font_size_chip(ws);
            self.resize_all(ws);
            if let Some(w) = &ws.window {
                w.request_redraw();
            }
            return true;
        }
        if zoom_owns_wheel {
            // Ctrl is held and zoom is enabled, but this event was only a
            // fraction of a detent. Swallow it rather than letting a
            // mid-gesture Ctrl+wheel scroll the pane instead of zooming it.
            return true;
        }
        let Some((wheel_pane, wheel_rect)) = self.wheel_target(ws) else {
            return true;
        };
        // Shift+wheel always scrolls the kettle scrollback even
        // when a TUI has mouse-tracking on (xterm convention).
        // Without this bypass, you can't scroll back through
        // your tmux/htop session — the TUI swallows every wheel
        // notch.
        let mode = self
            .pane_mode(ws, wheel_pane)
            .unwrap_or(kettle_core::TermMode::empty());
        // A read-only pane gets no mouse reports (see `send_mouse_to`), so a
        // mouse-tracking TUI in one still scrolls Kettle's scrollback.
        let read_only = ws.mux.panes.get(&wheel_pane).is_some_and(|p| p.read_only);
        match input::wheel_route(steps, mode, ws.mods.shift_key(), read_only) {
            // The program owns the wheel even while motion builds toward its
            // next report, so a trackpad never scrolls Kettle's scrollback
            // under it. `mouse_encode` passes any `btn >= 64` through.
            input::WheelRoute::Report(buttons) => {
                for btn in buttons {
                    self.send_mouse_to(
                        ws,
                        wheel_pane,
                        MouseAt::Pointer(wheel_rect),
                        btn,
                        true,
                        false,
                    );
                }
                return true;
            }
            input::WheelRoute::Keys(bytes) => {
                let result = ws
                    .mux
                    .panes
                    .get(&wheel_pane)
                    .map(|pane| pane.feed_pointer_input(&bytes))
                    .unwrap_or(PaneInputResult::Queued);
                self.report_input_result(result);
                Self::dismiss_media_paste_receipt_after_input(ws, wheel_pane, result);
                if result != PaneInputResult::ReadOnly {
                    return true;
                }
            }
            input::WheelRoute::Scrollback(_) => {}
        }
        if steps.lines != 0 {
            if let Some(pane) = ws.mux.panes.get(&wheel_pane)
                && let Ok(mut t) = pane.term.term.lock()
            {
                t.scroll_display(Scroll::Delta(steps.lines));
            }
            if let Some(w) = &ws.window {
                w.request_redraw();
            }
        }
        true
    }
}

/// Whether a mouse event that no held button owns reaches the focused
/// pane's program, with `terminal` that pane's terminal and the pointer at
/// `(x, y)`. Plain motion does only while the pointer is over the pane, as
/// xterm reports none for a pointer outside its window: moving over the tab
/// bar, the status bar or another split reports nothing, rather than motion
/// pinned to the pane's edge cell. A press is not held back here, and a drag
/// the program's own press began is not decided here: it follows the pointer
/// anywhere, at the nearest edge cell.
pub(super) fn hover_reaches_pane(motion: bool, terminal: Rect, (x, y): (f32, f32)) -> bool {
    !motion || rect_contains(terminal, x, y)
}

#[cfg(test)]
mod hover_report_tests {
    use super::hover_reaches_pane;

    /// Motion is the program's only inside its pane's terminal, its first
    /// row and column included; past any edge it reports nothing. A press is
    /// never held back here.
    #[test]
    fn plain_motion_reaches_the_program_only_over_its_pane() {
        let terminal = (100.0, 40.0, 640.0, 384.0);
        for inside in [(100.0, 40.0), (420.0, 200.0), (739.9, 423.9)] {
            assert!(hover_reaches_pane(true, terminal, inside), "{inside:?}");
        }
        // The tab bar above, the status bar below, a split to either side.
        for outside in [(420.0, 16.0), (420.0, 424.0), (99.0, 200.0), (740.0, 200.0)] {
            assert!(!hover_reaches_pane(true, terminal, outside), "{outside:?}");
            assert!(hover_reaches_pane(false, terminal, outside), "{outside:?}");
        }
    }
}

#[cfg(test)]
mod selection_point_tests {
    use super::*;

    struct Grid(usize, usize);

    impl Dimensions for Grid {
        fn total_lines(&self) -> usize {
            self.1
        }
        fn screen_lines(&self) -> usize {
            self.1
        }
        fn columns(&self) -> usize {
            self.0
        }
    }

    /// A drag past the right edge, over a neighboring split, stays on the
    /// last column and takes its right half.
    #[test]
    fn a_point_past_the_last_column_stays_on_the_grid() {
        use kettle_core::{Column, Line, Point, Side};
        let grid = Grid(80, 24);
        for side in [Side::Left, Side::Right] {
            assert_eq!(
                selection_point_to_grid(Point::new(Line(6), Column(81)), side, &grid, 0),
                (Point::new(Line(6), Column(79)), Side::Right)
            );
        }
        assert_eq!(
            selection_point_to_grid(Point::new(Line(30), Column(3)), Side::Left, &grid, 0),
            (Point::new(Line(23), Column(3)), Side::Left)
        );
    }
}

/// Live state for a split-divider mouse drag — the addressed
/// split (`path`) and its orientation. The split's rect is re-fetched from
/// `split_seams` on every move (keyed by `path`) so a layout change mid-drag
/// (another pane closing) can't desync the ratio math.
pub(crate) struct SplitDrag {
    pub(super) path: Vec<bool>,
    pub(super) dir: Dir,
}

/// Terminator parity: live state for dragging a terminal to another position
/// inside its tab, armed by a left-press on that pane's own titlebar.
///
/// The press is deliberately ambiguous until the pointer moves. A titlebar
/// click means "focus this pane" and a second click on the focused pane means
/// "edit its title"; both must keep working. So the press records what it
/// *would* do, `live` records whether movement has since turned it into a drag,
/// and the RELEASE picks between the two. Opening the title editor on press
/// would put an editor over the pane the user just started dragging.
pub(crate) struct PaneDrag {
    /// The pane being moved.
    pub(crate) pane: u64,
    /// Surface position of the press, the origin the slop radius is measured
    /// from.
    pub(crate) origin: (f32, f32),
    /// Movement has cleared the slop radius: this is a drag, not a click.
    pub(crate) live: bool,
    /// A release that never became a drag opens the title editor. True only
    /// when the press landed on the ALREADY-focused pane: a press that merely
    /// moved focus is not by itself a request to rename anything.
    pub(crate) rename_on_click: bool,
    /// Latched drop target while `live`: the pane under the cursor, the half of
    /// it the drop would take, and the `(dir, before)` pair that describes that
    /// half to `Mux::move_pane_beside`. `None` while the cursor is over no pane
    /// — over a seam, or outside the content area.
    pub(crate) target: Option<(u64, Rect, Dir, bool)>,
}

/// Grab tolerance (px) for the thin split divider line, so
/// it's easy to hit with the mouse without pixel-perfect aim.
const SPLIT_SEAM_TOL: f32 = 5.0;

/// Per-pane titlebar hit test (Terminator parity): returns the id of the pane
/// whose titlebar band contains the click, or `None`. Pure so the hit test
/// behind `App::pane_at_titlebar_click` can be drift-guarded.
#[allow(clippy::type_complexity)]
pub(crate) fn pane_titlebar_hit(
    px: f32,
    py: f32,
    pane_rects: &[(u64, (f32, f32, f32, f32))],
    title_at_bottom: bool,
    bar_h: f32,
) -> Option<u64> {
    for (id, (rx, ry, rw, rh)) in pane_rects {
        let (bar_top, bar_bot) = if title_at_bottom {
            (*ry + *rh - bar_h, *ry + *rh)
        } else {
            (*ry + 1.0, *ry + 1.0 + bar_h)
        };
        if px >= *rx && px < *rx + *rw && py >= bar_top && py < bar_bot {
            return Some(*id);
        }
    }
    None
}

/// The pane of `mux`'s active tab whose titlebar holds the point, with the
/// panes laid out over `area` in `style`.
pub(crate) fn pane_titlebar_at(
    mux: &Mux,
    area: Rect,
    style: LayoutStyle,
    px: f32,
    py: f32,
) -> Option<u64> {
    let rects = mux.leaves(mux.active, area);
    if rects.len() < 2 {
        // Single-pane tab: titlebar isn't rendered (the renderer's
        // titlebar gate requires `show_titlebar` and more than one pane).
        return None;
    }
    let metrics = style.metrics(rects.len());
    pane_titlebar_hit(
        px,
        py,
        &rects,
        metrics.title_at_bottom(),
        metrics.titlebar(),
    )
}

/// `pane`'s scrollbar as the renderer paints it this frame: wide while the
/// pointer hovers it, or drags it in the focused pane.
pub(super) fn pane_scrollbar(
    cfg: &kettle_config::Config,
    ws: &WindowState,
    pane: u64,
    terminal: Rect,
    scale: f32,
    (rows, hist, off): (usize, usize, usize),
) -> kettle_render::PaneScrollbar {
    let interacting = ws.scrollbar_hover == Some(pane)
        || (ws.mux.active_focus() == Some(pane) && ws.scrollbar_drag_offset.is_some());
    let ease = (cfg.reduce_motion != kettle_config::ReduceMotion::On)
        .then(|| {
            ws.scrollbar_ease
                .get(&pane)
                .and_then(|ramp| ramp.value_at(std::time::Instant::now()))
        })
        .flatten();
    kettle_render::pane_scrollbar_geometry_eased(
        terminal,
        scale,
        cfg,
        rows,
        hist,
        off,
        interacting,
        ease,
    )
}

/// Whether the pointer is on a scrollbar's hit strip, edges included.
pub(super) fn scrollbar_hit_contains((x, y, w, h): Rect, px: f32, py: f32) -> bool {
    px >= x && px <= x + w && py >= y && py <= y + h
}

/// Where the scrollbar hover looks: the physical pointer, never a control
/// client's cursor, and nowhere once the pointer has left the window. A drag
/// captured past the window's edge can end with a release before any move
/// reports where the pointer is; the last position seen inside, which
/// `ws.cursor` still holds, must not light the bar under it.
pub(super) fn scrollbar_hover_pointer(ws: &WindowState) -> Option<(f32, f32)> {
    ws.native_pointer.map(|p| (p.x as f32, p.y as f32))
}

#[cfg(test)]
mod scrollbar_hover_pointer_tests {
    use super::scrollbar_hover_pointer;
    use winit::dpi::PhysicalPosition;

    /// The hover follows the physical pointer, not a control client's
    /// cursor, and finds nothing after the pointer left the window, though
    /// the last cursor position it had is kept.
    #[test]
    fn the_scrollbar_hover_reads_only_the_physical_pointer() {
        let mut ws = crate::window_state::WindowState::new(1, crate::mux::Mux::new());
        ws.cursor = PhysicalPosition::new(795.0, 300.0);
        ws.native_pointer = Some(PhysicalPosition::new(795.0, 300.0));
        assert_eq!(scrollbar_hover_pointer(&ws), Some((795.0, 300.0)));
        ws.cursor = PhysicalPosition::new(20.0, 40.0);
        assert_eq!(
            scrollbar_hover_pointer(&ws),
            Some((795.0, 300.0)),
            "ctl moves"
        );
        // `CursorLeft`: the pointer is gone, the stale cursor stays.
        ws.cursor = PhysicalPosition::new(795.0, 300.0);
        ws.native_pointer = None;
        assert_eq!(scrollbar_hover_pointer(&ws), None);
    }
}

/// [`App::scrollbar_at`] once the focused pane's `terminal` rect and the
/// window's `scale` are known: scroll that pane so its thumb sits under the
/// pointer, and return where the pointer holds the thumb.
pub(super) fn scroll_focused_pane_by_scrollbar(
    cfg: &kettle_config::Config,
    ws: &mut WindowState,
    terminal: Rect,
    scale: f32,
    (px, py): (f32, f32),
    require_zone: bool,
    grab_offset: Option<f32>,
) -> Option<f32> {
    if cfg.scrollbar == kettle_config::ScrollbarMode::Never {
        return None;
    }
    let hit = kettle_render::scrollbar_hit_rect(terminal, scale, cfg.scrollbar_width);
    if require_zone && !scrollbar_hit_contains(hit, px, py) {
        return None;
    }
    let pane = ws.mux.active_focus()?;
    let p = ws.mux.panes.get(&pane)?;
    let Ok(mut t) = p.term.term.lock() else {
        return None;
    };
    use kettle_core::Dimensions;
    let g = t.grid();
    let (rows, hist, off) = (g.screen_lines(), g.history_size(), g.display_offset());
    // Interactable whenever there is something to scroll. `Auto` paints the
    // bar whenever history is present (not only while scrolled back), so a
    // click anywhere on the gutter jumps the viewport.
    if hist == 0 {
        return None;
    }
    let bar = pane_scrollbar(cfg, ws, pane, terminal, scale, (rows, hist, off));
    let (grab, target) = scrollbar_drag_target(&bar, terminal, py, hist, grab_offset)?;
    let delta = target as i32 - off as i32;
    if delta != 0 {
        t.scroll_display(kettle_core::Scroll::Delta(delta));
    }
    Some(grab)
}

/// End a scrollbar drag, if one is live. Says whether one was: the bar it
/// held wide narrows back on the frame this asks for, and the cursor it held
/// as the arrow, and the hover it froze, must be worked out again where the
/// pointer is now. The frozen hover goes with the drag, so a release off the
/// bar leaves it narrow.
pub(super) fn end_scrollbar_drag(ws: &mut WindowState) -> bool {
    if ws.scrollbar_drag_offset.take().is_none() {
        return false;
    }
    ws.scrollbar_hover = None;
    if let Some(window) = &ws.window {
        window.request_redraw();
    }
    true
}

#[cfg(test)]
mod scrollbar_release_tests {
    use super::end_scrollbar_drag;

    /// A release ends a live drag once and says so, so its caller works the
    /// cursor out again; with no drag live it changes nothing.
    #[test]
    fn a_release_ends_a_scrollbar_drag_once_and_says_so() {
        let mut ws = crate::window_state::WindowState::new(1, crate::mux::Mux::new());
        ws.scrollbar_hover = Some(7);
        assert!(!end_scrollbar_drag(&mut ws), "no drag to end");
        assert_eq!(ws.scrollbar_hover, Some(7), "a hover with no drag stays");
        ws.scrollbar_drag_offset = Some(4.0);
        assert!(end_scrollbar_drag(&mut ws), "the drag ended");
        assert_eq!(ws.scrollbar_drag_offset, None);
        assert!(!end_scrollbar_drag(&mut ws), "it ends once");
    }
}

/// Whether a primary press on a pane's scrollbar strip grabs the bar: the
/// pane has `history` to scroll, so the bar is drawn, and its program does
/// not take the press first. A program reporting the mouse (`track`) gets it,
/// unless Shift keeps it Kettle's or the pane is read-only, as `send_mouse_to`
/// decides.
pub(super) fn scrollbar_grabs_press(
    history: usize,
    track: input::MouseTracking,
    shift: bool,
    read_only: bool,
) -> bool {
    history > 0 && (track == input::MouseTracking::Off || shift || read_only)
}

#[cfg(test)]
mod scrollbar_press_tests {
    use super::scrollbar_grabs_press;
    use crate::input::MouseTracking;

    /// The bar takes a press once there is history; a program in mouse mode
    /// takes it first, unless Shift is held or the pane is read-only.
    #[test]
    fn a_press_grabs_the_scrollbar_only_where_the_program_does_not_take_it() {
        assert!(!scrollbar_grabs_press(0, MouseTracking::Off, false, false));
        assert!(scrollbar_grabs_press(1, MouseTracking::Off, false, false));
        for (mode, track) in [
            (1000, MouseTracking::Click),
            (1002, MouseTracking::Drag),
            (1003, MouseTracking::Motion),
        ] {
            assert!(!scrollbar_grabs_press(40, track, false, false), "{mode}");
            assert!(
                scrollbar_grabs_press(40, track, true, false),
                "{mode}: Shift"
            );
            assert!(
                scrollbar_grabs_press(40, track, false, true),
                "{mode}: read-only"
            );
            assert!(
                !scrollbar_grabs_press(0, track, true, true),
                "{mode}: no history"
            );
        }
    }
}

/// A press or drag at `py` on `bar`: where the pointer holds the thumb and
/// the display offset that puts the thumb there. A press on the thumb keeps
/// the pointer where it took hold; one beside it centres the thumb on the
/// pointer. A drag passes the hold it started with.
pub(super) fn scrollbar_drag_target(
    bar: &kettle_render::PaneScrollbar,
    terminal: Rect,
    py: f32,
    hist: usize,
    grab_offset: Option<f32>,
) -> Option<(f32, usize)> {
    let (_, ry, _, rh) = terminal;
    let (_, thumb_top, _, thumb_h) = bar.thumb_rect?;
    let thumb_y = thumb_top - ry;
    let pointer_y = py - ry;
    let grab = grab_offset.unwrap_or_else(|| {
        if (thumb_y..=thumb_y + thumb_h).contains(&pointer_y) {
            pointer_y - thumb_y
        } else {
            thumb_h / 2.0
        }
    });
    let grab = grab.clamp(0.0, thumb_h);
    let target = kettle_core::scrollbar::target_offset_for_drag(pointer_y, grab, rh, thumb_h, hist);
    Some((grab, target))
}

/// SGR mouse base code for the extra "side" mouse buttons, or `None` for any
/// button kettle handles locally (left/middle/right) or doesn't forward.
///
/// Forwarding these lets a 5-button mouse's Back / Forward reach a
/// mouse-tracking TUI (tmux/vim bindings, pagers). xterm encodes buttons 8–11
/// as `128 + (button - 8)`; winit's `Back` is XBUTTON1 (button 8 → 128) and
/// `Forward` is XBUTTON2 (button 9 → 129). These have no local UI meaning, so
/// they only do anything while mouse tracking is on.
pub(super) fn extra_mouse_sgr(button: MouseButton) -> Option<u8> {
    match button {
        MouseButton::Back => Some(MOUSE_BACK),
        MouseButton::Forward => Some(MOUSE_FORWARD),
        _ => None,
    }
}

/// The report code of xterm's button 8, the Back button.
pub(super) const MOUSE_BACK: u8 = 128;
/// The report code of xterm's button 9, the Forward button.
pub(super) const MOUSE_FORWARD: u8 = 129;

/// What a mouse event did on its way to a pane's terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MouseReport {
    /// A report went to the terminal.
    Written,
    /// Kettle kept the event from the terminal, and nothing else handles it.
    Swallowed,
    /// No report was due; Kettle handles the event itself.
    Declined,
}

impl MouseReport {
    /// Whether nothing else should handle the event.
    pub(super) fn consumed(self) -> bool {
        self != Self::Declined
    }
}

/// Whether a press calls for the Shift hint: a plain right-click the program
/// was actually sent. One Kettle kept from it (a search bar, a full input
/// queue) or handled itself (no mouse reporting, Shift held) did not reach
/// the program, so there is nothing to explain. With `putty-paste-style` on,
/// Shift+right-click pastes into the program instead of opening the menu, so
/// the hint's advice would be wrong and it stays down.
pub(super) fn right_click_hint_due(
    btn: u8,
    report: MouseReport,
    shift: bool,
    putty_paste_style: bool,
) -> bool {
    btn == 2 && report == MouseReport::Written && !shift && !putty_paste_style
}

/// Whether the program in a pane gets plain clicks: mouse reporting is on
/// and the pane takes input.
pub(super) fn pane_tracks_mouse(mode: kettle_core::TermMode, read_only: bool) -> bool {
    !read_only && input::mouse_tracking(mode).0 != input::MouseTracking::Off
}

/// Whether a plain click in this pane would go to its program.
pub(super) fn program_tracks_mouse(ws: &WindowState, pane_id: u64) -> bool {
    ws.mux.panes.get(&pane_id).is_some_and(|pane| {
        pane.term
            .term
            .lock()
            .is_ok_and(|term| pane_tracks_mouse(*term.mode(), pane.read_only))
    })
}

/// After a press `report_mouse` sent the focused pane `pane_id` (`press`:
/// its button and what became of it), tell the user, now and then, that
/// Shift keeps a click Kettle's: a plain right-click just went to the
/// program instead of opening the menu. Says whether the hint came up.
pub(super) fn raise_mouse_override_hint(
    ws: &mut WindowState,
    pane_id: u64,
    (btn, report): (u8, MouseReport),
    cfg: &Config,
    now: std::time::Instant,
) -> bool {
    if !right_click_hint_due(btn, report, ws.mods.shift_key(), cfg.putty_paste_style) {
        return false;
    }
    let Some(pane) = ws.mux.panes.get_mut(&pane_id) else {
        return false;
    };
    let raised =
        ws.mouse_override_hint
            .right_click_reported(pane_id, &mut pane.mouse_override_hinted, now);
    if raised {
        ws.accessibility_pending = true;
        if let Some(window) = &ws.window {
            window.request_redraw();
        }
    }
    raised
}

/// Where a mouse report lands in its pane.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum MouseAt {
    /// The pointer's cell in the pane's rect.
    Pointer(Rect),
    /// The drag or release of a held button whose press the pane's program
    /// got: the pointer's cell in its rect while it is on screen, else the
    /// cell it was last told of.
    Held {
        rect: Option<Rect>,
        cell: (usize, usize),
    },
}

/// Pure pointer → `(col, line, side)` math for a pane, shared by `px_to_point` so
/// the per-pane-titlebar inset is drift-tested.
///
/// The renderer and hit testing share [`kettle_render::pane_grid_origin`] (a top
/// titlebar moves row zero down; a bottom one leaves it at the pane padding), so
/// selection, link targeting, mouse reporting, and IME projection never drift a
/// row from the drawn grid. Col/line clamp to ≥ 0 so a click in the
/// chrome/padding doesn't underflow.
///
/// `side` is which half of the hit cell the pointer sits in, derived from the
/// sub-cell x offset: the left half is `Side::Left`, the right half (and the
/// exact midpoint) is `Side::Right`. This matches xterm / Alacritty / iTerm2 and
/// is exactly what alacritty's `Selection::to_range` (`range_simple`/`range_block`)
/// needs to decide whether each boundary cell is included. Without it a drag is
/// biased one cell wide. The side is computed from the SAME clamped non-negative
/// offset as `col`, so a pointer left of the content origin maps to
/// `(col 0, Side::Left)` and the first cell is included, never trimmed. NOTE:
/// only Simple/Block *drag* selections consume this side; word / line /
/// smart-select snap to token boundaries and ignore it (see `begin_selection` /
/// `apply_smart_selection`).
pub(super) fn px_to_cell(
    px: f32,
    py: f32,
    terminal: Rect,
    cell: (f32, f32),
    pad: (f32, f32),
) -> (usize, i32, kettle_core::Side) {
    let (cw, ch) = cell;
    let (ox, oy) = (terminal.0 + pad.0, terminal.1 + pad.1);
    // Derive BOTH col and side from the same non-negative offset so they agree at
    // the left clamp: a pointer in the left padding (offset < 0) maps to
    // (col 0, Side::Left) — the first cell is included, not trimmed. Computing the
    // side from the raw (negative) offset via `rem_euclid` would wrap it into the
    // cell's right half and wrongly drop column 0 from a drag.
    let offx = (px - ox).max(0.0);
    let col = (offx / cw).floor() as usize;
    let line = ((py - oy) / ch).floor().max(0.0) as i32;
    let side = if offx.rem_euclid(cw) < cw / 2.0 {
        kettle_core::Side::Left
    } else {
        kettle_core::Side::Right
    };
    (col, line, side)
}

/// The logical cell and side under a pointer at visual column `col`, side
/// `side`, of a row drawn with `map` (`None`: logical order).
pub(super) fn bidi_point(
    map: Option<&kettle_core::bidi::RowBidi>,
    col: usize,
    side: kettle_core::Side,
) -> (usize, kettle_core::Side) {
    match map {
        Some(map) if col < map.columns() => map.logical_point(col, side),
        _ => (col, side),
    }
}

/// Map a VIEWPORT-relative point (line 0 = top visible row, what `px_to_point`
/// returns) to the GRID-ABSOLUTE point that alacritty's `Selection` /
/// `selection_to_string` / `to_range` and `grid[..]` indexing expect, by
/// subtracting the focused pane's `display_offset` via alacritty's own
/// `viewport_to_point`. Without it, a selection or grid-row read taken while
/// scrolled into history addresses the active-screen row instead of the
/// scrolled-to row, so the copy returns wrong or empty text and the highlight
/// slips down by the scroll amount. The bug is invisible at the bottom, where
/// `display_offset == 0` makes viewport and absolute coincide. Pure
/// (drift-tested in `viewport_point_to_grid_applies_display_offset`).
pub(super) fn viewport_point_to_grid(
    viewport: kettle_core::Point,
    display_offset: usize,
) -> kettle_core::Point {
    let line = viewport.line.0.max(0) as usize;
    kettle_core::viewport_to_point(
        display_offset,
        kettle_core::Point::new(line, viewport.column),
    )
}

/// Grid-absolute `(top-left, bottom-right)` points spanning the whole buffer —
/// scrollback included — for keyboard "select to top/bottom" and "select all".
/// Alacritty's convention: the active screen is `Line(0)..Line(screen_lines)` and
/// history is *negative* down to `Line(-history_size)`, so the oldest line is
/// `Line(-(history_size))` col 0 and the last cell is `Line(screen_lines-1)` at the
/// final column. Pure so the boundary math is unit-testable without a GPU/Term.
pub(super) fn selection_buffer_bounds(
    history_size: usize,
    screen_lines: usize,
    columns: usize,
) -> (kettle_core::Point, kettle_core::Point) {
    let top = kettle_core::Point::new(
        kettle_core::Line(-(history_size as i32)),
        kettle_core::Column(0),
    );
    let bottom = kettle_core::Point::new(
        kettle_core::Line(screen_lines.saturating_sub(1) as i32),
        kettle_core::Column(columns.saturating_sub(1)),
    );
    (top, bottom)
}

/// Auto-scroll rate when a selection reaches or passes a pane's vertical edge.
/// A six-point inner drag zone keeps full-height panes scrollable even though
/// the pointer cannot move below their client area.
///
/// Speed scales with how far past the edge the cursor sits — a small
/// overshoot crawls (1 line/frame), a big one (40+ px) chases at 3 lines
/// per frame. Pure so the cadence is unit-tested without spinning up a
/// renderer or PTY.
pub(super) fn selection_autoscroll_lines(
    y: f32,
    rect_top: f32,
    rect_bottom: f32,
    scale_factor: f32,
    selection_dragged: bool,
) -> i32 {
    const EDGE_ZONE_PT: f32 = 6.0;

    let pane_height = rect_bottom - rect_top;
    if !selection_dragged || pane_height <= 0.0 {
        return 0;
    }
    let scale_factor = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let edge_zone = (EDGE_ZONE_PT * scale_factor).min(pane_height * 0.25);
    let (overshoot, direction) = if y < rect_top || y <= rect_top + edge_zone {
        ((rect_top - y).max(0.0), 1)
    } else if y > rect_bottom || y >= rect_bottom - edge_zone {
        ((y - rect_bottom).max(0.0), -1)
    } else {
        return 0;
    };
    // Magnitude → 1..=3 lines/frame ladder.
    let mag = if overshoot >= 40.0 {
        3
    } else if overshoot >= 10.0 {
        2
    } else {
        1
    };
    direction * mag
}

/// Whether pointer travel since the selection press is large enough to count
/// as a drag. Native backends may emit a cursor-moved event after mouse-down at
/// the same (or fractionally rounded) coordinate, so event arrival alone is
/// not evidence that the user dragged. The threshold is in logical points and
/// converted to physical pixels for the addressed window.
pub(super) fn selection_drag_motion_started(
    origin: Option<winit::dpi::PhysicalPosition<f64>>,
    cursor: winit::dpi::PhysicalPosition<f64>,
    scale_factor: f64,
) -> bool {
    const DRAG_START_PT: f64 = 2.0;

    let Some(origin) = origin else {
        return false;
    };
    if !(origin.x.is_finite()
        && origin.y.is_finite()
        && cursor.x.is_finite()
        && cursor.y.is_finite())
    {
        return false;
    }
    let scale_factor = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let threshold = DRAG_START_PT * scale_factor;
    let dx = cursor.x - origin.x;
    let dy = cursor.y - origin.y;
    dx * dx + dy * dy >= threshold * threshold
}

pub(super) fn note_selection_drag_motion(ws: &mut WindowState) {
    if ws.selection_dragged {
        return;
    }
    let scale_factor = ws
        .window
        .as_ref()
        .map_or(1.0, |window| window.scale_factor());
    ws.selection_dragged =
        selection_drag_motion_started(ws.selection_drag_origin, ws.cursor, scale_factor);
}

/// Which vertical edge an in-progress selection most likely crossed when the
/// backend reports `CursorLeft` without an out-of-client coordinate. Corners
/// resolve vertically on ties because horizontal selection overflow does not
/// scroll, while losing the vertical intent freezes the gesture entirely. A
/// window exit only latches after measured drag travel; otherwise a press on
/// the last client pixel plus sub-threshold outward jitter could scroll.
pub(super) fn selection_leave_edge(
    selection_dragged: bool,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
) -> i8 {
    if !selection_dragged || !(x.is_finite() && y.is_finite() && width > 0.0 && height > 0.0) {
        return 0;
    }
    let top = y.max(0.0);
    let bottom = (height - y).max(0.0);
    let left = x.max(0.0);
    let right = (width - x).max(0.0);
    if top <= bottom && top <= left && top <= right {
        1
    } else if bottom <= top && bottom <= left && bottom <= right {
        -1
    } else {
        0
    }
}

pub(super) fn arm_selection_gesture(ws: &mut WindowState, pane_id: u64, button: u8) {
    ws.selection_hint_plain = false;
    // A fresh grid gesture owns Copy, including Shift+right-click extension.
    if ws.search.open {
        ws.search.editor.clear_selection();
    }
    ws.selecting = true;
    ws.selecting_pane = Some(pane_id);
    ws.selection_autoscroll_edge = 0;
    ws.last_autoscroll_tick = None;
    ws.selection_dragged = false;
    ws.selection_drag_origin = Some(ws.cursor);
    ws.selection_button = Some(button);
}

pub(super) fn selection_release_matches(owner: Option<u8>, button: u8) -> bool {
    owner == Some(button)
}

pub(super) fn selection_copy_owner(selecting: bool, pane_id: Option<u64>) -> Option<u64> {
    if selecting { pane_id } else { None }
}

pub(super) fn clear_selection_gesture(ws: &mut WindowState) {
    // A single press installs an anchor in case it becomes a drag.
    // Once the gesture ends, retain only a selection that covers cells.
    if let Some(pane) = ws.selecting_pane.and_then(|id| ws.mux.panes.get(&id))
        && let Ok(mut term) = pane.term.term.lock()
        && term
            .selection
            .as_ref()
            .is_some_and(|selection| selection.to_range(&term).is_none())
    {
        term.selection = None;
    }
    ws.selection_hint_plain = false;
    ws.selecting = false;
    ws.selecting_pane = None;
    ws.selection_autoscroll_edge = 0;
    ws.last_autoscroll_tick = None;
    ws.selection_dragged = false;
    ws.selection_drag_origin = None;
    ws.selection_button = None;
}

/// Select the terminal pane addressed by a wheel event without mutating
/// keyboard focus. A pane under the pointer wins; chrome, gaps and coordinates
/// outside the client area fall back to the focused pane.
pub(super) fn wheel_target_at(
    layout: &[(u64, Rect)],
    focused: Option<u64>,
    x: f32,
    y: f32,
) -> Option<(u64, Rect)> {
    layout
        .iter()
        .copied()
        .find(|&(_, (rx, ry, rw, rh))| x >= rx && x < rx + rw && y >= ry && y < ry + rh)
        .or_else(|| {
            let focused = focused?;
            layout.iter().copied().find(|(pane, _)| *pane == focused)
        })
}

/// Map a click count + the Alt modifier to a selection type: double =
/// word, triple = line, single = a normal drag, and Alt+single =
/// rectangular/block selection (iTerm2/Alacritty/WezTerm parity).
pub(super) fn selection_kind(clicks: u8, alt: bool) -> kettle_core::SelectionType {
    use kettle_core::SelectionType::*;
    match clicks {
        2 => Semantic,
        3 => Lines,
        _ if alt => Block,
        _ => Simple,
    }
}

/// Pixel distance a held per-pane-titlebar press must move before it becomes a
/// pane drag rather than a click.
///
/// A flat constant, unlike [`tab_reorder_drag_threshold_px`], because the
/// competing gesture is different: a tab press competes with a reorder along a
/// strip whose height sets the natural scale, while a titlebar press competes
/// with "click again to rename". Renaming is the destructive-to-undo one, so the
/// slop is generous enough that ordinary hand jitter during a double click never
/// picks the pane up.
const PANE_DRAG_THRESHOLD_PX: f32 = 12.0;

pub(super) fn update_pane_drag(ws: &mut WindowState, area: Rect) -> bool {
    if ws.pane_drag.is_none() {
        return false;
    }
    let (cx, cy) = (ws.cursor.x as f32, ws.cursor.y as f32);
    let (ox, oy) = ws.pane_drag.as_ref().map(|d| d.origin).unwrap_or((cx, cy));
    let (dx, dy) = (cx - ox, cy - oy);
    let live = ws.pane_drag.as_ref().is_some_and(|d| d.live)
        || (dx * dx + dy * dy).sqrt() > PANE_DRAG_THRESHOLD_PX;
    let moving = ws.pane_drag.as_ref().map(|d| d.pane);
    // Computed before the &mut borrow below: `pane_rect_at`
    // needs `&ws.mux` and the write needs `&mut ws.pane_drag`.
    let target = if live {
        ws.mux.pane_rect_at(area, cx, cy).and_then(|(id, rect)| {
            // A pane cannot be dropped onto itself: the tree
            // half refuses it, so offering the hint would
            // promise a move that never happens.
            (Some(id) != moving)
                .then(|| {
                    crate::mux::pane_drop_zone(rect, cx, cy)
                        .map(|(dir, before)| (id, rect, dir, before))
                })
                .flatten()
        })
    } else {
        None
    };
    if let Some(drag) = ws.pane_drag.as_mut() {
        let changed = drag.live != live
            || drag.target.map(|t| t.0) != target.map(|t| t.0)
            || drag.target.map(|t| (t.2, t.3)) != target.map(|t| (t.2, t.3));
        drag.live = live;
        drag.target = target;
        return changed;
    }
    false
}

pub(super) fn arm_pane_drag(ws: &mut WindowState, pane: u64) {
    let rename_on_click = ws.mux.active_focus() == Some(pane);
    ws.mux.focus_pane(pane);
    ws.pane_drag = Some(PaneDrag {
        pane,
        origin: (ws.cursor.x as f32, ws.cursor.y as f32),
        live: false,
        rename_on_click,
        target: None,
    });
}

/// What a press on a pane's titlebar does, by button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PaneTitlebarPress {
    /// The primary button: focus the pane and arm a drag that moves it.
    Drag,
    /// The secondary button: focus the pane and open Kettle's menu for it.
    Menu,
    /// Any other button: focus the pane, and nothing more.
    Focus,
}

pub(super) fn pane_titlebar_press(button: u8) -> PaneTitlebarPress {
    match button {
        0 => PaneTitlebarPress::Drag,
        2 => PaneTitlebarPress::Menu,
        _ => PaneTitlebarPress::Focus,
    }
}

/// The pointer's shape for a pane's titlebar: the closed hand while a press
/// there drags a pane, and the arrow over a titlebar, which is chrome, not
/// text to select.
pub(super) fn pane_titlebar_cursor_icon(
    over_titlebar: bool,
    drag_live: bool,
) -> Option<CursorIcon> {
    if drag_live {
        Some(CursorIcon::Grabbing)
    } else if over_titlebar {
        Some(CursorIcon::Default)
    } else {
        None
    }
}

/// How soon a second primary press must follow the first to double-click
/// Kettle's own chrome, a tab or a split divider: the interval the
/// terminal's multi-click and the GNOME header's double-click use.
pub(super) const CHROME_DOUBLE_CLICK: std::time::Duration = std::time::Duration::from_millis(400);

pub(crate) struct DividerClick {
    pub(super) time: std::time::Instant,
    pub(super) tab: usize,
    pub(super) path: Vec<bool>,
    pub(super) position: (f32, f32),
}

pub(super) fn divider_double_click(
    previous: Option<&DividerClick>,
    now: std::time::Instant,
    tab: usize,
    path: &[bool],
    position: (f32, f32),
    tolerance: f32,
) -> bool {
    previous.is_some_and(|previous| {
        previous.tab == tab
            && previous.path == path
            && titlebar_double_click(
                Some((previous.time, previous.position.0, previous.position.1)),
                now,
                position,
                CHROME_DOUBLE_CLICK,
                tolerance,
            )
    })
}

/// Whether a primary press on the body of tab `idx` at `at`, at `now`, is the
/// second of a double-click on that tab: `previous` is the last tab-body
/// press (`WindowState::tab_click`), at most `tolerance` away on each axis.
pub(super) fn tab_double_click(
    previous: Option<(std::time::Instant, usize, f32, f32)>,
    now: std::time::Instant,
    idx: usize,
    at: (f32, f32),
    tolerance: f32,
) -> bool {
    previous.is_some_and(|(t, prev, x, y)| {
        prev == idx
            && titlebar_double_click(Some((t, x, y)), now, at, CHROME_DOUBLE_CLICK, tolerance)
    })
}

/// Returns whether this press equalized the split and needs to save the layout.
pub(super) fn begin_split_divider(
    ws: &mut WindowState,
    drag: SplitDrag,
    now: std::time::Instant,
    tolerance: f32,
) -> bool {
    let tab = ws.mux.active;
    let position = (ws.cursor.x as f32, ws.cursor.y as f32);
    if divider_double_click(
        ws.divider_click.take().as_ref(),
        now,
        tab,
        &drag.path,
        position,
        tolerance,
    ) {
        ws.dragging_split = None;
        return ws.mux.equalize_split(tab, &drag.path);
    }
    ws.divider_click = Some(DividerClick {
        time: now,
        tab,
        path: drag.path.clone(),
        position,
    });
    ws.dragging_split = Some(drag);
    false
}

pub(super) fn move_split_divider(ws: &mut WindowState, area: Rect) -> Option<Dir> {
    let drag = ws.dragging_split.as_ref()?;
    let tab = ws.mux.active;
    let seams = ws.mux.split_seams(tab, area);
    let Some(seam) = seams.iter().find(|seam| seam.path == drag.path) else {
        ws.dragging_split = None;
        return None;
    };
    let ratio =
        crate::mux::ratio_from_pos(seam.rect, drag.dir, ws.cursor.x as f32, ws.cursor.y as f32);
    let (x, y, w, h) = seam.rect;
    let (start, extent) = match drag.dir {
        Dir::Horizontal => (x, w),
        Dir::Vertical => (y, h),
    };
    if start + crate::mux::split_extent_px(extent, ratio) != seam.pos {
        ws.divider_click = None;
    }
    ws.mux.set_split_ratio(tab, &drag.path, ratio);
    Some(drag.dir)
}

pub(super) fn finish_pane_drag(ws: &mut WindowState) -> Option<(bool, bool)> {
    let drag = ws.pane_drag.take()?;
    let moved = drag.live
        && drag.target.is_some_and(|(target, _, dir, before)| {
            ws.mux.move_pane_beside(drag.pane, target, dir, before)
        });
    Some((moved, !drag.live && drag.rename_on_click))
}

/// Should an open modal swallow a pointer event (mouse press / wheel)
/// instead of letting it fall through to the tab bar, pane focus, or
/// mouse-tracking *behind* the dialog? Otherwise a click could switch tabs or
/// focus a pane, and a wheel could zoom the font or scroll the pane, while a
/// dialog that seems to capture input sits on top. True whenever
/// `any_modal_open` is set, *except* for a lone context menu, which owns its
/// own click/scroll paths and is re-opened (relocated) by a right-click, so
/// gating it here would break that.
pub(super) fn modal_swallows_pointer(any_modal_open: bool, context_menu_open: bool) -> bool {
    any_modal_open && !context_menu_open
}

impl App {
    /// Hide the OS mouse cursor; idempotent. Called when the user starts
    /// typing if `mouse-hide-while-typing` is on. The cursor reappears on
    /// the next mouse move or window-enter event.
    pub(super) fn hide_mouse_cursor(&mut self, ws: &mut WindowState) {
        if ws.mouse_hidden || !self.cfg.mouse_hide_while_typing {
            return;
        }
        if let Some(w) = &ws.window {
            w.set_cursor_visible(false);
            ws.mouse_hidden = true;
        }
    }

    /// Show the OS mouse cursor; idempotent. Called whenever the mouse
    /// moves or re-enters the window.
    pub(super) fn show_mouse_cursor(&mut self, ws: &mut WindowState) {
        if !ws.mouse_hidden {
            return;
        }
        if let Some(w) = &ws.window {
            w.set_cursor_visible(true);
            ws.mouse_hidden = false;
        }
    }

    /// The resize cursor for a split of the given
    /// orientation. A Horizontal split places panes side-by-side (a vertical
    /// divider you drag left/right → column resize); a Vertical split stacks
    /// them (a horizontal divider you drag up/down → row resize).
    fn resize_cursor_for(dir: Dir) -> CursorIcon {
        match dir {
            Dir::Horizontal => CursorIcon::ColResize,
            Dir::Vertical => CursorIcon::RowResize,
        }
    }

    /// A SplitDrag for the divider seam under content-area pixel
    /// `(px, py)`, or None. Used to start a drag-to-resize on left-press.
    fn split_drag_at(&self, ws: &WindowState, area: Rect, px: f32, py: f32) -> Option<SplitDrag> {
        let seams = ws.mux.split_seams(ws.mux.active, area);
        let i = crate::mux::seam_at(&seams, px, py, SPLIT_SEAM_TOL)?;
        let s = &seams[i];
        Some(SplitDrag {
            path: s.path.clone(),
            dir: s.dir,
        })
    }

    pub(super) fn press_split_divider(&mut self, ws: &mut WindowState, button: u8) -> bool {
        if button != 0 || self.pointer_modal_open(ws) {
            return false;
        }
        let Some(drag) =
            self.split_drag_at(ws, self.area(ws), ws.cursor.x as f32, ws.cursor.y as f32)
        else {
            return false;
        };
        let scale = ws
            .window
            .as_ref()
            .map_or(ws.startup_scale, |w| w.scale_factor() as f32);
        if begin_split_divider(ws, drag, std::time::Instant::now(), 4.0 * scale) {
            self.resize_all(ws);
            self.save_session(ws);
        }
        if let Some(window) = &ws.window {
            if let Some(drag) = &ws.dragging_split {
                window.set_cursor(Self::resize_cursor_for(drag.dir));
            }
            window.request_redraw();
        }
        true
    }

    pub(super) fn drag_split_divider(&mut self, ws: &mut WindowState) -> bool {
        if ws.dragging_split.is_none() {
            return false;
        }
        let area = self.area(ws);
        if let Some(dir) = move_split_divider(ws, area) {
            // Applying the ratio alone leaves each pane's PTY grid at its old size.
            self.resize_all(ws);
            if let Some(w) = &ws.window {
                w.set_cursor(Self::resize_cursor_for(dir));
                w.request_redraw();
            }
        }
        true
    }

    /// The resize cursor to show while merely HOVERING a divider
    /// seam (no drag yet), or None when the cursor isn't over one. Suppressed
    /// while a modal owns the pointer. Cheap in the common single-pane case —
    /// `split_seams` returns empty when the tab root is a lone leaf.
    fn split_seam_hover_icon(&self, ws: &WindowState) -> Option<CursorIcon> {
        if self.any_modal_open(ws) {
            return None;
        }
        let area = self.area(ws);
        let seams = ws.mux.split_seams(ws.mux.active, area);
        let i = crate::mux::seam_at(
            &seams,
            ws.cursor.x as f32,
            ws.cursor.y as f32,
            SPLIT_SEAM_TOL,
        )?;
        Some(Self::resize_cursor_for(seams[i].dir))
    }

    /// Whether the pointer is dragging a scrollbar, or is on one a primary
    /// press would grab: the pane under it has history to scroll, and its
    /// program does not take the press first (`scrollbar_grabs_press`).
    fn scrollbar_takes_pointer(&self, ws: &WindowState) -> bool {
        if ws.scrollbar_drag_offset.is_some() {
            return true;
        }
        let area = self.area(ws);
        let Some(pane) = self.scrollbar_pane_at(ws, area, ws.cursor.x as f32, ws.cursor.y as f32)
        else {
            return false;
        };
        let Some(p) = ws.mux.panes.get(&pane) else {
            return false;
        };
        let Ok(term) = p.term.term.lock() else {
            return false;
        };
        let (track, _) = input::mouse_tracking(*term.mode());
        scrollbar_grabs_press(
            term.grid().history_size(),
            track,
            ws.mods.shift_key(),
            p.read_only,
        )
    }

    /// The I-beam over a modal's text field: the palette's, a picker's, title
    /// edit's or a Settings value's, wherever a press places its caret, and
    /// open Settings' search box, which a press focuses. The find bar's
    /// editor has its own (`search_hover`).
    fn modal_text_hover_icon(&self, ws: &WindowState) -> Option<CursorIcon> {
        let (x, y) = (ws.cursor.x as f32, ws.cursor.y as f32);
        let field = self
            .modal_text_press_rect(ws)
            .is_some_and(|rect| rect_contains(rect, x, y));
        // Only Settings itself takes the press: not a dialog or a menu over
        // it, and not while it edits a value or captures a key.
        let search = matches!(
            top_modal(ws),
            Some(KeyModal::Settings | KeyModal::SettingsSearch)
        ) && self.settings_pointer_hit(ws, (x, y))
            == Some(kettle_render::SettingsHit::Search);
        (field || search).then_some(CursorIcon::Text)
    }

    /// What of open Settings is at `(x, y)`, as `settings_mouse` finds it.
    fn settings_pointer_hit(
        &self,
        ws: &WindowState,
        (x, y): (f32, f32),
    ) -> Option<kettle_render::SettingsHit> {
        let set = self.settings_overlay_projection(ws)?;
        let surface = ws.renderer.as_ref().map_or((800.0, 600.0), |r| {
            let (w, h) = r.surface_size();
            (w as f32, h as f32)
        });
        let layout = kettle_render::settings_layout(
            &set,
            (self.menu_cell(ws).0, self.overlay_text_line_height(ws)),
            surface,
            self.overlay_text_cell_width(ws),
            ws.window
                .as_ref()
                .map_or(1.0, |window| window.scale_factor() as f32),
        );
        Some(layout.pointer_hit((x, y), None))
    }

    /// Set the OS mouse-cursor icon, deduped against the last value pushed
    /// to the window. Called on CursorMoved (position changes the
    /// hit-test) and on ModifiersChanged (the modifier state gates the
    /// click-to-open affordance). The icon, and the hover state these hit
    /// tests set, are the physical pointer's: every hit test reads where it
    /// is, not where a control client last moved the cursor, and with the
    /// pointer outside the window there is nothing to set.
    pub(super) fn sync_cursor_icon(&mut self, ws: &mut WindowState) {
        let Some(pointer) = ws.native_pointer else {
            return;
        };
        let control = std::mem::replace(&mut ws.cursor, pointer);
        let media_receipt_hovered = self.media_paste_receipt_hovered(ws);
        self.sync_cursor_icon_with_media_receipt_hover(ws, media_receipt_hovered);
        ws.cursor = control;
    }

    /// CursorMoved already computed the receipt hit test to update its hover
    /// timer. Reuse that answer instead of building a second full overlay for
    /// the same physical event.
    pub(super) fn sync_cursor_icon_with_media_receipt_hover(
        &mut self,
        ws: &mut WindowState,
        media_receipt_action_hovered: bool,
    ) {
        // Browser / iTerm2 / Ghostty convention: the OS cursor turns into
        // a "pointing hand" while the user holds the same modifier that
        // would open a URL on click (Ctrl on Linux/Windows, Cmd on
        // macOS — winit's `super_key` maps Cmd; with `link-single-click`
        // none is needed) and the pointer sits on a clickable link
        // (`link_click_opens`). Otherwise show the standard text-I-beam, the
        // affordance every modern terminal uses for "this surface accepts
        // mouse selection."
        //
        // Chrome surfaces (tab bar, open modal overlays) override that —
        // they're clickable, not selectable, so the I-beam there is
        // visually misleading. `chrome_cursor_icon` is the pure decision.
        //
        // Tab close-buttons (`✕`) override the chrome `Default` with
        // `Pointer` so the trailing glyph reads as a clickable
        // affordance rather than a character in the title. Recomputed
        // here every cursor-move so the chip-hover state in the
        // renderer stays in sync (the renderer reads
        // `tabbar.hovered_close_idx`, which we pass through in
        // `tab_bar()`).
        let bar = self.tab_bar(ws);
        let (new_tab_hover, hover_changed) = hover_tab_bar(ws, &bar);
        self.sync_lane_control_hover(ws);
        self.sync_toast_control_hover(ws);
        self.sync_tooltip(ws, &bar);
        let (cursor_x, cursor_y) = (ws.cursor.x as f32, ws.cursor.y as f32);
        // A modal owns the pointer: chrome under it takes no press, so it
        // shows no hover either (`chrome_pointer`).
        let modal = self.pointer_modal_open(ws);
        let control_hover = window_control_at(&bar, cursor_x, cursor_y).filter(|_| !modal);
        if control_hover != ws.hovered_window_control {
            ws.hovered_window_control = control_hover;
            if let Some(window) = &ws.window {
                window.request_redraw();
            }
        }

        if hover_changed && let Some(window) = &ws.window {
            window.request_redraw();
        }
        let close_hover = tab_close_hover_icon(ws.hovered_close_idx.is_some());
        let new_tab_hover_icon = (new_tab_hover.is_some() || ws.hovered_scroll_arrow.is_some())
            .then_some(CursorIcon::Pointer);
        let confirm_hover = if self.confirm_button_hovered(ws) {
            Some(CursorIcon::Pointer)
        } else {
            None
        };
        let modal_text_hover = self.modal_text_hover_icon(ws);
        let search_hover = self.search_geometry(ws).and_then(|geometry| {
            let (x, y) = (ws.cursor.x as f32, ws.cursor.y as f32);
            geometry
                .hit_test(x, y)
                .map(|control| {
                    if control == kettle_render::SearchControl::Editor {
                        CursorIcon::Text
                    } else {
                        CursorIcon::Pointer
                    }
                })
                .or_else(|| rect_contains(geometry.rect, x, y).then_some(CursorIcon::Default))
        });
        let media_receipt_hover = media_receipt_action_hovered.then_some(CursorIcon::Pointer);
        let settings_hover_icon = if ws.settings_scrollbar_drag.is_some() {
            Some(CursorIcon::Grabbing)
        } else {
            self.settings_overlay_projection(ws)
                .and_then(|set| self.settings_hover(ws, &set))
                .map(|_| CursorIcon::Pointer)
        };
        let picker_scrollbar_hover = (ws.context_menu.is_none()
            && ws.native_pointer.is_some()
            && (ws.palette_input.is_some()
                || ws.theme_picker_input.is_some()
                || ws.layout_picker_input.is_some()
                || ws.ssh_input.is_some()))
        .then(|| {
            let menu = self.picker_menu(ws)?;
            let scale = ws
                .window
                .as_ref()
                .map_or(ws.startup_scale, |w| w.scale_factor() as f32);
            let sb = kettle_render::picker_scrollbar_geometry(&menu, self.menu_cell(ws), scale)?;
            Some(rect_contains(sb.hit_track, cursor_x, cursor_y))
        })
        .flatten()
        .unwrap_or(false);
        if picker_scrollbar_hover != ws.picker_scrollbar_hover {
            ws.picker_scrollbar_hover = picker_scrollbar_hover;
            if let Some(window) = &ws.window {
                window.request_redraw();
            }
        }
        let picker_scrollbar_icon = if ws.picker_scrollbar_drag.is_some() {
            Some(CursorIcon::Grabbing)
        } else if picker_scrollbar_hover {
            Some(CursorIcon::Pointer)
        } else {
            None
        };
        let hovered_split_seam = if self.any_modal_open(ws) || ws.dragging_split.is_some() {
            None
        } else {
            let area = self.area(ws);
            let seams = ws.mux.split_seams(ws.mux.active, area);
            crate::mux::seam_at(&seams, cursor_x, cursor_y, SPLIT_SEAM_TOL)
                .map(|i| seams[i].path.clone())
        };
        if hovered_split_seam != ws.hovered_split_seam {
            ws.hovered_split_seam = hovered_split_seam;
            if let Some(window) = &ws.window {
                window.request_redraw();
            }
        }
        let theme_footer_hover_icon = (ws.theme_picker_input.is_some()
            && ws.context_menu.is_none()
            && ws.native_pointer.is_some())
        .then(|| {
            let menu = self.picker_menu(ws)?;
            super::pickers::theme_footer_hover(&menu, &self.ui_text, self.menu_cell(ws), ws.cursor)
                .map(|_| CursorIcon::Pointer)
        })
        .flatten();
        // A settled card under the pointer takes a click: the pointing hand.
        let card_hover = self.note_card_hover(ws).then_some(CursorIcon::Pointer);
        let chrome =
            chrome_cursor_icon(self.cursor_in_chrome_band(ws), self.pointer_modal_open(ws));
        // A live tab-drag owns the cursor, FIRST in the chain. Mid-drag the
        // pointer can briefly cross another tab's ✕ hit-zone or a split seam,
        // and without the priority the icon would flicker Pointer/resize while
        // the user is holding a tab. Restore is automatic because `want` is
        // recomputed from live state on every cursor move, so the next event
        // after the FSM returns to `Idle` falls through to the rules below.
        // A pane carried by its titlebar holds the cursor the same way.
        let drag_icon = tab_drag_cursor_icon(&ws.detach_drag).or(pane_titlebar_cursor_icon(
            false,
            ws.pane_drag.as_ref().is_some_and(|drag| drag.live),
        ));
        // A split divider under the cursor shows the resize cursor
        // (after chrome/close-button, before the link-pointer / I-beam default).
        let toast_hover = self
            .persistent_notices(ws)
            .into_iter()
            .rev()
            .map(|(_, toast)| (toast, false))
            .chain(
                self.notification_toast_projection(ws)
                    .map(|view| (view.overlay, true)),
            )
            .chain(self.update_toast_projection(ws).map(|toast| (toast, false)))
            .filter(|_| !modal)
            .find_map(|(toast, body_acts)| {
                let (x, y) = (ws.cursor.x as f32, ws.cursor.y as f32);
                toast
                    .control_geometry()
                    .hit_test(x, y)
                    .map(|hit| match hit {
                        kettle_render::UpdateToastHit::Details
                        | kettle_render::UpdateToastHit::Close => CursorIcon::Pointer,
                        kettle_render::UpdateToastHit::Body if body_acts => CursorIcon::Pointer,
                        kettle_render::UpdateToastHit::Body => CursorIcon::Default,
                    })
            });
        let outer_resize = self.linux_resize_at(ws, cursor_x, cursor_y);
        let above_pill = outer_resize
            .map(linux_resize_cursor)
            .or(control_hover.map(|_| CursorIcon::Pointer))
            .or(drag_icon)
            .or(toast_hover)
            .or(close_hover)
            .or(new_tab_hover_icon)
            .or(confirm_hover)
            .or(modal_text_hover)
            .or(search_hover)
            .or(media_receipt_hover)
            .or(settings_hover_icon)
            .or(picker_scrollbar_icon)
            .or(theme_footer_hover_icon);
        // The jump button under the pointer, where a press would reach it:
        // it takes the hand and paints its hover fill, repainted only as the
        // pointer enters or leaves it. Whatever covers it here also takes
        // the press, so neither is left to the order of this chain.
        let pill_hover = self.scrollback_pill_target(ws, cursor_x, cursor_y);
        if pill_hover != ws.scrollback_pill_hover {
            ws.scrollback_pill_hover = pill_hover;
            if let Some(window) = &ws.window {
                window.request_redraw();
            }
        }
        let want = above_pill
            .or(pill_hover.map(|_| CursorIcon::Pointer))
            .or(chrome)
            // A card takes a press before a split seam does, so its hand
            // wins where the two overlap.
            .or(card_hover)
            // A lane takes every press over it.
            .or_else(|| self.lane_cursor_icon(ws))
            // A pane's titlebar takes a press before a divider does.
            .or_else(|| {
                pane_titlebar_cursor_icon(
                    self.pane_at_titlebar_click(ws, cursor_x, cursor_y)
                        .is_some(),
                    false,
                )
            })
            .or_else(|| self.split_seam_hover_icon(ws))
            .unwrap_or_else(|| {
                // The hand promises a click opens the link: only with the
                // open modifier held, or `link-single-click` on.
                let want_pointer = self.hovered_link_at_cursor(ws).is_some()
                    && link_click_opens(self.cfg.link_single_click, ws.mods);
                if want_pointer {
                    CursorIcon::Pointer
                } else if self.scrollbar_takes_pointer(ws) {
                    // A scrollbar is a control, not text: the arrow, as
                    // over the chrome.
                    CursorIcon::Default
                } else {
                    CursorIcon::Text
                }
            });
        let want = if outer_resize.is_none()
            && ws.preview_overlay.is_some()
            && !self.non_search_modal_open(ws)
        {
            self.lane_cursor_icon(ws).unwrap_or(CursorIcon::Default)
        } else {
            want
        };
        if ws.last_cursor_icon != Some(want)
            && let Some(w) = &ws.window
        {
            w.set_cursor(want);
            ws.last_cursor_icon = Some(want);
        }
    }

    /// Content area for panes (excludes the tab bar, status bar, and
    /// passive update banner), in physical pixels.
    /// Terminator parity: hit-test for a click in any pane's per-pane titlebar region.
    /// Returns the pane id whose titlebar was clicked, or None if
    /// the click fell outside titlebar regions. Honors the
    /// `cfg.show_titlebar` gate + the `cfg.title_at_bottom` flip.
    /// Used by the click handler to dispatch EditPaneTitle on the
    /// clicked pane.
    fn pane_at_titlebar_click(&self, ws: &WindowState, px: f32, py: f32) -> Option<u64> {
        pane_titlebar_at(&ws.mux, self.area(ws), self.layout_style(ws), px, py)
    }

    /// `(row, col)` of the mouse within `rect`.
    ///
    /// Clamped to the focused pane's live grid: a click in the right/bottom
    /// padding (the rect rounds up past an exact cell multiple) must report the
    /// LAST cell, never one past the edge. A mouse-tracking app that sees
    /// `col == cols` or `row == rows` mis-renders — xterm
    /// itself clamps the reported coordinate to the window.
    fn cursor_cell_in_rect(&self, ws: &WindowState, rect: Rect) -> (usize, usize) {
        self.point_cell_in_rect(ws, rect, (ws.cursor.x as f32, ws.cursor.y as f32))
    }

    /// `cursor_cell_in_rect` for the point `(x, y)` rather than the pointer.
    fn point_cell_in_rect(
        &self,
        ws: &WindowState,
        rect: Rect,
        (x, y): (f32, f32),
    ) -> (usize, usize) {
        // Mouse-tracking reports a cell, not a selection boundary — the sub-cell
        // side is irrelevant here, so discard it.
        let (p, _) = self.px_to_point(ws, rect, x, y);
        let (row, col) = (p.line.0.max(0) as usize, p.column.0);
        // Clamp to the terminal's grid, the size `resize_all` gave the pane's
        // PTY.
        let (cols, rows) = self.grid_of(ws, rect);
        (
            row.min(rows.saturating_sub(1)),
            col.min(cols.saturating_sub(1)),
        )
    }

    /// `(row, col)` of the mouse within the focused pane, if any.
    fn cursor_cell(&self, ws: &WindowState) -> Option<(usize, usize)> {
        let rect = self.focused_terminal(ws, self.area(ws))?;
        Some(self.cursor_cell_in_rect(ws, rect))
    }

    pub(super) fn hovered_link_at_cursor<'a>(
        &self,
        ws: &'a WindowState,
    ) -> Option<&'a kettle_core::Link> {
        if self.pointer_modal_open(ws) {
            return None;
        }
        link_under_native_pointer(
            ws,
            self.focused_terminal(ws, self.area(ws))?,
            Self::cell_size(ws).unwrap_or((8.0, 16.0)),
            (self.cfg.padding_x, self.cfg.padding_y),
        )
    }

    pub(super) fn link_at_cursor<'a>(&self, ws: &'a WindowState) -> Option<&'a kettle_core::Link> {
        let rect = self.focused_terminal(ws, self.area(ws))?;
        if !rect_contains(rect, ws.cursor.x as f32, ws.cursor.y as f32) {
            return None;
        }
        let (row, col) = self.cursor_cell_in_rect(ws, rect);
        cached_link_at_cell(ws, row, col)
    }

    /// The link at `(x, y)` in the focused pane, as `link_at_cursor` finds
    /// the one under the pointer: the context menu asks about the point it
    /// opens over, which for a menu opened from the keyboard is the text
    /// cursor and not the pointer.
    pub(super) fn link_at_point<'a>(
        &self,
        ws: &'a WindowState,
        (x, y): (f32, f32),
    ) -> Option<&'a kettle_core::Link> {
        let rect = self.focused_terminal(ws, self.area(ws))?;
        if !rect_contains(rect, x, y) {
            return None;
        }
        let (row, col) = self.point_cell_in_rect(ws, rect, (x, y));
        cached_link_at_cell(ws, row, col)
    }

    pub(super) fn pane_mode(
        &self,
        ws: &WindowState,
        pane_id: u64,
    ) -> Option<kettle_core::TermMode> {
        ws.mux
            .panes
            .get(&pane_id)
            .and_then(|p| p.term.term.lock().ok().map(|t| *t.mode()))
    }
}

impl App {
    /// `pane`'s jump-to-bottom button as the renderer paints it this frame:
    /// the same count, the same key hint from the live bindings, the same
    /// rect.
    pub(super) fn scrollback_pill_for(
        &self,
        ws: &WindowState,
        pane_id: u64,
        terminal: Rect,
    ) -> Option<kettle_render::ScrollbackPill> {
        let pane = ws.mux.panes.get(&pane_id)?;
        let offset = pane.term.term.lock().ok()?.grid().display_offset();
        if offset == 0 {
            return None;
        }
        kettle_render::scrollback_pill(
            terminal,
            offset,
            ws.window
                .as_ref()
                .map_or(1.0, |window| window.scale_factor() as f32),
            (
                self.overlay_text_cell_width(ws),
                self.overlay_text_line_height(ws),
            ),
            self.cfg.scrollbar_width,
            kettle_render::scrollback_pill_hint(&self.cfg.keybinds).as_deref(),
            &self.ui_text,
        )
    }

    /// `pane`'s "Start of kept history" label as the renderer paints it.
    pub(super) fn kept_history_label_for(
        &self,
        ws: &WindowState,
        pane_id: u64,
        terminal: Rect,
    ) -> Option<kettle_render::KeptHistoryLabel> {
        let pane = ws.mux.panes.get(&pane_id)?;
        let view = kettle_render::HistoryView::of(&*pane.term.term.lock().ok()?);
        kettle_render::kept_history_label(
            terminal,
            view,
            ws.window
                .as_ref()
                .map_or(1.0, |window| window.scale_factor() as f32),
            (
                self.overlay_text_cell_width(ws),
                self.overlay_text_line_height(ws),
            ),
            self.cfg.scrollbar_width,
            &self.ui_text,
        )
    }

    pub(super) fn return_pane_to_live(ws: &mut WindowState, pane_id: u64) {
        if let Some(pane) = ws.mux.panes.get(&pane_id)
            && let Ok(mut term) = pane.term.term.lock()
        {
            term.scroll_display(kettle_core::Scroll::Bottom);
        }
        ws.accessibility_pending = true;
        if let Some(window) = &ws.window {
            window.request_redraw();
        }
    }

    fn scrollback_pill_at(&self, ws: &WindowState, px: f32, py: f32) -> Option<u64> {
        scrollback_pill_hit(
            self.pane_layout(ws, self.area(ws))
                .into_iter()
                .filter_map(|(pane, partition)| {
                    Some((
                        pane,
                        self.scrollback_pill_for(ws, pane, partition.terminal)?,
                    ))
                }),
            (px, py),
        )
    }

    /// The pane whose jump button a press at `(px, py)` reaches: the one
    /// rule the hover fill, the pointer cursor, the press and its release
    /// share, through [`scrollback_pill_reach`].
    pub(super) fn scrollback_pill_target(&self, ws: &WindowState, px: f32, py: f32) -> Option<u64> {
        let hit = self.scrollback_pill_at(ws, px, py)?;
        scrollback_pill_reach(
            Some(hit),
            &self.scrollback_pill_covers(ws, px, py),
            (px, py),
        )
    }

    /// What lies over the panes at `(px, py)` and takes a press before a jump
    /// button there would: whatever the press path in `window_events.rs` and
    /// `ctl.rs` hands the press to first.
    fn scrollback_pill_covers(&self, ws: &WindowState, px: f32, py: f32) -> PillCovers {
        let blocked = self.pointer_modal_open(ws)
            || ws.context_menu.is_some()
            || ws.preview_overlay.is_some()
            || !matches!(ws.detach_drag, crate::detach::DragState::Idle)
            || self.linux_resize_at(ws, px, py).is_some();
        if blocked {
            return PillCovers {
                blocked,
                ..PillCovers::default()
            };
        }
        let toasts = self
            .persistent_notices(ws)
            .into_iter()
            .map(|(_, toast)| toast.geometry)
            .chain(
                self.notification_toast_projection(ws)
                    .map(|view| view.overlay.geometry),
            )
            .chain(self.update_toast_projection(ws).map(|toast| toast.geometry))
            .collect();
        let completion = self
            .completion_overlay_projection(ws, terminal_surface_available(ws))
            .map(|completion| (completion, self.menu_cell(ws)));
        let receipt = self
            .media_paste_receipt_projection(ws)
            .and_then(|(receipt, completion)| {
                self.media_paste_receipt_placement(ws, receipt, completion)
                    .geometry()
            });
        PillCovers {
            blocked,
            toasts,
            search: self.search_geometry(ws).map(|geometry| geometry.rect),
            completion,
            receipt,
        }
    }

    /// Take a press on a jump button, before focus, links, selection and
    /// mouse reporting. A primary press arms the button; it acts on release,
    /// as a native button does, so its pressed state shows and a release
    /// anywhere else cancels it.
    pub(super) fn press_scrollback_pill(
        &self,
        ws: &mut WindowState,
        px: f32,
        py: f32,
        button: u8,
    ) -> bool {
        let reached = self.scrollback_pill_target(ws, px, py);
        Self::press_reached_scrollback_pill(ws, reached, button)
    }

    /// End a press a jump button took. Released over the same button, it
    /// returns that pane to live output; anywhere else it is dropped. Either
    /// way the terminal saw neither the press nor the release.
    pub(super) fn release_scrollback_pill(
        &self,
        ws: &mut WindowState,
        px: f32,
        py: f32,
        button: u8,
    ) -> bool {
        if button != 0 || ws.scrollback_pill_press.is_none() {
            return false;
        }
        let reached = self.scrollback_pill_target(ws, px, py);
        Self::release_reached_scrollback_pill(ws, reached, button)
    }
}

pub(super) fn scrollback_pill_hit(
    pills: impl IntoIterator<Item = (u64, kettle_render::ScrollbackPill)>,
    point: (f32, f32),
) -> Option<u64> {
    pills
        .into_iter()
        .find_map(|(pane, pill)| rect_contains(pill.rect, point.0, point.1).then_some(pane))
}

/// What is drawn over the panes, or holds the pointer, and so takes a press
/// before a jump button under it.
#[derive(Default)]
pub(super) struct PillCovers {
    /// A dialog, menu or the media viewer has the pointer, a tab is being
    /// dragged, or the point is on the window's resize edge.
    pub(super) blocked: bool,
    /// Persistent notices, the notification toast and the update toast.
    pub(super) toasts: Vec<kettle_render::UpdateToastGeometry>,
    /// The search bar, while Find is open.
    pub(super) search: Option<Rect>,
    /// The completion list and the cell it is laid out in.
    pub(super) completion: Option<(kettle_render::CompletionOverlay, (f32, f32))>,
    /// A pasted-media receipt, where it is placed.
    pub(super) receipt: Option<kettle_render::MediaPasteReceiptGeometry>,
}

impl PillCovers {
    /// Whether something here takes a press at `(x, y)`.
    pub(super) fn cover(&self, (x, y): (f32, f32)) -> bool {
        self.blocked
            || self
                .toasts
                .iter()
                .any(|toast| toast.hit_test(x, y).is_some())
            || self.search.is_some_and(|rect| rect_contains(rect, x, y))
            || self.completion.as_ref().is_some_and(|(completion, cell)| {
                completion_overlay_hit_test(Some(completion), *cell, (x, y))
            })
            || self
                .receipt
                .is_some_and(|geometry| geometry.hit_test(x, y).is_some())
    }
}

/// The pane whose jump button `point` reaches: `hit`, the button under it,
/// unless something in `covers` takes the press there. The hover fill, the
/// hand cursor, the press and its release all ask this.
pub(super) fn scrollback_pill_reach(
    hit: Option<u64>,
    covers: &PillCovers,
    point: (f32, f32),
) -> Option<u64> {
    hit.filter(|_| !covers.cover(point))
}

impl App {
    /// A press of `button` that reached `reached`'s jump button. A primary
    /// press arms it for its release; any other button is taken and does
    /// nothing. Nothing reached, the press is not the button's.
    pub(super) fn press_reached_scrollback_pill(
        ws: &mut WindowState,
        reached: Option<u64>,
        button: u8,
    ) -> bool {
        let Some(pane) = reached else {
            return false;
        };
        if button == 0 {
            ws.scrollback_pill_press = Some(pane);
            if let Some(window) = &ws.window {
                window.request_redraw();
            }
        }
        true
    }

    /// The primary release that ends a press a jump button took, with
    /// `reached` the button it reaches now. Only a release over the button
    /// that took the press returns its pane to live output.
    pub(super) fn release_reached_scrollback_pill(
        ws: &mut WindowState,
        reached: Option<u64>,
        button: u8,
    ) -> bool {
        if button != 0 {
            return false;
        }
        let Some(pressed) = ws.scrollback_pill_press.take() else {
            return false;
        };
        if reached == Some(pressed) {
            Self::return_pane_to_live(ws, pressed);
        } else if let Some(window) = &ws.window {
            window.request_redraw();
        }
        true
    }
}
