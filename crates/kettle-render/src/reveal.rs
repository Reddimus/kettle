//! How far an overlay surface is through its open or close transition.
//!
//! The UI owns the timing (`kettle-ui`'s `motion::Transition`) and hands
//! each surface a [`Reveal`]: an opacity and an offset in physical pixels.
//! The renderer applies it to the instances and text areas the surface
//! queued, after they are laid out, so the layout code and the hit tests
//! never see it. A settled surface carries [`Reveal::SHOWN`] and is left
//! untouched.
//!
//! A text run shaped with a colour of its own (a matched character, a key in
//! a hint, a warning chip) is baked into its buffer and never sees the text
//! area's default colour. It is shaped in [`run_color`] at the surface's
//! [`Reveal::alpha`] instead, and the cache that keeps the shaped buffer keys
//! on that alpha only while it is below 255, so a settled frame keys and
//! shapes as one that never animated.

use glyphon::{Color as GColor, TextArea, TextBounds};
use kettle_config::Rgb;

use crate::imgpipe::ImageItem;
use crate::quad::QuadInstance;
use crate::rounded_surface::RoundedSurface;

/// One overlay surface's place in its transition.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reveal {
    /// Multiplies the alpha of everything the surface draws, `0.0..=1.0`.
    pub opacity: f32,
    /// Moves everything the surface draws, in physical pixels, except its
    /// window-wide backdrop.
    pub offset: (f32, f32),
    /// The surface has closed and this frame draws what it last showed,
    /// fading out. A closing surface no longer holds keyboard focus.
    pub closing: bool,
}

impl Reveal {
    /// Settled and fully shown.
    pub const SHOWN: Self = Self {
        opacity: 1.0,
        offset: (0.0, 0.0),
        closing: false,
    };

    /// Whether drawing with this reveal changes nothing.
    pub fn is_shown(self) -> bool {
        self.opacity >= 1.0 && self.offset == (0.0, 0.0)
    }

    fn opacity(self) -> f32 {
        self.opacity.clamp(0.0, 1.0)
    }

    /// The alpha an opaque colour on this surface draws with: 255 unless the
    /// surface is fading, and the same alpha [`reveal_text`] gives an opaque
    /// default colour.
    pub(crate) fn alpha(self) -> u8 {
        fade(u8::MAX, self.opacity())
    }

    /// The offset in whole pixels, so text moves without resampling.
    fn shift(self) -> (f32, f32) {
        (self.offset.0.round(), self.offset.1.round())
    }
}

impl Default for Reveal {
    fn default() -> Self {
        Self::SHOWN
    }
}

/// Each animated overlay surface's reveal. The default is every surface
/// settled.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OverlayMotion {
    /// The context menu or picker, with every open menu level.
    pub menu: Reveal,
    pub settings: Reveal,
    /// The confirmation dialog and its backdrop.
    pub confirm: Reveal,
    /// The find bar.
    pub search: Reveal,
    /// The centered floating media viewer and its backdrop.
    pub media_viewer: Reveal,
    /// The text field, following the surface that owns it (a picker's
    /// query or Settings' search box).
    pub text_field: Reveal,
}

fn fade(alpha: u8, opacity: f32) -> u8 {
    (f32::from(alpha) * opacity).round() as u8
}

/// The colour of a run shaped with `color` on a surface whose
/// [`Reveal::alpha`] is `alpha`. At 255 it is the opaque colour itself.
pub(crate) fn run_color(color: Rgb, alpha: u8) -> GColor {
    GColor::rgba(color.r, color.g, color.b, alpha)
}

/// Fade and move `quads`.
pub(crate) fn reveal_quads(quads: &mut [QuadInstance], reveal: Reveal) {
    if reveal.is_shown() {
        return;
    }
    let opacity = reveal.opacity();
    let (dx, dy) = reveal.shift();
    for quad in quads {
        quad.pos[0] += dx;
        quad.pos[1] += dy;
        quad.color[3] *= opacity;
    }
}

/// Fade `surfaces`, and move them unless `fixed` (a window-wide backdrop).
pub(crate) fn reveal_surfaces(surfaces: &mut [RoundedSurface], reveal: Reveal, fixed: bool) {
    if reveal.is_shown() {
        return;
    }
    let opacity = reveal.opacity();
    let (dx, dy) = if fixed { (0.0, 0.0) } else { reveal.shift() };
    for surface in surfaces {
        surface.pos[0] += dx;
        surface.pos[1] += dy;
        surface.fill[3] *= opacity;
        surface.stroke[3] *= opacity;
    }
}

/// Fade and move `items`.
pub(crate) fn reveal_images(items: &mut [ImageItem], reveal: Reveal) {
    if reveal.is_shown() {
        return;
    }
    let opacity = reveal.opacity();
    let (dx, dy) = reveal.shift();
    for item in items {
        item.translate_and_fade(dx, dy, opacity);
    }
}

/// Fade and move `areas`. This fades each area's default colour; a run with
/// a colour of its own was shaped in [`run_color`] already.
pub(crate) fn reveal_text(areas: &mut [TextArea<'_>], reveal: Reveal) {
    if reveal.is_shown() {
        return;
    }
    let opacity = reveal.opacity();
    let (dx, dy) = reveal.shift();
    let (ix, iy) = (dx as i32, dy as i32);
    for area in areas {
        area.left += dx;
        area.top += dy;
        area.bounds = TextBounds {
            left: area.bounds.left.saturating_add(ix),
            top: area.bounds.top.saturating_add(iy),
            right: area.bounds.right.saturating_add(ix),
            bottom: area.bounds.bottom.saturating_add(iy),
        };
        let color = area.default_color;
        area.default_color =
            GColor::rgba(color.r(), color.g(), color.b(), fade(color.a(), opacity));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quad() -> QuadInstance {
        QuadInstance {
            pos: [10.0, 20.0],
            size: [30.0, 40.0],
            color: [0.1, 0.2, 0.3, 0.8],
        }
    }

    fn surface() -> RoundedSurface {
        RoundedSurface {
            pos: [10.0, 20.0],
            size: [30.0, 40.0],
            fill: [0.1, 0.2, 0.3, 1.0],
            stroke: [0.4, 0.5, 0.6, 0.5],
            params: [4.0, 1.0, 0.0, 0.0],
        }
    }

    #[test]
    fn a_settled_reveal_changes_nothing() {
        assert!(Reveal::SHOWN.is_shown());
        assert_eq!(Reveal::default(), Reveal::SHOWN);
        assert!(OverlayMotion::default().menu.is_shown());
        // A closing surface at full opacity in place draws as it did.
        assert!(
            Reveal {
                closing: true,
                ..Reveal::SHOWN
            }
            .is_shown()
        );
        let mut quads = [quad()];
        reveal_quads(&mut quads, Reveal::SHOWN);
        assert_eq!(quads[0].pos, quad().pos);
        assert_eq!(quads[0].color, quad().color);
        let mut surfaces = [surface()];
        reveal_surfaces(&mut surfaces, Reveal::SHOWN, false);
        assert_eq!(surfaces[0].pos, surface().pos);
        assert_eq!(surfaces[0].fill, surface().fill);
    }

    #[test]
    fn a_partial_reveal_fades_and_moves_by_whole_pixels() {
        let reveal = Reveal {
            opacity: 0.5,
            offset: (0.0, -6.4),
            closing: false,
        };
        assert!(!reveal.is_shown());
        let mut quads = [quad()];
        reveal_quads(&mut quads, reveal);
        assert_eq!(quads[0].pos, [10.0, 14.0]);
        assert_eq!(quads[0].size, quad().size);
        assert_eq!(quads[0].color, [0.1, 0.2, 0.3, 0.4]);

        let mut surfaces = [surface(), surface()];
        reveal_surfaces(&mut surfaces[..1], reveal, true);
        reveal_surfaces(&mut surfaces[1..], reveal, false);
        // A backdrop fades in place; the panel also moves.
        assert_eq!(surfaces[0].pos, [10.0, 20.0]);
        assert_eq!(surfaces[1].pos, [10.0, 14.0]);
        for surface in surfaces {
            assert_eq!(surface.fill[3], 0.5);
            assert_eq!(surface.stroke[3], 0.25);
            assert_eq!(surface.params, [4.0, 1.0, 0.0, 0.0]);
        }
    }

    #[test]
    fn opacity_outside_its_range_is_clamped() {
        let mut quads = [quad()];
        reveal_quads(
            &mut quads,
            Reveal {
                opacity: -1.0,
                ..Reveal::SHOWN
            },
        );
        assert_eq!(quads[0].color[3], 0.0);
    }
}
