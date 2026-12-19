//! What a raster container declares, read from the bytes before any decoder
//! sees them.
//!
//! Two decoders refuse an oversized header with a decoding error of their own
//! rather than a size limit (BMP past 65535 pixels, a WebP canvas whose pixel
//! count overflows), and the WebP decoder allocates a lossy frame at the size
//! its bitstream declares before comparing that with the canvas or animation
//! frame it belongs to, or, for a frame with an alpha chunk, never compares
//! them. So an oversized BMP or WebP is `RenderResource` here, and a WebP
//! whose lossy frame does not match the size it fills is `RenderParse`, before
//! it is decoded. A GIF frame declares its own size, which can exceed the
//! logical screen, and the decoder allocates the first frame at that size
//! with only a byte budget, so every frame's size is checked against the
//! edge cap too. A TIFF's first directory is read for its first image's size
//! and sample format before the decoder sees it. Anything these checks
//! cannot read is left to the decoder, which refuses it.

use image::ImageFormat;
use kettle_media::{FailureCode, MAX_ANIMATION_FRAMES, MAX_DECODED_BYTES, MAX_DECODED_EDGE};

/// Playback counts full composited canvases even when only a few pixels change.
const MAX_PLAYBACK_PIXELS: u64 = 64 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct CheckedContainer<'a> {
    pub sequence: Option<Sequence>,
    pub webp_exif: Option<&'a [u8]>,
}

pub(crate) struct Sequence {
    pub frames: u32,
    pub plays: u32,
    separate_default: bool,
}

impl Sequence {
    pub fn admit(&self, width: u32, height: u32) -> Result<(), FailureCode> {
        if self.frames < 2 {
            return Err(FailureCode::UnsupportedMedia);
        }
        let canvases = u64::from(self.frames) + u64::from(self.separate_default);
        if self.frames as usize > MAX_ANIMATION_FRAMES
            || u64::from(width) * u64::from(height) * canvases > MAX_PLAYBACK_PIXELS
        {
            return Err(FailureCode::RenderResource);
        }
        Ok(())
    }
}

/// Refuse `bytes` if its header declares an image past the decoded caps, or a
/// WebP lossy frame whose own size differs from the size it must fill.
/// A missing or incomplete animation table never prevents a poster.
pub(crate) fn check(
    format: ImageFormat,
    bytes: &[u8],
) -> Result<CheckedContainer<'_>, FailureCode> {
    let sequence = match format {
        ImageFormat::Bmp => {
            bmp_size(bytes).map_or(Ok(()), within_caps)?;
            None
        }
        ImageFormat::WebP => return webp(bytes),
        ImageFormat::Gif => gif(bytes)?,
        ImageFormat::Png => apng(bytes),
        ImageFormat::Tiff => {
            tiff(bytes)?;
            None
        }
        _ => None,
    };
    Ok(CheckedContainer {
        sequence,
        webp_exif: None,
    })
}

// acTL must precede the first IDAT. If fcTL follows it, the decoder
// consumes a separate default image before returning the first frame.
fn apng(bytes: &[u8]) -> Option<Sequence> {
    if *bytes.get(24)? == 16 {
        // The animation decoder supports only 8-bit output.
        return None;
    }
    let mut rest = bytes.get(8..)?;
    let mut sequence = None;
    let mut frames = 0;
    let mut image_data = false;
    loop {
        let len = u32::from_be_bytes(rest.get(..4)?.try_into().ok()?) as usize;
        let tag = rest.get(4..8)?;
        let (data, tail) = rest.get(8..)?.split_at_checked(len)?;
        // The PNG decoder can ignore ancillary chunks with bad checksums.
        // Only check the small animation controls, never the pixel payload.
        if matches!((tag, len), (b"acTL", 8) | (b"fcTL", 26))
            && tail.get(..4)? != crc32(&rest[4..8 + len]).to_be_bytes()
        {
            return None;
        }
        rest = tail.get(4..)?;
        match tag {
            b"acTL" if sequence.is_none() && len == 8 => {
                let header = Sequence {
                    frames: u32::from_be_bytes(data[..4].try_into().ok()?),
                    plays: u32::from_be_bytes(data[4..].try_into().ok()?),
                    separate_default: false,
                };
                if header.frames as usize > MAX_ANIMATION_FRAMES {
                    return Some(header);
                }
                sequence = Some(header);
            }
            b"fcTL"
                if len == 26
                    && frames < sequence.as_ref()?.frames
                    && (frames == 0 || image_data) =>
            {
                frames += 1;
                image_data = false;
            }
            b"IDAT" => {
                let header = sequence.as_mut()?;
                if frames > 1 || (frames == 1 && header.separate_default) {
                    return None;
                }
                header.separate_default = frames == 0;
                image_data = true;
            }
            b"fdAT" if frames > 0 && len >= 4 => image_data |= len > 4,
            b"IEND" if len == 0 && image_data => return sequence.filter(|s| s.frames == frames),
            b"acTL" | b"fcTL" | b"fdAT" | b"IEND" => return None,
            _ => {}
        }
    }
}

// PNG uses CRC-32 (ISO 3309) over the chunk type and data.
pub(crate) fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// Most entries read from a TIFF's first directory; a real image has a few
/// dozen.
const MAX_TIFF_ENTRIES: u16 = 512;
/// The TIFF tags read: the first image's width and height, and its samples'
/// format.
const TIFF_WIDTH: u16 = 256;
const TIFF_HEIGHT: u16 = 257;
const TIFF_SAMPLE_FORMAT: u16 = 339;
/// `SampleFormat` 3: IEEE floating point.
const TIFF_FLOAT_SAMPLES: u32 = 3;

/// A TIFF's first image, the only one decoded, as its first directory
/// declares it: a directory with more entries than any real image's is
/// refused before it is read, the size is checked against the caps, and a
/// floating-point image, whose values have no range Kettle could map to
/// colors faithfully, is not drawn.
fn tiff(bytes: &[u8]) -> Result<(), FailureCode> {
    let big_endian = match bytes.get(..4) {
        Some(b"II*\0") => false,
        Some(b"MM\0*") => true,
        _ => return Ok(()),
    };
    let u16_at = |at: u64| {
        let b: [u8; 2] = slice(bytes, at, 2)?.try_into().ok()?;
        Some(if big_endian {
            u16::from_be_bytes(b)
        } else {
            u16::from_le_bytes(b)
        })
    };
    let u32_at = |at: u64| {
        let b: [u8; 4] = slice(bytes, at, 4)?.try_into().ok()?;
        Some(if big_endian {
            u32::from_be_bytes(b)
        } else {
            u32::from_le_bytes(b)
        })
    };
    let Some(directory) = u32_at(4).map(u64::from) else {
        return Ok(());
    };
    let Some(entries) = u16_at(directory) else {
        return Ok(());
    };
    if entries > MAX_TIFF_ENTRIES {
        return Err(FailureCode::RenderResource);
    }
    let (mut width, mut height) = (None, None);
    for index in 0..u64::from(entries) {
        let entry = directory + 2 + 12 * index;
        let (Some(tag), Some(kind), Some(count)) =
            (u16_at(entry), u16_at(entry + 2), u32_at(entry + 4))
        else {
            return Ok(());
        };
        // A SHORT (3) or LONG (4) value; the first of a few fits the entry
        // itself, more are where its last four bytes point.
        let read = |at: u64| match kind {
            3 => u16_at(at).map(u32::from),
            4 => u32_at(at),
            _ => None,
        };
        let inline = (kind == 3 && count <= 2) || (kind == 4 && count <= 1);
        let first = if inline {
            read(entry + 8)
        } else {
            u32_at(entry + 8).and_then(|offset| read(u64::from(offset)))
        };
        match tag {
            TIFF_WIDTH => width = first,
            TIFF_HEIGHT => height = first,
            TIFF_SAMPLE_FORMAT if first == Some(TIFF_FLOAT_SAMPLES) => {
                return Err(FailureCode::UnsupportedMedia);
            }
            _ => {}
        }
    }
    match (width, height) {
        (Some(width), Some(height)) => within_caps((width.into(), height.into())),
        _ => Ok(()),
    }
}

fn within_caps((width, height): (u64, u64)) -> Result<(), FailureCode> {
    let edge = u64::from(MAX_DECODED_EDGE);
    let cap = u64::try_from(MAX_DECODED_BYTES).unwrap_or(u64::MAX);
    if width > edge || height > edge || width.saturating_mul(height).saturating_mul(4) > cap {
        return Err(FailureCode::RenderResource);
    }
    Ok(())
}

/// The BMP header sizes the decoder reads: a core header, then the info
/// header and its later versions.
const BMP_HEADER_SIZES: [u32; 6] = [12, 40, 52, 56, 108, 124];

/// Whether `bytes` starts as a BMP the decoder reads: the signature, then
/// one of its header sizes.
pub(crate) fn is_bmp_header(bytes: &[u8]) -> bool {
    bytes.starts_with(b"BM")
        && u32_le(bytes, 14).is_some_and(|size| BMP_HEADER_SIZES.contains(&size))
}

/// The size a BMP header declares, for the header sizes the decoder reads: a
/// core header's unsigned 16-bit fields, or an info header's signed 32-bit
/// ones, where a negative height is a top-down image. A negative width is
/// malformed, and the decoder's to refuse.
fn bmp_size(bytes: &[u8]) -> Option<(u64, u64)> {
    if bytes.get(..2)? != b"BM" {
        return None;
    }
    match u32_le(bytes, 14)? {
        12 => Some((u16_le(bytes, 18)?.into(), u16_le(bytes, 20)?.into())),
        40 | 52 | 56 | 108 | 124 => {
            let width = u64::try_from(i32_le(bytes, 18)?).ok()?;
            Some((width, i32_le(bytes, 22)?.unsigned_abs().into()))
        }
        _ => None,
    }
}

/// A simple WebP holds one bitstream whose header the decoder reads for the
/// image's size, so it needs nothing here. An extended one (`VP8X`) declares
/// its canvas, then holds a still bitstream or animation frames; the chunks
/// are walked exactly as the decoder walks them.
fn webp(bytes: &[u8]) -> Result<CheckedContainer<'_>, FailureCode> {
    if bytes.get(..4) != Some(b"RIFF") || bytes.get(8..12) != Some(b"WEBP") {
        return Ok(CheckedContainer::default());
    }
    let (Some(riff_size), Some((b"VP8X", vp8x_size))) = (u32_le(bytes, 4), chunk(bytes, 12)) else {
        return Ok(CheckedContainer::default());
    };
    // Flags, three reserved bytes, then the canvas size less one, 24 bits each.
    let (Some(&flags), Some(width), Some(height)) =
        (bytes.get(20), u24_le(bytes, 24), u24_le(bytes, 27))
    else {
        return Ok(CheckedContainer::default());
    };
    let canvas = (u64::from(width) + 1, u64::from(height) + 1);
    within_caps(canvas)?;
    let animated = flags & 0b10 != 0;
    let mut position = 20 + rounded(vp8x_size);
    let end = position + u64::from(riff_size.saturating_sub(12));
    let mut first_anmf = None;
    let mut odd_anmf = false;
    let mut frames = 0;
    let mut plays = None;
    let mut webp_exif = None;
    while position < end {
        let Some((fourcc, size)) = chunk(bytes, position) else {
            break;
        };
        let chunk_start = position;
        let payload = position + 8;
        position = payload + rounded(size);
        match fourcc {
            // A still image's bitstream fills the canvas. The decoder reads
            // the first; every one is checked.
            b"VP8 " if !animated => matches(vp8_size(bytes, payload), canvas)?,
            b"ANIM" if size == 6 && plays.is_none() => plays = u16_le(bytes, payload + 4),
            // image-webp allocates the declared EXIF length before reading it.
            b"EXIF" if webp_exif.is_none() => webp_exif = slice(bytes, payload, size as usize),
            b"ANMF" => {
                frames += 1;
                first_anmf.get_or_insert(chunk_start);
                odd_anmf |= size & 1 != 0;
                frame(bytes, payload)?;
            }
            _ => {}
        }
    }
    // `image-webp` 0.2.x advances `read_frame()` by unrounded `anmf_size + 8`
    // rather than the RIFF even-padded size. When any `ANMF` has an odd size,
    // check the unrounded chain too so a frame hidden at the unpadded offset
    // cannot bypass `frame()`.
    if animated
        && odd_anmf
        && let Some(mut at) = first_anmf
    {
        while let Some((b"ANMF", size)) = chunk(bytes, at) {
            if size < 32 {
                break;
            }
            let payload = at + 8;
            frame(bytes, payload)?;
            let Some(next) = payload.checked_add(u64::from(size)) else {
                break;
            };
            at = next;
        }
    }
    let riff_end = 8 + u64::from(riff_size);
    let sequence = plays
        .filter(|_| animated && !odd_anmf && position == riff_end && riff_end <= bytes.len() as u64)
        .map(|plays| Sequence {
            frames,
            plays: u32::from(plays),
            separate_default: false,
        });
    Ok(CheckedContainer {
        sequence,
        webp_exif,
    })
}

/// An animation frame: offsets and size less one (24 bits each), duration
/// and flags, then its bitstream. A lossy frame with alpha is an `ALPH` chunk
/// and then the chunk after it, which the decoder decodes as VP8 whatever it
/// is named, so it must be VP8 here.
fn frame(bytes: &[u8], payload: u64) -> Result<(), FailureCode> {
    let (Some(width), Some(height)) = (u24_le(bytes, payload + 6), u24_le(bytes, payload + 9))
    else {
        return Ok(());
    };
    let size = (u64::from(width) + 1, u64::from(height) + 1);
    match chunk(bytes, payload + 16) {
        Some((b"VP8 ", _)) => matches(vp8_size(bytes, payload + 24), size),
        Some((b"ALPH", alpha_size)) => {
            let next = payload + 24 + rounded(alpha_size);
            match chunk(bytes, next) {
                Some((b"VP8 ", _)) => matches(vp8_size(bytes, next + 8), size),
                _ => Err(FailureCode::RenderParse),
            }
        }
        _ => Ok(()),
    }
}

/// A lossy bitstream that declares another size than it must fill. One whose
/// header cannot be read declares none, and the decoder allocates nothing for
/// it.
fn matches(declared: Option<(u64, u64)>, size: (u64, u64)) -> Result<(), FailureCode> {
    match declared {
        Some(declared) if declared != size => Err(FailureCode::RenderParse),
        _ => Ok(()),
    }
}

/// A VP8 key frame's size: a three-byte frame tag (bit 0 clear), the start
/// code, then width and height in the low 14 bits of two 16-bit fields.
fn vp8_size(bytes: &[u8], at: u64) -> Option<(u64, u64)> {
    let header = slice(bytes, at, 10)?;
    if header[0] & 1 != 0 || header[3..6] != [0x9d, 0x01, 0x2a] {
        return None;
    }
    let width = u16::from_le_bytes([header[6], header[7]]) & 0x3fff;
    let height = u16::from_le_bytes([header[8], header[9]]) & 0x3fff;
    Some((width.into(), height.into()))
}

/// Every image descriptor, walking the blocks as GIF89a lays them out after
/// the logical screen (whose size the decoder reports, and its caller
/// checks): extensions (`0x21`) and images (`0x2C`), each followed by data
/// sub-blocks, until the trailer.
fn gif(bytes: &[u8]) -> Result<Option<Sequence>, FailureCode> {
    if bytes.get(..3) != Some(b"GIF") {
        return Ok(None);
    }
    let (Some(screen_w), Some(screen_h), Some(&flags)) =
        (u16_le(bytes, 6), u16_le(bytes, 8), bytes.get(10))
    else {
        return Ok(None);
    };
    let mut at = 13 + color_table(flags);
    let mut frames = 0;
    let mut fits = true;
    // The decoder reports both a missing repeat extension and infinite
    // repetition as infinite. GIF counts repeats after the first play.
    let mut plays = 1;
    loop {
        let next = match slice(bytes, at, 1).map(|b| b[0]) {
            // Introducer and label, then the extension's sub-blocks.
            Some(0x21) => {
                if let Some(ext) = slice(bytes, at + 1, 18)
                    && matches!(
                        &ext[..15],
                        b"\xff\x0bNETSCAPE2.0\x03\x01" | b"\xff\x0bANIMEXTS1.0\x03\x01"
                    )
                    && ext[17] == 0
                {
                    let repeats = u16::from_le_bytes([ext[15], ext[16]]);
                    plays = if repeats == 0 {
                        0
                    } else {
                        u32::from(repeats) + 1
                    };
                }
                sub_blocks(bytes, at + 2)
            }
            // Separator, position, size and flags, an optional local colour
            // table, then the LZW code size and the image data.
            Some(0x2C) => {
                let (Some(width), Some(height), Some(flags)) = (
                    u16_le(bytes, at + 5),
                    u16_le(bytes, at + 7),
                    slice(bytes, at + 9, 1),
                ) else {
                    return Ok(None);
                };
                within_caps((width.into(), height.into()))?;
                if width > screen_w || height > screen_h {
                    return Err(FailureCode::RenderParse);
                }
                // The GIF compositor clips out-of-bounds subframes silently.
                fits &= width != 0
                    && height != 0
                    && u16_le(bytes, at + 1).is_some_and(|x| x <= screen_w - width)
                    && u16_le(bytes, at + 3).is_some_and(|y| y <= screen_h - height);
                frames += 1;
                sub_blocks(bytes, at + 10 + color_table(flags[0]) + 1)
            }
            Some(0x3b) => {
                return Ok(fits.then_some(Sequence {
                    frames,
                    plays,
                    separate_default: false,
                }));
            }
            _ => None,
        };
        match next {
            Some(next) => at = next,
            None => return Ok(None),
        }
    }
}

/// The size of the colour table a GIF flags byte declares.
fn color_table(flags: u8) -> u64 {
    if flags & 0x80 == 0 {
        0
    } else {
        3 << ((flags & 0x07) + 1)
    }
}

/// Past the data sub-blocks at `at`: each a length byte and that many bytes,
/// ended by a zero length. `None` when the data ends first.
fn sub_blocks(bytes: &[u8], mut at: u64) -> Option<u64> {
    loop {
        let len = slice(bytes, at, 1)?[0];
        at += 1 + u64::from(len);
        if len == 0 {
            return Some(at);
        }
    }
}

/// A RIFF chunk header at `at`: its four-character code and payload size.
fn chunk(bytes: &[u8], at: u64) -> Option<(&[u8; 4], u32)> {
    let fourcc = slice(bytes, at, 4)?.try_into().ok()?;
    Some((fourcc, u32_le(bytes, at.checked_add(4)?)?))
}

/// A chunk's payload is padded to an even length.
fn rounded(size: u32) -> u64 {
    u64::from(size.saturating_add(size & 1))
}

/// `len` bytes at `at`, if the data holds them.
fn slice(bytes: &[u8], at: u64, len: usize) -> Option<&[u8]> {
    let at = usize::try_from(at).ok()?;
    bytes.get(at..at.checked_add(len)?)
}

fn u16_le(bytes: &[u8], at: u64) -> Option<u16> {
    Some(u16::from_le_bytes(slice(bytes, at, 2)?.try_into().ok()?))
}

fn u24_le(bytes: &[u8], at: u64) -> Option<u32> {
    let b = slice(bytes, at, 3)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], 0]))
}

fn u32_le(bytes: &[u8], at: u64) -> Option<u32> {
    Some(u32::from_le_bytes(slice(bytes, at, 4)?.try_into().ok()?))
}

fn i32_le(bytes: &[u8], at: u64) -> Option<i32> {
    Some(i32::from_le_bytes(slice(bytes, at, 4)?.try_into().ok()?))
}
