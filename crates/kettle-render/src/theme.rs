use super::{Config, GColor, PaneView, Renderer, Rgb, chrome, color};
use crate::frame_cache::FrameCache;

/// Disabled and secondary menu text: 45% foreground over the panel
/// background, so it reads as about 55% transparent without alpha-blending
/// through to whatever lives under the panel.
pub(crate) fn dim_blend(fg: Rgb, bg: Rgb) -> Rgb {
    solid_blend(fg, bg, 45)
}

/// Opaque color mixture used for UI surfaces that must remain legible over a
/// translucent terminal window. `source_percent` is clamped to 0..=100; the
/// result is pre-blended rather than alpha-composited with terminal text.
pub(crate) fn solid_blend(source: Rgb, target: Rgb, source_percent: u16) -> Rgb {
    let source_percent = source_percent.min(100);
    let target_percent = 100 - source_percent;
    let channel = |source: u8, target: u8| {
        ((u16::from(source) * source_percent + u16::from(target) * target_percent + 50) / 100) as u8
    };
    Rgb::new(
        channel(source.r, target.r),
        channel(source.g, target.g),
        channel(source.b, target.b),
    )
}

/// Minimum separation between the selected row's surface and the panel body
/// before Kettle stops trusting the theme's own selection color.
const COMPLETION_SELECTION_SEPARATION: f64 = 1.35;

/// Every color the completion card paints. Buffer preparation shapes the
/// emphasis run with an explicit color, so both passes must derive them from
/// one place or a selected row would keep the unselected tint.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct CompletionPalette {
    pub(crate) panel_bg: Rgb,
    pub(crate) border: Rgb,
    pub(crate) divider: Rgb,
    pub(crate) selection_bg: Rgb,
    pub(crate) rail: Rgb,
    pub(crate) header: Rgb,
    pub(crate) label: Rgb,
    pub(crate) description: Rgb,
    pub(crate) warning: Rgb,
    pub(crate) emphasis: Rgb,
    pub(crate) chip_emphasis: Rgb,
    pub(crate) chip_muted: Rgb,
    pub(crate) chip_hover_emphasis: Rgb,
    pub(crate) chip_hover_muted: Rgb,
    pub(crate) selected_label: Rgb,
    pub(crate) selected_description: Rgb,
    pub(crate) selected_emphasis: Rgb,
    pub(crate) scroll_track: Rgb,
    pub(crate) scroll_thumb: Rgb,
}

#[cfg(test)]
pub(crate) fn completion_palette(theme: &kettle_config::Theme, accent: Rgb) -> CompletionPalette {
    chrome::Colors::default().completion(theme, accent)
}

pub(crate) fn completion_palette_with_colors(
    theme: &kettle_config::Theme,
    accent: Rgb,
    colors: &mut chrome::Colors,
) -> CompletionPalette {
    let panel_bg = solid_blend(theme.foreground, theme.background, 9);
    let divider = solid_blend(theme.foreground, panel_bg, 16);
    let light = !theme.is_dark();
    let strong_target = chrome::SECONDARY_TEXT_CONTRAST;
    let secondary_target = if light {
        strong_target
    } else {
        chrome::TEXT_CONTRAST
    };
    let muted_chip_target = if light { 4.8 } else { chrome::TEXT_CONTRAST };
    let label = colors.resolve(theme.foreground, panel_bg, strong_target);
    let chip_hover = crate::media_transport::hover_fill(divider, label);
    let selection_bg = completion_selection_surface(theme.selection_background, panel_bg, accent);
    // A blended surface is no longer the pair the theme designed its selection
    // foreground for, so fall back to the ordinary text color there.
    let selected_fg = if selection_bg == theme.selection_background {
        theme.selection_foreground
    } else {
        theme.foreground
    };
    let secondary_ink = colors.secondary(theme.foreground, panel_bg);
    let secondary_ink = colors.resolve(secondary_ink, panel_bg, secondary_target);
    let chip_muted = colors.muted(theme.foreground, divider);
    let chip_muted = colors.resolve(chip_muted, divider, muted_chip_target);
    let chip_hover_muted = colors.muted(theme.foreground, chip_hover);
    let chip_hover_muted = colors.resolve(chip_hover_muted, chip_hover, muted_chip_target);
    CompletionPalette {
        panel_bg,
        border: solid_blend(theme.foreground, theme.background, 30),
        divider,
        selection_bg,
        rail: colors.icon(accent, selection_bg),
        header: secondary_ink,
        label,
        description: secondary_ink,
        warning: colors.resolve(theme.palette[3], panel_bg, secondary_target),
        emphasis: colors.resolve(accent, panel_bg, strong_target),
        chip_emphasis: colors.resolve(accent, divider, strong_target),
        chip_muted,
        chip_hover_emphasis: colors.resolve(accent, chip_hover, strong_target),
        chip_hover_muted,
        selected_label: colors.text(selected_fg, selection_bg),
        selected_description: colors.muted(selected_fg, selection_bg),
        selected_emphasis: colors.text(accent, selection_bg),
        scroll_track: solid_blend(theme.foreground, panel_bg, 12),
        scroll_thumb: colors.icon(
            solid_blend(theme.foreground, panel_bg, 45),
            solid_blend(theme.foreground, panel_bg, 12),
        ),
    }
}

/// Selected-row surface. The theme's own selection color is preferred; a theme
/// whose selection sits on top of the panel body would erase the active row, so
/// the window accent is blended in until the two surfaces separate.
pub(crate) fn completion_selection_surface(
    theme_selection: Rgb,
    panel_bg: Rgb,
    accent: Rgb,
) -> Rgb {
    if color::contrast_ratio(theme_selection, panel_bg) >= COMPLETION_SELECTION_SEPARATION {
        return theme_selection;
    }
    for percent in [30_u16, 45, 60, 80, 100] {
        let blended = solid_blend(accent, panel_bg, percent);
        if color::contrast_ratio(blended, panel_bg) >= COMPLETION_SELECTION_SEPARATION {
            return blended;
        }
    }
    // An accent that cannot separate on its own still has to yield a visible
    // row; drive it toward the reachable endpoint instead.
    color::with_min_contrast(accent, panel_bg, COMPLETION_SELECTION_SEPARATION)
}

impl Renderer {
    /// Multi-window (Peacock): set/clear this window's accent.
    pub fn set_accent_override(&mut self, accent: Option<Rgb>) {
        self.accent_override = accent;
    }

    /// The accent every LIVE chrome element uses (focused-pane border,
    /// active-tab strip, drag ghost, context-menu + settings highlights,
    /// pane titlebars): the per-window override when the App resolved one,
    /// else the static config cascade.
    pub(crate) fn ui_accent(&self, cfg: &Config, theme: &kettle_config::Theme) -> Rgb {
        self.accent_override
            .unwrap_or_else(|| cfg.resolved_accent(theme))
    }
}

/// Pick the per-pane titlebar background color from the focus / broadcast state.
///
/// Explicit `title-*-bg-color` config wins; otherwise every state derives from
/// the theme. Focused falls back to `focused_split_color`, then the resolved
/// accent, the same cascade as the pane border and screenshot accent. A pane
/// that receives broadcast input falls back to the accent. Inactive falls back
/// to the theme's surface `palette[8]`.
///
/// Pure so the cascade is drift-guarded without standing up wgpu.
pub(crate) fn pick_titlebar_bg(
    cfg: &kettle_config::Config,
    theme: &kettle_config::Theme,
    // Multi-window: the already-resolved per-window accent (the live
    // renderer passes its `ui_accent`; tests and any cfg-only caller pass
    // `cfg.resolved_accent(theme)`).
    accent: Rgb,
    focused: bool,
    // This pane receives broadcast input (`PaneBroadcast::Receiving`), not
    // merely "broadcast is on somewhere": under a group scope a pane outside
    // the group keeps the inactive bar.
    receiving: bool,
) -> Rgb {
    if focused {
        cfg.title_transmit_bg_color
            .or(cfg.focused_split_color)
            .unwrap_or(accent)
    } else if receiving {
        cfg.title_receive_bg_color.unwrap_or(accent)
    } else {
        cfg.title_inactive_bg_color.unwrap_or(theme.palette[8])
    }
}

/// The colour broadcast outlines panes in: theme `palette[3]` (the yellow the
/// tab bar's broadcast accent uses), moved in its own hue only as far as
/// reaching 3:1 against the pane background takes, so the outline holds on
/// light themes where the raw yellow nearly vanishes.
pub(crate) fn broadcast_border_color(theme: &kettle_config::Theme, pane_bg: Rgb) -> Rgb {
    color::with_min_contrast_same_hue(theme.palette[3], pane_bg, chrome::ICON_CONTRAST)
}

/// How one pane's outline is painted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PaneBorderStyle {
    pub(crate) color: Rgb,
    /// Drawn as dashes ([`crate::geometry::dashed_outline_rects`]) instead of
    /// four solid strips.
    pub(crate) dashed: bool,
}

/// Resolve one pane's outline from its focus and broadcast role.
///
/// While broadcast is on, the pane that sends and the panes that receive share
/// [`broadcast_border_color`]: the sender's outline is solid, the strongest
/// mark, and a receiver's is dashed, so the two differ in shape and not only
/// in colour. The broadcast colour overrides `focused-split-color` and
/// `split-divider-color` the way the sender's yellow always has; a pane the
/// broadcast does not reach keeps `split-divider-color` (else `palette[8]`).
/// With broadcast off this is exactly the border Kettle drew before.
pub(crate) fn pane_border_style(
    cfg: &kettle_config::Config,
    theme: &kettle_config::Theme,
    // The window's resolved accent, as for `pick_titlebar_bg`.
    accent: Rgb,
    // The opaque colour of the pane background the outline sits on.
    pane_bg: Rgb,
    focused: bool,
    broadcast: crate::PaneBroadcast,
) -> PaneBorderStyle {
    use crate::PaneBroadcast;
    let solid = |color| PaneBorderStyle {
        color,
        dashed: false,
    };
    match broadcast {
        PaneBroadcast::Sending => solid(broadcast_border_color(theme, pane_bg)),
        PaneBroadcast::Receiving => PaneBorderStyle {
            color: broadcast_border_color(theme, pane_bg),
            dashed: true,
        },
        // Cascade order is
        //   focused-split-color (explicit override)
        //   → resolved accent (explicit accent-color → Peacock auto → the
        //     theme's signature accent, Mocha mauve)
        // Backward-compat: anyone who set `focused-split-color` keeps their
        // pinned color.
        PaneBroadcast::Off if focused => solid(cfg.focused_split_color.unwrap_or(accent)),
        PaneBroadcast::Off => solid(cfg.split_divider_color.unwrap_or(theme.palette[8])),
    }
}

/// Solid chrome is a quiet band darker than the terminal. Wallpaper modes
/// retain their explicit theme/auto/black/white policy.
pub(crate) fn resolve_chrome_bg(
    cfg: &kettle_config::Config,
    theme: &kettle_config::Theme,
    bg_avg: Option<Rgb>,
) -> Rgb {
    use kettle_config::{BackgroundType, ChromeBackground};
    if !matches!(
        cfg.background_type,
        BackgroundType::Image | BackgroundType::Starfield
    ) {
        let darkness = if theme.is_dark() { 0.24 } else { 0.06 };
        return color::over(theme.background, Rgb::new(0, 0, 0), darkness, false);
    }
    match cfg.chrome_background {
        ChromeBackground::Theme => theme.palette[8],
        ChromeBackground::Black => Rgb::new(0, 0, 0),
        ChromeBackground::White => Rgb::new(255, 255, 255),
        ChromeBackground::Auto => {
            // The starfield has no decoded frame to sample; it's a black sky, so
            // treat its average as black (→ a seamless dark bar after the
            // contrast nudge) rather than falling back to the theme color.
            let avg = bg_avg.or_else(|| {
                matches!(cfg.background_type, BackgroundType::Starfield)
                    .then_some(Rgb::new(0, 0, 0))
            });
            match avg {
                Some(avg) => color::with_min_contrast(avg, theme.foreground, 3.0),
                None => theme.palette[8],
            }
        }
    }
}

/// Text on the opaque confirmation panel keeps WCAG AA contrast in custom themes.
pub fn confirm_dialog_text_color(theme: &kettle_config::Theme) -> Rgb {
    color::with_min_contrast(theme.foreground, theme.background, 4.5)
}

pub(crate) fn confirm_dialog_border_color(theme: &kettle_config::Theme) -> Rgb {
    color::with_min_contrast(
        color::dim(theme.foreground, theme.background),
        theme.background,
        1.5,
    )
}

/// Wash alpha for a visual-bell flash `ramp` (1.0 at the peak, 0.0 when it
/// has decayed) on this theme: the configured lightness step scaled by the
/// ramp, converted for linear-light compositing of the foreground over the
/// background. Shared by the live frame and the `DebugScene::BellFlash`
/// fixture so the offscreen pixel check measures the shipped math.
pub fn bell_flash_alpha(theme: &kettle_config::Theme, cfg: &Config, ramp: f32) -> f32 {
    let step = cfg.bell_flash_intensity.clamp(0.0, 1.0) * ramp.clamp(0.0, 1.0);
    color::perceptual_wash_alpha(theme.background, theme.foreground, step)
}

pub(crate) fn srgb(c: u8) -> f64 {
    let c = c as f64 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Inverse of [`srgb`]: encode a linear channel back to an 8-bit sRGB byte.
pub(crate) fn srgb_encode(linear: f64) -> u8 {
    let c = linear.clamp(0.0, 1.0);
    let encoded = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (encoded * 255.0).round().clamp(0.0, 255.0) as u8
}

/// The clear colour for a pass whose pipelines composite as if the destination
/// were premultiplied.
///
/// Every draw layered over this clear treats the existing attachment contents
/// as premultiplied: `quad` and `imgpipe` use `PREMULTIPLIED_ALPHA_BLENDING`
/// (`src_factor: One`), and `glyphpipe`'s `ALPHA_BLENDING` pairs
/// `src_factor: SrcAlpha` with `dst_factor: OneMinusSrcAlpha`, which is the
/// premultiplied "over" operator with the source premultiplied on the fly. The
/// clear is the one write in the chain that does not pass through a blend, so
/// it is the only one that has to premultiply itself. Skipping that leaves a
/// translucent background too bright by exactly the skipped alpha factor.
///
/// The multiply belongs in linear space: the attachment is an sRGB format, so
/// the hardware decodes before blending and re-encodes on write, and the whole
/// pass is linear. [`srgb`] already returns linear, so scaling its output is
/// the correct place.
///
/// Only `PreMultiplied` gets scaled. The live `PostMultiplied` path never draws
/// the scene directly into the surface: it renders this premultiplied
/// representation offscreen and explicitly unpremultiplies in the final
/// presentation pass. The other modes receive a straight clear here.
pub(crate) fn surface_clear_color(
    bg: Rgb,
    alpha: f64,
    mode: wgpu::CompositeAlphaMode,
) -> wgpu::Color {
    let alpha = alpha.clamp(0.0, 1.0);
    let scale = if matches!(mode, wgpu::CompositeAlphaMode::PreMultiplied) {
        alpha
    } else {
        1.0
    };
    wgpu::Color {
        r: srgb(bg.r) * scale,
        g: srgb(bg.g) * scale,
        b: srgb(bg.b) * scale,
        a: alpha,
    }
}

pub(crate) fn inactive_pane_amount(cfg: &Config) -> f32 {
    (1.0 - cfg.inactive_color_offset)
        .clamp(0.0, 0.95)
        .max((1.0 - cfg.inactive_bg_color_offset).clamp(0.0, 0.95))
        .max((1.0 - cfg.unfocused_split_opacity).clamp(0.0, 0.95))
}

pub(crate) fn pane_inactive_amount(pane: &PaneView<'_>, count: usize, cfg: &Config) -> f32 {
    if !pane.focused && count > 1 {
        inactive_pane_amount(cfg)
    } else {
        0.0
    }
}

/// Apply dim after palette brightening and RGB resolution. The caller applies
/// minimum contrast last, against the background actually painted under it.
fn transformed_foreground(fg: Rgb, bg: Rgb, dim: bool) -> Rgb {
    if dim { color::dim(fg, bg) } else { fg }
}

#[cfg(test)]
pub(crate) fn attributed_foreground(
    fg: alacritty_terminal::vte::ansi::Color,
    bg: Rgb,
    dim: bool,
    bold: bool,
    cfg: &kettle_config::Config,
    theme: &kettle_config::Theme,
) -> Rgb {
    let fg = if bold && cfg.bold_is_bright {
        color::bright_for_bold(fg)
    } else {
        fg
    };
    let fg = color::resolve(fg, theme, &Default::default());
    let fg = transformed_foreground(fg, bg, dim);
    if cfg.minimum_contrast > 1.0 {
        color::with_min_contrast(fg, bg, cfg.minimum_contrast as f64)
    } else {
        fg
    }
}

/// Contrast results keyed by every colour they depend on, so they hold across
/// frames and theme changes alike: a static screen resolves each cell once.
#[derive(Default)]
pub(crate) struct MinimumContrastCache {
    entries: FrameCache<(u32, u32, u64), Rgb>,
    /// Contrast resolutions computed since the frame began.
    pub(crate) misses: usize,
    highlight_ink: FrameCache<[u32; 6], Rgb>,
    active_fills: FrameCache<[u32; 6], Rgb>,
    inactive_fills: FrameCache<[u32; 6], Rgb>,
    selection_pairs: FrameCache<[u32; 6], (Rgb, Rgb)>,
}

impl MinimumContrastCache {
    pub(crate) fn color_key(color: Rgb) -> u32 {
        (u32::from(color.r) << 16) | (u32::from(color.g) << 8) | u32::from(color.b)
    }

    pub(crate) fn resolve(&mut self, fg: Rgb, bg: Rgb, minimum: f64) -> Rgb {
        if minimum <= 1.0 {
            return fg;
        }
        let key = (Self::color_key(fg), Self::color_key(bg), minimum.to_bits());
        if let Some(resolved) = self.entries.get(&key) {
            return resolved;
        }
        let resolved = color::with_min_contrast(fg, bg, minimum);
        self.entries.insert(key, resolved);
        self.misses += 1;
        resolved
    }

    /// Called once per frame: results the last two frames used stay.
    pub(crate) fn end_frame(&mut self) {
        self.entries.end_frame();
        self.highlight_ink.end_frame();
        self.active_fills.end_frame();
        self.inactive_fills.end_frame();
        self.selection_pairs.end_frame();
        self.misses = 0;
    }

    #[cfg(test)]
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.highlight_ink.clear();
        self.active_fills.clear();
        self.inactive_fills.clear();
        self.selection_pairs.clear();
        self.misses = 0;
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

#[derive(Clone, Copy)]
pub(crate) enum CellHighlight {
    None,
    Selection,
    InactiveSelection,
    Search(bool),
}

/// Give readable explicit foregrounds priority over automatic highlight ink.
#[cfg(test)]
pub(crate) fn selection_colors(theme: &kettle_config::Theme, background: Rgb) -> (Rgb, Rgb) {
    highlight_colors_cached(
        CellHighlight::Selection,
        &kettle_config::Config::default(),
        theme,
        theme.foreground,
        background,
        &mut MinimumContrastCache::default(),
    )
}

/// Selection separation, supplied by the fill or an exposed-edge outline.
/// Explicit user colours retain the legacy fill-only translucency tradeoffs.
pub(crate) const SELECTION_CONTRAST: f64 = 3.0;

/// The unfocused fill can be quieter, but a thin outline needs the full
/// selection contrast in either focus state.
pub(crate) const INACTIVE_SELECTION_CONTRAST: f64 = 2.0;

/// Explicit user selections and search retain their existing text floor.
const SELECTION_TEXT_CONTRAST: f64 = 4.5;
const THEME_SELECTION_TEXT_CONTRAST: f64 = 7.0;

pub(crate) fn user_selection_colors(theme: &kettle_config::Theme) -> bool {
    theme.selection_foreground_user || theme.selection_background_user
}

/// The colour a pane's default `background` shows on screen when the window
/// lets the desktop through at `alpha` (`1.0` for an opaque window). The
/// desktop is unknown, so a selection lighter than the background is measured
/// against the background over white and a darker one over black: the backdrop
/// that leaves it least contrast.
///
/// Where that backdrop shows the background past the selection itself, as a
/// dark theme below about 65% opacity over white does, the selection is
/// measured against `background` instead. Measured there, strengthening would
/// turn a dark theme's light selection dark and leave it almost the theme's
/// own background colour.
pub(crate) fn selection_contrast_target(background: Rgb, selection: Rgb, alpha: f64) -> Rgb {
    if alpha >= 1.0 {
        return background;
    }
    let lighter = |a: Rgb, b: Rgb| color::relative_luminance(a) >= color::relative_luminance(b);
    let backdrop = if lighter(selection, background) {
        Rgb::new(255, 255, 255)
    } else {
        Rgb::new(0, 0, 0)
    };
    let shown = color::over(backdrop, background, alpha.max(0.0), false);
    if lighter(selection, shown) == lighter(selection, background) {
        shown
    } else {
        background
    }
}

/// Jointly resolve theme selection fills for 7:1 text, retaining the active
/// hue and a quieter inactive grey. User overrides keep the legacy policy.
pub(crate) fn selection_fill(
    theme: &kettle_config::Theme,
    background: Rgb,
    focused: bool,
    cache: &mut MinimumContrastCache,
) -> Rgb {
    selection_fill_against(theme, background, background, focused, cache)
}

/// [`selection_fill`] for a pane whose default `background` shows as `target`
/// on screen. Equal colours give [`selection_fill`]'s result.
pub(crate) fn selection_fill_against(
    theme: &kettle_config::Theme,
    background: Rgb,
    target: Rgb,
    focused: bool,
    cache: &mut MinimumContrastCache,
) -> Rgb {
    if user_selection_colors(theme) {
        return legacy_selection_fill_against(theme, background, target, focused, cache);
    }
    let key = [
        MinimumContrastCache::color_key(theme.selection_background),
        MinimumContrastCache::color_key(background),
        MinimumContrastCache::color_key(target),
        MinimumContrastCache::color_key(theme.foreground),
        MinimumContrastCache::color_key(theme.selection_foreground),
        MinimumContrastCache::color_key(theme.background),
    ];
    let (active, inactive) = if let Some(pair) = cache.selection_pairs.get(&key) {
        pair
    } else {
        let old_active = legacy_selection_fill_against(theme, background, target, true, cache);
        let old_inactive = legacy_selection_fill_against(theme, background, target, false, cache);
        let ink = selection_ink(theme, old_active);
        let light_ink = color::relative_luminance(ink) > color::relative_luminance(old_active);
        let lighter =
            color::relative_luminance(old_active) >= color::relative_luminance(background);
        let neutral = if light_ink {
            Rgb::new(255, 255, 255)
        } else {
            Rgb::new(0, 0, 0)
        };
        // Leave room for a quieter grey with the same ink polarity. The small
        // margin allows both the grey and hue-preserving fill to round to u8.
        let minimum = if lighter == light_ink {
            THEME_SELECTION_TEXT_CONTRAST
        } else {
            THEME_SELECTION_TEXT_CONTRAST * SELECTION_FOCUS_SEPARATION + 0.05
        };
        let active =
            color::selection_tint(old_active, theme.selection_background, neutral, minimum);
        let valid = |grey: Rgb| {
            color::contrast_ratio(neutral, grey) >= THEME_SELECTION_TEXT_CONTRAST
                && color::contrast_ratio(active, grey) >= SELECTION_FOCUS_SEPARATION
        };
        let between = |grey: Rgb| {
            let l = color::relative_luminance(grey);
            let a = color::relative_luminance(active);
            let b = color::relative_luminance(background);
            l >= a.min(b) && l <= a.max(b)
        };
        let nearest = |only_between: bool| {
            (0..=255)
                .map(|v| Rgb::new(v, v, v))
                .filter(|grey| valid(*grey) && (!only_between || between(*grey)))
                .min_by(|a, b| {
                    let distance = |grey| {
                        (color::relative_luminance(grey) - color::relative_luminance(old_inactive))
                            .abs()
                    };
                    distance(*a).total_cmp(&distance(*b))
                })
        };
        let inactive = nearest(true)
            .or_else(|| nearest(false))
            .unwrap_or(old_inactive);
        cache.selection_pairs.insert(key, (active, inactive));
        (active, inactive)
    };
    if focused { active } else { inactive }
}

fn legacy_selection_fill_against(
    theme: &kettle_config::Theme,
    background: Rgb,
    target: Rgb,
    focused: bool,
    cache: &mut MinimumContrastCache,
) -> Rgb {
    let key = [
        MinimumContrastCache::color_key(theme.selection_background),
        MinimumContrastCache::color_key(background),
        MinimumContrastCache::color_key(target),
        MinimumContrastCache::color_key(theme.foreground),
        MinimumContrastCache::color_key(theme.selection_foreground)
            | (u32::from(theme.selection_foreground_user) << 24),
        MinimumContrastCache::color_key(theme.background),
    ];
    let active = match cache.active_fills.get(&key) {
        Some(fill) => fill,
        None => {
            let base = color::with_min_contrast_same_hue(
                theme.selection_background,
                background,
                SELECTION_CONTRAST,
            );
            let fill = if target == background {
                base
            } else {
                strengthened_selection(theme, base, target)
            };
            cache.active_fills.insert(key, fill);
            fill
        }
    };
    if focused {
        return active;
    }
    if let Some(fill) = cache.inactive_fills.get(&key) {
        return fill;
    }
    let fill = neutral_selection(theme, active, background, target);
    cache.inactive_fills.insert(key, fill);
    fill
}

/// The ink a selection shows the theme's text in on `fill`.
fn selection_ink(theme: &kettle_config::Theme, fill: Rgb) -> Rgb {
    highlight_ink(
        theme
            .selection_foreground_user
            .then_some(theme.selection_foreground),
        theme,
        theme.foreground,
        fill,
    )
}

/// Whether text on `fill` stays readable and on the same side, light or dark,
/// as it is on `reference`: a dark theme's selection never turns to dark ink.
fn keeps_selection_ink(theme: &kettle_config::Theme, reference: Rgb, fill: Rgb) -> bool {
    let light =
        |ink: Rgb, under: Rgb| color::relative_luminance(ink) > color::relative_luminance(under);
    let (was, ink) = (selection_ink(theme, reference), selection_ink(theme, fill));
    color::contrast_ratio(ink, fill) >= SELECTION_TEXT_CONTRAST
        && light(was, reference) == light(ink, fill)
}

/// `base` made a stronger tint of its hue toward [`SELECTION_CONTRAST`]
/// against `target`, as far as its text keeps [`keeps_selection_ink`]. It only
/// moves away from `target`, on the side it is already on: crossing to the
/// other side would swap a dark selection for a light one.
fn strengthened_selection(theme: &kettle_config::Theme, base: Rgb, target: Rgb) -> Rgb {
    if color::contrast_ratio(base, target) >= SELECTION_CONTRAST
        || !keeps_selection_ink(theme, base, base)
    {
        return base;
    }
    let (hue, saturation, from) = color::hsl(base);
    let end = if color::relative_luminance(base) >= color::relative_luminance(target) {
        1.0
    } else {
        0.0
    };
    let at = |t: f64| color::from_hsl(hue, saturation, from + (end - from) * t);
    // The least step that reaches 3:1, or the end of that side.
    let reach = if color::contrast_ratio(at(1.0), target) >= SELECTION_CONTRAST {
        let (mut lo, mut hi) = (0.0_f64, 1.0_f64);
        for _ in 0..14 {
            let mid = (lo + hi) / 2.0;
            if color::contrast_ratio(at(mid), target) >= SELECTION_CONTRAST {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        hi
    } else {
        1.0
    };
    if keeps_selection_ink(theme, base, at(reach)) {
        return at(reach);
    }
    // Otherwise the furthest step whose text still reads.
    let (mut lo, mut hi) = (0.0_f64, reach);
    for _ in 0..14 {
        let mid = (lo + hi) / 2.0;
        if keeps_selection_ink(theme, base, at(mid)) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    if lo > 0.0 { at(lo) } else { base }
}

/// How much brighter or darker, as a contrast ratio, a focused selection
/// stays than its unfocused grey, so focus shows by strength and not only by
/// hue. Over a see-through background the grey gives up its 2:1 to keep it.
const SELECTION_FOCUS_SEPARATION: f64 = 1.3;

/// The unfocused selection: a grey on the focused `active` fill's side of the
/// theme `background` and at least [`SELECTION_FOCUS_SEPARATION`] quieter
/// than `active`. Of those it is the one nearest `target`, the background as
/// shown, that reaches [`INACTIVE_SELECTION_CONTRAST`] beyond it, or the one
/// nearest `active` when none does; then no further out than its text keeps
/// [`keeps_selection_ink`].
fn neutral_selection(
    theme: &kettle_config::Theme,
    active: Rgb,
    background: Rgb,
    target: Rgb,
) -> Rgb {
    let luminance = color::relative_luminance;
    let lighter = luminance(active) >= luminance(background);
    let beyond = |grey: Rgb, of: Rgb| {
        if lighter {
            luminance(grey) > luminance(of)
        } else {
            luminance(grey) < luminance(of)
        }
    };
    let greys = (0..=255u8).map(|v| Rgb::new(v, v, v));
    let greys: Vec<Rgb> = if lighter {
        greys.collect()
    } else {
        greys.rev().collect()
    };
    let candidates: Vec<Rgb> = greys
        .iter()
        .copied()
        .filter(|grey| {
            beyond(*grey, background)
                && beyond(active, *grey)
                && color::contrast_ratio(active, *grey) >= SELECTION_FOCUS_SEPARATION
        })
        .collect();
    let reached = candidates
        .iter()
        .position(|grey| {
            beyond(*grey, target)
                && color::contrast_ratio(*grey, target) >= INACTIVE_SELECTION_CONTRAST
        })
        .or(candidates.len().checked_sub(1));
    if let Some(reached) = reached {
        return candidates[..=reached]
            .iter()
            .rev()
            .find(|grey| keeps_selection_ink(theme, active, **grey))
            .copied()
            .unwrap_or(candidates[reached]);
    }
    // A fill too close to the background for a grey to fit between them:
    // the grey whose contrast with each is the same.
    let middle = ((luminance(active) + 0.05) * (luminance(background) + 0.05)).sqrt() - 0.05;
    greys
        .into_iter()
        .min_by(|a, b| {
            (luminance(*a) - middle)
                .abs()
                .total_cmp(&(luminance(*b) - middle).abs())
        })
        .unwrap_or(active)
}

/// A pane's selection fills for one frame, resolved against its default
/// background as the pane shows it.
///
/// A selected cell keeps the pane's fill wherever that fill already stands out
/// from the cell's own background, so one selection across a status line or a
/// powerline prompt keeps one colour. Only a cell the fill does not separate
/// from, such as one whose program-set background matches it, gets a fill
/// resolved against its own background. Resolving every cell against its own
/// background instead turned such a selection into a patchwork: a theme colour
/// that already separates from a light cell is kept there as is, so light and
/// bright cells dropped back to the raw, darker theme colour.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PaneSelectionFills {
    /// The pane's default background as drawn, which marks a default cell.
    background: Rgb,
    active: Rgb,
    inactive: Rgb,
    target: Rgb,
}

impl PaneSelectionFills {
    /// `backdrop_alpha` is how opaque the window shows its default background
    /// over the desktop: `1.0` when nothing shows through.
    pub(crate) fn new(
        theme: &kettle_config::Theme,
        background: Rgb,
        backdrop_alpha: f64,
        cache: &mut MinimumContrastCache,
    ) -> Self {
        let base = color::with_min_contrast_same_hue(
            theme.selection_background,
            background,
            SELECTION_CONTRAST,
        );
        let target = selection_contrast_target(background, base, backdrop_alpha);
        Self {
            background,
            target,
            active: selection_fill_against(theme, background, target, true, cache),
            inactive: selection_fill_against(theme, background, target, false, cache),
        }
    }

    /// The fill a selection row paints, for a focused or unfocused window.
    pub(crate) fn row(&self, focused: bool) -> Rgb {
        if focused { self.active } else { self.inactive }
    }

    pub(crate) fn outline(&self, theme: &kettle_config::Theme, focused: bool) -> Option<Rgb> {
        if user_selection_colors(theme) {
            return None;
        }
        let minimum = if focused {
            SELECTION_CONTRAST
        } else {
            INACTIVE_SELECTION_CONTRAST
        };
        let fill = self.row(focused);
        (color::contrast_ratio(fill, self.target) < minimum)
            .then(|| color::with_min_contrast_same_hue(fill, self.target, SELECTION_CONTRAST))
    }

    pub(crate) fn outline_backdrop(&self) -> Rgb {
        self.target
    }

    /// The fill under a `highlight`ed cell whose background shows as
    /// `background`. The current search match keeps its search fill.
    pub(crate) fn cell(
        &self,
        highlight: CellHighlight,
        cfg: &kettle_config::Config,
        theme: &kettle_config::Theme,
        background: Rgb,
        cache: &mut MinimumContrastCache,
    ) -> Rgb {
        let focused = match highlight {
            CellHighlight::None => return background,
            CellHighlight::Search(true) => return search_fill(cfg, theme),
            CellHighlight::Search(false) => {
                let row =
                    legacy_selection_fill_against(theme, self.background, self.target, true, cache);
                return if background == self.background
                    || color::contrast_ratio(row, background) >= SELECTION_CONTRAST
                {
                    row
                } else {
                    legacy_selection_fill_against(theme, background, background, true, cache)
                };
            }
            CellHighlight::Selection => true,
            CellHighlight::InactiveSelection => false,
        };
        let row = self.row(focused);
        // Keep both focus states from the same pair, including local fallbacks.
        if background == self.background
            || (color::contrast_ratio(self.active, background) >= SELECTION_CONTRAST
                && color::contrast_ratio(self.inactive, background) >= INACTIVE_SELECTION_CONTRAST)
        {
            row
        } else {
            selection_fill(theme, background, focused, cache)
        }
    }
}

/// The current search match's fill.
fn search_fill(cfg: &kettle_config::Config, theme: &kettle_config::Theme) -> Rgb {
    cfg.search_background.unwrap_or(theme.palette[3])
}

/// How much brighter or darker, as a contrast ratio, the current search
/// match's fill must be than the other matches' for the fills alone to set it
/// apart by strength and not only by hue.
const CURRENT_MATCH_SEPARATION: f64 = 1.3;

/// Whether the current search match needs an underline to stand apart from
/// the other matches: only when the two fills, over the theme background,
/// are closer than [`CURRENT_MATCH_SEPARATION`]. The underline sits on the
/// descender rows of the match's own text, so it is not drawn otherwise.
pub(crate) fn current_match_needs_underline(
    cfg: &kettle_config::Config,
    theme: &kettle_config::Theme,
    cache: &mut MinimumContrastCache,
) -> bool {
    let [current, other] = [true, false].map(|current| {
        highlight_colors_cached(
            CellHighlight::Search(current),
            cfg,
            theme,
            theme.foreground,
            theme.background,
            cache,
        )
        .1
    });
    color::contrast_ratio(current, other) < CURRENT_MATCH_SEPARATION
}

/// The fill a `highlight` paints over `background` and its text colour, with
/// the fill resolved against `background` alone.
pub(crate) fn highlight_colors_cached(
    highlight: CellHighlight,
    cfg: &kettle_config::Config,
    theme: &kettle_config::Theme,
    foreground: Rgb,
    background: Rgb,
    cache: &mut MinimumContrastCache,
) -> (Rgb, Rgb) {
    let bg = match highlight {
        CellHighlight::Search(true) => search_fill(cfg, theme),
        CellHighlight::Search(false) => {
            legacy_selection_fill_against(theme, background, background, true, cache)
        }
        _ => selection_fill(
            theme,
            background,
            !matches!(highlight, CellHighlight::InactiveSelection),
            cache,
        ),
    };
    (
        highlight_ink_cached(highlight, cfg, theme, foreground, bg, cache),
        bg,
    )
}

/// The text colour of a `highlight`ed cell whose ink is `foreground`, on the
/// `fill` painted under it.
pub(crate) fn highlight_ink_cached(
    highlight: CellHighlight,
    cfg: &kettle_config::Config,
    theme: &kettle_config::Theme,
    foreground: Rgb,
    bg: Rgb,
    cache: &mut MinimumContrastCache,
) -> Rgb {
    let explicit = match highlight {
        CellHighlight::Search(true) => cfg.search_foreground,
        _ => theme
            .selection_foreground_user
            .then_some(theme.selection_foreground),
    };
    let minimum = if matches!(
        highlight,
        CellHighlight::Selection | CellHighlight::InactiveSelection
    ) && !user_selection_colors(theme)
    {
        THEME_SELECTION_TEXT_CONTRAST
    } else {
        SELECTION_TEXT_CONTRAST
    };
    let key = [
        MinimumContrastCache::color_key(foreground)
            | (u32::from(minimum > SELECTION_TEXT_CONTRAST) << 24),
        MinimumContrastCache::color_key(bg),
        explicit
            .map(MinimumContrastCache::color_key)
            .unwrap_or(u32::MAX),
        MinimumContrastCache::color_key(theme.selection_foreground),
        MinimumContrastCache::color_key(theme.foreground),
        MinimumContrastCache::color_key(theme.background),
    ];
    if let Some(fg) = cache.highlight_ink.get(&key) {
        return fg;
    }
    let fg = highlight_ink_with_minimum(explicit, theme, foreground, bg, minimum);
    cache.highlight_ink.insert(key, fg);
    fg
}

/// User colours have precedence when readable, followed by the cell's ink.
/// If neither passes, choose the strongest neutral instead of barely AA ink.
fn highlight_ink(
    explicit: Option<Rgb>,
    theme: &kettle_config::Theme,
    foreground: Rgb,
    bg: Rgb,
) -> Rgb {
    highlight_ink_with_minimum(explicit, theme, foreground, bg, SELECTION_TEXT_CONTRAST)
}

fn highlight_ink_with_minimum(
    explicit: Option<Rgb>,
    theme: &kettle_config::Theme,
    foreground: Rgb,
    bg: Rgb,
    minimum: f64,
) -> Rgb {
    for fg in explicit.into_iter().chain([foreground]) {
        if color::contrast_ratio(fg, bg) >= minimum {
            return fg;
        }
    }
    [
        theme.selection_foreground,
        theme.foreground,
        theme.background,
        Rgb::new(255, 255, 255),
        Rgb::new(0, 0, 0),
    ]
    .into_iter()
    .max_by(|a, b| color::contrast_ratio(*a, bg).total_cmp(&color::contrast_ratio(*b, bg)))
    .expect("highlight candidates")
}

#[cfg(test)]
pub(crate) fn resolved_cell_foreground(
    fg: Rgb,
    bg: Rgb,
    highlight: CellHighlight,
    dim: bool,
    bold: bool,
    cfg: &kettle_config::Config,
    theme: &kettle_config::Theme,
) -> Rgb {
    resolved_cell_foreground_cached(
        fg,
        bg,
        highlight,
        (dim, bold),
        cfg,
        theme,
        &mut MinimumContrastCache::default(),
    )
}

pub(crate) fn resolved_cell_foreground_cached(
    fg: Rgb,
    bg: Rgb,
    highlight: CellHighlight,
    attributes: (bool, bool),
    cfg: &kettle_config::Config,
    theme: &kettle_config::Theme,
    cache: &mut MinimumContrastCache,
) -> Rgb {
    let (dim, _) = attributes;
    match highlight {
        CellHighlight::None => {
            let fg = transformed_foreground(fg, bg, dim);
            cache.resolve(fg, bg, cfg.minimum_contrast as f64)
        }
        _ => {
            let (_, fill) = highlight_colors_cached(highlight, cfg, theme, fg, bg, cache);
            resolved_highlight_foreground_cached(fg, fill, highlight, cfg, theme, cache)
        }
    }
}

/// The final colour of ink `fg` in a `highlight`ed cell painted with `fill`:
/// highlight text ignores SGR dim, and `minimum-contrast` applies after it.
pub(crate) fn resolved_highlight_foreground_cached(
    fg: Rgb,
    fill: Rgb,
    highlight: CellHighlight,
    cfg: &kettle_config::Config,
    theme: &kettle_config::Theme,
    cache: &mut MinimumContrastCache,
) -> Rgb {
    let fg = highlight_ink_cached(highlight, cfg, theme, fg, fill, cache);
    cache.resolve(fg, fill, cfg.minimum_contrast as f64)
}

/// Terminator parity, terminatorlib/config.py:106 + 117: compose the kettle
/// background opacity with Terminator's `background_darkness` and
/// `background_type`:
///
///   bg-type = solid (default):  alpha = background_opacity
///   bg-type = transparent:      alpha = background_opacity * background_darkness
///   bg-type = image/starfield:  same as transparent; darkness lets the
///                               backdrop show through the terminal area, not
///                               only behind the chrome
///
/// `background_darkness` runs from see-through (`0.0`) to fully covered
/// (`1.0`), because Terminator assigns it straight to the background colour's
/// alpha and its users lower it for more transparency.
/// `darkness_scales_the_backdrop_toward_see_through` pins that direction.
///
/// Parsing already clamps every input.
pub(crate) fn composed_bg_alpha(cfg: &kettle_config::Config) -> f64 {
    use kettle_config::BackgroundType;
    match cfg.background_type {
        BackgroundType::Solid => cfg.background_opacity as f64,
        // Starfield is an opaque kettle-drawn wallpaper, so the cell backgrounds
        // dim the same way as an image (darkness lets the field show through the
        // terminal area, not just behind the chrome).
        BackgroundType::Transparent | BackgroundType::Image | BackgroundType::Starfield => {
            (cfg.background_opacity as f64) * (cfg.background_darkness as f64)
        }
    }
}

/// Whether the window itself must support non-opaque presentation for the
/// configured background. Kept shared with window creation so wgpu never
/// selects an alpha mode for pixels the OS window was created unable to show.
pub fn window_requires_alpha_surface(cfg: &kettle_config::Config) -> bool {
    use kettle_config::BackgroundType;

    match cfg.background_type {
        BackgroundType::Solid | BackgroundType::Transparent => composed_bg_alpha(cfg) < 1.0,
        // Image alpha is unknown until decode. Starfield is different: its
        // back-most shader writes alpha 1 across the full surface, regardless
        // of the tint darkness used for terminal cells above it.
        BackgroundType::Image => true,
        BackgroundType::Starfield => false,
    }
}

pub(crate) fn background_has_wallpaper(cfg: &kettle_config::Config) -> bool {
    matches!(
        cfg.background_type,
        kettle_config::BackgroundType::Image | kettle_config::BackgroundType::Starfield
    )
}

/// Whether the back-most content proves alpha 1 at every surface pixel.
/// Once an opaque base covers the surface, source-over compositing cannot make
/// any later pixel translucent, regardless of the alpha of panes, glyphs,
/// inline images, or overlays.
pub(crate) fn final_scene_is_uniformly_opaque(
    cfg: &kettle_config::Config,
    opaque_wallpaper_covers_surface: bool,
) -> bool {
    match cfg.background_type {
        // The procedural wallpaper is a fullscreen oversized triangle whose
        // fragment shader always writes alpha 1. Unlike an image, there is no
        // decoded source alpha or cover-mode geometry to prove at runtime.
        kettle_config::BackgroundType::Starfield => true,
        kettle_config::BackgroundType::Image => opaque_wallpaper_covers_surface,
        kettle_config::BackgroundType::Solid | kettle_config::BackgroundType::Transparent => {
            composed_bg_alpha(cfg) >= 1.0
        }
    }
}

/// How opaque a pane's default background shows over whatever is behind the
/// window: the composed background alpha while the desktop shows through, or
/// `1.0` when an opaque surface, a wallpaper covering the window or the OS
/// (macOS Reduce Transparency) leaves nothing behind it to see.
pub(crate) fn selection_backdrop_alpha(
    cfg: &kettle_config::Config,
    alpha_mode: wgpu::CompositeAlphaMode,
    opaque_wallpaper_covers_surface: bool,
    window_opaque: bool,
) -> f64 {
    if window_opaque
        || alpha_mode == wgpu::CompositeAlphaMode::Opaque
        || final_scene_is_uniformly_opaque(cfg, opaque_wallpaper_covers_surface)
    {
        1.0
    } else {
        composed_bg_alpha(cfg).clamp(0.0, 1.0)
    }
}

/// A premultiplied scene needs the fullscreen unpremultiply pass only for a
/// PostMultiplied surface and only while alpha can differ from one. At alpha 1,
/// straight and premultiplied RGB are identical.
pub(crate) fn needs_postmultiplied_presentation(
    alpha_mode: wgpu::CompositeAlphaMode,
    scene_is_uniformly_opaque: bool,
) -> bool {
    matches!(alpha_mode, wgpu::CompositeAlphaMode::PostMultiplied) && !scene_is_uniformly_opaque
}

pub(crate) fn desired_alpha_mode(
    cfg: &kettle_config::Config,
    supported: &[wgpu::CompositeAlphaMode],
) -> wgpu::CompositeAlphaMode {
    let preferred = if window_requires_alpha_surface(cfg) {
        [
            wgpu::CompositeAlphaMode::PreMultiplied,
            wgpu::CompositeAlphaMode::PostMultiplied,
            wgpu::CompositeAlphaMode::Auto,
            wgpu::CompositeAlphaMode::Inherit,
            wgpu::CompositeAlphaMode::Opaque,
        ]
    } else {
        [
            wgpu::CompositeAlphaMode::Opaque,
            wgpu::CompositeAlphaMode::PreMultiplied,
            wgpu::CompositeAlphaMode::PostMultiplied,
            wgpu::CompositeAlphaMode::Auto,
            wgpu::CompositeAlphaMode::Inherit,
        ]
    };
    preferred
        .into_iter()
        .find(|mode| supported.contains(mode))
        .unwrap_or_else(|| {
            supported
                .first()
                .copied()
                .unwrap_or(wgpu::CompositeAlphaMode::Opaque)
        })
}

pub(crate) fn gc(c: Rgb) -> GColor {
    GColor::rgb(c.r, c.g, c.b)
}

#[cfg(test)]
mod selection_contrast_tests {
    use super::*;

    /// A focused fill too close to the background for a grey to sit 1.3:1
    /// from it still gets a grey between the two, not the background itself.
    #[test]
    fn an_unfocused_grey_fits_between_a_faint_fill_and_its_background() {
        let theme = kettle_config::Theme::default();
        let luminance = color::relative_luminance;
        for (active, background) in [
            (Rgb::new(60, 63, 75), Rgb::new(52, 55, 65)),
            (Rgb::new(215, 218, 228), Rgb::new(225, 225, 228)),
        ] {
            assert!(color::contrast_ratio(active, background) < 1.3);
            let grey = neutral_selection(&theme, active, background, background);
            assert!(grey.r == grey.g && grey.g == grey.b, "{grey:?}");
            let (low, high) = if luminance(active) > luminance(background) {
                (background, active)
            } else {
                (active, background)
            };
            assert!(
                luminance(low) < luminance(grey) && luminance(grey) < luminance(high),
                "{grey:?} is not between {active:?} and {background:?}"
            );
        }
    }

    #[test]
    fn inactive_search_fills_contrast_with_each_cell_background() {
        let theme = kettle_config::Theme {
            selection_foreground_explicit: false,
            selection_foreground_user: false,
            ..kettle_config::Theme::default()
        };
        let cfg = kettle_config::Config::default();
        let mut cache = MinimumContrastCache::default();
        for bg in [
            Rgb::new(0, 0, 0),
            Rgb::new(128, 128, 128),
            Rgb::new(255, 255, 255),
            theme.selection_background,
        ] {
            let (fg, fill) = highlight_colors_cached(
                CellHighlight::Search(false),
                &cfg,
                &theme,
                theme.foreground,
                bg,
                &mut cache,
            );
            assert!(color::contrast_ratio(fill, bg) >= 3.0);
            assert!(color::contrast_ratio(fg, fill) >= 4.5);
        }
    }

    /// The default theme's current-match fill stands apart from the other
    /// matches by strength, so it draws no underline over the match's
    /// descenders. A current-match fill set to the other matches' own needs
    /// the underline under every bundled theme.
    #[test]
    fn only_a_current_match_fill_like_the_others_needs_an_underline() {
        let mut cache = MinimumContrastCache::default();
        let cfg = kettle_config::Config::default();
        assert!(!current_match_needs_underline(&cfg, &cfg.theme, &mut cache));
        let mut underlined = 0;
        for name in kettle_config::Theme::list() {
            let theme = kettle_config::Theme::by_name(name);
            let mut cfg = kettle_config::Config::default();
            underlined += usize::from(current_match_needs_underline(&cfg, &theme, &mut cache));
            let (_, other) = highlight_colors_cached(
                CellHighlight::Search(false),
                &cfg,
                &theme,
                theme.foreground,
                theme.background,
                &mut cache,
            );
            cfg.search_background = Some(other);
            assert!(
                current_match_needs_underline(&cfg, &theme, &mut cache),
                "{name}"
            );
        }
        eprintln!(
            "{underlined} of {} bundled themes underline the current match",
            kettle_config::Theme::list().len()
        );
    }

    #[test]
    fn faint_selection_is_visible_and_readable_and_strong_selection_is_unchanged() {
        let mut theme = kettle_config::Theme {
            background: Rgb::new(20, 20, 20),
            selection_background: Rgb::new(24, 24, 24),
            selection_foreground: Rgb::new(220, 220, 220),
            selection_foreground_explicit: false,
            selection_foreground_user: false,
            selection_background_user: true,
            ..kettle_config::Theme::default()
        };
        let (fg, bg) = selection_colors(&theme, theme.background);
        assert!(color::contrast_ratio(bg, theme.background) >= 3.0);
        assert!(color::contrast_ratio(fg, bg) >= 4.5);
        theme.selection_background = Rgb::new(220, 220, 220);
        theme.selection_foreground = Rgb::new(20, 20, 20);
        theme.selection_foreground_explicit = true;
        assert_eq!(
            selection_colors(&theme, theme.background),
            (Rgb::new(0, 0, 0), theme.selection_background)
        );
    }
}
