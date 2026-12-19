//! Animated GIF, APNG and WebP. Playback writes each composited frame
//! straight into a bounded sheet. Stills need a timeline first, then decode
//! again keeping only the sampled tiles.

use std::cmp::Reverse;
use std::io::Cursor;
use std::time::Instant;

use image::codecs::gif::GifDecoder;
use image::codecs::png::PngDecoder;
use image::codecs::webp::WebPDecoder;
use image::metadata::Orientation;
use image::{
    AnimationDecoder, DynamicImage, Frames, GenericImage as _, ImageDecoder, ImageFormat, RgbaImage,
};
use kettle_media::{
    Animation, AnimationFrames, FailureCode, Job, MAX_ANIMATION_BYTES, MAX_ANIMATION_EDGE,
    MAX_DECODED_BYTES, MAX_DECODED_EDGE, Rendered, StillSample, Target, VideoCodec, VideoInfo,
    VideoStills, rgba_len,
};

use crate::raster::{self, decode_failure, limits};
use crate::stills::{Still, sample_times, tile_size};
use crate::{container, source};

/// Limits for sampled stills.
const MAX_FRAMES: usize = 10_000;
/// Most frame pixels decoding may produce, both passes together: about two
/// hundred full 4K frames.
const MAX_DECODED_PIXELS: u64 = 2_000_000_000;

#[derive(Default)]
struct Timeline {
    elapsed_ms: f64,
    correction_ms: f64,
}

impl Timeline {
    fn advance(&mut self, format: ImageFormat, delay: image::Delay) -> (u64, u64) {
        let (numer, denom) = delay.numer_denom_ms();
        let (numer, denom) = (u64::from(numer), u64::from(denom));
        // Browsers hold short GIF delays and unspecified delays for 100 ms.
        let delay =
            if numer == 0 || denom == 0 || (format == ImageFormat::Gif && numer < 20 * denom) {
                (100, 1)
            } else {
                (numer, denom)
            };
        // Keep fractional starts on the correct side of sampling boundaries.
        let increment = delay.0 as f64 / delay.1 as f64 - self.correction_ms;
        let end = self.elapsed_ms + increment;
        self.correction_ms = (end - self.elapsed_ms) - increment;
        self.elapsed_ms = end;
        delay
    }
}

pub(crate) fn render(job: &Job) -> Result<Rendered, FailureCode> {
    let deadline = Instant::now() + job.kind.render_deadline();
    let snapshot = source::load(&job.source, job.kind.input_cap())?;
    let bytes = &snapshot.bytes;
    let format = image::guess_format(bytes).map_err(|_| FailureCode::UnsupportedMedia)?;
    let checked = container::check(format, bytes)?;
    let mut decoder = open(
        format,
        bytes,
        checked.sequence.is_some().then_some(&checked),
    )?;
    let sequence = checked.sequence.ok_or(FailureCode::RenderParse)?;
    sequence.admit(decoder.size.0, decoder.size.1)?;
    let orient_size = |(width, height)| match decoder.orientation {
        Orientation::Rotate90
        | Orientation::Rotate270
        | Orientation::Rotate90FlipH
        | Orientation::Rotate270FlipH => (height, width),
        _ => (width, height),
    };
    let (width, height) = orient_size(decoder.size);
    let count = sequence.frames;
    // Maximize tile detail, then minimize unused cells and the longest edge.
    let (columns, rows, tile_w, tile_h) = (1..=count)
        .map(|columns| {
            let rows = count.div_ceil(columns);
            let (w, h) = raster::fit_size(
                width,
                height,
                job.target.width.min(MAX_ANIMATION_EDGE / columns),
                job.target.height.min(MAX_ANIMATION_EDGE / rows),
            );
            (columns, rows, w, h)
        })
        .max_by_key(|&(cols, rows, w, h)| {
            (
                w * h,
                Reverse(cols * rows),
                Reverse((cols * w).max(rows * h)),
            )
        })
        .ok_or(FailureCode::RenderResource)?;
    let (sheet_w, sheet_h) = (columns * tile_w, rows * tile_h);
    let (raw_w, raw_h) = orient_size((tile_w, tile_h));
    rgba_len(sheet_w, sheet_h, MAX_ANIMATION_EDGE, MAX_ANIMATION_BYTES)
        .map_err(|_| FailureCode::RenderResource)?;
    let mut sheet = RgbaImage::new(sheet_w, sheet_h);
    let mut ends_us = Vec::with_capacity(count as usize);
    let mut timeline = Timeline::default();
    for index in 0..count {
        if Instant::now() >= deadline {
            return Err(FailureCode::RenderTimeout);
        }
        let frame = next(&mut decoder.frames)?.ok_or(FailureCode::RenderParse)?;
        if frame.buffer().dimensions() != decoder.size {
            return Err(FailureCode::RenderParse);
        }
        timeline.advance(format, frame.delay());
        ends_us.push((timeline.elapsed_ms * 1000.0).round() as u64);
        // Rotate only the tile, so a quarter turn needs no second full canvas.
        let mut tile = DynamicImage::ImageRgba8(if decoder.size == (raw_w, raw_h) {
            frame.into_buffer()
        } else {
            raster::resample(frame.buffer(), raw_w, raw_h)?
        });
        tile.apply_orientation(decoder.orientation);
        sheet
            .copy_from(
                &tile.into_rgba8(),
                (index % columns) * tile_w,
                (index / columns) * tile_h,
            )
            .map_err(decode_failure)?;
    }
    if next(&mut decoder.frames)?.is_some() {
        return Err(FailureCode::RenderParse);
    }
    drop(decoder);
    let target = Target {
        width: sheet_w,
        height: sheet_h,
        scale: 1.0,
        crop: None,
    };
    let animation = Animation::Frames(AnimationFrames {
        columns: columns as u8,
        ends_us,
        plays: sequence.plays,
    });
    let rendered = raster::finish(&snapshot, raster::fit(sheet, target)?, Some(animation))?;
    if Instant::now() >= deadline {
        return Err(FailureCode::RenderTimeout);
    }
    Ok(rendered)
}

/// The animation's frames `stills` asks for, at its tile size, with what it
/// is and the farthest any frame's start is from its instant. A PNG that
/// does not animate is no animation.
pub(crate) fn frames(
    bytes: &[u8],
    stills: &VideoStills,
    deadline: Instant,
) -> Result<(VideoInfo, Vec<Still>, u32), FailureCode> {
    let format = image::guess_format(bytes).map_err(|_| FailureCode::UnsupportedMedia)?;
    container::check(format, bytes)?;
    let Decoder {
        size: (width, height),
        codec,
        frames: mut decoded_frames,
        ..
    } = open(format, bytes, None)?;
    let frame_pixels = u64::from(width) * u64::from(height);
    let mut decoded = 0u64;
    let mut spend = |deadline: Instant| -> Result<(), FailureCode> {
        decoded = decoded.saturating_add(frame_pixels);
        if decoded > MAX_DECODED_PIXELS {
            return Err(FailureCode::RenderResource);
        }
        if Instant::now() >= deadline {
            return Err(FailureCode::RenderTimeout);
        }
        Ok(())
    };
    // The timeline: each frame's delay.
    let mut delays = Vec::new();
    let mut starts = Vec::new();
    let mut timeline = Timeline::default();
    while let Some(frame) = next(&mut decoded_frames)? {
        spend(deadline)?;
        if delays.len() == MAX_FRAMES {
            return Err(FailureCode::RenderResource);
        }
        starts.push(timeline.elapsed_ms);
        delays.push(timeline.advance(format, frame.delay()));
    }
    drop(decoded_frames);
    if delays.is_empty() {
        return Err(FailureCode::RenderParse);
    }
    // A still image shows for no time at all.
    let duration_ms = if delays.len() == 1 {
        0
    } else {
        timeline.elapsed_ms.round() as u64
    };
    if duration_ms > kettle_media::MAX_VIDEO_DURATION_MS {
        return Err(FailureCode::RenderResource);
    }
    let times = sample_times(duration_ms, stills);
    // The frame showing at each time: the last whose start is not after it.
    let shown: Vec<usize> = times
        .iter()
        .map(|&time| {
            starts
                // One representable step covers division roundoff at an exact
                // boundary without quantizing sub-millisecond frame starts.
                .partition_point(|&start| start <= (time as f64).next_up())
                .saturating_sub(1)
        })
        .collect();
    let (tile_w, tile_h) = tile_size(width, height, stills).ok_or(FailureCode::RenderResource)?;
    let mut kept: Vec<Option<Vec<u8>>> = vec![None; delays.len()];
    let last = *shown.iter().max().unwrap_or(&0);
    let mut again = open(format, bytes, None)?.frames;
    for (index, slot) in kept.iter_mut().enumerate().take(last + 1) {
        let frame = next(&mut again)?.ok_or(FailureCode::RenderParse)?;
        spend(deadline)?;
        if shown.contains(&index) {
            // Premultiplied, so a transparent pixel's hidden color stays
            // out of its neighbours.
            let tile = crate::raster::resample(frame.buffer(), tile_w, tile_h)?;
            *slot = Some(tile.into_raw());
        }
    }
    let stills = times
        .iter()
        .zip(&shown)
        .map(|(&requested_ms, &index)| {
            let rgba = kept[index].clone().ok_or(FailureCode::RenderParse)?;
            Ok(Still {
                sample: StillSample {
                    requested_ms,
                    actual_ms: (starts[index].round() as u64).min(duration_ms),
                },
                width: tile_w,
                height: tile_h,
                rgba,
            })
        })
        .collect::<Result<Vec<_>, FailureCode>>()?;
    let even = delays
        .iter()
        .all(|&(num, den)| num * delays[0].1 == delays[0].0 * den);
    let info = VideoInfo {
        duration_ms,
        width,
        height,
        rotation: 0,
        codec,
        fps_milli: (even && delays.len() > 1)
            .then(|| u32::try_from(1_000_000 * delays[0].1 / delays[0].0).ok())
            .flatten()
            .filter(|&fps| fps > 0 && fps <= kettle_media::MAX_VIDEO_FPS_MILLI),
        has_audio: false,
        container: None,
    };
    let farthest = stills
        .iter()
        .map(|still| still.sample.requested_ms.abs_diff(still.sample.actual_ms))
        .max()
        .unwrap_or(0);
    Ok((info, stills, u32::try_from(farthest).unwrap_or(u32::MAX)))
}

/// The next frame, decoded under the panic guard: a decoder's bug on input
/// nothing foresaw is a parse failure.
fn next(frames: &mut Frames<'_>) -> Result<Option<image::Frame>, FailureCode> {
    crate::guarded(FailureCode::RenderParse, || {
        frames.next().transpose().map_err(decode_failure)
    })
}

struct Decoder<'a> {
    size: (u32, u32),
    codec: VideoCodec,
    orientation: Orientation,
    frames: Frames<'a>,
}

// Sampled stills retain their encoded canvas and do not read EXIF.
fn open<'a>(
    format: ImageFormat,
    bytes: &'a [u8],
    playback: Option<&container::CheckedContainer<'_>>,
) -> Result<Decoder<'a>, FailureCode> {
    crate::guarded(FailureCode::RenderParse, || {
        let decoder = match format {
            ImageFormat::Gif => {
                let mut decoder = GifDecoder::new(Cursor::new(bytes)).map_err(decode_failure)?;
                decoder.set_limits(limits()).map_err(decode_failure)?;
                Decoder {
                    size: decoder.dimensions(),
                    codec: VideoCodec::Gif,
                    orientation: Orientation::NoTransforms,
                    frames: decoder.into_frames(),
                }
            }
            ImageFormat::Png => {
                let mut decoder = PngDecoder::with_limits(Cursor::new(bytes), limits())
                    .map_err(decode_failure)?;
                if !decoder.is_apng().map_err(decode_failure)? {
                    return Err(FailureCode::UnsupportedMedia);
                }
                Decoder {
                    size: decoder.dimensions(),
                    codec: VideoCodec::Apng,
                    orientation: if playback.is_some() {
                        decoder.orientation().map_err(decode_failure)?
                    } else {
                        Orientation::NoTransforms
                    },
                    frames: decoder.apng().map_err(decode_failure)?.into_frames(),
                }
            }
            ImageFormat::WebP => {
                let mut decoder = WebPDecoder::new(Cursor::new(bytes)).map_err(decode_failure)?;
                decoder.set_limits(limits()).map_err(decode_failure)?;
                if !decoder.has_animation() {
                    return Err(FailureCode::UnsupportedMedia);
                }
                Decoder {
                    size: decoder.dimensions(),
                    codec: VideoCodec::WebP,
                    orientation: playback
                        .and_then(|s| s.webp_exif)
                        .and_then(Orientation::from_exif_chunk)
                        .unwrap_or(Orientation::NoTransforms),
                    frames: decoder.into_frames(),
                }
            }
            _ => return Err(FailureCode::UnsupportedMedia),
        };
        rgba_len(
            decoder.size.0,
            decoder.size.1,
            MAX_DECODED_EDGE,
            MAX_DECODED_BYTES,
        )
        .map_err(|_| FailureCode::RenderResource)?;
        Ok(decoder)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::GifEncoder;
    use image::{Delay, Frame, Rgba, RgbaImage};
    use kettle_media::StillsLayout;
    use std::time::Duration;

    const RED: [u8; 4] = [255, 0, 0, 255];
    const GREEN: [u8; 4] = [0, 255, 0, 255];
    const BLUE: [u8; 4] = [0, 0, 255, 255];
    const WHITE: [u8; 4] = [255, 255, 255, 255];

    fn gif(frames: &[([u8; 4], u32)]) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut out);
            encoder
                .set_repeat(image::codecs::gif::Repeat::Infinite)
                .unwrap();
            for &(color, ms) in frames {
                let buffer = RgbaImage::from_pixel(8, 6, Rgba(color));
                encoder
                    .encode_frame(Frame::from_parts(
                        buffer,
                        0,
                        0,
                        Delay::from_numer_denom_ms(ms, 1),
                    ))
                    .unwrap();
            }
        }
        out
    }

    #[test]
    fn gif_subframes_cannot_exceed_the_budgeted_screen() {
        let mut bytes = gif(&[(RED, 100), (GREEN, 100)]);
        bytes[6..10].copy_from_slice(&[1, 0, 1, 0]);
        assert_eq!(
            frames(&bytes, &sheet(2), later()).unwrap_err(),
            FailureCode::RenderParse
        );
    }

    #[test]
    fn apng_stills_do_not_select_frames_before_fractional_starts() {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_animated(4, 0).unwrap();
            let mut writer = encoder.write_header().unwrap();
            for (color, num, den) in [
                (RED, 1, 6000),
                (GREEN, 1, 1000),
                (BLUE, 1, 1000),
                (WHITE, 1, 1),
            ] {
                writer.set_frame_delay(num, den).unwrap();
                writer.write_image_data(&color).unwrap();
            }
        }
        for (requested_ms, actual_ms, color) in
            [(0, 0, RED), (1, 0, GREEN), (2, 1, BLUE), (3, 2, WHITE)]
        {
            let at = VideoStills {
                at_s: Some(requested_ms as f64 / 1000.0),
                layout: StillsLayout::Poster,
                ..sheet(1)
            };
            let (info, stills, _) = frames(&bytes, &at, later()).unwrap();
            assert_eq!(info.duration_ms, 1002);
            assert_eq!(stills[0].sample.requested_ms, requested_ms);
            assert_eq!(stills[0].sample.actual_ms, actual_ms);
            assert_eq!(&stills[0].rgba[..4], &color, "at {requested_ms} ms");
        }
    }

    #[test]
    fn apng_fractional_delays_keep_their_duration_and_rate() {
        let fractional = |num, den, count| {
            let mut out = Vec::new();
            {
                let mut encoder = png::Encoder::new(&mut out, 1, 1);
                encoder.set_color(png::ColorType::Rgba);
                encoder.set_animated(count, 0).unwrap();
                let mut writer = encoder.write_header().unwrap();
                for _ in 0..count {
                    writer.set_frame_delay(num, den).unwrap();
                    writer.write_image_data(&RED).unwrap();
                }
            }
            out
        };
        let (info, stills, _) = frames(&fractional(1, 60, 60), &sheet(3), later()).unwrap();
        assert_eq!(info.duration_ms, 1000);
        assert_eq!(info.fps_milli, Some(60_000));
        assert_eq!(stills[1].sample.actual_ms, 500);
        let (info, _, _) = frames(&fractional(1, 2000, 4), &sheet(2), later()).unwrap();
        assert_eq!(info.duration_ms, 2);
        assert_eq!(info.fps_milli, None);
        info.validate().unwrap();
    }

    fn apng(frames: &[([u8; 4], u16)]) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, 8, 6);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_animated(frames.len() as u32, 0).unwrap();
            let mut writer = encoder.write_header().unwrap();
            for &(color, ms) in frames {
                writer.set_frame_delay(ms, 1000).unwrap();
                writer.write_image_data(&color.repeat(48)).unwrap();
            }
        }
        out
    }

    fn sheet(count: u8) -> VideoStills {
        VideoStills {
            count,
            max_edge: 256,
            start_s: 0.0,
            end_s: None,
            at_s: None,
            layout: StillsLayout::Sheet {
                cols: count,
                labels: false,
            },
        }
    }

    fn later() -> Instant {
        Instant::now() + Duration::from_secs(30)
    }

    /// Each still is the frame showing at its time, with that frame's start
    /// as its time: the timeline is the sum of the delays, and the tolerance
    /// the longest of them.
    #[test]
    fn each_still_is_the_frame_showing_at_its_time() {
        let bytes = gif(&[(RED, 100), (GREEN, 200), (BLUE, 300), (WHITE, 400)]);
        let (info, stills, tolerance) = frames(&bytes, &sheet(4), later()).unwrap();
        assert_eq!(
            (
                info.duration_ms,
                info.width,
                info.height,
                info.codec,
                info.container
            ),
            (1000, 8, 6, VideoCodec::Gif, None)
        );
        assert_eq!(info.fps_milli, None, "uneven delays have no rate");
        assert_eq!(tolerance, 275, "875 ms shows the frame starting at 600");
        // Midpoints 125, 375, 625 and 875 fall in the second, third, fourth
        // and fourth frames.
        assert_eq!(
            stills
                .iter()
                .map(|still| (still.sample.requested_ms, still.sample.actual_ms))
                .collect::<Vec<_>>(),
            [(125, 100), (375, 300), (625, 600), (875, 600)]
        );
        let colors: Vec<[u8; 4]> = stills
            .iter()
            .map(|still| still.rgba[..4].try_into().unwrap())
            .collect();
        assert_eq!(colors, [GREEN, BLUE, WHITE, WHITE]);
        assert!(
            stills
                .iter()
                .all(|still| (still.width, still.height) == (8, 6))
        );
        let at = VideoStills {
            at_s: Some(0.05),
            count: 1,
            layout: StillsLayout::Poster,
            ..sheet(1)
        };
        let (_, poster, _) = frames(&bytes, &at, later()).unwrap();
        assert_eq!(
            (poster[0].sample.actual_ms, &poster[0].rgba[..4]),
            (0, &RED[..])
        );
    }

    /// Delays are as players show them: a GIF frame under 20 ms for 100 ms,
    /// a frame of no delay in APNG for 100 ms; even delays give a frame
    /// rate; a single frame is a still image of no duration.
    #[test]
    fn delays_follow_how_players_show_them() {
        let short = gif(&[(RED, 10), (GREEN, 10)]);
        let (info, _, tolerance) = frames(&short, &sheet(2), later()).unwrap();
        assert_eq!(
            (info.duration_ms, tolerance, info.fps_milli),
            (200, 50, Some(10_000))
        );
        let one = gif(&[(BLUE, 500)]);
        let (info, stills, _) = frames(&one, &sheet(3), later()).unwrap();
        assert_eq!(info.duration_ms, 0);
        assert!(stills.iter().all(|still| still.sample.actual_ms == 0));
        assert_eq!(info.fps_milli, None);
        let animated = apng(&[(RED, 0), (GREEN, 250)]);
        let (info, stills, _) = frames(&animated, &sheet(2), later()).unwrap();
        assert_eq!((info.codec, info.duration_ms), (VideoCodec::Apng, 350));
        assert_eq!(&stills[1].rgba[..4], &GREEN[..]);
    }

    /// A frame is scaled with premultiplied alpha: what a transparent
    /// pixel's hidden color is changes nothing shown.
    #[test]
    fn hidden_colors_stay_hidden_when_frames_shrink() {
        let frame = |hidden: [u8; 3]| {
            let mut out = Vec::new();
            {
                let mut encoder = png::Encoder::new(&mut out, 4, 2);
                encoder.set_color(png::ColorType::Rgba);
                encoder.set_animated(2, 0).unwrap();
                let mut writer = encoder.write_header().unwrap();
                let pixel = |x: usize| {
                    if x.is_multiple_of(2) {
                        [0, 0, 255, 255]
                    } else {
                        [hidden[0], hidden[1], hidden[2], 0]
                    }
                };
                let image: Vec<u8> = (0..8).flat_map(|at| pixel(at % 4)).collect();
                for _ in 0..2 {
                    writer.set_frame_delay(100, 1000).unwrap();
                    writer.write_image_data(&image).unwrap();
                }
            }
            out
        };
        let poster = VideoStills {
            count: 1,
            max_edge: 2,
            start_s: 0.0,
            end_s: None,
            at_s: Some(0.0),
            layout: StillsLayout::Poster,
        };
        let (_, white, _) = frames(&frame([255, 255, 255]), &poster, later()).unwrap();
        let (_, red, _) = frames(&frame([255, 0, 0]), &poster, later()).unwrap();
        assert_eq!(white[0].rgba, red[0].rgba);
        assert!(
            white[0]
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| pixel[..3] == [0, 0, 255])
        );
    }

    /// An animated WebP plays like the others; a PNG that does not animate
    /// is no animation; the deadline holds.
    #[test]
    fn webp_plays_and_still_pngs_and_late_jobs_are_refused() {
        let webp = include_bytes!("../tests/fixtures/stills/anim.webp");
        let (info, stills, _) = frames(webp, &sheet(3), later()).unwrap();
        assert_eq!(
            (info.codec, info.duration_ms, info.width, info.height),
            (VideoCodec::WebP, 1000, 16, 12)
        );
        let colors: Vec<[u8; 4]> = stills
            .iter()
            .map(|still| still.rgba[..4].try_into().unwrap())
            .collect();
        // The decoder blends each frame onto the last, rounding a channel by
        // a step.
        for (color, want) in colors.iter().zip([RED, GREEN, BLUE]) {
            assert!(
                color
                    .iter()
                    .zip(want)
                    .all(|(got, want)| got.abs_diff(want) <= 2),
                "{color:?} for {want:?}"
            );
        }
        let mut still = Vec::new();
        image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(4, 4, Rgba(RED)))
            .write_to(&mut Cursor::new(&mut still), ImageFormat::Png)
            .unwrap();
        assert_eq!(
            frames(&still, &sheet(1), later()).unwrap_err(),
            FailureCode::UnsupportedMedia
        );
        let mut still_webp = Vec::new();
        image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(4, 4, Rgba(RED)))
            .write_to(&mut Cursor::new(&mut still_webp), ImageFormat::WebP)
            .unwrap();
        assert_eq!(
            frames(&still_webp, &sheet(1), later()).unwrap_err(),
            FailureCode::UnsupportedMedia
        );
        // Duration past MAX_VIDEO_DURATION_MS is refused right after Pass 1.
        let mut overlong = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut overlong, 1, 1);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_animated(484, 0).unwrap();
            let mut writer = encoder.write_header().unwrap();
            for _ in 0..484 {
                writer.set_frame_delay(u16::MAX, 1).unwrap();
                writer.write_image_data(&RED).unwrap();
            }
        }
        assert_eq!(
            frames(&overlong, &sheet(2), later()).unwrap_err(),
            FailureCode::RenderResource
        );
        let bytes = gif(&[(RED, 100), (GREEN, 100)]);
        assert_eq!(
            frames(&bytes, &sheet(2), Instant::now()).unwrap_err(),
            FailureCode::RenderTimeout
        );
        assert_eq!(
            frames(b"GIF89a broken", &sheet(1), later()).unwrap_err(),
            FailureCode::RenderParse
        );
    }
}
