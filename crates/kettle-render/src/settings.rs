use super::{Rect4, display_width, fit_single_line_label};
use kettle_config::Rgb;

/// Live cursor preview shown while editing cursor preferences in Settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingsCursorPreview {
    pub style: kettle_config::CursorStyle,
    pub unfocused_style: kettle_config::CursorUnfocusedStyle,
    pub blink: bool,
    pub blink_on: bool,
    /// True when `cursor-unfocused-style` is focused, so the real terminal
    /// cursor behind Settings previews the unfocused style and the swatch
    /// highlights the unfocused half.
    pub preview_unfocused: bool,
}

/// Resolved settings data. Every consumer uses `settings_layout` for placement.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SettingsOverlay {
    pub categories: Vec<String>,
    pub label_cols: usize,
    pub value_cols: usize,
    pub active_category: usize,
    pub background_page: bool,
    pub cursor_preview: Option<SettingsCursorPreview>,
    pub rows: Vec<SettingsRow>,
    pub focused_row: usize,
    pub title: String,
    /// Keys and their translated actions stay together when hints wrap.
    pub hints: Vec<(String, String)>,
    pub footer_note: Option<String>,
    pub search_query: String,
    /// The editor retains its text while category navigation pauses filtering.
    pub search_paused: bool,
    pub search_focused: bool,
    pub search_placeholder: String,
    pub no_matches: String,
    /// The Reset chip's label in the UI's language. Layout, hit testing,
    /// painting and the accessibility tree all measure this one string.
    pub reset_label: String,
    /// The accessible name of the selected row's Reset button, with the
    /// default it restores ("Reset Font size to 14 px"); empty where the
    /// selected row has no Reset.
    pub reset_name: String,
    /// What the pointer is over, for its hover feedback alone: the keyboard
    /// focus never follows it. `None` without a pointer over the panel.
    pub hover: Option<SettingsHover>,
    /// Row index at the top of the panel when scrolled by wheel; `None`
    /// keeps the focused row in view.
    pub scroll_offset: Option<usize>,
}

/// What the pointer is over in the Settings panel ([`SettingsLayout::hover_at`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsHover {
    /// A row away from its choice and Reset controls: its label,
    /// description, switch or value well.
    Row(usize),
    /// A choice row's ‹ value › control.
    Choice(usize),
    /// A choice row's left (`-1`) or right (`1`) chevron stepper.
    ChoiceStep(usize, i32),
    /// A switch row's switch.
    Switch(usize),
    /// An editable value, text or keybind chip.
    Value(usize),
    /// A row's Reset chip, while it can reset the row.
    Reset(usize),
    /// A category in the sidebar or strip other than the open one.
    Category(usize),
    /// A strip arrow: `true` for the one toward later categories.
    Arrow(bool),
    /// The content pane's vertical scrollbar track or thumb.
    Scrollbar,
}

impl SettingsHover {
    /// The row the pointer is over, on its body or one of its controls.
    pub fn row(self) -> Option<usize> {
        match self {
            Self::Row(index)
            | Self::Choice(index)
            | Self::ChoiceStep(index, _)
            | Self::Switch(index)
            | Self::Value(index)
            | Self::Reset(index) => Some(index),
            Self::Category(_) | Self::Arrow(_) | Self::Scrollbar => None,
        }
    }
}

impl SettingsOverlay {
    pub fn heading(&self, index: usize) -> &str {
        let row = &self.rows[index];
        if self.searching() {
            self.categories.get(row.category).map_or("", String::as_str)
        } else {
            &row.group
        }
    }

    pub fn searching(&self) -> bool {
        !self.search_paused && !self.search_query.is_empty()
    }

    pub(crate) fn backdrop_alpha(&self) -> f32 {
        if self.background_page { 0.30 } else { 0.55 }
    }

    /// The category the sidebar or strip marks as open: none while a
    /// search lists results from every category.
    pub fn highlighted_category(&self) -> Option<usize> {
        (!self.searching()).then_some(self.active_category)
    }
}

/// How lightly the focused row and the active category are filled with the
/// accent at least, so the row's text keeps most of its contrast.
pub(crate) const SETTINGS_SELECTED_ALPHA: f64 = 0.08;

/// The contrast the focused row's and the active category's fill keeps
/// against the panel, so the fill marks focus as well as its bar. A light
/// theme's tint at `SETTINGS_SELECTED_ALPHA` was 1.07:1, leaving the bar
/// alone to show it.
pub(crate) const SETTINGS_SELECTED_CONTRAST: f64 = 1.3;

/// The focused row's fill: the accent over the panel at
/// `SETTINGS_SELECTED_ALPHA`, strengthened only as far as it takes to reach
/// `SETTINGS_SELECTED_CONTRAST`. An accent too close to the panel to get
/// there is first moved away from it, keeping its hue.
pub(crate) fn settings_selected_fill(bg: Rgb, accent: Rgb, linear: bool) -> Rgb {
    use super::color::{contrast_ratio, over, with_min_contrast};
    let reaches = |tint: Rgb, alpha: f64| {
        contrast_ratio(over(bg, tint, alpha, linear), bg) >= SETTINGS_SELECTED_CONTRAST
    };
    if reaches(accent, SETTINGS_SELECTED_ALPHA) {
        return over(bg, accent, SETTINGS_SELECTED_ALPHA, linear);
    }
    let tint = if reaches(accent, 1.0) {
        accent
    } else {
        with_min_contrast(accent, bg, super::chrome::ICON_CONTRAST)
    };
    let (mut lo, mut hi) = (SETTINGS_SELECTED_ALPHA, 1.0_f64);
    while hi - lo > 1.0 / 1024.0 {
        let mid = (lo + hi) / 2.0;
        if reaches(tint, mid) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    over(bg, tint, hi, linear)
}

/// How much of the theme's selection colour a row or category under the
/// pointer is filled with: a prelight, quieter than the focused row's fill
/// and without its bar.
pub(crate) const SETTINGS_HOVER_ALPHA: f64 = 0.40;

/// A control under the pointer (Reset, a choice, a strip arrow): its fill
/// moved toward black or white as far as a dialog button's is.
pub(crate) fn settings_pressable(base: Rgb) -> Rgb {
    super::confirm::button_mix(base, super::confirm::BUTTON_HOVER_MIX)
}

/// How far a description may fall below its label: at least this fraction
/// of the label's contrast, between `TEXT_CONTRAST` and
/// `SECONDARY_TEXT_CONTRAST`. A theme whose labels are only 7:1 still keeps
/// its descriptions visibly quieter than its labels.
pub(crate) const SETTINGS_DESCRIPTION_SHARE: f64 = 0.8;

/// The same on the focused row, whose fill already sets it apart.
pub(crate) const SETTINGS_FOCUSED_DESCRIPTION_SHARE: f64 = 0.9;

/// The Settings panel's surfaces, strokes and inks. The panel is opaque, so
/// they are resolved against the theme's own background.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SettingsColors {
    /// The focused row's fill and the active category's.
    pub(crate) selected: Rgb,
    /// The panel's own outline and the sidebar divider: `ICON_CONTRAST`
    /// against the panel, so the panel's edge shows over the dimmed window.
    pub(crate) border: Rgb,
    /// The outlines of fields, choices, switches, Reset, the search field and
    /// the category arrows, and an off switch's knob. They show where a
    /// control is, so they keep `TEXT_CONTRAST` against the panel where the
    /// theme allows and never less than `ICON_CONTRAST`.
    pub(crate) control: Rgb,
    /// `control` on the selected row, where the outline also has to stand
    /// out from the row's fill around it.
    pub(crate) selected_control: Rgb,
    pub(crate) well: Rgb,
    pub(crate) well_control: Rgb,
    pub(crate) selected_well_control: Rgb,
    pub(crate) unavailable_control: Rgb,
    /// Descriptions, footer hints and notes, the search placeholder and an
    /// unavailable switch's label, on the panel.
    pub(crate) description: Rgb,
    /// A description on the focused row's fill.
    pub(crate) description_selected: Rgb,
    /// The bar beside the focused row and the active category:
    /// `ICON_CONTRAST` against both the panel and the fill.
    pub(crate) focus: Rgb,
    /// The prelight of a row or category under the pointer.
    pub(crate) hover: Rgb,
    /// `selected_control`, `selected_well_control`, `unavailable_control`
    /// and `description_selected` for a row under the pointer, on `hover`.
    pub(crate) hover_control: Rgb,
    pub(crate) hover_well_control: Rgb,
    pub(crate) hover_unavailable_control: Rgb,
    pub(crate) description_hover: Rgb,
    /// A switched-on switch's track and its thumb and bar, from
    /// [`switch_on_colors`].
    pub(crate) switch_on: Rgb,
    pub(crate) switch_thumb: Rgb,
    /// A switched-off switch's thumb and ring, on its well: `SWITCH_CONTRAST`
    /// or more against the well at rest and under the pointer.
    pub(crate) switch_off_ink: Rgb,
}

/// The contrast a switch's parts keep: the on track against the panel, and
/// the thumb and the state symbols against the track they sit on, so the
/// state reads without relying on colour (WCAG 1.4.11).
pub(crate) const SWITCH_CONTRAST: f64 = 3.0;

/// A switched-on switch's `(track, thumb)`. The thumb is white where it can
/// be; the track is the accent, moved toward black or white along its own
/// hue only as far as it takes for the track to keep `SWITCH_CONTRAST`
/// against the panel and the thumb against the track, at rest and under the
/// pointer. A panel too mid-toned for a white thumb takes a black one; one
/// that allows neither keeps the accent at the panel floor and the thumb
/// that stands out more.
pub(crate) fn switch_on_colors(bg: Rgb, accent: Rgb, linear: bool) -> (Rgb, Rgb) {
    use super::color::{contrast_ratio, over};
    const STEPS: u32 = 256;
    let (white, black) = (Rgb::new(255, 255, 255), Rgb::new(0, 0, 0));
    let fits = |track: Rgb, thumb: Rgb| {
        let hovered = settings_pressable(track);
        contrast_ratio(track, bg).min(contrast_ratio(hovered, bg)) >= SWITCH_CONTRAST
            && contrast_ratio(thumb, track).min(contrast_ratio(thumb, hovered)) >= SWITCH_CONTRAST
    };
    for thumb in [white, black] {
        // The nearest track to the accent, toward either end.
        let nearest = [black, white]
            .into_iter()
            .filter_map(|target| {
                (0..=STEPS).find_map(|step| {
                    let t = f64::from(step) / f64::from(STEPS);
                    let track = over(accent, target, t, linear);
                    fits(track, thumb).then_some((step, track))
                })
            })
            .min_by_key(|(step, _)| *step);
        if let Some((_, track)) = nearest {
            return (track, thumb);
        }
    }
    let track = super::color::with_min_contrast(accent, bg, SWITCH_CONTRAST);
    let thumb = if contrast_ratio(white, track) >= contrast_ratio(black, track) {
        white
    } else {
        black
    };
    (track, thumb)
}

/// The key `Colors` keeps the resolved `SettingsColors` under.
pub(crate) type SettingsColorKey = ([u32; 5], bool);

pub(crate) fn settings_color_key(
    theme: &kettle_config::Theme,
    accent: Rgb,
    linear: bool,
) -> SettingsColorKey {
    (
        [
            theme.background,
            theme.foreground,
            theme.palette[8],
            accent,
            theme.selection_background,
        ]
        .map(crate::MinimumContrastCache::color_key),
        linear,
    )
}

pub(crate) fn settings_colors(
    theme: &kettle_config::Theme,
    accent: Rgb,
    linear: bool,
    colors: &mut super::chrome::Colors,
) -> SettingsColors {
    use super::chrome::{ICON_CONTRAST, TEXT_CONTRAST};
    use super::color::with_min_contrast_on_both;
    let key = settings_color_key(theme, accent, linear);
    if let Some((saved, palette)) = colors.settings
        && saved == key
    {
        return palette;
    }
    let bg = theme.background;
    let selected = settings_selected_fill(bg, accent, linear);
    let hover = colors.surface(bg, theme.selection_background, SETTINGS_HOVER_ALPHA, linear);
    let quiet = colors.surface(bg, theme.palette[8], 0.65, linear);
    let border = colors.icon(quiet, bg);
    // A mid-tone theme can leave no ink at the text floor against both the
    // panel and the fill; the outline then keeps the icon floor.
    let floored = |ink: Rgb, fill: Rgb, minimum: f64| {
        let ink = with_min_contrast_on_both(ink, bg, fill, minimum, false);
        let weakest =
            super::color::contrast_ratio(ink, bg).min(super::color::contrast_ratio(ink, fill));
        (weakest >= minimum).then_some(ink)
    };
    let control = colors.text(quiet, bg);
    let on_fill = |fill: Rgb| {
        floored(control, fill, TEXT_CONTRAST)
            .or_else(|| floored(control, fill, ICON_CONTRAST))
            .unwrap_or_else(|| with_min_contrast_on_both(control, bg, fill, ICON_CONTRAST, false))
    };
    let selected_control = on_fill(selected);
    let hover_control = on_fill(hover);
    let control = if super::color::contrast_ratio(control, bg) >= TEXT_CONTRAST {
        control
    } else {
        colors.icon(quiet, bg)
    };
    let well = colors.surface(bg, theme.foreground, 0.06, linear);
    let well_control = settings_outline(control, well, bg);
    // An ink that meets the darkest and the lightest of `surfaces`.
    let extremes = |surfaces: [Rgb; 3]| {
        let luminance = super::color::relative_luminance;
        let darkest = *surfaces
            .iter()
            .min_by(|a, b| luminance(**a).total_cmp(&luminance(**b)))
            .unwrap();
        let lightest = *surfaces
            .iter()
            .max_by(|a, b| luminance(**a).total_cmp(&luminance(**b)))
            .unwrap();
        (darkest, lightest)
    };
    // A joined Reset exposes the panel as well as the well on its inside.
    let well_on = |fill: Rgb| {
        let (darkest, lightest) = extremes([bg, well, fill]);
        settings_outline(control, darkest, lightest)
    };
    let selected_well_control = well_on(selected);
    let hover_well_control = well_on(hover);
    // An unavailable switch under the pointer fills with the pressed panel.
    let unavailable_on = |fill: Rgb| {
        let (darkest, lightest) = extremes([bg, fill, settings_pressable(bg)]);
        with_min_contrast_on_both(border, darkest, lightest, ICON_CONTRAST, false)
    };
    let unavailable_control = unavailable_on(selected);
    let hover_unavailable_control = unavailable_on(hover);
    let description =
        settings_quieter_ink(colors, theme.foreground, bg, SETTINGS_DESCRIPTION_SHARE);
    let description_selected = settings_quieter_ink(
        colors,
        theme.foreground,
        selected,
        SETTINGS_FOCUSED_DESCRIPTION_SHARE,
    );
    let description_hover =
        settings_quieter_ink(colors, theme.foreground, hover, SETTINGS_DESCRIPTION_SHARE);
    let focus = with_min_contrast_on_both(accent, bg, selected, ICON_CONTRAST, true);
    let (switch_on, switch_thumb) = switch_on_colors(bg, accent, linear);
    let switch_off_ink = settings_outline(control, well, settings_pressable(well));
    let palette = SettingsColors {
        switch_on,
        switch_thumb,
        switch_off_ink,
        hover,
        hover_control,
        hover_well_control,
        hover_unavailable_control,
        description_hover,
        selected,
        border,
        control,
        selected_control,
        well,
        well_control,
        selected_well_control,
        unavailable_control,
        description,
        description_selected,
        focus,
    };
    colors.settings = Some((key, palette));
    palette
}

fn settings_outline(ink: Rgb, inside: Rgb, outside: Rgb) -> Rgb {
    use super::chrome::{ICON_CONTRAST, TEXT_CONTRAST};
    use super::color::{contrast_ratio, with_min_contrast_on_both};
    let ink = with_min_contrast_on_both(ink, inside, outside, TEXT_CONTRAST, false);
    if contrast_ratio(ink, inside).min(contrast_ratio(ink, outside)) >= TEXT_CONTRAST {
        ink
    } else {
        with_min_contrast_on_both(ink, inside, outside, ICON_CONTRAST, false)
    }
}

/// `fg`'s readable ink on `surface`, moved toward the surface until its
/// contrast falls to `share` of the label's, kept between `TEXT_CONTRAST` and
/// `SECONDARY_TEXT_CONTRAST`. Never moved further than `muted` moves (55%).
pub(crate) fn settings_quieter_ink(
    colors: &mut super::chrome::Colors,
    fg: Rgb,
    surface: Rgb,
    share: f64,
) -> Rgb {
    use super::chrome::{SECONDARY_TEXT_CONTRAST, TEXT_CONTRAST};
    use super::color::{contrast_ratio, over};
    let label = colors.text(fg, surface);
    let target =
        (share * contrast_ratio(label, surface)).clamp(TEXT_CONTRAST, SECONDARY_TEXT_CONTRAST);
    let reaches = |t: f64| contrast_ratio(over(label, surface, t, false), surface) >= target;
    let mut dim = 0.0_f64;
    if reaches(0.0) {
        let (mut lo, mut hi) = (0.0_f64, 0.55_f64);
        if reaches(hi) {
            lo = hi;
        }
        while hi - lo > 1.0 / 16384.0 {
            let mid = (lo + hi) / 2.0;
            if reaches(mid) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        dim = lo;
    }
    colors.text(over(label, surface, dim, false), surface)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SettingsControl {
    Toggle(bool),
    Choice,
    Number,
    Text,
    #[default]
    Value,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SettingsRow {
    pub label: String,
    pub value: String,
    pub description: String,
    pub category: usize,
    pub group: String,
    pub control: SettingsControl,
    pub disabled: bool,
    /// Whether Reset covers this row: `None` where it does not (the theme,
    /// shortcuts, free text), otherwise whether the value differs from its
    /// default, which is when Reset can act.
    pub reset: Option<bool>,
    /// The switch's effect is unavailable in this session, or still being
    /// checked: it is drawn without the accent fill, its knob hollow.
    pub unavailable: bool,
    /// Columns of the widest value this row can show in the UI's language,
    /// so its control keeps one width while the value changes. `0` sizes it
    /// to the value shown.
    pub value_cols: usize,
    /// Optional normalized toggle position in `0.0..=1.0` while an interactive
    /// switch ease animation is in flight.
    pub toggle_progress: Option<f32>,
    /// Whether the backward or forward step chevron sits at a numeric bound.
    pub step_at_bound: (bool, bool),
}

impl SettingsRow {
    fn step_blocked(&self, dir: i32) -> bool {
        if dir < 0 {
            self.step_at_bound.0
        } else {
            self.step_at_bound.1
        }
    }
    /// A choice or number row reserves a step zone at each end of its chip so
    /// opening an inline editor never shifts the chip or its Reset button.
    fn has_step_zones(&self) -> bool {
        matches!(
            self.control,
            SettingsControl::Choice | SettingsControl::Number
        )
    }

    /// A choice or number showing a value: its chip steps back and forward from
    /// a chevron at each end ([`SettingsRowGeometry::choice_step_rect`]).
    pub fn steps(&self) -> bool {
        self.has_step_zones() && !self.value.is_empty()
    }

    /// Columns the chip's value is sized for: the value shown, or the widest
    /// it can show.
    fn chip_cols(&self) -> usize {
        display_width(&self.value).max(self.value_cols)
    }
}

/// Width of a stepping choice chip's step zone: a square as tall as the
/// chip, at each of its ends, never more than a third of the chip.
fn choice_step_width((_, _, w, h): Rect4) -> f32 {
    h.min(w / 3.0).max(0.0)
}

/// Room a stepping choice's value keeps on each side, between the step zones.
const CHOICE_VALUE_PAD: f32 = 4.0;

/// A row's Reset chip as laid out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SettingsResetChip {
    pub rect: Rect4,
    /// The row differs from its default, so the chip resets it. A disabled
    /// chip shows on the focused row at its default only.
    pub enabled: bool,
    /// Too narrow beside the label for the word: the chip shows the reset
    /// icon alone. Its accessible name stays the full one.
    pub icon: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SettingsRowGeometry {
    pub index: usize,
    pub rect: Rect4,
    pub label_rect: Rect4,
    pub description_rect: Rect4,
    /// The value control. A switch's is its fixed-size track, centred on
    /// the control slot's height.
    pub chip_rect: Rect4,
    /// An unavailable switch's state word ("Unavailable", "Checking…"),
    /// right-aligned before its track: the track itself holds no words.
    pub status_rect: Option<Rect4>,
    pub reset: Option<SettingsResetChip>,
}

impl SettingsRowGeometry {
    /// A stepping choice chip's step zone toward `dir`: `-1` the square at
    /// its left end, holding `‹`, any other the one at its right, holding
    /// `›`. The pointer steps there, its hover fills it and its chevron is
    /// centred in it, so all three always agree.
    pub fn choice_step_rect(&self, dir: i32) -> Rect4 {
        let (x, y, w, h) = self.chip_rect;
        let zone = choice_step_width(self.chip_rect);
        (if dir < 0 { x } else { x + w - zone }, y, zone, h)
    }

    /// The part of a stepping choice chip between its step zones, where its
    /// value is centred.
    pub fn choice_value_rect(&self) -> Rect4 {
        let (x, y, w, h) = self.chip_rect;
        let zone = choice_step_width(self.chip_rect);
        (x + zone, y, (w - 2.0 * zone).max(0.0), h)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SettingsLayout {
    pub rect: Rect4,
    pub sidebar_rect: Option<Rect4>,
    pub content_rect: Rect4,
    pub search_rect: Rect4,
    pub title_rect: Rect4,
    pub category_rects: Vec<Option<Rect4>>,
    pub category_previous: Option<(usize, Rect4)>,
    pub category_next: Option<(usize, Rect4)>,
    pub rows: Vec<SettingsRowGeometry>,
    pub groups: Vec<(usize, Rect4)>,
    pub footer: Vec<(String, Rect4)>,
    pub empty_rect: Rect4,
    pub first_row: usize,
    pub max_first: usize,
    pub scale: f32,
    pub line: f32,
    pub text_cw: f32,
    pub hints: Vec<SettingsHintLine>,
    pub sidebar_hints: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SettingsHintLine {
    pub runs: Vec<(String, bool)>,
    pub rect: Rect4,
}

impl SettingsHintLine {
    pub fn text(&self) -> String {
        self.runs.iter().map(|(text, _)| text.as_str()).collect()
    }
}

impl SettingsLayout {
    fn scale_rects(&mut self, scale: f32) {
        let rect = |r: &mut Rect4| {
            r.0 *= scale;
            r.1 *= scale;
            r.2 *= scale;
            r.3 *= scale;
        };
        rect(&mut self.rect);
        if let Some(r) = &mut self.sidebar_rect {
            rect(r);
        }
        rect(&mut self.content_rect);
        rect(&mut self.search_rect);
        rect(&mut self.title_rect);
        rect(&mut self.empty_rect);
        for r in self.category_rects.iter_mut().flatten() {
            rect(r);
        }
        for (_, r) in [&mut self.category_previous, &mut self.category_next]
            .into_iter()
            .flatten()
        {
            rect(r);
        }
        for row in &mut self.rows {
            rect(&mut row.rect);
            rect(&mut row.label_rect);
            rect(&mut row.description_rect);
            rect(&mut row.chip_rect);
            if let Some(status) = &mut row.status_rect {
                rect(status);
            }
            if let Some(reset) = &mut row.reset {
                rect(&mut reset.rect);
            }
        }
        for (_, r) in &mut self.groups {
            rect(r);
        }
        for (_, r) in &mut self.footer {
            rect(r);
        }
        for line in &mut self.hints {
            rect(&mut line.rect);
        }
    }

    /// Wheel notches are positive toward earlier categories, as for menu rows.
    /// A wheel over a Reset chip steps its row, as it does anywhere else on it.
    pub fn pointer_hit(&self, cursor: (f32, f32), wheel: Option<i32>) -> SettingsHit {
        let hit = self.hit_test(cursor);
        if self.sidebar_rect.is_none()
            && matches!(hit, SettingsHit::Category(_))
            && let Some(direction) = wheel
        {
            return self
                .category_page(-direction.signum())
                .map_or(SettingsHit::Inert, SettingsHit::Category);
        }
        match hit {
            SettingsHit::Reset(index) if wheel.is_some() => SettingsHit::Field(index),
            hit => hit,
        }
    }

    fn hit_test(&self, cursor: (f32, f32)) -> SettingsHit {
        if !contains(self.rect, cursor) {
            return SettingsHit::Outside;
        }
        if contains(self.search_rect, cursor) {
            return SettingsHit::Search;
        }
        for (index, rect) in [self.category_previous, self.category_next]
            .into_iter()
            .flatten()
        {
            if contains(rect, cursor) {
                return SettingsHit::Category(index);
            }
        }
        for (i, rect) in self.category_rects.iter().enumerate() {
            if rect.is_some_and(|rect| contains(rect, cursor)) {
                return SettingsHit::Category(i);
            }
        }
        for row in &self.rows {
            if row.reset.is_some_and(|reset| contains(reset.rect, cursor)) {
                return SettingsHit::Reset(row.index);
            }
        }
        for row in &self.rows {
            if contains(row.rect, cursor) {
                return SettingsHit::Field(row.index);
            }
        }
        SettingsHit::Inert
    }

    /// What the pointer at `cursor` is over, for hover feedback: a row that
    /// applies or one of its controls, a category other than the open one,
    /// or a strip arrow. `None` over the search field, a row that does not
    /// apply and anywhere a click does nothing.
    pub fn hover_at(&self, set: &SettingsOverlay, cursor: (f32, f32)) -> Option<SettingsHover> {
        if !contains(self.rect, cursor) || contains(self.search_rect, cursor) {
            return None;
        }
        for (next, arrow) in [(false, self.category_previous), (true, self.category_next)] {
            if arrow.is_some_and(|(_, rect)| contains(rect, cursor)) {
                return Some(SettingsHover::Arrow(next));
            }
        }
        for (index, rect) in self.category_rects.iter().enumerate() {
            if rect.is_some_and(|rect| contains(rect, cursor)) {
                return (set.highlighted_category() != Some(index))
                    .then_some(SettingsHover::Category(index));
            }
        }
        if settings_scrollbar_geometry(self, set.rows.len())
            .is_some_and(|sb| contains(sb.hit_track, cursor))
        {
            return Some(SettingsHover::Scrollbar);
        }
        let row = self.rows.iter().find(|row| {
            contains(row.rect, cursor)
                || row.reset.is_some_and(|reset| contains(reset.rect, cursor))
        })?;
        let data = set.rows.get(row.index)?;
        if data.disabled {
            return None;
        }
        Some(
            if row
                .reset
                .is_some_and(|reset| reset.enabled && contains(reset.rect, cursor))
            {
                SettingsHover::Reset(row.index)
            } else if matches!(
                data.control,
                SettingsControl::Choice | SettingsControl::Number
            ) && contains(row.chip_rect, cursor)
            {
                if let Some(dir) = self.choice_click_direction(set, row.index, cursor) {
                    SettingsHover::ChoiceStep(row.index, dir)
                } else if data.steps()
                    && [-1, 1].into_iter().any(|dir| {
                        data.step_blocked(dir) && contains(row.choice_step_rect(dir), cursor)
                    })
                {
                    SettingsHover::Row(row.index)
                } else if data.control == SettingsControl::Number {
                    SettingsHover::Value(row.index)
                } else {
                    SettingsHover::Choice(row.index)
                }
            } else if matches!(data.control, SettingsControl::Toggle(_))
                && contains(row.chip_rect, cursor)
            {
                SettingsHover::Switch(row.index)
            } else if matches!(data.control, SettingsControl::Value | SettingsControl::Text)
                && contains(row.chip_rect, cursor)
            {
                SettingsHover::Value(row.index)
            } else {
                SettingsHover::Row(row.index)
            },
        )
    }

    /// Click direction (`-1` on `‹`, `1` on `›`, `None` in the middle) for a
    /// stepping choice or number chip at `cursor`: its step zones
    /// ([`SettingsRowGeometry::choice_step_rect`]). `None` for every other
    /// control, while an inline numeric editor hides the chevrons, or on a step
    /// chevron blocked at a numeric bound.
    pub fn choice_click_direction(
        &self,
        set: &SettingsOverlay,
        row_index: usize,
        cursor: (f32, f32),
    ) -> Option<i32> {
        let data = set.rows.get(row_index)?;
        if !data.steps() {
            return None;
        }
        let row = self.rows.iter().find(|row| row.index == row_index)?;
        [-1, 1]
            .into_iter()
            .find(|&dir| !data.step_blocked(dir) && contains(row.choice_step_rect(dir), cursor))
    }

    fn category_page(&self, direction: i32) -> Option<usize> {
        if direction < 0 {
            self.category_previous.map(|(index, _)| index)
        } else if direction > 0 {
            self.category_next.map(|(index, _)| index)
        } else {
            None
        }
    }
}

/// Geometry for the Settings content pane's interactive vertical scrollbar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SettingsScrollbarGeometry {
    pub track: Rect4,
    /// Wider hit target spanning the right edge of the content pane.
    pub hit_track: Rect4,
    pub thumb: Rect4,
    pub max_first: usize,
}

/// Interactive scrollbar geometry when the active Settings rows overflow.
pub fn settings_scrollbar_geometry(
    layout: &SettingsLayout,
    total_rows: usize,
) -> Option<SettingsScrollbarGeometry> {
    if layout.max_first == 0 || layout.rows.len() >= total_rows {
        return None;
    }
    let first = layout.rows.first()?;
    let last = layout.rows.last()?;
    let track_top = first.rect.1;
    let track_bottom = last.rect.1 + last.rect.3;
    let track_h = (track_bottom - track_top).max(1.0);
    let thumb_w = (4.0 * layout.scale).max(2.0);
    let inset_right = 4.0 * layout.scale;
    if layout.content_rect.2 <= thumb_w + inset_right * 2.0 {
        return None;
    }
    let x = layout.content_rect.0 + layout.content_rect.2 - thumb_w - inset_right;
    let thumb_h = (track_h * (layout.rows.len() as f32 / total_rows as f32))
        .max(16.0 * layout.scale)
        .min(track_h);
    let fraction = (layout.first_row.min(layout.max_first) as f32) / (layout.max_first as f32);
    let y = track_top + (track_h - thumb_h) * fraction;
    let hit_w = (12.0 * layout.scale)
        .max(thumb_w + inset_right * 2.0)
        .min(layout.content_rect.2 * 0.25);
    let hit_track = (
        layout.content_rect.0 + layout.content_rect.2 - hit_w,
        track_top,
        hit_w,
        track_h,
    );
    Some(SettingsScrollbarGeometry {
        track: (x, track_top, thumb_w, track_h),
        hit_track,
        thumb: (x, y, thumb_w, thumb_h),
        max_first: layout.max_first,
    })
}

/// Map a pointer Y coordinate and grab offset from the thumb's top edge to a
/// clamped Settings scroll row offset.
pub fn settings_scrollbar_offset_for_y(
    sb: &SettingsScrollbarGeometry,
    y: f32,
    grab_offset: f32,
) -> usize {
    if sb.max_first == 0 {
        return 0;
    }
    let travel = (sb.track.3 - sb.thumb.3).max(0.0);
    if travel <= 0.0 {
        return 0;
    }
    let frac = ((y - grab_offset - sb.track.1) / travel).clamp(0.0, 1.0);
    (frac * sb.max_first as f32).round() as usize
}

/// Vertical scrollbar thumb on the right edge of the Settings content pane when
/// the active category or search results overflow the viewport.
pub fn settings_scrollbar_thumb(layout: &SettingsLayout, total_rows: usize) -> Option<Rect4> {
    settings_scrollbar_geometry(layout, total_rows).map(|sb| sb.thumb)
}

/// A switch's track `(width, height)` for a control slot `control_h` tall:
/// four fifths of the slot, at least 22 points, and 1.92 times as wide
/// (46x24 at the default 14 px font). Every switch is this size whatever
/// its label, value, language or state, so they line up down the panel.
pub fn settings_switch_size(control_h: f32) -> (f32, f32) {
    let height = (control_h * 0.80).round().max(22.0).min(control_h);
    ((height * 1.92).round(), height)
}

/// The diameter of a switch's thumb in a track `height` tall: 3 px in from
/// the track on every side.
pub(crate) fn settings_switch_thumb(height: f32, scale: f32) -> f32 {
    (height - 6.0 * scale).max(6.0 * scale)
}

/// The weight of a switch's bar and ring, in device pixels.
pub(crate) fn settings_switch_stroke(scale: f32) -> f32 {
    (2.0 * scale).round().max(1.0)
}

/// The height of a switch's bar, and the diameter of its ring, in a track
/// `height` tall.
pub(crate) fn settings_switch_symbol(height: f32) -> f32 {
    (height * 0.42).round().max(1.0)
}

/// The gap between Reset and the switch or state word after it.
const SWITCH_RESET_GAP: f32 = 4.0;

/// The gap between an unavailable switch's state word and its track.
const SWITCH_STATUS_GAP: f32 = 8.0;

/// Height in logical pixels of each Settings control for a logical line.
/// `settings_layout` applies the backing scale after placement.
pub fn settings_control_height(line: f32) -> f32 {
    (line + 12.0).max(line * 1.5)
}

/// The narrowest a label beside an icon-only Reset chip may become before
/// the chip gives way, in columns.
const MIN_LABEL_COLS: f32 = 12.0;

/// Where a row's Reset chip goes, and how much room it leaves its label.
///
/// The value chip never yields, and Reset never pushes into it. In order,
/// as the row narrows: a disabled chip (the focused row at its default)
/// shows only beside the whole label; an enabled chip shows its word beside
/// the whole label, else the icon beside the whole label, else the icon
/// while the label keeps `MIN_LABEL_COLS`; past that it is not drawn, and
/// Delete and the accessibility tree still reset the row.
fn place_reset(
    row: &SettingsRow,
    shown: bool,
    reset_label: &str,
    (label_x, chip_x): (f32, f32),
    chip_h: f32,
    text_cw: f32,
) -> Option<(f32, bool, bool)> {
    let enabled = row.reset?;
    if row.disabled || !shown {
        return None;
    }
    let gap = if matches!(row.control, SettingsControl::Toggle(_)) {
        SWITCH_RESET_GAP
    } else {
        0.0
    };
    let room = |chip: f32| chip_x - 12.0 - label_x - chip - gap;
    let need = display_width(&row.label) as f32 * text_cw;
    let word = (display_width(reset_label) as f32 * text_cw + 20.0).max(chip_h);
    if need <= room(word) + 0.01 {
        return Some((word, enabled, false));
    }
    if !enabled {
        return None;
    }
    let icon = chip_h;
    (need <= room(icon) + 0.01 || room(icon) >= need.min(MIN_LABEL_COLS * text_cw))
        .then_some((icon, true, true))
}

fn inset((x, y, w, h): Rect4, padding: f32) -> Rect4 {
    let p = padding.min(w * 0.5).min(h * 0.5);
    (x + p, y + p, (w - p * 2.0).max(0.0), (h - p * 2.0).max(0.0))
}

fn contains((x, y, w, h): Rect4, point: (f32, f32)) -> bool {
    point.0 >= x && point.0 < x + w && point.1 >= y && point.1 < y + h
}

fn wrapped_lines(text: &str, width: f32, cw: f32) -> Vec<String> {
    let cols = (width / cw.max(1.0)).floor().max(1.0) as usize;
    let mut result = Vec::new();
    for source in text.lines() {
        let mut line = String::new();
        for word in source.split_whitespace() {
            if !line.is_empty() && display_width(&line) + 1 + display_width(word) > cols {
                result.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        result.push(fit_single_line_label(&line, cols));
    }
    result
}

/// Wrap key hints between their ` · ` groups, so a key stays beside what it
/// does and no line starts or ends with a separator. A group wider than the
/// line is cut with an ellipsis.
fn wrapped_hint_lines(
    hints: &[(String, String)],
    width: f32,
    cw: f32,
    separate: bool,
) -> Vec<Vec<(String, bool)>> {
    let cols = (width / cw.max(1.0)).floor().max(1.0) as usize;
    let mut lines = Vec::new();
    let mut runs = Vec::new();
    let mut used = 0;
    for (key, action) in hints {
        let group = format!("{key} {action}");
        let width = display_width(&group);
        if !runs.is_empty() && (separate || used + 3 + width > cols) {
            lines.push(std::mem::take(&mut runs));
            used = 0;
        }
        if !runs.is_empty() {
            runs.push((" · ".into(), false));
            used += 3;
        }
        // Truncate a whole pair, never wrap between the key and its action.
        let fitted = fit_single_line_label(&group, cols);
        let key_end = key.len().min(fitted.len());
        if fitted.starts_with(key) {
            runs.push((key.clone(), true));
            runs.push((fitted[key_end..].to_string(), false));
        } else {
            runs.push((fitted, true));
        }
        used += width.min(cols);
    }
    if !runs.is_empty() {
        lines.push(runs);
    }
    lines
}

/// Pixel layout shared by painting, pointer input, text editing, AX and ctl.
/// Offscreen rows have no rectangle, and pinned controls never scroll with rows.
pub fn settings_layout(
    set: &SettingsOverlay,
    cell: (f32, f32),
    surface: (f32, f32),
    text_cw: f32,
    scale: f32,
) -> SettingsLayout {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    // All Settings dimensions, padding and breakpoints are logical pixels.
    // Only this boundary converts to/from the device-pixel consumers.
    let cell = (cell.0 / scale, cell.1 / scale);
    let text_cw = text_cw / scale;
    let (sw, sh) = (surface.0 / scale, surface.1 / scale);
    let w = (sw * 0.72).clamp(560.0, 980.0).min((sw - 32.0).max(0.0));
    let h = (sh * 0.84).clamp(360.0, 820.0).min((sh - 32.0).max(0.0));
    let rect = ((sw - w) * 0.5, (sh - h) * 0.5, w, h);
    // Short panels trade the repeated title and spacing for a complete field.
    let compact = h < 240.0;
    let pad = if compact { 4.0_f32 } else { 12.0_f32 }
        .min(w / 8.0)
        .min(h / 8.0);
    let line = cell
        .1
        .max(1.0)
        .min((h / if compact { 4.0 } else { 8.0 }).max(1.0));
    let control_h = settings_control_height(line);
    let gap = if compact { 2.0 } else { 6.0 };
    // The chip, then the description below it. Short panels drop the
    // spacing between them first.
    let row_gap = if compact { 4.0 } else { 6.0 };
    let row_h = control_h + line + row_gap;
    let wide = w >= 640.0;
    let side_w = (w * 0.26).max(150.0);
    let sidebar_rect = wide.then_some((rect.0, rect.1, side_w, h));
    let content_rect = if wide {
        (rect.0 + side_w, rect.1, w - side_w, h)
    } else {
        rect
    };
    let inner = inset(content_rect, pad);
    let shared_header = !wide && inner.3 < 2.0 * control_h + row_h + 2.0 * gap + 2.0;
    let search_rect = if wide {
        (rect.0 + pad, rect.1 + pad, side_w - pad * 2.0, control_h)
    } else {
        (
            inner.0,
            inner.1,
            if shared_header {
                inner.2 * 0.38
            } else {
                inner.2
            },
            control_h,
        )
    };
    let strip = if shared_header {
        (
            inner.0 + search_rect.2 + 4.0,
            inner.1,
            (inner.2 - search_rect.2 - 4.0).max(0.0),
            control_h,
        )
    } else {
        (inner.0, search_rect.1 + control_h + gap, inner.2, control_h)
    };
    let mut category_rects = vec![None; set.categories.len()];
    let mut category_previous = None;
    let mut category_next = None;
    if wide {
        let start = rect.1 + pad + control_h + 12.0;
        let capacity = ((h - pad - (start - rect.1)) / control_h).floor().max(0.0) as usize;
        let first = set
            .active_category
            .saturating_add(1)
            .saturating_sub(capacity);
        for (i, slot) in category_rects
            .iter_mut()
            .enumerate()
            .skip(first)
            .take(capacity)
        {
            *slot = Some((
                rect.0 + pad,
                start + (i - first) as f32 * control_h,
                side_w - 2.0 * pad,
                control_h,
            ));
        }
    } else {
        // Scroll the one-line strip just enough to keep the active tab visible.
        let widths: Vec<_> = set
            .categories
            .iter()
            .map(|name| display_width(name) as f32 * text_cw + 16.0)
            .collect();
        let overflow = widths.iter().sum::<f32>() > strip.2;
        let arrow_w = if overflow {
            (text_cw + 12.0).max(24.0).min(strip.2 / 3.0)
        } else {
            0.0
        };
        let strip_w = (strip.2 - 2.0 * arrow_w).max(0.0);
        let active = set.active_category.min(widths.len().saturating_sub(1));
        let mut first = active;
        let mut used = widths.get(active).copied().unwrap_or(0.0).min(strip_w);
        while first > 0 && used + widths[first - 1] <= strip_w {
            first -= 1;
            used += widths[first];
        }
        let mut x = strip.0 + arrow_w;
        let category_y = strip.1;
        let mut last = first;
        for i in first..widths.len() {
            let width = widths[i].min(strip_w);
            if x + width > strip.0 + arrow_w + strip_w + 0.01 {
                break;
            }
            category_rects[i] = Some((x, category_y, width, control_h));
            last = i;
            x += width;
        }
        if first > 0 {
            category_previous = Some((first - 1, (strip.0, category_y, arrow_w, control_h)));
        }
        if last + 1 < widths.len() {
            category_next = Some((
                last + 1,
                (strip.0 + strip.2 - arrow_w, category_y, arrow_w, control_h),
            ));
        }
    }
    let title_y = if wide {
        inner.1
    } else if shared_header {
        inner.1 + control_h + gap
    } else {
        search_rect.1 + 2.0 * control_h + gap * 2.0 + if compact { 0.0 } else { 6.0 }
    };
    let title_rect = (
        inner.0,
        title_y,
        inner.2,
        if compact { 0.0 } else { line * 1.25 + 6.0 },
    );
    let rows_top = title_y + title_rect.3 + if compact { 0.0 } else { 8.0 };
    let sidebar_start =
        rect.1 + pad + control_h + 12.0 + set.categories.len() as f32 * control_h + 12.0;
    let sidebar_hints = wide
        && category_rects.iter().all(Option::is_some)
        && set
            .categories
            .iter()
            .all(|name| display_width(name) as f32 * text_cw <= side_w - pad * 2.0 - 12.0)
        && sidebar_start + set.hints.len() as f32 * line + pad <= rect.1 + h
        && set.hints.iter().all(|(key, action)| {
            display_width(&format!("{key} {action}")) as f32 * text_cw <= side_w - pad * 2.0
        });
    let hint_runs = wrapped_hint_lines(
        &set.hints,
        if sidebar_hints {
            side_w - 2.0 * pad
        } else {
            inner.2
        },
        text_cw,
        sidebar_hints,
    );
    let mut footer_lines: Vec<String> = if sidebar_hints {
        Vec::new()
    } else {
        hint_runs
            .iter()
            .map(|runs| runs.iter().map(|(text, _)| text.as_str()).collect())
            .collect()
    };
    if let Some(note) = &set.footer_note {
        footer_lines.extend(wrapped_lines(note, inner.2, text_cw));
    }
    // Even in a very short window, retain a complete focused row. Pending
    // notices at the end take precedence when all the footer cannot fit.
    let footer_capacity = ((inner.1 + inner.3 - rows_top - row_h - line - 12.0) / line)
        .floor()
        .max(0.0) as usize;
    let removed = footer_lines.len().saturating_sub(footer_capacity);
    footer_lines.drain(..removed);
    let footer_gap = if footer_lines.is_empty() {
        0.0
    } else if compact {
        2.0
    } else {
        12.0
    };
    let footer_top = inner.1 + inner.3 - footer_lines.len() as f32 * line;
    let footer: Vec<_> = footer_lines
        .into_iter()
        .enumerate()
        .map(|(i, text)| (text, (inner.0, footer_top + i as f32 * line, inner.2, line)))
        .collect();
    let available = (footer_top - footer_gap - rows_top).max(0.0);
    let heading_h = line + 12.0;
    let grouped = set
        .rows
        .iter()
        .enumerate()
        .any(|(i, _)| !set.heading(i).is_empty())
        && available + 0.01 >= row_h + heading_h;
    let focused = set.focused_row.min(set.rows.len().saturating_sub(1));
    let last = set.rows.len().saturating_sub(1);
    let group_h = if grouped { heading_h } else { 0.0 };
    let first_for = |target: usize| {
        let mut first = target;
        let mut used = row_h + group_h;
        while first > 0 {
            let extra = row_h
                + if grouped && set.heading(first - 1) != set.heading(first) {
                    group_h
                } else {
                    0.0
                };
            if used + extra > available {
                break;
            }
            used += extra;
            first -= 1;
        }
        first
    };
    let max_first = first_for(last);
    let first = set
        .scroll_offset
        .map_or_else(|| first_for(focused), |offset| offset.min(max_first));
    let mut y = rows_top;
    let mut rows = Vec::new();
    let mut groups = Vec::new();
    let mut previous = None;
    for (index, row) in set.rows.iter().enumerate().skip(first) {
        let group =
            grouped && !set.heading(index).is_empty() && previous != Some(set.heading(index));
        if y + row_h + if group { group_h } else { 0.0 } > rows_top + available + 0.01 {
            break;
        }
        if group {
            groups.push((index, (inner.0, y, inner.2, group_h)));
            y += group_h;
        }
        let switch = matches!(row.control, SettingsControl::Toggle(_));
        let slot_y = y + 1.0;
        let chip_rect = if switch {
            // A switch is one fixed size, right-aligned and centred on the
            // slot; it narrows only where the row itself is narrower.
            let (track_w, track_h) = settings_switch_size(control_h);
            let track_w = track_w.min(inner.2);
            (
                inner.0 + inner.2 - track_w,
                slot_y + (control_h - track_h) * 0.5,
                track_w,
                track_h,
            )
        } else {
            // Every chip keeps one width while its value changes and is at
            // least eight columns wide. It may take what the label leaves,
            // so a long value shows whole beside a short label; where both
            // are long it keeps about half the row.
            let chip_w = if row.control == SettingsControl::Text {
                inner.2 * 0.48
            } else {
                let label_need = display_width(&row.label) as f32 * text_cw;
                // A stepping choice or number adds a square step zone at each
                // end to the padding every chip's value has.
                let zones = if row.has_step_zones() {
                    2.0 * control_h
                } else {
                    0.0
                };
                (row.chip_cols() as f32 * text_cw + 20.0 + zones)
                    .max(8.0 * text_cw + 20.0)
                    .min((inner.2 - 18.0 - label_need).max(inner.2 * 0.48))
            };
            (inner.0 + inner.2 - chip_w, slot_y, chip_w, control_h)
        };
        let label_x = inner.0 + 6.0;
        // An unavailable switch says why before its track: whole beside the
        // whole label, else in at most half the room the label leaves.
        let status_rect = (switch && row.unavailable && !row.value.is_empty()).then(|| {
            let right = (chip_rect.0 - SWITCH_STATUS_GAP).max(inner.0);
            let room = (right - 12.0 - label_x).max(0.0);
            let need = display_width(&row.value) as f32 * text_cw;
            let label_need = display_width(&row.label) as f32 * text_cw;
            let width = if need + label_need <= room + 0.01 {
                need
            } else {
                need.min(room * 0.5)
            };
            (
                right - width,
                slot_y + (control_h - line) * 0.5,
                width,
                line,
            )
        });
        let anchor = status_rect.map_or(chip_rect.0, |status| status.0);
        let reset = place_reset(
            row,
            row.reset == Some(true) || (index == focused && !set.search_focused),
            &set.reset_label,
            (label_x, anchor),
            control_h,
            text_cw,
        )
        .map(|(width, enabled, icon)| SettingsResetChip {
            rect: (
                anchor - if switch { SWITCH_RESET_GAP } else { 0.0 } - width,
                slot_y,
                width,
                control_h,
            ),
            enabled,
            icon,
        });
        let label_end = reset.map_or(anchor, |reset| reset.rect.0);
        rows.push(SettingsRowGeometry {
            index,
            rect: (inner.0, y, inner.2, row_h),
            label_rect: (
                label_x,
                slot_y + (control_h - line) * 0.5,
                (label_end - 12.0 - label_x).max(0.0),
                line,
            ),
            description_rect: (
                label_x,
                y + control_h + row_gap * 0.5,
                (inner.2 - 12.0).max(0.0),
                line,
            ),
            chip_rect,
            status_rect,
            reset,
        });
        y += row_h;
        previous = Some(set.heading(index));
    }
    let hints = if sidebar_hints {
        hint_runs
            .into_iter()
            .enumerate()
            .map(|(i, runs)| SettingsHintLine {
                runs,
                rect: (
                    rect.0 + pad,
                    sidebar_start + i as f32 * line,
                    side_w - 2.0 * pad,
                    line,
                ),
            })
            .collect()
    } else {
        hint_runs
            .into_iter()
            .enumerate()
            .skip(removed)
            .filter_map(|(i, runs)| {
                footer
                    .get(i - removed)
                    .map(|(_, rect)| SettingsHintLine { runs, rect: *rect })
            })
            .collect()
    };
    let mut layout = SettingsLayout {
        scale,
        line: line * scale,
        text_cw: text_cw * scale,
        hints,
        sidebar_hints,
        rect,
        sidebar_rect,
        content_rect,
        search_rect,
        title_rect,
        category_rects,
        category_previous,
        category_next,
        rows,
        groups,
        footer,
        empty_rect: (inner.0, rows_top, inner.2, line),
        first_row: first,
        max_first,
    };
    layout.scale_rects(scale);
    layout
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SettingsPanelGeometry {
    pub rect: Rect4,
    pub focused_rect: Rect4,
    pub first_line: usize,
    pub visible_lines: usize,
}

pub fn settings_panel_geometry(
    set: &SettingsOverlay,
    cw: f32,
    ch: f32,
    sw: f32,
    sh: f32,
    scale: f32,
) -> SettingsPanelGeometry {
    let layout = settings_layout(set, (cw, ch), (sw, sh), cw, scale);
    SettingsPanelGeometry {
        rect: layout.rect,
        focused_rect: layout
            .rows
            .iter()
            .find(|row| row.index == set.focused_row)
            .map_or(layout.empty_rect, |row| row.rect),
        first_line: layout.first_row,
        visible_lines: layout.rows.len(),
    }
}

/// Editable interior of the same chip painted for the focused row.
pub fn settings_value_rect(
    set: &SettingsOverlay,
    cw: f32,
    ch: f32,
    sw: f32,
    sh: f32,
    text_cw: f32,
    scale: f32,
) -> Rect4 {
    let layout = settings_layout(set, (cw, ch), (sw, sh), text_cw, scale);
    layout
        .rows
        .iter()
        .find(|row| row.index == set.focused_row)
        .map_or(layout.empty_rect, |row| {
            chip_text_rect(row.chip_rect, row.label_rect.3, 4.0 * layout.scale)
        })
}

/// One line of text inside `chip`, `padding` in from its sides and centred
/// on its height.
fn chip_text_rect((x, y, w, h): Rect4, line: f32, padding: f32) -> Rect4 {
    let p = padding.min(w * 0.5);
    let height = line.min(h).max(0.0);
    (
        x + p,
        y + (h - height) * 0.5,
        (w - 2.0 * p).max(0.0),
        height,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsHit {
    Outside,
    Inert,
    Search,
    Category(usize),
    Field(usize),
    /// A row's Reset chip, enabled or not. Only a primary click resets; the
    /// pointer layer treats anything else there as a hit on the row.
    Reset(usize),
}

#[allow(clippy::too_many_arguments)]
pub fn settings_hit_test(
    set: &SettingsOverlay,
    cw: f32,
    ch: f32,
    sw: f32,
    sh: f32,
    x: f32,
    y: f32,
    scale: f32,
) -> SettingsHit {
    settings_hit_test_with_text_width(set, (cw, ch), (sw, sh), (x, y), cw, scale)
}

pub fn settings_hit_test_with_text_width(
    set: &SettingsOverlay,
    cell: (f32, f32),
    surface: (f32, f32),
    cursor: (f32, f32),
    text_cw: f32,
    scale: f32,
) -> SettingsHit {
    let layout = settings_layout(set, cell, surface, text_cw, scale);
    layout.pointer_hit(cursor, None)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsTextKind {
    Title,
    Category(usize),
    Heading,
    Label(usize),
    Description(usize),
    Value(usize),
    /// The word on a row's Reset chip.
    Reset(usize),
    Muted,
}

pub(crate) struct SettingsTextItem {
    pub text: String,
    pub rect: Rect4,
    pub kind: SettingsTextKind,
    pub runs: Vec<(String, bool)>,
}

pub(crate) fn settings_text_items(
    set: &SettingsOverlay,
    layout: &SettingsLayout,
    cw: f32,
) -> Vec<SettingsTextItem> {
    let mut items = Vec::new();
    let mut push = |text: &str, rect: Rect4, kind| {
        let scale = if kind == SettingsTextKind::Title {
            1.2
        } else {
            1.0
        };
        items.push(SettingsTextItem {
            text: fit_single_line_label(
                text,
                (rect.2 / (cw * scale).max(1.0)).floor().max(0.0) as usize,
            ),
            rect,
            kind,
            runs: Vec::new(),
        });
    };
    if layout.title_rect.3 > 0.0 {
        push(&set.title, layout.title_rect, SettingsTextKind::Title);
    }
    for (i, rect) in layout.category_rects.iter().enumerate() {
        if let Some(rect) = rect {
            push(
                &set.categories[i],
                inset(*rect, 6.0 * layout.scale),
                SettingsTextKind::Category(i),
            );
        }
    }
    if !set.search_focused {
        push(
            if set.search_query.is_empty() {
                &set.search_placeholder
            } else {
                &set.search_query
            },
            inset(layout.search_rect, 6.0 * layout.scale),
            SettingsTextKind::Muted,
        );
    }
    for (first_row, rect) in &layout.groups {
        push(
            set.heading(*first_row),
            (rect.0, rect.1 + 12.0 * layout.scale, rect.2, layout.line),
            SettingsTextKind::Heading,
        );
    }
    // Centred text: fitted to `room`, then given a rect just its own width.
    // A room sized for whole columns can come back a hair short of them
    // after scaling, so allow for f32 rounding as the status text does.
    let centred = |items: &mut Vec<SettingsTextItem>, text: &str, room: Rect4, kind| {
        let cols = ((room.2 + 0.01) / cw.max(1.0)).floor().max(0.0) as usize;
        let text = fit_single_line_label(text, cols);
        let width = (display_width(&text) as f32 * cw).min(room.2);
        items.push(SettingsTextItem {
            rect: (room.0 + (room.2 - width) * 0.5, room.1, width, room.3),
            text,
            kind,
            runs: Vec::new(),
        });
    };
    let mut centred_items = Vec::new();
    for row in &layout.rows {
        let data = &set.rows[row.index];
        let line = row.label_rect.3;
        push(
            &data.label,
            row.label_rect,
            SettingsTextKind::Label(row.index),
        );
        if let Some(reset) = row.reset.filter(|reset| !reset.icon) {
            centred(
                &mut centred_items,
                &set.reset_label,
                chip_text_rect(reset.rect, line, 10.0 * layout.scale),
                SettingsTextKind::Reset(row.index),
            );
        }
        if matches!(data.control, SettingsControl::Toggle(_)) {
            // A switch's track holds symbols, not words; only an
            // unavailable one says its state, right-aligned before it.
            if let Some(status) = row.status_rect {
                let cols = ((status.2 + 0.01) / cw.max(1.0)).floor().max(0.0) as usize;
                let text = fit_single_line_label(&data.value, cols);
                let width = (display_width(&text) as f32 * cw).min(status.2);
                centred_items.push(SettingsTextItem {
                    rect: (status.0 + status.2 - width, status.1, width, status.3),
                    text,
                    kind: SettingsTextKind::Value(row.index),
                    runs: Vec::new(),
                });
            }
            push(
                &data.description,
                row.description_rect,
                SettingsTextKind::Description(row.index),
            );
            continue;
        }
        if data.steps() {
            // The chevrons are drawn in the step zones at the chip's ends
            // (`settings_chevrons`); the value is centred between them, so
            // they stay put as the value changes.
            centred(
                &mut centred_items,
                &data.value,
                chip_text_rect(
                    row.choice_value_rect(),
                    line,
                    CHOICE_VALUE_PAD * layout.scale,
                ),
                SettingsTextKind::Value(row.index),
            );
        } else if data.control == SettingsControl::Text {
            // Free text starts where its inline editor does, so opening
            // the editor does not move it.
            push(
                &data.value,
                chip_text_rect(row.chip_rect, line, 4.0 * layout.scale),
                SettingsTextKind::Value(row.index),
            );
        } else {
            centred(
                &mut centred_items,
                &data.value,
                chip_text_rect(row.chip_rect, line, 4.0 * layout.scale),
                SettingsTextKind::Value(row.index),
            );
        }
        push(
            &data.description,
            row.description_rect,
            SettingsTextKind::Description(row.index),
        );
    }
    if set.rows.is_empty() {
        push(&set.no_matches, layout.empty_rect, SettingsTextKind::Muted);
    }
    for (text, rect) in &layout.footer {
        if !layout.hints.iter().any(|hint| hint.rect == *rect) {
            push(text, *rect, SettingsTextKind::Muted);
        }
    }
    for hint in &layout.hints {
        items.push(SettingsTextItem {
            text: hint.text(),
            rect: hint.rect,
            kind: SettingsTextKind::Muted,
            runs: hint.runs.clone(),
        });
    }
    items.extend(centred_items);
    items
}

/// Width of the bar that marks the focused row and the active category:
/// a sixth of a line, so it keeps its weight at 2x.
pub(crate) fn settings_focus_bar_width(line: f32) -> f32 {
    (line / 6.0).round().max(2.0)
}

/// The focus bar along the left edge of `rect`.
pub(crate) fn settings_focus_bar((x, y, _, h): Rect4, width: f32, scale: f32) -> Rect4 {
    (x, y + 4.0 * scale, width, (h - 8.0 * scale).max(0.0))
}

/// The ink of one Settings text item. Labels, values and titles are
/// `TEXT_CONTRAST` text; descriptions, hints, notes, the placeholder and an
/// unavailable switch's state word use the palette's quieter inks. A
/// disabled row stays at the `muted` floor (4.5:1), quieter than enabled
/// descriptions: WCAG exempts an inactive control's text, and the floor
/// keeps it readable anyway.
pub(crate) fn settings_text_color(
    set: &SettingsOverlay,
    kind: SettingsTextKind,
    palette: &SettingsColors,
    theme: &kettle_config::Theme,
    colors: &mut super::chrome::Colors,
) -> Rgb {
    let (fg, bg) = (theme.foreground, theme.background);
    let index = match kind {
        SettingsTextKind::Category(index) if set.highlighted_category() == Some(index) => {
            return colors.text(fg, palette.selected);
        }
        SettingsTextKind::Category(index) if set.hover == Some(SettingsHover::Category(index)) => {
            return colors.text(fg, palette.hover);
        }
        SettingsTextKind::Title | SettingsTextKind::Heading | SettingsTextKind::Category(_) => {
            return colors.text(fg, bg);
        }
        SettingsTextKind::Muted => return palette.description,
        SettingsTextKind::Label(index)
        | SettingsTextKind::Value(index)
        | SettingsTextKind::Description(index)
        | SettingsTextKind::Reset(index) => index,
    };
    let Some(row) = set.rows.get(index) else {
        return colors.text(fg, bg);
    };
    let fill = settings_row_fill(set, index);
    let switch = matches!(row.control, SettingsControl::Toggle(_));
    // Labels, descriptions and a switch's state word sit on the row's fill;
    // chips are filled with the panel, or a well, moved for the pointer over
    // a choice or Reset.
    let surface = match kind {
        SettingsTextKind::Value(_) if set.hover == Some(SettingsHover::Choice(index)) => {
            settings_pressable(bg)
        }
        SettingsTextKind::Value(_) if !switch && set.hover == Some(SettingsHover::Value(index)) => {
            settings_pressable(palette.well)
        }
        SettingsTextKind::Value(_)
            if matches!(
                row.control,
                SettingsControl::Value | SettingsControl::Text | SettingsControl::Number
            ) =>
        {
            palette.well
        }
        SettingsTextKind::Reset(_) if set.hover == Some(SettingsHover::Reset(index)) => {
            settings_pressable(bg)
        }
        SettingsTextKind::Value(_) if !switch => bg,
        SettingsTextKind::Reset(_) => bg,
        _ => match fill {
            SettingsRowFill::Panel => bg,
            SettingsRowFill::Focused => palette.selected,
            SettingsRowFill::Hovered => palette.hover,
        },
    };
    if row.disabled {
        return colors.muted(fg, surface);
    }
    let quiet = match fill {
        SettingsRowFill::Panel => palette.description,
        SettingsRowFill::Focused => palette.description_selected,
        SettingsRowFill::Hovered => palette.description_hover,
    };
    match kind {
        SettingsTextKind::Value(_) if switch => quiet,
        SettingsTextKind::Value(_) if row.unavailable => colors.text(palette.description, surface),
        SettingsTextKind::Description(_) => quiet,
        SettingsTextKind::Reset(_) if row.reset != Some(true) => colors.muted(fg, surface),
        _ => colors.text(fg, surface),
    }
}

/// One chevron the Settings panel draws: `icon` centred in `rect`, in `ink`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SettingsChevron {
    pub(crate) icon: super::header_icons::HeaderIcon,
    pub(crate) rect: Rect4,
    pub(crate) ink: Rgb,
}

/// Every chevron in the panel: the category strip's arrows, in their boxes,
/// and a stepping choice or number's `‹` and `›`, each centred in its step
/// zone. They are drawn as icons rather than text, so they keep one size and
/// weight whatever the font, and sit where the pointer acts on them.
///
/// Each keeps the label floor against what it sits on: the panel (or well, for
/// a number), or a pressed fill where the pointer is over its zone or chip. A
/// row that does not apply is muted like its value.
pub(crate) fn settings_chevrons(
    set: &SettingsOverlay,
    layout: &SettingsLayout,
    palette: &SettingsColors,
    theme: &kettle_config::Theme,
    colors: &mut super::chrome::Colors,
) -> Vec<SettingsChevron> {
    use super::header_icons::HeaderIcon;
    let (fg, bg) = (theme.foreground, theme.background);
    let icon = |dir: i32| {
        if dir < 0 {
            HeaderIcon::ChevronLeft
        } else {
            HeaderIcon::ChevronRight
        }
    };
    let mut chevrons = Vec::new();
    for (next, arrow) in [
        (false, layout.category_previous),
        (true, layout.category_next),
    ] {
        if let Some((_, rect)) = arrow {
            let surface = if set.hover == Some(SettingsHover::Arrow(next)) {
                settings_pressable(bg)
            } else {
                bg
            };
            chevrons.push(SettingsChevron {
                icon: icon(if next { 1 } else { -1 }),
                rect,
                ink: colors.text(fg, surface),
            });
        }
    }
    for row in &layout.rows {
        let Some(data) = set.rows.get(row.index).filter(|data| data.steps()) else {
            continue;
        };
        let base = if data.control == SettingsControl::Number {
            palette.well
        } else {
            bg
        };
        for dir in [-1, 1] {
            let blocked = data.step_blocked(dir);
            let pressed = (!blocked
                && matches!(
                    set.hover,
                    Some(SettingsHover::ChoiceStep(index, step)) if index == row.index && step == dir
                ))
                || set.hover == Some(SettingsHover::Choice(row.index))
                || (data.control == SettingsControl::Number
                    && set.hover == Some(SettingsHover::Value(row.index)));
            let surface = if pressed {
                settings_pressable(base)
            } else {
                base
            };
            chevrons.push(SettingsChevron {
                icon: icon(dir),
                rect: row.choice_step_rect(dir),
                ink: if data.disabled || blocked {
                    colors.muted(fg, surface)
                } else {
                    colors.text(fg, surface)
                },
            });
        }
    }
    chevrons
}

/// Whether a switch's knob sits at its right end: switched on, even where
/// this session cannot show the effect. A disabled switch reads as off.
pub(crate) fn settings_knob_on_right(row: &SettingsRow) -> bool {
    row.control == SettingsControl::Toggle(true) && !row.disabled
}

/// What fills a row behind its controls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SettingsRowFill {
    Panel,
    /// The keyboard focus: the accent fill and its bar.
    Focused,
    /// Under the pointer: the prelight, which never moves the focus.
    Hovered,
}

/// The fill of row `index`: the focused row keeps its fill under the
/// pointer, and a row that does not apply takes no prelight.
pub(crate) fn settings_row_fill(set: &SettingsOverlay, index: usize) -> SettingsRowFill {
    if index == set.focused_row && !set.search_focused {
        SettingsRowFill::Focused
    } else if set.hover.and_then(SettingsHover::row) == Some(index)
        && set.rows.get(index).is_some_and(|row| !row.disabled)
    {
        SettingsRowFill::Hovered
    } else {
        SettingsRowFill::Panel
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SettingsSurface {
    pub(crate) rect: Rect4,
    pub(crate) fill: Rgb,
    pub(crate) stroke: Rgb,
    pub(crate) width: f32,
    pub(crate) radius: f32,
}

/// A row's control surfaces in paint order: the chip or switch track first,
/// then a switch's thumb and state symbol, then Reset.
///
/// A switch follows GNOME's and iOS's accessible switches: off, an outlined
/// well with its thumb at the left and an open ring where the thumb would
/// go; on, a solid track with a white thumb at the right and a bar where
/// the thumb was. An unavailable switch is an outline with a hollow thumb
/// and no symbol, its state said in words beside it.
pub(crate) fn settings_row_surfaces(
    row: &SettingsRowGeometry,
    data: &SettingsRow,
    palette: &SettingsColors,
    bg: Rgb,
    (row_fill, hover): (SettingsRowFill, Option<SettingsHover>),
    scale: f32,
) -> Vec<SettingsSurface> {
    let switch = matches!(data.control, SettingsControl::Toggle(_));
    let on = switch && settings_knob_on_right(data) && !data.unavailable;
    let switch_t = if switch && !data.unavailable {
        data.toggle_progress
            .map_or(if on { 1.0 } else { 0.0 }, |p| p.clamp(0.0, 1.0))
    } else {
        0.0
    };
    let switch_active = switch && !data.unavailable && switch_t >= 0.5;
    let well = matches!(
        data.control,
        SettingsControl::Value | SettingsControl::Text | SettingsControl::Number
    );
    // A switch or a choice under the pointer moves its own fill, so it
    // answers the pointer on the focused row too, whose fill stays.
    let pressed = matches!(
        hover,
        Some(SettingsHover::Choice(index) | SettingsHover::Switch(index)) if index == row.index
    );
    let well_hovered = hover == Some(SettingsHover::Value(row.index));
    let choice_step = match hover {
        Some(SettingsHover::ChoiceStep(index, dir)) if index == row.index => Some(dir),
        _ => None,
    };
    let resting = match (switch, data.unavailable, data.toggle_progress, on, well) {
        (true, true, _, _, _) => bg,
        (true, false, Some(_), _, _) => {
            super::color::over(palette.well, palette.switch_on, f64::from(switch_t), false)
        }
        (true, false, None, true, _) => palette.switch_on,
        (true, false, None, false, _) => palette.well,
        (false, _, _, _, true) => palette.well,
        (false, _, _, _, false) => bg,
    };
    let fill = if (pressed && !well) || well_hovered {
        settings_pressable(resting)
    } else {
        resting
    };
    // Reset's own fill, where it is not the joined chip's.
    let reset_fill = if hover == Some(SettingsHover::Reset(row.index)) {
        settings_pressable(bg)
    } else {
        bg
    };
    // An off switch is a well too: its outline meets the well inside it.
    let control = match (row_fill, switch && data.unavailable, well || switch) {
        (SettingsRowFill::Hovered, true, _) => palette.hover_unavailable_control,
        (_, true, _) => palette.unavailable_control,
        (SettingsRowFill::Panel, _, true) => palette.well_control,
        (SettingsRowFill::Focused, _, true) => palette.selected_well_control,
        (SettingsRowFill::Hovered, _, true) => palette.hover_well_control,
        (SettingsRowFill::Panel, _, false) => palette.control,
        (SettingsRowFill::Focused, _, false) => palette.selected_control,
        (SettingsRowFill::Hovered, _, false) => palette.hover_control,
    };
    let row_around = match row_fill {
        SettingsRowFill::Panel => bg,
        SettingsRowFill::Focused => palette.selected,
        SettingsRowFill::Hovered => palette.hover,
    };
    // A switch's outline divides its own track, which the pointer moves,
    // from the row's fill around it: it is resolved against both.
    let switch_stroke = if switch {
        use super::chrome::ICON_CONTRAST;
        if data.unavailable {
            super::color::with_min_contrast_on_both(control, fill, row_around, ICON_CONTRAST, false)
        } else {
            settings_outline(control, fill, row_around)
        }
    } else {
        control
    };
    let mut shapes = Vec::new();
    let mut shape = |rect, fill, stroke, width, radius| {
        shapes.push(SettingsSurface {
            rect,
            fill,
            stroke,
            width,
            radius,
        })
    };
    let joined = row.reset.filter(|_| {
        matches!(
            data.control,
            SettingsControl::Value
                | SettingsControl::Choice
                | SettingsControl::Number
                | SettingsControl::Text
        )
    });
    if let Some(reset) = joined {
        let (x, y, w, h) = reset.rect;
        shape(
            (x, y, row.chip_rect.0 + row.chip_rect.2 - x, h),
            fill,
            control,
            scale,
            4.0 * scale,
        );
        shape(
            inset(reset.rect, scale),
            reset_fill,
            reset_fill,
            0.0,
            3.0 * scale,
        );
        shape(
            (
                x + 4.0 * scale,
                y + scale,
                (w - 4.0 * scale).max(0.0),
                h - 2.0 * scale,
            ),
            reset_fill,
            reset_fill,
            0.0,
            0.0,
        );
        shape(
            (row.chip_rect.0 - 0.5 * scale, y, scale, h),
            control,
            control,
            0.0,
            0.0,
        );
    } else if switch {
        // On, the solid track needs an outline only where an extreme accent/row
        // combination leaves it below `SWITCH_CONTRAST` against the row fill.
        let (stroke, width) = if switch_active {
            let need = super::color::contrast_ratio(fill, row_around) < SWITCH_CONTRAST;
            (switch_stroke, if need { scale } else { 0.0 })
        } else {
            (switch_stroke, scale)
        };
        shape(row.chip_rect, fill, stroke, width, row.chip_rect.3 / 2.0);
    } else {
        shape(row.chip_rect, fill, control, scale, 4.0 * scale);
    }
    if let Some(dir) = choice_step.filter(|&dir| data.steps() && !data.step_blocked(dir)) {
        let step_fill = settings_pressable(if well { palette.well } else { bg });
        shape(
            inset(row.choice_step_rect(dir), scale),
            step_fill,
            step_fill,
            0.0,
            3.0 * scale,
        );
    }
    if switch {
        let (x, y, w, h) = row.chip_rect;
        let d = settings_switch_thumb(h, scale);
        let inset = 3.0 * scale;
        let (left, right) = (x + inset, (x + w - d - inset).max(x + inset));
        let thumb_x = if data.unavailable {
            if settings_knob_on_right(data) {
                right
            } else {
                left
            }
        } else {
            left + (right - left) * switch_t
        };
        let symbol_on_right = thumb_x < (left + right) * 0.5;
        let symbol_x = if symbol_on_right { right } else { left };
        let middle = y + h / 2.0;
        let thumb = (thumb_x, middle - d / 2.0, d, d);
        if data.unavailable {
            // Hollow: the track shows through, inside a ring that meets it.
            let ring =
                super::color::with_min_contrast(switch_stroke, fill, super::chrome::ICON_CONTRAST);
            shape(thumb, fill, ring, 1.5 * scale, d / 2.0);
        } else {
            let ink = if switch_active {
                palette.switch_thumb
            } else {
                palette.switch_off_ink
            };
            if switch_active {
                // A one-pixel shadow under the thumb lifts it off the track.
                let shadow = super::color::over(fill, Rgb::new(0, 0, 0), 0.25, false);
                shape(
                    (thumb.0, thumb.1 + scale, d, d),
                    shadow,
                    shadow,
                    0.0,
                    d / 2.0,
                );
            }
            shape(thumb, ink, ink, 0.0, d / 2.0);
            let stroke = settings_switch_stroke(scale);
            let size = settings_switch_symbol(h).max(2.0 * stroke);
            let symbol_w = if switch_active { stroke } else { size };
            let (free_start, free_end) = if symbol_on_right {
                (thumb.0 + d, x + w - inset)
            } else {
                (x + inset, thumb.0)
            };
            let min_x = (free_start + scale).ceil();
            let max_x = (free_end - symbol_w - scale).floor();
            if max_x >= min_x {
                let sx = (symbol_x + (d - symbol_w) / 2.0)
                    .round()
                    .clamp(min_x, max_x);
                let sy = (middle - size / 2.0).round();
                if switch_active {
                    shape((sx, sy, stroke, size), ink, ink, 0.0, stroke / 2.0);
                } else {
                    shape((sx, sy, size, size), fill, ink, stroke, size / 2.0);
                }
            }
        }
    }
    if let Some(reset) = row.reset.filter(|_| joined.is_none()) {
        shape(
            reset.rect,
            reset_fill,
            if reset.enabled {
                control
            } else {
                palette.border
            },
            scale,
            4.0 * scale,
        );
    }
    shapes
}

pub(crate) struct SettingsTextStyle<'a> {
    pub(crate) metrics: super::Metrics,
    pub(crate) family: &'a str,
    pub(crate) color: Rgb,
    pub(crate) description: Rgb,
    /// Settings' [`crate::Reveal::alpha`], which an item's runs are shaped
    /// with: their colours are their own, so the text area's default colour
    /// never reaches them.
    pub(crate) alpha: u8,
}

pub(crate) fn shape_settings_text(
    font_system: &mut super::FontSystem,
    buffer: &mut super::TextBuffer,
    key: &mut u64,
    item: &SettingsTextItem,
    style: &SettingsTextStyle<'_>,
) {
    use super::{Attrs, Family, Metrics, Shaping, Weight, Wrap};
    use std::hash::{Hash, Hasher};
    let title = item.kind == SettingsTextKind::Title;
    let bold = title
        || item.kind == SettingsTextKind::Heading
        || (matches!(item.kind, SettingsTextKind::Label(_))
            && style.family == kettle_config::font::FAMILY);
    let factor = if title { 1.2 } else { 1.0 };
    let metrics = Metrics::new(
        style.metrics.font_size * factor,
        style.metrics.line_height * factor,
    );
    let mut hash = std::hash::DefaultHasher::new();
    item.text.hash(&mut hash);
    item.runs.hash(&mut hash);
    bold.hash(&mut hash);
    for ink in [style.color, style.description] {
        (ink.r, ink.g, ink.b).hash(&mut hash);
    }
    // Only runs carry the alpha, and an opaque one keys as Settings that
    // never faded.
    if !item.runs.is_empty() && style.alpha < u8::MAX {
        style.alpha.hash(&mut hash);
    }
    metrics.font_size.to_bits().hash(&mut hash);
    metrics.line_height.to_bits().hash(&mut hash);
    item.rect.2.to_bits().hash(&mut hash);
    item.rect.3.to_bits().hash(&mut hash);
    style.family.hash(&mut hash);
    let current = hash.finish();
    if *key != current {
        buffer.set_metrics(metrics);
        buffer.set_size(Some(item.rect.2), Some(item.rect.3));
        buffer.set_wrap(Wrap::None);
        let base = Attrs::new()
            .family(Family::Name(style.family))
            .weight(if bold { Weight::BOLD } else { Weight::NORMAL });
        if item.runs.is_empty() {
            buffer.set_text(&item.text, &base, Shaping::Advanced, None);
        } else {
            buffer.set_rich_text(
                item.runs.iter().map(|(text, key)| {
                    let ink = if *key { style.color } else { style.description };
                    (
                        text.as_str(),
                        base.clone()
                            .color(crate::reveal::run_color(ink, style.alpha)),
                    )
                }),
                &base,
                Shaping::Advanced,
                None,
            );
        }
        *key = current;
    }
    buffer.shape_until_scroll(font_system, false);
}

/// Geometry of the compact two-cell live cursor preview pill in the Settings
/// header row, or `None` when no cursor preview is active or the header lacks
/// spare horizontal room past the title.
pub fn settings_cursor_preview_rect(
    set: &SettingsOverlay,
    layout: &SettingsLayout,
) -> Option<Rect4> {
    set.cursor_preview?;
    if layout.title_rect.3 <= 0.0 {
        return None;
    }
    let scale = layout.scale;
    let h = layout.title_rect.3.min(layout.line * 1.15 + 4.0 * scale);
    let cell_w = (layout.text_cw * 1.05).max(8.0 * scale).round();
    let pad_x = (8.0 * scale).round();
    let divider_gap = (7.0 * scale).round();
    let w = (cell_w * 2.0 + pad_x * 4.0 + divider_gap).round();
    let title_w = display_width(&set.title) as f32 * layout.text_cw * 1.2;
    if title_w + w + 16.0 * scale > layout.title_rect.2 {
        return None;
    }
    let x = layout.title_rect.0 + layout.title_rect.2 - w;
    let y = layout.title_rect.1 + (layout.title_rect.3 - h) * 0.5;
    Some((x, y, w, h))
}

/// Paint surfaces for the live cursor preview pill: outer terminal-colored
/// well, center divider, active-half accent bar, focused cursor cell (left),
/// and unfocused cursor cell (right).
pub(crate) fn settings_cursor_preview_surfaces(
    set: &SettingsOverlay,
    layout: &SettingsLayout,
    palette: &SettingsColors,
    theme: &kettle_config::Theme,
    focus: Rgb,
    scale: f32,
) -> Vec<SettingsSurface> {
    let (Some(preview), Some(rect)) = (
        set.cursor_preview,
        settings_cursor_preview_rect(set, layout),
    ) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(6);
    // Outer well on the real terminal canvas color.
    out.push(SettingsSurface {
        rect,
        fill: theme.background,
        stroke: palette.control,
        width: scale,
        radius: 5.0 * scale,
    });
    let mid_x = (rect.0 + rect.2 * 0.5).round();
    let div_pad = (4.0 * scale).round();
    out.push(SettingsSurface {
        rect: (
            mid_x,
            rect.1 + div_pad,
            scale.max(1.0),
            (rect.3 - 2.0 * div_pad).max(1.0),
        ),
        fill: palette.border,
        stroke: palette.border,
        width: 0.0,
        radius: 0.0,
    });
    // Accent underline beneath whichever half matches the focused row.
    let half_w = (rect.2 * 0.5 - 6.0 * scale).max(4.0);
    let accent_x = if preview.preview_unfocused {
        mid_x + 3.0 * scale
    } else {
        rect.0 + 3.0 * scale
    };
    let bar_h = (2.0 * scale).max(1.0);
    out.push(SettingsSurface {
        rect: (accent_x, rect.1 + rect.3 - bar_h - scale, half_w, bar_h),
        fill: focus,
        stroke: focus,
        width: 0.0,
        radius: 0.5 * scale,
    });

    let cell_w = (layout.text_cw * 1.05).max(8.0 * scale).round();
    let cell_h = (layout.line * 0.82)
        .max(10.0 * scale)
        .min((rect.3 - 8.0 * scale).max(6.0 * scale))
        .round();
    let cell_y = (rect.1 + (rect.3 - bar_h - cell_h) * 0.5).round();
    let left_x = (rect.0 + (rect.2 * 0.5 - cell_w) * 0.5).round();
    let right_x = (mid_x + (rect.2 * 0.5 - cell_w) * 0.5).round();
    let cursor_color = theme.cursor;
    let stroke_t = (2.0 * scale).max(1.0);

    let push_shape = |out: &mut Vec<SettingsSurface>, x: f32, style: kettle_config::CursorStyle| {
        let shape_rect = match style {
            kettle_config::CursorStyle::Block => (x, cell_y, cell_w, cell_h),
            kettle_config::CursorStyle::Bar => (x, cell_y, stroke_t, cell_h),
            kettle_config::CursorStyle::Underline => {
                (x, cell_y + cell_h - stroke_t, cell_w, stroke_t)
            }
        };
        out.push(SettingsSurface {
            rect: shape_rect,
            fill: cursor_color,
            stroke: cursor_color,
            width: 0.0,
            radius: 0.5 * scale,
        });
    };

    if !preview.blink || preview.blink_on {
        push_shape(&mut out, left_x, preview.style);
    }
    match preview.unfocused_style {
        kettle_config::CursorUnfocusedStyle::Hollow => {
            out.push(SettingsSurface {
                rect: (right_x, cell_y, cell_w, cell_h),
                fill: theme.background,
                stroke: cursor_color,
                width: (1.5 * scale).max(1.0),
                radius: 0.5 * scale,
            });
        }
        kettle_config::CursorUnfocusedStyle::Unchanged => {
            push_shape(&mut out, right_x, preview.style);
        }
        kettle_config::CursorUnfocusedStyle::Hidden => {}
    }
    out
}
