//! The search readers as they were before they read rows through the
//! grid's row visits, and tests that the current ones give the same answers
//! on varied terminals. `find_in_range_impl`, `SearchCountScan::advance` and
//! `anchor_span_after_output` read the grid only through these.

use super::*;
use crate::reader_tests::{Rng, median_times, report, timing_term, varied_term};

fn legacy_bounded_line_search_right<T>(
    term: &Term<T>,
    point: SearchPoint,
    max_extra_lines: usize,
) -> (SearchPoint, bool) {
    use alacritty_terminal::term::cell::Flags;

    let mut point: Point = point.into();
    point.line = point
        .line
        .max(term.topmost_line())
        .min(term.bottommost_line());
    let bottom = term.bottommost_line();
    let mut advanced = 0usize;
    while point.line < bottom
        && term.grid()[point.line][term.last_column()]
            .flags
            .contains(Flags::WRAPLINE)
        && advanced < max_extra_lines
    {
        point.line += 1;
        advanced += 1;
    }
    let truncated = point.line < bottom
        && term.grid()[point.line][term.last_column()]
            .flags
            .contains(Flags::WRAPLINE);
    point.column = term.last_column();
    (point.into(), truncated)
}

fn legacy_bounded_line_search_left<T>(
    term: &Term<T>,
    point: SearchPoint,
    max_extra_lines: usize,
) -> (SearchPoint, bool) {
    use alacritty_terminal::term::cell::Flags;

    let mut point: Point = point.into();
    point.line = point
        .line
        .max(term.topmost_line())
        .min(term.bottommost_line());
    let top = term.topmost_line();
    let mut advanced = 0usize;
    while point.line > top
        && term.grid()[point.line - 1i32][term.last_column()]
            .flags
            .contains(Flags::WRAPLINE)
        && advanced < max_extra_lines
    {
        point.line -= 1;
        advanced += 1;
    }
    let truncated = point.line > top
        && term.grid()[point.line - 1i32][term.last_column()]
            .flags
            .contains(Flags::WRAPLINE);
    point.column = Column(0);
    (point.into(), truncated)
}

fn legacy_row_wraps<T>(term: &Term<T>, line: i32) -> bool {
    term.grid()[Line(line)][term.last_column()]
        .flags
        .contains(Flags::WRAPLINE)
}

fn legacy_forward_chunk_end<T>(term: &Term<T>, start: i32, maximum: i32) -> i32 {
    let mut end = start;
    let mut rows = 1usize;
    while end < maximum && legacy_row_wraps(term, end) && rows < MAX_SEARCH_LOGICAL_LINE_CONTEXT {
        end += 1;
        rows += 1;
    }
    end
}

fn legacy_reverse_chunk_start<T>(term: &Term<T>, end: i32, minimum: i32) -> i32 {
    let mut start = end;
    let mut rows = 1usize;
    while start > minimum
        && legacy_row_wraps(term, start - 1)
        && rows < MAX_SEARCH_LOGICAL_LINE_CONTEXT
    {
        start -= 1;
        rows += 1;
    }
    start
}

fn legacy_previous_context_char<T>(
    term: &Term<T>,
    line: i32,
    inspected_cells: &mut usize,
    max_cells: usize,
) -> Option<char> {
    if line <= term.topmost_line().0 {
        return None;
    }
    let previous = line - 1;
    for column in (0..term.columns()).rev() {
        if !take_cell_inspection(inspected_cells, max_cells) {
            return None;
        }
        let cell = &term.grid()[Line(previous)][Column(column)];
        if grid_text::is_spacer(cell.flags) {
            continue;
        }
        let (base, marks) =
            crate::inline_text::text_parts(cell.c, cell.zerowidth().unwrap_or_default());
        return marks.last().copied().or(Some(base));
    }
    None
}

fn legacy_next_context_char<T>(
    term: &Term<T>,
    line: i32,
    inspected_cells: &mut usize,
    max_cells: usize,
) -> Option<char> {
    if line >= term.bottommost_line().0 {
        return None;
    }
    let next = line + 1;
    for column in 0..term.columns() {
        if !take_cell_inspection(inspected_cells, max_cells) {
            return None;
        }
        let cell = &term.grid()[Line(next)][Column(column)];
        if !grid_text::is_spacer(cell.flags) {
            return Some(
                crate::inline_text::text_parts(cell.c, cell.zerowidth().unwrap_or_default()).0,
            );
        }
    }
    None
}

fn legacy_materialize_chunk<T>(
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
    let complete_start =
        start_line <= term.topmost_line().0 || !legacy_row_wraps(term, start_line - 1);
    let complete_end = end_line >= term.bottommost_line().0 || !legacy_row_wraps(term, end_line);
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
            legacy_previous_context_char(term, start_line, &mut inspected_cells, max_cells)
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

    'rows: for line in start_line..=end_line {
        for column in 0..term.columns() {
            if !take_cell_inspection(&mut inspected_cells, max_cells) {
                if cell_limit_is_work {
                    work_limited = true;
                } else {
                    capacity_truncated = true;
                }
                break 'rows;
            }
            let cell = &term.grid()[Line(line)][Column(column)];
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
                break 'rows;
            };
            let start_len = haystack.text.len();
            let (base, marks) =
                crate::inline_text::text_parts(cell.c, cell.zerowidth().unwrap_or_default());
            haystack.text.push(base);
            haystack.text.extend(marks.iter().copied());
            debug_assert_eq!(haystack.text.len() - start_len, cell_len);
            let end_column = if cell.flags.contains(Flags::WIDE_CHAR)
                && column < term.last_column().0
                && term.grid()[Line(line)][Column(column + 1)]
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
                && term.grid()[Line(line - 1)][term.last_column()]
                    .flags
                    .contains(Flags::LEADING_WIDE_CHAR_SPACER);
            let start_line = if leading_spacer { line - 1 } else { line };
            let start_column = if leading_spacer {
                term.last_column().0
            } else {
                column
            };
            let (Ok(start_column), Ok(end_column), Ok(byte_end)) = (
                u32::try_from(start_column),
                u32::try_from(end_column),
                u32::try_from(haystack.text.len()),
            ) else {
                capacity_truncated = true;
                break 'rows;
            };
            haystack.map.push(ByteMap {
                byte_end,
                start_line,
                end_line: line,
                start_column,
                end_column,
            });
        }
    }
    haystack.search_end = haystack.text.len();
    let trailing_context = omitted_context.or_else(|| {
        (!complete_end)
            .then(|| legacy_next_context_char(term, end_line, &mut inspected_cells, max_cells))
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

const FULL: MaterializationLimits = MaterializationLimits {
    bytes: MAX_SEARCH_OPERATION_BYTES,
    cells: MAX_SEARCH_OPERATION_CELLS,
};

/// Limits from none to the full ones, small ones most often, so every cut
/// of a haystack is reached.
fn limits(rng: &mut Rng) -> MaterializationLimits {
    match rng.below(4) {
        0 => FULL,
        1 => MaterializationLimits {
            bytes: rng.below(MAX_SEARCH_OPERATION_BYTES + 1),
            cells: rng.below(MAX_SEARCH_OPERATION_CELLS + 1),
        },
        _ => MaterializationLimits {
            bytes: rng.below(400),
            cells: rng.below(400),
        },
    }
}

#[test]
fn search_readers_match_legacy() {
    // The direct-row oracle indexes every history row, cold ones included.
    alacritty_terminal::grid::unbounded_cold_reads(true);
    // Haystacks the comparisons cut short, of each kind, so a generator that
    // stops reaching them fails.
    let (mut work_limited, mut capacity_cut, mut long_chunks) = (0, 0, 0);
    for seed in 0..800 {
        let mut rng = Rng::new(seed);
        let term = varied_term(&mut rng, 30);
        let top = term.topmost_line().0;
        let bottom = term.bottommost_line().0;
        let last = term.last_column().0;
        let rows = (bottom - top + 1) as usize;
        let lines: Vec<i32> = if rows <= 300 {
            (top..=bottom).collect()
        } else {
            (0..300).map(|_| top + rng.below(rows) as i32).collect()
        };
        for &line in &lines {
            for extra in [0, 1, 2, 5, MAX_SEARCH_LOGICAL_LINE_CONTEXT, usize::MAX] {
                let point = SearchPoint::new(line, rng.below(last + 1));
                assert_eq!(
                    bounded_line_search_right(&term, point, extra),
                    legacy_bounded_line_search_right(&term, point, extra),
                    "seed {seed}: line end from {point:?} within {extra}"
                );
                assert_eq!(
                    bounded_line_search_left(&term, point, extra),
                    legacy_bounded_line_search_left(&term, point, extra),
                    "seed {seed}: line start from {point:?} within {extra}"
                );
            }
            for maximum in [line, line + 1, line + 300, bottom] {
                let maximum = maximum.min(bottom);
                assert_eq!(
                    forward_chunk_end(&term, line, maximum),
                    legacy_forward_chunk_end(&term, line, maximum),
                    "seed {seed}: chunk end from {line} to {maximum}"
                );
            }
            for minimum in [line, line - 1, line - 300, top] {
                let minimum = minimum.max(top);
                assert_eq!(
                    reverse_chunk_start(&term, line, minimum),
                    legacy_reverse_chunk_start(&term, line, minimum),
                    "seed {seed}: chunk start from {line} to {minimum}"
                );
            }
            for max_cells in [0, 1, 2, last, last + 1, usize::MAX] {
                for inspected in [0, max_cells.min(1)] {
                    let (mut new, mut old) = (inspected, inspected);
                    assert_eq!(
                        (previous_context_char(&term, line, &mut new, max_cells), new),
                        (
                            legacy_previous_context_char(&term, line, &mut old, max_cells),
                            old
                        ),
                        "seed {seed}: context before {line} within {max_cells}"
                    );
                    let (mut new, mut old) = (inspected, inspected);
                    assert_eq!(
                        (next_context_char(&term, line, &mut new, max_cells), new),
                        (
                            legacy_next_context_char(&term, line, &mut old, max_cells),
                            old
                        ),
                        "seed {seed}: context after {line} within {max_cells}"
                    );
                }
            }
        }

        // Each logical line's chunk, as a scan reads them, then other spans.
        let mut spans = Vec::new();
        let mut start = top;
        while start <= bottom {
            let end = forward_chunk_end(&term, start, bottom);
            long_chunks +=
                usize::from((end - start + 1) as usize == MAX_SEARCH_LOGICAL_LINE_CONTEXT);
            spans.push((start, end));
            start = end + 1;
        }
        for _ in 0..20 {
            let start = top + rng.below(rows) as i32;
            spans.push((
                start,
                start + rng.below((bottom - start + 1) as usize) as i32,
            ));
        }
        let (mut new, mut old) = (SearchHaystack::default(), SearchHaystack::default());
        for (start, end) in spans {
            for limits in [FULL, limits(&mut rng)] {
                materialize_chunk(&term, start, end, limits, &mut new);
                legacy_materialize_chunk(&term, start, end, limits, &mut old);
                assert_eq!(
                    new, old,
                    "seed {seed}: rows {start}..={end} within {limits:?}"
                );
                work_limited += usize::from(new.work_limited);
                capacity_cut += usize::from(new.truncated && !new.work_limited);
            }
        }
    }
    assert!(
        work_limited >= 4_000,
        "{work_limited} haystacks cut by work"
    );
    assert!(capacity_cut >= 10_000, "{capacity_cut} haystacks cut short");
    assert!(long_chunks >= 50, "{long_chunks} chunks of the most rows");
}

/// Times the converted search readers against their old versions, in an
/// optimized build: `cargo test --release -p kettle-core reader_timings --
/// --ignored --nocapture`.
#[test]
#[ignore = "timing; run by hand with optimizations"]
fn search_reader_timings() {
    use std::hint::black_box;

    let term = timing_term(100_000);
    let top = term.topmost_line().0;
    let bottom = term.bottommost_line().0;
    let (mut new, mut old) = (SearchHaystack::default(), SearchHaystack::default());
    // What a count scan reads over all its turns: every chunk of the buffer.
    report(
        "every chunk of 100k lines",
        median_times(
            || {
                let mut start = top;
                while start <= bottom {
                    let end = forward_chunk_end(&term, start, bottom);
                    materialize_chunk(&term, start, end, FULL, &mut new);
                    start = end + 1;
                }
            },
            || {
                let mut start = top;
                while start <= bottom {
                    let end = legacy_forward_chunk_end(&term, start, bottom);
                    legacy_materialize_chunk(&term, start, end, FULL, &mut old);
                    start = end + 1;
                }
            },
        ),
    );
    // What a redraw reads to highlight the screen, scrolled back to a
    // wrapped line: its bounds, then its chunks.
    let view = (top..0)
        .find(|&line| term.grid().row_end(Line(line)).wraps)
        .unwrap()
        + 1;
    let screen = |bounds: fn(&Term<EventProxy>, SearchPoint, usize) -> (SearchPoint, bool),
                  chunk: fn(&Term<EventProxy>, i32, i32) -> i32,
                  read: &mut dyn FnMut(i32, i32)| {
        let low = bounds(
            &term,
            SearchPoint::new(view, 5),
            MAX_SEARCH_LOGICAL_LINE_CONTEXT,
        )
        .0;
        let mut start = low.line;
        while start < view + 50 {
            let end = chunk(&term, start, bottom);
            read(start, end);
            start = end + 1;
        }
    };
    report(
        "screen highlight, scrolled back (x100)",
        median_times(
            || {
                for _ in 0..100 {
                    screen(
                        bounded_line_search_left,
                        forward_chunk_end,
                        &mut |start, end| materialize_chunk(&term, start, end, FULL, &mut new),
                    );
                }
            },
            || {
                for _ in 0..100 {
                    screen(
                        legacy_bounded_line_search_left,
                        legacy_forward_chunk_end,
                        &mut |start, end| {
                            legacy_materialize_chunk(&term, start, end, FULL, &mut old)
                        },
                    );
                }
            },
        ),
    );
    let point = SearchPoint::new(view, 5);
    report(
        "line bounds of a wrapped line (x100k)",
        median_times(
            || {
                for _ in 0..100_000 {
                    black_box(bounded_line_search_left(&term, black_box(point), 256));
                    black_box(bounded_line_search_right(&term, black_box(point), 256));
                }
            },
            || {
                for _ in 0..100_000 {
                    black_box(legacy_bounded_line_search_left(
                        &term,
                        black_box(point),
                        256,
                    ));
                    black_box(legacy_bounded_line_search_right(
                        &term,
                        black_box(point),
                        256,
                    ));
                }
            },
        ),
    );
}
