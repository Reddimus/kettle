use super::*;
use crate::app::tests::{spawn_test_pane, title_test_split_mux};

const EN: kettle_i18n::Translator = kettle_i18n::Translator::new(kettle_i18n::Language::En);

fn feed(mux: &Mux, pane: u64, text: &str) {
    let mut term = mux.panes[&pane].term.term.lock().unwrap();
    term.resize(kettle_core::term::TermSize::new(100, 24));
    let mut parser: alacritty_terminal::vte::ansi::Processor = Default::default();
    parser.advance(&mut *term, text.as_bytes());
}

fn find(mux: &Mux, query: &str) -> Vec<GlobalSearchHit> {
    collect_window_search_hits(mux, query, kettle_config::SearchCaseSensitivity::Smart, &EN)
}

#[test]
fn reverse_scan_resumes_inside_one_dense_wrapped_line() {
    let mut mux = Mux::new();
    let pane = spawn_test_pane(&mut mux, None);
    feed(&mux, pane, &"a".repeat(9000));
    let hits = find(&mux, "a");
    assert_eq!(hits.first().map(|hit| hit.span.start.column), Some(99));
    let mut ws = WindowState::new(1, mux);
    ws.search.open = true;
    ws.search.target_pane = Some(pane);
    ws.search.regex = false;
    ws.search.editor.insert("a", 1024);
    ws.search.note_edit(std::time::Instant::now());
    ws.search.anchor = global_search_anchor(&ws, &hits, hits[0].clone(), &EN);
    assert_eq!(ws.search.anchor, Some(hits[0].span.start));
    for _ in 0..4 {
        App::update_search_for_pane(&mut ws, pane, 0);
    }
    assert_eq!(ws.search.focused, Some(hits[0].span));
}

#[test]
fn fitted_row_keeps_the_match_beside_its_location() {
    let mut mux = Mux::new();
    let pane = spawn_test_pane(&mut mux, None);
    let location = "build output log";
    mux.panes.get_mut(&pane).unwrap().title = location.into();
    feed(
        &mux,
        pane,
        &format!(
            "{}needle\r\n{}Needle tail\r\n{}NEEDLE",
            "x".repeat(65),
            "漢".repeat(33),
            "x".repeat(97)
        ),
    );
    let mut ws = WindowState::new(1, mux);
    ws.global_search_hits = find(&ws.mux, "needle");
    ws.global_search_input = Some(("needle".into(), 0));
    for (cell_width, hint) in [(8.0, location), (18.0, "")] {
        let cell = (cell_width, 16.0);
        let menu = open_picker_menu(
            &ws,
            &Config::default(),
            "",
            &EN,
            None,
            (800.0, 600.0),
            cell,
            cell,
            0.0,
        )
        .unwrap();
        let columns = kettle_render::menu::panel_columns(menu.panel_w_clamped, cell_width);
        assert_eq!(menu.rows.len(), 3);
        for (row, expected) in menu.rows.iter().zip(["NEEDLE", "Needle", "needle"]) {
            assert!(row.label.contains(expected), "{}", row.label);
            assert_eq!(row.hint, hint);
            assert_eq!(
                row.a11y_description.as_deref().unwrap_or(&row.hint),
                location
            );
            assert!(kettle_render::menu_row_chars(row) <= columns);
        }
    }
}

#[test]
fn focus_acknowledges_the_destination_and_only_reveals_hidden_siblings() {
    let (mut mux, visible, hidden) = title_test_split_mux();
    mux.toggle_zoom();
    assert_eq!(focus_global_search_hit(&mut mux, visible), Some(false));
    spawn_test_pane(&mut mux, None);
    mux.touch_tab_bell(hidden);
    assert!(mux.tabs[0].bell && mux.panes[&hidden].bell);
    assert_eq!(focus_global_search_hit(&mut mux, hidden), Some(true));
    assert_eq!(mux.active_focus(), Some(hidden));
    assert!(!mux.tabs[0].bell && !mux.panes[&hidden].bell);
    assert!(mux.tabs[0].last_seen_at.is_some());
    let source = crate::app::production_source();
    let activate = kettle_test_support::method_body(&source, "activate_global_search_hit");
    assert!(activate.contains("self.toggle_zoom_with_scale(ws, None);"));
}

#[test]
fn reflow_follows_a_unique_line_and_requires_reselection_for_duplicates() {
    for other in ["first", "second"] {
        let mut mux = Mux::new();
        let pane = spawn_test_pane(&mut mux, None);
        feed(
            &mux,
            pane,
            &format!("{other} needle\r\n{}\r\nsecond needle", "x".repeat(70)),
        );
        let hits = find(&mux, "needle");
        let mut ws = WindowState::new(1, mux);
        ws.mux.panes[&pane]
            .term
            .term
            .lock()
            .unwrap()
            .resize(kettle_core::term::TermSize::new(40, 24));
        ws.search.open = true;
        ws.search.target_pane = Some(pane);
        ws.search.editor.insert("needle", 1024);
        ws.search.note_edit(std::time::Instant::now());
        ws.search.anchor = global_search_anchor(&ws, &hits, hits[0].clone(), &EN);
        if other == "second" {
            assert!(ws.search.anchor.is_none());
        } else {
            App::update_search_for_pane(&mut ws, pane, 0);
            assert_eq!(
                ws.search.focused.unwrap().start,
                kettle_core::SearchPoint::new(3, 7)
            );
        }
    }
}

#[test]
fn prioritizing_the_focused_split_preserves_its_pane_number() {
    let (mut mux, first, second) = title_test_split_mux();
    for pane in [first, second] {
        mux.panes.get_mut(&pane).unwrap().title.clear();
        feed(&mux, pane, "needle");
    }
    assert!(mux.focus_pane(second));
    let hits = find(&mux, "needle");
    assert_eq!((hits[0].pane_id, hits[0].location.as_str()), (second, "#2"));
    assert_eq!((hits[1].pane_id, hits[1].location.as_str()), (first, "#1"));
}

#[test]
fn reflow_does_not_transfer_a_wrapped_suffix_to_another_line() {
    let mut mux = Mux::new();
    let pane = spawn_test_pane(&mut mux, None);
    feed(
        &mux,
        pane,
        &format!("{}needle\r\n{}needle", "x".repeat(100), "x".repeat(60)),
    );
    let hits = find(&mux, "needle");
    let hit = hits.iter().find(|hit| hit.snippet == "needle").unwrap();
    let mut ws = WindowState::new(1, mux);
    ws.search.editor.insert("needle", 1024);
    ws.mux.panes[&pane]
        .term
        .term
        .lock()
        .unwrap()
        .resize(kettle_core::term::TermSize::new(60, 24));
    assert!(global_search_anchor(&ws, &hits, hit.clone(), &EN).is_none());
}

#[test]
fn reflow_rejects_replaced_results_at_the_pane_limit() {
    for replacement in ["\r\nneedle", "\x1b[?2026h\r\nneedle"] {
        let mut mux = Mux::new();
        let pane = spawn_test_pane(&mut mux, None);
        feed(
            &mux,
            pane,
            &format!(
                "needle{}",
                "\r\nneedle extra".repeat(MAX_GLOBAL_SEARCH_HITS_PER_PANE - 1)
            ),
        );
        let hits = find(&mux, "needle");
        let hit = hits.last().unwrap();
        assert_eq!(hit.span.start.line, 0);
        let mut ws = WindowState::new(1, mux);
        ws.search.editor.insert("needle", 1024);
        let terminal = &mut ws.mux.panes.get_mut(&pane).unwrap().term;
        assert!(terminal.apply_local_output(replacement.as_bytes()));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while terminal
            .screen_text(0)
            .unwrap()
            .text
            .matches("needle")
            .count()
            <= MAX_GLOBAL_SEARCH_HITS_PER_PANE
        {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        terminal.resize(60, 24, 8, 16).unwrap();
        assert!(
            global_search_anchor(&ws, &hits, hit.clone(), &EN).is_none(),
            "{replacement:?}"
        );
    }
}

#[test]
fn an_overwritten_global_match_does_not_select_a_later_occurrence() {
    let mut mux = Mux::new();
    let pane = spawn_test_pane(&mut mux, None);
    feed(&mux, pane, "needle A");
    let hits = find(&mux, "needle");
    let mut ws = WindowState::new(1, mux);
    ws.search.editor.insert("needle", 1024);
    feed(&ws.mux, pane, "\rdone    \r\nneedle B\r\n");
    assert!(global_search_anchor(&ws, &hits, hits[0].clone(), &EN).is_none());
    let fresh = find(&ws.mux, "needle");
    assert_eq!(
        global_search_anchor(&ws, &fresh, fresh[0].clone(), &EN),
        Some(kettle_core::SearchPoint::new(1, 0))
    );
}
