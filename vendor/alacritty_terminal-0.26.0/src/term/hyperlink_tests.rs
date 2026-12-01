use super::*;
use crate::event::VoidListener;
use crate::term::cell::{
    HYPERLINK_OVERHEAD_BYTES, Hyperlink, MAX_HYPERLINK_ID_BYTES, MAX_HYPERLINK_URI_BYTES,
};
use crate::term::test::TermSize;
use crate::vte::ansi::Processor;

fn terminal(history: usize, hyperlink_bytes: usize) -> (Term<VoidListener>, Processor) {
    let config = Config {
        scrolling_history: history,
        hyperlink_bytes,
        ..Config::default()
    };
    (
        Term::new(config, &TermSize::new(20, 4), VoidListener),
        Processor::new(),
    )
}

fn address(len: usize, tag: usize) -> String {
    let mut uri = format!("https://x.test/{tag:08}/");
    uri.push_str(&"a".repeat(len - uri.len()));
    uri
}

fn print_link(term: &mut Term<VoidListener>, parser: &mut Processor, id: &str, uri: &str) {
    let open = if id.is_empty() {
        String::new()
    } else {
        format!("id={id}")
    };
    parser.advance(
        term,
        format!("\x1b]8;{open};{uri}\x1b\\link\x1b]8;;\x1b\\\r\n").as_bytes(),
    );
}

/// The link on the line above the cursor: the one `print_link` printed last.
fn last_link(term: &Term<VoidListener>) -> Option<Hyperlink> {
    let line = term.grid().cursor.point.line - 1i32;
    term.grid()[line][Column(0)].hyperlink()
}

#[test]
fn an_address_at_the_cap_is_kept_whole() {
    let (mut term, mut parser) = terminal(100, 0);
    let uri = address(MAX_HYPERLINK_URI_BYTES, 1);
    print_link(&mut term, &mut parser, "", &uri);
    let link = last_link(&term).expect("linked");
    assert_eq!(link.uri(), uri);
    assert!(!link.is_refused());
}

#[test]
fn an_address_over_the_cap_is_refused_not_truncated() {
    for len in [MAX_HYPERLINK_URI_BYTES + 1, 64 * 1024, 1024 * 1024] {
        let (mut term, mut parser) = terminal(100, 0);
        print_link(&mut term, &mut parser, "a", &address(len, 1));
        // Every cell of the link keeps a link, so the text is not read as an
        // address of its own, but nothing of the address is kept.
        for column in 0..4 {
            let link = term.grid()[Line(0)][Column(column)]
                .hyperlink()
                .expect("covered");
            assert!(link.is_refused());
            assert_eq!(link.uri(), "");
        }
        assert_eq!(term.grid()[Line(0)][Column(4)].hyperlink(), None);
        assert_eq!(term.hyperlink_budget().used(), 0);
    }
}

#[test]
fn an_overlong_id_is_ignored() {
    let (mut term, mut parser) = terminal(100, 0);
    let kept = "k".repeat(MAX_HYPERLINK_ID_BYTES);
    print_link(&mut term, &mut parser, &kept, "https://x.test/a");
    assert_eq!(last_link(&term).unwrap().id(), kept);

    let long = "i".repeat(MAX_HYPERLINK_ID_BYTES + 1);
    print_link(&mut term, &mut parser, &long, "https://x.test/b");
    let link = last_link(&term).unwrap();
    assert_eq!(link.uri(), "https://x.test/b");
    assert_ne!(link.id(), long);
    assert!(link.id().len() < 32, "a generated id");
}

#[test]
fn the_budget_counts_links_until_the_history_drops_them() {
    let (mut term, mut parser) = terminal(8, 0);
    let uri = address(1000, 0);
    let one = uri.len() + "x".len() + HYPERLINK_OVERHEAD_BYTES;
    print_link(&mut term, &mut parser, "x", &uri);
    assert_eq!(term.hyperlink_budget().used(), one);

    // Distinct links, one per line, in a 4-line screen with 8 lines of
    // history: at most 12 of them can still be held.
    for tag in 1..100 {
        print_link(&mut term, &mut parser, "x", &address(1000, tag));
    }
    let held = term.hyperlink_budget().used();
    assert!(held <= 12 * one, "{held} bytes for at most 12 links");
    assert!(held >= 8 * one, "{held}");

    // Once plain output has pushed every link row out, every charge is back.
    parser.advance(&mut term, "plain\r\n".repeat(20).as_bytes());
    assert_eq!(term.hyperlink_budget().used(), 0);
}

#[test]
fn links_past_the_limit_are_refused_until_older_ones_are_gone() {
    let uri_len = 1000;
    let one = uri_len + "x".len() + HYPERLINK_OVERHEAD_BYTES;
    let (mut term, mut parser) = terminal(2, 3 * one);
    for tag in 0..3 {
        print_link(&mut term, &mut parser, "x", &address(uri_len, tag));
    }
    assert_eq!(term.hyperlink_budget().used(), 3 * one);
    print_link(&mut term, &mut parser, "x", &address(uri_len, 3));
    let refused = last_link(&term).expect("covered");
    assert!(refused.is_refused());
    assert_eq!(term.hyperlink_budget().used(), 3 * one);

    // Output that pushes the links out of the history frees the budget.
    parser.advance(&mut term, "plain\r\n".repeat(10).as_bytes());
    assert_eq!(term.hyperlink_budget().used(), 0);
    let uri = address(uri_len, 4);
    print_link(&mut term, &mut parser, "x", &uri);
    assert_eq!(last_link(&term).unwrap().uri(), uri);
}

#[test]
fn a_new_limit_applies_to_the_next_link() {
    let (mut term, mut parser) = terminal(100, 0);
    print_link(&mut term, &mut parser, "", "https://x.test/a");
    let used = term.hyperlink_budget().used();
    assert!(used > 0);

    let config = Config {
        scrolling_history: 100,
        hyperlink_bytes: used,
        ..Config::default()
    };
    term.set_options(config);
    assert_eq!(term.hyperlink_budget().limit(), used);
    // The kept link stays; one more does not fit.
    assert_eq!(last_link(&term).unwrap().uri(), "https://x.test/a");
    print_link(&mut term, &mut parser, "", "https://x.test/b");
    assert!(last_link(&term).unwrap().is_refused());

    term.hyperlink_budget().set_limit(0);
    print_link(&mut term, &mut parser, "", "https://x.test/c");
    assert_eq!(last_link(&term).unwrap().uri(), "https://x.test/c");
}

#[test]
fn links_are_charged_once_however_many_cells_hold_them() {
    let (mut term, mut parser) = terminal(100, 0);
    parser.advance(
        &mut term,
        b"\x1b]8;;https://x.test/a\x1b\\a link over twenty cells wraps\x1b]8;;\x1b\\\r\n",
    );
    let one =
        "https://x.test/a".len() + last_link(&term).unwrap().id().len() + HYPERLINK_OVERHEAD_BYTES;
    assert_eq!(term.hyperlink_budget().used(), one);
    assert_eq!(
        term.grid()[Line(0)][Column(0)].hyperlink(),
        term.grid()[Line(1)][Column(0)].hyperlink()
    );
}
