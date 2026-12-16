//! Entry points for fuzzing what reads untrusted bytes here: the frames,
//! a playback session's stream, and a video's sniffed first bytes. Each
//! takes any bytes and must return without panicking, allocating past its
//! direction's budget, or reading past what it was given; a frame that
//! decodes must encode back to the same bytes and read the same from a
//! stream, and one read from a stream is what its own bytes decode to. The
//! fuzz targets (feature `fuzzing`) and the in-process sweeps below call the
//! same functions.

use std::io::Cursor;

use crate::wire::{self, Direction};

const DIRECTIONS: [Direction; 3] = [
    Direction::ExternalToParent,
    Direction::ParentToWorker,
    Direction::WorkerToParent,
];

/// Decode `data` past its first byte as a frame in the direction that byte
/// picks.
pub fn wire(data: &[u8]) {
    let Some((&pick, frame)) = data.split_first() else {
        return;
    };
    let direction = DIRECTIONS[usize::from(pick) % DIRECTIONS.len()];
    let report = wire::decode_with_stats(frame, direction);
    assert!(
        report.allocations.requested_bytes <= direction.max_decode_allocation_bytes(),
        "decoding held {} bytes",
        report.allocations.requested_bytes
    );
    let mut stream = Cursor::new(frame);
    let read = wire::read_frame(&mut stream, direction);
    if let Ok(decoded) = report.result {
        assert_eq!(
            wire::encode(&decoded, direction).ok().as_deref(),
            Some(frame),
            "a frame decoded that does not encode back"
        );
        assert_eq!(
            read.as_ref().ok(),
            Some(&Some(decoded)),
            "read and decoded apart"
        );
    }
    // A frame read from a stream is what its own bytes decode to; bytes past
    // it are the next frame's.
    if let Ok(Some(read)) = read {
        let consumed = &frame[..stream.position() as usize];
        assert_eq!(wire::decode(consumed, direction).ok(), Some(read));
    }
}

/// Read `data` past its first two bytes as a playback session's stream, at
/// the size those bytes give (each 1 to 256), until it ends or breaks.
pub fn session(data: &[u8]) {
    let [width, height, rest @ ..] = data else {
        return;
    };
    let (width, height) = (u32::from(*width) + 1, u32::from(*height) + 1);
    let mut reader = Cursor::new(rest);
    let mut pixels = Vec::new();
    for _ in 0..64 {
        let start = reader.position() as usize;
        let read = wire::read_session_frame(&mut reader, width, height, &mut pixels, 256);
        let consumed = &rest[start..reader.position() as usize];
        // What the session reader takes is what those bytes decode to.
        match read {
            Ok(Some(wire::SessionRead::Pixels { seq, pts_ms })) => {
                let decoded = wire::decode(consumed, Direction::WorkerToParent);
                let expected = crate::VideoFrame {
                    seq,
                    pts_ms,
                    width,
                    height,
                    rgba: pixels.clone(),
                };
                assert_eq!(decoded.ok(), Some(wire::Frame::VideoFrame(expected)));
            }
            Ok(Some(wire::SessionRead::Frame(frame))) => {
                assert_eq!(
                    wire::decode(consumed, Direction::WorkerToParent).ok(),
                    Some(*frame)
                );
            }
            Ok(None) | Err(_) => return,
        }
    }
}

/// Sniff `data` as a video's first bytes: as the whole file, as the start
/// of the longest one, and as the start of an empty one, which the bytes
/// contradict. The answer may differ with the length (an atom of size zero
/// runs to the end of the file), but none may panic or read past `data`.
pub fn sniff(data: &[u8]) {
    for size in [data.len() as u64, u64::MAX, 0] {
        let _ = crate::video::sniff_video_container(data, size);
        let _ = crate::video::still_image(data, size);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::Frame;
    use crate::{PlayState, VideoFrame};
    use kettle_test_support::mutate::{cases, save_seeds};

    fn hex(text: &str) -> Vec<u8> {
        let text = text.trim();
        (0..text.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap())
            .collect()
    }

    /// Try the golden frames in every direction and include encoded playback
    /// frames. Check allocation bounds and round-trip each accepted frame.
    #[test]
    fn mutated_frames_never_break_the_decoder() {
        let goldens = [
            include_str!("../tests/golden/hello.hex"),
            include_str!("../tests/golden/ready.hex"),
            include_str!("../tests/golden/external.hex"),
            include_str!("../tests/golden/job.hex"),
            include_str!("../tests/golden/rendered.hex"),
            include_str!("../tests/golden/animation.hex"),
            include_str!("../tests/golden/failure.hex"),
        ];
        let mut seeds: Vec<Vec<u8>> = Vec::new();
        for golden in goldens {
            for direction in 0..3u8 {
                let mut seed = vec![direction];
                seed.extend(hex(golden));
                seeds.push(seed);
            }
        }
        let frame = VideoFrame {
            seq: 3,
            pts_ms: 120,
            width: 2,
            height: 1,
            rgba: vec![1; 8],
        };
        #[cfg(windows)]
        let sample_path = std::path::Path::new(r"C:\tmp\a");
        #[cfg(not(windows))]
        let sample_path = std::path::Path::new("/tmp/a");
        let path_source = crate::Source::user_pull(
            crate::NativePath::from_path(sample_path).unwrap(),
            crate::GuiActionWitness::from_explicit_gui_action(),
        );
        let parent_frames = [
            Frame::PlayOpen(crate::PlayOpen {
                source: path_source.clone(),
                max_width: 2,
                max_height: 1,
                max_fps_milli: 30_000,
                start_ms: 0,
                audio: crate::AudioRequest::On,
            }),
            Frame::PlayCommand(crate::PlayCommand::Pause),
            Frame::Pcm(crate::pcm::Message::End {
                generation: 1,
                sequence: 0,
            }),
            Frame::FileFactsRequest(crate::FileFactsRequest {
                generation: 1,
                source: path_source,
            }),
        ];
        for frame in parent_frames {
            let mut seed = vec![1];
            seed.extend(wire::encode(&frame, Direction::ParentToWorker).unwrap());
            seeds.push(seed);
        }
        let worker_frames = [
            Frame::DetectedRendered {
                kind: crate::MediaKind::Raster,
                rendered: crate::Rendered {
                    width: 1,
                    height: 1,
                    rgba: vec![0; 4],
                    digest: crate::Digest {
                        sha256: [0; 32],
                        path_identity: None,
                    },
                    layout: crate::RenderLayout {
                        source_width: 1.0,
                        source_height: 1.0,
                        image_in_target: crate::Crop {
                            x: 0,
                            y: 0,
                            width: 1,
                            height: 1,
                        },
                        result_in_target: crate::Crop {
                            x: 0,
                            y: 0,
                            width: 1,
                            height: 1,
                        },
                    },
                    exact_source: None,
                    source_text: Vec::new(),
                    fence_sources: Vec::new(),
                    fence_count: 0,
                    fence_index: None,
                    uncovered_scripts: Vec::new(),
                    warnings: Vec::new(),
                    video: None,
                    page: None,
                    animation: Some(crate::Animation::Available),
                },
            },
            Frame::Opened(crate::Opened {
                info: crate::VideoInfo {
                    duration_ms: 1000,
                    width: 2,
                    height: 1,
                    rotation: 0,
                    codec: crate::VideoCodec::H264,
                    fps_milli: Some(30_000),
                    has_audio: true,
                    container: None,
                },
                width: 2,
                height: 1,
                fps_milli: 30_000,
                start_ms: 0,
                audio: crate::AudioStatus::Ready,
            }),
            Frame::VideoFrame(frame),
            Frame::PlayState(PlayState::Paused),
            Frame::AudioState(crate::AudioStatus::Unavailable),
            Frame::Pcm(crate::pcm::Message::Feedback(crate::pcm::Feedback {
                generation: 1,
                consumed: 1,
                played_frame: Some(480),
                age_us: 1000,
                done: false,
                failed: false,
            })),
            Frame::FileFactsReply(crate::FileFactsReply {
                generation: 1,
                identity: Some(crate::PathIdentity {
                    size: 42,
                    mtime_seconds: 1_700_000_000,
                    mtime_nanos: 0,
                    dev: 1,
                    ino: 2,
                }),
            }),
        ];
        for frame in worker_frames {
            let mut seed = vec![2];
            seed.extend(wire::encode(&frame, Direction::WorkerToParent).unwrap());
            seeds.push(seed);
        }
        let seeds: Vec<&[u8]> = seeds.iter().map(Vec::as_slice).collect();
        save_seeds("wire", &seeds);
        for mut case in cases(&seeds, 6000, 0x5eed_0001) {
            wire(&case);
            // The same case with its header's length fixed to what follows,
            // so mutations inside a frame reach the payload's parser.
            if case.len() > wire::HEADER_BYTES {
                let payload = (case.len() - 1 - wire::HEADER_BYTES) as u32;
                case[8..12].copy_from_slice(&payload.to_le_bytes());
                wire(&case);
            }
        }
    }

    /// A session's stream of frames, states and failures, mutated: every
    /// pixel read is the size asked, and nothing panics.
    #[test]
    fn mutated_session_streams_never_break_the_reader() {
        let mut stream = vec![1, 0];
        for seq in 0..3 {
            let frame = VideoFrame {
                seq,
                pts_ms: seq * 40,
                width: 2,
                height: 1,
                rgba: vec![seq as u8; 8],
            };
            stream.extend(
                wire::encode(&Frame::VideoFrame(frame), Direction::WorkerToParent).unwrap(),
            );
        }
        stream.extend(
            wire::encode(
                &Frame::PlayState(PlayState::Ended),
                Direction::WorkerToParent,
            )
            .unwrap(),
        );
        save_seeds("session", &[&stream]);
        for case in cases(&[&stream], 3000, 0x5eed_0002) {
            session(&case);
        }
    }

    /// Containers' first bytes, mutated: the sniff never panics, whatever
    /// length the file is said to have.
    #[test]
    fn mutated_prefixes_never_break_the_sniff() {
        use crate::video::{VideoContainer, sniff_video_container};

        let mp4: &[u8] = b"\x00\x00\x00\x18ftypisom\x00\x00\x02\x00isomiso2\x00\x00\x00\x08free";
        let webm: &[u8] = b"\x1a\x45\xdf\xa3\x8f\x42\x86\x81\x01\x42\xf7\x81\x01\x42\x82\x84webm";
        let avi: &[u8] = b"RIFF\x24\x00\x00\x00AVI LIST";
        // Three complete 188-byte MPEG-TS null packets.
        let mut ts = [[0xff; 188]; 3];
        for (index, packet) in ts.iter_mut().enumerate() {
            packet[..4].copy_from_slice(&[0x47, 0x1f, 0xff, 0x10 | index as u8]);
        }
        let seeds = [mp4, webm, avi, ts.as_flattened()];
        assert_eq!(
            seeds.map(|prefix| sniff_video_container(prefix, u64::MAX)),
            [
                Some(VideoContainer::IsoBmff),
                Some(VideoContainer::WebM),
                Some(VideoContainer::Avi),
                Some(VideoContainer::MpegTransportStream),
            ]
        );
        // An atom of size zero runs to the end of the file: a short file
        // holds the brand, a long one does not yet.
        sniff(b"\0\0\0\0ftypisom\0\0\0\0");
        save_seeds("sniff", &seeds);
        for case in cases(&seeds, 4000, 0x5eed_0003) {
            sniff(&case);
        }
    }
}
