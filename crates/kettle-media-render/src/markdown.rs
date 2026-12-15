//! Markdown pages and diagram galleries share one parser and one source snapshot.

use std::borrow::Cow;
use std::mem::take;

use kettle_media::{
    FailureCode, Job, JobKind, MAX_FENCE_BYTES, MAX_FENCES, MAX_MARKDOWN_BYTES, Rendered,
    content_digest,
};
use merman::OperationControl;
use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use crate::{mermaid, source};

mod layout;

const MAX_BLOCKS: usize = 1200;
const MAX_TABLE_COLS: usize = 12;
const MAX_TABLE_ROWS: usize = 200;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct InlineStyle {
    bold: bool,
    italic: bool,
    strike: bool,
    code: bool,
    link: bool,
}

struct Span {
    text: String,
    style: InlineStyle,
}

enum ListMarker {
    Bullet,
    Number(u64),
    Task(bool),
}

enum TextKind {
    Heading(u8),
    Paragraph,
    Quote,
}

type Marker = (usize, ListMarker);

#[derive(Default)]
struct Table {
    alignments: Vec<Alignment>,
    rows: Vec<Vec<Vec<Span>>>,
}

enum Block {
    Text(TextKind, Vec<Span>),
    Code { language: String, code: String },
    Table(Table),
    Rule,
    Mermaid(usize),
}

#[derive(Default)]
pub(crate) struct Document {
    blocks: Vec<(Option<Marker>, Block)>,
    diagrams: Vec<String>,
    structured: bool,
    opening_title: bool,
    overflow: bool,
}

impl Document {
    pub(crate) fn is_markdown(&self, dot: bool) -> bool {
        !self.diagrams.is_empty() || (self.structured && !dot)
    }

    pub(crate) fn could_be_mermaid(&self, source: &str) -> Result<bool, FailureCode> {
        if !self.diagrams.is_empty()
            || self.opening_title
            || matches!(self.blocks.first(), Some((_, Block::Rule)))
            || source.len() > kettle_media::MAX_MERMAID_BYTES
        {
            return Ok(false);
        }
        crate::guarded(FailureCode::RenderParse, || {
            Ok(merman_core::DetectorRegistry::pinned_mermaid_baseline()
                .detect_type(source, &mut merman_core::MermaidConfig::empty_object())
                .is_ok())
        })
    }

    fn push(&mut self, marker: Option<Marker>, block: Block) {
        if self.blocks.len() >= MAX_BLOCKS {
            self.overflow = true;
        } else if !self.overflow {
            self.blocks.push((marker, block));
        }
    }

    pub(crate) fn render(
        self,
        job: &Job,
        snapshot: &source::Snapshot<'_>,
        index: u8,
        control: OperationControl,
    ) -> Result<Rendered, FailureCode> {
        // Keep a gallery's full-size diagrams and individual sources. A document
        // too long to paginate can still offer all its diagrams as a gallery.
        let gallery = match job.kind {
            JobKind::MarkdownDiagrams { .. } => true,
            JobKind::Auto if !self.diagrams.is_empty() => {
                self.blocks.iter().all(|(marker, block)| match block {
                    Block::Mermaid(_) | Block::Text(TextKind::Heading(_), _) => true,
                    Block::Text(_, spans) => marker.is_some() && spans.is_empty(),
                    _ => false,
                })
            }
            _ => false,
        };
        if !gallery {
            if !self.overflow {
                match layout::render(job, snapshot, &self, index, &control) {
                    Err(FailureCode::TooLarge) => {}
                    result => return result,
                }
            }
            if job.kind != JobKind::Auto || self.diagrams.is_empty() {
                return Err(too_large(snapshot));
            }
        }
        if self.diagrams.is_empty() {
            return Err(FailureCode::UnsupportedMedia);
        }
        let page = self
            .diagrams
            .get(usize::from(index))
            .ok_or(FailureCode::IndexOutOfRange)?;
        let page_snapshot = source::Snapshot {
            bytes: Cow::Borrowed(page.as_bytes()),
            identity: None,
        };
        let mut rendered = mermaid::render_loaded(job, &page_snapshot, control)?;
        rendered.digest = content_digest(&snapshot.bytes, snapshot.identity)
            .map_err(|_| FailureCode::BadParams)?;
        rendered.exact_source = Some(
            std::str::from_utf8(&snapshot.bytes)
                .map_err(|_| FailureCode::UnsupportedMedia)?
                .to_owned(),
        );
        rendered.fence_count = self.diagrams.len() as u8;
        rendered.fence_index = Some(index);
        rendered.fence_sources = self.diagrams;
        Ok(rendered)
    }
}

fn too_large(snapshot: &source::Snapshot<'_>) -> FailureCode {
    if snapshot.identity.is_some() {
        FailureCode::FileTooLarge
    } else {
        FailureCode::TooLarge
    }
}

#[derive(Default)]
struct Text {
    spans: Vec<Span>,
    style: InlineStyle,
    heading: Option<u8>,
    quote_depth: usize,
    marker: Option<Marker>,
}

impl Text {
    fn push(&mut self, text: &str, style: InlineStyle) {
        if let Some(last) = self.spans.last_mut()
            && last.style == style
        {
            last.text.push_str(text);
        } else if !text.is_empty() {
            self.spans.push(Span {
                text: text.to_owned(),
                style,
            });
        }
    }

    fn flush(&mut self, document: &mut Document) {
        let spans = take(&mut self.spans);
        let heading = self.heading.take();
        if spans.iter().all(|s| s.text.trim().is_empty()) {
            return;
        }
        let kind = if let Some(level) = heading {
            TextKind::Heading(level)
        } else if self.quote_depth > 0 && self.marker.is_none() {
            TextKind::Quote
        } else {
            TextKind::Paragraph
        };
        document.push(self.marker.take(), Block::Text(kind, spans));
    }

    // Empty items and items starting with a nested list need a line of their own.
    fn finish_item(&mut self, document: &mut Document) {
        self.flush(document);
        if let Some(marker) = self.marker.take() {
            document.push(Some(marker), Block::Text(TextKind::Paragraph, Vec::new()));
        }
    }
}

// A pair of horizontal rules can surround ordinary Markdown. Require a YAML
// mapping before removing a front matter block.
fn without_front_matter(source: &str) -> &str {
    let source = source.trim_start_matches('\u{feff}');
    match merman_core::preprocess::split_frontmatter_block(source) {
        Some(block) if is_metadata(&block.dedented_body) => block.stripped,
        _ => source,
    }
}

fn is_metadata(yaml: &str) -> bool {
    use granit_parser::{Event as Yaml, ScalarStyle};

    let mut events = granit_parser::Parser::new_from_str(yaml);
    let root = events
        .by_ref()
        .map_while(Result::ok)
        .find(|(event, _)| event.is_node());
    if !matches!(root, Some((Yaml::MappingStart(..), _))) {
        return false;
    }
    // Tildes can be plain YAML text. Check fences in their Markdown list
    // or quote context, omitting only the bodies of actual block scalars.
    let mut context = String::new();
    let mut start = 0;
    for result in events {
        let Ok((event, span)) = result else {
            return false;
        };
        if matches!(
            event,
            Yaml::Scalar(_, ScalarStyle::Literal | ScalarStyle::Folded, ..)
        ) && let Some(range) = span.byte_range()
        {
            context.push_str(&yaml[start..range.start]);
            // The span may include indentation from the next list item.
            let scalar = &yaml[range.clone()];
            context.push_str(&scalar[scalar.trim_end().len()..]);
            start = range.end;
        }
    }
    let text = if start == 0 {
        yaml
    } else {
        context.push_str(&yaml[start..]);
        &context
    };
    !(text.contains("```") || text.contains("~~~"))
        || !Parser::new(text).any(|event| {
            matches!(
                event,
                Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(_)))
            )
        })
}

pub(crate) fn parse(
    source: &str,
    snapshot: &source::Snapshot<'_>,
    control: &OperationControl,
) -> Result<Document, FailureCode> {
    let checkpoint = || control.checkpoint().map_err(|_| FailureCode::RenderTimeout);
    snapshot.within(MAX_MARKDOWN_BYTES)?;
    checkpoint()?;
    let source = crate::guarded(FailureCode::RenderParse, || {
        Ok(without_front_matter(source))
    })?;
    checkpoint()?;
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut parser = crate::guarded(FailureCode::RenderParse, || {
        Ok(Parser::new_ext(source, options).into_offset_iter())
    })?;
    let mut doc = Document::default();
    let mut text = Text::default();
    let mut styles = Vec::new();
    let mut lists = Vec::new();
    let mut code_block: Option<(String, String)> = None;
    let mut table = Table::default();
    let mut row = Vec::new();
    let mut headings = 0;
    let mut other = false;
    let mut rich = false;
    let mut span_count = 0usize;
    loop {
        checkpoint()?;
        let Some((event, range)) = crate::guarded(FailureCode::RenderParse, || Ok(parser.next()))?
        else {
            break;
        };
        // Continue scanning fences after a layout limit so a gallery is always complete.
        if matches!(
            event,
            Event::Text(_) | Event::Code(_) | Event::Start(Tag::Image { .. })
        ) {
            span_count += 1;
            doc.overflow |= span_count > 65536;
        }
        match event {
            Event::Start(Tag::CodeBlock(kind)) => {
                text.flush(&mut doc);
                let language = match kind {
                    CodeBlockKind::Fenced(info) => {
                        doc.structured = true;
                        info.split_whitespace().next().unwrap_or("").to_owned()
                    }
                    CodeBlockKind::Indented => String::new(),
                };
                code_block = Some((language, String::new()));
            }
            Event::Text(value) if code_block.is_some() => {
                if let Some((_, code)) = &mut code_block {
                    code.push_str(&value);
                }
            }
            Event::End(TagEnd::CodeBlock) => {
                let Some((language, code)) = code_block.take() else {
                    continue;
                };
                if language.eq_ignore_ascii_case("mermaid") {
                    if !code.trim().is_empty() {
                        if code.len() > MAX_FENCE_BYTES || doc.diagrams.len() == MAX_FENCES {
                            return Err(too_large(snapshot));
                        }
                        doc.push(text.marker.take(), Block::Mermaid(doc.diagrams.len()));
                        doc.diagrams.push(code);
                    }
                } else {
                    let language = language.chars().take(20).collect();
                    doc.push(text.marker.take(), Block::Code { language, code });
                }
            }
            _ if doc.overflow => {}
            Event::Start(Tag::Heading { level, .. }) => {
                text.flush(&mut doc);
                text.heading = Some(level as u8);
                headings += 1;
                // Dashes in a label or state diagram can underline several
                // Mermaid statements, separated by newlines or semicolons.
                let heading = &source[range];
                if doc.blocks.is_empty() {
                    doc.opening_title = heading.lines().count() <= 2 && !heading.contains(';');
                }
                rich |= level != HeadingLevel::H1 || heading.trim_end().contains('\n');
            }
            Event::Start(Tag::Paragraph) => other = true,
            Event::End(TagEnd::Heading(_) | TagEnd::Paragraph) => text.flush(&mut doc),
            Event::Start(Tag::BlockQuote(_)) => {
                text.flush(&mut doc);
                text.quote_depth += 1;
                other = true;
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                text.flush(&mut doc);
                text.quote_depth -= 1;
            }
            Event::Start(Tag::List(start)) => {
                text.finish_item(&mut doc);
                lists.push(start);
                other = true;
            }
            Event::End(TagEnd::List(_)) => {
                lists.pop();
            }
            Event::Start(Tag::Item) => {
                let marker = match lists.last_mut() {
                    Some(Some(n)) => {
                        let value = *n;
                        *n = n.saturating_add(1);
                        ListMarker::Number(value)
                    }
                    _ => ListMarker::Bullet,
                };
                text.marker = Some((lists.len().saturating_sub(1).min(3), marker));
            }
            Event::End(TagEnd::Item) => {
                text.finish_item(&mut doc);
            }
            Event::TaskListMarker(checked) => {
                doc.structured = true;
                if let Some((_, marker)) = &mut text.marker {
                    *marker = ListMarker::Task(checked);
                }
            }
            Event::Start(Tag::Table(alignments)) => {
                doc.structured = true;
                text.flush(&mut doc);
                doc.overflow |= alignments.len() > MAX_TABLE_COLS;
                table.alignments = alignments;
            }
            Event::End(TagEnd::TableCell) => row.push(take(&mut text.spans)),
            Event::End(TagEnd::TableHead | TagEnd::TableRow) => {
                doc.overflow |= table.rows.len() > MAX_TABLE_ROWS;
                table.rows.push(take(&mut row));
            }
            Event::End(TagEnd::Table) => {
                doc.push(text.marker.take(), Block::Table(take(&mut table)))
            }
            Event::Rule => {
                text.flush(&mut doc);
                doc.push(text.marker.take(), Block::Rule);
            }
            Event::Start(Tag::Image { .. }) => text.push("[", text.style),
            Event::Start(tag) => {
                let mut style = text.style;
                match tag {
                    Tag::Strong => style.bold = true,
                    Tag::Emphasis => style.italic = true,
                    Tag::Strikethrough => style.strike = true,
                    Tag::Link { .. } => style.link = true,
                    _ => continue,
                }
                rich = true;
                styles.push(text.style);
                text.style = style;
            }
            Event::End(
                TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough | TagEnd::Link,
            ) => {
                text.style = styles.pop().unwrap_or_default();
            }
            Event::End(TagEnd::Image) => text.push("]", text.style),
            Event::Code(value) => {
                rich = true;
                text.push(
                    &value,
                    InlineStyle {
                        code: true,
                        ..text.style
                    },
                );
            }
            Event::Text(value) => text.push(&value, text.style),
            Event::SoftBreak => text.push(" ", text.style),
            Event::HardBreak => text.push("\n", text.style),
            _ => {}
        }
    }
    doc.structured |= headings > 1
        || (headings > 0 && other && (rich || source.lines().any(|l| l.trim().is_empty())));
    Ok(doc)
}

pub(crate) fn render(job: &Job, index: u8) -> Result<Rendered, FailureCode> {
    let control = mermaid::control();
    let snapshot = source::load(&job.source, MAX_MARKDOWN_BYTES)?;
    let source = std::str::from_utf8(&snapshot.bytes).map_err(|_| FailureCode::UnsupportedMedia)?;
    parse(source, &snapshot, &control)?.render(job, &snapshot, index, control)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kettle_media::{Canvas, Source, Target, Theme, content_digest};
    use std::borrow::Cow;
    use std::time::Duration;

    fn inline(text: &str) -> source::Snapshot<'_> {
        source::Snapshot {
            bytes: Cow::Borrowed(text.as_bytes()),
            identity: None,
        }
    }

    fn pages(
        document: &str,
        snapshot: &source::Snapshot<'_>,
        control: &OperationControl,
    ) -> Result<Vec<String>, FailureCode> {
        parse(document, snapshot, control).map(|doc| doc.diagrams)
    }

    fn pages_of(document: &str) -> Result<Vec<String>, FailureCode> {
        pages(document, &inline(document), &mermaid::control())
    }

    fn job(document: &str, index: u8) -> Job {
        Job {
            kind: JobKind::MarkdownPage { index },
            source: Source::Bytes(document.as_bytes().to_vec()),
            target: Target {
                width: 320,
                height: 200,
                scale: 1.0,
                crop: None,
            },
            theme: Theme {
                background: [20, 24, 30, 255],
                foreground: [240, 242, 244, 255],
                palette: [[160, 100, 180, 255]; 16],
                accent: [125, 207, 255, 255],
                is_dark: true,
            },
            canvas: Canvas::Theme,
            fallback_fonts: Vec::new(),
        }
    }

    fn fence(body: &str) -> String {
        format!("```mermaid\n{body}\n```\n")
    }

    fn auto(document: &str) -> Job {
        Job {
            kind: JobKind::Auto,
            ..job(document, 0)
        }
    }

    /// Mermaid fences are pages in document order, backtick or tilde, the
    /// language in any case and with attributes after it, inside list items
    /// and block quotes with their indentation removed. Other languages,
    /// indented code, fences in no language and blank fences are not pages.
    #[test]
    fn mermaid_fences_are_pages_in_document_order() {
        let document = concat!(
            "# Notes\n\n",
            "```mermaid\nflowchart LR\n  A --> B\n```\n\n",
            "```rust\nfn main() {}\n```\n\n",
            "    flowchart TD\n    indented --> code\n\n",
            "~~~ Mermaid title=\"second\"\nsequenceDiagram\n  A->>B: hi\n~~~\n\n",
            "```\nflowchart LR\n  no --> language\n```\n\n",
            "- a list item\n\n  ```MERMAID\n  pie\n    \"a\" : 1\n  ```\n\n",
            "> ```mermaid\n> graph TD\n>   quoted --> fence\n> ```\n\n",
            "```mermaid\n   \n```\n",
            "```mermaid-ish\nflowchart LR\n```\n",
        );
        assert_eq!(
            pages_of(document).unwrap(),
            [
                "flowchart LR\n  A --> B\n",
                "sequenceDiagram\n  A->>B: hi\n",
                "pie\n  \"a\" : 1\n",
                "graph TD\n  quoted --> fence\n",
            ]
        );
    }

    /// An unclosed fence runs to the end of the document, as CommonMark has
    /// it; a longer closing fence closes it, a shorter one is its text.
    #[test]
    fn fences_open_and_close_as_commonmark_reads_them() {
        assert_eq!(
            pages_of("````mermaid\nflowchart LR\n```\nA --> B\n`````\nafter\n").unwrap(),
            ["flowchart LR\n```\nA --> B\n"]
        );
        assert_eq!(
            pages_of("text\n\n```mermaid\nflowchart LR\n  A --> B\n").unwrap(),
            ["flowchart LR\n  A --> B\n"]
        );
        assert_eq!(
            pages_of("plain prose, no fences").unwrap(),
            Vec::<String>::new()
        );
        assert_eq!(pages_of("").unwrap(), Vec::<String>::new());
        let section = "---\n# Links\n[Guide](https://example.com)\n\n  ~~~mermaid\n  flowchart LR\n  A --> B\n  ~~~\n---\n\n# Notes\n\nBody.";
        assert_eq!(pages_of(section).unwrap(), ["flowchart LR\nA --> B\n"]);
        let nested = concat!(
            "---\nInfo: [Guide](https://example.com)\n\n  - Diagram\n\n",
            "    ~~~mermaid\n    flowchart LR\n    A --> B\n    ~~~\n---\n# Notes\n"
        );
        for title in ["Diagram", "Separator:|", "Separator: |#text"] {
            let section = nested.replace("Diagram", title);
            assert_eq!(
                pages_of(&section).unwrap(),
                ["flowchart LR\nA --> B\n"],
                "{title}"
            );
        }
        for (intro, indent) in [
            ("Info: [Guide](guide.md)\n\n  1. Separator: |", "     "),
            ("Info:\n  - Example: |\n      sample\n  - Diagram", "      "),
        ] {
            let nested = format!(
                "---\n{intro}\n\n{indent}~~~mermaid\n{indent}graph TD\n{indent}A --> B\n{indent}~~~\n---\n~~~mermaid\ngraph TD\nC --> D\n~~~\n"
            );
            assert_eq!(
                pages_of(&nested).unwrap(),
                ["graph TD\nA --> B\n", "graph TD\nC --> D\n"]
            );
        }
        let scalar = "---\nInfo:\n  - Example: | # literal\n      ~~~mermaid\n      sample\n      ~~~\n---\n# Notes\n";
        assert!(pages_of(scalar).unwrap().is_empty());
        let plain = "---\nInfo: Guide\n\n  ~~~mermaid\n  graph TD\n  A --> B\n  ~~~\n---\n";
        assert_eq!(pages_of(plain).unwrap(), ["graph TD\nA --> B\n"]);
        for label in [
            "Info: [Guide](https://example.com)",
            "Info: > [Guide](https://example.com)",
            "Info: ![Guide](guide.png) |",
            "Info: !one,two |",
            "Info: &one &two |",
            "Info: !one !two |",
        ] {
            for prefix in ["  ", "  > ", "  > > "] {
                let labeled = section
                    .replace("[Guide](https://example.com)", label)
                    .replace("\n  ", &format!("\n{prefix}"));
                assert_eq!(pages_of(&labeled).unwrap(), ["flowchart LR\nA --> B\n"]);
            }
        }
        for indicator in [
            "|",
            ">- # description",
            "|2-",
            ">+2",
            "&example |",
            "!!str |",
            "!<tag:yaml.org,2002:str> |",
            "!!str &example >-",
            "&example !!str |2",
        ] {
            for quote in ["", "> "] {
                let scalar = format!(
                    "---\ntitle: {indicator}\n  {quote}~~~mermaid\n  {quote}example\n  {quote}~~~\n---\n# Notes\n"
                );
                assert!(pages_of(&scalar).unwrap().is_empty(), "{scalar}");
            }
        }
    }

    /// Thirty-two pages are a gallery and a thirty-third refuses the
    /// document; blank fences do not count. A page at the fence limit is
    /// kept, one byte over refuses the document, wherever the page is. A
    /// file is refused as a file over its limit.
    #[test]
    fn a_gallery_keeps_its_page_and_byte_limits() {
        let many = |count: usize| {
            (0..count)
                .map(|n| fence(&format!("flowchart LR\n  A{n} --> B")))
                .collect::<String>()
        };
        let full = many(MAX_FENCES) + &fence(" ");
        assert_eq!(pages_of(&full).unwrap().len(), MAX_FENCES);
        assert_eq!(pages_of(&many(MAX_FENCES + 1)), Err(FailureCode::TooLarge));
        let file = many(MAX_FENCES + 1);
        let snapshot = source::Snapshot {
            bytes: Cow::Borrowed(file.as_bytes()),
            identity: Some(kettle_media::PathIdentity {
                dev: 1,
                ino: 2,
                size: file.len() as u64,
                mtime_seconds: 3,
                mtime_nanos: 4,
            }),
        };
        assert_eq!(
            pages(&file, &snapshot, &mermaid::control()),
            Err(FailureCode::FileTooLarge)
        );

        // "```mermaid\n" and "\n```\n" around a body of `len` bytes whose
        // page, with its final line break, is `len + 1` bytes.
        let body = |len: usize| format!("flowchart LR\n%%{}", "x".repeat(len - 15));
        let at_limit = fence(&body(MAX_FENCE_BYTES - 1));
        assert_eq!(pages_of(&at_limit).unwrap()[0].len(), MAX_FENCE_BYTES);
        let over = fence(&body(MAX_FENCE_BYTES));
        assert_eq!(pages_of(&over), Err(FailureCode::TooLarge));
        assert_eq!(
            pages_of(&(many(2) + &over + &many(1))),
            Err(FailureCode::TooLarge)
        );
        // White space alone is no page, however much of it; past the limit,
        // the text after it still counts toward it.
        let blank = fence(&" ".repeat(MAX_FENCE_BYTES * 2));
        assert_eq!(pages_of(&(many(1) + &blank)).unwrap().len(), 1);
        let late = fence(&format!("{}\nflowchart LR", " ".repeat(MAX_FENCE_BYTES)));
        assert_eq!(pages_of(&late), Err(FailureCode::TooLarge));
        // In a block quote each row is read on its own: the white space
        // still counts once the text comes.
        let quoted = format!(
            "> ```mermaid\n> {}\n> flowchart LR\n> ```\n",
            " ".repeat(MAX_FENCE_BYTES)
        );
        assert_eq!(pages_of(&quoted), Err(FailureCode::TooLarge));
    }

    /// The document limit is its own: a document at it parses, one byte
    /// over is refused before it is parsed.
    #[test]
    fn a_document_keeps_its_byte_limit() {
        let mut document = fence("flowchart LR\n  A --> B");
        document.push_str(&"x".repeat(MAX_MARKDOWN_BYTES - document.len()));
        assert_eq!(pages_of(&document).unwrap().len(), 1);
        document.push('x');
        assert_eq!(pages_of(&document), Err(FailureCode::TooLarge));
    }

    /// Hostile Markdown extracts no pages unless a Mermaid fence is present;
    /// an oversized fence is refused.
    #[test]
    fn hostile_markdown_at_the_limit_keeps_extraction_and_fence_limits() {
        for document in [
            ">".repeat(MAX_MARKDOWN_BYTES),
            "- ".repeat(MAX_MARKDOWN_BYTES / 2),
            "`".repeat(MAX_MARKDOWN_BYTES),
            "[".repeat(MAX_MARKDOWN_BYTES),
            "*a".repeat(MAX_MARKDOWN_BYTES / 2),
        ] {
            assert_eq!(
                pages(&document, &inline(&document), &OperationControl::new()),
                Ok(Vec::new()),
                "{:?}",
                &document[..12]
            );
        }
        let document = "```mermaid\n".repeat(MAX_MARKDOWN_BYTES / 11);
        assert_eq!(
            pages(&document, &inline(&document), &OperationControl::new()),
            Err(FailureCode::TooLarge)
        );
    }

    /// The deadline holds through extraction.
    #[test]
    fn extraction_keeps_the_deadline() {
        let document = fence("flowchart LR\n  A --> B");
        assert_eq!(
            pages(
                &document,
                &inline(&document),
                &OperationControl::new().with_deadline(Duration::ZERO)
            ),
            Err(FailureCode::RenderTimeout)
        );
    }

    /// A Markdown document with headings, prose, tables, code blocks, task
    /// lists, and inline Mermaid diagrams renders to paginated pixels beside
    /// the full exact source and document digest; multi-page documents render
    /// distinct pages from the same snapshot.
    #[test]
    fn a_markdown_document_renders_prose_tables_code_and_inline_mermaid() {
        let prose_doc = concat!(
            "# Release Notes\n\n",
            "Intro paragraph with **bold**, *italic*, ~~strike~~, `inline_code`, and [link](https://example.com).\n\n",
            "## Summary\n\n",
            "| Area | Status | Score |\n",
            "| :--- | :---: | ---: |\n",
            "| Parser | Ready | 99 |\n",
            "| Renderer | Verified | 100 |\n\n",
            "- [x] Headings & tables\n",
            "- [ ] Optional polish\n\n",
            "> Quoted architectural note.\n\n",
            "```rust\n// comment\nfn main() {}\n```\n\n",
            "---\n\n",
            "```mermaid\nflowchart LR\n  A --> B\n```\n",
        );
        let rendered = crate::render(&job(prose_doc, 0)).unwrap();
        rendered
            .validate_as(kettle_media::MediaKind::Markdown)
            .unwrap();
        assert_eq!(
            rendered.page,
            Some(kettle_media::PageOf { index: 0, count: 1 })
        );
        assert_eq!(rendered.exact_source.as_deref(), Some(prose_doc));
        assert_eq!(
            rendered.digest,
            content_digest(prose_doc.as_bytes(), None).unwrap()
        );
        assert!(rendered.source_text.iter().any(|l| l == "# Release Notes"));

        // A long document paginates across multiple distinct pages.
        let mut long_doc = String::from("# Multi-page Guide\n\n");
        for i in 0..30 {
            long_doc.push_str(&format!(
                "## Section {i}\n\nParagraph {i} with enough prose text to occupy a full line across the page width.\n\n"
            ));
        }
        let first = crate::render(&job(&long_doc, 0)).unwrap();
        let page0 = first.page.expect("paged markdown");
        assert!(page0.count >= 2, "expected multi-page document: {page0:?}");
        assert_eq!(page0.index, 0);
        let second = crate::render(&job(&long_doc, 1)).unwrap();
        assert_eq!(
            second.page,
            Some(kettle_media::PageOf {
                index: 1,
                count: page0.count
            })
        );
        assert_eq!(second.digest, first.digest);
        assert_ne!(
            (second.width, second.height, second.rgba),
            (first.width, first.height, first.rgba)
        );
    }

    /// Empty Markdown is unsupported, a page past the last is out of range, a
    /// Mermaid-only document with a broken diagram fails as Mermaid does, and
    /// non-UTF-8 bytes are unsupported.
    #[test]
    fn a_markdown_document_refuses_with_fixed_failures() {
        let document = fence("flowchart LR\n  A --> B");
        assert_eq!(
            crate::render(&job("   \n\t  ", 0)),
            Err(FailureCode::UnsupportedMedia)
        );
        assert_eq!(
            crate::render(&job(&document, 1)),
            Err(FailureCode::IndexOutOfRange)
        );
        assert_eq!(
            crate::render(&auto(&fence("flowchart TD\n A[unterminated"))),
            Err(FailureCode::RenderParse)
        );
        let mut binary = job(&document, 0);
        binary.source = Source::Bytes(vec![0xff, 0xfe, b'\n']);
        assert_eq!(crate::render(&binary), Err(FailureCode::UnsupportedMedia));
        let mut large = job(&document, 0);
        large.source = Source::Bytes(vec![b'x'; MAX_MARKDOWN_BYTES + 1]);
        assert_eq!(crate::render(&large), Err(FailureCode::TooLarge));
    }

    /// The page rendered and the source returned come from the one snapshot
    /// read, whatever the file holds by then.
    #[test]
    fn pages_and_pixels_come_from_one_snapshot() {
        use std::os::unix::fs::MetadataExt as _;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("notes.md");
        let before = fence("flowchart LR\n  A --> B");
        std::fs::write(&path, &before).unwrap();
        let metadata = std::fs::metadata(&path).unwrap();
        let mut job = auto("");
        job.source = Source::Path {
            path: kettle_media::NativePath::from_path(&path).unwrap(),
            authorization: kettle_media::Authorization::ExternalAttested(
                kettle_media::ExternalAttested {
                    dev: metadata.dev(),
                    ino: metadata.ino(),
                },
            ),
        };
        let snapshot = source::load(&job.source, MAX_MARKDOWN_BYTES).unwrap();
        std::fs::write(
            &path,
            fence("pie\n  \"a\" : 1") + &fence("pie\n  \"b\" : 2"),
        )
        .unwrap();
        let document = std::str::from_utf8(&snapshot.bytes).unwrap();
        let control = mermaid::control();
        let rendered = parse(document, &snapshot, &control)
            .unwrap()
            .render(&job, &snapshot, 0, control)
            .unwrap();
        assert_eq!((rendered.fence_index, rendered.fence_count), (Some(0), 1));
        assert_eq!(rendered.exact_source.as_deref(), Some(before.as_str()));
        assert_eq!(rendered.digest.path_identity, snapshot.identity);
        assert_eq!(
            rendered.digest,
            content_digest(before.as_bytes(), snapshot.identity).unwrap()
        );
    }

    #[test]
    fn prose_markdown_and_yaml_front_matter_mermaid_classify_cleanly() {
        use kettle_media::MediaKind::{Markdown, Mermaid};

        let prose = "# Release Notes\n\n- [x] **Native** picker\n- `kettle show`\n\n| Feature | Status |\n|---|---|\n| Markdown | Done |\n";
        let (kind, rendered) =
            crate::render_with_kind(&auto(prose), |_| {}).expect("prose markdown renders");
        assert_eq!(kind, Markdown);
        assert_eq!(
            rendered.page,
            Some(kettle_media::PageOf { index: 0, count: 1 })
        );
        assert_eq!(rendered.exact_source.as_deref(), Some(prose));

        for (fields, expected) in [
            ("title: Pipeline", Mermaid),
            ("title : Pipeline", Mermaid),
            ("'title': Pipeline", Mermaid),
            ("  title: Pipeline", Mermaid),
            ("{title: Pipeline}", Mermaid),
            ("# More notes", Markdown),
            ("- title: Pipeline", Markdown),
        ] {
            let text =
                format!("---\n# Chart\n# Pipeline\n{fields}\n---\nflowchart LR\n  A --> B\n");
            let (kind, _) = crate::render_with_kind(&auto(&text), |_| {}).unwrap();
            assert_eq!(kind, expected, "{fields}");
        }
    }

    #[test]
    fn auto_distinguishes_standalone_mermaid_from_markdown() {
        use kettle_media::MediaKind::{Markdown, Mermaid};

        let state = "stateDiagram-v2\nstate Active {\n  A --> B\n  --\n  C --> D\n}\n";
        let mixed = format!("{state}\n{}", fence("flowchart LR\n A --> B"));
        for (source, expected) in [
            (state, Mermaid),
            ("flowchart TD; A[\"Build\n---\nDeploy\"] --> B", Mermaid),
            (
                "---\ntitle: Steps\n---\n%% Notes\nflowchart TD\nA[\"Steps\n- [x] Build\n- [ ] Deploy\"] --> B",
                Mermaid,
            ),
            ("graph\n-----\n\n- [x] Discuss this term.", Markdown),
            ("timeline\n-----\n\n- [x] Discuss this term.", Markdown),
            ("flowchart TD\n A[unfinished\n\n# Heading\n\nBody", Markdown),
            (
                "\u{feff}---\n# Title\n# Notes\n---\nflowchart LR\n A --> B",
                Markdown,
            ),
            (&mixed, Markdown),
        ] {
            let mut reported = Vec::new();
            let (kind, _) = crate::render_with_kind(&auto(source), |k| reported.push(k)).unwrap();
            assert_eq!(kind, expected, "{source}");
            assert_eq!(reported, [expected]);
        }
    }

    #[test]
    fn auto_accepts_setext_headings_and_dot_examples_before_diagrams() {
        for text in [
            "Release notes\n=============\n\nChanges here.\n",
            "Release notes\n=============\nChanges here.\n",
            "# Comparison\n\n    digraph G { a -> b }\n\n```mermaid\nflowchart LR\n A --> B\n```",
        ] {
            let (kind, rendered) = crate::render_with_kind(&auto(text), |_| {}).unwrap();
            assert_eq!(kind, kettle_media::MediaKind::Markdown);
            assert!(rendered.page.is_some());
        }
    }

    #[test]
    fn ordered_list_numbers_stay_with_the_first_block() {
        for first in ["## Install", "```sh\n   install\n   ```"] {
            let render = |n, tail: &str| {
                let mut request = job(&format!("{n}. {first}{tail}"), 0);
                request.target.width = 760;
                request.target.height = 600;
                crate::render(&request).unwrap().rgba
            };
            for tail in ["", "\n\n   Download."] {
                let a = render(3, tail);
                let b = render(7, tail);
                assert!(a[..760 * 60 * 4] != b[..760 * 60 * 4], "{first}{tail}");
                assert!(a[760 * 60 * 4..] == b[760 * 60 * 4..], "{first}{tail}");
            }
        }
    }

    #[test]
    fn list_numbers_follow_full_width_blocks_across_page_breaks() {
        for block in [
            "~~~mermaid\n   graph TD\n   A --> B\n   ~~~",
            "~~~sh\n   echo hello\n   ~~~",
            "| A |\n   |---|\n   | B |",
            "---",
        ] {
            let render = |n, index| {
                let doc = format!("{}{n}. {block}\n", "Text\n\n".repeat(25));
                crate::render(&job(&doc, index)).unwrap().rgba
            };
            assert!(render(3, 0) == render(7, 0), "{block}");
            assert!(render(3, 1) != render(7, 1), "{block}");
        }
    }

    #[test]
    fn nested_emphasis_keeps_the_outer_style_until_its_end() {
        for (nested, flat) in [
            ("**outer __inner__ tail**", "**outer inner tail**"),
            ("*outer _inner_ tail*", "*outer inner tail*"),
        ] {
            let rendered = |s| crate::render(&job(s, 0)).unwrap().rgba;
            assert!(rendered(nested) == rendered(flat));
        }
    }

    #[test]
    fn a_list_of_diagrams_stays_a_gallery() {
        let doc = concat!(
            "- ## Example\n\n  ~~~mermaid\n  graph TD\n  A --> B\n  ~~~\n\n",
            "- ~~~mermaid\n  graph TD\n  B --> C\n  ~~~\n"
        );
        let rendered = crate::render(&auto(doc)).unwrap();
        assert_eq!((rendered.fence_count, rendered.fence_index), (2, Some(0)));
    }

    #[test]
    fn explicit_diagram_indices_ignore_prose_and_page_breaks() {
        let doc =
            "Intro\n\n".to_owned() + &fence("graph TD\nA --> B") + &fence("graph TD\nB --> C");
        let mut request = auto(&doc);
        let page = crate::render(&request).unwrap();
        assert_eq!(page.page.unwrap().count, 1);
        for index in [0, 1] {
            request.kind = JobKind::MarkdownDiagrams { index };
            let diagram = crate::render(&request).unwrap();
            assert_eq!((diagram.fence_count, diagram.fence_index), (2, Some(index)));
            assert_eq!(diagram.digest, page.digest);
        }
        request.source = Source::Bytes(b"# Notes\n\nNo diagrams.".to_vec());
        assert_eq!(crate::render(&request), Err(FailureCode::UnsupportedMedia));
    }

    #[test]
    fn a_later_invalid_diagram_does_not_hide_the_document_or_gallery() {
        let doc = "Intro\n\n".to_owned()
            + &fence("flowchart LR\n  A --> B")
            + &fence(&"ordinary prose\n".repeat(16));
        let page = crate::render(&job(&doc, 0)).unwrap();
        assert_eq!(page.page, Some(kettle_media::PageOf { index: 0, count: 1 }));
        assert_eq!(page.exact_source.as_deref(), Some(doc.as_str()));
        let doc = doc + &"word\n\n".repeat(1000);
        let gallery = crate::render(&auto(&doc)).unwrap();
        assert_eq!((gallery.fence_count, gallery.fence_index), (2, Some(0)));
    }

    #[test]
    fn strikethrough_survives_inline_code() {
        let plain = crate::render(&job("# Options\n\n`--old`", 0)).unwrap();
        let struck = crate::render(&job("# Options\n\n~~`--old`~~", 0)).unwrap();
        assert!(plain.rgba != struck.rgba);
    }

    #[test]
    fn markdown_contrast_follows_the_painted_surface() {
        let mut header = job("| Status |\n| --- |", 0);
        header.theme.is_dark = false;
        header.theme.background = [225, 226, 231, 255];
        header.theme.foreground = [55, 96, 191, 255];
        header.theme.accent = [46, 125, 233, 255];
        let mut code = job("`Status`", 0);
        code.theme.background = [255, 140, 217, 255];
        code.theme.foreground = [11, 11, 11, 255];
        code.theme.accent = [20, 95, 205, 255];
        let mut gray = job("Status", 0);
        gray.theme.is_dark = false;
        gray.theme.background = [133, 133, 133, 255];
        gray.theme.foreground = [0, 0, 0, 255];
        gray.theme.accent = gray.theme.background;
        let mut link = job("[Status](https://example.org)", 0);
        link.theme.background = [135, 135, 135, 255];
        link.theme.foreground = [0, 0, 0, 255];
        link.theme.accent = [255; 4];
        for (mut job, surface, floor) in [
            (header, [199, 211, 231, 255], 7.0),
            (gray, [133, 133, 133, 255], 4.5),
            (link, [135, 135, 135, 255], 4.5),
            (code, [225, 124, 192, 255], 7.0),
        ] {
            job.target.width = 1520;
            job.target.height = 400;
            let page = crate::render(&job).unwrap();
            let pixels = page.rgba.as_chunks::<4>().0;
            assert!(pixels.contains(&surface));
            assert!(
                pixels
                    .iter()
                    .any(|&p| mermaid::contrast(p, surface) >= floor),
                "{surface:?}"
            );
        }
    }

    #[test]
    fn markdown_ink_stays_visible_with_a_dim_palette() {
        for shade in [24, 236] {
            let bg = [shade, shade, shade, 255];
            for text in [
                "# Heading",
                "> **Quote**",
                "- [x] done",
                "```rust\nfn main() {}\n```",
            ] {
                let mut job = job(text, 0);
                job.target.width = 1520;
                job.target.height = 620;
                job.theme.is_dark = shade < 128;
                job.theme.background = bg;
                job.theme.foreground = bg;
                job.theme.accent = bg;
                job.theme.palette[2] = bg;
                let image = crate::render(&job).unwrap();
                assert!(
                    image
                        .rgba
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .any(|&p| mermaid::contrast(p, bg) >= 4.5),
                    "{shade}: {text}"
                );
            }
        }
    }

    #[test]
    fn long_blocks_keep_their_last_line_on_a_bounded_page() {
        for (prefix, end) in [
            (format!("```sh\n{}", "echo next\n".repeat(170)), "\n```"),
            (
                format!("3. ~~~sh\n{}", "   echo next\n".repeat(90)),
                "\n   ~~~",
            ),
            (
                format!("3. | N |\n   |---|\n   | `{}", "A".repeat(4000)),
                "` |",
            ),
            (format!("| N |\n|---|\n{}| ", "| next |\n".repeat(90)), " |"),
            (format!("| N |\n|---|\n| `{}", "A".repeat(4000)), "` |"),
            ("- next\n".repeat(90) + "- ", ""),
            ("> next  \n".repeat(90) + "> ", ""),
            (format!("`{}", "W".repeat(5000)), "`"),
        ] {
            let render = |suffix: &str, index| {
                let doc = format!("{prefix}{suffix}{end}");
                crate::render(&job(&doc, index)).unwrap()
            };
            let first = render("i", 0);
            let count = first.page.unwrap().count;
            assert!(count > 1 && first.layout.source_height <= 960.0);
            let last = render("i", (count - 1) as u8);
            assert!(last.layout.source_height <= 960.0);
            assert_ne!(last.rgba, render("W", (count - 1) as u8).rgba);
        }
    }

    #[test]
    fn markdown_refuses_overflow_instead_of_returning_a_partial_document() {
        for document in [
            "# title\n\n".repeat(1201),
            "word\n\n".repeat(1000),
            format!("| N |\n|---|\n{}", "| next |\n".repeat(201)),
            format!("{}\n{}\n", "| N ".repeat(13), "|---".repeat(13)),
        ] {
            assert_eq!(
                crate::render(&job(&document, 0)).unwrap_err(),
                FailureCode::TooLarge
            );
        }
    }
}
