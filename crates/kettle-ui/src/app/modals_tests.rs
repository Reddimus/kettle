/// Confirmation buttons are hit-tested with the metrics the renderer paints
/// them with: the chrome font's advance and line height, not the terminal
/// cell. With `cell-width = 0.5` the two differ by half, and a click on empty
/// space could confirm a destructive action.
#[test]
fn confirmation_hits_use_the_painted_chrome_metrics() {
    let source = include_str!("modals.rs");
    let layout = source
        .split("pub(super) fn confirmation_layout(")
        .nth(1)
        .unwrap()
        .split("pub(super) fn confirm_button_hovered(")
        .next()
        .unwrap();
    assert!(layout.contains("self.overlay_text_cell_width(ws)"));
    assert!(layout.contains("self.overlay_text_line_height(ws)"));
    assert!(layout.contains("window.scale_factor()"));
    assert!(!layout.contains("cell_px("));
    for name in [
        "confirm_button_hovered",
        "confirm_mouse_press",
        "confirm_mouse_release",
    ] {
        let body = source
            .split(&format!("pub(super) fn {name}("))
            .nth(1)
            .unwrap()
            .split("\n    pub(super) fn ")
            .next()
            .unwrap();
        assert!(body.contains("self.confirmation_layout(ws)"), "{name}");
    }
}

/// A modal question has to outrank the overlay that asked it. Rebinding a
/// key onto a chord that is already taken raises a confirm dialog from
/// inside the Settings overlay. If the Settings arms claimed the keyboard
/// first, in either key path, the dialog could not be answered while the
/// panel that raised it stayed open. The panel's dim backdrop must also
/// stop above the dialog, or it greys out the question.
#[test]
fn a_confirm_dialog_outranks_every_overlay_including_the_one_that_raised_it() {
    let src = production_source();

    // Named-key path: the confirm branch comes before every other overlay,
    // and before the settings branches in particular.
    // Slice the router itself first: these same branch conditions appear
    // in the mouse handlers, so comparing whole-file positions would
    // compare the wrong pair and pass for the wrong reason.
    let router = src
        .split("let text = event.text.as_ref().map(|s| s.as_str());")
        .nth(1)
        .expect("the key router opens by binding `text`");
    let confirm = router
        .find("if ws.confirm_dialog.is_some() {")
        .expect("the confirm-modal key handler is present");
    for later in [
        "if ws.context_menu.is_some() {",
        "if ws.settings_nav.is_some() {",
        "if ws.palette_input.is_some() {",
    ] {
        let at = router
            .find(later)
            .unwrap_or_else(|| panic!("expected overlay branch {later:?} in the key router"));
        assert!(
            confirm < at,
            "the confirm modal must be handled before {later:?}, or the \
                 question it asks cannot be answered"
        );
    }

    // Character path: the same, so typed text cannot land in a settings
    // field while a modal is waiting on an answer.
    let chars = src
        .split("let key = Key::Character(text.into());")
        .nth(1)
        .expect("the character router builds a Character key first");
    let confirm_arm = chars
        .find("if ws.confirm_dialog.is_some() {")
        .expect("the character router must swallow text while a modal is up");
    for later in ["ws.palette_input.is_some()", "ws.settings_nav.is_some()"] {
        let at = chars
            .find(later)
            .unwrap_or_else(|| panic!("expected {later:?} in the character router"));
        assert!(
            confirm_arm < at,
            "the modal arm must precede {later:?} in the character router"
        );
    }

    let render = [
        kettle_test_support::production_source(include_str!("../../../kettle-render/src/lib.rs")),
        kettle_test_support::production_source(include_str!(
            "../../../kettle-render/src/batching.rs"
        )),
    ]
    .join("\n");
    let pass = kettle_test_support::method_body(&render, "encode_scene_pass");
    let settings_text = pass.find("self.menu_text_renderer").unwrap();
    let surfaces = pass.rfind("self.rounded_surfaces").unwrap();
    let modal_text = pass.find("self.confirmation_text_renderer").unwrap();
    assert!(settings_text < surfaces && surfaces < modal_text);
    assert!(
        !render
            .contains("menu_areas.retain(|area| std::ptr::eq(area.buffer, &self.search_buffer))")
    );
}

/// A lane is no modal: dialogs, menus and other modals sit over it and
/// leave it where it is, and the event loop closes a lane only when it
/// has nothing to show.
#[test]
fn a_modal_leaves_the_preview_lanes_in_place() {
    let source = super::production_source();
    let body = |name: &str| kettle_test_support::method_body(&source, name);
    for name in [
        "close_all_modals",
        "install_confirm_dialog",
        "show_context_menu",
        "commit_ime_text",
    ] {
        let modal = body(name);
        assert!(
            !modal.contains("preview_panels"),
            "{name} keeps pinned panels"
        );
        if name == "close_all_modals" {
            assert!(modal.contains("if let Some(open) = ws.preview_overlay"));
            assert!(modal.contains("self.close_preview(ws, open.pane)"));
        } else {
            assert!(
                !modal.contains("close_preview"),
                "{name} keeps pinned lanes"
            );
        }
    }
    assert!(body("about_to_wait_inner").contains("self.prune_previews(ws);"));
    let prune = body("prune_previews");
    assert!(prune.contains("&& self.preview_item(ws, *pane).is_some()"));
    assert!(prune.contains("ws.mux.retain_lanes(|pane| live.contains(&pane))"));
}

/// Drift guard for the whole family of append-only modal text fields.
///
/// Each of these handlers owns a plain `String`. `KeyEvent::text` is
/// **not** filtered by Command on macOS, so a raw append types `⌘V` as
/// `"v"`. Pasting into a tab rename then yields a tab named `v`, and in the
/// command palette it rewrites the query and re-ranks the list, so the next
/// Enter runs a command the user never chose. `String::pop` splits
/// grapheme clusters, so one Backspace on `👩‍🚀` leaves a dangling
/// zero-width joiner. A raw buffer also has no length cap.
///
/// `modal_input` owns modifier filtering, grapheme-correct deletion, the
/// byte cap, and paste in one place. This pins that every handler goes
/// through it, so a new modal cannot quietly reintroduce the raw-append
/// pattern. Needs full App state, so it pins at the source like its
/// neighbours.
#[test]
fn every_modal_text_field_routes_through_the_shared_input_rules() {
    let src = production_source();

    // Every handler that consumes typed text shares the modifier rule.
    // Search is included: it owns a real editor and does its own paste and
    // deletion, but its catch-all arm still has to reject Command chords,
    // because every chord it does not claim explicitly (⌘Q, ⌘W, …) used to
    // land in the query as a bare letter.
    let modal_fields = [
        "fn palette_key(",
        "fn ssh_key(",
        "fn layout_picker_key(",
        "fn settings_text_key(",
        "fn title_edit_key(",
        "fn theme_picker_key(",
    ];
    for name in modal_fields.iter().copied().chain(["fn search_key("]) {
        let body = src
            .split(name)
            .nth(1)
            .and_then(|rest| rest.split("\n    }\n").next())
            .unwrap_or_else(|| panic!("missing production body for {name}"));

        assert!(
            body.contains("crate::modal_input::accept_text(text, ws.mods)"),
            "{name} must filter text through modal_input::accept_text, \
                 or a Command chord types its letter into the field"
        );
        // ANY direct mutation of the buffer sidesteps the cap and the
        // filter. A `state.input.push_str(...)` next to the helper call
        // would drop the 4 KiB bound on that path.
        for banned in [
            "push_str(t)",
            ".buf.pop()",
            "input.pop()",
            "input.push(",
            "input.push_str(",
            "input.extend(",
            ".buf.push(",
            ".buf.push_str(",
            ".buf.extend(",
            "q.push(",
            "q.push_str(",
            "q.extend(",
        ] {
            assert!(
                !body.contains(banned),
                "{name} mutates its buffer directly with `{banned}`; every \
                     write must go through modal_input so the cap and the \
                     control-character filter apply"
            );
        }
        if !modal_fields.contains(&name) {
            continue;
        }
        assert!(
            body.contains("self.modal_editor_key(ws, key)"),
            "{name} must route editing commands to the shared editor"
        );
        assert!(
            body.contains("crate::modal_input::push_text("),
            "{name} must append through modal_input::push_text so the \
                 byte cap and control-character filter apply"
        );

    }
}

/// Drift guard. The single "Window padding" Settings
/// control must persist BOTH `window-padding-x` and `-y` so the result is
/// symmetric — persisting only X leaves Y at its default (lopsided). A
/// behavioral test needs the live overlay + persist path; pin the
/// dual-write at the source.
///
/// The Y mirror write's `persist_pref` result must also be checked and
/// surfaced via `fire_notify` on failure, like the general Settings write
/// path just above it. Otherwise a failed mirror write after a successful
/// X write leaves lopsided padding after restart with no error shown.
#[test]
fn window_padding_setting_writes_both_axes() {
    let src = production_source();
    assert!(
        src.contains(
            "if key_str == \"window-padding-x\" && !self.persist_pref(\"window-padding-y\", &new_val) {"
        ),
        "the Window-padding control must mirror its value to window-padding-y AND \
             check the mirror write's result"
    );
}

/// The footer's restart and new-window notes are worked out from the
/// running and the saved values whenever Settings draws, rather than
/// remembered from the last edit: reopening Settings, or the app menu's
/// Settings… on an open panel, cannot drop a change still waiting for a
/// restart. A failed write leaves the saved values as they were, so it never
/// asks for either.
#[test]
fn settings_pending_notes_follow_the_running_and_saved_values() {
    let src = production_source();
    let flat: String = src.split_whitespace().collect();
    assert!(
        flat.contains(
            "crate::settings::pending_apply(self.running_graphics.as_ref(),&self.cfg,ws.surface_caps.lacks_for(&self.cfg,blur!=crate::settings::BlurState::Unavailable),),"
        ),
        "the footer derives what is pending"
    );
    assert!(flat.contains(
        "self.running_graphics.get_or_insert_with(||crate::settings::GraphicsSettings::of(&self.cfg));"
    ));
    for source in [src.as_str(), include_str!("../window_state.rs")] {
        assert!(
            !source.contains("settings_restart_pending"),
            "no flag remembers a pending change"
        );
    }
}

/// A side-button press reaches the terminal only past every surface that
/// owns the pointer, and its release only when the press did, once.
#[test]
fn side_button_forward_is_modal_gated_and_releases_pair_with_presses() {
    // Collapse all whitespace before scanning. rustfmt wraps the call
    // across lines, and the match must also survive a CRLF working tree
    // (which `.gitattributes eol=lf` normally prevents).
    let src = production_source()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        src.contains(
            "if !self.press_preview_lane(ws, px, py, sgr) \
                 && !modal_swallows_pointer( self.pointer_modal_open(ws), ws.context_menu.is_some(), ) \
                 { self.report_mouse(ws, sgr, true, false); }"
        ),
        "a side-button press is forwarded past the lanes and modals"
    );
    assert!(
        src.contains(
            "if let Some(sgr) = extra_mouse_sgr(button) { ws.held_buttons.end_own(sgr); if self.confirm_mouse_release(ws, sgr) { return; } self.send_mouse(ws, sgr, false, false); return; }"
        ),
        "its release goes only where a press went: report_mouse declines one no program had"
    );
    assert!(
        src.contains(
            "self.release_held_buttons(ws, |held| held.button == sgr); ws.held_buttons.pressed(sgr, None, (0, 0)); if self.confirm_mouse_press(ws, event_loop, sgr) { return; } if self.dismiss_modal_outside(ws, sgr) { return; } // A lone context menu"
        ),
        "a side press first releases one whose release went elsewhere, and is Kettle's until a program gets it"
    );
    // A press the search bar keeps from the terminal is not one it saw.
    let send = production_source();
    let send_to = kettle_test_support::method_body(&send, "send_mouse_to");
    assert!(send_to.contains(
        "ws.held_buttons.any(),\n        ) {\n            return MouseReport::Swallowed;"
    ));
    assert_eq!(send_to.matches("MouseReport::Written").count(), 1);
    assert!(super::MouseReport::Swallowed.consumed() && !super::MouseReport::Declined.consumed());
}

/// Regression coverage for confirmation-dialog keyboard navigation.
#[test]
fn confirm_dialog_keypress_walks_state_machine() {
    use super::{ConfirmKey, ConfirmKeyResult, confirm_dialog_keypress};
    // Escape always cancels.
    assert_eq!(
        confirm_dialog_keypress(0, 2, ConfirmKey::Escape),
        ConfirmKeyResult::Cancel
    );
    assert_eq!(
        confirm_dialog_keypress(1, 2, ConfirmKey::Escape),
        ConfirmKeyResult::Cancel
    );
    // Enter activates the FOCUSED button (buttons are
    // `[Cancel, Confirm]`). Focused on Cancel (idx 0) → Cancel; focused on
    // Confirm (idx 1, the last) → Confirm. This must match the highlighted
    // button so Enter on the safe default doesn't fire the destructive action.
    assert_eq!(
        confirm_dialog_keypress(0, 2, ConfirmKey::Enter),
        ConfirmKeyResult::Activate(0),
        "Enter on the highlighted Cancel button must cancel, not confirm"
    );
    assert_eq!(
        confirm_dialog_keypress(1, 2, ConfirmKey::Enter),
        ConfirmKeyResult::Activate(1),
        "Enter on the Confirm button confirms"
    );
    // Tab cycles forward with wrap.
    assert_eq!(
        confirm_dialog_keypress(0, 2, ConfirmKey::Tab),
        ConfirmKeyResult::Move(1)
    );
    assert_eq!(
        confirm_dialog_keypress(1, 2, ConfirmKey::Tab),
        ConfirmKeyResult::Move(0),
        "Tab wraps at end"
    );
    // Shift+Tab cycles backward with wrap.
    assert_eq!(
        confirm_dialog_keypress(0, 2, ConfirmKey::ShiftTab),
        ConfirmKeyResult::Move(1),
        "Shift+Tab wraps at start"
    );
    assert_eq!(
        confirm_dialog_keypress(1, 2, ConfirmKey::ShiftTab),
        ConfirmKeyResult::Move(0)
    );
    // Left at idx 0 is a no-op (Ignore — caller suppresses).
    assert_eq!(
        confirm_dialog_keypress(0, 2, ConfirmKey::Left),
        ConfirmKeyResult::Ignore
    );
    // Left at idx 1 moves to 0.
    assert_eq!(
        confirm_dialog_keypress(1, 2, ConfirmKey::Left),
        ConfirmKeyResult::Move(0)
    );
    // Right at last idx is a no-op.
    assert_eq!(
        confirm_dialog_keypress(1, 2, ConfirmKey::Right),
        ConfirmKeyResult::Ignore
    );
    // Right at idx 0 with 2 buttons moves to 1.
    assert_eq!(
        confirm_dialog_keypress(0, 2, ConfirmKey::Right),
        ConfirmKeyResult::Move(1)
    );
    // Defensive: 0 buttons → any key cancels.
    assert_eq!(
        confirm_dialog_keypress(0, 0, ConfirmKey::Enter),
        ConfirmKeyResult::Cancel
    );
    // Single-button dialog: Tab cycles to itself (no-op move).
    assert_eq!(
        confirm_dialog_keypress(0, 1, ConfirmKey::Tab),
        ConfirmKeyResult::Move(0)
    );
}

/// With `vim-menu-nav` on, `y` confirms and `n` cancels regardless of
/// focus. They answer the QUESTION, unlike Enter, which fires the focused
/// button.
#[test]
fn confirm_dialog_y_and_n_answer_directly() {
    use super::{ConfirmKey, ConfirmKeyResult, confirm_dialog_keypress};
    assert_eq!(
        confirm_dialog_keypress(0, 2, ConfirmKey::Yes),
        ConfirmKeyResult::Confirm,
        "y must confirm even with Cancel focused"
    );
    assert_eq!(
        confirm_dialog_keypress(1, 2, ConfirmKey::Yes),
        ConfirmKeyResult::Confirm
    );
    assert_eq!(
        confirm_dialog_keypress(1, 2, ConfirmKey::No),
        ConfirmKeyResult::Cancel,
        "n must cancel even with Confirm focused"
    );
    // Degenerate zero-button dialog still cancels safely.
    assert_eq!(
        confirm_dialog_keypress(0, 0, ConfirmKey::Yes),
        ConfirmKeyResult::Cancel
    );
}

#[test]
fn confirm_dialog_pointer_targets_match_centered_translated_geometry() {
    for language in [kettle_i18n::Language::En, kettle_i18n::Language::Es] {
        let tr = kettle_i18n::Translator::new(language);
        let mut dialog = confirmation_test_overlay();
        dialog.buttons[0].label = tr.text(kettle_i18n::Text::ConfirmButtonCancel).into();
        dialog.buttons[1].label = "Cerrar ventana 界".into();
        for surface in [(800.0, 600.0), (192.0, 600.0), (80.0, 100.0)] {
            for index in 0..dialog.buttons.len() {
                let initial =
                    kettle_render::ConfirmDialogLayout::new(surface, (8.25, 16.5), 1.0, &dialog);
                dialog.scroll = initial.scroll_to_button(index);
                let layout =
                    kettle_render::ConfirmDialogLayout::new(surface, (8.25, 16.5), 1.0, &dialog);
                let (x, y, w, h) = layout.buttons[index];
                if w > 0.0 && h > 0.0 {
                    assert_eq!(
                        super::confirm_dialog_button_hit(&layout, x + w * 0.5, y + h * 0.5),
                        Some(index)
                    );
                }
                assert_eq!(super::confirm_dialog_button_hit(&layout, 0.0, 0.0), None);
            }
        }
    }
}

#[test]
fn confirmation_pointer_activation_requires_the_armed_target_and_unchanged_geometry() {
    let dialog = confirmation_test_overlay();
    let layout =
        kettle_render::ConfirmDialogLayout::new((800.0, 600.0), (8.25, 16.5), 1.0, &dialog);
    let center = |(x, y, w, h): (f32, f32, f32, f32)| (x + w / 2.0, y + h / 2.0);
    let (close_x, close_y) = center(layout.buttons[1]);
    let (cancel_x, cancel_y) = center(layout.buttons[0]);
    let armed = Some((1, layout.buttons[1]));
    assert_eq!(
        super::confirm_release_target(armed, &layout, close_x, close_y),
        Some(1)
    );
    assert_eq!(
        super::confirm_release_target(armed, &layout, cancel_x, cancel_y),
        None
    );
    assert_eq!(
        super::confirm_release_target(armed, &layout, 0.0, 0.0),
        None
    );
    assert_eq!(
        super::confirm_release_target(None, &layout, close_x, close_y),
        None
    );
    let resized =
        kettle_render::ConfirmDialogLayout::new((800.0, 700.0), (8.25, 16.5), 1.0, &dialog);
    let (x, y) = center(resized.buttons[1]);
    assert_eq!(super::confirm_release_target(armed, &resized, x, y), None);
}

#[test]
fn confirmation_space_accepts_native_and_control_key_forms() {
    use winit::keyboard::{Key, NamedKey};
    assert!(super::confirmation_space_key(&Key::Character(" ".into())));
    assert!(super::confirmation_space_key(&Key::Named(NamedKey::Space)));
    assert!(!super::confirmation_space_key(&Key::Named(NamedKey::Enter)));
    assert!(!super::confirmation_space_key(&Key::Character("x".into())));
}

#[test]
fn confirmation_space_release_preserves_terminal_ownership() {
    use crate::window_state::{track_consumed_key_release, track_terminal_key_press};
    use std::collections::HashSet;
    use winit::event::ElementState;
    use winit::keyboard::{KeyCode, PhysicalKey};

    let key = PhysicalKey::Code(KeyCode::Space);
    for terminal_press in [false, true] {
        let mut suppressed = HashSet::new();
        let mut terminal = HashSet::new();
        if terminal_press {
            track_terminal_key_press(&mut suppressed, &mut terminal, key);
        }
        // A repeat after the modal opens cannot steal an existing PTY press.
        track_consumed_key_release(
            &mut suppressed,
            &mut terminal,
            key,
            ElementState::Pressed,
            true,
        );
        let ui_owned = track_consumed_key_release(
            &mut suppressed,
            &mut terminal,
            key,
            ElementState::Released,
            true,
        );
        assert_eq!(ui_owned, !terminal_press);
        let mut armed = Some(0);
        assert_eq!(
            super::confirmation_space_release_target(&mut armed, 0, ui_owned),
            (!terminal_press).then_some(0)
        );
        assert!(armed.is_none());
        assert!(suppressed.is_empty() && terminal.is_empty());
    }
    let mut armed = Some(0);
    assert_eq!(
        super::confirmation_space_release_target(&mut armed, 1, true),
        None
    );
    assert!(armed.is_none());
    let source = production_source();
    assert!(source.contains("self.confirm_space_release(ws, release_consumed);\n                    if release_consumed {\n                        return;\n                    }"));
}

#[test]
fn modal_pointer_ownership_blocks_terminal_motion() {
    let src = production_source();
    let movement = src
        .split("WindowEvent::CursorMoved { position, .. } => {")
        .nth(1)
        .unwrap()
        .split("WindowEvent::")
        .next()
        .unwrap();
    let report = movement
        .find("self.send_mouse(ws, input::MOUSE_NO_BUTTON, true, true)")
        .unwrap();
    let condition = &movement[report.saturating_sub(100)..report];
    assert!(
        condition.contains("!self.pointer_modal_open(ws)"),
        "modal pointer ownership must gate terminal motion reports"
    );
}

#[test]
fn finding_modal_blocks_terminal_motion_but_not_release() {
    let body = finding_body(include_str!("pointer.rs"), "send_mouse_to");
    assert!(
        body.contains("motion && self.pointer_modal_open(ws)"),
        "modal pointer ownership must block terminal motion"
    );
}

#[test]
fn review_modals_and_early_releases_end_divider_drags() {
    let src = production_source();
    for name in ["install_confirm_dialog", "close_all_modals"] {
        let body = finding_body(&src, name);
        assert!(body.contains("ws.dragging_split = None;"), "{name}");
    }
    let ctl = finding_body(include_str!("ctl.rs"), "ctl_mouse_release");
    assert!(
        ctl.find("ws.dragging_split = None;").unwrap()
            < ctl.find("self.confirm_mouse_release(").unwrap()
    );
    let native = src
        .split("state: ElementState::Released,\n                button,")
        .nth(1)
        .unwrap()
        .split("WindowEvent::CursorLeft")
        .next()
        .unwrap();
    assert!(
        native.find("ws.dragging_split = None;").unwrap()
            < native
                .find("self.confirm_mouse_release(ws, bcode)")
                .unwrap()
    );
}

#[test]
fn installing_a_preview_overlay_ends_a_divider_drag() {
    let mut ws = WindowState::new(1, Mux::new());
    ws.dragging_split = Some(SplitDrag {
        path: Vec::new(),
        dir: Dir::Horizontal,
    });
    ws.install_preview_overlay(crate::media::Overlay {
        pane: 7,
        origin: Some(3),
        control: None,
        theater: false,
        fullscreen: false,
    });
    assert!(ws.dragging_split.is_none());
    let overlay = ws.preview_overlay.unwrap();
    assert_eq!(overlay.pane, 7);
    assert_eq!(overlay.origin, Some(3));
}

#[test]
fn ready_preview_overlay_ends_divider_drags() {
    let src = production_source();
    let ready = finding_body(&src, "open_ready_previews");
    assert!(ready.contains("self.show_media_item(ws, pane, item)"));
    let show = finding_body(&src, "show_media_item");
    assert!(
        show.contains("ws.install_preview_overlay("),
        "an asynchronous preview must use the shared overlay transition"
    );
}

#[test]
fn ssh_creation_reports_tab_add_only_on_success() {
    let body = finding_body(include_str!("modals.rs"), "ssh_key");
    let creation = body
        .split(".new_ssh_tab_geometry(")
        .nth(1)
        .unwrap()
        .split("self.resize_all(ws);")
        .next()
        .unwrap();
    assert_eq!(
        creation.matches("self.fire_tab_add_event(ws)").count(),
        1,
        "successful SSH tabs must emit one tab-add event"
    );
    assert!(
        creation.contains("Ok(_) => self.fire_tab_add_event(ws)"),
        "failed SSH creation must not emit tab-add"
    );
}

#[test]
fn failed_settings_saves_do_not_claim_session_application_or_discard_text() {
    let source = include_str!("modals.rs");
    for function in ["settings_adjust", "settings_text_key"] {
        let body = finding_body(source, function);
        assert!(
            !body.contains("Text::NotifyBodyNotSaved"),
            "{function} must not claim an unsaved edit was applied for this session"
        );
    }
    let free_fn_body = |name: &str| {
        source
            .split(&format!("fn {name}("))
            .nth(1)
            .unwrap()
            .split("\n}")
            .next()
            .unwrap()
    };
    for function in [
        "apply_keybind_rebind_with",
        "apply_keybind_rebind_outcome",
        "apply_keybind_unbind_with",
        "finish_keybind_save",
    ] {
        let body = free_fn_body(function);
        assert!(
            !body.contains("Text::NotifyBodyNotSaved"),
            "{function} must not claim a failed keybind edit was applied for this session"
        );
    }
    assert!(
        free_fn_body("finish_keybind_save").contains("Text::NotifyBodySettingNotApplied"),
        "failed keybind edits must use NotifyBodySettingNotApplied"
    );
    let body = finding_body(source, "settings_text_key");
    let enter = body
        .split("Key::Named(NamedKey::Enter)")
        .nth(1)
        .unwrap()
        .split("Key::Character")
        .next()
        .unwrap();
    assert!(
        enter
            .find("ws.settings_text_edit = None")
            .is_some_and(|close| enter.find("self.persist_pref").unwrap() < close),
        "the inline editor must retain its buffer until persistence succeeds"
    );
    assert!(
        enter
            .split("if !self.persist_pref")
            .nth(1)
            .unwrap()
            .split("ws.settings_text_edit = None")
            .next()
            .unwrap()
            .contains("return;")
    );
    assert!(enter.split_once("if background {").unwrap().1.contains("background_edit.cancel_all()"));
}

#[test]
fn paste_confirmation_enter_activates_each_of_three_buttons() {
    for index in 0..3 {
        assert_eq!(
            super::confirm_dialog_keypress(index, 3, super::ConfirmKey::Enter),
            super::ConfirmKeyResult::Activate(index)
        );
    }
    assert_eq!(
        super::confirm_dialog_keypress(2, 3, super::ConfirmKey::Tab),
        super::ConfirmKeyResult::Move(0)
    );
    assert_eq!(
        super::confirm_dialog_keypress(0, 3, super::ConfirmKey::ShiftTab),
        super::ConfirmKeyResult::Move(2)
    );
}

/// The default policy asks before closing a lone pane that a job owns, and
/// only then: an idle prompt, a scope with no live pane, and every explicit
/// mode keep their old answers. `busy` is 1 throughout, as for a shell with no
/// OSC 133 integration, which is why it cannot decide this by itself.
#[test]
fn a_lone_busy_pane_prompts_only_under_the_default_policy() {
    use kettle_config::AskBeforeClosing;
    let default = kettle_config::Config::default().ask_before_closing;
    assert_eq!(default, AskBeforeClosing::Busy);
    assert!(super::close_needs_prompt(default, 1, 1, || super::LonePaneJob::Busy));
    assert!(!super::close_needs_prompt(default, 1, 1, || super::LonePaneJob::Idle));
    // `close_scope_job` is Unknown only when no live pane would close.
    assert!(!super::close_needs_prompt(default, 1, 1, || super::LonePaneJob::Unknown));
    // OSC 133 calling the pane idle does not hide a job the PTY can see.
    assert!(super::close_needs_prompt(default, 1, 0, || super::LonePaneJob::Busy));
    // Multi-pane closes under default Busy prompt iff any pane runs a command.
    assert!(super::close_needs_prompt(default, 2, 1, || super::LonePaneJob::Busy));
    assert!(!super::close_needs_prompt(default, 2, 2, || super::LonePaneJob::Idle));
    assert!(!super::close_needs_prompt(default, 3, 0, || super::LonePaneJob::Idle));

    // BusyOrMultiple keeps the legacy multi-pane short-circuit.
    assert!(super::close_needs_prompt(AskBeforeClosing::BusyOrMultiple, 2, 1, || unreachable!()));

    for (policy, single_busy) in [
        (AskBeforeClosing::Never, false),
        (AskBeforeClosing::MultipleTerminals, false),
        (AskBeforeClosing::Always, true),
    ] {
        let asked = std::cell::Cell::new(false);
        let job = || {
            asked.set(true);
            super::LonePaneJob::Busy
        };
        assert_eq!(super::close_needs_prompt(policy, 1, 1, job), single_busy, "{policy:?}");
        assert!(!asked.get(), "{policy:?} must not sample the PTY");
    }
    assert!(!super::close_needs_prompt(AskBeforeClosing::Never, 1, 0, || super::LonePaneJob::Busy));
    assert!(!super::close_needs_prompt(AskBeforeClosing::Never, 5, 5, || super::LonePaneJob::Busy));
}

/// Under the default `busy` policy, the titlebar ✕ and Alt+F4 check the PTY
/// across every pane and ask only when a running command would die.
#[test]
fn the_titlebar_close_asks_for_a_lone_busy_pane_under_the_default() {
    use super::LonePaneJob::{Busy, Idle, Unknown};
    use kettle_config::AskBeforeClosing;
    let titlebar = |policy: AskBeforeClosing, scope: usize, busy: usize, job| {
        super::titlebar_close_consults_policy(policy, scope)
            && super::close_needs_prompt(policy, scope, busy, || job)
    };
    let default = kettle_config::Config::default().ask_before_closing;
    assert!(titlebar(default, 1, 1, Busy));
    assert!(titlebar(default, 1, 0, Busy));
    assert!(!titlebar(default, 1, 1, Idle));
    assert!(!titlebar(default, 1, 1, Unknown));
    assert!(!titlebar(default, 3, 3, Idle), "idle multi-pane windows close without asking");
    assert!(titlebar(default, 3, 0, Busy), "multi-pane windows with a running command ask");

    assert!(!titlebar(AskBeforeClosing::BusyOrMultiple, 3, 3, Busy));
    assert!(titlebar(AskBeforeClosing::Always, 1, 1, Idle));
    assert!(titlebar(AskBeforeClosing::Always, 3, 1, Idle));
    for policy in [AskBeforeClosing::MultipleTerminals, AskBeforeClosing::Never] {
        assert!(!titlebar(policy, 1, 1, Busy), "{policy:?}");
        assert!(!titlebar(policy, 3, 3, Busy), "{policy:?}");
    }
}

/// One pane as `close_scope_job` reads it: held or not, what its PTY says,
/// and whether OSC 133 shows its shell idle at a prompt.
#[derive(Clone, Copy)]
struct ClosingPane {
    held: bool,
    pty: super::LonePaneJob,
    pid: Option<u32>,
    shell_idle: bool,
}

impl ClosingPane {
    const fn new(pty: super::LonePaneJob, shell_idle: bool) -> Self {
        Self {
            held: false,
            pty,
            pid: None,
            shell_idle,
        }
    }
}

fn closing_scope_job(panes: &[ClosingPane]) -> (super::LonePaneJob, Option<u32>) {
    super::close_scope_job(
        panes.iter().map(Some),
        |pane| pane.held,
        |pane| (pane.pty, pane.pid),
        |pane| pane.shell_idle,
    )
}

/// A pane the PTY cannot read (always on Windows; on Unix once its child or
/// PTY is gone) counts as running unless OSC 133 shows its shell idle, the
/// rule the `busy` count uses. A verdict the PTY can give stands, whatever
/// OSC 133 says.
#[test]
fn a_pane_the_pty_cannot_read_falls_back_to_osc_133() {
    use super::LonePaneJob::{Busy, Idle, Unknown};
    assert_eq!(super::close_pane_job(Unknown, || false), Busy);
    assert_eq!(super::close_pane_job(Unknown, || true), Idle);
    for known in [Busy, Idle] {
        let read = std::cell::Cell::new(false);
        let shell_idle = |idle| {
            read.set(true);
            idle
        };
        assert_eq!(super::close_pane_job(known, || shell_idle(known == Busy)), known);
        assert!(!read.get(), "{known:?} must not consult OSC 133");
    }
}

/// The panes of one close are sampled in order until one runs a command.
/// Held panes are not sampled, a pane the PTY cannot read is decided by
/// OSC 133, and a scope with no live pane is `Unknown`.
#[test]
fn a_close_scope_is_busy_when_any_pane_it_takes_runs_a_command() {
    use super::LonePaneJob::{Busy, Idle, Unknown};
    // Plain shells the PTY shows at a prompt: idle without integration.
    let unix_idle = ClosingPane::new(Idle, false);
    let unknown_running = ClosingPane::new(Unknown, false);
    let unknown_idle = ClosingPane::new(Unknown, true);
    let sleeping = ClosingPane {
        pid: Some(42),
        ..ClosingPane::new(Busy, true)
    };
    assert_eq!(closing_scope_job(&[unix_idle, unix_idle]), (Idle, None));
    assert_eq!(closing_scope_job(&[unknown_idle, unix_idle]), (Idle, None));
    assert_eq!(closing_scope_job(&[unix_idle, unknown_running]), (Busy, None));
    assert_eq!(closing_scope_job(&[unix_idle, sleeping]), (Busy, Some(42)));
    let held = ClosingPane {
        held: true,
        ..unknown_running
    };
    assert_eq!(closing_scope_job(&[held, unix_idle]), (Idle, None));
    assert_eq!(closing_scope_job(&[]), (Unknown, None));
    assert_eq!(
        super::close_scope_job(
            [None::<ClosingPane>],
            |_| unreachable!(),
            |_| unreachable!(),
            |_| unreachable!()
        ),
        (Unknown, None)
    );

    let sampled = std::cell::Cell::new(0);
    let result = super::close_scope_job(
        [sleeping, unknown_running, held].into_iter().map(Some),
        |pane| pane.held,
        |pane| {
            sampled.set(sampled.get() + 1);
            (pane.pty, pane.pid)
        },
        |pane| pane.shell_idle,
    );
    assert_eq!(result, (Busy, Some(42)));
    assert_eq!(sampled.get(), 1, "sampling stops at the first busy pane");
}

/// Every close path under the default `busy` policy: the keybind, menu,
/// tab-bar and control closes of a pane, tab, other tabs or window, and the
/// titlebar ✕. None of them closes a pane silently when its PTY cannot be
/// read and OSC 133 does not show it idle, and none asks about panes shown
/// idle.
#[test]
fn the_default_policy_asks_on_every_close_path_when_a_pane_cannot_be_read() {
    use super::LonePaneJob::{Busy, Idle, Unknown};
    let default = kettle_config::Config::default().ask_before_closing;
    // `busy` counts as `tab_close_scope` and `window_close_scope` do.
    let asks = |titlebar: bool, panes: &[ClosingPane]| {
        let scope = panes.len();
        let busy = panes.iter().filter(|p| !p.held && !p.shell_idle).count();
        (!titlebar || super::titlebar_close_consults_policy(default, scope))
            && super::close_needs_prompt(default, scope, busy, || closing_scope_job(panes).0)
    };
    let windows_plain = ClosingPane::new(Unknown, false);
    let windows_integrated = ClosingPane::new(Unknown, true);
    let unix_plain = ClosingPane::new(Idle, false);
    let unix_job = ClosingPane::new(Busy, false);
    for (path, titlebar, scope) in [
        ("close pane", false, 1),
        ("close tab", false, 2),
        ("close other tabs", false, 3),
        ("close window", false, 3),
        ("titlebar, one pane", true, 1),
        ("titlebar, several panes", true, 3),
    ] {
        let only = |pane| vec![pane; scope];
        assert!(asks(titlebar, &only(windows_plain)), "{path}: unreadable, not shown idle");
        assert!(!asks(titlebar, &only(windows_integrated)), "{path}: unreadable, shown idle");
        assert!(!asks(titlebar, &only(unix_plain)), "{path}: idle plain shells");
        assert!(asks(titlebar, &only(unix_job)), "{path}: a running job");
        let mut mixed = only(unix_plain);
        mixed[scope - 1] = windows_plain;
        assert!(asks(titlebar, &mixed), "{path}: one unreadable pane among idle ones");
    }
}

/// Titlebar close collects every pane in scope so `Busy` can inspect all of them.
#[cfg(unix)]
#[test]
fn a_one_pane_windows_titlebar_close_samples_its_pane() {
    let cfg = kettle_config::Config::default();
    let argv = ["/bin/sh".to_string(), "-c".to_string(), "exec cat".to_string()];
    let waker: kettle_core::Waker = std::sync::Arc::new(|| {});
    let mut mux = Mux::new();
    mux.new_tab_with(&cfg, 80, 24, 8, 16, waker.clone(), &argv, None)
        .expect("spawn the pane");
    let only = mux.active_focus().expect("the pane");
    let close = super::ConfirmAction::CloseWindow {
        drop_panes: super::DropPanes::No,
    };
    let mut ws = WindowState::new(1, mux);
    let (scope, _) = super::window_close_scope(&ws);
    assert_eq!(scope, 1);
    assert!(super::titlebar_close_consults_policy(cfg.ask_before_closing, scope));
    assert_eq!(super::lone_pane_in_scope(&ws, scope, &close), Some(only));
    assert_eq!(super::panes_in_close_scope(&ws, &close), vec![only]);

    ws.mux
        .new_tab_with(&cfg, 80, 24, 8, 16, waker, &argv, None)
        .expect("spawn a second pane");
    let (scope, _) = super::window_close_scope(&ws);
    assert_eq!(scope, 2);
    assert!(super::titlebar_close_consults_policy(cfg.ask_before_closing, scope));
    assert!(!super::titlebar_close_consults_policy(
        kettle_config::AskBeforeClosing::BusyOrMultiple,
        scope,
    ));
    assert_eq!(super::lone_pane_in_scope(&ws, scope, &close), None);
    assert_eq!(super::panes_in_close_scope(&ws, &close).len(), 2);
}

#[test]
fn confirm_close_decides_through_the_shared_policy() {
    let src = include_str!("modals.rs");
    let body = src
        .split("pub(super) fn confirm_close(")
        .nth(1)
        .unwrap()
        .split("\n    }\n")
        .next()
        .unwrap();
    assert!(body.contains("panes_in_close_scope(ws, &on_confirm)"));
    assert!(body.contains("close_needs_prompt(self.cfg.ask_before_closing, scope, busy"));
    assert!(body.contains("close_scope_job("));
    assert!(body.contains("sample_lone_pane_job(&pane.term, pane.path_argv(), configured_shell)"));
    assert!(body.contains("|pane| pane.term.shell_idle()"));
    assert!(!body.contains("should_prompt("), "the decision lives in close_needs_prompt");
    assert!(body.contains("close_dialog_body(&self.ui_text, &on_confirm, scope, program.as_deref())"));
    assert!(body.contains("dont_ask_again: Some(false)"));
    let compact = body.split_whitespace().collect::<String>();
    assert!(compact.contains(
        "letprogram=ifscope==1{sample_job().1.and_then(|pid|{busy_program_label(pid,kettle_remote::process_argv,"
    ));
    for logging in ["log::", "tracing::", "eprintln!", "println!", "dbg!"] {
        assert!(!body.contains(logging), "confirm_close must not log: {logging}");
    }
}

/// Only a safe program name reaches the close question: `argv[0]`'s base
/// name up to the first space or `:`, with nothing a program could use to
/// spoof or hide text, at most 32 columns.
#[test]
fn close_program_label_keeps_only_a_safe_program_name() {
    let long = "x".repeat(200);
    let cases = [
        ("puma 6.4.2 (tcp://127.0.0.1:3000) [app]", Some("puma")),
        ("php-fpm: master process (/etc/php/fpm.conf)", Some("php-fpm")),
        ("sshd: alice@pts/0", Some("sshd")),
        ("/Users/me/My Tools/bin/tool", Some("tool")),
        ("/usr/bin/sshd: user@pts/0", Some("sshd")),
        ("/usr/bin/sleep", Some("sleep")),
        ("-zsh", Some("zsh")),
        ("C:\\x\\foo.exe", Some("foo.exe")),
        ("postgres: user db 10.0.0.5(5432) idle", Some("postgres")),
        ("nginx: master process", Some("nginx")),
        ("evil\u{202E}gpj.exe", Some("evil")),
        ("a\nb", Some("a")),
        ("sl\u{200B}eep", Some("sleep")),
    ];
    for (argv0, expected) in cases {
        assert_eq!(
            super::close_program_label(argv0).as_deref(),
            expected,
            "{argv0:?}"
        );
    }
    let ellipsized = super::close_program_label(&long).expect("a long name is kept");
    assert_eq!(crate::text_editor::display_width(&ellipsized), 32);
    assert!(ellipsized.ends_with('…'));
    for empty in ["", "/", "\u{200B}", "-", " :", "\u{202E}"] {
        assert_eq!(super::close_program_label(empty), None, "{empty:?}");
    }
}

/// A program cannot hide or pad its name with characters that draw nothing:
/// every default-ignorable and format character goes, as do the blanks that
/// take width (the Hangul fillers and the blank Braille pattern). U+061C, the
/// Arabic letter mark, ends the name as the other bidirectional marks do.
#[test]
fn close_program_label_drops_every_invisible_character() {
    let cases: [(&str, Option<&str>); 14] = [
        ("evil\u{061C}gpj", Some("evil")),
        ("a\u{3164}b", Some("ab")),
        ("a\u{115F}\u{1160}b", Some("ab")),
        ("a\u{FFA0}b", Some("ab")),
        ("a\u{2800}\u{2800}b", Some("ab")),
        ("a\u{00AD}b", Some("ab")),
        ("a\u{034F}b", Some("ab")),
        ("a\u{180E}b", Some("ab")),
        ("a\u{2064}b", Some("ab")),
        ("a\u{FFF9}b", Some("ab")),
        ("a\u{13430}b", Some("ab")),
        ("a\u{E0041}\u{E0100}b", Some("ab")),
        ("\u{3164}\u{FFA0}\u{2800}", None),
        ("\u{061C}", None),
    ];
    for (argv0, expected) in cases {
        assert_eq!(
            super::close_program_label(argv0).as_deref(),
            expected,
            "{argv0:?}"
        );
    }
}

/// A name is cut to 64 characters before it is fitted to 32 columns, so one
/// base character cannot carry hundreds of combining marks into the dialog.
#[test]
fn close_program_label_caps_combining_marks() {
    let stacked = format!("e{}", "\u{0301}".repeat(500));
    let label = super::close_program_label(&stacked).expect("the base character is visible");
    assert!(label.starts_with('e'), "{label:?}");
    assert!(label.ends_with('…'), "a cut name says so: {label:?}");
    assert!(label.chars().count() <= 65, "{} characters", label.chars().count());
    // A real name is untouched by the cap.
    let name = "x".repeat(30);
    assert_eq!(super::close_program_label(&name).as_deref(), Some(name.as_str()));
}

/// The question never names a shell (an interactive one at its prompt or
/// running integration's command), and never an argument.
#[test]
fn busy_program_label_never_names_a_shell_or_arguments() {
    let etc_shells = "/bin/sh\n/bin/bash\n/bin/zsh\n";
    let label = |argv: Option<&[&str]>| {
        super::busy_program_label(
            42,
            |pid| {
                assert_eq!(pid, 42);
                argv.map(|argv| argv.iter().map(|arg| arg.to_string()).collect())
            },
            etc_shells,
            None,
        )
    };
    assert_eq!(label(Some(&["-zsh"])), None);
    assert_eq!(label(Some(&["/bin/bash"])), None);
    // A script shows as its interpreter: the accepted limitation.
    assert_eq!(label(Some(&["/bin/bash", "./deploy.sh"])).as_deref(), Some("bash"));
    let sleep = label(Some(&["sleep", "600"])).expect("a named job");
    assert_eq!(sleep, "sleep");
    assert!(!sleep.contains("600"));
    assert_eq!(
        label(Some(&["mysql", "-psecret", "--host=db"])).as_deref(),
        Some("mysql")
    );
    assert_eq!(label(None), None, "an unreadable process has no name");
    assert_eq!(label(Some(&[])), None);
}

/// The name comes from the process the busy verdict came from, and only
/// when there is one.
#[test]
fn busy_job_pid_follows_the_busy_verdict() {
    use kettle_core::ForegroundJob;
    use super::LonePaneJob::{Busy, Idle, Unknown};
    assert_eq!(super::busy_job_pid(ForegroundJob::Child, Busy, Some(7)), Some(7));
    assert_eq!(super::busy_job_pid(ForegroundJob::Child, Busy, None), None);
    assert_eq!(super::busy_job_pid(ForegroundJob::Other(9), Busy, Some(7)), Some(9));
    for decided in [Idle, Unknown] {
        for job in [ForegroundJob::Child, ForegroundJob::Other(9), ForegroundJob::Unknown] {
            assert_eq!(super::busy_job_pid(job, decided, Some(7)), None, "{job:?} {decided:?}");
        }
    }
    assert_eq!(super::busy_job_pid(ForegroundJob::Unknown, Busy, Some(7)), None);
}

/// With a program name and one pane the body names it; otherwise it is
/// exactly the general wording it was before names were shown.
#[test]
fn close_dialog_body_names_the_program_or_keeps_todays_text() {
    use super::{ConfirmAction, DropPanes};
    use kettle_i18n::{Language, Text, Translator};
    let actions = [
        ConfirmAction::ClosePane(1),
        ConfirmAction::CloseTabHolding(vec![1]),
        ConfirmAction::CloseWindow {
            drop_panes: DropPanes::Yes,
        },
    ];
    for language in [Language::En, Language::Es] {
        let tr = Translator::new(language);
        for action in &actions {
            let named = super::close_dialog_body(&tr, action, 1, Some("sleep"));
            assert_eq!(named, tr.confirm_close_running("sleep"));
            assert!(named.contains("sleep"), "{language:?}: {named}");
            // Several panes keep the general wording even with a name.
            let consequence = tr.text(Text::ConfirmCloseConsequences);
            for scope in [1, 2, 3] {
                let expected = if matches!(action, ConfirmAction::ClosePane(_)) {
                    consequence.to_string()
                } else if scope == 2 {
                    format!("{} {consequence}", tr.text(Text::ConfirmCloseBothPanes))
                } else {
                    format!("{} {consequence}", tr.confirm_close_scope(scope as u64))
                };
                assert_eq!(super::close_dialog_body(&tr, action, scope, None), expected);
                if scope > 1 {
                    assert_eq!(super::close_dialog_body(&tr, action, scope, Some("sleep")), expected);
                }
            }
        }
    }
    assert_eq!(
        super::close_dialog_body(
            &Translator::new(Language::En),
            &actions[0],
            1,
            Some("sleep")
        ),
        "The program sleep is still running. Closing stops it, and unsaved work may be lost."
    );
}

#[test]
fn the_lone_pane_is_the_one_the_gesture_named() {
    let ws = WindowState::new(1, Mux::new());
    assert_eq!(super::lone_pane_in_scope(&ws, 1, &super::ConfirmAction::ClosePane(7)), Some(7));
    assert_eq!(super::lone_pane_in_scope(&ws, 2, &super::ConfirmAction::ClosePane(7)), None);
    assert_eq!(
        super::lone_pane_in_scope(&ws, 1, &super::ConfirmAction::CloseTabHolding(vec![3])),
        Some(3)
    );
    assert_eq!(
        super::lone_pane_in_scope(&ws, 1, &super::ConfirmAction::CloseTabHolding(vec![3, 4])),
        None
    );
    assert_eq!(
        super::lone_pane_in_scope(
            &ws,
            1,
            &super::ConfirmAction::CloseWindow {
                drop_panes: super::DropPanes::Yes
            }
        ),
        None
    );
}

#[test]
fn a_foreground_group_other_than_the_spawned_one_is_a_job() {
    use kettle_core::ForegroundJob;
    let never = |_: u32| -> bool { unreachable!("the leader is read only for a wrapper") };
    assert_eq!(
        super::classify_lone_pane_job(ForegroundJob::Child, false, || true, never),
        super::LonePaneJob::Idle
    );
    assert_eq!(
        super::classify_lone_pane_job(ForegroundJob::Unknown, false, || unreachable!(), never),
        super::LonePaneJob::Unknown
    );
    // The launch is the shell itself: any other group is a job, even one
    // that is a shell (a nested `bash` the user started).
    assert_eq!(
        super::classify_lone_pane_job(ForegroundJob::Other(42), false, || true, never),
        super::LonePaneJob::Busy
    );
    // A wrapper that did not exec: its shell in its own group is idle...
    assert_eq!(
        super::classify_lone_pane_job(ForegroundJob::Other(42), false, || false, |pid| pid == 42),
        super::LonePaneJob::Idle
    );
    // ...unless OSC 133 says that shell is running a command,
    assert_eq!(
        super::classify_lone_pane_job(ForegroundJob::Other(42), true, || false, never),
        super::LonePaneJob::Busy
    );
    // and a non-shell leader is a job.
    assert_eq!(
        super::classify_lone_pane_job(ForegroundJob::Other(42), false, || false, |_| false),
        super::LonePaneJob::Busy
    );
}

/// The pane's own program owning its terminal is not the prompt unless that
/// program is an interactive shell at its prompt: a pane started as `vim`,
/// `ssh` or a script, or a non-interactive wrapper running its commands in
/// its own group, asks before it closes.
#[test]
fn a_pane_whose_own_program_owns_the_terminal_is_busy_unless_it_is_a_shell() {
    use kettle_core::ForegroundJob;
    let never = |_: u32| -> bool { unreachable!("the leader is read only for another group") };
    // A spawned `vim`: the child's group owns the terminal, and it is no shell.
    assert_eq!(
        super::classify_lone_pane_job(ForegroundJob::Child, false, || false, never),
        super::LonePaneJob::Busy
    );
    // A spawned `zsh` at its prompt, with or without integration.
    assert_eq!(
        super::classify_lone_pane_job(ForegroundJob::Child, false, || true, never),
        super::LonePaneJob::Idle
    );
    // A spawned shell that integration shows running a command of its own
    // (a builtin loop, or a command it runs in its own group).
    assert_eq!(
        super::classify_lone_pane_job(ForegroundJob::Child, true, || true, never),
        super::LonePaneJob::Busy
    );
}

#[test]
fn only_an_interactive_shell_leader_counts_as_the_prompt() {
    let argv = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let shells = "# /etc/shells\n/bin/bash\n/bin/zsh\n/bin/sh\n/opt/local/bin/oil\n";
    for idle in [
        &["-zsh"][..],
        &["/bin/zsh"],
        &["zsh", "-l"],
        &["-bash"],
        &["/opt/local/bin/oil"],
        &["fish"],
        // What a pane spawns for an explicit shell under `login-shell`, and
        // the bare shells the PTY tests use.
        &["/bin/bash", "-l"],
        &["/bin/zsh", "-l"],
        &["/usr/bin/fish", "-l"],
        &["/bin/zsh", "-f"],
        &["/bin/bash", "--noprofile", "--norc"],
    ] {
        assert!(super::argv_is_interactive_shell(&argv(idle), shells, None), "{idle:?}");
    }
    for busy in [
        &["vim", "notes.txt"][..],
        &["sleep", "600"],
        &["/bin/bash", "build.sh"],
        &["sh", "-c", "make"],
        &["-zsh", "-c", "make"],
        &["/opt/local/bin/oil", "script.oil"],
        &["login", "-pfl", "me", "/bin/zsh"],
        &[],
        &["-"],
    ] {
        assert!(!super::argv_is_interactive_shell(&argv(busy), shells, None), "{busy:?}");
    }
    // The configured shell counts even when /etc/shells does not list it.
    assert!(!super::argv_is_interactive_shell(&argv(&["myshell"]), "", None));
    assert!(super::argv_is_interactive_shell(
        &argv(&["myshell"]),
        "",
        Some("/home/me/bin/myshell")
    ));
}

/// The close question is read by people who do not know which terminal they
/// are using, so neither locale may name the product in it, including the
/// one-pane wording a lone busy pane now shows.
#[test]
fn close_dialog_text_never_names_the_product() {
    use kettle_i18n::Text;
    for language in [kettle_i18n::Language::En, kettle_i18n::Language::Es] {
        let tr = kettle_i18n::Translator::new(language);
        let mut lines: Vec<String> = [
            Text::ConfirmTitleCloseWindow,
            Text::ConfirmTitleCloseTab,
            Text::ConfirmTitleClosePane,
            Text::ConfirmButtonCloseWindow,
            Text::ConfirmButtonCloseTab,
            Text::ConfirmButtonClosePane,
            Text::ConfirmButtonCancel,
            Text::ConfirmCloseConsequences,
            Text::ConfirmCloseBothPanes,
        ]
        .into_iter()
        .map(|text| tr.text(text).to_string())
        .collect();
        lines.push(tr.confirm_close_running("sleep"));
        for count in [1, 2, 3] {
            lines.push(tr.confirm_close_scope(count));
        }
        for line in lines {
            assert!(!line.is_empty());
            assert!(
                !line.to_lowercase().contains("kettle"),
                "{language:?}: {line:?}"
            );
        }
    }
}

#[cfg(unix)]
type SpawnedPane = (
    kettle_core::Terminal,
    crossbeam_channel::Receiver<kettle_core::TermEvent>,
);

/// A real PTY running `argv`, or `None` (with a note) where none can open.
/// `HISTFILE` is empty so bash keeps no history: its `exec` builtin rewrites
/// the developer's own `~/.bash_history` before it execs, and on a loaded
/// disk that write can outlast `wait_for_pane`.
#[cfg(unix)]
fn spawn_lone_pane(argv: &[String]) -> Option<SpawnedPane> {
    let (tx, rx) = crossbeam_channel::unbounded();
    match kettle_core::Terminal::new_with_env_and_output(
        argv,
        None,
        0,
        0,
        80,
        24,
        8,
        16,
        false,
        Default::default(),
        None,
        "",
        "",
        &[("HISTFILE".to_string(), String::new())],
        false,
        false,
        tx,
        std::sync::Arc::new(|| {}),
        None,
    ) {
        Ok(terminal) => Some((terminal, rx)),
        Err(error) => {
            eprintln!("skipping lone-pane job test: no PTY ({error})");
            None
        }
    }
}

/// Pump the pane's replies until `done` holds, for at most ten seconds.
#[cfg(unix)]
fn wait_for_pane(
    terminal: &kettle_core::Terminal,
    events: &crossbeam_channel::Receiver<kettle_core::TermEvent>,
    mut done: impl FnMut(&kettle_core::Terminal) -> bool,
) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        while let Ok(event) = events.try_recv() {
            if let kettle_core::TermEvent::PtyWrite(reply) = event {
                terminal.write(reply.as_bytes());
            }
        }
        if done(terminal) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    false
}

/// How many times `needle` appears on the pane's screen.
#[cfg(unix)]
fn pane_shows(terminal: &kettle_core::Terminal, needle: &str) -> usize {
    terminal
        .screen_text(0)
        .map_or(0, |screen| screen.text.matches(needle).count())
}

/// An interactive shell that reads no startup files, so the tests see no
/// prompt or integration from the host's configuration.
#[cfg(unix)]
fn bare_test_shell() -> Vec<String> {
    #[cfg(target_os = "macos")]
    let shell = ["/bin/zsh", "-f"].as_slice();
    #[cfg(not(target_os = "macos"))]
    let shell = ["/bin/bash", "--noprofile", "--norc"].as_slice();
    shell.iter().map(|arg| arg.to_string()).collect()
}

/// Real PTYs: an idle shell is idle, `sleep` started a moment ago is busy,
/// and a wrapper that does not `exec` leaves its interactive shell idle.
#[cfg(unix)]
#[test]
fn a_lone_pane_is_busy_exactly_while_a_job_owns_its_terminal() {
    let shell = bare_test_shell();
    // `; :` keeps sh from exec-ing the shell, so sh stays the pane's child
    // and the interactive shell runs in a process group of its own.
    let wrapper = vec![
        "/bin/sh".to_string(),
        "-c".to_string(),
        format!("{}; :", shell.join(" ")),
    ];
    for (launch, wrapped) in [(shell, false), (wrapper, true)] {
        let Some((terminal, rx)) = spawn_lone_pane(&launch) else {
            return;
        };
        let job = |terminal: &kettle_core::Terminal| super::sample_lone_pane_job(terminal, &launch, None).0;
        // Split the marker so the echo of the typed line cannot match it.
        terminal.write(b"printf 'LONE_PANE''_READY\\n'\r");
        assert!(
            wait_for_pane(&terminal, &rx, |t| pane_shows(t, "LONE_PANE_READY") > 0),
            "{launch:?}"
        );
        assert!(
            wait_for_pane(&terminal, &rx, |t| job(t) == super::LonePaneJob::Idle),
            "{launch:?}: an idle shell must not count as busy"
        );
        // The wrapped shell is idle through the fallback, not because it is
        // the child: its group really is a different one.
        assert_eq!(
            matches!(terminal.foreground_job(), kettle_core::ForegroundJob::Other(_)),
            wrapped,
            "{launch:?}"
        );
        assert_eq!(
            super::sample_lone_pane_job(&terminal, &launch, None),
            (super::LonePaneJob::Idle, None),
            "{launch:?}: an idle prompt names nothing"
        );
        terminal.write(b"sleep 30\r");
        assert!(
            wait_for_pane(&terminal, &rx, |t| job(t) == super::LonePaneJob::Busy),
            "{launch:?}: a running sleep must count as busy"
        );
        // The job's group can own the terminal a moment before its leader
        // has exec'd `sleep`, while it is still a copy of the shell, which is
        // never named; wait for the exec.
        let named = |t: &kettle_core::Terminal| {
            let (decided, pid) = super::sample_lone_pane_job(t, &launch, None);
            assert_eq!(decided, super::LonePaneJob::Busy, "{launch:?}");
            let pid = pid.expect("a busy pane names the job's process");
            super::busy_program_label(
                pid,
                kettle_remote::process_argv,
                &super::read_etc_shells(),
                None,
            )
        };
        assert!(
            wait_for_pane(&terminal, &rx, |t| named(t).as_deref() == Some("sleep")),
            "{launch:?}: the busy job is named sleep"
        );
        // Interrupt the job and leave the shell, so nothing outlives the test.
        terminal.write(b"\x03");
        assert!(
            wait_for_pane(&terminal, &rx, |t| job(t) == super::LonePaneJob::Idle),
            "{launch:?}: the shell is idle again once the job ends"
        );
        terminal.write(b"exit\r");
    }
}

/// Real PTYs: a pane whose own program owns the terminal asks before it
/// closes, whether that program was spawned directly, run by a
/// non-interactive wrapper in the wrapper's own group, or `exec`ed by the
/// shell; a wrapper that `exec`s an interactive shell is that shell, idle at
/// its prompt.
#[cfg(unix)]
#[test]
fn a_lone_pane_running_its_own_program_is_busy() {
    let job = |terminal: &kettle_core::Terminal, launch: &[String]| {
        super::sample_lone_pane_job(terminal, launch, None).0
    };
    let owned = |argv: &[&str]| argv.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
    let cat_label = |terminal: &kettle_core::Terminal, launch: &[String]| {
        let (decided, pid) = super::sample_lone_pane_job(terminal, launch, None);
        assert_eq!(decided, super::LonePaneJob::Busy, "{launch:?}");
        super::busy_program_label(
            pid.expect("the busy child's pid"),
            kettle_remote::process_argv,
            &super::read_etc_shells(),
            None,
        )
    };
    // The program is the child, or runs in the child's group: the foreground
    // group is the child's, as it is for a shell at its prompt.
    for launch in [owned(&["/bin/cat"]), owned(&["/bin/sh", "-c", "/bin/cat; :"])] {
        let Some((terminal, rx)) = spawn_lone_pane(&launch) else {
            return;
        };
        // The tty echoes the line and cat writes it back: two copies mean
        // cat is reading the terminal.
        terminal.write(b"LONE_CAT\r");
        assert!(
            wait_for_pane(&terminal, &rx, |t| pane_shows(t, "LONE_CAT") >= 2),
            "{launch:?}"
        );
        assert_eq!(terminal.foreground_job(), kettle_core::ForegroundJob::Child, "{launch:?}");
        assert_eq!(job(&terminal, &launch), super::LonePaneJob::Busy, "{launch:?}");
        if launch.len() == 1 {
            assert_eq!(cat_label(&terminal, &launch).as_deref(), Some("cat"));
        }
        terminal.write(b"\x03");
    }

    // `exec` into a shell: the child is now that shell, idle at its prompt,
    // though the launch argv names `sh -c`.
    let shell = bare_test_shell();
    let exec_shell = vec![
        "/bin/sh".to_string(),
        "-c".to_string(),
        format!("exec {}", shell.join(" ")),
    ];
    for launch in [shell, exec_shell] {
        let Some((terminal, rx)) = spawn_lone_pane(&launch) else {
            return;
        };
        terminal.write(b"printf 'LONE_EXEC''_READY\\n'\r");
        assert!(
            wait_for_pane(&terminal, &rx, |t| pane_shows(t, "LONE_EXEC_READY") > 0),
            "{launch:?}"
        );
        assert!(
            wait_for_pane(&terminal, &rx, |t| job(t, &launch) == super::LonePaneJob::Idle),
            "{launch:?}: an interactive shell at its prompt is idle"
        );
        assert_eq!(terminal.foreground_job(), kettle_core::ForegroundJob::Child, "{launch:?}");
        // The shell replaces itself with cat: same process, same group, but
        // no longer a shell.
        terminal.write(b"exec /bin/cat\r");
        assert!(
            wait_for_pane(&terminal, &rx, |t| job(t, &launch) == super::LonePaneJob::Busy),
            "{launch:?}: a shell that became cat is busy"
        );
        // And it really is cat that reads the terminal now.
        terminal.write(b"LONE_CAT\r");
        assert!(
            wait_for_pane(&terminal, &rx, |t| pane_shows(t, "LONE_CAT") >= 2),
            "{launch:?}"
        );
        assert_eq!(terminal.foreground_job(), kettle_core::ForegroundJob::Child, "{launch:?}");
        assert_eq!(job(&terminal, &launch), super::LonePaneJob::Busy, "{launch:?}");
        // The shell that became cat is named as cat.
        assert_eq!(cat_label(&terminal, &launch).as_deref(), Some("cat"), "{launch:?}");
        terminal.write(b"\x03");
    }
}

#[test]
fn a_modal_field_says_why_clipboard_text_did_not_come() {
    use super::modals::field_paste;
    use kettle_i18n::Text;
    assert_eq!(field_paste(Ok("name".into())), Ok(Some("name".into())));
    assert_eq!(field_paste(Ok(String::new())), Ok(None));
    assert_eq!(field_paste(Err(arboard::Error::ContentNotAvailable)), Ok(None));
    // Text over the largest paste is refused unread: the field gets
    // nothing, and the user is told, as a terminal paste tells them.
    assert_eq!(
        field_paste(Err(arboard::Error::LimitExceeded)),
        Err(Text::NotifyBodyClipboardLimitExceeded)
    );
    assert_eq!(
        field_paste(Err(arboard::Error::Timeout)),
        Err(Text::NotifyBodyClipboardTimeout)
    );
}

/// A key refused during chord capture (one without a modifier) is
/// reported in the Settings row itself, which assistive technology reads
/// as the row's value, and not only by a desktop notification, which
/// notifications off, Do Not Disturb or an unbundled macOS binary hide.
#[test]
fn a_refused_capture_key_is_reported_in_the_settings_row() {
    let src = production_source();
    let flat: String = src.split_whitespace().collect();
    assert!(flat.contains(
        "if!keybind_chord_is_safe(mods,kk){self.refuse_settings_chord(ws);return;}"
    ));
    assert!(flat.contains(
        "HotkeyCapture::Refused=>{self.refuse_settings_chord(ws);return;}"
    ));
    let refuse = src
        .split("fn refuse_settings_chord(&mut self, ws: &mut WindowState) {")
        .nth(1)
        .and_then(|body| body.split("\n    }\n").next())
        .expect("refuse_settings_chord");
    let refuse: String = refuse.split_whitespace().collect();
    assert!(refuse.contains("nav.capture_refused=true;"));
    assert!(
        refuse.contains("if!ws.window_focused{fire_notify("),
        "only a window out of sight needs the notification"
    );
    assert!(flat.contains(
        "tr.text(ifnav.capture_refused{kettle_i18n::Text::SettingsCaptureNeedsModifier}else{kettle_i18n::Text::SettingsPressChord})"
    ));
    assert!(flat.contains("n.capturing=true;n.capture_refused=false;"));
    for (language, text) in [
        (kettle_i18n::Language::En, "Add a modifier, Esc to cancel"),
        (kettle_i18n::Language::Es, "Agregar modificador; Esc para cancelar"),
    ] {
        assert_eq!(
            kettle_i18n::Translator::new(language)
                .text(kettle_i18n::Text::SettingsCaptureNeedsModifier),
            text
        );
    }
}

/// Reset takes the row's keys out of the config file, instead of writing
/// the default the running build has (`theme-mode = auto`, `font-size =
/// 13`), which pinned the row and added a line each time. Where another line
/// still decides the value it adds the default in the same atomic edit, and
/// it reloads only after that edit is saved: two edits could leave the first
/// saved and the second not, with a value neither the start nor the default.
#[test]
fn settings_reset_is_one_edit_then_a_reload() {
    let src = production_source();
    let reset = kettle_test_support::method_body(&src, "settings_reset");
    assert!(
        reset.find("holds_default(").unwrap() < reset.find("background_edit.cancel_all()").unwrap(),
        "an inactive Reset must leave another window's chooser alone"
    );
    let flat: String = reset.split_whitespace().collect();
    assert!(
        flat.contains(
            "matchself.reset_pref(&crate::settings::reset_keys(field),&fallback,|cfg|{crate::settings::holds_default(cfg,field)}){Ok(ResetSaved::Unchanged)=>{}"
        ),
        "{flat}"
    );
    // A file in place whose directory did not sync is saved: it reloads,
    // with a warning, rather than failing as a write that never happened.
    assert!(
        flat.contains(
            "Ok(saved)=>{self.reload_config(ws);ifsaved==ResetSaved::NotDurable{fire_notify(self.ui_text.text(kettle_i18n::Text::NotifyTitleSettingNotDurable),self.ui_text.text(kettle_i18n::Text::NotifyBodySettingNotDurable),);}}Err(())=>fire_notify("
        ),
        "{flat}"
    );
    assert_eq!(flat.matches("settings_store(").count(), 0);
    assert_eq!(flat.matches("reload_config(").count(), 1);
    let reset_pref: String = kettle_test_support::method_body(&src, "reset_pref")
        .split_whitespace()
        .collect();
    assert!(reset_pref.contains("Ok(Some(saved))=>{"));
    assert!(reset_pref.contains("Some(error)=>{"));
    assert!(reset_pref.contains("ResetSaved::NotDurable"));
    for (language, title) in [
        (kettle_i18n::Language::En, "kettle: setting may not be kept"),
        (kettle_i18n::Language::Es, "kettle: puede que el ajuste no se conserve"),
    ] {
        assert_eq!(
            kettle_i18n::Translator::new(language)
                .text(kettle_i18n::Text::NotifyTitleSettingNotDurable),
            title
        );
    }
}

/// The pointer's hover shows in Settings only where a click acts: not
/// while a chord capture or an inline edit holds the input, nor under a
/// confirmation, a menu or the theme picker.
#[test]
fn settings_hover_shows_only_where_a_click_acts() {
    use super::{ConfirmAction, ConfirmButton, ConfirmDialogState, settings_hover_shows};
    let mut ws = WindowState::new(0, Mux::new());
    assert!(!settings_hover_shows(&ws), "no Settings, no hover");
    ws.settings_nav = Some(crate::settings::SettingsNav::default());
    assert!(settings_hover_shows(&ws));
    ws.settings_nav.as_mut().unwrap().capturing = true;
    assert!(!settings_hover_shows(&ws), "a capture swallows clicks");
    ws.settings_nav.as_mut().unwrap().capturing = false;
    ws.settings_text_edit = super::begin_settings_text_edit("background-image", "");
    assert!(!settings_hover_shows(&ws), "an inline edit swallows clicks");
    ws.settings_text_edit = None;
    ws.confirm_dialog = Some(ConfirmDialogState {
        heading: String::new(),
        body: String::new(),
        buttons: vec![ConfirmButton::Cancel],
        focus_idx: 0,
        on_confirm: ConfirmAction::ClosePane(1),
        scroll: 0,
        armed_press: None,
        space_pressed: None,
        paste: None,
        dont_ask_again: None,
    });
    assert!(!settings_hover_shows(&ws), "a dialog covers the panel");
    ws.confirm_dialog = None;
    assert!(settings_hover_shows(&ws));
}

/// Settings paints hover from the window's own pointer, works it out
/// afresh for every frame (rows move under a still pointer as the keyboard
/// scrolls), and repaints a move only when its target differs from the one
/// the window shows. A move compared with a cache only moves set missed a
/// hover a keyboard redraw had painted, which then stayed lit; and a frame
/// that a gate held back or that did not present must not count as shown.
/// Leaving the window clears the pointer, and the hover with it. Hover never
/// moves the keyboard focus.
#[test]
fn settings_hover_follows_the_pointer_and_leaves_the_focus_alone() {
    let src = production_source();
    let flat: String = src.split_whitespace().collect();
    for needle in [
        "letsettings_overlay=self.settings_overlay_projection(ws).map(|mutset|{set.hover=self.settings_hover(ws,&set);set});",
        "self.update_search_hover(ws);letsettings_hover=self.track_settings_hover(ws);",
        "ws.native_pointer=None;ws.card_hover=None;",
        "letpointer=ws.native_pointer.filter(|_|settings_hover_shows(ws))?;",
        "ws.settings_hover=overlay.settings.as_ref().filter(|_|!overlay.motion.settings.closing).and_then(|set|set.hover);",
        "ifhover!=ws.settings_hover{ws.reuse_pane_snapshots_once=true;ifletSome(window)=&ws.window{window.request_redraw();}}",
    ] {
        assert!(flat.contains(needle), "missing: {needle}");
    }
    let shown = flat
        .find("ifpresented{ws.settings_hover=overlay.settings.as_ref().filter(|_|!overlay.motion.settings.closing).and_then(|set|set.hover);}")
        .expect("only a presented frame records the hover");
    let presented = flat
        .find("letpresented=matches!(&frame_result,Ok(FrameOutcome::Presented));")
        .unwrap();
    assert!(presented < shown);
    assert_eq!(
        flat.matches("ws.settings_hover=").count(),
        1,
        "nothing else records a hover as shown"
    );
    for name in ["track_settings_hover", "settings_hover"] {
        let body = kettle_test_support::method_body(&src, name);
        assert!(
            !body.contains("settings_nav"),
            "{name} must not touch the keyboard focus"
        );
        assert!(
            !body.contains("ws.settings_hover ="),
            "only painting records the painted hover"
        );
    }
}

/// Settings measures page steps with the same layout it paints and
/// hit-tests with, using the first page for half-page moves.
#[test]
fn settings_page_keys_take_the_rows_in_view_from_the_layout() {
    let src = production_source();
    let body: String = kettle_test_support::method_body(&src, "settings_search_key")
        .split_whitespace()
        .collect();
    assert!(body.contains(concat!(
        "letvisible_rows=self.settings_overlay_projection(ws).map_or(0,|mutset|{",
        "crate::settings::prepare_paging_overlay(&mutset,movement);",
        "self.settings_layout_for(ws,&set).rows.len()});"
    )));
    assert!(body.contains("nav.visible_rows=visible_rows;"));
}

    #[test]
    fn keybind_unbind_persists_before_live_mutation_and_syncs_menu() {
    use kettle_config::{Action, Key, Mods, Trigger};

    let mut cfg = kettle_config::Config::default();
    let tr = kettle_i18n::Translator::default();
    let trig = Trigger::new(Mods::CTRL | Mods::SHIFT, Key::Char('c'));
    cfg.keybinds.insert(trig, Action::Copy);
    let before = cfg.keybinds.clone();

    // Failing persistence (no resolved path) leaves live bindings unchanged.
    assert!(!super::apply_keybind_unbind_with(
        &mut cfg,
        None,
        &tr,
        Action::Copy
    ));
    assert_eq!(cfg.keybinds, before);

    // Valid persistence writes `unbind`, updates live bindings, and marks declared.
    let dir = kettle_test_support::private_tempdir("kettle-unbind-live-");
    let path = dir.path().join("config");
    std::fs::write(&path, "").unwrap();
    assert!(super::apply_keybind_unbind_with(
        &mut cfg,
        Some(&path),
        &tr,
        Action::Copy
    ));
    assert!(cfg.keybinds.values().all(|v| *v != Action::Copy));
    assert!(cfg.keybinds_declared.contains(&trig));
    let disk = std::fs::read_to_string(&path).unwrap();
    assert!(disk.contains("unbind"), "{disk}");

    // Both live rebind and unbind handlers refresh the macOS menu bar after commit.
    let src = production_source();
    for fn_name in ["fn apply_keybind_rebind(", "fn apply_keybind_unbind("] {
        let body = src
            .split(fn_name)
            .nth(1)
            .and_then(|rest| rest.split("\n    }\n").next())
            .expect(fn_name);
        assert!(
            body.contains("self.sync_macos_menu(None)"),
            "{fn_name} must refresh macOS menus"
        );
    }
}

#[test]
fn keybind_reset_with_conflicting_default_opens_confirm_dialog() {
    use super::ConfirmAction;
    use kettle_config::Action;

    let mut cfg = kettle_config::Config::default();
    let tr = kettle_i18n::Translator::default();
    let toggle_zoom_default = kettle_config::keybinds::defaults()
        .into_iter()
        .find_map(|(trig, act)| (act == Action::ToggleZoom).then_some(trig))
        .expect("default ToggleZoom binding");

    // Moving ToggleZoom off its default without assigning it elsewhere resets directly.
    cfg.keybinds.retain(|_, v| *v != Action::ToggleZoom);
    assert!(super::keybind_reset_conflict_dialog(&cfg.keybinds, &tr, "toggle_zoom").is_none());

    // Giving ToggleZoom's default trigger to Copy raises ResetKeybind confirmation.
    cfg.keybinds.insert(toggle_zoom_default, Action::Copy);
    let dialog = super::keybind_reset_conflict_dialog(&cfg.keybinds, &tr, "toggle_zoom")
        .expect("conflicting default must prompt before stealing chord");
    assert_eq!(dialog.focus_idx, 0);
    assert!(matches!(
        dialog.on_confirm,
        ConfirmAction::ResetKeybind {
            action_name: "toggle_zoom"
        }
    ));

    // Confirm dispatch executes perform_reset_keybind.
    let src = production_source();
    let dispatch = kettle_test_support::method_body(&src, "dispatch_confirm_action_arms");
    assert!(dispatch.contains("ConfirmAction::ResetKeybind { action_name }"));
    assert!(dispatch.contains("self.perform_reset_keybind(ws, action_name)"));
}

#[test]
fn apply_keybind_rebind_outcome_applies_on_not_durable_and_skips_failed() {
    use super::{
        KeybindSaveOutcome, apply_keybind_rebind_outcome, persist_keybind_rebind_outcome,
    };
    use kettle_config::{Action, Key, Mods, Trigger};

    let mut cfg = kettle_config::Config::default();
    let tr = kettle_i18n::Translator::default();
    let trig = Trigger::new(Mods::CTRL | Mods::SHIFT, Key::Char('y'));
    let before = cfg.keybinds.clone();
    let before_declared = cfg.keybinds_declared.clone();

    assert!(!apply_keybind_rebind_outcome(
        &mut cfg,
        &tr,
        KeybindSaveOutcome::Failed,
        trig,
        Action::Copy,
    ));
    assert_eq!(cfg.keybinds, before);
    assert_eq!(cfg.keybinds_declared, before_declared);

    assert!(apply_keybind_rebind_outcome(
        &mut cfg,
        &tr,
        KeybindSaveOutcome::NotDurable,
        trig,
        Action::Copy,
    ));
    assert_eq!(cfg.keybinds.get(&trig), Some(&Action::Copy));
    assert!(cfg.keybinds_declared.contains(&trig));

    let dir = kettle_test_support::private_tempdir("kettle-rebind-cap-");
    let path = dir.path().join("config");
    let mut original = String::from("keybind = Ctrl+Alt+R=new_tab\n#");
    original.push_str(&"x".repeat(1024 * 1024 - original.len() - 1));
    original.push('\n');
    std::fs::write(&path, &original).unwrap();
    assert_eq!(
        persist_keybind_rebind_outcome(Some(&path), &[], "Ctrl+Alt+Y", "new_tab"),
        KeybindSaveOutcome::Failed
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
}

#[test]
fn keybind_reset_conflict_dialog_surfaces_every_conflicting_chord_and_action() {
    use kettle_config::Action;
    use kettle_i18n::{Language, Translator};

    let mut cfg = kettle_config::Config::default();
    let mut defaults: Vec<_> = kettle_config::keybinds::defaults()
        .into_iter()
        .filter(|(_, act)| *act == Action::IncreaseFontSize)
        .map(|(trig, _)| trig)
        .collect();
    defaults.sort_by_key(|trig| trig.label());
    assert!(
        defaults.len() >= 2,
        "IncreaseFontSize must have multiple defaults"
    );
    cfg.keybinds.insert(defaults[0], Action::Copy);
    cfg.keybinds.insert(defaults[1], Action::Paste);

    for lang in [Language::En, Language::Es] {
        let tr = Translator::new(lang);
        let dialog =
            super::keybind_reset_conflict_dialog(&cfg.keybinds, &tr, "increase_font_size")
                .expect("multiple conflicts must open confirm dialog");
        assert!(dialog.heading.contains(&defaults[0].label()));
        assert!(dialog.heading.contains(&defaults[1].label()));
        assert!(dialog.body.contains(&defaults[0].label()));
        assert!(dialog.body.contains(&defaults[1].label()));
        let copy = crate::settings::confirmation_action_label(&Action::Copy, &tr);
        let paste = crate::settings::confirmation_action_label(&Action::Paste, &tr);
        let target = crate::settings::confirmation_action_label(&Action::IncreaseFontSize, &tr);
        assert!(dialog.body.contains(&copy), "missing {copy:?} in {}", dialog.body);
        assert!(dialog.body.contains(&paste), "missing {paste:?} in {}", dialog.body);
        assert!(dialog.body.contains(&target), "missing {target:?} in {}", dialog.body);
    }
}

#[test]
fn keybind_mutations_reconcile_settings_nav_and_block_hidden_rows() {
    use kettle_config::{Action, Key, Mods, Trigger};

    let mut cfg = kettle_config::Config::default();
    let tr = kettle_i18n::Translator::default();
    let cats = crate::settings::categories(&[], &[]);
    let split_act = Action::from_name("split_right").unwrap();
    let close_act = Action::from_name("close_pane").unwrap();
    let split_trig = Trigger::new(Mods::CTRL | Mods::ALT, Key::Char('r'));
    let close_trig = Trigger::new(Mods::CTRL | Mods::ALT, Key::Char('w'));
    cfg.keybinds.retain(|_, act| *act != split_act && *act != close_act);
    cfg.keybinds.insert(split_trig, split_act.clone());
    cfg.keybinds.insert(close_trig, close_act);

    let (sr_cat, sr_fld) = cats
        .iter()
        .enumerate()
        .find_map(|(ci, cat)| {
            cat.fields
                .iter()
                .position(|f| f.key == "split_right")
                .map(|fi| (ci, fi))
        })
        .expect("split_right field");

    let prefix = format!("{}+", split_trig.label().rsplit_once('+').unwrap().0);
    let mut nav = crate::settings::SettingsNav {
        query: prefix.into(),
        category: sr_cat,
        field: sr_fld,
        ..Default::default()
    };
    nav.reconcile(&cats, &cfg, &tr);
    let before = nav.visible_fields_for(&cats, &cfg, &tr);
    assert!(before.contains(&(sr_cat, sr_fld)));
    assert!(before.len() >= 2);
    nav.category = sr_cat;
    nav.field = sr_fld;

    cfg.keybinds.retain(|_, act| *act != split_act);
    nav.reconcile(&cats, &cfg, &tr);
    let after = nav.visible_fields_for(&cats, &cfg, &tr);
    assert!(!after.contains(&(sr_cat, sr_fld)));
    assert_eq!((nav.category, nav.field), after[0]);

    let src = production_source();
    let settings_key = kettle_test_support::method_body(&src, "settings_key");
    assert_eq!(
        settings_key.matches("self.reconcile_settings_nav(ws)").count(),
        2,
        "both unbind and direct rebind must reconcile SettingsNav"
    );
    assert!(settings_key.contains("Some(RowCommand::Value(value)) if row_visible"));
    assert!(settings_key.contains("Some(RowCommand::Reset) if row_visible"));

    let dispatch = kettle_test_support::method_body(&src, "dispatch_confirm_action_arms");
    assert!(dispatch.contains("self.reconcile_settings_nav(ws)"));

    let reset_selected = finding_body(&src, "settings_reset_selected");
    assert!(reset_selected.contains("visible_fields_for"));

    let reload = kettle_test_support::method_body(&src, "apply_reloaded_config");
    assert!(reload.contains("nav.reconcile("));
}

#[test]
fn settings_nav_reconcile_cancels_capture_when_focus_moves_or_hides() {
    use kettle_config::{Action, Key, Mods, Trigger};

    let mut cfg = kettle_config::Config::default();
    let tr = kettle_i18n::Translator::default();
    let cats = crate::settings::categories(&[], &[]);
    let find_field = |key: &str| {
        cats.iter()
            .enumerate()
            .find_map(|(ci, cat)| {
                cat.fields
                    .iter()
                    .position(|f| f.key == key)
                    .map(|fi| (ci, fi))
            })
            .unwrap()
    };
    let (sr_cat, sr_fld) = find_field("split_right");
    let (cp_cat, cp_fld) = find_field("close_pane");

    let split_act = Action::from_name("split_right").unwrap();
    let close_act = Action::from_name("close_pane").unwrap();
    let split_trig = Trigger::new(Mods::CTRL | Mods::ALT, Key::Char('r'));
    let close_trig = Trigger::new(Mods::CTRL | Mods::ALT, Key::Char('w'));
    let prefix = format!("{}+", split_trig.label().rsplit_once('+').unwrap().0);
    let close_only_query = close_trig.label();
    cfg.keybinds
        .retain(|_, act| *act != split_act && *act != close_act);
    cfg.keybinds.insert(split_trig, split_act.clone());
    cfg.keybinds.insert(close_trig, close_act.clone());

    // Sibling capture on split_right stays active on no-op reconcile, then cancels
    // if unbinding split_right shifts focus to close_pane.
    let mut nav = crate::settings::SettingsNav {
        query: prefix.into(),
        category: sr_cat,
        field: sr_fld,
        capturing: true,
        capture_refused: true,
        ..Default::default()
    };
    nav.reconcile(&cats, &cfg, &tr);
    assert_eq!((nav.category, nav.field), (sr_cat, sr_fld));
    assert!(nav.capturing);
    assert!(nav.capture_refused);

    cfg.keybinds.retain(|_, act| *act != split_act);
    nav.reconcile(&cats, &cfg, &tr);
    assert_eq!((nav.category, nav.field), (cp_cat, cp_fld));
    assert!(!nav.capturing);
    assert!(!nav.capture_refused);

    // Capturing the only remaining search match also cancels when that match disappears.
    let mut only_nav = crate::settings::SettingsNav {
        query: close_only_query.into(),
        category: cp_cat,
        field: cp_fld,
        capturing: true,
        capture_refused: true,
        ..Default::default()
    };
    only_nav.reconcile(&cats, &cfg, &tr);
    assert_eq!(
        only_nav.visible_fields_for(&cats, &cfg, &tr),
        vec![(cp_cat, cp_fld)]
    );
    assert!(only_nav.capturing);

    cfg.keybinds.retain(|_, act| *act != close_act);
    only_nav.reconcile(&cats, &cfg, &tr);
    assert!(only_nav.visible_fields_for(&cats, &cfg, &tr).is_empty());
    assert!(!only_nav.capturing);
    assert!(!only_nav.capture_refused);
}

#[test]
fn confirm_dialog_and_context_menu_cancel_ime_preedit_and_claim_ime_owner() {
    use super::ime::{current_ime_owner, update_ime_preedit};
    use super::modals::cancel_active_ime_composition;
    use super::{ConfirmAction, ConfirmButton, ConfirmDialogState};

    let src = production_source();
    for fn_name in ["install_confirm_dialog", "show_context_menu"] {
        let body = finding_body(&src, fn_name);
        assert!(
            body.contains("cancel_active_ime_composition(ws);"),
            "{fn_name} must cancel active IME preedit before claiming input"
        );
    }

    let mut ws = WindowState::new(1, Mux::new());
    ws.search.open = true;
    assert_eq!(
        current_ime_owner(&ws),
        crate::window_state::ImePreeditOwner::Search
    );
    assert!(update_ime_preedit(&mut ws, "nihao".into(), Some((5, 5))));
    assert!(ws.ime_preedit.is_some());

    // Opening a confirmation dialog cancels active IME preedit and outranks Search.
    cancel_active_ime_composition(&mut ws);
    ws.confirm_dialog = Some(ConfirmDialogState {
        heading: "Confirm".into(),
        body: String::new(),
        buttons: vec![ConfirmButton::Cancel],
        focus_idx: 0,
        on_confirm: ConfirmAction::ClosePane(1),
        scroll: 0,
        armed_press: None,
        space_pressed: None,
        paste: None,
        dont_ask_again: None,
    });
    assert!(ws.ime_preedit.is_none());
    assert_eq!(
        current_ime_owner(&ws),
        crate::window_state::ImePreeditOwner::Other
    );

    // Same for context_menu stacked over open Search.
    ws.confirm_dialog = None;
    assert!(update_ime_preedit(&mut ws, "ka".into(), None));
    cancel_active_ime_composition(&mut ws);
    ws.context_menu = Some(super::ContextMenuState {
        origin: super::MenuOrigin::Other,
        anchor: (0.0, 0.0),
        anchor_scale: 1.0,
        items: Vec::new(),
        highlight: 0,
        drill_stack: Vec::new(),
        scroll_offset: 0,
        typeahead_buf: String::new(),
        typeahead_until: None,
    });
    assert!(ws.ime_preedit.is_none());
    assert_eq!(
        current_ime_owner(&ws),
        crate::window_state::ImePreeditOwner::Other
    );
}

#[test]
fn dont_ask_again_checkbox_hits_toggles_and_only_persists_on_confirm() {
    let tr = kettle_i18n::Translator::new(kettle_i18n::Language::En);
    let make_dialog = |checked: bool| super::ConfirmDialogState {
        heading: "Close this tab?".into(),
        body: "The program vim is still running.".into(),
        buttons: vec![
            super::ConfirmButton::Cancel,
            super::ConfirmButton::Confirm {
                label: "Close tab".into(),
                destructive: true,
            },
        ],
        focus_idx: 0,
        on_confirm: super::ConfirmAction::CloseTabHolding(vec![1]),
        scroll: 0,
        armed_press: None,
        space_pressed: None,
        paste: None,
        dont_ask_again: Some(checked),
    };
    let mut ws = WindowState::new(1, Mux::new());
    ws.confirm_dialog = Some(make_dialog(false));

    let dialog_state = ws.confirm_dialog.as_ref().unwrap();
    assert_eq!(dialog_state.stop_count(), 3);
    assert_eq!(dialog_state.checkbox_stop(), Some(2));
    let overlay_view = super::confirm_dialog_overlay(dialog_state, &tr);
    let layout = kettle_render::ConfirmDialogLayout::new(
        (1280.0, 800.0),
        (8.0, 16.0),
        1.0,
        &overlay_view,
    );
    let (cx, cy, cw, ch) = layout.checkbox.expect("checkbox geometry");
    assert_eq!(
        super::confirm_dialog_button_hit(&layout, cx + cw * 0.5, cy + ch * 0.5),
        Some(2)
    );

    assert!(super::toggle_confirm_checkbox(&mut ws, 2));
    assert_eq!(ws.confirm_dialog.as_ref().unwrap().dont_ask_again, Some(true));
    assert!(super::toggle_confirm_checkbox(&mut ws, 2));
    assert_eq!(ws.confirm_dialog.as_ref().unwrap().dont_ask_again, Some(false));
    assert!(super::toggle_confirm_checkbox(&mut ws, 2));

    let mut cancel_ws = WindowState::new(1, Mux::new());
    cancel_ws.confirm_dialog = Some(make_dialog(true));
    assert!(super::answer_confirm_stop(&mut cancel_ws, 0).is_none());
    assert!(cancel_ws.confirm_dialog.is_none());

    let Some(super::ConfirmFollowUp::Dispatch(action)) = super::answer_confirm_stop(&mut ws, 1)
    else {
        panic!("expected close action dispatch");
    };
    assert!(super::should_persist_never_on_confirm(&action, true));
    assert!(!super::should_persist_never_on_confirm(&action, false));
}

/// The keyboard reaches "Don't ask again": it sits above the buttons, so it
/// comes before them in focus order, and Enter or Space on it toggles the box
/// instead of answering the dialog.
#[test]
fn dont_ask_again_checkbox_is_a_keyboard_stop_that_toggles() {
    use super::{ConfirmKey as K, ConfirmKeyResult as R, ConfirmStops, confirm_stop_keypress};
    const CHECK: usize = 2;
    let stops = |link, stacked| ConfirmStops {
        buttons: 2,
        link,
        checkbox: true,
        stacked,
    };
    for stacked in [false, true] {
        let press = |focus, key| confirm_stop_keypress(focus, stops(false, stacked), key);
        let mut focus = 0;
        let mut order = Vec::new();
        for _ in 0..3 {
            let R::Move(next) = press(focus, K::Tab) else {
                panic!("Tab moves")
            };
            order.push(next);
            focus = next;
        }
        assert_eq!(order, [1, CHECK, 0], "stacked {stacked}");
        assert_eq!(press(0, K::ShiftTab), R::Move(CHECK));
        assert_eq!(press(CHECK, K::ShiftTab), R::Move(1));
        assert_eq!(press(0, K::Left), R::Move(CHECK));
        assert_eq!(press(CHECK, K::Left), R::Ignore);
        assert_eq!(press(CHECK, K::Right), R::Move(0));
        assert_eq!(press(1, K::Right), R::Ignore);
        assert_eq!(press(CHECK, K::Enter), R::Activate(CHECK));
        assert_eq!(press(CHECK, K::Escape), R::Cancel);
        assert_eq!(press(CHECK, K::Down), R::Move(0));
        assert_eq!(press(CHECK, K::Up), R::Ignore);
    }
    // A row under the checkbox: Up reaches it from either button.
    let row = |focus, key| confirm_stop_keypress(focus, stops(false, false), key);
    for button in 0..2 {
        assert_eq!(row(button, K::Up), R::Move(CHECK));
        assert_eq!(row(button, K::Down), R::Ignore);
    }
    // A link above the checkbox: the link, the checkbox, then the buttons.
    let (link, check) = (2, 3);
    for stacked in [false, true] {
        let press = |focus, key| confirm_stop_keypress(focus, stops(true, stacked), key);
        assert_eq!(press(1, K::Tab), R::Move(link));
        assert_eq!(press(link, K::Tab), R::Move(check));
        assert_eq!(press(check, K::Tab), R::Move(0));
        assert_eq!(press(0, K::ShiftTab), R::Move(check));
        assert_eq!(press(link, K::Down), R::Move(check));
        assert_eq!(press(check, K::Up), R::Move(link));
        assert_eq!(press(check, K::Down), R::Move(0));
        assert_eq!(press(check, K::Enter), R::Activate(check));
        assert_eq!(press(link, K::Enter), R::Activate(link));
    }
    assert_eq!(
        confirm_stop_keypress(1, stops(true, false), K::Up),
        R::Move(check)
    );

    // The same from real keys on a close dialog.
    use super::ConfirmKeyOutcome as O;
    use winit::keyboard::{Key, ModifiersState, NamedKey};
    let mut dialog = super::ConfirmDialogState {
        heading: "Close this tab?".into(),
        body: "The program vim is still running.".into(),
        buttons: vec![
            super::ConfirmButton::Cancel,
            super::ConfirmButton::Confirm {
                label: "Close tab".into(),
                destructive: true,
            },
        ],
        focus_idx: 1,
        on_confirm: super::ConfirmAction::CloseTabHolding(vec![1]),
        scroll: 0,
        armed_press: None,
        space_pressed: None,
        paste: None,
        dont_ask_again: Some(false),
    };
    let outcome = |dialog: &super::ConfirmDialogState, key: Key, mods| {
        super::confirm_key_outcome(
            dialog,
            &key,
            mods,
            super::ConfirmKeyContext {
                vim_menu_nav: false,
                stacked: false,
                macos: false,
            },
        )
    };
    let tab = || Key::Named(NamedKey::Tab);
    assert_eq!(outcome(&dialog, tab(), ModifiersState::empty()), O::Focus(CHECK));
    dialog.focus_idx = 0;
    assert_eq!(outcome(&dialog, tab(), ModifiersState::SHIFT), O::Focus(CHECK));
    dialog.focus_idx = CHECK;
    assert_eq!(
        outcome(&dialog, Key::Named(NamedKey::Enter), ModifiersState::empty()),
        O::Activate(CHECK),
        "Enter on the checkbox must not cancel the dialog"
    );
    assert_eq!(
        outcome(&dialog, Key::Named(NamedKey::Space), ModifiersState::empty()),
        O::Arm
    );
    // Space arms the focused stop and its release activates it; activating
    // the checkbox stop toggles the box and leaves the dialog up.
    let mut armed = Some(dialog.focus_idx);
    assert_eq!(
        super::confirmation_space_release_target(&mut armed, dialog.focus_idx, true),
        Some(CHECK)
    );
    let mut ws = WindowState::new(1, Mux::new());
    ws.confirm_dialog = Some(dialog);
    assert!(super::toggle_confirm_checkbox(&mut ws, CHECK));
    assert_eq!(ws.confirm_dialog.as_ref().unwrap().dont_ask_again, Some(true));
    let src: String = production_source().split_whitespace().collect();
    let resolve = src
        .split_once("fnresolve_confirm_button(&mutself,ws:&mutWindowState,index:usize){")
        .expect("resolve_confirm_button")
        .1;
    assert!(
        resolve.starts_with("iftoggle_confirm_checkbox(ws,index){"),
        "an activated checkbox toggles before anything answers the dialog"
    );
}

#[test]
fn settings_scroll_offset_clears_on_keyboard_navigation_and_category_switch() {
    let cats = crate::settings::categories(&[], &[]);
    let cfg = kettle_config::Config::default();
    let mut nav = crate::settings::SettingsNav {
        scroll_offset: Some(4),
        ..Default::default()
    };
    nav.move_focus(&cats, &cfg, crate::settings::RowMove::Next);
    assert_eq!(nav.scroll_offset, None);

    nav.scroll_offset = Some(3);
    nav.switch_category(&cats, &cfg, true);
    assert_eq!(nav.scroll_offset, None);
}

/// With `vim-menu-nav`, a confirmation takes vim's movement letters: `q`
/// cancels as `n` does; `j` and `k` are Down and Up (they scroll a plain row
/// of buttons' body and move through a stack); `g`/`G` scroll the body to
/// its ends and Ctrl+D/Ctrl+U by half pages. Without it, or chorded, none
/// of them does anything.
#[test]
fn confirm_dialog_takes_vim_movement_letters() {
    use super::{
        ConfirmAction, ConfirmButton, ConfirmDialogState, ConfirmKeyContext,
        ConfirmKeyOutcome as O, ConfirmScroll as S, confirm_key_outcome,
    };
    use winit::keyboard::{Key, ModifiersState as M};
    let dialog = |focus_idx| ConfirmDialogState {
        heading: String::new(),
        body: String::new(),
        buttons: vec![
            ConfirmButton::Cancel,
            ConfirmButton::Confirm {
                label: "Close".into(),
                destructive: true,
            },
        ],
        focus_idx,
        on_confirm: ConfirmAction::ClosePane(1),
        scroll: 0,
        armed_press: None,
        space_pressed: None,
        paste: None,
        dont_ask_again: None,
    };
    let outcome = |focus, key: &str, mods, vim_menu_nav, stacked| {
        confirm_key_outcome(
            &dialog(focus),
            &Key::Character(key.into()),
            mods,
            ConfirmKeyContext {
                vim_menu_nav,
                stacked,
                macos: false,
            },
        )
    };
    let row = |focus, key, mods| outcome(focus, key, mods, true, false);
    assert_eq!(row(1, "q", M::empty()), O::Cancel);
    assert_eq!(row(0, "Q", M::empty()), O::Cancel, "Caps Lock");
    assert_eq!(row(0, "j", M::empty()), O::Scroll(S::Lines(1)));
    assert_eq!(row(0, "k", M::empty()), O::Scroll(S::Lines(-1)));
    assert_eq!(row(0, "g", M::empty()), O::Scroll(S::Start));
    assert_eq!(row(0, "G", M::SHIFT), O::Scroll(S::End));
    assert_eq!(row(0, "d", M::CONTROL), O::Scroll(S::HalfPages(1)));
    assert_eq!(row(0, "u", M::CONTROL), O::Scroll(S::HalfPages(-1)));
    assert_eq!(row(0, "f", M::CONTROL), O::Scroll(S::Pages(1)));
    assert_eq!(row(0, "b", M::CONTROL), O::Scroll(S::Pages(-1)));
    assert_eq!(row(0, "F", M::CONTROL), O::Scroll(S::Pages(1)), "Caps Lock");
    assert_eq!(row(0, "f", M::CONTROL | M::SHIFT), O::Ignore);
    // A long paste preview scrolls to top/bottom with g/G as well.
    let mut paste_dialog = dialog(0);
    paste_dialog.paste = Some(Box::new(super::PasteQuestion {
        detail: kettle_render::ConfirmDialogDetail {
            preview: (0..200).map(|i| format!("line {i}\n")).collect(),
            preview_tokens: Vec::new(),
            summary: vec!["200 lines".into()],
            findings: Vec::new(),
            more: String::new(),
            policy: "Paste protection".into(),
            link: "Settings".into(),
            link_access_key: None,
            description: "Paste 200 lines?".into(),
        },
        access_keys: vec![None, None],
        recommended: 0,
    }));
    assert_eq!(
        confirm_key_outcome(
            &paste_dialog,
            &Key::Character("G".into()),
            M::SHIFT,
            ConfirmKeyContext {
                vim_menu_nav: true,
                stacked: false,
                macos: false,
            },
        ),
        O::Scroll(S::End)
    );
    assert_eq!(
        confirm_key_outcome(
            &paste_dialog,
            &Key::Character("g".into()),
            M::empty(),
            ConfirmKeyContext {
                vim_menu_nav: true,
                stacked: false,
                macos: false,
            },
        ),
        O::Scroll(S::Start)
    );
    // A stack of buttons: `j` and `k` move focus as Down and Up do.
    assert_eq!(outcome(0, "j", M::empty(), true, true), O::Focus(1));
    assert_eq!(outcome(1, "k", M::empty(), true, true), O::Focus(0));
    // No letter answers the question with the destructive button.
    for key in ["q", "j", "k", "g", "G"] {
        for focus in 0..2 {
            assert!(
                !matches!(row(focus, key, M::empty()), O::Activate(_)),
                "{key} on {focus}"
            );
        }
    }
    for key in ["q", "j", "k", "g", "d", "u"] {
        for mods in [M::empty(), M::SHIFT, M::CONTROL] {
            assert_eq!(
                outcome(0, key, mods, false, false),
                O::Ignore,
                "{key} {mods:?} without vim-menu-nav"
            );
        }
        for mods in [M::SUPER, M::CONTROL | M::SUPER] {
            assert_eq!(row(0, key, mods), O::Ignore, "{key} {mods:?}");
        }
    }
    assert_eq!(row(0, "q", M::CONTROL), O::Ignore);
    assert_eq!(row(0, "j", M::CONTROL), O::Ignore);
}

/// A click on the Settings Theme row opens the picker, but its chevrons
/// step the theme the way they point, as any other choice's do, whichever
/// button pressed them. A wheel steps a value only inside its chip and never
/// flips a switch; keybind and text rows activate only on a click.
#[test]
fn settings_field_pointer_routes_chevrons_clicks_and_wheels() {
    use super::{SettingsFieldPointer, settings_field_pointer_dir};
    use crate::settings::{FieldKind, categories, is_keybind, is_text};
    let cats = categories(&[], &[]);
    let fields: Vec<_> = cats.iter().flat_map(|cat| cat.fields.iter()).collect();
    let field = |pick: &dyn Fn(&crate::settings::Field) -> bool| {
        *fields.iter().find(|field| pick(field)).unwrap()
    };
    let theme = field(&|field| field.key == "theme");
    let mode = field(&|field| field.key == "theme-mode");
    let number = field(&|field| field.key == "background-opacity");
    let switch = field(&|field| matches!(field.kind, FieldKind::Toggle));
    let keybind = field(&|field| is_keybind(field));
    let text = field(&|field| is_text(field));
    let click = |dir, choice_dir| SettingsFieldPointer {
        is_click: true,
        dir,
        choice_dir,
        chip_hit: true,
    };
    let wheel = |dir, chip_hit| SettingsFieldPointer {
        is_click: false,
        dir,
        choice_dir: None,
        chip_hit,
    };
    for (label, field, pointer, expected) in [
        ("theme ›", theme, click(1, Some(1)), Some(1)),
        ("theme ‹", theme, click(1, Some(-1)), Some(-1)),
        ("theme › right click", theme, click(-1, Some(1)), Some(1)),
        ("theme middle", theme, click(1, None), Some(0)),
        ("theme middle right click", theme, click(-1, None), Some(0)),
        ("theme wheel", theme, wheel(-1, true), Some(-1)),
        ("theme wheel off chip", theme, wheel(1, false), None),
        ("mode ‹", mode, click(1, Some(-1)), Some(-1)),
        ("mode › right click", mode, click(-1, Some(1)), Some(1)),
        ("mode middle", mode, click(1, None), Some(1)),
        ("mode middle right click", mode, click(-1, None), Some(-1)),
        ("number ‹", number, click(1, Some(-1)), Some(-1)),
        ("number ›", number, click(1, Some(1)), Some(1)),
        ("number › right click", number, click(-1, Some(1)), Some(1)),
        ("number middle", number, click(1, None), Some(0)),
        ("number middle right click", number, click(-1, None), Some(-1)),
        ("number wheel", number, wheel(1, true), Some(1)),
        ("number wheel off chip", number, wheel(1, false), None),
        ("switch click", switch, click(1, None), Some(1)),
        ("switch wheel", switch, wheel(1, true), None),
        ("keybind click", keybind, click(1, None), Some(0)),
        ("keybind wheel", keybind, wheel(1, true), None),
        ("text click", text, click(-1, None), Some(0)),
        ("text wheel", text, wheel(1, true), None),
    ] {
        assert_eq!(
            settings_field_pointer_dir(field, pointer),
            expected,
            "{label}"
        );
    }
}

#[test]
fn delayed_background_choices_belong_to_the_original_window_and_profile() {
    let mut edit = super::BackgroundEdit::default();
    let profile = Some(std::path::PathBuf::from("profile"));
    let picker = edit.begin(1, &profile);
    assert!(edit.current(1, picker, &profile));
    assert!(!edit.current(1, picker, &None));
    assert!(!edit.current(2, picker, &profile));
    let drop = edit.begin(1, &profile);
    assert!(!edit.finish(1, picker, &profile));
    edit.cancel(2);
    assert!(edit.finish(1, drop, &profile));
    assert!(!edit.finish(1, drop, &profile));
    let check = edit.begin(1, &profile);
    let mut ws = WindowState::new(1, Mux::new());
    ws.settings_text_edit = super::begin_settings_text_edit("background-image", "new.png");
    edit.cancel_path_check(&ws);
    assert!(!edit.finish(1, check, &profile));
    let newer = edit.begin(2, &profile);
    assert!(!edit.current(1, drop, &profile));
    assert!(edit.current(2, newer, &profile));
    edit.cancel_all();
    assert!(!edit.current(2, newer, &profile));
    let mouse = finding_body(include_str!("modals.rs"), "settings_mouse");
    assert!(mouse.split_once("ws.settings_text_edit = None").unwrap().0.contains("cancel_path_check(ws)"));
}

#[test]
fn background_drops_need_the_page_or_its_inline_editor() {
    let cats = crate::settings::categories(&[], &[]);
    let mut ws = WindowState::new(1, Mux::new());
    let mut nav = crate::settings::SettingsNav::default();
    assert!(nav.focus_key(&cats, "background-type"));
    ws.settings_nav = Some(nav);
    assert!(super::settings_accepts_background_drop(&ws));
    let nav = ws.settings_nav.as_mut().unwrap();
    nav.query = "no matching setting".into();
    nav.reconcile(&cats, &kettle_config::Config::default(), &EN_TEXT);
    assert!(!super::settings_accepts_background_drop(&ws));
    ws.settings_text_edit = super::begin_settings_text_edit("background-image", "");
    assert!(super::settings_accepts_background_drop(&ws));
}

#[test]
fn delayed_chooser_fallback_leaves_the_new_focus_alone() {
    let cats = crate::settings::categories(&[], &[]);
    let mut ws = WindowState::new(1, Mux::new());
    let cfg = kettle_config::Config { background_type: kettle_config::BackgroundType::Image, ..Default::default() };
    let focused = |ws: &WindowState| super::background_image_focused(ws, &cats, &cfg, &EN_TEXT);
    let mut nav = crate::settings::SettingsNav::default();
    assert!(nav.focus_key(&cats, "background-image"));
    ws.settings_nav = Some(nav);
    assert!(focused(&ws));
    assert!(ws.settings_nav.as_mut().unwrap().focus_key(&cats, "background-type"));
    assert!(!focused(&ws));
    let nav = ws.settings_nav.as_mut().unwrap();
    nav.query = "background-image".into();
    nav.reconcile(&cats, &cfg, &EN_TEXT);
    assert!(focused(&ws));
    ws.settings_nav.as_mut().unwrap().focus_search();
    assert!(!focused(&ws));
}

#[test]
fn number_edit_selects_initial_value_or_seeds_typed_digit_and_commits_outside() {
    let cats = crate::settings::categories(&[], &[]);
    let opacity = cats
        .iter()
        .flat_map(|c| c.fields.iter())
        .find(|f| f.key == "background-opacity")
        .unwrap();
    let cfg = kettle_config::Config {
        background_opacity: 0.86,
        ..Default::default()
    };
    let activated = super::begin_settings_number_edit(&cfg, opacity, None).unwrap();
    assert_eq!(activated.buf.text(), "86");
    assert_eq!(activated.buf.selection(), Some(0..2));
    let typed = super::begin_settings_number_edit(&cfg, opacity, Some('7')).unwrap();
    assert_eq!(typed.buf.text(), "7");
    assert_eq!(typed.buf.selection(), None);
    assert_eq!(
        super::classify_number_edit(&cfg, opacity, &activated),
        Some(super::NumberEditCommit::Unchanged)
    );
    let mut changed = activated.clone();
    crate::modal_input::push_text(&mut changed.buf, "nope");
    assert_eq!(
        super::classify_number_edit(&cfg, opacity, &changed),
        Some(super::NumberEditCommit::Invalid)
    );
    changed.buf.select_all();
    crate::modal_input::push_text(&mut changed.buf, "1");
    assert_eq!(
        super::classify_number_edit(&cfg, opacity, &changed),
        Some(super::NumberEditCommit::Save("background-opacity", "1.00".into()))
    );
    let reloaded = kettle_config::Config { background_opacity: 0.65, ..cfg };
    assert_eq!(
        super::classify_number_edit(&reloaded, opacity, &activated),
        Some(super::NumberEditCommit::Unchanged)
    );
    let mut undone = activated.clone();
    crate::modal_input::push_text(&mut undone.buf, "75");
    assert!(undone.buf.undo());
    assert_eq!(
        super::classify_number_edit(&reloaded, opacity, &undone),
        Some(super::NumberEditCommit::Unchanged)
    );
    assert!(undone.buf.redo());
    assert_eq!(
        super::classify_number_edit(&reloaded, opacity, &undone),
        Some(super::NumberEditCommit::Save("background-opacity", "0.75".into()))
    );
    for set_value in [false, true] {
        let mut retyped = activated.clone();
        if set_value {
            retyped.buf.replace_all("86", crate::modal_input::MAX_MODAL_INPUT_BYTES);
        } else {
            crate::modal_input::push_text(&mut retyped.buf, "8");
            crate::modal_input::push_text(&mut retyped.buf, "6");
        }
        assert_eq!(
            super::classify_number_edit(&reloaded, opacity, &retyped),
            Some(super::NumberEditCommit::Save("background-opacity", "0.86".into()))
        );
    }
    assert!(matches!(
        super::classify_number_edit(&reloaded, opacity, &typed),
        Some(super::NumberEditCommit::Save(..))
    ));
    for handler in ["try_commit_settings_number_edit", "handle_settings_number_enter"] {
        assert!(finding_body(include_str!("modals.rs"), handler)
            .contains("self.settings_number_edit_commit(ws)"));
    }
    let dismiss = finding_body(include_str!("modals.rs"), "dismiss_modal_outside");
    let before: String = dismiss
        .split_once("dispatch_modal_press")
        .unwrap()
        .0
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(before.contains(
        "if !inside && kind == ModalKind::SettingsCapture && button == 0 && !self.try_commit_settings_number_edit(ws)"
    ));
}

#[test]
fn delayed_background_save_keeps_another_settings_draft() {
    let mut ws = WindowState::new(1, Mux::new());
    let mut check = super::BackgroundEdit::default();
    let generation = check.begin(ws.seq, &None);
    ws.settings_text_edit = super::begin_settings_text_edit("font-size", "19");
    assert!(check.finish(ws.seq, generation, &None));
    super::BackgroundEdit::image_saved(&mut ws);
    assert_eq!(ws.settings_text_edit.unwrap().buf.text(), "19");
}
