//! The accessibility tree, its keyboard navigation and the actions assistive technology asks for.

use super::*;

pub(super) fn focus_settings_search_accessibility(
    ws: &mut WindowState,
    request: &ActionRequest,
) -> bool {
    if ws.confirm_dialog.is_none()
        && ws.context_menu.is_none()
        && ws.palette_input.is_none()
        && ws.theme_picker_input.is_none()
        && ws.settings_text_edit.is_none()
        && ws.settings_nav.is_some()
        && [
            accessibility_modal_id(MODAL_KIND_SETTINGS_SEARCH, 1),
            accessibility_modal_text_run_id(MODAL_KIND_SETTINGS_SEARCH),
        ]
        .contains(&request.target_node)
        && matches!(
            request.action,
            AccessibilityAction::Focus
                | AccessibilityAction::Click
                | AccessibilityAction::SetValue
                | AccessibilityAction::ReplaceSelectedText
                | AccessibilityAction::SetTextSelection
        )
    {
        if !ws.settings_nav.as_ref().unwrap().search_focused {
            end_modal_composition(ws);
        }
        let nav = ws.settings_nav.as_mut().unwrap();
        nav.focus_search();
        nav.capturing = false;
        true
    } else {
        false
    }
}

impl App {
    /// The cards on screen that assistive technology can reach, in paint
    /// order: each placement's instance, where it is, and the shelf item it
    /// shows. None while a dialog or a menu covers them.
    pub(super) fn accessible_cards<'a>(
        &self,
        ws: &'a WindowState,
    ) -> Vec<(u64, kettle_render::PaintedCard, &'a crate::media::ShelfItem)> {
        if self.pointer_modal_open(ws) {
            return Vec::new();
        }
        let Some(renderer) = ws.renderer.as_ref() else {
            return Vec::new();
        };
        // The last frame may still show a tab or pane that has since gone
        // from view; only what the layout shows now is reachable.
        let shown: Vec<u64> = ws
            .mux
            .leaves(ws.mux.active, self.area(ws))
            .into_iter()
            .map(|(pane, _)| pane)
            .collect();
        renderer
            .painted_cards()
            .iter()
            .filter(|card| shown.contains(&card.pane))
            .filter_map(|card| {
                let instance = ws.card_sightings.instance(card)?;
                let item = self.media.cards.item(card.pane, card.nonce)?;
                let item = ws
                    .mux
                    .panes
                    .get(&card.pane)?
                    .media_shelf
                    .items()
                    .iter()
                    .find(|it| it.id == item)?;
                Some((instance, *card, item))
            })
            .collect()
    }

    /// The viewer's detail line for a card's item, as assistive technology
    /// hears it: kind, size and sender.
    pub(super) fn card_accessibility_detail(&self, item: &crate::media::ShelfItem) -> String {
        let (kind, sender) = self.media_item_kind_and_sender(item);
        format!(
            "{} · {}",
            media_item_detail(self.ui_text, kind, item),
            sender.text
        )
    }

    pub(super) fn initial_accessibility_tree(tr: &kettle_i18n::Translator) -> TreeUpdate {
        let mut root = Node::new(Role::Window);
        root.set_label(tr.text(kettle_i18n::Text::A11yWindow));
        let mut tree = TreeInfo::new(ACCESSIBILITY_ROOT_ID);
        tree.toolkit_name = Some("Kettle".to_string());
        tree.toolkit_version = Some(env!("CARGO_PKG_VERSION").to_string());
        TreeUpdate {
            nodes: vec![(ACCESSIBILITY_ROOT_ID, root)],
            tree: Some(tree),
            tree_id: TreeId::ROOT,
            focus: ACCESSIBILITY_ROOT_ID,
        }
    }

    pub(super) fn new_accessibility_adapter(
        event_loop: &ActiveEventLoop,
        window: &Window,
        window_seq: u64,
        proxy: EventLoopProxy<UserEvent>,
        tr: &kettle_i18n::Translator,
    ) -> accesskit_winit::Adapter {
        let actions = AccessibilityActions {
            proxy: proxy.clone(),
            window_seq,
        };
        accesskit_winit::Adapter::with_direct_handlers(
            event_loop,
            window,
            AccessibilityActivation {
                initial: Self::initial_accessibility_tree(tr),
                proxy,
                window_seq,
            },
            actions.clone(),
            actions,
        )
    }

    pub(super) fn accessibility_tree(&self, ws: &WindowState, overlay: &Overlay) -> TreeUpdate {
        if overlay.confirm_dialog.is_some() {
            let (surface, scale) = ws.window.as_ref().map_or(((800.0, 600.0), 1.0), |window| {
                let size = window.inner_size();
                (
                    (size.width as f32, size.height as f32),
                    window.scale_factor() as f32,
                )
            });
            let modal = modal_accessibility_projection_for_window(
                overlay,
                ws,
                surface,
                (
                    self.overlay_text_cell_width(ws),
                    self.overlay_text_line_height(ws),
                ),
                scale,
                &self.ui_text,
            );
            let mut root = Node::new(Role::Window);
            root.set_label(self.ui_text.text(kettle_i18n::Text::A11yWindow));
            root.set_children(modal.roots);
            root.set_bounds(accesskit::Rect::new(
                0.0,
                0.0,
                surface.0 as f64,
                surface.1 as f64,
            ));
            let mut nodes = modal.nodes;
            nodes.push((ACCESSIBILITY_ROOT_ID, root));
            let focus = modal_focus_in_tree(modal.focus, &nodes).unwrap_or(ACCESSIBILITY_ROOT_ID);
            return TreeUpdate {
                nodes,
                tree: None,
                tree_id: TreeId::ROOT,
                focus,
            };
        }
        let area = self.area(ws);
        let layout = self.pane_layout(ws, area);
        let focused = ws.mux.active_focus();
        let cards = self.accessible_cards(ws);
        let mut children = Vec::with_capacity(layout.len());
        let mut nodes = Vec::with_capacity(layout.len() * 2 + cards.len() + 1);
        if !self.pointer_modal_open(ws)
            || ws
                .context_menu
                .as_ref()
                .is_some_and(|menu| menu.origin.is_new_tab())
        {
            let anchors: Vec<_> = (0..ws.mux.tabs.len())
                .filter_map(|i| ws.mux.tab_anchor_panes(i).first().copied())
                .collect();
            let tabs = tab_accessibility_projection(
                &self.tab_bar(ws),
                &anchors,
                self.cfg.tab_bar_pos.is_vertical(),
                &self.ui_text,
            );
            children.extend(tab_strip_roots(&tabs));
            nodes.extend(tabs);
        }
        if !self.pointer_modal_open(ws) {
            for (pane, toast) in self.persistent_notices(ws) {
                children.push(persistent_notice_id(pane, 0));
                nodes.extend(persistent_notice_nodes(pane, &toast));
            }
            if let Some(label) = overlay.resize_overlay_text.as_deref() {
                let (id, node) = font_size_chip_node(label);
                children.push(id);
                nodes.push((id, node));
            }
        }
        ws.accessibility_text_rows
            .borrow_mut()
            .retain(|pane, _| ws.mux.panes.contains_key(pane));
        let broadcast_roles = self.broadcast_roles(ws);
        // A pane's terminal node covers its terminal, clear of its titlebar
        // and lane.
        for (pane_id, partition) in layout {
            if ws.preview_overlay.is_some() {
                continue;
            }
            let (x, y, width, height) = partition.terminal;
            let Some(pane) = ws.mux.panes.get(&pane_id) else {
                continue;
            };
            let node_id = accessibility_pane_id(pane_id);
            children.push(node_id);
            let label = if pane.title.trim().is_empty() {
                self.ui_text.a11y_pane(pane_id)
            } else {
                pane.title.clone()
            };
            let mut node = terminal_pane_node(
                label,
                pane.read_only,
                broadcast_roles.of(pane_id),
                &self.ui_text,
            );
            let text = pane.term.accessible_text().unwrap_or_default();
            let mut text_rows = ws.accessibility_text_rows.borrow_mut();
            let ids = text_rows
                .entry(pane_id)
                .or_insert_with(|| vec![accessibility_text_id(pane_id)]);
            let rows = text.split_inclusive('\n').count().max(1);
            ids.resize_with(rows, next_terminal_accessibility_row_id);
            ids.truncate(rows);
            let text_rect = (
                x + self.cfg.padding_x,
                y + self.cfg.padding_y,
                (width - 2.0 * self.cfg.padding_x).max(0.0),
                (height - 2.0 * self.cfg.padding_y).max(0.0),
            );
            let text_nodes = terminal_accessibility_runs(
                &text,
                text_rect,
                Self::cell_size(ws).unwrap_or((8.0, 16.0)).1,
                ids,
            );
            let mut pane_children: Vec<_> = text_nodes.iter().map(|(id, _)| *id).collect();
            nodes.extend(text_nodes);
            // What the pane shows of its place in history: the jump
            // button, the label at the start of kept history, and for the
            // focused pane a status that it is viewing history at all.
            let history = scrollback_accessibility_nodes(
                pane_id,
                partition.terminal,
                self.scrollback_pill_for(ws, pane_id, partition.terminal)
                    .as_ref(),
                self.kept_history_label_for(ws, pane_id, partition.terminal)
                    .as_ref(),
                viewing_history_pane(ws) == Some(pane_id),
                &self.ui_text,
            );
            pane_children.extend(history.iter().map(|(id, _)| *id));
            nodes.extend(history);
            for (instance, card, item) in cards.iter().filter(|(_, card, _)| card.pane == pane_id) {
                let id = accessibility_card_id(*instance);
                pane_children.push(id);
                nodes.push((
                    id,
                    card_accessibility_node(
                        card.rect,
                        &item.title,
                        &self.card_accessibility_detail(item),
                        &self.ui_text,
                    ),
                ));
            }
            let scale = ws.window.as_ref().map_or(1.0, |w| w.scale_factor() as f32);
            if let Ok(mut term) = pane.term.term.lock() {
                use kettle_core::Dimensions as _;
                let origin = term.grid().history_origin();
                let history = term.grid().history_size();
                let offset = term.grid().display_offset();
                let screen = term.grid().screen_lines();
                let total = history + screen;
                // New output for screen readers: read from the grid while it
                // is locked; announced only for the focused pane, and never
                // from the alternate screen a full-screen program draws on.
                let alt = term.mode().contains(kettle_core::TermMode::ALT_SCREEN);
                let mut outputs = ws.accessibility_output.borrow_mut();
                let state = outputs.entry(pane_id).or_default();
                if alt {
                    state.seen = None;
                } else {
                    state.update(
                        term.output_snapshot(),
                        Some(pane_id) == focused,
                        &self.ui_text,
                    );
                }
                if Some(pane_id) == focused && !alt && !state.text.is_empty() {
                    let id = accessibility_output_id(pane_id, state.serial);
                    let mut announcement = static_text_node(state.text.clone());
                    announcement.set_live(accesskit::Live::Polite);
                    announcement.set_bounds(accesskit::Rect::new(
                        f64::from(text_rect.0),
                        f64::from(text_rect.1),
                        f64::from(text_rect.0 + text_rect.2),
                        f64::from(text_rect.1 + text_rect.3),
                    ));
                    pane_children.push(id);
                    nodes.push((id, announcement));
                }
                drop(outputs);
                drop(term);
                let id = accessibility_scrollbar_id(pane_id);
                pane_children.push(id);
                // The bar as it is painted: its full-height channel, and
                // the ticks across it.
                let bar = pane_scrollbar(
                    &self.cfg,
                    ws,
                    pane_id,
                    partition.terminal,
                    scale,
                    (screen, history, offset),
                );
                nodes.push((
                    id,
                    scrollback_bar_accessibility_node(
                        history,
                        offset,
                        screen,
                        bar.track_rect,
                        &self.ui_text,
                    ),
                ));
                let column = (bar.track_rect.0, bar.track_rect.2);
                let marks = pane.term.command_marks();
                let ids = command_mark_accessibility_ids(pane_id, &marks);
                for (mark, id) in marks.into_iter().zip(ids) {
                    if let Some(rect) = kettle_core::scrollbar::command_tick_rect(
                        partition.terminal,
                        column,
                        scale,
                        origin,
                        total,
                        mark,
                    ) {
                        pane_children.push(id);
                        nodes.push((
                            id,
                            command_mark_accessibility_node(mark, rect, &self.ui_text),
                        ));
                    }
                }
            }
            node.set_children(pane_children);
            node.set_bounds(accesskit::Rect::new(
                f64::from(x),
                f64::from(y),
                f64::from(x + width),
                f64::from(y + height),
            ));
            nodes.push((node_id, node));
        }
        // Each preview lane, beside its pane's terminal, with a button for
        // each control it shows, bounded where the lane paints it.
        let ax_rect = |(x, y, width, height): kettle_render::Rect4| {
            accesskit::Rect::new(
                f64::from(x),
                f64::from(y),
                f64::from(x + width),
                f64::from(y + height),
            )
        };
        // Under a dialog or menu a lane is out of reach, as its pointer is.
        let lanes_reachable = !self.non_search_modal_open(ws);
        for lane in overlay
            .media_lanes
            .iter()
            .filter(|_| lanes_reachable)
            .filter(|lane| ws.preview_overlay.is_none_or(|open| open.pane == lane.pane))
        {
            let Some(lane_id) = accessibility_lane_id(lane.pane, 0) else {
                continue;
            };
            children.push(lane_id);
            let mut node = Node::new(if lane.pin_label.is_some() {
                Role::Dialog
            } else {
                Role::Group
            });
            if lane.pin_label.is_some() {
                node.set_modal();
            }
            let announced = self.lane_announcement(ws, lane.pane);
            let (label, description) =
                media_lane_accessibility(lane, &self.ui_text, announced.as_deref());
            node.set_label(label);
            node.set_description(description);
            node.set_bounds(ax_rect(lane.rect));
            let mut controls = Vec::new();
            if let Some(geometry) = self.preview_lane_geometry(ws, lane) {
                for (part, rect, hit) in lane_controls(&geometry) {
                    let (Some(rect), Some(id)) = (rect, accessibility_lane_id(lane.pane, part))
                    else {
                        continue;
                    };
                    let Some(text) = self.lane_control_label(ws, lane, hit) else {
                        continue;
                    };
                    let mut button = Node::new(Role::Button);
                    button.set_label(text);
                    if hit == kettle_render::MediaLaneHit::Theater {
                        button.set_toggled(
                            ws.preview_overlay.is_some_and(|open| open.theater).into(),
                        );
                    } else if hit == kettle_render::MediaLaneHit::Fullscreen {
                        button.set_toggled(
                            ws.window
                                .as_ref()
                                .is_some_and(|window| window.fullscreen().is_some())
                                .into(),
                        );
                    }
                    button.add_action(AccessibilityAction::Click);
                    if lane.pin_label.is_some() {
                        button.add_action(AccessibilityAction::Focus);
                    }
                    button.set_bounds(ax_rect(rect));
                    if !lane_control_enabled(lane, hit) {
                        button.set_disabled();
                    }
                    controls.push(id);
                    nodes.push((id, button));
                }
                // A playing video's bar: a slider in seconds, its value said
                // as a time of the video's length.
                if let (Some(rect), Some(bar), Some(id)) = (
                    geometry.scrubber,
                    lane.scrubber.as_ref(),
                    accessibility_lane_id(lane.pane, LANE_SCRUBBER_PART),
                ) {
                    let mut slider = Node::new(Role::Slider);
                    if lane.pin_label.is_some() {
                        slider.add_action(AccessibilityAction::Focus);
                    }
                    slider.set_label(
                        self.ui_text
                            .text(kettle_i18n::Text::MediaLaneA11yVideoPosition),
                    );
                    slider.set_value(self.ui_text.media_lane_a11y_video_time(
                        &kettle_render::duration_label(bar.position_ms),
                        &kettle_render::duration_label(bar.duration_ms),
                    ));
                    slider.set_numeric_value(bar.position_ms as f64 / 1000.0);
                    slider.set_min_numeric_value(0.0);
                    slider.set_max_numeric_value(bar.duration_ms as f64 / 1000.0);
                    slider.set_numeric_value_step(LANE_SEEK_STEP.as_secs_f64());
                    slider.add_action(AccessibilityAction::SetValue);
                    slider.add_action(AccessibilityAction::Increment);
                    slider.add_action(AccessibilityAction::Decrement);
                    slider.set_bounds(ax_rect(rect));
                    controls.push(id);
                    nodes.push((id, slider));
                }
            }
            node.set_children(controls);
            nodes.push((lane_id, node));
        }
        if ws.search.open
            && let Some(geometry) = self.search_geometry(ws)
        {
            let bounds = |(x, y, width, height): kettle_render::Rect4| {
                accesskit::Rect::new(
                    f64::from(x),
                    f64::from(y),
                    f64::from(x + width),
                    f64::from(y + height),
                )
            };
            children.push(ACCESSIBILITY_SEARCH_CONTAINER_ID);
            let mut search_children = Vec::with_capacity(8);
            for control in kettle_render::SearchControl::ALL {
                let id = accessibility_search_control_id(control);
                search_children.push(id);
                let mut node = Node::new(match control {
                    kettle_render::SearchControl::Editor => Role::SearchInput,
                    kettle_render::SearchControl::Wrap
                    | kettle_render::SearchControl::Regex
                    | kettle_render::SearchControl::Invert => Role::CheckBox,
                    _ => Role::Button,
                });
                node.set_label(control.accessible_label(&self.ui_text));
                node.set_bounds(bounds(geometry.control_rect(control)));
                node.add_action(AccessibilityAction::Focus);
                node.add_action(AccessibilityAction::Click);
                match control {
                    kettle_render::SearchControl::Editor => {
                        let query = ws.search.query();
                        node.set_value(query);
                        node.set_children([ACCESSIBILITY_SEARCH_TEXT_ID]);
                        node.add_action(AccessibilityAction::SetValue);
                        node.add_action(AccessibilityAction::ReplaceSelectedText);
                        node.add_action(AccessibilityAction::SetTextSelection);

                        let characters = crate::text_editor::EditorCharacters::new(query);
                        let text_node = editor_accessibility_run(&characters);
                        let byte_character_index = |byte| characters.index_at(byte);
                        let (anchor, focus) = ws.search.editor.directed_selection().map_or_else(
                            || {
                                let cursor = byte_character_index(ws.search.editor.cursor());
                                (cursor, cursor)
                            },
                            |(anchor, focus)| {
                                (byte_character_index(anchor), byte_character_index(focus))
                            },
                        );
                        node.set_text_selection(TextSelection {
                            anchor: TextPosition {
                                node: ACCESSIBILITY_SEARCH_TEXT_ID,
                                character_index: anchor,
                            },
                            focus: TextPosition {
                                node: ACCESSIBILITY_SEARCH_TEXT_ID,
                                character_index: focus,
                            },
                        });
                        nodes.push((ACCESSIBILITY_SEARCH_TEXT_ID, text_node));
                    }
                    kettle_render::SearchControl::Wrap => node.set_toggled(ws.search.wrap.into()),
                    kettle_render::SearchControl::Regex => node.set_toggled(ws.search.regex.into()),
                    kettle_render::SearchControl::Case => {
                        node.set_value(
                            map_search_case_mode(ws.search.case_mode).label(&self.ui_text),
                        );
                    }
                    kettle_render::SearchControl::Invert => {
                        node.set_toggled(ws.search.invert.into());
                    }
                    _ => {}
                }
                nodes.push((id, node));
            }
            let state = effective_search_status(&ws.search);
            let status = search_status_nodes(
                &ws.search.count_label(&self.ui_text),
                // The count already says whether anything matched.
                if matches!(
                    state,
                    kettle_render::SearchStatus::Match | kettle_render::SearchStatus::NoMatch
                ) {
                    ""
                } else {
                    state.label(&self.ui_text)
                },
                geometry.count,
                geometry.status,
            );
            search_children.extend(status.iter().map(|(id, _)| *id));
            nodes.extend(status);

            let mut search = Node::new(Role::Search);
            search.set_label(self.ui_text.text(kettle_i18n::Text::SearchA11yRegion));
            search.set_children(search_children);
            search.set_bounds(bounds(geometry.rect));
            nodes.push((ACCESSIBILITY_SEARCH_CONTAINER_ID, search));
        }
        if let Some(completion) = overlay.completion.as_ref()
            && let Some((x, y, width, height)) =
                kettle_render::completion_overlay_rect(completion, self.menu_cell(ws))
        {
            let cell = self.menu_cell(ws);
            let visible_rows = kettle_render::completion_overlay_row_rects(completion, cell);
            let mut row_ids = Vec::with_capacity(visible_rows.len());
            for (index, (x, y, width, height)) in visible_rows {
                let Some(candidate) = completion.candidates.get(index) else {
                    continue;
                };
                let id = accessibility_completion_row_id(candidate.position);
                row_ids.push(id);
                let row = completion_accessibility_row(
                    candidate,
                    completion.selected == Some(index),
                    (x, y, width, height),
                );
                nodes.push((id, row));
            }
            let mut list = Node::new(Role::ListBox);
            list.set_label(
                self.ui_text
                    .completion_a11y_list(&completion.kind, &completion.source),
            );
            list.set_children(row_ids);
            list.set_size_of_set(completion.total);
            list.set_live(accesskit::Live::Polite);
            list.set_bounds(accesskit::Rect::new(
                f64::from(x),
                f64::from(y),
                f64::from(x + width),
                f64::from(y + height),
            ));
            children.push(ACCESSIBILITY_COMPLETION_CONTAINER_ID);
            nodes.push((ACCESSIBILITY_COMPLETION_CONTAINER_ID, list));
        }
        let scale = ws
            .window
            .as_ref()
            .map_or(1.0, |window| window.scale_factor() as f32);
        if let Some(receipt) = overlay.media_paste_receipt.as_ref()
            && let Some(geometry) = kettle_render::notification_geometry_with_notices_scaled(
                overlay.update_toast.as_ref().map(|toast| toast.geometry),
                &overlay.notices,
                Some(receipt),
                overlay.completion.as_ref(),
                self.menu_cell(ws),
                self.overlay_text_cell_width(ws),
                self.overlay_text_line_height(ws),
                scale,
            )
            .receipt
        {
            for (id, node) in media_receipt_nodes(receipt, geometry) {
                children.push(id);
                nodes.push((id, node));
            }
        }
        if let Some(toast) = &overlay.update_toast {
            let projected = update_toast_nodes(
                toast,
                self.ui_text.text(kettle_i18n::Text::UpdateMenuDismiss),
            );
            children.extend(projected.iter().map(|(id, _)| *id));
            nodes.extend(projected);
        }
        // A program's notification: a polite status, announced on every
        // platform through AccessKit, with its Show and Dismiss buttons.
        if let Some(view) = self.notification_toast_projection(ws) {
            let projected = notification_toast_nodes(&view, &self.ui_text);
            children.extend(projected.iter().map(|(id, _)| *id));
            nodes.extend(projected);
        }
        let surface = ws
            .window
            .as_ref()
            .map(|window| {
                let size = window.inner_size();
                (size.width as f32, size.height as f32)
            })
            .or_else(|| {
                ws.renderer.as_ref().map(|renderer| {
                    let (width, height) = renderer.surface_size();
                    (width as f32, height as f32)
                })
            })
            .unwrap_or((800.0, 600.0));
        let mut modal = modal_accessibility_projection_for_window(
            overlay,
            ws,
            surface,
            (
                self.overlay_text_cell_width(ws),
                self.overlay_text_line_height(ws),
            ),
            ws.window
                .as_ref()
                .map_or(1.0, |window| window.scale_factor() as f32),
            &self.ui_text,
        );
        nest_context_menu_accessibility(
            &mut modal,
            ws,
            overlay,
            self.menu_cell(ws).1,
            &self.ui_text,
        );
        let modal_focus = modal.focus;
        children.extend(modal.roots);
        nodes.extend(modal.nodes);
        let modal_focus = modal_focus_in_tree(modal_focus, &nodes);
        let mut root = Node::new(Role::Window);
        root.set_label(self.ui_text.text(kettle_i18n::Text::A11yWindow));
        root.set_children(children);
        if let Some(window) = &ws.window {
            let size = window.inner_size();
            root.set_bounds(accesskit::Rect::new(
                0.0,
                0.0,
                f64::from(size.width),
                f64::from(size.height),
            ));
        }
        nodes.push((ACCESSIBILITY_ROOT_ID, root));
        let focus = modal_focus
            .or_else(|| {
                ws.tab_focus
                    .filter(|target| nodes.iter().any(|(id, _)| id == target))
            })
            .or(self
                .update_toast_focus
                .filter(|_| overlay.update_toast.is_some()))
            .or(ws
                .notification_toast_focus
                .filter(|target| nodes.iter().any(|(id, _)| id == target)))
            .or_else(|| {
                if ws.search.open {
                    Some(accessibility_search_control_id(ws.search.focused_control))
                } else if ws.preview_overlay.is_some() {
                    None
                } else {
                    ws.card_focus
                        .map(accessibility_card_id)
                        .into_iter()
                        .chain(focused.map(accessibility_pane_id))
                        .find(|id| nodes.iter().any(|(candidate, _)| candidate == id))
                }
            });
        Self::finish_accessibility_tree(ws, nodes, focus)
    }

    pub(super) fn finish_accessibility_tree(
        ws: &WindowState,
        nodes: Vec<(NodeId, Node)>,
        focus: Option<NodeId>,
    ) -> TreeUpdate {
        let present = |target: &NodeId| nodes.iter().any(|(id, _)| id == target);
        let focus = focus
            .or_else(|| {
                let open = ws.preview_overlay?;
                open.control
                    .and_then(|control| accessibility_lane_id(open.pane, control))
                    .filter(|id| {
                        nodes
                            .iter()
                            .any(|(at, node)| at == id && !node.is_disabled())
                    })
                    .or_else(|| accessibility_lane_id(open.pane, 0).filter(present))
            })
            .filter(present)
            .unwrap_or(ACCESSIBILITY_ROOT_ID);
        TreeUpdate {
            nodes,
            tree: None,
            tree_id: TreeId::ROOT,
            focus,
        }
    }

    pub(super) fn accessibility_key(&self, ws: &WindowState, overlay: &Overlay) -> u64 {
        use std::hash::{Hash as _, Hasher as _};

        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        ws.mux.active_focus().hash(&mut hasher);
        ws.preview_overlay
            .map(|open| (open.pane, open.control))
            .hash(&mut hasher);
        ws.card_focus.hash(&mut hasher);
        ws.tab_focus.hash(&mut hasher);
        // Hovering or dragging a scrollbar widens it, and its node with it.
        ws.scrollbar_hover.hash(&mut hasher);
        ws.scrollbar_drag_offset.is_some().hash(&mut hasher);
        for (instance, card, item) in self.accessible_cards(ws) {
            instance.hash(&mut hasher);
            card.rect.map(f32::to_bits).hash(&mut hasher);
            (item.id, item.generation).hash(&mut hasher);
        }
        if let Some(window) = &ws.window {
            let size = window.inner_size();
            size.width.hash(&mut hasher);
            size.height.hash(&mut hasher);
            window.scale_factor().to_bits().hash(&mut hasher);
        }
        for (pane, partition) in self.pane_layout(ws, self.area(ws)) {
            if let Some(pill) = self.scrollback_pill_for(ws, pane, partition.terminal) {
                pane.hash(&mut hasher);
                pill.label.hash(&mut hasher);
                pill.hint.as_ref().map(|hint| &hint.text).hash(&mut hasher);
                [pill.rect.0, pill.rect.1, pill.rect.2, pill.rect.3]
                    .map(f32::to_bits)
                    .hash(&mut hasher);
            }
            if let Some(label) = self.kept_history_label_for(ws, pane, partition.terminal) {
                pane.hash(&mut hasher);
                label.label.hash(&mut hasher);
                [label.rect.0, label.rect.1, label.rect.2, label.rect.3]
                    .map(f32::to_bits)
                    .hash(&mut hasher);
            }
        }
        // The "Viewing history" status comes and goes with this, in a pane
        // too small for a button as well.
        viewing_history_pane(ws).hash(&mut hasher);
        ws.search.open.hash(&mut hasher);
        if ws.search.open {
            ws.search.query().hash(&mut hasher);
            ws.search.editor.cursor().hash(&mut hasher);
            ws.search.editor.selection().hash(&mut hasher);
            ws.search.wrap.hash(&mut hasher);
            ws.search.regex.hash(&mut hasher);
            ws.search.focused.hash(&mut hasher);
            if let Some(scan) = &ws.search.count_scan {
                scan.spans.len().hash(&mut hasher);
                scan.complete.hash(&mut hasher);
                scan.limited.hash(&mut hasher);
            }
            map_search_case_mode(ws.search.case_mode)
                .label(&self.ui_text)
                .hash(&mut hasher);
            ws.search.invert.hash(&mut hasher);
            effective_search_status(&ws.search)
                .label(&self.ui_text)
                .hash(&mut hasher);
            ws.search.focused_control.hash(&mut hasher);
        }
        overlay.confirm_dialog.is_some().hash(&mut hasher);
        if let Some(dialog) = overlay.confirm_dialog.as_ref() {
            self.overlay_text_cell_width(ws).to_bits().hash(&mut hasher);
            self.overlay_text_line_height(ws)
                .to_bits()
                .hash(&mut hasher);
            dialog.heading.hash(&mut hasher);
            dialog.body.hash(&mut hasher);
            dialog.scroll.hash(&mut hasher);
            dialog.focus_idx.hash(&mut hasher);
            dialog.dont_ask_again.hash(&mut hasher);
            for button in &dialog.buttons {
                button.label.hash(&mut hasher);
                button.destructive.hash(&mut hasher);
                button.access_key.hash(&mut hasher);
            }
            if let Some(detail) = dialog.detail.as_ref() {
                detail.description.hash(&mut hasher);
                detail.link.hash(&mut hasher);
                detail.link_access_key.hash(&mut hasher);
            }
        }
        overlay.settings.is_some().hash(&mut hasher);
        if let Some(settings) = overlay.settings.as_ref() {
            settings.categories.hash(&mut hasher);
            settings.label_cols.hash(&mut hasher);
            settings.value_cols.hash(&mut hasher);
            settings.footer_note.hash(&mut hasher);
            settings.active_category.hash(&mut hasher);
            settings.focused_row.hash(&mut hasher);
            settings.scroll_offset.hash(&mut hasher);
            settings.search_query.hash(&mut hasher);
            settings.search_paused.hash(&mut hasher);
            settings.search_focused.hash(&mut hasher);
            settings.reset_label.hash(&mut hasher);
            settings.reset_name.hash(&mut hasher);
            for row in &settings.rows {
                row.label.hash(&mut hasher);
                row.value.hash(&mut hasher);
                row.description.hash(&mut hasher);
                row.category.hash(&mut hasher);
                row.group.hash(&mut hasher);
                row.disabled.hash(&mut hasher);
                row.reset.hash(&mut hasher);
                row.unavailable.hash(&mut hasher);
                // A switch's checked state, which an unavailable switch's
                // value does not show.
                matches!(row.control, kettle_render::SettingsControl::Toggle(true))
                    .hash(&mut hasher);
                // The key the selected row's Change button names.
                settings_change_key(row.control).hash(&mut hasher);
            }
        }
        // Capture makes the Change button unavailable.
        ws.settings_nav
            .as_ref()
            .map(|nav| nav.capturing)
            .hash(&mut hasher);
        if let Some(menu) = &ws.context_menu {
            for parent in &menu.drill_stack {
                parent.highlight.hash(&mut hasher);
                if let Some(ContextMenuItem::Submenu { label, .. }) =
                    parent.items.get(parent.highlight)
                {
                    label.hash(&mut hasher);
                }
            }
        }
        for parent in &overlay.context_menu_parents {
            for component in [
                parent.anchor.0,
                parent.anchor.1,
                parent.panel_w_clamped,
                parent.panel_h_clamped,
            ] {
                component.to_bits().hash(&mut hasher);
            }
            parent.scroll_offset.hash(&mut hasher);
            for row in &parent.rows {
                row.label.hash(&mut hasher);
                row.hint.hash(&mut hasher);
                row.enabled.hash(&mut hasher);
                row.toggle.hash(&mut hasher);
            }
        }
        overlay.context_menu.is_some().hash(&mut hasher);
        if let Some(menu) = overlay.context_menu.as_ref() {
            menu.highlight.hash(&mut hasher);
            menu.scroll_offset.hash(&mut hasher);
            for component in [
                menu.anchor.0,
                menu.anchor.1,
                menu.panel_w_clamped,
                menu.panel_h_clamped,
            ] {
                component.to_bits().hash(&mut hasher);
            }
            hash_accessible_menu_rows(&menu.rows, &mut hasher);
            menu.picker_footer.is_some().hash(&mut hasher);
            if let Some(footer) = menu.picker_footer.as_ref() {
                std::mem::discriminant(&footer.follow).hash(&mut hasher);
                footer.editing.hash(&mut hasher);
                footer.dark_theme.hash(&mut hasher);
                footer.light_theme.hash(&mut hasher);
                footer.fixed_theme.hash(&mut hasher);
                footer.minimum_contrast.to_bits().hash(&mut hasher);
            }
        }
        overlay.palette_query.hash(&mut hasher);
        if let Some(status) = palette_profile_accessibility_status(overlay, ws, &self.ui_text) {
            status.hash(&mut hasher);
        }
        overlay.layout_picker_query.hash(&mut hasher);
        overlay.global_search_query.hash(&mut hasher);
        overlay.theme_picker_query.hash(&mut hasher);
        overlay.ssh_query.hash(&mut hasher);
        overlay.ssh_status.hash(&mut hasher);
        // Modal text inputs expose their caret and selection.
        if let Some(field) = overlay.text_field.as_ref() {
            field.prefix.hash(&mut hasher);
            field.placeholder.hash(&mut hasher);
            field.text.hash(&mut hasher);
            field.cursor_byte.hash(&mut hasher);
            field.selection.hash(&mut hasher);
        }
        if let Some(edit) = overlay.edit_title.as_ref() {
            edit.label.hash(&mut hasher);
            edit.input.hash(&mut hasher);
            for component in [edit.rect.0, edit.rect.1, edit.rect.2, edit.rect.3] {
                component.to_bits().hash(&mut hasher);
            }
        }
        for status in &overlay.pane_statuses {
            status.description.hash(&mut hasher);
            status.target.hash(&mut hasher);
            if let Some(bounds) = status.link_bounds {
                for value in [bounds.0, bounds.1, bounds.2, bounds.3] {
                    value.to_bits().hash(&mut hasher);
                }
            }
            for value in [status.rect.0, status.rect.1, status.rect.2, status.rect.3] {
                value.to_bits().hash(&mut hasher);
            }
        }
        for bounds in &overlay.hint_bounds {
            for value in [bounds.0, bounds.1, bounds.2, bounds.3] {
                value.to_bits().hash(&mut hasher);
            }
        }
        for hint in &overlay.hint_labels {
            hint.row.hash(&mut hasher);
            hint.col.hash(&mut hasher);
            hint.label.hash(&mut hasher);
            hint.dim.hash(&mut hasher);
        }
        // Each label's id is bound to its target, text included
        // (`accessibility_hint_id`): a new quick select whose labels sit where
        // the last one's did, over other text, still republishes the tree.
        if let Some((targets, _)) = &ws.hint_state {
            for target in targets {
                accessibility_hint_id(target, ws.hint_preview).hash(&mut hasher);
            }
        }
        if let Some(toast) = &overlay.update_toast {
            toast.message.hash(&mut hasher);
            for rect in [
                toast.geometry.rect,
                toast.geometry.message,
                toast.geometry.details,
                toast.geometry.close,
            ] {
                for value in [rect.0, rect.1, rect.2, rect.3] {
                    value.to_bits().hash(&mut hasher);
                }
            }
        }
        self.cfg.tab_bar_pos.is_vertical().hash(&mut hasher);
        let anchors: Vec<_> = (0..ws.mux.tabs.len())
            .filter_map(|i| ws.mux.tab_anchor_panes(i).first().copied())
            .collect();
        for (id, node) in tab_accessibility_projection(
            &self.tab_bar(ws),
            &anchors,
            self.cfg.tab_bar_pos.is_vertical(),
            &self.ui_text,
        ) {
            id.hash(&mut hasher);
            node.label().hash(&mut hasher);
            node.description().hash(&mut hasher);
            node.role().hash(&mut hasher);
            node.is_expanded().hash(&mut hasher);
            node.toggled().hash(&mut hasher);
            node.children().hash(&mut hasher);
            node.is_selected().hash(&mut hasher);
            if let Some(rect) = node.bounds() {
                for value in [rect.x0, rect.y0, rect.x1, rect.y1] {
                    value.to_bits().hash(&mut hasher);
                }
            }
        }
        for (pane, toast) in self.persistent_notices(ws) {
            pane.hash(&mut hasher);
            toast.message.hash(&mut hasher);
            for rect in [
                toast.geometry.rect,
                toast.geometry.details,
                toast.geometry.close,
            ] {
                for value in [rect.0, rect.1, rect.2, rect.3] {
                    value.to_bits().hash(&mut hasher);
                }
            }
        }
        if let Some(view) = self.notification_toast_projection(ws) {
            view.label.hash(&mut hasher);
            view.description.hash(&mut hasher);
            view.show.hash(&mut hasher);
            let geometry = view.overlay.control_geometry();
            for rect in [geometry.rect, geometry.details, geometry.close] {
                for value in [rect.0, rect.1, rect.2, rect.3] {
                    value.to_bits().hash(&mut hasher);
                }
            }
        }
        ws.notification_toast_focus.hash(&mut hasher);
        overlay_live_region_key(overlay).hash(&mut hasher);
        self.update_toast_focus.hash(&mut hasher);
        let projected_completion = overlay.completion.as_ref();
        projected_completion.is_some().hash(&mut hasher);
        if let Some(completion) = projected_completion {
            completion.source.hash(&mut hasher);
            completion.selected.hash(&mut hasher);
            completion.total.hash(&mut hasher);
            completion.kind.hash(&mut hasher);
            completion.token.hash(&mut hasher);
            completion.command_rows.hash(&mut hasher);
            accessibility_completion_geometry_key(completion, self.menu_cell(ws)).hash(&mut hasher);
            for candidate in &completion.candidates {
                candidate.position.hash(&mut hasher);
                candidate.label.hash(&mut hasher);
                candidate.description.hash(&mut hasher);
            }
        }
        let projected_receipt = overlay.media_paste_receipt.as_ref();
        projected_receipt.is_some().hash(&mut hasher);
        if let Some(receipt) = projected_receipt {
            match &receipt.kind {
                kettle_render::MediaPasteReceiptKind::Image {
                    original_width,
                    original_height,
                } => {
                    0_u8.hash(&mut hasher);
                    original_width.hash(&mut hasher);
                    original_height.hash(&mut hasher);
                }
                kettle_render::MediaPasteReceiptKind::Video {
                    extension,
                    size,
                    count,
                    preview_pending,
                } => {
                    1_u8.hash(&mut hasher);
                    extension.hash(&mut hasher);
                    size.hash(&mut hasher);
                    count.hash(&mut hasher);
                    preview_pending.hash(&mut hasher);
                }
            }
            receipt.openable.hash(&mut hasher);
            receipt.remote.hash(&mut hasher);
            receipt.expanded.hash(&mut hasher);
            let scale = ws
                .window
                .as_ref()
                .map_or(1.0, |window| window.scale_factor() as f32);
            if let Some(geometry) = kettle_render::notification_geometry_with_notices_scaled(
                overlay.update_toast.as_ref().map(|toast| toast.geometry),
                &overlay.notices,
                Some(receipt),
                overlay.completion.as_ref(),
                self.menu_cell(ws),
                self.overlay_text_cell_width(ws),
                self.overlay_text_line_height(ws),
                scale,
            )
            .receipt
            {
                for component in [
                    geometry.rect.0,
                    geometry.rect.1,
                    geometry.rect.2,
                    geometry.rect.3,
                    geometry.dismiss_rect.0,
                    geometry.dismiss_rect.1,
                    geometry.dismiss_rect.2,
                    geometry.dismiss_rect.3,
                ] {
                    component.to_bits().hash(&mut hasher);
                }
            }
        }
        overlay.media_lanes.len().hash(&mut hasher);
        ws.preview_overlay
            .map(|open| (open.theater, open.fullscreen))
            .hash(&mut hasher);
        ws.window
            .as_ref()
            .is_some_and(|window| window.fullscreen().is_some())
            .hash(&mut hasher);
        for lane in &overlay.media_lanes {
            lane.pane.hash(&mut hasher);
            lane.collapsed.hash(&mut hasher);
            lane.open_outside.hash(&mut hasher);
            // The play and sound buttons' names follow what they do.
            lane.play.hash(&mut hasher);
            lane.sound.hash(&mut hasher);
            accessibility_lane_controls_key(lane, self.preview_lane_geometry(ws, lane).as_ref())
                .hash(&mut hasher);
            let announced = self.lane_announcement(ws, lane.pane);
            media_lane_accessibility(lane, &self.ui_text, announced.as_deref()).hash(&mut hasher);
            let (x, y, width, height) = lane.rect;
            for component in [x, y, width, height] {
                component.to_bits().hash(&mut hasher);
            }
        }
        let mut layout = self.pane_layout(ws, self.area(ws));
        layout.sort_by_key(|(pane_id, _)| *pane_id);
        let broadcast_roles = self.broadcast_roles(ws);
        for (pane_id, partition) in layout {
            pane_id.hash(&mut hasher);
            // The scrollbar node takes the bar's eased width. Scheduling drops
            // a finished ease and redraws, and this changes the key so that
            // frame publishes the settled width.
            ws.scrollbar_ease.contains_key(&pane_id).hash(&mut hasher);
            let lane = partition
                .lane
                .and_then(crate::pane_partition::LaneShare::rect);
            for rect in [Some(partition.leaf), Some(partition.terminal), lane] {
                rect.is_some().hash(&mut hasher);
                for component in rect.into_iter().flat_map(|r| [r.0, r.1, r.2, r.3]) {
                    component.to_bits().hash(&mut hasher);
                }
            }
            if let Some(pane) = ws.mux.panes.get(&pane_id) {
                TerminalPaneContent::capture(pane)
                    .hash_with_role(broadcast_roles.of(pane_id), &mut hasher);
            }
        }
        hasher.finish()
    }

    pub(super) fn publish_accessibility_if_due(&self, ws: &mut WindowState, overlay: &Overlay) {
        let key = self.accessibility_key(ws, overlay);
        if ws.accessibility_key == Some(key) {
            ws.accessibility_pending = false;
            return;
        }
        let due = ws
            .accessibility_updated_at
            .is_none_or(|updated| updated.elapsed() >= ACCESSIBILITY_UPDATE_INTERVAL);
        if !due {
            ws.accessibility_pending = true;
            return;
        }
        let Some(mut adapter) = ws.accessibility.take() else {
            ws.accessibility_pending = false;
            return;
        };
        let mut published = false;
        adapter.update_if_active(|| {
            published = true;
            self.accessibility_tree(ws, overlay)
        });
        ws.accessibility = Some(adapter);
        ws.accessibility_pending = false;
        if published {
            ws.accessibility_key = Some(key);
            ws.accessibility_updated_at = Some(std::time::Instant::now());
        }
    }

    /// A screen reader's caret, selection or text change on the modal text
    /// input of `kind`, applied to its editor as typing would apply it.
    fn modal_text_accessibility_action(
        &mut self,
        ws: &mut WindowState,
        kind: u64,
        request: ActionRequest,
    ) {
        // A composition owns the caret until it commits or is cancelled, and
        // the projected text includes it, so screen-reader offsets do not
        // map onto the editor's own text until then.
        if ws.ime_preedit.is_some() {
            return;
        }
        let run = accessibility_modal_text_run_id(kind);
        let Some(editor) = modal_editor_mut(ws) else {
            return;
        };
        let before = editor.text().to_string();
        match (request.action, request.data) {
            (
                AccessibilityAction::SetTextSelection,
                Some(ActionData::SetTextSelection(selection)),
            ) if selection.anchor.node == run && selection.focus.node == run => {
                editor.set_character_selection(
                    selection.anchor.character_index,
                    selection.focus.character_index,
                );
            }
            (AccessibilityAction::SetValue, Some(ActionData::Value(value))) => {
                editor.replace_all(&value, crate::modal_input::MAX_MODAL_INPUT_BYTES);
            }
            (AccessibilityAction::ReplaceSelectedText, Some(ActionData::Value(value))) => {
                editor.insert(&value, crate::modal_input::MAX_MODAL_INPUT_BYTES);
            }
            _ => return,
        }
        self.modal_edited(ws, &before);
    }

    /// A screen reader's request to highlight a picker option: it becomes the
    /// selection, as the arrow keys make it, and the theme picker previews
    /// it as they do. Nothing runs.
    fn select_picker_option(&mut self, ws: &mut WindowState, selected: usize) {
        if !select_accessible_picker_option(ws, selected) {
            return;
        }
        // Keys get this after every window event; a screen reader's request
        // arrives as a user event instead.
        self.sync_theme_preview(ws);
        ws.accessibility_pending = true;
        if let Some(window) = &ws.window {
            window.request_redraw();
        }
    }

    /// A press on the picker's Choose button: the picker's own Enter acts on
    /// its selection, as `picker_pointer` does for a click on a row.
    fn press_picker_enter(&mut self, ws: &mut WindowState, event_loop: &ActiveEventLoop) {
        end_modal_composition(ws);
        let mods = std::mem::replace(&mut ws.mods, ModifiersState::empty());
        let key = Key::Named(NamedKey::Enter);
        if ws.palette_input.is_some() {
            self.palette_key(ws, &key, None, event_loop);
        } else if ws.theme_picker_input.is_some() {
            self.theme_picker_key(ws, &key, None);
        } else if ws.layout_picker_input.is_some() {
            self.layout_picker_key(ws, &key, None);
        } else if ws.global_search_input.is_some() {
            self.global_search_key(ws, &key, None);
        } else if ws.ssh_input.is_some() {
            self.ssh_key(ws, &key, None);
        }
        ws.mods = mods;
        ws.accessibility_pending = true;
        if let Some(window) = &ws.window {
            window.request_redraw();
        }
    }

    pub(super) fn handle_accessibility_action(
        &mut self,
        ws: &mut WindowState,
        request: ActionRequest,
        event_loop: &ActiveEventLoop,
    ) {
        // A paste still waiting for the clipboard never lands behind what
        // assistive technology typed, selected, focused or pressed.
        if accessibility_drops_clipboard_wait(request.action) {
            self.drop_clipboard_wait(ws);
        }
        if matches!(
            request.action,
            AccessibilityAction::Focus | AccessibilityAction::Click
        ) && let Some(settings) = self.settings_overlay_projection(ws)
        {
            let cats = crate::settings::categories(&self.gpu_choices, &self.font_choices);
            let (surface, scale) = ws.window.as_ref().map_or(((800.0, 600.0), 1.0), |window| {
                let size = window.inner_size();
                (
                    (size.width as f32, size.height as f32),
                    window.scale_factor() as f32,
                )
            });
            let focused_row = settings.focused_row;
            // The window's own overlay: production builds have no default one.
            let mut overlay = self.overlay(ws, true);
            overlay.settings = Some(settings);
            let projection = modal_accessibility_projection(
                &overlay,
                surface,
                (
                    self.overlay_text_cell_width(ws),
                    self.overlay_text_line_height(ws),
                ),
                scale,
                &self.ui_text,
            );
            let fields = ws.settings_nav.as_ref().unwrap().visible_fields_for(
                &cats,
                &self.cfg,
                &self.ui_text,
            );
            let rows: Vec<_> = fields
                .iter()
                .enumerate()
                .map(|(index, identity)| {
                    projection
                        .nodes
                        .iter()
                        .find(|(id, _)| *id == accessibility_modal_id(5, index + 2))
                        .filter(|(_, node)| !node.is_hidden() && !node.is_disabled())
                        .map(|_| *identity)
                })
                .collect();
            // The Change button the tree shows now, and the field it changes.
            let change = projection
                .nodes
                .iter()
                .find(|(id, _)| accessibility_bound_class(*id, BoundTarget::SettingsChange))
                .zip(fields.get(focused_row))
                .map(|((id, _), field)| (*id, *field));
            if handle_settings_category_accessibility_action(
                ws,
                &request,
                &cats,
                &self.cfg,
                &self.ui_text,
                &projection,
            ) {
                ws.notification_toast_focus = None;
                self.update_toast_focus = None;
                self.config_notice_focus = false;
                self.update_ime_cursor_area(ws);
                return;
            }
            if handle_accessibility_action(ws, &request, &rows, change, |ws, cat, fld, dir| {
                self.settings_adjust(ws, &cats, cat, fld, dir);
            }) {
                ws.notification_toast_focus = None;
                self.update_toast_focus = None;
                self.config_notice_focus = false;
                self.update_ime_cursor_area(ws);
                return;
            }
        }
        if let Some(dialog) = ws.confirm_dialog.as_ref() {
            let action = confirmation_accessibility_action(
                request.target_node,
                request.action,
                dialog.stop_count(),
            );
            ws.notification_toast_focus = None;
            self.update_toast_focus = None;
            self.config_notice_focus = false;
            match action {
                Some(ConfirmAccessibilityAction::Focus(index)) => {
                    if let Some(dialog) = ws.confirm_dialog.as_mut() {
                        dialog.focus_idx = index;
                        dialog.armed_press = None;
                        dialog.space_pressed = None;
                    }
                    self.confirm_scroll(ws, 0, true);
                }
                Some(ConfirmAccessibilityAction::Activate(index)) => {
                    self.resolve_confirm_button(ws, index)
                }
                Some(ConfirmAccessibilityAction::Scroll(delta)) => {
                    self.confirm_scroll(ws, delta, false)
                }
                None => return,
            }
            ws.accessibility_pending = true;
            if let Some(window) = &ws.window {
                window.request_redraw();
            }
            return;
        }
        ws.tab_focus = None;
        if !matches!(
            request.target_node,
            ACCESSIBILITY_NOTIFICATION_STATUS_ID
                | ACCESSIBILITY_NOTIFICATION_SHOW_ID
                | ACCESSIBILITY_NOTIFICATION_DISMISS_ID
        ) {
            ws.notification_toast_focus = None;
        }
        if !matches!(
            request.target_node,
            ACCESSIBILITY_UPDATE_DETAILS_ID | ACCESSIBILITY_UPDATE_DISMISS_ID
        ) {
            self.update_toast_focus = None;
        }
        if dismiss_launcher_menu_accessibility(ws, &request) {
            self.config_notice_focus = false;
            self.reset_blink_phase(ws);
            ws.accessibility_pending = true;
            if let Some(window) = &ws.window {
                window.request_redraw();
            }
            return;
        }
        // Focus on the config notice lets Enter and Escape answer it; focus
        // anywhere else hands those keys back to the terminal.
        self.config_notice_focus = self.config_notice.is_some()
            && request.action == AccessibilityAction::Focus
            && (0..=2).any(|part| request.target_node == persistent_notice_id(None, part));
        if !self.pointer_modal_open(ws) {
            for (pane, toast) in self.persistent_notices(ws) {
                for (part, label) in [(1, &toast.details), (2, &toast.close)] {
                    if !label.is_empty()
                        && request.target_node == persistent_notice_id(pane, part)
                        && request.action == AccessibilityAction::Click
                    {
                        self.activate_persistent_notice(ws, pane, part == 1);
                        return;
                    }
                }
            }
            let bar = self.tab_bar(ws);
            let anchors: Vec<_> = (0..ws.mux.tabs.len())
                .filter_map(|i| ws.mux.tab_anchor_panes(i).first().copied())
                .collect();
            let projected = tab_accessibility_projection(
                &bar,
                &anchors,
                self.cfg.tab_bar_pos.is_vertical(),
                &self.ui_text,
            );
            if projected.iter().any(|(id, node)| {
                *id == request.target_node && node.supports_action(request.action)
            }) {
                if let Some(control) = bar
                    .window_controls
                    .iter()
                    .find(|b| window_control_accessibility_id(b.action) == request.target_node)
                {
                    self.activate_window_control(ws, control.action, event_loop);
                } else if let Some(action) = tab_button_action(request.target_node) {
                    self.handle_action(ws, action, event_loop);
                } else if request.target_node == ACCESSIBILITY_HEADER_FIND_ID {
                    self.toggle_header_find(ws);
                } else if request.target_node == ACCESSIBILITY_TAB_MENU_ID {
                    let (x, y, _, h) = bar.new_tab_menu;
                    self.open_new_tab_menu(ws, x, y + h);
                } else if request.target_node == ACCESSIBILITY_TAB_SPLIT_MENU_ID {
                    let (x, y, _, h) = bar.linux_new_tab_split_menu;
                    self.open_new_tab_split_menu(ws, x, y + h);
                } else if let Some((index, close)) =
                    anchors.iter().enumerate().find_map(|(i, anchor)| {
                        if request.target_node == accessibility_tab_id(*anchor, false) {
                            Some((i, false))
                        } else if request.target_node == accessibility_tab_id(*anchor, true) {
                            Some((i, true))
                        } else {
                            None
                        }
                    })
                {
                    if close {
                        let (panes, busy) = tab_close_scope(ws, index);
                        let anchors = ws.mux.tab_anchor_panes(index);
                        if !self.confirm_close(
                            ws,
                            panes,
                            busy,
                            ConfirmAction::CloseTabHolding(anchors),
                        ) {
                            let pre = self.focus_key(ws);
                            if ws.mux.close_tab_at(index) {
                                self.save_session(ws);
                                self.request_window_close(ws.seq);
                            }
                            self.fire_tab_close_event(ws, index);
                            self.note_focus_change(ws, pre);
                        }
                    } else {
                        let pre = self.focus_key(ws);
                        ws.mux.active = index;
                        ws.mux.touch_active_tab_seen();
                        self.note_focus_change(ws, pre);
                        ws.tab_focus = Some(request.target_node);
                    }
                }
                self.resize_all(ws);
                ws.accessibility_pending = true;
                if let Some(window) = &ws.window {
                    window.request_redraw();
                }
                return;
            }
        }
        if accessibility_confirm_button_index(request.target_node).is_some() {
            return;
        }
        if let Some((depth, index)) = accessibility_parent_menu_item(request.target_node, ws) {
            if !matches!(
                request.action,
                AccessibilityAction::Focus | AccessibilityAction::Click
            ) {
                return;
            }
            if request.action == AccessibilityAction::Click {
                self.dispatch_context_menu_click(
                    ws,
                    ContextMenuClick::ParentRow { depth, index },
                    event_loop,
                );
            } else if let Some(menu) = ws.context_menu.as_mut() {
                while menu.drill_stack.len() > depth {
                    menu.leave_submenu();
                }
                self.set_context_menu_highlight(ws, index);
            }
            ws.accessibility_pending = true;
            if let Some(window) = &ws.window {
                window.request_redraw();
            }
            return;
        }
        if let Some(index) = accessibility_context_menu_item_index(request.target_node, ws) {
            if !matches!(
                request.action,
                AccessibilityAction::Focus | AccessibilityAction::Click
            ) || self.context_menu_geometry(ws).is_none()
            {
                return;
            }
            self.set_context_menu_highlight(ws, index);
            if request.action == AccessibilityAction::Click {
                self.context_menu_activate(ws, event_loop);
            }
            ws.accessibility_pending = true;
            if let Some(window) = &ws.window {
                window.request_redraw();
            }
            return;
        }
        if accessibility_bound_class(request.target_node, BoundTarget::Link) {
            // The link under the pointer, opened as a Ctrl or Cmd click on it
            // opens it, while it is still the link the node was bound to.
            if request.action == AccessibilityAction::Click
                && accessibility_link_status(request.target_node, &self.overlay(ws, true))
                && let Some(uri) = self.hovered_link_at_cursor(ws).map(|link| link.uri.clone())
            {
                self.open_pane_link(ws, links_pane(ws), &uri);
            }
            return;
        }
        if let Some(target) = accessibility_hint_target(request.target_node, ws) {
            // As `hint_key` does once a label is typed whole, without Shift.
            if request.action == AccessibilityAction::Click {
                ws.hint_state = None;
                self.act_hint(ws, &target, false);
                ws.accessibility_pending = true;
                if let Some(window) = &ws.window {
                    window.request_redraw();
                }
            }
            return;
        }
        if request.target_node == ACCESSIBILITY_MEDIA_RECEIPT_DISMISS_ID {
            if request.action == AccessibilityAction::Click
                && ws.media_paste_receipt.take().is_some()
            {
                ws.accessibility_pending = true;
                if let Some(window) = &ws.window {
                    window.request_redraw();
                }
            }
            return;
        }
        if self.notification_toast_action(ws, &request) {
            return;
        }
        if matches!(
            request.target_node,
            ACCESSIBILITY_UPDATE_DETAILS_ID | ACCESSIBILITY_UPDATE_DISMISS_ID
        ) {
            if self.update_toast_projection(ws).is_some() {
                if request.action == AccessibilityAction::Focus {
                    self.update_toast_focus = Some(request.target_node);
                    ws.accessibility_pending = true;
                    if let Some(window) = &ws.window {
                        window.request_redraw();
                    }
                } else if request.action == AccessibilityAction::Click {
                    self.dismiss_update_toast(ws);
                    if request.target_node == ACCESSIBILITY_UPDATE_DETAILS_ID {
                        self.open_about_panel(ws);
                    }
                }
            }
            return;
        }
        if let Some(pane) = ws
            .mux
            .tab_pane_ids(ws.mux.active)
            .into_iter()
            .find(|pane| accessibility_scrollbar_id(*pane) == request.target_node)
        {
            if let Some(p) = ws.mux.panes.get(&pane)
                && let Ok(mut term) = p.term.term.lock()
            {
                use kettle_core::Dimensions as _;
                let scroll = scrollback_bar_scroll(
                    request.action,
                    request.data.as_ref(),
                    term.grid().history_size(),
                    term.grid().display_offset(),
                    term.grid().screen_lines(),
                );
                if let Some(scroll) = scroll {
                    term.scroll_display(scroll);
                    drop(term);
                    ws.accessibility_pending = true;
                    if let Some(window) = &ws.window {
                        window.request_redraw();
                    }
                }
            }
            return;
        }
        if let Some((pane, _)) =
            self.pane_layout(ws, self.area(ws))
                .into_iter()
                .find(|(pane, partition)| {
                    accessibility_scrollback_id(*pane) == request.target_node
                        && self
                            .scrollback_pill_for(ws, *pane, partition.terminal)
                            .is_some()
                })
        {
            if request.action == AccessibilityAction::Click {
                Self::return_pane_to_live(ws, pane);
            }
            return;
        }
        if request.target_node == ACCESSIBILITY_MEDIA_RECEIPT_ID {
            if request.action == AccessibilityAction::Click
                && self
                    .media_paste_receipt_projection(ws)
                    .is_some_and(|(receipt, _)| receipt.openable)
            {
                self.open_media_paste_receipt(ws);
            }
            return;
        }
        if let Some((pane, part)) = accessibility_lane_part(request.target_node) {
            if !self.preview_is_reachable(ws, pane) {
                return;
            }
            if part == LANE_SCRUBBER_PART && request.action != AccessibilityAction::Focus {
                self.seek_lane_by_accessibility(ws, pane, &request);
                return;
            }
            let hit = self
                .shown_preview_controls(ws, pane)
                .into_iter()
                .find(|(at, _, _)| *at == part)
                .map(|(_, _, hit)| hit);
            if let Some(hit) = hit {
                match request.action {
                    AccessibilityAction::Focus => {
                        if let Some(open) =
                            ws.preview_overlay.as_mut().filter(|open| open.pane == pane)
                        {
                            open.control = Some(part);
                        }
                        self.lanes_changed(ws, false);
                    }
                    AccessibilityAction::Click => self.act_on_preview(ws, pane, hit),
                    _ => {}
                }
            }
            return;
        }
        if let Some(instance) = accessibility_card_instance(request.target_node) {
            // Only a card the tree names answers: one on screen, under no
            // dialog or viewer. A stale instance names nothing, so it can
            // never focus or open another card.
            let reachable = self
                .accessible_cards(ws)
                .iter()
                .any(|(card, _, _)| *card == instance);
            if reachable && let Some((pane, nonce)) = ws.card_sightings.by_instance(instance) {
                match request.action {
                    AccessibilityAction::Focus => {
                        // The card's pane takes the keyboard with it, so text
                        // typed next goes where the screen reader is. Search
                        // would keep the keys, so it closes, remembering its
                        // query.
                        self.close_search(ws);
                        let pre = self.focus_key(ws);
                        ws.mux.focus_pane(pane);
                        self.note_focus_change(ws, pre);
                        ws.card_focus = Some(instance);
                    }
                    AccessibilityAction::Click => {
                        self.open_card(ws, pane, nonce);
                    }
                    _ => return,
                }
                ws.accessibility_pending = true;
                if let Some(window) = &ws.window {
                    window.request_redraw();
                }
            }
            return;
        }
        if focus_settings_search_accessibility(ws, &request)
            && matches!(
                request.action,
                AccessibilityAction::Focus | AccessibilityAction::Click
            )
        {
            ws.accessibility_pending = true;
            self.update_ime_cursor_area(ws);
            if let Some(window) = &ws.window {
                window.request_redraw();
            }
            return;
        }
        if request.target_node == accessibility_settings_reset_id() {
            if request.action == AccessibilityAction::Click {
                self.settings_reset_selected(ws);
            }
            return;
        }
        if ws.theme_picker_input.is_some()
            && let Some(slot) = accessibility_theme_slot(request.target_node)
        {
            if request.action == AccessibilityAction::Click {
                self.switch_theme_slot(ws, slot);
            }
            return;
        }
        if ws.theme_picker_input.is_some() && accessibility_theme_contrast(request.target_node) {
            if request.action == AccessibilityAction::Click {
                self.step_picker_contrast(ws);
            }
            return;
        }
        if let Some(menu) = accessibility_picker_kind(ws).and_then(|_| self.picker_menu(ws))
            && let Some(picked) =
                accessibility_picker_request(ws, &menu, request.target_node, request.action)
        {
            match picked {
                PickerRequest::Select(selected) => self.select_picker_option(ws, selected),
                PickerRequest::Choose(selected) => {
                    self.select_picker_option(ws, selected);
                    self.press_picker_enter(ws, event_loop);
                }
            }
            return;
        }
        if let Some(kind) = accessibility_modal_input_kind(ws)
            && [
                accessibility_modal_id(kind, 1),
                accessibility_modal_text_run_id(kind),
            ]
            .contains(&request.target_node)
        {
            self.modal_text_accessibility_action(ws, kind, request);
            return;
        }
        if !ws.search.open {
            return;
        }
        let control = if request.target_node == ACCESSIBILITY_SEARCH_TEXT_ID {
            Some(kettle_render::SearchControl::Editor)
        } else {
            accessibility_search_control_from_id(request.target_node)
        };
        let Some(control) = control else {
            return;
        };

        match request.action {
            AccessibilityAction::Focus => ws.search.focused_control = control,
            AccessibilityAction::Click => {
                ws.search.focused_control = control;
                self.activate_search_control(ws, control);
            }
            AccessibilityAction::SetValue if control == kettle_render::SearchControl::Editor => {
                if let Some(ActionData::Value(value)) = request.data {
                    let outcome = ws
                        .search
                        .editor
                        .replace_all(&value, kettle_core::MAX_SEARCH_QUERY_BYTES);
                    if outcome.changed {
                        ws.search.note_edit(std::time::Instant::now());
                    }
                    if outcome.truncated {
                        ws.search.status = kettle_render::SearchStatus::TooLong;
                    }
                }
            }
            AccessibilityAction::ReplaceSelectedText
                if control == kettle_render::SearchControl::Editor =>
            {
                if let Some(ActionData::Value(value)) = request.data {
                    let outcome = ws
                        .search
                        .editor
                        .insert(&value, kettle_core::MAX_SEARCH_QUERY_BYTES);
                    if outcome.changed {
                        ws.search.note_edit(std::time::Instant::now());
                    }
                    if outcome.truncated {
                        ws.search.status = kettle_render::SearchStatus::TooLong;
                    }
                }
            }
            AccessibilityAction::SetTextSelection
                if control == kettle_render::SearchControl::Editor =>
            {
                if let Some(ActionData::SetTextSelection(selection)) = request.data
                    && selection.anchor.node == ACCESSIBILITY_SEARCH_TEXT_ID
                    && selection.focus.node == ACCESSIBILITY_SEARCH_TEXT_ID
                {
                    ws.search.editor.set_character_selection(
                        selection.anchor.character_index,
                        selection.focus.character_index,
                    );
                }
            }
            _ => return,
        }
        if ws.search.open {
            self.sync_search_editor_scroll(ws);
        }
        if let Some(window) = &ws.window {
            window.request_redraw();
        }
    }
}

pub(super) fn media_receipt_nodes(
    receipt: &kettle_render::MediaPasteReceiptOverlay,
    geometry: kettle_render::MediaPasteReceiptGeometry,
) -> Vec<(NodeId, Node)> {
    let mut nodes = Vec::with_capacity(2);
    let label = media_receipt_accessibility_label(&receipt.kind, receipt.remote, &receipt.tr);
    let mut node = Node::new(Role::Button);
    node.set_label(label);
    node.set_description(receipt.tr.text(if receipt.openable {
        kettle_i18n::Text::ReceiptA11yOpenImage
    } else if matches!(
        receipt.kind,
        kettle_render::MediaPasteReceiptKind::Video { .. }
    ) {
        kettle_i18n::Text::ReceiptA11yHideVideo
    } else {
        kettle_i18n::Text::ReceiptA11yDismiss
    }));
    node.set_live(accesskit::Live::Polite);
    node.add_action(AccessibilityAction::Click);
    // A queued Dismiss must never turn into Open if the worker recovers.
    if receipt.openable {
        let (x, y, _, height) = geometry.rect;
        node.set_bounds(accessibility_rect((
            x,
            y,
            (geometry.dismiss_rect.0 - x).max(0.0),
            height,
        )));
        nodes.push((ACCESSIBILITY_MEDIA_RECEIPT_ID, node));
        node = Node::new(Role::Button);
        node.set_label(receipt.tr.text(kettle_i18n::Text::ReceiptA11yDismiss));
        node.add_action(AccessibilityAction::Click);
        node.set_bounds(accessibility_rect(geometry.dismiss_rect));
    } else {
        node.set_bounds(accessibility_rect(geometry.rect));
    }
    nodes.push((ACCESSIBILITY_MEDIA_RECEIPT_DISMISS_ID, node));
    nodes
}

pub(super) fn update_toast_nodes(
    toast: &kettle_render::UpdateToastOverlay,
    dismiss: &str,
) -> Vec<(NodeId, Node)> {
    let mut nodes = Vec::with_capacity(3);
    let mut status = Node::new(Role::Status);
    status.set_label(toast.message.clone());
    status.set_live(accesskit::Live::Polite);
    nodes.push((ACCESSIBILITY_UPDATE_STATUS_ID, status));
    for (id, label, rect) in [
        (
            ACCESSIBILITY_UPDATE_DETAILS_ID,
            toast.details.clone(),
            toast.geometry.details,
        ),
        (
            ACCESSIBILITY_UPDATE_DISMISS_ID,
            dismiss.to_string(),
            toast.geometry.close,
        ),
    ] {
        let mut node = Node::new(Role::Button);
        node.set_label(label);
        node.add_action(AccessibilityAction::Click);
        node.add_action(AccessibilityAction::Focus);
        node.set_bounds(accesskit::Rect::new(
            rect.0 as f64,
            rect.1 as f64,
            (rect.0 + rect.2) as f64,
            (rect.1 + rect.3) as f64,
        ));
        nodes.push((id, node));
    }
    nodes
}

pub(super) const ACCESSIBILITY_ROOT_ID: NodeId = NodeId(0);
const ACCESSIBILITY_PANE_ID_MASK: u64 = 1 << 63;
const ACCESSIBILITY_TEXT_ID_MASK: u64 = (1 << 63) | (1 << 62);
const ACCESSIBILITY_TERMINAL_ROW_ID_MASK: u64 = 1 << 55;
const ACCESSIBILITY_SEARCH_ID_MASK: u64 = 1 << 61;
pub(super) const ACCESSIBILITY_SEARCH_CONTAINER_ID: NodeId = NodeId(ACCESSIBILITY_SEARCH_ID_MASK);
const ACCESSIBILITY_SEARCH_TEXT_ID: NodeId = NodeId(ACCESSIBILITY_SEARCH_ID_MASK | 16);
/// The find bar's one status: its count and its search status. (17 was a
/// second status node, unnamed while the count spoke for it.)
const ACCESSIBILITY_SEARCH_COUNT_ID: NodeId = NodeId(ACCESSIBILITY_SEARCH_ID_MASK | 18);
const ACCESSIBILITY_COMPLETION_ID_MASK: u64 = 1 << 60;
pub(super) const ACCESSIBILITY_COMPLETION_CONTAINER_ID: NodeId =
    NodeId(ACCESSIBILITY_COMPLETION_ID_MASK);
pub(super) const ACCESSIBILITY_MEDIA_RECEIPT_ID: NodeId = NodeId(1 << 59);
/// The transient update status.
const ACCESSIBILITY_UPDATE_STATUS_ID: NodeId = NodeId((1 << 59) + 2);
pub(super) const ACCESSIBILITY_UPDATE_DETAILS_ID: NodeId = NodeId((1 << 59) + 3);
pub(super) const ACCESSIBILITY_UPDATE_DISMISS_ID: NodeId = NodeId((1 << 59) + 4);
pub(super) const ACCESSIBILITY_MEDIA_RECEIPT_DISMISS_ID: NodeId = NodeId((1 << 59) | 1);
/// The font size chip's live region.
const ACCESSIBILITY_FONT_SIZE_ID: NodeId = NodeId((1 << 59) + 5);

/// The live regions an `Overlay` brings to the tree on its own: the font
/// size chip's comes and goes, and changes text, with no other change to the
/// tree, so the tree must rebuild when it does.
pub(super) fn overlay_live_region_key(overlay: &Overlay) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    overlay.resize_overlay_text.hash(&mut hasher);
    hasher.finish()
}

/// A polite live region that says what the font size chip shows, so a
/// screen reader hears the new size and grid as the chip appears.
///
/// Screen readers speak a live region when its content changes. A chip
/// shown again with the same caption while this node is still in the tree
/// (another step at the 5 or 72 size limit, say) leaves its label as it was,
/// so it is not spoken again; the painted chip still shows. That is accepted:
/// the size did not change. Not yet checked live with VoiceOver or Orca.
pub(super) fn font_size_chip_node(label: &str) -> (NodeId, Node) {
    let mut status = Node::new(Role::Status);
    status.set_label(label.to_owned());
    status.set_live(accesskit::Live::Polite);
    (ACCESSIBILITY_FONT_SIZE_ID, status)
}

/// A line of static text that every screen reader reads as `text`. AccessKit
/// names a `Role::Label` from its value on AT-SPI and UI Automation, and macOS
/// shows its label as the text's value, so it carries both: with the label
/// alone, Orca and Narrator hear an empty name.
pub(super) fn static_text_node(text: impl Into<String>) -> Node {
    let text = text.into();
    let mut node = Node::new(Role::Label);
    node.set_label(text.clone());
    node.set_value(text);
    node
}
pub(super) const ACCESSIBILITY_MODAL_ID_MASK: u64 = 1 << 58;
/// Nodes bound to what they act on take an id made from that target, not
/// from their place in a list: a picker option (its label), a quick-select
/// label (its label, pane, cell and text), the hovered link (its target and
/// bounds). A request an adapter queued against an earlier tree then names
/// nothing once the view changes, where a place-based id would name whatever
/// now sits in that place, and is dropped. Above every modal kind's ids.
const ACCESSIBILITY_BOUND_ID_MASK: u64 = ACCESSIBILITY_MODAL_ID_MASK | (1 << 57);
/// The bits of a bound id below its class.
const ACCESSIBILITY_BOUND_KEY_BITS: u32 = 52;

/// What a bound id is bound to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BoundTarget {
    PickerOption = 0,
    Hint = 1,
    Link = 2,
    PickerChoose = 3,
    SettingsChange = 4,
    CommandMark = 5,
}

/// The id of the node of `class` bound to `key`. Different keys share an id
/// only by a 52-bit hash collision.
fn accessibility_bound_id(class: BoundTarget, key: impl std::hash::Hash) -> NodeId {
    use std::hash::Hasher as _;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut hasher);
    NodeId(
        ACCESSIBILITY_BOUND_ID_MASK
            | ((class as u64) << ACCESSIBILITY_BOUND_KEY_BITS)
            | (hasher.finish() & ((1 << ACCESSIBILITY_BOUND_KEY_BITS) - 1)),
    )
}

/// Whether `id` is a bound id of `class`.
pub(super) fn accessibility_bound_class(id: NodeId, class: BoundTarget) -> bool {
    id.0 >> ACCESSIBILITY_BOUND_KEY_BITS
        == (ACCESSIBILITY_BOUND_ID_MASK >> ACCESSIBILITY_BOUND_KEY_BITS) | class as u64
}

/// What a screen reader hears as a picker row's name: its whole name, not
/// the label fitted to the panel.
pub(super) fn picker_row_name(row: &ContextMenuRow) -> &str {
    row.a11y_name.as_deref().unwrap_or(&row.label)
}

/// The node id of each of a picker's `rows` (of `kind`), `None` for headings
/// and separators: bound to what the row acts on (`ContextMenuRow::a11y_key`,
/// else its whole name) and how many option rows above it share that, so
/// filtering keeps an option's id and never gives it to another result, even
/// one whose fitted label is the same.
pub(super) fn accessibility_picker_option_ids(
    kind: u64,
    rows: &[ContextMenuRow],
) -> Vec<Option<NodeId>> {
    let mut seen: std::collections::HashMap<(bool, &str), usize> = std::collections::HashMap::new();
    rows.iter()
        .map(|row| {
            (!row.heading && !row.separator).then(|| {
                let key = match row.a11y_key.as_deref() {
                    Some(key) => (true, key),
                    None => (false, picker_row_name(row)),
                };
                let occurrence = seen.entry(key).or_default();
                let id =
                    accessibility_bound_id(BoundTarget::PickerOption, (kind, key, *occurrence));
                *occurrence += 1;
                id
            })
        })
        .collect()
}

/// What the open menu's or picker's `rows` add to the accessibility key:
/// what their nodes show, and what a picker option and its Choose button are
/// bound to and named for (`a11y_key`, `a11y_name`). A reload that changes
/// only an SSH host's target leaves the painted row as it was but gives its
/// option and Choose button new ids, and must still republish the tree.
pub(super) fn hash_accessible_menu_rows(
    rows: &[ContextMenuRow],
    hasher: &mut impl std::hash::Hasher,
) {
    use std::hash::Hash as _;
    for row in rows {
        row.label.hash(hasher);
        row.hint.hash(hasher);
        row.a11y_description.hash(hasher);
        row.heading.hash(hasher);
        row.separator.hash(hasher);
        row.enabled.hash(hasher);
        row.toggle.hash(hasher);
        row.a11y_name.hash(hasher);
        row.a11y_key.hash(hasher);
    }
}

/// What an SSH launcher row acts on (`ContextMenuRow::a11y_key`): the host
/// it connects to or removes, the target it connects to or saves. A
/// placeholder acts on nothing.
pub(super) fn ssh_row_a11y_key(
    row: SshRow,
    query: &str,
    hosts: &[(String, String)],
    imported: &[String],
) -> Option<String> {
    let host = |index: usize| {
        hosts
            .get(index)
            .map(|(name, target)| format!("{name}\0{target}"))
    };
    match row {
        SshRow::Configured(index) => host(index).map(|host| format!("host\0{host}")),
        SshRow::Imported(index) => imported
            .get(index)
            .map(|alias| format!("imported\0{alias}")),
        SshRow::ConnectTyped => Some(format!("connect\0{}", query.trim())),
        SshRow::SaveTyped => Some(format!("save\0{}", query.trim())),
        SshRow::Remove(index) => host(index).map(|host| format!("remove\0{host}")),
        SshRow::Placeholder => None,
    }
}

/// The key that changes a Settings row of `control` as its Change button
/// does: Space toggles a switch, cycles a choice, or starts editing a number
/// or text row. `None` for any other value row.
pub(super) fn settings_change_key(control: kettle_render::SettingsControl) -> Option<&'static str> {
    use kettle_render::SettingsControl;
    match control {
        SettingsControl::Toggle(_)
        | SettingsControl::Choice
        | SettingsControl::Number
        | SettingsControl::Text => Some("Space"),
        SettingsControl::Value => None,
    }
}

/// The id of the Change button for the Settings `row`: bound to its
/// category and label, so a press queued for one row never changes another.
pub(super) fn accessibility_settings_change_id(row: &kettle_render::SettingsRow) -> NodeId {
    accessibility_bound_id(BoundTarget::SettingsChange, (row.category, &row.label))
}

/// The id of the Choose button that acts on the option whose id is `option`.
pub(super) fn accessibility_picker_choose_id(option: NodeId) -> NodeId {
    accessibility_bound_id(BoundTarget::PickerChoose, option.0)
}

/// The node id of a quick-select label: bound to the label, the pane and
/// cell it sits on and what it points at, so a label of an earlier quick
/// select, or of text that has since moved, names nothing. A card's target
/// is its cell, never its nonce. `preview` is the quick select's purpose
/// (`WindowState::hint_preview`): a label of one opened to preview is not
/// one of a plain quick select's, as acting on it does something else.
pub(super) fn accessibility_hint_id(target: &HintTarget, preview: bool) -> NodeId {
    let what = match &target.what {
        HintWhat::Text { kind, text, .. } => (*kind as u8, text.as_str()),
        HintWhat::Card(_) => (u8::MAX, ""),
    };
    accessibility_bound_id(
        BoundTarget::Hint,
        (
            &target.label,
            target.pane,
            target.row,
            target.col,
            what,
            preview,
        ),
    )
}

/// The node id of a hovered link: bound to the target its status names and
/// where the link is painted, so a press queued for one link never opens
/// another under the pointer by then.
pub(super) fn accessibility_link_id(status: &kettle_render::PaneStatus) -> NodeId {
    let bounds = status.link_bounds.unwrap_or(status.rect);
    accessibility_bound_id(
        BoundTarget::Link,
        (
            status.target.as_deref(),
            [bounds.0, bounds.1, bounds.2, bounds.3].map(f32::to_bits),
        ),
    )
}
/// Inline cards on screen, each by its placement's instance number, which
/// stays below this bit; never by its nonce.
pub(super) const ACCESSIBILITY_CARD_ID_MASK: u64 = crate::media::MAX_CARD_INSTANCE;
pub(super) const ACCESSIBILITY_UPDATE_INTERVAL: std::time::Duration =
    std::time::Duration::from_millis(100);

pub(super) fn accessibility_completion_geometry_key(
    completion: &kettle_render::CompletionOverlay,
    cell: (f32, f32),
) -> u64 {
    use std::hash::{Hash as _, Hasher as _};

    fn hash_rect(rect: kettle_render::Rect4, hasher: &mut impl std::hash::Hasher) {
        for component in [rect.0, rect.1, rect.2, rect.3] {
            component.to_bits().hash(hasher);
        }
    }

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    if let Some(rect) = kettle_render::completion_overlay_rect(completion, cell) {
        true.hash(&mut hasher);
        hash_rect(rect, &mut hasher);
    } else {
        false.hash(&mut hasher);
    }
    for (index, rect) in kettle_render::completion_overlay_row_rects(completion, cell) {
        index.hash(&mut hasher);
        hash_rect(rect, &mut hasher);
    }
    hasher.finish()
}

pub(super) fn accessibility_pane_id(pane_id: u64) -> NodeId {
    NodeId::from(ACCESSIBILITY_PANE_ID_MASK | pane_id)
}

pub(super) fn next_terminal_accessibility_row_id() -> NodeId {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let id = NEXT
        .try_update(
            std::sync::atomic::Ordering::Relaxed,
            std::sync::atomic::Ordering::Relaxed,
            |next| {
                next.checked_add(1)
                    .filter(|next| *next < ACCESSIBILITY_TERMINAL_ROW_ID_MASK)
            },
        )
        .expect("terminal accessibility node IDs exhausted");
    NodeId(ACCESSIBILITY_TERMINAL_ROW_ID_MASK | id)
}

pub(super) fn accessibility_text_id(pane_id: u64) -> NodeId {
    NodeId::from(ACCESSIBILITY_TEXT_ID_MASK | pane_id)
}

/// Word starts for a text run, in characters, from whether each character
/// is whitespace. AccessKit does not find word boundaries itself, and without
/// them a screen reader treats the whole run as one word: Orca's word echo
/// then repeats the line from the prompt to the caret after every word. A word
/// starts at a non-space character that follows a space; trailing spaces stay
/// with the word before them, and a run's first character always starts one.
/// AccessKit indexes words with `u8` and casts a caret's index to `u8` when it
/// looks one up. A caret can sit after a run's last character, at the run's
/// length, so in a run longer than 255 characters it would wrap onto a word
/// near the start. Such a run gets no word starts and stays one word, as before.
pub(super) fn accessibility_word_starts(spaces: impl Iterator<Item = bool>) -> Vec<u8> {
    let spaces: Vec<bool> = spaces.take(usize::from(u8::MAX) + 1).collect();
    if spaces.len() > usize::from(u8::MAX) {
        return Vec::new();
    }
    let mut starts = Vec::new();
    let mut after_space = false;
    for (index, &space) in spaces.iter().enumerate() {
        if index == 0 || (after_space && !space) {
            starts.push(index as u8);
        }
        after_space = space;
    }
    starts
}

pub(super) fn terminal_accessibility_runs(
    text: &str,
    rect: Rect,
    cell_height: f32,
    ids: &[NodeId],
) -> Vec<(NodeId, Node)> {
    let (x, y, width, height) = rect;
    let mut lines: Vec<_> = text.split_inclusive('\n').collect();
    if lines.is_empty() {
        lines.push("");
    }
    lines
        .into_iter()
        .zip(ids.iter().copied())
        .enumerate()
        .map(|(row, (line, id))| {
            let mut node = Node::new(Role::TextRun);
            node.set_value(line);
            node.set_character_lengths(
                line.chars()
                    .map(|character| character.len_utf8() as u8)
                    .collect::<Vec<_>>(),
            );
            node.set_word_starts(accessibility_word_starts(
                line.chars().map(char::is_whitespace),
            ));
            let top = (y + row as f32 * cell_height).min(y + height);
            let bottom = (top + cell_height).min(y + height);
            node.set_bounds(accesskit::Rect::new(
                x as f64,
                top as f64,
                (x + width) as f64,
                bottom as f64,
            ));
            (id, node)
        })
        .collect()
}

/// The find bar's status for assistive technology: one polite live region
/// that says the match count (`count`) and the search's own status (`status`,
/// such as Wrapped or Invalid pattern), whichever of them the bar shows, in
/// that order. It covers both where they are painted, and a bar that shows
/// neither has none, so the region is never left without a name.
pub(super) fn search_status_nodes(
    count: &str,
    status: &str,
    count_rect: kettle_render::Rect4,
    status_rect: kettle_render::Rect4,
) -> Vec<(NodeId, Node)> {
    let parts: Vec<(&str, kettle_render::Rect4)> = [(count, count_rect), (status, status_rect)]
        .into_iter()
        .filter(|(text, _)| !text.is_empty())
        .collect();
    let Some(&(_, first)) = parts.first() else {
        return Vec::new();
    };
    let label = parts
        .iter()
        .map(|(text, _)| *text)
        .collect::<Vec<_>>()
        .join(", ");
    let rect = |(x, y, width, height): kettle_render::Rect4| {
        accesskit::Rect::new(
            f64::from(x),
            f64::from(y),
            f64::from(x + width),
            f64::from(y + height),
        )
    };
    let bounds = parts
        .iter()
        .map(|&(_, at)| at)
        .filter(|at| at.2 > 0.0 && at.3 > 0.0)
        .map(rect)
        .reduce(|all, part| all.union(part))
        .unwrap_or_else(|| rect(first));
    let mut node = Node::new(Role::Status);
    node.set_label(label);
    node.set_live(accesskit::Live::Polite);
    node.set_bounds(bounds);
    vec![(ACCESSIBILITY_SEARCH_COUNT_ID, node)]
}

pub(super) fn completion_accessibility_row(
    candidate: &kettle_render::CompletionOverlayRow,
    selected: bool,
    rect: Rect,
) -> Node {
    let (x, y, width, height) = rect;
    let mut row = Node::new(Role::ListBoxOption);
    row.set_label(if candidate.description.is_empty() {
        candidate.label.clone()
    } else {
        format!("{}, {}", candidate.label, candidate.description)
    });
    row.set_position_in_set(candidate.position);
    if selected {
        row.set_selected(true);
    }
    row.set_bounds(accesskit::Rect::new(
        f64::from(x),
        f64::from(y),
        f64::from(x + width),
        f64::from(y + height),
    ));
    row
}

pub(super) fn accessibility_completion_row_id(position: usize) -> NodeId {
    NodeId(ACCESSIBILITY_COMPLETION_ID_MASK | (position as u64 + 1))
}

fn accessibility_search_control_id(control: kettle_render::SearchControl) -> NodeId {
    let offset = match control {
        kettle_render::SearchControl::Editor => 1,
        kettle_render::SearchControl::Previous => 2,
        kettle_render::SearchControl::Next => 3,
        kettle_render::SearchControl::Wrap => 4,
        kettle_render::SearchControl::Case => 5,
        kettle_render::SearchControl::Invert => 6,
        kettle_render::SearchControl::Close => 7,
        kettle_render::SearchControl::Regex => 8,
    };
    NodeId(ACCESSIBILITY_SEARCH_ID_MASK | offset)
}

fn accessibility_search_control_from_id(id: NodeId) -> Option<kettle_render::SearchControl> {
    kettle_render::SearchControl::ALL
        .into_iter()
        .find(|control| accessibility_search_control_id(*control) == id)
}

/// A terminal pane's AccessKit node before its children and bounds: its
/// name, whether it is read-only and, while broadcast reaches it, what it
/// does with broadcast input as the description (`BroadcastRoles`). A node
/// is built fresh for every tree, so a pane broadcast stops reaching has no
/// description.
pub(crate) fn terminal_pane_node(
    label: String,
    read_only: bool,
    broadcast: kettle_render::PaneBroadcast,
    tr: &kettle_i18n::Translator,
) -> Node {
    let mut node = Node::new(Role::Terminal);
    node.set_label(label);
    if let Some(description) = pane_broadcast_description(broadcast, tr) {
        node.set_description(description);
    }
    if read_only {
        node.set_read_only();
    }
    node
}

/// The pane content sampled for one accessibility publish key.
#[derive(Hash)]
pub(super) struct TerminalPaneContent<'a> {
    title: &'a str,
    read_only: bool,
    output_generation: u64,
    display_offset: Option<usize>,
}

impl<'a> TerminalPaneContent<'a> {
    pub(super) fn capture(pane: &'a Pane) -> Self {
        Self {
            title: &pane.title,
            read_only: pane.read_only,
            output_generation: pane.term.output_generation(),
            display_offset: pane
                .term
                .term
                .lock()
                .ok()
                .map(|term| term.grid().display_offset()),
        }
    }

    pub(super) fn hash_with_role(
        &self,
        broadcast: kettle_render::PaneBroadcast,
        hasher: &mut impl std::hash::Hasher,
    ) {
        use std::hash::Hash;
        self.hash(hasher);
        broadcast.hash(hasher);
    }
}

/// What a screen reader hears for a preview lane: its name, with the item's
/// place on the shelf, title and detail line, and a description that says
/// what the lane last did (`announced`), else when the pixels were released
/// and where keys go.
pub(super) fn media_lane_accessibility(
    lane: &kettle_render::MediaLanePanel,
    tr: &kettle_i18n::Translator,
    announced: Option<&str>,
) -> (String, String) {
    let (index, count) = lane.position;
    let detail = match lane.page.filter(|&(_, pages)| pages > 1) {
        Some((page, pages)) => format!(
            "{} · {} · {}",
            lane.detail,
            if lane.document {
                tr.media_lane_a11y_page(page as u64, pages as u64)
            } else {
                tr.media_lane_a11y_diagram(page as u64, pages as u64)
            },
            lane.sender.text
        ),
        None => format!("{} · {}", lane.detail, lane.sender.text),
    };
    let label = if lane.pin_label.is_some() {
        tr.media_viewer_a11y(index as u64, count as u64, &lane.title, &detail)
    } else {
        tr.media_lane_a11y(index as u64, count as u64, &lane.title, &detail)
    };
    let description = match announced {
        Some(announced) => announced.to_owned(),
        None if lane.image.is_some() || lane.frame.is_some() => lane.hint.clone(),
        None => format!("{} {}", lane.status, lane.hint),
    };
    (label, description)
}

/// The node of `pane`'s lane (`part` 0) or one of its controls.
pub(super) fn accessibility_lane_id(pane: u64, part: u64) -> Option<NodeId> {
    (pane < MAX_LANE_ACCESSIBILITY_PANE && part < LANE_ACCESSIBILITY_PARTS)
        .then(|| NodeId(ACCESSIBILITY_LANE_ID_MASK | (pane * LANE_ACCESSIBILITY_PARTS) | part))
}

/// The pane and part a lane node names, if it is a lane's.
pub(super) fn accessibility_lane_part(id: NodeId) -> Option<(u64, u64)> {
    let payload = id.0 & (ACCESSIBILITY_LANE_ID_MASK - 1);
    (id.0 & !(ACCESSIBILITY_LANE_ID_MASK - 1) == ACCESSIBILITY_LANE_ID_MASK).then_some((
        payload / LANE_ACCESSIBILITY_PARTS,
        payload % LANE_ACCESSIBILITY_PARTS,
    ))
}

pub(super) fn accessibility_lane_controls_key(
    lane: &kettle_render::MediaLanePanel,
    geometry: Option<&kettle_render::MediaLaneGeometry>,
) -> u64 {
    use std::hash::{Hash as _, Hasher as _};

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (lane.mode == kettle_render::MediaLaneMode::Source).hash(&mut hasher);
    lane.pin_label.is_some().hash(&mut hasher);
    geometry.is_some().hash(&mut hasher);
    let rect_key =
        |(x, y, width, height): kettle_render::Rect4| [x, y, width, height].map(f32::to_bits);
    if let Some(geometry) = geometry {
        for (part, rect, hit) in lane_controls(geometry) {
            (part, rect.map(rect_key), lane_control_enabled(lane, hit)).hash(&mut hasher);
        }
        geometry.scrubber.map(rect_key).hash(&mut hasher);
        if geometry.scrubber.is_some() {
            lane.scrubber
                .as_ref()
                .map(|bar| (bar.position_ms, bar.duration_ms))
                .hash(&mut hasher);
        }
    }
    hasher.finish()
}

pub(super) fn accessibility_card_id(instance: u64) -> NodeId {
    NodeId(ACCESSIBILITY_CARD_ID_MASK | instance)
}

/// The card instance a node names, if it is a card's.
pub(super) fn accessibility_card_instance(id: NodeId) -> Option<u64> {
    let instance = id.0 & (ACCESSIBILITY_CARD_ID_MASK - 1);
    (id.0 & !(ACCESSIBILITY_CARD_ID_MASK - 1) == ACCESSIBILITY_CARD_ID_MASK && instance != 0)
        .then_some(instance)
}

/// `text` without placeholder sequences. A label built from outside text,
/// such as a sender's path, reaches a screen reader or a control client and
/// must never carry a card's marks.
pub(super) fn without_card_marks(text: String) -> String {
    match kettle_core::strip_placeholders(&text) {
        std::borrow::Cow::Borrowed(_) => text,
        std::borrow::Cow::Owned(stripped) => stripped,
    }
}

/// A card's button for assistive technology: named by its item's title and
/// the viewer's detail line, never by its nonce, at the part of the card on
/// screen. Clicking it opens the item in the viewer.
pub(super) fn card_accessibility_node(
    rect: [f32; 4],
    title: &str,
    detail: &str,
    tr: &kettle_i18n::Translator,
) -> Node {
    let mut node = Node::new(Role::Button);
    node.set_label(without_card_marks(tr.card_a11y(title, detail)));
    node.set_description(tr.text(kettle_i18n::Text::CardA11yOpen));
    node.add_action(AccessibilityAction::Focus);
    node.add_action(AccessibilityAction::Click);
    let [x, y, width, height] = rect;
    node.set_bounds(accesskit::Rect::new(
        f64::from(x),
        f64::from(y),
        f64::from(x + width),
        f64::from(y + height),
    ));
    node
}

/// Dispatch Settings row actions independently of the event loop. The row map
/// comes from the same filtered projection and geometry as the accessible nodes.
///
/// Focus or Click on a row only selects it: the adapters send that Click
/// when a screen reader selects the row too. Only a Click on the selected
/// row's Change button (`change`: its id and the row's field) changes it,
/// through `adjust`, as a left-click on the row does.
pub(super) fn handle_accessibility_action(
    ws: &mut WindowState,
    request: &ActionRequest,
    rows: &[Option<(usize, usize)>],
    change: Option<(NodeId, (usize, usize))>,
    adjust: impl FnOnce(&mut WindowState, usize, usize, i32),
) -> bool {
    if request.target_tree != TreeId::ROOT
        || !matches!(
            request.action,
            AccessibilityAction::Focus | AccessibilityAction::Click
        )
        || ws.confirm_dialog.is_some()
        || ws.context_menu.is_some()
        || ws.palette_input.is_some()
        || ws.theme_picker_input.is_some()
        || ws.settings_text_edit.is_some()
        || ws.settings_nav.as_ref().is_none_or(|nav| nav.capturing)
    {
        return false;
    }
    if let Some((id, (cat, fld))) = change
        && id == request.target_node
    {
        if request.action != AccessibilityAction::Click {
            return false;
        }
        end_modal_composition(ws);
        adjust(ws, cat, fld, 0);
        ws.accessibility_pending = true;
        if let Some(window) = &ws.window {
            window.request_redraw();
        }
        return true;
    }
    let Some((cat, fld)) = request
        .target_node
        .0
        .checked_sub(accessibility_modal_id(5, 2).0)
        .and_then(|index| rows.get(index as usize))
        .copied()
        .flatten()
    else {
        return false;
    };
    end_modal_composition(ws);
    let nav = ws.settings_nav.as_mut().unwrap();
    nav.category = cat;
    nav.field = fld;
    nav.search_focused = false;
    ws.accessibility_pending = true;
    if let Some(window) = &ws.window {
        window.request_redraw();
    }
    true
}

/// Focus or click on a Settings category tab switches to that category,
/// clearing any active search query, matching a pointer click on the sidebar.
pub(super) fn handle_settings_category_accessibility_action(
    ws: &mut WindowState,
    request: &ActionRequest,
    cats: &[crate::settings::Category],
    cfg: &Config,
    tr: &kettle_i18n::Translator,
    projection: &ModalAccessibilityProjection,
) -> bool {
    if request.target_tree != TreeId::ROOT
        || !matches!(
            request.action,
            AccessibilityAction::Focus | AccessibilityAction::Click
        )
        || ws.confirm_dialog.is_some()
        || ws.context_menu.is_some()
        || ws.palette_input.is_some()
        || ws.theme_picker_input.is_some()
        || ws.settings_text_edit.is_some()
        || ws.settings_nav.as_ref().is_none_or(|nav| nav.capturing)
    {
        return false;
    }
    let Some(category) = accessibility_settings_category_index(request.target_node, cats.len())
    else {
        return false;
    };
    if !projection
        .nodes
        .iter()
        .any(|(id, node)| *id == request.target_node && node.supports_action(request.action))
    {
        return false;
    }
    end_modal_composition(ws);
    if let Some(nav) = ws.settings_nav.as_mut() {
        nav.apply_hit(
            cats,
            cfg,
            tr,
            kettle_render::SettingsHit::Category(category),
        );
    }
    ws.accessibility_pending = true;
    if let Some(window) = &ws.window {
        window.request_redraw();
    }
    true
}

pub(super) fn accessibility_modal_id(kind: u64, index: usize) -> NodeId {
    NodeId(ACCESSIBILITY_MODAL_ID_MASK | (kind << 16) | index as u64)
}

/// How many rows of a list placed by index (`accessibility_modal_id(kind,
/// row + 1)`) the tree holds: an index past 16 bits would take the next
/// kind's ids. A menu or quick select longer than this leaves the rest out.
const MODAL_INDEXED_ROWS: usize = (1 << 16) - 1;

pub(super) fn accessibility_confirm_button_index(id: NodeId) -> Option<usize> {
    let first = accessibility_modal_id(1, 1).0;
    let raw = id.0.checked_sub(first)?;
    (raw < (1 << 16) - 1).then_some(raw as usize)
}

/// Whether `id` is the node of a hovered link that `overlay` still shows:
/// the same target, painted in the same place.
pub(super) fn accessibility_link_status(id: NodeId, overlay: &Overlay) -> bool {
    accessibility_bound_class(id, BoundTarget::Link)
        && overlay
            .pane_statuses
            .iter()
            .any(|status| status.target.is_some() && accessibility_link_id(status) == id)
}

/// The quick-select target a hint label's node names, while quick select is
/// open and the label still matches what has been typed; a dimmed label, as
/// a key that does not extend the typed prefix, picks nothing.
pub(super) fn accessibility_hint_target(id: NodeId, ws: &WindowState) -> Option<HintTarget> {
    if ws.confirm_dialog.is_some() || !accessibility_bound_class(id, BoundTarget::Hint) {
        return None;
    }
    let (targets, typed) = ws.hint_state.as_ref()?;
    targets
        .iter()
        .find(|target| accessibility_hint_id(target, ws.hint_preview) == id)
        .filter(|target| target.label.starts_with(typed.as_str()))
        .cloned()
}

/// Give the quick-select labels in `projection` their bound ids
/// (`accessibility_hint_id`) from the window's `targets`, which the overlay's
/// labels follow in order. A label that does not match its target keeps its
/// place id and loses its press, so a press on it names nothing.
fn bind_hint_accessibility(
    projection: &mut ModalAccessibilityProjection,
    overlay: &Overlay,
    targets: &[HintTarget],
    preview: bool,
) {
    let at: std::collections::HashMap<NodeId, usize> = projection
        .nodes
        .iter()
        .enumerate()
        .map(|(position, (id, _))| (*id, position))
        .collect();
    let mut renamed: std::collections::HashMap<NodeId, NodeId> = std::collections::HashMap::new();
    // The projection holds only the labels its ids can number; a place past
    // them would be another node's id (the list's own, at 65,536 labels).
    for (index, hint) in overlay
        .hint_labels
        .iter()
        .enumerate()
        .take(MODAL_INDEXED_ROWS)
    {
        let place = accessibility_modal_id(3, index + 1);
        let Some(&position) = at.get(&place) else {
            continue;
        };
        let (id, node) = &mut projection.nodes[position];
        match targets
            .get(index)
            .filter(|target| target.label == hint.label)
        {
            Some(target) => {
                *id = accessibility_hint_id(target, preview);
                renamed.insert(place, *id);
            }
            None => node.remove_action(AccessibilityAction::Click),
        }
    }
    let container = accessibility_modal_id(3, 0);
    if let Some(&position) = at.get(&container) {
        let list = &mut projection.nodes[position].1;
        let children: Vec<NodeId> = list
            .children()
            .iter()
            .map(|child| renamed.get(child).copied().unwrap_or(*child))
            .collect();
        list.set_children(children);
    }
    if let Some(focus) = projection.focus.as_mut()
        && let Some(bound) = renamed.get(focus)
    {
        *focus = *bound;
    }
}

pub(super) fn accessibility_context_menu_item_index(id: NodeId, ws: &WindowState) -> Option<usize> {
    if ws.confirm_dialog.is_some()
        || ws.palette_input.is_some()
        || ws.theme_picker_input.is_some()
        || ws.layout_picker_input.is_some()
        || ws.global_search_input.is_some()
        || ws.ssh_input.is_some()
    {
        return None;
    }
    let raw = id.0.checked_sub(accessibility_modal_id(2, 1).0)?;
    if raw >= (1 << 16) - 1 {
        return None;
    }
    let index = raw as usize;
    ws.context_menu
        .as_ref()?
        .items
        .get(index)
        .is_some_and(item_is_dispatchable)
        .then_some(index)
}

pub(super) fn modal_accessibility_diagnostic_label<'a>(
    overlay: &'a Overlay,
    id: NodeId,
    node: &'a Node,
) -> Option<&'a str> {
    // Native row names can include values; control diagnostics expose names only.
    if let Some(settings) = overlay.settings.as_ref() {
        for (index, row) in settings.rows.iter().enumerate() {
            if id == accessibility_modal_id(5, index + 2) {
                return Some(row.label.as_str());
            }
        }
        // The Reset button's name holds the row's default value.
        if id == accessibility_settings_reset_id() {
            return Some(settings.reset_label.as_str());
        }
    }
    node.label()
}

/// The modal focus a finished tree of `nodes` can name: the node the modal
/// projection chose while it is still in `nodes`, else the open context
/// menu while that is, else none, so the caller's own default applies.
/// AccessKit rejects a tree whose focus is not one of its nodes, and a pass
/// after the projection can take the chosen node out, as joining a wrapped
/// sentence does with the lines that continue it.
pub(super) fn modal_focus_in_tree(
    focus: Option<NodeId>,
    nodes: &[(NodeId, Node)],
) -> Option<NodeId> {
    let held = |target: &NodeId| nodes.iter().any(|(id, _)| id == target);
    let focus = focus?;
    Some(focus)
        .filter(held)
        .or(Some(accessibility_modal_id(2, 0)).filter(held))
}

pub(super) struct ModalAccessibilityProjection {
    pub(super) roots: Vec<NodeId>,
    pub(super) nodes: Vec<(NodeId, Node)>,
    pub(super) focus: Option<NodeId>,
}

/// Modal kinds that have a text input, as `accessibility_modal_id` takes them.
pub(super) const MODAL_KIND_PALETTE: u64 = 4;
pub(super) const MODAL_KIND_LAYOUTS: u64 = 6;
pub(super) const MODAL_KIND_GLOBAL_SEARCH: u64 = 18;
pub(super) const MODAL_KIND_SSH: u64 = 7;
pub(super) const MODAL_KIND_TITLE: u64 = 8;
pub(super) const MODAL_KIND_THEMES: u64 = 10;
pub(super) const MODAL_KIND_SETTINGS: u64 = 11;
pub(super) const MODAL_KIND_SETTINGS_SEARCH: u64 = 12;
const MODAL_KIND_SETTINGS_GROUP: u64 = 13;
const MODAL_KIND_PALETTE_STATUS: u64 = 14;
const MODAL_KIND_SETTINGS_SECTION: u64 = 16;
/// The Settings dialog's category sidebar tab list and category tabs.
pub(super) const MODAL_KIND_SETTINGS_CATEGORIES: u64 = 17;
/// The Settings dialog's Reset button, for the selected row.
pub(super) const MODAL_KIND_SETTINGS_RESET: u64 = 15;
const MODAL_KIND_PANE_STATUS: u64 = 19;

// Two modal kinds sharing a number would give two nodes one AccessKit id.
const _: () = {
    let kinds = [
        1,
        2,
        3,
        MODAL_KIND_PALETTE,
        5,
        MODAL_KIND_LAYOUTS,
        MODAL_KIND_GLOBAL_SEARCH,
        MODAL_KIND_SSH,
        MODAL_KIND_TITLE,
        MODAL_KIND_THEMES,
        MODAL_KIND_SETTINGS,
        MODAL_KIND_SETTINGS_SEARCH,
        MODAL_KIND_SETTINGS_GROUP,
        MODAL_KIND_PALETTE_STATUS,
        MODAL_KIND_SETTINGS_RESET,
        MODAL_KIND_SETTINGS_SECTION,
        MODAL_KIND_SETTINGS_CATEGORIES,
        MODAL_KIND_PANE_STATUS,
    ];
    let mut i = 0;
    while i < kinds.len() {
        let mut j = i + 1;
        while j < kinds.len() {
            assert!(kinds[i] != kinds[j], "two modal kinds share a number");
            j += 1;
        }
        i += 1;
    }
};

/// The Settings Reset button's node.
pub(super) fn accessibility_settings_reset_id() -> NodeId {
    accessibility_modal_id(MODAL_KIND_SETTINGS_RESET, 0)
}

/// The Settings category index named by `id`, if `id` is one of the
/// sidebar category tabs.
pub(super) fn accessibility_settings_category_index(id: NodeId, count: usize) -> Option<usize> {
    let raw =
        id.0.checked_sub(accessibility_modal_id(MODAL_KIND_SETTINGS_CATEGORIES, 1).0)?;
    let index = usize::try_from(raw).ok()?;
    (index < count).then_some(index)
}
/// Text runs take kinds of their own, above every modal kind, so no row index
/// can reach them.
const MODAL_KIND_TEXT_RUN: u64 = 1 << 8;

pub(super) fn accessibility_modal_text_run_id(kind: u64) -> NodeId {
    accessibility_modal_id(MODAL_KIND_TEXT_RUN | kind, 0)
}

/// The kind of the modal text input that has the keyboard, in
/// `modal_editor`'s precedence.
pub(super) fn accessibility_modal_input_kind(ws: &WindowState) -> Option<u64> {
    if ws.confirm_dialog.is_some() || ws.context_menu.is_some() {
        None
    } else if ws.palette_input.is_some() {
        Some(MODAL_KIND_PALETTE)
    } else if ws.theme_picker_input.is_some() {
        Some(MODAL_KIND_THEMES)
    } else if ws.settings_text_edit.is_some() {
        Some(MODAL_KIND_SETTINGS)
    } else if ws
        .settings_nav
        .as_ref()
        .is_some_and(|nav| nav.search_focused)
    {
        Some(MODAL_KIND_SETTINGS_SEARCH)
    } else if ws.layout_picker_input.is_some() {
        Some(MODAL_KIND_LAYOUTS)
    } else if ws.global_search_input.is_some() {
        Some(MODAL_KIND_GLOBAL_SEARCH)
    } else if ws.ssh_input.is_some() {
        Some(MODAL_KIND_SSH)
    } else {
        ws.editing_title.is_some().then_some(MODAL_KIND_TITLE)
    }
}

pub(super) fn editor_accessibility_run(
    characters: &crate::text_editor::EditorCharacters<'_>,
) -> Node {
    let mut run = Node::new(Role::TextRun);
    let mut value = String::new();
    let mut lengths = Vec::new();
    let mut spaces = Vec::new();
    for grapheme in characters.graphemes() {
        // AccessKit's byte lengths are u8. An oversized cluster stays one
        // selectable unit, represented by a replacement character in AT text.
        let grapheme = if grapheme.len() > u8::MAX as usize {
            "\u{fffd}"
        } else {
            grapheme
        };
        value.push_str(grapheme);
        lengths.push(grapheme.len() as u8);
        spaces.push(grapheme.chars().all(char::is_whitespace));
    }
    run.set_value(value);
    run.set_character_lengths(lengths);
    run.set_word_starts(accessibility_word_starts(spaces.into_iter()));
    run
}

/// Give a modal text input its text as a text run, with the caret or the
/// selection when `field` is that input's projection. AT-SPI exposes text
/// only through text ranges, so without the run Orca announces the field as
/// an empty "entry" whatever it holds.
fn push_text_input_run(
    nodes: &mut Vec<(NodeId, Node)>,
    input: &mut Node,
    run_id: NodeId,
    text: &str,
    field: Option<&kettle_render::TextFieldOverlay>,
) {
    let characters = crate::text_editor::EditorCharacters::new(text);
    let run = editor_accessibility_run(&characters);
    input.set_children([run_id]);
    input.add_action(AccessibilityAction::SetValue);
    input.add_action(AccessibilityAction::ReplaceSelectedText);
    input.add_action(AccessibilityAction::SetTextSelection);
    if let Some(field) = field.filter(|field| field.text == text) {
        let character_index = |byte| characters.index_at(byte);
        let focus = field.cursor_byte;
        let anchor = match field.selection {
            Some((start, end)) if start != end => {
                if focus == start {
                    end
                } else {
                    start
                }
            }
            _ => focus,
        };
        input.set_text_selection(TextSelection {
            anchor: TextPosition {
                node: run_id,
                character_index: character_index(anchor),
            },
            focus: TextPosition {
                node: run_id,
                character_index: character_index(focus),
            },
        });
    }
    nodes.push((run_id, run));
}

/// The theme picker footer's node index. Options take bound ids
/// (`accessibility_picker_option_ids`), so no option reaches these indices.
pub(super) const PICKER_FOOTER_A11Y_INDEX: usize = (1 << 16) - 1;
/// The footer's dark and light sides, as radio buttons, just below it.
const PICKER_SLOT_A11Y_INDEX: [(usize, kettle_render::ThemeSlot); 2] = [
    (PICKER_FOOTER_A11Y_INDEX - 2, kettle_render::ThemeSlot::Dark),
    (
        PICKER_FOOTER_A11Y_INDEX - 1,
        kettle_render::ThemeSlot::Light,
    ),
];
/// The radio group that holds the two sides, below them.
const PICKER_SIDES_A11Y_INDEX: usize = PICKER_FOOTER_A11Y_INDEX - 3;
/// The footer's Contrast button, below the group.
pub(super) const PICKER_CONTRAST_A11Y_INDEX: usize = PICKER_FOOTER_A11Y_INDEX - 4;
/// The SSH launcher's polite status line, after a save, a removal or a failed
/// write. It is the lowest of these fixed indices.
pub(super) const PICKER_STATUS_A11Y_INDEX: usize = PICKER_FOOTER_A11Y_INDEX - 5;

/// Make `selected` the open picker's selection for a screen reader's
/// request, as a key does: the keyboard's bookkeeping (`note_picker_keys`)
/// drops what the pointer left pending, a cancelled hover preview among it, so
/// the theme picker previews the new selection at once. `false` when no
/// picker is open.
pub(super) fn select_accessible_picker_option(ws: &mut WindowState, selected: usize) -> bool {
    let selection = if let Some((_, selection)) = ws.palette_input.as_mut() {
        selection
    } else if let Some(state) = ws.theme_picker_input.as_mut() {
        &mut state.selected
    } else if let Some((_, selection)) = ws.layout_picker_input.as_mut() {
        selection
    } else if let Some((_, selection)) = ws.global_search_input.as_mut() {
        selection
    } else if let Some((_, selection)) = ws.ssh_input.as_mut() {
        selection
    } else {
        return false;
    };
    *selection = selected;
    note_picker_keys(ws);
    true
}

/// The kind of the picker that has the keyboard, as `picker_pointer` finds
/// it, while no menu or confirmation covers it.
pub(super) fn accessibility_picker_kind(ws: &WindowState) -> Option<u64> {
    if ws.confirm_dialog.is_some() || ws.context_menu.is_some() {
        None
    } else if ws.palette_input.is_some() {
        Some(MODAL_KIND_PALETTE)
    } else if ws.theme_picker_input.is_some() {
        Some(MODAL_KIND_THEMES)
    } else if ws.layout_picker_input.is_some() {
        Some(MODAL_KIND_LAYOUTS)
    } else if ws.global_search_input.is_some() {
        Some(MODAL_KIND_GLOBAL_SEARCH)
    } else {
        ws.ssh_input.is_some().then_some(MODAL_KIND_SSH)
    }
}

/// What a screen reader's request on a node of the open picker asks for,
/// with the value the picker's selection then holds (the palette's counts
/// commands, every other picker's rows).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PickerRequest {
    /// Focus or Click on an enabled option: highlight it, as the arrow keys
    /// do. A selection request arrives as this Click too, so it never acts.
    Select(usize),
    /// Click on the Choose button: act on the highlighted result, as Enter.
    Choose(usize),
}

/// The request `action` on `node` makes of the open picker, as `menu` lays
/// it out for this frame, or `None` for a node that is not one of its enabled
/// options or its Choose button. An id bound to a result the picker no longer
/// shows, or a Choose button bound to another result than the highlighted
/// one, is `None`.
pub(super) fn accessibility_picker_request(
    ws: &WindowState,
    menu: &ContextMenu,
    node: NodeId,
    action: AccessibilityAction,
) -> Option<PickerRequest> {
    let kind = accessibility_picker_kind(ws)?;
    let ids = accessibility_picker_option_ids(kind, &menu.rows);
    let selection = |row: usize| {
        let option = kettle_render::menu_row_option(&menu.rows, row)?;
        menu.rows[row]
            .enabled
            .then_some(if kind == MODAL_KIND_PALETTE {
                option
            } else {
                row
            })
    };
    if let Some(row) = ids.iter().position(|id| *id == Some(node)) {
        return matches!(
            action,
            AccessibilityAction::Focus | AccessibilityAction::Click
        )
        .then(|| selection(row))
        .flatten()
        .map(PickerRequest::Select);
    }
    let highlight = menu.highlight;
    let choose = ids
        .get(highlight)
        .copied()
        .flatten()
        .map(accessibility_picker_choose_id);
    (action == AccessibilityAction::Click && choose == Some(node))
        .then(|| selection(highlight))
        .flatten()
        .map(PickerRequest::Choose)
}

/// Whether `node` is the theme picker's Contrast button.
pub(super) fn accessibility_theme_contrast(node: NodeId) -> bool {
    node == accessibility_modal_id(MODAL_KIND_THEMES, PICKER_CONTRAST_A11Y_INDEX)
}

/// The theme picker side whose radio button `node` is, if any.
pub(super) fn accessibility_theme_slot(node: NodeId) -> Option<kettle_render::ThemeSlot> {
    PICKER_SLOT_A11Y_INDEX
        .into_iter()
        .find(|&(index, _)| accessibility_modal_id(MODAL_KIND_THEMES, index) == node)
        .map(|(_, slot)| slot)
}

fn push_picker_accessibility(
    projection: &mut ModalAccessibilityProjection,
    overlay: &Overlay,
    kind: u64,
    label: &str,
    query: &str,
    full_bounds: accesskit::Rect,
    tr: &kettle_i18n::Translator,
) {
    let menu = overlay.context_menu.as_ref();
    let field = overlay.text_field.as_ref();
    let container_id = accessibility_modal_id(kind, 0);
    let input_id = accessibility_modal_id(kind, 1);
    let list_id = accessibility_modal_id(kind, 2);
    let bounds = |(x, y, w, h): kettle_render::Rect4| {
        accesskit::Rect::new(x as f64, y as f64, (x + w) as f64, (y + h) as f64)
    };
    let mut input = Node::new(Role::TextInput);
    if let Some(field) = field {
        input.set_bounds(bounds(field.rect));
        // What the painted placeholder says; never the field's value.
        if !field.placeholder.is_empty() {
            input.set_placeholder(field.placeholder.clone());
        }
    }
    input.set_label(label);
    input.set_value(query);
    push_text_input_run(
        &mut projection.nodes,
        &mut input,
        accessibility_modal_text_run_id(kind),
        query,
        field,
    );
    projection.nodes.push((input_id, input));

    let mut list_children = Vec::new();
    let mut selected = None;
    // Only the painted rows are shown to a screen reader, so the list's own
    // child count is the window, not the results. Every result says where it
    // stands among all of them instead: "3 of 6" after `split`, and out of
    // every command in the empty palette.
    let results = menu.map_or(0, |menu| {
        menu.rows
            .iter()
            .filter(|row| row.enabled && !row.heading && !row.separator)
            .count()
    });
    let mut position = 0;
    if let Some(menu) = menu {
        let ids = accessibility_picker_option_ids(kind, &menu.rows);
        for (index, row) in menu.rows.iter().enumerate() {
            // A heading is not an option: the list stays flat, and the
            // group's name is read after its first command instead. Each
            // option's id is bound to the result (see
            // `accessibility_picker_option_ids`), not to its place.
            let Some(id) = ids[index] else {
                continue;
            };
            let mut option = Node::new(Role::ListBoxOption);
            option.set_label(picker_row_name(row));
            if let Some(rect) = menu.visible_row_rect(index) {
                option.set_bounds(bounds(rect));
            } else {
                option.set_hidden();
            }
            // The painted hint, such as a shortcut or a theme's appearance,
            // unless the row says what to read instead: a palette command's
            // shortcut in words and its description, painted or not.
            match &row.a11y_description {
                Some(description) if !description.is_empty() => {
                    option.set_description(description.clone());
                }
                Some(_) => {}
                None if !row.hint.is_empty() => {
                    option.set_description(row.hint.trim().to_string());
                }
                None => {}
            }
            if row.enabled {
                // Zero-based, unlike ARIA: the AT-SPI adapter adds one.
                option.set_position_in_set(position);
                option.set_size_of_set(results);
                // A press or focus selects the option, as the arrow keys do,
                // and never acts on it: the adapters also turn selecting it
                // (macOS AXSelected and AXPick, AT-SPI Selection, UIA
                // SelectionItem) into this same Click. The Choose button
                // below acts on it.
                option.add_action(AccessibilityAction::Focus);
                option.add_action(AccessibilityAction::Click);
                position += 1;
            } else {
                option.set_disabled();
            }
            // A disabled placeholder is never the selected option: Enter does
            // not act on it, so announcing it as selected would mislead.
            let is_selected = index == menu.highlight && row.enabled;
            option.set_selected(is_selected);
            if is_selected {
                selected = Some((id, index));
            }
            list_children.push(id);
            projection.nodes.push((id, option));
        }
    }
    let mut list = Node::new(Role::ListBox);
    if let Some(menu) = menu {
        list.set_bounds(bounds(menu.rows_rect()));
    }
    list.set_label(tr.picker_a11y_results(label));
    list.set_children(list_children);
    if results > 0 {
        list.set_size_of_set(results);
    }
    projection.nodes.push((list_id, list));

    let mut dialog_children = vec![input_id, list_id];
    // The one node that acts on a result: a button, with no selected state
    // for an adapter to turn a selection into its press, bound to the
    // highlighted result. A line at that row's end, so exploring the row by
    // pointer finds the option.
    if let Some(menu) = menu
        && let Some((option, row)) = selected
    {
        let choose_id = accessibility_picker_choose_id(option);
        let mut button = Node::new(Role::Button);
        button.set_label(tr.picker_a11y_choose(picker_row_name(&menu.rows[row])));
        button.add_action(AccessibilityAction::Click);
        match menu.visible_row_rect(row) {
            Some((x, y, w, h)) => button.set_bounds(bounds((x + w, y, 0.0, h))),
            None => button.set_hidden(),
        }
        projection.nodes.push((choose_id, button));
        dialog_children.push(choose_id);
    }
    // The theme picker's footer reads as one line of text: the painted
    // readout and status, plus what its swatch and marks show.
    if let Some(menu) = menu
        && let Some(footer) = menu.picker_footer.as_ref()
    {
        let footer_id = accessibility_modal_id(kind, PICKER_FOOTER_A11Y_INDEX);
        let mut text = static_text_node(kettle_render::theme_footer_description(footer, tr));
        let (x, y, w, h) = menu.rows_rect();
        text.set_bounds(bounds((x, y + h, w, menu.picker_footer_height())));
        projection.nodes.push((footer_id, text));
        dialog_children.push(footer_id);
        let layout = menu.picker_footer_layout(tr, footer.cell);
        // The Contrast button, over its painted words and rect; a click
        // steps it as a press does.
        let button_id = accessibility_modal_id(kind, PICKER_CONTRAST_A11Y_INDEX);
        let mut button = Node::new(Role::Button);
        button.set_label(kettle_render::contrast_button_text(
            footer.minimum_contrast,
            tr,
        ));
        button.add_action(AccessibilityAction::Click);
        match layout.as_ref().and_then(|layout| layout.contrast_button) {
            Some(rect) => button.set_bounds(bounds(rect)),
            None => button.set_hidden(),
        }
        projection.nodes.push((button_id, button));
        dialog_children.push(button_id);
        // Each side is a radio button in one group: a click edits that
        // side's theme. Its words and bounds are the painter's. A fixed
        // theme has no sides, and no group.
        let chips = layout.map(|layout| layout.slot_chips).unwrap_or_default();
        let sides = kettle_render::theme_footer_slots(footer, tr);
        let mut group_children = Vec::new();
        for (slot, words, editing) in sides {
            let Some((index, _)) = PICKER_SLOT_A11Y_INDEX
                .into_iter()
                .find(|&(_, side)| side == slot)
            else {
                continue;
            };
            let id = accessibility_modal_id(kind, index);
            let mut radio = Node::new(Role::RadioButton);
            radio.set_label(words);
            radio.set_toggled(editing.into());
            radio.add_action(AccessibilityAction::Click);
            match chips.iter().find(|&&(_, side)| side == slot) {
                Some(&(rect, _)) => radio.set_bounds(bounds(rect)),
                None => radio.set_hidden(),
            }
            projection.nodes.push((id, radio));
            group_children.push(id);
        }
        if !group_children.is_empty() {
            let group_id = accessibility_modal_id(kind, PICKER_SIDES_A11Y_INDEX);
            let mut group = Node::new(Role::RadioGroup);
            group.set_label(kettle_render::theme_follow_label(footer.follow, tr));
            if let Some(rect) = chips.iter().map(|&(rect, _)| rect).reduce(|a, b| {
                let x0 = a.0.min(b.0);
                let y0 = a.1.min(b.1);
                let x1 = (a.0 + a.2).max(b.0 + b.2);
                let y1 = (a.1 + a.3).max(b.1 + b.3);
                (x0, y0, x1 - x0, y1 - y0)
            }) {
                group.set_bounds(bounds(rect));
            }
            group.set_children(group_children);
            projection.nodes.push((group_id, group));
            dialog_children.push(group_id);
        }
    }
    let mut dialog = Node::new(Role::Dialog);
    dialog.set_label(label);
    // The picker owns the keyboard and the pointer until it closes.
    dialog.set_modal();
    dialog.set_children(dialog_children);
    dialog.set_bounds(menu.map_or(full_bounds, |menu| bounds(menu.card_rect())));
    projection.roots.push(container_id);
    projection.nodes.push((container_id, dialog));
    if projection.focus.is_none() {
        projection.focus = selected.map(|(id, _)| id).or(Some(input_id));
    }
}

fn palette_profile_accessibility_status(
    overlay: &Overlay,
    ws: &WindowState,
    tr: &kettle_i18n::Translator,
) -> Option<&'static str> {
    (overlay.palette_query.is_some() && ws.palette_profiles.is_none())
        .then(|| tr.text(kettle_i18n::Text::MenuProfilesPending))
}

/// Keep semantic status independent of the header's fitted hint and prefix.
pub(super) fn modal_accessibility_projection_for_window(
    overlay: &Overlay,
    ws: &WindowState,
    surface: (f32, f32),
    metrics: (f32, f32),
    scale_factor: f32,
    tr: &kettle_i18n::Translator,
) -> ModalAccessibilityProjection {
    let mut projection =
        modal_accessibility_projection(overlay, surface, metrics, scale_factor, tr);
    if let Some((targets, _)) = ws.hint_state.as_ref() {
        bind_hint_accessibility(&mut projection, overlay, targets, ws.hint_preview);
    }
    // While a shortcut row captures a chord, keys go to the capture and
    // the Change button's press is refused, so it shows as unavailable.
    if ws.settings_nav.as_ref().is_some_and(|nav| nav.capturing)
        && let Some((_, change)) = projection
            .nodes
            .iter_mut()
            .find(|(id, _)| accessibility_bound_class(*id, BoundTarget::SettingsChange))
    {
        change.set_disabled();
        change.remove_action(AccessibilityAction::Click);
    }
    let Some(status) = palette_profile_accessibility_status(overlay, ws, tr) else {
        return projection;
    };
    let dialog_id = accessibility_modal_id(MODAL_KIND_PALETTE, 0);
    let status_id = accessibility_modal_id(MODAL_KIND_PALETTE_STATUS, 0);
    let Some((_, dialog)) = projection.nodes.iter_mut().find(|(id, _)| *id == dialog_id) else {
        return projection;
    };
    let mut children = dialog.children().to_vec();
    children.push(status_id);
    dialog.set_children(children);
    let input_id = accessibility_modal_id(MODAL_KIND_PALETTE, 1);
    if let Some((_, input)) = projection.nodes.iter_mut().find(|(id, _)| *id == input_id) {
        input.set_description(status);
    }
    let mut node = Node::new(Role::Status);
    node.set_label(status);
    node.set_live(accesskit::Live::Polite);
    projection.nodes.push((status_id, node));
    projection
}

/// The SSH launcher's status line, announced politely as search announces
/// its count, over the hint lane that paints it (the field when a narrow
/// header leaves the lane empty). A child of the launcher's dialog.
fn push_ssh_status_accessibility(
    projection: &mut ModalAccessibilityProjection,
    overlay: &Overlay,
    metrics: (f32, f32),
) {
    let Some(status) = overlay.ssh_status.as_deref() else {
        return;
    };
    let status_id = accessibility_modal_id(MODAL_KIND_SSH, PICKER_STATUS_A11Y_INDEX);
    let mut node = Node::new(Role::Status);
    node.set_label(status);
    node.set_live(accesskit::Live::Polite);
    if let Some((x, y, w, h)) = overlay
        .context_menu
        .as_ref()
        .and_then(kettle_render::ContextMenu::status_rect)
        .or_else(|| {
            overlay.text_field.as_ref().map(|field| {
                let cw = kettle_render::text_field_cell_width(field, metrics.0, metrics.1);
                let lane = kettle_render::text_field_rects(field, cw)[2];
                if lane.2 > 0.0 { lane } else { field.rect }
            })
        })
    {
        node.set_bounds(accesskit::Rect::new(
            x as f64,
            y as f64,
            (x + w) as f64,
            (y + h) as f64,
        ));
    }
    projection.nodes.push((status_id, node));
    let dialog_id = accessibility_modal_id(MODAL_KIND_SSH, 0);
    if let Some((_, dialog)) = projection.nodes.iter_mut().find(|(id, _)| *id == dialog_id) {
        dialog.push_child(status_id);
    }
}

pub(super) fn modal_accessibility_projection(
    overlay: &Overlay,
    surface: (f32, f32),
    metrics: (f32, f32),
    scale_factor: f32,
    tr: &kettle_i18n::Translator,
) -> ModalAccessibilityProjection {
    let full_bounds = accesskit::Rect::new(0.0, 0.0, f64::from(surface.0), f64::from(surface.1));
    let mut projection = ModalAccessibilityProjection {
        roots: Vec::new(),
        nodes: Vec::new(),
        focus: None,
    };

    if let Some(dialog) = overlay.confirm_dialog.as_ref() {
        let layout =
            kettle_render::ConfirmDialogLayout::new(surface, metrics, scale_factor, dialog);
        let bounds = |(x, y, w, h): (f32, f32, f32, f32)| {
            accesskit::Rect::new(x as f64, y as f64, (x + w) as f64, (y + h) as f64)
        };
        let container_id = accessibility_modal_id(1, 0);
        // An access key is set on the node and also said in its description:
        // the AT-SPI adapter does not export key bindings.
        let access_key = |node: &mut Node, key: Option<char>, mut description: Vec<String>| {
            if let Some(key) = key {
                node.set_access_key(key.to_string());
                description.push(tr.confirm_paste_a11y_access_key(&key.to_string()));
            }
            if !description.is_empty() {
                node.set_description(description.join(". "));
            }
        };
        let mut buttons = Vec::with_capacity(dialog.buttons.len());
        for (index, button) in dialog.buttons.iter().enumerate() {
            let id = accessibility_modal_id(1, index + 1);
            let mut node = Node::new(Role::Button);
            node.set_label(button.label.clone());
            if let Some(rect) = layout.buttons.get(index) {
                node.set_bounds(bounds(*rect));
            }
            access_key(&mut node, button.access_key, Vec::new());
            node.add_action(AccessibilityAction::Focus);
            node.add_action(AccessibilityAction::Click);
            buttons.push(id);
            projection.nodes.push((id, node));
        }
        // The link is the stop after the last button and the first child:
        // it is read, and reached with Tab, where it is painted.
        let link = layout.link_stop().and_then(|stop| {
            let detail = dialog.detail.as_ref()?;
            let id = accessibility_modal_id(1, stop + 1);
            let mut node = Node::new(Role::Link);
            node.set_label(detail.link.clone());
            node.set_bounds(bounds(layout.stop_rect(stop)?));
            access_key(
                &mut node,
                detail.link_access_key,
                vec![
                    tr.text(kettle_i18n::Text::ConfirmPasteA11ySettings)
                        .to_string(),
                ],
            );
            node.add_action(AccessibilityAction::Focus);
            node.add_action(AccessibilityAction::Click);
            projection.nodes.push((id, node));
            Some(id)
        });
        let checkbox =
            layout.checkbox_stop().and_then(|stop| {
                let checked = dialog.dont_ask_again?;
                let id = accessibility_modal_id(1, stop + 1);
                let mut cb = Node::new(Role::CheckBox);
                cb.set_label(dialog.dont_ask_again_label.clone().unwrap_or_else(|| {
                    tr.text(kettle_i18n::Text::ConfirmDontAskAgain).to_string()
                }));
                cb.set_toggled(accesskit::Toggled::from(checked));
                cb.set_bounds(bounds(layout.stop_rect(stop)?));
                cb.add_action(AccessibilityAction::Focus);
                cb.add_action(AccessibilityAction::Click);
                projection.nodes.push((id, cb));
                Some(id)
            });
        let mut node = Node::new(Role::AlertDialog);
        node.set_label(dialog.heading.clone());
        node.set_description(match &dialog.detail {
            Some(detail) => detail.description.clone(),
            None => dialog.body.clone(),
        });
        node.set_modal();
        if layout.max_scroll > 0 {
            node.add_action(AccessibilityAction::ScrollUp);
            node.add_action(AccessibilityAction::ScrollDown);
        }
        node.set_children(
            link.into_iter()
                .chain(checkbox)
                .chain(buttons.iter().copied())
                .collect::<Vec<_>>(),
        );
        node.set_bounds(bounds(layout.rect));
        projection.roots.push(container_id);
        projection.nodes.push((container_id, node));
        projection.focus = if link.is_some() && layout.link_stop() == Some(dialog.focus_idx) {
            link
        } else if checkbox.is_some() && layout.checkbox_stop() == Some(dialog.focus_idx) {
            checkbox
        } else {
            buttons
                .get(dialog.focus_idx.min(buttons.len().saturating_sub(1)))
                .copied()
                .or(Some(container_id))
        };
        return projection;
    }

    let picker_open = overlay.palette_query.is_some()
        || overlay.theme_picker_query.is_some()
        || overlay.layout_picker_query.is_some()
        || overlay.global_search_query.is_some()
        || overlay.ssh_query.is_some();
    if !picker_open && let Some(menu) = overlay.context_menu.as_ref() {
        let container_id = accessibility_modal_id(2, 0);
        let mut children = Vec::new();
        let mut highlighted = None;
        for (index, row) in menu.rows.iter().enumerate().take(MODAL_INDEXED_ROWS) {
            if row.separator {
                continue;
            }
            let id = accessibility_modal_id(2, index + 1);
            let node = context_menu_item_node(row, MENU_TOGGLE_MARK_IN_NAME, tr);
            if index == menu.highlight {
                highlighted = Some(id);
            }
            children.push(id);
            projection.nodes.push((id, node));
        }
        let mut node = Node::new(Role::Menu);
        node.set_label(
            menu.a11y_label
                .clone()
                .unwrap_or_else(|| tr.text(kettle_i18n::Text::MenuA11yTerminal).to_string()),
        );
        node.set_children(children);
        node.set_bounds(full_bounds);
        projection.roots.push(container_id);
        projection.nodes.push((container_id, node));
        if projection.focus.is_none() {
            projection.focus = highlighted.or(Some(container_id));
        }
    }

    for (index, status) in overlay.pane_statuses.iter().enumerate() {
        let id = accessibility_modal_id(MODAL_KIND_PANE_STATUS, index);
        let mut node = Node::new(if status.target.is_some() {
            Role::Tooltip
        } else {
            Role::Status
        });
        node.set_label(status.description.clone());
        node.set_live(accesskit::Live::Polite);
        let (x, y, w, h) = status.rect;
        node.set_bounds(accesskit::Rect::new(
            x as f64,
            y as f64,
            (x + w) as f64,
            (y + h) as f64,
        ));
        if let Some(target) = &status.target {
            let link_id = accessibility_link_id(status);
            let mut link = Node::new(Role::Link);
            link.set_label(target.clone());
            // A press opens it as the click the status names does.
            link.add_action(AccessibilityAction::Click);
            link.set_tooltip(status.description.clone());
            link.set_described_by(vec![id]);
            link.set_children(vec![id]);
            if let Some((x, y, w, h)) = status.link_bounds {
                link.set_bounds(accesskit::Rect::new(
                    x as f64,
                    y as f64,
                    (x + w) as f64,
                    (y + h) as f64,
                ));
            }
            projection.roots.push(link_id);
            projection.nodes.push((link_id, link));
        } else {
            projection.roots.push(id);
        }
        projection.nodes.push((id, node));
    }

    if !overlay.hint_labels.is_empty() {
        let container_id = accessibility_modal_id(3, 0);
        let mut children = Vec::with_capacity(overlay.hint_labels.len());
        for (index, hint) in overlay
            .hint_labels
            .iter()
            .enumerate()
            .take(MODAL_INDEXED_ROWS)
        {
            let id = accessibility_modal_id(3, index + 1);
            let mut node = Node::new(Role::ListBoxOption);
            node.set_label(hint.label.clone());
            if let Some(&(x, y, w, h)) = overlay.hint_bounds.get(index) {
                node.set_bounds(accesskit::Rect::new(
                    x as f64,
                    y as f64,
                    (x + w) as f64,
                    (y + h) as f64,
                ));
            }
            if hint.dim {
                node.set_disabled();
            } else {
                // A press acts on the target as typing its label does.
                node.add_action(AccessibilityAction::Click);
            }
            children.push(id);
            projection.nodes.push((id, node));
        }
        let mut node = Node::new(Role::ListBox);
        node.set_label(tr.text(kettle_i18n::Text::HintA11yList));
        if let Some(legend) = overlay
            .pane_statuses
            .iter()
            .find(|status| status.target.is_none())
        {
            node.set_description(legend.description.clone());
        }
        node.set_live(accesskit::Live::Polite);
        node.set_children(children);
        projection.roots.push(container_id);
        projection.nodes.push((container_id, node));
        if projection.focus.is_none() {
            projection.focus = Some(container_id);
        }
    }

    if let Some(query) = overlay.palette_query.as_deref() {
        push_picker_accessibility(
            &mut projection,
            overlay,
            MODAL_KIND_PALETTE,
            tr.text(kettle_i18n::Text::PickerA11yPalette),
            query,
            full_bounds,
            tr,
        );
    }
    if let Some(query) = overlay.theme_picker_query.as_deref() {
        push_picker_accessibility(
            &mut projection,
            overlay,
            MODAL_KIND_THEMES,
            overlay.text_field.as_ref().map_or(
                tr.text(kettle_i18n::Text::PickerA11yThemes),
                |field| {
                    field
                        .prefix
                        .trim_matches([' ', kettle_render::THEME_PICKER_ICON, ':'])
                },
            ),
            query,
            full_bounds,
            tr,
        );
    }

    if let Some(settings) = overlay.settings.as_ref() {
        let container_id = accessibility_modal_id(5, 0);
        let list_id = accessibility_modal_id(5, 1);
        let layout =
            kettle_render::settings_layout(settings, metrics, surface, metrics.0, scale_factor);
        let bounds = |r: kettle_render::Rect4| {
            accesskit::Rect::new(
                r.0 as f64,
                r.1 as f64,
                (r.0 + r.2) as f64,
                (r.1 + r.3) as f64,
            )
        };
        let search_id = accessibility_modal_id(MODAL_KIND_SETTINGS_SEARCH, 1);
        let mut search = Node::new(Role::TextInput);
        search.set_label(tr.text(kettle_i18n::Text::SettingsA11ySearch));
        search.set_value(settings.search_query.clone());
        search.set_bounds(bounds(layout.search_rect));
        search.add_action(AccessibilityAction::Focus);
        search.add_action(AccessibilityAction::SetValue);
        search.add_action(AccessibilityAction::ReplaceSelectedText);
        let field = if settings.search_focused {
            overlay.text_field.as_ref()
        } else {
            None
        };
        push_text_input_run(
            &mut projection.nodes,
            &mut search,
            accessibility_modal_text_run_id(MODAL_KIND_SETTINGS_SEARCH),
            &settings.search_query,
            field,
        );
        projection.nodes.push((search_id, search));
        if settings.search_focused && projection.focus.is_none() {
            projection.focus = Some(search_id);
        }
        // Where each row is painted. A row scrolled out of the panel stays
        // in the tree, so a screen reader's cursor can still reach it, as a
        // line along the edge of the rows it left by; focusing it scrolls it
        // into view. Only a panel with no room for any row hides them.
        let painted = layout.rows.first().zip(layout.rows.last());
        let top = painted.map(|(first, _)| {
            layout
                .groups
                .iter()
                .map(|(_, heading)| heading.1)
                .fold(first.rect.1, f32::min)
        });
        let row_rect = |index: usize| -> Option<kettle_render::Rect4> {
            if let Some(geometry) = layout.rows.iter().find(|r| r.index == index) {
                return Some(geometry.rect);
            }
            let (first, last) = painted?;
            let (x, _, width, _) = first.rect;
            Some(if index < first.index {
                (x, top?, width, 0.0)
            } else {
                (x, last.rect.1 + last.rect.3, width, 0.0)
            })
        };
        let mut children = Vec::with_capacity(settings.rows.len());
        for (index, row) in settings.rows.iter().enumerate() {
            if index == settings.focused_row
                && !settings.search_focused
                && !picker_open
                && overlay.edit_title.is_none()
                && let Some(field) = overlay.text_field.as_ref()
            {
                let id = accessibility_modal_id(MODAL_KIND_SETTINGS, 1);
                let mut input = Node::new(Role::TextInput);
                input.set_label(row.label.clone());
                input.set_value(field.text.clone());
                input.set_description(row.description.clone());
                let (x, y, width, height) = field.rect;
                input.set_bounds(accesskit::Rect::new(
                    x as f64,
                    y as f64,
                    (x + width) as f64,
                    (y + height) as f64,
                ));
                push_text_input_run(
                    &mut projection.nodes,
                    &mut input,
                    accessibility_modal_text_run_id(MODAL_KIND_SETTINGS),
                    &field.text,
                    Some(field),
                );
                children.push(id);
                projection.nodes.push((id, input));
                continue;
            }
            let id = accessibility_modal_id(5, index + 2);
            let mut node = settings_row_node(row, SETTINGS_ROW_SPEECH);
            match row_rect(index) {
                Some(rect) => node.set_bounds(bounds(rect)),
                None => node.set_hidden(),
            }
            if row.disabled {
                node.set_disabled();
            } else if !node.is_hidden() {
                node.add_action(AccessibilityAction::Focus);
                node.add_action(AccessibilityAction::Click);
            }
            node.set_selected(index == settings.focused_row);
            // Its place among every row, sections and categories included.
            // Zero-based, unlike ARIA: the AT-SPI and UIA adapters add one,
            // and read the size from the list.
            node.set_position_in_set(index);
            node.set_size_of_set(settings.rows.len());
            children.push(id);
            projection.nodes.push((id, node));
        }
        let mut list = Node::new(Role::ListBox);
        list.set_label(tr.text(kettle_i18n::Text::SettingsA11yFields));
        if !settings.rows.is_empty() {
            list.set_size_of_set(settings.rows.len());
        }
        if !settings.searching() && settings.rows.iter().all(|row| row.group.is_empty()) {
            list.set_children(children.clone());
        } else if !settings.searching() {
            let mut groups = Vec::new();
            let mut first = 0;
            while first < settings.rows.len() {
                let name = &settings.rows[first].group;
                let end = (first + 1..settings.rows.len())
                    .find(|&i| settings.rows[i].group != *name)
                    .unwrap_or(settings.rows.len());
                let id = accessibility_modal_id(MODAL_KIND_SETTINGS_SECTION, groups.len());
                let mut group = Node::new(Role::Group);
                group.set_label(name.clone());
                group.set_children(children[first..end].to_vec());
                if let Some(rect) = layout
                    .groups
                    .iter()
                    .find(|(row, _)| *row >= first && *row < end)
                    .map(|(_, rect)| *rect)
                    .or_else(|| row_rect(first))
                {
                    group.set_bounds(bounds(rect));
                }
                projection.nodes.push((id, group));
                groups.push(id);
                first = end;
            }
            list.set_children(groups);
        } else if settings.rows.is_empty() {
            let id = accessibility_modal_id(MODAL_KIND_SETTINGS_GROUP, 0);
            let mut empty = static_text_node(tr.text(kettle_i18n::Text::SettingsNoMatches));
            empty.set_bounds(bounds(layout.empty_rect));
            projection.nodes.push((id, empty));
            list.set_children([id]);
        } else {
            let mut groups = Vec::new();
            for (category, name) in settings.categories.iter().enumerate() {
                let members: Vec<_> = settings
                    .rows
                    .iter()
                    .enumerate()
                    .filter(|(_, row)| row.category == category)
                    .map(|(i, _)| children[i])
                    .collect();
                if members.is_empty() {
                    continue;
                }
                let id = accessibility_modal_id(MODAL_KIND_SETTINGS_GROUP, category + 1);
                let mut group = Node::new(Role::Group);
                group.set_label(name.clone());
                group.set_children(members);
                if let Some(rect) = layout
                    .groups
                    .iter()
                    .find(|(first_row, _)| settings.rows[*first_row].category == category)
                    .map(|(_, rect)| *rect)
                    .or_else(|| {
                        let first = settings
                            .rows
                            .iter()
                            .position(|row| row.category == category)?;
                        row_rect(first)
                    })
                {
                    group.set_bounds(bounds(rect));
                }
                projection.nodes.push((id, group));
                groups.push(id);
            }
            list.set_children(groups);
        }
        projection.nodes.push((list_id, list));
        let mut dialog_children = vec![search_id];
        if !settings.categories.is_empty() {
            let tablist_id = accessibility_modal_id(MODAL_KIND_SETTINGS_CATEGORIES, 0);
            let mut tab_ids = Vec::with_capacity(settings.categories.len());
            let list_bounds = layout
                .category_rects
                .iter()
                .flatten()
                .copied()
                .map(bounds)
                .reduce(|a, b| a.union(b));
            for (index, name) in settings.categories.iter().enumerate() {
                let id = accessibility_modal_id(MODAL_KIND_SETTINGS_CATEGORIES, index + 1);
                let mut tab = Node::new(Role::Tab);
                tab.set_label(name.clone());
                tab.set_selected(settings.highlighted_category() == Some(index));
                tab.set_position_in_set(index);
                tab.set_size_of_set(settings.categories.len());
                if let Some(list) = list_bounds {
                    // Like rows, offscreen tabs stay reachable at the edge they left.
                    let rect = layout.category_rects[index].map(bounds).unwrap_or_else(|| {
                        let before = index < settings.active_category;
                        if layout.sidebar_rect.is_some() {
                            let y = if before { list.y0 } else { list.y1 };
                            accesskit::Rect::new(list.x0, y, list.x1, y)
                        } else {
                            let x = if before { list.x0 } else { list.x1 };
                            accesskit::Rect::new(x, list.y0, x, list.y1)
                        }
                    });
                    tab.set_bounds(rect);
                    tab.add_action(AccessibilityAction::Focus);
                    tab.add_action(AccessibilityAction::Click);
                } else {
                    tab.set_hidden();
                }
                projection.nodes.push((id, tab));
                tab_ids.push(id);
            }
            let mut tablist = Node::new(Role::TabList);
            tablist.set_label(tr.text(kettle_i18n::Text::SettingsA11yCategories));
            tablist.set_size_of_set(settings.categories.len());
            tablist.set_children(tab_ids);
            if let Some(rect) = list_bounds {
                tablist.set_bounds(rect);
            } else {
                tablist.set_hidden();
            }
            projection.nodes.push((tablist_id, tablist));
            dialog_children.push(tablist_id);
        }
        dialog_children.push(list_id);
        // One Change button, for the selected row: the node that changes it,
        // as a left-click on the row does. A row has a selected state, and the adapters turn
        // selecting it into the Click a press sends, so a row's own Click
        // only selects it. The button has none, is bound to the row and
        // covers its painted control. The inline editor, when open, is the
        // row's control instead.
        let editing = !settings.search_focused
            && !picker_open
            && overlay.edit_title.is_none()
            && overlay.text_field.is_some();
        if !settings.search_focused
            && !editing
            && let Some(row) = settings.rows.get(settings.focused_row)
            && !row.disabled
        {
            let id = accessibility_settings_change_id(row);
            let mut button = Node::new(Role::Button);
            button.set_label(tr.settings_a11y_change(&row.label));
            // Space does the same to a switch, a choice, a number (opens
            // inline editing), or a text row. Any other value row names no key.
            if let Some(key) = settings_change_key(row.control) {
                button.set_keyboard_shortcut(key);
            }
            button.add_action(AccessibilityAction::Click);
            match layout.rows.iter().find(|r| r.index == settings.focused_row) {
                Some(geometry) => button.set_bounds(bounds(geometry.chip_rect)),
                None => button.set_hidden(),
            }
            projection.nodes.push((id, button));
            dialog_children.push(id);
        }
        // One Reset button, for the selected row, named for that row and
        // its default and unavailable while the row holds it. It follows
        // the selection and the row's value on every update, and works
        // whether or not the narrow panel has room to draw its chip.
        if !settings.search_focused
            && !editing
            && !settings.reset_name.is_empty()
            && let Some(row) = settings.rows.get(settings.focused_row)
            && let Some(enabled) = row.reset
            && !row.disabled
        {
            let id = accessibility_settings_reset_id();
            let mut button = Node::new(Role::Button);
            button.set_label(settings.reset_name.clone());
            button.set_keyboard_shortcut("Delete");
            button.add_action(AccessibilityAction::Click);
            if !enabled {
                button.set_disabled();
            }
            match layout.rows.iter().find(|r| r.index == settings.focused_row) {
                // Where its chip is painted. A panel too narrow for the chip
                // paints none: Reset is then a line at the value control's
                // left edge, where the chip sits when it fits, so exploring
                // by pointer finds the Change button over the control and
                // navigation still reaches Reset.
                Some(geometry) => {
                    let (x, y, _, h) = geometry.chip_rect;
                    button.set_bounds(bounds(
                        geometry.reset.map_or((x, y, 0.0, h), |reset| reset.rect),
                    ));
                }
                None => button.set_hidden(),
            }
            projection.nodes.push((id, button));
            dialog_children.push(id);
        }
        let mut dialog = Node::new(Role::Dialog);
        // Named as its title reads: while a search lists rows from every
        // category, no category is open.
        dialog.set_label(
            match settings
                .highlighted_category()
                .and_then(|index| settings.categories.get(index))
            {
                Some(category) => tr.settings_a11y_dialog(category),
                None if settings.searching() => {
                    tr.settings_a11y_dialog(tr.text(kettle_i18n::Text::SettingsSearchResults))
                }
                None => tr.text(kettle_i18n::Text::SettingsA11yTitle).to_string(),
            },
        );
        dialog.set_modal();
        dialog.set_children(dialog_children);
        dialog.set_bounds(bounds(layout.rect));
        projection.roots.push(container_id);
        projection.nodes.push((container_id, dialog));
        if projection.focus.is_none() {
            projection.focus = children
                .get(settings.focused_row.min(children.len().saturating_sub(1)))
                .copied()
                .or(Some(container_id));
        }
    }

    if let Some(query) = overlay.layout_picker_query.as_deref() {
        push_picker_accessibility(
            &mut projection,
            overlay,
            MODAL_KIND_LAYOUTS,
            tr.text(kettle_i18n::Text::PickerA11yLayouts),
            query,
            full_bounds,
            tr,
        );
    }
    if let Some(query) = overlay.global_search_query.as_deref() {
        push_picker_accessibility(
            &mut projection,
            overlay,
            MODAL_KIND_GLOBAL_SEARCH,
            tr.text(kettle_i18n::Text::PickerA11yFindAll),
            query,
            full_bounds,
            tr,
        );
    }
    if let Some(query) = overlay.ssh_query.as_deref() {
        push_picker_accessibility(
            &mut projection,
            overlay,
            MODAL_KIND_SSH,
            tr.text(kettle_i18n::Text::PickerA11ySsh),
            query,
            full_bounds,
            tr,
        );
        push_ssh_status_accessibility(&mut projection, overlay, metrics);
    }

    if let Some(edit) = overlay.edit_title.as_ref() {
        let container_id = accessibility_modal_id(MODAL_KIND_TITLE, 0);
        let input_id = accessibility_modal_id(MODAL_KIND_TITLE, 1);
        let mut input = Node::new(Role::TextInput);
        input.set_label(edit.label.clone());
        input.set_value(edit.input.clone());
        push_text_input_run(
            &mut projection.nodes,
            &mut input,
            accessibility_modal_text_run_id(MODAL_KIND_TITLE),
            &edit.input,
            overlay.text_field.as_ref(),
        );
        projection.nodes.push((input_id, input));
        let mut dialog = Node::new(Role::Dialog);
        dialog.set_label(edit.label.clone());
        dialog.set_modal();
        dialog.set_children([input_id]);
        dialog.set_bounds(full_bounds);
        projection.roots.push(container_id);
        projection.nodes.push((container_id, dialog));
        if projection.focus.is_none() {
            projection.focus = Some(input_id);
        }
    }

    projection
}

/// How a Settings row's value and a switch's state reach each platform's
/// screen reader, for `settings_row_node`.
#[derive(Clone, Copy, Debug)]
pub(super) struct SettingsRowSpeech {
    /// macOS maps list options to static text and uses the label as AXValue,
    /// hiding a separate string value from the reader, so the name carries
    /// the value.
    pub(super) value_in_name: bool,
    /// AT-SPI exposes a string value only through text ranges, so Orca would
    /// read the row's name alone; there the value also leads the description,
    /// which Orca speaks after the name. Windows reads the value itself.
    pub(super) value_in_description: bool,
    /// A switch's state is the option's checked state, which AT-SPI reports
    /// as checkable and checked. The locked macOS adapter would put that
    /// state in the option's AXValue, where its name is, and leave it
    /// unnamed, so VoiceOver keeps hearing the state as the value in the
    /// name.
    pub(super) checked: bool,
}

/// This platform's [`SettingsRowSpeech`].
pub(super) const SETTINGS_ROW_SPEECH: SettingsRowSpeech = SettingsRowSpeech {
    value_in_name: cfg!(target_os = "macos"),
    value_in_description: cfg!(all(unix, not(target_os = "macos"))),
    checked: !cfg!(target_os = "macos"),
};

/// A Settings row as a list option before its bounds, actions and selection:
/// named for its label, with its value (a choice's current choice, a
/// switch's On or Off) and description as `speech` says, and a switch's
/// state as its checked state where `speech` allows.
pub(super) fn settings_row_node(
    row: &kettle_render::SettingsRow,
    speech: SettingsRowSpeech,
) -> Node {
    let mut node = Node::new(Role::ListBoxOption);
    node.set_label(if speech.value_in_name && !row.value.is_empty() {
        format!("{}, {}", row.label, row.value)
    } else {
        row.label.clone()
    });
    node.set_value(row.value.clone());
    if speech.value_in_description {
        node.set_description(if row.description.is_empty() {
            row.value.clone()
        } else {
            format!("{}. {}", row.value, row.description)
        });
    } else if !row.description.is_empty() {
        node.set_description(row.description.clone());
    }
    if speech.checked
        && let kettle_render::SettingsControl::Toggle(on) = row.control
    {
        node.set_toggled(accesskit::Toggled::from(on));
    }
    node
}

#[derive(Clone)]
struct AccessibilityActivation {
    initial: TreeUpdate,
    proxy: EventLoopProxy<UserEvent>,
    window_seq: u64,
}

impl ActivationHandler for AccessibilityActivation {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        let _ = self.proxy.send_event(UserEvent::AccessibilityActivated {
            window_seq: self.window_seq,
        });
        Some(self.initial.clone())
    }
}

#[derive(Clone)]
struct AccessibilityActions {
    proxy: EventLoopProxy<UserEvent>,
    window_seq: u64,
}

impl ActionHandler for AccessibilityActions {
    fn do_action(&mut self, request: ActionRequest) {
        let _ = self.proxy.send_event(UserEvent::AccessibilityAction {
            window_seq: self.window_seq,
            request,
        });
    }
}

impl DeactivationHandler for AccessibilityActions {
    fn deactivate_accessibility(&mut self) {
        let _ = self.proxy.send_event(UserEvent::AccessibilityDeactivated {
            window_seq: self.window_seq,
        });
    }
}

impl WindowState {
    pub(super) fn deactivate_accessibility(&mut self) {
        self.accessibility_pending = false;
        self.accessibility_output.get_mut().clear();
        self.accessibility_text_rows.get_mut().clear();
        for pane in self.mux.panes.values() {
            if let Ok(mut term) = pane.term.term.lock() {
                term.clear_output_observer();
            }
        }
    }
}

pub(super) fn media_receipt_accessibility_label(
    kind: &kettle_render::MediaPasteReceiptKind,
    remote: bool,
    tr: &kettle_i18n::Translator,
) -> String {
    let mut label = match kind {
        kettle_render::MediaPasteReceiptKind::Image {
            original_width,
            original_height,
        } => tr.receipt_a11y_image(u64::from(*original_width), u64::from(*original_height)),
        kettle_render::MediaPasteReceiptKind::Video {
            extension,
            size,
            count,
            ..
        } if *count > 1 => tr.receipt_a11y_videos(
            *count as u64,
            extension,
            &kettle_render::format_media_size(*size),
        ),
        kettle_render::MediaPasteReceiptKind::Video {
            extension, size, ..
        } => tr.receipt_a11y_video(extension, &kettle_render::format_media_size(*size)),
    };
    if remote {
        label.push_str(", ");
        label.push_str(tr.text(kettle_i18n::Text::ReceiptA11yRemote));
    }
    label
}

/// Whether a toggle row's accessible name keeps the marker it is painted
/// with. On macOS the locked `accesskit_macos` makes check box and radio menu
/// items plain AXMenuItems, sets no AXMenuItemMarkChar, and gives the state
/// only as a boolean AXValue, which VoiceOver is not known to read for a menu
/// item; the marker in the name is what it has always spoken there. AT-SPI
/// and UIA have real checked states, so elsewhere the name drops the marker.
const MENU_TOGGLE_MARK_IN_NAME: bool = cfg!(target_os = "macos");

/// One context-menu row as a menu item. A row that toggles a setting is a
/// check box or radio item with its state, and is named without the marker
/// the label is painted with unless `mark_in_name` keeps it (see
/// [`MENU_TOGGLE_MARK_IN_NAME`]). A shortcut is set as the keyboard shortcut
/// and kept as the description: the locked AccessKit adapters for macOS,
/// AT-SPI and Windows do not pass the shortcut property on, so the
/// description is what VoiceOver, Orca and Narrator read. A row that opens a
/// submenu is marked by [`mark_context_submenu_row`].
fn context_menu_item_node(
    row: &ContextMenuRow,
    mark_in_name: bool,
    tr: &kettle_i18n::Translator,
) -> Node {
    let (role, label) = match row.toggle {
        Some(toggle) => (
            match toggle {
                kettle_render::MenuToggle::Check(_) => Role::MenuItemCheckBox,
                kettle_render::MenuToggle::Radio(_) => Role::MenuItemRadio,
            },
            if mark_in_name {
                row.label.as_str()
            } else {
                row.label
                    .strip_prefix(toggle.marker())
                    .unwrap_or(&row.label)
            },
        ),
        None => (Role::MenuItem, row.label.as_str()),
    };
    let mut node = Node::new(role);
    node.set_label(label);
    if let Some(toggle) = row.toggle {
        node.set_toggled(accesskit::Toggled::from(toggle.is_on()));
    }
    if row.hint == SUBMENU_SIGN {
        mark_context_submenu_row(&mut node, false, tr);
    } else if !row.hint.is_empty() {
        let shortcut = row.hint.trim();
        node.set_keyboard_shortcut(shortcut);
        node.set_description(shortcut);
    }
    if row.enabled {
        node.add_action(AccessibilityAction::Focus);
        node.add_action(AccessibilityAction::Click);
    } else {
        node.set_disabled();
    }
    node
}

/// Mark a menu row that opens a submenu. The popup and expanded states say so
/// to UIA, but the locked AccessKit adapters for AT-SPI and macOS pass neither
/// on, so there the row would be a plain menu item. The row is therefore also
/// described as a submenu, in the UI's language, in place of the ▸ it is
/// painted with. On macOS the description becomes AXHelp, which VoiceOver
/// speaks as a delayed hint while hints are on. On Windows the description is
/// the UIA full description, so it repeats what the ExpandCollapse pattern
/// already says; that duplication is accepted to keep one marking for every
/// platform.
fn mark_context_submenu_row(node: &mut Node, expanded: bool, tr: &kettle_i18n::Translator) {
    node.set_has_popup(accesskit::HasPopup::Menu);
    node.set_expanded(expanded);
    node.set_description(tr.text(kettle_i18n::Text::MenuA11ySubmenu));
}

/// Finish the open menu for assistive technology: bound its rows where they
/// are painted, read a wrapped sentence as one item, and preserve the
/// drill-in path as actual menu/menu-item ancestry.
pub(super) fn nest_context_menu_accessibility(
    projection: &mut ModalAccessibilityProjection,
    ws: &WindowState,
    overlay: &Overlay,
    cell_h: f32,
    tr: &kettle_i18n::Translator,
) {
    let Some(menu) = &ws.context_menu else {
        return;
    };
    let current_id = accessibility_modal_id(2, 0);
    if !projection.nodes.iter().any(|(id, _)| *id == current_id) {
        return;
    }
    if let Some(panel) = overlay.context_menu.as_ref() {
        bound_context_menu_accessibility(projection, panel, cell_h, 2);
    }
    join_wrapped_info_accessibility(projection, &menu.items, 2);
    for (index, item) in menu.items.iter().enumerate() {
        if matches!(
            item,
            ContextMenuItem::Item {
                action: Action::Copy,
                ..
            }
        ) && let Some((_, node)) = projection
            .nodes
            .iter_mut()
            .find(|(id, _)| *id == accessibility_modal_id(2, index + 1))
        {
            node.set_description(selection_hint::selection_gesture_text(
                tr,
                cfg!(target_os = "macos"),
            ));
        }
        if matches!(item, ContextMenuItem::Submenu { .. })
            && let Some((_, node)) = projection
                .nodes
                .iter_mut()
                .find(|(id, _)| *id == accessibility_modal_id(2, index + 1))
        {
            mark_context_submenu_row(node, false, tr);
        }
    }
    let mut child = current_id;
    for (depth, (parent, panel)) in menu
        .drill_stack
        .iter()
        .zip(&overlay.context_menu_parents)
        .enumerate()
        .rev()
    {
        let kind = 40 + depth as u64;
        let mut children = Vec::new();
        for (index, row) in panel.rows.iter().enumerate().take(MODAL_INDEXED_ROWS) {
            if row.separator {
                continue;
            }
            let id = accessibility_modal_id(kind, index + 1);
            let mut item = context_menu_item_node(row, MENU_TOGGLE_MARK_IN_NAME, tr);
            if matches!(
                parent.items.get(index),
                Some(ContextMenuItem::Item {
                    action: Action::Copy,
                    ..
                })
            ) {
                item.set_description(selection_hint::selection_gesture_text(
                    tr,
                    cfg!(target_os = "macos"),
                ));
            }
            if matches!(
                parent.items.get(index),
                Some(ContextMenuItem::Submenu { .. })
            ) {
                mark_context_submenu_row(&mut item, index == parent.highlight, tr);
                if index == parent.highlight {
                    item.set_children(vec![child]);
                }
            }
            children.push(id);
            projection.nodes.push((id, item));
        }
        let menu_id = accessibility_modal_id(kind, 0);
        let mut parent_menu = Node::new(Role::Menu);
        parent_menu.set_children(children);
        projection.nodes.push((menu_id, parent_menu));
        bound_context_menu_accessibility(projection, panel, cell_h, kind);
        join_wrapped_info_accessibility(projection, &parent.items, kind);
        child = menu_id;
    }
    if child != current_id {
        for root in &mut projection.roots {
            if *root == current_id {
                *root = child;
            }
        }
    }
}

/// Give assistive technology a sentence the menu wrapped over several Info
/// rows as one item: the first line's node is named with the whole sentence
/// and covers every line, and the nodes of the lines that continue it leave
/// the tree. A focus on one of those lines, where hovering it puts the
/// highlight, moves to the first. Node ids stay the row index plus one, so
/// the rows after the sentence keep theirs. Run it after the menu of `kind`
/// is bounded.
fn join_wrapped_info_accessibility(
    projection: &mut ModalAccessibilityProjection,
    items: &[ContextMenuItem],
    kind: u64,
) {
    let mut first = 0;
    while first < items.len() {
        let ContextMenuItem::Info {
            label,
            continued: false,
            ..
        } = &items[first]
        else {
            first += 1;
            continue;
        };
        let mut sentence = label.clone();
        let mut end = first + 1;
        while let Some(ContextMenuItem::Info {
            label,
            continued: true,
            ..
        }) = items.get(end)
        {
            sentence.push(' ');
            sentence.push_str(label);
            end += 1;
        }
        if end > first + 1 {
            let lines: Vec<NodeId> = (first..end)
                .map(|index| accessibility_modal_id(kind, index + 1))
                .collect();
            let shown = projection
                .nodes
                .iter()
                .filter(|(id, node)| lines.contains(id) && !node.is_hidden())
                .filter_map(|(_, node)| node.bounds())
                .reduce(|all, line| all.union(line));
            let continuations = &lines[1..];
            projection
                .nodes
                .retain(|(id, _)| !continuations.contains(id));
            if projection
                .focus
                .is_some_and(|focus| continuations.contains(&focus))
            {
                projection.focus = Some(lines[0]);
            }
            for (id, node) in &mut projection.nodes {
                if *id == lines[0] {
                    node.set_label(sentence.clone());
                    if let Some(bounds) = shown {
                        node.set_bounds(bounds);
                        node.clear_hidden();
                    }
                } else if *id == accessibility_modal_id(kind, 0) {
                    let children: Vec<NodeId> = node
                        .children()
                        .iter()
                        .copied()
                        .filter(|child| !continuations.contains(child))
                        .collect();
                    node.set_children(children);
                }
            }
        }
        first = end;
    }
}

fn bound_context_menu_accessibility(
    projection: &mut ModalAccessibilityProjection,
    menu: &ContextMenu,
    cell_h: f32,
    kind: u64,
) {
    let row_h = kettle_render::menu::row_height(cell_h);
    let natural_h: f32 = menu
        .rows
        .iter()
        .map(|row| {
            if row.separator {
                kettle_render::menu::SEP_H
            } else {
                row_h
            }
        })
        .sum();
    let (inset, content_h) =
        kettle_render::menu::scroll_content(natural_h, menu.panel_h_clamped, row_h);
    let mut y = menu.anchor.1 + inset;
    for (index, row) in menu.rows.iter().enumerate().skip(menu.scroll_offset) {
        let h = if row.separator {
            kettle_render::menu::SEP_H
        } else {
            row_h
        };
        if let Some((_, node)) = projection
            .nodes
            .iter_mut()
            .find(|(id, _)| *id == accessibility_modal_id(kind, index + 1))
        {
            if y + h <= menu.anchor.1 + inset + content_h {
                node.set_bounds(accesskit::Rect::new(
                    menu.anchor.0 as f64,
                    y as f64,
                    (menu.anchor.0 + menu.panel_w_clamped) as f64,
                    (y + h) as f64,
                ));
            } else {
                node.set_hidden();
            }
        }
        y += h;
    }
    for index in 0..menu.scroll_offset {
        if let Some((_, node)) = projection
            .nodes
            .iter_mut()
            .find(|(id, _)| *id == accessibility_modal_id(kind, index + 1))
        {
            node.set_hidden();
        }
    }
    if let Some((_, node)) = projection
        .nodes
        .iter_mut()
        .find(|(id, _)| *id == accessibility_modal_id(kind, 0))
    {
        node.set_bounds(accesskit::Rect::new(
            menu.anchor.0 as f64,
            menu.anchor.1 as f64,
            (menu.anchor.0 + menu.panel_w_clamped) as f64,
            (menu.anchor.1 + menu.panel_h_clamped) as f64,
        ));
    }
}

pub(super) fn accessibility_parent_menu_item(
    id: NodeId,
    ws: &WindowState,
) -> Option<(usize, usize)> {
    if ws.confirm_dialog.is_some() {
        return None;
    }
    let menu = ws.context_menu.as_ref()?;
    for (depth, parent) in menu.drill_stack.iter().enumerate() {
        let first = accessibility_modal_id(40 + depth as u64, 1).0;
        if let Some(index) = id.0.checked_sub(first).filter(|index| *index < 65535)
            && parent
                .items
                .get(index as usize)
                .is_some_and(item_is_dispatchable)
        {
            return Some((depth, index as usize));
        }
    }
    None
}

fn accessibility_scrollback_id(pane: u64) -> NodeId {
    NodeId((1 << 52) | pane)
}

/// The pane that carries the "Viewing history" status: the focused pane,
/// while it shows its history instead of its live output. Whether the pane
/// has room for a jump button does not come into it.
pub(super) fn viewing_history_pane(ws: &WindowState) -> Option<u64> {
    let pane = ws.mux.active_focus()?;
    ws.mux
        .panes
        .get(&pane)?
        .term
        .term
        .lock()
        .ok()
        .is_some_and(|term| term.grid().display_offset() > 0)
        .then_some(pane)
}

/// A pane's "Start of kept history" label.
fn accessibility_kept_history_id(pane: u64) -> NodeId {
    NodeId((1 << 48) | (pane << 1))
}

/// A pane's "Viewing history" status. One id per pane whatever its offset,
/// so scrolling further changes nothing a screen reader would speak.
fn accessibility_viewing_history_id(pane: u64) -> NodeId {
    NodeId((1 << 48) | (pane << 1) | 1)
}

/// The AccessKit nodes for a pane's place in its history:
///
/// - the jump button, bounded where it is painted, named for what it does
///   and how far back the view is, with the key bound to the same action as
///   its shortcut;
/// - the "Start of kept history" label, bounded where it is painted and read
///   as the text it shows;
/// - while `viewing_history` (the focused pane is scrolled back), one polite
///   status, "Viewing history". Its id, label and bounds do not depend on
///   the offset, so it is spoken when the pane leaves live output and not
///   again as the view scrolls. Its bounds are an empty rect at the
///   terminal's corner, so exploring the pane by pointer or touch never
///   lands on it in place of the text under it.
pub(super) fn scrollback_accessibility_nodes(
    pane: u64,
    terminal: kettle_render::Rect4,
    pill: Option<&kettle_render::ScrollbackPill>,
    kept: Option<&kettle_render::KeptHistoryLabel>,
    viewing_history: bool,
    tr: &kettle_i18n::Translator,
) -> Vec<(NodeId, Node)> {
    let bounds = |(x, y, w, h): kettle_render::Rect4| {
        accesskit::Rect::new(
            f64::from(x),
            f64::from(y),
            f64::from(x + w),
            f64::from(y + h),
        )
    };
    let mut nodes = Vec::with_capacity(3);
    if let Some(pill) = pill {
        let mut button = Node::new(Role::Button);
        button.set_label(pill.accessible_label.clone());
        if let Some(hint) = &pill.hint {
            button.set_keyboard_shortcut(hint.text.clone());
        }
        button.set_bounds(bounds(pill.rect));
        button.add_action(AccessibilityAction::Click);
        nodes.push((accessibility_scrollback_id(pane), button));
    }
    if let Some(kept) = kept {
        let mut label = static_text_node(kept.label.clone());
        label.set_bounds(bounds(kept.rect));
        nodes.push((accessibility_kept_history_id(pane), label));
    }
    if viewing_history {
        let mut status = Node::new(Role::Status);
        status.set_label(tr.text(kettle_i18n::Text::ScrollbackA11yViewing));
        status.set_live(accesskit::Live::Polite);
        // A point at the terminal's corner: the status is announced, not
        // explored, so pointer and touch exploration over the pane find its
        // text and controls, never this.
        let (x, y, _, _) = terminal;
        status.set_bounds(bounds((x, y, 0.0, 0.0)));
        nodes.push((accessibility_viewing_history_id(pane), status));
    }
    nodes
}

fn accessibility_scrollbar_id(pane: u64) -> NodeId {
    NodeId((1 << 50) | pane)
}

fn accessibility_output_id(pane: u64, serial: u64) -> NodeId {
    NodeId((1 << 49) | (pane << 1) | (serial & 1))
}

/// A pane's output as screen readers have heard it.
#[derive(Clone, Debug, Default)]
pub(crate) struct OutputAnnouncement {
    pub(crate) seen: Option<kettle_core::grid_text::OutputCursor>,
    history: kettle_core::grid_text::OutputHistory,
    pub(crate) text: String,
    pub(crate) serial: u64,
    /// The row a command was last entered on; output starts below it.
    pub(crate) input_row: Option<u64>,
    /// Text has been typed since the last Enter: rows the cursor leaves are
    /// the line being typed wrapping, so they are not read as output.
    pub(crate) typing: bool,
}

impl OutputAnnouncement {
    pub(super) fn update(
        &mut self,
        snapshot: kettle_core::grid_text::OutputSnapshot<'_>,
        focused: bool,
        tr: &kettle_i18n::Translator,
    ) {
        let seen = self.seen.filter(|_| focused && !self.typing);
        let input = self
            .input_row
            .map(|row| snapshot.grid().marked_line_end(row));
        let (now, output) = self.history.read(snapshot, seen, input);
        if input.is_some_and(|row| row < now.row()) {
            self.input_row = None;
        }
        self.seen = Some(now);
        let spoken = output_announcement(&output, tr);
        if !spoken.is_empty() {
            self.text = spoken;
            self.serial = self.serial.wrapping_add(1);
        }
    }
}

/// The most of a batch read out: its last lines.
const OUTPUT_SPOKEN_LINES: usize = 8;
const OUTPUT_SPOKEN_BYTES: usize = 600;

/// Fixed-size meaning of one key or a coalesced batch, without retaining text.
#[derive(Clone, Copy, Default)]
pub(super) struct AccessibilityInput {
    submitted: bool,
    typing: Option<bool>,
}

impl AccessibilityInput {
    pub(super) fn from_key(key: &winit::keyboard::Key, text: Option<&str>) -> Self {
        use winit::keyboard::{Key, NamedKey};
        let submitted = matches!(key, Key::Named(NamedKey::Enter));
        let edits = matches!(
            key,
            Key::Named(NamedKey::Backspace | NamedKey::Delete | NamedKey::Space)
        ) || text.is_some_and(|text| text.chars().any(|c| !c.is_control()));
        Self {
            submitted,
            typing: (submitted || edits).then_some(!submitted),
        }
    }

    pub(super) fn append(&mut self, next: Self) {
        // Coalescing preserves any submitted row and the last meaningful key.
        self.submitted |= next.submitted;
        self.typing = next.typing.or(self.typing);
    }
}

impl App {
    /// Keyboard input reached `recipients`: Enter marks the row the command
    /// was entered on, so its echo is not read back as output; typed text
    /// marks the line as being typed.
    pub(super) fn note_accessibility_input(
        ws: &WindowState,
        recipients: &[u64],
        key: &winit::keyboard::Key,
        text: Option<&str>,
    ) {
        Self::apply_accessibility_input(ws, recipients, AccessibilityInput::from_key(key, text));
    }

    pub(super) fn apply_accessibility_input(
        ws: &WindowState,
        recipients: &[u64],
        input: AccessibilityInput,
    ) {
        let Some(typing) = input.typing else {
            return;
        };
        let mut outputs = ws.accessibility_output.borrow_mut();
        for id in recipients {
            let state = outputs.entry(*id).or_default();
            if input.submitted {
                state.input_row = ws.mux.panes.get(id).and_then(|pane| {
                    pane.term
                        .term
                        .lock()
                        .ok()
                        .map(|mut term| term.mark_cursor_line())
                });
            }
            state.typing = typing;
        }
    }
}

/// The words for a batch of new output: its last lines, bounded, or a count.
pub(super) fn output_announcement(
    output: &kettle_core::grid_text::NewOutput,
    tr: &kettle_i18n::Translator,
) -> String {
    use kettle_core::grid_text::NewOutput;
    match output {
        NewOutput::Many(rows) => tr.a11y_output_lines(*rows),
        NewOutput::Lines(lines) => {
            let mut text = lines[lines.len().saturating_sub(OUTPUT_SPOKEN_LINES)..].join("\n");
            if text.len() > OUTPUT_SPOKEN_BYTES {
                let mut cut = text.len() - OUTPUT_SPOKEN_BYTES;
                while !text.is_char_boundary(cut) {
                    cut += 1;
                }
                text.drain(..cut);
            }
            text
        }
    }
}

/// A pane's place in its scrollback, as a vertical scroll bar: 0 is the
/// oldest kept line at the top, `history` the live bottom, one step a line
/// and one jump a screen.
pub(super) fn scrollback_bar_accessibility_node(
    history: usize,
    offset: usize,
    screen: usize,
    (x, y, width, height): (f32, f32, f32, f32),
    tr: &kettle_i18n::Translator,
) -> Node {
    let mut node = Node::new(Role::ScrollBar);
    node.set_label(tr.text(kettle_i18n::Text::ScrollbackA11yPosition));
    node.set_orientation(accesskit::Orientation::Vertical);
    node.set_min_numeric_value(0.0);
    node.set_max_numeric_value(history as f64);
    node.set_numeric_value(history.saturating_sub(offset) as f64);
    node.set_numeric_value_step(1.0);
    node.set_numeric_value_jump(screen.max(1) as f64);
    node.add_action(AccessibilityAction::Increment);
    node.add_action(AccessibilityAction::Decrement);
    node.add_action(AccessibilityAction::SetValue);
    node.set_bounds(accesskit::Rect::new(
        f64::from(x),
        f64::from(y),
        f64::from(x + width),
        f64::from(y + height),
    ));
    node
}

/// The scroll a request on the scrollback bar asks for. Increment moves a
/// line toward live output, Decrement a line back; SetValue goes to a line.
pub(super) fn scrollback_bar_scroll(
    action: AccessibilityAction,
    data: Option<&ActionData>,
    history: usize,
    offset: usize,
    _screen: usize,
) -> Option<kettle_core::Scroll> {
    use kettle_core::Scroll;
    match (action, data) {
        (AccessibilityAction::Increment, _) if offset > 0 => Some(Scroll::Delta(-1)),
        (AccessibilityAction::Decrement, _) if offset < history => Some(Scroll::Delta(1)),
        (AccessibilityAction::SetValue, Some(ActionData::NumericValue(value)))
            if value.is_finite() =>
        {
            let line = value.round().clamp(0.0, history as f64) as usize;
            let target = history - line;
            let delta = i32::try_from(target as i64 - offset as i64).ok()?;
            (delta != 0).then_some(Scroll::Delta(delta))
        }
        _ => None,
    }
}

/// The node id of each of a pane's command `marks`, in order: bound to the
/// pane, the mark's stable row and how many marks before it share that row,
/// so a tick keeps its id for as long as its row stays in history, as the
/// text rows keep theirs, however often output rebuilds the tree.
pub(super) fn command_mark_accessibility_ids(
    pane_id: u64,
    marks: &[kettle_core::term::CommandMark],
) -> Vec<NodeId> {
    let mut seen = std::collections::HashMap::<u64, usize>::new();
    marks
        .iter()
        .map(|mark| {
            let earlier = seen.entry(mark.row).or_default();
            let id =
                accessibility_bound_id(BoundTarget::CommandMark, (pane_id, mark.row, *earlier));
            *earlier += 1;
            id
        })
        .collect()
}

pub(super) fn command_mark_accessibility_node(
    mark: kettle_core::term::CommandMark,
    rect: [f32; 4],
    tr: &kettle_i18n::Translator,
) -> Node {
    let mut node = Node::new(Role::Comment);
    let code = mark.exit_code.to_string();
    let description = if mark.exit_code == 0 {
        tr.command_mark_a11y_success(&code)
    } else {
        tr.command_mark_a11y_failure(&code)
    };
    node.set_label(description.clone());
    node.set_description(description);
    node.set_bounds(accesskit::Rect::new(
        rect[0] as f64,
        rect[1] as f64,
        (rect[0] + rect[2]) as f64,
        (rect[1] + rect[3]) as f64,
    ));
    node
}

pub(super) fn window_control_accessibility_id(action: kettle_render::WindowControl) -> NodeId {
    use kettle_render::WindowControl as C;
    NodeId(
        (1 << 51)
            | match action {
                C::Minimize => 0,
                C::Maximize | C::Restore => 1,
                C::Close => 2,
            },
    )
}

/// The GNOME header's Find button, beside its window buttons' ids.
pub(super) const ACCESSIBILITY_HEADER_FIND_ID: NodeId = NodeId((1 << 51) | 3);
/// The toolbar that holds the strip's own buttons, beside the tab list.
pub(super) const ACCESSIBILITY_TAB_TOOLBAR_ID: NodeId = NodeId((1 << 51) | 4);
/// The GNOME header's joined split dropdown beside `+`.
pub(super) const ACCESSIBILITY_TAB_SPLIT_MENU_ID: NodeId = NodeId((1 << 51) | 5);
pub(super) const ACCESSIBILITY_TAB_LIST_ID: NodeId = NodeId(1 << 54);
pub(super) const ACCESSIBILITY_TAB_NEW_ID: NodeId = NodeId((1 << 54) | 1);
pub(super) const ACCESSIBILITY_TAB_MENU_ID: NodeId = NodeId((1 << 54) | 2);

/// The action a screen reader's click on one of the strip's own buttons runs.
pub(super) fn tab_button_action(node: NodeId) -> Option<Action> {
    (node == ACCESSIBILITY_TAB_NEW_ID).then_some(Action::NewTab)
}

pub(super) fn accessibility_tab_id(anchor: u64, close: bool) -> NodeId {
    NodeId((1 << 54) | (anchor * 2 + 4) | u64::from(close))
}

fn accessibility_rect(rect: Rect) -> accesskit::Rect {
    accesskit::Rect::new(
        rect.0 as f64,
        rect.1 as f64,
        (rect.0 + rect.2) as f64,
        (rect.1 + rect.3) as f64,
    )
}

/// The tab strip's nodes: a tab list that holds only its tabs, and beside
/// it a toolbar with the strip's own buttons (New tab, the new-tab menu,
/// the GNOME header's Find, main menu and window buttons). Either is left out
/// when it would be empty; `tab_strip_roots` names those that are there, for
/// the window's node.
pub(super) fn tab_accessibility_projection(
    bar: &TabBar,
    anchors: &[u64],
    vertical: bool,
    tr: &kettle_i18n::Translator,
) -> Vec<(NodeId, Node)> {
    if bar.height <= 0.0 {
        return Vec::new();
    }
    let mut nodes = Vec::new();
    let mut tabs = Vec::new();
    let mut controls = Vec::new();
    let menu_open = bar.new_tab_menu_open || bar.linux_new_tab_split_menu_open;
    for seg in bar.segments.iter().filter(|_| !menu_open) {
        let Some(anchor) = anchors.get(seg.idx).copied() else {
            continue;
        };
        let id = accessibility_tab_id(anchor, false);
        let mut tab = Node::new(Role::Tab);
        // The marker a background tab shows is read after its name, as a
        // label: every platform reads labels, not every one descriptions.
        tab.set_label(match seg.activity {
            RenderTabActivity::Normal => seg.title.clone(),
            RenderTabActivity::Output => tr.a11y_tab_new_output(&seg.title),
            RenderTabActivity::Bell => tr.a11y_tab_bell(&seg.title),
            RenderTabActivity::Silent => tr.a11y_tab_output_stopped(&seg.title),
        });
        tab.set_selected(seg.active);
        tab.add_action(AccessibilityAction::Click);
        tab.add_action(AccessibilityAction::Focus);
        if tab_shown(seg) {
            tab.set_bounds(accessibility_rect(seg.rect));
            if seg.close.2 > 0.0 && seg.close.3 > 0.0 {
                let close_id = accessibility_tab_id(anchor, true);
                let mut close = Node::new(Role::Button);
                close.set_label(tr.a11y_tab_close(&seg.title));
                close.add_action(AccessibilityAction::Click);
                close.set_bounds(accessibility_rect(seg.close));
                tab.set_children(vec![close_id]);
                nodes.push((close_id, close));
            }
        }
        nodes.push((id, tab));
        tabs.push(id);
    }
    for (id, rect, label) in [
        (
            ACCESSIBILITY_TAB_NEW_ID,
            bar.new_tab,
            tr.text(kettle_i18n::Text::MenuNewTab),
        ),
        (
            ACCESSIBILITY_TAB_MENU_ID,
            bar.new_tab_menu,
            // In a Kettle-drawn GNOME header bar the menu is the window's
            // primary menu, drawn as one.
            tr.text(if bar.linux_header {
                kettle_i18n::Text::A11yMainMenu
            } else {
                kettle_i18n::Text::TabNewOptions
            }),
        ),
    ] {
        // An open menu leaves only its opener, expanded, so a screen reader
        // can click it again to close the menu: the menu button for its own
        // menu, or the GNOME split dropdown (built below) for its menu.
        let shown = if bar.new_tab_menu_open {
            id == ACCESSIBILITY_TAB_MENU_ID
        } else {
            !bar.linux_new_tab_split_menu_open
        };
        if shown
            && rect.2 > 0.0
            && rect.3 > 0.0
            && rect.0 > PARKED_TAB / 2.0
            && rect.1 > PARKED_TAB / 2.0
        {
            let popup = id == ACCESSIBILITY_TAB_MENU_ID;
            // This adapter maps ComboBox to AXPopUpButton but drops HasPopup.
            let mut button = Node::new(if popup && cfg!(target_os = "macos") {
                Role::ComboBox
            } else {
                Role::Button
            });
            button.set_label(label);
            if popup {
                button.set_has_popup(accesskit::HasPopup::Menu);
                button.set_expanded(bar.new_tab_menu_open);
                if cfg!(target_os = "macos") {
                    button.set_toggled(accesskit::Toggled::from(bar.new_tab_menu_open));
                }
            } else if id == ACCESSIBILITY_TAB_NEW_ID
                && let Some(shortcut) = bar.new_tab_shortcut.as_ref()
            {
                button.set_description(shortcut.clone());
            }
            button.add_action(AccessibilityAction::Click);
            button.set_bounds(accessibility_rect(rect));
            nodes.push((id, button));
            controls.push(id);
        }
        if id == ACCESSIBILITY_TAB_NEW_ID
            && !bar.new_tab_menu_open
            && bar.linux_header
            && bar.linux_new_tab_split_menu.2 > 0.0
            && bar.linux_new_tab_split_menu.3 > 0.0
        {
            let mut split = Node::new(Role::Button);
            split.set_label(tr.text(kettle_i18n::Text::TabNewOptions));
            split.set_has_popup(accesskit::HasPopup::Menu);
            split.set_expanded(bar.linux_new_tab_split_menu_open);
            split.add_action(AccessibilityAction::Click);
            split.set_bounds(accessibility_rect(bar.linux_new_tab_split_menu));
            nodes.push((ACCESSIBILITY_TAB_SPLIT_MENU_ID, split));
            controls.push(ACCESSIBILITY_TAB_SPLIT_MENU_ID);
        }
    }
    // GNOME's Find button: a toggle, pressed while Find is open.
    if !menu_open && bar.search.2 > 0.0 && bar.search.3 > 0.0 {
        let mut button = Node::new(Role::Button);
        button.set_label(tr.text(kettle_i18n::Text::A11yHeaderFind));
        button.add_action(AccessibilityAction::Click);
        button.set_bounds(accessibility_rect(bar.search));
        button.set_toggled(accesskit::Toggled::from(bar.search_open));
        nodes.push((ACCESSIBILITY_HEADER_FIND_ID, button));
        controls.push(ACCESSIBILITY_HEADER_FIND_ID);
    }
    for control in bar.window_controls.iter().filter(|_| !menu_open) {
        let id = window_control_accessibility_id(control.action);
        let mut button = Node::new(Role::Button);
        button.set_label(control.label.clone());
        button.set_bounds(accessibility_rect(control.rect));
        button.add_action(AccessibilityAction::Click);
        nodes.push((id, button));
        controls.push(id);
    }
    let orientation = if vertical {
        accesskit::Orientation::Vertical
    } else {
        accesskit::Orientation::Horizontal
    };
    // Each container's children follow the strip's screen order.
    for (role, id, mut members, label) in [
        (
            Role::TabList,
            ACCESSIBILITY_TAB_LIST_ID,
            tabs,
            kettle_i18n::Text::A11yTabList,
        ),
        (
            Role::Toolbar,
            ACCESSIBILITY_TAB_TOOLBAR_ID,
            controls,
            kettle_i18n::Text::A11yTabToolbar,
        ),
    ] {
        if members.is_empty() {
            continue;
        }
        members.sort_by(|a, b| {
            let position = |id: &NodeId| {
                nodes
                    .iter()
                    .find(|(node, _)| node == id)
                    .and_then(|(_, n)| n.bounds())
                    .map_or(f64::INFINITY, |r| if vertical { r.y0 } else { r.x0 })
            };
            position(a).total_cmp(&position(b))
        });
        let mut container = Node::new(role);
        container.set_orientation(orientation);
        container.set_label(tr.text(label));
        container.set_children(members);
        nodes.push((id, container));
    }
    nodes
}

/// The tab strip's containers among `nodes`, `tab_accessibility_projection`'s
/// output, as children of the window's node: the tab list, then the toolbar.
pub(super) fn tab_strip_roots(nodes: &[(NodeId, Node)]) -> Vec<NodeId> {
    [ACCESSIBILITY_TAB_LIST_ID, ACCESSIBILITY_TAB_TOOLBAR_ID]
        .into_iter()
        .filter(|root| nodes.iter().any(|(id, _)| id == root))
        .collect()
}

pub(super) fn persistent_notice_id(pane: Option<u64>, part: u64) -> NodeId {
    NodeId((1 << 53) | (pane.map_or(0, |id| id + 1) * 4) | part)
}

pub(super) fn persistent_notice_nodes(
    pane: Option<u64>,
    toast: &kettle_render::UpdateToastOverlay,
) -> Vec<(NodeId, Node)> {
    let mut status = Node::new(Role::Status);
    status.set_label(toast.message.clone());
    status.set_live(accesskit::Live::Polite);
    status.set_bounds(accessibility_rect(toast.geometry.rect));
    let mut nodes = Vec::new();
    let mut children = Vec::new();
    for (part, rect, label) in [
        (1, toast.geometry.details, &toast.details),
        (2, toast.geometry.close, &toast.close),
    ] {
        if label.is_empty() {
            continue;
        }
        let id = persistent_notice_id(pane, part);
        let mut button = Node::new(Role::Button);
        button.set_label(label.clone());
        button.set_bounds(accessibility_rect(rect));
        button.add_action(AccessibilityAction::Click);
        children.push(id);
        nodes.push((id, button));
    }
    status.set_children(children);
    nodes.push((persistent_notice_id(pane, 0), status));
    nodes
}

/// The expanded popup remains actionable while its menu owns other input.
pub(super) fn dismiss_launcher_menu_accessibility(
    ws: &mut WindowState,
    request: &ActionRequest,
) -> bool {
    if request.target_tree != TreeId::ROOT
        || !matches!(
            request.target_node,
            ACCESSIBILITY_TAB_MENU_ID | ACCESSIBILITY_TAB_SPLIT_MENU_ID
        )
        || request.action != AccessibilityAction::Click
        || ws.confirm_dialog.is_some()
        || !ws
            .context_menu
            .as_ref()
            .is_some_and(|menu| menu.origin.is_new_tab())
    {
        return false;
    }
    ws.context_menu = None;
    ws.pressed_new_tab_menu = false;
    ws.pressed_linux_new_tab_split_menu = false;
    true
}

#[cfg(test)]
#[path = "accessibility_id_tests.rs"]
mod id_tests;

#[cfg(test)]
mod context_menu_nesting_tests {
    use super::*;

    fn panel(label: &str, anchor: (f32, f32)) -> ContextMenu {
        ContextMenu {
            status: None,
            picker_header_height: 0.0,
            picker_footer: None,
            anchor,
            rows: vec![ContextMenuRow {
                toggle: None,
                swatches: None,
                matched_chars: None,
                label: label.into(),
                separator: false,
                enabled: true,
                hint: String::new(),
                ..Default::default()
            }],
            highlight: 0,
            scroll_offset: 0,
            panel_w_clamped: 200.0,
            panel_h_clamped: 28.0,
            a11y_label: None,
        }
    }

    /// New output is read as its last lines, bounded, or counted when it is
    /// a flood, in the UI's language.
    #[test]
    fn output_announcements_keep_the_last_lines_or_count_a_flood() {
        use kettle_core::grid_text::NewOutput;
        let en = kettle_i18n::Translator::new(kettle_i18n::Language::En);
        let es = kettle_i18n::Translator::new(kettle_i18n::Language::Es);
        let lines = NewOutput::Lines((1..=10).map(|n| format!("line {n}")).collect());
        let spoken = output_announcement(&lines, &en);
        assert!(
            spoken.starts_with("line 3\n") && spoken.ends_with("line 10"),
            "{spoken}"
        );
        let long = NewOutput::Lines(vec!["é".repeat(400)]);
        assert!(output_announcement(&long, &en).len() <= OUTPUT_SPOKEN_BYTES);
        assert_eq!(output_announcement(&NewOutput::Lines(vec![]), &en), "");
        assert_eq!(
            output_announcement(&NewOutput::Many(300), &en),
            "300 new lines of output"
        );
        assert_eq!(
            output_announcement(&NewOutput::Many(300), &es),
            "300 líneas nuevas de salida"
        );
    }

    /// The scroll bar reports the scrollback position and scrolls it a line,
    /// or to a line, for assistive technology.
    #[test]
    fn the_scrollback_bar_reports_and_moves_the_position() {
        use kettle_core::Scroll;
        let tr = kettle_i18n::Translator::new(kettle_i18n::Language::En);
        let node = scrollback_bar_accessibility_node(100, 30, 24, (0.0, 0.0, 8.0, 400.0), &tr);
        assert_eq!(node.role(), Role::ScrollBar);
        assert_eq!(node.label(), Some("Scrollback"));
        assert_eq!(node.orientation(), Some(accesskit::Orientation::Vertical));
        assert_eq!(node.numeric_value(), Some(70.0));
        assert_eq!(node.max_numeric_value(), Some(100.0));
        assert_eq!(node.numeric_value_jump(), Some(24.0));
        assert!(node.supports_action(AccessibilityAction::Increment));

        let at = |action, data: Option<ActionData>, offset| match scrollback_bar_scroll(
            action,
            data.as_ref(),
            100,
            offset,
            24,
        ) {
            Some(Scroll::Delta(lines)) => Some(lines),
            None => None,
            Some(other) => panic!("{other:?}"),
        };
        assert_eq!(at(AccessibilityAction::Increment, None, 30), Some(-1));
        assert_eq!(at(AccessibilityAction::Increment, None, 0), None);
        assert_eq!(at(AccessibilityAction::Decrement, None, 30), Some(1));
        assert_eq!(at(AccessibilityAction::Decrement, None, 100), None);
        // Line 100 is the live bottom (offset 0); line 0 the oldest.
        assert_eq!(
            at(
                AccessibilityAction::SetValue,
                Some(ActionData::NumericValue(100.0)),
                30
            ),
            Some(-30)
        );
        assert_eq!(
            at(
                AccessibilityAction::SetValue,
                Some(ActionData::NumericValue(-5.0)),
                30
            ),
            Some(70)
        );
        assert_eq!(
            at(
                AccessibilityAction::SetValue,
                Some(ActionData::NumericValue(70.0)),
                30
            ),
            None
        );
        assert_eq!(
            at(
                AccessibilityAction::SetValue,
                Some(ActionData::NumericValue(f64::NAN)),
                30
            ),
            None
        );
    }

    /// A row that opens a submenu says so to every screen reader. The popup
    /// and expanded states reach UIA only: the locked AT-SPI and macOS
    /// adapters drop both, so Orca and VoiceOver read the row's description,
    /// which names it a submenu in the UI's language rather than reading out
    /// the drawn sign. A shortcut row keeps its shortcut as the description.
    #[test]
    fn a_submenu_row_is_described_as_a_submenu_to_every_screen_reader() {
        let mut menu = panel("Split", (40.0, 60.0));
        menu.rows[0].hint = SUBMENU_SIGN.to_string();
        menu.rows.push(ContextMenuRow {
            toggle: None,
            swatches: None,
            matched_chars: None,
            label: "Paste".into(),
            separator: false,
            enabled: true,
            hint: "⌘V".into(),
            ..Default::default()
        });
        let overlay = Overlay {
            context_menu: Some(menu),
            ..Overlay::default()
        };
        for (language, submenu) in [
            (kettle_i18n::Language::En, "Submenu"),
            (kettle_i18n::Language::Es, "Submenú"),
        ] {
            let tr = kettle_i18n::Translator::new(language);
            let projection =
                modal_accessibility_projection(&overlay, (800.0, 600.0), (8.0, 16.0), 1.0, &tr);
            let node = |index: usize| {
                &projection
                    .nodes
                    .iter()
                    .find(|(id, _)| *id == accessibility_modal_id(2, index))
                    .unwrap()
                    .1
            };
            assert_eq!(node(1).label(), Some("Split"));
            assert_eq!(node(1).has_popup(), Some(accesskit::HasPopup::Menu));
            assert_eq!(node(1).is_expanded(), Some(false));
            assert_eq!(node(1).description(), Some(submenu), "{language:?}");
            assert_eq!(node(2).has_popup(), None);
            assert_eq!(node(2).is_expanded(), None);
            assert_eq!(node(2).description(), Some("⌘V"));
        }
    }

    /// Both namings of a toggle row, whatever host runs the test: with the
    /// marker kept (macOS, where it is the only spoken state) and without it.
    /// The role and toggled state are the same either way, and a plain row's
    /// name never changes.
    #[test]
    fn a_toggle_row_keeps_its_marker_in_the_name_only_when_asked() {
        use kettle_render::MenuToggle;
        let tr = kettle_i18n::Translator::default();
        assert_eq!(MENU_TOGGLE_MARK_IN_NAME, cfg!(target_os = "macos"));
        for (toggle, role, painted, plain) in [
            (
                Some(MenuToggle::Check(true)),
                Role::MenuItemCheckBox,
                "✓ Read only",
                "Read only",
            ),
            (
                Some(MenuToggle::Check(false)),
                Role::MenuItemCheckBox,
                "  Read only",
                "Read only",
            ),
            (
                Some(MenuToggle::Radio(true)),
                Role::MenuItemRadio,
                "● Bell visual flash",
                "Bell visual flash",
            ),
            (
                Some(MenuToggle::Radio(false)),
                Role::MenuItemRadio,
                "○ Bell off",
                "Bell off",
            ),
            (None, Role::MenuItem, "Copy", "Copy"),
        ] {
            let mut row = panel(painted, (40.0, 60.0)).rows.remove(0);
            row.toggle = toggle;
            for (mark_in_name, name) in [(true, painted), (false, plain)] {
                let node = context_menu_item_node(&row, mark_in_name, &tr);
                assert_eq!(node.role(), role, "{painted:?}");
                assert_eq!(node.label(), Some(name), "{painted:?}, {mark_in_name}");
                assert_eq!(
                    node.toggled(),
                    toggle.map(|toggle| accesskit::Toggled::from(toggle.is_on())),
                    "{painted:?}"
                );
            }
        }
    }

    #[test]
    fn context_menu_accessibility_nests_visible_parent_and_child_menus() {
        let leaf = ContextMenuItem::Item {
            label: "Right",
            action: Action::SplitRight,
            enabled: true,
        };
        let mut ws = WindowState::new(1, Mux::new());
        ws.context_menu = Some(ContextMenuState {
            origin: crate::app::MenuOrigin::Other,
            anchor: (240.0, 60.0),
            anchor_scale: 1.0,
            items: vec![leaf.clone()],
            highlight: 0,
            drill_stack: vec![ContextMenuLevel {
                anchor: (40.0, 60.0),
                anchor_scale: 1.0,
                items: vec![ContextMenuItem::Submenu {
                    label: "Split".into(),
                    items: vec![leaf],
                }],
                highlight: 0,
                scroll_offset: 0,
            }],
            scroll_offset: 0,
            typeahead_buf: String::new(),
            typeahead_until: None,
        });
        let overlay = Overlay {
            context_menu: Some(panel("Right", (240.0, 60.0))),
            context_menu_parents: vec![panel("Split ▸", (40.0, 60.0))],
            ..Overlay::default()
        };
        let tr = kettle_i18n::Translator::new(kettle_i18n::Language::En);
        let mut projection =
            modal_accessibility_projection(&overlay, (800.0, 600.0), (8.0, 16.0), 1.0, &tr);
        nest_context_menu_accessibility(&mut projection, &ws, &overlay, 16.0, &tr);
        let parent_id = accessibility_modal_id(40, 0);
        let item_id = accessibility_modal_id(40, 1);
        assert_eq!(projection.roots, vec![parent_id]);
        let parent_item = &projection
            .nodes
            .iter()
            .find(|(id, _)| *id == item_id)
            .unwrap()
            .1;
        assert_eq!(parent_item.has_popup(), Some(accesskit::HasPopup::Menu));
        assert_eq!(parent_item.is_expanded(), Some(true));
        assert_eq!(parent_item.description(), Some("Submenu"));
        assert_eq!(parent_item.children(), &[accessibility_modal_id(2, 0)]);
        assert_eq!(
            parent_item.bounds(),
            Some(accesskit::Rect::new(40.0, 60.0, 240.0, 88.0))
        );
        assert_eq!(accessibility_parent_menu_item(item_id, &ws), Some((0, 0)));
        assert_eq!(
            accessibility_parent_menu_item(accessibility_modal_id(40, 2), &ws),
            None
        );
        assert_eq!(projection.focus, Some(accessibility_modal_id(2, 1)));
    }
}
