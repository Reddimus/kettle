//! Lay out bounded Markdown pages and draw just the requested page as SVG.

use std::fmt::Write as _;
use std::sync::Arc;

use kettle_media::{Canvas, FailureCode, Job, MAX_FENCES, PageOf, Rendered};
use merman::OperationControl;
use pulldown_cmark::Alignment;

use super::{Block, Document, InlineStyle, ListMarker, Marker, Span, Table, TextKind};
use crate::mermaid::{contrast, contrasting_ink, hex, mixed_rgb};
use crate::{mermaid, source, svg};

const PAGE_WIDTH: f64 = 760.0;
const PAD_X: f64 = 38.0;
const PAD_Y: f64 = 34.0;
const CONTENT_W: f64 = PAGE_WIDTH - 2.0 * PAD_X;
const MAX_PAGE_HEIGHT: f64 = 960.0;
const MIN_PAGE_HEIGHT: f64 = 200.0;

const BODY_SIZE: f64 = 14.0;
const BODY_LEADING: f64 = 21.5;
const ITEM_GAP: f64 = 5.0;
const CODE_SIZE: f64 = 12.2;
const CODE_LEADING: f64 = 18.0;
const MAX_LINES: usize = MAX_FENCES * 48;
const DIAGRAM_HEIGHT: f64 = 320.0;
const DIAGRAM_PAD: f64 = 14.0;

struct Palette {
    canvas_bg: Option<String>,
    fg: String,
    accent: String,
    muted: String,
    rule: String,
    code_bg: String,
    header_bg: String,
    quote_bg: String,
    inline_code_bg: String,
    green: String,
    check: String,
    diagram_bg: String,
}

fn palette_for(job: &Job) -> Palette {
    let (bg, fg, accent, green) = if job.canvas == Canvas::Theme {
        (
            job.theme.background,
            job.theme.foreground,
            job.theme.accent,
            job.theme.palette[2],
        )
    } else {
        (
            [255; 4],
            [31, 35, 40, 255],
            [9, 105, 218, 255],
            [26, 127, 55, 255],
        )
    };
    // A tint crossing mid-gray can require the opposite ink from the page.
    let end = mermaid::strongest_ink(bg);
    let checker = if job.canvas == Canvas::Checker {
        [204, 204, 204, 255]
    } else {
        bg
    };
    let tint = |color, weight| {
        let fill = mixed_rgb(bg, color, weight);
        if mermaid::strongest_ink(fill) == end {
            fill
        } else {
            bg
        }
    };
    let code_bg = tint(fg, 7);
    let header_bg = tint(accent, 14);
    let quote_bg = tint(accent, 8);
    let inline_code_bg = tint(fg, 12);
    let surfaces = [bg, checker, code_bg, header_bg, quote_bg, inline_code_bg];
    let surface = surfaces
        .into_iter()
        .min_by(|&a, &b| contrast(end, a).total_cmp(&contrast(end, b)))
        .unwrap();
    let target = if job.canvas == Canvas::Theme && contrast([0, 0, 0, 255], surface) >= 7.0 {
        7.0
    } else {
        4.5
    };
    let ink = |color| {
        let candidate = contrasting_ink(color, surface, target);
        if surfaces
            .iter()
            .all(|&fill| contrast(candidate, fill) >= target)
        {
            candidate
        } else {
            end
        }
    };
    let green = ink(green);
    Palette {
        canvas_bg: (job.canvas != Canvas::Checker).then(|| hex(bg)),
        fg: hex(ink(fg)),
        accent: hex(ink(accent)),
        muted: hex(ink(mixed_rgb(fg, bg, 32))),
        rule: hex(mixed_rgb(bg, fg, 22)),
        code_bg: hex(code_bg),
        header_bg: hex(header_bg),
        quote_bg: hex(quote_bg),
        inline_code_bg: hex(inline_code_bg),
        green: hex(green),
        check: hex(contrasting_ink(bg, green, 4.5)),
        diagram_bg: hex(mixed_rgb(bg, fg, 4)),
    }
}

impl InlineStyle {
    fn decoration(self) -> &'static str {
        match (self.link, self.strike) {
            (true, true) => " text-decoration=\"underline line-through\"",
            (true, false) => " text-decoration=\"underline\"",
            (false, true) => " text-decoration=\"line-through\"",
            (false, false) => "",
        }
    }
}

#[derive(Default)]
struct WrappedLine {
    runs: Vec<WrappedRun>,
    width: f64,
}

struct WrappedRun {
    text: String,
    style: InlineStyle,
    x: f64,
    width: f64,
}

impl WrappedLine {
    fn push(&mut self, text: &str, width: f64, style: InlineStyle) {
        if !style.code
            && let Some(last) = self.runs.last_mut()
            && last.style == style
        {
            last.text.push_str(text);
            last.width += width;
        } else {
            self.runs.push(WrappedRun {
                text: text.to_owned(),
                style,
                x: self.width,
                width,
            });
        }
        self.width += width;
    }

    fn finish(&mut self, lines: &mut Vec<Self>) -> Result<(), FailureCode> {
        if lines.len() >= MAX_LINES {
            return Err(FailureCode::TooLarge);
        }
        lines.push(std::mem::take(self));
        Ok(())
    }
}

fn wrap_spans(
    ctx: &TextCtx<'_>,
    spans: &[Span],
    max_width: f64,
    base_size: f64,
    force_bold: bool,
) -> Result<Vec<WrappedLine>, FailureCode> {
    let mut lines = Vec::new();
    let mut line = WrappedLine::default();
    for span in spans {
        let style = span.style;
        let size = if style.code {
            (base_size * 0.88).max(11.0)
        } else {
            base_size
        };
        let pad = if style.code { 8.0 } else { 0.0 };
        let advance = |c| {
            size * if c == '\t' {
                2.4
            } else {
                ctx.advances
                    .width(c, style.code, force_bold || style.bold, style.italic)
            }
        };
        for (i, segment) in span.text.split('\n').enumerate() {
            if i > 0 {
                line.finish(&mut lines)?;
            }
            let mut rest = segment;
            while !rest.is_empty() {
                let end = if style.code {
                    rest.len()
                } else {
                    rest.find(' ').map_or(rest.len(), |n| n + 1)
                };
                let (token, next) = rest.split_at(end);
                rest = next;
                if line.runs.is_empty() && !style.code && token == " " {
                    continue;
                }
                let width = token.chars().map(advance).sum::<f64>() + pad;
                if line.width > 0.0 && line.width + width > max_width {
                    line.finish(&mut lines)?;
                }
                if width <= max_width {
                    line.push(token, width, style);
                    continue;
                }
                // URLs and inline code may be wider than a column on their own.
                let mut start = 0;
                let mut w = pad;
                for (offset, c) in token.char_indices() {
                    let step = advance(c);
                    if offset > start && w + step > max_width {
                        line.push(&token[start..offset], w, style);
                        line.finish(&mut lines)?;
                        start = offset;
                        w = pad;
                    }
                    w += step;
                }
                line.push(&token[start..], w, style);
            }
        }
    }
    if !line.runs.is_empty() || lines.is_empty() {
        line.finish(&mut lines)?;
    }
    Ok(lines)
}

fn wrap_code_lines(code: &str, ctx: &TextCtx<'_>, limit: usize) -> Vec<String> {
    let mut lines = Vec::new();
    for raw in code.strip_suffix('\n').unwrap_or(code).split('\n') {
        let mut line = String::new();
        let mut width = 0.0;
        for ch in raw.trim_end_matches('\r').replace('\t', "    ").chars() {
            let advance = CODE_SIZE * ctx.advances.width(ch, true, false, false);
            if width + advance > CONTENT_W - 28.0 {
                lines.push(std::mem::take(&mut line));
                if lines.len() == limit {
                    return lines;
                }
                width = 0.0;
            }
            line.push(ch);
            width += advance;
        }
        lines.push(line);
        if lines.len() == limit {
            break;
        }
    }
    lines
}

struct EmbeddedDiagram {
    view_box: (f64, f64, f64, f64),
    inner_xml: String,
}

fn render_embedded_mermaid(
    job: &Job,
    source: &str,
    diagram_idx: usize,
    fonts: &Arc<svg::fonts::JobFonts>,
    control: &OperationControl,
) -> Result<EmbeddedDiagram, FailureCode> {
    let raw = mermaid::render_svg_source(job, source, fonts, control.clone())?;
    let sanitized = svg::sanitize_generated(&raw)?;
    let doc = roxmltree::Document::parse(&sanitized).map_err(|_| FailureCode::RenderParse)?;
    let root = doc.root_element();
    let (vx, vy, vw, vh) = parse_svg_viewbox(&root);
    let prefix = format!("m{diagram_idx}-");
    let mut inner_xml = String::with_capacity(sanitized.len());
    for child in root.children() {
        write_scoped_node(child, &prefix, &mut inner_xml);
    }
    Ok(EmbeddedDiagram {
        view_box: (vx, vy, vw, vh),
        inner_xml,
    })
}

fn parse_svg_viewbox(root: &roxmltree::Node<'_, '_>) -> (f64, f64, f64, f64) {
    if let Some(vb) = root.attribute("viewBox") {
        let nums: Vec<f64> = vb
            .split(|c: char| c.is_ascii_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse::<f64>().ok())
            .collect();
        if nums.len() == 4
            && nums[2].is_finite()
            && nums[3].is_finite()
            && nums[2] > 0.0
            && nums[3] > 0.0
        {
            return (nums[0], nums[1], nums[2], nums[3]);
        }
    }
    let parse_dim = |name: &str, fallback: f64| {
        root.attribute(name)
            .and_then(|v| v.trim().trim_end_matches("px").parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(fallback)
    };
    (
        0.0,
        0.0,
        parse_dim("width", 480.0),
        parse_dim("height", 260.0),
    )
}

fn write_scoped_node(node: roxmltree::Node<'_, '_>, prefix: &str, out: &mut String) {
    match node.node_type() {
        roxmltree::NodeType::Element => {
            let tag = node.tag_name().name();
            if matches!(tag, "style" | "script" | "foreignObject") {
                return;
            }
            out.push('<');
            out.push_str(tag);
            for attr in node.attributes() {
                let name = attr.name();
                if name.starts_with("xmlns") {
                    continue;
                }
                let val = attr.value();
                out.push(' ');
                out.push_str(name);
                out.push_str("=\"");
                if name == "id" {
                    out.push_str(prefix);
                    escape_xml(val, out);
                } else if matches!(name, "href" | "xlink:href")
                    && let Some(frag) = val.strip_prefix('#')
                {
                    out.push('#');
                    out.push_str(prefix);
                    escape_xml(frag, out);
                } else if val.contains("url(#") {
                    let rewritten = val.replace("url(#", &format!("url(#{prefix}"));
                    escape_xml(&rewritten, out);
                } else {
                    escape_xml(val, out);
                }
                out.push('"');
            }
            if !node.has_children() {
                out.push_str("/>");
                return;
            }
            out.push('>');
            for child in node.children() {
                write_scoped_node(child, prefix, out);
            }
            out.push_str("</");
            out.push_str(tag);
            out.push('>');
        }
        roxmltree::NodeType::Text => {
            if let Some(text) = node.text() {
                escape_xml(text, out);
            }
        }
        _ => {}
    }
}

fn escape_xml(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ if c.is_control() && c != '\n' && c != '\t' => {}
            _ => out.push(c),
        }
    }
}

fn heading_metrics(level: u8) -> (f64, f64, f64) {
    match level {
        1 => (24.0, 32.0, 14.0),
        2 => (19.0, 26.0, 12.0),
        3 => (16.0, 23.0, 8.0),
        4 => (14.5, 21.5, 6.0),
        5 => (13.5, 20.0, 5.0),
        _ => (13.0, 19.5, 4.0),
    }
}

struct TextCtx<'a> {
    advances: svg::fonts::Advances<'a>,
    pal: &'a Palette,
    prose_family: &'a str,
    mono_family: &'a str,
}

struct TextBox<'a> {
    x: f64,
    start_y: f64,
    size: f64,
    leading: f64,
    force_bold: bool,
    base_color: &'a str,
    align: Alignment,
    col_width: f64,
}

fn render_wrapped_lines(
    lines: &[WrappedLine],
    box_: TextBox<'_>,
    ctx: &TextCtx<'_>,
    out: &mut String,
) {
    let TextBox {
        x,
        start_y,
        size,
        leading,
        force_bold,
        base_color,
        align,
        col_width,
    } = box_;
    let TextCtx {
        pal,
        prose_family,
        mono_family,
        ..
    } = *ctx;
    let baseline_offset = size * 0.82;
    for (line_idx, line) in lines.iter().enumerate() {
        let y = start_y + line_idx as f64 * leading;
        let align_shift = match align {
            Alignment::Center => ((col_width - line.width) * 0.5).max(0.0),
            Alignment::Right => (col_width - line.width).max(0.0),
            Alignment::None | Alignment::Left => 0.0,
        };
        // Draw inline code pills behind text first.
        for run in &line.runs {
            if run.style.code {
                let rx = x + align_shift + run.x;
                let ry = y + (leading - (size * 1.18)) * 0.35;
                let rh = (size * 1.22).min(leading - 2.0);
                let _ = write!(
                    out,
                    "<rect x=\"{rx:.1}\" y=\"{ry:.1}\" width=\"{:.1}\" height=\"{rh:.1}\" rx=\"3.5\" fill=\"{}\"/>",
                    run.width, pal.inline_code_bg
                );
            }
        }
        // Group contiguous non-code prose spans into a single `<text><tspan>`
        // sequence so HarfRust preserves exact kerning across bold/italic/links.
        let ry = y + baseline_offset;
        let mut idx = 0;
        while idx < line.runs.len() {
            let run = &line.runs[idx];
            if run.text.is_empty() {
                idx += 1;
                continue;
            }
            if run.style.code {
                let rx = x + align_shift + run.x + 4.0;
                let run_size = (size * 0.88).max(11.0);
                let deco = run.style.decoration();
                let _ = write!(
                    out,
                    "<text x=\"{rx:.1}\" y=\"{ry:.1}\" font-family=\"{mono_family}\" font-size=\"{run_size:.1}\" font-weight=\"400\" fill=\"{}\"{deco} xml:space=\"preserve\">",
                    pal.accent
                );
                escape_xml(&run.text, out);
                out.push_str("</text>");
                idx += 1;
                continue;
            }
            let seg_x = x + align_shift + run.x;
            let _ = write!(
                out,
                "<text x=\"{seg_x:.1}\" y=\"{ry:.1}\" font-family=\"{prose_family}\" font-size=\"{size:.1}\" xml:space=\"preserve\">"
            );
            while idx < line.runs.len() && !line.runs[idx].style.code {
                let r = &line.runs[idx];
                if !r.text.is_empty() {
                    let weight = if force_bold || r.style.bold {
                        "700"
                    } else {
                        "400"
                    };
                    let slant = if r.style.italic { "italic" } else { "normal" };
                    let fill = if r.style.link {
                        pal.accent.as_str()
                    } else {
                        base_color
                    };
                    let deco = r.style.decoration();
                    let _ = write!(
                        out,
                        "<tspan font-weight=\"{weight}\" font-style=\"{slant}\" fill=\"{fill}\"{deco}>"
                    );
                    escape_xml(&r.text, out);
                    out.push_str("</tspan>");
                }
                idx += 1;
            }
            out.push_str("</text>");
        }
    }
}

fn code_line_color<'a>(line: &str, pal: &'a Palette) -> &'a str {
    let t = line.trim_start();
    if t.starts_with("//") || t.starts_with('#') || t.starts_with("--") || t.starts_with("/*") {
        &pal.muted
    } else if t.starts_with('"') || t.starts_with('\'') {
        &pal.green
    } else if [
        "fn ",
        "pub ",
        "struct ",
        "enum ",
        "impl ",
        "let ",
        "const ",
        "use ",
        "def ",
        "class ",
        "import ",
        "from ",
        "return ",
        "export ",
        "function ",
        "async ",
        "SELECT ",
        "FROM ",
    ]
    .iter()
    .any(|kw| t.starts_with(kw))
    {
        &pal.accent
    } else {
        &pal.fg
    }
}

fn marker_indent((depth, marker): &Marker) -> f64 {
    let width = match marker {
        ListMarker::Number(n) => (n.to_string().len() as f64 * 9.0 + 12.0).max(24.0),
        _ => 24.0,
    };
    *depth as f64 * 22.0 + width
}

fn draw_marker(
    (depth, marker): &Marker,
    text_indent: f64,
    y: f64,
    ctx: &TextCtx<'_>,
    out: &mut String,
) {
    let indent = text_indent - 24.0;
    let pal = ctx.pal;
    let prose_family = ctx.prose_family;
    match *marker {
        ListMarker::Bullet => {
            let cx = PAD_X + indent + 10.0;
            let cy = y + BODY_SIZE * 0.55;
            let dot = if *depth == 0 { &pal.accent } else { &pal.muted };
            let _ = write!(
                out,
                "<circle cx=\"{cx:.1}\" cy=\"{cy:.1}\" r=\"2.6\" fill=\"{dot}\"/>"
            );
        }
        ListMarker::Number(num) => {
            let nx = PAD_X + indent + 18.0;
            let ny = y + BODY_SIZE * 0.82;
            let _ = write!(
                out,
                "<text x=\"{nx:.1}\" y=\"{ny:.1}\" text-anchor=\"end\" font-family=\"{prose_family}\" font-size=\"{BODY_SIZE:.1}\" font-weight=\"700\" fill=\"{}\">{num}.</text>",
                pal.muted
            );
        }
        ListMarker::Task(checked) => {
            let bx = PAD_X + indent + 4.0;
            let by = y + 3.0;
            if checked {
                let _ = write!(
                    out,
                    "<rect x=\"{bx:.1}\" y=\"{by:.1}\" width=\"13\" height=\"13\" rx=\"3\" fill=\"{}\"/>",
                    pal.green
                );
                let _ = write!(
                    out,
                    "<path d=\"M {:.1} {:.1} L {:.1} {:.1} L {:.1} {:.1}\" fill=\"none\" stroke=\"{}\" stroke-width=\"1.8\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>",
                    bx + 3.0,
                    by + 6.8,
                    bx + 5.6,
                    by + 9.4,
                    bx + 10.2,
                    by + 3.8,
                    pal.check
                );
            } else {
                let _ = write!(
                    out,
                    "<rect x=\"{bx:.1}\" y=\"{by:.1}\" width=\"13\" height=\"13\" rx=\"3\" fill=\"none\" stroke=\"{}\" stroke-width=\"1.4\"/>",
                    pal.muted
                );
            }
        }
    }
}

// Each page reserves its footer. Positions and counts cannot depend on which
// page was requested, its scale, or the theme chosen for a later redraw.
const USABLE_H: f64 = MAX_PAGE_HEIGHT - 2.0 * PAD_Y - 24.0;

fn marker_height(marker: Option<&Marker>) -> f64 {
    if marker.is_some() {
        BODY_LEADING + ITEM_GAP
    } else {
        0.0
    }
}

#[derive(Default)]
struct Pages {
    requested: u8,
    current: u8,
    used: f64,
    height: f64,
}

impl Pages {
    // A full-width block needs its number on the line above its first fragment.
    fn place_block(
        &mut self,
        height: f64,
        marker: Option<&Marker>,
        ctx: &TextCtx<'_>,
        out: &mut String,
    ) -> Result<Option<f64>, FailureCode> {
        let gap = marker_height(marker);
        let Some(y) = self.place(height + gap)? else {
            return Ok(None);
        };
        if let Some(marker) = marker {
            draw_marker(marker, marker_indent(marker), y, ctx, out);
        }
        Ok(Some(y + gap))
    }

    fn place(&mut self, height: f64) -> Result<Option<f64>, FailureCode> {
        if height > USABLE_H {
            return Err(FailureCode::TooLarge);
        }
        if self.used + height > USABLE_H {
            self.current += 1;
            if usize::from(self.current) >= MAX_FENCES {
                return Err(FailureCode::TooLarge);
            }
            self.used = 0.0;
        }
        let y = PAD_Y + self.used;
        self.used += height;
        if self.current != self.requested {
            return Ok(None);
        }
        self.height = self.used;
        Ok(Some(y))
    }
}

fn draw_text(
    kind: &TextKind,
    marker: Option<&Marker>,
    spans: &[Span],
    pages: &mut Pages,
    ctx: &TextCtx<'_>,
    out: &mut String,
) -> Result<(), FailureCode> {
    let pal = ctx.pal;
    let (size, leading, gap) = match kind {
        TextKind::Heading(level) => heading_metrics(*level),
        TextKind::Quote => (BODY_SIZE, BODY_LEADING, 32.0),
        TextKind::Paragraph if marker.is_some() => (BODY_SIZE, BODY_LEADING, ITEM_GAP),
        TextKind::Paragraph => (BODY_SIZE, BODY_LEADING, 12.0),
    };
    let bold = matches!(kind, TextKind::Heading(_));
    let rule = matches!(kind, TextKind::Heading(1 | 2));
    let extra = gap + if rule { 10.0 } else { 0.0 };
    let indent = match marker {
        Some(marker) => marker_indent(marker),
        None if matches!(kind, TextKind::Quote) => 16.0,
        _ => 0.0,
    };
    let quoted = matches!(kind, TextKind::Quote);
    let avail = CONTENT_W - indent - if quoted { 12.0 } else { 0.0 };
    let lines = wrap_spans(ctx, spans, avail, size, bold)?;
    for (i, chunk) in lines
        .chunks(((USABLE_H - extra) / leading) as usize)
        .enumerate()
    {
        let height = chunk.len() as f64 * leading;
        let Some(mut y) = pages.place(height + extra)? else {
            continue;
        };
        if let Some(marker) = marker
            && i == 0
        {
            draw_marker(marker, indent, y + (size - BODY_SIZE) * 0.82, ctx, out);
        }
        if quoted {
            let box_h = height + 18.0;
            let _ = write!(
                out,
                "<rect x=\"{PAD_X}\" y=\"{y}\" width=\"{CONTENT_W}\" height=\"{box_h}\" rx=\"5\" fill=\"{}\"/>\
                 <rect x=\"{PAD_X}\" y=\"{y}\" width=\"3.5\" height=\"{box_h}\" rx=\"1.75\" fill=\"{}\"/>",
                pal.quote_bg, pal.accent
            );
            y += 9.0;
        }
        render_wrapped_lines(
            chunk,
            TextBox {
                x: PAD_X + indent,
                start_y: y,
                size,
                leading,
                force_bold: bold,
                base_color: if quoted { &pal.muted } else { &pal.fg },
                align: Alignment::Left,
                col_width: avail,
            },
            ctx,
            out,
        );
        if rule && (i + 1) * (((USABLE_H - extra) / leading) as usize) >= lines.len() {
            draw_rule(y + height + 3.0, pal, out);
        }
    }
    Ok(())
}

fn draw_rule(y: f64, pal: &Palette, out: &mut String) {
    let _ = write!(
        out,
        "<line x1=\"{PAD_X}\" y1=\"{y}\" x2=\"{}\" y2=\"{y}\" stroke=\"{}\" stroke-width=\"1\"/>",
        PAD_X + CONTENT_W,
        pal.rule
    );
}

struct TableRow {
    cells: Vec<Vec<WrappedLine>>,
    index: usize,
    lines: usize,
}

impl TableRow {
    fn new(
        ctx: &TextCtx<'_>,
        cells: &[Vec<Span>],
        widths: &[f64],
        index: usize,
    ) -> Result<Self, FailureCode> {
        let cells = cells
            .iter()
            .zip(widths)
            .map(|(spans, width)| wrap_spans(ctx, spans, width - 22.0, 13.0, index == 0))
            .collect::<Result<Vec<_>, _>>()?;
        let lines = cells.iter().map(Vec::len).max().unwrap_or(1);
        Ok(Self {
            cells,
            index,
            lines,
        })
    }

    fn height(lines: usize) -> f64 {
        lines as f64 * 19.0 + 16.0
    }

    fn draw(
        &self,
        range: std::ops::Range<usize>,
        y: f64,
        table: &Table,
        widths: &[f64],
        ctx: &TextCtx<'_>,
        out: &mut String,
    ) {
        let pal = ctx.pal;
        let fill = match self.index {
            0 => pal.header_bg.as_str(),
            n if n.is_multiple_of(2) => &pal.code_bg,
            _ => pal.canvas_bg.as_deref().unwrap_or("#ffffff"),
        };
        let mut x = PAD_X;
        for ((lines, width), &align) in self.cells.iter().zip(widths).zip(&table.alignments) {
            let _ = write!(
                out,
                "<rect x=\"{x:.2}\" y=\"{y}\" width=\"{width:.2}\" height=\"{}\" fill=\"{fill}\" stroke=\"{}\"/>",
                Self::height(range.len()),
                pal.rule
            );
            render_wrapped_lines(
                &lines[range.start.min(lines.len())..range.end.min(lines.len())],
                TextBox {
                    x: x + 11.0,
                    start_y: y + 8.0,
                    size: 13.0,
                    leading: 19.0,
                    force_bold: self.index == 0,
                    base_color: &pal.fg,
                    align,
                    col_width: width - 22.0,
                },
                ctx,
                out,
            );
            x += width;
        }
    }
}

fn draw_table(
    table: &Table,
    mut marker: Option<&Marker>,
    pages: &mut Pages,
    ctx: &TextCtx<'_>,
    out: &mut String,
) -> Result<(), FailureCode> {
    let Some((head, rows)) = table.rows.split_first() else {
        return Ok(());
    };
    let mut weights = vec![6.0_f64; table.alignments.len()];
    for row in &table.rows {
        for (cell, weight) in row.iter().zip(&mut weights) {
            let chars: usize = cell.iter().map(|s| s.text.chars().count()).sum();
            *weight = weight.max(chars.min(36) as f64);
        }
    }
    let free = CONTENT_W - 48.0 * weights.len() as f64;
    let unit = free / weights.iter().sum::<f64>();
    let widths: Vec<_> = weights.into_iter().map(|w| 48.0 + unit * w).collect();
    let header = TableRow::new(ctx, head, &widths, 0)?;
    let header_h = TableRow::height(header.lines);
    // A header that cannot share a page with one body line appears just once.
    let repeatable = !rows.is_empty()
        && header_h + TableRow::height(1) + 16.0 + marker_height(marker) <= USABLE_H;
    for i in usize::from(repeatable)..table.rows.len() {
        let body;
        let row = if i == 0 {
            &header
        } else {
            body = TableRow::new(ctx, &table.rows[i], &widths, i)?;
            &body
        };
        let gap = if i == rows.len() { 16.0 } else { 0.0 };
        let available = USABLE_H - gap - if repeatable { header_h } else { 0.0 };
        let mut start = 0;
        while start < row.lines {
            let capacity = ((available - 16.0 - marker_height(marker)) / 19.0) as usize;
            let end = (start + capacity).min(row.lines);
            let height = TableRow::height(end - start) + if end == row.lines { gap } else { 0.0 };
            let repeat = repeatable && ((i == 1 && start == 0) || pages.used + height > USABLE_H);
            let range = start..end;
            start = end;
            let Some(mut y) = pages.place_block(
                height + if repeat { header_h } else { 0.0 },
                marker.take(),
                ctx,
                out,
            )?
            else {
                continue;
            };
            if repeat {
                header.draw(0..header.lines, y, table, &widths, ctx, out);
                y += header_h;
            }
            row.draw(range, y, table, &widths, ctx, out);
        }
    }
    Ok(())
}

pub(super) fn render(
    job: &Job,
    snapshot: &source::Snapshot<'_>,
    doc: &Document,
    index: u8,
    control: &OperationControl,
) -> Result<Rendered, FailureCode> {
    if doc.blocks.is_empty() {
        return Err(FailureCode::UnsupportedMedia);
    }
    let fonts = Arc::new(svg::fonts::for_mermaid_job(&job.fallback_fonts)?);
    let pal = palette_for(job);
    let prose_family = fonts.family.as_str();
    let mono_family = svg::fonts::bundled().1.as_str();
    let ctx = TextCtx {
        advances: svg::fonts::Advances::new(&fonts)?,
        pal: &pal,
        prose_family,
        mono_family,
    };
    let mut pages = Pages {
        requested: index,
        ..Pages::default()
    };
    let mut body = String::new();
    let mut diagrams = Vec::new();
    for (marker, block) in &doc.blocks {
        control
            .checkpoint()
            .map_err(|_| FailureCode::RenderTimeout)?;
        let mut marker = marker.as_ref();
        match block {
            Block::Text(kind, spans) => {
                draw_text(kind, marker, spans, &mut pages, &ctx, &mut body)?
            }
            Block::Table(table) => draw_table(table, marker, &mut pages, &ctx, &mut body)?,
            Block::Rule => {
                if let Some(y) = pages.place_block(22.0, marker, &ctx, &mut body)? {
                    draw_rule(y + 10.0, &pal, &mut body);
                }
            }
            Block::Code { language, code } => {
                let lines = wrap_code_lines(code, &ctx, MAX_LINES + 1);
                if lines.len() > MAX_LINES {
                    return Err(FailureCode::TooLarge);
                }
                let extra = 38.0 + if language.is_empty() { 0.0 } else { 18.0 };
                let mut rest = lines.as_slice();
                while !rest.is_empty() {
                    let capacity =
                        ((USABLE_H - extra - marker_height(marker)) / CODE_LEADING) as usize;
                    let (chunk, tail) = rest.split_at(capacity.min(rest.len()));
                    let height = chunk.len() as f64 * CODE_LEADING + extra;
                    if let Some(y) = pages.place_block(height, marker.take(), &ctx, &mut body)? {
                        emit_code_block(language, chunk, y, &ctx, &mut body);
                    }
                    rest = tail;
                }
            }
            Block::Mermaid(n) => {
                if let Some(y) =
                    pages.place_block(DIAGRAM_HEIGHT + 16.0, marker, &ctx, &mut body)?
                {
                    diagrams.push((*n, y));
                }
            }
        }
        if body.len() > kettle_media::MAX_SVG_BYTES {
            return Err(FailureCode::RenderResource);
        }
    }
    if index > pages.current {
        return Err(FailureCode::IndexOutOfRange);
    }
    // A document that overflows goes straight to the gallery, even if
    // another diagram on this page cannot be rendered.
    for (n, y) in diagrams {
        let source = &doc.diagrams[n];
        let diag = match render_embedded_mermaid(job, source, n, &fonts, control) {
            Ok(diag) => diag,
            Err(FailureCode::RenderParse | FailureCode::UnsupportedMedia) => {
                let capacity = ((DIAGRAM_HEIGHT - 42.0) / CODE_LEADING) as usize;
                let mut lines = wrap_code_lines(source, &ctx, capacity + 1);
                if lines.len() > capacity {
                    lines.truncate(capacity - 1);
                    lines.push("…".into());
                }
                emit_code_block("mermaid", &lines, y, &ctx, &mut body);
                continue;
            }
            Err(err) => return Err(err),
        };
        let (vx, vy, vw, vh) = diag.view_box;
        let dx = PAD_X + DIAGRAM_PAD;
        let dy = y + DIAGRAM_PAD;
        let _ = write!(
            body,
            "<rect x=\"{PAD_X}\" y=\"{y}\" width=\"{CONTENT_W}\" height=\"{DIAGRAM_HEIGHT}\" rx=\"8\" fill=\"{}\" stroke=\"{}\"/>\
                     <svg x=\"{dx}\" y=\"{dy}\" width=\"{}\" height=\"{}\" viewBox=\"{vx} {vy} {vw} {vh}\" preserveAspectRatio=\"xMidYMid meet\">{}</svg>",
            pal.diagram_bg,
            pal.rule,
            CONTENT_W - 2.0 * DIAGRAM_PAD,
            DIAGRAM_HEIGHT - 2.0 * DIAGRAM_PAD,
            diag.inner_xml
        );
        if body.len() > kettle_media::MAX_SVG_BYTES {
            return Err(FailureCode::RenderResource);
        }
    }
    let page_count = pages.current + 1;
    let y = PAD_Y + pages.height;
    let footer_h = if page_count > 1 { 24.0 } else { 0.0 };
    let page_h = (y + PAD_Y + footer_h).max(MIN_PAGE_HEIGHT);
    if page_count > 1 {
        let fy = page_h - 14.0;
        let _ = write!(
            body,
            "<text x=\"{:.1}\" y=\"{fy:.1}\" text-anchor=\"end\" font-family=\"{prose_family}\" font-size=\"11.5\" fill=\"{}\">{} / {}</text>",
            PAD_X + CONTENT_W,
            pal.muted,
            usize::from(index) + 1,
            page_count
        );
    }

    let mut page_svg = String::with_capacity(body.len() + 256);
    let _ = write!(
        page_svg,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{PAGE_WIDTH:.0}\" height=\"{page_h:.0}\" viewBox=\"0 0 {PAGE_WIDTH:.0} {page_h:.0}\">"
    );
    if let Some(bg) = &pal.canvas_bg {
        let _ = write!(
            page_svg,
            "<rect x=\"0\" y=\"0\" width=\"{PAGE_WIDTH:.0}\" height=\"{page_h:.0}\" fill=\"{bg}\"/>"
        );
    }
    page_svg.push_str(&body);
    page_svg.push_str("</svg>");

    let mut rendered = svg::render_generated_svg(job, page_svg, snapshot, &fonts)?;
    rendered.page = Some(PageOf {
        index: u32::from(index),
        count: u32::from(page_count),
    });
    Ok(rendered)
}

fn emit_code_block(language: &str, lines: &[String], y: f64, ctx: &TextCtx<'_>, out: &mut String) {
    let TextCtx {
        pal,
        prose_family,
        mono_family,
        ..
    } = *ctx;
    let header_h = if language.is_empty() { 0.0 } else { 18.0 };
    let box_h = lines.len() as f64 * CODE_LEADING + 24.0 + header_h;
    let _ = write!(
        out,
        "<rect x=\"{PAD_X:.1}\" y=\"{y:.1}\" width=\"{CONTENT_W:.1}\" height=\"{box_h:.1}\" rx=\"6\" fill=\"{}\" stroke=\"{}\" stroke-width=\"1\"/>",
        pal.code_bg, pal.rule
    );
    if !language.is_empty() {
        let lx = PAD_X + CONTENT_W - 12.0;
        let ly = y + 15.0;
        let _ = write!(
            out,
            "<text x=\"{lx:.1}\" y=\"{ly:.1}\" text-anchor=\"end\" font-family=\"{prose_family}\" font-size=\"10.5\" font-weight=\"700\" fill=\"{}\">",
            pal.muted
        );
        escape_xml(language, out);
        out.push_str("</text>");
    }
    let mut cy = y + 12.0 + header_h + CODE_SIZE * 0.85;
    for line in lines {
        let fill = code_line_color(line, pal);
        let _ = write!(
            out,
            "<text x=\"{:.1}\" y=\"{cy:.1}\" font-family=\"{mono_family}\" font-size=\"{CODE_SIZE:.1}\" fill=\"{fill}\" xml:space=\"preserve\">",
            PAD_X + 14.0
        );
        escape_xml(line, out);
        out.push_str("</text>");
        cy += CODE_LEADING;
    }
}
