//! The SVG a job holds, rewritten so usvg can reach nothing outside it.
//!
//! The document is parsed once with a node limit and no DTD (so no entity
//! can be declared or expanded), then written back element by element:
//!
//! - Elements outside the SVG namespace (editor metadata) are dropped, and so
//!   are `script` and `foreignObject` with everything inside them: usvg renders
//!   neither, and an embedded HTML or script subtree is never kept.
//! - An `href` survives only as a local fragment (`#id`); any other value
//!   (`file:`, `http:`, `data:`, a relative or absolute path) is removed, so
//!   an image, `use` or `feImage` can name nothing but this document.
//! - A property value may refer only to local fragments (`url(#id)`); a
//!   declaration or attribute naming anything else is removed. A value whose
//!   references cannot be read plainly (a backslash escape, an unclosed
//!   `url(`) refuses the document rather than be guessed at. Supported style
//!   sheet rules are resolved into checked attributes; local references
//!   survive, while imports are refused. Structural admission counts the
//!   lowered document.
//! - Event attributes, `xml:base`, comments and processing instructions are
//!   dropped, and of namespaced attributes only `xlink:href` and `xml:space`
//!   survive (usvg reads others by their local name). Of an element's two
//!   `href` spellings only the one usvg uses is kept: the plain one when it
//!   names a fragment.
//! - Comments are removed from style sheets and `style` attributes before
//!   either is read, and the stripped text is what usvg sees.
//! - `!important` is refused, and so is a font size relative to an inherited
//!   one (`em`, `ex`, `%`, `larger`, `smaller`), whose chains multiply past
//!   any bound; an `feConvolveMatrix` order may not pass `MAX_KERNEL_ORDER`.
//! - Every number in a property value or style declaration must lie within
//!   `MAX_NUMBER` and, unless zero, at least `MIN_NUMBER`, so the products
//!   usvg forms (a marker's size times a stroke width, a radius times a
//!   scale) stay finite and non-zero where it unwraps them. Hex colors and
//!   fragment names are not numbers; identifiers (`id`, `class`, filter
//!   result names) are not read.
//!
//! Values are escaped here (`&`, `<`, `>`, quotes, and in attributes tabs and
//! line breaks), never by substring replacement on the output, because
//! `xmlwriter` escapes only `<` in text and only the quote in attributes.
//! usvg's own resolvers are also set to load nothing, so a reference this
//! misses still reads no file and no network.

use kettle_media::FailureCode;
use roxmltree::{Document, Node, ParsingOptions};

use super::css;
use xmlwriter::{Indent, Options, XmlWriter};

pub(super) const SVG_NS: &str = "http://www.w3.org/2000/svg";
pub(super) const XLINK_NS: &str = "http://www.w3.org/1999/xlink";
const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";

/// The most attributes one element may hold.
const MAX_ATTRIBUTES: usize = 256;
/// Nodes of every kind (elements, text, comments) the parser will build.
const MAX_NODES: u32 = 500_000;
/// The rewritten document's size.
pub(super) const MAX_SANITIZED_BYTES: usize = 8 * 1024 * 1024;
/// The longest presentation property value.
const MAX_PROPERTY_BYTES: usize = 1024;
/// The longest font family list or font setting list.
const MAX_FONT_LIST_BYTES: usize = 256;
/// The most entries a dash list may hold.
const MAX_DASHES: usize = 64;
/// The largest percentage: viewports nest, and each multiplies the next.
const MAX_PERCENT: f64 = 1000.0;
/// The largest convolution kernel side: usvg multiplies the two in 32 bits.
const MAX_KERNEL_ORDER: f64 = 64.0;
/// The largest number a property may hold: ten million user units, far past
/// any drawing, and five such factors stay finite in `f32`.
const MAX_NUMBER: f64 = 1e7;
/// The smallest non-zero magnitude kept: anything smaller (such as the
/// rounding noise editors write, about 6e-17) is written as zero, and six
/// factors of the rest stay above `f32`'s smallest normal value.
const MIN_NUMBER: f64 = 1e-6;

/// Parse `text` as XML with no DTD and bounded nodes.
pub(super) fn parse(text: &str) -> Result<Document<'_>, FailureCode> {
    // The parser compares each attribute with every one before it on the
    // element: count them first, in one pass, before it runs.
    if most_attributes(text) > MAX_ATTRIBUTES {
        return Err(FailureCode::RenderResource);
    }
    let options = ParsingOptions {
        allow_dtd: false,
        nodes_limit: MAX_NODES,
        ..ParsingOptions::default()
    };
    Document::parse_with_options(text, options).map_err(|error| match error {
        roxmltree::Error::NodesLimitReached => FailureCode::RenderResource,
        _ => FailureCode::RenderParse,
    })
}

/// The most attributes any start tag in `text` holds: its `=` signs outside
/// quotes, with comments, character data and declarations skipped. A rough
/// count (it does not validate), but never lower than the parser's.
fn most_attributes(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut most = 0;
    let mut at = 0;
    while let Some(offset) = bytes[at..].iter().position(|&byte| byte == b'<') {
        let start = at + offset;
        let rest = &text[start..];
        let skip_to = |end: &str| {
            rest.find(end)
                .map_or(bytes.len(), |found| start + found + end.len())
        };
        if rest.starts_with("<!--") {
            at = skip_to("-->");
            continue;
        }
        if rest.starts_with("<![CDATA[") {
            at = skip_to("]]>");
            continue;
        }
        if rest.starts_with("<?") {
            at = skip_to("?>");
            continue;
        }
        let mut count = 0;
        let mut quote = None;
        let mut end = bytes.len();
        for (index, &byte) in bytes[start + 1..].iter().enumerate() {
            match (byte, quote) {
                (b'"' | b'\'', None) => quote = Some(byte),
                (byte, Some(open)) if byte == open => quote = None,
                (b'=', None) => count += 1,
                (b'>', None) => {
                    end = start + 1 + index + 1;
                    break;
                }
                _ => {}
            }
        }
        most = most.max(count);
        at = end;
    }
    most
}

/// An element that is written back: in the SVG namespace, and not one whose
/// whole subtree is dropped.
pub(super) fn kept(node: Node<'_, '_>) -> bool {
    node.is_element()
        && node.tag_name().namespace() == Some(SVG_NS)
        && !matches!(node.tag_name().name(), "script" | "foreignObject" | "tref")
}

/// What an element's `href` names, as usvg reads it: the plain attribute when
/// it is a local fragment, else `xlink:href` when that is one (a plain value
/// naming anything else is removed, leaving the `xlink:` one).
pub(super) fn href<'a>(node: Node<'a, '_>) -> Option<&'a str> {
    let named = |namespace: Option<&str>| {
        node.attributes()
            .find(|attribute| attribute.name() == "href" && attribute.namespace() == namespace)
            .and_then(|attribute| fragment(attribute.value()))
    };
    named(None).or_else(|| named(Some(XLINK_NS)))
}

/// A plain (unnamespaced) attribute: roxmltree's lookup by name alone also
/// matches namespaced attributes the writer drops.
pub(super) fn plain<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.attributes()
        .find(|attribute| attribute.namespace().is_none() && attribute.name() == name)
        .map(|attribute| attribute.value())
}

/// `#id`, with surrounding whitespace, as the id; anything else is `None`.
pub(super) fn fragment(value: &str) -> Option<&str> {
    let id = value.trim().strip_prefix('#')?;
    (!id.is_empty() && id.chars().all(id_char)).then_some(id)
}

fn id_char(c: char) -> bool {
    !c.is_whitespace() && !matches!(c, '#' | '"' | '\'' | '(' | ')' | '\\' | ';' | ',')
}

/// The `url(...)` references in a property value.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Urls<'a> {
    /// Only local fragments (possibly none), by id.
    Local(Vec<&'a str>),
    /// At least one reference outside the document.
    External,
}

/// Read every `url(` in `value` (in any case, quoted or not). A reference that
/// cannot be read plainly refuses the document.
pub(super) fn urls(value: &str) -> Result<Urls<'_>, FailureCode> {
    let bytes = value.as_bytes();
    let mut ids = Vec::new();
    let mut external = false;
    let mut at = 0;
    while let Some(offset) = bytes[at..]
        .windows(4)
        .position(|window| window.eq_ignore_ascii_case(b"url("))
    {
        let mut index = at + offset + 4;
        while bytes.get(index).is_some_and(u8::is_ascii_whitespace) {
            index += 1;
        }
        let quote = match bytes.get(index) {
            Some(&quote @ (b'"' | b'\'')) => {
                index += 1;
                Some(quote)
            }
            _ => None,
        };
        let start = index;
        let end = loop {
            match (bytes.get(index), quote) {
                (None, _) => return Err(FailureCode::RenderParse),
                (Some(&byte), Some(quote)) if byte == quote => break index,
                (Some(b')'), None) => break index,
                (Some(b'"' | b'\'' | b'(' | b'\\'), None) => return Err(FailureCode::RenderParse),
                (Some(byte), None) if byte.is_ascii_whitespace() => break index,
                _ => index += 1,
            }
        };
        let argument = &value[start..end];
        index = end + usize::from(quote.is_some());
        while bytes.get(index).is_some_and(u8::is_ascii_whitespace) {
            index += 1;
        }
        if bytes.get(index) != Some(&b')') {
            return Err(FailureCode::RenderParse);
        }
        match fragment(argument) {
            Some(id) if argument.trim() == argument => ids.push(id),
            _ => external = true,
        }
        at = index + 1;
    }
    Ok(if external {
        Urls::External
    } else {
        Urls::Local(ids)
    })
}

/// The properties that place markers on a shape.
pub(super) fn marker_property(name: &str) -> bool {
    matches!(
        name,
        "marker" | "marker-start" | "marker-mid" | "marker-end"
    )
}

/// One CSS declaration: its property name and value.
pub(super) struct Declaration<'a> {
    pub(super) name: &'a str,
    pub(super) value: &'a str,
}

/// `css` without its comments (each becomes a space). An unclosed comment
/// refuses the document.
pub(super) fn strip_comments(css: &str) -> Result<String, FailureCode> {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        out.push(' ');
        let end = rest[start + 2..]
            .find("*/")
            .ok_or(FailureCode::RenderParse)?;
        rest = &rest[start + 2 + end + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Call `each` with every number in `text`, split the way a parser splits
/// them (`1-2.5.5e-1` is three). Not necessarily a valid number: a lone sign
/// is returned as it is, and so is the `e` of a unit after a number (`2em`
/// gives `2e`).
pub(super) fn numbers(text: &str, mut each: impl FnMut(&str)) {
    number_spans(text, |start, end| each(&text[start..end]));
}

/// `numbers`, by byte range.
fn number_spans(text: &str, mut each: impl FnMut(usize, usize)) {
    let bytes = text.as_bytes();
    let mut start: Option<usize> = None;
    let mut dot = false;
    let mut exponent = false;
    let mut previous = b' ';
    for (index, &byte) in bytes.iter().enumerate() {
        let begins = match byte {
            b'0'..=b'9' => start.is_none(),
            b'.' => start.is_none() || dot || exponent,
            b'+' | b'-' => !(start.is_some() && matches!(previous, b'e' | b'E')),
            // A second `e` ends the number, as it ends usvg's.
            b'e' | b'E' if start.is_some() && !exponent => {
                exponent = true;
                false
            }
            _ => {
                if let Some(begun) = start.take() {
                    each(begun, index);
                }
                previous = byte;
                continue;
            }
        };
        if begins {
            if let Some(begun) = start {
                each(begun, index);
            }
            start = Some(index);
            dot = false;
            exponent = false;
        }
        if byte == b'.' {
            dot = true;
        }
        previous = byte;
    }
    if let Some(begun) = start {
        each(begun, bytes.len());
    }
}

/// `value` with its numbers bounded: one past `MAX_NUMBER` refuses the
/// document, and a non-zero one below `MIN_NUMBER` is written as `0` (editor
/// rounding noise becomes the zero it stands for, and no product usvg forms
/// of the rest can underflow). `url(...)` references and `#` names (hex
/// colors, fragments) are kept as they are.
pub(super) fn bound_numbers(value: &str) -> Result<String, FailureCode> {
    let mut out = String::with_capacity(value.len());
    let bytes = value.as_bytes();
    let mut at = 0;
    let mut plain = 0;
    while at < bytes.len() {
        let end = if bytes[at..]
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"url("))
        {
            bytes[at + 4..]
                .iter()
                .position(|&byte| byte == b')')
                .map_or(bytes.len(), |end| at + 4 + end + 1)
        } else if bytes[at] == b'#' {
            let mut end = at + 1;
            while bytes
                .get(end)
                .is_some_and(|&byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            {
                end += 1;
            }
            end
        } else {
            at += 1;
            continue;
        };
        bound_plain(&value[plain..at], &mut out)?;
        out.push_str(&value[at..end]);
        at = end;
        plain = end;
    }
    bound_plain(&value[plain..], &mut out)?;
    Ok(out)
}

/// `bound_numbers` for text holding no references or names.
fn bound_plain(text: &str, out: &mut String) -> Result<(), FailureCode> {
    let mut spans = Vec::new();
    number_spans(text, |start, end| spans.push((start, end)));
    let mut written = 0;
    for (start, end) in spans {
        let token = &text[start..end];
        // A unit beginning with `e` (`em`, `ex`) ends the token with it.
        let (number, unit) = match token.parse::<f64>() {
            Ok(number) => (number, ""),
            Err(_) => match token
                .strip_suffix(['e', 'E'])
                .and_then(|number| number.parse::<f64>().ok())
            {
                Some(number) => (number, &token[token.len() - 1..]),
                None => continue,
            },
        };
        let magnitude = number.abs();
        if !magnitude.is_finite()
            || magnitude > MAX_NUMBER
            || (text[end..].starts_with('%') && magnitude > MAX_PERCENT)
        {
            return Err(FailureCode::RenderParse);
        }
        if magnitude != 0.0 && magnitude < MIN_NUMBER {
            out.push_str(&text[written..start]);
            out.push('0');
            out.push_str(unit);
            if text[end..].starts_with('.') {
                out.push(' ');
            }
            written = end;
        }
    }
    out.push_str(&text[written..]);
    Ok(())
}

/// Attributes that name things rather than measure them.
pub(super) fn identifier(name: &str) -> bool {
    matches!(
        name,
        "id" | "class"
            | "lang"
            | "result"
            | "in"
            | "in2"
            | "requiredFeatures"
            | "requiredExtensions"
            | "systemLanguage"
    ) || name.starts_with("data-")
        || name.starts_with("aria-")
}

/// The declarations of a `style` attribute (comments already removed): split
/// at semicolons outside quotes and parentheses. Unbalanced text refuses the
/// document.
pub(super) fn declarations(style: &str) -> Result<Vec<Declaration<'_>>, FailureCode> {
    let mut found = Vec::new();
    let mut depth = 0usize;
    let mut quote = None;
    let mut start = 0;
    for (index, c) in style.char_indices().chain([(style.len(), ';')]) {
        match (c, quote) {
            (c, Some(open)) if c == open => quote = None,
            (_, Some(_)) => {}
            ('"' | '\'', None) => quote = Some(c),
            ('(', None) => depth += 1,
            (')', None) => depth = depth.checked_sub(1).ok_or(FailureCode::RenderParse)?,
            (';', None) if depth == 0 => {
                let text = &style[start..index];
                start = index + 1;
                if text.trim().is_empty() {
                    continue;
                }
                let (name, value) = text.split_once(':').ok_or(FailureCode::RenderParse)?;
                found.push(Declaration {
                    name: name.trim(),
                    value,
                });
            }
            _ => {}
        }
    }
    if quote.is_some() || depth != 0 {
        return Err(FailureCode::RenderParse);
    }
    Ok(found)
}

/// A declaration, in a style sheet or a `style` attribute, or a presentation
/// attribute, checked and with its numbers bounded:
///
/// - no `!important`, which would let a lower declaration win past what the
///   structural count follows;
/// - a font size only as a number with an absolute unit: a relative one
///   (`em`, `ex`, `%`) or a keyword (usvg scales `larger` and the named sizes
///   by the parent's) multiplies along a chain past any bound;
/// - no `inherit` for a clip, mask, filter or marker, which would take a
///   reference from the parent where the structural count does not look;
/// - a filter only as `none` or a single `url(#id)`: resvg applies a list of
///   filters to one layer with results of different sizes.
pub(super) fn check_declaration(name: &str, value: &str) -> Result<String, FailureCode> {
    let lower = value.trim().to_ascii_lowercase();
    if lower.contains('!') || lower.contains('\\') {
        return Err(FailureCode::RenderParse);
    }
    // usvg parses an inherited property again for every element it reaches.
    if (css::presentation(name) || name == "marker") && value.len() > MAX_PROPERTY_BYTES {
        return Err(FailureCode::RenderParse);
    }
    let refused = match name {
        "font-size" => !absolute_length(&lower),
        "font" => lower
            .split(|c: char| c.is_ascii_whitespace() || c == '/')
            .any(|token| {
                size_keyword(token)
                    || (token
                        .starts_with(|c: char| c.is_ascii_digit() || matches!(c, '.' | '+' | '-'))
                        && !absolute_length(token))
            }),
        "clip-path" | "mask" | "marker" | "marker-start" | "marker-mid" | "marker-end" => {
            lower == "inherit"
        }
        // usvg copies these lists into every positioned piece of text.
        "font-family" | "font-variation-settings" | "font-feature-settings" => {
            lower.len() > MAX_FONT_LIST_BYTES
        }
        // usvg keeps a copy of the dash list for every element it applies to.
        "stroke-dasharray" => {
            let mut count = 0;
            numbers(&lower, |_| count += 1);
            count > MAX_DASHES
        }
        "filter" => {
            lower != "none"
                && !(lower.starts_with("url(")
                    && lower.ends_with(')')
                    && lower.matches("url(").count() == 1
                    && lower.matches(')').count() == 1)
        }
        _ => false,
    };
    if refused {
        return Err(FailureCode::RenderParse);
    }
    // usvg reads a family list as names only: a digit run in one is part of
    // a name, never a number to bound or round.
    if name == "font-family" {
        return Ok(value.to_owned());
    }
    bound_numbers(value)
}

/// A number with no unit or an absolute one.
fn absolute_length(value: &str) -> bool {
    let number = ["px", "pt", "pc", "in", "cm", "mm"]
        .iter()
        .find_map(|unit| value.strip_suffix(unit))
        .unwrap_or(value);
    number.trim().parse::<f64>().is_ok()
}

/// usvg's font size where nothing sets one.
const DEFAULT_FONT_SIZE: f64 = 12.0;

/// An absolute length as pixels, at 96 to the inch as usvg reads it.
fn absolute_px(value: &str) -> Option<f64> {
    let value = value.trim().to_ascii_lowercase();
    let (number, scale) = [
        ("px", 1.0),
        ("pt", 4.0 / 3.0),
        ("pc", 16.0),
        ("in", 96.0),
        ("cm", 96.0 / 2.54),
        ("mm", 96.0 / 25.4),
    ]
    .iter()
    .find_map(|(unit, scale)| value.strip_suffix(unit).map(|number| (number, *scale)))
    .unwrap_or((value.as_str(), 1.0));
    let px = number.trim().parse::<f64>().ok()? * scale;
    (px.is_finite() && px.abs() <= MAX_NUMBER).then_some(px)
}

/// Whether `value` is a relative font size [`relative_px`] can resolve.
pub(super) fn relative_font_size(value: &str) -> bool {
    relative_px(value, 1.0).is_some()
}

/// A relative font size (`em`, `ex` at half an em as usvg reads it, or a
/// percentage) as pixels against `parent`, within the number bound.
fn relative_px(value: &str, parent: f64) -> Option<f64> {
    let value = value.trim().to_ascii_lowercase();
    let (number, scale) = [("em", 1.0), ("ex", 0.5), ("%", 0.01)]
        .iter()
        .find_map(|(unit, scale)| value.strip_suffix(unit).map(|number| (number, *scale)))?;
    let px = number.trim().parse::<f64>().ok()? * scale * parent;
    (px.is_finite() && (0.0..=MAX_NUMBER).contains(&px)).then_some(px)
}

/// Pixels as an attribute value.
fn format_px(px: f64) -> String {
    format!("{}px", (px * 1000.0).round() / 1000.0)
}

/// The font-size keywords, all of which usvg scales by the parent's size.
fn size_keyword(token: &str) -> bool {
    matches!(
        token,
        "xx-small"
            | "x-small"
            | "small"
            | "medium"
            | "large"
            | "x-large"
            | "xx-large"
            | "xxx-large"
            | "larger"
            | "smaller"
    )
}

/// What an attribute becomes when written back.
enum Kept {
    /// Written under this name with its value as it is.
    As(String),
    /// Written under this name with this value.
    Rewritten(String, String),
    /// Removed.
    Dropped,
}

/// What to write for `attribute`; `plain_href` is whether its element has a
/// plain `href` naming a fragment, which usvg prefers to `xlink:href`.
fn attribute_policy(
    attribute: &roxmltree::Attribute<'_, '_>,
    plain_href: bool,
) -> Result<Kept, FailureCode> {
    let local = attribute.name();
    let name = match attribute.namespace() {
        None => local.to_owned(),
        Some(XLINK_NS) if local == "href" && !plain_href => "xlink:href".to_owned(),
        Some(XML_NS) if local == "space" => "xml:space".to_owned(),
        Some(_) => return Ok(Kept::Dropped),
    };
    let value = attribute.value();
    if local.len() > 2 && local.as_bytes()[..2].eq_ignore_ascii_case(b"on") {
        return Ok(Kept::Dropped);
    }
    if local == "href" {
        return Ok(match fragment(value) {
            Some(id) => Kept::Rewritten(name, format!("#{id}")),
            None => Kept::Dropped,
        });
    }
    if identifier(local) || attribute.namespace().is_some() {
        return Ok(Kept::As(name));
    }
    // Resolved with the style sheets, into presentation attributes.
    if local == "style" {
        return Ok(Kept::Dropped);
    }
    // `check_declaration` below refuses a backslash; an unreadable `url(`
    // is refused by `urls`.
    if value.to_ascii_lowercase().contains("url(") && urls(value)? == Urls::External {
        return Ok(Kept::Dropped);
    }
    Ok(Kept::Rewritten(name, check_declaration(local, value)?))
}

/// Escape `text` for an attribute value or a text node. Attributes also
/// escape tabs and line breaks, which a parser would otherwise normalize.
fn escape(text: &str, attribute: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attribute => out.push_str("&quot;"),
            '\'' if attribute => out.push_str("&apos;"),
            '\t' if attribute => out.push_str("&#9;"),
            '\n' if attribute => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            c => out.push(c),
        }
    }
    out
}

/// Write the kept parts of `document` back as SVG text.
pub(super) fn write(document: &Document<'_>) -> Result<String, FailureCode> {
    write_with_styles(document, false)
}

pub(super) fn write_generated(document: &Document<'_>) -> Result<String, FailureCode> {
    write_with_styles(document, true)
}

fn write_with_styles(document: &Document<'_>, generated: bool) -> Result<String, FailureCode> {
    let root = document.root_element();
    if !kept(root) || root.tag_name().name() != "svg" {
        return Err(FailureCode::RenderParse);
    }
    let mut writer = XmlWriter::new(Options {
        use_single_quote: false,
        indent: Indent::None,
        attributes_indent: Indent::None,
    });
    writer.set_preserve_whitespaces(true);
    let mut sheets = String::new();
    let mut elements = 0;
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        if !kept(node) {
            continue;
        }
        elements += 1;
        if node.tag_name().name() == "style" {
            sheets.extend(
                node.children()
                    .filter(Node::is_text)
                    .filter_map(|child| child.text()),
            );
        } else {
            pending.extend(node.children().filter(Node::is_element).rev());
        }
    }
    enum Sheets<'a> {
        External(css::StyleSheets),
        Generated(super::generated_css::StyleSheets<'a>),
    }
    let sheets = if generated {
        Sheets::Generated(super::generated_css::StyleSheets::parse(&sheets)?)
    } else {
        Sheets::External(css::StyleSheets::parse(&sheets, elements)?)
    };
    // Each entry is a node to enter, or (None) the end of an open element.
    let mut stack: Vec<Option<Node<'_, '_>>> = vec![Some(root)];
    // The font size each open element computes to, and the ids written.
    let mut sizes: Vec<f64> = Vec::new();
    // A generated diagram's first element with each id owns it, whether or
    // not it is written: a reference never moves to a later one.
    let mut owners: std::collections::HashMap<&str, roxmltree::NodeId> =
        std::collections::HashMap::new();
    if generated {
        for node in root.descendants().filter(Node::is_element) {
            if let Some(id) = plain(node, "id") {
                owners.entry(id).or_insert(node.id());
            }
        }
    }
    let mut written = 0usize;
    while let Some(entry) = stack.pop() {
        let Some(node) = entry else {
            writer.end_element();
            sizes.pop();
            continue;
        };
        if node.is_text() {
            let text = escape(node.text().unwrap_or_default(), false);
            written += text.len();
            writer.write_text(&text);
        } else if kept(node) && node.tag_name().name() != "style" {
            let name = node.tag_name().name();
            if name == "feConvolveMatrix" {
                let mut refused = false;
                numbers(plain(node, "order").unwrap_or_default(), |token| {
                    refused |= token
                        .parse::<f64>()
                        .map_or(true, |order| order > MAX_KERNEL_ORDER);
                });
                if refused {
                    return Err(FailureCode::RenderParse);
                }
            }
            let plain_href = plain(node, "href").and_then(fragment).is_some();
            // CSS, the element's `style` last, replaces presentation
            // attributes: the last value of each property is written.
            let mut applied: Vec<css::Applied> = Vec::new();
            let styles = match &sheets {
                Sheets::External(sheets) => sheets.applied(node)?,
                Sheets::Generated(sheets) => sheets.applied(node)?,
            };
            for (property, value) in styles {
                applied.retain(|(name, _)| *name != property);
                applied.push((property, value));
            }
            // The size this element's text computes to: a relative size in a
            // generated diagram resolves against its parent's.
            let parent_size = sizes.last().copied().unwrap_or(DEFAULT_FONT_SIZE);
            // A generated style sheet's relative font size resolves here,
            // against the size this element inherits; one that does not is
            // left out.
            if generated {
                applied.retain_mut(|(name, value)| {
                    if &**name != "font-size" || absolute_px(value).is_some() {
                        return true;
                    }
                    match relative_px(value, parent_size) {
                        Some(px) => {
                            *value = format_px(px).into();
                            true
                        }
                        None => false,
                    }
                });
            }
            let mut size = applied
                .iter()
                .find(|(name, _)| &**name == "font-size")
                .and_then(|(_, value)| absolute_px(value))
                .unwrap_or(parent_size);
            let mut attributes = Vec::new();
            let mut refused = false;
            for attribute in node.attributes() {
                if attribute.namespace().is_none()
                    && applied.iter().any(|(name, _)| &**name == attribute.name())
                {
                    continue;
                }
                if generated && attribute.namespace().is_none() {
                    match attribute.name() {
                        // Diagram renderers repeat ids; the first is the one
                        // a reference finds, as in a browser.
                        "id" if owners.get(attribute.value()) != Some(&node.id()) => continue,
                        "font-size" => {
                            if let Some(px) = relative_px(attribute.value(), parent_size) {
                                size = px;
                                attributes.push(("font-size".to_owned(), format_px(px)));
                                continue;
                            }
                            size = absolute_px(attribute.value()).unwrap_or(size);
                        }
                        _ => {}
                    }
                }
                match attribute_policy(&attribute, plain_href) {
                    Ok(Kept::As(name)) => attributes.push((name, attribute.value().to_owned())),
                    Ok(Kept::Rewritten(name, value)) => attributes.push((name, value)),
                    Ok(Kept::Dropped) => {}
                    // A generated diagram's element that does not pass, such
                    // as a marker drawn far off the page, is left out whole.
                    Err(FailureCode::RenderParse) if generated && node != root => {
                        refused = true;
                        break;
                    }
                    Err(failure) => return Err(failure),
                }
            }
            if refused {
                continue;
            }
            writer.start_element(name);
            if node == root {
                writer.write_attribute("xmlns", SVG_NS);
                writer.write_attribute("xmlns:xlink", XLINK_NS);
            }
            // usvg reads these three only from CSS: a `style` attribute of
            // checked keywords, composed here, carries them.
            let (style, applied): (Vec<_>, Vec<_>) = applied
                .into_iter()
                .partition(|(name, _)| css::css_only(name));
            let style = (!style.is_empty()).then(|| {
                let declarations: Vec<String> = style
                    .iter()
                    .map(|(name, value)| format!("{name}:{value}"))
                    .collect();
                ("style".to_owned(), declarations.join(";"))
            });
            let applied = applied
                .into_iter()
                .map(|(name, value)| (name.to_string(), value.to_string()));
            for (name, value) in attributes.into_iter().chain(applied).chain(style) {
                let value = escape(&value, true);
                written += name.len() + value.len() + 4;
                writer.write_attribute_raw(&name, |buffer| {
                    buffer.extend_from_slice(value.as_bytes())
                });
            }
            sizes.push(size);
            stack.push(None);
            stack.extend(node.children().rev().map(Some));
        }
        if written > MAX_SANITIZED_BYTES {
            return Err(FailureCode::RenderResource);
        }
    }
    let out = writer.end_document();
    if out.len() > MAX_SANITIZED_BYTES {
        return Err(FailureCode::RenderResource);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clean(svg: &str) -> Result<String, FailureCode> {
        write(&parse(svg)?)
    }

    const OPEN: &str =
        r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink">"#;

    /// A generated diagram keeps the first of repeated ids, leaves out whole
    /// an element that does not pass (a marker far off the page), resolves
    /// relative font sizes against the inherited size, and leaves out a
    /// declaration it cannot read; an outside SVG gets none of that.
    #[test]
    fn generated_diagrams_are_cleaned_where_outside_svg_is_refused() {
        let svg = format!(
            r##"{OPEN}<style>svg{{font-size:14px}}.d{{filter:drop-shadow( 1px 2px 2px rgba(185,185,185,1))}}.c{{fill:#ff0000}}</style><g id="a"><path id="a" d="M0 0"/></g><line x1="-12819875" x2="0" y1="0" y2="1"/><text font-size="4ex">T</text><g font-size="20px"><text font-size="50%">U</text><text font-size="1.5em">V</text></g><rect class="c d" width="1" height="1"/></svg>"##
        );
        let document = parse(&svg).unwrap();
        let out = write_generated(&document).unwrap();
        assert_eq!(out.matches(r#"id="a""#).count(), 1, "{out}");
        assert!(!out.contains("<line"), "{out}");
        assert!(out.contains(r#"font-size="28px""#), "{out}");
        assert!(out.contains(r#"font-size="10px""#), "{out}");
        assert!(out.contains(r#"font-size="30px""#), "{out}");
        assert!(out.contains(r##"fill="#ff0000""##), "{out}");
        assert!(!out.contains("drop-shadow"), "{out}");
        assert_eq!(write(&document), Err(FailureCode::RenderParse));
        // A style sheet's relative size resolves against the inherited one
        // too, and one past the bound is left out.
        let styled = format!(
            r##"{OPEN}<style>.r{{font-size:2em}}.h{{font-size:100000000%}}</style><g font-size="14px"><text class="r">X</text><text class="h">Y</text></g></svg>"##
        );
        let out = write_generated(&parse(&styled).unwrap()).unwrap();
        assert!(
            out.contains(r#"<text class="r" font-size="28px">X"#),
            "{out}"
        );
        assert!(out.contains(r#"<text class="h">Y"#), "{out}");
        // A left-out element keeps its id, whichever attribute comes first,
        // so a reference never moves to a later element with that id.
        for first in [r#"x="10000001" id="b""#, r#"id="b" x="10000001""#] {
            let owned = format!(
                r##"{OPEN}<defs><rect {first} width="1" height="1"/><rect id="b" width="1" height="1" fill="blue"/></defs><use href="#b"/></svg>"##
            );
            let out = write_generated(&parse(&owned).unwrap()).unwrap();
            assert!(!out.contains(r#"id="b""#), "{first}: {out}");
            assert!(out.contains(r##"fill="blue""##), "{first}: {out}");
        }
        // A size that would pass the number bound only before resolving is
        // still left out.
        let huge = format!(
            r##"{OPEN}<g font-size="9000000px"><text font-size="200%">W</text></g></svg>"##
        );
        let out = write_generated(&parse(&huge).unwrap()).unwrap();
        assert!(!out.contains("<text"), "{out}");
    }

    #[test]
    fn local_references_survive_and_others_are_removed() {
        let out = clean(&format!(
            r##"{OPEN}<use href="#a"/><use xlink:href="http://x/y.svg#a"/><image href="file:///etc/passwd"/><image href="data:image/png;base64,AA=="/><rect fill="url(#g)" stroke="url(other.svg#g)"/></svg>"##
        ))
        .unwrap();
        assert!(out.contains(r##"<use href="#a"/>"##), "{out}");
        assert!(!out.contains("http://x"), "{out}");
        assert!(!out.contains("file:"), "{out}");
        assert!(!out.contains("data:"), "{out}");
        assert!(out.contains(r##"fill="url(#g)""##), "{out}");
        assert!(!out.contains("other.svg"), "{out}");
    }

    #[test]
    fn font_shorthand_resets_local_and_inherited_kerning() {
        for body in [
            r#"<text style="font-kerning:none;font:32px serif">AV</text>"#,
            r#"<g style="font-kerning:none"><text style="font:32px serif">AV</text></g>"#,
        ] {
            let out = clean(&format!("{OPEN}{body}</svg>")).unwrap();
            let doc = parse(&out).unwrap();
            let text = doc.descendants().find(|n| n.has_tag_name("text")).unwrap();
            assert_eq!(text.attribute("style"), Some("font-kerning:auto"), "{out}");
        }
    }

    #[test]
    fn stylesheet_xml_comments_are_inert() {
        for comment in ["editor note", "rect { fill: red }"] {
            let out = clean(&format!(
                "{OPEN}<style><!--{comment}--></style><rect width='1' height='1'/></svg>"
            ))
            .unwrap();
            assert!(
                !out.contains("fill=\"red\""),
                "comment applied a rule: {out}"
            );
        }
    }

    #[test]
    fn style_declarations_with_outside_references_are_removed() {
        let out = clean(&format!(
            r##"{OPEN}<rect style="fill:url(#g); stroke: url('https://x/p.png') ; opacity:0.5"/></svg>"##
        ))
        .unwrap();
        assert!(out.contains(r##"fill="url(#g)""##), "{out}");
        assert!(out.contains(r#"opacity="0.5""#), "{out}");
        assert!(!out.contains("https"), "{out}");
    }

    #[test]
    fn unreadable_references_refuse_the_document() {
        for svg in [
            format!(r#"{OPEN}<rect style="fill:u\72l(http://x)"/></svg>"#),
            format!(r#"{OPEN}<rect fill="url(#g"/></svg>"#),
            format!(r#"{OPEN}<rect style="fill:url('#g)"/></svg>"#),
            format!(r#"{OPEN}<style>@import "x.css";</style></svg>"#),
            format!(r#"{OPEN}<style>rect {{ fill: \75 rl(x) }}</style></svg>"#),
        ] {
            assert_eq!(clean(&svg).unwrap_err(), FailureCode::RenderParse, "{svg}");
        }
    }

    #[test]
    fn escapes_survive_a_round_trip() {
        let out = clean(&format!(
            r#"{OPEN}<text data-x="a&amp;b&lt;&quot;&#10;c">&amp;lt; &lt;tag&gt; ]]&gt;</text></svg>"#
        ))
        .unwrap();
        let document = parse(&out).unwrap();
        let text = document
            .descendants()
            .find(|node| node.has_tag_name("text"))
            .unwrap();
        assert_eq!(text.attribute("data-x"), Some("a&b<\"\nc"));
        assert_eq!(text.text(), Some("&lt; <tag> ]]>"));
    }

    #[test]
    fn scripts_foreign_content_and_events_are_dropped() {
        let out = clean(&format!(
            r##"{OPEN}<script>alert(1)</script><switch><foreignObject><p xmlns="http://www.w3.org/1999/xhtml">html</p></foreignObject><text>fallback</text></switch><rect onload="x()" onclick="y()"/><metadata><x:rdf xmlns:x="urn:x"/></metadata><text><tref href="#t"/></text></svg>"##
        ))
        .unwrap();
        for absent in [
            "script",
            "alert",
            "foreignObject",
            "html",
            "onload",
            "onclick",
            "rdf",
            "tref",
        ] {
            assert!(!out.contains(absent), "{absent} in {out}");
        }
        assert!(out.contains("<text>fallback</text>"), "{out}");
    }

    #[test]
    fn style_sheets_in_dropped_subtrees_have_no_effect() {
        for (open, close) in [
            ("<foreignObject>", "</foreignObject>"),
            ("<script>", "</script>"),
            (
                r#"<html xmlns="http://www.w3.org/1999/xhtml"><svg xmlns="http://www.w3.org/2000/svg">"#,
                "</svg></html>",
            ),
        ] {
            for style in ["rect { display: none }", "@import 'outside.css';"] {
                let out = clean(&format!(
                    "{OPEN}<style>rect {{ fill: red }}</style>{open}<g><style>{style}</style></g>{close}<rect/></svg>"
                ))
                .unwrap();
                let document = parse(&out).unwrap();
                let rect = document
                    .descendants()
                    .find(|node| node.has_tag_name("rect"))
                    .unwrap();
                assert_eq!(rect.attribute("fill"), Some("red"), "{out}");
                assert_eq!(rect.attribute("display"), None, "{out}");
            }
        }
    }

    #[test]
    fn attributes_are_counted_before_the_parser_runs() {
        let many: String = (0..257).map(|i| format!(" a{i}=\"\"")).collect();
        assert_eq!(
            parse(&format!("{OPEN}<rect{many}/></svg>")).unwrap_err(),
            FailureCode::RenderResource
        );
        // Signs inside quotes, comments and character data are not counted.
        let quoted = "=".repeat(1_000);
        assert!(parse(&format!(
            r#"{OPEN}<!-- <a {quoted}> --><text data-x="{quoted}"><![CDATA[<{quoted}>]]></text></svg>"#
        ))
        .is_ok());
        assert_eq!(most_attributes(r#"<a b="1" c='>=' d=2>"#), 3);
    }

    #[test]
    fn a_dtd_is_refused() {
        let svg = r#"<!DOCTYPE svg [<!ENTITY a "aaaa">]><svg xmlns="http://www.w3.org/2000/svg"><text>&a;</text></svg>"#;
        assert_eq!(clean(svg).unwrap_err(), FailureCode::RenderParse);
    }

    #[test]
    fn style_sheets_and_style_attributes_become_attributes() {
        let out = clean(&format!(
            r##"{OPEN}<style>/* c */ #b {{ stroke: blue }} .a {{ fill: red; stroke: green }} rect {{ opacity: .5 }} .p {{ fill: url(#g) }} .q {{ fill: url(http://x/) }}</style><rect class="a p q" id="b" fill="black" style="stroke-width:2"/></svg>"##
        ))
        .unwrap();
        // No CSS reaches usvg: the winners are written as attributes.
        for absent in ["<style", "style=", "black", "green", "http://x"] {
            assert!(!out.contains(absent), "{absent} in {out}");
        }
        for present in [
            r#"stroke="blue""#,
            r##"fill="url(#g)""##,
            r#"opacity=".5""#,
            r#"stroke-width="2""#,
        ] {
            assert!(out.contains(present), "{present} in {out}");
        }
        // Shorthands expand; non-presentation properties do not apply.
        let out = clean(&format!(
            r##"{OPEN}<path style="marker:url(#m);width:100;font:italic 14px serif"/></svg>"##
        ))
        .unwrap();
        for present in [
            r##"marker-start="url(#m)""##,
            r##"marker-end="url(#m)""##,
            r#"font-style="italic""#,
            r#"font-size="14px""#,
        ] {
            assert!(out.contains(present), "{present} in {out}");
        }
        assert!(!out.contains("width"), "{out}");
    }

    #[test]
    fn properties_usvg_reads_only_from_css_stay_in_a_composed_style() {
        let out = clean(&format!(
            r#"{OPEN}<style>g {{ isolation: isolate }}</style><g style="mix-blend-mode:Multiply;font-kerning:none;opacity:.5"/><rect style="mix-blend-mode:plus-darker"/></svg>"#
        ))
        .unwrap();
        assert!(
            out.contains(r#"style="isolation:isolate;mix-blend-mode:multiply;font-kerning:none""#),
            "{out}"
        );
        assert!(out.contains(r#"opacity=".5""#), "{out}");
        // A value usvg would not read is left out.
        assert!(out.contains("<rect/>"), "{out}");
    }

    #[test]
    fn css_this_does_not_resolve_is_refused() {
        for svg in [
            format!("{OPEN}<style>g rect {{ fill: red }}</style></svg>"),
            format!("{OPEN}<style>a + b {{ fill: red }}</style></svg>"),
            format!("{OPEN}<style>@media screen {{ rect {{ fill: red }} }}</style></svg>"),
            format!("{OPEN}<style>rect {{ fill: red ! important }}</style></svg>"),
            format!("{OPEN}<style>rect {{ *fill: red }}</style></svg>"),
            format!(r#"{OPEN}<rect style="*fill:red"/></svg>"#),
            format!(r#"{OPEN}<rect style="fill:red!important"/></svg>"#),
            format!(r#"{OPEN}<rect fill="\red"/></svg>"#),
            format!("{OPEN}<style>rect {{ font-size: 2em }}</style></svg>"),
            format!("{OPEN}<style>rect {{ fill: red }} /* unclosed</style></svg>"),
        ] {
            assert_eq!(clean(&svg).unwrap_err(), FailureCode::RenderParse, "{svg}");
        }
    }

    #[test]
    fn tiny_numbers_are_written_as_zero() {
        let out = clean(&format!(
            r#"{OPEN}<style>rect {{ stroke-width: 1e-30px }}</style><marker markerWidth="1e-30" markerHeight="1e-30em"/><path d="M1e-9.5 2" style="stroke-opacity:3e-12"/><rect/></svg>"#
        ))
        .unwrap();
        for present in [
            r#"markerWidth="0""#,
            r#"markerHeight="0em""#,
            r#"d="M0 .5 2""#,
            r#"stroke-opacity="0""#,
            r#"stroke-width="0px""#,
        ] {
            assert!(out.contains(present), "{present} in {out}");
        }
    }

    #[test]
    fn declarations_refuse_what_the_structural_count_cannot_follow() {
        for svg in [
            format!(r#"{OPEN}<text font-size="xx-large"/></svg>"#),
            format!(r#"{OPEN}<text style="font:10000000em/1 serif"/></svg>"#),
            format!(r#"{OPEN}<rect mask="inherit"/></svg>"#),
            format!(r#"{OPEN}<rect style="clip-path:inherit"/></svg>"#),
            format!(r##"{OPEN}<rect filter="url(#a) url(#b)"/></svg>"##),
            format!(r#"{OPEN}<rect filter="blur(2)"/></svg>"#),
            format!(r#"{OPEN}<svg width="10000000%"/></svg>"#),
            format!(
                r#"{OPEN}<rect stroke-dasharray="{}"/></svg>"#,
                "1 ".repeat(65)
            ),
            format!(r#"{OPEN}<text font-family="{}"/></svg>"#, "a,".repeat(200)),
            format!(
                r#"{OPEN}<g stroke-dasharray="1{}1"/></svg>"#,
                " ".repeat(2_000)
            ),
            format!(
                r#"{OPEN}<text style="font-variation-settings:{}"/></svg>"#,
                "'wght' 400,".repeat(30)
            ),
        ] {
            assert_eq!(clean(&svg).unwrap_err(), FailureCode::RenderParse, "{svg}");
        }
        // A `font` shorthand with no readable size is left out, as usvg
        // leaves it.
        let out = clean(&format!(
            r#"{OPEN}<text style="font:bold medium serif"/></svg>"#
        ))
        .unwrap();
        assert!(!out.contains("font"), "{out}");
        assert!(
            clean(&format!(
                r##"{OPEN}<text font-size="12pt" style="font:bold 14px/1.2 serif" filter="url(#f)" mask="none"/><rect width="120%" stroke-dasharray="4 2"/></svg>"##
            ))
            .is_ok()
        );
    }

    #[test]
    fn declarations_refuse_important_and_relative_font_sizes() {
        for svg in [
            format!(r##"{OPEN}<rect style="fill:url(#a)!important;fill:none"/></svg>"##),
            format!(r#"{OPEN}<g font-size="10000000em"/></svg>"#),
            format!(r#"{OPEN}<text style="font-size:larger"/></svg>"#),
        ] {
            assert_eq!(clean(&svg).unwrap_err(), FailureCode::RenderParse, "{svg}");
        }
        assert!(
            clean(&format!(
                r#"{OPEN}<text font-size="12" style="font-size:14px"/></svg>"#
            ))
            .is_ok()
        );
    }

    #[test]
    fn convolution_orders_are_bounded() {
        assert_eq!(
            clean(&format!(
                r#"{OPEN}<filter><feConvolveMatrix order="65536 65536"/></filter></svg>"#
            ))
            .unwrap_err(),
            FailureCode::RenderParse
        );
        assert!(
            clean(&format!(r#"{OPEN}<filter><feConvolveMatrix order="3" kernelMatrix="0 0 0 0 1 0 0 0 0"/></filter></svg>"#))
                .is_ok()
        );
    }

    #[test]
    fn a_non_ascii_attribute_name_is_written_back() {
        let out = clean(&format!(r#"{OPEN}<rect 名="x" o="y"/></svg>"#)).unwrap();
        assert!(out.contains(r#"名="x""#), "{out}");
    }

    #[test]
    fn of_namespaced_attributes_only_the_used_href_and_space_survive() {
        let out = clean(&format!(
            r##"{OPEN}<use xlink:href="#small" href="#large"/><use xlink:href="#only"/><text xml:space="preserve" xml:base="file:///x/">a</text><polyline xlink:marker-mid="url(#m)" xlink:title="t"/></svg>"##
        ))
        .unwrap();
        assert!(out.contains(r##"<use href="#large"/>"##), "{out}");
        assert!(out.contains(r##"<use xlink:href="#only"/>"##), "{out}");
        assert!(out.contains(r#"xml:space="preserve""#), "{out}");
        for absent in ["#small", "xml:base", "marker-mid", "xlink:title"] {
            assert!(!out.contains(absent), "{absent} in {out}");
        }
    }

    #[test]
    fn many_short_fragments_in_an_unknown_attribute_stay_fast() {
        let value = "#a ".repeat(500_000);
        let svg = format!(r#"{OPEN}<rect note="{value}"/></svg>"#);
        assert!(svg.len() < kettle_media::MAX_SVG_BYTES);
        let started = std::time::Instant::now();
        let out = clean(&svg).unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        let document = parse(&out).unwrap();
        let rect = document
            .descendants()
            .find(|node| node.has_tag_name("rect"))
            .unwrap();
        assert_eq!(rect.attribute("note"), Some(value.as_str()));
        assert_eq!(
            bound_numbers("1e-9 #a1e99 URL('#g1e99') 2e-9#b").unwrap(),
            "0 #a1e99 URL('#g1e99') 0#b"
        );
    }

    /// usvg reads `1e70e0` as `1e70` and keeps the path up to the error
    /// after it, so the bounds read it the same way: past `MAX_NUMBER` it
    /// refuses the document (an arc to `1e70` is drawn as some 1e11 curves),
    /// and below `MIN_NUMBER` it is written as zero.
    #[test]
    fn a_second_exponent_hides_no_number_from_the_bounds() {
        for value in [
            r#"<path d="M0 0L0 1e70e0"/>"#,
            r#"<path d="M0 0A1 1 0 0 1 0 1e70e0"/>"#,
            r#"<polyline points="0 0 0 9e9e9"/>"#,
            r#"<svg viewBox="0 0 1 1e70e0"/>"#,
        ] {
            let svg = format!("{OPEN}{value}</svg>");
            assert_eq!(clean(&svg).unwrap_err(), FailureCode::RenderParse, "{svg}");
        }
        assert_eq!(bound_numbers("M0 0L0 1e-70e0").unwrap(), "M0 0L0 0e0");
        // A unit beginning with `e` still ends the number it follows.
        assert_eq!(bound_numbers("1e-9em 2e-9ex").unwrap(), "0em 0ex");
        let mut tokens = Vec::new();
        numbers("1e70e0 1e5e-3", |token| tokens.push(token.to_owned()));
        assert_eq!(tokens, ["1e70", "0", "1e5", "-3"]);
    }

    /// A font family is a list of names, so the bounds leave the digits in
    /// one alone: a name with a long digit run or a second exponent is not
    /// refused, and one with a tiny-looking number is not rewritten.
    #[test]
    fn font_family_names_are_kept_as_written() {
        for family in [
            "'Acme1e2e10000001',sans-serif",
            "Font99999999, serif",
            "'Font 1e-9'",
        ] {
            assert_eq!(check_declaration("font-family", family).unwrap(), family);
            let svg = format!(r#"{OPEN}<text font-family="{family}">a</text></svg>"#);
            assert!(clean(&svg).is_ok(), "{svg}");
        }
    }

    #[test]
    fn numbers_past_the_bounds_refuse_the_document() {
        for svg in [
            format!(r#"{OPEN}<rect width="1e30" height="1"/></svg>"#),
            format!(r#"{OPEN}<marker markerWidth="1e30em"/></svg>"#),
            format!(r#"{OPEN}<path d="M0 0L99999999 0"/></svg>"#),
            format!(r#"{OPEN}<rect style="stroke-width: 1e10"/></svg>"#),
            format!(r#"{OPEN}<style>rect {{ stroke-width: 1e10 }}</style></svg>"#),
        ] {
            assert_eq!(clean(&svg).unwrap_err(), FailureCode::RenderParse, "{svg}");
        }
        // Editor rounding noise, hex colors and names with digits are fine.
        assert!(
            clean(&format!(
                r##"{OPEN}<g id="a1e99" class="c1e99" transform="matrix(1 1.2246468e-16 -1.2246468e-16 1 0 0)"><rect fill="#1e9999" stroke="url(#g1e400)"/></g></svg>"##
            ))
            .is_ok()
        );
    }
}
