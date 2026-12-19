//! How the Settings panel paints its state: the category it marks as open,
//! the focused row and the row under the pointer.

use super::settings::{SettingsTextKind, settings_colors, settings_text_color};
use super::*;

fn panel(query: &str) -> SettingsOverlay {
    SettingsOverlay {
        categories: (0..4).map(|i| format!("Category {i}")).collect(),
        active_category: 2,
        title: "Category 2".into(),
        search_query: query.into(),
        reset_label: "Reset".into(),
        rows: (0..4)
            .map(|i| SettingsRow {
                label: format!("Setting {i}"),
                value: "14 px".into(),
                description: "Description".into(),
                category: i % 4,
                reset: Some(true),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

/// While a search lists results from every category, no category is
/// marked as open, in its fill or in its ink.
#[test]
fn a_search_marks_no_category_as_open() {
    assert_eq!(panel("").highlighted_category(), Some(2));
    assert_eq!(panel("font").highlighted_category(), None);
    let theme = kettle_config::Theme::by_name("Kettle Day");
    let mut colors = chrome::Colors::default();
    let palette = settings_colors(&theme, theme.accent, true, &mut colors);
    let ink = |set: &SettingsOverlay, index, colors: &mut chrome::Colors| {
        settings_text_color(
            set,
            SettingsTextKind::Category(index),
            &palette,
            &theme,
            colors,
        )
    };
    let browsing = panel("");
    let searching = panel("font");
    assert_eq!(
        ink(&browsing, 2, &mut colors),
        colors.text(theme.foreground, palette.selected)
    );
    assert_eq!(
        ink(&searching, 2, &mut colors),
        ink(&searching, 1, &mut colors)
    );
    // The painter fills only the highlighted category.
    let source: String = crate::production_source().split_whitespace().collect();
    assert!(source.contains(
        "ifletSome(Some(r))=set.highlighted_category().and_then(|index|layout.category_rects.get(index))"
    ));
    assert!(!source.contains("layout.category_rects.get(set.active_category)"));
}

#[test]
fn hovered_value_and_text_chips_compute_contrast_against_pressable_well() {
    let theme = kettle_config::Theme::by_name("TokyoNight Day");
    let mut colors = chrome::Colors::default();
    let palette = settings_colors(&theme, theme.accent, true, &mut colors);
    let expected = colors.text(
        theme.foreground,
        super::settings::settings_pressable(palette.well),
    );
    assert_ne!(expected, colors.text(theme.foreground, palette.well));
    for control in [
        SettingsControl::Value,
        SettingsControl::Text,
        SettingsControl::Number,
    ] {
        let mut set = panel("");
        set.rows[0].control = control;
        set.hover = Some(SettingsHover::Value(0));
        assert_eq!(
            settings_text_color(
                &set,
                SettingsTextKind::Value(0),
                &palette,
                &theme,
                &mut colors
            ),
            expected
        );
    }
}

/// The focused row's fill, and the open category's, stand out from the
/// panel by 1.3:1 in every bundled theme, light and dark, in both blend
/// modes and with the theme's, a palette and a GNOME desktop's accent, so
/// the fill marks focus along with its bar; Kettle Day's was 1.07:1. The
/// row's label keeps 4.5:1 on it, its description the text floor, and the
/// bar 3:1 against the panel and the fill. A fill that already stood out
/// keeps the light tint it had.
#[test]
fn the_focused_row_fill_stands_out_in_every_theme() {
    use super::chrome::{ICON_CONTRAST, TEXT_CONTRAST};
    use super::color::contrast_ratio as ratio;
    use super::settings::{SETTINGS_SELECTED_ALPHA, SETTINGS_SELECTED_CONTRAST};
    let mut colors = chrome::Colors::default();
    let mut failures = Vec::new();
    for name in kettle_config::Theme::list() {
        let theme = kettle_config::Theme::by_name(name);
        let bg = theme.background;
        for linear in [true, false] {
            for accent in [
                theme.accent,
                theme.palette[4],
                kettle_config::Rgb::new(0xbb, 0x99, 0xf8),
            ] {
                let palette = settings_colors(&theme, accent, linear, &mut colors);
                let at = format!("{name} linear={linear} accent={accent:?}");
                let fill = ratio(palette.selected, bg);
                if fill + 0.005 < SETTINGS_SELECTED_CONTRAST {
                    failures.push(format!("{at}: fill {fill:.3}"));
                }
                let light = color::over(bg, accent, SETTINGS_SELECTED_ALPHA, linear);
                if ratio(light, bg) >= SETTINGS_SELECTED_CONTRAST && palette.selected != light {
                    failures.push(format!("{at}: a fill that stood out changed"));
                }
                let label = colors.text(theme.foreground, palette.selected);
                for (role, ink, floor) in [
                    ("label", label, TEXT_CONTRAST),
                    ("description", palette.description_selected, TEXT_CONTRAST),
                    ("bar on the fill", palette.focus, ICON_CONTRAST),
                ] {
                    if ratio(ink, palette.selected) + 0.005 < floor {
                        failures.push(format!("{at}: {role} {:.3}", ratio(ink, palette.selected)));
                    }
                }
                if ratio(palette.focus, bg) + 0.005 < ICON_CONTRAST {
                    failures.push(format!("{at}: bar {:.3}", ratio(palette.focus, bg)));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    let day = kettle_config::Theme::by_name("Kettle Day");
    let palette = settings_colors(&day, day.accent, true, &mut colors);
    assert!(ratio(palette.selected, day.background) >= SETTINGS_SELECTED_CONTRAST - 0.005);
}

fn hover_panel() -> SettingsOverlay {
    let mut set = panel("");
    set.categories = (0..11).map(|i| format!("Category {i}")).collect();
    set.active_category = 2;
    for (index, (control, reset, disabled)) in [
        (SettingsControl::Choice, Some(true), false),
        (SettingsControl::Toggle(true), None, false),
        (SettingsControl::Value, Some(true), false),
        (SettingsControl::Choice, Some(true), true),
    ]
    .into_iter()
    .enumerate()
    {
        let row = &mut set.rows[index];
        (row.control, row.reset, row.disabled) = (control, reset, disabled);
    }
    set.rows[0].value = "Bar".into();
    set.focused_row = 1;
    set
}

fn center((x, y, w, h): Rect4) -> (f32, f32) {
    (x + w / 2.0, y + h / 2.0)
}

/// The pointer's hover target: a row that applies, its choice or an
/// enabled Reset, a category other than the open one, a strip arrow, and
/// nothing over the search field, a row that does not apply or outside.
#[test]
fn hover_finds_rows_controls_and_categories() {
    let set = hover_panel();
    for surface in [(1280.0, 820.0), (600.0, 820.0)] {
        let layout = settings_layout(&set, (8.4, 17.5), surface, 8.4, 1.0);
        let row = |index: usize| layout.rows.iter().find(|row| row.index == index).unwrap();
        let at = |point| layout.hover_at(&set, point);
        assert_eq!(at(center(row(1).label_rect)), Some(SettingsHover::Row(1)));
        assert_eq!(
            at(center(row(1).chip_rect)),
            Some(SettingsHover::Switch(1)),
            "the focused row's switch"
        );
        assert_eq!(at(center(row(0).chip_rect)), Some(SettingsHover::Choice(0)));
        assert_eq!(at(center(row(0).label_rect)), Some(SettingsHover::Row(0)));
        let reset = row(2).reset.expect("a changed row shows Reset");
        assert_eq!(at(center(reset.rect)), Some(SettingsHover::Reset(2)));
        assert_eq!(at(center(row(3).rect)), None, "a row that does not apply");
        assert_eq!(at(center(layout.search_rect)), None);
        assert_eq!(at((1.0, 1.0)), None);
        let open = layout.category_rects[2].expect("the open category shows");
        assert_eq!(at(center(open)), None);
        let (other, rect) = layout
            .category_rects
            .iter()
            .enumerate()
            .find_map(|(index, rect)| rect.filter(|_| index != 2).map(|rect| (index, rect)))
            .unwrap();
        assert_eq!(at(center(rect)), Some(SettingsHover::Category(other)));
        if surface.0 < 640.0 {
            let (_, next) = layout.category_next.expect("the strip overflows");
            assert_eq!(at(center(next)), Some(SettingsHover::Arrow(true)));
        }
        // While a search lists results, every category takes the prelight.
        let mut searching = set.clone();
        searching.search_query = "x".into();
        assert_eq!(
            layout.hover_at(&searching, center(open)),
            Some(SettingsHover::Category(2))
        );
    }
    // The Reset a focused row at its default shows dimmed acts on the row.
    let mut set = hover_panel();
    set.rows[2].reset = Some(false);
    set.focused_row = 2;
    let layout = settings_layout(&set, (8.4, 17.5), (1280.0, 820.0), 8.4, 1.0);
    let row = layout.rows.iter().find(|row| row.index == 2).unwrap();
    let reset = row.reset.expect("the focused row shows a dimmed Reset");
    assert!(!reset.enabled);
    assert_eq!(
        layout.hover_at(&set, center(reset.rect)),
        Some(SettingsHover::Row(2))
    );
}

/// The prelight is the theme's selection colour at 40% over the panel,
/// with no focus bar; the focused row keeps its own fill under the pointer,
/// and a row that does not apply takes none. Reset and a choice under the
/// pointer take a dialog button's 0.09 hover mix.
#[test]
fn hover_prelight_stays_apart_from_the_keyboard_focus() {
    use super::settings::{
        SETTINGS_HOVER_ALPHA, SettingsRowFill, settings_pressable, settings_row_fill,
        settings_row_surfaces,
    };
    let mut set = hover_panel();
    for (hover, row, fill) in [
        (SettingsHover::Row(0), 0, SettingsRowFill::Hovered),
        (SettingsHover::Choice(0), 0, SettingsRowFill::Hovered),
        (SettingsHover::Reset(2), 2, SettingsRowFill::Hovered),
        (SettingsHover::Row(1), 1, SettingsRowFill::Focused),
        (SettingsHover::Row(3), 3, SettingsRowFill::Panel),
        (SettingsHover::Category(0), 0, SettingsRowFill::Panel),
    ] {
        set.hover = Some(hover);
        assert_eq!(settings_row_fill(&set, row), fill, "{hover:?}");
        assert_eq!(set.focused_row, 1, "hover never moves the focus");
    }
    let theme = kettle_config::Theme::by_name("TokyoNight Night");
    let bg = theme.background;
    let mut colors = chrome::Colors::default();
    let palette = settings_colors(&theme, theme.accent, true, &mut colors);
    assert_eq!(
        palette.hover,
        color::over(bg, theme.selection_background, SETTINGS_HOVER_ALPHA, true)
    );
    assert_ne!(palette.hover, palette.selected);
    assert_eq!(settings_pressable(bg), super::confirm::button_mix(bg, 0.09));
    assert_ne!(settings_pressable(bg), bg);
    let layout = settings_layout(&set, (8.4, 17.5), (1280.0, 820.0), 8.4, 1.0);
    let row = |index: usize| layout.rows.iter().find(|row| row.index == index).unwrap();
    let ink = bg;
    let surfaces = |index: usize, hover| {
        settings_row_surfaces(
            row(index),
            &set.rows[index],
            &palette,
            ink,
            (SettingsRowFill::Hovered, hover),
            1.0,
        )
    };
    // A choice joined to its Reset: the outline's fill is the choice's, and
    // the Reset's inside is painted over it.
    let choice = surfaces(0, Some(SettingsHover::Choice(0)));
    assert_eq!(choice[0].fill, settings_pressable(bg));
    assert_eq!(choice[1].fill, bg);
    let reset = surfaces(0, Some(SettingsHover::Reset(0)));
    assert_eq!(reset[0].fill, bg);
    assert_eq!(reset[1].fill, settings_pressable(bg));
    let resting = surfaces(0, Some(SettingsHover::Row(0)));
    assert_eq!((resting[0].fill, resting[1].fill), (bg, bg));
    assert_eq!(resting[0].stroke, palette.hover_control);
    // The painter fills a hovered row with the prelight and no bar, and
    // the strip's arrows and the categories under the pointer too.
    let source: String = crate::production_source().split_whitespace().collect();
    for needle in [
        "settings::SettingsRowFill::Hovered=>{shape(row.rect,hover,1.0,hover,0.0,4.0);}",
        "ifletSome(SettingsHover::Category(index))=set.hover&&letSome(Some(r))=layout.category_rects.get(index){shape(*r,hover,1.0,hover,0.0,4.0);}",
        "letfill=ifset.hover==Some(SettingsHover::Arrow(next)){settings::settings_pressable(theme.background)}else{theme.background};",
    ] {
        assert!(source.contains(needle), "missing: {needle}");
    }
}

/// On the prelight, a row's label keeps 4.5:1, its description the text
/// floor, and its outlines 3:1 against the prelight and the panel; on a
/// hovered choice or Reset the value and the word keep 4.5:1. Every bundled
/// theme, both blend modes, two accents.
#[test]
fn hover_inks_meet_their_floors() {
    use super::chrome::{ICON_CONTRAST, TEXT_CONTRAST};
    use super::color::contrast_ratio as ratio;
    let mut colors = chrome::Colors::default();
    let mut failures = Vec::new();
    for name in kettle_config::Theme::list() {
        let theme = kettle_config::Theme::by_name(name);
        let bg = theme.background;
        for linear in [true, false] {
            for accent in [theme.accent, kettle_config::Rgb::new(0xbb, 0x99, 0xf8)] {
                let palette = settings_colors(&theme, accent, linear, &mut colors);
                let at = format!("{name} linear={linear} accent={accent:?}");
                let hover = palette.hover;
                // Some ink reaches `floor` on every one of `surfaces`.
                let reachable = |surfaces: &[kettle_config::Rgb], floor: f64| {
                    [
                        kettle_config::Rgb::new(0, 0, 0),
                        kettle_config::Rgb::new(255, 255, 255),
                    ]
                    .into_iter()
                    .any(|ink| surfaces.iter().all(|surface| ratio(ink, *surface) >= floor))
                };
                let mut check = |role: &str, ink, surfaces: &[kettle_config::Rgb], floor: f64| {
                    if !reachable(surfaces, floor) {
                        return;
                    }
                    for surface in surfaces {
                        if ratio(ink, *surface) + 0.005 < floor {
                            failures.push(format!("{at}: {role} {:.3}", ratio(ink, *surface)));
                        }
                    }
                };
                let label = colors.text(theme.foreground, hover);
                check("label", label, &[hover], TEXT_CONTRAST);
                check(
                    "description",
                    palette.description_hover,
                    &[hover],
                    TEXT_CONTRAST,
                );
                check(
                    "outline",
                    palette.hover_control,
                    &[bg, hover],
                    ICON_CONTRAST,
                );
                check(
                    "unavailable",
                    palette.hover_unavailable_control,
                    &[bg, hover],
                    ICON_CONTRAST,
                );
                check(
                    "well outline",
                    palette.hover_well_control,
                    &[bg, hover, palette.well],
                    ICON_CONTRAST,
                );
                let mut set = hover_panel();
                for (hover, kind) in [
                    (SettingsHover::Choice(0), SettingsTextKind::Value(0)),
                    (SettingsHover::Reset(2), SettingsTextKind::Reset(2)),
                ] {
                    set.hover = Some(hover);
                    let ink = settings_text_color(&set, kind, &palette, &theme, &mut colors);
                    if ratio(ink, super::settings::settings_pressable(bg)) + 0.005 < TEXT_CONTRAST {
                        failures.push(format!("{at}: {hover:?} text"));
                    }
                }
                // A switch's thumb and symbol on its own hover fill, on and
                // off: it holds no words.
                for (role, ink, track) in [
                    ("on", palette.switch_thumb, palette.switch_on),
                    ("off", palette.switch_off_ink, palette.well),
                ] {
                    let fill = super::settings::settings_pressable(track);
                    if ratio(ink, fill) + 0.005 < ICON_CONTRAST {
                        failures.push(format!(
                            "{at}: switch {role} symbol {:.3}",
                            ratio(ink, fill)
                        ));
                    }
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The focused row's switch answers the pointer: the row keeps its focus
/// fill and bar, and the switch's own track takes a button's hover mix, on
/// or off, its thumb and symbol keeping 3:1 against it. Before, a switch
/// hit counted as the row, whose prelight the focus fill hides, so nothing
/// changed.
#[test]
fn a_switch_under_the_pointer_answers_it_on_the_focused_row() {
    use super::color::contrast_ratio as ratio;
    use super::settings::{
        SettingsRowFill, settings_pressable, settings_row_fill, settings_row_surfaces,
        settings_text_items,
    };
    let theme = kettle_config::Theme::by_name("TokyoNight Night");
    let (bg, accent) = (theme.background, theme.accent);
    let mut colors = chrome::Colors::default();
    let palette = settings_colors(&theme, accent, true, &mut colors);
    for on in [true, false] {
        let mut set = hover_panel();
        set.rows[1].control = SettingsControl::Toggle(on);
        set.hover = Some(SettingsHover::Switch(1));
        assert_eq!(settings_row_fill(&set, 1), SettingsRowFill::Focused);
        let layout = settings_layout(&set, (8.4, 17.5), (1280.0, 820.0), 8.4, 1.0);
        let row = layout.rows.iter().find(|row| row.index == 1).unwrap();
        let surfaces = |hover| {
            settings_row_surfaces(
                row,
                &set.rows[1],
                &palette,
                bg,
                (SettingsRowFill::Focused, hover),
                1.0,
            )
        };
        let resting = if on { palette.switch_on } else { palette.well };
        assert_eq!(surfaces(None)[0].fill, resting);
        let hovered = surfaces(Some(SettingsHover::Switch(1)));
        assert_eq!(hovered[0].fill, settings_pressable(resting));
        assert_eq!(surfaces(Some(SettingsHover::Switch(0)))[0].fill, resting);
        let ink = if on {
            palette.switch_thumb
        } else {
            palette.switch_off_ink
        };
        for part in hovered.iter().skip(1).filter(|part| part.stroke == ink) {
            assert!(ratio(ink, hovered[0].fill) >= 3.0, "on={on} {part:?}");
        }
        assert!(
            !settings_text_items(&set, &layout, 8.4)
                .iter()
                .any(|item| item.kind == SettingsTextKind::Value(1)),
            "on={on}: the switch holds no words"
        );
    }
}

/// Where `icon` draws when centred in `button`: the bounding box of its
/// quads, `(left, top, right, bottom)`.
fn icon_ink_box(
    icon: super::header_icons::HeaderIcon,
    button: Rect4,
    scale: f32,
) -> (f32, f32, f32, f32) {
    let mut quads = Vec::new();
    super::header_icons::push_header_icon(
        &mut quads,
        icon,
        button,
        kettle_config::Rgb::new(255, 255, 255),
        scale,
        &mut super::header_icons::IconMasks::default(),
    );
    assert!(!quads.is_empty(), "{icon:?} in {button:?}");
    quads.iter().fold(
        (f32::MAX, f32::MAX, f32::MIN, f32::MIN),
        |(l, t, r, b), quad| {
            (
                l.min(quad.pos[0]),
                t.min(quad.pos[1]),
                r.max(quad.pos[0] + quad.size[0]),
                b.max(quad.pos[1] + quad.size[1]),
            )
        },
    )
}

/// A stepping choice's step zones are squares as tall as its chip, one at
/// each end: the pointer steps there and nowhere past them, the hover fills
/// that square alone, and its chevron is drawn centred in it. The value sits
/// between the squares and keeps its ink while the pointer is on a chevron,
/// since its own fill does not move. The strip's arrows centre theirs too.
#[test]
fn choice_step_zones_fit_their_chevrons() {
    use super::header_icons::HeaderIcon;
    use super::settings::{
        SettingsRowFill, settings_chevrons, settings_pressable, settings_row_surfaces,
        settings_text_items,
    };
    let mut set = hover_panel();
    set.rows[0].value = "Catppuccin Macchiato".into();
    let theme = kettle_config::Theme::by_name("TokyoNight Day");
    let (fg, bg) = (theme.foreground, theme.background);
    let mut colors = chrome::Colors::default();
    let palette = settings_colors(&theme, theme.accent, true, &mut colors);
    assert_ne!(colors.text(fg, bg), colors.text(fg, settings_pressable(bg)));
    let centred = |ink: (f32, f32, f32, f32), (x, y, w, h): Rect4, what: &str| {
        let (l, t, r, b) = ink;
        assert!(
            l >= x && t >= y && r <= x + w && b <= y + h,
            "{what}: {ink:?} outside"
        );
        let (dx, dy) = ((l + r - 2.0 * x - w) * 0.5, (t + b - 2.0 * y - h) * 0.5);
        assert!(
            dx.abs() <= 1.0 && dy.abs() <= 1.0,
            "{what}: off centre by {dx},{dy}"
        );
    };
    for (scale, surface) in [(1.0_f32, (1280.0, 820.0)), (2.0, (600.0, 820.0))] {
        set.hover = None;
        let layout = settings_layout(
            &set,
            (8.4 * scale, 17.5 * scale),
            (surface.0 * scale, surface.1 * scale),
            8.4 * scale,
            scale,
        );
        let row = layout.rows.iter().find(|row| row.index == 0).unwrap();
        let (cx, cy, cw, ch) = row.chip_rect;
        let mid_y = cy + ch * 0.5;
        let (back, forward) = (row.choice_step_rect(-1), row.choice_step_rect(1));
        assert_eq!(back, (cx, cy, ch, ch), "{scale}x");
        assert_eq!(forward, (cx + cw - ch, cy, ch, ch), "{scale}x");
        let value_rect = row.choice_value_rect();
        assert_eq!(value_rect, (cx + ch, cy, cw - 2.0 * ch, ch), "{scale}x");
        let value = settings_text_items(&set, &layout, 8.4 * scale)
            .into_iter()
            .find(|item| item.kind == SettingsTextKind::Value(0))
            .unwrap();
        assert_eq!(value.text, "Catppuccin Macchiato");
        assert!(
            value.rect.0 >= value_rect.0 && value.rect.0 + value.rect.2 <= forward.0,
            "{scale}x: value {:?} runs into a step zone",
            value.rect
        );
        assert_eq!(
            layout.choice_click_direction(&set, 0, (back.0 + back.2 + 0.5, mid_y)),
            None
        );
        assert_eq!(
            layout.choice_click_direction(&set, 0, (forward.0 - 0.5, mid_y)),
            None
        );
        for (dir, zone, icon) in [
            (-1, back, HeaderIcon::ChevronLeft),
            (1, forward, HeaderIcon::ChevronRight),
        ] {
            let (zx, zy, zw, zh) = zone;
            for x in [zx + 0.5, zx + zw * 0.5, zx + zw - 0.5] {
                assert_eq!(
                    layout.choice_click_direction(&set, 0, (x, mid_y)),
                    Some(dir),
                    "{scale}x at {x}"
                );
            }
            set.hover = Some(SettingsHover::ChoiceStep(0, dir));
            let pressed: Vec<_> = settings_row_surfaces(
                row,
                &set.rows[0],
                &palette,
                bg,
                (SettingsRowFill::Hovered, set.hover),
                scale,
            )
            .into_iter()
            .filter(|part| part.fill == settings_pressable(bg))
            .map(|part| part.rect)
            .collect();
            assert_eq!(
                pressed,
                [(zx + scale, zy + scale, zw - 2.0 * scale, zh - 2.0 * scale)],
                "{scale}x: the hover fills its square alone"
            );
            assert_eq!(
                settings_text_color(
                    &set,
                    SettingsTextKind::Value(0),
                    &palette,
                    &theme,
                    &mut colors
                ),
                colors.text(fg, bg),
                "{scale}x: the value's ink follows its own fill"
            );
            let chevrons = settings_chevrons(&set, &layout, &palette, &theme, &mut colors);
            let ours: Vec<_> = chevrons
                .iter()
                .filter(|chevron| chevron.rect == back || chevron.rect == forward)
                .collect();
            assert_eq!(ours.len(), 2, "{scale}x");
            for chevron in ours {
                let hovered = chevron.rect == zone;
                assert_eq!(chevron.icon == icon, hovered, "{scale}x");
                let under = if hovered { settings_pressable(bg) } else { bg };
                assert_eq!(chevron.ink, colors.text(fg, under), "{scale}x");
            }
            centred(
                icon_ink_box(icon, zone, scale),
                zone,
                &format!("{scale}x {icon:?}"),
            );
        }
        // The row that does not apply mutes its chevrons like its value.
        let disabled = layout.rows.iter().find(|row| row.index == 3).unwrap();
        let chevrons = settings_chevrons(&set, &layout, &palette, &theme, &mut colors);
        for dir in [-1, 1] {
            let chevron = chevrons
                .iter()
                .find(|chevron| chevron.rect == disabled.choice_step_rect(dir))
                .unwrap();
            assert_eq!(chevron.ink, colors.muted(fg, bg), "{scale}x");
        }
        // The overflowing strip's arrows: a chevron centred in each box.
        if let Some((_, next)) = layout.category_next {
            let chevron = chevrons
                .iter()
                .find(|chevron| chevron.rect == next)
                .unwrap();
            assert_eq!(chevron.icon, HeaderIcon::ChevronRight);
            centred(icon_ink_box(chevron.icon, next, scale), next, "strip ›");
        } else {
            assert!(surface.0 >= 640.0, "a narrow panel's strip overflows");
        }
    }
}

#[test]
fn choice_chevrons_and_overflow_scrollbar_thumb_work_cleanly() {
    use super::settings::settings_scrollbar_thumb;

    let mut set = hover_panel();
    let layout = settings_layout(&set, (8.4, 17.5), (1280.0, 820.0), 8.4, 1.0);
    let choice_row = layout.rows.iter().find(|r| r.index == 0).unwrap();
    let (cx, cy, cw, ch) = choice_row.chip_rect;
    let mid_y = cy + ch * 0.5;
    assert_eq!(
        layout.choice_click_direction(&set, 0, (cx + 2.0, mid_y)),
        Some(-1)
    );
    assert_eq!(
        layout.choice_click_direction(&set, 0, (cx + cw * 0.5, mid_y)),
        None
    );
    assert_eq!(
        layout.choice_click_direction(&set, 0, (cx + cw - 2.0, mid_y)),
        Some(1)
    );
    assert_eq!(
        layout.hover_at(&set, (cx + 2.0, mid_y)),
        Some(SettingsHover::ChoiceStep(0, -1))
    );
    assert_eq!(
        layout.hover_at(&set, (cx + cw - 2.0, mid_y)),
        Some(SettingsHover::ChoiceStep(0, 1))
    );
    let value_row = layout.rows.iter().find(|r| r.index == 2).unwrap();
    assert_eq!(
        layout.hover_at(&set, center(value_row.chip_rect)),
        Some(SettingsHover::Value(2))
    );
    // A number row draws no chevrons: a click at either edge of its chip
    // has no direction, so it steps forward as a click always did.
    let (vx, vy, vw, vh) = value_row.chip_rect;
    for x in [vx + 2.0, vx + vw * 0.5, vx + vw - 2.0] {
        assert_eq!(
            layout.choice_click_direction(&set, 2, (x, vy + vh * 0.5)),
            None,
            "number row at x={x}"
        );
        assert_eq!(
            layout.hover_at(&set, (x, vy + vh * 0.5)),
            Some(SettingsHover::Value(2))
        );
    }
    // 4 rows fit easily at 1280x820 -> no scrollbar thumb.
    assert_eq!(settings_scrollbar_thumb(&layout, set.rows.len()), None);

    // 20 rows overflow the panel -> scrollbar thumb appears and moves with scroll_offset.
    for i in 4..20 {
        set.rows.push(SettingsRow {
            label: format!("Setting {i}"),
            value: "Value".into(),
            description: "Description".into(),
            category: 2,
            ..Default::default()
        });
    }
    let top_layout = settings_layout(&set, (8.4, 17.5), (900.0, 480.0), 8.4, 1.0);
    assert!(top_layout.max_first > 0);
    let top_thumb = settings_scrollbar_thumb(&top_layout, set.rows.len()).expect("thumb at top");
    set.scroll_offset = Some(top_layout.max_first + 99);
    let bottom_layout = settings_layout(&set, (8.4, 17.5), (900.0, 480.0), 8.4, 1.0);
    assert_eq!(bottom_layout.first_row, bottom_layout.max_first);
    let bottom_thumb =
        settings_scrollbar_thumb(&bottom_layout, set.rows.len()).expect("thumb at bottom");
    assert!(bottom_thumb.1 > top_thumb.1);

    let sb = super::settings::settings_scrollbar_geometry(&top_layout, set.rows.len())
        .expect("interactive scrollbar geometry");
    assert_eq!(
        top_layout.hover_at(&set, center(sb.thumb)),
        Some(SettingsHover::Scrollbar)
    );
    let center_grab = sb.thumb.3 * 0.5;
    assert_eq!(
        super::settings::settings_scrollbar_offset_for_y(&sb, sb.track.1, center_grab),
        0
    );
    assert_eq!(
        super::settings::settings_scrollbar_offset_for_y(&sb, sb.track.1 + sb.track.3, center_grab,),
        sb.max_first
    );
    assert_eq!(
        super::settings::settings_scrollbar_offset_for_y(
            &sb,
            sb.track.1 + sb.track.3 - sb.thumb.3 + 5.0,
            5.0,
        ),
        sb.max_first
    );
    for name in kettle_config::Theme::list() {
        let theme = kettle_config::Theme::by_name(name);
        let mut colors = super::chrome::Colors::default();
        let thumb = super::overlays::picker_scroll_thumb_color(&theme, &mut colors);
        let ratio = super::color::contrast_ratio(thumb, theme.background);
        assert!(
            ratio + 0.01 >= super::chrome::ICON_CONTRAST,
            "{name}: settings scrollbar thumb {ratio:.2}:1 < 3:1"
        );
    }
}

#[test]
fn settings_cursor_preview_reflects_shape_blink_unfocused_and_header_room() {
    use super::settings::{
        SettingsCursorPreview, settings_cursor_preview_rect, settings_cursor_preview_surfaces,
    };
    use kettle_config::{CursorStyle, CursorUnfocusedStyle};

    let mut set = hover_panel();
    let theme = kettle_config::Theme::by_name("Catppuccin Mocha");
    let mut colors = super::chrome::Colors::default();
    let palette = super::settings::settings_colors(&theme, theme.accent, false, &mut colors);
    let focus = theme.accent;

    // Without cursor_preview, nothing is placed or painted.
    let wide = settings_layout(&set, (8.4, 17.5), (1280.0, 820.0), 8.4, 1.0);
    assert!(settings_cursor_preview_rect(&set, &wide).is_none());
    assert!(settings_cursor_preview_surfaces(&set, &wide, &palette, &theme, focus, 1.0).is_empty());

    // With cursor_preview on a wide header, pill fits inside title_rect without
    // overlapping the title, hides focused cell during blink-off, and omits
    // unfocused cell when Hidden.
    set.cursor_preview = Some(SettingsCursorPreview {
        style: CursorStyle::Bar,
        unfocused_style: CursorUnfocusedStyle::Hollow,
        blink: true,
        blink_on: true,
        preview_unfocused: false,
    });
    let rect = settings_cursor_preview_rect(&set, &wide).expect("preview fits wide header");
    assert!(
        rect.0 >= wide.title_rect.0
            && rect.0 + rect.2 <= wide.title_rect.0 + wide.title_rect.2 + 0.5
    );
    let on = settings_cursor_preview_surfaces(&set, &wide, &palette, &theme, focus, 1.0);
    assert_eq!(
        on.len(),
        5,
        "well + divider + accent + focused bar + hollow unfocused"
    );
    assert!(
        on[3].rect.2 < on[4].rect.2,
        "bar cursor is narrower than hollow block"
    );

    set.cursor_preview.as_mut().unwrap().blink_on = false;
    let off = settings_cursor_preview_surfaces(&set, &wide, &palette, &theme, focus, 1.0);
    assert_eq!(off.len(), 4, "blink-off hides focused cursor cell");

    set.cursor_preview = Some(SettingsCursorPreview {
        style: CursorStyle::Underline,
        unfocused_style: CursorUnfocusedStyle::Hidden,
        blink: false,
        blink_on: false,
        preview_unfocused: true,
    });
    let hidden = settings_cursor_preview_surfaces(&set, &wide, &palette, &theme, focus, 1.0);
    assert_eq!(
        hidden.len(),
        4,
        "steady underline shown even if blink_on=false; hidden unfocused omitted"
    );
    assert!(
        hidden[3].rect.3 < 4.0,
        "underline cursor is a bottom stroke"
    );
}

#[test]
fn number_chips_step_hover_and_hold_width_while_editing() {
    use super::settings::{settings_chevrons, settings_pressable};
    let theme = kettle_config::Theme::by_name("TokyoNight Day");
    let mut colors = chrome::Colors::default();
    let palette = settings_colors(&theme, theme.accent, true, &mut colors);
    let well_ink = colors.text(theme.foreground, palette.well);
    assert_ne!(
        well_ink,
        colors.text(theme.foreground, settings_pressable(palette.well))
    );
    assert_ne!(well_ink, colors.text(theme.foreground, theme.background));
    let mut set = hover_panel();
    set.rows[0].control = SettingsControl::Number;
    set.rows[0].value = "86%".into();
    set.rows[0].value_cols = 4;
    assert!(set.rows[0].steps());
    let layout = settings_layout(&set, (8.4, 17.5), (1280.0, 820.0), 8.4, 1.0);
    let row = layout.rows.iter().find(|r| r.index == 0).unwrap();
    let (back, fwd, mid) = (
        row.choice_step_rect(-1),
        row.choice_step_rect(1),
        row.choice_value_rect(),
    );
    let center = |r: Rect4| (r.0 + r.2 * 0.5, r.1 + r.3 * 0.5);
    assert_eq!(
        layout.hover_at(&set, center(back)),
        Some(SettingsHover::ChoiceStep(0, -1))
    );
    assert_eq!(
        layout.hover_at(&set, center(fwd)),
        Some(SettingsHover::ChoiceStep(0, 1))
    );
    assert_eq!(
        layout.hover_at(&set, center(mid)),
        Some(SettingsHover::Value(0))
    );
    for (hover, expect_back, expect_fwd) in [
        (None, palette.well, palette.well),
        (
            Some(SettingsHover::ChoiceStep(0, -1)),
            settings_pressable(palette.well),
            palette.well,
        ),
        (
            Some(SettingsHover::Value(0)),
            settings_pressable(palette.well),
            settings_pressable(palette.well),
        ),
    ] {
        set.hover = hover;
        let chevrons = settings_chevrons(&set, &layout, &palette, &theme, &mut colors);
        for (rect, bg) in [(back, expect_back), (fwd, expect_fwd)] {
            let ink = chevrons.iter().find(|c| c.rect == rect).unwrap().ink;
            assert_eq!(ink, colors.text(theme.foreground, bg), "{hover:?}");
        }
    }
    set.rows[0].step_at_bound = (true, false);
    assert_eq!(layout.choice_click_direction(&set, 0, center(back)), None);
    assert_eq!(
        layout.hover_at(&set, center(back)),
        Some(SettingsHover::Row(0))
    );
    set.hover = Some(SettingsHover::ChoiceStep(0, -1));
    assert_eq!(
        settings_chevrons(&set, &layout, &palette, &theme, &mut colors)
            .iter()
            .find(|c| c.rect == back)
            .unwrap()
            .ink,
        colors.muted(theme.foreground, palette.well)
    );
    set.hover = Some(SettingsHover::Value(0));
    assert_eq!(
        settings_chevrons(&set, &layout, &palette, &theme, &mut colors)
            .iter()
            .find(|c| c.rect == back)
            .unwrap()
            .ink,
        colors.muted(theme.foreground, settings_pressable(palette.well))
    );
    set.hover = None;
    set.rows[0].value.clear();
    assert!(!set.rows[0].steps());
    let editing = settings_layout(&set, (8.4, 17.5), (1280.0, 820.0), 8.4, 1.0);
    assert_eq!(
        editing.hover_at(&set, center(back)),
        Some(SettingsHover::Value(0))
    );
    let edit_row = editing.rows.iter().find(|r| r.index == 0).unwrap();
    assert_eq!(edit_row.chip_rect, row.chip_rect);
    assert_eq!(edit_row.reset, row.reset);
    assert!(
        !settings_chevrons(&set, &editing, &palette, &theme, &mut colors)
            .iter()
            .any(|c| c.rect == back || c.rect == fwd)
    );
}
