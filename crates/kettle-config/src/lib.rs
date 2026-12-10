//! Ghostty-compatible configuration and bundled themes (TokyoNight Night by
//! default), the embedded Nerd Font, and Terminator-compatible keybindings.
//!
//! Cross-module invariants:
//! - `theme_filter.rs` is shared with `build.rs` via `include!` so compile-time
//!   theme bundling and runtime discovery always recognize the same files under
//!   `assets/themes/`.
//! - [`fuzzy`] is shared by both the command palette (`Ctrl+Shift+K`) and the
//!   SSH launcher (`Ctrl+Shift+S`), so ranking changes affect both.

pub mod color;
pub mod font;
#[cfg(any(test, feature = "fuzzing"))]
pub mod fuzzing;
pub mod fuzzy;
pub mod keybinds;
pub mod palette;
pub mod parse;
pub mod ssh_config;
pub mod template;
pub mod theme;
mod theme_filter;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use std::io::Read as _;

pub use color::Rgb;
pub use keybinds::{Action, Bindings, Key, Mods, Trigger};
pub use theme::Theme;

/// Default OS window title template.
pub const DEFAULT_WINDOW_TITLE_FORMAT: &str = "{title} — kettle";

/// Practical stand-in for "infinite" scrollback: ~10M lines (keeps memory
/// bounded while never realistically clipping history).
pub const INFINITE_SCROLLBACK: usize = 10_000_000;

/// Per-pane scrollback byte budget. `0` disables the byte cap and leaves the
/// line-count `scrollback` key as the only history limit.
pub const DEFAULT_SCROLLBACK_BYTES: usize = 64_000_000;
/// Mirrors `kettle_core::record::MIN_RECORD_BYTES`. kettle-config and
/// kettle-core are siblings, so the value is duplicated; kettle-core floors the
/// live policy regardless, and its
/// `min_record_bytes_clears_the_largest_possible_header` test pins the margin.
pub const MIN_RECORD_BYTES: u64 = 1024;
/// Mirrors `kettle_core::record::MIN_RECORD_DIRECTORY_BYTES`. Retention deletes
/// oldest-first, so a bare `500` from someone who meant megabytes would wipe the
/// namespace; reject it here instead of silently widening the blast radius.
pub const MIN_RECORD_DIRECTORY_BYTES: u64 = 1024 * 1024;
/// Largest accepted per-pane scrollback byte budget.
pub const MAX_SCROLLBACK_BYTES: usize = 1 << 40;
/// Largest text paste, by default (`paste-max-bytes`).
pub const PASTE_MAX_BYTES_DEFAULT: usize = 64 << 20;
/// `paste-max-bytes` accepts `PASTE_MAX_BYTES_MIN..=PASTE_MAX_BYTES_LIMIT`.
/// The ceiling bounds the memory one paste can take whatever the config
/// says: the clipboard read, the text and its encoded copy.
pub const PASTE_MAX_BYTES_MIN: usize = 1 << 10;
pub const PASTE_MAX_BYTES_LIMIT: usize = 256 << 20;
const NEAR_OPAQUE_BACKGROUND_OPACITY: f32 = 0.99;
const NATIVE_MATERIAL_BACKGROUND_OPACITY: f32 = 0.86;

const fn default_background_opacity(native_material_target: bool) -> f32 {
    if native_material_target {
        NATIVE_MATERIAL_BACKGROUND_OPACITY
    } else {
        NEAR_OPAQUE_BACKGROUND_OPACITY
    }
}

/// Default terminal background opacity for the current target.
///
/// macOS and Windows use a visible native material treatment. Other targets
/// stay nearly opaque whether native compositor blur is available or not.
pub const DEFAULT_BACKGROUND_OPACITY: f32 =
    default_background_opacity(cfg!(any(target_os = "macos", target_os = "windows")));

/// Default `font-size`, in logical px, for macOS (`true`) or any other target.
///
/// macOS terminals size text in points that are already logical px, and 13 is
/// the usual default there. GNOME Terminal and Windows Terminal size it in
/// points at 96 DPI, so their 11 pt and 12 pt defaults are about 14.7 px and
/// 16 px, and 13 px reads small beside them. 14 px keeps 149 columns on a
/// maximized 1280 logical px display with the bundled font and default padding,
/// past the 144 at which Claude Code's diff panel opens.
pub const fn default_font_size(macos: bool) -> f32 {
    if macos { 13.0 } else { 14.0 }
}

/// Default `font-size` for the current target; see [`default_font_size`].
pub const DEFAULT_FONT_SIZE: f32 = default_font_size(cfg!(target_os = "macos"));

/// Startup window geometry is specified in terminal cells, not pixels. Bounds
/// keep accidental huge/silly configs diagnostic instead of silently spawning
/// an unusable window.
pub const WINDOW_WIDTH_MIN: u32 = 20;
pub const WINDOW_WIDTH_MAX: u32 = 400;
pub const WINDOW_HEIGHT_MIN: u32 = 8;
pub const WINDOW_HEIGHT_MAX: u32 = 200;

/// Parse the standard true/false aliases, case-insensitively. A bare
/// `value != "false"` check would silently treat "no", "off", "0", and
/// "disabled" as `true`. Returns `None` on an unrecognized value so callers
/// keep the prior state (rather than silently flipping) and
/// `detect_malformed_values` can surface the typo.
pub(crate) fn parse_bool(s: &str) -> Option<bool> {
    match s.trim().to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" | "1" | "enabled" | "enable" | "y" => Some(true),
        "false" | "no" | "off" | "0" | "disabled" | "disable" | "n" => Some(false),
        _ => None,
    }
}

/// A `paste-max-bytes` value, or `None` outside its range.
fn parse_paste_max_bytes(s: &str) -> Option<usize> {
    parse_byte_size(s).filter(|n| (PASTE_MAX_BYTES_MIN..=PASTE_MAX_BYTES_LIMIT).contains(n))
}

pub(crate) fn parse_byte_size(s: &str) -> Option<usize> {
    let value = s.trim().replace('_', "");
    if value.is_empty() {
        return None;
    }
    let lower = value.to_ascii_lowercase();
    let (digits, multiplier): (&str, u128) = if let Some(v) = lower.strip_suffix("kib") {
        (v, 1024)
    } else if let Some(v) = lower.strip_suffix("kb") {
        (v, 1000)
    } else if let Some(v) = lower.strip_suffix('k') {
        (v, 1000)
    } else if let Some(v) = lower.strip_suffix("mib") {
        (v, 1024 * 1024)
    } else if let Some(v) = lower.strip_suffix("mb") {
        (v, 1000 * 1000)
    } else if let Some(v) = lower.strip_suffix('m') {
        (v, 1000 * 1000)
    } else if let Some(v) = lower.strip_suffix("gib") {
        (v, 1024 * 1024 * 1024)
    } else if let Some(v) = lower.strip_suffix("gb") {
        (v, 1000 * 1000 * 1000)
    } else if let Some(v) = lower.strip_suffix('g') {
        (v, 1000 * 1000 * 1000)
    } else {
        (lower.as_str(), 1)
    };
    let n = digits.parse::<u128>().ok()?;
    let bytes = n.checked_mul(multiplier)?;
    usize::try_from(bytes).ok()
}

/// Parse a `u32` written either as hex (`0x10de`, `10DE`) or decimal (`4318`).
/// Used for the GPU `gpu-vendor-id` / `gpu-device-id` pins, which the in-app
/// picker writes in hex (matching how PCI ids are conventionally displayed) but
/// which a hand-edited config may give in either form. `None` on garbage.
pub(crate) fn parse_hex_or_dec_u32(s: &str) -> Option<u32> {
    let t = s.trim();
    if let Some(hex) = t
        .strip_prefix("0x")
        .or_else(|| t.strip_prefix("0X"))
        .or_else(|| t.strip_prefix("#"))
    {
        return u32::from_str_radix(hex, 16).ok();
    }
    // Bare value: try decimal first, then hex (so `10de` still resolves).
    t.parse::<u32>()
        .ok()
        .or_else(|| u32::from_str_radix(t, 16).ok())
}

/// A window padding in pixels: finite and not negative. A negative padding
/// widens the grid past the window, and a large one asks for a grid of
/// `usize::MAX` columns.
fn valid_padding(value: &str) -> Option<f32> {
    value
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
}

/// Parse a portable `KEY=VALUE` environment assignment. The value may be empty
/// and may itself contain `=`; the name is intentionally restricted to the
/// POSIX/Windows-compatible subset so a checked config behaves the same on
/// Linux, Windows, and through WSLENV.
pub(crate) fn parse_env_assignment(s: &str) -> Option<(String, String)> {
    let (name, value) = s.split_once('=')?;
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    let mut chars = name.chars();
    let first = chars.next()?;
    if !(first == '_' || first.is_ascii_alphabetic()) {
        return None;
    }
    if !chars.all(|c| c == '_' || c.is_ascii_alphanumeric()) {
        return None;
    }
    Some((name.to_string(), value.to_string()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorStyle {
    Block,
    Underline,
    Bar,
}

/// Cursor treatment when its window or split pane lacks focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorUnfocusedStyle {
    Hollow,
    Hidden,
    Unchanged,
}

/// How the terminal reacts to `BEL`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BellMode {
    Off,
    /// Brief flash of the pane that rang (held back by `reduce-motion`), and
    /// a bell mark on the active tab for a bell in the focused pane until
    /// the user answers it.
    Visual,
    /// Request window attention (taskbar/dock urgency) when unfocused.
    Attention,
    /// Both the visual cues and window attention.
    Both,
}

/// Theme selection policy for explicit, forced-light, forced-dark and OS-following modes.
///
/// - `Explicit` — use the `theme = …` value (implicit for existing theme configs).
/// - `Light` — always use `light-theme`.
/// - `Dark` — always use `dark-theme`.
/// - `Auto` — the default: follow the OS dark-mode preference, falling
///   back to dark; if `theme-schedule` is configured, the schedule owns the
///   light/dark switch instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    Explicit,
    Light,
    Dark,
    #[default]
    Auto,
}

/// The `language` key: which language Kettle's own text uses. `Auto`, the
/// default, follows the operating system's locale, read once at startup. A
/// change applies on restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LanguagePreference {
    #[default]
    Auto,
    English,
    Spanish,
}

impl LanguagePreference {
    /// Every preference, in the order Settings lists them.
    pub const ALL: [Self; 3] = [Self::Auto, Self::English, Self::Spanish];

    /// The value written to the config file.
    pub const fn token(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::English => "en",
            Self::Spanish => "es",
        }
    }

    /// A config value: `auto`, `en` or `es`, in any case.
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|preference| value.trim().eq_ignore_ascii_case(preference.token()))
    }

    /// The language this preference selects. `os_locale` runs only for
    /// `Auto`; no locale, or one Kettle has no catalogue for, is English.
    pub fn resolve(self, os_locale: impl FnOnce() -> Option<String>) -> kettle_i18n::Language {
        match self {
            Self::English => kettle_i18n::Language::En,
            Self::Spanish => kettle_i18n::Language::Es,
            Self::Auto => os_locale()
                .map(|locale| kettle_i18n::language_for_locale(&locale))
                .unwrap_or(kettle_i18n::Language::En),
        }
    }
}

/// Terminator parity (terminatorlib/config.py:117
/// `case_sensitive`): scrollback-search case-sensitivity mode.
///
/// kettle defaults to `Smart` (ripgrep/vim semantics: case-
/// insensitive until the pattern contains any uppercase letter).
/// `Always` forces case-sensitive even for all-lowercase patterns
/// (matches Terminator's default), `Never` forces case-insensitive
/// even for mixed-case patterns. Maps to `kettle_core::search::
/// CaseSensitivity` at search time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchCaseSensitivity {
    #[default]
    Smart,
    Always,
    Never,
}

impl BellMode {
    pub fn visual(self) -> bool {
        matches!(self, BellMode::Visual | BellMode::Both)
    }
    pub fn attention(self) -> bool {
        matches!(self, BellMode::Attention | BellMode::Both)
    }
    /// Compose two bell flavors (used by the Terminator-
    /// compat `urgent_bell` + `visible_bell` arms which compose into
    /// kettle's unified `BellMode`). Idempotent: `compose(x, x) == x`.
    /// Pure.
    pub fn compose(self, other: BellMode) -> BellMode {
        match (
            self.visual() || other.visual(),
            self.attention() || other.attention(),
        ) {
            (true, true) => BellMode::Both,
            (true, false) => BellMode::Visual,
            (false, true) => BellMode::Attention,
            (false, false) => BellMode::Off,
        }
    }
}

/// OSC 52 clipboard policy. The **read** path lets a (possibly remote)
/// program read your system clipboard, so it is denied by default —
/// `Copy` allows programs to *set* the clipboard but not read it
/// (xterm/kitty-style safe default).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Osc52 {
    /// Ignore OSC 52 entirely.
    Off,
    /// Allow clipboard *writes* only (default).
    Copy,
    /// Allow clipboard *reads* (paste-back) only.
    Paste,
    /// Allow both.
    Both,
}

impl Osc52 {
    /// May a program set the clipboard via OSC 52?
    pub fn can_copy(self) -> bool {
        matches!(self, Osc52::Copy | Osc52::Both)
    }
    /// May a program read the clipboard via OSC 52 (`?` query)?
    pub fn can_paste(self) -> bool {
        matches!(self, Osc52::Paste | Osc52::Both)
    }
}

/// Which macOS Option key should behave as a terminal Alt modifier.
///
/// Unselected Option keys keep macOS text composition semantics instead: their
/// composed text reaches the terminal without an Alt/Meta prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MacosOptionAsAlt {
    #[default]
    None,
    Left,
    Right,
    Both,
}

impl MacosOptionAsAlt {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Left => "left",
            Self::Right => "right",
            Self::Both => "both",
        }
    }
}

/// Kettle's modified-Enter fallback before keyboard-protocol negotiation.
///
/// Xterm levels remain application-owned so enabling the fallback cannot turn
/// Ctrl+I into a distinct sequence for clients which still expect Tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ModifyOtherKeysMode {
    /// Preserve modified Enter only while the pane is running a recognized
    /// foreground composer that can consume the fallback.
    #[default]
    Auto,
    /// Preserve modified Enter until an application negotiates a protocol.
    Always,
    /// Do not add Kettle's fallback; negotiated protocols are still honored.
    Off,
}

impl ModifyOtherKeysMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Always => "always",
            Self::Off => "off",
        }
    }
}

/// Whether a default chord that a program in the pane also uses goes to the
/// program while it owns the keyboard. `Auto` (default) gives Shift+Arrow
/// (split resize) to such a program always, and a handful of other defaults
/// (jump to prompt, scrolling, Shift+Home/End, tab switching) only when
/// Kettle's action would do nothing and the view is not scrolled into
/// history. Copy is always Kettle's. `Off` makes every default chord Kettle's,
/// as in 4.8. A trigger the config binds itself is always Kettle's
/// ([`Config::keybinds_declared`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeybindYield {
    #[default]
    Auto,
    Off,
}

impl KeybindYield {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Off => "off",
        }
    }
}

/// Confirmation policy for terminal text pastes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PasteProtection {
    #[default]
    Auto,
    Always,
    Off,
}

impl PasteProtection {
    /// Whether this payload needs consent for a receiving terminal mode.
    pub fn confirms(self, text: &str, bracketed: bool) -> bool {
        match self {
            Self::Off => false,
            Self::Always => text.contains(['\n', '\r']) || ends_bracketed_paste_early(text),
            Self::Auto => {
                (!bracketed && text.chars().any(|c| c.is_control() && c != '\t'))
                    || ends_bracketed_paste_early(text)
            }
        }
    }
}

/// Whether `text` carries a bracketed-paste end marker, `ESC [ 201 ~` or its
/// C1 form: a paste that would close bracketed mode early and send the rest as
/// typed input. Kettle removes the marker in every mode; asking first tells the
/// user the text was crafted to do that.
fn ends_bracketed_paste_early(text: &str) -> bool {
    text.contains("\x1b[201~") || text.contains("\u{9b}201~")
}

/// Policy for pasting OS file references — a file copied in the file manager
/// (`CF_HDROP` on Windows, `text/uri-list` elsewhere) — into the focused pane
/// as a shell-quoted path. `On` (default) pastes the path(s); `Off` ignores a
/// clipboard file list and pastes only text. Explicit drag-and-drop still
/// pastes a path regardless of this policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteFiles {
    /// Ignore a clipboard file list (only text is pasted).
    Off,
    /// Paste clipboard file path(s) as shell-quoted text (default).
    On,
}

impl PasteFiles {
    /// Should a clipboard file list be pasted as path text?
    pub fn enabled(self) -> bool {
        matches!(self, PasteFiles::On)
    }
}

/// Policy for pasting a clipboard BITMAP — a screenshot from Win+Shift+S, the
/// Snipping Tool, macOS Cmd+Shift+4, GNOME Screenshot — into the focused pane.
/// Unlike a copied file, a captured screenshot puts raw pixels on the clipboard
/// with no file and no text behind it, so there is no path to quote until one is
/// materialized. `On` (default) writes the bitmap to a temporary PNG and pastes
/// that path; `Off` disables the branch, leaving a bitmap clipboard to fall
/// through to the (usually empty) text paste.
///
/// Distinct from [`PasteFiles`] because the privacy profile differs: pasting a
/// file only references bytes the user already stored, whereas this WRITES
/// captured screen content to disk. The files are owner-only, bounded, and
/// deleted when kettle exits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteImages {
    /// Ignore a clipboard bitmap.
    Off,
    /// Write it to a temporary PNG and paste that path (default).
    On,
}

impl PasteImages {
    /// Should a clipboard bitmap be materialized and pasted as a path?
    pub fn enabled(self) -> bool {
        matches!(self, PasteImages::On)
    }
}

fn parse_paste_policy(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "off" | "none" | "disabled" | "false" | "0" => Some(false),
        "on" | "enabled" | "true" | "1" => Some(true),
        _ => None,
    }
}

/// Whether the GUI session recorder is armed at launch (`record = on`). `Off`
/// (the default) records nothing; `On` starts an asciicast recording for the
/// window session, written into the configured `record-dir`. Recording captures
/// on-screen output verbatim — a terminal cannot tell a secret from normal
/// output — so review a trace before sharing it. The one-shot `--record` /
/// `--record-dir` launch flags override this policy for a single launch. See
/// docs/RECORDING.md.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RecordMode {
    /// Do not record automatically (default).
    #[default]
    Off,
    /// Record the session to the configured recording directory.
    On,
}

impl RecordMode {
    /// Should recording start automatically at launch?
    pub fn enabled(self) -> bool {
        matches!(self, RecordMode::On)
    }
}

/// macOS window chrome. Ignored on other platforms.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MacosTitlebarStyle {
    #[default]
    Tabs,
    Native,
}

/// Linux Wayland client chrome. Ignored for X11 and server decorations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LinuxTitlebarStyle {
    #[default]
    Tabs,
    Native,
}

/// When the tab bar is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabBarMode {
    /// Never shown.
    Off,
    /// Shown only when there is more than one tab.
    Auto,
    /// Always shown.
    Always,
}

/// Tab-strip edge; Left and Right use vertical layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabBarPos {
    Top,
    Bottom,
    Left,
    Right,
}

impl TabBarPos {
    /// Is this a vertical-strip orientation?
    pub fn is_vertical(self) -> bool {
        matches!(self, TabBarPos::Left | TabBarPos::Right)
    }
}

/// iTerm2 / kitty parity: status-bar position. A thin
/// strip showing HH:MM:SS · theme · focused pane title. Disabled by
/// default — turning it on subtracts one row from each pane's grid,
/// so chatty users with 80x24 budgets stay in control. A future update
/// adds CPU / MEM widgets via `sysinfo`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StatusBarMode {
    #[default]
    Off,
    Top,
    Bottom,
}

/// Terminator parity (terminatorlib/config.py:118
/// `background_type`): background style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BackgroundType {
    /// Solid color (Terminator + kettle default).
    #[default]
    Solid,
    /// Use the `background_image` file.
    Image,
    /// Procedural GPU starfield: a slow forward-flight field of soft-glowing,
    /// subtly-colored stars rendered by a WGSL fragment shader. True-color,
    /// perfectly looping, ~zero memory (no decoded frames). Needs no
    /// `background_image`. The look (slow drift, center-invisible cubic
    /// fade-in) is baked into the shader and is not configurable.
    Starfield,
    /// Transparent (uses `background_darkness` to dim).
    Transparent,
}

/// `text-renderer`: how pane (terminal grid) text is rasterized.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextRenderer {
    /// Cell-locked: every glyph is pinned to its grid cell (`col * cell_w`), the
    /// way Alacritty / kitty / WezTerm / Ghostty render. A fallback glyph whose
    /// advance ≠ the cell width (em-dashes, middle-dots, smart quotes, Nerd
    /// icons, CJK and ligature clusters) cannot shift the rest of its row off
    /// the grid that selection highlights, the block cursor and mouse
    /// hit-testing assume. The default.
    #[default]
    Grid,
    /// Legacy: the continuous glyphon layout (each row shaped as one
    /// advance-positioned run). A rollback escape hatch in case a
    /// font/emoji/ligature regression surfaces; slated for removal.
    Legacy,
}

/// `background-animation`: how an ANIMATED background (a `Starfield`, or an
/// animated GIF / APNG / animated WebP `background-image`) plays. Unlike
/// Ghostty's custom GLSL shaders — which pin the GPU to a high frame rate even
/// when idle — kettle advances on the media's own timestamps (or the starfield's
/// ~10 fps cap) and freezes when the window is minimized or fully occluded, so a
/// hidden window costs nothing. `reduce-motion` holds `Always` and
/// `WhenFocused` on their current frame. A still image ignores this entirely.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BackgroundAnimation {
    /// Always animate, even when the window is unfocused, because a wallpaper
    /// that only moves while focused feels broken. Still freezes when the
    /// window is minimized or occluded (it can't be seen). The default.
    #[default]
    Always,
    /// Animate only while the window is focused; freeze (zero idle cost) when it
    /// isn't. The battery-friendly choice.
    WhenFocused,
    /// Never animate; freeze on the first frame.
    Off,
}

/// `chrome-background`: the fill color of the window chrome strips (tab bar,
/// status bar, new-tab button) **when an image or starfield is in use**. The
/// chrome is drawn opaquely over the wallpaper so the animation cannot bleed
/// through; this picks that opaque color. Without a wallpaper, chrome derives
/// from the theme background independently of this setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChromeBackground {
    /// Use the theme's chrome color (`palette[8]`) over a wallpaper (default).
    #[default]
    Theme,
    /// Sample the wallpaper's average color, dimmed for text contrast, so the
    /// chrome feels "inspired by" the background. Recomputed per frame change.
    Auto,
    /// Solid black.
    Black,
    /// Solid white.
    White,
}

/// Terminator plugin parity: Lua
/// sandbox level. `Safe` is the default — Lua plugins can still
/// access the kettle.* APIs but the dangerous parts of the Lua
/// stdlib (os.execute, io.open, os.exit, package.loadlib) are nil'd
/// out. `Trusted` exposes everything; user explicitly opts in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LuaSandbox {
    /// Hooks, queries, notifications and theme changes work; the plugin cannot
    /// type into a pane or dispatch an action. The only level that actually
    /// prevents a plugin from running commands — see `Safe`.
    Restricted,
    /// The Lua stdlib functions that spawn processes or open files are nil'd.
    /// This is **not** a barrier against a hostile plugin: `kettle.send_text`
    /// types into your shell, and a newline in that text runs what it typed.
    /// It is a guard against a *careless* plugin reaching the filesystem or
    /// spawning something behind your back, and it is the default because the
    /// documented plugin API (`kettle.send_text("clear\n")`) depends on it.
    /// For a plugin you have not read, use `Restricted`.
    #[default]
    Safe,
    /// Full stdlib, including `os.execute` and `io.popen`.
    Trusted,
}

/// Terminator parity (terminatorlib/config.py:73
/// `focus`): focus mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FocusMode {
    /// Click to focus (Terminator + kettle default).
    #[default]
    Click,
    /// Focus follows mouse cursor.
    Sloppy,
    /// Use the OS / desktop-environment default.
    System,
}

/// Terminator parity (terminatorlib/config.py:75
/// `window_state`): initial window state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WindowState {
    /// Standard windowed (kettle + Terminator default).
    #[default]
    Normal,
    /// Maximize at launch.
    Maximise,
    /// Fullscreen at launch (no chrome).
    Fullscreen,
    /// Launch hidden — useful for Quake-style dropdown setups
    /// where `kettle --toggle` brings it up.
    Hidden,
}

/// Screen edge used by the dedicated quick terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QuickTerminalPosition {
    #[default]
    Top,
    Bottom,
    Left,
    Right,
    Center,
}

impl QuickTerminalPosition {
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "top" => Self::Top,
            "bottom" => Self::Bottom,
            "left" => Self::Left,
            "right" => Self::Right,
            "center" => Self::Center,
            _ => return None,
        })
    }

    pub fn token(self) -> &'static str {
        match self {
            Self::Top => "top",
            Self::Bottom => "bottom",
            Self::Left => "left",
            Self::Right => "right",
            Self::Center => "center",
        }
    }
}

/// A global chord must include a modifier and round-trip through Settings.
pub fn parse_quick_terminal_hotkey(value: &str) -> Option<keybinds::Trigger> {
    let trigger = keybinds::parse_symbolic_trigger(value)?;
    (!trigger.mods.is_empty()).then_some(trigger)
}

/// `gpu-power-preference`: which GPU wgpu should request the adapter from.
/// Default is `Auto`: let wgpu / the platform pick the adapter unless the user
/// pins a specific GPU. This is the least surprising cross-platform policy:
/// single-GPU machines show their only adapter, hybrid laptops avoid claiming a
/// discrete GPU is required, and users can still opt into `High` for dedicated
/// GPU headroom or `Low` for integrated/battery-friendly startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GpuPowerPreference {
    /// Prefer the low-power (typically integrated) adapter — fastest cold start
    /// on a dual-GPU laptop.
    Low,
    /// Prefer the high-performance adapter. On hybrid laptops this usually
    /// means the discrete/dedicated GPU; on single-GPU machines it may resolve
    /// to the only integrated adapter.
    High,
    /// No preference; let wgpu pick.
    #[default]
    Auto,
}

/// `renderer`: what draws Kettle's frames.
///
/// `Auto` draws on the CPU on Linux, presenting through shared memory with no
/// GPU driver loaded, and on the GPU elsewhere. `Cpu` asks for the CPU
/// renderer, which exists on Linux only; on macOS and Windows it is logged
/// and the GPU is used. `Gpu` always uses wgpu. A renderer that cannot start
/// falls back to the other one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RendererPreference {
    /// The CPU on Linux, the GPU elsewhere.
    #[default]
    Auto,
    /// Software rendering into shared memory (Linux).
    Cpu,
    /// wgpu, on the adapter the `gpu-*` keys select.
    Gpu,
}

impl RendererPreference {
    /// The config value: `auto`, `cpu` or `gpu`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Cpu => "cpu",
            Self::Gpu => "gpu",
        }
    }

    /// Parse a config value; `None` for anything else.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" | "automatic" => Some(Self::Auto),
            "cpu" | "software" => Some(Self::Cpu),
            "gpu" | "wgpu" => Some(Self::Gpu),
            _ => None,
        }
    }
}

/// `gpu-backend`: which wgpu graphics backend to request. `Auto`
/// uses Kettle's deterministic native order (DX12 on Windows, Metal on macOS,
/// Vulkan elsewhere). An explicit backend applies independently of a physical
/// GPU pin. If it is unavailable, Kettle logs the fallback and uses native
/// order so a stale cross-platform config cannot prevent startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GpuBackend {
    /// Use Kettle's deterministic native-first backend order.
    #[default]
    Auto,
    /// Direct3D 12 (Windows).
    Dx12,
    /// Vulkan (Windows / Linux).
    Vulkan,
    /// Metal (macOS).
    Metal,
    /// OpenGL / GLES (fallback).
    Gl,
}

/// Terminator parity (terminatorlib/config.py:107
/// `backspace_binding`): how Backspace key is encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BackspaceBinding {
    /// Send ASCII DEL (0x7f) — VTE convention + kettle default.
    #[default]
    AsciiDel,
    /// Send Ctrl-H (0x08).
    ControlH,
    /// Send the escape sequence `\e[3~`.
    EscapeSequence,
    /// Automatic per the TERM database.
    Automatic,
}

/// Terminator parity (terminatorlib/config.py:108
/// `delete_binding`): how Delete key is encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DeleteBinding {
    /// Send ASCII DEL (0x7f).
    AsciiDel,
    /// Send Ctrl-H.
    ControlH,
    /// Send the escape sequence `\e[3~` — VTE convention + kettle default.
    #[default]
    EscapeSequence,
    /// Automatic per the TERM database.
    Automatic,
}

/// Terminator parity (terminatorlib/config.py:71
/// `broadcast_default`): default broadcast scope when none set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BroadcastDefault {
    /// Broadcast to every pane in every window (Terminator's
    /// most-permissive mode).
    All,
    /// Broadcast within a per-tab group (kettle default — matches
    /// kettle's per-tab broadcast model).
    #[default]
    Group,
    /// Don't broadcast (each pane gets its own input).
    Off,
}

/// Terminator parity (terminatorlib/config.py:118
/// `exit_action`): what to do when the shell process exits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExitAction {
    /// Close successful processes; retain failed processes for inspection.
    #[default]
    CloseOnSuccess,
    /// Close the pane (the legacy Terminator default).
    Close,
    /// Re-spawn the shell. Useful for long-running session windows.
    Restart,
    /// Keep the pane open with the dead shell visible (so the user
    /// can read final output / scrollback before manually closing).
    Hold,
}

/// The `agent-server` setting, owned by `kettle-ctl` with the policy it feeds.
pub use kettle_ctl::AgentServer;

/// Terminator parity (terminatorlib/config.py:79
/// `ask_before_closing`): when to show the close-confirmation dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AskBeforeClosing {
    /// Always show the dialog, even with one idle pane.
    Always,
    /// `busy` (the default): ask when a running foreground command or non-shell
    /// job is active in any pane being closed; idle shells close immediately.
    #[default]
    Busy,
    /// `busy-or-multiple`: ask when multiple non-idle panes would close or a
    /// command is running in a closed pane.
    BusyOrMultiple,
    /// Show the dialog only when >=2 non-idle panes would be closed.
    MultipleTerminals,
    /// Never show the dialog. Close immediately.
    Never,
}

/// Theme schedules use explicit coordinates and never geolocate the user.
///
/// `Clock { dark_at, light_at }` flips between dark and light at
/// the wall-clock times (local). E.g.
/// `theme-schedule = 18:00 dark, 06:00 light` reads as: dark from
/// 18:00 to 06:00 the next day, light from 06:00 to 18:00.
///
/// `SunriseSunset { lat, long }` switches at the sunrise and sunset that
/// [`sunrise_sunset_utc_secs`] computes for the configured lat/long.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ThemeSchedule {
    Clock {
        dark_at: (u8, u8),
        light_at: (u8, u8),
    },
    /// Switch theme at sunrise (→ light) and sunset (→ dark) computed
    /// from configured lat/long. Privacy posture: kettle does NOT do
    /// IP-geo or OS-location lookups; `theme-schedule-lat` and
    /// `theme-schedule-long` are supplied explicitly.
    SunriseSunset { lat: f64, long: f64 },
}

/// Pure decision for `ThemeSchedule::Clock`.
///
/// Given the current wall-clock time (hour, minute), returns `true`
/// when it should be dark right now and `false` when it should be light.
///
/// The schedule "dark at H1:M1, light at H2:M2" means: dark when
/// current time is in `[H1:M1, H2:M2)` (where the range can wrap
/// past midnight; e.g. `18:00 → 06:00` wraps).
///
/// Pure — entirely a function of `now_hm` + the schedule. Drift
/// guard `schedule_decision_clock_walks_boundaries` covers the
/// 4 representative shapes (normal day, wrap past midnight,
/// exactly-on-boundary, dawn = dusk degenerate).
pub fn schedule_decision_clock(now_hm: (u8, u8), schedule: ThemeSchedule) -> bool {
    // SunriseSunset has its own helper (`schedule_decision_sunrise`);
    // this one only handles Clock and defensively defaults to light
    // otherwise, to keep the caller pure.
    let ThemeSchedule::Clock { dark_at, light_at } = schedule else {
        return false;
    };
    let now = (now_hm.0 as u32) * 60 + (now_hm.1 as u32);
    let dark = (dark_at.0 as u32) * 60 + (dark_at.1 as u32);
    let light = (light_at.0 as u32) * 60 + (light_at.1 as u32);
    if dark == light {
        // Degenerate: dawn equals dusk. Default to light (the
        // less-disruptive choice for a presumably-misconfigured
        // schedule).
        return false;
    }
    if dark < light {
        // Same-day window: dark in [dark, light).
        now >= dark && now < light
    } else {
        // Wraps past midnight: dark in [dark, 24:00) ∪ [00:00, light).
        now >= dark || now < light
    }
}

/// Parse a `theme-schedule = HH:MM dark, HH:MM light`
/// value into `Option<ThemeSchedule>`. Either tag-order is OK
/// (`HH:MM light, HH:MM dark` works too); whitespace is flexible.
///
/// Returns `None` on any malformed input — invalid HH:MM, missing
/// comma, missing role tag, hour > 23, minute > 59. Strict parse
/// keeps `--check-config` flagging real misconfigurations.
///
/// Pure — string-in, optional-schedule-out. Unit-testable.
pub fn parse_theme_schedule(value: &str) -> Option<ThemeSchedule> {
    let value = value.trim();
    // `theme-schedule = sunrise/sunset` is the sunrise-mode trigger.
    // The actual lat/long live in their own config keys; parse_collect
    // patches them over this 0.0/0.0 placeholder after parsing.
    let lowered = value.to_ascii_lowercase();
    if matches!(
        lowered.as_str(),
        "sunrise/sunset" | "sunrise-sunset" | "sunrise_sunset" | "solar" | "auto"
    ) {
        return Some(ThemeSchedule::SunriseSunset {
            lat: 0.0,
            long: 0.0,
        });
    }
    let (a, b) = value.split_once(',')?;
    let parse_entry = |s: &str| -> Option<((u8, u8), &'static str)> {
        let s = s.trim();
        let (time_part, role) = s.rsplit_once(' ')?;
        let role = match role.trim().to_ascii_lowercase().as_str() {
            "dark" => "dark",
            "light" => "light",
            _ => return None,
        };
        let (h, m) = time_part.trim().split_once(':')?;
        let h: u8 = h.trim().parse().ok()?;
        let m: u8 = m.trim().parse().ok()?;
        if h > 23 || m > 59 {
            return None;
        }
        Some(((h, m), role))
    };
    let (entry_a_time, entry_a_role) = parse_entry(a)?;
    let (entry_b_time, entry_b_role) = parse_entry(b)?;
    if entry_a_role == entry_b_role {
        return None;
    }
    let (dark_at, light_at) = if entry_a_role == "dark" {
        (entry_a_time, entry_b_time)
    } else {
        (entry_b_time, entry_a_time)
    };
    Some(ThemeSchedule::Clock { dark_at, light_at })
}

/// Compute UTC sunrise + sunset (seconds-of-day) for a given
/// `day_of_year` (1..=366) + latitude + longitude. Uses the well-known
/// NOAA simplified algorithm, accurate to ~1 minute at temperate
/// latitudes. It degrades near the poles, where the sun may not rise/set
/// on some days (returns `None` for polar-day or polar-night).
///
/// Pure — no env, no clock, no dep. Unit-testable against
/// known fixtures.
///
/// Returns `Some((sunrise_secs, sunset_secs))` in UTC seconds-of-day.
pub fn sunrise_sunset_utc_secs(
    day_of_year: u16,
    lat_deg: f64,
    long_deg: f64,
) -> Option<(u32, u32)> {
    match solar_events(day_of_year, lat_deg, long_deg) {
        SolarEvents::RiseSet(sunrise, sunset) => Some((sunrise, sunset)),
        SolarEvents::PolarDay | SolarEvents::PolarNight => None,
    }
}

enum SolarEvents {
    RiseSet(u32, u32),
    PolarDay,
    PolarNight,
}

fn solar_events(day_of_year: u16, lat_deg: f64, long_deg: f64) -> SolarEvents {
    let n = day_of_year as f64;
    // Solar declination (simplified — Spencer's formula).
    // Range: ±23.45° over the year.
    let gamma = 2.0 * std::f64::consts::PI * (n - 1.0) / 365.0;
    let decl = 0.006918 - 0.399912 * gamma.cos() + 0.070257 * gamma.sin()
        - 0.006758 * (2.0 * gamma).cos()
        + 0.000907 * (2.0 * gamma).sin()
        - 0.002697 * (3.0 * gamma).cos()
        + 0.001480 * (3.0 * gamma).sin();
    // Equation of time (minutes).
    let eot_min = 229.18
        * (0.000075 + 0.001868 * gamma.cos()
            - 0.032077 * gamma.sin()
            - 0.014615 * (2.0 * gamma).cos()
            - 0.040849 * (2.0 * gamma).sin());
    // Hour angle for sunrise (when zenith = 90.833° to account
    // for atmospheric refraction).
    let lat_rad = lat_deg.to_radians();
    let zenith = (90.833_f64).to_radians();
    let cos_h = (zenith.cos() - lat_rad.sin() * decl.sin()) / (lat_rad.cos() * decl.cos());
    if !(-1.0..=1.0).contains(&cos_h) {
        return if cos_h > 1.0 {
            SolarEvents::PolarNight
        } else {
            SolarEvents::PolarDay
        };
    }
    let h_deg = cos_h.acos().to_degrees();
    // Solar noon in UTC minutes: 720 - 4*longitude - eot_min.
    let solar_noon_min = 720.0 - 4.0 * long_deg - eot_min;
    let h_min = 4.0 * h_deg;
    let sunrise_min = solar_noon_min - h_min;
    let sunset_min = solar_noon_min + h_min;
    // Wrap into [0, 1440) — sun events can fall outside the
    // calendar day in UTC (e.g. east longitudes push sunrise
    // before UTC midnight).
    let wrap = |m: f64| -> u32 {
        let mut m = m;
        while m < 0.0 {
            m += 1440.0;
        }
        while m >= 1440.0 {
            m -= 1440.0;
        }
        (m * 60.0) as u32
    };
    SolarEvents::RiseSet(wrap(sunrise_min), wrap(sunset_min))
}

/// Pure decision helper for `ThemeSchedule::SunriseSunset`. Returns
/// `true` = should be dark, `false` = should be light.
///
/// Wraps `sunrise_sunset_utc_secs`:
///   - sunrise has not occurred yet → dark
///   - between sunrise and sunset → light
///   - past sunset → dark
///   - polar day → light (default)
///   - polar night → dark (default)
///
/// Pure — input is wall-clock seconds + lat/long + day_of_year.
pub fn schedule_decision_sunrise(
    now_secs_of_day_utc: u32,
    day_of_year: u16,
    lat_deg: f64,
    long_deg: f64,
) -> bool {
    let (sunrise, sunset) = match solar_events(day_of_year, lat_deg, long_deg) {
        SolarEvents::RiseSet(sunrise, sunset) => (sunrise, sunset),
        SolarEvents::PolarDay => return false,
        SolarEvents::PolarNight => return true,
    };
    // Handle the case where sunrise > sunset (sun event crosses
    // UTC midnight). In that case the *light* window wraps.
    if sunrise <= sunset {
        !(now_secs_of_day_utc >= sunrise && now_secs_of_day_utc < sunset)
    } else {
        // Light wraps past midnight: [sunrise, 24:00) ∪ [00:00, sunset).
        !(now_secs_of_day_utc >= sunrise || now_secs_of_day_utc < sunset)
    }
}

/// Pure helper that picks the right theme name given the current
/// `ThemeMode`, the configured `light_theme` / `dark_theme` /
/// `theme_name` triple, and the detected OS dark-mode preference
/// (Some(true)=dark, Some(false)=light, None=can't tell).
///
/// Returns the canonical name of the palette to apply, using Catppuccin Mocha
/// for an unknown name. Returns `None` when the name is unset or already active.
///
/// Modes:
///
/// - `Explicit`: returns `None` (cfg.theme is the authority).
/// - `Light` and `Dark`: select the configured theme for that side.
/// - `Auto` with `Some(is_dark)`: returns dark/light based on flag.
/// - `Auto` with `None`: selects the dark side.
///
/// Pure: no `&self`, no env, no clock; entirely a function of its
/// 5 inputs. kettle-ui calls it on an OS theme change and at each
/// `theme-schedule` boundary.
pub fn resolve_theme_for_mode(
    mode: ThemeMode,
    current: &str,
    light: &str,
    dark: &str,
    os_dark: Option<bool>,
) -> Option<String> {
    let target = match mode {
        ThemeMode::Explicit => return None,
        ThemeMode::Light => light,
        ThemeMode::Auto if os_dark == Some(false) => light,
        ThemeMode::Dark | ThemeMode::Auto => dark,
    };
    if target.trim().is_empty() {
        return None;
    }
    let name = Theme::name_or_fallback(target);
    (!name.eq_ignore_ascii_case(current)).then(|| name.to_string())
}

impl AskBeforeClosing {
    /// Scope-count part of the close-confirmation policy; active command checks
    /// run in `kettle-ui` via [`asks_for_busy`](Self::asks_for_busy).
    pub fn should_prompt(self, scope_count: usize) -> bool {
        match self {
            AskBeforeClosing::Never | AskBeforeClosing::Busy => false,
            AskBeforeClosing::Always => true,
            AskBeforeClosing::MultipleTerminals | AskBeforeClosing::BusyOrMultiple => {
                scope_count > 1
            }
        }
    }

    /// Whether closing should check for an active non-shell foreground command.
    pub fn asks_for_busy(self) -> bool {
        matches!(
            self,
            AskBeforeClosing::Busy | AskBeforeClosing::BusyOrMultiple
        )
    }
}

/// Whether a new pane's `PATH` gets the running Kettle's directory when no
/// `kettle` is on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AddKettleToPath {
    /// Append the directory, after everything on the `PATH`, when nothing on
    /// it is an executable `kettle`.
    #[default]
    Auto,
    /// Leave the `PATH` as configured.
    Off,
}

/// How a manually opened media item is presented.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MediaOpenMode {
    /// Center over the owning split without resizing its terminal.
    #[default]
    Overlay,
    /// Open in the configured preview lane.
    Lane,
}

/// The side of its pane a preview lane opens on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PreviewLaneSide {
    /// Below the terminal, which keeps its columns.
    #[default]
    Bottom,
    /// Beside the terminal, which keeps its rows.
    Right,
}

/// When a detected link (a URL or path Kettle found in the output) is
/// underlined (`link-underline`). OSC 8 links keep their dotted resting
/// underline either way, since their text need not look like a link.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LinkUnderline {
    /// Only while the pointer is over it.
    #[default]
    Hover,
    /// At rest too, as a thin dim line.
    Always,
}

impl LinkUnderline {
    /// The documented spelling of a value, case-insensitively.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "hover" => Some(Self::Hover),
            "always" => Some(Self::Always),
            _ => None,
        }
    }
}

/// Whether Kettle avoids motion it would start on its own (`reduce-motion`):
/// a video's preview looping while the pointer rests on its lane, the
/// visual-bell flash, the toasts' fade, the quick terminal's slides and an
/// animated background, which holds its frame. A preview the user starts
/// plays either way, and the bell mark on the tab shows either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReduceMotion {
    /// Follow macOS Reduce Motion, or the Linux Settings portal and, where
    /// it has no preference, GNOME's `enable-animations`. If the desktop says
    /// neither, motion is allowed.
    #[default]
    Auto,
    /// Always avoid it.
    On,
    /// Never avoid it.
    Off,
}

/// When the per-pane scrollback scrollbar is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollbarMode {
    Never,
    /// Visible whenever the pane has scrollback history (not only
    /// while scrolled back). Drawn as a dim thumb in a faint full-height
    /// channel at rest, and wider and brighter while the pointer hovers the
    /// bar, the view is scrolled back, or the thumb is being dragged — an
    /// overlay-scrollbar look that stays out of the way but is always
    /// grabbable with the mouse.
    Auto,
    /// Like `Auto`, but the channel is drawn even when there is no
    /// scrollback yet (a permanent right-edge channel), and the bar keeps one
    /// width while there is history.
    Always,
}

/// Policy for loading and saving the default last session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreSession {
    /// Follow macOS window persistence, restore on Linux, and open fresh
    /// on Windows.
    Auto,
    Always,
    Never,
}

impl RestoreSession {
    fn parse(value: &str) -> Option<Self> {
        if value.trim().eq_ignore_ascii_case("auto") {
            Some(Self::Auto)
        } else {
            parse_bool(value).map(|on| if on { Self::Always } else { Self::Never })
        }
    }

    pub fn token(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Always => "true",
            Self::Never => "false",
        }
    }

    /// Resolve without accessing OS state. App preferences override global
    /// preferences, including an explicit false. macOS keeps windows when
    /// neither domain defines NSQuitAlwaysKeepsWindows.
    pub fn resolve(self, macos: bool, app: Option<bool>, global: Option<bool>) -> bool {
        match self {
            Self::Auto => macos && app.or(global).unwrap_or(true),
            Self::Always => true,
            Self::Never => false,
        }
    }
}

/// Stable-channel update behavior for official installer-owned builds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdatePolicy {
    /// Never contact the release feed automatically.
    Off,
    /// Check at most once per day and show a passive notification.
    Notify,
    /// Check at most once per day and install an authenticated update in the
    /// background. The running process is never restarted automatically.
    Auto,
}

/// Ghostty `resize-overlay` parity: when the transient
/// `cols×rows` chip is shown during a live window resize.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeOverlayMode {
    /// Every resize, including the initial window placement.
    Always,
    Never,
    /// Every resize EXCEPT the first one after window creation (the
    /// initial placement isn't a user action) and those that enter or leave
    /// fullscreen or maximized, which the window manager makes in one step.
    AfterFirst,
}

/// Whether shell-provided completion candidates may appear at the top of the
/// active pane. `Off` is a full opt-out: the shell integration leaves every
/// stock key binding alone and Kettle draws nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionOverlayMode {
    Auto,
    Off,
}

/// One OpenType feature override: a 4-byte tag (space-padded, e.g. `liga`,
/// `calt`, `ss01`, `zero`, `cv01`) and its value (`0` = off, `1` = on, or a
/// font-specific alternate index).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FontFeature {
    pub tag: [u8; 4],
    pub value: u32,
}

impl FontFeature {
    /// Parse one `font-feature` token. Accepts the common dialects:
    /// `liga` / `+liga` / `liga on` / `liga=1` (enable),
    /// `-liga` / `liga off` / `liga=0` (disable), `cv01=2` / `ss05 3`
    /// (explicit value). Tag = 1–4 ASCII alphanumerics, right-padded with
    /// spaces. Returns `None` if it isn't a well-formed feature token.
    pub fn parse(tok: &str) -> Option<FontFeature> {
        let tok = tok.trim();
        if tok.is_empty() {
            return None;
        }
        let (mut name, mut value): (&str, Option<u32>) = (tok, None);
        // Leading +/- sign form.
        if let Some(rest) = tok.strip_prefix('-') {
            name = rest;
            value = Some(0);
        } else if let Some(rest) = tok.strip_prefix('+') {
            name = rest;
            value = Some(1);
        }
        // `tag=N`, `tag N`, `tag on`, `tag off` forms.
        if value.is_none() {
            let split = name
                .split_once('=')
                .or_else(|| name.split_once(char::is_whitespace));
            if let Some((n, v)) = split {
                name = n.trim();
                let v = v.trim();
                value = Some(match v {
                    "on" | "true" | "yes" => 1,
                    "off" | "false" | "no" => 0,
                    _ => v.parse().ok()?,
                });
            }
        }
        let name = name.trim();
        if name.is_empty() || name.len() > 4 || !name.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return None;
        }
        // OpenType feature tags are case-sensitive: the spec defines every
        // standard tag in *lowercase* (`liga`, `clig`, `calt`, `cv01`,
        // `ss05`…). A user writing `font-feature = LIGA on` would otherwise
        // store an uppercase tag, which (a) fails `is_ligature()` so the
        // coarse `font_ligatures` config flag stays stale, and (b) wouldn't
        // be recognized by the cosmic-text / harfbuzz shaper downstream.
        // Lowercase here so both checks see the canonical form. (Numeric
        // chars like `cv01` are unaffected by the lowercasing.)
        let mut tag = [b' '; 4];
        tag[..name.len()].copy_from_slice(name.as_bytes());
        for b in tag.iter_mut() {
            b.make_ascii_lowercase();
        }
        Some(FontFeature {
            tag,
            value: value.unwrap_or(1),
        })
    }

    /// Whether this token toggles a ligature-class feature (so the coarse
    /// `font_ligatures` flag stays consistent with explicit settings).
    pub fn is_ligature(&self) -> bool {
        matches!(&self.tag, b"liga" | b"clig" | b"calt" | b"dlig")
    }
}

#[derive(Debug, Clone, Default)]
pub struct ThemeOverrides {
    palette: Vec<(usize, Rgb)>,
    background: Option<Rgb>,
    foreground: Option<Rgb>,
    cursor: Option<Rgb>,
    cursor_text: Option<Rgb>,
    selection_background: Option<Rgb>,
    selection_foreground: Option<Rgb>,
}

impl ThemeOverrides {
    fn apply(&self, theme: &mut Theme) {
        for &(i, c) in &self.palette {
            if i < 16 {
                if i == 4 && theme.accent == theme.palette[4] {
                    theme.accent = c;
                }
                theme.palette[i] = c;
            }
        }
        for (slot, value) in [
            (&mut theme.background, self.background),
            (&mut theme.foreground, self.foreground),
            (&mut theme.cursor, self.cursor),
            (&mut theme.cursor_text, self.cursor_text),
            (&mut theme.selection_background, self.selection_background),
            (&mut theme.selection_foreground, self.selection_foreground),
        ] {
            if let Some(color) = value {
                *slot = color;
            }
        }
        if self.selection_foreground.is_some() {
            theme.selection_foreground_explicit = true;
            theme.selection_foreground_user = true;
        }
        if self.selection_background.is_some() {
            theme.selection_background_user = true;
        }
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    /// Keys this config sets that kettle accepts but does not act on — see
    /// [`Config::INERT_KEYS`]. Populated at parse time so `--check-config` can
    /// say so rather than letting the setting look like it works.
    pub inert_keys: Vec<String>,
    pub font_family: String,
    /// Per-style family overrides (fall back to `font_family`).
    pub font_family_bold: Option<String>,
    pub font_family_italic: Option<String>,
    pub font_family_bold_italic: Option<String>,
    /// Logical px; [`DEFAULT_FONT_SIZE`] when the config sets none.
    pub font_size: f32,
    pub theme_name: String,
    pub theme: Theme,
    pub theme_overrides: ThemeOverrides,
    pub scrollback: usize,
    pub scrollback_bytes: usize,
    pub padding_x: f32,
    pub padding_y: f32,
    pub background_opacity: f32,
    /// Ask the window system to blur content behind Kettle. Where it cannot
    /// (X11, Wayland without KWin's blur protocol, Windows without its system
    /// backdrop), the window keeps the configured opacity without blur. A
    /// window only receives an alpha-capable surface when this or a sub-1.0
    /// composed background alpha asks for one, so turning it on takes full
    /// effect in windows opened afterwards.
    pub window_blur: bool,
    pub completion_overlay: CompletionOverlayMode,
    pub cursor_style: CursorStyle,
    pub cursor_unfocused_style: CursorUnfocusedStyle,
    pub cursor_blink: bool,
    /// macOS: once a window has been idle for a blink half-period, the window
    /// server blinks the cursor in a Core Animation layer and Kettle stops
    /// drawing until something else changes. Off keeps redrawing the window
    /// at every blink. Parsed but inert elsewhere.
    pub macos_cursor_blink_layer: bool,
    pub bell: BellMode,
    /// OSC 52 clipboard policy (default: writes only).
    pub osc52: Osc52,
    /// Show throttled notices after successful program clipboard writes.
    pub osc52_notify: bool,
    /// Which macOS Option key acts as terminal Alt. Parsed but inert elsewhere.
    pub macos_option_as_alt: MacosOptionAsAlt,
    /// Kettle's modified-Enter fallback before a client negotiates key encoding.
    pub modify_other_keys: ModifyOtherKeysMode,
    /// Whether default chords a program also uses go to a program that owns
    /// the keyboard (see [`KeybindYield`]).
    pub keybind_yield: KeybindYield,
    /// Paste a clipboard file list (e.g. a file copied in Explorer) as a
    /// shell-quoted path (default: on). See [`PasteFiles`].
    pub paste_files: PasteFiles,
    /// Confirm unsafe or multi-line terminal pastes (default: auto).
    pub paste_protection: PasteProtection,
    /// Largest text paste in bytes; a larger one is refused, never cut
    /// short (default [`PASTE_MAX_BYTES_DEFAULT`]).
    pub paste_max_bytes: usize,
    /// Paste a clipboard BITMAP (screenshot) as a temporary-PNG path.
    pub paste_images: PasteImages,
    /// Show a short-lived thumbnail receipt after the initiating pane queues a
    /// clipboard bitmap's temporary path. Off avoids allocating preview pixels;
    /// this never previews arbitrary pasted paths.
    pub paste_image_preview: bool,
    /// Show a short-lived receipt for an explicitly copied or dropped video
    /// file. Kettle never scans terminal text or path-like output for media.
    pub paste_video_preview: bool,
    /// `video-preview-hover`: loop a video's silent preview while the pointer
    /// rests on its lane, for at most four seconds, from frames the lane
    /// already holds. Off by default; [`Config::reduce_motion`] can hold it
    /// back.
    pub video_preview_hover: bool,
    /// `reduce-motion`: whether Kettle avoids motion it would start on its
    /// own. See [`ReduceMotion`].
    pub reduce_motion: ReduceMotion,
    /// Arm the GUI session recorder at launch (`record = on`). Off by default.
    /// Recording captures on-screen output verbatim; typed keystrokes are
    /// redacted to tokens unless [`Config::record_raw_input`] is on. The window
    /// title carries `[REC]` while active. See [`RecordMode`] and
    /// docs/RECORDING.md.
    pub record: RecordMode,
    /// Directory that `record = on` writes per-session asciicast traces into.
    /// Unset resolves to `<config-dir>/recordings`. Ignored when recording is
    /// off or an explicit `--record PATH` is given for the launch.
    pub record_dir: Option<PathBuf>,
    /// Capture RAW typed characters (including passwords) instead of redacted
    /// key tokens while recording. A SEPARATE, explicit opt-in from `record`;
    /// off by default. The window title shows `[REC RAW]` while active so
    /// literal-keystroke capture is never silent.
    pub record_raw_input: bool,
    /// Recording retention overrides. `None` means kettle-core's default; the
    /// values live there so the sibling crates cannot drift.
    pub record_max_bytes: Option<u64>,
    pub record_max_files: Option<usize>,
    pub record_max_directory_bytes: Option<u64>,
    pub tab_bar: TabBarMode,
    pub tab_bar_pos: TabBarPos,
    pub macos_titlebar_style: MacosTitlebarStyle,
    pub linux_titlebar_style: LinuxTitlebarStyle,
    /// Status-bar mode. See [`StatusBarMode`].
    pub status_bar: StatusBarMode,
    /// Terminator parity (terminatorlib/config.py:75
    /// `borderless`): hide OS window decorations. Useful for tiling
    /// window managers + Quake-style dropdown setups where the host
    /// chrome is redundant.
    pub borderless: bool,
    /// Terminator parity (terminatorlib/config.py:78
    /// `always_on_top`): keep the kettle window above other
    /// windows. Best-effort per OS (Wayland respects compositor
    /// rules; X11 + macOS + Windows mostly honor it).
    pub always_on_top: bool,
    /// Terminator parity (terminatorlib/config.py:111
    /// `allow_bold`): when false, suppress bold text rendering
    /// (everything renders plain regardless of SGR 1). Useful on
    /// monospace fonts that lack a bold companion.
    pub allow_bold: bool,
    /// Terminator parity (terminatorlib/config.py:130
    /// `bold_is_bright`): when true, SGR 1 (bold) for indices
    /// 0-7 maps to the bright variant (8-15). xterm convention.
    pub bold_is_bright: bool,
    /// Terminator parity (terminatorlib/config.py:120
    /// `link_single_click`): when true, single-click on a URL
    /// opens it (kettle default: Ctrl+click). PuTTY/iTerm2-style.
    pub link_single_click: bool,
    /// `link-underline`: `hover` (default) underlines a detected URL or path
    /// only while it is hovered; `always` also draws a thin dim line at
    /// rest. OSC 8 links rest dotted in both modes.
    pub link_underline: LinkUnderline,
    /// Terminator parity (terminatorlib/config.py:91
    /// `clear_select_on_copy`): when true, the selection is
    /// deselected after Copy (default: keep selected, so user can
    /// re-copy).
    pub clear_select_on_copy: bool,
    /// Terminator parity (terminatorlib/config.py:128
    /// `disable_mousewheel_zoom`): when true, Ctrl+wheel doesn't
    /// change font size (lets terminal-based scroll-wheel users
    /// avoid accidental zooms).
    pub disable_mousewheel_zoom: bool,
    /// Terminator parity (terminatorlib/config.py:88
    /// `disable_mouse_paste`): when true, middle-click paste is
    /// disabled. Useful for terminal-of-last-resort use cases
    /// where you don't want clipboard content to leak in via
    /// accidental middle-clicks.
    pub disable_mouse_paste: bool,
    /// Terminator parity (terminatorlib/config.py:89
    /// `putty_paste_style`): when true, right-click pastes (PuTTY/
    /// Windows convention). When false, right-click opens the
    /// context menu (kettle default + Linux convention).
    pub putty_paste_style: bool,
    /// Terminator parity (terminatorlib/config.py:90
    /// `smart_copy`): when true, Ctrl+Shift+C is a no-op when no
    /// selection exists (passes through to the shell). When false,
    /// the key is always consumed.
    pub smart_copy: bool,
    /// Terminator parity (terminatorlib/config.py:93
    /// `invert_search`): when true, scrollback search goes from
    /// the bottom up (newest matches first) instead of the default
    /// top-down (oldest first).
    pub invert_search: bool,
    /// Terminator parity: when true (default), scrollback search
    /// wraps around — advancing past the last match returns to the first. When
    /// false, Next stops at the last match and Previous stops at the first.
    pub search_wrap: bool,
    /// Vim-style navigation in kettle's menus and overlays
    /// (default ON). List overlays — context menu, new-tab dropdown,
    /// settings panel — take `j`/`k` (down/up, wrapping), `g`/`G`
    /// (first/last), `Ctrl+d`/`Ctrl+u` (half page); in the context menu
    /// and new-tab dropdown `h` goes back/closes and `l` drills in /
    /// activates, while in the settings panel `h`/`l` step the
    /// highlighted row's value (same as `←`/`→`); confirm dialogs take
    /// `y`/`n`. Text-input
    /// overlays with a selection list (palette, search, layout picker) keep
    /// letters for typing and use `Ctrl+j`/`Ctrl+k` (plus the
    /// `Ctrl+n`/`Ctrl+p` telescope/fzf idiom) to move it. When enabled, the
    /// context menu's mnemonic auto-assignment skips the nav letters so no
    /// row silently loses its hotkey; all other mnemonics and the
    /// type-to-search prefix keep working. Set `false` to restore plain
    /// arrow-key navigation everywhere.
    pub vim_menu_nav: bool,
    /// Terminator parity (terminatorlib/config.py:117
    /// `case_sensitive`): scrollback-search case-sensitivity
    /// override. kettle's default is `smart` (ripgrep/vim:
    /// insensitive until the pattern has any uppercase). `always`
    /// forces sensitive (Terminator's default), `never` forces
    /// insensitive.
    pub search_case_sensitive: SearchCaseSensitivity,
    /// Terminator parity (terminatorlib/config.py:114
    /// `term`): TERM environment variable for spawned shells.
    /// Default `xterm-256color` matches Terminator's own default.
    pub term: String,
    /// Terminator parity (terminatorlib/config.py:115
    /// `colorterm`): COLORTERM environment variable. Default
    /// `truecolor` signals 24-bit color support to programs that
    /// honor it (vim, nvim, tmux, ...).
    pub colorterm: String,
    /// User-defined environment variables for spawned panes. Repeatable
    /// `env = KEY=VALUE`; applied before Kettle's terminal identity vars so
    /// `term` / `colorterm` remain the authoritative way to change those.
    pub env: Vec<(String, String)>,
    /// Terminator parity (terminatorlib/config.py:122
    /// `login_shell`): when true, spawn the shell a `command` names with
    /// `-l` (login shell semantics — reads /etc/profile, ~/.profile,
    /// ~/.bash_profile, ...). The default shell always starts as a login
    /// shell. Default false matches Terminator.
    pub login_shell: bool,
    /// Auto-load the bundled integration into default or bare explicit bash,
    /// zsh and fish shells on Unix, and PowerShell on Windows. User startup
    /// runs before the hooks. `auto` (default) enables injection; `off` disables
    /// it. Legacy boolean values remain accepted. Commands with arguments and
    /// wrappers are left alone. See docs/SHELL-INTEGRATION.md.
    pub shell_integration: bool,
    /// Terminator parity (terminatorlib/config.py:118
    /// `exit_action`): what to do when the shell process exits.
    pub exit_action: ExitAction,
    /// The agent control server mode
    /// (`off` | `read-only` | `full`). Default `off`. When enabled, kettle
    /// starts a local-IPC control server an AI agent (or `kettle ctl`/`kettle
    /// mcp`) can use to read the screen and drive panes. See docs/AGENT.md.
    pub agent_server: AgentServer,
    /// `agent-display`: let agents show media in Kettle without granting
    /// them reads or mutations. Default `false`. On its own it starts the
    /// control server for display requests only; `agent-server = full`
    /// already includes display. Turning it on applies at once; turning it
    /// off applies at the next launch.
    pub agent_display: bool,
    /// `agent-display-claude-code`: offer Claude Code, in each new pane,
    /// Kettle's plugin for agent previews and inline cards. Default `false`.
    /// It needs `agent-display`; panes that are already open keep what they
    /// started with.
    pub agent_display_claude_code: bool,
    /// `agent-display-codex`: define `codex`, in the zsh or fish each new pane
    /// starts, as the function `kettle agent-setup --print` prints, so Codex
    /// started there gets Kettle's display server. Default `false`. It needs
    /// `agent-display`; panes that are already open keep what they started
    /// with, and a `codex` the user defines still wins.
    pub agent_display_codex: bool,
    /// `agent-display-agy`: enable the explicitly installed agy display plugin.
    /// Off by default; requires `agent-display`. agy currently delivers shelf
    /// previews; its native hook contract cannot print inline Kettle cards.
    pub agent_display_agy: bool,
    /// `add-kettle-to-path`: with `auto` (default), a new pane on macOS or
    /// Linux whose `PATH`, after the configured `env`, has no executable
    /// `kettle` gets the running Kettle's directory appended, never put in
    /// front of the user's commands, and never a translocated copy's. `off`
    /// leaves the `PATH` as configured.
    pub add_kettle_to_path: AddKettleToPath,
    /// `preview-lane-side`: where a pane's preview lane opens, `bottom`
    /// (default), which keeps the terminal's columns, or `right`, which keeps
    /// its rows. Applies to lanes opened after it changes.
    pub preview_lane_side: PreviewLaneSide,
    /// `media-open-mode`: `overlay` (default) or `lane` for manual previews.
    pub media_open_mode: MediaOpenMode,
    /// Terminator parity (terminatorlib/config.py:79
    /// `ask_before_closing`): when to show the close-confirmation
    /// dialog on window close.
    /// Consumed by kettle-ui for close-window, close-tab, and close-pane
    /// confirmation prompts.
    pub ask_before_closing: AskBeforeClosing,
    /// Terminator parity (terminatorlib/config.py:81
    /// `close_button_on_tab`): show ✕ on tabs.
    pub close_button_on_tab: bool,
    /// Terminator parity (terminatorlib/config.py:97
    /// `new_tab_after_current_tab`): insert new tab after the
    /// currently-active tab (vs at the end).
    pub new_tab_after_current_tab: bool,
    /// Terminator parity (terminatorlib/config.py:95
    /// `title_at_bottom`): draw the per-pane titlebar at the bottom of
    /// the pane instead of the top.
    pub title_at_bottom: bool,
    /// Terminator parity (terminatorlib/config.py:82
    /// `scroll_tabbar`): scrollable tab bar for many-tabs windows.
    pub scroll_tabbar: bool,
    /// Minimum width (logical px) of a horizontal tab segment. Tabs divide the
    /// bar evenly and fill it, with no maximum width. Once they would shrink
    /// below `tab_min_width`, the bar overflows and, when `scroll_tabbar` (the
    /// default) is on, scrolls with `‹ ›` arrows + the mouse wheel. Clamped at
    /// parse.
    pub tab_min_width: f32,
    /// Terminator parity (terminatorlib/config.py:77
    /// `hide_on_lose_focus`): hide window when it loses focus.
    /// Quake-style behavior. winit hint; partial OS support.
    pub hide_on_lose_focus: bool,
    pub quick_terminal_position: QuickTerminalPosition,
    pub quick_terminal_size: u8,
    pub quick_terminal_hotkey: Option<keybinds::Trigger>,
    pub quick_terminal_animation: bool,
    pub quick_terminal_autohide: bool,
    /// Terminator parity (terminatorlib/config.py:78
    /// `sticky`): show window on every workspace (X11 only;
    /// no-op on Wayland and most other platforms).
    pub sticky: bool,
    /// Terminator parity (terminatorlib/config.py:76
    /// `hide_from_taskbar`): hide kettle from the OS taskbar.
    /// Linux-specific (X11 + Wayland support varies).
    pub hide_from_taskbar: bool,
    /// Terminator parity (terminatorlib/config.py:107
    /// `backspace_binding`): how Backspace key is encoded.
    pub backspace_binding: BackspaceBinding,
    /// Terminator parity (terminatorlib/config.py:108
    /// `delete_binding`): how Delete key is encoded.
    pub delete_binding: DeleteBinding,
    /// Terminator parity (terminatorlib/config.py:71
    /// `broadcast_default`): default broadcast scope.
    pub broadcast_default: BroadcastDefault,
    /// Terminator parity (terminatorlib/config.py:86
    /// `use_custom_url_handler`): use an external program for
    /// URL clicks instead of the OS default.
    pub use_custom_url_handler: bool,
    /// Terminator parity (terminatorlib/config.py:87
    /// `custom_url_handler`): path to the custom URL handler.
    /// No-op unless `use_custom_url_handler` is true.
    pub custom_url_handler: String,
    /// Terminator parity (terminatorlib/config.py
    /// `use_custom_command`): when false, ignore any
    /// `custom_command` / `command` / `shell` value and fall
    /// back to the user's $SHELL. Lets a Terminator profile
    /// keep `custom_command` defined but disabled. Applied at
    /// parse-finalize so the order of `command =` and
    /// `use_custom_command =` in the file doesn't matter.
    pub use_custom_command: bool,
    /// Terminator parity (terminatorlib/config.py:84
    /// `inactive_color_offset`): float 0.0-1.0 — how far an unfocused pane's
    /// foreground recedes. Read by `kettle-render`'s post-text overlay, which
    /// takes the strongest of this, `inactive_bg_color_offset` and
    /// `unfocused-split-opacity` rather than summing them, so setting two does
    /// not dim twice as hard as either alone. Not Terminator's exact model —
    /// it rescales the foreground palette per glyph — but the visible intent
    /// is the same without re-shaping every unfocused pane.
    pub inactive_color_offset: f32,
    /// Terminator parity (terminatorlib/config.py:85
    /// `inactive_bg_color_offset`): the background side of the same dim, and
    /// composed with it — see [`Config::inactive_color_offset`].
    pub inactive_bg_color_offset: f32,
    /// Terminator parity (terminatorlib/config.py:99
    /// `split_to_group`): a new split joins the broadcast group of the pane it
    /// came from, so splitting a grouped pane widens the group instead of
    /// quietly dropping out of it. Read by `Mux::inherit_split_group`.
    pub split_to_group: bool,
    /// Terminator parity (terminatorlib/config.py:100
    /// `autoclean_groups`): forget a broadcast group once its last pane is
    /// gone. Terminator prunes an explicit group list (`group_hoover`);
    /// kettle's groups are just the names its panes carry, so what this cleans
    /// is a broadcast scope still aimed at a group with no members. Read by
    /// `Mux::hoover_groups`.
    pub autoclean_groups: bool,
    /// Terminator parity (terminatorlib/config.py:80
    /// `always_split_with_profile`): a new split inherits the parent pane's
    /// launch command. kettle already clones an ordinary shell; what this
    /// changes is the direct-launch case (`kettle -e vim`, an agent CLI),
    /// which otherwise splits to a plain shell so the new pane is useful
    /// rather than a second copy of the editor. Read by
    /// `Mux::split_focused_launch`.
    pub always_split_with_profile: bool,
    /// Terminator parity (terminatorlib/config.py:73
    /// `focus`): focus mode — click (default), sloppy (focus
    /// follows mouse), system (use the desktop's focus mode).
    ///
    /// `sloppy` focuses the pane under the cursor on every cursor move
    /// (kettle-ui `app.rs`). `system` is treated like `click`
    /// because winit doesn't expose the OS-level focus policy. Surfaced as
    /// an editable option in the Settings overlay (Behavior ▸ Focus mode).
    pub focus: FocusMode,
    /// Terminator parity (terminatorlib/config.py:74
    /// `handle_size`): split-divider grab width in px. -1 means
    /// "use the GTK/winit theme default."
    pub handle_size: i32,
    /// Terminator parity (terminatorlib/config.py:75
    /// `window_state`): initial window state at launch.
    pub window_state: WindowState,
    /// `window-width` / `window_width`: initial terminal width in cells.
    /// `None` means let the platform/window manager choose kettle's default.
    pub window_width: Option<u32>,
    /// `window-height` / `window_height`: initial terminal height in cells.
    /// `None` means let the platform/window manager choose kettle's default.
    pub window_height: Option<u32>,
    /// `window-position-x` / `window_position_x`: initial window x position in
    /// physical pixels. Negative coordinates are valid on multi-monitor setups.
    pub window_position_x: Option<i32>,
    /// `window-position-y` / `window_position_y`: initial window y position in
    /// physical pixels. Negative coordinates are valid on multi-monitor setups.
    pub window_position_y: Option<i32>,
    /// `renderer`: CPU or GPU rendering (see [`RendererPreference`]). New
    /// windows pick it up; the first window's renderer needs a restart.
    pub renderer: RendererPreference,
    /// `gpu-power-preference`: which adapter wgpu requests at startup.
    /// Defaults to `Auto`: let wgpu / the platform choose unless the user pins
    /// a specific GPU below or explicitly asks for low/high power preference.
    pub gpu_power_preference: GpuPowerPreference,
    /// `gpu-backend`: pin the wgpu backend (DX12/Vulkan/Metal/GL)
    /// independently of the physical GPU pin, or use deterministic native
    /// `Auto` order (default). See [`GpuBackend`].
    pub gpu_backend: GpuBackend,
    /// `gpu-vendor-id`: PCI vendor id of the pinned GPU (0 = unset →
    /// use `gpu-power-preference`). Set by the in-app GPU picker. Hex in the
    /// config file (e.g. `0x8086` Intel, `0x10de` NVIDIA, `0x1002` AMD).
    pub gpu_vendor_id: u32,
    /// `gpu-device-id`: PCI device id of the pinned GPU (0 = unset).
    /// Paired with `gpu-vendor-id` for a name-independent match.
    pub gpu_device_id: u32,
    /// `gpu-name`: display name of the pinned GPU. Used for the
    /// settings label and as a fallback match if the (vendor,device) pair no
    /// longer enumerates (e.g. eGPU unplugged, driver swap). Empty = unset.
    pub gpu_name: String,
    /// `gpu-force-software`: force wgpu's software/fallback adapter
    /// (`force_fallback_adapter`). Slow; for debugging GPU-driver issues. On
    /// Linux it selects the CPU renderer instead, which needs no driver.
    pub gpu_force_software: bool,
    /// Terminator parity (terminatorlib/config.py:75
    /// `geometry_hinting`): resize in font-step increments.
    pub geometry_hinting: bool,
    /// Terminator parity (terminatorlib/config.py:75
    /// `extra_styling`): in Terminator, loads extra GTK CSS per-theme
    /// — moot in kettle (wgpu+glyphon, not GTK). Reinterpreted per
    /// `docs/CONFIG.md`'s "genuine future work" table as "render
    /// bold/italic with styled-font features even when the palette
    /// lacks variants" — a real, not-yet-implemented render feature,
    /// so kept parsed for forward-compat rather than dropped; not yet
    /// read anywhere.
    pub extra_styling: bool,
    /// Terminator parity (terminatorlib/config.py:103
    /// `force_no_bell`): suppress every bell flavor. Same as
    /// kettle's `bell = off` but as a separate bool flag.
    pub force_no_bell: bool,
    /// Terminator parity extension (`plugins/logger.py`):
    /// when true, the per-pane session log strips ANSI escape
    /// sequences (CSI / OSC / single-char ESC) before writing.
    /// Default false keeps the raw stream, so the log is
    /// `cat`-replayable in a terminal.
    pub log_strip_ansi: bool,
    /// Terminator parity (`plugins/auto_theme.py`):
    /// theme-mode policy. Default `Auto` follows system appearance; a config
    /// with `theme` and no `theme-mode` retains `Explicit`.
    /// `Light` / `Dark` / `Auto` are the Terminator AutoTheme modes. `Auto`
    /// follows the OS light/dark preference, defaulting to dark; an
    /// explicit `theme-schedule` overrides OS following.
    pub theme_mode: ThemeMode,
    /// The language of Kettle's own text (`language = auto | en | es`).
    /// Read at startup only; a reload keeps the running process's language.
    pub language: LanguagePreference,
    /// Wall-clock schedule for switching between `light_theme` and
    /// `dark_theme`. `None` means no schedule (the default; user's
    /// `theme_mode` alone governs the choice). When `Some(Clock { dark_at,
    /// light_at })`, the App's poll loop flips the theme on minute boundaries.
    ///
    /// `Some(SunriseSunset { lat, long })`
    /// is the sunrise/sunset-driven variant; the actual lat/long
    /// come from `theme_schedule_lat` + `theme_schedule_long`
    /// fields below (post-process patches the variant once both
    /// halves of the config are parsed).
    pub theme_schedule: Option<ThemeSchedule>,
    /// Latitude for sunrise/sunset-based theme schedule.
    /// Range `[-90.0, 90.0]`; outside this range parses as None +
    /// triggers a `--check-config` malformed-value diagnostic.
    pub theme_schedule_lat: Option<f64>,
    /// Longitude for sunrise/sunset-based theme schedule.
    /// Range `[-180.0, 180.0]`.
    pub theme_schedule_long: Option<f64>,
    /// Width of the vertical tab strip in pixels for
    /// `tab-bar-position = left`/`right`. Default 180.0 (Firefox-style
    /// sidebar). Range `[40.0, 600.0]`. No effect on horizontal layouts.
    pub tab_bar_width: f32,
    /// Terminator parity (`plugins/auto_theme.py`):
    /// theme name to switch to on `Action::ToggleLightDark`
    /// when the current theme matches `dark_theme`. Empty
    /// string = unset (action is a no-op).
    pub light_theme: String,
    /// Terminator parity (`plugins/auto_theme.py`):
    /// theme name to switch to on `Action::ToggleLightDark`
    /// when the current theme matches `light_theme`. Empty
    /// string = unset (action is a no-op). If neither is
    /// set, the toggle keybind silently no-ops.
    pub dark_theme: String,
    /// Terminator parity (terminatorlib/config.py:101
    /// `icon_bell`): show the bell icon in the per-pane titlebar
    /// when a bell rings.
    pub icon_bell: bool,
    /// Terminator parity (terminatorlib/config.py:96
    /// `show_titlebar`): show the per-pane titlebar widget.
    pub show_titlebar: bool,
    /// Terminator parity (terminatorlib/config.py:131
    /// `title_hide_sizetext`): hide the WxH size annotation in
    /// the per-pane titlebar.
    pub title_hide_sizetext: bool,
    /// Terminator parity (terminatorlib/config.py:142
    /// `title_use_system_font`): use the system font for the
    /// per-pane titlebar text.
    pub title_use_system_font: bool,
    /// Terminator parity (terminatorlib/config.py:143
    /// `title_font`): explicit font (when title_use_system_font
    /// is false). Default `Sans 9`.
    pub title_font: String,
    /// Terminator parity title-color triplets (terminatorlib/config.py:132-141).
    pub title_transmit_fg_color: Option<Rgb>,
    pub title_transmit_bg_color: Option<Rgb>,
    pub title_receive_fg_color: Option<Rgb>,
    pub title_receive_bg_color: Option<Rgb>,
    pub title_inactive_fg_color: Option<Rgb>,
    pub title_inactive_bg_color: Option<Rgb>,
    /// Terminator parity (terminatorlib/config.py:127
    /// `cursor_color_default`): when true, the cursor uses the
    /// theme's foreground color (default kettle behavior). Parsed and
    /// validated so a Terminator config round-trips without erroring,
    /// but permanently a no-op by design (see `docs/CONFIG.md`'s
    /// "won't implement" table): Terminator's two-key design
    /// (`cursor-color = X` plus this flag to opt back out of it) is
    /// confusing, so kettle's equivalent is simply setting/removing
    /// `cursor-color = …` — no separate boolean is ever consulted.
    pub cursor_color_default: bool,
    /// Terminator parity (terminatorlib/config.py:117
    /// `use_system_font`): use the OS system font. Parsed for
    /// forward-compat only (see `docs/CONFIG.md`'s "genuine future
    /// work" table, alongside `title_font`/`title_use_system_font`) —
    /// needs a multi-cycle per-pane font system before it's read
    /// anywhere.
    pub use_system_font: bool,
    /// Terminator parity (terminatorlib/config.py:116
    /// `use_theme_colors`): use OS theme colors. Same forward-compat-
    /// stub status as `use_system_font` above — parsed, not yet
    /// consumed.
    pub use_theme_colors: bool,
    /// Terminator parity (terminatorlib/config.py:144
    /// `http_proxy`): HTTP proxy URL for plugin HTTP requests.
    /// Permanently a no-op by design (see `docs/CONFIG.md`'s "won't
    /// implement" table), not merely "not yet": kettle has no
    /// plugin-HTTP layer, and the self-updater's HTTPS requests are
    /// process-wide and intentionally don't inherit a per-profile
    /// terminal setting. Kept parse-only so a Terminator config
    /// doesn't trip the unknown-key diagnostic.
    pub http_proxy: String,
    /// Terminator parity (terminatorlib/config.py:118
    /// `background_type`): background style.
    pub background_type: BackgroundType,
    /// `text-renderer`: cell-locked grid rendering (default) vs the
    /// legacy continuous glyphon layout. See [`TextRenderer`].
    pub text_renderer: TextRenderer,
    /// `builtin-box-drawing`: Kettle draws box drawing (U+2500-U+257F),
    /// block elements (U+2580-U+259F), Powerline separators
    /// (U+E0B0-U+E0BF), the triangles U+25E2-U+25E5 and braille
    /// (U+2800-U+28FF) from each cell's pixel rectangle instead of the
    /// font's glyphs, so lines join across cells without seams. `false`
    /// keeps the font's glyphs. Reloads live.
    pub builtin_box_drawing: bool,
    /// Terminator parity (terminatorlib/config.py:117
    /// `background_image`): path to background image.
    pub background_image: String,
    /// Terminator parity (terminatorlib/config.py:119
    /// `background_image_mode`): tiling mode.
    pub background_image_mode: String,
    /// Terminator parity (terminatorlib/config.py:120
    /// `background_image_align_horiz`): horizontal alignment.
    pub background_image_align_horiz: String,
    /// Terminator parity (terminatorlib/config.py:121
    /// `background_image_align_vert`): vertical alignment.
    pub background_image_align_vert: String,
    /// Terminator parity (terminatorlib/config.py:122
    /// `background_blur`): blur the background image.
    pub background_blur: bool,
    /// `background-animation`: how an animated background (a `Starfield` or an
    /// animated `background-image`) plays. Defaults to `Always`. See
    /// [`BackgroundAnimation`].
    pub background_animation: BackgroundAnimation,
    /// `chrome-background`: the opaque chrome strip color used when a
    /// `background-image` or `Starfield` is set. Defaults to `Theme`. See
    /// [`ChromeBackground`].
    pub chrome_background: ChromeBackground,
    /// Terminator parity (terminatorlib/config.py:106
    /// `background_darkness`): how opaque the terminal's own background colour
    /// is where it covers a transparent, image, or starfield backdrop.
    ///
    /// **`0.0` is fully SEE-THROUGH and `1.0` is fully covered**, which is what
    /// Terminator does — `terminal.py` assigns it straight to the background
    /// colour's alpha, and a Terminator user lowers it to get more
    /// transparency. The direction is pinned by `kettle-render`'s
    /// `darkness_scales_the_backdrop_toward_see_through`.
    pub background_darkness: f32,
    /// Terminator parity (terminatorlib/config.py:93
    /// `cell_height`): vertical cell scaling (default 1.0).
    /// Applied by kettle-render as a multiplier on measured cell height.
    pub cell_height: f32,
    /// Terminator parity (terminatorlib/config.py:94
    /// `cell_width`): horizontal cell scaling. Applied by kettle-render as a
    /// multiplier on measured cell width.
    pub cell_width: f32,
    /// Terminator parity (terminatorlib/config.py:124
    /// `detachable_tabs`): allow dragging tabs between windows.
    /// When false, cross-window tab tear-off and the
    /// `move_tab_to_new_window` action are disabled; in-window tab switching
    /// and reordering remain available.
    pub detachable_tabs: bool,
    /// Terminator parity (terminatorlib/config.py:96
    /// `putty_paste_style_source_clipboard`): when `putty_paste_
    /// style` is true, source right-click paste from the regular
    /// system clipboard instead of the X11 PRIMARY selection.
    pub putty_paste_style_source_clipboard: bool,
    /// Terminator plugin parity:
    /// Lua sandbox level.
    pub lua_sandbox: LuaSandbox,
    /// Opacity of unfocused split panes (1.0 = no dim).
    pub unfocused_split_opacity: f32,
    /// Peak strength of the visual-bell flash as a step of CIE L* lightness,
    /// expressed as a fraction of the 0..=100 scale: `0.03` lifts a dark
    /// theme's background by 3 L* (and dips a light theme's by 3 L*) on the
    /// frame the bell rings, then decays to nothing over 300 ms. `0.0` is no
    /// flash at all; `1.0` paints the foreground solid.
    ///
    /// Defined perceptually rather than as an alpha because the renderer
    /// blends in linear light, where one alpha means wildly different things
    /// on different themes: "0.10 of the foreground" was a +21.7 L* jump on
    /// TokyoNight and a -3 L* dip on Solarized Light. Only the pane that rang
    /// flashes. Full-pane flashes are the part of a terminal most likely to
    /// bother a photosensitive user, and the most common bell by far is an
    /// empty Tab completion -- a non-event -- hence a barely-there default
    /// and a knob rather than a hard-coded constant.
    pub bell_flash_intensity: f32,
    /// Mouse-wheel scroll speed multiplier (1.0 = ~3 lines per notch) for
    /// Kettle's scrollback and alternate-scroll arrow keys. Wheel reports to
    /// a mouse-reporting program stay one per notch.
    pub scroll_multiplier: f32,
    /// WCAG minimum contrast ratio (text vs background); `0.0` = off.
    pub minimum_contrast: f32,
    /// OS window title template. `{title}` uses the pane title, cwd basename,
    /// or "kettle"; `{cwd}` abbreviates home; `{tab}` is the 1-based tab index.
    pub window_title_format: String,
    /// Prefix shown on a per-pane titlebar while an
    /// agent control connection has the pane attached. Default `"[agent] "`
    /// (ASCII, no font-fallback risk). Empty disables the badge.
    pub agent_badge: String,
    /// Template for each tab segment in the tab bar. Placeholders:
    /// `{n}` (1-based tab index), `{title}` (focused pane's title).
    pub tab_format: String,
    pub scrollbar: ScrollbarMode,
    /// Width in logical px of the scrollbar thumb, scaled for display DPI.
    /// Clamped to `[2, 40]`. Default `6`. Input uses a separate invisible hit
    /// strip at least 12 logical px wide.
    pub scrollbar_width: f32,
    /// Ghostty parity: when to show the transient `cols×rows`
    /// chip during a live window resize. Default `after-first` (every
    /// resize except the initial window placement and entering or leaving
    /// fullscreen or maximized).
    pub resize_overlay: ResizeOverlayMode,
    /// Explicit split-divider/border color for *inactive* panes (else
    /// theme `palette[8]`, the dim color).
    pub split_divider_color: Option<Rgb>,
    /// Explicit border color for the *focused* pane (else theme
    /// `palette[4]`, the blue accent). Lets users tune the
    /// here-am-I indicator without re-themeing the whole palette.
    pub focused_split_color: Option<Rgb>,
    /// Peacock parity. When set, this color overrides
    /// every "kettle accent" surface — active tab segment's accent
    /// strip, focused-pane border (unless `focused-split-color` is
    /// also set; that wins for backward-compat), the
    /// dragged-tab ghost strip. Lets a user run multiple kettle
    /// windows (`--profile dev` + `--profile ops`) and tell them
    /// apart at a glance. `palette[4]` and `palette[3]` (broadcast
    /// warning) are *not* overridden — broadcast stays yellow so
    /// the high-priority state isn't confused with a workspace
    /// identity color.
    pub accent_color: Option<Rgb>,
    /// Peacock parity: `accent-color = auto` — derive a distinct
    /// chrome accent per *working directory* AND per window, so a new kettle
    /// window in a different project is a visually different color (VS Code
    /// Peacock style) while a given project stays consistent across launches;
    /// two live windows never share a hue while the theme's pool has a free
    /// one. On by default; opt out with `accent-color = theme` (or
    /// `off`/`none`). An explicit `accent-color = <hex>` / `--accent` always
    /// wins and pins every window.
    pub accent_auto: bool,
    /// Runtime-only seed for `accent_auto` (a hash of the window's
    /// startup working directory). Set by the App at launch, NOT parsed from the
    /// config file; default 0 (the theme's signature accent for the home/seedless
    /// case). Kept on `Config` so the renderer can resolve the accent from `cfg`
    /// + `theme` alone without threading a separate parameter.
    pub accent_seed: u64,
    /// Cursor blink half-period in milliseconds: how long each on and each
    /// off phase lasts. A restart of the blink first holds the cursor visible
    /// for two of them.
    pub cursor_blink_interval: u64,
    /// Seconds without typing after which the cursor stops blinking and stays
    /// visible. Output does not restart the blink, as in kitty and Alacritty.
    /// `0` blinks for as long as the window is focused. Each blink repaints the
    /// window, so a cursor that blinks forever keeps an idle window drawing,
    /// except on macOS with `macos_cursor_blink_layer`, where the window
    /// server blinks an idle window's cursor.
    pub cursor_blink_timeout: u64,
    /// An inactive tab whose unseen output went quiet for
    /// at least this many milliseconds transitions from the
    /// `Output` indicator (cyan) to `Silent` (dim chrome). Default
    /// 10 s — long enough that a slow `cargo build` doesn't oscillate
    /// the indicator between strokes, short enough that a `tail -f`
    /// going quiet is noticed before the user switches tabs. Clamped
    /// `[1000, 600_000]` (1 s..10 min) at parse time.
    pub tab_silence_threshold_ms: u64,
    /// Terminator parity (`command_notify.py` plugin):
    /// minimum command duration in ms before kettle fires a desktop
    /// notification on OSC 133 D (CommandEnd). The notification fires
    /// only when the kettle window doesn't have focus at the moment
    /// the command finishes — so a foreground command you're
    /// watching doesn't pop a noise. `0` disables command-end
    /// notifications entirely. Default 5_000 (5 s) — long enough
    /// that quick `ls` / `cd` don't fire, short enough that a `make`
    /// you switched away from notifies promptly. Clamped at parse
    /// time to `[0, 86_400_000]` (0..1 day).
    pub command_notify_threshold_ms: u64,
    /// Auto-copy the selection to the clipboard on release.
    pub copy_on_select: bool,
    /// Drop trailing whitespace at the end of each copied line.
    pub copy_trim_whitespace: bool,
    /// Stable update policy. `auto` is the default (keep Kettle current in the
    /// background, oh-my-zsh style); the first launch only stamps the throttle
    /// and performs no network request. Set `update-policy = off` to opt out.
    pub update_policy: UpdatePolicy,
    /// How often the background update check may contact the release feed, in
    /// hours (default 24 = daily). Floored at 1 to avoid hammering the feed.
    /// `update-policy = off` disables checking entirely regardless of this.
    pub update_check_interval_hours: u32,
    /// Restore the previous session's windows, tabs, splits and working dirs.
    /// Auto follows macOS window persistence, restores on Linux, and opens
    /// fresh on Windows. The resolved policy gates both loading and saving
    /// the default session.
    pub restore_session: RestoreSession,
    /// Recent primary-screen rows persisted per pane; zero disables content restore.
    pub restore_scrollback_lines: usize,
    /// Include remote panes in the private content snapshot (opt-in).
    pub restore_scrollback_remote: bool,
    /// When the user types while scrolled back in scrollback, jump back to
    /// the bottom of the screen (Alacritty `scrolling.history.scroll_on_input`,
    /// xterm `scrollKey`). Default `true`.
    pub scroll_on_keystroke: bool,
    /// When new output arrives while the user is scrolled back, jump to the
    /// bottom of the screen (Alacritty `scrolling.history.scroll_on_output`,
    /// xterm `scrollTtyOutput`). Default `false` so reading old output isn't
    /// interrupted by a chatty background process.
    pub scroll_on_output: bool,
    /// Hide the OS mouse cursor while the user is typing; show it again on
    /// the next mouse movement. Defaults to `true` (matches Alacritty /
    /// kitty / WezTerm so the mouse pointer doesn't sit over the text
    /// you're editing). Disable to keep the cursor visible at all times.
    pub mouse_hide_while_typing: bool,
    /// Characters that delimit a "word" for double-click word selection
    /// (and the matching jump-to-prompt search). When empty, the engine
    /// default is used (Alacritty `selection.semantic_escape_chars`:
    /// `,│`|:\"' ()[]{}<>\t`). Set to e.g. ` "'` to make `/` part of a
    /// word so URLs/paths are picked up whole.
    pub word_delimiters: String,
    /// Initial DEC mode 2027 for new terminals; resets restore this default.
    /// Reloading does not change existing terminals.
    pub grapheme_clustering: bool,
    /// Show normal-screen rows in Unicode Bidirectional Algorithm display
    /// order ("implicit" bidi, as VTE and Konsole): right-to-left runs read
    /// right to left, brackets in them mirror, and Arabic letters join.
    /// Stored text, copies, search, the PTY and screen readers stay logical.
    /// Reloads live.
    pub bidi: bool,
    pub font_ligatures: bool,
    /// Explicit OpenType feature overrides (`font-feature`, repeatable),
    /// applied on top of the ligature toggle. Later entries win.
    pub font_features: Vec<FontFeature>,
    /// `None` = derive from the active theme, so the search / quick-select
    /// highlight matches whatever theme is set. `search_background` falls back
    /// to `theme.palette[3]` (the theme's yellow) and `search_foreground` to
    /// `theme.background`. An explicit `search-foreground`/`search-background`
    /// config value overrides.
    pub search_foreground: Option<Rgb>,
    pub search_background: Option<Rgb>,
    pub keybinds: Bindings,
    /// Triggers the config binds itself: a `keybind = trigger=action` line, an
    /// imported Terminator accelerator, or a rebind saved from Settings.
    /// `keybind-yield` never hands one of these to a program, even when the
    /// line restates a default pair, so a chord the user bound is Kettle's.
    pub keybinds_declared: HashSet<keybinds::Trigger>,
    /// Shell override; `None` uses `$SHELL` / platform default.
    pub shell: Option<String>,
    /// Named SSH targets: `ssh-host = name=user@host` (repeatable). Every
    /// entry passes `ssh_config::is_valid_ssh_host_name` and
    /// `ssh_config::is_valid_ssh_target`; the parser drops the rest.
    pub ssh_hosts: Vec<(String, String)>,
    /// `ssh-config-hosts`: the SSH launcher also lists the literal `Host`
    /// aliases in `~/.ssh/config`, read each time it opens. On by default.
    pub ssh_config_hosts: bool,
    /// iTerm2-parity triggers. Each entry is a regex
    /// pattern matched against PTY output; when it fires while the
    /// pane is unfocused, the action runs. Repeatable via
    /// `trigger = REGEX` config lines (default action: Urgency).
    /// Stored as strings; kettle-ui compiles them to
    /// `regex::Regex` at startup and on reload, so a malformed regex on
    /// one trigger doesn't sink the whole config load — an invalid
    /// pattern is dropped with a `log::warn!` that names its position,
    /// never the pattern.
    pub triggers: Vec<OutputTrigger>,
    /// Terminator parity (`terminatorlib/plugins/
    /// custom_commands.py` → "Custom Commands" menu). User-defined
    /// right-click menu entries: each `menu-item = LABEL = CMD`
    /// config line appends one row. Clicking the row writes
    /// `CMD\n` to the focused pane's PTY (same shape as
    /// `kettle.send_text`). Strictly additive on
    /// top of the built-in context menu items.
    ///
    /// Distinct from the `kettle.add_menu_item(label,
    /// callback)` Lua API: that one takes a callback for
    /// arbitrary Lua-side behavior; this one is config-file-only
    /// and sends literal text. Use this entry for plain
    /// "type this command" rows; use Lua for anything richer.
    pub menu_items: Vec<MenuItem>,
}

/// One bounded, decoded config-file read and all diagnostics derived from it.
/// Startup, reload, and CLI inspection share this result so none of them needs
/// a second read or a weaker filesystem path.
pub struct LoadedConfig {
    pub text: String,
    pub config: Config,
    pub unknown_keys: Vec<String>,
    pub malformed_values: Vec<String>,
}

/// A source location for a setting ignored by the config loader.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigDiagnostic {
    pub line: usize,
    pub key: String,
    pub kind: ConfigDiagnosticKind,
}

/// Value-free reasons suitable for localized UI diagnostics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigDiagnosticKind {
    UnknownKey { suggestion: Option<&'static str> },
    InvalidValue { expected: Option<ConfigValueForm> },
    MalformedLine(ConfigLineError),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigLineError {
    MissingEquals,
    MissingKey,
    NulByte,
}

fn malformed_config_lines(text: &str) -> impl Iterator<Item = (usize, &str, ConfigLineError)> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    text.lines().enumerate().filter_map(|(index, raw)| {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || parse::section_header(line).is_some() {
            return None;
        }
        let reason = if line.contains('\0') {
            ConfigLineError::NulByte
        } else if line.starts_with('=') {
            ConfigLineError::MissingKey
        } else if !line.contains('=') {
            ConfigLineError::MissingEquals
        } else {
            return None;
        };
        Some((index + 1, line, reason))
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigValueForm {
    NumberRange {
        min: &'static str,
        max: &'static str,
    },
    Boolean,
}

include!(concat!(env!("OUT_DIR"), "/config_keys.rs"));

fn suggested_config_key(key: &str) -> Option<&'static str> {
    // Bound work independently of the file-size cap. All registered keys are ASCII.
    if !key.is_ascii() || key.len() > 64 {
        return None;
    }
    let key = key.to_ascii_lowercase().replace('_', "-");
    let limit = if key.len() < 5 { 1 } else { 2 };
    CONFIG_KEYS
        .iter()
        .filter_map(|&candidate| {
            if key.len().abs_diff(candidate.len()) > limit {
                return None;
            }
            let mut row: Vec<_> = (0..=candidate.len()).collect();
            for (i, a) in key.bytes().enumerate() {
                let mut diagonal = row[0];
                row[0] = i + 1;
                for (j, b) in candidate.bytes().enumerate() {
                    let previous = row[j + 1];
                    row[j + 1] = (row[j] + 1)
                        .min(previous + 1)
                        .min(diagonal + usize::from(a != b));
                    diagonal = previous;
                }
                if row.iter().all(|&distance| distance > limit) {
                    return None;
                }
            }
            let distance = row[candidate.len()];
            (distance > 0 && distance <= limit).then_some((distance, candidate))
        })
        .min()
        .map(|(_, candidate)| candidate)
}

fn config_value_form(key: &str) -> Option<ConfigValueForm> {
    let range = match key {
        "font-size" => ("5", "72"),
        "quick-terminal-size" => ("1", "100"),
        "background-opacity" | "background-darkness" | "bell-flash-intensity" => ("0", "1"),
        "unfocused-split-opacity" => ("0.1", "1"),
        "scroll-multiplier" | "mouse-scroll-multiplier" => ("0.1", "50"),
        "scrollbar-width" => ("2", "40"),
        "tab-min-width" | "tab-bar-width" => ("40", "600"),
        "minimum-contrast" => ("0", "21"),
        "cursor-blink-interval" => ("50", "5000"),
        "cursor-blink-timeout" => ("0", "3600"),
        "tab-silence-threshold-ms" | "tab-silence-threshold" => ("1000", "600000"),
        "command-notify-threshold-ms" | "command-notify-threshold" => ("0", "86400000"),
        "handle-size" => ("-1", "50"),
        _ if Config::BOOL_KEYS
            .iter()
            .any(|listed| listed.replace('_', "-") == key) =>
        {
            return Some(ConfigValueForm::Boolean);
        }
        _ => return None,
    };
    Some(ConfigValueForm::NumberRange {
        min: range.0,
        max: range.1,
    })
}

impl LoadedConfig {
    /// Diagnostics contain key names only, never values such as environment secrets.
    pub fn diagnostics(&self) -> Vec<ConfigDiagnostic> {
        let mut result = Vec::new();
        let unknown: std::collections::HashSet<_> = self.unknown_keys.iter().collect();
        let malformed: std::collections::HashSet<_> = self.malformed_values.iter().collect();
        // A value is checked in its section, so the same `key = value` can be
        // rejected on one line and accepted on another.
        let malformed_lines: std::collections::HashSet<_> = Config::malformed_entries(&self.text)
            .into_iter()
            .map(|(line, _)| line)
            .collect();
        for entry in parse::parse(&self.text) {
            let invalid = format!("{} = {:?}", entry.raw_key, entry.value);
            let invalid = malformed.contains(&invalid) && malformed_lines.contains(&entry.line);
            if unknown.contains(&entry.raw_key) || invalid {
                result.push(ConfigDiagnostic {
                    line: entry.line,
                    kind: if invalid {
                        ConfigDiagnosticKind::InvalidValue {
                            expected: if entry.in_keybindings {
                                None
                            } else {
                                config_value_form(&entry.key)
                            },
                        }
                    } else {
                        ConfigDiagnosticKind::UnknownKey {
                            suggestion: suggested_config_key(&entry.key),
                        }
                    },
                    key: entry.raw_key,
                });
            }
        }
        for (number, line, reason) in malformed_config_lines(&self.text) {
            let key = line.split_once('=').map_or_else(
                || line.split_whitespace().next().unwrap_or(line),
                |(key, _)| key.trim(),
            );
            result.push(ConfigDiagnostic {
                line: number,
                key: key.to_owned(),
                kind: ConfigDiagnosticKind::MalformedLine(reason),
            });
        }
        result.sort_by_key(|diagnostic| diagnostic.line);
        result
    }
}

/// How many ignored settings one log line describes before it only counts.
const MAX_LOGGED_DIAGNOSTICS: usize = 8;

/// One line for the log about the settings the loader ignored, or `None` when
/// it ignored nothing.
///
/// The line carries line numbers and registered key names only. A config holds
/// `env` values, trigger patterns and commands, and an unrecognized or
/// malformed line can be anything the user pasted, so neither a value nor an
/// unregistered key is repeated here; `kettle --check-config` shows them to
/// the person who asks.
pub fn ignored_settings_summary(entries: &[ConfigDiagnostic]) -> Option<String> {
    use std::fmt::Write as _;

    if entries.is_empty() {
        return None;
    }
    let mut out = format!("{} config setting(s) ignored: ", entries.len());
    for (index, entry) in entries.iter().take(MAX_LOGGED_DIAGNOSTICS).enumerate() {
        if index > 0 {
            out.push_str("; ");
        }
        let _ = write!(out, "line {} ", entry.line);
        match &entry.kind {
            ConfigDiagnosticKind::UnknownKey { suggestion } => {
                match suggestion.and_then(registered_config_key) {
                    Some(key) => {
                        let _ = write!(out, "unknown key (did you mean {key}?)");
                    }
                    None => out.push_str("unknown key"),
                }
            }
            ConfigDiagnosticKind::InvalidValue { .. } => match registered_config_key(&entry.key) {
                Some(key) => {
                    let _ = write!(out, "invalid value for {key}");
                }
                None => out.push_str("invalid value"),
            },
            ConfigDiagnosticKind::MalformedLine(reason) => out.push_str(match reason {
                ConfigLineError::MissingEquals => "has no `=`",
                ConfigLineError::MissingKey => "has no key",
                ConfigLineError::NulByte => "contains a NUL byte",
            }),
        }
    }
    if entries.len() > MAX_LOGGED_DIAGNOSTICS {
        let _ = write!(out, "; and {} more", entries.len() - MAX_LOGGED_DIAGNOSTICS);
    }
    out.push_str(
        ". `kettle --check-config`, with the same `--config` or `--profile`, \
         lists them.",
    );
    Some(out)
}

/// Warn once about the settings ignored in the config at `path`, without
/// repeating any of the file's content.
pub fn log_ignored_settings(path: &Path, entries: &[ConfigDiagnostic]) {
    if let Some(summary) = ignored_settings_summary(entries) {
        log::warn!("{}: {summary}", path.display());
    }
}

/// The registry's spelling of `key`, so a log line can name a setting without
/// echoing text from the file.
fn registered_config_key(key: &str) -> Option<&'static str> {
    if !key.is_ascii() || key.len() > 64 {
        return None;
    }
    let key = key.to_ascii_lowercase().replace('_', "-");
    CONFIG_KEYS.iter().copied().find(|listed| *listed == key)
}

/// Provenance of the config path selected for a read.
///
/// Default and named-profile paths are discovered by kettle and therefore
/// require a trusted directory chain before executable settings such as
/// `trigger = ... RunCommand` are accepted. `--config FILE` is an explicit
/// user choice and remains usable for project-local and shared files; the file
/// is still bounded, opened without following a leaf link, and required to be
/// regular.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ConfigTrust {
    #[default]
    VerifyDirectory,
    ExplicitPath,
}

/// A user-defined right-click menu entry from
/// `menu-item = LABEL = CMD`. The label is shown in the menu;
/// the command is sent as PTY input + `\n` when the row is
/// clicked. Plain text, no shell expansion or env substitution
/// at parse time — the user's shell does that when the
/// command arrives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuItem {
    pub label: String,
    pub command: String,
}

/// One configured output-trigger rule. Plain-string
/// `pattern` (compiled to `Regex` by kettle-ui) + an action describing
/// what should happen when output matches.
///
/// Named `OutputTrigger` (not just `Trigger`) to disambiguate from the
/// existing `keybinds::Trigger`, which is a modifier+key combo — a
/// different concept entirely.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputTrigger {
    /// Rust-`regex`-syntax pattern, matched against PTY-printable
    /// bytes (escape sequences stripped). E.g.
    ///
    /// ```text
    /// trigger = error.*panic
    /// trigger = (BUILD SUCCESSFUL|FAILED)
    /// ```
    pub pattern: String,
    /// What kettle does on a match. `Urgency` pulses the window's
    /// taskbar/dock entry to alert the user; `RunCommand` spawns a program.
    /// Future additions: `Bell`, `TabTitle(template)`, `Notify(text)`.
    pub action: TriggerAction,
}

/// Trigger action. One enum so the config parser can grow
/// new variants without rippling through every call site.
///
/// - `Urgency` — `window.request_user_attention(Critical)`. The OS
///   handles the rest (Wayland: foot animation, GNOME notification
///   counter; X11: WM_HINTS urgency; macOS: dock bounce; Windows:
///   taskbar flash).

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum TriggerAction {
    #[default]
    Urgency,
    /// Terminator parity (`plugins/run_cmd_on_match.py`):
    /// spawn an external program when the trigger pattern matches.
    /// Argv form (no shell expansion at kettle's layer) — security
    /// posture is "treat the configured command as data, not a
    /// shell string." `{0}` (whole match) and `{1}`, `{2}`, ... (capture
    /// groups) in an argv element are replaced with the matched text, which
    /// can set an argument's value but never add arguments.
    ///
    /// The spawn is fire-and-forget: kettle does not wait for the
    /// child to exit, doesn't capture its stdout/stderr, and
    /// doesn't track its lifetime. Same shape as a shell `&`
    /// background launch. If the command can't be spawned (binary
    /// missing, perm denied) a warn is logged + the trigger is
    /// otherwise ignored.
    RunCommand(Vec<String>),
}

/// Splits a `trigger = REGEX :: cmd arg1 arg2`
/// value into `(pattern, argv)`. Returns `None` when there's no
/// `::` separator (caller treats the whole value as a plain
/// Urgency trigger, preserving that behavior).
///
/// Argv is whitespace-split with no quote-escaping; kettle
/// doesn't try to mimic the shell's quoting rules. A user who
/// needs spaces in an arg should symlink the binary to a path
/// without spaces.
///
/// Pure: no env, no disk, no clock.
pub fn parse_trigger_with_command(value: &str) -> Option<(String, Vec<String>)> {
    let (pat, cmd) = value.split_once("::")?;
    let pattern = pat.trim().to_string();
    let argv: Vec<String> = cmd.split_whitespace().map(|s| s.to_string()).collect();
    if pattern.is_empty() || argv.is_empty() {
        return None;
    }
    Some((pattern, argv))
}

/// Atomically persist one in-app config toggle.
///
/// Existing comments, blank lines, ordering, encoding, and a symlinked leaf are
/// preserved. The write holds a per-target lock, rejects external-editor races
/// and newly malformed values, stages and syncs a private sibling, then
/// atomically replaces the target and syncs its parent. The first write keeps
/// an encoding-preserving `.bak`; the returned path identifies that backup.
pub fn persist_config_toggle(path: &Path, key: &str, new_value: &str) -> std::io::Result<PathBuf> {
    validate_single_line("config key", key)?;
    validate_single_line("config value", new_value)?;
    let candidate_line = format!("{key} = {new_value}\n");
    if !Config::detect_malformed_values(&candidate_line).is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("refusing to persist `{key} = {new_value}`: it is not a valid config value"),
        ));
    }
    let edit = ConfigEdit::begin(path)?;
    let existing = &edit.document.text;
    // Build the new text by walking lines. A line matches if its
    // first non-whitespace token, normalized to underscore form,
    // equals `key` (also normalized). Comments (`#` or `//` lines)
    // and blank lines pass through untouched.
    let needle = normalize_key(key);
    let finite_scrollback = needle == "scrollback"
        && Config::parse_text(&candidate_line).scrollback != INFINITE_SCROLLBACK;
    let enabled_bell =
        needle == "bell" && Config::parse_text(&candidate_line).bell != BellMode::Off;
    // Terminator's `tab-position = hidden` hides the tab bar as `tab-bar =
    // off` does, the last line winning. A tab bar saved as shown drops it, or
    // one further down hides the bar again on the next load.
    let shown_tab_bar =
        needle == "tab_bar" && Config::parse_text(&candidate_line).tab_bar != TabBarMode::Off;
    let line_ending = preferred_line_ending(existing);
    let mut out = String::with_capacity(existing.len() + candidate_line.len() + 2);
    let mut replaced = false;
    let mut section = parse::Section::default();
    for segment in existing.split_inclusive('\n') {
        let (line, ending) = split_line_ending(segment);
        if line.trim().starts_with('[') {
            section.enter(parse::section_header(line.trim()));
            out.push_str(segment);
            continue;
        }
        if section.applies()
            && finite_scrollback
            && parse_line_key(line).is_some_and(|key| normalize_key(key) == "scrollback_infinite")
        {
            continue;
        }
        if section.applies()
            && enabled_bell
            && parse_line_key(line).is_some_and(|key| normalize_key(key) == "force_no_bell")
        {
            continue;
        }
        // The key is read as the scrollback and bell checks read theirs, as
        // the loader does: a mid-file BOM stays in it, an unknown key.
        if section.applies()
            && shown_tab_bar
            && parse_line_key(line).is_some_and(|key| normalize_key(key) == "tab_bar_position")
            && parse::parse(line)
                .iter()
                .any(|entry| entry.value.eq_ignore_ascii_case("hidden"))
        {
            continue;
        }
        if section.applies()
            && needle == "theme"
            && parse::parse(line)
                .iter()
                .any(|entry| entry.key == "palette" && named_palette_theme(&entry.value).is_some())
        {
            continue;
        }
        if section.applies()
            && let Some(line_key) = parse_line_key(line)
            && normalize_key(line_key) == needle
        {
            // Only the FIRST matching line becomes the new value; later
            // duplicates of the key are dropped. Rewriting every match would
            // also parse correctly (the parser is last-wins) but would leave
            // identical duplicate lines on disk. This keeps one line per key,
            // matching `append_keybind`'s drop-old semantics.
            if !replaced {
                out.push_str(&format!("{key} = {new_value}"));
                out.push_str(ending);
                replaced = true;
            }
            continue;
        }
        out.push_str(segment);
    }
    if !replaced {
        if section.applies() {
            ensure_blank_line_before_append(&mut out, line_ending);
            out.push_str(&format!("{key} = {new_value}"));
        } else {
            out.insert_str(0, &format!("{key} = {new_value}{line_ending}"));
        }
    }
    // Ensure trailing newline so the file is well-formed.
    if !out.ends_with('\n') {
        out.push_str(line_ending);
    }
    // Validate before the atomic replacement. A malformed candidate never
    // becomes visible, so there is no rollback window after the commit.
    let before_bad = Config::detect_malformed_values(existing).len();
    let after_bad = Config::detect_malformed_values(&out).len();
    if after_bad > before_bad {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "refusing to persist `{key} = {new_value}`: it would introduce a \
                 malformed config value"
            ),
        ));
    }
    edit.commit(&out)
}

/// Reset a setting to its default in one atomic edit: what a Settings row's
/// Reset does. Every line that sets one of `keys` goes; lines match as they
/// do for [`persist_config_toggle`], in the sections Kettle reads, and
/// `without_config_keys` says what else stays. Where the rest of the file
/// still does not give the default (`restores` judges the candidate as
/// Kettle reads it), each `fallback` line is added as
/// [`persist_config_toggle`] adds a key it does not find; each line added
/// must be a valid value by itself, and lines not needed are not checked.
/// The candidate must then restore the default and add no malformed value,
/// and it is
/// committed once, under the edit's lock: on an error the file keeps its
/// bytes, and its value. Returns what was saved, or `None` when the file
/// already gave the default and nothing was written. A saved file whose
/// directory could not be synced is saved, with
/// [`ConfigSaved::not_durable`] set.
pub fn reset_config_setting(
    path: &Path,
    keys: &[&str],
    fallback: &[(&str, &str)],
    restores: impl Fn(&Config) -> bool,
) -> std::io::Result<Option<ConfigSaved>> {
    reset_config_setting_with(
        path,
        keys,
        fallback,
        restores,
        kettle_state::atomic_replace_reporting,
    )
}

/// A config edit that reached the file.
#[derive(Debug)]
pub struct ConfigSaved {
    /// The first-write backup of the file.
    pub backup: PathBuf,
    /// Set when the new file is in place, so every read sees it, but its
    /// directory could not be synced: a power loss could bring back the old
    /// file.
    pub not_durable: Option<std::io::Error>,
}

/// How a config edit replaces the file: `kettle_state::atomic_replace_reporting`.
type ReplaceFile =
    fn(&Path, &[u8], kettle_state::AtomicWriteOptions) -> std::io::Result<kettle_state::Replaced>;

fn reset_config_setting_with(
    path: &Path,
    keys: &[&str],
    fallback: &[(&str, &str)],
    restores: impl Fn(&Config) -> bool,
    replace: ReplaceFile,
) -> std::io::Result<Option<ConfigSaved>> {
    for key in keys {
        validate_single_line("config key", key)?;
    }
    let edit = ConfigEdit::begin(path)?;
    let existing = &edit.document.text;
    let mut out = without_config_keys(existing, keys).unwrap_or_else(|| existing.clone());
    if !restores(&Config::parse_text(&out)) {
        // Each line Reset adds must be valid by itself, as each line
        // `persist_config_toggle` writes is: a count of diagnostics alone
        // would let a new one take the place of an old one the removal
        // clears. Lines a removal alone makes unneeded are not checked.
        for (key, value) in fallback {
            validate_single_line("config key", key)?;
            validate_single_line("config value", value)?;
        }
        let added: String = fallback
            .iter()
            .map(|(key, value)| format!("{key} = {value}\n"))
            .collect();
        if !Config::detect_malformed_values(&added).is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "refusing to reset {keys:?}: a default it would add is not a valid config value"
                ),
            ));
        }
        let line_ending = preferred_line_ending(existing);
        for (key, value) in fallback {
            append_config_line(&mut out, key, value, line_ending);
        }
        if !restores(&Config::parse_text(&out)) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("resetting {keys:?} would not restore its default"),
            ));
        }
    }
    if out == *existing {
        return Ok(None);
    }
    if Config::detect_malformed_values(&out).len() > Config::detect_malformed_values(existing).len()
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("refusing to reset {keys:?}: it would introduce a malformed config value"),
        ));
    }
    edit.commit_with(&out, replace).map(Some)
}

/// The keys besides `key` whose lines also decide its value: an older
/// name for it, or a Terminator key folded into it. Spellings in the alias
/// table (`KEY_ALIASES`) and `-`/`_` or case variants already match `key`
/// itself. A Reset of `key` removes these too. Keys that also carry other
/// settings are not listed, `font` (the family as well as the size) and
/// `theme` (the theme as well as a fixed mode): a Reset keeps them and adds
/// the default after them instead.
pub fn compatibility_keys(key: &str) -> &'static [&'static str] {
    match normalize_key(key).as_str() {
        "bell" => &["visible-bell", "urgent-bell", "force-no-bell"],
        "osc52" => &["clipboard"],
        "update_policy" => &["update-check", "check-for-updates"],
        "scrollback" => &["scrollback-infinite"],
        _ => &[],
    }
}

/// Add `key = value` where Kettle reads it, as [`persist_config_toggle`]
/// adds a key it does not find: after a blank line at the end of the file,
/// or at its top when the file ends in a section Kettle does not read.
fn append_config_line(out: &mut String, key: &str, value: &str, line_ending: &str) {
    let mut section = parse::Section::default();
    for segment in out.split_inclusive('\n') {
        let line = segment.trim();
        if line.starts_with('[') {
            section.enter(parse::section_header(line));
        }
    }
    if section.applies() {
        ensure_blank_line_before_append(out, line_ending);
        out.push_str(&format!("{key} = {value}{line_ending}"));
    } else {
        out.insert_str(0, &format!("{key} = {value}{line_ending}"));
    }
}

/// `text` without the lines that set one of `keys` in the sections Kettle
/// reads, or `None` when no line does. Every other line keeps its bytes,
/// line ending included, but one: the empty line [`persist_config_toggle`]
/// leaves before a key it appends goes with that key, when the key ends the
/// file. A line of spaces or tabs is the user's, as are further empty lines
/// and those the file ends with after other content.
fn without_config_keys(text: &str, keys: &[&str]) -> Option<String> {
    let needles: Vec<String> = keys.iter().map(|key| normalize_key(key)).collect();
    without_config_lines(text, |line| {
        parse_line_key(line).is_some_and(|key| needles.contains(&normalize_key(key)))
    })
}

fn without_config_lines(text: &str, mut remove: impl FnMut(&str) -> bool) -> Option<String> {
    without_config_lines_in_sections(text, |line, _| remove(line))
}

fn without_config_lines_in_sections(
    text: &str,
    mut remove: impl FnMut(&str, bool) -> bool,
) -> Option<String> {
    #[derive(PartialEq)]
    enum Line {
        Kept,
        Empty,
        Removed,
    }
    let mut section = parse::Section::default();
    let mut lines: Vec<(&str, Line)> = text
        .split_inclusive('\n')
        .map(|segment| {
            let (line, _) = split_line_ending(segment);
            let kind = if line.trim().starts_with('[') {
                section.enter(parse::section_header(line.trim()));
                Line::Kept
            } else if section.applies() && remove(line, section.in_keybindings()) {
                Line::Removed
            } else if line.is_empty() {
                Line::Empty
            } else {
                Line::Kept
            };
            (segment, kind)
        })
        .collect();
    if !lines.iter().any(|(_, kind)| *kind == Line::Removed) {
        return None;
    }
    // From the end: a removed key takes the one empty line just before it.
    let mut after_removed = false;
    for (_, kind) in lines.iter_mut().rev() {
        match kind {
            Line::Removed => after_removed = true,
            Line::Empty if after_removed => {
                *kind = Line::Removed;
                after_removed = false;
            }
            Line::Empty => {}
            Line::Kept => break,
        }
    }
    Some(
        lines
            .into_iter()
            .filter(|(_, kind)| *kind != Line::Removed)
            .map(|(segment, _)| segment)
            .collect(),
    )
}

/// Append a `keybind = <trigger>=<action>` line to the user's config
/// file, atomically and with the same first-write `.bak` backup as
/// `persist_config_toggle`. `keybind` is *repeatable* (unlike the single-valued
/// keys `persist_config_toggle` handles), so this appends rather than replaces —
/// the interactive keybind editor uses it to add a binding live + persist it.
/// Any prior `keybind` line that maps the SAME trigger is dropped first so the
/// file doesn't accumulate stale duplicates for a re-rebound chord.
pub fn append_keybind(path: &Path, trigger: &str, action: &str) -> std::io::Result<PathBuf> {
    let edit = ConfigEdit::begin(path)?;
    let out = with_keybinds(&edit.document.text, &[(trigger, action)])?;
    edit.commit(&out)
}

/// Bind `trigger` to `action` and unbind each `stale` chord in one atomic
/// edit, so the file never keeps the unbinds without the new binding, for
/// example when the new binding would take it past the size cap.
fn prepare_rebind_keybind(
    path: &Path,
    stale: &[String],
    trigger: &str,
    action: &str,
) -> std::io::Result<(ConfigEdit, String)> {
    let edit = ConfigEdit::begin(path)?;
    let mut bindings: Vec<(&str, &str)> =
        stale.iter().map(|old| (old.as_str(), "unbind")).collect();
    bindings.push((trigger, action));
    let out = with_keybinds(&edit.document.text, &bindings)?;
    Ok((edit, out))
}

pub fn rebind_keybind(
    path: &Path,
    stale: &[String],
    trigger: &str,
    action: &str,
) -> std::io::Result<PathBuf> {
    let (edit, out) = prepare_rebind_keybind(path, stale, trigger, action)?;
    edit.commit(&out)
}

/// Like [`rebind_keybind`], reporting whether durability directory sync succeeded.
pub fn rebind_keybind_reporting(
    path: &Path,
    stale: &[String],
    trigger: &str,
    action: &str,
) -> std::io::Result<ConfigSaved> {
    let (edit, out) = prepare_rebind_keybind(path, stale, trigger, action)?;
    edit.commit_with(&out, kettle_state::atomic_replace_reporting)
}

/// Unbind each chord in `stale` in one atomic edit.
pub fn unbind_keybinds(path: &Path, stale: &[String]) -> std::io::Result<Option<ConfigSaved>> {
    if stale.is_empty() {
        return Ok(None);
    }
    let edit = ConfigEdit::begin(path)?;
    let bindings: Vec<(&str, &str)> = stale.iter().map(|old| (old.as_str(), "unbind")).collect();
    let out = with_keybinds(&edit.document.text, &bindings)?;
    edit.commit_with(&out, kettle_state::atomic_replace_reporting)
        .map(Some)
}

/// Restore the default keybindings for `action_name` in one atomic edit.
/// Removes explicit bindings for the action (and unbinds for its default
/// chords) from active config sections, then appends minimal unbinds or
/// default bindings only if remaining config lines still leave the action away
/// from its defaults. Returns `None` when the file already yields the defaults.
pub fn reset_keybind(path: &Path, action_name: &str) -> std::io::Result<Option<ConfigSaved>> {
    validate_single_line("keybind action", action_name)?;
    let Some(act) = keybinds::Action::from_name(action_name) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("unknown keybind action: {action_name}"),
        ));
    };
    let defaults = keybinds::defaults();
    let default_triggers: HashSet<keybinds::Trigger> = defaults
        .iter()
        .filter(|(_, value)| **value == act)
        .map(|(trigger, _)| *trigger)
        .collect();
    let edit = ConfigEdit::begin(path)?;
    let existing = &edit.document.text;
    let stripped = without_config_lines_in_sections(existing, |line, in_keybindings| {
        let Some(key) = parse_line_key(line) else {
            return false;
        };
        let Some((_, raw_value)) = line.split_once('=') else {
            return false;
        };
        if normalize_key(key) == "keybind" {
            let value = parse::unquote(raw_value.trim());
            value.rsplit_once('=').is_some_and(|(trigger, action)| {
                let rhs = action.trim();
                keybinds::Action::from_name(rhs).as_ref() == Some(&act)
                    || (keybinds::is_unbind_token(rhs)
                        && keybinds::parse_trigger(trigger.trim())
                            .is_some_and(|t| default_triggers.contains(&t)))
            })
        } else {
            bare_action_binding(key, parse::unquote(raw_value.trim()), in_keybindings).as_ref()
                == Some(&act)
        }
    })
    .unwrap_or_else(|| existing.clone());

    let parsed = Config::parse_text(&stripped);
    let current_triggers: HashSet<keybinds::Trigger> = parsed
        .keybinds
        .iter()
        .filter(|(_, value)| **value == act)
        .map(|(trigger, _)| *trigger)
        .collect();
    let out = if current_triggers == default_triggers {
        stripped
    } else {
        let mut stale: Vec<String> = current_triggers
            .difference(&default_triggers)
            .map(|t| t.label())
            .collect();
        stale.sort();
        let mut restore: Vec<String> = default_triggers
            .difference(&current_triggers)
            .map(|t| t.label())
            .collect();
        restore.sort();
        let mut bindings: Vec<(&str, &str)> = stale
            .iter()
            .map(|label| (label.as_str(), "unbind"))
            .collect();
        bindings.extend(restore.iter().map(|label| (label.as_str(), action_name)));
        with_keybinds(&stripped, &bindings)?
    };
    if out == *existing {
        return Ok(None);
    }
    if Config::detect_malformed_values(&out).len() > Config::detect_malformed_values(existing).len()
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "refusing to reset keybind {action_name}: it would introduce a malformed config value"
            ),
        ));
    }
    edit.commit_with(&out, kettle_state::atomic_replace_reporting)
        .map(Some)
}

/// The action a Terminator-style `action = accelerator` line binds, wherever
/// [`Config::parse_collect`] reads one: in any section it applies, when the
/// key names an action rather than a setting and the value is a trigger or
/// empty (Terminator's "disabled"). `full_screen` is a setting outside
/// `[keybindings]` and `palette` is one everywhere; the parser matches those
/// keys before it tries action names.
fn bare_action_binding(key: &str, value: &str, in_keybindings: bool) -> Option<keybinds::Action> {
    let key = key.trim().to_ascii_lowercase().replace('_', "-");
    match key.as_str() {
        "palette" => return None,
        "full-screen" if !in_keybindings => return None,
        _ => {}
    }
    let value = value.trim();
    if value.is_empty() || keybinds::parse_trigger(value).is_some() {
        keybinds::Action::from_name(&key)
    } else {
        None
    }
}

/// `existing` with the bindings added and any earlier bindings of the same
/// chords dropped. The last binding of each chord wins.
fn with_keybinds(existing: &str, bindings: &[(&str, &str)]) -> std::io::Result<String> {
    let mut candidates = String::new();
    for (trigger, action) in bindings {
        validate_single_line("keybind trigger", trigger)?;
        validate_single_line("keybind action", action)?;
        candidates.push_str(&format!("keybind = {trigger}={action}\n"));
    }
    if !Config::detect_malformed_values(&candidates).is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "refusing to persist invalid key bindings",
        ));
    }
    // Drop any existing `keybind` line whose trigger is the SAME chord, so a
    // re-rebind overwrites instead of stacking. Compare SEMANTICALLY via
    // `parse_trigger`, splitting the value on the LAST `=` like apply_keybind
    // and the keybind malformed-value diagnostic in `detect_malformed_values`.
    // That way the editor's canonical `Ctrl+Equal` and a hand-written `ctrl+=`
    // count as the same trigger, and a literal `=` chord (`ctrl+==action`)
    // de-dups correctly.
    let mut wanted = HashSet::new();
    let mut unique = Vec::new();
    for &(trigger, action) in bindings.iter().rev() {
        if let Some(parsed) = keybinds::parse_trigger(trigger.trim())
            && !wanted.insert(parsed)
        {
            continue;
        }
        unique.push((trigger, action));
    }
    let line_ending = preferred_line_ending(existing);
    let mut out = String::with_capacity(existing.len() + candidates.len() + 2);
    let mut section = parse::Section::default();
    // The end of the last line Kettle reads. A binding that has to go before
    // an ignored tail goes here: any earlier spot would let a later Terminator
    // `new_tab = ...` line replace it.
    let mut applied_end = 0;
    for segment in existing.split_inclusive('\n') {
        let (line, _) = split_line_ending(segment);
        if line.trim().starts_with('[') {
            section.enter(parse::section_header(line.trim()));
            out.push_str(segment);
            continue;
        }
        let drop = section.applies()
            && parse_line_key(line).is_some_and(|k| normalize_key(k) == "keybind")
            && line
                .split_once('=')
                .and_then(|(_, v)| parse::unquote(v.trim()).rsplit_once('='))
                .and_then(|(t, _)| keybinds::parse_trigger(t.trim()))
                .is_some_and(|trigger| wanted.contains(&trigger));
        if !drop {
            out.push_str(segment);
            if section.applies() && parse_line_key(line).is_some() {
                applied_end = out.len();
            }
        }
    }
    let tail = if section.applies() {
        String::new()
    } else {
        out.split_off(applied_end)
    };
    ensure_blank_line_before_append(&mut out, line_ending);
    for (trigger, action) in unique.into_iter().rev() {
        out.push_str(&format!("keybind = {trigger}={action}{line_ending}"));
    }
    out.push_str(&tail);
    if Config::detect_malformed_values(&out).len() > Config::detect_malformed_values(existing).len()
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "refusing to persist key bindings: it would introduce a malformed config value",
        ));
    }
    Ok(out)
}

fn split_line_ending(segment: &str) -> (&str, &str) {
    if let Some(line) = segment.strip_suffix("\r\n") {
        (line, "\r\n")
    } else if let Some(line) = segment.strip_suffix('\n') {
        (line, "\n")
    } else {
        (segment, "")
    }
}

fn preferred_line_ending(text: &str) -> &'static str {
    match text.as_bytes().iter().position(|byte| *byte == b'\n') {
        Some(index) if index > 0 && text.as_bytes()[index - 1] == b'\r' => "\r\n",
        _ => "\n",
    }
}

fn ensure_blank_line_before_append(output: &mut String, line_ending: &str) {
    if output.is_empty() {
        return;
    }
    if !output.ends_with('\n') {
        output.push_str(line_ending);
    }
    let mut before_final_ending = &output[..output.len() - 1];
    if let Some(without_carriage_return) = before_final_ending.strip_suffix('\r') {
        before_final_ending = without_carriage_return;
    }
    if !before_final_ending.ends_with('\n') {
        output.push_str(line_ending);
    }
}

/// Extract the key from a `KEY = VALUE` config line.
/// Returns `None` for blanks, comments, or malformed lines.
fn parse_line_key(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("//") {
        return None;
    }
    let (k, _) = trimmed.split_once('=')?;
    let k = k.trim_end();
    if k.is_empty() { None } else { Some(k) }
}

#[derive(Clone, Copy)]
enum ConfigEncoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
}

struct ConfigDocument {
    bytes: Vec<u8>,
    text: String,
    encoding: ConfigEncoding,
}

const MAX_CONFIG_BYTES: u64 = 1024 * 1024;
const MAX_PROFILE_ENTRIES: usize = 4096;
const MAX_PROFILES: usize = 1024;

fn invalid_config_file(path: &Path) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidInput,
        format!("config path is not a regular file: {}", path.display()),
    )
}

fn set_config_read_flags(options: &mut std::fs::OpenOptions) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }

    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }

    #[cfg(not(any(unix, windows)))]
    let _ = options;
}

fn read_config_bytes(path: &Path) -> std::io::Result<Vec<u8>> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.file_type().is_file() => {
            return Err(invalid_config_file(path));
        }
        Ok(_) => {}
        Err(error) => return Err(error),
    }

    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    set_config_read_flags(&mut options);
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) => {
            #[cfg(unix)]
            if error.raw_os_error() == Some(libc::ELOOP) {
                return Err(invalid_config_file(path));
            }
            return Err(error);
        }
    };
    read_config_file(file, path)
}

fn read_config_file(file: std::fs::File, path: &Path) -> std::io::Result<Vec<u8>> {
    let metadata = file.metadata()?;
    if !metadata.file_type().is_file() {
        return Err(invalid_config_file(path));
    }
    if metadata.len() > MAX_CONFIG_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "config file {} is {} bytes (cap {MAX_CONFIG_BYTES})",
                path.display(),
                metadata.len()
            ),
        ));
    }

    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(MAX_CONFIG_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_CONFIG_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "config file {} exceeds the {MAX_CONFIG_BYTES}-byte cap",
                path.display()
            ),
        ));
    }
    Ok(bytes)
}

impl ConfigDocument {
    fn read(path: &Path) -> std::io::Result<Self> {
        match read_config_bytes(path) {
            Ok(bytes) => Self::decode(bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self {
                bytes: Vec::new(),
                text: String::new(),
                encoding: ConfigEncoding::Utf8,
            }),
            Err(error) => Err(error),
        }
    }

    fn decode(bytes: Vec<u8>) -> std::io::Result<Self> {
        let (encoding, text) = if let Some(payload) = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]) {
            (ConfigEncoding::Utf8Bom, decode_utf8_strict(payload)?)
        } else if let Some(payload) = bytes.strip_prefix(&[0xff, 0xfe]) {
            (ConfigEncoding::Utf16Le, decode_utf16_strict(payload, true)?)
        } else if let Some(payload) = bytes.strip_prefix(&[0xfe, 0xff]) {
            (
                ConfigEncoding::Utf16Be,
                decode_utf16_strict(payload, false)?,
            )
        } else {
            (ConfigEncoding::Utf8, decode_utf8_strict(&bytes)?)
        };
        Ok(Self {
            bytes,
            text,
            encoding,
        })
    }

    fn encode(&self, text: &str) -> Vec<u8> {
        match self.encoding {
            ConfigEncoding::Utf8 => text.as_bytes().to_vec(),
            ConfigEncoding::Utf8Bom => {
                let mut bytes = vec![0xef, 0xbb, 0xbf];
                bytes.extend_from_slice(text.as_bytes());
                bytes
            }
            ConfigEncoding::Utf16Le | ConfigEncoding::Utf16Be => {
                let little_endian = matches!(self.encoding, ConfigEncoding::Utf16Le);
                let mut bytes = if little_endian {
                    vec![0xff, 0xfe]
                } else {
                    vec![0xfe, 0xff]
                };
                for unit in text.encode_utf16() {
                    let encoded = if little_endian {
                        unit.to_le_bytes()
                    } else {
                        unit.to_be_bytes()
                    };
                    bytes.extend_from_slice(&encoded);
                }
                bytes
            }
        }
    }
}

struct ConfigEdit {
    path: PathBuf,
    backup: PathBuf,
    document: ConfigDocument,
    _lock: kettle_state::ExclusiveFileLock,
}

impl ConfigEdit {
    fn begin(requested_path: &Path) -> std::io::Result<Self> {
        if requested_path.components().any(|c| c.as_os_str() == "..") {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "refusing path with `..` component: {}",
                    requested_path.display()
                ),
            ));
        }
        let parent = requested_path.parent().ok_or_else(|| {
            std::io::Error::other(format!(
                "config path has no parent: {}",
                requested_path.display()
            ))
        })?;
        kettle_state::create_private_dirs(parent)?;

        // Editing a symlink updates its resolved regular-file target instead
        // of replacing the link itself. This preserves dotfile-manager setups.
        let path = match std::fs::symlink_metadata(requested_path) {
            Ok(metadata) if metadata.file_type().is_file() || metadata.file_type().is_symlink() => {
                std::fs::canonicalize(requested_path)?
            }
            Ok(_) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!(
                        "config path is not a regular file: {}",
                        requested_path.display()
                    ),
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let canonical_parent = std::fs::canonicalize(parent)?;
                let name = requested_path.file_name().ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        format!("config path has no file name: {}", requested_path.display()),
                    )
                })?;
                canonical_parent.join(name)
            }
            Err(error) => return Err(error),
        };
        let lock_path = path.with_extension(
            path.extension()
                .and_then(|extension| extension.to_str())
                .map_or_else(
                    || "lock".to_string(),
                    |extension| format!("{extension}.lock"),
                ),
        );
        // Another Kettle saving holds this for milliseconds; one stopped in a
        // debugger or suspended must not freeze this UI, so give up soon.
        let lock = kettle_state::ExclusiveFileLock::acquire_timeout(
            &lock_path,
            std::time::Duration::from_millis(500),
        )?;
        let document = ConfigDocument::read(&path)?;
        let backup = path.with_extension(
            path.extension()
                .and_then(|extension| extension.to_str())
                .map_or_else(|| "bak".to_string(), |extension| format!("{extension}.bak")),
        );
        Ok(Self {
            path,
            backup,
            document,
            _lock: lock,
        })
    }

    fn commit(self, text: &str) -> std::io::Result<PathBuf> {
        let saved = self.commit_with(text, kettle_state::atomic_replace_reporting)?;
        match saved.not_durable {
            None => Ok(saved.backup),
            Some(error) => Err(error),
        }
    }

    /// Commit `text` through `replace`. An error leaves the file as it was;
    /// a replacement in place whose directory could not be synced is saved.
    fn commit_with(self, text: &str, replace: ReplaceFile) -> std::io::Result<ConfigSaved> {
        // Editors outside Kettle do not honor our advisory lock. Refuse to
        // overwrite a change made since this edit began.
        let current = match read_config_bytes(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error),
        };
        if current != self.document.bytes {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                format!(
                    "config changed while it was being edited: {}",
                    self.path.display()
                ),
            ));
        }
        let encoded = self.document.encode(text);
        if encoded.len() as u64 > MAX_CONFIG_BYTES {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        kettle_state::atomic_create_new(
            &self.backup,
            &self.document.bytes,
            kettle_state::AtomicWriteOptions::PRIVATE,
        )?;
        let replaced = replace(
            &self.path,
            &encoded,
            kettle_state::AtomicWriteOptions::PRESERVE_PERMISSIONS,
        )?;
        Ok(ConfigSaved {
            backup: self.backup,
            not_durable: match replaced {
                kettle_state::Replaced::Durable => None,
                kettle_state::Replaced::NotDurable(error) => Some(error),
            },
        })
    }
}

fn decode_utf8_strict(bytes: &[u8]) -> std::io::Result<String> {
    String::from_utf8(bytes.to_vec()).map_err(|error| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("config file is not valid UTF-8: {}", error.utf8_error()),
        )
    })
}

fn decode_utf16_strict(bytes: &[u8], little_endian: bool) -> std::io::Result<String> {
    if !bytes.len().is_multiple_of(2) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "UTF-16 config has an incomplete code unit",
        ));
    }
    let units = bytes.as_chunks::<2>().0.iter().map(|pair| {
        if little_endian {
            u16::from_le_bytes(*pair)
        } else {
            u16::from_be_bytes(*pair)
        }
    });
    std::char::decode_utf16(units)
        .collect::<Result<String, _>>()
        .map_err(|error| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("config file contains invalid UTF-16: {error}"),
            )
        })
}

fn validate_single_line(label: &str, value: &str) -> std::io::Result<()> {
    if value.contains(['\n', '\r', '\0']) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{label} must contain exactly one text line"),
        ));
    }
    Ok(())
}

/// Key spellings the parser reads as one setting, the canonical one first.
/// The config writers collapse them, so a value Settings saves is never
/// shadowed by an older alias line further down the file.
const KEY_ALIASES: &[&[&str]] = &[
    &["copy-on-select", "copy-on-selection"],
    &["cursor-blink", "cursor-style-blink"],
    &["cursor-style", "cursor-shape"],
    &["mouse-hide-while-typing", "mouse-hide", "mouse-autohide"],
    &["osc52", "clipboard"],
    &["scrollback", "scrollback-limit", "scrollback-lines"],
    &[
        "scrollback-bytes",
        "scrollback-byte-limit",
        "scrollback-memory",
    ],
    &["search-case-sensitive", "case-sensitive"],
    &["tab-bar-position", "tab-position"],
    &["window-padding-x", "padding-x"],
    &["window-padding-y", "padding-y"],
];

/// Normalize a config-key name for comparison: lowercase the value, treat
/// `-` as equivalent to `_`, and fold an alias into its canonical key. So
/// `cursor-blink`, `Cursor_Blink` and `cursor-style-blink` are one key.
fn normalize_key(k: &str) -> String {
    let normalized = k.trim().to_ascii_lowercase().replace('-', "_");
    KEY_ALIASES
        .iter()
        .find(|group| {
            group
                .iter()
                .any(|alias| alias.replace('-', "_") == normalized)
        })
        .map_or(normalized, |group| group[0].replace('-', "_"))
}

/// Split a Pango font description — Terminator's `font = Mono 10` — into a
/// family and an optional size.
///
/// Pango's grammar is `FAMILY [STYLE-OPTIONS] [SIZE]`, so the size is a
/// trailing number and everything before it is the family (families may
/// contain spaces: `DejaVu Sans Mono 11`). Returns `None` for an empty value so
/// the caller leaves the existing settings alone.
///
/// Trailing style words (`Bold`, `Italic`, …) are dropped from the family by
/// `strip_pango_style_options`, since kettle selects styles per-run from the
/// terminal's own attributes. `Mono Bold 10` resolves the family `Mono`.
fn parse_font_description(value: &str) -> Option<(String, Option<f32>)> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (head, size) = match trimmed.rsplit_once(char::is_whitespace) {
        // A trailing token that parses as a positive size is the Pango size.
        Some((family, last)) => match last.parse::<f32>() {
            Ok(size) if size.is_finite() && size > 0.0 => (family.trim(), Some(size)),
            _ => (trimmed, None),
        },
        // Single token: a bare family with no size.
        None => (trimmed, None),
    };
    // Pango's grammar is FAMILY-LIST, comma-separated, as a fallback chain.
    // kettle resolves one family, so take the first — and this is also what
    // sheds the separator itself, which would otherwise ride along into the
    // family name (`Arial Black, 12` → the family `Arial Black,`).
    let family = strip_pango_style_options(head)
        .split(',')
        .map(str::trim)
        .find(|f| !f.is_empty())
        .unwrap_or(head)
        .to_string();
    Some((family, size))
}

/// Every Pango style keyword, lowercased and with separators removed.
///
/// Pango's grammar is `FAMILY [STYLE-OPTIONS] [SIZE]`, where the style options
/// are a whitespace-separated run of these words. Matching is done on a
/// normalized form so `Ultra-Light`, `ultra light`, and `UltraLight` all
/// compare equal, which is the spread GTK's own font chooser produces.
const PANGO_STYLE_OPTIONS: &[&str] = &[
    // Style. `regular` is what GTK's font chooser writes for a default face,
    // so omitting it made the most common description of all
    // (`DejaVu Sans Mono Regular 13`) request a family no system has.
    "normal",
    "regular",
    "book",
    "roman",
    "oblique",
    "italic", // Variant.
    "smallcaps",
    "allsmallcaps",
    "petitecaps",
    "allpetitecaps",
    "unicase",
    "titlecaps",
    // Weight.
    "thin",
    "ultralight",
    "extralight",
    "light",
    "semilight",
    "demilight",
    "book",
    "medium",
    "semibold",
    "demibold",
    "bold",
    "ultrabold",
    "extrabold",
    "heavy",
    "black",
    "ultraheavy",
    "extraheavy",
    "ultrablack",
    "extrablack", // Stretch.
    "ultracondensed",
    "extracondensed",
    "condensed",
    "semicondensed",
    "semiexpanded",
    "expanded",
    "extraexpanded",
    "ultraexpanded", // Gravity.
    "notrotated",
    "south",
    "upsidedown",
    "north",
    "rotatedleft",
    "east",
    "rotatedright",
    "west",
];

/// Drop the trailing Pango style options from a font description, leaving the
/// family.
///
/// `font = DejaVu Sans Mono Bold 13` asks for the BOLD FACE of the family
/// `DejaVu Sans Mono`. The whole string would request a family literally named
/// "DejaVu Sans Mono Bold", which no system has, so the font would silently
/// fall back to a different typeface.
///
/// The style itself is not carried anywhere. kettle picks faces per cell from
/// the terminal's own bold/italic attributes (with `font-family-bold` and
/// friends as explicit overrides), and has no notion of a base weight for a
/// style option to set. Dropping it is what makes the family resolve.
///
/// Never strips every token — a family whose real name ends in a style word
/// keeps at least its first — and stops at the first token that is not a style
/// option, so `Fira Code Light Retina` keeps `Retina` and everything before it.
fn strip_pango_style_options(head: &str) -> &str {
    fn normalize(t: &str) -> String {
        t.chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_lowercase())
            .collect()
    }
    fn is_style(tokens: &str) -> bool {
        // A comma is Pango's family-LIST separator, so a token carrying one is
        // part of the family, never a style option. Without this check,
        // `normalize` would turn `Black,` in `Arial Black, 12` into the style
        // word `black`.
        if tokens.contains(',') {
            return false;
        }
        PANGO_STYLE_OPTIONS.contains(&normalize(tokens).as_str())
    }
    // Split off the last `n` whitespace-separated tokens, if that leaves a
    // non-empty family behind.
    fn split_tail(s: &str, n: usize) -> Option<(&str, &str)> {
        let mut rest = s;
        for _ in 0..n {
            rest = rest.rsplit_once(char::is_whitespace)?.0.trim_end();
        }
        (!rest.is_empty()).then(|| (rest, s[rest.len()..].trim_start()))
    }

    let mut end = head.trim_end();
    loop {
        // Two tokens first: Pango spells the compound options either way
        // (`Semi-Bold`, `Semi Bold`, `SemiBold`), and taking one token at a
        // time would strip `Bold` and then stop at `Semi`, leaving it stuck to
        // the family.
        let two = split_tail(end, 2).filter(|(_, tail)| is_style(tail));
        let one = split_tail(end, 1).filter(|(_, tail)| is_style(tail));
        match two.or(one) {
            Some((rest, _)) => end = rest,
            None => return end,
        }
    }
}

/// Parse Terminator's colon-separated palette list into ordered colours.
///
/// Terminator writes `palette = "#2e3436:#cc0000:…"` — the whole palette in one
/// value, slots in order. Returns `None` when the value is not a colon list or
/// any element is not a colour, so the caller can fall through to kettle's
/// `N=#hex` and named-preset forms rather than half-applying a malformed list.
///
/// Accepts 8 or 16 entries: Terminator itself writes 16, but an 8-entry list
/// (the normal-intensity half) appears in older configs and hand-written ones,
/// and applying it to slots 0..8 is exactly right.
fn parse_colon_palette(value: &str) -> Option<Vec<Rgb>> {
    let trimmed = value.trim();
    if !trimmed.contains(':') {
        return None;
    }
    let parts: Vec<&str> = trimmed.split(':').map(str::trim).collect();
    if !matches!(parts.len(), 8 | 16) {
        return None;
    }
    parts.into_iter().map(Rgb::parse).collect()
}

fn named_palette_theme(value: &str) -> Option<&'static str> {
    let name = value.trim();
    Theme::find_name(name).or_else(|| Theme::find_name(&name.replace('_', " ")))
}

impl Default for Config {
    fn default() -> Self {
        Config {
            inert_keys: Vec::new(),
            font_family: font::FAMILY.to_string(),
            font_family_bold: None,
            font_family_italic: None,
            font_family_bold_italic: None,
            font_size: DEFAULT_FONT_SIZE,
            // TokyoNight Night is the shipped default theme.
            theme_name: "TokyoNight Night".to_string(),
            theme: Theme::by_name("TokyoNight Night"),
            theme_overrides: ThemeOverrides::default(),
            scrollback: 10_000,
            scrollback_bytes: DEFAULT_SCROLLBACK_BYTES,
            padding_x: 12.0,
            padding_y: 12.0,
            // Native material is the product default. Linux stays at 99%
            // whether compositor blur is available or not, so text stays
            // readable over sharp transparency until a user lowers it.
            background_opacity: DEFAULT_BACKGROUND_OPACITY,
            window_blur: true,
            completion_overlay: CompletionOverlayMode::Auto,
            cursor_style: CursorStyle::Block,
            cursor_unfocused_style: CursorUnfocusedStyle::Hollow,
            cursor_blink: true,
            macos_cursor_blink_layer: true,
            bell: BellMode::Both,
            osc52: Osc52::Copy,
            osc52_notify: true,
            macos_option_as_alt: MacosOptionAsAlt::None,
            modify_other_keys: ModifyOtherKeysMode::Auto,
            keybind_yield: KeybindYield::Auto,
            paste_files: PasteFiles::On,
            paste_protection: PasteProtection::Auto,
            paste_max_bytes: PASTE_MAX_BYTES_DEFAULT,
            paste_images: PasteImages::On,
            paste_image_preview: true,
            paste_video_preview: true,
            video_preview_hover: false,
            reduce_motion: ReduceMotion::Auto,
            record: RecordMode::Off,
            record_dir: None,
            record_raw_input: false,
            record_max_bytes: None,
            record_max_files: None,
            record_max_directory_bytes: None,
            tab_bar: TabBarMode::Auto,
            tab_bar_pos: TabBarPos::Top,
            macos_titlebar_style: MacosTitlebarStyle::Tabs,
            linux_titlebar_style: LinuxTitlebarStyle::Tabs,
            status_bar: StatusBarMode::Off,
            borderless: false,
            always_on_top: false,
            allow_bold: true,
            bold_is_bright: false,
            link_single_click: false,
            link_underline: LinkUnderline::Hover,
            clear_select_on_copy: false,
            disable_mousewheel_zoom: false,
            disable_mouse_paste: false,
            putty_paste_style: false,
            smart_copy: true,
            invert_search: false,
            search_wrap: true,
            vim_menu_nav: true,
            search_case_sensitive: SearchCaseSensitivity::Smart,
            term: "xterm-256color".to_string(),
            colorterm: "truecolor".to_string(),
            env: Vec::new(),
            login_shell: false,
            shell_integration: true,
            exit_action: ExitAction::CloseOnSuccess,
            agent_server: AgentServer::Off,
            agent_display: false,
            agent_display_claude_code: false,
            agent_display_codex: false,
            agent_display_agy: false,
            add_kettle_to_path: AddKettleToPath::Auto,
            preview_lane_side: PreviewLaneSide::Bottom,
            media_open_mode: MediaOpenMode::Overlay,
            ask_before_closing: AskBeforeClosing::Busy,
            close_button_on_tab: true,
            new_tab_after_current_tab: false,
            title_at_bottom: false,
            scroll_tabbar: true,
            tab_min_width: 120.0,
            hide_on_lose_focus: false,
            quick_terminal_position: QuickTerminalPosition::Top,
            quick_terminal_size: 40,
            quick_terminal_hotkey: None,
            quick_terminal_animation: true,
            quick_terminal_autohide: true,
            sticky: false,
            hide_from_taskbar: false,
            backspace_binding: BackspaceBinding::AsciiDel,
            delete_binding: DeleteBinding::EscapeSequence,
            broadcast_default: BroadcastDefault::Group,
            use_custom_url_handler: false,
            custom_url_handler: String::new(),
            use_custom_command: true,
            inactive_color_offset: 1.0,
            inactive_bg_color_offset: 1.0,
            split_to_group: false,
            autoclean_groups: true,
            always_split_with_profile: false,
            focus: FocusMode::Click,
            handle_size: -1,
            window_state: WindowState::Normal,
            window_width: None,
            window_height: None,
            window_position_x: None,
            window_position_y: None,
            gpu_power_preference: GpuPowerPreference::default(),
            gpu_backend: GpuBackend::default(),
            renderer: RendererPreference::default(),
            gpu_vendor_id: 0,
            gpu_device_id: 0,
            gpu_name: String::new(),
            gpu_force_software: false,
            geometry_hinting: false,
            extra_styling: true,
            force_no_bell: false,
            log_strip_ansi: false,
            theme_mode: ThemeMode::Auto,
            language: LanguagePreference::Auto,
            theme_schedule: None,
            theme_schedule_lat: None,
            theme_schedule_long: None,
            tab_bar_width: 180.0,
            // TokyoNight Day with darker text (assets/themes/Kettle Day).
            light_theme: "Kettle Day".into(),
            dark_theme: "TokyoNight Night".into(),
            icon_bell: true,
            show_titlebar: true,
            title_hide_sizetext: false,
            title_use_system_font: true,
            title_font: "Sans 9".to_string(),
            title_transmit_fg_color: None,
            title_transmit_bg_color: None,
            title_receive_fg_color: None,
            title_receive_bg_color: None,
            title_inactive_fg_color: None,
            title_inactive_bg_color: None,
            cursor_color_default: true,
            use_system_font: true,
            use_theme_colors: false,
            http_proxy: String::new(),
            background_type: BackgroundType::Solid,
            text_renderer: TextRenderer::default(),
            builtin_box_drawing: true,
            background_animation: BackgroundAnimation::default(),
            chrome_background: ChromeBackground::default(),
            background_image: String::new(),
            background_image_mode: "stretch_and_fill".to_string(),
            background_image_align_horiz: "center".to_string(),
            background_image_align_vert: "middle".to_string(),
            background_blur: false,
            background_darkness: 0.5,
            cell_height: 1.0,
            cell_width: 1.0,
            detachable_tabs: true,
            putty_paste_style_source_clipboard: false,
            lua_sandbox: LuaSandbox::Safe,
            unfocused_split_opacity: 0.7,
            bell_flash_intensity: 0.03,
            scroll_multiplier: 1.0,
            minimum_contrast: 0.0,
            window_title_format: DEFAULT_WINDOW_TITLE_FORMAT.to_string(),
            agent_badge: "[agent] ".to_string(),
            tab_format: "{title}".to_string(),
            scrollbar: ScrollbarMode::Auto,
            scrollbar_width: 6.0,
            resize_overlay: ResizeOverlayMode::AfterFirst,
            split_divider_color: None,
            focused_split_color: None,
            accent_color: None,
            // Peacock accents are the default — each
            // window gets a distinct theme hue (`accent-color = theme` opts
            // back into the single static accent).
            accent_auto: true,
            accent_seed: 0,
            cursor_blink_interval: 530,
            // GTK's `gtk-cursor-blink-timeout` default, which VTE and so
            // Terminator follow.
            cursor_blink_timeout: 10,
            tab_silence_threshold_ms: 10_000,
            command_notify_threshold_ms: 5_000,
            copy_on_select: true,
            copy_trim_whitespace: true,
            update_policy: UpdatePolicy::Auto,
            update_check_interval_hours: 24,
            restore_session: RestoreSession::Auto,
            restore_scrollback_lines: 1000,
            restore_scrollback_remote: false,
            scroll_on_keystroke: true,
            scroll_on_output: false,
            mouse_hide_while_typing: true,
            word_delimiters: String::new(),
            grapheme_clustering: true,
            bidi: true,
            font_ligatures: true,
            font_features: Vec::new(),
            search_foreground: None, // derive from theme.background
            search_background: None, // derive from theme.palette[3]
            keybinds: keybinds::defaults(),
            keybinds_declared: HashSet::new(),
            shell: None,
            ssh_hosts: Vec::new(),
            ssh_config_hosts: true,
            triggers: Vec::new(),
            menu_items: Vec::new(),
        }
    }
}

/// Decode raw config-file bytes into text, honoring a leading
/// byte-order mark. PowerShell 5.1's `>` redirect writes UTF-16 LE with a
/// BOM, so the documented `kettle --print-default-config > config` one-liner
/// produces a file that plain UTF-8 reads reject. Detects the UTF-16 LE/BE
/// BOMs and decodes them; UTF-8 (with or without a BOM) is decoded lossily so
/// one stray byte can't drop the whole file. A UTF-8 BOM is left in place for
/// `parse()` to strip.
fn decode_config_text(bytes: &[u8]) -> String {
    match bytes {
        [0xFF, 0xFE, rest @ ..] => {
            let units: Vec<u16> = rest
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect();
            String::from_utf16_lossy(&units)
        }
        [0xFE, 0xFF, rest @ ..] => {
            let units: Vec<u16> = rest
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_be_bytes(*c))
                .collect();
            String::from_utf16_lossy(&units)
        }
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// Peacock: the theme colors the accent pool is built from, in pool order.
/// A fixed array, so a per-frame "did the pool change" check allocates nothing.
pub fn peacock_candidates(theme: &Theme) -> [crate::color::Rgb; 8] {
    [
        theme.accent,      // the signature (mauve on Mocha)
        theme.palette[4],  // blue
        theme.palette[2],  // green
        theme.palette[3],  // yellow
        theme.palette[1],  // red
        theme.palette[6],  // cyan/teal
        theme.palette[5],  // magenta/pink
        theme.palette[13], // bright magenta
    ]
}

/// Peacock: the theme's deduped pool of
/// distinct accent hues — the candidate set `peacock_accent` indexes, public
/// so the multi-window LIVE dedupe can walk it (same project → same color,
/// but two windows never share a hue while the pool has a free one).
///
/// The spread covers the theme's most distinct hues, signature accent first.
/// Dedup preserves order: for a theme without an explicit
/// `accent` line `accent == palette[4]`, which would double blue's share and
/// shrink the pool; palettes that repeat hues (magenta == bright magenta)
/// collapse too. Pure; never empty.
pub fn peacock_pool(theme: &Theme) -> Vec<crate::color::Rgb> {
    let raw = peacock_candidates(theme);
    let mut candidates: Vec<crate::color::Rgb> = Vec::with_capacity(raw.len());
    for c in raw {
        if !candidates.contains(&c) {
            candidates.push(c);
        }
    }
    candidates
}

/// Peacock: pick a distinct, theme-appropriate accent for `seed`
/// (a hash of the window's working directory) from [`peacock_pool`]. Pure.
fn peacock_accent(theme: &Theme, seed: u64) -> crate::color::Rgb {
    let candidates = peacock_pool(theme);
    candidates[(seed % candidates.len() as u64) as usize]
}

/// Sort profile names for `Action::NextProfile` / `PrevProfile` cycling
/// (case-insensitively with exact-byte tie-breaking) so filesystem enumeration
/// order never alters cycle order across machines. Kept pure for unit testing.
fn sort_profile_names(names: &mut [String]) {
    names.sort_by(|a, b| {
        a.to_lowercase()
            .cmp(&b.to_lowercase())
            .then_with(|| a.cmp(b))
    });
}

impl Config {
    /// Install the theme `theme-mode` selects: the light or dark theme when
    /// forced, or, under `auto`, for `os_dark` when it is known. A schedule
    /// decides by the clock instead, so it is left to its own evaluation.
    pub fn resolve_theme_mode(&mut self, os_dark: Option<bool>) {
        if self.theme_schedule.is_some() {
            return;
        }
        if let Some(name) = resolve_theme_for_mode(
            self.theme_mode,
            &self.theme_name,
            &self.light_theme,
            &self.dark_theme,
            os_dark,
        ) {
            self.theme = self.theme_by_name(&name);
            self.theme_name = name;
        }
    }

    pub fn theme_by_name(&self, name: &str) -> Theme {
        let mut theme = Theme::by_name(name);
        self.theme_overrides.apply(&mut theme);
        theme
    }

    /// How long the cursor keeps blinking after the last activity, or `None`
    /// when `cursor-blink-timeout = 0` asks it to blink indefinitely.
    pub fn cursor_blink_timeout(&self) -> Option<std::time::Duration> {
        (self.cursor_blink_timeout > 0)
            .then(|| std::time::Duration::from_secs(self.cursor_blink_timeout))
    }

    /// The control policy these settings ask for, before launch overrides.
    pub fn ctl_policy(&self) -> kettle_ctl::CtlPolicy {
        kettle_ctl::CtlPolicy::new(self.agent_server, self.agent_display)
    }

    /// The effective UI-chrome accent (focus border, active tab,
    /// titlebars, menu/settings highlights), resolved in precedence:
    ///   1. an explicit `accent-color = <hex>` / `--accent` (`accent_color`),
    ///   2. `accent-color = auto` → a Peacock color varied by `accent_seed`
    ///      (a hash of the window's working directory), so a window in a
    ///      different project is a different color while one project stays
    ///      consistent across launches,
    ///   3. the THEME's signature accent (`theme.accent`, or `palette[4]` for
    ///      themes without one; the default TokyoNight Night's blue matches the
    ///      app icon).
    ///
    /// Pure + theme-aware; the renderer calls this with the active theme.
    pub fn resolved_accent(&self, theme: &Theme) -> crate::color::Rgb {
        if let Some(c) = self.accent_color {
            return c;
        }
        if self.accent_auto {
            return peacock_accent(theme, self.accent_seed);
        }
        theme.accent
    }

    /// Font family to use for a given style, falling back to `font_family`.
    pub fn family_for(&self, bold: bool, italic: bool) -> &str {
        let pick = match (bold, italic) {
            (true, true) => self.font_family_bold_italic.as_deref(),
            (true, false) => self.font_family_bold.as_deref(),
            (false, true) => self.font_family_italic.as_deref(),
            (false, false) => None,
        };
        pick.unwrap_or(&self.font_family)
    }

    /// Standard config path: `$XDG_CONFIG_HOME/kettle/config` (or the platform
    /// equivalent).
    pub fn default_path() -> Option<PathBuf> {
        Self::default_path_from(|k| std::env::var_os(k))
    }

    /// Resolve a named-profile config path. Returns
    /// `<config-dir>/profiles/<sanitized>.config`. Name is sanitized to
    /// `[A-Za-z0-9._-]` so a `--profile ../../etc/passwd` can't
    /// traverse out of the profiles directory. Returns `None` if the
    /// config dir isn't resolvable.
    ///
    /// Used by the kettle binary's `--profile NAME` flag: when set,
    /// kettle loads the named-profile config file instead of the
    /// default `<config-dir>/config`. Distinct from
    /// `--layout` which switches the *session* file (tab tree)
    /// while keeping the same config.
    pub fn path_for_profile(name: &str) -> Option<PathBuf> {
        let safe: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        if safe.is_empty() {
            return None;
        }
        Self::default_path().and_then(|p| {
            p.parent()
                .map(|d| d.join("profiles").join(format!("{safe}.config")))
        })
    }

    /// Terminator parity (terminatorlib/terminator.py:
    /// `key_next_profile` / `key_previous_profile`): enumerate the
    /// available profile files in `<config-dir>/profiles/`, sorted
    /// case-insensitively then bytewise so the cycle order is deterministic
    /// across runs. Returned names are the *bare* profile names
    /// (no `.config` extension and no parent dirs), so callers
    /// can round-trip via `path_for_profile`.
    ///
    /// Returns an empty Vec when:
    ///   - the config dir can't be located (CI / no $HOME)
    ///   - the `profiles/` subdir doesn't exist
    ///   - the directory exists but has no `*.config` files
    ///
    /// Other scan failures also return an empty Vec for CLI compatibility.
    /// Use [`Config::try_list_profiles`] when readiness or failure matters.
    ///
    /// Profiles always live at `<default config dir>/profiles/`, the same
    /// place [`Config::path_for_profile`] loads them from. `--config FILE`
    /// does not relocate them, so listing does not follow it either; that
    /// would put the listing out of step with the loader.
    pub fn list_profiles() -> Vec<String> {
        Self::try_list_profiles().unwrap_or_else(|error| {
            log::warn!("profile listing unavailable: {error}");
            Vec::new()
        })
    }

    /// List profiles without conflating an unavailable scan with an empty directory.
    /// Uses the same validation, bounds and ordering as [`Config::list_profiles`].
    pub fn try_list_profiles() -> std::io::Result<Vec<String>> {
        let default_p = Self::default_path().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, "config root unavailable")
        })?;
        let parent = default_p.parent().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, "config parent unavailable")
        })?;
        Self::try_list_profiles_in(&parent.join("profiles"))
    }

    fn try_list_profiles_in(profiles_dir: &std::path::Path) -> std::io::Result<Vec<String>> {
        let rd = match std::fs::read_dir(profiles_dir) {
            Ok(rd) => rd,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // Only a genuinely absent directory establishes an empty result.
                // A dangling directory symlink still represents an unavailable scan.
                match std::fs::symlink_metadata(profiles_dir) {
                    Err(missing) if missing.kind() == std::io::ErrorKind::NotFound => {
                        return Ok(Vec::new());
                    }
                    _ => return Err(error),
                }
            }
            Err(error) => return Err(error),
        };
        let mut names = Vec::new();
        for (scanned, entry) in rd.enumerate() {
            if scanned == MAX_PROFILE_ENTRIES {
                return Err(std::io::Error::other(format!(
                    "profile listing refused: {} exceeds the {MAX_PROFILE_ENTRIES}-entry scan cap",
                    profiles_dir.display()
                )));
            }
            let entry = entry?;
            let file_name = entry.file_name();
            let Some(stem) = file_name
                .to_str()
                .and_then(|name| name.strip_suffix(".config"))
                .filter(|stem| {
                    !stem.is_empty()
                        && stem
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
                })
            else {
                continue;
            };
            // Follow links as before; metadata failures must not confirm absence.
            if !std::fs::metadata(entry.path())?.is_file() {
                continue;
            }
            if names.len() == MAX_PROFILES {
                return Err(std::io::Error::other(format!(
                    "profile listing refused: {} exceeds the {MAX_PROFILES}-profile cap",
                    profiles_dir.display()
                )));
            }
            names.push(stem.to_string());
        }
        sort_profile_names(&mut names);
        Ok(names)
    }

    /// Companion to `path_for_profile`: extract the profile
    /// name from a config file path, if that path is shaped like one
    /// returned by `path_for_profile` (`<config-dir>/profiles/<name>.config`).
    /// Returns `None` for paths outside `profiles/` (e.g. the default
    /// `<config-dir>/config`, or a user-supplied --config FILE).
    pub fn profile_name_from_path(p: &std::path::Path) -> Option<String> {
        let parent_is_profiles =
            p.parent().and_then(|d| d.file_name()) == Some(std::ffi::OsStr::new("profiles"));
        if !parent_is_profiles {
            return None;
        }
        let stem = p.file_name()?.to_str()?.strip_suffix(".config")?;
        Some(stem.to_string())
    }

    /// Inner of `default_path` parameterized on the env-var lookup so
    /// the probe order + absolute-value filter are unit-testable without
    /// mutating the real process env (which would race against the
    /// rest of the parallel suite).
    ///
    /// Empty or relative env-var values are treated as unset and the probe
    /// continues to the next variable. Otherwise `XDG_CONFIG_HOME=""` (rare but
    /// possible in stripped CI containers or after a misconfigured
    /// `unset`/`export X=`) would yield the *relative* path `kettle/config`,
    /// which could pick up a stray file in whatever directory kettle was
    /// launched from. Same shape as `home_dir_fallback`.
    pub(crate) fn default_path_from(
        lookup: impl Fn(&str) -> Option<std::ffi::OsString>,
    ) -> Option<PathBuf> {
        let var = |k: &str| {
            lookup(k)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        // `XDG_CONFIG_HOME` is the explicit override on every OS. Without it,
        // Windows uses `%APPDATA%\kettle`. A stray `HOME` (git-bash, MSYS and
        // WSL interop all export one) must NOT redirect the GUI to `~/.config`,
        // or a Start-menu launch (no HOME) and a shell launch (HOME set) would
        // read different config and session files. On Unix, `HOME/.config` is
        // the standard XDG fallback. A Windows user who wants `~/.config` sets
        // `XDG_CONFIG_HOME`.
        let os_fallback = || {
            if cfg!(windows) {
                var("APPDATA")
            } else {
                var("HOME").map(|home| home.join(".config"))
            }
        };
        let base = var("XDG_CONFIG_HOME").or_else(os_fallback)?;
        Some(base.join("kettle").join("config"))
    }

    pub fn load() -> Config {
        match Self::default_path() {
            Some(p) if p.exists() => {
                if let Some(parent) = p.parent()
                    && let Err(error) = kettle_state::create_private_dirs(parent)
                {
                    log::warn!(
                        "could not repair config directory {}: {error}",
                        parent.display()
                    );
                }
                Self::load_from(&p)
            }
            _ => Config::default(),
        }
    }

    pub fn load_from(path: &Path) -> Config {
        Self::load_from_with_trust(path, ConfigTrust::VerifyDirectory)
    }

    pub fn load_from_with_trust(path: &Path, trust: ConfigTrust) -> Config {
        match Self::read_or_log(path, trust) {
            Some(loaded) => {
                log_ignored_settings(path, &loaded.diagnostics());
                loaded.config
            }
            None => Config::default(),
        }
    }

    pub fn read_from_with_diagnostics(path: &Path) -> std::io::Result<LoadedConfig> {
        Self::read_from_with_trust(path, ConfigTrust::VerifyDirectory)
    }

    pub fn read_from_with_trust(path: &Path, trust: ConfigTrust) -> std::io::Result<LoadedConfig> {
        let bytes = match trust {
            ConfigTrust::ExplicitPath => {
                let read_path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
                read_config_bytes(&read_path)?
            }
            ConfigTrust::VerifyDirectory => {
                let requested = std::path::absolute(path)?;
                let requested_parent = requested.parent().ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        format!("config path has no parent: {}", requested.display()),
                    )
                })?;
                kettle_state::validate_trusted_directory(requested_parent)?;
                let (file, read_path) =
                    kettle_state::open_trusted_file_read_following_leaf(&requested)?;
                read_config_file(file, &read_path)?
            }
        };
        let text = decode_config_text(&bytes);
        let (config, unknown_keys) = Self::parse_collect(&text);
        let malformed_values = Self::detect_malformed_values(&text);
        Ok(LoadedConfig {
            text,
            config,
            unknown_keys,
            malformed_values,
        })
    }

    /// Parse the config at `path` and also return the unknown-keys and
    /// malformed-values diagnostics. `load_from` reads the same way and
    /// logs one value-free line about them. A missing file or read error is
    /// logged and yields `(default(), [], [])`.
    ///
    /// Reads through `read_from_with_trust`, which startup, `ReloadConfig`
    /// and `--check-config` also call. It bounds the read at 1 MiB on the
    /// opened handle, not with a separate `std::fs::metadata` check followed
    /// by `std::fs::read`. That pair is a classic TOCTOU (the file can grow
    /// between the two calls) and gives no protection if the path is, or is
    /// swapped for, a FIFO or other special file, where `std::fs::read` would
    /// block or stream unbounded instead of erroring. Real configs top out
    /// around 50 KB (the bundled `docs/kettle.example.config` is about 32 KB),
    /// so 1 MiB leaves a wide margin while staying small enough to reject a
    /// swap-attack blob before any allocation. Same defense-in-depth shape as
    /// `MAX_SESSION_BYTES` (session.json) and `MAX_BG_IMAGE_BYTES` (bg-image).
    pub fn load_from_with_diagnostics(path: &Path) -> (Config, Vec<String>, Vec<String>) {
        Self::load_from_with_diagnostics_and_trust(path, ConfigTrust::VerifyDirectory)
    }

    pub fn load_from_with_diagnostics_and_trust(
        path: &Path,
        trust: ConfigTrust,
    ) -> (Config, Vec<String>, Vec<String>) {
        // `read_from_with_trust` decodes by BOM (`decode_config_text`) rather
        // than failing on non-UTF-8, so a UTF-16 config written by PowerShell
        // 5.1's `>` still loads. It also follows a symlinked config to its
        // regular-file target, as `ConfigEdit::begin` does before writing.
        // Dotfile managers (GNU Stow, chezmoi, a manual `ln -s`) routinely make
        // `$XDG_CONFIG_HOME/kettle/config` a symlink into a tracked repo. The
        // low-level `read_config_bytes` reader is deliberately `O_NOFOLLOW`, so
        // without that step edits would land on the real target while startup
        // silently loaded all defaults. A missing config or a non-regular
        // target is an error, handled below as defaults.
        match Self::read_or_log(path, trust) {
            Some(loaded) => (loaded.config, loaded.unknown_keys, loaded.malformed_values),
            None => (Config::default(), Vec::new(), Vec::new()),
        }
    }

    fn read_or_log(path: &Path, trust: ConfigTrust) -> Option<LoadedConfig> {
        match Self::read_from_with_trust(path, trust) {
            Ok(loaded) => Some(loaded),
            // `read_config_bytes` folds the size + cap into the error
            // message itself (`InvalidData`), so surface it as-is rather
            // than re-deriving the byte count from a second `metadata()`
            // call.
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                log::warn!("{e}; using defaults");
                None
            }
            Err(e) => {
                log::warn!("could not read config {}: {e}", path.display());
                None
            }
        }
    }

    pub fn parse_text(text: &str) -> Config {
        Self::parse_collect(text).0
    }

    /// Every boolean config key (both kebab- and snake-case spellings) that
    /// `parse_collect` routes through `parse_bool`, so `--check-config` flags a
    /// typo like `borderless = treu` or `login-shell = yse` instead of letting
    /// it silently keep the default. Kept in lockstep with `parse_collect` by
    /// `bool_and_enum_typos_are_all_flagged`.
    const BOOL_KEYS: &'static [&'static str] = &[
        "restore-scrollback-remote",
        "restore_scrollback_remote",
        "grapheme-clustering",
        "grapheme_clustering",
        "bidi",
        "allow-bold",
        "allow_bold",
        "always-on-top",
        "always-split-with-profile",
        "always_on_top",
        "always_split_with_profile",
        "audible-bell",
        "audible_bell",
        "autoclean-groups",
        "autoclean_groups",
        "gpu-force-software",
        "gpu_force_software",
        "background-blur",
        "background_blur",
        "window-blur",
        "window_blur",
        "bold-is-bright",
        "bold_is_bright",
        "builtin-box-drawing",
        "builtin_box_drawing",
        "borderless",
        "check-for-updates",
        "clear-select-on-copy",
        "clear_select_on_copy",
        "clipboard-paste-protection",
        "clipboard_paste_protection",
        "close-button-on-tab",
        "close_button_on_tab",
        "record-raw-input",
        "record_raw_input",
        "copy-trim-whitespace",
        "copy-on-select",
        "copy-on-selection",
        "copy_on_select",
        "copy_on_selection",
        "cursor-blink",
        "cursor-color-default",
        "cursor-style-blink",
        "cursor_blink",
        "cursor_color_default",
        "detachable-tabs",
        "detachable_tabs",
        "disable-mouse-paste",
        "disable-mousewheel-zoom",
        "disable_mouse_paste",
        "disable_mousewheel_zoom",
        "extra-styling",
        "extra_styling",
        "force-no-bell",
        "force_no_bell",
        "full-screen",
        "full_screen",
        "geometry-hinting",
        "geometry_hinting",
        "hide-from-taskbar",
        "quick-terminal-animation",
        "quick-terminal-autohide",
        "hide-on-lose-focus",
        "hide_from_taskbar",
        "hide_on_lose_focus",
        "icon-bell",
        "icon_bell",
        "invert-search",
        "invert_search",
        "link-single-click",
        "link_single_click",
        "log-strip-ansi",
        "log_strip_ansi",
        "login-shell",
        "login_shell",
        "macos-cursor-blink-layer",
        "macos_cursor_blink_layer",
        "osc52-notify",
        "osc52_notify",
        "shell-integration",
        "shell_integration",
        "mouse-autohide",
        "mouse-hide",
        "mouse-hide-while-typing",
        "mouse_autohide",
        "paste-image-preview",
        "paste_image_preview",
        "paste-video-preview",
        "paste_video_preview",
        "video-preview-hover",
        "video_preview_hover",
        "new-tab-after-current-tab",
        "new_tab_after_current_tab",
        "putty-paste-style",
        "putty-paste-style-source-clipboard",
        "putty_paste_style",
        "putty_paste_style_source_clipboard",
        "scroll-on-input",
        "scroll-on-keystroke",
        "scroll-on-output",
        "scrollback-infinite",
        "scrollback_infinite",
        "scroll-tabbar",
        "scroll_tabbar",
        "search-wrap",
        "search_wrap",
        "show-titlebar",
        "show_titlebar",
        "smart-copy",
        "smart_copy",
        "split-to-group",
        "split_to_group",
        "ssh-config-hosts",
        "ssh_config_hosts",
        "sticky",
        "title-at-bottom",
        "title-hide-sizetext",
        "title-use-system-font",
        "title_at_bottom",
        "title_hide_sizetext",
        "title_use_system_font",
        "update-check",
        "agent-display",
        "agent_display",
        "agent-display-claude-code",
        "agent_display_claude_code",
        "agent-display-codex",
        "agent_display_codex",
        "agent-display-agy",
        "agent_display_agy",
        "urgent-bell",
        "urgent_bell",
        "use-custom-command",
        "use-custom-url-handler",
        "use-system-font",
        "use-theme-colors",
        "use_custom_command",
        "use_custom_url_handler",
        "use_system_font",
        "use_theme_colors",
        "vim-menu-nav",
        "vim_menu_nav",
        "visible-bell",
        "visible_bell",
    ];

    /// Scan a config text for keys whose value doesn't parse to the
    /// expected numeric / enum form — those would silently fall back to
    /// the default in `parse_collect`, leaving the user thinking their
    /// `font-size = 14px` (or `scrollback = lots`, etc.) took effect.
    /// Includes malformed assignments the tokenizer drops. The strings
    /// are surfaced by `kettle --check-config`.
    pub fn detect_malformed_values(text: &str) -> Vec<String> {
        let mut bad: Vec<_> = malformed_config_lines(text)
            .map(|(_, line, reason)| {
                let reason = match reason {
                    ConfigLineError::MissingEquals => "missing `=` separator",
                    ConfigLineError::MissingKey => "missing key",
                    ConfigLineError::NulByte => "contains a NUL byte",
                };
                format!("{reason}: {line:?}")
            })
            .collect();
        // The entries come from the whole text: the tokenizer strips the one
        // BOM itself, and a second one stays in the key, as the loader reads it.
        bad.extend(
            Self::malformed_entries(text)
                .into_iter()
                .map(|(_, entry)| entry),
        );
        bad
    }

    /// The `key = value` entries of `text` whose value the key rejects, each
    /// with its line number. The same spelling of a key can be valid in one
    /// section and not in another, so the line is what identifies an entry.
    fn malformed_entries(text: &str) -> Vec<(usize, String)> {
        let mut bad = Vec::new();
        for e in parse::parse(text) {
            let v = &e.value;
            // Empty values mean "reset to default" (parse.rs), which the apply
            // arms honor. Skip the check for them so the diagnostic does not
            // flag a value the runtime accepts.
            if v.trim().is_empty() {
                continue;
            }
            let ok = match e.key.as_str() {
                "full-screen" if e.in_keybindings => keybinds::parse_trigger(v).is_some(),
                // Padding has no runtime clamp; big pads just shrink the body
                // area (`cap_axis_cells` keeps screenshots safe). Require what
                // the apply arm does, `valid_padding`: `"inf".parse::<f32>()`
                // succeeds, so without this the diagnostic would pass a value
                // the runtime ignores.
                "padding-x"
                | "padding_x"
                | "window-padding-x"
                | "window_padding_x"
                | "padding-y"
                | "padding_y"
                | "window-padding-y"
                | "window_padding_y" => valid_padding(v).is_some(),
                // Numerics with a *runtime clamp* must parse AND land inside
                // the clamp range, or `--check-config` would pass a value the
                // runtime changes. The runtime still clamps; the warning just
                // makes the change visible.
                "quick-terminal-position" => QuickTerminalPosition::parse(v).is_some(),
                "quick-terminal-size" => v.parse::<u8>().is_ok_and(|n| (1..=100).contains(&n)),
                "quick-terminal-hotkey" => v == "none" || parse_quick_terminal_hotkey(v).is_some(),
                "font-size" => v.parse::<f32>().is_ok_and(|n| (5.0..=72.0).contains(&n)),
                "font" => parse_font_description(v)
                    .is_some_and(|(_, size)| size.is_none_or(|n| (5.0..=72.0).contains(&n))),
                "background-opacity" => v.parse::<f32>().is_ok_and(|n| (0.0..=1.0).contains(&n)),
                "unfocused-split-opacity" => {
                    v.parse::<f32>().is_ok_and(|n| (0.1..=1.0).contains(&n))
                }
                "bell-flash-intensity" | "bell_flash_intensity" => {
                    v.parse::<f32>().is_ok_and(|n| (0.0..=1.0).contains(&n))
                }
                "scroll-multiplier" | "mouse-scroll-multiplier" => {
                    v.parse::<f32>().is_ok_and(|n| (0.1..=50.0).contains(&n))
                }
                "scrollbar-width" | "scrollbar_width" => {
                    v.parse::<f32>().is_ok_and(|n| (2.0..=40.0).contains(&n))
                }
                "tab-min-width" | "tab_min_width" => {
                    v.parse::<f32>().is_ok_and(|n| (40.0..=600.0).contains(&n))
                }
                "minimum-contrast" => v.parse::<f32>().is_ok_and(|n| (0.0..=21.0).contains(&n)),
                // Scrollback accepts unlimited/infinite/0 as "no cap" plus any
                // non-negative integer up to `INFINITE_SCROLLBACK` (10 M lines).
                // Larger values would allocate >100 GB of history rows; the
                // apply arm clamps them, and this flags them. The key list
                // matches the apply arm's aliases.
                "scrollback" | "scrollback-limit" | "scrollback-lines" => {
                    v.eq_ignore_ascii_case("infinite")
                        || v.eq_ignore_ascii_case("unlimited")
                        || v.parse::<usize>().is_ok_and(|n| n <= INFINITE_SCROLLBACK)
                }
                "scrollback-bytes" | "scrollback-byte-limit" | "scrollback-memory" => {
                    parse_byte_size(v).is_some_and(|n| n <= MAX_SCROLLBACK_BYTES)
                }
                // Same shape as the float-range checks above:
                // parse_collect clamps to [50, 5000], so
                // `cursor-blink-interval = 99999` silently becomes
                // 5000 — surface it now so the user's diagnostic
                // matches their runtime.
                "cursor-blink-interval" => v.parse::<u64>().is_ok_and(|n| (50..=5000).contains(&n)),
                // parse_collect clamps to [0, 3600] seconds.
                "cursor-blink-timeout" => v.parse::<u64>().is_ok_and(|n| n <= 3600),
                // The notification thresholds are clamped at parse
                // (`tab-silence` to [1000, 600000]; `command-notify` to
                // [0, 86_400_000] with 0 = disable). Bounds mirror the
                // apply-arm clamps exactly.
                "tab-silence-threshold-ms" | "tab-silence-threshold" => {
                    v.parse::<u64>().is_ok_and(|n| (1_000..=600_000).contains(&n))
                }
                "command-notify-threshold-ms"
                | "command-notify-threshold"
                | "command_notify_threshold_ms"
                | "command_notify_threshold" => {
                    v.parse::<u64>().is_ok_and(|n| n <= 86_400_000)
                }
                // The remaining clamped/range-checked numerics. parse_collect
                // clamps (or, for lat/long, silently discards) an out-of-range
                // value, so flag it here. Bounds mirror the parse_collect
                // clamp/range arms.
                "handle-size" | "handle_size" => {
                    v.parse::<i32>().is_ok_and(|n| (-1..=50).contains(&n))
                }
                "window-width" | "window_width" => v
                    .parse::<u32>()
                    .is_ok_and(|n| (WINDOW_WIDTH_MIN..=WINDOW_WIDTH_MAX).contains(&n)),
                "window-height" | "window_height" => v
                    .parse::<u32>()
                    .is_ok_and(|n| (WINDOW_HEIGHT_MIN..=WINDOW_HEIGHT_MAX).contains(&n)),
                "window-position-x" | "window_position_x" | "window-position-y"
                | "window_position_y" => v.parse::<i32>().is_ok(),
                "tab-bar-width" | "tab_bar_width" => {
                    v.parse::<f32>().is_ok_and(|n| (40.0..=600.0).contains(&n))
                }
                "background-darkness" | "background_darkness" => {
                    v.parse::<f32>().is_ok_and(|n| (0.0..=1.0).contains(&n))
                }
                "cell-height" | "cell_height" | "cell-width" | "cell_width" => {
                    v.parse::<f32>().is_ok_and(|n| (0.5..=3.0).contains(&n))
                }
                "inactive-color-offset"
                | "inactive_color_offset"
                | "inactive-bg-color-offset"
                | "inactive_bg_color_offset" => {
                    v.parse::<f32>().is_ok_and(|n| (0.0..=1.0).contains(&n))
                }
                // theme-schedule-lat/long are *range-checked* (out-of-range is
                // discarded, leaving the schedule unset) — the doc at the
                // `theme_schedule_lat` field even promises this diagnostic.
                "theme-schedule-lat" | "theme_schedule_lat" => {
                    v.parse::<f64>().is_ok_and(|n| (-90.0..=90.0).contains(&n))
                }
                "theme-schedule-long"
                | "theme_schedule_long"
                | "theme-schedule-lon"
                | "theme_schedule_lon"
                | "theme-schedule-longitude"
                | "theme_schedule_longitude" => {
                    v.parse::<f64>().is_ok_and(|n| (-180.0..=180.0).contains(&n))
                }
                // Color keys: `Rgb::parse` accepts `#RRGGBB`, `rgb:RR/GG/BB`,
                // X11 names ("red"), etc. Bad values otherwise silently
                // keep the default — same trap as the numeric keys.
                "background"
                | "foreground"
                // The apply path accepts the Terminator
                // `background-color`/`foreground-color` (and `_color`) aliases,
                // so a bad color under those spellings must be diagnosed too.
                | "background-color"
                | "background_color"
                | "foreground-color"
                | "foreground_color"
                | "cursor-color"
                | "cursor-bg-color"
                | "cursor_bg_color"
                | "cursor-fg-color"
                | "cursor_fg_color"
                | "selection-background"
                | "selection-foreground"
                | "search-foreground"
                | "search-background"
                | "split-divider-color"
                | "focused-split-color"
                | "split-divider-color-focused"
                | "title-transmit-bg-color"
                | "title_transmit_bg_color"
                | "title-receive-bg-color"
                | "title_receive_bg_color"
                | "title-inactive-bg-color"
                | "title_inactive_bg_color"
                | "title-transmit-fg-color"
                | "title_transmit_fg_color"
                | "title-receive-fg-color"
                | "title_receive_fg_color"
                | "title-inactive-fg-color"
                | "title_inactive_fg_color" => Rgb::parse(v).is_some(),
                // `accent-color` accepts a hex color, `auto`
                // (Peacock — vary by working directory + window; the
                // default), or `theme`/`off`/`none` (static theme accent).
                "accent-color" | "accent_color" => {
                    let t = v.trim();
                    t.eq_ignore_ascii_case("auto")
                        || t.eq_ignore_ascii_case("theme")
                        || t.eq_ignore_ascii_case("off")
                        || t.eq_ignore_ascii_case("none")
                        || Rgb::parse(t).is_some()
                }
                // In `keybind = <trigger>=<action>`, both halves must pass the
                // same predicates `apply_keybind` uses, or the binding is
                // silently dropped. The action half also accepts the unbind
                // sentinels (`unbind`, `none`, `null`, `false`, empty), which
                // remove a default trigger. Split on the LAST `=`, as
                // `apply_keybind` does, so rebinding the `=` key (`ctrl+==…`)
                // is not flagged.
                "keybind" => v.rsplit_once('=').is_some_and(|(t, a)| {
                    let act = a.trim();
                    keybinds::parse_trigger(t.trim()).is_some()
                        && (keybinds::is_unbind_token(act) || Action::from_name(a).is_some())
                }),
                // The parser skips unknown theme names. Report them so the
                // user can correct the ignored assignments.
                "theme" | "light-theme" | "light_theme" | "dark-theme" | "dark_theme" => {
                    Theme::find_name(v).is_some()
                }
                // A malformed `theme-schedule` (bad HH:MM, bad mode word,
                // missing comma) makes `parse_theme_schedule` return None and
                // silently unsets the schedule. Flag it, as the lat/long
                // sub-keys are.
                "theme-schedule" | "theme_schedule" => parse_theme_schedule(v).is_some(),
                // `ask-before-closing` typo silently fell back
                // to the default with no warning.
                "ask-before-closing" | "ask_before_closing" => matches!(
                    v.to_ascii_lowercase().as_str(),
                    "always"
                        | "busy"
                        | "running"
                        | "when-running"
                        | "when_running"
                        | "never"
                        | "multiple"
                        | "multiple-terminals"
                        | "multiple_terminals"
                        | "busy-or-multiple"
                        | "busy_or_multiple"
                ),
                // Enum keys whose apply arm has a
                // `_ => DefaultVariant` fallthrough — a typo silently took the
                // default with no warning. Validate against the explicit variant
                // set plus the default's conventional spelling.
                "status-bar" | "statusbar" => matches!(
                    v.to_ascii_lowercase().as_str(),
                    "off" | "false" | "none" | "top" | "bottom" | "true" | "on"
                ),
                "exit-behavior" => matches!(v.to_ascii_lowercase().as_str(), "close" | "close-on-success" | "hold"),
                "exit-action" | "exit_action" => {
                    matches!(v.to_ascii_lowercase().as_str(), "close" | "restart" | "hold")
                }
                "agent-server" | "agent_server" => matches!(
                    v.to_ascii_lowercase().as_str(),
                    "off" | "read-only" | "read_only" | "readonly" | "full"
                ),
                "backspace-binding" | "backspace_binding" | "delete-binding"
                | "delete_binding" => matches!(
                    v.to_ascii_lowercase().as_str(),
                    "ascii-del"
                        | "ascii_del"
                        | "control-h"
                        | "ctrl-h"
                        | "control_h"
                        | "escape-sequence"
                        | "escape_sequence"
                        | "automatic"
                        | "auto"
                ),
                "broadcast-default" | "broadcast_default" => {
                    matches!(v.to_ascii_lowercase().as_str(), "all" | "off" | "none" | "group")
                }
                "language" => LanguagePreference::parse(v).is_some(),
                "theme-mode" | "theme_mode" => matches!(
                    v.to_ascii_lowercase().as_str(),
                    "light" | "dark" | "auto" | "system" | "follow-system" | "follow_system"
                        | "explicit"
                ),
                "background-type" | "background_type" => {
                    matches!(
                        v.to_ascii_lowercase().as_str(),
                        "solid" | "image" | "starfield" | "transparent"
                    )
                }
                // The renderer's `match` on the three background-image
                // placement values has a silent `_ =>` fallback (mode to
                // stretch_and_fill, align to center/middle), so a typo like
                // `mode = tyle` would place the image wrong without a warning.
                // Pin the accepted value set (matching kettle-render's match +
                // the docs).
                "background-image-mode" | "background_image_mode" => matches!(
                    v.to_ascii_lowercase().as_str(),
                    "tile" | "center" | "scale" | "stretch_and_fill"
                ),
                "background-image-align-horiz" | "background_image_align_horiz" => matches!(
                    v.to_ascii_lowercase().as_str(),
                    "left" | "center" | "right"
                ),
                "background-image-align-vert" | "background_image_align_vert" => matches!(
                    v.to_ascii_lowercase().as_str(),
                    "top" | "middle" | "bottom"
                ),
                "text-renderer" | "text_renderer" => {
                    matches!(v.to_ascii_lowercase().as_str(), "grid" | "legacy")
                }
                "background-animation" | "background_animation" => matches!(
                    v.to_ascii_lowercase().as_str(),
                    "when-focused"
                        | "when_focused"
                        | "focused"
                        | "always"
                        | "true"
                        | "on"
                        | "yes"
                        | "off"
                        | "false"
                        | "no"
                        | "none"
                        | "static"
                ),
                "chrome-background" | "chrome_background" => matches!(
                    v.to_ascii_lowercase().as_str(),
                    "theme" | "auto" | "black" | "white"
                ),
                "completion-overlay" | "completion_overlay" => matches!(
                    v.to_ascii_lowercase().as_str(),
                    "auto" | "on" | "true" | "yes" | "off" | "false" | "no" | "none"
                ),
                "lua-sandbox" | "lua_sandbox" => {
                    matches!(
                        v.to_ascii_lowercase().as_str(),
                        "restricted" | "safe" | "trusted" | "unsafe"
                    )
                }
                // Each enum apply arm in `parse_collect` has a
                // `_ => DefaultVariant` fallthrough, so a typo (`bell = loud`,
                // `cursor-style = wibble`, `scrollbar = sometimes`) would
                // silently take the default. Pin the documented variants so
                // `--check-config` flags unknown values; the lists mirror the
                // apply arms exactly.
                // `cursor-shape` / `cursor_shape` are Terminator's spelling of
                // `cursor-style`. `beam` (Alacritty's name), `ibeam` and
                // `i-beam` are aliases for kettle's `bar`. Values match
                // case-insensitively, as in the apply arm.
                "cursor-unfocused-style" => matches!(
                    v.to_ascii_lowercase().as_str(), "hollow" | "hidden" | "unchanged"
                ),
                "cursor-style" | "cursor-shape" | "cursor_shape" => matches!(
                    v.to_ascii_lowercase().as_str(),
                    "block" | "underline" | "bar" | "beam" | "ibeam" | "i-beam"
                ),
                // Enum keys are case-insensitive, like the apply arms, so
                // `bell = OFF` validates the same as `bell = off`.
                "bell" => matches!(
                    v.to_ascii_lowercase().as_str(),
                    "off" | "none" | "false" | "visual" | "flash" | "attention" | "urgent" | "both"
                ),
                "osc52" | "clipboard" => matches!(
                    v.to_ascii_lowercase().as_str(),
                    "off"
                        | "none"
                        | "disabled"
                        | "false"
                        | "paste"
                        | "read"
                        | "both"
                        | "all"
                        | "true"
                        | "copy"
                ),
                "macos-option-as-alt" | "macos_option_as_alt" => matches!(
                    v.to_ascii_lowercase().as_str(),
                    "none" | "left" | "right" | "both"
                ),
                "modify-other-keys" | "modify_other_keys" => matches!(
                    v.to_ascii_lowercase().as_str(),
                    "auto" | "always" | "enter" | "off"
                ),
                "keybind-yield" | "keybind_yield" => {
                    matches!(v.to_ascii_lowercase().as_str(), "auto" | "off")
                }
                "paste-protection" => matches!(v.to_ascii_lowercase().as_str(), "auto" | "always" | "off"),
                "paste-max-bytes" => parse_paste_max_bytes(v).is_some(),
                "paste-files" | "paste-images" | "paste-image" => {
                    parse_paste_policy(v).is_some()
                }
                "record" => matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "off" | "none" | "disabled" | "false" | "0" | "on" | "enabled" | "true" | "1"
                        | "yes"
                ),
                // A per-cast budget below MIN_RECORD_BYTES is rejected rather
                // than read as "unlimited": it cannot hold the asciicast
                // header, so the recorder would refuse to start every session.
                "record-max-bytes" => {
                    parse_byte_size(v).is_some_and(|n| n as u64 >= MIN_RECORD_BYTES)
                }
                "record-max-directory-bytes" => {
                    parse_byte_size(v).is_some_and(|n| n as u64 >= MIN_RECORD_DIRECTORY_BYTES)
                }
                "record-max-files" => v.parse::<usize>().is_ok_and(|n| n > 0),
                // Boolean keys accept the same alias set `parse_bool`
                // recognizes. `BOOL_KEYS` lists both spellings of many keys,
                // but the tokenizer yields only the hyphenated form, so compare
                // each entry in that folded spelling.
                "restore-scrollback-lines" => v.parse::<usize>().is_ok_and(|n| n <= 10_000),
                "restore-session" | "restore_session" => RestoreSession::parse(v).is_some(),
                "shell-integration" | "shell_integration" =>
                    v.eq_ignore_ascii_case("auto") || parse_bool(v).is_some(),
                k if Self::BOOL_KEYS
                    .iter()
                    .any(|listed| listed.replace('_', "-") == k) =>
                {
                    parse_bool(v).is_some()
                }
                // More enum keys, which would otherwise reach `_ => true` and
                // pass a typo.
                "focus" => matches!(
                    v.to_ascii_lowercase().as_str(),
                    "sloppy" | "system" | "click"
                ),
                "window-state" | "window_state" => matches!(
                    v.to_ascii_lowercase().as_str(),
                    "maximise" | "maximize" | "fullscreen" | "hidden" | "normal"
                ),
                "gpu-power-preference" | "gpu_power_preference" => matches!(
                    v.to_ascii_lowercase().as_str(),
                    "low"
                        | "low-power"
                        | "integrated"
                        | "high"
                        | "high-performance"
                        | "discrete"
                        | "auto"
                        | "automatic"
                        | "none"
                ),
                "renderer" => RendererPreference::parse(v).is_some(),
                "gpu-backend" | "gpu_backend" => matches!(
                    v.to_ascii_lowercase().as_str(),
                    "auto" | "dx12" | "d3d12" | "directx12" | "vulkan" | "vk" | "metal" | "gl"
                        | "opengl" | "gles"
                ),
                "gpu-vendor-id" | "gpu_vendor_id" | "gpu-device-id" | "gpu_device_id" => {
                    parse_hex_or_dec_u32(v).is_some()
                }
                "search-case-sensitive"
                | "search_case_sensitive"
                | "case-sensitive"
                | "case_sensitive" => {
                    matches!(
                        v.to_ascii_lowercase().as_str(),
                        "smart" | "auto" | "always" | "sensitive" | "never" | "insensitive"
                    ) || parse_bool(v).is_some()
                }
                "macos-titlebar-style" | "linux-titlebar-style" => matches!(
                    v.to_ascii_lowercase().as_str(), "tabs" | "native"
                ),
                "tab-bar" => matches!(
                    v.to_ascii_lowercase().as_str(),
                    "off" | "none" | "false" | "auto" | "always"
                ),
                "tab-bar-position" | "tab-position" | "tab_position" => {
                    // Terminator parity (terminatorlib/config.py:144
                    // `tab_position` accepts
                    // top/left/right/bottom/hidden). kettle draws top and bottom
                    // bars and a vertical strip for left/right, and treats
                    // `hidden` as the well-known alias for `tab-bar = off` (the
                    // separate visibility key). `tab-position` / `tab_position`
                    // are Terminator's spellings; kettle's canonical key is
                    // `tab-bar-position`.
                    matches!(
                        v.to_ascii_lowercase().as_str(),
                        "top" | "bottom" | "hidden" | "left" | "right"
                    )
                }
                "scrollbar" => matches!(
                    v.to_ascii_lowercase().as_str(),
                    "never" | "off" | "false" | "auto" | "always"
                ),
                "link-underline" | "link_underline" => LinkUnderline::parse(v).is_some(),
                "media-open-mode" | "media_open_mode" => matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "overlay" | "lane"
                ),
                "preview-lane-side" | "preview_lane_side" => matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "bottom" | "right"
                ),
                "reduce-motion" | "reduce_motion" => matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "auto" | "on" | "true" | "yes" | "off" | "false" | "no"
                ),
                "add-kettle-to-path" | "add_kettle_to_path" => matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "auto" | "on" | "true" | "yes" | "off" | "false" | "no"
                ),
                "update-policy" | "update_policy" => matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "off" | "notify" | "auto"
                ),
                "update-check-interval-hours" | "update_check_interval_hours" => {
                    // Mirror the apply-arm `.max(1)` clamp: `0` is silently
                    // floored to 1 at runtime, so flag it rather than letting
                    // `--check-config` disagree with the effective value.
                    v.trim().parse::<u32>().is_ok_and(|n| n >= 1)
                }
                "resize-overlay" | "resize_overlay" => matches!(
                    v.to_ascii_lowercase().as_str(),
                    "never" | "off" | "false" | "always" | "on" | "true" | "after-first"
                        | "after_first"
                ),
                // `font-feature` is comma-separated; every token must
                // parse via the documented `FontFeature::parse` shape
                // (`liga`, `+calt`, `cv01=2`, etc.). One bad token in
                // the list is enough to flag — that token's silently
                // dropped while the rest apply, leaving the user with
                // a half-applied feature set. Skip
                // empty/whitespace tokens so a trailing comma (`liga,`)
                // or `liga, , calt` isn't a false-positive — the apply
                // path already tolerates them (it `if let Some`-skips).
                "font-feature" => v
                    .split(',')
                    .filter(|t| !t.trim().is_empty())
                    .all(|tok| FontFeature::parse(tok).is_some()),
                // `ssh-host = name=user@host`: the apply arm keeps only a
                // valid name and target, so flag exactly what it drops (no
                // `=`, an empty half, a target that starts with `-` or holds
                // whitespace, a name with control or bidi characters).
                "ssh-host" => v.split_once('=').is_some_and(|(n, t)| {
                    ssh_config::is_valid_ssh_host_name(n.trim())
                        && ssh_config::is_valid_ssh_target(t.trim())
                }),
                // `palette = N=#hex`: both halves must parse, AND N
                // must fit the implementation's 0..=15 range.
                // Indices 16..=255 are documented as belonging to the xterm
                // 256-color extension, but the apply path only writes
                // `theme.palette[0..16]`, so flag a higher index instead of
                // ignoring it silently. Runtime support for 16..=255 needs a
                // much bigger Theme/renderer refactor.
                "palette" => {
                    // parse_collect accepts `palette = N=#hex` (single-slot
                    // override), a colon-separated list, and `palette = NAME` (a
                    // Terminator-style named palette via Theme::find_name with
                    // `_`->` ` fallback). Validate each form the way it applies.
                    if let Some((i, h)) = v.split_once('=') {
                        i.trim().parse::<usize>().is_ok_and(|n| n < 16)
                            && Rgb::parse(h.trim()).is_some()
                    } else if v.contains(':') {
                        // Terminator writes its palette as one colon-separated
                        // list of 8 or 16 colours. Validate with the same parser
                        // that applies it, so the two cannot disagree.
                        parse_colon_palette(v).is_some()
                    } else {
                        named_palette_theme(v).is_some()
                    }
                }
                // Trigger patterns must be valid regex. Otherwise
                // `compile_triggers` fails `Regex::new` at runtime and the
                // trigger silently never fires (only a log::warn the user often
                // doesn't see). Only the part before the `::` separator in
                // `REGEX :: command` is the regex; the command may contain
                // regex metacharacters (`foo :: grep bar[baz`). Split with
                // `parse_trigger_with_command`, as the apply path does, so the
                // diagnostic and the runtime agree on what's a regex.
                "trigger" => match parse_trigger_with_command(v.trim()) {
                    Some((pat, _)) => regex::Regex::new(&pat).is_ok(),
                    None => regex::Regex::new(v.trim()).is_ok(),
                },
                "env" => parse_env_assignment(v).is_some(),
                "menu-item" | "menu_item" => v
                    .split_once('=')
                    .is_some_and(|(l, c)| !l.trim().is_empty() && !c.trim().is_empty()),
                _ => true,
            };
            if !ok {
                // Echo the user's own spelling. The parser folds `_`→`-`
                // internally, but a diagnostic that renames their key sends
                // them looking for a line their file does not contain.
                bad.push((e.line, format!("{} = {:?}", e.raw_key, v)));
            }
        }
        bad
    }

    /// Keys kettle ACCEPTS but does not act on.
    ///
    /// Each of these parses, passes `--check-config`, and is documented — and
    /// has no consumer on the current target. Silently accepting a
    /// setting that does nothing is the worst of the three options: rejecting
    /// them would break configs that load today, and implementing five
    /// unrelated features is not a config change. So they stay accepted and
    /// `--check-config` says plainly that they are inert.
    ///
    /// Removing a key from this list means either implementing it or deciding
    /// it should be rejected; it must not simply be dropped.
    pub const INERT_KEYS: &'static [&'static str] = &[
        "audible-bell",
        "cursor-color-default",
        "enabled-plugins",
        #[cfg(not(target_os = "macos"))]
        "macos-option-as-alt",
        #[cfg(not(target_os = "macos"))]
        "macos-cursor-blink-layer",
        "extra-styling",
        "http-proxy",
        "title-font",
        "title-use-system-font",
        "use-system-font",
        "use-theme-colors",
    ];

    /// Which [`Config::INERT_KEYS`] this text actually sets, in file order,
    /// spelled the way the file spells them.
    ///
    /// One setting is reported once however many ways it is written. The
    /// parser folds `_` to `-` and lowercases first, so `use-system-font` and
    /// `use_system_font` are one key set twice, not two problems to fix.
    pub fn inert_keys_present(text: &str) -> Vec<String> {
        let mut seen = Vec::new();
        let mut reported = Vec::new();
        for entry in parse::parse(text) {
            if Self::INERT_KEYS.contains(&entry.key.as_str()) && !seen.contains(&entry.key) {
                seen.push(entry.key.clone());
                reported.push(entry.raw_key.clone());
            }
        }
        reported
    }

    /// Parse, also returning any unrecognized config keys (typo guard,
    /// surfaced by `kettle --check-config` and a startup `log::warn`).
    pub fn parse_collect(text: &str) -> (Config, Vec<String>) {
        let mut cfg = Config::default();
        let mut explicit_palette: Vec<(usize, Rgb)> = Vec::new();
        // Collected during the loop, applied after it — see the arm below.
        let mut scrollback_infinite: Option<bool> = None;
        // Explicit single-color overrides (background / foreground / cursor
        // block + glyph / selection bg + fg) are stashed here and applied AFTER
        // the theme / `explicit_palette` re-apply block below, so an explicit
        // color wins over a `theme =` line regardless of order. Precedence:
        // explicit single-color line > palette override > theme.
        let mut explicit_background: Option<Rgb> = None;
        let mut explicit_foreground: Option<Rgb> = None;
        let mut explicit_cursor: Option<Rgb> = None;
        let mut explicit_cursor_text: Option<Rgb> = None;
        let mut explicit_selection_bg: Option<Rgb> = None;
        let mut explicit_selection_fg: Option<Rgb> = None;
        let mut unknown: Vec<String> = Vec::new();
        // Terminator splits bell into two orthogonal
        // bools (`visible_bell`, `urgent_bell`). Track them through
        // the parse loop and compose into `cfg.bell` at end-of-parse
        // so the result doesn't OR with kettle's default `Both`.
        let mut terminator_visible_bell: Option<bool> = None;
        let mut terminator_urgent_bell: Option<bool> = None;
        // Track whether the canonical `bell =` key was explicitly set
        // so that an explicit kettle-style mode wins over compat
        // aliases — same precedence rule kettle has elsewhere for
        // canonical key vs Terminator-spelled alias.
        let mut explicit_canonical_bell = false;
        let entries = parse::parse(text);
        // Preserve fixed mode for bundled themes and existing blank assignments.
        // Named Terminator palettes are another spelling of a fixed theme.
        let has_theme = entries.iter().any(|entry| match entry.key.as_str() {
            "theme" => entry.value.trim().is_empty() || Theme::find_name(&entry.value).is_some(),
            "palette" => named_palette_theme(&entry.value).is_some(),
            _ => false,
        });
        let has_theme_mode = entries
            .iter()
            .any(|entry| matches!(entry.key.as_str(), "theme-mode" | "theme_mode"));
        if has_theme && !has_theme_mode {
            cfg.theme_mode = ThemeMode::Explicit;
        }
        let has_exit_behavior = entries.iter().any(|entry| entry.key == "exit-behavior");
        // A canonical policy wins regardless of line order. This matters for
        // migrated configs that still carry the legacy boolean below it.
        let has_update_policy = entries
            .iter()
            .any(|entry| matches!(entry.key.as_str(), "update-policy" | "update_policy"));
        // `font` fills only what an explicit `font-family` or `font-size` line
        // does not set, wherever the lines sit in the file.
        let has_font_family = entries
            .iter()
            .any(|entry| entry.key == "font-family" && !entry.value.trim().is_empty());
        let has_font_size = entries.iter().any(|entry| {
            entry.key == "font-size" && entry.value.parse::<f32>().is_ok_and(f32::is_finite)
        });
        for e in entries {
            match e.key.as_str() {
                // An empty `font-family =` would blank the family string and
                // break the renderer's `measure_cell` (cosmic-text falls back
                // to *some* font, but cell metrics drift). The parser docstring
                // promises "empty value resets the key", so skip the assignment
                // and keep the default (or an earlier valid override). The
                // per-style overrides reset to `None` on empty.
                "font-family" => {
                    if !e.value.trim().is_empty() {
                        cfg.font_family = e.value.clone();
                    }
                }
                // Terminator's `font = Mono 10`: a Pango font description
                // carrying both family and size. An explicit `font-family` or
                // `font-size` wins regardless of line order.
                "font" => {
                    if let Some((family, size)) = parse_font_description(&e.value) {
                        if !family.is_empty() && !has_font_family {
                            cfg.font_family = family;
                        }
                        if let Some(size) = size.filter(|_| !has_font_size) {
                            cfg.font_size = size.clamp(5.0, 72.0);
                        }
                    }
                }
                "font-family-bold" => {
                    if !e.value.trim().is_empty() {
                        cfg.font_family_bold = Some(e.value.clone());
                    } else {
                        cfg.font_family_bold = None;
                    }
                }
                "font-family-italic" => {
                    if !e.value.trim().is_empty() {
                        cfg.font_family_italic = Some(e.value.clone());
                    } else {
                        cfg.font_family_italic = None;
                    }
                }
                "font-family-bold-italic" => {
                    if !e.value.trim().is_empty() {
                        cfg.font_family_bold_italic = Some(e.value.clone());
                    } else {
                        cfg.font_family_bold_italic = None;
                    }
                }
                "font-size" => {
                    // Clamp at parse so `cfg.font_size` matches what the
                    // renderer will actually use (`clamp_font_size` is
                    // downstream), and `--check-config` echoes the real size.
                    // Parse-fail keeps the default.
                    if let Ok(v) = e.value.parse::<f32>()
                        && v.is_finite()
                    {
                        cfg.font_size = v.clamp(5.0, 72.0);
                    }
                }
                "theme" => {
                    if let Some(canonical) = Theme::find_name(&e.value) {
                        cfg.theme = Theme::by_name(canonical);
                        cfg.theme_name = canonical.to_string();
                    }
                }
                "background" | "background-color" | "background_color" => {
                    // Terminator parity: kettle's canonical key
                    // is `background`; `background-color` + `background_color`
                    // are accepted as compatibility aliases so a Terminator
                    // config copies in without rename. Same for `foreground`
                    // and the cursor / fullscreen keys below.
                    //
                    // Stash instead of writing
                    // `cfg.theme.background` in place so a later `theme =`
                    // line can't clobber it (applied post-theme below).
                    if let Some(c) = Rgb::parse(&e.value) {
                        explicit_background = Some(c);
                    }
                }
                "foreground" | "foreground-color" | "foreground_color" => {
                    if let Some(c) = Rgb::parse(&e.value) {
                        explicit_foreground = Some(c);
                    }
                }
                // `cursor-color` / Terminator's `cursor_bg_color` set the cursor
                // BLOCK color; `cursor-fg-color` / `cursor_fg_color` set the
                // color of the glyph UNDER the cursor (theme.cursor_text). The
                // focused block cursor renders solid in the block color with the
                // under-glyph recolored — the standard terminal model.
                "cursor-color" | "cursor-bg-color" | "cursor_bg_color" => {
                    if let Some(c) = Rgb::parse(&e.value) {
                        explicit_cursor = Some(c);
                    }
                }
                "cursor-fg-color" | "cursor_fg_color" => {
                    if let Some(c) = Rgb::parse(&e.value) {
                        explicit_cursor_text = Some(c);
                    }
                }
                "selection-background" => {
                    if let Some(c) = Rgb::parse(&e.value) {
                        explicit_selection_bg = Some(c);
                    }
                }
                "selection-foreground" => {
                    if let Some(c) = Rgb::parse(&e.value) {
                        explicit_selection_fg = Some(c);
                    }
                }
                "palette" => {
                    if let Some((i, h)) = e.value.split_once('=')
                        && let (Ok(i), Some(c)) = (i.trim().parse(), Rgb::parse(h.trim()))
                    {
                        explicit_palette.push((i, c));
                    } else if let Some(colors) = parse_colon_palette(&e.value) {
                        // Terminator's own spelling — `palette =
                        // "#2e3436:#cc0000:…"`, a colon-separated list of
                        // slots in order. This is the key most Terminator
                        // users customise, and it previously fell into the
                        // named-preset branch below (a colon list contains no
                        // `=`), failed `Theme::find_name`, and applied
                        // nothing: the whole palette silently discarded.
                        for (i, c) in colors.into_iter().enumerate() {
                            explicit_palette.push((i, c));
                        }
                    } else if !e.value.contains('=') {
                        // Terminator parity (palette named-preset alias):
                        // Terminator accepts `palette = solarized_dark` as a
                        // named preset that picks the whole 16-slot palette +
                        // cursor + selection colors at once. kettle treats
                        // `palette = NAME` as shorthand for `theme = NAME`,
                        // matched exactly (case-insensitively) by
                        // `Theme::find_name`; an unknown name applies nothing.
                        // Try direct match first, then underscore
                        // → space (Terminator uses `_`; kettle
                        // bundled names use spaces).
                        if let Some(name) = named_palette_theme(&e.value) {
                            cfg.theme_name = name.to_string();
                            cfg.theme = Theme::by_name(name);
                        }
                    }
                }
                "search-foreground" => {
                    if let Some(c) = Rgb::parse(&e.value) {
                        cfg.search_foreground = Some(c);
                    }
                }
                "search-background" => {
                    if let Some(c) = Rgb::parse(&e.value) {
                        cfg.search_background = Some(c);
                    }
                }
                // Terminator names it `scrollback_lines` (config.py:242), and
                // `scrollback_infinite` (config.py:243) is its unbounded flag,
                // which kettle expresses as the same key set to `infinite`.
                "scrollback-limit" | "scrollback" | "scrollback-lines" => {
                    let v = e.value.trim().to_ascii_lowercase();
                    // `0` / `infinite` / `unlimited` => effectively unbounded
                    // history (capped high to keep memory bounded).
                    if v == "infinite" || v == "unlimited" || v == "0" {
                        cfg.scrollback = INFINITE_SCROLLBACK;
                    } else if let Ok(n) = v.parse::<usize>() {
                        // Clamp at `INFINITE_SCROLLBACK`: a
                        // user with `scrollback = 100000000` would have
                        // allocated ~250 GB of history rows on the
                        // first PTY. The docstring on the constant
                        // calls 10 M lines "practical stand-in for
                        // infinite"; any higher value is asking for an
                        // OOM. detect_malformed_values surfaces it as
                        // a diagnostic so the user sees the clamp.
                        cfg.scrollback = n.min(INFINITE_SCROLLBACK);
                    }
                }
                // Terminator's unbounded-history flag. kettle expresses the
                // same thing as `scrollback = infinite`. Terminator treats the
                // boolean as an override of the line count, so it must not
                // depend on which line comes first in the file — applied after
                // the loop for that reason.
                "scrollback-infinite" => {
                    if let Some(b) = parse_bool(&e.value) {
                        scrollback_infinite = Some(b);
                    }
                }
                "scrollback-bytes" | "scrollback-byte-limit" | "scrollback-memory" => {
                    if let Some(n) = parse_byte_size(&e.value) {
                        cfg.scrollback_bytes = n.min(MAX_SCROLLBACK_BYTES);
                    }
                }
                // Accept the bare `padding-x`/`-y` spellings as aliases, which
                // the malformed-value diagnostic also accepts.
                "window-padding-x" | "padding-x" | "padding_x" => {
                    if let Some(v) = valid_padding(&e.value) {
                        cfg.padding_x = v;
                    }
                }
                "window-padding-y" | "padding-y" | "padding_y" => {
                    if let Some(v) = valid_padding(&e.value) {
                        cfg.padding_y = v;
                    }
                }
                "background-opacity" => {
                    // Clamp at parse so out-of-range values can't reach
                    // wgpu's `Color { a: ... }` (alpha < 0 or > 1
                    // produces undefined visual artifacts on some
                    // backends). detect_malformed_values warns the
                    // user but we still want the runtime safe even if
                    // they ignore the warning. Matches the
                    // already-clamped siblings (`unfocused-split-
                    // opacity`, `scroll-multiplier`, `minimum-contrast`,
                    // `cursor-blink-interval`).
                    if let Ok(v) = e.value.parse::<f32>()
                        && v.is_finite()
                    {
                        cfg.background_opacity = v.clamp(0.0, 1.0);
                    }
                }
                "completion-overlay" | "completion_overlay" => {
                    cfg.completion_overlay = match e.value.to_ascii_lowercase().as_str() {
                        "off" | "false" | "no" | "none" => CompletionOverlayMode::Off,
                        _ => CompletionOverlayMode::Auto,
                    };
                }
                "cursor-unfocused-style" => {
                    cfg.cursor_unfocused_style = match e.value.to_ascii_lowercase().as_str() {
                        "hidden" => CursorUnfocusedStyle::Hidden,
                        "unchanged" => CursorUnfocusedStyle::Unchanged,
                        _ => CursorUnfocusedStyle::Hollow,
                    };
                }
                "cursor-style" | "cursor-shape" | "cursor_shape" => {
                    // Terminator parity: Terminator's
                    // `cursor_shape` is kettle's `cursor-style`. Same
                    // enum values (`block` / `underline` / `bar`).
                    cfg.cursor_style = match e.value.to_ascii_lowercase().as_str() {
                        "underline" => CursorStyle::Underline,
                        // `beam` is Alacritty's name for the same
                        // vertical-bar cursor; the
                        // alias was added so Alacritty refugees don't get a
                        // silent Block fallback.
                        "bar" | "beam" | "ibeam" | "i-beam" => CursorStyle::Bar,
                        _ => CursorStyle::Block,
                    }
                }
                // Bool keys go through `parse_bool`, which accepts the standard
                // true/false aliases ("no", "off", "0", "disabled", ...). A
                // plain `!= "false"` check would read those as true. A bad
                // value keeps the current setting instead of flipping it.
                "cursor-style-blink" | "cursor-blink" | "cursor_blink" => {
                    // Terminator parity (config.py:165
                    // `cursor_blink`): Terminator's bool maps to
                    // kettle's `cursor-style-blink`. Default true
                    // matches both.
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.cursor_blink = b;
                    }
                }
                "bell" => {
                    // Lowercase the value so `bell = OFF` matches `bell = off`
                    // instead of falling into the catchall (BellMode::Both). The
                    // other enum keys fold case the same way.
                    explicit_canonical_bell = true;
                    cfg.bell = match e.value.to_ascii_lowercase().as_str() {
                        "off" | "none" | "false" => BellMode::Off,
                        "visual" | "flash" => BellMode::Visual,
                        "attention" | "urgent" => BellMode::Attention,
                        _ => BellMode::Both,
                    }
                }
                "osc52" | "clipboard" => {
                    cfg.osc52 = match e.value.to_ascii_lowercase().as_str() {
                        "off" | "none" | "disabled" | "false" => Osc52::Off,
                        "paste" | "read" => Osc52::Paste,
                        "both" | "all" | "true" => Osc52::Both,
                        _ => Osc52::Copy,
                    }
                }
                "osc52-notify" | "osc52_notify" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.osc52_notify = b;
                    }
                }
                "macos-cursor-blink-layer" | "macos_cursor_blink_layer" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.macos_cursor_blink_layer = b;
                    }
                }
                "macos-option-as-alt" | "macos_option_as_alt" => {
                    cfg.macos_option_as_alt = match e.value.to_ascii_lowercase().as_str() {
                        "left" => MacosOptionAsAlt::Left,
                        "right" => MacosOptionAsAlt::Right,
                        "both" => MacosOptionAsAlt::Both,
                        _ => MacosOptionAsAlt::None,
                    }
                }
                "modify-other-keys" | "modify_other_keys" => {
                    cfg.modify_other_keys = match e.value.to_ascii_lowercase().as_str() {
                        "always" | "enter" => ModifyOtherKeysMode::Always,
                        "off" => ModifyOtherKeysMode::Off,
                        _ => ModifyOtherKeysMode::Auto,
                    }
                }
                "keybind-yield" | "keybind_yield" => {
                    cfg.keybind_yield = match e.value.to_ascii_lowercase().as_str() {
                        "off" => KeybindYield::Off,
                        _ => KeybindYield::Auto,
                    }
                }
                "paste-protection" => {
                    cfg.paste_protection = match e.value.to_ascii_lowercase().as_str() {
                        "always" => PasteProtection::Always,
                        "off" => PasteProtection::Off,
                        _ => PasteProtection::Auto,
                    };
                }
                "paste-max-bytes" | "paste_max_bytes" => {
                    if let Some(n) = parse_paste_max_bytes(&e.value) {
                        cfg.paste_max_bytes = n;
                    }
                }
                "paste-files" => {
                    cfg.paste_files = if parse_paste_policy(&e.value) == Some(false) {
                        PasteFiles::Off
                    } else {
                        PasteFiles::On
                    }
                }
                "paste-images" | "paste-image" => {
                    cfg.paste_images = if parse_paste_policy(&e.value) == Some(false) {
                        PasteImages::Off
                    } else {
                        PasteImages::On
                    }
                }
                "paste-image-preview" | "paste_image_preview" => {
                    if let Some(value) = parse_bool(&e.value) {
                        cfg.paste_image_preview = value;
                    }
                }
                "paste-video-preview" | "paste_video_preview" => {
                    if let Some(value) = parse_bool(&e.value) {
                        cfg.paste_video_preview = value;
                    }
                }
                "video-preview-hover" | "video_preview_hover" => {
                    if let Some(value) = parse_bool(&e.value) {
                        cfg.video_preview_hover = value;
                    }
                }
                "reduce-motion" | "reduce_motion" => {
                    match e.value.trim().to_ascii_lowercase().as_str() {
                        "auto" => cfg.reduce_motion = ReduceMotion::Auto,
                        "on" | "true" | "yes" => cfg.reduce_motion = ReduceMotion::On,
                        "off" | "false" | "no" => cfg.reduce_motion = ReduceMotion::Off,
                        _ => {}
                    }
                }
                "record" => {
                    cfg.record = match e.value.trim().to_ascii_lowercase().as_str() {
                        "on" | "true" | "1" | "enabled" | "yes" => RecordMode::On,
                        _ => RecordMode::Off,
                    }
                }
                "record-dir" | "record_dir" => {
                    let dir = e.value.trim();
                    cfg.record_dir = if dir.is_empty() {
                        None
                    } else {
                        Some(PathBuf::from(dir))
                    };
                }
                "record-raw-input" | "record_raw_input" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.record_raw_input = b;
                    }
                }
                "record-max-bytes" | "record_max_bytes" => {
                    if let Some(n) =
                        parse_byte_size(&e.value).filter(|n| *n as u64 >= MIN_RECORD_BYTES)
                    {
                        cfg.record_max_bytes = Some(n as u64);
                    }
                }
                "record-max-files" | "record_max_files" => {
                    if let Ok(n) = e.value.trim().parse::<usize>()
                        && n > 0
                    {
                        cfg.record_max_files = Some(n);
                    }
                }
                "record-max-directory-bytes" | "record_max_directory_bytes" => {
                    if let Some(n) = parse_byte_size(&e.value)
                        .filter(|n| *n as u64 >= MIN_RECORD_DIRECTORY_BYTES)
                    {
                        cfg.record_max_directory_bytes = Some(n as u64);
                    }
                }
                "linux-titlebar-style" => {
                    cfg.linux_titlebar_style = match e.value.to_ascii_lowercase().as_str() {
                        "native" => LinuxTitlebarStyle::Native,
                        _ => LinuxTitlebarStyle::Tabs,
                    };
                }
                "macos-titlebar-style" => {
                    cfg.macos_titlebar_style = match e.value.to_ascii_lowercase().as_str() {
                        "native" => MacosTitlebarStyle::Native,
                        _ => MacosTitlebarStyle::Tabs,
                    };
                }
                "tab-bar" => {
                    cfg.tab_bar = match e.value.to_ascii_lowercase().as_str() {
                        "off" | "none" | "false" => TabBarMode::Off,
                        "always" => TabBarMode::Always,
                        _ => TabBarMode::Auto,
                    }
                }
                "tab-bar-position" | "tab-position" | "tab_position" => {
                    // Terminator parity (terminatorlib/config.py:144
                    // `tab_position`): top/left/right/bottom/hidden.
                    // `left` / `right` draw a vertical tab bar. `hidden`
                    // aliases `tab-bar = off`, because kettle keeps
                    // visibility and position in separate keys.
                    let lowered = e.value.to_ascii_lowercase();
                    match lowered.as_str() {
                        "bottom" => cfg.tab_bar_pos = TabBarPos::Bottom,
                        "hidden" => cfg.tab_bar = TabBarMode::Off,
                        "left" => cfg.tab_bar_pos = TabBarPos::Left,
                        "right" => cfg.tab_bar_pos = TabBarPos::Right,
                        _ => cfg.tab_bar_pos = TabBarPos::Top,
                    }
                }
                "status-bar" | "statusbar" => {
                    cfg.status_bar = match e.value.to_ascii_lowercase().as_str() {
                        "off" | "false" | "none" => StatusBarMode::Off,
                        "top" => StatusBarMode::Top,
                        "bottom" | "true" | "on" => StatusBarMode::Bottom,
                        _ => StatusBarMode::Off,
                    }
                }
                "borderless" => {
                    // Terminator parity.
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.borderless = b;
                    }
                }
                "always-on-top" | "always_on_top" => {
                    // Terminator parity.
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.always_on_top = b;
                    }
                }
                "grapheme-clustering" | "grapheme_clustering" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.grapheme_clustering = b;
                    }
                }
                "allow-bold" | "allow_bold" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.allow_bold = b;
                    }
                }
                "bidi" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.bidi = b;
                    }
                }
                "bold-is-bright" | "bold_is_bright" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.bold_is_bright = b;
                    }
                }
                "builtin-box-drawing" | "builtin_box_drawing" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.builtin_box_drawing = b;
                    }
                }
                "link-single-click" | "link_single_click" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.link_single_click = b;
                    }
                }
                "link-underline" | "link_underline" => {
                    if let Some(mode) = LinkUnderline::parse(&e.value) {
                        cfg.link_underline = mode;
                    }
                }
                "clear-select-on-copy" | "clear_select_on_copy" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.clear_select_on_copy = b;
                    }
                }
                "disable-mousewheel-zoom" | "disable_mousewheel_zoom" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.disable_mousewheel_zoom = b;
                    }
                }
                "disable-mouse-paste" | "disable_mouse_paste" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.disable_mouse_paste = b;
                    }
                }
                // Retired in 5.1: pastes no longer ask first. Still accepted, so
                // a config that sets it stays free of unknown-key warnings.
                "clipboard-paste-protection" | "clipboard_paste_protection" => {}
                "putty-paste-style" | "putty_paste_style" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.putty_paste_style = b;
                    }
                }
                "smart-copy" | "smart_copy" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.smart_copy = b;
                    }
                }
                "invert-search" | "invert_search" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.invert_search = b;
                    }
                }
                "search-wrap" | "search_wrap" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.search_wrap = b;
                    }
                }
                "vim-menu-nav" | "vim_menu_nav" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.vim_menu_nav = b;
                    }
                }
                "search-case-sensitive"
                | "search_case_sensitive"
                | "case-sensitive"
                | "case_sensitive" => {
                    // Accept the three named modes, plus the Terminator
                    // bool form (true ⇒ Always, false ⇒ Never) since
                    // `case_sensitive = True` is the Terminator config.py
                    // default.
                    let v = e.value.trim().to_ascii_lowercase();
                    cfg.search_case_sensitive = match v.as_str() {
                        "smart" | "auto" => SearchCaseSensitivity::Smart,
                        "always" | "sensitive" => SearchCaseSensitivity::Always,
                        "never" | "insensitive" => SearchCaseSensitivity::Never,
                        _ => match parse_bool(&e.value) {
                            Some(true) => SearchCaseSensitivity::Always,
                            Some(false) => SearchCaseSensitivity::Never,
                            None => cfg.search_case_sensitive, // keep current; unknown value
                        },
                    };
                }
                "term" => {
                    let v = e.value.trim();
                    if !v.is_empty() {
                        cfg.term = v.to_string();
                    }
                }
                "colorterm" => {
                    let v = e.value.trim();
                    if !v.is_empty() {
                        cfg.colorterm = v.to_string();
                    }
                }
                "env" => {
                    if let Some(pair) = parse_env_assignment(&e.value) {
                        cfg.env.push(pair);
                    }
                }
                "login-shell" | "login_shell" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.login_shell = b;
                    }
                }
                "shell-integration" | "shell_integration" => {
                    if e.value.eq_ignore_ascii_case("auto") {
                        cfg.shell_integration = true;
                    } else if let Some(b) = parse_bool(&e.value) {
                        cfg.shell_integration = b;
                    }
                }
                "exit-behavior" => {
                    cfg.exit_action = match e.value.to_ascii_lowercase().as_str() {
                        "close" => ExitAction::Close,
                        "hold" => ExitAction::Hold,
                        _ => ExitAction::CloseOnSuccess,
                    };
                }
                "exit-action" | "exit_action" => {
                    if has_exit_behavior {
                        continue;
                    }
                    cfg.exit_action = match e.value.to_ascii_lowercase().as_str() {
                        "restart" => ExitAction::Restart,
                        "hold" => ExitAction::Hold,
                        _ => ExitAction::Close,
                    };
                }
                "agent-server" | "agent_server" => {
                    cfg.agent_server = match e.value.to_ascii_lowercase().as_str() {
                        "full" => AgentServer::Full,
                        "read-only" | "read_only" | "readonly" => AgentServer::ReadOnly,
                        // Explicit so `--check-config` distinguishes a typo from
                        // the default (the validator above pins the value set).
                        _ => AgentServer::Off,
                    };
                }
                "ask-before-closing" | "ask_before_closing" => {
                    cfg.ask_before_closing = match e.value.to_ascii_lowercase().as_str() {
                        "always" => AskBeforeClosing::Always,
                        "busy" | "running" | "when-running" | "when_running" => {
                            AskBeforeClosing::Busy
                        }
                        "never" => AskBeforeClosing::Never,
                        // Explicit so `--check-config` can tell a real value from
                        // a typo instead of silently mapping
                        // everything to the default.
                        "multiple" | "multiple-terminals" | "multiple_terminals" => {
                            AskBeforeClosing::MultipleTerminals
                        }
                        "busy-or-multiple" | "busy_or_multiple" => AskBeforeClosing::BusyOrMultiple,
                        // A typo gets the default, as an absent key does;
                        // `--check-config` reports it.
                        _ => AskBeforeClosing::Busy,
                    };
                }
                "close-button-on-tab" | "close_button_on_tab" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.close_button_on_tab = b;
                    }
                }
                "new-tab-after-current-tab" | "new_tab_after_current_tab" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.new_tab_after_current_tab = b;
                    }
                }
                "title-at-bottom" | "title_at_bottom" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.title_at_bottom = b;
                    }
                }
                "scroll-tabbar" | "scroll_tabbar" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.scroll_tabbar = b;
                    }
                }
                "tab-min-width" | "tab_min_width" => {
                    if let Ok(v) = e.value.parse::<f32>()
                        && v.is_finite()
                    {
                        cfg.tab_min_width = v.clamp(40.0, 600.0);
                    }
                }
                "quick-terminal-position" => {
                    if let Some(position) = QuickTerminalPosition::parse(&e.value) {
                        cfg.quick_terminal_position = position;
                    }
                }
                "quick-terminal-size" => {
                    if let Ok(size) = e.value.parse::<u8>() {
                        cfg.quick_terminal_size = size.clamp(1, 100);
                    }
                }
                "quick-terminal-hotkey" => {
                    cfg.quick_terminal_hotkey = parse_quick_terminal_hotkey(&e.value);
                }
                "quick-terminal-animation" => {
                    if let Some(value) = parse_bool(&e.value) {
                        cfg.quick_terminal_animation = value;
                    }
                }
                "quick-terminal-autohide" => {
                    if let Some(value) = parse_bool(&e.value) {
                        cfg.quick_terminal_autohide = value;
                    }
                }
                "hide-on-lose-focus" | "hide_on_lose_focus" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.hide_on_lose_focus = b;
                    }
                }
                "sticky" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.sticky = b;
                    }
                }
                "hide-from-taskbar" | "hide_from_taskbar" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.hide_from_taskbar = b;
                    }
                }
                "backspace-binding" | "backspace_binding" => {
                    cfg.backspace_binding = match e.value.to_ascii_lowercase().as_str() {
                        "control-h" | "ctrl-h" | "control_h" => BackspaceBinding::ControlH,
                        "escape-sequence" | "escape_sequence" => BackspaceBinding::EscapeSequence,
                        "automatic" | "auto" => BackspaceBinding::Automatic,
                        _ => BackspaceBinding::AsciiDel,
                    };
                }
                "delete-binding" | "delete_binding" => {
                    cfg.delete_binding = match e.value.to_ascii_lowercase().as_str() {
                        "ascii-del" | "ascii_del" => DeleteBinding::AsciiDel,
                        "control-h" | "ctrl-h" | "control_h" => DeleteBinding::ControlH,
                        "automatic" | "auto" => DeleteBinding::Automatic,
                        _ => DeleteBinding::EscapeSequence,
                    };
                }
                "broadcast-default" | "broadcast_default" => {
                    cfg.broadcast_default = match e.value.to_ascii_lowercase().as_str() {
                        "all" => BroadcastDefault::All,
                        "off" | "none" => BroadcastDefault::Off,
                        _ => BroadcastDefault::Group,
                    };
                }
                "use-custom-url-handler" | "use_custom_url_handler" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.use_custom_url_handler = b;
                    }
                }
                "custom-url-handler" | "custom_url_handler" => {
                    cfg.custom_url_handler = e.value.trim().to_string();
                }
                "use-custom-command" | "use_custom_command" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.use_custom_command = b;
                    }
                }
                // Terminator parity (terminatorlib/config.py `enabled_plugins`).
                // kettle's plugins are Lua (`<config-dir>/init.lua` or
                // `--lua-script`) plus `menu-item` config keys. The Terminator
                // key is accepted without effect so a copied config doesn't
                // trigger `--check-config` warnings.
                "enabled-plugins" | "enabled_plugins" => {}
                "inactive-color-offset" | "inactive_color_offset" => {
                    if let Ok(v) = e.value.parse::<f32>()
                        && v.is_finite()
                    {
                        cfg.inactive_color_offset = v.clamp(0.0, 1.0);
                    }
                }
                "inactive-bg-color-offset" | "inactive_bg_color_offset" => {
                    if let Ok(v) = e.value.parse::<f32>()
                        && v.is_finite()
                    {
                        cfg.inactive_bg_color_offset = v.clamp(0.0, 1.0);
                    }
                }
                "split-to-group" | "split_to_group" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.split_to_group = b;
                    }
                }
                "autoclean-groups" | "autoclean_groups" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.autoclean_groups = b;
                    }
                }
                "always-split-with-profile" | "always_split_with_profile" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.always_split_with_profile = b;
                    }
                }
                "focus" => {
                    cfg.focus = match e.value.to_ascii_lowercase().as_str() {
                        "sloppy" => FocusMode::Sloppy,
                        "system" => FocusMode::System,
                        _ => FocusMode::Click,
                    };
                }
                "handle-size" | "handle_size" => {
                    if let Ok(v) = e.value.parse::<i32>() {
                        cfg.handle_size = v.clamp(-1, 50);
                    }
                }
                "window-state" | "window_state" => {
                    cfg.window_state = match e.value.to_ascii_lowercase().as_str() {
                        "maximise" | "maximize" => WindowState::Maximise,
                        "fullscreen" => WindowState::Fullscreen,
                        "hidden" => WindowState::Hidden,
                        _ => WindowState::Normal,
                    };
                }
                "window-width" | "window_width" => {
                    if let Ok(v) = e.value.parse::<u32>() {
                        cfg.window_width = Some(v.clamp(WINDOW_WIDTH_MIN, WINDOW_WIDTH_MAX));
                    }
                }
                "window-height" | "window_height" => {
                    if let Ok(v) = e.value.parse::<u32>() {
                        cfg.window_height = Some(v.clamp(WINDOW_HEIGHT_MIN, WINDOW_HEIGHT_MAX));
                    }
                }
                "window-position-x" | "window_position_x" => {
                    if let Ok(v) = e.value.parse::<i32>() {
                        cfg.window_position_x = Some(v);
                    }
                }
                "window-position-y" | "window_position_y" => {
                    if let Ok(v) = e.value.parse::<i32>() {
                        cfg.window_position_y = Some(v);
                    }
                }
                "gpu-power-preference" | "gpu_power_preference" => {
                    cfg.gpu_power_preference = match e.value.to_ascii_lowercase().as_str() {
                        "high" | "high-performance" | "discrete" => GpuPowerPreference::High,
                        "low" | "low-power" | "integrated" => GpuPowerPreference::Low,
                        "auto" | "automatic" | "none" => GpuPowerPreference::Auto,
                        _ => GpuPowerPreference::Auto,
                    };
                }
                "renderer" => {
                    cfg.renderer = RendererPreference::parse(&e.value).unwrap_or_default();
                }
                "gpu-backend" | "gpu_backend" => {
                    cfg.gpu_backend = match e.value.to_ascii_lowercase().as_str() {
                        "dx12" | "d3d12" | "directx12" => GpuBackend::Dx12,
                        "vulkan" | "vk" => GpuBackend::Vulkan,
                        "metal" => GpuBackend::Metal,
                        "gl" | "opengl" | "gles" => GpuBackend::Gl,
                        _ => GpuBackend::Auto,
                    };
                }
                "gpu-vendor-id" | "gpu_vendor_id" => {
                    if let Some(v) = parse_hex_or_dec_u32(&e.value) {
                        cfg.gpu_vendor_id = v;
                    }
                }
                "gpu-device-id" | "gpu_device_id" => {
                    if let Some(v) = parse_hex_or_dec_u32(&e.value) {
                        cfg.gpu_device_id = v;
                    }
                }
                "gpu-name" | "gpu_name" => {
                    cfg.gpu_name = e.value.trim().to_string();
                }
                "gpu-force-software" | "gpu_force_software" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.gpu_force_software = b;
                    }
                }
                "full-screen" | "full_screen" if !e.in_keybindings => {
                    // Terminator parity (config.py:159
                    // `full_screen`): Terminator splits "should start
                    // fullscreen" into its own bool while kettle uses
                    // `window-state = fullscreen`. Compat alias: when
                    // `full_screen = true`, override window_state to
                    // Fullscreen. `false` is a no-op (doesn't override
                    // a separately-set window-state).
                    if let Some(true) = parse_bool(&e.value) {
                        cfg.window_state = WindowState::Fullscreen;
                    }
                }
                "geometry-hinting" | "geometry_hinting" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.geometry_hinting = b;
                    }
                }
                "extra-styling" | "extra_styling" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.extra_styling = b;
                    }
                }
                "force-no-bell" | "force_no_bell" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.force_no_bell = b;
                    }
                }
                "log-strip-ansi" | "log_strip_ansi" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.log_strip_ansi = b;
                    }
                }
                "audible-bell" | "audible_bell" => {
                    // Terminator parity (config.py:214
                    // `audible_bell`): kettle ships no audio bell
                    // surface yet (visual + window-attention only),
                    // so this key parses but is otherwise a Bucket E
                    // documented no-op. Accepting it keeps a
                    // Terminator config file copy-clean (no
                    // unknown-key warning at --check-config time).
                    // If a user wants the bell to fire, they should
                    // set `bell = attention` / `bell = visual` or
                    // the `urgent_bell` / `visible_bell`
                    // compat aliases.
                    let _ = parse_bool(&e.value);
                }
                "visible-bell" | "visible_bell" => {
                    // Terminator parity (config.py:215).
                    // Terminator splits bell into two orthogonal
                    // bools while kettle uses a unified enum; track
                    // the Terminator pair separately and compose at
                    // end-of-parse so the result doesn't depend on
                    // kettle's default `bell = Both`.
                    if let Some(b) = parse_bool(&e.value) {
                        terminator_visible_bell = Some(b);
                    }
                }
                "urgent-bell" | "urgent_bell" => {
                    // Terminator parity (config.py:216).
                    if let Some(b) = parse_bool(&e.value) {
                        terminator_urgent_bell = Some(b);
                    }
                }
                "language" => {
                    // An unknown value keeps the default and is reported by
                    // `detect_malformed_values`.
                    if let Some(preference) = LanguagePreference::parse(&e.value) {
                        cfg.language = preference;
                    }
                }
                "theme-mode" | "theme_mode" => {
                    // Terminator parity (`plugins/auto_theme.py`).
                    // `system` / `follow-system` are accepted aliases because
                    // winit's window theme event is now the OS-following path.
                    cfg.theme_mode = match e.value.trim().to_ascii_lowercase().as_str() {
                        "light" => ThemeMode::Light,
                        "dark" => ThemeMode::Dark,
                        "auto" | "system" | "follow-system" | "follow_system" => ThemeMode::Auto,
                        _ => ThemeMode::Explicit,
                    };
                }
                "theme-schedule" | "theme_schedule" => {
                    // `theme-schedule = HH:MM dark, HH:MM light`
                    // (whitespace flexible). The dark + light are role tags;
                    // either can come first. `theme-schedule = sunrise/sunset`
                    // enables the lat/long-driven variant; the lat/long come
                    // from the theme-schedule-lat + theme-schedule-long keys
                    // and are patched in at end-of-parse. Garbage values leave
                    // theme_schedule as None.
                    cfg.theme_schedule = parse_theme_schedule(&e.value);
                }
                "theme-schedule-lat" | "theme_schedule_lat" => {
                    if let Ok(v) = e.value.trim().parse::<f64>()
                        && (-90.0..=90.0).contains(&v)
                    {
                        cfg.theme_schedule_lat = Some(v);
                    }
                }
                "theme-schedule-long"
                | "theme_schedule_long"
                | "theme-schedule-lon"
                | "theme_schedule_lon"
                | "theme-schedule-longitude"
                | "theme_schedule_longitude" => {
                    if let Ok(v) = e.value.trim().parse::<f64>()
                        && (-180.0..=180.0).contains(&v)
                    {
                        cfg.theme_schedule_long = Some(v);
                    }
                }
                "tab-bar-width" | "tab_bar_width" => {
                    if let Ok(v) = e.value.trim().parse::<f32>()
                        && v.is_finite()
                    {
                        cfg.tab_bar_width = v.clamp(40.0, 600.0);
                    }
                }
                "light-theme" | "light_theme" => {
                    if let Some(canonical) = Theme::find_name(&e.value) {
                        cfg.light_theme = canonical.to_string();
                    }
                }
                "dark-theme" | "dark_theme" => {
                    if let Some(canonical) = Theme::find_name(&e.value) {
                        cfg.dark_theme = canonical.to_string();
                    }
                }
                "icon-bell" | "icon_bell" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.icon_bell = b;
                    }
                }
                "show-titlebar" | "show_titlebar" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.show_titlebar = b;
                    }
                }
                "title-hide-sizetext" | "title_hide_sizetext" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.title_hide_sizetext = b;
                    }
                }
                "title-use-system-font" | "title_use_system_font" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.title_use_system_font = b;
                    }
                }
                "title-font" | "title_font" => {
                    let v = e.value.trim();
                    if !v.is_empty() {
                        cfg.title_font = v.to_string();
                    }
                }
                "title-transmit-fg-color" | "title_transmit_fg_color" => {
                    cfg.title_transmit_fg_color = Rgb::parse(&e.value);
                }
                "title-transmit-bg-color" | "title_transmit_bg_color" => {
                    cfg.title_transmit_bg_color = Rgb::parse(&e.value);
                }
                "title-receive-fg-color" | "title_receive_fg_color" => {
                    cfg.title_receive_fg_color = Rgb::parse(&e.value);
                }
                "title-receive-bg-color" | "title_receive_bg_color" => {
                    cfg.title_receive_bg_color = Rgb::parse(&e.value);
                }
                "title-inactive-fg-color" | "title_inactive_fg_color" => {
                    cfg.title_inactive_fg_color = Rgb::parse(&e.value);
                }
                "title-inactive-bg-color" | "title_inactive_bg_color" => {
                    cfg.title_inactive_bg_color = Rgb::parse(&e.value);
                }
                "cursor-color-default" | "cursor_color_default" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.cursor_color_default = b;
                    }
                }
                "use-system-font" | "use_system_font" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.use_system_font = b;
                    }
                }
                "use-theme-colors" | "use_theme_colors" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.use_theme_colors = b;
                    }
                }
                "http-proxy" | "http_proxy" => {
                    cfg.http_proxy = e.value.trim().to_string();
                }
                "background-type" | "background_type" => {
                    cfg.background_type = match e.value.to_ascii_lowercase().as_str() {
                        "image" => BackgroundType::Image,
                        "starfield" => BackgroundType::Starfield,
                        "transparent" => BackgroundType::Transparent,
                        _ => BackgroundType::Solid,
                    };
                }
                "text-renderer" | "text_renderer" => {
                    cfg.text_renderer = match e.value.to_ascii_lowercase().as_str() {
                        "legacy" => TextRenderer::Legacy,
                        _ => TextRenderer::Grid,
                    };
                }
                "background-animation" | "background_animation" => {
                    cfg.background_animation = match e.value.to_ascii_lowercase().as_str() {
                        "when-focused" | "when_focused" | "focused" => {
                            BackgroundAnimation::WhenFocused
                        }
                        "off" | "false" | "no" | "none" | "static" => BackgroundAnimation::Off,
                        // Unknown / always / on / true → the default.
                        _ => BackgroundAnimation::Always,
                    };
                }
                "chrome-background" | "chrome_background" => {
                    cfg.chrome_background = match e.value.to_ascii_lowercase().as_str() {
                        "auto" => ChromeBackground::Auto,
                        "black" => ChromeBackground::Black,
                        "white" => ChromeBackground::White,
                        _ => ChromeBackground::Theme,
                    };
                }
                "background-image" | "background_image" => {
                    cfg.background_image = e.value.trim().to_string();
                }
                // These three are enum-valued strings. The renderer matches them
                // case-sensitively (`match cfg.background_image_mode.as_str()`)
                // while `--check-config` validates them case-insensitively, so
                // `background_image_mode = Tile` would pass the check and then do
                // nothing. Fold case on the way in.
                "background-image-mode" | "background_image_mode" => {
                    let v = e.value.trim();
                    if !v.is_empty() {
                        cfg.background_image_mode = v.to_ascii_lowercase();
                    }
                }
                "background-image-align-horiz" | "background_image_align_horiz" => {
                    let v = e.value.trim();
                    if !v.is_empty() {
                        cfg.background_image_align_horiz = v.to_ascii_lowercase();
                    }
                }
                "background-image-align-vert" | "background_image_align_vert" => {
                    let v = e.value.trim();
                    if !v.is_empty() {
                        cfg.background_image_align_vert = v.to_ascii_lowercase();
                    }
                }
                "background-blur" | "background_blur" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.background_blur = b;
                    }
                }
                "window-blur" | "window_blur" => {
                    if let Some(value) = parse_bool(&e.value) {
                        cfg.window_blur = value;
                    }
                }
                "background-darkness" | "background_darkness" => {
                    if let Ok(v) = e.value.parse::<f32>()
                        && v.is_finite()
                    {
                        cfg.background_darkness = v.clamp(0.0, 1.0);
                    }
                }
                "cell-height" | "cell_height" => {
                    if let Ok(v) = e.value.parse::<f32>()
                        && v.is_finite()
                    {
                        cfg.cell_height = v.clamp(0.5, 3.0);
                    }
                }
                "cell-width" | "cell_width" => {
                    if let Ok(v) = e.value.parse::<f32>()
                        && v.is_finite()
                    {
                        cfg.cell_width = v.clamp(0.5, 3.0);
                    }
                }
                "detachable-tabs" | "detachable_tabs" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.detachable_tabs = b;
                    }
                }
                "putty-paste-style-source-clipboard" | "putty_paste_style_source_clipboard" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.putty_paste_style_source_clipboard = b;
                    }
                }
                "lua-sandbox" | "lua_sandbox" => {
                    cfg.lua_sandbox = match e.value.to_ascii_lowercase().as_str() {
                        "trusted" | "unsafe" => LuaSandbox::Trusted,
                        "restricted" => LuaSandbox::Restricted,
                        _ => LuaSandbox::Safe,
                    };
                }
                "unfocused-split-opacity" => {
                    if let Ok(v) = e.value.parse::<f32>()
                        && v.is_finite()
                    {
                        cfg.unfocused_split_opacity = v.clamp(0.1, 1.0);
                    }
                }
                "bell-flash-intensity" | "bell_flash_intensity" => {
                    if let Ok(v) = e.value.parse::<f32>()
                        && v.is_finite()
                    {
                        cfg.bell_flash_intensity = v.clamp(0.0, 1.0);
                    }
                }
                "scroll-multiplier" | "mouse-scroll-multiplier" => {
                    if let Ok(v) = e.value.parse::<f32>()
                        && v.is_finite()
                    {
                        cfg.scroll_multiplier = v.clamp(0.1, 50.0);
                    }
                }
                "minimum-contrast" => {
                    if let Ok(v) = e.value.parse::<f32>()
                        && v.is_finite()
                    {
                        cfg.minimum_contrast = v.clamp(0.0, 21.0);
                    }
                }
                "window-title-format" | "title-format" => {
                    if !e.value.trim().is_empty() {
                        cfg.window_title_format = e.value.clone();
                    }
                }
                "tab-format" | "tab-title-format" => {
                    if !e.value.trim().is_empty() {
                        cfg.tab_format = e.value.clone();
                    }
                }
                "agent-badge" | "agent_badge" => {
                    // Allow empty (disables the badge); take the value verbatim.
                    cfg.agent_badge = e.value.clone();
                }
                "scrollbar" => {
                    cfg.scrollbar = match e.value.to_ascii_lowercase().as_str() {
                        "never" | "off" | "false" => ScrollbarMode::Never,
                        "always" => ScrollbarMode::Always,
                        _ => ScrollbarMode::Auto,
                    }
                }
                "scrollbar-width" | "scrollbar_width" => {
                    if let Ok(v) = e.value.parse::<f32>()
                        && v.is_finite()
                    {
                        cfg.scrollbar_width = v.clamp(2.0, 40.0);
                    }
                }
                "resize-overlay" | "resize_overlay" => {
                    cfg.resize_overlay = match e.value.to_ascii_lowercase().as_str() {
                        "never" | "off" | "false" => ResizeOverlayMode::Never,
                        "always" | "on" | "true" => ResizeOverlayMode::Always,
                        _ => ResizeOverlayMode::AfterFirst,
                    }
                }
                "split-divider-color" => {
                    if let Some(c) = Rgb::parse(&e.value) {
                        cfg.split_divider_color = Some(c);
                    }
                }
                "focused-split-color" | "split-divider-color-focused" => {
                    if let Some(c) = Rgb::parse(&e.value) {
                        cfg.focused_split_color = Some(c);
                    }
                }
                "accent-color" | "accent_color" => {
                    // `auto` (the default) = Peacock: vary the accent per
                    // working directory and per window. `theme` / `off` / `none`
                    // opt OUT, so every window uses the theme's static signature
                    // accent. A hex pins an explicit color (and skips the live
                    // dedupe).
                    let v = e.value.trim();
                    if v.eq_ignore_ascii_case("auto") {
                        cfg.accent_auto = true;
                        cfg.accent_color = None;
                    } else if v.eq_ignore_ascii_case("theme")
                        || v.eq_ignore_ascii_case("off")
                        || v.eq_ignore_ascii_case("none")
                    {
                        cfg.accent_auto = false;
                        cfg.accent_color = None;
                    } else if let Some(c) = Rgb::parse(v) {
                        cfg.accent_color = Some(c);
                        cfg.accent_auto = false;
                    }
                }
                "cursor-blink-interval" => {
                    if let Ok(v) = e.value.parse::<u64>() {
                        cfg.cursor_blink_interval = v.clamp(50, 5000);
                    }
                }
                "cursor-blink-timeout" => {
                    if let Ok(v) = e.value.parse::<u64>() {
                        cfg.cursor_blink_timeout = v.min(3600);
                    }
                }
                "tab-silence-threshold-ms" | "tab-silence-threshold" => {
                    if let Ok(v) = e.value.parse::<u64>() {
                        cfg.tab_silence_threshold_ms = v.clamp(1_000, 600_000);
                    }
                }
                "command-notify-threshold-ms"
                | "command-notify-threshold"
                | "command_notify_threshold_ms"
                | "command_notify_threshold" => {
                    if let Ok(v) = e.value.parse::<u64>() {
                        // 0 = disable; positive clamps to 1 day.
                        cfg.command_notify_threshold_ms = v.min(86_400_000);
                    }
                }
                "copy-trim-whitespace" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.copy_trim_whitespace = b;
                    }
                }
                // Terminator parity
                // (terminatorlib/config.py `copy_on_selection`):
                // VTE per-profile "auto-copy selection to PRIMARY
                // clipboard". Maps 1:1 onto kettle's existing
                // `copy_on_select`.
                "copy-on-select" | "copy_on_selection" | "copy-on-selection" | "copy_on_select" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.copy_on_select = b;
                    }
                }
                "update-policy" | "update_policy" => {
                    cfg.update_policy = match e.value.trim().to_ascii_lowercase().as_str() {
                        "off" => UpdatePolicy::Off,
                        "auto" => UpdatePolicy::Auto,
                        "notify" => UpdatePolicy::Notify,
                        // Unrecognized value: fall back to the conservative
                        // notify-only behavior rather than silently
                        // auto-installing on a typo. Flagged by
                        // `detect_malformed_values`.
                        _ => UpdatePolicy::Notify,
                    };
                }
                "update-check-interval-hours" | "update_check_interval_hours" => {
                    if let Ok(hours) = e.value.trim().parse::<u32>() {
                        cfg.update_check_interval_hours = hours.max(1);
                    }
                }
                // Backward compatibility for pre-v2.35 boolean configs. The
                // canonical key above wins even when this alias appears later.
                "update-check" | "check-for-updates" => {
                    if !has_update_policy && let Some(b) = parse_bool(&e.value) {
                        cfg.update_policy = if b {
                            UpdatePolicy::Notify
                        } else {
                            UpdatePolicy::Off
                        };
                    }
                }
                "agent-display" | "agent_display" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.agent_display = b;
                    }
                }
                "agent-display-claude-code" | "agent_display_claude_code" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.agent_display_claude_code = b;
                    }
                }
                "media-open-mode" | "media_open_mode" => {
                    match e.value.trim().to_ascii_lowercase().as_str() {
                        "overlay" => cfg.media_open_mode = MediaOpenMode::Overlay,
                        "lane" => cfg.media_open_mode = MediaOpenMode::Lane,
                        _ => {}
                    }
                }
                "preview-lane-side" | "preview_lane_side" => {
                    match e.value.trim().to_ascii_lowercase().as_str() {
                        "bottom" => cfg.preview_lane_side = PreviewLaneSide::Bottom,
                        "right" => cfg.preview_lane_side = PreviewLaneSide::Right,
                        _ => {}
                    }
                }
                "agent-display-codex" | "agent_display_codex" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.agent_display_codex = b;
                    }
                }
                "agent-display-agy" | "agent_display_agy" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.agent_display_agy = b;
                    }
                }
                "add-kettle-to-path" | "add_kettle_to_path" => {
                    match e.value.trim().to_ascii_lowercase().as_str() {
                        "auto" | "on" | "true" | "yes" => {
                            cfg.add_kettle_to_path = AddKettleToPath::Auto;
                        }
                        "off" | "false" | "no" => cfg.add_kettle_to_path = AddKettleToPath::Off,
                        _ => {}
                    }
                }
                "restore-scrollback-lines" | "restore_scrollback_lines" => {
                    if let Ok(lines) = e.value.parse::<usize>() {
                        cfg.restore_scrollback_lines = lines.min(10_000);
                    }
                }
                "restore-scrollback-remote" | "restore_scrollback_remote" => {
                    if let Some(remote) = parse_bool(&e.value) {
                        cfg.restore_scrollback_remote = remote;
                    }
                }
                "restore-session" | "restore_session" => {
                    if let Some(policy) = RestoreSession::parse(&e.value) {
                        cfg.restore_session = policy;
                    }
                }
                "scroll-on-keystroke" | "scroll-on-input" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.scroll_on_keystroke = b;
                    }
                }
                "scroll-on-output" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.scroll_on_output = b;
                    }
                }
                // Terminator parity
                // (terminatorlib/config.py:249 `mouse_autohide`):
                // VTE auto-hides the pointer while typing. kettle's
                // existing `mouse_hide_while_typing` semantics
                // match exactly, so the Terminator key is accepted
                // as an alias.
                "mouse-hide-while-typing" | "mouse-hide" | "mouse_autohide" | "mouse-autohide" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.mouse_hide_while_typing = b;
                    }
                }
                // `word-delimiters` (Alacritty / WezTerm) = the characters that
                // BREAK words. VTE/Terminator's `word_chars` is the INVERSE
                // concept (characters that ARE part of a word), so aliasing it
                // here would invert double-click selection. `word_chars` /
                // `word-chars` are intentionally NOT accepted (they surface as
                // unknown keys) rather than silently doing the opposite of what
                // the user asked.
                "word-delimiters" | "selection-word-chars" | "semantic-escape-chars" => {
                    cfg.word_delimiters = e.value.clone();
                }
                "font-feature" => {
                    for tok in e.value.split(',') {
                        if let Some(f) = FontFeature::parse(tok) {
                            if f.is_ligature() {
                                cfg.font_ligatures = f.value != 0;
                            }
                            cfg.font_features.push(f);
                        }
                    }
                }
                // Terminator parity (terminatorlib/config.py `custom_command` +
                // `use_custom_command`): run a specific command instead of the
                // user's default shell. kettle's `command` / `shell` keys cover
                // this; `use_custom_command = false` is applied at end-of-parse.
                "command" | "shell" | "custom_command" | "custom-command" => {
                    // Empty `command =` is "reset to default" (same
                    // shape as the font-family empty-value handling
                    // above). Without
                    // this, `Some("")` slips through to `shell_argv`
                    // which would spawn an empty program name and
                    // either fail with an unclear error or — worse —
                    // leave the user with no shell at all.
                    cfg.shell = if e.value.trim().is_empty() {
                        None
                    } else {
                        Some(e.value.clone())
                    };
                }
                "ssh-host" => {
                    // Drop entries the launcher must not offer: an empty or
                    // unprintable name, or a target that is empty, starts with
                    // `-` (ssh would read it as an option) or holds whitespace.
                    // `--check-config` flags them too (detect_malformed_values),
                    // so the diagnostic and the runtime list agree.
                    if let Some((name, target)) = e.value.split_once('=') {
                        let (n, t) = (name.trim(), target.trim());
                        if ssh_config::is_valid_ssh_host_name(n)
                            && ssh_config::is_valid_ssh_target(t)
                        {
                            cfg.ssh_hosts.push((n.to_string(), t.to_string()));
                        }
                    }
                }
                "ssh-config-hosts" | "ssh_config_hosts" => {
                    if let Some(b) = parse_bool(&e.value) {
                        cfg.ssh_config_hosts = b;
                    }
                }
                "trigger" => {
                    // Base: `trigger = REGEX` fires Urgency.
                    // Terminator parity (run_cmd_on_match.py):
                    // `trigger = REGEX :: cmd arg1 arg2` extends the
                    // syntax with a `::` separator (two colons —
                    // chosen over `|` because pipe is a regex
                    // metacharacter, and over `:` because IPv6
                    // patterns would split mid-address). The RHS
                    // is whitespace-split into an argv (no shell
                    // expansion at kettle's layer); spawned
                    // fire-and-forget when the pattern matches.
                    let raw = e.value.trim();
                    if !raw.is_empty() {
                        if let Some((pat, cmd)) = parse_trigger_with_command(raw) {
                            cfg.triggers.push(OutputTrigger {
                                pattern: pat,
                                action: TriggerAction::RunCommand(cmd),
                            });
                        } else {
                            cfg.triggers.push(OutputTrigger {
                                pattern: raw.to_string(),
                                action: TriggerAction::Urgency,
                            });
                        }
                    }
                }
                "menu-item" | "menu_item" => {
                    // Terminator parity (custom_commands.py):
                    // `menu-item = LABEL = CMD` appends a right-click
                    // menu entry that writes `CMD\n` to the focused
                    // PTY on click. The config line-parser already
                    // consumed the first `=` to split key/value, so
                    // here we split `e.value` on the FIRST `=` again
                    // to get label vs command. A label with no `=`
                    // is rejected (parser arm logs nothing — the
                    // line just doesn't materialize a row).
                    if let Some((label, cmd)) = e.value.split_once('=') {
                        let label = label.trim();
                        let cmd = cmd.trim();
                        if !label.is_empty() && !cmd.is_empty() {
                            cfg.menu_items.push(MenuItem {
                                label: label.to_string(),
                                command: cmd.to_string(),
                            });
                        }
                    }
                }
                "keybind" => {
                    if let Some(trigger) = keybinds::apply_keybind(&mut cfg.keybinds, &e.value) {
                        cfg.keybinds_declared.insert(trigger);
                    }
                }
                // A line keyed by a bare ACTION name is Terminator's
                // `[keybindings]` grammar: `new_tab = <Control><Shift>t`, the
                // inverse of kettle's `keybind = <trigger>=<action>`. Without a
                // rewrite, the whole section would import as unknown keys.
                // Rewrite it into kettle's form when the key names a real
                // action AND the value parses as a trigger; anything else still
                // falls through to the unknown-key warning rather than being
                // silently eaten. An EMPTY accelerator is Terminator's "this
                // shortcut is disabled" (its own defaults ship several, and its
                // preferences UI writes one when you clear a binding with
                // Backspace), so it unbinds every chord bound to the action.
                other
                    if keybinds::Action::from_name(other).is_some()
                        && e.value.trim().is_empty() =>
                {
                    keybinds::unbind_action(&mut cfg.keybinds, other);
                }
                other
                    if keybinds::Action::from_name(other).is_some()
                        && keybinds::parse_trigger(&e.value).is_some() =>
                {
                    // Terminator's grammar is `action = accelerator` — one
                    // accelerator per action — so an imported line REPLACES
                    // the action's chord rather than adding to it. See
                    // `apply_exclusive_keybind`.
                    if let Some(trigger) = keybinds::apply_exclusive_keybind(
                        &mut cfg.keybinds,
                        &format!("{}={}", e.value, e.raw_key),
                    ) {
                        cfg.keybinds_declared.insert(trigger);
                    }
                }
                // Report the spelling the user actually wrote, not the folded
                // one — otherwise the warning names a line that does not exist
                // in their file.
                _ => unknown.push(e.raw_key.clone()),
            }
        }
        cfg.inert_keys = Self::inert_keys_present(text);
        // Terminator's `scrollback_infinite` overrides the line count in any
        // order: `scrollback_infinite = True` above `scrollback_lines = 100`
        // still means unbounded.
        if scrollback_infinite == Some(true) {
            cfg.scrollback = INFINITE_SCROLLBACK;
        }
        cfg.theme_overrides = ThemeOverrides {
            palette: explicit_palette,
            background: explicit_background,
            foreground: explicit_foreground,
            cursor: explicit_cursor,
            cursor_text: explicit_cursor_text,
            selection_background: explicit_selection_bg,
            selection_foreground: explicit_selection_fg,
        };
        cfg.theme_overrides.apply(&mut cfg.theme);
        // Terminator parity (config.py:215-216):
        // compose `visible_bell` + `urgent_bell` into kettle's
        // unified `BellMode` when EITHER appears in the config
        // AND the canonical `bell =` was NOT explicitly set
        // (canonical kettle key wins on precedence). Default
        // values (None) compose to Off as a base, so
        // `visible_bell = true` alone yields Visual — matching
        // Terminator's two-bool semantics where the unset bool
        // is False.
        if !explicit_canonical_bell
            && (terminator_visible_bell.is_some() || terminator_urgent_bell.is_some())
        {
            let v = if terminator_visible_bell.unwrap_or(false) {
                BellMode::Visual
            } else {
                BellMode::Off
            };
            let u = if terminator_urgent_bell.unwrap_or(false) {
                BellMode::Attention
            } else {
                BellMode::Off
            };
            cfg.bell = v.compose(u);
        }
        // Terminator parity (terminatorlib/config.py `force_no_bell`):
        // `force_no_bell = true` forces the bell Off regardless of the
        // `bell` key, the same as `bell = off` under Terminator's own
        // key name.
        if cfg.force_no_bell {
            cfg.bell = BellMode::Off;
        }
        // Terminator parity (terminatorlib/config.py
        // `use_custom_command`): when false, ignore any
        // `custom_command` / `command` / `shell` value — Terminator
        // semantics let you keep `custom_command` defined in the
        // profile but disabled. Order-independent because applied
        // here at parse-finalize.
        if !cfg.use_custom_command {
            cfg.shell = None;
        }
        // Patch the SunriseSunset variant with the
        // parsed lat/long now that both halves of the config
        // are read. If lat OR long is missing, downgrade the
        // schedule to None (sunrise mode needs both halves).
        if let Some(ThemeSchedule::SunriseSunset { .. }) = cfg.theme_schedule {
            match (cfg.theme_schedule_lat, cfg.theme_schedule_long) {
                (Some(lat), Some(long)) => {
                    cfg.theme_schedule = Some(ThemeSchedule::SunriseSunset { lat, long });
                }
                _ => cfg.theme_schedule = None,
            }
        }
        cfg.resolve_theme_mode(None);
        unknown.sort();
        unknown.dedup();
        (cfg, unknown)
    }
}

/// The production source of this file, excluding test-only items.
#[cfg(test)]
fn production_source() -> String {
    let production = kettle_test_support::production_source(include_str!("lib.rs"));
    assert!(
        !production.contains("fn production_source()"),
        "the production slice retained its own helper"
    );
    assert!(
        !production.contains("#[test]"),
        "the production slice retained a test function"
    );
    assert!(
        !production.contains("#[cfg(test)]"),
        "the production slice retained a test-only item"
    );
    production
}

#[cfg(test)]
mod config_tests {
    use super::*;

    #[test]
    fn decode_config_text_handles_utf16_and_utf8_boms() {
        // PowerShell 5.1's `>` writes UTF-16 LE with a BOM. Build that for a
        // one-line config and confirm it decodes (and then parses) correctly,
        // rather than being rejected as invalid UTF-8 and silently dropped.
        let line = "update-check = false\n";
        let mut le = vec![0xFFu8, 0xFE];
        for u in line.encode_utf16() {
            le.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(decode_config_text(&le), line);
        assert_eq!(
            Config::parse_text(&decode_config_text(&le)).update_policy,
            UpdatePolicy::Off
        );

        // UTF-16 BE (FE FF) also decodes.
        let mut be = vec![0xFEu8, 0xFF];
        for u in line.encode_utf16() {
            be.extend_from_slice(&u.to_be_bytes());
        }
        assert_eq!(decode_config_text(&be), line);

        // Plain UTF-8 is unchanged; a UTF-8 BOM is preserved for parse() to
        // strip (so a Notepad-saved file still works as before).
        assert_eq!(decode_config_text(line.as_bytes()), line);
        let utf8_bom = [&[0xEFu8, 0xBB, 0xBF], line.as_bytes()].concat();
        assert_eq!(decode_config_text(&utf8_bom), format!("\u{feff}{line}"));
        assert_eq!(
            Config::parse_text(&decode_config_text(&utf8_bom)).update_policy,
            UpdatePolicy::Off
        );
    }

    #[test]
    fn update_policy_migrates_legacy_boolean_and_canonical_key_wins() {
        assert_eq!(
            Config::parse_text("update-check = true").update_policy,
            UpdatePolicy::Notify
        );
        assert_eq!(
            Config::parse_text("update-check = false").update_policy,
            UpdatePolicy::Off
        );
        assert_eq!(
            Config::parse_text("update-policy = auto\nupdate-check = false").update_policy,
            UpdatePolicy::Auto
        );
        assert_eq!(
            Config::parse_text("update-check = false\nupdate-policy = notify").update_policy,
            UpdatePolicy::Notify
        );
        assert!(
            Config::detect_malformed_values("update-policy = sometimes")
                .iter()
                .any(|issue| issue.contains("update-policy"))
        );
    }

    #[test]
    fn example_config_in_docs_uncommented_parses_with_zero_diagnostics() {
        // Catches drift in docs/kettle.example.config: uncomment every
        // `# key = value` line and run the result through the same
        // diagnostic pipeline `kettle --check-config` uses, so a typo'd key
        // or a malformed value fails the test.
        //
        // Strategy: take each line, drop a leading `# ` if present, keep
        // anything that looks like a `key = value`, drop everything else
        // (section headers, pure prose). Then parse_collect + detect_
        // malformed_values both come back empty.
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/kettle.example.config");
        let text = std::fs::read_to_string(&path).expect("example config exists");
        let activated: String = text
            .lines()
            .filter_map(|raw| {
                let l = raw.trim_start();
                let stripped = l.strip_prefix("# ").or_else(|| l.strip_prefix("#"))?;
                // After uncommenting, only keep lines that look like real
                // `key = value` rows (drop section headers like `─── Fonts ───`).
                let s = stripped.trim();
                if s.is_empty() {
                    return None;
                }
                // A real config line has lowercase-alnum-dash key, `=`, value.
                let eq = s.find('=')?;
                let key = s[..eq].trim();
                if key.is_empty()
                    || !key
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                {
                    return None;
                }
                Some(s.to_string())
            })
            .collect::<Vec<_>>()
            .join("\n");
        // Sanity: we extracted real keys. If the line filter breaks, the
        // rest of the test would pass vacuously.
        assert!(
            activated.lines().count() >= 20,
            "expected the example to document at least 20 keys; got\n{activated}"
        );
        let (_cfg, unknown) = Config::parse_collect(&activated);
        let malformed = Config::detect_malformed_values(&activated);
        assert!(
            unknown.is_empty(),
            "example config has unknown keys (docs drift): {unknown:?}"
        );
        assert!(
            malformed.is_empty(),
            "example config has malformed values (docs drift): {malformed:?}"
        );
    }

    /// Every config key documented in `docs/CONFIG.md`'s
    /// Keys table must be a key the parser actually
    /// recognizes — otherwise the docs claim a key that does nothing. Feeds a
    /// valid `key = value` for each and asserts the parser reports no unknown
    /// keys. (The example config has its own broader round-trip guard above.)
    #[test]
    fn newly_documented_config_keys_are_recognized() {
        let sample = "\
theme-mode = dark\n\
light-theme = TokyoNight Day\n\
dark-theme = TokyoNight Night\n\
theme-schedule = 19:00 dark,07:00 light\n\
theme-schedule-lat = 33.77\n\
theme-schedule-long = -118.19\n\
allow-bold = false\n\
bold-is-bright = true\n\
clear-select-on-copy = true\n\
invert-search = true\n\
modify-other-keys = auto\n\
macos-option-as-alt = none\n\
backspace-binding = ascii-del\n\
delete-binding = escape-sequence\n\
login-shell = true\n\
term = xterm-256color\n\
colorterm = truecolor\n\
env = EDITOR=nvim\n\
window-width = 120\n\
window-height = 36\n\
window-position-x = -1920\n\
window-position-y = 80\n\
tab-bar-position = left\n\
tab-bar-width = 200\n\
ask-before-closing = multiple-terminals\n\
cell-width = 1.1\n\
cell-height = 1.2\n";
        let (_cfg, unknown) = Config::parse_collect(sample);
        assert!(
            unknown.is_empty(),
            "CONFIG.md documents keys the parser doesn't recognize: {unknown:?}"
        );
        let malformed = Config::detect_malformed_values(sample);
        assert!(
            malformed.is_empty(),
            "the documented sample values must validate clean: {malformed:?}"
        );
    }

    /// User-facing config docs must not regress shipped keys
    /// back into the future-work table, and the main Keys table should not
    /// duplicate a primary row name.
    #[test]
    fn config_reference_table_has_no_stale_or_duplicate_rows() {
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let config_md =
            std::fs::read_to_string(manifest.join("../../docs/CONFIG.md")).expect("docs/CONFIG.md");

        let future = config_md
            .split("#### Genuine future work")
            .nth(1)
            .and_then(|s| s.split("## Editing the config").next())
            .expect("future-work table");
        for shipped in ["ask-before-closing", "cell-width", "cell-height"] {
            assert!(
                !future.contains(shipped),
                "{shipped} is shipped and must not be documented as future work"
            );
        }

        let keys_table = config_md
            .split("## Keys")
            .nth(1)
            .and_then(|s| s.split("### Auto light/dark").next())
            .expect("main Keys table");
        let mut seen = std::collections::BTreeMap::<String, usize>::new();
        for line in keys_table.lines() {
            let Some(rest) = line.strip_prefix("| `") else {
                continue;
            };
            let Some((key, _)) = rest.split_once('`') else {
                continue;
            };
            *seen.entry(key.to_string()).or_insert(0) += 1;
        }
        let duplicates: Vec<_> = seen
            .into_iter()
            .filter_map(|(key, count)| (count > 1).then_some((key, count)))
            .collect();
        assert!(
            duplicates.is_empty(),
            "main CONFIG.md Keys table has duplicate primary rows: {duplicates:?}"
        );

        // Keep the extended-key reference as one Markdown table. Prose
        // inserted between rows silently closes a CommonMark table, leaving
        // every later `| key | ... |` line rendered as plain text.
        let extended = config_md
            .split("### Extended keys")
            .nth(1)
            .and_then(|s| s.split("### Extended key status").next())
            .expect("extended keys section");
        let mut table_started = false;
        let mut table_closed = false;
        for line in extended.lines() {
            if line.starts_with('|') {
                assert!(
                    !table_closed,
                    "CONFIG.md extended-key table resumes after prose: {line}"
                );
                table_started = true;
            } else if table_started {
                table_closed = true;
            }
        }
        assert!(table_started, "CONFIG.md extended-key table is missing");
    }

    #[test]
    fn update_checker_is_documented_for_users() {
        // The automatic checker is a shipped network feature. Pin the explicit
        // command, canonical privacy policy, and migration alias so future
        // documentation edits cannot make those controls undiscoverable.
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let readme = std::fs::read_to_string(manifest.join("../../README.md")).expect("README");
        assert!(
            readme.contains("--check-update"),
            "README must document the --check-update flag"
        );
        assert!(
            readme.contains("update-policy"),
            "README must document the update-policy control"
        );
        let example = std::fs::read_to_string(manifest.join("../../docs/kettle.example.config"))
            .expect("example config");
        assert!(
            example.contains("update-policy"),
            "example config must document the update-policy key"
        );
        assert!(
            example.contains("update-check"),
            "example config must document the legacy update-check key"
        );
    }

    #[test]
    fn user_facing_docs_have_no_internal_cycle_refs() {
        // Internal `cycle <digit>` reference markers must not leak into the
        // user-facing docs below (`kettle --help` has its own guard,
        // `cli_help_text_has_no_internal_cycle_refs`). INSTALL.md uses
        // "cycle" in real prose (e.g. "cycle themes from the command
        // palette"), so the check matches the internal-ref shape
        // `cycle <digit>`, not "contains 'cycle '".
        //
        // TESTING.md and ROADMAP.md are contributor-facing and not listed;
        // `no_internal_cycle_refs_anywhere` still scans them for markers.
        //
        // This guard also flags hardcoded `<N> workspace tests` /
        // `<N> tests across` claims, which go stale as the suite grows.
        // Range-stable phrasings ("230+ tests", "an extensive suite")
        // don't drift.
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let repo_root = manifest.join("../..");
        let mut rels: Vec<String> = [
            "README.md",
            "docs/CONFIG.md",
            "docs/INSTALL.md",
            // The example config is user-facing through
            // `kettle --print-default-config > ~/.config/kettle/config`.
            // Internal reference markers inside it would leak into every
            // user's bootstrap file — same drift-guard reasoning as the
            // markdown docs above.
            "docs/kettle.example.config",
            // The man page is user-facing via `man kettle`. Same
            // reasoning — internal reference markers leak into
            // user-visible documentation.
            "packaging/linux/kettle.1",
            // SECURITY.md is user-facing via GitHub's /security tab and
            // the repo root listing.
            "SECURITY.md",
            // docs/ARCHITECTURE.md, its deep dives and CONTRIBUTING.md are
            // developer-facing, but they are scanned too so a stray
            // internal-reference parenthetical can't drift back into their
            // prose.
            "docs/ARCHITECTURE.md",
            "CONTRIBUTING.md",
        ]
        .map(String::from)
        .to_vec();
        let deep_dives = docs_subdir_md_files(&repo_root, "docs/architecture");
        assert!(
            !deep_dives.is_empty(),
            "no Markdown under docs/architecture"
        );
        rels.extend(deep_dives.into_iter().map(|(_, rel)| rel));
        for rel in &rels {
            let rel = rel.as_str();
            let path = repo_root.join(rel);
            let text = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("missing user-facing doc {}: {e}", path.display()));
            let lower = text.to_ascii_lowercase();
            // Scan for "cycle <space> <digit>" with a byte-window scan. It
            // stays dependency-free, and the docs are small enough that the
            // linear scan is negligible.
            let needle: &[u8] = b"cycle ";
            for (i, w) in lower.as_bytes().windows(needle.len()).enumerate() {
                if w == needle
                    && let Some(&b) = lower.as_bytes().get(i + needle.len())
                    && b.is_ascii_digit()
                {
                    panic!(
                        "internal `cycle N` ref leaked into user-facing doc {}: \
                         offset {} (`{}`)",
                        rel,
                        i,
                        &text[i..(i + 12).min(text.len())]
                    );
                }
            }
            // Hardcoded test-count claims drift over time. Detect
            // `<digit> workspace tests` and `<digit> tests across`
            // — the "230+" / "an extensive suite" phrasings don't
            // trigger because they don't have a digit immediately
            // before the substring.
            for stale in [" workspace tests", " tests across"] {
                let stale_l = stale.to_ascii_lowercase();
                let needle = stale_l.as_bytes();
                for (i, w) in lower.as_bytes().windows(needle.len()).enumerate() {
                    if w == needle && i > 0 && lower.as_bytes()[i - 1].is_ascii_digit() {
                        // Walk back to find the start of the integer.
                        let mut start = i;
                        while start > 0 && lower.as_bytes()[start - 1].is_ascii_digit() {
                            start -= 1;
                        }
                        panic!(
                            "hardcoded test count in user-facing doc {} \
                             (drifts over time — reword as `230+ tests` \
                             or `an extensive suite`): `{}`",
                            rel,
                            &text[start..(i + stale.len()).min(text.len())],
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn no_internal_cycle_refs_anywhere() {
        // Numbered audit bookkeeping markers must not appear in living
        // source. Provenance lives in git history and the changelog files,
        // which are the deliberate exemptions below. The guard walks every
        // workspace Rust file plus the doc/script/packaging text surfaces
        // and fails on the numbered form (the marker word + space or hyphen
        // + digits), the placeholder form (marker word + space or hyphen +
        // a standalone `x`), and the `sub-`-prefixed form.
        //
        // The marker word is assembled at runtime so this test's own
        // source cannot match itself.
        let word_owned: String = ["cy", "cle"].concat();
        let word = word_owned.as_bytes();

        fn line_of(text: &[u8], off: usize) -> usize {
            1 + text[..off].iter().filter(|&&b| b == b'\n').count()
        }

        let scan = |path: &std::path::Path, offenders: &mut Vec<String>| {
            let Ok(raw) = std::fs::read(path) else {
                return;
            };
            let lower: Vec<u8> = raw.iter().map(|b| b.to_ascii_lowercase()).collect();
            for (i, w) in lower.windows(word.len()).enumerate() {
                if w != word {
                    continue;
                }
                // The plural form ("<word>s 331-410") is banned the
                // same as the singular, so skip an optional `s`
                // before looking at the separator.
                let mut after = &lower[i + word.len()..];
                if after.first() == Some(&b's') {
                    after = &after[1..];
                }
                let numbered_or_placeholder = match (after.first(), after.get(1)) {
                    (Some(&s), Some(&c)) if s == b' ' || s == b'-' => {
                        c.is_ascii_digit()
                            || (c == b'x'
                                && !after.get(2).is_some_and(|b| b.is_ascii_alphanumeric()))
                    }
                    _ => false,
                };
                let sub_prefixed = i >= 4 && &lower[i - 4..i] == b"sub-";
                // A contiguous leading dash is command-line option syntax for
                // the PowerShell schedule-count parameter, not a prose audit
                // label. Spaced list labels and numeric suffix forms still
                // match. Do not exempt the independently banned sub-prefix
                // shape.
                let option_identifier = i > 0 && lower[i - 1] == b'-' && !sub_prefixed;
                if (numbered_or_placeholder && !option_identifier) || sub_prefixed {
                    let end = (i + 40).min(raw.len());
                    offenders.push(format!(
                        "{}:{}: {}",
                        path.display(),
                        line_of(&raw, i),
                        String::from_utf8_lossy(&raw[i.saturating_sub(4)..end]).trim()
                    ));
                }
            }
        };

        fn walk(dir: &std::path::Path, visit: &mut dyn FnMut(&std::path::Path)) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                    if name != "target" && name != ".git" {
                        walk(&p, visit);
                    }
                } else {
                    visit(&p);
                }
            }
        }

        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let repo_root = manifest.join("../..");
        let mut offenders: Vec<String> = Vec::new();

        // Binary assets are the only skip class — everything textual
        // is fair game, including extensionless files like the
        // pre-commit hook and templated packaging inputs.
        let is_binary = |p: &std::path::Path| {
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            matches!(
                ext.as_str(),
                "png"
                    | "jpg"
                    | "jpeg"
                    | "gif"
                    | "ico"
                    | "icns"
                    | "bmp"
                    | "ttf"
                    | "otf"
                    | "woff"
                    | "woff2"
                    | "zip"
                    | "gz"
                    | "tar"
                    | "bin"
                    | "exe"
                    | "dll"
            )
        };

        // Every Rust source and manifest in the workspace, including
        // build scripts and integration tests.
        walk(&repo_root.join("crates"), &mut |p| {
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
            if ext == "rs" || ext == "toml" {
                scan(p, &mut offenders);
            }
        });

        // Living text surfaces. The root changelog is deliberately absent.
        for rel in [
            "README.md",
            "CONTRIBUTING.md",
            "SECURITY.md",
            "CODE_OF_CONDUCT.md",
            "AGENTS.md",
            "CLAUDE.md",
            "Justfile",
            "flake.nix",
            "Cargo.toml",
            "deny.toml",
            ".gitignore",
            ".gitattributes",
        ] {
            let p = repo_root.join(rel);
            if p.exists() {
                scan(&p, &mut offenders);
            }
        }
        let changelog_archives = repo_root.join("docs/changelog");
        for dir in ["docs", "scripts", "packaging", ".github", ".githooks"] {
            walk(&repo_root.join(dir), &mut |p| {
                if !is_binary(p) && !p.starts_with(&changelog_archives) {
                    scan(p, &mut offenders);
                }
            });
        }

        assert!(
            offenders.is_empty(),
            "internal audit-marker references must not reappear outside \
             the root CHANGELOG.md or docs/changelog archives; reword the \
             rationale in timeless prose (see CONTRIBUTING.md):\n{}",
            offenders.join("\n")
        );
    }

    // ────────────────────────────────────────────────────────────
    // Consolidated drift guards for user-facing markdown. The image
    // and link guards share one byte-walking scanner.
    //
    // `walk_md_refs` does the byte walking and calls `visit` for
    // every well-formed `[…](path)` reference (image-prefixed `!`
    // marked via `kind`). Each test filters and asserts on its own
    // kind so the failure messages stay specific to the guard
    // that was tripped.
    //
    // Backtick-awareness: we flip an `in_code` flag on every `` ` ``
    // and skip the link-parsing branch while inside (a real markdown
    // renderer treats `\`[label](path)\`` as inline code, not a
    // link — CHANGELOG.md has these as textual examples).
    // ────────────────────────────────────────────────────────────

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum MdRefKind {
        /// `![alt](path)` — image embed.
        Image,
        /// `[label](path)` — text link.
        Link,
    }

    /// Walk a markdown document and call `visit` for every well-formed
    /// `[…](path)` reference (or `![…](path)` image embed). The optional
    /// title is stripped; any `#anchor` fragment stays attached for the
    /// caller to peel off.
    fn walk_md_refs(text: &str, mut visit: impl FnMut(MdRefKind, &str)) {
        let bytes = text.as_bytes();
        let mut i = 0usize;
        let mut in_code = false;
        while i + 2 < bytes.len() {
            if bytes[i] == b'`' {
                in_code = !in_code;
                i += 1;
                continue;
            }
            if in_code {
                i += 1;
                continue;
            }
            if bytes[i] != b'[' {
                i += 1;
                continue;
            }
            // Image vs. text-link: `![` vs. `[`.
            let kind = if i > 0 && bytes[i - 1] == b'!' {
                MdRefKind::Image
            } else {
                MdRefKind::Link
            };
            let alt_close = match text[i + 1..].find(']') {
                Some(j) => i + 1 + j,
                None => break,
            };
            if alt_close + 1 >= bytes.len() || bytes[alt_close + 1] != b'(' {
                i = alt_close + 1;
                continue;
            }
            let path_start = alt_close + 2;
            let path_end = match text[path_start..].find(')') {
                Some(j) => path_start + j,
                None => break,
            };
            let raw = &text[path_start..path_end];
            // Strip the optional ` "title"` after the path.
            let path = raw.split_whitespace().next().unwrap_or(raw);
            visit(kind, path);
            i = path_end + 1;
        }
    }

    /// The `.md` files directly inside `rel_dir` (relative to the repo
    /// root), sorted, as `(absolute path, repo-relative path)`.
    fn docs_subdir_md_files(
        repo_root: &std::path::Path,
        rel_dir: &str,
    ) -> Vec<(std::path::PathBuf, String)> {
        let dir = repo_root.join(rel_dir);
        if !dir.is_dir() {
            return Vec::new();
        }
        let mut entries: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("read {rel_dir}/: {e}"))
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("md"))
            .collect();
        entries.sort();
        entries
            .into_iter()
            .map(|path| {
                let rel = format!("{rel_dir}/{}", path.file_name().unwrap().to_string_lossy());
                (path, rel)
            })
            .collect()
    }

    /// Return every `.md` file under the repo that should pass the
    /// drift guards: README + every `docs/*.md` + the deep dives under
    /// `docs/architecture/`, `docs/testing/` and `docs/performance/` +
    /// top-level `CHANGELOG.md` and `CONTRIBUTING.md`. Used by both guards
    /// so they stay in scope-sync.
    fn user_facing_md_files(repo_root: &std::path::Path) -> Vec<(std::path::PathBuf, String)> {
        let mut out: Vec<(std::path::PathBuf, String)> = Vec::new();
        out.push((repo_root.join("README.md"), "README.md".to_string()));
        for dir in [
            "docs",
            "docs/architecture",
            "docs/testing",
            "docs/performance",
        ] {
            out.extend(docs_subdir_md_files(repo_root, dir));
        }
        for top in ["CHANGELOG.md", "CONTRIBUTING.md"] {
            let p = repo_root.join(top);
            if p.exists() {
                out.push((p, top.to_string()));
            }
        }
        out
    }

    #[test]
    fn user_facing_doc_images_exist() {
        // See `walk_md_refs` for the rationale.
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let repo_root = manifest.join("../..");
        let mut readme_image_count = 0usize;
        for (file_abs, file_rel) in user_facing_md_files(&repo_root) {
            let text = std::fs::read_to_string(&file_abs)
                .unwrap_or_else(|e| panic!("missing {file_rel}: {e}"));
            let parent = file_abs.parent().expect("doc has a parent dir");
            walk_md_refs(&text, |kind, path| {
                if kind != MdRefKind::Image
                    || path.starts_with("http://")
                    || path.starts_with("https://")
                {
                    return;
                }
                let abs = parent.join(path);
                assert!(
                    abs.exists(),
                    "{file_rel} references image `{path}` but `{}` does \
                     not exist",
                    abs.display()
                );
                if file_rel == "README.md" {
                    readme_image_count += 1;
                }
            });
        }
        // Contract: README has at least one image embed.
        assert!(
            readme_image_count >= 1,
            "expected ≥ 1 image embed in README; found {readme_image_count} \
             — walker likely regressed"
        );
    }

    #[test]
    fn user_facing_doc_md_cross_links_resolve() {
        // See `walk_md_refs`.
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let repo_root = manifest.join("../..");
        let mut readme_link_count = 0usize;
        for (file_abs, file_rel) in user_facing_md_files(&repo_root) {
            let text = std::fs::read_to_string(&file_abs)
                .unwrap_or_else(|e| panic!("missing {file_rel}: {e}"));
            let parent = file_abs.parent().expect("doc has a parent dir");
            walk_md_refs(&text, |kind, path| {
                if kind != MdRefKind::Link {
                    return;
                }
                let no_frag = path.split('#').next().unwrap_or(path);
                if no_frag.is_empty()
                    || no_frag.starts_with("http://")
                    || no_frag.starts_with("https://")
                    || no_frag.starts_with('#')
                    || !no_frag.ends_with(".md")
                {
                    return;
                }
                let abs = parent.join(no_frag);
                assert!(
                    abs.exists(),
                    "{file_rel} links to `{path}` but `{}` does not exist",
                    abs.display()
                );
                if file_rel == "README.md" {
                    readme_link_count += 1;
                }
            });
        }
        // Contract: README has ≥ 3 .md cross-links.
        assert!(
            readme_link_count >= 3,
            "expected ≥ 3 .md cross-links in README; found {readme_link_count} \
             — walker likely regressed"
        );
    }

    #[test]
    fn workspace_metadata_policy() {
        // The workspace pins one source of truth for every `[package]` field
        // shared across crates. Every crate inherits those fields, except
        // that libraries override `description` and the binary inherits it.
        // This guard keeps a "tidying" pass from inverting either rule.
        //
        // Without this, a contributor could write `version =
        // "1.0.0"` directly in one crate and the others would
        // drift to `1.0.2` on the next bump — `cargo metadata`
        // would still build but `cargo publish` of that crate
        // would publish a stale version. Same shape for the
        // other workspace.package fields.
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let repo_root = manifest.join("../..");

        // 1) workspace Cargo.toml has all the workspace.package fields
        //    we expect to share.
        let root = std::fs::read_to_string(repo_root.join("Cargo.toml"))
            .expect("workspace Cargo.toml must exist");
        for field in [
            "version = ",
            "edition = ",
            "rust-version = ",
            "license = ",
            "repository = ",
            "authors = ",
            "description = ",
        ] {
            assert!(
                root.contains(field),
                "workspace.package is missing the `{field}` line — \
                 this contract requires every shared metadata \
                 field to live in workspace.package"
            );
        }

        // 2) every crate inherits each field via `.workspace = true`.
        // Description is the exception (library override, verified below).
        let crates = [
            ("kettle-config", true),
            ("kettle-core", true),
            ("kettle-vt", true),
            ("kettle-render", true),
            ("kettle-ui", true),
            ("kettle", false), // binary: inherits description too
        ];
        for (name, is_library) in crates {
            let path = repo_root.join("crates").join(name).join("Cargo.toml");
            let text = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("missing {}: {e}", path.display()));
            for inherit in [
                "version.workspace = true",
                "edition.workspace = true",
                "rust-version.workspace = true",
                "license.workspace = true",
                "repository.workspace = true",
                "authors.workspace = true",
            ] {
                assert!(
                    text.contains(inherit),
                    "{name}: missing `{inherit}` — this contract \
                     requires every crate to inherit this field from \
                     workspace.package"
                );
            }
            if is_library {
                // Library: override description with its own.
                assert!(
                    text.contains("\ndescription = \"kettle: "),
                    "{name}: library must override description with \
                     `description = \"kettle: …\"`"
                );
                assert!(
                    !text.contains("description.workspace = true"),
                    "{name}: library must NOT inherit description \
                     (would otherwise emit the binary's blurb)"
                );
            } else {
                // Binary: inherits description.
                assert!(
                    text.contains("description.workspace = true"),
                    "kettle (binary): keeps `description.workspace = true` \
                     so the workspace blurb stays the single source of \
                     truth for the binary's blurb"
                );
            }
        }
    }

    #[test]
    fn restore_session_macos_defaults_decision() {
        for (app, global, expected) in [
            (None, None, true),
            (Some(true), None, true),
            (Some(false), None, false),
            (None, Some(true), true),
            (None, Some(false), false),
            (Some(true), Some(false), true),
            (Some(false), Some(true), false),
            (Some(true), Some(true), true),
            (Some(false), Some(false), false),
        ] {
            assert_eq!(
                RestoreSession::Auto.resolve(true, app, global),
                expected,
                "{app:?} {global:?}"
            );
            assert!(RestoreSession::Always.resolve(true, app, global));
            assert!(!RestoreSession::Never.resolve(true, app, global));
        }
    }

    #[test]
    fn restore_session_auto_is_false_off_macos() {
        for app in [None, Some(false), Some(true)] {
            for global in [None, Some(false), Some(true)] {
                assert!(!RestoreSession::Auto.resolve(false, app, global));
                assert!(RestoreSession::Always.resolve(false, app, global));
                assert!(!RestoreSession::Never.resolve(false, app, global));
            }
        }
    }

    #[test]
    fn restore_session_parses_auto_and_legacy_booleans() {
        assert_eq!(format!("{:?}", Config::default().restore_session), "Auto");
        for key in ["restore-session", "restore_session"] {
            for (value, expected) in [
                ("auto", "Auto"),
                ("AUTO", "Auto"),
                ("true", "Always"),
                ("yes", "Always"),
                ("on", "Always"),
                ("1", "Always"),
                ("enabled", "Always"),
                ("enable", "Always"),
                ("y", "Always"),
                ("false", "Never"),
                ("no", "Never"),
                ("off", "Never"),
                ("0", "Never"),
                ("disabled", "Never"),
                ("disable", "Never"),
                ("n", "Never"),
            ] {
                let text = format!("{key} = {value}\n");
                assert!(Config::detect_malformed_values(&text).is_empty(), "{text}");
                assert_eq!(
                    format!("{:?}", Config::parse_text(&text).restore_session),
                    expected,
                    "{text}"
                );
            }
        }
        assert!(!Config::detect_malformed_values("restore-session = maybe").is_empty());
    }

    /// Ghostty parity: `resize-overlay` defaults to `after-first`,
    /// parses all three modes (+ bool courtesy spellings), and flags typos
    /// via `--check-config`.
    #[test]
    fn resize_overlay_parses_and_flags_typos() {
        assert_eq!(
            Config::default().resize_overlay,
            ResizeOverlayMode::AfterFirst
        );
        assert_eq!(
            Config::parse_text("resize-overlay = never\n").resize_overlay,
            ResizeOverlayMode::Never
        );
        assert_eq!(
            Config::parse_text("resize_overlay = always\n").resize_overlay,
            ResizeOverlayMode::Always
        );
        assert_eq!(
            Config::parse_text("resize-overlay = after-first\n").resize_overlay,
            ResizeOverlayMode::AfterFirst
        );
        let bad = Config::detect_malformed_values("resize-overlay = sometimes\n");
        assert!(
            bad.iter().any(|m| m.contains("resize-overlay")),
            "typo'd resize-overlay value must be flagged: {bad:?}"
        );
        assert!(Config::detect_malformed_values("resize-overlay = after-first\n").is_empty());
    }

    /// Vim-style menu navigation is ON by default, with
    /// `vim-menu-nav = false` as the documented opt-out. Pin the
    /// default + both key spellings + BOOL_KEYS coverage.
    #[test]
    fn vim_menu_nav_defaults_on_and_parses() {
        assert!(
            Config::default().vim_menu_nav,
            "vim-menu-nav must default ON"
        );
        assert!(!Config::parse_text("vim-menu-nav = false\n").vim_menu_nav);
        assert!(!Config::parse_text("vim_menu_nav = false\n").vim_menu_nav);
        assert!(Config::parse_text("vim-menu-nav = true\n").vim_menu_nav);
        // In BOOL_KEYS (both spellings) so `--check-config` validates it.
        assert!(Config::BOOL_KEYS.contains(&"vim-menu-nav"));
        assert!(Config::BOOL_KEYS.contains(&"vim_menu_nav"));
    }

    #[test]
    fn default_is_tokyonight_night() {
        // The shipped default is TokyoNight Night.
        // Assert via the bundled theme's fingerprint so it tracks the theme file
        // without transcribing the palette.
        let c = Config::default();
        assert_eq!(c.theme_name, "TokyoNight Night");
        assert_eq!(
            format!("{:?}", c.theme),
            format!("{:?}", Theme::by_name("TokyoNight Night")),
            "default theme must resolve to the bundled TokyoNight Night palette"
        );
        assert_eq!(c.font_family, font::FAMILY);
    }

    #[test]
    fn default_path_falls_through_empty_env_vars() {
        // An empty `XDG_CONFIG_HOME=""` (stripped CI container,
        // misconfigured unset/export) counts as unset and the probe
        // continues. Otherwise the final path would be the *relative*
        // `"kettle/config"`, which could pick up a stray `kettle/config`
        // file in whatever directory the user launched kettle from.
        use std::ffi::OsString;
        use std::path::PathBuf;

        fn from<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
            move |k| {
                pairs
                    .iter()
                    .find(|(name, _)| *name == k)
                    .map(|(_, v)| OsString::from(*v))
            }
        }

        // XDG_CONFIG_HOME set normally → wins, joins `kettle/config`.
        // The root has to be absolute *on the platform running the test*:
        // `Path::is_absolute` is false for "/x" on Windows, which needs a
        // drive or UNC prefix, and the probe now filters relative roots.
        // Build the expected value via PathBuf::join so the assertion
        // uses the platform separator too.
        #[cfg(windows)]
        let absolute_root = r"C:\x";
        #[cfg(not(windows))]
        let absolute_root = "/x";
        assert_eq!(
            Config::default_path_from(from(&[("XDG_CONFIG_HOME", absolute_root)])),
            Some(PathBuf::from(absolute_root).join("kettle").join("config")),
        );
        // The non-XDG fallback is per-OS. On Unix, XDG empty + HOME set →
        // `$HOME/.config/kettle/config`.
        #[cfg(not(windows))]
        assert_eq!(
            Config::default_path_from(from(&[("XDG_CONFIG_HOME", ""), ("HOME", "/h")])),
            Some(
                PathBuf::from("/h")
                    .join(".config")
                    .join("kettle")
                    .join("config"),
            ),
        );
        #[cfg(not(windows))]
        {
            assert_eq!(
                Config::default_path_from(from(
                    &[("XDG_CONFIG_HOME", "relative"), ("HOME", "/h"),]
                )),
                Some(
                    PathBuf::from("/h")
                        .join(".config")
                        .join("kettle")
                        .join("config"),
                ),
            );
            assert_eq!(
                Config::default_path_from(from(&[("HOME", "relative")])),
                None
            );
        }
        // On Windows, a stray HOME (such as one set by git-bash or WSL) is
        // IGNORED because it would split-brain the GUI vs a shell launch;
        // APPDATA is the canonical per-user dir.
        #[cfg(windows)]
        {
            // HOME set but no APPDATA → None (HOME must NOT be used on Windows).
            assert_eq!(
                Config::default_path_from(from(&[("XDG_CONFIG_HOME", ""), ("HOME", "/h")])),
                None,
                "Windows must not fall back to HOME/.config (config split-brain)"
            );
            // HOME set AND APPDATA set → APPDATA wins, HOME ignored.
            assert_eq!(
                Config::default_path_from(from(&[
                    ("HOME", r"C:\Users\me"),
                    ("APPDATA", r"C:\Users\me\AppData\Roaming"),
                ])),
                Some(
                    PathBuf::from(r"C:\Users\me\AppData\Roaming")
                        .join("kettle")
                        .join("config"),
                ),
            );
        }
        // XDG empty + APPDATA set → APPDATA-based path ON WINDOWS (Unix has no
        // APPDATA fallback, so it yields None there). PathBuf::join uses the
        // platform separator so the expected value matches on each runner.
        #[cfg(windows)]
        assert_eq!(
            Config::default_path_from(from(&[
                ("XDG_CONFIG_HOME", ""),
                ("HOME", ""),
                ("APPDATA", r"C:\u\AppData\Roaming"),
            ])),
            Some(
                PathBuf::from(r"C:\u\AppData\Roaming")
                    .join("kettle")
                    .join("config"),
            ),
        );
        // XDG set → wins on EVERY OS (the explicit cross-platform override),
        // even with a Windows-style APPDATA also present. Reuse
        // `absolute_root` so the override is absolute on this platform;
        // a POSIX "/x" is relative on Windows, so the probe would reject
        // it and APPDATA would win, which is not what this case checks.
        assert_eq!(
            Config::default_path_from(from(&[
                ("XDG_CONFIG_HOME", absolute_root),
                ("HOME", "/h"),
                ("APPDATA", r"C:\u\AppData\Roaming"),
            ])),
            Some(PathBuf::from(absolute_root).join("kettle").join("config")),
        );
        // All set-but-empty → None, never a relative `"kettle/config"`.
        assert_eq!(
            Config::default_path_from(from(&[
                ("XDG_CONFIG_HOME", ""),
                ("HOME", ""),
                ("APPDATA", ""),
            ])),
            None,
        );
        // Nothing set at all → None (same outcome).
        assert_eq!(Config::default_path_from(from(&[])), None);
    }

    #[test]
    fn theme_name_matches_the_actually_loaded_palette() {
        for (input, canonical) in [
            ("tokyonight night", "TokyoNight Night"),
            ("dracula", "Dracula"),
        ] {
            let cfg = Config::parse_text(&format!("theme = {input}\n"));
            let theme = Theme::by_name(canonical);
            assert_eq!(cfg.theme_name, canonical);
            assert_eq!(cfg.theme.background, theme.background);
            assert_eq!(cfg.theme.palette, theme.palette);
        }
    }

    #[test]
    fn unknown_theme_keeps_the_earlier_fixed_theme() {
        let text = "theme = dracula\ntheme = Nope\n";
        let (cfg, _) = Config::parse_collect(text);
        assert_eq!(Config::detect_malformed_values(text), ["theme = \"Nope\""]);
        assert_eq!(cfg.theme_name, "Dracula");
        assert_eq!(cfg.theme.palette, Theme::by_name("Dracula").palette);
    }

    #[test]
    fn unknown_theme_keeps_the_dark_appearance_theme() {
        for text in [
            "dark-theme = dracula\ntheme = Nope",
            "theme = Nope\ndark-theme = dracula",
        ] {
            let mut cfg = Config::parse_text(text);
            assert_eq!(Config::detect_malformed_values(text), ["theme = \"Nope\""]);
            cfg.resolve_theme_mode(Some(true));
            assert_eq!(cfg.theme_name, "Dracula", "{text}");
            assert_eq!(
                cfg.theme.palette,
                Theme::by_name("Dracula").palette,
                "{text}"
            );
        }
    }

    #[test]
    fn unknown_theme_keeps_the_light_appearance_theme() {
        for text in [
            "light-theme = dracula\ntheme = Nope",
            "theme = Nope\nlight-theme = dracula",
        ] {
            let mut cfg = Config::parse_text(text);
            assert_eq!(Config::detect_malformed_values(text), ["theme = \"Nope\""]);
            cfg.resolve_theme_mode(Some(false));
            assert_eq!(cfg.theme_name, "Dracula", "{text}");
            assert_eq!(
                cfg.theme.palette,
                Theme::by_name("Dracula").palette,
                "{text}"
            );
        }
    }

    #[test]
    fn unknown_theme_alone_keeps_the_shipped_default() {
        let text = "theme = Nope\n";
        let cfg = Config::parse_text(text);
        assert_eq!(Config::detect_malformed_values(text), ["theme = \"Nope\""]);
        assert_eq!(cfg.theme_name, "TokyoNight Night");
        assert_eq!(
            cfg.theme.palette,
            Theme::by_name("TokyoNight Night").palette
        );
    }

    #[test]
    fn unknown_theme_for_an_appearance_keeps_the_earlier_choice() {
        for (key, os_dark) in [("dark-theme", true), ("light-theme", false)] {
            let text = format!("{key} = dracula\n{key} = Nope\n");
            let mut cfg = Config::parse_text(&text);
            assert_eq!(
                Config::detect_malformed_values(&text),
                [format!("{key} = \"Nope\"")]
            );
            cfg.resolve_theme_mode(Some(os_dark));
            assert_eq!(cfg.theme_name, "Dracula", "{text}");
            assert_eq!(
                cfg.theme.palette,
                Theme::by_name("Dracula").palette,
                "{text}"
            );
        }
    }

    #[test]
    fn empty_value_resets_string_keys_to_their_default() {
        // Contract: parse.rs's docstring promises "empty value resets the
        // key". An empty value skips the assignment, so `font-family =`
        // cannot blank the font name and drift the renderer's measure_cell
        // onto whatever cosmic-text falls back to. `theme` skips the same
        // way. The Option-valued per-style families (`font-family-bold` /
        // `-italic` / `-bold-italic`) reset to None instead, so the main
        // font-family is the fallback.
        let dflt = Config::default();

        // Empty font-family: keep default.
        let c = Config::parse_text("font-family =\n");
        assert_eq!(
            c.font_family, dflt.font_family,
            "empty font-family should keep default; got {:?}",
            c.font_family
        );

        // Per-style overrides: setting then clearing.
        let c = Config::parse_text(
            "font-family-bold = SomeBold\n\
             font-family-bold =\n\
             font-family-italic = SomeItalic\n",
        );
        assert!(
            c.font_family_bold.is_none(),
            "second empty assignment should clear bold-family override"
        );
        assert_eq!(c.font_family_italic.as_deref(), Some("SomeItalic"));

        // Empty theme: keep default theme.
        let c = Config::parse_text("theme =\n");
        assert_eq!(c.theme_name, dflt.theme_name);

        // Set-then-empty for theme: keep the set value (per-key,
        // last *non-empty* wins).
        let c = Config::parse_text("theme = Dracula\ntheme =\n");
        assert_eq!(
            c.theme_name, "Dracula",
            "empty theme reverts to default by leaving the previous override in place"
        );
        // Empty means "skip", not "reset to the compile-time default", so the
        // earlier `theme = Dracula` survives. The docstring allows either
        // reading; skipping is cheaper and harder to misuse. To reset, remove
        // the line.

        // An empty `command =` clears the override to None so the engine
        // falls back to the user's $SHELL. Some("") would reach shell_argv
        // as an unspawnable empty argv.
        let c = Config::parse_text("command = /usr/bin/fish\ncommand =\n");
        assert!(
            c.shell.is_none(),
            "empty command should clear override; got {:?}",
            c.shell
        );

        // An ssh-host with an empty name or empty target is silently
        // dropped, matching detect_malformed_values, which flags it for
        // --check-config.
        let c = Config::parse_text(
            "ssh-host = good=me@host\n\
             ssh-host = =onlytarget\n\
             ssh-host = onlyname=\n\
             ssh-host = bothbad=\n",
        );
        assert_eq!(
            c.ssh_hosts.len(),
            1,
            "only the well-formed ssh-host entry should survive; got {:?}",
            c.ssh_hosts
        );
        assert_eq!(c.ssh_hosts[0].0, "good");
    }

    /// A target that starts with `-` would reach ssh as an option, and one
    /// with whitespace or a bidi override cannot be a hostname. The parser
    /// drops them and `--check-config` flags the same lines; a name with an
    /// interior space is a label and keeps working.
    #[test]
    fn ssh_host_drops_option_like_and_unprintable_entries_and_flags_them() {
        let text = "ssh-host = bad=-oProxyCommand=x\n\
                    ssh-host = sp=me@h -p 22\n\
                    ssh-host = ctl=me@\u{202E}x\n\
                    ssh-host = bidi\u{2066}name=me@box\n\
                    ssh-host = my box=me@box\n";
        let c = Config::parse_text(text);
        assert_eq!(
            c.ssh_hosts,
            [("my box".to_string(), "me@box".to_string())],
            "only the valid entry may reach the launcher"
        );
        let bad = Config::detect_malformed_values(text);
        assert_eq!(bad.len(), 4, "{bad:?}");
        for name in ["bad=", "sp=", "ctl=", "bidi"] {
            assert!(
                bad.iter().any(|line| line.contains(name)),
                "{name} must be flagged: {bad:?}"
            );
        }
    }

    #[test]
    fn ssh_config_hosts_defaults_on_and_parses() {
        assert!(Config::default().ssh_config_hosts, "the import defaults on");
        assert!(!Config::parse_text("ssh-config-hosts = false\n").ssh_config_hosts);
        assert!(!Config::parse_text("ssh_config_hosts = off\n").ssh_config_hosts);
        assert!(Config::parse_text("ssh-config-hosts = true\n").ssh_config_hosts);
        assert!(Config::BOOL_KEYS.contains(&"ssh-config-hosts"));
        let bad = Config::detect_malformed_values("ssh-config-hosts = maybe\n");
        assert_eq!(bad, ["ssh-config-hosts = \"maybe\""]);
        assert!(Config::detect_malformed_values("ssh-config-hosts = no\n").is_empty());
        let (_, unknown) = Config::parse_collect("ssh-config-hosts = false\n");
        assert!(unknown.is_empty(), "{unknown:?}");
    }

    #[test]
    fn ghostty_syntax_overrides_and_repeats() {
        let c = Config::parse_text(
            "# comment\nfont-size = 16\nbackground = #102030\n\
             palette = 1=#abcdef\nscrollback = infinite\n\
             ssh-host = box=me@example.com\nssh-host = gpu=root@10.0.0.2\n\
             keybind = ctrl+shift+f=start_search\n",
        );
        assert_eq!(c.font_size, 16.0);
        assert_eq!(c.theme.background, Rgb::new(0x10, 0x20, 0x30));
        assert_eq!(c.theme.palette[1], Rgb::new(0xab, 0xcd, 0xef));
        assert_eq!(c.scrollback, INFINITE_SCROLLBACK);
        assert_eq!(c.ssh_hosts.len(), 2);
        assert_eq!(c.ssh_hosts[0], ("box".into(), "me@example.com".into()));
    }

    #[test]
    fn bundled_theme_set_is_large_and_named() {
        let list = Theme::list();
        assert!(list.len() > 400, "expected the full Ghostty set");
        assert!(list.contains(&"TokyoNight Night"));
    }

    #[test]
    fn quoted_text_binding_preserves_trailing_spaces() {
        let cfg = Config::parse_text("keybind = \"ctrl+alt+h=text:git \"\n");
        let trigger = keybinds::parse_trigger("ctrl+alt+h").unwrap();
        assert_eq!(
            cfg.keybinds.get(&trigger),
            Some(&Action::SendText("git ".into()))
        );
        assert_eq!(
            Action::from_name("  TEXT:git  "),
            Some(Action::SendText("git  ".into()))
        );
        let mut bindings = keybinds::Bindings::new();
        keybinds::apply_exclusive_keybind(&mut bindings, "ctrl+alt+h=text:git ");
        assert_eq!(
            bindings.get(&trigger),
            Some(&Action::SendText("git ".into()))
        );
    }

    #[test]
    fn quoted_text_binding_limit_counts_trailing_spaces() {
        let trigger = keybinds::parse_trigger("ctrl+alt+h").unwrap();
        for (len, valid) in [
            (keybinds::MAX_SEND_TEXT_BYTES, true),
            (keybinds::MAX_SEND_TEXT_BYTES + 1, false),
        ] {
            let payload = format!("{} ", "x".repeat(len - 1));
            let text = format!("keybind = \"ctrl+alt+h=text:{payload}\"\n");
            assert_eq!(
                Config::parse_text(&text).keybinds.get(&trigger),
                if valid {
                    Some(Action::SendText(payload))
                } else {
                    None
                }
                .as_ref()
            );
            assert_eq!(Config::detect_malformed_values(&text).is_empty(), valid);
        }
    }

    #[test]
    fn terminator_default_keybinds() {
        let b = keybinds::defaults();
        let t = |m: Mods, k: Key| b.get(&Trigger::new(m, k)).cloned();
        // Terminator parity: Ctrl+Shift+O = split horizontally (top/bottom
        // = SplitDown); Ctrl+Shift+E = split vertically (left/right
        // = SplitRight).
        assert_eq!(
            t(Mods::CTRL | Mods::SHIFT, Key::Char('o')),
            Some(Action::SplitDown)
        );
        assert_eq!(
            t(Mods::CTRL | Mods::SHIFT, Key::Char('e')),
            Some(Action::SplitRight)
        );
        assert_eq!(
            t(Mods::CTRL | Mods::SHIFT, Key::Char('f')),
            Some(Action::StartSearch)
        );
        assert_eq!(t(Mods::SHIFT, Key::Left), Some(Action::ResizeLeft));
        assert_eq!(t(Mods::CTRL, Key::Up), Some(Action::JumpPrevPrompt));
    }

    #[test]
    fn trigger_parsing() {
        let tr = keybinds::parse_trigger("ctrl+shift+o").unwrap();
        assert_eq!(tr, Trigger::new(Mods::CTRL | Mods::SHIFT, Key::Char('o')));
        assert!(keybinds::parse_trigger("alt+up").is_some());
    }

    #[test]
    fn per_style_font_families() {
        let c = Config::parse_text(
            "font-family = Main\nfont-family-italic = Cursive\n\
             font-feature = -liga\n",
        );
        assert_eq!(c.family_for(false, false), "Main");
        assert_eq!(c.family_for(true, false), "Main"); // falls back
        assert_eq!(c.family_for(false, true), "Cursive");
        assert!(!c.font_ligatures, "-liga disables ligatures");
        // `-liga` is also recorded as an explicit liga=0 feature.
        assert_eq!(
            c.font_features,
            vec![FontFeature {
                tag: *b"liga",
                value: 0
            }]
        );
    }

    #[test]
    fn font_feature_token_parsing() {
        let p = FontFeature::parse;
        assert_eq!(
            p("liga"),
            Some(FontFeature {
                tag: *b"liga",
                value: 1
            })
        );
        assert_eq!(
            p("+calt"),
            Some(FontFeature {
                tag: *b"calt",
                value: 1
            })
        );
        assert_eq!(
            p("-liga"),
            Some(FontFeature {
                tag: *b"liga",
                value: 0
            })
        );
        assert_eq!(
            p("zero=1"),
            Some(FontFeature {
                tag: *b"zero",
                value: 1
            })
        );
        assert_eq!(
            p("ss05 3"),
            Some(FontFeature {
                tag: *b"ss05",
                value: 3
            })
        );
        assert_eq!(
            p("calt off"),
            Some(FontFeature {
                tag: *b"calt",
                value: 0
            })
        );
        // 3-char tag is right-padded with a space; bogus tokens rejected.
        assert_eq!(
            p("cv1"),
            Some(FontFeature {
                tag: *b"cv1 ",
                value: 1
            })
        );
        assert_eq!(p(""), None);
        assert_eq!(p("toolongtag"), None);
        assert_eq!(p("ss01=x"), None);
        assert!(
            FontFeature {
                tag: *b"calt",
                value: 0
            }
            .is_ligature()
        );
        assert!(
            !FontFeature {
                tag: *b"zero",
                value: 1
            }
            .is_ligature()
        );
    }

    #[test]
    fn font_feature_tag_is_lowercased() {
        // OpenType feature tags are case-sensitive per spec, and every
        // standard tag is lowercase (`liga`, `clig`, `calt`, `cv01`,
        // `ss05`…). `parse` lowercases the tag so `font-feature = LIGA on`
        // works. Stored verbatim, an uppercase tag would fail twice:
        // 1. `is_ligature()` matches only lowercase tags, so the coarse
        //    `cfg.font_ligatures` flag would not flip.
        // 2. The cosmic-text shaper's case-sensitive lookup would
        //    silently ignore it.
        let p = FontFeature::parse;
        assert_eq!(
            p("LIGA"),
            Some(FontFeature {
                tag: *b"liga",
                value: 1
            })
        );
        assert_eq!(
            p("CV01=2"),
            Some(FontFeature {
                tag: *b"cv01",
                value: 2
            })
        );
        assert_eq!(
            p("Ss05 3"),
            Some(FontFeature {
                tag: *b"ss05",
                value: 3
            })
        );
        // And the downstream ligature-tracking path agrees now.
        let c = Config::parse_text("font-feature = -LIGA\n");
        assert!(
            !c.font_ligatures,
            "uppercase -LIGA disables like lowercase -liga"
        );
        let c = Config::parse_text("font-feature = +CLIG\n");
        assert!(
            c.font_ligatures,
            "uppercase +CLIG enables like lowercase +clig"
        );
    }

    #[test]
    fn font_features_collected_and_ligature_flag_tracks() {
        // Comma-separated list; explicit +liga re-enables, ss01 added.
        let c = Config::parse_text("font-feature = +liga, ss01, zero=1\n");
        assert!(c.font_ligatures, "+liga keeps ligatures on");
        assert_eq!(
            c.font_features,
            vec![
                FontFeature {
                    tag: *b"liga",
                    value: 1
                },
                FontFeature {
                    tag: *b"ss01",
                    value: 1
                },
                FontFeature {
                    tag: *b"zero",
                    value: 1
                },
            ]
        );
        // Default config carries no explicit features.
        assert!(Config::default().font_features.is_empty());
    }

    #[test]
    fn bell_mode_parsing() {
        assert_eq!(Config::default().bell, BellMode::Both);
        assert_eq!(Config::parse_text("bell = off").bell, BellMode::Off);
        assert_eq!(Config::parse_text("bell = visual").bell, BellMode::Visual);
        assert_eq!(
            Config::parse_text("bell = attention").bell,
            BellMode::Attention
        );
        assert!(BellMode::Both.visual() && BellMode::Both.attention());
        assert!(!BellMode::Off.visual() && !BellMode::Off.attention());
    }

    #[test]
    fn tab_format_default_and_parse() {
        let d = Config::default();
        assert_eq!(d.tab_format, "{title}");
        let c = Config::parse_text("tab-format = [{n}] {title}");
        assert_eq!(c.tab_format, "[{n}] {title}");
        let c2 = Config::parse_text("tab-title-format = {title}");
        assert_eq!(c2.tab_format, "{title}");
        // Empty value keeps the default.
        let c3 = Config::parse_text("tab-format =   ");
        assert_eq!(c3.tab_format, d.tab_format);
    }

    #[test]
    fn window_title_format_default_and_parse() {
        let d = Config::default();
        assert_eq!(d.window_title_format, "{title} — kettle");
        // Non-empty overrides take effect; alias `title-format` accepted.
        let c = Config::parse_text("window-title-format = [{tab}] {title}");
        assert_eq!(c.window_title_format, "[{tab}] {title}");
        let c2 = Config::parse_text("title-format = {cwd} - {title}");
        assert_eq!(c2.window_title_format, "{cwd} - {title}");
        // Empty value keeps the default (avoids an unusable blank title).
        let c3 = Config::parse_text("window-title-format =   ");
        assert_eq!(c3.window_title_format, d.window_title_format);
    }

    #[test]
    fn minimum_contrast_default_and_clamps() {
        assert_eq!(Config::default().minimum_contrast, 0.0);
        assert_eq!(
            Config::parse_text("minimum-contrast = 4.5").minimum_contrast,
            4.5
        );
        assert_eq!(
            Config::parse_text("minimum-contrast = -1").minimum_contrast,
            0.0,
            "clamped to 0"
        );
        assert_eq!(
            Config::parse_text("minimum-contrast = 99").minimum_contrast,
            21.0,
            "clamped to 21:1"
        );
    }

    #[test]
    fn scroll_multiplier_default_and_clamps() {
        assert_eq!(Config::default().scroll_multiplier, 1.0);
        // Both names accepted, value clamped to a sane range.
        assert_eq!(
            Config::parse_text("scroll-multiplier = 2.5").scroll_multiplier,
            2.5
        );
        assert_eq!(
            Config::parse_text("mouse-scroll-multiplier = 0.5").scroll_multiplier,
            0.5
        );
        assert_eq!(
            Config::parse_text("scroll-multiplier = 0").scroll_multiplier,
            0.1,
            "clamped to >= 0.1"
        );
        assert_eq!(
            Config::parse_text("scroll-multiplier = 9999").scroll_multiplier,
            50.0,
            "clamped to <= 50"
        );
    }

    #[test]
    fn osc52_notify_boolean_parsing_and_paste_control_coverage() {
        assert!(Config::default().osc52_notify);
        for key in ["osc52-notify", "osc52_notify"] {
            assert!(Config::BOOL_KEYS.contains(&key));
            let text = format!("{key} = false");
            let (config, unknown) = Config::parse_collect(&text);
            assert!(unknown.is_empty());
            assert!(!config.osc52_notify);
            assert!(Config::detect_malformed_values(&text).is_empty());
            assert!(Config::parse_text(&format!("{key} = true")).osc52_notify);
            assert!(Config::parse_text(&format!("{key} = typo")).osc52_notify);
            assert_eq!(
                Config::detect_malformed_values(&format!("{key} = typo")).len(),
                1
            );
        }
        for text in ["\x7f", "\u{85}", "\u{9b}31m", "\x1b[31m"] {
            assert!(PasteProtection::Auto.confirms(text, false));
            assert!(!PasteProtection::Auto.confirms(text, true));
            assert!(!PasteProtection::Off.confirms(text, false));
        }
        assert!(!PasteProtection::Auto.confirms("é界\t", false));
    }

    #[test]
    fn osc52_policy_parsing_and_safe_default() {
        // Default allows writes, denies reads (clipboard exfil guard).
        let d = Config::default().osc52;
        assert_eq!(d, Osc52::Copy);
        assert!(d.can_copy() && !d.can_paste());

        assert_eq!(Config::parse_text("osc52 = off").osc52, Osc52::Off);
        assert_eq!(Config::parse_text("osc52 = paste").osc52, Osc52::Paste);
        assert_eq!(Config::parse_text("osc52 = both").osc52, Osc52::Both);
        // `clipboard` alias + unknown value falls back to the safe default.
        assert_eq!(Config::parse_text("clipboard = read").osc52, Osc52::Paste);
        assert_eq!(Config::parse_text("osc52 = bogus").osc52, Osc52::Copy);
        assert!(!Osc52::Off.can_copy() && !Osc52::Off.can_paste());
        assert!(Osc52::Both.can_copy() && Osc52::Both.can_paste());
    }

    /// The escape hatch for the macOS Core Animation cursor blink: on by
    /// default, a bool with the usual aliases, and reported inert off macOS
    /// so one shared config works everywhere.
    #[test]
    fn macos_cursor_blink_layer_defaults_on_and_is_inert_off_macos() {
        assert!(Config::default().macos_cursor_blink_layer);
        assert!(!Config::parse_text("macos-cursor-blink-layer = false").macos_cursor_blink_layer);
        assert!(!Config::parse_text("macos_cursor_blink_layer = off").macos_cursor_blink_layer);
        assert!(
            Config::parse_text("macos-cursor-blink-layer = off\nmacos-cursor-blink-layer = yes")
                .macos_cursor_blink_layer
        );
        // A bad value keeps the default instead of flipping it.
        assert!(
            Config::parse_text("macos-cursor-blink-layer = sometimes").macos_cursor_blink_layer
        );
        assert_eq!(
            Config::detect_malformed_values("macos-cursor-blink-layer = sometimes").len(),
            1
        );
        assert!(Config::BOOL_KEYS.contains(&"macos-cursor-blink-layer"));
        assert!(Config::BOOL_KEYS.contains(&"macos_cursor_blink_layer"));
        let (_, unknown) = Config::parse_collect("macos-cursor-blink-layer = false\n");
        assert!(unknown.is_empty(), "{unknown:?}");
        #[cfg(not(target_os = "macos"))]
        assert_eq!(
            Config::parse_text("macos-cursor-blink-layer = false").inert_keys,
            vec!["macos-cursor-blink-layer"]
        );
        #[cfg(target_os = "macos")]
        assert!(
            Config::parse_text("macos-cursor-blink-layer = false")
                .inert_keys
                .is_empty()
        );
    }

    #[test]
    fn macos_option_as_alt_parsing_validation_and_default() {
        assert_eq!(
            Config::default().macos_option_as_alt,
            MacosOptionAsAlt::None
        );
        for (value, expected) in [
            ("none", MacosOptionAsAlt::None),
            ("left", MacosOptionAsAlt::Left),
            ("right", MacosOptionAsAlt::Right),
            ("both", MacosOptionAsAlt::Both),
        ] {
            let cfg = Config::parse_text(&format!("macos-option-as-alt = {value}"));
            assert_eq!(cfg.macos_option_as_alt, expected);
            assert_eq!(expected.as_str(), value);
        }
        assert_eq!(
            Config::parse_text("macos_option_as_alt = RIGHT").macos_option_as_alt,
            MacosOptionAsAlt::Right
        );
        assert!(Config::detect_malformed_values("macos-option-as-alt = both").is_empty());
        assert_eq!(
            Config::detect_malformed_values("macos-option-as-alt = maybe").len(),
            1
        );

        #[cfg(not(target_os = "macos"))]
        assert_eq!(
            Config::parse_text("macos-option-as-alt = left").inert_keys,
            vec!["macos-option-as-alt"]
        );
    }

    #[test]
    fn keybind_yield_parsing_validation_and_default() {
        assert_eq!(Config::default().keybind_yield, KeybindYield::Auto);
        assert_eq!(
            Config::parse_text("keybind-yield = off").keybind_yield,
            KeybindYield::Off
        );
        assert_eq!(
            Config::parse_text("keybind_yield = OFF").keybind_yield,
            KeybindYield::Off
        );
        assert_eq!(
            Config::parse_text("keybind-yield = auto").keybind_yield,
            KeybindYield::Auto
        );
        assert!(Config::detect_malformed_values("keybind-yield = auto\n").is_empty());
        assert!(Config::detect_malformed_values("keybind-yield = off\n").is_empty());
        assert_eq!(
            Config::detect_malformed_values("keybind-yield = never\n").len(),
            1
        );
        let (_, unknown) = Config::parse_collect("keybind-yield = off\nkeybind_yield = auto\n");
        assert!(unknown.is_empty(), "{unknown:?}");
        assert_eq!(KeybindYield::Off.as_str(), "off");
    }

    #[test]
    fn modify_other_keys_policy_parsing_validation_and_default() {
        assert_eq!(
            Config::default().modify_other_keys,
            ModifyOtherKeysMode::Auto
        );
        assert_eq!(
            Config::parse_text("modify-other-keys = ENTER").modify_other_keys,
            ModifyOtherKeysMode::Always
        );
        assert_eq!(
            Config::parse_text("modify-other-keys = ALWAYS").modify_other_keys,
            ModifyOtherKeysMode::Always
        );
        assert_eq!(
            Config::parse_text("modify-other-keys = auto").modify_other_keys,
            ModifyOtherKeysMode::Auto
        );
        assert_eq!(
            Config::parse_text("modify_other_keys = off").modify_other_keys,
            ModifyOtherKeysMode::Off
        );
        assert_eq!(
            Config::parse_text("modify-other-keys = bogus").modify_other_keys,
            ModifyOtherKeysMode::Auto
        );
        assert!(Config::detect_malformed_values("modify-other-keys = auto\n").is_empty());
        assert!(Config::detect_malformed_values("modify-other-keys = always\n").is_empty());
        assert!(Config::detect_malformed_values("modify-other-keys = enter\n").is_empty());
        assert_eq!(
            Config::detect_malformed_values("modify-other-keys = sometimes\n").len(),
            1
        );
        let (_, unknown) = Config::parse_collect("modify-other-keys = off\n");
        assert!(unknown.is_empty());
    }

    #[test]
    fn paste_protection_policy_and_config() {
        assert_eq!(Config::default().paste_protection, PasteProtection::Auto);
        for (token, expected) in [
            ("auto", PasteProtection::Auto),
            ("always", PasteProtection::Always),
            ("off", PasteProtection::Off),
        ] {
            let line = format!("paste-protection = {token}");
            assert_eq!(Config::parse_text(&line).paste_protection, expected);
            assert!(Config::detect_malformed_values(&line).is_empty());
        }
        assert!(!Config::detect_malformed_values("paste-protection = sometimes").is_empty());
        assert_eq!(
            Config::parse_text("paste-protection = sometimes").paste_protection,
            PasteProtection::Auto
        );
        for byte in 0..32u8 {
            let text = format!("a{}b", byte as char);
            assert_eq!(PasteProtection::Auto.confirms(&text, false), byte != b'\t');
            assert!(!PasteProtection::Auto.confirms(&text, true));
            assert!(!PasteProtection::Off.confirms(&text, false));
            assert_eq!(
                PasteProtection::Always.confirms(&text, true),
                matches!(byte, b'\n' | b'\r')
            );
        }
        for text in ["", "hello", "ñ\t界"] {
            assert!(!PasteProtection::Auto.confirms(text, false));
        }
        assert!(PasteProtection::Always.confirms("a\r\nb", true));
        // A bracketed-paste end marker asks even where bracketed paste is on:
        // the text was made to escape it.
        for text in ["printf x\x1b[201~; echo injected", "x\u{9b}201~y"] {
            assert!(PasteProtection::Auto.confirms(text, true));
            assert!(PasteProtection::Always.confirms(text, true));
            assert!(!PasteProtection::Off.confirms(text, true));
        }
        assert!(!PasteProtection::Auto.confirms("\x1b[200~", true));
    }

    #[test]
    fn paste_files_policy_parsing_and_default() {
        // On by default: copying a file in Explorer pastes its path.
        let d = Config::default().paste_files;
        assert_eq!(d, PasteFiles::On);
        assert!(d.enabled());

        assert_eq!(
            Config::parse_text("paste-files = off").paste_files,
            PasteFiles::Off
        );
        assert!(
            !Config::parse_text("paste-files = false")
                .paste_files
                .enabled()
        );
        assert_eq!(
            Config::parse_text("paste-files = on").paste_files,
            PasteFiles::On
        );
        // Unknown value falls back to the (on) default.
        assert_eq!(
            Config::parse_text("paste-files = bogus").paste_files,
            PasteFiles::On
        );
    }

    #[test]
    fn paste_images_policy_parsing_and_default() {
        // On by default, so a screenshot pastes without configuration.
        assert_eq!(Config::default().paste_images, PasteImages::On);
        assert!(Config::default().paste_images.enabled());

        for off in [
            "paste-images = off",
            "paste-images = none",
            "paste-images = disabled",
            "paste-images = false",
            "paste-images = 0",
            // Singular alias, since the key names one pasted image at a time.
            "paste-image = off",
        ] {
            assert_eq!(
                Config::parse_text(off).paste_images,
                PasteImages::Off,
                "{off} must disable clipboard-bitmap paste"
            );
        }
        assert_eq!(
            Config::parse_text("paste-images = on").paste_images,
            PasteImages::On
        );
        // Unknown value falls back to the (on) default, matching `paste-files`.
        assert_eq!(
            Config::parse_text("paste-images = bogus").paste_images,
            PasteImages::On
        );
        // Independent of `paste-files` — the two have different privacy
        // profiles (this one writes captured screen content to disk).
        let cfg = Config::parse_text("paste-files = off\npaste-images = on");
        assert!(!cfg.paste_files.enabled() && cfg.paste_images.enabled());
    }

    #[test]
    fn pasted_image_preview_is_independent_and_on_by_default() {
        assert!(Config::default().paste_image_preview);
        assert!(!Config::parse_text("paste-image-preview = off").paste_image_preview);
        assert!(!Config::parse_text("paste_image_preview = false").paste_image_preview);
        assert!(
            Config::parse_text("paste-images = off\npaste-image-preview = on").paste_image_preview
        );
        assert!(Config::BOOL_KEYS.contains(&"paste-image-preview"));
        assert!(Config::BOOL_KEYS.contains(&"paste_image_preview"));
    }

    #[test]
    fn pasted_video_preview_is_independent_and_on_by_default() {
        assert!(Config::default().paste_video_preview);
        assert!(!Config::parse_text("paste-video-preview = off").paste_video_preview);
        assert!(!Config::parse_text("paste_video_preview = false").paste_video_preview);
        assert!(
            Config::parse_text("paste-files = off\npaste-video-preview = on").paste_video_preview
        );
        assert!(Config::BOOL_KEYS.contains(&"paste-video-preview"));
        assert!(Config::BOOL_KEYS.contains(&"paste_video_preview"));
    }

    /// A video's hover preview is off until asked for; motion follows the
    /// system until set either way, and a value it does not know changes
    /// nothing.
    #[test]
    fn video_preview_hover_and_reduce_motion_parse() {
        let default = Config::default();
        assert!(!default.video_preview_hover);
        assert_eq!(default.reduce_motion, ReduceMotion::Auto);
        assert!(Config::parse_text("video-preview-hover = on").video_preview_hover);
        assert!(Config::parse_text("video_preview_hover = true").video_preview_hover);
        assert!(Config::BOOL_KEYS.contains(&"video-preview-hover"));
        for (text, motion) in [
            ("reduce-motion = on", ReduceMotion::On),
            ("reduce-motion = off", ReduceMotion::Off),
            ("reduce_motion = Yes", ReduceMotion::On),
            ("reduce-motion = auto", ReduceMotion::Auto),
            ("reduce-motion = sometimes", ReduceMotion::Auto),
        ] {
            assert_eq!(Config::parse_text(text).reduce_motion, motion, "{text}");
        }
    }

    #[test]
    fn paste_policies_share_accepted_tokens_and_report_image_typos() {
        for key in ["paste-files", "paste-images", "paste-image"] {
            for value in ["off", "none", "disabled", "false", "0"] {
                assert!(
                    Config::detect_malformed_values(&format!("{key} = {value}\n")).is_empty(),
                    "{key} must accept the shared off token {value}"
                );
            }
            for value in ["on", "enabled", "true", "1"] {
                assert!(
                    Config::detect_malformed_values(&format!("{key} = {value}\n")).is_empty(),
                    "{key} must accept the shared on token {value}"
                );
            }
        }

        for line in [
            "paste-images = of",
            "paste-image = flase",
            "paste-images = bogus",
        ] {
            assert_eq!(
                Config::detect_malformed_values(&format!("{line}\n")),
                vec![line.replace(" = ", " = \"") + "\""],
                "a bitmap-paste typo must be visible to --check-config"
            );
            assert_eq!(
                Config::parse_text(line).paste_images,
                PasteImages::On,
                "the compatibility fallback remains on while the typo is diagnosed"
            );
        }
    }

    #[test]
    fn record_policy_parsing_and_default() {
        // Off by default: a fresh install never records unless asked.
        let d = Config::default();
        assert_eq!(d.record, RecordMode::Off);
        assert!(!d.record.enabled());
        assert_eq!(d.record_dir, None);
        assert!(!d.record_raw_input);

        assert!(Config::parse_text("record = on").record.enabled());
        assert!(Config::parse_text("record = true").record.enabled());
        assert!(!Config::parse_text("record = off").record.enabled());
        // Unknown value falls back to the (off) default — never silently record.
        assert_eq!(Config::parse_text("record = bogus").record, RecordMode::Off);

        assert_eq!(
            Config::parse_text("record-dir = /tmp/casts").record_dir,
            Some(PathBuf::from("/tmp/casts"))
        );
        // Empty value clears the directory back to the resolved default.
        assert_eq!(Config::parse_text("record-dir =").record_dir, None);

        // Raw-input is a separate, strictly bool-parsed opt-in.
        assert!(Config::parse_text("record-raw-input = on").record_raw_input);
        assert!(!Config::parse_text("record-raw-input = off").record_raw_input);
        // A typo does NOT enable raw capture (guards the password footgun).
        assert!(!Config::parse_text("record-raw-input = yse").record_raw_input);

        // Malformed enum/bool values are flagged for --check-config.
        assert!(
            Config::detect_malformed_values("record = bogus")
                .iter()
                .any(|m| m.contains("record"))
        );
        assert!(
            Config::detect_malformed_values("record-raw-input = maybe")
                .iter()
                .any(|m| m.contains("record-raw-input"))
        );
    }

    #[test]
    fn update_policy_defaults_to_auto_with_tunable_cadence() {
        // Default-on auto-update (oh-my-zsh style), daily cadence.
        let d = Config::default();
        assert_eq!(d.update_policy, UpdatePolicy::Auto);
        assert_eq!(d.update_check_interval_hours, 24);

        assert_eq!(
            Config::parse_text("update-policy = off").update_policy,
            UpdatePolicy::Off
        );
        assert_eq!(
            Config::parse_text("update-policy = notify").update_policy,
            UpdatePolicy::Notify
        );
        // A typo is conservative: notify-only, never silent auto-install.
        assert_eq!(
            Config::parse_text("update-policy = bogus").update_policy,
            UpdatePolicy::Notify
        );

        assert_eq!(
            Config::parse_text("update-check-interval-hours = 6").update_check_interval_hours,
            6
        );
        // Floored at 1 so a 0 can't turn into a busy-loop against the feed.
        assert_eq!(
            Config::parse_text("update-check-interval-hours = 0").update_check_interval_hours,
            1
        );
        // Non-numeric is ignored (keeps the default) and flagged.
        assert_eq!(
            Config::parse_text("update-check-interval-hours = soon").update_check_interval_hours,
            24
        );
        assert!(
            Config::detect_malformed_values("update-check-interval-hours = soon")
                .iter()
                .any(|m| m.contains("update-check-interval-hours"))
        );
        // `0` is silently floored to 1 at runtime, so --check-config must flag it
        // rather than reporting clean while the effective value differs.
        assert!(
            Config::detect_malformed_values("update-check-interval-hours = 0")
                .iter()
                .any(|m| m.contains("update-check-interval-hours"))
        );
    }

    #[test]
    fn tab_bar_config() {
        let d = Config::default();
        assert_eq!(d.tab_bar, TabBarMode::Auto);
        assert_eq!(d.tab_bar_pos, TabBarPos::Top);
        assert_eq!(
            Config::parse_text("tab-bar = auto").tab_bar,
            TabBarMode::Auto
        );
        assert_eq!(Config::parse_text("tab-bar = off").tab_bar, TabBarMode::Off);
        assert_eq!(
            Config::parse_text("tab-bar-position = bottom").tab_bar_pos,
            TabBarPos::Bottom
        );
    }

    #[test]
    fn linux_titlebar_style_parses_and_validates() {
        assert_eq!(
            Config::default().linux_titlebar_style,
            LinuxTitlebarStyle::Tabs
        );
        for (value, style) in [
            ("tabs", LinuxTitlebarStyle::Tabs),
            ("native", LinuxTitlebarStyle::Native),
            ("NATIVE", LinuxTitlebarStyle::Native),
        ] {
            let text = format!("linux-titlebar-style = {value}");
            assert!(Config::detect_malformed_values(&text).is_empty());
            assert_eq!(Config::parse_text(&text).linux_titlebar_style, style);
        }
        assert!(!Config::detect_malformed_values("linux-titlebar-style = wrong").is_empty());
    }

    #[test]
    fn macos_titlebar_style_parses_and_validates() {
        assert_eq!(
            Config::default().macos_titlebar_style,
            MacosTitlebarStyle::Tabs
        );
        for (value, style) in [
            ("tabs", MacosTitlebarStyle::Tabs),
            ("native", MacosTitlebarStyle::Native),
        ] {
            let text = format!("macos-titlebar-style = {value}");
            let (cfg, unknown) = Config::parse_collect(&text);
            assert!(unknown.is_empty());
            assert!(Config::detect_malformed_values(&text).is_empty());
            assert_eq!(cfg.macos_titlebar_style, style);
        }
        assert!(!Config::detect_malformed_values("macos-titlebar-style = wrong").is_empty());
    }

    #[test]
    fn borderless_and_always_on_top_parse() {
        // Drift guard for Terminator's `borderless` +
        // `always_on_top` config keys (terminatorlib/config.py:75
        // + 78). kettle accepts both true/false + the standard
        // `parse_bool` truthy/falsy aliases.
        assert!(!Config::default().borderless);
        assert!(!Config::default().always_on_top);
        assert!(Config::parse_text("borderless = true").borderless);
        assert!(!Config::parse_text("borderless = false").borderless);
        assert!(Config::parse_text("always-on-top = true").always_on_top);
        assert!(Config::parse_text("always_on_top = true").always_on_top);
    }

    #[test]
    fn background_animation_parse() {
        // Default is always-on (a wallpaper that only moves while focused
        // feels broken). Freeze-when-hidden is handled at the UI layer.
        assert_eq!(
            Config::default().background_animation,
            BackgroundAnimation::Always
        );
        assert_eq!(
            Config::parse_text("background-animation = always").background_animation,
            BackgroundAnimation::Always
        );
        assert_eq!(
            Config::parse_text("background_animation = on").background_animation,
            BackgroundAnimation::Always
        );
        assert_eq!(
            Config::parse_text("background-animation = off").background_animation,
            BackgroundAnimation::Off
        );
        assert_eq!(
            Config::parse_text("background-animation = static").background_animation,
            BackgroundAnimation::Off
        );
        assert_eq!(
            Config::parse_text("background-animation = when-focused").background_animation,
            BackgroundAnimation::WhenFocused
        );
        // Unknown value → safe default (now Always), not a parse error.
        assert_eq!(
            Config::parse_text("background-animation = bogus").background_animation,
            BackgroundAnimation::Always
        );
        // --check-config accepts the documented spellings, rejects nonsense.
        assert!(Config::detect_malformed_values("background-animation = always").is_empty());
        assert!(Config::detect_malformed_values("background-animation = when-focused").is_empty());
        assert!(!Config::detect_malformed_values("background-animation = nope").is_empty());
    }

    #[test]
    fn starfield_parse_and_defaults() {
        // The starfield is a FIXED built-in example whose look is baked into the
        // shader, NOT config-driven. Only the background-TYPE toggle is config;
        // there are no speed/density/glow knobs.
        let d = Config::default();
        assert_eq!(d.background_type, BackgroundType::Solid); // still off by default
        assert_eq!(
            Config::parse_text("background-type = starfield").background_type,
            BackgroundType::Starfield
        );
        assert_eq!(
            Config::parse_text("background_type = starfield").background_type,
            BackgroundType::Starfield
        );
        assert!(Config::detect_malformed_values("background-type = starfield").is_empty());

        // text-renderer defaults to the cell-locked grid path; legacy is the
        // opt-out rollback escape hatch.
        assert_eq!(d.text_renderer, TextRenderer::Grid);
        assert_eq!(
            Config::parse_text("text-renderer = legacy").text_renderer,
            TextRenderer::Legacy
        );
        assert_eq!(
            Config::parse_text("text_renderer = grid").text_renderer,
            TextRenderer::Grid
        );
        assert!(Config::detect_malformed_values("text-renderer = grid").is_empty());
        // An old config that still carries the removed starfield knobs must
        // parse cleanly (the value falls through) — they surface only as
        // unknown-key warnings, never a hard error.
        let _ = Config::parse_text("starfield-speed = 0.02");
    }

    #[test]
    fn render_and_copy_bools_parse() {
        // Drift guard: allow_bold defaults true (Terminator
        // default), others default false.
        let d = Config::default();
        assert!(d.allow_bold);
        assert!(!d.bold_is_bright);
        assert!(!d.link_single_click);
        assert!(!d.clear_select_on_copy);
        assert!(!Config::parse_text("allow-bold = false").allow_bold);
        // Bidi display is on unless turned off.
        assert!(d.bidi);
        assert!(!Config::parse_text("bidi = false").bidi);
        // Kettle draws box drawing itself unless told to keep the font's.
        assert!(d.builtin_box_drawing);
        assert!(!Config::parse_text("builtin-box-drawing = false").builtin_box_drawing);
        assert!(!Config::parse_text("builtin_box_drawing = off").builtin_box_drawing);
        assert!(Config::parse_text("builtin-box-drawing = true").builtin_box_drawing);
        assert!(!Config::parse_text("allow_bold = false").allow_bold);
        assert!(Config::parse_text("bold-is-bright = true").bold_is_bright);
        assert!(Config::parse_text("bold_is_bright = true").bold_is_bright);
        assert!(Config::parse_text("link-single-click = true").link_single_click);
        assert!(Config::parse_text("link_single_click = true").link_single_click);
        assert!(Config::parse_text("clear-select-on-copy = true").clear_select_on_copy);
        assert!(Config::parse_text("clear_select_on_copy = true").clear_select_on_copy);
    }

    #[test]
    fn c08_grapheme_clustering_config_defaults_aliases_and_validation() {
        assert!(Config::default().grapheme_clustering);
        assert!(Config::parse_text("").grapheme_clustering);
        for key in ["grapheme-clustering", "grapheme_clustering"] {
            for value in [true, false] {
                let (cfg, unknown) = Config::parse_collect(&format!("{key} = {value}"));
                assert!(unknown.is_empty(), "{unknown:?}");
                assert_eq!(cfg.grapheme_clustering, value);
            }
            let text = format!("{key} = treu");
            assert!(Config::parse_text(&text).grapheme_clustering);
            assert!(!Config::detect_malformed_values(&text).is_empty());
        }
    }

    #[test]
    fn background_cell_detachable_parse() {
        // Drift guard closing the remaining config-key
        // surface (background image + cell metrics + detachable
        // tabs + putty source).
        let d = Config::default();
        assert_eq!(d.background_type, BackgroundType::Solid);
        assert_eq!(d.background_image, "");
        assert_eq!(d.background_image_mode, "stretch_and_fill");
        assert_eq!(d.background_image_align_horiz, "center");
        assert_eq!(d.background_image_align_vert, "middle");
        assert!(!d.background_blur);
        assert!((d.background_darkness - 0.5).abs() < 1e-6);
        assert!((d.cell_height - 1.0).abs() < 1e-6);
        assert!((d.cell_width - 1.0).abs() < 1e-6);
        assert!(d.detachable_tabs);
        assert!(!d.putty_paste_style_source_clipboard);
        // Enum parsing.
        assert_eq!(
            Config::parse_text("background-type = image").background_type,
            BackgroundType::Image
        );
        assert_eq!(
            Config::parse_text("background_type = transparent").background_type,
            BackgroundType::Transparent
        );
        // String paths.
        assert_eq!(
            Config::parse_text("background-image = /tmp/wp.jpg").background_image,
            "/tmp/wp.jpg"
        );
        // Floats clamp.
        assert!(
            (Config::parse_text("background-darkness = 0.75").background_darkness - 0.75).abs()
                < 1e-6
        );
        assert!((Config::parse_text("cell-height = 1.5").cell_height - 1.5).abs() < 1e-6);
        assert!((Config::parse_text("cell-width = 99.0").cell_width - 3.0).abs() < 1e-6);
        // Bools.
        assert!(!Config::parse_text("detachable-tabs = false").detachable_tabs);
        assert!(!Config::parse_text("detachable_tabs = false").detachable_tabs);
        assert!(
            Config::parse_text("putty-paste-style-source-clipboard = true")
                .putty_paste_style_source_clipboard
        );
        assert!(
            Config::parse_text("putty_paste_style_source_clipboard = true")
                .putty_paste_style_source_clipboard
        );
    }

    #[test]
    fn bell_titlebar_misc_keys_parse() {
        // Drift guard for bell sub-flag aliases + per-pane
        // titlebar color/font keys + system-font/theme-colors stubs
        // + http_proxy. All defaults match Terminator's defaults.
        let d = Config::default();
        assert!(!d.force_no_bell);
        assert!(d.icon_bell);
        assert!(d.show_titlebar);
        assert!(!d.title_hide_sizetext);
        assert!(d.title_use_system_font);
        assert_eq!(d.title_font, "Sans 9");
        assert!(d.title_transmit_fg_color.is_none());
        assert!(d.title_inactive_bg_color.is_none());
        assert!(d.cursor_color_default);
        assert!(d.use_system_font);
        assert!(!d.use_theme_colors);
        assert_eq!(d.http_proxy, "");
        // Parsing samples.
        assert!(Config::parse_text("force-no-bell = true").force_no_bell);
        assert!(Config::parse_text("force_no_bell = true").force_no_bell);
        assert!(!Config::parse_text("icon-bell = false").icon_bell);
        assert!(!Config::parse_text("show-titlebar = false").show_titlebar);
        assert!(Config::parse_text("title-hide-sizetext = true").title_hide_sizetext);
        assert!(!Config::parse_text("title-use-system-font = false").title_use_system_font);
        assert_eq!(
            Config::parse_text("title-font = Inter 11").title_font,
            "Inter 11"
        );
        let c = Config::parse_text("title-transmit-fg-color = #abcdef");
        assert!(c.title_transmit_fg_color.is_some());
        assert!(!Config::parse_text("cursor-color-default = false").cursor_color_default);
        assert!(!Config::parse_text("use-system-font = false").use_system_font);
        assert!(Config::parse_text("use-theme-colors = true").use_theme_colors);
        assert_eq!(
            Config::parse_text("http-proxy = http://proxy.example:8080").http_proxy,
            "http://proxy.example:8080"
        );
    }

    /// Pin doc comments on un-wired Terminator compatibility fields so they
    /// stay clearly marked inert (`docs/CONFIG.md` records their status).
    #[test]
    fn dead_terminator_stub_fields_document_their_own_inertness() {
        let src = super::production_source();
        for (field_decl, marker) in [
            (
                "pub cursor_color_default: bool",
                "permanently a no-op by design",
            ),
            ("pub use_system_font: bool", "forward-compat only"),
            (
                "pub use_theme_colors: bool",
                "forward-compat-\n    /// stub",
            ),
            ("pub extra_styling: bool", "not yet\n    /// read anywhere"),
            ("pub http_proxy: String", "Permanently a no-op by design"),
        ] {
            let decl_pos = src.find(field_decl).unwrap_or_else(|| {
                panic!("field declaration `{field_decl}` not found in lib.rs — did it get renamed or removed? Check docs/CONFIG.md's disposition table before changing it")
            });
            // The marker must appear in the doc-comment block directly
            // above the declaration, not merely somewhere earlier in the
            // file — search a bounded window immediately preceding it.
            // This file is full of multi-byte characters (em dashes,
            // arrows, ...), so a raw byte offset can land mid-character;
            // walk back to the nearest char boundary rather than let the
            // slice panic.
            let mut window_start = decl_pos.saturating_sub(700);
            while window_start > 0 && !src.is_char_boundary(window_start) {
                window_start -= 1;
            }
            let window = &src[window_start..decl_pos];
            assert!(
                window.contains(marker),
                "expected the doc comment directly above `{field_decl}` to \
                 contain {marker:?}, marking it as an intentionally inert \
                 Terminator-parity stub (see docs/CONFIG.md); doc comment \
                 window was: {window:?}"
            );
        }
    }

    /// The other side of that guard. `split_to_group`, `autoclean_groups` and
    /// `always_split_with_profile` are wired, and each doc comment names the
    /// code that reads it. Pin that, so the disclosure cannot drift back to
    /// "parsed, not yet consumed" and send a reader to wire it up a second
    /// time. The behaviour itself is tested in `kettle-ui`, where the readers
    /// live.
    #[test]
    fn the_split_and_group_keys_name_the_code_that_reads_them() {
        let src = super::production_source();
        for (field_decl, reader) in [
            ("pub split_to_group: bool", "Mux::inherit_split_group"),
            ("pub autoclean_groups: bool", "Mux::hoover_groups"),
            (
                "pub always_split_with_profile: bool",
                "Mux::split_focused_launch",
            ),
        ] {
            let decl_pos = src
                .find(field_decl)
                .unwrap_or_else(|| panic!("field declaration `{field_decl}` not found in lib.rs"));
            let mut window_start = decl_pos.saturating_sub(700);
            while window_start > 0 && !src.is_char_boundary(window_start) {
                window_start -= 1;
            }
            let window = &src[window_start..decl_pos];
            assert!(
                window.contains(reader),
                "the doc comment above `{field_decl}` should name `{reader}` as \
                 its reader; window was: {window:?}"
            );
            assert!(
                !window.contains("not yet read anywhere")
                    && !window.contains("not yet consumed")
                    && !window.contains("forward-compat only"),
                "`{field_decl}` is wired — its doc comment must not still call \
                 it inert"
            );
        }
    }

    #[test]
    fn group_focus_handle_window_state_parse() {
        // Drift guard.
        let d = Config::default();
        assert!(!d.split_to_group);
        assert!(d.autoclean_groups);
        assert!(!d.always_split_with_profile);
        assert_eq!(d.focus, FocusMode::Click);
        assert_eq!(d.handle_size, -1);
        assert_eq!(d.window_state, WindowState::Normal);
        assert_eq!(d.window_width, None);
        assert_eq!(d.window_height, None);
        assert_eq!(d.window_position_x, None);
        assert_eq!(d.window_position_y, None);
        assert!(!d.geometry_hinting);
        assert!(d.extra_styling);
        // FocusMode parsing.
        assert_eq!(
            Config::parse_text("focus = sloppy").focus,
            FocusMode::Sloppy
        );
        assert_eq!(
            Config::parse_text("focus = system").focus,
            FocusMode::System
        );
        // window-state alias.
        assert_eq!(
            Config::parse_text("window-state = maximise").window_state,
            WindowState::Maximise
        );
        assert_eq!(
            Config::parse_text("window_state = maximize").window_state,
            WindowState::Maximise
        );
        assert_eq!(
            Config::parse_text("window-state = fullscreen").window_state,
            WindowState::Fullscreen
        );
        assert_eq!(
            Config::parse_text("window-state = hidden").window_state,
            WindowState::Hidden
        );
        // handle_size clamp.
        assert_eq!(Config::parse_text("handle-size = 99").handle_size, 50);
        let geom = Config::parse_text(
            "window-width = 120\n\
             window_height = 40\n\
             window-position-x = -1920\n\
             window_position_y = 80\n",
        );
        assert_eq!(geom.window_width, Some(120));
        assert_eq!(geom.window_height, Some(40));
        assert_eq!(geom.window_position_x, Some(-1920));
        assert_eq!(geom.window_position_y, Some(80));
        assert_eq!(
            Config::parse_text("window-width = 9999").window_width,
            Some(WINDOW_WIDTH_MAX)
        );
        assert_eq!(
            Config::parse_text("window-height = 1").window_height,
            Some(WINDOW_HEIGHT_MIN)
        );
        // group bools both forms.
        assert!(Config::parse_text("split-to-group = true").split_to_group);
        assert!(Config::parse_text("split_to_group = true").split_to_group);
        assert!(!Config::parse_text("autoclean-groups = false").autoclean_groups);
        assert!(!Config::parse_text("autoclean_groups = false").autoclean_groups);
        assert!(Config::parse_text("always-split-with-profile = true").always_split_with_profile);
        assert!(Config::parse_text("always_split_with_profile = true").always_split_with_profile);
    }

    #[test]
    fn gpu_power_preference_parse() {
        // Default is Auto: the platform/wgpu policy picks unless the user pins
        // a GPU or explicitly asks for low/high power preference.
        assert_eq!(
            Config::default().gpu_power_preference,
            GpuPowerPreference::Auto
        );
        assert_eq!(
            Config::parse_text("gpu-power-preference = high").gpu_power_preference,
            GpuPowerPreference::High
        );
        assert_eq!(
            Config::parse_text("gpu_power_preference = discrete").gpu_power_preference,
            GpuPowerPreference::High
        );
        assert_eq!(
            Config::parse_text("gpu-power-preference = high-performance").gpu_power_preference,
            GpuPowerPreference::High
        );
        assert_eq!(
            Config::parse_text("gpu-power-preference = auto").gpu_power_preference,
            GpuPowerPreference::Auto
        );
        assert_eq!(
            Config::parse_text("gpu-power-preference = automatic").gpu_power_preference,
            GpuPowerPreference::Auto
        );
        assert_eq!(
            Config::parse_text("gpu-power-preference = low").gpu_power_preference,
            GpuPowerPreference::Low
        );
        assert_eq!(
            Config::parse_text("gpu-power-preference = low-power").gpu_power_preference,
            GpuPowerPreference::Low
        );
        assert_eq!(
            Config::parse_text("gpu-power-preference = integrated").gpu_power_preference,
            GpuPowerPreference::Low
        );
        // Unknown value falls back to the safe default, not a parse error.
        assert_eq!(
            Config::parse_text("gpu-power-preference = bogus").gpu_power_preference,
            GpuPowerPreference::Auto
        );
        // `--check-config` accepts every documented spelling and UI label.
        for value in [
            "auto",
            "automatic",
            "none",
            "low",
            "low-power",
            "integrated",
            "high",
            "high-performance",
            "discrete",
        ] {
            let text = format!("gpu-power-preference = {value}");
            assert!(
                Config::detect_malformed_values(&text).is_empty(),
                "{value} must validate"
            );
        }
        assert!(
            !Config::detect_malformed_values("gpu-power-preference = nonsense").is_empty(),
            "an invalid value must be flagged by --check-config"
        );
    }

    #[test]
    fn chrome_background_parse() {
        // Default is Theme (matches the no-wallpaper look).
        assert_eq!(Config::default().chrome_background, ChromeBackground::Theme);
        assert_eq!(
            Config::parse_text("chrome-background = auto").chrome_background,
            ChromeBackground::Auto
        );
        assert_eq!(
            Config::parse_text("chrome_background = black").chrome_background,
            ChromeBackground::Black
        );
        assert_eq!(
            Config::parse_text("chrome-background = white").chrome_background,
            ChromeBackground::White
        );
        // Unknown value falls back to the default, not a parse error.
        assert_eq!(
            Config::parse_text("chrome-background = bogus").chrome_background,
            ChromeBackground::Theme
        );
        // `--check-config` accepts the documented spellings, flags garbage.
        assert!(Config::detect_malformed_values("chrome-background = auto").is_empty());
        assert!(!Config::detect_malformed_values("chrome-background = rainbow").is_empty());
    }

    #[test]
    fn renderer_key_parses_and_defaults_to_auto() {
        assert_eq!(Config::default().renderer, RendererPreference::Auto);
        assert_eq!(Config::parse_text("").renderer, RendererPreference::Auto);
        for (text, want) in [
            ("renderer = cpu", RendererPreference::Cpu),
            ("renderer = GPU", RendererPreference::Gpu),
            ("renderer = auto", RendererPreference::Auto),
            ("renderer = software", RendererPreference::Cpu),
            ("renderer = bogus", RendererPreference::Auto),
        ] {
            assert_eq!(Config::parse_text(text).renderer, want, "{text}");
        }
        for value in ["auto", "cpu", "gpu"] {
            let parsed = RendererPreference::parse(value).expect("documented value");
            assert_eq!(parsed.as_str(), value);
            assert!(Config::detect_malformed_values(&format!("renderer = {value}")).is_empty());
        }
        assert!(!Config::detect_malformed_values("renderer = vulkan").is_empty());
        assert_eq!(registered_config_key("renderer"), Some("renderer"));
    }

    #[test]
    fn gpu_selection_parse_and_backward_compat() {
        // An older config with NO gpu pin (only gpu-power-preference) leaves
        // the pin fields at their unset defaults, so resolve_adapter falls
        // through to the power-preference policy.
        let legacy = Config::parse_text("gpu-power-preference = high");
        assert_eq!(legacy.gpu_vendor_id, 0);
        assert_eq!(legacy.gpu_device_id, 0);
        assert!(legacy.gpu_name.is_empty());
        assert_eq!(legacy.gpu_backend, GpuBackend::Auto);
        assert!(!legacy.gpu_force_software);

        // A pinned GPU: hex ids (the form the picker writes) + backend + name.
        let pinned = Config::parse_text(
            "gpu-vendor-id = 0x10de\n\
             gpu-device-id = 0x2191\n\
             gpu-backend = dx12\n\
             gpu-name = NVIDIA GeForce GTX 1660 Ti\n\
             gpu-force-software = false\n",
        );
        assert_eq!(pinned.gpu_vendor_id, 0x10de);
        assert_eq!(pinned.gpu_device_id, 0x2191);
        assert_eq!(pinned.gpu_backend, GpuBackend::Dx12);
        assert_eq!(pinned.gpu_name, "NVIDIA GeForce GTX 1660 Ti");
        assert!(!pinned.gpu_force_software);

        // Decimal ids parse too; force-software toggles.
        let dec = Config::parse_text("gpu-vendor-id = 32902\ngpu-force-software = true");
        assert_eq!(dec.gpu_vendor_id, 32902); // 0x8086 Intel
        assert!(dec.gpu_force_software);

        // Backend aliases + validation.
        assert_eq!(
            Config::parse_text("gpu-backend = vulkan").gpu_backend,
            GpuBackend::Vulkan
        );
        assert_eq!(
            Config::parse_text("gpu-backend = bogus").gpu_backend,
            GpuBackend::Auto
        );
        assert!(Config::detect_malformed_values("gpu-backend = metal").is_empty());
        assert!(!Config::detect_malformed_values("gpu-backend = quux").is_empty());
        assert!(!Config::detect_malformed_values("gpu-vendor-id = zzz").is_empty());
        assert!(Config::detect_malformed_values("gpu-vendor-id = 0x10de").is_empty());
    }

    #[test]
    fn parse_hex_or_dec_u32_forms() {
        assert_eq!(parse_hex_or_dec_u32("0x10de"), Some(0x10de));
        assert_eq!(parse_hex_or_dec_u32("0X10DE"), Some(0x10de));
        assert_eq!(parse_hex_or_dec_u32("#10de"), Some(0x10de));
        assert_eq!(parse_hex_or_dec_u32("4318"), Some(4318));
        assert_eq!(parse_hex_or_dec_u32("  0x8086 "), Some(0x8086));
        assert_eq!(parse_hex_or_dec_u32("zzz"), None);
        assert_eq!(parse_hex_or_dec_u32(""), None);
    }

    #[test]
    fn key_encoding_broadcast_url_offsets_parse() {
        // Drift guard.
        let d = Config::default();
        assert_eq!(d.backspace_binding, BackspaceBinding::AsciiDel);
        assert_eq!(d.delete_binding, DeleteBinding::EscapeSequence);
        assert_eq!(d.broadcast_default, BroadcastDefault::Group);
        assert!(!d.use_custom_url_handler);
        assert_eq!(d.custom_url_handler, "");
        assert!((d.inactive_color_offset - 1.0).abs() < 1e-6);
        assert!((d.inactive_bg_color_offset - 1.0).abs() < 1e-6);
        // Key-encoding parse arms.
        assert_eq!(
            Config::parse_text("backspace-binding = control-h").backspace_binding,
            BackspaceBinding::ControlH
        );
        assert_eq!(
            Config::parse_text("delete_binding = ascii-del").delete_binding,
            DeleteBinding::AsciiDel
        );
        // Broadcast default.
        assert_eq!(
            Config::parse_text("broadcast-default = all").broadcast_default,
            BroadcastDefault::All
        );
        assert_eq!(
            Config::parse_text("broadcast_default = off").broadcast_default,
            BroadcastDefault::Off
        );
        // Custom URL handler.
        let c = Config::parse_text(
            "use-custom-url-handler = true\ncustom-url-handler = firefox-developer-edition",
        );
        assert!(c.use_custom_url_handler);
        assert_eq!(c.custom_url_handler, "firefox-developer-edition");
        // Inactive offset clamps.
        assert!(
            (Config::parse_text("inactive-color-offset = 0.5").inactive_color_offset - 0.5).abs()
                < 1e-6
        );
        assert!(
            (Config::parse_text("inactive_bg_color_offset = 999.0").inactive_bg_color_offset - 1.0)
                .abs()
                < 1e-6,
            "should clamp to 1.0 max"
        );
    }

    #[test]
    fn tab_ux_and_window_state_bools_parse() {
        // Drift guard for 8 bool config keys from
        // terminatorlib/config.py:75-97.
        let d = Config::default();
        assert!(d.close_button_on_tab);
        assert!(!d.new_tab_after_current_tab);
        assert!(!d.title_at_bottom);
        assert!(d.scroll_tabbar);
        assert!(!d.hide_on_lose_focus);
        assert!(!d.sticky);
        assert!(!d.hide_from_taskbar);
        // Each accepts kebab + underscore form. Probe via specific
        // field reads (Config doesn't derive PartialEq).
        assert!(!Config::parse_text("close-button-on-tab = false").close_button_on_tab);
        assert!(!Config::parse_text("close_button_on_tab = false").close_button_on_tab);
        assert!(Config::parse_text("new-tab-after-current-tab = true").new_tab_after_current_tab);
        assert!(Config::parse_text("new_tab_after_current_tab = true").new_tab_after_current_tab);
        assert!(Config::parse_text("title-at-bottom = true").title_at_bottom);
        assert!(Config::parse_text("title_at_bottom = true").title_at_bottom);
        assert!(Config::parse_text("scroll-tabbar = true").scroll_tabbar);
        assert!(Config::parse_text("scroll_tabbar = true").scroll_tabbar);
        assert!(Config::parse_text("hide-on-lose-focus = true").hide_on_lose_focus);
        assert!(Config::parse_text("hide_on_lose_focus = true").hide_on_lose_focus);
        assert!(Config::parse_text("hide-from-taskbar = true").hide_from_taskbar);
        assert!(Config::parse_text("hide_from_taskbar = true").hide_from_taskbar);
        // sticky is single-form (no underscore variant — it's
        // already a single word).
        assert!(Config::parse_text("sticky = true").sticky);
    }

    #[test]
    fn shell_exec_and_close_behavior_parse() {
        // Drift guard.
        let d = Config::default();
        assert!(!d.login_shell);
        assert_eq!(d.exit_action, ExitAction::CloseOnSuccess);
        assert_eq!(d.ask_before_closing, AskBeforeClosing::Busy);
        assert!(Config::parse_text("login-shell = true").login_shell);
        assert!(Config::parse_text("login_shell = true").login_shell);
        // The boolean field retains legacy spellings and adds auto.
        assert!(Config::default().shell_integration);
        assert!(Config::parse_text("shell-integration = auto").shell_integration);
        assert!(
            Config::parse_text("shell-integration = off\nshell-integration = auto")
                .shell_integration
        );
        assert!(Config::parse_text("shell_integration = AUTO").shell_integration);
        assert!(Config::detect_malformed_values("shell-integration = auto").is_empty());
        assert!(Config::detect_malformed_values("shell_integration = AUTO").is_empty());
        assert!(!Config::detect_malformed_values("shell-integration = maybe").is_empty());
        assert!(!Config::parse_text("shell-integration = off").shell_integration);
        assert!(!Config::parse_text("shell-integration = false").shell_integration);
        assert!(Config::parse_text("shell_integration = on").shell_integration);
        assert!(Config::parse_text("shell-integration = true").shell_integration);
        assert_eq!(
            Config::parse_text("exit-action = restart").exit_action,
            ExitAction::Restart
        );
        assert_eq!(
            Config::parse_text("exit-action = hold").exit_action,
            ExitAction::Hold
        );
        assert_eq!(
            Config::parse_text("exit_action = close").exit_action,
            ExitAction::Close
        );
        assert_eq!(
            Config::parse_text("ask-before-closing = always").ask_before_closing,
            AskBeforeClosing::Always
        );
        assert_eq!(
            Config::parse_text("ask_before_closing = never").ask_before_closing,
            AskBeforeClosing::Never
        );
        assert_eq!(
            Config::parse_text("exit-action = wat").exit_action,
            ExitAction::Close
        );
    }

    #[test]
    fn completion_and_window_material_defaults_and_overrides_round_trip() {
        let defaults = Config::default();
        assert_eq!(defaults.completion_overlay, CompletionOverlayMode::Auto);
        assert!(
            defaults.window_blur,
            "native material is enabled by default"
        );
        assert_eq!(default_background_opacity(true), 0.86);
        assert_eq!(default_background_opacity(false), 0.99);
        assert_eq!(defaults.background_opacity, DEFAULT_BACKGROUND_OPACITY);
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        assert_eq!(defaults.background_opacity, 0.99);
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        assert_eq!(
            defaults.background_opacity, 0.86,
            "native material remains visible by default"
        );

        let configured = Config::parse_text(
            "completion-overlay = off\nwindow-blur = off\nbackground-opacity = 1.0\n",
        );
        assert_eq!(configured.completion_overlay, CompletionOverlayMode::Off);
        assert!(!configured.window_blur);
        assert_eq!(configured.background_opacity, 1.0);

        let custom_material = Config::parse_text("window-blur = on\nbackground-opacity = 0.72\n");
        assert!(Config::detect_malformed_values("window-blur = on\n").is_empty());
        assert!(custom_material.window_blur);
        assert_eq!(custom_material.background_opacity, 0.72);
        assert!(
            Config::detect_malformed_values("completion-overlay = maybe\nwindow-blur = perhaps\n")
                .len()
                == 2
        );
    }

    /// `agent-server` defaults OFF and parses the
    /// three modes; a typo falls back to OFF (fail-safe — never silently
    /// enable a control surface). The `--check-config` validator pins the value
    /// set so a typo is reported, not silently defaulted.
    #[test]
    fn agent_server_defaults_off_and_parses() {
        assert_eq!(Config::default().agent_server, AgentServer::Off);
        assert!(!Config::default().agent_server.is_enabled());
        assert_eq!(
            Config::parse_text("agent-server = full").agent_server,
            AgentServer::Full
        );
        assert!(
            Config::parse_text("agent-server = full")
                .agent_server
                .allows_mutation()
        );
        assert_eq!(
            Config::parse_text("agent-server = read-only").agent_server,
            AgentServer::ReadOnly
        );
        assert!(
            !Config::parse_text("agent-server = read-only")
                .agent_server
                .allows_mutation(),
            "read-only must not permit mutation"
        );
        assert_eq!(
            Config::parse_text("agent_server = readonly").agent_server,
            AgentServer::ReadOnly
        );
        // Fail-safe: an unknown value never enables the server.
        assert_eq!(
            Config::parse_text("agent-server = yolo").agent_server,
            AgentServer::Off
        );
    }

    #[test]
    fn the_claude_code_integration_defaults_off_and_parses_in_both_spellings() {
        assert!(!Config::default().agent_display_claude_code);
        assert!(Config::BOOL_KEYS.contains(&"agent-display-claude-code"));
        assert!(Config::BOOL_KEYS.contains(&"agent_display_claude_code"));
        assert!(Config::parse_text("agent-display-claude-code = true").agent_display_claude_code);
        assert!(Config::parse_text("agent_display_claude_code = on").agent_display_claude_code);
        assert!(!Config::parse_text("agent-display-claude-code = maybe").agent_display_claude_code);
    }

    /// Kettle is added to a new pane's `PATH` unless that is turned off; a
    /// value it does not know is reported and leaves the default.
    #[test]
    fn kettle_is_added_to_the_path_unless_turned_off() {
        assert_eq!(Config::default().add_kettle_to_path, AddKettleToPath::Auto);
        for (text, want) in [
            ("add-kettle-to-path = off", AddKettleToPath::Off),
            ("add_kettle_to_path = No", AddKettleToPath::Off),
            ("add-kettle-to-path = auto", AddKettleToPath::Auto),
            ("add-kettle-to-path = maybe", AddKettleToPath::Auto),
        ] {
            assert_eq!(Config::parse_text(text).add_kettle_to_path, want, "{text}");
        }
        assert!(!Config::detect_malformed_values("add-kettle-to-path = maybe").is_empty());
        assert!(Config::detect_malformed_values("add-kettle-to-path = off").is_empty());
        let (_, unknown) = Config::parse_collect("add-kettle-to-path = off");
        assert!(unknown.is_empty(), "{unknown:?}");
    }

    #[test]
    fn media_open_mode_defaults_to_overlay_and_accepts_explicit_lane() {
        assert_eq!(Config::default().media_open_mode, MediaOpenMode::Overlay);
        for (text, expected) in [
            ("media-open-mode = lane", MediaOpenMode::Lane),
            ("media_open_mode = Overlay", MediaOpenMode::Overlay),
        ] {
            let (cfg, unknown) = Config::parse_collect(text);
            assert_eq!(cfg.media_open_mode, expected, "{text}");
            assert!(unknown.is_empty(), "{unknown:?}");
            assert!(Config::detect_malformed_values(text).is_empty());
        }
    }

    #[test]
    fn manual_preview_docs_match_the_configured_presentation() {
        assert_eq!(Config::default().media_open_mode, MediaOpenMode::Overlay);
        for (guide, required) in [
            (
                include_str!("../../../docs/CONFIG.md"),
                &[
                    "Type a label to render that file in the configured preview presentation",
                    "clipboard names using the configured preview presentation",
                    "Mermaid diagram on the clipboard using the configured preview presentation",
                ][..],
            ),
            (
                include_str!("../../../docs/AGENT.md"),
                &["opens in the configured preview presentation once it renders"][..],
            ),
        ] {
            let guide = guide.split_whitespace().collect::<Vec<_>>().join(" ");
            for &claim in required {
                assert!(guide.contains(claim), "missing preview guidance: {claim}");
            }
            for claim in [
                "The default viewer owns keyboard input",
                "Pin",
                "media-open-mode = lane",
                "An already open preview keeps its presentation",
            ] {
                assert!(guide.contains(claim), "missing preview guidance: {claim}");
            }
        }
    }

    /// Detected links are underlined on hover unless `link-underline =
    /// always` asks for the resting line back. A typo is reported and leaves
    /// the default.
    #[test]
    fn link_underline_defaults_to_hover_and_accepts_always() {
        assert_eq!(Config::default().link_underline, LinkUnderline::Hover);
        for (text, expected) in [
            ("link-underline = always", LinkUnderline::Always),
            ("link_underline = ALWAYS", LinkUnderline::Always),
            ("link-underline = Hover", LinkUnderline::Hover),
            (
                "link-underline = always\nlink-underline = hover",
                LinkUnderline::Hover,
            ),
        ] {
            let (cfg, unknown) = Config::parse_collect(text);
            assert_eq!(cfg.link_underline, expected, "{text}");
            assert!(unknown.is_empty(), "{text}: {unknown:?}");
            assert!(Config::detect_malformed_values(text).is_empty(), "{text}");
        }
        for typo in ["never", "on", "true", "hovered"] {
            let text = format!("link-underline = {typo}");
            assert_eq!(
                Config::detect_malformed_values(&text),
                [format!("link-underline = {typo:?}")],
                "{text}"
            );
            let (cfg, unknown) = Config::parse_collect(&text);
            assert!(unknown.is_empty(), "{text}: {unknown:?}");
            assert_eq!(cfg.link_underline, LinkUnderline::Hover, "{text}");
        }
        let text = "link-underline = always\nlink-underline = sometimes";
        assert_eq!(
            Config::parse_text(text).link_underline,
            LinkUnderline::Always,
            "an unknown value keeps the value before it"
        );
    }

    #[test]
    fn media_open_mode_reports_typos_and_keeps_the_default() {
        let text = "media-open-mode = full-screen";
        assert!(!Config::detect_malformed_values(text).is_empty());
        assert_eq!(
            Config::parse_text(text).media_open_mode,
            MediaOpenMode::Overlay
        );
    }

    #[test]
    fn the_preview_lane_opens_at_the_bottom_unless_set_to_the_right() {
        assert_eq!(Config::default().preview_lane_side, PreviewLaneSide::Bottom);
        assert_eq!(
            Config::parse_text("preview-lane-side = right").preview_lane_side,
            PreviewLaneSide::Right
        );
        assert_eq!(
            Config::parse_text("preview_lane_side = Bottom").preview_lane_side,
            PreviewLaneSide::Bottom
        );
        assert_eq!(
            Config::parse_text("preview-lane-side = left").preview_lane_side,
            PreviewLaneSide::Bottom
        );
        assert!(
            !Config::detect_malformed_values("preview-lane-side = left").is_empty(),
            "an unknown side is reported"
        );
        assert!(Config::detect_malformed_values("preview-lane-side = right").is_empty());
    }

    #[test]
    fn the_codex_integration_defaults_off_and_parses_in_both_spellings() {
        assert!(!Config::default().agent_display_codex);
        assert!(Config::BOOL_KEYS.contains(&"agent-display-codex"));
        assert!(Config::BOOL_KEYS.contains(&"agent_display_codex"));
        assert!(Config::parse_text("agent-display-codex = true").agent_display_codex);
        assert!(Config::parse_text("agent_display_codex = on").agent_display_codex);
        assert!(!Config::parse_text("agent-display-codex = maybe").agent_display_codex);
    }

    /// `agent-display` defaults off, parses as a boolean in both spellings,
    /// and combines with `agent-server` into the control policy.
    #[test]
    fn agy_previews_are_opt_in_and_accept_both_key_spellings() {
        assert!(!Config::default().agent_display_agy);
        assert!(Config::BOOL_KEYS.contains(&"agent-display-agy"));
        assert!(Config::parse_text("agent-display-agy = true").agent_display_agy);
        assert!(Config::parse_text("agent_display_agy = on").agent_display_agy);
        assert!(!Config::parse_text("agent-display-agy = maybe").agent_display_agy);
    }

    #[test]
    fn agent_display_defaults_off_and_feeds_the_policy() {
        use kettle_ctl::protocol::Capability;
        let default = Config::default();
        assert!(!default.agent_display);
        assert!(!default.ctl_policy().runs_server());
        assert!(Config::BOOL_KEYS.contains(&"agent-display"));
        assert!(Config::BOOL_KEYS.contains(&"agent_display"));
        let display = Config::parse_text("agent-display = true");
        assert!(display.agent_display);
        let policy = display.ctl_policy();
        assert!(policy.runs_server());
        assert!(policy.allows(Capability::Display));
        assert!(!policy.allows(Capability::Read));
        assert!(Config::parse_text("agent_display = on").agent_display);
        // A value that is not a boolean never turns display on.
        assert!(!Config::parse_text("agent-display = maybe").agent_display);
        assert_eq!(
            Config::parse_text("agent-server = read-only\nagent-display = yes").ctl_policy(),
            kettle_ctl::CtlPolicy::new(AgentServer::ReadOnly, true)
        );
    }

    /// Terminator parity: `cursor_bg_color` (the block) aliases
    /// `cursor-color` → theme.cursor; `cursor_fg_color` (the glyph under the
    /// cursor) → theme.cursor_text. Both spellings validate as colors.
    #[test]
    fn cursor_fg_bg_color_split() {
        let c = Config::parse_text("cursor-bg-color = #112233\ncursor-fg-color = #445566");
        assert_eq!(c.theme.cursor, crate::color::Rgb::new(0x11, 0x22, 0x33));
        assert_eq!(
            c.theme.cursor_text,
            crate::color::Rgb::new(0x44, 0x55, 0x66)
        );
        // Terminator snake_case spellings work too.
        let c = Config::parse_text("cursor_bg_color = #aabbcc\ncursor_fg_color = #ddeeff");
        assert_eq!(c.theme.cursor, crate::color::Rgb::new(0xaa, 0xbb, 0xcc));
        assert_eq!(
            c.theme.cursor_text,
            crate::color::Rgb::new(0xdd, 0xee, 0xff)
        );
        // Both validate clean; a bad value is diagnosed.
        assert!(Config::detect_malformed_values("cursor-fg-color = #445566\n").is_empty());
        assert_eq!(
            Config::detect_malformed_values("cursor-bg-color = nope\n").len(),
            1
        );
    }

    /// Accent resolution + Peacock (including multi-window support). Peacock
    /// (`auto`) is the DEFAULT now — seed 0 lands on the theme's signature
    /// accent (Mocha mauve), other seeds spread across the pool.
    /// `accent-color = theme` (or `off`/`none`) opts back into the static
    /// signature accent; an explicit hex / `--accent` wins over everything.
    #[test]
    fn accent_resolution_and_peacock() {
        let theme = Theme::default(); // Catppuccin Mocha, accent = mauve
        let mauve = crate::color::Rgb::new(0xcb, 0xa6, 0xf7);

        // Default config: Peacock ON, seed 0 → the pool's first entry, which
        // is the theme's signature accent (so a fresh home-dir window still
        // matches the app icon).
        let cfg = Config::default();
        assert!(cfg.accent_auto, "Peacock is the default");
        assert_eq!(cfg.resolved_accent(&theme), mauve);

        // `theme` / `off` / `none` opt out → static signature accent.
        for opt_out in ["theme", "off", "none"] {
            let cfg = Config::parse_text(&format!("accent-color = {opt_out}"));
            assert!(!cfg.accent_auto, "{opt_out} disables Peacock");
            assert!(cfg.accent_color.is_none());
            assert_eq!(cfg.resolved_accent(&theme), mauve);
            assert!(
                Config::detect_malformed_values(&format!("accent-color = {opt_out}\n")).is_empty(),
                "{opt_out} validates clean"
            );
        }

        // Explicit hex wins.
        let cfg = Config::parse_text("accent-color = #112233");
        assert!(!cfg.accent_auto);
        assert_eq!(
            cfg.resolved_accent(&theme),
            crate::color::Rgb::new(0x11, 0x22, 0x33)
        );

        // `auto` parses to the Peacock flag (not a color), validates clean.
        let cfg = Config::parse_text("accent-color = auto");
        assert!(cfg.accent_auto);
        assert!(cfg.accent_color.is_none());
        assert!(Config::detect_malformed_values("accent-color = auto\n").is_empty());

        // The public pool is deduped, non-empty, signature-first.
        let pool = crate::peacock_pool(&theme);
        assert!(!pool.is_empty());
        assert_eq!(pool[0], mauve, "signature accent leads the pool");
        let mut uniq = pool.clone();
        uniq.dedup();
        assert_eq!(uniq.len(), pool.len(), "pool has no duplicate hues");

        // Peacock is deterministic per seed and spreads across seeds.
        let mut cfg = Config::parse_text("accent-color = auto");
        cfg.accent_seed = 0;
        let a0 = cfg.resolved_accent(&theme);
        assert_eq!(cfg.resolved_accent(&theme), a0, "same seed → same accent");
        let mut colors: Vec<(u8, u8, u8)> = (0u64..8)
            .map(|s| {
                cfg.accent_seed = s;
                let c = cfg.resolved_accent(&theme);
                (c.r, c.g, c.b)
            })
            .collect();
        colors.sort_unstable();
        colors.dedup();
        assert!(colors.len() >= 6, "Peacock spreads seeds across hues");

        // An explicit hex still wins over auto.
        cfg.accent_color = Some(crate::color::Rgb::new(0x0a, 0x0b, 0x0c));
        assert_eq!(
            cfg.resolved_accent(&theme),
            crate::color::Rgb::new(0x0a, 0x0b, 0x0c)
        );
    }

    /// A DERIVED theme accent (no explicit `accent` line →
    /// snapshots `palette[4]` at parse time) follows a config-level
    /// `palette = 4=#hex` override; an EXPLICIT theme accent stays put.
    #[test]
    fn derived_accent_follows_palette4_override() {
        // A theme body without an `accent` line derives accent = palette[4].
        let t = Theme::parse("palette = 4=#336699");
        assert_eq!(t.accent, crate::color::Rgb::new(0x33, 0x66, 0x99));

        // Catppuccin Mocha's accent is EXPLICIT (mauve ≠ palette[4]) — a config
        // palette override must NOT hijack it. Explicitly load Mocha: the shipped
        // default is now TokyoNight Night, whose accent DERIVES from palette[4].
        let cfg = Config::parse_text("theme = Catppuccin Mocha\npalette = 4=#102030");
        let mauve = crate::color::Rgb::new(0xcb, 0xa6, 0xf7);
        assert_eq!(
            cfg.theme.palette[4],
            crate::color::Rgb::new(0x10, 0x20, 0x30)
        );
        assert_eq!(cfg.theme.accent, mauve, "explicit accent stays");

        // A derived accent follows the override through the REAL parse path.
        // Dracula has no `accent` line, so its accent derives from palette[4],
        // and the config-level palette override must carry it along rather
        // than leave the chrome accent on the theme's original palette[4].
        let cfg = Config::parse_text("theme = Dracula\npalette = 4=#102030");
        assert_eq!(
            cfg.theme.palette[4],
            crate::color::Rgb::new(0x10, 0x20, 0x30)
        );
        assert_eq!(
            cfg.theme.accent,
            crate::color::Rgb::new(0x10, 0x20, 0x30),
            "derived accent follows a palette[4] override"
        );
    }

    #[test]
    fn invert_search_and_env_strings_parse() {
        // Drift guard.
        let d = Config::default();
        assert!(!d.invert_search);
        assert_eq!(d.term, "xterm-256color");
        assert_eq!(d.colorterm, "truecolor");
        assert!(d.env.is_empty());
        assert!(Config::parse_text("invert-search = true").invert_search);
        assert!(Config::parse_text("invert_search = true").invert_search);
        assert_eq!(
            Config::parse_text("term = screen-256color").term,
            "screen-256color"
        );
        assert_eq!(Config::parse_text("colorterm = 24bit").colorterm, "24bit");
        assert_eq!(
            Config::parse_text("env = EDITOR=nvim\nenv = FOO=bar=baz\nenv = EMPTY=\n").env,
            vec![
                ("EDITOR".to_string(), "nvim".to_string()),
                ("FOO".to_string(), "bar=baz".to_string()),
                ("EMPTY".to_string(), String::new())
            ]
        );
        assert!(Config::parse_text("env = BAD-NAME=value").env.is_empty());
        // Empty value preserves the default (avoids breaking shells
        // that rely on a non-empty TERM).
        assert_eq!(Config::parse_text("term =").term, "xterm-256color");
    }

    #[test]
    fn mouse_and_paste_bools_parse() {
        // Drift guard: smart_copy defaults true (Terminator
        // default); others default false.
        let d = Config::default();
        assert!(!d.disable_mousewheel_zoom);
        assert!(!d.disable_mouse_paste);
        assert!(!d.putty_paste_style);
        assert!(d.smart_copy);
        assert!(Config::parse_text("disable-mousewheel-zoom = true").disable_mousewheel_zoom);
        assert!(Config::parse_text("disable_mousewheel_zoom = true").disable_mousewheel_zoom);
        assert!(Config::parse_text("disable-mouse-paste = true").disable_mouse_paste);
        assert!(Config::parse_text("disable_mouse_paste = true").disable_mouse_paste);
        for retired in [
            "clipboard-paste-protection = true",
            "clipboard_paste_protection = false",
        ] {
            assert!(Config::parse_collect(retired).1.is_empty(), "{retired}");
        }
        assert!(Config::parse_text("putty-paste-style = true").putty_paste_style);
        assert!(Config::parse_text("putty_paste_style = true").putty_paste_style);
        assert!(!Config::parse_text("smart-copy = false").smart_copy);
        assert!(!Config::parse_text("smart_copy = false").smart_copy);
    }

    #[test]
    fn tab_bar_position_terminator_aliases() {
        // Drift guard. Terminator's `tab_position` accepts
        // top/left/right/bottom/hidden; kettle maps them as:
        //   - top/bottom: native.
        //   - hidden: alias to `tab-bar = off`.
        //   - Left and Right retain their configured orientation and render as vertical strips.
        let hidden = Config::parse_text("tab-bar-position = hidden");
        assert_eq!(hidden.tab_bar, TabBarMode::Off);
        let left = Config::parse_text("tab-bar-position = left");
        assert_eq!(left.tab_bar_pos, TabBarPos::Left);
        let right = Config::parse_text("tab-bar-position = right");
        assert_eq!(right.tab_bar_pos, TabBarPos::Right);
        // detect_malformed_values must NOT flag any of the five
        // Terminator values — that's what guarantees Terminator
        // users can copy their config without --check-config errors.
        for value in &["top", "bottom", "hidden", "left", "right"] {
            let bad = Config::detect_malformed_values(&format!("tab-bar-position = {value}\n"));
            assert!(
                bad.iter().all(|b| !b.contains("tab-bar-position")),
                "value {value:?} flagged as malformed: {bad:?}"
            );
        }
        // A truly bogus value still gets flagged.
        let bad = Config::detect_malformed_values("tab-bar-position = sideways\n");
        assert!(bad.iter().any(|b| b.contains("tab-bar-position")));
    }

    /// The visual bell is a full-pane wash, so its peak is both a taste
    /// setting and an accessibility one. Pin the default (3 L*, the smallest
    /// step that still reads as a cue in a lit room), both spellings, the
    /// clamp, and that `0` is reachable. `0` means "no flash at all", so a
    /// clamp floor above zero would make the opt-out unexpressible.
    #[test]
    fn bell_flash_intensity_parses_clamps_and_allows_opting_out() {
        assert_eq!(Config::default().bell_flash_intensity, 0.03);
        assert_eq!(
            Config::parse_text("bell-flash-intensity = 0.25\n").bell_flash_intensity,
            0.25
        );
        assert_eq!(
            Config::parse_text("bell_flash_intensity = 0.25\n").bell_flash_intensity,
            0.25
        );
        assert_eq!(
            Config::parse_text("bell-flash-intensity = 0\n").bell_flash_intensity,
            0.0,
            "0 must survive the clamp so the flash can be turned off outright"
        );
        assert_eq!(
            Config::parse_text("bell-flash-intensity = 5\n").bell_flash_intensity,
            1.0
        );
        assert_eq!(
            Config::parse_text("bell-flash-intensity = -2\n").bell_flash_intensity,
            0.0
        );
        assert_eq!(
            Config::parse_text("bell-flash-intensity = nonsense\n").bell_flash_intensity,
            0.03,
            "an unparseable value must leave the default alone"
        );
    }

    #[test]
    fn cursor_blink_timeout_defaults_to_ten_seconds_and_clamps() {
        let d = Config::default();
        assert_eq!(d.cursor_blink_timeout, 10);
        assert_eq!(
            d.cursor_blink_timeout(),
            Some(std::time::Duration::from_secs(10))
        );
        let never = Config::parse_text("cursor-blink-timeout = 0");
        assert_eq!(never.cursor_blink_timeout(), None);
        assert_eq!(
            Config::parse_text("cursor-blink-timeout = 90").cursor_blink_timeout,
            90
        );
        assert_eq!(
            Config::parse_text("cursor-blink-timeout = 99999").cursor_blink_timeout,
            3600
        );
        // A value that does not parse keeps the default.
        assert_eq!(
            Config::parse_text("cursor-blink-timeout = soon").cursor_blink_timeout,
            10
        );
    }

    #[test]
    fn ux_backlog_config() {
        let d = Config::default();
        assert_eq!(d.unfocused_split_opacity, 0.7);
        assert_eq!(d.scrollbar, ScrollbarMode::Auto);
        assert_eq!(d.cursor_blink_interval, 530);
        assert!(d.copy_on_select);
        assert!(d.split_divider_color.is_none());
        assert!(d.focused_split_color.is_none());
        let c = Config::parse_text(
            "unfocused-split-opacity = 0.5\nscrollbar = always\n\
             split-divider-color = #ff8800\ncursor-blink-interval = 800\n\
             copy-on-select = false\n",
        );
        assert_eq!(c.unfocused_split_opacity, 0.5);
        assert_eq!(c.scrollbar, ScrollbarMode::Always);
        assert_eq!(c.split_divider_color, Some(Rgb::new(0xff, 0x88, 0x00)));
        // `focused-split-color` (canonical) + `split-divider-color-focused`
        // (alias) both populate the focused-pane border override.
        assert_eq!(
            Config::parse_text("focused-split-color = #00ff00").focused_split_color,
            Some(Rgb::new(0x00, 0xff, 0x00))
        );
        assert_eq!(
            Config::parse_text("split-divider-color-focused = #0088ff").focused_split_color,
            Some(Rgb::new(0x00, 0x88, 0xff))
        );
        assert_eq!(c.cursor_blink_interval, 800);
        assert!(!c.copy_on_select);
        // Clamping.
        assert_eq!(
            Config::parse_text("unfocused-split-opacity = 5").unfocused_split_opacity,
            1.0
        );
    }

    #[test]
    fn scroll_behavior_defaults_and_parse() {
        // Defaults match Alacritty's: keystroke yanks you to the bottom
        // (so typing into a scrolled-back history is never confusing),
        // output does not (a chatty background process won't tear you
        // away from the page you're reading).
        let d = Config::default();
        assert!(d.scroll_on_keystroke);
        assert!(!d.scroll_on_output);
        let c = Config::parse_text("scroll-on-keystroke = false\nscroll-on-output = true\n");
        assert!(!c.scroll_on_keystroke);
        assert!(c.scroll_on_output);
        // Alacritty's `scroll-on-input` alias is honored too.
        assert!(!Config::parse_text("scroll-on-input = false").scroll_on_keystroke);
    }

    /// The bare `padding-x`/`-y` spellings the diagnostic accepts must apply
    /// and not warn as unknown. Otherwise they pass `--check-config` yet do
    /// nothing.
    #[test]
    fn bare_padding_aliases_apply_and_are_known() {
        let (cfg, unknown) = Config::parse_collect("padding-x = 14\npadding-y = 5\n");
        assert_eq!(cfg.padding_x, 14.0);
        assert_eq!(cfg.padding_y, 5.0);
        assert!(
            unknown.is_empty(),
            "bare padding aliases must not be reported as unknown: {unknown:?}"
        );
    }

    /// A negative padding would widen the grid past the window; at `-1e30`
    /// it asked for `usize::MAX` columns. The parser keeps the default and
    /// the diagnostic reports the line.
    #[test]
    fn padding_refuses_negative_values() {
        for key in ["window-padding-x", "padding_y"] {
            for value in ["-1", "-1e30", "-0.5"] {
                let text = format!("{key} = {value}\n");
                let cfg = Config::parse_text(&text);
                assert_eq!(cfg.padding_x, Config::default().padding_x, "{text:?}");
                assert_eq!(cfg.padding_y, Config::default().padding_y, "{text:?}");
                assert_eq!(Config::detect_malformed_values(&text).len(), 1, "{text:?}");
            }
        }
        assert_eq!(Config::parse_text("padding-x = 0\n").padding_x, 0.0);
    }

    /// At 8 px the prompt sat close to the window edge. The default inset is
    /// 12 px on both axes (the Settings control writes one value to both),
    /// and the reference and example config say so.
    #[test]
    fn default_window_padding_is_a_generous_even_inset_and_documented() {
        let cfg = Config::default();
        assert_eq!((cfg.padding_x, cfg.padding_y), (12.0, 12.0));
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let reference = std::fs::read_to_string(root.join("docs/CONFIG.md")).expect("CONFIG.md");
        assert!(
            reference.lines().any(|line| line
                .starts_with("| `window-padding-x` / `window-padding-y` | float | `12` |")),
            "docs/CONFIG.md must document the 12 px padding default"
        );
        let example = std::fs::read_to_string(root.join("docs/kettle.example.config"))
            .expect("example config");
        for key in ["window-padding-x", "window-padding-y"] {
            assert!(
                example
                    .lines()
                    .any(|line| line.starts_with(&format!("# {key}"))
                        && line.trim_end().ends_with("= 12")),
                "docs/kettle.example.config must show {key} = 12"
            );
        }
    }

    /// macOS keeps the 13 px its terminals use. Linux, the BSDs and Windows
    /// size terminal text in points at 96 DPI (GNOME Terminal's 11 pt is about
    /// 14.7 px, Windows Terminal's 12 pt is 16 px), where 13 px read small, so
    /// they default to 14 px. Both values are checked on every host; the
    /// running target's is the one a config without `font-size` gets.
    #[test]
    fn default_font_size_follows_the_platform() {
        assert_eq!(default_font_size(true), 13.0);
        assert_eq!(default_font_size(false), 14.0);
        assert_eq!(
            DEFAULT_FONT_SIZE,
            default_font_size(cfg!(target_os = "macos"))
        );
        #[cfg(target_os = "macos")]
        assert_eq!(DEFAULT_FONT_SIZE, 13.0);
        #[cfg(not(target_os = "macos"))]
        assert_eq!(DEFAULT_FONT_SIZE, 14.0);
        assert_eq!(Config::default().font_size, DEFAULT_FONT_SIZE);
        assert_eq!(Config::parse_text("").font_size, DEFAULT_FONT_SIZE);
        assert_eq!(
            Config::parse_text("font-size = big\n").font_size,
            DEFAULT_FONT_SIZE,
            "a malformed size keeps the platform default"
        );
    }

    /// The reference and the example config state both defaults, so a reader
    /// on either platform finds the size they will get.
    #[test]
    fn default_font_size_is_documented_for_each_platform() {
        let (macos, other) = (default_font_size(true), default_font_size(false));
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let reference = std::fs::read_to_string(root.join("docs/CONFIG.md")).expect("CONFIG.md");
        let row = format!("| `font-size` | float | `{macos}` macOS; `{other}` elsewhere |");
        assert!(
            reference.lines().any(|line| line.starts_with(&row)),
            "docs/CONFIG.md must document both font-size defaults: {row}"
        );
        let example = std::fs::read_to_string(root.join("docs/kettle.example.config"))
            .expect("example config");
        let note = format!(
            "# Logical px. Defaults: {macos} on macOS; {other} on Linux, the BSDs and Windows."
        );
        assert!(
            example.lines().any(|line| line == note),
            "docs/kettle.example.config must state both font-size defaults: {note}"
        );
    }

    /// A NUL in a value would end the string a platform API reads: in a
    /// Windows environment block, `env = A=x\0KETTLE_PID=1` is two variables.
    /// No setting holds one, so the line is dropped and reported.
    #[test]
    fn a_line_with_a_nul_byte_is_dropped_and_reported() {
        for value in ["\0", "ok\0KETTLE_PID=1\0\0", "ok\0tail"] {
            let text = format!(
                "env = A={value}\nterm = {value}\ncolorterm = {value}\nshell = sh{value}\n"
            );
            let cfg = Config::parse_text(&text);
            assert!(cfg.env.is_empty(), "{text:?}");
            assert_eq!(cfg.term, Config::default().term);
            assert_eq!(cfg.colorterm, Config::default().colorterm);
            assert_eq!(cfg.shell, None);
            let bad = Config::detect_malformed_values(&text);
            assert_eq!(bad.len(), 4, "{bad:?}");
            assert!(
                bad.iter().all(|b| b.starts_with("contains a NUL byte")),
                "{bad:?}"
            );
        }
    }

    /// `accent_color` (snake_case) passes `detect_malformed_values`, so the
    /// apply arm must handle it too. Otherwise `accent_color = #ff8800` passes
    /// `--check-config`, warns "unknown key", and does nothing.
    #[test]
    fn accent_color_snake_case_applies_and_is_known() {
        let (cfg, unknown) = Config::parse_collect("accent_color = #ff8800\n");
        assert_eq!(
            cfg.accent_color,
            Some(Rgb {
                r: 0xff,
                g: 0x88,
                b: 0x00
            }),
            "snake_case accent_color must pin the explicit color"
        );
        assert!(!cfg.accent_auto, "an explicit hex disables Peacock auto");
        assert!(
            unknown.is_empty(),
            "accent_color (snake_case) must not be reported as unknown: {unknown:?}"
        );
    }

    /// A typo in the three background-image placement enums makes the renderer
    /// silently fall back, so `detect_malformed_values` must fail it in
    /// `--check-config` while every documented value (and snake_case alias)
    /// passes.
    #[test]
    fn background_image_placement_enum_typos_are_flagged() {
        let bad = Config::detect_malformed_values(
            "background-image-mode = tyle\n\
             background-image-align-horiz = lft\n\
             background-image-align-vert = botom\n",
        );
        assert_eq!(bad.len(), 3, "all three typos should be flagged: {bad:?}");
        assert!(bad.iter().any(|b| b.contains("background-image-mode")));
        assert!(
            bad.iter()
                .any(|b| b.contains("background-image-align-horiz"))
        );
        assert!(
            bad.iter()
                .any(|b| b.contains("background-image-align-vert"))
        );
        // Every documented value (and the snake_case key alias) passes cleanly.
        let ok = Config::detect_malformed_values(
            "background-image-mode = tile\n\
             background-image-mode = center\n\
             background-image-mode = scale\n\
             background-image-mode = stretch_and_fill\n\
             background_image_mode = TILE\n\
             background-image-align-horiz = left\n\
             background-image-align-horiz = center\n\
             background-image-align-horiz = right\n\
             background_image_align_horiz = RIGHT\n\
             background-image-align-vert = top\n\
             background-image-align-vert = middle\n\
             background-image-align-vert = bottom\n\
             background_image_align_vert = TOP\n",
        );
        assert!(ok.is_empty(), "all valid placement values: {ok:?}");
    }

    /// Accepting a value is a promise that it does something.
    ///
    /// The test above pins `TILE` and `RIGHT` as passing `--check-config`,
    /// because the validator lowercases before comparing. The renderer does
    /// not: it matches `cfg.background_image_mode.as_str()` against lowercase
    /// literals, so an accepted-but-uppercased value fell straight through to
    /// the default arm. `background_image_mode = Tile` was reported valid and
    /// then tiled nothing.
    ///
    /// Every spelling the validator accepts must therefore be STORED in the
    /// one spelling the renderer matches.
    #[test]
    fn an_accepted_placement_value_is_stored_in_the_spelling_the_renderer_matches() {
        for (key, canonical) in [
            (
                "background-image-mode",
                ["tile", "center", "scale", "stretch_and_fill"].as_slice(),
            ),
            (
                "background-image-align-horiz",
                ["left", "center", "right"].as_slice(),
            ),
            (
                "background-image-align-vert",
                ["top", "middle", "bottom"].as_slice(),
            ),
        ] {
            for value in canonical {
                for spelling in [
                    value.to_string(),
                    value.to_ascii_uppercase(),
                    // Leading capital — what a user actually types.
                    {
                        let mut c = value.chars();
                        match c.next() {
                            Some(f) => f.to_ascii_uppercase().to_string() + c.as_str(),
                            None => String::new(),
                        }
                    },
                ] {
                    let line = format!("{key} = {spelling}\n");
                    assert!(
                        Config::detect_malformed_values(&line).is_empty(),
                        "{line:?} must pass --check-config"
                    );
                    let cfg = Config::parse_text(&line);
                    let stored = match key {
                        "background-image-mode" => &cfg.background_image_mode,
                        "background-image-align-horiz" => &cfg.background_image_align_horiz,
                        _ => &cfg.background_image_align_vert,
                    };
                    assert_eq!(
                        stored, value,
                        "{spelling:?} passes the checker, so it must reach the \
                         renderer as {value:?} rather than falling through its \
                         match to the default"
                    );
                }
            }
        }
    }

    /// Everything a real Terminator config contains must ALSO pass
    /// `--check-config`, not merely apply.
    ///
    /// `a_real_terminator_config_imports` proves the values reach the Config,
    /// but it never calls `detect_malformed_values`. Reporting a working line,
    /// such as Terminator's colon palette, as malformed is its own bug, because
    /// it sends the user to fix a line that is already right.
    #[test]
    fn a_real_terminator_config_also_passes_the_checker() {
        let text = "scroll_on_keystroke = False
scroll_on_output = True
background_color = \"#1a1b26\"
foreground_color = '#c0caf5'
font = DejaVu Sans Mono 13
palette = \"#2e3436:#cc0000:#4e9a06:#c4a000:#3465a4:#75507b:#06989a:#d3d7cf\"
new_tab = <Control><Shift>y
split_horiz = <Control><Shift>j
";
        let bad = Config::detect_malformed_values(text);
        assert!(
            bad.is_empty(),
            "a config that imports correctly must not be reported malformed: {bad:?}"
        );

        // A 16-colour list is equally valid, and a wrong-length or
        // non-colour list must still be caught rather than blanket-accepted.
        let sixteen: Vec<String> = (0..16).map(|i| format!("#0000{i:02x}")).collect();
        assert!(
            Config::detect_malformed_values(&format!(
                "palette = {}
",
                sixteen.join(":")
            ))
            .is_empty(),
            "a 16-colour colon palette is valid"
        );
        assert!(
            !Config::detect_malformed_values(
                "palette = #2e3436:#cc0000:#4e9a06
"
            )
            .is_empty(),
            "a 3-colour list is not a palette and must still be flagged"
        );
        assert!(
            !Config::detect_malformed_values(
                "palette = #2e3436:nope:#4e9a06:#c4a000:#3465a4:#75507b:#06989a:#d3d7cf
"
            )
            .is_empty(),
            "a non-colour entry must still be flagged"
        );
    }

    /// Reverse-coverage guard. Every key name the `detect_malformed_values`
    /// validator recognizes must ALSO be recognized (applied, not
    /// warned-as-unknown) by `parse_collect`. Otherwise the key passes
    /// `--check-config` yet warns "unknown key" and does nothing.
    ///
    /// The detect arms are match-arm literals — not enumerable at runtime — so
    /// this list is hand-maintained. It mirrors at least every `_color` /
    /// snake_case alias and the three background-image placement keys, each fed
    /// a valid value; if a future edit teaches the validator a key the parser
    /// doesn't apply, this reds.
    #[test]
    fn every_validated_key_is_also_applied() {
        // (key, valid-value) pairs mirroring the detect_malformed_values arms.
        let cases: &[(&str, &str)] = &[
            // Color keys + their Terminator/snake_case aliases.
            ("background", "#101010"),
            ("foreground", "#fafafa"),
            ("background-color", "#101010"),
            ("background_color", "#101010"),
            ("foreground-color", "#fafafa"),
            ("foreground_color", "#fafafa"),
            ("cursor-color", "#ff0000"),
            ("cursor-bg-color", "#ff0000"),
            ("cursor_bg_color", "#ff0000"),
            ("cursor-fg-color", "#00ff00"),
            ("cursor_fg_color", "#00ff00"),
            ("selection-background", "#222222"),
            ("selection-foreground", "#eeeeee"),
            ("search-foreground", "#000000"),
            ("search-background", "#ffff00"),
            ("split-divider-color", "#333333"),
            ("focused-split-color", "#7aa2f7"),
            ("split-divider-color-focused", "#7aa2f7"),
            ("title-transmit-bg-color", "#112233"),
            ("title_transmit_bg_color", "#112233"),
            ("title-receive-bg-color", "#112233"),
            ("title_receive_bg_color", "#112233"),
            ("title-inactive-bg-color", "#112233"),
            ("title_inactive_bg_color", "#112233"),
            ("title-transmit-fg-color", "#445566"),
            ("title_transmit_fg_color", "#445566"),
            ("title-receive-fg-color", "#445566"),
            ("title_receive_fg_color", "#445566"),
            ("title-inactive-fg-color", "#445566"),
            ("title_inactive_fg_color", "#445566"),
            // Accent (snake_case must apply, not only validate).
            ("accent-color", "#ff8800"),
            ("accent_color", "#ff8800"),
            // Enum keys with snake_case aliases.
            ("background-type", "image"),
            ("background_type", "image"),
            ("text-renderer", "grid"),
            ("text_renderer", "grid"),
            ("macos-option-as-alt", "none"),
            ("macos_option_as_alt", "left"),
            ("macos-cursor-blink-layer", "false"),
            ("macos_cursor_blink_layer", "true"),
            ("modify-other-keys", "auto"),
            ("modify_other_keys", "always"),
            ("keybind-yield", "off"),
            ("keybind_yield", "off"),
            // The three background-image placement enums (+ snake_case).
            ("background-image-mode", "scale"),
            ("background_image_mode", "scale"),
            ("background-image-align-horiz", "right"),
            ("background_image_align_horiz", "right"),
            ("background-image-align-vert", "top"),
            ("background_image_align_vert", "top"),
            // Other snake_case-aliased keys validated by detect.
            ("theme-schedule", "sunrise/sunset"),
            ("theme_schedule", "sunrise/sunset"),
            ("ask-before-closing", "always"),
            ("ask_before_closing", "always"),
            ("light-theme", "TokyoNight"),
            ("light_theme", "TokyoNight"),
            ("dark-theme", "TokyoNight"),
            ("dark_theme", "TokyoNight"),
            ("theme-mode", "dark"),
            ("theme_mode", "dark"),
            ("cursor-shape", "block"),
            ("cursor_shape", "block"),
        ];
        for (key, val) in cases {
            // The validator must not flag the valid value...
            let malformed = Config::detect_malformed_values(&format!("{key} = {val}\n"));
            assert!(
                malformed.is_empty(),
                "validator flagged a valid `{key} = {val}`: {malformed:?}"
            );
            // ...and the parser must recognize (apply) the key, not warn unknown.
            let (_cfg, unknown) = Config::parse_collect(&format!("{key} = {val}\n"));
            assert!(
                unknown.is_empty(),
                "`{key}` is validated but parse_collect reports it unknown \
                 (validate-but-don't-apply drift): {unknown:?}"
            );
        }
    }

    #[test]
    fn named_runtime_themes_preserve_explicit_colors() {
        let cfg = Config::parse_text(
            "palette = 4=#123456\nbackground = #010203\nforeground = #040506\n\
             cursor-color = #070809\ncursor-fg-color = #ffffff\n\
             selection-background = #101112\nselection-foreground = #131415\n",
        );
        for name in ["TokyoNight Day", "TokyoNight Night"] {
            let theme = cfg.theme_by_name(name);
            assert_eq!(theme.palette[4], Rgb::parse("#123456").unwrap());
            assert_eq!(theme.accent, theme.palette[4]);
            assert_eq!(theme.background, Rgb::parse("#010203").unwrap());
            assert_eq!(theme.foreground, Rgb::parse("#040506").unwrap());
            assert_eq!(theme.cursor, Rgb::parse("#070809").unwrap());
            assert_eq!(theme.cursor_text, Rgb::parse("#ffffff").unwrap());
            assert_eq!(theme.selection_background, Rgb::parse("#101112").unwrap());
            assert_eq!(theme.selection_foreground, Rgb::parse("#131415").unwrap());
        }
    }

    #[test]
    fn explicit_color_overrides_survive_a_later_theme_line() {
        // Explicit single-color overrides are applied AFTER the theme, so each
        // one wins wherever the `theme =` line sits. If the theme overwrote
        // `cfg.theme.background` in place, `background = #ff0000` followed by
        // `theme = Dracula` would lose the red.
        let red = Rgb::parse("#ff0000").unwrap();
        let green = Rgb::parse("#00ff00").unwrap();
        let blue = Rgb::parse("#0000ff").unwrap();
        let yellow = Rgb::parse("#ffff00").unwrap();
        let cyan = Rgb::parse("#00ffff").unwrap();
        let magenta = Rgb::parse("#ff00ff").unwrap();

        // theme AFTER the color lines, the order an in-place apply would break.
        let cfg = Config::parse_text(
            "background = #ff0000\n\
             foreground = #00ff00\n\
             cursor-color = #0000ff\n\
             cursor-fg-color = #ffff00\n\
             selection-background = #00ffff\n\
             selection-foreground = #ff00ff\n\
             theme = Dracula\n",
        );
        assert_eq!(
            cfg.theme.background, red,
            "explicit bg must beat later theme"
        );
        assert_eq!(cfg.theme.foreground, green);
        assert_eq!(cfg.theme.cursor, blue);
        assert_eq!(cfg.theme.cursor_text, yellow);
        assert_eq!(cfg.theme.selection_background, cyan);
        assert_eq!(cfg.theme.selection_foreground, magenta);

        // theme BEFORE the color line — must stay correct too (symmetry).
        let cfg2 = Config::parse_text(
            "theme = Dracula\n\
             background = #ff0000\n\
             foreground = #00ff00\n\
             cursor-color = #0000ff\n\
             cursor-fg-color = #ffff00\n\
             selection-background = #00ffff\n\
             selection-foreground = #ff00ff\n",
        );
        assert_eq!(cfg2.theme.background, red);
        assert_eq!(cfg2.theme.foreground, green);
        assert_eq!(cfg2.theme.cursor, blue);
        assert_eq!(cfg2.theme.cursor_text, yellow);
        assert_eq!(cfg2.theme.selection_background, cyan);
        assert_eq!(cfg2.theme.selection_foreground, magenta);
    }

    #[test]
    fn theme_with_no_explicit_color_override_still_applies_its_palette() {
        // The order-independence fix must not break the plain case: a
        // `theme =` with no explicit single-color overrides still loads
        // the theme's own colors (we don't stash a default-None over them).
        let dracula = Theme::by_name("Dracula");
        let cfg = Config::parse_text("theme = Dracula\n");
        assert_eq!(cfg.theme.background, dracula.background);
        assert_eq!(cfg.theme.foreground, dracula.foreground);
        assert_eq!(cfg.theme.cursor, dracula.cursor);
        assert_eq!(cfg.theme.selection_background, dracula.selection_background);
    }

    #[test]
    fn trigger_detect_allows_regex_metachars_in_the_command_half() {
        // The trigger detect arm validates only the LHS
        // regex of `REGEX :: command`, mirroring the apply path. A valid
        // line whose COMMAND contains an unbalanced `[` must NOT be flagged
        // (the `[baz` is an argv token, not part of the pattern).
        let ok = Config::detect_malformed_values("trigger = foo :: grep bar[baz\n");
        assert!(
            ok.is_empty(),
            "command-half metachars must not flag the trigger: {ok:?}"
        );
        // A plain `trigger = REGEX` (no `::`) is still validated whole.
        let ok2 = Config::detect_malformed_values("trigger = error.*panic\n");
        assert!(ok2.is_empty(), "valid bare regex must pass: {ok2:?}");
    }

    #[test]
    fn trigger_detect_still_flags_an_invalid_pattern_half() {
        // The LHS regex is still validated, so an unbalanced `[` BEFORE the
        // `::` separator is flagged even though a command follows.
        let bad = Config::detect_malformed_values("trigger = [unclosed :: notify hi\n");
        assert_eq!(bad.len(), 1, "the invalid LHS regex must flag: {bad:?}");
        assert!(bad[0].contains("trigger"));
        // And a bare invalid regex (no command) is still flagged.
        let bad2 = Config::detect_malformed_values("trigger = [unclosed\n");
        assert_eq!(bad2.len(), 1, "bare invalid regex must flag: {bad2:?}");
    }

    #[test]
    fn detect_malformed_values_catches_typos_silently_swallowed_by_parse() {
        // For each of these, `parse_collect` skips the `if let Ok(v) =
        // parse()` arm and silently keeps the default, so the user would
        // think their setting took effect.
        let bad = Config::detect_malformed_values(
            "font-size = not_a_number\n\
             padding-x = 4px\n\
             background-opacity = high\n\
             scroll-multiplier = fast\n\
             cursor-blink-interval = forever\n\
             cursor-blink-timeout = -1\n\
             scrollback = lots\n\
             env = 1BAD=value\n\
             env = NO_SEPARATOR\n",
        );
        assert_eq!(bad.len(), 9, "all nine should be flagged: {bad:?}");
        assert!(bad.iter().any(|b| b.contains("font-size")));
        assert!(bad.iter().any(|b| b.contains("scrollback")));
        assert!(bad.iter().any(|b| b.contains("1BAD")));
        assert!(bad.iter().any(|b| b.contains("NO_SEPARATOR")));
        // Valid values pass cleanly.
        let ok = Config::detect_malformed_values(
            "font-size = 14\n\
             padding-x = 6.5\n\
             background-opacity = 0.8\n\
             scrollback = infinite\n\
             scrollback = 0\n\
             cursor-blink-interval = 800\n\
             env = EDITOR=nvim\n\
             env = EMPTY=\n",
        );
        assert!(ok.is_empty(), "all valid: {ok:?}");
        // Unknown keys aren't *malformed* — that's a separate diagnostic
        // (caught by `parse_collect`'s `unknown` Vec). detect_malformed
        // intentionally returns empty for them so the two lists don't
        // duplicate.
        assert!(Config::detect_malformed_values("totally-unknown = x").is_empty());
    }

    /// The bool-key diagnostic must cover the WHOLE bool-key set. Round-trip
    /// every `BOOL_KEYS` entry (each must flag a bad value) so the list stays
    /// correctly wired, and spot-check a few bool-key typos plus the enum keys.
    #[test]
    fn bool_and_enum_typos_are_all_flagged() {
        // Every listed bool key flags a non-bool value, and accepts a good one.
        for &k in Config::BOOL_KEYS {
            let bad = Config::detect_malformed_values(&format!("{k} = notabool\n"));
            assert!(
                bad.iter().any(|m| m.contains(k)),
                "bool key {k:?} not flagged on a bad value"
            );
            let ok = Config::detect_malformed_values(&format!("{k} = true\n"));
            assert!(
                ok.is_empty(),
                "bool key {k:?} rejected a valid `true`: {ok:?}"
            );
        }
        // A typo in a single bool key flags exactly once.
        for line in [
            "borderless = treu",
            "login-shell = yse",
            "sticky = nope",
            "always-on-top = 1ish",
            "geometry-hinting = maybe",
        ] {
            let bad = Config::detect_malformed_values(&format!("{line}\n"));
            assert_eq!(bad.len(), 1, "{line:?} should be flagged once: {bad:?}");
        }
        // Enum and window-geometry keys must not fall through to `_ => true`.
        assert_eq!(Config::detect_malformed_values("focus = sloopy\n").len(), 1);
        assert!(Config::detect_malformed_values("focus = sloppy\n").is_empty());
        assert_eq!(
            Config::detect_malformed_values("window-state = maximze\n").len(),
            1
        );
        assert!(Config::detect_malformed_values("window-state = maximize\n").is_empty());
        assert_eq!(
            Config::detect_malformed_values("window-width = 9999\n").len(),
            1
        );
        assert_eq!(
            Config::detect_malformed_values("window-height = 4\n").len(),
            1
        );
        assert!(Config::detect_malformed_values("window-position-x = -1920\n").is_empty());
        assert!(Config::detect_malformed_values("window-position-y = 80\n").is_empty());
        assert_eq!(
            Config::detect_malformed_values("window-position-x = left\n").len(),
            1
        );
        // case-sensitive accepts named modes AND the Terminator bool form.
        assert!(Config::detect_malformed_values("case-sensitive = smart\n").is_empty());
        assert!(Config::detect_malformed_values("case-sensitive = true\n").is_empty());
        assert_eq!(
            Config::detect_malformed_values("case-sensitive = ya\n").len(),
            1
        );
        // More enum keys that silently default on a typo. Each documented
        // value passes; each typo flags exactly once.
        for (good, bad) in [
            ("exit-action = restart", "exit-action = clse"),
            (
                "backspace-binding = control-h",
                "backspace-binding = ctrl_x",
            ),
            ("delete-binding = escape-sequence", "delete-binding = esc"),
            ("broadcast-default = all", "broadcast-default = evrywhere"),
            ("theme-mode = auto", "theme-mode = atuo"),
            ("background-type = image", "background-type = imag"),
            ("lua-sandbox = trusted", "lua-sandbox = trused"),
            ("status-bar = bottom", "status-bar = botom"),
            // theme-schedule + ask-before-closing diagnostic gaps.
            ("ask-before-closing = always", "ask-before-closing = alwyas"),
            (
                "theme-schedule = 18:00 dark, 06:00 light",
                "theme-schedule = 18:00 drak, 06:00 light",
            ),
        ] {
            assert!(
                Config::detect_malformed_values(&format!("{good}\n")).is_empty(),
                "valid {good:?} should pass"
            );
            assert_eq!(
                Config::detect_malformed_values(&format!("{bad}\n")).len(),
                1,
                "{bad:?} should flag once"
            );
        }
        // Color + theme-role keys.
        assert!(Config::detect_malformed_values("accent-color = #ff8800\n").is_empty());
        assert_eq!(
            Config::detect_malformed_values("accent-color = nope\n").len(),
            1
        );
        assert!(Config::detect_malformed_values("title-transmit-bg-color = #c80003\n").is_empty());
        assert_eq!(
            Config::detect_malformed_values("dark-theme = NotARealTheme\n").len(),
            1
        );
        // Clamped/range-checked numerics — an in-range value passes;
        // an out-of-range one (which the runtime silently clamps/discards) is
        // flagged exactly once. Bounds mirror parse_collect.
        for (good, bad) in [
            ("handle-size = 12", "handle-size = 9000"),
            ("tab-bar-width = 200", "tab-bar-width = 5"),
            ("background-darkness = 0.4", "background-darkness = 2.0"),
            ("cell-height = 1.2", "cell-height = 9.0"),
            ("cell-width = 1.0", "cell-width = 0.1"),
            ("inactive-color-offset = 0.5", "inactive-color-offset = 3.0"),
            (
                "inactive-bg-color-offset = 0.5",
                "inactive-bg-color-offset = -1.0",
            ),
            ("theme-schedule-lat = 47.6", "theme-schedule-lat = 200"),
            ("theme-schedule-long = -122.3", "theme-schedule-long = 999"),
        ] {
            assert!(
                Config::detect_malformed_values(&format!("{good}\n")).is_empty(),
                "valid {good:?} should pass"
            );
            assert_eq!(
                Config::detect_malformed_values(&format!("{bad}\n")).len(),
                1,
                "out-of-range {bad:?} should flag once"
            );
        }
    }

    #[test]
    fn load_from_with_diagnostics_surfaces_both_unknown_and_malformed() {
        // Contract: a reload via `Action::ReloadConfig` must tell the user
        // when a typo wasn't applied. The diagnostics variant returns both
        // unknown keys and malformed values so chrome callers can render
        // them (the public log path wraps it).
        let dir = tempdir_for("load-from-diag");
        let path = dir.join("kettle.conf");
        let mut file = kettle_state::create_private_file_new(&path).expect("private config file");
        std::io::Write::write_all(
            &mut file,
            "font-size = wrong\n\
             totally-not-a-key = whatever\n\
             theme = TokyoNight Night\n\
             font-family Jetbrains Mono\n"
                .as_bytes(),
        )
        .expect("write");
        drop(file);
        let (cfg, unknown, malformed) = Config::load_from_with_diagnostics(&path);
        // Cfg parsed cleanly past the typos (`theme` set, others defaulted).
        assert_eq!(cfg.theme_name, "TokyoNight Night");
        // Unknown keys: `totally-not-a-key`.
        assert!(
            unknown.iter().any(|k| k == "totally-not-a-key"),
            "unknown: {unknown:?}"
        );
        // Malformed: bad `font-size` value AND the missing-= line.
        assert!(
            malformed.iter().any(|m| m.contains("font-size")),
            "malformed: {malformed:?}"
        );
        assert!(
            malformed
                .iter()
                .any(|m| m.contains("missing `=` separator")),
            "malformed: {malformed:?}"
        );
    }

    /// Drift guard: an oversized config file (swap-attack
    /// scenario; out of strict SECURITY.md scope but defense-in-depth)
    /// must be refused by the bounded `read_config_bytes` reader rather
    /// than read into RAM. Asserts the 1 MiB cap is enforced and the
    /// function falls through to Config::default() rather than allocating.
    #[test]
    fn load_from_with_diagnostics_rejects_oversize_config() {
        let dir = tempdir_for("load-from-diag-oversize");
        let path = dir.join("kettle.conf");
        // Write a 2 MiB file (1 MiB over the cap). Content is
        // valid-looking config lines so the test verifies the size
        // gate fires BEFORE any parsing happens — even a perfectly
        // legitimate config payload past the cap is refused.
        let line = "font-size = 14\n";
        let copies = (2 * 1024 * 1024) / line.len() + 1;
        let oversize: String = line.repeat(copies);
        let mut file = kettle_state::create_private_file_new(&path).expect("private config file");
        std::io::Write::write_all(&mut file, oversize.as_bytes()).expect("write oversize config");
        drop(file);
        let (cfg, unknown, malformed) = Config::load_from_with_diagnostics(&path);
        // Defaults returned; no parsing happened.
        let default_cfg = Config::default();
        assert_eq!(cfg.font_size, default_cfg.font_size);
        assert!(unknown.is_empty(), "no diagnostics past the cap");
        assert!(malformed.is_empty(), "no diagnostics past the cap");
        let error = Config::read_from_with_diagnostics(&path)
            .err()
            .expect("the single-read API must retain the typed read failure");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("cap"));
    }

    /// The primary startup/reload load path (`load_from_with_diagnostics`,
    /// via `load_from`/`load()`) must go through the same hardened
    /// `read_config_bytes` reader as the edit path, not a bare
    /// `std::fs::read`. A non-regular file at the resolved config path
    /// (directory, FIFO, device node, ...) must be refused rather than
    /// blocking or streaming unbounded, and must fall through to
    /// `Config::default()` exactly like a missing file — never panic or
    /// hang the caller (every real caller in `kettle`/`kettle-ui` guards
    /// with `.exists()` first, but the guard and the read are two
    /// separate syscalls, so a TOCTOU swap for a special file must still
    /// be handled safely here).
    #[test]
    fn load_from_with_diagnostics_rejects_non_regular_config_path() {
        let dir = tempdir_for("load-from-diag-non-regular");
        // Use the directory itself as the "config path": a directory is
        // the one non-regular-file shape that's trivially constructible
        // on every platform (FIFOs are Unix-only; see the symlink-specific
        // test below for Unix's other special-file guard).
        let path = dir.join("not-a-file");
        std::fs::create_dir(&path).expect("non-regular config fixture");
        let (cfg, unknown, malformed) = Config::load_from_with_diagnostics(&path);
        let default_cfg = Config::default();
        assert_eq!(cfg.font_size, default_cfg.font_size);
        assert!(unknown.is_empty(), "no diagnostics for a refused path");
        assert!(malformed.is_empty(), "no diagnostics for a refused path");
        let error = Config::read_from_with_diagnostics(&path)
            .err()
            .expect("the single-read API must reject a non-regular path");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    }

    // NB: startup config loading deliberately DOES follow a symlink to its
    // regular-file target (dotfile managers rely on it, and the write path
    // already does) — see `startup_load_follows_symlinked_config_to_regular_target`.
    // The `O_NOFOLLOW` hardening lives one layer down in `read_config_bytes`
    // / `ConfigDocument::read`, guarded by
    // `config_reads_reject_symlinks_and_external_symlink_replacements`.

    #[test]
    fn detect_malformed_values_skips_empty_values() {
        // Empty values are documented as "reset to default" in parse.rs
        // and are honored by parse_collect. The diagnostic skips the per-key
        // check for empty values so it agrees with the runtime instead of
        // flagging `theme =` as malformed.
        let ok = Config::detect_malformed_values(
            "theme =\n\
             font-family =\n\
             cursor-style =\n\
             cursor-style-blink =\n\
             bell =\n\
             scrollbar =\n\
             font-size =\n\
             background-opacity =\n",
        );
        assert!(ok.is_empty(), "empty values should never flag: {ok:?}");
        // Whitespace-only also counts as empty.
        let ok = Config::detect_malformed_values("theme =    \n");
        assert!(
            ok.is_empty(),
            "whitespace-only value should not flag: {ok:?}"
        );
        // Real typos with non-empty values still flag (regression
        // guard — empty skip mustn't swallow
        // typos).
        let bad = Config::detect_malformed_values("theme = NoSuchTheme\n");
        assert_eq!(bad.len(), 1, "unknown theme still flagged: {bad:?}");
    }

    #[test]
    fn detect_malformed_values_strips_bom_before_scanning() {
        // `detect_malformed_values` strips a leading BOM, mirroring
        // parse::parse, so a missing-`=` typo on the first line doesn't
        // echo an invisible BOM character in the user-facing diagnostic.
        let bad = Config::detect_malformed_values("\u{feff}font-family\n");
        assert_eq!(bad.len(), 1);
        // The flagged line should NOT contain the BOM character.
        assert!(
            !bad[0].contains('\u{feff}'),
            "diagnostic should be BOM-free: {bad:?}"
        );
        assert!(bad[0].contains("font-family"));
        // A clean BOM-prefixed config (with a valid first line) is
        // not flagged at all.
        let ok = Config::detect_malformed_values("\u{feff}font-family = Hack\n");
        assert!(ok.is_empty(), "valid BOM-prefixed config: {ok:?}");
        // Only the one BOM goes: the loader reads a second one as part of
        // the key, an unknown one, so its value is not checked as a font
        // size's. A reload notifies on these values and lists the loader's.
        let text = "\u{feff}\u{feff}font-size = bogus\n";
        assert_eq!(Config::detect_malformed_values(text), Vec::<String>::new());
        assert_eq!(
            Config::parse_collect(text).1,
            ["\u{feff}font-size".to_owned()]
        );
        assert_eq!(
            Config::detect_malformed_values("\u{feff}font-size = bogus\n").len(),
            1
        );
    }

    #[test]
    fn detect_malformed_values_flags_lines_missing_equals() {
        // parse.rs silently skips any non-comment, non-empty line without
        // `=`, so a typo like `font-family Jetbrains Mono` (forgot the `=`)
        // is a no-op. The diagnostic must surface it.
        let bad = Config::detect_malformed_values(
            "font-family\n\
             font-size 13\n\
             theme = TokyoNight Night\n\
             scrollback 5000\n",
        );
        // Three offenders: the two `=`-less lines plus the standalone
        // `font-family` (also no `=`). The `theme =` line is fine.
        assert_eq!(bad.len(), 3, "three missing-= lines: {bad:?}");
        assert!(bad.iter().all(|b| b.contains("missing `=` separator")));
        assert!(bad.iter().any(|b| b.contains("font-family")));
        assert!(bad.iter().any(|b| b.contains("font-size 13")));
        assert!(bad.iter().any(|b| b.contains("scrollback 5000")));
        // Comments and blanks are not flagged.
        let ok = Config::detect_malformed_values(
            "# this is a comment line\n\
             \n\
             font-family = JetBrainsMono\n",
        );
        assert!(
            ok.is_empty(),
            "comments and blanks are not malformed: {ok:?}"
        );
    }

    #[test]
    fn detect_malformed_values_flags_empty_keys() {
        for (text, malformed, font_size) in [
            ("= 14", "= 14", Config::default().font_size),
            ("   =   ", "=", Config::default().font_size),
            ("=", "=", Config::default().font_size),
            (
                "# = comment\n\n= 14\nfont-size = 20\nbackground = \"#123456\"\n",
                "= 14",
                20.0,
            ),
        ] {
            assert_eq!(
                Config::detect_malformed_values(text),
                [format!("missing key: {malformed:?}")],
                "{text:?}"
            );
            let (cfg, unknown) = Config::parse_collect(text);
            assert!(unknown.is_empty(), "{unknown:?}");
            assert_eq!(cfg.font_size, font_size);
        }
        assert_eq!(
            Config::detect_malformed_values("= \"#value\""),
            ["missing key: \"= \\\"#value\\\"\""]
        );
        assert_eq!(
            Config::detect_malformed_values("= \0"),
            ["contains a NUL byte: \"= \\0\""]
        );
    }

    #[test]
    fn detect_malformed_values_catches_bad_font_feature_and_ssh_host() {
        // `font-feature` silently drops bad tokens (the parser returns
        // None and the apply loop just skips). A comma-list with one
        // bad entry leaves the user with a partly-applied set and no
        // warning. Now flagged.
        let bad = Config::detect_malformed_values(
            "font-feature = liga,!@#,calt\n\
             font-feature = no-such-tag-too-long\n\
             ssh-host = box-with-no-equals\n\
             ssh-host = =empty-name\n\
             ssh-host = empty-target=\n",
        );
        assert_eq!(
            bad.len(),
            5,
            "all five bad lines should be flagged: {bad:?}"
        );
        assert!(
            bad.iter()
                .any(|b| b.contains("font-feature") && b.contains("!@#"))
        );
        assert!(
            bad.iter()
                .any(|b| b.contains("ssh-host") && b.contains("no-equals"))
        );
        // Valid `font-feature` syntaxes (plain, +/-, on/off, =N) and
        // `ssh-host` lines pass cleanly.
        let ok = Config::detect_malformed_values(
            "font-feature = liga\n\
             font-feature = -calt\n\
             font-feature = +ss01\n\
             font-feature = cv01=2\n\
             font-feature = zero on,ss05 3\n\
             ssh-host = box=me@example.com\n\
             ssh-host = gpu=root@10.0.0.2\n",
        );
        assert!(ok.is_empty(), "all valid: {ok:?}");
    }

    #[test]
    fn detect_malformed_values_catches_unknown_enum_values() {
        // Each enum config has an `_ => Default` arm — a typo silently
        // falls back to the default. Now flagged for every documented
        // enum key.
        let bad = Config::detect_malformed_values(
            "cursor-style = wibble\n\
             bell = loud\n\
             osc52 = sometimes\n\
             clipboard = maybe\n\
             tab-bar = sticky\n\
             tab-bar-position = side\n\
             scrollbar = occasionally\n",
        );
        assert_eq!(
            bad.len(),
            7,
            "all seven bad enum values should be flagged: {bad:?}"
        );
        assert!(bad.iter().any(|b| b.contains("cursor-style")));
        assert!(bad.iter().any(|b| b.contains("tab-bar-position")));
        // Every documented variant (and alias) passes cleanly.
        let ok = Config::detect_malformed_values(
            "cursor-style = block\n\
             cursor-style = underline\n\
             cursor-style = bar\n\
             bell = off\n\
             bell = none\n\
             bell = false\n\
             bell = visual\n\
             bell = flash\n\
             bell = attention\n\
             bell = urgent\n\
             bell = both\n\
             osc52 = off\n\
             osc52 = none\n\
             osc52 = paste\n\
             osc52 = read\n\
             osc52 = both\n\
             osc52 = all\n\
             osc52 = true\n\
             osc52 = copy\n\
             clipboard = off\n\
             tab-bar = auto\n\
             tab-bar = always\n\
             tab-bar = off\n\
             tab-bar-position = top\n\
             tab-bar-position = bottom\n\
             scrollbar = never\n\
             scrollbar = auto\n\
             scrollbar = always\n",
        );
        assert!(ok.is_empty(), "all valid enum variants: {ok:?}");
    }

    #[test]
    fn detect_malformed_values_catches_unknown_theme_name() {
        let bad = Config::detect_malformed_values(
            "theme = NonExistentTheme\n\
             theme = also fake\n",
        );
        assert_eq!(bad.len(), 2, "both unknown themes flagged: {bad:?}");
        assert!(bad.iter().any(|b| b.contains("NonExistentTheme")));
        // Bundled themes match case-insensitively.
        let ok = Config::detect_malformed_values(
            "theme = TokyoNight Night\n\
             theme = tokyonight night\n\
             theme = Dracula\n",
        );
        assert!(ok.is_empty(), "all valid: {ok:?}");
    }

    #[test]
    fn detect_malformed_values_catches_bad_keybind_lines() {
        // `apply_keybind` silently drops a line with a bad trigger or an
        // unknown action (`ctrl+shift+typo=copy`,
        // `ctrl+shift+a=garbage_action`), so `--check-config` flags it to
        // show the user which line was dropped.
        let bad = Config::detect_malformed_values(
            "keybind = ctrl+shift+nope=copy\n\
             keybind = ctrl+shift+a=garbage_action\n\
             keybind = no_separator_at_all\n",
        );
        assert_eq!(
            bad.len(),
            3,
            "all three bad keybinds should be flagged: {bad:?}"
        );
        assert!(bad.iter().any(|b| b.contains("ctrl+shift+nope")));
        assert!(bad.iter().any(|b| b.contains("garbage_action")));
        // Valid keybinds — including aliases, `goto_tab:N` parametric,
        // and the unbind sentinels (`unbind` / `none` / `null` /
        // `false` / empty action means "remove this default") — pass
        // cleanly.
        let ok = Config::detect_malformed_values(
            "keybind = ctrl+shift+c=copy\n\
             keybind = alt+5=goto_tab:5\n\
             keybind = f11=toggle_fullscreen\n\
             keybind = ctrl+shift+o=split_horiz\n\
             keybind = ctrl+shift+c=unbind\n\
             keybind = ctrl+shift+v=none\n\
             keybind = ctrl+shift+w=\n",
        );
        assert!(ok.is_empty(), "all valid: {ok:?}");
    }

    #[test]
    fn enum_keys_are_case_insensitive() {
        // Enum keys lowercase the value before matching, so `bell = OFF`
        // means Off instead of falling into the catchall (BellMode::Both).
        // The diagnostic agrees.

        // bell: uppercase OFF maps to Off, not the catchall Both.
        let c = Config::parse_text("bell = OFF");
        assert_eq!(c.bell, BellMode::Off);
        let c = Config::parse_text("bell = Visual");
        assert_eq!(c.bell, BellMode::Visual);

        // osc52
        let c = Config::parse_text("osc52 = NONE");
        assert_eq!(c.osc52, Osc52::Off);
        let c = Config::parse_text("osc52 = Both");
        assert_eq!(c.osc52, Osc52::Both);

        // tab-bar
        let c = Config::parse_text("tab-bar = OFF");
        assert_eq!(c.tab_bar, TabBarMode::Off);
        let c = Config::parse_text("tab-bar = Auto");
        assert_eq!(c.tab_bar, TabBarMode::Auto);

        // tab-bar-position
        let c = Config::parse_text("tab-bar-position = BOTTOM");
        assert_eq!(c.tab_bar_pos, TabBarPos::Bottom);

        // scrollbar
        let c = Config::parse_text("scrollbar = NEVER");
        assert_eq!(c.scrollbar, ScrollbarMode::Never);
        let c = Config::parse_text("scrollbar = Always");
        assert_eq!(c.scrollbar, ScrollbarMode::Always);

        // cursor-style (the `beam` alias for `bar` works with any case too).
        let c = Config::parse_text("cursor-style = Underline");
        assert_eq!(c.cursor_style, CursorStyle::Underline);
        let c = Config::parse_text("cursor-style = BEAM");
        assert_eq!(c.cursor_style, CursorStyle::Bar);

        // --check-config no longer flags the case-variant spellings.
        let ok = Config::detect_malformed_values(
            "bell = OFF\n\
             osc52 = NONE\n\
             tab-bar = OFF\n\
             tab-bar-position = BOTTOM\n\
             scrollbar = NEVER\n\
             cursor-style = BEAM\n",
        );
        assert!(ok.is_empty(), "case variants should not flag: {ok:?}");
    }

    #[test]
    fn cursor_style_accepts_beam_as_alacritty_alias_for_bar() {
        // A user copying their Alacritty config writes
        // `cursor-style = beam`. `beam` is an explicit alias for `bar`
        // (the same vertical-stroke cursor), so it must not fall into the
        // Block catchall or be flagged by --check-config.
        let c = Config::parse_text("cursor-style = beam");
        assert_eq!(c.cursor_style, CursorStyle::Bar);
        // `bar` still works (regression guard).
        let c = Config::parse_text("cursor-style = bar");
        assert_eq!(c.cursor_style, CursorStyle::Bar);
        // The other two values are unchanged.
        let c = Config::parse_text("cursor-style = underline");
        assert_eq!(c.cursor_style, CursorStyle::Underline);
        let c = Config::parse_text("cursor-style = block");
        assert_eq!(c.cursor_style, CursorStyle::Block);
        // `beam` no longer flagged by --check-config.
        let bad = Config::detect_malformed_values("cursor-style = beam\n");
        assert!(bad.is_empty(), "beam should now be accepted: {bad:?}");
        // Real typos still flag.
        let bad = Config::detect_malformed_values("cursor-style = bream\n");
        assert_eq!(bad.len(), 1);
    }

    #[test]
    fn bool_keys_accept_yes_no_off_on_0_1_aliases() {
        // Every bool key accepts the standard aliases on both sides.
        // Comparing against a literal "false" alone would make
        // `cursor-style-blink = no` silently mean `true`.
        let truthy = ["true", "TRUE", "yes", "YES", "on", "1", "enabled", "y"];
        let falsy = ["false", "FALSE", "no", "off", "0", "disabled", "n"];
        for v in truthy {
            let c = Config::parse_text(&format!("cursor-style-blink = {v}"));
            assert!(c.cursor_blink, "{v:?} should mean true; got false");
        }
        for v in falsy {
            let c = Config::parse_text(&format!("cursor-style-blink = {v}"));
            assert!(!c.cursor_blink, "{v:?} should mean false; got true");
        }
        // Unrecognized: keep the default (cursor_blink = true) rather
        // than forcing true on every garbage value.
        let c = Config::parse_text("cursor-style-blink = wat");
        assert!(c.cursor_blink, "default (true) preserved on unrecognized");
        // And `--check-config` surfaces the typo:
        let bad = Config::detect_malformed_values("cursor-style-blink = wat\n");
        assert_eq!(bad.len(), 1);
        assert!(bad[0].contains("cursor-style-blink"));

        // Quick spot-check that all five bool keys route through
        // parse_bool — set each to "off" and confirm.
        let c = Config::parse_text(
            "copy-on-select = off\n\
             scroll-on-keystroke = off\n\
             scroll-on-output = off\n\
             mouse-hide-while-typing = off\n\
             cursor-style-blink = off\n",
        );
        assert!(!c.copy_on_select);
        assert!(!c.scroll_on_keystroke);
        assert!(!c.scroll_on_output);
        assert!(!c.mouse_hide_while_typing);
        assert!(!c.cursor_blink);
    }

    #[test]
    fn record_retention_keys_parse_and_reject_zero() {
        let c = Config::parse_text(
            "record-max-bytes = 64MiB\n\
             record-max-files = 20\n\
             record-max-directory-bytes = 1GiB\n",
        );
        assert_eq!(c.record_max_bytes, Some(64 * 1024 * 1024));
        assert_eq!(c.record_max_files, Some(20));
        assert_eq!(c.record_max_directory_bytes, Some(1024 * 1024 * 1024));

        // Unset stays None so kettle-core's default applies.
        let c = Config::parse_text("record = on");
        assert_eq!(c.record_max_bytes, None);
        assert_eq!(c.record_max_files, None);
        assert_eq!(c.record_max_directory_bytes, None);

        // A budget under the floor would stop every recording from starting.
        let c = Config::parse_text("record-max-bytes = 512");
        assert_eq!(c.record_max_bytes, None, "under MIN_RECORD_BYTES");
        let bad = Config::detect_malformed_values("record-max-bytes = 512\n");
        assert_eq!(bad.len(), 1, "and the diagnostic agrees: {bad:?}");

        // A bare `500` from someone who meant 500 MB would otherwise delete
        // every completed cast on the next recording start.
        let c = Config::parse_text("record-max-directory-bytes = 500");
        assert_eq!(c.record_max_directory_bytes, None, "unit slip rejected");
        let bad = Config::detect_malformed_values("record-max-directory-bytes = 500\n");
        assert_eq!(
            bad.len(),
            1,
            "and it is flagged, not silently dropped: {bad:?}"
        );
        let c = Config::parse_text("record-max-directory-bytes = 500MB");
        assert_eq!(
            c.record_max_directory_bytes,
            Some(500_000_000),
            "the intended value still works"
        );

        // Zero would disable recording rather than bound it.
        let c = Config::parse_text(
            "record-max-bytes = 0\n\
             record-max-files = 0\n\
             record-max-directory-bytes = 0\n",
        );
        assert_eq!(c.record_max_bytes, None);
        assert_eq!(c.record_max_files, None);
        assert_eq!(c.record_max_directory_bytes, None);

        let ok = Config::detect_malformed_values(
            "record-max-bytes = 64MiB\n\
             record-max-files = 20\n\
             record-max-directory-bytes = 1GiB\n",
        );
        assert!(ok.is_empty(), "documented retention forms pass: {ok:?}");

        let bad = Config::detect_malformed_values(
            "record-max-bytes = 0\n\
             record-max-files = lots\n\
             record-max-directory-bytes = 0\n",
        );
        assert_eq!(bad.len(), 3, "zero and junk budgets should flag: {bad:?}");
    }

    #[test]
    fn paste_max_bytes_parses_within_its_range() {
        assert_eq!(Config::default().paste_max_bytes, 64 << 20);
        for (text, bytes) in [
            ("paste-max-bytes = 16MiB", 16 << 20),
            ("paste_max_bytes = 256MiB", 256 << 20),
            ("paste-max-bytes = 1KiB", 1 << 10),
            ("paste-max-bytes = 100M", 100_000_000),
        ] {
            assert_eq!(Config::parse_text(text).paste_max_bytes, bytes, "{text}");
            assert!(Config::detect_malformed_values(text).is_empty(), "{text}");
        }
        // Zero, a value past the ceiling and junk keep the default and are
        // flagged: a paste is refused past the limit, never cut short.
        for text in [
            "paste-max-bytes = 0",
            "paste-max-bytes = 512",
            "paste-max-bytes = 257MiB",
            "paste-max-bytes = 1GiB",
            "paste-max-bytes = lots",
        ] {
            assert_eq!(
                Config::parse_text(text).paste_max_bytes,
                PASTE_MAX_BYTES_DEFAULT,
                "{text}"
            );
            assert_eq!(
                Config::detect_malformed_values(text).len(),
                1,
                "{text} is flagged"
            );
        }
    }

    #[test]
    fn scrollback_clamps_at_infinite_and_flags_above() {
        // Unclamped, `scrollback = 100000000` (100 M lines) would make
        // alacritty_terminal reserve rows for a ~250 GB history buffer on
        // the first PTY spawn. Clamp at `INFINITE_SCROLLBACK` (10 M, the
        // documented "practical stand-in for infinite") and flag the
        // over-cap as a --check-config diagnostic.
        let c = Config::parse_text(&format!("scrollback = {}", INFINITE_SCROLLBACK + 1));
        assert_eq!(c.scrollback, INFINITE_SCROLLBACK, "clamped at cap");
        let c = Config::parse_text("scrollback = 100000000");
        assert_eq!(
            c.scrollback, INFINITE_SCROLLBACK,
            "200x the cap → still clamped"
        );
        let c = Config::parse_text("scrollback = 10000");
        assert_eq!(c.scrollback, 10000, "in-range value untouched");

        // Diagnostic: above-cap surfaces as malformed.
        let bad =
            Config::detect_malformed_values(&format!("scrollback = {}", INFINITE_SCROLLBACK + 1));
        assert_eq!(bad.len(), 1, "above-cap flagged: {bad:?}");
        assert!(bad[0].contains("scrollback"));

        // Documented escape hatches still work and don't flag.
        let ok = Config::detect_malformed_values(
            "scrollback = infinite\n\
             scrollback = unlimited\n\
             scrollback = 0\n\
             scrollback = 10000\n",
        );
        assert!(ok.is_empty(), "documented forms still pass: {ok:?}");
    }

    #[test]
    fn scrollback_bytes_parses_units_and_can_be_disabled() {
        let c = Config::parse_text("scrollback-bytes = 25MB");
        assert_eq!(c.scrollback_bytes, 25_000_000);

        let c = Config::parse_text("scrollback-byte-limit = 8MiB");
        assert_eq!(c.scrollback_bytes, 8 * 1024 * 1024);

        let c = Config::parse_text("scrollback-memory = 0");
        assert_eq!(c.scrollback_bytes, 0, "0 disables the byte cap");

        for (text, bytes) in [
            ("scrollback-bytes = 2GB", 2_000_000_000),
            ("scrollback-bytes = 2g", 2_000_000_000),
            ("scrollback-bytes = 2GiB", 2 << 30),
        ] {
            assert_eq!(Config::parse_text(text).scrollback_bytes, bytes, "{text}");
        }

        let ok = Config::detect_malformed_values(
            "scrollback-bytes = 10MB\n\
             scrollback-byte-limit = 8MiB\n\
             scrollback-memory = 0\n",
        );
        assert!(ok.is_empty(), "documented byte-budget forms pass: {ok:?}");

        let bad = Config::detect_malformed_values(
            "scrollback-bytes = lots\n\
             scrollback-byte-limit = 999999999999999999999999999999999\n",
        );
        assert_eq!(bad.len(), 2, "bad byte budgets should flag: {bad:?}");
    }

    #[test]
    fn detect_malformed_values_flags_clamped_numerics_out_of_range() {
        // The other clamped numeric fields, checked like font-size:
        //
        //   background-opacity        [0.0, 1.0]
        //   unfocused-split-opacity   [0.1, 1.0]
        //   scroll-multiplier         [0.1, 50.0]
        //   minimum-contrast          [0.0, 21.0]
        //   cursor-blink-interval     [50,  5000]
        //   cursor-blink-timeout      [0,   3600]
        //
        // All clamp silently at parse or render time, so --check-config
        // must flag out-of-range values to agree with the runtime.
        let bad = Config::detect_malformed_values(
            "background-opacity = 2.0\n\
             background-opacity = -0.5\n\
             unfocused-split-opacity = 0.05\n\
             scroll-multiplier = 0.01\n\
             scroll-multiplier = 999\n\
             minimum-contrast = 50\n\
             minimum-contrast = -1\n\
             cursor-blink-interval = 10\n\
             cursor-blink-interval = 99999\n\
             cursor-blink-timeout = 3601\n",
        );
        assert_eq!(bad.len(), 10, "all ten should flag: {bad:?}");

        // In-range / boundary values pass cleanly.
        let ok = Config::detect_malformed_values(
            "background-opacity = 0.0\n\
             background-opacity = 1.0\n\
             background-opacity = 0.8\n\
             unfocused-split-opacity = 0.1\n\
             unfocused-split-opacity = 1.0\n\
             scroll-multiplier = 0.1\n\
             scroll-multiplier = 50\n\
             scroll-multiplier = 2.5\n\
             minimum-contrast = 0\n\
             minimum-contrast = 21\n\
             minimum-contrast = 4.5\n\
             cursor-blink-interval = 50\n\
             cursor-blink-interval = 5000\n\
             cursor-blink-interval = 530\n\
             cursor-blink-timeout = 0\n\
             cursor-blink-timeout = 3600\n",
        );
        assert!(ok.is_empty(), "all in-range pass: {ok:?}");

        // Runtime clamp on background-opacity —
        // even with the warning ignored, wgpu sees a safe alpha.
        let c = Config::parse_text("background-opacity = 2.5");
        assert_eq!(c.background_opacity, 1.0);
        let c = Config::parse_text("background-opacity = -0.5");
        assert_eq!(c.background_opacity, 0.0);
    }

    /// The validator must cover every alias the apply
    /// path accepts, with bounds that mirror the apply-arm clamps exactly.
    /// Otherwise a bad value under an *alias* spelling slips past
    /// `--check-config`, and `padding = inf` or a valid `cursor-shape = ibeam`
    /// disagrees with the runtime.
    #[test]
    fn detect_malformed_values_covers_aliases_and_clamps() {
        // Bad values under every accepted spelling must flag.
        let bad = Config::detect_malformed_values(
            "cursor-shape = wibble\n\
             cursor_shape = nonsense\n\
             scrollback-limit = 99999999999\n\
             background-color = notacolor\n\
             background_color = zzz\n\
             foreground-color = nope\n\
             foreground_color = quux\n\
             tab-silence-threshold-ms = 0\n\
             tab-silence-threshold-ms = 700000\n\
             command-notify-threshold-ms = 99999999999\n\
             padding-x = inf\n\
             padding_x = inf\n\
             window_padding_x = nan\n\
             padding-y = nan\n\
             padding_y = inf\n",
        );
        assert_eq!(bad.len(), 15, "all fifteen should flag: {bad:?}");

        // The matching valid values must NOT flag, including `ibeam`/`i-beam`
        // (apply accepts them), the disable sentinel `0` for command-notify,
        // and finite padding.
        let ok = Config::detect_malformed_values(
            "cursor-shape = ibeam\n\
             cursor_shape = i-beam\n\
             cursor-shape = block\n\
             scrollback-limit = 50000\n\
             scrollback-limit = infinite\n\
             background-color = #112233\n\
             foreground-color = rgb:aa/bb/cc\n\
             tab-silence-threshold-ms = 1000\n\
             tab-silence-threshold-ms = 600000\n\
             command-notify-threshold-ms = 0\n\
             command-notify-threshold-ms = 86400000\n\
             padding-x = 8\n\
             padding_x = 8\n\
             window_padding_x = 8\n\
             padding-y = 0\n",
        );
        assert!(ok.is_empty(), "all valid forms pass: {ok:?}");
    }

    #[test]
    fn detect_malformed_values_flags_font_size_out_of_renderer_range() {
        // font-size = 500 silently clamps to 72 at the
        // renderer (via `clamp_font_size`). Flag out-of-range values as
        // malformed so --check-config agrees with the runtime.
        let bad = Config::detect_malformed_values(
            "font-size = 500\n\
             font-size = 0\n\
             font-size = -4\n\
             font-size = 72.5\n",
        );
        // 500, 0, -4 are all out of [5.0, 72.0]; 72.5 too.
        assert_eq!(bad.len(), 4, "all four out-of-range: {bad:?}");
        assert!(bad.iter().all(|b| b.contains("font-size")));
        // In-range values + bounds still pass cleanly.
        let ok = Config::detect_malformed_values(
            "font-size = 13\n\
             font-size = 5\n\
             font-size = 72\n\
             font-size = 13.5\n",
        );
        assert!(ok.is_empty(), "all in-range: {ok:?}");
        // Non-numeric still goes through the parse-fail path.
        let bad = Config::detect_malformed_values("font-size = abc\n");
        assert_eq!(bad.len(), 1);
    }

    #[test]
    fn detect_malformed_values_flags_palette_index_out_of_range() {
        // The runtime apply path only writes the 0..=15 ANSI palette (the
        // documented range). Flag 16+ so the user's typo doesn't silently
        // no-op.
        let bad = Config::detect_malformed_values(
            "palette = 200=#ff0000\n\
             palette = 16=#abcdef\n\
             palette = 999=#cafe00\n",
        );
        assert_eq!(bad.len(), 3, "all three should be flagged: {bad:?}");
        assert!(bad.iter().all(|b| b.contains("palette")));
        // The 0..=15 range still parses cleanly.
        let ok = Config::detect_malformed_values(
            "palette = 0=#000000\n\
             palette = 4=#7aa2f7\n\
             palette = 15=#ffffff\n",
        );
        assert!(ok.is_empty(), "all in-range: {ok:?}");
        // Verify the runtime apply still works for the in-range case
        // (regression guard for the same field).
        let c = Config::parse_text("palette = 4=#ff0000");
        assert_eq!(c.theme.palette[4], Rgb::new(0xff, 0x00, 0x00));
    }

    #[test]
    fn detect_malformed_values_catches_bad_color_keys() {
        // `Rgb::parse(&value)` returns None on a bad color and the apply
        // arm silently keeps the default, so `--check-config` must flag it.
        // (`Rgb::parse` intentionally accepts X11 3-char hex shorthand like
        // `#bad`, which expands to `#bbaadd`, so the bad values here have no
        // parseable form.)
        let bad = Config::detect_malformed_values(
            "background = #not-a-color\n\
             cursor-color = whatever\n\
             selection-foreground = oops\n\
             split-divider-color = ???\n\
             focused-split-color = nope\n\
             palette = junk\n",
        );
        assert_eq!(
            bad.len(),
            6,
            "all six bad colors should be flagged: {bad:?}"
        );
        assert!(bad.iter().any(|b| b.contains("background")));
        assert!(bad.iter().any(|b| b.contains("focused-split-color")));
        assert!(bad.iter().any(|b| b.contains("palette")));
        // Valid colors / palettes pass cleanly. Includes the X11 3-char
        // hex shorthand to pin that accepted form.
        let ok = Config::detect_malformed_values(
            "background = #1a1b26\n\
             cursor-color = #c0caf5\n\
             selection-foreground = red\n\
             focused-split-color = #00ff00\n\
             palette = 1=#ff0000\n\
             palette = 0=red\n\
             palette = 2=#bad\n",
        );
        assert!(ok.is_empty(), "all valid: {ok:?}");
    }

    #[test]
    fn word_delimiters_default_empty_and_aliases() {
        // Default is empty so the engine uses its own default set —
        // means "no override," not "everything is a word".
        assert!(Config::default().word_delimiters.is_empty());
        // Canonical + two aliases — same field in different terminals'
        // configs. Value is taken verbatim after the `=` (with the usual
        // surrounding-whitespace trim).
        assert_eq!(
            Config::parse_text("word-delimiters = /").word_delimiters,
            "/"
        );
        assert_eq!(
            Config::parse_text("selection-word-chars = ,;").word_delimiters,
            ",;"
        );
        assert_eq!(
            Config::parse_text("semantic-escape-chars = ()[]{}").word_delimiters,
            "()[]{}"
        );
        // VTE/Terminator `word_chars` is the INVERSE concept (word
        // constituents, not delimiters), so it is intentionally NOT an
        // alias. It leaves `word_delimiters` at its default rather than
        // inverting the user's intent.
        assert!(
            Config::parse_text("word_chars = abcXYZ")
                .word_delimiters
                .is_empty()
        );
    }

    #[test]
    fn mouse_hide_while_typing_default_and_parse() {
        // Default is `true` — matches every modern terminal (Alacritty
        // `mouse.hide_when_typing`, kitty `hide_mouse_when_typing`,
        // WezTerm `hide_mouse_cursor_when_typing`).
        assert!(Config::default().mouse_hide_while_typing);
        assert!(!Config::parse_text("mouse-hide-while-typing = false").mouse_hide_while_typing);
        // Short `mouse-hide` alias also works.
        assert!(!Config::parse_text("mouse-hide = false").mouse_hide_while_typing);
        // Terminator `mouse_autohide` (terminatorlib
        // config.py:249) is accepted as an alias (both
        // underscore + hyphen spellings).
        assert!(!Config::parse_text("mouse_autohide = false").mouse_hide_while_typing);
        assert!(!Config::parse_text("mouse-autohide = false").mouse_hide_while_typing);
    }

    #[test]
    fn unknown_keys_are_reported_not_fatal() {
        let (cfg, unknown) = Config::parse_collect(
            "font-size = 14\nfont-szie = 99\ntheme = TokyoNight Night\nbogus = x\nhomogeneous-tabbar = true\n",
        );
        // Valid keys still applied.
        assert_eq!(cfg.font_size, 14.0);
        // Typo'd / unknown keys collected, sorted + deduped.
        assert_eq!(
            unknown,
            vec![
                "bogus".to_string(),
                "font-szie".to_string(),
                "homogeneous-tabbar".to_string()
            ]
        );
    }

    #[test]
    fn status_bar_parses_off_top_bottom_with_aliases() {
        // Drift guard. Default is Off (no row stolen from
        // the pane grid). Three explicit modes (off / top / bottom)
        // plus permissive aliases (`statusbar` no-dash, `true` / `on`
        // for bottom, `false` / `none` for off). Unknown values fall
        // back to Off so a future kettle adding a new mode doesn't
        // surprise-enable on an old config typo.
        assert_eq!(Config::default().status_bar, StatusBarMode::Off);
        assert_eq!(
            Config::parse_text("status-bar = top").status_bar,
            StatusBarMode::Top
        );
        assert_eq!(
            Config::parse_text("status-bar = bottom").status_bar,
            StatusBarMode::Bottom
        );
        assert_eq!(
            Config::parse_text("statusbar = bottom").status_bar,
            StatusBarMode::Bottom
        );
        assert_eq!(
            Config::parse_text("status-bar = true").status_bar,
            StatusBarMode::Bottom
        );
        assert_eq!(
            Config::parse_text("status-bar = off").status_bar,
            StatusBarMode::Off
        );
        assert_eq!(
            Config::parse_text("status-bar = none").status_bar,
            StatusBarMode::Off
        );
        // Unknown value → safe fallback (Off, not bottom).
        assert_eq!(
            Config::parse_text("status-bar = funky").status_bar,
            StatusBarMode::Off
        );
    }

    #[test]
    fn trigger_parses_pattern_and_repeats() {
        // Drift guard. `trigger = REGEX` accumulates into
        // `Config::triggers` with action defaulting to Urgency. Without a
        // `::` command half, the whole value is the pattern, so
        // alternation patterns like `(BUILD SUCCESSFUL|FAILED)` pass
        // through intact (`|` is a regex metacharacter).
        let cfg = Config::parse_text(
            "trigger = error.*panic\n\
             trigger = (BUILD SUCCESSFUL|FAILED)\n\
             trigger = stack overflow\n",
        );
        assert_eq!(cfg.triggers.len(), 3);
        assert_eq!(cfg.triggers[0].pattern, "error.*panic");
        assert_eq!(cfg.triggers[0].action, TriggerAction::Urgency);
        // Regex alternation passes through intact — load-bearing.
        assert_eq!(cfg.triggers[1].pattern, "(BUILD SUCCESSFUL|FAILED)");
        assert_eq!(cfg.triggers[2].pattern, "stack overflow");
        // Default config has no triggers.
        assert!(Config::default().triggers.is_empty());
        // Empty / whitespace patterns are dropped at parse time so a
        // typo'd line doesn't fire on every byte.
        assert!(Config::parse_text("trigger =\n").triggers.is_empty());
        assert!(Config::parse_text("trigger =   \n").triggers.is_empty());
    }

    /// Drift guard. `menu-item = LABEL = CMD` accumulates
    /// `MenuItem` rows used by the chrome to extend the right-click
    /// context menu (Terminator parity, `custom_commands.py`). The
    /// FIRST `=` in the line splits key/value (consumed by the
    /// config key/value line parser); the FIRST `=` of the value splits
    /// label/command. Subsequent `=` in the command are preserved
    /// (so `cmd = foo=bar` is a label "cmd" + command "foo=bar").
    /// Malformed lines (missing the value-side `=`, empty label,
    /// empty command) are silently dropped at parse time.
    #[test]
    fn menu_item_parses_label_and_command() {
        let cfg = Config::parse_text(
            "menu-item = Clear screen = clear\n\
             menu-item = Open editor = $EDITOR ~/.bashrc\n\
             # subsequent `=` in the command survive the split:\n\
             menu-item = Set FOO = export FOO=bar\n",
        );
        assert_eq!(cfg.menu_items.len(), 3);
        assert_eq!(cfg.menu_items[0].label, "Clear screen");
        assert_eq!(cfg.menu_items[0].command, "clear");
        assert_eq!(cfg.menu_items[1].label, "Open editor");
        assert_eq!(cfg.menu_items[1].command, "$EDITOR ~/.bashrc");
        assert_eq!(cfg.menu_items[2].label, "Set FOO");
        assert_eq!(cfg.menu_items[2].command, "export FOO=bar");
        // Default config has no entries.
        assert!(Config::default().menu_items.is_empty());
        // Malformed forms: silently dropped (the check-config malformed
        // diagnostic surfaces them; the parser doesn't materialize a row).
        assert!(
            Config::parse_text("menu-item = onlylabel\n")
                .menu_items
                .is_empty(),
            "missing the value-side `=` separator"
        );
        assert!(
            Config::parse_text("menu-item =  = cmd\n")
                .menu_items
                .is_empty(),
            "empty label"
        );
        assert!(
            Config::parse_text("menu-item = label = \n")
                .menu_items
                .is_empty(),
            "empty command"
        );
        // `menu_item` (underscore) is accepted as an alias of
        // `menu-item` (kebab) — same convention as the rest of the
        // grammar (underscore-vs-kebab cleanup).
        let alias_cfg = Config::parse_text("menu_item = test = ls\n");
        assert_eq!(alias_cfg.menu_items.len(), 1);
        assert_eq!(alias_cfg.menu_items[0].label, "test");
    }

    /// Drift guard. `command-notify-threshold-ms` and its aliases parse,
    /// `0` disables the notification, and values above one day clamp to
    /// 86_400_000 ms.
    #[test]
    fn command_notify_threshold_parses_and_clamps() {
        assert_eq!(Config::default().command_notify_threshold_ms, 5_000);
        for alias in [
            "command-notify-threshold-ms",
            "command-notify-threshold",
            "command_notify_threshold_ms",
            "command_notify_threshold",
        ] {
            let cfg = Config::parse_text(&format!("{alias} = 12000\n"));
            assert_eq!(cfg.command_notify_threshold_ms, 12_000, "alias {alias}");
        }
        let cfg = Config::parse_text("command-notify-threshold-ms = 0\n");
        assert_eq!(cfg.command_notify_threshold_ms, 0);
        let cfg = Config::parse_text("command-notify-threshold-ms = 999999999\n");
        assert_eq!(cfg.command_notify_threshold_ms, 86_400_000);
    }

    /// `nan`/`inf` parse as valid `f32`, and `clamp(NaN)`
    /// returns NaN — defeating the clamp's "keep the runtime safe" purpose. A
    /// non-finite value must be rejected, leaving the field at its finite
    /// default rather than poisoning rendering with NaN.
    #[test]
    fn non_finite_floats_are_rejected_keeping_default() {
        let def = Config::default();
        let cfg = Config::parse_text("background-opacity = nan\n");
        assert_eq!(cfg.background_opacity, def.background_opacity);
        assert!(cfg.background_opacity.is_finite());
        let cfg = Config::parse_text("cell-height = inf\ncell-width = -inf\n");
        assert_eq!(cfg.cell_height, def.cell_height);
        assert_eq!(cfg.cell_width, def.cell_width);
        let cfg = Config::parse_text("background-darkness = NaN\ntab-bar-width = inf\n");
        assert_eq!(cfg.background_darkness, def.background_darkness);
        assert_eq!(cfg.tab_bar_width, def.tab_bar_width);
    }

    /// Drift guard. `force-no-bell = true` overrides the
    /// `bell` config key, a Terminator-parity hard-off for users
    /// who want to silence every bell flavor with one key.
    #[test]
    fn force_no_bell_overrides_bell_mode_to_off() {
        // `force-no-bell = true` alone → BellMode::Off.
        let cfg = Config::parse_text("force-no-bell = true\n");
        assert!(cfg.force_no_bell);
        assert_eq!(cfg.bell, BellMode::Off);
        // `force-no-bell = true` AFTER `bell = both` still wins
        // (the override is post-process, regardless of line order).
        let cfg = Config::parse_text(
            "bell = both\n\
             force-no-bell = true\n",
        );
        assert_eq!(cfg.bell, BellMode::Off);
        // The reverse order: `bell = both` after force-no-bell.
        let cfg = Config::parse_text(
            "force-no-bell = true\n\
             bell = both\n",
        );
        assert_eq!(cfg.bell, BellMode::Off);
        // `force-no-bell = false` is the default and leaves bell alone.
        let cfg = Config::parse_text("bell = visual\n");
        assert!(!cfg.force_no_bell);
        assert_eq!(cfg.bell, BellMode::Visual);
    }

    /// Drift guard. `search-case-sensitive` accepts kettle's named modes
    /// and the Terminator bool form (`case_sensitive = true`); an unknown
    /// value keeps the current setting.
    #[test]
    fn search_case_sensitive_parses_terminator_and_named_forms() {
        use SearchCaseSensitivity::*;
        // Default is Smart (ripgrep semantics).
        assert_eq!(Config::default().search_case_sensitive, Smart);
        // Named modes (kettle convention).
        for (input, want) in [
            ("search-case-sensitive = smart", Smart),
            ("search-case-sensitive = auto", Smart),
            ("search-case-sensitive = always", Always),
            ("search-case-sensitive = sensitive", Always),
            ("search-case-sensitive = never", Never),
            ("search-case-sensitive = insensitive", Never),
            // Terminator bool form (config.py default `case_sensitive = True`).
            ("case-sensitive = true", Always),
            ("case-sensitive = false", Never),
            // Underscore spelling (Terminator convention).
            ("case_sensitive = true", Always),
            ("case_sensitive = false", Never),
            // search-case-sensitive bool form (kettle spelling).
            ("search-case-sensitive = true", Always),
            ("search-case-sensitive = false", Never),
        ] {
            let cfg = Config::parse_text(&format!("{input}\n"));
            assert_eq!(
                cfg.search_case_sensitive, want,
                "input {input:?} should produce {want:?}"
            );
        }
        // Garbage value leaves the field at the default.
        let cfg = Config::parse_text("search-case-sensitive = banana\n");
        assert_eq!(cfg.search_case_sensitive, Smart);
    }

    /// Regression coverage for vertical tab-position parsing.
    #[test]
    fn tab_bar_pos_left_right_parse_and_classify() {
        // is_vertical classification.
        assert!(!TabBarPos::Top.is_vertical());
        assert!(!TabBarPos::Bottom.is_vertical());
        assert!(TabBarPos::Left.is_vertical());
        assert!(TabBarPos::Right.is_vertical());
        // Parser routes the values to the new variants.
        let cfg = Config::parse_text("tab-bar-position = left\n");
        assert_eq!(cfg.tab_bar_pos, TabBarPos::Left);
        let cfg = Config::parse_text("tab-bar-position = right\n");
        assert_eq!(cfg.tab_bar_pos, TabBarPos::Right);
        // Terminator-spelled alias still works.
        let cfg = Config::parse_text("tab-position = left\n");
        assert_eq!(cfg.tab_bar_pos, TabBarPos::Left);
        let cfg = Config::parse_text("tab_position = right\n");
        assert_eq!(cfg.tab_bar_pos, TabBarPos::Right);
        // Top + Bottom unchanged.
        let cfg = Config::parse_text("tab-bar-position = top\n");
        assert_eq!(cfg.tab_bar_pos, TabBarPos::Top);
        let cfg = Config::parse_text("tab-bar-position = bottom\n");
        assert_eq!(cfg.tab_bar_pos, TabBarPos::Bottom);
    }

    /// Drift guard. Terminator `use_custom_command =
    /// false` clears `cfg.shell` at parse-finalize so the
    /// otherwise-defined `command =` / `custom_command =` /
    /// `shell =` value falls back to $SHELL. Order-independent.
    #[test]
    fn terminator_use_custom_command_gate() {
        // command-then-disable.
        let cfg = Config::parse_text("command = /bin/zsh\nuse_custom_command = false\n");
        assert!(cfg.shell.is_none());
        // disable-then-command (reverse order works too).
        let cfg = Config::parse_text("use_custom_command = false\ncommand = /bin/zsh\n");
        assert!(cfg.shell.is_none());
        // Default (use_custom_command implicit-true) keeps the command.
        let cfg = Config::parse_text("command = /bin/zsh\n");
        assert_eq!(cfg.shell.as_deref(), Some("/bin/zsh"));
        // The Terminator `custom_command` spelling is accepted as
        // an alias for `command =`.
        let cfg = Config::parse_text("custom_command = /bin/zsh\n");
        assert_eq!(cfg.shell.as_deref(), Some("/bin/zsh"));
        // copy_on_selection alias maps to copy_on_select.
        let cfg = Config::parse_text("copy_on_selection = false\n");
        assert!(!cfg.copy_on_select);
        // enabled_plugins is recognized (parses without panic);
        // value is intentionally discarded since kettle's plugin
        // model is Lua-based.
        let _ = Config::parse_text("enabled_plugins = LaunchpadBugURLHandler\n");
    }

    /// Drift guard. `palette = NAME` (no `=` after)
    /// is a Terminator named-palette alias that kettle treats as
    /// `theme = NAME`. Underscore-spelled inputs (Terminator
    /// convention) get a `_` → ` ` fallback to match kettle's
    /// bundled theme names.
    #[test]
    fn palette_named_preset_alias() {
        // Direct match (kettle native spelling).
        let cfg = Config::parse_text("palette = TokyoNight Night\n");
        assert_eq!(cfg.theme_name, "TokyoNight Night");
        // Underscore form → bundled name via space fallback.
        let cfg = Config::parse_text("palette = tokyonight_night\n");
        assert_eq!(cfg.theme_name, "TokyoNight Night");
        // The `palette = N=#hex` per-slot form still works for
        // per-slot overrides (no regression).
        let cfg = Config::parse_text("palette = 4=#001122\n");
        assert_eq!(
            cfg.theme.palette[4],
            Rgb {
                r: 0,
                g: 0x11,
                b: 0x22
            }
        );
        // Unknown name leaves theme alone (default).
        let default = Config::default();
        let cfg = Config::parse_text("palette = some_made_up_palette\n");
        assert_eq!(cfg.theme_name, default.theme_name);
    }

    /// Drift guard. `tab-bar-width` config key parses
    /// + clamps to `[40, 600]`. Phase 7 of vertical-tabs design.
    #[test]
    fn tab_bar_width_parses_and_clamps() {
        // Default unchanged.
        assert!((Config::default().tab_bar_width - 180.0).abs() < f32::EPSILON);
        // In-range value applies.
        let cfg = Config::parse_text("tab-bar-width = 240\n");
        assert!((cfg.tab_bar_width - 240.0).abs() < f32::EPSILON);
        // Underscore form works.
        let cfg = Config::parse_text("tab_bar_width = 120\n");
        assert!((cfg.tab_bar_width - 120.0).abs() < f32::EPSILON);
        // Clamps below min.
        let cfg = Config::parse_text("tab-bar-width = 20\n");
        assert!((cfg.tab_bar_width - 40.0).abs() < f32::EPSILON);
        // Clamps above max.
        let cfg = Config::parse_text("tab-bar-width = 2000\n");
        assert!((cfg.tab_bar_width - 600.0).abs() < f32::EPSILON);
        // Garbage value leaves the default.
        let cfg = Config::parse_text("tab-bar-width = wide\n");
        assert!((cfg.tab_bar_width - 180.0).abs() < f32::EPSILON);
    }

    /// Drift guard. `sunrise_sunset_utc_secs` reproduces
    /// the canonical NOAA fixtures within ~5 minutes (the algorithm
    /// is approximate but good enough for a theme-flip).
    #[test]
    fn sunrise_sunset_utc_secs_known_fixtures() {
        use super::sunrise_sunset_utc_secs;
        // San Francisco, summer solstice (June 21 = day 172).
        // NOAA: sunrise 12:48 UTC, sunset 03:35 UTC next day.
        // (Wraps; UTC offset of SF is -7 hours during PDT.)
        let sf_lat = 37.7749;
        let sf_long = -122.4194;
        let (rise, set) = sunrise_sunset_utc_secs(172, sf_lat, sf_long).unwrap();
        let rise_min = rise / 60;
        let set_min = set / 60;
        // Sunrise ~ 12:48 UTC ⇒ ~768 min into the UTC day.
        assert!(
            (rise_min as i32 - 768).abs() < 10,
            "SF June 21 sunrise: expected ~768 min UTC, got {rise_min}"
        );
        // Sunset ~ 03:35 UTC next day ⇒ 215 min in UTC day terms.
        assert!(
            (set_min as i32 - 215).abs() < 30 || (set_min as i32 - (215 + 1440)).abs() < 30,
            "SF June 21 sunset: expected ~03:35 UTC, got {set_min}"
        );
        // Equator on equinox (March 21 = day 80): roughly
        // 06:00 sunrise + 18:00 sunset local. At longitude 0
        // that's 06:00 + 18:00 UTC.
        let (rise, set) = sunrise_sunset_utc_secs(80, 0.0, 0.0).unwrap();
        let rise_min = rise / 60;
        let set_min = set / 60;
        assert!(
            (rise_min as i32 - 360).abs() < 15,
            "equator equinox sunrise: expected ~06:00 UTC, got {rise_min}"
        );
        assert!(
            (set_min as i32 - 1080).abs() < 15,
            "equator equinox sunset: expected ~18:00 UTC, got {set_min}"
        );
        // Polar night/day: lat 80°N on Jan 1 (day 1) returns
        // None (sun never rises).
        assert!(sunrise_sunset_utc_secs(1, 80.0, 0.0).is_none());
        // Same lat on June 21 returns None (sun never sets).
        assert!(sunrise_sunset_utc_secs(172, 80.0, 0.0).is_none());
    }

    #[test]
    fn polar_equinox_schedule_uses_solar_daylight() {
        for (day, lat, dark) in [
            (80, -89.9, false),
            (80, 89.9, false),
            (266, -89.9, false),
            (266, 89.9, false),
            (75, 89.9, true),
            (84, -89.9, true),
            (260, -89.9, true),
            (272, 89.9, true),
        ] {
            assert!(super::sunrise_sunset_utc_secs(day, lat, 0.0).is_none());
            for hour in [0, 12, 23] {
                assert_eq!(
                    super::schedule_decision_sunrise(hour * 3600, day, lat, 0.0),
                    dark,
                    "day {day}, latitude {lat}, hour {hour}"
                );
            }
        }
    }

    /// Drift guard. `schedule_decision_sunrise`
    /// returns the right dark/light decision for fixed times.
    #[test]
    fn schedule_decision_sunrise_walks_windows() {
        use super::schedule_decision_sunrise;
        // SF June 21: rise ≈ 12:48 UTC (768 min), set ≈ 03:35
        // next-day UTC (215 min). Light window wraps midnight.
        let sf_lat = 37.7749;
        let sf_long = -122.4194;
        // Mid-day UTC (12:00): just before sunrise → dark.
        assert!(
            schedule_decision_sunrise(720 * 60, 172, sf_lat, sf_long),
            "12:00 UTC < sunrise → dark"
        );
        // 14:00 UTC: just after sunrise → light.
        assert!(
            !schedule_decision_sunrise(840 * 60, 172, sf_lat, sf_long),
            "14:00 UTC > sunrise → light"
        );
        // 22:00 UTC (afternoon in SF): light.
        assert!(!schedule_decision_sunrise(22 * 3600, 172, sf_lat, sf_long));
        // Polar regions: lat 80°N day 1 (polar night) → dark.
        assert!(schedule_decision_sunrise(12 * 3600, 1, 80.0, 0.0));
        // lat 80°N day 172 (polar day) → light.
        assert!(!schedule_decision_sunrise(12 * 3600, 172, 80.0, 0.0));
    }

    #[test]
    fn incomplete_solar_schedule_still_resolves_forced_theme() {
        for coordinates in ["", "theme-schedule-lat = 0\n", "theme-schedule-long = 0\n"] {
            for (mode, expected) in [("light", "TokyoNight Day"), ("dark", "TokyoNight Night")] {
                let cfg = Config::parse_text(&format!(
                    "theme = Dracula\ntheme-mode = {mode}\n\
                     light-theme = TokyoNight Day\ndark-theme = TokyoNight Night\n\
                     theme-schedule = sunrise/sunset\n{coordinates}\
                     cursor-fg-color = #112233\n"
                ));
                assert!(cfg.theme_schedule.is_none());
                assert_eq!(cfg.theme_name, expected, "mode {mode}, {coordinates:?}");
                assert_eq!(cfg.theme.background, Theme::by_name(expected).background);
                assert_eq!(cfg.theme.cursor_text, Rgb::new(0x11, 0x22, 0x33));
            }
        }
        let cfg = Config::parse_text(
            "theme = Dracula\ntheme-mode = light\nlight-theme = TokyoNight Day\n\
             theme-schedule = sunrise/sunset\ntheme-schedule-lat = 0\ntheme-schedule-long = 0\n",
        );
        assert!(cfg.theme_schedule.is_some());
        assert_eq!(cfg.theme_name, "Dracula");
    }

    /// Drift guard. `theme-schedule = sunrise/sunset`
    /// parses + the lat/long config keys patch the SunriseSunset
    /// variant at end-of-parse. If lat OR long is missing, the
    /// schedule downgrades to None (both halves required).
    #[test]
    fn theme_schedule_sunrise_sunset_with_lat_long() {
        // Both halves: schedule populated.
        let cfg = Config::parse_text(
            "theme-schedule = sunrise/sunset\n\
             theme-schedule-lat = 37.7749\n\
             theme-schedule-long = -122.4194\n",
        );
        match cfg.theme_schedule {
            Some(ThemeSchedule::SunriseSunset { lat, long }) => {
                assert!((lat - 37.7749).abs() < 1e-6);
                assert!((long - (-122.4194)).abs() < 1e-6);
            }
            other => panic!("expected SunriseSunset; got {other:?}"),
        }
        // Alias spellings accepted.
        let cfg = Config::parse_text(
            "theme-schedule = sunrise-sunset\n\
             theme-schedule-lat = 0\n\
             theme-schedule-long = 0\n",
        );
        assert!(matches!(
            cfg.theme_schedule,
            Some(ThemeSchedule::SunriseSunset { .. })
        ));
        let cfg = Config::parse_text(
            "theme-schedule = solar\n\
             theme-schedule-lat = 10\n\
             theme-schedule-long = 20\n",
        );
        assert!(matches!(
            cfg.theme_schedule,
            Some(ThemeSchedule::SunriseSunset { .. })
        ));
        // Underscore-spelled lat/long keys.
        let cfg = Config::parse_text(
            "theme_schedule = sunrise/sunset\n\
             theme_schedule_lat = 51.5\n\
             theme_schedule_long = -0.1\n",
        );
        assert!(matches!(
            cfg.theme_schedule,
            Some(ThemeSchedule::SunriseSunset { .. })
        ));
        // longitude alias.
        let cfg = Config::parse_text(
            "theme-schedule = sunrise/sunset\n\
             theme-schedule-lat = 0\n\
             theme-schedule-lon = 0\n",
        );
        assert!(matches!(
            cfg.theme_schedule,
            Some(ThemeSchedule::SunriseSunset { .. })
        ));
        // Missing lat → downgrade to None.
        let cfg = Config::parse_text(
            "theme-schedule = sunrise/sunset\n\
             theme-schedule-long = 0\n",
        );
        assert!(cfg.theme_schedule.is_none());
        // Missing long → downgrade to None.
        let cfg = Config::parse_text(
            "theme-schedule = sunrise/sunset\n\
             theme-schedule-lat = 0\n",
        );
        assert!(cfg.theme_schedule.is_none());
        // Out-of-range lat ignored (parses as None on that key).
        let cfg = Config::parse_text(
            "theme-schedule = sunrise/sunset\n\
             theme-schedule-lat = 91\n\
             theme-schedule-long = 0\n",
        );
        assert!(cfg.theme_schedule.is_none(), "lat > 90 is invalid");
        let cfg = Config::parse_text(
            "theme-schedule = sunrise/sunset\n\
             theme-schedule-lat = 0\n\
             theme-schedule-long = 181\n",
        );
        assert!(cfg.theme_schedule.is_none(), "long > 180 is invalid");
    }

    /// Drift guard. `parse_theme_schedule` accepts
    /// the `HH:MM dark, HH:MM light` config-value shape with
    /// either tag-order. Phase 4 of auto-theme design.
    #[test]
    fn parse_theme_schedule_walks_input_shapes() {
        use super::parse_theme_schedule;
        // Canonical: dark first, then light.
        let s = parse_theme_schedule("18:00 dark, 06:00 light").unwrap();
        assert_eq!(
            s,
            ThemeSchedule::Clock {
                dark_at: (18, 0),
                light_at: (6, 0),
            }
        );
        // Swapped order — same result.
        let s = parse_theme_schedule("06:00 light, 18:00 dark").unwrap();
        assert_eq!(
            s,
            ThemeSchedule::Clock {
                dark_at: (18, 0),
                light_at: (6, 0),
            }
        );
        // Whitespace flexible.
        let s = parse_theme_schedule("  18:00  dark  ,  06:00 light  ").unwrap();
        assert_eq!(
            s,
            ThemeSchedule::Clock {
                dark_at: (18, 0),
                light_at: (6, 0),
            }
        );
        // Failures → None.
        assert!(
            parse_theme_schedule("18:00 dark 06:00 light").is_none(),
            "missing comma"
        );
        assert!(
            parse_theme_schedule("18:00 dark").is_none(),
            "only one entry"
        );
        assert!(
            parse_theme_schedule("18:00 dark, 06:00 dark").is_none(),
            "duplicate tag"
        );
        assert!(
            parse_theme_schedule("24:00 dark, 06:00 light").is_none(),
            "hour > 23"
        );
        assert!(
            parse_theme_schedule("18:60 dark, 06:00 light").is_none(),
            "minute > 59"
        );
        assert!(
            parse_theme_schedule("18 dark, 06:00 light").is_none(),
            "missing :"
        );
        assert!(
            parse_theme_schedule("18:00 weird, 06:00 light").is_none(),
            "bad tag"
        );
        assert!(parse_theme_schedule("").is_none(), "empty");
    }

    /// Drift guard. `schedule_decision_clock` returns
    /// the right dark/light boolean given a `(now, schedule)` pair.
    #[test]
    fn schedule_decision_clock_walks_boundaries() {
        use super::schedule_decision_clock;
        let normal = ThemeSchedule::Clock {
            dark_at: (18, 0),
            light_at: (6, 0),
        };
        // Wraps past midnight: dark in [18:00, 24:00) ∪ [00:00, 06:00).
        assert!(
            schedule_decision_clock((18, 0), normal),
            "18:00 → dark (start)"
        );
        assert!(schedule_decision_clock((23, 59), normal), "23:59 → dark");
        assert!(
            schedule_decision_clock((0, 0), normal),
            "00:00 → dark (across midnight)"
        );
        assert!(
            schedule_decision_clock((5, 59), normal),
            "05:59 → dark (just before light)"
        );
        assert!(
            !schedule_decision_clock((6, 0), normal),
            "06:00 → light (boundary)"
        );
        assert!(
            !schedule_decision_clock((12, 0), normal),
            "12:00 → light (middle of day)"
        );
        assert!(
            !schedule_decision_clock((17, 59), normal),
            "17:59 → light (just before dark)"
        );
        // Same-day window: dark in [dark, light) when dark < light.
        let day = ThemeSchedule::Clock {
            dark_at: (10, 0),
            light_at: (14, 0),
        };
        assert!(
            !schedule_decision_clock((9, 0), day),
            "09:00 → light (before dark window)"
        );
        assert!(
            schedule_decision_clock((10, 0), day),
            "10:00 → dark (window start)"
        );
        assert!(schedule_decision_clock((13, 59), day), "13:59 → dark");
        assert!(
            !schedule_decision_clock((14, 0), day),
            "14:00 → light (window end)"
        );
        assert!(
            !schedule_decision_clock((20, 0), day),
            "20:00 → light (after window)"
        );
        // Degenerate: dark == light → defaults to light.
        let degen = ThemeSchedule::Clock {
            dark_at: (12, 0),
            light_at: (12, 0),
        };
        assert!(!schedule_decision_clock((12, 0), degen));
        assert!(!schedule_decision_clock((0, 0), degen));
    }

    #[test]
    fn resolve_theme_for_mode_matrix() {
        use ThemeMode::*;
        let light = "TokyoNight Day";
        let dark = "TokyoNight Night";
        for (mode, current, os_dark, expected) in [
            (Explicit, "Dracula", Some(true), None),
            (Explicit, "Dracula", None, None),
            (Light, "Dracula", None, Some(light)),
            (Light, light, None, None),
            (Light, "tokyonight day", None, None),
            (Dark, "Dracula", None, Some(dark)),
            (Dark, dark, None, None),
            (Auto, "Dracula", Some(true), Some(dark)),
            (Auto, "Dracula", Some(false), Some(light)),
            (Auto, "Dracula", None, Some(dark)),
        ] {
            assert_eq!(
                resolve_theme_for_mode(mode, current, "tokyonight day", dark, os_dark).as_deref(),
                expected,
                "{mode:?}, {current:?}, {os_dark:?}"
            );
        }
        for (current, configured, expected) in [
            ("Dracula", " ", None),
            ("Dracula", "Nope", Some("Catppuccin Mocha")),
            ("Catppuccin Mocha", "Nope", None),
        ] {
            assert_eq!(
                resolve_theme_for_mode(Light, current, configured, dark, None).as_deref(),
                expected
            );
        }
    }

    /// Regression coverage for theme-mode parsing and its default.
    #[test]
    fn language_parses_its_three_values_and_reports_others() {
        assert_eq!(Config::default().language, LanguagePreference::Auto);
        for (value, want) in [
            ("auto", LanguagePreference::Auto),
            ("en", LanguagePreference::English),
            ("ES", LanguagePreference::Spanish),
            (" es ", LanguagePreference::Spanish),
        ] {
            let cfg = Config::parse_text(&format!("language = {value}\n"));
            assert_eq!(cfg.language, want, "{value:?}");
            assert!(Config::detect_malformed_values(&format!("language = {value}\n")).is_empty());
        }
        for value in ["spanish", "es-MX", "pseudo", "english"] {
            let line = format!("language = {value}\n");
            assert_eq!(Config::parse_text(&line).language, LanguagePreference::Auto);
            assert!(
                !Config::detect_malformed_values(&line).is_empty(),
                "{value:?} must be reported, not silently ignored"
            );
        }
        for preference in LanguagePreference::ALL {
            assert_eq!(
                LanguagePreference::parse(preference.token()),
                Some(preference)
            );
        }
    }

    #[test]
    fn a_language_preference_reads_the_os_locale_only_for_auto() {
        use kettle_i18n::Language;
        let unread = || -> Option<String> { panic!("an explicit language must not query the OS") };
        assert_eq!(LanguagePreference::English.resolve(unread), Language::En);
        assert_eq!(LanguagePreference::Spanish.resolve(unread), Language::Es);
        assert_eq!(
            LanguagePreference::Auto.resolve(|| Some("es_MX.UTF-8".into())),
            Language::Es
        );
        assert_eq!(
            LanguagePreference::Auto.resolve(|| Some("fr-FR".into())),
            Language::En
        );
        assert_eq!(LanguagePreference::Auto.resolve(|| None), Language::En);
    }

    #[test]
    fn unknown_theme_mode_names_keep_the_appearance_defaults() {
        for (text, os_dark, key, expected) in [
            ("dark-theme = Nope", None, "dark-theme", "TokyoNight Night"),
            (
                "theme-mode = dark\ndark-theme = Nope",
                None,
                "dark-theme",
                "TokyoNight Night",
            ),
            (
                "theme-mode = light\nlight-theme = Nope",
                None,
                "light-theme",
                "Kettle Day",
            ),
            (
                "theme-mode = auto\nlight-theme = Nope",
                Some(false),
                "light-theme",
                "Kettle Day",
            ),
        ] {
            let mut cfg = Config::parse_text(text);
            if os_dark.is_some() {
                cfg.resolve_theme_mode(os_dark);
            }
            let theme = Theme::by_name(expected);
            assert_eq!(cfg.theme.palette, theme.palette, "{text}");
            assert_eq!(cfg.theme.background, theme.background, "{text}");
            assert_eq!(cfg.theme.accent, theme.accent, "{text}");
            assert_eq!(
                Config::detect_malformed_values(text),
                [format!("{key} = \"Nope\"")]
            );
            assert_eq!(cfg.theme_name, expected, "{text}");
        }
    }

    #[test]
    fn loaded_theme_modes_resolve_forced_and_current_os_choices() {
        for (mode, expected) in [("light", "TokyoNight Day"), ("dark", "TokyoNight Night")] {
            let cfg = Config::parse_text(&format!(
                "theme = Dracula\ntheme-mode = {mode}\n\
                 light-theme = tokyonight day\ndark-theme = tokyonight night\n"
            ));
            assert_eq!(cfg.theme_name, expected);
            assert_eq!(cfg.theme.background, Theme::by_name(expected).background);
        }
        let text = "theme-mode = auto\nlight-theme = tokyonight day\n\
                    dark-theme = tokyonight night\ncursor-fg-color = #ffffff\n";
        for _ in 0..2 {
            let mut cfg = Config::parse_text(text);
            cfg.resolve_theme_mode(Some(false));
            assert_eq!(cfg.theme_name, "TokyoNight Day");
            assert_eq!(
                cfg.theme.background,
                Theme::by_name("TokyoNight Day").background
            );
            assert_eq!(cfg.theme.cursor_text, Rgb::parse("#ffffff").unwrap());
        }
    }

    #[test]
    fn system_appearance_defaults_and_existing_fixed_themes() {
        for mut cfg in [
            Config::default(),
            Config::parse_text(""),
            Config::parse_text("font-size = 16"),
            Config::parse_text("theme = typo"),
        ] {
            assert_eq!(cfg.theme_mode, ThemeMode::Auto);
            assert_eq!(cfg.light_theme, "Kettle Day");
            assert_eq!(cfg.dark_theme, "TokyoNight Night");
            for (os, expected) in [
                (Some(false), "Kettle Day"),
                (Some(true), "TokyoNight Night"),
                (None, "TokyoNight Night"),
            ] {
                cfg.resolve_theme_mode(os);
                assert_eq!(cfg.theme_name, expected);
                assert_eq!(cfg.theme.background, Theme::by_name(expected).background);
            }
        }
        for text in [
            "theme = Dracula",
            "theme = TokyoNight Day",
            "theme = ",
            "palette = tokyonight_night",
        ] {
            let mut cfg = Config::parse_text(text);
            assert_eq!(cfg.theme_mode, ThemeMode::Explicit, "{text}");
            let before = (cfg.theme_name.clone(), cfg.theme.background);
            for os in [Some(false), Some(true), None] {
                cfg.resolve_theme_mode(os);
                assert_eq!((cfg.theme_name.clone(), cfg.theme.background), before);
            }
        }
        for text in [
            "theme = Dracula\ntheme-mode = auto",
            "theme_mode = auto\ntheme = Dracula",
        ] {
            let mut cfg = Config::parse_text(text);
            assert_eq!(cfg.theme_mode, ThemeMode::Auto);
            cfg.resolve_theme_mode(Some(false));
            assert_eq!(cfg.theme_name, "Kettle Day");
        }
    }

    #[test]
    fn theme_mode_parses_terminator_values() {
        use ThemeMode::*;
        assert_eq!(Config::default().theme_mode, Auto);
        for (input, want) in [
            ("theme-mode = explicit", Explicit),
            ("theme-mode = light", Light),
            ("theme-mode = dark", Dark),
            ("theme-mode = auto", Auto),
            ("theme-mode = system", Auto),
            ("theme-mode = follow-system", Auto),
            ("theme-mode = follow_system", Auto),
            // Underscore key.
            ("theme_mode = dark", Dark),
            ("theme_mode = AUTO", Auto),
            // Unknown value → default Explicit.
            ("theme-mode = garbage", Explicit),
        ] {
            let cfg = Config::parse_text(&format!("{input}\n"));
            assert_eq!(
                cfg.theme_mode, want,
                "input {input:?} should produce {want:?}"
            );
        }
    }

    /// Regression coverage for close-confirmation policy parsing.
    /// Cover all 3 modes × edge-case scope counts (0, 1, 2, large).
    #[test]
    fn ask_before_closing_should_prompt_matrix() {
        use AskBeforeClosing::*;
        // Never: never prompts, regardless of scope.
        assert!(!Never.should_prompt(0));
        assert!(!Never.should_prompt(1));
        assert!(!Never.should_prompt(2));
        assert!(!Never.should_prompt(100));
        // Always: always prompts.
        assert!(Always.should_prompt(0));
        assert!(Always.should_prompt(1));
        assert!(Always.should_prompt(2));
        assert!(Always.should_prompt(100));
        // MultipleTerminals: prompts iff scope > 1.
        assert!(!MultipleTerminals.should_prompt(0));
        assert!(!MultipleTerminals.should_prompt(1));
        assert!(MultipleTerminals.should_prompt(2));
        assert!(MultipleTerminals.should_prompt(100));
        assert!(!MultipleTerminals.asks_for_busy());
        assert!(!Always.asks_for_busy());
        assert!(!Never.asks_for_busy());
        // Busy: never prompts for scope alone, asks iff a closed pane runs a command.
        assert!(!Busy.should_prompt(1));
        assert!(!Busy.should_prompt(2));
        assert!(Busy.asks_for_busy());
        // BusyOrMultiple: the same count rule as MultipleTerminals, plus busy panes.
        assert!(!BusyOrMultiple.should_prompt(1));
        assert!(BusyOrMultiple.should_prompt(2));
        assert!(BusyOrMultiple.asks_for_busy());
    }

    /// Drift guard. Terminator's `tab_position` is kettle's
    /// `tab-bar-position`. A Terminator config that says
    /// `tab_position = bottom` (or `= hidden`) should now bind cleanly.
    #[test]
    fn tab_position_alias_parses() {
        // Terminator-spelled value applies the expected mode.
        let cfg = Config::parse_text("tab-position = bottom\n");
        assert_eq!(cfg.tab_bar_pos, TabBarPos::Bottom);
        // Underscore spelling.
        let cfg = Config::parse_text("tab_position = bottom\n");
        assert_eq!(cfg.tab_bar_pos, TabBarPos::Bottom);
        // `hidden` value flips the visibility (not the position).
        let cfg = Config::parse_text("tab-position = hidden\n");
        assert_eq!(cfg.tab_bar, TabBarMode::Off);
        // Top default preserved when not set.
        let cfg = Config::parse_text("\n");
        assert_eq!(cfg.tab_bar_pos, TabBarPos::Top);
        // left/right select a vertical tab bar, so detect_malformed_values
        // must NOT flag them.
        let bad = Config::detect_malformed_values("tab-position = left\n");
        assert!(
            !bad.iter().any(|m| m.contains("tab-position")),
            "tab-position = left should be accepted at parse time (got: {bad:?})"
        );
        let bad = Config::detect_malformed_values("tab_position = right\n");
        assert!(
            !bad.iter().any(|m| m.contains("tab_position")),
            "tab_position = right should be accepted at parse time (got: {bad:?})"
        );
    }

    /// Drift guard. Terminator's `audible_bell` doesn't
    /// map to anything kettle ships (no audio surface yet), so the
    /// parser accepts the key without setting anything. The drift
    /// guard locks in two outcomes:
    ///   - the key is recognized (the parser does not report it as unknown),
    ///     and
    ///   - the rest of the config is unaffected (no spillover
    ///     into the unified `bell` mode).
    #[test]
    fn audible_bell_parses_as_documented_noop() {
        // Default bell mode is Both; audible-bell shouldn't change it.
        let cfg = Config::parse_text("audible-bell = true\n");
        assert_eq!(cfg.bell, BellMode::Both);
        // Underscore spelling also accepted.
        let cfg = Config::parse_text("audible_bell = false\n");
        assert_eq!(cfg.bell, BellMode::Both);
        // Combined with the bell key, the canonical `bell =` arm
        // wins (audible-bell is a documented no-op).
        let cfg = Config::parse_text("bell = visual\naudible-bell = true\n");
        assert_eq!(cfg.bell, BellMode::Visual);
        // Recognized: the parser does not list it as an unknown key.
        for text in ["audible-bell = true\n", "audible_bell = false\n"] {
            let (_, unknown) = Config::parse_collect(text);
            assert!(unknown.is_empty(), "{text:?} reported unknown: {unknown:?}");
        }
    }

    /// Drift guard. Terminator-spelling aliases for kettle's
    /// canonical color / cursor / fullscreen keys. A user copying a
    /// Terminator config should bind these without rename.
    #[test]
    fn terminator_color_cursor_aliases_parse() {
        // Background + foreground aliases.
        let cfg = Config::parse_text(
            "background-color = #112233\n\
             foreground-color = #ddeeff\n",
        );
        assert_eq!(
            cfg.theme.background,
            Rgb {
                r: 0x11,
                g: 0x22,
                b: 0x33
            }
        );
        assert_eq!(
            cfg.theme.foreground,
            Rgb {
                r: 0xdd,
                g: 0xee,
                b: 0xff
            }
        );
        // Underscore form also works.
        let cfg = Config::parse_text(
            "background_color = #001100\n\
             foreground_color = #ffeedd\n",
        );
        assert_eq!(
            cfg.theme.background,
            Rgb {
                r: 0x00,
                g: 0x11,
                b: 0x00
            }
        );
        assert_eq!(
            cfg.theme.foreground,
            Rgb {
                r: 0xff,
                g: 0xee,
                b: 0xdd
            }
        );
        // cursor-shape (Terminator) maps to cursor_style (kettle).
        let cfg = Config::parse_text("cursor-shape = ibeam\n");
        assert_eq!(cfg.cursor_style, CursorStyle::Bar);
        let cfg = Config::parse_text("cursor_shape = underline\n");
        assert_eq!(cfg.cursor_style, CursorStyle::Underline);
        let cfg = Config::parse_text("cursor-shape = block\n");
        assert_eq!(cfg.cursor_style, CursorStyle::Block);
        // cursor-blink (Terminator) maps to cursor_blink (kettle).
        let cfg = Config::parse_text("cursor-blink = false\n");
        assert!(!cfg.cursor_blink);
        let cfg = Config::parse_text("cursor_blink = true\n");
        assert!(cfg.cursor_blink);
        // full-screen = true → WindowState::Fullscreen.
        let cfg = Config::parse_text("full-screen = true\n");
        assert_eq!(cfg.window_state, WindowState::Fullscreen);
        let cfg = Config::parse_text("full_screen = true\n");
        assert_eq!(cfg.window_state, WindowState::Fullscreen);
        // full-screen = false is a no-op (doesn't override existing).
        let cfg = Config::parse_text("window-state = maximise\nfull-screen = false\n");
        assert_eq!(cfg.window_state, WindowState::Maximise);
    }

    /// Drift guard. `parse_trigger_with_command` is the
    /// pure helper that splits a `trigger = REGEX :: CMD ARGS`
    /// value. Verify:
    ///   - `::` separator parsed (pattern + argv both non-empty)
    ///   - whitespace-split argv preserves order + collapses runs
    ///   - missing separator → None (caller falls back to Urgency)
    ///   - empty pattern after split → None (sentinel for malformed)
    ///   - empty argv after split → None
    #[test]
    fn parse_trigger_with_command_splits_on_double_colon() {
        use super::parse_trigger_with_command;
        // Happy path.
        let (pat, cmd) = parse_trigger_with_command("error.*panic :: notify-send oops").unwrap();
        assert_eq!(pat, "error.*panic");
        assert_eq!(cmd, vec!["notify-send", "oops"]);
        // Multiple-argument argv, tabs + multispace collapsed.
        let (pat, cmd) =
            parse_trigger_with_command("warn\\b ::   /usr/bin/say  -v Alex  warning").unwrap();
        assert_eq!(pat, "warn\\b");
        assert_eq!(cmd, vec!["/usr/bin/say", "-v", "Alex", "warning"]);
        // No separator → None (caller falls back to Urgency).
        assert!(parse_trigger_with_command("just a regex").is_none());
        // Empty pattern side → None.
        assert!(parse_trigger_with_command(" :: notify-send oops").is_none());
        // Empty argv side → None.
        assert!(parse_trigger_with_command("pattern ::").is_none());
        // Both empty → None.
        assert!(parse_trigger_with_command("::").is_none());
        // The separator is `::`, so a single `:` never splits, but a `::`
        // inside an IPv6 address in the pattern does.
        let (pat, cmd) =
            parse_trigger_with_command("from 2001:db8::1 :: logger ipv6-seen").unwrap();
        assert_eq!(pat, "from 2001:db8");
        // `::` is the split's stop sigil — `split_once` consumes only
        // the first occurrence; remaining `::` after the first match
        // survive as plain whitespace-separated argv tokens.
        assert_eq!(cmd, vec!["1", "::", "logger", "ipv6-seen"]);
        // ^ A documented limitation of the syntax. A regex that needs a
        // literal `::` can write `:[:]` or `\x3a\x3a` instead.
    }

    /// Drift guard. Terminator splits the bell into two
    /// orthogonal bools (`visible_bell`, `urgent_bell`); kettle uses
    /// a unified `bell = off | visual | attention | both`. The
    /// compatibility parser arms compose the two Terminator-style
    /// bools into the right unified mode. Idempotent; order-independent.
    #[test]
    fn visible_bell_and_urgent_bell_compose_into_bell_mode() {
        // Both true → Both.
        let cfg = Config::parse_text("visible-bell = true\nurgent-bell = true\n");
        assert_eq!(cfg.bell, BellMode::Both);
        // Only visible.
        let cfg = Config::parse_text("visible-bell = true\n");
        assert_eq!(cfg.bell, BellMode::Visual);
        // Only urgent.
        let cfg = Config::parse_text("urgent-bell = true\n");
        assert_eq!(cfg.bell, BellMode::Attention);
        // Underscore spelling works too (Terminator convention).
        let cfg = Config::parse_text("visible_bell = true\nurgent_bell = true\n");
        assert_eq!(cfg.bell, BellMode::Both);
        // Both false yields Off, replacing the default Both.
        let cfg = Config::parse_text("visible-bell = false\nurgent-bell = false\n");
        assert_eq!(cfg.bell, BellMode::Off);
        // An explicit canonical `bell = <mode>` wins over the
        // Terminator-spelled compat aliases REGARDLESS of file order.
        let cfg = Config::parse_text("bell = visual\nurgent-bell = true\n");
        assert_eq!(cfg.bell, BellMode::Visual);
        let cfg = Config::parse_text("visible-bell = true\nbell = attention\n");
        assert_eq!(cfg.bell, BellMode::Attention);
        // force-no-bell still overrides everything.
        let cfg = Config::parse_text(
            "visible-bell = true\n\
             urgent-bell = true\n\
             force-no-bell = true\n",
        );
        assert_eq!(cfg.bell, BellMode::Off);
    }

    /// Drift guard. The `BellMode::compose` helper is the
    /// pure semantics behind the urgent/visible-bell arms. Round-trip
    /// every input pair, and verify idempotency.
    #[test]
    fn bellmode_compose_is_idempotent_and_or_like() {
        use BellMode::*;
        let modes = [Off, Visual, Attention, Both];
        // Idempotent: compose(x, x) == x.
        for m in modes {
            assert_eq!(m.compose(m), m, "{m:?}.compose({m:?})");
        }
        // Identity: compose(x, Off) == x; compose(Off, x) == x.
        for m in modes {
            assert_eq!(m.compose(Off), m);
            assert_eq!(Off.compose(m), m);
        }
        // OR-like: Visual + Attention = Both (both directions).
        assert_eq!(Visual.compose(Attention), Both);
        assert_eq!(Attention.compose(Visual), Both);
        // Both absorbs everything.
        for m in modes {
            assert_eq!(Both.compose(m), Both);
            assert_eq!(m.compose(Both), Both);
        }
    }

    #[test]
    fn listed_profiles_rejects_oversized_directories() {
        for (entries, profile_files, expected) in [(1024, true, 1024), (4096, false, 1)] {
            let dir = tempdir_for("profile-listing-bounds");
            let profiles = dir.join("profiles");
            std::fs::create_dir(&profiles).unwrap();
            std::fs::write(profiles.join("work.config"), "").unwrap();
            let extension = if profile_files { "config" } else { "txt" };
            for i in 1..entries {
                std::fs::write(profiles.join(format!("p{i}.{extension}")), "").unwrap();
            }
            assert_eq!(
                Config::try_list_profiles_in(&profiles).unwrap().len(),
                expected
            );
            std::fs::write(profiles.join(format!("overflow.{extension}")), "").unwrap();
            assert!(
                Config::try_list_profiles_in(&profiles).is_err(),
                "overflow must refuse the whole scan"
            );
        }
    }

    #[test]
    fn fallible_profile_listing_distinguishes_missing_empty_and_unavailable() {
        let dir = tempdir_for("fallible-profile-listing");
        let profiles = dir.join("profiles");
        assert!(Config::try_list_profiles_in(&profiles).unwrap().is_empty());
        std::fs::create_dir(&profiles).unwrap();
        assert!(Config::try_list_profiles_in(&profiles).unwrap().is_empty());
        for name in [
            "work.config",
            "Home.config",
            "alpha.config",
            "bad name.config",
            ".config",
            "ignored.CONFIG",
        ] {
            std::fs::write(profiles.join(name), "").unwrap();
        }
        std::fs::create_dir(profiles.join("directory.config")).unwrap();
        assert_eq!(
            Config::try_list_profiles_in(&profiles).unwrap(),
            ["alpha", "Home", "work"]
        );
        let file = dir.join("not-a-directory");
        std::fs::write(&file, "").unwrap();
        assert!(Config::try_list_profiles_in(&file).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn fallible_profile_listing_follows_links_and_reports_metadata_failure() {
        use std::os::unix::fs::symlink;
        let dir = tempdir_for("fallible-profile-links");
        let profiles = dir.join("profiles");
        std::fs::create_dir(&profiles).unwrap();
        let target = dir.join("target");
        std::fs::write(&target, "").unwrap();
        symlink(&target, profiles.join("work.config")).unwrap();
        assert_eq!(Config::try_list_profiles_in(&profiles).unwrap(), ["work"]);
        std::fs::remove_file(&target).unwrap();
        assert!(Config::try_list_profiles_in(&profiles).is_err());
        let missing_link = dir.join("missing-profiles");
        symlink(dir.join("absent"), &missing_link).unwrap();
        assert!(Config::try_list_profiles_in(&missing_link).is_err());
    }

    #[test]
    fn listed_profiles_round_trip_to_their_files() {
        const CHILD: &str = "KETTLE_TEST_PROFILE_LISTING_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let names = super::Config::list_profiles();
            assert_eq!(names, ["A.b-2", "my_work"]);
            for name in names {
                let path = super::Config::path_for_profile(&name).unwrap();
                assert_eq!(
                    std::fs::read_to_string(path).unwrap(),
                    format!("{name}.config")
                );
            }
            return;
        }
        let dir = tempdir_for("profile-listing");
        let profiles = dir.join("kettle").join("profiles");
        std::fs::create_dir_all(&profiles).unwrap();
        for file in [
            ".config",
            "my work.config",
            "my_work.config",
            "caf\u{e9}.config",
            "A.b-2.config",
            "ignored.CONFIG",
        ] {
            std::fs::write(profiles.join(file), file).unwrap();
        }
        std::fs::create_dir(profiles.join("directory.config")).unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "config_tests::listed_profiles_round_trip_to_their_files",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("XDG_CONFIG_HOME", dir.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// The profile cycle order must be total, stable, and case-insensitive.
    ///
    /// `Action::NextProfile` / `PrevProfile` step through this list, so an
    /// order that depends on directory-enumeration order means the same two
    /// keypresses land somewhere different on another machine, or after an
    /// unrelated profile is added. `list_profiles` can only read the real
    /// config directory, so the rule lives in `sort_profile_names` where it can
    /// actually be checked.
    #[test]
    fn the_profile_cycle_order_does_not_depend_on_the_filesystem() {
        // Case-insensitive first: `home` sorts before `Work`, which a plain
        // bytewise sort would reverse because every uppercase letter is below
        // every lowercase one.
        let mut names = vec![
            "Work".to_string(),
            "home".to_string(),
            "Alpha".to_string(),
            "beta".to_string(),
        ];
        sort_profile_names(&mut names);
        assert_eq!(names, ["Alpha", "beta", "home", "Work"]);

        // Names that differ only in case still have ONE fixed order, or the
        // sort is not total and the cycle can wobble between runs.
        let mut names = vec!["work".to_string(), "Work".to_string(), "WORK".to_string()];
        sort_profile_names(&mut names);
        assert_eq!(names, ["WORK", "Work", "work"]);

        // Same input in any starting order lands in the same place.
        let mut reversed = vec!["work".to_string(), "WORK".to_string(), "Work".to_string()];
        sort_profile_names(&mut reversed);
        assert_eq!(
            reversed, names,
            "the order must not depend on the input order"
        );

        // Digits and separators are ordinary characters, not special cases.
        let mut names = vec![
            "dev-2".to_string(),
            "dev-10".to_string(),
            "dev-1".to_string(),
        ];
        sort_profile_names(&mut names);
        assert_eq!(
            names,
            ["dev-1", "dev-10", "dev-2"],
            "lexicographic, not numeric — but deterministic"
        );
    }

    /// Drift guard. `profile_name_from_path` is the inverse of
    /// `path_for_profile`: it should recover the bare profile name from
    /// a `<config-dir>/profiles/<name>.config` path, and return `None`
    /// for paths shaped any other way (default config, --config FILE
    /// outside `profiles/`, missing `.config` suffix, etc.). Used by
    /// `Action::NextProfile` to compute the current profile from
    /// `App::config_path` so the cycle starts at the right index.
    #[test]
    fn profile_name_from_path_inverts_path_for_profile() {
        use std::path::PathBuf;
        // Round-trip through path_for_profile.
        if let Some(p) = Config::path_for_profile("dev") {
            assert_eq!(Config::profile_name_from_path(&p).as_deref(), Some("dev"));
        }
        // Plain "kettle/config" (the default path) is NOT inside profiles/.
        let p = PathBuf::from("/home/u/.config/kettle/config");
        assert!(Config::profile_name_from_path(&p).is_none());
        // A path with a different parent dir is rejected.
        let p = PathBuf::from("/etc/kettle.d/dev.config");
        assert!(Config::profile_name_from_path(&p).is_none());
        // Inside profiles/ but missing the .config suffix is rejected.
        let p = PathBuf::from("/home/u/.config/kettle/profiles/dev");
        assert!(Config::profile_name_from_path(&p).is_none());
        // Verbatim shape: parent=profiles, filename ending in .config.
        let p = PathBuf::from("/anywhere/profiles/something.config");
        assert_eq!(
            Config::profile_name_from_path(&p).as_deref(),
            Some("something")
        );
    }

    #[test]
    fn light_and_dark_theme_parse_canonical_and_aliases() {
        // Lowercased input for a bundled theme → stored *canonical*
        // (so the runtime toggle's case-sensitive equality match
        // against `cfg.theme_name` works).
        let cfg = Config::parse_text(
            "light-theme = tokyonight day\n\
             dark-theme = tokyonight night\n",
        );
        assert_eq!(cfg.light_theme, "TokyoNight Day");
        assert_eq!(cfg.dark_theme, "TokyoNight Night");
        // Underscore spelling (Terminator convention) works too.
        let cfg = Config::parse_text(
            "light_theme = TokyoNight Day\n\
             dark_theme = TokyoNight Night\n",
        );
        assert_eq!(cfg.light_theme, "TokyoNight Day");
        assert_eq!(cfg.dark_theme, "TokyoNight Night");
        let cfg = Config::parse_text("light-theme =   my-custom-fork  \n");
        assert_eq!(cfg.light_theme, "Kettle Day");
        // An empty or whitespace-only value is ignored (the default is the
        // default side), so a later `light-theme = ` doesn't clear an
        // earlier value.
        let cfg = Config::parse_text(
            "light-theme = TokyoNight Day\n\
             light-theme =   \n",
        );
        assert_eq!(cfg.light_theme, "TokyoNight Day");
    }

    /// `--check-config` flags a `menu-item` value with no `=` after the label,
    /// an empty label, or an empty command, so the user sees the problem
    /// instead of silently getting no menu row.
    #[test]
    fn detect_malformed_values_flags_invalid_menu_item() {
        let cases = [
            "menu-item = no-separator",
            "menu-item =  = cmd",
            "menu-item = label = ",
        ];
        for case in cases {
            let bad = Config::detect_malformed_values(&format!("{case}\n"));
            assert!(
                bad.iter().any(|m| m.contains("menu-item")),
                "expected malformed-value diagnostic for {case:?}, got {bad:?}"
            );
        }
        // Well-formed line: no diagnostic.
        assert!(Config::detect_malformed_values("menu-item = ok = ls\n").is_empty());
    }

    #[test]
    fn detect_malformed_values_flags_invalid_trigger_regex() {
        // A malformed regex like `trigger = [unclosed` parses (the
        // config layer stores it as a plain string), but at runtime
        // `compile_triggers` fails `Regex::new` and the trigger never
        // fires, with only a log::warn the user rarely sees. So
        // `--check-config` must flag invalid regex.
        let bad = Config::detect_malformed_values(
            "trigger = [unclosed\n\
             trigger = (mismatched\n\
             trigger = good.*pattern\n",
        );
        // Both bad lines surface; the good one doesn't.
        assert_eq!(
            bad.iter().filter(|b| b.contains("trigger")).count(),
            2,
            "expected 2 malformed-trigger entries, got: {bad:?}"
        );
        // Valid alternation patterns must NOT be flagged; the
        // `OutputTrigger::pattern` docs give `(BUILD SUCCESSFUL|FAILED)`
        // as an example.
        let ok = Config::detect_malformed_values("trigger = (BUILD SUCCESSFUL|FAILED)\n");
        assert!(
            ok.iter().all(|b| !b.contains("trigger")),
            "valid alternation flagged as malformed: {ok:?}"
        );
    }

    // Drift guards for `persist_config_toggle`.

    /// Remove `keys` as a Reset with nothing to add does.
    fn remove(
        path: &std::path::Path,
        keys: &[&str],
    ) -> std::io::Result<Option<super::ConfigSaved>> {
        super::reset_config_setting(path, keys, &[], |_| true)
    }

    fn tempdir_for(test_name: &str) -> kettle_test_support::PrivateTempDir {
        kettle_test_support::private_tempdir(&format!("kettle-cfg-{test_name}-"))
    }

    /// Write a config fixture owner-only, as Kettle's own files are, so a
    /// reload through the trusted loader does not depend on the umask.
    fn write_private_fixture(path: &std::path::Path, text: impl AsRef<[u8]>) {
        std::fs::write(path, text).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
    }

    #[test]
    fn config_editors_preserve_ignored_sections_and_save_applying_values() {
        for prefix in [
            "",
            "[global_config]\ncursor-blink = true\nkeybind = Ctrl+Alt+R=split_right\n",
            "[profiles]\n[[default]]\ncursor-blink = true\nkeybind = Ctrl+Alt+R=split_right\n",
        ] {
            for ignored in [
                "[layouts]\n",
                "[layouts]\ncursor-blink = true\nkeybind = Ctrl+Alt+R=split_right\n",
                "[profiles]\n[[work]]\ncursor-blink = true\nkeybind = Ctrl+Alt+R=split_right\n",
                "[profiles]\n[[[default]]]\ncursor-blink = true\nkeybind = Ctrl+Alt+R=split_right\n",
            ] {
                let dir = tempdir_for("edit-section-scope");
                let path = dir.join("config");
                std::fs::write(&path, format!("{prefix}{ignored}")).unwrap();
                super::persist_config_toggle(&path, "cursor-blink", "false").unwrap();
                let text = std::fs::read_to_string(&path).unwrap();
                assert!(!super::Config::parse_text(&text).cursor_blink, "{text:?}");
                assert!(text.ends_with(ignored), "{text:?}");
                super::append_keybind(&path, "Ctrl+Alt+R", "new_tab").unwrap();
                let text = std::fs::read_to_string(&path).unwrap();
                let cfg = super::Config::parse_text(&text);
                let trigger = super::keybinds::parse_trigger("Ctrl+Alt+R").unwrap();
                assert!(!cfg.cursor_blink, "{text:?}");
                assert_eq!(cfg.keybinds.get(&trigger), Some(&super::Action::NewTab));
                assert!(text.ends_with(ignored), "{text:?}");
            }
        }
    }

    /// A Terminator `[keybindings]` line such as `new_tab = <Control>r`
    /// replaces every chord bound to its action. When the file ends in a
    /// section Kettle ignores, a saved binding goes after the applied lines,
    /// not to the top of the file, where that line would erase it.
    #[test]
    fn append_keybind_survives_terminator_action_assignments() {
        for accelerator in ["<Control>r", ""] {
            for ending in ["\n", "\r\n"] {
                let dir = tempdir_for("keybind-action-order");
                let path = dir.join("config");
                let original = format!(
                    "[keybindings]{ending}new_tab = {accelerator}{ending}[layouts]{ending}"
                );
                std::fs::write(&path, &original).unwrap();

                super::append_keybind(&path, "Ctrl+Alt+R", "new_tab").unwrap();
                let saved = std::fs::read_to_string(&path).unwrap();
                let cfg = Config::parse_text(&saved);
                let trigger = super::keybinds::parse_trigger("Ctrl+Alt+R").unwrap();
                assert_eq!(
                    cfg.keybinds.get(&trigger),
                    Some(&super::Action::NewTab),
                    "{saved:?}"
                );
                assert!(saved.ends_with(&format!("[layouts]{ending}")), "{saved:?}");
            }
        }
    }

    /// `append_keybind` appends a repeatable `keybind` line, the
    /// written line parses back to the intended binding, and re-binding the
    /// SAME trigger overwrites rather than stacking. Backs the interactive
    /// keybind editor's persistence.
    #[test]
    fn append_keybind_persists_and_parses_back() {
        let dir = tempdir_for("keybind");
        let path = dir.join("config");
        std::fs::write(&path, "font-size = 14\n").unwrap();
        // First bind.
        super::append_keybind(&path, "Ctrl+Alt+R", "split_right").expect("append");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("keybind = Ctrl+Alt+R=split_right"),
            "got: {text:?}"
        );
        assert!(text.contains("font-size = 14"), "must preserve other keys");
        // The whole config parses and the binding takes effect.
        let cfg = super::Config::parse_text(&text);
        let trig = super::keybinds::parse_trigger("Ctrl+Alt+R").unwrap();
        assert_eq!(cfg.keybinds.get(&trig), Some(&super::Action::SplitRight));
        // Re-binding the SAME trigger overwrites (no duplicate keybind lines).
        super::append_keybind(&path, "Ctrl+Alt+R", "new_tab").expect("rebind");
        let text2 = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            text2.matches("Ctrl+Alt+R=").count(),
            1,
            "re-binding the same chord must not stack lines: {text2:?}"
        );
        assert!(text2.contains("keybind = Ctrl+Alt+R=new_tab"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn append_keybind_refuses_non_utf8_existing_config() {
        let dir = tempdir_for("keybind-non-utf8");
        let path = dir.join("config");
        std::fs::write(&path, [0xff, 0xfe, b'k', b'e', b'y']).unwrap();
        let err = super::append_keybind(&path, "Ctrl+Alt+R", "split_right")
            .expect_err("non-UTF-8 config must not be overwritten");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(
            std::fs::read(&path).unwrap(),
            [0xff, 0xfe, b'k', b'e', b'y']
        );
        assert!(
            !path.with_extension("bak").exists(),
            "must not create an empty backup for unreadable existing bytes"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `append_keybind` de-dups SEMANTICALLY. Re-binding the same chord written
    /// in a different case (or a literal `=` chord) overwrites the old line
    /// instead of stacking a stale duplicate, which a first-`=` string compare
    /// would miss.
    #[test]
    fn append_keybind_dedupes_by_semantic_trigger() {
        let dir = tempdir_for("keybind-sem");
        let path = dir.join("config");
        // Existing line uses lower-case; the rebind uses canonical case —
        // different STRING, same CHORD.
        std::fs::write(&path, "keybind = ctrl+alt+r=split_right\n").unwrap();
        super::append_keybind(&path, "Ctrl+Alt+R", "new_tab").expect("rebind");
        let text = std::fs::read_to_string(&path).unwrap();
        let trig = super::keybinds::parse_trigger("Ctrl+Alt+R").unwrap();
        // Exactly one keybind line resolves to this chord (the old case-variant
        // line was de-duped, not stacked).
        let count = text
            .lines()
            .filter(|l| {
                l.trim_start().starts_with("keybind")
                    && l.split_once('=')
                        .and_then(|(_, v)| v.rsplit_once('='))
                        .and_then(|(t, _)| super::keybinds::parse_trigger(t.trim()))
                        .as_ref()
                        == Some(&trig)
            })
            .count();
        assert_eq!(
            count, 1,
            "case-variant chord must de-dup, not stack: {text:?}"
        );
        let cfg = super::Config::parse_text(&text);
        assert_eq!(
            cfg.keybinds.get(&trig),
            super::Action::from_name("new_tab").as_ref()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn persist_theme_replaces_named_palettes_and_keeps_color_overrides() {
        let dir = tempdir_for("theme-named-palette");
        let path = dir.join("config");
        let colors = "#010101:#020202:#030303:#040404:#050505:#060606:#070707:#080808";
        for original in [
            "theme = TokyoNight Night\npalette = TokyoNight Night\n".to_string(),
            format!(
                "theme = TokyoNight Night\npalette = \"tokyonight_night\"\n\
                 palette = {colors}\npalette = 4=#abcdef\n"
            ),
            "[global_config]\nfont-size = 14\n[profiles]\n[[default]]\n\
             palette = TokyoNight Night\n[[work]]\npalette = Dracula\n"
                .to_string(),
        ] {
            std::fs::write(&path, &original).unwrap();
            super::persist_config_toggle(&path, "theme", "Catppuccin Mocha").unwrap();
            let text = std::fs::read_to_string(&path).unwrap();
            let cfg = Config::parse_text(&text);
            assert_eq!(cfg.theme_name, "Catppuccin Mocha", "{text}");
            assert_eq!(
                cfg.theme.background,
                Theme::by_name("Catppuccin Mocha").background
            );
            if original.contains(colors) {
                assert!(text.contains(colors));
                assert!(text.contains("palette = 4=#abcdef"));
                assert_eq!(cfg.theme.palette[0], Rgb::new(1, 1, 1));
                assert_eq!(cfg.theme.palette[4], Rgb::new(0xab, 0xcd, 0xef));
            }
            if original.contains("[[work]]") {
                assert!(text.contains("[[work]]\npalette = Dracula\n"));
            }
        }
    }

    #[test]
    fn persist_enabled_bell_clears_force_no_bell_override() {
        let dir = tempdir_for("bell-force-override");
        let path = dir.join("config");
        for original in [
            "force-no-bell = true\nbell = off\n",
            "bell = off\nforce_no_bell = True\nforce-no-bell = true\n",
            "[profiles]\n[[default]]\nforce_no_bell = True\n\
             [[work]]\nforce-no-bell = true\n",
        ] {
            for (value, expected) in [
                ("visual", BellMode::Visual),
                ("attention", BellMode::Attention),
                ("both", BellMode::Both),
            ] {
                write_private_fixture(&path, original);
                super::persist_config_toggle(&path, "bell", value).unwrap();
                let cfg = Config::load_from(&path);
                assert_eq!(cfg.bell, expected, "saved bell mode must survive reload");
                assert!(!cfg.force_no_bell);
                if original.contains("[[work]]") {
                    assert!(
                        std::fs::read_to_string(&path)
                            .unwrap()
                            .ends_with("[[work]]\nforce-no-bell = true\n")
                    );
                }
            }
            write_private_fixture(&path, original);
            super::persist_config_toggle(&path, "bell", "off").unwrap();
            assert!(Config::load_from(&path).force_no_bell);
        }
    }

    /// `tab-position = hidden` (Terminator's spelling) hides the tab bar, the
    /// last line winning over `tab-bar`. Settings saving a shown tab bar
    /// drops such a line, or one further down hides the bar again on reload;
    /// a position line, and a hidden one when the bar is saved as off, stay.
    #[test]
    fn persist_shown_tab_bar_clears_hidden_tab_position() {
        let dir = tempdir_for("tab-bar-hidden-position");
        let path = dir.join("config");
        for original in [
            "tab-bar = always\ntab-position = hidden\n",
            "tab-bar = off\nTab_Position = Hidden\ntab-bar-position = hidden\n",
            "tab-position = left\ntab-bar = off\n",
        ] {
            for (value, expected) in [("auto", TabBarMode::Auto), ("always", TabBarMode::Always)] {
                write_private_fixture(&path, original);
                super::persist_config_toggle(&path, "tab-bar", value).unwrap();
                let text = std::fs::read_to_string(&path).unwrap();
                let cfg = Config::parse_text(&text);
                assert_eq!(cfg.tab_bar, expected, "{original:?} -> {text:?}");
                assert!(!text.to_ascii_lowercase().contains("hidden"), "{text:?}");
                if original.contains("left") {
                    assert_eq!(cfg.tab_bar_pos, TabBarPos::Left, "{text:?}");
                }
            }
        }
        let original = "tab-bar = always\ntab-position = hidden\n";
        write_private_fixture(&path, original);
        super::persist_config_toggle(&path, "tab-bar", "off").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "tab-bar = off\ntab-position = hidden\n"
        );
        // A BOM inside the file is part of the key the loader reads, an
        // unknown one that hides nothing, so the line stays.
        let original = "tab-bar = off\n\u{feff}tab-position = hidden\n";
        write_private_fixture(&path, original);
        super::persist_config_toggle(&path, "tab-bar", "always").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "tab-bar = always\n\u{feff}tab-position = hidden\n"
        );
    }

    #[test]
    fn persist_finite_scrollback_clears_infinite_override() {
        let dir = tempdir_for("finite-scrollback");
        let path = dir.join("config");
        for (key, original) in [
            (
                "scrollback",
                "scrollback_lines = 100\nscrollback_infinite = True\n",
            ),
            (
                "scrollback-limit",
                "scrollback_infinite = True\nscrollback_lines = 100\n",
            ),
            (
                "scrollback_lines",
                "[profiles]\n[[default]]\nscrollback_lines = 100\n\
              scrollback_infinite = True\nscrollback-infinite = True\n\
              [[work]]\nscrollback_infinite = True\n",
            ),
        ] {
            std::fs::write(&path, original).unwrap();
            assert_eq!(Config::parse_text(original).scrollback, INFINITE_SCROLLBACK);
            super::persist_config_toggle(&path, key, "1000").unwrap();
            let text = std::fs::read_to_string(&path).unwrap();
            assert_eq!(Config::parse_text(&text).scrollback, 1000, "{text}");
            if original.contains("[[work]]") {
                assert!(text.ends_with("[[work]]\nscrollback_infinite = True\n"));
            }
        }
    }

    /// Reset removes a key's lines, aliases spelled with underscores or a
    /// different case included, from the sections Kettle reads, and leaves
    /// the rest of the file as it was: no explicit default, and no blank
    /// line left behind from the append that added it.
    #[test]
    fn remove_config_keys_drops_the_lines_and_nothing_else() {
        let dir = tempdir_for("remove-keys");
        let path = dir.join("config");
        let original =
            "# my config\nfont-size = 18\ntheme = Dracula\n\n# padding\nwindow_padding_x = 9\n";
        write_private_fixture(&path, original);
        super::persist_config_toggle(&path, "tab-bar-position", "bottom").unwrap();
        super::persist_config_toggle(&path, "window-padding-y", "9").unwrap();
        assert!(
            remove(
                &path,
                &["tab-bar-position", "Window-Padding-X", "window-padding-y"]
            )
            .unwrap()
            .is_some()
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "# my config\nfont-size = 18\ntheme = Dracula\n\n# padding\n"
        );
        remove(&path, &["font-size"]).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, "# my config\ntheme = Dracula\n\n# padding\n");
        assert_eq!(
            Config::parse_text(&text).font_size,
            Config::default().font_size
        );
        // Nothing to remove: the file is not written.
        let before = std::fs::metadata(&path).unwrap().modified().unwrap();
        assert!(remove(&path, &["font-size"]).unwrap().is_none());
        assert_eq!(
            std::fs::metadata(&path).unwrap().modified().unwrap(),
            before
        );
        // A profile Kettle does not read keeps its line.
        let profiles =
            "font-size = 18\n[profiles]\n[[default]]\nfont-size = 16\n[[work]]\nfont-size = 20\n";
        write_private_fixture(&path, profiles);
        remove(&path, &["font-size"]).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "[profiles]\n[[default]]\n[[work]]\nfont-size = 20\n"
        );
        assert!(remove(&path, &["bad\nkey"]).is_err());
    }

    /// Removing a key leaves every unrelated byte as it was: blank lines the
    /// file ends with after a comment, and each line's own ending in a file
    /// that mixes them. Only the gap an appended key took before it goes.
    #[test]
    fn remove_config_keys_keeps_unrelated_bytes() {
        let dir = tempdir_for("remove-keys-bytes");
        let path = dir.join("config");
        for (original, expected) in [
            ("font-size = 18\n# EOF comment\n\n\n", "# EOF comment\n\n\n"),
            ("a = 1\r\nfont-size = 18\nb = 2\r\n", "a = 1\r\nb = 2\r\n"),
            ("a = 1\r\nb = 2\nfont-size = 18\r\n", "a = 1\r\nb = 2\n"),
            ("font-size = 18\na = 1", "a = 1"),
            ("a = 1\n\nfont-size = 18\n", "a = 1\n"),
            ("a = 1\n\nfont-size = 18\n\n", "a = 1\n\n"),
            // A line of spaces and tabs is the user's; so is a second
            // empty line, which the writer never adds.
            ("# owned\r\n \t\r\nfont-size = 18\r\n", "# owned\r\n \t\r\n"),
            ("a = 1\n\n\nfont-size = 18\n", "a = 1\n\n"),
            ("a = 1\n\nb = 2\n\nfont-size = 18\n", "a = 1\n\nb = 2\n"),
        ] {
            write_private_fixture(&path, original);
            remove(&path, &["font-size"]).unwrap();
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                expected,
                "{original:?}"
            );
        }
    }

    /// A Reset is one edit. Where removing the setting's lines does not give
    /// the default (another line still sets it), the default is added in the
    /// same edit, after a line such as `theme` that it must not drop. When
    /// that candidate cannot be saved, here because it would pass the size
    /// cap, the file keeps its bytes and its value: the old two-step Reset
    /// had already committed the removal, leaving the other line in force.
    #[test]
    fn reset_config_setting_commits_once_or_not_at_all() {
        let dir = tempdir_for("reset-setting");
        let path = dir.join("config");
        let auto_update = |cfg: &Config| cfg.update_policy == UpdatePolicy::Auto;
        let reset = [("update-policy", "auto")];
        let tail = "update-check = false\nupdate-policy=off\n";
        let padding = super::MAX_CONFIG_BYTES as usize - 1 - tail.len() - 2;
        let original = format!("#{}\n{tail}", "x".repeat(padding));
        assert_eq!(original.len() as u64, super::MAX_CONFIG_BYTES - 1);
        write_private_fixture(&path, &original);
        assert_eq!(
            Config::parse_text(&original).update_policy,
            UpdatePolicy::Off
        );
        assert!(
            super::reset_config_setting(&path, &["update-policy"], &reset, auto_update).is_err()
        );
        let after = std::fs::read_to_string(&path).unwrap();
        assert!(
            after == original,
            "a failed Reset changed the file: {} bytes, ending {:?}",
            after.len(),
            &after[after.len().saturating_sub(40)..]
        );
        assert_eq!(Config::load_from(&path).update_policy, UpdatePolicy::Off);
        // The same Reset in a small file adds the default after the line
        // that still sets the value.
        write_private_fixture(&path, tail);
        assert!(
            super::reset_config_setting(&path, &["update-policy"], &reset, auto_update)
                .unwrap()
                .is_some()
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, "update-check = false\n\nupdate-policy = auto\n");
        assert_eq!(Config::parse_text(&text).update_policy, UpdatePolicy::Auto);
        // A theme fixes the mode where `theme-mode` is gone: the default
        // mode is written after it, and the theme stays.
        let auto = |cfg: &Config| cfg.theme_mode == ThemeMode::Auto;
        write_private_fixture(&path, "theme = Dracula\ntheme-mode = dark\n");
        super::reset_config_setting(&path, &["theme-mode"], &[("theme-mode", "auto")], auto)
            .unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, "theme = Dracula\n\ntheme-mode = auto\n");
        // Run again, the Reset finds the default in place and writes nothing.
        assert!(
            super::reset_config_setting(&path, &["theme-mode"], &[("theme-mode", "auto")], auto)
                .unwrap()
                .is_none()
        );
        let before = std::fs::read_to_string(&path).unwrap();
        assert_eq!(before, "theme = Dracula\n\ntheme-mode = auto\n");
        assert!(
            super::reset_config_setting(&path, &["font-size"], &[("font-size", "14")], |_| true)
                .unwrap()
                .is_none()
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        // A default line that is not a valid value is refused, even where
        // the line it would replace was malformed too, the file untouched.
        let malformed = "font = Mono 18\nfont-size = garbage\n";
        write_private_fixture(&path, malformed);
        let size = DEFAULT_FONT_SIZE.to_string();
        assert!(
            super::reset_config_setting(
                &path,
                &["font-size"],
                &[("font-size", size.as_str()), ("cursor-blink", "invalid")],
                |cfg| cfg.font_size == DEFAULT_FONT_SIZE,
            )
            .is_err()
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), malformed);
        // The same lines, unneeded once removal alone restores the default,
        // are not checked: the reset goes ahead.
        write_private_fixture(&path, "font-size = 18\n");
        assert!(
            super::reset_config_setting(
                &path,
                &["font-size"],
                &[("font-size", size.as_str()), ("cursor-blink", "invalid")],
                |cfg| cfg.font_size == DEFAULT_FONT_SIZE,
            )
            .unwrap()
            .is_some()
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
        write_private_fixture(&path, &before);
        // A default that cannot be reached is refused, the file untouched.
        assert!(super::reset_config_setting(&path, &["theme-mode"], &[], |_| false).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }

    /// An older name or a Terminator key that still sets a value goes with
    /// it on Reset, so removal alone restores the default and nothing is
    /// pinned: `update-check` for `update-policy`, `clipboard` for `osc52`,
    /// Terminator's bell pair and `force_no_bell` for `bell`, and
    /// `scrollback_infinite` for the line count. A Reset of Clipboard
    /// access then fits a file at the size cap.
    #[test]
    fn reset_clears_a_settings_compatibility_keys() {
        let dir = tempdir_for("reset-compat");
        let path = dir.join("config");
        let defaults = Config::default();
        type Same = fn(&Config, &Config) -> bool;
        let cases: [(&str, &str, Same); 5] = [
            (
                "update-policy",
                "update-check = false\nupdate-policy = notify\ncheck-for-updates = no\n",
                |a, b| a.update_policy == b.update_policy,
            ),
            ("osc52", "clipboard = both\nosc52 = paste\n", |a, b| {
                a.osc52 == b.osc52
            }),
            (
                "bell",
                "[global_config]\nvisible_bell = True\nurgent_bell = False\n",
                |a, b| a.bell == b.bell,
            ),
            ("bell", "bell = both\nforce_no_bell = True\n", |a, b| {
                a.bell == b.bell && a.force_no_bell == b.force_no_bell
            }),
            (
                "scrollback",
                "scrollback_infinite = True\nscrollback_lines = 100\n",
                |a, b| a.scrollback == b.scrollback,
            ),
        ];
        for (key, original, same) in cases {
            write_private_fixture(&path, original);
            assert!(
                !same(&Config::parse_text(original), &defaults),
                "{original:?}"
            );
            let mut keys = vec![key];
            keys.extend(super::compatibility_keys(key));
            super::reset_config_setting(&path, &keys, &[], |cfg| same(cfg, &defaults))
                .unwrap_or_else(|error| panic!("{key}: {error}"));
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(
                same(&Config::parse_text(&text), &defaults),
                "{key}: {text:?}"
            );
        }
        assert!(super::compatibility_keys("font-size").is_empty());
        assert!(super::compatibility_keys("theme-mode").is_empty());
        let tail = "clipboard = both\nosc52=off\n";
        let original = format!(
            "#{}\n{tail}",
            "x".repeat(super::MAX_CONFIG_BYTES as usize - 1 - tail.len() - 2)
        );
        write_private_fixture(&path, &original);
        let mut keys = vec!["osc52"];
        keys.extend(super::compatibility_keys("osc52"));
        super::reset_config_setting(&path, &keys, &[("osc52", "copy")], |cfg| {
            cfg.osc52 == Osc52::Copy
        })
        .unwrap();
        assert_eq!(Config::load_from(&path).osc52, Osc52::Copy);
    }

    /// Once the reset file is in place, failing to sync its directory does
    /// not make the Reset a failure: it reports the file saved, warned that
    /// it may not survive a power loss, so Settings reloads it. A failure
    /// before the file is in place is an error, the file as it was.
    #[test]
    fn reset_config_setting_reports_a_saved_file_it_could_not_sync() {
        let dir = tempdir_for("reset-not-durable");
        let path = dir.join("config");
        write_private_fixture(&path, "font-size = 18\n");
        let saved = super::reset_config_setting_with(
            &path,
            &["font-size"],
            &[],
            |_| true,
            |path, bytes, options| {
                kettle_state::atomic_replace(path, bytes, options)?;
                Ok(kettle_state::Replaced::NotDurable(std::io::Error::other(
                    "injected EIO",
                )))
            },
        )
        .unwrap()
        .expect("the file changed");
        assert_eq!(
            saved.not_durable.map(|error| error.to_string()).as_deref(),
            Some("injected EIO")
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
        write_private_fixture(&path, "font-size = 18\n");
        assert!(
            super::reset_config_setting_with(
                &path,
                &["font-size"],
                &[],
                |_| true,
                |_, _, _| { Err(std::io::Error::other("rename failed")) }
            )
            .is_err()
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "font-size = 18\n");
    }

    /// Writing a new key into an empty config appends it.
    #[test]
    fn persist_config_toggle_appends_on_missing_key() {
        let dir = tempdir_for("append");
        let path = dir.join("config");
        let bak =
            super::persist_config_toggle(&path, "cursor-blink", "false").expect("persist on empty");
        let text = std::fs::read_to_string(&path).expect("read back");
        assert!(text.contains("cursor-blink = false"), "got: {text:?}");
        // First write creates the backup of the (empty) original.
        assert!(bak.exists());
        assert_eq!(std::fs::read_to_string(&bak).unwrap(), "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn persist_config_toggle_refuses_non_utf8_existing_config() {
        let dir = tempdir_for("toggle-non-utf8");
        let path = dir.join("config");
        std::fs::write(&path, [0xff, 0xfe, b'f', b'o', b'o']).unwrap();
        let err = super::persist_config_toggle(&path, "cursor-blink", "false")
            .expect_err("non-UTF-8 config must not be overwritten");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(
            std::fs::read(&path).unwrap(),
            [0xff, 0xfe, b'f', b'o', b'o']
        );
        assert!(
            !path.with_extension("bak").exists(),
            "must not create an empty backup for unreadable existing bytes"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Writing an existing key replaces only that line —
    /// every comment, blank, and other key survives byte-for-byte.
    #[test]
    fn persist_config_toggle_preserves_user_comments_and_blank_lines() {
        let dir = tempdir_for("preserve");
        let path = dir.join("config");
        let original = "# user's pristine config\n\
                        font-size = 14\n\
                        \n\
                        # cursor preferences\n\
                        cursor-blink = true\n\
                        cursor-style = beam\n\
                        \n\
                        # theme\n\
                        theme = TokyoNight Night\n";
        std::fs::write(&path, original).expect("seed");
        super::persist_config_toggle(&path, "cursor-blink", "false").expect("persist");
        let got = std::fs::read_to_string(&path).expect("read back");
        // Targeted replacement: cursor-blink line is changed, others
        // (including the inline `# theme` comment + the blank lines)
        // are byte-for-byte identical.
        let expected = "# user's pristine config\n\
                        font-size = 14\n\
                        \n\
                        # cursor preferences\n\
                        cursor-blink = false\n\
                        cursor-style = beam\n\
                        \n\
                        # theme\n\
                        theme = TokyoNight Night\n";
        assert_eq!(got, expected);
        // First-write backup holds the pre-edit content.
        let bak = path.with_extension("bak");
        assert_eq!(std::fs::read_to_string(&bak).unwrap(), original);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A second write doesn't re-overwrite the .bak so the
    /// pre-toggle-session content stays forensically intact.
    #[test]
    fn persist_config_toggle_backup_only_on_first_write() {
        let dir = tempdir_for("bak-once");
        let path = dir.join("config");
        std::fs::write(&path, "cursor-blink = true\n").expect("seed");
        super::persist_config_toggle(&path, "cursor-blink", "false").expect("first");
        let bak = path.with_extension("bak");
        // The backup snapshot is the original.
        let snapshot = std::fs::read_to_string(&bak).expect("read .bak");
        assert_eq!(snapshot, "cursor-blink = true\n");
        // Second write: backup must NOT change to the post-first-
        // write state.
        super::persist_config_toggle(&path, "cursor-blink", "true").expect("second");
        assert_eq!(std::fs::read_to_string(&bak).unwrap(), snapshot);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A write that would introduce a malformed value is rejected and the
    /// config is left unchanged, instead of being corrupted.
    #[test]
    fn persist_config_toggle_rolls_back_on_malformed_value() {
        let dir = tempdir_for("rollback");
        let path = dir.join("config");
        std::fs::write(&path, "cursor-blink = true\n").expect("seed");
        // `cursor-style = wibble` is a malformed enum value (detect flags it).
        let err = super::persist_config_toggle(&path, "cursor-style", "wibble")
            .expect_err("malformed value must be rejected");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        // The file keeps its exact pre-edit content; the bad value never lands.
        assert_eq!(
            std::fs::read_to_string(&path).expect("read"),
            "cursor-blink = true\n"
        );
        // A subsequent VALID write still succeeds and persists.
        super::persist_config_toggle(&path, "cursor-style", "bar").expect("valid write");
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("cursor-style = bar")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn persist_config_toggle_rejects_a_new_malformed_value_when_count_is_unchanged() {
        let dir = tempdir_for("malformed-count");
        let path = dir.join("config");
        let original = "cursor-style = already-invalid\nfont-size = 14\n";
        std::fs::write(&path, original).expect("seed");

        let error = super::persist_config_toggle(&path, "cursor-style", "still-invalid")
            .expect_err("a pre-existing diagnostic must not mask the replacement");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        assert!(!path.with_extension("bak").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Every spelling in `KEY_ALIASES` sets exactly what its canonical key
    /// sets, so collapsing them when saving changes nothing else.
    #[test]
    fn key_aliases_parse_as_their_canonical_key() {
        // The keybind map's order varies between runs, and no alias here
        // touches it.
        let shown = |mut cfg: super::Config| {
            cfg.keybinds.clear();
            format!("{cfg:?}")
        };
        for group in super::KEY_ALIASES {
            let value = alias_sample(group[0]).1;
            let canonical = shown(super::Config::parse_text(&format!(
                "{} = {value}",
                group[0]
            )));
            assert_ne!(
                canonical,
                shown(super::Config::default()),
                "{} = {value} must change something",
                group[0]
            );
            for alias in &group[1..] {
                let (cfg, unknown) = super::Config::parse_collect(&format!("{alias} = {value}"));
                assert!(unknown.is_empty(), "{alias} is unknown");
                assert_eq!(shown(cfg), canonical, "{alias}");
            }
        }
    }

    #[test]
    fn persist_config_toggle_collapses_cursor_blink_aliases() {
        for key in ["cursor-blink", "cursor-style-blink", "Cursor_Style_Blink"] {
            let dir = tempdir_for("toggle-blink-alias");
            let path = dir.join("config");
            std::fs::write(
                &path,
                "cursor-blink = true\nfont-size = 14\ncursor-style-blink = true\n",
            )
            .unwrap();
            super::persist_config_toggle(&path, key, "false").unwrap();
            let text = std::fs::read_to_string(&path).unwrap();
            let cfg = super::Config::parse_text(&text);
            assert!(!cfg.cursor_blink, "{text:?}");
            assert_eq!(cfg.font_size, 14.0);
            assert_eq!(text, format!("{key} = false\nfont-size = 14\n"));
        }
    }

    /// Saving any key in `KEY_ALIASES` replaces every spelling of it, so an
    /// alias line further down cannot undo the save.
    #[test]
    fn persist_config_toggle_collapses_every_alias_group() {
        for group in super::KEY_ALIASES {
            let canonical = group[0];
            let last = group[group.len() - 1];
            let dir = tempdir_for("toggle-alias-group");
            let path = dir.join("config");
            let (old, new) = alias_sample(canonical);
            std::fs::write(
                &path,
                format!("{canonical} = {old}\nfont-size = 14\n{last} = {old}\n"),
            )
            .unwrap();
            super::persist_config_toggle(&path, canonical, new).unwrap();
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                format!("{canonical} = {new}\nfont-size = 14\n"),
                "{group:?}"
            );
        }
    }

    /// Settings saves OSC 52 as `osc52`, and the parser reads the older
    /// `clipboard` spelling in the same arm, the last line winning. A save
    /// replaces a `clipboard` line too, so one further down the file cannot
    /// undo what Settings just wrote.
    #[test]
    fn saving_osc52_replaces_a_later_clipboard_line() {
        let dir = tempdir_for("toggle-osc52-clipboard");
        let path = dir.join("config");
        write_private_fixture(&path, "osc52 = copy\nfont-size = 14\nclipboard = off\n");
        super::persist_config_toggle(&path, "osc52", "both").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            super::Config::parse_text(&text).osc52,
            super::Osc52::Both,
            "{text:?}"
        );
        assert_eq!(text, "osc52 = both\nfont-size = 14\n");
    }

    /// Two valid values for a canonical key in `KEY_ALIASES`, the second one
    /// not its default.
    fn alias_sample(key: &str) -> (&'static str, &'static str) {
        match key {
            "cursor-style" => ("underline", "beam"),
            "scrollback" => ("4000", "5000"),
            "osc52" => ("paste", "both"),
            "scrollback-bytes" => ("524288", "1048576"),
            "tab-bar-position" => ("left", "bottom"),
            "window-padding-x" | "window-padding-y" => ("5", "7"),
            _ => ("true", "false"),
        }
    }

    /// Key normalization treats `cursor-blink` /
    /// `cursor_blink` / `Cursor-Blink` as the same line so a user
    /// who hand-edited with underscores doesn't get a duplicate
    /// when the menu toggle uses hyphens.
    #[test]
    fn persist_config_toggle_treats_dash_and_underscore_as_equivalent() {
        let dir = tempdir_for("normalize");
        let path = dir.join("config");
        std::fs::write(&path, "cursor_blink = true\n").expect("seed");
        super::persist_config_toggle(&path, "cursor-blink", "false").expect("persist");
        let got = std::fs::read_to_string(&path).expect("read");
        // Exactly one line; rewritten in the form requested.
        let lines: Vec<&str> = got.lines().filter(|l| !l.trim().is_empty()).collect();
        assert_eq!(lines.len(), 1, "got multiple lines: {got:?}");
        assert_eq!(lines[0], "cursor-blink = false");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A config that already has duplicate lines for the same key must
    /// collapse to exactly ONE line after a toggle, so duplicates don't pile
    /// up. The parser is last-wins, so this pins the on-disk de-duplication,
    /// not behavior.
    #[test]
    fn persist_config_toggle_collapses_duplicate_keys_to_one() {
        let dir = tempdir_for("dedup");
        let path = dir.join("config");
        // Seed with duplicates (dash + underscore forms both match) around
        // an unrelated line that must survive untouched.
        std::fs::write(
            &path,
            "cursor-blink = true\nfont-size = 14\ncursor_blink = false\n",
        )
        .expect("seed");
        super::persist_config_toggle(&path, "cursor-blink", "false").expect("persist");
        let got = std::fs::read_to_string(&path).expect("read");
        let lines: Vec<&str> = got.lines().filter(|l| !l.trim().is_empty()).collect();
        // Exactly one cursor-blink line remains, with the new value.
        let cb: Vec<&&str> = lines
            .iter()
            .filter(|l| {
                let k = l.split('=').next().unwrap_or("").trim();
                k == "cursor-blink" || k == "cursor_blink"
            })
            .collect();
        assert_eq!(cb.len(), 1, "duplicates not collapsed: {got:?}");
        assert_eq!(*cb[0], "cursor-blink = false");
        // The unrelated key is preserved.
        assert!(
            lines.contains(&"font-size = 14"),
            "unrelated key dropped: {got:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Paths containing `..` are refused. The Preferences
    /// menu would never construct such a path, but a hostile or
    /// scripted call must not be able to escape the config dir.
    #[test]
    fn persist_config_toggle_refuses_traversal_paths() {
        let dir = tempdir_for("traversal");
        let bad = dir.join("..").join("hostile");
        let err =
            super::persist_config_toggle(&bad, "x", "y").expect_err("traversal should be refused");
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn persist_config_toggle_preserves_utf16_encoding_and_exact_backup() {
        let dir = tempdir_for("toggle-utf16");
        let path = dir.join("config");
        let original = "# PowerShell 5.1\r\ncursor-blink = true\r\n";
        let mut bytes = vec![0xff, 0xfe];
        for unit in original.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        std::fs::write(&path, &bytes).unwrap();

        let backup = super::persist_config_toggle(&path, "cursor-blink", "false").unwrap();
        assert_eq!(std::fs::read(backup).unwrap(), bytes);
        let written = std::fs::read(&path).unwrap();
        assert!(written.starts_with(&[0xff, 0xfe]));
        let decoded = super::ConfigDocument::decode(written).unwrap();
        assert!(decoded.text.contains("cursor-blink = false"));
        assert!(!decoded.text.contains("cursor-blink = true"));
        assert_eq!(decoded.text, "# PowerShell 5.1\r\ncursor-blink = false\r\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn persist_config_toggle_preserves_existing_config_permissions() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempdir_for("toggle-mode");
        let path = dir.join("config");
        std::fs::write(&path, "cursor-blink = true\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();

        super::persist_config_toggle(&path, "cursor-blink", "false").unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o640
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_editors_preserve_crlf_in_untouched_lines() {
        let dir = tempdir_for("toggle-crlf");
        let path = dir.join("config");
        std::fs::write(
            &path,
            b"# keep me byte-for-byte\r\ncursor-blink = true\r\nfont-size = 14\r\n",
        )
        .unwrap();

        super::persist_config_toggle(&path, "cursor-blink", "false").unwrap();
        assert_eq!(
            std::fs::read(&path).unwrap(),
            b"# keep me byte-for-byte\r\ncursor-blink = false\r\nfont-size = 14\r\n"
        );

        super::append_keybind(&path, "Ctrl+Alt+R", "new_tab").unwrap();
        let written = std::fs::read(&path).unwrap();
        assert_eq!(
            written,
            b"# keep me byte-for-byte\r\ncursor-blink = false\r\nfont-size = 14\r\n\r\nkeybind = Ctrl+Alt+R=new_tab\r\n"
        );
        assert!(!written.windows(2).any(|pair| pair == b"\n\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn persist_config_toggle_updates_symlink_target_without_replacing_link() {
        use std::os::unix::fs::symlink;
        let dir = tempdir_for("toggle-symlink");
        let target = dir.join("managed-config");
        let path = dir.join("config");
        std::fs::write(&target, "cursor-blink = true\n").unwrap();
        symlink(&target, &path).unwrap();

        let backup = super::persist_config_toggle(&path, "cursor-blink", "false").unwrap();
        assert!(
            std::fs::symlink_metadata(&path)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "cursor-blink = false\n"
        );
        assert_eq!(
            backup.canonicalize().unwrap(),
            target.with_extension("bak").canonicalize().unwrap()
        );
        assert_eq!(
            std::fs::read_to_string(backup).unwrap(),
            "cursor-blink = true\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_editors_give_up_soon_when_the_lock_is_held() {
        let dir = tempdir_for("edit-held-lock");
        let path = dir.join("config");
        let original = "cursor-blink = true\n";
        std::fs::write(&path, original).unwrap();
        let holder =
            kettle_state::ExclusiveFileLock::acquire(&path.with_extension("lock")).unwrap();
        let worker_path = path.clone();
        let (send, receive) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let toggle = super::persist_config_toggle(&worker_path, "cursor-blink", "false");
            let keybind = super::append_keybind(&worker_path, "Ctrl+Alt+R", "new_tab");
            send.send((toggle, keybind)).unwrap();
        });
        let result = receive.recv_timeout(std::time::Duration::from_secs(2));
        drop(holder);
        worker.join().unwrap();
        let (toggle, keybind) = result.expect("config editors must not wait for the held lock");
        assert_eq!(toggle.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
        assert_eq!(keybind.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        assert!(!path.with_extension("bak").exists());
        super::persist_config_toggle(&path, "cursor-blink", "false").unwrap();
        super::append_keybind(&path, "Ctrl+Alt+R", "new_tab").unwrap();
    }

    #[test]
    fn config_edit_refuses_to_overwrite_an_external_change() {
        let dir = tempdir_for("toggle-external-change");
        let path = dir.join("config");
        std::fs::write(&path, "cursor-blink = true\n").unwrap();
        let edit = super::ConfigEdit::begin(&path).unwrap();
        std::fs::write(&path, "# changed elsewhere\ncursor-blink = true\n").unwrap();
        let error = edit.commit("cursor-blink = false\n").unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "# changed elsewhere\ncursor-blink = true\n"
        );
        assert!(!path.with_extension("bak").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_editors_enforce_the_encoded_size_cap_before_backup() {
        for (bom, width) in [
            (&[][..], 1),
            (&[0xef, 0xbb, 0xbf][..], 1),
            (&[0xff, 0xfe][..], 2),
            (&[0xfe, 0xff][..], 2),
        ] {
            for append in [false, true] {
                let dir = tempdir_for("edit-size-cap");
                let path = dir.join("config");
                let document = super::ConfigDocument::decode(bom.to_vec()).unwrap();
                let text_len = (super::MAX_CONFIG_BYTES as usize - bom.len()) / width;
                let mut text = String::from("cursor-blink = true\n#");
                text.push_str(&"x".repeat(text_len - text.len() - 1));
                text.push('\n');
                let original = document.encode(&text);
                assert_eq!(original.len() as u64, super::MAX_CONFIG_BYTES);
                std::fs::write(&path, &original).unwrap();
                let result = if append {
                    super::append_keybind(&path, "Ctrl+Alt+R", "new_tab")
                } else {
                    super::persist_config_toggle(&path, "cursor-blink", "false")
                };
                assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
                assert_eq!(std::fs::read(&path).unwrap(), original);
                assert!(!path.with_extension("bak").exists());
                let loaded = super::ConfigDocument::read(&path).unwrap();
                assert!(super::Config::parse_text(&loaded.text).cursor_blink);
                super::persist_config_toggle(&path, "cursor-blink", "true").unwrap();
                assert_eq!(std::fs::read(&path).unwrap(), original);
            }
        }
    }

    #[test]
    fn config_document_rejects_oversized_and_non_regular_files() {
        let dir = tempdir_for("bounded-config-read");
        let oversized = dir.join("oversized-config");
        std::fs::File::create(&oversized)
            .unwrap()
            .set_len(super::MAX_CONFIG_BYTES + 1)
            .unwrap();
        let error = super::ConfigDocument::read(&oversized)
            .err()
            .expect("an oversized config must be rejected");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);

        let non_regular = dir.join("config-directory");
        std::fs::create_dir(&non_regular).unwrap();
        let error = super::ConfigDocument::read(&non_regular)
            .err()
            .expect("a config directory must be rejected");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_edit_refuses_an_oversized_external_replacement() {
        let dir = tempdir_for("toggle-oversized-external-change");
        let path = dir.join("config");
        std::fs::write(&path, "cursor-blink = true\n").unwrap();
        let edit = super::ConfigEdit::begin(&path).unwrap();
        std::fs::File::create(&path)
            .unwrap()
            .set_len(super::MAX_CONFIG_BYTES + 1)
            .unwrap();

        let error = edit.commit("cursor-blink = false\n").unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(
            std::fs::metadata(&path).unwrap().len(),
            super::MAX_CONFIG_BYTES + 1
        );
        assert!(!path.with_extension("bak").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn config_reads_reject_symlinks_and_external_symlink_replacements() {
        use std::os::unix::fs::symlink;

        let dir = tempdir_for("toggle-symlink-swap");
        let target = dir.join("target-config");
        let link = dir.join("linked-config");
        std::fs::write(&target, "cursor-blink = true\n").unwrap();
        symlink(&target, &link).unwrap();
        let error = super::ConfigDocument::read(&link)
            .err()
            .expect("the bounded reader must not follow a symlink");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);

        let path = dir.join("config");
        std::fs::write(&path, "font-size = 14\n").unwrap();
        let edit = super::ConfigEdit::begin(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        symlink(&target, &path).unwrap();
        let error = edit.commit("font-size = 15\n").unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "cursor-blink = true\n"
        );
        assert!(
            std::fs::symlink_metadata(&path)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(!path.with_extension("bak").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Regression guard: a dotfile-manager setup where the config file is a
    /// symlink into a tracked repo must still load on startup. The low-level
    /// reader is `O_NOFOLLOW`, so `load_from_with_diagnostics` resolves the
    /// link to its regular target first — the read path must agree with the
    /// write path (`ConfigEdit::begin`), which already follows the link.
    #[cfg(unix)]
    #[test]
    fn startup_load_follows_symlinked_config_to_regular_target() {
        use std::os::unix::fs::symlink;

        let dir = tempdir_for("startup-symlink-follow");
        let target = dir.join("real-config");
        let link = dir.join("config");
        let mut created = kettle_state::create_private_file_new(&target).unwrap();
        std::io::Write::write_all(&mut created, b"font-size = 17\n").unwrap();
        drop(created);
        symlink(&target, &link).unwrap();

        let (cfg, _unknown, _malformed) = super::Config::load_from_with_diagnostics(&link);
        assert_eq!(
            cfg.font_size, 17.0,
            "a symlinked config must be read through, not silently defaulted"
        );

        // A symlink whose target is a directory (not a regular file) still
        // degrades to defaults rather than erroring the whole load.
        let dir_target = dir.join("a-directory");
        std::fs::create_dir(&dir_target).unwrap();
        let bad_link = dir.join("config-to-dir");
        symlink(&dir_target, &bad_link).unwrap();
        let (defaulted, _, _) = super::Config::load_from_with_diagnostics(&bad_link);
        assert_eq!(defaulted.font_size, Config::default().font_size);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// GNU Stow and a manual `ln -s` make `~/.config/kettle` itself a link
    /// into a dotfiles repository. The implicit config is read through it
    /// rather than silently replaced by defaults.
    #[cfg(unix)]
    #[test]
    fn config_load_follows_a_symlinked_config_directory() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};

        let root = tempdir_for("config-directory-link");
        let tracked = root.join("dotfiles/kettle");
        let config_home = root.join(".config");
        std::fs::create_dir_all(&tracked).unwrap();
        std::fs::create_dir_all(&config_home).unwrap();
        for dir in [&root.join("dotfiles"), &tracked, &config_home] {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        write_private_fixture(&tracked.join("config"), "font-size = 17\n");
        let namespace = config_home.join("kettle");
        symlink("../dotfiles/kettle", &namespace).unwrap();
        let path = namespace.join("config");

        let loaded =
            super::Config::read_from_with_trust(&path, super::ConfigTrust::VerifyDirectory)
                .expect("the user's own config-directory link must be followed");
        assert_eq!(loaded.config.font_size, 17.0);
        assert_eq!(super::Config::load_from(&path).font_size, 17.0);
    }

    #[cfg(unix)]
    #[test]
    fn implicit_config_rejects_an_untrusted_directory_but_explicit_path_loads() {
        use std::os::unix::fs::PermissionsExt as _;

        let root = tempdir_for("config-trust-provenance");
        let shared = root.join("shared");
        std::fs::create_dir(&shared).unwrap();
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o775)).unwrap();
        let path = shared.join("config");
        std::fs::write(&path, "font-size = 19\n").unwrap();

        let error = super::Config::read_from_with_trust(&path, super::ConfigTrust::VerifyDirectory)
            .err()
            .expect("an implicitly discovered config in a writable directory must be refused");
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);

        let loaded = super::Config::read_from_with_trust(&path, super::ConfigTrust::ExplicitPath)
            .expect("--config is an explicit trust grant");
        assert_eq!(loaded.config.font_size, 19.0);
    }

    #[cfg(unix)]
    #[test]
    fn implicit_symlinked_config_checks_the_target_directory() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};

        let root = tempdir_for("config-trust-symlink-target");
        let shared = root.join("shared");
        std::fs::create_dir(&shared).unwrap();
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o775)).unwrap();
        let target = shared.join("config");
        std::fs::write(&target, "font-size = 21\n").unwrap();
        let link = root.join("config");
        symlink(&target, &link).unwrap();

        let error = super::Config::read_from_with_trust(&link, super::ConfigTrust::VerifyDirectory)
            .err()
            .expect("the safe link directory must not hide a writable target directory");
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);

        let loaded = super::Config::read_from_with_trust(&link, super::ConfigTrust::ExplicitPath)
            .expect("an explicit config may point into a shared project");
        assert_eq!(loaded.config.font_size, 21.0);
    }

    #[test]
    fn config_editors_reject_line_injection() {
        let dir = tempdir_for("toggle-line-injection");
        let path = dir.join("config");
        let error = super::persist_config_toggle(&path, "cursor-blink", "false\ntheme = hostile")
            .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        let error = super::append_keybind(&path, "Ctrl+R\nfont-size = 99", "new_tab").unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rebind_keybind_batches_large_action_binding_sets() {
        let dir = tempdir_for("keybind-large-rebind");
        let path = dir.join("config");
        let mut original = "# unrelated settings\n".repeat(5000);
        let stale: Vec<String> = (0..2048)
            .map(|i| format!("Ctrl+{}", char::from_u32(0x4e00 + i).unwrap()))
            .collect();
        for chord in &stale {
            original.push_str(&format!("keybind = {chord}=new_tab\n"));
        }
        assert!(Config::detect_malformed_values(&original).is_empty());
        write_private_fixture(&path, &original);
        let start = std::time::Instant::now();
        super::rebind_keybind(&path, &stale, "Ctrl+Alt+R", "new_tab").unwrap();
        let elapsed = start.elapsed();
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "rebinding a bounded config must finish within 5 seconds, took {elapsed:?}"
        );
        let cfg = Config::load_from(&path);
        for chord in &stale {
            assert!(
                !cfg.keybinds
                    .contains_key(&keybinds::parse_trigger(chord).unwrap())
            );
        }
        assert_eq!(
            cfg.keybinds
                .get(&keybinds::parse_trigger("Ctrl+Alt+R").unwrap()),
            Some(&Action::NewTab)
        );
        assert_eq!(
            std::fs::read_to_string(path.with_extension("bak")).unwrap(),
            original
        );
    }

    #[test]
    fn rebind_keybind_preserves_sections_and_last_semantic_binding() {
        let dir = tempdir_for("keybind-batch-sections");
        let path = dir.join("config");
        for ending in ["\n", "\r\n"] {
            let ignored = format!("[layouts]{ending}keybind = Ctrl+Alt+R=copy{ending}");
            let original = format!(
                "# keep{ending}keybind = Ctrl+Alt+R=split_right{ending}\
                 [keybindings]{ending}new_tab = <Control>equal{ending}{ignored}"
            );
            write_private_fixture(&path, &original);
            super::rebind_keybind(
                &path,
                &["Ctrl+Equal".into(), "ctrl+=".into(), "Ctrl+Alt+R".into()],
                "ctrl+=",
                "new_tab",
            )
            .unwrap();
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(text.ends_with(&ignored), "{text:?}");
            assert!(text.starts_with(&format!("# keep{ending}")));
            let entries = parse::parse(&text);
            assert_eq!(
                entries
                    .iter()
                    .filter(|entry| entry.key == "keybind")
                    .count(),
                2
            );
            let cfg = Config::load_from(&path);
            assert_eq!(
                cfg.keybinds
                    .get(&keybinds::parse_trigger("Ctrl+Equal").unwrap()),
                Some(&Action::NewTab)
            );
            assert!(
                !cfg.keybinds
                    .contains_key(&keybinds::parse_trigger("Ctrl+Alt+R").unwrap())
            );
            let error = super::rebind_keybind(&path, &["Ctrl+Equal".into()], "Ctrl+R", "invalid")
                .unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }
    }

    #[test]
    fn unbind_keybinds_and_reset_keybind_restore_clean_defaults() {
        let dir = tempdir_for("keybind-unbind-reset");
        let path = dir.join("config");
        let base = "font-size = 15\n";
        write_private_fixture(&path, base);

        let default_chords: Vec<String> = keybinds::defaults()
            .iter()
            .filter(|(_, a)| **a == Action::ToggleZoom)
            .map(|(t, _)| t.label())
            .collect();
        super::rebind_keybind(&path, &default_chords, "Ctrl+Alt+Z", "toggle_zoom").unwrap();
        let after_rebind = Config::load_from(&path);
        assert!(after_rebind.keybinds.values().all(|a| {
            *a != Action::ToggleZoom
                || after_rebind
                    .keybinds
                    .get(&keybinds::parse_trigger("Ctrl+Alt+Z").unwrap())
                    == Some(a)
        }));

        let current_chords: Vec<String> = after_rebind
            .keybinds
            .iter()
            .filter(|(_, a)| **a == Action::ToggleZoom)
            .map(|(t, _)| t.label())
            .collect();
        super::unbind_keybinds(&path, &current_chords).unwrap();
        let after_unbind = Config::load_from(&path);
        assert!(
            after_unbind
                .keybinds
                .values()
                .all(|a| *a != Action::ToggleZoom)
        );

        // Reset after rebinding restores defaults cleanly and strips temporary lines.
        let path_clean = dir.join("config-clean");
        write_private_fixture(&path_clean, base);
        super::rebind_keybind(&path_clean, &default_chords, "Ctrl+Alt+Z", "toggle_zoom").unwrap();
        assert!(
            super::reset_keybind(&path_clean, "toggle_zoom")
                .unwrap()
                .is_some()
        );
        assert_eq!(std::fs::read_to_string(&path_clean).unwrap(), base);
        assert!(
            super::reset_keybind(&path_clean, "toggle_zoom")
                .unwrap()
                .is_none()
        );

        // Reset after unbind restores default bindings too.
        assert!(
            super::reset_keybind(&path, "toggle_zoom")
                .unwrap()
                .is_some()
        );
        let after_reset = Config::load_from(&path);
        assert_eq!(
            after_reset
                .keybinds
                .iter()
                .filter(|(_, a)| **a == Action::ToggleZoom)
                .map(|(t, _)| *t)
                .collect::<std::collections::HashSet<_>>(),
            keybinds::defaults()
                .into_iter()
                .filter_map(|(t, a)| (a == Action::ToggleZoom).then_some(t))
                .collect::<std::collections::HashSet<_>>()
        );
        assert!(
            super::reset_keybind(&path, "toggle_zoom")
                .unwrap()
                .is_none()
        );

        // Under `keybind = clear`, reset explicitly restores defaults without disturbing `clear`.
        let cleared = "keybind = clear\nkeybind = Ctrl+Alt+Z=toggle_zoom\n";
        write_private_fixture(&path, cleared);
        assert!(
            super::reset_keybind(&path, "toggle_zoom")
                .unwrap()
                .is_some()
        );
        let restored = Config::load_from(&path);
        let default_set: std::collections::HashSet<_> = keybinds::defaults()
            .into_iter()
            .filter_map(|(t, a)| (a == Action::ToggleZoom).then_some(t))
            .collect();
        let actual_set: std::collections::HashSet<_> = restored
            .keybinds
            .into_iter()
            .filter_map(|(t, a)| (a == Action::ToggleZoom).then_some(t))
            .collect();
        assert_eq!(actual_set, default_set);

        // Quoted keybinds, unbind aliases (`none`/`ignore`/empty), and Terminator
        // `[keybindings]` lines targeting the action must all clear cleanly, while
        // `[global_config]\nfull_screen = ...` outside `[keybindings]` stays intact.
        let mixed = concat!(
            "full_screen = true\n",
            "keybind = \"Ctrl+Alt+Z=toggle_zoom\"\n",
            "keybind = \"Ctrl+Shift+X=none\"\n",
            "[keybindings]\n",
            "toggle_zoom = \"<Control><Alt>m\"\n",
            "full_screen = \"\"\n",
        );
        write_private_fixture(&path, mixed);
        assert!(
            super::reset_keybind(&path, "toggle_zoom")
                .unwrap()
                .is_some()
        );
        let after_zoom = std::fs::read_to_string(&path).unwrap();
        assert!(after_zoom.contains("full_screen = true\n"));
        assert!(after_zoom.contains("full_screen = \"\"\n"));
        assert!(!after_zoom.contains("Ctrl+Alt+Z"));
        assert!(!after_zoom.contains("toggle_zoom"));
        assert!(!after_zoom.contains("Ctrl+Shift+X=none"));

        assert!(
            super::reset_keybind(&path, "toggle_fullscreen")
                .unwrap()
                .is_some()
        );
        let after_fs = std::fs::read_to_string(&path).unwrap();
        assert!(after_fs.contains("full_screen = true\n"));
        assert!(!after_fs.contains("full_screen = \"\"\n"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The parser reads Terminator's `action = accelerator` line in every
    /// section it applies, flat files included, so Reset must remove it there
    /// too. Left in place, it made Reset append an unbind and an explicit
    /// default instead: the row stayed customized, a second Reset did
    /// nothing, and the chord no longer followed the defaults.
    #[test]
    fn reset_keybind_removes_bare_action_lines_wherever_the_parser_reads_them() {
        let dir = tempdir_for("keybind-reset-bare-action");
        let path = dir.join("config");
        let holds_default = |cfg: &Config| {
            let actual: HashSet<_> = cfg
                .keybinds
                .iter()
                .filter_map(|(t, a)| (*a == Action::ToggleZoom).then_some(*t))
                .collect();
            let default: HashSet<_> = keybinds::defaults()
                .into_iter()
                .filter_map(|(t, a)| (a == Action::ToggleZoom).then_some(t))
                .collect();
            actual == default && default.iter().all(|t| !cfg.keybinds_declared.contains(t))
        };
        for (text, want) in [
            ("toggle_zoom = <Control><Alt>m\n", ""),
            (
                "# mine\nfont-size = 15\n\ntoggle-zoom = \"<Control><Alt>m\"\n",
                "# mine\nfont-size = 15\n",
            ),
            // Terminator's "disabled": an empty accelerator unbinds the action.
            ("font-size = 15\ntoggle_zoom =\n", "font-size = 15\n"),
            (
                "[global_config]\ntoggle_zoom = <Control><Alt>m\n",
                "[global_config]\n",
            ),
            (
                "[profiles]\n  [[default]]\n    toggle_zoom = <Control><Alt>m\n",
                "[profiles]\n  [[default]]\n",
            ),
        ] {
            write_private_fixture(&path, text);
            assert!(!holds_default(&Config::load_from(&path)), "{text:?}");
            assert!(
                super::reset_keybind(&path, "toggle_zoom")
                    .unwrap()
                    .is_some(),
                "{text:?}"
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), want, "{text:?}");
            assert!(holds_default(&Config::load_from(&path)), "{text:?}");
            assert!(
                super::reset_keybind(&path, "toggle_zoom")
                    .unwrap()
                    .is_none(),
                "{text:?}"
            );
        }

        // Lines the parser reads as settings, or not at all, are not
        // overrides: a top-level `full_screen` is the start-fullscreen
        // setting, `palette` is the colour setting in every section, and a
        // profile other than the default one is never applied.
        for (text, action) in [
            (
                "full_screen = true\nfull_screen =\nfull_screen = <F11>\n",
                "toggle_fullscreen",
            ),
            (
                "[global_config]\nfull_screen = <F11>\n",
                "toggle_fullscreen",
            ),
            (
                "[keybindings]\npalette = <Control><Shift>p\n",
                "command_palette",
            ),
            (
                "[profiles]\n[[work]]\ntoggle_zoom = <Control><Alt>m\n",
                "toggle_zoom",
            ),
        ] {
            write_private_fixture(&path, text);
            assert!(
                super::reset_keybind(&path, action).unwrap().is_none(),
                "{text:?}"
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Drift guard: `bare_action_binding` names a line as a binding exactly
    /// when the parser binds it, for every action name and section, so Reset
    /// removes what the parser reads as a shortcut and nothing it reads as a
    /// setting.
    #[test]
    fn bare_action_binding_agrees_with_the_parser() {
        let chord = "<Control><Alt><Shift>F12";
        let trigger = keybinds::parse_trigger(chord).expect("chord parses");
        let defaults = keybinds::defaults();
        assert!(
            !defaults.contains_key(&trigger),
            "the probe chord must be unbound"
        );
        let mut settings = Vec::new();
        for name in keybinds::action_names() {
            let act = Action::from_name(name).expect("listed actions resolve");
            let has_default = defaults.values().any(|a| *a == act);
            for (header, in_keybindings) in [
                ("", false),
                ("[global_config]\n", false),
                ("[keybindings]\n", true),
            ] {
                let bound = Config::parse_text(&format!("{header}{name} = {chord}\n"))
                    .keybinds
                    .get(&trigger)
                    == Some(&act);
                assert_eq!(
                    super::bare_action_binding(name, chord, in_keybindings),
                    bound.then(|| act.clone()),
                    "{header:?} {name}"
                );
                if !bound {
                    settings.push(format!("{header}{name}"));
                }
                if has_default {
                    let unbound = !Config::parse_text(&format!("{header}{name} =\n"))
                        .keybinds
                        .values()
                        .any(|a| *a == act);
                    assert_eq!(
                        super::bare_action_binding(name, "", in_keybindings).is_some(),
                        unbound,
                        "{header:?} {name} ="
                    );
                }
            }
        }
        settings.sort();
        assert_eq!(
            settings,
            [
                "[global_config]\nfull_screen",
                "[global_config]\npalette",
                "[keybindings]\npalette",
                "full_screen",
                "palette",
            ],
            "action names the parser reads as settings"
        );
    }

    #[test]
    fn unbind_keybinds_at_size_cap_is_atomic() {
        let dir = tempdir_for("keybind-unbind-size-cap");
        let path = dir.join("config");
        let mut original = String::from("keybind = Ctrl+Alt+R=copy\n#");
        original.push_str(&"x".repeat(1024 * 1024 - original.len() - 1));
        original.push('\n');
        write_private_fixture(&path, &original);
        assert!(super::unbind_keybinds(&path, &["Ctrl+Alt+R".into()]).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn append_keybind_rejects_unknown_action_before_commit() {
        let dir = tempdir_for("keybind-invalid-action");
        let path = dir.join("config");
        std::fs::write(&path, "font-size = 14\n").unwrap();
        let error = super::append_keybind(&path, "Ctrl+Alt+R", "not_a_real_action").unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "font-size = 14\n");
        assert!(!path.with_extension("bak").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod terminator_import_tests {
    use super::*;

    /// An explicit `font-family` or `font-size` wins over `font` in either line
    /// order, `font` still fills what they leave unset, and its size is clamped
    /// like `font-size`.
    #[test]
    fn explicit_font_keys_win_over_font_in_any_order() {
        for text in [
            "font-family = Hack\nfont-size = 11\nfont = Mono 10\n",
            "font = Mono 10\nfont-family = Hack\nfont-size = 11\n",
        ] {
            let cfg = Config::parse_text(text);
            assert_eq!(cfg.font_family, "Hack", "{text:?}");
            assert_eq!(cfg.font_size, 11.0, "{text:?}");
        }
        let family_only = Config::parse_text("font-family = Hack\nfont = Mono 10\n");
        assert_eq!(family_only.font_family, "Hack");
        assert_eq!(family_only.font_size, 10.0);
        assert_eq!(Config::parse_text("font = Mono 500\n").font_size, 72.0);
        let bad = Config::detect_malformed_values("font = Mono 500\nfont = Mono 10\n");
        assert_eq!(bad.len(), 1, "only the out-of-range size: {bad:?}");
        assert!(bad[0].contains("font"));
    }

    #[test]
    fn terminator_punctuation_accelerators_replace_defaults() {
        for (name, key) in [("comma", ','), ("period", '.'), ("bracketleft", '[')] {
            let (cfg, unknown) =
                Config::parse_collect(&format!("[keybindings]\nnew_tab = <Control>{name}\n"));
            assert!(unknown.is_empty(), "{name}: {unknown:?}");
            assert_eq!(
                cfg.keybinds.get(&Trigger::new(Mods::CTRL, Key::Char(key))),
                Some(&Action::NewTab),
                "{name} must import as its punctuation key"
            );
            assert!(
                !cfg.keybinds
                    .contains_key(&keybinds::parse_trigger("ctrl+shift+t").unwrap())
            );
        }
    }

    /// A config copied from Terminator must actually import. Every line below
    /// is Terminator's own spelling — underscore keys, GTK accelerators, a
    /// Pango font description, a colon palette, and quoted values as
    /// Terminator's manual itself writes them.
    ///
    /// Without Terminator-specific handling, each of these is dropped. The keys
    /// are unrecognised, the quotes defeat the value parsers, and the
    /// `[keybindings]` grammar is the inverse of kettle's.
    #[test]
    fn a_real_terminator_config_imports() {
        let cfg = Config::parse_text(
            "\
scroll_on_keystroke = False\n\
scroll_on_output = True\n\
background_color = \"#1a1b26\"\n\
foreground_color = '#c0caf5'\n\
font = DejaVu Sans Mono 13\n\
palette = \"#2e3436:#cc0000:#4e9a06:#c4a000:#3465a4:#75507b:#06989a:#d3d7cf\"\n\
new_tab = <Control><Shift>y\n\
split_horiz = <Control><Shift>j\n",
        );

        // Underscore keys reach their hyphenated arms.
        assert!(!cfg.scroll_on_keystroke, "scroll_on_keystroke must apply");
        assert!(cfg.scroll_on_output, "scroll_on_output must apply");

        // Quoted colours survive the quotes.
        assert_eq!(cfg.theme.background, Rgb::parse("#1a1b26").unwrap());
        assert_eq!(cfg.theme.foreground, Rgb::parse("#c0caf5").unwrap());

        // A Pango description carries BOTH family and size.
        assert_eq!(cfg.font_family, "DejaVu Sans Mono");
        assert!(
            (cfg.font_size - 13.0).abs() < f32::EPSILON,
            "font size from the Pango description, got {}",
            cfg.font_size
        );

        // The colon palette lands in order, quotes and all.
        assert_eq!(cfg.theme.palette[0], Rgb::parse("#2e3436").unwrap());
        assert_eq!(cfg.theme.palette[1], Rgb::parse("#cc0000").unwrap());
        assert_eq!(cfg.theme.palette[7], Rgb::parse("#d3d7cf").unwrap());

        // GTK accelerators bind through the bare-action-name grammar.
        //
        // The chords here are deliberately ones kettle does NOT ship a default
        // for. A stock chord such as `<Control><Shift>t` for `NewTab` would
        // pass no matter what the importer did, so only a chord that starts out
        // unbound can fail when the import breaks.
        let stock = Config::parse_text("");
        for (chord, action) in [
            ("ctrl+shift+y", keybinds::Action::NewTab),
            ("ctrl+shift+j", keybinds::Action::SplitDown),
        ] {
            let trig = keybinds::parse_trigger(chord).expect("trigger parses");
            assert_eq!(
                stock.keybinds.get(&trig),
                None,
                "{chord} must start out unbound or this proves nothing"
            );
            assert_eq!(
                cfg.keybinds.get(&trig).cloned(),
                Some(action),
                "Terminator's `{chord}` line must bind"
            );
        }
    }

    /// A REAL Terminator config is sectioned INI, and each section means
    /// something different.
    ///
    /// Flattening it would apply every line regardless of section. The LAST
    /// profile in the file would silently replace the user's `[[default]]`
    /// colours, `[layouts]` internals would leak in as config keys, and
    /// `--check-config` would report every section header of a well-formed
    /// file as a line missing its `=`.
    #[test]
    fn a_sectioned_terminator_config_reads_the_default_profile_only() {
        let text = "[global_config]
  focus = system
[keybindings]
  new_tab = <Control><Shift>y
[profiles]
  [[default]]
    background_color = \"#111111\"
    scrollback_lines = 4321
  [[work]]
    background_color = \"#222222\"
[layouts]
  [[default]]
    [[[child1]]]
      type = Terminal
      profile = work
";

        // Section headers are structure, not malformed assignments.
        let bad = Config::detect_malformed_values(text);
        assert!(bad.is_empty(), "a well-formed Terminator file: {bad:?}");

        // `[layouts]` internals are Terminator's own window-tree description
        // and must not surface as unknown kettle keys.
        let (_, unknown) = Config::parse_collect(text);
        assert!(unknown.is_empty(), "layout internals leaked: {unknown:?}");

        let cfg = Config::parse_text(text);
        assert_eq!(
            cfg.theme.background,
            Rgb::parse("#111111").unwrap(),
            "the DEFAULT profile's colour must win — not whichever profile is \
             written last"
        );
        assert_eq!(
            cfg.scrollback, 4321,
            "and its other settings — `scrollback_lines` is Terminator's own \
             key name (config.py:242) and had no arm at all"
        );
        // The global and keybindings sections still apply.
        assert_eq!(
            cfg.keybinds
                .get(&keybinds::parse_trigger("ctrl+shift+y").expect("chord"))
                .cloned(),
            Some(keybinds::Action::NewTab)
        );
    }

    /// A file with no sections at all is kettle's own format and must be
    /// entirely unaffected — the section logic only engages once a header
    /// appears.
    #[test]
    fn a_flat_kettle_config_is_unaffected_by_section_handling() {
        let cfg = Config::parse_text(
            "scrollback = 777
font-size = 15
",
        );
        assert_eq!(cfg.scrollback, 777);
        assert!((cfg.font_size - 15.0).abs() < f32::EPSILON);
    }

    /// A malformed header must not leave the previous section in force.
    ///
    /// Otherwise a typo'd `[[work]` falls through as an ordinary line while the
    /// parser still believes it is inside `[[default]]`, so the work profile's
    /// settings apply as the user's defaults. An unreadable header means we no
    /// longer know where we are, so we apply nothing until the next header we
    /// can read.
    #[test]
    fn a_malformed_header_stops_the_previous_section_from_swallowing_it() {
        let cfg = Config::parse_text(
            "[profiles]\n  [[default]]\n    background_color = \"#111111\"\n\
             \n  [[work]\n    background_color = \"#222222\"\n",
        );
        assert_eq!(
            cfg.theme.background,
            Rgb::parse("#111111").unwrap(),
            "the default profile's colour must stand; the malformed section's \
             lines belong to nothing"
        );
    }

    /// A skipped nesting level must not promote a section.
    ///
    /// `[profiles]` followed by `[[[default]]]` (three deep where two is
    /// meant) must not collapse to the path `profiles/default` and import a
    /// malformed section as the user's default profile.
    #[test]
    fn a_skipped_nesting_level_does_not_become_the_default_profile() {
        let cfg =
            Config::parse_text("[profiles]\n  [[[default]]]\n    background_color = \"#333333\"\n");
        assert_ne!(
            cfg.theme.background,
            Rgb::parse("#333333").unwrap(),
            "a level was skipped, so this is not the default profile"
        );
        // The well-formed depth still works.
        assert_eq!(
            Config::parse_text("[profiles]\n  [[default]]\n    background_color = \"#333333\"\n")
                .theme
                .background,
            Rgb::parse("#333333").unwrap()
        );
    }

    /// `scrollback_infinite` overrides the line count regardless of file order.
    ///
    /// Terminator treats the boolean as an override, so the later of the two
    /// lines must not simply win.
    #[test]
    fn infinite_scrollback_does_not_depend_on_line_order() {
        for text in [
            "scrollback_infinite = True\nscrollback_lines = 100\n",
            "scrollback_lines = 100\nscrollback_infinite = True\n",
        ] {
            assert_eq!(
                Config::parse_text(text).scrollback,
                INFINITE_SCROLLBACK,
                "unbounded either way: {text:?}"
            );
        }
        // `False` leaves the given line count alone.
        assert_eq!(
            Config::parse_text("scrollback_infinite = False\nscrollback_lines = 100\n").scrollback,
            100
        );
    }

    #[test]
    fn terminator_fullscreen_accelerators_rebind_and_disable() {
        let stock = Trigger::new(Mods::empty(), Key::F(11));
        let imported = Trigger::new(Mods::CTRL, Key::F(11));
        assert_eq!(
            Config::default().keybinds.get(&stock),
            Some(&Action::ToggleFullscreen)
        );
        let text = "[global_config]\nfull_screen = True\n\
                    [keybindings]\nfull_screen = <Control>F11\n";
        let (cfg, unknown) = Config::parse_collect(text);
        assert!(unknown.is_empty(), "{unknown:?}");
        assert_eq!(cfg.keybinds.get(&imported), Some(&Action::ToggleFullscreen));
        assert!(!cfg.keybinds.contains_key(&stock));
        assert_eq!(cfg.window_state, WindowState::Fullscreen);
        assert!(Config::detect_malformed_values(text).is_empty());
        assert!(cfg.keybinds_declared.contains(&imported));

        let cfg = Config::parse_text("[keybindings]\nfull_screen =\n");
        assert!(
            !cfg.keybinds
                .values()
                .any(|action| *action == Action::ToggleFullscreen)
        );
        assert_eq!(cfg.window_state, WindowState::Normal);
        assert_eq!(
            Config::parse_text("full_screen = True\n").window_state,
            WindowState::Fullscreen
        );
        assert!(!Config::detect_malformed_values("full_screen = <Control>F11\n").is_empty());
    }

    /// An empty accelerator is Terminator's "this shortcut is disabled".
    ///
    /// Its shipped defaults contain several, and its preferences UI writes one
    /// when a binding is cleared. Ignoring the line would leave kettle's own
    /// default chord live, so a config that frees Ctrl+Shift+T for tmux,
    /// AstroNvim, or an agent CLI would not free it.
    #[test]
    fn an_empty_terminator_accelerator_unbinds_kettles_default() {
        let stock = keybinds::parse_trigger("ctrl+shift+t").expect("chord");
        assert_eq!(
            Config::parse_text("").keybinds.get(&stock).cloned(),
            Some(keybinds::Action::NewTab)
        );
        let cfg = Config::parse_text("[keybindings]\n  new_tab =\n");
        assert_eq!(
            cfg.keybinds.get(&stock),
            None,
            "an empty accelerator disables the shortcut"
        );
    }

    /// kettle's own grammar binds a literal `<`, and the GTK-accelerator
    /// rewrite must not take it away.
    ///
    /// Rejecting an unclosed `<` would break `keybind = <=copy`.
    #[test]
    fn the_accelerator_rewrite_leaves_a_literal_angle_bracket_alone() {
        let lt = keybinds::parse_trigger("<").expect("`<` is an ordinary key");
        let cfg = Config::parse_text("keybind = <=copy\n");
        assert_eq!(
            cfg.keybinds.get(&lt).cloned(),
            Some(keybinds::Action::Copy),
            "`keybind = <=copy` must still bind the `<` key"
        );
    }

    /// Two distinct Terminator actions must not fight over one kettle action.
    ///
    /// `group_tab` and `group_tab_toggle` are separate operations upstream. An
    /// imported binding is exclusive per action, so if both resolved to
    /// `Action::GroupTab`, a config containing both would have its second line
    /// silently unbind the first.
    #[test]
    fn two_terminator_group_names_do_not_unbind_each_other() {
        let cfg = Config::parse_text(
            "[keybindings]\n  group_tab = <Control><Shift>y\n  group_tab_toggle = <Control><Shift>j\n",
        );
        let a = keybinds::parse_trigger("ctrl+shift+y").expect("chord");
        let b = keybinds::parse_trigger("ctrl+shift+j").expect("chord");
        assert_eq!(
            cfg.keybinds.get(&a).cloned(),
            Some(keybinds::Action::GroupTab)
        );
        assert_eq!(
            cfg.keybinds.get(&b).cloned(),
            Some(keybinds::Action::ToggleGroupTab),
            "the toggle is its own action, so both chords survive"
        );
    }

    /// A setting that is accepted but does nothing must SAY so.
    ///
    /// `extra-styling`, `title-font`, `title-use-system-font`,
    /// `use-system-font`, and `use-theme-colors` all parse, pass
    /// `--check-config`, and are documented — while having no consumer
    /// anywhere outside this crate. Accepted-and-inert is indistinguishable
    /// from working, which is how someone spends an afternoon wondering why a
    /// documented setting changes nothing.
    ///
    /// This also guards the list itself: if a key here gains a real consumer,
    /// it must be removed from `INERT_KEYS` deliberately rather than left
    /// claiming to be inert.
    #[test]
    fn keys_that_do_nothing_are_reported_as_doing_nothing() {
        for key in [
            "audible-bell",
            "cursor-color-default",
            "enabled-plugins",
            "http-proxy",
        ] {
            assert!(
                Config::INERT_KEYS.contains(&key),
                "the accepted no-op {key} must be in the inert registry"
            );
        }

        // Every listed key is reported when set, under either spelling.
        for key in Config::INERT_KEYS {
            let hyphen = Config::parse_text(&format!("{key} = 1\n"));
            assert_eq!(
                hyphen.inert_keys,
                vec![key.to_string()],
                "{key} must be reported as inert"
            );
            let underscore_key = key.replace('-', "_");
            let underscore = Config::parse_text(&format!("{underscore_key} = 1\n"));
            assert_eq!(
                underscore.inert_keys,
                vec![underscore_key.clone()],
                "{underscore_key} must be reported as inert, in the user's own spelling"
            );
            // And it must NOT also be reported as an unknown key — it is
            // recognised, just not acted on.
            let (_, unknown) = Config::parse_collect(&format!("{key} = 1\n"));
            assert!(
                unknown.is_empty(),
                "{key} is recognised, so it must not warn as unknown: {unknown:?}"
            );
        }

        // A config that sets none of them reports none.
        assert!(
            Config::parse_text("font-size = 13\n").inert_keys.is_empty(),
            "an ordinary config has no inert keys"
        );

        // Several at once, in file order, without duplicates.
        let cfg = Config::parse_text(
            "use-system-font = true\nfont-size = 13\nextra-styling = true\nuse-system-font = false\n",
        );
        assert_eq!(cfg.inert_keys, vec!["use-system-font", "extra-styling"]);

        // One setting is one report however many ways the file spells it. The
        // parser folds `_` to `-` and lowercases, so these are all the same key
        // — listing them separately reads as several problems to fix when there
        // is one, and it is the FIRST spelling that locates the line.
        let cfg = Config::parse_text(
            "use-system-font = true\nuse_system_font = false\nUSE-SYSTEM-FONT = true\n",
        );
        assert_eq!(
            cfg.inert_keys,
            vec!["use-system-font"],
            "aliases of one inert key must be reported once"
        );
        let cfg = Config::parse_text("use_system_font = true\nuse-system-font = false\n");
        assert_eq!(
            cfg.inert_keys,
            vec!["use_system_font"],
            "and reported in the spelling the file used first"
        );
    }

    /// Terminator's `group_all` GROUPS; it does not broadcast.
    ///
    /// `window.py:933` puts every terminal into a group named "All".
    /// Broadcasting to a group is a separate, later choice. Mapping `group_all`
    /// onto a broadcast toggle would send everything the user types to every
    /// pane after one keypress.
    #[test]
    fn terminator_group_actions_group_rather_than_broadcast() {
        use keybinds::Action;
        for (name, expected) in [
            ("group_all", Action::GroupAll),
            ("group_all_toggle", Action::ToggleGroupAll),
            ("ungroup_all", Action::UngroupAll),
            // The broadcast names stay broadcast names.
            ("broadcast_all", Action::ToggleBroadcastWindow),
            ("broadcast_off", Action::ToggleBroadcastOff),
        ] {
            assert_eq!(
                keybinds::Action::from_name(name),
                Some(expected),
                "{name} must map to the action Terminator actually performs"
            );
        }
    }

    /// An imported Terminator binding REPLACES kettle's chord for that action.
    ///
    /// Terminator's grammar is `action = accelerator`, one accelerator per
    /// action. Treating it as additive (kettle's own `keybind =` semantics)
    /// would leave the stock chord live beside the imported one, so someone
    /// rebinding `new_tab` BECAUSE Ctrl+Shift+T collides with tmux, AstroNvim,
    /// or an agent CLI would find it still captured.
    #[test]
    fn an_imported_binding_replaces_kettles_chord_for_that_action() {
        let stock = keybinds::parse_trigger("ctrl+shift+t").expect("chord");
        assert_eq!(
            Config::parse_text("").keybinds.get(&stock).cloned(),
            Some(keybinds::Action::NewTab),
            "Ctrl+Shift+T is kettle's stock NewTab chord"
        );

        let cfg = Config::parse_text(
            "new_tab = <Control><Shift>y
",
        );
        let imported = keybinds::parse_trigger("ctrl+shift+y").expect("chord");
        assert_eq!(
            cfg.keybinds.get(&imported).cloned(),
            Some(keybinds::Action::NewTab),
            "the imported chord binds"
        );
        assert_eq!(
            cfg.keybinds.get(&stock),
            None,
            "and the stock chord it replaces must be GONE — otherwise the \
             collision the user rebound to escape is still there"
        );
        // Only that action is touched.
        assert_eq!(
            cfg.keybinds
                .get(&keybinds::parse_trigger("ctrl+shift+w").expect("chord"))
                .cloned(),
            Config::parse_text("")
                .keybinds
                .get(&keybinds::parse_trigger("ctrl+shift+w").expect("chord"))
                .cloned(),
            "an unrelated action keeps its chord"
        );

        // kettle's OWN grammar stays additive: `keybind =` adds a chord
        // without taking the existing one away.
        let additive = Config::parse_text(
            "keybind = ctrl+shift+y=new_tab
",
        );
        assert_eq!(
            additive.keybinds.get(&imported).cloned(),
            Some(keybinds::Action::NewTab)
        );
        assert_eq!(
            additive.keybinds.get(&stock).cloned(),
            Some(keybinds::Action::NewTab),
            "`keybind =` is additive on purpose — one action may have several \
             chords"
        );
    }

    /// A parameterized action rebinds only its own parameter.
    #[test]
    fn an_imported_binding_for_a_parameterized_action_leaves_its_siblings() {
        let cfg = Config::parse_text(
            "goto_tab:3 = <Control><Shift>F3
",
        );
        let stock_2 = keybinds::parse_trigger("alt+2").expect("chord");
        let imported = keybinds::parse_trigger("ctrl+shift+F3").expect("chord");

        // Assert the import HAPPENED before asserting what it left alone —
        // otherwise ignoring the whole line passes this test.
        assert_eq!(
            cfg.keybinds.get(&imported).cloned(),
            keybinds::Action::from_name("goto_tab:3"),
            "the imported chord must bind tab 3"
        );
        assert_eq!(
            cfg.keybinds.get(&stock_2).cloned(),
            Config::parse_text("").keybinds.get(&stock_2).cloned(),
            "while tab 2's chord is untouched"
        );
    }

    /// A Pango style option is not part of the family name.
    ///
    /// `font = DejaVu Sans Mono Bold 13` asks for the bold FACE of `DejaVu
    /// Sans Mono`. Keeping the whole string would request a family named
    /// "DejaVu Sans Mono Bold", which no system has, so the font would
    /// silently fall back to a different typeface. GTK's font chooser writes
    /// exactly this shape, so it is what a copied Terminator config contains.
    #[test]
    fn a_pango_style_option_is_not_part_of_the_family() {
        for (desc, family, size) in [
            ("DejaVu Sans Mono Bold 13", "DejaVu Sans Mono", Some(13.0)),
            ("Monospace 11", "Monospace", Some(11.0)),
            ("Cascadia Code Light Italic 12", "Cascadia Code", Some(12.0)),
            // Hyphenated and spaced spellings of the same option.
            ("Iosevka Ultra-Light 10", "Iosevka", Some(10.0)),
            ("Iosevka Semi Bold 10", "Iosevka", Some(10.0)),
            // No size at all.
            ("Fira Code Bold", "Fira Code", None),
            // Nothing to strip.
            ("JetBrains Mono 14", "JetBrains Mono", Some(14.0)),
        ] {
            let cfg = Config::parse_text(&format!(
                "font = {desc}
"
            ));
            assert_eq!(cfg.font_family, family, "family from {desc:?}");
            if let Some(size) = size {
                assert!(
                    (cfg.font_size - size).abs() < f32::EPSILON,
                    "size from {desc:?}: got {}",
                    cfg.font_size
                );
            }
        }

        // Pango's family LIST is comma-separated as a fallback chain; kettle
        // resolves one family, so the first entry wins and the separator does
        // not ride along into the name.
        assert_eq!(
            Config::parse_text(
                "font = Arial Black, 12
"
            )
            .font_family,
            "Arial Black",
            "a comma-terminated family keeps its style-looking word"
        );
        assert_eq!(
            Config::parse_text(
                "font = Fira Code, DejaVu Sans Mono 12
"
            )
            .font_family,
            "Fira Code",
            "the first family in a fallback list"
        );
        // Stops at the first token that is NOT a style option, so a family
        // whose own name contains one keeps everything up to it.
        assert_eq!(
            Config::parse_text(
                "font = Fira Code Light Retina 12
"
            )
            .font_family,
            "Fira Code Light Retina"
        );
        // And never strips a family down to nothing.
        assert_eq!(
            Config::parse_text(
                "font = Bold 12
"
            )
            .font_family,
            "Bold"
        );
    }

    /// A malformed accelerator must bind NOTHING.
    ///
    /// Dropping an empty modifier group would turn `<>t` into the bare key `t`.
    /// A config typo would then quietly bind an ordinary letter, and typing
    /// that letter would fire the action instead of reaching the shell.
    #[test]
    fn a_malformed_accelerator_binds_nothing() {
        for junk in [
            "<>t",          // empty modifier group, must not become plain `t`
            "<Control><>t", // ...including after a real modifier
            "<Control",     // unclosed
            "<Control>",    // modifiers with no key
            "<Control><Shift>",
        ] {
            assert!(
                keybinds::parse_trigger(junk).is_none(),
                "{junk:?} is malformed and must not bind anything"
            );
        }
        // The well-formed neighbours of those still work.
        assert_eq!(
            keybinds::parse_trigger("<Control>t"),
            keybinds::parse_trigger("ctrl+t")
        );
        // GTK's own `Ctl` abbreviation is accepted, since Terminator configs
        // are written by GTK.
        assert_eq!(
            keybinds::parse_trigger("<Ctl><Shift>y"),
            keybinds::parse_trigger("ctrl+shift+y")
        );
    }

    /// The GTK accelerator rewrite must not disturb kettle's own spelling.
    #[test]
    fn kettle_trigger_spelling_is_unchanged_by_the_accelerator_rewrite() {
        assert_eq!(
            keybinds::parse_trigger("ctrl+shift+t"),
            keybinds::parse_trigger("<Control><Shift>t"),
            "both spellings must produce the same trigger"
        );
        assert_eq!(
            keybinds::parse_trigger("alt+1"),
            keybinds::parse_trigger("<Alt>1")
        );
        // Junk still fails rather than silently binding something.
        assert!(keybinds::parse_trigger("<Control>").is_none());
    }

    /// Only a MATCHED pair is stripped, and only the outermost one, so values
    /// that legitimately contain quotes are preserved.
    #[test]
    fn unquoting_is_conservative() {
        let cfg = Config::parse_text("window-title-format = \"a'b\"\n");
        assert_eq!(cfg.window_title_format, "a'b");
        let mismatched = Config::parse_text("window-title-format = \"unterminated\n");
        assert_eq!(mismatched.window_title_format, "\"unterminated");
    }
}

#[cfg(test)]
mod chrome_state_tests {
    use super::*;

    #[test]
    fn exit_behavior_defaults_alias_validation_and_precedence() {
        assert_eq!(Config::default().exit_action, ExitAction::CloseOnSuccess);
        for (value, expected) in [
            ("close", ExitAction::Close),
            ("close-on-success", ExitAction::CloseOnSuccess),
            ("hold", ExitAction::Hold),
        ] {
            let text = format!("exit_behavior = {value}\nexit-action = restart\n");
            let (config, unknown) = Config::parse_collect(&text);
            assert!(unknown.is_empty());
            assert!(Config::detect_malformed_values(&text).is_empty());
            assert_eq!(config.exit_action, expected);
            assert_eq!(
                Config::parse_text(&format!("exit-action = restart\nexit-behavior = {value}"))
                    .exit_action,
                expected
            );
        }
        assert!(!Config::detect_malformed_values("exit-behavior = linger").is_empty());
        assert_eq!(
            Config::parse_text("exit-behavior = linger").exit_action,
            ExitAction::CloseOnSuccess
        );
        assert_eq!(
            Config::parse_text("tab-bar = always").tab_bar,
            TabBarMode::Always
        );
    }

    #[test]
    fn diagnostic_kinds_suggestions_and_secret_redaction() {
        let secret = "FAKE_SECRET_do_not_display";
        let text = format!(
            "font-size = {secret}\nfont-sise = {secret}\nnot-a-key = {secret}\nfont-size {secret}\nfont-size = 900\ncursor-blink = {secret}\nfont-family = {secret}\nfont-size = {secret}\nenv = {secret}\nfont-size = {secret}\0\n"
        );
        let (config, unknown_keys) = Config::parse_collect(&text);
        let loaded = LoadedConfig {
            malformed_values: Config::detect_malformed_values(&text),
            text,
            config,
            unknown_keys,
        };
        let entries = loaded.diagnostics();
        assert_eq!(
            entries.iter().map(|e| e.line).collect::<Vec<_>>(),
            [1, 2, 3, 4, 5, 6, 8, 9, 10]
        );
        assert_eq!(
            entries[0].kind,
            ConfigDiagnosticKind::InvalidValue {
                expected: Some(ConfigValueForm::NumberRange {
                    min: "5",
                    max: "72"
                }),
            }
        );
        assert_eq!(
            entries[1].kind,
            ConfigDiagnosticKind::UnknownKey {
                suggestion: Some("font-size")
            }
        );
        assert_eq!(
            entries[2].kind,
            ConfigDiagnosticKind::UnknownKey { suggestion: None }
        );
        assert_eq!(
            entries[3].kind,
            ConfigDiagnosticKind::MalformedLine(ConfigLineError::MissingEquals)
        );
        assert_eq!(entries[4].kind, entries[0].kind);
        assert_eq!(
            entries[5].kind,
            ConfigDiagnosticKind::InvalidValue {
                expected: Some(ConfigValueForm::Boolean)
            }
        );
        assert_eq!(
            entries[7].kind,
            ConfigDiagnosticKind::InvalidValue { expected: None }
        );
        assert_eq!(
            entries[8].kind,
            ConfigDiagnosticKind::MalformedLine(ConfigLineError::NulByte)
        );
        let debug = format!("{entries:?}");
        assert!(!debug.contains(secret));
        assert!(!debug.contains("900"));
        assert_eq!(suggested_config_key("CURSOR_SHAP"), Some("cursor-shape"));
        assert_eq!(
            suggested_config_key("scrollback-limt"),
            Some("scrollback-limit")
        );
        assert_eq!(suggested_config_key("font-szie"), Some("font-size"));
        assert_eq!(suggested_config_key("font-size"), None);
        assert_eq!(suggested_config_key(&"x".repeat(10000)), None);
        assert_eq!(suggested_config_key("é"), None);
    }

    #[test]
    fn loading_a_config_logs_where_settings_were_ignored_never_what_they_hold() {
        let secret = "FAKE_SECRET_do_not_log";
        let dir = kettle_test_support::private_tempdir("kettle-cfg-ignored-log-");
        let path = dir.path().join("config");
        std::fs::write(
            &path,
            format!(
                "font_size = {secret}\n\
                 trigger = {secret}( :: notify-send {secret}\n\
                 env = {secret}\n\
                 {secret}Zm9v=\n\
                 {secret} pasted line\n\
                 font-sise = {secret}\n\
                 = {secret}\n"
            ),
        )
        .unwrap();
        let (_, lines) = kettle_test_support::lines_logged(
            |target| target == "kettle_config",
            || Config::load_from_with_trust(&path, ConfigTrust::ExplicitPath),
        );
        assert_eq!(lines.len(), 1, "{lines:?}");
        let line = &lines[0];
        assert!(!line.contains(secret), "{line}");
        assert!(
            line.ends_with(
                ": 7 config setting(s) ignored: line 1 invalid value for font-size; \
                 line 2 invalid value for trigger; line 3 invalid value for env; \
                 line 4 unknown key; line 5 has no `=`; \
                 line 6 unknown key (did you mean font-size?); line 7 has no key. \
                 `kettle --check-config`, with the same `--config` or `--profile`, \
                 lists them."
            ),
            "{line}"
        );

        let many: String = (0..12).map(|_| format!("{secret} = 1\n")).collect();
        std::fs::write(&path, many).unwrap();
        let (_, lines) = kettle_test_support::lines_logged(
            |target| target == "kettle_config",
            || Config::load_from_with_trust(&path, ConfigTrust::ExplicitPath),
        );
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(!lines[0].contains(secret), "{lines:?}");
        assert!(
            lines[0].contains("line 8 unknown key; and 4 more."),
            "{lines:?}"
        );
        assert!(!lines[0].contains("line 9"), "{lines:?}");

        std::fs::write(&path, "font-size = 12\n").unwrap();
        let (_, lines) = kettle_test_support::lines_logged(
            |target| target == "kettle_config",
            || Config::load_from_with_trust(&path, ConfigTrust::ExplicitPath),
        );
        assert!(lines.is_empty(), "{lines:?}");
    }

    #[test]
    fn a_value_its_section_accepts_is_not_reported_with_a_rejected_twin() {
        // `full-screen` is a boolean at the top level and a shortcut under
        // `[keybindings]`: line 1 is ignored, line 3 binds the key.
        let text = "full-screen = <Control>F11\n[keybindings]\nfull-screen = <Control>F11\n";
        let (config, unknown_keys) = Config::parse_collect(text);
        let loaded = LoadedConfig {
            config,
            text: text.to_owned(),
            unknown_keys,
            malformed_values: Config::detect_malformed_values(text),
        };
        assert_eq!(loaded.malformed_values.len(), 1);
        let diagnostics = loaded.diagnostics();
        assert_eq!(
            diagnostics.iter().map(|d| d.line).collect::<Vec<_>>(),
            [1],
            "{diagnostics:?}"
        );
        assert_eq!(
            ignored_settings_summary(&diagnostics).as_deref(),
            Some(
                "1 config setting(s) ignored: line 1 invalid value for full-screen. \
                 `kettle --check-config`, with the same `--config` or `--profile`, \
                 lists them."
            )
        );
        // A suggestion is printed in the registry's spelling or not at all.
        let made_up = [ConfigDiagnostic {
            line: 2,
            key: String::new(),
            kind: ConfigDiagnosticKind::UnknownKey {
                suggestion: Some("FAKE_SECRET_do_not_log"),
            },
        }];
        assert_eq!(
            ignored_settings_summary(&made_up).as_deref(),
            Some(
                "1 config setting(s) ignored: line 2 unknown key. \
                 `kettle --check-config`, with the same `--config` or `--profile`, \
                 lists them."
            )
        );
    }

    #[test]
    fn suggestion_registry_contains_parser_keys_and_aliases_only() {
        assert!(CONFIG_KEYS.contains(&"font-size"));
        assert!(CONFIG_KEYS.contains(&"cursor-shape"));
        assert!(CONFIG_KEYS.contains(&"osc52-notify"));
        for key in CONFIG_KEYS {
            let (_, unknown) = Config::parse_collect(&format!("{key} ="));
            assert!(unknown.is_empty(), "{key}");
        }
        for group in KEY_ALIASES {
            for alias in *group {
                assert!(CONFIG_KEYS.contains(alias), "{alias}");
            }
        }
        for key in Config::BOOL_KEYS {
            assert!(
                CONFIG_KEYS.contains(&key.replace('_', "-").as_str()),
                "{key}"
            );
        }
    }

    #[test]
    fn diagnostic_expected_ranges_agree_with_the_validator() {
        for key in CONFIG_KEYS {
            let Some(form) = config_value_form(key) else {
                continue;
            };
            match form {
                ConfigValueForm::NumberRange { min, max } => {
                    for value in [min.to_string(), max.to_string()] {
                        assert!(
                            Config::detect_malformed_values(&format!("{key} = {value}")).is_empty(),
                            "{key} = {value}"
                        );
                    }
                    for value in [
                        min.parse::<f64>().unwrap() - 1.0,
                        max.parse::<f64>().unwrap() + 1.0,
                    ] {
                        assert!(
                            !Config::detect_malformed_values(&format!("{key} = {value}"))
                                .is_empty(),
                            "{key} = {value}"
                        );
                    }
                }
                ConfigValueForm::Boolean => {
                    assert!(
                        Config::detect_malformed_values(&format!("{key} = true")).is_empty(),
                        "{key}"
                    );
                }
            }
        }
    }

    #[test]
    fn keybinding_diagnostics_do_not_describe_actions_as_setting_values() {
        let text = "[keybindings]\nfull-screen = FAKE_SECRET_do_not_display\n".to_owned();
        let loaded = LoadedConfig {
            config: Config::parse_text(&text),
            unknown_keys: Config::parse_collect(&text).1,
            malformed_values: Config::detect_malformed_values(&text),
            text,
        };
        assert_eq!(
            loaded.diagnostics(),
            [ConfigDiagnostic {
                line: 2,
                key: "full-screen".into(),
                kind: ConfigDiagnosticKind::InvalidValue { expected: None },
            }]
        );
    }

    #[test]
    fn diagnostics_keep_source_lines_and_key_spelling_without_values() {
        let text = "\u{feff}# fixture\n[global_config]\nFONT_SIZE = wrong\ntypo_key = private-value\nfont-size = 15\n[profiles]\n[[other]]\nignored = value\n[[default]]\ncursor-style = beem\n".to_string();
        let (config, unknown_keys) = Config::parse_collect(&text);
        let malformed_values = Config::detect_malformed_values(&text);
        let loaded = LoadedConfig {
            text,
            config,
            unknown_keys,
            malformed_values,
        };
        assert_eq!(
            loaded.diagnostics(),
            vec![
                ConfigDiagnostic {
                    line: 3,
                    key: "FONT_SIZE".into(),
                    kind: ConfigDiagnosticKind::InvalidValue {
                        expected: Some(ConfigValueForm::NumberRange {
                            min: "5",
                            max: "72"
                        })
                    },
                },
                ConfigDiagnostic {
                    line: 4,
                    key: "typo_key".into(),
                    kind: ConfigDiagnosticKind::UnknownKey { suggestion: None },
                },
                ConfigDiagnostic {
                    line: 10,
                    key: "cursor-style".into(),
                    kind: ConfigDiagnosticKind::InvalidValue { expected: None },
                },
            ]
        );
        assert_eq!(loaded.config.font_size, 15.0);
    }
}

#[cfg(test)]
mod quick_terminal_tests {
    use super::*;
    #[test]
    fn review_s4_quick_hotkey_preserves_configured_symbols() {
        use keybinds::{Key, Mods};
        for (value, symbol, mods) in [
            ("ctrl+plus", '+', Mods::CTRL),
            ("ctrl+~", '~', Mods::CTRL),
            ("ctrl+shift+~", '~', Mods::CTRL | Mods::SHIFT),
            ("ctrl+shift+exclam", '!', Mods::CTRL | Mods::SHIFT),
        ] {
            let config = Config::parse_text(&format!("quick-terminal-hotkey = {value}"));
            let trigger = config.quick_terminal_hotkey.unwrap();
            assert_eq!(trigger.key, Key::Char(symbol));
            assert_eq!(trigger.mods, mods);
            assert_eq!(parse_quick_terminal_hotkey(&trigger.label()), Some(trigger));
        }
    }

    #[test]
    fn defaults_and_all_quick_terminal_settings_parse() {
        let d = Config::default();
        assert_eq!(d.quick_terminal_position, QuickTerminalPosition::Top);
        assert_eq!(d.quick_terminal_size, 40);
        assert!(d.quick_terminal_hotkey.is_none());
        assert!(d.quick_terminal_animation && d.quick_terminal_autohide);
        for position in ["top", "bottom", "left", "right", "center"] {
            let text = format!(
                "quick-terminal-position = {position}\nquick-terminal-size = 63\nquick-terminal-hotkey = cmd+escape\nquick-terminal-animation = false\nquick-terminal-autohide = false\n"
            );
            let c = Config::parse_text(&text);
            assert!(Config::detect_malformed_values(&text).is_empty());
            assert!(Config::parse_collect(&text).1.is_empty());
            assert_eq!(c.quick_terminal_position.token(), position);
            assert_eq!(c.quick_terminal_size, 63);
            assert_eq!(
                c.quick_terminal_hotkey.unwrap().label(),
                keybinds::parse_trigger("cmd+escape").unwrap().label()
            );
            assert!(!c.quick_terminal_animation);
            assert!(!c.quick_terminal_autohide);
        }
        assert!(
            Config::parse_text("quick-terminal-hotkey = ctrl+grave")
                .quick_terminal_hotkey
                .is_some()
        );
        assert!(
            Config::parse_text("quick-terminal-hotkey = none")
                .quick_terminal_hotkey
                .is_none()
        );
        assert_eq!(
            Config::parse_text("quick-terminal-size = 0").quick_terminal_size,
            1
        );
        for text in [
            "quick-terminal-size = 101",
            "quick-terminal-size = -1",
            "quick-terminal-position = middle",
            "quick-terminal-hotkey = grave",
            "quick-terminal-hotkey = ctrl+typo",
            "quick-terminal-animation = maybe",
        ] {
            assert!(!Config::detect_malformed_values(text).is_empty(), "{text}");
        }
        assert_eq!(
            Action::from_name("toggle_quick_terminal"),
            Some(Action::ToggleQuickTerminal)
        );
    }
}

#[cfg(test)]
mod selection_cursor_config_tests {
    use super::*;

    #[test]
    fn cursor_unfocused_and_copy_padding_defaults_parse_and_validate() {
        let cfg = Config::default();
        assert_eq!(cfg.cursor_unfocused_style, CursorUnfocusedStyle::Hollow);
        assert!(cfg.copy_trim_whitespace);
        for (token, expected) in [
            ("hollow", CursorUnfocusedStyle::Hollow),
            ("HIDDEN", CursorUnfocusedStyle::Hidden),
            ("unchanged", CursorUnfocusedStyle::Unchanged),
        ] {
            let text = format!("cursor-unfocused-style = {token}\ncopy-trim-whitespace = false");
            let (cfg, unknown) = Config::parse_collect(&text);
            assert!(unknown.is_empty());
            assert!(Config::detect_malformed_values(&text).is_empty());
            assert_eq!(cfg.cursor_unfocused_style, expected);
            assert!(!cfg.copy_trim_whitespace);
        }
        let invalid = "cursor-unfocused-style = solid\ncopy-trim-whitespace = perhaps";
        assert_eq!(Config::detect_malformed_values(invalid).len(), 2);
        let cfg = Config::parse_text(invalid);
        assert_eq!(cfg.cursor_unfocused_style, CursorUnfocusedStyle::Hollow);
        assert!(cfg.copy_trim_whitespace);
    }
}

#[cfg(test)]
mod restore_scrollback_tests {
    use super::Config;

    #[test]
    fn defaults_aliases_bounds_and_diagnostics() {
        assert_eq!(Config::default().restore_scrollback_lines, 1000);
        assert!(!Config::default().restore_scrollback_remote);
        for separator in ['-', '_'] {
            let lines = "restore-scrollback-lines".replace('-', &separator.to_string());
            let remote = "restore-scrollback-remote".replace('-', &separator.to_string());
            for value in [0, 1, 1000, 10_000, 10_001] {
                let text = format!("{lines} = {value}\n{remote} = true");
                let (cfg, unknown) = Config::parse_collect(&text);
                assert!(unknown.is_empty());
                assert_eq!(cfg.restore_scrollback_lines, value.min(10_000));
                assert!(cfg.restore_scrollback_remote);
                assert_eq!(
                    Config::detect_malformed_values(&text).is_empty(),
                    value <= 10_000
                );
            }
            for value in ["-1", "invalid", "18446744073709551616"] {
                assert!(!Config::detect_malformed_values(&format!("{lines} = {value}")).is_empty());
            }
            assert!(!Config::detect_malformed_values(&format!("{remote} = maybe")).is_empty());
        }
    }
}
