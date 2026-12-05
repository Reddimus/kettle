//! iTerm2 inline image protocol: `OSC 1337 ; File=<args> : <base64> ST`.

use crate::graphics_limits::GraphicsBudget;
use crate::image::{ImageData, Placed, PlacementGeometry};
use std::num::NonZeroU32;

/// One axis of an OSC 1337 display box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dimension {
    Auto,
    Cells(NonZeroU32),
    Pixels(NonZeroU32),
    Percent(NonZeroU32),
}

impl Dimension {
    fn parse(value: &str) -> Option<Self> {
        if value == "auto" {
            return Some(Self::Auto);
        }
        if !value.as_bytes().first()?.is_ascii_digit() {
            return None;
        }
        if let Some(n) = value.strip_suffix("px") {
            Some(Self::Pixels(n.parse().ok()?))
        } else if let Some(n) = value.strip_suffix('%') {
            Some(Self::Percent(n.parse().ok()?))
        } else {
            Some(Self::Cells(value.parse().ok()?))
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageSize {
    pub width: Dimension,
    pub height: Dimension,
    pub preserve_aspect_ratio: bool,
}

/// Decode an `OSC 1337` body (the bytes after `OSC` and before `ST`, i.e.
/// starting with `1337;File=`), returning the image **only** when it is meant
/// to be displayed inline.
///
/// The `File=` args are `;`-separated `key=value` pairs. Only `inline=1`
/// draws the payload in the terminal grid. `inline=0` or an absent `inline` is
/// a plain file download, iTerm2's default, and must not render as an image.
/// For any non-inline transfer this returns `None` and the bytes are consumed.
pub fn decode(body: &str) -> Option<ImageData> {
    decode_with_budget(body, &GraphicsBudget::default()).map(|placed| placed.img)
}

pub(crate) fn decode_with_budget(body: &str, budget: &GraphicsBudget) -> Option<Placed> {
    if body.len() > budget.limits().sequence_bytes {
        return None;
    }
    let rest = body.strip_prefix("1337;File=")?;
    let (args, b64) = rest.split_once(':')?;
    let mut inline = false;
    let mut size = ImageSize {
        width: Dimension::Auto,
        height: Dimension::Auto,
        preserve_aspect_ratio: true,
    };
    for (key, value) in args.split(';').filter_map(|arg| arg.split_once('=')) {
        let value = value.trim();
        let key = key.trim();
        if key.eq_ignore_ascii_case("inline") {
            inline |= value == "1";
        } else if key.eq_ignore_ascii_case("width") {
            size.width = Dimension::parse(value)?;
        } else if key.eq_ignore_ascii_case("height") {
            size.height = Dimension::parse(value)?;
        } else if key.eq_ignore_ascii_case("preserveAspectRatio") {
            size.preserve_aspect_ratio = value != "0";
        }
    }
    if !inline {
        return None;
    }
    let (bytes, _decoded_reservation) = crate::decode_base64::decode(b64, budget).ok()?;
    let img = ImageData::from_encoded_with_budget(&bytes, budget)?;
    Some(Placed {
        geometry: PlacementGeometry::Iterm(size),
        ..Placed::plain(img)
    })
}

#[cfg(test)]
mod tests {
    use super::decode_with_budget;
    use crate::graphics_limits::{GraphicsBudget, GraphicsLimits};
    use crate::image::ImageData;
    use base64::Engine;

    /// Decode with an ISOLATED graphics budget. The public `decode()` uses the
    /// process-shared default budget, so under cargo's parallel test runner
    /// another test's live transient-CPU reservation could make a well-formed
    /// image decode to `None`. The isolated account runs the same decode logic.
    fn decode(body: &str) -> Option<ImageData> {
        let budget =
            GraphicsBudget::isolated(GraphicsLimits::default()).expect("isolated graphics budget");
        decode_with_budget(body, &budget).map(|placed| placed.img)
    }

    #[test]
    fn transient_peak_keeps_only_base64_output_and_decoder_scratch() {
        let limits = GraphicsLimits {
            image_bytes: 1024,
            ..GraphicsLimits::default()
        };
        let budget = GraphicsBudget::isolated(limits).unwrap();
        let mut bytes = png(4, 4);
        bytes.resize(4096, 0);
        let mut payload = base64::engine::general_purpose::STANDARD.encode(bytes);
        payload.insert(4, '\n');
        let body = format!("1337;File=inline=1;width=400px;height=300px:{payload}");
        let placed = decode_with_budget(&body, &budget).expect("line-wrapped PNG");
        assert_eq!((placed.img.width, placed.img.height), (4, 4));
        assert_eq!(budget.usage(), (64, 64, 0, 0));
        assert_eq!(budget.transient_usage(), (0, 4098 + 1024));
        drop(placed);
        assert_eq!(budget.usage(), (0, 0, 0, 0));
        let held = budget
            .reserve_transient_cpu(limits.transient_cpu_bytes)
            .unwrap();
        assert!(decode_with_budget(&body, &budget).is_none());
        assert_eq!(budget.transient_usage().0, held.bytes());
        drop(held);
        assert_eq!(budget.usage(), (0, 0, 0, 0));
    }

    /// Encode a solid `w`×`h` RGBA PNG (the wire format an iTerm2 client
    /// sends), matching the helper used in `image.rs`'s decoder tests.
    fn png(w: u32, h: u32) -> Vec<u8> {
        use image::ImageEncoder;
        let pixels = vec![0u8; (w as usize) * (h as usize) * 4];
        let mut buf = Vec::new();
        image::codecs::png::PngEncoder::new(&mut buf)
            .write_image(&pixels, w, h, image::ExtendedColorType::Rgba8)
            .expect("encode test PNG");
        buf
    }

    #[test]
    fn decodes_a_well_formed_osc1337_body() {
        let b64 = base64::engine::general_purpose::STANDARD.encode(png(3, 2));
        // `inline=1` marks it for display; the size= arg is informational. Only
        // an inline image decodes; the base64 after the `:` is the payload.
        let body = format!("1337;File=size=99;inline=1:{b64}");
        let img = decode(&body).expect("valid OSC 1337 body should decode");
        assert_eq!((img.width, img.height), (3, 2));
    }

    #[test]
    fn non_inline_file_transfer_is_not_rendered() {
        // inline=0 or an absent `inline` key is a plain file download (iTerm2's
        // default), NOT an image to draw — decode must return None so the bytes
        // are consumed rather than splatted onto the grid as a bogus image.
        let b64 = base64::engine::general_purpose::STANDARD.encode(png(3, 2));
        // Explicit inline=0.
        assert!(
            decode(&format!("1337;File=name=Zg==;size=10;inline=0:{b64}")).is_none(),
            "inline=0 must not render inline"
        );
        // Absent inline key → defaults to download.
        assert!(
            decode(&format!("1337;File=name=Zg==;size=10:{b64}")).is_none(),
            "absent inline must not render inline"
        );
        // Empty args (no inline) → still a download.
        assert!(
            decode(&format!("1337;File=:{b64}")).is_none(),
            "no args means no inline display"
        );
        // inline=1 still renders (case-insensitive key, surrounding-space tolerant).
        let img = decode(&format!("1337;File=inline=1;size=10:{b64}"))
            .expect("inline=1 should still render");
        assert_eq!((img.width, img.height), (3, 2));
    }

    #[test]
    fn invalid_dimensions_are_rejected_before_decoding() {
        let budget = GraphicsBudget::isolated(GraphicsLimits::default()).unwrap();
        let png = base64::engine::general_purpose::STANDARD.encode(png(30, 12));
        for arg in [
            "width=0",
            "height=0%",
            "height=-1px",
            "width=3em",
            "height=2.5",
            "width=4294967296",
        ] {
            assert!(
                decode_with_budget(&format!("1337;File=inline=1;{arg}:{png}"), &budget).is_none(),
                "{arg}"
            );
        }
        assert_eq!(budget.transient_usage(), (0, 0));
    }

    #[test]
    fn rejects_malformed_bodies_without_panicking() {
        // Wrong OSC number / missing `File=` prefix.
        assert!(decode("1337;Foo=:abcd").is_none());
        assert!(decode("9;hello").is_none());
        // Missing the `:` that separates args from the payload.
        assert!(decode("1337;File=inline=1").is_none());
        // Present separator but the payload is not valid base64.
        assert!(decode("1337;File=inline=1:@@@not-base64@@@").is_none());
        // Valid base64 that is not a valid image → graceful None.
        let junk = base64::engine::general_purpose::STANDARD.encode(b"not an image");
        assert!(decode(&format!("1337;File=inline=1:{junk}")).is_none());
    }
}
