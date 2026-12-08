#[test]
fn context_menu_snapshot_reuse_rejects_live_pointer_gestures() {
    let mut ws = WindowState::new(1, Mux::new());
    assert!(context_menu_snapshot_reuse_safe(&ws));

    ws.selecting = true;
    assert!(!context_menu_snapshot_reuse_safe(&ws));
    ws.selecting = false;

    ws.scrollbar_drag_offset = Some(0.0);
    assert!(!context_menu_snapshot_reuse_safe(&ws));
    ws.scrollbar_drag_offset = None;

    ws.dragging_split = Some(SplitDrag {
        path: Vec::new(),
        dir: Dir::Horizontal,
    });
    assert!(!context_menu_snapshot_reuse_safe(&ws));
    ws.dragging_split = None;

    ws.held_buttons.pressed(0, Some(1), (0, 0));
    assert!(!context_menu_snapshot_reuse_safe(&ws));
    ws.held_buttons.take(0);

    ws.tab_drag_active = true;
    assert!(!context_menu_snapshot_reuse_safe(&ws));
    ws.tab_drag_active = false;

    ws.tab_drag_press = Some((0.0, 0.0));
    assert!(!context_menu_snapshot_reuse_safe(&ws));
    ws.tab_drag_press = None;

    ws.drag_press = Some((0.0, 0.0));
    assert!(!context_menu_snapshot_reuse_safe(&ws));
    ws.drag_press = None;

    // An ARMED pane drag counts, not just a live one: the press has already
    // claimed the pointer, and the very next CursorMoved can promote it and
    // rewrite the layout under a reused snapshot.
    ws.pane_drag = Some(PaneDrag {
        pane: 1,
        origin: (0.0, 0.0),
        live: false,
        rename_on_click: false,
        target: None,
    });
    assert!(!context_menu_snapshot_reuse_safe(&ws));
    ws.pane_drag = None;

    ws.detach_drag = crate::detach::DragState::on_mouse_down_on_tab(0);
    assert!(!context_menu_snapshot_reuse_safe(&ws));
}

/// Drift guard: a mouse press / wheel is swallowed
/// whenever a non-context-menu modal is open, so it can't fall through to
/// the tab bar / pane focus / mouse-tracking behind the dialog. A lone
/// context menu is the one exception — it owns its click/scroll paths and a
/// right-click relocates it — and with nothing open the pointer passes
/// through as normal.
#[test]
fn modal_swallows_pointer_except_lone_context_menu() {
    // A non-context-menu modal (e.g. search/palette/settings) is open.
    assert!(modal_swallows_pointer(true, false));
    // A lone context menu does NOT swallow — its own paths handle it.
    assert!(!modal_swallows_pointer(true, true));
    // Nothing open: the pointer falls through to tabs/panes normally.
    assert!(!modal_swallows_pointer(false, false));
    // Defensive: even if both were somehow set, the context-menu
    // exclusion wins (its dedicated handling ran first).
    assert!(!modal_swallows_pointer(true, true));
}

/// `vim-menu-nav` drift guards. (1) The vim layer must run BEFORE the
/// mnemonic/typeahead catch-all in `context_menu_key`; moved after it,
/// bare `j`/`k` would be eaten as typeahead input and the nav would
/// silently die. (2) The catch-all's mnemonic lookup must pass the
/// reservation set so a row can never claim a nav letter while the
/// setting is on. Both are ordering/wiring contracts a behavioral test
/// can't see without a live window; pin them at the source.
#[test]
fn vim_menu_nav_intercepts_before_mnemonic_catchall() {
    let src = production_source();
    let body = src
        .split("fn context_menu_key(")
        .nth(1)
        .and_then(|s| s.split("\n    }\n").next())
        .expect("context_menu_key present");
    let vim = body
        .find("self.context_menu_vim_key(ws, key, event_loop)")
        .expect("context_menu_key must consult the vim layer");
    let catchall = body
        .find("assign_mnemonics(&menu.items, reserved)")
        .expect("the mnemonic lookup must pass the reservation set");
    assert!(
        vim < catchall,
        "vim nav must intercept BEFORE the mnemonic/typeahead catch-all"
    );
}

/// The `▾` menu is shells → separator → Windows
/// Terminal's bottom section (Settings / Command palette / Keyboard
/// shortcuts / Help / About).
#[test]
fn new_tab_menu_items_has_wt_bottom_rows() {
    let shells = vec![
        ("PowerShell".to_string(), vec!["pwsh.exe".to_string()]),
        ("Git Bash".to_string(), vec!["bash.exe".to_string()]),
    ];
    let items = App::new_tab_menu_items(
        &shells,
        Some(&[]),
        &kettle_i18n::Translator::new(kettle_i18n::Language::En),
    );
    assert_eq!(
        items.len(),
        13,
        "shells, profile submenu, layouts, SSH and bottom rows"
    );
    assert!(matches!(
        &items[0],
        ContextMenuItem::NewTabShell { label, .. } if label == "PowerShell"
    ));
    assert!(matches!(items[2], ContextMenuItem::Separator));
    assert!(matches!(
        items[8],
        ContextMenuItem::Item {
            label: "Settings…",
            action: Action::OpenSettings,
            enabled: true
        }
    ));
    assert!(matches!(
        items[9],
        ContextMenuItem::Item {
            label: "Command palette",
            action: Action::CommandPalette,
            enabled: true
        }
    ));
    assert!(matches!(
        items[10],
        ContextMenuItem::Item {
            label: "Keyboard shortcuts",
            action: Action::ShowKeybinds,
            enabled: true
        }
    ));
    assert!(matches!(
        items[11],
        ContextMenuItem::Item {
            label: "Help",
            action: Action::ShowHelp,
            enabled: true
        }
    ));
    assert!(matches!(
        items[12],
        ContextMenuItem::Item {
            label: "About Kettle",
            action: Action::About,
            enabled: true
        }
    ));
    // Every dispatchable row gets a distinct mnemonic; the two-pass
    // assignment must keep working with the new bottom rows.
    let mn = assign_mnemonics(&items, &[]);
    let mut letters: Vec<char> = mn.iter().flatten().map(|(_, c)| *c).collect();
    assert_eq!(letters.len(), 11, "all dispatchable rows get mnemonics");
    letters.sort_unstable();
    letters.dedup();
    assert_eq!(letters.len(), 11, "mnemonics are distinct");
}

/// An `Info` row (About panel) is inert — not
/// dispatchable, no click mapping, survives filter_disabled.
#[test]
fn info_rows_are_inert_but_visible() {
    let info = ContextMenuItem::info("kettle 9.9.9");
    assert!(!super::item_is_dispatchable(&info));
    assert!(super::item_to_click(&info, 0).is_none());
    let kept = filter_disabled(vec![
        ContextMenuItem::info("x"),
        ContextMenuItem::Separator,
        item("Copy version info", true),
    ]);
    assert_eq!(kept.len(), 3, "Info + separator + item all survive");
}

/// Drift guard. Disabled `Item`s are removed entirely
/// (Terminator-style "only show what you can click") and
/// orphaned/leading/trailing separators collapse so the menu
/// never has visual gaps that lead nowhere.
#[test]
fn disabled_items_are_hidden_and_separators_collapse() {
    // Mixed: Copy disabled, Paste enabled, separator, Split disabled,
    // separator, NewTab enabled, separator (trailing).
    let menu = vec![
        item("Copy", false),
        item("Paste", true),
        ContextMenuItem::Separator,
        item("Split Right", false),
        ContextMenuItem::Separator,
        item("New Tab", true),
        ContextMenuItem::Separator,
    ];
    let got = filter_disabled(menu);
    // Expected: Paste, separator, New Tab.
    assert_eq!(got.len(), 3);
    assert!(matches!(&got[0], ContextMenuItem::Item { label, .. } if *label == "Paste"));
    assert!(matches!(&got[1], ContextMenuItem::Separator));
    assert!(matches!(&got[2], ContextMenuItem::Item { label, .. } if *label == "New Tab"));
}

/// Runs of separators collapse to a single one; a
/// leading separator (everything-disabled above it) gets dropped.
#[test]
fn consecutive_separators_collapse_and_leading_is_dropped() {
    let menu = vec![
        ContextMenuItem::Separator,
        ContextMenuItem::Separator,
        item("OK", true),
        ContextMenuItem::Separator,
        ContextMenuItem::Separator,
        ContextMenuItem::Separator,
        item("Cancel", true),
    ];
    let got = filter_disabled(menu);
    assert_eq!(got.len(), 3);
    assert!(matches!(&got[0], ContextMenuItem::Item { label, .. } if *label == "OK"));
    assert!(matches!(&got[1], ContextMenuItem::Separator));
    assert!(matches!(&got[2], ContextMenuItem::Item { label, .. } if *label == "Cancel"));
}

/// Filter is identity (modulo trailing separator) when
/// nothing is disabled.
#[test]
fn filter_disabled_is_near_identity_when_all_enabled() {
    let menu = vec![item("A", true), ContextMenuItem::Separator, item("B", true)];
    let got = filter_disabled(menu);
    assert_eq!(got.len(), 3);
}

/// Empty menu stays empty (defensive).
#[test]
fn filter_disabled_handles_empty() {
    let got = filter_disabled(vec![]);
    assert!(got.is_empty());
}

/// All-disabled menu collapses to empty (no rows, no
/// orphan separators).
#[test]
fn filter_disabled_collapses_all_disabled_to_empty() {
    let menu = vec![
        item("X", false),
        ContextMenuItem::Separator,
        item("Y", false),
    ];
    let got = filter_disabled(menu);
    assert!(got.is_empty());
}

/// Drift guard. The Preferences ▸ submenu builder
/// must surface every runtime-mutable toggle the spec promises:
///   - 3 scrollbar radio rows
///   - 3 boolean toggles (cursor blink, copy on select, mouse-hide)
///   - 3 close-confirmation radio rows
///   - 4 bell radio rows
///   - 2 font-size +/− rows
///   - 1 Advanced… (EditConfig) escape hatch
///
/// Total: 16 actionable rows + 5 separators = 21 items. The test pins the
/// 16 actions and their `from_name` spellings; it does not count rows.
#[test]
fn preferences_submenu_contains_all_user_facing_toggles() {
    // append_preferences_submenu_items needs an App, so pin the submenu's
    // Action variants instead to keep the keybinds-side palette wiring in
    // sync.
    let expected_actions: &[Action] = &[
        Action::SetScrollbarAlways,
        Action::SetScrollbarAuto,
        Action::SetScrollbarNever,
        Action::ToggleCursorBlink,
        Action::ToggleCopyOnSelect,
        Action::ToggleMouseHide,
        Action::SetAskBeforeClosingAlways,
        Action::SetAskBeforeClosingBusy,
        Action::SetAskBeforeClosingBusyOrMultiple,
        Action::SetAskBeforeClosingMultiple,
        Action::SetAskBeforeClosingNever,
        Action::SetBellOff,
        Action::SetBellVisual,
        Action::SetBellAttention,
        Action::SetBellBoth,
        Action::IncreaseFontSize,
        Action::DecreaseFontSize,
        Action::EditConfig,
    ];
    // Each action parses from its name (the `Action::from_name`
    // surface) so the keybind grammar accepts them. Catches the
    // case where someone adds a variant but forgets the
    // from_name arm.
    for a in expected_actions {
        // We need a known name string for each. Use the canonical
        // forms documented in palette.rs / keybinds.rs.
        let name = match a {
            Action::SetScrollbarAlways => "set_scrollbar_always",
            Action::SetScrollbarAuto => "set_scrollbar_auto",
            Action::SetScrollbarNever => "set_scrollbar_never",
            Action::ToggleCursorBlink => "toggle_cursor_blink",
            Action::ToggleCopyOnSelect => "toggle_copy_on_select",
            Action::ToggleMouseHide => "toggle_mouse_hide",
            Action::SetAskBeforeClosingAlways => "set_ask_before_closing_always",
            Action::SetAskBeforeClosingBusy => "set_ask_before_closing_busy",
            Action::SetAskBeforeClosingBusyOrMultiple => {
                "set_ask_before_closing_busy_or_multiple"
            }
            Action::SetAskBeforeClosingMultiple => "set_ask_before_closing_multiple",
            Action::SetAskBeforeClosingNever => "set_ask_before_closing_never",
            Action::SetBellOff => "set_bell_off",
            Action::SetBellVisual => "set_bell_visual",
            Action::SetBellAttention => "set_bell_attention",
            Action::SetBellBoth => "set_bell_both",
            Action::IncreaseFontSize => "increase_font_size",
            Action::DecreaseFontSize => "decrease_font_size",
            Action::EditConfig => "edit_config",
            _ => unreachable!(),
        };
        let parsed = Action::from_name(name)
            .unwrap_or_else(|| panic!("Action::from_name({name:?}) returned None"));
        assert_eq!(
            std::mem::discriminant(&parsed),
            std::mem::discriminant(a),
            "Action::from_name({name:?}) returned the wrong variant"
        );
    }
}

/// Drift guard. `assign_mnemonics` gives each row its first A-Z char; on a
/// collision the later row falls through to its next free A-Z char.
/// Pinning the contract: Copy=C, Close Pane=l (C taken),
/// Cancel=a (C taken).
#[test]
fn mnemonics_assign_unique_chars_with_fallback() {
    let menu = vec![
        item("Copy", true),       // 'C'
        item("Close Pane", true), // 'C' taken → 'l'
        item("Cancel", true),     // 'C' + 'l' taken → 'a'
        ContextMenuItem::Separator,
        item("Theme", true), // 'T'
        item("Tab", true),   // 'T' taken → 'a' taken → 'b'
        item("12345", true), // no A-Z → None
    ];
    let mn = assign_mnemonics(&menu, &[]);
    assert_eq!(mn[0], Some((0, 'c')));
    // "Close Pane": C taken, so next alphabetic is 'l' at byte 1.
    assert_eq!(mn[1], Some((1, 'l')));
    // "Cancel": C + l taken, so next is 'a' at byte 1.
    assert_eq!(mn[2], Some((1, 'a')));
    // Separator: no label, no mnemonic.
    assert_eq!(mn[3], None);
    // "Theme": T at byte 0.
    assert_eq!(mn[4], Some((0, 't')));
    // "Tab": T taken, a taken, so 'b' at byte 2.
    assert_eq!(mn[5], Some((2, 'b')));
    // "12345": no A-Z, None.
    assert_eq!(mn[6], None);
}

/// The URL-aware leading rows claim their mnemonics AFTER the stable core
/// rows. Without the two-round pass, "Open Link" / "Copy Link Address"
/// leading the menu would steal 'o'/'c', silently remapping muscle-memory
/// mnemonics whenever the right-click lands on a link ('p' would fire Copy
/// instead of Paste).
#[test]
fn mnemonics_url_rows_claim_letters_last() {
    let url = |label: &'static str, how: super::UrlHow| ContextMenuItem::UrlItem {
        label,
        url: "https://example.com".into(),
        how,
        pane: None,
    };
    let menu = vec![
        url("Open Link", super::UrlHow::Open),
        url("Copy Link Address", super::UrlHow::Copy),
        ContextMenuItem::Separator,
        item("Copy", true),
        item("Paste", true),
    ];
    let mn = assign_mnemonics(&menu, &[]);
    // Core rows keep their stable letters…
    assert_eq!(mn[3], Some((0, 'c'))); // Copy = c (not stolen)
    assert_eq!(mn[4], Some((0, 'p'))); // Paste = p (not stolen)
    // …and the URL rows pick from what's left.
    assert_eq!(mn[0], Some((0, 'o'))); // Open Link = o (free)
    // "Copy Link Address": c, o, p taken → 'y' (byte 3).
    assert_eq!(mn[1], Some((3, 'y')));
    assert_eq!(mn[2], None); // separator
}

/// `vim-menu-nav` drift guard: while the setting is on, the vim navigation
/// letters must never be assigned as mnemonics. The nav layer intercepts
/// them first, so a row keyed on one would silently lose its hotkey. Rows
/// fall through to their next free letter instead.
#[test]
fn vim_nav_letters_are_excluded_from_mnemonics() {
    let menu = vec![
        item("Jump", true),      // 'j' reserved → 'u'
        item("Kill Pane", true), // 'k' reserved → 'i'
        item("Hold", true),      // 'h' reserved → 'o'
        item("List", true),      // 'l' reserved → 'i' taken → 's'
        item("Go", true),        // 'g' reserved → 'o' taken → None
    ];
    let mn = assign_mnemonics(&menu, super::VIM_NAV_RESERVED);
    for (i, slot) in mn.iter().enumerate() {
        if let Some((_, c)) = slot {
            assert!(
                !super::VIM_NAV_RESERVED.contains(c),
                "row {i} was assigned reserved nav letter {c:?}"
            );
        }
    }
    assert_eq!(mn[0], Some((1, 'u'))); // Jump → 'u'
    assert_eq!(mn[1], Some((1, 'i'))); // Kill Pane → 'i'
    assert_eq!(mn[2], Some((1, 'o'))); // Hold → 'o'
    assert_eq!(mn[3], Some((2, 's'))); // List → 's'
    // "Go": both letters reserved/taken → no mnemonic at all.
    assert_eq!(mn[4], None);
    // And with the reservation off, first letters win as before.
    let plain = assign_mnemonics(&menu, &[]);
    assert_eq!(plain[0], Some((0, 'j')));
    assert_eq!(plain[1], Some((0, 'k')));
}

/// `vim-menu-nav`: `Ctrl+d`/`Ctrl+u` clamp at the list ends (no wrap, per
/// vim half-page semantics) and snap off separators in the direction of
/// travel.
#[test]
fn half_page_menu_target_clamps_and_snaps() {
    let menu = vec![
        item("A", true),            // 0
        item("B", true),            // 1
        ContextMenuItem::Separator, // 2
        item("C", true),            // 3
        item("D", true),            // 4
    ];
    // Down by 2 from row 0 lands on the separator → snaps DOWN to 3.
    assert_eq!(super::half_page_menu_target(&menu, 0, 2, 1), 3);
    // Down by 10 from row 0 clamps to the last row.
    assert_eq!(super::half_page_menu_target(&menu, 0, 10, 1), 4);
    // Up by 2 from row 4 lands on the separator → snaps UP to 1.
    assert_eq!(super::half_page_menu_target(&menu, 4, 2, -1), 1);
    // Up by 10 clamps to the first row.
    assert_eq!(super::half_page_menu_target(&menu, 4, 10, -1), 0);
    // Empty list: target stays put.
    assert_eq!(super::half_page_menu_target(&[], 0, 3, 1), 0);
}

/// Drift guard. Typeahead prefix-match is case-
/// insensitive and stops at the first dispatchable hit.
#[test]
fn typeahead_th_highlights_theme_first() {
    let menu = vec![
        item("Copy", true),
        item("Theme", true),
        item("Toggle Broadcast", true),
        item("Profile", true),
    ];
    // Single-char "t" hits Theme (first label starting with t).
    assert_eq!(typeahead_match(&menu, "t"), Some(1));
    // "th" still Theme.
    assert_eq!(typeahead_match(&menu, "th"), Some(1));
    // "to" → Toggle Broadcast.
    assert_eq!(typeahead_match(&menu, "to"), Some(2));
    // Uppercase = lowercase (case-insensitive).
    assert_eq!(typeahead_match(&menu, "TH"), Some(1));
    // No match.
    assert_eq!(typeahead_match(&menu, "xyz"), None);
    // Empty buffer.
    assert_eq!(typeahead_match(&menu, ""), None);
}

/// Drift guard. Disabled rows aren't typeahead targets
/// (would be confusing to highlight a row that can't dispatch).
#[test]
fn typeahead_skips_disabled_rows() {
    let menu = vec![item("Theme", false), item("Theme Plus", true)];
    // First Theme is disabled; second matches.
    assert_eq!(typeahead_match(&menu, "th"), Some(1));
}

/// Drift guard. `count_rows_fitting` walks rows from
/// `start` forward and sums heights until the next row would
/// exceed `panel_h`. Pinning the arithmetic so scroll math
/// can't silently drift if the row-height constants change.
#[test]
fn count_rows_fitting_respects_panel_height_and_separator_height() {
    let menu = vec![
        item("A", true),            // row_h=24
        item("B", true),            // row_h=24
        ContextMenuItem::Separator, // sep_h=8
        item("C", true),            // row_h=24
        item("D", true),            // row_h=24
        item("E", true),            // row_h=24
    ];
    let row_h = 24.0;
    let sep_h = 8.0;
    // panel_h = 0 -> nothing fits.
    assert_eq!(count_rows_fitting(&menu, 0, 0.0, row_h, sep_h), 0);
    // panel_h = 24 -> A only (B would push us to 48 > 24).
    assert_eq!(count_rows_fitting(&menu, 0, 24.0, row_h, sep_h), 1);
    // panel_h = 48 -> A + B.
    assert_eq!(count_rows_fitting(&menu, 0, 48.0, row_h, sep_h), 2);
    // panel_h = 56 -> A + B + separator (24 + 24 + 8 = 56).
    assert_eq!(count_rows_fitting(&menu, 0, 56.0, row_h, sep_h), 3);
    // panel_h = 1000 -> all 6 rows.
    assert_eq!(count_rows_fitting(&menu, 0, 1000.0, row_h, sep_h), 6);
    // Start past the separator: skip the first 3, fit C+D in 48.
    assert_eq!(count_rows_fitting(&menu, 3, 48.0, row_h, sep_h), 2);
    // Start at last row, plenty of height — just 1 fits.
    assert_eq!(count_rows_fitting(&menu, 5, 100.0, row_h, sep_h), 1);
    // Start past the end -> 0.
    assert_eq!(count_rows_fitting(&menu, 99, 1000.0, row_h, sep_h), 0);
    // The wheel clamp computes the earliest suffix once from the end rather
    // than rescanning every candidate offset.
    assert_eq!(context_menu_max_scroll_offset(&menu, 48.0, row_h, sep_h), 4);
    assert_eq!(context_menu_max_scroll_offset(&menu, 80.0, row_h, sep_h), 2);
    assert_eq!(
        context_menu_max_scroll_offset(&menu, 1000.0, row_h, sep_h),
        0
    );
    assert_eq!(
        context_menu_max_scroll_offset(&menu, 0.0, row_h, sep_h),
        menu.len() - 1
    );
    assert_eq!(context_menu_max_scroll_offset(&[], 48.0, row_h, sep_h), 0);
}

#[test]
fn context_menu_shrink_keeps_bottom_highlight_visible() {
    let menu: Vec<ContextMenuItem> = [
        "Row 0", "Row 1", "Row 2", "Row 3", "Row 4", "Row 5", "Row 6", "Row 7", "Row 8", "Row 9",
        "Row 10", "Row 11",
    ]
    .into_iter()
    .map(|label| item(label, true))
    .collect();
    let offset = context_menu_scroll_for_highlight(&menu, 0, 11, 72.0, 24.0, 8.0);
    assert_eq!(offset, 9);
    let visible = count_rows_fitting(&menu, offset, 72.0, 24.0, 8.0);
    assert!(
        (offset..offset + visible).contains(&11),
        "the row Enter will dispatch must remain in the visible slice"
    );
    assert_eq!(
        context_menu_scroll_for_highlight(&menu, usize::MAX, 0, 72.0, 24.0, 8.0),
        0,
        "a stale overscrolled offset is normalized when the top row is highlighted"
    );
}

/// Drift guard. With a 512-entry submenu and a real
/// surface-bound panel height of ~580px (surface_h=660 - 80px
/// chrome breathing room), `count_rows_fitting` reports a tiny
/// fraction of the total — the rest scrolls into view. The
/// "menu doesn't grow off-screen" invariant.
#[test]
fn theme_submenu_with_512_entries_clamps_panel_to_surface_height() {
    let big: Vec<ContextMenuItem> = (0..512)
        .map(|i| ContextMenuItem::Item {
            label: Box::leak(format!("Theme {i}").into_boxed_str()),
            action: Action::Paste,
            enabled: true,
        })
        .collect();
    let row_h = 24.0;
    let sep_h = 8.0;
    // 580px / 24px ≈ 24 rows visible.
    let visible = count_rows_fitting(&big, 0, 580.0, row_h, sep_h);
    assert!(
        (20..30).contains(&visible),
        "expected ~24 visible rows at 580px panel; got {visible}"
    );
    // All 512 rows shouldn't possibly fit in 580px.
    assert!(visible < big.len(), "panel must clamp; visible={visible}");
    let max_offset = context_menu_max_scroll_offset(&big, 580.0, row_h, sep_h);
    assert_eq!(
        max_offset,
        big.len() - visible,
        "the 512-row wheel clamp should be one reverse pass with no blank suffix"
    );
}

/// Drift guard. Hover-to-highlight walks `find_menu_row_y`
/// on every `CursorMoved`; pin the contract so a render-layout
/// change can't silently drop separator handling, off-by-one the
/// last row, or break the out-of-bounds contract.
#[test]
fn hover_updates_menu_highlight_skipping_separators() {
    // Menu layout: 4 rows with a separator between row 1 (Item)
    // and row 3 (Item):
    //   row 0 (Item)      [anchor + 0   .. anchor + row_h]
    //   row 1 (Item)      [anchor + 24  .. anchor + 48]
    //   row 2 (Separator) [anchor + 48  .. anchor + 56]
    //   row 3 (Item)      [anchor + 56  .. anchor + 80]
    let anchor_y = 100.0;
    let row_h = 24.0;
    let sep_h = 8.0;
    let kinds = [false, false, true, false];
    let panel_h = 80.0;
    // Cursor squarely inside row 0.
    assert_eq!(
        find_menu_row_y(anchor_y + 10.0, anchor_y, panel_h, row_h, sep_h, kinds,),
        Some(0)
    );
    // Cursor on the edge between row 0 and row 1: lands on row 1
    // (half-open interval [y, y+h)).
    assert_eq!(
        find_menu_row_y(anchor_y + row_h, anchor_y, panel_h, row_h, sep_h, kinds,),
        Some(1)
    );
    // Cursor inside row 1.
    assert_eq!(
        find_menu_row_y(anchor_y + 30.0, anchor_y, panel_h, row_h, sep_h, kinds,),
        Some(1)
    );
    // Cursor inside the separator — None (don't highlight a
    // visual-only gap).
    assert_eq!(
        find_menu_row_y(anchor_y + 50.0, anchor_y, panel_h, row_h, sep_h, kinds,),
        None
    );
    // Cursor inside row 3 (after the separator).
    assert_eq!(
        find_menu_row_y(anchor_y + 60.0, anchor_y, panel_h, row_h, sep_h, kinds,),
        Some(3)
    );
    // A clamped panel that leaves only 14 px after the separator does not
    // render the 24 px fourth row. That blank strip must remain inert.
    assert_eq!(
        find_menu_row_y(anchor_y + 60.0, anchor_y, 70.0, row_h, sep_h, kinds,),
        None
    );
    // Cursor above the panel.
    assert_eq!(
        find_menu_row_y(anchor_y - 1.0, anchor_y, panel_h, row_h, sep_h, kinds,),
        None
    );
    // Cursor below the last row.
    assert_eq!(
        find_menu_row_y(anchor_y + 1000.0, anchor_y, panel_h, row_h, sep_h, kinds,),
        None
    );
    // Empty menu: always None.
    assert_eq!(
        find_menu_row_y(anchor_y + 10.0, anchor_y, panel_h, row_h, sep_h, []),
        None
    );
}

#[test]
fn picker_overlay_projection_installs_the_vertical_context_menu() {
    let menu = picker_context_menu(
        command_picker_list(
            "",
            3,
            &kettle_config::keybinds::defaults(),
            &kettle_i18n::Translator::new(kettle_i18n::Language::En),
            None,
            Some(&[]), false, kettle_config::BroadcastDefault::default(),
        ),
        (480.0, 240.0),
        (8.0, 16.0),
        (8.0, 16.0),
        0.0,
    )
    .expect("an active command picker must install the shared vertical panel");

    assert!(menu.rows.len() > 3);
    // The fourth command, one row below the Tabs heading.
    assert_eq!(menu.highlight, 4);
    assert_eq!(kettle_render::menu_row_option(&menu.rows, menu.highlight), Some(3));
    assert!(menu.rows.iter().all(|row| !row.separator));

    // The theme picker's rows use the same panel.
    let tr = kettle_i18n::Translator::new(kettle_i18n::Language::En);
    let themes = super::theme_picker_list("", 2, "TokyoNight Night", &tr);
    let menu = picker_context_menu(
        themes,
        (480.0, 240.0),
        (8.0, 16.0),
        (8.0, 16.0),
        0.0,
    )
    .expect("an active theme picker must install the shared vertical panel");
    assert_eq!(menu.rows.len(), kettle_config::Theme::list().len());
    assert_eq!(menu.highlight, 2);
}

/// Terminator's right-click menu, row for row, plus the rows Ghostty adds.
///
/// Set Window Title, Split Auto, and Zoom/Restore must be in the menu, not
/// only on keybinds, because Terminator presents them there and users reach
/// for the mouse to find them.
///
/// Building a real menu needs a live App, so the row list is pinned at the
/// source. Terminator's own set is `terminal_popup_menu.py`.
#[test]
fn the_context_menu_carries_every_terminator_row() {
    let src = production_source();
    let body = src
        .split("fn context_menu_items(")
        .nth(1)
        .and_then(|b| b.split("\n    /// ").next())
        .expect("context_menu_items body");
    let edit_rows = src
        .split("fn terminal_edit_menu_rows(")
        .nth(1)
        .and_then(|body| body.split("\n}").next())
        .expect("terminal_edit_menu_rows body");
    let body = format!("{body}{edit_rows}");
    use kettle_i18n::{Language, Text as T, Translator};
    let en = Translator::new(Language::En);
    for (key, row, action) in [
        (T::MenuCopy, "Copy", "Action::Copy"),
        (T::MenuPaste, "Paste", "Action::Paste"),
        (
            T::MenuSetWindowTitle,
            "Set Window Title…",
            "Action::EditWindowTitle",
        ),
        (T::MenuSplitAuto, "Split Auto", "Action::SplitAuto"),
        (T::MenuSplitRight, "Split Right", "Action::SplitRight"),
        (T::MenuSplitDown, "Split Down", "Action::SplitDown"),
        (T::MenuClosePane, "Close Pane", "Action::ClosePane"),
        (T::MenuNewTab, "New Tab", "Action::NewTab"),
        (T::MenuSetGroup, "Set Group…", "Action::CreateGroup"),
        // Rows Ghostty adds to Terminator's set.
        (T::MenuSplitLeft, "Split Left", "Action::SplitLeft"),
        (T::MenuSplitUp, "Split Up", "Action::SplitUp"),
        (T::MenuCloseTab, "Close Tab", "Action::CloseTab"),
        (T::MenuNewWindow, "New Window", "Action::NewWindow"),
        (T::MenuCloseWindow, "Close Window", "Action::CloseWindow"),
        (T::MenuSetTabTitle, "Set Tab Title…", "Action::EditTabTitle"),
        (
            T::MenuSetPaneTitle,
            "Set Pane Title…",
            "Action::EditPaneTitle",
        ),
        (T::MenuResetTerminal, "Reset Terminal", "Action::Reset"),
    ] {
        // The row reads as Terminator's in English.
        assert_eq!(en.text(key), row);
        // Checked as a PAIR, not as two independent tokens: "row present"
        // and "action present" both still hold if two rows swap actions,
        // which is exactly the bug that sends a click somewhere else.
        // Matching per menu ENTRY also stops a key that appears in a
        // nearby comment from standing in for the row itself.
        let needle = format!("T::{key:?})");
        let entry = body
            .split("ContextMenuItem::")
            .find(|chunk| {
                chunk
                    .split("label:")
                    .nth(1)
                    .and_then(|rest| rest.split("action:").next())
                    .is_some_and(|label| label.contains(&needle))
            })
            .unwrap_or_else(|| panic!("the context menu is missing Terminator's {row:?} row"));
        assert!(
            entry.contains(action),
            "{row:?} must dispatch {action} — the row and its action must \
                 stay together, found entry: {entry:?}"
        );
    }
    // Read only is a check box row with its own builder, which
    // `menu_text_tests` drives directly; here it must stay in the menu.
    assert_eq!(en.text(T::MenuReadOnly), "Read only");
    assert!(
        body.contains("read_only_menu_item(read_only, &tr)"),
        "the context menu is missing Terminator's \"Read only\" row"
    );
    // Zoom swaps label with the state rather than sitting on one word,
    // matching Terminator's Zoom/Restore pair.
    assert_eq!(en.text(T::MenuZoom), "Zoom");
    assert_eq!(en.text(T::MenuRestore), "Restore");
    assert!(
        body.contains("if zoomed { T::MenuRestore } else { T::MenuZoom }")
            && body.contains("Action::ToggleZoom"),
        "the zoom row must show Restore while zoomed and Zoom otherwise"
    );
    // Splitting a zoomed pane has nothing to put the new pane beside, and
    // `filter_disabled` drops the rows rather than greying them out.
    assert_eq!(
        body.matches("enabled: !zoomed,").count(),
        5,
        "all five split rows must be gated on the zoom state"
    );
}

#[test]
fn context_menu_middle_click_dismisses_before_paste_or_tab_close() {
    let src = production_source();
    assert!(
        src.matches("if ws.context_menu.is_some() && bcode != 2")
            .count()
            >= 2,
        "GUI and ctl mouse paths must dismiss an open context menu on left/middle click; \
             only right-click may fall through to relocate it"
    );
    let gui_menu_gate = src
        .find("if ws.context_menu.is_some() && bcode != 2")
        .expect("GUI context-menu dismiss gate present");
    let middle_paste = src
        .find("if bcode == 1 && !self.cfg.disable_mouse_paste")
        .expect("middle paste path present");
    assert!(
        gui_menu_gate < middle_paste,
        "open context menu must preempt middle-click paste behind it"
    );
}

#[test]
fn next_context_menu_highlight_skips_separators_and_disabled() {
    use super::{ContextMenuItem, next_context_menu_highlight};
    use kettle_config::Action;
    // Layout: [Copy(disabled), Paste, Separator, SplitRight,
    //          ClosePane(disabled), Separator, NewTab]
    // Indices:  0               1      2          3
    //           4                       5          6
    // Enabled-only walk should land 1 → 3 → 6 → 1 (wrap).
    let items = vec![
        ContextMenuItem::Item {
            label: "Copy",
            action: Action::Copy,
            enabled: false,
        },
        ContextMenuItem::Item {
            label: "Paste",
            action: Action::Paste,
            enabled: true,
        },
        ContextMenuItem::Separator,
        ContextMenuItem::Item {
            label: "Split Right",
            action: Action::SplitRight,
            enabled: true,
        },
        ContextMenuItem::Item {
            label: "Close Pane",
            action: Action::ClosePane,
            enabled: false,
        },
        ContextMenuItem::Separator,
        ContextMenuItem::Item {
            label: "New Tab",
            action: Action::NewTab,
            enabled: true,
        },
    ];
    // ↓ from Paste (1) skips Separator(2) → SplitRight(3).
    assert_eq!(next_context_menu_highlight(&items, 1, 1), 3);
    // ↓ from SplitRight(3) skips disabled ClosePane(4) + Separator
    // (5) → NewTab(6).
    assert_eq!(next_context_menu_highlight(&items, 3, 1), 6);
    // ↓ from NewTab(6) wraps past disabled Copy(0) → Paste(1).
    assert_eq!(next_context_menu_highlight(&items, 6, 1), 1);
    // ↑ from Paste(1) wraps past disabled Copy(0) → NewTab(6).
    assert_eq!(next_context_menu_highlight(&items, 1, -1), 6);
    // No enabled items at all — return `current` unchanged so the
    // caller doesn't crash. (Defensive — caller shouldn't open an
    // empty menu, but the guard exists.)
    let all_disabled = vec![ContextMenuItem::Separator];
    assert_eq!(next_context_menu_highlight(&all_disabled, 0, 1), 0);
}

/// A card menu's rows are ordinary rows: dispatchable, clicked with what
/// the menu captured, reachable by mnemonic and by typing, and measured
/// by their label.
#[test]
fn a_card_menu_row_is_an_ordinary_menu_row() {
    use super::{
        ContextMenuClick, ContextMenuItem, MediaMenuAction, MediaTarget, assign_mnemonics,
        context_menu_item_columns, item_is_dispatchable, item_to_click, typeahead_match,
    };
    let target = MediaTarget {
        pane: 3,
        nonce: kettle_core::InlineNonce::new([1, 2, 3, 4, 5, 6]).unwrap(),
        item: 9,
        generation: 2,
    };
    let rows = [
        ContextMenuItem::Media {
            label: "Open",
            target,
            action: MediaMenuAction::View,
        },
        ContextMenuItem::Media {
            label: "Open in Preview",
            target,
            action: MediaMenuAction::OpenOutside(crate::media::Outside::Image(
                crate::media::Viewer::Preview,
            )),
        },
    ];
    for (index, row) in rows.iter().enumerate() {
        assert!(item_is_dispatchable(row));
        let Some(ContextMenuClick::Media {
            target: clicked,
            action,
        }) = item_to_click(row, index)
        else {
            panic!("row {index} is not a media click");
        };
        assert_eq!(clicked, target);
        assert_eq!(
            action,
            [
                MediaMenuAction::View,
                MediaMenuAction::OpenOutside(crate::media::Outside::Image(
                    crate::media::Viewer::Preview,
                ))
            ][index]
        );
    }
    assert!(context_menu_item_columns(&rows[1], "") >= "Open in Preview".len());
    let mnemonics = assign_mnemonics(&rows, &[]);
    assert!(mnemonics.iter().all(Option::is_some), "{mnemonics:?}");
    assert_ne!(mnemonics[0].map(|m| m.1), mnemonics[1].map(|m| m.1));
    assert_eq!(typeahead_match(&rows, "open in"), Some(1));
}

/// The shared row→click mapper must recognise EVERY dispatchable row type,
/// so the keyboard Enter / Space + mnemonic paths reach the same rows the
/// mouse hit-test does. A row type it misses is a keyboard dead-end.
#[test]
fn item_to_click_maps_every_dispatchable_row_type() {
    use super::{ContextMenuClick, ContextMenuItem, UrlHow, item_to_click};
    use kettle_config::Action;

    // Enabled Item / DynamicItem → Action.
    assert!(matches!(
        item_to_click(
            &ContextMenuItem::Item {
                label: "Copy",
                action: Action::Copy,
                enabled: true
            },
            0
        ),
        Some(ContextMenuClick::Action(_))
    ));
    assert!(matches!(
        item_to_click(
            &ContextMenuItem::DynamicItem {
                label: "Bold".into(),
                action: Action::Copy,
                enabled: true,
                toggle: None
            },
            0
        ),
        Some(ContextMenuClick::Action(_))
    ));
    // Submenu → DrillIntoSubmenu(idx) — carries the row index so the
    // dispatcher knows which level to descend into.
    assert!(matches!(
        item_to_click(
            &ContextMenuItem::Submenu {
                label: "Theme".into(),
                items: vec![]
            },
            7
        ),
        Some(ContextMenuClick::DrillIntoSubmenu(7))
    ));
    // Lua item → LuaMenuItem.
    assert!(matches!(
        item_to_click(
            &ContextMenuItem::LuaItem {
                label: "Plugin".into(),
                lua_idx: 3
            },
            0
        ),
        Some(ContextMenuClick::LuaMenuItem(3))
    ));
    // Config command → ConfigCommand.
    assert!(matches!(
        item_to_click(
            &ContextMenuItem::ConfigItem {
                label: "Clear".into(),
                command: "clear".into(),
            },
            0
        ),
        Some(ContextMenuClick::ConfigCommand(_))
    ));
    // Profile choices → SetProfile.
    assert!(matches!(
        item_to_click(
            &ContextMenuItem::ProfileChoice {
                label: "work".into(),
                profile: "work".into()
            },
            0
        ),
        Some(ContextMenuClick::SetProfile(_))
    ));
    // New-tab ▾ shell choice → NewTabWithArgv.
    assert!(matches!(
        item_to_click(
            &ContextMenuItem::NewTabShell {
                label: "bash".into(),
                argv: vec!["bash".into()]
            },
            0
        ),
        Some(ContextMenuClick::NewTabWithArgv(_))
    ));
    // URL-aware rows → Url { how } carrying the captured
    // address, for both the Open and Copy flavors.
    assert!(matches!(
        item_to_click(
            &ContextMenuItem::UrlItem {
                label: "Open Link",
                url: "https://example.com".into(),
                how: super::UrlHow::Open,
                pane: Some(7),
            },
            0
        ),
        // The pane the link came from rides along to the click.
        Some(ContextMenuClick::Url {
            how: super::UrlHow::Open,
            pane: Some(7),
            ..
        })
    ));
    assert!(matches!(
        item_to_click(
            &ContextMenuItem::UrlItem {
                label: "Copy Link Address",
                url: "https://example.com".into(),
                how: UrlHow::Copy,
                pane: Some(7),
            },
            0
        ),
        Some(ContextMenuClick::Url {
            how: UrlHow::Copy,
            ..
        })
    ));
    // Non-dispatchable rows → None (disabled item + separator).
    assert!(
        item_to_click(
            &ContextMenuItem::Item {
                label: "Copy",
                action: Action::Copy,
                enabled: false
            },
            0
        )
        .is_none()
    );
    assert!(item_to_click(&ContextMenuItem::Separator, 0).is_none());
}

/// Profile choice leaves must be keyboard-navigable, otherwise drilling
/// into a Profile ▸ submenu leaves ↑/↓ unable to land on any row.
#[test]
fn profile_choices_are_keyboard_navigable() {
    use super::{ContextMenuItem, item_is_dispatchable};
    assert!(item_is_dispatchable(&ContextMenuItem::ProfileChoice {
        label: "work".into(),
        profile: "work".into()
    }));
}

#[test]
fn submenu_transitions_reclamp_the_new_panel() {
    let src = super::production_source();
    let call = "self.reclamp_context_menu(ws, (width as f32, height as f32));";
    let drill = src
        .split("ContextMenuClick::DrillIntoSubmenu(idx) => {")
        .nth(1)
        .unwrap()
        .split("ContextMenuClick::Action(action) =>")
        .next()
        .unwrap();
    assert!(drill.contains("self.enter_context_submenu(ws, idx)"));
    let enter = finding_body(include_str!("menus.rs"), "enter_context_submenu");
    assert!(enter.contains("self.reclamp_context_menu(ws, (surface.0 as f32, surface.1 as f32))"));
    let back = src
        .split("fn context_menu_back(")
        .nth(1)
        .unwrap()
        .split("fn context_menu_activate(")
        .next()
        .unwrap();
    assert!(back.find(call).unwrap() < back.find("return;").unwrap());
}

#[test]
fn clamp_context_menu_anchor_keeps_panel_on_screen() {
    use super::clamp_context_menu_anchor;
    // 800x600 surface, 200x300 panel — anchors inside the safe
    // region pass through unchanged.
    assert_eq!(
        clamp_context_menu_anchor((100.0, 100.0), (200.0, 300.0), (800.0, 600.0)),
        (100.0, 100.0)
    );
    // Right-click near the bottom-right corner gets clamped so the
    // panel still fits with the 4-px margin (max_x = 800 - 200 - 4
    // = 596, max_y = 600 - 300 - 4 = 296).
    assert_eq!(
        clamp_context_menu_anchor((780.0, 580.0), (200.0, 300.0), (800.0, 600.0)),
        (596.0, 296.0)
    );
    // Right-click in the top-left corner clamps up against the
    // 4-px screen-edge margin so the panel doesn't glue to the
    // bezel.
    assert_eq!(
        clamp_context_menu_anchor((0.0, 0.0), (200.0, 300.0), (800.0, 600.0)),
        (4.0, 4.0)
    );
    // Pathological: panel larger than the surface — anchor clamps
    // to the 4-px margin without producing a NaN / negative.
    let (x, y) = clamp_context_menu_anchor((100.0, 100.0), (2000.0, 2000.0), (800.0, 600.0));
    assert!(x >= 4.0 && y >= 4.0);

    // An anchor that was valid on the old surface must be re-clamped when
    // a DPI transition or user resize shrinks the window underneath an
    // already-open menu.
    assert_eq!(
        clamp_context_menu_anchor((596.0, 296.0), (200.0, 300.0), (420.0, 320.0)),
        (216.0, 16.0)
    );
}

#[test]
fn context_menu_anchor_scales_once_across_dpi_then_reclamps() {
    use super::{clamp_context_menu_anchor, scale_context_menu_anchor};

    let scaled = scale_context_menu_anchor((100.0, 50.0), 1.0, 1.5);
    assert_eq!(scaled, (150.0, 75.0));
    assert_eq!(
        clamp_context_menu_anchor(scaled, (200.0, 100.0), (320.0, 180.0)),
        (116.0, 75.0),
        "the logical anchor should scale before the new physical surface clamps it"
    );
    assert_eq!(
        scale_context_menu_anchor(scaled, 1.5, 1.5),
        scaled,
        "recording the new scale must make later same-DPI resizes idempotent"
    );
    assert_eq!(
        scale_context_menu_anchor((12.0, 34.0), 0.0, 2.0),
        (12.0, 34.0),
        "invalid prior scale must fail closed"
    );
    assert_eq!(
        scale_context_menu_anchor((12.0, 34.0), 1.0, f64::NAN),
        (12.0, 34.0),
        "invalid current scale must fail closed"
    );
}

#[test]
fn context_menu_panel_clamp_makes_oversized_panel_fit_with_margin() {
    use super::{clamp_context_menu_anchor, clamp_context_menu_panel};

    let surface = (800.0, 600.0);
    assert_eq!(
        clamp_context_menu_panel((200.0, 300.0), surface),
        (200.0, 300.0),
        "an already-fitting panel must keep its natural size"
    );
    let panel = clamp_context_menu_panel((2000.0, 2000.0), surface);
    assert_eq!(panel, (792.0, 592.0));
    let anchor = clamp_context_menu_anchor((780.0, 580.0), panel, surface);
    assert_eq!(anchor, (4.0, 4.0));
    assert!(anchor.0 + panel.0 <= surface.0 - 4.0);
    assert!(anchor.1 + panel.1 <= surface.1 - 4.0);
}

#[test]
fn context_menu_requires_one_real_row_and_content_column() {
    let cell = (9.6, 18.25);
    let threshold = (
        8.0 + kettle_render::menu::H_PAD + cell.0,
        8.0 + cell.1 + kettle_render::menu::ROW_PAD,
    );
    assert!(context_menu_surface_can_fit_row(threshold, cell));
    assert!(!context_menu_surface_can_fit_row(
        (threshold.0 - 0.01, threshold.1),
        cell
    ));
    assert!(!context_menu_surface_can_fit_row(
        (threshold.0, threshold.1 - 0.01),
        cell
    ));
    assert!(!context_menu_surface_can_fit_row(
        (f32::NAN, threshold.1),
        cell
    ));
}

#[test]
fn oversized_menu_hint_is_removed_before_label_ellipsis() {
    use unicode_width::UnicodeWidthStr as _;

    let mut row = ContextMenuRow {
        toggle: None,
        swatches: None,
        matched_chars: None,
        label: "Visible label".to_string(),
        separator: false,
        enabled: true,
        hint: "Ctrl+".repeat(1000),
        ..Default::default()
    };
    fit_context_menu_row(&mut row, 5);
    assert!(row.hint.is_empty());
    assert!(!row.label.is_empty());
    assert!(row.label.width() <= 5);
}

#[test]
fn context_menu_width_covers_every_rendered_row_shape() {
    use unicode_width::UnicodeWidthStr as _;

    let submenu = ContextMenuItem::Submenu {
        label: "主题".into(),
        items: vec![],
    };
    // The submenu sign is the row's right-aligned hint.
    assert_eq!(
        context_menu_item_columns(&submenu, "▸"),
        "主题".width() + "▸".width() + 2
    );

    let profile = ContextMenuItem::ProfileChoice {
        label: "👩‍💻 work".into(),
        profile: "work".into(),
    };
    assert_eq!(
        context_menu_item_columns(&profile, "ignored"),
        "👩‍💻 work".width()
    );

    let hinted = ContextMenuItem::Item {
        label: "Copy",
        action: Action::Copy,
        enabled: true,
    };
    assert_eq!(
        context_menu_item_columns(&hinted, "Ctrl+界"),
        "Copy".width() + "Ctrl+界".width() + 2
    );
}

#[test]
fn context_menu_label_ellipsis_is_bounded_and_utf8_safe() {
    use super::ellipsize_menu_label;
    use unicode_width::UnicodeWidthStr as _;

    assert_eq!(ellipsize_menu_label("Short", 10), "Short");
    assert_eq!(ellipsize_menu_label("abcdef", 5), "abcd…");
    assert_eq!(ellipsize_menu_label("éclair", 4), "écl…");
    assert_eq!(ellipsize_menu_label("👩‍💻abc", 3), "👩‍💻…");
    assert_eq!(ellipsize_menu_label("anything", 1), "…");
    assert_eq!(ellipsize_menu_label("anything", 0), "");
    for budget in 0..=8 {
        assert!(ellipsize_menu_label("multi-byte 中文 label", budget).width() <= budget);
    }
}

#[test]
fn finding_short_menu_keeps_one_complete_row() {
    let limit = include_str!("menus.rs")
        .split("fn context_menu_height_limit(")
        .nth(1)
        .and_then(|body| body.split("\n}\n").next())
        .expect("the height limit");
    assert!(
        limit.contains(".max(row_h)"),
        "menu breathing room must yield to one complete row"
    );
    let body = finding_body(include_str!("menus.rs"), "context_menu_level_geometry");
    assert!(body.contains("context_menu_height_limit(surface_h, row_h)"));
}

#[test]
fn finding_ungroup_menu_checks_the_whole_tab() {
    let body = finding_body(include_str!("menus.rs"), "context_menu_items");
    let group = body
        .split("let has_group =")
        .nth(1)
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    assert!(
        group.contains("tab_pane_ids"),
        "Ungroup Tab availability must consider siblings"
    );
}

#[test]
fn pending_shell_action_runs_the_latest_shortcut_on_completion() {
    let mut pending = super::PendingShellAction::default();
    assert_eq!(pending.request(1, 0, None), None);
    assert_eq!(pending.request(2, 1, None), None);
    let shells = vec![
        ("First".into(), vec!["first".into()]),
        ("Second".into(), vec!["second".into()]),
    ];
    assert_eq!(pending.complete(&shells), Some((2, vec!["second".into()])));
    assert_eq!(pending.complete(&shells), None);
    for (language, text) in [
        (kettle_i18n::Language::En, "Detecting shells…"),
        (kettle_i18n::Language::Es, "Detectando shells…"),
    ] {
        let tr = kettle_i18n::Translator::new(language);
        let items = App::shell_menu_items(None, Some(&[]), &tr);
        assert!(matches!(items.as_slice(), [ContextMenuItem::Info { label, .. }] if label == text));
    }
    assert_eq!(
        pending.request(1, 1, Some(&shells)),
        Some(vec!["second".into()])
    );
    assert_eq!(pending.request(1, 0, None), None);
    assert_eq!(
        pending.request(2, 1, Some(&shells)),
        Some(vec!["second".into()])
    );
    assert_eq!(
        pending.complete(&shells),
        None,
        "a newer ready shortcut supersedes the held shortcut"
    );
}

#[test]
fn loading_shell_menu_survives_construction_and_can_refresh() {
    for language in [kettle_i18n::Language::En, kettle_i18n::Language::Es] {
        let tr = kettle_i18n::Translator::new(language);
        let items = filter_disabled(App::shell_menu_items(None, Some(&[]), &tr));
        assert_eq!(items.len(), 1, "the loading menu must have a visible row");
        assert!(!super::item_is_dispatchable(&items[0]));
        assert!(App::shell_menu_is_loading(&items, &tr));
        let shells = vec![("Test shell".into(), vec!["test-shell".into()])];
        let ready = filter_disabled(App::shell_menu_items(Some(&shells), Some(&[]), &tr));
        assert!(!App::shell_menu_is_loading(&ready, &tr));
        assert!(ready.iter().any(|item| matches!(item,
            ContextMenuItem::NewTabShell { argv, .. } if argv == &["test-shell"])));
        assert!(!App::shell_menu_is_loading(&[], &tr));
        assert!(!App::shell_menu_is_loading(
            &[ContextMenuItem::info("About")],
            &tr
        ));
    }
}

#[test]
fn menu_copy_and_lua_dismissal_redraws_without_cursor_activity() {
    let body = finding_body(include_str!("menus.rs"), "dispatch_context_menu_click");
    let last_action = body.rfind("UrlHow::Preview").unwrap();
    assert!(
        body[last_action..].contains("request_redraw()"),
        "menu dismissal must request a frame independently of action side effects or cursor blinking"
    );
}

#[test]
fn terminal_menu_groups_commands_and_fits_800_by_600_in_both_languages() {
    use kettle_i18n::{Language, Translator};
    for language in [Language::En, Language::Es] {
        let tr = Translator::new(language);
        let mut items: Vec<_> = [
            Action::Copy,
            Action::Paste,
            Action::SelectAll,
            Action::SplitAuto,
            Action::SplitRight,
            Action::SplitLeft,
            Action::SplitDown,
            Action::SplitUp,
            Action::ClosePane,
            Action::ToggleZoom,
            Action::Reset,
            Action::TogglePaneReadOnly,
            Action::NewTab,
            Action::CloseTab,
            Action::NewWindow,
            Action::CloseWindow,
            Action::EditWindowTitle,
            Action::EditTabTitle,
            Action::EditPaneTitle,
            Action::CreateGroup,
            Action::GroupTab,
            Action::UngroupTab,
            Action::ToggleBroadcastOff,
            Action::ToggleBroadcastAll,
            Action::ToggleBroadcastWindow,
            Action::ToggleBroadcastGroup,
            Action::OpenSettings,
            Action::OpenThemePicker,
            Action::SelectCommandOutput,
            Action::StartSearch,
            Action::JumpPrevPrompt,
            Action::JumpNextPrompt,
            Action::ClearHistory,
        ]
        .into_iter()
        .map(|action| ContextMenuItem::Item {
            label: tr.text(kettle_i18n::Text::MenuPaste),
            action,
            enabled: true,
        })
        .collect();
        items.insert(
            0,
            ContextMenuItem::UrlItem {
                label: "Open Link",
                url: "https://example.test".into(),
                how: super::UrlHow::Open,
                pane: None,
            },
        );
        for i in 0..100 {
            items.push(ContextMenuItem::ConfigItem {
                label: format!("Custom {i}"),
                command: "true".into(),
            });
        }
        let grouped = super::grouped_terminal_menu(items, tr);
        assert!(matches!(grouped[0], ContextMenuItem::UrlItem { .. }));
        // A divider separates the link's rows from the clipboard's.
        assert!(matches!(grouped[1], ContextMenuItem::Separator));
        assert!(matches!(
            grouped[2],
            ContextMenuItem::Item {
                action: Action::Copy,
                ..
            }
        ));
        assert!(matches!(
            grouped[3],
            ContextMenuItem::Item {
                action: Action::Paste,
                ..
            }
        ));
        assert!(matches!(
            grouped[4],
            ContextMenuItem::Item {
                action: Action::SelectAll,
                ..
            }
        ));
        assert_eq!(
            count_rows_fitting(&grouped, 0, 592.0, 28.0, 8.0),
            grouped.len()
        );
        assert!(matches!(
            grouped[5],
            ContextMenuItem::Item {
                action: Action::SelectCommandOutput,
                ..
            }
        ));
        // Find, the prompt jumps and Clear Scrollback end the top block.
        assert!(matches!(grouped[10], ContextMenuItem::Separator));
        for item in grouped.iter().skip(11) {
            assert!(matches!(item, ContextMenuItem::Submenu { .. }));
        }
    }
}

#[test]
fn disabled_submenu_leaves_are_removed_and_empty_categories_disappear() {
    let items = vec![ContextMenuItem::Submenu {
        label: "Split".into(),
        items: vec![ContextMenuItem::Item {
            label: "Split right",
            action: Action::SplitRight,
            enabled: false,
        }],
    }];
    assert!(filter_disabled(items).is_empty());
}

#[test]
fn ancestor_menu_press_survives_dismissal_and_dispatches() {
    use super::menus::{context_menu_click_at, context_menu_contains_cursor};
    use super::modals::{ModalKind, dispatch_modal_press};
    use super::{ContextMenu, ContextMenuClick, ContextMenuState};
    let submenu = |label: &str, action| ContextMenuItem::Submenu {
        label: label.into(),
        items: vec![ContextMenuItem::Item {
            label: "Leaf",
            action,
            enabled: true,
        }],
    };
    let panel = |anchor, height| ContextMenu {
        anchor,
        rows: vec![],
        highlight: 0,
        scroll_offset: 0,
        panel_w_clamped: 160.0,
        panel_h_clamped: height,
        a11y_label: None,
        status: None,
        picker_header_height: 0.0,
        picker_footer: None,
    };
    for index in [0, 1] {
        let mut ws = WindowState::new(1, Mux::new());
        ws.context_menu = Some(ContextMenuState {
            origin: crate::app::MenuOrigin::Other,
            anchor: (10.0, 10.0),
            anchor_scale: 1.0,
            items: vec![
                submenu("Split", Action::SplitRight),
                submenu("Other", Action::Copy),
            ],
            highlight: 0,
            drill_stack: vec![],
            scroll_offset: 0,
            typeahead_buf: String::new(),
            typeahead_until: None,
        });
        // Hovering Split has already opened its child panel.
        assert!(ws.context_menu.as_mut().unwrap().enter_submenu(0));
        ws.context_menu.as_mut().unwrap().anchor = (174.0, 10.0);
        let active = panel((174.0, 10.0), 24.0);
        let parents = [panel((10.0, 10.0), 48.0)];
        let cursor = (20.0, 22.0 + index as f32 * 24.0);
        // Native and ctl presses dismiss outside modals before resolving menu rows.
        let inside = context_menu_contains_cursor(&active, &parents, cursor);
        let consumed = dispatch_modal_press(&mut ws, ModalKind::ContextMenu, inside, 0);
        assert!(!consumed, "an ancestor press must reach row dispatch");
        let menu = ws
            .context_menu
            .as_mut()
            .expect("the visible menu survives the press");
        let click = context_menu_click_at(menu, &active, &parents, cursor, 24.0, 0).unwrap();
        let ContextMenuClick::ParentRow {
            depth,
            index: selected,
        } = click
        else {
            panic!("ancestor click");
        };
        assert_eq!((depth, selected), (0, index));
        let chosen = menu.select_parent_row(depth, selected).unwrap();
        let ContextMenuClick::DrillIntoSubmenu(selected) = chosen else {
            panic!("submenu selection");
        };
        assert!(menu.enter_submenu(selected));
        assert_eq!(menu.drill_stack.len(), 1);
        assert_eq!(menu.drill_stack[0].highlight, index);
        assert!(
            matches!(&menu.items[0], ContextMenuItem::Item { action, .. } if *action == if index == 0 { Action::SplitRight } else { Action::Copy })
        );
        // A genuinely outside press still dismisses and consumes the menu.
        let inside = context_menu_contains_cursor(&active, &parents, (600.0, 400.0));
        assert!(dispatch_modal_press(
            &mut ws,
            ModalKind::ContextMenu,
            inside,
            0
        ));
        assert!(ws.context_menu.is_none());
    }
}

#[test]
fn a_disabled_copy_stays_greyed_while_other_disabled_rows_go() {
    let items = vec![
        ContextMenuItem::Item {
            label: "Copy",
            action: Action::Copy,
            enabled: false,
        },
        ContextMenuItem::Item {
            label: "Paste",
            action: Action::Paste,
            enabled: true,
        },
        ContextMenuItem::Item {
            label: "Split Right",
            action: Action::SplitRight,
            enabled: false,
        },
    ];
    let kept = filter_disabled(items);
    assert_eq!(kept.len(), 2);
    assert!(matches!(
        kept[0],
        ContextMenuItem::Item {
            action: Action::Copy,
            enabled: false,
            ..
        }
    ));
    assert!(!super::item_is_dispatchable(&kept[0]));
    assert_eq!(super::next_context_menu_highlight(&kept, 1, 1), 1);
}

#[test]
fn terminal_menu_keeps_find_and_clear_scrollback_at_the_top_level() {
    // The blind panel's context-menu round found find and clear only behind
    // submenus or the palette; iTerm2, Terminal.app and Konsole show them
    // directly.
    use kettle_i18n::{Language, Translator};
    let tr = Translator::new(Language::En);
    let items: Vec<_> = [
        Action::ClearHistory,
        Action::JumpNextPrompt,
        Action::SplitAuto,
        Action::Reset,
        Action::StartSearch,
        Action::HintMode,
        Action::SelectAll,
        Action::Paste,
        Action::JumpPrevPrompt,
        Action::SelectCommandOutput,
        Action::Copy,
    ]
    .into_iter()
    .map(|action| ContextMenuItem::Item {
        label: tr.text(kettle_i18n::Text::MenuPaste),
        action,
        enabled: true,
    })
    .collect();
    let grouped = super::grouped_terminal_menu(items, tr);
    let primary: Vec<_> = grouped
        .iter()
        .take_while(|item| !matches!(item, ContextMenuItem::Separator))
        .map(|item| match item {
            ContextMenuItem::Item { action, .. } => action.clone(),
            _ => panic!("unexpected primary row"),
        })
        .collect();
    assert_eq!(
        primary,
        [
            Action::Copy,
            Action::Paste,
            Action::SelectAll,
            Action::SelectCommandOutput,
            Action::HintMode,
            Action::StartSearch,
            Action::JumpPrevPrompt,
            Action::JumpNextPrompt,
            Action::ClearHistory,
        ]
    );
    // Reset stays in the Pane submenu.
    assert!(grouped.iter().any(|item| matches!(
        item,
        ContextMenuItem::Submenu { items, .. }
            if items.iter().any(|row| matches!(row, ContextMenuItem::Item { action: Action::Reset, .. }))
    )));
}

/// Paint, pointer hit testing and screen-reader bounds agree on every row of
/// every open level, in a scrolled, cut panel as well: the rect the renderer
/// lays a row out in is the rect a click picks that row from and the rect a
/// screen reader is given. The rounded chrome changes none of them. A hint
/// sentence the menu wrapped over several Info lines paints as stacked lines
/// inside the panel, each picked by a click on its own rect, and reads as one
/// item whose bounds cover every line.
#[test]
fn painted_menu_rows_match_hit_testing_and_accessibility_bounds() {
    use super::accessibility::{
        accessibility_modal_id, modal_accessibility_projection, nest_context_menu_accessibility,
    };
    use super::menus::context_menu_click_at;
    use super::{ContextMenu, ContextMenuClick, ContextMenuLevel, ContextMenuState};
    let cell = (8.0, 17.0);
    let row_h = kettle_render::menu::row_height(cell.1);
    let actions = [
        Action::Copy,
        Action::Paste,
        Action::SplitRight,
        Action::SplitDown,
        Action::NewTab,
        Action::ClosePane,
        Action::SelectAll,
        Action::NewWindow,
    ];
    // Two separators break up the leaves; the panel shows five rows' worth.
    let mut items: Vec<ContextMenuItem> = actions
        .iter()
        .map(|action| ContextMenuItem::Item {
            label: "Leaf",
            action: action.clone(),
            enabled: true,
        })
        .collect();
    items.insert(3, ContextMenuItem::Separator);
    items.insert(7, ContextMenuItem::Separator);
    let hint_lines = ["Hold Shift to", "select text while", "a program has the mouse"];
    let mut parent_items: Vec<ContextMenuItem> = hint_lines
        .iter()
        .enumerate()
        .map(|(line, label)| ContextMenuItem::Info {
            label: (*label).into(),
            secondary: true,
            continued: line > 0,
        })
        .collect();
    parent_items.extend([
        ContextMenuItem::Separator,
        ContextMenuItem::Submenu {
            label: "Split".into(),
            items: items.clone(),
        },
        ContextMenuItem::Separator,
        ContextMenuItem::Submenu {
            label: "More".into(),
            items: items.clone(),
        },
    ]);
    let parent_h = 5.0 * row_h + 2.0 * kettle_render::menu::SEP_H;
    let panel = |items: &[ContextMenuItem], anchor, scroll_offset, height| ContextMenu {
        anchor,
        rows: items
            .iter()
            .map(|item| kettle_render::ContextMenuRow {
                toggle: None,
                swatches: None,
                matched_chars: None,
                label: match item {
                    ContextMenuItem::Info { label, .. } => label.clone(),
                    _ => "Leaf".into(),
                },
                separator: matches!(item, ContextMenuItem::Separator),
                enabled: !matches!(item, ContextMenuItem::Info { .. }),
                hint: String::new(),
                ..Default::default()
            })
            .collect(),
        highlight: 0,
        scroll_offset,
        panel_w_clamped: 200.0,
        panel_h_clamped: height,
        a11y_label: None,
        status: None,
        picker_header_height: 0.0,
        picker_footer: None,
    };
    let parent = panel(&parent_items, (40.0, 30.0), 0, parent_h);
    let active = panel(&items, (300.0, 30.0), 2, 5.0 * row_h);
    let mut ws = WindowState::new(1, Mux::new());
    ws.context_menu = Some(ContextMenuState {
        origin: crate::app::MenuOrigin::Other,
        anchor: active.anchor,
        anchor_scale: 1.0,
        items: items.clone(),
        highlight: 2,
        drill_stack: vec![ContextMenuLevel {
            anchor: parent.anchor,
            anchor_scale: 1.0,
            items: parent_items,
            highlight: 4,
            scroll_offset: 0,
        }],
        scroll_offset: active.scroll_offset,
        typeahead_buf: String::new(),
        typeahead_until: None,
    });
    let overlay = kettle_render::Overlay {
        context_menu: Some(panel(&items, active.anchor, 2, 5.0 * row_h)),
        context_menu_parents: vec![panel(
            &ws.context_menu.as_ref().unwrap().drill_stack[0].items,
            parent.anchor,
            0,
            parent_h,
        )],
        ..kettle_render::Overlay::default()
    };
    let mut projection =
        modal_accessibility_projection(&overlay, (800.0, 600.0), cell, 1.0, &EN_TEXT);
    // As the window's accessibility tree builds it.
    nest_context_menu_accessibility(&mut projection, &ws, &overlay, cell.1, &EN_TEXT);
    let node = |kind: u64, index: usize| {
        projection
            .nodes
            .iter()
            .find(|(id, _)| *id == accessibility_modal_id(kind, index + 1))
            .map(|(_, node)| node)
    };
    let bounds = |kind: u64, index: usize| node(kind, index).and_then(|node| node.bounds());
    let ax_rect = |(x, y, w, h): (f32, f32, f32, f32)| {
        accesskit::Rect::new(x as f64, y as f64, (x + w) as f64, (y + h) as f64)
    };
    let menu = ws.context_menu.as_ref().unwrap();
    let mut wrapped_checked = false;
    for (kind, level, level_items, depth) in [
        (2, &active, &items[..], None),
        (40, &parent, &menu.drill_stack[0].items[..], Some(0)),
    ] {
        let painted = kettle_render::context_menu_row_rects(level, cell);
        assert!(!painted.is_empty());
        let painted_at = |row: usize| {
            painted
                .iter()
                .find(|(index, _)| *index == row)
                .map(|(_, rect)| *rect)
        };
        let mut items_hit = 0;
        for &(index, (x, y, w, h)) in &painted {
            let separator = level.rows[index].separator;
            match &level_items[index] {
                ContextMenuItem::Separator => {}
                ContextMenuItem::Info { continued, .. } => {
                    // Each wrapped line paints in its own row, inside the
                    // rounded panel and below the line before it.
                    let (px, py) = level.anchor;
                    let (pw, ph) = (level.panel_w_clamped, level.panel_h_clamped);
                    assert!(
                        x >= px && y >= py && x + w <= px + pw && y + h <= py + ph,
                        "hint line {index} at depth {depth:?} leaves its panel"
                    );
                    if *continued {
                        let (_, above_y, _, above_h) = painted_at(index - 1).unwrap();
                        assert_eq!(y, above_y + above_h, "hint line {index} stacks");
                        assert!(
                            node(kind, index).is_none(),
                            "a continued hint line leaves the tree"
                        );
                    } else {
                        let end = index
                            + 1
                            + level_items[index + 1..]
                                .iter()
                                .take_while(|item| {
                                    matches!(item, ContextMenuItem::Info { continued: true, .. })
                                })
                                .count();
                        assert!(end - index > 1, "the hint is wrapped");
                        let (x0, y0, x1, y1) = (index..end)
                            .map(|line| painted_at(line).unwrap())
                            .fold(
                                (f32::MAX, f32::MAX, f32::MIN, f32::MIN),
                                |(x0, y0, x1, y1), (x, y, w, h)| {
                                    (x0.min(x), y0.min(y), x1.max(x + w), y1.max(y + h))
                                },
                            );
                        assert_eq!(
                            bounds(kind, index),
                            Some(ax_rect((x0, y0, x1 - x0, y1 - y0))),
                            "the hint's bounds cover every line at depth {depth:?}"
                        );
                        assert_eq!(
                            node(kind, index).and_then(|node| node.label()),
                            Some(hint_lines.join(" ").as_str())
                        );
                        wrapped_checked = true;
                    }
                }
                _ => assert_eq!(
                    bounds(kind, index),
                    Some(ax_rect((x, y, w, h))),
                    "screen-reader bounds of row {index} at depth {depth:?}"
                ),
            }
            for cursor in [
                (x, y),
                (x + w * 0.5, y + h * 0.5),
                (x + w - 0.25, y + h - 0.25),
            ] {
                let click = context_menu_click_at(menu, &active, &overlay.context_menu_parents, cursor, row_h, 0);
                match (click, depth) {
                    (None, _) => assert!(separator, "row {index} misses at {cursor:?}"),
                    (Some(ContextMenuClick::Action(action)), None) => {
                        assert!(!separator);
                        let ContextMenuItem::Item { action: want, .. } = &items[index] else {
                            panic!("row {index} is not a leaf");
                        };
                        assert_eq!(&action, want, "row {index} at {cursor:?}");
                        items_hit += 1;
                    }
                    (Some(ContextMenuClick::ParentRow { depth: hit, index: row }), Some(d)) => {
                        assert_eq!((hit, row), (d, index), "parent row at {cursor:?}");
                        items_hit += 1;
                    }
                    _ => panic!("row {index} at {cursor:?} resolved to the wrong level"),
                }
            }
        }
        assert!(items_hit > 0);
    }
    assert!(wrapped_checked, "the parent level holds a wrapped hint");
}

/// The confirm-close radio labels name what each mode asks about, never one
/// gesture: the titlebar close also asks under the default `busy` when a pane
/// runs a program, and under `busy-or-multiple` for a one-pane window that
/// runs one, so a label that claimed the titlebar for `always` alone would
/// mislead.
#[test]
fn confirm_close_radio_labels_do_not_single_out_the_titlebar() {
    use kettle_i18n::Text;
    for language in [kettle_i18n::Language::En, kettle_i18n::Language::Es] {
        let tr = kettle_i18n::Translator::new(language);
        for text in [
            Text::MenuPrefConfirmAlways,
            Text::MenuPrefConfirmBusy,
            Text::MenuPrefConfirmBusyOrMultiple,
            Text::MenuPrefConfirmMultiple,
            Text::MenuPrefConfirmNever,
        ] {
            let label = tr.text(text).to_lowercase();
            assert!(
                !label.contains("titlebar") && !label.contains("barra de título"),
                "{language:?}: {label:?}"
            );
        }
    }
}

/// The prompt-jump rows' claims: a jump up would move the view, one down
/// would not, as with every retained prompt above a view at the bottom.
fn prompt_above_only() -> kettle_core::KeyboardClaims {
    kettle_core::KeyboardClaims {
        prompt_above: true,
        prompt_below: false,
        ..kettle_core::KeyboardClaims::default()
    }
}

fn menu_rows(items: &[ContextMenuItem]) -> Vec<(&'static str, Action, bool)> {
    items
        .iter()
        .map(|item| match item {
            ContextMenuItem::Item {
                label,
                action,
                enabled,
            } => (*label, action.clone(), *enabled),
            _ => panic!("unexpected row kind"),
        })
        .collect()
}

/// Previous Prompt and Next Prompt are offered once the pane holds a
/// retained prompt mark, and each is enabled when a jump that way would
/// move the view: with a prompt above only, Previous is enabled, Next is
/// not, and the menu then shows Previous alone.
#[test]
fn prompt_rows_need_a_prompt_mark_and_follow_the_jump_claims() {
    let both = kettle_core::KeyboardClaims {
        prompt_above: true,
        prompt_below: true,
        ..kettle_core::KeyboardClaims::default()
    };
    assert!(super::prompt_menu_rows(false, &both, &EN_TEXT).is_empty());
    assert_eq!(
        menu_rows(&super::prompt_menu_rows(true, &both, &EN_TEXT)),
        [
            ("Previous Prompt", Action::JumpPrevPrompt, true),
            ("Next Prompt", Action::JumpNextPrompt, true),
        ]
    );
    let rows = super::prompt_menu_rows(true, &prompt_above_only(), &EN_TEXT);
    assert_eq!(
        menu_rows(&rows),
        [
            ("Previous Prompt", Action::JumpPrevPrompt, true),
            ("Next Prompt", Action::JumpNextPrompt, false),
        ]
    );
    assert_eq!(
        menu_rows(&filter_disabled(rows)),
        [("Previous Prompt", Action::JumpPrevPrompt, true)]
    );
}

/// The hint column shows the chord bound to each jump, a rebound chord once
/// the user rebinds it, and nothing once it is unbound.
#[test]
fn prompt_row_hints_follow_rebinds_and_vanish_when_unbound() {
    use kettle_config::keybinds::parse_trigger;
    let chord = |text: &str| {
        parse_trigger(text)
            .unwrap()
            .ui_label(cfg!(target_os = "macos"))
    };
    let both = kettle_core::KeyboardClaims {
        prompt_above: true,
        prompt_below: true,
        ..kettle_core::KeyboardClaims::default()
    };
    let rows = super::prompt_menu_rows(true, &both, &EN_TEXT);
    let hints = |config: &str| {
        super::menu_item_hints(&kettle_config::Config::parse_text(config).keybinds, &rows)
    };
    let defaults = hints("");
    // Ctrl+Up everywhere; macOS also binds Cmd+Up and may show either.
    assert!(
        [chord("ctrl+up"), chord("super+up")].contains(&defaults[0]),
        "{defaults:?}"
    );
    assert!(
        [chord("ctrl+down"), chord("super+down")].contains(&defaults[1]),
        "{defaults:?}"
    );
    let freed = "keybind = ctrl+up=unbind\nkeybind = super+up=unbind\n";
    assert_eq!(
        hints(&format!("{freed}keybind = alt+shift+p=prev_prompt")),
        [chord("alt+shift+p"), defaults[1].clone()]
    );
    assert_eq!(hints(freed), [String::new(), defaults[1].clone()]);
}

/// Under `language = es` the rows read as the palette's Spanish does.
#[test]
fn prompt_rows_are_spanish_under_language_es() {
    let cfg = kettle_config::Config::parse_text("language = es");
    let tr = kettle_i18n::Translator::new(cfg.language.resolve(|| None));
    let rows = super::prompt_menu_rows(true, &prompt_above_only(), &tr);
    let labels: Vec<_> = menu_rows(&rows).into_iter().map(|row| row.0).collect();
    assert_eq!(
        labels,
        [
            "Indicador anterior de la shell",
            "Indicador siguiente de la shell"
        ]
    );
}

/// A window whose one pane runs `/bin/sh -c SCRIPT` in a real PTY, once
/// `ready` accepts its terminal. The script sleeps after printing so its
/// screen stays put; dropping the window ends it.
#[cfg(unix)]
fn shell_window(
    script: &str,
    ready: impl Fn(&kettle_core::Terminal) -> bool,
) -> (WindowState, u64) {
    let cfg = kettle_config::Config {
        shell_integration: false,
        login_shell: false,
        ..kettle_config::Config::default()
    };
    let mut mux = Mux::new();
    // As kettle-core's command-mark fixture does: macOS fails a /dev/ptmx
    // open now and then with errno -6 while others open at the same moment.
    static OPENING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let opening = OPENING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut retries = 0;
    loop {
        match mux.new_tab_with_geometry(
            &cfg,
            kettle_core::PtyGeometry::from_cell_size(80, 24, 8, 16),
            std::sync::Arc::new(|| {}),
            &["/bin/sh".into(), "-c".into(), script.into()],
            None,
        ) {
            Err(error) if retries < 4 && format!("{error:#}").contains("failed to openpty") => {
                retries += 1;
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            opened => break opened.expect("PTY fixture"),
        }
    }
    drop(opening);
    let pane = mux.active_focus().unwrap();
    let ws = WindowState::new(1, mux);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !ready(&ws.mux.panes[&pane].term) {
        assert!(
            std::time::Instant::now() < deadline,
            "PTY fixture timed out"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    (ws, pane)
}

#[cfg(unix)]
#[test]
fn terminal_menu_copy_and_initial_focus_follow_the_current_selection() {
    use kettle_core::{Column, Line, Point, Selection, SelectionType, Side};

    let (mut ws, pane) = shell_window("printf 'known phrase'; sleep 10", |term| {
        term.term.lock().unwrap().grid()[Line(0)][Column(0)].c == 'k'
    });
    let point = Point::new(Line(0), Column(0));
    // A triple-click selects a line. A plain click elsewhere replaces the
    // range with a zero-width drag anchor.
    for (selection, copy_enabled, first_action) in [
        (None, false, Action::Paste),
        (
            Some(Selection::new(SelectionType::Lines, point, Side::Left)),
            true,
            Action::Copy,
        ),
        (
            Some(Selection::new(
                SelectionType::Simple,
                Point::new(Line(1), Column(0)),
                Side::Right,
            )),
            false,
            Action::Paste,
        ),
    ] {
        ws.mux.panes[&pane].term.term.lock().unwrap().selection = selection;
        let rows = super::terminal_edit_menu_rows(&ws, EN_TEXT);
        let items = super::filter_disabled(super::grouped_terminal_menu(Vec::from(rows), EN_TEXT));
        let first = items.iter().position(super::item_is_dispatchable).unwrap();
        let rows = menu_rows(&items);
        assert_eq!(rows[first].1, first_action);
        assert_eq!(
            rows,
            [
                ("Copy", Action::Copy, copy_enabled),
                ("Paste", Action::Paste, true),
                ("Select All", Action::SelectAll, true),
            ],
        );

        super::arm_selection_gesture(&mut ws, pane, 0);
        super::clear_selection_gesture(&mut ws);
        assert_eq!(
            ws.mux.panes[&pane]
                .term
                .term
                .lock()
                .unwrap()
                .selection
                .is_some(),
            copy_enabled,
        );
    }
}

/// A real pane offers the rows only once its output carried a prompt mark,
/// and with that prompt scrolled up into history, Previous alone is enabled.
#[cfg(unix)]
#[test]
fn a_pane_offers_prompt_rows_only_once_it_has_a_prompt_mark() {
    let lines: String = (0..40).map(|n| format!("line{n}\\n")).collect();
    let (plain, pane) = shell_window(&format!("printf '{lines}'; sleep 10"), |term| {
        term.keyboard_claims().history_size > 10
    });
    assert!(super::pane_prompt_menu_rows(&plain.mux.panes[&pane].term, &EN_TEXT).is_empty());

    let script = format!("printf '\\033]133;A\\007$ \\n{lines}'; sleep 10");
    let (marked, pane) = shell_window(&script, |term| {
        term.keyboard_claims().history_size > 10 && !term.prompt_marks().is_empty()
    });
    let term = &marked.mux.panes[&pane].term;
    assert_eq!(
        menu_rows(&super::pane_prompt_menu_rows(term, &EN_TEXT)),
        [
            ("Previous Prompt", Action::JumpPrevPrompt, true),
            ("Next Prompt", Action::JumpNextPrompt, false),
        ]
    );
}

/// `A … C \\r\\n out1 \\r\\n out2 \\r\\n D;0 A …`: a command line, two output
/// rows and the next prompt, on rows 0 to 3. kettle-core's
/// `command_output_rows_are_the_rows_between_the_command_line_and_the_next_prompt`
/// finds the output of this wire at rows 1 and 2, the stable rows `1..3` of
/// a fresh terminal.
const OUTPUT_WIRE: &str =
    "\x1b]133;A\x07$ cmd\x1b]133;C\x07\r\nout1\r\nout2\r\n\x1b]133;D;0\x07\x1b]133;A\x07$ ";

/// `wire` parsed into a bare 80x24 engine, with no pseudoterminal: its rows
/// are stable ids from 0, as in a fresh pane.
fn parsed_screen(wire: &str) -> kettle_core::term::SharedTerm {
    let (tx, _rx) = crossbeam_channel::unbounded();
    let mut term = alacritty_terminal::Term::new(
        alacritty_terminal::term::Config::default(),
        &kettle_core::term::TermSize::new(80, 24),
        kettle_core::EventProxy::new(tx, std::sync::Arc::new(|| {})),
    );
    let mut parser: alacritty_terminal::vte::ansi::Processor = Default::default();
    parser.advance(&mut term, wire.as_bytes());
    std::sync::Arc::new(std::sync::Mutex::new(term))
}

/// Stable rows `start..end` of output that fills its last row.
fn whole_rows(start: u64, end: u64) -> kettle_core::term::CommandOutput {
    kettle_core::term::CommandOutput {
        start,
        end,
        end_column: None,
    }
}

/// The selected text and the text of the top row of the view.
fn selected_and_top_row(term: &kettle_core::term::SharedTerm) -> (Option<String>, String) {
    use kettle_core::Dimensions as _;
    let t = term.lock().unwrap();
    let top = kettle_core::Line(-(t.grid().display_offset() as i32));
    let row: String = (0..t.grid().columns())
        .map(|col| t.grid()[top][kettle_core::Column(col)].c)
        .collect();
    (
        kettle_core::term::selection_text_bounded(&t, 1 << 16).unwrap(),
        row.trim_end().to_string(),
    )
}

/// The command's output rows are selected as whole rows, exactly the rows
/// between its command line and the next prompt, copying as `out1\nout2`,
/// and a view that already shows them stays where it is.
#[test]
fn select_command_output_selects_exactly_the_output_lines() {
    let term = parsed_screen(OUTPUT_WIRE);
    assert!(super::select_output_rows(&term, whole_rows(1, 3)));
    assert_eq!(
        selected_and_top_row(&term),
        (Some("out1\nout2".into()), "$ cmd".into())
    );
    // Whole rows: every column of the two output rows and nothing else.
    let t = term.lock().unwrap();
    let range = t.selection.as_ref().and_then(|s| s.to_range(&t)).unwrap();
    assert_eq!(
        (range.start, range.end),
        (
            kettle_core::Point::new(kettle_core::Line(1), kettle_core::Column(0)),
            kettle_core::Point::new(kettle_core::Line(2), kettle_core::Column(79)),
        )
    );
    assert_eq!(t.grid().display_offset(), 0);
}

/// Output with no final newline shares its last row with the next prompt, as
/// bash writes it: the selection stops at the column D found the cursor at,
/// and copies no prompt.
#[test]
fn select_command_output_stops_where_the_next_prompt_starts_on_its_last_row() {
    let term = parsed_screen(
        "\x1b]133;A\x07$ cmd\r\n\x1b]133;C\x07out1\r\nout2\x1b]133;D;0\x07\x1b]133;A\x07$ ",
    );
    let output = kettle_core::term::CommandOutput {
        start: 1,
        end: 3,
        end_column: Some(4),
    };
    assert!(super::select_output_rows(&term, output));
    assert_eq!(selected_and_top_row(&term).0.as_deref(), Some("out1\nout2"));
    let t = term.lock().unwrap();
    let range = t.selection.as_ref().and_then(|s| s.to_range(&t)).unwrap();
    assert_eq!(
        (range.start, range.end),
        (
            kettle_core::Point::new(kettle_core::Line(1), kettle_core::Column(0)),
            kettle_core::Point::new(kettle_core::Line(2), kettle_core::Column(3)),
        )
    );
}

/// A first output row off screen is scrolled to the top of the view, one on
/// screen is not, and rows that are not retained select nothing.
#[test]
fn select_command_output_scrolls_its_first_row_into_view() {
    // Rows 0 to 3 as in OUTPUT_WIRE, then a second command's 40 rows of
    // output, 4 to 43, and its prompt on row 44: 21 rows went into history.
    let lines: String = (0..40).map(|n| format!("line{n}\r\n")).collect();
    let term = parsed_screen(&format!(
        "{OUTPUT_WIRE}big\x1b]133;C\x07\r\n{lines}\x1b]133;D;0\x07\x1b]133;A\x07$ "
    ));
    let expected: Vec<String> = (0..40).map(|n| format!("line{n}")).collect();
    assert!(super::select_output_rows(&term, whole_rows(4, 44)));
    assert_eq!(
        selected_and_top_row(&term),
        (Some(expected.join("\n")), "line0".into())
    );
    assert!(super::select_output_rows(&term, whole_rows(1, 3)));
    assert_eq!(
        selected_and_top_row(&term),
        (Some("out1\nout2".into()), "out1".into())
    );
    term.lock()
        .unwrap()
        .scroll_display(kettle_core::Scroll::Delta(1));
    assert!(super::select_output_rows(&term, whole_rows(1, 3)));
    assert_eq!(selected_and_top_row(&term).1, "$ cmd", "already on screen");
    assert!(!super::select_output_rows(&term, whole_rows(45, 50)), "past the grid");
    assert!(!super::select_output_rows(&term, whole_rows(3, 3)), "an empty span");
}

/// The terminal menu's Select Command Output row is enabled only over a
/// command's output, reads in the UI language, and the row under the pointer
/// is named by the stable id of the visible row, wherever the view is.
#[test]
fn the_select_output_row_is_enabled_only_inside_a_commands_output() {
    assert_eq!(
        menu_rows(&[super::command_output_menu_row(true, &EN_TEXT)]),
        [("Select Command Output", Action::SelectCommandOutput, true)]
    );
    assert_eq!(
        menu_rows(&[super::command_output_menu_row(false, &EN_TEXT)]),
        [("Select Command Output", Action::SelectCommandOutput, false)]
    );
    let es = kettle_i18n::Translator::new(kettle_i18n::Language::Es);
    assert_eq!(
        menu_rows(&[super::command_output_menu_row(true, &es)])[0].0,
        "Seleccionar la salida del comando"
    );

    let lines: String = (0..40).map(|n| format!("line{n}\r\n")).collect();
    let term = parsed_screen(&lines);
    // 40 rows and the cursor's: the view starts at stable row 17.
    assert_eq!(super::viewport_row_id(&term, 0), Some(17));
    assert_eq!(super::viewport_row_id(&term, 23), Some(40));
    assert_eq!(super::viewport_row_id(&term, 24), None, "below the view");
    term.lock()
        .unwrap()
        .scroll_display(kettle_core::Scroll::Delta(5));
    assert_eq!(super::viewport_row_id(&term, 0), Some(12));
}

/// Rows scrollback has already dropped are left out: the rows of the span
/// that remain are selected, and a span with none left selects nothing.
#[test]
fn select_command_output_keeps_the_rows_scrollback_still_holds() {
    let (tx, _rx) = crossbeam_channel::unbounded();
    let mut engine = alacritty_terminal::Term::new(
        alacritty_terminal::term::Config {
            scrolling_history: 10,
            ..alacritty_terminal::term::Config::default()
        },
        &kettle_core::term::TermSize::new(80, 24),
        kettle_core::EventProxy::new(tx, std::sync::Arc::new(|| {})),
    );
    let lines: String = (0..40).map(|n| format!("line{n}\r\n")).collect();
    let mut parser: alacritty_terminal::vte::ansi::Processor = Default::default();
    parser.advance(&mut engine, lines.as_bytes());
    // 41 rows, 24 on screen and 10 kept above them: rows 0 to 6 are gone.
    assert_eq!(kettle_core::Dimensions::history_size(engine.grid()), 10);
    assert_eq!(engine.grid().history_origin(), 7);
    let term = std::sync::Arc::new(std::sync::Mutex::new(engine));
    let expected: Vec<String> = (7..20).map(|n| format!("line{n}")).collect();
    assert!(super::select_output_rows(&term, whole_rows(3, 20)));
    assert_eq!(
        selected_and_top_row(&term),
        (Some(expected.join("\n")), "line7".into())
    );
    term.lock().unwrap().selection = None;
    assert!(!super::select_output_rows(&term, whole_rows(0, 7)), "all gone");
    assert_eq!(selected_and_top_row(&term).0, None);
}

/// `wire` as a `printf` format.
#[cfg(unix)]
fn printf_format(wire: &str) -> String {
    wire.replace('\x1b', "\\033")
        .replace('\x07', "\\007")
        .replace('\r', "\\r")
        .replace('\n', "\\n")
}

/// The path `open_context_menu` and `context_menu_items` take from the
/// pointer, with the view scrolled back into history: the row under the
/// pointer is named by the stable id of the output row it shows, and Select
/// Command Output is offered there and not over the command line or the next
/// prompt. A real pane, because the lookup is `Terminal::command_output_rows`.
#[cfg(unix)]
#[test]
fn the_menu_names_the_output_row_under_the_pointer_in_scrolled_back_history() {
    let lines: String = (0..40).map(|n| format!("line{n}\r\n")).collect();
    let script = format!("printf '{}'; sleep 10", printf_format(&format!("{OUTPUT_WIRE}{lines}")));
    let (ws, pane) = shell_window(&script, |term| {
        term.command_output_rows(None).is_some() && term.keyboard_claims().history_size == 20
    });
    let term = &ws.mux.panes[&pane].term;
    let out1 = term.command_marks()[0].row + 1;
    let (rect, cell, pad) = ((0.0, 0.0, 664.0, 408.0), (8.0, 16.0), (12.0, 12.0));
    let at_row = |row: f32| (100.0, pad.1 + row * cell.1 + 5.0);
    let clicked = |row| super::pointer_row_id(&term.term, rect, at_row(row), cell, pad);
    // At the bottom the pointer's row 1 shows line18, no command's output.
    assert_eq!(clicked(1.0), Some(out1 + 20));
    assert!(!super::clicked_in_output(term, clicked(1.0)));
    // Scrolled back to the top, rows 0 to 3 show the command line, out1,
    // out2 and the next prompt.
    term.term
        .lock()
        .unwrap()
        .scroll_display(kettle_core::Scroll::Top);
    assert_eq!(clicked(1.0), Some(out1));
    let offered: Vec<bool> = (0..4)
        .map(|row| super::clicked_in_output(term, clicked(row as f32)))
        .collect();
    assert_eq!(offered, [false, true, true, false]);
    assert!(super::select_command_output(term, clicked(2.0)));
    assert_eq!(
        selected_and_top_row(&term.term),
        (Some("out1\nout2".into()), "$ cmd".into())
    );
}

/// A real interactive Bash at `SEL> `, running Kettle's shipped hooks after
/// the user's `prompt_command`, or `None` where no Bash is installed. The
/// directory holds its rcfile and lives as long as the pane.
#[cfg(unix)]
fn integrated_bash(
    prompt_command: &str,
) -> Option<(WindowState, u64, kettle_test_support::PrivateTempDir)> {
    let Some(bash) = ["/opt/homebrew/bin/bash", "/usr/local/bin/bash", "/usr/bin/bash", "/bin/bash"]
        .into_iter()
        .find(|path| std::path::Path::new(path).is_file())
    else {
        eprintln!("bash not installed; real-shell output selection skipped");
        return None;
    };
    let quoted = |path: &str| format!("'{}'", path.replace('\'', "'\\''"));
    let hooks = quoted(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../shell-integration/kettle.bash"
    ));
    // Debian and Ubuntu Bash read /etc/bash.bashrc before the --rcfile, even
    // with --noprofile, and it sets PS1 and may set PROMPT_COMMAND. Set them in
    // the rcfile, after it, and only then source the hooks, as a user's
    // ~/.bashrc would.
    let dir = crate::test_tempdir();
    let rcfile = dir.path().join("bashrc");
    std::fs::write(
        &rcfile,
        format!(
            "PS1='SEL> '\nPROMPT_COMMAND={prompt_command}\nHISTFILE=/dev/null\nsource {hooks}\n"
        ),
    )
    .unwrap();
    let rcfile = quoted(rcfile.to_str().unwrap());
    let (ws, pane) = shell_window(
        &format!("INPUTRC=/dev/null exec {bash} --noprofile --rcfile {rcfile} -i"),
        |term| bash_at_prompt(term, 0),
    );
    Some((ws, pane, dir))
}

/// The `SEL> ` prompt is on the cursor's row and the shell is at it, after
/// `commands` commands have finished.
#[cfg(unix)]
fn bash_at_prompt(term: &kettle_core::Terminal, commands: usize) -> bool {
    use kettle_core::Dimensions as _;
    if !term.shell_at_prompt() || term.command_marks().len() != commands {
        return false;
    }
    let t = term.term.lock().unwrap();
    let row = t.grid().cursor.point.line;
    (0..t.grid().columns())
        .map(|col| t.grid()[row][kettle_core::Column(col)].c)
        .collect::<String>()
        .trim_end()
        .ends_with("SEL>")
}

/// Type `command` and wait for the prompt after it, the `commands`th.
#[cfg(unix)]
fn run_in_bash(term: &kettle_core::Terminal, command: &str, commands: usize) {
    term.write(format!("{command}\r").as_bytes());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !bash_at_prompt(term, commands) {
        assert!(
            std::time::Instant::now() < deadline,
            "{command}: no prompt; screen {:?}",
            term.screen_text(0).map(|screen| screen.text)
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// What Select Command Output copies for the command holding row `at`, or
/// the newest.
#[cfg(unix)]
fn copied_output(term: &kettle_core::Terminal, at: Option<u64>) -> Option<String> {
    term.term.lock().unwrap().selection = None;
    assert!(super::select_command_output(term, at), "{at:?}");
    selected_and_top_row(&term.term).0
}

/// A real interactive Bash running Kettle's hooks: output with no final
/// newline leaves the next prompt on its last row, with nothing between them
/// on the wire. Select Command Output copies the output without that prompt,
/// for the newest command and, by row, for an older one whose last row also
/// holds the next command line; ordinary output still copies whole rows.
#[cfg(unix)]
#[test]
fn select_command_output_leaves_out_the_bash_prompt_after_an_unterminated_line() {
    let Some((ws, pane, _rcfile)) = integrated_bash("") else {
        return;
    };
    let term = &ws.mux.panes[&pane].term;
    run_in_bash(term, "printf 'unterminated-output'", 1);
    assert_eq!(copied_output(term, None).as_deref(), Some("unterminated-output"));
    let first = term.command_output_rows(None).unwrap();
    assert!(first.end_column.is_some(), "the prompt shares the row: {first:?}");
    // The next command is typed on that shared row.
    run_in_bash(term, "printf 'first\\nsecond'", 2);
    assert_eq!(copied_output(term, None).as_deref(), Some("first\nsecond"));
    assert_eq!(
        copied_output(term, Some(first.end - 1)).as_deref(),
        Some("unterminated-output"),
        "the older output, by its row"
    );
    run_in_bash(term, "printf 'ordinary-output\\n'", 3);
    assert_eq!(copied_output(term, None).as_deref(), Some("ordinary-output"));
    assert_eq!(term.command_output_rows(None).unwrap().end_column, None);
    term.write(b"exit\r");
}

/// A real interactive Bash whose own prompt hook starts the prompt on a new
/// row after Kettle's D and A marks: output that left the cursor partway
/// along its last row keeps the cells right of the cursor, since no prompt
/// was written over them.
#[cfg(unix)]
#[test]
fn select_command_output_keeps_output_right_of_the_cursor_when_the_prompt_starts_below() {
    let Some((ws, pane, _rcfile)) = integrated_bash("echo") else {
        return;
    };
    let term = &ws.mux.panes[&pane].term;
    run_in_bash(term, "printf 'abcdef\\033[3D'", 1);
    assert_eq!(copied_output(term, None).as_deref(), Some("abcdef"));
    term.write(b"exit\r");
}

/// The menu row acts on the row the menu was opened over, captured as a
/// stable id when it opened, and a chord or the palette on the newest
/// command. A real menu needs a live App, so the wiring is pinned at the
/// source.
#[test]
fn the_select_output_row_acts_on_the_row_the_menu_opened_over() {
    let src = production_source();
    let body = |name| {
        finding_body(&src, name)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let open = body("open_context_menu");
    assert!(open.contains("ws.context_menu_output_row = ws.mux.active_focus().zip(clicked_row);"));
    assert!(open.contains("pointer_row_id(&pane.term.term, rect, (px, py), cell, pad)"));
    let items = body("context_menu_items");
    assert!(items.contains(
        "items.push(command_output_menu_row( clicked_in_output(&pane.term, clicked_row), &tr, ));"
    ));
    assert!(open.contains("items.extend(self.context_menu_items(ws, clicked_row));"));
    let dispatch = body("dispatch_context_menu_click");
    assert!(dispatch.contains(
        "match (action, ws.context_menu_output_row.take()) { (Action::SelectCommandOutput, Some((pane, row))) => { if let Some(pane) = ws.mux.panes.get(&pane) { select_command_output(&pane.term, Some(row)); } }"
    ));
    let actions = body("handle_action");
    assert!(actions.contains(
        "Action::SelectCommandOutput => { if let Some(p) = ws.mux.focused() { select_command_output(&p.term, None); } }"
    ));
    // A pane's lookup, then the selection over that pane's grid.
    assert!(body("select_command_output").contains(
        "term.command_output_rows(at) .is_some_and(|rows| select_output_rows(&term.term, rows))"
    ));
}

#[test]
fn compact_header_menu_origin_survives_loading_submenus_and_dismissal() {
    use super::{ContextMenuState, MenuOrigin};
    use super::modals::{ModalKind, dispatch_modal_press};
    for language in [kettle_i18n::Language::En, kettle_i18n::Language::Es] {
        let tr = kettle_i18n::Translator::new(language);
        let shells = vec![("sh".to_string(), vec!["sh".to_string()])];
        let origin = MenuOrigin::NewTab { compact: true };
        assert!(App::shell_menu_is_loading(&origin.shell_items(None, None, &tr), &tr));
        let mut state = ContextMenuState {
            origin,
            anchor: (10.0, 32.0), anchor_scale: 1.0,
            items: origin.shell_items(Some(&shells), None, &tr),
            highlight: 0, drill_stack: Vec::new(), scroll_offset: 0,
            typeahead_buf: String::new(), typeahead_until: None,
        };
        let actions = |items: &[ContextMenuItem]| items.iter().filter_map(|i| match i { ContextMenuItem::Item { action, .. } => Some(action.clone()), _ => None }).collect::<Vec<_>>();
        assert_eq!(actions(&state.items), [Action::SaveLayout, Action::OpenLayoutPicker, Action::OpenSsh]);
        assert!(!matches!(state.items.last(), Some(ContextMenuItem::Separator)));
        assert!(matches!(&state.items[0], ContextMenuItem::NewTabShell { .. }));
        assert_eq!(state.origin.label(&tr).as_deref(), Some(tr.text(kettle_i18n::Text::TabNewOptions)));
        let profile = state.items.iter().position(|i| matches!(i, ContextMenuItem::Submenu { .. })).unwrap();
        assert!(state.enter_submenu(profile));
        assert_eq!(state.origin, origin);
        assert!(state.leave_submenu());
        assert_eq!(state.origin, origin);
        let full = MenuOrigin::NewTab { compact: false }.shell_items(Some(&shells), None, &tr);
        assert!(actions(&full).contains(&Action::OpenSettings));
        let mut ws = crate::window_state::WindowState::new(0, crate::mux::Mux::new());
        ws.context_menu = Some(state);
        assert!(dispatch_modal_press(&mut ws, ModalKind::ContextMenu, false, 0));
        assert!(!ws.context_menu.as_ref().is_some_and(|m| m.origin.is_new_tab()));
    }
    let event = include_str!("../app.rs");
    let refresh = event.split_once("UserEvent::ShellsDetected => {").unwrap().1.split("UserEvent::Wayland").next().unwrap();
    assert!(refresh.contains("self.show_new_tab_menu(&mut ws, Some(&shells), origin, anchor)"));
    assert!(!refresh.contains("Self::new_tab_menu_items("));
}

#[test]
fn linux_header_menus_reopen_on_first_press_after_escape() {
    use super::chrome::{NewTabHoverTarget, new_tab_hover_target};
    use super::menus::step_context_menu_back;
    use super::modals::{ModalKind, dispatch_modal_press, open_text_modal};
    use super::{ContextMenuState, MenuOrigin, parse_ui_key};
    use winit::keyboard::{Key, NamedKey};

    let mut bar = kettle_render::TabBar::hidden();
    bar.linux_new_tab_split_menu = (40.0, 0.0, 20.0, 32.0);
    bar.new_tab_menu = (740.0, 0.0, 32.0, 32.0);
    for (x, origin) in [
        (50.0, MenuOrigin::NewTab { compact: true }),
        (756.0, MenuOrigin::MainMenu),
    ] {
        let mut ws = WindowState::new(1, Mux::new());
        ws.linux_titlebar = true;
        let press = |ws: &mut WindowState| {
            // The button is outside the popup. An open menu consumes this press.
            if ws.context_menu.is_some()
                && dispatch_modal_press(ws, ModalKind::ContextMenu, false, 0)
            {
                return;
            }
            let origin = match new_tab_hover_target(&bar, x, 16.0) {
                Some(NewTabHoverTarget::SplitMenu) => MenuOrigin::NewTab { compact: true },
                Some(NewTabHoverTarget::Menu) => MenuOrigin::MainMenu,
                target => panic!("expected a header menu button, got {target:?}"),
            };
            ws.context_menu = Some(ContextMenuState {
                origin,
                anchor: (x, 32.0),
                anchor_scale: 1.0,
                items: origin.shell_items(None, None, &EN_TEXT),
                highlight: 0,
                drill_stack: Vec::new(),
                scroll_offset: 0,
                typeahead_buf: String::new(),
                typeahead_until: None,
            });
        };

        press(&mut ws);
        assert_eq!(ws.context_menu.as_ref().map(|menu| menu.origin), Some(origin));
        let (_, key) = parse_ui_key("Escape").unwrap();
        assert_eq!(key, Key::Named(NamedKey::Escape));
        assert_eq!(
            open_text_modal(&ws).map(|modal| modal.as_str()),
            Some("context_menu"),
            "{origin:?} must receive Escape from dispatch_ui_key"
        );
        assert!(!step_context_menu_back(&mut ws));
        assert!(ws.context_menu.is_none());

        press(&mut ws);
        assert_eq!(ws.context_menu.as_ref().map(|menu| menu.origin), Some(origin));
    }
}

/// The Menu key opens the terminal menu, and while it is open the menu owns
/// the keyboard: the arrows, Enter and Escape act on it, and neither they nor
/// the Menu key's own release reach the PTY. A real menu needs a live App,
/// which no test builds, so this follows the key handler's decisions in its
/// order over a real window (the modal that owns the press, the keybind
/// table, the release tracking) and pins at the source that the handler
/// makes them. The default binding is off macOS only, so a config binding
/// the same key checks winit's key on every platform.
#[test]
fn the_menu_key_opens_the_terminal_menu_and_keeps_its_keys_from_the_pty() {
    use super::{
        KeyModal, ModalRepeat, modal_repeat_is_inert, resolve_keybind_action, top_modal,
    };
    use crate::window_state::{track_consumed_key_release, track_terminal_key_press};
    use winit::event::ElementState;
    use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};

    let menu_key = Key::Named(NamedKey::ContextMenu);
    let menu_code = PhysicalKey::Code(KeyCode::ContextMenu);
    let configs = [
        kettle_config::Config::parse_text("keybind = menu=open_context_menu\n"),
        #[cfg(not(target_os = "macos"))]
        kettle_config::Config::default(),
    ];
    for cfg in configs {
        let mut ws = WindowState::new(1, Mux::new());
        let (mut suppressed, mut terminal) = (HashSet::new(), HashSet::new());

        // Nothing is open, so the press reaches the keybind table, which
        // takes it ahead of the terminal.
        assert_eq!(top_modal(&ws), None);
        let bound = resolve_keybind_action(
            &cfg.keybinds,
            Some(&menu_key),
            Some(&menu_code),
            ModifiersState::empty(),
            Some(&menu_key),
        );
        assert_eq!(
            bound.map(|(_, action)| action),
            Some(Action::OpenContextMenu),
            "the Menu key would go to the shell"
        );
        track_consumed_key_release(
            &mut suppressed,
            &mut terminal,
            menu_code,
            ElementState::Pressed,
            true,
        );

        // The action opens the menu.
        ws.context_menu = Some(super::ContextMenuState {
            origin: super::MenuOrigin::Other,
            anchor: (0.0, 0.0),
            anchor_scale: 1.0,
            items: vec![ContextMenuItem::Item {
                label: "Paste",
                action: Action::Paste,
                enabled: true,
            }],
            highlight: 0,
            drill_stack: Vec::new(),
            scroll_offset: 0,
            typeahead_buf: String::new(),
            typeahead_until: None,
        });
        // Every press now goes to the menu. Held, an arrow keeps moving the
        // highlight while Enter, Escape and the Menu key act once, so a held
        // key cannot run a row and then reach the terminal it uncovered.
        let vim_nav = cfg.vim_menu_nav;
        let held_is_inert =
            |key: &Key| modal_repeat_is_inert(ModalRepeat::ContextMenu { vim_nav }, true, key, false);
        for (key, code, repeats) in [
            (Key::Named(NamedKey::ArrowDown), KeyCode::ArrowDown, true),
            (Key::Named(NamedKey::ArrowUp), KeyCode::ArrowUp, true),
            (Key::Named(NamedKey::Enter), KeyCode::Enter, false),
            (Key::Named(NamedKey::Escape), KeyCode::Escape, false),
            (menu_key.clone(), KeyCode::ContextMenu, false),
        ] {
            let code = PhysicalKey::Code(code);
            assert_eq!(top_modal(&ws), Some(KeyModal::ContextMenu), "{key:?}");
            assert_eq!(held_is_inert(&key), !repeats, "a held {key:?}");
            if code != menu_code {
                track_consumed_key_release(
                    &mut suppressed,
                    &mut terminal,
                    code,
                    ElementState::Pressed,
                    true,
                );
                assert!(
                    track_consumed_key_release(
                        &mut suppressed,
                        &mut terminal,
                        code,
                        ElementState::Released,
                        true,
                    ),
                    "the release of {key:?} would reach the PTY"
                );
            }
        }
        assert!(
            track_consumed_key_release(
                &mut suppressed,
                &mut terminal,
                menu_code,
                ElementState::Released,
                true,
            ),
            "the Menu key's release would reach the PTY"
        );
        assert!(suppressed.is_empty() && terminal.is_empty());

        // Unbound, the key is the program's again: no binding takes it, so
        // the handler records the press as the terminal's.
        let unbound = kettle_config::Config::parse_text("keybind = menu=unbind\n");
        assert_eq!(
            resolve_keybind_action(
                &unbound.keybinds,
                Some(&menu_key),
                Some(&menu_code),
                ModifiersState::empty(),
                Some(&menu_key),
            ),
            None
        );
        track_terminal_key_press(&mut suppressed, &mut terminal, menu_code);
        assert!(terminal.contains(&menu_code));
    }

    // The handler makes those decisions itself: an open menu owns the key,
    // so the press is consumed and its release dropped before any branch
    // runs; the menu's branch returns before the keybind table and the PTY
    // write; and a key the table takes has its release dropped too.
    let src = production_source();
    let arm = src
        .split("WindowEvent::KeyboardInput { event, .. } => {")
        .nth(1)
        .and_then(|rest| rest.split("WindowEvent::RedrawRequested").next())
        .expect("KeyboardInput arm present")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let at = |needle: &str| arm.find(needle).unwrap_or_else(|| panic!("{needle}"));
    let owns = &arm[at("let ui_owns_key =")..];
    assert!(owns[..owns.find(';').unwrap()].contains("|| ws.context_menu.is_some()"));
    let release = at(
        "let release_consumed = track_consumed_key_release( &mut ws.suppressed_key_releases, \
         &mut ws.terminal_owned_key_releases, event.physical_key, event.state, ui_owns_key, );",
    );
    let menu = at("if ws.context_menu.is_some() {");
    // The general guard, not the confirmation dialog's: a consumed release
    // returns before the release goes on to the terminal.
    let dropped = at("if release_consumed { return; } if event.state == ElementState::Released { \
         self.write_terminal_key_event(ws, &event, false); return; }");
    assert!(release < dropped && dropped < menu);
    let branch = &arm[menu..];
    let branch = &branch[..branch.find("} // Vi-mode key dispatch.").expect("branch end")];
    assert!(branch.contains("self.context_menu_key(ws, &event.logical_key, text, event_loop);"));
    assert!(branch.trim_end().ends_with("return;"));
    let keybind = at("if let Some((trigger, act)) = resolve_keybind_action(");
    assert!(menu < keybind && keybind < at("self.write_terminal_key_event(ws, &event, true);"));
    assert!(arm[keybind..].contains(
        "track_consumed_key_release( &mut ws.suppressed_key_releases, \
         &mut ws.terminal_owned_key_releases, event.physical_key, event.state, true, ); \
         if !(event.repeat && toggles_once_per_press(&act)) { self.handle_action(ws, act, event_loop); }"
    ));
}

/// A menu opened from the keyboard opens over the middle of the text
/// cursor's cell, not under the pointer typing hid: inside the pane, on the
/// cursor's row and column, lower when the view is scrolled back, at the
/// nearest row shown when the cursor is out of view (a vi-mode cursor can be
/// up in history), and over the column a bidi row paints the cursor in. It
/// asks about the link at that point, not the one under the pointer.
#[test]
fn a_menu_opened_from_the_keyboard_opens_at_the_text_cursor() {
    use super::{px_to_cell, text_cursor_menu_point};
    let (rect, cell, pad) = ((100.0, 40.0, 664.0, 408.0), (8.0, 16.0), (12.0, 12.0));
    let grid = (24, 80);
    // `rtl`: the row is painted right to left, so column c shows at 79 - c.
    for (cursor, display_offset, rtl, (row, column)) in [
        ((0, 0), 0, false, (0, 0)),
        ((5, 17), 0, false, (5, 17)),
        ((23, 79), 0, false, (23, 79)),
        ((5, 17), 3, false, (8, 17)),
        ((20, 4), 10, false, (23, 4)),
        ((30, 99), 0, false, (23, 79)),
        // A vi-mode cursor in history, shown and scrolled past.
        ((-3, 5), 10, false, (7, 5)),
        ((-30, 5), 10, false, (0, 5)),
        ((5, 17), 0, true, (5, 62)),
        ((5, 0), 0, true, (5, 79)),
    ] {
        let visual = |_: usize, c: usize| if rtl { 79 - c } else { c };
        let (x, y) =
            text_cursor_menu_point(rect, cell, pad, cursor, display_offset, grid, visual);
        assert_eq!(
            (x, y),
            (
                rect.0 + pad.0 + (column as f32 + 0.5) * cell.0,
                rect.1 + pad.1 + (row as f32 + 0.5) * cell.1,
            ),
            "{cursor:?} scrolled {display_offset} is not the middle of its cell"
        );
        assert!(
            super::rect_contains(rect, x, y),
            "{cursor:?} lands outside the pane"
        );
        let (col, line, _) = px_to_cell(x, y, rect, cell, pad);
        assert_eq!(
            (line, col),
            (row, column),
            "{cursor:?} scrolled {display_offset}"
        );
    }

    let src = production_source();
    let arm = src
        .split("Action::OpenContextMenu => {")
        .nth(1)
        .and_then(|rest| rest.split("Action::UndoCloseTab => {").next())
        .expect("the action's arm");
    let point = arm
        .find(".keyboard_menu_point(ws)")
        .expect("the action opens the menu at the text cursor");
    assert!(point < arm.find("self.open_context_menu(ws, px, py, false);").unwrap());
    let open = finding_body(&src, "open_context_menu");
    assert!(open.contains("self.link_at_point(ws, (px, py))"));
    assert!(!open.contains("link_at_cursor"), "the link under the pointer");
    let point = finding_body(&src, "keyboard_menu_point");
    assert!(point.contains("(point.line.0, point.column.0)"), "the signed line");
    assert!(point.contains("map.visual(column)"), "the painted column");
}

#[test]
fn a_tabs_menu_offers_what_can_be_done_to_that_tab() {
    use kettle_i18n::{Language, Translator};
    let shape = |tabs, language| {
        super::tab_menu_items(tabs, Translator::new(language))
            .into_iter()
            .map(|item| match item {
                ContextMenuItem::Item {
                    label,
                    action,
                    enabled: true,
                } => Some((label, Some(action))),
                ContextMenuItem::CloseOtherTabs { label } => Some((label, None)),
                ContextMenuItem::Separator => None,
                _ => panic!("a tab menu row is a plain row"),
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        shape(3, Language::En),
        [
            Some(("Rename Tab…", Some(Action::EditTabTitle))),
            Some(("Duplicate Tab", Some(Action::DuplicateTab))),
            None,
            Some(("Move Tab Left", Some(Action::MoveTabLeft))),
            Some(("Move Tab Right", Some(Action::MoveTabRight))),
            None,
            Some(("Close Tab", Some(Action::CloseTab))),
            Some(("Close Other Tabs", None)),
        ]
    );
    assert_eq!(
        shape(2, Language::Es),
        [
            Some(("Cambiar el nombre de la pestaña…", Some(Action::EditTabTitle))),
            Some(("Duplicar pestaña", Some(Action::DuplicateTab))),
            None,
            Some(("Mover la pestaña a la izquierda", Some(Action::MoveTabLeft))),
            Some(("Mover la pestaña a la derecha", Some(Action::MoveTabRight))),
            None,
            Some(("Cerrar pestaña", Some(Action::CloseTab))),
            Some(("Cerrar las otras pestañas", None)),
        ]
    );
    // A lone tab has nowhere to move and no others to close, and no
    // separator is left doubled.
    assert_eq!(
        shape(1, Language::En),
        [
            Some(("Rename Tab…", Some(Action::EditTabTitle))),
            Some(("Duplicate Tab", Some(Action::DuplicateTab))),
            None,
            Some(("Close Tab", Some(Action::CloseTab))),
        ]
    );
    // Its width is measured from the same translated labels it paints.
    let spanish = super::tab_menu_items(2, Translator::new(Language::Es));
    let widest = spanish
        .iter()
        .map(|item| context_menu_item_columns(item, ""))
        .max()
        .unwrap();
    assert_eq!(
        widest,
        unicode_width::UnicodeWidthStr::width("Cambiar el nombre de la pestaña…")
    );
}

#[test]
fn a_tabs_menu_runs_each_row_on_its_own_tab() {
    use super::{TabMenuDispatch as D, tab_menu_dispatch};
    assert_eq!(tab_menu_dispatch(&Action::CloseTab), Some(D::Close));
    assert_eq!(tab_menu_dispatch(&Action::MoveTabLeft), Some(D::Move(-1)));
    assert_eq!(tab_menu_dispatch(&Action::MoveTabRight), Some(D::Move(1)));
    for action in [Action::EditTabTitle, Action::DuplicateTab] {
        assert_eq!(
            tab_menu_dispatch(&action),
            Some(D::Activate(action.clone()))
        );
    }
    assert_eq!(tab_menu_dispatch(&Action::Paste), None);

    let src = production_source();
    let dispatch = finding_body(&src, "dispatch_context_menu_click");
    let action_arm = dispatch
        .split("ContextMenuClick::Action(action) => {")
        .nth(1)
        .expect("the action arm");
    let tab = action_arm
        .find("if let Some(tab) = ws.context_menu_session.tab.take()")
        .expect("a tab's menu keeps its tab");
    let generic = action_arm
        .find("(action, _) => self.handle_action(ws, action, event_loop),")
        .expect("other menus run the action");
    assert!(tab < generic, "the tab target is consulted first");
    let act = finding_body(&src, "act_on_menu_tab");
    assert!(act.contains("match step_tab_menu_row(&mut ws.mux, tab, dispatch) {"));
    assert!(act.contains("ConfirmAction::CloseTabHolding(ws.mux.tab_anchor_panes(idx))"));
    assert!(act.contains("ws.mux.close_tab_at(idx)"));
    let open = finding_body(&src, "open_tab_menu");
    assert!(
        open.contains("self.close_modals_for_context_menu(ws);")
            && !open.contains("close_all_modals"),
        "a tab's menu keeps Find open, as the terminal's menu does"
    );
    let shown = open
        .find("self.show_context_menu(ws, items, px, py);")
        .unwrap();
    assert!(shown < open.find("ws.context_menu_session.tab = Some(tab);").unwrap());
    assert!(open.contains("Text::MenuA11yTab"));
}

#[test]
fn right_clicking_a_tab_opens_its_menu() {
    let src = production_source();
    let segment = src
        .split("fn tab_menu_segment(")
        .nth(1)
        .and_then(|body| body.split("\n}\n").next())
        .expect("the tab under a right-click");
    assert!(segment.contains("if !tab_bar_pointer_region_contains(bar, x, y) {"));
    assert!(segment.contains(".find(|segment| rect_contains(segment.rect, x, y))"));
    // Native presses, then control presses: the tab segment's right-click
    // reaches the tab menu before the terminal menu's route.
    for press in [
        src.split("WindowEvent::MouseInput {")
            .nth(1)
            .expect("the native press"),
        src.split("fn ctl_mouse_press(")
            .nth(1)
            .expect("the control press"),
    ] {
        let press = press.split_whitespace().collect::<Vec<_>>().join(" ");
        let tab = press
            .find(
                "if bcode == 2 && let Some(idx) = tab_menu_segment(&bar, px, py) { self.open_tab_menu(ws, idx, px, py);",
            )
            .expect("a right-click on a tab opens its menu");
        let terminal = press
            .find("self.open_context_menu(ws, px, py, offer_copied)")
            .expect("the terminal menu");
        assert!(tab < terminal);
    }
}

/// A tab of one pane, `id`, with no terminal behind it.
fn fake_tab(id: u64) -> crate::mux::Tab {
    crate::mux::Tab {
        root: crate::mux::Node::Leaf(id),
        focus: id,
        title_override: None,
        zoomed: false,
        last_output_at: None,
        last_seen_at: None,
        bell: false,
        lanes: Default::default(),
        generated_group_name: None,
        scaled_zoom_owner: false,
    }
}

fn fake_tabs(ids: &[u64]) -> Mux {
    let mut mux = Mux::new();
    mux.tabs.extend(ids.iter().copied().map(fake_tab));
    mux
}

#[test]
fn a_tab_menu_row_acts_on_its_tab_wherever_it_has_moved() {
    use super::{TabMenuDispatch as D, TabMenuStep as S, step_tab_menu_row};
    let order = |mux: &Mux| mux.tabs.iter().map(|tab| tab.focus).collect::<Vec<_>>();
    // The menu of tab 2 opens while tab 1 is active; then tab 2 is dragged
    // to the end before a row is picked.
    let mut mux = fake_tabs(&[1, 2, 3]);
    let tab = mux.tab_anchor_panes(1);
    assert!(mux.nudge_tab(1, 1));
    assert_eq!((order(&mux), mux.active), (vec![1, 3, 2], 0));
    assert_eq!(step_tab_menu_row(&mut mux, &tab, D::Close), S::Close(2));
    assert_eq!(step_tab_menu_row(&mut mux, &tab, D::Move(-1)), S::Moved(true));
    assert_eq!((order(&mux), mux.active), (vec![1, 2, 3], 0), "it moved, tab 1 stayed active");
    assert_eq!(
        step_tab_menu_row(&mut mux, &tab, D::Activate(Action::EditTabTitle)),
        S::Run(Action::EditTabTitle)
    );
    assert_eq!(mux.tabs[mux.active].focus, 2, "Rename runs on tab 2, brought forward");
    // A neighbour closing shifts it down one; the row still finds it.
    let mut mux = fake_tabs(&[1, 2, 3]);
    let tab = mux.tab_anchor_panes(2);
    assert!(!mux.close_tab_at(0));
    assert_eq!(step_tab_menu_row(&mut mux, &tab, D::Close), S::Close(1));
}

#[test]
fn a_tab_menu_row_whose_tab_has_gone_does_nothing() {
    use super::{TabMenuDispatch as D, TabMenuStep as S, step_tab_menu_row};
    let mut mux = fake_tabs(&[1, 2, 3]);
    let tab = mux.tab_anchor_panes(1);
    // Its last shell exits.
    assert!(!mux.close_tab_at(1));
    for dispatch in [
        D::Close,
        D::Move(1),
        D::Activate(Action::DuplicateTab),
        D::Activate(Action::EditTabTitle),
    ] {
        assert_eq!(step_tab_menu_row(&mut mux, &tab, dispatch.clone()), S::Gone, "{dispatch:?}");
        let tabs = mux.tabs.iter().map(|tab| tab.focus).collect::<Vec<_>>();
        assert_eq!((tabs, mux.active), (vec![1, 3], 0), "{dispatch:?} left the others alone");
    }
}

#[test]
fn a_tab_menu_closes_once_its_tab_has_gone() {
    let mut ws = WindowState::new(1, fake_tabs(&[1, 2, 3]));
    let open = |ws: &mut WindowState, tab: Option<Vec<u64>>| {
        ws.context_menu = Some(super::ContextMenuState {
            origin: crate::app::MenuOrigin::Other,
            anchor: (10.0, 10.0),
            anchor_scale: 1.0,
            items: super::tab_menu_items(3, kettle_i18n::Translator::new(kettle_i18n::Language::En)),
            highlight: 0,
            drill_stack: Vec::new(),
            scroll_offset: 0,
            typeahead_buf: String::new(),
            typeahead_until: None,
        });
        ws.context_menu_session.tab = tab;
    };
    let tab = ws.mux.tab_anchor_panes(1);
    open(&mut ws, Some(tab));
    assert!(!super::dismiss_orphaned_tab_menu(&mut ws), "its tab is still open");
    assert!(ws.context_menu.is_some());
    // Reordering keeps it: the menu follows its tab.
    assert!(ws.mux.nudge_tab(1, 1));
    assert!(!super::dismiss_orphaned_tab_menu(&mut ws));
    // Its tab's last shell exits.
    let gone = ws.mux.tab_index_of_any_pane(&[2]).unwrap();
    assert!(!ws.mux.close_tab_at(gone));
    assert!(super::dismiss_orphaned_tab_menu(&mut ws));
    assert!(ws.context_menu.is_none() && ws.context_menu_session.tab.is_none());
    // The terminal menu has no tab to lose.
    open(&mut ws, None);
    assert!(!super::dismiss_orphaned_tab_menu(&mut ws));
    assert!(ws.context_menu.is_some());

    // Each turn checks, and a stale pick repaints the popup away.
    let src = production_source();
    let wait = src
        .split("fn about_to_wait_inner(")
        .nth(1)
        .expect("the scheduler");
    assert!(wait.contains("if dismiss_orphaned_tab_menu(ws)"));
    let act = finding_body(&src, "act_on_menu_tab");
    let gone = act
        .split("TabMenuStep::Gone => {")
        .nth(1)
        .and_then(|arm| arm.split("TabMenuStep::Close(idx) => {").next())
        .expect("the stale row");
    assert!(gone.contains("window.request_redraw();"));
}

#[test]
fn close_other_tabs_closes_every_tab_but_its_own_and_asks_once() {
    use super::{
        ConfirmAction, TabMenuDispatch as D, TabMenuStep as S, lone_pane_in_scope,
        other_tabs_close_scope, step_tab_menu_row,
    };
    use crate::mux::{Dir, Node};
    // The row, on the tab its menu was opened on, wherever that has moved.
    let mut mux = fake_tabs(&[1, 2, 3]);
    let tab = mux.tab_anchor_panes(0);
    assert!(mux.nudge_tab(0, 1));
    assert_eq!(step_tab_menu_row(&mut mux, &tab, D::CloseOthers), S::CloseOthers(1));
    let row = super::tab_menu_items(3, kettle_i18n::Translator::new(kettle_i18n::Language::En))
        .into_iter()
        .last()
        .expect("rows");
    assert!(matches!(
        super::item_to_click(&row, 7),
        Some(super::ContextMenuClick::CloseOtherTabs)
    ));

    // One question covers every pane that would close: the split tab's two
    // and the last tab's one.
    let mut ws = WindowState::new(1, fake_tabs(&[1, 2, 4]));
    ws.mux.tabs[1].root = Node::Split {
        dir: Dir::Horizontal,
        ratio: 0.5,
        a: Box::new(Node::Leaf(2)),
        b: Box::new(Node::Leaf(3)),
    };
    // No terminal stands behind these panes, so each counts as busy.
    assert_eq!(other_tabs_close_scope(&ws, 0), (3, 3));
    assert_eq!(other_tabs_close_scope(&ws, 1), (2, 2));
    // With one pane left to close, its own program is what the question
    // names, as when closing that tab.
    let ws_two = WindowState::new(1, fake_tabs(&[1, 2]));
    assert_eq!(
        lone_pane_in_scope(
            &ws_two,
            1,
            &ConfirmAction::CloseOtherTabs {
                keep: vec![1],
                panes: super::other_tabs_panes(&ws_two, 0),
            }
        ),
        Some(2)
    );
    assert_eq!(super::other_tabs_panes(&ws, 0), vec![2, 3, 4]);

    // Closing them leaves the kept tab, active.
    let mut mux = fake_tabs(&[1, 2, 3, 4]);
    mux.active = 3;
    use crate::mux::BulkClosed::Tab;
    assert_eq!(mux.close_tabs_except(1, &[1, 3, 4]), vec![Tab(3), Tab(2), Tab(0)]);
    assert_eq!(mux.tabs.iter().map(|tab| tab.focus).collect::<Vec<_>>(), vec![2]);
    assert_eq!(mux.active, 0);
    assert!(fake_tabs(&[1]).close_tabs_except(0, &[]).is_empty());

    // The row and its confirmation share the close, and the row asks first.
    let src = production_source();
    let act = finding_body(&src, "act_on_menu_tab");
    let others = act
        .split("TabMenuStep::CloseOthers(idx) => {")
        .nth(1)
        .and_then(|arm| arm.split("TabMenuStep::Moved(moved) => {").next())
        .expect("the Close Other Tabs arm");
    let flat = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let others = flat(others);
    let asked = others
        .find("ConfirmAction::CloseOtherTabs { keep: keep.clone(), panes: others.clone(), },")
        .expect("asks first, about the panes it found");
    assert!(asked < others.find("self.close_other_tabs_now(ws, &keep, &others);").unwrap());
    assert!(flat(&src).contains(
        "ConfirmAction::CloseOtherTabs { keep, panes } => { self.close_other_tabs_now(ws, &keep, &panes); }"
    ));
    let close = flat(finding_body(&src, "close_other_tabs_now"));
    assert!(close.contains("for closed in ws.mux.close_tabs_except(idx, others) {"));
    assert!(close.contains("crate::mux::BulkClosed::Tab(closed) => self.fire_tab_close_event(ws, closed),"));
    assert!(close.contains("crate::mux::BulkClosed::Pane(pane) => self.fire_pane_close_event(ws, pane),"));
}

#[test]
fn close_other_tabs_closes_only_the_panes_its_question_was_about() {
    use crate::mux::BulkClosed::{Pane, Tab};
    use crate::mux::{Dir, Node};
    let order = |mux: &Mux| mux.tabs.iter().map(|tab| tab.focus).collect::<Vec<_>>();
    // The audit's case: from A's menu, the question is about B and C. While
    // it is on screen a new tab, D, opens and gets to work.
    let mut mux = fake_tabs(&[1, 2, 3]);
    let asked = [2, 3];
    mux.tabs.push(fake_tab(4));
    mux.active = 3;
    assert_eq!(mux.close_tabs_except(0, &asked), vec![Tab(2), Tab(1)]);
    assert_eq!((order(&mux), mux.active), (vec![1, 4], 0), "D was not asked about");
    // B is split while the question is up: the new pane stays, in B.
    let mut mux = fake_tabs(&[1, 2, 3]);
    mux.tabs[1].root = Node::Split {
        dir: Dir::Horizontal,
        ratio: 0.5,
        a: Box::new(Node::Leaf(2)),
        b: Box::new(Node::Leaf(5)),
    };
    assert_eq!(mux.close_tabs_except(0, &asked), vec![Tab(2), Pane(2)]);
    assert_eq!(mux.tabs.len(), 2);
    assert_eq!(mux.tabs[1].root.leaf_ids(), vec![5]);
    assert_eq!(mux.active, 0, "A stays active");
    // A pane already gone, or moved into the kept tab, closes nothing.
    let mut mux = fake_tabs(&[1, 2]);
    mux.tabs[0].root = Node::Split {
        dir: Dir::Horizontal,
        ratio: 0.5,
        a: Box::new(Node::Leaf(1)),
        b: Box::new(Node::Leaf(3)),
    };
    assert_eq!(mux.close_tabs_except(0, &[3, 9]), vec![]);
    assert_eq!(order(&mux), vec![1, 2]);
}

#[test]
fn a_stale_close_other_tabs_pick_repaints_the_menu_away() {
    // The other tabs have all gone: nothing to close or ask about, but the
    // popup the pick dismissed must not stay painted.
    let src = production_source();
    let act = finding_body(&src, "act_on_menu_tab");
    let others = act
        .split("TabMenuStep::CloseOthers(idx) => {")
        .nth(1)
        .and_then(|arm| arm.split("TabMenuStep::Moved(moved) => {").next())
        .expect("the Close Other Tabs arm");
    let none_left = others
        .split("if panes == 0 {")
        .nth(1)
        .and_then(|branch| branch.split("return;").next())
        .expect("the branch with nothing to close");
    assert!(none_left.contains("window.request_redraw();"));
    let mut ws = WindowState::new(1, fake_tabs(&[1]));
    assert_eq!(super::other_tabs_close_scope(&ws, 0), (0, 0));
    ws.mux.tabs.push(fake_tab(2));
    assert_eq!(super::other_tabs_close_scope(&ws, 0), (1, 1));
}


/// Every menu (right-click, submenus, the main menu and the new-tab
/// dropdown) reads its movement keys from the shared list table before the
/// vim letters and the mnemonic catch-all, so Home, End and the page keys
/// move with or without `vim-menu-nav` and `j`/`k`/`g` never reach the
/// mnemonics while it is on. Shift+Tab steps up.
#[test]
fn context_menu_reads_list_keys_before_vim_letters_and_mnemonics() {
    let src = production_source();
    let body = src
        .split("fn context_menu_key(")
        .nth(1)
        .and_then(|s| s.split("\n    }\n").next())
        .expect("context_menu_key present");
    let list = body
        .find("crate::list_keys::list_move(key, ws.mods, self.cfg.vim_menu_nav)")
        .expect("the menu consults the shared list keys");
    let vim = body
        .find("self.context_menu_vim_key(ws, key, event_loop)")
        .unwrap();
    let catchall = body.find("assign_mnemonics(&menu.items, reserved)").unwrap();
    assert!(list < vim && vim < catchall);
    let tab = body
        .split("Key::Named(NamedKey::Tab) => {")
        .nth(1)
        .and_then(|arm| arm.split("\n            }\n").next())
        .expect("Tab arm");
    assert!(tab.contains("if ws.mods.shift_key() { -1 } else { 1 }"));
    // Every letter the list table moves on is reserved from mnemonics.
    use winit::keyboard::{Key, ModifiersState};
    for c in 'a'..='z' {
        let key = Key::Character(c.to_string().into());
        let moves = crate::list_keys::list_move(&key, ModifiersState::empty(), true).is_some()
            || crate::list_keys::list_move(&key, ModifiersState::SHIFT, true).is_some();
        if moves {
            assert!(super::VIM_NAV_RESERVED.contains(&c), "{c} moves but is a mnemonic");
        }
    }
}

/// Page Down and Page Up move a menu a page less one row, half pages move
/// half a page, and both stop at the ends and step off separators.
#[test]
fn menu_pages_keep_a_row_of_context() {
    let menu: Vec<ContextMenuItem> = (0..30).map(|_| item("Row", true)).collect();
    let (page, half) = crate::list_keys::page_rows(12);
    assert_eq!((page, half), (11, 6));
    assert_eq!(super::half_page_menu_target(&menu, 0, page, 1), 11);
    assert_eq!(super::half_page_menu_target(&menu, 25, page, 1), 29);
    assert_eq!(super::half_page_menu_target(&menu, 11, page, -1), 0);
    assert_eq!(super::half_page_menu_target(&menu, 3, page, -1), 0);
    assert_eq!(super::half_page_menu_target(&menu, 0, half, 1), 6);
}

#[test]
fn context_menu_half_pages_round_trip_when_scrolling_changes_the_rows_in_view() {
    use super::menus::{context_menu_page_step, context_menu_scroll_for_highlight};

    let menu: Vec<_> = (0..12)
        .map(|index| match index {
            1 | 3 => ContextMenuItem::Separator,
            _ => item("Row", true),
        })
        .collect();
    let (panel_h, row_h, sep_h) = (112.0, 24.0, 8.0);
    let step = |offset, half| context_menu_page_step(&menu, offset, panel_h, row_h, sep_h, half);
    let start = 5;
    let down = super::half_page_menu_target(&menu, start, step(0, true), 1);
    assert_eq!(down, 8);
    let offset = context_menu_scroll_for_highlight(&menu, 0, down, panel_h, row_h, sep_h);
    assert_eq!(step(0, false), 5);
    assert_eq!(step(offset, false), 3);
    assert_eq!(super::half_page_menu_target(&menu, down, step(offset, true), -1), start);
}
