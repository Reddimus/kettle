//! The row readers as they were before they read rows through the grid's
//! row visitors (`Grid::with_row`, `Grid::visit_rows`, `Grid::row_ends`),
//! with the vi motion bounds fixes applied to keep the direct-read oracle
//! for `term/reader_tests.rs`.

use std::cmp::{self, max, min};
use std::error::Error;
use std::mem;
use std::ops::Range;

use log::{debug, warn};
use regex_automata::{Anchored, Input};

use super::{BRACKET_PAIRS, LazyDfa, Match};
use crate::event::EventListener;
use crate::grid::{BidirectionalIterator, Dimensions, GridCell, GridIterator, Indexed};
use crate::index::{Boundary, Column, Direction, Line, Point, Side};
use crate::selection::{Selection, SelectionRange, SelectionType};
use crate::term::Term;
use crate::term::cell::{Cell, Flags, LineLength};
use crate::term::search::RegexSearch;
use crate::vi_mode::{ViModeCursor, ViMotion};

impl<T> Term<T> {
    pub(crate) fn legacy_bracket_search(&self, point: Point) -> Option<Point> {
        self.legacy_bracket_search_within(point, usize::MAX)
    }

    pub(crate) fn legacy_semantic_search_left(&self, point: Point) -> Point {
        self.legacy_semantic_search_left_within(point, usize::MAX)
    }

    pub(crate) fn legacy_semantic_search_right(&self, point: Point) -> Point {
        self.legacy_semantic_search_right_within(point, usize::MAX)
    }

    pub(crate) fn legacy_selection_to_string_mode(
        &self,
        trim_padding: Option<bool>,
    ) -> Option<String> {
        let selection_range = self.selection.as_ref().and_then(|s| s.to_range(self))?;
        let SelectionRange { start, end, .. } = selection_range;

        let mut res = String::new();

        match self.selection.as_ref() {
            Some(Selection {
                ty: SelectionType::Block,
                ..
            }) => {
                for line in (start.line.0..end.line.0).map(Line::from) {
                    let text = self.legacy_line_to_string_mode(
                        line,
                        start.column..end.column,
                        start.column.0 != 0,
                        trim_padding,
                    );
                    res += if trim_padding.is_none() {
                        text.trim_end()
                    } else {
                        text.trim_end_matches('\n')
                    };
                    res += "\n";
                }

                let text = self.legacy_line_to_string_mode(
                    end.line,
                    start.column..end.column,
                    true,
                    trim_padding,
                );
                res += if trim_padding.is_none() {
                    text.trim_end()
                } else {
                    text.trim_end_matches('\n')
                };
            }
            Some(Selection {
                ty: SelectionType::Lines,
                ..
            }) => {
                res = self.legacy_bounds_to_string_mode(start, end, trim_padding) + "\n";
            }
            _ => {
                res = self.legacy_bounds_to_string_mode(start, end, trim_padding);
            }
        }

        Some(res)
    }

    pub(crate) fn legacy_bounds_to_string_mode(
        &self,
        start: Point,
        end: Point,
        trim_padding: Option<bool>,
    ) -> String {
        let mut res = String::new();

        for line in (start.line.0..=end.line.0).map(Line::from) {
            let start_col = if line == start.line {
                start.column
            } else {
                Column(0)
            };
            let end_col = if line == end.line {
                end.column
            } else {
                self.last_column()
            };

            res += &self.legacy_line_to_string_mode(
                line,
                start_col..end_col,
                line == end.line,
                trim_padding,
            );
        }

        res.strip_suffix('\n').map(str::to_owned).unwrap_or(res)
    }

    /// Convert a single line in the grid to a String.
    fn legacy_line_to_string_mode(
        &self,
        line: Line,
        mut cols: Range<Column>,
        include_wrapped_wide: bool,
        trim_padding: Option<bool>,
    ) -> String {
        let mut text = String::new();

        let grid_line = &self.grid[line];
        let occupied = match trim_padding {
            None => grid_line.line_length(),
            Some(false) => Column(self.columns()),
            Some(true) => {
                let printed = grid_line
                    .into_iter()
                    .rposition(|cell| cell.flags.contains(Flags::DRAWN))
                    .map_or(Column(0), |column| Column(column + 1));
                cmp::max(grid_line.line_length(), printed)
            }
        };
        let line_length = cmp::min(occupied, cols.end + 1);

        // Include wide char when trailing spacer is selected.
        if grid_line[cols.start]
            .flags
            .contains(Flags::WIDE_CHAR_SPACER)
        {
            cols.start -= 1;
        }

        let mut tab_mode = false;
        for column in (cols.start.0..line_length.0).map(Column::from) {
            let cell = &grid_line[column];

            // Skip over cells until next tab-stop once a tab was found.
            if tab_mode {
                if self.tabs[column] || cell.c != ' ' {
                    tab_mode = false;
                } else {
                    continue;
                }
            }

            if cell.c == '\t' {
                tab_mode = true;
            }

            if !cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                // Push cells primary character.
                text.push(cell.c);

                // Push zero-width characters.
                for c in cell.zerowidth().into_iter().flatten() {
                    text.push(*c);
                }
            }
        }

        if cols.end >= self.columns() - 1
            && (line_length.0 == 0
                || !self.grid[line][line_length - 1]
                    .flags
                    .contains(Flags::WRAPLINE))
        {
            text.push('\n');
        }

        // If wide char is not part of the selection, but leading spacer is, include it.
        if line_length == self.columns()
            && line_length.0 >= 2
            && grid_line[line_length - 1]
                .flags
                .contains(Flags::LEADING_WIDE_CHAR_SPACER)
            && include_wrapped_wide
            && line < self.bottommost_line()
        {
            let cell = &self.grid[line + 1i32][Column(0)];
            text.push(cell.c);
            for c in cell.zerowidth().into_iter().flatten() {
                text.push(*c);
            }
        }

        text
    }

    /// Jump to the end of a wide cell.
    pub(crate) fn legacy_expand_wide(&self, mut point: Point, direction: Direction) -> Point {
        let flags = self.grid[point.line][point.column].flags;

        match direction {
            Direction::Right if flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) => {
                point.column = Column(1);
                point.line += 1;
            }
            Direction::Right if flags.contains(Flags::WIDE_CHAR) => {
                point.column = cmp::min(point.column + 1, self.last_column());
            }
            Direction::Left if flags.intersects(Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER) => {
                if flags.contains(Flags::WIDE_CHAR_SPACER) {
                    point.column -= 1;
                }

                let prev = point.sub(self, Boundary::Grid, 1);
                if self.grid[prev]
                    .flags
                    .contains(Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    point = prev;
                }
            }
            _ => (),
        }

        point
    }

    /// Get next search match in the specified direction.
    pub(crate) fn legacy_search_next(
        &self,
        regex: &mut RegexSearch,
        mut origin: Point,
        direction: Direction,
        side: Side,
        mut max_lines: Option<usize>,
    ) -> Option<Match> {
        origin = self.legacy_expand_wide(origin, direction);

        max_lines = max_lines.filter(|max_lines| max_lines + 1 < self.total_lines());

        match direction {
            Direction::Right => self.legacy_next_match_right(regex, origin, side, max_lines),
            Direction::Left => self.legacy_next_match_left(regex, origin, side, max_lines),
        }
    }

    /// Find the next match to the right of the origin.
    fn legacy_next_match_right(
        &self,
        regex: &mut RegexSearch,
        origin: Point,
        side: Side,
        max_lines: Option<usize>,
    ) -> Option<Match> {
        let start = self.legacy_line_search_left(origin);
        let mut end = start;

        // Limit maximum number of lines searched.
        end = match max_lines {
            Some(max_lines) => {
                let line = (start.line + max_lines).grid_clamp(self, Boundary::None);
                Point::new(line, self.last_column())
            }
            _ => end.sub(self, Boundary::None, 1),
        };

        let mut regex_iter =
            LegacyRegexIter::new(start, end, Direction::Right, self, regex).peekable();

        // Check if there's any match at all.
        let first_match = regex_iter.peek()?.clone();

        let regex_match = regex_iter
            .find(|regex_match| {
                let match_point = Self::legacy_match_side(regex_match, side);

                // If the match's point is beyond the origin, we're done.
                match_point.line < start.line
                    || match_point.line > origin.line
                    || (match_point.line == origin.line && match_point.column >= origin.column)
            })
            .unwrap_or(first_match);

        Some(regex_match)
    }

    /// Find the next match to the left of the origin.
    fn legacy_next_match_left(
        &self,
        regex: &mut RegexSearch,
        origin: Point,
        side: Side,
        max_lines: Option<usize>,
    ) -> Option<Match> {
        let start = self.legacy_line_search_right(origin);
        let mut end = start;

        // Limit maximum number of lines searched.
        end = match max_lines {
            Some(max_lines) => {
                let line = (start.line - max_lines).grid_clamp(self, Boundary::None);
                Point::new(line, Column(0))
            }
            _ => end.add(self, Boundary::None, 1),
        };

        let mut regex_iter =
            LegacyRegexIter::new(start, end, Direction::Left, self, regex).peekable();

        // Check if there's any match at all.
        let first_match = regex_iter.peek()?.clone();

        let regex_match = regex_iter
            .find(|regex_match| {
                let match_point = Self::legacy_match_side(regex_match, side);

                // If the match's point is beyond the origin, we're done.
                match_point.line > start.line
                    || match_point.line < origin.line
                    || (match_point.line == origin.line && match_point.column <= origin.column)
            })
            .unwrap_or(first_match);

        Some(regex_match)
    }

    /// Get the side of a match.
    fn legacy_match_side(regex_match: &Match, side: Side) -> Point {
        match side {
            Side::Right => *regex_match.end(),
            Side::Left => *regex_match.start(),
        }
    }

    /// Find the next regex match to the left of the origin point.
    ///
    /// The origin is always included in the regex.
    pub(crate) fn legacy_regex_search_left(
        &self,
        regex: &mut RegexSearch,
        start: Point,
        end: Point,
    ) -> Option<Match> {
        // Find start and end of match.
        let match_start = self.legacy_regex_search(start, end, &mut regex.left_fdfa)?;
        let match_end = self.legacy_regex_search(match_start, start, &mut regex.left_rdfa)?;

        Some(match_start..=match_end)
    }

    /// Find the next regex match to the right of the origin point.
    ///
    /// The origin is always included in the regex.
    pub(crate) fn legacy_regex_search_right(
        &self,
        regex: &mut RegexSearch,
        start: Point,
        end: Point,
    ) -> Option<Match> {
        // Find start and end of match.
        let match_end = self.legacy_regex_search(start, end, &mut regex.right_fdfa)?;
        let match_start = self.legacy_regex_search(match_end, start, &mut regex.right_rdfa)?;

        Some(match_start..=match_end)
    }

    /// Find the next regex match.
    ///
    /// This will always return the side of the first match which is farthest from the start point.
    fn legacy_regex_search(&self, start: Point, end: Point, regex: &mut LazyDfa) -> Option<Point> {
        match self.legacy_regex_search_internal(start, end, regex) {
            Ok(regex_match) => regex_match,
            Err(err) => {
                warn!("Regex exceeded complexity limit");
                debug!("    {err}");
                None
            }
        }
    }

    /// Find the next regex match.
    ///
    /// To automatically log regex complexity errors, use [`Self::regex_search`] instead.
    fn legacy_regex_search_internal(
        &self,
        start: Point,
        end: Point,
        regex: &mut LazyDfa,
    ) -> Result<Option<Point>, Box<dyn Error>> {
        let topmost_line = self.topmost_line();
        let screen_lines = self.screen_lines() as i32;
        let last_column = self.last_column();

        // Advance the iterator.
        let next = match regex.direction {
            Direction::Right => GridIterator::next,
            Direction::Left => GridIterator::prev,
        };

        // Get start state for the DFA.
        let regex_anchored = if regex.match_all {
            Anchored::Yes
        } else {
            Anchored::No
        };
        let input = Input::new(&[]).anchored(regex_anchored);
        let mut state = regex
            .dfa
            .start_state_forward(&mut regex.cache, &input)
            .unwrap();

        let mut iter = self.grid.iter_from(start);
        let mut regex_match = None;
        let mut done = false;

        let mut cell = iter.cell();
        self.legacy_skip_fullwidth(&mut iter, &mut cell, regex.direction);
        let mut c = cell.c;
        let mut last_wrapped = iter.cell().flags.contains(Flags::WRAPLINE);

        let mut point = iter.point();
        let mut last_point = point;
        let mut consumed_bytes = 0;

        // Reset the regex state to restart the search.
        macro_rules! reset_state {
            () => {{
                state = regex.dfa.start_state_forward(&mut regex.cache, &input)?;
                consumed_bytes = 0;
                regex_match = None;
            }};
        }

        'outer: loop {
            // Convert char to array of bytes.
            let mut buf = [0; 4];
            let utf8_len = c.encode_utf8(&mut buf).len();

            // Pass char to DFA as individual bytes.
            for i in 0..utf8_len {
                // Inverse byte order when going left.
                let byte = match regex.direction {
                    Direction::Right => buf[i],
                    Direction::Left => buf[utf8_len - i - 1],
                };

                state = regex.dfa.next_state(&mut regex.cache, state, byte)?;
                consumed_bytes += 1;

                if i == 0 && state.is_match() {
                    // Matches require one additional BYTE of lookahead, so we check the match state
                    // for the first byte of every new character to determine if the last character
                    // was a match.
                    regex_match = Some(last_point);
                } else if state.is_dead() {
                    if consumed_bytes == 2 {
                        // Reset search if we found an empty match.
                        //
                        // With an unanchored search, a dead state only occurs after the end of a
                        // match has been found. While we want to abort after the first match has
                        // ended, we don't want empty matches since we cannot highlight them.
                        //
                        // So once we encounter an empty match, we reset our parser state and clear
                        // the match, effectively starting a new search one character farther than
                        // before.
                        //
                        // An empty match requires consuming `2` bytes, since the first byte will
                        // report the match for the empty string, while the second byte then
                        // reports the dead state indicating the first character isn't part of the
                        // match.
                        reset_state!();

                        // Retry this character if first byte caused failure.
                        //
                        // After finding an empty match, we want to advance the search start by one
                        // character. So if the first character has multiple bytes and the dead
                        // state isn't reached at `i == 0`, then we continue with the rest of the
                        // loop to advance the parser by one character.
                        if i == 0 {
                            continue 'outer;
                        }
                    } else {
                        // Abort on dead state.
                        break 'outer;
                    }
                }
            }

            // Stop once we've reached the target point.
            if point == end || done {
                // When reaching the end-of-input, we need to notify the parser that no look-ahead
                // is possible and check for state changes.
                state = regex.dfa.next_eoi_state(&mut regex.cache, state)?;
                if state.is_match() {
                    regex_match = Some(point);
                } else if state.is_dead() && consumed_bytes == 1 {
                    // Ignore empty matches.
                    regex_match = None;
                }

                break;
            }

            // Advance grid cell iterator.
            let mut cell = match next(&mut iter) {
                Some(Indexed { cell, .. }) => cell,
                None => {
                    // Wrap around to other end of the scrollback buffer.
                    let line = topmost_line - point.line + screen_lines - 1;
                    let start = Point::new(line, last_column - point.column);
                    iter = self.grid.iter_from(start);
                    iter.cell()
                }
            };

            // Check for completion before potentially skipping over fullwidth characters.
            done = iter.point() == end;

            self.legacy_skip_fullwidth(&mut iter, &mut cell, regex.direction);

            c = cell.c;
            let wrapped = iter.cell().flags.contains(Flags::WRAPLINE);

            last_point = mem::replace(&mut point, iter.point());

            // Handle linebreaks.
            if (last_point.column == last_column && point.column == Column(0) && !last_wrapped)
                || (last_point.column == Column(0) && point.column == last_column && !wrapped)
            {
                // When reaching the end-of-input, we need to notify the parser that no
                // look-ahead is possible and check if the current state is still a match.
                state = regex.dfa.next_eoi_state(&mut regex.cache, state)?;
                if state.is_match() {
                    regex_match = Some(last_point);
                }

                match regex_match {
                    // Stop if we found a non-empty match before the linebreak.
                    Some(_) if (!state.is_dead() || consumed_bytes > 1) && consumed_bytes != 0 => {
                        break;
                    }
                    _ => reset_state!(),
                }
            }

            last_wrapped = wrapped;
        }

        Ok(regex_match)
    }

    /// Advance a grid iterator over fullwidth characters.
    fn legacy_skip_fullwidth<'a>(
        &self,
        iter: &'a mut GridIterator<'_, Cell>,
        cell: &mut &'a Cell,
        direction: Direction,
    ) {
        match direction {
            // In the alternate screen buffer there might not be a wide char spacer after a wide
            // char, so we only advance the iterator when the wide char is not in the last column.
            Direction::Right
                if cell.flags.contains(Flags::WIDE_CHAR)
                    && iter.point().column < self.last_column() =>
            {
                iter.next();
            }
            Direction::Right if cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) => {
                if let Some(Indexed { cell: new_cell, .. }) = iter.next() {
                    *cell = new_cell;
                }
                iter.next();
            }
            Direction::Left if cell.flags.contains(Flags::WIDE_CHAR_SPACER) => {
                if let Some(Indexed { cell: new_cell, .. }) = iter.prev() {
                    *cell = new_cell;
                }

                let prev = iter.point().sub(self, Boundary::Grid, 1);
                if self.grid[prev]
                    .flags
                    .contains(Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    iter.prev();
                }
            }
            _ => (),
        }
    }

    /// [`Term::bracket_search`], giving up after inspecting `max_cells` cells.
    pub(crate) fn legacy_bracket_search_within(
        &self,
        point: Point,
        mut max_cells: usize,
    ) -> Option<Point> {
        let start_char = self.grid[point].semantic_char();

        // Find the matching bracket we're looking for
        let (forward, end_char) = BRACKET_PAIRS.iter().find_map(|(open, close)| {
            if open == &start_char {
                Some((true, *close))
            } else if close == &start_char {
                Some((false, *open))
            } else {
                None
            }
        })?;

        let mut iter = self.grid.iter_from(point);

        // For every character match that equals the starting bracket, we
        // ignore one bracket of the opposite type.
        let mut skip_pairs = 0;

        loop {
            if max_cells == 0 {
                return None;
            }
            max_cells -= 1;

            // Check the next cell
            let cell = if forward { iter.next() } else { iter.prev() };

            // Break if there are no more cells
            let cell = match cell {
                Some(cell) => cell,
                None => break,
            };

            // Check if the bracket matches
            if cell.semantic_char() == end_char && skip_pairs == 0 {
                return Some(cell.point);
            } else if cell.semantic_char() == start_char {
                skip_pairs += 1;
            } else if cell.semantic_char() == end_char {
                skip_pairs -= 1;
            }
        }

        None
    }

    /// [`Term::semantic_search_left`], stopping after `max_cells` cells.
    #[must_use]
    pub(crate) fn legacy_semantic_search_left_within(
        &self,
        point: Point,
        max_cells: usize,
    ) -> Point {
        match self.legacy_inline_search_left_within(point, self.semantic_escape_chars(), max_cells)
        {
            // If we found a match, reverse for at least one cell, skipping over wide cell spacers.
            Ok(point) => {
                let wide_spacer = Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
                self.grid
                    .iter_from(point)
                    .find(|cell| !cell.flags.intersects(wide_spacer))
                    .map_or(point, |cell| cell.point)
            }
            Err(point) => point,
        }
    }

    /// [`Term::semantic_search_right`], stopping after `max_cells` cells.
    #[must_use]
    pub(crate) fn legacy_semantic_search_right_within(
        &self,
        point: Point,
        max_cells: usize,
    ) -> Point {
        match self.legacy_inline_search_right_within(point, self.semantic_escape_chars(), max_cells)
        {
            Ok(point) => self
                .grid
                .iter_from(point)
                .prev()
                .map_or(point, |cell| cell.point),
            Err(point) => point,
        }
    }

    /// [`Term::inline_search_left`], stopping after `max_cells` cells.
    pub(crate) fn legacy_inline_search_left_within(
        &self,
        mut point: Point,
        needles: &str,
        mut max_cells: usize,
    ) -> Result<Point, Point> {
        // Limit the starting point to the last line in the history
        point.line = max(point.line, self.topmost_line());

        let mut iter = self.grid.iter_from(point);
        let last_column = self.columns() - 1;

        let wide_spacer = Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
        while let Some(cell) = iter.prev() {
            if cell.point.column == last_column && !cell.flags.contains(Flags::WRAPLINE) {
                break;
            }
            if max_cells == 0 {
                break;
            }
            max_cells -= 1;

            point = cell.point;

            if !cell.flags.intersects(wide_spacer) && needles.contains(cell.semantic_char()) {
                return Ok(point);
            }
        }

        Err(point)
    }

    /// [`Term::inline_search_right`], stopping after `max_cells` cells.
    pub(crate) fn legacy_inline_search_right_within(
        &self,
        mut point: Point,
        needles: &str,
        mut max_cells: usize,
    ) -> Result<Point, Point> {
        // Limit the starting point to the last line in the history
        point.line = max(point.line, self.topmost_line());

        let wide_spacer = Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
        let last_column = self.columns() - 1;

        // Immediately stop if start point in on line break.
        if point.column == last_column && !self.grid[point].flags.contains(Flags::WRAPLINE) {
            return Err(point);
        }

        for cell in self.grid.iter_from(point) {
            point = cell.point;

            if !cell.flags.intersects(wide_spacer) && needles.contains(cell.semantic_char()) {
                return Ok(point);
            }

            if point.column == last_column && !cell.flags.contains(Flags::WRAPLINE) {
                break;
            }
            if max_cells <= 1 {
                break;
            }
            max_cells -= 1;
        }

        Err(point)
    }

    /// Find the beginning of the current line across linewraps.
    pub(crate) fn legacy_line_search_left(&self, mut point: Point) -> Point {
        while point.line > self.topmost_line()
            && self.grid[point.line - 1i32][self.last_column()]
                .flags
                .contains(Flags::WRAPLINE)
        {
            point.line -= 1;
        }

        point.column = Column(0);

        point
    }

    /// Find the end of the current line across linewraps.
    pub(crate) fn legacy_line_search_right(&self, mut point: Point) -> Point {
        while point.line + 1 < self.screen_lines()
            && self.grid[point.line][self.last_column()]
                .flags
                .contains(Flags::WRAPLINE)
        {
            point.line += 1;
        }

        point.column = self.last_column();

        point
    }
}

/// Iterator over regex matches.
pub(crate) struct LegacyRegexIter<'a, T> {
    point: Point,
    end: Point,
    direction: Direction,
    regex: &'a mut RegexSearch,
    term: &'a Term<T>,
    done: bool,
}

impl<'a, T> LegacyRegexIter<'a, T> {
    pub(crate) fn new(
        start: Point,
        end: Point,
        direction: Direction,
        term: &'a Term<T>,
        regex: &'a mut RegexSearch,
    ) -> Self {
        Self {
            point: start,
            done: false,
            end,
            direction,
            term,
            regex,
        }
    }

    /// Skip one cell, advancing the origin point to the next one.
    fn skip(&mut self) {
        self.point = self.term.legacy_expand_wide(self.point, self.direction);

        self.point = match self.direction {
            Direction::Right => self.point.add(self.term, Boundary::None, 1),
            Direction::Left => self.point.sub(self.term, Boundary::None, 1),
        };
    }

    /// Get the next match in the specified direction.
    fn next_match(&mut self) -> Option<Match> {
        match self.direction {
            Direction::Right => self
                .term
                .legacy_regex_search_right(self.regex, self.point, self.end),
            Direction::Left => self
                .term
                .legacy_regex_search_left(self.regex, self.point, self.end),
        }
    }
}

impl<T> Iterator for LegacyRegexIter<'_, T> {
    type Item = Match;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }

        // Since the end itself might be a single cell match, we search one more time.
        if self.point == self.end {
            self.done = true;
        }

        let regex_match = self.next_match()?;

        self.point = *regex_match.end();
        if self.point == self.end {
            // Stop when the match terminates right on the end limit.
            self.done = true;
        } else {
            // Move the new search origin past the match.
            self.skip();
        }

        Some(regex_match)
    }
}

/// [`ViModeCursor::motion`] using direct row reads.
pub(crate) fn legacy_motion<T: EventListener>(
    mut cursor: ViModeCursor,
    term: &mut Term<T>,
    motion: ViMotion,
) -> ViModeCursor {
    match motion {
        ViMotion::Up => {
            if cursor.point.line > term.topmost_line() {
                cursor.point.line -= 1;
            }
        }
        ViMotion::Down => {
            if cursor.point.line + 1 < term.screen_lines() as i32 {
                cursor.point.line += 1;
            }
        }
        ViMotion::Left => {
            cursor.point = term.legacy_expand_wide(cursor.point, Direction::Left);
            let wrap_point = Point::new(cursor.point.line - 1, term.last_column());
            if cursor.point.column == 0
                && cursor.point.line > term.topmost_line()
                && legacy_vi_is_wrap(term, wrap_point)
            {
                cursor.point = wrap_point;
            } else {
                cursor.point.column = Column(cursor.point.column.saturating_sub(1));
            }
        }
        ViMotion::Right => {
            cursor.point = term.legacy_expand_wide(cursor.point, Direction::Right);
            if legacy_vi_is_wrap(term, cursor.point) {
                cursor.point = Point::new(cursor.point.line + 1, Column(0));
            } else {
                cursor.point.column = min(cursor.point.column + 1, term.last_column());
            }
        }
        ViMotion::First => {
            cursor.point = term.legacy_expand_wide(cursor.point, Direction::Left);
            while cursor.point.column == 0
                && cursor.point.line > term.topmost_line()
                && legacy_vi_is_wrap(term, Point::new(cursor.point.line - 1, term.last_column()))
            {
                cursor.point.line -= 1;
            }
            cursor.point.column = Column(0);
        }
        ViMotion::Last => cursor.point = legacy_vi_last(term, cursor.point),
        ViMotion::FirstOccupied => cursor.point = legacy_vi_first_occupied(term, cursor.point),
        ViMotion::High => {
            let line = Line(-(term.grid().display_offset() as i32));
            let col = legacy_vi_first_occupied_in_line(term, line)
                .unwrap_or_default()
                .column;
            cursor.point = Point::new(line, col);
        }
        ViMotion::Middle => {
            let display_offset = term.grid().display_offset() as i32;
            let line = Line(-display_offset + term.screen_lines() as i32 / 2 - 1)
                .grid_clamp(term, Boundary::Grid);
            let col = legacy_vi_first_occupied_in_line(term, line)
                .unwrap_or_default()
                .column;
            cursor.point = Point::new(line, col);
        }
        ViMotion::Low => {
            let display_offset = term.grid().display_offset() as i32;
            let line = Line(-display_offset + term.screen_lines() as i32 - 1);
            let col = legacy_vi_first_occupied_in_line(term, line)
                .unwrap_or_default()
                .column;
            cursor.point = Point::new(line, col);
        }
        ViMotion::SemanticLeft => {
            cursor.point = legacy_vi_semantic(term, cursor.point, Direction::Left, Side::Left);
        }
        ViMotion::SemanticRight => {
            cursor.point = legacy_vi_semantic(term, cursor.point, Direction::Right, Side::Left);
        }
        ViMotion::SemanticLeftEnd => {
            cursor.point = legacy_vi_semantic(term, cursor.point, Direction::Left, Side::Right);
        }
        ViMotion::SemanticRightEnd => {
            cursor.point = legacy_vi_semantic(term, cursor.point, Direction::Right, Side::Right);
        }
        ViMotion::WordLeft => {
            cursor.point = legacy_vi_word(term, cursor.point, Direction::Left, Side::Left);
        }
        ViMotion::WordRight => {
            cursor.point = legacy_vi_word(term, cursor.point, Direction::Right, Side::Left);
        }
        ViMotion::WordLeftEnd => {
            cursor.point = legacy_vi_word(term, cursor.point, Direction::Left, Side::Right);
        }
        ViMotion::WordRightEnd => {
            cursor.point = legacy_vi_word(term, cursor.point, Direction::Right, Side::Right);
        }
        ViMotion::Bracket => {
            cursor.point = term
                .legacy_bracket_search(cursor.point)
                .unwrap_or(cursor.point)
        }
        ViMotion::ParagraphUp => {
            // Skip empty lines until we find the next paragraph,
            // then skip over the paragraph until we reach the next empty line.
            let topmost_line = term.topmost_line();
            cursor.point.line = (*topmost_line..*cursor.point.line)
                .rev()
                .skip_while(|line| term.grid()[Line(*line)].is_clear())
                .find(|line| term.grid()[Line(*line)].is_clear())
                .map_or(topmost_line, Line);
            cursor.point.column = Column(0);
        }
        ViMotion::ParagraphDown => {
            // Skip empty lines until we find the next paragraph,
            // then skip over the paragraph until we reach the next empty line.
            let bottommost_line = term.bottommost_line();
            cursor.point.line = (*cursor.point.line..*bottommost_line)
                .skip_while(|line| term.grid()[Line(*line)].is_clear())
                .find(|line| term.grid()[Line(*line)].is_clear())
                .map_or(bottommost_line, Line);
            cursor.point.column = Column(0);
        }
    }

    term.scroll_to_point(cursor.point);

    cursor
}

/// Find next end of line to move to.
fn legacy_vi_last<T>(term: &Term<T>, mut point: Point) -> Point {
    // Expand across wide cells.
    point = term
        .legacy_expand_wide(point, Direction::Right)
        .grid_clamp(term, Boundary::Grid);

    // Find last non-empty cell in the current line.
    let occupied = legacy_vi_last_occupied_in_line(term, point.line).unwrap_or_default();

    if point.column < occupied.column {
        // Jump to last occupied cell when not already at or beyond it.
        occupied
    } else if point.line < term.bottommost_line() && legacy_vi_is_wrap(term, point) {
        // Jump to last occupied cell across linewraps.
        point.line += 1;
        while point.line < term.bottommost_line() && legacy_vi_is_wrap(term, point) {
            point.line += 1;
        }

        legacy_vi_last_occupied_in_line(term, point.line).unwrap_or(point)
    } else {
        // Jump to last column when beyond the last occupied cell.
        Point::new(point.line, term.last_column())
    }
}

/// Find next non-empty cell to move to.
fn legacy_vi_first_occupied<T>(term: &Term<T>, mut point: Point) -> Point {
    let last_column = term.last_column();

    // Expand left across wide chars, since we're searching lines left to right.
    point = term.legacy_expand_wide(point, Direction::Left);

    // Find first non-empty cell in current line.
    let occupied = legacy_vi_first_occupied_in_line(term, point.line)
        .unwrap_or_else(|| Point::new(point.line, last_column));

    // Jump across wrapped lines if we're already at this line's first occupied cell.
    if point == occupied {
        let mut occupied = None;

        // Search for non-empty cell in previous lines.
        for line in (term.topmost_line().0..point.line.0).rev().map(Line::from) {
            if !legacy_vi_is_wrap(term, Point::new(line, last_column)) {
                break;
            }

            occupied = legacy_vi_first_occupied_in_line(term, line).or(occupied);
        }

        // Fallback to the next non-empty cell.
        let mut line = point.line;
        occupied.unwrap_or_else(|| {
            loop {
                if let Some(occupied) = legacy_vi_first_occupied_in_line(term, line) {
                    break occupied;
                }

                let last_cell = Point::new(line, last_column);
                if line == term.bottommost_line() || !legacy_vi_is_wrap(term, last_cell) {
                    break last_cell;
                }

                line += 1;
            }
        })
    } else {
        occupied
    }
}

/// Move by semantically separated word, like w/b/e/ge in vi.
fn legacy_vi_semantic<T: EventListener>(
    term: &Term<T>,
    mut point: Point,
    direction: Direction,
    side: Side,
) -> Point {
    // Expand semantically based on movement direction.
    let expand_semantic = |point: Point| {
        // Do not expand when currently on a semantic escape char.
        let cell = &term.grid()[point];
        if term.semantic_escape_chars().contains(cell.semantic_char())
            && !cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        {
            point
        } else if direction == Direction::Left {
            term.legacy_semantic_search_left(point)
        } else {
            term.legacy_semantic_search_right(point)
        }
    };

    // Move to word boundary.
    if direction != side && !legacy_vi_is_boundary(term, point, direction) {
        point = expand_semantic(point);
    }

    // Make sure we jump above wide chars.
    point = term.legacy_expand_wide(point, direction);

    // Skip whitespace.
    let mut next_point = legacy_vi_advance(term, point, direction);
    while !legacy_vi_is_boundary(term, point, direction) && legacy_vi_is_space(term, next_point) {
        point = next_point;
        next_point = legacy_vi_advance(term, point, direction);
    }

    // Assure minimum movement of one cell.
    if !legacy_vi_is_boundary(term, point, direction) {
        point = legacy_vi_advance(term, point, direction);

        // Skip over wide cell spacers.
        if direction == Direction::Left {
            point = term.legacy_expand_wide(point, direction);
        }
    }

    // Move to word boundary.
    if direction == side && !legacy_vi_is_boundary(term, point, direction) {
        point = expand_semantic(point);
    }

    point
}

/// Move by whitespace separated word, like W/B/E/gE in vi.
fn legacy_vi_word<T: EventListener>(
    term: &Term<T>,
    mut point: Point,
    direction: Direction,
    side: Side,
) -> Point {
    // Make sure we jump above wide chars.
    point = term.legacy_expand_wide(point, direction);

    if direction == side {
        // Skip whitespace until right before a word.
        let mut next_point = legacy_vi_advance(term, point, direction);
        while !legacy_vi_is_boundary(term, point, direction) && legacy_vi_is_space(term, next_point)
        {
            point = next_point;
            next_point = legacy_vi_advance(term, point, direction);
        }

        // Skip non-whitespace until right inside word boundary.
        let mut next_point = legacy_vi_advance(term, point, direction);
        while !legacy_vi_is_boundary(term, point, direction)
            && !legacy_vi_is_space(term, next_point)
        {
            point = next_point;
            next_point = legacy_vi_advance(term, point, direction);
        }
    }

    if direction != side {
        // Skip non-whitespace until just beyond word.
        while !legacy_vi_is_boundary(term, point, direction) && !legacy_vi_is_space(term, point) {
            point = legacy_vi_advance(term, point, direction);
        }

        // Skip whitespace until right inside word boundary.
        while !legacy_vi_is_boundary(term, point, direction) && legacy_vi_is_space(term, point) {
            point = legacy_vi_advance(term, point, direction);
        }
    }

    point
}

/// Find first non-empty cell in line.
fn legacy_vi_first_occupied_in_line<T>(term: &Term<T>, line: Line) -> Option<Point> {
    (0..term.columns())
        .map(|col| Point::new(line, Column(col)))
        .find(|&point| !legacy_vi_is_space(term, point))
}

/// Find last non-empty cell in line.
fn legacy_vi_last_occupied_in_line<T>(term: &Term<T>, line: Line) -> Option<Point> {
    (0..term.columns())
        .map(|col| Point::new(line, Column(col)))
        .rfind(|&point| !legacy_vi_is_space(term, point))
}

/// Advance point based on direction.
fn legacy_vi_advance<T>(term: &Term<T>, point: Point, direction: Direction) -> Point {
    if direction == Direction::Left {
        point.sub(term, Boundary::Grid, 1)
    } else {
        point.add(term, Boundary::Grid, 1)
    }
}

/// Check if cell at point contains whitespace.
fn legacy_vi_is_space<T>(term: &Term<T>, point: Point) -> bool {
    let cell = &term.grid()[point.line][point.column];
    !cell
        .flags()
        .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        && matches!(cell.semantic_char(), ' ' | '\t')
}

/// Check if the cell at a point contains the WRAPLINE flag.
fn legacy_vi_is_wrap<T>(term: &Term<T>, point: Point) -> bool {
    term.grid()[point].flags.contains(Flags::WRAPLINE)
}

/// Check if point is at screen boundary.
fn legacy_vi_is_boundary<T>(term: &Term<T>, point: Point, direction: Direction) -> bool {
    (point.line <= term.topmost_line() && point.column == 0 && direction == Direction::Left)
        || (point.line == term.bottommost_line()
            && point.column + 1 >= term.columns()
            && direction == Direction::Right)
}
