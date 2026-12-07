//! Deterministic terminal output for the benchmarks and the performance gate.
//!
//! Every generator returns the same bytes on every run and platform, so a
//! benchmark in one crate and a gate workload in another measure the same
//! input. The first four mirror the payloads of the cross-terminal harness
//! (the archived `v3.3.0` `scripts/perf/gen-payloads.ps1`).

/// One mebibyte, the size of the flood corpora.
pub const MIB: usize = 1 << 20;

/// Pure ASCII lines: the bulk-copy fast path, and a scrolling stream.
pub fn plain_flood(len: usize) -> Vec<u8> {
    repeat_until(len, |out| {
        out.extend_from_slice(b"The quick brown fox jumps over the lazy dog 0123456789\r\n");
    })
}

/// Short coloured words (`ESC [3Xm word`): many tiny escapes, the worst
/// case for a scan that restarts after each one.
pub fn sgr_heavy(len: usize) -> Vec<u8> {
    let mut color = 0u8;
    repeat_until(len, |out| {
        out.extend_from_slice(format!("\x1b[3{}mword\x1b[0m ", color % 8).as_bytes());
        color = color.wrapping_add(1);
        if color.is_multiple_of(16) {
            out.extend_from_slice(b"\r\n");
        }
    })
}

/// Title, working-directory and prompt-mark OSC sequences between text.
pub fn osc_spam(len: usize) -> Vec<u8> {
    let mut n = 0u32;
    repeat_until(len, |out| {
        out.extend_from_slice(format!("\x1b]2;title {n}\x07").as_bytes());
        out.extend_from_slice(b"\x1b]7;file://host/tmp/dir\x1b\\");
        out.extend_from_slice(b"\x1b]133;A\x07$ some prompt text\r\n");
        n = n.wrapping_add(1);
    })
}

/// CJK prose, emoji and Cyrillic, with no escapes. `0x90`, `0x9d` and
/// `0x9f` are C1 control values and also ordinary UTF-8 continuation bytes
/// (U+1F41D is `F0 9F 90 9D`), so this catches a scan that pays per non-ASCII
/// character to rule them out.
pub fn non_ascii_flood(len: usize) -> Vec<u8> {
    repeat_until(len, |out| {
        out.extend_from_slice("吾輩は猫である。名前はまだ無い。".as_bytes());
        out.extend_from_slice("\u{1F41D}\u{1F41D}\u{1F41D} привет ✳\r\n".as_bytes());
    })
}

/// A full-screen program redrawing every row of a `cols` x `rows` screen,
/// `frames` times: a cursor move per row, a few colour changes, and text
/// that differs from frame to frame, as `htop` or an editor repaint does.
pub fn full_redraw(cols: usize, rows: usize, frames: usize) -> Vec<u8> {
    (0..frames)
        .flat_map(|frame| redraw_frame(cols, rows, frame))
        .collect()
}

/// Repaint `frame` of [`full_redraw`], inside one synchronized update.
pub fn redraw_frame(cols: usize, rows: usize, frame: usize) -> Vec<u8> {
    let mut out = b"\x1b[?2026h\x1b[H".to_vec();
    for row in 0..rows {
        out.extend_from_slice(format!("\x1b[{};1H", row + 1).as_bytes());
        out.extend_from_slice(redraw_row(cols, row, frame).as_bytes());
    }
    out.extend_from_slice(b"\x1b[?2026l");
    out
}

/// The text of one `full_redraw` row: `cols` cells of ASCII in three colour
/// runs, unique to its row and frame.
fn redraw_row(cols: usize, row: usize, frame: usize) -> String {
    let words = [
        "alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel",
    ];
    let mut text = format!("{frame:>6} {row:>3} ");
    let mut word = (row * 3 + frame) % words.len();
    while text.len() < cols {
        text.push_str(words[word]);
        text.push(' ');
        word = (word + 1) % words.len();
    }
    text.truncate(cols);
    let (a, b) = (cols / 3, 2 * cols / 3);
    let color = 31 + (row + frame) % 6;
    format!(
        "\x1b[1;{color}m{}\x1b[0m{}\x1b[7m{}\x1b[0m",
        &text[..a],
        &text[a..b],
        &text[b..]
    )
}

/// A log line of `cols` cells or fewer for scrolling output: a coloured
/// level, a counter, and text.
pub fn log_line(n: usize) -> String {
    let levels = [
        ("32", "INFO"),
        ("33", "WARN"),
        ("36", "DEBUG"),
        ("31", "ERROR"),
    ];
    let (color, level) = levels[n % levels.len()];
    format!(
        "\x1b[{color}m{level:<5}\x1b[0m {n:>8} worker {} finished batch {} in {} ms\r\n",
        n % 17,
        n * 7 % 1000,
        n * 13 % 97
    )
}

fn repeat_until(len: usize, mut unit: impl FnMut(&mut Vec<u8>)) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + 256);
    while out.len() < len {
        unit(&mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floods_reach_their_length_and_stay_valid_utf8() {
        for corpus in [
            plain_flood(MIB),
            sgr_heavy(MIB),
            osc_spam(MIB),
            non_ascii_flood(MIB),
        ] {
            assert!(corpus.len() >= MIB);
            assert!(std::str::from_utf8(&corpus).is_ok());
        }
    }

    #[test]
    fn a_redraw_row_fills_exactly_its_columns() {
        for row in 0..5 {
            let text = redraw_row(187, row, 3);
            let mut visible = String::new();
            let mut escape = false;
            for c in text.chars() {
                match (escape, c) {
                    (false, '\x1b') => escape = true,
                    (true, 'm') => escape = false,
                    (true, _) => {}
                    (false, c) => visible.push(c),
                }
            }
            assert_eq!(visible.len(), 187);
        }
    }

    #[test]
    fn generators_are_deterministic() {
        assert_eq!(full_redraw(80, 24, 2), full_redraw(80, 24, 2));
        assert_eq!(log_line(5), log_line(5));
        assert_ne!(log_line(5), log_line(6));
    }
}
