//! Shared test fixtures and source-guard helpers for Kettle's workspace tests.

#[cfg(unix)]
mod executable;
mod log_capture;
pub mod mutate;
pub mod perf_corpus;
pub mod perf_gate;
#[cfg(unix)]
pub use executable::{copy_executable_fixture, write_executable_fixture};
pub use log_capture::lines_logged;

use std::path::Path;

/// Remove test-only items so source guards cannot match their own assertions.
///
/// Predicates that cannot hold outside tests are removed; mixed predicates such
/// as `any(unix, test)` remain. The lightweight item parser does not support a
/// braced macro in return-type position or test attributes on private named
/// fields or match arms. It panics on unsupported or unlexable input rather
/// than returning a slice that may still contain the test module.
pub fn production_source(src: &str) -> String {
    let normalized = src.replace("\r\n", "\n");
    strip_test_items(&normalized).unwrap_or_else(|()| {
        panic!(
            "production_source could not lex this source, so it cannot prove the \
             slice excludes test items. Returning the input unchanged would let \
             every guard built on it satisfy itself again, so this fails closed."
        )
    })
}

/// `src` with every comment, and every string, byte-string and char literal,
/// blanked to spaces (newlines kept, so offsets and lines still match), so a
/// guard that looks for code cannot be satisfied by a comment or a string
/// that only mentions it. Panics on unlexable input, like
/// [`production_source`].
pub fn code_only(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut code = bytes.to_vec();
    let mut cursor = 0;
    while cursor < bytes.len() {
        match skip_lexeme(bytes, cursor) {
            Ok(Some(end)) => {
                for byte in &mut code[cursor..end] {
                    if *byte != b'\n' {
                        *byte = b' ';
                    }
                }
                cursor = end;
            }
            Ok(None) => cursor += 1,
            Err(()) => panic!("code_only could not lex this source"),
        }
    }
    // Whole lexemes start and end at ASCII delimiters, so blanking them
    // never splits a character.
    String::from_utf8(code).expect("blanking whole lexemes keeps UTF-8")
}

/// The body of `fn name(` in `source`, up to its closing brace at method
/// indentation. Panics when `source` has no such function.
pub fn method_body<'a>(source: &'a str, name: &str) -> &'a str {
    source
        .split(&format!("fn {name}("))
        .nth(1)
        .and_then(|rest| rest.split("\n    }\n").next())
        .unwrap_or_else(|| panic!("{name} present"))
}

fn strip_test_items(src: &str) -> Result<String, ()> {
    let bytes = src.as_bytes();
    let mut production = String::with_capacity(src.len());
    let mut copied_through = 0;
    let mut cursor = 0;

    // Start of the doc-comment run immediately preceding `cursor`, tracked as
    // the forward lex proceeds.
    //
    // Recovering it afterwards by searching backwards for `/*` is unsound. That
    // search pairs a `// */` line with an already-closed doc comment further up
    // and deletes every line between them, which a negative guard reads as a
    // pass. `skip_lexeme` already walks comments correctly going forward, so
    // the position is recorded there.
    let mut doc_start: Option<usize> = None;

    while cursor < bytes.len() {
        if let Some(end) = skip_lexeme(bytes, cursor)? {
            if is_line_leading_doc_comment(bytes, cursor) {
                // Record the LINE start, not the `///` token, so an indented
                // doc comment is removed along with its indentation.
                let line_start = src[..cursor].rfind('\n').map_or(0, |newline| newline + 1);
                doc_start.get_or_insert(line_start);
            } else {
                // A string literal, or a comment that is not documentation.
                // Either way the run of docs attached to whatever follows has
                // been broken.
                doc_start = None;
            }
            cursor = end;
            continue;
        }

        if bytes[cursor] != b'#' {
            if !bytes[cursor].is_ascii_whitespace() {
                doc_start = None;
            }
            cursor += 1;
            continue;
        }

        let Some(first_attribute) = parse_attribute(bytes, cursor)? else {
            doc_start = None;
            cursor += 1;
            continue;
        };
        let mut has_test_cfg = first_attribute.has_test_cfg;
        let mut attributes_end = first_attribute.end;

        loop {
            let next = skip_trivia(bytes, attributes_end)?;
            let Some(attribute) = parse_attribute(bytes, next)? else {
                break;
            };
            has_test_cfg |= attribute.has_test_cfg;
            attributes_end = attribute.end;
        }

        if !has_test_cfg {
            doc_start = None;
            cursor = attributes_end;
            continue;
        }

        // Remove the attached doc comments along with the item: prose is
        // searchable text, so a needle quoted in a test item's documentation
        // would outlive the item and satisfy a guard on its own. Only a run
        // recorded by the forward lex counts, and only when nothing but
        // whitespace separates it from the attribute.
        let line_start = src[..cursor].rfind('\n').map_or(0, |newline| newline + 1);
        let attribute_starts_its_line = bytes[line_start..cursor]
            .iter()
            .all(u8::is_ascii_whitespace);
        let removal_start = match doc_start {
            Some(start) => start,
            _ => {
                if attribute_starts_its_line {
                    line_start
                } else {
                    cursor
                }
            }
        };
        let item_start = skip_trivia(bytes, attributes_end)?;
        let item_end = find_item_end(bytes, item_start)?;

        production.push_str(&src[copied_through..removal_start]);
        copied_through = item_end;
        cursor = item_end;
        doc_start = None;
    }

    production.push_str(&src[copied_through..]);
    Ok(production)
}

/// True when a comment beginning at `start` is documentation that leads its
/// line — `///` or `/** … */`, with only whitespace before it.
///
/// A plain `//` or `/* … */` is deliberately excluded: it may document the
/// PRECEDING production item, and removing production text is the worse
/// failure, since a negative guard (`!src.contains(...)`) then passes while
/// protecting nothing.
fn is_line_leading_doc_comment(bytes: &[u8], start: usize) -> bool {
    let is_doc = match bytes.get(start..start + 3) {
        Some(b"///") => bytes.get(start + 3) != Some(&b'/'),
        Some(b"/**") => bytes.get(start + 3) != Some(&b'*') && bytes.get(start + 3) != Some(&b'/'),
        _ => false,
    };
    if !is_doc {
        return false;
    }
    bytes[..start]
        .iter()
        .rev()
        .take_while(|byte| **byte != b'\n')
        .all(u8::is_ascii_whitespace)
}

#[derive(Clone, Copy)]
struct Attribute {
    end: usize,
    has_test_cfg: bool,
}

fn parse_attribute(bytes: &[u8], start: usize) -> Result<Option<Attribute>, ()> {
    if bytes.get(start) != Some(&b'#') {
        return Ok(None);
    }

    let mut cursor = start + 1;
    while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
        cursor += 1;
    }
    let inner = bytes.get(cursor) == Some(&b'!');
    if inner {
        cursor = skip_trivia(bytes, cursor + 1)?;
    }
    if bytes.get(cursor) != Some(&b'[') {
        return Ok(None);
    }

    let contents_start = cursor + 1;
    let mut depth = 1usize;
    cursor = contents_start;
    while cursor < bytes.len() {
        if let Some(end) = skip_lexeme(bytes, cursor)? {
            cursor = end;
            continue;
        }
        match bytes[cursor] {
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    let has_test_cfg = cfg_is_test_only(&bytes[contents_start..cursor])?;
                    if inner {
                        // Removing the next item would leave the rest of the
                        // test-only enclosing scope in the production slice.
                        return if has_test_cfg { Err(()) } else { Ok(None) };
                    }
                    return Ok(Some(Attribute {
                        end: cursor + 1,
                        has_test_cfg,
                    }));
                }
            }
            _ => {}
        }
        cursor += 1;
    }
    Err(())
}

/// A `cfg` predicate evaluated with `test = false` and every other atom
/// unknown, because we only know one of the configuration's values.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tri {
    False,
    True,
    Unknown,
}

impl Tri {
    fn not(self) -> Self {
        match self {
            Tri::False => Tri::True,
            Tri::True => Tri::False,
            Tri::Unknown => Tri::Unknown,
        }
    }
}

/// True when the item cannot appear in a non-test build.
///
/// Presence of the `test` identifier is not the question, and treating it as
/// one silently deletes production code. `#[cfg(any(unix, test))]` compiles on
/// every Unix build and `#[cfg(not(test))]` is production-*only*, yet both
/// mention `test`. Stripping either removes real code from the slice, which
/// makes a negative guard (`!src.contains(...)`) pass while protecting nothing.
///
/// So evaluate the predicate three-valued with `test = false`: strip only when
/// the result is definitely `False`, i.e. the item cannot exist in a non-test
/// build no matter what the other atoms are.
fn cfg_is_test_only(contents: &[u8]) -> Result<bool, ()> {
    cfg_is_test_only_at(contents, 0)
}

fn cfg_is_test_only_at(contents: &[u8], depth: usize) -> Result<bool, ()> {
    if depth >= 128 {
        return Err(());
    }
    let mut cursor = skip_trivia(contents, 0)?;
    let Some((name, end)) = identifier(contents, cursor) else {
        return Ok(false);
    };
    cursor = skip_trivia(contents, end)?;
    if name == b"test" && cursor == contents.len() {
        return Ok(true);
    }
    if name != b"cfg" && name != b"cfg_attr" {
        return Ok(false);
    }
    if contents.get(cursor) != Some(&b'(') {
        return Ok(false);
    }
    let (value, next) = eval_predicate(contents, cursor + 1)?;
    if name == b"cfg" {
        return Ok(value == Tri::False);
    }
    // A conditional attribute can remove production only when its predicate
    // is definitely true with `test = false`.
    if value != Tri::True {
        return Ok(false);
    }
    cursor = skip_trivia(contents, next)?;
    while contents.get(cursor) == Some(&b',') {
        cursor = skip_trivia(contents, cursor + 1)?;
        let start = cursor;
        while cursor < contents.len() {
            if let Some(end) = skip_lexeme(contents, cursor)? {
                cursor = end;
                continue;
            }
            match contents[cursor] {
                b'(' => cursor = matching_delimiter_end(contents, cursor, b'(', b')')?,
                b'[' => cursor = matching_delimiter_end(contents, cursor, b'[', b']')?,
                b'{' => cursor = matching_delimiter_end(contents, cursor, b'{', b'}')?,
                b',' | b')' => break,
                _ => cursor += 1,
            }
        }
        if cfg_is_test_only_at(&contents[start..cursor], depth + 1)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Evaluate one predicate starting at `cursor`, returning its value and the
/// offset just past it. `cursor` sits immediately after the opening `(` of the
/// enclosing list, or at the start of a bare predicate.
fn eval_predicate(contents: &[u8], cursor: usize) -> Result<(Tri, usize), ()> {
    let mut cursor = skip_trivia(contents, cursor)?;
    let Some((name, end)) = identifier(contents, cursor) else {
        return Err(());
    };
    cursor = skip_trivia(contents, end)?;

    // `key = "value"` and bare identifiers other than `test`, `true`, and
    // `false` are unknown to us.
    if contents.get(cursor) != Some(&b'(') {
        if contents.get(cursor) == Some(&b'=') {
            cursor = skip_trivia(contents, cursor + 1)?;
            cursor = match skip_lexeme(contents, cursor)? {
                Some(end) => end,
                None => return Err(()),
            };
            return Ok((Tri::Unknown, cursor));
        }
        // `cfg(true)` / `cfg(false)` are boolean literals, stable since 1.79 and
        // usable at this workspace's 1.95 MSRV. `false` means the item exists in
        // no build at all, so it is safe to drop from a production slice.
        let value = match name {
            b"test" | b"false" => Tri::False,
            b"true" => Tri::True,
            _ => Tri::Unknown,
        };
        return Ok((value, cursor));
    }

    // A list form: not(..), all(..), any(..).
    cursor += 1;
    let mut values = Vec::new();
    loop {
        cursor = skip_trivia(contents, cursor)?;
        match contents.get(cursor) {
            Some(b')') => {
                cursor += 1;
                break;
            }
            Some(b',') => {
                cursor += 1;
                continue;
            }
            Some(_) => {
                let (value, next) = eval_predicate(contents, cursor)?;
                values.push(value);
                cursor = next;
            }
            None => return Err(()),
        }
    }

    let combined = match name {
        b"not" => {
            if values.len() != 1 {
                return Err(());
            }
            values[0].not()
        }
        b"all" => {
            if values.contains(&Tri::False) {
                Tri::False
            } else if values.iter().all(|v| *v == Tri::True) {
                Tri::True
            } else {
                Tri::Unknown
            }
        }
        b"any" => {
            if values.contains(&Tri::True) {
                Tri::True
            } else if values.iter().all(|v| *v == Tri::False) {
                // An empty `any()` is false in Rust, which matches this arm.
                Tri::False
            } else {
                Tri::Unknown
            }
        }
        // An unrecognised list form (a proc-macro cfg extension, say) tells us
        // nothing; assume it can appear in production rather than delete it.
        _ => Tri::Unknown,
    };
    Ok((combined, cursor))
}

/// Parse one identifier, accepting the raw form.
///
/// `r#test` is exactly equivalent to `test` in a `cfg` predicate. Parsing only
/// the leading `r` leaves the rest of the token unconsumed, the predicate
/// evaluates to Unknown, and the test-only item survives into the "production"
/// slice — which is the self-satisfying state this helper exists to prevent.
fn identifier(bytes: &[u8], start: usize) -> Option<(&[u8], usize)> {
    // A raw identifier: `r#ident`. Skip the sigil and return the bare name, so
    // callers compare against `test` without knowing which form was written.
    let start = if bytes.get(start) == Some(&b'r') && bytes.get(start + 1) == Some(&b'#') {
        start + 2
    } else {
        start
    };
    let first = *bytes.get(start)?;
    if !(first == b'_' || first.is_ascii_alphabetic() || first >= 0x80) {
        return None;
    }
    let mut end = start + 1;
    while bytes
        .get(end)
        .is_some_and(|byte| *byte == b'_' || byte.is_ascii_alphanumeric() || *byte >= 0x80)
    {
        end += 1;
    }
    Some((&bytes[start..end], end))
}

fn skip_trivia(bytes: &[u8], mut cursor: usize) -> Result<usize, ()> {
    loop {
        while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
            cursor += 1;
        }
        if bytes.get(cursor..cursor + 2) == Some(b"//")
            || bytes.get(cursor..cursor + 2) == Some(b"/*")
        {
            cursor = skip_lexeme(bytes, cursor)?.ok_or(())?;
        } else {
            return Ok(cursor);
        }
    }
}

fn find_item_end(bytes: &[u8], mut cursor: usize) -> Result<usize, ()> {
    if cursor >= bytes.len() {
        return Err(());
    }

    let mut is_public_field = false;
    if let Some((word, end)) = identifier(bytes, cursor) {
        let mut end = skip_trivia(bytes, end)?;
        if bytes.get(end) == Some(&b'(') {
            end = matching_delimiter_end(bytes, end, b'(', b')')?;
            end = skip_trivia(bytes, end)?;
        }
        // Unit and tuple variants have neither a body nor a semicolon.
        match bytes.get(end) {
            Some(b',') => return Ok(end + 1),
            Some(b'}') => return Ok(end),
            Some(b'=') => return Err(()),
            _ => {}
        }
        // Visibility distinguishes a field declaration from an initializer.
        if word == b"pub"
            && let Some((_, name_end)) = identifier(bytes, end)
        {
            let after_name = skip_trivia(bytes, name_end)?;
            is_public_field =
                bytes.get(after_name) == Some(&b':') && bytes.get(after_name + 1) != Some(&b':');
        }
    }

    let requires_semicolon = item_requires_semicolon(bytes, cursor)?;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut brace_depth = 0usize;
    let mut angle_depth = 0usize;
    let mut is_function = false;
    let mut last_identifier_end = cursor;
    while cursor < bytes.len() {
        if let Some(end) = skip_lexeme(bytes, cursor)? {
            cursor = end;
            continue;
        }
        if !requires_semicolon && paren_depth == 0 && bracket_depth == 0 && angle_depth == 0 {
            if let Some((word, end)) = identifier(bytes, cursor) {
                is_function |= word == b"fn";
                last_identifier_end = end;
                cursor = end;
                continue;
            }
            if is_function
                && bytes[cursor] == b'!'
                && skip_trivia(bytes, last_identifier_end)? == cursor
            {
                let next = skip_trivia(bytes, cursor + 1)?;
                if bytes.get(next) == Some(&b'{') {
                    return Err(());
                }
            }
        }
        if !requires_semicolon
            && paren_depth == 0
            && bracket_depth == 0
            && (angle_depth > 0 || is_public_field)
            && bytes[cursor] == b'{'
        {
            cursor = matching_brace_end(bytes, cursor)?;
            continue;
        }
        match bytes[cursor] {
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.checked_sub(1).ok_or(())?,
            b'[' => bracket_depth += 1,
            b']' => bracket_depth = bracket_depth.checked_sub(1).ok_or(())?,
            b'<' if !requires_semicolon && paren_depth == 0 && bracket_depth == 0 => {
                angle_depth += 1;
            }
            b'>' if !requires_semicolon
                && paren_depth == 0
                && bracket_depth == 0
                && angle_depth > 0
                && bytes[cursor - 1] != b'-' =>
            {
                angle_depth -= 1;
            }
            b'{' if requires_semicolon => brace_depth += 1,
            b'}' if requires_semicolon && brace_depth > 0 => brace_depth -= 1,
            b'{' if paren_depth == 0 && bracket_depth == 0 && angle_depth == 0 => {
                let mut end = matching_brace_end(bytes, cursor)?;
                while matches!(bytes.get(end), Some(b' ' | b'\t' | b'\r')) {
                    end += 1;
                }
                if bytes.get(end) == Some(&b';') {
                    end += 1;
                }
                return Ok(end);
            }
            b';' if paren_depth == 0
                && bracket_depth == 0
                && brace_depth == 0
                && angle_depth == 0 =>
            {
                return Ok(cursor + 1);
            }
            b',' if is_public_field
                && paren_depth == 0
                && bracket_depth == 0
                && angle_depth == 0 =>
            {
                return Ok(cursor + 1);
            }
            b'}' if paren_depth == 0
                && bracket_depth == 0
                && brace_depth == 0
                && angle_depth == 0 =>
            {
                return if is_public_field { Ok(cursor) } else { Err(()) };
            }
            _ => {}
        }
        cursor += 1;
    }
    Err(())
}

fn item_requires_semicolon(bytes: &[u8], mut cursor: usize) -> Result<bool, ()> {
    cursor = skip_trivia(bytes, cursor)?;
    let Some((mut word, end)) = identifier(bytes, cursor) else {
        return Ok(false);
    };
    cursor = end;

    if word == b"pub" {
        cursor = skip_trivia(bytes, cursor)?;
        if bytes.get(cursor) == Some(&b'(') {
            cursor = matching_delimiter_end(bytes, cursor, b'(', b')')?;
            cursor = skip_trivia(bytes, cursor)?;
        }
        let Some((next, end)) = identifier(bytes, cursor) else {
            return Ok(false);
        };
        word = next;
        cursor = end;
    }

    if matches!(word, b"use" | b"type" | b"static") {
        return Ok(true);
    }
    if word == b"extern" {
        cursor = skip_trivia(bytes, cursor)?;
        return Ok(identifier(bytes, cursor).is_some_and(|(next, _)| next == b"crate"));
    }
    if word != b"const" {
        return Ok(false);
    }

    loop {
        cursor = skip_trivia(bytes, cursor)?;
        if let Some(end) = skip_lexeme(bytes, cursor)? {
            cursor = end;
            continue;
        }
        let Some((next, end)) = identifier(bytes, cursor) else {
            return Ok(true);
        };
        match next {
            b"fn" => return Ok(false),
            b"async" | b"unsafe" | b"extern" => cursor = end,
            _ => return Ok(true),
        }
    }
}

fn matching_delimiter_end(
    bytes: &[u8],
    mut cursor: usize,
    open: u8,
    close: u8,
) -> Result<usize, ()> {
    let mut depth = 0usize;
    while cursor < bytes.len() {
        if let Some(end) = skip_lexeme(bytes, cursor)? {
            cursor = end;
            continue;
        }
        if bytes[cursor] == open {
            depth += 1;
        } else if bytes[cursor] == close {
            depth = depth.checked_sub(1).ok_or(())?;
            if depth == 0 {
                return Ok(cursor + 1);
            }
        }
        cursor += 1;
    }
    Err(())
}

fn matching_brace_end(bytes: &[u8], mut cursor: usize) -> Result<usize, ()> {
    let mut depth = 0usize;
    while cursor < bytes.len() {
        if let Some(end) = skip_lexeme(bytes, cursor)? {
            cursor = end;
            continue;
        }
        match bytes[cursor] {
            b'{' => depth += 1,
            b'}' => {
                depth = depth.checked_sub(1).ok_or(())?;
                if depth == 0 {
                    return Ok(cursor + 1);
                }
            }
            _ => {}
        }
        cursor += 1;
    }
    Err(())
}

fn skip_lexeme(bytes: &[u8], start: usize) -> Result<Option<usize>, ()> {
    if bytes.get(start..start + 2) == Some(b"//") {
        return Ok(Some(
            bytes[start + 2..]
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or(bytes.len(), |offset| start + 2 + offset),
        ));
    }
    if bytes.get(start..start + 2) == Some(b"/*") {
        let mut depth = 1usize;
        let mut cursor = start + 2;
        while cursor < bytes.len() {
            if bytes.get(cursor..cursor + 2) == Some(b"/*") {
                depth += 1;
                cursor += 2;
            } else if bytes.get(cursor..cursor + 2) == Some(b"*/") {
                depth -= 1;
                cursor += 2;
                if depth == 0 {
                    return Ok(Some(cursor));
                }
            } else {
                cursor += 1;
            }
        }
        return Err(());
    }
    if let Some(end) = skip_raw_string(bytes, start)? {
        return Ok(Some(end));
    }
    if bytes.get(start) == Some(&b'"')
        || bytes.get(start..start + 2) == Some(b"b\"")
        || bytes.get(start..start + 2) == Some(b"c\"")
    {
        let quote = if bytes[start] == b'"' {
            start
        } else {
            start + 1
        };
        return Ok(Some(skip_quoted(bytes, quote, b'"')?));
    }
    if bytes.get(start..start + 2) == Some(b"b'") {
        return Ok(Some(skip_quoted(bytes, start + 1, b'\'')?));
    }
    if bytes.get(start) == Some(&b'\'') && looks_like_char_literal(bytes, start) {
        return Ok(Some(skip_quoted(bytes, start, b'\'')?));
    }
    Ok(None)
}

fn skip_raw_string(bytes: &[u8], start: usize) -> Result<Option<usize>, ()> {
    let mut cursor = match bytes.get(start..) {
        Some([b'r', ..]) => start + 1,
        Some([b'b' | b'c', b'r', ..]) => start + 2,
        _ => return Ok(None),
    };
    let hashes_start = cursor;
    while bytes.get(cursor) == Some(&b'#') {
        cursor += 1;
    }
    if bytes.get(cursor) != Some(&b'"') {
        return Ok(None);
    }
    let hashes = cursor - hashes_start;
    cursor += 1;

    while cursor < bytes.len() {
        if bytes[cursor] == b'"'
            && bytes.get(cursor + 1..cursor + 1 + hashes)
                == Some(&bytes[hashes_start..hashes_start + hashes])
        {
            return Ok(Some(cursor + 1 + hashes));
        }
        cursor += 1;
    }
    Err(())
}

fn skip_quoted(bytes: &[u8], quote: usize, delimiter: u8) -> Result<usize, ()> {
    let mut cursor = quote + 1;
    while cursor < bytes.len() {
        if bytes[cursor] == b'\\' {
            cursor += 2;
        } else if bytes[cursor] == delimiter {
            return Ok(cursor + 1);
        } else {
            cursor += 1;
        }
    }
    Err(())
}

fn looks_like_char_literal(bytes: &[u8], quote: usize) -> bool {
    let Some(first) = bytes.get(quote + 1) else {
        return false;
    };
    if *first == b'\\' {
        return true;
    }
    let width = match first {
        0x00..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf7 => 4,
        _ => return false,
    };
    bytes.get(quote + 1 + width) == Some(&b'\'')
}

/// An automatically removed private scratch directory.
#[derive(Debug)]
pub struct PrivateTempDir {
    directory: tempfile::TempDir,
    _lock: tempfile::NamedTempFile,
}

impl PrivateTempDir {
    /// Return the scratch directory path.
    pub fn path(&self) -> &Path {
        self.directory.path()
    }
}

impl AsRef<Path> for PrivateTempDir {
    fn as_ref(&self) -> &Path {
        self.path()
    }
}

impl std::ops::Deref for PrivateTempDir {
    type Target = Path;

    fn deref(&self) -> &Self::Target {
        self.path()
    }
}

/// How old a scratch directory must be before a later run will remove it.
///
/// Live directories remain protected by their lifetime locks regardless of age.
const STALE_SCRATCH_AFTER: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// Remove scratch directories that *earlier processes* left behind.
///
/// A guard cannot run after an abrupt process termination, so this sweep
/// cleans up after crashed runs. Each prefix can reach only directories this
/// helper made: a real `kettle-<uid>` runtime directory shares no prefix with
/// `kettle-activation-…`.
fn sweep_stale_scratch(base: &Path, prefix: &str, max_age: std::time::Duration) {
    let Ok(entries) = std::fs::read_dir(base) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !name.starts_with(prefix) {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        // A modification time slightly after `now` (timestamp granularity or
        // clock adjustment) counts as age zero rather than as unknown.
        let stale = metadata
            .modified()
            .ok()
            .map(|modified| now.duration_since(modified).unwrap_or_default())
            .is_some_and(|age| age >= max_age);
        if stale {
            let path = entry.path();
            let lock_path = if metadata.is_dir() {
                path.with_added_extension("lock")
            } else if metadata.is_file() && path.extension().is_some_and(|ext| ext == "lock") {
                if path.with_extension("").exists() {
                    continue;
                }
                path.clone()
            } else {
                continue;
            };
            let Ok(lock) = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&lock_path)
            else {
                continue;
            };
            if lock.try_lock().is_ok()
                && (!metadata.is_dir() || std::fs::remove_dir_all(&path).is_ok())
            {
                let _ = std::fs::remove_file(lock_path);
            }
        }
    }
}

#[doc(hidden)]
pub fn sweep_stale_scratch_for_test(base: &Path, prefix: &str, max_age: std::time::Duration) {
    sweep_stale_scratch(base, prefix, max_age);
}

/// Create an automatically cleaned-up scratch directory suitable for private
/// Kettle state.
///
/// Unix requests owner-only permissions explicitly instead of inheriting a
/// permissive ambient umask. Windows stages beneath the user profile because
/// the shared temporary directory can grant deletion rights to other users.
///
/// Removal is belt and braces: the guard clears it when the test ends, and the
/// age-gated sweep clears anything an earlier crashed process left behind.
pub fn private_tempdir(prefix: &str) -> PrivateTempDir {
    let mut builder = tempfile::Builder::new();
    builder.prefix(prefix);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;

        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(windows)]
    let base = std::path::PathBuf::from(
        std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .expect("Windows tests require LOCALAPPDATA or USERPROFILE"),
    );
    #[cfg(not(windows))]
    let base = std::env::temp_dir();

    sweep_stale_scratch(&base, prefix, STALE_SCRATCH_AFTER);

    // Lock before publishing the directory, and keep the lock outside the
    // fixture so callers can rely on an initially empty directory.
    let lock = tempfile::Builder::new()
        .prefix(prefix)
        .suffix(".lock")
        .tempfile_in(&base)
        .expect("create private test directory lock");
    lock.as_file().lock().expect("lock private test directory");
    builder
        .prefix(lock.path().file_stem().expect("scratch lock filename"))
        .rand_bytes(0);
    let dir = builder
        .tempdir_in(&base)
        .expect("create private test directory");
    PrivateTempDir {
        directory: dir,
        _lock: lock,
    }
}

/// Create `path` and any missing parents owner-only (0700 on Unix), as
/// Kettle creates its own state directories. An explicit mode keeps Kettle's
/// trust checks from refusing the fixture under a permissive umask such as
/// 002, which would leave it group-writable.
pub fn create_private_dir_all(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
    }
    #[cfg(not(unix))]
    std::fs::create_dir_all(path)
}

/// Write `contents` to `path` owner-only (0600 on Unix, whatever the umask),
/// as Kettle writes its own config and state files.
pub fn write_private_file(path: &Path, contents: impl AsRef<[u8]>) -> std::io::Result<()> {
    std::fs::write(path, contents)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

#[cfg(test)]
mod sweep_tests {
    #[test]
    fn aged_live_scratch_survives_cleanup() {
        const CHILD_PATH: &str = "KETTLE_SWEEP_LIVE_CHILD_PATH";
        if let Some(path) = std::env::var_os(CHILD_PATH) {
            let path = std::path::PathBuf::from(path);
            super::sweep_stale_scratch_for_test(
                path.parent().unwrap(),
                path.file_name().unwrap().to_str().unwrap(),
                std::time::Duration::ZERO,
            );
            return;
        }
        let live = super::private_tempdir("kettle-sweep-live-");
        let path = live.path().to_path_buf();
        assert_eq!(std::fs::read_dir(&path).unwrap().count(), 0);
        std::fs::write(path.join("fixture"), b"still in use").unwrap();
        super::sweep_stale_scratch_for_test(
            path.parent().unwrap(),
            path.file_name().unwrap().to_str().unwrap(),
            std::time::Duration::ZERO,
        );
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "sweep_tests::aged_live_scratch_survives_cleanup"])
            .env(CHILD_PATH, &path)
            .output()
            .unwrap();
        assert!(
            output.status.success()
                && String::from_utf8_lossy(&output.stdout).contains("test result: ok. 1 passed"),
            "cleanup child failed: {output:?}"
        );
        assert!(path.exists(), "an aged live scratch directory must survive");
        assert_eq!(
            std::fs::read(path.join("fixture")).unwrap(),
            b"still in use"
        );
        drop(live);
        assert!(
            !path.exists(),
            "dropping the guard must remove its directory"
        );
        assert!(!path.with_added_extension("lock").exists());
    }

    /// A lock whose mtime reads slightly after the sweep's clock is still an
    /// abandoned lock: nightly CI met timestamps a few ticks ahead of `now`.
    #[test]
    fn a_lock_with_a_future_mtime_is_swept_at_zero_age() {
        let base = super::private_tempdir("kettle-sweep-future-");
        let lock_path = base.path().join("kettle-future-aaaa.lock");
        let lock = std::fs::File::create_new(&lock_path).unwrap();
        lock.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(2))
            .unwrap();
        drop(lock);
        super::sweep_stale_scratch_for_test(
            base.path(),
            "kettle-future-",
            std::time::Duration::ZERO,
        );
        assert!(
            !lock_path.exists(),
            "a future mtime is age zero, not unknown"
        );
    }

    #[test]
    fn abandoned_scratch_locks_are_removed() {
        let base = super::private_tempdir("kettle-sweep-orphan-");
        let lock_path = base.path().join("kettle-orphan-aaaa.lock");
        let lock = std::fs::File::create_new(&lock_path).unwrap();
        lock.lock().unwrap();
        super::sweep_stale_scratch_for_test(
            base.path(),
            "kettle-orphan-",
            std::time::Duration::ZERO,
        );
        assert!(
            lock_path.exists(),
            "a live lock must survive before publication"
        );
        // A concurrent spawn can retain the flock's open file description until
        // exec, even after this handle closes. Explicitly abandon the fixture's
        // lock so the next sweep does not depend on another child's scheduling.
        lock.unlock().unwrap();
        drop(lock);
        super::sweep_stale_scratch_for_test(
            base.path(),
            "kettle-orphan-",
            std::time::Duration::ZERO,
        );
        assert!(!lock_path.exists(), "an abandoned lock must be removed");
    }

    /// The sweep has to remove what an earlier run pinned, and leave everything
    /// else alone — including the live directories of a run happening right now,
    /// which is the failure mode that would turn this cleanup into flakiness.
    ///
    /// Age is passed in here rather than waiting an hour for the real threshold.
    #[test]
    fn stale_scratch_goes_and_everything_else_stays() {
        let base = super::private_tempdir("kettle-sweep-base-");

        let stale = base.path().join("kettle-swept-aaaa");
        let fresh = base.path().join("kettle-swept-bbbb");
        let foreign = base.path().join("kettle-1000");
        for dir in [&stale, &fresh, &foreign] {
            std::fs::create_dir(dir).expect("fixture directory");
            std::fs::File::create_new(dir.with_added_extension("lock"))
                .expect("fixture lifetime lock");
        }

        // Zero age: everything matching the prefix is old enough to go.
        super::sweep_stale_scratch_for_test(
            base.path(),
            "kettle-swept-aaaa",
            std::time::Duration::ZERO,
        );
        assert!(!stale.exists(), "a stale scratch directory must be removed");
        assert!(!stale.with_added_extension("lock").exists());
        assert!(
            fresh.exists(),
            "a directory outside the prefix must survive"
        );

        // The real call shape: same prefix as the live directories, but an age
        // no directory created moments ago can meet.
        super::sweep_stale_scratch_for_test(
            base.path(),
            "kettle-swept-",
            std::time::Duration::from_secs(3600),
        );
        assert!(
            fresh.exists(),
            "a concurrent run's live directory must not be swept"
        );
        assert!(
            foreign.exists(),
            "a real kettle-<uid> directory shares no prefix and must be untouched"
        );
    }
}

/// The variable `kettle_ctl::discovery::TEST_OS_REGISTRY_DIR_ENV` names: an
/// absolute directory that stands in for every control registry directory
/// the OS names for this account.
pub const OS_CTL_DIR_ENV: &str = "KETTLE_TEST_OS_CTL_DIR";

/// Keep a `kettle` a test starts away from this account's own control
/// registry (`~/.local/state/kettle/ctl`, `/run/user/<uid>/kettle/ctl`, or
/// `%LOCALAPPDATA%\kettle\ctl`) and from any Kettle the test runs inside.
/// Whatever it runs as (`kettle mcp`, `kettle ctl`, `kettle show`, the GUI),
/// it registers, publishes its alias, prunes and looks for servers only
/// under `root`, an absolute private directory that must outlive the child.
///
/// `root/os-ctl` stands in for the directory the OS names
/// ([`OS_CTL_DIR_ENV`]). On Unix the registry is `root/run/kettle/ctl`,
/// through `XDG_RUNTIME_DIR`; set that after this call to move it. On
/// Windows Kettle takes its registry from the variable too, so the registry
/// is `root/os-ctl` itself. `LOCALAPPDATA` stays the account's there, and
/// with it everything else Kettle keeps in it, presence claims included.
/// Call this after any `env_clear`, which would undo it.
///
/// # Panics
///
/// When `root` is not absolute: Kettle reads any other value of the variable
/// as "no such directory", which on Windows would leave the registry where
/// it was.
pub fn isolate_ctl_registry<'a>(
    command: &'a mut std::process::Command,
    root: &Path,
) -> &'a mut std::process::Command {
    assert!(
        root.is_absolute(),
        "the isolation root must be absolute: {}",
        root.display()
    );
    command.env(OS_CTL_DIR_ENV, root.join("os-ctl"));
    #[cfg(unix)]
    command.env("XDG_RUNTIME_DIR", root.join("run"));
    command
}

/// Poll for an observed result within a finite bound, attempting once even at zero.
pub fn poll_until<T>(
    within: std::time::Duration,
    mut probe: impl FnMut() -> Option<T>,
) -> Option<T> {
    let start = std::time::Instant::now();
    loop {
        if let Some(value) = probe() {
            return Some(value);
        }
        let left = within.checked_sub(start.elapsed())?;
        if left.is_zero() {
            return None;
        }
        std::thread::sleep(left.min(std::time::Duration::from_millis(5)));
    }
}

const ALONE_CHILD_ENV: &str = "KETTLE_TEST_ALONE_CHILD";

/// Run `body` in a re-executed copy of the test binary that runs only the test
/// named `name`, its full path such as `module::tests::case`.
///
/// The harness runs tests on a thread pool, so a test shares its process with
/// whatever the others do meanwhile. One that checks a socket's peer sees end
/// of file breaks when another test spawns a child between the moment a
/// descriptor is created and the moment it is marked close-on-exec, which on
/// macOS are two steps: the child keeps a copy open. The run must report one
/// passed test, so a misspelled name fails instead of running nothing.
pub fn run_alone_in_child(name: &str, body: impl FnOnce()) {
    if std::env::var_os(ALONE_CHILD_ENV).is_some_and(|running| running == name) {
        body();
        return;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture", "--test-threads=1"])
        .env(ALONE_CHILD_ENV, name)
        .output()
        .expect("re-exec the test binary");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("test result: ok. 1 passed"),
        "{name} failed in its child process ({}):\n{stdout}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_test_run_alone_runs_its_body_in_the_child() {
        super::run_alone_in_child("tests::a_test_run_alone_runs_its_body_in_the_child", || {
            assert!(std::env::var_os(super::ALONE_CHILD_ENV).is_some());
        });
    }

    #[test]
    #[should_panic(expected = "failed in its child process")]
    fn a_misspelled_test_name_fails() {
        super::run_alone_in_child("tests::no_such_test", || {});
    }

    /// An isolated `kettle` gets the stand-in for its OS-named registry
    /// directory under the test's own root: on Unix its registry too, through
    /// `XDG_RUNTIME_DIR`, and on Windows nothing else, since Kettle takes the
    /// registry from that one variable there and `LOCALAPPDATA` must stay.
    #[test]
    fn an_isolated_kettle_registers_under_the_tests_root() {
        let root = std::env::temp_dir().join("kettle-isolated-root");
        let mut command = std::process::Command::new("kettle");
        super::isolate_ctl_registry(&mut command, &root);
        let envs: std::collections::HashMap<_, _> = command.get_envs().collect();
        let set = |name: &str| envs.get(std::ffi::OsStr::new(name)).copied().flatten();
        let stand_in = root.join("os-ctl");
        assert!(stand_in.is_absolute());
        assert_eq!(set(super::OS_CTL_DIR_ENV), Some(stand_in.as_os_str()));
        if cfg!(unix) {
            assert_eq!(set("XDG_RUNTIME_DIR"), Some(root.join("run").as_os_str()));
        }
        assert_eq!(envs.len(), if cfg!(unix) { 2 } else { 1 });
    }

    /// A relative root would name no directory at all to Kettle, and on
    /// Windows leave its registry in place, so it is refused.
    #[test]
    #[should_panic(expected = "must be absolute")]
    fn a_relative_isolation_root_is_refused() {
        let mut command = std::process::Command::new("kettle");
        super::isolate_ctl_registry(&mut command, std::path::Path::new("relative/root"));
    }

    #[test]
    fn polling_observes_delayed_results_and_stops_at_its_bound() {
        let mut values = [None, None, Some(17)].into_iter();
        assert_eq!(
            super::poll_until(std::time::Duration::from_secs(1), || values
                .next()
                .flatten()),
            Some(17)
        );
        let mut calls = 0;
        assert_eq!(
            super::poll_until(std::time::Duration::ZERO, || {
                calls += 1;
                None::<()>
            }),
            None
        );
        assert_eq!(calls, 1);
    }

    use super::{code_only, production_source};

    #[test]
    fn code_only_blanks_comments_and_literals_and_keeps_code() {
        let src = "call(); // call_in_comment();\n/* nested /* call_b(); */ */ let s = \"call_c();\";\nlet r = r#\"call_d();\"#; let b = b'x'; let c = '\\n'; let l: &'static str = s;\nlet é = \"ü\";";
        let code = code_only(src);
        assert_eq!(code.len(), src.len());
        assert_eq!(code.lines().count(), src.lines().count());
        assert!(code.contains("call();"));
        assert!(code.contains("let l: &'static str = s;"));
        assert!(code.contains("let é ="));
        for gone in [
            "call_in_comment",
            "call_b",
            "call_c",
            "call_d",
            "'x'",
            "\\n",
            "ü",
        ] {
            assert!(!code.contains(gone), "{gone} survived: {code}");
        }
        let outcome = std::panic::catch_unwind(|| code_only("let s = \"unterminated;"));
        assert!(outcome.is_err());
    }

    const BEFORE: &str = "const BEFORE: usize = 1;\n";
    const AFTER: &str = "\nconst AFTER: usize = 2;\n";

    fn braced_item(body: &str) -> String {
        format!("{BEFORE}#[cfg(test)]\nmod tests {{\n{body}\n}}{AFTER}")
    }

    fn without_braced_item() -> String {
        format!("{BEFORE}{AFTER}")
    }

    #[test]
    fn ignores_braces_in_ordinary_strings() {
        let src = braced_item(
            "    const TEXT: &str = \"escaped quote: \\\" and brace {\n}\nclosing }\";",
        );
        assert_eq!(production_source(&src), without_braced_item());
    }

    #[test]
    fn ignores_braces_in_hashed_raw_strings() {
        let src = braced_item(
            "    const RAW: &str = r\"}\";\n    const ONE: &str = r#\"}\"#;\n    const TWO: &str = r##\"opening {\n}\nclosing }\"##;",
        );
        assert_eq!(production_source(&src), without_braced_item());
    }

    #[test]
    fn ignores_braces_in_byte_strings() {
        let src = braced_item("    const BYTES: &[u8] = b\"{}\\\"}\";");
        assert_eq!(production_source(&src), without_braced_item());
    }

    #[test]
    fn ignores_braces_in_line_comments() {
        let src = braced_item("    // } must not close the module\n    fn test_only() {}");
        assert_eq!(production_source(&src), without_braced_item());
    }

    #[test]
    fn ignores_braces_in_block_comments() {
        let src = braced_item("    /* } must not close the module */\n    fn test_only() {}");
        assert_eq!(production_source(&src), without_braced_item());
    }

    #[test]
    fn ignores_braces_in_nested_block_comments() {
        let src =
            braced_item("    /* outer { /* inner } */ still outer } */\n    fn test_only() {}");
        assert_eq!(production_source(&src), without_braced_item());
    }

    #[test]
    fn ignores_braces_in_char_literals() {
        let src = braced_item("    const OPEN: char = '{';\n    const QUOTE: char = '\\'';");
        assert_eq!(production_source(&src), without_braced_item());
    }

    #[test]
    fn removes_indented_test_items() {
        let src = "trait Example {\n    /// Test-only method.\n    #[cfg(test)]\n    fn test_only() {\n        let _ = '}';\n    }\n    fn keep();\n}\n";
        assert_eq!(
            production_source(src),
            "trait Example {\n\n    fn keep();\n}\n"
        );
    }

    #[test]
    fn removes_public_test_fields_and_keeps_neighboring_fields() {
        let src = "struct Metrics {\n    #[cfg(test)]\n    pub(super) ink: Option<(u32, u32)>,\n    pub bounds: u32,\n    #[cfg(test)]\n    pub faces: Result<u32, u32>\n}\n";
        assert_eq!(
            production_source(src),
            "struct Metrics {\n\n    pub bounds: u32,\n}\n"
        );
    }

    #[test]
    fn removes_cfg_all_test_items() {
        let src = "const BEFORE: u8 = 1;\n#[cfg(all(unix, test, feature = \"extra\"))]\nfn test_only() {}\nconst AFTER: u8 = 2;\n";
        assert_eq!(
            production_source(src),
            "const BEFORE: u8 = 1;\n\nconst AFTER: u8 = 2;\n"
        );
    }

    #[test]
    fn removes_same_line_documentation_on_test_items() {
        let src = "const KEEP: u8 = 1;\n/** guard_needle */ #[cfg(test)] fn test_only() {}\n";
        assert_eq!(production_source(src), "const KEEP: u8 = 1;\n\n");
    }

    #[test]
    fn removes_definitely_test_only_cfg_attr_items() {
        for attr in [
            "cfg_attr(not(test), cfg(test))",
            "cfg_attr(true, allow(dead_code), cfg(test))",
            "cfg_attr(not(test), cfg_attr(true, cfg(test)))",
        ] {
            let src = format!("#[{attr}] fn guard_needle() {{}}\nconst KEEP: u8 = 1;\n");
            assert_eq!(production_source(&src), "\nconst KEEP: u8 = 1;\n", "{attr}");
        }
        for attr in [
            "cfg_attr(unix, cfg(test))",
            "cfg_attr(test, cfg(false))",
            "cfg_attr(not(test), allow(dead_code))",
            "cfg_attr(true, cfg(not(test)))",
        ] {
            let src = format!("#[{attr}] fn production() {{}}\n");
            assert_eq!(production_source(&src), src, "{attr}");
        }
    }

    #[test]
    fn matches_the_item_body_after_const_generic_braces() {
        let src = "#[cfg(test)]\nfn test_only() -> Wrapper<{ if true { 1 } else { 2 } }> {\n    panic!();\n}\nconst KEEP: bool = true;\n";
        assert_eq!(production_source(src), "\nconst KEEP: bool = true;\n");
    }

    #[test]
    fn keeps_an_item_whose_cfg_excludes_test_rather_than_requiring_it() {
        // `not(any(feature = "fastest", test))` compiles when the feature is
        // OFF and test is OFF. That is production-only code, the exact opposite
        // of a test item, despite the predicate mentioning `test`.
        let src = "#[cfg(not(any(feature = \"fastest\", test)))]\nconst PRODUCTION_ONLY: bool = true;\nconst KEEP: bool = true;\n";
        assert_eq!(production_source(src), src);
    }

    #[test]
    fn removes_only_items_that_cannot_exist_in_a_non_test_build() {
        // Strip: the predicate is false whenever `test` is off.
        for predicate in [
            "test",
            "all(test, unix)",
            "all(unix, test)",
            "any(all(test, unix), all(test, windows))",
        ] {
            let src = format!("#[cfg({predicate})]\nfn gone() {{}}\nfn keep() {{}}\n");
            assert!(
                !production_source(&src).contains("fn gone()"),
                "{predicate} is test-only and must be stripped"
            );
        }
        // Keep: the predicate can still hold with `test` off.
        for predicate in [
            "not(test)",
            "any(unix, test)",
            "any(windows, test)",
            "any(feature = \"asciicast\", test)",
            "any(target_os = \"linux\", test)",
            "feature = \"fastest\"",
        ] {
            let src = format!("#[cfg({predicate})]\nfn stays() {{}}\nfn keep() {{}}\n");
            assert!(
                production_source(&src).contains("fn stays()"),
                "{predicate} can hold without test and must survive"
            );
        }
    }

    #[test]
    fn removes_semicolon_terminated_items() {
        let src = "#[cfg(test)] use crate::{fixture, helpers};\n#[cfg(all(test, unix))] mod platform_tests;\n#[cfg(test)] const TEST_ONLY: bool = if true { true } else { false };\nconst KEEP: bool = true;\n";
        assert_eq!(production_source(src), "\n\n\nconst KEEP: bool = true;\n");
    }

    #[test]
    fn preserves_test_substrings_that_are_not_bare_terms() {
        let src = "#[cfg(feature = \"fastest\")]\nfn feature_code() {}\n#[cfg(testing)]\nfn testing_code() {}\n";
        assert_eq!(production_source(src), src);
    }

    #[test]
    fn normalizes_crlf_before_stripping() {
        let src = "const KEEP: u8 = 1;\r\n#[cfg(test)]\r\nmod tests {\r\n}\r\n";
        assert_eq!(production_source(src), "const KEEP: u8 = 1;\n\n");
    }

    #[test]
    fn malformed_input_panics_rather_than_passing_the_file_through() {
        // Malformed input must not pass through unchanged. Several callers read
        // another file's source directly and assert nothing, so a pass-through
        // would hand them the whole file, test module included, and every guard
        // built on it would silently satisfy itself. Fail closed instead.
        for malformed in [
            "#[cfg(test)]\nmod tests {\n",
            "#[cfg(test)]\nfn test_only() { let _ = \"unterminated; }\n",
            "#[cfg(test)]\nfn test_only() { /* unterminated\n",
        ] {
            let outcome = std::panic::catch_unwind(|| production_source(malformed));
            assert!(
                outcome.is_err(),
                "malformed input {malformed:?} must panic, not pass the file through"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn private_fixtures_have_owner_only_permissions() {
        use std::os::unix::fs::PermissionsExt as _;
        let mode =
            |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;

        let dir = super::private_tempdir("kettle-test-support-");
        assert_eq!(mode(dir.path()), 0o700);
        // Start from modes no umask produces, so only an explicit mode passes.
        let nested = dir.path().join("open/kettle");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::set_permissions(&nested, std::fs::Permissions::from_mode(0o777)).unwrap();
        super::create_private_dir_all(&nested).unwrap();
        assert_eq!(mode(&nested), 0o700);
        let config = nested.join("config");
        std::fs::write(&config, "").unwrap();
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o666)).unwrap();
        super::write_private_file(&config, "font-size = 13\n").unwrap();
        assert_eq!(mode(&config), 0o600);
        assert_eq!(std::fs::read(&config).unwrap(), b"font-size = 13\n");
    }
}
