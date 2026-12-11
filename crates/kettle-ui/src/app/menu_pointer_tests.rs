use super::*;
use std::time::{Duration, Instant};

fn leaf(label: &'static str, action: Action) -> ContextMenuItem {
    ContextMenuItem::Item {
        label,
        action,
        enabled: true,
    }
}

fn submenu(label: &str, action: Action) -> ContextMenuItem {
    ContextMenuItem::Submenu {
        label: label.into(),
        items: vec![leaf("First", action.clone()), leaf("Second", action)],
    }
}

fn state(items: Vec<ContextMenuItem>) -> ContextMenuState {
    ContextMenuState {
        origin: MenuOrigin::Other,
        anchor: (10.0, 10.0),
        anchor_scale: 1.0,
        items,
        highlight: 0,
        drill_stack: Vec::new(),
        scroll_offset: 0,
        typeahead_buf: String::new(),
        typeahead_until: None,
    }
}

/// Where a menu with 28 px rows goes; every case here has room for a row.
fn place(anchor: MenuAnchor, panel: (f32, f32), surface: (f32, f32)) -> MenuPlacement {
    place_context_menu(anchor, panel, surface, 28.0).expect("a row fits")
}

fn ms(millis: u64) -> Duration {
    Duration::from_millis(millis)
}

#[test]
fn hovering_a_plain_row_lights_it_and_enter_runs_it() {
    let mut menu = state(vec![
        leaf("Copy", Action::Copy),
        ContextMenuItem::Separator,
        leaf("Paste", Action::Paste),
    ]);
    let mut pointer = MenuPointer::default();
    let panels = [(10.0, 10.0, 160.0, 56.0)];
    let now = Instant::now();
    assert_eq!(
        menu_pointer_moved(
            &mut menu,
            &mut pointer,
            MenuHit::Row(2),
            &panels,
            (90.0, 50.0),
            now
        ),
        MenuHoverEffect::Redraw
    );
    assert_eq!(menu.highlight, 2);
    assert_eq!(menu_shown_highlight(&menu, &pointer), 2);
    assert_eq!(
        menu_pointer_moved(
            &mut menu,
            &mut pointer,
            MenuHit::Row(2),
            &panels,
            (91.0, 50.0),
            now + ms(16)
        ),
        MenuHoverEffect::None,
        "motion within the row repaints nothing"
    );
    assert!(matches!(
        menu_activate_click(&menu, &pointer),
        Some(ContextMenuClick::Action(Action::Paste))
    ));
    // The separator between them is part of the panel and changes nothing.
    assert_eq!(
        menu_pointer_moved(
            &mut menu,
            &mut pointer,
            MenuHit::Panel { parent_depth: None },
            &panels,
            (90.0, 36.0),
            now + ms(32)
        ),
        MenuHoverEffect::None
    );
    assert_eq!(menu.highlight, 2);
}

#[test]
fn arrows_skip_separators_and_wrap() {
    let menu = state(vec![
        leaf("Copy", Action::Copy),
        ContextMenuItem::Separator,
        leaf("Paste", Action::Paste),
    ]);
    let mut pointer = MenuPointer::default();
    assert_eq!(menu_step(&menu, &mut pointer, 1), 2);
    assert_eq!(menu_step(&menu, &mut pointer, -1), 2);
}

#[test]
fn a_menu_with_room_below_its_pointer_opens_there() {
    let placement = place(
        MenuAnchor::point(100.0, 120.0),
        (200.0, 300.0),
        (800.0, 600.0),
    );
    assert_eq!(placement.origin, (100.0, 120.0));
    assert_eq!(placement.max_h, None);
    // A pointer near the right edge moves the menu left to fit.
    let placement = place(
        MenuAnchor::point(700.0, 120.0),
        (200.0, 300.0),
        (800.0, 600.0),
    );
    assert_eq!(placement.origin, (596.0, 120.0));
}

#[test]
fn a_submenu_row_hover_reaches_its_submenu() {
    let mut menu = state(vec![
        leaf("Paste", Action::Paste),
        submenu("Split", Action::SplitRight),
    ]);
    let mut pointer = MenuPointer::default();
    let panels = [(10.0, 10.0, 160.0, 48.0)];
    let t0 = Instant::now();
    // However long the open waits, a pointer resting on the row gets there.
    let opened = (0..=10).any(|step| {
        menu_pointer_moved(
            &mut menu,
            &mut pointer,
            MenuHit::Row(1),
            &panels,
            (90.0, 40.0),
            t0 + ms(100 * step),
        ) == MenuHoverEffect::OpenSubmenu(1)
    });
    assert!(opened);
}

/// Three submenu rows 24 px tall in a panel at (10, 10), Split's open
/// beside it, and the pointer resting on Split.
struct Cascade {
    menu: ContextMenuState,
    pointer: MenuPointer,
    panels: [kettle_render::Rect4; 2],
    t0: Instant,
}

impl Cascade {
    /// `left` puts the submenu on the parent's left, as it flips at the
    /// window's right edge.
    fn new(left: bool) -> Self {
        let (root, child) = if left {
            ((200.0, 10.0, 160.0, 72.0), (40.0, 10.0, 160.0, 96.0))
        } else {
            ((10.0, 10.0, 160.0, 72.0), (170.0, 10.0, 160.0, 96.0))
        };
        let mut menu = state(vec![
            submenu("Split", Action::SplitRight),
            submenu("Pane", Action::ClosePane),
            submenu("Tab", Action::CloseTab),
        ]);
        assert!(menu.enter_submenu(0));
        let mut cascade = Self {
            menu,
            pointer: MenuPointer::default(),
            panels: [root, child],
            t0: Instant::now(),
        };
        let on_split = cascade.at(left, 90.0, 22.0);
        assert_eq!(
            cascade.hover(MenuHit::ParentRow { depth: 0, index: 0 }, on_split, 0),
            MenuHoverEffect::None,
            "the pointer rests on the open row"
        );
        cascade
    }

    /// `(x, y)` measured from the root's left edge, mirrored for a
    /// submenu on the left.
    fn at(&self, left: bool, x: f32, y: f32) -> (f32, f32) {
        if left { (370.0 - x, y) } else { (x, y) }
    }

    fn hover(&mut self, hit: MenuHit, at: (f32, f32), after: u64) -> MenuHoverEffect {
        menu_pointer_moved(
            &mut self.menu,
            &mut self.pointer,
            hit,
            &self.panels,
            at,
            self.t0 + ms(after),
        )
    }

    fn split_still_open(&self) -> bool {
        self.menu.drill_stack.len() == 1 && self.menu.drill_stack[0].highlight == 0
    }
}

#[test]
fn a_submenu_opens_only_after_the_pointer_rests_on_its_row() {
    let t0 = Instant::now();
    let mut menu = state(vec![
        leaf("Paste", Action::Paste),
        submenu("Split", Action::SplitRight),
    ]);
    let mut pointer = MenuPointer::default();
    let panels = [(10.0, 10.0, 160.0, 48.0)];
    let mut hover = |menu: &mut ContextMenuState, hit, at, after| {
        menu_pointer_moved(menu, &mut pointer, hit, &panels, at, t0 + ms(after))
    };
    // Passing over Split on the way down lights it, opens nothing.
    assert_eq!(
        hover(&mut menu, MenuHit::Row(1), (90.0, 40.0), 0),
        MenuHoverEffect::Redraw,
        "the row lights at once, but its submenu waits"
    );
    assert_eq!(menu.highlight, 1);
    assert_eq!(
        hover(&mut menu, MenuHit::Row(1), (91.0, 41.0), 150),
        MenuHoverEffect::None
    );
    assert!(menu.drill_stack.is_empty());
    // At rest for the dwell, the scheduler's look opens it.
    assert_eq!(
        hover(&mut menu, MenuHit::Row(1), (91.0, 41.0), 200),
        MenuHoverEffect::OpenSubmenu(1)
    );
    // Leaving the row before the dwell ends opens nothing.
    let mut menu = state(vec![
        leaf("Paste", Action::Paste),
        submenu("Split", Action::SplitRight),
    ]);
    assert_ne!(
        hover(&mut menu, MenuHit::Row(1), (90.0, 40.0), 1000),
        MenuHoverEffect::OpenSubmenu(1)
    );
    assert_eq!(
        hover(&mut menu, MenuHit::Row(0), (90.0, 20.0), 1100),
        MenuHoverEffect::Redraw
    );
    assert_eq!(
        hover(&mut menu, MenuHit::Row(0), (90.0, 20.0), 1400),
        MenuHoverEffect::None
    );
    assert_eq!(menu.highlight, 0);
}

#[test]
fn crossing_parent_rows_toward_the_open_submenu_keeps_it() {
    for left in [false, true] {
        let mut cascade = Cascade::new(left);
        // Diagonally down toward the submenu's lower part, over Pane and
        // Tab: the path the audit's probe took to land on Tab.
        for (step, (x, y, index)) in [(120.0, 36.0, 1), (145.0, 52.0, 1), (160.0, 70.0, 2)]
            .into_iter()
            .enumerate()
        {
            let at = cascade.at(left, x, y);
            let after = 16 * (step as u64 + 1);
            assert_eq!(
                cascade.hover(MenuHit::ParentRow { depth: 0, index }, at, after),
                MenuHoverEffect::None,
                "left {left}, step {step}"
            );
            assert!(cascade.split_still_open(), "left {left}, step {step}");
        }
        // Into the submenu: its rows take the hover, Split stays.
        let inside = cascade.at(left, 180.0, 76.0);
        cascade.hover(MenuHit::Row(1), inside, 64);
        assert!(cascade.split_still_open(), "left {left}");
        assert_eq!(cascade.menu.highlight, 1, "left {left}");
    }
}

#[test]
fn leaving_the_aim_switches_immediately_and_opens_after_warm_dwell() {
    let mut cascade = Cascade::new(false);
    // Straight down onto Pane: away from the submenu, so it closes and
    // highlights Pane at once without stalling behind the cursor.
    let pane = MenuHit::ParentRow { depth: 0, index: 1 };
    assert_eq!(
        cascade.hover(pane, (90.0, 44.0), 10),
        MenuHoverEffect::Redraw
    );
    assert!(cascade.menu.drill_stack.is_empty());
    assert_eq!(cascade.menu.highlight, 1);
    // Still before the warm dwell: no submenu yet.
    assert_eq!(
        cascade.hover(MenuHit::Row(1), (90.0, 44.0), 10 + 74),
        MenuHoverEffect::None
    );
    // After the warm dwell, Pane opens its submenu promptly.
    assert_eq!(
        cascade.hover(MenuHit::Row(1), (90.0, 44.0), 10 + 75),
        MenuHoverEffect::OpenSubmenu(1)
    );
}

#[test]
fn rapid_vertical_sweep_across_submenus_tracks_every_row_without_lag() {
    let mut menu = state(vec![
        submenu("Split", Action::SplitRight),
        submenu("Pane", Action::ClosePane),
        submenu("Tab", Action::CloseTab),
        submenu("Window", Action::NewWindow),
        submenu("Title", Action::EditPaneTitle),
        submenu("Group", Action::NewTab),
    ]);
    assert!(menu.enter_submenu(0));
    let mut pointer = MenuPointer::default();
    let root = (10.0, 10.0, 160.0, 144.0);
    let child = (170.0, 10.0, 160.0, 96.0);
    let panels_open = [root, child];
    let panels_root = [root];
    let t0 = Instant::now();
    // Start on the open Split row, then sweep rapidly down every 16 ms.
    assert_eq!(
        menu_pointer_moved(
            &mut menu,
            &mut pointer,
            MenuHit::ParentRow { depth: 0, index: 0 },
            &panels_open,
            (90.0, 22.0),
            t0
        ),
        MenuHoverEffect::None
    );
    for (step, row) in (1..6).enumerate() {
        let hit = if menu.drill_stack.is_empty() {
            MenuHit::Row(row)
        } else {
            MenuHit::ParentRow {
                depth: 0,
                index: row,
            }
        };
        let panels = if menu.drill_stack.is_empty() {
            &panels_root[..]
        } else {
            &panels_open[..]
        };
        let y = 22.0 + 24.0 * row as f32;
        assert_eq!(
            menu_pointer_moved(
                &mut menu,
                &mut pointer,
                hit,
                panels,
                (90.0, y),
                t0 + ms(16 * (step as u64 + 1)),
            ),
            MenuHoverEffect::Redraw,
            "row {row} must highlight immediately with zero lag"
        );
        assert!(
            menu.drill_stack.is_empty(),
            "fast sweep must not strobe intermediate submenus at row {row}"
        );
        assert_eq!(menu.highlight, row);
    }
    // Pausing on the final row opens its submenu after the warm dwell.
    let land = 16 * 5;
    assert_eq!(
        menu_pointer_moved(
            &mut menu,
            &mut pointer,
            MenuHit::Row(5),
            &panels_root,
            (90.0, 142.0),
            t0 + ms(land + 75),
        ),
        MenuHoverEffect::OpenSubmenu(5)
    );
}

#[test]
fn turning_away_after_aiming_and_crossing_a_separator_never_resets_the_wait() {
    let mut cascade = Cascade::new(false);
    let pane = MenuHit::ParentRow { depth: 0, index: 1 };
    let tab = MenuHit::ParentRow { depth: 0, index: 2 };
    // Start diagonally aiming toward Split's submenu.
    assert_eq!(
        cascade.hover(pane, (120.0, 36.0), 16),
        MenuHoverEffect::None
    );
    assert!(cascade.split_still_open());
    // One jitter frame off-aim stays within the brief stray grace.
    assert_eq!(
        cascade.hover(pane, (120.0, 44.0), 32),
        MenuHoverEffect::None
    );
    assert!(cascade.split_still_open());
    // Crossing a parent separator (`Panel { parent_depth: Some(0) }`) must NOT wipe the pending switch timer.
    assert_eq!(
        cascade.hover(
            MenuHit::Panel {
                parent_depth: Some(0)
            },
            (120.0, 48.0),
            48
        ),
        MenuHoverEffect::None
    );
    assert!(cascade.split_still_open());
    // Past SUBMENU_STRAY_GRACE (45 ms from t=32), Tab takes over immediately.
    assert_eq!(
        cascade.hover(tab, (120.0, 60.0), 32 + 45),
        MenuHoverEffect::Redraw
    );
    assert!(cascade.menu.drill_stack.is_empty());
    assert_eq!(cascade.menu.highlight, 2);
}

#[test]
fn resting_on_a_panel_divider_after_aiming_expires_switch_without_spinning() {
    let mut cascade = Cascade::new(false);
    let pane = MenuHit::ParentRow { depth: 0, index: 1 };
    assert_eq!(
        cascade.hover(pane, (120.0, 36.0), 16),
        MenuHoverEffect::None
    );
    assert!(cascade.pointer.deadline().is_some());
    // Move onto a parent divider / margin and stay still until the switch is due.
    assert_eq!(
        cascade.hover(
            MenuHit::Panel {
                parent_depth: Some(0)
            },
            (120.0, 48.0),
            32
        ),
        MenuHoverEffect::None
    );
    assert!(cascade.split_still_open());
    assert_eq!(
        cascade.hover(
            MenuHit::Panel {
                parent_depth: Some(0)
            },
            (120.0, 48.0),
            16 + 150
        ),
        MenuHoverEffect::Redraw
    );
    assert!(cascade.menu.drill_stack.is_empty());
    assert_eq!(
        cascade.pointer.deadline(),
        None,
        "expired switch must be consumed so about_to_wait does not spin"
    );
}

#[test]
fn resting_on_nested_parent_divider_closes_only_child_submenu() {
    let mut menu = state(vec![ContextMenuItem::Submenu {
        label: "Preferences".into(),
        items: vec![
            submenu("Scrollbar", Action::Paste),
            submenu("Bell", Action::Copy),
            ContextMenuItem::Separator,
            leaf("Auto-copy", Action::SelectAll),
        ],
    }]);
    assert!(menu.enter_submenu(0));
    assert!(menu.enter_submenu(0));
    let mut pointer = MenuPointer::default();
    let panels = [
        (10.0, 10.0, 160.0, 48.0),
        (170.0, 10.0, 160.0, 96.0),
        (330.0, 10.0, 160.0, 72.0),
    ];
    let t0 = Instant::now();
    // On Preferences > Scrollbar, aim diagonally across Bell, then stop on
    // Preferences's separator (depth 1).
    assert_eq!(
        menu_pointer_moved(
            &mut menu,
            &mut pointer,
            MenuHit::ParentRow { depth: 1, index: 0 },
            &panels,
            (250.0, 22.0),
            t0
        ),
        MenuHoverEffect::None
    );
    assert_eq!(
        menu_pointer_moved(
            &mut menu,
            &mut pointer,
            MenuHit::ParentRow { depth: 1, index: 1 },
            &panels,
            (280.0, 36.0),
            t0 + ms(16)
        ),
        MenuHoverEffect::None
    );
    assert_eq!(
        menu_pointer_moved(
            &mut menu,
            &mut pointer,
            MenuHit::Panel {
                parent_depth: Some(1)
            },
            &panels,
            (280.0, 62.0),
            t0 + ms(32)
        ),
        MenuHoverEffect::None
    );
    assert_eq!(
        menu_pointer_moved(
            &mut menu,
            &mut pointer,
            MenuHit::Panel {
                parent_depth: Some(1)
            },
            &panels,
            (280.0, 62.0),
            t0 + ms(16 + 150)
        ),
        MenuHoverEffect::Redraw
    );
    // Scrollbar closed, but Preferences (depth 1) stayed open.
    assert_eq!(menu.drill_stack.len(), 1);
    assert_eq!(pointer.deadline(), None);
}

#[test]
fn reaching_active_submenu_separator_clears_switch_without_closing() {
    let mut cascade = Cascade::new(false);
    let pane = MenuHit::ParentRow { depth: 0, index: 1 };
    assert_eq!(
        cascade.hover(pane, (120.0, 36.0), 16),
        MenuHoverEffect::None
    );
    assert!(cascade.pointer.deadline().is_some());
    assert_eq!(
        cascade.hover(MenuHit::Panel { parent_depth: None }, (180.0, 36.0), 32),
        MenuHoverEffect::None
    );
    assert_eq!(cascade.pointer.deadline(), None);
    assert!(cascade.split_still_open());
}

#[test]
fn moderate_diagonal_glide_with_small_dx_keeps_submenu_open() {
    let mut cascade = Cascade::new(false);
    let split = MenuHit::ParentRow { depth: 0, index: 0 };
    let pane = MenuHit::ParentRow { depth: 0, index: 1 };
    // ~51 deg diagonal glide at 120 Hz: dx = +2.0, dy = +2.5 across row seam.
    assert_eq!(
        cascade.hover(split, (146.0, 30.0), 8),
        MenuHoverEffect::None
    );
    assert_eq!(
        cascade.hover(split, (148.0, 32.5), 16),
        MenuHoverEffect::None
    );
    assert_eq!(
        cascade.hover(pane, (150.0, 35.0), 24),
        MenuHoverEffect::None
    );
    assert!(cascade.split_still_open());
}

#[test]
fn integer_stair_step_diagonal_crossing_row_seam_keeps_submenu_open() {
    let mut cascade = Cascade::new(false);
    let split = MenuHit::ParentRow { depth: 0, index: 0 };
    let pane = MenuHit::ParentRow { depth: 0, index: 1 };
    // Start on Split, move diagonally in 1 px integer steps, then cross the
    // row seam onto Pane with a single-axis (0, +1) packet.
    assert_eq!(cascade.hover(split, (91.0, 22.0), 1), MenuHoverEffect::None);
    assert_eq!(cascade.hover(split, (92.0, 23.0), 2), MenuHoverEffect::None);
    assert_eq!(cascade.hover(split, (93.0, 23.0), 3), MenuHoverEffect::None);
    assert_eq!(cascade.hover(split, (94.0, 24.0), 4), MenuHoverEffect::None);
    assert_eq!(cascade.hover(pane, (94.0, 25.0), 5), MenuHoverEffect::None);
    assert!(cascade.split_still_open());
}

#[test]
fn high_rate_small_delta_vertical_motion_beside_submenu_does_not_latch_aim() {
    let mut cascade = Cascade::new(false);
    let split = MenuHit::ParentRow { depth: 0, index: 0 };
    let pane = MenuHit::ParentRow { depth: 0, index: 1 };
    // Rest near the right edge of Split, then sweep down in 1000 Hz steps
    // (dy = 1.5, dx = 0.2) onto Pane.
    assert_eq!(
        cascade.hover(split, (150.0, 16.0), 1),
        MenuHoverEffect::None
    );
    cascade.pointer.cancel_pending();
    for (step, (x, y)) in [(150.2, 17.5), (150.4, 19.0), (150.6, 20.5), (150.8, 22.0)]
        .into_iter()
        .enumerate()
    {
        assert_eq!(
            cascade.hover(split, (x, y), 2 + step as u64),
            MenuHoverEffect::None
        );
    }
    assert_eq!(
        cascade.hover(pane, (151.0, 23.5), 6),
        MenuHoverEffect::Redraw
    );
    assert!(cascade.menu.drill_stack.is_empty());
    assert_eq!(cascade.menu.highlight, 1);
}

#[test]
fn reversing_onto_trail_anchor_does_not_latch_aim() {
    assert!(!aims_at(
        (120.0, 36.0),
        (120.0, 36.0),
        (170.0, 10.0, 160.0, 96.0)
    ));
}

#[test]
fn steep_diagonal_aim_into_tall_submenu_keeps_it_open() {
    let mut menu = state(vec![
        submenu("Split", Action::SplitRight),
        submenu("Pane", Action::ClosePane),
    ]);
    assert!(menu.enter_submenu(0));
    let mut pointer = MenuPointer::default();
    let panels = [(10.0, 10.0, 160.0, 72.0), (170.0, 10.0, 160.0, 400.0)];
    let t0 = Instant::now();
    assert_eq!(
        menu_pointer_moved(
            &mut menu,
            &mut pointer,
            MenuHit::ParentRow { depth: 0, index: 0 },
            &panels,
            (140.0, 22.0),
            t0
        ),
        MenuHoverEffect::None
    );
    assert_eq!(
        menu_pointer_moved(
            &mut menu,
            &mut pointer,
            MenuHit::ParentRow { depth: 0, index: 1 },
            &panels,
            (146.0, 52.0),
            t0 + ms(16)
        ),
        MenuHoverEffect::None
    );
    assert_eq!(menu.drill_stack.len(), 1);
}

#[test]
fn resting_on_another_parent_row_switches_to_it() {
    let mut cascade = Cascade::new(false);
    let pane = MenuHit::ParentRow { depth: 0, index: 1 };
    // Heading for the submenu, then stopping on Pane.
    assert_eq!(
        cascade.hover(pane, (120.0, 36.0), 16),
        MenuHoverEffect::None
    );
    assert_eq!(
        cascade.hover(pane, (120.0, 36.0), 16 + 149),
        MenuHoverEffect::None
    );
    assert!(cascade.split_still_open());
    assert_eq!(
        cascade.hover(pane, (120.0, 36.0), 16 + 150),
        MenuHoverEffect::OpenSubmenu(1)
    );
    assert!(cascade.menu.drill_stack.is_empty());
}

#[test]
fn vertical_jitter_across_parent_rows_does_not_hold_aim_open() {
    let mut cascade = Cascade::new(false);
    let pane = MenuHit::ParentRow { depth: 0, index: 1 };
    // Near the right side of the parent menu, a steep vertical descent with
    // small horizontal trackpad drift (4 px right, 24 px down) is still vertical.
    assert_eq!(
        cascade.hover(MenuHit::ParentRow { depth: 0, index: 0 }, (150.0, 22.0), 5),
        MenuHoverEffect::None
    );
    assert_eq!(
        cascade.hover(pane, (154.0, 46.0), 16),
        MenuHoverEffect::Redraw
    );
    assert!(cascade.menu.drill_stack.is_empty());
    assert_eq!(cascade.menu.highlight, 1);
}

#[test]
fn a_waiting_submenu_wakes_the_scheduler_and_keys_skip_the_wait() {
    let src = super::super::production_source();
    let wait = src
        .split("fn about_to_wait_inner(")
        .nth(1)
        .expect("the scheduler");
    assert!(wait.contains("let menu_pointer_wait = self.context_menu_pointer_tick(ws, now);"));
    assert!(wait.contains("if let Some(next) = menu_pointer_wait {"));
    let left = src
        .split("WindowEvent::CursorLeft { .. } => {")
        .nth(1)
        .and_then(|arm| arm.split("WindowEvent::CursorEntered").next())
        .expect("the CursorLeft arm");
    assert!(left.contains("self.context_menu_pointer_left(ws);"));
    let keys = src
        .split("fn context_menu_key(")
        .nth(1)
        .and_then(|body| body.split("match key {").next())
        .expect("the menu's key handler");
    assert!(keys.contains("ws.context_menu_session.pointer.cancel_pending();"));
}

#[test]
fn coming_back_to_the_open_row_keeps_its_submenu() {
    let mut cascade = Cascade::new(false);
    let pane = MenuHit::ParentRow { depth: 0, index: 1 };
    let split = MenuHit::ParentRow { depth: 0, index: 0 };
    // Aim diagonally across Pane, then return to Split before the switch rests.
    assert_eq!(
        cascade.hover(pane, (120.0, 36.0), 16),
        MenuHoverEffect::None
    );
    assert_eq!(
        cascade.hover(split, (110.0, 22.0), 100),
        MenuHoverEffect::None
    );
    assert_eq!(
        cascade.hover(split, (110.0, 22.0), 1000),
        MenuHoverEffect::None
    );
    assert!(cascade.split_still_open());
}

#[test]
fn hovering_a_row_that_cannot_run_keeps_the_last_highlight() {
    let mut menu = state(vec![
        ContextMenuItem::Info {
            label: "Hold Shift to reach the menu".into(),
            secondary: true,
            continued: false,
        },
        ContextMenuItem::Separator,
        ContextMenuItem::Item {
            label: "Copy",
            action: Action::Copy,
            enabled: false,
        },
        leaf("Paste", Action::Paste),
    ]);
    menu.highlight = 3;
    let mut pointer = MenuPointer::default();
    let panels = [(10.0, 10.0, 160.0, 80.0)];
    let t0 = Instant::now();
    // The audit's repro: no selection, so Copy is disabled; then the Shift
    // hint's information line.
    for (step, (row, y)) in [(2, 50.0), (0, 20.0)].into_iter().enumerate() {
        assert_eq!(
            menu_pointer_moved(
                &mut menu,
                &mut pointer,
                MenuHit::Row(row),
                &panels,
                (90.0, y),
                t0 + ms(16 * step as u64)
            ),
            MenuHoverEffect::None,
            "row {row}"
        );
        assert_eq!(menu.highlight, 3, "row {row}");
        assert_eq!(menu_shown_highlight(&menu, &pointer), 3, "row {row}");
        assert!(
            matches!(
                menu_activate_click(&menu, &pointer),
                Some(ContextMenuClick::Action(Action::Paste))
            ),
            "Enter runs the row still lit, row {row}"
        );
    }
}

#[test]
fn a_parent_row_that_cannot_run_never_takes_over_the_open_submenu() {
    let mut menu = state(vec![
        ContextMenuItem::Item {
            label: "Copy",
            action: Action::Copy,
            enabled: false,
        },
        submenu("Split", Action::SplitRight),
    ]);
    menu.highlight = 1;
    assert!(menu.enter_submenu(1));
    let mut pointer = MenuPointer::default();
    let panels = [(10.0, 10.0, 160.0, 48.0), (170.0, 34.0, 160.0, 48.0)];
    let t0 = Instant::now();
    let copy = MenuHit::ParentRow { depth: 0, index: 0 };
    for (after, y) in [(0, 22.0), (16, 21.0), (1000, 21.0)] {
        assert_eq!(
            menu_pointer_moved(
                &mut menu,
                &mut pointer,
                copy,
                &panels,
                (90.0, y),
                t0 + ms(after)
            ),
            MenuHoverEffect::None
        );
    }
    assert_eq!(menu.drill_stack.len(), 1, "Split stays open");
    assert_eq!(menu.drill_stack[0].highlight, 1);
}

#[test]
fn leaving_the_menu_clears_its_highlight_until_a_key_or_the_pointer_lights_a_row() {
    let items = vec![
        leaf("Copy", Action::Copy),
        ContextMenuItem::Separator,
        leaf("Paste", Action::Paste),
        leaf("Select All", Action::SelectAll),
    ];
    let panels = [(10.0, 10.0, 160.0, 80.0)];
    let t0 = Instant::now();
    for (delta, expected) in [(1, 0), (-1, 3)] {
        let mut menu = state(items.clone());
        let mut pointer = MenuPointer::default();
        let mut hover = |menu: &mut ContextMenuState, hit, at, after| {
            menu_pointer_moved(menu, &mut pointer, hit, &panels, at, t0 + ms(after))
        };
        hover(&mut menu, MenuHit::Row(2), (90.0, 50.0), 0);
        assert_eq!(menu.highlight, 2);
        // Out past the panel's edge, or out of the window.
        assert_eq!(
            hover(&mut menu, MenuHit::Outside, (300.0, 50.0), 16),
            MenuHoverEffect::Redraw
        );
        assert_eq!(
            hover(&mut menu, MenuHit::Outside, (310.0, 50.0), 32),
            MenuHoverEffect::None,
            "already clear"
        );
        assert!(
            menu_shown_highlight(&menu, &pointer) >= menu.items.len(),
            "no row is lit"
        );
        assert!(
            menu_activate_click(&menu, &pointer).is_none(),
            "Enter runs nothing"
        );
        // The next arrow starts from the top, or the bottom.
        let next = menu_step(&menu, &mut pointer, delta);
        assert_eq!(next, expected, "delta {delta}");
        menu.highlight = next;
        assert_eq!(menu_shown_highlight(&menu, &pointer), expected);
    }
    // Back over the row the highlight was on lights it again.
    let mut menu = state(items);
    let mut pointer = MenuPointer::default();
    let mut hover = |menu: &mut ContextMenuState, hit, at, after| {
        menu_pointer_moved(menu, &mut pointer, hit, &panels, at, t0 + ms(after))
    };
    hover(&mut menu, MenuHit::Row(2), (90.0, 50.0), 0);
    hover(&mut menu, MenuHit::Outside, (300.0, 50.0), 16);
    assert_eq!(
        hover(&mut menu, MenuHit::Row(2), (90.0, 50.0), 32),
        MenuHoverEffect::Redraw
    );
    assert_eq!(menu_shown_highlight(&menu, &pointer), 2);
}

/// Coming back from outside onto a different row lights that row, and Enter
/// runs it. The away mark must clear whichever row the pointer returns to;
/// a short-circuit once left it set when the row changed, so nothing was lit.
#[test]
fn returning_onto_another_row_lights_it_and_enter_runs_it() {
    let items = vec![
        leaf("Copy", Action::Copy),
        ContextMenuItem::Separator,
        leaf("Paste", Action::Paste),
        leaf("Select All", Action::SelectAll),
    ];
    let panels = [(10.0, 10.0, 160.0, 80.0)];
    let t0 = Instant::now();
    let mut menu = state(items);
    let mut pointer = MenuPointer::default();
    let mut hover = |menu: &mut ContextMenuState, hit, at, after| {
        menu_pointer_moved(menu, &mut pointer, hit, &panels, at, t0 + ms(after))
    };
    hover(&mut menu, MenuHit::Row(2), (90.0, 50.0), 0);
    hover(&mut menu, MenuHit::Outside, (300.0, 50.0), 16);
    assert_eq!(
        hover(&mut menu, MenuHit::Row(3), (90.0, 70.0), 32),
        MenuHoverEffect::Redraw
    );
    assert_eq!(
        menu_shown_highlight(&menu, &pointer),
        3,
        "the row returned to is lit"
    );
    assert!(
        menu_activate_click(&menu, &pointer).is_some(),
        "Enter runs the lit row"
    );
}

#[test]
fn leaving_with_a_submenu_open_keeps_the_highlight() {
    let mut cascade = Cascade::new(false);
    assert_eq!(
        cascade.hover(MenuHit::Outside, (90.0, 200.0), 16),
        MenuHoverEffect::None
    );
    assert!(cascade.split_still_open());
    assert_eq!(
        menu_shown_highlight(&cascade.menu, &cascade.pointer),
        cascade.menu.highlight
    );
}

#[test]
fn a_pointer_that_never_entered_the_menu_leaves_the_keys_highlight_alone() {
    // Opened from the keyboard, with the pointer resting over the terminal.
    let mut menu = state(vec![
        leaf("Copy", Action::Copy),
        leaf("Paste", Action::Paste),
    ]);
    menu.highlight = 1;
    let mut pointer = MenuPointer::default();
    let panels = [(10.0, 10.0, 160.0, 48.0)];
    assert_eq!(
        menu_pointer_moved(
            &mut menu,
            &mut pointer,
            MenuHit::Outside,
            &panels,
            (400.0, 300.0),
            Instant::now()
        ),
        MenuHoverEffect::None
    );
    assert_eq!(menu_shown_highlight(&menu, &pointer), 1);
    assert!(menu_activate_click(&menu, &pointer).is_some());
}

#[test]
fn a_menu_for_the_last_line_flips_above_it() {
    // The audit's capture: the prompt on the last row of an 820 px window,
    // and a 404 px menu, which slid up over the prompt (y 412..816).
    let line = MenuAnchor {
        x: 100.0,
        top: 700.0,
        bottom: 736.0,
    };
    let placement = place(line, (300.0, 404.0), (1280.0, 820.0));
    assert_eq!(placement.origin, (100.0, 296.0));
    assert_eq!(placement.max_h, None);
    // A line with room below opens under it, not over its lower half.
    let line = MenuAnchor {
        x: 100.0,
        top: 100.0,
        bottom: 136.0,
    };
    let placement = place(line, (300.0, 404.0), (1280.0, 820.0));
    assert_eq!(placement.origin, (100.0, 136.0));
}

#[test]
fn a_menu_too_tall_for_either_side_of_its_line_keeps_the_line_in_view() {
    for (top, bottom) in [(280.0, 316.0), (320.0, 356.0)] {
        let line = MenuAnchor {
            x: 100.0,
            top,
            bottom,
        };
        let placement = place(line, (300.0, 500.0), (800.0, 600.0));
        let (_, y) = placement.origin;
        let height = placement.max_h.expect("the menu is held short and scrolls");
        assert!(
            y >= bottom || y + height <= top,
            "{top}..{bottom}: the menu {y}..{} covers the line",
            y + height
        );
        assert!(y >= 4.0 && y + height <= 596.0, "{top}..{bottom}");
        // The roomier side.
        assert_eq!(y >= bottom, 600.0 - bottom >= top, "{top}..{bottom}");
    }
}

#[test]
fn a_pointer_menu_flips_above_the_pointer_near_the_bottom() {
    let placement = place(
        MenuAnchor::point(100.0, 500.0),
        (200.0, 300.0),
        (800.0, 600.0),
    );
    assert_eq!(placement.origin, (100.0, 200.0));
    // Too tall for either side: it slides onto the window, as before.
    let placement = place(
        MenuAnchor::point(100.0, 300.0),
        (200.0, 590.0),
        (800.0, 600.0),
    );
    assert_eq!(placement.origin, (100.0, 6.0));
    assert_eq!(placement.max_h, None);
    // Asked for above the window's top margin, it stays on the margin.
    let placement = place(MenuAnchor::point(0.0, 0.0), (200.0, 300.0), (800.0, 600.0));
    assert_eq!(placement.origin, (4.0, 4.0));
}

#[test]
fn a_menu_opened_from_the_keyboard_is_placed_for_the_cursor_line() {
    let src = super::super::production_source();
    let arm = src
        .split("Action::OpenContextMenu => {")
        .nth(1)
        .and_then(|rest| rest.split("Action::UndoCloseTab => {").next())
        .expect("the action's arm");
    let open = arm
        .find("self.open_context_menu(ws, px, py, false);")
        .expect("the menu opens");
    let placed = arm
        .find("self.place_context_menu_at_line(ws, line);")
        .expect("then sits beside the cursor's line");
    assert!(open < placed);
    assert!(arm.contains("let line = self.text_line_anchor(ws, point);"));
    let line = kettle_test_support::method_body(&src, "text_line_anchor");
    assert!(line.contains("MenuAnchor::line(x, y - cell_h * 0.5, y + cell_h * 0.5)"));
}

#[test]
fn an_open_submenu_closes_once_the_pointer_has_left_every_panel() {
    let mut cascade = Cascade::new(false);
    // Into Split's submenu, then out over the terminal, and still.
    assert_eq!(
        cascade.hover(MenuHit::Row(1), (200.0, 46.0), 16),
        MenuHoverEffect::Redraw
    );
    assert_eq!(
        cascade.hover(MenuHit::Outside, (420.0, 300.0), 32),
        MenuHoverEffect::None
    );
    assert_eq!(
        cascade.hover(MenuHit::Outside, (420.0, 300.0), 32 + 149),
        MenuHoverEffect::None
    );
    assert!(cascade.split_still_open(), "not before the delay");
    // The scheduler's look at the delay's end closes it.
    assert_eq!(
        cascade.hover(MenuHit::Outside, (420.0, 300.0), 32 + 150),
        MenuHoverEffect::Redraw
    );
    assert!(cascade.menu.drill_stack.is_empty(), "the submenu closed");
    assert!(
        menu_shown_highlight(&cascade.menu, &cascade.pointer) >= cascade.menu.items.len(),
        "and the pointer, off the menu, lights nothing"
    );
}

#[test]
fn a_pointer_off_the_panels_but_heading_for_the_submenu_keeps_it() {
    let mut cascade = Cascade::new(false);
    // From Tab's row, out below the menu, toward the submenu's left edge.
    let tab = MenuHit::ParentRow { depth: 0, index: 2 };
    assert_eq!(cascade.hover(tab, (150.0, 74.0), 16), MenuHoverEffect::None);
    for (step, (x, y)) in [(160.0, 83.0), (166.0, 89.0)].into_iter().enumerate() {
        let after = 200 + 150 * step as u64;
        assert_eq!(
            cascade.hover(MenuHit::Outside, (x, y), after),
            MenuHoverEffect::None,
            "step {step}"
        );
        assert!(cascade.split_still_open(), "step {step}");
    }
    // At rest out there, it gives way like any other wait.
    assert_eq!(
        cascade.hover(MenuHit::Outside, (166.0, 89.0), 350 + 300),
        MenuHoverEffect::Redraw
    );
    assert!(cascade.menu.drill_stack.is_empty());
}

#[test]
fn a_submenu_opened_from_the_keyboard_ignores_a_pointer_that_never_came_near() {
    let mut menu = state(vec![
        submenu("Split", Action::SplitRight),
        submenu("Pane", Action::ClosePane),
    ]);
    assert!(menu.enter_submenu(0));
    let mut pointer = MenuPointer::default();
    let panels = [(10.0, 10.0, 160.0, 48.0), (170.0, 10.0, 160.0, 48.0)];
    let t0 = Instant::now();
    for (after, x) in [(0, 500.0), (16, 510.0), (2000, 510.0)] {
        assert_eq!(
            menu_pointer_moved(
                &mut menu,
                &mut pointer,
                MenuHit::Outside,
                &panels,
                (x, 400.0),
                t0 + ms(after)
            ),
            MenuHoverEffect::None
        );
    }
    assert_eq!(menu.drill_stack.len(), 1);
}

/// The audit's overlapping left cascade: on a 340 px window a 200 px parent
/// at x 60 opens its 200 px child at x 4, over the parent, held up to y
/// 100..180 by the window's bottom, so the pointer on the parent's row below
/// reaches the child from beneath it.
fn overlapping_cascade() -> (ContextMenuState, MenuPointer, [kettle_render::Rect4; 2]) {
    let mut menu = state(
        (0..8)
            .map(|row| submenu(&format!("Row {row}"), Action::Paste))
            .collect(),
    );
    menu.highlight = 7;
    assert!(menu.enter_submenu(7));
    (
        menu,
        MenuPointer::default(),
        [(60.0, 40.0, 200.0, 192.0), (4.0, 100.0, 200.0, 80.0)],
    )
}

#[test]
fn heading_for_an_overlapping_submenu_from_below_keeps_it() {
    let (mut menu, mut pointer, panels) = overlapping_cascade();
    let t0 = Instant::now();
    let mut hover = |menu: &mut ContextMenuState, hit, at, after| {
        menu_pointer_moved(menu, &mut pointer, hit, &panels, at, t0 + ms(after))
    };
    // On the open row (y 208..232), under the child.
    let open_row = MenuHit::ParentRow { depth: 0, index: 7 };
    assert_eq!(
        hover(&mut menu, open_row, (170.0, 215.0), 0),
        MenuHoverEffect::None
    );
    // Up the row above it toward (204, 147) on the child's right edge, over
    // 350 ms.
    let row_above = MenuHit::ParentRow { depth: 0, index: 6 };
    for (after, at) in [
        (16, (175.0, 205.0)),
        (200, (180.0, 195.0)),
        (350, (185.0, 185.0)),
    ] {
        assert_eq!(
            hover(&mut menu, row_above, at, after),
            MenuHoverEffect::None,
            "{at:?} after {after} ms"
        );
        assert_eq!(menu.drill_stack.len(), 1, "{at:?} after {after} ms");
    }
    // In through its bottom edge.
    hover(&mut menu, MenuHit::Row(1), (187.0, 170.0), 400);
    assert_eq!(
        (menu.drill_stack.len(), menu.drill_stack[0].highlight),
        (1, 7)
    );
}

#[test]
fn moving_along_the_submenus_edge_line_away_from_it_is_not_aiming() {
    let (mut menu, mut pointer, panels) = overlapping_cascade();
    let t0 = Instant::now();
    let mut hover = |menu: &mut ContextMenuState, hit, at, after| {
        menu_pointer_moved(menu, &mut pointer, hit, &panels, at, t0 + ms(after))
    };
    // Exactly on the line of the child's right edge, x 204, below it, and
    // down that line: the triangle to that edge would have no area.
    let open_row = MenuHit::ParentRow { depth: 0, index: 6 };
    menu.drill_stack[0].highlight = 6;
    assert_eq!(
        hover(&mut menu, open_row, (204.0, 205.0), 0),
        MenuHoverEffect::None
    );
    let row_below = MenuHit::ParentRow { depth: 0, index: 7 };
    assert_eq!(
        hover(&mut menu, row_below, (204.0, 212.0), 16),
        MenuHoverEffect::Redraw,
        "moving away along the edge line switches at once instead of latching aim"
    );
    assert!(menu.drill_stack.is_empty());
    assert_eq!(menu.highlight, 7);
    assert_eq!(
        hover(&mut menu, MenuHit::Row(7), (204.0, 212.0), 16 + 75),
        MenuHoverEffect::OpenSubmenu(7)
    );
}

#[test]
fn a_first_motion_off_a_menu_opened_under_the_pointer_clears_its_highlight() {
    // Right-click at (300, 200): the menu's corner is the pointer, and the
    // first motion, one pixel left, is already off it.
    let mut menu = state(vec![
        leaf("Copy", Action::Copy),
        leaf("Paste", Action::Paste),
    ]);
    let mut session = ContextMenuSession::opened(None, Some((300.0, 200.0)));
    let panels = [(300.0, 200.0, 160.0, 48.0)];
    assert_eq!(
        menu_pointer_moved(
            &mut menu,
            &mut session.pointer,
            MenuHit::Outside,
            &panels,
            (299.0, 200.0),
            Instant::now()
        ),
        MenuHoverEffect::Redraw
    );
    assert!(menu_shown_highlight(&menu, &session.pointer) >= menu.items.len());
    assert!(menu_activate_click(&menu, &session.pointer).is_none());
    // Opened elsewhere, as from the keyboard, the same motion changes nothing.
    let mut session = ContextMenuSession::opened(None, None);
    assert_eq!(
        menu_pointer_moved(
            &mut menu,
            &mut session.pointer,
            MenuHit::Outside,
            &panels,
            (299.0, 200.0),
            Instant::now()
        ),
        MenuHoverEffect::None
    );
    assert_eq!(menu_shown_highlight(&menu, &session.pointer), 0);
}

#[test]
fn a_menu_opened_at_the_pointer_starts_as_entered() {
    let src = super::super::production_source();
    let show = kettle_test_support::method_body(&src, "show_context_menu");
    assert!(
        show.contains("let at_pointer = (px, py) == (ws.cursor.x as f32, ws.cursor.y as f32);")
    );
    assert!(
        show.contains(
            "ContextMenuSession::opened(placement.max_h, at_pointer.then_some((px, py)));"
        )
    );
}

#[test]
fn a_line_menu_with_no_room_for_a_row_beside_its_line_is_not_placed() {
    // 16 px cells, so 28 px rows; a 60 px window; the cursor's line at
    // 18..34. 22 px below and 14 above: the menu would run off the window
    // at y 62, or cover the line.
    let line = MenuAnchor {
        x: 100.0,
        top: 18.0,
        bottom: 34.0,
    };
    assert_eq!(
        place_context_menu(line, (300.0, 28.0), (800.0, 60.0), 28.0),
        None
    );
    // One row's room below is enough: the menu fits there and scrolls.
    let placement =
        place_context_menu(line, (300.0, 200.0), (800.0, 70.0), 28.0).expect("a row fits below");
    assert_eq!(placement.origin.1, 34.0);
    assert_eq!(placement.max_h, Some(32.0));
    // A pointer's menu always has a place: it slides onto the window.
    assert!(
        place_context_menu(
            MenuAnchor::point(100.0, 30.0),
            (300.0, 200.0),
            (800.0, 60.0),
            28.0
        )
        .is_some()
    );
}

#[test]
fn a_keyboard_menu_follows_its_line_through_a_resize_or_closes() {
    let src = super::super::production_source();
    let resize = kettle_test_support::method_body(&src, "apply_window_resize");
    let reflow = resize.find("self.resize_all(ws);").expect("the reflow");
    let follow = resize
        .find("self.follow_line_menu(ws);")
        .expect("a keyboard menu follows its line");
    assert!(reflow < follow, "after the reflow moved the line");
    let place = kettle_test_support::method_body(&src, "place_context_menu_at_line");
    assert!(place.contains("ws.context_menu_session.line = true;"));
    assert!(place.contains("} else {\n            ws.context_menu = None;\n        }"));
}

#[test]
fn ui_geometry_reports_what_a_menu_was_placed_around() {
    // A right-click's point, which the panel may have flipped above.
    assert_eq!(
        menu_anchor_json(Some(MenuAnchor::point(300.0, 200.0))),
        serde_json::json!({"x": 300.0, "y": 200.0, "line": null})
    );
    // A keyboard menu's text line, with the point at its middle.
    assert_eq!(
        menu_anchor_json(Some(MenuAnchor::line(100.0, 782.0, 799.5))),
        serde_json::json!({"x": 100.0, "y": 790.75, "line": {"top": 782.0, "bottom": 799.5}})
    );
    assert_eq!(menu_anchor_json(None), serde_json::Value::Null);

    let src = super::super::production_source();
    let menu = src
        .split("let context_menu = target.context_menu.as_ref().and_then(|menu| {")
        .nth(1)
        .and_then(|body| body.split("\n        });").next())
        .expect("ui_geometry's menu");
    assert!(menu.contains("\"anchor\": menu_anchor_json(target.context_menu_session.anchor),"));
    assert!(menu.contains("\"rect\": rect_json((ax, ay, panel_w, panel_h)),"));
    let show = kettle_test_support::method_body(&src, "show_context_menu");
    assert!(show.contains("ws.context_menu_session.anchor = Some(MenuAnchor::point(px, py));"));
    let line = kettle_test_support::method_body(&src, "place_context_menu_at_line");
    assert!(line.contains("ws.context_menu_session.anchor = Some(anchor);"));
}

#[test]
fn leaving_the_window_from_a_submenu_still_closes_it() {
    let mut cascade = Cascade::new(false);
    // Into the submenu, then out of the window in one move: the last
    // position the window saw is on the submenu's second row.
    let last = (200.0, 46.0);
    assert_eq!(
        cascade.hover(MenuHit::Row(1), last, 16),
        MenuHoverEffect::Redraw
    );
    cascade.pointer.left_window();
    assert_eq!(
        cascade.hover(MenuHit::Outside, last, 32),
        MenuHoverEffect::None
    );
    // At the deadline, a fresh hit test of that position finds the row, but
    // the pointer is not there.
    let due = cascade.pointer.due_hit(MenuHit::Row(1));
    assert_eq!(cascade.hover(due, last, 32 + 300), MenuHoverEffect::Redraw);
    assert!(cascade.menu.drill_stack.is_empty(), "the submenu closed");
    assert_eq!(due, MenuHit::Outside);
    // Back in the window, hits count again.
    cascade.pointer.moved_in_window();
    assert_eq!(cascade.pointer.due_hit(MenuHit::Row(0)), MenuHit::Row(0));

    let src = super::super::production_source();
    let tick = kettle_test_support::method_body(&src, "context_menu_pointer_tick");
    assert!(
        tick.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .contains(".pointer .due_hit(self.context_menu_pointer_hit(ws, &panels));")
    );
    let left = kettle_test_support::method_body(&src, "context_menu_pointer_left");
    assert!(left.contains("ws.context_menu_session.pointer.left_window();"));
    let moved = kettle_test_support::method_body(&src, "update_menu_highlight_from_cursor");
    assert!(moved.contains("ws.context_menu_session.pointer.moved_in_window();"));
}

#[test]
fn moving_a_menu_closes_the_submenus_that_hung_off_it() {
    // The audit's resize: a keyboard menu flipped above the prompt at y 96,
    // Split's submenu open beside its row at y 208; the window grows and the
    // menu now fits below the prompt, at y 516.
    let mut menu = state(vec![
        submenu("Split", Action::SplitRight),
        submenu("Pane", Action::ClosePane),
    ]);
    menu.anchor = (100.0, 96.0);
    menu.highlight = 1;
    assert!(menu.enter_submenu(1));
    menu.anchor = (400.0, 208.0);
    let closed = place_menu_root(&mut menu, (100.0, 516.0));
    assert!(menu.drill_stack.is_empty(), "no submenu left at y 208");
    assert!(closed);
    assert_eq!(menu.anchor, (100.0, 516.0));
    assert_eq!(menu.highlight, 1, "Pane, whose submenu it was, stays lit");
    // A menu that stays where it is keeps its submenu.
    assert!(menu.enter_submenu(1));
    menu.anchor = (400.0, 540.0);
    assert!(!place_menu_root(&mut menu, (100.0, 516.0)));
    assert_eq!(menu.drill_stack.len(), 1);
    assert_eq!(menu.drill_stack[0].anchor, (100.0, 516.0));
    assert_eq!(menu.anchor, (400.0, 540.0));

    let src = super::super::production_source();
    let line = kettle_test_support::method_body(&src, "place_context_menu_at_line");
    assert!(line.contains("&& place_menu_root(menu, placement.origin)"));
}
