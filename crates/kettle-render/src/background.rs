use super::{Arc, Config, Renderer, Result, bg_image};

/// Maximum automatic background retries for transient missing-file or
/// graphics-budget failures before waiting for an explicit config reload.
const MAX_BG_IMAGE_RETRIES: u8 = 2;

/// Next automatic retry delay for a failed background decode, or `None` when
/// the failure is permanent or retries are exhausted.
pub(crate) fn next_bg_image_retry_delay(
    error: Option<bg_image::BgImageError>,
    prev_retries: u8,
) -> Option<std::time::Duration> {
    if prev_retries >= MAX_BG_IMAGE_RETRIES {
        return None;
    }
    match error {
        // Temporary graphics-budget refusal (`None`) or a file that may still
        // be written in place (`NotFound`) gets bounded backoff retries.
        None | Some(bg_image::BgImageError::NotFound) => Some(std::time::Duration::from_secs(
            3 * u64::from(prev_retries + 1),
        )),
        Some(
            bg_image::BgImageError::UnsupportedFormat
            | bg_image::BgImageError::TooLarge
            | bg_image::BgImageError::DecodeFailed,
        ) => None,
    }
}

/// The decoded background-image, animated. A still image is one frame; an
/// animated GIF / APNG / animated WebP is many. `frames.is_empty()` encodes a
/// failed decode, carrying the typed error and retry counter.
pub(crate) struct BgImageAnim {
    /// The configured path this was decoded from (cache key part 1).
    pub(crate) path: String,
    /// The blur radius this was decoded with (cache key part 2).
    pub(crate) blur: u32,
    /// Arc-shared pixels keyed by identity in imgpipe's texture cache. A
    /// frame's texture lives while it is drawn, so each frame change uploads
    /// the frame shown next.
    pub(crate) frames: Vec<kettle_core::ImageData>,
    /// Whether every source texel in each parallel frame has alpha 255.
    /// Computed once when the decoded result enters the cache, not by scanning
    /// a 4K wallpaper again on every redraw.
    pub(crate) opaque_frames: Vec<bool>,
    /// Per-frame dwell time (ms), parallel to `frames`.
    pub(crate) gaps: Vec<u32>,
    /// Wall-clock origin for the playback loop (`bg_current_frame`).
    pub(crate) started: std::time::Instant,
    /// Failure reason when `frames.is_empty()`.
    pub(crate) error: Option<bg_image::BgImageError>,
    /// Automatic retries already attempted for this `(path, blur)` key.
    pub(crate) retries: u8,
}

/// One background-image decode request: the configured path plus the
/// resolved blur radius (0 when `background-blur` is off). Pure CPU input —
/// no GPU handles — so it's trivially `Send` across the worker thread
/// boundary, unlike `ScreenshotJob`.
pub(crate) struct BgImageJob {
    pub(crate) path: String,
    pub(crate) blur_radius: u32,
    pub(crate) generation: u64,
}

/// The decoded frames for a finished `BgImageJob`. Carries the request's key
/// back alongside the result so the render thread can tell a fresh result
/// from a stale one (the config may have moved on to a different image/blur
/// while this job was still decoding).
pub(crate) struct BgImageResult {
    pub(crate) path: String,
    pub(crate) blur_radius: u32,
    pub(crate) generation: u64,
    /// Empty when the decode failed (bad path, unsupported format, decode
    /// error), so `apply_bg_image_worker_result` caches the failed key and
    /// surfaces `error` to Settings without looping forever.
    pub(crate) frames: Vec<bg_image::BgFrame>,
    pub(crate) error: Option<bg_image::BgImageError>,
}

/// Lazy, single-consumer background-image decode worker. Mirrors
/// `ScreenshotWorker`'s shape (a `busy` flag guarding a capacity-1 job
/// channel) but adds a result channel: unlike a screenshot save, a finished
/// decode has to feed data back into `render_frame` rather than just log a
/// side effect.
pub(crate) struct BgImageWorker {
    pub(crate) sender: std::sync::mpsc::SyncSender<BgImageJob>,
    pub(crate) receiver: std::sync::mpsc::Receiver<BgImageResult>,
    pub(crate) busy: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

pub(crate) enum BgImageSubmitError {
    /// A different job is still decoding on the worker thread. The caller
    /// should just wait — `apply_bg_image_worker_result` will pick up the
    /// in-flight job's result once it lands, and `request_bg_image_reload`
    /// will resubmit for the (still-current) desired key on a later frame.
    Busy,
    /// The worker thread exited (e.g. panicked mid-decode). The caller
    /// drops the worker so the next reload attempt spawns a fresh one.
    Disconnected,
}

impl BgImageWorker {
    pub(crate) fn start(redraw: Option<Arc<dyn Fn() + Send + Sync>>) -> std::io::Result<Self> {
        let (sender, job_rx) = std::sync::mpsc::sync_channel::<BgImageJob>(1);
        let (result_tx, receiver) = std::sync::mpsc::channel::<BgImageResult>();
        let busy = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let worker_busy = busy.clone();
        std::thread::Builder::new()
            .name("kettle-bg-image".to_string())
            .spawn(move || {
                while let Ok(job) = job_rx.recv() {
                    let (frames, error) = match bg_image::decode_bg_image_frames_with_blur_result(
                        &job.path,
                        job.blur_radius,
                    ) {
                        Ok(frames) => (frames, None),
                        Err(err) => (Vec::new(), Some(err)),
                    };
                    let delivered = result_tx.send(BgImageResult {
                        path: job.path,
                        blur_radius: job.blur_radius,
                        generation: job.generation,
                        frames,
                        error,
                    });
                    worker_busy.store(false, std::sync::atomic::Ordering::Release);
                    if delivered.is_err() {
                        // The Renderer (and its `BgImageWorker`) was dropped —
                        // no one is left to hand results to.
                        break;
                    }
                    if let Some(redraw) = redraw.as_ref() {
                        redraw();
                    }
                }
            })
            .map_err(|error| {
                std::io::Error::new(
                    error.kind(),
                    format!("could not create background-image decode worker: {error}"),
                )
            })?;
        Ok(Self {
            sender,
            receiver,
            busy,
        })
    }

    pub(crate) fn try_submit(&self, job: BgImageJob) -> Result<(), BgImageSubmitError> {
        if self
            .busy
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
            )
            .is_err()
        {
            return Err(BgImageSubmitError::Busy);
        }
        match self.sender.try_send(job) {
            Ok(()) => Ok(()),
            Err(std::sync::mpsc::TrySendError::Full(_)) => {
                self.busy.store(false, std::sync::atomic::Ordering::Release);
                Err(BgImageSubmitError::Busy)
            }
            Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                self.busy.store(false, std::sync::atomic::Ordering::Release);
                Err(BgImageSubmitError::Disconnected)
            }
        }
    }

    /// Non-blocking: `None` when no decode has finished since the last poll.
    pub(crate) fn try_recv(&self) -> Option<BgImageResult> {
        self.receiver.try_recv().ok()
    }
}

/// The starfield shader's clock. `background-animation = off` freezes it on
/// its first frame, as the image path shows frame 0. Otherwise it runs, and a
/// repaint while animation is paused for focus shows the time-correct frame.
pub(crate) fn starfield_time(
    animation: kettle_config::BackgroundAnimation,
    elapsed: std::time::Duration,
) -> f32 {
    if animation == kettle_config::BackgroundAnimation::Off {
        0.0
    } else {
        // Keep sub-frame precision by discarding whole cycles before narrowing.
        (elapsed.as_secs_f64() % (1.0 / f64::from(crate::starfield::SPEED))) as f32
    }
}

/// The playback clock of an animated background that `started` then: how
/// far it has played, stopped at `held` while reduced motion holds it. A
/// background that starts while held (a wallpaper decoded since) shows its
/// first frame.
pub(crate) fn background_clock(
    held: Option<std::time::Instant>,
    started: std::time::Instant,
) -> std::time::Duration {
    held.unwrap_or_else(std::time::Instant::now)
        .saturating_duration_since(started)
}

/// The start of an animated background's clock once a hold from `held`
/// ends at `now`: moved on by the part of the hold the background lived
/// through, so it plays on from the frame it held. One that started during
/// the hold (a wallpaper decoded since) starts now, on its first frame.
pub(crate) fn resumed_clock(
    started: std::time::Instant,
    held: std::time::Instant,
    now: std::time::Instant,
) -> std::time::Instant {
    let paused = now.saturating_duration_since(held.max(started));
    started.checked_add(paused).unwrap_or(now)
}

fn admit_bg_frames(
    decoded: Vec<bg_image::BgFrame>,
    budget: &kettle_core::GraphicsBudget,
) -> (Vec<kettle_core::ImageData>, Vec<bool>, Vec<u32>) {
    let mut frames = Vec::with_capacity(decoded.len());
    let mut opaque_frames = Vec::with_capacity(decoded.len());
    let mut gaps = Vec::with_capacity(decoded.len());
    for frame in decoded {
        let opaque = frame
            .image
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| pixel[3] == 255);
        if let Some(image) = kettle_core::ImageData::new_with_budget(
            frame.image.width,
            frame.image.height,
            frame.image.rgba,
            budget,
        ) {
            frames.push(image);
            opaque_frames.push(opaque);
            gaps.push(frame.gap_ms);
        } else {
            frames.clear();
            opaque_frames.clear();
            gaps.clear();
            break;
        }
    }
    (frames, opaque_frames, gaps)
}

fn bg_image_retry_deadline(
    retry_at: Option<std::time::Instant>,
    decode_pending: bool,
) -> Option<std::time::Instant> {
    if decode_pending { None } else { retry_at }
}

impl Renderer {
    /// Repaint cap for the procedural starfield (`background-type = starfield`).
    /// The drift is slow, so a low rate keeps idle CPU near today's level while
    /// the steps stay imperceptible; the shader's `time` is continuous either
    /// way. A synthetic frame index (`elapsed / 100 ms`) lets the starfield
    /// reuse the GIF's edge-trigger + wake machinery unchanged.
    const STARFIELD_FPS: u64 = 10;

    /// `reduce-motion` for animated backgrounds, which the event loop sets
    /// before it schedules or draws a frame. Held back, the starfield and an
    /// animated image keep the frame they showed at `now` and ask for no
    /// frames; allowed again, they play on from that frame, and an image
    /// decoded during the hold starts on its first.
    pub fn set_background_motion(&mut self, allowed: bool, now: std::time::Instant) {
        match (allowed, self.background_held) {
            (false, None) => self.background_held = Some(now),
            (true, Some(held)) => {
                self.background_held = None;
                self.starfield_started = resumed_clock(self.starfield_started, held, now);
                if let Some(cache) = self.bg_image_cache.as_mut() {
                    cache.started = resumed_clock(cache.started, held, now);
                }
            }
            _ => {}
        }
    }

    /// Whether the selected background should advance proactively. Reduced
    /// motion stops it, and focus gates `when-focused`; the event loop
    /// separately suppresses hidden-window wakes. Other repaints still select
    /// the time-correct frame, which reduced motion holds still.
    pub fn background_is_animating(&self, cfg: &Config, window_focused: bool) -> bool {
        use kettle_config::BackgroundType;
        if self.background_held.is_some() {
            return false;
        }
        // Shared focus/Off gate.
        let enabled = match cfg.background_animation {
            kettle_config::BackgroundAnimation::Off => false,
            kettle_config::BackgroundAnimation::Always => true,
            kettle_config::BackgroundAnimation::WhenFocused => window_focused,
        };
        if !enabled {
            return false;
        }
        match cfg.background_type {
            // Procedural — always advancing while enabled (no frame cache).
            BackgroundType::Starfield => true,
            // Decoded — only a genuinely multi-frame image animates.
            BackgroundType::Image => self
                .bg_image_cache
                .as_ref()
                .is_some_and(|c| c.frames.len() > 1),
            BackgroundType::Solid | BackgroundType::Transparent => false,
        }
    }

    /// Synthetic frame period (ms) for the starfield's fps cap.
    fn starfield_frame_ms() -> u128 {
        (1000 / Self::STARFIELD_FPS) as u128
    }

    /// Milliseconds until the animated background's displayed frame next
    /// changes. The event loop uses this as the bg-animation wake interval.
    /// Waking at the actual frame boundary caps repaints at the GIF's own fps,
    /// where a fixed 30 fps tick would repaint the SAME frame ~22×/s for a
    /// typical 8 fps GIF (wasted full-surface `present()`s). `None` when the
    /// background isn't animating. Floored at 16 ms so a degenerate fast GIF
    /// can't drive the loop past ~60 fps.
    pub fn bg_anim_interval_ms(&self, cfg: &Config, window_focused: bool) -> Option<u64> {
        if !self.background_is_animating(cfg, window_focused) {
            return None;
        }
        if matches!(
            cfg.background_type,
            kettle_config::BackgroundType::Starfield
        ) {
            // Wake at the next fps-cap boundary.
            let frame = Self::starfield_frame_ms();
            let into =
                background_clock(self.background_held, self.starfield_started).as_millis() % frame;
            return Some(((frame - into) as u64).max(16));
        }
        let c = self.bg_image_cache.as_ref()?;
        bg_image::bg_next_frame_ms(
            &c.gaps,
            background_clock(self.background_held, c.started).as_millis(),
        )
    }

    /// The animated background's currently-displayed frame index, or `None`
    /// when it isn't animating. The event loop compares this against the
    /// last-painted index and requests a redraw ONLY when it changes (an
    /// edge-trigger, like the cursor blink). Calling `request_redraw` on every
    /// `about_to_wait` while the bg animates would make winit redraw
    /// continuously (vsync-bound) instead of at the GIF's fps, which keeps
    /// animated-idle CPU high.
    pub fn bg_current_frame_index(&self, cfg: &Config, window_focused: bool) -> Option<usize> {
        if !self.background_is_animating(cfg, window_focused) {
            return None;
        }
        if matches!(
            cfg.background_type,
            kettle_config::BackgroundType::Starfield
        ) {
            // Quantize continuous time to the fps cap so the edge-trigger fires
            // once per displayed step.
            let frame = Self::starfield_frame_ms();
            return Some(
                (background_clock(self.background_held, self.starfield_started).as_millis() / frame)
                    as usize,
            );
        }
        let c = self.bg_image_cache.as_ref()?;
        if c.frames.len() <= 1 {
            return None;
        }
        Some(bg_image::bg_current_frame(
            &c.gaps,
            background_clock(self.background_held, c.started).as_millis(),
        ))
    }

    /// Next failed-background retry wake, suppressed while a decode is in flight.
    pub fn background_retry_deadline(&self) -> Option<std::time::Instant> {
        bg_image_retry_deadline(self.bg_image_retry_at, self.bg_image_pending.is_some())
    }

    /// The cached decode error for `path`, when loading that background image
    /// failed.
    pub fn bg_image_error(&self, path: &str) -> Option<bg_image::BgImageError> {
        self.bg_image_cache
            .as_ref()
            .filter(|c| c.path == path && c.frames.is_empty())
            .and_then(|c| c.error)
    }

    /// Clear cached background frames/errors so the next frame reloads from
    /// disk (for example after an explicit config reload or file re-selection).
    pub fn invalidate_bg_image_cache(&mut self) {
        self.bg_image_cache = None;
        self.bg_image_retry_at = None;
        self.bg_image_pending = None;
        self.bg_image_generation = self.bg_image_generation.wrapping_add(1);
    }

    /// Apply any completed background-image decode matching `cfg` so callers
    /// such as Settings projection see permanent decode errors immediately on
    /// the worker-triggered redraw.
    pub fn poll_bg_image_result(&mut self, cfg: &Config) {
        if matches!(cfg.background_type, kettle_config::BackgroundType::Image)
            && !cfg.background_image.is_empty()
        {
            let blur_radius = if cfg.background_blur { 8 } else { 0 };
            self.apply_bg_image_worker_result(&cfg.background_image, blur_radius);
        }
    }

    /// Install the owning window's redraw callback before its first frame.
    pub fn ensure_background_redraw(&mut self, redraw: impl Fn() + Send + Sync + 'static) {
        if self.bg_image_redraw.is_none() {
            self.bg_image_redraw = Some(Arc::new(redraw));
        }
    }

    /// (Re)submit a background-image decode to `bg_image_worker`, starting
    /// the worker thread on first use. A no-op when a job for this exact
    /// `(path, blur_radius)` key is already in flight, so a `need_reload ==
    /// true` frame that fires every frame while the decode is still running
    /// (a large/animated wallpaper can take well over one frame at 60 fps)
    /// doesn't flood the worker's capacity-1 job channel with redundant work.
    pub(crate) fn request_bg_image_reload(&mut self, path: &str, blur_radius: u32) {
        if self
            .bg_image_pending
            .as_ref()
            .is_some_and(|(p, b, _)| p == path && *b == blur_radius)
        {
            return;
        }
        if self.bg_image_worker.is_none() {
            match BgImageWorker::start(self.bg_image_redraw.clone()) {
                Ok(worker) => self.bg_image_worker = Some(worker),
                Err(error) => {
                    self.bg_image_retry_at =
                        Some(std::time::Instant::now() + std::time::Duration::from_secs(3));
                    log::warn!("could not start background-image decode worker: {error}");
                    return;
                }
            }
        }
        let Some(worker) = self.bg_image_worker.as_ref() else {
            return;
        };
        let generation = self.bg_image_generation.wrapping_add(1);
        match worker.try_submit(BgImageJob {
            path: path.to_string(),
            blur_radius,
            generation,
        }) {
            Ok(()) => {
                self.bg_image_generation = generation;
                self.bg_image_pending = Some((path.to_string(), blur_radius, generation));
            }
            Err(BgImageSubmitError::Busy) => {
                // A different job is still decoding (shouldn't normally
                // happen given the key check above, but config could churn
                // faster than the worker drains) — this frame keeps showing
                // the previous wallpaper (or none); retried next frame.
            }
            Err(BgImageSubmitError::Disconnected) => {
                // Worker thread exited — drop it so the NEXT reload attempt
                // spawns a fresh one instead of submitting into a dead
                // channel every frame.
                self.bg_image_worker = None;
                self.bg_image_retry_at =
                    Some(std::time::Instant::now() + std::time::Duration::from_secs(3));
            }
        }
    }

    /// Drain finished decodes, installing only the pending job whose key also
    /// matches the current configuration. Clear a completed pending job even
    /// when its result is obsolete, so the same key can be requested again.
    pub(crate) fn apply_bg_image_worker_result(&mut self, path: &str, blur_radius: u32) {
        let Some(worker) = self.bg_image_worker.as_ref() else {
            return;
        };
        while let Some(result) = worker.try_recv() {
            let is_pending = self.bg_image_pending.as_ref().is_some_and(|(p, b, g)| {
                *p == result.path && *b == result.blur_radius && *g == result.generation
            });
            if !is_pending {
                continue;
            }
            self.bg_image_pending = None;
            if result.path != path || result.blur_radius != blur_radius {
                continue;
            }
            let prev_retries = self
                .bg_image_cache
                .as_ref()
                .filter(|c| c.path == result.path && c.blur == result.blur_radius)
                .map_or(0, |c| c.retries);
            self.bg_image_cache = None;
            let (frames, opaque_frames, gaps) =
                admit_bg_frames(result.frames, &self.graphics_budget);
            // On failure, schedule at most `MAX_BG_IMAGE_RETRIES` bounded
            // retries for transient causes (`NotFound` / temporary budget
            // pressure); permanent decode/format/size errors stop retrying
            // until the setting changes or config reloads.
            let (error, retries, retry_at) = if frames.is_empty() {
                let delay = next_bg_image_retry_delay(result.error, prev_retries);
                let retries = if delay.is_some() {
                    prev_retries.saturating_add(1)
                } else {
                    MAX_BG_IMAGE_RETRIES
                };
                (
                    Some(result.error.unwrap_or(bg_image::BgImageError::TooLarge)),
                    retries,
                    delay.map(|d| std::time::Instant::now() + d),
                )
            } else {
                (None, 0, None)
            };
            self.bg_image_retry_at = retry_at;
            self.bg_image_cache = Some(BgImageAnim {
                path: result.path,
                blur: result.blur_radius,
                frames,
                opaque_frames,
                gaps,
                started: std::time::Instant::now(),
                error,
                retries,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result() -> BgImageResult {
        BgImageResult {
            path: "wallpaper".into(),
            blur_radius: 0,
            generation: 1,
            frames: [40, 80]
                .into_iter()
                .map(|gap_ms| bg_image::BgFrame {
                    image: bg_image::BgImage {
                        width: 1,
                        height: 1,
                        rgba: vec![255; 4],
                    },
                    gap_ms,
                })
                .collect(),
            error: None,
        }
    }

    #[test]
    fn failed_background_decode_schedules_recovery_without_animation() {
        use std::time::{Duration, Instant};
        let dir = kettle_test_support::private_tempdir("kettle-bg-retry-");
        let path = dir.path().join("wallpaper.png");
        let (redraw_tx, redraw_rx) = std::sync::mpsc::channel();
        let worker = BgImageWorker::start(Some(Arc::new(move || {
            let _ = redraw_tx.send(());
        })))
        .unwrap();
        let job = || BgImageJob {
            path: path.to_string_lossy().into_owned(),
            blur_radius: 0,
            generation: 1,
        };
        assert!(worker.try_submit(job()).is_ok());
        redraw_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(worker.try_recv().unwrap().frames.is_empty());
        let now = Instant::now();
        let retry_at = now + Duration::from_secs(3);
        let wake = bg_image_retry_deadline(Some(retry_at), false)
            .expect("failed background decode did not schedule a retry wake");
        assert_eq!(wake.duration_since(now), Duration::from_secs(3));
        assert!(bg_image_retry_deadline(Some(retry_at), true).is_none());
        assert!(bg_image_retry_deadline(None, false).is_none());
        image::RgbaImage::from_pixel(1, 1, image::Rgba([1, 2, 3, 255]))
            .save(&path)
            .unwrap();
        assert!(worker.try_submit(job()).is_ok());
        redraw_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(worker.try_recv().unwrap().frames.len(), 1);
    }

    #[test]
    fn animation_admission_retries_all_frames_after_temporary_pressure() {
        let budget = kettle_core::GraphicsBudget::default();
        let pressure = budget
            .reserve_retained_cpu(budget.limits().retained_bytes - 4)
            .unwrap();
        let refused = admit_bg_frames(result().frames, &budget);
        assert!(
            refused.0.is_empty(),
            "partial animation must remain a failed cache entry"
        );
        drop(refused);
        drop(pressure);
        let admitted = admit_bg_frames(result().frames, &budget);
        assert_eq!(admitted.0.len(), 2);
        assert_eq!(admitted.2, [40, 80]);
    }

    #[test]
    fn retry_policy_bounds_transient_failures_and_stops_permanent_ones() {
        use bg_image::BgImageError;
        use std::time::Duration;

        assert_eq!(
            next_bg_image_retry_delay(Some(BgImageError::NotFound), 0),
            Some(Duration::from_secs(3))
        );
        assert_eq!(
            next_bg_image_retry_delay(Some(BgImageError::NotFound), 1),
            Some(Duration::from_secs(6))
        );
        assert_eq!(
            next_bg_image_retry_delay(Some(BgImageError::NotFound), 2),
            None
        );
        for err in [
            BgImageError::UnsupportedFormat,
            BgImageError::TooLarge,
            BgImageError::DecodeFailed,
        ] {
            assert_eq!(next_bg_image_retry_delay(Some(err), 0), None);
        }
        assert_eq!(
            next_bg_image_retry_delay(None, 0),
            Some(Duration::from_secs(3))
        );
    }
}
