//! Decoded image payload shared between the VT layer and the renderer.

mod jpeg;

use std::sync::Arc;

use crate::graphics_limits::{GraphicsBudget, GraphicsReservation};

/// Decompression-bomb defense: max per-axis pixel count
/// accepted by `ImageData::from_encoded`. Matches `sixel::MAX_DIM`
/// (same realistic-terminal envelope).
pub const MAX_IMAGE_DIM: u32 = 8192;

/// Decompression-bomb defense: max decoded RGBA image size. The independent axis cap still rejects
/// pathological shapes; the byte cap limits any one retained image to 64 MiB.
pub const MAX_IMAGE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DecodeError {
    InvalidImage,
    NoSpace,
    ProcessNoSpace { needed: usize },
}

impl DecodeError {
    pub(crate) fn from_reserve(err: crate::graphics_limits::ReserveError) -> Self {
        match err {
            crate::graphics_limits::ReserveError::Process { needed } => {
                Self::ProcessNoSpace { needed }
            }
            crate::graphics_limits::ReserveError::Scope
            | crate::graphics_limits::ReserveError::Transient
            | crate::graphics_limits::ReserveError::Image => Self::NoSpace,
        }
    }
}

/// A decoded image plus placement metadata (kitty image/placement ids +
/// z-index; Sixel/iTerm2 use `id = None`, `placement_id = 0`, `z = 0`).
#[derive(Clone, Debug)]
pub struct Placed {
    pub img: ImageData,
    pub id: Option<u32>,
    /// Kitty placement id (`p=`). Zero means an anonymous placement.
    pub placement_id: u32,
    pub z: i32,
    /// Kitty source/destination geometry. `None` preserves the legacy
    /// Sixel/iTerm2 placement and cursor policy.
    pub params: Option<PlacementParams>,
    /// Pending command completion; consumed before retaining a core placement.
    pub completion: Option<crate::kitty::PlacementCompletion>,
}

/// Raw Kitty placement geometry, resolved against live cell/pixel dimensions
/// by kettle-core. Keeping the protocol values allows monitor/DPI changes to
/// recompute natural-size and one-axis-auto placements without losing intent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlacementParams {
    /// Source rectangle in image pixels (`x,y,w,h`); zero width/height means
    /// "to the image edge".
    pub source_x: u32,
    pub source_y: u32,
    pub source_width: u32,
    pub source_height: u32,
    /// Destination rectangle in cells (`c,r`); zero means auto.
    pub columns: u32,
    pub rows: u32,
    /// Pixel offset within the first destination cell (`X,Y`).
    pub cell_x_offset: u32,
    pub cell_y_offset: u32,
    /// Kitty `C=1`: do not move the application cursor after placement.
    pub suppress_cursor_movement: bool,
}

impl Placed {
    pub fn plain(img: ImageData) -> Placed {
        Placed {
            img,
            id: None,
            placement_id: 0,
            z: 0,
            params: None,
            completion: None,
        }
    }
}

/// Read-only pixels and the reservation that accounts for their allocation.
/// Strong handles retain both; weak cache pins retain only the allocation key.
pub struct PixelBuffer {
    pixels: Vec<u8>,
    reservation: GraphicsReservation,
    kitty_created: Option<u64>,
}

impl std::ops::Deref for PixelBuffer {
    type Target = Vec<u8>;

    fn deref(&self) -> &Self::Target {
        &self.pixels
    }
}

/// Why an image could not be made.
#[derive(Debug, PartialEq, Eq)]
pub enum ImageRefusal {
    /// Its size or pixel count is not one an image may have.
    Invalid,
    /// Its account has no room for it now; here are its pixels back.
    NoRoom(Vec<u8>),
}

/// An RGBA8 image ready to upload as a GPU texture.
#[derive(Clone)]
pub struct ImageData {
    pub width: u32,
    pub height: u32,
    /// `width * height * 4` bytes, RGBA8, top-left origin.
    pub rgba: Arc<PixelBuffer>,
}

/// Dimension and allocation limits passed to image codecs. JPEG working
/// memory is reserved separately because its adapter does not enforce max_alloc.
fn decode_limits(decode_cap: usize) -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIM);
    limits.max_image_height = Some(MAX_IMAGE_DIM);
    limits.max_alloc = Some(decode_cap as u64);
    limits
}

impl ImageData {
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Option<ImageData> {
        Self::new_with_budget(width, height, rgba, &GraphicsBudget::default())
    }

    pub fn new_with_budget(
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        budget: &GraphicsBudget,
    ) -> Option<ImageData> {
        Self::try_with_budget(width, height, rgba, budget).ok()
    }

    /// [`ImageData::new_with_budget`] that says why it refused, handing the
    /// pixels back when only the account's room was missing, so a caller can
    /// release other images and try again without copying them.
    pub fn try_with_budget(
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        budget: &GraphicsBudget,
    ) -> Result<ImageData, ImageRefusal> {
        // Checked arithmetic. The previous unchecked
        // `width as usize * height as usize * 4` would panic on debug
        // and silently wrap on release for adversarial header values
        // (e.g. a kitty `f=32,s=4294967295,v=4294967295` payload). The
        // overflow is reachable on 64-bit: `u32::MAX² × 4` ≈ 7.4×10¹⁹
        // bytes, well above `u64::MAX`. With `checked_mul` the
        // oversize case becomes a clean `None` return, identical UX
        // to the existing `rgba.len()` mismatch path. The 8192-px
        // `from_encoded` cap funnels the encoded path safely;
        // this guard covers the *raw* `ImageData::new` surface for any
        // future caller.
        if width == 0 || height == 0 {
            return Err(ImageRefusal::Invalid);
        }
        // Cap per-axis dimensions at the same `MAX_IMAGE_DIM`
        // the `from_encoded` decoder already enforces — but here, at the single
        // chokepoint every constructor funnels through (`new`/`crop`/`solid`/
        // `from_encoded`). The kitty `f=32`/`f=24` raw-pixel branches parse
        // width/height straight from the untrusted `s=`/`v=` control words; a
        // payload like `f=32,s=10000,v=1` (40 KB of pixels — trivially under the
        // payload caps) used to yield a 10000×1 `ImageData` that reached
        // `wgpu::Device::create_texture` with width > the 8192 `max_texture_
        // dimension_2d` limit, a validation error wgpu's default handler turns
        // into a panic = (panic=abort) a whole-process abort killing every tab.
        // Rejecting oversized dims here closes that remote DoS for every caller.
        if width > MAX_IMAGE_DIM || height > MAX_IMAGE_DIM {
            return Err(ImageRefusal::Invalid);
        }
        let expected = rgba_bytes(width, height).ok_or(ImageRefusal::Invalid)?;
        if expected > budget.limits().image_bytes || rgba.len() != expected {
            return Err(ImageRefusal::Invalid);
        }
        let Some(reservation) = budget.reserve_image_cpu(expected) else {
            return Err(ImageRefusal::NoRoom(rgba));
        };
        Self::from_reserved(width, height, rgba, reservation).ok_or(ImageRefusal::Invalid)
    }

    pub(crate) fn from_reserved(
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        reservation: GraphicsReservation,
    ) -> Option<ImageData> {
        if width == 0 || height == 0 || width > MAX_IMAGE_DIM || height > MAX_IMAGE_DIM {
            return None;
        }
        let expected = rgba_bytes(width, height)?;
        if expected > reservation.budget().limits().image_bytes
            || rgba.len() != expected
            || reservation.bytes() != expected
        {
            return None;
        }
        Some(ImageData {
            width,
            height,
            rgba: Arc::new(PixelBuffer {
                pixels: rgba,
                reservation,
                kitty_created: None,
            }),
        })
    }

    /// Replace uniquely owned pixels using their reservation and a fresh
    /// allocation key. On refusal, return the original image and new pixels.
    pub fn try_replace_with_budget(
        mut self,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        budget: &GraphicsBudget,
    ) -> Result<(ImageData, Vec<u8>), (ImageData, Vec<u8>)> {
        if width == 0
            || height == 0
            || width > MAX_IMAGE_DIM
            || height > MAX_IMAGE_DIM
            || rgba_bytes(width, height) != Some(rgba.len())
            || rgba.len() > budget.limits().image_bytes
        {
            return Err((self, rgba));
        }
        let mut buffer = match Arc::try_unwrap(self.rgba) {
            Ok(buffer) => buffer,
            Err(old) => {
                self.rgba = old;
                return Err((self, rgba));
            }
        };
        if !buffer.reservation.try_move_to_scope(budget)
            || !buffer.reservation.try_grow_to(rgba.len())
        {
            self.rgba = Arc::new(buffer);
            return Err((self, rgba));
        }
        let pixels = std::mem::replace(&mut buffer.pixels, rgba);
        self.width = width;
        self.height = height;
        self.rgba = Arc::new(buffer);
        Ok((self, pixels))
    }

    /// The pixels back, when this is their only owner: what a caller that
    /// fills a buffer per frame reuses for the next one, its account's
    /// reservation released. Shared pixels stay with their other owners.
    pub fn into_pixels(self) -> Result<Vec<u8>, ImageData> {
        let Self {
            width,
            height,
            rgba,
        } = self;
        match Arc::try_unwrap(rgba) {
            Ok(buffer) => Ok(buffer.pixels),
            Err(rgba) => Err(Self {
                width,
                height,
                rgba,
            }),
        }
    }

    pub fn byte_len(&self) -> usize {
        self.rgba.len()
    }

    pub fn allocation_key(&self) -> usize {
        Arc::as_ptr(&self.rgba) as usize
    }

    /// Creation order of a Kitty upload, retained across edits of its pixels.
    pub fn kitty_creation_order(&self) -> Option<u64> {
        self.rgba.kitty_created
    }

    pub(crate) fn stamp_kitty_creation(&mut self, order: u64) -> bool {
        let Some(pixels) = Arc::get_mut(&mut self.rgba) else {
            return false;
        };
        pixels.kitty_created = Some(order);
        true
    }

    pub(crate) fn try_move_to_scope(&mut self, budget: &GraphicsBudget) -> bool {
        Arc::get_mut(&mut self.rgba)
            .is_some_and(|pixels| pixels.reservation.try_move_to_scope(budget))
    }

    /// Decode an encoded terminal-embedded image (PNG / JPEG / GIF — the
    /// only formats kettle-vt enables on the `image` crate per Cargo.toml's
    /// narrowed feature list). Bounded against decompression bombs:
    /// rejects images wider/taller than 8192 px or whose decoded RGBA
    /// buffer would exceed 64 MiB.
    pub fn from_encoded(bytes: &[u8]) -> Option<ImageData> {
        Self::from_encoded_with_budget(bytes, &GraphicsBudget::default())
    }

    pub(crate) fn from_encoded_with_budget(
        bytes: &[u8],
        budget: &GraphicsBudget,
    ) -> Option<ImageData> {
        Self::decode_encoded_with_budget(bytes, budget).ok()
    }

    pub(crate) fn decode_encoded_with_budget(
        bytes: &[u8],
        budget: &GraphicsBudget,
    ) -> Result<ImageData, DecodeError> {
        use image::ImageDecoder;

        let decode_cap = budget.limits().image_bytes.min(MAX_IMAGE_BYTES as usize);
        let scratch = if bytes.starts_with(&[0xff, 0xd8]) {
            if bytes.len() > budget.limits().transmission_bytes {
                return Err(DecodeError::InvalidImage);
            }
            jpeg::scratch_bytes(bytes, decode_cap).ok_or(DecodeError::InvalidImage)?
        } else {
            decode_cap
        };
        let _scratch = budget
            .reserve_transient_cpu_checked(scratch)
            .map_err(DecodeError::from_reserve)?;
        let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|_| DecodeError::InvalidImage)?;
        if !matches!(
            reader.format(),
            Some(image::ImageFormat::Png | image::ImageFormat::Jpeg | image::ImageFormat::Gif)
        ) {
            return Err(DecodeError::InvalidImage);
        }
        reader.limits(decode_limits(decode_cap));
        let mut decoder = reader
            .into_decoder()
            .map_err(|_| DecodeError::InvalidImage)?;
        // Match ImageReader::decode's working-buffer accounting while retaining
        // this decoder so headers are parsed only once.
        let mut limits = decode_limits(decode_cap);
        limits
            .reserve(decoder.total_bytes())
            .map_err(|_| DecodeError::InvalidImage)?;
        decoder
            .set_limits(limits)
            .map_err(|_| DecodeError::InvalidImage)?;
        let (width, height) = decoder.dimensions();
        let expected = rgba_bytes(width, height).ok_or(DecodeError::InvalidImage)?;
        if expected > decode_cap {
            return Err(DecodeError::InvalidImage);
        }
        let output = budget
            .reserve_image_cpu_checked(expected)
            .map_err(DecodeError::from_reserve)?;
        let img = image::DynamicImage::from_decoder(decoder)
            .map_err(|_| DecodeError::InvalidImage)?
            .into_rgba8();
        ImageData::from_reserved(img.width(), img.height(), img.into_raw(), output)
            .ok_or(DecodeError::InvalidImage)
    }

    /// A copied sub-rectangle. The rect is clamped to the image bounds; an
    /// empty intersection yields `None`. Used to slice the tile of a kitty
    /// virtual image that a single Unicode-placeholder cell displays.
    pub fn crop(&self, x: u32, y: u32, w: u32, h: u32) -> Option<ImageData> {
        self.crop_accounted(x, y, w, h, self.rgba.reservation.budget(), false)
    }

    /// A composition-only patch: counts against process CPU memory while
    /// alive, without consuming retained image space. Never store this patch.
    pub(crate) fn crop_transient(&self, x: u32, y: u32, w: u32, h: u32) -> Option<ImageData> {
        self.crop_accounted(x, y, w, h, self.rgba.reservation.budget(), true)
    }

    pub(crate) fn copy_with_budget(&self, budget: &GraphicsBudget) -> Option<ImageData> {
        self.crop_accounted(0, 0, self.width, self.height, budget, false)
    }

    fn crop_accounted(
        &self,
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        budget: &GraphicsBudget,
        transient: bool,
    ) -> Option<ImageData> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let w = w.min(self.width - x);
        let h = h.min(self.height - y);
        if w == 0 || h == 0 {
            return None;
        }
        let bytes = rgba_bytes(w, h)?;
        let reservation = if transient {
            budget.reserve_transient_cpu(bytes)?
        } else {
            budget.reserve_image_cpu(bytes)?
        };
        let mut out = Vec::new();
        out.try_reserve_exact(bytes).ok()?;
        for row in 0..h {
            let src = ((u64::from(y + row) * u64::from(self.width) + u64::from(x)) * 4) as usize;
            let row_bytes = usize::try_from(u64::from(w) * 4).ok()?;
            out.extend_from_slice(&self.rgba[src..src + row_bytes]);
        }
        ImageData::from_reserved(w, h, out, reservation)
    }

    /// A `w × h` canvas filled with one RGBA color (kitty animation `Y=`
    /// background). Returns `None` for zero dimensions.
    pub fn solid(w: u32, h: u32, color: [u8; 4]) -> Option<ImageData> {
        Self::solid_with_budget(w, h, color, &GraphicsBudget::default())
    }

    pub(crate) fn solid_with_budget(
        w: u32,
        h: u32,
        color: [u8; 4],
        budget: &GraphicsBudget,
    ) -> Option<ImageData> {
        if w == 0 || h == 0 || w > MAX_IMAGE_DIM || h > MAX_IMAGE_DIM {
            return None;
        }
        let bytes = rgba_bytes(w, h)?;
        let reservation = budget.reserve_image_cpu(bytes)?;
        let mut rgba = Vec::new();
        rgba.try_reserve_exact(bytes).ok()?;
        while rgba.len() < bytes {
            rgba.extend_from_slice(&color);
        }
        ImageData::from_reserved(w, h, rgba, reservation)
    }

    /// Compose `src` onto this image at `(x, y)`, clipped to bounds. With
    /// `replace`, pixels are overwritten; otherwise `src` is alpha-blended
    /// over the destination (straight-alpha "source-over"). This is the
    /// kitty animation frame-composition primitive (`graphics-protocol.rst`
    /// frame canvas + `a=c`).
    pub fn compose(&mut self, src: &ImageData, x: u32, y: u32, replace: bool) -> bool {
        if x >= self.width || y >= self.height {
            return true;
        }
        let cw = src.width.min(self.width - x);
        let ch = src.height.min(self.height - y);
        if Arc::get_mut(&mut self.rgba).is_none() {
            // A weak GPU cache pin requires a fresh key, not a pixel copy.
            // try_unwrap also handles an upgrade racing with this transfer:
            // its Err retains the original allocation for fallible COW.
            let previous = std::mem::replace(&mut self.rgba, src.rgba.clone());
            let pixels = match Arc::try_unwrap(previous) {
                Ok(pixels) => pixels,
                Err(previous) => {
                    let Some(reservation) = previous
                        .reservation
                        .budget()
                        .reserve_image_cpu(previous.len())
                    else {
                        self.rgba = previous;
                        return false;
                    };
                    let mut copy = Vec::new();
                    if copy.try_reserve_exact(previous.len()).is_err() {
                        self.rgba = previous;
                        return false;
                    }
                    copy.extend_from_slice(&previous);
                    PixelBuffer {
                        pixels: copy,
                        reservation,
                        kitty_created: previous.kitty_created,
                    }
                }
            };
            self.rgba = Arc::new(pixels);
        }
        let Some(buffer) = Arc::get_mut(&mut self.rgba) else {
            return false;
        };
        let dst = &mut buffer.pixels;
        for row in 0..ch {
            for col in 0..cw {
                // Compute byte offsets in u64 so the multiply can't
                // wrap u32 for very large frames. `cw`/`ch` already clamp the
                // result in-bounds (x+col < width, y+row < height), so the
                // cast back to usize is always valid.
                let s = ((row as u64 * src.width as u64 + col as u64) * 4) as usize;
                let d = (((y as u64 + row as u64) * self.width as u64 + x as u64 + col as u64) * 4)
                    as usize;
                if replace {
                    dst[d..d + 4].copy_from_slice(&src.rgba[s..s + 4]);
                    continue;
                }
                let sa = src.rgba[s + 3] as u32;
                if sa == 0 {
                    continue;
                }
                if sa == 255 {
                    dst[d..d + 4].copy_from_slice(&src.rgba[s..s + 4]);
                    continue;
                }
                // Straight-alpha (non-premultiplied) source-over:
                //   out_a = sa + da*(1-sa)
                //   out_c = (sc*sa + dc*da*(1-sa)) / out_a
                // The destination's own alpha weights its contribution, and
                // the result is divided back out of premultiplied space —
                // without that division, colour over a transparent
                // destination comes out darkened toward black instead of
                // keeping its hue at reduced alpha, which is exactly the
                // case a kitty animation frame canvas starts from.
                let da = dst[d + 3] as u32;
                // 255 × out_a, i.e. the premultiplied weights' sum. `sa > 0`
                // here (the fully transparent source returned above), so this
                // is never zero and the divide is always defined.
                let out_a = sa * 255 + da * (255 - sa);
                let blend = |sc: u8, dc: u8| -> u8 {
                    let num = sc as u32 * sa * 255 + dc as u32 * da * (255 - sa);
                    ((num + out_a / 2) / out_a) as u8
                };
                for k in 0..3 {
                    dst[d + k] = blend(src.rgba[s + k], dst[d + k]);
                }
                // The colour above divides by the exact `out_a`, but the stored
                // alpha is that value rounded to 8 bits, so the pixel can read
                // up to ~0.2% bright against its own alpha. Dividing by the
                // rounded alpha instead gives a colour error of the same order.
                // Both stay inside one 8-bit step, and the exact divisor keeps
                // an opaque destination bit-identical to the naive
                // `(sc*sa + dc*(255-sa) + 127) / 255` blend.
                dst[d + 3] = ((out_a + 127) / 255) as u8;
            }
        }
        true
    }
}

pub(crate) fn rgba_bytes(width: u32, height: u32) -> Option<usize> {
    let bytes = u64::from(width)
        .checked_mul(u64::from(height))?
        .checked_mul(4)?;
    usize::try_from(bytes).ok()
}

impl std::fmt::Debug for ImageData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ImageData({}x{})", self.width, self.height)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sole owner takes the pixels back and the account gets their
    /// room back; a second owner keeps them, and a weak cache pin does not
    /// count as one.
    #[test]
    fn the_sole_owner_takes_its_pixels_back() {
        let budget = GraphicsBudget::isolated(crate::GraphicsLimits::default()).unwrap();
        let image = ImageData::new_with_budget(2, 1, vec![7; 8], &budget).unwrap();
        assert_eq!(budget.retained_cpu_bytes(), 8);
        let shared = image.clone();
        let image = image.into_pixels().unwrap_err();
        drop(shared);
        let pin = Arc::downgrade(&image.rgba);
        assert_eq!(image.into_pixels().unwrap(), vec![7; 8]);
        assert_eq!(budget.retained_cpu_bytes(), 0);
        assert!(pin.upgrade().is_none());
    }

    #[test]
    fn staged_pixels_move_scopes_without_copying_or_double_charging() {
        let budget = GraphicsBudget::isolated(crate::GraphicsLimits {
            image_bytes: 4,
            retained_bytes: 4,
            ..crate::GraphicsLimits::default()
        })
        .unwrap();
        let previous = ImageData::new_with_budget(1, 1, vec![1; 4], &budget).unwrap();
        let temporary = budget.query_scope();
        let mut staged = ImageData::new_with_budget(1, 1, vec![2; 4], &temporary).unwrap();
        let data = staged.rgba.as_ptr();
        let key = staged.allocation_key();
        assert_eq!(budget.usage(), (8, 4, 0, 0));
        assert!(!staged.try_move_to_scope(&budget));
        assert_eq!(temporary.usage(), (8, 4, 0, 0));
        drop(previous);
        assert!(staged.try_move_to_scope(&budget));
        assert_eq!(staged.rgba.as_ptr(), data);
        assert_eq!(staged.allocation_key(), key);
        assert_eq!(budget.usage(), (4, 4, 0, 0));
        assert_eq!(temporary.usage(), (4, 0, 0, 0));
        drop(staged);
        assert_eq!(budget.usage(), (0, 0, 0, 0));
    }

    #[test]
    fn staged_scope_transfer_refuses_shared_or_unrelated_allocations() {
        let budget = GraphicsBudget::isolated(crate::GraphicsLimits::default()).unwrap();
        let other = GraphicsBudget::isolated(crate::GraphicsLimits::default()).unwrap();
        let temporary = budget.query_scope();
        let mut staged = ImageData::new_with_budget(1, 1, vec![2; 4], &temporary).unwrap();
        assert!(!staged.try_move_to_scope(&other));
        let held = staged.clone();
        assert!(!staged.try_move_to_scope(&budget));
        assert_eq!(budget.usage(), (4, 0, 0, 0));
        assert_eq!(other.usage(), (0, 0, 0, 0));
        drop(held);
        assert!(staged.try_move_to_scope(&budget));
        assert_eq!(budget.usage(), (4, 4, 0, 0));
    }

    #[test]
    fn rgba_owner_keeps_the_allocation_accounted_after_image_drop() {
        let budget = GraphicsBudget::isolated(crate::GraphicsLimits {
            image_bytes: 4,
            retained_bytes: 4,
            ..crate::GraphicsLimits::default()
        })
        .unwrap();
        let image = ImageData::new_with_budget(1, 1, vec![1, 2, 3, 255], &budget).unwrap();
        let pixels = image.rgba.clone();
        let weak = Arc::downgrade(&pixels);
        drop(image);
        assert_eq!(pixels.as_slice(), &[1, 2, 3, 255]);
        assert_eq!(budget.usage(), (4, 4, 0, 0));
        assert!(ImageData::new_with_budget(1, 1, vec![5; 4], &budget).is_none());
        drop(pixels);
        assert!(weak.upgrade().is_none());
        assert_eq!(budget.usage(), (0, 0, 0, 0));
        let next = ImageData::new_with_budget(1, 1, vec![5; 4], &budget).unwrap();
        drop(next);
        assert_eq!(budget.usage(), (0, 0, 0, 0));
    }

    #[test]
    fn compose_detaches_weak_cache_identity_without_copying_pixels() {
        let budget = GraphicsBudget::isolated(crate::GraphicsLimits {
            image_bytes: 16,
            retained_bytes: 16,
            ..crate::GraphicsLimits::default()
        })
        .unwrap();
        let mut canvas = ImageData::new_with_budget(2, 2, vec![0; 16], &budget).unwrap();
        assert!(canvas.stamp_kitty_creation(7));
        let previous_key = canvas.allocation_key();
        let data_ptr = canvas.rgba.as_ptr();
        let cached = Arc::downgrade(&canvas.rgba);
        let patch = ImageData::new(1, 1, vec![1, 2, 3, 255]).unwrap();
        assert_eq!(Arc::strong_count(&canvas.rgba), 1);
        assert!(canvas.compose(&patch, 1, 1, true));
        assert_eq!(canvas.kitty_creation_order(), Some(7));
        assert_eq!(canvas.rgba.as_ptr(), data_ptr);
        assert_ne!(canvas.allocation_key(), previous_key);
        assert!(cached.upgrade().is_none());
        assert_eq!(&canvas.rgba[12..], &[1, 2, 3, 255]);
        assert_eq!(&canvas.rgba[..12], &[0; 12]);
        assert_eq!(budget.usage(), (16, 16, 0, 0));
        drop(canvas);
        assert_eq!(budget.usage(), (0, 0, 0, 0));
    }

    #[test]
    fn composed_copy_preserves_a_pixel_snapshot_and_its_account() {
        let budget = GraphicsBudget::isolated(crate::GraphicsLimits {
            image_bytes: 16,
            retained_bytes: 32,
            ..crate::GraphicsLimits::default()
        })
        .unwrap();
        let mut canvas = ImageData::new_with_budget(2, 2, vec![0; 16], &budget).unwrap();
        assert!(canvas.stamp_kitty_creation(7));
        let cached = Arc::downgrade(&canvas.rgba);
        let snapshot = cached.upgrade().unwrap();
        let patch = ImageData::new(1, 1, vec![1, 2, 3, 255]).unwrap();
        assert!(canvas.compose(&patch, 0, 0, true));
        assert_eq!(canvas.kitty_creation_order(), Some(7));
        assert_eq!(&canvas.rgba[..4], &[1, 2, 3, 255]);
        assert_eq!(snapshot.as_slice(), &[0; 16]);
        assert_eq!(budget.usage(), (32, 32, 0, 0));
        {
            let latest_snapshot = canvas.rgba.clone();
            let latest_key = canvas.allocation_key();
            let latest_pixels = canvas.rgba.to_vec();
            assert!(!canvas.compose(&patch, 1, 1, true));
            assert_eq!(canvas.allocation_key(), latest_key);
            assert_eq!(canvas.rgba.as_slice(), latest_pixels);
            assert_eq!(latest_snapshot.as_slice(), latest_pixels);
            assert_eq!(budget.usage(), (32, 32, 0, 0));
        }
        drop(canvas);
        assert_eq!(budget.usage(), (16, 16, 0, 0));
        drop(snapshot);
        assert_eq!(budget.usage(), (0, 0, 0, 0));
        assert!(cached.upgrade().is_none());
    }

    #[test]
    fn crop_slices_and_clamps() {
        // 3×2 RGBA image, each pixel's R = x, G = y.
        let mut px = Vec::new();
        for y in 0..2u8 {
            for x in 0..3u8 {
                px.extend_from_slice(&[x, y, 0, 255]);
            }
        }
        let img = ImageData::new(3, 2, px).unwrap();
        let c = img.crop(1, 0, 2, 2).unwrap();
        assert_eq!((c.width, c.height), (2, 2));
        // Top-left of the crop is source pixel (1,0).
        assert_eq!(&c.rgba[0..4], &[1, 0, 0, 255]);
        // Width is clamped to the image edge.
        let edge = img.crop(2, 1, 9, 9).unwrap();
        assert_eq!((edge.width, edge.height), (1, 1));
        assert_eq!(&edge.rgba[0..4], &[2, 1, 0, 255]);
        // Fully out of bounds → None.
        assert!(img.crop(3, 0, 1, 1).is_none());
    }

    #[test]
    fn solid_fills_one_color() {
        let s = ImageData::solid(2, 3, [10, 20, 30, 255]).unwrap();
        assert_eq!((s.width, s.height), (2, 3));
        assert!(
            s.rgba
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| *p == [10, 20, 30, 255])
        );
        assert!(ImageData::solid(0, 4, [0; 4]).is_none());
    }

    #[test]
    fn solid_delegates_to_the_budgeted_constructor() {
        let body = include_str!("image.rs")
            .split("pub fn solid(")
            .nth(1)
            .and_then(|rest| rest.split("pub(crate) fn solid_with_budget(").next())
            .expect("solid body");
        assert!(body.contains("Self::solid_with_budget"));
    }

    /// `ImageData::new` must not panic or wrap on adversarial
    /// `width × height × 4` arithmetic. `u32::MAX × u32::MAX × 4` overflows
    /// `u64::MAX` ≈ 1.8 × 10¹⁹, and the call must still return `None` in debug
    /// and release. The `MAX_IMAGE_DIM` cap rejects these dims before
    /// `rgba_bytes` runs its checked math.
    #[test]
    fn new_rejects_overflowing_dimensions_without_panic() {
        // u32::MAX × u32::MAX × 4 = 7.4 × 10¹⁹ — overflows u64.
        // Empty rgba can never equal the (unrepresentable) expected
        // size, so the only correct answer is None.
        assert!(ImageData::new(u32::MAX, u32::MAX, vec![]).is_none());
        // The intermediate product u32::MAX × u32::MAX = 1.8 × 10¹⁹
        // already saturates u64; the `* 4` step is what tips it over.
        // Cover the boundary just below as well.
        assert!(ImageData::new(u32::MAX, 1, vec![]).is_none());
        // Sanity: a sane construction still works.
        assert!(ImageData::new(2, 2, vec![0; 16]).is_some());
    }

    /// Drift guard: `ImageData::new` must reject per-axis
    /// dimensions above `MAX_IMAGE_DIM` so the kitty `f=32`/`f=24` raw-pixel
    /// decoders (which parse width/height straight from the untrusted `s=`/`v=`
    /// control words) can never produce an image that overflows the GPU's
    /// 8192-px `max_texture_dimension_2d` and aborts the renderer. The byte
    /// buffer is sized to the claimed dims so we test the dim cap specifically,
    /// not the size-mismatch path.
    #[test]
    fn new_rejects_dims_above_max_image_dim() {
        // One row at the cap is fine.
        assert!(ImageData::new(MAX_IMAGE_DIM, 1, vec![0; MAX_IMAGE_DIM as usize * 4]).is_some());
        // One past the cap (the `f=32,s=8193,v=1` shape) is rejected, even
        // though the byte buffer matches the claimed size exactly.
        let w = MAX_IMAGE_DIM + 1;
        assert!(ImageData::new(w, 1, vec![0; w as usize * 4]).is_none());
        assert!(ImageData::new(1, w, vec![0; w as usize * 4]).is_none());
        let budget = GraphicsBudget::default();
        let bytes = rgba_bytes(w, 1).unwrap();
        let reservation = budget.reserve_image_cpu(bytes).unwrap();
        assert!(ImageData::from_reserved(w, 1, vec![0; bytes], reservation).is_none());
        // `solid` guards its pre-fill allocation the same way.
        assert!(ImageData::solid(MAX_IMAGE_DIM + 1, 1, [0; 4]).is_none());
    }

    #[test]
    fn image_byte_budget_accepts_limit_and_rejects_one_past_without_large_allocations() {
        assert_eq!(rgba_bytes(8192, 2048), Some(MAX_IMAGE_BYTES as usize));
        assert_eq!(
            rgba_bytes(8192, 2049),
            Some(MAX_IMAGE_BYTES as usize + 8192 * 4)
        );

        let limits = crate::GraphicsLimits {
            image_bytes: 16,
            retained_bytes: 32,
            ..crate::GraphicsLimits::default()
        };
        let budget = GraphicsBudget::isolated(limits).unwrap();
        assert!(ImageData::new_with_budget(2, 2, vec![0; 16], &budget).is_some());
        assert!(ImageData::new_with_budget(5, 1, vec![0; 20], &budget).is_none());
    }

    #[test]
    fn compose_refuses_unbudgeted_copy_on_write_without_mutating() {
        let limits = crate::GraphicsLimits {
            image_bytes: 16,
            retained_bytes: 16,
            ..crate::GraphicsLimits::default()
        };
        let budget = GraphicsBudget::isolated(limits).unwrap();
        let mut dst = ImageData::new_with_budget(2, 2, vec![0; 16], &budget).unwrap();
        let pinned = dst.clone();
        let src = ImageData::new(1, 1, vec![255, 0, 0, 255]).unwrap();
        assert!(!dst.compose(&src, 0, 0, true));
        assert_eq!(dst.rgba.as_slice(), &[0; 16]);
        assert_eq!(pinned.rgba.as_slice(), &[0; 16]);
    }

    /// The decoder refuses to allocate past the dimension and byte caps while
    /// decoding. A post-decode check would still reject an oversized image, so
    /// only these guards prove the decode-time defense is installed.
    #[test]
    fn untrusted_images_decode_under_dimension_and_allocation_limits() {
        let limits = super::decode_limits(1234);
        assert_eq!(limits.max_image_width, Some(MAX_IMAGE_DIM));
        assert_eq!(limits.max_image_height, Some(MAX_IMAGE_DIM));
        assert_eq!(limits.max_alloc, Some(1234));
        let source = include_str!("image.rs");
        let from_encoded = source
            .split_once("fn decode_encoded_with_budget(")
            .expect("decode_encoded_with_budget")
            .1
            .split_once("\n    }\n")
            .expect("end of decode_encoded_with_budget")
            .0;
        assert!(from_encoded.contains("reader.limits(decode_limits(decode_cap));"));
    }

    /// An oversized PNG is rejected and a small one round-trips.
    #[test]
    fn from_encoded_rejects_oversized_images() {
        use image::ImageEncoder;
        let encode_solid = |w: u32, h: u32| -> Vec<u8> {
            let pixels = vec![0u8; (w as usize) * (h as usize) * 4];
            let mut buf = Vec::new();
            let enc = image::codecs::png::PngEncoder::new(&mut buf);
            enc.write_image(&pixels, w, h, image::ExtendedColorType::Rgba8)
                .expect("encode test PNG");
            buf
        };

        // Positive: 4×4 PNG round-trips through from_encoded.
        let ok = encode_solid(4, 4);
        let decoded = ImageData::from_encoded(&ok).expect("small PNG should decode");
        assert_eq!((decoded.width, decoded.height), (4, 4));

        // Negative: width exceeds MAX_IMAGE_DIM (8192). The image-crate
        // encoder accepts arbitrary widths; our decoder must reject.
        // Use 8193 × 1 — minimal pixel-count over the dim cap, so the
        // test cost stays low (8193 × 4 = ~32 KB encoded buffer).
        let oversized = encode_solid(MAX_IMAGE_DIM + 1, 1);
        assert!(
            ImageData::from_encoded(&oversized).is_none(),
            "from_encoded must reject width {} (cap {MAX_IMAGE_DIM})",
            MAX_IMAGE_DIM + 1
        );
    }

    #[test]
    fn encoded_format_allowlist_rejects_webp() {
        let webp = b"RIFF\x1c\0\0\0WEBPVP8L\x0f\0\0\0\x2f\x0f\xc0\x02\x00\x07\x10\xfd\x8f\xfe\x07\x22\xa2\xff\x01\0";
        assert_eq!(image::guess_format(webp).unwrap(), image::ImageFormat::WebP);
        if image::ImageFormat::WebP.reading_enabled() {
            assert!(image::load_from_memory(webp).is_ok(), "valid WebP fixture");
        }
        assert!(
            ImageData::from_encoded(webp).is_none(),
            "terminal images must reject WebP even when its codec is enabled"
        );
    }

    #[test]
    fn jpeg_decode_reserves_progressive_peak() {
        let budget = GraphicsBudget::isolated(crate::GraphicsLimits {
            image_bytes: 1024 * 1024,
            retained_bytes: 1024 * 1024,
            process_cpu_bytes: 5 * 1024 * 1024 / 2,
            transient_cpu_bytes: 5 * 1024 * 1024 / 2,
            ..crate::GraphicsLimits::default()
        })
        .unwrap();
        // cjpeg -sample 1x1, with/without -progressive, from a solid 512x512 PPM.
        let progressive = include_bytes!("../tests/fixtures/progressive-444.jpg");
        assert!(
            ImageData::from_encoded_with_budget(progressive, &budget).is_none(),
            "progressive coefficients and native pixels exceed the budget"
        );
        assert_eq!(budget.usage(), (0, 0, 0, 0));
        let baseline = include_bytes!("../tests/fixtures/baseline-444.jpg");
        let image =
            ImageData::from_encoded_with_budget(baseline, &budget).expect("baseline peak fits");
        assert_eq!((image.width, image.height), (512, 512));
        assert_eq!(budget.usage(), (1024 * 1024, 1024 * 1024, 0, 0));
        drop(image);
        assert_eq!(budget.usage(), (0, 0, 0, 0));
        assert!(
            ImageData::from_encoded(progressive).is_some(),
            "valid progressive fixture"
        );
    }

    #[test]
    fn encoded_images_reserve_their_actual_rgba_size() {
        use image::ImageEncoder;

        let limits = crate::GraphicsLimits {
            image_bytes: 64 * 1024,
            retained_bytes: 64 * 1024,
            process_cpu_bytes: 128 * 1024,
            transient_cpu_bytes: 128 * 1024,
            ..crate::GraphicsLimits::default()
        };
        let budget = GraphicsBudget::isolated(limits).unwrap();
        let occupied = ImageData::solid_with_budget(64, 255, [1, 2, 3, 255], &budget)
            .expect("existing pixels fit");
        let used = occupied.byte_len();
        let encode = |width: u32| {
            let pixels = vec![17; width as usize * 4];
            let mut bytes = Vec::new();
            image::codecs::png::PngEncoder::new(&mut bytes)
                .write_image(&pixels, width, 1, image::ExtendedColorType::Rgba8)
                .unwrap();
            bytes
        };

        let decoded = ImageData::from_encoded_with_budget(&encode(1), &budget)
            .expect("four output bytes fit without reserving the per-image ceiling");
        assert_eq!(decoded.rgba.as_slice(), &[17; 4]);
        assert_eq!(budget.usage(), (used + 4, used + 4, 0, 0));
        let pinned = decoded.clone();
        drop(decoded);
        assert_eq!(budget.usage(), (used + 4, used + 4, 0, 0));

        assert!(ImageData::from_encoded_with_budget(&encode(64), &budget).is_none());
        assert_eq!(budget.usage(), (used + 4, used + 4, 0, 0));
        drop(pinned);
        assert_eq!(budget.usage(), (used, used, 0, 0));
        let exact = ImageData::from_encoded_with_budget(&encode(64), &budget)
            .expect("all remaining 256 output bytes fit");
        assert_eq!(budget.usage(), (64 * 1024, 64 * 1024, 0, 0));
        drop(exact);
        drop(occupied);
        assert_eq!(budget.usage(), (0, 0, 0, 0));
    }

    #[test]
    fn encoded_image_formats_preserve_pixels_and_charge_rgba_output() {
        let rgba = image::DynamicImage::ImageRgba8(
            image::RgbaImage::from_raw(2, 1, vec![17, 31, 47, 127, 61, 79, 97, 255]).unwrap(),
        );
        let fixtures = [
            (rgba.clone(), image::ImageFormat::Png),
            (rgba.clone(), image::ImageFormat::Jpeg),
            (rgba, image::ImageFormat::Gif),
            (
                image::DynamicImage::ImageRgba16(
                    image::ImageBuffer::from_raw(
                        2,
                        1,
                        vec![1000, 10000, 40000, 32000, 4000, 20000, 50000, 65535],
                    )
                    .unwrap(),
                ),
                image::ImageFormat::Png,
            ),
            (
                image::DynamicImage::ImageLuma16(
                    image::ImageBuffer::from_raw(2, 1, vec![1000, 50000]).unwrap(),
                ),
                image::ImageFormat::Png,
            ),
        ];
        for (source, format) in fixtures {
            let mut encoded = std::io::Cursor::new(Vec::new());
            source.write_to(&mut encoded, format).unwrap();
            let bytes = encoded.into_inner();
            let reference = image::ImageReader::new(std::io::Cursor::new(&bytes))
                .with_guessed_format()
                .unwrap()
                .decode()
                .unwrap()
                .to_rgba8();
            let budget = GraphicsBudget::isolated(crate::GraphicsLimits::default()).unwrap();
            let decoded = ImageData::from_encoded_with_budget(&bytes, &budget).unwrap();
            assert_eq!((decoded.width, decoded.height), reference.dimensions());
            assert_eq!(decoded.rgba.as_slice(), reference.as_raw(), "{format:?}");
            assert_eq!(budget.usage(), (8, 8, 0, 0));
            drop(decoded);
            assert_eq!(budget.usage(), (0, 0, 0, 0));
        }
    }

    #[test]
    fn encoded_image_decode_failure_releases_output_and_scratch() {
        use image::ImageEncoder;

        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(&[17; 4], 1, 1, image::ExtendedColorType::Rgba8)
            .unwrap();
        let idat = bytes.windows(4).position(|chunk| chunk == b"IDAT").unwrap();
        let length = u32::from_be_bytes(bytes[idat - 4..idat].try_into().unwrap()) as usize;
        let incomplete_pixels = &bytes[..idat + 4 + length / 2];
        assert!(
            image::ImageReader::new(std::io::Cursor::new(incomplete_pixels))
                .with_guessed_format()
                .unwrap()
                .into_decoder()
                .is_ok(),
            "the header must succeed before the pixel decode fails"
        );
        let budget = GraphicsBudget::isolated(crate::GraphicsLimits::default()).unwrap();
        assert!(ImageData::from_encoded_with_budget(incomplete_pixels, &budget).is_none());
        assert_eq!(budget.usage(), (0, 0, 0, 0));
    }

    /// Straight-alpha source-over weights the destination by its OWN alpha
    /// and divides the result back out of premultiplied space:
    /// `out_a = sa + da*(1-sa)`, `out_c = (sc*sa + dc*da*(1-sa)) / out_a`.
    /// Dropping either term darkens colour toward black in proportion to
    /// the transparency it is drawn over — and a kitty animation frame
    /// canvas starts out fully transparent, so that is the common case, not
    /// the corner case. The opaque-destination test below cannot see this:
    /// with `da = 255` both terms collapse to the naive form.
    #[test]
    fn compose_over_transparent_destination_preserves_color() {
        // 50% red over transparent black stays red at 50% alpha.
        let mut canvas = ImageData::solid(1, 1, [0, 0, 0, 0]).unwrap();
        let half_red = ImageData::new(1, 1, vec![255, 0, 0, 128]).unwrap();
        assert!(canvas.compose(&half_red, 0, 0, false));
        assert_eq!(&canvas.rgba[0..4], &[255, 0, 0, 128]);

        // Over a half-transparent blue destination both hues survive,
        // weighted by the destination's alpha: out_a = 0.5 + 0.5*0.5 = 0.75,
        // out_r = 0.5/0.75, out_b = (0.5*0.5)/0.75.
        let mut canvas = ImageData::solid(1, 1, [0, 0, 255, 128]).unwrap();
        assert!(canvas.compose(&half_red, 0, 0, false));
        assert_eq!(&canvas.rgba[0..4], &[170, 0, 85, 192]);
    }

    /// The blend divides by `out_a = sa*255 + da*(255-sa)`, which is zero
    /// only when `sa` is. A fully transparent source contributes nothing, so
    /// `compose` skips it before the divide. This test pins that early-out so
    /// a future edit cannot quietly turn the composite into a division by zero.
    #[test]
    fn compose_skips_a_fully_transparent_source_pixel() {
        for da in [0u8, 128, 255] {
            let mut canvas = ImageData::solid(1, 1, [10, 20, 30, da]).unwrap();
            let clear = ImageData::new(1, 1, vec![255, 0, 0, 0]).unwrap();
            assert!(canvas.compose(&clear, 0, 0, false));
            assert_eq!(
                &canvas.rgba[0..4],
                &[10, 20, 30, da],
                "a zero-alpha source pixel must leave the destination alone"
            );
        }
    }

    #[test]
    fn compose_replace_blend_and_clip() {
        // 3×2 opaque black canvas.
        let mut canvas = ImageData::solid(3, 2, [0, 0, 0, 255]).unwrap();

        // Replace: opaque red 1×1 at (1,0) overwrites just that pixel.
        let red = ImageData::new(1, 1, vec![255, 0, 0, 255]).unwrap();
        canvas.compose(&red, 1, 0, true);
        assert_eq!(&canvas.rgba[4..8], &[255, 0, 0, 255]);
        assert_eq!(&canvas.rgba[0..4], &[0, 0, 0, 255], "neighbor untouched");

        // Blend: 50%-alpha white over black → mid grey (alpha-rounded).
        let half = ImageData::new(1, 1, vec![255, 255, 255, 128]).unwrap();
        canvas.compose(&half, 0, 0, false);
        let p = &canvas.rgba[0..4];
        assert!(
            (127..=129).contains(&p[0]) && p[0] == p[1] && p[1] == p[2],
            "blended grey, got {p:?}"
        );
        assert_eq!(p[3], 255, "over an opaque canvas stays opaque");

        // Fully transparent src is a no-op.
        let clear = ImageData::new(1, 1, vec![9, 9, 9, 0]).unwrap();
        let before = canvas.rgba.to_vec();
        canvas.compose(&clear, 2, 1, false);
        assert_eq!(canvas.rgba.to_vec(), before);

        // Oversized src is clipped to the canvas; off-canvas origin no-ops.
        let big = ImageData::solid(9, 9, [1, 2, 3, 255]).unwrap();
        canvas.compose(&big, 2, 1, true);
        // Pixel (2,1) in a 3-wide image = index 5 → byte offset 20.
        assert_eq!(&canvas.rgba[20..24], &[1, 2, 3, 255]);
        let snapshot = canvas.rgba.to_vec();
        canvas.compose(&big, 99, 0, true);
        assert_eq!(
            canvas.rgba.to_vec(),
            snapshot,
            "off-canvas origin is a no-op"
        );
    }
}

#[cfg(test)]
mod transient_crop_tests {
    use super::*;
    use crate::GraphicsLimits;

    fn budget(retained_bytes: usize) -> GraphicsBudget {
        GraphicsBudget::isolated(GraphicsLimits {
            image_bytes: 8,
            retained_bytes,
            animation_bytes: 8,
            process_cpu_bytes: 64,
            transient_cpu_bytes: 64,
            process_gpu_bytes: 64,
            ..GraphicsLimits::default()
        })
        .unwrap()
    }

    #[test]
    fn composition_patch_counts_process_memory_without_retained_scope() {
        let account = budget(8);
        let root =
            ImageData::new_with_budget(2, 1, vec![1, 2, 3, 255, 4, 5, 6, 255], &account).unwrap();
        let patch = root
            .crop_transient(1, 0, 1, 1)
            .expect("temporary patch fits process space");
        assert_eq!(patch.rgba.as_slice(), &[4, 5, 6, 255]);
        assert_eq!(account.usage(), (12, 8, 0, 0));
        assert!(root.crop(1, 0, 1, 1).is_none());
        let held = patch.clone();
        drop(patch);
        assert_eq!(account.usage(), (12, 8, 0, 0));
        drop(held);
        assert_eq!(account.usage(), (8, 8, 0, 0));
    }

    #[test]
    fn disjoint_self_composition_succeeds_at_unchanged_retained_size() {
        let account = budget(8);
        let mut root =
            ImageData::new_with_budget(2, 1, vec![255, 0, 0, 255, 0, 0, 255, 255], &account)
                .unwrap();
        let allocation = root.rgba.as_ptr();
        let patch = root.crop_transient(1, 0, 1, 1).unwrap();
        assert!(root.compose(&patch, 0, 0, true));
        assert_eq!(root.rgba.as_ptr(), allocation);
        assert_eq!(root.rgba.as_slice(), &[0, 0, 255, 255, 0, 0, 255, 255]);
        assert_eq!(account.usage(), (12, 8, 0, 0));
        drop(patch);
        assert_eq!(account.usage(), (8, 8, 0, 0));
    }

    #[test]
    fn ordinary_crops_keep_their_retained_charge_and_clipping_contract() {
        let account = budget(16);
        let root =
            ImageData::new_with_budget(2, 1, vec![1, 2, 3, 255, 4, 5, 6, 255], &account).unwrap();
        let patch = root.crop(1, 0, 99, 99).unwrap();
        assert_eq!((patch.width, patch.height), (1, 1));
        assert_eq!(account.usage(), (12, 12, 0, 0));
        drop(patch);
        assert_eq!(account.usage(), (8, 8, 0, 0));
    }
}
