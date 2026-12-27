//! Regex search across the whole buffer (scrollback + viewport), powering the
//! Ctrl+Shift+F overlay.

use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::ops::ControlFlow;

use alacritty_terminal::Term;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::{Cell, Flags};
use regex_automata::Input;
use regex_automata::meta::Regex as MetaRegex;
use regex_automata::nfa::thompson::WhichCaptures;
use regex_automata::util::syntax::Config as RegexSyntaxConfig;

use crate::{event::EventProxy, grid_text};

/// Maximum UTF-8 byte length accepted by the interactive search compiler.
pub const MAX_SEARCH_QUERY_BYTES: usize = 4096;

/// Hard ceiling for matches returned by one bounded scan.
///
/// Callers should usually request far fewer matches for a viewport. The ceiling makes a mistaken
/// `usize::MAX` request incapable of materializing an unbounded result vector.
pub const MAX_SEARCH_MATCHES: usize = 65_536;

/// Maximum extra physical rows inspected to establish regex BOI/EOI at a
/// soft-wrapped logical-line boundary. This prevents one pathological line
/// from monopolizing an interactive event-loop turn.
pub const MAX_SEARCH_LOGICAL_LINE_CONTEXT: usize = 256;

/// Maximum terminal cells inspected while building one regex haystack.
///
/// Spacer cells count toward this bound even though they do not emit text. A pathological
/// soft-wrapped line that exceeds this or another per-haystack limit is an accuracy barrier;
/// search never advances past uninspected cells.
pub const MAX_SEARCH_MATERIALIZED_CELLS: usize = 262_144;

/// Maximum UTF-8 bytes passed to one synchronous regex engine invocation.
pub const MAX_SEARCH_MATERIALIZED_BYTES: usize = 64 * 1024;

/// Maximum complete logical-line haystacks searched by one bounded call.
pub const MAX_SEARCH_OPERATION_HAYSTACKS: usize = 256;

/// Maximum aggregate UTF-8 bytes copied while preparing and searching one bounded call.
pub const MAX_SEARCH_OPERATION_BYTES: usize = 64 * 1024;

/// Maximum aggregate terminal cells inspected while materializing one bounded call.
pub const MAX_SEARCH_OPERATION_CELLS: usize = MAX_SEARCH_MATERIALIZED_CELLS;

/// The most regex work one reverse-search call does before it yields, in
/// haystack bytes. Each step is charged the whole suffix it may scan, an upper
/// bound on a linear-time engine's work: a pattern such as `(?:aa)*z|a` scans
/// to the end of the line for every match, so enumerating a long line's
/// matches is quadratic. 32 MiB is a few tens of milliseconds of scanning
/// even then, and a reverse search of a 64 KiB line full of matches takes at
/// most 64 calls, one per redraw.
pub const MAX_SEARCH_OPERATION_REGEX_BYTES: usize = 32 * 1024 * 1024;

const MAX_SEARCH_NFA_BYTES: usize = 512 * 1024;
const MAX_SEARCH_ONEPASS_BYTES: usize = 256 * 1024;
const MAX_SEARCH_HYBRID_CACHE_BYTES: usize = 256 * 1024;
const MAX_SEARCH_DFA_BYTES: usize = 40 * 1024;

/// A stable terminal coordinate for search APIs. Lines are signed because scrollback is negative.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SearchPoint {
    pub line: i32,
    pub column: usize,
}

impl SearchPoint {
    pub const fn new(line: i32, column: usize) -> Self {
        Self { line, column }
    }
}

impl From<Point> for SearchPoint {
    fn from(point: Point) -> Self {
        Self::new(point.line.0, point.column.0)
    }
}

impl From<SearchPoint> for Point {
    fn from(point: SearchPoint) -> Self {
        Point::new(Line(point.line), Column(point.column))
    }
}

/// Inclusive match range. Both directions return it in terminal reading order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SearchSpan {
    pub start: SearchPoint,
    pub end: SearchPoint,
}

impl SearchSpan {
    pub const fn new(start: SearchPoint, end: SearchPoint) -> Self {
        Self { start, end }
    }
}

/// Inclusive bounds for one directional scan.
///
/// A returned logical-line match may intersect the bounds while starting outside them. Callers
/// that partition one logical line across independent calls must deduplicate [`SearchSpan`]s.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SearchBounds {
    pub start: SearchPoint,
    pub end: SearchPoint,
}

impl SearchBounds {
    pub const fn new(start: SearchPoint, end: SearchPoint) -> Self {
        Self { start, end }
    }
}

/// Direction through terminal reading order.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SearchDirection {
    #[default]
    Forward,
    Reverse,
}

/// A bounded directional scan result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchBatch {
    pub matches: Vec<SearchSpan>,
    /// True when the caller cancelled between matches.
    pub cancelled: bool,
    /// True only when the iterator reached the requested bound.
    pub exhausted: bool,
    /// True when the requested or hard match cap, or an accuracy barrier, stopped the scan.
    pub truncated: bool,
    /// True when a pathological logical line exceeded a row/cell/byte materialization bound.
    /// Matches in the batch remain exact, but navigation order across the omitted boundary is
    /// unknown and callers must not claim a definitive first/last/no-match result.
    pub accuracy_limited: bool,
    /// First unscanned point after an exact work-budget yield.
    ///
    /// Reverse scans can retain a partially searched logical line in the compiled search. Resume
    /// with the same compiled search and directional edge. Accuracy-limited batches never resume.
    pub continuation: Option<SearchPoint>,
}

/// Bounded enumeration for an exact count and ordinal, independent of navigation.
/// The owner must discard the scan whenever its token changes.
#[derive(Debug)]
pub struct SearchCountScan {
    pub token: SearchScanToken,
    compiled: CompiledSearch,
    cursor: SearchPoint,
    pub spans: Vec<SearchSpan>,
    pub complete: bool,
    pub limited: bool,
}

impl SearchCountScan {
    pub fn new(mut compiled: CompiledSearch, token: SearchScanToken, cursor: SearchPoint) -> Self {
        compiled.clear_progress();
        compiled.set_scan_token(token);
        Self {
            token,
            compiled,
            cursor,
            spans: Vec::new(),
            complete: false,
            limited: false,
        }
    }

    /// At most one engine work budget and 512 matches per event-loop turn.
    pub fn advance(&mut self, term: &Term<EventProxy>) {
        if self.complete {
            return;
        }
        let edge = SearchPoint::new(term.bottommost_line().0, term.last_column().0);
        let remaining = MAX_SEARCH_MATCHES.saturating_sub(self.spans.len());
        let batch = self.compiled.find_in_range_impl(
            term,
            SearchBounds::new(self.cursor, edge),
            SearchDirection::Forward,
            remaining.min(512),
            true,
            || false,
        );
        self.spans.extend(batch.matches);
        self.limited |= batch.accuracy_limited;
        if batch.exhausted || batch.accuracy_limited {
            self.complete = true;
        } else if let Some(next) = batch.continuation {
            self.cursor = next;
        } else if let Some(last) = self.spans.last() {
            if last.end.column < edge.column {
                self.cursor = SearchPoint::new(last.end.line, last.end.column + 1);
            } else if last.end.line < edge.line {
                self.cursor = SearchPoint::new(last.end.line + 1, 0);
            } else {
                self.complete = true;
            }
        } else {
            self.complete = true;
            self.limited = true;
        }
        if self.spans.len() == MAX_SEARCH_MATCHES && !self.complete {
            self.complete = true;
            self.limited = true;
        }
        if self.complete {
            self.compiled.clear_progress();
        }
    }

    pub fn position(&self, focused: Option<SearchSpan>) -> usize {
        focused
            .and_then(|span| {
                self.spans
                    .binary_search_by_key(&(span.start, span.end), |found| (found.start, found.end))
                    .ok()
            })
            .map_or(0, |index| index + 1)
    }
}

/// Result of navigating to one match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchOutcome {
    pub span: Option<SearchSpan>,
    pub wrapped: bool,
    pub accuracy_limited: bool,
    /// First unscanned point when deterministic work limits paused navigation.
    /// Resume it with the original directional edge through [`CompiledSearch::find_in_range`].
    pub continuation: Option<SearchPoint>,
}

/// Why strict interactive regex compilation failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchCompileError {
    QueryTooLong { bytes: usize, max_bytes: usize },
    InvalidRegex,
    PatternTooComplex,
}

impl fmt::Display for SearchCompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::QueryTooLong { bytes, max_bytes } => {
                write!(f, "search query is {bytes} bytes; limit is {max_bytes}")
            }
            // Intentionally fixed and query-free: diagnostics stay bounded and never echo a query
            // that could contain control characters or sensitive terminal text.
            Self::InvalidRegex => f.write_str("invalid regular expression"),
            Self::PatternTooComplex => f.write_str("regular expression is too complex"),
        }
    }
}

impl std::error::Error for SearchCompileError {}

/// Dimensions and scrollback extent that determine search coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SearchLayout {
    pub columns: usize,
    pub screen_lines: usize,
    pub history_size: usize,
}

impl SearchLayout {
    pub fn capture<T>(term: &Term<T>) -> Self {
        Self {
            columns: term.columns(),
            screen_lines: term.screen_lines(),
            history_size: term.grid().history_size(),
        }
    }
}

/// Revision/generation guard for cancelling stale chunked searches after output or reflow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SearchScanToken {
    pub query_revision: u64,
    pub output_generation: u64,
    pub layout: SearchLayout,
}

impl SearchScanToken {
    pub fn capture<T>(term: &Term<T>, query_revision: u64, output_generation: u64) -> Self {
        Self {
            query_revision,
            output_generation,
            layout: SearchLayout::capture(term),
        }
    }

    pub fn is_current<T>(
        self,
        term: &Term<T>,
        query_revision: u64,
        output_generation: u64,
    ) -> bool {
        self.query_revision == query_revision
            && self.output_generation == output_generation
            && self.layout == SearchLayout::capture(term)
    }
}

/// Snapshot the screen mode, monotonic row counter, and partial-scroll
/// generation used to anchor a focused search match across non-reflow PTY output.
pub fn term_history_state<T>(term: &Term<T>) -> (bool, u64, u64) {
    (
        term.mode().contains(crate::TermMode::ALT_SCREEN),
        term.grid()
            .history_origin()
            .saturating_add(term.grid().history_size() as u64),
        term.partial_scroll_generation(),
    )
}

/// Shift `prev_span` by the non-reflow scrollback growth since `prev_history`
/// and verify the compiled query still produces that exact match on `term`.
/// Rejects screen-row anchors if a partial scroll occurred since `prev_history`
/// because rows inside or outside the region do not move uniformly with history.
pub fn anchor_span_after_output<T>(
    compiled: &mut CompiledSearch,
    term: &Term<T>,
    prev_span: SearchSpan,
    prev_history: (bool, u64, u64),
) -> Option<(SearchSpan, (bool, u64, u64))> {
    anchor_span_with_budget(compiled, term, prev_span, prev_history, 1)
}

/// Like [`anchor_span_after_output`], allowing up to `batches` work slices
/// to check an occurrence inside a dense soft-wrapped line.
pub fn anchor_span_with_budget<T>(
    compiled: &mut CompiledSearch,
    term: &Term<T>,
    prev_span: SearchSpan,
    prev_history: (bool, u64, u64),
    batches: usize,
) -> Option<(SearchSpan, (bool, u64, u64))> {
    let current_history = term_history_state(term);
    if prev_history.0 != current_history.0 || current_history.1 < prev_history.1 {
        return None;
    }
    let delta_u64 = current_history.1 - prev_history.1;
    if prev_span.end.line >= 0 && prev_history.2 != current_history.2 {
        return None;
    }
    let delta = i32::try_from(delta_u64).ok()?;
    let start_line = prev_span.start.line.checked_sub(delta)?;
    let end_line = prev_span.end.line.checked_sub(delta)?;
    let shifted = SearchSpan::new(
        SearchPoint::new(start_line, prev_span.start.column),
        SearchPoint::new(end_line, prev_span.end.column),
    );
    let top_line = term.topmost_line().0;
    let bottom_line = term.bottommost_line().0;
    let last_column = term.last_column().0;
    if shifted.start.line < top_line
        || shifted.end.line > bottom_line
        || shifted.start.column > last_column
        || shifted.end.column > last_column
    {
        return None;
    }
    compiled.clear_progress();
    let mut cursor = shifted.start;
    let mut found = false;
    for _ in 0..batches {
        let result = compiled.find_in_range(
            term,
            SearchBounds::new(cursor, shifted.end),
            SearchDirection::Forward,
            64,
        );
        if result.accuracy_limited {
            break;
        }
        if result.matches.contains(&shifted) {
            found = true;
            break;
        }
        let Some(next) = result.continuation else {
            break;
        };
        cursor = next;
    }
    compiled.clear_progress();
    found.then_some((shifted, current_history))
}

/// Expand a forward scan endpoint to a soft-wrapped logical-line boundary,
/// while imposing a physical-line ceiling so a hostile/no-newline stream
/// cannot turn one UI event into an unbounded history walk.
pub fn bounded_line_search_right<T>(
    term: &Term<T>,
    point: SearchPoint,
    max_extra_lines: usize,
) -> (SearchPoint, bool) {
    let mut point: Point = point.into();
    point.line = point
        .line
        .max(term.topmost_line())
        .min(term.bottommost_line());
    let mut truncated = false;
    for (advanced, (line, end)) in term
        .grid()
        .row_ends(point.line..term.bottommost_line())
        .enumerate()
    {
        if !end.wraps {
            break;
        }
        if advanced == max_extra_lines {
            truncated = true;
            break;
        }
        point.line = line + 1;
    }
    point.column = term.last_column();
    (point.into(), truncated)
}

/// Reverse counterpart to [`bounded_line_search_right`].
pub fn bounded_line_search_left<T>(
    term: &Term<T>,
    point: SearchPoint,
    max_extra_lines: usize,
) -> (SearchPoint, bool) {
    let mut point: Point = point.into();
    point.line = point
        .line
        .max(term.topmost_line())
        .min(term.bottommost_line());
    let mut truncated = false;
    for (advanced, (line, end)) in term
        .grid()
        .row_ends(term.topmost_line()..point.line)
        .rev()
        .enumerate()
    {
        if !end.wraps {
            break;
        }
        if advanced == max_extra_lines {
            truncated = true;
            break;
        }
        point.line = line;
    }
    point.column = Column(0);
    (point.into(), truncated)
}

/// Strict, reusable terminal regex compiled by regex-automata's meta engine.
///
/// The meta engine retains Rust regex semantics that a streaming DFA alone cannot provide,
/// notably Unicode word boundaries. Search execution is still bounded: terminal logical lines
/// are materialized a chunk at a time with explicit row, cell, and byte ceilings.
#[derive(Clone, Debug)]
pub struct CompiledSearch {
    regex: MetaRegex,
    scan_token: Option<SearchScanToken>,
    /// A reverse scan of a logical line that yielded, resumed by the next
    /// call with the same bounds and text.
    reverse_progress: Option<ReverseProgress>,
    forward_progress: Option<ForwardProgress>,
    /// [`MAX_SEARCH_OPERATION_REGEX_BYTES`], smaller in tests.
    regex_budget: usize,
}

#[derive(Clone, Debug)]
struct ForwardProgress {
    bounds: SearchBounds,
    haystack: SearchHaystack,
    next_start: usize,
    last_match_end: Option<usize>,
    seen: HashSet<SearchSpan>,
}

#[derive(Clone, Debug)]
struct ReverseProgress {
    bounds: SearchBounds,
    haystack: SearchHaystack,
    next_start: usize,
    last_match_end: Option<usize>,
    rightmost: VecDeque<SearchSpan>,
    seen: HashSet<SearchSpan>,
}

impl CompiledSearch {
    /// Bind resumable work to the caller's current scan generation.
    ///
    /// Call before scanning when retaining a compiled query across output or layout changes.
    /// Changing the token discards both directions' saved offsets, even if the current logical
    /// line is unchanged. Reusing the same token preserves exact work-budget continuations.
    pub fn set_scan_token(&mut self, token: SearchScanToken) {
        if self.scan_token != Some(token) {
            self.clear_progress();
            self.scan_token = Some(token);
        }
    }

    /// Discard resume offsets when the caller discards the accumulated results.
    pub fn clear_progress(&mut self) {
        self.forward_progress = None;
        self.reverse_progress = None;
    }

    /// Compile an interactive regex. An empty query is valid but has no search program.
    pub fn compile(
        pattern: &str,
        mode: CaseSensitivity,
    ) -> Result<Option<Self>, SearchCompileError> {
        Self::compile_mode(pattern, mode, true)
    }

    /// Compile regex or literal input with the same input and engine bounds.
    pub fn compile_mode(
        pattern: &str,
        mode: CaseSensitivity,
        regex: bool,
    ) -> Result<Option<Self>, SearchCompileError> {
        if pattern.is_empty() {
            return Ok(None);
        }
        if pattern.len() > MAX_SEARCH_QUERY_BYTES {
            return Err(SearchCompileError::QueryTooLong {
                bytes: pattern.len(),
                max_bytes: MAX_SEARCH_QUERY_BYTES,
            });
        }

        let case_sensitive = match mode {
            CaseSensitivity::Smart => pattern.chars().any(char::is_uppercase),
            CaseSensitivity::Always => true,
            CaseSensitivity::Never => false,
        };
        let build = |source: &str| -> Result<MetaRegex, SearchCompileError> {
            MetaRegex::builder()
                .configure(
                    MetaRegex::config()
                        .which_captures(WhichCaptures::Implicit)
                        .nfa_size_limit(Some(MAX_SEARCH_NFA_BYTES))
                        .onepass_size_limit(Some(MAX_SEARCH_ONEPASS_BYTES))
                        .hybrid_cache_capacity(MAX_SEARCH_HYBRID_CACHE_BYTES)
                        .dfa_size_limit(Some(MAX_SEARCH_DFA_BYTES)),
                )
                .syntax(RegexSyntaxConfig::new().case_insensitive(!case_sensitive))
                .build(source)
                .map_err(|error| {
                    if error.size_limit().is_some() {
                        SearchCompileError::PatternTooComplex
                    } else {
                        SearchCompileError::InvalidRegex
                    }
                })
        };
        let source = if regex {
            std::borrow::Cow::Borrowed(pattern)
        } else {
            std::borrow::Cow::Owned(regex::escape(pattern))
        };
        let regex = match build(&source) {
            Ok(regex) => regex,
            // Invalid regex retains the documented literal fallback. Complexity
            // failures stay explicit; changing syntax cannot bypass engine bounds.
            Err(SearchCompileError::InvalidRegex) => build(&regex::escape(pattern))?,
            Err(error) => return Err(error),
        };
        Ok(Some(Self {
            regex,
            scan_token: None,
            reverse_progress: None,
            forward_progress: None,
            regex_budget: MAX_SEARCH_OPERATION_REGEX_BYTES,
        }))
    }

    /// Find one match from `origin` toward the terminal edge, optionally wrapping once.
    ///
    /// A large range can return an exact [`SearchOutcome::continuation`] before a match or edge.
    pub fn find_next<T>(
        &mut self,
        term: &Term<T>,
        origin: SearchPoint,
        direction: SearchDirection,
        wrap: bool,
    ) -> SearchOutcome {
        let origin = clamp_point(term, origin);
        let top_left = SearchPoint::new(term.topmost_line().0, 0);
        let bottom_right = SearchPoint::new(term.bottommost_line().0, term.last_column().0);
        let first_bounds = match direction {
            SearchDirection::Forward => SearchBounds::new(origin, bottom_right),
            SearchDirection::Reverse => SearchBounds::new(origin, top_left),
        };
        let first = self.find_in_range(term, first_bounds, direction, 1);
        if first.accuracy_limited {
            return SearchOutcome {
                span: None,
                wrapped: false,
                accuracy_limited: true,
                continuation: None,
            };
        }
        if let Some(span) = first.matches.into_iter().next() {
            return SearchOutcome {
                span: Some(span),
                wrapped: false,
                accuracy_limited: false,
                continuation: None,
            };
        }
        if let Some(continuation) = first.continuation {
            return SearchOutcome {
                span: None,
                wrapped: false,
                accuracy_limited: false,
                continuation: Some(continuation),
            };
        }

        if !wrap {
            return SearchOutcome {
                span: None,
                wrapped: false,
                accuracy_limited: false,
                continuation: None,
            };
        }

        let wrapped_bounds = match direction {
            SearchDirection::Forward => SearchBounds::new(top_left, origin),
            SearchDirection::Reverse => SearchBounds::new(bottom_right, origin),
        };
        let wrapped = self.find_in_range(term, wrapped_bounds, direction, 1);
        let span = (!wrapped.accuracy_limited)
            .then(|| wrapped.matches.into_iter().next())
            .flatten();
        SearchOutcome {
            wrapped: span.is_some(),
            span,
            accuracy_limited: wrapped.accuracy_limited,
            continuation: wrapped.continuation,
        }
    }

    /// Scan one bounded work slice of an inclusive, monotonic range.
    ///
    /// Resume from [`SearchBatch::continuation`] until the batch is exhausted, a match cap is
    /// reached, or an accuracy barrier is reported.
    pub fn find_in_range<T>(
        &mut self,
        term: &Term<T>,
        bounds: SearchBounds,
        direction: SearchDirection,
        max_matches: usize,
    ) -> SearchBatch {
        self.find_in_range_while(term, bounds, direction, max_matches, || false)
    }

    /// Like [`Self::find_in_range`], checking a cancellation predicate between matches.
    ///
    /// Keep each range small enough for one event-loop chunk: a regex engine invocation cannot be
    /// interrupted in the middle of a single no-match range.
    pub fn find_in_range_while<T, F>(
        &mut self,
        term: &Term<T>,
        bounds: SearchBounds,
        direction: SearchDirection,
        max_matches: usize,
        should_cancel: F,
    ) -> SearchBatch
    where
        F: FnMut() -> bool,
    {
        self.find_in_range_impl(term, bounds, direction, max_matches, false, should_cancel)
    }

    fn find_in_range_impl<T, F>(
        &mut self,
        term: &Term<T>,
        bounds: SearchBounds,
        direction: SearchDirection,
        max_matches: usize,
        resume_on_limit: bool,
        mut should_cancel: F,
    ) -> SearchBatch
    where
        F: FnMut() -> bool,
    {
        let limit = max_matches.min(MAX_SEARCH_MATCHES);
        if limit == 0 {
            return SearchBatch {
                matches: Vec::new(),
                cancelled: should_cancel(),
                exhausted: false,
                truncated: true,
                accuracy_limited: false,
                continuation: None,
            };
        }

        let start = clamp_point(term, bounds.start);
        let end = clamp_point(term, bounds.end);
        let monotonic = match direction {
            SearchDirection::Forward => start <= end,
            SearchDirection::Reverse => start >= end,
        };
        if !monotonic {
            return SearchBatch {
                matches: Vec::new(),
                cancelled: false,
                exhausted: true,
                truncated: false,
                accuracy_limited: false,
                continuation: None,
            };
        }

        // Anchors and Unicode word boundaries need the real logical-line context, not an
        // arbitrary viewport/chunk edge. Expand to bounded soft-wrap endpoints and materialize one
        // hard logical line at a time. Input::span supplies bounded adjacent context at a
        // pathological boundary; traversal stops there rather than skipping omitted cells.
        let low = start.min(end);
        let high = start.max(end);
        let (engine_low, _left_truncated) =
            bounded_line_search_left(term, low, MAX_SEARCH_LOGICAL_LINE_CONTEXT);
        let (engine_high, _right_truncated) =
            bounded_line_search_right(term, high, MAX_SEARCH_LOGICAL_LINE_CONTEXT);
        let mut matches = Vec::with_capacity(limit.min(256));
        let mut seen = HashSet::with_capacity(limit.min(256));
        let mut haystack = SearchHaystack::default();
        let mut work = SearchWork::default();

        match direction {
            SearchDirection::Forward => {
                let mut chunk_start = engine_low.line;
                let mut frontier = start;
                loop {
                    if should_cancel() {
                        return cancelled_batch(matches, false);
                    }
                    if !work.has_capacity() {
                        return yielded_batch(matches, frontier);
                    }
                    let chunk_end = forward_chunk_end(term, chunk_start, engine_high.line);
                    materialize_chunk(
                        term,
                        chunk_start,
                        chunk_end,
                        work.materialization_limits(),
                        &mut haystack,
                    );
                    if haystack.work_limited {
                        return yielded_batch(matches, frontier);
                    }
                    if haystack.truncated {
                        return accuracy_limited_batch(matches);
                    }
                    work.record(&haystack);
                    let matches_before_chunk = matches.len();
                    let resume_bounds = SearchBounds::new(frontier, end);
                    let mut progress = self
                        .forward_progress
                        .take()
                        .filter(|progress| {
                            progress.bounds == resume_bounds && progress.haystack == haystack
                        })
                        .unwrap_or_else(|| ForwardProgress {
                            bounds: resume_bounds,
                            next_start: haystack.search_start,
                            last_match_end: None,
                            haystack: std::mem::take(&mut haystack),
                            seen: HashSet::new(),
                        });
                    while progress.next_start <= progress.haystack.search_end {
                        if should_cancel() {
                            matches.truncate(matches_before_chunk);
                            return cancelled_batch(matches, false);
                        }
                        let cost = progress
                            .haystack
                            .text
                            .len()
                            .saturating_sub(progress.next_start)
                            .max(1);
                        if work.regex_bytes + cost > self.regex_budget {
                            self.forward_progress = Some(progress);
                            return yielded_batch(matches, frontier);
                        }
                        work.regex_bytes += cost;
                        let input = Input::new(&progress.haystack.text)
                            .span(progress.next_start..progress.haystack.search_end);
                        let Some(found) = self.regex.find(input) else {
                            break;
                        };
                        if found.is_empty() && progress.last_match_end == Some(found.end()) {
                            progress.next_start += 1;
                            continue;
                        }
                        progress.next_start = found.end();
                        progress.last_match_end = Some(found.end());
                        let Some(span) = progress.haystack.map_match(found.start(), found.end())
                        else {
                            continue;
                        };
                        if (span.end < low || span.start > high) || !progress.seen.insert(span) {
                            continue;
                        }
                        matches.push(span);
                        if matches.len() == limit {
                            let accuracy_limited = progress.haystack.truncated;
                            let continuation = if resume_on_limit {
                                self.forward_progress = Some(progress);
                                Some(frontier)
                            } else {
                                None
                            };
                            return SearchBatch {
                                matches,
                                cancelled: false,
                                exhausted: false,
                                truncated: true,
                                accuracy_limited,
                                continuation,
                            };
                        }
                    }
                    haystack = progress.haystack;
                    if haystack.truncated {
                        return accuracy_limited_batch(matches);
                    }

                    if chunk_end >= engine_high.line {
                        break;
                    }
                    chunk_start = chunk_end.saturating_add(1);
                    frontier = SearchPoint::new(chunk_start, 0);
                }
            }
            SearchDirection::Reverse => {
                let mut chunk_end = engine_high.line;
                let mut frontier = start;
                loop {
                    if should_cancel() {
                        return cancelled_batch(matches, false);
                    }
                    if !work.has_capacity() {
                        return yielded_batch(matches, frontier);
                    }
                    let chunk_start = reverse_chunk_start(term, chunk_end, engine_low.line);
                    materialize_chunk(
                        term,
                        chunk_start,
                        chunk_end,
                        work.materialization_limits(),
                        &mut haystack,
                    );
                    if haystack.work_limited {
                        return yielded_batch(matches, frontier);
                    }
                    if haystack.truncated {
                        return accuracy_limited_batch(matches);
                    }
                    work.record(&haystack);
                    let remaining = limit.saturating_sub(matches.len());
                    let resume_bounds = SearchBounds::new(frontier, end);
                    let mut progress = self
                        .reverse_progress
                        .take()
                        .filter(|progress| {
                            progress.bounds == resume_bounds && progress.haystack == haystack
                        })
                        .unwrap_or_else(|| ReverseProgress {
                            bounds: resume_bounds,
                            next_start: haystack.search_start,
                            last_match_end: None,
                            haystack: std::mem::take(&mut haystack),
                            rightmost: VecDeque::with_capacity(remaining.min(256)),
                            seen: HashSet::with_capacity(remaining.min(256)),
                        });
                    while progress.next_start <= progress.haystack.search_end {
                        if should_cancel() {
                            return cancelled_batch(matches, false);
                        }
                        let cost = progress
                            .haystack
                            .text
                            .len()
                            .saturating_sub(progress.next_start)
                            .max(1);
                        if work.regex_bytes + cost > self.regex_budget {
                            self.reverse_progress = Some(progress);
                            return yielded_batch(matches, frontier);
                        }
                        work.regex_bytes += cost;
                        let input = Input::new(&progress.haystack.text)
                            .span(progress.next_start..progress.haystack.search_end);
                        let Some(found) = self.regex.find(input) else {
                            break;
                        };
                        // Match find_iter's suppression of empty matches overlapping the
                        // previous match, charging each engine invocation separately.
                        if found.is_empty() && progress.last_match_end == Some(found.end()) {
                            progress.next_start += 1;
                            continue;
                        }
                        progress.next_start = found.end();
                        progress.last_match_end = Some(found.end());
                        let Some(span) = progress.haystack.map_match(found.start(), found.end())
                        else {
                            continue;
                        };
                        if span.end < low
                            || span.start > high
                            || seen.contains(&span)
                            || !progress.seen.insert(span)
                        {
                            continue;
                        }
                        if progress.rightmost.len() == MAX_SEARCH_MATCHES {
                            progress.rightmost.pop_front();
                        }
                        progress.rightmost.push_back(span);
                    }
                    haystack = progress.haystack;
                    while matches.len() < limit {
                        let Some(span) = progress.rightmost.pop_back() else {
                            break;
                        };
                        if seen.insert(span) {
                            matches.push(span);
                        }
                    }
                    if matches.len() == limit {
                        return SearchBatch {
                            matches,
                            cancelled: false,
                            exhausted: false,
                            truncated: true,
                            accuracy_limited: haystack.truncated,
                            continuation: None,
                        };
                    }
                    if haystack.truncated {
                        return accuracy_limited_batch(matches);
                    }
                    if chunk_start <= engine_low.line {
                        break;
                    }
                    chunk_end = chunk_start.saturating_sub(1);
                    frontier = SearchPoint::new(chunk_end, term.last_column().0);
                }
            }
        }

        SearchBatch {
            matches,
            cancelled: false,
            exhausted: true,
            truncated: false,
            accuracy_limited: false,
            continuation: None,
        }
    }
}

#[derive(Debug, Default)]
struct SearchWork {
    haystacks: usize,
    bytes: usize,
    cells: usize,
    regex_bytes: usize,
}

impl SearchWork {
    fn has_capacity(&self) -> bool {
        self.haystacks < MAX_SEARCH_OPERATION_HAYSTACKS
            && self.bytes < MAX_SEARCH_OPERATION_BYTES
            && self.cells < MAX_SEARCH_OPERATION_CELLS
    }

    fn materialization_limits(&self) -> MaterializationLimits {
        MaterializationLimits {
            bytes: MAX_SEARCH_OPERATION_BYTES.saturating_sub(self.bytes),
            cells: MAX_SEARCH_OPERATION_CELLS.saturating_sub(self.cells),
        }
    }

    fn record(&mut self, haystack: &SearchHaystack) {
        debug_assert!(!haystack.work_limited);
        self.haystacks += 1;
        self.bytes += haystack.text.len();
        self.cells += haystack.inspected_cells;
        debug_assert!(self.haystacks <= MAX_SEARCH_OPERATION_HAYSTACKS);
        debug_assert!(self.bytes <= MAX_SEARCH_OPERATION_BYTES);
        debug_assert!(self.cells <= MAX_SEARCH_OPERATION_CELLS);
    }
}

fn yielded_batch(matches: Vec<SearchSpan>, continuation: SearchPoint) -> SearchBatch {
    SearchBatch {
        matches,
        cancelled: false,
        exhausted: false,
        truncated: false,
        accuracy_limited: false,
        continuation: Some(continuation),
    }
}

fn accuracy_limited_batch(matches: Vec<SearchSpan>) -> SearchBatch {
    SearchBatch {
        matches,
        cancelled: false,
        exhausted: false,
        truncated: true,
        accuracy_limited: true,
        continuation: None,
    }
}

fn cancelled_batch(matches: Vec<SearchSpan>, truncated: bool) -> SearchBatch {
    SearchBatch {
        matches,
        cancelled: true,
        exhausted: false,
        truncated,
        accuracy_limited: truncated,
        continuation: None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ByteMap {
    byte_end: u32,
    start_line: i32,
    end_line: i32,
    start_column: u32,
    end_column: u32,
}

impl ByteMap {
    const UNMAPPED_LINE: i32 = i32::MIN;

    fn unmapped(byte_end: usize) -> Self {
        Self {
            byte_end: byte_end as u32,
            start_line: Self::UNMAPPED_LINE,
            end_line: Self::UNMAPPED_LINE,
            start_column: 0,
            end_column: 0,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct SearchHaystack {
    text: String,
    map: Vec<ByteMap>,
    search_start: usize,
    search_end: usize,
    inspected_cells: usize,
    work_limited: bool,
    incomplete_start: bool,
    incomplete_end: bool,
    truncated: bool,
}

#[derive(Clone, Copy, Debug)]
struct MaterializationLimits {
    bytes: usize,
    cells: usize,
}

impl SearchHaystack {
    fn map_offset(&self, offset: usize) -> Option<ByteMap> {
        let offset = u32::try_from(offset).ok()?;
        let index = self.map.partition_point(|entry| entry.byte_end <= offset);
        let entry = *self.map.get(index)?;
        (entry.start_line != ByteMap::UNMAPPED_LINE).then_some(entry)
    }

    fn map_match(&self, start: usize, end: usize) -> Option<SearchSpan> {
        if start == end {
            return None;
        }
        // Matches touching an artificial capacity boundary are only partial evidence. They are
        // omitted, the batch reports an accuracy limit, and traversal does not continue past the
        // unmaterialized part of the logical line.
        if (self.incomplete_start && start == self.search_start)
            || (self.incomplete_end && end == self.search_end)
        {
            return None;
        }
        let start = self.map_offset(start)?;
        let end = self.map_offset(end.saturating_sub(1))?;
        Some(SearchSpan::new(
            SearchPoint::new(start.start_line, start.start_column as usize),
            SearchPoint::new(end.end_line, end.end_column as usize),
        ))
    }
}

fn row_wraps<T>(term: &Term<T>, line: i32) -> bool {
    term.grid().row_end(Line(line)).wraps
}

fn forward_chunk_end<T>(term: &Term<T>, start: i32, maximum: i32) -> i32 {
    let mut end = start;
    for (_, row_end) in term
        .grid()
        .row_ends(Line(start)..Line(maximum))
        .take(MAX_SEARCH_LOGICAL_LINE_CONTEXT - 1)
    {
        if !row_end.wraps {
            break;
        }
        end += 1;
    }
    end
}

fn reverse_chunk_start<T>(term: &Term<T>, end: i32, minimum: i32) -> i32 {
    let mut start = end;
    for (line, row_end) in term
        .grid()
        .row_ends(Line(minimum)..Line(end))
        .rev()
        .take(MAX_SEARCH_LOGICAL_LINE_CONTEXT - 1)
    {
        if !row_end.wraps {
            break;
        }
        start = line.0;
    }
    start
}

fn take_cell_inspection(inspected_cells: &mut usize, max_cells: usize) -> bool {
    if *inspected_cells == max_cells {
        return false;
    }
    *inspected_cells += 1;
    true
}

fn previous_context_char<T>(
    term: &Term<T>,
    line: i32,
    inspected_cells: &mut usize,
    max_cells: usize,
) -> Option<char> {
    if line <= term.topmost_line().0 {
        return None;
    }
    term.grid().with_row(Line(line - 1), |row| {
        for column in (0..term.columns()).rev() {
            if !take_cell_inspection(inspected_cells, max_cells) {
                return None;
            }
            let cell = &row[Column(column)];
            if grid_text::is_spacer(cell.flags) {
                continue;
            }
            let (base, marks) =
                crate::inline_text::text_parts(cell.c, cell.zerowidth().unwrap_or_default());
            return marks.last().copied().or(Some(base));
        }
        None
    })
}

fn next_context_char<T>(
    term: &Term<T>,
    line: i32,
    inspected_cells: &mut usize,
    max_cells: usize,
) -> Option<char> {
    if line >= term.bottommost_line().0 {
        return None;
    }
    term.grid().with_row(Line(line + 1), |row| {
        for column in 0..term.columns() {
            if !take_cell_inspection(inspected_cells, max_cells) {
                return None;
            }
            let cell = &row[Column(column)];
            if !grid_text::is_spacer(cell.flags) {
                return Some(
                    crate::inline_text::text_parts(cell.c, cell.zerowidth().unwrap_or_default()).0,
                );
            }
        }
        None
    })
}

fn push_unmapped_char(
    text: &mut String,
    map: &mut Vec<ByteMap>,
    c: char,
    max_bytes: usize,
) -> bool {
    if c.len_utf8() > max_bytes.saturating_sub(text.len()) {
        return false;
    }
    text.push(c);
    map.push(ByteMap::unmapped(text.len()));
    true
}

fn complete_cell_utf8_len(cell: &Cell, remaining: usize) -> Option<usize> {
    let (base, marks) =
        crate::inline_text::text_parts(cell.c, cell.zerowidth().unwrap_or_default());
    let mut len = base.len_utf8();
    if len > remaining {
        return None;
    }
    // Every scalar takes at least one byte. Reject an enormous combining vector in O(1) before
    // walking any prefix of it; accepted cells are then bounded by the haystack byte ceiling.
    if marks.len() > remaining - len {
        return None;
    }
    for mark in marks {
        len = len.checked_add(mark.len_utf8())?;
        if len > remaining {
            return None;
        }
    }
    Some(len)
}

fn materialize_chunk<T>(
    term: &Term<T>,
    start_line: i32,
    end_line: i32,
    limits: MaterializationLimits,
    haystack: &mut SearchHaystack,
) {
    let max_bytes = limits.bytes.min(MAX_SEARCH_MATERIALIZED_BYTES);
    let max_cells = limits.cells.min(MAX_SEARCH_MATERIALIZED_CELLS);
    let byte_limit_is_work = max_bytes < MAX_SEARCH_MATERIALIZED_BYTES;
    let cell_limit_is_work = max_cells < MAX_SEARCH_MATERIALIZED_CELLS;
    let complete_start = start_line <= term.topmost_line().0 || !row_wraps(term, start_line - 1);
    let complete_end = end_line >= term.bottommost_line().0 || !row_wraps(term, end_line);
    let estimated_cells = ((end_line - start_line + 1).max(0) as usize)
        .saturating_mul(term.columns())
        .min(MAX_SEARCH_MATERIALIZED_CELLS);
    haystack.text.clear();
    haystack.map.clear();
    haystack.text.reserve(estimated_cells.min(max_bytes));
    haystack.map.reserve(estimated_cells.min(max_bytes));

    let mut inspected_cells = 0usize;
    let mut capacity_truncated = false;
    let mut work_limited = false;
    if !complete_start
        && let Some(context) =
            previous_context_char(term, start_line, &mut inspected_cells, max_cells)
        && !push_unmapped_char(&mut haystack.text, &mut haystack.map, context, max_bytes)
    {
        if byte_limit_is_work {
            work_limited = true;
        } else {
            capacity_truncated = true;
        }
    }
    haystack.search_start = haystack.text.len();
    let mut truncated = !complete_start || !complete_end;
    let mut omitted_context = None;

    let grid = term.grid();
    let last_column = term.last_column();
    let _ = grid.visit_rows(Line(start_line)..=Line(end_line), |row_line, row| {
        let line = row_line.0;
        for column in 0..term.columns() {
            if !take_cell_inspection(&mut inspected_cells, max_cells) {
                if cell_limit_is_work {
                    work_limited = true;
                } else {
                    capacity_truncated = true;
                }
                return ControlFlow::Break(());
            }
            let cell = &row[Column(column)];
            if grid_text::is_spacer(cell.flags) {
                continue;
            }
            let remaining = max_bytes.saturating_sub(haystack.text.len());
            let Some(cell_len) = complete_cell_utf8_len(cell, remaining) else {
                omitted_context = Some(
                    crate::inline_text::text_parts(cell.c, cell.zerowidth().unwrap_or_default()).0,
                );
                if byte_limit_is_work {
                    work_limited = true;
                } else {
                    capacity_truncated = true;
                }
                return ControlFlow::Break(());
            };
            let start_len = haystack.text.len();
            let (base, marks) =
                crate::inline_text::text_parts(cell.c, cell.zerowidth().unwrap_or_default());
            haystack.text.push(base);
            haystack.text.extend(marks.iter().copied());
            debug_assert_eq!(haystack.text.len() - start_len, cell_len);
            let end_column = if cell.flags.contains(Flags::WIDE_CHAR)
                && column < last_column.0
                && row[Column(column + 1)]
                    .flags
                    .contains(Flags::WIDE_CHAR_SPACER)
            {
                column + 1
            } else {
                column
            };
            let leading_spacer = column == 0
                && cell.flags.contains(Flags::WIDE_CHAR)
                && line > term.topmost_line().0
                && grid.row_end(Line(line - 1)).leading_spacer;
            let start_line = if leading_spacer { line - 1 } else { line };
            let start_column = if leading_spacer {
                last_column.0
            } else {
                column
            };
            let (Ok(start_column), Ok(end_column), Ok(byte_end)) = (
                u32::try_from(start_column),
                u32::try_from(end_column),
                u32::try_from(haystack.text.len()),
            ) else {
                capacity_truncated = true;
                return ControlFlow::Break(());
            };
            haystack.map.push(ByteMap {
                byte_end,
                start_line,
                end_line: line,
                start_column,
                end_column,
            });
        }
        ControlFlow::Continue(())
    });
    haystack.search_end = haystack.text.len();
    let trailing_context = omitted_context.or_else(|| {
        (!complete_end)
            .then(|| next_context_char(term, end_line, &mut inspected_cells, max_cells))
            .flatten()
    });
    if let Some(context) = trailing_context
        && !push_unmapped_char(&mut haystack.text, &mut haystack.map, context, max_bytes)
    {
        if byte_limit_is_work {
            work_limited = true;
        } else {
            capacity_truncated = true;
        }
    }
    truncated |= capacity_truncated || work_limited;
    haystack.inspected_cells = inspected_cells;
    haystack.work_limited = work_limited;
    haystack.incomplete_start = !complete_start;
    haystack.incomplete_end = !complete_end || capacity_truncated || work_limited;
    haystack.truncated = truncated;
}

fn clamp_point<T>(term: &Term<T>, point: SearchPoint) -> SearchPoint {
    SearchPoint::new(
        point
            .line
            .clamp(term.topmost_line().0, term.bottommost_line().0),
        point.column.min(term.last_column().0),
    )
}

/// Terminator's `case_sensitive`: override the default smart-case policy
/// at search time. `Smart` keeps ripgrep/vim's smart-case
/// (insensitive until the pattern has any uppercase),
/// `Always` forces case-sensitive even for lowercase patterns,
/// `Never` forces case-insensitive even for mixed-case patterns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CaseSensitivity {
    #[default]
    Smart,
    Always,
    Never,
}

/// [`search_with`] with smart case.
pub fn search(term: &Term<EventProxy>, pattern: &str) -> Vec<SearchSpan> {
    search_with(term, pattern, CaseSensitivity::Smart)
}

/// Every match in the buffer (scrollback and screen) in reading order: the spans the find bar
/// counts for the same regex query.
///
/// It runs the find bar's exact-count scan, [`SearchCountScan`], to the end, so it searches
/// soft-wrapped logical lines as the find bar does. A match can cross a soft wrap, `^`, `$` and
/// `\b` see the logical line's edges rather than a row's, a cell with combining marks is one
/// match, and a match that ends on a wide character ends on its spacer cell. An empty query, or
/// one [`CompiledSearch::compile`] rejects, finds nothing. Like the count, the scan stops at
/// [`MAX_SEARCH_MATCHES`] matches and at a logical line too long to search exactly (see
/// [`SearchBatch::accuracy_limited`]), so a pattern that matches every cell of a large scrollback
/// cannot grow an unbounded result.
pub fn search_with(
    term: &Term<EventProxy>,
    pattern: &str,
    mode: CaseSensitivity,
) -> Vec<SearchSpan> {
    let Ok(Some(compiled)) = CompiledSearch::compile(pattern, mode) else {
        return Vec::new();
    };
    let mut count = SearchCountScan::new(
        compiled,
        SearchScanToken::capture(term, 0, 0),
        SearchPoint::new(term.topmost_line().0, 0),
    );
    while !count.complete {
        count.advance(term);
    }
    count.spans
}

/// The `display_offset` that brings a match on grid line `match_line`
/// (negative = scrollback) into view, or keeps the current one if the
/// match is already visible (no jitter while typing/cycling). When a
/// scroll is needed the match is placed ~1/3 from the top for context.
/// Pure — `hist` = scrollback lines, `screen_lines` = visible rows.
pub fn reveal_offset(match_line: i32, cur_off: usize, hist: usize, screen_lines: usize) -> usize {
    let h = hist as i64;
    let off = cur_off as i64;
    let sl = screen_lines.max(1) as i64;
    // Absolute line (0 = oldest scrollback … h+rows = newest).
    let target = h + match_line as i64;
    let top = h - off; // absolute line at the viewport's top row
    if target >= top && target < top + sl {
        return cur_off; // already on screen
    }
    let want_top = (target - sl / 3).max(0);
    (h - want_top).clamp(0, h) as usize
}

#[cfg(test)]
mod legacy_readers;

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Arc;

    use alacritty_terminal::Term;
    use alacritty_terminal::index::{Column, Line, Point};
    use alacritty_terminal::term::Config;
    use alacritty_terminal::term::cell::Flags;
    use alacritty_terminal::vte::ansi::Color;

    use crate::event::EventProxy;
    use crate::term::TermSize;

    #[test]
    fn search_uses_the_shared_wide_spacer_predicate() {
        let source = include_str!("search.rs");
        let obsolete = ["fn is_search", "_spacer("].concat();
        assert!(!source.contains(&obsolete));
        assert!(source.contains("grid_text::is_spacer(cell.flags)"));
    }

    fn empty_term(columns: usize, screen_lines: usize) -> Term<EventProxy> {
        let (tx, _rx) = crossbeam_channel::unbounded();
        Term::new(
            Config::default(),
            &TermSize {
                columns,
                screen_lines,
            },
            EventProxy::new(tx, Arc::new(|| {})),
        )
    }

    fn write_ascii(term: &mut Term<EventProxy>, line: i32, start: usize, text: &str) {
        for (offset, c) in text.chars().enumerate() {
            term.grid_mut()[Line(line)][Column(start + offset)].c = c;
        }
    }

    #[test]
    fn literal_mode_matches_valid_regex_punctuation_and_regex_keeps_fallback() {
        let mut term = empty_term(40, 4);
        write_ascii(&mut term, 0, 0, "call(x) callx call(x");
        let bounds = SearchBounds::new(SearchPoint::new(0, 0), SearchPoint::new(3, 39));
        let mut literal = CompiledSearch::compile_mode("call(x)", CaseSensitivity::Always, false)
            .unwrap()
            .unwrap();
        assert_eq!(
            literal
                .find_in_range(&term, bounds, SearchDirection::Forward, 10)
                .matches,
            [SearchSpan::new(
                SearchPoint::new(0, 0),
                SearchPoint::new(0, 6)
            )]
        );
        let mut regex = CompiledSearch::compile_mode("call(x)", CaseSensitivity::Always, true)
            .unwrap()
            .unwrap();
        assert_eq!(
            regex
                .find_in_range(&term, bounds, SearchDirection::Forward, 10)
                .matches,
            [SearchSpan::new(
                SearchPoint::new(0, 8),
                SearchPoint::new(0, 12)
            )]
        );
        let mut fallback = CompiledSearch::compile_mode("call(x", CaseSensitivity::Always, true)
            .unwrap()
            .unwrap();
        assert_eq!(
            fallback
                .find_in_range(&term, bounds, SearchDirection::Forward, 10)
                .matches
                .len(),
            2
        );
        assert!(matches!(
            CompiledSearch::compile_mode(
                &"(".repeat(MAX_SEARCH_QUERY_BYTES + 1),
                CaseSensitivity::Always,
                false
            ),
            Err(SearchCompileError::QueryTooLong { .. })
        ));
    }

    #[test]
    fn exact_count_resumes_after_match_and_work_budgets_and_reports_ordinals() {
        let mut term = empty_term(160, 40);
        for row in 0..40 {
            write_ascii(&mut term, row, 0, &"a ".repeat(80));
        }
        let compiled = CompiledSearch::compile("a", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        let token = SearchScanToken::capture(&term, 0, 0);
        let mut scan = SearchCountScan::new(compiled, token, SearchPoint::new(0, 0));
        scan.advance(&term);
        assert!(!scan.complete);
        assert!(scan.spans.len() <= 512);
        for _ in 0..200 {
            scan.advance(&term);
            if scan.complete {
                break;
            }
        }
        assert!(scan.complete && !scan.limited);
        assert_eq!(scan.spans.len(), 3200);
        assert_eq!(
            scan.position(Some(SearchSpan::new(
                SearchPoint::new(1, 4),
                SearchPoint::new(1, 4)
            ))),
            83
        );
        assert_eq!(scan.position(None), 0);
        let empty = CompiledSearch::compile("zzz", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        let mut scan = SearchCountScan::new(empty, token, SearchPoint::new(0, 0));
        for _ in 0..200 {
            scan.advance(&term);
            if scan.complete {
                break;
            }
        }
        assert!(scan.complete && !scan.limited);
        assert!(scan.spans.is_empty());
    }

    #[test]
    fn review_regression_count_ordinals_compare_complete_combining_spans() {
        let mut term = empty_term(10, 1);
        write_ascii(&mut term, 0, 0, "ab");
        term.grid_mut()[Line(0)][Column(0)].push_zerowidth('\u{0301}');
        let compiled = CompiledSearch::compile("a|\u{0301}b", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        let token = SearchScanToken::capture(&term, 0, 0);
        let mut scan = SearchCountScan::new(compiled, token, SearchPoint::new(0, 0));
        scan.advance(&term);
        assert!(scan.complete && !scan.limited);
        assert_eq!(
            scan.spans,
            vec![
                SearchSpan::new(SearchPoint::new(0, 0), SearchPoint::new(0, 0)),
                SearchSpan::new(SearchPoint::new(0, 0), SearchPoint::new(0, 1)),
            ]
        );
        assert_eq!(scan.position(Some(scan.spans[0])), 1);
        assert_eq!(scan.position(Some(scan.spans[1])), 2);
        assert_eq!(
            scan.position(Some(SearchSpan::new(
                SearchPoint::new(0, 0),
                SearchPoint::new(0, 2)
            ))),
            0
        );
    }

    fn card_cell(term: &mut Term<EventProxy>, line: i32, col: usize, count: usize) {
        let cell = &mut term.grid_mut()[Line(line)][Column(col)];
        cell.c = kettle_vt::placeholder::PLACEHOLDER;
        for _ in 0..count {
            cell.push_zerowidth('\u{0305}');
        }
    }

    #[test]
    fn card_text_search_preserves_spaces_and_terminal_columns_in_both_directions() {
        let mut term = empty_term(3, 1);
        write_ascii(&mut term, 0, 0, "a b");
        card_cell(&mut term, 0, 1, 8);
        let bounds = SearchBounds::new(SearchPoint::new(0, 0), SearchPoint::new(0, 2));
        for (pattern, expected) in [
            ("a b", vec![SearchSpan::new(bounds.start, bounds.end)]),
            (
                " ",
                vec![SearchSpan::new(
                    SearchPoint::new(0, 1),
                    SearchPoint::new(0, 1),
                )],
            ),
            ("ab", vec![]),
            ("\u{10eeee}", vec![]),
            ("\u{0305}", vec![]),
        ] {
            let mut search = CompiledSearch::compile(pattern, CaseSensitivity::Always)
                .unwrap()
                .unwrap();
            let forward = search.find_in_range(&term, bounds, SearchDirection::Forward, 4);
            let reverse = search.find_in_range(
                &term,
                SearchBounds::new(bounds.end, bounds.start),
                SearchDirection::Reverse,
                4,
            );
            assert_eq!(forward.matches, expected, "forward {pattern:?}");
            assert_eq!(reverse.matches, expected, "reverse {pattern:?}");
        }
    }

    #[test]
    fn card_text_search_normalizes_a_large_marker_without_spending_grapheme_bytes() {
        let mut term = empty_term(3, 1);
        write_ascii(&mut term, 0, 0, "a b");
        card_cell(&mut term, 0, 1, MAX_SEARCH_MATERIALIZED_BYTES);
        let mut search = CompiledSearch::compile("a b", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        let bounds = SearchBounds::new(SearchPoint::new(0, 0), SearchPoint::new(0, 2));
        let batch = search.find_in_range(&term, bounds, SearchDirection::Forward, 4);
        assert_eq!(batch.matches, [SearchSpan::new(bounds.start, bounds.end)]);
        assert!(!batch.accuracy_limited);
        assert!(!batch.truncated);
    }

    #[test]
    fn card_text_search_retains_an_ordinary_four_mark_kitty_cluster() {
        let mut term = empty_term(1, 1);
        card_cell(&mut term, 0, 0, 4);
        let pattern = format!(
            "{}{}",
            kettle_vt::placeholder::PLACEHOLDER,
            "\u{0305}".repeat(4)
        );
        let mut search = CompiledSearch::compile(&pattern, CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        let point = SearchPoint::new(0, 0);
        let batch = search.find_in_range(
            &term,
            SearchBounds::new(point, point),
            SearchDirection::Forward,
            2,
        );
        assert_eq!(batch.matches, [SearchSpan::new(point, point)]);
    }

    #[test]
    fn compiled_search_maps_base_and_combining_marks_in_both_directions() {
        let mut term = empty_term(4, 1);
        term.grid_mut()[Line(0)][Column(0)].c = 'e';
        term.grid_mut()[Line(0)][Column(0)].push_zerowidth('\u{0301}');
        term.grid_mut()[Line(0)][Column(1)].c = 'x';
        let forward = SearchBounds::new(SearchPoint::new(0, 0), SearchPoint::new(0, 1));
        let reverse = SearchBounds::new(forward.end, forward.start);
        for pattern in ["e", "\u{0301}", "e\u{0301}x"] {
            let mut search = CompiledSearch::compile(pattern, CaseSensitivity::Always)
                .unwrap()
                .unwrap();
            let found = search.find_in_range(&term, forward, SearchDirection::Forward, 4);
            assert_eq!(found.matches.len(), 1, "forward pattern {pattern:?}");
            let backward = search.find_in_range(&term, reverse, SearchDirection::Reverse, 4);
            assert_eq!(
                backward.matches, found.matches,
                "reverse pattern {pattern:?}"
            );
        }
    }

    #[test]
    fn forward_regex_budget_resumes_without_losing_matches() {
        let mut term = empty_term(512, 1);
        write_ascii(&mut term, 0, 0, &"a".repeat(512));
        for first_col in [0, 500] {
            for pattern in [r"(?:aa)*z|a", r"(?:aa)*z|a|\b", r"\b|(?:aa)*z|a"] {
                let mut search = CompiledSearch::compile(pattern, CaseSensitivity::Always)
                    .unwrap()
                    .unwrap();
                search.regex_budget = 64 * 1024;
                let mut bounds =
                    SearchBounds::new(SearchPoint::new(0, first_col), SearchPoint::new(0, 511));
                let mut found = Vec::new();
                let mut yields = 0;
                loop {
                    search.set_scan_token(SearchScanToken::capture(&term, 1, 1));
                    let batch = search.find_in_range(&term, bounds, SearchDirection::Forward, 512);
                    assert!(!batch.accuracy_limited);
                    found.extend(batch.matches);
                    if let Some(next) = batch.continuation {
                        bounds.start = next;
                        yields += 1;
                        assert!(yields < 16, "forward enumeration did not advance");
                    } else {
                        assert!(
                            yields > 0,
                            "forward enumeration bypassed the regex work budget"
                        );
                        assert_eq!(
                            found,
                            (first_col.max(usize::from(pattern.starts_with(r"\b")))..512)
                                .map(|col| {
                                    let point = SearchPoint::new(0, col);
                                    SearchSpan::new(point, point)
                                })
                                .collect::<Vec<_>>()
                        );
                        break;
                    }
                }
            }
        }
    }

    #[test]
    fn reverse_regex_budget_resumes_without_losing_rightmost_matches() {
        let mut term = empty_term(512, 1);
        write_ascii(&mut term, 0, 0, &"a".repeat(512));
        let low = SearchPoint::new(0, 0);
        let high = SearchPoint::new(0, 511);
        for pattern in [r"(?:aa)*z|a", r"(?:aa)*z|a|\b", r"\b|(?:aa)*z|a"] {
            let mut search = CompiledSearch::compile(pattern, CaseSensitivity::Always)
                .unwrap()
                .unwrap();
            search.regex_budget = 64 * 1024;
            let mut bounds = SearchBounds::new(high, low);
            let mut yields = 0;
            loop {
                search.set_scan_token(SearchScanToken::capture(&term, 1, 1));
                let limit = if yields == 0 { 1 } else { 512 };
                let batch = search.find_in_range(&term, bounds, SearchDirection::Reverse, limit);
                assert!(!batch.accuracy_limited);
                if let Some(next) = batch.continuation {
                    assert!(batch.matches.is_empty());
                    assert_eq!(next, high);
                    bounds.start = next;
                    yields += 1;
                    assert!(yields < 16, "reverse enumeration did not advance");
                } else {
                    assert!(yields > 0, "regex enumeration bypassed the work budget");
                    assert_eq!(
                        batch.matches,
                        (usize::from(pattern.starts_with(r"\b"))..512)
                            .rev()
                            .map(|col| {
                                let point = SearchPoint::new(0, col);
                                SearchSpan::new(point, point)
                            })
                            .collect::<Vec<_>>()
                    );
                    break;
                }
            }
        }
    }

    #[test]
    fn forward_scan_token_change_restarts_after_unrelated_output() {
        let mut term = empty_term(512, 2);
        write_ascii(&mut term, 0, 0, &"a".repeat(512));
        write_ascii(&mut term, 1, 0, "before");
        let mut search = CompiledSearch::compile(r"(?:aa)*z|a", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        search.regex_budget = 64 * 1024;
        let bounds = SearchBounds::new(SearchPoint::new(0, 0), SearchPoint::new(0, 511));
        search.set_scan_token(SearchScanToken::capture(&term, 1, 1));
        let highlights = search.find_in_range(&term, bounds, SearchDirection::Forward, 512);
        assert_eq!(highlights.continuation, Some(bounds.start));
        assert!(!highlights.matches.is_empty());
        assert!(highlights.matches.len() < 512);

        // The UI clears highlights and focus on any output generation change,
        // even when the logical line and the nearby scan's bounds are unchanged.
        write_ascii(&mut term, 1, 0, "after ");
        search.set_scan_token(SearchScanToken::capture(&term, 1, 2));
        let nearby = search.find_in_range(&term, bounds, SearchDirection::Forward, 1);
        assert_eq!(
            nearby.matches,
            [SearchSpan::new(bounds.start, bounds.start)]
        );
    }

    #[test]
    fn forward_regex_resume_restarts_after_terminal_text_changes() {
        let mut term = empty_term(512, 1);
        write_ascii(&mut term, 0, 0, &"a".repeat(512));
        let mut search = CompiledSearch::compile(r"(?:aa)*z|a", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        search.regex_budget = 64 * 1024;
        let bounds = SearchBounds::new(SearchPoint::new(0, 0), SearchPoint::new(0, 511));
        let first = search.find_in_range(&term, bounds, SearchDirection::Forward, 512);
        assert_eq!(first.continuation, Some(bounds.start));
        write_ascii(&mut term, 0, 0, &"b".repeat(512));
        let resumed = search.find_in_range(&term, bounds, SearchDirection::Forward, 512);
        assert!(resumed.exhausted);
        assert!(resumed.matches.is_empty());
        assert_eq!(resumed.continuation, None);
    }

    #[test]
    fn reverse_regex_resume_restarts_after_terminal_text_changes() {
        let mut term = empty_term(512, 1);
        write_ascii(&mut term, 0, 0, &"a".repeat(512));
        let mut search = CompiledSearch::compile(r"(?:aa)*z|a", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        search.regex_budget = 64 * 1024;
        let bounds = SearchBounds::new(SearchPoint::new(0, 511), SearchPoint::new(0, 0));
        let first = search.find_in_range(&term, bounds, SearchDirection::Reverse, 1);
        assert_eq!(first.continuation, Some(bounds.start));
        write_ascii(&mut term, 0, 0, &"b".repeat(512));
        let resumed = search.find_in_range(&term, bounds, SearchDirection::Reverse, 1);
        assert!(resumed.exhausted);
        assert!(resumed.matches.is_empty());
        assert_eq!(resumed.continuation, None);
    }

    #[test]
    fn reverse_match_cap_counts_terminal_cells_not_combining_scalars() {
        let mut term = empty_term(2, 1);
        term.grid_mut()[Line(0)][Column(0)].c = 'a';
        term.grid_mut()[Line(0)][Column(1)].c = 'e';
        for mark in ['\u{0301}', '\u{0302}', '\u{0303}', '\u{0304}'] {
            term.grid_mut()[Line(0)][Column(1)].push_zerowidth(mark);
        }
        let mut search = CompiledSearch::compile(".", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        let batch = search.find_in_range(
            &term,
            SearchBounds::new(SearchPoint::new(0, 1), SearchPoint::new(0, 0)),
            SearchDirection::Reverse,
            2,
        );
        assert_eq!(
            batch.matches,
            vec![
                SearchSpan::new(SearchPoint::new(0, 1), SearchPoint::new(0, 1)),
                SearchSpan::new(SearchPoint::new(0, 0), SearchPoint::new(0, 0)),
            ]
        );
        assert!(!batch.accuracy_limited);
    }

    #[test]
    fn compiled_search_supports_unicode_word_boundaries() {
        let mut term = empty_term(6, 1);
        term.grid_mut()[Line(0)][Column(1)].c = '\u{03b2}';
        let bounds = SearchBounds::new(SearchPoint::new(0, 0), SearchPoint::new(0, 5));
        let mut search = CompiledSearch::compile(r"\b\u{03b2}\b", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        let forward = search.find_in_range(&term, bounds, SearchDirection::Forward, 4);
        assert_eq!(
            forward.matches,
            vec![SearchSpan::new(
                SearchPoint::new(0, 1),
                SearchPoint::new(0, 1)
            )]
        );
        assert_eq!(
            search
                .find_in_range(
                    &term,
                    SearchBounds::new(bounds.end, bounds.start),
                    SearchDirection::Reverse,
                    4,
                )
                .matches,
            forward.matches
        );
    }

    #[test]
    fn strict_compiler_distinguishes_empty_invalid_and_too_long() {
        assert!(
            CompiledSearch::compile("", CaseSensitivity::Smart)
                .unwrap()
                .is_none()
        );
        // `(` compiles as the literal `(` the user sees on screen; see
        // `an_unparseable_query_falls_back_to_a_literal_search`. The escaped
        // retry is still fallible, so InvalidRegex remains for a pattern that
        // fails even when escaped. Ordinary text never gets that error.
        assert!(
            matches!(
                CompiledSearch::compile("(", CaseSensitivity::Smart),
                Ok(Some(_))
            ),
            "an unparseable pattern falls back to a literal instead of erroring"
        );

        let oversized = "x".repeat(MAX_SEARCH_QUERY_BYTES + 1);
        let error = CompiledSearch::compile(&oversized, CaseSensitivity::Smart).unwrap_err();
        assert_eq!(
            error,
            SearchCompileError::QueryTooLong {
                bytes: MAX_SEARCH_QUERY_BYTES + 1,
                max_bytes: MAX_SEARCH_QUERY_BYTES,
            }
        );
        assert!(!error.to_string().contains(&oversized));
        assert!(error.to_string().len() < 96);

        assert_eq!(
            CompiledSearch::compile(r"(?:\w?){10}\P{Letter}\b", CaseSensitivity::Always)
                .unwrap_err(),
            SearchCompileError::PatternTooComplex
        );
        assert!(
            CompiledSearch::compile(r"\pL{8}", CaseSensitivity::Always)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn signed_search_points_round_trip_scrollback_coordinates() {
        let point = SearchPoint::new(-42, 7);
        assert_eq!(SearchPoint::from(Point::from(point)), point);
    }

    #[test]
    fn compiled_search_returns_real_negative_history_coordinates() {
        let mut term = empty_term(12, 2);
        write_ascii(&mut term, 0, 1, "history");
        term.grid_mut().scroll_up::<Color>(&(Line(0)..Line(2)), 1);
        assert_eq!(term.grid().history_size(), 1);

        let mut search = CompiledSearch::compile("history", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        let batch = search.find_in_range(
            &term,
            SearchBounds::new(SearchPoint::new(-1, 0), SearchPoint::new(1, 11)),
            SearchDirection::Forward,
            4,
        );
        assert_eq!(
            batch.matches,
            vec![SearchSpan::new(
                SearchPoint::new(-1, 1),
                SearchPoint::new(-1, 7)
            )]
        );
    }

    #[test]
    fn logical_line_expansion_is_physically_bounded() {
        let mut term = empty_term(2, 300);
        for line in 0..299 {
            term.grid_mut()[Line(line)][Column(1)]
                .flags
                .insert(Flags::WRAPLINE);
        }
        let (right, right_truncated) =
            bounded_line_search_right(&term, SearchPoint::new(0, 1), 256);
        assert_eq!(right, SearchPoint::new(256, 1));
        assert!(right_truncated);

        let (left, left_truncated) = bounded_line_search_left(&term, SearchPoint::new(299, 0), 256);
        assert_eq!(left, SearchPoint::new(43, 0));
        assert!(left_truncated);

        let (clamped_right, _) =
            bounded_line_search_right(&term, SearchPoint::new(i32::MAX, usize::MAX), 1);
        assert_eq!(clamped_right, SearchPoint::new(299, 1));
        let (clamped_left, _) =
            bounded_line_search_left(&term, SearchPoint::new(i32::MIN, usize::MAX), 1);
        assert_eq!(clamped_left, SearchPoint::new(0, 0));
    }

    #[test]
    fn operation_budget_resumes_without_skipping_in_both_directions() {
        let mut term = empty_term(1, 600);
        term.grid_mut()[Line(0)][Column(0)].c = 'a';
        term.grid_mut()[Line(599)][Column(0)].c = 'z';
        let low = SearchPoint::new(0, 0);
        let high = SearchPoint::new(599, 0);

        let mut forward = CompiledSearch::compile("z", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        let first_outcome = forward.find_next(&term, low, SearchDirection::Forward, false);
        assert_eq!(first_outcome.span, None);
        assert_eq!(first_outcome.continuation, Some(SearchPoint::new(256, 0)));
        assert!(!first_outcome.accuracy_limited);

        let mut cursor = low;
        let mut continuations = Vec::new();
        let mut matches = Vec::new();
        loop {
            let batch = forward.find_in_range(
                &term,
                SearchBounds::new(cursor, high),
                SearchDirection::Forward,
                8,
            );
            assert!(!batch.accuracy_limited);
            matches.extend(batch.matches);
            if let Some(next) = batch.continuation {
                continuations.push(next);
                cursor = next;
            } else {
                assert!(batch.exhausted);
                break;
            }
        }
        assert_eq!(
            continuations,
            vec![SearchPoint::new(256, 0), SearchPoint::new(512, 0)]
        );
        assert_eq!(
            matches,
            vec![SearchSpan::new(
                SearchPoint::new(599, 0),
                SearchPoint::new(599, 0)
            )]
        );

        let mut reverse = CompiledSearch::compile("a", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        cursor = high;
        continuations.clear();
        matches.clear();
        loop {
            let batch = reverse.find_in_range(
                &term,
                SearchBounds::new(cursor, low),
                SearchDirection::Reverse,
                8,
            );
            assert!(!batch.accuracy_limited);
            matches.extend(batch.matches);
            if let Some(next) = batch.continuation {
                continuations.push(next);
                cursor = next;
            } else {
                assert!(batch.exhausted);
                break;
            }
        }
        assert_eq!(
            continuations,
            vec![SearchPoint::new(343, 0), SearchPoint::new(87, 0)]
        );
        assert_eq!(
            matches,
            vec![SearchSpan::new(
                SearchPoint::new(0, 0),
                SearchPoint::new(0, 0)
            )]
        );
    }

    #[test]
    fn work_yield_never_splits_a_complete_soft_wrapped_line() {
        let mut forward_term = empty_term(1, 258);
        forward_term.grid_mut()[Line(256)][Column(0)].c = 'a';
        forward_term.grid_mut()[Line(256)][Column(0)]
            .flags
            .insert(Flags::WRAPLINE);
        forward_term.grid_mut()[Line(257)][Column(0)].c = 'b';
        let mut forward = CompiledSearch::compile("ab", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        let first = forward.find_in_range(
            &forward_term,
            SearchBounds::new(SearchPoint::new(0, 0), SearchPoint::new(257, 0)),
            SearchDirection::Forward,
            2,
        );
        assert_eq!(first.continuation, Some(SearchPoint::new(256, 0)));
        assert!(!first.accuracy_limited);
        let resumed = forward.find_in_range(
            &forward_term,
            SearchBounds::new(first.continuation.unwrap(), SearchPoint::new(257, 0)),
            SearchDirection::Forward,
            2,
        );
        assert_eq!(
            resumed.matches,
            vec![SearchSpan::new(
                SearchPoint::new(256, 0),
                SearchPoint::new(257, 0)
            )]
        );
        assert!(!resumed.accuracy_limited);

        let mut reverse_term = empty_term(1, 258);
        reverse_term.grid_mut()[Line(0)][Column(0)].c = 'a';
        reverse_term.grid_mut()[Line(0)][Column(0)]
            .flags
            .insert(Flags::WRAPLINE);
        reverse_term.grid_mut()[Line(1)][Column(0)].c = 'b';
        let mut reverse = CompiledSearch::compile("ab", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        let first = reverse.find_in_range(
            &reverse_term,
            SearchBounds::new(SearchPoint::new(257, 0), SearchPoint::new(0, 0)),
            SearchDirection::Reverse,
            2,
        );
        assert_eq!(first.continuation, Some(SearchPoint::new(1, 0)));
        assert!(!first.accuracy_limited);
        let resumed = reverse.find_in_range(
            &reverse_term,
            SearchBounds::new(first.continuation.unwrap(), SearchPoint::new(0, 0)),
            SearchDirection::Reverse,
            2,
        );
        assert_eq!(
            resumed.matches,
            vec![SearchSpan::new(
                SearchPoint::new(0, 0),
                SearchPoint::new(1, 0)
            )]
        );
        assert!(!resumed.accuracy_limited);
    }

    #[test]
    fn byte_budget_resumes_an_ordinary_4k_sized_projection() {
        let mut term = empty_term(480, 216);
        term.grid_mut()[Line(0)][Column(0)].c = 'a';
        term.grid_mut()[Line(215)][Column(479)].c = 'z';
        let low = SearchPoint::new(0, 0);
        let high = SearchPoint::new(215, 479);

        let mut forward = CompiledSearch::compile("z", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        let first = forward.find_in_range(
            &term,
            SearchBounds::new(low, high),
            SearchDirection::Forward,
            2,
        );
        assert_eq!(first.continuation, Some(SearchPoint::new(136, 0)));
        assert!(!first.accuracy_limited);
        let resumed = forward.find_in_range(
            &term,
            SearchBounds::new(first.continuation.unwrap(), high),
            SearchDirection::Forward,
            2,
        );
        assert_eq!(resumed.matches[0].start, SearchPoint::new(215, 479));

        let mut reverse = CompiledSearch::compile("a", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        let first = reverse.find_in_range(
            &term,
            SearchBounds::new(high, low),
            SearchDirection::Reverse,
            2,
        );
        assert_eq!(first.continuation, Some(SearchPoint::new(79, 479)));
        assert!(!first.accuracy_limited);
        let resumed = reverse.find_in_range(
            &term,
            SearchBounds::new(first.continuation.unwrap(), low),
            SearchDirection::Reverse,
            2,
        );
        assert_eq!(resumed.matches[0].start, SearchPoint::new(0, 0));
    }

    #[test]
    fn oversized_combining_cell_is_atomic_and_blocks_later_rows() {
        let columns = MAX_SEARCH_MATERIALIZED_BYTES;
        let mut term = empty_term(columns, 2);
        let final_column = columns - 1;
        term.grid_mut()[Line(0)][Column(final_column)].c = 'e';
        term.grid_mut()[Line(0)][Column(final_column)].push_zerowidth('\u{0301}');
        term.grid_mut()[Line(1)][Column(0)].c = 'z';

        let mut haystack = SearchHaystack::default();
        materialize_chunk(
            &term,
            0,
            0,
            MaterializationLimits {
                bytes: MAX_SEARCH_MATERIALIZED_BYTES,
                cells: MAX_SEARCH_MATERIALIZED_CELLS,
            },
            &mut haystack,
        );
        assert!(haystack.truncated);
        assert!(!haystack.work_limited);
        assert_eq!(haystack.search_end, final_column);
        assert!(!haystack.text[..haystack.search_end].contains('e'));

        let mut search = CompiledSearch::compile("z", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        let batch = search.find_in_range(
            &term,
            SearchBounds::new(SearchPoint::new(0, 0), SearchPoint::new(1, final_column)),
            SearchDirection::Forward,
            2,
        );
        assert!(batch.matches.is_empty());
        assert!(batch.accuracy_limited);
        assert!(!batch.exhausted);
        assert_eq!(batch.continuation, None);
    }

    #[test]
    fn compiled_search_honors_all_case_modes() {
        let mut term = empty_term(11, 1);
        write_ascii(&mut term, 0, 0, "ERROR error");
        let bounds = SearchBounds::new(SearchPoint::new(0, 0), SearchPoint::new(0, 10));

        let mut sensitive = CompiledSearch::compile("error", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        let matches = sensitive
            .find_in_range(&term, bounds, SearchDirection::Forward, 4)
            .matches;
        assert_eq!(
            matches,
            vec![SearchSpan::new(
                SearchPoint::new(0, 6),
                SearchPoint::new(0, 10)
            )]
        );

        let mut insensitive = CompiledSearch::compile("Error", CaseSensitivity::Never)
            .unwrap()
            .unwrap();
        let matches = insensitive
            .find_in_range(&term, bounds, SearchDirection::Forward, 4)
            .matches;
        assert_eq!(matches.len(), 2);
        assert_eq!(matches[0].start, SearchPoint::new(0, 0));

        let mut smart = CompiledSearch::compile("error", CaseSensitivity::Smart)
            .unwrap()
            .unwrap();
        assert_eq!(
            smart
                .find_in_range(&term, bounds, SearchDirection::Forward, 4)
                .matches
                .len(),
            2
        );
    }

    #[test]
    fn navigation_is_directional_and_wrap_is_explicit() {
        let mut term = empty_term(12, 1);
        write_ascii(&mut term, 0, 0, "one");
        write_ascii(&mut term, 0, 7, "one");
        let mut search = CompiledSearch::compile("one", CaseSensitivity::Always)
            .unwrap()
            .unwrap();

        let next = search.find_next(
            &term,
            SearchPoint::new(0, 4),
            SearchDirection::Forward,
            false,
        );
        assert_eq!(next.span.unwrap().start, SearchPoint::new(0, 7));
        assert!(!next.wrapped);

        let previous = search.find_next(
            &term,
            SearchPoint::new(0, 6),
            SearchDirection::Reverse,
            false,
        );
        assert_eq!(previous.span.unwrap().start, SearchPoint::new(0, 0));
        assert!(!previous.wrapped);

        let edge = SearchPoint::new(0, 11);
        assert_eq!(
            search.find_next(&term, edge, SearchDirection::Forward, false),
            SearchOutcome {
                span: None,
                wrapped: false,
                accuracy_limited: false,
                continuation: None,
            }
        );
        let wrapped = search.find_next(&term, edge, SearchDirection::Forward, true);
        assert_eq!(wrapped.span.unwrap().start, SearchPoint::new(0, 0));
        assert!(wrapped.wrapped);

        let reverse = search.find_in_range(
            &term,
            SearchBounds::new(SearchPoint::new(0, 11), SearchPoint::new(0, 0)),
            SearchDirection::Reverse,
            4,
        );
        assert_eq!(
            reverse
                .matches
                .iter()
                .map(|m| m.start.column)
                .collect::<Vec<_>>(),
            vec![7, 0]
        );
    }

    #[test]
    fn search_crosses_soft_wrap_but_not_hard_line_break() {
        let mut term = empty_term(3, 2);
        write_ascii(&mut term, 0, 0, "abc");
        write_ascii(&mut term, 1, 0, "def");
        term.grid_mut()[Line(0)][Column(2)]
            .flags
            .insert(Flags::WRAPLINE);
        let bounds = SearchBounds::new(SearchPoint::new(0, 0), SearchPoint::new(1, 2));
        let mut search = CompiledSearch::compile("cde", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        assert_eq!(
            search
                .find_in_range(&term, bounds, SearchDirection::Forward, 4)
                .matches,
            vec![SearchSpan::new(
                SearchPoint::new(0, 2),
                SearchPoint::new(1, 1)
            )]
        );

        term.grid_mut()[Line(0)][Column(2)]
            .flags
            .remove(Flags::WRAPLINE);
        assert!(
            search
                .find_in_range(&term, bounds, SearchDirection::Forward, 4)
                .matches
                .is_empty()
        );
    }

    #[test]
    fn range_edges_do_not_create_false_regex_anchors() {
        let mut term = empty_term(8, 2);
        write_ascii(&mut term, 0, 0, "xfoobar");
        let midline = SearchBounds::new(SearchPoint::new(0, 1), SearchPoint::new(0, 3));

        let mut start_anchor = CompiledSearch::compile("^foo", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        assert!(
            start_anchor
                .find_in_range(&term, midline, SearchDirection::Forward, 4)
                .matches
                .is_empty()
        );
        let mut end_anchor = CompiledSearch::compile("foo$", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        assert!(
            end_anchor
                .find_in_range(&term, midline, SearchDirection::Forward, 4)
                .matches
                .is_empty()
        );

        write_ascii(&mut term, 0, 0, "xxxxxxxr");
        write_ascii(&mut term, 1, 0, "abc");
        term.grid_mut()[Line(0)][Column(7)]
            .flags
            .insert(Flags::WRAPLINE);
        let second_row = SearchBounds::new(SearchPoint::new(1, 0), SearchPoint::new(1, 7));
        let mut false_soft_anchor = CompiledSearch::compile("^abc", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        assert!(
            false_soft_anchor
                .find_in_range(&term, second_row, SearchDirection::Forward, 4)
                .matches
                .is_empty()
        );

        let mut crossing = CompiledSearch::compile("rabc", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        let forward = crossing.find_in_range(&term, second_row, SearchDirection::Forward, 4);
        assert_eq!(forward.matches.len(), 1);
        assert_eq!(forward.matches[0].start, SearchPoint::new(0, 7));
        let reverse = crossing.find_in_range(
            &term,
            SearchBounds::new(second_row.end, second_row.start),
            SearchDirection::Reverse,
            4,
        );
        assert_eq!(reverse.matches, forward.matches);
    }

    #[test]
    fn pathological_soft_wrap_splits_never_report_partial_matches() {
        let mut term = empty_term(1, 600);
        for line in 0..600 {
            term.grid_mut()[Line(line)][Column(0)].c = 'x';
            if line < 599 {
                term.grid_mut()[Line(line)][Column(0)]
                    .flags
                    .insert(Flags::WRAPLINE);
            }
        }
        let bounds = SearchBounds::new(SearchPoint::new(0, 0), SearchPoint::new(599, 0));
        for pattern in ["x+", "^x+", "x+$", "^x+$"] {
            let mut search = CompiledSearch::compile(pattern, CaseSensitivity::Always)
                .unwrap()
                .unwrap();
            let batch = search.find_in_range(&term, bounds, SearchDirection::Forward, 8);
            assert!(batch.matches.is_empty(), "partial match for {pattern:?}");
            assert!(batch.truncated);
            assert!(!batch.exhausted);
            let reverse = search.find_in_range(
                &term,
                SearchBounds::new(bounds.end, bounds.start),
                SearchDirection::Reverse,
                8,
            );
            assert!(
                reverse.matches.is_empty(),
                "reverse partial match for {pattern:?}"
            );
            assert!(reverse.accuracy_limited);
        }
        let mut navigation = CompiledSearch::compile("x+", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        let outcome = navigation.find_next(&term, bounds.start, SearchDirection::Forward, true);
        assert!(outcome.span.is_none());
        assert!(outcome.accuracy_limited);
        assert!(!outcome.wrapped);

        let mut literal = CompiledSearch::compile("x", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        let batch = literal.find_in_range(&term, bounds, SearchDirection::Forward, 8);
        assert!(batch.matches.is_empty());
        assert!(batch.truncated);
    }

    #[test]
    fn truncated_greedy_matches_preserve_only_complete_lines() {
        let mut term = empty_term(2, 302);
        for line in 1..=300 {
            write_ascii(&mut term, line, 0, "xx");
            if line < 300 {
                term.grid_mut()[Line(line)][Column(1)]
                    .flags
                    .insert(Flags::WRAPLINE);
            }
        }
        for line in [0, 1, 299, 301] {
            write_ascii(&mut term, line, 0, "ab");
        }
        write_ascii(&mut term, 300, 0, "xb");
        let low = SearchPoint::new(0, 0);
        let high = SearchPoint::new(301, 1);
        for (direction, bounds, complete_line) in [
            (SearchDirection::Forward, SearchBounds::new(low, high), 0),
            (SearchDirection::Reverse, SearchBounds::new(high, low), 301),
        ] {
            let mut search = CompiledSearch::compile("a.*b", CaseSensitivity::Always)
                .unwrap()
                .unwrap();
            let batch = search.find_in_range(&term, bounds, direction, 8);
            assert_eq!(
                batch.matches,
                [SearchSpan::new(
                    SearchPoint::new(complete_line, 0),
                    SearchPoint::new(complete_line, 1),
                )]
            );
            assert!(batch.accuracy_limited);
            assert!(batch.truncated);
            assert!(!batch.exhausted);
            assert_eq!(batch.continuation, None);
        }
    }

    #[test]
    fn variation_selector_zwj_and_wide_cells_search_both_directions() {
        let mut term = empty_term(5, 1);
        term.grid_mut()[Line(0)][Column(0)].c = '\u{2764}';
        term.grid_mut()[Line(0)][Column(0)].push_zerowidth('\u{fe0f}');
        term.grid_mut()[Line(0)][Column(0)].push_zerowidth('\u{200d}');
        term.grid_mut()[Line(0)][Column(1)].c = '\u{1f525}';
        term.grid_mut()[Line(0)][Column(1)]
            .flags
            .insert(Flags::WIDE_CHAR);
        term.grid_mut()[Line(0)][Column(2)]
            .flags
            .insert(Flags::WIDE_CHAR_SPACER);

        let mut search =
            CompiledSearch::compile("\u{2764}\u{fe0f}\u{200d}\u{1f525}", CaseSensitivity::Always)
                .unwrap()
                .unwrap();
        let forward = search.find_in_range(
            &term,
            SearchBounds::new(SearchPoint::new(0, 0), SearchPoint::new(0, 4)),
            SearchDirection::Forward,
            2,
        );
        assert_eq!(forward.matches.len(), 1);
        assert_eq!(forward.matches[0].start, SearchPoint::new(0, 0));
        assert_eq!(forward.matches[0].end, SearchPoint::new(0, 2));

        let reverse = search.find_in_range(
            &term,
            SearchBounds::new(SearchPoint::new(0, 4), SearchPoint::new(0, 0)),
            SearchDirection::Reverse,
            2,
        );
        assert_eq!(reverse.matches, forward.matches);
    }

    #[test]
    fn wrapped_wide_glyph_span_includes_its_leading_spacer() {
        let mut term = empty_term(4, 2);
        write_ascii(&mut term, 0, 0, "xxx ");
        term.grid_mut()[Line(0)][Column(3)]
            .flags
            .insert(Flags::LEADING_WIDE_CHAR_SPACER | Flags::WRAPLINE);
        term.grid_mut()[Line(1)][Column(0)].c = '\u{1f987}';
        term.grid_mut()[Line(1)][Column(0)]
            .flags
            .insert(Flags::WIDE_CHAR);
        term.grid_mut()[Line(1)][Column(1)]
            .flags
            .insert(Flags::WIDE_CHAR_SPACER);
        term.grid_mut()[Line(1)][Column(2)].c = 'x';

        let expected = vec![SearchSpan::new(
            SearchPoint::new(0, 3),
            SearchPoint::new(1, 2),
        )];
        let mut search = CompiledSearch::compile("\u{1f987}x", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        let bounds = SearchBounds::new(SearchPoint::new(0, 0), SearchPoint::new(1, 3));
        assert_eq!(
            search
                .find_in_range(&term, bounds, SearchDirection::Forward, 2)
                .matches,
            expected
        );
        assert_eq!(
            search
                .find_in_range(
                    &term,
                    SearchBounds::new(bounds.end, bounds.start),
                    SearchDirection::Reverse,
                    2,
                )
                .matches,
            expected
        );
    }

    #[test]
    fn bounded_scan_caps_materialization_and_can_cancel() {
        let mut term = empty_term(32, 1);
        write_ascii(&mut term, 0, 0, &"x".repeat(32));
        let bounds = SearchBounds::new(SearchPoint::new(0, 0), SearchPoint::new(0, 31));
        let mut search = CompiledSearch::compile("x", CaseSensitivity::Always)
            .unwrap()
            .unwrap();

        let limited = search.find_in_range(&term, bounds, SearchDirection::Forward, 3);
        assert_eq!(limited.matches.len(), 3);
        assert!(limited.truncated);
        assert!(!limited.exhausted);

        let zero = search.find_in_range(&term, bounds, SearchDirection::Forward, 0);
        assert!(zero.matches.is_empty());
        assert!(zero.truncated);

        let cancelled =
            search
                .find_in_range_while(&term, bounds, SearchDirection::Forward, usize::MAX, || true);
        assert!(cancelled.cancelled);
        assert!(cancelled.matches.is_empty());
    }

    #[test]
    fn compiled_search_suppresses_empty_regex_matches() {
        let mut term = empty_term(7, 1);
        write_ascii(&mut term, 0, 0, "  aaa  ");
        let mut search = CompiledSearch::compile("a*", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        let batch = search.find_in_range(
            &term,
            SearchBounds::new(SearchPoint::new(0, 0), SearchPoint::new(0, 6)),
            SearchDirection::Forward,
            16,
        );
        assert_eq!(
            batch.matches,
            vec![SearchSpan::new(
                SearchPoint::new(0, 2),
                SearchPoint::new(0, 4)
            )]
        );
    }

    #[test]
    fn nullable_regexes_keep_leftmost_first_semantics_without_rescanning() {
        let mut term = empty_term(2, 1);
        write_ascii(&mut term, 0, 0, "xx");
        let bounds = SearchBounds::new(SearchPoint::new(0, 0), SearchPoint::new(0, 1));

        // The empty `a*` alternative wins at each position, so the UI-level zero-width filter
        // intentionally leaves no highlight instead of attempting an expensive alternate search.
        let mut shadowed = CompiledSearch::compile("a*|x", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        assert!(
            shadowed
                .find_in_range(&term, bounds, SearchDirection::Forward, 4)
                .matches
                .is_empty()
        );

        // A context-only zero-width result must not terminate iteration; a later ordinary match
        // is still returned.
        let mut later = CompiledSearch::compile(r"\b|x", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        assert_eq!(
            later
                .find_in_range(&term, bounds, SearchDirection::Forward, 4)
                .matches,
            vec![SearchSpan::new(
                SearchPoint::new(0, 1),
                SearchPoint::new(0, 1)
            )]
        );
    }

    #[test]
    fn scan_token_invalidates_on_revision_output_or_reflow() {
        let mut term = empty_term(8, 2);
        let token = SearchScanToken::capture(&term, 4, 9);
        assert!(token.is_current(&term, 4, 9));
        assert!(!token.is_current(&term, 5, 9));
        assert!(!token.is_current(&term, 4, 10));

        term.resize(TermSize {
            columns: 10,
            screen_lines: 2,
        });
        assert!(!token.is_current(&term, 4, 9));
    }

    /// `search` is smart case: insensitive until the pattern has an uppercase
    /// letter. Patterns are regexes, and one that does not parse is matched as
    /// the literal text typed.
    #[test]
    fn search_is_smart_case_regex_with_a_literal_fallback() {
        let mut term = empty_term(24, 1);
        write_ascii(&mut term, 0, 0, "ERROR Error a(b foobar");
        let starts = |pattern: &str| -> Vec<usize> {
            search(&term, pattern)
                .iter()
                .map(|found| found.start.column)
                .collect()
        };
        assert_eq!(starts("error"), [0, 6]);
        assert_eq!(starts("Error"), [6]);
        assert_eq!(starts("rror|b"), [1, 7, 14, 19]);
        assert_eq!(starts(r"\bfoo\b"), Vec::<usize>::new());
        assert_eq!(starts(r"\bfoo"), [16]);
        assert_eq!(starts("a(b"), [12]);
        assert_eq!(starts(""), Vec::<usize>::new());
        for (mode, found) in [
            (CaseSensitivity::Smart, 2),
            (CaseSensitivity::Always, 0),
            (CaseSensitivity::Never, 2),
        ] {
            assert_eq!(search_with(&term, "error", mode).len(), found, "{mode:?}");
        }
        assert_eq!(search_with(&term, "Error", CaseSensitivity::Never).len(), 2);
    }

    #[test]
    fn reveal_offset_keeps_visible_else_scrolls() {
        use super::reveal_offset;
        // hist=100, screen=40, at the bottom (off=0): viewport abs 100..139.
        // A viewport match (line 10 → abs 110) is already visible → no move.
        assert_eq!(reveal_offset(10, 0, 100, 40), 0);
        // A scrollback match (line -50 → abs 50) isn't visible → scroll so
        // it sits ~1/3 down: want_top = 50 - 13 = 37 → off = 100-37 = 63.
        assert_eq!(reveal_offset(-50, 0, 100, 40), 63);
        // Already-scrolled and the match is within that window → unchanged.
        // off=63 → top abs = 100-63 = 37, window 37..76; abs 50 is inside.
        assert_eq!(reveal_offset(-50, 63, 100, 40), 63);
        // Clamped to [0, hist]; never panics on extremes.
        assert!(reveal_offset(-9999, 0, 100, 40) <= 100);
        assert_eq!(reveal_offset(9999, 0, 100, 40), 0);
    }

    /// The cap is applied to the pattern the user typed, but escaping can
    /// roughly double it — 4096 bytes of `(` becomes 8192 bytes of `\(`. That
    /// larger string is what actually reaches the engine, so the worst case is
    /// worth pinning rather than assuming: it must compile as a cheap literal
    /// (or report too-complex) quickly, never hang.
    #[test]
    fn the_escaped_retry_stays_bounded_at_the_query_cap() {
        let pattern = "(".repeat(MAX_SEARCH_QUERY_BYTES);
        assert_eq!(pattern.len(), MAX_SEARCH_QUERY_BYTES);
        let started = std::time::Instant::now();
        let compiled = CompiledSearch::compile(&pattern, CaseSensitivity::Always);
        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_secs(2),
            "escaping doubled the pattern and compile took {elapsed:?}"
        );
        // A literal of any length is cheap for the engine; the point is that it
        // resolves one way or the other instead of running away.
        assert!(
            matches!(
                compiled,
                Ok(Some(_)) | Err(SearchCompileError::PatternTooComplex)
            ),
            "unexpected outcome for the escaped worst case: {compiled:?}"
        );
    }

    /// A query that is not valid regex falls back to matching it literally.
    ///
    /// Someone searching for text they can read on screen has no way to know
    /// the field takes a regex and no toggle to turn it off, so an unparseable
    /// pattern such as a bare `(` is treated as the literal they meant. A valid
    /// pattern such as `call(x)` keeps its regex meaning and matches `callx`.
    #[test]
    fn an_unparseable_query_falls_back_to_a_literal_search() {
        for pattern in ["(", "[", "a{", "*", "+", "?", "(unclosed"] {
            let compiled = CompiledSearch::compile(pattern, CaseSensitivity::Always);
            assert!(
                matches!(compiled, Ok(Some(_))),
                "{pattern:?} must compile as a literal, got {compiled:?}"
            );
        }

        let mut term = empty_term(24, 1);
        write_ascii(&mut term, 0, 0, "x call(x) y arr[0] z");
        let bounds = SearchBounds::new(SearchPoint::new(0, 0), SearchPoint::new(0, 23));

        // An unparseable pattern now finds the text exactly as typed.
        for pattern in ["(", "[", "arr[0", "call(x"] {
            let mut search = CompiledSearch::compile(pattern, CaseSensitivity::Always)
                .unwrap()
                .unwrap();
            let found = search.find_in_range(&term, bounds, SearchDirection::Forward, 24);
            assert!(
                !found.matches.is_empty(),
                "literal {pattern:?} must be found in the row"
            );
        }

        // This pins the fallback's limit. `call(x)` and `arr[0]` are *valid*
        // regex (a group and a character class), so they never reach the
        // fallback and still do not match the literal text on screen. Matching
        // them literally needs a literal/regex toggle, not a wider fallback.
        for pattern in ["call(x)", "arr[0]"] {
            let mut search = CompiledSearch::compile(pattern, CaseSensitivity::Always)
                .unwrap()
                .unwrap();
            let found = search.find_in_range(&term, bounds, SearchDirection::Forward, 24);
            assert!(
                found.matches.is_empty(),
                "{pattern:?} is valid regex and is still matched as one; if this \
                 now finds the literal, the fallback has become too eager"
            );
        }

        // A valid regex keeps regex semantics instead of being escaped, so
        // `call|zzz` matches as an alternation, not as literal text.
        let mut alternation = CompiledSearch::compile("call|zzz", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        let found = alternation.find_in_range(&term, bounds, SearchDirection::Forward, 24);
        assert!(
            !found.matches.is_empty(),
            "alternation still behaves as regex"
        );

        // An oversized query keeps its own distinct error.
        let oversized = "x".repeat(MAX_SEARCH_QUERY_BYTES + 1);
        assert!(matches!(
            CompiledSearch::compile(&oversized, CaseSensitivity::Always),
            Err(SearchCompileError::QueryTooLong { .. })
        ));
    }

    #[test]
    fn search_with_finds_matches_across_scrollback_and_viewport() {
        let mut term = empty_term(8, 2);
        write_ascii(&mut term, 0, 0, "needle");
        term.grid_mut().scroll_up::<Color>(&(Line(0)..Line(2)), 1);
        write_ascii(&mut term, 1, 1, "needle");

        let matches = search_with(&term, "needle", CaseSensitivity::Always);
        assert_eq!(
            matches,
            vec![
                SearchSpan::new(SearchPoint::new(-1, 0), SearchPoint::new(-1, 5)),
                SearchSpan::new(SearchPoint::new(1, 1), SearchPoint::new(1, 6)),
            ]
        );
    }

    /// Regression guard for the audit finding that `search`/`search_with` had no ceiling of any
    /// kind: a pattern matching pathologically often across the buffer must stop accumulating
    /// results at [`MAX_SEARCH_MATCHES`] instead of growing an unbounded `Vec<SearchSpan>`.
    #[test]
    fn search_with_stops_at_the_hard_match_ceiling() {
        // Size the grid to hold more cells than `MAX_SEARCH_MATCHES`, so a pattern matching
        // every cell would exceed the ceiling without a cap.
        let columns = 300;
        let lines = MAX_SEARCH_MATCHES / columns + 2;
        let mut term = empty_term(columns, lines);
        let row = "a".repeat(columns);
        for line in 0..lines as i32 {
            write_ascii(&mut term, line, 0, &row);
        }
        assert!(columns * lines > MAX_SEARCH_MATCHES);

        let matches = search_with(&term, "a", CaseSensitivity::Always);
        assert_eq!(matches.len(), MAX_SEARCH_MATCHES);
    }

    fn span(start: (i32, usize), end: (i32, usize)) -> SearchSpan {
        SearchSpan::new(
            SearchPoint::new(start.0, start.1),
            SearchPoint::new(end.0, end.1),
        )
    }

    fn feed(term: &mut Term<EventProxy>, text: &str) {
        let mut parser: alacritty_terminal::vte::ansi::Processor = Default::default();
        parser.advance(term, text.as_bytes());
    }

    #[test]
    fn search_with_finds_a_match_that_crosses_a_soft_wrap() {
        let mut term = empty_term(8, 2);
        feed(&mut term, "foobarbazqux");
        assert!(row_wraps(&term, 0));
        let always = CaseSensitivity::Always;
        assert_eq!(search_with(&term, "barbaz", always), [span((0, 3), (1, 0))]);
        assert_eq!(search_with(&term, "bazqux", always), [span((0, 6), (1, 3))]);
        assert_eq!(search_with(&term, "foobar", always), [span((0, 0), (0, 5))]);
        assert_eq!(search_with(&term, "qux", always), [span((1, 1), (1, 3))]);
    }

    #[test]
    fn search_with_anchors_only_at_logical_line_edges() {
        let mut term = empty_term(7, 2);
        write_ascii(&mut term, 0, 0, "xxxxfoo");
        write_ascii(&mut term, 1, 0, "barbazz");
        term.grid_mut()[Line(0)][Column(6)]
            .flags
            .insert(Flags::WRAPLINE);
        let always = CaseSensitivity::Always;
        // `foo` runs straight on into `bar`: a soft wrap is no line edge or word boundary.
        for pattern in ["^bar", "foo$", r"foo\b", r"\bbar"] {
            assert_eq!(search_with(&term, pattern, always), [], "{pattern}");
        }
        assert_eq!(search_with(&term, "^xxxx", always), [span((0, 0), (0, 3))]);
        assert_eq!(search_with(&term, r"bazz$", always), [span((1, 3), (1, 6))]);
        assert_eq!(
            search_with(&term, r"bazz\b", always),
            [span((1, 3), (1, 6))]
        );

        // A hard line break is a line edge.
        term.grid_mut()[Line(0)][Column(6)]
            .flags
            .remove(Flags::WRAPLINE);
        assert_eq!(search_with(&term, "^bar", always), [span((1, 0), (1, 2))]);
        assert_eq!(search_with(&term, "foo$", always), [span((0, 4), (0, 6))]);
    }

    #[test]
    fn search_with_reports_a_cell_with_combining_marks_once() {
        let mut term = empty_term(3, 1);
        write_ascii(&mut term, 0, 0, "ab");
        term.grid_mut()[Line(0)][Column(0)].push_zerowidth('\u{0301}');
        let always = CaseSensitivity::Always;
        let cells = [
            span((0, 0), (0, 0)),
            span((0, 1), (0, 1)),
            span((0, 2), (0, 2)),
        ];
        // `.` matches the base and then the mark, both in column 0: one cell, one match.
        assert_eq!(search_with(&term, ".", always), cells);
        term.grid_mut()[Line(0)][Column(0)].push_zerowidth('\u{0305}');
        assert_eq!(search_with(&term, ".", always), cells);
        assert_eq!(
            search_with(&term, "a|\u{0301}", always),
            [span((0, 0), (0, 0))]
        );
    }

    #[test]
    fn search_with_ends_a_wide_match_on_its_spacer() {
        let mut term = empty_term(20, 4);
        feed(&mut term, "a\u{4f60}b\r\n");
        let always = CaseSensitivity::Always;
        assert_eq!(
            search_with(&term, "\u{4f60}", always),
            [span((0, 1), (0, 2))]
        );
        assert_eq!(
            search_with(&term, "a\u{4f60}", always),
            [span((0, 0), (0, 2))]
        );
        assert_eq!(search_with(&term, "b", always), [span((0, 3), (0, 3))]);
    }

    /// The spans the find bar reaches by pressing Next (or Previous) from the
    /// buffer's first (or last) cell until no match is left. Each step starts
    /// one cell past the focused match, as `search_step_match` does.
    fn find_bar_steps(
        term: &Term<EventProxy>,
        pattern: &str,
        direction: SearchDirection,
    ) -> Vec<SearchSpan> {
        let mut compiled = CompiledSearch::compile(pattern, CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        let first = SearchPoint::new(term.topmost_line().0, 0);
        let last = SearchPoint::new(term.bottommost_line().0, term.last_column().0);
        let mut origin = Some(match direction {
            SearchDirection::Forward => first,
            SearchDirection::Reverse => last,
        });
        let mut steps = Vec::new();
        while let Some(from) = origin {
            let outcome = compiled.find_next(term, from, direction, false);
            assert!(!outcome.accuracy_limited && outcome.continuation.is_none());
            let Some(found) = outcome.span else {
                break;
            };
            steps.push(found);
            origin = match direction {
                SearchDirection::Forward if found.end == last => None,
                SearchDirection::Forward if found.end.column == last.column => {
                    Some(SearchPoint::new(found.end.line + 1, 0))
                }
                SearchDirection::Forward => {
                    Some(SearchPoint::new(found.end.line, found.end.column + 1))
                }
                SearchDirection::Reverse if found.start == first => None,
                SearchDirection::Reverse if found.start.column == 0 => {
                    Some(SearchPoint::new(found.start.line - 1, last.column))
                }
                SearchDirection::Reverse => {
                    Some(SearchPoint::new(found.start.line, found.start.column - 1))
                }
            };
        }
        if direction == SearchDirection::Reverse {
            steps.reverse();
        }
        steps
    }

    /// `search_with` returns what the find bar counts and steps through, across
    /// soft wraps, wide and combining cells, anchors and scrollback.
    #[test]
    fn search_with_returns_what_the_find_bar_counts_and_steps_through() {
        let mut term = empty_term(8, 4);
        feed(
            &mut term,
            "foobarbazqux\r\nx\u{4f60}e\u{0301}yfoo\r\nbar foo\r\nfoo.bar\u{4f60}\u{4f60}baz\r\n",
        );
        assert!(term.grid().history_size() > 0);
        for pattern in [
            "foo",
            "barbaz",
            "o.b",
            "^bar",
            "foo$",
            r"\bfoo\b",
            r"\w+",
            ".",
            "\u{4f60}",
            "e\u{0301}",
            "\u{4f60}baz",
        ] {
            let found = search_with(&term, pattern, CaseSensitivity::Always);
            let compiled = CompiledSearch::compile(pattern, CaseSensitivity::Always)
                .unwrap()
                .unwrap();
            let token = SearchScanToken::capture(&term, 0, 0);
            let mut count =
                SearchCountScan::new(compiled, token, SearchPoint::new(term.topmost_line().0, 0));
            while !count.complete {
                count.advance(&term);
            }
            assert!(!count.limited, "{pattern}");
            assert_eq!(found, count.spans, "{pattern}: count");
            assert_eq!(
                found,
                find_bar_steps(&term, pattern, SearchDirection::Forward),
                "{pattern}: Next"
            );
            assert_eq!(
                found,
                find_bar_steps(&term, pattern, SearchDirection::Reverse),
                "{pattern}: Previous"
            );
        }
    }

    #[test]
    fn anchor_span_verifies_late_match_on_long_wrapped_line_without_256_cap() {
        let mut term = empty_term(20, 4);
        // Wrap a single 320-cell logical line across 16 physical rows so the late
        // match sits beyond the 256th hit on that logical line.
        feed(&mut term, &"a".repeat(320));
        let mut compiled = CompiledSearch::compile("a", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        let all = search_with(&term, "a", CaseSensitivity::Always);
        assert_eq!(all.len(), 320);
        let late = all[290];
        let prev_history = term_history_state(&term);
        feed(&mut term, "\r\nb\r\nc\r\n");
        let delta = i32::try_from(term_history_state(&term).1 - prev_history.1).unwrap();
        assert!(delta > 0);
        let (anchored, _) =
            anchor_span_after_output(&mut compiled, &term, late, prev_history).expect("anchored");
        assert_eq!(anchored.start.line, late.start.line - delta);
        assert_eq!(anchored.start.column, late.start.column);
    }

    #[test]
    fn anchor_span_rejects_screen_row_when_partial_scroll_region_active() {
        let mut term = empty_term(24, 5);
        feed(
            &mut term,
            "hist0\r\nhist1\r\nrow0\r\nrow1\r\nfooter_hit\r\nfooter_hit\r\n",
        );
        // Place a copy of `footer_hit` inside the fixed bottom rows (lines 3..=4).
        feed(
            &mut term,
            "\x1b[2J\x1b[1;1Htop_one\r\nmid\r\nmid2\r\nfooter_hit\r\nfooter_hit",
        );
        let mut compiled = CompiledSearch::compile("footer_hit", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        let all = search_with(&term, "footer_hit", CaseSensitivity::Always);
        let scrollback_hit = *all.iter().find(|s| s.start.line < 0).unwrap();
        let footer_hit = *all.iter().find(|s| s.start.line == 4).unwrap();
        let prev_history = term_history_state(&term);
        // Set DECSTBM rows 1..=3 (keeping rows 4..=5 fixed) and scroll row 1 into history.
        feed(&mut term, "\x1b[1;3r\x1b[3;1H\n\n");
        assert!(
            anchor_span_after_output(&mut compiled, &term, footer_hit, prev_history).is_none(),
            "fixed footer row must not shift when partial scroll region moved history"
        );
        let (shifted_hist, _) =
            anchor_span_after_output(&mut compiled, &term, scrollback_hit, prev_history)
                .expect("scrollback match still shifts uniformly");
        assert!(shifted_hist.start.line < scrollback_hit.start.line);
    }

    #[test]
    fn anchor_span_rejects_screen_row_on_zero_history_partial_scroll() {
        let mut term = empty_term(24, 4);
        feed(&mut term, "header\r\nneedle A\r\nneedle B");
        let mut compiled = CompiledSearch::compile("needle", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        let needle_a = search_with(&term, "needle", CaseSensitivity::Always)[0];
        assert_eq!(needle_a.start.line, 1);
        let prev_history = term_history_state(&term);
        // Delete row 2 (1-based) so `needle B` shifts into row 2 without adding scrollback.
        feed(&mut term, "\x1b[2;1H\x1b[M");
        assert_eq!(term_history_state(&term).1, prev_history.1);
        assert_ne!(term_history_state(&term).2, prev_history.2);
        assert!(anchor_span_with_budget(&mut compiled, &term, needle_a, prev_history, 1).is_none());
    }

    #[test]
    fn search_count_scan_preserves_progress_across_512_match_boundary_and_combining_marks() {
        // Put 511 single-cell `x` matches before `xa` + combining acute `\u{0301}`
        // on one long row. Match #512 is `xa` ending on the base cell carrying
        // `\u{0301}`, and match #513 is `\u{0301}` on that exact same cell.
        let mut term = empty_term(600, 1);
        for col in 0..511 {
            term.grid_mut()[Line(0)][Column(col)].c = 'x';
        }
        term.grid_mut()[Line(0)][Column(511)].c = 'x';
        term.grid_mut()[Line(0)][Column(512)].c = 'a';
        term.grid_mut()[Line(0)][Column(512)].push_zerowidth('\u{0301}');

        let compiled = CompiledSearch::compile("xa|\u{0301}|x", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        let token = SearchScanToken::capture(&term, 0, 0);
        let mut count = SearchCountScan::new(compiled, token, SearchPoint::new(0, 0));
        count.advance(&term);
        assert_eq!(count.spans.len(), 512);
        assert!(!count.complete);
        count.advance(&term);
        assert!(count.complete);
        assert_eq!(count.spans.len(), 513);
        assert_eq!(
            count.spans[511],
            SearchSpan::new(SearchPoint::new(0, 511), SearchPoint::new(0, 512))
        );
        assert_eq!(
            count.spans[512],
            SearchSpan::new(SearchPoint::new(0, 512), SearchPoint::new(0, 512))
        );

        // Soft-wrapped logical line of 2048 `'a'`s across 16 rows completes in a
        // linear number of ticks (5 batches max = 4 full 512 batches + final empty).
        let mut wrapped = empty_term(128, 16);
        for row in 0..16 {
            for col in 0..128 {
                wrapped.grid_mut()[Line(row)][Column(col)].c = 'a';
            }
            if row < 15 {
                wrapped.grid_mut()[Line(row)][Column(127)]
                    .flags
                    .insert(Flags::WRAPLINE);
            }
        }
        let compiled = CompiledSearch::compile("a", CaseSensitivity::Always)
            .unwrap()
            .unwrap();
        let token = SearchScanToken::capture(&wrapped, 0, 0);
        let mut scan = SearchCountScan::new(compiled, token, SearchPoint::new(0, 0));
        let mut ticks = 0usize;
        while !scan.complete {
            scan.advance(&wrapped);
            ticks += 1;
            assert!(
                ticks <= 10,
                "rescanning should not multiply ticks ({ticks})"
            );
        }
        assert_eq!(scan.spans.len(), 2048);
        assert!(!scan.limited);
    }
}
