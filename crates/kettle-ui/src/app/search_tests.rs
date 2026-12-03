/// The search bar's word-wise editing is bound to Option on macOS and is
/// gated only on Backspace, Delete and the horizontal arrows, each a key
/// `option_is_meta_for` exempts. Reading the masked `ws.mods` there would
/// make `delete_word_backward` and `move_left(by_word)` unreachable on the
/// shipped default.
#[test]
fn the_search_bar_word_modifier_reads_the_physical_option_key() {
    let src = production_source();
    let body = src
        .split("fn search_key(")
        .nth(1)
        .and_then(|rest| rest.split("\n    }\n").next())
        .expect("search_key body");
    let word_modifier = body
        .split("let word_modifier =")
        .nth(1)
        .and_then(|rest| rest.split(';').next())
        .expect("search_key computes a word modifier");
    assert!(
        word_modifier.contains("option_physically_held(ws)"),
        "macOS word editing must read the physical Option key, not the \
             masked modifiers: {word_modifier}"
    );
    assert!(
        !word_modifier.contains("ws.mods.alt_key()"),
        "the masked value is exactly what made these motions dead"
    );
}
#[test]
fn config_reload_synchronizes_open_search_preferences() {
    let now = std::time::Instant::now();
    let mut search = crate::search_input::SearchState {
        open: true,
        editor: crate::search_input::SearchEditor::from_text("(".into(), 4096),
        compiled_revision: Some(0),
        status: kettle_render::SearchStatus::Invalid,
        ..crate::search_input::SearchState::default()
    };

    assert!(super::sync_reloaded_search_preferences(
        &mut search,
        false,
        kettle_config::SearchCaseSensitivity::Smart,
        true,
        now,
    ));
    assert!(!search.wrap);
    assert!(search.invert);
    assert_eq!(search.status, kettle_render::SearchStatus::Invalid);
    assert!(search.unlimited_retry_at.is_none());

    assert!(!super::sync_reloaded_search_preferences(
        &mut search,
        false,
        kettle_config::SearchCaseSensitivity::Always,
        true,
        now,
    ));
    assert_eq!(
        search.case_mode,
        kettle_config::SearchCaseSensitivity::Always
    );
    assert_eq!(search.status, kettle_render::SearchStatus::Searching);
    assert_eq!(search.revision, 1);
}

#[test]
fn visible_projection_limit_is_derived_and_clears_with_the_viewport() {
    let mut search = crate::search_input::SearchState {
        status: kettle_render::SearchStatus::Match,
        visible_truncated: true,
        ..crate::search_input::SearchState::default()
    };
    assert_eq!(
        super::effective_search_status(&search),
        kettle_render::SearchStatus::Limited
    );
    search.visible_truncated = false;
    assert_eq!(
        super::effective_search_status(&search),
        kettle_render::SearchStatus::Match
    );
    search.status = kettle_render::SearchStatus::Limited;
    assert_eq!(
        super::effective_search_status(&search),
        kettle_render::SearchStatus::Limited
    );
}

#[test]
fn output_continuation_keeps_progress_and_defers_a_definitive_miss() {
    let token = kettle_core::SearchScanToken {
        query_revision: 3,
        output_generation: 9,
        layout: kettle_core::SearchLayout {
            columns: 80,
            screen_lines: 24,
            history_size: 10_000,
        },
    };
    let mut job = crate::search_input::BackgroundSearch {
        token: kettle_core::SearchScanToken {
            output_generation: 8,
            ..token
        },
        direction: kettle_core::SearchDirection::Forward,
        cursor: kettle_core::SearchPoint::new(-4_000, 0),
        edge: kettle_core::SearchPoint::new(23, 79),
        wrap_anchor: kettle_core::SearchPoint::new(0, 0),
        wrapped: false,
        nearby: false,
        navigation: false,
        had_focus: false,
        output_drifted: false,
    };
    super::continue_background_after_output(&mut job, token, -10_000, 23, 79);
    assert_eq!(job.cursor, kettle_core::SearchPoint::new(-4_000, 0));
    assert_eq!(job.edge, kettle_core::SearchPoint::new(23, 79));
    assert_eq!(job.token, token);
    assert!(job.output_drifted);

    let mut nearby_job = job;
    nearby_job.nearby = true;
    let mut nearby_search = crate::search_input::SearchState {
        revision: 3,
        background: Some(nearby_job),
        ..crate::search_input::SearchState::default()
    };
    assert!(!super::should_start_nearby_search(&nearby_search));
    nearby_search.background.as_mut().unwrap().nearby = false;
    assert!(!super::should_start_nearby_search(&nearby_search));
    nearby_search.background = None;
    assert!(super::should_start_nearby_search(&nearby_search));
    nearby_search.typing_scanned_revision = Some(3);
    assert!(!super::should_start_nearby_search(&nearby_search));

    let now = std::time::Instant::now();
    nearby_job.output_drifted = false;
    nearby_search.typing_scanned_revision = None;
    nearby_search.unlimited_retry_at = Some(now);
    assert!(!super::prepare_initial_search_retry_after_output(
        &mut nearby_search,
        &nearby_job,
        nearby_job.wrap_anchor,
    ));
    assert_eq!(nearby_search.typing_scanned_revision, Some(3));
    assert!(nearby_search.unlimited_retry_at.is_none());
    assert!(!super::should_start_nearby_search(&nearby_search));

    nearby_job.output_drifted = true;
    let retry_at = now + std::time::Duration::from_millis(500);
    nearby_search.unlimited_retry_at = Some(retry_at);
    assert!(super::prepare_initial_search_retry_after_output(
        &mut nearby_search,
        &nearby_job,
        nearby_job.wrap_anchor,
    ));
    assert!(nearby_search.quiet_retry_pending);
    assert_eq!(nearby_search.unlimited_retry_at, Some(retry_at));
    assert!(!super::should_start_nearby_search(&nearby_search));

    let (status, retry_at) = super::finished_background_search(&job, std::time::Instant::now());
    assert_eq!(status, kettle_render::SearchStatus::Searching);
    assert!(retry_at.is_some());

    job.navigation = true;
    job.direction = kettle_core::SearchDirection::Reverse;
    job.had_focus = true;
    assert!(!super::should_retry_output_drift(&job));
    let original_anchor = kettle_core::SearchPoint::new(-99, 7);
    let mut search = crate::search_input::SearchState {
        anchor: Some(original_anchor),
        typing_scanned_revision: Some(3),
        ..crate::search_input::SearchState::default()
    };
    assert!(!super::prepare_initial_search_retry_after_output(
        &mut search,
        &job,
        kettle_core::SearchPoint::new(0, 0),
    ));
    assert_eq!(search.anchor, Some(original_anchor));
    assert_eq!(search.typing_scanned_revision, Some(3));
    let (status, retry_at) = super::finished_background_search(&job, std::time::Instant::now());
    assert_eq!(status, kettle_render::SearchStatus::Limited);
    assert!(retry_at.is_none());

    job.navigation = false;
    let retry_anchor = kettle_core::SearchPoint::new(-20, 0);
    assert!(super::prepare_initial_search_retry_after_output(
        &mut search,
        &job,
        retry_anchor,
    ));
    assert_eq!(search.anchor, Some(retry_anchor));
    assert_eq!(search.typing_scanned_revision, Some(3));
    assert!(search.quiet_retry_pending);
    search.unlimited_retry_at = Some(std::time::Instant::now());
    assert!(super::activate_quiet_search_retry(&mut search));
    assert!(!search.quiet_retry_pending);
    assert!(search.typing_scanned_revision.is_none());
    // The nearby scan goes first, and the full scan is already due behind
    // it, so a nearby miss cannot leave the search stuck at `Searching`.
    assert!(super::should_start_nearby_search(&search));
    assert!(
        search
            .unlimited_retry_at
            .is_some_and(|deadline| deadline <= std::time::Instant::now())
    );

    search.quiet_retry_pending = true;
    search.unlimited_retry_at = Some(std::time::Instant::now());
    super::cancel_deferred_search_retry(&mut search);
    assert!(!search.quiet_retry_pending);
    assert!(search.unlimited_retry_at.is_none());

    job.navigation = true;
    job.output_drifted = false;
    let (status, retry_at) = super::finished_background_search(&job, std::time::Instant::now());
    assert_eq!(status, kettle_render::SearchStatus::Start);
    assert!(retry_at.is_none());
}

/// The search bar reserves a lane below the grid; the grid stays
/// mouse-interactive while it is open (Terminator parity). A press is
/// routed by where it lands, motion and release by whether an editor drag
/// is live, and a closed bar routes nothing.
#[test]
fn search_bar_blocks_new_reports_but_preserves_captured_drags() {
    use super::search_bar_blocks_mouse_report as blocks;
    for pressed in [false, true] {
        for motion in [false, true] {
            for held in [false, true] {
                assert!(!blocks(false, pressed, motion, held));
            }
        }
    }
    assert!(blocks(true, true, true, false));
    assert!(blocks(true, true, false, false));
    assert!(blocks(true, true, false, true));
    assert!(!blocks(true, true, true, true));
    assert!(!blocks(true, false, false, true));
    assert!(!blocks(true, false, false, false));
}

/// The bar shows the last result while a new search is only waiting for
/// the typing pause or has run briefly; a scan that is really slow says so.
#[test]
fn searching_is_shown_only_once_a_scan_is_actually_slow() {
    use super::displayed_search_status;
    use kettle_render::SearchStatus;
    let t0 = std::time::Instant::now();
    let ms = std::time::Duration::from_millis;
    let mut search = crate::search_input::SearchState {
        editor: crate::search_input::SearchEditor::from_text("zz".into(), 64),
        status: SearchStatus::NoMatch,
        ..Default::default()
    };
    search.note_edit(t0);
    assert_eq!(
        displayed_search_status(&search, t0 + ms(450)),
        SearchStatus::NoMatch
    );
    // The full scan starts when the pause ends and clears its deadline,
    // as `update_search` does. The grace runs 200 ms from there.
    search.unlimited_retry_at = None;
    assert_eq!(
        displayed_search_status(&search, t0 + ms(650)),
        SearchStatus::NoMatch
    );
    assert_eq!(
        displayed_search_status(&search, t0 + ms(750)),
        SearchStatus::Searching
    );

    // Finished searches are shown as automation sees them.
    search.status = SearchStatus::Match;
    search.visible_truncated = true;
    assert_eq!(
        displayed_search_status(&search, t0 + ms(10)),
        SearchStatus::Limited
    );
}

/// Turning Wrap off while a step has already wrapped stops it at the edge
/// instead of landing on a match past it.
#[test]
fn turning_wrap_off_stops_a_step_that_already_wrapped() {
    use kettle_core::{SearchDirection, SearchPoint};
    let job = |direction, wrapped| crate::search_input::BackgroundSearch {
        token: kettle_core::SearchScanToken {
            query_revision: 1,
            output_generation: 1,
            layout: kettle_core::SearchLayout {
                columns: 80,
                screen_lines: 24,
                history_size: 10_000,
            },
        },
        direction,
        cursor: SearchPoint::new(0, 0),
        edge: SearchPoint::new(10, 79),
        wrap_anchor: SearchPoint::new(5, 0),
        wrapped,
        nearby: false,
        navigation: true,
        had_focus: true,
        output_drifted: false,
    };
    let span = kettle_core::SearchSpan {
        start: SearchPoint::new(1, 0),
        end: SearchPoint::new(1, 1),
    };
    for (direction, status) in [
        (SearchDirection::Forward, kettle_render::SearchStatus::End),
        (SearchDirection::Reverse, kettle_render::SearchStatus::Start),
    ] {
        let mut search = crate::search_input::SearchState {
            editor: crate::search_input::SearchEditor::from_text("zz".into(), 64),
            wrap: false,
            focused: Some(span),
            status: kettle_render::SearchStatus::Searching,
            background: Some(job(direction, true)),
            ..Default::default()
        };
        super::search_wrap_toggled(&mut search, std::time::Instant::now());
        assert!(search.background.is_none());
        assert_eq!(search.status, status);
    }
    // A step that never had a match reports no match, and one that output
    // drifted under stays limited, as they would at the edge.
    for (had_focus, output_drifted, status) in [
        (false, false, kettle_render::SearchStatus::NoMatch),
        (true, true, kettle_render::SearchStatus::Limited),
    ] {
        let mut search = crate::search_input::SearchState {
            editor: crate::search_input::SearchEditor::from_text("zz".into(), 64),
            wrap: false,
            status: kettle_render::SearchStatus::Searching,
            background: Some(crate::search_input::BackgroundSearch {
                had_focus,
                output_drifted,
                ..job(SearchDirection::Forward, true)
            }),
            ..Default::default()
        };
        super::search_wrap_toggled(&mut search, std::time::Instant::now());
        assert_eq!(
            search.status, status,
            "had_focus={had_focus} drifted={output_drifted}"
        );
    }
    // A step that has not wrapped yet keeps going.
    let mut search = crate::search_input::SearchState {
        editor: crate::search_input::SearchEditor::from_text("zz".into(), 64),
        wrap: false,
        focused: Some(span),
        status: kettle_render::SearchStatus::Searching,
        background: Some(job(SearchDirection::Forward, false)),
        ..Default::default()
    };
    super::search_wrap_toggled(&mut search, std::time::Instant::now());
    assert!(search.background.is_some());
}

/// Shortcuts that would type into the terminal do nothing while the bar
/// has the keyboard; Copy and Paste act on the query.
#[test]
fn shortcuts_that_type_into_the_terminal_do_nothing_while_searching() {
    use super::{SearchBarShortcut as K, search_bar_shortcut_kind as kind};
    use kettle_config::keybinds::Action;
    assert_eq!(kind(&Action::SendText("\x15".into())), K::Typing);
    assert_eq!(kind(&Action::SendNewline), K::Typing);
    assert_eq!(kind(&Action::InsertPaneNumber), K::Typing);
    assert_eq!(kind(&Action::PastePrimary), K::Typing);
    assert_eq!(kind(&Action::Copy), K::Copy);
    assert_eq!(kind(&Action::Paste), K::Paste);
    for action in [
        Action::NewTab,
        Action::CloseTab,
        Action::IncreaseFontSize,
        Action::ScrollPageUp,
        Action::FocusLeft,
        Action::ToggleZoom,
        Action::CommandPalette,
        Action::GotoTab(0),
    ] {
        assert_eq!(kind(&action), K::Run, "{action:?}");
    }
}

/// Both keyboard paths hand a key the bar did not use to the shortcuts.
#[test]
fn keys_the_search_bar_does_not_use_reach_the_shortcuts() {
    let src = super::production_source();
    let native = src
        .split("if ws.search.open {\n                    if event.repeat")
        .nth(1)
        .and_then(|rest| {
            rest.split("remember_closing_key(ws, key_modal, event.physical_key);")
                .next()
        })
        .expect("native search key branch");
    assert!(
        native.contains("if !self.search_key(")
            && native.contains("Some(&event.key_without_modifiers()),")
            && native.contains("self.search_bar_shortcut("),
        "a native key the bar does not use must reach the shortcuts"
    );
    let ctl = src
        .split("TextModal::Search => {")
        .nth(1)
        .and_then(|rest| rest.split("}\n            }").next())
        .expect("control-plane search key branch");
    assert!(
        ctl.contains("if !self.search_key(ws, key, None, text, None) {")
            && ctl.contains("self.search_bar_shortcut(ws, key, None, false, event_loop, None);"),
        "a dispatched key the bar does not use must reach the shortcuts"
    );
}

/// A focused toggle or Close acts once per press; Previous, Next and
/// the query keep repeating.
#[test]
fn held_space_or_enter_presses_a_search_button_once() {
    use kettle_render::SearchControl as C;
    use winit::keyboard::{Key, NamedKey};
    let space = Key::Named(NamedKey::Space);
    let enter = Key::Named(NamedKey::Enter);
    let typed_space = Key::Character(" ".into());
    for control in [C::Wrap, C::Case, C::Invert, C::Close] {
        for key in [&space, &enter, &typed_space] {
            assert!(
                super::search_button_ignores_repeat(control, key),
                "{control:?} {key:?}"
            );
        }
    }
    for control in [C::Editor, C::Previous, C::Next] {
        assert!(
            !super::search_button_ignores_repeat(control, &enter),
            "{control:?}"
        );
    }
    assert!(!super::search_button_ignores_repeat(
        C::Wrap,
        &Key::Named(NamedKey::Backspace)
    ));
}

/// Holding the key that closed the bar sends nothing to the terminal
/// until it is released; the next press is the terminal's.
#[test]
fn the_key_that_closed_search_does_not_repeat_into_the_terminal() {
    use winit::event::ElementState;
    use winit::keyboard::PhysicalKey;
    let space = PhysicalKey::Code(winit::keyboard::KeyCode::Space);
    let other = PhysicalKey::Code(winit::keyboard::KeyCode::KeyA);
    let mut closing = std::collections::HashSet::from([space]);
    let pressed = ElementState::Pressed;
    assert!(super::drop_closing_key_repeat(
        &mut closing,
        space,
        pressed,
        true
    ));
    assert!(!super::drop_closing_key_repeat(
        &mut closing,
        other,
        pressed,
        true
    ));
    assert!(closing.contains(&space));
    assert!(!super::drop_closing_key_repeat(
        &mut closing,
        space,
        ElementState::Released,
        false
    ));
    assert!(closing.is_empty());
    assert!(!super::drop_closing_key_repeat(
        &mut closing,
        space,
        pressed,
        true
    ));
}

/// Toggling Wrap with a match on screen keeps the match and clears a step
/// status that described the old setting.
#[test]
fn wrap_toggle_keeps_the_match_and_clears_the_old_step_status() {
    use kettle_render::SearchStatus as S;
    let span = kettle_core::SearchSpan {
        start: kettle_core::SearchPoint::new(3, 0),
        end: kettle_core::SearchPoint::new(3, 4),
    };
    for (before, after) in [
        (S::End, S::Match),
        (S::Start, S::Match),
        (S::Wrapped, S::Match),
        (S::Limited, S::Limited),
    ] {
        let mut search = crate::search_input::SearchState {
            editor: crate::search_input::SearchEditor::from_text("zz".into(), 64),
            focused: Some(span),
            status: before,
            ..Default::default()
        };
        super::search_wrap_toggled(&mut search, std::time::Instant::now());
        assert_eq!(search.focused, Some(span));
        assert_eq!(search.status, after, "{before:?}");
    }
    let mut search = crate::search_input::SearchState {
        editor: crate::search_input::SearchEditor::from_text("zz".into(), 64),
        status: S::NoMatch,
        ..Default::default()
    };
    super::search_wrap_toggled(&mut search, std::time::Instant::now());
    assert_eq!(search.status, S::Searching, "no match: search again");
}

/// A toggle restarts the search from the match on screen, or from the
/// viewport when that match has been scrolled away.
#[test]
fn a_toggle_restarts_search_from_what_is_on_screen() {
    use kettle_core::SearchPoint as P;
    let span = kettle_core::SearchSpan {
        start: P::new(-30, 2),
        end: P::new(-30, 6),
    };
    // 24 lines scrolled back 40: lines -40 ..= -17 are on screen.
    let viewport = Some((40, 24, 79));
    assert_eq!(
        super::search_anchor_for(Some(span), false, viewport),
        Some(P::new(-30, 2))
    );
    assert_eq!(
        super::search_anchor_for(Some(span), true, viewport),
        Some(P::new(-30, 6))
    );
    // Back at the bottom, the match is off screen.
    let bottom = Some((0, 24, 79));
    assert_eq!(
        super::search_anchor_for(Some(span), false, bottom),
        Some(P::new(0, 0))
    );
    assert_eq!(
        super::search_anchor_for(Some(span), true, bottom),
        Some(P::new(23, 79))
    );
    // With no pane to read, the match is still the best guess.
    assert_eq!(
        super::search_anchor_for(Some(span), false, None),
        Some(P::new(-30, 2))
    );
    assert_eq!(super::search_anchor_for(None, false, None), None);
}

#[test]
fn search_pointer_route_keeps_the_grid_live_under_the_bar() {
    use super::{SearchPointerRoute, search_pointer_route};

    for press in [None, Some(true), Some(false)] {
        for dragging in [false, true] {
            assert_eq!(
                search_pointer_route(false, press, dragging),
                SearchPointerRoute::Closed,
                "a closed bar routes nothing (press={press:?}, dragging={dragging})"
            );
        }
    }
    assert_eq!(
        search_pointer_route(true, Some(true), false),
        SearchPointerRoute::Bar,
        "a press inside the lane belongs to the bar's controls"
    );
    assert_eq!(
        search_pointer_route(true, Some(false), false),
        SearchPointerRoute::Grid,
        "a press above the lane is ordinary grid input"
    );
    assert_eq!(
        search_pointer_route(true, Some(false), true),
        SearchPointerRoute::Grid,
        "a fresh press decides by position even if a stale editor drag flag survived"
    );
    assert_eq!(
        search_pointer_route(true, None, true),
        SearchPointerRoute::Bar,
        "motion and release follow a live editor drag"
    );
    assert_eq!(
        search_pointer_route(true, None, false),
        SearchPointerRoute::Grid,
        "motion and release without an editor drag belong to the grid gesture"
    );
}

/// Source pins for the routing above: every pointer arm, native and
/// control-plane, must consult the same helper, the pointer gate must not
/// treat the bar as a pointer-owning modal, the cursor icon must follow
/// the pointer gate (I-beam over the grid while searching), and the
/// right-click menu must leave the bar in place.
#[test]
fn search_bar_pointer_routing_is_wired_on_both_input_paths() {
    let src = production_source();
    let native_press = src
        .split("WindowEvent::MouseInput {\n                state: ElementState::Pressed,")
        .nth(1)
        .and_then(|body| body.split("WindowEvent::MouseInput {").next())
        .expect("native Pressed arm");
    let native_release = src
        .split("WindowEvent::MouseInput {\n                state: ElementState::Released,")
        .nth(1)
        .and_then(|body| body.split("WindowEvent::").next())
        .expect("native Released arm");
    let native_move = src
        .split("WindowEvent::CursorMoved { position, .. } => {")
        .nth(1)
        .and_then(|body| body.split("WindowEvent::").next())
        .expect("native CursorMoved arm");
    let ctl_press = src
        .split("fn ctl_mouse_press(")
        .nth(1)
        .and_then(|body| body.split("fn ctl_mouse_release").next())
        .expect("ctl_mouse_press body");
    let ctl_release = src
        .split("fn ctl_mouse_release(")
        .nth(1)
        .and_then(|body| body.split("\n    }\n").next())
        .expect("ctl_mouse_release body");
    let ctl_move = src
        .split("fn ctl_mouse_move(")
        .nth(1)
        .and_then(|body| body.split("\n    }\n").next())
        .expect("ctl_mouse_move body");

    for (label, body) in [("native press", native_press), ("ctl press", ctl_press)] {
        assert!(
            body.contains("Some(self.cursor_in_search_bar(ws)),")
                && body.contains("== SearchPointerRoute::Bar"),
            "{label} must route a search-time press by the bar's rectangle"
        );
        assert!(
            !body.contains("if ws.search.open {"),
            "{label} must not swallow every press while the bar is open"
        );
    }
    for (label, body) in [
        ("native move", native_move),
        ("ctl move", ctl_move),
        ("native release", native_release),
        ("ctl release", ctl_release),
    ] {
        assert!(
            body.contains(
                "search_pointer_route(ws.search.open, None, ws.search.pointer_captured())"
            ),
            "{label} must route search-time motion/release by the live bar gesture"
        );
        assert!(
            !body.contains("if ws.search.open {"),
            "{label} must not swallow every event while the bar is open"
        );
    }
    assert!(
        native_press.contains(
            "if modal_swallows_pointer(self.pointer_modal_open(ws), ws.context_menu.is_some())"
        ),
        "the native press gate must ignore the search bar"
    );
    let normalized = src.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        normalized.contains(
            "let chrome = chrome_cursor_icon( self.cursor_in_chrome_band(ws), self.pointer_modal_open(ws), );"
        ) || normalized.contains(
            "let chrome = chrome_cursor_icon(self.cursor_in_chrome_band(ws), self.pointer_modal_open(ws));"
        ),
        "the cursor icon over the grid must not turn into the arrow while searching"
    );
    let open_menu = src
        .split("fn open_context_menu(")
        .nth(1)
        .and_then(|body| body.split("\n    }\n").next())
        .expect("open_context_menu body");
    assert!(
        open_menu.contains("self.close_modals_for_context_menu(ws);")
            && !open_menu.contains("self.close_all_modals(ws);"),
        "the right-click menu must leave an open search bar in place"
    );
    let note_focus = src
        .split("fn note_focus_change(")
        .nth(1)
        .and_then(|body| body.split("\n    }\n").next())
        .expect("note_focus_change body");
    assert!(
        note_focus.contains("self.retarget_search_to_focus(ws);"),
        "an open search bar must follow pane focus"
    );
    let begin_selection = src
        .split("fn begin_or_extend_mouse_selection(")
        .nth(1)
        .and_then(|body| body.split("\n    }\n").next())
        .expect("begin_or_extend_mouse_selection body");
    assert!(
        begin_selection.contains("ws.search.editor.clear_selection();"),
        "a grid press must drop the editor selection so Copy reaches the grid"
    );
    // Keyboard, file drops, and focus-follows-mouse keep the full gate:
    // search does own the keyboard.
    assert!(
        src.contains(
            "if self.any_modal_open(ws) {\n                    return;\n                }"
        ),
        "DroppedFile must still return while any modal, including search, is open"
    );
    assert!(
        native_move.contains("&& !self.any_modal_open(ws)"),
        "focus-follows-mouse must stay off while the bar is open, or the bar would retarget as the pointer drifts"
    );
}

/// An open bar follows focus: the query and toggles come along, the pane
/// id changes, and a non-empty query starts searching the new pane at once.
#[test]
fn search_follows_focus_with_its_query_and_toggles() {
    use super::{SearchCarryOver, fresh_search_state, search_retarget};

    assert_eq!(
        search_retarget(Some(1), Some(1)),
        None,
        "already on the focused pane"
    );
    assert_eq!(search_retarget(Some(1), None), None, "nothing focused");
    assert_eq!(search_retarget(None, Some(2)), Some(2));
    assert_eq!(search_retarget(Some(1), Some(2)), Some(2));

    let now = std::time::Instant::now();
    let carried = SearchCarryOver {
        query: "needle".into(),
        wrap: false,
        case_mode: kettle_config::SearchCaseSensitivity::Always,
        regex: false,
        invert: true,
        focused_control: kettle_render::SearchControl::Next,
    };
    let moved = fresh_search_state(2, carried.clone(), 7, now, false);
    assert!(moved.open);
    assert_eq!(moved.target_pane, Some(2));
    assert_eq!(moved.query(), "needle");
    assert!(!moved.wrap);
    assert_eq!(
        moved.case_mode,
        kettle_config::SearchCaseSensitivity::Always
    );
    assert!(moved.invert);
    assert!(!moved.regex);
    assert_eq!(moved.focused_control, kettle_render::SearchControl::Next);
    assert_eq!(moved.pre_open_display_offset, Some(7));
    assert_eq!(
        moved.status,
        kettle_render::SearchStatus::Searching,
        "a carried query scans the new pane immediately"
    );
    assert!(
        moved.anchor.is_none(),
        "the anchor is derived after the lane settles"
    );
    assert!(moved.focused.is_none() && moved.visible.is_empty());

    let fresh = fresh_search_state(
        3,
        SearchCarryOver {
            query: String::new(),
            ..carried.clone()
        },
        0,
        now,
        true,
    );
    assert_eq!(fresh.status, kettle_render::SearchStatus::Typing);
    assert_eq!(fresh.target_pane, Some(3));
}

#[test]
fn reopened_search_selects_the_remembered_query() {
    use crate::app::{SearchCarryOver, fresh_search_state};
    let now = std::time::Instant::now();
    let carried = SearchCarryOver {
        query: "line 5".into(),
        wrap: true,
        case_mode: kettle_config::SearchCaseSensitivity::Smart,
        regex: true,
        invert: false,
        focused_control: kettle_render::SearchControl::Editor,
    };
    let reopened = fresh_search_state(1, carried.clone(), 0, now, true);
    assert_eq!(
        reopened.editor.selection(),
        Some(0.."line 5".len()),
        "a reopened bar must select its remembered query so typing replaces it"
    );
    let moved = fresh_search_state(2, carried, 0, now, false);
    assert_eq!(
        moved.editor.selection(),
        None,
        "a bar following focus keeps the caret where the user left it"
    );
}

#[test]
fn vi_mode_and_context_menu_take_control_plane_keys_before_search() {
    use super::{ContextMenuState, TextModal, ViState, open_text_modal};

    let mut ws = WindowState::new(1, Mux::new());
    ws.search.open = true;
    assert_eq!(open_text_modal(&ws), Some(TextModal::Search));
    ws.vi_mode = Some(ViState {
        pane_id: 1,
        visual: false,
    });
    assert_eq!(
        open_text_modal(&ws),
        None,
        "vi owns the keyboard above search"
    );
    ws.context_menu = Some(ContextMenuState {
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
        open_text_modal(&ws),
        Some(TextModal::ContextMenu),
        "the menu owns the keyboard above vi"
    );
    ws.vi_mode = None;
    assert_eq!(
        open_text_modal(&ws),
        Some(TextModal::ContextMenu),
        "the menu also blocks search alone"
    );
    ws.context_menu = None;
    assert_eq!(open_text_modal(&ws), Some(TextModal::Search));
}

#[test]
fn grid_selection_gestures_clear_the_search_editor_selection() {
    use super::{Mux, WindowState, arm_selection_gesture};
    use crate::search_input::SearchEditor;

    let mut ws = WindowState::new(1, Mux::new());
    ws.search.open = true;
    ws.search.editor = SearchEditor::from_text("query".into(), 100);
    for button in [0, 2] {
        ws.search.editor.select_all();
        assert_eq!(ws.search.editor.selected_text(), Some("query"));
        arm_selection_gesture(&mut ws, 42, button);
        assert_eq!(ws.search.editor.selected_text(), None);
        assert_eq!(ws.search.query(), "query");
    }
}

/// A bottom bar sits above the search bar and a bottom status bar; the
/// docking band must be where the bar is painted, not at the window edge.
#[test]
fn bottom_dock_band_follows_search_and_bottom_status_chrome() {
    use super::{TabBarPos, dist_to_rect, tab_band_rect, tear_lift_ratio};
    for search_height in [0.0, 26.0, 78.0] {
        for bottom_status_height in [0.0, 22.0] {
            let band = tab_band_rect(
                (800, 600),
                TabBarPos::Bottom,
                24.0,
                180.0,
                search_height,
                0.0,
                bottom_status_height,
            );
            let visible_center = 600.0 - search_height - bottom_status_height - 12.0;
            assert_eq!(dist_to_rect(400.0, visible_center, band), 0.0);
            assert_eq!(tear_lift_ratio(400.0, visible_center, band, 36.0), 0.0);
            if search_height + bottom_status_height >= 24.0 {
                assert!(dist_to_rect(400.0, 588.0, band) > 0.0);
            }
        }
    }
}

/// Side strips stop above the search bar; the top band is unaffected.
#[test]
fn side_dock_bands_exclude_search_without_moving_the_top_band() {
    use super::{TabBarPos, dist_to_rect, tab_band_rect};
    for pos in [TabBarPos::Left, TabBarPos::Right] {
        let band = tab_band_rect((800, 600), pos, 24.0, 180.0, 78.0, 0.0, 22.0);
        let x = if matches!(pos, TabBarPos::Left) {
            90.0
        } else {
            710.0
        };
        assert_eq!(dist_to_rect(x, 490.0, band), 0.0);
        assert!(dist_to_rect(x, 560.0, band) > 0.0);
        assert_eq!(band.3, 500.0);
    }
    assert_eq!(
        tab_band_rect((800, 600), TabBarPos::Top, 24.0, 180.0, 78.0, 0.0, 22.0),
        (0.0, 0.0, 800.0, 24.0),
    );
}

#[test]
fn pending_run_orphan_check_searches_all_windows() {
    let src = production_source();
    let check = src
        .split("fn check_pending_run_deadlines(&mut self, ws: &mut WindowState) {")
        .nth(1)
        .and_then(|s| s.split("fn ctl_capture_output_since").next())
        .expect("check_pending_run_deadlines present");
    assert!(
        check.contains("Self::ctl_pane_ref(ws, &self.windows, *pane).is_none()"),
        "pending run orphan detection must search the checked-out window \
             and the other windows, not only the current ws.mux"
    );
    assert!(
        !check.contains("!ws.mux.panes.contains_key(pane)"),
        "current-window-only orphan checks kill pending runs in other windows"
    );
}

#[test]
fn status_bar_cursor_tracks_tab_and_search_offsets() {
    use kettle_config::StatusBarMode::{Bottom, Top};
    assert!(
        super::cursor_in_status_bar_band(30.0, 22.0, 600.0, Top, 24.0, 0.0),
        "the top status strip begins below the tab bar"
    );
    assert!(!super::cursor_in_status_bar_band(
        10.0, 22.0, 600.0, Top, 24.0, 0.0
    ));
    assert!(super::cursor_in_status_bar_band(
        550.0, 22.0, 600.0, Bottom, 24.0, 30.0
    ));
    assert!(!super::cursor_in_status_bar_band(
        590.0, 22.0, 600.0, Bottom, 24.0, 30.0
    ));
    assert_eq!(super::status_bar_y(600.0, 22.0, Top, 24.0, 30.0), 24.0);
    assert_eq!(super::status_bar_y(600.0, 22.0, Bottom, 24.0, 30.0), 548.0);
}

#[test]
fn finding_remote_new_tab_reconciles_search() {
    let source = include_str!("automation.rs");
    let branch = source
        .split("PendingRemoteCommand::NewTab { .. } => {")
        .nth(1)
        .unwrap()
        .split("PendingRemoteCommand::SendText")
        .next()
        .unwrap();
    assert!(
        branch.contains("let pre = self.focus_key(ws);"),
        "remote new-tab must capture the previous focus"
    );
    assert!(
        branch.contains("self.note_focus_change(ws, pre);"),
        "remote new-tab must retarget open search"
    );
}

#[test]
fn finding_query_edit_refreshes_viewport_anchor() {
    let mut search = crate::search_input::SearchState {
        anchor: Some(kettle_core::SearchPoint { line: 0, column: 0 }),
        ..Default::default()
    };
    search.note_edit(std::time::Instant::now());
    assert!(
        search.anchor.is_none(),
        "query edits must discard the old viewport anchor"
    );
}

#[test]
fn finding_tear_off_retargets_source_search() {
    let body = finding_body(include_str!("windowing.rs"), "maybe_tear_off");
    assert!(
        body.contains("self.note_focus_change(ws, pre_focus);"),
        "successful tear-off must retarget source search"
    );
}

#[test]
fn review_search_projection_uses_natural_text_width() {
    let src = production_source();
    let overlay = finding_body(&src, "overlay");
    let scroll = overlay
        .split("let search_horizontal_scroll =")
        .nth(1)
        .unwrap();
    assert!(scroll.contains("renderer.overlay_text_cell_width()"));
    assert!(!scroll.contains("geometry.editor.2, renderer.cell_w"));
    let ime = finding_body(&src, "update_ime_cursor_area");
    let search = ime
        .split("let search_cursor =")
        .nth(1)
        .unwrap()
        .split("let (x, y) =")
        .next()
        .unwrap();
    assert!(search.contains("self.overlay_text_cell_width(ws)"));

    let natural_width = 10.0;
    let terminal_width = natural_width * 0.5;
    let geometry = kettle_render::search_bar_geometry(800.0, 600.0, natural_width, 20.0, &EN_TEXT);
    let columns =
        kettle_render::search_bar_columns(geometry.editor.2, natural_width).saturating_sub(2);
    let mut editor = crate::search_input::SearchEditor::default();
    editor.insert(&"x".repeat(columns + 6), 1024);
    editor.ensure_cursor_visible(columns);
    let scroll = crate::search_input::SearchEditor::visible_scroll_for(
        editor.text(),
        editor.cursor(),
        editor.horizontal_scroll(),
        columns,
    );
    assert!(scroll > 0);
    assert_eq!(scroll, editor.horizontal_scroll());
    let wrong_columns =
        kettle_render::search_bar_columns(geometry.editor.2, terminal_width).saturating_sub(2);
    assert_eq!(
        crate::search_input::SearchEditor::visible_scroll_for(
            editor.text(),
            editor.cursor(),
            scroll,
            wrong_columns,
        ),
        0,
        "terminal width reproduces the tail being clipped"
    );
}

#[test]
fn completed_nearby_scan_enqueues_wrapped_history_before_output_can_restart_it() {
    let src = production_source();
    let nearby = src
        .split("if !prioritize_visible && should_start_nearby_search")
        .nth(1)
        .unwrap()
        .split("let background_due")
        .next()
        .unwrap();
    assert!(
        nearby.contains("ws.search.background = wrapped_background_search("),
        "a completed nearby miss must retain wrapped history work across continuous output"
    );
    assert!(
        src.contains("&& !foreground_scan_ran"),
        "only one foreground/background slice may run per turn"
    );
}

#[test]
fn opposite_navigation_at_boundary_cancels_pending_job() {
    let mut search = crate::search_input::SearchState::default();
    let token = kettle_core::SearchScanToken {
        query_revision: 0,
        output_generation: 1,
        layout: kettle_core::SearchLayout {
            columns: 80,
            screen_lines: 24,
            history_size: 10_000,
        },
    };
    search.wrap = false;
    search.focused = Some(kettle_core::SearchSpan {
        start: kettle_core::SearchPoint::new(-10_000, 0),
        end: kettle_core::SearchPoint::new(-10_000, 0),
    });
    search.background = Some(crate::search_input::BackgroundSearch {
        token,
        direction: kettle_core::SearchDirection::Forward,
        cursor: kettle_core::SearchPoint::new(-9_000, 0),
        edge: kettle_core::SearchPoint::new(23, 79),
        wrap_anchor: kettle_core::SearchPoint::new(-10_000, 1),
        wrapped: false,
        nearby: false,
        navigation: true,
        had_focus: true,
        output_drifted: false,
    });
    search.scan_token = Some(token);
    search.invalidate_stale_navigation(token);
    super::cancel_deferred_search_retry(&mut search);
    search.status = kettle_render::SearchStatus::Start;
    assert!(
        search.background.is_none(),
        "a newer boundary navigation must cancel the previous Next job"
    );
    assert!(search.focused.is_some());
}

#[test]
fn retained_wrapped_history_job_obeys_typing_deadline_under_output() {
    let now = std::time::Instant::now();
    let token = kettle_core::SearchScanToken {
        query_revision: 0,
        output_generation: 1,
        layout: kettle_core::SearchLayout {
            columns: 80,
            screen_lines: 24,
            history_size: 10_000,
        },
    };
    let mut search = crate::search_input::SearchState {
        unlimited_retry_at: Some(now + std::time::Duration::from_millis(500)),
        background: Some(crate::search_input::BackgroundSearch {
            token,
            direction: kettle_core::SearchDirection::Forward,
            cursor: kettle_core::SearchPoint::new(-10_000, 0),
            edge: kettle_core::SearchPoint::new(-1, 79),
            wrap_anchor: kettle_core::SearchPoint::new(0, 0),
            wrapped: true,
            nearby: false,
            navigation: false,
            had_focus: false,
            output_drifted: false,
        }),
        ..Default::default()
    };
    for generation in 2..7 {
        let current = kettle_core::SearchScanToken {
            output_generation: generation,
            ..token
        };
        super::continue_background_after_output(
            search.background.as_mut().unwrap(),
            current,
            -10_000,
            23,
            79,
        );
        assert!(!super::should_start_nearby_search(&search));
        assert!(!super::search_background_ready(&search, now));
    }
    assert!(super::search_background_ready(
        &search,
        now + std::time::Duration::from_millis(500)
    ));
    let job = search.background.unwrap();
    assert_eq!(job.cursor, kettle_core::SearchPoint::new(-10_000, 0));
    assert!(job.output_drifted);
    assert_eq!(
        super::finished_background_search(&job, now).0,
        kettle_render::SearchStatus::Searching
    );
}

fn assert_scrollback_search_survives_continuous_output(wrapped: bool) {
    use alacritty_terminal::{
        index::{Column, Line},
        vte::ansi::Processor,
    };
    use kettle_core::Dimensions as _;

    let (mux, panes) = title_test_tab_mux(1);
    let pane = panes[0];
    let mut ws = WindowState::new(1, mux);
    let mut parser: Processor = Default::default();
    {
        let mut term = ws.mux.panes[&pane].term.term.lock().unwrap();
        term.resize(kettle_core::term::TermSize::new(20, 24));
        term.grid_mut().update_history(10_000);
        // Six thousand rows of "plain", each edited while it is still on
        // screen: older history rows are stored apart and are not written
        // in place. Once all are printed, row `i` is `Line(i - 5_977)`.
        // Short soft-wrapped groups let the nearby range finish in one work
        // slice, and one row holds the needle.
        let target: i32 = if wrapped { -5_500 } else { -500 };
        for i in 0..6_000i32 {
            parser.advance(&mut *term, b"plain\r\n");
            let row = Line(term.grid().cursor.point.line.0 - 1);
            let line = i - 5_977;
            if line % 5 != 0 && line < 23 {
                term.grid_mut()[row][Column(19)]
                    .flags
                    .insert(kettle_core::Flags::WRAPLINE);
            }
            if line == target {
                for (column, ch) in "needle".chars().enumerate() {
                    term.grid_mut()[row][Column(column)].c = ch;
                }
            }
        }
        assert!(term.topmost_line().0 < -5_500);
        assert!(term.grid().row_end(Line(target - 1)).wraps);
        term.scroll_display(kettle_core::Scroll::Delta(4_000));
    }
    ws.search.open = true;
    ws.search.target_pane = Some(pane);
    ws.search.wrap = wrapped;
    ws.search.anchor = Some(kettle_core::SearchPoint::new(-4_000, 0));
    ws.search.editor.insert("needle", 1024);
    ws.search.unlimited_retry_at = Some(std::time::Instant::now());

    for generation in 1..=40 {
        {
            let mut term = ws.mux.panes[&pane].term.term.lock().unwrap();
            parser.advance(&mut *term, b"more output\r\n");
        }
        App::update_search_for_pane(&mut ws, pane, generation);
        if generation == 1 {
            assert_eq!(
                ws.search.typing_scanned_revision,
                Some(ws.search.revision),
                "the nearby range must finish without a work-budget yield"
            );
        }
        if let Some(found) = ws.search.focused {
            assert!(found.start.line < if wrapped { -5_400 } else { 0 });
            assert_eq!(ws.search.status, kettle_render::SearchStatus::Limited);
            return;
        }
    }
    panic!("continuous output starved the scrollback search (wrapped={wrapped})");
}

#[test]
fn review_regression_scrollback_search_advances_under_continuous_output() {
    assert_scrollback_search_survives_continuous_output(false);
}

#[test]
fn review_regression_scrollback_search_wraps_under_continuous_output() {
    assert_scrollback_search_survives_continuous_output(true);
}

#[test]
fn return_to_live_only_scrolls_the_clicked_pane() {
    use alacritty_terminal::vte::ansi::Processor;
    let (mux, panes) = title_test_tab_mux(2);
    let mut ws = WindowState::new(1, mux);
    for pane in &panes {
        let mut term = ws.mux.panes[pane].term.term.lock().unwrap();
        let mut parser: Processor = Default::default();
        parser.advance(&mut *term, "history\r\n".repeat(200).as_bytes());
        term.scroll_display(kettle_core::Scroll::Delta(30));
        assert!(term.grid().display_offset() > 0);
    }
    App::return_pane_to_live(&mut ws, panes[0]);
    assert_eq!(
        ws.mux.panes[&panes[0]]
            .term
            .term
            .lock()
            .unwrap()
            .grid()
            .display_offset(),
        0
    );
    assert!(
        ws.mux.panes[&panes[1]]
            .term
            .term
            .lock()
            .unwrap()
            .grid()
            .display_offset()
            > 0
    );
    assert!(ws.accessibility_pending);
}

#[test]
fn count_is_invalidated_by_edits_and_regex_control_is_a_shortcut() {
    let mut search = crate::search_input::SearchState::default();
    search.editor.insert("needle", 4096);
    assert_eq!(search.count_label(&EN_TEXT), "Counting\u{2026}");
    search.note_edit(std::time::Instant::now());
    assert!(search.count_scan.is_none());
    assert_eq!(
        super::search_bar_shortcut_kind(&kettle_config::Action::ToggleSearchRegex),
        super::SearchBarShortcut::Run
    );
    assert!(!super::search_bar_claims(
        &winit::keyboard::Key::Character("r".into()),
        if cfg!(target_os = "macos") {
            winit::keyboard::ModifiersState::SUPER | winit::keyboard::ModifiersState::ALT
        } else {
            winit::keyboard::ModifiersState::ALT
        },
        cfg!(target_os = "macos"),
        true,
        false
    ));
    let source = production_source();
    assert!(source.contains("Self::return_pane_to_live(ws, pane)"));
    assert!(source.contains("self.scrollback_pill_for(target, *pane, partition.terminal)"));
}

#[test]
fn review_regression_count_wakes_after_nearby_match_without_blinking() {
    use alacritty_terminal::vte::ansi::Processor;
    use std::time::{Duration, Instant};

    let (mux, panes) = title_test_tab_mux(1);
    let pane = panes[0];
    let mut ws = WindowState::new(1, mux);
    {
        let mut term = ws.mux.panes[&pane].term.term.lock().unwrap();
        let mut parser: Processor = Default::default();
        parser.advance(&mut *term, "needle ".repeat(1200).as_bytes());
    }
    ws.search.open = true;
    ws.search.target_pane = Some(pane);
    ws.search.editor.insert("needle", 4096);
    // Leave ample time for the first nearby scan on a loaded runner.
    ws.search
        .note_edit(Instant::now() + Duration::from_millis(100));
    let deadline = ws.search.typing_pause_until.unwrap();
    App::update_search_for_pane(&mut ws, pane, 0);
    assert_eq!(ws.search.status, kettle_render::SearchStatus::Match);
    assert!(ws.search.unlimited_retry_at.is_none());
    assert!(ws.search.background.is_none());
    assert!(!ws.search.count_scan.as_ref().unwrap().complete);
    assert_eq!(ws.search.count_label(&EN_TEXT), "Counting\u{2026}");
    assert_eq!(
        super::animation_wait(false, None, None),
        None,
        "blinking disabled"
    );
    assert_eq!(
        super::search_work_deadline(&ws.search, Instant::now()),
        Some(deadline)
    );
    std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
    for _ in 0..200 {
        let now = Instant::now();
        assert!(super::search_work_deadline(&ws.search, now).is_some_and(|at| at <= now));
        App::update_search_for_pane(&mut ws, pane, 0);
        if ws.search.count_scan.as_ref().unwrap().complete {
            break;
        }
    }
    let scan = ws.search.count_scan.as_ref().unwrap();
    assert!(scan.complete && !scan.limited);
    assert_eq!(scan.spans.len(), 1200);
    assert!(!ws.search.count_label(&EN_TEXT).contains("Counting"));
    assert_eq!(
        super::search_work_deadline(&ws.search, Instant::now()),
        None
    );
    ws.search.open = false;
    assert_eq!(
        super::search_work_deadline(&ws.search, Instant::now()),
        None
    );
}

#[test]
fn review_regression_regex_default_filters_text_and_preserves_altgr() {
    use kettle_config::{Key as KKey, Mods, Trigger};
    use winit::keyboard::{Key, ModifiersState as M};
    let bindings = kettle_config::keybinds::defaults();
    let key = Key::Character("r".into());
    let mods = if cfg!(target_os = "macos") {
        M::SUPER | M::ALT
    } else {
        M::ALT
    };
    let bound = super::resolve_keybind_action(&bindings, Some(&key), None, mods, None);
    assert!(matches!(bound, Some((_, Action::ToggleSearchRegex))));
    for (macos, windows, mods, configured_mods) in [
        (false, false, M::ALT, Mods::ALT),
        (false, true, M::ALT, Mods::ALT),
        (true, false, M::SUPER | M::ALT, Mods::SUPER | Mods::ALT),
    ] {
        let bindings = [(
            Trigger::new(configured_mods, KKey::Char('r')),
            Action::ToggleSearchRegex,
        )]
        .into_iter()
        .collect();
        let bound = super::resolve_keybind_action(&bindings, Some(&key), None, mods, None);
        assert!(matches!(bound, Some((_, Action::ToggleSearchRegex))));
        let accepted = crate::modal_input::accept_text(Some("r"), mods);
        assert_eq!(
            super::search_bar_text(accepted, mods, bound.is_some(), windows),
            None
        );
        assert!(!super::search_bar_claims(&key, mods, macos, true, false));
        assert_eq!(
            super::search_bar_shortcut_kind(&Action::ToggleSearchRegex),
            super::SearchBarShortcut::Run
        );
    }
    // Even a bound Ctrl+Alt chord must leave Windows AltGr composition intact.
    for mods in [M::CONTROL | M::ALT, M::CONTROL | M::ALT | M::SHIFT] {
        let composed = crate::modal_input::accept_text(Some("@"), mods);
        let typed = super::search_bar_text(composed, mods, true, true).unwrap();
        let mut editor = crate::search_input::SearchEditor::default();
        editor.type_text(typed, 4096);
        assert_eq!(editor.text(), "@");
    }
}

#[test]
fn review_regression_regex_shortcut_leaves_terminal_input_alone_when_search_is_closed() {
    let source = production_source();
    let body = source
        .split("fn chord_falls_through(")
        .nth(1)
        .and_then(|rest| rest.split("\n    }\n").next())
        .expect("shared native/control keyboard routing");
    let compact = body.split_whitespace().collect::<String>();
    assert!(
        compact.contains("!ws.search.open&&matches!(action,Action::ToggleSearchRegex)"),
        "the search-only shortcut must fall through before global dispatch"
    );
}

/// Closing the search lane gives each pane back only the rows resizes pushed
/// into its history while the lane was open. A plain resize would take back
/// as many as the lane is tall, pulling older rows over a screen whose prompt
/// sat above the lane and moving every line down. A focused result keeps its
/// first visible row: its pane takes back no more than it is scrolled up.
#[test]
fn closing_search_takes_back_only_what_the_lane_pushed() {
    use std::collections::HashMap;

    use super::{note_search_lane_resize, search_lane_history_pulls};

    // The lane's opening pushes nothing on pane 1 and two rows on pane 2; a
    // smaller window while it is open pushes three more on pane 1. A pane
    // opened under the lane has no record, a column change leaves one as it
    // was, and a resize after the lane closed is not the lane's.
    let mut records = HashMap::from([(1, 0), (2, 0), (3, 0)]);
    for (open, pane, pushed) in [
        (true, 1, Some(0)),
        (true, 2, Some(2)),
        (true, 1, Some(3)),
        (true, 4, Some(1)),
        (true, 3, None),
        (false, 2, Some(5)),
    ] {
        note_search_lane_resize(&mut records, open, pane, pushed);
    }
    assert_eq!(records, HashMap::from([(1, 3), (2, 2), (3, 0)]));

    let pushed = HashMap::from([(1, 2), (2, 0)]);
    assert_eq!(
        search_lane_history_pulls(pushed.clone(), Some(1), None),
        pushed
    );
    for (offset, pull) in [(0, 0), (1, 1), (2, 2), (9, 2)] {
        assert_eq!(
            search_lane_history_pulls(pushed.clone(), Some(1), Some(offset)),
            HashMap::from([(1, pull), (2, 0)]),
            "a focused result scrolled up {offset} rows"
        );
    }
    assert_eq!(
        search_lane_history_pulls(HashMap::new(), Some(3), Some(1)),
        HashMap::from([(3, 1)]),
        "a pane opened under the lane still keeps its focused result's row"
    );

    let src = include_str!("search.rs");
    let open = finding_body(src, "attach_search_to_pane");
    let seed = open
        .find("ws.search_lane_pushed = ws.mux.panes.keys().map(|&id| (id, 0)).collect();")
        .expect("a fresh open starts a record for every pane");
    assert!(
        seed < open.find("self.resize_all(ws);").unwrap(),
        "the records must exist before reserving the lane resizes the panes"
    );
    let resize = finding_body(include_str!("layout.rs"), "resize_all_pulling_history")
        .split_whitespace()
        .collect::<String>();
    assert!(
        resize.contains(
            "note_search_lane_resize(&mutws.search_lane_pushed,ws.search.open,id,\
             p.term.history_rows_pushed_by_last_resize(),);"
        ),
        "every pane resize while the lane is open adds to its record"
    );
    let close = finding_body(src, "close_search");
    assert!(
        close.contains("std::mem::take(&mut ws.search_lane_pushed)")
            && close.contains("self.resize_all_pulling_history(ws, &history_pulls);")
            && !close.contains("self.resize_all(ws);"),
        "closing gives back only what the lane pushed"
    );
    assert!(
        close.contains("(!term.mode().contains(kettle_core::TermMode::ALT_SCREEN))"),
        "a result on the alternate screen must not limit the primary screen's rows"
    );
}

#[test]
fn non_reflow_output_anchors_focused_match_and_clears_on_eviction_overwrite_or_alt_screen() {
    use alacritty_terminal::{
        index::{Column, Line},
        vte::ansi::Processor,
    };

    let (mux, panes) = title_test_tab_mux(1);
    let pane = panes[0];
    let mut ws = WindowState::new(1, mux);
    let mut parser: Processor = Default::default();
    {
        let mut term = ws.mux.panes[&pane].term.term.lock().unwrap();
        term.resize(kettle_core::term::TermSize::new(24, 10));
        term.grid_mut().update_history(50);
        parser.advance(&mut *term, "alpha\r\n".repeat(4).as_bytes());
        parser.advance(&mut *term, b"target_one\r\n");
        parser.advance(&mut *term, "omega\r\n".repeat(4).as_bytes());
        parser.advance(&mut *term, b"target_one\r\n");
    }
    ws.search.open = true;
    ws.search.target_pane = Some(pane);
    ws.search.editor.insert("target_one", 1024);
    ws.search.unlimited_retry_at = Some(std::time::Instant::now());

    App::update_search_for_pane(&mut ws, pane, 1);
    let initial = ws.search.focused.expect("initial focused match");
    assert_eq!(ws.search.revealed_focus, Some(initial));

    // Appending non-reflow lines pushes history up and shifts the match row negatively
    // while keeping focused and revealed_focus anchored without restarting the scan.
    {
        let mut term = ws.mux.panes[&pane].term.term.lock().unwrap();
        parser.advance(&mut *term, "trailing\r\n".repeat(3).as_bytes());
    }
    App::update_search_for_pane(&mut ws, pane, 2);
    let anchored = ws.search.focused.expect("anchored match after output");
    assert_eq!(anchored.start.line, initial.start.line - 3);
    assert_eq!(anchored.end.line, initial.end.line - 3);
    assert_eq!(ws.search.revealed_focus, Some(anchored));

    // Stepping during new live output continues from the anchored match.
    {
        let mut term = ws.mux.panes[&pane].term.term.lock().unwrap();
        parser.advance(&mut *term, b"more\r\n");
    }
    App::search_step_match_in(&mut ws, false);
    if ws.search.background.is_some() {
        App::update_search_for_pane(&mut ws, pane, 3);
    }
    let stepped = ws.search.focused.expect("stepped match");
    assert_ne!(stepped, anchored);

    // Overwriting the matched cells clears the stale anchor.
    {
        let mut term = ws.mux.panes[&pane].term.term.lock().unwrap();
        for (idx, ch) in "xxxxxxxxxx".chars().enumerate() {
            term.grid_mut()[Line(stepped.start.line)][Column(idx)].c = ch;
        }
    }
    App::update_search_for_pane(&mut ws, pane, 4);
    assert_ne!(ws.search.focused, Some(stepped));

    // Entering alt-screen discards primary-grid anchors.
    App::update_search_for_pane(&mut ws, pane, 5);
    {
        let mut term = ws.mux.panes[&pane].term.term.lock().unwrap();
        parser.advance(&mut *term, b"alt_needle\r\n");
    }
    ws.search.editor = crate::search_input::SearchEditor::default();
    ws.search.editor.insert("alt_needle", 1024);
    ws.search.note_edit(std::time::Instant::now());
    ws.search.unlimited_retry_at = Some(std::time::Instant::now());
    App::update_search_for_pane(&mut ws, pane, 6);
    assert!(ws.search.focused.is_some());
    {
        let mut term = ws.mux.panes[&pane].term.term.lock().unwrap();
        parser.advance(&mut *term, b"\x1b[?1049h\x1b[H");
    }
    App::update_search_for_pane(&mut ws, pane, 7);
    assert!(ws.search.focused.is_none());

    // Scrollback eviction clears the evicted primary-screen anchor.
    {
        let mut term = ws.mux.panes[&pane].term.term.lock().unwrap();
        parser.advance(&mut *term, b"\x1b[?1049l");
        parser.advance(&mut *term, b"evict_me\r\n");
    }
    ws.search.editor = crate::search_input::SearchEditor::default();
    ws.search.editor.insert("evict_me", 1024);
    ws.search.note_edit(std::time::Instant::now());
    ws.search.unlimited_retry_at = Some(std::time::Instant::now());
    App::update_search_for_pane(&mut ws, pane, 8);
    assert!(ws.search.focused.is_some());
    {
        let mut term = ws.mux.panes[&pane].term.term.lock().unwrap();
        parser.advance(&mut *term, "flood\r\n".repeat(80).as_bytes());
    }
    App::update_search_for_pane(&mut ws, pane, 9);
    assert!(ws.search.focused.is_none());
}

#[test]
fn collect_search_match_ticks_bounds_dedups_and_keeps_focused() {
    let mut spans = Vec::new();
    for line in -500..150 {
        spans.push(kettle_core::SearchSpan::new(
            kettle_core::SearchPoint::new(line, 0),
            kettle_core::SearchPoint::new(line, 3),
        ));
        // Duplicate same-row match should collapse into a single tick.
        if line % 7 == 0 {
            spans.push(kettle_core::SearchSpan::new(
                kettle_core::SearchPoint::new(line, 6),
                kettle_core::SearchPoint::new(line, 9),
            ));
        }
    }
    let focused = kettle_core::SearchSpan::new(
        kettle_core::SearchPoint::new(-37, 6),
        kettle_core::SearchPoint::new(-37, 9),
    );
    let ticks = super::redraw::collect_search_match_ticks(
        Some(&spans),
        true,
        &[],
        Some(focused),
        1_000,
        500,
    );
    assert_eq!(ticks.len(), kettle_render::MAX_SEARCH_MATCH_TICKS);
    assert!(ticks.windows(2).all(|w| w[0].row < w[1].row));
    assert!(
        ticks.contains(&kettle_render::SearchMatchTick {
            row: 1_000 + 500 - 37,
            focused: true,
        }),
        "focused match row must always survive bounded stride sampling"
    );
    assert_eq!(ticks.iter().filter(|t| t.focused).count(), 1);

    // Partial background count scans must preserve visible viewport match ticks.
    let old_scrollback = vec![kettle_core::SearchSpan::new(
        kettle_core::SearchPoint::new(-200, 0),
        kettle_core::SearchPoint::new(-200, 3),
    )];
    let viewport_hit = vec![kettle_core::SearchSpan::new(
        kettle_core::SearchPoint::new(2, 0),
        kettle_core::SearchPoint::new(2, 3),
    )];
    let merged = super::redraw::collect_search_match_ticks(
        Some(&old_scrollback),
        false,
        &viewport_hit,
        None,
        1_000,
        500,
    );
    assert_eq!(merged.len(), 2);
    assert!(merged.iter().any(|t| t.row == 1_502));
}

#[test]
fn search_step_match_in_anchored_fast_path_clears_stale_visible_and_preserves_focus() {
    use alacritty_terminal::vte::ansi::Processor;

    let (mux, panes) = title_test_tab_mux(1);
    let pane = panes[0];
    let mut ws = WindowState::new(1, mux);
    let mut parser: Processor = Default::default();
    {
        let mut term = ws.mux.panes[&pane].term.term.lock().unwrap();
        term.resize(kettle_core::term::TermSize::new(24, 10));
        term.grid_mut().update_history(50);
        parser.advance(&mut *term, b"hit_one\r\nalpha\r\nhit_one\r\n");
    }
    ws.search.open = true;
    ws.search.target_pane = Some(pane);
    ws.search.editor.insert("hit_one", 1024);
    ws.search.unlimited_retry_at = Some(std::time::Instant::now());
    App::update_search_for_pane(&mut ws, pane, 1);
    App::update_search_for_pane(&mut ws, pane, 1);
    ws.search.background = None;
    let first_focus = ws.search.focused.expect("initial focus");
    assert!(!ws.search.visible.is_empty());
    assert!(ws.search.visible_key.is_some());

    {
        let mut term = ws.mux.panes[&pane].term.term.lock().unwrap();
        parser.advance(&mut *term, b"more\r\nmore\r\n");
    }
    App::search_step_match_in(&mut ws, false);
    assert!(ws.search.visible_key.is_none());
    assert!(ws.search.visible.is_empty());
    while ws.search.background.is_some() {
        App::update_search_for_pane(&mut ws, pane, 2);
    }
    let next_focus = ws.search.focused.expect("stepped focus");
    assert_ne!(next_focus, first_focus);
}

/// A pane whose oldest line holds `needle`, under `lines` filler lines, and a
/// find bar that has searched for it and then asked for an older match
/// (Shift+Return), as C31's history search does.
fn deep_search_fixture(lines: usize) -> (WindowState, u64) {
    use alacritty_terminal::vte::ansi::Processor;

    let (mux, panes) = title_test_tab_mux(1);
    let pane = panes[0];
    let mut ws = WindowState::new(1, mux);
    {
        let mut term = ws.mux.panes[&pane].term.term.lock().unwrap();
        term.resize(kettle_core::term::TermSize::new(80, 24));
        term.grid_mut().update_history(lines + 100);
        let mut parser: Processor = Default::default();
        parser.advance(&mut *term, b"needle\r\n");
        parser.advance(&mut *term, "plain filler line\r\n".repeat(lines).as_bytes());
    }
    ws.search.open = true;
    ws.search.target_pane = Some(pane);
    ws.search.editor.insert("needle", 1024);
    ws.search.note_edit(std::time::Instant::now());
    App::update_search_for_pane_within(&mut ws, pane, 0, std::time::Duration::ZERO);
    App::search_step_match_in(&mut ws, true);
    (ws, pane)
}

/// Turns until the search focuses the oldest line, each given `budget`.
fn turns_to_oldest_line(ws: &mut WindowState, pane: u64, budget: std::time::Duration) -> usize {
    use kettle_core::Dimensions as _;

    for turn in 1..=10_000 {
        App::update_search_for_pane_within(ws, pane, 0, budget);
        let top = ws.mux.panes[&pane]
            .term
            .term
            .lock()
            .unwrap()
            .topmost_line()
            .0;
        if ws.search.focused.is_some_and(|span| span.start.line == top) {
            return turn;
        }
    }
    panic!("the search never reached the oldest line");
}

/// A turn scans history chunk after chunk until its budget is spent, instead
/// of one 1,000-line chunk per turn: with no budget it still scans one, so
/// the search always advances, and with an ample one it finishes at once.
#[test]
fn a_history_search_turn_scans_until_its_budget() {
    use std::time::Duration;

    let lines = 20_000;
    let (mut ws, pane) = deep_search_fixture(lines);
    let one_chunk_per_turn = turns_to_oldest_line(&mut ws, pane, Duration::ZERO);
    assert!(
        one_chunk_per_turn >= lines / 1_000,
        "{one_chunk_per_turn} turns"
    );

    let (mut ws, pane) = deep_search_fixture(lines);
    // One turn shows the viewport's highlights first; the next scans.
    assert!(turns_to_oldest_line(&mut ws, pane, Duration::from_secs(60)) <= 2);

    // The exact count, once typing pauses, gets a share of the same budget.
    let (mut ws, pane) = deep_search_fixture(lines);
    ws.search.typing_pause_until = None;
    App::update_search_for_pane_within(&mut ws, pane, 0, Duration::ZERO);
    let scan = ws.search.count_scan.as_ref().unwrap();
    assert!(!scan.complete, "one count step per turn without a budget");
    App::update_search_for_pane_within(&mut ws, pane, 0, Duration::from_secs(60));
    let scan = ws.search.count_scan.as_ref().unwrap();
    assert!(scan.complete && !scan.limited);
    assert_eq!(scan.spans.len(), 1);
}

/// With more history than a turn's budget covers, each turn returns soon
/// after the budget and leaves the rest of the search for later turns.
#[test]
fn a_history_search_turn_stops_at_its_budget() {
    use std::time::{Duration, Instant};

    let (mut ws, pane) = deep_search_fixture(300_000);
    for _ in 0..3 {
        let start = Instant::now();
        App::update_search_for_pane_within(&mut ws, pane, 0, super::SEARCH_TURN_BUDGET);
        let spent = start.elapsed();
        assert!(spent < Duration::from_millis(250), "{spent:?}");
    }
    assert!(ws.search.background.is_some(), "the search continues");
    assert!(ws.search.focused.is_none());
}
