use super::{
    CompletionOverlay, HighlightRect, LinkRect, MediaLanePanel, PaintedCard, QuadInstance, Rect4,
    Rgb, SearchOverlay, SettingsOverlay, Text, Translator, Wrap, chrome, completion_overlay_rect,
    display_width, fit_single_line_label, rect, rects_overlap,
};

/// One quick-select hint label drawn over the focused pane at a grid cell.
#[derive(Clone)]
pub struct HintLabel {
    pub row: usize,
    pub col: usize,
    pub label: String,
    /// Dimmed because the typed prefix no longer matches it.
    pub dim: bool,
}

/// Clipped chip bounds used by painting, AccessKit and control diagnostics.
/// The chip starts at its grid `cell` and is wide enough for its label at
/// `text_cw`, the chrome text advance, which narrowed cells do not shrink.
pub fn hint_label_rect(
    hint: &HintLabel,
    pane: Rect4,
    cell: (f32, f32),
    text_cw: f32,
    padding: (f32, f32),
) -> Rect4 {
    let origin = crate::pane_grid_origin(pane, padding);
    let (cw, ch) = cell;
    let x = origin.0 + hint.col as f32 * cw;
    let y = origin.1 + hint.row as f32 * ch;
    (
        x.max(pane.0),
        y.max(pane.1),
        (hint.label.chars().count().max(1) as f32 * cw.max(text_cw))
            .min((pane.0 + pane.2 - x).max(0.0)),
        ch.min((pane.1 + pane.3 - y).max(0.0)),
    )
}

/// One row of the right-click context menu. Action labels are owned
/// `String` so the UI can build them on-demand (e.g. conditionally
/// enable Copy based on whether a selection exists); the renderer
/// stays agnostic of the `Action` enum that drives them.
#[derive(Default)]
pub struct ContextMenuRow {
    /// Matched Unicode scalar ranges in the displayed label. Ordinary menus
    /// leave this absent and retain their default text color.
    pub matched_chars: Option<Vec<std::ops::Range<usize>>>,
    pub label: String,
    /// `true` when the row is a horizontal separator rather than a
    /// selectable item. The renderer draws a thin divider line and
    /// the UI skips it during keyboard / mouse highlight changes.
    pub separator: bool,
    /// Greyed-out (e.g. Copy with no selection). Still drawn, still
    /// gives the user a sense of "this is an option that's not
    /// available right now," but not selectable.
    pub enabled: bool,
    /// Dropdown-parity: a right-aligned, dimmed shortcut hint
    /// (e.g. `Ctrl+Shift+1`). Empty = no hint. The App computes it from the
    /// LIVE keybind map so user rebinds show their actual chord.
    pub hint: String,
    /// Decorative colour swatches painted just left of the hint: the theme
    /// picker's background, foreground and ANSI red through cyan. `None` on
    /// every other row. Screen readers keep reading only the label and hint.
    pub swatches: Option<[Rgb; menu::SWATCH_COUNT]>,
    /// A check box or radio row's state. The painted label still starts with
    /// the state's [`MenuToggle::marker`], so the menu looks as it always
    /// has; screen readers take the state from here, and outside macOS the
    /// name without it.
    /// `None` on every row that is not a toggle.
    pub toggle: Option<MenuToggle>,
    /// Secondary text two columns after the label that says what the label
    /// cannot, such as a palette command's "Vertical divider". It is painted
    /// whole or not at all ([`menu_row_description_left`]). Empty on most
    /// rows.
    pub description: String,
    /// What a screen reader hears after the row's name, in place of the
    /// hint: the shortcut in words, then the description. `None` reads the
    /// hint as it is painted.
    pub a11y_description: Option<String>,
    /// The row's name as built, when fitting the label to the panel
    /// shortened it: what a screen reader hears. `None` hears `label`.
    pub a11y_name: Option<String>,
    /// What the row acts on, as the picker that built it names it: a
    /// command, a layout, a theme, an SSH row's kind and host. Accessibility
    /// binds the row's node to it, so rows whose fitted labels match are
    /// never one result. `None` binds the row by its name.
    pub a11y_key: Option<String>,
    /// A group heading, such as the empty palette's "Tabs": painted as a
    /// disabled row in secondary text, with a divider above it unless it is
    /// the first row. It is never selected, pressed, or announced as an
    /// option, and option indices skip it ([`menu_row_option`]).
    pub heading: bool,
    /// Static information in a context menu, with the contrast of shortcut
    /// labels. The row still uses `enabled` to determine selectability.
    pub informational: bool,
    /// Lit under the pointer without being selected: a picker row a hover
    /// may not select, such as the SSH launcher's Save row, which a click
    /// still runs. Painted fainter than the selection, and only on an
    /// enabled row that is not the highlighted one.
    pub prelit: bool,
}

/// The option a picker's row `row` is, counting only rows that can be
/// selected (no heading or separator): what a picker stores as its selection
/// and what accessibility numbers. `None` for a heading or separator.
pub fn menu_row_option(rows: &[ContextMenuRow], row: usize) -> Option<usize> {
    let is_option = |row: &ContextMenuRow| !row.heading && !row.separator;
    rows.get(row)
        .filter(|row| is_option(row))
        .map(|_| rows[..row].iter().filter(|row| is_option(row)).count())
}

/// The row option `option` is painted on: [`menu_row_option`]'s inverse.
pub fn menu_option_row(rows: &[ContextMenuRow], option: usize) -> Option<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, row)| !row.heading && !row.separator)
        .nth(option)
        .map(|(index, _)| index)
}

/// The state of a menu row that toggles a setting: a check box (on or off)
/// or one choice of a radio group (selected or not).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MenuToggle {
    Check(bool),
    Radio(bool),
}

impl MenuToggle {
    /// Whether the box is checked or the choice is selected.
    pub fn is_on(self) -> bool {
        match self {
            Self::Check(on) | Self::Radio(on) => on,
        }
    }

    /// The two-column marker painted before the row's label: `✓ ` or two
    /// spaces for a check box, `● ` or `○ ` for a radio choice.
    pub fn marker(self) -> &'static str {
        match self {
            Self::Check(true) => "✓ ",
            Self::Check(false) => "  ",
            Self::Radio(true) => "● ",
            Self::Radio(false) => "○ ",
        }
    }
}

/// Dropdown-parity: a menu row's display-column budget — the label plus
/// its right-aligned shortcut hint (2 spacer columns between them). One
/// formula shared by the renderer's shape + draw passes; the App's
/// anchor-clamp and hit-test twins mirror it. Display width, rather than scalar
/// count, keeps CJK, emoji, and combining-mark labels inside the panel.
pub fn menu_row_chars(row: &ContextMenuRow) -> usize {
    use unicode_width::UnicodeWidthStr as _;

    row.label.width()
        + if row.hint.is_empty() {
            0
        } else {
            row.hint.width() + 2
        }
        + if row.swatches.is_some() {
            menu::swatch_columns()
        } else {
            0
        }
}

/// Where a row's right-aligned hint starts, given its display width in pixels.
pub(crate) fn menu_hint_left(ax: f32, panel_w: f32, hint_w: f32) -> f32 {
    (ax + panel_w - 16.0 - hint_w).max(ax + 16.0)
}

/// Where a row's description starts, two columns after its label, in a panel
/// `panel_w` wide at `ax`: `None` when the row has none or it would not fit
/// whole beside the label, its hint and two columns before the hint. A
/// description is never ellipsized. The painter, and every test of what is
/// shown, measure the row's own description text here.
pub fn menu_row_description_left(
    row: &ContextMenuRow,
    ax: f32,
    panel_w: f32,
    cell_w: f32,
) -> Option<f32> {
    use unicode_width::UnicodeWidthStr as _;

    if row.description.is_empty() || row.separator {
        return None;
    }
    let needed = menu_row_chars(row) + 2 + row.description.width();
    (needed <= menu::panel_columns(panel_w, cell_w))
        .then(|| ax + 16.0 + (row.label.width() + 2) as f32 * cell_w)
}

/// The swatch squares of the row at `row_y`, left to right: just left of the
/// hint, or at the panel's right padding when the row has no hint, and
/// vertically centred. `None` when the row has no swatches or the strip would
/// cross the panel's left padding.
pub(crate) fn menu_row_swatch_rects(
    row: &ContextMenuRow,
    (ax, panel_w): (f32, f32),
    (row_y, row_h): (f32, f32),
    cw: f32,
) -> Option<[Rect4; menu::SWATCH_COUNT]> {
    use unicode_width::UnicodeWidthStr as _;

    row.swatches?;
    let right = if row.hint.is_empty() {
        ax + panel_w - 16.0
    } else {
        menu_hint_left(ax, panel_w, row.hint.width() as f32 * cw)
            - menu::SWATCH_GAP_COLUMNS as f32 * cw
    };
    let side = menu::SWATCH_SIDE * cw;
    let pitch = menu::SWATCH_PITCH * cw;
    let left = (right - (menu::SWATCH_COUNT - 1) as f32 * pitch - side).round();
    if !left.is_finite() || left < ax + 16.0 || side <= 0.0 {
        return None;
    }
    let top = (row_y + (row_h - side) * 0.5).round();
    Some(std::array::from_fn(|index| {
        (left + index as f32 * pitch, top, side, side)
    }))
}

/// Each visible row's swatches with their colours, walking the rows exactly
/// as `menu_chrome_quads` and the label pass do.
pub(crate) fn menu_swatch_rects(menu: &ContextMenu, cw: f32, ch: f32) -> Vec<(Rect4, Rgb)> {
    let mut out = Vec::new();
    if !menu.rows.iter().any(|row| row.swatches.is_some()) {
        return out;
    }
    let panel_w = context_menu_panel_width(menu, cw);
    let row_h = menu::row_height(ch);
    let sep_h = menu::SEP_H;
    let natural_h: f32 = menu
        .rows
        .iter()
        .map(|r| if r.separator { sep_h } else { row_h })
        .sum();
    let panel_h = if menu.panel_h_clamped > 0.0 {
        menu.panel_h_clamped.min(natural_h)
    } else {
        natural_h
    };
    let (ax, ay) = menu.anchor;
    let (inset, content_h) = menu_scroll_content(menu, natural_h, panel_h, row_h);
    let mut row_y = ay + inset;
    for row in menu
        .rows
        .iter()
        .skip(menu.scroll_offset.min(menu.rows.len()))
    {
        let h = if row.separator { sep_h } else { row_h };
        if row_y + h > ay + inset + content_h {
            break;
        }
        if let (Some(colors), Some(rects)) = (
            row.swatches,
            menu_row_swatch_rects(row, (ax, panel_w), (row_y, row_h), cw),
        ) {
            out.extend(rects.into_iter().zip(colors));
        }
        row_y += h;
    }
    out
}

/// The most swatch squares one frame paints; whole rows past it are skipped.
/// The theme picker's footer adds its card, 16 palette squares, the lowest
/// colour's square, two marks and the contrast button.
pub(crate) const MENU_SWATCH_SURFACES: usize =
    32 * menu::SWATCH_COUNT + crate::theme_picker::FOOTER_SURFACES;

/// Rounded swatch squares for every open menu level, outlined in the theme's
/// foreground so a swatch matching the panel background stays visible.
pub(crate) fn menu_swatch_surfaces<'a>(
    menus: impl IntoIterator<Item = &'a ContextMenu>,
    theme: &kettle_config::Theme,
    cw: f32,
    ch: f32,
) -> Vec<crate::rounded_surface::RoundedSurface> {
    let rgba = |c: Rgb, a| {
        [
            c.r as f32 / 255.0,
            c.g as f32 / 255.0,
            c.b as f32 / 255.0,
            a,
        ]
    };
    let mut out: Vec<_> = menus
        .into_iter()
        .flat_map(|menu| menu_swatch_rects(menu, cw, ch))
        .map(
            |((x, y, w, h), color)| crate::rounded_surface::RoundedSurface {
                pos: [x, y],
                size: [w, h],
                fill: rgba(color, 1.0),
                // The foreground always contrasts with the menu surface; palette 8
                // equals the background in some themes (Solarized Dark).
                stroke: rgba(theme.foreground, 0.45),
                params: [(w * 0.25).min(3.0), 1.0, 0.0, 0.0],
            },
        )
        .collect();
    out.truncate(MENU_SWATCH_SURFACES);
    out
}

/// Pinned explanatory text outside a menu's selectable/scrolling rows.
pub struct MenuStatus {
    pub lines: Vec<String>,
    pub line_height: f32,
}

impl MenuStatus {
    /// Use the renderer's natural overlay advance and line height, independent
    /// of terminal cell scaling.
    pub fn new(text: &str, width: f32, text_cell: (f32, f32)) -> Self {
        let columns = menu::text_columns(width - 32.0, text_cell.0).max(1);
        Self {
            lines: crate::confirm::wrap(text, columns),
            line_height: text_cell.1 + 4.0,
        }
    }

    pub fn height(&self) -> f32 {
        self.lines.len() as f32 * self.line_height + 12.0
    }

    pub fn line_rect(&self, band: Rect4, index: usize) -> Rect4 {
        (
            band.0 + 16.0,
            band.1 + 6.0 + index as f32 * self.line_height,
            (band.2 - 32.0).max(0.0),
            self.line_height,
        )
    }
}

/// Vertical menu panel used by the right-click menu and the command, layout,
/// and SSH pickers. The UI clamps the anchor and remains the source of truth
/// for selection and dispatch; the renderer owns only shared list paint.
pub struct ContextMenu {
    /// Fixed explanatory band between a picker header and its result rows.
    pub status: Option<MenuStatus>,
    /// Picker header above `anchor`; zero for ordinary context menus.
    pub picker_header_height: f32,
    /// The theme picker's sample and status line under its rows, inside its
    /// card; `None` for every other menu.
    pub picker_footer: Option<crate::ThemePickerFooter>,
    /// Top-left of the panel in surface pixels (already clamped).
    pub anchor: (f32, f32),
    pub rows: Vec<ContextMenuRow>,
    /// Index of the currently highlighted row. A disabled status row is the
    /// only non-empty case where this does not point at a selectable item.
    pub highlight: usize,
    /// Index of the first row the renderer should paint (Terminator
    /// menu UX parity). Rows `0..scroll_offset` are scrolled
    /// off-panel; the renderer also stops drawing when the
    /// accumulated row height exceeds `panel_h_clamped`. Zero means
    /// "show from the top".
    pub scroll_offset: usize,
    /// Panel width after the surface clamp. Zero means use natural width.
    pub panel_w_clamped: f32,
    /// Panel height after the surface clamp (App-side
    /// `context_menu_geometry` already applies the clamp); the
    /// renderer reuses it to decide which rows are visible + to
    /// position the ▲/▼ arrows. Zero means "no clamp", in which
    /// case the renderer falls back to the natural panel height.
    pub panel_h_clamped: f32,
    /// What a screen reader calls the menu, when it is not the terminal's.
    pub a11y_label: Option<String>,
}

impl ContextMenu {
    pub fn rows_rect(&self) -> Rect4 {
        (
            self.anchor.0,
            self.anchor.1,
            self.panel_w_clamped,
            self.panel_h_clamped,
        )
    }

    pub fn status_rect(&self) -> Option<Rect4> {
        self.status.as_ref().map(|status| {
            (
                self.anchor.0,
                self.anchor.1 - status.height(),
                self.panel_w_clamped,
                status.height(),
            )
        })
    }

    /// The picker's query header ([`Self::picker_header_rect`]).
    pub fn header_rect(&self) -> Rect4 {
        self.picker_header_rect()
    }

    /// A picker's query header: as wide as the card, just above its rows and
    /// any pinned status band between them.
    pub fn picker_header_rect(&self) -> Rect4 {
        let status_h = self.status.as_ref().map_or(0.0, MenuStatus::height);
        (
            self.anchor.0,
            self.anchor.1 - status_h - self.picker_header_height,
            self.panel_w_clamped,
            self.picker_header_height,
        )
    }

    pub fn card_rect(&self) -> Rect4 {
        let (x, y, w, h) = self.rows_rect();
        let above =
            self.picker_header_height + self.status.as_ref().map_or(0.0, MenuStatus::height);
        (x, y - above, w, h + above + self.picker_footer_height())
    }

    pub(crate) fn text_buffer_count(&self) -> usize {
        self.rows.len() + self.status.as_ref().map_or(0, |status| status.lines.len())
    }

    /// The height of the theme picker's footer under the rows, or zero.
    pub fn picker_footer_height(&self) -> f32 {
        self.picker_footer
            .as_ref()
            .map_or(0.0, |footer| footer.height.max(0.0))
    }

    /// The theme picker's footer laid out under the rows, in `tr`'s words.
    pub fn picker_footer_layout(
        &self,
        tr: &Translator,
        cell: (f32, f32),
    ) -> Option<crate::ThemeFooterLayout> {
        let footer = self.picker_footer.as_ref()?;
        let (x, y, w, h) = self.rows_rect();
        Some(crate::theme_footer_layout(footer, tr, (x, y + h, w), cell))
    }
    /// Only fully painted picker rows have pointer/accessibility targets.
    pub fn visible_row_rect(&self, index: usize) -> Option<Rect4> {
        if self.picker_header_height <= 0.0
            || index < self.scroll_offset
            || index >= self.rows.len()
        {
            return None;
        }
        // Text metrics can differ from physical cell height when cell-height
        // is configured; the picker header retains the latter.
        let row_h = self.picker_header_height - menu::PICKER_HEADER_PAD + menu::ROW_PAD;
        let height = |row: &ContextMenuRow| if row.separator { menu::SEP_H } else { row_h };
        let (inset, content_h) = menu::picker_scroll_content(self.panel_h_clamped);
        let offset: f32 = self.rows[self.scroll_offset..index]
            .iter()
            .map(height)
            .sum();
        let h = height(&self.rows[index]);
        if offset + h > content_h {
            return None;
        }
        Some((
            self.anchor.0,
            self.anchor.1 + inset + offset,
            self.panel_w_clamped,
            h,
        ))
    }
}

/// Width shared by context-menu buffer preparation, text placement, chrome,
/// and headless capture. A nonzero App-supplied width is authoritative because
/// it already accounts for surface clamping and label ellipsis; recomputing a
/// smaller natural width would desynchronize paint bounds from hit testing.
pub(crate) fn context_menu_panel_width(menu: &ContextMenu, cell_width: f32) -> f32 {
    let width = if menu.panel_w_clamped > 0.0 {
        menu.panel_w_clamped
    } else {
        let max_columns = menu
            .rows
            .iter()
            .filter(|row| !row.separator)
            .map(menu_row_chars)
            .max()
            .unwrap_or(0) as f32;
        menu::panel_width(max_columns, cell_width)
    };
    if width.is_finite() {
        width.max(1.0)
    } else {
        1.0
    }
}

pub(crate) fn context_menu_clip_indicators(
    rows: &[ContextMenuRow],
    scroll_offset: usize,
    panel_h: f32,
    row_h: f32,
    sep_h: f32,
) -> (bool, bool) {
    let start = scroll_offset.min(rows.len());
    let remaining_h: f32 = rows[start..]
        .iter()
        .map(|row| if row.separator { sep_h } else { row_h })
        .sum();
    (start > 0, remaining_h > panel_h)
}

/// Title-edit overlay projected by the UI.
pub struct TitleEditOverlay {
    pub label: String,
    pub input: String,
    /// The key hint after the input, already in the UI's language.
    pub hint: String,
    pub rect: Rect4,
}

/// Prefix icons verified present in both bundled JetBrains Mono and Fira Sans.
pub const TITLE_EDIT_ICON: char = '\u{25b8}';
pub const THEME_PICKER_ICON: char = '\u{25cf}';
pub const LAYOUT_PICKER_ICON: char = '\u{25ca}';

/// The title editor's text before its input: the indicator and the label. The
/// line is this prefix, the input with its caret, then the hint. The UI places
/// the input-method window after it, so both measure the same text.
pub fn title_edit_prefix(label: &str) -> String {
    format!("  {TITLE_EDIT_ICON} {label} ")
}

/// The theme picker input bar's text before the query, which the UI measures
/// to place an input method's candidate window at the painted caret.
pub fn theme_picker_prefix(tr: &Translator) -> String {
    format!(
        "  {THEME_PICKER_ICON} {} ",
        tr.text(Text::PickerThemePrompt)
    )
}

/// The layout picker input bar's text before the query.
pub fn layout_picker_prefix(tr: &Translator) -> String {
    format!(
        "  {LAYOUT_PICKER_ICON} {} ",
        tr.text(Text::PickerLayoutPrompt)
    )
}

pub fn global_search_picker_prefix(tr: &Translator) -> String {
    format!("  {} ", tr.text(Text::PickerFindPrompt))
}

/// Active input-method composition projected over the focused terminal cursor.
pub struct ImePreedit {
    pub text: String,
    pub row: usize,
    pub col: usize,
}

/// User-facing media details that are safe to project into the renderer.
/// Paths remain in the UI layer.
#[derive(Clone, Debug)]
pub enum MediaPasteReceiptKind {
    Image {
        original_width: u32,
        original_height: u32,
    },
    Video {
        extension: String,
        size: u64,
        count: usize,
        preview_pending: bool,
    },
}

/// A short-lived receipt for media paths accepted by the initiating pane.
/// The renderer receives bounded pixels and display metadata, never a path.
#[derive(Clone, Debug)]
pub struct MediaPasteReceiptOverlay {
    /// The UI language of the card's text, its accessible name, and the
    /// width its safety warning needs.
    pub tr: Translator,
    pub pane_rect: Rect4,
    pub grid_rect: Rect4,
    /// Physical pixels reserved for the focused pane's live scrollbar grab
    /// strip. The receipt stays left of this edge instead of painting an
    /// apparently clickable card over another control.
    pub right_gutter: f32,
    pub image: Option<kettle_core::ImageData>,
    pub kind: MediaPasteReceiptKind,
    /// Only Kettle's retained private image copy can be opened from the card.
    /// Video sources remain informational because native launch APIs take a
    /// path and cannot be bound to the file handle used for validation.
    pub openable: bool,
    pub remote: bool,
    pub expanded: bool,
    /// Keep the card away from the live prompt: top when the cursor is in the
    /// lower half of the grid, bottom when it is in the upper half.
    pub prefer_top: bool,
    /// True while the pointer hovers the card's dismiss footer.
    pub dismiss_hovered: bool,
}

/// Overlay state projected by the UI, covering search, links, hints, pickers,
/// menus, dialogs, and banners.
///
/// There is no `Default` outside tests (the `test-defaults` feature): a
/// default overlay speaks English and carries no state, so the UI lists every
/// field. A production build, which never enables the feature, rejects any
/// overlay built from a default.
#[cfg_attr(any(test, feature = "test-defaults"), derive(Default))]
pub struct Overlay {
    pub text_field: Option<crate::TextFieldOverlay>,
    /// The UI's language. Text the renderer words itself (the search bar, the
    /// completion count, the layout picker prompt) goes through it.
    pub tr: Translator,
    /// Search-lane projection.
    pub search: Option<SearchOverlay>,
    /// Visible, non-overlapping match spans in `(row, col)` order. Keeping this
    /// list viewport-bounded lets both quad paint and glyph recoloring stay
    /// linear in visible work.
    pub highlights: Vec<HighlightRect>,
    pub links: Vec<LinkRect>,
    /// Quick-select hint labels (drawn over the focused pane).
    pub hint_labels: Vec<HintLabel>,
    /// Painted label bounds in surface pixels, supplied by the UI projection.
    pub hint_bounds: Vec<Rect4>,
    pub pane_statuses: Vec<crate::PaneStatus>,
    /// Input-method preedit text drawn at the focused terminal cursor.
    pub ime_preedit: Option<ImePreedit>,
    /// Shell completion card shown above or below the focused pane's command.
    pub completion: Option<CompletionOverlay>,
    /// Visual receipt for the focused pane's most recent image or video paste.
    pub media_paste_receipt: Option<MediaPasteReceiptOverlay>,
    /// The preview lanes the user opened, one per pane at most, each in the
    /// share of its pane the layout carved for it.
    pub media_lanes: Vec<MediaLanePanel>,
    /// The centered viewer excluded from the window-modal backdrop.
    pub media_viewer_rect: Option<Rect4>,
    /// Native pointer for hover feedback in a focused video player.
    pub media_pointer: Option<(f32, f32)>,
    pub media_scrubbing: bool,
    /// The inline card a click at the pointer would open, as a frame drew
    /// it; its visible part is outlined in the accent.
    pub card_hover: Option<PaintedCard>,
    /// `Some(typed)` while the SSH launcher is open.
    pub ssh_query: Option<String>,
    /// Keyboard help for the SSH input lane. Ranked hosts are projected through
    /// `context_menu` so each match gets its own row.
    pub ssh_hint: String,
    /// The SSH launcher's status line after a host was saved or removed. The
    /// input lane paints it in place of the key hint, and accessibility
    /// announces it through a polite status node.
    pub ssh_status: Option<String>,
    /// `Some(typed)` while the command palette is open.
    pub palette_query: Option<String>,
    /// Keyboard help for the palette input lane. Ranked commands are projected
    /// through `context_menu`, including their live shortcut hints.
    pub palette_hint: String,
    /// Terminator parity (`layoutlauncher.py`): `Some(typed)` while
    /// the layout picker is open. Its rows use the same menu projection as the
    /// command palette.
    pub layout_picker_query: Option<String>,
    pub layout_picker_hint: String,
    pub global_search_query: Option<String>,
    /// `Some(typed)` while the theme picker is open. Its rows use the same
    /// menu projection as the command palette.
    pub theme_picker_query: Option<String>,
    pub theme_picker_hint: String,
    /// Terminator parity (edit-title overlay UX): the in-progress
    /// title-edit text + a scope label and chrome rect.
    /// `None` when no edit is in progress.
    pub edit_title: Option<TitleEditOverlay>,
    /// Window has keyboard focus. Terminal cursors are suppressed entirely
    /// while false and resume from the unchanged DEC state when focus returns.
    pub window_focused: bool,
    /// The OS draws the window opaque whatever its pixels' alpha, as macOS
    /// does under Reduce Transparency, so no desktop shows behind the panes.
    pub window_opaque: bool,
    /// The focused pane's scrollbar should paint in its bright (interacting)
    /// state because the pointer is over the scrollbar gutter or the thumb is
    /// being dragged. At rest the bar is dim. The renderer brightens a
    /// scrolled-back pane (`display_offset > 0`) itself from the snapshot, so
    /// this carries only the hover/drag signal.
    pub scrollbar_active: bool,
    /// Pane whose scrollbar is under the native pointer, including unfocused panes.
    pub scrollbar_hovered_pane: Option<u64>,
    /// Pane whose jump-to-bottom button is under the pointer, where a press
    /// would reach it.
    pub scrollback_pill_hovered: Option<u64>,
    /// Pane whose jump-to-bottom button took a press not yet released.
    pub scrollback_pill_pressed: Option<u64>,
    /// Cursor is in its "on" blink phase.
    pub cursor_visible: bool,
    /// `Some` while the right-click context menu is open. Rendered on
    /// top of everything else so an overlapping pane border doesn't
    /// occlude the menu.
    pub context_menu: Option<ContextMenu>,
    /// Visible ancestor panels of a cascading context menu, root first.
    pub context_menu_parents: Vec<ContextMenu>,
    /// Renderer projection of the confirmation dialog's prompt, buttons and focused index.
    pub confirm_dialog: Option<ConfirmDialogOverlay>,
    /// `Some` while the in-app settings overlay is open. Painted
    /// centered, above panes but below the confirm dialog.
    pub settings: Option<SettingsOverlay>,
    /// Ghostty `resize-overlay` parity: `Some((cols, rows))` while the
    /// transient size chip should paint (the app owns the timing; the
    /// renderer just draws a centered `cols×rows` chip above everything).
    pub resize_overlay: Option<(u16, u16)>,
    /// What the size chip says instead of the bare `cols×rows`: kettle-ui
    /// puts the translated font size and grid here after a font-size change.
    /// The chip is sized from this same text.
    pub resize_overlay_text: Option<String>,
    pub update_toast: Option<UpdateToastOverlay>,
    /// Persistent notices use the same painter and geometry as update toasts.
    pub notices: Vec<UpdateToastOverlay>,
    /// Visual arrival wash after jumping to an OSC 133 prompt row.
    pub prompt_jump_highlights: Vec<PromptJumpHighlightOverlay>,
    /// Per-pane scrollbar ease factor in `(0.0, 1.0)` while transitioning
    /// between rest and active states.
    pub scrollbar_ease: Vec<(u64, f32)>,
    /// Terminator parity (drag a terminal elsewhere in its tab): `Some(rect)`
    /// while a live pane drag has a drop target latched. The rect is the half
    /// of the target pane the dropped terminal would take, washed in accent
    /// with a border — the same UI-computes-geometry contract as
    /// [`TabBar::insert_marker`], so the renderer never has to know how splits
    /// are laid out.
    pub pane_drop_hint: Option<Rect4>,
    /// Highlighted split divider seam (`(rect, dragging)`) when hovered or
    /// actively dragged by the pointer.
    pub active_split_divider: Option<(Rect4, bool)>,
    /// True while the pointer hovers or drags the open picker's scrollbar.
    pub picker_scrollbar_active: bool,
    /// Where each animated surface is in its open or close transition. A
    /// closing surface is still in its field above, fading out.
    pub motion: crate::OverlayMotion,
}

/// Arrival wash projected over the destination prompt row after jumping to a
/// prompt mark.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PromptJumpHighlightOverlay {
    pub pane: u64,
    pub row: u64,
    pub alpha: f32,
}

impl Overlay {
    /// Whether an in-window modal, search bar, picker, dialog, or hint mode
    /// currently holds keyboard focus away from the terminal grid.
    pub fn modal_owns_focus(&self) -> bool {
        let open = |shown: bool, reveal: crate::Reveal| shown && !reveal.closing;
        let motion = &self.motion;
        open(self.text_field.is_some(), motion.text_field)
            || open(self.search.is_some(), motion.search)
            || open(self.settings.is_some(), motion.settings)
            || open(self.confirm_dialog.is_some(), motion.confirm)
            || self.palette_query.is_some()
            || self.ssh_query.is_some()
            || self.layout_picker_query.is_some()
            || self.global_search_query.is_some()
            || self.theme_picker_query.is_some()
            || self.edit_title.is_some()
            || !self.hint_labels.is_empty()
            || open(self.media_viewer_rect.is_some(), motion.media_viewer)
            || open(self.context_menu.is_some(), motion.menu)
    }

    /// The size chip's text while it shows: `resize_overlay_text`, or the
    /// grid as `cols×rows`.
    pub(crate) fn visible_resize_label(&self) -> Option<String> {
        let (cols, rows) = self.visible_resize_overlay()?;
        Some(
            self.resize_overlay_text
                .clone()
                .unwrap_or_else(|| format!("{cols}×{rows}")),
        )
    }

    pub(crate) fn visible_resize_overlay(&self) -> Option<(u16, u16)> {
        if self.settings.is_some()
            || self.palette_query.is_some()
            || self.ssh_query.is_some()
            || self.layout_picker_query.is_some()
            || self.global_search_query.is_some()
            || self.theme_picker_query.is_some()
            || self
                .context_menu
                .as_ref()
                .is_some_and(|menu| menu.picker_header_height > 0.0)
        {
            None
        } else {
            self.resize_overlay
        }
    }
}

/// Window-local update notification. Its geometry is shared with input and accessibility.
#[derive(Clone, Debug)]
pub struct UpdateToastOverlay {
    pub geometry: UpdateToastGeometry,
    pub message: String,
    pub details: String,
    pub close: String,
    pub opacity: f32,
    pub focused: Option<usize>,
    /// The part under the pointer that a click acts on, numbered as
    /// `focused`: 1 the details action (Show, Open config), 2 the close
    /// action (×, Dismiss), and 0 a body that acts on a click.
    pub hovered: Option<usize>,
    /// The part currently held down by a primary press, numbered like
    /// `hovered`.
    pub pressed: Option<usize>,
}

impl UpdateToastOverlay {
    /// Empty labels have no painted surface or hit target, even if a caller
    /// supplied geometry for them.
    pub fn control_geometry(&self) -> UpdateToastGeometry {
        let mut geometry = self.geometry;
        if self.details.is_empty() {
            geometry.details.2 = 0.0;
        }
        if self.close.is_empty() {
            geometry.close.2 = 0.0;
        }
        geometry
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UpdateToastGeometry {
    pub rect: Rect4,
    pub message: Rect4,
    pub details: Rect4,
    pub close: Rect4,
    pub radius: f32,
    pub unit: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateToastHit {
    Body,
    Details,
    Close,
}

impl UpdateToastGeometry {
    pub fn hit_test(&self, px: f32, py: f32) -> Option<UpdateToastHit> {
        let inside = |(x, y, w, h): Rect4| px >= x && px < x + w && py >= y && py < y + h;
        if !inside(self.rect) {
            return None;
        }
        let (x, y, w, h) = self.rect;
        let radius = self.radius.clamp(0.0, w.min(h) * 0.5);
        if radius > 0.0 {
            let dx = ((px - x - w * 0.5).abs() - (w * 0.5 - radius)).max(0.0) / radius;
            let dy = ((py - y - h * 0.5).abs() - (h * 0.5 - radius)).max(0.0) / radius;
            if dx.mul_add(dx, dy * dy) > 1.0 {
                return None;
            }
        }
        Some(if inside(self.close) {
            UpdateToastHit::Close
        } else if inside(self.details) {
            UpdateToastHit::Details
        } else {
            UpdateToastHit::Body
        })
    }
}

pub fn update_toast_geometry(
    surface: (f32, f32),
    top: f32,
    scale: f32,
    cell: (f32, f32),
    details_cells: usize,
    message: &str,
) -> Option<UpdateToastGeometry> {
    if ![surface.0, surface.1, top, scale, cell.0, cell.1]
        .iter()
        .all(|v| v.is_finite())
        || scale <= 0.0
        || cell.0 <= 0.0
        || cell.1 <= 0.0
    {
        return None;
    }
    let max_width = (surface.0 - 32.0 * scale).min(480.0 * scale);
    let y = top + 12.0 * scale;
    if max_width < 320.0 * scale || y < 0.0 || message.len() > 1024 {
        return None;
    }
    let diameter = (32.0 * scale).max(cell.0.hypot(cell.1) + 12.0 * scale);
    let details_w = details_cells as f32 * cell.0 + 24.0 * scale;
    let gap = 8.0 * scale;
    let message_gap = 12.0 * scale;
    let rows = |available: f32| {
        let columns = ((available / cell.0).floor() as usize).saturating_sub(1);
        toast_text_rows(message, columns)
    };
    let capsule_h = diameter + 12.0 * scale;
    let capsule_radius = capsule_h * 0.5;
    let capsule_fixed = capsule_radius + message_gap + details_w + gap + diameter + 6.0 * scale;
    let columns = message
        .split('\n')
        .map(unicode_width::UnicodeWidthStr::width)
        .max()
        .unwrap_or(0);
    // Preserve the wrapper's spare column even after fractional-pixel subtraction.
    let desired = (capsule_fixed + (columns as f32 + 1.0) * cell.0).ceil() + 1.0;
    let capsule_w = desired.min(max_width);
    let capsule_message = capsule_w - capsule_fixed;
    let inline_message =
        max_width - 16.0 * scale - message_gap - details_w - gap - diameter - 6.0 * scale;
    let (width, height, radius, message_x, message_y, text_width, text_rows, controls_y, right_pad) =
        if rows(capsule_message) == Some(1) {
            (
                capsule_w,
                capsule_h,
                capsule_radius,
                capsule_radius,
                (capsule_h - cell.1) * 0.5,
                capsule_message,
                1,
                6.0 * scale,
                6.0 * scale,
            )
        } else if let Some(count) = rows(inline_message).filter(|count| *count <= 2) {
            let h = (count as f32 * cell.1 + 24.0 * scale).max(capsule_h);
            (
                max_width,
                h,
                (16.0 * scale).min(h * 0.5),
                16.0 * scale,
                (h - count as f32 * cell.1) * 0.5,
                inline_message,
                count,
                (h - diameter) * 0.5,
                6.0 * scale,
            )
        } else {
            let text_width = max_width - 32.0 * scale;
            let count = rows(text_width)?;
            if count > 6 || details_w + diameter + gap + 32.0 * scale > max_width {
                return None;
            }
            let controls_y = 12.0 * scale + count as f32 * cell.1 + gap;
            let h = controls_y + diameter + 12.0 * scale;
            (
                max_width,
                h,
                (16.0 * scale).min(h * 0.5),
                16.0 * scale,
                12.0 * scale,
                text_width,
                count,
                controls_y,
                16.0 * scale,
            )
        };
    if !height.is_finite() || y + height > surface.1 - 16.0 * scale {
        return None;
    }
    let x = (surface.0 - width) * 0.5;
    let close_x = x + width - right_pad - diameter;
    Some(UpdateToastGeometry {
        rect: (x, y, width, height),
        message: (
            x + message_x,
            y + message_y,
            text_width,
            cell.1 * text_rows as f32,
        ),
        details: (
            close_x - gap - details_w,
            y + controls_y,
            details_w,
            diameter,
        ),
        close: (close_x, y + controls_y, diameter, diameter),
        radius,
        unit: scale,
    })
}

/// Text columns of [`update_toast_geometry`]'s widest, stacked layout on a
/// surface `surface_width` wide: a caller that fits text to a number of rows
/// wraps it at this many columns. Text of up to six rows there has a toast.
pub fn update_toast_columns(surface_width: f32, scale: f32, cell_width: f32) -> usize {
    let max_width = (surface_width - 32.0 * scale).min(480.0 * scale);
    let text_width = max_width - 32.0 * scale;
    if !text_width.is_finite() || cell_width <= 0.0 {
        return 0;
    }
    ((text_width / cell_width).floor().max(0.0) as usize).saturating_sub(1)
}

/// Number of lines painted by the shared notice/toast word wrapper.
pub fn toast_text_rows(text: &str, columns: usize) -> Option<usize> {
    toast_wrapped_text(text, columns).map(|(_, rows)| rows)
}

fn toast_wrapped_text(text: &str, columns: usize) -> Option<(String, usize)> {
    if columns == 0 {
        return None;
    }
    let mut rows = 0;
    let mut displayed = String::with_capacity(text.len());
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            displayed.push('\n');
        }
        rows += 1;
        let mut used = 0;
        for word in line.split_whitespace() {
            let width = unicode_width::UnicodeWidthStr::width(word);
            if used > 0 && used + 1 + width > columns {
                rows += 1;
                used = 0;
                displayed.push('\n');
            }
            if used > 0 {
                used += 1;
                displayed.push(' ');
            }
            if width > columns {
                rows += (width - 1) / columns;
                used = (width - 1) % columns + 1;
            } else {
                used += width;
            }
            displayed.push_str(word);
        }
    }
    Some((displayed, rows))
}

pub(crate) fn toast_buffer_text(
    text: &str,
    width: f32,
    cell_width: f32,
    message: bool,
) -> (std::borrow::Cow<'_, str>, Wrap) {
    if message {
        let columns = ((width / cell_width).floor() as usize).saturating_sub(1);
        let displayed = toast_wrapped_text(text, columns)
            .map(|(text, _)| text)
            .unwrap_or_default();
        // Share preferred word breaks with geometry; long version tokens use glyph wrapping.
        (std::borrow::Cow::Owned(displayed), Wrap::Glyph)
    } else {
        (std::borrow::Cow::Borrowed(text), Wrap::None)
    }
}

/// Renderer-side projection of `WindowState::confirm_dialog`.
/// Stripped of dispatch state — just the bits needed to paint.
#[derive(Debug, Clone, Default)]
pub struct ConfirmDialogOverlay {
    /// Prompt text shown at the top of the modal.
    pub heading: String,
    pub body: String,
    /// Button labels in display order (Cancel typically first).
    pub buttons: Vec<ConfirmDialogButton>,
    /// Which focus stop has focus: an index into `buttons`, or
    /// `buttons.len()` for the link of `detail`.
    pub focus_idx: usize,
    /// The hovered and the pressed focus stop, numbered like `focus_idx`.
    pub hover_idx: Option<usize>,
    pub pressed_idx: Option<usize>,
    pub scroll: usize,
    /// Structured content below the body: what a paste would send.
    pub detail: Option<ConfirmDialogDetail>,
    /// Optional "Don't ask again" checkbox shown above the buttons on close prompts.
    pub dont_ask_again: Option<bool>,
    pub dont_ask_again_label: Option<String>,
    pub dont_ask_again_hovered: bool,
    /// True while the pointer hovers the paste policy's "Settings" link.
    pub link_hovered: bool,
}

/// Paint-side button shape. Destructive buttons use a warning accent;
/// the focused button also has a visible outline.
#[derive(Debug, Clone, Default)]
pub struct ConfirmDialogButton {
    pub label: String,
    pub destructive: bool,
    /// Take the first button's neutral fill instead of the accent: a choice
    /// that is neither the recommended one nor destructive.
    pub neutral: bool,
    /// The letter of `label` underlined as the button's access key.
    pub access_key: Option<char>,
}

/// What a paste confirmation shows between its reason and its buttons: a
/// bounded preview with the control characters marked, what was found, and
/// the policy that asked with a link to change it. All text arrives resolved;
/// the renderer wraps and places it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfirmDialogDetail {
    /// The preview, logical lines separated by `\n`.
    pub preview: String,
    /// Byte ranges of `preview` that spell a control character in ASCII.
    /// Each is drawn as a chip: warning-coloured letters in an outlined box.
    /// In order, not overlapping.
    pub preview_tokens: Vec<std::ops::Range<usize>>,
    /// What the text holds, one count per part ("2 lines", "1 escape
    /// sequence"). The parts share a line, separated by a middle dot, while
    /// they fit; where the line breaks, the dot is left out.
    pub summary: Vec<String>,
    /// What each kind of control found does, most serious first.
    pub findings: Vec<ConfirmDialogFinding>,
    /// A last row for the kinds `findings` leaves out; empty for none.
    pub more: String,
    /// The policy in force, shown above the buttons.
    pub policy: String,
    /// A link after the policy text; a focus stop after the last button.
    /// Empty for none.
    pub link: String,
    /// The letter of `link` underlined as its access key.
    pub link_access_key: Option<char>,
    /// The whole question as assistive technology reads it, in place of
    /// `body`: every control character of the preview is spelled as words, so
    /// it cannot be mistaken for typed text. Never painted.
    pub description: String,
}

/// One findings row: the control as the preview spells it, what it does, and
/// how often it occurs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfirmDialogFinding {
    pub token: String,
    pub meaning: String,
    pub count: String,
    /// The control does not reach the program whichever choice is made, and
    /// `meaning` says so. Its token is drawn as plain text, not in the
    /// warning colour.
    pub removed: bool,
}

/// Most lane images one frame draws: one per pane with a lane.
pub(crate) const MAX_LANE_IMAGES: usize = 64;

/// Exact paint/input geometry for the pasted-media receipt.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MediaPasteReceiptGeometry {
    pub rect: Rect4,
    pub preview_rect: Option<Rect4>,
    pub title_rect: Rect4,
    pub detail_rect: Option<Rect4>,
    pub dismiss_rect: Rect4,
    pub openable: bool,
    pub compact: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MediaPasteReceiptHit {
    Open,
    Body,
    Dismiss,
}

impl MediaPasteReceiptGeometry {
    pub fn hit_test(self, x: f32, y: f32) -> Option<MediaPasteReceiptHit> {
        let contains = |rect: Rect4| {
            x >= rect.0 && x <= rect.0 + rect.2 && y >= rect.1 && y <= rect.1 + rect.3
        };
        if contains(self.dismiss_rect) {
            Some(MediaPasteReceiptHit::Dismiss)
        } else if contains(self.rect) {
            Some(if self.openable {
                MediaPasteReceiptHit::Open
            } else {
                MediaPasteReceiptHit::Body
            })
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NotificationGeometry {
    pub toast: Option<UpdateToastGeometry>,
    pub receipt: Option<MediaPasteReceiptGeometry>,
}

pub fn notification_geometry(
    toast: Option<UpdateToastGeometry>,
    receipt: Option<&MediaPasteReceiptOverlay>,
    completion: Option<&CompletionOverlay>,
    cell: (f32, f32),
    text_cell_width: f32,
    text_line_height: f32,
) -> NotificationGeometry {
    notification_geometry_scaled(
        toast,
        receipt,
        completion,
        cell,
        text_cell_width,
        text_line_height,
        1.0,
    )
}

pub fn notification_geometry_scaled(
    toast: Option<UpdateToastGeometry>,
    receipt: Option<&MediaPasteReceiptOverlay>,
    completion: Option<&CompletionOverlay>,
    cell: (f32, f32),
    text_cell_width: f32,
    text_line_height: f32,
    scale: f32,
) -> NotificationGeometry {
    NotificationGeometry {
        toast,
        receipt: receipt.and_then(|receipt| {
            media_paste_receipt_geometry_avoiding(
                receipt,
                completion,
                toast.map(|g| g.rect),
                cell,
                text_cell_width,
                text_line_height,
                scale,
            )
        }),
    }
}

/// Place the receipt inside its terminal grid without covering completion UI.
pub fn media_paste_receipt_geometry(
    receipt: &MediaPasteReceiptOverlay,
    completion: Option<&CompletionOverlay>,
    cell: (f32, f32),
    text_cell_width: f32,
    text_line_height: f32,
) -> Option<MediaPasteReceiptGeometry> {
    media_paste_receipt_geometry_avoiding(
        receipt,
        completion,
        None,
        cell,
        text_cell_width,
        text_line_height,
        1.0,
    )
}

fn media_paste_receipt_geometry_avoiding(
    receipt: &MediaPasteReceiptOverlay,
    completion: Option<&CompletionOverlay>,
    toast: Option<Rect4>,
    cell: (f32, f32),
    text_cell_width: f32,
    text_line_height: f32,
    scale: f32,
) -> Option<MediaPasteReceiptGeometry> {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let (cw, ch) = cell;
    if !cw.is_finite()
        || !ch.is_finite()
        || !text_cell_width.is_finite()
        || !text_line_height.is_finite()
        || cw <= 0.0
        || ch <= 0.0
        || text_cell_width <= 0.0
        || text_line_height <= 0.0
    {
        return None;
    }
    let (px, py, pw, ph) = receipt.pane_rect;
    let (gx, gy, gw, gh) = receipt.grid_rect;
    let left = px.max(gx);
    let right = (px + pw - receipt.right_gutter.max(0.0)).min(gx + gw);
    let top = py.max(gy);
    let bottom = (py + ph).min(gy + gh);
    let width = (right - left).max(0.0);
    let height = (bottom - top).max(0.0);
    let inset_x = (cw * 0.5).round().max(4.0);
    let inset_y = (ch * 0.5).round().max(4.0);
    let completion_rect = completion.and_then(|card| completion_overlay_rect(card, cell));

    let rect_for_corner = |card_w: f32, card_h: f32, top_lane: bool, right_lane: bool| {
        let x = if right_lane {
            right - inset_x - card_w
        } else {
            left + inset_x
        };
        let mut rect = if top_lane {
            (x, top + inset_y, card_w, card_h)
        } else {
            (x, bottom - inset_y - card_h, card_w, card_h)
        };
        if let Some(toast) = toast
            && rects_overlap(rect, toast)
        {
            rect.1 = toast.1 + toast.3 + inset_y;
        }
        rect
    };
    let expanded_w = (cw * 46.0).min(width - inset_x * 2.0);
    let pad = (cw * 0.75).round().max(6.0);
    let detail_lines = if receipt.remote { 4.0 } else { 2.0 };
    let text_height = pad * 2.0 + text_line_height * (1.8 + detail_lines);
    let expanded_h = (ch * if receipt.remote { 8.0 } else { 7.0 }).max(text_height);
    let image_box_w = (expanded_w * 0.40).max(text_cell_width * 8.0);
    let detail_w = expanded_w - pad * 3.0 - image_box_w;
    let dismiss_size = (24.0 * scale).max(text_line_height * 1.5);
    let dismiss_inset = (5.0 * scale).round();
    let top_details_clear_dismiss = pad + text_line_height * 1.8 >= dismiss_inset + dismiss_size;
    // The remote warning is safety information, not decorative copy. Admit
    // the full card only when its actual detail box can hold the longest line;
    // the six-pixel padding floor and terminal `cell-width` scaling mean a
    // budget based on terminal columns is not the width the chrome glyphs use.
    let min_expanded_columns = if receipt.remote { 28.0 } else { 22.0 };
    let min_detail_columns = if receipt.remote {
        remote_warning_columns(&receipt.tr)
    } else {
        5.0
    };
    let choose_corner = |card_w: f32, card_h: f32, expanded: bool| {
        if card_w + inset_x * 2.0 > width || card_h + inset_y * 2.0 > height {
            return None;
        }
        let right_top = (rect_for_corner(card_w, card_h, true, true), true);
        let right_bottom = (rect_for_corner(card_w, card_h, false, true), false);
        let left_top = (rect_for_corner(card_w, card_h, true, false), true);
        let left_bottom = (rect_for_corner(card_w, card_h, false, false), false);
        let candidates = if receipt.prefer_top {
            [right_top, right_bottom, left_top, left_bottom]
        } else {
            [right_bottom, right_top, left_bottom, left_top]
        };
        candidates.into_iter().find(|(candidate, top_lane)| {
            let final_detail_w = if *top_lane && top_details_clear_dismiss {
                detail_w
            } else {
                detail_w + pad - dismiss_inset - dismiss_size - text_cell_width * 0.5
            };
            (!expanded || !receipt.remote || final_detail_w >= text_cell_width * min_detail_columns)
                && completion_rect.is_none_or(|other| !rects_overlap(*candidate, other))
                && candidate.1 >= top + inset_y
                && candidate.1 + card_h <= bottom - inset_y
                && toast.is_none_or(|other| !rects_overlap(*candidate, other))
        })
    };

    let expanded_corner = (expanded_w >= text_cell_width * min_expanded_columns
        && detail_w >= text_cell_width * min_detail_columns
        && expanded_h + inset_y * 2.0 <= height)
        .then(|| choose_corner(expanded_w, expanded_h, true))
        .flatten();

    if receipt.expanded
        && let Some((rect, top_lane)) = expanded_corner
    {
        let preview_box_h = (expanded_h - pad * 2.0).max(ch * 3.0);
        let preview_aspect = receipt.image.as_ref().map_or(16.0 / 9.0, |image| {
            image.width as f32 / image.height.max(1) as f32
        });
        let box_aspect = image_box_w / preview_box_h;
        let (preview_w, preview_h) = if preview_aspect >= box_aspect {
            (image_box_w, image_box_w / preview_aspect)
        } else {
            (preview_box_h * preview_aspect, preview_box_h)
        };
        let preview_rect = (
            rect.0 + pad + (image_box_w - preview_w) * 0.5,
            rect.1 + pad + (preview_box_h - preview_h) * 0.5,
            preview_w,
            preview_h,
        );
        let text_x = rect.0 + pad + image_box_w + pad;
        let dismiss_rect = (
            rect.0 + rect.2 - dismiss_inset - dismiss_size,
            if top_lane {
                rect.1 + dismiss_inset
            } else {
                rect.1 + rect.3 - dismiss_inset - dismiss_size
            },
            dismiss_size,
            dismiss_size,
        );
        // Reserve the dismiss column in both lanes. At ordinary sizes the
        // bottom-lane title sits well above the button, but the supported
        // minimum font and cell height can make those bands touch.
        let title_right = dismiss_rect.0 - text_cell_width * 0.5;
        let title_w = (title_right - text_x).max(0.0);
        let detail_right = if top_lane && top_details_clear_dismiss {
            rect.0 + rect.2 - pad
        } else {
            dismiss_rect.0 - text_cell_width * 0.5
        };
        let detail_box_w = (detail_right - text_x).max(0.0);
        return Some(MediaPasteReceiptGeometry {
            rect,
            preview_rect: Some(preview_rect),
            title_rect: (text_x, rect.1 + pad, title_w, text_line_height * 1.5),
            detail_rect: Some((
                text_x,
                rect.1 + pad + text_line_height * 1.8,
                detail_box_w,
                text_line_height * detail_lines,
            )),
            dismiss_rect,
            openable: receipt.openable,
            compact: false,
        });
    }

    let dismiss_size = (24.0 * scale).max(text_line_height);
    let dismiss_inset = (5.0 * scale).round();
    // 28 cells, or wider when the title needs it: in the remote case the
    // title is a safety warning, so a longer language widens the card rather
    // than cutting it. The sum mirrors `title_rect` below, plus a pixel so the
    // column floor cannot lose the last one. Growth stops at the expanded
    // card's width when they share a lane, so the whole chip stays inside the
    // card it expands into, and at the pane; past that the title is cut.
    let title_w =
        display_width(&media_paste_receipt_compact_title(receipt)) as f32 * text_cell_width;
    let title_card_w = cw + title_w + cw * 0.5 + dismiss_size + dismiss_inset + 1.0;
    let max_card_w = expanded_corner.map_or(width - inset_x * 2.0, |(rect, _)| rect.2);
    let card_w = (cw * 28.0)
        .max(title_card_w)
        .min(max_card_w)
        .min(width - inset_x * 2.0);
    let card_h = (ch * 2.1)
        .max(text_line_height + inset_y)
        .max(dismiss_size + dismiss_inset * 2.0)
        .max(34.0 * scale);
    // Compact and expanded states share a lane whenever the full card can be
    // placed. Otherwise moving onto the chip can make the card jump to the
    // opposite corner, immediately lose hover, and oscillate forever.
    let (rect, top_lane) = if let Some((expanded_rect, top_lane)) = expanded_corner {
        (
            (
                expanded_rect.0 + expanded_rect.2 - card_w,
                if top_lane {
                    expanded_rect.1
                } else {
                    expanded_rect.1 + expanded_rect.3 - card_h
                },
                card_w,
                card_h,
            ),
            top_lane,
        )
    } else {
        choose_corner(card_w, card_h, false)?
    };
    let dismiss_rect = (
        rect.0 + rect.2 - dismiss_inset - dismiss_size,
        if top_lane {
            rect.1 + dismiss_inset
        } else {
            rect.1 + card_h - dismiss_inset - dismiss_size
        },
        dismiss_size,
        dismiss_size,
    );
    (card_w >= cw * 12.0).then_some(MediaPasteReceiptGeometry {
        rect,
        preview_rect: None,
        title_rect: (
            rect.0 + cw,
            rect.1 + (card_h - text_line_height) * 0.5,
            (dismiss_rect.0 - cw * 0.5 - (rect.0 + cw)).max(cw),
            text_line_height,
        ),
        detail_rect: None,
        dismiss_rect,
        openable: receipt.openable,
        compact: true,
    })
}

/// Detail columns an expanded remote card needs: its widest warning line in
/// the UI's language, plus the dismiss column the bottom lane reserves. In
/// English that is the 18 columns the card has always required.
pub(crate) fn remote_warning_columns(tr: &Translator) -> f32 {
    let widest = [Text::ReceiptRemotePane, Text::ReceiptLocalPathOnly]
        .into_iter()
        .map(|line| display_width(tr.text(line)))
        .max()
        .unwrap_or(0);
    (widest + 3).max(18) as f32
}

/// The compact card's title, which also sizes the card.
pub(crate) fn media_paste_receipt_compact_title(receipt: &MediaPasteReceiptOverlay) -> String {
    let tr = &receipt.tr;
    match &receipt.kind {
        _ if receipt.remote => tr.text(Text::ReceiptTitleRemote).to_string(),
        MediaPasteReceiptKind::Video { count, .. } if *count > 1 => {
            tr.receipt_title_videos(*count as u64)
        }
        MediaPasteReceiptKind::Image { .. } => tr.text(Text::ReceiptTitleImage).to_string(),
        MediaPasteReceiptKind::Video { .. } => tr.text(Text::ReceiptTitleVideo).to_string(),
    }
}

pub(crate) fn media_paste_receipt_text(
    receipt: &MediaPasteReceiptOverlay,
    geometry: &MediaPasteReceiptGeometry,
    text_cell_width: f32,
) -> (String, String) {
    let tr = &receipt.tr;
    let title_columns = (geometry.title_rect.2 / text_cell_width).floor().max(0.0) as usize;
    let title = match &receipt.kind {
        _ if geometry.compact => media_paste_receipt_compact_title(receipt),
        MediaPasteReceiptKind::Image { .. } => tr.text(Text::ReceiptTitleImage).to_string(),
        MediaPasteReceiptKind::Video { .. } => tr.text(Text::ReceiptTitleVideo).to_string(),
    };
    let title = fit_single_line_label(&title, title_columns);

    let detail = geometry.detail_rect.map_or_else(String::new, |rect| {
        let columns = (rect.2 / text_cell_width).floor().max(0.0) as usize;
        let mut lines = match &receipt.kind {
            MediaPasteReceiptKind::Image {
                original_width,
                original_height,
            } => vec![
                format!("{original_width} × {original_height}"),
                tr.text(Text::ReceiptPathOnCommandLine).to_string(),
            ],
            MediaPasteReceiptKind::Video {
                extension,
                size,
                count,
                preview_pending,
            } => {
                let mut lines = Vec::with_capacity(4);
                lines.push(if *count > 1 {
                    format!(
                        "{} · {extension} · {}",
                        tr.receipt_first_of(*count as u64),
                        format_media_size(*size)
                    )
                } else {
                    format!("{extension} · {}", format_media_size(*size))
                });
                lines.push(
                    tr.text(if *preview_pending {
                        Text::ReceiptPreparingPoster
                    } else {
                        Text::ReceiptPathOnCommandLine
                    })
                    .to_string(),
                );
                lines
            }
        };
        if receipt.remote {
            lines.push(tr.text(Text::ReceiptRemotePane).to_string());
            lines.push(tr.text(Text::ReceiptLocalPathOnly).to_string());
        }
        lines
            .into_iter()
            .map(|line| fit_single_line_label(&line, columns))
            .collect::<Vec<_>>()
            .join("\n")
    });
    (title, detail)
}

/// Format a media byte count for receipt chrome and accessibility labels.
pub fn format_media_size(bytes: u64) -> String {
    const KB: u64 = 1_000;
    const MB: u64 = KB * 1_000;
    const GB: u64 = MB * 1_000;
    if bytes >= GB {
        format!("{:.1} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else {
        format!("{bytes} B")
    }
}

/// Activity state of a tab — `Normal` draws no indicator, `Output`
/// draws a filled cyan disc, `Bell` a drawn yellow bell on a top or bottom
/// tab bar; vertical tabs draw a square dot in each colour.
/// Terminator-parity affordance ("you've got new output in an inactive tab").
/// Renderer-side enum so the UI doesn't need to leak its
/// `kettle_ui::mux::TabActivity` type across crate boundaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TabActivity {
    #[default]
    Normal,
    Output,
    Bell,
    /// Inactive tab had unseen output but went quiet for
    /// at least `tab-silence-threshold-ms`. Terminator's "Silence
    /// Watcher" affordance — useful for tail-following long jobs
    /// (`tail -f`, build watchers) where the *absence* of output is
    /// the signal the user wants. Drawn on a top or bottom tab bar as a
    /// dim chrome-gray ring, distinct from `Output` (a cyan disc) and
    /// `Bell` (a yellow bell) by shape as well as colour; vertical
    /// tabs draw a gray dot.
    Silent,
}

/// One tab segment in the tab bar.
pub struct TabSeg {
    pub idx: usize,
    /// Full segment rect.
    pub rect: Rect4,
    /// Text lane within the segment, excluding fixed controls such as the
    /// trailing close button.
    pub title_rect: Rect4,
    /// Optional right-aligned platform shortcut and its text lane.
    pub hint: Option<(Rect4, String)>,
    /// Close-button (✕) hit rect within the segment.
    pub close: Rect4,
    pub title: String,
    /// Home-abbreviated full cwd path when the label is directory-derived,
    /// enabling width-aware tiering (full path → leaf dir name → tail). `None`
    /// for explicit/override and shell-set (OSC 2) titles, which use the
    /// `fit_tab_title` middle-ellipsis path.
    pub path: Option<String>,
    pub active: bool,
    /// Inactive-tab activity. Always `Normal` on the
    /// active segment so the focused-tab accent isn't doubled-up by
    /// a redundant dot.
    pub activity: TabActivity,
}

/// Compact shortcut badge drawn over the leading edge of a visible
/// horizontal tab while holding a go-to-tab modifier, fading in from 0 to 255 ms.
#[derive(Clone, Debug, PartialEq)]
pub struct TabPeekBadge {
    /// Tab index in `TabBar::segments`.
    pub idx: usize,
    /// Pill bounding rectangle in physical pixels.
    pub rect: Rect4,
    /// Shortcut trigger token (`"1"`..`"9"` or rebound trigger such as `"F1"`).
    pub label: String,
    /// Fade-in opacity in `0.0..=1.0`.
    pub alpha: f32,
}

/// Thin status-bar strip at the top or bottom of the
/// surface. Disabled by default; when on, the App sets `height` > 0
/// and supplies a pre-formatted single-line string.
///
/// Content is a free-form `String` so the App can compose whatever
/// it wants (the default: "HH:MM:SS UTC · theme · pane title").
/// Renderer just draws background + text; layout / refresh / content
/// composition all live in the App.
pub struct StatusBar {
    /// Height in px (0 = hidden).
    pub height: f32,
    /// Top-left y of the strip. At the top it is 0, or just below a top tab
    /// bar. At the bottom the App places it above the search lane.
    pub y: f32,
    /// Pre-formatted content (single line).
    pub text: String,
}

impl StatusBar {
    pub fn hidden() -> Self {
        StatusBar {
            height: 0.0,
            y: 0.0,
            text: String::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowControl {
    Minimize,
    Maximize,
    Restore,
    Close,
}

impl WindowControl {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Minimize => "minimize",
            Self::Maximize => "maximize",
            Self::Restore => "restore",
            Self::Close => "close",
        }
    }
}

pub struct WindowControlButton {
    pub action: WindowControl,
    pub rect: Rect4,
    pub label: String,
    pub hovered: bool,
    pub pressed: bool,
}

pub struct TabBar {
    /// Linux CSD controls in physical pixels, shared by every consumer.
    pub window_controls: Vec<WindowControlButton>,
    pub pressed_new_tab: bool,
    pub pressed_new_tab_menu: bool,
    /// The launcher menu owns the popup, including while a submenu is open.
    pub new_tab_menu_open: bool,
    /// Live shortcut in spoken form for accessibility descriptions.
    pub new_tab_shortcut: Option<String>,
    /// Localized action and live shortcut for the currently hovered control.
    pub tooltip: Option<String>,
    /// Trailing shortcut suffix (for example `"  ⌘1"`) kept visible after an
    /// ellipsis when [`Self::tooltip`] must truncate to fit the window.
    pub tooltip_suffix: Option<String>,
    /// The control `tooltip` hangs from when it is not one of the strip's
    /// own buttons, which the renderer finds from their hover state: an
    /// overflow arrow, a tab whose title is cut, or a media viewer's button.
    pub tooltip_anchor: Option<Rect4>,
    /// The strip replaces the macOS caption and has a fixed native height.
    pub in_titlebar: bool,
    /// Kettle draws this strip as the Linux (GNOME) header bar: `+` leads
    /// it, and a hairline separates it from the terminal below.
    pub linux_header: bool,
    /// The header's only tab, drawn as the window title: no tab surface,
    /// accent line, hover fill or close button, and its title is resolved
    /// against the header. A second tab brings back the tab look.
    pub lone_title: bool,
    /// Row 1 header bar height above a dedicated tab strip row (`0.0` for
    /// single-row strips; `46 * scale` on a two-row GNOME header).
    pub header_height: f32,
    /// Centered Row 1 title lane for a two-row GNOME header when tabs sit
    /// on the dedicated row below it.
    pub header_title_rect: Option<Rect4>,
    /// Recording warning, independent of the configurable tab format.
    pub recording_notice: String,
    /// Bar height in px (0 = hidden).
    pub height: f32,
    /// Top-left Y of the bar. 0 at the top; at the bottom the App places it
    /// above the search lane and any bottom status bar.
    pub y: f32,
    pub segments: Vec<TabSeg>,
    /// The trailing "new tab" (+) button rect.
    pub new_tab: Rect4,
    /// The `▾` dropdown-arrow rect, beside `new_tab`.
    /// Clicking it opens the new-tab shell chooser. Zero-area `(0,0,0,0)` when
    /// the dropdown is disabled (vertical tab bars) — the renderer then draws a
    /// plain `+` and the hit-test skips the arrow branch.
    pub new_tab_menu: Rect4,
    /// The pointer is over the `+` hit target. The UI computes this from the
    /// same rect used for click dispatch, so hover paint cannot drift from the
    /// action users actually trigger.
    pub hovered_new_tab: bool,
    /// The pointer is over the shell-dropdown hit target beside
    /// `+`. Kept separate so each half has an unambiguous hover response.
    pub hovered_new_tab_menu: bool,
    /// The GNOME header's Find button, left of its main menu: GNOME's
    /// `edit-find` magnifier, which opens Find and closes it again.
    /// Zero-area `(0,0,0,0)` on every other strip and in a header too narrow
    /// to keep it; the renderer then draws nothing.
    pub search: Rect4,
    pub hovered_search: bool,
    pub pressed_search: bool,
    /// Find is open in this window, so the Find button shows as toggled on.
    pub search_open: bool,
    /// Visual indicator that broadcast / group-input mode is
    /// on in this window. Without this, the user can forget broadcast is
    /// enabled and type to one pane expecting it to stay local — every
    /// keystroke goes to every pane in the scope (the tab, the window or a
    /// named group) silently. The renderer tints the active tab segment with
    /// a warning accent when set; the panes the input reaches are outlined
    /// from each `PaneView::broadcast`.
    pub broadcast: bool,
    /// Index of the segment whose `✕` close button is currently
    /// hovered by the mouse — used to draw a hover background so the
    /// user can tell the trailing glyph is a real button. Horizontal tabs
    /// show it only on the active or hovered segment; side tabs always show
    /// it. Computed in the UI's cursor-sync path.
    pub hovered_close_idx: Option<usize>,
    /// Index of the segment whose `✕` close button is held down by a primary press.
    pub pressed_close_idx: Option<usize>,
    /// Segment under the pointer.
    pub hovered_tab_idx: Option<usize>,
    /// Ghost-drag indicator: `Some(cursor_x)` while a
    /// left-button drag is in progress in the tab bar. The renderer
    /// draws a translucent overlay copy of the dragged (active) tab
    /// segment centered at `cursor_x`, so the user sees what's being
    /// moved while the underlying segments snap into place via
    /// `Mux::move_active_tab`. `None` while no drag is active.
    pub drag_cursor_x: Option<f32>,
    /// The same thing for a vertical (left/right) bar, where the strip runs
    /// down the window and the ghost follows the cursor's **y**. Exactly one of
    /// the two is ever `Some`, chosen by which bar was built. A single
    /// "main-axis" field would have been tidier, but this one is reported over
    /// the control plane under its own name, and agents already read it.
    pub drag_cursor_y: Option<f32>,
    /// 0.0..=1.0 tear-off lift, measuring how far the drag has moved from
    /// the tab band toward the tear threshold. 0.0 at/inside the band,
    /// 1.0 at (or past) the distance `tear_threshold_crossed` fires at.
    /// Escalates the ghost's shadow/opacity (`tab_drag::*_LIFT*`) so a
    /// release visibly reads as "this will tear off". Only non-zero while
    /// `drag_cursor_x` is live and the drag FSM is in a Dragging state;
    /// on non-Wayland the tear consumes the gesture at 1.0, so the full
    /// range is mostly visible on Wayland's at-release path.
    pub tear_lift: f32,
    /// `Some(rect)` while a torn-off
    /// window hovers this window's tab band — the accent-colored
    /// insertion marker showing where the dropped tab will land. The
    /// UI computes the rect (a `tab_drag::INSERT_MARKER_PX` line between
    /// segments, oriented per `tab-bar-pos`) so the renderer stays
    /// geometry-free, same contract as `hovered_close_idx`.
    pub insert_marker: Option<Rect4>,
    /// The strip's full band rect in surface
    /// coords, both orientations — the canvas for the dock-target
    /// highlight (`tab_drag::DOCK_HIGHLIGHT_*`) drawn while
    /// `insert_marker` is latched. UI-computed, same geometry-free
    /// contract as `insert_marker`.
    pub band: Rect4,
    /// The back scroll button: `‹` at the start of a top or bottom bar, `⌃`
    /// above the rows of a side bar. Present (non-zero) only while the bar
    /// overflows; clicking it steps to the previous tab, which scrolls the
    /// bar. `(0,0,0,0)` when every tab fits.
    pub scroll_left: Rect4,
    /// The forward scroll button, `›` or `⌄` (see `scroll_left`).
    pub scroll_right: Rect4,
    /// The pointer is over `scroll_left` or `scroll_right`, from the same
    /// rects the press uses.
    pub hovered_scroll_left: bool,
    pub hovered_scroll_right: bool,
    /// Primary press held on `scroll_left` or `scroll_right`.
    pub pressed_scroll_left: bool,
    pub pressed_scroll_right: bool,
    /// Compact shortcut badges overlaid on visible horizontal tabs while a
    /// go-to-tab modifier is held.
    pub peek_badges: Vec<TabPeekBadge>,
    /// Optional rasterized symbol masks for the titlebar `+` and `▾` controls.
    pub new_tab_icon_mask: Option<crate::header_icons::SymbolMask>,
    pub new_tab_menu_icon_mask: Option<crate::header_icons::SymbolMask>,
    /// Joined dropdown chevron next to the Linux header's `+` button, when visible.
    pub linux_new_tab_split_menu: Rect4,
    pub hovered_linux_new_tab_split_menu: bool,
    pub pressed_linux_new_tab_split_menu: bool,
    pub linux_new_tab_split_menu_open: bool,
    /// Use thinner Ubuntu Yaru symbolic strokes in the Linux header.
    pub linux_yaru_icons: bool,
    /// Round the window's top outer corners when unmaximized under Wayland CSD.
    pub linux_rounded_top_corners: bool,
}

impl TabBar {
    /// Height of the strip row holding tabs and overflow controls.
    pub fn tab_row_height(&self) -> f32 {
        (self.height - self.header_height).max(0.0)
    }

    /// Top Y of the strip row holding tabs and overflow controls.
    pub fn tab_row_y(&self) -> f32 {
        self.y + self.header_height
    }

    pub fn hidden() -> Self {
        TabBar {
            window_controls: Vec::new(),
            pressed_new_tab: false,
            pressed_new_tab_menu: false,
            new_tab_menu_open: false,
            new_tab_shortcut: None,
            tooltip: None,
            tooltip_suffix: None,
            tooltip_anchor: None,
            in_titlebar: false,
            linux_header: false,
            lone_title: false,
            header_height: 0.0,
            header_title_rect: None,
            recording_notice: String::new(),
            height: 0.0,
            y: 0.0,
            segments: Vec::new(),
            new_tab: (0.0, 0.0, 0.0, 0.0),
            new_tab_menu: (0.0, 0.0, 0.0, 0.0),
            hovered_new_tab: false,
            hovered_new_tab_menu: false,
            search: (0.0, 0.0, 0.0, 0.0),
            hovered_search: false,
            pressed_search: false,
            search_open: false,
            broadcast: false,
            hovered_close_idx: None,
            pressed_close_idx: None,
            hovered_tab_idx: None,
            drag_cursor_x: None,
            drag_cursor_y: None,
            tear_lift: 0.0,
            insert_marker: None,
            band: (0.0, 0.0, 0.0, 0.0),
            scroll_left: (0.0, 0.0, 0.0, 0.0),
            scroll_right: (0.0, 0.0, 0.0, 0.0),
            hovered_scroll_left: false,
            hovered_scroll_right: false,
            pressed_scroll_left: false,
            pressed_scroll_right: false,
            peek_badges: Vec::new(),
            new_tab_icon_mask: None,
            new_tab_menu_icon_mask: None,
            linux_new_tab_split_menu: (0.0, 0.0, 0.0, 0.0),
            hovered_linux_new_tab_split_menu: false,
            pressed_linux_new_tab_split_menu: false,
            linux_new_tab_split_menu_open: false,
            linux_yaru_icons: false,
            linux_rounded_top_corners: false,
        }
    }
}

pub(crate) const NEW_TAB_MENU_GLYPH: &str = "▾";

pub(crate) const NEW_TAB_PLUS_GLYPH: &str = "+";

/// Center one shaped, single-line chrome glyph inside its interactive rect.
/// Keeping this independent of the font's advance and the tab-bar height is
/// what makes visually different symbols such as `▾` and `+` share one optical
/// center without hard-coded spaces or padding that drift across fonts/scales.
/// The tab bar's overflow arrows, back and forward: chevrons across a top or
/// bottom bar, and their upright forms down a side one.
pub(crate) fn scroll_arrow_glyphs(vertical: bool) -> (&'static str, &'static str) {
    if vertical {
        ("⌃", "⌄")
    } else {
        (" ‹", " ›")
    }
}

/// One menu level's panel in surface pixels, as the painter, the label pass
/// and the swatches lay it out. `None` when the geometry cannot be painted.
struct MenuPanel {
    ax: f32,
    ay: f32,
    panel_w: f32,
    panel_h: f32,
    inset: f32,
    content_h: f32,
    row_h: f32,
}

/// A picker's rows fill its panel; a context menu keeps arrow strips at the
/// edges it is cut at.
fn menu_scroll_content(menu: &ContextMenu, natural_h: f32, panel_h: f32, row_h: f32) -> (f32, f32) {
    if menu.picker_header_height > 0.0 {
        menu::picker_scroll_content(panel_h)
    } else {
        menu::scroll_content(natural_h, panel_h, row_h)
    }
}

fn menu_panel(menu: &ContextMenu, cw: f32, ch: f32) -> Option<MenuPanel> {
    let panel_w = context_menu_panel_width(menu, cw);
    let row_h = menu::row_height(ch);
    // Terminator menu UX: natural panel height (sum of every row) may exceed
    // the surface. App-side `context_menu_geometry` already computed the
    // clamped height; if non-zero we honor it, otherwise use the unclamped
    // natural sum.
    let natural_h: f32 = menu
        .rows
        .iter()
        .map(|r| if r.separator { menu::SEP_H } else { row_h })
        .sum();
    let panel_h = if menu.panel_h_clamped > 0.0 {
        menu.panel_h_clamped.min(natural_h)
    } else {
        natural_h
    };
    let (ax, ay) = menu.anchor;
    if !panel_w.is_finite()
        || !panel_h.is_finite()
        || !ax.is_finite()
        || !ay.is_finite()
        || panel_w <= 0.0
        || panel_h <= 0.0
    {
        return None;
    }
    let (inset, content_h) = menu_scroll_content(menu, natural_h, panel_h, row_h);
    Some(MenuPanel {
        ax,
        ay,
        panel_w,
        panel_h,
        inset,
        content_h,
        row_h,
    })
}

/// Each painted row of one menu level with its rect, separators included, in
/// paint order. Scrolled-off rows and rows that would cross the cut edge are
/// left out. Chrome, labels and the selection all walk this list, and the
/// UI's hit testing and accessibility bounds must produce the same rects.
pub fn context_menu_row_rects(menu: &ContextMenu, (cw, ch): (f32, f32)) -> Vec<(usize, Rect4)> {
    let Some(panel) = menu_panel(menu, cw, ch) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut row_y = panel.ay + panel.inset;
    let bottom = panel.ay + panel.inset + panel.content_h;
    let start = menu.scroll_offset.min(menu.rows.len());
    for (i, row) in menu.rows.iter().enumerate().skip(start) {
        let h = if row.separator {
            menu::SEP_H
        } else {
            panel.row_h
        };
        if row_y + h > bottom {
            break;
        }
        out.push((i, (panel.ax, row_y, panel.panel_w, h)));
        row_y += h;
    }
    out
}

/// Build a menu level's flat chrome quads: the picker's header divider, the
/// separator lines and the scroll arrows at a cut edge. The panel, its shadow
/// and the selection are rounded surfaces from [`menu_level_surfaces`], drawn
/// just before these.
///
/// Shared between [`Renderer::render_frame`] and [`capture_png_with`]
/// so the live menu and the headless visual-regression screenshot
/// produce identical pixels.
pub(crate) fn menu_chrome_quads(
    menu: &ContextMenu,
    theme: &kettle_config::Theme,
    accent: Rgb,
    cw: f32,
    ch: f32,
    colors: &mut chrome::Colors,
) -> Vec<QuadInstance> {
    let mut out: Vec<QuadInstance> = Vec::new();
    let Some(MenuPanel {
        ax,
        ay,
        panel_w,
        panel_h,
        inset,
        content_h,
        row_h,
    }) = menu_panel(menu, cw, ch)
    else {
        return out;
    };
    let sep_h = menu::SEP_H;
    let (clipped_top, clipped_bottom) =
        context_menu_clip_indicators(&menu.rows, menu.scroll_offset, content_h, row_h, sep_h);

    if menu.picker_header_height > 0.0 {
        out.push(rect(
            ax + 1.0,
            ay,
            panel_w - 2.0,
            1.0,
            theme.palette[8],
            0.65,
        ));
    }
    // A heading's divider sits on its top edge, as wide as a separator's.
    for (_, (_, row_y, _, _)) in context_menu_row_rects(menu, (cw, ch))
        .into_iter()
        .filter(|(i, _)| *i > 0 && menu.rows[*i].heading)
    {
        out.push(rect(
            ax + 12.0,
            row_y,
            (panel_w - 24.0).max(0.0),
            1.0,
            theme.palette[8],
            0.55,
        ));
    }
    for (_, (_, row_y, _, _)) in context_menu_row_rects(menu, (cw, ch))
        .into_iter()
        .filter(|(i, _)| menu.rows[*i].separator)
    {
        out.push(rect(
            ax + 12.0,
            row_y + sep_h * 0.5 - 0.5,
            (panel_w - 24.0).max(0.0),
            1.0,
            theme.palette[8],
            0.55,
        ));
    }
    let arrow = colors.icon(accent, theme.background);
    for (visible, top, down) in [
        (clipped_top, ay, false),
        (clipped_bottom, ay + panel_h - inset, true),
    ] {
        if !visible || inset <= 0.0 {
            continue;
        }
        let center = ax + panel_w * 0.5;
        let size = (inset * 0.7).min(panel_w * 0.25);
        let step_h = (inset / 3.0).min(2.0);
        for step in 0..3 {
            let width = size * (step + 1) as f32 / 3.0;
            let dy = if down { 2 - step } else { step } as f32 * step_h;
            let y = top + (inset - 3.0 * step_h) * 0.5 + dy;
            out.push(rect(center - width * 0.5, y, width, step_h, arrow, 1.0));
        }
    }
    out
}

/// Corner radius of a menu or picker panel, in logical pixels.
pub(crate) const MENU_PANEL_RADIUS: f32 = 10.0;
/// The selection's inset from the row's sides and from its top and bottom,
/// in logical pixels. The side inset stops short of the labels, which start
/// 16 physical pixels in at every scale.
pub(crate) const MENU_SELECTION_INSET: (f32, f32) = (5.0, 2.0);
const MENU_SELECTION_MAX_INSET_X: f32 = 10.0;
/// The selection's corner radius, in logical pixels.
pub(crate) const MENU_SELECTION_RADIUS: f32 = 5.0;
/// The panel's shadow, as concentric rounded layers from the tightest out:
/// how far each spreads past the panel and drops below it, in logical
/// pixels, and its opacity. Stacked, they darken most at the panel's edge and
/// fade out over about ten pixels, more below the panel than above it.
pub(crate) const MENU_SHADOW_LAYERS: [(f32, f32, f32); 4] = [
    (1.0, 1.0, 0.10),
    (3.0, 2.0, 0.07),
    (6.0, 4.0, 0.05),
    (10.0, 6.0, 0.035),
];
/// The most rounded surfaces one level paints: its shadow, panel, selection,
/// a picker row's hover prelight and a picker's scrollbar thumb.
pub(crate) const MENU_LEVEL_SURFACES: usize = MENU_SHADOW_LAYERS.len() + 4;
/// Levels whose surfaces fit in one frame. Kettle's own menus nest a few
/// levels deep at most; a deeper stack paints only its deepest levels' panels.
pub(crate) const MENU_SURFACE_LEVELS: usize = 16;
pub(crate) const MENU_SURFACES: usize = MENU_LEVEL_SURFACES * MENU_SURFACE_LEVELS;

/// The rounded surfaces of one menu or picker level, in draw order: a soft
/// layered shadow, the bordered panel, then the highlighted row's inset
/// selection and a prelit row's fainter one. Each is filled with the opaque
/// colour the label pass resolves its text contrast against. Only the radii,
/// the shadow and the selection's inset follow `scale`; rows, paddings and
/// hit targets do not.
pub(crate) fn menu_level_surfaces(
    menu: &ContextMenu,
    theme: &kettle_config::Theme,
    accent: Rgb,
    (cw, ch): (f32, f32),
    scale: f32,
    colors: &mut chrome::Colors,
    linear: bool,
) -> Vec<crate::rounded_surface::RoundedSurface> {
    use crate::rounded_surface::RoundedSurface;
    let rgba = |c: Rgb, a| {
        [
            c.r as f32 / 255.0,
            c.g as f32 / 255.0,
            c.b as f32 / 255.0,
            a,
        ]
    };
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let panel = menu_panel(menu, cw, ch);
    let card = if menu.picker_header_height > 0.0 {
        // A picker's card holds its query header, and any pinned status
        // band, above the rows.
        let (x, y, _, h) = menu.card_rect();
        Some((x, y, context_menu_panel_width(menu, cw), h))
    } else {
        panel.as_ref().map(|p| (p.ax, p.ay, p.panel_w, p.panel_h))
    };
    let Some((x, y, w, h)) = card
        .filter(|&(x, y, w, h)| [x, y, w, h].iter().all(|v| v.is_finite()) && w > 0.0 && h > 0.0)
    else {
        return Vec::new();
    };
    let radius = (MENU_PANEL_RADIUS * scale).min(w * 0.5).min(h * 0.5);
    let mut out = Vec::with_capacity(MENU_LEVEL_SURFACES);
    for &(spread, drop, alpha) in MENU_SHADOW_LAYERS.iter().rev() {
        let (spread, drop) = (spread * scale, drop * scale);
        out.push(RoundedSurface {
            pos: [x - spread, y - spread + drop],
            size: [w + 2.0 * spread, h + 2.0 * spread],
            fill: rgba(Rgb::new(0, 0, 0), alpha),
            stroke: [0.0; 4],
            params: [radius + spread, 0.0, 0.0, 0.0],
        });
    }
    // The border is blended over the panel colour here and drawn opaque: the
    // shader leaves the panel's fill out of its border band, so a
    // translucent stroke would let the parent level, the terminal and this
    // level's own shadow show through the edge.
    let border = colors.surface(theme.background, theme.palette[8], 0.65, linear);
    out.push(RoundedSurface {
        pos: [x, y],
        size: [w, h],
        fill: rgba(theme.background, 1.0),
        stroke: rgba(border, 1.0),
        params: [radius, 1.0, 0.0, 0.0],
    });
    let rows = context_menu_row_rects(menu, (cw, ch));
    let mut inset_row = |(rx, ry, rw, rh): Rect4, fill: Rgb| {
        let inset_x = (MENU_SELECTION_INSET.0 * scale).min(MENU_SELECTION_MAX_INSET_X);
        let inset_y = (MENU_SELECTION_INSET.1 * scale).min(rh * 0.15);
        let (sw, sh) = (rw - 2.0 * inset_x, rh - 2.0 * inset_y);
        if sw > 0.0 && sh > 0.0 {
            out.push(RoundedSurface {
                pos: [rx + inset_x, ry + inset_y],
                size: [sw, sh],
                fill: rgba(fill, 1.0),
                stroke: [0.0; 4],
                params: [(MENU_SELECTION_RADIUS * scale).min(sh * 0.5), 0.0, 0.0, 0.0],
            });
        }
    };
    if let Some(&(_, rect)) = rows.iter().find(|(i, _)| menu_row_selected(menu, *i)) {
        inset_row(rect, menu_selection_fill(theme, accent, colors, linear));
    }
    if let Some(&(_, rect)) = rows.iter().find(|(i, _)| menu_row_prelit(menu, *i)) {
        inset_row(rect, menu_prelight_fill(theme, accent, colors, linear));
    }
    if let Some((tx, ty, tw, th)) = picker_scroll_thumb(menu, (cw, ch), scale) {
        out.push(RoundedSurface {
            pos: [tx, ty],
            size: [tw, th],
            fill: rgba(picker_scroll_thumb_color(theme, colors), 1.0),
            stroke: [0.0; 4],
            params: [tw * 0.5, 0.0, 0.0, 0.0],
        });
    }
    out
}

/// Geometry for a picker's interactive vertical scrollbar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PickerScrollbarGeometry {
    pub track: Rect4,
    /// Wider hit target spanning the right gutter so the scrollbar is easy to grab.
    pub hit_track: Rect4,
    pub thumb: Rect4,
    pub max_offset: usize,
}

/// Interactive scrollbar geometry for an overflowing picker.
pub fn picker_scrollbar_geometry(
    menu: &ContextMenu,
    cell: (f32, f32),
    scale: f32,
) -> Option<PickerScrollbarGeometry> {
    if menu.picker_header_height <= 0.0 {
        return None;
    }
    let panel = menu_panel(menu, cell.0, cell.1)?;
    let total = menu.rows.len();
    let visible = context_menu_row_rects(menu, cell).len();
    if visible == 0 || visible >= total {
        return None;
    }
    let inset_x = (MENU_SELECTION_INSET.0 * scale).min(MENU_SELECTION_MAX_INSET_X);
    // The panel border is one pixel at every scale.
    let gap = inset_x - 1.0;
    let width = (gap * 0.6).max(2.0).min(gap);
    let x = panel.ax + panel.panel_w - inset_x + (gap - width) * 0.5;
    let top = panel.ay + MENU_SELECTION_INSET.1 * scale;
    let bottom = panel.ay + panel.panel_h - MENU_PANEL_RADIUS * scale;
    let track = bottom - top;
    if !(track > 0.0 && width > 0.0 && x.is_finite()) {
        return None;
    }
    // At least one row tall, so a long list's thumb still reads as one.
    let height = (track * visible as f32 / total as f32)
        .max(panel.row_h.min(track))
        .min(track);
    let max_offset = total - visible;
    let offset = menu.scroll_offset.min(max_offset) as f32 / max_offset as f32;
    let thumb = (x, top + (track - height) * offset, width, height);
    let hit_w = (12.0 * scale).max(inset_x).min(panel.panel_w * 0.25);
    let hit_track = (panel.ax + panel.panel_w - hit_w, top, hit_w, track);
    Some(PickerScrollbarGeometry {
        track: (x, top, width, track),
        hit_track,
        thumb,
        max_offset,
    })
}

/// Map a pointer Y coordinate and grab offset from the thumb's top edge to a
/// clamped picker scroll offset.
pub fn picker_scrollbar_offset_for_y(
    sb: &PickerScrollbarGeometry,
    y: f32,
    grab_offset: f32,
) -> usize {
    if sb.max_offset == 0 {
        return 0;
    }
    let travel = (sb.track.3 - sb.thumb.3).max(0.0);
    if travel <= 0.0 {
        return 0;
    }
    let frac = ((y - grab_offset - sb.track.1) / travel).clamp(0.0, 1.0);
    (frac * sb.max_offset as f32).round() as usize
}

/// The scrollbar thumb of a picker whose rows do not all fit: a pill in the
/// gap between the selection's right inset and the panel border, so it
/// never covers the selection, a label, a hint or a swatch strip. Its length
/// is the visible share of the rows, at least one row, and its place follows
/// the scroll offset.
/// The track stops a corner radius short of the panel's rounded bottom.
pub(crate) fn picker_scroll_thumb(
    menu: &ContextMenu,
    cell: (f32, f32),
    scale: f32,
) -> Option<Rect4> {
    picker_scrollbar_geometry(menu, cell, scale).map(|sb| sb.thumb)
}

/// The thumb's colour: the theme's foreground dimmed as muted text is, held
/// at the 3:1 non-text minimum against the panel.
pub(crate) fn picker_scroll_thumb_color(
    theme: &kettle_config::Theme,
    colors: &mut chrome::Colors,
) -> Rgb {
    colors.icon(
        crate::dim_blend(theme.foreground, theme.background),
        theme.background,
    )
}

/// The fill and edge of a bar that asks for input.
/// The fill is a neutral the theme's own foreground reads on at WCAG AA
/// (4.5:1); the edge is the bar's `accent`, kept at the 3:1 minimum for
/// non-text UI against that fill. Each bar keeps its own accent, so the
/// palette, the pickers and the title editor still look different.
#[cfg(test)]
pub(crate) fn input_bar_colors(theme: &kettle_config::Theme, accent: Rgb) -> (Rgb, Rgb) {
    let mut colors = chrome::Colors::default();
    let fill = colors.text(theme.palette[8], theme.foreground);
    let edge = colors.icon(accent, fill);
    (fill, edge)
}

/// Queue an input bar at `(x, y, w, h)`: the opaque fill from
/// [`input_bar_colors`] with 2px top and 4px left edges. Opaque because the
/// contrast is computed against the fill alone; content showing through would
/// change it.
pub(crate) fn push_input_bar(
    quads: &mut Vec<QuadInstance>,
    (x, y, w, h): (f32, f32, f32, f32),
    theme: &kettle_config::Theme,
    accent: Rgb,
    colors: &mut chrome::Colors,
) {
    let fill = colors.text(theme.palette[8], theme.foreground);
    let edge = colors.icon(accent, fill);
    quads.push(rect(x, y, w, h, fill, 1.0));
    quads.push(rect(x, y, w, 2.0, edge, 1.0));
    quads.push(rect(x, y, 4.0, h, edge, 1.0));
}

pub(crate) fn push_resize_overlay_chrome(
    quads: &mut Vec<QuadInstance>,
    (x, y, w, h): Rect4,
    theme: &kettle_config::Theme,
    accent: Rgb,
    colors: &mut chrome::Colors,
) -> Rgb {
    let palette = colors.completion(theme, accent);
    let edge = colors.icon(accent, palette.panel_bg);
    // Opaque chrome keeps contrast independent of terminal pixels below it.
    quads.push(rect(x, y, w, h, palette.panel_bg, 1.0));
    quads.push(rect(x, y, w, 1.0, edge, 1.0));
    quads.push(rect(x, y + h - 1.0, w, 1.0, edge, 1.0));
    quads.push(rect(x, y, 1.0, h, edge, 1.0));
    quads.push(rect(x + w - 1.0, y, 1.0, h, edge, 1.0));
    palette.label
}

// Named constants for the right-click context-menu chrome. Public so
// `kettle-ui` reads the same values through `kettle_render::menu` instead
// of redeclaring them.
pub mod menu {
    pub const PICKER_HEADER_PAD: f32 = 14.0;
    /// Vertical padding inside each context-menu row. Cell height +
    /// `ROW_PAD` = total row height (~28-32 px on default cell
    /// metrics, a comfortable click target).
    pub const ROW_PAD: f32 = 12.0;
    /// Height of one selectable menu row for a text cell height. Paint, hit
    /// testing and accessibility bounds all take their row height from here.
    pub fn row_height(cell_h: f32) -> f32 {
        cell_h + ROW_PAD
    }
    /// Separator row height. Smaller than a regular row so the menu
    /// reads as grouped without wasting vertical space.
    pub const SEP_H: f32 = 8.0;
    /// Height of each pointer target at the cut edges of a scrolling menu.
    pub const SCROLL_H: f32 = 18.0;

    /// A picker's content inset and height: its rows fill the panel from the
    /// header down. Pickers scroll with the selection and the wheel and show
    /// a scrollbar thumb, so they keep no arrow strips at the cut edges.
    pub fn picker_scroll_content(panel_h: f32) -> (f32, f32) {
        (0.0, panel_h.max(0.0))
    }

    /// Content inset and height shared by paint, pointer targets and navigation.
    pub fn scroll_content(natural_h: f32, panel_h: f32, row_h: f32) -> (f32, f32) {
        let inset = if natural_h > panel_h {
            SCROLL_H.min(((panel_h - row_h) * 0.5).max(0.0))
        } else {
            0.0
        };
        (inset, (panel_h - 2.0 * inset).max(0.0))
    }
    /// Horizontal padding inside the panel: `max_columns * cw + H_PAD`.
    /// Gives the longest label breathing room and lets short labels
    /// (Copy) still feel like a real menu surface.
    pub const H_PAD: f32 = 40.0;
    /// Minimum panel width — overrides the chars-based math when the
    /// longest label is tiny.
    pub const MIN_W: f32 = 180.0;
    /// Convert a content-column budget into the natural context-menu width.
    pub fn panel_width(max_columns: f32, cell_width: f32) -> f32 {
        (max_columns * cell_width + H_PAD).max(MIN_W)
    }

    /// Recover the number of text columns that fit inside a panel width.
    pub fn panel_columns(panel_width: f32, cell_width: f32) -> usize {
        let columns = text_columns(panel_width - H_PAD, cell_width);
        let next = columns.saturating_add(1);
        // Inverting the panel width can round an exact fit below a whole
        // column. Check the next column with the forward width calculation.
        if cell_width > 0.0 && next as f32 * cell_width + H_PAD <= panel_width {
            next
        } else {
            columns
        }
    }

    /// Text-column budget after the caller has removed its slot's padding.
    pub fn text_columns(content_width: f32, cell_width: f32) -> usize {
        if cell_width <= 0.0 {
            return 0;
        }
        (content_width.max(0.0) / cell_width).floor() as usize
    }
    /// Top + bottom breathing room reserved when clamping the panel
    /// height to the surface (for scrollable submenus). Keeps
    /// the menu from kissing the window edge.
    pub const PANEL_BREATHING: f32 = 80.0;

    /// Squares in a row's swatch strip.
    pub const SWATCH_COUNT: usize = 8;
    /// A swatch square's side, in cell widths.
    pub const SWATCH_SIDE: f32 = 1.0;
    /// From one swatch's left edge to the next, in cell widths.
    pub const SWATCH_PITCH: f32 = 1.5;
    /// Blank columns between the strip and the hint, or the label when a row
    /// has no hint.
    pub const SWATCH_GAP_COLUMNS: usize = 2;

    /// Columns a swatch strip reserves in its row, gap included. The row
    /// measure, the UI's narrow-window fit and the painter all use it.
    pub fn swatch_columns() -> usize {
        ((SWATCH_COUNT - 1) as f32 * SWATCH_PITCH + SWATCH_SIDE).ceil() as usize
            + SWATCH_GAP_COLUMNS
    }
}

// Tab-drag rendering constants, public for kettle-ui like `menu` above.
// Only paint geometry/opacity lives here. Gesture *thresholds* (arm
// distance, tear hysteresis) stay in kettle-ui with the drag FSM.
pub mod tab_drag {
    /// Drag-ghost drop-shadow offset at rest (no tear pending).
    pub const GHOST_SHADOW_OFFSET_PX: f32 = 3.0;
    /// Drag-ghost drop-shadow opacity at rest.
    pub const GHOST_SHADOW_ALPHA: f32 = 0.30;
    /// Drag-ghost body opacity at rest (`theme.background` copy).
    pub const GHOST_BG_ALPHA: f32 = 0.85;
    /// Accent strip width on the ghost's leading edge — matches the live
    /// active segment's strip.
    pub const GHOST_ACCENT_W_PX: f32 = 2.0;

    /// Extra shadow offset at full tear-lift (`TabBar::tear_lift = 1.0`,
    /// cursor at the tear threshold): the ghost visibly "lifts off" the
    /// bar as a release becomes a tear.
    pub const GHOST_SHADOW_OFFSET_LIFT_PX: f32 = 5.0;
    /// Extra shadow opacity at full tear-lift.
    pub const GHOST_SHADOW_ALPHA_LIFT: f32 = 0.25;
    /// Body opacity *reduction* at full tear-lift — the ghost fades as it
    /// leaves the strip, signalling "this is coming out".
    pub const GHOST_BG_ALPHA_LIFT: f32 = 0.30;

    /// Re-dock insertion-marker line thickness. 3px survives dark-on-dark
    /// themes at a glance.
    pub const INSERT_MARKER_PX: f32 = 3.0;
    /// Square end-caps on the insertion marker — the "bullet" idiom the
    /// per-tab activity dot already uses (this renderer has no curves).
    pub const INSERT_MARKER_CAP_PX: f32 = 5.0;

    /// Dock-target band wash opacity while a torn window hovers a strip.
    /// The only latch signal every platform shares — the Windows-only
    /// torn-window translucency is additive on top of this.
    pub const DOCK_HIGHLIGHT_WASH_ALPHA: f32 = 0.14;
    /// Accent border thickness on the band's pane-facing edge.
    pub const DOCK_HIGHLIGHT_BORDER_PX: f32 = 2.0;
    /// Accent border opacity.
    pub const DOCK_HIGHLIGHT_BORDER_ALPHA: f32 = 0.55;
}

/// The rich-text spans use scalar positions, never UTF-8 byte offsets.
pub(crate) fn menu_label_spans(row: &ContextMenuRow) -> Vec<(&str, bool)> {
    if row.matched_chars.is_none() {
        return vec![(&row.label, false)];
    }
    row.label
        .char_indices()
        .enumerate()
        .map(|(index, (byte, ch))| {
            (
                &row.label[byte..byte + ch.len_utf8()],
                row.matched_chars
                    .as_ref()
                    .is_some_and(|ranges| ranges.iter().any(|range| range.contains(&index))),
            )
        })
        .collect()
}

/// Whether row `index` of `menu` paints the inset selection: the highlighted
/// row, when it is an enabled item. The surface, label and match passes all
/// ask this one question so they cannot disagree about which row is selected.
pub(crate) fn menu_row_selected(menu: &ContextMenu, index: usize) -> bool {
    index == menu.highlight
        && menu
            .rows
            .get(index)
            .is_some_and(|row| row.enabled && !row.separator)
}

/// Whether row `index` of `menu` paints the hover prelight: a prelit enabled
/// item that is not also the selected row, which paints the selection.
pub(crate) fn menu_row_prelit(menu: &ContextMenu, index: usize) -> bool {
    !menu_row_selected(menu, index)
        && menu
            .rows
            .get(index)
            .is_some_and(|row| row.prelit && row.enabled && !row.separator)
}

/// The opaque fill behind the selected row, which its text is resolved against.
pub(crate) fn menu_selection_fill(
    theme: &kettle_config::Theme,
    accent: Rgb,
    colors: &mut chrome::Colors,
    linear: bool,
) -> Rgb {
    colors.surface(theme.background, accent, 0.18, linear)
}

/// The opaque fill behind a prelit row: half the selection's accent, the
/// hover mix the dialog buttons use, so it reads as a hover and not as a
/// second selection.
pub(crate) fn menu_prelight_fill(
    theme: &kettle_config::Theme,
    accent: Rgb,
    colors: &mut chrome::Colors,
    linear: bool,
) -> Rgb {
    colors.surface(theme.background, accent, 0.09, linear)
}

/// The surface a menu row's text sits on.
pub(crate) fn menu_row_background(
    selected: bool,
    theme: &kettle_config::Theme,
    accent: Rgb,
    colors: &mut chrome::Colors,
    linear: bool,
) -> Rgb {
    if selected {
        menu_selection_fill(theme, accent, colors, linear)
    } else {
        theme.background
    }
}

/// The surface row `index` of `menu` paints its text on: the selection, the
/// hover prelight, or the panel.
pub(crate) fn menu_row_fill(
    menu: &ContextMenu,
    index: usize,
    theme: &kettle_config::Theme,
    accent: Rgb,
    colors: &mut chrome::Colors,
    linear: bool,
) -> Rgb {
    if menu_row_prelit(menu, index) {
        menu_prelight_fill(theme, accent, colors, linear)
    } else {
        menu_row_background(
            menu_row_selected(menu, index),
            theme,
            accent,
            colors,
            linear,
        )
    }
}

/// The colour of a menu row's label on `background`. A picker's disabled row
/// is its empty-state message ("No matching command"). Messages and static
/// information use secondary text. Unavailable commands stay muted.
pub(crate) fn menu_row_text_color(
    menu: &ContextMenu,
    row: &ContextMenuRow,
    theme: &kettle_config::Theme,
    background: Rgb,
    colors: &mut chrome::Colors,
) -> Rgb {
    if row.enabled {
        colors.text(theme.foreground, background)
    } else if row.informational || menu.picker_header_height > 0.0 {
        colors.secondary(theme.foreground, background)
    } else {
        colors.muted(theme.foreground, background)
    }
}

/// The colour of a picker header's key hint and placeholder: secondary
/// text, quieter than the query but clearer than muted chrome.
pub(crate) fn picker_header_secondary_color(
    theme: &kettle_config::Theme,
    colors: &mut chrome::Colors,
) -> Rgb {
    colors.secondary(theme.foreground, theme.background)
}

/// The colour of text field slot `slot` (0 prefix, 1 editor, 2 key hint, as
/// [`crate::text_field_rects`] orders them). A picker header paints its query
/// as text and its key hint as secondary text; other fields lift `fg` to text
/// contrast against `theme.background`.
pub(crate) fn text_field_slot_color(
    picker: bool,
    slot: usize,
    theme: &kettle_config::Theme,
    fg: Rgb,
    colors: &mut chrome::Colors,
) -> Rgb {
    if !picker {
        colors.text(fg, theme.background)
    } else if slot == 2 {
        picker_header_secondary_color(theme, colors)
    } else {
        colors.text(theme.foreground, theme.background)
    }
}

/// The colour of a picker row's matched characters: the accent, moved only as
/// far as it must to read at 4.5:1 on the row's own surface. The accent is
/// close in lightness to the selection fill it tints, so the selected row
/// needs this most.
pub(crate) fn menu_match_color(
    selected: bool,
    theme: &kettle_config::Theme,
    accent: Rgb,
    colors: &mut chrome::Colors,
    linear: bool,
) -> Rgb {
    let background = menu_row_background(selected, theme, accent, colors, linear);
    colors.text(accent, background)
}

/// How a row's matched characters are shaped: in [`menu_match_color`], at the
/// label's own weight, faded to the menu's [`crate::Reveal::alpha`]. A bold
/// face is not guaranteed to exist for the configured family, and a fallback
/// face would change the label's width and break its ellipsis, so the match
/// is carried by colour alone.
pub(crate) fn menu_match_attrs<'a>(
    base: &glyphon::Attrs<'a>,
    matched: Rgb,
    alpha: u8,
) -> glyphon::Attrs<'a> {
    base.clone().color(crate::reveal::run_color(matched, alpha))
}

/// Re-shape key for a row's matched spans; `matched` and `alpha` are the
/// colour they are baked with, so moving the selection reshapes the rows it
/// leaves and enters, and each frame of a fade reshapes the rows with
/// matches. An opaque alpha is left out, so a settled row keys as it would
/// had the menu never faded.
pub(crate) fn menu_match_key(row: &ContextMenuRow, matched: Rgb, alpha: u8) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hash = std::hash::DefaultHasher::new();
    row.matched_chars.hash(&mut hash);
    if row
        .matched_chars
        .as_ref()
        .is_some_and(|ranges| !ranges.is_empty())
    {
        (matched.r, matched.g, matched.b).hash(&mut hash);
        if alpha < u8::MAX {
            alpha.hash(&mut hash);
        }
    }
    hash.finish()
}

/// Chrome text drawn after the menu levels (hint labels, receipts, completion)
/// must not paint through a menu panel.
pub(crate) fn exclude_menu_text(areas: &mut Vec<super::TextArea<'_>>, hole: Rect4) {
    let original = std::mem::take(areas);
    for area in original {
        for bounds in menu_text_bounds_outside(area.bounds, hole) {
            areas.push(super::TextArea {
                bounds,
                ..area.clone()
            });
        }
    }
}

pub(crate) fn menu_text_bounds_outside(
    bounds: super::TextBounds,
    (x, y, w, h): Rect4,
) -> Vec<super::TextBounds> {
    let left = bounds.left.max(x.floor() as i32);
    let top = bounds.top.max(y.floor() as i32);
    let right = bounds.right.min((x + w).ceil() as i32);
    let bottom = bounds.bottom.min((y + h).ceil() as i32);
    if left >= right || top >= bottom {
        return vec![bounds];
    }
    [
        super::TextBounds {
            bottom: top,
            ..bounds
        },
        super::TextBounds {
            top: bottom,
            ..bounds
        },
        super::TextBounds {
            left: bounds.left,
            top,
            right: left,
            bottom,
        },
        super::TextBounds {
            left: right,
            top,
            right: bounds.right,
            bottom,
        },
    ]
    .into_iter()
    .filter(|part| part.left < part.right && part.top < part.bottom)
    .collect()
}

/// Persistent notice geometry, constrained to its owning pane or window content.
/// This overlays the terminal without moving its grid or IME cursor.
pub fn persistent_notice_geometry(
    rect: Rect4,
    cell: (f32, f32),
    scale: f32,
    message_rows: usize,
    action_cells: usize,
    close_cells: usize,
) -> Option<UpdateToastGeometry> {
    let (x, y, w, h) = rect;
    if ![x, y, w, h, cell.0, cell.1, scale]
        .iter()
        .all(|v| v.is_finite())
        || w <= 0.0
        || h <= 0.0
        || cell.0 <= 0.0
        || cell.1 <= 0.0
        || scale <= 0.0
    {
        return None;
    }
    let pad = (6.0 * scale).min(w * 0.05).min(h * 0.05);
    let height = ((message_rows.max(1) as f32 + 1.0) * cell.1 + 4.0 * pad).min(h);
    let button_h = cell.1.min(height * 0.5);
    let controls_y = y + height - pad - button_h;
    let available = (w - 3.0 * pad).max(0.0);
    let close_w = if close_cells == 0 {
        0.0
    } else {
        (close_cells as f32 * cell.0 + 2.0 * pad).min(available * 0.5)
    };
    let action_w = if action_cells == 0 {
        0.0
    } else {
        (action_cells as f32 * cell.0 + 2.0 * pad).min(available - close_w)
    };
    Some(UpdateToastGeometry {
        rect: (x, y, w, height),
        message: (
            x + pad,
            y + pad,
            (w - 2.0 * pad).max(0.0),
            (controls_y - y - 2.0 * pad).max(0.0),
        ),
        details: (x + pad, controls_y, action_w, button_h),
        close: (x + w - pad - close_w, controls_y, close_w, button_h),
        radius: pad,
        unit: scale,
    })
}

/// A persistent notice anchored to the bottom of `rect`. A pane's exit banner
/// sits under the output it reports on rather than over its last lines,
/// which a short session keeps at the top.
pub fn persistent_notice_geometry_at_bottom(
    rect: Rect4,
    cell: (f32, f32),
    scale: f32,
    message_rows: usize,
    action_cells: usize,
    close_cells: usize,
) -> Option<UpdateToastGeometry> {
    let mut geometry =
        persistent_notice_geometry(rect, cell, scale, message_rows, action_cells, close_cells)?;
    let shift = (rect.1 + rect.3 - (geometry.rect.1 + geometry.rect.3)).max(0.0);
    for part in [
        &mut geometry.rect,
        &mut geometry.message,
        &mut geometry.details,
        &mut geometry.close,
    ] {
        part.1 += shift;
    }
    Some(geometry)
}

/// Persistent notices take the same precedence over paste receipts as update toasts.
pub fn notification_geometry_with_notices(
    toast: Option<UpdateToastGeometry>,
    notices: &[UpdateToastOverlay],
    receipt: Option<&MediaPasteReceiptOverlay>,
    completion: Option<&CompletionOverlay>,
    cell: (f32, f32),
    text_cell_width: f32,
    text_line_height: f32,
) -> NotificationGeometry {
    notification_geometry_with_notices_scaled(
        toast,
        notices,
        receipt,
        completion,
        cell,
        text_cell_width,
        text_line_height,
        1.0,
    )
}

/// Physical-pixel notification placement with logical pointer targets scaled once.
#[allow(clippy::too_many_arguments)]
pub fn notification_geometry_with_notices_scaled(
    toast: Option<UpdateToastGeometry>,
    notices: &[UpdateToastOverlay],
    receipt: Option<&MediaPasteReceiptOverlay>,
    completion: Option<&CompletionOverlay>,
    cell: (f32, f32),
    text_cell_width: f32,
    text_line_height: f32,
    scale: f32,
) -> NotificationGeometry {
    let obstruction = notices
        .iter()
        .rev()
        .find(|notice| {
            receipt.is_some_and(|receipt| rects_overlap(notice.geometry.rect, receipt.pane_rect))
        })
        .map(|notice| notice.geometry)
        .or(toast);
    let mut result = notification_geometry_scaled(
        obstruction,
        receipt,
        completion,
        cell,
        text_cell_width,
        text_line_height,
        scale,
    );
    result.toast = toast;
    result
}

#[cfg(test)]
mod hint_chip_tests {
    use super::*;

    /// A label's chip covers it at the chrome text advance: narrowed cells
    /// widen the chip past the label's cells, wider cells keep the cells.
    #[test]
    fn hint_chips_cover_their_label_at_any_cell_width() {
        let hint = HintLabel {
            row: 1,
            col: 2,
            label: "ab".into(),
            dim: false,
        };
        let pane = (0.0, 0.0, 400.0, 200.0);
        let narrowed = hint_label_rect(&hint, pane, (6.4, 16.0), 8.0, (0.0, 0.0));
        assert_eq!(narrowed, (12.8, 16.0, 16.0, 16.0));
        let widened = hint_label_rect(&hint, pane, (12.0, 16.0), 8.0, (0.0, 0.0));
        assert_eq!(widened, (24.0, 16.0, 24.0, 16.0));
    }
}
