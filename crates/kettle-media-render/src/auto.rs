//! Auto jobs: one held file, classified by its bytes rather than its name,
//! then rendered as what it is. Its first bytes are read through the held
//! descriptor; a PDF's signature there (and no image) is a PDF, read whole
//! under its own cap and drawn only in a confined worker, its first page
//! shown; a HEIF or AVIF brand there (and no image) is a still, drawn by the
//! platform's own decoder only in a confined worker and reported as a raster
//! in its reply; a video container there (and no image) is a video, whose
//! poster, the middle frame fitted to the job's box, the worker's decoder
//! takes from the held file with the video's metadata. Anything else is one
//! snapshot read through the same descriptor, within the largest input cap of
//! the kinds it can be, and the actual kind's own cap applies before anything
//! decodes it. A raster is a supported format recognized by its signature
//! (a BMP also by its header size, since text can start `BM`); SVG is UTF-8
//! markup whose root is svg. Markdown needs document structure or a Mermaid
//! fence. Remaining text goes to Mermaid unless it is other markup or DOT.

use std::time::Instant;

use kettle_media::video::{MAX_VIDEO_PREFIX_BYTES, sniff_video_container, still_image};
use kettle_media::{
    FailureCode, Job, JobKind, MAX_MARKDOWN_BYTES, MAX_PDF_BYTES, MediaKind, Rendered,
};

use crate::{Means, markdown, mermaid, pdf, raster, source, still, stills, svg};

pub(crate) fn render(
    job: &Job,
    on_kind: &mut impl FnMut(MediaKind),
    means: Means<'_>,
) -> Result<(MediaKind, Rendered), FailureCode> {
    let held = source::hold(&job.source, MAX_VIDEO_PREFIX_BYTES)?;
    let image = raster::recognized(held.prefix()).is_some();
    let is_pdf = !image && pdf::is_pdf(held.prefix());
    // A PDF whose header begins at byte 0 (or whose size exceeds the non-PDF
    // Auto cap) is read whole under its own cap in a confined worker; a `%PDF-`
    // substring past byte 0 may appear inside UTF-8 SVG, Markdown, or Mermaid.
    if is_pdf && (held.prefix().starts_with(b"%PDF-") || held.size() > job.kind.input_cap() as u64)
    {
        return render_auto_pdf(job, &held, on_kind, means);
    }
    // A HEIF or AVIF still is drawn by this platform's own decoder, only in
    // a confined worker. Its kind is in the reply alone: reported as a raster
    // first, it would cut the decoder's time to a raster's 2 s, where its own
    // deadline sits inside an Auto job's 3 s, as a video poster's does.
    if !image && let Some(kind) = still_image(held.prefix(), held.size()) {
        return still::render(job, &held, kind, means)
            .map(|rendered| (MediaKind::Raster, rendered));
    }
    let decoder = means.decoder;
    if !image && let Some(container) = sniff_video_container(held.prefix(), held.size()) {
        let deadline = Instant::now() + stills::DEADLINE;
        let rendered = stills::render_video(
            &held,
            container,
            decoder,
            &|info| stills::poster(info, job.target),
            on_kind,
            deadline,
        )?;
        return stills::place_poster(rendered, job.target)
            .map(|rendered| (MediaKind::Video, rendered));
    }
    let snapshot = held.snapshot(job.kind.input_cap())?;
    let mut reported_kind = false;
    let result = render_loaded(job, &snapshot, &mut |kind| {
        reported_kind = true;
        on_kind(kind);
    });
    if result.is_err() && is_pdf && !reported_kind {
        return render_pdf_snapshot(job, snapshot, on_kind, means);
    }
    result
}

fn render_auto_pdf(
    job: &Job,
    held: &source::Held<'_>,
    on_kind: &mut impl FnMut(MediaKind),
    means: Means<'_>,
) -> Result<(MediaKind, Rendered), FailureCode> {
    on_kind(MediaKind::Pdf);
    if !means.confined {
        return Err(FailureCode::SandboxUnavailable);
    }
    let snapshot = held.snapshot(MAX_PDF_BYTES)?;
    pdf::render_loaded(job, snapshot, 0).map(|rendered| (MediaKind::Pdf, rendered))
}

fn render_pdf_snapshot(
    job: &Job,
    snapshot: source::Snapshot<'_>,
    on_kind: &mut impl FnMut(MediaKind),
    means: Means<'_>,
) -> Result<(MediaKind, Rendered), FailureCode> {
    on_kind(MediaKind::Pdf);
    if !means.confined {
        return Err(FailureCode::SandboxUnavailable);
    }
    snapshot.within(MAX_PDF_BYTES)?;
    pdf::render_loaded(job, snapshot, 0).map(|rendered| (MediaKind::Pdf, rendered))
}

fn render_loaded(
    job: &Job,
    snapshot: &source::Snapshot<'_>,
    on_kind: &mut impl FnMut(MediaKind),
) -> Result<(MediaKind, Rendered), FailureCode> {
    if raster::recognized(&snapshot.bytes).is_some() {
        snapshot.within(JobKind::Raster.input_cap())?;
        on_kind(MediaKind::Raster);
        return raster::render_loaded(job, snapshot).map(|rendered| (MediaKind::Raster, rendered));
    }
    let text = std::str::from_utf8(&snapshot.bytes).map_err(|_| FailureCode::UnsupportedMedia)?;
    if svg::is_svg(text) {
        return svg::render_auto(job, snapshot, || on_kind(MediaKind::Svg))
            .map(|rendered| (MediaKind::Svg, rendered));
    }
    // A Markdown file can open with markup. Larger markup is unsupported.
    let markup = svg::is_markup(text);
    // DOT comments can resemble headings and its graph keyword can look like Mermaid.
    let dot = is_dot(text);
    if (dot || markup) && snapshot.within(MAX_MARKDOWN_BYTES).is_err() {
        return Err(FailureCode::UnsupportedMedia);
    }
    // A diagram's own deadline starts here, before Markdown is parsed or
    // fonts load, and holds through both.
    let control = mermaid::control();
    let document = markdown::parse(text, snapshot, &control)?;
    let markdown = document.is_markdown(dot);
    // Diagram labels and state dividers can look like Markdown. Announce
    // Mermaid only after it renders, sharing the original snapshot and deadline.
    if !markup && !dot && (!markdown || document.could_be_mermaid(text)?) {
        snapshot.within(JobKind::Mermaid.input_cap())?;
        match mermaid::render_loaded(job, snapshot, control.clone()) {
            Ok(rendered) => {
                on_kind(MediaKind::Mermaid);
                return Ok((MediaKind::Mermaid, rendered));
            }
            Err(FailureCode::RenderParse | FailureCode::UnsupportedMedia) if markdown => {}
            Err(error) => return Err(error),
        }
    }
    if !markdown {
        return Err(FailureCode::UnsupportedMedia);
    }
    on_kind(MediaKind::Markdown);
    document
        .render(job, snapshot, 0, control)
        .map(|rendered| (MediaKind::Markdown, rendered))
}

/// Whether `text` starts as a Graphviz DOT graph: after a byte-order mark,
/// white space and DOT's comments (`//`, `/* */`, and `#` lines), an optional
/// `strict`, then `graph` or `digraph`, an optional name, and `{`. Keywords
/// are case-insensitive, as DOT's are. Mermaid's `graph TD` header never has
/// a `{` straight after its direction, so it is not one; nor is a bare
/// `graph` whose next line starts with a node, as `A{Is it?}` does, which is
/// Mermaid's header with no direction (DOT files conventionally name their
/// graph on the keyword's line, though DOT allows it on the next). Only the
/// first few tokens are read.
fn is_dot(text: &str) -> bool {
    let mut rest = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut keyword = dot_word(&mut rest);
    let strict = keyword.eq_ignore_ascii_case("strict");
    if strict {
        keyword = dot_word(&mut rest);
    }
    if !(keyword.eq_ignore_ascii_case("graph") || keyword.eq_ignore_ascii_case("digraph")) {
        return false;
    }
    let after_keyword = rest;
    skip_dot_space(&mut rest);
    let next_line = after_keyword[..after_keyword.len() - rest.len()].contains('\n');
    if !rest.starts_with('{')
        && (next_line && !strict && keyword.eq_ignore_ascii_case("graph")
            || !skip_dot_id(&mut rest))
    {
        return false;
    }
    skip_dot_space(&mut rest);
    rest.starts_with('{')
}

/// The identifier-like word after any space and comments, consumed; empty
/// if none starts there.
fn dot_word<'a>(rest: &mut &'a str) -> &'a str {
    skip_dot_space(rest);
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    let (word, after) = rest.split_at(end);
    *rest = after;
    word
}

/// Skip white space and DOT comments.
fn skip_dot_space(rest: &mut &str) {
    loop {
        let trimmed = rest.trim_start();
        *rest = if let Some(line) = trimmed
            .strip_prefix("//")
            .or_else(|| trimmed.strip_prefix('#'))
        {
            line.find('\n').map_or("", |end| &line[end..])
        } else if let Some(block) = trimmed.strip_prefix("/*") {
            block.find("*/").map_or("", |end| &block[end + 2..])
        } else {
            trimmed
        };
        // Nothing stripped: what is left starts with a token.
        if rest.len() == trimmed.len() {
            return;
        }
    }
}

/// Skip one DOT identifier: a name, a numeral, a quoted string, or an HTML
/// string in balanced angle brackets. False if none starts here.
fn skip_dot_id(rest: &mut &str) -> bool {
    let mut chars = rest.char_indices();
    let end = match chars.next() {
        Some((_, '"')) => {
            let mut escaped = false;
            chars
                .find(|&(_, c)| {
                    let closes = c == '"' && !escaped;
                    escaped = c == '\\' && !escaped;
                    closes
                })
                .map(|(at, _)| at + 1)
        }
        Some((_, '<')) => {
            let mut depth = 1_usize;
            chars
                .find(|&(_, c)| {
                    match c {
                        '<' => depth += 1,
                        '>' => depth -= 1,
                        _ => {}
                    }
                    depth == 0
                })
                .map(|(at, _)| at + 1)
        }
        Some((_, c)) if c.is_alphanumeric() || matches!(c, '_' | '-' | '.') => Some(
            rest.find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '-' | '.')))
                .unwrap_or(rest.len()),
        ),
        _ => None,
    };
    end.inspect(|&end| *rest = &rest[end..]).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgba, RgbaImage};
    use kettle_media::{
        Authorization, Canvas, ExternalAttested, NativePath, Source, Target, Theme, content_digest,
    };
    use std::os::unix::fs::MetadataExt as _;
    use std::path::Path;

    fn job(path: &Path) -> Job {
        let metadata = std::fs::metadata(path).unwrap();
        Job {
            kind: JobKind::Auto,
            source: Source::Path {
                path: NativePath::from_path(path).unwrap(),
                authorization: Authorization::ExternalAttested(ExternalAttested {
                    dev: metadata.dev(),
                    ino: metadata.ino(),
                }),
            },
            target: Target {
                width: 2,
                height: 1,
                scale: 1.0,
                crop: None,
            },
            theme: Theme {
                background: [0; 4],
                foreground: [255; 4],
                palette: [[0; 4]; 16],
                accent: [0; 4],
                is_dark: true,
            },
            canvas: Canvas::White,
            fallback_fonts: vec![],
        }
    }

    fn png(path: &Path) {
        RgbaImage::from_pixel(2, 1, Rgba([10, 200, 30, 255]))
            .save_with_format(path, ImageFormat::Png)
            .unwrap();
    }

    const SVG: &str = concat!(
        "\u{feff}<?xml version=\"1.0\"?>\n<!-- generated diagram -->\n",
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"2\" height=\"1\">",
        "<rect width=\"2\" height=\"1\" fill=\"rgb(10,200,30)\"/></svg>"
    );

    /// A confined worker's means, without a video decoder.
    const CONFINED: crate::Means<'static> = crate::Means {
        decoder: None,
        confined: true,
    };

    /// Every kind this reports, in order, beside the result.
    fn classify(job: &Job) -> (Vec<MediaKind>, Result<(MediaKind, Rendered), FailureCode>) {
        let mut kinds = Vec::new();
        let result = render(job, &mut |kind| kinds.push(kind), CONFINED);
        (kinds, result)
    }

    #[test]
    fn raster_content_is_raster_whatever_the_file_is_called() {
        let directory = tempfile::tempdir().unwrap();
        for name in ["diagram.bin", "diagram.svg", "diagram"] {
            let path = directory.path().join(name);
            png(&path);
            let (kinds, result) = classify(&job(&path));
            let (kind, output) = result.unwrap();
            assert_eq!((kind, kinds), (MediaKind::Raster, vec![MediaKind::Raster]));
            assert_eq!((output.width, output.height), (2, 1));
            assert_eq!(output.rgba, [10, 200, 30, 255].repeat(2));
            assert!(output.digest.path_identity.is_some());
        }
    }

    /// A TIFF is a raster by its content, as every format Kettle draws is.
    #[test]
    fn a_tiff_is_a_raster_by_its_content() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("scan.bin");
        RgbaImage::from_pixel(2, 1, Rgba([10, 200, 30, 255]))
            .save_with_format(&path, ImageFormat::Tiff)
            .unwrap();
        let (kinds, result) = classify(&job(&path));
        let (kind, output) = result.unwrap();
        assert_eq!((kind, kinds), (MediaKind::Raster, vec![MediaKind::Raster]));
        assert_eq!(output.rgba, [10, 200, 30, 255].repeat(2));
    }

    #[test]
    fn declared_svg_is_svg_whatever_the_file_is_called() {
        let directory = tempfile::tempdir().unwrap();
        for name in ["diagram.bin", "diagram.png"] {
            let path = directory.path().join(name);
            std::fs::write(&path, SVG).unwrap();
            let (kinds, result) = classify(&job(&path));
            let (kind, output) = result.unwrap();
            assert_eq!((kind, kinds), (MediaKind::Svg, vec![MediaKind::Svg]));
            assert_eq!((output.width, output.height), (2, 1));
            assert_eq!(output.rgba, [10, 200, 30, 255].repeat(2));
            assert!(!output.source_text.is_empty());
        }
    }

    #[test]
    fn classification_and_rendering_use_one_loaded_file_version() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("diagram.bin");
        png(&path);
        let job = job(&path);
        let snapshot = source::load(&job.source, job.kind.input_cap()).unwrap();
        std::fs::write(&path, SVG).unwrap();
        let (kind, output) = render_loaded(&job, &snapshot, &mut |_| {}).unwrap();
        assert_eq!(kind, MediaKind::Raster);
        assert_eq!(output.rgba, [10, 200, 30, 255].repeat(2));
        assert_eq!(output.digest.path_identity, snapshot.identity);
        assert_eq!(
            output.digest,
            content_digest(&snapshot.bytes, snapshot.identity).unwrap()
        );
    }

    #[test]
    fn other_content_is_unsupported_and_reports_no_kind() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("diagram.svg");
        for bytes in [
            b"ordinary prose".as_slice(),
            b"<html><body>ordinary page</body></html>".as_slice(),
            b"\xff\xfe not text and not an image".as_slice(),
            b"".as_slice(),
        ] {
            std::fs::write(&path, bytes).unwrap();
            let (kinds, result) = classify(&job(&path));
            assert_eq!(result, Err(FailureCode::UnsupportedMedia), "{bytes:?}");
            assert!(kinds.is_empty());
        }
    }

    /// Text that is a Mermaid diagram is Mermaid whatever the file is
    /// called, heard once it has rendered; one that only starts like a
    /// diagram is a parse failure, never another kind.
    #[test]
    fn mermaid_text_is_mermaid_whatever_the_file_is_called() {
        let directory = tempfile::tempdir().unwrap();
        for name in ["diagram.bin", "diagram.svg", "notes.txt"] {
            let path = directory.path().join(name);
            std::fs::write(&path, b"flowchart TD\nA --> B").unwrap();
            let (kinds, result) = classify(&job(&path));
            let (kind, rendered) = result.unwrap();
            assert_eq!(
                (kind, kinds),
                (MediaKind::Mermaid, vec![MediaKind::Mermaid])
            );
            assert_eq!(rendered.source_text, ["flowchart TD", "A --> B"]);
            assert!(
                rendered
                    .rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|pixel| pixel[3] != 0)
            );
        }
        let path = directory.path().join("broken.mmd");
        std::fs::write(&path, b"flowchart TD\n A[unterminated").unwrap();
        let (kinds, result) = classify(&job(&path));
        assert_eq!(result.map(|(kind, _)| kind), Err(FailureCode::RenderParse));
        assert!(kinds.is_empty());
    }

    /// Markup whose root is not `svg` is unsupported however large it is
    /// and however hard it would be to parse; SVG behind a document type
    /// declaration is SVG, refused as an explicit SVG job is.
    #[test]
    fn the_root_decides_before_the_svg_cap_and_parser() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("page.svg");
        let mut large = String::from("<html>");
        large.push_str(&" ".repeat(JobKind::Svg.input_cap()));
        large.push_str("</html>");
        let attributes: String = (0..257).map(|n| format!(" a{n}=''")).collect();
        for text in [
            large,
            format!("<html{attributes}/>"),
            "<?xml version='1.0'?><!-- <svg/> --><html/>".into(),
        ] {
            std::fs::write(&path, &text).unwrap();
            let (kinds, result) = classify(&job(&path));
            assert_eq!(result, Err(FailureCode::UnsupportedMedia));
            assert!(kinds.is_empty());
        }
        let declared = format!(
            "<!DOCTYPE svg PUBLIC '-//W3C//DTD SVG 1.1//EN' 'svg11.dtd'>{}",
            SVG.trim_start_matches('\u{feff}')
                .trim_start_matches("<?xml version=\"1.0\"?>\n")
        );
        std::fs::write(&path, &declared).unwrap();
        let (kinds, result) = classify(&job(&path));
        assert_eq!(
            (kinds, result),
            (vec![MediaKind::Svg], Err(FailureCode::RenderParse))
        );
        let mut explicit = job(&path);
        explicit.kind = JobKind::Svg;
        assert_eq!(crate::render(&explicit), Err(FailureCode::RenderParse));
    }

    /// The snapshot is read under the raster cap, the largest; SVG content
    /// over its own, smaller cap is refused before it is parsed, as an
    /// explicit SVG job's would be.
    #[test]
    fn svg_content_keeps_its_own_input_cap() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("diagram.svg");
        let mut svg = String::from(SVG);
        svg.push_str(&" ".repeat(JobKind::Svg.input_cap() + 1 - svg.len()));
        assert!(svg.len() < JobKind::Auto.input_cap());
        std::fs::write(&path, &svg).unwrap();
        let mut file_job = job(&path);
        let (kinds, result) = classify(&file_job);
        assert_eq!(result, Err(FailureCode::FileTooLarge));
        assert!(kinds.is_empty());
        file_job.kind = JobKind::Svg;
        assert_eq!(crate::render(&file_job), Err(FailureCode::FileTooLarge));

        let mut inline = job(&path);
        inline.source = Source::Bytes(svg.clone().into_bytes());
        let (kinds, result) = classify(&inline);
        assert_eq!(result, Err(FailureCode::TooLarge));
        assert!(kinds.is_empty());
        svg.pop();
        inline.source = Source::Bytes(svg.into_bytes());
        assert_eq!(classify(&inline).1.unwrap().0, MediaKind::Svg);
    }

    /// Text that starts with a short image signature (a BMP's `BM`, a
    /// PNM's `P1` to `P7`, QOI's or DDS's four bytes) is still text: a
    /// Markdown gallery renders as one, never refused as a broken image.
    #[test]
    fn text_that_starts_like_an_image_signature_is_still_text() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("notes.md");
        for first in [
            "BMI results",
            "P1 tasks",
            "P6 notes",
            "qoif plan",
            "DDS review",
        ] {
            let text = format!("{first}\n\n```mermaid\nflowchart TD\n  A --> B\n```\n");
            std::fs::write(&path, text).unwrap();
            let (kinds, result) = classify(&job(&path));
            assert_eq!(
                (result.map(|(kind, _)| kind), kinds),
                (Ok(MediaKind::Markdown), vec![MediaKind::Markdown]),
                "{first}"
            );
        }
    }

    /// A file in an image format Kettle does not draw is unsupported, and
    /// is never reported as a raster on its way to the refusal.
    #[test]
    fn an_unsupported_image_format_reports_no_kind() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("picture.qoi");
        std::fs::write(
            &path,
            b"qoif\0\0\0\x02\0\0\0\x01\x04\0\xfe\xff\0\0\0\0\0\0\0\x01",
        )
        .unwrap();
        let (kinds, result) = classify(&job(&path));
        assert_eq!(
            result.map(|(kind, _)| kind),
            Err(FailureCode::UnsupportedMedia)
        );
        assert!(kinds.is_empty(), "{kinds:?}");
    }

    /// A Graphviz DOT graph is a format Kettle does not draw, not a broken
    /// Mermaid flowchart, although both can start with `graph`; Mermaid's
    /// own `graph` header still renders.
    #[test]
    fn a_dot_graph_is_unsupported_not_a_broken_diagram() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("deps.dot");
        for dot in [
            "graph G { a -- b }",
            "# generated\n# dependencies\ndigraph G { a -> b }",
            "digraph {\n  a -> b;\n}\n",
            "/* generated */\nstrict digraph \"deps\" {\n  a -> b\n}\n",
        ] {
            std::fs::write(&path, dot).unwrap();
            let (kinds, result) = classify(&job(&path));
            assert_eq!(
                result.map(|(kind, _)| kind),
                Err(FailureCode::UnsupportedMedia),
                "{dot}"
            );
            assert!(kinds.is_empty(), "{dot}");
        }
        for mermaid in ["graph TD; A-->B", "graph\n  A{Is it?} -->|Yes| B"] {
            std::fs::write(&path, mermaid).unwrap();
            let (kinds, result) = classify(&job(&path));
            assert_eq!(
                (result.map(|(kind, _)| kind), kinds),
                (Ok(MediaKind::Mermaid), vec![MediaKind::Mermaid]),
                "{mermaid}"
            );
        }
    }

    #[test]
    fn dot_headers_are_told_from_mermaid_ones() {
        for dot in [
            "digraph G {a->b}",
            "graph{a--b}",
            "\u{feff}strict digraph \"x \\\" y\" {",
            "/* c */\n// d\n# 1 \"gen.dot\"\nDiGraph G\n{",
            "STRICT GRAPH -1.5 {",
            "graph <<b>x<i>y</i></b>> {",
            "digraph \u{e9}t\u{e9} {",
            "graph\n{ a -- b }",
            "digraph\nG {",
            "strict graph\nG {",
        ] {
            assert!(is_dot(dot), "{dot:?}");
        }
        for other in [
            "graph TD\nA-->B",
            "graph TD; A{x}-->B",
            "graph LR",
            "graph",
            "flowchart TD\nA{x}",
            "graphs {",
            "digraph G",
            "strict graph",
            "strict {",
            "%%{init: {}}%%\ngraph TD",
            "---\ntitle: x\n---\ngraph TD",
            "/* unterminated digraph {",
            "graph \"unterminated {",
            "graph\n  A{Is it?} -->|Yes| B",
            "graph\nstart{{Begin}} --> x",
            "",
        ] {
            assert!(!is_dot(other), "{other:?}");
        }
    }

    /// A raster is read under its own cap, not the smaller SVG one.
    #[test]
    fn a_raster_over_the_svg_cap_still_renders() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("photo.bin");
        RgbaImage::from_pixel(1024, 768, Rgba([10, 200, 30, 255]))
            .save_with_format(&path, ImageFormat::Bmp)
            .unwrap();
        assert!(std::fs::metadata(&path).unwrap().len() > JobKind::Svg.input_cap() as u64);
        let (kinds, result) = classify(&job(&path));
        let (kind, output) = result.unwrap();
        assert_eq!((kind, kinds), (MediaKind::Raster, vec![MediaKind::Raster]));
        assert_eq!(output.rgba, [10, 200, 30, 255]);
    }

    #[test]
    fn auto_reads_no_more_than_the_largest_kind_allows() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("diagram.bin");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(JobKind::Auto.input_cap() as u64 + 1).unwrap();
        let (kinds, result) = classify(&job(&path));
        assert_eq!(result, Err(FailureCode::FileTooLarge));
        assert!(kinds.is_empty());
    }

    /// A heading and diagrams keep the gallery, regardless of the file name.
    #[test]
    fn markdown_with_a_mermaid_fence_is_a_gallery_whatever_the_file_is_called() {
        let directory = tempfile::tempdir().unwrap();
        let document = "# Plan\n\n```mermaid\nflowchart LR\n  A --> B\n```\n\n\
            ```mermaid\npie\n  \"a\" : 1\n```\n";
        for name in ["notes.md", "notes.mmd", "notes.bin", "notes.svg", "notes"] {
            let path = directory.path().join(name);
            std::fs::write(&path, document).unwrap();
            let (kinds, result) = classify(&job(&path));
            let (kind, rendered) = result.unwrap();
            assert_eq!(
                (kind, kinds),
                (MediaKind::Markdown, vec![MediaKind::Markdown]),
                "{name}"
            );
            rendered.validate_as(MediaKind::Markdown).unwrap();
            assert_eq!((rendered.fence_count, rendered.fence_index), (2, Some(0)));
            assert_eq!(rendered.exact_source.as_deref(), Some(document));
            assert_eq!(rendered.source_text, ["flowchart LR", "  A --> B"]);
            assert!(rendered.digest.path_identity.is_some());
        }
        // Prose + fenced code Markdown without Mermaid also renders as Markdown.
        let path = directory.path().join("code.md");
        let code_doc = "# Code\n\n```rust\nfn main() {}\n```\n";
        std::fs::write(&path, code_doc).unwrap();
        let (kinds, result) = classify(&job(&path));
        let (kind, rendered) = result.unwrap();
        assert_eq!(
            (kind, kinds),
            (MediaKind::Markdown, vec![MediaKind::Markdown])
        );
        assert_eq!(rendered.exact_source.as_deref(), Some(code_doc));
        assert!(rendered.page.is_some_and(|p| p.index == 0 && p.count >= 1));
    }

    /// A gallery has the Markdown limit, not a diagram's: prose past a
    /// diagram's limit around a small diagram is a gallery, text past it
    /// with no fence is refused as too large for a diagram, and a document
    /// past the Markdown limit is refused before it is parsed.
    #[test]
    fn a_gallery_keeps_the_markdown_limit() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("long.md");
        let fence = "```mermaid\nflowchart LR\n  A --> B\n```\n";
        let prose = "words ".repeat(JobKind::Mermaid.input_cap() / 6 + 1);
        std::fs::write(&path, format!("{prose}\n\n{fence}")).unwrap();
        assert_eq!(classify(&job(&path)).1.unwrap().0, MediaKind::Markdown);
        std::fs::write(&path, &prose).unwrap();
        let (kinds, result) = classify(&job(&path));
        assert_eq!(result.map(|(kind, _)| kind), Err(FailureCode::FileTooLarge));
        assert!(kinds.is_empty());
        let mut huge = String::from(fence);
        huge.push_str(&"x".repeat(MAX_MARKDOWN_BYTES + 1 - huge.len()));
        std::fs::write(&path, &huge).unwrap();
        let (kinds, result) = classify(&job(&path));
        assert_eq!(result.map(|(kind, _)| kind), Err(FailureCode::FileTooLarge));
        assert!(kinds.is_empty());
        huge.pop();
        std::fs::write(&path, &huge).unwrap();
        let (kind, gallery) = classify(&job(&path)).1.unwrap();
        assert_eq!(kind, MediaKind::Markdown);
        assert_eq!(gallery.page, None);
        assert_eq!(gallery.fence_count, 1);
        assert_eq!(gallery.exact_source.as_deref(), Some(huge.as_str()));
    }

    #[test]
    fn markdown_starting_with_markup_still_shows_diagrams() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("README.md");
        let fence = "```mermaid\nflowchart LR\n  A --> B\n```\n";
        for start in [
            "<https://example.com>\n\n",
            "<p align=\"center\"><img src=\"logo.png\"></p>\n\n# Title\n\n",
            "<!-- generated -->\n<div>\n\n",
        ] {
            std::fs::write(&path, format!("{start}{fence}")).unwrap();
            let (kinds, result) = classify(&job(&path));
            assert_eq!(
                result.map(|(kind, _)| kind),
                Ok(MediaKind::Markdown),
                "{start:?}"
            );
            assert_eq!(kinds, [MediaKind::Markdown]);
        }
        // Markup with no Mermaid fence is unsupported, past a diagram's
        // limit too: it is no diagram, not one too large.
        for page in [
            "<html><body><p>no diagram</p></body></html>".to_owned(),
            format!(
                "<html><body>{}</body></html>",
                "<p>words</p>".repeat(10_000)
            ),
        ] {
            std::fs::write(&path, &page).unwrap();
            assert_eq!(
                classify(&job(&path)).1.map(|(kind, _)| kind),
                Err(FailureCode::UnsupportedMedia),
                "{} bytes",
                page.len()
            );
        }
    }

    /// Bytes an Auto job carries inline are classified the same way.
    #[test]
    fn inline_bytes_are_classified_by_content() {
        let mut job = job(Path::new("/"));
        job.source = Source::Bytes(SVG.as_bytes().to_vec());
        let (kinds, result) = classify(&job);
        assert_eq!(result.unwrap().0, MediaKind::Svg);
        assert_eq!(kinds, [MediaKind::Svg]);
    }

    /// A decoder in process standing in for the worker's: a 1280x720,
    /// twelve-second video, each frame solid at its instant.
    struct Clip;

    impl kettle_media::video::VideoDecoder for Clip {
        fn stills(
            &self,
            input: kettle_media::video::VideoInput<'_>,
            plan: &mut dyn FnMut(
                &kettle_media::VideoInfo,
            )
                -> Result<kettle_media::video::StillsPlan, FailureCode>,
            _deadline: std::time::Instant,
        ) -> Result<kettle_media::video::DecodedStills, FailureCode> {
            let info = kettle_media::VideoInfo {
                duration_ms: 12_000,
                width: 1280,
                height: 720,
                rotation: 0,
                codec: kettle_media::VideoCodec::H264,
                fps_milli: Some(30_000),
                has_audio: true,
                container: Some(input.container),
            };
            let plan = plan(&info)?;
            let frames = plan
                .times_ms
                .iter()
                .map(|&at| kettle_media::video::DecodedFrame {
                    sample: kettle_media::StillSample {
                        requested_ms: at,
                        actual_ms: at,
                    },
                    rgba: [200, 40, 40, 255].repeat((plan.width * plan.height) as usize),
                })
                .collect();
            Ok(kettle_media::video::DecodedStills {
                info,
                frames,
                tolerance_ms: 0,
            })
        }
    }

    /// A decoder in process standing in for the platform's still decoder:
    /// a 4000x3000 photo, drawn solid no larger than it is asked for.
    struct Photo;

    impl kettle_media::video::VideoDecoder for Photo {
        fn stills(
            &self,
            _input: kettle_media::video::VideoInput<'_>,
            _plan: &mut dyn FnMut(
                &kettle_media::VideoInfo,
            )
                -> Result<kettle_media::video::StillsPlan, FailureCode>,
            _deadline: std::time::Instant,
        ) -> Result<kettle_media::video::DecodedStills, FailureCode> {
            Err(FailureCode::CodecUnavailable)
        }

        fn still_image(
            &self,
            input: kettle_media::video::StillInput<'_>,
            still: kettle_media::video::StillImage,
            max_edge: u32,
            _deadline: std::time::Instant,
        ) -> Result<kettle_media::video::DecodedStill, FailureCode> {
            assert_eq!(still, kettle_media::video::StillImage::Heif);
            assert_eq!(&input.bytes[4..12], b"ftypheic", "the held bytes, whole");
            let (_, identity) = input.file.expect("the file they were read from");
            assert_eq!(identity.size, input.bytes.len() as u64);
            let width = max_edge.min(4000);
            let height = width * 3 / 4;
            Ok(kettle_media::video::DecodedStill {
                width,
                height,
                rgba: [60, 120, 200, 255].repeat((width * height) as usize),
                source_width: 4000,
                source_height: 3000,
            })
        }
    }

    /// The platform's decoder while the file it reads is rewritten under it.
    struct Rewritten(std::path::PathBuf);

    impl kettle_media::video::VideoDecoder for Rewritten {
        fn stills(
            &self,
            input: kettle_media::video::VideoInput<'_>,
            plan: &mut dyn FnMut(
                &kettle_media::VideoInfo,
            )
                -> Result<kettle_media::video::StillsPlan, FailureCode>,
            deadline: std::time::Instant,
        ) -> Result<kettle_media::video::DecodedStills, FailureCode> {
            Photo.stills(input, plan, deadline)
        }

        fn still_image(
            &self,
            input: kettle_media::video::StillInput<'_>,
            still: kettle_media::video::StillImage,
            max_edge: u32,
            deadline: std::time::Instant,
        ) -> Result<kettle_media::video::DecodedStill, FailureCode> {
            use std::io::Write as _;
            std::fs::OpenOptions::new()
                .append(true)
                .open(&self.0)
                .unwrap()
                .write_all(b"!")
                .unwrap();
            Photo.still_image(input, still, max_edge, deadline)
        }
    }

    /// A still whose file changes while its decoder reads it is `Changed`,
    /// never pixels of one file under the digest of another.
    #[test]
    fn a_still_rewritten_while_drawn_is_changed() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("photo.heic");
        heic(&path);
        let decoder = Rewritten(path.clone());
        let result = render(
            &job(&path),
            &mut |_| {},
            crate::Means {
                decoder: Some(&decoder),
                confined: true,
            },
        );
        assert_eq!(result.unwrap_err(), FailureCode::Changed);
    }

    /// A HEIF still: its file-type box, and room for what would follow.
    fn heic(path: &Path) {
        let mut bytes = vec![0, 0, 0, 24];
        bytes.extend_from_slice(b"ftypheic\0\0\0\0mif1heic");
        bytes.extend_from_slice(&[0; 64]);
        std::fs::write(path, bytes).unwrap();
    }

    /// A HEIF still is a raster whatever the file is called, drawn by the
    /// platform's decoder at no more than the box needs and fitted to it as
    /// a raster is, laid out against the photo's own size. A decoder that
    /// reads no stills cannot draw it, nor can a worker with no decoder, nor
    /// an unconfined one, which asks no decoder at all.
    #[test]
    fn a_heif_still_is_drawn_by_the_platforms_decoder() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("photo.jpg");
        heic(&path);
        let mut boxed = job(&path);
        boxed.target.width = 400;
        boxed.target.height = 400;
        let mut kinds = Vec::new();
        let (kind, rendered) = render(
            &boxed,
            &mut |kind| kinds.push(kind),
            crate::Means {
                decoder: Some(&Photo),
                confined: true,
            },
        )
        .unwrap();
        // Reported in the reply alone: a raster's 2 s, reported first, would
        // cut short the decoder's own deadline.
        assert_eq!((kind, kinds), (MediaKind::Raster, vec![]));
        assert_eq!((rendered.width, rendered.height), (400, 300));
        assert_eq!(rendered.rgba[..4], [60, 120, 200, 255]);
        assert_eq!(
            (rendered.layout.source_width, rendered.layout.source_height),
            (4000.0, 3000.0)
        );
        rendered.validate_as(MediaKind::Raster).unwrap();
        for (means, failure) in [
            (
                crate::Means {
                    decoder: Some(&Clip),
                    confined: true,
                },
                FailureCode::CodecUnavailable,
            ),
            (CONFINED, FailureCode::BackendUnavailable),
            (
                crate::Means {
                    decoder: Some(&Photo),
                    confined: false,
                },
                FailureCode::SandboxUnavailable,
            ),
        ] {
            let result = render(&boxed, &mut |_| {}, means);
            assert_eq!(result.unwrap_err(), failure);
        }
    }

    fn mp4(path: &Path) {
        let mut bytes = vec![0, 0, 0, 24];
        bytes.extend_from_slice(b"ftypisom\0\0\x02\0isomiso2");
        bytes.extend_from_slice(&[0; 32]);
        std::fs::write(path, bytes).unwrap();
    }

    /// A video container is a video whatever the file is called: its poster
    /// is the middle frame fitted into the job's box as a raster is, with the
    /// video's metadata, reported as video before it decodes. Without a
    /// decoder it is `BackendUnavailable`; a video too large for any
    /// snapshot is still held, not read.
    #[test]
    fn a_video_is_a_poster_fitted_to_the_box() {
        let directory = tempfile::tempdir().unwrap();
        for name in ["clip.mp4", "clip.png", "clip"] {
            let path = directory.path().join(name);
            mp4(&path);
            let mut job = job(&path);
            job.target.width = 400;
            job.target.height = 400;
            let mut kinds = Vec::new();
            let (kind, rendered) = render(
                &job,
                &mut |kind| kinds.push(kind),
                crate::Means {
                    decoder: Some(&Clip),
                    confined: true,
                },
            )
            .unwrap();
            assert_eq!((kind, kinds), (MediaKind::Video, vec![MediaKind::Video]));
            assert_eq!((rendered.width, rendered.height), (400, 225), "{name}");
            rendered.validate_as(MediaKind::Video).unwrap();
            let video = rendered.video.unwrap();
            assert_eq!(video.samples[0].requested_ms, 6_000, "the middle frame");
            assert_eq!(video.info.duration_ms, 12_000);
            assert_eq!(rendered.rgba[..4], [200, 40, 40, 255]);
        }
        let path = directory.path().join("clip.mp4");
        let (kinds, result) = classify(&job(&path));
        assert_eq!(result.unwrap_err(), FailureCode::BackendUnavailable);
        assert!(kinds.is_empty(), "no decoder: no kind is heard");
        // Placed as a raster is: centered in the box, laid out against the
        // video's own size, and cut to the box rectangle a crop asks for,
        // which a zoomed lane plans from.
        let mut boxed = job(&path);
        boxed.target.width = 400;
        boxed.target.height = 400;
        let (_, rendered) = render(
            &boxed,
            &mut |_| {},
            crate::Means {
                decoder: Some(&Clip),
                confined: true,
            },
        )
        .unwrap();
        let fitted = kettle_media::Crop {
            x: 0,
            y: 87,
            width: 400,
            height: 225,
        };
        assert_eq!(rendered.layout.image_in_target, fitted);
        assert_eq!(rendered.layout.result_in_target, fitted);
        assert_eq!(
            (rendered.layout.source_width, rendered.layout.source_height),
            (1280.0, 720.0)
        );
        let crop = kettle_media::Crop {
            x: 100,
            y: 80,
            width: 20,
            height: 20,
        };
        boxed.target.crop = Some(crop);
        let (_, rendered) = render(
            &boxed,
            &mut |_| {},
            crate::Means {
                decoder: Some(&Clip),
                confined: true,
            },
        )
        .unwrap();
        assert_eq!((rendered.width, rendered.height), (20, 20));
        assert_eq!(rendered.layout.image_in_target, fitted);
        assert_eq!(rendered.layout.result_in_target, crop);
        rendered.validate_as(MediaKind::Video).unwrap();
        // Its top rows are above the picture, so clear; the rest is the frame.
        assert_eq!(rendered.rgba[..4], [0, 0, 0, 0]);
        let inside = (8 * 20) * 4;
        assert_eq!(rendered.rgba[inside..inside + 4], [200, 40, 40, 255]);
        // A box larger than the picture keeps the picture's own size.
        let mut wide = job(&path);
        wide.target.width = 4000;
        wide.target.height = 4000;
        let (_, rendered) = render(
            &wide,
            &mut |_| {},
            crate::Means {
                decoder: Some(&Clip),
                confined: true,
            },
        )
        .unwrap();
        assert_eq!((rendered.width, rendered.height), (1280, 720));
        // Grown past every snapshot cap, it is still held and decoded.
        let large = directory.path().join("large.mp4");
        mp4(&large);
        let file = std::fs::OpenOptions::new()
            .append(true)
            .open(&large)
            .unwrap();
        file.set_len(48 << 20).unwrap();
        let (kind, _) = render(
            &job(&large),
            &mut |_| {},
            crate::Means {
                decoder: Some(&Clip),
                confined: true,
            },
        )
        .unwrap();
        assert_eq!(kind, MediaKind::Video);
    }

    #[test]
    fn text_formats_mentioning_pdf_header_past_byte_zero_are_not_misclassified_as_pdf() {
        let auto_job = |bytes: &[u8]| Job {
            kind: JobKind::Auto,
            source: Source::Bytes(bytes.to_vec()),
            theme: Theme {
                background: [16, 16, 16, 255],
                foreground: [235, 235, 235, 255],
                palette: [[128, 128, 128, 255]; 16],
                accent: [64, 128, 255, 255],
                is_dark: true,
            },
            canvas: Canvas::Theme,
            target: Target {
                width: 64,
                height: 64,
                scale: 1.0,
                crop: None,
            },
            fallback_fonts: Vec::new(),
        };
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20"><rect width="20" height="20" fill="#c33"/><title>%PDF-1.7</title></svg>"##;
        let (kind, _) = render(&auto_job(svg), &mut |_| {}, crate::Means::default()).unwrap();
        assert_eq!(kind, MediaKind::Svg);

        let markdown = b"# Header notes\n\nStarts with `%PDF-1.7`.\n\n```mermaid\nflowchart TD\n  A --> B\n```\n";
        let (kind, _) = render(&auto_job(markdown), &mut |_| {}, crate::Means::default()).unwrap();
        assert_eq!(kind, MediaKind::Markdown);

        // Non-text preamble before `%PDF-1.7` still falls back to PDF (requesting confinement).
        let prefixed_pdf = b"preamble\n%PDF-1.7\n";
        let mut saw = None;
        let err = render(
            &auto_job(prefixed_pdf),
            &mut |k| saw = Some(k),
            crate::Means::default(),
        )
        .unwrap_err();
        assert_eq!(saw, Some(MediaKind::Pdf));
        assert_eq!(err, FailureCode::SandboxUnavailable);
    }
}
