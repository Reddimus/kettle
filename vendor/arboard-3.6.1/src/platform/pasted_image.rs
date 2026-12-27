use crate::{Error, ImageData};
use image::{codecs::png::PngDecoder, DynamicImage, ImageDecoder, ImageError, Limits};

pub(super) fn pasted_image_limits() -> Limits {
	const MAX_SIDE: u32 = 16_384;
	let mut limits = Limits::default();
	limits.max_image_width = Some(MAX_SIDE);
	limits.max_image_height = Some(MAX_SIDE);
	limits.max_alloc = Some(256 * 1024 * 1024);
	limits
}

pub(super) fn map_image_error(error: ImageError) -> Error {
	match error {
		ImageError::Limits(_) => Error::LimitExceeded,
		_ => Error::ConversionFailure,
	}
}

pub(super) fn decode_bounded(
	decoder: impl ImageDecoder,
	mut limits: Limits,
) -> Result<ImageData<'static>, Error> {
	let (width, height) = decoder.dimensions();
	limits.check_dimensions(width, height).map_err(map_image_error)?;
	// Both the decoder's native buffer and the RGBA8 result must fit before allocating either.
	let rgba_bytes = u64::from(width) * u64::from(height) * 4;
	limits.reserve(decoder.total_bytes().max(rgba_bytes)).map_err(map_image_error)?;
	let bytes =
		DynamicImage::from_decoder(decoder).map_err(map_image_error)?.into_rgba8().into_raw();
	Ok(ImageData { width: width as usize, height: height as usize, bytes: bytes.into() })
}

pub(super) fn decode_pasted_png(bytes: &[u8]) -> Result<ImageData<'static>, Error> {
	let limits = pasted_image_limits();
	let decoder = PngDecoder::with_limits(std::io::Cursor::new(bytes), limits.clone())
		.map_err(map_image_error)?;
	decode_bounded(decoder, limits)
}

#[test]
fn grayscale_png_expands_to_rgba_without_losing_alpha() {
	use image::{codecs::png::PngEncoder, ExtendedColorType, ImageEncoder};
	let mut png = Vec::new();
	PngEncoder::new(&mut png).write_image(&[1, 255, 4, 128], 2, 1, ExtendedColorType::La8).unwrap();
	let image = decode_pasted_png(&png).unwrap();
	assert_eq!((image.width, image.height), (2, 1));
	assert_eq!(image.bytes.as_ref(), [1, 1, 1, 255, 4, 4, 4, 128]);
}

// A truncated PNG with dimensions and pixel format but no pixel data.
#[cfg(test)]
fn png_with_header(width: u32, height: u32, depth: u8, colour: u8) -> Vec<u8> {
	fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
		let mut crc = !0u32;
		for byte in kind.iter().chain(data) {
			crc ^= u32::from(*byte);
			for _ in 0..8 {
				crc = (crc >> 1) ^ (0xEDB8_8320 & 0u32.wrapping_sub(crc & 1));
			}
		}
		let mut out = (data.len() as u32).to_be_bytes().to_vec();
		out.extend_from_slice(kind);
		out.extend_from_slice(data);
		out.extend_from_slice(&(!crc).to_be_bytes());
		out
	}

	let mut header = [width.to_be_bytes(), height.to_be_bytes()].concat();
	header.extend_from_slice(&[depth, colour, 0, 0, 0]);
	let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
	png.extend(chunk(b"IHDR", &header));
	png.extend(chunk(b"IDAT", &[0x78, 0x01]));
	png
}

#[test]
fn pasted_png_limits_are_checked_before_decoding_pixels() {
	for (width, height, depth, colour) in [
		(20_000, 1, 8, 6),
		(1, 16_385, 8, 6),
		(8_000, 8_000, 16, 6), // Only the native 16-bit buffer exceeds the limit.
		(16_000, 16_000, 8, 0), // Only the RGBA8 copy of this grayscale image exceeds it.
	] {
		let png = png_with_header(width, height, depth, colour);
		assert!(matches!(decode_pasted_png(&png), Err(Error::LimitExceeded)), "{width}x{height}");
	}
	assert!(matches!(
		decode_pasted_png(&png_with_header(8, 8, 8, 6)),
		Err(Error::ConversionFailure)
	));
	assert!(matches!(decode_pasted_png(b"not a png"), Err(Error::ConversionFailure)));
}
