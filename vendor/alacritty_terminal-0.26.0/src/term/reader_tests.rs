//! The readers that walk history through the grid's row visitors give the
//! same answers as the direct row readers
//! (`search/legacy.rs`), on varied output (`varied_output.rs`).

use crate::event::VoidListener;
use crate::grid::cold::codec::Caps;
use crate::grid::{ColdConfig, Dimensions, Scroll, with_cold_config};
use crate::index::{Boundary, Column, Direction, Line, Point, Side};
use crate::selection::{MAX_SEMANTIC_EXPANSION_CELLS, Selection, SelectionType};
use crate::term::Term;
use crate::term::cell::Flags;
use crate::term::search::legacy::{LegacyRegexIter, legacy_motion};
use crate::term::search::{RegexIter, RegexSearch};
use crate::term::varied_output::{Rng, varied_term};
use crate::vi_mode::{ViModeCursor, ViMotion};

const MOTIONS: [ViMotion; 21] = [
    ViMotion::Up,
    ViMotion::Down,
    ViMotion::Left,
    ViMotion::Right,
    ViMotion::First,
    ViMotion::Last,
    ViMotion::FirstOccupied,
    ViMotion::High,
    ViMotion::Middle,
    ViMotion::Low,
    ViMotion::SemanticLeft,
    ViMotion::SemanticRight,
    ViMotion::SemanticLeftEnd,
    ViMotion::SemanticRightEnd,
    ViMotion::WordLeft,
    ViMotion::WordRight,
    ViMotion::WordLeftEnd,
    ViMotion::WordRightEnd,
    ViMotion::Bracket,
    ViMotion::ParagraphUp,
    ViMotion::ParagraphDown,
];

/// History rows each test's terminals hold at least, together, so a change
/// to the generator that empties history fails loudly. Each sits about a
/// fifth below what its seed gives, so another seed stream still passes.
const HISTORY_ROWS_WALKS: usize = 3_500;
const HISTORY_ROWS_MOTIONS: usize = 3_500;
const HISTORY_ROWS_COPIES: usize = 5_500;
const HISTORY_ROWS_SEARCHES: usize = 2_500;

const PATTERNS: [&str; 5] = ["lon|g\\s+\\S", "\u{754c}+", "x*", "x+", "k$|^p.\u{754c}"];

/// Every point of the grid, or `limit` of them at random when it has more.
fn points(term: &Term<VoidListener>, rng: &mut Rng, limit: usize) -> Vec<Point> {
    let top = term.topmost_line().0;
    let lines = term.screen_lines() as i32 - top;
    let columns = term.columns();
    let count = lines as usize * columns;
    if count <= limit {
        return (top..top + lines)
            .flat_map(|line| (0..columns).map(move |column| Point::new(Line(line), Column(column))))
            .collect();
    }
    (0..limit)
        .map(|_| {
            Point::new(
                Line(top + rng.below(lines as usize) as i32),
                Column(rng.below(columns)),
            )
        })
        .collect()
}

/// A random point of the grid.
fn point(term: &Term<VoidListener>, rng: &mut Rng) -> Point {
    let top = term.topmost_line().0;
    let lines = term.screen_lines() as i32 - top;
    Point::new(
        Line(top + rng.below(lines as usize) as i32),
        Column(rng.below(term.columns())),
    )
}

/// Walks from one point: wide cells, words, brackets and soft-wrapped lines.
#[track_caller]
fn assert_same_walks(term: &Term<VoidListener>, point: Point, case: &str) {
    for direction in [Direction::Left, Direction::Right] {
        assert_eq!(
            term.expand_wide(point, direction),
            term.legacy_expand_wide(point, direction),
            "{case}: expand_wide {point:?} {direction:?}"
        );
    }
    for budget in [0, 1, 3, 17, MAX_SEMANTIC_EXPANSION_CELLS, usize::MAX] {
        assert_eq!(
            term.semantic_search_left_within(point, budget),
            term.legacy_semantic_search_left_within(point, budget),
            "{case}: semantic left {point:?} within {budget}"
        );
        assert_eq!(
            term.semantic_search_right_within(point, budget),
            term.legacy_semantic_search_right_within(point, budget),
            "{case}: semantic right {point:?} within {budget}"
        );
        assert_eq!(
            term.bracket_search_within(point, budget),
            term.legacy_bracket_search_within(point, budget),
            "{case}: bracket {point:?} within {budget}"
        );
    }
    for needles in [" ", "(", "\u{754c}e", "ab\t"] {
        assert_eq!(
            term.inline_search_left(point, needles),
            term.legacy_inline_search_left_within(point, needles, usize::MAX),
            "{case}: inline left {point:?} {needles:?}"
        );
        assert_eq!(
            term.inline_search_right(point, needles),
            term.legacy_inline_search_right_within(point, needles, usize::MAX),
            "{case}: inline right {point:?} {needles:?}"
        );
    }
    assert_eq!(
        term.semantic_search_left(point),
        term.legacy_semantic_search_left(point),
        "{case}: semantic left {point:?}"
    );
    assert_eq!(
        term.semantic_search_right(point),
        term.legacy_semantic_search_right(point),
        "{case}: semantic right {point:?}"
    );
    assert_eq!(
        term.bracket_search(point),
        term.legacy_bracket_search(point),
        "{case}: bracket {point:?}"
    );
    assert_eq!(
        term.line_search_left(point),
        term.legacy_line_search_left(point),
        "{case}: line left {point:?}"
    );
    assert_eq!(
        term.line_search_right(point),
        term.legacy_line_search_right(point),
        "{case}: line right {point:?}"
    );
}

/// Every vi motion from `point`, each from the same view.
#[track_caller]
fn assert_same_motions(term: &mut Term<VoidListener>, point: Point, case: &str) {
    let offset = term.grid().display_offset();
    let saved = term.vi_mode_cursor;
    let restore = |term: &mut Term<VoidListener>| {
        term.grid.scroll_display(Scroll::Bottom);
        term.grid.scroll_display(Scroll::Delta(offset as i32));
        term.vi_mode_cursor = saved;
    };
    for motion in MOTIONS {
        let cursor = ViModeCursor::new(point);
        let moved = cursor.motion(term, motion);
        let new = (moved.point, term.grid().display_offset());
        restore(term);
        let moved = legacy_motion(cursor, term, motion);
        let old = (moved.point, term.grid().display_offset());
        restore(term);
        assert_eq!(new, old, "{case}: {motion:?} from {point:?}");
    }
}

/// Copying selections of each kind, with and without trimming.
#[track_caller]
fn assert_same_copies(term: &mut Term<VoidListener>, start: Point, end: Point, case: &str) {
    for ty in [
        SelectionType::Simple,
        SelectionType::Block,
        SelectionType::Semantic,
        SelectionType::Lines,
    ] {
        for (start_side, end_side) in [(Side::Left, Side::Right), (Side::Right, Side::Left)] {
            let mut selection = Selection::new(ty, start, start_side);
            selection.update(end, end_side);
            term.selection = Some(selection);
            assert_eq!(
                term.selection_to_string(),
                term.legacy_selection_to_string_mode(None),
                "{case}: {ty:?} copy {start:?}..{end:?}"
            );
            for trim in [false, true] {
                assert_eq!(
                    term.selection_to_string_with_trim(trim),
                    term.legacy_selection_to_string_mode(Some(trim)),
                    "{case}: {ty:?} copy {start:?}..{end:?} trim {trim}"
                );
            }
        }
    }
    term.selection = None;

    let (first, last) = if start <= end {
        (start, end)
    } else {
        (end, start)
    };
    assert_eq!(
        term.bounds_to_string(first, last),
        term.legacy_bounds_to_string_mode(first, last, None),
        "{case}: bounds {first:?}..{last:?}"
    );
}

/// The start and end of the match iterator `search_next` walks from
/// `origin`.
fn search_bounds(
    term: &Term<VoidListener>,
    origin: Point,
    direction: Direction,
    max_lines: Option<usize>,
) -> (Point, Point) {
    let origin = term.expand_wide(origin, direction);
    let max_lines = max_lines.filter(|max_lines| max_lines + 1 < term.total_lines());
    match direction {
        Direction::Right => {
            let start = term.line_search_left(origin);
            let end = match max_lines {
                Some(lines) => Point::new(
                    (start.line + lines).grid_clamp(term, Boundary::None),
                    term.last_column(),
                ),
                None => start.sub(term, Boundary::None, 1),
            };
            (start, end)
        }
        Direction::Left => {
            let start = term.line_search_right(origin);
            let end = match max_lines {
                Some(lines) => Point::new(
                    (start.line - lines).grid_clamp(term, Boundary::None),
                    Column(0),
                ),
                None => start.add(term, Boundary::None, 1),
            };
            (start, end)
        }
    }
}

/// Whether a regex walk can step over `end` and never stop. Both versions
/// skip a wide character that starts a row after a leading spacer together
/// with the spacer, so a walk that ends on that character passes it and,
/// unless it then finds a match, goes round the buffer for good.
fn walk_passes(term: &Term<VoidListener>, end: Point) -> bool {
    end.column == 0
        && end.line > term.topmost_line()
        && end.line <= term.bottommost_line()
        && term.cell_flags(end).contains(Flags::WIDE_CHAR)
        && term.grid().row_end(end.line - 1).leading_spacer
}

/// The first matches between two points agree, and whether the walk ends.
///
/// Both versions step past an end that falls inside a wide character and
/// then cycle through the buffer for good, so only a prefix is compared.
#[track_caller]
fn same_matches(
    term: &Term<VoidListener>,
    regex: &RegexSearch,
    start: Point,
    end: Point,
    direction: Direction,
    case: &str,
) -> bool {
    if walk_passes(term, end) {
        return false;
    }
    let limit = 2 * term.total_lines() * term.columns() + 2;
    let (mut new, mut old) = (regex.clone(), regex.clone());
    let matches: Vec<_> = RegexIter::new(start, end, direction, term, &mut new)
        .take(limit)
        .collect();
    let legacy: Vec<_> = LegacyRegexIter::new(start, end, direction, term, &mut old)
        .take(limit)
        .collect();
    assert_eq!(
        matches, legacy,
        "{case}: matches {start:?}..{end:?} {direction:?}"
    );
    matches.len() < limit
}

/// Regex searches from `origin` and every match between two points.
#[track_caller]
fn assert_same_searches(
    term: &Term<VoidListener>,
    patterns: &[RegexSearch],
    origin: Point,
    other: Point,
    case: &str,
) {
    for regex in patterns {
        for direction in [Direction::Left, Direction::Right] {
            same_matches(term, regex, origin, other, direction, case);
            for max_lines in [None, Some(1)] {
                let (start, end) = search_bounds(term, origin, direction, max_lines);
                if !same_matches(term, regex, start, end, direction, case) {
                    continue;
                }
                for side in [Side::Left, Side::Right] {
                    let (mut new, mut old) = (regex.clone(), regex.clone());
                    assert_eq!(
                        term.search_next(&mut new, origin, direction, side, max_lines),
                        term.legacy_search_next(&mut old, origin, direction, side, max_lines),
                        "{case}: search {origin:?} {direction:?} {side:?} {max_lines:?}"
                    );
                }
            }
        }
        if walk_passes(term, other) {
            continue;
        }
        let (mut new, mut old) = (regex.clone(), regex.clone());
        assert_eq!(
            term.regex_search_right(&mut new, origin, other),
            term.legacy_regex_search_right(&mut old, origin, other),
            "{case}: regex right {origin:?}..{other:?}"
        );
        assert_eq!(
            term.regex_search_left(&mut new, origin, other),
            term.legacy_regex_search_left(&mut old, origin, other),
            "{case}: regex left {origin:?}..{other:?}"
        );
    }
}

/// Consecutive seeds, as the differential tests use, start distinct streams.
#[test]
fn every_seed_starts_its_own_stream() {
    let firsts: std::collections::HashSet<usize> =
        (0..1_000).map(|seed| Rng::new(seed).below(usize::MAX)).collect();
    assert_eq!(firsts.len(), 1_000);
}

/// Terminals of random output, from one-column panes up, with history,
/// wraps, partial wraps, protection, marks, links and wide characters at the
/// edge.
fn terms(seed: u64, count: usize) -> impl Iterator<Item = (Rng, Term<VoidListener>, String)> {
    let mut rng = Rng::new(seed);
    (0..count).map(move |case| {
        let term = with_cold_config(cold(), || varied_term(&mut rng, 40));
        let case = format!("seed {seed:#x} case {case}");
        (Rng::new(rng.below(usize::MAX) as u64), term, case)
    })
}

thread_local! {
    /// How the terminals of these tests keep history: the product's hot
    /// ring, or (the `_over_cold_rows` variants) a two-row ring with tiny
    /// caps, so that the readers walk cold rows, decoded through the row
    /// calls, while the direct readers index them.
    static COLD: std::cell::Cell<Option<ColdConfig>> = const { std::cell::Cell::new(None) };
}

fn cold() -> Option<ColdConfig> {
    COLD.with(|c| c.get()).or(Some(ColdConfig {
        hot: None,
        caps: Caps::PRODUCT,
    }))
}

/// Run `test` with terminals whose history is mostly cold. The direct row
/// readers index every cold row they read, past the arena's bound.
fn over_cold_rows(test: fn()) {
    crate::grid::cold::store::UNBOUNDED_ARENA.with(|u| u.set(true));
    COLD.with(|c| {
        c.set(Some(ColdConfig {
            hot: Some(2),
            caps: Caps {
                block_text: 200,
                block_attr: 600,
                block_layout: 200,
                block_records: 5,
                seg_cells: 40,
                seg_text: 40,
            },
        }))
    });
    test();
}

#[test]
fn walks_match_direct_row_reads_over_cold_rows() {
    over_cold_rows(walks_match_direct_row_reads);
}

#[test]
fn motions_match_direct_row_reads_over_cold_rows() {
    over_cold_rows(motions_match_direct_row_reads);
}

#[test]
fn copies_match_direct_row_reads_over_cold_rows() {
    over_cold_rows(copies_match_direct_row_reads);
}

#[test]
fn searches_match_direct_row_reads_over_cold_rows() {
    over_cold_rows(searches_match_direct_row_reads);
}

#[test]
fn walks_match_direct_row_reads() {
    let mut history_rows = 0;
    for (mut rng, term, case) in terms(0x5eed_0001, 300) {
        history_rows += term.history_size();
        for point in points(&term, &mut rng, 120) {
            assert_same_walks(&term, point, &case);
        }
    }
    assert!(
        history_rows > HISTORY_ROWS_WALKS,
        "only {history_rows} history rows"
    );
}

#[test]
fn motions_match_direct_row_reads() {
    let mut history_rows = 0;
    for (mut rng, mut term, case) in terms(0x5eed_0002, 300) {
        history_rows += term.history_size();
        for point in points(&term, &mut rng, 16) {
            assert_same_motions(&mut term, point, &case);
        }
    }
    assert!(
        history_rows > HISTORY_ROWS_MOTIONS,
        "only {history_rows} history rows"
    );
}

#[test]
fn copies_match_direct_row_reads() {
    let mut history_rows = 0;
    for (mut rng, mut term, case) in terms(0x5eed_0003, 400) {
        history_rows += term.history_size();
        let top = Point::new(term.topmost_line(), Column(0));
        let bottom = Point::new(term.bottommost_line(), term.last_column());
        assert_same_copies(&mut term, top, bottom, &case);
        for _ in 0..10 {
            let (start, end) = (point(&term, &mut rng), point(&term, &mut rng));
            assert_same_copies(&mut term, start, end, &case);
        }
    }
    assert!(
        history_rows > HISTORY_ROWS_COPIES,
        "only {history_rows} history rows"
    );
}

#[test]
fn searches_match_direct_row_reads() {
    let patterns: Vec<_> = PATTERNS
        .iter()
        .map(|pattern| RegexSearch::new(pattern).unwrap())
        .collect();
    let mut history_rows = 0;
    // The direct readers index every cell; over cold rows each read
    // rebuilds its row, so that variant takes a fifth of the cases.
    let (cases, floor) = if COLD.with(|c| c.get()).is_some() {
        (40, 300)
    } else {
        (200, HISTORY_ROWS_SEARCHES)
    };
    for (mut rng, term, case) in terms(0x5eed_0004, cases) {
        history_rows += term.history_size();
        let top = Point::new(term.topmost_line(), Column(0));
        let bottom = Point::new(term.bottommost_line(), term.last_column());
        assert_same_searches(&term, &patterns, top, bottom, &case);
        for _ in 0..2 {
            let (origin, other) = (point(&term, &mut rng), point(&term, &mut rng));
            assert_same_searches(&term, &patterns, origin, other, &case);
        }
    }
    assert!(
        history_rows > floor,
        "only {history_rows} history rows"
    );
}

/// The medians of nine timed runs of `new` and of `old`, taken in turn so
/// that drift in the machine's load affects both alike.
fn median_times<A, B>(
    mut new: impl FnMut() -> A,
    mut old: impl FnMut() -> B,
) -> (std::time::Duration, std::time::Duration) {
    let time = |f: &mut dyn FnMut()| {
        let start = std::time::Instant::now();
        f();
        start.elapsed()
    };
    let (mut news, mut olds) = (Vec::new(), Vec::new());
    for round in 0..9 {
        let mut run_new = || {
            std::hint::black_box(new());
        };
        let mut run_old = || {
            std::hint::black_box(old());
        };
        if round % 2 == 0 {
            news.push(time(&mut run_new));
            olds.push(time(&mut run_old));
        } else {
            olds.push(time(&mut run_old));
            news.push(time(&mut run_new));
        }
    }
    news.sort();
    olds.sort();
    (news[4], olds[4])
}

/// A 200x50 pane with `history` lines of history: numbered lines, prompts
/// followed by an erase, a wrapped line every tenth, wide characters and a
/// blank line every fiftieth.
fn timing_term(history: usize) -> Term<VoidListener> {
    use crate::term::Config;
    use crate::term::test::TermSize;
    use crate::vte::ansi;

    let config = Config {
        scrolling_history: history,
        ..Config::default()
    };
    let mut term = Term::new(config, &TermSize::new(200, 50), VoidListener);
    let mut parser: ansi::Processor = ansi::Processor::new();
    let mut bytes = String::new();
    for i in 0..history + 50 {
        match i % 50 {
            0 => bytes.push_str("\r\n"),
            1 if i % 1000 == 1 => bytes.push_str("unmatched ( bracket\r\n"),
            n if n % 10 == 3 => bytes.push_str(&format!("{i} {}\r\n", "wrapped ".repeat(60))),
            n if n % 10 == 7 => bytes.push_str(&format!("{i} \u{65e5}\u{672c}\u{8a9e} (x)\r\n")),
            n if n % 5 == 1 => bytes.push_str(&format!("user@host ~/src/{i} $ \x1b[K\r\n")),
            _ => bytes.push_str(&format!("{i} line of output\r\n")),
        }
        if bytes.len() > 1 << 16 {
            parser.advance(&mut term, bytes.as_bytes());
            bytes.clear();
        }
    }
    parser.advance(&mut term, bytes.as_bytes());
    term
}

/// Times each converted reader against its old version, in an optimized
/// build: `cargo test --release -p alacritty_terminal reader_timings --
/// --ignored --nocapture`.
#[test]
#[ignore = "timing; run by hand with optimizations"]
fn reader_timings() {
    use std::cell::RefCell;
    use std::hint::black_box;

    let mut term = timing_term(100_000);
    let grid = term.grid();
    let top = Point::new(grid.topmost_line(), Column(0));
    let bottom = Point::new(grid.bottommost_line(), grid.last_column());
    // A row in the middle of a three-row wrapped line, deep in history.
    let wrapped = (grid.topmost_line().0..0)
        .find(|&line| {
            grid[Line(line)][grid.last_column()]
                .flags
                .contains(Flags::WRAPLINE)
        })
        .map(|line| Point::new(Line(line + 1), Column(5)))
        .unwrap();
    // An unmatched bracket: the semantic resolution walks its whole budget.
    let bracket = (grid.topmost_line().0..0)
        .find_map(|line| {
            let row = &grid[Line(line)];
            (row[Column(0)].c == 'u')
                .then(|| (0..grid.columns()).find(|&column| row[Column(column)].c == '('))
                .flatten()
                .map(|column| Point::new(Line(line), Column(column)))
        })
        .unwrap();
    let report = |name: &str, (new, old): (std::time::Duration, std::time::Duration)| {
        eprintln!(
            "{name:<40} new {:>12.3?} old {:>12.3?} ({:+.1}%)",
            new,
            old,
            (new.as_secs_f64() / old.as_secs_f64() - 1.0) * 100.0
        );
    };

    // Per frame: a Lines selection resolves both ends of its line.
    const CALLS: usize = 100_000;
    report(
        "lines selection ends (x100k)",
        median_times(
            || {
                for _ in 0..CALLS {
                    black_box(term.line_search_left(black_box(wrapped)));
                    black_box(term.line_search_right(black_box(wrapped)));
                }
            },
            || {
                for _ in 0..CALLS {
                    black_box(term.legacy_line_search_left(black_box(wrapped)));
                    black_box(term.legacy_line_search_right(black_box(wrapped)));
                }
            },
        ),
    );

    report(
        "bracket search, 2^18 cells",
        median_times(
            || term.bracket_search_within(bracket, MAX_SEMANTIC_EXPANSION_CELLS),
            || term.legacy_bracket_search_within(bracket, MAX_SEMANTIC_EXPANSION_CELLS),
        ),
    );
    let word = Point::new(wrapped.line, Column(100));
    report(
        "semantic word ends (x1k)",
        median_times(
            || {
                for _ in 0..1_000 {
                    black_box(term.semantic_search_left(black_box(word)));
                    black_box(term.semantic_search_right(black_box(word)));
                }
            },
            || {
                for _ in 0..1_000 {
                    black_box(term.legacy_semantic_search_left(black_box(word)));
                    black_box(term.legacy_semantic_search_right(black_box(word)));
                }
            },
        ),
    );

    // Copy all of history.
    for (name, ty, trim) in [
        ("copy all", SelectionType::Simple, None),
        ("copy all, trimmed", SelectionType::Simple, Some(true)),
        ("copy all, block", SelectionType::Block, None),
    ] {
        let mut all = Selection::new(ty, top, Side::Left);
        all.update(bottom, Side::Right);
        term.selection = Some(all);
        report(
            name,
            median_times(
                || match trim {
                    None => term.selection_to_string(),
                    Some(trim) => term.selection_to_string_with_trim(trim),
                },
                || term.legacy_selection_to_string_mode(trim),
            ),
        );
    }
    term.selection = None;

    // Regex search from the bottom for a line at the top.
    let pattern = RegexSearch::new(&format!("^{} line", top.line.0.abs())).unwrap();
    report(
        "regex search through history",
        median_times(
            || {
                term.search_next(
                    &mut pattern.clone(),
                    bottom,
                    Direction::Left,
                    Side::Left,
                    None,
                )
            },
            || {
                term.legacy_search_next(
                    &mut pattern.clone(),
                    bottom,
                    Direction::Left,
                    Side::Left,
                    None,
                )
            },
        ),
    );

    // A walk over every row's wrap flag, as a reflow boundary walk does.
    let grid = term.grid();
    let last = grid.last_column();
    report(
        "row_ends over 100k rows vs flag reads",
        median_times(
            || grid.row_ends(..).filter(|(_, end)| !end.wraps).count(),
            || {
                (grid.topmost_line().0..grid.screen_lines() as i32)
                    .filter(|&line| !grid[Line(line)][last].flags.contains(Flags::WRAPLINE))
                    .count()
            },
        ),
    );

    // Vi paragraph motion over history with a blank line every fifty.
    let shared = RefCell::new(term);
    let from = Point::new(Line(0), Column(0));
    report(
        "vi paragraph up (x200)",
        median_times(
            || {
                let mut term = shared.borrow_mut();
                let mut cursor = ViModeCursor::new(from);
                for _ in 0..200 {
                    cursor = cursor.motion(&mut term, ViMotion::ParagraphUp);
                }
                cursor
            },
            || {
                let mut term = shared.borrow_mut();
                let mut cursor = ViModeCursor::new(from);
                for _ in 0..200 {
                    cursor = legacy_motion(cursor, &mut term, ViMotion::ParagraphUp);
                }
                cursor
            },
        ),
    );
}
