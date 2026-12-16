//! Raster jobs through `render`, with fixtures encoded here by the `image`
//! crate's own encoders, so their provenance is this file.
#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::io::Cursor;
use std::os::unix::fs::MetadataExt as _;
use std::time::{Duration, Instant};

use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
use kettle_media::{
    Animation, Canvas, Crop, FailureCode, GuiActionWitness, Job, JobKind, MAX_ANIMATION_FRAMES,
    NativePath, PathIdentity, RenderLayout, Source, Target, Theme, content_digest,
};
use kettle_media_render::render;

// Little-endian TIFF with one SHORT Orientation entry.
const ROTATE_90: &[u8] = b"II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";

fn theme() -> Theme {
    Theme {
        background: [0; 4],
        foreground: [255; 4],
        palette: [[0; 4]; 16],
        accent: [0; 4],
        is_dark: true,
    }
}

fn target(width: u32, height: u32, crop: Option<Crop>) -> Target {
    Target {
        width,
        height,
        scale: 1.0,
        crop,
    }
}

fn job(source: Source, target: Target) -> Job {
    Job {
        kind: JobKind::Raster,
        source,
        theme: theme(),
        canvas: Canvas::Checker,
        target,
        fallback_fonts: vec![],
    }
}

fn solid(width: u32, height: u32, color: [u8; 4]) -> RgbaImage {
    RgbaImage::from_pixel(width, height, Rgba(color))
}

fn encode(image: &RgbaImage, format: ImageFormat) -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    let image = DynamicImage::ImageRgba8(image.clone());
    // JPEG has no alpha channel.
    let image = if format == ImageFormat::Jpeg {
        DynamicImage::ImageRgb8(image.to_rgb8())
    } else {
        image
    };
    image.write_to(&mut bytes, format).unwrap();
    bytes.into_inner()
}

fn user_pull(path: &std::path::Path) -> Source {
    use std::os::unix::ffi::OsStrExt as _;
    Source::user_pull(
        NativePath::new(path.as_os_str().as_bytes().to_vec()).unwrap(),
        GuiActionWitness::from_explicit_gui_action(),
    )
}

#[test]
fn every_supported_format_renders() {
    let image = solid(4, 2, [10, 200, 30, 255]);
    for format in [
        ImageFormat::Png,
        ImageFormat::Jpeg,
        ImageFormat::WebP,
        ImageFormat::Bmp,
        ImageFormat::Gif,
        ImageFormat::Tiff,
    ] {
        let rendered = render(&job(
            Source::Bytes(encode(&image, format)),
            target(4, 2, None),
        ))
        .unwrap_or_else(|code| panic!("{format:?}: {code:?}"));
        assert_eq!((rendered.width, rendered.height), (4, 2), "{format:?}");
        assert_eq!(rendered.rgba.len(), 4 * 2 * 4);
        assert_eq!(rendered.animation, None, "{format:?}");
    }
}

#[test]
fn spoofed_extension_uses_content() {
    let directory = tempfile::tempdir().unwrap();
    // A PNG named as a JPEG renders; text named as a PNG does not.
    let png_as_jpeg = directory.path().join("image.jpg");
    std::fs::write(
        &png_as_jpeg,
        encode(&solid(2, 2, [1, 2, 3, 255]), ImageFormat::Png),
    )
    .unwrap();
    assert!(render(&job(user_pull(&png_as_jpeg), target(2, 2, None))).is_ok());
    let text_as_png = directory.path().join("image.png");
    std::fs::write(&text_as_png, b"not an image at all").unwrap();
    assert_eq!(
        render(&job(user_pull(&text_as_png), target(2, 2, None))).unwrap_err(),
        FailureCode::UnsupportedMedia
    );
    // A format the job does not take (QOI) is refused by content too.
    assert_eq!(
        render(&job(
            Source::Bytes(b"qoif\0\0\0\x02\0\0\0\x02\x04\0".to_vec()),
            target(2, 2, None)
        ))
        .unwrap_err(),
        FailureCode::UnsupportedMedia
    );
}

/// A TIFF shows its first image, in the colors it holds, a 16-bit one too.
#[test]
fn a_tiff_renders_its_first_image() {
    let image = solid(4, 2, [10, 200, 30, 255]);
    let rendered = render(&job(
        Source::Bytes(encode(&image, ImageFormat::Tiff)),
        target(4, 2, None),
    ))
    .unwrap();
    assert_eq!(rendered.rgba, [10, 200, 30, 255].repeat(8));
    let deep = DynamicImage::ImageRgb16(image::ImageBuffer::from_pixel(
        3,
        3,
        // Each 8-bit value times 257, the 16-bit value it converts back from.
        image::Rgb([10 * 257_u16, 200 * 257, 30 * 257]),
    ));
    let mut bytes = Cursor::new(Vec::new());
    deep.write_to(&mut bytes, ImageFormat::Tiff).unwrap();
    let rendered = render(&job(Source::Bytes(bytes.into_inner()), target(3, 3, None))).unwrap();
    assert_eq!(rendered.rgba, [10, 200, 30, 255].repeat(9));
}

/// A PNG that is little more than a header claiming `width` by `height` RGBA
/// pixels.
fn png_header(width: u32, height: u32) -> Vec<u8> {
    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = !0u32;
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
    let mut ihdr = b"IHDR".to_vec();
    ihdr.extend(width.to_be_bytes());
    ihdr.extend(height.to_be_bytes());
    ihdr.extend([8, 6, 0, 0, 0]);
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend(13u32.to_be_bytes());
    png.extend(&ihdr);
    png.extend(crc32(&ihdr).to_be_bytes());
    // A first data chunk (an empty zlib stream), so the decoder reaches the
    // point where it reports the dimensions; nothing more is needed.
    let mut idat = b"IDAT".to_vec();
    idat.extend([0x78, 0x9c, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01]);
    png.extend(8u32.to_be_bytes());
    png.extend(&idat);
    png.extend(crc32(&idat).to_be_bytes());
    png.extend(0u32.to_be_bytes());
    png.extend(b"IEND");
    png.extend(crc32(b"IEND").to_be_bytes());
    png
}

#[test]
fn decoded_edge_and_byte_caps_precede_pixel_allocation() {
    // Over the edge cap, and within it but over the decoded byte cap (8192²
    // RGBA is 256 MiB): refused from the header, at once, with no pixel
    // decoded or allocated.
    for (width, height) in [(9000, 10), (10, 9000), (8192, 8192), (u32::MAX, 1)] {
        let started = Instant::now();
        assert_eq!(
            render(&job(
                Source::Bytes(png_header(width, height)),
                target(64, 64, None)
            ))
            .unwrap_err(),
            FailureCode::RenderResource,
            "{width}x{height}"
        );
        assert!(started.elapsed() < Duration::from_secs(1));
    }
}

/// A GIF with a 1x1 screen and one frame of each size. Each frame holds
/// one pixel's LZW data; a larger frame is refused before it is decoded.
fn gif_frames(sizes: &[(u32, u32)]) -> Vec<u8> {
    let mut bytes = b"GIF89a".to_vec();
    // A 1x1 screen with a two-colour global table.
    bytes.extend([1, 0, 1, 0, 0x80, 0, 0, 255, 0, 0, 0, 0, 255]);
    for &(width, height) in sizes {
        bytes.extend([0x2c, 0, 0, 0, 0]);
        bytes.extend(u16::try_from(width).unwrap().to_le_bytes());
        bytes.extend(u16::try_from(height).unwrap().to_le_bytes());
        bytes.extend([0, 2, 2, 0x44, 0x01, 0]);
    }
    bytes.push(0x3b);
    bytes
}

/// A GIF frame declares its own size, which can exceed the logical screen,
/// and the decoder allocates the first frame at that size. Every frame is
/// held to the decoded edge cap, as the screen is.
#[test]
fn gif_frames_past_the_edge_cap_are_refused() {
    let edge = kettle_media::MAX_DECODED_EDGE;
    assert!(
        render(&job(
            Source::Bytes(gif_frames(&[(1, 1)])),
            target(1, 1, None)
        ))
        .is_ok()
    );
    for sizes in [
        [(edge + 1, 1), (1, 1)],
        [(1, edge + 1), (1, 1)],
        [(1, 1), (edge + 1, 1)],
        [(1, 1), (1, edge + 1)],
    ] {
        assert_eq!(
            render(&job(Source::Bytes(gif_frames(&sizes)), target(4, 4, None))).unwrap_err(),
            FailureCode::RenderResource,
            "{sizes:?}"
        );
    }
    let at_the_cap = encode(&solid(edge, 1, [255, 0, 0, 255]), ImageFormat::Gif);
    assert!(render(&job(Source::Bytes(at_the_cap), target(4, 4, None))).is_ok());
}

#[test]
fn gif_poster_and_playback_have_distinct_pixels_and_timing() {
    use image::codecs::gif::{GifEncoder, Repeat};
    use image::{Delay, Frame};
    let red = [255, 0, 0, 255];
    let blue = [0, 0, 255, 255];
    for (repeat, plays) in [
        (None, 1),
        (Some(Repeat::Finite(2)), 3),
        (Some(Repeat::Infinite), 0),
    ] {
        let mut bytes = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut bytes);
            if let Some(repeat) = repeat {
                encoder.set_repeat(repeat).unwrap();
            }
            for (color, delay) in [(red, 10), (blue, 20)] {
                encoder
                    .encode_frame(Frame::from_parts(
                        solid(3, 3, color),
                        0,
                        0,
                        Delay::from_numer_denom_ms(delay, 1),
                    ))
                    .unwrap();
            }
        }
        let mut request = job(Source::Bytes(bytes), target(3, 3, None));
        let poster = render(&request).unwrap();
        assert_eq!(poster.animation, Some(Animation::Available));
        assert_eq!(poster.rgba, red.repeat(9));
        request.kind = JobKind::Animation;
        request.target = target(1, 1, None);
        let sheet = render(&request).unwrap();
        let Some(Animation::Frames(frames)) = sheet.animation else {
            panic!("missing frames")
        };
        assert_eq!(frames.plays, plays);
        assert_eq!(frames.ends_us, [100_000, 120_000]);
        assert_eq!(sheet.rgba, [red, blue].concat());
        assert_eq!(sheet.digest, poster.digest);
    }
}

#[test]
fn apng_playback_skips_the_default_image_and_orients_composited_frames() {
    let mut bytes = Vec::new();
    let white = [255, 255, 255, 255];
    let half = [220, 0, 0, 128];
    let green = [0, 255, 0, 255];
    let blue = [0, 0, 255, 255];
    {
        let mut info = png::Info::with_size(2, 1);
        info.color_type = png::ColorType::Rgba;
        info.exif_metadata = Some(ROTATE_90.into());
        let mut encoder = png::Encoder::with_info(&mut bytes, info).unwrap();
        encoder.set_animated(3, 2).unwrap();
        encoder.set_sep_def_img(true).unwrap();
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&white.repeat(2)).unwrap();
        writer.set_frame_delay(1, 60).unwrap();
        writer
            .write_image_data(&[half, [255, 0, 0, 0]].concat())
            .unwrap();
        writer.set_frame_dimension(1, 1).unwrap();
        writer.set_dispose_op(png::DisposeOp::Background).unwrap();
        writer.write_image_data(&green).unwrap();
        writer.set_frame_position(1, 0).unwrap();
        writer.set_frame_delay(0, 0).unwrap();
        writer.write_image_data(&blue).unwrap();
    }
    let mut request = job(Source::Bytes(bytes), target(2, 2, None));
    request.kind = JobKind::Auto;
    let poster = render(&request).unwrap();
    assert_eq!(poster.animation, Some(Animation::Available));
    assert_eq!(
        (poster.width, poster.height, poster.rgba),
        (1, 2, white.repeat(2))
    );
    request.kind = JobKind::Animation;
    let sheet = render(&request).unwrap();
    let Some(Animation::Frames(frames)) = sheet.animation else {
        panic!("missing frames")
    };
    assert_eq!(frames.plays, 2);
    assert_eq!(frames.ends_us, [16_667, 33_333, 133_333]);
    assert_eq!(frames.tile(sheet.width, sheet.height), Some((1, 2)));
    let clear = [0; 4];
    for (i, pixels) in [[half, clear], [green, clear], [clear, blue]]
        .iter()
        .enumerate()
    {
        let columns = usize::from(frames.columns);
        for (y, pixel) in pixels.iter().enumerate() {
            let offset = ((i / columns * 2 + y) * sheet.width as usize + i % columns) * 4;
            assert_eq!(&sheet.rgba[offset..offset + 4], pixel);
        }
    }

    // A bad control chunk after the default image need not spoil that image.
    let Source::Bytes(bytes) = &mut request.source else {
        unreachable!()
    };
    let control = bytes.windows(4).rposition(|tag| tag == b"fcTL").unwrap();
    bytes[control + 4] ^= 1;
    request.kind = JobKind::Raster;
    assert_eq!(render(&request).unwrap().animation, None);
}

#[test]
fn webp_playback_keeps_the_posters_orientation_and_file_digest() {
    let mut bytes = include_bytes!("fixtures/stills/anim.webp").to_vec();
    bytes[20] |= 0x08;
    bytes.extend(b"EXIF");
    bytes.extend((ROTATE_90.len() as u32).to_le_bytes());
    bytes.extend(ROTATE_90);
    let riff_len = bytes.len() as u32 - 8;
    bytes[4..8].copy_from_slice(&riff_len.to_le_bytes());
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("animation.webp");
    std::fs::write(&path, &bytes).unwrap();
    let mut request = job(user_pull(&path), target(8, 8, None));
    let poster = render(&request).unwrap();
    assert_eq!((poster.width, poster.height), (6, 8));
    request.kind = JobKind::Animation;
    let sheet = render(&request).unwrap();
    let Some(Animation::Frames(frames)) = sheet.animation else {
        panic!("missing frames")
    };
    assert_eq!(frames.tile(sheet.width, sheet.height), Some((6, 8)));
    assert_eq!(frames.plays, 0);
    assert_eq!(sheet.digest, poster.digest);
    assert!(sheet.digest.path_identity.is_some());
}

#[test]
fn gif_playback_limits_never_truncate_or_cost_a_poster() {
    let mut truncated = gif_frames(&[(1, 1); 2]);
    truncated.pop();
    let mut off_screen = gif_frames(&[(1, 1); 2]);
    off_screen[35] = 1; // The second frame starts beyond the only column.
    for (bytes, failure) in [
        (gif_frames(&[(1, 1)]), Some(FailureCode::UnsupportedMedia)),
        (truncated, Some(FailureCode::RenderParse)),
        (off_screen, Some(FailureCode::RenderParse)),
        (gif_frames(&[(1, 1); MAX_ANIMATION_FRAMES]), None),
        (
            gif_frames(&[(1, 1); MAX_ANIMATION_FRAMES + 1]),
            Some(FailureCode::RenderResource),
        ),
    ] {
        let mut request = job(Source::Bytes(bytes), target(1, 1, None));
        assert_eq!(
            render(&request).unwrap().animation.is_some(),
            failure.is_none()
        );
        request.kind = JobKind::Animation;
        assert_eq!(render(&request).err(), failure);
    }
}

#[test]
fn animation_tiles_fill_a_bounded_sheet_with_transparent_padding() {
    let mut bytes = gif_frames(&[(1, 1); 3]);
    // A full 1024-square composited canvas for each small subframe.
    bytes[6..10].copy_from_slice(&[0, 4, 0, 4]);
    let mut request = job(Source::Bytes(bytes), target(2048, 2048, None));
    request.kind = JobKind::Animation;
    let sheet = render(&request).unwrap();
    let Some(Animation::Frames(frames)) = sheet.animation else {
        panic!("missing frames")
    };
    assert_eq!(frames.tile(sheet.width, sheet.height), Some((1024, 1024)));
    assert_eq!(sheet.rgba.len(), kettle_media::MAX_ANIMATION_BYTES);
    let whole = Crop {
        x: 0,
        y: 0,
        width: 2048,
        height: 2048,
    };
    assert_eq!(sheet.layout.image_in_target, whole);
    assert_eq!(sheet.layout.result_in_target, whole);
    let pixel = |x: usize, y: usize| &sheet.rgba[(y * 2048 + x) * 4..][..4];
    assert_eq!(pixel(0, 1024), [255, 0, 0, 255]);
    assert_eq!(pixel(1024, 1024), [0; 4]);
}

#[test]
fn rgba_is_straight_with_zero_alpha_zero_rgb() {
    let mut image = RgbaImage::new(2, 1);
    image.put_pixel(0, 0, Rgba([200, 100, 50, 128]));
    image.put_pixel(1, 0, Rgba([255, 255, 255, 0]));
    let rendered = render(&job(
        Source::Bytes(encode(&image, ImageFormat::Png)),
        target(2, 1, None),
    ))
    .unwrap();
    assert_eq!(rendered.rgba, [200, 100, 50, 128, 0, 0, 0, 0]);
    // Resampled too: a half-transparent edge keeps its own color, with no
    // white bleeding in from the transparent pixels beside it.
    let mut image = RgbaImage::from_pixel(4, 4, Rgba([255, 255, 255, 0]));
    for y in 0..4 {
        image.put_pixel(0, y, Rgba([0, 0, 255, 255]));
        image.put_pixel(1, y, Rgba([0, 0, 255, 255]));
    }
    let rendered = render(&job(
        Source::Bytes(encode(&image, ImageFormat::Png)),
        target(2, 2, None),
    ))
    .unwrap();
    for pixel in rendered.rgba.chunks(4) {
        if pixel[3] == 0 {
            assert_eq!(pixel, [0, 0, 0, 0]);
        } else {
            assert_eq!(&pixel[..3], [0, 0, 255], "{pixel:?}");
        }
    }
}

#[test]
fn canvas_and_crop_are_bounded() {
    let red = [255, 0, 0, 255];
    let png = encode(&solid(8, 4, red), ImageFormat::Png);
    // Fitted inside a 4x4 box keeping the aspect ratio: 4x2.
    let rendered = render(&job(Source::Bytes(png.clone()), target(4, 4, None))).unwrap();
    assert_eq!((rendered.width, rendered.height), (4, 2));
    // Never enlarged: in a 16x16 box it keeps its own 8x4, centered there,
    // and the pixels cover just that rectangle. A raster has no text source.
    let rendered = render(&job(Source::Bytes(png.clone()), target(16, 16, None))).unwrap();
    assert_eq!((rendered.width, rendered.height), (8, 4));
    assert!(rendered.rgba.chunks(4).all(|pixel| pixel == red));
    let centered = Crop {
        x: 4,
        y: 6,
        width: 8,
        height: 4,
    };
    assert_eq!(
        rendered.layout,
        RenderLayout {
            source_width: 8.0,
            source_height: 4.0,
            image_in_target: centered,
            result_in_target: centered,
        }
    );
    assert_eq!(rendered.exact_source, None);
    // A crop is in box coordinates around the centered image: in a 16x16
    // box, columns 4..12 and rows 6..10.
    let rendered = render(&job(
        Source::Bytes(png.clone()),
        target(
            16,
            16,
            Some(Crop {
                x: 2,
                y: 4,
                width: 4,
                height: 4,
            }),
        ),
    ))
    .unwrap();
    assert_eq!((rendered.width, rendered.height), (4, 4));
    // The pixels cover the crop asked for; the image stays where it was.
    assert_eq!(rendered.layout.image_in_target, centered);
    assert_eq!(
        rendered.layout.result_in_target,
        Crop {
            x: 2,
            y: 4,
            width: 4,
            height: 4,
        }
    );
    let rows: Vec<&[u8]> = rendered.rgba.chunks(4 * 4).collect();
    for (row, pixels) in rows.iter().enumerate() {
        for (column, pixel) in pixels.chunks(4).enumerate() {
            let inside = row >= 2 && column >= 2;
            let expected = if inside { red } else { [0; 4] };
            assert_eq!(pixel, expected, "row {row}, column {column}");
        }
    }
    // A target past the rendered cap, or a crop outside its box, is refused.
    for bad in [
        target(5000, 10, None),
        target(
            8,
            8,
            Some(Crop {
                x: 6,
                y: 0,
                width: 4,
                height: 4,
            }),
        ),
    ] {
        assert_eq!(
            render(&job(Source::Bytes(png.clone()), bad)).unwrap_err(),
            FailureCode::BadParams
        );
    }
}

#[test]
fn source_digest_uses_held_identity() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("image.png");
    let png = encode(&solid(2, 2, [9, 9, 9, 255]), ImageFormat::Png);
    std::fs::write(&path, &png).unwrap();
    let metadata = std::fs::metadata(&path).unwrap();
    let identity = PathIdentity {
        dev: metadata.dev(),
        ino: metadata.ino(),
        size: metadata.len(),
        mtime_seconds: metadata.mtime(),
        mtime_nanos: u32::try_from(metadata.mtime_nsec()).unwrap(),
    };
    let rendered = render(&job(user_pull(&path), target(2, 2, None))).unwrap();
    assert_eq!(
        rendered.digest,
        content_digest(&png, Some(identity)).unwrap()
    );
    // The same bytes inline carry no file identity.
    let inline = render(&job(Source::Bytes(png.clone()), target(2, 2, None))).unwrap();
    assert_eq!(inline.digest, content_digest(&png, None).unwrap());
}

#[test]
fn jobs_other_than_raster_svg_and_mermaid_are_unsupported_for_now() {
    let png = encode(&solid(2, 2, [1, 1, 1, 255]), ImageFormat::Png);
    for kind in [JobKind::MarkdownDiagrams { index: 0 }, JobKind::VideoProbe] {
        let mut job = job(Source::Bytes(png.clone()), target(2, 2, None));
        job.kind = kind;
        assert_eq!(render(&job).unwrap_err(), FailureCode::UnsupportedMedia);
    }
}

#[test]
fn jpeg_exif_orientation_precedes_fitting() {
    let image = RgbaImage::from_fn(32, 16, |x, _| {
        if x < 16 {
            Rgba([255, 0, 0, 255])
        } else {
            Rgba([0, 0, 255, 255])
        }
    });
    let encoded = encode(&image, ImageFormat::Jpeg);
    let exif = [b"Exif\0\0", ROTATE_90].concat();
    let mut bytes = encoded[..2].to_vec();
    bytes.extend([0xff, 0xe1]);
    bytes.extend(u16::try_from(exif.len() + 2).unwrap().to_be_bytes());
    bytes.extend(exif);
    bytes.extend_from_slice(&encoded[2..]);
    let rendered = render(&job(Source::Bytes(bytes), target(16, 16, None))).unwrap();
    assert_eq!((rendered.width, rendered.height), (8, 16));
    assert!(rendered.rgba[0] > 240 && rendered.rgba[2] < 15);
    let bottom = rendered.rgba.len() - 4;
    assert!(rendered.rgba[bottom] < 15 && rendered.rgba[bottom + 2] > 240);
}
