use super::overlays::{
    MENU_PANEL_RADIUS, MENU_SELECTION_INSET, menu_hint_left, menu_level_surfaces,
    menu_row_background, menu_row_selected, menu_row_swatch_rects, menu_row_text_color,
    picker_header_secondary_color, picker_scroll_thumb, picker_scroll_thumb_color,
    text_field_slot_color,
};
use super::{
    ContextMenu, ContextMenuRow, chrome::Colors, context_menu_row_rects, menu, menu_option_row,
    menu_row_option,
};
use kettle_config::{Rgb, Theme};

const CELL: (f32, f32) = (8.0, 16.0);

fn row(index: usize) -> ContextMenuRow {
    ContextMenuRow {
        toggle: None,
        swatches: index
            .is_multiple_of(2)
            .then_some([Rgb::new(1, 2, 3); menu::SWATCH_COUNT]),
        matched_chars: None,
        label: format!("Command {index}"),
        separator: false,
        enabled: true,
        hint: if index.is_multiple_of(3) {
            "Ctrl+Shift+K".into()
        } else {
            String::new()
        },
        ..Default::default()
    }
}

/// A picker as the UI builds it: `rows` rows, eight of them visible.
fn picker(rows: usize, scroll_offset: usize) -> ContextMenu {
    let row_h = menu::row_height(CELL.1);
    ContextMenu {
        status: None,
        picker_header_height: CELL.1 + menu::PICKER_HEADER_PAD,
        anchor: (176.0, 108.0),
        rows: (0..rows).map(row).collect(),
        highlight: scroll_offset,
        scroll_offset,
        panel_w_clamped: 448.0,
        panel_h_clamped: rows.min(8) as f32 * row_h,
        a11y_label: None,
        picker_footer: None,
    }
}

/// An overflowing picker's thumb sits in the gap between the selection's
/// inset and the panel border at every scale, clear of hints, swatches and
/// the rounded bottom corner, and travels the track with the scroll offset.
#[test]
fn picker_scroll_thumb_stays_in_the_right_gap_and_tracks_the_offset() {
    for scale in [1.0_f32, 1.25, 1.5, 2.0, 3.0] {
        let menu = picker(150, 0);
        let right = menu.anchor.0 + menu.panel_w_clamped;
        let bottom = menu.anchor.1 + menu.panel_h_clamped;
        let inset_x = (MENU_SELECTION_INSET.0 * scale).min(10.0);
        let (x, y, w, h) = picker_scroll_thumb(&menu, CELL, scale).expect("overflowing picker");
        assert!(
            x >= right - inset_x && x + w <= right - 1.0,
            "scale {scale}"
        );
        assert!(w >= 2.0, "scale {scale}: {w}");
        assert!(y >= menu.anchor.1, "scale {scale}");
        assert!(
            y + h <= bottom - MENU_PANEL_RADIUS * scale + 0.001,
            "scale {scale}"
        );
        // The visible share of the rows, but at least one row tall.
        assert!(h >= menu::row_height(CELL.1) - 0.001, "scale {scale}: {h}");
        for (index, rect) in context_menu_row_rects(&menu, CELL) {
            let row = &menu.rows[index];
            let hint_w = unicode_width::UnicodeWidthStr::width(row.hint.as_str()) as f32 * CELL.0;
            if !row.hint.is_empty() {
                let hint_right =
                    menu_hint_left(menu.anchor.0, menu.panel_w_clamped, hint_w) + hint_w;
                assert!(hint_right < x, "hint {index} at scale {scale}");
            }
            if let Some(swatches) = menu_row_swatch_rects(
                row,
                (menu.anchor.0, menu.panel_w_clamped),
                (rect.1, rect.3),
                CELL.0,
            ) {
                for (sx, _, sw, _) in swatches {
                    assert!(sx + sw < x, "swatch {index} at scale {scale}");
                }
            }
        }
        let last = picker(150, 142);
        let (_, last_y, _, last_h) = picker_scroll_thumb(&last, CELL, scale).unwrap();
        assert!(last_y > y);
        assert!((last_y + last_h - (bottom - MENU_PANEL_RADIUS * scale)).abs() < 0.01);
        let middle = picker(150, 71);
        let (_, middle_y, _, _) = picker_scroll_thumb(&middle, CELL, scale).unwrap();
        assert!(y < middle_y && middle_y < last_y);
    }
    // A list that fits, and a context menu, have no thumb.
    assert_eq!(picker_scroll_thumb(&picker(8, 0), CELL, 1.0), None);
    let mut context = picker(150, 0);
    context.picker_header_height = 0.0;
    assert_eq!(picker_scroll_thumb(&context, CELL, 1.0), None);
}

/// The thumb is the level's last rounded surface, drawn after the selection,
/// and reads at the 3:1 non-text minimum on the panel in every bundled theme.
#[test]
fn picker_scroll_thumb_is_drawn_last_at_three_to_one() {
    let menu = picker(150, 0);
    let mut failures = Vec::new();
    for name in Theme::list() {
        let theme = Theme::by_name(name);
        for linear in [false, true] {
            let mut colors = Colors::default();
            let surfaces =
                menu_level_surfaces(&menu, &theme, theme.accent, CELL, 2.0, &mut colors, linear);
            let thumb = picker_scroll_thumb(&menu, CELL, 2.0).unwrap();
            let last = surfaces.last().expect("thumb surface");
            assert_eq!(
                (last.pos, last.size),
                ([thumb.0, thumb.1], [thumb.2, thumb.3])
            );
            let color = picker_scroll_thumb_color(&theme, &mut colors);
            let ratio = super::color::contrast_ratio(color, theme.background);
            if ratio < super::chrome::ICON_CONTRAST {
                failures.push(format!("{name}: thumb {color:?} is {ratio:.2}:1"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    // Without overflow the selection stays the last surface.
    let fits = picker(8, 0);
    let theme = Theme::by_name("TokyoNight Night");
    let surfaces = menu_level_surfaces(
        &fits,
        &theme,
        theme.accent,
        CELL,
        2.0,
        &mut Colors::default(),
        true,
    );
    assert_eq!(
        surfaces.len(),
        super::overlays::MENU_SHADOW_LAYERS.len() + 2
    );
}

/// A picker's key hint and its empty-state message are read, not skimmed past:
/// secondary text, at 7:1 or the theme's own text contrast when that is lower,
/// in every bundled theme and both blend spaces. A context menu's disabled
/// command stays muted.
#[test]
fn picker_hint_and_empty_state_read_as_secondary_text() {
    let message = || ContextMenuRow {
        toggle: None,
        swatches: None,
        matched_chars: None,
        label: "No matching command".into(),
        separator: false,
        enabled: false,
        hint: String::new(),
        ..Default::default()
    };
    let mut list = picker(1, 0);
    list.rows = vec![message()];
    let mut context = picker(1, 0);
    context.rows = vec![message()];
    context.picker_header_height = 0.0;
    let mut failures = Vec::new();
    for name in Theme::list() {
        let theme = Theme::by_name(name);
        let (fg, bg) = (theme.foreground, theme.background);
        let floor =
            super::color::contrast_ratio(fg, bg).min(super::chrome::SECONDARY_TEXT_CONTRAST);
        for linear in [false, true] {
            let mut colors = Colors::default();
            let background = menu_row_background(
                menu_row_selected(&list, 0),
                &theme,
                theme.accent,
                &mut colors,
                linear,
            );
            let row = menu_row_text_color(&list, &list.rows[0], &theme, background, &mut colors);
            let hint = picker_header_secondary_color(&theme, &mut colors);
            for (role, color, surface) in [("empty state", row, background), ("key hint", hint, bg)]
            {
                let ratio = super::color::contrast_ratio(color, surface);
                if ratio + 0.01 < floor {
                    failures.push(format!("{name} {role}: {ratio:.2}:1 < {floor:.2}:1"));
                }
            }
            let disabled =
                menu_row_text_color(&context, &context.rows[0], &theme, background, &mut colors);
            assert_eq!(disabled, colors.muted(fg, background), "{name}");
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The painter colours a text field's slots through `text_field_slot_color`:
/// a picker header's key hint is secondary text and its prefix and query are
/// text, in every bundled theme; any other field lifts the colour it is given
/// to text contrast against the theme background.
#[test]
fn picker_key_hint_slot_is_secondary_text() {
    let other = Rgb::new(1, 2, 3);
    for name in Theme::list() {
        let theme = Theme::by_name(name);
        let mut colors = Colors::default();
        let secondary = picker_header_secondary_color(&theme, &mut colors);
        let text = colors.text(theme.foreground, theme.background);
        let other_text = colors.text(other, theme.background);
        let slot = |picker, slot, colors: &mut Colors| {
            text_field_slot_color(picker, slot, &theme, other, colors)
        };
        assert_eq!(slot(true, 2, &mut colors), secondary, "{name} key hint");
        assert_eq!(slot(true, 0, &mut colors), text, "{name} prefix");
        assert_eq!(slot(true, 1, &mut colors), text, "{name} query");
        for index in 0..3 {
            assert_eq!(
                slot(false, index, &mut colors),
                other_text,
                "{name} slot {index}"
            );
        }
    }
}

/// A group heading is a whole row in secondary text that is never selected,
/// with a 1 px divider on its top edge, inset like a separator's, unless it
/// is the first row. Options are numbered past headings, both ways.
#[test]
fn heading_rows_get_a_divider_above_and_are_not_options() {
    let theme = Theme::default();
    let mut menu = picker(8, 0);
    for index in [0, 4] {
        menu.rows[index] = ContextMenuRow {
            label: format!("Group {index}"),
            heading: true,
            ..Default::default()
        };
    }
    menu.highlight = 4;
    assert!(
        !menu_row_selected(&menu, 4),
        "a heading is never painted selected"
    );
    let quads = super::overlays::menu_chrome_quads(
        &menu,
        &theme,
        theme.palette[4],
        CELL.0,
        CELL.1,
        &mut Colors::default(),
    );
    let rects = context_menu_row_rects(&menu, CELL);
    let divider_at = |row: usize| {
        let (ax, y, w, _) = rects[row].1;
        quads.iter().any(|q| {
            (q.pos[0] - (ax + 12.0)).abs() < 0.01
                && (q.pos[1] - y).abs() < 0.01
                && (q.size[0] - (w - 24.0)).abs() < 0.01
                && (q.size[1] - 1.0).abs() < 0.01
        })
    };
    assert!(divider_at(4), "a divider above the second heading");
    assert!(!divider_at(0), "none above the first row");
    assert!(!divider_at(2), "none above a command");
    // The heading reads in secondary text, like a picker's message row.
    let mut colors = Colors::default();
    assert_eq!(
        menu_row_text_color(&menu, &menu.rows[4], &theme, theme.background, &mut colors),
        colors.secondary(theme.foreground, theme.background)
    );
    assert_eq!(menu_row_option(&menu.rows, 0), None);
    assert_eq!(menu_row_option(&menu.rows, 1), Some(0));
    assert_eq!(menu_row_option(&menu.rows, 4), None);
    assert_eq!(menu_row_option(&menu.rows, 5), Some(3));
    for option in 0..6 {
        let row = menu_option_row(&menu.rows, option).unwrap();
        assert_eq!(menu_row_option(&menu.rows, row), Some(option));
    }
    assert_eq!(menu_option_row(&menu.rows, 6), None);
}

/// A picker row the pointer lights without selecting paints its own inset,
/// the selection's shape at half its accent, and its label keeps the text
/// contrast it has on the panel. The selected row, a disabled row and a
/// separator never paint one.
#[test]
fn a_prelit_row_paints_a_fainter_inset_than_the_selection() {
    use super::overlays::{MENU_SHADOW_LAYERS, menu_prelight_fill, menu_row_fill};
    let rgba = |c: Rgb| {
        [
            c.r as f32 / 255.0,
            c.g as f32 / 255.0,
            c.b as f32 / 255.0,
            1.0,
        ]
    };
    let surfaces_of = |menu: &ContextMenu, theme: &Theme| {
        menu_level_surfaces(
            menu,
            theme,
            theme.accent,
            CELL,
            1.0,
            &mut Colors::default(),
            true,
        )
    };
    let theme = Theme::by_name("TokyoNight Night");
    let mut menu = picker(8, 0);
    menu.highlight = 1;
    menu.rows[4].prelit = true;
    let surfaces = surfaces_of(&menu, &theme);
    assert_eq!(
        surfaces.len(),
        MENU_SHADOW_LAYERS.len() + 3,
        "shadow, panel, selection and prelight"
    );
    let rects = context_menu_row_rects(&menu, CELL);
    let (selection, prelight) = (&surfaces[surfaces.len() - 2], &surfaces[surfaces.len() - 1]);
    assert_eq!(prelight.size, selection.size, "the selection's inset");
    assert_eq!(prelight.pos[0], selection.pos[0]);
    assert_eq!(
        prelight.pos[1] - rects[4].1.1,
        selection.pos[1] - rects[1].1.1,
        "on its own row"
    );
    let mut colors = Colors::default();
    let fill = menu_prelight_fill(&theme, theme.accent, &mut colors, true);
    assert_eq!(prelight.fill, rgba(fill));
    assert_ne!(fill, theme.background);
    assert_eq!(
        menu_row_fill(&menu, 4, &theme, theme.accent, &mut colors, true),
        fill
    );
    let distance = |c: Rgb| {
        let b = theme.background;
        (i32::from(c.r) - i32::from(b.r)).abs()
            + (i32::from(c.g) - i32::from(b.g)).abs()
            + (i32::from(c.b) - i32::from(b.b)).abs()
    };
    let selected = super::overlays::menu_selection_fill(&theme, theme.accent, &mut colors, true);
    assert!(
        distance(fill) < distance(selected),
        "fainter than the selection"
    );
    for name in Theme::list() {
        let theme = Theme::by_name(name);
        let mut colors = Colors::default();
        let fill = menu_prelight_fill(&theme, theme.accent, &mut colors, true);
        let text = menu_row_text_color(&menu, &menu.rows[4], &theme, fill, &mut colors);
        let floor = super::color::contrast_ratio(theme.foreground, theme.background)
            .min(super::chrome::TEXT_CONTRAST);
        let ratio = super::color::contrast_ratio(text, fill);
        assert!(ratio + 0.01 >= floor, "{name}: {ratio:.2}:1 < {floor:.2}:1");
    }
    // The selected row paints the selection only; a disabled or separator
    // row paints nothing for the pointer.
    for (index, enabled, separator) in [(1, true, false), (4, false, false), (4, true, true)] {
        let mut menu = picker(8, 0);
        menu.highlight = 1;
        menu.rows[index].prelit = true;
        menu.rows[index].enabled = enabled;
        menu.rows[index].separator = separator;
        assert_eq!(
            surfaces_of(&menu, &theme).len(),
            MENU_SHADOW_LAYERS.len() + 2,
            "row {index} enabled {enabled} separator {separator}"
        );
    }
}

#[test]
fn picker_scrollbar_geometry_and_drag_offset_map_full_range() {
    use super::overlays::{picker_scrollbar_geometry, picker_scrollbar_offset_for_y};

    let menu = picker(30, 0);
    let geom = picker_scrollbar_geometry(&menu, CELL, 1.0).expect("overflowing picker has bar");
    assert_eq!(geom.max_offset, 22);
    assert!(geom.thumb.3 >= 16.0);
    assert!(geom.hit_track.2 >= 12.0);
    let center_grab = geom.thumb.3 * 0.5;
    assert_eq!(
        picker_scrollbar_offset_for_y(&geom, geom.track.1, center_grab),
        0
    );
    assert_eq!(
        picker_scrollbar_offset_for_y(&geom, geom.track.1 + geom.track.3, center_grab),
        geom.max_offset
    );
    let mid = picker_scrollbar_offset_for_y(&geom, geom.track.1 + geom.track.3 * 0.5, center_grab);
    assert!(mid > 0 && mid < geom.max_offset, "mid={mid}");
    assert_eq!(
        picker_scrollbar_offset_for_y(&geom, geom.thumb.1 + 4.0, 4.0),
        0
    );
    assert_eq!(
        picker_scrollbar_offset_for_y(&geom, geom.track.1 + geom.track.3 - geom.thumb.3 + 4.0, 4.0),
        geom.max_offset
    );

    let short = picker(4, 0);
    assert!(picker_scrollbar_geometry(&short, CELL, 1.0).is_none());
}
