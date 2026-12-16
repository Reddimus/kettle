//! What a shelf item was rendered from, kept so the lane can render it
//! again (another canvas, a zoomed crop), show and copy its source, and
//! read its file again.
//!
//! Bytes a request carried are kept, charged to the process preview
//! account, and shared between the queue, the render lane and the shelf.
//! A file is kept as its path and the authorization it was read under. A
//! file's text comes back from the worker as it was read, from the
//! snapshot the digest covers, and is kept, charged, for a textual kind.
//! When an item's pixels are evicted its charged bytes go too.
//!
//! A gallery (a Markdown document's Mermaid fences, or diagrams copied
//! together) keeps every page, each charged on its own, and its item shows
//! one: that page is the item's source, rendered from the bytes kept, so
//! paging never reads the file again and one gallery is one version of it.

use std::sync::Arc;

use kettle_core::{GraphicsBudget, GraphicsReservation};
use kettle_media::{
    Authorization, Canvas, Digest, FailureCode, FallbackFont, Job, JobKind, MAX_FENCES, NativePath,
    Source, Target, Theme,
};

/// Bytes a preview keeps, charged to the process preview account for as
/// long as they are held.
pub(crate) struct ChargedBytes {
    bytes: RetainedBytes,
    line_starts: Box<[usize]>,
    _charge: Option<GraphicsReservation>,
}

enum RetainedBytes {
    Bytes(Box<[u8]>),
    Text(Box<str>),
}

impl ChargedBytes {
    /// Keep `bytes`, charged; `None` when the account has no room.
    pub(crate) fn new(bytes: Vec<u8>) -> Option<Self> {
        let len = bytes.len();
        let text = String::from_utf8(bytes);
        let starts = text.as_ref().map_or(0, |text| display_row_count(text) - 1);
        let retained = len.checked_add(starts.checked_mul(std::mem::size_of::<usize>())?)?;
        let charge = match retained {
            0 => None,
            len => Some(GraphicsBudget::previews().reserve_retained_cpu(len)?),
        };
        let mut line_starts = Vec::with_capacity(starts);
        let bytes = match text {
            Ok(text) => {
                // Row zero starts at zero; a final newline does not add a row.
                line_starts.extend(
                    text.strip_suffix('\n')
                        .unwrap_or(&text)
                        .match_indices('\n')
                        .map(|(byte, _)| byte + 1),
                );
                RetainedBytes::Text(text.into_boxed_str())
            }
            Err(error) => RetainedBytes::Bytes(error.into_bytes().into_boxed_slice()),
        };
        Some(Self {
            bytes,
            line_starts: line_starts.into_boxed_slice(),
            _charge: charge,
        })
    }

    pub(crate) fn as_slice(&self) -> &[u8] {
        match &self.bytes {
            RetainedBytes::Bytes(bytes) => bytes,
            RetainedBytes::Text(text) => text.as_bytes(),
        }
    }

    fn as_str(&self) -> Option<&str> {
        match &self.bytes {
            RetainedBytes::Text(text) => Some(text),
            RetainedBytes::Bytes(_) => None,
        }
    }
}

impl std::fmt::Debug for ChargedBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ChargedBytes({} bytes)", self.as_slice().len())
    }
}

/// The pages of a gallery, in order, each kept and charged on its own, so
/// the page an item shows shares its bytes with the job that renders it and
/// a copy of its source.
#[derive(Debug)]
pub(crate) struct Gallery {
    pages: Vec<Arc<ChargedBytes>>,
}

impl Gallery {
    /// A gallery of `pages`, each kept and charged: `None` for none, for more
    /// than [`MAX_FENCES`], or when the account has no room for them all.
    pub(crate) fn new(pages: Vec<String>) -> Option<Self> {
        if pages.is_empty() || pages.len() > MAX_FENCES {
            return None;
        }
        let pages = pages
            .into_iter()
            .map(|page| ChargedBytes::new(page.into_bytes()).map(Arc::new))
            .collect::<Option<Vec<_>>>()?;
        Some(Self { pages })
    }

    /// How many pages it has.
    pub(crate) fn len(&self) -> usize {
        self.pages.len()
    }

    /// Page `index`, from 0.
    pub(crate) fn page(&self, index: usize) -> Option<&Arc<ChargedBytes>> {
        self.pages.get(index)
    }
}

/// Where a render job reads its source.
#[derive(Clone, Debug)]
pub(crate) enum SourceInput {
    /// Bytes the request carried.
    Bytes(Arc<ChargedBytes>),
    /// A file, and what lets the worker read it.
    Path {
        path: NativePath,
        authorization: Authorization,
    },
    /// Bytes given back to the preview account: nothing to render again.
    Released,
}

/// A render job that can be asked for again: what it reads and how it
/// renders.
#[derive(Clone, Debug)]
pub(crate) struct JobSpec {
    pub kind: JobKind,
    pub input: SourceInput,
    pub theme: Theme,
    pub canvas: Canvas,
    pub target: Target,
    pub fallback_fonts: Vec<FallbackFont>,
}

/// A job ready for the worker, its copy of the bytes charged while it lives.
pub(crate) struct LaneJob {
    pub job: Job,
    _charge: Option<GraphicsReservation>,
}

impl JobSpec {
    /// The spec of `job`, its bytes kept and charged; `None` when the
    /// account has no room for them.
    pub(crate) fn from_job(job: Job) -> Option<Self> {
        let input = match job.source {
            Source::Bytes(bytes) => SourceInput::Bytes(Arc::new(ChargedBytes::new(bytes)?)),
            Source::Path {
                path,
                authorization,
            } => SourceInput::Path {
                path,
                authorization,
            },
        };
        Some(Self {
            kind: job.kind,
            input,
            theme: job.theme,
            canvas: job.canvas,
            target: job.target,
            fallback_fonts: job.fallback_fonts,
        })
    }

    /// The job to send the worker. Bytes are copied, and the copy charged
    /// for as long as it lives, so the render lane builds it, not the UI
    /// thread. Released bytes, or no room for the copy, refuse.
    pub(crate) fn job(&self) -> Result<LaneJob, FailureCode> {
        let (source, charge) = match &self.input {
            SourceInput::Bytes(bytes) => {
                let len = bytes.as_slice().len();
                let charge = match len {
                    0 => None,
                    len => Some(
                        GraphicsBudget::previews()
                            .reserve_transient_cpu(len)
                            .ok_or(FailureCode::OverBudget)?,
                    ),
                };
                (Source::Bytes(bytes.as_slice().to_vec()), charge)
            }
            SourceInput::Path {
                path,
                authorization,
            } => (
                Source::Path {
                    path: path.clone(),
                    authorization: authorization.clone(),
                },
                None,
            ),
            SourceInput::Released => return Err(FailureCode::WorkerUnavailable),
        };
        Ok(LaneJob {
            job: Job {
                kind: self.kind,
                source,
                theme: self.theme.clone(),
                canvas: self.canvas,
                target: self.target,
                fallback_fonts: self.fallback_fonts.clone(),
            },
            _charge: charge,
        })
    }
}

/// What an item was rendered from, and how.
#[derive(Clone, Debug)]
pub(crate) struct ItemSource {
    /// The job that rendered it.
    pub spec: JobSpec,
    /// The source the pixels came from.
    pub digest: Digest,
    /// How many display rows the item's text has, when it is text (SVG or
    /// Mermaid) held as UTF-8: counted once, as what an item holds never
    /// changes, so a lane drawn again does not count it again.
    rows: Option<usize>,
    /// A file's text as the worker read it; bytes a request carried are
    /// their own text.
    file_text: Option<Arc<ChargedBytes>>,
    /// Whether the file changed since it was read: nothing more is read for
    /// the item unasked, until a reload replaces it.
    pub changed: bool,
    /// For a page of a gallery: every page, and the one shown. Given back
    /// with the item's other charged bytes.
    gallery: Option<(Arc<Gallery>, u8)>,
    /// A Markdown reload keeps the file and selection after the source bytes go.
    origin: Option<(NativePath, ReadPage)>,
    document: Option<kettle_media::PageOf>,
}

/// The Markdown or PDF page to request on a reload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReadPage {
    Gallery(u8),
    Markdown(u8),
    Pdf(u32),
}

impl ReadPage {
    /// The job that reads that page.
    pub(crate) fn job_kind(self) -> JobKind {
        match self {
            Self::Gallery(index) => JobKind::MarkdownDiagrams { index },
            Self::Markdown(index) => JobKind::MarkdownPage { index },
            Self::Pdf(index) => JobKind::PdfPage { index },
        }
    }
}

/// What holds an item's text, if any: the bytes a request carried, or else
/// a file's text.
fn held_text<'a>(
    input: &'a SourceInput,
    file_text: &'a Option<Arc<ChargedBytes>>,
) -> Option<&'a Arc<ChargedBytes>> {
    match (input, file_text) {
        (SourceInput::Bytes(bytes), _) => Some(bytes),
        (_, Some(text)) => Some(text),
        _ => None,
    }
}

/// The display rows `text` has: its lines, a final line break ending the
/// last rather than starting another.
fn display_row_count(text: &str) -> usize {
    text.strip_suffix('\n').unwrap_or(text).split('\n').count()
}

impl ItemSource {
    /// The source of an item rendered by `spec`. `exact_source` is the text
    /// the worker read, kept, charged, for a textual file; dropped when the
    /// account has no room. Markdown pages require a retained snapshot.
    pub(crate) fn new(
        spec: JobSpec,
        digest: Digest,
        textual: bool,
        exact_source: Option<String>,
    ) -> Self {
        let file_text = match (&spec.input, exact_source) {
            (SourceInput::Path { .. }, Some(text)) if textual => {
                ChargedBytes::new(text.into_bytes()).map(Arc::new)
            }
            _ => None,
        };
        let rows = held_text(&spec.input, &file_text)
            .filter(|_| textual)
            .and_then(|text| text.as_str().map(|_| text.line_starts.len() + 1));
        Self {
            spec,
            digest,
            rows,
            file_text,
            changed: false,
            gallery: None,
            origin: None,
            document: None,
        }
    }

    /// The source of a file shown as itself, read from `spec`'s path: no
    /// content was read, so its digest holds only the file's `identity`,
    /// and nothing renders from it but a reload, which reads the file again.
    #[cfg(test)]
    pub(crate) fn undrawn(spec: JobSpec, identity: kettle_media::PathIdentity) -> Self {
        Self {
            spec,
            digest: Digest {
                sha256: [0; 32],
                path_identity: Some(identity),
            },
            rows: None,
            file_text: None,
            changed: false,
            gallery: None,
            origin: None,
            document: None,
        }
    }

    pub(crate) fn checking_file(spec: JobSpec) -> Self {
        Self::new(
            spec,
            Digest {
                sha256: [0; 32],
                path_identity: None,
            },
            false,
            None,
        )
    }

    pub(crate) fn with_pages(mut self, page: Option<kettle_media::PageOf>) -> Self {
        self.document = page;
        self
    }

    // Retain one charged snapshot and digest for all page, canvas and crop
    // requests. Only an explicit reload needs the path again.
    pub(crate) fn with_markdown_page(mut self, page: kettle_media::PageOf) -> Option<Self> {
        let index = u8::try_from(page.index).ok()?;
        self.spec.kind = JobKind::MarkdownPage { index };
        if let SourceInput::Path { path, .. } = &self.spec.input {
            let bytes = self.file_text.take()?;
            self.digest = kettle_media::content_digest(bytes.as_slice(), None).ok()?;
            self.origin = Some((path.clone(), ReadPage::Markdown(index)));
            self.spec.input = SourceInput::Bytes(bytes);
        }
        Some(self.with_pages(Some(page)))
    }

    fn document_page(&self, index: u32) -> Option<ReadPage> {
        if index >= self.document?.count || matches!(self.spec.input, SourceInput::Released) {
            return None;
        }
        Some(match self.spec.kind {
            JobKind::MarkdownPage { .. } => ReadPage::Markdown(index.try_into().ok()?),
            _ => ReadPage::Pdf(index),
        })
    }

    /// Page `index` of `gallery`, the pages a render by `spec` returned or
    /// that were copied together, as an item's source: the page renders as
    /// Mermaid from the bytes kept, on `spec`'s theme, canvas and target.
    /// `None` past the last page.
    pub(crate) fn page(spec: &JobSpec, gallery: Arc<Gallery>, index: u8) -> Option<Self> {
        let origin = match &spec.input {
            SourceInput::Path { path, .. } => Some((path.clone(), ReadPage::Gallery(index))),
            _ => None,
        };
        let mut source = Self {
            spec: spec.clone(),
            digest: Digest {
                sha256: [0; 32],
                path_identity: None,
            },
            rows: None,
            file_text: None,
            changed: false,
            gallery: Some((gallery, index)),
            origin,
            document: None,
        };
        source.select(u32::from(index)).then_some(source)
    }

    /// Show page `index` of the item's gallery: its source, digest and rows
    /// become that page's. Of a document, the page is what renders next.
    /// False, changing nothing, past the last page or once a gallery's pages
    /// are gone.
    pub(crate) fn select(&mut self, index: u32) -> bool {
        if self.document.is_some() {
            let Some(request) = self.document_page(index) else {
                return false;
            };
            self.spec.kind = request.job_kind();
            if let Some(page) = &mut self.document {
                page.index = index;
            }
            if let Some((_, shown)) = &mut self.origin {
                *shown = request;
            }
            return true;
        }
        let Ok(index) = u8::try_from(index) else {
            return false;
        };
        let Some(spec) = self.page_spec(u32::from(index)) else {
            return false;
        };
        let SourceInput::Bytes(bytes) = &spec.input else {
            return false;
        };
        let Ok(digest) = kettle_media::content_digest(bytes.as_slice(), None) else {
            return false;
        };
        self.rows = bytes.as_str().map(|_| bytes.line_starts.len() + 1);
        self.digest = digest;
        self.spec = spec;
        if let Some((_, shown)) = &mut self.gallery {
            *shown = index;
        }
        if let Some((_, page)) = &mut self.origin {
            *page = ReadPage::Gallery(index);
        }
        true
    }

    /// The job that renders page `index` of the item's gallery or document
    /// as it renders now: on its canvas, theme and target. A document's page
    /// reads its source again. `None` past the last page, without pages, or
    /// once a gallery's pages or a document's carried bytes are gone.
    pub(crate) fn page_spec(&self, index: u32) -> Option<JobSpec> {
        if self.document.is_some() {
            return Some(JobSpec {
                kind: self.document_page(index)?.job_kind(),
                ..self.spec.clone()
            });
        }
        let (gallery, _) = self.gallery.as_ref()?;
        let bytes = gallery.page(usize::try_from(index).ok()?)?;
        Some(JobSpec {
            kind: JobKind::Mermaid,
            input: SourceInput::Bytes(Arc::clone(bytes)),
            ..self.spec.clone()
        })
    }

    /// The digest a render of page `index` has: a gallery page's bytes',
    /// which no file can change, or a document's own, which any page read
    /// again has unless the file changed. `None` past the last page, without
    /// pages, or once a gallery's pages are gone.
    pub(crate) fn page_digest(&self, index: u32) -> Option<Digest> {
        if self.document.is_some() {
            self.document_page(index)?;
            return Some(self.digest.clone());
        }
        let (gallery, _) = self.gallery.as_ref()?;
        kettle_media::content_digest(gallery.page(usize::try_from(index).ok()?)?.as_slice(), None)
            .ok()
    }

    /// Whether the item is a page of a PDF or Markdown document.
    pub(crate) fn is_document(&self) -> bool {
        self.document.is_some()
    }

    /// Whether rendering the item again reads its file.
    pub(crate) fn reads_file(&self) -> bool {
        matches!(self.spec.input, SourceInput::Path { .. })
    }

    /// The page shown, from 0, and how many there are: of a gallery whose
    /// pages are still held, or of a document.
    pub(crate) fn shown_page(&self) -> Option<(u32, usize)> {
        if let Some(page) = self.document {
            return Some((page.index, page.count as usize));
        }
        self.gallery
            .as_ref()
            .map(|(gallery, shown)| (u32::from(*shown), gallery.len()))
    }

    /// The file a reload reads again: the one the item was read from, or
    /// the one its gallery was; with the page shown, for a gallery or a
    /// document.
    pub(crate) fn reload_file(&self) -> Option<(&NativePath, Option<ReadPage>)> {
        match (&self.spec.input, &self.origin, self.document) {
            (SourceInput::Path { path, .. }, _, Some(page)) => {
                Some((path, self.document_page(page.index)))
            }
            (SourceInput::Path { path, .. }, _, None) => Some((path, None)),
            (_, Some((path, page)), _) => Some((path, Some(*page))),
            _ => None,
        }
    }

    /// The item's source text exactly as rendered, when it is text and is
    /// still held.
    pub(crate) fn text(&self) -> Option<&str> {
        self.text_backing().and_then(|backing| backing.as_str())
    }

    /// What holds the item's source text, shared, its UTF-8 checked when the
    /// item took it: a copy of it to the clipboard keeps it, charged, rather
    /// than a second copy of the text.
    pub(crate) fn text_backing(&self) -> Option<&Arc<ChargedBytes>> {
        self.rows.and(held_text(&self.spec.input, &self.file_text))
    }

    pub(crate) fn display_rows(
        &self,
        first_row: usize,
        rows: usize,
        first_column: usize,
        columns: usize,
    ) -> Vec<String> {
        let Some(backing) = self.text_backing() else {
            return Vec::new();
        };
        let Some(text) = backing.as_str() else {
            return Vec::new();
        };
        let text = text.strip_suffix('\n').unwrap_or(text);
        let last_row = first_row
            .saturating_add(rows)
            .min(backing.line_starts.len() + 1);
        let lines = (first_row..last_row).map(|row| {
            let start = row
                .checked_sub(1)
                .map_or(0, |previous| backing.line_starts[previous]);
            let end = backing
                .line_starts
                .get(row)
                .map_or(text.len(), |next| next - 1);
            &text[start..end]
        });
        display_lines(lines, first_column, columns)
    }

    /// A small SVG an inline request carried, for tests.
    #[cfg(test)]
    pub(crate) fn sample(svg: &[u8]) -> Self {
        let spec = JobSpec::from_job(Job {
            kind: JobKind::Svg,
            source: Source::Bytes(svg.to_vec()),
            theme: kettle_media::Theme {
                background: [0; 4],
                foreground: [255; 4],
                palette: [[0; 4]; 16],
                accent: [0; 4],
                is_dark: true,
            },
            canvas: Canvas::Theme,
            target: Target {
                width: 1,
                height: 1,
                scale: 1.0,
                crop: None,
            },
            fallback_fonts: Vec::new(),
        })
        .expect("room for a sample");
        let digest = kettle_media::content_digest(svg, None).expect("a small digest");
        Self::new(spec, digest, true, None)
    }

    /// A file `path` the worker read, whose render carried `digest`, for
    /// tests of opening a video, which happens on Unix.
    #[cfg(all(test, unix))]
    pub(crate) fn sample_file(path: &std::path::Path, digest: Digest) -> Self {
        let mut source = Self::sample(b"<svg/>");
        source.spec.kind = JobKind::Auto;
        source.spec.input = SourceInput::Path {
            path: NativePath::from_path(path).expect("a short path"),
            authorization: Authorization::ExternalAttested(kettle_media::ExternalAttested {
                dev: digest.path_identity.map_or(0, |identity| identity.dev),
                ino: digest.path_identity.map_or(0, |identity| identity.ino),
            }),
        };
        source.digest = digest;
        source.rows = None;
        source
    }

    /// How many display rows the source text has: its lines, a final line
    /// break ending the last rather than starting another. None without
    /// text.
    pub(crate) fn text_rows(&self) -> usize {
        self.text_backing().and(self.rows).unwrap_or(0)
    }

    /// Give the charged bytes back to the preview account: what a request
    /// carried, and a file's text. A file stays a path, which costs nothing.
    pub(crate) fn release(&mut self) {
        if matches!(self.spec.input, SourceInput::Bytes(_)) {
            self.spec.input = SourceInput::Released;
        }
        self.file_text = None;
        self.gallery = None;
    }
}

/// Tab stops a source row expands to.
const TAB_STOP: usize = 8;

/// Most bytes a row may hold per column shown, so characters that take no
/// column (combining marks) cannot make a row in view arbitrarily long.
const MAX_ROW_BYTES_PER_COLUMN: usize = 16;

const MAX_ROW_SCAN_BYTES: usize = 64 * 1024;

/// The rows of `text` a lane shows: `rows` lines from `first_row`, each from
/// display column `first_column` and at most `columns` wide. Tabs expand to
/// stops of eight; control, format and bidirectional characters show as
/// U+FFFD, so source text can neither reorder nor hide what is shown; a
/// line's CR is dropped. Each row examines at most 64 KiB, including text
/// before the visible columns.
#[cfg(test)]
fn display_rows(
    text: &str,
    first_row: usize,
    rows: usize,
    first_column: usize,
    columns: usize,
) -> Vec<String> {
    display_lines(
        text.strip_suffix('\n')
            .unwrap_or(text)
            .split('\n')
            .skip(first_row)
            .take(rows),
        first_column,
        columns,
    )
}

fn display_lines<'a>(
    lines: impl Iterator<Item = &'a str>,
    first_column: usize,
    columns: usize,
) -> Vec<String> {
    use unicode_width::UnicodeWidthChar as _;
    lines
        .map(|line| {
            let line = line.strip_suffix('\r').unwrap_or(line);
            let mut row = String::new();
            let (mut column, mut shown) = (0usize, 0usize);
            let mut kept_base = first_column == 0;
            let max_bytes = columns
                .saturating_add(1)
                .saturating_mul(MAX_ROW_BYTES_PER_COLUMN);
            for (byte, c) in line.char_indices() {
                if byte >= MAX_ROW_SCAN_BYTES
                    || shown >= columns
                    || row.len() + c.len_utf8() > max_bytes
                {
                    break;
                }
                let (glyph, width) = match c {
                    '\t' => (' ', TAB_STOP - column % TAB_STOP),
                    c if hidden(c) => ('\u{FFFD}', 1),
                    c => (c, c.width().unwrap_or(0)),
                };
                // A tab's columns are spaces, each its own column.
                let (glyph, repeat, each) = if c == '\t' {
                    (glyph, width, 1)
                } else {
                    (glyph, 1, width)
                };
                for _ in 0..repeat {
                    if each > 0 {
                        kept_base = column >= first_column && shown < columns;
                    } else if !kept_base {
                        continue;
                    }
                    if column >= first_column && shown < columns {
                        row.push(glyph);
                        shown += each;
                    } else if column < first_column {
                        let visible = (column + each)
                            .saturating_sub(first_column)
                            .min(columns - shown);
                        row.extend(std::iter::repeat_n(' ', visible));
                        shown += visible;
                    }
                    column += each;
                }
            }
            row
        })
        .collect()
}

/// Whether `c` would act rather than show: a control character, or one
/// Unicode ignores by default (format, bidirectional, separator, filler and
/// tag characters), which could reorder text or hide text in plain sight.
/// Variation selectors, which only choose a glyph's form, still show.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00AD}'
                | '\u{034F}'
                | '\u{061C}'
                | '\u{115F}'..='\u{1160}'
                | '\u{17B4}'..='\u{17B5}'
                | '\u{180B}'..='\u{180F}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}'
                | '\u{3164}'
                | '\u{FEFF}'
                | '\u{FFA0}'
                | '\u{FFF0}'..='\u{FFFB}'
                | '\u{1BCA0}'..='\u{1BCA3}'
                | '\u{1D173}'..='\u{1D17A}'
                | '\u{E0000}'..='\u{E00FF}'
                | '\u{E01F0}'..='\u{E0FFF}'
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme() -> Theme {
        Theme {
            background: [0; 4],
            foreground: [255; 4],
            palette: [[0; 4]; 16],
            accent: [0; 4],
            is_dark: true,
        }
    }

    /// A native path this platform names, from a Unix one: on Windows the
    /// same path on drive C.
    fn native(path: &str) -> NativePath {
        #[cfg(unix)]
        let bytes = path.as_bytes().to_vec();
        #[cfg(windows)]
        let bytes = format!("C:{}", path.replace('/', "\\"))
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        NativePath::new(bytes).unwrap()
    }

    fn spec(input: Source) -> JobSpec {
        JobSpec::from_job(Job {
            kind: JobKind::Svg,
            source: input,
            theme: theme(),
            canvas: Canvas::White,
            target: Target {
                width: 64,
                height: 32,
                scale: 2.0,
                crop: None,
            },
            fallback_fonts: Vec::new(),
        })
        .expect("room for a few bytes")
    }

    fn digest(bytes: &[u8]) -> Digest {
        kettle_media::content_digest(bytes, None).unwrap()
    }

    /// A spec asks for the same job again: the bytes it carried, or the
    /// file under the authorization it was read with, and every setting.
    #[test]
    fn a_spec_rebuilds_the_job_it_came_from() {
        let svg = b"<svg/>".to_vec();
        let bytes = spec(Source::Bytes(svg.clone()));
        let job = bytes.job().unwrap().job;
        assert_eq!(job.source, Source::Bytes(svg));
        assert_eq!(
            (job.kind, job.canvas, job.target.width, job.target.scale),
            (JobKind::Svg, Canvas::White, 64, 2.0)
        );
        let pulled = Source::user_pull(
            native("/tmp/plot.svg"),
            kettle_media::GuiActionWitness::from_explicit_gui_action(),
        );
        assert_eq!(spec(pulled.clone()).job().unwrap().job.source, pulled);
    }

    /// An item's text is its source exactly as rendered: the bytes a
    /// request carried, or a file's text as the worker read it; never a
    /// raster's, and gone once released, when a carried source cannot be
    /// rendered again but a file can.
    #[test]
    fn an_items_text_is_its_exact_source_until_released() {
        let carried = "<svg>\r\n</svg>";
        let mut inline = ItemSource::new(
            spec(Source::Bytes(carried.as_bytes().to_vec())),
            digest(carried.as_bytes()),
            true,
            Some("ignored: the bytes are the text".into()),
        );
        assert_eq!(inline.text(), Some(carried));
        // A copy shares the bytes the item holds, charged once.
        let SourceInput::Bytes(held) = &inline.spec.input else {
            panic!("carried bytes");
        };
        assert!(Arc::ptr_eq(inline.text_backing().unwrap(), held));
        inline.release();
        assert_eq!(inline.text(), None);
        assert!(matches!(inline.spec.input, SourceInput::Released));
        assert_eq!(
            inline.spec.job().err(),
            Some(FailureCode::WorkerUnavailable)
        );

        let path = native("/tmp/flow.mmd");
        let file_spec = spec(Source::Path {
            path,
            authorization: Authorization::ExternalAttested(kettle_media::ExternalAttested {
                dev: 1,
                ino: 2,
            }),
        });
        let mut file = ItemSource::new(
            file_spec.clone(),
            digest(b"flowchart LR"),
            true,
            Some("flowchart LR\n".into()),
        );
        assert_eq!(file.text(), Some("flowchart LR\n"));
        file.release();
        assert_eq!(file.text(), None);
        assert!(file.spec.job().is_ok(), "a file can be read again");

        let raster = ItemSource::new(file_spec, digest(b"png"), false, None);
        assert_eq!(raster.text(), None);
        let carried_raster = ItemSource::new(
            spec(Source::Bytes(b"BM text".to_vec())),
            digest(b"BM"),
            false,
            None,
        );
        assert_eq!(carried_raster.text(), None, "a raster's bytes are no text");
    }

    /// A gallery holds one to [`MAX_FENCES`] pages.
    #[test]
    fn a_gallery_holds_its_page_limit() {
        let pages = |count: usize| {
            (0..count)
                .map(|n| format!("pie\n  \"{n}\" : 1\n"))
                .collect()
        };
        assert!(Gallery::new(Vec::new()).is_none());
        assert_eq!(Gallery::new(pages(MAX_FENCES)).unwrap().len(), MAX_FENCES);
        assert!(Gallery::new(pages(MAX_FENCES + 1)).is_none());
    }

    /// A page of a gallery is its item's source: it renders as Mermaid from
    /// the bytes kept, which a copy of its source shares, on the job's own
    /// canvas and target; another page takes its place whole, and a page
    /// past the last changes nothing. A gallery read from a file reloads
    /// that file at the page shown, still once its pages are given back.
    #[test]
    fn a_gallery_page_is_its_items_source_until_released() {
        let gallery = Arc::new(
            Gallery::new(vec![
                "flowchart LR\n  A --> B\n".into(),
                "pie\n  \"a\" : 1\n".into(),
            ])
            .unwrap(),
        );
        let path = native("/tmp/plan.md");
        let mut markdown = spec(Source::Path {
            path: path.clone(),
            authorization: Authorization::ExternalAttested(kettle_media::ExternalAttested {
                dev: 1,
                ino: 2,
            }),
        });
        markdown.kind = JobKind::Auto;
        let mut page = ItemSource::page(&markdown, Arc::clone(&gallery), 0).unwrap();
        assert_eq!(page.text(), Some("flowchart LR\n  A --> B\n"));
        assert_eq!(page.text_rows(), 2);
        assert_eq!(page.digest, digest(b"flowchart LR\n  A --> B\n"));
        assert_eq!(page.shown_page(), Some((0, 2)));
        assert_eq!(
            page.reload_file(),
            Some((&path, Some(ReadPage::Gallery(0))))
        );
        assert!(Arc::ptr_eq(
            page.text_backing().unwrap(),
            gallery.page(0).unwrap()
        ));
        let job = page.spec.job().unwrap().job;
        assert_eq!(job.kind, JobKind::Mermaid);
        assert_eq!(
            job.source,
            Source::Bytes(b"flowchart LR\n  A --> B\n".to_vec())
        );
        assert_eq!((job.canvas, job.target.width), (Canvas::White, 64));

        assert!(page.select(1));
        assert_eq!(page.text(), Some("pie\n  \"a\" : 1\n"));
        assert_eq!(page.digest, digest(b"pie\n  \"a\" : 1\n"));
        assert_eq!(page.shown_page(), Some((1, 2)));
        assert_eq!(
            page.reload_file(),
            Some((&path, Some(ReadPage::Gallery(1))))
        );
        assert!(!page.select(2));
        assert_eq!(page.shown_page(), Some((1, 2)));
        assert!(ItemSource::page(&markdown, Arc::clone(&gallery), 2).is_none());
        assert_eq!(
            page.page_spec(0).unwrap().job().unwrap().job.source,
            Source::Bytes(b"flowchart LR\n  A --> B\n".to_vec())
        );

        page.release();
        assert_eq!((page.text(), page.shown_page()), (None, None));
        assert!(!page.select(0));
        assert_eq!(
            page.reload_file(),
            Some((&path, Some(ReadPage::Gallery(1))))
        );

        let copied = ItemSource::page(
            &spec(Source::Bytes(b"flowchart LR\n  A --> B\n".to_vec())),
            gallery,
            0,
        )
        .unwrap();
        assert_eq!(copied.reload_file(), None, "copied pages have no file");
    }

    /// Nothing to keep needs no room in the account.
    #[test]
    fn empty_bytes_need_no_charge() {
        let empty = ChargedBytes::new(Vec::new()).expect("nothing to charge");
        assert_eq!(empty.as_slice(), b"");
        assert_eq!(format!("{empty:?}"), "ChargedBytes(0 bytes)");
    }

    /// A lane shows the rows in view: tabs at stops of eight, CRs dropped,
    /// anything that would act rather than show as U+FFFD, wide characters
    /// two columns, from the first row and column asked for and no wider.
    #[test]
    fn display_rows_show_what_is_in_view_and_nothing_that_acts() {
        let text = "a\tb\r\n\u{202E}evil\u{0007}\n日本x\nlast\n";
        assert_eq!(
            display_rows(text, 0, 10, 0, 80),
            ["a       b", "\u{FFFD}evil\u{FFFD}", "日本x", "last"]
        );
        assert_eq!(display_rows(text, 2, 1, 0, 80), ["日本x"]);
        assert_eq!(display_rows(text, 3, 5, 0, 80), ["last"], "the end ends it");
        assert_eq!(
            display_rows(text, 0, 1, 4, 80),
            ["    b"],
            "from column four"
        );
        assert_eq!(
            display_rows(text, 2, 1, 2, 80),
            ["本x"],
            "past a wide character"
        );
        assert_eq!(display_rows(text, 0, 1, 0, 3), ["a  "], "three columns");
        assert!(display_rows(text, 9, 3, 0, 80).is_empty());
        assert_eq!(display_rows("", 0, 3, 0, 80), [""]);
        // Tag characters can spell text no one sees; they show as U+FFFD.
        // Variation selectors only choose a form, and show.
        assert_eq!(
            display_rows("a\u{E0001}\u{E0068}b\u{034F}c\u{2764}\u{FE0F}", 0, 1, 0, 80),
            ["a\u{FFFD}\u{FFFD}b\u{FFFD}c\u{2764}\u{FE0F}"]
        );
        // Marks that take no column cannot make a row in view long.
        let marks = format!("x{}", "\u{0301}".repeat(100_000));
        let row = &display_rows(&marks, 0, 1, 0, 80)[0];
        assert!(
            row.len() <= 81 * MAX_ROW_BYTES_PER_COLUMN,
            "{} bytes",
            row.len()
        );
    }

    #[test]
    fn scrolling_past_a_base_discards_its_combining_marks() {
        let text = "a\u{0301}b\u{0308}c";
        assert_eq!(
            display_rows(text, 0, 1, 1, 80),
            ["b\u{0308}c"],
            "a clipped base must not leave an orphaned accent"
        );
        assert_eq!(display_rows(text, 0, 1, 0, 80), [text]);
        assert_eq!(display_rows("\u{0301}b", 0, 1, 0, 80), ["\u{0301}b"]);
        assert_eq!(display_rows("\u{65e5}\u{0301}b", 0, 1, 1, 80), [" b"]);
    }

    #[test]
    fn scrolling_into_a_wide_character_preserves_its_visible_spacing() {
        assert_eq!(
            display_rows("ab\u{65e5}x", 0, 1, 3, 2),
            [" x"],
            "text after a clipped wide glyph shifted left"
        );
        assert_eq!(display_rows("ab\u{65e5}x", 0, 1, 3, 1), [" "]);
        assert_eq!(display_rows("ab\u{65e5}x", 0, 1, 4, 2), ["x"]);
    }

    #[test]
    fn display_rows_bounds_work_before_the_visible_column() {
        let text = format!("{}\tx", "\u{0301}".repeat(100_000));
        assert_eq!(display_rows(&text, 0, 1, 1, 80), [""]);
    }

    #[test]
    fn indexed_rows_match_the_source_across_pages_and_release() {
        for text in ["", "\n", "a\n\n", "a\r\nb\nlast", "a\nb\n"] {
            let mut source = ItemSource::sample(text.as_bytes());
            for first in 0..5 {
                for rows in 0..4 {
                    assert_eq!(
                        source.display_rows(first, rows, 0, 80),
                        display_rows(text, first, rows, 0, 80)
                    );
                }
            }
            source.release();
            assert!(source.display_rows(0, 4, 0, 80).is_empty());
        }

        let gallery = Arc::new(Gallery::new(vec!["a\nb\n".into(), "last".into()]).unwrap());
        let mut source = ItemSource::page(&spec(Source::Bytes(Vec::new())), gallery, 0).unwrap();
        assert_eq!(source.display_rows(1, 1, 0, 80), ["b"]);
        assert!(source.select(1));
        assert!(source.display_rows(1, 1, 0, 80).is_empty());
        assert_eq!(source.display_rows(0, 1, 0, 80), ["last"]);
    }

    /// A source's rows are its lines, a final line break ending the last.
    #[test]
    fn text_rows_count_lines_not_a_final_break() {
        let rows = |text: &str| ItemSource::sample(text.as_bytes()).text_rows();
        assert_eq!(rows("<svg/>"), 1);
        assert_eq!(rows("<svg>\n</svg>\n"), 2);
        assert_eq!(rows("<svg>\n\n</svg>"), 3);
        let mut released = ItemSource::sample(b"<svg>\n</svg>");
        released.release();
        assert_eq!(released.text_rows(), 0, "no text, no rows");
        let not_text = ItemSource::sample(b"<svg>\xff</svg>");
        assert_eq!((not_text.text(), not_text.text_rows()), (None, 0));
    }

    #[cfg(unix)]
    #[test]
    fn markdown_pages_and_zoom_share_the_snapshot_until_release() {
        let md = b"# Title\n\nBody text.\n";
        let id = kettle_media::PathIdentity {
            dev: 1,
            ino: 2,
            size: md.len() as u64,
            mtime_seconds: 3,
            mtime_nanos: 4,
        };
        let path_digest = kettle_media::content_digest(md, Some(id)).unwrap();
        let bytes_digest = kettle_media::content_digest(md, None).unwrap();
        let file_spec = spec(Source::Path {
            path: NativePath::from_path(std::path::Path::new("/tmp/doc.md")).unwrap(),
            authorization: Authorization::ExternalAttested(kettle_media::ExternalAttested {
                dev: 1,
                ino: 2,
            }),
        });
        let first = kettle_media::PageOf { index: 0, count: 2 };
        assert!(
            ItemSource::new(file_spec.clone(), path_digest.clone(), true, None)
                .with_markdown_page(first)
                .is_none()
        );
        let mut src = ItemSource::new(
            file_spec,
            path_digest,
            true,
            Some(String::from_utf8(md.to_vec()).unwrap()),
        )
        .with_markdown_page(first)
        .unwrap();
        assert_eq!(src.shown_page(), Some((0, 2)));
        assert_eq!(src.digest, bytes_digest);
        assert_eq!(src.page_digest(1), Some(bytes_digest));
        assert!(!src.reads_file());
        assert!(!src.select(2));
        assert!(src.page_spec(2).is_none());
        let page1 = src.page_spec(1).unwrap();
        assert!(matches!(page1.input, SourceInput::Bytes(_)));
        assert_eq!(page1.kind, JobKind::MarkdownPage { index: 1 });
        assert!(src.select(1));
        assert_eq!(src.shown_page(), Some((1, 2)));
        assert_eq!(
            src.reload_file().map(|(_, page)| page),
            Some(Some(ReadPage::Markdown(1)))
        );
        src.release();
        assert_eq!(src.page_digest(0), None);
        assert!(src.page_spec(0).is_none());
        assert_eq!(src.reload_file().unwrap().1, Some(ReadPage::Markdown(1)));
    }
}
