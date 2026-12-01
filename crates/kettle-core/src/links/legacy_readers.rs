//! The link reader as it was before it read rows through the grid's row
//! visits, and a test that the current one gives the same links on varied
//! terminals.

use alacritty_terminal::grid::Scroll;
use alacritty_terminal::index::Point;

use super::*;
use crate::grid_text::legacy_readers::legacy_logical_line_into;
use crate::reader_tests::{Rng, median_times, report, timing_term, varied_term};

fn legacy_links_with_cwd(term: &Term<EventProxy>, cwd: Option<&str>) -> Vec<Link> {
    let grid = term.grid();
    let cols = grid.columns();
    let rows = grid.screen_lines();
    // Scan the VISIBLE viewport, not the active screen. A visible viewport row
    // `row` maps to grid line `row - display_offset` (alacritty addresses history
    // with NEGATIVE lines). `grid[Line(row)]` always reads the active (bottom)
    // screen, so while scrolled back it would return the active screen's links
    // and the renderer would paint their underlines over the scrolled-back history.
    // This mirrors the grid-absolute-to-viewport conversion the renderer uses for
    // cell decorations and selection.
    let off = grid.display_offset() as i32;
    let lines: Vec<i32> = (0..rows).map(|row| row as i32 - off).collect();
    let mut out: Vec<Link> = Vec::new();

    // OSC 8 runs: consecutive cells sharing a hyperlink URI. Each row's runs
    // are kept so autodetection skips the cells they already cover.
    // Columns already linked on each row, half-open.
    let mut covered: Vec<crate::hints::Taken> = (0..rows).map(|_| Default::default()).collect();
    let mut group = 0usize;
    for (row, &gl) in lines.iter().enumerate() {
        let mut c = 0usize;
        while c < cols {
            let cell = &grid[Point::new(Line(gl), Column(c))];
            if let Some(h) = cell.hyperlink() {
                let start = c;
                while c < cols {
                    let cc = &grid[Point::new(Line(gl), Column(c))];
                    // The same link, or the same target linked again beside
                    // it. A target past the cap is never compared by its
                    // bytes, which would cost its length at every cell.
                    match cc.hyperlink() {
                        Some(h2)
                            if std::ptr::eq(h2.uri(), h.uri())
                                || (h.uri().len() <= MAX_URL_BYTES && h2.uri() == h.uri()) =>
                        {
                            c += 1
                        }
                        _ => break,
                    }
                }
                let end = c.saturating_sub(1);
                // A refused or oversized target links nothing, but its cells
                // stay covered, so their text is not linked in its place.
                covered[row].insert(start, end + 1);
                if osc8_target_is_refused(&h) {
                    continue;
                }
                let continuation = row > 0 && start == 0 && {
                    let previous = &grid[Point::new(Line(lines[row - 1]), Column(cols - 1))];
                    previous
                        .flags
                        .contains(alacritty_terminal::term::cell::Flags::WRAPLINE)
                        && previous.hyperlink().as_ref() == Some(&h)
                };
                let previous_group = continuation
                    .then(|| out.last())
                    .flatten()
                    .filter(|link| {
                        link.row + 1 == row && link.end_col + 1 == cols && link.uri == h.uri()
                    })
                    .map(|link| link.group);
                let link_group = previous_group.unwrap_or_else(|| {
                    let next = group;
                    group += 1;
                    next
                });
                out.push(Link {
                    row,
                    start_col: start,
                    end_col: end,
                    uri: h.uri().to_string(),
                    group: link_group,
                    explicit: true,
                });
            } else {
                c += 1;
            }
        }
    }

    // Reuse the scan buffers across every logical line instead of allocating
    // per line each time links are recomputed (every redraw).
    let mut text = String::with_capacity(cols);
    let mut pos_of_byte: Vec<(usize, usize)> = Vec::with_capacity(cols * 2);
    let mut first = 0;
    while first < rows {
        let read = legacy_logical_line_into(grid, &lines, first, cols, &mut text, &mut pos_of_byte);
        // Any part of a token cut at the viewport edge may belong to a URL.
        let leading_end = text.find(char::is_whitespace).unwrap_or(text.len());
        let trailing_start = text
            .rfind(char::is_whitespace)
            .map_or(0, |at| at + text[at..].chars().next().unwrap().len_utf8());
        let fragment = move |start: usize, end: usize| {
            (read.cut_before && start < leading_end) || (read.cut_after && end > trailing_start)
        };
        let mut push =
            |start: usize, len: usize, uri: String, covered: &mut Vec<crate::hints::Taken>| {
                let mut segments = row_segments(&pos_of_byte, start, len);
                // A wide character's spacer cell is part of the link too.
                for (row, _, end) in &mut segments {
                    if *end + 1 < cols
                        && grid[Point::new(Line(lines[*row]), Column(*end))]
                            .flags
                            .contains(alacritty_terminal::term::cell::Flags::WIDE_CHAR)
                    {
                        *end += 1;
                    }
                }
                // Skip a match overlapping a link already found on any row it covers.
                if segments
                    .iter()
                    .any(|&(row, s, e)| covered[row].overlaps(s, e + 1))
                {
                    return;
                }
                for (row, s, e) in segments {
                    covered[row].insert(s, e + 1);
                    out.push(Link {
                        row,
                        start_col: s,
                        end_col: e,
                        uri: uri.clone(),
                        group,
                        explicit: false,
                    });
                }
                group += 1;
            };
        // Take a refused match's cells, so no piece of it links either.
        // An explicit link over some of its cells keeps them.
        let cover = |start: usize, len: usize, covered: &mut Vec<crate::hints::Taken>| {
            for (row, s, e) in row_segments(&pos_of_byte, start, len) {
                covered[row].fill(s, e + 1);
            }
        };
        for m in url_re().find_iter(&text) {
            // A URL an invisible character joins to the word before it is
            // part of that word, and no piece of it links.
            let Some((start, raw)) = url_match(&text, &m) else {
                cover(m.start(), m.len(), &mut covered);
                continue;
            };
            let matched = crate::url_trim::trim_trailing(raw);
            if fragment(start, m.end()) {
                continue;
            }
            // A scheme with nothing after it is no link, and its query is
            // not a local path (`https://?q=/etc/hosts`). Nor is a file link
            // that trimming would cut a dot run off.
            if !names_a_target(matched) || url_loses_a_dot_run(raw, matched, &text[m.end()..]) {
                cover(start, raw.len(), &mut covered);
                continue;
            }
            let uri = normalize_url(matched);
            push(start, matched.len(), uri, &mut covered);
        }
        // Text shaped like a URL of another scheme links nothing, and no
        // piece of it is a local path either.
        for m in url_shaped_re().find_iter(&text) {
            cover(m.start(), m.len(), &mut covered);
        }
        // A quoted path goes before bare ones, so they cannot take a piece
        // of it; its link covers a location suffix as a bare path's does.
        let quotes = crate::hints::Quotes::read(&text);
        for (start, end, close) in quotes.quoted_paths(&text) {
            if fragment(start - 1, close + 1) {
                continue;
            }
            // On a line with a quote that never closes, the string may be
            // read out of step: it links nothing, nor does a piece of it.
            if !quotes.certain() {
                cover(start, close - start, &mut covered);
                continue;
            }
            // The link covers a location suffix (`:12`), not the dot that
            // ends a sentence.
            let close = if text[end..close].starts_with(':') {
                close
            } else {
                end
            };
            match path_match_to_file_uri(&text[start..close], cwd) {
                Some(uri) => push(start, close - start, uri, &mut covered),
                // Refused (a climb, no directory to resolve against): no
                // piece of it may link either.
                None => cover(start, close - start, &mut covered),
            }
        }
        for (start, end, matched) in path_candidates(&text, &quotes) {
            if fragment(start, end) {
                continue;
            }
            // A colon alone also occurs in file, grep, cat and ls output.
            // Only a compiler diagnostic keyword identifies a numeric location.
            let path = if diagnostic_prefix_re().is_match(&text[start + matched.len()..]) {
                strip_parenthesized_location(matched)
            } else {
                matched
            };
            if let Some(uri) = path_match_to_file_uri(path, cwd) {
                push(start, matched.len(), uri, &mut covered);
            }
        }
        first = read.next;
    }
    // Reading order, as before: rows top to bottom, then columns.
    out.sort_by_key(|link| (link.row, link.start_col));
    out
}

#[test]
fn links_match_legacy() {
    // Links a wrap continued onto the next row, so a generator that stops
    // making them fails.
    let mut continued = 0;
    for seed in 0..1_000 {
        let mut rng = Rng::new(seed);
        let mut term = varied_term(&mut rng, 30);
        // The bottom, the top and somewhere between.
        let history = term.grid().history_size() as i32;
        for scroll in [
            Scroll::Bottom,
            Scroll::Top,
            Scroll::Delta(-(history / 2)),
            Scroll::Delta(1 + rng.below(4) as i32),
        ] {
            term.scroll_display(scroll);
            for cwd in [None, Some("/tmp/dir")] {
                let links = links_with_cwd(&term, cwd);
                assert_eq!(
                    format!("{links:?}"),
                    format!("{:?}", legacy_links_with_cwd(&term, cwd)),
                    "seed {seed}: links at offset {} in {cwd:?}",
                    term.grid().display_offset()
                );
                continued += links
                    .windows(2)
                    .filter(|pair| {
                        pair[0].explicit
                            && pair[1].row > pair[0].row
                            && pair[0].group == pair[1].group
                    })
                    .count();
            }
        }
    }
    assert!(
        continued >= 1_000,
        "{continued} links continued across a wrap"
    );
}

/// Times the converted link reader against its old version, in an
/// optimized build: `cargo test --release -p kettle-core reader_timings --
/// --ignored --nocapture`.
#[test]
#[ignore = "timing; run by hand with optimizations"]
fn link_reader_timings() {
    use std::hint::black_box;

    let mut term = timing_term(100_000);
    term.scroll_display(Scroll::Delta(50_000));
    report(
        "links in the viewport, scrolled back (x100)",
        median_times(
            || {
                for _ in 0..100 {
                    black_box(links_with_cwd(&term, Some("/tmp")));
                }
            },
            || {
                for _ in 0..100 {
                    black_box(legacy_links_with_cwd(&term, Some("/tmp")));
                }
            },
        ),
    );
}
