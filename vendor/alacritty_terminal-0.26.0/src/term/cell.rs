use std::hash::{Hash, Hasher};
use std::ptr;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use bitflags::bitflags;
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::grid::{self, GridCell, Row};
use crate::index::Column;
use crate::vte::ansi::{Color, Hyperlink as VteHyperlink, NamedColor};

bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    #[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
    pub struct Flags: u32 {
        const INVERSE                   = 0b0000_0000_0000_0001;
        const BOLD                      = 0b0000_0000_0000_0010;
        const ITALIC                    = 0b0000_0000_0000_0100;
        const BOLD_ITALIC               = 0b0000_0000_0000_0110;
        const UNDERLINE                 = 0b0000_0000_0000_1000;
        const WRAPLINE                  = 0b0000_0000_0001_0000;
        const WIDE_CHAR                 = 0b0000_0000_0010_0000;
        const WIDE_CHAR_SPACER          = 0b0000_0000_0100_0000;
        const DIM                       = 0b0000_0000_1000_0000;
        const DIM_BOLD                  = 0b0000_0000_1000_0010;
        const HIDDEN                    = 0b0000_0001_0000_0000;
        const STRIKEOUT                 = 0b0000_0010_0000_0000;
        const LEADING_WIDE_CHAR_SPACER  = 0b0000_0100_0000_0000;
        const DOUBLE_UNDERLINE          = 0b0000_1000_0000_0000;
        const UNDERCURL                 = 0b0001_0000_0000_0000;
        const DOTTED_UNDERLINE          = 0b0010_0000_0000_0000;
        const DASHED_UNDERLINE          = 0b0100_0000_0000_0000;
        const PROTECTED                 = 0b1000_0000_0000_0000;
        const PARTIAL_WRAPLINE          = 1 << 16;
        const DRAWN                     = 1 << 17;
        const BLINK                     = 1 << 18;
        const GRAPHEME                  = 1 << 19;
        const OVERLINE                  = 1 << 20;
        const COMMAND_ECHO              = 1 << 21;
        const COMPLETED_OUTPUT          = 1 << 22;
        const COLD_ECHO                 = 1 << 23;
        const REPLY_WRAP                = 1 << 24;
        const ALL_UNDERLINES            = Self::UNDERLINE.bits() | Self::DOUBLE_UNDERLINE.bits()
                                        | Self::UNDERCURL.bits() | Self::DOTTED_UNDERLINE.bits()
                                        | Self::DASHED_UNDERLINE.bits();
    }
}

/// Counter for hyperlinks without explicit ID.
static HYPERLINK_ID_SUFFIX: AtomicU32 = AtomicU32::new(0);

/// Longest OSC 8 address a link keeps, in bytes.
///
/// Every link in the history keeps its address, and terminal output is
/// untrusted. A longer address is refused, not truncated, because a truncated
/// address opens somewhere else: the link becomes [`Hyperlink::refused`].
/// VTE ignores addresses over 2083 bytes and Ghostty an OSC 8 over 2048.
pub const MAX_HYPERLINK_URI_BYTES: usize = 4096;

/// Longest OSC 8 `id` a link keeps, in bytes. A longer one is ignored, as
/// VTE ignores one over 250 bytes, and the link gets a generated id.
pub const MAX_HYPERLINK_ID_BYTES: usize = 256;

/// The bytes [`HyperlinkBudget`] charges a link besides its address and id:
/// an estimate of its own allocation and of the cell storage that holds it.
pub const HYPERLINK_OVERHEAD_BYTES: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Hyperlink {
    inner: Arc<HyperlinkInner>,
}

impl Hyperlink {
    pub fn new<T: ToString>(id: Option<T>, uri: String) -> Self {
        let inner = Arc::new(HyperlinkInner::new(id, uri));
        Self { inner }
    }

    /// The link a cell keeps when its address was refused, for its length or
    /// for the terminal's [`HyperlinkBudget`].
    ///
    /// The cells stay linked, so their text is not taken for an address of
    /// its own, but the address is empty and opens nothing. OSC 8 cannot
    /// store an empty address otherwise: an empty address ends a link. Every
    /// refused link shares one allocation.
    pub fn refused() -> Self {
        static REFUSED: OnceLock<Hyperlink> = OnceLock::new();
        REFUSED
            .get_or_init(|| Self::new(None::<String>, String::new()))
            .clone()
    }

    /// Whether this is a [`Hyperlink::refused`] link, with nothing to open.
    pub fn is_refused(&self) -> bool {
        self.inner.uri.is_empty()
    }

    pub fn id(&self) -> &str {
        &self.inner.id
    }

    pub fn uri(&self) -> &str {
        &self.inner.uri
    }

    /// The address of the link's shared allocation. Two links are one link,
    /// holding one [`HyperlinkBudget`] charge, exactly when these are equal;
    /// `==` compares only the id and the address.
    pub(crate) fn allocation(&self) -> usize {
        Arc::as_ptr(&self.inner) as usize
    }
}

/// The bytes a terminal's links may hold, and the bytes they hold now.
///
/// [`HyperlinkBudget::admit`] charges each link it stores its address, its id
/// and [`HYPERLINK_OVERHEAD_BYTES`]. The charge is returned when the last cell,
/// cursor template or copy holding the link drops it, so `used` follows the
/// links actually kept, in the history and on both screens.
#[derive(Debug, Default)]
pub struct HyperlinkBudget {
    /// Zero: no limit.
    limit: AtomicUsize,
    used: AtomicUsize,
}

impl HyperlinkBudget {
    /// A budget of `limit` bytes; zero means no limit.
    pub fn new(limit: usize) -> Arc<Self> {
        Arc::new(Self {
            limit: AtomicUsize::new(limit),
            used: AtomicUsize::new(0),
        })
    }

    /// Change the limit. Links already kept stay; new ones are refused until
    /// enough of them are gone.
    pub fn set_limit(&self, limit: usize) {
        self.limit.store(limit, Ordering::Relaxed);
    }

    /// The limit in bytes; zero means no limit.
    pub fn limit(&self) -> usize {
        self.limit.load(Ordering::Relaxed)
    }

    /// The bytes charged to links that still exist.
    pub fn used(&self) -> usize {
        self.used.load(Ordering::Relaxed)
    }

    /// The link to store for an OSC 8 `id` and address.
    ///
    /// An empty address, an address over [`MAX_HYPERLINK_URI_BYTES`], or one
    /// that would take the links past the limit gives [`Hyperlink::refused`].
    /// An id over [`MAX_HYPERLINK_ID_BYTES`] is replaced by a generated one.
    pub fn admit(self: &Arc<Self>, id: Option<String>, uri: String) -> Hyperlink {
        if uri.is_empty() || uri.len() > MAX_HYPERLINK_URI_BYTES {
            return Hyperlink::refused();
        }
        let id = id.filter(|id| id.len() <= MAX_HYPERLINK_ID_BYTES);
        let mut inner = HyperlinkInner::new(id, uri);
        let bytes = inner.id.len() + inner.uri.len() + HYPERLINK_OVERHEAD_BYTES;
        let limit = self.limit();
        let mut used = self.used.load(Ordering::Relaxed);
        loop {
            let Some(next) = used
                .checked_add(bytes)
                .filter(|&next| limit == 0 || next <= limit)
            else {
                return Hyperlink::refused();
            };
            match self
                .used
                .compare_exchange_weak(used, next, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => break,
                Err(now) => used = now,
            }
        }
        inner.charge = HyperlinkCharge(Some((Arc::clone(self), bytes)));
        Hyperlink {
            inner: Arc::new(inner),
        }
    }
}

/// What a link holds of its terminal's [`HyperlinkBudget`], given back when
/// the link is dropped. It takes no part in comparing or hashing links.
#[derive(Debug, Default)]
struct HyperlinkCharge(Option<(Arc<HyperlinkBudget>, usize)>);

impl Drop for HyperlinkCharge {
    fn drop(&mut self) {
        if let Some((budget, bytes)) = self.0.take() {
            budget.used.fetch_sub(bytes, Ordering::Relaxed);
        }
    }
}

impl PartialEq for HyperlinkCharge {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for HyperlinkCharge {}

impl Hash for HyperlinkCharge {
    fn hash<H: Hasher>(&self, _: &mut H) {}
}

impl From<VteHyperlink> for Hyperlink {
    fn from(value: VteHyperlink) -> Self {
        Self::new(value.id, value.uri)
    }
}

impl From<Hyperlink> for VteHyperlink {
    fn from(val: Hyperlink) -> Self {
        VteHyperlink {
            id: Some(val.id().to_owned()),
            uri: val.uri().to_owned(),
        }
    }
}

#[derive(Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
struct HyperlinkInner {
    /// Identifier for the given hyperlink.
    id: String,

    /// Resource identifier of the hyperlink.
    uri: String,

    /// Budget charge, when the link came through [`HyperlinkBudget::admit`].
    #[cfg_attr(feature = "serde", serde(skip))]
    charge: HyperlinkCharge,
}

impl HyperlinkInner {
    pub fn new<T: ToString>(id: Option<T>, uri: String) -> Self {
        let id = match id {
            Some(id) => id.to_string(),
            None => {
                let mut id = HYPERLINK_ID_SUFFIX
                    .fetch_add(1, Ordering::Relaxed)
                    .to_string();
                id.push_str("_alacritty");
                id
            }
        };

        Self {
            id,
            uri,
            charge: HyperlinkCharge::default(),
        }
    }
}

/// Trait for determining if a reset should be performed.
pub trait ResetDiscriminant<T> {
    /// Value based on which equality for the reset will be determined.
    fn discriminant(&self) -> T;
}

impl<T: Copy> ResetDiscriminant<T> for T {
    fn discriminant(&self) -> T {
        *self
    }
}

impl ResetDiscriminant<Color> for Cell {
    fn discriminant(&self) -> Color {
        self.bg
    }
}

/// Maximum trailing scalars retained for a single cell.
///
/// Legacy input attaches combining marks; mode 2027 also attaches spacing
/// scalars in the same extended grapheme. Both retain this storage bound while
/// the grapheme boundary algorithm keeps its own finite streaming context.
pub const MAX_ZEROWIDTH_PER_CELL: usize = 30;

/// Dynamically allocated cell content.
///
/// This storage is reserved for cell attributes which are rarely set. This allows reducing the
/// allocation required ahead of time for every cell, with some additional overhead when the extra
/// storage is actually required.
#[derive(Default, Debug, Clone, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct CellExtra {
    zerowidth: Vec<char>,
    underline_color: Option<Color>,
    hyperlink: Option<Hyperlink>,
}

impl CellExtra {
    /// Retained heap bytes held by an `Arc<CellExtra>` (control counts,
    /// struct, and any combining-mark buffer; hyperlink payloads are owned
    /// and budgeted separately).
    pub(crate) fn arc_heap_bytes(&self) -> usize {
        2 * std::mem::size_of::<usize>()
            + std::mem::size_of::<Self>()
            + self.zerowidth.capacity() * std::mem::size_of::<char>()
    }
}

/// Content and attributes of a single cell in the terminal grid.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Cell {
    pub c: char,
    pub fg: Color,
    pub bg: Color,
    pub flags: Flags,
    pub extra: Option<Arc<CellExtra>>,
}

impl Default for Cell {
    #[inline]
    fn default() -> Cell {
        Cell {
            c: ' ',
            bg: Color::Named(NamedColor::Background),
            fg: Color::Named(NamedColor::Foreground),
            flags: Flags::empty(),
            extra: None,
        }
    }
}

impl Cell {
    /// Character used by word and bracket navigation without reordering text.
    pub fn semantic_char(&self) -> char {
        if !self.flags.contains(Flags::GRAPHEME) {
            return self.c;
        }
        std::iter::once(self.c)
            .chain(self.zerowidth().unwrap_or_default().iter().copied())
            .find(|&c| super::grapheme::is_base(c))
            .unwrap_or(self.c)
    }

    /// Zerowidth characters stored in this cell.
    #[inline]
    pub fn zerowidth(&self) -> Option<&[char]> {
        self.extra.as_ref().map(|extra| extra.zerowidth.as_slice())
    }

    pub(crate) fn has_text(&self) -> bool {
        self.c != ' ' || self.zerowidth().is_some_and(|marks| !marks.is_empty())
    }

    // An echoed command is input, so it does not count.
    pub(crate) fn has_output(&self) -> bool {
        self.has_text() && !self.flags.contains(Flags::COMMAND_ECHO)
    }

    // A tab only moves the cursor, so a wrap over one starts no reply.
    pub(crate) fn has_glyph(&self) -> bool {
        !self.matches_text(' ', &[])
    }

    pub(crate) fn is_output_blank(&self) -> bool {
        self.matches_output(' ', &[], Flags::empty())
    }

    pub(crate) fn is_completed_blank(&self) -> bool {
        self.flags.contains(Flags::COMPLETED_OUTPUT) && self.is_output_blank()
    }

    pub(crate) fn matches_text(&self, c: char, marks: &[char]) -> bool {
        (self.c == c || marks.is_empty() && matches!((self.c, c), ('\t', ' ') | (' ', '\t')))
            && self.zerowidth().unwrap_or_default() == marks
    }

    pub(crate) fn matches_output(&self, c: char, marks: &[char], flags: Flags) -> bool {
        self.matches_text(c, marks)
            && !(self.flags ^ flags).intersects(
                Flags::WRAPLINE
                    | Flags::WIDE_CHAR
                    | Flags::WIDE_CHAR_SPACER
                    | Flags::LEADING_WIDE_CHAR_SPACER
                    | Flags::COMMAND_ECHO,
            )
    }

    /// Write a new zerowidth character to this cell.
    ///
    /// Combining marks beyond [`MAX_ZEROWIDTH_PER_CELL`] are dropped. Without a
    /// cap a single cell grows with the whole input: a program that prints one
    /// base glyph and then millions of combining marks, never advancing the
    /// cursor, expands one `Vec<char>` without bound. That storage is invisible
    /// to the per-pane `scrollback-bytes` budget, which estimates from
    /// `size_of::<Cell>()`, so the documented ceiling is bypassed entirely and
    /// every consumer that walks or clones the cell — rendering, selection,
    /// screen scraping, placeholder extraction — pays for it repeatedly.
    #[inline]
    pub fn push_zerowidth(&mut self, character: char) {
        let extra = self.extra.get_or_insert(Default::default());
        let extra = Arc::make_mut(extra);
        if extra.zerowidth.len() >= MAX_ZEROWIDTH_PER_CELL {
            return;
        }
        extra.zerowidth.push(character);
    }

    pub(crate) fn replace_zerowidth_tail(&mut self, tail: &[char]) {
        if let Some(extra) = self.extra.as_mut()
            && extra.zerowidth.len() >= tail.len()
        {
            let marks = &mut Arc::make_mut(extra).zerowidth;
            let start = marks.len() - tail.len();
            marks[start..].copy_from_slice(tail);
        }
    }

    /// Remove all wide char data from a cell.
    #[inline(never)]
    pub fn clear_wide(&mut self) {
        self.flags.remove(
            Flags::WIDE_CHAR | Flags::PROTECTED | Flags::GRAPHEME | Flags::COMPLETED_OUTPUT,
        );
        if let Some(extra) = self.extra.as_mut() {
            Arc::make_mut(extra).zerowidth = Vec::new();
        }
        self.c = ' ';
    }

    /// Set underline color on the cell.
    pub fn set_underline_color(&mut self, color: Option<Color>) {
        // If we reset color and we don't have zerowidth we should drop extra storage.
        if color.is_none()
            && self
                .extra
                .as_ref()
                .is_none_or(|extra| extra.zerowidth.is_empty() && extra.hyperlink.is_none())
        {
            self.extra = None;
        } else {
            let extra = self.extra.get_or_insert(Default::default());
            Arc::make_mut(extra).underline_color = color;
        }
    }

    /// Underline color stored in this cell.
    #[inline]
    pub fn underline_color(&self) -> Option<Color> {
        self.extra.as_ref()?.underline_color
    }

    /// Set hyperlink.
    pub fn set_hyperlink(&mut self, hyperlink: Option<Hyperlink>) {
        let should_drop = hyperlink.is_none()
            && self
                .extra
                .as_ref()
                .is_none_or(|extra| extra.zerowidth.is_empty() && extra.underline_color.is_none());

        if should_drop {
            self.extra = None;
        } else {
            let extra = self.extra.get_or_insert(Default::default());
            Arc::make_mut(extra).hyperlink = hyperlink;
        }
    }

    /// Hyperlink stored in this cell.
    #[inline]
    pub fn hyperlink(&self) -> Option<Hyperlink> {
        self.extra.as_ref()?.hyperlink.clone()
    }

    /// [`Hyperlink::allocation`] of this cell's link, without cloning it.
    #[inline]
    pub(crate) fn link_allocation(&self) -> Option<usize> {
        self.extra
            .as_ref()?
            .hyperlink
            .as_ref()
            .map(Hyperlink::allocation)
    }
}

impl GridCell for Cell {
    const COLD: bool = true;

    #[inline]
    fn cold_row_ref(row: &Row<Cell>) -> Option<&Row<Self>> {
        Some(row)
    }

    #[inline]
    fn from_cold_row(row: Row<Cell>) -> Option<Row<Self>> {
        Some(row)
    }

    #[inline]
    fn cold_cells(cells: &[Self]) -> Option<&[Cell]> {
        Some(cells)
    }

    #[inline]
    fn from_cold_cells(cells: Vec<Cell>) -> Option<Vec<Self>> {
        Some(cells)
    }

    /// Moves the run with one copy and refills it from one default cell,
    /// rather than taking each cell and building each default.
    fn take_cells(cells: &mut [Self], into: &mut Vec<Self>) {
        let len = cells.len();
        if len == 0 {
            return;
        }
        into.reserve(len);
        let blank = Cell::default();
        // The argument below holds while `extra` is the only field that owns
        // heap storage. Naming every field here stops the build when a field
        // is added, so that it is checked again.
        let Cell {
            c: _,
            fg: _,
            bg: _,
            flags: _,
            extra: _,
        } = &blank;
        let source = cells.as_mut_ptr();
        // SAFETY: `into` has room for `len` more cells. Each cell is copied
        // into it bitwise, and its place in `cells` is then overwritten
        // without being dropped, so every cell keeps one owner; nothing in
        // between can panic. A default cell's `extra` is `None`, so copies of
        // its bytes are valid default cells that share nothing. The copies
        // within `cells` never overlap.
        unsafe {
            ptr::copy_nonoverlapping(source, into.as_mut_ptr().add(into.len()), len);
            into.set_len(into.len() + len);
            ptr::write(source, blank);
            let mut done = 1;
            while done < len {
                let count = done.min(len - done);
                ptr::copy_nonoverlapping(source, source.add(done), count);
                done += count;
            }
        }
    }

    /// Cells without extra storage own nothing, so a row of them is emptied
    /// without running each drop.
    fn clear_cells(cells: &mut Vec<Self>) {
        // Naming every field stops the build when a field is added, so that
        // the argument below, which holds while `extra` is the only field
        // that owns heap storage, is checked again.
        let owns = |owns: bool,
                    Cell {
                        c: _,
                        fg: _,
                        bg: _,
                        flags: _,
                        extra,
                    }: &Cell| owns | extra.is_some();
        if cells.iter().fold(false, owns) {
            cells.clear();
        } else {
            // SAFETY: shortening a vector exposes no uninitialized cell, and
            // the cells left undropped own no heap storage.
            unsafe { cells.set_len(0) };
        }
    }

    #[inline]
    fn is_empty(&self) -> bool {
        (self.c == ' ' || self.c == '\t')
            && self.bg == Color::Named(NamedColor::Background)
            && self.fg == Color::Named(NamedColor::Foreground)
            && !self.flags.intersects(
                Flags::INVERSE
                    | Flags::ALL_UNDERLINES
                    | Flags::STRIKEOUT
                    | Flags::OVERLINE
                    | Flags::WRAPLINE
                    | Flags::WIDE_CHAR_SPACER
                    | Flags::LEADING_WIDE_CHAR_SPACER
                    | Flags::PROTECTED,
            )
            && self.extra.as_ref().map(|extra| extra.zerowidth.is_empty()) != Some(false)
    }

    fn is_output_padding(&self) -> bool {
        self.c == ' ' && !self.flags.contains(Flags::DRAWN) && self.is_empty()
    }

    #[inline]
    fn flags(&self) -> &Flags {
        &self.flags
    }

    #[inline]
    fn flags_mut(&mut self) -> &mut Flags {
        &mut self.flags
    }

    #[inline]
    fn reset(&mut self, template: &Self) {
        *self = Cell {
            bg: template.bg,
            ..Cell::default()
        };
    }

    #[inline]
    fn clear_wide_char(&mut self) {
        self.clear_wide();
    }
}

impl From<Color> for Cell {
    #[inline]
    fn from(color: Color) -> Self {
        Self {
            bg: color,
            ..Cell::default()
        }
    }
}

impl From<char> for Cell {
    #[inline]
    fn from(c: char) -> Self {
        Self {
            c,
            ..Cell::default()
        }
    }
}

/// Get the length of occupied cells in a line.
pub trait LineLength {
    /// Calculate the occupied line length.
    fn line_length(&self) -> Column;
}

#[cfg(test)]
thread_local! {
    pub(crate) static SCANNED_CELLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(crate) fn count_scanned(_cells: usize) {
    #[cfg(test)]
    SCANNED_CELLS.set(SCANNED_CELLS.get() + _cells);
}

impl grid::Row<Cell> {
    /// Columns the output reader follows, including both cells of a wide
    /// character but excluding the padding before a wide character wraps.
    pub fn output_length(&self) -> Column {
        self.output_end(self.line_length())
    }

    pub(crate) fn output_end(&self, length: Column) -> Column {
        if length < self.len() && self[length].flags.contains(Flags::WIDE_CHAR_SPACER) {
            length + 1
        } else if length > 0
            && self[length - 1]
                .flags
                .contains(Flags::LEADING_WIDE_CHAR_SPACER)
        {
            length - 1
        } else {
            length
        }
    }

    // Read the stored cells rather than slice the row: a history row may be compact.
    pub(crate) fn matching(
        &self,
        kind: fn(&Cell) -> bool,
    ) -> impl ExactSizeIterator<Item = bool> + DoubleEndedIterator {
        self.stored().iter().map(move |cell| {
            count_scanned(1);
            kind(cell)
        })
    }
}

impl LineLength for grid::Row<Cell> {
    fn line_length(&self) -> Column {
        if self[Column(self.len() - 1)].flags.contains(Flags::WRAPLINE) {
            return Column(self.len());
        }

        self.matching(Cell::has_text)
            .rposition(|text| text)
            .map_or(Column(0), |index| Column(index + 1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::mem;

    use crate::grid::Row;
    use crate::index::Column;

    #[test]
    fn cell_size_is_below_cap() {
        // Expected cell size on 64-bit architectures.
        const EXPECTED_CELL_SIZE: usize = 24;

        // Ensure that cell size isn't growing by accident.
        assert!(mem::size_of::<Cell>() <= EXPECTED_CELL_SIZE);
    }

    /// One cell must not grow with the whole input. A program that prints a
    /// base glyph and then never advances the cursor can push combining marks
    /// forever; that storage is invisible to the per-pane `scrollback-bytes`
    /// budget, which estimates from `size_of::<Cell>()`.
    #[test]
    fn zerowidth_storage_is_capped_per_cell() {
        let mut cell = Cell {
            c: 'a',
            ..Cell::default()
        };
        for _ in 0..10_000 {
            cell.push_zerowidth('\u{0301}');
        }

        let stored = cell.zerowidth().expect("combining marks are retained");
        assert_eq!(
            stored.len(),
            super::MAX_ZEROWIDTH_PER_CELL,
            "combining marks past the Stream-Safe limit must be dropped, \
             not accumulated"
        );
        assert!(stored.iter().all(|c| *c == '\u{0301}'));
        assert_eq!(cell.c, 'a', "the base character must be untouched");
    }

    /// Ordinary text must be entirely unaffected: real graphemes sit far below
    /// the cap, and dropping any of them would corrupt legitimate output.
    #[test]
    fn realistic_combining_sequences_are_untouched() {
        let mut cell = Cell {
            c: 'e',
            ..Cell::default()
        };
        // Acute + diaeresis + a couple more marks: deep for real text, trivial
        // against the cap.
        for mark in ['\u{0301}', '\u{0308}', '\u{0327}', '\u{030A}'] {
            cell.push_zerowidth(mark);
        }
        assert_eq!(
            cell.zerowidth().expect("marks retained"),
            &['\u{0301}', '\u{0308}', '\u{0327}', '\u{030A}'],
            "sequences within the limit must be preserved exactly"
        );
    }

    #[test]
    fn line_length_works() {
        let mut row = Row::<Cell>::new(10);
        row[Column(5)].c = 'a';

        assert_eq!(row.line_length(), Column(6));
    }

    #[test]
    fn line_length_works_with_wrapline() {
        let mut row = Row::<Cell>::new(10);
        row[Column(9)].flags.insert(super::Flags::WRAPLINE);

        assert_eq!(row.line_length(), Column(10));
    }
}
