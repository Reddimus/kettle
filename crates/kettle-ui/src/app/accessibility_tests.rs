#[test]
fn accessibility_initial_tree_is_complete_and_pane_ids_are_stable() {
    let update = App::initial_accessibility_tree(&kettle_i18n::Translator::default());
    assert_eq!(update.focus, super::ACCESSIBILITY_ROOT_ID);
    assert_eq!(update.nodes.len(), 1);
    let (root_id, root) = &update.nodes[0];
    assert_eq!(*root_id, super::ACCESSIBILITY_ROOT_ID);
    assert_eq!(root.role(), accesskit::Role::Window);
    assert_eq!(root.label(), Some("Kettle terminal"));
    let es =
        App::initial_accessibility_tree(&kettle_i18n::Translator::new(kettle_i18n::Language::Es));
    assert_eq!(es.nodes[0].1.label(), Some("Terminal Kettle"));

    let tree = update.tree.expect("initial update must establish a tree");
    assert_eq!(tree.root, super::ACCESSIBILITY_ROOT_ID);
    assert_eq!(tree.toolkit_name.as_deref(), Some("Kettle"));
    assert_eq!(
        tree.toolkit_version.as_deref(),
        Some(env!("CARGO_PKG_VERSION"))
    );

    let first = super::accessibility_pane_id(1);
    let text = super::accessibility_text_id(1);
    assert_ne!(first, super::ACCESSIBILITY_ROOT_ID);
    assert_eq!(first, super::accessibility_pane_id(1));
    assert_ne!(first, super::accessibility_pane_id(2));
    assert_ne!(first, text);
    assert_eq!(text, super::accessibility_text_id(1));
}

#[test]
fn confirm_dialog_accessibility_focuses_the_selected_button() {
    let overlay = kettle_render::Overlay {
        confirm_dialog: Some(kettle_render::ConfirmDialogOverlay {
            body: "Commands may be interrupted.".into(),
            hover_idx: None,
            pressed_idx: None,
            scroll: 0,
            heading: "Close 3 running panes?".to_string(),
            buttons: vec![
                kettle_render::ConfirmDialogButton {
                    label: "Cancel".to_string(),
                    destructive: false,
                    ..Default::default()
                },
                kettle_render::ConfirmDialogButton {
                    label: "Close".to_string(),
                    destructive: true,
                    ..Default::default()
                },
            ],
            focus_idx: 1,
            detail: None,
            ..Default::default()
        }),
        ..kettle_render::Overlay::default()
    };

    let projection = super::modal_accessibility_projection(
        &overlay,
        (800.0, 600.0),
        (8.0, 16.0),
        1.0,
        &kettle_i18n::Translator::new(kettle_i18n::Language::En),
    );
    let dialog = projection
        .nodes
        .iter()
        .find(|(_, node)| node.role() == accesskit::Role::AlertDialog)
        .expect("confirm dialog node");
    assert_eq!(dialog.1.label(), Some("Close 3 running panes?"));
    let focused = projection
        .nodes
        .iter()
        .find(|(id, _)| *id == projection.focus.expect("modal focus"))
        .expect("focused modal node");
    assert_eq!(focused.1.role(), accesskit::Role::Button);
    assert_eq!(focused.1.label(), Some("Close"));
}

#[test]
fn confirmation_accessibility_bounds_follow_chrome_metrics() {
    let overlay = kettle_render::Overlay {
        confirm_dialog: Some(kettle_render::ConfirmDialogOverlay {
            body: "Commands may be interrupted.".into(),
            hover_idx: None,
            pressed_idx: None,
            scroll: 0,
            heading: "Close window with 2 panes?".into(),
            buttons: vec![
                kettle_render::ConfirmDialogButton {
                    label: "Cancel".into(),
                    destructive: false,
                    ..Default::default()
                },
                kettle_render::ConfirmDialogButton {
                    label: "Close".into(),
                    destructive: true,
                    ..Default::default()
                },
            ],
            focus_idx: 0,
            detail: None,
            ..Default::default()
        }),
        ..Default::default()
    };
    let first = super::modal_accessibility_projection(
        &overlay,
        (1600.0, 1200.0),
        (8.0, 16.0),
        1.0,
        &EN_TEXT,
    );
    let second = super::modal_accessibility_projection(
        &overlay,
        (1600.0, 1200.0),
        (16.0, 32.0),
        1.0,
        &EN_TEXT,
    );
    let dialog_bounds = |projection: &super::ModalAccessibilityProjection| {
        projection
            .nodes
            .iter()
            .find(|(_, node)| node.role() == accesskit::Role::AlertDialog)
            .unwrap()
            .1
            .bounds()
            .unwrap()
    };
    assert_ne!(dialog_bounds(&first), dialog_bounds(&second));
    for projection in [&first, &second] {
        let bounds = dialog_bounds(projection);
        assert!(bounds.x0 > 0.0 && bounds.y0 > 0.0 && bounds.x1 < 1600.0 && bounds.y1 < 1200.0);
        for (_, node) in &projection.nodes {
            if node.role() == accesskit::Role::Button {
                let button = node.bounds().unwrap();
                assert!(
                    button.x0 >= bounds.x0
                        && button.y0 >= bounds.y0
                        && button.x1 <= bounds.x1
                        && button.y1 <= bounds.y1
                );
            }
        }
    }
    let source = super::production_source();
    let hash = source
        .split_once("fn accessibility_key(")
        .unwrap()
        .1
        .split("fn publish_accessibility_if_due(")
        .next()
        .unwrap();
    let hash: String = hash.split_whitespace().collect();
    assert!(hash.contains("self.overlay_text_cell_width(ws).to_bits().hash(&muthasher);"));
    assert!(hash.contains("self.overlay_text_line_height(ws).to_bits().hash(&muthasher);"));
}

#[test]
fn context_menu_accessibility_exposes_actions_and_validates_targets() {
    use super::{ContextMenuItem, ContextMenuState, accessibility_context_menu_item_index};
    let mut ws = WindowState::new(1, Mux::new());
    ws.context_menu = Some(ContextMenuState {
        origin: crate::app::MenuOrigin::Other,
        anchor: (0.0, 0.0),
        anchor_scale: 1.0,
        items: vec![
            ContextMenuItem::Item {
                label: "Copy",
                action: Action::Copy,
                enabled: true,
            },
            ContextMenuItem::Separator,
            ContextMenuItem::Item {
                label: "Paste",
                action: Action::Paste,
                enabled: false,
            },
            ContextMenuItem::Submenu {
                label: "Theme".into(),
                items: Vec::new(),
            },
        ],
        highlight: 0,
        drill_stack: Vec::new(),
        scroll_offset: 0,
        typeahead_buf: String::new(),
        typeahead_until: None,
    });
    let overlay = kettle_render::Overlay {
        context_menu: Some(kettle_render::ContextMenu {
            anchor: (0.0, 0.0),
            a11y_label: None,
            status: None,
            picker_header_height: 0.0,
            picker_footer: None,
            rows: [
                ("Copy", false, true),
                ("", true, false),
                ("Paste", false, false),
                ("Theme", false, true),
            ]
            .into_iter()
            .map(
                |(label, separator, enabled)| kettle_render::ContextMenuRow {
                    toggle: None,
                    swatches: None,
                    matched_chars: None,
                    label: label.into(),
                    separator,
                    enabled,
                    hint: String::new(),
                    ..Default::default()
                },
            )
            .collect(),
            highlight: 0,
            scroll_offset: 0,
            panel_w_clamped: 200.0,
            panel_h_clamped: 120.0,
        }),
        ..kettle_render::Overlay::default()
    };
    let projection =
        super::modal_accessibility_projection(&overlay, (800.0, 600.0), (8.0, 16.0), 1.0, &EN_TEXT);
    for index in [0, 2, 3] {
        let id = super::accessibility_modal_id(2, index + 1);
        let (_, node) = projection.nodes.iter().find(|(at, _)| *at == id).unwrap();
        let enabled = index != 2;
        assert_eq!(node.supports_action(accesskit::Action::Focus), enabled);
        assert_eq!(node.supports_action(accesskit::Action::Click), enabled);
        assert_eq!(
            accessibility_context_menu_item_index(id, &ws),
            enabled.then_some(index)
        );
    }
    for id in [
        super::accessibility_modal_id(2, 0),
        super::accessibility_modal_id(2, 2),
        super::accessibility_modal_id(2, 5),
        super::accessibility_modal_id(1, 1),
        super::accessibility_modal_id(3, 1),
    ] {
        assert_eq!(accessibility_context_menu_item_index(id, &ws), None);
    }
    let copy = super::accessibility_modal_id(2, 1);
    ws.palette_input = Some((Default::default(), 0));
    assert_eq!(accessibility_context_menu_item_index(copy, &ws), None);
    ws.palette_input = None;
    ws.context_menu = None;
    assert_eq!(accessibility_context_menu_item_index(copy, &ws), None);

    let source = super::production_source();
    let handler = source
        .split_once("fn handle_accessibility_action(")
        .unwrap()
        .1;
    let menu = handler
        .split_once("accessibility_context_menu_item_index(")
        .unwrap()
        .1
        .split("ACCESSIBILITY_MEDIA_RECEIPT_DISMISS_ID")
        .next()
        .unwrap();
    assert!(menu.contains("self.set_context_menu_highlight(ws, index)"));
    assert!(menu.contains("self.context_menu_activate(ws, event_loop)"));
}

#[test]
fn confirm_dialog_accessibility_button_ids_round_trip() {
    for index in 0..3 {
        let id = super::accessibility_modal_id(1, index + 1);
        assert_eq!(super::accessibility_confirm_button_index(id), Some(index));
    }
    assert_eq!(
        super::accessibility_confirm_button_index(super::accessibility_modal_id(1, 0)),
        None
    );
    assert_eq!(
        super::accessibility_confirm_button_index(super::accessibility_modal_id(5, 2)),
        None
    );
}

#[test]
fn ui_geometry_exposes_modal_accessibility_and_settings_scroll_without_values() {
    let src = production_source();
    let body = src
        .split("fn ctl_ui_geometry(")
        .nth(1)
        .and_then(|rest| rest.split("fn ctl_perform_action(").next())
        .expect("ui_geometry body");
    for needle in [
        "kettle_render::settings_layout",
        "\"search_rect\":",
        "\"chip_rect\":",
        "\"reset_rect\": row.reset.map(|reset| rect_json(reset.rect)),",
        "\"reset_enabled\": row.reset.map(|reset| reset.enabled),",
        "\"description_rect\":",
        "\"groups\": layout.groups",
        "\"first_line\":",
        "\"visible_lines\":",
        "\"focused_rect\":",
        "\"accessibility\": accessibility",
        "geometry[\"picker\"] = picker",
        "geometry[\"text_field\"] = diagnostic_overlay",
        "\"render_uploads\": target.renderer.as_ref().map(",
        "\"frames_presented\": u.frames_presented",
        "\"buffer_writes\": u.buffer_writes",
        "\"text_prepares\": u.text_prepares",
        "\"cursor_blink\": self.cursor_blink_diagnostics(target),",
        "\"renderer\": if layer.is_active() {",
        ".map_or(\"gpu\", |renderer| renderer.backend().as_str())",
        "\"layer_rect\":",
        "\"phase_on\": phase_on,",
        "\"next_edge_ms\":",
        "\"handoffs\": layer.handoffs,",
        "\"exits\": layer.exits,",
        "\"mapped_uploads\": u.mapped_uploads",
        "\"mapped_writes\": u.mapped_writes",
        "\"chrome_prepares\": u.chrome_prepares",
        "\"typed_echo\": {",
        "\"echoes\": echo_counts.echoes",
        "\"split_echoes\": echo_counts.split_echoes",
        "\"frames_presented\": echo_counts.frames_presented",
        "\"output_frames\": echo_counts.output_frames",
        "\"intermediate_frames\": echo_counts.intermediate_frames",
        "\"late_superseded_frames\": echo_counts.late_superseded_frames",
        "\"settled_echoes\": echo_counts.settled_echoes",
        "\"settled_early\": echo_counts.settled_early",
    ] {
        assert!(body.contains(needle), "ui_geometry lost {needle:?}");
    }
    assert!(
        !body.contains("\"value\":"),
        "settings diagnostics must not expose config values"
    );
}

#[test]
fn preview_accessibility_key_tracks_controls_and_video_position() {
    let source = super::production_source();
    let key_body = source
        .split_once("fn accessibility_key(")
        .unwrap()
        .1
        .split("fn publish_accessibility_if_due(")
        .next()
        .unwrap();
    assert!(key_body.contains("accessibility_lane_controls_key("));
    let geometry = |lane: &kettle_render::MediaLanePanel| {
        kettle_render::media_lane_geometry(lane, (8.4, 16.4), (8.4, 16.4)).unwrap()
    };
    let key = |lane: &kettle_render::MediaLanePanel| {
        super::accessibility_lane_controls_key(lane, Some(&geometry(lane)))
    };
    let mut lane = test_lane_panel();
    lane.source = Some(kettle_render::MediaLaneSource::default());
    let rendered = key(&lane);
    lane.mode = kettle_render::MediaLaneMode::Source;
    assert_ne!(rendered, key(&lane));
    lane.mode = kettle_render::MediaLaneMode::Rendered;
    lane.position = (1, 3);
    assert_ne!(rendered, key(&lane));
    lane.position = (2, 3);
    lane.pin_label = Some("Pin".into());
    assert_ne!(rendered, key(&lane));
    lane.pin_label = None;
    let mut moved = geometry(&lane);
    moved.close.0 += 1.0;
    assert_ne!(
        rendered,
        super::accessibility_lane_controls_key(&lane, Some(&moved))
    );
    let mut fewer = geometry(&lane);
    assert!(fewer.copy.take().is_some());
    assert_ne!(
        rendered,
        super::accessibility_lane_controls_key(&lane, Some(&fewer))
    );
    assert_ne!(
        rendered,
        super::accessibility_lane_controls_key(&lane, None)
    );

    lane.scrubber = Some(kettle_render::MediaLaneScrubber {
        seekable: true,
        position_ms: 1_000,
        duration_ms: 10_000,
        label: String::new(),
    });
    assert!(geometry(&lane).scrubber.is_some());
    let playing = key(&lane);
    assert_ne!(rendered, playing);
    lane.scrubber.as_mut().unwrap().position_ms = 2_000;
    assert_ne!(playing, key(&lane));
    let later = key(&lane);
    lane.scrubber.as_mut().unwrap().duration_ms = 20_000;
    assert_ne!(later, key(&lane));
    let changed_duration = key(&lane);
    lane.scrubber = None;
    assert_ne!(changed_duration, key(&lane));
    assert_eq!(rendered, key(&lane));
}

#[test]
fn accessibility_key_tracks_each_visible_panes_scroll_offset() {
    let src = production_source();
    let key = src
        .split_once("fn accessibility_key(&self, ws: &WindowState, overlay: &Overlay) -> u64")
        .unwrap()
        .1
        .split("fn publish_accessibility_if_due")
        .next()
        .unwrap();
    let panes = key
        .split_once("for (pane_id, partition) in layout {")
        .unwrap()
        .1;
    let flat: String = panes.split_whitespace().collect();
    assert!(flat.contains("TerminalPaneContent::capture(pane).hash_with_role(broadcast_roles.of(pane_id),&muthasher);"));
    let pane = src
        .split_once("impl<'a> TerminalPaneContent<'a> {")
        .unwrap()
        .1
        .split("\n}\n")
        .next()
        .unwrap();
    let flat: String = pane.split_whitespace().collect();
    assert!(
        flat.contains("display_offset:pane.term.term.lock().ok().map(|term|term.grid().display_offset()),")
    );
}

#[test]
fn accessibility_hashes_the_visible_completion_projection() {
    let src = production_source();
    let tree = src
        .split("fn accessibility_tree(&self, ws: &WindowState, overlay: &Overlay)")
        .nth(1)
        .and_then(|rest| rest.split("fn accessibility_key").next())
        .expect("accessibility_tree body");
    assert!(
        tree.contains("completion_accessibility_row(")
            && tree.contains("list.set_size_of_set(completion.total)")
            && tree.contains("completion_overlay_rect(completion, self.menu_cell(ws))"),
        "assistive technology must hear each visible row's absolute position and the full set size"
    );
    let body = src
        .split("fn accessibility_key(&self, ws: &WindowState, overlay: &Overlay) -> u64")
        .nth(1)
        .and_then(|rest| rest.split("fn publish_accessibility_if_due").next())
        .expect("accessibility_key body");
    assert!(
        body.contains("overlay.completion.as_ref()"),
        "accessibility invalidation must use the frame's focus/modal/viewport-gated projection"
    );
    assert!(
        body.contains("accessibility_completion_geometry_key(completion, self.menu_cell(ws))"),
        "accessibility invalidation must include the exact visible completion geometry"
    );
    assert!(
        !body.contains("self.overlay(") && !body.contains("pane.term.completion()"),
        "accessibility must neither rebuild the overlay nor read hidden raw completion state"
    );

    let draw = src
        .split("let mut overlay = self.overlay(ws, reuse_pane_snapshots);")
        .nth(1)
        .and_then(|rest| rest.split("let area = self.area(ws);").next())
        .expect("overlay publication block");
    assert!(
        draw.contains("self.publish_accessibility_if_due(ws, &overlay);")
            && !draw.contains("if !reuse_pane_snapshots"),
        "snapshot-only hover redraws must not strand a pending accessibility update"
    );
}

#[test]
fn video_receipt_accessibility_names_the_visible_details() {
    let one = kettle_render::MediaPasteReceiptKind::Video {
        extension: "MP4".into(),
        size: 1_500,
        count: 1,
        preview_pending: false,
    };
    let en = kettle_i18n::Translator::new(kettle_i18n::Language::En);
    let es = kettle_i18n::Translator::new(kettle_i18n::Language::Es);
    assert_eq!(
        super::media_receipt_accessibility_label(&one, false, &en),
        "Video path pasted, MP4, 1.5 KB"
    );
    assert_eq!(
        super::media_receipt_accessibility_label(&one, false, &es),
        "Ruta de video pegada, MP4, 1.5 KB"
    );

    let batch = kettle_render::MediaPasteReceiptKind::Video {
        extension: "WEBM".into(),
        size: 999,
        count: 3,
        preview_pending: true,
    };
    assert_eq!(
        super::media_receipt_accessibility_label(&batch, true, &en),
        "3 video paths pasted, first is WEBM, 999 B, remote pane, local path only"
    );
    assert_eq!(
        super::media_receipt_accessibility_label(&batch, true, &es),
        "3 rutas de video pegadas; el primer video es WEBM y ocupa 999 B, panel remoto, solo ruta local"
    );
    let image = kettle_render::MediaPasteReceiptKind::Image {
        original_width: 1920,
        original_height: 1080,
    };
    assert_eq!(
        super::media_receipt_accessibility_label(&image, false, &en),
        "Image path pasted, 1920 by 1080"
    );
    assert_eq!(
        super::media_receipt_accessibility_label(&image, false, &es),
        "Ruta de imagen pegada, 1920 por 1080"
    );
}

#[test]
fn media_receipt_accessibility_id_cannot_collide_with_completion_rows() {
    for receipt in [
        ACCESSIBILITY_MEDIA_RECEIPT_ID,
        ACCESSIBILITY_MEDIA_RECEIPT_DISMISS_ID,
    ] {
        assert_ne!(
            receipt,
            accessibility_completion_row_id(0),
            "duplicate child ids make AccessKit panic when both overlays project"
        );
        assert_ne!(receipt, ACCESSIBILITY_COMPLETION_CONTAINER_ID);
    }
    assert_ne!(
        ACCESSIBILITY_MEDIA_RECEIPT_ID,
        ACCESSIBILITY_MEDIA_RECEIPT_DISMISS_ID
    );
}

#[test]
fn completion_accessibility_geometry_key_tracks_layout_and_cell_metrics() {
    let completion = kettle_render::CompletionOverlay {
        tr: kettle_i18n::Translator::default(),
        pane_rect: (20.0, 30.0, 800.0, 500.0),
        grid_rect: (28.0, 46.0, 784.0, 468.0),
        command_rows: (20, 21),
        anchor_col: None,
        kind: "Completions".to_string(),
        source: "fish".to_string(),
        selected: Some(0),
        total: 2,
        token: Some("al".to_string()),
        candidates: vec![
            kettle_render::CompletionOverlayRow {
                label: "alpha".to_string(),
                description: "first".to_string(),
                position: 0,
            },
            kettle_render::CompletionOverlayRow {
                label: "beta".to_string(),
                description: "second".to_string(),
                position: 1,
            },
        ],
    };
    let baseline = super::accessibility_completion_geometry_key(&completion, (9.0, 18.0));
    let rect = kettle_render::completion_overlay_rect(&completion, (9.0, 18.0))
        .expect("completion card geometry");
    assert!(super::completion_overlay_hit_test(
        Some(&completion),
        (9.0, 18.0),
        (rect.0 + rect.2 / 2.0, rect.1 + rect.3 / 2.0),
    ));
    assert!(!super::completion_overlay_hit_test(
        Some(&completion),
        (9.0, 18.0),
        (rect.0 - 1.0, rect.1),
    ));
    assert!(!super::completion_overlay_hit_test(
        None,
        (9.0, 18.0),
        (rect.0, rect.1),
    ));
    assert_ne!(
        baseline,
        super::accessibility_completion_geometry_key(&completion, (10.0, 20.0)),
        "font and cell-size changes must invalidate accessible row bounds"
    );

    let mut moved = completion.clone();
    moved.grid_rect.0 += 13.0;
    moved.grid_rect.1 += 7.0;
    assert_ne!(
        baseline,
        super::accessibility_completion_geometry_key(&moved, (9.0, 18.0)),
        "pane and grid movement must invalidate accessible row bounds"
    );
}

/// The card grew a header. It belongs to the list container, so no exposed
/// row may start at the top of the card or overlap the header band, and the
/// header press must still dismiss rather than reach terminal content.
#[test]
fn completion_rows_start_below_the_header_band() {
    let completion = kettle_render::CompletionOverlay {
        tr: kettle_i18n::Translator::default(),
        pane_rect: (20.0, 30.0, 800.0, 500.0),
        grid_rect: (28.0, 46.0, 784.0, 468.0),
        command_rows: (20, 21),
        anchor_col: None,
        kind: "Completions".to_string(),
        source: "fish".to_string(),
        selected: Some(1),
        total: 2,
        token: None,
        candidates: vec![
            kettle_render::CompletionOverlayRow {
                label: "alpha".to_string(),
                description: "first".to_string(),
                position: 0,
            },
            kettle_render::CompletionOverlayRow {
                label: "beta".to_string(),
                description: "second".to_string(),
                position: 1,
            },
        ],
    };
    let cell = (9.0, 18.0);
    let (x, y, width, height) =
        kettle_render::completion_overlay_rect(&completion, cell).expect("card geometry");
    let rows = kettle_render::completion_overlay_row_rects(&completion, cell);
    assert_eq!(rows.len(), 2);
    let first_row_top = rows[0].1.1;
    assert!(
        first_row_top > y,
        "the header band must sit above every exposed candidate row"
    );
    for (_, row) in &rows {
        assert!(row.1 >= first_row_top && row.1 + row.3 <= y + height);
        assert_eq!(row.0, x, "rows span the card so hit targets match paint");
        assert_eq!(row.2, width);
    }
    assert!(
        super::completion_overlay_hit_test(Some(&completion), cell, (x + width / 2.0, y + 1.0),),
        "a press on the header dismisses instead of reaching hidden content"
    );
}

#[test]
fn confirmation_accessibility_excludes_the_retained_settings_subtree() {
    let overlay = kettle_render::Overlay {
        confirm_dialog: Some(confirmation_test_overlay()),
        settings: Some(kettle_render::SettingsOverlay {
            search_query: String::new(), search_focused: false, search_placeholder: String::new(), no_matches: String::new(),
            categories: vec!["Keybinds".into()],
            label_cols: 20,
            value_cols: 20,
            active_category: 0,
            background_page: false,
            rows: Vec::new(),
            focused_row: 0,
            title: "Settings".into(),
            hints: Vec::new(),
            footer_note: None,
            ..Default::default()
        }),
        ..Default::default()
    };
    let projection =
        super::modal_accessibility_projection(&overlay, (800.0, 600.0), (8.0, 16.0), 1.0, &EN_TEXT);
    assert_eq!(projection.roots.len(), 1);
    let (_, dialog) = projection
        .nodes
        .iter()
        .find(|(_, node)| node.role() == accesskit::Role::AlertDialog)
        .unwrap();
    assert!(dialog.is_modal());
    assert_eq!(dialog.label(), Some("Close this window?"));
    assert!(dialog.description().unwrap().contains("unsaved work"));
    assert_eq!(projection.nodes.len(), 3);
}

#[test]
fn confirmation_accessibility_rejects_background_and_stale_targets() {
    use super::{ConfirmAccessibilityAction as C, confirmation_accessibility_action as route};
    use accesskit::Action;
    for target in [
        super::ACCESSIBILITY_ROOT_ID,
        super::accessibility_pane_id(1),
        super::accessibility_modal_id(5, 2),
        super::ACCESSIBILITY_MEDIA_RECEIPT_DISMISS_ID,
    ] {
        for action in [
            Action::Focus,
            Action::Click,
            Action::ScrollUp,
            Action::SetValue,
        ] {
            assert_eq!(route(target, action, 2), None);
        }
    }
    assert_eq!(
        route(super::accessibility_modal_id(1, 1), Action::Focus, 2),
        Some(C::Focus(0))
    );
    assert_eq!(
        route(super::accessibility_modal_id(1, 2), Action::Click, 2),
        Some(C::Activate(1))
    );
    assert_eq!(
        route(super::accessibility_modal_id(1, 3), Action::Click, 2),
        None
    );
    assert_eq!(
        route(super::accessibility_modal_id(1, 0), Action::ScrollDown, 2),
        Some(C::Scroll(1))
    );
}

#[test]
fn accessibility_reactivation_invalidates_published_tree() {
    let source = super::app_source();
    let activation = source
        .split("impl ActivationHandler for AccessibilityActivation")
        .nth(1)
        .unwrap()
        .split("struct AccessibilityActions")
        .next()
        .unwrap();
    assert!(
        activation.contains("UserEvent::AccessibilityActivated"),
        "activation must notify the event loop to invalidate the cached tree"
    );
    let dispatch = source
        .split("UserEvent::AccessibilityActivated { window_seq } =>")
        .nth(1)
        .expect("activation dispatch");
    assert!(dispatch.contains("ws.accessibility_key = None;"));
    assert!(dispatch.contains("ws.accessibility_updated_at = None;"));
    assert!(dispatch.contains("ws.accessibility_pending = true;"));
}


#[test]
fn modal_text_inputs_expose_their_text_and_selection() {
    let field = |text: &str, cursor_byte, selection| kettle_render::TextFieldOverlay {
        picker_header: false,
        placeholder: String::new(),
        text: text.into(),
        cursor_byte,
        selection,
        horizontal_scroll: 0,
        rect: (0.0, 0.0, 400.0, 26.0),
        prefix: String::new(),
        hint: String::new(),
        accent_palette: 0,
    };
    let text_input = |overlay: &kettle_render::Overlay| {
        let projection = super::modal_accessibility_projection(
            overlay,
            (800.0, 600.0),
            (8.0, 16.0),
            1.0,
            &EN_TEXT,
        );
        let input = projection
            .nodes
            .iter()
            .find(|(_, node)| node.role() == accesskit::Role::TextInput)
            .map(|(_, node)| node.clone())
            .expect("a text input");
        let run = projection
            .nodes
            .iter()
            .find(|(id, _)| Some(id) == input.children().first())
            .map(|(_, node)| node.clone())
            .expect("the input's text run");
        (input, run)
    };
    // The title editor, with "año" selected from the end back to the caret.
    let overlay = kettle_render::Overlay {
        edit_title: Some(kettle_render::TitleEditOverlay {
            label: "Edit tab title:".into(),
            input: "mi año".into(),
            hint: String::new(),
            rect: (0.0, 0.0, 400.0, 26.0),
        }),
        text_field: Some(field("mi año", 3, Some((3, 7)))),
        ..Default::default()
    };
    let (input, run) = text_input(&overlay);
    for action in [
        accesskit::Action::SetTextSelection,
        accesskit::Action::SetValue,
        accesskit::Action::ReplaceSelectedText,
    ] {
        assert!(input.supports_action(action), "{action:?}");
    }
    assert_eq!(run.role(), accesskit::Role::TextRun);
    assert_eq!(run.value(), Some("mi año"));
    assert_eq!(run.character_lengths(), &[1, 1, 1, 1, 2, 1]);
    let selection = input.text_selection().expect("a selection");
    assert_eq!(
        (selection.anchor.character_index, selection.focus.character_index),
        (6, 3)
    );
    // A picker's query gets one too, with a collapsed caret.
    let overlay = kettle_render::Overlay {
        palette_query: Some("spl".into()),
        text_field: Some(field("spl", 3, None)),
        ..Default::default()
    };
    let (input, run) = text_input(&overlay);
    assert_eq!(run.value(), Some("spl"));
    let selection = input.text_selection().expect("a caret");
    assert_eq!(
        (selection.anchor.character_index, selection.focus.character_index),
        (3, 3)
    );
}

#[test]
fn settings_rows_carry_their_values_for_every_screen_reader() {
    let overlay = kettle_render::Overlay {
        settings: Some(kettle_render::SettingsOverlay {
            search_query: String::new(), search_focused: false, search_placeholder: String::new(), no_matches: String::new(),
            categories: vec!["Appearance".into()],
            label_cols: 20,
            value_cols: 20,
            active_category: 0,
            background_page: false,
            rows: [("Theme", "Builtin Dark"), ("Font size", "14"), ("Background image", "")]
                .into_iter()
                .map(|(label, value)| kettle_render::SettingsRow {
            description: String::new(), category: 0, control: Default::default(),
                    label: label.into(),
                    value: value.into(),
                    disabled: false,
                    ..Default::default()
                })
                .collect(),
            focused_row: 0,
            title: "Settings".into(),
            hints: Vec::new(),
            footer_note: None,
            ..Default::default()
        }),
        ..Default::default()
    };
    let projection =
        super::modal_accessibility_projection(&overlay, (800.0, 600.0), (8.0, 16.0), 1.0, &EN_TEXT);
    let rows: Vec<_> = projection
        .nodes
        .iter()
        .filter(|(_, node)| node.role() == accesskit::Role::ListBoxOption)
        .map(|(id, node)| (*id, node))
        .collect();
    assert_eq!(rows.len(), 3);
    for ((id, row), (label, value)) in rows.iter().zip([
        ("Theme", "Builtin Dark"),
        ("Font size", "14"),
        ("Background image", ""),
    ]) {
        let expected_label = if cfg!(target_os = "macos") && !value.is_empty() {
            format!("{label}, {value}")
        } else {
            label.to_owned()
        };
        assert_eq!(row.label(), Some(expected_label.as_str()));
        assert_eq!(row.value(), Some(value));
        assert_eq!(
            super::modal_accessibility_diagnostic_label(&overlay, *id, row),
            Some(label),
            "control diagnostics report the field name without its value"
        );
        // AT-SPI needs the separate description to speak the string value.
        let spoken = cfg!(all(unix, not(target_os = "macos"))).then_some(value);
        assert_eq!(row.description(), spoken);
    }
    let mut other = accesskit::Node::new(accesskit::Role::ListBoxOption);
    other.set_label("Palette result");
    assert_eq!(
        super::modal_accessibility_diagnostic_label(
            &overlay,
            super::accessibility_modal_id(4, 2),
            &other,
        ),
        Some("Palette result")
    );
}

#[test]
fn accessibility_key_tracks_the_modal_text_caret_and_selection() {
    let src = production_source();
    let body = src
        .split("fn accessibility_key(&self, ws: &WindowState, overlay: &Overlay) -> u64")
        .nth(1)
        .and_then(|rest| rest.split("fn publish_accessibility_if_due").next())
        .expect("accessibility_key body");
    for line in [
        "if let Some(field) = overlay.text_field.as_ref() {",
        "field.text.hash(&mut hasher);",
        "field.cursor_byte.hash(&mut hasher);",
        "field.selection.hash(&mut hasher);",
    ] {
        assert!(body.contains(line), "a moved caret must republish: {line}");
    }
}

#[test]
fn modal_text_runs_cannot_collide_with_rows_or_decode_as_buttons() {
    use super::{
        MODAL_KIND_LAYOUTS, MODAL_KIND_PALETTE, MODAL_KIND_SETTINGS, MODAL_KIND_SETTINGS_SEARCH, MODAL_KIND_SSH, MODAL_KIND_THEMES,
        MODAL_KIND_TITLE, accessibility_confirm_button_index, accessibility_modal_id,
        accessibility_modal_text_run_id,
    };
    let kinds = [
        MODAL_KIND_PALETTE,
        MODAL_KIND_LAYOUTS,
        MODAL_KIND_SSH,
        MODAL_KIND_TITLE,
        MODAL_KIND_THEMES,
        MODAL_KIND_SETTINGS,
        MODAL_KIND_SETTINGS_SEARCH,
    ];
    let runs: Vec<_> = kinds.iter().map(|&kind| accessibility_modal_text_run_id(kind)).collect();
    for (index, run) in runs.iter().enumerate() {
        assert_eq!(runs.iter().filter(|other| *other == run).count(), 1);
        assert_eq!(accessibility_confirm_button_index(*run), None);
        for kind in 0..16 {
            // Every row index a modal could assign, the 16-bit maximum included.
            for row in [0, 1, 2, 3, kinds[index] as usize, 0xfffe, 0xffff] {
                assert_ne!(accessibility_modal_id(kind, row), *run);
            }
        }
    }
}

#[test]
fn modal_text_actions_reach_the_open_editor() {
    let src = production_source();
    let handler = src
        .split("fn handle_accessibility_action(")
        .nth(1)
        .and_then(|rest| rest.split("        if !ws.search.open {").next())
        .expect("handler before search");
    assert!(
        handler.contains("if let Some(kind) = accessibility_modal_input_kind(ws)")
            && handler.contains("self.modal_text_accessibility_action(ws, kind, request);"),
        "a screen reader's caret or text change on a modal input must reach its editor"
    );
    let action = kettle_test_support::method_body(&src, "modal_text_accessibility_action");
    let composing = action
        .find("if ws.ime_preedit.is_some() {")
        .expect("an active composition is left alone");
    assert!(composing < action.find("modal_editor_mut(ws)").expect("the editor"));
    for line in [
        "editor.set_character_selection(",
        "editor.replace_all(&value, crate::modal_input::MAX_MODAL_INPUT_BYTES);",
        "editor.insert(&value, crate::modal_input::MAX_MODAL_INPUT_BYTES);",
        "self.modal_edited(ws, &before);",
    ] {
        assert!(action.contains(line), "{line}");
    }
    let edited = kettle_test_support::method_body(&src, "modal_edited");
    assert!(edited.contains("self.background_edit.cancel_path_check(ws);"));
    assert!(edited.contains("reset_modal_results(ws);"));
}

#[test]
fn settings_inline_edit_exposes_text_caret_and_actions() {
    let mut ws = WindowState::new(1, Mux::new());
    ws.settings_text_edit = super::begin_settings_text_edit("background-image", "/tmp/image.png");
    let overlay = kettle_render::Overlay {
        settings: Some(kettle_render::SettingsOverlay {
            search_query: String::new(), search_focused: false, search_placeholder: String::new(), no_matches: String::new(),
            categories: vec!["Background".into()],
            active_category: 0,
            label_cols: 20,
            value_cols: 20,
            background_page: true,
            rows: vec![kettle_render::SettingsRow {
            description: String::new(), category: 0, control: Default::default(),
                label: "Background image".into(),
                value: String::new(),
                disabled: false,
                ..Default::default()
            }],
            focused_row: 0,
            title: "Settings".into(),
            hints: Vec::new(),
            footer_note: None,
            ..Default::default()
        }),
        text_field: Some(kettle_render::TextFieldOverlay {
            picker_header: false,
            placeholder: String::new(),
            text: "/tmp/image.png".into(),
            cursor_byte: 4,
            selection: Some((4, 14)),
            horizontal_scroll: 0,
            rect: (10.0, 20.0, 400.0, 24.0),
            prefix: String::new(),
            hint: String::new(),
            accent_palette: 0,
        }),
        ..Default::default()
    };
    let projection =
        super::modal_accessibility_projection(&overlay, (800.0, 600.0), (8.0, 16.0), 1.0, &EN_TEXT);
    let (id, input) = projection
        .nodes
        .iter()
        .find(|(_, node)| node.role() == accesskit::Role::TextInput && node.label() == Some("Background image"))
        .expect("Settings inline edit must expose a TextInput");
    assert_eq!(projection.focus, Some(*id));
    assert_eq!(input.value(), Some("/tmp/image.png"));
    let kind = super::accessibility_modal_input_kind(&ws)
        .expect("Settings editor must accept accessibility actions");
    assert_eq!(*id, super::accessibility_modal_id(kind, 1));
    let run_id = super::accessibility_modal_text_run_id(kind);
    let run = &projection
        .nodes
        .iter()
        .find(|(id, _)| *id == run_id)
        .unwrap()
        .1;
    assert_eq!(run.value(), input.value());
    let selection = input.text_selection().unwrap();
    assert_eq!(
        (
            selection.anchor.character_index,
            selection.focus.character_index
        ),
        (14, 4)
    );
    for action in [
        accesskit::Action::SetValue,
        accesskit::Action::ReplaceSelectedText,
        accesskit::Action::SetTextSelection,
    ] {
        assert!(input.supports_action(action));
    }
    super::modal_editor_mut(&mut ws)
        .unwrap()
        .replace_all("new.png", crate::modal_input::MAX_MODAL_INPUT_BYTES);
    assert_eq!(
        ws.settings_text_edit.as_ref().unwrap().buf.text(),
        "new.png"
    );
}

#[test]
fn terminal_accessibility_keeps_each_row_on_its_own_line() {
    let ids = [
        accesskit::NodeId(1),
        accesskit::NodeId(2),
        accesskit::NodeId(3),
    ];
    let runs =
        super::terminal_accessibility_runs("first\n\nthird", (10.0, 20.0, 80.0, 60.0), 20.0, &ids);
    assert_eq!(
        runs.len(),
        3,
        "each terminal row needs a separate accessible line"
    );
    for (index, ((id, node), value)) in runs.iter().zip(["first\n", "\n", "third"]).enumerate() {
        assert_eq!(*id, ids[index]);
        assert_eq!(node.value(), Some(value));
        assert_eq!(
            node.character_lengths()
                .iter()
                .map(|&n| n as usize)
                .sum::<usize>(),
            value.len()
        );
        assert_eq!(
            node.bounds(),
            Some(accesskit::Rect::new(
                10.0,
                20.0 + index as f64 * 20.0,
                90.0,
                40.0 + index as f64 * 20.0
            ))
        );
        assert!(node.previous_on_line().is_none() && node.next_on_line().is_none());
    }
}

#[test]
fn terminal_accessibility_runs_mark_each_word_start() {
    // Orca's word echo reads the word before the caret; without word starts
    // it repeated the whole line, prompt included, after every typed word.
    let ids = [accesskit::NodeId(1), accesskit::NodeId(2)];
    let runs = super::terminal_accessibility_runs(
        "fixture:~/project$ echo  orca-check\n  indented",
        (0.0, 0.0, 80.0, 40.0),
        20.0,
        &ids,
    );
    assert_eq!(runs[0].1.word_starts(), &[0, 19, 25]);
    // A row's leading spaces are a word of their own.
    assert_eq!(runs[1].1.word_starts(), &[0, 2]);
}

#[test]
fn accessibility_word_starts_leave_rows_past_accesskit_indices_whole() {
    // AccessKit looks a caret up as a u8 index, and a caret can sit at the
    // run's length: from 256 characters it would wrap onto the wrong word, so
    // such a row stays one word.
    let fits = super::accessibility_word_starts((0..255).map(|index| index % 2 == 1));
    assert_eq!(fits.len(), 128);
    assert_eq!(fits.last(), Some(&254));
    let long = super::accessibility_word_starts((0..256).map(|index| index % 2 == 1));
    assert!(long.is_empty());
    assert_eq!(super::accessibility_word_starts(std::iter::empty()), &[] as &[u8]);
}

#[test]
fn completion_accessibility_positions_are_zero_based() {
    for position in 0..2 {
        let candidate = kettle_render::CompletionOverlayRow {
            label: format!("result {position}"),
            description: String::new(),
            position,
        };
        let node =
            super::completion_accessibility_row(&candidate, position == 0, (0.0, 0.0, 100.0, 20.0));
        assert_eq!(
            node.position_in_set(),
            Some(position),
            "completion positions must stay zero-based"
        );
        assert!(node.position_in_set().unwrap() < 2);
    }
}

#[test]
fn review_allocated_terminal_rows_do_not_alias_preview_lanes() {
    let lanes: HashSet<_> = (1..128)
        .flat_map(|pane| (0..32).map(move |part| super::accessibility_lane_id(pane, part).unwrap()))
        .collect();
    let mut allocated = HashSet::new();
    for _ in 0..4096 {
        let id = super::next_terminal_accessibility_row_id();
        assert!(allocated.insert(id), "terminal row IDs must be unique");
        assert!(
            !lanes.contains(&id),
            "allocated row {id:?} aliases a preview lane"
        );
        assert!(super::accessibility_lane_part(id).is_none());
    }
}

#[test]
fn accessible_editor_characters_follow_graphemes() {
    let text = "a\u{301}\u{1f469}\u{200d}\u{1f4bb}b";
    let mut editor = crate::text_editor::TextEditor::from_text(text.into(), 1024);
    editor.set_character_selection(2, 1);
    assert_eq!(
        editor.directed_selection(),
        Some((14, 3)),
        "accessible selection indices must select whole editor graphemes"
    );
    let overlay = kettle_render::Overlay {
        palette_query: Some(text.into()),
        text_field: Some(kettle_render::TextFieldOverlay {
            picker_header: false,
            placeholder: String::new(),
            text: text.into(),
            cursor_byte: 3,
            selection: Some((3, 14)),
            horizontal_scroll: 0,
            rect: (0.0, 0.0, 400.0, 26.0),
            prefix: String::new(),
            hint: String::new(),
            accent_palette: 0,
        }),
        ..Default::default()
    };
    let projection =
        super::modal_accessibility_projection(&overlay, (800.0, 600.0), (8.0, 16.0), 1.0, &EN_TEXT);
    let input = projection
        .nodes
        .iter()
        .find(|(_, n)| n.role() == accesskit::Role::TextInput)
        .unwrap();
    let run = projection
        .nodes
        .iter()
        .find(|(id, _)| Some(id) == input.1.children().first())
        .unwrap();
    assert_eq!(
        run.1.character_lengths(),
        &[3, 11, 1],
        "AccessKit lengths are UTF-8 bytes per grapheme"
    );
    let selection = input.1.text_selection().unwrap();
    assert_eq!(
        (
            selection.anchor.character_index,
            selection.focus.character_index
        ),
        (2, 1)
    );
}

#[test]
fn accessibility_editor_runs_keep_oversized_graphemes_atomic() {
    let text = format!("a{}b", "\u{301}".repeat(200));
    let characters = crate::text_editor::EditorCharacters::new(&text);
    let run = super::accessibility::editor_accessibility_run(&characters);
    assert_eq!(run.value(), Some("\u{fffd}b"));
    assert_eq!(run.character_lengths(), &[3, 1]);
    assert_eq!(run.word_starts(), &[0]);
    let characters = crate::text_editor::EditorCharacters::new("open  file.png");
    let run = super::accessibility::editor_accessibility_run(&characters);
    assert_eq!(run.word_starts(), &[0, 6]);
    let mut editor = crate::search_input::SearchEditor::from_text(text, 1024);
    editor.set_character_selection(0, 1);
    assert_eq!(editor.selection(), Some(0..401));
    editor.move_right(false, false);
    editor.move_right(false, false);
    assert_eq!(editor.cursor(), 402);
}

#[test]
fn picker_accessibility_bounds_follow_header_rows_and_scroll() {
    let menu = picker_context_menu(
        layout_picker_list(
            "",
            20,
            &(0..30)
                .map(|index| format!("layout-{index}"))
                .collect::<Vec<_>>(),
            &EN_TEXT,
        ),
        (640.0, 820.0),
        (8.0, 16.0),
        (8.0, 16.0),
        46.0,
    )
    .unwrap();
    let card_rect = menu.card_rect();
    let header = (card_rect.0, card_rect.1, card_rect.2, 30.0);
    let overlay = kettle_render::Overlay {
        layout_picker_query: Some(String::new()),
        text_field: Some(kettle_render::TextFieldOverlay {
            picker_header: true,
            placeholder: String::new(),
            rect: header,
            text: String::new(),
            cursor_byte: 0,
            selection: None,
            prefix: String::new(),
            hint: String::new(),
            horizontal_scroll: 0,
            accent_palette: 0,
        }),
        context_menu: Some(menu),
        ..Default::default()
    };
    let projection =
        super::modal_accessibility_projection(&overlay, (640.0, 820.0), (8.0, 24.0), 1.0, &EN_TEXT);
    let bounds = |(x, y, w, h): kettle_render::Rect4| {
        accesskit::Rect::new(x as f64, y as f64, (x + w) as f64, (y + h) as f64)
    };
    let input = projection
        .nodes
        .iter()
        .find(|(_, node)| node.role() == accesskit::Role::TextInput)
        .unwrap();
    assert_eq!(input.1.bounds(), Some(bounds(header)));
    let menu = overlay.context_menu.as_ref().unwrap();
    let ids = super::accessibility_picker_option_ids(super::MODAL_KIND_LAYOUTS, &menu.rows);
    for (index, _) in menu.rows.iter().enumerate() {
        let node = &projection
            .nodes
            .iter()
            .find(|(id, _)| Some(*id) == ids[index])
            .unwrap()
            .1;
        assert_eq!(
            node.bounds(),
            menu.visible_row_rect(index).map(bounds)
        );
        assert_eq!(
            node.is_hidden(),
            menu.visible_row_rect(index).is_none()
        );
    }
    let dialog = projection
        .nodes
        .iter()
        .find(|(_, node)| node.role() == accesskit::Role::Dialog)
        .unwrap();
    assert_eq!(dialog.1.bounds(), Some(bounds(card_rect)));
}

#[test]
fn settings_search_and_row_descriptions_have_layout_bounds_and_text_actions() {
    let mut ws = WindowState::new(0, Mux::new());
    ws.settings_nav = Some(crate::settings::SettingsNav { search_focused: true, query: "font".into(), ..Default::default() });
    assert_eq!(super::accessibility_modal_input_kind(&ws), Some(super::MODAL_KIND_SETTINGS_SEARCH));
    let settings = kettle_render::SettingsOverlay {
        categories: vec!["Appearance".into()], search_query: "font".into(), search_focused: true,
        rows: vec![kettle_render::SettingsRow { label: "Font size".into(), value: "14 pt".into(),
            description: "Set the terminal font size in points.".into(), ..Default::default() }],
        ..Default::default()
    };
    let layout = kettle_render::settings_layout(&settings, (8.0, 16.0), (1280.0, 820.0), 8.0, 1.0);
    let overlay = kettle_render::Overlay {
        settings: Some(settings),
        text_field: Some(kettle_render::TextFieldOverlay {
            picker_header: false, text: "font".into(), cursor_byte: 4, placeholder: String::new(),
            selection: Some((0, 4)), rect: layout.search_rect, prefix: String::new(), hint: String::new(),
            horizontal_scroll: 0, accent_palette: 0 }), ..Default::default()
    };
    let projection = super::modal_accessibility_projection(&overlay, (1280.0, 820.0), (8.0, 16.0), 1.0, &EN_TEXT);
    let search_id = super::accessibility_modal_id(super::MODAL_KIND_SETTINGS_SEARCH, 1);
    assert_eq!(projection.focus, Some(search_id));
    let search = &projection.nodes.iter().find(|(id, _)| *id == search_id).unwrap().1;
    assert_eq!(search.role(), accesskit::Role::TextInput);
    assert_eq!(search.label(), Some("Search settings")); assert_eq!(search.value(), Some("font"));
    let r = layout.search_rect;
    assert_eq!(search.bounds(), Some(accesskit::Rect::new(r.0 as f64, r.1 as f64, (r.0 + r.2) as f64, (r.1 + r.3) as f64)));
    for action in [accesskit::Action::Focus, accesskit::Action::SetValue, accesskit::Action::ReplaceSelectedText, accesskit::Action::SetTextSelection] {
        assert!(search.supports_action(action));
    }
    assert!(search.text_selection().is_some());
    let row = &projection.nodes.iter().find(|(_, node)| node.role() == accesskit::Role::ListBoxOption).unwrap().1;
    assert!(row.label().unwrap().contains("Font size")); assert_eq!(row.value(), Some("14 pt"));
    assert!(row.description().unwrap().contains("Set the terminal font size in points."));
    let r = layout.rows[0].rect;
    assert_eq!(row.bounds(), Some(accesskit::Rect::new(r.0 as f64, r.1 as f64, (r.0 + r.2) as f64, (r.1 + r.3) as f64)));
}

#[test]
fn accessibility_search_focus_cancels_capture_and_routes_typing_to_query() {
    use accesskit::{Action, ActionRequest};
    use winit::keyboard::{Key, ModifiersState};
    for action in [
        Action::Focus,
        Action::Click,
        Action::SetValue,
        Action::ReplaceSelectedText,
        Action::SetTextSelection,
    ] {
        let mut ws = WindowState::new(0, Mux::new());
        ws.settings_nav = Some(crate::settings::SettingsNav {
            capturing: true,
            ..Default::default()
        });
        let request = ActionRequest {
            action,
            target_tree: accesskit::TreeId::ROOT,
            target_node: super::accessibility_modal_id(super::MODAL_KIND_SETTINGS_SEARCH, 1),
            data: None,
        };
        assert!(super::accessibility::focus_settings_search_accessibility(
            &mut ws, &request
        ));
        let nav = ws.settings_nav.as_mut().unwrap();
        assert!(nav.search_focused);
        assert!(
            !nav.capturing,
            "search focus must cancel chord capture for {action:?}"
        );
        assert_eq!(
            nav.search_key(
                &crate::settings::categories(&[], &[]),
                &Default::default(),
                &EN_TEXT,
                &Key::Character("f".into()),
                ModifiersState::empty(),
                false
            ),
            crate::settings::SearchRoute::Edit
        );
        assert!(!super::modals::edit_modal_text(
            &mut ws,
            &Key::Character("f".into()),
            || None,
            |_| false
        ));
        let text = crate::modal_input::accept_text(Some("f"), ws.mods).unwrap();
        assert!(crate::modal_input::push_text(
            super::modals::modal_editor_mut(&mut ws).unwrap(),
            text
        ));
        assert_eq!(ws.settings_nav.as_ref().unwrap().query.text(), "f");
    }
}

#[test]
fn completed_command_ticks_describe_status_and_exit_code_in_both_languages() {
    use super::accessibility::command_mark_accessibility_node;
    for language in [kettle_i18n::Language::En, kettle_i18n::Language::Es] {
        let tr = kettle_i18n::Translator::new(language);
        for code in [0, 7, -1] {
            let mark = kettle_core::term::CommandMark { row: 10, exit_code: code };
            let terminal = (0.0, 0.0, 300.0, 200.0);
            let column = (300.0 - 16.0, 12.0);
            let rect = kettle_core::scrollbar::command_tick_rect(terminal, column, 2.0, 0, 100, mark).unwrap();
            let node = command_mark_accessibility_node(mark, rect, &tr);
            assert!(node.description().unwrap().contains(&code.to_string()));
            let expected = if code == 0 { tr.command_mark_a11y_success(&code.to_string()) }
                else { tr.command_mark_a11y_failure(&code.to_string()) };
            assert_eq!(node.description(), Some(expected.as_str()));
            assert_eq!(node.bounds().unwrap(), accesskit::Rect::new(rect[0] as f64, rect[1] as f64, (rect[0] + rect[2]) as f64, (rect[1] + rect[3]) as f64));
        }
    }
}

#[test]
fn tab_accessibility_exposes_titles_selection_and_named_actions_on_both_axes() {
    for vertical in [false, true] {
        let mut bar = kettle_render::TabBar::hidden();
        bar.height = 28.0;
        bar.new_tab = if vertical {
            (0.0, 56.0, 120.0, 28.0)
        } else {
            (240.0, 0.0, 28.0, 28.0)
        };
        bar.new_tab_menu = if vertical {
            (120.0, 56.0, 28.0, 28.0)
        } else {
            (268.0, 0.0, 28.0, 28.0)
        };
        for index in 0..2 {
            let rect = if vertical {
                (0.0, index as f32 * 28.0, 148.0, 28.0)
            } else {
                (index as f32 * 120.0, 0.0, 120.0, 28.0)
            };
            bar.segments.push(kettle_render::TabSeg {
                idx: index,
                rect,
                title_rect: rect,
                hint: None,
                close: (rect.0 + rect.2 - 28.0, rect.1, 28.0, 28.0),
                title: format!("shell {index}"),
                path: None,
                active: index == 1,
                activity: kettle_render::TabActivity::Normal,
            });
        }
        for language in [kettle_i18n::Language::En, kettle_i18n::Language::Es] {
            let tr = kettle_i18n::Translator::new(language);
            let nodes = super::tab_accessibility_projection(&bar, &[10, 20], vertical, &tr);
            assert_eq!(
                nodes
                    .iter()
                    .filter(|(_, node)| node.role() == accesskit::Role::TabList)
                    .count(),
                1
            );
            let tabs: Vec<_> = nodes
                .iter()
                .filter(|(_, node)| node.role() == accesskit::Role::Tab)
                .collect();
            assert_eq!(tabs.len(), 2);
            assert_eq!(tabs[0].1.label(), Some("shell 0"));
            assert!(!tabs[0].1.is_selected().unwrap());
            assert!(tabs[1].1.is_selected().unwrap());
            assert!(tabs[0].1.supports_action(accesskit::Action::Click));
            let close = nodes
                .iter()
                .find(|(id, _)| *id == super::accessibility_tab_id(10, true))
                .unwrap();
            assert_eq!(close.1.label(), Some(tr.a11y_tab_close("shell 0").as_str()));
            assert_eq!(close.1.bounds().unwrap().y0, bar.segments[0].close.1 as f64);
            for text in [
                tr.text(kettle_i18n::Text::MenuNewTab),
                tr.text(kettle_i18n::Text::TabNewOptions),
            ] {
                assert!(nodes.iter().any(|(_, node)| node.label() == Some(text)
                    && node.supports_action(accesskit::Action::Click)));
            }
            // In a Kettle-drawn GNOME header bar the same button is the
            // window's primary menu, with window buttons or without.
            bar.linux_header = true;
            let header = super::tab_accessibility_projection(&bar, &[10, 20], vertical, &tr);
            assert!(header.iter().any(|(_, node)| {
                node.label() == Some(tr.text(kettle_i18n::Text::A11yMainMenu))
            }));
            bar.window_controls.push(kettle_render::WindowControlButton {
                action: kettle_render::WindowControl::Close,
                rect: (300.0, 0.0, 28.0, 28.0),
                label: "Close".into(),
                hovered: false,
                pressed: false,
            });
            let header = super::tab_accessibility_projection(&bar, &[10, 20], vertical, &tr);
            let main = tr.text(kettle_i18n::Text::A11yMainMenu);
            assert!(header.iter().any(|(_, node)| node.label() == Some(main)));
            assert!(
                !header
                    .iter()
                    .any(|(_, node)| node.label() == Some(tr.text(kettle_i18n::Text::TabNewOptions)))
            );
            bar.window_controls.clear();
            bar.linux_header = false;
            bar.height = 0.0;
            assert!(super::tab_accessibility_projection(&bar, &[10, 20], vertical, &tr).is_empty());
            bar.height = 28.0;
        }
    }
}

#[test]
fn persistent_notice_accessibility_matches_both_control_rectangles() {
    let geometry = kettle_render::persistent_notice_geometry(
        (41.0, 70.0, 500.0, 300.0),
        (8.0, 16.0),
        1.0, 2,
        15,
        11,
    )
    .unwrap();
    let toast = kettle_render::UpdateToastOverlay {
        geometry,
        message: EN_TEXT.process_exited(7),
        details: EN_TEXT.text(kettle_i18n::Text::ProcessRestart).into(),
        close: EN_TEXT.text(kettle_i18n::Text::ProcessClose).into(),
        opacity: 1.0,
        focused: None,
        hovered: None,
        pressed: None,
    };
    let nodes = super::persistent_notice_nodes(Some(10), &toast);
    assert_eq!(nodes.len(), 3);
    let status = nodes
        .iter()
        .find(|(_, n)| n.role() == accesskit::Role::Status)
        .unwrap();
    assert_eq!(status.1.label(), Some("Process exited with code 7"));
    for (part, rect) in [(1, geometry.details), (2, geometry.close)] {
        let (_, button) = nodes
            .iter()
            .find(|(id, _)| *id == super::persistent_notice_id(Some(10), part))
            .unwrap();
        assert!(button.supports_action(accesskit::Action::Click));
        let bounds = button.bounds().unwrap();
        assert_eq!(
            (bounds.x0, bounds.y0, bounds.x1, bounds.y1),
            (
                rect.0 as f64,
                rect.1 as f64,
                (rect.0 + rect.2) as f64,
                (rect.1 + rect.3) as f64
            )
        );
    }
    assert_ne!(
        super::persistent_notice_id(Some(10), 1),
        super::persistent_notice_id(None, 1)
    );
}

#[test]
fn config_notice_exposes_open_config_and_dismiss_with_the_shared_hit_rects() {
    use unicode_width::UnicodeWidthStr;
    for language in [kettle_i18n::Language::En, kettle_i18n::Language::Es] {
        let tr = kettle_i18n::Translator::new(language);
        let details = tr.text(kettle_i18n::Text::ConfigNoticeOpen).to_owned();
        let close = tr.text(kettle_i18n::Text::NoticeDismiss).to_owned();
        let toast = kettle_render::UpdateToastOverlay {
            geometry: kettle_render::persistent_notice_geometry(
                (0.0, 0.0, 800.0, 600.0), (8.0, 16.0), 1.0, 4,
                details.width(), close.width(),
            ).unwrap(),
            message: tr.config_notice("kettle.cfg:1"),
            details,
            close,
            opacity: 1.0,
            focused: None,
            hovered: None,
            pressed: None,
        };
        let nodes = super::persistent_notice_nodes(None, &toast);
        for (part, rect, label, hit) in [
            (1, toast.geometry.details, &toast.details, kettle_render::UpdateToastHit::Details),
            (2, toast.geometry.close, &toast.close, kettle_render::UpdateToastHit::Close),
        ] {
            let node = &nodes.iter()
                .find(|(id, _)| *id == super::persistent_notice_id(None, part)).unwrap().1;
            assert_eq!(node.label(), Some(label.as_str()));
            assert!(node.supports_action(accesskit::Action::Click));
            let bounds = node.bounds().unwrap();
            assert_eq!(
                (bounds.x0, bounds.y0, bounds.x1, bounds.y1),
                (rect.0 as f64, rect.1 as f64, (rect.0 + rect.2) as f64, (rect.1 + rect.3) as f64),
            );
            assert_eq!(
                toast.geometry.hit_test(rect.0 + rect.2 / 2.0, rect.1 + rect.3 / 2.0),
                Some(hit),
            );
        }
    }
}

/// The terminal node reads the viewport through the screen-reader text, which
/// keeps the blanks typed before the cursor, not the right-trimmed scrape
/// that merged a typed space into the next character.
#[test]
fn terminal_node_text_keeps_the_blanks_typed_before_the_cursor() {
    let src = production_source();
    let tree = src
        .split("fn accessibility_tree(&self, ws: &WindowState, overlay: &Overlay)")
        .nth(1)
        .and_then(|rest| rest.split("fn accessibility_key").next())
        .expect("accessibility_tree body");
    let flat: String = tree.split_whitespace().collect();
    assert!(
        flat.contains("lettext=pane.term.accessible_text().unwrap_or_default();"),
        "terminal text must come from Terminal::accessible_text"
    );
    assert!(
        !tree.contains("screen_text("),
        "the right-trimmed scrape drops a typed space until the next key"
    );
}

#[test]
fn accessibility_output_keeps_unfocused_text_out_after_carriage_return() {
    for (before, after, expected) in [
        ("result\r", "\n", "result"),
        ("\r           \r", "background result\r\n", "background result"),
        ("\x1b[2K", "\rbackground result\r\n", "background result"),
        ("\r\x1b[2Kback", "ground result\r\n", "background result"),
        ("\r\x1b[42m\x1b[2K", "background result\r\n", "background result"),
        ("\r\x1b[2Kres", "ult\r\n", "result"),
        ("\r", "\x1b[2Kresult\r\n", "result"),
        ("\r", "\x1b[10Xbackground result\r\n", "background result"),
        ("\r", "\x1b[40@background result\r\n", "background result"),
        ("\r", "\x1b[0\"q\x1b[?2Kbackground result\r\n", "background result"),
        ("\r", "\x1b[11Pbackground result\r\n", "background result"),
        ("\r\x1b]8;;https://example.org\x07background \x1b]8;;\x07", "result\r\n", "result"),
    ] {
        let output = observed_output(&[("background ", false), (before, true), (after, true)]);
        assert_eq!(output, [expected], "{before:?}");
    }
}

#[test]
fn accessibility_repeated_edits_keep_the_first_erase() {
    for (start, edit, end) in [
        ("\r\x1b[3C", "\x1b[X", ""),
        ("\r\x1b[3C", "\x1b[@\x1b[P", ""),
        ("\x1b[2;1Hx\r", "\x1b[@\x1b[P", "\x1b[H"),
        ("\x1b[2;1Hx\r", "\x1b[L\x1b[M", "\x1b[H"),
        ("\x1b[2;1H", "\x1b[L\x1b[2K\x1b[M", "\x1b[H"),
        ("\x1b[?69h\x1b[1;10s\x1b[2;1H", "\x1b[L\x1b[2K\x1b[M", "\x1b[H"),
        ("\x1b[2;1H", "\x1b[M\x1b[2K\x1b[L", "\x1b[H"),
        ("\x1b[2;1H", "\x1b[L\x1b[3;1H\x1b[@\x1b[2;1H\x1b[M", "\x1b[H"),
    ] {
        let edits = edit.repeat(200);
        let output = observed_output(&[
            ("foo\r", false),
            (&format!("\x1b[2Kfoo ready{start}{edits}{end}\r\n"), true),
        ]);
        assert_eq!(output, ["foo ready"]);
    }
}

#[test]
fn accessibility_deleting_a_suffix_does_not_announce_the_remaining_text() {
    for (edit, leave) in [("", "\x1b[3D\x1b[K\r\n"), ("\x1b[3D\x1b[K", "\r\n"), ("\x1b[3Dxyz", "\x1b[3D\x1b[K\r\n")] {
        let output = observed_output(&[("background...", false), (edit, true), (leave, true)]);
        assert!(output.is_empty(), "{output:?}");
    }
}

#[test]
fn accessibility_erase_below_the_cursor_allows_repeated_output() {
    for (clear, write) in [
        ("\x1b[J", "new\r\nbravo ready\r\n"),
        ("\x1b[2;1H     \x1b[H\x1b[2K", "new\r\nbravo ready\r\n"),
        ("", "\x1b[Jnew\r\nbravo ready\r\n"),
    ] {
        let output = observed_output(&[
            ("alpha\r\nbravo\r\n", true),
            ("\x1b[H", true),
            (clear, true),
            (write, true),
        ]);
        assert_eq!(output, ["alpha\nbravo", "new\nbravo ready"]);
    }
}

#[test]
fn accessibility_follows_rows_moved_by_insert_and_delete_line() {
    for (edit, expected) in [
        ("\x1b[Lbravo ready\r\n\r\n", "bravo ready"),
        ("\x1b[M\x1b[7C ready\r\n", "ready"),
        ("\x1b[2Mbravo ready\r\n", "bravo ready"),
    ] {
        let output = observed_output(&[("top\r\nbravo\r\ncharlie\r\x1b[A", false), (edit, true)]);
        assert_eq!(output, [expected], "{edit:?}");
    }
}

#[test]
fn accessibility_replacing_a_suffix_announces_only_the_replacement() {
    let output = observed_output(&[
        ("foo bar baz", false),
        ("\x1b[1;5H\x1b[3XNEW\x1b[1;9H\x1b[2XOK\r\n", true),
    ]);
    assert_eq!(output, ["NEW OKz"]);
    let output = observed_output(&[
        ("foo stuff\r", false),
        ("\x1b[3C\x1b[K ready\r\n", true),
    ]);
    assert_eq!(output, ["ready"]);
}

#[test]
fn accessibility_announces_a_restored_word_only_after_a_different_write() {
    for (old, rewrite, want) in [
        ("foo", "foo\rfoo", ""),
        ("foo", "bar\rfoo", "foo"),
        ("foo", "foz\rfoo", "foo"),
        (" foo", "界\r foo", "foo"),
        ("a b", "\x1b[2G界\x1b[2G b", "b"),
        ("\x1b[?2027h foo", "❤\u{fe0f}\r foo", "foo"),
        ("\x1b[?2027h⌚\u{fe0e}foo", "⌚\r foo", "foo"),
        ("Cafe\u{301}", "Cafe\rCafe\u{301}", "Cafe\u{301}"),
        ("e\u{301}", "e\u{300}\re\u{301}", "e\u{301}"),
        ("e\u{301}", "e\re\u{301}", "e\u{301}"),
        ("e", "e\u{301}\re", "e"),
        ("e\u{301}", "e\u{301}", ""),
        ("\x1b[?2027h⌚\u{fe0e}b", "⌚\u{fe0e}b", ""),
    ] {
        let output = observed_output(&[
            (&format!("{old}\r"), false),
            (&format!("{rewrite}\r\n"), true),
        ]);
        assert_eq!(output, want.lines().collect::<Vec<_>>(), "{rewrite:?}");
    }
}

#[test]
fn accessibility_erasing_a_word_allows_the_same_word_again() {
    for erase in [
        "\x1b[3X",
        "\x1b[2C\x1b[1K\r",
        "\x1b[3P\x1b[3@",
        "\x1b[3@",
        "\x1b[1;1;1;3$z",
        "\x1b[1;1;1;3${",
    ] {
        let output = observed_output(&[
            ("foo bar\r", false),
            (&format!("{erase}foo\x1b[K ready\r\n"), true),
        ]);
        assert_eq!(output, ["foo ready"], "{erase:?}");
    }
    for (erase, after, expected) in [
        ("\rbar\r", "foo\x1b[K ready\r\n", "foo ready"),
        ("\r   \r", "foo\x1b[K ready\r\n", "foo ready"),
        ("\x1b[1;5H   \x1b[1;5H", "bar ready\r\n", "bar ready"),
        ("\r   \x1b[1;8H", " ready\r\n", "ready"),
    ] {
        let output = observed_output(&[("foo bar", false), (erase, true), (after, true)]);
        assert_eq!(output, [expected], "{erase:?}");
    }
    let output = observed_output(&[
        ("top\r\nfoo\x1b[2;1H", false),
        ("   \r\x1b[L", true),
        ("\x1b[3;1Hfoo ready\r\n", true),
    ]);
    assert_eq!(output, ["foo ready"]);
    let output = observed_output(&[("foo bar", false), ("\r   \x1b[1;8H ready\r\n", true)]);
    assert_eq!(output, ["ready"]);
    for (after, expected) in [
        ("\x1b[P\r\n", vec![]),
        ("\x1b[P\x1b[3Cready\r\n", vec!["ready"]),
    ] {
        let output = observed_output(&[("foo\r", false), ("\x1b[@", true), (after, true)]);
        assert_eq!(output, expected);
    }
}

#[test]
fn accessibility_erasing_indented_text_allows_the_same_prefix_again() {
    for erase in ["\x1b[K", "\x1b[3P", "\x1b[3X", "\x1b[40@"] {
        let output = observed_output(&[
            ("\x1b[3Cfoo\r", false),
            (&format!("\x1b[3C{erase}foo ready\r\n"), true),
        ]);
        assert_eq!(output, ["foo ready"], "{erase:?}");
    }
}

#[test]
fn accessibility_scrolling_a_partial_region_keeps_fixed_rows() {
    let output = observed_output(&[
        ("aaaabbbbcc\r\nxxxx\x1b[?69h\x1b[5;10s\x1b[2;11H", false),
        ("\x1b[T\x1b[1;5H\x1b[K\x1b[2;11H yes\r\n", true),
    ]);
    assert_eq!(output, ["yes"]);
    let output = observed_output(&[
        ("ab\u{754c}xyz\r\nxxxx5\x1b[2;6H", false),
        ("\x1b[1;5H\x1b[K\x1b[?69h\x1b[1;4s\x1b[2;6H\x1b[T\r\n", true),
    ]);
    assert!(output.is_empty());
    for rows in [
        "ab\u{754c}\r\nxxxx5\x1b[?69h\x1b[1;4s\x1b[2;6H",
        "abc\u{754c}\r\nxxxx5\x1b[?69h\x1b[2;4s\x1b[2;6H",
        "abc\u{754c}xyz\r\n1234567890\x1b[?69h\x1b[5;10s\x1b[2;11H",
    ] {
        assert!(observed_output(&[(rows, false), ("\x1b[T\r\n", true)]).is_empty());
    }
    for prefix in ["xx", "xxxx", "xxxxa"] {
        let output = observed_output(&[
            (&format!("\x1b[?69h\x1b[5;10saaaabbbbcc\x1b[2;1H{prefix}"), false),
            ("\x1b[T\x1b[2;5HNEW\r\n", true),
        ]);
        assert_eq!(output, ["NEWbcc"], "{prefix}");
    }
    let output = observed_output(&[
        ("\x1b[?69h\x1b[1;10spwd\r\n/home", true),
        ("\x1b[T\r\n", true),
    ]);
    assert_eq!(output, ["pwd"]);
    let output = observed_output(&[
        ("\x1b[?69h\x1b[1;10spwd\r\n/home", false),
        ("\x1b[T\x1b[2;4H ready\r\n", true),
    ]);
    assert_eq!(output, ["ready"]);
    let output = observed_output(&[
        ("\x1b[3;1Hfoo\x1b[1;2r", false),
        ("\r\n\r\nfoo ready\r\n", true),
    ]);
    assert_eq!(output, ["foo ready"]);
}

#[test]
fn accessibility_cursor_motion_does_not_repeat_output() {
    for (start, motion) in [
        ("\x1b[1;6H", "\x1b[B"),
        ("\x1b[1;6H", "\x1b[K\x1b[B"),
        ("\x1b[H", "\x1b[5C"),
        ("\x1b[T", ""),
    ] {
        let output = observed_output(&[
            ("alpha\r\nbravo\r\n", true),
            (start, true),
            (motion, true),
            ("\r\n", true),
        ]);
        assert_eq!(output, ["alpha\nbravo"], "{motion:?}");
    }
}

#[test]
fn accessibility_a_redraw_above_the_cursor_keeps_its_start() {
    let output = observed_output(&[("ok\r\n", true), ("\x1b[H\x1b[2Kresult\r", true), ("\n", true)]);
    assert_eq!(output, ["ok", "result"]);
}

#[test]
fn accessibility_returning_to_an_unfinished_line_keeps_its_start() {
    let output = observed_output(&[
        ("ok\r\nres", true),
        ("\x1b[A", true),
        (concat!("\x1b[B", "ult ready\r\n"), true),
    ]);
    assert_eq!(output, ["ok", "result ready"]);
}

#[test]
fn accessibility_clearing_the_screen_does_not_read_the_old_prompt() {
    let output = observed_output(&[
        ("top\r\nfoo\r", false),
        ("   \x1b[H\x1b[2Jfoo ready\r\n", true),
    ]);
    assert_eq!(output, ["foo ready"]);
    for (home, clear) in [
        ("", "\x1b[H\x1b[2J$ "),
        ("\x1b[H", "\x1b[2J$ "),
        ("", "\x1b[H\x1b[2J\x1b[2J$ "),
    ] {
        let output = observed_output(&[("ok\r\n$ ", true), (home, true), (clear, true)]);
        assert_eq!(output, ["ok"]);
    }
    let output = observed_output(&[
        ("ok\r\n", true),
        ("\x1b[H\x1b[J", true),
        ("$ ", true),
        ("\x1b[H\x1b[2J$ ", true),
    ]);
    assert_eq!(output, ["ok"]);
    let output = observed_output(&[
        ("ok\r\nres", true),
        ("ult\r\n\x1b[H\x1b[2J$ \x1b[H\x1b[2Jdone\r\n", true),
    ]);
    assert_eq!(output, ["ok", "result\ndone"]);
    for lines in [
        "one\r\ntwo\r\n\x1b[H\r\n",
        "one\x1b[Etwo\x1b[E",
        "one\x1b[2;1Htwo\x1b[3;1H",
        "one\r\x1b[Btwo\r\x1b[B",
    ] {
        let output = observed_output(&[(&format!("{lines}\x1b[H\x1b[2J$ "), true)]);
        assert_eq!(output, ["one\ntwo"]);
    }
}

fn observed_output(chunks: &[(&str, bool)]) -> Vec<String> {
    use alacritty_terminal::{Term, event::VoidListener, vte::ansi::Processor};

    let size = kettle_core::term::TermSize::new(40, 4);
    let mut term = Term::new(Default::default(), &size, VoidListener);
    let mut parser: Processor = Default::default();
    let mut state = super::OutputAnnouncement::default();
    let mut spoken = Vec::new();
    state.update(term.output_snapshot(), true, &EN_TEXT);
    for &(text, focused) in chunks {
        parser.advance(&mut term, text.as_bytes());
        let serial = state.serial;
        state.update(term.output_snapshot(), focused, &EN_TEXT);
        if state.serial != serial {
            spoken.push(state.text.clone());
        }
    }
    spoken
}

#[test]
fn accessibility_deactivation_releases_both_screens_and_restarts_output() {
    let (mut fixture, _captures) = foreign_key_fixture();
    let ws = &mut fixture.ws;
    for &id in &fixture.ids {
        observe_foreign_output(ws, id);
        ws.mux.panes[&id].term.term.lock().unwrap().swap_alt();
        observe_foreign_output(ws, id);
        let term = ws.mux.panes[&id].term.term.lock().unwrap();
        assert!(term.grid().tracks_output() && term.primary_grid().tracks_output());
    }
    ws.deactivate_accessibility();
    for pane in ws.mux.panes.values() {
        let mut term = pane.term.term.lock().unwrap();
        assert!(!term.grid().tracks_output() && !term.primary_grid().tracks_output());
        term.swap_alt();
    }
    assert!(ws.accessibility_output.borrow().is_empty());
    let id = fixture.ids[0];
    let mut parser: alacritty_terminal::vte::ansi::Processor = Default::default();
    for (text, active, want) in [
        ("old\r\n", false, ""),
        ("re", true, ""),
        ("sult\r\n", true, "result"),
    ] {
        let mut term = ws.mux.panes[&id].term.term.lock().unwrap();
        parser.advance(&mut *term, text.as_bytes());
        assert_eq!(term.grid().tracks_output(), active);
        drop(term);
        observe_foreign_output(ws, id);
        assert_eq!(ws.accessibility_output.borrow()[&id].text, want);
    }
}

#[test]
fn moving_a_tab_releases_both_screens_in_every_pane() {
    let (mux, left, right) = title_test_split_mux();
    let mut source = WindowState::new(1, mux);
    let mut target = WindowState::new(2, Mux::new());
    target.deactivate_accessibility();
    for id in [left, right] {
        observe_foreign_output(&source, id);
        source.mux.panes[&id].term.term.lock().unwrap().swap_alt();
        observe_foreign_output(&source, id);
    }
    target.mux.attach_tab(source.mux.detach_tab(0).unwrap(), None);
    source.deactivate_accessibility();
    for id in [left, right] {
        let term = target.mux.panes[&id].term.term.lock().unwrap();
        assert!(!term.grid().tracks_output() && !term.primary_grid().tracks_output());
    }
}

#[test]
fn accessibility_pane_lifetime_prunes_churn_and_moves_without_an_adapter() {
    use super::OutputAnnouncement;
    use winit::keyboard::Key;

    fn record(ws: &WindowState, pane: u64, text: &str) {
        App::note_accessibility_input(ws, &[pane], &Key::Character("x".into()), Some("x"));
        let mut output = ws.accessibility_output.borrow_mut();
        let state = output.get_mut(&pane).unwrap();
        state.seen = Some(kettle_core::grid_text::OutputCursor::default());
        state.text = text.into();
        state.serial = 7;
        state.input_row = Some(23);
        ws.accessibility_text_rows
            .borrow_mut()
            .insert(pane, vec![accesskit::NodeId(pane)]);
    }
    fn retained(ws: &WindowState, pane: u64, expected: &OutputAnnouncement) {
        let output = ws.accessibility_output.borrow();
        let state = &output[&pane];
        assert_eq!(state.seen, expected.seen);
        assert_eq!(state.text, expected.text);
        assert_eq!(state.serial, expected.serial);
        assert_eq!(state.input_row, expected.input_row);
        assert_eq!(state.typing, expected.typing);
        assert_eq!(
            ws.accessibility_text_rows.borrow()[&pane],
            [accesskit::NodeId(pane)]
        );
    }

    let (mux, panes) = title_test_tab_mux(3);
    let mut ws = WindowState::new(1, mux);
    let keep = panes[0];
    let gone = panes[1];
    assert!(ws.window.is_none() && ws.accessibility.is_none());
    record(&ws, keep, "retained announcement");
    record(&ws, gone, "departed announcement");
    let expected = ws.accessibility_output.borrow()[&keep].clone();
    assert!(expected.typing);
    assert!(!ws.mux.close_tab_at(1));
    // Equal cardinalities do not imply that the cached ids are still live.
    assert_eq!(ws.accessibility_output.borrow().len(), ws.mux.panes.len());
    ws.take_closed_panes();
    assert_eq!(
        ws.accessibility_output.borrow().len(),
        1,
        "departed pane text must be released even without an adapter"
    );
    assert_eq!(ws.accessibility_text_rows.borrow().len(), 1);
    retained(&ws, keep, &expected);

    let cfg = title_test_config();
    let argv = title_test_argv();
    let waker: kettle_core::Waker = Arc::new(|| {});
    for iteration in 0..18 {
        if iteration % 3 == 0 {
            assert!(ws.mux.focus_pane(keep));
            ws.mux
                .split_with(
                    Dir::Horizontal,
                    &cfg,
                    80,
                    24,
                    8,
                    16,
                    waker.clone(),
                    argv.clone(),
                    None,
                )
                .unwrap();
        } else {
            ws.mux
                .new_tab_with(&cfg, 80, 24, 8, 16, waker.clone(), &argv, None)
                .unwrap();
        }
        let pane = ws.mux.active_focus().unwrap();
        record(&ws, pane, "temporary announcement");
        match iteration % 3 {
            0 => {
                assert!(!ws.mux.close_focused());
            }
            1 => {
                assert!(!ws.mux.close_tab());
            }
            _ => {
                ws.mux.panes.get_mut(&pane).unwrap().closed = true;
                assert!(!ws.mux.reap().mux_empty);
            }
        }
        ws.take_closed_panes();
        assert!(!ws.mux.panes.contains_key(&pane));
        assert_eq!(ws.accessibility_output.borrow().len(), 1);
        assert_eq!(ws.accessibility_text_rows.borrow().len(), 1);
        retained(&ws, keep, &expected);
    }

    let (mux, target_panes) = title_test_tab_mux(1);
    let mut target = WindowState::new(2, mux);
    let target_keep = target_panes[0];
    assert!(target.window.is_none() && target.accessibility.is_none());
    record(&target, target_keep, "target announcement");
    target
        .accessibility_output
        .borrow_mut()
        .get_mut(&target_keep)
        .unwrap()
        .typing = false;
    let target_expected = target.accessibility_output.borrow()[&target_keep].clone();
    ws.mux
        .new_tab_with(&cfg, 80, 24, 8, 16, waker, &argv, None)
        .unwrap();
    let moving = ws.mux.active_focus().unwrap();
    record(&ws, moving, "moving announcement");
    let detached = ws.mux.detach_tab(ws.mux.active).unwrap();
    target.mux.attach_tab(detached, None);
    assert!(
        ws.take_closed_panes().is_empty(),
        "moving is not a process close"
    );
    target.take_closed_panes();
    assert_eq!(ws.accessibility_output.borrow().len(), 1);
    retained(&ws, keep, &expected);
    retained(&target, target_keep, &target_expected);
    record(&target, moving, "moved announcement");
    target.take_closed_panes();
    assert_eq!(target.accessibility_output.borrow().len(), 2);
    let detached = target.mux.detach_tab(target.mux.active).unwrap();
    ws.mux.attach_tab(detached, None);
    assert!(target.take_closed_panes().is_empty());
    ws.take_closed_panes();
    assert_eq!(target.accessibility_output.borrow().len(), 1);
    assert_eq!(
        ws.accessibility_output.borrow().len(),
        1,
        "a returning pane must not revive its old window-local record"
    );
    retained(&ws, keep, &expected);
    retained(&target, target_keep, &target_expected);
    assert!(target.mux.close_window());
    target.take_closed_panes();
    assert!(target.accessibility_output.borrow().is_empty());
    assert!(target.accessibility_text_rows.borrow().is_empty());
    assert!(ws.mux.close_window());
    ws.take_closed_panes();
    assert!(ws.accessibility_output.borrow().is_empty());
    assert!(ws.accessibility_text_rows.borrow().is_empty());
}

#[test]
fn pending_profile_palette_accessibility_explains_reopening_without_visual_hints() {
    use kettle_i18n::{Language, Text, Translator};

    for language in [Language::En, Language::Es] {
        let tr = Translator::new(language);
        let snapshots: [Option<Vec<String>>; 3] =
            [None, Some(Vec::new()), Some(vec!["work".into()])];
        for snapshot in snapshots {
            let mut ws = WindowState::new(1, Mux::new());
            super::profiles::open_profile_palette(&mut ws, snapshot.as_deref());
            for query in [String::new(), "query".repeat(40)] {
                ws.palette_input = Some((query.as_str().into(), 0));
                let commands = super::palette_entries(
                    None,
                    &tr,
                    ws.palette_profiles.as_deref(),
                    kettle_config::BroadcastDefault::default(),
                );
                if snapshot.is_none() {
                    assert!(!commands.iter().any(|entry| matches!(
                        entry.action,
                        Action::LaunchProfile(_) | Action::OpenProfilesDirectory
                    )));
                }
                let overlay = kettle_render::Overlay {
                    tr,
                    palette_query: Some(query.clone()),
                    context_menu: super::picker_context_menu(
                        super::open_picker_list(
                            &ws,
                            &kettle_config::Config::default(),
                            "dark-theme",
                            &tr,
                            None,
                        )
                        .unwrap(),
                        (360.0, 240.0),
                        (8.0, 16.0),
                        (8.0, 16.0),
                        0.0,
                    ),
                    text_field: Some(kettle_render::TextFieldOverlay {
                        picker_header: true,
                        placeholder: String::new(),
                        text: query.clone(),
                        cursor_byte: query.len(),
                        selection: None,
                        horizontal_scroll: 0,
                        rect: (16.0, 24.0, 328.0, 32.0),
                        prefix: String::new(),
                        hint: String::new(),
                        accent_palette: 5,
                    }),
                    ..Default::default()
                };
                let base = super::modal_accessibility_projection(
                    &overlay,
                    (360.0, 240.0),
                    (8.0, 16.0),
                    1.0,
                    &tr,
                );
                let projected = super::modal_accessibility_projection_for_window(
                    &overlay,
                    &ws,
                    (360.0, 240.0),
                    (8.0, 16.0),
                    1.0,
                    &tr,
                );
                assert_eq!(projected.roots, base.roots);
                assert_eq!(projected.focus, base.focus);
                if snapshot.is_some() {
                    assert_eq!(
                        projected.nodes, base.nodes,
                        "ready-empty and ready-nonempty keep the original projection unchanged"
                    );
                    continue;
                }
                let full = tr.text(Text::MenuProfilesPending);
                assert_ne!(full, tr.text(Text::PickerProfilesPending));
                let input = projected
                    .nodes
                    .iter()
                    .find(|(_, node)| node.role() == accesskit::Role::TextInput)
                    .unwrap();
                assert_eq!(input.1.description(), Some(full));
                assert_eq!(input.1.value(), Some(query.as_str()));
                let status = projected
                    .nodes
                    .iter()
                    .find(|(_, node)| node.role() == accesskit::Role::Status)
                    .unwrap();
                assert_eq!(status.1.label(), Some(full));
                assert_eq!(status.1.live(), Some(accesskit::Live::Polite));
                assert!(!status.1.supports_action(accesskit::Action::Click));
                assert!(!status.1.supports_action(accesskit::Action::Focus));
                let dialog = projected
                    .nodes
                    .iter()
                    .find(|(_, node)| node.role() == accesskit::Role::Dialog)
                    .unwrap();
                assert!(dialog.1.children().contains(&status.0));
                let list = projected
                    .nodes
                    .iter()
                    .find(|(_, node)| node.role() == accesskit::Role::ListBox)
                    .unwrap();
                let old_list = base
                    .nodes
                    .iter()
                    .find(|(_, node)| node.role() == accesskit::Role::ListBox)
                    .unwrap();
                assert_eq!(
                    list.1.children(),
                    old_list.1.children(),
                    "status is outside ranked result indexes"
                );
                assert!(!list.1.children().contains(&status.0));
                assert_eq!(projected.nodes.len(), base.nodes.len() + 1);
                let ids: HashSet<_> = projected.nodes.iter().map(|(id, _)| *id).collect();
                assert_eq!(ids.len(), projected.nodes.len());
            }
            // A captured pending snapshot must not leak a status after the
            // palette closes or into another modal's projection.
            for overlay in [
                kettle_render::Overlay::default(),
                kettle_render::Overlay {
                    ssh_query: Some("host".into()),
                    ..Default::default()
                },
            ] {
                let base = super::modal_accessibility_projection(
                    &overlay,
                    (360.0, 240.0),
                    (8.0, 16.0),
                    1.0,
                    &tr,
                );
                let projected = super::modal_accessibility_projection_for_window(
                    &overlay,
                    &ws,
                    (360.0, 240.0),
                    (8.0, 16.0),
                    1.0,
                    &tr,
                );
                assert_eq!(projected.nodes, base.nodes);
                assert_eq!(projected.roots, base.roots);
                assert_eq!(projected.focus, base.focus);
            }
        }
    }
}

/// A screen reader hears a picker's placeholder as the field's placeholder,
/// not as its value: the keyboard-shortcut list says what it searches.
#[test]
fn picker_placeholder_is_the_inputs_placeholder_not_its_value() {
    let es = kettle_i18n::Translator::new(kettle_i18n::Language::Es);
    let placeholder = es.text(kettle_i18n::Text::PickerPlaceholderShortcuts);
    for (query, placeholder) in [("", placeholder), ("tab", placeholder), ("", "")] {
        let overlay = kettle_render::Overlay {
            palette_query: Some(query.into()),
            text_field: Some(kettle_render::TextFieldOverlay {
                picker_header: true,
                placeholder: placeholder.into(),
                rect: (10.0, 10.0, 400.0, 30.0),
                text: query.into(),
                cursor_byte: query.len(),
                selection: None,
                prefix: String::new(),
                hint: String::new(),
                horizontal_scroll: 0,
                accent_palette: 0,
            }),
            ..Default::default()
        };
        let projection =
            super::modal_accessibility_projection(&overlay, (640.0, 480.0), (8.0, 24.0), 1.0, &es);
        let input = &projection
            .nodes
            .iter()
            .find(|(_, node)| node.role() == accesskit::Role::TextInput)
            .unwrap()
            .1;
        assert_eq!(input.value(), Some(query));
        assert_eq!(
            input.placeholder(),
            (!placeholder.is_empty()).then_some(placeholder)
        );
    }
}

/// What Orca and Narrator hear as each projected node's name, by role, once
/// the projection is the tree handed to the platform. The AT-SPI and UI
/// Automation adapters both run AccessKit's consumer and name a node from
/// its value when the consumer says a label's comes from there (a
/// `Role::Label`), else from its label.
fn spoken_names(
    projection: super::accessibility::ModalAccessibilityProjection,
) -> Vec<(accesskit::NodeId, accesskit::Role, Option<String>)> {
    let ids: Vec<_> = projection.nodes.iter().map(|(id, _)| *id).collect();
    let tree = accesskit_consumer::Tree::new(
        super::mouse_override_hint_tests::finished_tree(projection),
        true,
    );
    ids.into_iter()
        .filter_map(|id| {
            let node = tree
                .state()
                .node_by_tree_local_id(id, accesskit::TreeId::ROOT)?;
            let name = if node.label_comes_from_value() {
                node.value()
            } else {
                node.label()
            };
            Some((id, node.role(), name))
        })
        .collect()
}

/// The theme picker's readout under its sample reaches Orca and Narrator,
/// not only VoiceOver: the footer's text is its spoken name, with the lowest
/// colour's palette number and, for a theme with a colour below 3:1, that it
/// is hard to read, in the window's language. Both read a label's name from
/// its value, which the footer once left empty.
#[test]
fn theme_picker_readout_is_spoken_on_every_platform() {
    use kettle_config::Theme;
    use kettle_i18n::{Language, Text, Translator};
    let (name, low) = Theme::list()
        .into_iter()
        .map(|name| (name, kettle_render::theme_readability(&Theme::by_name(name), 0.0)))
        .find(|(_, readability)| readability.lowest < 3.0)
        .expect("a bundled theme with a colour below 3:1");
    let cfg = kettle_config::Config::default();
    for language in [Language::En, Language::Es] {
        let tr = Translator::new(language);
        let mut ws = WindowState::new(0, Mux::new());
        ws.theme_picker_input = Some(crate::window_state::ThemePickerState {
            query: "".into(),
            selected: super::theme_picker_start(name),
            opened_on: name.to_string(),
            slot: None,
        });
        let list = super::open_picker_list(&ws, &cfg, "dark-theme", &tr, None).unwrap();
        let menu = super::picker_context_menu(list, (1280.0, 820.0), (8.4, 17.0), (8.4, 17.0), 32.0).unwrap();
        let footer = menu.picker_footer.as_ref().expect("the footer fits");
        let readout = kettle_render::theme_footer_description(footer, &tr);
        for part in [
            tr.picker_theme_a11y_lowest_slot(low.lowest_slot as u64),
            tr.text(Text::PickerThemeA11yLowContrast).to_string(),
        ] {
            assert!(readout.contains(&part), "{language:?}: {part:?} not in {readout:?}");
        }
        let overlay = kettle_render::Overlay {
            theme_picker_query: Some(String::new()),
            context_menu: Some(menu),
            ..Default::default()
        };
        let projection =
            super::modal_accessibility_projection(&overlay, (1280.0, 820.0), (8.4, 17.0), 1.0, &tr);
        let footer_id =
            super::accessibility_modal_id(super::MODAL_KIND_THEMES, super::PICKER_FOOTER_A11Y_INDEX);
        let spoken = spoken_names(projection);
        let (_, role, heard) = spoken
            .iter()
            .find(|(id, ..)| *id == footer_id)
            .expect("the footer's text is in the tree");
        assert_eq!(*role, accesskit::Role::Label);
        assert_eq!(heard.as_deref(), Some(readout.as_str()), "{language:?}");
    }
}

/// A Settings search that matches nothing says so to Orca and Narrator too,
/// in the window's language: the line the panel paints is a label they name
/// from its value.
#[test]
fn settings_no_matches_is_spoken_on_every_platform() {
    use kettle_i18n::{Language, Text, Translator};
    for language in [Language::En, Language::Es] {
        let tr = Translator::new(language);
        let settings = kettle_render::SettingsOverlay {
            categories: vec![tr.text(Text::SettingsCategoryAppearance).into()],
            search_query: "zzzz".into(),
            search_focused: true,
            no_matches: tr.text(Text::SettingsNoMatches).into(),
            ..Default::default()
        };
        let overlay = kettle_render::Overlay {
            settings: Some(settings),
            ..Default::default()
        };
        let projection =
            super::modal_accessibility_projection(&overlay, (1280.0, 820.0), (8.0, 16.0), 1.0, &tr);
        let labels: Vec<_> = spoken_names(projection)
            .into_iter()
            .filter(|(_, role, _)| *role == accesskit::Role::Label)
            .map(|(_, _, name)| name)
            .collect();
        assert_eq!(
            labels,
            [Some(tr.text(Text::SettingsNoMatches).to_string())],
            "{language:?}"
        );
    }
}


/// A background tab's activity marker is read after its name, in the
/// window's language, so a screen reader hears what a sighted user sees.
/// The close button keeps the bare title.
#[test]
fn background_tab_labels_name_their_activity() {
    use kettle_render::TabActivity;
    let label_for = |activity: TabActivity, language: kettle_i18n::Language| {
        let mut bar = kettle_render::TabBar::hidden();
        bar.height = 28.0;
        for (index, activity) in [TabActivity::Normal, activity].into_iter().enumerate() {
            let rect = (index as f32 * 120.0, 0.0, 120.0, 28.0);
            bar.segments.push(kettle_render::TabSeg {
                idx: index,
                rect,
                title_rect: rect,
                hint: None,
                close: (rect.0 + rect.2 - 28.0, rect.1, 28.0, 28.0),
                title: "fixture".into(),
                path: None,
                active: index == 0,
                activity,
            });
        }
        let tr = kettle_i18n::Translator::new(language);
        let nodes = super::tab_accessibility_projection(&bar, &[10, 20], false, &tr);
        let label = |id| {
            nodes
                .iter()
                .find(|(node, _)| *node == id)
                .and_then(|(_, node)| node.label())
                .map(str::to_owned)
                .expect("a labelled node")
        };
        (
            label(super::accessibility_tab_id(20, false)),
            label(super::accessibility_tab_id(20, true)),
        )
    };
    use kettle_i18n::Language::{En, Es};
    assert_eq!(label_for(TabActivity::Bell, En).0, "fixture, bell rang");
    assert_eq!(label_for(TabActivity::Bell, Es).0, "fixture, sonó la campana");
    assert_eq!(label_for(TabActivity::Output, En).0, "fixture, new output");
    assert_eq!(label_for(TabActivity::Silent, En).0, "fixture, output stopped");
    assert_eq!(label_for(TabActivity::Normal, En).0, "fixture");
    for activity in [
        TabActivity::Normal,
        TabActivity::Output,
        TabActivity::Bell,
        TabActivity::Silent,
    ] {
        assert_eq!(label_for(activity, En).1, "Close fixture", "{activity:?}");
        assert_eq!(label_for(activity, Es).1, "Cerrar fixture", "{activity:?}");
    }
    // The tree's change hash covers tab labels, so a tab whose state moves
    // from new output to the bell is announced again.
    assert_ne!(
        label_for(TabActivity::Output, En).0,
        label_for(TabActivity::Bell, En).0
    );
    let src = production_source().split_whitespace().collect::<String>();
    let tabs = src
        .split_once("for(id,node)intab_accessibility_projection(&self.tab_bar(ws),")
        .expect("the tab projection feeds the tree hash")
        .1;
    assert!(
        tabs.split_once("node.label().hash(&muthasher);")
            .is_some_and(|(before, _)| !before.contains("for(pane,toast)")),
        "tab labels feed the tree hash"
    );
}

/// The close question names a busy program to screen readers through the
/// dialog's description, cleaned of anything that could spoof or hide text.
#[test]
fn close_question_reads_the_cleaned_program_name() {
    let tr = kettle_i18n::Translator::new(kettle_i18n::Language::En);
    let program = super::close_program_label("/usr/bin/sl\u{200B}eep\u{202E}gpj\u{7}")
        .expect("a visible name");
    let body =
        super::close_dialog_body(&tr, &super::ConfirmAction::ClosePane(1), 1, Some(&program));
    let overlay = kettle_render::Overlay {
        confirm_dialog: Some(kettle_render::ConfirmDialogOverlay {
            body,
            hover_idx: None,
            pressed_idx: None,
            scroll: 0,
            heading: "Close this pane?".into(),
            buttons: vec![
                kettle_render::ConfirmDialogButton {
                    label: "Cancel".into(),
                    destructive: false,
                    ..Default::default()
                },
                kettle_render::ConfirmDialogButton {
                    label: "Close pane".into(),
                    destructive: true,
                    ..Default::default()
                },
            ],
            focus_idx: 0,
            detail: None,
            ..Default::default()
        }),
        ..Default::default()
    };
    let projection =
        super::modal_accessibility_projection(&overlay, (800.0, 600.0), (8.0, 16.0), 1.0, &tr);
    let dialog = projection
        .nodes
        .iter()
        .find(|(_, node)| node.role() == accesskit::Role::AlertDialog)
        .expect("confirm dialog node");
    let description = dialog.1.description().expect("the body is the description");
    assert!(description.contains("The program sleep is still running."), "{description:?}");
    assert!(
        !description
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{202E}' | '\u{200B}')),
        "{description:?}"
    );
}

/// ctl diagnostics for an open close question carry its geometry and button
/// labels, never its heading or body, which can name the program a pane is
/// running.
#[test]
fn ctl_close_question_geometry_never_carries_the_body() {
    let tr = kettle_i18n::Translator::default();
    let body = super::close_dialog_body(
        &tr,
        &super::ConfirmAction::ClosePane(1),
        1,
        Some("zq-private-program"),
    );
    assert!(body.contains("zq-private-program"));
    let overlay = kettle_render::ConfirmDialogOverlay {
        heading: "Close zq-private-heading?".into(),
        body,
        buttons: vec![
            kettle_render::ConfirmDialogButton {
                label: "Cancel".into(),
                ..Default::default()
            },
            kettle_render::ConfirmDialogButton {
                label: "Close pane".into(),
                destructive: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let layout = kettle_render::ConfirmDialogLayout::new((800.0, 600.0), (8.0, 16.0), 1.0, &overlay);
    let json = super::confirmation_json(&overlay, &layout);
    let text = serde_json::to_string(&json).unwrap();
    assert!(!text.contains("zq-private"), "{text}");
    assert!(!text.contains("still running"), "{text}");
    assert!(json["body_rect"]["width"].as_f64().unwrap() > 0.0);
    assert_eq!(json["buttons"][0]["label"], "Cancel");
    assert_eq!(json["buttons"][1]["label"], "Close pane");
    assert_eq!(json["buttons"][1]["destructive"], true);
    assert!(json["detail"].is_null());
}

/// The Settings dialog has one Reset button, for the selected row: named for
/// the row and the default it restores, offered as the default (click)
/// action with Delete as its shortcut, unavailable while the row holds its
/// default. It follows the selection and the row's value: after a change it
/// is available, after the reset it is not, on a row Reset does not cover
/// (and while search has the keyboard) it is gone. Control diagnostics name
/// it without the value.
#[test]
fn settings_reset_button_follows_the_selected_row() {
    let row = |label: &str, value: &str, reset| kettle_render::SettingsRow {
        label: label.into(),
        value: value.into(),
        reset,
        ..Default::default()
    };
    let overlay = |modified: bool, focused: usize, search_focused: bool| kettle_render::Overlay {
        settings: Some(kettle_render::SettingsOverlay {
            categories: vec!["Appearance".into()],
            rows: vec![
                row("Font size", if modified { "16 px" } else { "14 px" }, Some(modified)),
                row("Theme", "TokyoNight Night", None),
            ],
            focused_row: focused,
            search_focused,
            reset_label: "Reset".into(),
            reset_name: if focused == 0 {
                EN_TEXT.settings_a11y_reset("Font size", "14 px")
            } else {
                String::new()
            },
            ..Default::default()
        }),
        ..Default::default()
    };
    let reset_id = super::accessibility_settings_reset_id();
    let button = |overlay: &kettle_render::Overlay| {
        let projection = super::modal_accessibility_projection(
            overlay,
            (1280.0, 820.0),
            (8.4, 17.5),
            1.0,
            &EN_TEXT,
        );
        let dialog = projection
            .nodes
            .iter()
            .find(|(id, _)| *id == super::accessibility_modal_id(5, 0))
            .map(|(_, node)| node.clone())
            .expect("the Settings dialog");
        let button = projection
            .nodes
            .iter()
            .find(|(id, _)| *id == reset_id)
            .map(|(_, node)| node.clone());
        if button.is_some() {
            assert!(dialog.children().contains(&reset_id), "the dialog holds Reset");
        }
        button
    };
    for (modified, disabled) in [(false, true), (true, false), (false, true)] {
        let overlay = overlay(modified, 0, false);
        let node = button(&overlay).expect("the selected row has Reset");
        assert_eq!(node.role(), accesskit::Role::Button);
        assert_eq!(node.label(), Some("Reset Font size to 14 px"));
        assert_eq!(node.keyboard_shortcut(), Some("Delete"));
        assert!(node.supports_action(accesskit::Action::Click));
        assert_eq!(node.is_disabled(), disabled, "modified: {modified}");
        let layout = kettle_render::settings_layout(
            overlay.settings.as_ref().unwrap(),
            (8.4, 17.5),
            (1280.0, 820.0),
            8.4,
         1.0);
        let chip = layout.rows[0].reset.expect("the selected row draws Reset").rect;
        let bounds = node.bounds().expect("Reset has bounds");
        assert_eq!(
            (bounds.x0, bounds.y0, bounds.x1, bounds.y1),
            (
                f64::from(chip.0),
                f64::from(chip.1),
                f64::from(chip.0 + chip.2),
                f64::from(chip.1 + chip.3)
            )
        );
        assert_eq!(
            super::modal_accessibility_diagnostic_label(&overlay, reset_id, &node),
            Some("Reset"),
            "diagnostics carry no values"
        );
    }
    assert!(button(&overlay(true, 1, false)).is_none(), "the theme row has no Reset");
    assert!(button(&overlay(true, 0, true)).is_none(), "search has the keyboard");
    let es = kettle_i18n::Translator::new(kettle_i18n::Language::Es);
    assert_eq!(
        es.settings_a11y_reset("Tamaño de fuente", "14 px"),
        "Restablecer Tamaño de fuente a 14 px"
    );
}

/// A screen reader's click on Reset resets the selected row, as Delete does,
/// and every change to a row's Reset state or availability republishes the
/// tree. No App can be built in a test, so this guards the wiring.
#[test]
fn settings_reset_button_is_operable_and_republished() {
    let src = production_source();
    let handler = src
        .split("fn handle_accessibility_action(")
        .nth(1)
        .and_then(|rest| rest.split("        if !ws.search.open {").next())
        .expect("handler before search");
    assert!(handler.contains(
        "if request.target_node == accessibility_settings_reset_id() {\n            if request.action == AccessibilityAction::Click {\n                self.settings_reset_selected(ws);"
    ));
    let key = src
        .split("fn accessibility_key(&self, ws: &WindowState, overlay: &Overlay) -> u64")
        .nth(1)
        .and_then(|rest| rest.split("fn publish_accessibility_if_due").next())
        .expect("accessibility_key body");
    for line in [
        "settings.reset_name.hash(&mut hasher);",
        "row.reset.hash(&mut hasher);",
        "row.unavailable.hash(&mut hasher);",
    ] {
        assert!(key.contains(line), "{line}");
    }
    let reset = kettle_test_support::method_body(&src, "settings_reset_selected");
    assert!(reset.contains(".filter(|nav| !nav.search_focused && !nav.capturing)"));
    assert!(reset.contains("self.settings_reset(ws, &cats, cat, fld);"));
}

/// A switch whose effect this session cannot show stays operable (it can be
/// turned off), so screen readers get it enabled, with the reason and the
/// saved setting in its description.
#[test]
fn an_unavailable_switch_stays_enabled_with_its_reason() {
    let note = EN_TEXT.settings_note_blur_unavailable("On");
    let overlay = kettle_render::Overlay {
        settings: Some(kettle_render::SettingsOverlay {
            categories: vec!["Appearance".into()],
            rows: vec![kettle_render::SettingsRow {
                label: "Window blur".into(),
                value: "Unavailable".into(),
                description: note.clone(),
                control: kettle_render::SettingsControl::Toggle(true),
                unavailable: true,
                reset: Some(false),
                ..Default::default()
            }],
            ..Default::default()
        }),
        ..Default::default()
    };
    let projection =
        super::modal_accessibility_projection(&overlay, (1280.0, 820.0), (8.4, 17.5), 1.0, &EN_TEXT);
    let row = projection
        .nodes
        .iter()
        .find(|(id, _)| *id == super::accessibility_modal_id(5, 2))
        .map(|(_, node)| node)
        .expect("the Window blur row");
    assert!(!row.is_disabled());
    assert_eq!(row.value(), Some("Unavailable"));
    let description = row.description().unwrap_or_default();
    assert!(description.contains("saved setting: On"), "{description}");
    assert!(!description.to_lowercase().contains("not available"), "{description}");
}

#[test]
fn settings_accessibility_click_dispatches_configure_and_retry() {
    use crate::quick_terminal::portal::{self, Status};
    use accesskit::{Action, ActionRequest};
    let cats = crate::settings::categories(&[], &[]);
    let (cat, fld) = cats
        .iter()
        .enumerate()
        .find_map(|(cat, category)| {
            category
                .fields
                .iter()
                .position(|field| field.key == "quick-terminal-hotkey")
                .map(|fld| (cat, fld))
        })
        .unwrap();
    for status in [
        Status::Registered {
            trigger: None,
            configurable: true,
            focus_dependent: false,
        },
        Status::Suppressed,
    ] {
        let mut ws = WindowState::new(0, Mux::new());
        ws.settings_nav = Some(crate::settings::SettingsNav {
            query: "quick-terminal-hotkey".into(),
            search_focused: true,
            ..Default::default()
        });
        let fields = ws
            .settings_nav
            .as_ref()
            .unwrap()
            .visible_fields(&cats, &EN_TEXT);
        assert_eq!(fields, [(cat, fld)]);
        let settings = kettle_render::SettingsOverlay {
            categories: cats
                .iter()
                .map(|category| EN_TEXT.text(category.name).into())
                .collect(),
            search_query: "quick-terminal-hotkey".into(),
            rows: vec![kettle_render::SettingsRow {
                category: cat,
                label: "Global hotkey".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let change = super::accessibility_settings_change_id(&settings.rows[0]);
        let projection = super::modal_accessibility_projection(
            &kettle_render::Overlay {
                settings: Some(settings),
                ..Default::default()
            },
            (1280.0, 820.0),
            (8.0, 16.0),
            1.0,
            &EN_TEXT,
        );
        let target = super::accessibility_modal_id(5, 2);
        let node = &projection
            .nodes
            .iter()
            .find(|(id, _)| *id == target)
            .unwrap()
            .1;
        let button = &projection
            .nodes
            .iter()
            .find(|(id, _)| *id == change)
            .expect("the selected row's Change button")
            .1;
        assert_eq!(button.label(), Some("Change Global hotkey"));
        assert!(button.supports_action(Action::Click));
        // A Click on the row, which an adapter also sends when a screen
        // reader selects it, only selects it.
        let request = ActionRequest {
            action: Action::Click,
            target_tree: accesskit::TreeId::ROOT,
            target_node: target,
            data: None,
        };
        assert!(super::accessibility::handle_accessibility_action(
            &mut ws,
            &request,
            &[Some((cat, fld))],
            Some((change, (cat, fld))),
            |_, _, _, _| panic!("a Click on the row changed it"),
        ));
        assert!(node.supports_action(Action::Click));
        assert!(node.supports_action(Action::Focus));
        assert!(!ws.settings_nav.as_ref().unwrap().search_focused);
        assert!(ws.accessibility_pending);
        // Record both failures independently: the dispatch must work as well as
        // the advertised default action of the Change button.
        let mut adjusted = None;
        let mut effect = None;
        let press = ActionRequest {
            target_node: change,
            ..request.clone()
        };
        let handled = super::accessibility::handle_accessibility_action(
            &mut ws,
            &press,
            &[Some((cat, fld))],
            Some((change, (cat, fld))),
            |_, cat, fld, dir| {
                adjusted = Some((cat, fld, dir));
                assert!(portal::settings_action(&status, false, |action| effect = Some(action)));
            },
        );
        assert!(handled, "the Change button did not reach the action handler");
        assert_eq!(adjusted, Some((cat, fld, 0)));
        assert_eq!(effect, Some(status.action(false)));
        let mut invoked = false;
        assert!(!super::accessibility::handle_accessibility_action(
            &mut ws,
            &request,
            &[None],
            None,
            |_, _, _, _| invoked = true,
        ));
        assert!(!invoked, "disabled or hidden rows must not activate");
        for focus in [target, change] {
            let request = ActionRequest {
                action: Action::Focus,
                target_node: focus,
                ..request.clone()
            };
            super::accessibility::handle_accessibility_action(
                &mut ws,
                &request,
                &[Some((cat, fld))],
                Some((change, (cat, fld))),
                |_, _, _, _| panic!("Focus activated the row"),
            );
        }
    }
    let source = include_str!("accessibility.rs");
    assert!(source.contains("self.settings_adjust(ws, &cats, cat, fld, dir)"));
}

#[test]
fn settings_browsing_groups_preserve_focus_editor_membership_and_hidden_rows() {
    use kettle_render::{SettingsOverlay, SettingsRow};
    for scale in [1.0,2.0] {
        let settings = SettingsOverlay {
            categories: vec!["Appearance".into()],
            rows: (0..12).map(|i| SettingsRow { label: format!("Field {i}"), group: ["Colors and text","Window","Cursor"][i/4].into(), ..Default::default() }).collect(),
            focused_row: 10,
            ..Default::default()
        };
        let surface = (1280.0*scale,500.0*scale);
        let metrics = (8.4*scale,17.5*scale);
        let layout = kettle_render::settings_layout(&settings,metrics,surface,metrics.0,scale);
        let overlay = kettle_render::Overlay { settings: Some(settings.clone()), ..Default::default() };
        let tree = super::modal_accessibility_projection(&overlay,surface,metrics,scale,&EN_TEXT);
        let groups: Vec<_> = tree.nodes.iter().filter(|(_,node)| node.role()==accesskit::Role::Group).collect();
        assert_eq!(groups.len(),3);
        for (ordinal,(_,node)) in groups.iter().enumerate() {
            assert_eq!(node.label(),Some(["Colors and text","Window","Cursor"][ordinal]));
            assert_eq!(node.children(),(0..4).map(|i| super::accessibility_modal_id(5,ordinal*4+i+2)).collect::<Vec<_>>());
        }
        assert_eq!(tree.focus,Some(super::accessibility_modal_id(5,12)));
        assert!(layout.rows.len() < settings.rows.len(), "some rows are scrolled out");
        for (index,_) in settings.rows.iter().enumerate() {
            let node = &tree.nodes.iter().find(|(id,_)| *id==super::accessibility_modal_id(5,index+2)).unwrap().1;
            assert!(!node.is_hidden(), "row {index} stays reachable");
        }
        let mut editing = overlay;
        editing.text_field = Some(kettle_render::TextFieldOverlay { text: "editing".into(), rect: layout.rows.iter().find(|row| row.index==10).unwrap().chip_rect, picker_header: false, placeholder: String::new(), cursor_byte: 0, selection: None, horizontal_scroll: 0, prefix: String::new(), hint: String::new(), accent_palette: 0 });
        let tree = super::modal_accessibility_projection(&editing,surface,metrics,scale,&EN_TEXT);
        let input_id = super::accessibility_modal_id(super::MODAL_KIND_SETTINGS,1);
        let group = tree.nodes.iter().find(|(_,node)| node.role()==accesskit::Role::Group && node.label()==Some("Cursor")).unwrap();
        assert_eq!(group.1.children()[2],input_id);
        assert_eq!(tree.focus,Some(input_id));
    }
}

#[test]
fn settings_search_group_bounds_follow_first_row_indices_and_sticky_category() {
    for scale in [1.0,2.0] {
        let mut settings = kettle_render::SettingsOverlay {
            categories: (0..8).map(|i| format!("Category {i}")).collect(),
            search_query: "result".into(),
            rows: (0..16).map(|i| kettle_render::SettingsRow { category: if i<2 {3} else {7}, label: format!("Result {i}"), group: "Ignored section".into(), ..Default::default() }).collect(),
            ..Default::default()
        };
        for focus in [0,10,15] {
            settings.focused_row = focus;
            let surface = (1280.0*scale,500.0*scale);
            let metrics = (8.4*scale,17.5*scale);
            let layout = kettle_render::settings_layout(&settings,metrics,surface,metrics.0,scale);
            let overlay = kettle_render::Overlay { settings: Some(settings.clone()), ..Default::default() };
            let tree = super::modal_accessibility_projection(&overlay,surface,metrics,scale,&EN_TEXT);
            for (first,rect) in &layout.groups {
                let category = settings.rows[*first].category;
                let id = super::accessibility_modal_id(13,category+1);
                let node = &tree.nodes.iter().find(|(node,_)| *node==id).unwrap().1;
                assert_eq!(node.label(),Some(settings.categories[category].as_str()));
                assert_eq!(node.bounds(),Some(accesskit::Rect::new(rect.0 as f64,rect.1 as f64,(rect.0+rect.2) as f64,(rect.1+rect.3) as f64)));
            }
            assert_eq!(tree.focus,Some(super::accessibility_modal_id(5,focus+2)));
        }
    }
}

/// The requests AccessKit 0.25's platform adapters make of a node when a
/// screen reader selects, picks or focuses it, as (request, action): macOS
/// `setAccessibilitySelected:` and `AXPick`, AT-SPI `Selection.SelectChild`,
/// `DeselectChild` and `DeselectSelectedChild` on its list, UI Automation
/// `SelectionItem` `Select`, `AddToSelection` and `RemoveFromSelection`, and
/// a focus request. Each selection request reaches the app as a Click, with
/// nothing to tell it from a press; UIA sends it whether or not the node
/// offers Click.
fn adapter_selection_requests(
    node: &accesskit_consumer::NodeRef<'_>,
) -> Vec<(&'static str, accesskit::Action)> {
    use accesskit::{Action, Role};
    let filter = accesskit_consumer::common_filter;
    let clickable = node.is_clickable(&filter);
    let selectable = node.is_selectable();
    let item_like = node.is_item_like() && node.role() != Role::Tab;
    let selected = node.is_selected();
    let mut requests = Vec::new();
    for want in [true, false] {
        if clickable && item_like && selectable && selected != Some(want) {
            requests.push((if want { "macOS select" } else { "macOS deselect" }, Action::Click));
        }
    }
    if clickable && item_like && selectable {
        requests.push(("macOS AXPick", Action::Click));
    }
    let in_selection = node
        .filtered_parent(&filter)
        .is_some_and(|parent| parent.is_container_with_selectable_children());
    if in_selection {
        if selected != Some(true) && selectable && clickable {
            requests.push(("AT-SPI SelectChild", Action::Click));
        }
        if selected != Some(false) && selectable && clickable {
            requests.push(("AT-SPI DeselectChild", Action::Click));
        }
        if node.is_item_like() && selected == Some(true) && clickable {
            requests.push(("AT-SPI DeselectSelectedChild", Action::Click));
        }
    }
    let selection_item = match node.role() {
        Role::RadioButton | Role::MenuItemRadio => node.toggled().is_some(),
        Role::ListBoxOption | Role::ListItem | Role::MenuListOption | Role::Tab | Role::TreeItem => {
            selected.is_some()
        }
        _ => false,
    };
    if selection_item && !node.is_disabled() {
        let on = selected.unwrap_or(false);
        for (request, want) in [
            ("UIA Select", true),
            ("UIA AddToSelection", true),
            ("UIA RemoveFromSelection", false),
        ] {
            if on != want {
                requests.push((request, Action::Click));
            }
        }
    }
    if node.is_focusable(&filter) {
        requests.push(("focus", Action::Focus));
    }
    requests
}

/// The explicit presses the adapters make of a node that offers Click:
/// macOS `AXPress`, AT-SPI `DoAction(0)` and UIA `Invoke`.
fn adapter_press_requests(
    node: &accesskit_consumer::NodeRef<'_>,
) -> Vec<(&'static str, accesskit::Action)> {
    if node.is_clickable(&accesskit_consumer::common_filter) {
        ["macOS AXPress", "AT-SPI DoAction", "UIA Invoke"]
            .map(|request| (request, accesskit::Action::Click))
            .to_vec()
    } else {
        Vec::new()
    }
}

/// The pickers these tests open: the palette after `split`, the layout
/// picker with a disabled placeholder, and the SSH launcher with its Save row
/// and with its Remove row.
const ACCESSIBLE_PICKERS: [&str; 4] = ["palette", "layouts", "ssh save", "ssh remove"];

/// One of `ACCESSIBLE_PICKERS` open, with row `highlighted` highlighted: its
/// menu's kind, the window holding it and its overlay.
fn accessible_picker(name: &str, highlighted: usize) -> (u64, WindowState, kettle_render::Overlay) {
    let open = |list| {
        let mut menu =
            picker_context_menu(list, (1280.0, 820.0), (7.8, 16.25), (7.8, 16.25), 32.0).unwrap();
        menu.highlight = highlighted;
        menu
    };
    let mut ws = WindowState::new(0, Mux::new());
    let hosts = [("web".to_string(), "me@web.test".to_string())];
    match name {
        "palette" => {
            ws.palette_input = Some((Default::default(), 0));
            let list = command_picker_list(
                "split",
                0,
                &kettle_config::keybinds::defaults(),
                &EN_TEXT,
                None,
                Some(&[]),
                false,
                kettle_config::BroadcastDefault::default(),
            );
            let overlay = kettle_render::Overlay {
                palette_query: Some("split".into()),
                context_menu: Some(open(list)),
                ..Default::default()
            };
            (super::MODAL_KIND_PALETTE, ws, overlay)
        }
        "layouts" => {
            ws.layout_picker_input = Some((Default::default(), 0));
            let names = ["dev".to_string(), "ops".to_string(), "web".to_string()];
            let mut menu = open(layout_picker_list("", 0, &names, &EN_TEXT));
            menu.rows[1].enabled = false;
            let overlay = kettle_render::Overlay {
                layout_picker_query: Some(String::new()),
                context_menu: Some(menu),
                ..Default::default()
            };
            (super::MODAL_KIND_LAYOUTS, ws, overlay)
        }
        _ => {
            let query = if name == "ssh save" { "me@box.test" } else { "web" };
            ws.ssh_input = Some((Default::default(), 0));
            let overlay = kettle_render::Overlay {
                ssh_query: Some(query.into()),
                context_menu: Some(open(ssh_picker_list(query, 0, &hosts, &[], &EN_TEXT))),
                ..Default::default()
            };
            (super::MODAL_KIND_SSH, ws, overlay)
        }
    }
}

/// No request an adapter makes when a screen reader selects, deselects, picks
/// or focuses a picker option acts on it: each only highlights that option,
/// as the arrow keys do, in the palette, the layout picker and the SSH
/// launcher's Save and Remove rows alike. Only a press on the Choose button,
/// which has no selected state for an adapter to change, acts, and only on
/// the highlighted result; a press on an option highlights it too. The
/// Choose button follows the highlight, and one bound to another result
/// acts on nothing.
#[test]
fn picker_selection_requests_only_highlight_and_choose_acts() {
    use super::accessibility::PickerRequest;
    for name in ACCESSIBLE_PICKERS {
        let (kind, mut ws, overlay) = accessible_picker(name, 0);
        let menu = overlay.context_menu.as_ref().unwrap();
        let rows = &menu.rows;
        let ids = super::accessibility_picker_option_ids(kind, rows);
        let selection = |row: usize| {
            let option = kettle_render::menu_row_option(rows, row).unwrap();
            if kind == super::MODAL_KIND_PALETTE { option } else { row }
        };
        let enabled: Vec<usize> = (0..rows.len())
            .filter(|&row| ids[row].is_some() && rows[row].enabled)
            .collect();
        assert!(enabled.len() >= 2, "{name}");
        if name.starts_with("ssh") {
            let action = if name == "ssh save" { "Save" } else { "Remove" };
            assert!(
                enabled.iter().any(|&row| rows[row].label.starts_with(action)),
                "{name}: {:?}",
                rows.iter().map(|row| &row.label).collect::<Vec<_>>()
            );
        }
        // Every enabled option takes a turn as the highlighted one, the SSH
        // action rows among them.
        for &highlighted in &enabled {
            let (_, _, shown) = accessible_picker(name, highlighted);
            let menu = shown.context_menu.as_ref().unwrap();
            let projection =
                super::modal_accessibility_projection(&shown, (1280.0, 820.0), (7.8, 16.25), 1.0, &EN_TEXT);
            let tree = accesskit_consumer::Tree::new(
                super::mouse_override_hint_tests::finished_tree(projection),
                true,
            );
            let state = tree.state();
            let choose = super::accessibility_picker_choose_id(ids[highlighted].unwrap());
            for (row, id) in ids.iter().enumerate() {
                let Some(id) = *id else { continue };
                let node = state.node_by_tree_local_id(id, accesskit::TreeId::ROOT).unwrap();
                let selections = adapter_selection_requests(&node);
                if rows[row].enabled {
                    assert!(
                        selections.iter().any(|(request, _)| request.starts_with("UIA")),
                        "{name} row {row}: UIA can select it"
                    );
                }
                for (request, action) in selections.into_iter().chain(adapter_press_requests(&node)) {
                    let got = super::accessibility_picker_request(&ws, menu, id, action);
                    let want = rows[row].enabled.then(|| PickerRequest::Select(selection(row)));
                    assert_eq!(got, want, "{name}: {request} on row {row} with row {highlighted} highlighted");
                }
            }
            let button = state
                .node_by_tree_local_id(choose, accesskit::TreeId::ROOT)
                .expect("a Choose button for the highlighted result");
            assert_eq!(button.role(), accesskit::Role::Button);
            assert_eq!(
                button.label().as_deref(),
                Some(EN_TEXT.picker_a11y_choose(&rows[highlighted].label).as_str())
            );
            assert_eq!(button.is_selected(), None, "no selected state to change");
            assert!(adapter_selection_requests(&button).is_empty(), "{name}");
            for (request, action) in adapter_press_requests(&button) {
                assert_eq!(
                    super::accessibility_picker_request(&ws, menu, choose, action),
                    Some(PickerRequest::Choose(selection(highlighted))),
                    "{name}: {request} on Choose"
                );
            }
            assert_eq!(
                super::accessibility_picker_request(&ws, menu, choose, accesskit::Action::Focus),
                None
            );
            // The Choose button of another result acts on nothing.
            for &other in enabled.iter().filter(|&&row| row != highlighted) {
                let stale = super::accessibility_picker_choose_id(ids[other].unwrap());
                assert!(state.node_by_tree_local_id(stale, accesskit::TreeId::ROOT).is_none());
                assert_eq!(
                    super::accessibility_picker_request(&ws, menu, stale, accesskit::Action::Click),
                    None,
                    "{name}"
                );
            }
        }
        // Nothing answers under a menu, or once the picker closed.
        let first = ids[enabled[0]].unwrap();
        ws.context_menu = Some(super::ContextMenuState {
            origin: crate::app::MenuOrigin::Other,
            anchor: (0.0, 0.0),
            anchor_scale: 1.0,
            items: Vec::new(),
            highlight: 0,
            drill_stack: Vec::new(),
            scroll_offset: 0,
            typeahead_buf: String::new(),
            typeahead_until: None,
        });
        assert_eq!(
            super::accessibility_picker_request(&ws, menu, first, accesskit::Action::Click),
            None
        );
        ws.context_menu = None;
        ws.palette_input = None;
        ws.layout_picker_input = None;
        ws.ssh_input = None;
        assert_eq!(
            super::accessibility_picker_request(&ws, menu, first, accesskit::Action::Click),
            None
        );
    }
    // The dispatch: a selection only highlights, and only Choose gives the
    // picker its Enter.
    let handler = production_source()
        .split_once("fn handle_accessibility_action(")
        .unwrap()
        .1
        .split_once("accessibility_picker_request(ws, &menu, request.target_node, request.action)")
        .expect("the handler dispatches picker requests")
        .1
        .split("return;")
        .next()
        .unwrap()
        .to_string();
    let (select, choose) = handler.split_once("PickerRequest::Choose(selected)").unwrap();
    assert!(select.contains("PickerRequest::Select(selected) => self.select_picker_option(ws, selected),"));
    assert!(!select.contains("press_picker_enter"), "a selection never presses Enter");
    assert!(choose.contains("self.press_picker_enter(ws, event_loop);"));
    let highlight = kettle_test_support::method_body(&production_source(), "select_picker_option")
        .to_string();
    assert!(highlight.contains("self.sync_theme_preview(ws);"), "the theme picker previews it");
    for key in ["palette_key", "theme_picker_key", "layout_picker_key", "ssh_key"] {
        assert!(!highlight.contains(key), "{key}");
    }
    let press = kettle_test_support::method_body(&production_source(), "press_picker_enter")
        .to_string();
    for call in [
        "self.palette_key(ws, &key, None, event_loop)",
        "self.theme_picker_key(ws, &key, None)",
        "self.layout_picker_key(ws, &key, None)",
        "self.ssh_key(ws, &key, None)",
    ] {
        assert!(press.contains(call), "{call}");
    }
}

/// Each quick-select label still matching what has been typed offers a
/// press, which acts on its target as typing the label does; a dimmed label
/// has none and picks nothing, as does any label once quick select closes.
#[test]
fn quick_select_labels_offer_a_press_that_acts_on_their_target() {
    use accesskit::Action;
    let target = |label: &str| super::HintTarget {
        row: 0,
        col: 0,
        label: label.into(),
        pane: 1,
        what: super::HintWhat::Text {
            kind: kettle_core::hints::Kind::Url,
            text: format!("https://{label}.test"),
            bounded: true,
        },
    };
    let mut ws = WindowState::new(0, Mux::new());
    ws.hint_state = Some((vec![target("aa"), target("ab"), target("ba")], "a".into()));
    let overlay = kettle_render::Overlay {
        hint_labels: ["aa", "ab", "ba"]
            .into_iter()
            .enumerate()
            .map(|(col, label)| kettle_render::HintLabel {
                row: 0,
                col: col * 4,
                label: label.into(),
                dim: !label.starts_with('a'),
            })
            .collect(),
        hint_bounds: (0..3).map(|col| (col as f32 * 32.0, 0.0, 16.0, 16.0)).collect(),
        ..Default::default()
    };
    let projection = super::modal_accessibility_projection_for_window(
        &overlay,
        &ws,
        (800.0, 400.0),
        (8.0, 16.0),
        1.0,
        &EN_TEXT,
    );
    let targets = ws.hint_state.as_ref().unwrap().0.clone();
    for (index, (label, live)) in [("aa", true), ("ab", true), ("ba", false)].into_iter().enumerate() {
        let id = super::accessibility_hint_id(&targets[index], false);
        let node = &projection.nodes.iter().find(|(at, _)| *at == id).unwrap().1;
        assert_eq!(node.supports_action(Action::Click), live, "{label}");
        assert_eq!(
            super::accessibility_hint_target(id, &ws).map(|target| target.label),
            live.then(|| label.to_string()),
            "{label}"
        );
    }
    for stale in [
        super::accessibility_modal_id(3, 0),
        super::accessibility_modal_id(3, 1),
        super::accessibility_modal_id(3, 4),
    ] {
        assert!(super::accessibility_hint_target(stale, &ws).is_none());
    }
    let first = super::accessibility_hint_id(&targets[0], false);
    ws.hint_state = None;
    assert!(super::accessibility_hint_target(first, &ws).is_none());
    let handler = production_source()
        .split_once("fn handle_accessibility_action(")
        .unwrap()
        .1
        .split_once("accessibility_hint_target(request.target_node, ws)")
        .expect("the handler dispatches a hint press")
        .1
        .split("return;")
        .next()
        .unwrap()
        .to_string();
    assert!(handler.contains("ws.hint_state = None;"));
    assert!(handler.contains("self.act_hint(ws, &target, false)"));
}

/// The command palette, the theme, layout and SSH pickers, Settings and
/// title editing own the keyboard and the pointer while open, so each is a
/// modal dialog to assistive technology, as the confirmation already is.
#[test]
fn every_modal_surface_is_a_modal_dialog() {
    let menu = || {
        picker_context_menu(
            layout_picker_list("", 0, &["dev".to_string(), "ops".to_string()], &EN_TEXT),
            (1280.0, 820.0),
            (7.8, 16.25),
            (7.8, 16.25),
            32.0,
        )
    };
    let pickers: [fn(&mut kettle_render::Overlay); 4] = [
        |overlay| overlay.palette_query = Some(String::new()),
        |overlay| overlay.theme_picker_query = Some(String::new()),
        |overlay| overlay.layout_picker_query = Some(String::new()),
        |overlay| overlay.ssh_query = Some(String::new()),
    ];
    let mut overlays: Vec<(&str, kettle_render::Overlay)> = pickers
        .into_iter()
        .zip(["palette", "themes", "layouts", "ssh"])
        .map(|(open, name)| {
            let mut overlay = kettle_render::Overlay {
                context_menu: menu(),
                ..Default::default()
            };
            open(&mut overlay);
            (name, overlay)
        })
        .collect();
    overlays.push((
        "settings",
        kettle_render::Overlay {
            settings: Some(kettle_render::SettingsOverlay {
                categories: vec!["Appearance".into()],
                rows: vec![kettle_render::SettingsRow {
                    label: "Font size".into(),
                    value: "14 px".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        },
    ));
    overlays.push((
        "title",
        kettle_render::Overlay {
            edit_title: Some(kettle_render::TitleEditOverlay {
                label: "Tab title".into(),
                input: "shell".into(),
                hint: String::new(),
                rect: (0.0, 0.0, 400.0, 28.0),
            }),
            ..Default::default()
        },
    ));
    for (name, overlay) in &overlays {
        let projection =
            super::modal_accessibility_projection(overlay, (1280.0, 820.0), (7.8, 16.25), 1.0, &EN_TEXT);
        let dialogs: Vec<_> = projection
            .nodes
            .iter()
            .filter(|(_, node)| matches!(node.role(), accesskit::Role::Dialog | accesskit::Role::AlertDialog))
            .collect();
        assert_eq!(dialogs.len(), 1, "{name}");
        assert!(projection.roots.contains(&dialogs[0].0), "{name}");
        assert!(dialogs[0].1.is_modal(), "{name} is not modal");
    }
}

/// The three ways a Settings row's value reaches a screen reader, checked on
/// any host: macOS reads it in the name, AT-SPI after the name in the
/// description, UI Automation as the value. A choice's current choice is the
/// value in all three, and the host builds its rows the way its reader needs.
#[test]
fn settings_row_text_follows_each_platforms_reader() {
    use super::accessibility::{SETTINGS_ROW_SPEECH, SettingsRowSpeech, settings_row_node};
    let row = kettle_render::SettingsRow {
        label: "Cursor shape".into(),
        value: "Block".into(),
        description: "Choose the terminal cursor shape.".into(),
        control: kettle_render::SettingsControl::Choice,
        ..Default::default()
    };
    let mac = SettingsRowSpeech { value_in_name: true, value_in_description: false, checked: false };
    let atspi = SettingsRowSpeech { value_in_name: false, value_in_description: true, checked: true };
    let uia = SettingsRowSpeech { value_in_name: false, value_in_description: false, checked: true };
    for (speech, name, description) in [
        (mac, "Cursor shape, Block", "Choose the terminal cursor shape."),
        (atspi, "Cursor shape", "Block. Choose the terminal cursor shape."),
        (uia, "Cursor shape", "Choose the terminal cursor shape."),
    ] {
        let node = settings_row_node(&row, speech);
        assert_eq!(node.role(), accesskit::Role::ListBoxOption);
        assert_eq!(node.label(), Some(name), "{speech:?}");
        assert_eq!(node.value(), Some("Block"), "{speech:?}");
        assert_eq!(node.description(), Some(description), "{speech:?}");
    }
    assert_eq!(SETTINGS_ROW_SPEECH.value_in_name, cfg!(target_os = "macos"));
    assert_eq!(
        SETTINGS_ROW_SPEECH.value_in_description,
        cfg!(all(unix, not(target_os = "macos")))
    );
}

/// A Settings switch exposes whether it is on as its checked state where the
/// platform's adapter can carry it (AT-SPI: checkable and checked), and every
/// other row has none. On macOS, where the locked adapter would replace the
/// option's name with the state, the name keeps saying On or Off instead.
/// The host's own rows follow its platform's choice.
#[test]
fn settings_switches_expose_their_checked_state() {
    use super::accessibility::{SETTINGS_ROW_SPEECH, SettingsRowSpeech, settings_row_node};
    use accesskit::Toggled;
    use kettle_render::SettingsControl;
    let rows = [
        ("Window blur", "On", SettingsControl::Toggle(true), Some(Toggled::True)),
        ("Show pane titlebars", "Off", SettingsControl::Toggle(false), Some(Toggled::False)),
        ("Cursor shape", "Block", SettingsControl::Choice, None),
        ("Font size", "14 px", SettingsControl::Value, None),
        ("Background image", "", SettingsControl::Text, None),
    ]
    .map(|(label, value, control, checked)| {
        (
            kettle_render::SettingsRow {
                label: label.into(),
                value: value.into(),
                control,
                ..Default::default()
            },
            checked,
        )
    });
    for value_in_name in [false, true] {
        for value_in_description in [false, true] {
            for checked in [false, true] {
                let speech = SettingsRowSpeech { value_in_name, value_in_description, checked };
                for (row, state) in &rows {
                    let node = settings_row_node(row, speech);
                    assert_eq!(node.toggled(), state.filter(|_| checked), "{} {speech:?}", row.label);
                    // The choice, the size or the switch's word stays the value.
                    assert_eq!(node.value(), Some(row.value.as_str()), "{} {speech:?}", row.label);
                    if value_in_name && !row.value.is_empty() {
                        assert_eq!(node.label(), Some(format!("{}, {}", row.label, row.value).as_str()));
                    }
                }
            }
        }
    }
    assert_eq!(SETTINGS_ROW_SPEECH.checked, !cfg!(target_os = "macos"));
    // The host's projection: one switch on, one off, as its reader gets them.
    let overlay = kettle_render::Overlay {
        settings: Some(kettle_render::SettingsOverlay {
            categories: vec!["Appearance".into()],
            rows: rows.iter().map(|(row, _)| row.clone()).collect(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let projection =
        super::modal_accessibility_projection(&overlay, (1280.0, 820.0), (8.4, 17.5), 1.0, &EN_TEXT);
    for (index, (row, state)) in rows.iter().enumerate() {
        let node = &projection
            .nodes
            .iter()
            .find(|(id, _)| *id == super::accessibility_modal_id(5, index + 2))
            .unwrap()
            .1;
        assert_eq!(
            node.toggled(),
            state.filter(|_| SETTINGS_ROW_SPEECH.checked),
            "{}",
            row.label
        );
    }
    // A switch that flips republishes the tree even where its value (an
    // unavailable switch's) does not change.
    let key = production_source()
        .split_once("fn accessibility_key(&self, ws: &WindowState, overlay: &Overlay) -> u64")
        .unwrap()
        .1
        .split("fn publish_accessibility_if_due")
        .next()
        .unwrap()
        .to_string();
    assert!(key.contains("matches!(row.control, kettle_render::SettingsControl::Toggle(true))"));
}

/// Each Settings row says where it stands among all the rows the list shows,
/// across its sections while browsing and its categories in a search, as
/// AT-SPI and UI Automation read it once the tree reaches AccessKit's
/// consumer: a zero-based position, and the set's size from the list.
#[test]
fn settings_rows_report_their_place_among_all_rows() {
    for query in ["", "o"] {
        let settings = kettle_render::SettingsOverlay {
            categories: vec!["Appearance".into(), "Terminal".into()],
            search_query: query.into(),
            rows: (0..9)
                .map(|i| kettle_render::SettingsRow {
                    label: format!("Field {i}"),
                    value: "On".into(),
                    category: i / 5,
                    group: ["Colors and text", "Window"][i % 2].into(),
                    disabled: i == 4,
                    ..Default::default()
                })
                .collect(),
            focused_row: 2,
            ..Default::default()
        };
        let total = settings.rows.len();
        let overlay = kettle_render::Overlay {
            settings: Some(settings),
            ..Default::default()
        };
        let projection =
            super::modal_accessibility_projection(&overlay, (1280.0, 820.0), (8.4, 17.5), 1.0, &EN_TEXT);
        let tree = accesskit_consumer::Tree::new(
            super::mouse_override_hint_tests::finished_tree(projection),
            true,
        );
        let state = tree.state();
        for index in 0..total {
            let row = state
                .node_by_tree_local_id(super::accessibility_modal_id(5, index + 2), accesskit::TreeId::ROOT)
                .unwrap();
            assert_eq!(row.position_in_set(), Some(index), "{query:?} row {index}");
            assert_eq!(
                row.size_of_set_from_container(&accesskit_consumer::common_filter),
                Some(total),
                "{query:?} row {index}"
            );
            if query.is_empty() {
                assert_eq!(row.parent().unwrap().role(), accesskit::Role::Group, "in its section");
            }
        }
    }
}

/// A Settings row scrolled out of the panel stays in the tree, where the
/// platform adapters include it, so a screen reader's cursor can reach it:
/// a line along the edge of the painted rows it left by, with the Focus and
/// Click a painted row has (focusing it scrolls it into view). Painted rows
/// keep their painted bounds, and a section scrolled out whole is bounded
/// with its first row.
#[test]
fn off_screen_settings_rows_stay_reachable_at_the_list_edges() {
    use accesskit::Action;
    for scale in [1.0, 2.0] {
        let settings = kettle_render::SettingsOverlay {
            categories: vec!["Appearance".into()],
            rows: (0..12)
                .map(|i| kettle_render::SettingsRow {
                    label: format!("Field {i}"),
                    value: "On".into(),
                    group: ["Colors and text", "Window", "Cursor"][i / 4].into(),
                    ..Default::default()
                })
                .collect(),
            focused_row: 6,
            ..Default::default()
        };
        let surface = (1280.0 * scale, 420.0 * scale);
        let metrics = (8.4 * scale, 17.5 * scale);
        let layout = kettle_render::settings_layout(&settings, metrics, surface, metrics.0, scale);
        let painted: Vec<_> = layout.rows.iter().map(|row| row.index).collect();
        let (first, last) = (layout.rows.first().unwrap(), layout.rows.last().unwrap());
        assert!(first.index > 0 && last.index < 11, "rows are cut off at both edges: {painted:?}");
        let overlay = kettle_render::Overlay {
            settings: Some(settings.clone()),
            ..Default::default()
        };
        let projection =
            super::modal_accessibility_projection(&overlay, surface, metrics, scale, &EN_TEXT);
        let tree = accesskit_consumer::Tree::new(
            super::mouse_override_hint_tests::finished_tree(projection),
            true,
        );
        let state = tree.state();
        let top = first.rect.1 as f64;
        let bottom = (last.rect.1 + last.rect.3) as f64;
        for index in 0..settings.rows.len() {
            let node = state
                .node_by_tree_local_id(super::accessibility_modal_id(5, index + 2), accesskit::TreeId::ROOT)
                .unwrap();
            assert_eq!(
                accesskit_consumer::common_filter(&node),
                accesskit_consumer::FilterResult::Include,
                "row {index} at {scale}x"
            );
            assert!(node.data().supports_action(Action::Focus), "row {index}");
            assert!(node.data().supports_action(Action::Click), "row {index}");
            let rect = node.data().bounds().unwrap();
            match layout.rows.iter().find(|row| row.index == index) {
                Some(row) => {
                    let (x, y, w, h) = row.rect;
                    assert_eq!(
                        rect,
                        accesskit::Rect::new(x as f64, y as f64, (x + w) as f64, (y + h) as f64)
                    );
                }
                None => {
                    assert_eq!(rect.height(), 0.0, "row {index}");
                    assert_eq!((rect.x0, rect.x1), ((first.rect.0) as f64, (first.rect.0 + first.rect.2) as f64));
                    let edge = if index < first.index { rect.y0 <= top } else { rect.y0 == bottom };
                    assert!(edge, "row {index} at {rect:?}, rows {top}..{bottom}");
                }
            }
        }
        for section in 0..3 {
            let group = state
                .node_by_tree_local_id(
                    // The sections are modal kind 16.
                    super::accessibility_modal_id(16, section),
                    accesskit::TreeId::ROOT,
                )
                .unwrap();
            assert!(group.data().bounds().is_some(), "section {section} at {scale}x");
        }
    }
}

/// The tab list holds only tabs. The strip's own buttons (New tab, the
/// new-tab menu, the macOS Settings gear, and in the GNOME header Find, the
/// main menu and the window buttons) sit beside it in a named toolbar, in
/// screen order, and both are children of the window's node. A strip with
/// no tab shown has no tab list, and one with no button no toolbar.
#[test]
fn the_tab_list_holds_only_tabs_beside_a_toolbar_of_the_strips_buttons() {
    use accesskit::Role;
    // The macOS title-bar strip, or the GNOME header with Find and a window
    // button; two tabs either way.
    let strip = |header: bool, tr: &kettle_i18n::Translator| {
        let mut bar = kettle_render::TabBar::hidden();
        bar.height = 32.0;
        for index in 0..2 {
            let rect = (120.0 + index as f32 * 160.0, 0.0, 160.0, 32.0);
            bar.segments.push(kettle_render::TabSeg {
                idx: index,
                rect,
                title_rect: rect,
                hint: None,
                close: (rect.0 + rect.2 - 28.0, 0.0, 28.0, 32.0),
                title: format!("shell {index}"),
                path: None,
                active: index == 0,
                activity: kettle_render::TabActivity::Normal,
            });
        }
        bar.new_tab = (1212.0, 0.0, 32.0, 32.0);
        bar.new_tab_menu = (1244.0, 0.0, 28.0, 32.0);
        if header {
            bar.linux_header = true;
            bar.new_tab = (7.0, 0.0, 34.0, 34.0);
            bar.search = (1100.0, 0.0, 34.0, 34.0);
            bar.window_controls.push(kettle_render::WindowControlButton {
                action: kettle_render::WindowControl::Close,
                rect: (1280.0, 0.0, 34.0, 34.0),
                label: tr.text(kettle_i18n::Text::A11yWindowClose).into(),
                hovered: false,
                pressed: false,
            });
        }
        bar
    };
    for (language, toolbar_name) in [
        (kettle_i18n::Language::En, "Tab bar controls"),
        (kettle_i18n::Language::Es, "Controles de la barra de pestañas"),
    ] {
        let tr = kettle_i18n::Translator::new(language);
        for header in [false, true] {
            let bar = strip(header, &tr);
            let nodes = super::tab_accessibility_projection(&bar, &[10, 20], false, &tr);
            let node = |id: accesskit::NodeId| &nodes.iter().find(|(at, _)| *at == id).unwrap().1;
            assert_eq!(
                super::tab_strip_roots(&nodes),
                [super::ACCESSIBILITY_TAB_LIST_ID, super::ACCESSIBILITY_TAB_TOOLBAR_ID]
            );
            let list = node(super::ACCESSIBILITY_TAB_LIST_ID);
            assert_eq!(list.role(), Role::TabList);
            assert_eq!(
                list.children(),
                [super::accessibility_tab_id(10, false), super::accessibility_tab_id(20, false)],
                "header {header}"
            );
            let toolbar = node(super::ACCESSIBILITY_TAB_TOOLBAR_ID);
            assert_eq!(toolbar.role(), Role::Toolbar);
            assert_eq!(toolbar.label(), Some(toolbar_name));
            assert_eq!(toolbar.orientation(), Some(accesskit::Orientation::Horizontal));
            let expected = if header {
                vec![
                    super::ACCESSIBILITY_TAB_NEW_ID,
                    super::ACCESSIBILITY_HEADER_FIND_ID,
                    super::ACCESSIBILITY_TAB_MENU_ID,
                    super::window_control_accessibility_id(kettle_render::WindowControl::Close),
                ]
            } else {
                vec![
                    super::ACCESSIBILITY_TAB_NEW_ID,
                    super::ACCESSIBILITY_TAB_MENU_ID,
                ]
            };
            assert_eq!(toolbar.children(), expected, "header {header}");
            // Every node in the strip is in one of the two, or a tab's, once.
            let mut held: Vec<_> = list.children().to_vec();
            held.extend(toolbar.children());
            for (_, tab) in &nodes {
                if tab.role() == Role::Tab {
                    held.extend(tab.children());
                }
            }
            for (id, _) in &nodes {
                if ![super::ACCESSIBILITY_TAB_LIST_ID, super::ACCESSIBILITY_TAB_TOOLBAR_ID].contains(id) {
                    assert_eq!(held.iter().filter(|held| *held == id).count(), 1, "{id:?}");
                }
            }
        }
    }
    let tr = kettle_i18n::Translator::default();
    // The new-tab menu open: its button alone, so no tab list.
    let mut open = strip(false, &tr);
    open.new_tab_menu_open = true;
    let nodes = super::tab_accessibility_projection(&open, &[10, 20], false, &tr);
    assert_eq!(super::tab_strip_roots(&nodes), [super::ACCESSIBILITY_TAB_TOOLBAR_ID]);
    // No button: no toolbar.
    let mut bare = strip(false, &tr);
    bare.new_tab = (0.0, 0.0, 0.0, 0.0);
    bare.new_tab_menu = (0.0, 0.0, 0.0, 0.0);
    let nodes = super::tab_accessibility_projection(&bare, &[10, 20], false, &tr);
    assert_eq!(super::tab_strip_roots(&nodes), [super::ACCESSIBILITY_TAB_LIST_ID]);
    // The window's node takes the strip's containers.
    let tree = production_source()
        .split_once("fn accessibility_tree(&self, ws: &WindowState, overlay: &Overlay)")
        .unwrap()
        .1
        .split("fn accessibility_key(")
        .next()
        .unwrap()
        .to_string();
    assert!(tree.contains("children.extend(tab_strip_roots(&tabs));"));
}

/// While a launcher menu is open, the strip keeps only the button that
/// opened it, marked expanded, so a screen reader can click it again to
/// close the menu. On a GNOME header that is the main menu for its own menu,
/// and the split dropdown beside New tab for the split menu.
#[test]
fn an_open_launcher_menu_keeps_only_its_expanded_opener() {
    use super::{
        ACCESSIBILITY_HEADER_FIND_ID as FIND, ACCESSIBILITY_TAB_MENU_ID as MENU,
        ACCESSIBILITY_TAB_NEW_ID as NEW, ACCESSIBILITY_TAB_SPLIT_MENU_ID as SPLIT,
    };
    let tr = kettle_i18n::Translator::default();
    let mut bar = kettle_render::TabBar::hidden();
    bar.height = 34.0;
    bar.in_titlebar = true;
    bar.linux_header = true;
    bar.new_tab = (7.0, 0.0, 34.0, 34.0);
    bar.linux_new_tab_split_menu = (41.0, 0.0, 22.0, 34.0);
    bar.search = (1100.0, 0.0, 34.0, 34.0);
    bar.new_tab_menu = (1140.0, 0.0, 34.0, 34.0);
    let rect = (120.0, 0.0, 160.0, 34.0);
    bar.segments.push(kettle_render::TabSeg {
        idx: 0,
        rect,
        title_rect: rect,
        hint: None,
        close: (252.0, 0.0, 28.0, 34.0),
        title: "shell".into(),
        path: None,
        active: true,
        activity: kettle_render::TabActivity::Normal,
    });
    let toolbar = |bar: &kettle_render::TabBar| {
        let nodes = super::tab_accessibility_projection(bar, &[10], false, &tr);
        let toolbar = nodes
            .iter()
            .find(|(id, _)| *id == super::ACCESSIBILITY_TAB_TOOLBAR_ID)
            .map(|(_, node)| node.children().to_vec())
            .unwrap_or_default();
        let expanded = |id| {
            nodes
                .iter()
                .find(|(at, _)| *at == id)
                .and_then(|(_, node)| node.is_expanded())
        };
        let has_tabs = nodes
            .iter()
            .any(|(id, _)| *id == super::ACCESSIBILITY_TAB_LIST_ID);
        (toolbar, expanded(SPLIT), expanded(MENU), has_tabs)
    };
    assert_eq!(
        toolbar(&bar),
        (vec![NEW, SPLIT, FIND, MENU], Some(false), Some(false), true)
    );
    bar.linux_new_tab_split_menu_open = true;
    assert_eq!(
        toolbar(&bar),
        (vec![SPLIT], Some(true), None, false),
        "the split dropdown stays, expanded; the main menu leaves"
    );
    bar.linux_new_tab_split_menu_open = false;
    bar.new_tab_menu_open = true;
    assert_eq!(toolbar(&bar), (vec![MENU], None, Some(true), false));

    // A click on the expanded split dropdown closes its menu.
    let mut ws = WindowState::new(0, Mux::new());
    ws.context_menu = Some(super::ContextMenuState {
        origin: crate::app::MenuOrigin::NewTab { compact: false },
        anchor: (41.0, 34.0),
        anchor_scale: 1.0,
        items: Vec::new(),
        highlight: 0,
        drill_stack: Vec::new(),
        scroll_offset: 0,
        typeahead_buf: String::new(),
        typeahead_until: None,
    });
    let request = accesskit::ActionRequest {
        action: accesskit::Action::Click,
        target_tree: accesskit::TreeId::ROOT,
        target_node: SPLIT,
        data: None,
    };
    assert!(super::dismiss_launcher_menu_accessibility(&mut ws, &request));
    assert!(ws.context_menu.is_none());
}

/// The find bar has one status for screen readers, always named: the match
/// count and, when the bar shows one, the search's own status after it, in
/// the UI's language, as one polite live region over where both are painted.
/// The count speaks for Match and No matches, and a bar showing neither
/// count nor status has no status node at all.
#[test]
fn the_find_bar_has_one_named_status() {
    use kettle_render::SearchStatus;
    let count_rect = (600.0, 4.0, 60.0, 20.0);
    let status_rect = (670.0, 4.0, 90.0, 20.0);
    for language in [kettle_i18n::Language::En, kettle_i18n::Language::Es] {
        let tr = kettle_i18n::Translator::new(language);
        let count = kettle_render::search_match_label(&tr, 3, Some(12), false);
        let none = kettle_render::search_match_label(&tr, 0, Some(0), false);
        let wrapped = SearchStatus::Wrapped.label(&tr);
        for (count, status, heard, rect) in [
            (count.as_str(), "", count.clone(), count_rect),
            (none.as_str(), "", none.clone(), count_rect),
            (count.as_str(), wrapped, format!("{count}, {wrapped}"), (600.0, 4.0, 160.0, 20.0)),
            ("", SearchStatus::Typing.label(&tr), SearchStatus::Typing.label(&tr).to_string(), status_rect),
            ("", SearchStatus::Invalid.label(&tr), SearchStatus::Invalid.label(&tr).to_string(), status_rect),
        ] {
            let nodes = super::search_status_nodes(count, status, count_rect, status_rect);
            assert_eq!(nodes.len(), 1, "{language:?} {heard:?}");
            let node = &nodes[0].1;
            assert_eq!(node.role(), accesskit::Role::Status);
            assert_eq!(node.label(), Some(heard.as_str()), "{language:?}");
            assert_eq!(node.live(), Some(accesskit::Live::Polite));
            let (x, y, w, h) = rect;
            assert_eq!(
                node.bounds(),
                Some(accesskit::Rect::new(x as f64, y as f64, (x + w) as f64, (y + h) as f64)),
                "{heard:?}"
            );
        }
        assert!(super::search_status_nodes("", "", count_rect, status_rect).is_empty());
    }
    let tree = production_source()
        .split_once("fn accessibility_tree(&self, ws: &WindowState, overlay: &Overlay)")
        .unwrap()
        .1
        .split("fn accessibility_key(")
        .next()
        .unwrap()
        .split_whitespace()
        .collect::<String>();
    let search = tree
        .split_once("children.push(ACCESSIBILITY_SEARCH_CONTAINER_ID);")
        .unwrap()
        .1
        .split("letmutsearch=Node::new(Role::Search);")
        .next()
        .unwrap()
        .to_string();
    assert!(search.contains("search_status_nodes("));
    assert!(!search.contains("Role::Status"), "the find bar builds its status in one place");
}

/// The hovered link's node offers a press, which opens the link under the
/// pointer as the Ctrl or Cmd click its status names does; the status beside
/// it, and a quick-select legend, are text with no press.
#[test]
fn a_hovered_link_offers_a_press_that_opens_it() {
    use accesskit::Action;
    let link = kettle_render::link_status_layout(
        (0.0, 0.0, 800.0, 400.0),
        (8.0, 16.0),
        "https://x.test/path",
        "Ctrl+click to open",
        &[(0.0, 0.0, 100.0, 16.0)],
        None,
    )
    .unwrap();
    let overlay = kettle_render::Overlay {
        pane_statuses: vec![link],
        ..Default::default()
    };
    let projection =
        super::modal_accessibility_projection(&overlay, (800.0, 400.0), (8.0, 16.0), 1.0, &EN_TEXT);
    let (id, node) = projection
        .nodes
        .iter()
        .find(|(_, node)| node.role() == accesskit::Role::Link)
        .unwrap();
    assert_eq!(node.label(), Some("https://x.test/path"));
    assert!(node.supports_action(Action::Click));
    assert!(super::accessibility_link_status(*id, &overlay));
    for (other, node) in &projection.nodes {
        if other != id {
            assert!(!node.supports_action(Action::Click), "{:?}", node.role());
            assert!(!super::accessibility_link_status(*other, &overlay));
        }
    }
    let handler = production_source()
        .split_once("fn handle_accessibility_action(")
        .unwrap()
        .1
        .split_once("if accessibility_bound_class(request.target_node, BoundTarget::Link) {")
        .expect("the handler dispatches a link press")
        .1
        .split("return;")
        .next()
        .unwrap()
        .to_string();
    assert!(handler.contains("accessibility_link_status(request.target_node, &self.overlay(ws, true))"));
    assert!(handler.contains("self.hovered_link_at_cursor(ws)"));
    assert!(handler.contains("self.open_pane_link(ws, links_pane(ws), &uri)"));
}

/// A node a screen reader can act on is bound to its target, not to its
/// place: a request the adapter queued against an earlier tree names nothing
/// once the view has changed, so it can never act on whatever took that
/// place. Filtering the layout picker from dev and ops to ops leaves the
/// queued id for dev naming nothing, while ops keeps its id; a quick-select
/// label of an earlier session, or one over other text, names nothing; and a
/// hovered link's node names nothing once another link, or the same target
/// painted elsewhere, is under the pointer.
#[test]
fn accessibility_requests_are_bound_to_their_targets() {
    let names = ["dev".to_string(), "ops".to_string()];
    let menu = |query: &str| {
        picker_context_menu(
            layout_picker_list(query, 0, &names, &EN_TEXT),
            (1280.0, 820.0),
            (7.8, 16.25),
            (7.8, 16.25),
            32.0,
        )
        .unwrap()
    };
    let mut ws = WindowState::new(0, Mux::new());
    ws.layout_picker_input = Some((Default::default(), 0));
    let both = menu("");
    let before = super::accessibility_picker_option_ids(super::MODAL_KIND_LAYOUTS, &both.rows);
    assert_eq!(both.rows[0].label, "dev");
    let (dev, ops) = (before[0].unwrap(), before[1].unwrap());
    let filtered = menu("op");
    assert_eq!(filtered.rows.len(), 1);
    assert_eq!(filtered.rows[0].label, "ops");
    let after = super::accessibility_picker_option_ids(super::MODAL_KIND_LAYOUTS, &filtered.rows);
    assert_ne!(after[0], Some(dev), "the first place is not dev's any more");
    assert_eq!(after[0], Some(ops), "ops keeps its id");
    use super::accessibility::PickerRequest;
    let click = accesskit::Action::Click;
    assert_eq!(super::accessibility_picker_request(&ws, &filtered, dev, click), None);
    assert_eq!(
        super::accessibility_picker_request(&ws, &filtered, ops, click),
        Some(PickerRequest::Select(0))
    );
    assert_eq!(
        super::accessibility_picker_request(&ws, &both, dev, click),
        Some(PickerRequest::Select(0))
    );
    // Dev's Choose button, queued while dev was highlighted, acts on nothing
    // once ops is the one highlighted.
    let choose_dev = super::accessibility_picker_choose_id(dev);
    assert_eq!(
        super::accessibility_picker_request(&ws, &both, choose_dev, click),
        Some(PickerRequest::Choose(0))
    );
    assert_eq!(super::accessibility_picker_request(&ws, &filtered, choose_dev, click), None);

    let target = |label: &str, col: usize, text: &str| super::HintTarget {
        row: 2,
        col,
        label: label.into(),
        pane: 1,
        what: super::HintWhat::Text {
            kind: kettle_core::hints::Kind::Url,
            text: text.into(),
            bounded: true,
        },
    };
    let first = target("a", 4, "https://one.test");
    ws.layout_picker_input = None;
    ws.hint_state = Some((vec![first.clone()], String::new()));
    let overlay = kettle_render::Overlay {
        hint_labels: vec![kettle_render::HintLabel { row: 2, col: 4, label: "a".into(), dim: false }],
        hint_bounds: vec![(32.0, 32.0, 8.0, 16.0)],
        ..Default::default()
    };
    let projection = super::modal_accessibility_projection_for_window(
        &overlay,
        &ws,
        (800.0, 400.0),
        (8.0, 16.0),
        1.0,
        &EN_TEXT,
    );
    let id = super::accessibility_hint_id(&first, false);
    let node = &projection.nodes.iter().find(|(at, _)| *at == id).expect("the bound label").1;
    assert!(node.supports_action(accesskit::Action::Click));
    let list = &projection
        .nodes
        .iter()
        .find(|(at, _)| *at == super::accessibility_modal_id(3, 0))
        .unwrap()
        .1;
    assert_eq!(list.children(), [id]);
    assert_eq!(super::accessibility_hint_target(id, &ws).map(|t| t.label), Some("a".into()));
    for later in [target("a", 4, "https://two.test"), target("a", 9, "https://one.test")] {
        ws.hint_state = Some((vec![later], String::new()));
        assert!(super::accessibility_hint_target(id, &ws).is_none());
    }
    // A label the window's targets do not hold keeps its place and no press.
    ws.hint_state = Some((vec![target("b", 4, "https://one.test")], String::new()));
    let projection = super::modal_accessibility_projection_for_window(
        &overlay,
        &ws,
        (800.0, 400.0),
        (8.0, 16.0),
        1.0,
        &EN_TEXT,
    );
    let node = &projection
        .nodes
        .iter()
        .find(|(at, _)| *at == super::accessibility_modal_id(3, 1))
        .unwrap()
        .1;
    assert!(!node.supports_action(accesskit::Action::Click));

    let link = |uri: &str, x: f32| {
        kettle_render::link_status_layout(
            (0.0, 0.0, 800.0, 400.0),
            (8.0, 16.0),
            uri,
            "Ctrl+click to open",
            &[(x, 0.0, 100.0, 16.0)],
            None,
        )
        .unwrap()
    };
    let shown = |status| kettle_render::Overlay {
        pane_statuses: vec![status],
        ..Default::default()
    };
    let a = shown(link("https://x.test/a", 0.0));
    let id = super::accessibility_link_id(&a.pane_statuses[0]);
    let projection = super::modal_accessibility_projection(&a, (800.0, 400.0), (8.0, 16.0), 1.0, &EN_TEXT);
    assert!(projection.nodes.iter().any(|(at, node)| *at == id && node.role() == accesskit::Role::Link));
    assert!(super::accessibility_link_status(id, &a));
    assert!(!super::accessibility_link_status(id, &shown(link("https://x.test/b", 0.0))));
    assert!(!super::accessibility_link_status(id, &shown(link("https://x.test/a", 200.0))));
    assert!(!super::accessibility_link_status(id, &kettle_render::Overlay::default()));
}

/// No request an adapter makes when a screen reader selects, deselects,
/// picks, focuses or presses a Settings row changes it, on screen or
/// scrolled out of the panel: each only selects the row. Only a press on the
/// selected row's Change button, which has no selected state for an adapter
/// to change, changes that row, as Space does, and a Change button queued
/// for a row that is no longer the selected one changes nothing.
#[test]
fn settings_selection_requests_never_change_a_row() {
    use accesskit::{Action, ActionRequest};
    let settings = |focused_row| kettle_render::SettingsOverlay {
        categories: vec!["Appearance".into()],
        rows: (0..12)
            .map(|i| kettle_render::SettingsRow {
                label: format!("Field {i}"),
                value: "On".into(),
                group: ["Colors and text", "Window", "Cursor"][i / 4].into(),
                control: kettle_render::SettingsControl::Toggle(i % 2 == 0),
                ..Default::default()
            })
            .collect(),
        focused_row,
        ..Default::default()
    };
    let surface = (1280.0, 420.0);
    let metrics = (8.4, 17.5);
    let shown = settings(6);
    let layout = kettle_render::settings_layout(&shown, metrics, surface, metrics.0, 1.0);
    assert!(layout.rows.len() < shown.rows.len(), "some rows are scrolled out");
    let change = super::accessibility_settings_change_id(&shown.rows[6]);
    let overlay = kettle_render::Overlay {
        settings: Some(shown),
        ..Default::default()
    };
    let projection = super::modal_accessibility_projection(&overlay, surface, metrics, 1.0, &EN_TEXT);
    let tree = accesskit_consumer::Tree::new(
        super::mouse_override_hint_tests::finished_tree(projection),
        true,
    );
    let state = tree.state();
    let rows: Vec<_> = (0..12).map(|i| Some((0, i))).collect();
    let mut ws = WindowState::new(0, Mux::new());
    ws.settings_nav = Some(crate::settings::SettingsNav::default());
    let request = |action, target_node| ActionRequest {
        action,
        target_tree: accesskit::TreeId::ROOT,
        target_node,
        data: None,
    };
    for index in 0..12 {
        let id = super::accessibility_modal_id(5, index + 2);
        let node = state.node_by_tree_local_id(id, accesskit::TreeId::ROOT).unwrap();
        let requests: Vec<_> = adapter_selection_requests(&node)
            .into_iter()
            .chain(adapter_press_requests(&node))
            .collect();
        assert!(requests.iter().any(|(name, _)| name.starts_with("UIA")), "row {index}");
        for (name, action) in requests {
            ws.settings_nav.as_mut().unwrap().field = usize::MAX;
            assert!(
                super::accessibility::handle_accessibility_action(
                    &mut ws,
                    &request(action, id),
                    &rows,
                    Some((change, (0, 6))),
                    |_, _, _, _| panic!("{name} on row {index} changed it"),
                ),
                "{name} on row {index}"
            );
            assert_eq!(ws.settings_nav.as_ref().unwrap().field, index, "{name} selects row {index}");
        }
    }
    let button = state.node_by_tree_local_id(change, accesskit::TreeId::ROOT).expect("the Change button");
    assert_eq!(button.role(), accesskit::Role::Button);
    assert_eq!(button.label().as_deref(), Some("Change Field 6"));
    assert_eq!(button.is_selected(), None);
    assert!(adapter_selection_requests(&button).is_empty(), "no selection request reaches it");
    let chip = layout.rows.iter().find(|row| row.index == 6).unwrap().chip_rect;
    assert_eq!(
        button.data().bounds(),
        Some(accesskit::Rect::new(
            chip.0 as f64,
            chip.1 as f64,
            (chip.0 + chip.2) as f64,
            (chip.1 + chip.3) as f64
        ))
    );
    for (name, action) in adapter_press_requests(&button) {
        let mut changed = None;
        assert!(super::accessibility::handle_accessibility_action(
            &mut ws,
            &request(action, change),
            &rows,
            Some((change, (0, 6))),
            |_, cat, fld, dir| changed = Some((cat, fld, dir)),
        ));
        assert_eq!(changed, Some((0, 6, 0)), "{name}");
    }
    // Row 7 is selected now: row 6's Change button changes nothing.
    let now = super::accessibility_settings_change_id(&settings(7).rows[7]);
    assert_ne!(now, change);
    let mut invoked = false;
    assert!(!super::accessibility::handle_accessibility_action(
        &mut ws,
        &request(Action::Click, change),
        &rows,
        Some((now, (0, 7))),
        |_, _, _, _| invoked = true,
    ));
    assert!(!invoked);
    // The dispatch hands the free function the Change button the tree shows.
    let handler = production_source()
        .split_once("fn handle_accessibility_action(")
        .unwrap()
        .1
        .split_once("let change = projection")
        .expect("the handler finds the Change button")
        .1
        .split("self.update_ime_cursor_area(ws);")
        .next()
        .unwrap()
        .to_string();
    assert!(handler.contains("accessibility_bound_class(*id, BoundTarget::SettingsChange)"));
    assert!(handler.contains(".zip(fields.get(focused_row))"));
}

/// A list whose rows take their ids from their index holds at most as many
/// rows as 16 bits can number: a longer context menu or quick select leaves
/// the rest out of the tree, where the next row would take the next modal
/// kind's ids (row 65,535 of the menu would be the quick-select list).
#[test]
fn indexed_modal_lists_stop_short_of_the_next_kinds_ids() {
    let rows = 70_000;
    let overlay = kettle_render::Overlay {
        context_menu: Some(kettle_render::ContextMenu {
            anchor: (0.0, 0.0),
            a11y_label: None,
            status: None,
            picker_header_height: 0.0,
            picker_footer: None,
            rows: (0..rows)
                .map(|i| kettle_render::ContextMenuRow {
                    label: format!("host {i}"),
                    enabled: true,
                    ..Default::default()
                })
                .collect(),
            highlight: 0,
            scroll_offset: 0,
            panel_w_clamped: 200.0,
            panel_h_clamped: 400.0,
        }),
        hint_labels: (0..rows)
            .map(|i| kettle_render::HintLabel {
                row: i,
                col: 0,
                label: format!("h{i}"),
                dim: false,
            })
            .collect(),
        ..Default::default()
    };
    let projection =
        super::modal_accessibility_projection(&overlay, (800.0, 600.0), (8.0, 16.0), 1.0, &EN_TEXT);
    let mut seen = std::collections::HashSet::new();
    for (id, _) in &projection.nodes {
        assert!(seen.insert(id.0), "{id:?} twice");
    }
    for (kind, limit) in [(2_u64, (1 << 16) - 1), (3, (1 << 16) - 1)] {
        let held = projection
            .nodes
            .iter()
            .filter(|(id, _)| {
                id.0 > super::accessibility_modal_id(kind, 0).0
                    && id.0 < super::accessibility_modal_id(kind + 1, 0).0
            })
            .count();
        assert_eq!(held, limit, "kind {kind}");
    }
}

/// A quick-select label's id follows its target's text, which the overlay's
/// labels do not carry, so the accessibility key hashes those ids: a new
/// quick select over other text republishes the tree rather than leaving the
/// screen reader with ids that no longer name anything.
#[test]
fn the_accessibility_key_follows_quick_select_targets() {
    let key = production_source()
        .split_once("fn accessibility_key(&self, ws: &WindowState, overlay: &Overlay) -> u64")
        .unwrap()
        .1
        .split("fn publish_accessibility_if_due")
        .next()
        .unwrap()
        .split_whitespace()
        .collect::<String>();
    assert!(key.contains(
        "ifletSome((targets,_))=&ws.hint_state{fortargetintargets{accessibility_hint_id(target,ws.hint_preview).hash(&muthasher);}}"
    ));
}

/// A picker option and its Choose button are bound to what the row acts on,
/// before its label is fitted to the panel. Two layouts whose long names fit
/// to one painted label keep apart: each has its own id and is named in full,
/// so filtering to one never hands it the other's id, and a Choose press
/// queued for the one filtered out acts on nothing. SSH rows bind to the host
/// or target they act on.
#[test]
fn picker_options_bind_to_their_result_not_their_fitted_label() {
    use super::accessibility::PickerRequest;
    let prefix = "shared-prefix-".repeat(5);
    let names = [format!("{prefix}dev"), format!("{prefix}ops")];
    let menu = |query: &str| {
        picker_context_menu(
            layout_picker_list(query, 0, &names, &EN_TEXT),
            (800.0, 820.0),
            (8.0, 16.0),
            (8.0, 16.0),
            32.0,
        )
        .unwrap()
    };
    let both = menu("");
    assert_eq!(both.rows[0].label, both.rows[1].label, "the two fit to one label");
    assert_ne!(both.rows[0].label, names[0], "fitted");
    assert_eq!(super::picker_row_name(&both.rows[0]), names[0]);
    assert_eq!(super::picker_row_name(&both.rows[1]), names[1]);
    let mut ws = WindowState::new(0, Mux::new());
    ws.layout_picker_input = Some((Default::default(), 0));
    let ids = super::accessibility_picker_option_ids(super::MODAL_KIND_LAYOUTS, &both.rows);
    let (dev, ops) = (ids[0].unwrap(), ids[1].unwrap());
    assert_ne!(dev, ops);
    let overlay = kettle_render::Overlay {
        layout_picker_query: Some(String::new()),
        context_menu: Some(both),
        ..Default::default()
    };
    let projection =
        super::modal_accessibility_projection(&overlay, (800.0, 820.0), (8.0, 16.0), 1.0, &EN_TEXT);
    let name = |id| {
        projection
            .nodes
            .iter()
            .find(|(at, _)| *at == id)
            .and_then(|(_, node)| node.label().map(str::to_string))
    };
    assert_eq!(name(dev).as_deref(), Some(names[0].as_str()));
    assert_eq!(name(ops).as_deref(), Some(names[1].as_str()));
    let choose_dev = super::accessibility_picker_choose_id(dev);
    assert_eq!(name(choose_dev), Some(EN_TEXT.picker_a11y_choose(&names[0])));
    let filtered = menu("ops");
    assert_eq!(filtered.rows.len(), 1);
    let after = super::accessibility_picker_option_ids(super::MODAL_KIND_LAYOUTS, &filtered.rows);
    assert_eq!(after[0], Some(ops), "ops keeps its id");
    let click = accesskit::Action::Click;
    assert_eq!(super::accessibility_picker_request(&ws, &filtered, choose_dev, click), None);
    assert_eq!(super::accessibility_picker_request(&ws, &filtered, dev, click), None);
    assert_eq!(
        super::accessibility_picker_request(
            &ws,
            &filtered,
            super::accessibility_picker_choose_id(ops),
            click
        ),
        Some(PickerRequest::Choose(0))
    );
    // SSH rows: the host or target each acts on.
    let hosts = [
        ("web".to_string(), "me@web.test".to_string()),
        ("db".to_string(), "me@db.test".to_string()),
    ];
    let keys = |query: &str| -> Vec<Option<String>> {
        ssh_picker_list(query, 0, &hosts, &[], &EN_TEXT)
            .rows
            .into_iter()
            .map(|row| row.a11y_key)
            .collect()
    };
    let save = keys("me@box.test");
    assert!(save.contains(&Some("save\0me@box.test".into())), "{save:?}");
    assert!(save.contains(&Some("connect\0me@box.test".into())), "{save:?}");
    let remove = keys("web");
    assert!(remove.contains(&Some("host\0web\0me@web.test".into())), "{remove:?}");
    assert!(remove.contains(&Some("remove\0web\0me@web.test".into())), "{remove:?}");
    assert_ne!(keys("me@box.test"), keys("me@box2.test"));
}

/// The window's quick-select projection, labels bound to their targets,
/// stays a valid tree past what 16-bit places can number: at 65,536 labels
/// the binder leaves the 65,536th out with the projection, where binding it
/// would have renamed the list itself, and AccessKit's consumer, as the
/// adapters use it, takes the tree. Every label in it is bound and the list
/// holds exactly those.
#[test]
fn the_window_quick_select_tree_stays_valid_at_65536_targets() {
    let count = 1 << 16;
    let labels: Vec<String> = (0..count).map(|i| format!("h{i}")).collect();
    let targets: Vec<super::HintTarget> = labels
        .iter()
        .enumerate()
        .map(|(i, label)| super::HintTarget {
            row: i / 80,
            col: i % 80,
            label: label.clone(),
            pane: 1,
            what: super::HintWhat::Text {
                kind: kettle_core::hints::Kind::Url,
                text: format!("https://{i}.test"),
                bounded: true,
            },
        })
        .collect();
    let overlay = kettle_render::Overlay {
        hint_labels: targets
            .iter()
            .map(|target| kettle_render::HintLabel {
                row: target.row,
                col: target.col,
                label: target.label.clone(),
                dim: false,
            })
            .collect(),
        ..Default::default()
    };
    let mut ws = WindowState::new(0, Mux::new());
    ws.hint_state = Some((targets.clone(), String::new()));
    let projection = super::modal_accessibility_projection_for_window(
        &overlay,
        &ws,
        (800.0, 600.0),
        (8.0, 16.0),
        1.0,
        &EN_TEXT,
    );
    let list_id = super::accessibility_modal_id(3, 0);
    assert_eq!(projection.focus, Some(list_id));
    let tree = accesskit_consumer::Tree::new(
        super::mouse_override_hint_tests::finished_tree(projection),
        true,
    );
    let state = tree.state();
    let list = state
        .node_by_tree_local_id(list_id, accesskit::TreeId::ROOT)
        .expect("the list keeps its id");
    assert_eq!(list.role(), accesskit::Role::ListBox);
    let children: Vec<_> = list.children().map(|child| child.id()).collect();
    assert_eq!(children.len(), count - 1);
    for (index, target) in targets.iter().take(count - 1).enumerate() {
        let id = super::accessibility_hint_id(target, false);
        let node = state
            .node_by_tree_local_id(id, accesskit::TreeId::ROOT)
            .unwrap_or_else(|| panic!("label {index} is bound"));
        assert_eq!(node.label().as_deref(), Some(target.label.as_str()));
    }
    assert!(
        state
            .node_by_tree_local_id(super::accessibility_hint_id(&targets[count - 1], false), accesskit::TreeId::ROOT)
            .is_none(),
        "the label past the cap is left out"
    );
}

/// In a panel too narrow for the Reset chip, the value control belongs to the
/// Change button: a point on it finds Change, as AccessKit's consumer hit
/// tests for the adapters, and Reset, painted nowhere, stays in the tree as a
/// line at the control's left edge, where its chip sits when it fits.
#[test]
fn an_unpainted_reset_leaves_the_value_control_to_change() {
    let settings = kettle_render::SettingsOverlay {
        categories: vec!["Appearance".into()],
        rows: vec![kettle_render::SettingsRow {
            label: "Font size".into(),
            value: "16 px".into(),
            reset: Some(true),
            ..Default::default()
        }],
        reset_label: "Reset".into(),
        reset_name: EN_TEXT.settings_a11y_reset("Font size", "14 px"),
        ..Default::default()
    };
    let surface = (240.0, 480.0);
    let metrics = (8.4, 17.5);
    let layout = kettle_render::settings_layout(&settings, metrics, surface, metrics.0, 1.0);
    let row = &layout.rows[0];
    assert!(row.reset.is_none(), "the narrow panel paints no Reset chip");
    let change = super::accessibility_settings_change_id(&settings.rows[0]);
    let overlay = kettle_render::Overlay {
        settings: Some(settings),
        ..Default::default()
    };
    let projection = super::modal_accessibility_projection(&overlay, surface, metrics, 1.0, &EN_TEXT);
    let tree = accesskit_consumer::Tree::new(
        super::mouse_override_hint_tests::finished_tree(projection),
        true,
    );
    let state = tree.state();
    let (x, y, w, h) = row.chip_rect;
    let hit = state
        .root()
        .node_at_point(
            accesskit::Point::new(f64::from(x + w * 0.5), f64::from(y + h * 0.5)),
            &accesskit_consumer::common_filter,
        )
        .expect("something is under the value control");
    assert_eq!(hit.id(), state.node_by_tree_local_id(change, accesskit::TreeId::ROOT).unwrap().id());
    let reset = state
        .node_by_tree_local_id(super::accessibility_settings_reset_id(), accesskit::TreeId::ROOT)
        .expect("Reset stays in the tree");
    assert_eq!(
        accesskit_consumer::common_filter(&reset),
        accesskit_consumer::FilterResult::Include
    );
    assert!(reset.is_clickable(&accesskit_consumer::common_filter));
    let bounds = reset.data().bounds().unwrap();
    assert_eq!((bounds.x0, bounds.x1), (f64::from(x), f64::from(x)));
    assert_eq!((bounds.y0, bounds.y1), (f64::from(y), f64::from(y + h)));
}

/// A theme a screen reader selects previews at once, as one a key selects
/// does, even after the pointer left a row before its hover preview was due
/// (the pointer's preview held): the selection takes the keyboard's
/// bookkeeping, which drops what the pointer left pending.
#[test]
fn an_accessibility_selection_previews_its_theme_after_a_held_hover() {
    use super::{
        PickerPointer, apply_picker_pointer, begin_theme_picker, picker_context_menu,
        theme_picker_list, theme_picker_selection, theme_preview_change,
    };
    use crate::window_state::PointerPreview;
    let tr = kettle_i18n::Translator::default();
    let cfg = kettle_config::Config {
        theme_name: "Dracula".into(),
        ..Default::default()
    };
    let mut ws = WindowState::new(0, Mux::new());
    begin_theme_picker(&mut ws, ("Dracula".into(), cfg.theme.clone()));
    let state = ws.theme_picker_input.clone().unwrap();
    let menu = picker_context_menu(
        theme_picker_list(&state.query, state.selected, &state.opened_on, &tr),
        (800.0, 600.0),
        (8.0, 16.0),
        (8.0, 16.0),
        0.0,
    )
    .unwrap();
    let row_h = kettle_render::menu::row_height(16.0);
    let (inset, _) = kettle_render::menu::picker_scroll_content(menu.panel_h_clamped);
    let row_y = |row: usize| menu.anchor.1 + inset + row_h * ((row - menu.scroll_offset) as f32 + 0.5);
    let move_to = |ws: &mut WindowState, x: f32, y: f32| {
        ws.cursor.x = f64::from(x);
        ws.cursor.y = f64::from(y);
        apply_picker_pointer(ws, &cfg, &menu, 16.0, PickerPointer::Hover);
    };
    // Hover another theme, then leave its row before the preview is due.
    let hovered = (menu.scroll_offset..menu.rows.len())
        .find(|&row| row != menu.highlight && menu.visible_row_rect(row).is_some())
        .unwrap();
    move_to(&mut ws, menu.anchor.0 + 20.0, row_y(hovered));
    assert!(matches!(ws.picker_view.pointer_preview, PointerPreview::At(_)));
    move_to(&mut ws, menu.anchor.0 + 20.0, menu.anchor.1 + menu.panel_h_clamped + 4.0);
    assert_eq!(ws.picker_view.pointer_preview, PointerPreview::Held);
    assert!(theme_preview_change(&mut ws, &cfg, &tr).is_none(), "the held hover previews nothing");
    // A screen reader selects a third theme.
    let chosen = (menu.scroll_offset..menu.rows.len())
        .find(|&row| row != menu.highlight && row != hovered && menu.rows[row].enabled)
        .unwrap();
    let id = super::accessibility_picker_option_ids(super::MODAL_KIND_THEMES, &menu.rows)[chosen].unwrap();
    let Some(super::accessibility::PickerRequest::Select(selected)) =
        super::accessibility_picker_request(&ws, &menu, id, accesskit::Action::Focus)
    else {
        panic!("a focus request selects the theme");
    };
    assert!(super::select_accessible_picker_option(&mut ws, selected));
    assert_eq!(ws.picker_view.pointer_preview, PointerPreview::None);
    let (preview, _) =
        theme_preview_change(&mut ws, &cfg, &tr).expect("the selected theme previews at once");
    assert_eq!(
        Some(preview.as_str()),
        theme_picker_selection(ws.theme_picker_input.as_ref().unwrap(), &tr)
    );
    let select = kettle_test_support::method_body(&production_source(), "select_picker_option")
        .to_string();
    let bookkeeping = select.find("select_accessible_picker_option(ws, selected)").unwrap();
    assert!(bookkeeping < select.find("self.sync_theme_preview(ws);").unwrap());
}

/// The Change button names the key that does what it does only where there
/// is one: Space toggles a switch, cycles a choice, or starts editing a number
/// or text row as the button does; other value rows name no key.
#[test]
fn the_change_button_names_space_only_where_space_changes_the_row() {
    use kettle_render::SettingsControl;
    for (control, key) in [
        (SettingsControl::Toggle(true), Some("Space")),
        (SettingsControl::Choice, Some("Space")),
        (SettingsControl::Number, Some("Space")),
        (SettingsControl::Text, Some("Space")),
        (SettingsControl::Value, None),
    ] {
        let row = kettle_render::SettingsRow {
            label: "Font size".into(),
            value: "16 px".into(),
            control,
            ..Default::default()
        };
        let change = super::accessibility_settings_change_id(&row);
        let overlay = kettle_render::Overlay {
            settings: Some(kettle_render::SettingsOverlay {
                categories: vec!["Appearance".into()],
                rows: vec![row],
                ..Default::default()
            }),
            ..Default::default()
        };
        let projection =
            super::modal_accessibility_projection(&overlay, (1280.0, 820.0), (8.4, 17.5), 1.0, &EN_TEXT);
        let button = &projection.nodes.iter().find(|(id, _)| *id == change).unwrap().1;
        assert_eq!(button.keyboard_shortcut(), key, "{control:?}");
    }
}

/// While a shortcut row captures a chord, its Change button, whose press the
/// dispatch then refuses, shows as unavailable and offers no press; once the
/// capture ends it is available again.
#[test]
fn the_change_button_is_unavailable_while_a_chord_is_captured() {
    let row = kettle_render::SettingsRow {
        label: "New tab".into(),
        value: "Press a chord".into(),
        ..Default::default()
    };
    let change = super::accessibility_settings_change_id(&row);
    let overlay = kettle_render::Overlay {
        settings: Some(kettle_render::SettingsOverlay {
            categories: vec!["Keybinds".into()],
            rows: vec![row],
            ..Default::default()
        }),
        ..Default::default()
    };
    for capturing in [true, false] {
        let mut ws = WindowState::new(0, Mux::new());
        ws.settings_nav = Some(crate::settings::SettingsNav {
            capturing,
            ..Default::default()
        });
        let projection = super::modal_accessibility_projection_for_window(
            &overlay,
            &ws,
            (1280.0, 820.0),
            (8.4, 17.5),
            1.0,
            &EN_TEXT,
        );
        let button = &projection.nodes.iter().find(|(id, _)| *id == change).unwrap().1;
        assert_eq!(button.is_disabled(), capturing, "capturing {capturing}");
        assert_eq!(button.supports_action(accesskit::Action::Click), !capturing);
        // The dispatch refuses it while capturing, as before.
        let press = accesskit::ActionRequest {
            action: accesskit::Action::Click,
            target_tree: accesskit::TreeId::ROOT,
            target_node: change,
            data: None,
        };
        let mut changed = false;
        let handled = super::accessibility::handle_accessibility_action(
            &mut ws,
            &press,
            &[Some((0, 0))],
            Some((change, (0, 0))),
            |_, _, _, _| changed = true,
        );
        assert_eq!((handled, changed), (!capturing, !capturing));
    }
}

/// A quick-select label is bound to the purpose its quick select was opened
/// for too: a press queued on a label of a plain quick select names nothing
/// once a quick select for previews shows the same label on the same text,
/// as acting on it would preview instead of open or copy, and the other way
/// round.
#[test]
fn quick_select_labels_are_bound_to_their_quick_selects_purpose() {
    let target = super::HintTarget {
        row: 1,
        col: 2,
        label: "a".into(),
        pane: 1,
        what: super::HintWhat::Text {
            kind: kettle_core::hints::Kind::Url,
            text: "https://x.test".into(),
            bounded: true,
        },
    };
    let mut ws = WindowState::new(0, Mux::new());
    ws.hint_state = Some((vec![target.clone()], String::new()));
    for preview in [false, true] {
        ws.hint_preview = preview;
        let here = super::accessibility_hint_id(&target, preview);
        let there = super::accessibility_hint_id(&target, !preview);
        assert_ne!(here, there);
        assert!(super::accessibility_hint_target(here, &ws).is_some(), "preview {preview}");
        assert!(super::accessibility_hint_target(there, &ws).is_none(), "preview {preview}");
    }
}

/// Changing only an SSH host's target, with the launcher open, paints the
/// same row but binds its option and Choose button to the new target, so
/// the accessibility key changes and the tree is published again: otherwise
/// the screen reader keeps ids that now name nothing and never gets the new
/// ones. The key also follows what else the bound nodes depend on.
#[test]
fn the_accessibility_key_follows_what_picker_rows_are_bound_to() {
    use std::hash::Hasher as _;
    let launcher = |target: &str| {
        let hosts = [("work".to_string(), target.to_string())];
        picker_context_menu(
            ssh_picker_list("", 0, &hosts, &[], &EN_TEXT),
            (1280.0, 820.0),
            (7.8, 16.25),
            (7.8, 16.25),
            32.0,
        )
        .unwrap()
    };
    let (old, new) = (launcher("me@old.test"), launcher("me@new.test"));
    assert_eq!(
        old.rows.iter().map(|row| &row.label).collect::<Vec<_>>(),
        new.rows.iter().map(|row| &row.label).collect::<Vec<_>>(),
        "the painted rows are the same"
    );
    assert_ne!(
        super::accessibility_picker_option_ids(super::MODAL_KIND_SSH, &old.rows),
        super::accessibility_picker_option_ids(super::MODAL_KIND_SSH, &new.rows),
        "the ids follow the target"
    );
    let key = |rows: &[kettle_render::ContextMenuRow]| {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        super::hash_accessible_menu_rows(rows, &mut hasher);
        hasher.finish()
    };
    assert_ne!(key(&old.rows), key(&new.rows), "the tree is published again");
    assert_eq!(key(&old.rows), key(&launcher("me@old.test").rows));
    // The whole name a fitted row is read by counts too.
    let mut named = launcher("me@old.test");
    named.rows[0].a11y_name = Some("work, renamed".into());
    assert_ne!(key(&old.rows), key(&named.rows));
    let source = production_source()
        .split_once("fn accessibility_key(&self, ws: &WindowState, overlay: &Overlay) -> u64")
        .unwrap()
        .1
        .split("fn publish_accessibility_if_due")
        .next()
        .unwrap()
        .split_whitespace()
        .collect::<String>();
    for part in [
        // The open menu's rows, picker options among them.
        "hash_accessible_menu_rows(&menu.rows,&muthasher);",
        // The Change button's key and its unavailability during capture.
        "settings_change_key(row.control).hash(&muthasher);",
        "ws.settings_nav.as_ref().map(|nav|nav.capturing).hash(&muthasher);",
        // Quick-select labels' bound ids, purpose included.
        "accessibility_hint_id(target,ws.hint_preview).hash(&muthasher);",
        // The hovered link's id comes from its status's target and bounds.
        "status.target.hash(&muthasher);",
        "ifletSome(bounds)=status.link_bounds{",
    ] {
        assert!(source.contains(part), "{part}");
    }
}

/// A command mark's tick keeps its node id while its row stays in history,
/// however often output rebuilds the tree, as the text rows keep theirs:
/// an assistive-technology cursor on a tick does not lose its place. Ids
/// are unique within a pane, also for marks that share a row, and differ
/// between panes.
#[test]
fn command_mark_nodes_keep_their_ids_across_output() {
    use super::accessibility::command_mark_accessibility_ids;
    use kettle_core::term::CommandMark;
    let marks = [
        CommandMark { row: 3, exit_code: 0 },
        CommandMark { row: 9, exit_code: 1 },
        CommandMark { row: 9, exit_code: 2 },
        CommandMark { row: 14, exit_code: 0 },
    ];
    let first = command_mark_accessibility_ids(7, &marks);
    assert_eq!(first, command_mark_accessibility_ids(7, &marks));
    assert_eq!(
        first.iter().collect::<HashSet<_>>().len(),
        marks.len(),
        "{first:?}"
    );
    // The oldest mark leaving history leaves the others' ids as they were.
    assert_eq!(command_mark_accessibility_ids(7, &marks[1..]), first[1..]);
    let other = command_mark_accessibility_ids(8, &marks);
    assert!(other.iter().all(|id| !first.contains(id)), "{other:?}");
}

#[test]
fn settings_categories_expose_tablist_and_dispatch_click_focus() {
    use super::accessibility::{
        MODAL_KIND_SETTINGS_CATEGORIES, accessibility_modal_id,
        handle_settings_category_accessibility_action,
    };
    let cats = crate::settings::categories(&[], &[]);
    let cfg = kettle_config::Config::default();
    let active = cats.len() / 2;
    let overlay = kettle_render::Overlay {
        settings: Some(kettle_render::SettingsOverlay {
            categories: cats.iter().map(|c| EN_TEXT.text(c.name).into()).collect(),
            active_category: active,
            ..Default::default()
        }),
        ..Default::default()
    };
    for surface in [(340.0, 420.0), (1000.0, 200.0)] {
        let metrics = (8.4, 17.5);
        let layout = kettle_render::settings_layout(
            overlay.settings.as_ref().unwrap(),
            metrics,
            surface,
            metrics.0,
            1.0,
        );
        let projection =
            super::modal_accessibility_projection(&overlay, surface, metrics, 1.0, &EN_TEXT);
        let node = |index| {
            let id = accessibility_modal_id(MODAL_KIND_SETTINGS_CATEGORIES, index);
            &projection
                .nodes
                .iter()
                .find(|(key, _)| *key == id)
                .unwrap()
                .1
        };
        let list = node(0);
        assert_eq!(list.role(), accesskit::Role::TabList);
        assert_eq!(list.children().len(), cats.len());
        let bounds = list.bounds().unwrap();
        assert!(node(active + 1).bounds().unwrap().area() > 0.0);
        for (index, action) in [
            (0, accesskit::Action::Focus),
            (cats.len() - 1, accesskit::Action::Click),
        ] {
            assert!(layout.category_rects[index].is_none());
            let tab = node(index + 1);
            assert_eq!(tab.role(), accesskit::Role::Tab);
            assert!(!tab.is_hidden());
            assert!(tab.supports_action(accesskit::Action::Click));
            assert!(tab.supports_action(accesskit::Action::Focus));
            let rect = tab.bounds().unwrap();
            if layout.sidebar_rect.is_some() {
                let y = if index == 0 { bounds.y0 } else { bounds.y1 };
                assert_eq!((rect.y0, rect.y1, rect.width()), (y, y, bounds.width()));
            } else {
                let x = if index == 0 { bounds.x0 } else { bounds.x1 };
                assert_eq!((rect.x0, rect.x1, rect.height()), (x, x, bounds.height()));
            }
            let mut ws = WindowState::new(1, Mux::new());
            ws.settings_nav = Some(crate::settings::SettingsNav {
                category: active,
                search_focused: true,
                ..Default::default()
            });
            let req = accesskit::ActionRequest {
                action,
                target_tree: accesskit::TreeId::ROOT,
                target_node: list.children()[index],
                data: None,
            };
            assert!(handle_settings_category_accessibility_action(
                &mut ws,
                &req,
                &cats,
                &cfg,
                &EN_TEXT,
                &projection,
            ));
            let nav = ws.settings_nav.as_ref().unwrap();
            assert_eq!(nav.category, index);
            assert!(!nav.search_focused);
        }
    }
}

#[test]
fn stale_viewer_focus_after_pane_close_falls_back_to_the_root() {
    use accesskit_consumer::{TreeChangeHandler, NodeRef, Tree};
    struct Changes;
    impl TreeChangeHandler for Changes {
        fn node_added(&mut self, _: &NodeRef) {}
        fn node_updated(&mut self, _: &NodeRef, _: &NodeRef) {}
        fn focus_moved(&mut self, _: Option<&NodeRef>, _: Option<&NodeRef>) {}
        fn node_removed(&mut self, _: &NodeRef) {}
    }
    let mut ws = WindowState::new(1, Mux::new());
    ws.install_preview_overlay(crate::media::Overlay {
        control: Some(1),
        ..crate::media::Overlay::new(7, None)
    });
    let initial = App::initial_accessibility_tree(&EN_TEXT);
    let mut tree = Tree::new(initial.clone(), true);
    for toast in [None, Some(accesskit::NodeId(404))] {
        let update = App::finish_accessibility_tree(&ws, initial.nodes.clone(), toast);
        tree.update_and_process_changes(update, &mut Changes);
        assert_eq!(tree.state().focus().unwrap().id(), tree.state().root().id());
    }
}
