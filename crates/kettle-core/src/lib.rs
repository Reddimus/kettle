//! kettle terminal core: per-pane PTY ownership, the `alacritty_terminal`
//! grid / VT engine glue (with the [`kettle_vt`] image-extractor sitting in
//! front), the UI event bridge, and the helper modules the renderer reads
//! each frame.
//!
//! Modules (all `pub` — used by `kettle-render` and `kettle-ui`):
//! - [`event`] — `EventProxy` + `Waker`: the channels alacritty's engine
//!   uses to push side-channel events (title, bell, clipboard, color
//!   requests, child exit) back to the UI loop.
//! - [`term`] — `Terminal`: PTY + engine + reader thread + image
//!   registries. `Terminal::new` opens the PTY, spawns the reader, wires
//!   the extractor in front, and exposes thread-safe `Arc<Mutex<Term>>`
//!   for the renderer.
//! - [`search`](mod@search) — bounded signed-grid [`CompiledSearch`]
//!   (`Ctrl+Shift+F`) with regex compilation that falls back to a literal when
//!   the pattern does not parse, plus viewport reveal
//!   geometry and legacy compatibility helpers.
//! - [`links`](mod@links) — explicit OSC 8 hyperlinks + autodetected
//!   URLs and local file paths in the visible grid; `is_safe_url`
//!   allowlist for safe `open::that_detached` dispatch.
//! - [`hints`] — quick-select hint targets (`Ctrl+Shift+H`): URLs,
//!   paths, IPs, git hashes; `detect` returns a sorted list of
//!   `HintSpan`s.
//! - [`url_trim`] — bracket-balance-aware trailing-punctuation trim
//!   shared by `links` and `hints`. Keeps `…/Foo_(bar)` URLs whole.
//! - [`images`] — per-pane registries for kitty graphics: `Images`
//!   (placements), `Virtuals` (Unicode placeholder targets),
//!   `Animations` (frame swap), `Relatives` (parent-relative
//!   placements).
//! - [`scrollbar`] — scrollbar thumb geometry, drag mapping and tick rectangles.

/// Open a `tracing` span named `$name` (target `kettle::profile`, level
/// TRACE) that lasts until the end of the enclosing block, when the
/// `profiling` feature is on. With the feature off, the macro expands to
/// nothing: no code, and field expressions are never evaluated.
///
/// kettle-render and kettle-ui use this macro too, so the spans on the path
/// from a PTY read to a presented frame turn on together. `docs/performance/profiling.md`
/// lists them and how to record a trace.
#[cfg(feature = "profiling")]
#[macro_export]
macro_rules! profile_span {
    ($name:literal $(, $field:ident = $value:expr)* $(,)?) => {
        let _profile_span = $crate::__profiling::trace_span!(
            target: "kettle::profile",
            $name
            $(, $field = $value)*
        )
        .entered();
    };
}

/// See the `profiling` build of this macro; with the feature off it expands
/// to nothing.
#[cfg(not(feature = "profiling"))]
#[macro_export]
macro_rules! profile_span {
    ($name:literal $(, $field:ident = $value:expr)* $(,)?) => {};
}

#[cfg(feature = "profiling")]
#[doc(hidden)]
pub use tracing as __profiling;

pub mod bidi;
mod diagram_copy;
pub use diagram_copy::{
    DiagramCopyError, MAX_COPIED_DIAGRAMS, MAX_DIAGRAM_COPY_BYTES, diagram_sources,
};
pub mod event;
/// Entry points for the fuzz targets (see fuzz/Cargo.toml).
#[cfg(any(test, feature = "fuzzing"))]
pub mod fuzzing {
    pub use crate::term::fuzzing::term;
}
pub mod grid_text;
mod inline_text;
pub use inline_text::scrub_card_markers;
pub mod hints;
pub mod images;
pub mod links;
mod persistence;
pub mod restore;
pub mod scrollbar;
pub mod search;
// Agent-first asciicast session recorder. Behind the
// `asciicast` feature in normal builds; always available under `cfg(test)` so
// the in-crate tests + the `replays_asciicast_v2_output_into_grid` replay
// test exercise it without the feature flag.
#[cfg(test)]
mod reader_tests;
#[cfg(any(feature = "asciicast", test))]
pub mod record;
pub mod shell_startup;
#[cfg(unix)]
mod startup_geometry;
pub mod term;
pub mod url_trim;

pub use alacritty_terminal::grid::{Dimensions, Scroll};
pub use alacritty_terminal::index::{Column, Line, Point, Side};
pub use alacritty_terminal::selection::{Selection, SelectionRange, SelectionType};
pub use alacritty_terminal::term::{
    ClipboardType, GraphicsEvent, GraphicsEventBatch, GraphicsScrollDirection, TermMode,
    cell::Flags, viewport_to_point,
};
pub use alacritty_terminal::vi_mode::ViMotion;
/// How long a DEC 2026 synchronized update may hold a pane's frame.
pub use alacritty_terminal::vte::ansi::SYNC_UPDATE_TIMEOUT;
pub use alacritty_terminal::vte::ansi::{Color as AnsiColor, CursorShape, NamedColor};

pub use event::{EventProxy, TermEvent, TitleChange, Waker};
pub use images::{
    ImageData, ImageRefusal, ImageSourceCrop, ImageSourceRect, Images, PixelBuffer, Placement,
    PlacementParams, WeakPlacement,
};
pub use links::{Link, links, links_with_cwd};
pub use search::{
    CaseSensitivity, CompiledSearch, MAX_SEARCH_LOGICAL_LINE_CONTEXT, MAX_SEARCH_MATCHES,
    MAX_SEARCH_MATERIALIZED_BYTES, MAX_SEARCH_MATERIALIZED_CELLS, MAX_SEARCH_OPERATION_BYTES,
    MAX_SEARCH_OPERATION_CELLS, MAX_SEARCH_OPERATION_HAYSTACKS, MAX_SEARCH_QUERY_BYTES,
    SearchBatch, SearchBounds, SearchCompileError, SearchDirection, SearchLayout, SearchOutcome,
    SearchPoint, SearchScanToken, SearchSpan, search, search_with,
};
#[cfg(unix)]
pub use term::default_pane_shell;
pub use term::{
    CommandCorrelationCapability, CommandFinished, CorrelatedCommandFinished, ForegroundJob,
    KeyboardClaims, LaunchOverrides, ProcessLaunch, ProtocolNotification, PtyEofProgress,
    PtyGeometry, PtyInputTail, PtyOutputSender, PtyReadProgress, PtyReadStatus, PtyStdin,
    PtyWriter, ScreenText, SelectionTextTooLarge, SessionLogFailure, SharedTerm, ShellActivity,
    Terminal, TerminalCapabilities, WorkingDirectoryPolicy, select_whole_buffer,
    selected_diagram_sources, selection_text_bounded, selection_text_for_copy,
};
// OSC 9;4 taskbar-progress state, surfaced by `Terminal::progress`
// (re-exported so the UI can name it without depending on kettle-vt directly).
pub use kettle_vt::Progress;
pub use kettle_vt::inline_marker::{InlineMarker, InlineNonce, strip_placeholders};
pub use kettle_vt::{
    CompletionCandidate, CompletionKind, CompletionList, CompletionUpdate, GraphicsBudget,
    GraphicsLimits, GraphicsReservation,
};

pub use kettle_vt::{CommandShell, CommandToken};
