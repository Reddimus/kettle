//! Per-job outline fonts: the bundled face and explicitly supplied files.
//! No host discovery or library file loader is enabled. Untrusted collection
//! bytes are parsed for one selected face, never by an all-face loader.

use std::collections::{BTreeSet, HashSet};
use std::os::unix::ffi::OsStrExt as _;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use kettle_media::{
    FailureCode, FallbackFont, MAX_FALLBACK_FONT_BYTES, MAX_FALLBACK_FONT_TOTAL_BYTES,
    MAX_FALLBACK_FONTS, MAX_SVG_WORK, MAX_UNCOVERED_SCRIPTS, Warning,
};
use skrifa::raw::{TableProvider as _, types::Tag};
use skrifa::string::StringId;
use skrifa::{FontRef, MetadataProvider as _};
use unicode_script::UnicodeScript as _;
use usvg::fontdb;

const MAX_TABLES: usize = 128;
const MAX_NAME_TABLE_BYTES: usize = 64 * 1024;
const MAX_NAME_RECORDS: usize = 512;
const MAX_NAME_BYTES: usize = 4096;
const MAX_AXES: usize = 64;
const MAX_CMAP_RECORDS: usize = 64;

/// JetBrains Mono (the Nerd Font build Kettle already ships), SIL Open Font
/// License 1.1; see NOTICE.
static BUNDLED: &[u8] =
    include_bytes!("../../../../assets/fonts/JetBrainsMonoNerdFont-Regular.ttf");
static FIRA_REGULAR: &[u8] =
    include_bytes!("../../../../assets/fonts/fira-sans/FiraSans-Regular.ttf");
static FIRA_BOLD: &[u8] = include_bytes!("../../../../assets/fonts/fira-sans/FiraSans-Bold.ttf");
static FIRA_ITALIC: &[u8] =
    include_bytes!("../../../../assets/fonts/fira-sans/FiraSans-Italic.ttf");
static FIRA_BOLD_ITALIC: &[u8] =
    include_bytes!("../../../../assets/fonts/fira-sans/FiraSans-BoldItalic.ttf");

/// The bundled face's database and family name, built once.
pub(crate) fn bundled() -> &'static (Arc<fontdb::Database>, String) {
    static FONTS: OnceLock<(Arc<fontdb::Database>, String)> = OnceLock::new();
    FONTS.get_or_init(|| {
        let mut database = fontdb::Database::new();
        database.load_font_source(fontdb::Source::Binary(Arc::new(BUNDLED)));
        let family = database
            .faces()
            .next()
            .and_then(|face| face.families.first())
            .map(|(name, _)| name.clone())
            .unwrap_or_default();
        database.set_serif_family(family.clone());
        database.set_sans_serif_family(family.clone());
        database.set_monospace_family(family.clone());
        database.set_cursive_family(family.clone());
        database.set_fantasy_family(family.clone());
        (Arc::new(database), family)
    })
}

pub(crate) struct JobFonts {
    pub database: Arc<fontdb::Database>,
    pub family: String,
    primary_ids: Vec<fontdb::ID>,
}

/// Proportional diagram faces, loaded once before Mermaid jobs are accepted.
/// Four matching proportional outlines retain weight/style selection; inline
/// code reuses the existing terminal face for generic monospace.
pub(crate) fn mermaid_bundled() -> &'static (Arc<fontdb::Database>, String) {
    static FONTS: OnceLock<(Arc<fontdb::Database>, String)> = OnceLock::new();
    FONTS.get_or_init(|| {
        let mut database = fontdb::Database::new();
        for bytes in [FIRA_REGULAR, FIRA_BOLD, FIRA_ITALIC, FIRA_BOLD_ITALIC] {
            database.load_font_source(fontdb::Source::Binary(Arc::new(bytes)));
        }
        let family = database
            .faces()
            .next()
            .and_then(|face| face.families.first())
            .map(|(name, _)| name.clone())
            .unwrap_or_default();
        database.set_serif_family(family.clone());
        database.set_sans_serif_family(family.clone());
        database.load_font_source(fontdb::Source::Binary(Arc::new(BUNDLED)));
        database.set_monospace_family(bundled().1.clone());
        database.set_cursive_family(family.clone());
        database.set_fantasy_family(family.clone());
        (Arc::new(database), family)
    })
}

struct FaceMetrics<'a> {
    face: &'a fontdb::FaceInfo,
    map: skrifa::charmap::Charmap<'a>,
    metrics: skrifa::metrics::GlyphMetrics<'a>,
}

impl FaceMetrics<'_> {
    fn advance(&self, c: char) -> Option<f64> {
        let glyph = self.map.map(c).filter(|g| g.to_u32() != 0)?;
        self.metrics.advance_width(glyph).map(f64::from)
    }
}

pub(crate) struct Advances<'a>(Vec<FaceMetrics<'a>>);

impl<'a> Advances<'a> {
    pub(crate) fn new(fonts: &'a JobFonts) -> Result<Self, FailureCode> {
        let mut faces = Vec::new();
        for face in fonts.database.faces() {
            #[allow(
                irrefutable_let_patterns,
                reason = "fontdb file variants depend on feature unification"
            )]
            let fontdb::Source::Binary(bytes) = &face.source else {
                return Err(FailureCode::RenderParse);
            };
            let font = FontRef::from_index(bytes.as_ref().as_ref(), face.index)
                .map_err(|_| FailureCode::RenderParse)?;
            faces.push(FaceMetrics {
                face,
                map: font.charmap(),
                metrics: font.glyph_metrics(
                    skrifa::prelude::Size::new(1.0),
                    skrifa::prelude::LocationRef::default(),
                ),
            });
        }
        Ok(Self(faces))
    }

    pub(crate) fn width(&self, c: char, mono: bool, bold: bool, italic: bool) -> f64 {
        // mermaid_bundled loads four proportional styles, then the terminal face.
        let index = if mono {
            4
        } else {
            usize::from(bold) + 2 * usize::from(italic)
        };
        let base = &self.0[index];
        if let Some(width) = base.advance(c) {
            return width;
        }
        self.0
            .iter()
            .filter_map(|f| Some((face_distance(base.face, f.face), f.advance(c)?)))
            .min_by_key(|(distance, _)| *distance)
            .map_or(1.0, |(_, width)| width)
    }
}

fn face_distance(base: &fontdb::FaceInfo, face: &fontdb::FaceInfo) -> (u8, u16, u16) {
    (
        u8::from(base.style != face.style),
        base.stretch.to_number().abs_diff(face.stretch.to_number()),
        base.weight.0.abs_diff(face.weight.0),
    )
}

pub(crate) fn for_job(entries: &[FallbackFont]) -> Result<JobFonts, FailureCode> {
    with_base(bundled(), entries)
}

pub(crate) fn for_mermaid_job(entries: &[FallbackFont]) -> Result<JobFonts, FailureCode> {
    with_base(mermaid_bundled(), entries)
}

fn with_base(
    (bundled, family): &(Arc<fontdb::Database>, String),
    entries: &[FallbackFont],
) -> Result<JobFonts, FailureCode> {
    if entries.len() > MAX_FALLBACK_FONTS {
        return Err(FailureCode::BadParams);
    }
    let mut database = bundled.clone();
    let primary_ids = bundled.faces().map(|face| face.id).collect::<Vec<_>>();
    if primary_ids.is_empty() {
        return Err(FailureCode::RenderParse);
    }
    let mut total = 0;
    for entry in entries {
        let cap = MAX_FALLBACK_FONT_BYTES.min(MAX_FALLBACK_FONT_TOTAL_BYTES - total);
        let snapshot = crate::source::load_regular_path(
            Path::new(std::ffi::OsStr::from_bytes(entry.path.as_bytes())),
            None,
            cap,
            || {},
        )?;
        let bytes = Arc::new(snapshot.bytes.into_owned());
        total += bytes.len();
        let face = crate::guarded(FailureCode::RenderParse, || {
            selected_face(bytes.clone(), entry.face_index)
        })?;
        Arc::make_mut(&mut database).push_face_info(face);
    }
    Ok(JobFonts {
        database,
        family: family.clone(),
        primary_ids,
    })
}

fn name(
    font: &FontRef<'_>,
    id: StringId,
) -> Result<Option<(String, fontdb::Language)>, FailureCode> {
    let Some(value) = font.localized_strings(id).english_or_first() else {
        return Ok(None);
    };
    let language = match value.language() {
        Some("en" | "en-US") => fontdb::Language::English_UnitedStates,
        _ => fontdb::Language::Unknown,
    };
    let mut text = String::new();
    for c in value.chars() {
        if text.len() + c.len_utf8() > MAX_NAME_BYTES {
            return Err(FailureCode::RenderResource);
        }
        text.push(c);
    }
    if text.is_empty() || text.chars().any(char::is_control) {
        return Err(FailureCode::RenderParse);
    }
    Ok(Some((text, language)))
}

fn selected_face(bytes: Arc<Vec<u8>>, index: u32) -> Result<fontdb::FaceInfo, FailureCode> {
    let font = FontRef::from_index(&bytes, index).map_err(|_| FailureCode::RenderParse)?;
    let records = font.table_directory().table_records();
    if records.len() > MAX_TABLES {
        return Err(FailureCode::RenderResource);
    }
    let mut previous = None;
    for record in records {
        let tag = record.tag();
        // Sorted unique tags keep all parsers on the same table. Reject tag
        // presence, even if malformed data would make table_data return None.
        if previous.is_some_and(|p| p >= tag) {
            return Err(FailureCode::RenderParse);
        }
        previous = Some(tag);
        if [
            b"SVG ", b"COLR", b"CPAL", b"CBDT", b"CBLC", b"sbix", b"EBDT", b"EBLC", b"EBSC",
            b"bdat", b"bloc",
        ]
        .iter()
        .any(|blocked| tag == Tag::new(blocked))
        {
            // usvg parses SVG/color glyphs through a separate default-options
            // path. Only outline glyphs stay inside the document's resolvers.
            return Err(FailureCode::RenderParse);
        }
    }
    let naming = font
        .table_data(Tag::new(b"name"))
        .ok_or(FailureCode::RenderParse)?;
    if naming.len() > MAX_NAME_TABLE_BYTES
        || font
            .name()
            .map_err(|_| FailureCode::RenderParse)?
            .name_record()
            .len()
            > MAX_NAME_RECORDS
        || font.axes().len() > MAX_AXES
    {
        return Err(FailureCode::RenderResource);
    }
    let cmap = font.cmap().map_err(|_| FailureCode::RenderParse)?;
    if cmap.encoding_records().len() > MAX_CMAP_RECORDS
        || font
            .dmap()
            .is_ok_and(|dmap| dmap.encoding_records().len() > MAX_CMAP_RECORDS)
    {
        return Err(FailureCode::RenderResource);
    }
    let units = font
        .head()
        .map_err(|_| FailureCode::RenderParse)?
        .units_per_em();
    if !(16..=16384).contains(&units)
        || font
            .maxp()
            .map_err(|_| FailureCode::RenderParse)?
            .num_glyphs()
            == 0
        || [b"glyf", b"CFF ", b"CFF2"]
            .iter()
            .all(|tag| font.table_data(Tag::new(tag)).is_none())
    {
        return Err(FailureCode::RenderParse);
    }
    font.hmtx().map_err(|_| FailureCode::RenderParse)?;
    let family = match name(&font, StringId::TYPOGRAPHIC_FAMILY_NAME)? {
        Some(value) => value,
        None => name(&font, StringId::FAMILY_NAME)?.ok_or(FailureCode::RenderParse)?,
    };
    let post_script_name = name(&font, StringId::POSTSCRIPT_NAME)?
        .map(|value| value.0)
        .unwrap_or_else(|| family.0.clone());
    let attributes = font.attributes();
    let style = match attributes.style {
        skrifa::attribute::Style::Normal => fontdb::Style::Normal,
        skrifa::attribute::Style::Italic => fontdb::Style::Italic,
        skrifa::attribute::Style::Oblique(_) => fontdb::Style::Oblique,
    };
    let stretch = match font.os2().map(|os2| os2.us_width_class()).unwrap_or(5) {
        1 => fontdb::Stretch::UltraCondensed,
        2 => fontdb::Stretch::ExtraCondensed,
        3 => fontdb::Stretch::Condensed,
        4 => fontdb::Stretch::SemiCondensed,
        6 => fontdb::Stretch::SemiExpanded,
        7 => fontdb::Stretch::Expanded,
        8 => fontdb::Stretch::ExtraExpanded,
        9 => fontdb::Stretch::UltraExpanded,
        _ => fontdb::Stretch::Normal,
    };
    let monospaced = font.post().is_ok_and(|post| post.is_fixed_pitch() != 0);
    Ok(fontdb::FaceInfo {
        id: fontdb::ID::dummy(),
        source: fontdb::Source::Binary(bytes),
        index,
        families: vec![family],
        post_script_name,
        style,
        weight: fontdb::Weight(attributes.weight.value().clamp(1.0, 1000.0) as u16),
        stretch,
        monospaced,
    })
}

pub(crate) fn resolver() -> usvg::FontResolver<'static> {
    usvg::FontResolver {
        select_font: usvg::FontResolver::default_font_selector(),
        select_fallback: Box::new(|c, excluded, database| {
            let base = excluded.first().and_then(|id| database.face(*id));
            database
                .faces()
                .filter(|face| !excluded.contains(&face.id))
                .min_by_key(|face| {
                    let covers = database.with_face_data(face.id, |bytes, index| {
                        FontRef::from_index(bytes, index).ok().is_some_and(|font| {
                            font.charmap()
                                .map(c)
                                .is_some_and(|glyph| glyph.to_u32() != 0)
                        })
                    }) == Some(true);
                    let distance = base
                        .map(|base| face_distance(base, face))
                        .unwrap_or_default();
                    // usvg reshapes the whole run, but asks only about its
                    // first missing character. Try other supplied faces even
                    // when that character is uncovered, so later glyphs can
                    // resolve. Its exclusion list is bounded by the bundled and supplied faces.
                    (u8::from(!covers), distance)
                })
                .map(|face| face.id)
        }),
    }
}

pub(crate) struct Coverage {
    pub scripts: Vec<String>,
    pub warnings: Vec<Warning>,
}

impl JobFonts {
    /// Inspect shaped glyphs, rather than fallback callbacks: usvg can stop
    /// trying fallbacks at the first missing character in a text run.
    pub fn coverage(&self, tree: &usvg::Tree) -> Result<Coverage, FailureCode> {
        let mut groups = vec![tree.root()];
        groups.extend(tree.patterns().iter().map(|pattern| pattern.root()));
        groups.extend(tree.clip_paths().iter().map(|clip| clip.root()));
        groups.extend(tree.masks().iter().map(|mask| mask.root()));
        for filter in tree.filters() {
            for primitive in filter.primitives() {
                if let usvg::filter::Kind::Image(image) = primitive.kind() {
                    groups.push(image.root());
                }
            }
        }
        let mut seen = HashSet::new();
        let mut steps = 0_u64;
        let mut scripts = BTreeSet::new();
        let mut fallback = false;
        let mut missing = false;
        while let Some(group) = groups.pop() {
            if !seen.insert(std::ptr::from_ref(group)) {
                continue;
            }
            for node in group.children() {
                steps += 1;
                if steps > MAX_SVG_WORK {
                    return Err(FailureCode::RenderResource);
                }
                match node {
                    usvg::Node::Group(group) => groups.push(group),
                    usvg::Node::Text(text) => {
                        for span in text.layouted() {
                            if !span.visible || (span.fill.is_none() && span.stroke.is_none()) {
                                continue;
                            }
                            for glyph in &span.positioned_glyphs {
                                steps += 1;
                                if steps > MAX_SVG_WORK {
                                    return Err(FailureCode::RenderResource);
                                }
                                if glyph.id.0 != 0 {
                                    fallback |= !self.primary_ids.contains(&glyph.font);
                                    continue;
                                }
                                for c in glyph.text.chars() {
                                    steps += 1;
                                    if steps > MAX_SVG_WORK {
                                        return Err(FailureCode::RenderResource);
                                    }
                                    if c.is_control() || c.is_whitespace() {
                                        continue;
                                    }
                                    missing = true;
                                    scripts.insert(c.script().full_name());
                                    if scripts.len() > MAX_UNCOVERED_SCRIPTS {
                                        return Err(FailureCode::RenderResource);
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        let mut warnings = Vec::new();
        if missing {
            warnings.push(Warning::MissingGlyphs);
        }
        if fallback {
            warnings.push(Warning::FontFallback);
        }
        Ok(Coverage {
            scripts: scripts.into_iter().map(str::to_owned).collect(),
            warnings,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_bundled_face_is_loaded() {
        let (database, family) = bundled();
        assert_eq!(database.len(), 1);
        assert!(!family.is_empty());
        // Any family, generic or named, resolves to that face.
        for families in [
            &[fontdb::Family::Name("Arial")][..],
            &[fontdb::Family::SansSerif],
            &[fontdb::Family::Serif],
            &[fontdb::Family::Monospace],
        ] {
            let query = fontdb::Query {
                families,
                ..fontdb::Query::default()
            };
            let fallback = [families, &[fontdb::Family::Serif]].concat();
            let id = database
                .query(&query)
                .or_else(|| {
                    database.query(&fontdb::Query {
                        families: &fallback,
                        ..fontdb::Query::default()
                    })
                })
                .unwrap();
            assert_eq!(Some(id), database.faces().next().map(|face| face.id));
        }
    }

    #[test]
    fn diagram_generic_monospace_selects_the_existing_bundled_terminal_family() {
        let fonts = for_mermaid_job(&[]).unwrap();
        let code = fonts
            .database
            .query(&fontdb::Query {
                families: &[fontdb::Family::Monospace],
                ..fontdb::Query::default()
            })
            .unwrap();
        let prose = fonts
            .database
            .query(&fontdb::Query {
                families: &[fontdb::Family::SansSerif],
                ..fontdb::Query::default()
            })
            .unwrap();
        assert_ne!(code, prose);
        let face = fonts.database.face(code).unwrap();
        assert_eq!(face.families.first().unwrap().0, bundled().1);
        assert!(fonts.primary_ids.contains(&code));
        assert_eq!(
            fonts
                .database
                .face(prose)
                .unwrap()
                .families
                .first()
                .unwrap()
                .0,
            "Fira Sans"
        );
        assert_eq!(for_job(&[]).unwrap().database.len(), 1);
    }

    #[test]
    fn diagram_font_weights_and_styles_select_distinct_bundled_faces() {
        let fonts = for_mermaid_job(&[]).unwrap();
        assert_eq!(fonts.database.len(), 5);
        assert_eq!(fonts.family, "Fira Sans");
        let mut ids = HashSet::new();
        for (weight, style) in [
            (fontdb::Weight::NORMAL, fontdb::Style::Normal),
            (fontdb::Weight::BOLD, fontdb::Style::Normal),
            (fontdb::Weight::NORMAL, fontdb::Style::Italic),
            (fontdb::Weight::BOLD, fontdb::Style::Italic),
        ] {
            let id = fonts
                .database
                .query(&fontdb::Query {
                    families: &[fontdb::Family::Name(&fonts.family)],
                    weight,
                    style,
                    ..fontdb::Query::default()
                })
                .unwrap();
            let face = fonts.database.face(id).unwrap();
            assert_eq!(face.weight, weight);
            assert_eq!(face.style, style);
            assert!(fonts.primary_ids.contains(&id));
            assert!(ids.insert(id));
        }
        assert_eq!(for_job(&[]).unwrap().database.len(), 1);
    }

    #[test]
    fn bundled_diagram_styles_are_not_reported_as_font_fallbacks() {
        let fonts = for_mermaid_job(&[]).unwrap();
        for attributes in [
            "",
            "font-weight='bold'",
            "font-style='italic'",
            "font-weight='bold' font-style='italic'",
        ] {
            let svg = format!(
                "<svg xmlns='http://www.w3.org/2000/svg' width='200' height='40'><text x='0' y='24' {attributes}>Style AV ffi</text></svg>"
            );
            let tree = usvg::Tree::from_str(&svg, &super::super::options(&fonts)).unwrap();
            let coverage = fonts.coverage(&tree).unwrap();
            assert!(coverage.scripts.is_empty());
            assert!(!coverage.warnings.contains(&Warning::FontFallback));
            assert!(!coverage.warnings.contains(&Warning::MissingGlyphs));
        }
    }

    #[test]
    fn fallback_without_a_base_face_is_bounded_and_does_not_panic() {
        let mut database = bundled().0.clone();
        let id = (resolver().select_fallback)('A', &[], &mut database).unwrap();
        assert_eq!(id, database.faces().next().unwrap().id);
        assert!((resolver().select_fallback)('A', &[id], &mut database).is_none());
        assert_eq!(database.len(), 1);
    }
}
