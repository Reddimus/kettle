//! The link reader from before row visits, compared with the current one as
//! [`crate::reader_tests`] describes.

use alacritty_terminal::grid::Scroll;
use alacritty_terminal::index::Point;

use super::*;
use crate::grid_text::legacy_readers::legacy_logical_line_into;
use crate::reader_tests::{Rng, median_times, report, timing_term, varied_term};

fn legacy_links_with_cwd(term: &Term<EventProxy>, cwd: Option<&str>) -> Vec<Link> {
    let grid = term.grid();
    let cols = grid.columns();
    let rows = grid.screen_lines();
    let off = grid.display_offset() as i32;
    let lines: Vec<i32> = (0..rows).map(|row| row as i32 - off).collect();
    let mut out: Vec<Link> = Vec::new();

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

    let mut text = String::with_capacity(cols);
    let mut pos_of_byte: Vec<(usize, usize)> = Vec::with_capacity(cols * 2);
    let mut first = 0;
    while first < rows {
        let read = legacy_logical_line_into(grid, &lines, first, cols, &mut text, &mut pos_of_byte);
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
                for (row, _, end) in &mut segments {
                    if *end + 1 < cols
                        && grid[Point::new(Line(lines[*row]), Column(*end))]
                            .flags
                            .contains(alacritty_terminal::term::cell::Flags::WIDE_CHAR)
                    {
                        *end += 1;
                    }
                }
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
        let cover = |start: usize, len: usize, covered: &mut Vec<crate::hints::Taken>| {
            for (row, s, e) in row_segments(&pos_of_byte, start, len) {
                covered[row].fill(s, e + 1);
            }
        };
        for m in url_re().find_iter(&text) {
            let Some((start, raw)) = url_match(&text, &m) else {
                cover(m.start(), m.len(), &mut covered);
                continue;
            };
            let matched = crate::url_trim::trim_trailing(raw);
            if fragment(start, m.end()) {
                continue;
            }
            if !names_a_target(matched) || url_loses_a_dot_run(raw, matched, &text[m.end()..]) {
                cover(start, raw.len(), &mut covered);
                continue;
            }
            let uri = normalize_url(matched);
            if !is_safe_url(&uri) {
                cover(start, raw.len(), &mut covered);
                continue;
            }
            push(start, matched.len(), uri, &mut covered);
        }
        for m in url_shaped_re().find_iter(&text) {
            cover(m.start(), m.len(), &mut covered);
        }
        let quotes = crate::hints::Quotes::read(&text);
        for (start, end, close) in quotes.quoted_paths(&text) {
            if fragment(start - 1, close + 1) {
                continue;
            }
            if !quotes.certain() {
                cover(start, close - start, &mut covered);
                continue;
            }
            let close = if text[end..close].starts_with(':') {
                close
            } else {
                end
            };
            match path_match_to_file_uri(&text[start..close], cwd) {
                Some(uri) => push(start, close - start, uri, &mut covered),
                None => cover(start, close - start, &mut covered),
            }
        }
        for (start, end, matched) in path_candidates(&text, &quotes) {
            if fragment(start, end) {
                continue;
            }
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
