#![forbid(unsafe_code)]
//! Bounded media data and deterministic frames. This crate opens no files and starts no process
//! itself: the [`client`] reaches the filesystem and the worker only through a platform its
//! caller supplies.
//! External requests cannot express GUI-only path authorization. See [`GuiActionWitness`].

pub mod audio;
pub mod client;
mod digest;
#[cfg(any(test, feature = "fuzzing"))]
pub mod fuzzing;
mod lifecycle;
pub mod pcm;
#[cfg(any(test, target_os = "linux"))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod pcm_client;
pub mod session;
pub mod video;
pub mod wire;
pub use digest::{content_digest, content_digest_read};

use std::time::Duration;

/// Native path bytes, including the Windows UTF-16LE encoding when applicable.
pub const MAX_PATH_BYTES: usize = 4 * 1024;
/// Mermaid input is refused above this limit, never truncated.
pub const MAX_MERMAID_BYTES: usize = 64 * 1024;
/// SVG input limit, before parsing or post-processing.
pub const MAX_SVG_BYTES: usize = 2 * 1024 * 1024;
/// Encoded raster input limit.
pub const MAX_RASTER_BYTES: usize = 32 * 1024 * 1024;
/// Maximum frames in one animated raster.
pub const MAX_ANIMATION_FRAMES: usize = 120;
/// Maximum side of an animation sheet, in pixels.
pub const MAX_ANIMATION_EDGE: u32 = 2048;
/// Straight RGBA storage limit for the entire animation sheet.
pub const MAX_ANIMATION_BYTES: usize = 16 * 1024 * 1024;
/// PDF input limit: a document is read whole before a page renders. Peak
/// memory on a corpus stays far inside the worker's group budget at this
/// size.
pub const MAX_PDF_BYTES: usize = 64 * 1024 * 1024;
/// Decoded raster dimension limit per side.
pub const MAX_DECODED_EDGE: u32 = 8192;
/// Decoded raster RGBA storage limit.
pub const MAX_DECODED_BYTES: usize = 64 * 1024 * 1024;
/// Rendered dimension limit per side. P2 also checks the device and preview account.
pub const MAX_RENDERED_EDGE: u32 = 4096;
/// Straight RGBA result limit.
pub const MAX_RENDERED_BYTES: usize = 64 * 1024 * 1024;
/// An SVG result's edge limit, tighter than the general one: the image is
/// fitted within the target and then within this and `MAX_SVG_RENDERED_PIXELS`.
pub const MAX_SVG_RENDERED_EDGE: u32 = 1024;
/// An SVG result's pixel limit.
pub const MAX_SVG_RENDERED_PIXELS: u64 = 1024 * 1024;
/// The pixels an SVG render may allocate for layers, filter results, masks,
/// clips and pattern tiles together, counted per use before any is allocated.
pub const MAX_SVG_LAYER_PIXELS: u64 = 4 * 1024 * 1024;
/// Elements an SVG document may hold.
pub const MAX_SVG_ELEMENTS: usize = 125_000;
/// Element nesting an SVG document may have, references followed.
pub const MAX_SVG_DEPTH: usize = 256;
/// An SVG document's work with references expanded: elements, path and
/// point numbers and text characters, each counted once per use.
pub const MAX_SVG_WORK: u64 = 1_000_000;
/// Whole Markdown input limit.
pub const MAX_MARKDOWN_BYTES: usize = 1024 * 1024;
/// Maximum Markdown pages or diagram fences.
pub const MAX_FENCES: usize = 32;
/// Maximum bytes in each saved fence.
pub const MAX_FENCE_BYTES: usize = 64 * 1024;
/// Maximum fallback path/face pairs.
pub const MAX_FALLBACK_FONTS: usize = 8;
/// Maximum bytes held for one explicitly supplied fallback font file.
pub const MAX_FALLBACK_FONT_BYTES: usize = 32 * 1024 * 1024;
/// Maximum bytes held for all fallback font files in one job.
pub const MAX_FALLBACK_FONT_TOTAL_BYTES: usize = 128 * 1024 * 1024;
/// Display text line limit in UTF-8 bytes.
pub const MAX_SOURCE_LINE_BYTES: usize = 4 * 1024;
/// Display text line count limit.
pub const MAX_SOURCE_LINES: usize = 2000;
/// Video still count limit from Appendix A.3.
pub const MAX_VIDEO_STILLS: u8 = 16;
/// Largest still edge a worker job may ask for: a lane's poster or sheet,
/// past what a model may ask for.
pub const MAX_VIDEO_JOB_EDGE: u32 = 4096;
/// Largest picture side a video may report.
pub const MAX_VIDEO_SIDE: u32 = 16384;
/// Longest duration a video may report, in milliseconds: about a year.
pub const MAX_VIDEO_DURATION_MS: u64 = 366 * 24 * 60 * 60 * 1000;
/// Highest frame rate a video may report, in frames per thousand seconds.
pub const MAX_VIDEO_FPS_MILLI: u32 = 1_000_000;
/// P1 bounded metadata choices. The plan does not specify script count or name length.
pub const MAX_UNCOVERED_SCRIPTS: usize = 32;
/// UTF-8 bytes per uncovered Unicode script name.
pub const MAX_SCRIPT_BYTES: usize = 64;
/// Maximum fixed warning codes in a reply.
pub const MAX_WARNINGS: usize = 16;
/// Bounded version text, normally `env!("CARGO_PKG_VERSION")`.
pub const MAX_VERSION_BYTES: usize = 64;
/// Hex digest of the source a binary was built from, up to 256 bits.
pub const MAX_SOURCE_HASH_BYTES: usize = 64;
/// No version negotiation. A header skew requires restart.
pub const PROTOCOL_VERSION: u16 = 10;
/// Longest textual source a reply returns as it was read: the SVG input
/// cap, the largest textual kind's.
pub const MAX_EXACT_SOURCE_BYTES: usize = MAX_SVG_BYTES;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValidationError {
    TooLarge,
    BadParams,
    InvalidPath,
    IndexOutOfRange,
    InvalidUtf8,
}

impl std::fmt::Display for ValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::TooLarge => "media limit exceeded",
            Self::BadParams => "invalid media parameters",
            Self::InvalidPath => "invalid native path",
            Self::IndexOutOfRange => "diagram index out of range",
            Self::InvalidUtf8 => "invalid UTF-8",
        })
    }
}
impl std::error::Error for ValidationError {}

pub(crate) fn cap(n: usize, max: usize) -> Result<(), ValidationError> {
    if n > max {
        Err(ValidationError::TooLarge)
    } else {
        Ok(())
    }
}

/// Checked RGBA size; use before decoder allocation or GPU upload.
pub fn rgba_len(w: u32, h: u32, edge: u32, bytes: usize) -> Result<usize, ValidationError> {
    if w == 0 || h == 0 || w > edge || h > edge {
        return Err(ValidationError::BadParams);
    }
    let n = usize::try_from(w)
        .ok()
        .and_then(|w| usize::try_from(h).ok().and_then(|h| w.checked_mul(h)))
        .and_then(|n| n.checked_mul(4))
        .ok_or(ValidationError::TooLarge)?;
    cap(n, bytes)?;
    Ok(n)
}

/// Absolute native path: raw bytes on Unix, little-endian UTF-16 code units on Windows.
/// No normalization, lossy conversion, filesystem access or attestation occurs here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativePath(Vec<u8>);
impl NativePath {
    /// `path` in the platform's native encoding (its bytes on Unix, UTF-16LE
    /// on Windows), checked as [`NativePath::new`] checks it.
    pub fn from_path(path: &std::path::Path) -> Result<Self, ValidationError> {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt as _;
            Self::new(path.as_os_str().as_bytes().to_vec())
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt as _;
            Self::new(
                path.as_os_str()
                    .encode_wide()
                    .flat_map(u16::to_le_bytes)
                    .collect(),
            )
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = path;
            Err(ValidationError::InvalidPath)
        }
    }

    pub fn new(bytes: Vec<u8>) -> Result<Self, ValidationError> {
        validate_path(&bytes)?;
        Ok(Self(bytes))
    }
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
    /// A display-only basename. Lossy conversion never changes the native
    /// path used by the worker and performs no filesystem access.
    pub fn file_name_lossy(&self) -> Option<String> {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt as _;
            std::path::Path::new(std::ffi::OsStr::from_bytes(self.as_bytes()))
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStringExt as _;
            let units: Vec<u16> = self
                .as_bytes()
                .as_chunks::<2>()
                .0
                .iter()
                .map(|unit| u16::from_le_bytes(*unit))
                .collect();
            std::path::PathBuf::from(std::ffi::OsString::from_wide(&units))
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        }
        #[cfg(not(any(unix, windows)))]
        {
            None
        }
    }
}
pub(crate) fn validate_path(bytes: &[u8]) -> Result<(), ValidationError> {
    cap(bytes.len(), MAX_PATH_BYTES)?;
    #[cfg(unix)]
    if bytes.first() != Some(&b'/') || bytes.contains(&0) {
        return Err(ValidationError::InvalidPath);
    }
    #[cfg(windows)]
    validate_windows_path(bytes)?;
    #[cfg(not(any(unix, windows)))]
    return Err(ValidationError::InvalidPath);
    Ok(())
}

// Also compiled in unit tests so native UTF-16 syntax has portable coverage.
#[cfg(any(windows, test))]
fn validate_windows_path(bytes: &[u8]) -> Result<(), ValidationError> {
    cap(bytes.len(), MAX_PATH_BYTES)?;
    let (units, remainder) = bytes.as_chunks::<2>();
    if !remainder.is_empty() || units.is_empty() || units.contains(&[0, 0]) {
        return Err(ValidationError::InvalidPath);
    }
    let unit = |i: usize| u16::from_le_bytes(units[i]);
    let separator = |u: u16| u == 92 || u == 47;
    let n = units.len();
    let drive = n >= 3
        && ((65..=90).contains(&unit(0)) || (97..=122).contains(&unit(0)))
        && unit(1) == 58
        && separator(unit(2));
    // A complete UNC prefix requires both a server and a share. A lone root or
    // drive-relative spelling must not depend on the worker's ambient cwd.
    let unc = if n > 2 && separator(unit(0)) && separator(unit(1)) && !separator(unit(2)) {
        if let Some(end) = (2..n).find(|&i| separator(unit(i))) {
            let share = end.checked_add(1).ok_or(ValidationError::InvalidPath)?;
            share < n && !separator(unit(share))
        } else {
            false
        }
    } else {
        false
    };
    if !drive && !unc {
        return Err(ValidationError::InvalidPath);
    }
    Ok(())
}

#[cfg(test)]
mod native_path_tests {
    use super::*;
    fn wide(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }
    #[test]
    fn display_basename_preserves_unicode_and_never_exposes_parent_directories() {
        let base = if cfg!(windows) { "C:\\media" } else { "/media" };
        let path =
            NativePath::from_path(&std::path::Path::new(base).join("caf\u{e9}.svg")).unwrap();
        assert_eq!(path.file_name_lossy().as_deref(), Some("caf\u{e9}.svg"));
        let root = if cfg!(windows) { "C:\\" } else { "/" };
        assert_eq!(
            NativePath::from_path(std::path::Path::new(root))
                .unwrap()
                .file_name_lossy(),
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn display_basename_does_not_modify_non_utf8_native_bytes() {
        let bytes = b"/media/diagram-\xff.svg".to_vec();
        let path = NativePath::new(bytes.clone()).unwrap();
        assert_eq!(
            path.file_name_lossy().as_deref(),
            Some("diagram-\u{fffd}.svg")
        );
        assert_eq!(path.as_bytes(), bytes);
    }

    #[cfg(windows)]
    #[test]
    fn display_basename_does_not_modify_unpaired_native_surrogates() {
        let mut bytes = wide("C:\\media\\diagram-");
        bytes.extend(0xd800u16.to_le_bytes());
        bytes.extend(wide(".svg"));
        let path = NativePath::new(bytes.clone()).unwrap();
        assert_eq!(
            path.file_name_lossy().as_deref(),
            Some("diagram-\u{fffd}.svg")
        );
        assert_eq!(path.as_bytes(), bytes);
    }

    #[test]
    fn from_path_is_the_native_encoding() {
        let path = if cfg!(windows) {
            "C:\\media\\caf\u{e9}.svg"
        } else {
            "/media/caf\u{e9}.svg"
        };
        let native = if cfg!(windows) {
            wide(path)
        } else {
            path.as_bytes().to_vec()
        };
        assert_eq!(
            NativePath::from_path(std::path::Path::new(path))
                .unwrap()
                .as_bytes(),
            native
        );
    }

    #[test]
    fn windows_absolute_syntax_without_lossy_conversion() {
        for s in [
            "C:\\media",
            "C:/media",
            "\\\\server\\share\\file",
            "//server/share",
            "\\\\?\\C:\\media",
        ] {
            assert!(validate_windows_path(&wide(s)).is_ok(), "{s}");
        }
        for s in [
            "media",
            "C:media",
            "\\media",
            "\\\\server",
            "\\\\server\\",
            "\\\\server\\\\share",
            "C:\\bad\0path",
        ] {
            assert!(validate_windows_path(&wide(s)).is_err(), "{s}");
        }
        assert!(validate_windows_path(&[1]).is_err());
        assert!(validate_windows_path(&vec![1; MAX_PATH_BYTES + 2]).is_err());
        // Native Windows paths can contain unpaired surrogates; preserve them.
        let mut path = wide("C:\\");
        path.extend(0xd800u16.to_le_bytes());
        assert!(validate_windows_path(&path).is_ok());
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExternalAttested {
    pub dev: u64,
    pub ino: u64,
}

/// Explicit trust declaration for a GUI event handler. Only kettle-ui should call
/// `from_explicit_gui_action` after a file picker, drop, or preview click. This is
/// an API trust boundary, not runtime caller authentication. Never call it from ctl/MCP.
/// No wire decoder can produce this witness.
///
/// ```compile_fail
/// use kettle_media::UserPull;
/// let authorization = UserPull { _private: () };
/// ```
/// ```compile_fail
/// use kettle_media::ExternalSource;
/// let source = ExternalSource::UserPull;
/// ```
#[derive(Debug)]
pub struct GuiActionWitness {
    _private: (),
}
impl GuiActionWitness {
    pub fn from_explicit_gui_action() -> Self {
        Self { _private: () }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserPull {
    _private: (),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Authorization {
    ExternalAttested(ExternalAttested),
    UserPull(UserPull),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Bytes(Vec<u8>),
    Path {
        path: NativePath,
        authorization: Authorization,
    },
}
impl Source {
    pub fn user_pull(path: NativePath, _action: GuiActionWitness) -> Self {
        Self::Path {
            path,
            authorization: Authorization::UserPull(UserPull { _private: () }),
        }
    }
}
/// ctl/MCP input has no UserPull variant, even when decoded from hostile frames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExternalSource {
    Bytes(Vec<u8>),
    Path {
        path: NativePath,
        attestation: ExternalAttested,
    },
}
impl From<ExternalSource> for Source {
    fn from(s: ExternalSource) -> Self {
        match s {
            ExternalSource::Bytes(b) => Self::Bytes(b),
            ExternalSource::Path { path, attestation } => Self::Path {
                path,
                authorization: Authorization::ExternalAttested(attestation),
            },
        }
    }
}
/// How a stills job lays its frames out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StillsLayout {
    /// One frame, alone.
    Poster,
    /// A grid `cols` frames wide, as many rows as the frames need, each
    /// frame labeled with the time it shows when `labels`.
    Sheet { cols: u8, labels: bool },
}

/// Frames of a video or an animation: `count` evenly across the window from
/// `start_s` to `end_s` (the end when `None`), or the one at `at_s`, laid
/// out as `layout` within `max_edge` on a side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VideoStills {
    pub count: u8,
    pub max_edge: u32,
    pub start_s: f64,
    pub end_s: Option<f64>,
    pub at_s: Option<f64>,
    pub layout: StillsLayout,
}
impl VideoStills {
    pub fn validate(&self) -> Result<(), ValidationError> {
        let layout = match self.layout {
            StillsLayout::Poster => self.count == 1,
            StillsLayout::Sheet { cols, .. } => cols >= 1 && cols <= self.count,
        };
        if self.count == 0
            || self.count > MAX_VIDEO_STILLS
            || !layout
            || self.max_edge == 0
            || self.max_edge > MAX_VIDEO_JOB_EDGE
            || !self.start_s.is_finite()
            || self.start_s < 0.0
            || self
                .end_s
                .is_some_and(|t| !t.is_finite() || t < self.start_s)
            || self.at_s.is_some_and(|t| !t.is_finite() || t < 0.0)
            || (self.at_s.is_some()
                && (self.count != 1 || self.end_s.is_some() || self.start_s != 0.0))
        {
            return Err(ValidationError::BadParams);
        }
        Ok(())
    }
}

/// Which video a cached thumbnail must be of. The freedesktop.org Thumbnail
/// Managing Standard keeps a video's thumbnail as a PNG whose `Thumb::URI`
/// text is the video's file URI and whose `Thumb::MTime` is its modification
/// time; a job of this kind renders its PNG source as a raster only when both
/// are this video's. The parent takes them from the video it verified. The
/// URI is kept as its SHA-256, so the kind stays a fixed size: equal digests
/// are equal URIs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThumbnailOf {
    /// SHA-256 of the video's file URI, spelled as the standard spells it.
    pub uri_sha256: [u8; 32],
    pub mtime_seconds: i64,
    pub mtime_nanos: u32,
}
impl ThumbnailOf {
    /// The digest a job keeps of the video's URI `uri`.
    pub fn uri_digest(uri: &str) -> [u8; 32] {
        use sha2::Digest as _;
        sha2::Sha256::digest(uri.as_bytes()).into()
    }

    pub fn validate(self) -> Result<(), ValidationError> {
        if self.mtime_nanos >= 1_000_000_000 {
            return Err(ValidationError::BadParams);
        }
        Ok(())
    }
}

/// The largest frame a playback session sends: 1920 pixels on a side and
/// 1080p's pixels.
pub const MAX_PLAY_EDGE: u32 = 1920;
pub const MAX_PLAY_PIXELS: u32 = 1920 * 1080;
/// The most frames a session sends a second, in frames per thousand
/// seconds: thirty.
pub const MAX_PLAY_FPS_MILLI: u32 = 30_000;

/// Whether `width` by `height` is a frame a session may send.
pub(crate) fn play_frame_size(width: u32, height: u32) -> Result<(), ValidationError> {
    let pixels = u64::from(width) * u64::from(height);
    if width == 0
        || height == 0
        || width > MAX_PLAY_EDGE
        || height > MAX_PLAY_EDGE
        || pixels > u64::from(MAX_PLAY_PIXELS)
    {
        return Err(ValidationError::BadParams);
    }
    Ok(())
}

/// What opens a playback session: the video file, named as a worker job
/// names its source; the room its picture has, at most 1920 on a side, which
/// frames fit within as [`play_size`] fits them; where to start; the most
/// frames a second; and the sound asked for.
#[derive(Clone, Debug, PartialEq)]
pub struct PlayOpen {
    pub source: Source,
    pub max_width: u32,
    pub max_height: u32,
    pub start_ms: u64,
    pub max_fps_milli: u32,
    pub audio: AudioRequest,
}

/// The sound a session is asked for: none, or the video's own, heard or
/// muted. Asking starts nothing: only Play makes a sound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioRequest {
    Off,
    On,
    Muted,
}

/// What a session's sound will be once it plays. Only `Ready` is heard
/// (unless muted); every other says why there is none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioStatus {
    /// The video's own sound plays with it.
    Ready,
    /// The video has no sound.
    NoTrack,
    /// Its decoder provides no playable sound.
    DecoderSilent,
    /// Its sound is in a form that cannot be played here.
    Unsupported,
    /// Sound could not be played on this machine's output.
    Unavailable,
    /// None was asked for.
    Off,
}
impl AudioStatus {
    /// What a player that makes no sound says: none asked, none in the
    /// video, or none from this decoder.
    pub fn silent(request: AudioRequest, has_audio: bool) -> Self {
        match (request, has_audio) {
            (AudioRequest::Off, _) => Self::Off,
            (_, false) => Self::NoTrack,
            (_, true) => Self::DecoderSilent,
        }
    }
}
impl PlayOpen {
    pub fn validate(&self) -> Result<(), ValidationError> {
        self.validate_bounds()?;
        match &self.source {
            // A decoder reads a file: inline bytes would have to be written
            // somewhere first, and a worker writes nothing.
            Source::Bytes(_) => Err(ValidationError::BadParams),
            Source::Path { path, .. } => validate_path(path.as_bytes()),
        }
    }
    /// Everything but the source, which a decoder checks as it reads it.
    pub(crate) fn validate_bounds(&self) -> Result<(), ValidationError> {
        // The room is a bound only: its pixels may be more than a frame's,
        // which [`play_size`] holds to a session's.
        if self.max_width == 0
            || self.max_height == 0
            || self.max_width > MAX_PLAY_EDGE
            || self.max_height > MAX_PLAY_EDGE
            || self.max_fps_milli == 0
            || self.max_fps_milli > MAX_PLAY_FPS_MILLI
            || self.start_ms > MAX_VIDEO_DURATION_MS
        {
            return Err(ValidationError::BadParams);
        }
        Ok(())
    }
}

/// What the parent asks of an open session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayCommand {
    Play,
    Pause,
    /// Still here: a session that hears nothing for a few seconds ends.
    Heartbeat,
    Close,
    /// Silence its sound, or let it be heard again; neither plays nor
    /// pauses.
    Mute,
    Unmute,
}

/// A session that opened: the video, the size and rate of the frames to
/// come, from `start_ms`, and what its sound will be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Opened {
    pub info: VideoInfo,
    pub width: u32,
    pub height: u32,
    pub fps_milli: u32,
    pub start_ms: u64,
    pub audio: AudioStatus,
}
impl Opened {
    pub fn validate(&self) -> Result<(), ValidationError> {
        self.info.validate()?;
        play_frame_size(self.width, self.height)?;
        if self.fps_milli == 0
            || self.fps_milli > MAX_PLAY_FPS_MILLI
            || self.start_ms > self.info.duration_ms
            // Sound plays only from a video that has some.
            || (self.audio == AudioStatus::Ready && !self.info.has_audio)
        {
            return Err(ValidationError::BadParams);
        }
        Ok(())
    }
}

/// One frame of a session, numbered from 0 and stamped with its moment of
/// the video: straight RGBA, `width` by `height`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoFrame {
    pub seq: u64,
    pub pts_ms: u64,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}
impl VideoFrame {
    pub fn validate(&self) -> Result<(), ValidationError> {
        self.borrowed().validate()
    }

    /// This frame with its pixels borrowed.
    pub fn borrowed(&self) -> VideoFrameRef<'_> {
        VideoFrameRef {
            seq: self.seq,
            pts_ms: self.pts_ms,
            width: self.width,
            height: self.height,
            rgba: &self.rgba,
        }
    }
}

/// A session frame whose pixels stay in the buffer they were decoded into,
/// as [`wire::write_video_frame`] writes one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoFrameRef<'a> {
    pub seq: u64,
    pub pts_ms: u64,
    pub width: u32,
    pub height: u32,
    pub rgba: &'a [u8],
}
impl VideoFrameRef<'_> {
    pub fn validate(&self) -> Result<(), ValidationError> {
        play_frame_size(self.width, self.height)?;
        if self.pts_ms > MAX_VIDEO_DURATION_MS
            || self.rgba.len() != self.width as usize * self.height as usize * 4
        {
            return Err(ValidationError::BadParams);
        }
        Ok(())
    }
}

/// The size a session draws a video at: as shown, fitted within `max_width`
/// by `max_height` with its shape kept, never enlarged, and within a
/// session's bounds (1920 on a side, 1080p's pixels). `None` for a video
/// with no size.
pub fn play_size(
    shown_width: u32,
    shown_height: u32,
    max_width: u32,
    max_height: u32,
) -> Option<(u32, u32)> {
    if shown_width == 0 || shown_height == 0 || max_width == 0 || max_height == 0 {
        return None;
    }
    let (width, height) = (u64::from(shown_width), u64::from(shown_height));
    let room_width = u64::from(max_width.min(MAX_PLAY_EDGE));
    let room_height = u64::from(max_height.min(MAX_PLAY_EDGE));
    // The larger of the two scales that fit, as a ratio, never past 1.
    let (numerator, denominator) = if room_width * height <= room_height * width {
        (room_width, width)
    } else {
        (room_height, height)
    };
    let (numerator, denominator) = if numerator >= denominator {
        (1, 1)
    } else {
        (numerator, denominator)
    };
    let mut fitted = (
        (width * numerator / denominator).max(1),
        (height * numerator / denominator).max(1),
    );
    let pixels = u64::from(MAX_PLAY_PIXELS);
    if fitted.0 * fitted.1 > pixels {
        // Scaled from the video's own size, so its shape is rounded once.
        // The pixels bind only below the room's scale, so this stays
        // within the room.
        let scale = (pixels as f64 / (width * height) as f64).sqrt();
        fitted = (
            ((width as f64 * scale) as u64).max(1),
            ((height as f64 * scale) as u64).max(1),
        );
        while fitted.0 * fitted.1 > pixels {
            if fitted.0 * height >= fitted.1 * width {
                fitted.0 -= 1;
            } else {
                fitted.1 -= 1;
            }
        }
    }
    let fitted = (u32::try_from(fitted.0).ok()?, u32::try_from(fitted.1).ok()?);
    play_frame_size(fitted.0, fitted.1).ok()?;
    Some(fitted)
}

/// Where a session is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayState {
    Playing,
    Paused,
    /// The last frame came; it stays.
    Ended,
}

/// A video's codec, as the decoder named it; never text from the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoCodec {
    Unknown = 0,
    H264 = 1,
    Hevc = 2,
    Vp8 = 3,
    Vp9 = 4,
    Av1 = 5,
    Mpeg4 = 6,
    Mpeg2 = 7,
    ProRes = 8,
    Mjpeg = 9,
    QuickTimeAnimation = 10,
    Theora = 11,
    Gif = 12,
    Apng = 13,
    WebP = 14,
}
impl VideoCodec {
    /// Every codec, in code order.
    pub const ALL: [Self; 15] = [
        Self::Unknown,
        Self::H264,
        Self::Hevc,
        Self::Vp8,
        Self::Vp9,
        Self::Av1,
        Self::Mpeg4,
        Self::Mpeg2,
        Self::ProRes,
        Self::Mjpeg,
        Self::QuickTimeAnimation,
        Self::Theora,
        Self::Gif,
        Self::Apng,
        Self::WebP,
    ];

    /// The codec's word in replies to models and control clients.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::H264 => "h264",
            Self::Hevc => "hevc",
            Self::Vp8 => "vp8",
            Self::Vp9 => "vp9",
            Self::Av1 => "av1",
            Self::Mpeg4 => "mpeg4",
            Self::Mpeg2 => "mpeg2",
            Self::ProRes => "prores",
            Self::Mjpeg => "mjpeg",
            Self::QuickTimeAnimation => "qtrle",
            Self::Theora => "theora",
            Self::Gif => "gif",
            Self::Apng => "apng",
            Self::WebP => "webp",
        }
    }

    /// The codec as people name it, the same in every language; `None` for
    /// one Kettle does not know.
    pub fn name(self) -> Option<&'static str> {
        Some(match self {
            Self::Unknown => return None,
            Self::H264 => "H.264",
            Self::Hevc => "HEVC",
            Self::Vp8 => "VP8",
            Self::Vp9 => "VP9",
            Self::Av1 => "AV1",
            Self::Mpeg4 => "MPEG-4",
            Self::Mpeg2 => "MPEG-2",
            Self::ProRes => "ProRes",
            Self::Mjpeg => "Motion JPEG",
            Self::QuickTimeAnimation => "QuickTime Animation",
            Self::Theora => "Theora",
            Self::Gif => "GIF",
            Self::Apng => "APNG",
            Self::WebP => "WebP",
        })
    }
}

/// What a video or animation is, as the frames were taken from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoInfo {
    pub duration_ms: u64,
    /// The picture as shown, its rotation applied.
    pub width: u32,
    pub height: u32,
    /// Degrees clockwise the coded picture is turned to show it: 0, 90, 180
    /// or 270.
    pub rotation: u16,
    pub codec: VideoCodec,
    /// Frames per thousand seconds, when the stream says.
    pub fps_milli: Option<u32>,
    pub has_audio: bool,
    /// The container its bytes are, `None` for an animated image.
    pub container: Option<crate::video::VideoContainer>,
}
impl VideoInfo {
    pub fn validate(&self) -> Result<(), ValidationError> {
        if self.duration_ms > MAX_VIDEO_DURATION_MS
            || self.width == 0
            || self.height == 0
            || self.width > MAX_VIDEO_SIDE
            || self.height > MAX_VIDEO_SIDE
            || !matches!(self.rotation, 0 | 90 | 180 | 270)
            || self
                .fps_milli
                .is_some_and(|fps| fps == 0 || fps > MAX_VIDEO_FPS_MILLI)
        {
            return Err(ValidationError::BadParams);
        }
        Ok(())
    }
}

/// One frame of a stills result: the time it was asked for, and the time of
/// the frame shown, which a decoder may take from up to the result's
/// tolerance away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StillSample {
    pub requested_ms: u64,
    pub actual_ms: u64,
}

/// What a stills render returns beside its pixels: the video, each frame's
/// times, in the order they are laid out, and how far a frame's time may
/// be from the one asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoStillsResult {
    pub info: VideoInfo,
    pub samples: Vec<StillSample>,
    /// The farthest any frame's time is from its instant: every sample is
    /// within it, and it is within the duration.
    pub tolerance_ms: u32,
}
/// A still's time as its label says it, and as a text index lists it:
/// `mm:ss`, `h:mm:ss` from an hour, with tenths for a video shorter than a
/// minute, where whole seconds would repeat.
pub fn still_label(ms: u64, duration_ms: u64) -> String {
    let seconds = ms / 1000;
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    let base = if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    };
    if duration_ms < 60_000 {
        format!("{base}.{}", ms / 100 % 10)
    } else {
        base
    }
}

impl VideoStillsResult {
    pub fn validate(&self) -> Result<(), ValidationError> {
        Self::validate_fields(&self.info, &self.samples, self.tolerance_ms)
    }

    pub(crate) fn validate_fields(
        info: &VideoInfo,
        samples: &[StillSample],
        tolerance_ms: u32,
    ) -> Result<(), ValidationError> {
        info.validate()?;
        cap(samples.len(), usize::from(MAX_VIDEO_STILLS))?;
        let in_range = |ms: u64| ms <= info.duration_ms;
        let tolerance = u64::from(tolerance_ms);
        if samples.is_empty()
            || tolerance > info.duration_ms
            || samples.iter().any(|sample| {
                !in_range(sample.requested_ms)
                    || !in_range(sample.actual_ms)
                    || sample.requested_ms.abs_diff(sample.actual_ms) > tolerance
            })
        {
            return Err(ValidationError::BadParams);
        }
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum JobKind {
    /// The worker classifies a file snapshot by its bytes.
    Auto,
    Mermaid,
    Svg,
    Raster,
    /// Internal request for all frames of an animated raster.
    Animation,
    /// Mermaid fence in a Markdown gallery, from zero.
    MarkdownDiagrams {
        index: u8,
    },
    /// Internal request for a page of a laid-out Markdown document.
    MarkdownPage {
        index: u8,
    },
    VideoProbe,
    VideoStills(VideoStills),
    /// A video's cached thumbnail, rendered as a raster only when it is of
    /// the video named.
    CachedThumbnail(ThumbnailOf),
    /// Page `index`, from 0, of a PDF.
    PdfPage {
        index: u32,
    },
}
impl JobKind {
    pub fn input_cap(self) -> usize {
        match self {
            Self::Mermaid => MAX_MERMAID_BYTES,
            Self::Svg => MAX_SVG_BYTES,
            Self::MarkdownDiagrams { .. } | Self::MarkdownPage { .. } => MAX_MARKDOWN_BYTES,
            Self::PdfPage { .. } => MAX_PDF_BYTES,
            // The largest kind Auto can turn out to be from bytes a job
            // carries; the worker applies the actual kind's own cap once it
            // knows it, and reads a PDF named by its path under its own.
            Self::Auto => MAX_RASTER_BYTES.max(MAX_SVG_BYTES),
            _ => MAX_RASTER_BYTES,
        }
    }
    /// The most bytes a job of this kind carries in its own frame: its input
    /// cap, but never more than a parent frame holds, a raster's. A PDF
    /// larger than that is shown by its path.
    pub fn inline_cap(self) -> usize {
        self.input_cap().min(MAX_RASTER_BYTES)
    }
    /// How long a worker may take from this job's arrival to its reply. An
    /// Auto job starts with the longest of the kinds it can turn out to be,
    /// then narrows to [`MediaKind::render_deadline`] of the actual kind,
    /// still counted from its arrival.
    pub fn render_deadline(self) -> Duration {
        MediaKind::for_job(self).map_or(AUTO_RENDER_DEADLINE, MediaKind::render_deadline)
    }
    pub fn validate(self) -> Result<(), ValidationError> {
        match self {
            Self::MarkdownDiagrams { index } | Self::MarkdownPage { index }
                if usize::from(index) >= MAX_FENCES =>
            {
                Err(ValidationError::IndexOutOfRange)
            }
            Self::VideoStills(v) => v.validate(),
            Self::CachedThumbnail(of) => of.validate(),
            _ => Ok(()),
        }
    }
}
/// An Auto job's deadline before it is classified: the longest of the kinds
/// the worker classifies into (raster and SVG).
const AUTO_RENDER_DEADLINE: Duration = Duration::from_secs(3);

/// What a job turned out to be. For an Auto job the worker decides it from
/// the bytes, never the file's name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Raster,
    Svg,
    Mermaid,
    Markdown,
    Video,
    /// A page of a PDF, drawn as the vector content it is.
    Pdf,
}
impl MediaKind {
    pub(crate) fn for_job(kind: JobKind) -> Option<Self> {
        match kind {
            JobKind::Auto => None,
            JobKind::Raster | JobKind::Animation | JobKind::CachedThumbnail(_) => {
                Some(Self::Raster)
            }
            JobKind::Svg => Some(Self::Svg),
            JobKind::Mermaid => Some(Self::Mermaid),
            JobKind::MarkdownDiagrams { .. } | JobKind::MarkdownPage { .. } => Some(Self::Markdown),
            JobKind::VideoProbe | JobKind::VideoStills(_) => Some(Self::Video),
            JobKind::PdfPage { .. } => Some(Self::Pdf),
        }
    }

    /// Refuse a result size past this kind's ceiling. Vector renders (SVG,
    /// Mermaid and Markdown pages, and PDF pages) stay within
    /// `MAX_SVG_RENDERED_EDGE` and `MAX_SVG_RENDERED_PIXELS`; the general
    /// caps, which every kind meets, are [`Rendered::validate`]'s.
    pub(crate) fn validate_result_size(
        self,
        width: u32,
        height: u32,
    ) -> Result<(), ValidationError> {
        let svg = matches!(self, Self::Svg | Self::Mermaid | Self::Markdown | Self::Pdf);
        if svg
            && (width > MAX_SVG_RENDERED_EDGE
                || height > MAX_SVG_RENDERED_EDGE
                || u64::from(width) * u64::from(height) > MAX_SVG_RENDERED_PIXELS)
        {
            return Err(ValidationError::TooLarge);
        }
        Ok(())
    }

    /// The longest source a render of this kind returns as it was read: a
    /// textual kind's input cap; `None` for a kind that is not text.
    pub fn exact_source_cap(self) -> Option<usize> {
        match self {
            Self::Svg => Some(MAX_SVG_BYTES),
            Self::Mermaid => Some(MAX_MERMAID_BYTES),
            Self::Markdown => Some(MAX_MARKDOWN_BYTES),
            Self::Raster | Self::Video | Self::Pdf => None,
        }
    }

    /// The kind's wire word in control replies.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Raster => "raster",
            Self::Svg => "svg",
            Self::Mermaid => "mermaid",
            Self::Markdown => "markdown",
            Self::Video => "video",
            Self::Pdf => "pdf",
        }
    }

    /// How long a worker may take from a job's arrival to its reply once the
    /// job is known to be this kind.
    pub fn render_deadline(self) -> Duration {
        match self {
            Self::Raster => Duration::from_secs(2),
            Self::Svg | Self::Mermaid | Self::Markdown | Self::Video | Self::Pdf => {
                Duration::from_secs(3)
            }
        }
    }
}

pub type Color = [u8; 4];
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Theme {
    pub background: Color,
    pub foreground: Color,
    pub palette: [Color; 16],
    pub accent: Color,
    pub is_dark: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Canvas {
    Theme,
    White,
    Checker,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Crop {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Target {
    pub width: u32,
    pub height: u32,
    pub scale: f64,
    pub crop: Option<Crop>,
}
impl Target {
    pub fn validate(self) -> Result<(), ValidationError> {
        rgba_len(
            self.width,
            self.height,
            MAX_RENDERED_EDGE,
            MAX_RENDERED_BYTES,
        )?;
        if !self.scale.is_finite() || self.scale <= 0.0 {
            return Err(ValidationError::BadParams);
        }
        if let Some(c) = self.crop
            && (c.width == 0
                || c.height == 0
                || c.x.checked_add(c.width).is_none_or(|n| n > self.width)
                || c.y.checked_add(c.height).is_none_or(|n| n > self.height))
        {
            return Err(ValidationError::BadParams);
        }
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FallbackFont {
    pub path: NativePath,
    pub face_index: u32,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Job<S = Source> {
    pub kind: JobKind,
    pub source: S,
    pub theme: Theme,
    pub canvas: Canvas,
    pub target: Target,
    pub fallback_fonts: Vec<FallbackFont>,
}
pub type ExternalRequest = Job<ExternalSource>;
impl From<ExternalRequest> for Job {
    fn from(j: ExternalRequest) -> Self {
        Self {
            kind: j.kind,
            source: j.source.into(),
            theme: j.theme,
            canvas: j.canvas,
            target: j.target,
            fallback_fonts: j.fallback_fonts,
        }
    }
}

/// What a parent and its worker must share to talk: the release, the source
/// both were built from, and the frame protocol.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildId {
    pub crate_version: String,
    /// A hex digest of the source the binary was built from, not a commit: two
    /// builds of one dirty commit differ, a rebuild of the same source does not
    /// (the `kettle` build script's source hash).
    pub source_hash: String,
    pub protocol_version: u16,
}
impl BuildId {
    /// A binary's own identity: `version` is its `CARGO_PKG_VERSION` and
    /// `source_hash` the `KETTLE_SOURCE_HASH` its build script embedded, never
    /// a git commit.
    pub fn from_embedded(version: &str, source_hash: &str) -> Result<Self, ValidationError> {
        validate_build(version, source_hash)?;
        Ok(Self {
            crate_version: version.to_owned(),
            source_hash: source_hash.to_owned(),
            protocol_version: PROTOCOL_VERSION,
        })
    }
    pub fn validate(&self) -> Result<(), ValidationError> {
        validate_build(&self.crate_version, &self.source_hash)
    }
}
pub(crate) fn validate_build(version: &str, hash: &str) -> Result<(), ValidationError> {
    cap(version.len(), MAX_VERSION_BYTES)?;
    cap(hash.len(), MAX_SOURCE_HASH_BYTES)?;
    if version.is_empty()
        || !version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b))
        || hash.is_empty()
        || !hash.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(ValidationError::BadParams);
    }
    Ok(())
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hello {
    pub build_id: BuildId,
}
/// Emit only after worker setup, including font setup, has completed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ready {
    pub build_id: BuildId,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandshakeOutcome {
    Compatible,
    RestartRequired,
    ReverseSkew,
}
impl HandshakeOutcome {
    pub fn model_message(self) -> &'static str {
        match self {
            Self::Compatible => "Media worker is ready.",
            Self::RestartRequired => {
                "Kettle was updated. The user needs to restart Kettle before previews work. Do not retry."
            }
            Self::ReverseSkew => "Kettle is older than this command; restart Kettle. Do not retry.",
        }
    }
}
pub fn check_ready(hello: &Hello, ready: &Ready) -> HandshakeOutcome {
    if hello.build_id == ready.build_id && hello.build_id.protocol_version == PROTOCOL_VERSION {
        HandshakeOutcome::Compatible
    } else {
        HandshakeOutcome::RestartRequired
    }
}
pub fn check_peer_failure(code: FailureCode) -> Option<HandshakeOutcome> {
    match code {
        FailureCode::UnknownMethod => Some(HandshakeOutcome::ReverseSkew),
        FailureCode::RestartRequired => Some(HandshakeOutcome::RestartRequired),
        _ => None,
    }
}

/// Fixed codes only. No input bytes, paths, parser errors or arbitrary strings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum FailureCode {
    BadParams = 0,
    TooLarge = 1,
    FileNotFound = 2,
    FilePermission = 3,
    FileNotRegular = 4,
    FileTooLarge = 5,
    Changed = 6,
    IndexOutOfRange = 7,
    UnsupportedMedia = 8,
    UnsupportedPlatform = 9,
    RenderTimeout = 10,
    RenderResource = 11,
    RenderParse = 12,
    RestartRequired = 13,
    UnknownMethod = 14,
    Busy = 15,
    UnsupportedContainer = 16,
    CodecUnavailable = 17,
    BackendUnavailable = 18,
    ExternalOpenUnavailable = 19,
    DisplayDisabled = 20,
    NotInKettle = 21,
    NotInKettlePane = 22,
    DisplayOnly = 23,
    ReadOnly = 24,
    OverBudget = 25,
    WorkerUnavailable = 26,
    /// The worker could not confine itself, so it decodes no video.
    SandboxUnavailable = 27,
    PdfPasswordRequired = 28,
}
impl FailureCode {
    /// Every failure, in code order.
    pub const ALL: [Self; 29] = [
        Self::BadParams,
        Self::TooLarge,
        Self::FileNotFound,
        Self::FilePermission,
        Self::FileNotRegular,
        Self::FileTooLarge,
        Self::Changed,
        Self::IndexOutOfRange,
        Self::UnsupportedMedia,
        Self::UnsupportedPlatform,
        Self::RenderTimeout,
        Self::RenderResource,
        Self::RenderParse,
        Self::RestartRequired,
        Self::UnknownMethod,
        Self::Busy,
        Self::UnsupportedContainer,
        Self::CodecUnavailable,
        Self::BackendUnavailable,
        Self::ExternalOpenUnavailable,
        Self::DisplayDisabled,
        Self::NotInKettle,
        Self::NotInKettlePane,
        Self::DisplayOnly,
        Self::ReadOnly,
        Self::OverBudget,
        Self::WorkerUnavailable,
        Self::SandboxUnavailable,
        Self::PdfPasswordRequired,
    ];

    /// The failure a control reply names by its `code` and `reason`, so a
    /// client says it in its own fixed words; `None` for a pair Kettle never
    /// sends.
    pub fn from_wire(code: &str, reason: Option<&str>) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|failure| failure.code() == code && failure.reason() == reason)
    }

    /// Appendix A primary error code. Fixed subreasons are exposed by `reason`.
    pub fn code(self) -> &'static str {
        match self {
            Self::BadParams => "bad_params",
            Self::TooLarge => "too_large",
            Self::FileNotFound
            | Self::FilePermission
            | Self::FileNotRegular
            | Self::FileTooLarge => "file_refused",
            Self::Changed => "changed",
            Self::IndexOutOfRange => "index_out_of_range",
            Self::UnsupportedMedia => "unsupported_media",
            Self::PdfPasswordRequired => "pdf_password_required",
            Self::UnsupportedPlatform => "unsupported_platform",
            Self::RenderTimeout | Self::RenderResource | Self::RenderParse => "render_failed",
            Self::RestartRequired => "restart_required",
            Self::UnknownMethod => "unknown_method",
            Self::Busy => "busy",
            Self::UnsupportedContainer => "unsupported_container",
            Self::CodecUnavailable => "codec_unavailable",
            Self::BackendUnavailable | Self::SandboxUnavailable => "backend_unavailable",
            Self::ExternalOpenUnavailable => "external_open_unavailable",
            Self::DisplayDisabled => "display_disabled",
            Self::NotInKettle => "not_in_kettle",
            Self::NotInKettlePane => "not_in_kettle_pane",
            Self::DisplayOnly => "display_only",
            Self::ReadOnly => "read_only",
            Self::OverBudget => "over_budget",
            Self::WorkerUnavailable => "worker_unavailable",
        }
    }
    pub fn reason(self) -> Option<&'static str> {
        match self {
            Self::FileNotFound => Some("not_found"),
            Self::FilePermission => Some("permission"),
            Self::FileNotRegular => Some("not_regular"),
            Self::FileTooLarge => Some("too_large"),
            Self::RenderTimeout => Some("timeout"),
            Self::RenderResource => Some("resource"),
            Self::RenderParse => Some("parse"),
            Self::SandboxUnavailable => Some("sandbox"),
            _ => None,
        }
    }
    /// Input-free wording from Appendix A. Provider/package-specific hints belong to P2.
    pub fn model_message(self) -> &'static str {
        match self {
            Self::RestartRequired => HandshakeOutcome::RestartRequired.model_message(),
            Self::UnknownMethod => HandshakeOutcome::ReverseSkew.model_message(),
            Self::BadParams => {
                "Invalid media request. Use exactly one supported source and valid bounded options."
            }
            Self::TooLarge => "Media exceeds the inline limit. Pass a file path instead.",
            Self::FileNotFound => "The requested media file was not found.",
            Self::FilePermission => {
                "The requested media file cannot be opened with this caller's permissions."
            }
            Self::FileNotRegular => "Media must be a regular file.",
            Self::FileTooLarge => "Media file exceeds the permitted size.",
            Self::Changed => "Media changed while being read. The user can Reload.",
            Self::IndexOutOfRange => {
                "The requested page or diagram index is outside this file's range."
            }
            Self::UnsupportedMedia => {
                "This media type is not supported. Keep the text/path version."
            }
            Self::PdfPasswordRequired => {
                "This PDF needs a password. The user can open it in a PDF reader."
            }
            Self::UnsupportedPlatform => "Media previews are unavailable on this platform.",
            Self::RenderTimeout => "Rendering exceeded its deadline. Do not retry this one.",
            Self::RenderResource => "Rendering exceeded its resource limit.",
            Self::RenderParse => "Media could not be rendered; keep the source version.",
            Self::Busy => "Kettle is busy rendering other previews. Do not retry this one.",
            Self::UnsupportedContainer => {
                "This container is not supported by available decoders. The user can install an appropriate decoder; do not install it yourself."
            }
            Self::CodecUnavailable => {
                "A decoder for this codec is unavailable. Show the platform package hint to the user."
            }
            Self::BackendUnavailable => {
                "This media backend is unavailable. Show the configured fallback/install hint."
            }
            Self::ExternalOpenUnavailable => {
                "No permitted external handler supports this media. Keep using the Kettle preview."
            }
            Self::DisplayDisabled => {
                "Kettle previews are off or Kettle is not running. The user can turn on Agent previews in Kettle Settings; display enables immediately. Claude integration needs a new pane/session. Do not change configuration or retry."
            }
            Self::NotInKettle => {
                "This session is not running inside Kettle, so it cannot display there. Keep the text version and do not retry."
            }
            Self::NotInKettlePane => {
                "Kettle could not verify or bind this local session to a pane. Keep the text version; do not retry or choose another pane."
            }
            Self::DisplayOnly => {
                "This display-only connection cannot read terminal contents or geometry."
            }
            Self::ReadOnly => "This connection cannot perform control mutations.",
            Self::OverBudget => "Preview is over budget. Close another preview or reduce its size.",
            Self::WorkerUnavailable => {
                "Media worker is unavailable. Keep the text version. Do not retry."
            }
            Self::SandboxUnavailable => {
                "Kettle decodes this kind of file only inside its sandbox, which this system cannot provide. Keep the text version; do not retry, and never ask the user to turn off security."
            }
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure {
    pub code: FailureCode,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Warning {
    SourceDisplayClipped = 0,
    MissingGlyphs = 1,
    FontFallback = 2,
    SilentVideo = 3,
}
impl Warning {
    /// The warning's wire word in control replies.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SourceDisplayClipped => "source_display_clipped",
            Self::MissingGlyphs => "missing_glyphs",
            Self::FontFallback => "font_fallback",
            Self::SilentVideo => "silent_video",
        }
    }
}
/// Metadata-only work, bound to the shelf generation which requested it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileFactsRequest {
    pub generation: u64,
    pub source: Source,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileFactsReply {
    pub generation: u64,
    pub identity: Option<PathIdentity>,
}

/// Open-file identity included in content digests. Timestamps are seconds + nanoseconds
/// relative to the Unix epoch; callers provide metadata from the held source descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PathIdentity {
    pub dev: u64,
    pub ino: u64,
    pub size: u64,
    pub mtime_seconds: i64,
    pub mtime_nanos: u32,
}
#[cfg(unix)]
impl PathIdentity {
    /// The identity in an open file's metadata; `None` for a modification
    /// time no file system gives.
    pub fn of(metadata: &std::fs::Metadata) -> Option<Self> {
        use std::os::unix::fs::MetadataExt as _;
        Some(Self {
            dev: metadata.dev(),
            ino: metadata.ino(),
            size: metadata.len(),
            mtime_seconds: metadata.mtime(),
            mtime_nanos: u32::try_from(metadata.mtime_nsec()).ok()?,
        })
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Digest {
    pub sha256: [u8; 32],
    pub path_identity: Option<PathIdentity>,
}
/// Where a render's pixels sit, in target-box pixels, and the source's own
/// extent: what a zoomed view needs to ask for a crop and to place what
/// comes back.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderLayout {
    /// The source's own width and height: a raster's pixels, an SVG's user
    /// units.
    pub source_width: f64,
    pub source_height: f64,
    /// The rectangle the fitted image fills in the target box, centered.
    pub image_in_target: Crop,
    /// The target-box rectangle the returned pixels cover: the fitted image,
    /// or the crop asked for. An SVG held to its pixel ceiling covers it with
    /// fewer pixels than it spans.
    pub result_in_target: Crop,
}
impl RenderLayout {
    /// Finite, positive source extents and nonempty rectangles in range, the
    /// returned `width` x `height` pixels no more than the rectangle they
    /// cover.
    pub fn validate(&self, width: u32, height: u32) -> Result<(), ValidationError> {
        let extent = |value: f64| value.is_finite() && value > 0.0;
        let rect = |crop: Crop| {
            crop.width > 0
                && crop.height > 0
                && crop.x.checked_add(crop.width).is_some()
                && crop.y.checked_add(crop.height).is_some()
        };
        let result = self.result_in_target;
        if extent(self.source_width)
            && extent(self.source_height)
            && rect(self.image_in_target)
            && rect(result)
            && width <= result.width
            && height <= result.height
        {
            Ok(())
        } else {
            Err(ValidationError::BadParams)
        }
    }
}
/// A raster poster can offer playback. Only an animation job returns the sheet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Animation {
    Available,
    Frames(AnimationFrames),
}

/// Equal tiles in row-major order, with unused cells transparent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnimationFrames {
    pub columns: u8,
    /// Cumulative frame end times in microseconds from the start of one play.
    pub ends_us: Vec<u64>,
    /// Total plays, or zero to repeat indefinitely.
    pub plays: u32,
}

impl AnimationFrames {
    /// The tile size if the sheet dimensions and timeline are valid.
    pub fn tile(&self, width: u32, height: u32) -> Option<(u32, u32)> {
        Self::checked_tile(width, height, self.columns, &self.ends_us).ok()
    }

    fn checked_tile(
        width: u32,
        height: u32,
        columns: u8,
        ends_us: &[u64],
    ) -> Result<(u32, u32), ValidationError> {
        rgba_len(width, height, MAX_ANIMATION_EDGE, MAX_ANIMATION_BYTES)?;
        let count = ends_us.len();
        cap(count, MAX_ANIMATION_FRAMES)?;
        if count < 2
            || !(1..=count).contains(&usize::from(columns))
            || ends_us[0] == 0
            || !ends_us.is_sorted_by(|a, b| a < b)
            || ends_us[count - 1] > MAX_VIDEO_DURATION_MS * 1000
        {
            return Err(ValidationError::BadParams);
        }
        let columns = u32::from(columns);
        let rows = (count as u32).div_ceil(columns);
        if !width.is_multiple_of(columns) || !height.is_multiple_of(rows) {
            return Err(ValidationError::BadParams);
        }
        Ok((width / columns, height / rows))
    }

    fn validate_sheet(
        width: u32,
        height: u32,
        rgba: &[u8],
        columns: u8,
        ends_us: &[u64],
    ) -> Result<(), ValidationError> {
        let (tile_width, tile_height) = Self::checked_tile(width, height, columns, ends_us)?;
        let used = ends_us.len() % usize::from(columns);
        if used != 0 {
            let padding = used * tile_width as usize * 4;
            for row in rgba
                .rchunks_exact(width as usize * 4)
                .take(tile_height as usize)
            {
                let (pixels, _) = row[padding..].as_chunks::<4>();
                if pixels.iter().any(|pixel| pixel[3] != 0) {
                    return Err(ValidationError::BadParams);
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Rendered {
    pub width: u32,
    pub height: u32,
    /// Straight, un-premultiplied RGBA in row-major order.
    pub rgba: Vec<u8>,
    pub digest: Digest,
    /// Where the pixels sit in the target box.
    pub layout: RenderLayout,
    /// A textual kind's input exactly as it was read, from the snapshot the
    /// digest covers; `None` for a raster.
    pub exact_source: Option<String>,
    /// Display lines, without embedded CR/LF. Refuse over-cap values; never truncate in the codec.
    pub source_text: Vec<String>,
    /// All fences from the same file version, for later gallery renders without reopening it.
    pub fence_sources: Vec<String>,
    pub fence_count: u8,
    pub fence_index: Option<u8>,
    pub uncovered_scripts: Vec<String>,
    pub warnings: Vec<Warning>,
    /// For video stills: the video, and the times of the frames shown.
    pub video: Option<VideoStillsResult>,
    /// The page shown in a PDF or paginated Markdown document.
    pub page: Option<PageOf>,
    /// Animated rasters retain the digest of the complete encoded source.
    pub animation: Option<Animation>,
}

/// A page of a document: which, from 0, and of how many.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageOf {
    pub index: u32,
    pub count: u32,
}
impl PageOf {
    pub fn validate(self) -> Result<(), ValidationError> {
        if self.count == 0 || self.index >= self.count {
            return Err(ValidationError::IndexOutOfRange);
        }
        Ok(())
    }
}
/// A rendered job and what it turned out to be.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderOutput {
    pub kind: MediaKind,
    pub rendered: Rendered,
}

impl Rendered {
    pub fn validate(&self) -> Result<(), ValidationError> {
        self.validate_for(None)
    }

    /// Check the result ceiling, exact source and playback metadata for this kind.
    /// Markdown carries either a document page or a diagram gallery, and PDFs always carry a page.
    pub fn validate_as(&self, kind: MediaKind) -> Result<(), ValidationError> {
        self.validate_for(Some(kind))
    }

    fn validate_for(&self, kind: Option<MediaKind>) -> Result<(), ValidationError> {
        if rgba_len(
            self.width,
            self.height,
            MAX_RENDERED_EDGE,
            MAX_RENDERED_BYTES,
        )? != self.rgba.len()
        {
            return Err(ValidationError::BadParams);
        }
        validate_identity(self.digest.path_identity)?;
        self.layout.validate(self.width, self.height)?;
        if let Some(source) = &self.exact_source {
            cap(source.len(), MAX_EXACT_SOURCE_BYTES)?;
        }
        validate_fences(self.fence_count, self.fence_index, self.fence_sources.len())?;
        cap(self.source_text.len(), MAX_SOURCE_LINES)?;
        for line in &self.source_text {
            validate_line(line)?;
        }
        for s in &self.fence_sources {
            cap(s.len(), MAX_FENCE_BYTES)?;
        }
        cap(self.uncovered_scripts.len(), MAX_UNCOVERED_SCRIPTS)?;
        for s in &self.uncovered_scripts {
            cap(s.len(), MAX_SCRIPT_BYTES)?;
        }
        cap(self.warnings.len(), MAX_WARNINGS)?;
        if let Some(video) = &self.video {
            video.validate()?;
        }
        if let Some(page) = self.page {
            page.validate()?;
        }
        if let Some(Animation::Frames(frames)) = &self.animation {
            AnimationFrames::validate_sheet(
                self.width,
                self.height,
                &self.rgba,
                frames.columns,
                &frames.ends_us,
            )?;
        }
        if let Some(kind) = kind {
            kind.validate_result_size(self.width, self.height)?;
        }
        self.validate_metadata(kind)
    }

    fn validate_metadata(&self, kind: Option<MediaKind>) -> Result<(), ValidationError> {
        let kind = match (kind, &self.animation) {
            (Some(kind), Some(_)) if kind != MediaKind::Raster => {
                return Err(ValidationError::BadParams);
            }
            (Some(kind), _) => kind,
            (None, Some(_)) => MediaKind::Raster,
            (None, None) => return Ok(()),
        };
        if (kind == MediaKind::Video) != self.video.is_some() {
            return Err(ValidationError::BadParams);
        }
        kind.validate_pages(self.page, self.fence_count)?;
        match (kind.exact_source_cap(), &self.exact_source) {
            (Some(cap_bytes), Some(source)) => cap(source.len(), cap_bytes),
            (None, None) => Ok(()),
            _ => Err(ValidationError::BadParams),
        }
    }
}
impl MediaKind {
    fn validate_pages(self, page: Option<PageOf>, fences: u8) -> Result<(), ValidationError> {
        match (self, page, fences) {
            (Self::Pdf, Some(_), 0) | (Self::Markdown, None, 1..) => Ok(()),
            (Self::Markdown, Some(page), 0) if page.count <= MAX_FENCES as u32 => Ok(()),
            (Self::Pdf | Self::Markdown, _, _) => Err(ValidationError::BadParams),
            (_, None, 0) => Ok(()),
            _ => Err(ValidationError::BadParams),
        }
    }
}
pub(crate) fn validate_line(s: &str) -> Result<(), ValidationError> {
    cap(s.len(), MAX_SOURCE_LINE_BYTES)?;
    if s.contains(['\n', '\r']) {
        return Err(ValidationError::BadParams);
    }
    Ok(())
}
pub(crate) fn validate_identity(p: Option<PathIdentity>) -> Result<(), ValidationError> {
    if p.is_some_and(|p| p.mtime_nanos >= 1_000_000_000) {
        return Err(ValidationError::BadParams);
    }
    Ok(())
}
pub(crate) fn validate_fences(
    count: u8,
    index: Option<u8>,
    len: usize,
) -> Result<(), ValidationError> {
    cap(usize::from(count), MAX_FENCES)?;
    if usize::from(count) != len
        || (count == 0 && index.is_some())
        || (count > 0 && index.is_none())
        || index.is_some_and(|i| i >= count)
    {
        return Err(ValidationError::IndexOutOfRange);
    }
    Ok(())
}
