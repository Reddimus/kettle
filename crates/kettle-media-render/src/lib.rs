#![forbid(unsafe_code)]
//! The media worker's renderer: one job in, straight RGBA or a fixed failure
//! out, in safe code. It runs only inside `kettle-media-worker`, under that
//! process's resource limits and the client's deadlines and memory limit;
//! nothing here trusts those to be the only bound, so every size is checked
//! before the work it would cost.
//!
//! Raster, SVG, Mermaid, Markdown and PDF page jobs are
//! rendered, and Auto jobs, which are classified by their bytes as one of
//! those. GIF, APNG and animated WebP play from a raster sheet or supply
//! sampled video stills. A video's
//! frames come from a decoder the worker holds, which this lays out
//! ([`stills`]). A video's cached thumbnail renders as a raster once it is
//! shown to be that video's (`thumbnail`). VideoProbe answers
//! `UnsupportedMedia`, and on Windows, where no worker runs, every job
//! answers `UnsupportedPlatform`.

use kettle_media::{FailureCode, Job, MediaKind, Rendered};

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod animation;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod auto;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod container;
#[cfg(all(
    any(target_os = "macos", target_os = "linux"),
    any(test, feature = "fuzzing")
))]
pub mod fuzzing;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod markdown;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod mermaid;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod pdf;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod raster;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod source;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod still;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod stills;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod svg;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod thumbnail;

/// Run `work`, answering a panic inside it with `failure`. The decoders and
/// renderers this calls may panic on input that admission did not foresee;
/// where the build unwinds (tests, and the worker's own `media-worker`
/// profile) that is a fixed failure, and where it does not, the worker
/// process is the boundary instead. Only library calls are guarded, so a
/// panic in this crate's own checks still shows up in its tests.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn guarded<T>(
    failure: FailureCode,
    work: impl FnOnce() -> Result<T, FailureCode>,
) -> Result<T, FailureCode> {
    #[cfg(any(test, feature = "fuzzing"))]
    let _guard = fuzzing::Guard::enter();
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or(Err(failure))
}

/// Build what every job shares (the bundled font database) ahead of any job,
/// so a worker does it before it reports Ready rather than inside a job's
/// deadline.
pub fn prepare() {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    svg::prepare();
}

/// What the worker lends a render beyond its job.
#[derive(Clone, Copy, Default)]
pub struct Means<'a> {
    /// Takes a video container's stills; without one they are
    /// `BackendUnavailable`. The renderer starts no process.
    pub decoder: Option<&'a dyn kettle_media::video::VideoDecoder>,
    /// Whether this process is confined to what the job needs. A PDF, which
    /// a parser younger than the rest reads in this process, renders only
    /// then; unconfined it is `SandboxUnavailable`.
    pub confined: bool,
}

/// Render one job. This and [`render_with_kind`] are for tests and the
/// fuzzer, which read no user's file: they render as a confined worker
/// without a video decoder would.
pub fn render(job: &Job) -> Result<Rendered, FailureCode> {
    render_with_kind(job, |_| {}).map(|(_, rendered)| rendered)
}

/// Render one job and say what it turned out to be. `on_kind` hears the kind
/// once it is known and before it is decoded or rendered: at once for an
/// explicit kind, and after classification for an Auto job, so the worker
/// can narrow its deadline to that kind's. A HEIF or AVIF still is the
/// exception: its kind is in the result alone, so its decoder keeps an Auto
/// job's longer deadline rather than a raster's.
pub fn render_with_kind(
    job: &Job,
    on_kind: impl FnMut(MediaKind),
) -> Result<(MediaKind, Rendered), FailureCode> {
    render_with(
        job,
        on_kind,
        Means {
            decoder: None,
            confined: true,
        },
    )
}

/// Render one job as [`render_with_kind`] does, with what the worker lends.
pub fn render_with(
    job: &Job,
    mut on_kind: impl FnMut(MediaKind),
    means: Means<'_>,
) -> Result<(MediaKind, Rendered), FailureCode> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use kettle_media::JobKind;
        job.target.validate().map_err(|_| FailureCode::BadParams)?;
        match job.kind {
            JobKind::Auto => auto::render(job, &mut on_kind, means),
            JobKind::Raster => {
                on_kind(MediaKind::Raster);
                raster::render(job).map(|rendered| (MediaKind::Raster, rendered))
            }
            JobKind::Animation => {
                on_kind(MediaKind::Raster);
                animation::render(job).map(|rendered| (MediaKind::Raster, rendered))
            }
            JobKind::Svg => {
                on_kind(MediaKind::Svg);
                svg::render(job).map(|rendered| (MediaKind::Svg, rendered))
            }
            JobKind::Mermaid => {
                on_kind(MediaKind::Mermaid);
                mermaid::render(job).map(|rendered| (MediaKind::Mermaid, rendered))
            }
            JobKind::MarkdownDiagrams { index } | JobKind::MarkdownPage { index } => {
                on_kind(MediaKind::Markdown);
                markdown::render(job, index).map(|rendered| (MediaKind::Markdown, rendered))
            }
            JobKind::VideoStills(stills) => {
                stills::render(job, &stills, &mut on_kind, means.decoder)
                    .map(|rendered| (MediaKind::Video, rendered))
            }
            JobKind::PdfPage { index } => {
                on_kind(MediaKind::Pdf);
                pdf::render(job, index, means.confined).map(|rendered| (MediaKind::Pdf, rendered))
            }
            JobKind::VideoProbe => Err(FailureCode::UnsupportedMedia),
            JobKind::CachedThumbnail(of) => {
                on_kind(MediaKind::Raster);
                thumbnail::render(job, of).map(|rendered| (MediaKind::Raster, rendered))
            }
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (job, &mut on_kind, means);
        Err(FailureCode::UnsupportedPlatform)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use kettle_test_support::{code_only, production_source};

    const GUARDED: &[(&str, &str)] = &[
        ("animation.rs", include_str!("animation.rs")),
        ("auto.rs", include_str!("auto.rs")),
        ("container.rs", include_str!("container.rs")),
        ("lib.rs", include_str!("lib.rs")),
        ("markdown.rs", include_str!("markdown.rs")),
        ("markdown/layout.rs", include_str!("markdown/layout.rs")),
        ("mermaid.rs", include_str!("mermaid.rs")),
        ("mermaid/contrast.rs", include_str!("mermaid/contrast.rs")),
        ("pdf.rs", include_str!("pdf.rs")),
        ("raster.rs", include_str!("raster.rs")),
        ("source.rs", include_str!("source.rs")),
        ("still.rs", include_str!("still.rs")),
        ("stills.rs", include_str!("stills.rs")),
        ("svg/css.rs", include_str!("svg/css.rs")),
        ("svg/fonts.rs", include_str!("svg/fonts.rs")),
        ("svg/generated_css.rs", include_str!("svg/generated_css.rs")),
        ("svg/layers.rs", include_str!("svg/layers.rs")),
        ("svg/mod.rs", include_str!("svg/mod.rs")),
        ("svg/sanitize.rs", include_str!("svg/sanitize.rs")),
        ("svg/structure.rs", include_str!("svg/structure.rs")),
        ("svg/text_cache.rs", include_str!("svg/text_cache.rs")),
        ("svg/text_host.rs", include_str!("svg/text_host.rs")),
        ("svg/text_metrics.rs", include_str!("svg/text_metrics.rs")),
        ("svg/text_rows.rs", include_str!("svg/text_rows.rs")),
        ("svg/text_wrap.rs", include_str!("svg/text_wrap.rs")),
        ("thumbnail.rs", include_str!("thumbnail.rs")),
    ];

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn a_guarded_panic_is_its_failure() {
        use kettle_media::FailureCode;
        assert_eq!(
            super::guarded::<()>(FailureCode::RenderParse, || panic!("a decoder's bug")),
            Err(FailureCode::RenderParse)
        );
        assert_eq!(
            super::guarded(FailureCode::RenderParse, || Err::<(), _>(
                FailureCode::TooLarge
            )),
            Err(FailureCode::TooLarge)
        );
        assert_eq!(super::guarded(FailureCode::RenderParse, || Ok(7)), Ok(7));
    }

    /// The renderer reads its source and writes nothing: no file creation,
    /// write, rename, removal or permission change anywhere in its code.
    #[test]
    fn media_loader_never_writes() {
        for &(name, source) in GUARDED {
            let code = code_only(&production_source(source));
            for forbidden in [
                "File::create",
                "fs::write",
                "fs::remove",
                "fs::rename",
                "fs::create_dir",
                "fs::copy",
                "set_permissions",
                ".write(true)",
                ".append(true)",
                ".create(true)",
                ".truncate(true)",
                "OpenOptions::new().write",
                "std::process",
                "std::net",
                "std::env",
            ] {
                assert!(!code.contains(forbidden), "{name} uses {forbidden}");
            }
        }
    }

    #[test]
    fn media_loader_guard_lists_every_module() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut pending = vec![root.clone()];
        let mut missing = Vec::new();
        while let Some(dir) = pending.pop() {
            for entry in std::fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                let relative = path.strip_prefix(&root).unwrap();
                if entry.file_type().unwrap().is_dir() {
                    if entry.file_name() != "tests" {
                        pending.push(path);
                    }
                } else if path.extension().is_some_and(|ext| ext == "rs")
                    && entry.file_name() != "tests.rs"
                    && relative != Path::new("fuzzing.rs")
                    && !GUARDED.iter().any(|(name, _)| Path::new(name) == relative)
                {
                    missing.push(relative.display().to_string());
                }
            }
        }
        missing.sort_unstable();
        assert!(
            missing.is_empty(),
            "unguarded modules: {}",
            missing.join(", ")
        );
    }
}
