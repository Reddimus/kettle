#[test]
fn horizontal_single_tab_controls_use_count_and_physical_hover() {
    let source = include_str!("chrome.rs");
    let horizontal = source
        .split_once("fn tab_bar_at_height(")
        .unwrap()
        .1
        .split_once("pub(super) fn title_edit_rect(")
        .unwrap()
        .0;
    let flat: String = horizontal.split_whitespace().collect();
    assert!(flat.contains(
        "letmutcontent=ifn==1&&!lone_title{kettle_render::hover_close_tab_content_layout(rect,hovered,self.cfg.close_button_on_tab,"
    ));
    assert!(flat.contains("}else{kettle_render::horizontal_tab_content_layout(rect,n>1,"));
    assert!(horizontal.contains("chrome_pointer(ws).is_some_and(|(x, y)| rect_contains(rect, x, y))"));
}

#[test]
fn horizontal_single_tab_controls_match_hit_tests_and_accesskit() {
    for in_titlebar in [false, true] {
        for bottom in [false, true] {
            for count in [1, 2] {
                for hovered in [false, true] {
                    for close_enabled in [false, true] {
                        let mut bar = kettle_render::TabBar::hidden();
                        bar.height = 28.0;
                        bar.in_titlebar = in_titlebar;
                        for idx in 0..count {
                            let rect = (
                                78.0 + idx as f32 * 320.0,
                                if bottom { 572.0 } else { 0.0 },
                                320.0,
                                28.0,
                            );
                            let hint = format!("⌘{}", idx + 1);
                            // As `tab_bar_at_height` lays them out.
                            let content = if count == 1 {
                                kettle_render::hover_close_tab_content_layout(
                                    rect,
                                    hovered,
                                    close_enabled,
                                    0.0,
                                    "shell",
                                    8.0,
                                )
                            } else {
                                kettle_render::horizontal_tab_content_layout(
                                    rect,
                                    true,
                                    close_enabled,
                                    0.0,
                                    "shell",
                                    Some(&hint),
                                    8.0,
                                )
                            };
                            bar.segments.push(kettle_render::TabSeg {
                                idx,
                                rect,
                                title_rect: content.title,
                                hint: content.hint.map(|r| (r, hint)),
                                close: content.close,
                                title: "shell".into(),
                                path: None,
                                active: idx == 0,
                                activity: kettle_render::TabActivity::Normal,
                            });
                        }
                        let nodes = super::tab_accessibility_projection(
                            &bar,
                            &[10, 20],
                            false,
                            &kettle_i18n::Translator::default(),
                        );
                        for seg in &bar.segments {
                            let visible = count > 1 || hovered;
                            assert_eq!(seg.hint.is_some(), count > 1);
                            let closes = visible && close_enabled;
                            assert_eq!(
                                super::hovered_close_button(
                                    &bar.segments,
                                    seg.rect.0 + 306.0,
                                    seg.rect.1 + 14.0,
                                ),
                                closes.then_some(seg.idx)
                            );
                            let close_id = super::accessibility_tab_id([10, 20][seg.idx], true);
                            assert_eq!(nodes.iter().any(|(id, _)| *id == close_id), closes);
                        }
                    }
                }
            }
        }
    }
    let ctl = include_str!("ctl.rs");
    for field in [
        "\"close\": rect_json(seg.close)",
        "\"hint\": seg.hint.as_ref()",
        "\"hovered\": bar.hovered_tab_idx == Some(seg.idx)",
    ] {
        assert!(
            ctl.contains(field),
            "ui_geometry must report the shared tab state"
        );
    }
}

#[test]
fn shortcut_hint_layout_uses_natural_chrome_text_advance() {
    let src = include_str!("chrome.rs");
    let horizontal = src
        .split_once("fn tab_bar_at_height(")
        .unwrap().1
        .split_once("pub(super) fn title_edit_rect(")
        .unwrap().0;
    assert!(
        horizontal.contains("let cell_w = self.overlay_text_cell_width(ws);"),
        "Cmd+1 is shaped at natural font metrics, so its lane must use the chrome text advance"
    );
    assert!(!horizontal.contains("let cell_w = Self::cell_size(ws)"));
}

#[test]
fn about_never_claims_current_without_a_verified_result() {
    // No record and no install facts: About says the status is unknown
    // rather than up to date.
    let tr = kettle_i18n::Translator::new(kettle_i18n::Language::En);
    assert!(
        crate::update_notice::fact_rows(&crate::update_notice::UpdateFacts::default(), &tr)
            .is_empty()
    );
    assert_eq!(
        tr.text(kettle_i18n::Text::AboutUpdateUnknown),
        "Update status unknown"
    );
}

/// Plugins keep per-pane state until `pane_close`, so every pane the mux
/// destroys itself is reported for one, exactly once.
#[test]
fn reaped_and_tab_closed_panes_are_reported_for_pane_close() {
    let (mut mux, target, sibling) = title_test_split_mux();
    assert!(mux.take_closed_panes().is_empty());
    mux.panes.get_mut(&target).unwrap().closed = true;
    assert!(!mux.reap().mux_empty);
    assert_eq!(mux.take_closed_panes(), [target]);
    assert!(
        mux.take_closed_panes().is_empty(),
        "each pane is reported once"
    );
    assert!(mux.close_tab(), "closing the only tab empties the mux");
    assert_eq!(mux.take_closed_panes(), [sibling]);
}

#[test]
fn cursor_in_tab_bar_band_geometry() {
    use super::{TabBarPos, cursor_in_tab_bar_band};
    // 600 px window, 24 px tab bar. Top: [0, 24).
    assert!(cursor_in_tab_bar_band(0.0, 24.0, 600.0, TabBarPos::Top));
    assert!(cursor_in_tab_bar_band(23.0, 24.0, 600.0, TabBarPos::Top));
    assert!(!cursor_in_tab_bar_band(24.0, 24.0, 600.0, TabBarPos::Top));
    assert!(!cursor_in_tab_bar_band(300.0, 24.0, 600.0, TabBarPos::Top));
    // Bottom: [576, 600].
    assert!(cursor_in_tab_bar_band(
        576.0,
        24.0,
        600.0,
        TabBarPos::Bottom
    ));
    assert!(cursor_in_tab_bar_band(
        600.0,
        24.0,
        600.0,
        TabBarPos::Bottom
    ));
    assert!(!cursor_in_tab_bar_band(
        575.0,
        24.0,
        600.0,
        TabBarPos::Bottom
    ));
    assert!(!cursor_in_tab_bar_band(0.0, 24.0, 600.0, TabBarPos::Bottom));
    // Hidden tab bar (`tab-bar = off` or single-tab `auto`) → always
    // out of band so the wheel falls through to scrollback.
    assert!(!cursor_in_tab_bar_band(0.0, 0.0, 600.0, TabBarPos::Top));
    assert!(!cursor_in_tab_bar_band(0.0, 0.0, 600.0, TabBarPos::Bottom));
}

#[test]
fn cursor_in_status_bar_band_geometry() {
    // Drift guard for the status-bar cursor icon, same shape as the
    // `cursor_in_tab_bar_band_geometry` drift guard above. Pins:
    //   - Off mode → always false (status bar invisible).
    //   - Top mode → [0, bar_h).
    //   - Bottom mode → [surface - bar_h, surface].
    //   - bar_h == 0 → false regardless of mode, checked before the mode
    //     (`status_bar_h()` returns 0 for Off).
    use super::cursor_in_status_bar_band;
    use kettle_config::StatusBarMode;
    // Off → always false.
    assert!(!cursor_in_status_bar_band(
        0.0,
        22.0,
        600.0,
        StatusBarMode::Off,
        0.0,
        0.0
    ));
    assert!(!cursor_in_status_bar_band(
        300.0,
        22.0,
        600.0,
        StatusBarMode::Off,
        0.0,
        0.0
    ));
    // Top: [0, 22).
    assert!(cursor_in_status_bar_band(
        0.0,
        22.0,
        600.0,
        StatusBarMode::Top,
        0.0,
        0.0
    ));
    assert!(cursor_in_status_bar_band(
        21.0,
        22.0,
        600.0,
        StatusBarMode::Top,
        0.0,
        0.0
    ));
    assert!(!cursor_in_status_bar_band(
        22.0,
        22.0,
        600.0,
        StatusBarMode::Top,
        0.0,
        0.0
    ));
    assert!(!cursor_in_status_bar_band(
        300.0,
        22.0,
        600.0,
        StatusBarMode::Top,
        0.0,
        0.0
    ));
    // Bottom: [578, 600].
    assert!(cursor_in_status_bar_band(
        578.0,
        22.0,
        600.0,
        StatusBarMode::Bottom,
        0.0,
        0.0
    ));
    assert!(cursor_in_status_bar_band(
        600.0,
        22.0,
        600.0,
        StatusBarMode::Bottom,
        0.0,
        0.0
    ));
    assert!(!cursor_in_status_bar_band(
        577.0,
        22.0,
        600.0,
        StatusBarMode::Bottom,
        0.0,
        0.0
    ));
    assert!(!cursor_in_status_bar_band(
        0.0,
        22.0,
        600.0,
        StatusBarMode::Bottom,
        0.0,
        0.0
    ));
    // bar_h == 0 → out of band regardless of mode.
    assert!(!cursor_in_status_bar_band(
        0.0,
        0.0,
        600.0,
        StatusBarMode::Top,
        0.0,
        0.0
    ));
    assert!(!cursor_in_status_bar_band(
        0.0,
        0.0,
        600.0,
        StatusBarMode::Bottom,
        0.0,
        0.0
    ));
}

#[test]
fn chrome_cursor_icon_overrides_only_for_chrome() {
    use super::chrome_cursor_icon;
    use winit::window::CursorIcon;
    // Content area, no modals → caller picks (None means "use content
    // logic" — Text by default, Pointer over a Ctrl-held link).
    assert_eq!(chrome_cursor_icon(false, false), None);
    // Tab bar → Default arrow (clickable tabs are not selectable text).
    assert_eq!(chrome_cursor_icon(true, false), Some(CursorIcon::Default));
    // Modal up (search / palette / hints / SSH launcher) → Default arrow
    // regardless of where the pointer is, so the I-beam doesn't bleed
    // through onto the overlay.
    assert_eq!(chrome_cursor_icon(false, true), Some(CursorIcon::Default));
    // Both at once (modal opened while pointer happened to be over the
    // tab bar) → still Default.
    assert_eq!(chrome_cursor_icon(true, true), Some(CursorIcon::Default));
}

#[test]
fn hovered_close_button_finds_only_the_close_rect_hits() {
    use super::hovered_close_button;
    use kettle_render::TabSeg;
    // Two tab segments side-by-side, each 100×24 with a trailing
    // 24-px close-button zone at x=76..100 (segment 0) and
    // x=176..200 (segment 1) — mirrors the tab_bar()
    // builder's `(x + seg_w - height)` formula.
    let segs = vec![
        TabSeg {
            idx: 0,
            rect: (0.0, 0.0, 100.0, 24.0),
            title_rect: (8.0, 0.0, 68.0, 24.0),
            hint: None,
            close: (76.0, 0.0, 24.0, 24.0),
            title: "one".into(),
            path: None,
            active: true,
            activity: kettle_render::TabActivity::Normal,
        },
        TabSeg {
            idx: 1,
            rect: (100.0, 0.0, 100.0, 24.0),
            title_rect: (108.0, 0.0, 68.0, 24.0),
            hint: None,
            close: (176.0, 0.0, 24.0, 24.0),
            title: "two".into(),
            path: None,
            active: false,
            activity: kettle_render::TabActivity::Normal,
        },
    ];
    // Cursor over title area of segment 0 → no close hit.
    assert_eq!(hovered_close_button(&segs, 20.0, 12.0), None);
    // Cursor over segment 0's close button → hit on idx 0.
    assert_eq!(hovered_close_button(&segs, 88.0, 12.0), Some(0));
    // Cursor over segment 1's close button → hit on idx 1.
    assert_eq!(hovered_close_button(&segs, 188.0, 12.0), Some(1));
    // Cursor outside the bar entirely → no hit.
    assert_eq!(hovered_close_button(&segs, 88.0, 100.0), None);
    // Edge: cursor exactly at the bar bottom (24.0) is outside
    // because `py < ry + rh` is strict.
    assert_eq!(hovered_close_button(&segs, 88.0, 24.0), None);
    // Empty bar (single-pane, tabs hidden) → no hit ever.
    assert_eq!(hovered_close_button(&[], 50.0, 10.0), None);
}

/// `tab-position = left` / `right` stacks the segments down a shared
/// column, so every one of them contains any x inside the strip. Targeting
/// by the cursor's x would always match the first segment, and dragging a
/// tab anywhere below the top of the strip would move tab 0 instead.
#[test]
fn a_vertical_tab_strip_reorders_by_the_axis_it_is_actually_stacked_on() {
    use super::tab_drag_target_index;
    let seg = |idx, y, h| {
        let rect = (0.0, y, 160.0, h);
        let close = (136.0, y, 24.0, 24.0);
        kettle_render::TabSeg {
            idx,
            rect,
            title_rect: super::tab_title_rect(rect, close, true),
            hint: None,
            close,
            title: format!("tab-{idx}"),
            path: None,
            active: idx == 0,
            activity: kettle_render::TabActivity::Normal,
        }
    };
    let stacked = [seg(0, 0.0, 28.0), seg(1, 28.0, 28.0), seg(2, 56.0, 28.0)];

    // Precondition: every segment spans the same x, which is exactly why
    // an x-axis test could not tell them apart.
    let x_mid = 80.0;
    assert!(
        stacked
            .iter()
            .all(|s| x_mid >= s.rect.0 && x_mid < s.rect.0 + s.rect.2),
        "fixture must share one column, or the old bug can't be reproduced"
    );

    assert_eq!(tab_drag_target_index(x_mid, 14.0, &stacked), 0);
    assert_eq!(tab_drag_target_index(x_mid, 42.0, &stacked), 1);
    assert_eq!(tab_drag_target_index(x_mid, 70.0, &stacked), 2);
    // Boundaries follow the rendered rects, same rule as horizontal.
    assert_eq!(tab_drag_target_index(x_mid, 28.0, &stacked), 1);
    assert_eq!(tab_drag_target_index(x_mid, 56.0, &stacked), 2);
    // Past either end clamps to the nearest segment rather than running off.
    assert_eq!(tab_drag_target_index(x_mid, -40.0, &stacked), 0);
    assert_eq!(tab_drag_target_index(x_mid, 9_000.0, &stacked), 2);
    // The x coordinate is now irrelevant on a vertical strip — including
    // one far outside it, which a torn-drag produces.
    assert_eq!(tab_drag_target_index(-999.0, 42.0, &stacked), 1);
}

/// Drift guard: the drag strip and `tab_bar()`'s segment layout
/// share this width, so a tab can be dragged all the way to the last slot.
#[test]
fn tab_segment_strip_width_excludes_both_buttons() {
    use super::tab_segment_strip_width;
    // plus_w = arrow_w = height = 24, surface 800 → strip excludes BOTH
    // buttons (the `▾ +` pair), 800 - 48 = 752, not 800 - 24 = 776.
    assert_eq!(tab_segment_strip_width(800.0, 24.0, 24.0), 752.0);
    // No dropdown (vertical bar): arrow_w = 0 → only `+` excluded.
    assert_eq!(tab_segment_strip_width(800.0, 24.0, 0.0), 776.0);
    // A degenerate strip has no room for tabs; controls keep their reservation.
    assert_eq!(tab_segment_strip_width(20.0, 24.0, 24.0), 0.0);
}

#[test]
fn tab_close_hover_icon_overrides_chrome_default() {
    use super::{chrome_cursor_icon, tab_close_hover_icon};
    use winit::window::CursorIcon;
    // Not over a close button → no override; chrome decision wins.
    assert_eq!(tab_close_hover_icon(false), None);
    let chrome = chrome_cursor_icon(true, false);
    // Hover a close ✕ → Pointer (the browser-tab convention).
    assert_eq!(tab_close_hover_icon(true), Some(CursorIcon::Pointer));
    // Compose: close-hover wins over the chrome Default — once
    // the cursor lands on a clickable affordance we want the
    // hand, not the arrow.
    assert_eq!(
        tab_close_hover_icon(true).or(chrome),
        Some(CursorIcon::Pointer)
    );
}

/// Drift guard for `tab_strip_layout`: tabs ALWAYS fill the bar (even
/// division, no max cap), then floor at min-width + overflow-scroll, and
/// the active tab stays visible.
#[test]
fn tab_strip_layout_fills_and_overflows() {
    use super::tab_strip_layout;
    // (No trailing button reserve here so this drift guard keeps exercising
    // the fill/overflow behavior directly; the full-width-aligned path with
    // a real reserve is covered by the alignment test below.)
    // Few tabs on a wide strip FILL the bar — 2 tabs each take half (no max
    // cap), left-packed, no arrows.
    let l = tab_strip_layout(2, 0, 1920.0, 0.0, 24.0, 120.0, true);
    assert_eq!(l.width, 960.0);
    assert_eq!(l.xs, vec![Some(0.0), Some(960.0)]);
    assert!(l.arrow_left.is_none() && l.arrow_right.is_none());
    // Even division also fills for more tabs while above the min floor.
    assert_eq!(
        tab_strip_layout(4, 0, 800.0, 0.0, 24.0, 120.0, true).width,
        200.0
    );
    // Many tabs: overflow → min width, arrows, only whole tabs shown.
    let l = tab_strip_layout(20, 0, 800.0, 0.0, 24.0, 120.0, true);
    assert_eq!(l.width, 120.0);
    assert!(l.arrow_left.is_some() && l.arrow_right.is_some());
    let visible = l.xs.iter().filter(|x| x.is_some()).count();
    assert!(
        (1..20).contains(&visible),
        "some tabs scroll off: {visible}"
    );
    assert_eq!(l.xs[0], Some(24.0), "active tab 0 visible at the left");
    // Active near the end is pinned into view; early tabs scroll off.
    let l = tab_strip_layout(20, 19, 800.0, 0.0, 24.0, 120.0, true);
    assert!(l.xs[19].is_some(), "active tab 19 must be visible");
    assert!(l.xs[0].is_none(), "early tabs scrolled off");
    // Scrolling disabled: no arrows; width may fall below min (just shrinks).
    let l = tab_strip_layout(20, 0, 800.0, 0.0, 24.0, 120.0, false);
    assert!(l.arrow_left.is_none() && l.arrow_right.is_none() && l.width < 120.0);
    // Degenerate (no tabs): panic-safe, one slot.
    assert_eq!(
        tab_strip_layout(0, 0, 100.0, 0.0, 24.0, 120.0, true)
            .xs
            .len(),
        1
    );
}

/// A side tab bar shows the active tab and `+` however many tabs there are.
/// It once stacked every tab from the top and clamped `+` to the bottom row,
/// so past a screenful the active tab was drawn below the window and `+`
/// covered a tab.
#[test]
fn side_tab_rows_keep_the_active_tab_and_plus_in_view() {
    use super::{SideTabRows, side_tab_rows};
    let fits = |n| SideTabRows {
        first: 0,
        shown: n,
        top: 0,
        plus: n,
        arrows: false,
    };
    // Every tab and `+` fit: tabs from the top, `+` right below the last.
    assert_eq!(side_tab_rows(3, 2, 13), fits(3));
    assert_eq!(side_tab_rows(12, 11, 13), fits(12));
    // One more and the strip scrolls: `⌃`, ten tabs, `⌄`, then `+` on the
    // last row, with the window ending at the active tab past page one.
    let scrolled = |first| SideTabRows {
        first,
        shown: 10,
        top: 1,
        plus: 12,
        arrows: true,
    };
    assert_eq!(side_tab_rows(13, 0, 13), scrolled(0));
    assert_eq!(side_tab_rows(13, 9, 13), scrolled(0));
    assert_eq!(side_tab_rows(13, 10, 13), scrolled(1));
    assert_eq!(side_tab_rows(13, 12, 13), scrolled(3));
    // Too short for the arrows: the active tab and `+`.
    assert_eq!(
        side_tab_rows(5, 4, 2),
        SideTabRows {
            first: 4,
            shown: 1,
            top: 0,
            plus: 1,
            arrows: false,
        }
    );
    for n in 1..48 {
        for rows in 0..20 {
            for active in 0..n {
                let l = side_tab_rows(n, active, rows);
                assert!(
                    (l.first..l.first + l.shown).contains(&active) && l.first + l.shown <= n,
                    "{n} tabs, {rows} rows, active {active}: {l:?}"
                );
                if rows < 2 {
                    // One row or less: the active tab alone, `+` left out.
                    assert!(
                        l.shown == 1 && l.plus >= rows,
                        "{n} tabs, {rows} rows: {l:?}"
                    );
                    continue;
                }
                assert!(l.plus < rows, "{n} tabs, {rows} rows: + below the strip");
                let arrow_rows = usize::from(l.arrows);
                assert_eq!(l.top, arrow_rows);
                assert!(
                    l.top + l.shown + arrow_rows <= l.plus,
                    "{n} tabs, {rows} rows: + or ⌄ covers a tab: {l:?}"
                );
            }
        }
    }
}

/// The side bar lays its rows out through `side_tab_rows` and parks the tabs
/// it does not show, rather than stacking every tab from the top.
#[test]
fn the_side_tab_bar_places_rows_through_side_tab_rows() {
    let src = production_source();
    let body = src
        .split("fn tab_bar_vertical(")
        .nth(1)
        .and_then(|rest| rest.split("\n    }\n").next())
        .expect("tab_bar_vertical body");
    assert!(body.contains("let layout = side_tab_rows(labels.len(), active, rows);"));
    assert!(body.contains("row_y(layout.top + i - layout.first)"));
    assert!(!body.contains("i as f32 * height"));
    // A title editor takes the top row of the window, strip included, so the
    // rows start below it rather than under it.
    assert!(body.contains("let lead = self.vertical_title_edit_h(ws);"));
    assert!(body.contains("let row_y = |row: usize| strip_y + lead + row as f32 * height;"));
    assert!(body.contains("let strip_rows = ((sh - lead) / height).floor()"));
    // A strip with no room keeps its plus button out of view.
    assert!(body.contains("let plus_y = if layout.plus < rows {"));
    assert!(body.contains("let rows = strip_rows;"));
    // A narrowed horizontal tab has no close button reaching past it.
    let horizontal = src
        .split("fn tab_bar_at_height(&self, ws: &WindowState, height: f32) -> TabBar {")
        .nth(1)
        .and_then(|rest| rest.split("\n    }\n").next())
        .expect("tab_bar body");
    assert!(horizontal.contains("kettle_render::horizontal_tab_content_layout("));
}

/// A strip with less than `tab-min-width` between its scroll arrows still
/// keeps the active tab between them. It was once drawn at full width over
/// `›`, `▾` and `+` in a window about 120 px wide.
#[test]
fn an_overflowing_tab_strip_keeps_its_tabs_between_the_arrows() {
    use super::tab_strip_layout;
    for strip in [12.0_f32, 30.0, 71.5, 100.0, 167.0, 400.0, 1000.0] {
        for n in [2_usize, 5, 40] {
            for active in [0, n / 2, n - 1] {
                let l = tab_strip_layout(n, active, strip, 48.5, 24.25, 120.0, true);
                let Some(right) = l.arrow_right else {
                    continue;
                };
                let arrow_w = strip - right;
                assert!(l.xs[active].is_some(), "{strip} px, {n} tabs: active shown");
                for (i, x) in l.xs.iter().enumerate() {
                    let Some(x) = *x else { continue };
                    let w = if i + 1 == n { l.last_width } else { l.width };
                    assert!(
                        x >= arrow_w - 0.01 && x + w <= right + 0.01,
                        "{strip} px, {n} tabs, active {active}: tab {i} at {x}..{} leaves {arrow_w}..{right}",
                        x + w
                    );
                }
            }
        }
    }
}

/// The 2-tab boundary must line up with a centered vertical pane split so
/// the split divider visually continues the tab boundary. With the trailing
/// `▾`/`+` reservation, tabs divide the FULL bar width and only the last tab
/// is shortened.
#[test]
fn tab_strip_layout_aligns_boundary_with_split_seam() {
    use super::{tab_segment_strip_width, tab_strip_layout};
    let w = 1000.0_f32; // window / content width
    let h = 24.0_f32; // tab-bar height == each button's side
    let reserve = 2.0 * h; // `▾` + `+`
    let strip = tab_segment_strip_width(w, h, h); // button-trimmed strip
    let l = tab_strip_layout(2, 0, strip, reserve, h, 120.0, true);
    // tab1/tab2 boundary at the window centre …
    assert_eq!(l.xs, vec![Some(0.0), Some(w / 2.0)]);
    // … which is exactly where a 50/50 vertical split's divider sits
    // (`mux::Node::layout`: `x + round(content_w * ratio)`, content_w == w).
    assert_eq!(l.xs[1], Some((w * 0.5).round()));
    // tab 1 is a full half; tab 2 yields the button reservation.
    assert_eq!(l.width, w / 2.0);
    assert_eq!(l.last_width, w / 2.0 - reserve);
    // The last tab's right edge stops exactly at the button strip.
    assert_eq!(l.xs[1].unwrap() + l.last_width, strip);
    // A window too narrow for the shortened last tab to clear min_w falls
    // back to plain strip packing (no zero/negative last tab).
    let narrow = tab_strip_layout(2, 0, 200.0, reserve, h, 120.0, true);
    assert!(narrow.last_width > 0.0 && (narrow.last_width - narrow.width).abs() < 0.01);
}

/// Drift guard. `split_new_tab_button` splits the trailing
/// button into the `▾` arrow (left) and `+` (right) hit-rects; they must
/// abut with no gap/overlap, and a degenerate `arrow_w` can't yield a
/// negative `+` width.
#[test]
fn split_new_tab_button_places_arrow_left_of_plus() {
    use super::{
        NewTabHoverTarget, new_tab_hover_target, split_new_tab_button,
        tab_bar_pointer_region_contains,
    };
    // button at x=200, 52 wide (two 26-px halves), arrow 26 wide.
    let (arrow, plus) = split_new_tab_button((200.0, 0.0, 52.0, 26.0), 26.0);
    assert_eq!(arrow, (200.0, 0.0, 26.0, 26.0)); // arrow on the LEFT
    assert_eq!(plus, (226.0, 0.0, 26.0, 26.0)); // plus on the RIGHT
    // They abut exactly (no gap, no overlap).
    assert_eq!(arrow.0 + arrow.2, plus.0);
    // Degenerate: arrow wider than the button → clamped, plus width >= 0.
    let (a2, p2) = split_new_tab_button((0.0, 0.0, 20.0, 10.0), 999.0);
    assert_eq!(a2.2, 20.0);
    assert_eq!(p2.2, 0.0);
    assert!(p2.2 >= 0.0);

    let mut bar = kettle_render::TabBar::hidden();
    bar.new_tab_menu = arrow;
    bar.new_tab = plus;
    assert_eq!(
        new_tab_hover_target(&bar, 213.0, 13.0),
        Some(NewTabHoverTarget::Menu)
    );
    assert_eq!(
        new_tab_hover_target(&bar, 239.0, 13.0),
        Some(NewTabHoverTarget::Plus)
    );
    assert_eq!(new_tab_hover_target(&bar, 199.9, 13.0), None);
    assert_eq!(new_tab_hover_target(&bar, 252.1, 13.0), None);

    // Horizontal bars occupy one row; vertical bars keep the same row
    // height but expose a full-height interaction band. The latter is the
    // geometry that makes lower tab rows and their trailing `+` clickable.
    bar.height = 26.0;
    bar.band = (0.0, 0.0, 252.0, 26.0);
    assert!(tab_bar_pointer_region_contains(&bar, 239.0, 13.0));
    assert!(!tab_bar_pointer_region_contains(&bar, 239.0, 27.0));
    bar.band = (200.0, 0.0, 52.0, 400.0);
    bar.new_tab = (200.0, 78.0, 52.0, 26.0);
    assert!(tab_bar_pointer_region_contains(&bar, 226.0, 91.0));
    assert_eq!(
        new_tab_hover_target(&bar, 226.0, 91.0),
        Some(NewTabHoverTarget::Plus)
    );
    // Adding a vertical tab moves the button down one row. Re-running the
    // same hit-test against the new layout must clear the stale hover even
    // though the physical pointer has not moved.
    bar.new_tab = (200.0, 104.0, 52.0, 26.0);
    assert_eq!(new_tab_hover_target(&bar, 226.0, 91.0), None);
    assert!(!tab_bar_pointer_region_contains(&bar, 199.9, 91.0));
}

/// Every user-visible tab-add path funnels through this helper, so keep the
/// post-layout hover refresh beside the Lua/recording event rather than
/// relying on each input route to remember it independently.
#[test]
fn tab_add_event_recomputes_chrome_hover_after_layout_changes() {
    let src = production_source();
    let body = src
        .split("fn fire_tab_add_event(")
        .nth(1)
        .and_then(|rest| rest.split("\n    }\n").next())
        .expect("fire_tab_add_event body");
    assert!(
        body.contains("self.sync_cursor_icon(ws);"),
        "adding a tab must recompute hover after a vertical new-tab button moves"
    );
}

#[test]
fn tab_bar_controls_reconcile_focus_owners() {
    let src = production_source();
    let controls = src
        .split("} else if bcode == 0 && press_strip_button(ws, &bar, (px, py)) {")
        .nth(1)
        .unwrap()
        .split("} else if let Some(seg) =")
        .next()
        .unwrap();
    assert_eq!(controls.matches("self.press_tab_scroll_arrow(ws, &bar, ").count(), 2);
    // `+` opens its tab on release, through the helper both releases share.
    let plus = src
        .split("fn act_on_strip_release(")
        .nth(1)
        .unwrap()
        .split("\n    }\n")
        .next()
        .unwrap();
    assert_eq!(
        plus.matches("self.note_focus_change(ws, pre);").count(),
        1,
        "plus must reconcile focus owners"
    );
    assert_eq!(plus.matches("let pre = self.focus_key(ws);").count(), 1);
    // An arrow that moves the selection reconciles them too.
    let arrow = src
        .split("fn press_tab_scroll_arrow(")
        .nth(1)
        .unwrap()
        .split("\n    }\n")
        .next()
        .unwrap();
    assert!(arrow.contains("let pre = self.focus_key(ws);"));
    assert!(arrow.contains("self.note_focus_change(ws, pre);"));
}

#[test]
fn finding_narrow_vertical_tabs_remain_selectable() {
    let source = include_str!("chrome.rs");
    let body = finding_body(source, "tab_bar_vertical");
    assert!(
        body.contains("self.cfg.close_button_on_tab && strip_w >= height"),
        "a close button must fit inside its vertical tab"
    );
    assert!(body.contains("tab_title_rect(rect, close, closable)"));
}

#[test]
fn docking_append_marker_follows_the_last_visible_tab() {
    let marker = kettle_render::tab_drag::INSERT_MARKER_PX;
    let layout = super::tab_strip_layout(2, 0, 400.0, 48.0, 24.0, 120.0, true);
    assert_eq!(
        super::horizontal_tab_insert_x(&layout, 2, 400.0),
        400.0 - marker,
        "append marker must be at the last tab's right edge"
    );
    let layout = super::tab_strip_layout(20, 0, 400.0, 48.0, 24.0, 120.0, true);
    let (last, x) = layout
        .xs
        .iter()
        .enumerate()
        .rev()
        .find_map(|(index, x)| x.map(|x| (index, x)))
        .unwrap();
    assert!(last + 1 < layout.xs.len());
    assert_eq!(
        super::horizontal_tab_insert_x(&layout, last + 1, 400.0),
        x + layout.width,
        "an insertion before a hidden tab must follow the visible predecessor"
    );
}

#[test]
fn vertical_tab_band_excludes_status_bands() {
    use kettle_config::TabBarPos;
    for pos in [TabBarPos::Left, TabBarPos::Right] {
        let band = super::tab_band_rect((800, 600), pos, 24.0, 180.0, 78.0, 0.0, 22.0);
        assert_eq!(
            band.1 + band.3,
            500.0,
            "vertical tabs must stop above bottom status and search"
        );
        let top = super::tab_band_rect((800, 600), pos, 24.0, 180.0, 0.0, 22.0, 0.0);
        assert_eq!(top.1, 22.0, "vertical tabs must start below top status");
        assert_eq!(top.3, 578.0);
        assert!(!super::rect_contains(top, top.0 + 10.0, 10.0));
        assert!(super::rect_contains(top, top.0 + 10.0, 30.0));
    }
}

#[test]
fn horizontal_tab_height_is_shared_with_restore_content_and_status_bands() {
    use super::*;
    for cell_height in [12.0, 16.0, 32.0] {
        for pos in [TabBarPos::Top, TabBarPos::Bottom, TabBarPos::Left, TabBarPos::Right] {
            let expected = cell_height + if pos.is_vertical() { 8.0 } else { 12.0 };
            let height = tab_bar_height(cell_height, pos);
            assert_eq!(height, expected);
            let bands = ContentBands::default().for_restore(TabBarMode::Auto, 2, cell_height, pos);
            assert_eq!(bands.tab_bar_h, height);
            if pos.is_vertical() { continue; }
            let area = content_rect_for_with_strip((800, 600), bands, pos, StatusBarMode::Off, 180.0);
            assert_eq!(area.3, 600.0 - height);
            assert_eq!(area.1, if pos == TabBarPos::Top { height } else { 0.0 });
            let band = tab_band_rect((800, 600), pos, height, 180.0, 0.0, 0.0, 22.0);
            assert_eq!(band.3, height);
            assert_eq!(band.1, if pos == TabBarPos::Top { 0.0 } else { 578.0 - height });
            assert!(rect_contains(band, 20.0, band.1 + height - 0.5));
            assert!(!rect_contains(band, 20.0, band.1 + height));
        }
    }
}

/// A title-bar lane `strip` wide with a 28 px bar, `min` tabs and the drag
/// lane at 1x.
fn titlebar_lane(strip: f32, min: f32, scroll: bool) -> super::TitlebarLane {
    super::TitlebarLane {
        strip,
        arrow: 28.0,
        min,
        drag: super::TITLEBAR_DRAG_LANE,
        floor: super::TITLEBAR_DRAG_LANE_FLOOR,
        scroll,
    }
}

#[test]
fn review_narrow_titlebar_strips_park_tabs_without_panicking() {
    for strip in [0.0, 0.5, 1.0, 1.5, f32::NAN] {
        for scroll in [true, false] {
            let mut state = super::TitlebarStrip::default();
            let lane = titlebar_lane(strip, 80.0, scroll);
            let layout = super::titlebar_tab_layout(2, 1, &lane, &mut state, true);
            assert!(layout.xs.iter().all(Option::is_none));
            assert!(layout.arrow_left.is_none() && layout.arrow_right.is_none());
            assert_eq!(layout.width, 0.0);
        }
    }
}

#[test]
fn review_titlebar_width_preserves_configured_minimum() {
    let mut state = super::TitlebarStrip::default();
    // The drag lane gives up 24 of its 48 so one 600 tab fits between the
    // arrows' 56.
    let lane = titlebar_lane(680.0, 600.0, true);
    let layout = super::titlebar_tab_layout(2, 1, &lane, &mut state, false);
    assert_eq!(layout.width, 600.0);
    assert!(layout.arrow_left.is_some() && layout.arrow_right.is_some());
    assert!(layout.xs[0].is_none());
    assert!(layout.xs[1].is_some());
    assert_eq!(680.0 - (layout.arrow_right.unwrap() + 28.0), 24.0);
    // Only with the lane at its 16 floor does the tab narrow: 666 - 16 - 56.
    let lane = titlebar_lane(666.0, 600.0, true);
    let layout = super::titlebar_tab_layout(2, 1, &lane, &mut state, false);
    assert_eq!(layout.width, 594.0);
    let lane = titlebar_lane(1400.0, 600.0, true);
    let fits = super::titlebar_tab_layout(2, 0, &lane, &mut state, false);
    assert!(fits.width >= 600.0 && fits.last_width >= 600.0);
    assert!(fits.arrow_left.is_none());
}

#[test]
fn narrow_chrome_keeps_active_title_and_separate_controls_reachable() {
    use super::*;
    for scale in [1.0, 1.5, 2.0] {
        for titlebar in [false, true] {
            for bottom in [false, true] {
                let left = if titlebar { 78.0 * scale } else { 0.0 };
                let y = if bottom { 232.0 * scale } else { 0.0 };
                let band = (left, y, 420.0 * scale - left, 28.0 * scale);
                let (menu, plus, reserve) = if titlebar { super::chrome::titlebar_new_tab_controls(band, scale) } else { horizontal_new_tab_controls(band, scale, true) };
                let mut bar = kettle_render::TabBar::hidden();
                bar.height = band.3;
                bar.band = band;
                bar.in_titlebar = titlebar;
                bar.new_tab = plus;
                bar.new_tab_menu = menu;
                for (rect, target) in [
                    (menu, NewTabHoverTarget::Menu),
                    (plus, NewTabHoverTarget::Plus),
                ] {
                    assert!(rect.2 / scale >= 28.0 && rect.3 / scale >= 28.0);
                    // Check the whole target, including each corner.
                    for dx in [0.01, rect.2 - 0.01] {
                        for dy in [0.01, rect.3 - 0.01] {
                            assert!(tab_bar_pointer_region_contains(
                                &bar,
                                rect.0 + dx,
                                rect.1 + dy
                            ));
                            assert_eq!(
                                new_tab_hover_target(&bar, rect.0 + dx, rect.1 + dy),
                                Some(target)
                            );
                        }
                    }
                }
                if titlebar {
                    assert_eq!(plus.0 + plus.2, menu.0);
                    assert_eq!(420.0 * scale - menu.0 - menu.2, 8.0 * scale);
                } else {
                    assert_eq!(plus.0 - menu.0 - menu.2, 4.0 * scale);
                    assert_eq!(420.0 * scale - plus.0 - plus.2, 8.0 * scale);
                }
                assert_eq!(
                    new_tab_hover_target(&bar, plus.0.max(menu.0) + plus.2.max(menu.2) + scale, y + 14.0 * scale),
                    None
                );
                let nodes = tab_accessibility_projection(
                    &bar,
                    &[],
                    false,
                    &kettle_i18n::Translator::default(),
                );
                for rect in [plus, menu] {
                    let expected = accesskit::Rect::new(
                        rect.0 as f64,
                        rect.1 as f64,
                        (rect.0 + rect.2) as f64,
                        (rect.1 + rect.3) as f64,
                    );
                    assert!(
                        nodes
                            .iter()
                            .any(|(_, node)| node.supports_action(accesskit::Action::Click)
                                && node.bounds() == Some(expected))
                    );
                }
                let geometry = super::ctl::tab_bar_geometry_json(&bar, Vec::new());
                for (key, rect) in [("new_tab", plus), ("new_tab_menu", menu)] {
                    assert_eq!(
                        geometry[key],
                        serde_json::json!({"x":rect.0,"y":rect.1,"width":rect.2,"height":rect.3})
                    );
                }
                for n in [1, 2, 9, 40] {
                    for active in [0, n - 1] {
                        let strip = band.2 - reserve;
                        let layout = if titlebar {
                            let lane = TitlebarLane {
                                arrow: band.3,
                                min: 120.0 * scale,
                                drag: TITLEBAR_DRAG_LANE * scale,
                                floor: TITLEBAR_DRAG_LANE_FLOOR * scale,
                                ..titlebar_lane(strip, 0.0, true)
                            };
                            let mut state = TitlebarStrip::default();
                            titlebar_tab_layout(n, active, &lane, &mut state, false)
                        } else {
                            tab_strip_layout(n, active, strip, reserve, band.3, 120.0 * scale, true)
                        };
                        let x = left + layout.xs[active].expect("active tab stays visible");
                        let width = if active + 1 == n {
                            layout.last_width
                        } else {
                            layout.width
                        };
                        assert!(x + width <= menu.0 - 4.0 * scale + 0.01);
                        let content = kettle_render::horizontal_tab_content_layout(
                            (x, y, width, band.3),
                            n > 1,
                            true,
                            0.0,
                            "shell",
                            Some("Cmd+1"),
                            8.0 * scale,
                        );
                        assert!(
                            content.title.2 / scale >= 3.0 * 8.0,
                            "readable title for {n} tabs, active {active}"
                        );
                    }
                }
            }
        }
    }
    let ctl = include_str!("ctl.rs");
    for field in [
        "\"new_tab\": rect_json(bar.new_tab)",
        "\"new_tab_menu\": rect_json(bar.new_tab_menu)",
    ] {
        assert!(
            ctl.contains(field),
            "ui_geometry must serialize the shared control rectangles"
        );
    }
}

#[test]
fn new_tab_tooltips_translate_and_follow_the_live_shortcut() {
    use super::{NewTabHoverTarget, new_tab_tooltip};
    for (language, label, options) in [
        (kettle_i18n::Language::En, "New Tab", "New Tab Options"),
        (
            kettle_i18n::Language::Es,
            "Nueva pestaña",
            "Opciones de nueva pestaña",
        ),
    ] {
        let tr = kettle_i18n::Translator::new(language);
        assert_eq!(
            new_tab_tooltip(Some(NewTabHoverTarget::Plus), &tr, Some("Cmd+T")),
            Some(format!("{label}  Cmd+T"))
        );
        assert_eq!(
            new_tab_tooltip(Some(NewTabHoverTarget::Plus), &tr, Some("Ctrl+N")),
            Some(format!("{label}  Ctrl+N"))
        );
        assert_eq!(
            new_tab_tooltip(Some(NewTabHoverTarget::Plus), &tr, None),
            Some(label.into())
        );
        assert_eq!(
            new_tab_tooltip(Some(NewTabHoverTarget::Menu), &tr, None),
            Some(options.into())
        );
        assert_eq!(new_tab_tooltip(None, &tr, Some("Cmd+T")), None);
    }
}

#[test]
fn new_tab_control_targets_grow_with_zoomed_chrome() {
    for scale in [1.0, 2.0] {
        for height in [28.0, 40.0, 84.0] {
            let band = (78.0 * scale, 0.0, 922.0 * scale, height * scale);
            let (menu, plus, _) = super::horizontal_new_tab_controls(band, scale, true);
            for rect in [menu, plus] {
                assert_eq!(rect.2, height * scale);
                assert_eq!(rect.3, height * scale);
                assert!(rect.2 >= 28.0 * scale);
                assert_eq!(rect.1, band.1);
            }
        }
    }
}

#[test]
fn tab_hints_follow_the_go_to_tab_bindings_on_every_platform() {
    // The hints used to exist only on macOS; Linux tabs showed none although
    // Alt+1..9 switch to them.
    let defaults = kettle_config::keybinds::defaults();
    let expected = if cfg!(target_os = "macos") { "⌘1" } else { "Alt+1" };
    assert_eq!(super::chrome::tab_goto_hint(&defaults, 0).as_deref(), Some(expected));
    assert!(super::chrome::tab_goto_hint(&defaults, 8).is_some());
    assert!(super::chrome::tab_goto_hint(&defaults, 9).is_none());
    // A rebound shortcut is the one shown.
    let parsed =
        kettle_config::Config::parse_text("keybind = ctrl+shift+f2=goto_tab:2\n").keybinds;
    let (trigger, action) = parsed
        .iter()
        .find(|(trigger, action)| {
            **action == Action::GotoTab(1) && trigger.label().contains("F2")
        })
        .unwrap();
    let mut custom = defaults.clone();
    custom.retain(|_, bound| *bound != Action::GotoTab(1));
    custom.insert(*trigger, action.clone());
    let hint = super::chrome::tab_goto_hint(&custom, 1).unwrap();
    assert!(hint.contains("F2"), "{hint}");
    // Unbound: no hint.
    custom.retain(|_, bound| *bound != Action::GotoTab(2));
    assert!(super::chrome::tab_goto_hint(&custom, 2).is_none());
}

/// A macOS title bar, `width` logical px wide at `scale`, with its lane
/// starting after the traffic lights.
fn macos_titlebar_lane(width: f32, scale: f32) -> kettle_render::Rect4 {
    (78.0 * scale, 0.0, (width - 78.0) * scale, 32.0 * scale)
}

/// The macOS titlebar omits the redundant Settings gear, joins `+` and `▾`,
/// and centers its tab cluster with balanced drag space around the window.
#[test]
fn macos_titlebar_omits_settings_gear_and_centers_tabs() {
    use super::chrome::{HorizontalTabGeometry, horizontal_tab_geometry};
    let cfg = kettle_config::Config::default();
    for scale in [1.0, 2.0] {
        for width in [400.0, 640.0, 1000.0, 1280.0] {
            let lane = macos_titlebar_lane(width, scale);
            let window_w = lane.0 + lane.2;
            for tabs in [1, 2, 3, 20] {
                let HorizontalTabGeometry {
                    arrow_rect,
                    plus_rect,
                    settings_rect,
                    lead,
                    layout,
                    ..
                } = horizontal_tab_geometry(lane, scale, (false, true), (tabs, 0), &cfg);
                let (menu, plus, _) = super::chrome::titlebar_new_tab_controls(lane, scale);
                assert_eq!((arrow_rect, plus_rect), (menu, plus));
                assert_eq!(plus.0 + plus.2, menu.0);
                let case = format!("{width}px @{scale}x, {tabs} tabs");
                assert_eq!(settings_rect, (0.0, 0.0, 0.0, 0.0), "{case}: unexpected gear");
                let tab_start = lane.0 + lead;
                for (i, x) in layout.xs.iter().enumerate() {
                    let Some(x) = x else { continue };
                    let w = if i + 1 == tabs {
                        layout.last_width
                    } else {
                        layout.width
                    };
                    assert!(tab_start + x >= lane.0 - 0.01, "{case}");
                    assert!(
                        tab_start + x + w <= plus_rect.0 - super::TITLEBAR_DRAG_LANE_SIDE * scale + 0.01,
                        "{case}: tab {i} overlaps trailing drag reserve"
                    );
                }
                if tabs == 2 && layout.arrow_left.is_none() {
                    let seam = tab_start + layout.xs[1].unwrap();
                    assert!((seam - window_w * 0.5).abs() < 0.01, "{case}: seam {seam}");
                }
            }
            for header in [(false, false), (true, true), (true, false)] {
                let geometry = horizontal_tab_geometry(lane, scale, header, (2, 0), &cfg);
                assert_eq!(geometry.settings_rect, (0.0, 0.0, 0.0, 0.0), "{header:?}");
            }
        }
    }
}

/// Regardless of strip width or overflow, the macOS titlebar never emits a
/// Settings gear and keeps `+ ▾` intact.
#[test]
fn macos_titlebar_never_emits_settings_gear_at_any_width() {
    use super::chrome::horizontal_tab_geometry;
    let cfg = kettle_config::Config::default();
    for scale in [1.0, 2.0] {
        let probe = macos_titlebar_lane(1280.0, scale);
        for tabs in [1_usize, 2, 20] {
            for width in [260.0_f32, 400.0, 640.0, 1280.0] {
                let lane = (probe.0, 0.0, width * scale, probe.3);
                let geometry = horizontal_tab_geometry(lane, scale, (false, true), (tabs, 0), &cfg);
                assert_eq!(geometry.settings_rect, (0.0, 0.0, 0.0, 0.0));
                let (menu, plus_now, _) = super::chrome::titlebar_new_tab_controls(lane, scale);
                assert_eq!(geometry.arrow_rect, menu);
                assert_eq!(geometry.plus_rect, plus_now);
                assert!(plus_now.2 > 0.0 && menu.2 > 0.0);
            }
        }
    }
}

/// Press, hover and release all use the gear's own rect: a press there is
/// not empty title bar (no window drag, no double-click zoom), the pointer
/// hovers it at every corner, and a release opens Settings only when it
/// lands back on the gear.
#[test]
fn macos_titlebar_settings_gear_hit_tests_share_its_rect() {
    use super::*;
    use super::chrome::{horizontal_tab_geometry, settings_button_at, settings_release_action};
    use super::titlebar::empty_titlebar_space;
    let cfg = kettle_config::Config::default();
    for scale in [1.0, 2.0] {
        let lane = macos_titlebar_lane(1280.0, scale);
        let geometry = horizontal_tab_geometry(lane, scale, (false, true), (1, 0), &cfg);
        let mut bar = kettle_render::TabBar::hidden();
        bar.height = lane.3;
        bar.band = lane;
        bar.in_titlebar = true;
        bar.new_tab = geometry.plus_rect;
        bar.new_tab_menu = geometry.arrow_rect;
        assert_eq!(geometry.settings_rect, (0.0, 0.0, 0.0, 0.0));
        bar.settings = (
            geometry.plus_rect.0 - 40.0 * scale,
            0.0,
            32.0 * scale,
            32.0 * scale,
        );
        let gear = bar.settings;
        let (cx, cy) = (gear.0 + gear.2 * 0.5, gear.1 + gear.3 * 0.5);
        assert!(!empty_titlebar_space(&bar, cx, cy), "a press on the gear drags");
        // The gap before `▾` still drags the window.
        assert!(empty_titlebar_space(&bar, gear.0 + gear.2 + 4.0 * scale, cy));
        for dx in [0.01, gear.2 - 0.01] {
            for dy in [0.01, gear.3 - 0.01] {
                assert_eq!(
                    new_tab_hover_target(&bar, gear.0 + dx, gear.1 + dy),
                    Some(NewTabHoverTarget::Settings)
                );
            }
        }
        assert!(tab_bar_pointer_region_contains(&bar, cx, cy));
        assert_eq!(
            settings_release_action(true, &bar, cx, cy),
            Some(Action::OpenSettings)
        );
        // Released off the gear, or never pressed on it: nothing.
        let off = (gear.0 - 2.0 * scale, cy);
        assert_eq!(settings_release_action(true, &bar, off.0, off.1), None);
        assert_eq!(
            settings_release_action(true, &bar, cx, gear.1 + gear.3 + scale),
            None
        );
        assert_eq!(settings_release_action(false, &bar, cx, cy), None);
        // Without a gear the same point is empty title bar again.
        bar.settings = (0.0, 0.0, 0.0, 0.0);
        assert!(!settings_button_at(&bar, cx, cy));
        assert_eq!(settings_release_action(true, &bar, cx, cy), None);
        assert!(empty_titlebar_space(&bar, cx, cy));
    }
}

/// Screen readers find the gear as a "Settings" button, in both languages,
/// at the rect that takes its clicks; ctl reports the same rect.
#[test]
fn macos_titlebar_settings_gear_is_a_named_button_for_accesskit_and_ctl() {
    use super::*;
    use super::chrome::horizontal_tab_geometry;
    let cfg = kettle_config::Config::default();
    let lane = macos_titlebar_lane(1280.0, 2.0);
    let geometry = horizontal_tab_geometry(lane, 2.0, (false, true), (1, 0), &cfg);
    let mut bar = kettle_render::TabBar::hidden();
    bar.height = lane.3;
    bar.band = lane;
    bar.new_tab = geometry.plus_rect;
    bar.new_tab_menu = geometry.arrow_rect;
    bar.settings = (geometry.plus_rect.0 - 80.0, 0.0, 64.0, 64.0);
    let gear = bar.settings;
    let bounds = accesskit::Rect::new(
        gear.0 as f64,
        gear.1 as f64,
        (gear.0 + gear.2) as f64,
        (gear.1 + gear.3) as f64,
    );
    for (language, label) in [
        (kettle_i18n::Language::En, "Settings"),
        (kettle_i18n::Language::Es, "Configuración"),
    ] {
        let tr = kettle_i18n::Translator::new(language);
        let nodes = tab_accessibility_projection(&bar, &[], false, &tr);
        let buttons: Vec<_> = nodes
            .iter()
            .filter(|(_, node)| node.label() == Some(label))
            .collect();
        assert_eq!(buttons.len(), 1, "{label}");
        let node = &buttons[0].1;
        assert_eq!(node.role(), accesskit::Role::Button);
        assert_eq!(node.bounds(), Some(bounds));
        assert!(node.supports_action(accesskit::Action::Click));
        let toolbar = nodes
            .iter()
            .find(|(_, node)| node.role() == accesskit::Role::Toolbar)
            .unwrap();
        assert!(toolbar.1.children().contains(&buttons[0].0));
    }
    let json = super::ctl::tab_bar_geometry_json(&bar, Vec::new());
    assert_eq!(
        json["settings"],
        serde_json::json!({"x":gear.0,"y":gear.1,"width":gear.2,"height":gear.3})
    );
    // No gear, no node.
    bar.settings = (0.0, 0.0, 0.0, 0.0);
    let tr = kettle_i18n::Translator::default();
    let nodes = tab_accessibility_projection(&bar, &[], false, &tr);
    assert!(!nodes.iter().any(|(_, node)| node.label() == Some("Settings")));
}

/// The gear's tooltip names Settings with whatever key opens it: a rebind
/// shows the new key, and an unbound action shows no key at all.
#[test]
fn macos_titlebar_settings_tooltip_follows_the_open_settings_binding() {
    use super::chrome::{NewTabHoverTarget, chrome_button_shortcut, new_tab_tooltip};
    let defaults = kettle_config::keybinds::defaults();
    let default_key = chrome_button_shortcut(&defaults, NewTabHoverTarget::Settings);
    assert_eq!(
        default_key,
        kettle_config::keybinds::ui_hint_label(&defaults, &Action::OpenSettings)
    );
    assert!(default_key.is_some(), "Settings has a default shortcut");
    assert_ne!(
        default_key,
        chrome_button_shortcut(&defaults, NewTabHoverTarget::Plus),
        "the gear must not show the New Tab key"
    );
    let parsed =
        kettle_config::Config::parse_text("keybind = ctrl+shift+f3=open_settings\n").keybinds;
    let (trigger, action) = parsed
        .iter()
        .find(|(trigger, action)| {
            **action == Action::OpenSettings && trigger.label().contains("F3")
        })
        .unwrap();
    let mut custom = defaults.clone();
    custom.retain(|_, bound| *bound != Action::OpenSettings);
    custom.insert(*trigger, action.clone());
    let key = chrome_button_shortcut(&custom, NewTabHoverTarget::Settings).unwrap();
    assert!(key.contains("F3"), "{key}");
    for (language, label) in [
        (kettle_i18n::Language::En, "Settings"),
        (kettle_i18n::Language::Es, "Configuración"),
    ] {
        let tr = kettle_i18n::Translator::new(language);
        assert_eq!(
            new_tab_tooltip(Some(NewTabHoverTarget::Settings), &tr, Some(&key)),
            Some(format!("{label}  {key}"))
        );
        assert_eq!(
            new_tab_tooltip(Some(NewTabHoverTarget::Settings), &tr, None),
            Some(label.into())
        );
    }
    custom.retain(|_, bound| *bound != Action::OpenSettings);
    assert_eq!(
        chrome_button_shortcut(&custom, NewTabHoverTarget::Settings),
        None
    );
}

/// Leaving the window or losing focus drops the gear's hover and press, so
/// it never stays lit and a later release elsewhere never opens Settings.
/// The rest of the strip's buttons let go the same way.
#[test]
fn leaving_the_window_or_losing_focus_forgets_the_settings_gear() {
    let lit = || {
        let mut ws = crate::window_state::WindowState::new(0, crate::mux::Mux::new());
        ws.hovered_settings = true;
        ws.pressed_settings = true;
        ws.hovered_new_tab = true;
        ws.pressed_new_tab = true;
        ws.hovered_new_tab_menu = true;
        ws.pressed_new_tab_menu = true;
        ws.hovered_search = true;
        ws.pressed_search = true;
        ws.hovered_close_idx = Some(0);
        ws.hovered_tab_idx = Some(0);
        ws
    };
    let mut focus_lost = lit();
    focus_lost.release_titlebar_buttons();
    assert!(!focus_lost.hovered_settings && !focus_lost.pressed_settings);
    assert!(!focus_lost.pressed_new_tab && !focus_lost.pressed_new_tab_menu);
    assert!(!focus_lost.hovered_search && !focus_lost.pressed_search);
    let mut left = lit();
    left.leave_tab_bar();
    assert!(!left.hovered_settings && !left.pressed_settings);
    assert!(!left.hovered_search && !left.pressed_search);
    assert!(!left.hovered_new_tab && !left.pressed_new_tab);
    assert!(!left.hovered_new_tab_menu && !left.pressed_new_tab_menu);
    assert_eq!((left.hovered_close_idx, left.hovered_tab_idx), (None, None));
}

/// A screen reader's click on the gear runs OpenSettings, the action
/// Cmd+, runs; New tab keeps its own action and a tab is not a button.
#[test]
fn a_screen_reader_click_on_the_settings_gear_opens_settings() {
    use super::chrome::horizontal_tab_geometry;
    use super::*;
    let cfg = kettle_config::Config::default();
    let lane = macos_titlebar_lane(1280.0, 2.0);
    let geometry = horizontal_tab_geometry(lane, 2.0, (false, true), (1, 0), &cfg);
    let mut bar = kettle_render::TabBar::hidden();
    bar.height = lane.3;
    bar.band = lane;
    bar.new_tab = geometry.plus_rect;
    bar.new_tab_menu = geometry.arrow_rect;
    bar.settings = (geometry.plus_rect.0 - 80.0, 0.0, 64.0, 64.0);
    let tr = kettle_i18n::Translator::default();
    let nodes = tab_accessibility_projection(&bar, &[7], false, &tr);
    let action_of = |label: &str| {
        let (id, _) = nodes
            .iter()
            .find(|(_, node)| node.label() == Some(label))
            .unwrap_or_else(|| panic!("no {label} node"));
        tab_button_action(*id)
    };
    assert_eq!(action_of("Settings"), Some(Action::OpenSettings));
    assert_eq!(action_of("New Tab"), Some(Action::NewTab));
    assert_eq!(tab_button_action(accessibility_tab_id(7, false)), None);
}

/// A tab torn off a macOS title bar is held by its pointer in the centered
/// lone tab the new window paints, clearing the symmetric split drag lanes.
#[test]
fn a_tab_torn_off_a_macos_title_bar_is_held_in_the_centered_lone_tab() {
    use super::chrome::{horizontal_tab_geometry, titlebar_tear_off_grab_x};
    let cfg = kettle_config::Config::default();
    let buttons = crate::window_buttons::ButtonLayout {
        left: Vec::new(),
        right: Vec::new(),
    };
    for scale in [1.0_f32, 2.0] {
        for width in (500..=660).step_by(4).map(|w| w as f32).chain([1280.0]) {
            let band = macos_titlebar_lane(width, scale);
            let case = format!("{width}pt @{scale}x");
            let g = horizontal_tab_geometry(band, scale, (false, true), (1, 0), &cfg);
            assert_eq!(g.settings_rect, (0.0, 0.0, 0.0, 0.0), "{case}");
            let in_tab = f64::from(32.0 * scale);
            let grab = titlebar_tear_off_grab_x(&cfg, band, (false, true), scale, &buttons, in_tab);
            let x = (grab - in_tab) as f32;
            let tab_w =
                super::chrome::tear_off_destination_tab(&cfg, band, (false, true), scale, &buttons)
                    .2;
            assert_eq!(x, band.0 + g.lead, "{case}: the grip counts from the tab's start");
            assert!(tab_w >= cfg.tab_min_width * scale, "{case}: tab {tab_w} px wide");
            assert!((x + tab_w * 0.5 - width * scale * 0.5).abs() < 0.01, "{case}");
            assert!(
                g.plus_rect.0 - (x + tab_w) >= super::TITLEBAR_DRAG_LANE_SIDE * scale - 0.01,
                "{case}: the held tab ends at {} too close to + at {}",
                x + tab_w,
                g.plus_rect.0
            );
        }
    }
}

/// With Settings open, a primary press on the gear goes to the gear, not
/// to Settings' close-on-outside-press, so its release does what Cmd+,
/// does. Settings keeps the press while it edits text or captures a key,
/// and anywhere off the gear.
#[test]
fn the_settings_gear_takes_a_press_ahead_of_open_settings() {
    use super::chrome::settings_gear_takes_press_over_settings as takes;
    let open = crate::settings::SettingsNav::default();
    assert!(takes(Some(&open), false, true, true));
    assert!(!takes(Some(&open), false, true, false), "off the gear");
    assert!(!takes(Some(&open), false, false, true), "a middle press");
    assert!(!takes(Some(&open), true, true, true), "editing a field");
    let capturing = crate::settings::SettingsNav {
        capturing: true,
        ..Default::default()
    };
    assert!(!takes(Some(&capturing), false, true, true), "capturing a key");
    assert!(!takes(None, false, true, true), "Settings closed");
}

/// The strip of a macOS title bar `width` pt wide at `scale` with one tab:
/// its joined `+ ▾` controls, as press, release and hover read them.
fn macos_titlebar_strip(width: f32, scale: f32) -> kettle_render::TabBar {
    let cfg = kettle_config::Config::default();
    let lane = macos_titlebar_lane(width, scale);
    let geometry =
        super::chrome::horizontal_tab_geometry(lane, scale, (false, true), (1, 0), &cfg);
    let mut bar = kettle_render::TabBar::hidden();
    bar.height = lane.3;
    bar.band = lane;
    bar.in_titlebar = true;
    bar.new_tab = geometry.plus_rect;
    bar.new_tab_menu = geometry.arrow_rect;
    bar.settings = geometry.settings_rect;
    bar
}

fn macos_titlebar_strip_with_gear(width: f32, scale: f32) -> kettle_render::TabBar {
    let mut bar = macos_titlebar_strip(width, scale);
    bar.settings = (
        bar.new_tab.0 - 40.0 * scale,
        bar.band.1,
        32.0 * scale,
        32.0 * scale,
    );
    bar
}

fn centre_of(rect: kettle_render::Rect4) -> (f32, f32) {
    (rect.0 + rect.2 * 0.5, rect.1 + rect.3 * 0.5)
}

fn point_at(ws: &mut crate::window_state::WindowState, (x, y): (f32, f32)) {
    ws.cursor = winit::dpi::PhysicalPosition::new(f64::from(x), f64::from(y));
}

/// A primary press on the gear arms it and a release back on it opens
/// Settings; this is the path native and ctl presses and releases share.
/// A middle press is the gear's but arms nothing, a press elsewhere is not
/// the gear's, a release off the gear opens nothing, and a release with no
/// press goes on to the rest of the window.
#[test]
fn a_press_then_release_on_the_settings_gear_opens_settings() {
    use super::chrome::{press_settings_gear, release_settings_gear};
    for scale in [1.0, 2.0] {
        let strip = || macos_titlebar_strip_with_gear(1280.0, scale);
        let bar = strip();
        let gear = centre_of(bar.settings);
        let mut ws = crate::window_state::WindowState::new(0, crate::mux::Mux::new());
        assert_eq!(release_settings_gear(&mut ws, |_| strip()), None);
        assert!(press_settings_gear(&mut ws, &bar, gear, 1), "a middle press");
        assert!(!ws.pressed_settings, "a middle press arms the gear");
        assert!(!press_settings_gear(&mut ws, &bar, centre_of(bar.new_tab_menu), 0));
        assert!(!ws.pressed_settings);
        // Press, release on the gear: Settings, and the gesture is over.
        ws.held_buttons.pressed(0, None, (0, 0));
        assert!(press_settings_gear(&mut ws, &bar, gear, 0));
        assert!(ws.pressed_settings);
        point_at(&mut ws, gear);
        assert_eq!(
            release_settings_gear(&mut ws, |_| strip()),
            Some(Some(Action::OpenSettings))
        );
        assert!(!ws.pressed_settings);
        assert_eq!(ws.held_buttons.dragging(), None, "the gear's press still held");
        assert_eq!(release_settings_gear(&mut ws, |_| strip()), None);
        // Press, drag off, release: the release is the gear's, but it opens
        // nothing.
        assert!(press_settings_gear(&mut ws, &bar, gear, 0));
        point_at(&mut ws, (bar.settings.0 - 2.0 * scale, gear.1));
        assert_eq!(release_settings_gear(&mut ws, |_| strip()), Some(None));
        assert!(!ws.pressed_settings);
    }
}

/// With Settings open, a primary press on the gear arms it instead of
/// closing Settings, so its release reopens Settings as Cmd+, does.
#[test]
fn with_settings_open_a_press_on_the_gear_arms_it() {
    use super::chrome::{arm_settings_gear_over_settings, release_settings_gear};
    let strip = || macos_titlebar_strip_with_gear(1280.0, 2.0);
    let bar = strip();
    let gear = centre_of(bar.settings);
    let mut ws = crate::window_state::WindowState::new(0, crate::mux::Mux::new());
    point_at(&mut ws, gear);
    assert!(!arm_settings_gear_over_settings(&mut ws, &bar, 0), "Settings closed");
    ws.settings_nav = Some(crate::settings::SettingsNav::default());
    assert!(!arm_settings_gear_over_settings(&mut ws, &bar, 1), "a middle press");
    assert!(!ws.pressed_settings);
    point_at(&mut ws, centre_of(bar.new_tab));
    assert!(!arm_settings_gear_over_settings(&mut ws, &bar, 0), "off the gear");
    assert!(!ws.pressed_settings);
    point_at(&mut ws, gear);
    assert!(arm_settings_gear_over_settings(&mut ws, &bar, 0));
    assert!(ws.pressed_settings);
    assert_eq!(
        release_settings_gear(&mut ws, |_| strip()),
        Some(Some(Action::OpenSettings))
    );
}

/// The gear's hover is part of the strip's hover: moving onto or off the
/// gear alone changes it, which redraws the strip, and the gear is a
/// pointer target like `▾` and `+`.
#[test]
fn moving_onto_or_off_the_settings_gear_changes_the_tab_bar_hover() {
    use super::chrome::{NewTabHoverTarget, hover_tab_bar};
    let bar = macos_titlebar_strip_with_gear(1280.0, 1.0);
    let mut ws = crate::window_state::WindowState::new(0, crate::mux::Mux::new());
    let gear = centre_of(bar.settings);
    point_at(&mut ws, gear);
    assert_eq!(
        hover_tab_bar(&mut ws, &bar),
        (Some(NewTabHoverTarget::Settings), true)
    );
    assert!(ws.hovered_settings && !ws.hovered_new_tab_menu && !ws.hovered_new_tab);
    assert_eq!(
        hover_tab_bar(&mut ws, &bar),
        (Some(NewTabHoverTarget::Settings), false),
        "no move, no redraw"
    );
    // Off the gear into the gap before `▾`: only the gear's hover changes.
    point_at(&mut ws, (bar.settings.0 + bar.settings.2 + 2.0, gear.1));
    assert_eq!(hover_tab_bar(&mut ws, &bar), (None, true));
    assert!(!ws.hovered_settings);
    point_at(&mut ws, centre_of(bar.new_tab_menu));
    assert_eq!(
        hover_tab_bar(&mut ws, &bar),
        (Some(NewTabHoverTarget::Menu), true)
    );
    point_at(&mut ws, gear);
    assert_eq!(
        hover_tab_bar(&mut ws, &bar),
        (Some(NewTabHoverTarget::Settings), true)
    );
    assert!(ws.hovered_settings && !ws.hovered_new_tab_menu);
}
/// A modal that owns the pointer takes every press on the strip under it,
/// so the strip shows no hover there: no tab fill, no `✕` chip, no button
/// hover, and with them no hand cursor or tooltip. Opening one clears the
/// hover already shown although the pointer has not moved. Over open
/// Settings the gear still takes a press, so it keeps its hover, until
/// Settings edits text or a dialog opens over it.
#[test]
fn the_strip_under_a_modal_shows_no_hover() {
    use super::chrome::{NewTabHoverTarget, hover_tab_bar};
    let mut bar = macos_titlebar_strip_with_gear(1280.0, 1.0);
    let h = bar.height;
    bar.segments.push(kettle_render::TabSeg {
        idx: 0,
        rect: (300.0, 0.0, 200.0, h),
        title_rect: (308.0, 0.0, 160.0, h),
        hint: None,
        close: (500.0 - h, 0.0, h, h),
        title: "one".into(),
        path: None,
        active: true,
        activity: kettle_render::TabActivity::Normal,
    });
    bar.hovered_tab_idx = Some(0);
    let close = centre_of(bar.segments[0].close);
    let gear = centre_of(bar.settings);
    let mut ws = crate::window_state::WindowState::new(0, crate::mux::Mux::new());
    point_at(&mut ws, close);
    assert_eq!(hover_tab_bar(&mut ws, &bar), (None, true));
    assert_eq!((ws.hovered_tab_idx, ws.hovered_close_idx), (Some(0), Some(0)));

    let strip_hover = |ws: &crate::window_state::WindowState| {
        super::chrome::tab_bar_hover(ws) != (None, None, false, false, false, false, false, None)
    };
    fn dialog() -> super::ConfirmDialogState {
        super::ConfirmDialogState {
            heading: String::new(),
            body: String::new(),
            buttons: vec![super::ConfirmButton::Cancel],
            focus_idx: 0,
            on_confirm: super::ConfirmAction::ClosePane(1),
            scroll: 0,
            armed_press: None,
            space_pressed: None,
            paste: None,
            dont_ask_again: None,
        }
    }
    type Open = fn(&mut crate::window_state::WindowState);
    let modals: [(&str, Open); 4] = [
        ("palette", |ws| {
            ws.palette_input = Some((crate::text_editor::TextEditor::default(), 0));
        }),
        ("hint mode", |ws| ws.hint_state = Some((Vec::new(), String::new()))),
        ("Settings", |ws| {
            ws.settings_nav = Some(crate::settings::SettingsNav::default());
        }),
        ("a confirmation", |ws| ws.confirm_dialog = Some(dialog())),
    ];
    for (name, open) in modals {
        let mut ws = crate::window_state::WindowState::new(0, crate::mux::Mux::new());
        point_at(&mut ws, close);
        hover_tab_bar(&mut ws, &bar);
        assert!(strip_hover(&ws), "{name}: hovered before it opens");
        open(&mut ws);
        assert_eq!(hover_tab_bar(&mut ws, &bar), (None, true), "{name}");
        assert!(!strip_hover(&ws), "{name}: the hover shown is cleared");
        for button in [bar.new_tab, bar.new_tab_menu] {
            point_at(&mut ws, centre_of(button));
            assert_eq!(hover_tab_bar(&mut ws, &bar), (None, false), "{name}");
            assert!(!strip_hover(&ws), "{name}");
        }
    }

    // The gear over open Settings takes a press, so it keeps its hover.
    let mut ws = crate::window_state::WindowState::new(0, crate::mux::Mux::new());
    ws.settings_nav = Some(crate::settings::SettingsNav::default());
    point_at(&mut ws, gear);
    assert_eq!(
        hover_tab_bar(&mut ws, &bar),
        (Some(NewTabHoverTarget::Settings), true)
    );
    // While Settings edits text, or a dialog sits over it, Settings keeps
    // the press.
    ws.settings_text_edit = Some(crate::settings::SettingsTextEdit {
        key: "background-image",
        buf: crate::text_editor::TextEditor::default(),
    });
    assert_eq!(hover_tab_bar(&mut ws, &bar), (None, true));
    assert!(!ws.hovered_settings);
    ws.settings_text_edit = None;
    ws.confirm_dialog = Some(dialog());
    assert_eq!(hover_tab_bar(&mut ws, &bar), (None, false));
    ws.confirm_dialog = None;
    assert_eq!(
        hover_tab_bar(&mut ws, &bar),
        (Some(NewTabHoverTarget::Settings), true)
    );
}

/// The rest of the chrome follows the same rule: the tab prelight and the
/// lone tab's `✕` reveal the strip paints, the GNOME window controls, and
/// the hand cursor over a window control or a toast all read the pointer
/// only while no modal owns it.
#[test]
fn chrome_under_a_modal_reads_no_pointer() {
    let src = super::production_source()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    for needle in [
        "fn chrome_pointer(ws: &WindowState) -> Option<(f32, f32)> { ws.native_pointer .filter(|_| !modal_owns_pointer(ws)) .map(|p| (p.x as f32, p.y as f32)) }",
        "let hovered = chrome_pointer(ws).is_some_and(|(x, y)| rect_contains(rect, x, y));",
        ".find(|s| chrome_pointer(ws).is_some_and(|(x, y)| rect_contains(s.rect, x, y)))",
        "ws.window.as_ref().is_some_and(|w| w.is_maximized()), chrome_pointer(ws), ws.pressed_window_control,",
        "let modal = self.pointer_modal_open(ws); let control_hover = window_control_at(&bar, cursor_x, cursor_y).filter(|_| !modal);",
        ".chain(self.update_toast_projection(ws)) .filter(|_| !modal) .find_map(|toast| {",
        "fn pointer_modal_open(&self, ws: &WindowState) -> bool { modal_owns_pointer(ws) }",
    ] {
        assert!(src.contains(needle), "{needle}");
    }
}

#[test]
fn compact_header_controls_join_plus_then_menu() {
    let cfg = kettle_config::Config::default();
    for scale in [1.0, 2.0] {
        let lane = macos_titlebar_lane(1280.0, scale);
        let geometry = super::chrome::horizontal_tab_geometry(lane, scale, (false, true), (1, 0), &cfg);
        let plus = geometry.plus_rect;
        let menu = geometry.arrow_rect;
        assert_eq!(plus.0 + plus.2, menu.0);
        assert_eq!(menu.2, 28.0 * scale);
        assert_eq!(geometry.settings_rect, (0.0, 0.0, 0.0, 0.0));
    }
}

#[test]
fn compact_header_accessible_names_follow_tooltips_and_screen_order() {
    use super::*;
    let mut bar = macos_titlebar_strip(1280.0, 1.0);
    // Verify accessible ordering when settings, new_tab, and menu are populated.
    bar.new_tab = (1212.0, 0.0, 32.0, 32.0);
    bar.new_tab_menu = (1244.0, 0.0, 28.0, 32.0);
    bar.settings = (1172.0, 0.0, 32.0, 32.0);
    for language in [kettle_i18n::Language::En, kettle_i18n::Language::Es] {
        let tr = kettle_i18n::Translator::new(language);
        let nodes = tab_accessibility_projection(&bar, &[], false, &tr);
        let list = nodes.iter().find(|(_, n)| n.role() == accesskit::Role::Toolbar).unwrap();
        let labels: Vec<_> = list.1.children().iter().filter_map(|id| nodes.iter().find(|(node, _)| node == id)).map(|(_, n)| n.label().unwrap()).collect();
        assert_eq!(labels, [tr.text(kettle_i18n::Text::SettingsA11yTitle), tr.text(kettle_i18n::Text::MenuNewTab), tr.text(kettle_i18n::Text::TabNewOptions)]);
    }
}


/// A tab torn off a title bar is held at its grip into the destination's
/// centered lone tab, which clears the left and right drag lanes; the grip
/// stays inside it.
#[test]
fn compact_header_tearoff_clamps_grip_to_actual_destination() {
    use super::chrome::{tear_off_destination_tab, titlebar_tear_off_grab_x};
    let cfg = kettle_config::Config::default();
    let buttons = crate::window_buttons::ButtonLayout::default();
    for scale in [1.0, 2.0] {
        for width in [640.0, 1280.0] {
            let band = macos_titlebar_lane(width, scale);
            let geometry = super::chrome::horizontal_tab_geometry(band, scale, (false, true), (1, 0), &cfg);
            let tab = tear_off_destination_tab(&cfg, band, (false, true), scale, &buttons);
            assert_eq!(tab.0, band.0 + geometry.lead);
            assert_eq!(tab.2, geometry.strip);
            for offset in [-1.0, 32.0, 270.0, 100_000.0] {
                let grip = titlebar_tear_off_grab_x(&cfg, band, (false, true), scale, &buttons, offset);
                if offset == 32.0 { assert_eq!(grip, f64::from(tab.0) + 32.0); }
                assert!(grip >= f64::from(tab.0 + 8.0 * scale));
                assert!(grip <= f64::from(tab.0 + tab.2 - 8.0 * scale));
            }
        }
    }
}

#[test]
fn compact_header_divider_is_menu_control_and_gaps_remain_draggable() {
    use super::*;
    let bar = macos_titlebar_strip(1280.0, 1.0);
    let x = bar.new_tab_menu.0;
    assert_eq!(new_tab_hover_target(&bar, x - 0.01, 16.0), Some(NewTabHoverTarget::Plus));
    assert_eq!(new_tab_hover_target(&bar, x, 16.0), Some(NewTabHoverTarget::Menu));
    assert!(titlebar_control_at(&bar, x, 16.0));
    assert!(!empty_titlebar_space(&bar, x, 16.0));
    assert_eq!(bar.settings, (0.0, 0.0, 0.0, 0.0));
    assert!(empty_titlebar_space(&bar, bar.band.0 + 4.0, 16.0));
    assert!(empty_titlebar_space(&bar, bar.new_tab.0 - 12.0, 16.0));
}

/// Plain strips keep their full-width-aligned layout; the GNOME header's
/// tabs split what its `+`, Find, `≡` and the drag lane leave evenly.
#[test]
fn compact_header_preserves_plain_geometry_and_splits_gnome_tabs_evenly() {
    use super::chrome::*;
    let cfg = kettle_config::Config::default();
    for scale in [1.0, 1.5, 2.0] {
        let plain = horizontal_tab_geometry((0.0, 0.0, 1280.0 * scale, 32.0 * scale), scale, (false, false), (1, 0), &cfg);
        assert_eq!(plain.plus_rect, (1240.0 * scale, 0.0, 32.0 * scale, 32.0 * scale));
        assert_eq!(plain.arrow_rect, (1204.0 * scale, 0.0, 32.0 * scale, 32.0 * scale));
        assert_eq!(plain.layout.last_width, 1200.0 * scale);
        let gnome = horizontal_tab_geometry((0.0, 0.0, 1280.0 * scale, 46.0 * scale), scale, (true, true), (3, 0), &cfg);
        assert_eq!(gnome.plus_rect, (7.0 * scale, 6.0 * scale, 34.0 * scale, 34.0 * scale));
        assert_eq!(gnome.split_menu_rect, (41.0 * scale, 6.0 * scale, 22.0 * scale, 34.0 * scale));
        assert_eq!(gnome.arrow_rect, (1239.0 * scale, 6.0 * scale, 34.0 * scale, 34.0 * scale));
        assert_eq!(gnome.search_rect, (1199.0 * scale, 6.0 * scale, 34.0 * scale, 34.0 * scale));
        // 1280 less the 69-point lead (+ plus split chevron), the 87-point
        // trail and the 48-point drag lane, in three.
        let tab_w = (1076.0 / 3.0) * scale;
        assert!((gnome.layout.width - tab_w).abs() < 0.01);
        assert_eq!(gnome.layout.last_width, gnome.layout.width);
        for (i, x) in gnome.layout.xs.iter().enumerate() {
            assert!((x.unwrap() - i as f32 * tab_w).abs() < 0.01);
        }
    }
}

#[test]
fn compact_header_ax_popup_shortcuts_and_all_layout_orders() {
    use super::*;
    let mut bar = macos_titlebar_strip_with_gear(1280.0, 1.0);
    let tr = kettle_i18n::Translator::default();
    let bindings = kettle_config::keybinds::defaults();
    // Default hints are the same live values used by tooltips.
    for target in [NewTabHoverTarget::Plus, NewTabHoverTarget::Settings] {
        assert!(chrome::chrome_button_shortcut(&bindings, target).is_some());
    }
    bar.new_tab_shortcut = Some("Cmd+Y".into());
    bar.settings_shortcut = Some("Cmd+U".into());
    let nodes = tab_accessibility_projection(&bar, &[], false, &tr);
    let node = |id| &nodes.iter().find(|(n, _)| *n == id).unwrap().1;
    assert_eq!(node(ACCESSIBILITY_TAB_NEW_ID).description(), Some("Cmd+Y"));
    assert_eq!(node(ACCESSIBILITY_TAB_SETTINGS_ID).description(), Some("Cmd+U"));
    bar.new_tab_menu_open = true;
    let open_nodes = tab_accessibility_projection(&bar, &[], false, &tr);
    let menu = &open_nodes.iter().find(|(id, _)| *id == ACCESSIBILITY_TAB_MENU_ID).unwrap().1;
    assert_eq!(menu.has_popup(), Some(accesskit::HasPopup::Menu));
    assert_eq!(menu.is_expanded(), Some(true));
    if cfg!(target_os = "macos") {
        assert_eq!(menu.role(), accesskit::Role::ComboBox);
        assert_eq!(menu.toggled(), Some(accesskit::Toggled::True));
    }
    bar.new_tab_shortcut = None;
    bar.settings_shortcut = None;
    bar.new_tab_menu_open = false;
    let nodes = tab_accessibility_projection(&bar, &[], false, &tr);
    assert_eq!(nodes.iter().find(|(id, _)| *id == ACCESSIBILITY_TAB_NEW_ID).unwrap().1.description(), None);
    assert_eq!(nodes.iter().find(|(id, _)| *id == ACCESSIBILITY_TAB_MENU_ID).unwrap().1.is_expanded(), Some(false));
    for linux in [false, true] {
        bar.in_titlebar = linux;
        bar.linux_header = linux;
        bar.settings = (0.0, 0.0, 0.0, 0.0);
        bar.new_tab = if linux { (7.0, 0.0, 34.0, 34.0) } else { (1240.0, 0.0, 32.0, 32.0) };
        bar.new_tab_menu = (1200.0, 0.0, 32.0, 32.0);
        bar.search = if linux { (1160.0, 0.0, 34.0, 34.0) } else { (0.0, 0.0, 0.0, 0.0) };
        let nodes = tab_accessibility_projection(&bar, &[], false, &tr);
        let list = nodes.iter().find(|(_, n)| n.role() == accesskit::Role::Toolbar).unwrap();
        let expected = if linux { vec![ACCESSIBILITY_TAB_NEW_ID, ACCESSIBILITY_HEADER_FIND_ID, ACCESSIBILITY_TAB_MENU_ID] } else { vec![ACCESSIBILITY_TAB_MENU_ID, ACCESSIBILITY_TAB_NEW_ID] };
        assert_eq!(list.1.children(), expected);
        if linux { assert_eq!(nodes.iter().find(|(id, _)| *id == ACCESSIBILITY_TAB_MENU_ID).unwrap().1.label(), Some(tr.text(kettle_i18n::Text::A11yMainMenu))); }
    }
}

#[test]
fn compact_header_shortcut_descriptions_follow_rebinds_and_unbinds() {
    use super::chrome::{chrome_button_description, NewTabHoverTarget};
    let parsed = kettle_config::Config::parse_text("keybind = ctrl+shift+f2=new_tab\nkeybind = ctrl+shift+f3=open_settings\n").keybinds;
    for language in [kettle_i18n::Language::En, kettle_i18n::Language::Es] {
        let tr = kettle_i18n::Translator::new(language);
        for (action, target, key) in [(Action::NewTab, NewTabHoverTarget::Plus, "F2"), (Action::OpenSettings, NewTabHoverTarget::Settings, "F3")] {
            let (trigger, _) = parsed.iter().find(|(trigger, bound)| **bound == action && trigger.label().contains(key)).unwrap();
            let mut bindings = kettle_config::keybinds::defaults();
            bindings.retain(|_, bound| *bound != action);
            bindings.insert(*trigger, action.clone());
            let description = chrome_button_description(&bindings, target, &tr).unwrap();
            assert!(description.contains(key));
            assert_eq!(description, trigger.spoken_label(cfg!(target_os = "macos"), &tr));
            bindings.retain(|_, bound| *bound != action);
            assert_eq!(chrome_button_description(&bindings, target, &tr), None);
        }
    }
}

#[test]
fn compact_header_sweep_keeps_controls_tabs_and_fullscreen_drag_space_disjoint() {
    use super::*;
    let cfg = kettle_config::Config::default();
    for scale in [1.0, 1.5, 2.0] {
        for width in [400.0, 640.0, 1000.0, 1280.0] {
            for fullscreen in [false, true] {
                let left = if fullscreen { 0.0 } else { 78.0 * scale };
                let lane = (left, 0.0, width * scale - left, 32.0 * scale);
                for count in [1, 2, 3, 20] {
                    for active in [0, count - 1] {
                        let g = chrome::horizontal_tab_geometry(lane, scale, (false, true), (count, active), &cfg);
                        assert!(g.layout.xs[active].is_some());
                        assert_eq!(g.plus_rect.0 + g.plus_rect.2, g.arrow_rect.0);
                        assert_eq!(g.settings_rect, (0.0, 0.0, 0.0, 0.0));
                        let controls = g.plus_rect.0;
                        let mut end = lane.0 + g.lead;
                        for (i, x) in g.layout.xs.iter().enumerate() {
                            let Some(x) = x else { continue };
                            let w = if i + 1 == count { g.layout.last_width } else { g.layout.width };
                            assert!(lane.0 + g.lead + x + 0.01 >= end, "{width} @{scale}, {count} tabs, fullscreen={fullscreen}: {} < {end}", lane.0 + g.lead + x);
                            end = lane.0 + g.lead + x + w;
                            assert!(end + super::TITLEBAR_DRAG_LANE_SIDE_FLOOR * scale <= controls + 0.01);
                            assert!(w >= cfg.tab_min_width * scale || g.layout.arrow_left.is_some());
                        }
                        if count == 1 {
                            assert_eq!(g.layout.xs[0], Some(0.0));
                        }
                        if count == 2 && g.layout.arrow_left.is_none() {
                            let seam = lane.0 + g.lead + g.layout.xs[1].unwrap();
                            assert!((seam - width * scale * 0.5).abs() < 0.01);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn compact_header_open_popup_has_no_inert_background_actions_and_can_dismiss() {
    use super::*;
    let mut bar = macos_titlebar_strip(1280.0, 1.0);
    bar.new_tab_menu_open = true;
    bar.segments.push(kettle_render::TabSeg {
        idx: 0, rect: (560.0, 0.0, 160.0, 32.0), title_rect: (592.0, 0.0, 96.0, 32.0),
        close: (688.0, 0.0, 32.0, 32.0), title: "fixture".into(), path: None,
        hint: None, active: true, activity: kettle_render::TabActivity::Normal,
    });
    let tr = kettle_i18n::Translator::default();
    let nodes = tab_accessibility_projection(&bar, &[7], false, &tr);
    // The open menu's button alone, in the toolbar; no tab list.
    assert_eq!(nodes.len(), 2);
    let list = nodes.iter().find(|(_, n)| n.role() == accesskit::Role::Toolbar).unwrap();
    assert_eq!(list.1.children(), [ACCESSIBILITY_TAB_MENU_ID]);
    let mut ws = crate::window_state::WindowState::new(0, crate::mux::Mux::new());
    ws.context_menu = Some(ContextMenuState {
        origin: MenuOrigin::NewTab { compact: true },
        anchor: (0.0, 32.0), anchor_scale: 1.0, items: Vec::new(),
        highlight: 0, drill_stack: Vec::new(), scroll_offset: 0,
        typeahead_buf: String::new(), typeahead_until: None,
    });
    let mut request = accesskit::ActionRequest { action: accesskit::Action::Click, target_tree: accesskit::TreeId::ROOT, target_node: ACCESSIBILITY_TAB_NEW_ID, data: None };
    assert!(!accessibility::dismiss_launcher_menu_accessibility(&mut ws, &request));
    request.target_node = ACCESSIBILITY_TAB_MENU_ID;
    assert!(accessibility::dismiss_launcher_menu_accessibility(&mut ws, &request));
    assert!(ws.context_menu.is_none());
    assert!(!accessibility::dismiss_launcher_menu_accessibility(&mut ws, &request));
}

/// Right-to-left and wide titles fit a lone macOS tab's title lane, resting
/// and hovered, with no shortcut hint.
#[test]
fn compact_header_rtl_and_wide_literal_titles_fit_the_lone_tab() {
    let cfg = kettle_config::Config::default();
    let lane = macos_titlebar_lane(1280.0, 1.0);
    let g = super::chrome::horizontal_tab_geometry(lane, 1.0, (false, true), (1, 0), &cfg);
    let rect = (lane.0, 0.0, g.layout.last_width, lane.3);
    for title in ["שלום עולם", "مرحبا", "目录窗口", "abc שלום"] {
        for hovered in [false, true] {
            let content = kettle_render::hover_close_tab_content_layout(rect, hovered, true, 0.0, title, 8.0);
            assert!(content.hint.is_none());
            assert_eq!(kettle_render::fit_tab_segment_title(title, None, 0, "{title}", content.title.2, 8.0), title);
        }
    }
}

/// The 6.0 render check: in the macOS title bar, hovering the only tab
/// moved its title about 20 px left as the close button appeared. The title
/// lane, and so the title, is the same at rest and on hover at every window
/// width and scale, and stays centred on the tab where the resting title
/// sat; only the hovered tab gets the button, after the lane.
#[test]
fn a_lone_macos_tabs_title_holds_still_when_hover_shows_its_close_button() {
    let cfg = kettle_config::Config::default();
    assert!(cfg.close_button_on_tab);
    for scale in [1.0, 2.0] {
        for width in [400.0, 640.0, 1280.0, 1920.0] {
            let lane = macos_titlebar_lane(width, scale);
            let g = super::chrome::horizontal_tab_geometry(lane, scale, (false, true), (1, 0), &cfg);
            let rect = (lane.0 + g.lead + g.layout.xs[0].unwrap(), lane.1, g.layout.last_width, lane.3);
            let cell = (8.0 * scale, 16.0 * scale);
            for title in ["shell", "~/Repos/kettle", "目录窗口"] {
                let context = format!("scale {scale} width {width} {title:?}");
                let rest = kettle_render::hover_close_tab_content_layout(rect, false, true, 0.0, title, cell.0);
                let hover = kettle_render::hover_close_tab_content_layout(rect, true, true, 0.0, title, cell.0);
                assert_eq!(rest.title, hover.title, "{context}");
                let text = title.chars().map(|c| if c.is_ascii() { 1.0 } else { 2.0 }).sum::<f32>() * cell.0;
                assert!(text <= rest.title.2, "{context}: the title fits");
                let origin = |lane: kettle_render::Rect4| lane.0 + ((lane.2 - text) * 0.5).max(0.0);
                assert_eq!(origin(rest.title), origin(hover.title), "{context}");
                assert!(
                    (origin(rest.title) + text * 0.5 - (rect.0 + rect.2 * 0.5)).abs() < 1e-3,
                    "{context}: centred on the tab"
                );
                assert_eq!(rest.close.2, 0.0, "{context}");
                assert!(hover.close.2 > 0.0 && hover.title.0 + hover.title.2 <= hover.close.0, "{context}");
                assert_eq!(hover.close.0 + hover.close.2, rect.0 + rect.2, "{context}");
            }
        }
    }
}

/// Should 6 of the 6.0 UI review: the strip's tooltips showed the moment the
/// pointer arrived. A tooltip now waits for the pointer to rest on its
/// button, shows at once on the next button while tooltips are warm, and a
/// press hides it until the pointer leaves the button and comes back; the
/// release alone never brings it back.
#[test]
fn strip_tooltips_wait_for_a_rest_and_a_press_hides_them() {
    use super::chrome::{StripTooltipContext, shown_strip_tooltip, strip_tooltip_target};
    use std::time::{Duration, Instant};
    let bindings = kettle_config::keybinds::defaults();
    let tr = kettle_i18n::Translator::new(kettle_i18n::Language::En);
    let context = StripTooltipContext {
        modal_open: false,
        bindings: &bindings,
        tr: &tr,
        tab_format: "{title}",
        tab_cell_width: 8.0,
    };
    let mut bar = kettle_render::TabBar::hidden();
    bar.new_tab_menu = (68.0, 0.0, 28.0, 28.0);
    bar.new_tab = (100.0, 0.0, 28.0, 28.0);
    let shown = |ws: &crate::window_state::WindowState, at| {
        shown_strip_tooltip(ws, &bar, &context, at).map(|tip| tip.text)
    };
    // The pointer is where the hover flags say: on `+`, on `▾`, or on the
    // strip between tabs.
    let hover = |ws: &mut crate::window_state::WindowState, at| {
        let target =
            strip_tooltip_target(ws, &bar, &context).map(|tip| (tip.target, tip.rect));
        let pointer = if ws.hovered_new_tab {
            (110.0, 10.0)
        } else if ws.hovered_new_tab_menu {
            (80.0, 10.0)
        } else {
            (300.0, 10.0)
        };
        ws.tooltip.hover(target, Some(pointer), at);
    };
    let ms = Duration::from_millis;
    let mut ws = crate::window_state::WindowState::new(0, crate::mux::Mux::new());
    ws.window_focused = true;
    let t0 = Instant::now();
    ws.hovered_new_tab = true;
    hover(&mut ws, t0);
    assert_eq!(shown(&ws, t0), None, "nothing the moment the pointer lands");
    assert_eq!(shown(&ws, t0 + ms(499)), None);
    let plus = shown(&ws, t0 + ms(500)).expect("shown after a rest");
    assert!(plus.starts_with("New Tab"), "{plus}");
    // Straight on to the dropdown beside it: warm, so at once.
    ws.hovered_new_tab = false;
    ws.hovered_new_tab_menu = true;
    hover(&mut ws, t0 + ms(600));
    assert_eq!(
        shown(&ws, t0 + ms(600)).as_deref(),
        Some("New Tab Options")
    );
    // A press hides it, and the release leaves it hidden. While the press
    // is held the strip names no control (N1 of the 6.0 live recheck: that
    // moment was taken for a leave, and the tooltip came back).
    ws.tooltip.press(t0 + ms(700));
    ws.pressed_new_tab_menu = true;
    hover(&mut ws, t0 + ms(750));
    assert_eq!(shown(&ws, t0 + ms(700)), None);
    ws.pressed_new_tab_menu = false;
    hover(&mut ws, t0 + ms(800));
    assert_eq!(shown(&ws, t0 + ms(5000)), None, "no reshow after release");
    // Off the button and back: it shows again after a rest.
    ws.hovered_new_tab_menu = false;
    hover(&mut ws, t0 + ms(5000));
    ws.hovered_new_tab_menu = true;
    hover(&mut ws, t0 + ms(7000));
    assert_eq!(shown(&ws, t0 + ms(7000)), None);
    assert_eq!(
        shown(&ws, t0 + ms(7500)).as_deref(),
        Some("New Tab Options")
    );
}

/// The tooltip clock follows the physical pointer: every native move tells
/// it what is under the pointer, a native press hides the tooltip, leaving
/// the window clears it, and the scheduler wakes once at its deadline
/// instead of redrawing while it waits.
#[test]
fn the_tooltip_clock_follows_moves_presses_leaves_and_one_scheduled_wake() {
    let source = super::production_source()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(source.contains(
        "let (new_tab_hover, hover_changed) = hover_tab_bar(ws, &bar); self.sync_lane_control_hover(ws); self.sync_toast_control_hover(ws); self.sync_tooltip(ws, &bar);"
    ));
    assert!(source.contains(
        "ws.resume_native_pointer(); // A press hides the tooltip until the pointer leaves its // control. if ws.tooltip.press(std::time::Instant::now())"
    ));
    let window_state = include_str!("../window_state.rs")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(window_state.contains(
        "pub(crate) fn leave_tab_bar(&mut self) { self.release_tab_hold(); self.tooltip.hover(None, None, std::time::Instant::now());"
    ));
    assert!(source.contains("ws.leave_tab_bar();"));
    assert!(source.contains("let (tooltip_due, tooltip_wake) = ws.tooltip.poll(now);"));
    assert!(source.contains(
        "if let Some(next) = tooltip_wait { wait = Some(wait.map_or(next, |current| current.min(next))); }"
    ));
}

/// Should 11 and Must 4 of the 6.0 UI review: the overflow arrows had no
/// hover, a plain arrow cursor and no tooltip. The pointer over one now
/// lights it, from the same rect a press uses, turns the cursor into the
/// pointing hand, and after a rest names what a press does: the previous or
/// next tab with its shortcut, or, in a macOS title bar that scrolls without
/// selecting, which way the strip scrolls. The tooltip hangs from the arrow.
#[test]
fn overflow_arrows_light_point_and_name_what_a_press_does() {
    use super::chrome::{
        StripTooltipContext, hover_tab_bar, scroll_arrow_at, shown_strip_tooltip,
        strip_tooltip_target,
    };
    use std::time::{Duration, Instant};
    let bindings = kettle_config::keybinds::defaults();
    let mut bar = kettle_render::TabBar::hidden();
    bar.height = 28.0;
    bar.band = (0.0, 0.0, 640.0, 28.0);
    bar.scroll_left = (0.0, 0.0, 20.0, 28.0);
    bar.scroll_right = (580.0, 0.0, 20.0, 28.0);
    assert_eq!(scroll_arrow_at(&bar, 10.0, 14.0), Some(false));
    assert_eq!(scroll_arrow_at(&bar, 590.0, 14.0), Some(true));
    assert_eq!(scroll_arrow_at(&bar, 300.0, 14.0), None);
    let mut ws = crate::window_state::WindowState::new(0, crate::mux::Mux::new());
    ws.window_focused = true;
    ws.cursor = winit::dpi::PhysicalPosition::new(590.0, 14.0);
    assert_eq!(hover_tab_bar(&mut ws, &bar), (None, true), "entering repaints");
    assert_eq!(ws.hovered_scroll_arrow, Some(true));
    ws.cursor = winit::dpi::PhysicalPosition::new(300.0, 14.0);
    assert_eq!(hover_tab_bar(&mut ws, &bar), (None, true), "leaving repaints");
    assert_eq!(ws.hovered_scroll_arrow, None);
    // Under a modal the arrows stay dark, as the rest of the strip does:
    // the modal takes the press.
    ws.cursor = winit::dpi::PhysicalPosition::new(590.0, 14.0);
    ws.palette_input = Some((crate::text_editor::TextEditor::default(), 0));
    assert_eq!(hover_tab_bar(&mut ws, &bar), (None, false), "no hover under a modal");
    assert_eq!(ws.hovered_scroll_arrow, None);
    ws.palette_input = None;
    assert_eq!(hover_tab_bar(&mut ws, &bar), (None, true));
    assert_eq!(ws.hovered_scroll_arrow, Some(true));
    ws.cursor = winit::dpi::PhysicalPosition::new(300.0, 14.0);
    hover_tab_bar(&mut ws, &bar);
    ws.leave_tab_bar();
    let start = Instant::now();
    for (round, (language, titlebar, forward, label)) in [
        (kettle_i18n::Language::En, false, false, "Previous Tab"),
        (kettle_i18n::Language::En, false, true, "Next Tab"),
        (kettle_i18n::Language::En, true, false, "Scroll Tabs Left"),
        (kettle_i18n::Language::En, true, true, "Scroll Tabs Right"),
        (kettle_i18n::Language::Es, false, true, "Pestaña siguiente"),
        (
            kettle_i18n::Language::Es,
            true,
            false,
            "Desplazar pestañas a la izquierda",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let tr = kettle_i18n::Translator::new(language);
        let context = StripTooltipContext {
            modal_open: false,
            bindings: &bindings,
            tr: &tr,
            tab_format: "{title}",
            tab_cell_width: 8.0,
        };
        bar.in_titlebar = titlebar;
        ws.hovered_scroll_arrow = Some(forward);
        // Each round starts long after the last tooltip went away.
        let t0 = start + Duration::from_secs(20 * round as u64);
        let target = strip_tooltip_target(&ws, &bar, &context).map(|tip| (tip.target, tip.rect));
        ws.tooltip.hover(target, None, t0);
        assert_eq!(shown_strip_tooltip(&ws, &bar, &context, t0), None);
        let tip = shown_strip_tooltip(&ws, &bar, &context, t0 + Duration::from_millis(500))
            .expect("named after a rest");
        let arrow = if forward { bar.scroll_right } else { bar.scroll_left };
        assert_eq!(tip.anchor, Some(arrow));
        let action = if forward { Action::NextTab } else { Action::PrevTab };
        let expected = match (titlebar, kettle_config::keybinds::ui_hint_label(&bindings, &action)) {
            (false, Some(key)) => format!("{label}  {key}"),
            _ => label.to_owned(),
        };
        assert_eq!(tip.text, expected);
        ws.tooltip.hover(None, None, t0 + Duration::from_secs(10));
    }
    // The hand, as the strip's other buttons show.
    let source = super::production_source()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(source.contains(
        "let new_tab_hover_icon = (new_tab_hover.is_some() || ws.hovered_scroll_arrow.is_some()) .then_some(CursorIcon::Pointer);"
    ));
    assert!(source.contains("hovered_scroll_right: ws.hovered_scroll_arrow == Some(true),"));
}

/// Resting the pointer on a tab off its close button shows its full title
/// (the whole working directory for a tab named by its folder) in a tooltip
/// hung from the tab, followed by its go-to-tab shortcut when multiple tabs
/// are open and a binding exists. A lone tab only tooltips when its title is
/// shortened; a close button and a lone title-bar title have none.
#[test]
fn a_cut_tab_title_shows_whole_in_a_tooltip() {
    use super::chrome::{
        StripTooltipContext, shown_strip_tooltip, strip_tooltip_target, tab_goto_hint,
    };
    use std::time::{Duration, Instant};
    let long = "Tab 2: Build and deploy the production cluster migration script";
    let path = "~/Repos/kettle/crates/kettle-ui";
    let seg = |idx: usize, x: f32, title: &str, path: Option<&str>| {
        let rect = (x, 0.0, 100.0, 28.0);
        let close = (x + 72.0, 0.0, 28.0, 28.0);
        kettle_render::TabSeg {
            idx,
            rect,
            title_rect: (x + 8.0, 0.0, 64.0, 28.0),
            hint: None,
            close,
            title: title.into(),
            path: path.map(Into::into),
            active: idx == 0,
            activity: kettle_render::TabActivity::Normal,
        }
    };
    let mut bar = kettle_render::TabBar::hidden();
    bar.height = 28.0;
    bar.band = (0.0, 0.0, 400.0, 28.0);
    bar.segments = vec![
        seg(0, 0.0, "vim", None),
        seg(1, 100.0, long, None),
        seg(2, 200.0, "kettle-ui", Some(path)),
    ];
    let bindings = kettle_config::keybinds::defaults();
    let key0 = tab_goto_hint(&bindings, 0).expect("default tab 1 binding");
    let key1 = tab_goto_hint(&bindings, 1).expect("default tab 2 binding");
    let key2 = tab_goto_hint(&bindings, 2).expect("default tab 3 binding");
    let tr = kettle_i18n::Translator::new(kettle_i18n::Language::En);
    let context = StripTooltipContext {
        modal_open: false,
        bindings: &bindings,
        tr: &tr,
        tab_format: "{title}",
        tab_cell_width: 8.0,
    };
    let mut ws = crate::window_state::WindowState::new(0, crate::mux::Mux::new());
    ws.window_focused = true;
    let at_on = |ws: &mut crate::window_state::WindowState, bar: &kettle_render::TabBar, x: f64| {
        ws.native_pointer = Some(winit::dpi::PhysicalPosition::new(x, 14.0));
        strip_tooltip_target(ws, bar, &context)
    };
    let at = |ws: &mut crate::window_state::WindowState, x: f64| at_on(ws, &bar, x);
    let short = at(&mut ws, 20.0).expect("a multi-tab title shows its shortcut");
    assert_eq!(short.text, format!("vim  {key0}"));
    let tip = at(&mut ws, 120.0).expect("a cut title");
    assert_eq!(
        tip.target,
        crate::tooltip::TooltipTarget::TabTitle(1)
    );
    assert_eq!(tip.text, format!("{long}  {key1}"));
    assert_eq!(tip.anchor, Some(bar.segments[1].rect));
    assert_eq!(at(&mut ws, 185.0), None, "the close button names nothing");
    let folder = at(&mut ws, 220.0).expect("a folder shown by its leaf");
    assert_eq!(folder.text, format!("{path}  {key2}"));
    // It waits for a rest, as every chrome tooltip does.
    let t0 = Instant::now();
    ws.tooltip.hover(Some((tip.target, tip.rect)), Some((120.0, 14.0)), t0);
    ws.native_pointer = Some(winit::dpi::PhysicalPosition::new(120.0, 14.0));
    assert_eq!(shown_strip_tooltip(&ws, &bar, &context, t0), None);
    let expected_long = format!("{long}  {key1}");
    assert_eq!(
        shown_strip_tooltip(&ws, &bar, &context, t0 + Duration::from_millis(500))
            .map(|tip| tip.text)
            .as_deref(),
        Some(expected_long.as_str())
    );
    let mut lone = kettle_render::TabBar::hidden();
    lone.height = 28.0;
    lone.segments = vec![seg(0, 0.0, "vim", None)];
    assert_eq!(
        at_on(&mut ws, &lone, 20.0),
        None,
        "a single uncut tab has no tooltip"
    );
    lone.segments = vec![seg(0, 0.0, long, None)];
    assert_eq!(
        at_on(&mut ws, &lone, 20.0).map(|tip| tip.text).as_deref(),
        Some(long),
        "a single cut tab shows only its full title"
    );
    lone.lone_title = true;
    assert_eq!(
        at_on(&mut ws, &lone, 20.0),
        None,
        "a lone title stands for the window"
    );
}

/// D11 of the 6.0 UI review: a media lane button under the pointer showed
/// nothing but the hand. The window now repaints as the real pointer moves
/// onto or off a button that would act, so the renderer lights its chip,
/// and leaving the window puts it out.
#[test]
fn moving_onto_a_lane_button_repaints_to_light_it() {
    let source = super::production_source()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(source.contains("self.sync_lane_control_hover(ws); self.sync_toast_control_hover(ws);"));
    assert!(source.contains(
        "let hovered = self.hovered_lane_control(ws); if hovered != ws.lane_control_hover { ws.lane_control_hover = hovered; if let Some(window) = &ws.window { window.request_redraw(); } }"
    ));
    assert!(source.contains(
        "(!matches!(hit, Hit::Inside | Hit::Resize) && lane_control_enabled(&lane, hit)) .then_some((lane, button, hit))"
    ));
    let mut ws = crate::window_state::WindowState::new(0, crate::mux::Mux::new());
    ws.lane_control_hover = Some((1, kettle_render::MediaLaneHit::ZoomIn));
    ws.leave_tab_bar();
    assert_eq!(ws.lane_control_hover, None);
}

/// Should 12 of the 6.0 UI review: a toast's Show and Dismiss, and the
/// bad-config notice's Open config and Dismiss, gave no hover. Every toast
/// and notice projection now says which of its buttons the real pointer is
/// on, from the same hit test a press uses, and the window repaints as that
/// changes.
#[test]
fn toast_and_notice_buttons_light_under_the_pointer() {
    use super::notices::toast_button_at;
    let geometry = kettle_render::persistent_notice_geometry(
        (0.0, 0.0, 800.0, 600.0),
        (8.0, 16.0),
        2,
        12,
        7,
    )
    .unwrap();
    let centre = |rect: kettle_render::Rect4| (rect.0 + rect.2 / 2.0, rect.1 + rect.3 / 2.0);
    assert_eq!(toast_button_at(&geometry, centre(geometry.details), false), Some(1));
    assert_eq!(toast_button_at(&geometry, centre(geometry.close), false), Some(2));
    assert_eq!(
        toast_button_at(&geometry, centre(geometry.message), false),
        None,
        "a body a click does nothing on"
    );
    let source = super::production_source()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert_eq!(
        source
            .matches("hovered: self.toast_control_hover(ws, &geometry, false),")
            .count(),
        3,
        "both notices and the update toast"
    );
    assert!(source.contains(
        "if hovered != ws.toast_control_hover { ws.toast_control_hover = hovered; if let Some(window) = &ws.window { window.request_redraw(); } }"
    ));
    let mut ws = crate::window_state::WindowState::new(0, crate::mux::Mux::new());
    ws.toast_control_hover = Some(geometry.close);
    ws.leave_tab_bar();
    assert_eq!(ws.toast_control_hover, None);
}

/// Should 11 of the 6.0 UI review: a tab dragged onto an overflow arrow
/// could go no further than the last tab shown. Resting there 400 ms now
/// scrolls the strip a tab toward the arrow, by moving the dragged tab one
/// place on, and again every 400 ms while it stays; leaving the arrow, or
/// moving to the other one, starts the wait over.
#[test]
fn a_tab_drag_resting_on_an_overflow_arrow_scrolls_the_strip() {
    use super::windowing::{TAB_DRAG_SCROLL_DWELL, tab_drag_arrow_step};
    use std::time::{Duration, Instant};
    let ms = Duration::from_millis;
    let t0 = Instant::now();
    let any = |_| true;
    assert_eq!(tab_drag_arrow_step(None, None, any, t0), (None, None));
    let (step, rest) = tab_drag_arrow_step(None, Some(true), any, t0);
    assert_eq!((step, rest), (None, Some((true, t0))));
    assert_eq!(
        tab_drag_arrow_step(rest, Some(true), any, t0 + ms(399)),
        (None, Some((true, t0)))
    );
    let at = t0 + TAB_DRAG_SCROLL_DWELL;
    let (step, rest) = tab_drag_arrow_step(rest, Some(true), any, at);
    assert_eq!((step, rest), (Some(true), Some((true, at))), "a step");
    assert_eq!(
        tab_drag_arrow_step(rest, Some(true), any, at + ms(100)).0,
        None,
        "the next waits again"
    );
    assert_eq!(
        tab_drag_arrow_step(rest, Some(true), any, at + TAB_DRAG_SCROLL_DWELL).0,
        Some(true)
    );
    // The other arrow starts over, and leaving forgets the rest.
    let back = t0 + ms(2000);
    assert_eq!(
        tab_drag_arrow_step(rest, Some(false), any, back),
        (None, Some((false, back)))
    );
    assert_eq!(tab_drag_arrow_step(rest, None, any, back), (None, None));

    // The scheduler steps a live drag by moving the dragged tab one place
    // on, which the strip keeps in view, and wakes for the next step.
    let source = super::production_source()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(source.contains(
        "ws.tab_drag_arrow = rest; if let Some(forward) = step && ws.mux.move_active_tab(if forward { 1 } else { -1 })"
    ));
    assert!(source.contains(
        "let dragging = ws.tab_drag_active && ws.tab_drag_press.is_none(); let over = ws.hovered_scroll_arrow.filter(|_| dragging);"
    ));
    assert!(source.contains("let tab_drag_scroll_wait = self.scroll_tab_drag_at_arrow(ws, now)"));
    assert!(source.contains(
        "if let Some(next) = tab_drag_scroll_wait { wait = Some(wait.map_or(next, |current| current.min(next))); }"
    ));
}

/// `+` and GNOME's Find act on release over themselves, like GTK and AppKit
/// buttons, so a press dragged off them cancels: neither the native nor the
/// ctl press opens a tab or toggles Find, both arm the button instead, and
/// both releases act through the one helper. The `▾` still opens on press,
/// as a menu button does.
#[test]
fn plus_and_find_act_on_release_not_press() {
    let src = super::production_source()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let between = |from: &str, to: &str| -> String {
        let start = src.find(from).unwrap_or_else(|| panic!("{from}"));
        let rest = &src[start..];
        rest[..rest.find(to).unwrap_or_else(|| panic!("{to}"))].to_string()
    };
    let native_press = between("WindowEvent::MouseInput { state: ElementState::Pressed,", "WindowEvent::MouseInput { state: ElementState::Released,");
    let ctl_press = between("fn ctl_mouse_press(", "fn ctl_mouse_release(");
    for (name, press) in [("native", &native_press), ("ctl", &ctl_press)] {
        assert!(
            press.contains("} else if bcode == 0 && press_strip_button(ws, &bar, (px, py)) {"),
            "{name}: the press arms `+` and Find"
        );
        for acts in ["self.toggle_header_find(ws)", "new_tab_geometry("] {
            assert!(!press.contains(acts), "{name}: the press must not act: {acts}");
        }
        assert!(
            press.contains("self.open_new_tab_menu(ws, ax, ay + ah);"),
            "{name}: the menu button opens on press"
        );
    }
    assert_eq!(
        src.matches(
            "let Some(released) = release_strip_button(ws, |ws| self.tab_bar(ws)) { self.act_on_strip_release(ws, released);"
        )
        .count(),
        2,
        "native and ctl releases act through one helper"
    );
}

/// Defect 7 of the 6.0 final review: a click on a notification toast's body
/// does what Show does (or dismisses a toast with nowhere to go), but the
/// body did not light under the pointer. Its body now lights as its buttons
/// do; the bodies of notices and the update toast, which a click does not
/// act on, stay as they are.
#[test]
fn an_actionable_toast_body_lights_under_the_pointer() {
    use super::notices::toast_button_at;
    let geometry = kettle_render::persistent_notice_geometry(
        (0.0, 0.0, 800.0, 600.0),
        (8.0, 16.0),
        2,
        12,
        7,
    )
    .unwrap();
    let centre = |rect: kettle_render::Rect4| (rect.0 + rect.2 / 2.0, rect.1 + rect.3 / 2.0);
    assert_eq!(toast_button_at(&geometry, centre(geometry.message), true), Some(0));
    assert_eq!(toast_button_at(&geometry, centre(geometry.details), true), Some(1));
    let source = super::production_source()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(source.contains(
        "// toast with nowhere to go: it lights too. hovered: self.toast_control_hover(ws, &geometry, true),"
    ));
    assert!(source.contains("Some(0) => Some(toast.geometry.rect),"));
}

/// Defect 8 of the 6.0 final review: a dragged tab already in the last slot,
/// resting on the forward arrow, woke the scheduler every 400 ms to move a
/// tab the mux could not move. Where the tab can go no further that way
/// there is no rest and nothing to wake for; the rest starts again once the
/// pointer moves to the other arrow or a new tab makes room.
#[test]
fn a_tab_drag_at_the_end_rests_on_nothing() {
    use super::windowing::{TAB_DRAG_SCROLL_DWELL, tab_drag_arrow_step};
    use std::time::{Duration, Instant};
    let t0 = Instant::now();
    let at_last = |forward: bool| !forward;
    // Arriving on `›` with the tab last: nothing to wait for.
    assert_eq!(tab_drag_arrow_step(None, Some(true), at_last, t0), (None, None));
    // A rest that was running when the tab reached the end stops there.
    let rest = Some((true, t0));
    assert_eq!(
        tab_drag_arrow_step(rest, Some(true), at_last, t0 + TAB_DRAG_SCROLL_DWELL),
        (None, None)
    );
    // The way back still works.
    let back = t0 + Duration::from_millis(50);
    assert_eq!(
        tab_drag_arrow_step(None, Some(false), at_last, back),
        (None, Some((false, back)))
    );
    // A new tab past it makes room: the rest starts on the next look.
    let later = t0 + Duration::from_secs(2);
    assert_eq!(
        tab_drag_arrow_step(None, Some(true), |_| true, later),
        (None, Some((true, later)))
    );
}

/// A modal that takes the pointer while `+`, Find, the Settings gear or a
/// window control is held ends that press, so its release does nothing even
/// once the modal has closed again: hold `+`, open and close the media
/// viewer, release over `+`, and no tab opens. Every way a modal takes the
/// pointer ends the press the same way.
#[test]
fn a_modal_taking_the_pointer_cancels_a_held_strip_button() {
    use super::chrome::{
        NewTabHoverTarget, press_settings_gear, press_strip_button, release_settings_gear,
        release_strip_button,
    };
    let strip = || {
        let mut bar = macos_titlebar_strip_with_gear(1280.0, 1.0);
        bar.search = (200.0, bar.band.1, 28.0, bar.height);
        bar
    };
    let bar = strip();
    let viewer = crate::media::Overlay {
        pane: 1,
        origin: None,
        control: None,
        theater: false,
        fullscreen: false,
    };
    for (button, target) in [
        (centre_of(bar.new_tab), NewTabHoverTarget::Plus),
        (centre_of(bar.search), NewTabHoverTarget::Search),
    ] {
        let mut ws = crate::window_state::WindowState::new(0, crate::mux::Mux::new());
        ws.held_buttons.pressed(0, None, (0, 0));
        assert!(press_strip_button(&mut ws, &bar, button), "{target:?}");
        assert_eq!(
            (ws.pressed_new_tab, ws.pressed_search),
            (
                target == NewTabHoverTarget::Plus,
                target == NewTabHoverTarget::Search
            ),
        );
        ws.install_preview_overlay(viewer);
        ws.preview_overlay = None;
        point_at(&mut ws, button);
        assert_eq!(
            release_strip_button(&mut ws, |_| strip()),
            None,
            "{target:?}: the press ended when the viewer took the pointer"
        );
    }
    let mut ws = crate::window_state::WindowState::new(0, crate::mux::Mux::new());
    let gear = centre_of(bar.settings);
    assert!(press_settings_gear(&mut ws, &bar, gear, 0));
    ws.pressed_window_control = Some(kettle_render::WindowControl::Close);
    ws.install_preview_overlay(viewer);
    ws.preview_overlay = None;
    point_at(&mut ws, gear);
    assert_eq!(release_settings_gear(&mut ws, |_| strip()), None, "the gear");
    assert_eq!(ws.pressed_window_control, None, "a window control");

    let src = super::production_source()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    for (opener, until) in [
        ("fn close_all_modals(", "fn pointer_modal_open("),
        ("fn install_confirm_dialog(", "ws.confirm_dialog = Some(dialog);"),
        ("fn show_context_menu(", "ws.pane_drag = None;"),
    ] {
        let body = src.split(opener).nth(1).unwrap_or_else(|| panic!("{opener}"));
        let body = &body[..body.find(until).unwrap_or_else(|| panic!("{until}"))];
        assert!(body.contains("ws.cancel_button_presses();"), "{opener}");
    }
}

/// A primary press whose release never came (a control client's lone
/// `press` on `+`) must not take a later click's release: then the tab
/// click's release went to the strip, and the tab drag it armed stayed armed,
/// so buttonless motion reordered tabs. Every new primary press, native or
/// ctl, ends any title-bar button press before it is routed anywhere.
#[test]
fn a_new_primary_press_ends_an_old_strip_press() {
    let src = super::production_source()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let native = src
        .split("WindowEvent::MouseInput { state: ElementState::Pressed,")
        .nth(1)
        .expect("native press");
    let ctl = src.split("fn ctl_mouse_press(").nth(1).expect("ctl press");
    for (name, press) in [("native", native), ("ctl", ctl)] {
        let cancel = press
            .find("if bcode == 0 { ws.scrollback_pill_press = None; ws.cancel_button_presses(); }")
            .unwrap_or_else(|| panic!("{name}: a primary press ends old strip presses"));
        let routed = press
            .find("if self.confirm_mouse_press(ws, event_loop, bcode) {")
            .unwrap_or_else(|| panic!("{name}: routing"));
        assert!(cancel < routed, "{name}: before the press is routed");
    }
}

/// Defect 3 of the second 6.0 review: a clicked tab title kept its tooltip
/// hidden after the pointer went onto the tab's close button and back,
/// because the press was held against the whole tab, ✕ included, where the
/// title is not named. The pressed region is now where the title is named,
/// the tab without its ✕, so passing over the ✕ is a leave.
#[test]
fn a_clicked_tab_title_rearms_after_the_pointer_crosses_its_close_button() {
    use super::chrome::{StripTooltipContext, shown_strip_tooltip, strip_tooltip_target};
    use std::time::{Duration, Instant};
    let long = "Tab 2: Build and deploy the production cluster migration script";
    let mut bar = kettle_render::TabBar::hidden();
    bar.height = 28.0;
    bar.band = (0.0, 0.0, 400.0, 28.0);
    bar.segments = vec![kettle_render::TabSeg {
        idx: 0,
        rect: (100.0, 0.0, 100.0, 28.0),
        title_rect: (108.0, 0.0, 64.0, 28.0),
        hint: None,
        close: (172.0, 0.0, 28.0, 28.0),
        title: long.into(),
        path: None,
        active: true,
        activity: kettle_render::TabActivity::Normal,
    }];
    let bindings = kettle_config::keybinds::defaults();
    let tr = kettle_i18n::Translator::new(kettle_i18n::Language::En);
    let context = StripTooltipContext {
        modal_open: false,
        bindings: &bindings,
        tr: &tr,
        tab_format: "{title}",
        tab_cell_width: 8.0,
    };
    let mut ws = crate::window_state::WindowState::new(0, crate::mux::Mux::new());
    ws.window_focused = true;
    let ms = Duration::from_millis;
    let t0 = Instant::now();
    let move_to = |ws: &mut crate::window_state::WindowState, x: f64, at| {
        ws.native_pointer = Some(winit::dpi::PhysicalPosition::new(x, 14.0));
        let tip = strip_tooltip_target(ws, &bar, &context);
        if let Some(tip) = &tip {
            let (rx, ry, rw, rh) = tip.rect;
            assert!(
                (rx..rx + rw).contains(&(x as f32)) && (ry..ry + rh).contains(&14.0),
                "the pressed region holds the pointer"
            );
        }
        ws.tooltip.hover(
            tip.map(|tip| (tip.target, tip.rect)),
            Some((x as f32, 14.0)),
            at,
        );
    };
    move_to(&mut ws, 120.0, t0);
    let shown = |ws: &crate::window_state::WindowState, at| {
        shown_strip_tooltip(ws, &bar, &context, at).map(|tip| tip.text)
    };
    assert_eq!(shown(&ws, t0 + ms(500)).as_deref(), Some(long));
    // Click the tab: hidden, and it stays hidden on the title.
    ws.tooltip.press(t0 + ms(600));
    move_to(&mut ws, 130.0, t0 + ms(700));
    assert_eq!(shown(&ws, t0 + ms(3000)), None);
    // Over its ✕, which names nothing, and back: a leave.
    move_to(&mut ws, 185.0, t0 + ms(3100));
    move_to(&mut ws, 120.0, t0 + ms(3200));
    assert_eq!(shown(&ws, t0 + ms(3200)), None, "a rest first");
    assert_eq!(shown(&ws, t0 + ms(3700)).as_deref(), Some(long));
    assert_eq!(
        super::chrome::tab_title_region(&bar.segments[0]),
        (100.0, 0.0, 72.0, 28.0)
    );
}

/// Finding 8 of the second 6.0 review: the step that moved a dragged tab to
/// the end still kept its rest, so the scheduler woke 400 ms later only to
/// find nothing to do. Whether another step is possible is now asked from
/// where the step leaves the tab: the last step to an end keeps no rest.
#[test]
fn the_last_drag_step_to_an_end_schedules_no_wake() {
    use super::windowing::{TAB_DRAG_SCROLL_DWELL, tab_drag_arrow_pass};
    use std::time::Instant;
    let t0 = Instant::now();
    let due = t0 + TAB_DRAG_SCROLL_DWELL;
    // Third of four tabs, resting on `›`: one step left.
    assert_eq!(
        tab_drag_arrow_pass(Some((true, t0)), Some(true), (2, 4), due),
        (Some(true), None),
        "the step that reaches the end keeps no rest"
    );
    // Second of four: the step leaves room for another, so the rest stays.
    assert_eq!(
        tab_drag_arrow_pass(Some((true, t0)), Some(true), (1, 4), due),
        (Some(true), Some((true, due)))
    );
    // The same at the start, going back.
    assert_eq!(
        tab_drag_arrow_pass(Some((false, t0)), Some(false), (1, 4), due),
        (Some(false), None)
    );
    // Already at the end: no step and no rest.
    assert_eq!(
        tab_drag_arrow_pass(None, Some(true), (3, 4), t0),
        (None, None)
    );
    let source = super::production_source()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(source.contains(
        "let (step, rest) = tab_drag_arrow_pass( ws.tab_drag_arrow, over, (ws.mux.active, ws.mux.tabs.len()), now, ); ws.tab_drag_arrow = rest;"
    ));
}

/// Horizontal tabs never reserve an inline shortcut-hint lane, so `hint` stays
/// `None` and the title lane stays identical and centered regardless of title
/// length.
#[test]
fn horizontal_tabs_omit_inline_hints_and_keep_title_lanes_centered() {
    let source = include_str!("chrome.rs");
    let horizontal = source
        .split_once("fn tab_bar_at_height(")
        .unwrap()
        .1
        .split_once("pub(super) fn title_edit_rect(")
        .unwrap()
        .0;
    assert!(horizontal.contains("let hint: Option<String> = None;"));
    assert!(
        !horizontal.contains("tab_goto_hint("),
        "horizontal tabs should not pass inline go-to-tab hints"
    );

    let rect = (100.0_f32, 0.0, 220.0, 28.0);
    let titles = [
        "~",
        "shell",
        "~/Repos/kettle/crates/kettle-ui/src/app/chrome.rs",
    ];
    for show_controls in [false, true] {
        for close_enabled in [false, true] {
            let layouts: Vec<_> = titles
                .iter()
                .map(|title| {
                    kettle_render::horizontal_tab_content_layout(
                        rect,
                        show_controls,
                        close_enabled,
                        0.0,
                        title,
                        None,
                        8.0,
                    )
                })
                .collect();
            for (title, content) in titles.iter().zip(&layouts) {
                assert_eq!(content.hint, None, "no inline hint for {title:?}");
                assert_eq!(
                    content.title, layouts[0].title,
                    "title lane must not shift with title length ({title:?})"
                );
                if !(show_controls && close_enabled) {
                    let left_margin = content.title.0 - rect.0;
                    let right_margin = (rect.0 + rect.2) - (content.title.0 + content.title.2);
                    assert_eq!(
                        left_margin, right_margin,
                        "resting title lane must be symmetric ({title:?})"
                    );
                }
            }
        }
    }
}

/// Hovering a tab in a multi-tab strip shows `{full_title}  {shortcut}` when
/// `GotoTab` is bound for that tab (whether the title fits or is truncated),
/// falls back to the full title only when truncated if unbound or past tab 9,
/// and stays silent on close buttons and `lone_title`.
#[test]
fn multi_tab_hover_tooltip_includes_shortcut_for_uncut_and_cut_titles() {
    use super::chrome::{
        StripTooltipContext, strip_tooltip_target, tab_goto_hint, tab_title_region,
    };
    let long = "~/Projects/acme/platform/services/cluster-deploy-script";
    let seg = |idx: usize, x: f32, title: &str, path: Option<&str>| {
        let rect = (x, 0.0, 120.0, 28.0);
        let close = (x + 92.0, 0.0, 28.0, 28.0);
        kettle_render::TabSeg {
            idx,
            rect,
            title_rect: (x + 8.0, 0.0, 84.0, 28.0),
            hint: None,
            close,
            title: title.into(),
            path: path.map(Into::into),
            active: idx == 0,
            activity: kettle_render::TabActivity::Normal,
        }
    };
    let mut bar = kettle_render::TabBar::hidden();
    bar.height = 28.0;
    bar.band = (0.0, 0.0, 600.0, 28.0);
    bar.segments = vec![
        seg(0, 0.0, "~", None),
        seg(1, 120.0, long, None),
        seg(9, 240.0, "ten", None),
        seg(10, 360.0, long, None),
    ];

    let defaults = kettle_config::keybinds::defaults();
    let tr = kettle_i18n::Translator::new(kettle_i18n::Language::En);
    let context = StripTooltipContext {
        modal_open: false,
        bindings: &defaults,
        tr: &tr,
        tab_format: "{title}",
        tab_cell_width: 8.0,
    };
    let mut ws = crate::window_state::WindowState::new(0, crate::mux::Mux::new());
    ws.window_focused = true;
    let probe = |ws: &mut crate::window_state::WindowState,
                 bar: &kettle_render::TabBar,
                 ctx: &StripTooltipContext<'_>,
                 x: f64| {
        ws.native_pointer = Some(winit::dpi::PhysicalPosition::new(x, 14.0));
        strip_tooltip_target(ws, bar, ctx)
    };

    let key0 = tab_goto_hint(&defaults, 0).expect("default tab 1 binding");
    let key1 = tab_goto_hint(&defaults, 1).expect("default tab 2 binding");

    // Uncut short title on a bound tab shows `{title}  {key}` and carries suffix.
    let tip0 = probe(&mut ws, &bar, &context, 30.0).expect("uncut bound tab");
    assert_eq!(tip0.target, crate::tooltip::TooltipTarget::TabTitle(0));
    assert_eq!(tip0.text, format!("~  {key0}"));
    assert_eq!(tip0.suffix, Some(format!("  {key0}")));
    assert_eq!(tip0.anchor, Some(bar.segments[0].rect));
    assert_eq!(tip0.rect, tab_title_region(&bar.segments[0]));

    // Truncated title on a bound tab shows `{full_title}  {key}` and carries suffix.
    let tip1 = probe(&mut ws, &bar, &context, 150.0).expect("cut bound tab");
    assert_eq!(tip1.target, crate::tooltip::TooltipTarget::TabTitle(1));
    assert_eq!(tip1.text, format!("{long}  {key1}"));
    assert_eq!(tip1.suffix, Some(format!("  {key1}")));

    // Tabs beyond 9 have no go-to-tab shortcut: uncut has no tooltip, cut shows only title.
    assert_eq!(probe(&mut ws, &bar, &context, 270.0), None);
    let tip10 = probe(&mut ws, &bar, &context, 390.0).expect("cut 11th tab");
    assert_eq!(tip10.text, long);
    assert_eq!(tip10.suffix, None);

    // Close button and lone_title never show a tab tooltip.
    assert_eq!(probe(&mut ws, &bar, &context, 105.0), None);
    bar.lone_title = true;
    assert_eq!(probe(&mut ws, &bar, &context, 30.0), None);
    bar.lone_title = false;

    // Removing GotoTab(0) makes uncut tab 0 silent while keeping cut tab 1's shortcut.
    let mut unbound = defaults.clone();
    unbound.retain(|_, action| *action != Action::GotoTab(0));
    let unbound_ctx = StripTooltipContext {
        bindings: &unbound,
        ..context
    };
    assert_eq!(probe(&mut ws, &bar, &unbound_ctx, 30.0), None);
    let tip1_unbound = probe(&mut ws, &bar, &unbound_ctx, 150.0).expect("cut tab 1");
    assert_eq!(tip1_unbound.text, format!("{long}  {key1}"));
    assert_eq!(tip1_unbound.suffix, Some(format!("  {key1}")));
}

/// Hovering a single-tab strip only shows a tooltip when the title is cut,
/// without appending a go-to-tab shortcut.
#[test]
fn single_tab_hover_tooltip_only_shows_when_title_is_cut() {
    use super::chrome::{StripTooltipContext, strip_tooltip_target};
    let long = "Single tab with a very long title that overflows the tab lane";
    let make_bar = |title: &str, path: Option<&str>| {
        let mut bar = kettle_render::TabBar::hidden();
        bar.height = 28.0;
        bar.band = (0.0, 0.0, 200.0, 28.0);
        bar.segments = vec![kettle_render::TabSeg {
            idx: 0,
            rect: (0.0, 0.0, 120.0, 28.0),
            title_rect: (8.0, 0.0, 84.0, 28.0),
            hint: None,
            close: (92.0, 0.0, 28.0, 28.0),
            title: title.into(),
            path: path.map(Into::into),
            active: true,
            activity: kettle_render::TabActivity::Normal,
        }];
        bar
    };
    let bindings = kettle_config::keybinds::defaults();
    let tr = kettle_i18n::Translator::new(kettle_i18n::Language::En);
    let context = StripTooltipContext {
        modal_open: false,
        bindings: &bindings,
        tr: &tr,
        tab_format: "{title}",
        tab_cell_width: 8.0,
    };
    let mut ws = crate::window_state::WindowState::new(0, crate::mux::Mux::new());
    ws.window_focused = true;
    ws.native_pointer = Some(winit::dpi::PhysicalPosition::new(30.0, 14.0));

    let uncut = make_bar("~", None);
    assert_eq!(strip_tooltip_target(&ws, &uncut, &context), None);

    let cut = make_bar(long, None);
    let cut_tip = strip_tooltip_target(&ws, &cut, &context).expect("cut single tab");
    assert_eq!(cut_tip.text, long);
    assert_eq!(cut_tip.suffix, None);

    let folder = make_bar("kettle-ui", Some("~/Repos/kettle/crates/kettle-ui"));
    let folder_tip = strip_tooltip_target(&ws, &folder, &context).expect("folder single tab");
    assert_eq!(folder_tip.text, "~/Repos/kettle/crates/kettle-ui");
    assert_eq!(folder_tip.suffix, None);
}

#[test]
fn tab_hint_peek_fades_from_0ms_to_255ms_and_snaps_under_reduced_motion() {
    use crate::window_state::{TAB_HINT_PEEK_FADE, TAB_HINT_PEEK_STEP, TabHintPeek};
    use std::time::{Duration, Instant};

    let t0 = Instant::now();
    let mut peek = TabHintPeek::default();
    assert!(peek.is_hidden());
    assert_eq!(peek.alpha(t0, false), 0.0);

    peek.begin(t0);
    assert!(peek.is_active());
    assert_eq!(peek.alpha(t0, false), 0.0);
    let (redraw, wake) = peek.poll(t0, false);
    assert!(!redraw);
    assert_eq!(wake, Some(t0 + TAB_HINT_PEEK_STEP));

    let mid = t0 + Duration::from_millis(128);
    let (redraw, wake) = peek.poll(mid, false);
    assert!(redraw);
    assert!(wake.is_some());
    let mid_alpha = peek.alpha(mid, false);
    assert!(
        (mid_alpha - (128.0 / 255.0)).abs() < 0.01,
        "mid alpha {mid_alpha}"
    );

    let done = t0 + TAB_HINT_PEEK_FADE;
    let (redraw, wake) = peek.poll(done, false);
    assert!(redraw);
    assert_eq!(wake, None);
    assert_eq!(peek, TabHintPeek::Visible);
    assert_eq!(peek.alpha(done, false), 1.0);

    // Suppress hides visible badges without resetting back to Hidden until released.
    assert!(peek.suppress());
    assert!(peek.is_suppressed());
    assert_eq!(peek.alpha(done, false), 0.0);
    assert!(!peek.suppress());
    assert!(!peek.reset());
    assert!(peek.is_hidden());

    // Reduced motion keeps alpha = 0 until 255ms, then snaps with a single wake.
    let mut reduced = TabHintPeek::default();
    reduced.begin(t0);
    assert_eq!(reduced.alpha(mid, true), 0.0);
    let (redraw, wake) = reduced.poll(mid, true);
    assert!(!redraw);
    assert_eq!(wake, Some(done));
    let (redraw, wake) = reduced.poll(done, true);
    assert!(redraw);
    assert_eq!(wake, None);
    assert_eq!(reduced.alpha(done, true), 1.0);
}

#[test]
fn tab_peek_labels_follow_live_rebinds_and_exact_modifiers() {
    use super::chrome::tab_peek_label_for_held_mods;
    use kettle_config::keybinds::{Action, Key, Mods, Trigger};

    let mut bindings = kettle_config::keybinds::defaults();
    assert_eq!(
        tab_peek_label_for_held_mods(&bindings, Mods::ALT, 0).as_deref(),
        Some("1")
    );
    assert_eq!(
        tab_peek_label_for_held_mods(&bindings, Mods::ALT, 8).as_deref(),
        Some("9")
    );
    assert_eq!(tab_peek_label_for_held_mods(&bindings, Mods::ALT, 9), None);
    assert_eq!(tab_peek_label_for_held_mods(&bindings, Mods::empty(), 0), None);

    bindings.insert(Trigger::new(Mods::CTRL, Key::F(1)), Action::GotoTab(0));
    assert_eq!(
        tab_peek_label_for_held_mods(&bindings, Mods::CTRL, 0).as_deref(),
        Some("F1")
    );
    // Exact modifier match: Ctrl+Shift must not inherit Ctrl+F1.
    assert_eq!(
        tab_peek_label_for_held_mods(&bindings, Mods::CTRL | Mods::SHIFT, 0),
        None
    );

    bindings.retain(|_, action| !matches!(action, Action::GotoTab(2)));
    assert_eq!(tab_peek_label_for_held_mods(&bindings, Mods::ALT, 2), None);
}

/// A tab's ✕, and a middle press anywhere on a tab, close the tab on a
/// release back over the same place, as a browser's do. The press only arms
/// the close: dragging off cancels, a release over another tab or after the
/// tabs moved closes nothing, another button's release leaves it armed, and
/// an open modal, a new primary press, focus loss or the pointer leaving
/// ends it.
#[test]
fn a_tab_closes_on_a_release_over_its_close_button_not_on_its_press() {
    use super::chrome::{press_tab_close, release_tab_close};
    let segment = |idx: usize, x: f32| kettle_render::TabSeg {
        idx,
        rect: (x, 0.0, 150.0, 28.0),
        title_rect: (x + 8.0, 0.0, 110.0, 28.0),
        hint: None,
        close: (x + 128.0, 6.0, 16.0, 16.0),
        title: format!("Tab {idx}"),
        path: None,
        active: idx == 0,
        activity: kettle_render::TabActivity::Normal,
    };
    let strip = || {
        let mut bar = kettle_render::TabBar::hidden();
        bar.height = 28.0;
        bar.band = (0.0, 0.0, 400.0, 28.0);
        bar.segments = vec![segment(0, 0.0), segment(1, 150.0)];
        bar
    };
    let bar = strip();
    let (mux, _) = title_test_tab_mux(2);
    let mut ws = WindowState::new(0, mux);
    let at = |ws: &mut WindowState, (x, y): (f32, f32)| {
        ws.cursor = winit::dpi::PhysicalPosition::new(f64::from(x), f64::from(y));
    };
    let close_0 = (136.0, 14.0);
    let close_1 = (286.0, 14.0);
    let body_0 = (60.0, 14.0);
    let release = |ws: &mut WindowState, button: u8| release_tab_close(ws, button, |_| strip());

    assert_eq!(release(&mut ws, 0), None, "nothing armed");
    assert!(!press_tab_close(&mut ws, &bar, body_0, 0), "a tab's body");
    assert!(!press_tab_close(&mut ws, &bar, body_0, 2), "the secondary");
    assert!(!press_tab_close(&mut ws, &bar, (390.0, 14.0), 1), "no tab");

    assert!(press_tab_close(&mut ws, &bar, close_0, 0));
    at(&mut ws, close_0);
    assert_eq!(release(&mut ws, 0), Some(Some(0)), "back over the ✕");
    assert!(ws.pressed_tab_close.is_none());

    assert!(press_tab_close(&mut ws, &bar, close_0, 0));
    at(&mut ws, body_0);
    assert_eq!(release(&mut ws, 0), Some(None), "dragged off its ✕");
    assert!(press_tab_close(&mut ws, &bar, close_0, 0));
    at(&mut ws, close_1);
    assert_eq!(release(&mut ws, 0), Some(None), "over another tab's ✕");

    assert!(press_tab_close(&mut ws, &bar, body_0, 1));
    assert_eq!(release(&mut ws, 0), None, "the primary's release");
    at(&mut ws, (20.0, 20.0));
    assert_eq!(release(&mut ws, 1), Some(Some(0)), "anywhere on the tab");
    assert!(press_tab_close(&mut ws, &bar, body_0, 1));
    at(&mut ws, close_1);
    assert_eq!(release(&mut ws, 1), Some(None), "over another tab");

    // The tabs moved under the press: the tab now at the place is another.
    assert!(press_tab_close(&mut ws, &bar, close_0, 0));
    assert!(ws.mux.nudge_tab(0, 1));
    at(&mut ws, close_0);
    assert_eq!(release(&mut ws, 0), Some(None), "the tab moved");
    assert!(ws.mux.nudge_tab(1, -1));

    let ended: [fn(&mut WindowState); 3] = [
        |ws| ws.cancel_button_presses(),
        |ws| ws.release_titlebar_buttons(),
        |ws| ws.leave_tab_bar(),
    ];
    for end in ended {
        assert!(press_tab_close(&mut ws, &bar, close_0, 0));
        end(&mut ws);
        at(&mut ws, close_0);
        assert_eq!(release(&mut ws, 0), None);
    }
    assert!(press_tab_close(&mut ws, &bar, close_0, 0));
    ws.confirm_dialog = Some(super::ConfirmDialogState {
        heading: String::new(),
        body: String::new(),
        buttons: vec![super::ConfirmButton::Cancel],
        focus_idx: 0,
        on_confirm: super::ConfirmAction::ClosePane(1),
        scroll: 0,
        armed_press: None,
        space_pressed: None,
        paste: None,
        dont_ask_again: None,
    });
    assert_eq!(release(&mut ws, 0), Some(None), "a modal owns the pointer");
}

/// Native and ctl presses on a tab arm its close through one helper ahead of
/// selecting it, and both releases close it through one helper that asks
/// the `ask-before-closing` question first.
#[test]
fn native_and_ctl_tab_closes_act_on_release_through_one_helper() {
    let source = super::production_source();
    let flat: String = source.split_whitespace().collect();
    assert_eq!(
        flat.matches("}elseifpress_tab_close(ws,&bar,(px,py),bcode){").count(),
        2,
        "native and ctl presses arm the close"
    );
    assert_eq!(
        flat.matches("ifletSome(close)=release_tab_close(ws,bcode,|ws|self.tab_bar(ws)){letbar=self.tab_bar(ws);ifletSome(idx)=close&&self.close_tab_with_pointer(ws,idx,&bar)").count(),
        2,
        "native and ctl releases close through one helper"
    );
    assert!(!flat.contains("letclose=bcode==1||"), "no press closes a tab");
    let helper: String = source
        .split("fn close_tab_with_pointer(")
        .nth(1)
        .and_then(|rest| rest.split("\n    }\n").next())
        .expect("the close helper")
        .split_whitespace()
        .collect();
    let asked = helper
        .find("self.confirm_close(ws,panes,busy,ConfirmAction::CloseTabHolding(anchor))")
        .expect("the close asks first");
    let closed = helper
        .find("ifws.mux.close_tab_at(idx){")
        .expect("the tab closes");
    assert!(asked < closed);
    assert!(helper.contains("hold_tabs_after_pointer_close(ws,bar,before);"));
}
