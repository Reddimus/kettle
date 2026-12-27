/// Reset and Clear Scrollback change Kettle's terminal. They used to type
/// `ESC c` and `CSI 3 J` into the child, where zsh and bash read `ESC c` as
/// capitalize-word. Read-only still resets, as Terminator's Reset calls
/// `vte_terminal_reset`, which ignores `input-enabled`.
#[cfg(unix)]
#[test]
fn reset_and_clear_scrollback_change_the_terminal_not_the_child() {
    // One process prints the lines and then a marker with no newline, so
    // once the marker shows no output is still arriving. Lines typed into
    // `cat` would come back twice, as the line discipline's echo and as
    // `cat`'s copy, and Linux can interleave the two mid-line.
    let script = r#"i=0; while [ $i -lt 40 ]; do echo "line $i"; i=$((i+1)); done; printf lines-done; exec cat"#;
    let argv = ["/bin/sh".to_string(), "-c".to_string(), script.to_string()];
    let waker: kettle_core::Waker = Arc::new(|| {});
    let mut mux = Mux::new();
    mux.new_tab_with(&title_test_config(), 80, 24, 8, 16, waker, &argv, None)
        .expect("spawn the pane");
    let target = mux.active_focus().expect("target pane id");
    mux.panes.get_mut(&target).unwrap().read_only = true;
    assert!(
        wait_for_pane_screen(&mux, target, |text, history| {
            text.contains("lines-done") && history > 0
        }),
        "the shell did not print its lines"
    );
    let before = mux.panes[&target].term.screen_text(0).unwrap().text;

    super::apply_terminal_control(&mux, &[target], b"\x1b[3J");
    assert!(
        wait_for_pane_screen(&mux, target, |text, history| history == 0 && text == before),
        "Clear Scrollback must drop the history and keep the screen"
    );

    super::apply_terminal_control(&mux, &[target], b"\x1bc");
    assert!(
        wait_for_pane_screen(&mux, target, |text, _| !text.contains("line 39")),
        "Reset must clear the terminal"
    );

    // `cat`'s line discipline echoes any byte the child received, so the
    // controls would appear as `^[` before this marker.
    mux.panes[&target].term.write(b"after\n");
    assert!(wait_for_pane_screen(&mux, target, |text, _| text.contains("after")));
    let text = mux.panes[&target].term.screen_text(0).unwrap().text;
    assert!(
        !text.contains("^["),
        "a control reached the child: {text:?}"
    );
}

#[test]
fn single_group_edit_never_follows_focus_to_a_sibling() {
    let (mut mux, target, sibling) = title_test_split_mux();
    let mut edit = begin_title_edit(
        &mux,
        TitleEditScope::Group,
        GroupBulkScope::Single,
        "window",
    )
    .expect("group edit opens");
    edit.input = "fleet".into();

    assert!(mux.focus_pane(sibling), "focus drifted while edit was open");
    assert!(apply_mux_title_edit(&mut mux, &edit));
    assert_eq!(mux.panes[&target].group_name.as_deref(), Some("fleet"));
    assert_eq!(mux.panes[&sibling].group_name, None);

    let (mut mux, target, sibling) = title_test_split_mux();
    let mut edit = begin_title_edit(
        &mux,
        TitleEditScope::Group,
        GroupBulkScope::Single,
        "window",
    )
    .expect("group edit opens");
    edit.input = "dead-target-group".into();
    mux.panes.get_mut(&target).unwrap().closed = true;
    assert!(!mux.reap().mux_empty, "the sibling keeps the mux alive");
    assert_eq!(mux.active_focus(), Some(sibling));
    let mut open_edit = Some(edit.clone());
    assert!(clear_stale_title_edit(&mux, &mut open_edit));
    assert!(
        open_edit.is_none(),
        "a dead group target cannot retain its modal"
    );
    assert!(!apply_mux_title_edit(&mut mux, &edit));
    assert_eq!(mux.panes[&sibling].group_name, None);
}

#[test]
fn global_group_autoclean_keeps_foreign_members_and_clears_empty_scopes() {
    let scope = BroadcastScope::Group("fleet".into());
    let populated = HashSet::from(["fleet"]);
    assert!(
        !group_scope_is_globally_stale(true, &scope, &populated),
        "a member in another window keeps the process-wide group alive"
    );
    assert!(group_scope_is_globally_stale(true, &scope, &HashSet::new()));
    assert!(!group_scope_is_globally_stale(
        false,
        &scope,
        &HashSet::new()
    ));
    assert!(!group_scope_is_globally_stale(
        true,
        &BroadcastScope::All,
        &HashSet::new()
    ));

    let source = production_source();
    for owner in [
        "fn apply_title_edit(",
        "fn handle_action(",
        "fn redraw(",
        "fn about_to_wait_inner(",
    ] {
        let body = source
            .split(owner)
            .nth(1)
            .unwrap_or_else(|| panic!("{owner} must exist"));
        let end = body.find("\n    }\n").unwrap_or(body.len());
        assert!(
            body[..end].contains("self.hoover_groups(ws);"),
            "{owner} must globally clean group-name edits and completed pane/tab mutations"
        );
    }
    assert!(
        source.contains("drop(ws);\n            self.hoover_mapped_groups();"),
        "closing a whole window must clean scopes in the surviving windows"
    );
}

/// Both user-input paths have to cross the window boundary, not just the
/// keystroke one. A paste is user input under the same scope as a
/// keystroke, and `broadcast_paste_delivery` is just as window-local.
/// Unless the paste path walks the other windows too, a broadcast types
/// to the whole group but pastes to half of it.
#[test]
fn every_broadcast_input_ingress_crosses_the_window_boundary() {
    let src = production_source();
    for (path, entry) in [
        ("keystroke", "fn broadcast_input("),
        ("key event", "fn write_terminal_key_event("),
        ("text paste", "fn deliver_text_paste("),
        ("path paste", "fn deliver_path_paste("),
    ] {
        let body = src
            .split(entry)
            .nth(1)
            .unwrap_or_else(|| panic!("{path} path: {entry} not found"));
        let end = body.find("\n    }\n").unwrap_or(body.len());
        let body = &body[..end];
        assert!(
            body.contains("scope_crosses_windows") && body.contains("self.windows.values_mut()"),
            "the {path} path must walk the other windows when the scope \
                 reaches across them"
        );
    }
    // The paste needles now also pin the ordering contract: an active
    // broadcast must take its existing group path before either helper can
    // interpret the optional single-pane target.
    for (entry, targeted_delivery) in [
        ("deliver_text_paste", "paste_text_into_target"),
        ("deliver_path_paste", "paste_paths_into_target"),
    ] {
        let body = kettle_test_support::method_body(&src, entry);
        let broadcast = body
            .find("if ws.mux.is_broadcast_on()")
            .expect("paste delivery keeps broadcast semantics");
        let targeted = body
            .find(targeted_delivery)
            .expect("paste delivery has single-pane delivery");
        assert!(
            broadcast < targeted,
            "broadcast must branch before the pinned single-pane delivery"
        );
        for stale_focus_lookup in [".focused()", "focused_mode(ws)", "focused_argv()"] {
            assert!(
                !body.contains(stale_focus_lookup),
                "single-pane paste delivery must not resolve through {stale_focus_lookup}"
            );
        }
    }
    let dropped = src
        .split("WindowEvent::DroppedFile(path) => {")
        .nth(1)
        .and_then(|body| body.split("WindowEvent::Focused").next())
        .expect("dropped-file arm");
    assert!(
        dropped.contains("VideoPasteSource::Drop")
            && dropped.contains("self.paste_paths(ws, paths, true, video.flatten());"),
        "dropped files must use the same cross-window path fanout as clipboard files"
    );
    let clear_history = src
        .split("Action::ClearHistory => {")
        .nth(1)
        .and_then(|body| body.split("Action::Reset =>").next())
        .expect("ClearHistory arm");
    assert!(
        clear_history.contains("other.mux.foreign_target_ids(&scope)"),
        "broadcast-aware terminal actions must not stop at the source mux"
    );
}

#[test]
fn group_hoover_skips_the_common_case_before_allocating_names() {
    let src = production_source();
    let body = src
        .split("fn hoover_groups(")
        .nth(1)
        .and_then(|rest| rest.split("fn hoover_mapped_groups(").next())
        .expect("group hoover body");
    let guard = body
        .find("any_group_scope_needs_hoover")
        .expect("cheap guard");
    let scan = body.find("populated_groups").expect("group-name scan");
    assert!(guard < scan);
    assert!(src.contains("filter_map(|pane| pane.group_name.as_deref())"));
}

/// The group actions must actually GROUP, not just resolve to a name.
///
/// The config-side test proves `group_all` maps to `Action::GroupAll`; it
/// says nothing about what the dispatch does, so deleting or no-oping the
/// arm would leave it green. Building a real window needs a live App, so
/// the wiring is pinned here.
#[test]
fn the_group_all_actions_reach_a_dispatch_that_groups() {
    let src = production_source();
    let arm_head = [
        "Action::GroupAll | Action::Ungroup",
        "All | Action::ToggleGroupAll => {",
    ]
    .concat();
    let at = src
        .find(arm_head.as_str())
        .expect("GroupAll/UngroupAll/ToggleGroupAll must have a dispatch arm");
    let arm: String = src[at..].chars().take(2400).collect();
    assert!(
        arm.contains("p.set_group(group.clone());"),
        "the arm must write the group onto panes, not merely exist"
    );
    assert!(
        arm.contains("kettle_ui_group_all_name()"),
        "and use Terminator's own fixed name"
    );
    // Terminator's scope is its whole terminal collection, across windows.
    assert!(
        arm.contains("self.windows.values_mut()"),
        "grouping must reach every window, not just the focused one"
    );
    // The toggle asks the INVOKING pane, matching window.py:940-945.
    assert!(
        arm.contains("ws.mux.focused()"),
        "the toggle must test the focused pane, not the whole set"
    );
}

/// Drift guard on the pane count behind every close prompt: it decides
/// whether `ask-before-closing = multiple-terminals` fires at all, so
/// undercounting a nested split silently closes panes without asking.
#[test]
fn count_leaves_for_nested_splits() {
    use crate::mux::{Dir, Node};
    // Single leaf.
    let leaf = Node::Leaf(1);
    assert_eq!(leaf.leaf_ids().len(), 1);
    // Two-way split.
    let split = Node::Split {
        dir: Dir::Horizontal,
        ratio: 0.5,
        a: Box::new(Node::Leaf(1)),
        b: Box::new(Node::Leaf(2)),
    };
    assert_eq!(split.leaf_ids().len(), 2);
    // Three-way nested split (a is a split, b is a leaf).
    let nested = Node::Split {
        dir: Dir::Vertical,
        ratio: 0.5,
        a: Box::new(Node::Split {
            dir: Dir::Horizontal,
            ratio: 0.5,
            a: Box::new(Node::Leaf(1)),
            b: Box::new(Node::Leaf(2)),
        }),
        b: Box::new(Node::Leaf(3)),
    };
    assert_eq!(nested.leaf_ids().len(), 3);
    // Four-way (both a and b are splits).
    let four = Node::Split {
        dir: Dir::Horizontal,
        ratio: 0.5,
        a: Box::new(Node::Split {
            dir: Dir::Vertical,
            ratio: 0.5,
            a: Box::new(Node::Leaf(1)),
            b: Box::new(Node::Leaf(2)),
        }),
        b: Box::new(Node::Split {
            dir: Dir::Vertical,
            ratio: 0.5,
            a: Box::new(Node::Leaf(3)),
            b: Box::new(Node::Leaf(4)),
        }),
    };
    assert_eq!(four.leaf_ids().len(), 4);
}

#[test]
fn foreign_broadcast_scrolls_request_a_redraw() {
    let src = production_source();
    for (method, foreign, accepted) in [
        (
            "fn broadcast_input(",
            "broadcast_write_foreign_delivery(",
            "delivery.accepted",
        ),
        (
            "fn write_terminal_key_event(",
            "broadcast_encoded_foreign(",
            "foreign.accepted",
        ),
    ] {
        let body = src
            .split(method)
            .nth(1)
            .unwrap()
            .split("\n    }\n")
            .next()
            .unwrap();
        let tail = body.split(foreign).nth(1).unwrap();
        assert!(
            tail.contains("other.window")
                && tail.contains("request_redraw()")
                && tail.contains(accepted),
            "accepted foreign input that scrolls must repaint its window: {method}"
        );
    }
}

#[test]
fn finding_captured_input_survives_broadcast_change() {
    let body = finding_body(include_str!("paste.rs"), "deliver_queued_paste");
    assert!(
        body.contains("!matches!(content, QueuedPasteContent::Input { .. })"),
        "captured key recipients must bypass paste scope validation"
    );
}

#[test]
fn generated_tab_groups_are_unique_and_follow_reordered_tabs() {
    let tab = |pane| crate::mux::Tab {
        root: crate::mux::Node::Leaf(pane),
        focus: pane,
        title_override: None,
        zoomed: false,
        last_output_at: None,
        last_seen_at: None,
        bell: false,
        scaled_zoom_owner: false,
        generated_group_name: None,
        lanes: Default::default(),
    };
    let mut first = Mux::new();
    first.tabs = vec![tab(1), tab(2)];
    let mut second = Mux::new();
    second.tabs.push(tab(3));
    let mut populated = HashSet::from(["Tab 1".to_string()]);
    let name = super::generated_tab_group_name(&mut first.tabs[0], &populated);
    assert!(
        !populated.contains(&name),
        "generated names must avoid existing named groups"
    );
    populated.insert(name.clone());
    let other = super::generated_tab_group_name(&mut second.tabs[0], &populated);
    assert_ne!(
        name, other,
        "first tabs in different windows must not share a group"
    );
    assert!(first.move_active_tab(1));
    assert_eq!(
        super::generated_tab_group_name(&mut first.tabs[1], &populated),
        name,
        "toggling a reordered tab must use its original generated group"
    );
    let neighbor = super::generated_tab_group_name(&mut first.tabs[0], &populated);
    assert_ne!(neighbor, name);
}

#[test]
fn window_group_toggle_avoids_a_group_in_another_window() {
    let (mut other, panes) = title_test_tab_mux(1);
    other.panes.get_mut(&panes[0]).unwrap().group_name = Some("Window group 1".into());
    let windows = [(2, WindowState::new(2, other))].into();
    let mut ws = WindowState::new(1, title_test_tab_mux(2).0);
    super::toggle_group(&mut ws, &windows, false);
    let name = ws
        .mux
        .panes
        .values()
        .next()
        .unwrap()
        .group_name
        .as_deref()
        .unwrap();
    assert_ne!(name, "Window group 1");
    assert!(
        ws.mux
            .panes
            .values()
            .all(|p| p.group_name.as_deref() == Some(name))
    );
    super::toggle_group(&mut ws, &windows, false);
    assert!(ws.mux.panes.values().all(|p| p.group_name.is_none()));
}

#[test]
fn docking_a_tab_does_not_give_its_group_to_the_window_toggle() {
    let (mux, original) = title_test_tab_mux(1);
    let mut destination = WindowState::new(1, mux);
    let (mut mux, incoming) = title_test_tab_mux(2);
    mux.panes.get_mut(&incoming[0]).unwrap().group_name = Some("Window group 1".into());
    let mut windows = [(2, WindowState::new(2, mux))].into();
    super::toggle_group(&mut destination, &windows, false);
    super::toggle_group(&mut destination, &windows, false);

    let mut source = windows.remove(&2).unwrap();
    super::toggle_group(&mut source, &windows, false);
    source.mux.broadcast = BroadcastScope::Group("Window group 2".into());
    let moved = source.mux.detach_tab(0).unwrap();
    destination.mux.dock_tab(moved, 1);
    windows.insert(2, source);
    let scope = &windows[&2].mux.broadcast;
    assert_eq!(destination.mux.foreign_target_ids(scope), [incoming[0]]);
    assert!(destination.mux.focus_pane(original[0]));
    super::toggle_group(&mut destination, &windows, false);
    assert!(destination.mux.foreign_target_ids(scope).is_empty());
}

fn restore_group_window(window: crate::session::RestoreWindowRef<'_>) -> Mux {
    let mut mux = Mux::new();
    mux.generated_window_group = window.generated_window_group;
    let session = crate::session::Session {
        tabs: window.tabs.to_vec(),
        active: window.active,
        ..Default::default()
    };
    assert!(mux.restore(&session, &title_test_config(), 8, 16, &|| Arc::new(|| {})));
    mux
}

#[test]
fn window_toggle_recognizes_a_returning_group_member() {
    for (restore, reassigned) in [(false, false), (false, true), (true, true), (true, false)] {
        let mut ws = WindowState::new(1, title_test_tab_mux(1).0);
        let windows = Default::default();
        super::toggle_group(&mut ws, &windows, false);
        spawn_test_pane(&mut ws.mux, None);
        let mut other = title_test_tab_mux(1).0;
        other.dock_tab(ws.mux.detach_tab(0).unwrap(), 1);
        if reassigned {
            for name in ["custom", "Window group 1"] {
                name_focused_group(&mut other, name);
            }
        }
        if restore {
            let foreign = WindowState::new(2, other);
            let snapshot =
                App::snapshot_session(&ws, [&foreign].into_iter(), None, &Default::default())
                    .unwrap();
            let saved: crate::session::Session =
                serde_json::from_slice(&serde_json::to_vec(&snapshot).unwrap()).unwrap();
            let windows = saved.validated_restore_windows().unwrap();
            ws.mux = restore_group_window(windows[0]);
            other = restore_group_window(windows[1]);
        }
        ws.mux.dock_tab(other.detach_tab(1).unwrap(), 1);
        super::toggle_group(&mut ws, &windows, false);
        let expected = reassigned.then_some("Window group 2");
        assert!(
            ws.mux
                .panes
                .values()
                .all(|p| p.group_name.as_deref() == expected),
            "restore={restore}, reassigned={reassigned}"
        );
    }
}

#[test]
fn window_group_reserves_another_windows_empty_broadcast() {
    let mut other = WindowState::new(1, title_test_tab_mux(1).0);
    other.mux.autoclean_groups = false;
    other.mux.broadcast = BroadcastScope::Group("Window group 2".into());
    let mut ws = WindowState::new(2, title_test_tab_mux(1).0);
    super::toggle_group(&mut ws, &[(1, other)].into(), false);
    assert_eq!(
        ws.mux.focused().unwrap().group_name.as_deref(),
        Some("Window group 3")
    );
}

#[test]
fn a_moved_tab_cannot_claim_another_tabs_retained_broadcast() {
    for (move_split, already_empty) in [(true, true), (true, false), (false, false)] {
        let (mux, focused, _) = title_test_split_mux();
        let mut split = WindowState::new(1, mux);
        let windows = Default::default();
        super::toggle_group(&mut split, &windows, true);
        let name = split.mux.focused().unwrap().group_name.clone().unwrap();
        super::toggle_group(&mut split, &windows, true);

        let (mut other, panes) = title_test_tab_mux(1);
        let manual = panes[0];
        other.panes.get_mut(&manual).unwrap().group_name = Some(name.clone());
        let retain = |mux: &mut Mux| {
            mux.autoclean_groups = false;
            mux.broadcast = BroadcastScope::Group(name.clone());
            mux.panes.get_mut(&manual).unwrap().group_name = None;
        };
        if already_empty {
            retain(&mut other);
        }
        let (mut destination, mut source) = if move_split {
            (WindowState::new(2, other), split.mux)
        } else {
            (split, other)
        };
        destination.mux.dock_tab(source.detach_tab(0).unwrap(), 1);
        if !already_empty {
            retain(&mut destination.mux);
        }
        assert!(destination.mux.focus_pane(focused));
        super::toggle_group(&mut destination, &windows, true);
        assert_eq!(destination.mux.broadcast_target_ids(), [focused]);
    }
}

fn name_focused_group(mux: &mut Mux, name: &str) {
    let mut edit =
        begin_title_edit(mux, TitleEditScope::Group, GroupBulkScope::Single, "").unwrap();
    edit.input = name.into();
    assert!(apply_mux_title_edit(mux, &edit));
}

fn broadcast_focused_group(mux: &mut Mux) {
    mux.autoclean_groups = false;
    let (name, origin) = mux.focused().unwrap().group_membership().unwrap();
    mux.broadcast = BroadcastScope::Group(name.into());
    mux.broadcast_origin = origin;
}

#[test]
fn explicitly_naming_a_group_retires_its_shortcut_broadcast() {
    use GroupBulkScope::{Single, Tab, Window};
    for (bulk, recipients) in [(Single, 2), (Tab, 1), (Window, 1)] {
        let tab = bulk == Tab;
        let mut ws = WindowState::new(1, title_test_split_mux().0);
        let windows = Default::default();
        super::toggle_group(&mut ws, &windows, tab);
        broadcast_focused_group(&mut ws.mux);
        let mut edit = begin_title_edit(&ws.mux, TitleEditScope::Group, bulk, "").unwrap();
        edit.input = ws.mux.focused().unwrap().group_name.as_deref().unwrap().into();
        assert!(apply_mux_title_edit(&mut ws.mux, &edit));
        for pane in ws.mux.panes.values_mut() {
            pane.set_group(None);
        }
        super::toggle_group(&mut ws, &windows, tab);
        assert_eq!(ws.mux.broadcast_target_ids().len(), recipients);
    }
}

#[test]
fn a_manual_edit_preserves_broadcast_to_a_member_in_another_window() {
    for add_tab in [false, true] {
        let mut ws = WindowState::new(1, title_test_tab_mux(2).0);
        let mut other = WindowState::new(2, Mux::new());
        super::toggle_group(&mut ws, &Default::default(), false);
        broadcast_focused_group(&mut ws.mux);
        other.mux.dock_tab(ws.mux.detach_tab(1).unwrap(), 0);
        let mut windows = [(2, other)].into();
        let edit =
            begin_title_edit(&ws.mux, TitleEditScope::Group, GroupBulkScope::Single, "").unwrap();
        assert!(super::apply_mux_title_edit(
            &mut ws.mux,
            &edit,
            &mut windows
        ));
        if add_tab {
            spawn_test_pane(&mut ws.mux, None);
            super::toggle_group(&mut ws, &windows, false);
            assert_eq!(ws.mux.broadcast_target_ids().len(), 2);
            assert_eq!(
                windows[&2].mux.foreign_target_ids(&ws.mux.broadcast).len(),
                1
            );
        }
        let mut other = windows.remove(&2).unwrap();
        ws.mux.dock_tab(other.mux.detach_tab(0).unwrap(), 1);
        assert_eq!(ws.mux.broadcast_target_ids().len(), ws.mux.panes.len());
        super::toggle_group(&mut ws, &windows, false);
        assert_eq!(ws.mux.broadcast_target_ids().len(), 1);
        super::toggle_group(&mut ws, &windows, false);
        assert_eq!(ws.mux.broadcast_target_ids().len(), ws.mux.panes.len());
    }
}

#[test]
fn reassigning_the_last_moved_member_retires_the_original_windows_broadcast() {
    let mut source = WindowState::new(1, title_test_split_mux().0);
    super::toggle_group(&mut source, &Default::default(), true);
    broadcast_focused_group(&mut source.mux);
    spawn_test_pane(&mut source.mux, None);
    let mut dest = WindowState::new(2, Mux::new());
    dest.mux.dock_tab(source.mux.detach_tab(0).unwrap(), 0);
    let mut windows = [(1, source)].into();
    let mut edit =
        begin_title_edit(&dest.mux, TitleEditScope::Group, GroupBulkScope::Tab, "").unwrap();
    edit.input = dest.mux.focused().unwrap().group_name.as_deref().unwrap().into();
    assert!(super::apply_mux_title_edit(&mut dest.mux, &edit, &mut windows));
    for pane in dest.mux.panes.values_mut() {
        pane.set_group(None);
    }
    super::toggle_group(&mut dest, &windows, true);
    assert!(
        dest.mux
            .foreign_target_ids(&windows[&1].mux.broadcast)
            .is_empty()
    );
}

#[test]
fn a_manual_broadcast_cannot_follow_an_emptied_generated_group() {
    for (tab, moved) in [(true, true), (true, false), (false, false)] {
        let (mux, first, _) = title_test_split_mux();
        let mut source = WindowState::new(1, mux);
        super::toggle_group(&mut source, &Default::default(), tab);
        let name = source.mux.focused().unwrap().group_name.clone().unwrap();
        let manual = spawn_test_pane(&mut source.mux, None);
        name_focused_group(&mut source.mux, &name);
        broadcast_focused_group(&mut source.mux);
        for pane in source.mux.panes.values_mut() {
            pane.set_group(None);
        }
        if moved {
            let mut other = WindowState::new(2, Mux::new());
            other.mux.dock_tab(source.mux.detach_tab(0).unwrap(), 0);
            let windows = [(1, source)].into();
            super::toggle_group(&mut other, &windows, tab);
            assert!(
                other
                    .mux
                    .foreign_target_ids(&windows[&1].mux.broadcast)
                    .is_empty()
            );
        } else {
            assert!(source.mux.focus_pane(first));
            super::toggle_group(&mut source, &Default::default(), tab);
            assert!(source.mux.focus_pane(manual));
            assert_eq!(source.mux.broadcast_target_ids(), [manual]);
        }
    }
}

#[test]
fn window_toggle_respects_every_manual_claim_on_a_departed_group() {
    for (reassigned, retained) in [(false, false), (true, false), (true, true)] {
        let mut source = WindowState::new(1, title_test_tab_mux(if reassigned { 2 } else { 1 }).0);
        super::toggle_group(&mut source, &Default::default(), false);
        let mut other = Mux::new();
        spawn_test_pane(&mut source.mux, None);
        if reassigned {
            other.dock_tab(source.mux.detach_tab(0).unwrap(), 0);
            other.dock_tab(source.mux.detach_tab(0).unwrap(), 1);
            name_focused_group(&mut other, "custom");
            name_focused_group(&mut other, "Window group 1");
        } else {
            name_focused_group(&mut source.mux, "Window group 1");
            source.mux.active = 0;
            name_focused_group(&mut source.mux, "");
            other.dock_tab(source.mux.detach_tab(1).unwrap(), 0);
        }
        if retained {
            broadcast_focused_group(&mut other);
            name_focused_group(&mut other, "");
        }
        let windows = [(2, WindowState::new(2, other))].into();
        super::toggle_group(&mut source, &windows, false);
        let scope = BroadcastScope::Group("Window group 1".into());
        assert!(source.mux.foreign_target_ids(&scope).is_empty());
    }
}

#[test]
fn regrouping_a_split_tab_resumes_its_retained_broadcast() {
    let mut ws = WindowState::new(1, title_test_split_mux().0);
    let windows = Default::default();
    super::toggle_group(&mut ws, &windows, true);
    broadcast_focused_group(&mut ws.mux);
    super::toggle_group(&mut ws, &windows, true);
    assert_eq!(ws.mux.broadcast_target_ids().len(), 1);
    super::toggle_group(&mut ws, &windows, true);
    assert_eq!(ws.mux.broadcast_target_ids().len(), 2);

    super::toggle_group(&mut ws, &windows, true);
    spawn_test_pane(&mut ws.mux, None);
    let mut other = WindowState::new(2, title_test_tab_mux(1).0);
    other.mux.dock_tab(ws.mux.detach_tab(0).unwrap(), 1);
    ws.mux.dock_tab(other.mux.detach_tab(1).unwrap(), 1);
    super::toggle_group(&mut ws, &windows, true);
    assert_eq!(ws.mux.broadcast_target_ids().len(), 2);

    other.mux.dock_tab(ws.mux.detach_tab(1).unwrap(), 1);
    let windows = [(1, ws)].into();
    super::toggle_group(&mut other, &windows, true);
    let scope = &windows[&1].mux.broadcast;
    assert!(other.mux.foreign_target_ids(scope).is_empty());
    super::toggle_group(&mut other, &windows, true);
    assert_eq!(other.mux.foreign_target_ids(scope).len(), 2);

    let name = other.mux.focused().unwrap().group_name.clone().unwrap();
    name_focused_group(&mut other.mux, &name);
    let mut ws = windows.into_values().next().unwrap();
    ws.mux.dock_tab(other.mux.detach_tab(1).unwrap(), 1);
    super::toggle_group(&mut ws, &Default::default(), true);
    assert_eq!(ws.mux.broadcast_target_ids().len(), 1);
    super::toggle_group(&mut ws, &Default::default(), true);
    assert_eq!(ws.mux.broadcast_target_ids().len(), 2);
}

#[test]
fn tab_group_cannot_reclaim_an_empty_broadcast_or_another_tabs_group() {
    for same_window in [false, true] {
        let (mux, ids) = title_test_tab_mux(2);
        let mut ws = WindowState::new(1, mux);
        assert!(ws.mux.focus_pane(ids[0]));
        super::toggle_group(&mut ws, &Default::default(), true);
        let name = ws.mux.focused().unwrap().group_name.clone().unwrap();
        broadcast_focused_group(&mut ws.mux);
        super::toggle_group(&mut ws, &Default::default(), true);
        let mut other = WindowState::new(2, title_test_tab_mux(1).0);
        if same_window {
            ws.mux.panes.get_mut(&ids[1]).unwrap().group_name = Some(name.clone());
        } else {
            other.mux.autoclean_groups = false;
            other.mux.broadcast = BroadcastScope::Group(name.clone());
        }
        super::toggle_group(&mut ws, &[(2, other)].into(), true);
        assert_ne!(
            ws.mux.focused().unwrap().group_name.as_ref().unwrap(),
            &name
        );
    }
}

#[test]
fn a_manual_group_cannot_revive_a_cached_broadcast_name() {
    for tab_scope in [false, true] {
        let (mux, _, sibling) = title_test_split_mux();
        let mut ws = WindowState::new(1, mux);
        let mut other = WindowState::new(2, title_test_tab_mux(1).0);
        other.mux.broadcast = BroadcastScope::Group("Window group 1".into());
        let mut windows = [(2, other)].into();
        super::toggle_group(&mut ws, &windows, tab_scope);
        let name = ws.mux.focused().unwrap().group_name.clone().unwrap();
        super::toggle_group(&mut ws, &windows, tab_scope);
        windows.get_mut(&2).unwrap().mux.broadcast = BroadcastScope::Group(name.clone());
        name_focused_group(&mut ws.mux, &name);
        assert!(ws.mux.focus_pane(sibling));
        super::toggle_group(&mut ws, &windows, tab_scope);
        assert_ne!(ws.mux.panes[&sibling].group_name.as_ref().unwrap(), &name);
    }
}

#[test]
fn a_restored_window_can_clear_its_group_without_leaf_owners() {
    for (number, owner, partial) in [
        (1, "", false),
        (1, "", true),
        (3, r#","generated_window_group":3"#, false),
        (3, r#","generated_window_group":{"number":3,"owner":1}"#, false),
    ] {
        let group = format!("Window group {number}");
        let tab = serde_json::json!({"root":{"Leaf":{"cwd":null,"group":group}}});
        let mut tabs = vec![tab; 3];
        if partial {
            let missing = std::env::current_exe().unwrap().join("missing");
            tabs.push(serde_json::json!({"root":{"Leaf":{"group":group,"cmd":[missing]}}}));
        }
        let tabs = serde_json::Value::Array(tabs);
        let saved = format!(
            r#"{{"tabs":[],"active":0,"windows":[{{"tabs":{tabs}{owner}}}]}}"#
        );
        let session: crate::session::Session = serde_json::from_str(&saved).unwrap();
        let window = session.validated_restore_windows().unwrap()[0];
        let mut ws = WindowState::new(1, restore_group_window(window));
        assert_eq!(ws.mux.tabs.len(), 3);
        broadcast_focused_group(&mut ws.mux);
        let moved = ws.mux.tabs[2].focus;
        let mut other = WindowState::new(2, Mux::new());
        other.mux.dock_tab(ws.mux.detach_tab(2).unwrap(), 0);
        let windows = [(2, other)].into();
        super::toggle_group(&mut ws, &windows, false);
        assert!(ws.mux.panes.values().all(|p| p.group_name.is_none()));
        assert_eq!(ws.mux.broadcast_target_ids().len(), 1);
        super::toggle_group(&mut ws, &windows, false);
        assert_eq!(ws.mux.broadcast_target_ids().len(), 2, "{owner}");
        assert_eq!(windows[&2].mux.foreign_target_ids(&ws.mux.broadcast), [moved]);
    }
}

#[test]
fn a_mixed_legacy_window_keeps_its_broadcast_when_regrouped() {
    use crate::mux::GroupOrigin::{Manual, Window};
    use crate::session::WindowGroup;
    use serde_json::json;
    let member = json!({"root":{"Leaf":{"group":"Window group 1"}}});
    let missing = std::env::current_exe().unwrap().join("missing");
    let foreign = WindowGroup::Owned {
        number: 2,
        owner: 2,
    };
    let moved = json!({"group":foreign.name(),"departed_window_group":foreign});
    for (other, restored, origin) in [
        (json!({}), 3, Manual),
        (json!({"group":"other"}), 3, Manual),
        (json!({"cmd":[missing]}), 2, Manual),
        (moved, 3, Window(foreign)),
    ] {
        let mut window = json!({"tabs":[{"root":{"Leaf":other}}, member, member], "active":1});
        if origin == Window(foreign) {
            window["generated_window_group"] = json!({"number":1,"owner":1});
        }
        let session: crate::session::Session = serde_json::from_value(json!({
            "tabs":[], "active":0, "windows":[window]
        }))
        .unwrap();
        let window = session.validated_restore_windows().unwrap()[0];
        let mut ws = WindowState::new(1, restore_group_window(window));
        assert_eq!(ws.mux.tabs.len(), restored);
        broadcast_focused_group(&mut ws.mux);
        assert_eq!(ws.mux.broadcast_target_ids().len(), 2);
        let extra = if restored == 2 {
            spawn_test_pane(&mut ws.mux, None)
        } else {
            ws.mux.tabs[0].focus
        };
        assert!(ws.mux.panes[&extra].group_origin == origin);
        assert!(ws.mux.focus_pane(extra));
        super::toggle_group(&mut ws, &Default::default(), false);
        assert_eq!(ws.mux.broadcast_target_ids().len(), 3);
    }
}

#[test]
fn restored_window_toggle_distinguishes_generated_and_explicit_names() {
    for (cached, manual) in [(true, false), (false, true), (true, true)] {
        let mut source = WindowState::new(1, title_test_tab_mux(2).0);
        if cached {
            super::toggle_group(&mut source, &Default::default(), false);
        }
        if manual {
            let mut edit = begin_title_edit(
                &source.mux,
                TitleEditScope::Group,
                GroupBulkScope::Window,
                "",
            )
            .unwrap();
            edit.input = "Window group 1".into();
            assert!(apply_mux_title_edit(&mut source.mux, &edit));
        }
        let snapshot =
            App::snapshot_session(&source, std::iter::empty(), None, &Default::default()).unwrap();
        if manual {
            super::toggle_group(&mut source, &Default::default(), false);
            assert!(
                source
                    .mux
                    .panes
                    .values()
                    .all(|p| p.group_name.as_deref() == Some("Window group 2"))
            );
        }
        let saved: crate::session::Session =
            serde_json::from_slice(&serde_json::to_vec(&snapshot).unwrap()).unwrap();
        let windows = saved.validated_restore_windows().unwrap();
        let mut ws = WindowState::new(9, restore_group_window(windows[0]));
        if !manual {
            broadcast_focused_group(&mut ws.mux);
        }
        super::toggle_group(&mut ws, &Default::default(), false);
        let expected = manual.then_some("Window group 9");
        assert!(
            ws.mux
                .panes
                .values()
                .all(|p| p.group_name.as_deref() == expected)
        );
        if !manual {
            // Another window got the original sequence on restore.
            let mut other = WindowState::new(1, title_test_tab_mux(1).0);
            let mut restored = [(9, ws)].into();
            super::toggle_group(&mut other, &restored, false);
            ws = restored.remove(&9).unwrap();
            ws.mux.dock_tab(other.mux.detach_tab(0).unwrap(), 2);
            super::toggle_group(&mut ws, &Default::default(), false);
            assert_eq!(
                ws.mux.focused().unwrap().group_name.as_deref(),
                Some("Window group 1")
            );
        }
    }
}

#[test]
fn new_tab_joins_the_windows_active_group() {
    for moved in [false, true] {
        let mut ws = WindowState::new(1, title_test_tab_mux(1).0);
        let mut windows = Default::default();
        super::toggle_group(&mut ws, &windows, false);
        broadcast_focused_group(&mut ws.mux);
        spawn_test_pane(&mut ws.mux, None);
        if moved {
            let mut other = WindowState::new(2, Mux::new());
            other.mux.dock_tab(ws.mux.detach_tab(0).unwrap(), 0);
            windows.insert(2, other);
            spawn_test_pane(&mut ws.mux, None);
        }
        super::toggle_group(&mut ws, &windows, false);
        assert_eq!(ws.mux.broadcast_target_ids().len(), 2, "moved={moved}");
    }
}

#[test]
fn split_tab_keeps_cross_window_generated_tab_group() {
    let (mux, panes) = title_test_tab_mux(1);
    let mut ws = WindowState::new(1, mux);
    let empty = Default::default();
    super::toggle_group(&mut ws, &empty, true);
    let first_id = panes[0];
    let name = ws.mux.panes[&first_id].group_name.clone().unwrap();
    let (mut other_mux, other_panes) = title_test_tab_mux(1);
    other_mux.panes.get_mut(&other_panes[0]).unwrap().group_name = Some(name.clone());
    let mut other = WindowState::new(2, other_mux);
    other.mux.broadcast = BroadcastScope::Group(name.clone());
    let windows = [(2, other)].into();

    let new_id = spawn_test_pane(&mut ws.mux, Some(crate::mux::Dir::Vertical));

    super::toggle_group(&mut ws, &windows, true);
    assert_eq!(
        ws.mux.panes[&first_id].group_name.as_deref(),
        Some(name.as_str())
    );
    assert_eq!(
        ws.mux.panes[&new_id].group_name.as_deref(),
        Some(name.as_str())
    );
}
