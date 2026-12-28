//! Frames rendered through the live frame path with no window.
//!
//! [`Renderer::headless_for_tests`] draws into the offscreen capture target,
//! so these tests see exactly what `kettle ctl screenshot` sees: real panes
//! from a real `Term`, through `build_pane`, the uploads and
//! `encode_scene_pass`.

use crate::gpu_tests::{gpu_test_config, gpu_test_guard};
use crate::visual_parity_tests::parity_scene;
use crate::*;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::Config as TermConfig;
use alacritty_terminal::vte::ansi::Processor;
use kettle_core::EventProxy;

struct Size {
    cols: usize,
    rows: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

/// A terminal that has been fed `bytes`, and its snapshot.
pub(crate) fn snapshot_of(cols: usize, rows: usize, bytes: &[u8]) -> PaneSnapshot {
    let (tx, _rx) = crossbeam_channel::unbounded();
    let proxy = EventProxy::new(tx, std::sync::Arc::new(|| {}));
    let mut term =
        alacritty_terminal::Term::new(TermConfig::default(), &Size { cols, rows }, proxy);
    Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new().advance(&mut term, bytes);
    let mut snap = PaneSnapshot::default();
    snap.capture(&term);
    snap
}

/// One focused pane filling the whole target.
pub(crate) fn pane<'a>(snap: &'a PaneSnapshot, width: u32, height: u32) -> PaneView<'a> {
    PaneView {
        id: 1,
        rect: (0.0, 0.0, width as f32, height as f32),
        terminal: (0.0, 0.0, width as f32, height as f32),
        titlebar: None,
        snap,
        inline_cards: None,
        tr: kettle_i18n::Translator::default(),
        focused: true,
        images: &[],
        title: "",
        title_prefix: "",
        title_path: None,
        size_cols: 0,
        size_rows: 0,
        bell: false,
        bell_flash: 0.0,
        group_name: None,
        broadcast: crate::PaneBroadcast::Off,
    }
}

/// Render one frame of `panes` with `overlay` and return the pixels the
/// offscreen capture wrote.
pub(crate) fn capture(
    renderer: &mut Renderer,
    cfg: &Config,
    panes: &[PaneView<'_>],
    overlay: &Overlay,
) -> image::RgbaImage {
    capture_with_tabs(renderer, cfg, panes, overlay, &TabBar::hidden())
}

pub(crate) fn capture_with_tabs(
    renderer: &mut Renderer,
    cfg: &Config,
    panes: &[PaneView<'_>],
    overlay: &Overlay,
    tabs: &TabBar,
) -> image::RgbaImage {
    // The capture goes through the process-wide persistence pool.
    let _pool = crate::live_screenshot_tests::shared_persistence_pool_guard();
    let dir = kettle_test_support::private_tempdir("kettle-headless-");
    let out = dir.path().join("frame.png");
    let (tx, rx) = std::sync::mpsc::channel();
    renderer
        .set_pending_screenshot(ScreenshotRequest {
            out_path: out.clone(),
            output_policy: ScreenshotOutputPolicy::UserSelected,
            crop: None,
            completion: Some(tx),
            cancellation: None,
            recovery_wake: None,
        })
        .unwrap_or_else(|_| panic!("a capture was already pending"));
    let outcome = renderer
        .render_frame_with_status_and_pre_present(
            panes,
            tabs,
            cfg,
            overlay,
            &StatusBar::hidden(),
            || {},
        )
        .expect("headless frame renders");
    // With no swapchain, the capture is the frame.
    assert!(matches!(outcome, FrameOutcome::Occluded));
    let written = rx
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("the capture completes")
        .expect("the capture succeeds");
    let pixels = image::open(written)
        .expect("the capture is a PNG")
        .to_rgba8();
    crate::visual_parity_tests::observe(renderer.backend(), &pixels);
    pixels
}

/// The overlay of a focused window with the cursor in the given blink phase.
pub(crate) fn focused(cursor_visible: bool) -> Overlay {
    Overlay {
        window_focused: true,
        cursor_visible,
        ..Overlay::default()
    }
}

/// Pixels painted exactly the cursor's block colour.
pub(crate) fn cursor_pixels(frame: &image::RgbaImage, cfg: &Config, snap: &PaneSnapshot) -> usize {
    let cursor = crate::color::cursor_block_color(&cfg.theme, &snap.colors);
    frame
        .pixels()
        .filter(|p| (p[0], p[1], p[2]) == (cursor.r, cursor.g, cursor.b))
        .count()
}

/// Distinct colours inside `rect` (x, y, width, height in frame pixels). A
/// painted label or glyph adds edge colours to its uniform background.
pub(crate) fn distinct_colors(frame: &image::RgbaImage, rect: [f32; 4]) -> usize {
    let x0 = rect[0].max(0.0) as u32;
    let y0 = rect[1].max(0.0) as u32;
    let x1 = ((rect[0] + rect[2]).max(0.0) as u32).min(frame.width());
    let y1 = ((rect[1] + rect[3]).max(0.0) as u32).min(frame.height());
    let mut colors = std::collections::HashSet::new();
    for y in y0..y1 {
        for x in x0..x1 {
            let p = frame.get_pixel(x, y);
            colors.insert((p[0], p[1], p[2]));
        }
    }
    colors.len()
}

/// The rects of this frame's card labels of `kind`.
fn label_rects(renderer: &Renderer, kind: crate::card_scene::CardLabelKind) -> Vec<[f32; 4]> {
    renderer
        .card_scene
        .labels
        .iter()
        .filter(|label| label.kind == kind)
        .map(|label| label.rect)
        .collect()
}

/// A headless renderer and its config, or `None` on a host with no GPU.
/// A GPU test found no adapter on this host: skipped, saying so, unless
/// `KETTLE_REQUIRE_GPU` is set, which makes it a failure, as
/// `KETTLE_REQUIRE_AUDIO` does for the sound tests. Set it where a GPU, or a
/// software one such as lavapipe or WARP, is known to be present.
pub(crate) fn no_gpu_adapter() {
    no_gpu_adapter_where(std::env::var_os("KETTLE_REQUIRE_GPU").is_some());
}

fn no_gpu_adapter_where(required: bool) {
    assert!(
        !required,
        "no GPU adapter on this host, and KETTLE_REQUIRE_GPU is set"
    );
    eprintln!("no GPU adapter on this host; skipped");
}

/// With `KETTLE_REQUIRE_GPU` set a missing adapter fails the test.
#[test]
#[should_panic(expected = "KETTLE_REQUIRE_GPU is set")]
fn a_missing_adapter_fails_where_a_gpu_is_required() {
    no_gpu_adapter_where(true);
}

/// Without it the test is skipped.
#[test]
fn a_missing_adapter_is_skipped_where_none_is_required() {
    no_gpu_adapter_where(false);
}

pub(crate) fn renderer(width: u32, height: u32) -> Option<(Renderer, Config)> {
    let cfg = gpu_test_config();
    let renderer = crate::visual_parity_tests::renderer(&cfg, width, height)
        .expect("headless renderer builds")?;
    Some((renderer, cfg))
}

parity_scene! {
fn returning_to_cached_wallpaper_rejects_an_obsolete_decode() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(32, 32) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    cfg.background_type = kettle_config::BackgroundType::Image;
    cfg.background_image = "A".into();
    cfg.background_blur = false;
    cfg.background_animation = kettle_config::BackgroundAnimation::Off;
    let image = kettle_core::ImageData::new(1, 1, vec![255; 4]).unwrap();
    let key = image.allocation_key();
    renderer.bg_image_cache = Some(BgImageAnim {
        path: "A".into(),
        blur: 0,
        frames: vec![image],
        opaque_frames: vec![true],
        gaps: vec![0],
        started: std::time::Instant::now(),
        error: None,
        retries: 0,
    });
    let (sender, _jobs) = std::sync::mpsc::sync_channel(1);
    let (results, receiver) = std::sync::mpsc::channel();
    renderer.bg_image_worker = Some(BgImageWorker {
        sender,
        receiver,
        busy: Arc::new(std::sync::atomic::AtomicBool::new(true)),
    });
    renderer.bg_image_pending = Some(("B".into(), 0, 1));
    assert!(
        results
            .send(BgImageResult {
                path: "B".into(),
                blur_radius: 0,
                generation: 1,
                frames: vec![BgFrame {
                    image: BgImage {
                        width: 1,
                        height: 1,
                        rgba: vec![0, 0, 0, 255],
                    },
                    gap_ms: 0,
                }],
                error: None,
            })
            .is_ok()
    );
    capture(&mut renderer, &cfg, &[], &focused(false));
    let cache = renderer.bg_image_cache.as_ref().unwrap();
    assert_eq!(cache.path, "A");
    assert_eq!(cache.frames[0].allocation_key(), key);
    assert!(renderer.bg_image_pending.is_none());
}
}

parity_scene! {
fn bold_palette_resolution_honors_osc_overrides_and_preserves_truecolor() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(320, 120) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    cfg.bold_is_bright = true;
    cfg.minimum_contrast = 1.0;
    cfg.theme.palette[1] = Rgb::new(210, 20, 30);
    cfg.theme.palette[9] = Rgb::new(20, 210, 30);
    let low = snapshot_of(20, 4, b"\x1b]4;9;rgb:12/34/56\x07\x1b[1;31mA");
    let bright = snapshot_of(20, 4, b"\x1b]4;9;rgb:12/34/56\x07\x1b[1;91mA");
    let expected = capture(
        &mut renderer,
        &cfg,
        &[pane(&bright, 320, 120)],
        &focused(false),
    );
    let actual = capture(
        &mut renderer,
        &cfg,
        &[pane(&low, 320, 120)],
        &focused(false),
    );
    assert_eq!(
        actual, expected,
        "bold red must resolve the overridden bright slot"
    );

    let rgb = cfg.theme.palette[1];
    let text = format!("\x1b[1;38;2;{};{};{}mA", rgb.r, rgb.g, rgb.b);
    let snap = snapshot_of(20, 4, text.as_bytes());
    cfg.bold_is_bright = false;
    let expected = capture(
        &mut renderer,
        &cfg,
        &[pane(&snap, 320, 120)],
        &focused(false),
    );
    cfg.bold_is_bright = true;
    let actual = capture(
        &mut renderer,
        &cfg,
        &[pane(&snap, 320, 120)],
        &focused(false),
    );
    assert_eq!(actual, expected, "bold must preserve explicit RGB colors");
}
}

parity_scene! {
fn a_headless_frame_draws_a_real_pane() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(320, 120) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    let snap = snapshot_of(20, 4, b"hello");
    let overlay = focused(true);
    let frame = capture(&mut renderer, &cfg, &[pane(&snap, 320, 120)], &overlay);
    assert_eq!(frame.dimensions(), (320, 120));
    let bg = cfg.theme.background;
    let ink = frame
        .pixels()
        .filter(|p| (p[0] as i16 - bg.r as i16).abs() + (p[1] as i16 - bg.g as i16).abs() > 60)
        .count();
    assert!(
        ink > 100,
        "expected text and cursor ink, found {ink} pixels"
    );
    // The block cursor after "hello" is a solid cell of the cursor colour.
    assert!(
        cursor_pixels(&frame, &cfg, &snap) > 100,
        "the block cursor is drawn"
    );
    if renderer.backend() == RendererBackend::Gpu
        && let Ok(dir) = std::env::var("KETTLE_HEADLESS_DUMP")
    {
        frame
            .save(std::path::Path::new(&dir).join("headless.png"))
            .expect("dump");
    }
}
}

parity_scene! {
/// Quad layers share blending and replacing pipelines. Image layers, including
/// the lazily admitted card poster, share one pipeline.
fn a_renderer_compiles_each_distinct_pipeline_once() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(1200, 400) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    assert!(
        renderer.card_posters.is_none(),
        "text-only startup allocates no preview layer"
    );
    let (mut cards, snap, nonce) = crate::inline_cards::tests::fixture();
    let poster = kettle_core::ImageData::new_with_budget(
        2,
        1,
        vec![250, 20, 60, 255, 250, 20, 60, 255],
        &kettle_core::GraphicsBudget::previews(),
    );
    cards.set_poster(nonce, poster.as_ref());
    let mut view = pane(&snap, 1200, 400);
    view.inline_cards = Some(&cards);
    let pane_id = view.id;
    capture(&mut renderer, &cfg, &[view], &focused(false));
    let painted: Vec<_> = renderer
        .painted_cards()
        .iter()
        .map(|card| (card.pane, card.nonce))
        .collect();
    assert_eq!(
        painted,
        [(pane_id, nonce)],
        "the frame reports the card it accepted"
    );
    // A press inside the card's drawn rectangle is the card's.
    let card = renderer.painted_cards()[0];
    let [x, y, width, height] = card.rect;
    assert!(width > 0.0 && height > 0.0);
    assert_eq!(
        renderer.card_at(x + width / 2.0, y + height / 2.0),
        Some(card)
    );
    assert_eq!(renderer.card_at(x - 1.0, y), None);
    if renderer.backend() == RendererBackend::Cpu {
        return;
    }
    let replacing = [&renderer.pane_bases];
    let blending = [
        &renderer.quads,
        &renderer.overlay_quads,
        &renderer.menu_quads,
        &renderer.card_base,
        &renderer.card_decoration,
        &renderer.card_cursors,
    ];
    let mut quads: Vec<&wgpu::RenderPipeline> = replacing
        .iter()
        .chain(&blending)
        .map(|layer| layer.gpu().expect("a GPU layer").pipeline())
        .collect();
    quads.sort();
    quads.dedup();
    assert_eq!(quads.len(), 2, "all quad layers share two blend modes");
    assert!(
        blending
            .iter()
            .all(|layer| layer.gpu().map(|l| l.pipeline())
                == blending[0].gpu().map(|l| l.pipeline()))
    );
    let image_layers = [
        &renderer.imgs,
        renderer
            .card_posters
            .as_ref()
            .expect("actual poster creates its layer"),
        &renderer.media_receipt_img,
        &renderer.bg_imgs,
    ];
    let mut images: Vec<&wgpu::RenderPipeline> = image_layers
        .iter()
        .map(|layer| layer.gpu().expect("a GPU layer").pipeline())
        .collect();
    images.sort();
    images.dedup();
    assert_eq!(images.len(), 1, "all image layers share one pipeline");
    crate::gpu_tests::assert_shared_quad_pixels_match_standalone();
}
}

/// The quad instance bytes the last frame uploaded.
fn uploaded_quads(renderer: &Renderer) -> Vec<u8> {
    bytemuck::cast_slice(&renderer.quad_scratch).to_vec()
}

parity_scene! {
/// A blink only changes what is drawn: the same quads are uploaded in both
/// phases and no text is prepared again, so a blinking window does no upload
/// or shaping work.
fn a_blink_changes_no_uploaded_quads_and_prepares_no_text() {
    let _serialized = gpu_test_guard();
    for allow_mapping in [true, false] {
        let cfg = gpu_test_config();
        let Some(mut renderer) =
            crate::visual_parity_tests::renderer_with_mapping(&cfg, 320, 120, 1.0, false, allow_mapping)
                .expect("headless renderer builds")
        else {
            eprintln!("no GPU adapter on this host; skipped");
            return;
        };
        if !allow_mapping && renderer.backend() == RendererBackend::Gpu {
            assert!(
                !renderer.gpu().mapped_uploads(),
                "the forced queue device has no mapped uploads"
            );
        }
        let snap = snapshot_of(20, 4, b"hello");
        let panes = [pane(&snap, 320, 120)];
        let on = capture(&mut renderer, &cfg, &panes, &focused(true));
        let quads_on = uploaded_quads(&renderer);
        let prepares = renderer.text_prepares;
        let uploads = renderer.render_uploads();
        let off = capture(&mut renderer, &cfg, &panes, &focused(false));
        assert_eq!(
            uploaded_quads(&renderer),
            quads_on,
            "a blink must not change the uploaded quads"
        );
        let after = renderer.render_uploads();
        assert_eq!(
            (
                after.buffer_writes,
                after.texture_writes,
                after.mapped_writes
            ),
            (
                uploads.buffer_writes,
                uploads.texture_writes,
                uploads.mapped_writes
            ),
            "a blink writes nothing to the GPU: one write keeps Apple's blit pool resident"
        );
        assert_eq!(
            renderer.text_prepares, prepares,
            "a blink must not prepare text"
        );
        assert!(
            cursor_pixels(&on, &cfg, &snap) > cursor_pixels(&off, &cfg, &snap) + 100,
            "the on phase shows the block and the off phase hides it"
        );
        let back_on = capture(&mut renderer, &cfg, &panes, &focused(true));
        assert_eq!(back_on, on, "the next on phase is the first one again");
        assert_eq!(renderer.text_prepares, prepares);
    }
}
}

parity_scene! {
/// A frame whose content did not change writes nothing to the GPU, and one
/// whose content did writes only what changed.
fn a_steady_frame_writes_nothing_and_a_change_writes_only_the_difference() {
    let _serialized = gpu_test_guard();
    for allow_mapping in [true, false] {
        let cfg = gpu_test_config();
        let Some(mut renderer) =
            crate::visual_parity_tests::renderer_with_mapping(&cfg, 320, 120, 1.0, false, allow_mapping)
                .expect("headless renderer builds")
        else {
            eprintln!("no GPU adapter on this host; skipped");
            return;
        };
        if !allow_mapping && renderer.backend() == RendererBackend::Gpu {
            assert!(
                !renderer.gpu().mapped_uploads(),
                "the forced queue device has no mapped uploads"
            );
        }
        let snap = snapshot_of(20, 4, b"hello");
        let panes = [pane(&snap, 320, 120)];
        capture(&mut renderer, &cfg, &panes, &focused(true));
        let first = renderer.render_uploads();
        if renderer.backend() == RendererBackend::Gpu {
            assert!(first.buffer_writes > 0, "the first frame uploads everything");
        }
        capture(&mut renderer, &cfg, &panes, &focused(true));
        let steady = renderer.render_uploads();
        assert_eq!(
            (
                steady.buffer_writes,
                steady.buffer_bytes,
                steady.texture_writes,
                steady.mapped_writes
            ),
            (
                first.buffer_writes,
                first.buffer_bytes,
                first.texture_writes,
                first.mapped_writes
            ),
            "an unchanged frame writes nothing"
        );
        if renderer.backend() == RendererBackend::Gpu {
            assert!(steady.skipped_writes > first.skipped_writes);
        }
        assert_eq!(steady.text_prepares, first.text_prepares);

        let changed = snapshot_of(20, 4, b"hellp");
        let panes = [pane(&changed, 320, 120)];
        capture(&mut renderer, &cfg, &panes, &focused(true));
        if renderer.backend() == RendererBackend::Cpu {
            continue;
        }
        let after = renderer.render_uploads();
        // On shared memory the instances go through mapped buffers rather than
        // the queue, so count both.
        let writes = |u: RenderUploads| u.buffer_writes + u.mapped_writes;
        let bytes = |u: RenderUploads| u.buffer_bytes + u.mapped_bytes;
        assert!(
            writes(after) > writes(steady),
            "changed text still reaches the GPU"
        );
        assert!(
            bytes(after) - bytes(steady) < bytes(first),
            "only the difference is written, not the whole first frame again"
        );
    }
}
}

parity_scene! {
/// On shared memory, output that changes the grid reaches the GPU without a
/// queue write: its glyph instances and quads go through mapped buffers, and
/// the screen uniforms did not change. On Apple GPUs each queue write is a
/// staging copy and a blit, and one per frame keeps the driver's blit pool
/// (about 128 MiB) resident for as long as a pane prints.
fn printing_writes_nothing_through_the_queue_on_shared_memory() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(320, 120) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    if let Some(gpu) = renderer.gpu_context() {
    let info = gpu.adapter.get_info();
    // The production policy decides, so a host it keeps on the queue
    // (Windows, a discrete GPU, GL) skips rather than fails.
    let shared = upload::mapped_upload_features(&gpu.adapter)
        .contains(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS);
    if !shared {
        eprintln!(
            "{} ({:?}, {:?}) keeps queue uploads; skipped",
            info.name, info.backend, info.device_type
        );
        return;
    }
    assert!(
        gpu.mapped_uploads(),
        "the shared-memory device enabled mapped uploads"
    );
    }
    let first = snapshot_of(20, 4, b"line 1\r\n");
    capture(
        &mut renderer,
        &cfg,
        &[pane(&first, 320, 120)],
        &focused(true),
    );
    let before = renderer.render_uploads();
    // A new line: new glyph instances, and the cursor quad moves down.
    let printed = snapshot_of(20, 4, b"line 1\r\nline 2\r\n");
    capture(
        &mut renderer,
        &cfg,
        &[pane(&printed, 320, 120)],
        &focused(true),
    );
    if renderer.backend() == RendererBackend::Cpu {
        return;
    }
    let after = renderer.render_uploads();
    assert_eq!(
        after.buffer_writes, before.buffer_writes,
        "printing wrote through the queue: {before:?} then {after:?}"
    );
    assert_eq!(after.chrome_prepares, before.chrome_prepares);
    assert!(after.mapped_writes > before.mapped_writes);
}
}

fn test_device_result<T, E: std::fmt::Debug>(result: std::result::Result<T, E>) -> Option<T> {
    Some(result.expect("GPU test device request failed"))
}

#[test]
#[should_panic(expected = "injected device failure")]
fn device_creation_failure_is_not_a_gpu_test_skip() {
    let _: Option<()> = test_device_result(Err("injected device failure"));
}

/// A device with the mapping feature, regardless of adapter type, for ring
/// correctness tests. The live path still excludes discrete adapters.
fn mapped_device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let cfg = gpu_test_config();
    pollster::block_on(async {
        let (_instance, adapter) = crate::resolve_headless_adapter(&cfg, "mapped-ring-test")
            .await
            .ok()?;
        let required_features = wgpu::Features::MAPPABLE_PRIMARY_BUFFERS;
        if !adapter.features().contains(required_features) {
            return None;
        }
        test_device_result(
            adapter
                .request_device(&wgpu::DeviceDescriptor {
                    required_features,
                    ..Default::default()
                })
                .await,
        )
    })
}

/// Draw `quads` over black into a `size`-square sRGB target and read the
/// pixels back, tightly packed RGBA. The wait for the readback also lets the
/// ring's map of the buffer this frame replaced complete.
fn draw_quads(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    quads: &QuadPipeline,
    size: u32,
) -> Vec<u8> {
    draw_quads_hiding(device, queue, quads, size, None)
}

fn draw_quads_hiding(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    quads: &QuadPipeline,
    size: u32,
    hidden: Option<std::ops::Range<u32>>,
) -> Vec<u8> {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("kettle-ring-target"),
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    // Rows are padded to wgpu's 256-byte copy alignment.
    let row = 256_u32;
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("kettle-ring-readback"),
        size: u64::from(row) * u64::from(size),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder =
        device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("kettle-ring-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        quads.draw_hiding(&mut pass, hidden);
    }
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: Some(size),
            },
        },
        wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
    );
    queue.submit(std::iter::once(encoder.finish()));
    let slice = readback.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = tx.send(result);
    });
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    rx.recv()
        .expect("the readback's map callback ran")
        .expect("the readback maps");
    let data = slice.get_mapped_range().expect("the readback's bytes");
    let width = size as usize * 4;
    let mut pixels = Vec::with_capacity(width * size as usize);
    for y in 0..size as usize {
        pixels.extend_from_slice(&data[y * row as usize..][..width]);
    }
    drop(data);
    readback.unmap();
    pixels
}

/// On a device with mapped uploads, changing quads reach the GPU through the
/// ring, not the queue, and each frame draws its own data. The middle frame
/// is shorter than the others, so a ring that remembered the first frame's
/// tail as still held would skip the last frame's write and draw a stale
/// buffer.
#[test]
fn a_mapped_ring_draws_each_frame_without_queue_writes() {
    let _serialized = gpu_test_guard();
    let Some((device, queue)) = mapped_device() else {
        eprintln!("no adapter with mapped uploads on this host; skipped");
        return;
    };
    let size = 16_u32;
    let screen = [size as f32, size as f32];
    let quad = |x: f32, color: [f32; 4]| QuadInstance {
        pos: [x, 0.0],
        size: [8.0, 16.0],
        color,
    };
    let black = [0.0, 0.0, 0.0, 1.0];
    let (red, green, blue) = (
        [1.0, 0.0, 0.0, 1.0],
        [0.0, 1.0, 0.0, 1.0],
        [0.0, 0.0, 1.0, 1.0],
    );
    let frames = [
        (vec![quad(0.0, red), quad(8.0, green)], [red, green]),
        (vec![quad(0.0, blue)], [blue, black]),
        (vec![quad(0.0, blue), quad(8.0, green)], [blue, green]),
    ];
    let mut quads = QuadPipeline::new(&device, wgpu::TextureFormat::Rgba8UnormSrgb);
    for (index, (data, expected)) in frames.into_iter().enumerate() {
        quads.upload(&device, &queue, screen, &data);
        let pixels = draw_quads(&device, &queue, &quads, size);
        for (x, color) in [(4_usize, expected[0]), (12, expected[1])] {
            let at = (8 * size as usize + x) * 4;
            let want: Vec<u8> = color[..3].iter().map(|c| (c * 255.0) as u8).collect();
            assert_eq!(pixels[at..at + 3], want[..], "frame {index}, x {x}");
        }
    }
    let counts = quads.upload_counts();
    assert_eq!(
        counts.buffer_writes, 1,
        "only the screen uniform went through the queue"
    );
    assert_eq!(counts.mapped_writes, 3, "every frame's quads were mapped");
}

/// A refused spare allocation still uploads into the fitting current
/// buffer, both for glyph-like writes and quad-like retained writes.
#[test]
fn a_refused_spare_keeps_the_current_buffer_drawing() {
    let _serialized = gpu_test_guard();
    let Some((device, queue)) = mapped_device() else {
        eprintln!("no adapter with mapped uploads on this host; skipped");
        return;
    };
    for retain in [false, true] {
        let budget = kettle_core::GraphicsBudget::default();
        let mut ring = upload::MappedRing::new(
            "refused-spare-test",
            wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_SRC,
            Some(budget.clone()),
        );
        let counters = upload::UploadCounters::default();
        let mut held = upload::RetainedBytes::default();
        assert!(ring.write(
            &device,
            &queue,
            retain.then_some(&mut held),
            bytemuck::bytes_of(&1_u32),
            &counters,
        ));
        assert_eq!(ring.current().unwrap().size(), 4096);
        // Consume the remaining scope budget with reservations, without
        // allocating textures or large buffers on the device.
        let limits = budget.limits();
        let mut remaining = limits.retained_bytes - 4096;
        let mut charges = Vec::new();
        while remaining > 0 {
            let bytes = remaining.min(limits.image_bytes);
            charges.push(budget.reserve_gpu(bytes).expect("remaining scope budget"));
            remaining -= bytes;
        }
        assert!(
            budget.reserve_gpu(4096).is_none(),
            "a spare cannot be allocated"
        );
        assert!(
            ring.write(
                &device,
                &queue,
                retain.then_some(&mut held),
                bytemuck::bytes_of(&2_u32),
                &counters,
            ),
            "a fitting update must keep drawing, retain={retain}"
        );
        let counts = counters.snapshot();
        assert_eq!((counts.mapped_writes, counts.buffer_writes), (1, 1));
        assert_eq!(counts.buffer_bytes, 4);

        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("refused-spare-readback"),
            size: 4,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        encoder.copy_buffer_to_buffer(ring.current().unwrap(), 0, &readback, 0, 4);
        queue.submit(std::iter::once(encoder.finish()));
        let (tx, rx) = std::sync::mpsc::channel();
        readback.map_async(wgpu::MapMode::Read, .., move |result| {
            tx.send(result).unwrap();
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("readback poll");
        rx.recv().unwrap().expect("readback map");
        let view = readback.get_mapped_range(..).expect("readback bytes");
        assert_eq!(&view[..], bytemuck::bytes_of(&2_u32));
        drop(view);
        readback.unmap();

        // Growth cannot use the smaller current buffer. It must fail
        // without an oversized queue write or a false retained-data update.
        let oversized = vec![0_u8; 8192];
        assert!(!ring.write(
            &device,
            &queue,
            retain.then_some(&mut held),
            &oversized,
            &counters,
        ));
        assert_eq!(counters.snapshot(), counts);
        assert_eq!(ring.current().unwrap().size(), 4096);
        if retain {
            assert!(ring.write(
                &device,
                &queue,
                Some(&mut held),
                bytemuck::bytes_of(&2_u32),
                &counters,
            ));
            assert_eq!(counters.snapshot().buffer_writes, counts.buffer_writes);
        }
        drop(charges);
    }
}

/// The glyph ring takes more instances than its first buffer holds.
#[test]
fn the_glyph_ring_outgrows_its_first_buffer() {
    let _serialized = gpu_test_guard();
    let Some((device, queue)) = mapped_device() else {
        eprintln!("no adapter with mapped uploads on this host; skipped");
        return;
    };
    let mut glyphs = GlyphPipeline::new_with_budget(
        &device,
        wgpu::TextureFormat::Rgba8UnormSrgb,
        kettle_core::GraphicsBudget::default(),
    )
    .expect("glyph pipeline");
    let screen = [64.0, 32.0];
    let glyph = <GlyphInstance as bytemuck::Zeroable>::zeroed();
    glyphs.upload(
        crate::backend::DeviceRef::gpu(&device, &queue),
        screen,
        &[glyph],
    );
    let size = std::mem::size_of::<GlyphInstance>() as u64;
    assert!(
        100 * size > 4096,
        "100 instances outgrow the first 4 KiB buffer"
    );
    glyphs.upload(
        crate::backend::DeviceRef::gpu(&device, &queue),
        screen,
        &[glyph; 100],
    );
    let counts = glyphs.upload_counts();
    assert_eq!(
        (
            counts.buffer_writes,
            counts.mapped_writes,
            counts.mapped_bytes
        ),
        (1, 2, 101 * size),
        "the uniform once through the queue, both instance sets mapped"
    );
}

#[test]
fn quad_upload_batches_at_the_device_limit_and_recovers_after_shrinking() {
    let _serialized = gpu_test_guard();
    let cfg = gpu_test_config();
    for mapped in [false, true] {
        let Some((device, queue)) = pollster::block_on(async {
            let (_instance, adapter) = crate::resolve_headless_adapter(&cfg, "quad-limit-test")
                .await
                .ok()?;
            let features = if mapped {
                wgpu::Features::MAPPABLE_PRIMARY_BUFFERS
            } else {
                wgpu::Features::empty()
            };
            if !adapter.features().contains(features) {
                return None;
            }
            let device = adapter
                .request_device(&wgpu::DeviceDescriptor {
                    required_features: features,
                    required_limits: wgpu::Limits {
                        max_buffer_size: 128 * 1024,
                        ..live_device_limits(adapter.limits())
                    },
                    ..Default::default()
                })
                .await
                .expect("device with a small buffer limit");
            Some(device)
        }) else {
            eprintln!("no GPU adapter for mapped={mapped}; skipped");
            continue;
        };
        if mapped {
            let mut ring = upload::MappedRing::new("limit-test", wgpu::BufferUsages::VERTEX, None);
            let counters = upload::UploadCounters::default();
            let too_large = vec![0; 128 * 1024 + 4];
            assert!(!ring.write(&device, &queue, None, &too_large, &counters));
            assert!(ring.current().is_none());
            assert!(ring.write(&device, &queue, None, &[0; 32], &counters));
        }
        let red = QuadInstance {
            pos: [0.0, 0.0],
            size: [16.0, 16.0],
            color: [1.0, 0.0, 0.0, 1.0],
        };
        let green = QuadInstance {
            color: [0.0, 1.0, 0.0, 1.0],
            ..red
        };
        let mut data = vec![red; 4097];
        data[4096] = green;
        let mut quads = QuadPipeline::new(&device, wgpu::TextureFormat::Rgba8UnormSrgb);
        quads.upload(&device, &queue, [16.0, 16.0], &data);
        assert_eq!(quads.count, 4097);
        assert_eq!(quads.uploaded().unwrap().count(), 4097);
        assert_eq!(
            &draw_quads(&device, &queue, &quads, 16)[..4],
            &[0, 255, 0, 255]
        );
        assert_eq!(
            &draw_quads_hiding(&device, &queue, &quads, 16, Some(4095..4097))[..4],
            &[255, 0, 0, 255],
        );
        assert_eq!(
            &draw_quads_hiding(&device, &queue, &quads, 16, Some(0..4096))[..4],
            &[0, 255, 0, 255],
        );
        quads.upload(&device, &queue, [16.0, 16.0], &[red]);
        assert_eq!(quads.count, 1);
        assert_eq!(
            &draw_quads(&device, &queue, &quads, 16)[..4],
            &[255, 0, 0, 255]
        );
    }
}

/// Each pipeline, uploading the same data twice, writes nothing the second
/// time; the glyph pipeline, whose instances the renderer uploads only when
/// the grid changed, writes its instances but not its uniform.
#[test]
fn every_pipeline_skips_an_unchanged_upload() {
    let _serialized = gpu_test_guard();
    let cfg = gpu_test_config();
    let Some((device, queue)) = pollster::block_on(async {
        let (_instance, adapter) = crate::resolve_headless_adapter(&cfg, "upload-test")
            .await
            .ok()?;
        test_device_result(
            adapter
                .request_device(&wgpu::DeviceDescriptor::default())
                .await,
        )
    }) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let screen = [64.0, 32.0];
    let writes = |counts: UploadCounts| counts.buffer_writes;

    let mut quads = QuadPipeline::new(&device, format);
    let quad = [QuadInstance {
        pos: [1.0, 1.0],
        size: [4.0, 4.0],
        color: [1.0, 0.0, 0.0, 1.0],
    }];
    quads.upload(&device, &queue, screen, &quad);
    let first = writes(quads.upload_counts());
    quads.upload(&device, &queue, screen, &quad);
    assert_eq!(writes(quads.upload_counts()), first, "quad");

    let mut outlines = OutlinePipeline::new(&device, format);
    let outline = [crate::outline::OutlineInstance {
        pos: [0.0, 0.0],
        size: [16.0, 8.0],
        color: [1.0; 4],
        border_width: 1.0,
        corner_radius: 2.0,
        corner_mask: 0b1100,
        dash: 0.0,
        gap: 0.0,
    }];
    outlines.upload(&device, &queue, screen, &outline);
    let first = writes(outlines.upload_counts());
    outlines.upload(&device, &queue, screen, &outline);
    assert_eq!(writes(outlines.upload_counts()), first, "outline");

    let mut images = imgpipe::ImagePipeline::new(&device, format).expect("image pipeline");
    images.upload(&device, &queue, screen, &[]);
    let first = writes(images.upload_counts());
    images.upload(&device, &queue, screen, &[]);
    assert_eq!(writes(images.upload_counts()), first, "image");

    let mut stars = starfield::StarfieldPipeline::new(&device, format);
    stars.upload(&queue, screen, 3.0);
    let first = writes(stars.upload_counts());
    stars.upload(&queue, screen, 3.0);
    assert_eq!(writes(stars.upload_counts()), first, "a still starfield");
    stars.upload(&queue, screen, 3.5);
    assert_eq!(
        writes(stars.upload_counts()),
        first + 1,
        "a moving starfield"
    );

    let mut glyphs =
        GlyphPipeline::new_with_budget(&device, format, kettle_core::GraphicsBudget::default())
            .expect("glyph pipeline");
    let glyph = [<GlyphInstance as bytemuck::Zeroable>::zeroed()];
    glyphs.upload(
        crate::backend::DeviceRef::gpu(&device, &queue),
        screen,
        &glyph,
    );
    let first = writes(glyphs.upload_counts());
    glyphs.upload(
        crate::backend::DeviceRef::gpu(&device, &queue),
        screen,
        &glyph,
    );
    assert_eq!(
        writes(glyphs.upload_counts()),
        first + 1,
        "the glyph instances are written, the unchanged uniform is not"
    );
}

/// A pipeline reports the instances its last upload left on the GPU, which
/// the cursor patch reads to check the quads under it.
#[test]
fn a_pipeline_reports_what_it_uploaded() {
    let _serialized = gpu_test_guard();
    let cfg = gpu_test_config();
    let Some((device, queue)) = pollster::block_on(async {
        let (_instance, adapter) = crate::resolve_headless_adapter(&cfg, "uploaded-test")
            .await
            .ok()?;
        test_device_result(
            adapter
                .request_device(&wgpu::DeviceDescriptor::default())
                .await,
        )
    }) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    let quad = |x: f32| QuadInstance {
        pos: [x, 1.0],
        size: [4.0, 4.0],
        color: [1.0, 0.0, 0.0, 1.0],
    };
    let positions = |quads: &QuadPipeline| -> Vec<f32> {
        quads
            .uploaded()
            .expect("the retained copy covers the upload")
            .map(|quad| quad.pos[0])
            .collect()
    };
    let mut quads = QuadPipeline::new(&device, wgpu::TextureFormat::Rgba8UnormSrgb);
    quads.upload(&device, &queue, [64.0, 32.0], &[quad(1.0), quad(2.5)]);
    assert_eq!(positions(&quads), [1.0, 2.5]);
    // A prefix writes nothing but draws, and reports, only the prefix.
    quads.upload(&device, &queue, [64.0, 32.0], &[quad(1.0)]);
    assert_eq!(positions(&quads), [1.0]);
    quads.upload(&device, &queue, [64.0, 32.0], &[]);
    assert!(positions(&quads).is_empty());
}

parity_scene! {
/// The off phase draws exactly what a cursor hidden with DECTCEM draws.
fn the_off_phase_matches_a_hidden_cursor() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(320, 120) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    for shape in ["", "\x1b[5 q", "\x1b[3 q"] {
        let shown = snapshot_of(20, 4, format!("{shape}hello").as_bytes());
        let hidden = snapshot_of(20, 4, format!("{shape}hello\x1b[?25l").as_bytes());
        let off = capture(
            &mut renderer,
            &cfg,
            &[pane(&shown, 320, 120)],
            &focused(false),
        );
        let dectcem = capture(
            &mut renderer,
            &cfg,
            &[pane(&hidden, 320, 120)],
            &focused(true),
        );
        assert_eq!(off, dectcem, "cursor shape {shape:?}");
    }
}
}

parity_scene! {
/// A wide glyph under the block keeps both cells covered in the on phase, and
/// the off phase restores the glyph in its normal colour.
fn a_blink_over_a_wide_glyph_restores_the_glyph() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(320, 120) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    // Park the cursor on the wide glyph.
    let snap = snapshot_of(20, 4, "漢字\x1b[1G".as_bytes());
    let hidden = snapshot_of(20, 4, "漢字\x1b[1G\x1b[?25l".as_bytes());
    let panes = [pane(&snap, 320, 120)];
    let on = capture(&mut renderer, &cfg, &panes, &focused(true));
    let off = capture(&mut renderer, &cfg, &panes, &focused(false));
    let dectcem = capture(
        &mut renderer,
        &cfg,
        &[pane(&hidden, 320, 120)],
        &focused(true),
    );
    assert!(
        cursor_pixels(&on, &cfg, &snap)
            > cursor_pixels(
                &capture(
                    &mut renderer,
                    &cfg,
                    &[pane(&snapshot_of(20, 4, b"ab\x1b[1G"), 320, 120)],
                    &focused(true)
                ),
                &cfg,
                &snap
            ),
        "the block over a wide glyph covers two cells"
    );
    assert_eq!(off, dectcem);
}
}

parity_scene! {
/// Scrolled output shows last frame's rows a line higher, and a full-screen
/// redraw often repeats a row. Such a row takes the shaped line of the row
/// with its content instead of being shaped again, and the frame is the one
/// a renderer that shapes every row draws.
fn moved_and_repeated_rows_reuse_shaped_lines() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(320, 120) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    let overlay = focused(true);
    // Grapheme mode, with a row of clusters, so rows placed cell by cell
    // move too; the row of single ASCII scalars is shaped as a whole.
    let text = |rows: &[&str]| format!("\x1b[?2027h\x1b[?25l{}", rows.join("\r\n"));
    let frames: [(&str, &[&str], u64); 4] = [
        ("first", &["one ->", "two e\u{301}", "three", "four", "five"], 5),
        ("scrolled", &["two e\u{301}", "three", "four", "five", "six"], 1),
        ("repeated", &["same", "same", "x", "same", "same"], 2),
        ("scrolled back", &["one ->", "same", "same", "x", "same"], 1),
    ];
    for (what, rows, shaped) in frames {
        let snap = snapshot_of(20, 5, text(rows).as_bytes());
        let before = renderer.rows_shaped;
        let frame = capture(&mut renderer, &cfg, &[pane(&snap, 320, 120)], &overlay);
        assert_eq!(renderer.rows_shaped - before, shaped, "{what}: rows shaped");
        let drawn: Vec<String> = renderer.pane_buffers[0]
            .lines
            .iter()
            .map(|line| line.text().trim_end().to_string())
            .collect();
        assert_eq!(drawn, rows, "{what}: each row holds its own text");
        let Some((mut fresh, _)) = super::headless_tests::renderer(320, 120) else {
            return;
        };
        let expected = capture(&mut fresh, &cfg, &[pane(&snap, 320, 120)], &overlay);
        assert!(
            frame == expected,
            "{what}: a reused line draws what shaping the row draws"
        );
    }
}
}

parity_scene! {
/// A clipped row holding an unsupported grapheme cluster that scrolls into
/// view without a height change is laid out, validated, and replaced with
/// U+FFFD rather than moved unvalidated or skipped by `shape_until_scroll`.
fn clipped_grapheme_row_scrolled_into_view_is_validated() {
    let _serialized = gpu_test_guard();
    // 44 px tall with 12 px vertical padding leaves a 20 px text buffer,
    // fitting row 0 while clipping row 3 of a 5-row grid.
    let Some((mut renderer, cfg)) = renderer(320, 44) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    let overlay = focused(true);
    let unsupported = "\u{1f469}\u{200d}\u{1f408}";
    let text = |rows: &[&str]| format!("\x1b[?2027h\x1b[?25l{}", rows.join("\r\n"));

    let snap1 = snapshot_of(
        20,
        5,
        text(&["one", "two", "three", unsupported, "five"]).as_bytes(),
    );
    let _ = capture(&mut renderer, &cfg, &[pane(&snap1, 320, 44)], &overlay);
    assert!(
        !renderer.pane_buffers[0]
            .layout_runs()
            .any(|run| run.line_i == 3),
        "row 3 must start clipped outside the buffer height"
    );

    let snap2 = snapshot_of(
        20,
        5,
        text(&[unsupported, unsupported, "five", "six", "seven"]).as_bytes(),
    );
    let frame = capture(&mut renderer, &cfg, &[pane(&snap2, 320, 44)], &overlay);
    assert!(
        renderer.pane_buffers[0]
            .layout_runs()
            .any(|run| run.line_i == 0),
        "scrolled-in row 0 must be laid out"
    );
    assert_eq!(
        renderer.pane_buffers[0].lines[0].text().trim_end(),
        "\u{fffd}",
        "scrolled-in clipped grapheme row must be validated"
    );
    assert_eq!(
        renderer.pane_buffers[0].lines[1].text().trim_end(),
        "\u{fffd}",
        "copied duplicate row must inherit the validated replacement"
    );
    let Some((mut fresh, _)) = super::headless_tests::renderer(320, 44) else {
        return;
    };
    let expected = capture(&mut fresh, &cfg, &[pane(&snap2, 320, 44)], &overlay);
    assert!(
        frame == expected,
        "scrolled-in clipped grapheme frame must match fresh rendering"
    );
}
}

parity_scene! {
/// A blank cell draws no ink, so a row is shaped only up to its last inked
/// cell. Recolouring the blanks after it (a prompt's padding, keyblock's
/// reverse-video block on blank rows) changes no row key, so no row is
/// reshaped and no text is prepared, while the new colours are still drawn.
fn blanks_at_the_end_of_a_row_are_not_shaped() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(320, 120) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    let overlay = focused(true);
    // The two frames of each pair differ only in the colours of blanks after
    // the last inked cell of a row. The cursor ends on the same cell.
    let pairs: [(&str, &[u8], &[u8]); 2] = [
        // `hi`, then six blanks in reverse video, or plain.
        ("padding", b"hi\x1b[7m      \x1b[0m", b"hi      "),
        // Blank rows and a hidden cursor, then a reverse-video block in the
        // middle of row 1.
        (
            "keyblock",
            b"\x1b[?25l",
            b"\x1b[?25l\x1b[2;8H\x1b[7m    \x1b[0m\x1b[H",
        ),
    ];
    for (what, first, second) in pairs {
        let first_snap = snapshot_of(20, 4, first);
        let first_panes = [pane(&first_snap, 320, 120)];
        let first_frame = capture(&mut renderer, &cfg, &first_panes, &overlay);
        let keys = renderer.pane_line_keys[0].clone();
        let prepares = renderer.text_prepares;
        let second_snap = snapshot_of(20, 4, second);
        let second_panes = [pane(&second_snap, 320, 120)];
        let second_frame = capture(&mut renderer, &cfg, &second_panes, &overlay);
        assert_eq!(
            renderer.pane_line_keys[0], keys,
            "{what}: recolouring blanks after the ink must not reshape a row"
        );
        assert_eq!(
            renderer.text_prepares, prepares,
            "{what}: recolouring blanks after the ink must not prepare text"
        );
        assert_ne!(
            first_frame, second_frame,
            "{what}: the blanks' new colours are drawn, as cell backgrounds"
        );
    }

    // What is shaped: a row up to its ink and one blank, blanks between
    // inked cells in place, and nothing for a blank row.
    let snap = snapshot_of(20, 4, b"hi      \r\na    b");
    capture(&mut renderer, &cfg, &[pane(&snap, 320, 120)], &overlay);
    let rows: Vec<String> = renderer.pane_buffers[0]
        .lines
        .iter()
        .map(|line| line.text().to_string())
        .collect();
    assert_eq!(rows, ["hi ", "a    b ", "", ""]);
}
}

/// The blink phase reaches the renderer only at draw time: `build_pane` never
/// sees it, so it cannot change what is built or uploaded.
#[test]
fn the_blink_phase_reaches_only_the_draw() {
    let src = crate::production_source();
    let build_pane = src
        .split_once("fn build_pane(")
        .expect("build_pane")
        .1
        .split_once("\n    }\n")
        .expect("end of build_pane")
        .0;
    assert!(
        !build_pane.contains("cursor_visible"),
        "build_pane must not depend on the blink phase"
    );
    assert_eq!(
        src.matches("overlay.cursor_visible").count(),
        4,
        "only the live, the capture and the CPU scene passes read the phase, \
         and the frame records it for a cursor-layer hand-off"
    );
    assert!(src.contains("cursor_on: overlay.cursor_visible,"));
    let scene = src
        .split_once("fn encode_scene_pass(")
        .expect("encode_scene_pass")
        .1
        .split_once("\n    }\n")
        .expect("end of encode_scene_pass")
        .0;
    assert!(scene.contains("self.quads.draw_hiding(&mut pass, hidden_cursor);"));
    assert!(
        !scene.contains("self.quads.draw(&mut pass)"),
        "the ordinary quads draw must honour the phase"
    );
    assert!(scene.contains("if cursor_on && self.pending_cursor_glyph.is_some()"));
}

parity_scene! {
fn combining_marks_do_not_move_the_following_grid_glyph() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(320, 120) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    for (plain, marked) in [
        ("ex", "e\u{301}x"),
        ("ex", "e\u{301}\u{308}x"),
        ("\u{4f60}x", "\u{4f60}\u{301}x"),
    ] {
        let snap = snapshot_of(20, 4, plain.as_bytes());
        capture(
            &mut renderer,
            &cfg,
            &[pane(&snap, 320, 120)],
            &focused(false),
        );
        let expected = renderer.glyph_instances.last().unwrap().pos;
        let snap = snapshot_of(20, 4, marked.as_bytes());
        capture(
            &mut renderer,
            &cfg,
            &[pane(&snap, 320, 120)],
            &focused(false),
        );
        assert_eq!(
            renderer.glyph_instances.last().unwrap().pos,
            expected,
            "the x after {marked:?} must stay on its engine column"
        );
    }
}
}

parity_scene! {
/// Pane text in the default grid mode is drawn by the glyph pipeline, not
/// glyphon, so output that changes only pane text prepares no glyphon text. A
/// prepare would rewrite the chrome's unchanged vertices through the queue on
/// every frame of output.
fn grid_output_prepares_no_glyphon_text() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(320, 120) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    assert_eq!(
        cfg.text_renderer,
        TextRendererMode::Grid,
        "the default mode"
    );
    let first = snapshot_of(20, 4, b"hello");
    let before = capture(
        &mut renderer,
        &cfg,
        &[pane(&first, 320, 120)],
        &focused(true),
    );
    let prepares = renderer.text_prepares;
    let chrome_prepares = renderer.render_uploads().chrome_prepares;
    assert!(
        chrome_prepares >= 2,
        "the first frame prepares main and menu"
    );
    // The cursor stays on the same blank cell, so only pane text changes.
    let printed = snapshot_of(20, 4, b"hellp");
    let after = capture(
        &mut renderer,
        &cfg,
        &[pane(&printed, 320, 120)],
        &focused(true),
    );
    assert_eq!(
        renderer.text_prepares, prepares,
        "grid output must not prepare glyphon text"
    );
    assert_eq!(renderer.render_uploads().chrome_prepares, chrome_prepares);
    assert_ne!(after, before, "the new text is still drawn");
}
}

parity_scene! {
fn block_cursor_uses_the_pane_baseline_with_scaled_rows() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(320, 160) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    let mut snap = snapshot_of(20, 4, b"W\r");
    snap.cursor.shape = alacritty_terminal::vte::ansi::CursorShape::Block;
    for height in [2.0, 3.0] {
        cfg.cell_height = height;
        renderer.set_cell_scale(1.0, height);
        capture(
            &mut renderer,
            &cfg,
            &[pane(&snap, 320, 160)],
            &focused(true),
        );
        assert_eq!(
            renderer.cursor_glyph_buffer.metrics(),
            renderer.pane_buffers[0].metrics()
        );
        let cursor_y = renderer
            .cursor_glyph_buffer
            .layout_runs()
            .next()
            .unwrap()
            .line_y;
        let pane_y = renderer.pane_buffers[0]
            .layout_runs()
            .next()
            .unwrap()
            .line_y;
        assert_eq!(cursor_y, pane_y);
        assert_eq!(
            renderer.cursor_glyph_cache.key,
            cursor_glyph_damage_key(
                renderer.pending_cursor_glyph.as_ref(),
                pane_metrics(renderer.metrics.font_size, renderer.cell_h),
                &renderer.font_family,
            ),
        );
    }
}
}

parity_scene! {
fn block_cursor_preserves_cell_font_attributes_and_invalidates_style() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(320, 120) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    cfg.font_family_bold_italic = Some("monospace".into());
    let mut previous_key = None;
    for (input, bold, italic) in [
        (b"W\r".as_slice(), false, false),
        (b"\x1b[1;3mW\r".as_slice(), true, true),
        (b"\x1b[3mW\r".as_slice(), false, true),
    ] {
        let mut snap = snapshot_of(20, 4, input);
        snap.cursor.shape = alacritty_terminal::vte::ansi::CursorShape::Block;
        capture(
            &mut renderer,
            &cfg,
            &[pane(&snap, 320, 120)],
            &focused(true),
        );
        let attrs = renderer.cursor_glyph_buffer.lines[0]
            .attrs_list()
            .get_span(0);
        let color = renderer.pending_cursor_glyph.as_ref().unwrap().color;
        let expected = run_attrs(&cfg, &font_features(&cfg), color, bold, italic);
        assert_eq!(attrs.weight, expected.weight);
        assert_eq!(attrs.style, expected.style);
        assert_eq!(attrs.family, expected.family);
        assert_eq!(attrs.font_features, expected.font_features);
        if previous_key.is_some() {
            assert_ne!(renderer.cursor_glyph_cache.key, previous_key);
        }
        previous_key = renderer.cursor_glyph_cache.key;
    }
}
}

fn confirmation_overlay() -> Overlay {
    Overlay {
        confirm_dialog: Some(ConfirmDialogOverlay {
            heading: "Close this window?".into(),
            body:
                "Both panes will close. Commands may be interrupted and unsaved work may be lost."
                    .into(),
            buttons: vec![
                ConfirmDialogButton {
                    label: "Cancel".into(),
                    ..Default::default()
                },
                ConfirmDialogButton {
                    label: "Close window".into(),
                    destructive: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }),
        ..focused(true)
    }
}

parity_scene! {
fn confirmation_uses_chrome_metrics_and_separate_text_roles() {
    let _serialized = gpu_test_guard();
    let mut cfg = gpu_test_config();
    cfg.cell_width = 0.5;
    cfg.cell_height = 0.5;
    let Some(mut renderer) =
        crate::visual_parity_tests::renderer_with(&cfg, 800, 600, 1.25, false).unwrap()
    else {
        return;
    };
    let snap = snapshot_of(80, 24, b"terminal context");
    let overlay = confirmation_overlay();
    capture(&mut renderer, &cfg, &[pane(&snap, 800, 600)], &overlay);
    let layout = ConfirmDialogLayout::new(
        (800.0, 600.0),
        (
            renderer.overlay_text_cell_width(),
            renderer.overlay_text_line_height(),
        ),
        renderer.scale,
        overlay.confirm_dialog.as_ref().unwrap(),
    );
    assert!(layout.heading_font > layout.body_font);
    assert!(layout.body_font >= 14.0 * renderer.scale);
    assert_eq!(layout.buttons.len(), 2);
    assert!(renderer.confirmation_text.key()[0].contains("Close this window?"));
    assert_eq!(renderer.confirmation_text.key()[2], "Cancel");
    assert_eq!(renderer.confirmation_text.key()[3], "Close window");
}
}

parity_scene! {
fn confirmation_preserves_settings_below_opaque_panel() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(800, 600) else {
        return;
    };
    let snap = snapshot_of(80, 24, b"terminal context");
    let mut overlay = confirmation_overlay();
    let plain = capture(&mut renderer, &cfg, &[pane(&snap, 800, 600)], &overlay);
    let layout = ConfirmDialogLayout::new(
        (800.0, 600.0),
        (
            renderer.overlay_text_cell_width(),
            renderer.overlay_text_line_height(),
        ),
        renderer.scale,
        overlay.confirm_dialog.as_ref().unwrap(),
    );
    overlay.settings = Some(SettingsOverlay {
        search_query: String::new(),
        search_focused: false,
        search_placeholder: String::new(),
        no_matches: String::new(),
        categories: vec!["Keys".into()],
        label_cols: 20,
        value_cols: 20,
        active_category: 0,
        background_page: false,
        rows: vec![SettingsRow {
            description: String::new(),
            category: 0,
            control: Default::default(),
            label: "A conflicting key binding".into(),
            value: "Ctrl+W".into(),
            disabled: false,
            ..Default::default()
        }],
        focused_row: 0,
        title: "Settings: Keys".into(),
        hints: vec![("Settings".into(), "keyboard hints".into())],
        footer_note: None,
        ..Default::default()
    });
    let raised = capture(&mut renderer, &cfg, &[pane(&snap, 800, 600)], &overlay);
    let (x, y, w, h) = layout.rect;
    for py in (y + 8.0 * layout.unit).ceil() as u32..(y + h - 8.0 * layout.unit).floor() as u32 {
        for px in (x + 8.0 * layout.unit).ceil() as u32..(x + w - 8.0 * layout.unit).floor() as u32
        {
            assert_eq!(
                plain.get_pixel(px, py),
                raised.get_pixel(px, py),
                "Settings must not cover the opaque modal interior"
            );
        }
    }
    assert_ne!(
        plain, raised,
        "Settings context must remain visible outside the dialog"
    );
}
}

parity_scene! {
fn confirmation_retains_uploads_and_clears_text_when_closed() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(800, 600) else {
        return;
    };
    let snap = snapshot_of(80, 24, b"terminal context");
    let overlay = confirmation_overlay();
    let shown = capture(&mut renderer, &cfg, &[pane(&snap, 800, 600)], &overlay);
    let uploads = renderer.rounded_surfaces.upload_counts();
    let prepares = renderer.chrome_prepares;
    let repeated = capture(&mut renderer, &cfg, &[pane(&snap, 800, 600)], &overlay);
    assert_eq!(shown, repeated);
    let repeated_uploads = renderer.rounded_surfaces.upload_counts();
    assert_eq!(uploads.buffer_writes, repeated_uploads.buffer_writes);
    assert_eq!(uploads.buffer_bytes, repeated_uploads.buffer_bytes);
    if renderer.backend() == RendererBackend::Gpu {
        assert!(repeated_uploads.skipped_writes > uploads.skipped_writes);
    }
    assert_eq!(
        prepares, renderer.chrome_prepares,
        "idle dialog should retain shaped glyphs"
    );
    renderer.text_prepare_dirty = true;
    let before_forced = renderer.chrome_prepares;
    capture(&mut renderer, &cfg, &[pane(&snap, 800, 600)], &overlay);
    let active_prepares = renderer.chrome_prepares - before_forced;
    assert!(renderer.confirmation_labels_prepared);
    let closed = capture(
        &mut renderer,
        &cfg,
        &[pane(&snap, 800, 600)],
        &focused(true),
    );
    assert_ne!(closed, shown);
    assert!(!renderer.confirmation_labels_prepared);
    let closed_again = capture(
        &mut renderer,
        &cfg,
        &[pane(&snap, 800, 600)],
        &focused(true),
    );
    assert_eq!(
        closed, closed_again,
        "closed modal must clear its retained text vertices"
    );
    renderer.text_prepare_dirty = true;
    let before_closed_prepare = renderer.chrome_prepares;
    capture(
        &mut renderer,
        &cfg,
        &[pane(&snap, 800, 600)],
        &focused(true),
    );
    let inactive_prepares = renderer.chrome_prepares - before_closed_prepare;
    assert_eq!(
        active_prepares,
        inactive_prepares + 1,
        "a visible modal prepare is counted, and an already-cleared modal performs no empty prepare"
    );
}
}

parity_scene! {
fn block_cursor_shapes_attached_marks_and_invalidates_their_cache() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(320, 120) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    for (input, expected) in [
        ("e\u{301}\r", "e\u{301}"),
        ("e\u{308}\r", "e\u{308}"),
        (" \u{301}\r", " \u{301}"),
        ("\x1b[8me\u{301}\r", " "),
    ] {
        let mut snap = snapshot_of(20, 4, input.as_bytes());
        snap.cursor.shape = alacritty_terminal::vte::ansi::CursorShape::Block;
        capture(
            &mut renderer,
            &cfg,
            &[pane(&snap, 320, 120)],
            &focused(true),
        );
        assert_eq!(
            renderer.cursor_glyph_buffer.lines[0].text(),
            expected,
            "the cursor must shape the complete visible cell"
        );
    }
}
}

parity_scene! {
/// The same character under the cursor with and without emoji presentation
/// is two atlas bitmaps. Grid output no longer prepares the chrome, so when
/// the cursor's bitmap changes the chrome must be prepared with it: a 1-glyph
/// cursor prepare that grows or evicts the atlas would otherwise leave the
/// tab bar's and menus' cached vertices pointing at glyphs it replaced.
fn a_cursor_glyph_changing_presentation_prepares_the_chrome() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(320, 120) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    // U+263A alone is text presentation, one cell; with U+FE0F it is emoji
    // presentation, two cells. Either way the cursor steps back onto it.
    let plain = snapshot_of(20, 4, "\u{263A}\x1b[D".as_bytes());
    capture(
        &mut renderer,
        &cfg,
        &[pane(&plain, 320, 120)],
        &focused(true),
    );
    capture(
        &mut renderer,
        &cfg,
        &[pane(&plain, 320, 120)],
        &focused(true),
    );
    let chrome = renderer.render_uploads().chrome_prepares;
    let qualified = snapshot_of(20, 4, "\u{263A}\u{FE0F}\x1b[2D".as_bytes());
    capture(
        &mut renderer,
        &cfg,
        &[pane(&qualified, 320, 120)],
        &focused(true),
    );
    assert!(
        renderer.render_uploads().chrome_prepares > chrome,
        "a new cursor bitmap must prepare the chrome with it"
    );
}
}

parity_scene! {
/// Output that moves the cursor onto another cell with the same character can
/// still rasterize a new bitmap: at a fractional cell width the glyph lands
/// on another subpixel position. A visible cursor glyph therefore never
/// prepares alone, while a cursor on a blank cell (printing, typing at the end
/// of a line) leaves the chrome alone.
fn output_moving_the_cursor_over_text_prepares_the_chrome() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(320, 120) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    let one = snapshot_of(20, 4, b"AA\x1b[D");
    capture(&mut renderer, &cfg, &[pane(&one, 320, 120)], &focused(true));
    capture(&mut renderer, &cfg, &[pane(&one, 320, 120)], &focused(true));
    let chrome = renderer.render_uploads().chrome_prepares;
    // The same character under the cursor, one cell further right.
    let two = snapshot_of(20, 4, b"AAA\x1b[D");
    capture(&mut renderer, &cfg, &[pane(&two, 320, 120)], &focused(true));
    assert!(
        renderer.render_uploads().chrome_prepares > chrome,
        "a moved visible cursor glyph must prepare the chrome with it"
    );
    // A blink keeps the cursor glyph's key, so it prepares nothing.
    let chrome = renderer.render_uploads().chrome_prepares;
    capture(&mut renderer, &cfg, &[pane(&two, 320, 120)], &focused(true));
    assert_eq!(renderer.render_uploads().chrome_prepares, chrome);
    // Whitespace is not proof of an empty bitmap: U+1680 OGHAM SPACE MARK
    // draws a stroke in a font that has it.
    let ogham = snapshot_of(20, 4, "\u{1680}\u{1680}\x1b[D".as_bytes());
    capture(
        &mut renderer,
        &cfg,
        &[pane(&ogham, 320, 120)],
        &focused(true),
    );
    let chrome = renderer.render_uploads().chrome_prepares;
    let ogham = snapshot_of(20, 4, "\u{1680}\u{1680}\u{1680}\x1b[D".as_bytes());
    capture(
        &mut renderer,
        &cfg,
        &[pane(&ogham, 320, 120)],
        &focused(true),
    );
    assert!(
        renderer.render_uploads().chrome_prepares > chrome,
        "a moved non-blank whitespace glyph must prepare the chrome with it"
    );
}
}

/// Only legacy-mode pane text may force the glyphon prepare; hosts with no
/// GPU still check it here.
#[test]
fn only_legacy_pane_text_forces_a_glyphon_prepare() {
    let src = crate::production_source();
    let need = src
        .split_once("let need_prepare = self.text_prepare_dirty")
        .expect("need_prepare")
        .1
        .split_once(';')
        .expect("end of need_prepare")
        .0;
    assert!(
        !need.contains("any_pane_text_changed"),
        "grid output must not force a glyphon prepare"
    );
    assert!(src.contains("any_pane_text_changed && cfg.text_renderer == TextRendererMode::Legacy"));
}

parity_scene! {
/// An opaque paste receipt over the cursor cell must hide the whole terminal
/// cursor: its block quad and its inverted glyph.
fn opaque_media_receipt_covers_the_terminal_cursor_inverted_glyph() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(640, 400) else {
        eprintln!("MEDIA_CURSOR_GPU_SKIPPED: no GPU adapter");
        return;
    };
    let receipt = MediaPasteReceiptOverlay {
        tr: kettle_i18n::Translator::default(),
        pane_rect: (0.0, 0.0, 640.0, 400.0),
        grid_rect: (
            cfg.padding_x,
            cfg.padding_y,
            640.0 - cfg.padding_x * 2.0,
            400.0 - cfg.padding_y * 2.0,
        ),
        right_gutter: 0.0,
        image: Some(kettle_core::ImageData::solid(32, 32, [240, 70, 40, 255]).unwrap()),
        kind: MediaPasteReceiptKind::Image {
            original_width: 32,
            original_height: 32,
        },
        openable: true,
        remote: false,
        expanded: true,
        prefer_top: true,
        dismiss_hovered: false,
    };
    let geometry = media_paste_receipt_geometry(
        &receipt,
        None,
        (renderer.cell_w, renderer.cell_h),
        renderer.overlay_text_cell_width(),
        renderer.metrics.line_height,
    )
    .expect("the receipt fits");
    let target = geometry.preview_rect.unwrap_or(geometry.rect);
    let col = ((target.0 + target.2 * 0.5 - cfg.padding_x) / renderer.cell_w).floor() as usize;
    let row = ((target.1 + target.3 * 0.5 - cfg.padding_y) / renderer.cell_h).floor() as usize;
    let x = cfg.padding_x + col as f32 * renderer.cell_w;
    let y = cfg.padding_y + row as f32 * renderer.cell_h;
    assert!(x > geometry.rect.0 && y > geometry.rect.1);
    assert!(x + renderer.cell_w < geometry.rect.0 + geometry.rect.2);
    assert!(y + renderer.cell_h < geometry.rect.1 + geometry.rect.3);
    let snap = snapshot_of(
        80,
        30,
        format!(
            "\x1b[{};{}HW\x1b[{};{}H",
            row + 1,
            col + 1,
            row + 1,
            col + 1
        )
        .as_bytes(),
    );
    let mut overlay = focused(false);
    overlay.media_paste_receipt = Some(receipt);
    let off = capture(&mut renderer, &cfg, &[pane(&snap, 640, 400)], &overlay);
    overlay.cursor_visible = true;
    let on = capture(&mut renderer, &cfg, &[pane(&snap, 640, 400)], &overlay);
    assert_eq!(
        renderer.pending_cursor_glyph.as_ref().map(|glyph| glyph.ch),
        Some('W'),
        "the hidden terminal cursor must contain an actual inverted glyph"
    );
    for py in geometry.rect.1.ceil() as u32..(geometry.rect.1 + geometry.rect.3).floor() as u32 {
        for px in geometry.rect.0.ceil() as u32..(geometry.rect.0 + geometry.rect.2).floor() as u32
        {
            assert_eq!(
                on.get_pixel(px, py),
                off.get_pixel(px, py),
                "terminal cursor leaked through opaque receipt at{px},{py}"
            );
        }
    }
    eprintln!("MEDIA_CURSOR_GPU_ACCEPTANCE: opaque receipt covers cursor quad and inverted glyph");
}
}

parity_scene! {
fn unknown_inline_cluster_has_exact_owned_fallback_pixels_in_both_renderers() {
    let _serialized = gpu_test_guard();
    for mode in [TextRendererMode::Grid, TextRendererMode::Legacy] {
        let Some((mut renderer, mut cfg)) = renderer(320, 120) else {
            eprintln!("INLINE_CARD_GPU_SKIPPED: unknown fallback, no adapter");
            return;
        };
        cfg.text_renderer = mode;
        cfg.background_opacity = 1.0;
        let marker: String = std::iter::once('\u{10eeee}')
            .chain(std::iter::repeat_n('\u{0305}', 8))
            .collect();
        let mut unknown = snapshot_of(
            20,
            4,
            format!("\x1b[8;4;9;31;41m{marker}\x1b[0m").as_bytes(),
        );
        let mut expected = snapshot_of(20, 4, "\u{2b1a}".as_bytes());
        unknown.cursor.shape = alacritty_terminal::vte::ansi::CursorShape::Hidden;
        expected.cursor.shape = alacritty_terminal::vte::ansi::CursorShape::Hidden;
        let actual = capture(
            &mut renderer,
            &cfg,
            &[pane(&unknown, 320, 120)],
            &focused(false),
        );
        let background = &renderer.card_scene.base[0];
        let [x, y] = background.pos;
        let [width, height] = background.size;
        let wanted = capture(
            &mut renderer,
            &cfg,
            &[pane(&expected, 320, 120)],
            &focused(false),
        );
        assert!(
            actual == wanted,
            "owned fallback ignores raw marks and SGR in {mode:?}"
        );
        cfg.background_opacity = 0.35;
        let translucent = capture(
            &mut renderer,
            &cfg,
            &[pane(&unknown, 320, 120)],
            &focused(false),
        );
        let ordinary = capture(
            &mut renderer,
            &cfg,
            &[pane(&expected, 320, 120)],
            &focused(false),
        );
        let (left, right) = (x.ceil() as u32, (x + width).floor() as u32);
        let (top, bottom) = (y.ceil() as u32, (y + height).floor() as u32);
        assert!(
            left < right && top < bottom,
            "fallback has a visible cell interior"
        );
        let mut ordinary_is_translucent = false;
        // The owned cell remains opaque above terminal images even when the
        // rest of the pane lets the desktop show through.
        for row in top..bottom {
            for column in left..right {
                let pixel = translucent.get_pixel(column, row);
                ordinary_is_translucent |= ordinary.get_pixel(column, row)[3] < 255;
                assert_eq!(
                    pixel[3], 255,
                    "owned cell alpha at {column},{row} in {mode:?}"
                );
                assert_eq!(
                    pixel,
                    actual.get_pixel(column, row),
                    "owned cell pixels at {column},{row} in {mode:?}"
                );
            }
        }
        assert!(
            ordinary_is_translucent,
            "ordinary cells retain pane transparency"
        );
        let bg = cfg.theme.background;
        assert!(
            actual
                .pixels()
                .any(|pixel| pixel.0[0..3] != [bg.r, bg.g, bg.b]),
            "fallback must have visible ink"
        );
        // Pixel equality alone could compare two .notdef boxes. Verify the
        // same production font database really shapes the requested symbols.
        for symbol in ['\u{25a1}', '\u{2b1a}'] {
            let family = renderer.font_family.clone();
            let mut text = TextBuffer::new(&mut renderer.font_system, Metrics::new(16.0, 20.0));
            text.set_size(Some(80.0), Some(40.0));
            text.set_text(
                &symbol.to_string(),
                &Attrs::new().family(Family::Name(&family)),
                Shaping::Advanced,
                None,
            );
            text.shape_until_scroll(&mut renderer.font_system, false);
            let glyphs: Vec<_> = text
                .layout_runs()
                .flat_map(|run| {
                    run.glyphs
                        .iter()
                        .map(|glyph| (glyph.font_id, glyph.glyph_id))
                })
                .collect();
            assert_eq!(glyphs.len(), 1, "one owned symbol must shape as one glyph");
            let (font_id, glyph_id) = glyphs[0];
            assert_ne!(glyph_id, 0, "owned symbol {symbol:?} must not be .notdef");
            let font = renderer
                .font_system
                .get_font(font_id, Default::default())
                .expect("shaped glyph font remains loaded");
            assert_eq!(
                font.as_swash().charmap().map(symbol),
                glyph_id,
                "font must cover the requested symbol, not a replacement box"
            );
        }
        eprintln!("INLINE_CARD_GPU_ACCEPTANCE: unknown fallback {mode:?}");
    }
}
}

parity_scene! {
fn fallback_cursor_blinks_above_its_background_without_raw_placeholder_ink() {
    let _serialized = gpu_test_guard();
    for mode in [TextRendererMode::Grid, TextRendererMode::Legacy] {
        let Some((mut renderer, mut cfg)) = renderer(320, 120) else {
            eprintln!("INLINE_CARD_GPU_SKIPPED: fallback cursor, no adapter");
            return;
        };
        cfg.text_renderer = mode;
        let marker: String = std::iter::once('\u{10eeee}')
            .chain(std::iter::repeat_n('\u{0305}', 8))
            .collect();
        let mut snap = snapshot_of(20, 4, format!("{marker}\r").as_bytes());
        snap.cursor.shape = alacritty_terminal::vte::ansi::CursorShape::Block;
        let on = capture(
            &mut renderer,
            &cfg,
            &[pane(&snap, 320, 120)],
            &focused(true),
        );
        let off = capture(
            &mut renderer,
            &cfg,
            &[pane(&snap, 320, 120)],
            &focused(false),
        );
        assert!(
            cursor_pixels(&on, &cfg, &snap) > cursor_pixels(&off, &cfg, &snap) + 20,
            "owned background must not cover its cursor in {mode:?}"
        );
        assert_eq!(
            renderer.pending_cursor_glyph.as_ref().unwrap().ch,
            '\u{2b1a}'
        );
        assert!(
            !renderer
                .pending_cursor_glyph
                .as_ref()
                .unwrap()
                .emoji_qualified
        );
        assert!(renderer.cursor_quad_range.is_none());
        assert!(renderer.card_cursor_quad_range.is_some());
        let again = capture(
            &mut renderer,
            &cfg,
            &[pane(&snap, 320, 120)],
            &focused(true),
        );
        assert_eq!(
            on.as_raw(),
            again.as_raw(),
            "blink returns to byte-identical pixels"
        );
        eprintln!("INLINE_CARD_GPU_ACCEPTANCE: fallback cursor {mode:?}");
    }
}
}

parity_scene! {
fn registered_poster_overwrite_removes_tiles_and_badges_in_the_same_frame() {
    let _serialized = gpu_test_guard();
    for mode in [TextRendererMode::Grid, TextRendererMode::Legacy] {
        let Some((mut renderer, mut cfg)) = renderer(1200, 400) else {
            eprintln!("INLINE_CARD_GPU_SKIPPED: registered overwrite, no adapter");
            return;
        };
        cfg.text_renderer = mode;
        let (mut cards, mut snap, nonce) = crate::inline_cards::tests::fixture();
        let poster = kettle_core::ImageData::new_with_budget(
            2,
            1,
            vec![250, 20, 60, 255, 250, 20, 60, 255],
            &kettle_core::GraphicsBudget::previews(),
        );
        cards.set_poster(nonce, poster.as_ref());
        snap.cursor.point = kettle_core::Point::new(kettle_core::Line(2), kettle_core::Column(8));
        snap.cursor.shape = alacritty_terminal::vte::ansi::CursorShape::Block;
        let mut view = pane(&snap, 1200, 400);
        view.inline_cards = Some(&cards);
        let first = capture(&mut renderer, &cfg, &[view], &focused(true));
        assert_eq!(renderer.card_scene.posters.len(), 1);
        assert_eq!(renderer.card_scene.labels.len(), 2);
        assert!(
            renderer.pending_cursor_glyph.is_none(),
            "accepted card suppresses its cursor glyph"
        );
        assert!(renderer.cursor_quad_range.is_none() && renderer.card_cursor_quad_range.is_none());
        let center = [
            cfg.padding_x + 11.0 * renderer.cell_w,
            cfg.padding_y + 2.5 * renderer.cell_h,
        ];
        let before = first.get_pixel(center[0] as u32, center[1] as u32);
        assert_eq!(&before.0[0..3], &[250, 20, 60]);
        let badges = [
            label_rects(&renderer, crate::card_scene::CardLabelKind::Brand),
            label_rects(
                &renderer,
                crate::card_scene::CardLabelKind::Harness(crate::CardHarness::ClaudeHook),
            ),
        ]
        .concat();
        assert_eq!(badges.len(), 2);
        for rect in &badges {
            assert!(distinct_colors(&first, *rect) > 1, "badge text is painted");
        }
        snap.cells
            .iter_mut()
            .find(|cell| (cell.line, cell.col) == (2, 8))
            .unwrap()
            .c = 'X';
        let mut view = pane(&snap, 1200, 400);
        view.inline_cards = Some(&cards);
        let after = capture(&mut renderer, &cfg, &[view], &focused(true));
        assert!(renderer.card_scene.posters.is_empty() && renderer.card_scene.labels.is_empty());
        assert_ne!(
            &after.get_pixel(center[0] as u32, center[1] as u32).0[0..3],
            &[250, 20, 60]
        );
        assert_eq!(renderer.pending_cursor_glyph.as_ref().unwrap().ch, 'X');
        for rect in &badges {
            assert_eq!(
                distinct_colors(&after, *rect),
                1,
                "no badge text survives the overwrite"
            );
        }
        eprintln!("INLINE_CARD_GPU_ACCEPTANCE: registered overwrite {mode:?}");
    }
}
}

parity_scene! {
fn refused_card_poster_upload_paints_status_and_recovers_on_the_next_frame() {
    let _serialized = gpu_test_guard();
    for mode in [TextRendererMode::Grid, TextRendererMode::Legacy] {
        let Some((mut renderer, mut cfg)) = renderer(1200, 400) else {
            eprintln!("INLINE_CARD_GPU_SKIPPED: upload refusal, no adapter");
            return;
        };
        cfg.text_renderer = mode;
        let (mut cards, snap, nonce) = crate::inline_cards::tests::fixture();
        let budget = kettle_core::GraphicsBudget::previews();
        let poster = kettle_core::ImageData::new_with_budget(
            2,
            1,
            vec![250, 20, 60, 255, 250, 20, 60, 255],
            &budget,
        );
        cards.set_poster(nonce, poster.as_ref());
        // Exhaust accounting only; no large VRAM allocation or performance claim.
        let mut low = 0;
        let mut high = budget.limits().process_gpu_bytes;
        while low < high {
            let middle = low + (high - low).div_ceil(2);
            if let Some(reservation) = budget.reserve_transient_gpu(middle) {
                drop(reservation);
                low = middle;
            } else {
                high = middle - 1;
            }
        }
        let exhausted = budget
            .reserve_transient_gpu(low)
            .expect("same serialized account");
        assert!(budget.reserve_transient_gpu(1).is_none());
        let mut view = pane(&snap, 1200, 400);
        view.inline_cards = Some(&cards);
        let unavailable = capture(&mut renderer, &cfg, &[view], &focused(false));
        assert!(
            renderer
                .card_posters
                .as_ref()
                .is_none_or(|posters| posters.drawn_item_indices().next().is_none())
        );
        assert_eq!(renderer.card_scene.labels.len(), 3);
        assert_eq!(renderer.painted_cards().len(), 1);
        assert_eq!(
            renderer.shown_cards().count(),
            0,
            "a refused poster leaves its card on screen without its image"
        );
        let status = label_rects(&renderer, crate::card_scene::CardLabelKind::Unavailable);
        assert_eq!(status.len(), 1);
        assert!(
            distinct_colors(&unavailable, status[0]) > 1,
            "the Unavailable status text is painted"
        );
        drop(exhausted);
        let mut view = pane(&snap, 1200, 400);
        view.inline_cards = Some(&cards);
        let recovered = capture(&mut renderer, &cfg, &[view], &focused(false));
        assert_eq!(
            renderer
                .card_posters
                .as_ref()
                .expect("recovered poster layer")
                .drawn_item_indices()
                .collect::<Vec<_>>(),
            vec![0]
        );
        assert_eq!(renderer.card_scene.labels.len(), 2);
        assert_eq!(
            renderer.shown_cards().copied().collect::<Vec<_>>(),
            renderer.painted_cards().to_vec(),
            "the image shows once its poster is uploaded"
        );
        let center = [
            cfg.padding_x + 11.0 * renderer.cell_w,
            cfg.padding_y + 2.5 * renderer.cell_h,
        ];
        assert_eq!(
            &recovered.get_pixel(center[0] as u32, center[1] as u32).0[0..3],
            &[250, 20, 60]
        );
        assert_ne!(unavailable.as_raw(), recovered.as_raw());
        eprintln!("INLINE_CARD_GPU_ACCEPTANCE: upload refusal and recovery {mode:?}");
    }
}
}

parity_scene! {
fn card_badge_labels_follow_configured_minimum_contrast_after_reload() {
    let _serialized = gpu_test_guard();
    for mode in [TextRendererMode::Grid, TextRendererMode::Legacy] {
        let Some((mut renderer, mut cfg)) = renderer(1200, 400) else {
            eprintln!("INLINE_CARD_GPU_SKIPPED: label contrast, no adapter");
            return;
        };
        cfg.text_renderer = mode;
        cfg.theme.background = Rgb::new(20, 20, 20);
        cfg.theme.foreground = cfg.theme.background;
        cfg.minimum_contrast = 0.0;
        let (mut cards, snap, nonce) = crate::inline_cards::tests::fixture();
        cards.set_poster(nonce, None);
        let mut view = pane(&snap, 1200, 400);
        view.inline_cards = Some(&cards);
        let low = capture(&mut renderer, &cfg, &[view], &focused(false));
        cfg.minimum_contrast = 4.5;
        let mut view = pane(&snap, 1200, 400);
        view.inline_cards = Some(&cards);
        let readable = capture(&mut renderer, &cfg, &[view], &focused(false));
        let bounds = [
            cfg.padding_x as u32,
            (cfg.padding_y + renderer.cell_h) as u32,
            (cfg.padding_x + 5.0 * renderer.cell_w) as u32,
            (cfg.padding_y + 3.0 * renderer.cell_h) as u32,
        ];
        let ink = |image: &image::RgbaImage| {
            (bounds[1]..bounds[3])
                .flat_map(|y| (bounds[0]..bounds[2]).map(move |x| (x, y)))
                .filter(|&(x, y)| image.get_pixel(x, y).0[0..3] != [20, 20, 20])
                .count()
        };
        assert_eq!(ink(&low), 0, "configured zero contrast remains literal");
        assert!(
            ink(&readable) > 20,
            "same retained badge now has readable ink in {mode:?}"
        );
        eprintln!("INLINE_CARD_GPU_ACCEPTANCE: label contrast reload {mode:?}");
    }
}
}

parity_scene! {
fn registered_poster_real_scroll_keeps_partial_pixels_and_offscreen_overwrite_removes_them() {
    use alacritty_terminal::grid::Scroll;
    let _serialized = gpu_test_guard();
    for mode in [TextRendererMode::Grid, TextRendererMode::Legacy] {
        let Some((mut renderer, mut cfg)) = renderer(1200, 400) else {
            eprintln!("INLINE_CARD_GPU_SKIPPED: partial scroll, no adapter");
            return;
        };
        cfg.text_renderer = mode;
        for upper_rows_offscreen in [true, false] {
            let (mut cards, mut term, nonce) =
                crate::inline_cards::tests::fixture_term(if upper_rows_offscreen { 0 } else { 6 });
            if upper_rows_offscreen {
                let mut processor: Processor = Processor::new();
                processor.advance(
                    &mut term,
                    b"\r\nordinary 0\r\nordinary 1\r\nordinary 2\r\nordinary 3\r\nordinary 4\r\nordinary 5",
                );
                term.scroll_display(Scroll::Bottom);
            } else {
                term.scroll_display(Scroll::Top);
            }
            let poster = kettle_core::ImageData::new_with_budget(
                2,
                1,
                vec![250, 20, 60, 255, 250, 20, 60, 255],
                &kettle_core::GraphicsBudget::previews(),
            );
            cards.set_poster(nonce, poster.as_ref());
            let mut snap = PaneSnapshot::default();
            snap.capture_with_card_marks(&term, true);
            let mut view = pane(&snap, 1200, 400);
            view.inline_cards = Some(&cards);
            let first = capture(&mut renderer, &cfg, &[view], &focused(false));
            assert_eq!(renderer.card_scene.posters.len(), 1);
            let visible_row = if upper_rows_offscreen { 0.5 } else { 7.5 };
            let center = [
                cfg.padding_x + 11.0 * renderer.cell_w,
                cfg.padding_y + visible_row * renderer.cell_h,
            ];
            assert_eq!(
                &first.get_pixel(center[0] as u32, center[1] as u32).0[0..3],
                &[250, 20, 60],
                "visible partial poster in {mode:?}, upper={upper_rows_offscreen}"
            );
            let mut frame = crate::inline_cards::CardFrame::default();
            cards.recognize_into(&snap, &mut frame);
            let block = &frame.blocks[0];
            let offscreen_line = if upper_rows_offscreen {
                block.line - 1
            } else {
                block.line + i32::from(block.rows)
            };
            let viewport_row = offscreen_line + snap.display_offset as i32;
            assert!(viewport_row < 0 || viewport_row >= snap.screen_lines as i32);
            let column = if upper_rows_offscreen {
                7
            } else {
                block.column
            };
            term.grid_mut()[kettle_core::Point::new(
                kettle_core::Line(offscreen_line),
                kettle_core::Column(column),
            )]
            .c = 'X';
            snap.capture_with_card_marks(&term, true);
            let mut view = pane(&snap, 1200, 400);
            view.inline_cards = Some(&cards);
            let after = capture(&mut renderer, &cfg, &[view], &focused(false));
            assert!(renderer.card_scene.posters.is_empty());
            assert!(renderer.card_scene.labels.is_empty());
            assert_ne!(
                &after.get_pixel(center[0] as u32, center[1] as u32).0[0..3],
                &[250, 20, 60],
                "offscreen context overwrite removes the poster in its next frame"
            );
        }
        eprintln!("INLINE_CARD_GPU_ACCEPTANCE: partial scroll and offscreen overwrite {mode:?}");
    }
}
}

parity_scene! {
fn exhausted_preview_account_keeps_new_terminal_windows_and_recovers_cards() {
    let _serialized = gpu_test_guard();
    for mode in [TextRendererMode::Grid, TextRendererMode::Legacy] {
        let Some((probe, mut cfg)) = renderer(1200, 400) else {
            eprintln!("INLINE_CARD_GPU_SKIPPED: new window with full previews, no adapter");
            return;
        };
        drop(probe);
        cfg.text_renderer = mode;
        let budget = kettle_core::GraphicsBudget::previews();
        // Reserve accounting only, preserving actual GPU capacity for text.
        let mut low = 0;
        let mut high = budget.limits().process_gpu_bytes;
        while low < high {
            let middle = low + (high - low).div_ceil(2);
            if let Some(reservation) = budget.reserve_transient_gpu(middle) {
                drop(reservation);
                low = middle;
            } else {
                high = middle - 1;
            }
        }
        let exhausted = budget
            .reserve_transient_gpu(low)
            .expect("serialized preview account");
        assert!(budget.reserve_transient_gpu(1).is_none());
        let mut renderer = crate::visual_parity_tests::renderer(&cfg, 1200, 400)
            .expect("preview pressure must not prevent a terminal window")
            .expect("the already-probed adapter remains available");
        let snap = snapshot_of(80, 8, b"a new terminal remains usable");
        let plain = capture(
            &mut renderer,
            &cfg,
            &[pane(&snap, 1200, 400)],
            &focused(false),
        );
        // The first text row, inside the padding, so the focused pane's
        // border cannot satisfy it.
        let text_row = [
            cfg.padding_x,
            cfg.padding_y,
            29.0 * renderer.cell_w,
            renderer.cell_h,
        ];
        assert!(
            distinct_colors(&plain, text_row) > 1,
            "terminal text is painted"
        );
        let (mut cards, snap, nonce) = crate::inline_cards::tests::fixture();
        let poster = kettle_core::ImageData::new_with_budget(
            2,
            1,
            vec![250, 20, 60, 255, 250, 20, 60, 255],
            &budget,
        );
        cards.set_poster(nonce, poster.as_ref());
        let mut view = pane(&snap, 1200, 400);
        view.inline_cards = Some(&cards);
        let unavailable = capture(&mut renderer, &cfg, &[view], &focused(false));
        let status = label_rects(&renderer, crate::card_scene::CardLabelKind::Unavailable);
        assert_eq!(status.len(), 1);
        assert!(
            distinct_colors(&unavailable, status[0]) > 1,
            "the Unavailable status text is painted"
        );
        drop(exhausted);
        let mut view = pane(&snap, 1200, 400);
        view.inline_cards = Some(&cards);
        let recovered = capture(&mut renderer, &cfg, &[view], &focused(false));
        assert!(
            !renderer
                .card_scene
                .labels
                .iter()
                .any(|label| label.kind == crate::card_scene::CardLabelKind::Unavailable)
        );
        let center = [
            cfg.padding_x + 11.0 * renderer.cell_w,
            cfg.padding_y + 2.5 * renderer.cell_h,
        ];
        assert_eq!(
            &recovered.get_pixel(center[0] as u32, center[1] as u32).0[0..3],
            &[250, 20, 60]
        );
        assert_ne!(unavailable.as_raw(), recovered.as_raw());
        eprintln!(
            "INLINE_CARD_GPU_ACCEPTANCE: new window with full previews and recovery {mode:?}"
        );
    }
}
}

parity_scene! {
/// A quick-select chip over an inline card sits above the card's poster and
/// frame, so its label stays readable on any image.
fn a_hint_chip_over_a_card_is_drawn_above_it() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(1200, 400) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    let (mut cards, snap, nonce) = crate::inline_cards::tests::fixture();
    let poster = kettle_core::ImageData::new_with_budget(
        2,
        1,
        vec![20, 200, 60, 255, 20, 200, 60, 255],
        &kettle_core::GraphicsBudget::previews(),
    );
    cards.set_poster(nonce, poster.as_ref());
    let place = cards.placements(&snap)[0];
    let mut view = pane(&snap, 1200, 400);
    view.inline_cards = Some(&cards);
    let chip = cfg.search_background.unwrap_or(cfg.theme.palette[3]);
    let near_chip = |frame: &image::RgbaImage| {
        frame
            .pixels()
            .filter(|p| {
                [(p[0], chip.r), (p[1], chip.g), (p[2], chip.b)]
                    .iter()
                    .all(|(a, b)| a.abs_diff(*b) <= 12)
            })
            .count()
    };
    let plain = capture(&mut renderer, &cfg, &[view], &focused(false));
    assert_eq!(
        near_chip(&plain),
        0,
        "nothing chip-coloured before the hint"
    );
    let mut overlay = focused(false);
    overlay.hint_labels = vec![HintLabel {
        row: usize::try_from(place.line + i32::from(place.rows) / 2).unwrap(),
        col: place.column + usize::from(place.columns) / 2,
        label: "a".to_string(),
        dim: false,
    }];
    let mut view = pane(&snap, 1200, 400);
    view.inline_cards = Some(&cards);
    let hinted = capture(&mut renderer, &cfg, &[view], &overlay);
    assert!(
        near_chip(&hinted) > 0,
        "the chip shows over the card's poster"
    );
}
}

parity_scene! {
/// A quick-select chip is cut to its pane like its label, so one at the
/// last column never paints over the next pane.
fn a_hint_chip_stays_inside_its_pane() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(1200, 400) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    let snap = snapshot_of(80, 20, b"");
    let left = pane(&snap, 600, 400);
    let mut right = pane(&snap, 600, 400);
    right.id = 2;
    right.rect = (600.0, 0.0, 600.0, 400.0);
    right.focused = false;
    // A two-letter label from the left pane's last whole column runs past
    // its edge.
    let col = ((600.0 - cfg.padding_x) / renderer.cell_w).floor() as usize - 1;
    let mut overlay = focused(false);
    overlay.hint_labels = vec![HintLabel {
        row: 1,
        col,
        label: "aa".to_string(),
        dim: false,
    }];
    let frame = capture(&mut renderer, &cfg, &[left, right], &overlay);
    let chip = cfg.search_background.unwrap_or(cfg.theme.palette[3]);
    let chip_pixels = |from: u32, to: u32| {
        (0..frame.height())
            .flat_map(|y| (from..to).map(move |x| (x, y)))
            .filter(|(x, y)| {
                let p = frame.get_pixel(*x, *y);
                [(p[0], chip.r), (p[1], chip.g), (p[2], chip.b)]
                    .iter()
                    .all(|(a, b)| a.abs_diff(*b) <= 12)
            })
            .count()
    };
    assert!(chip_pixels(0, 600) > 0, "the chip shows in its pane");
    assert_eq!(chip_pixels(600, 1200), 0, "and nowhere in the next");
}
}

parity_scene! {
/// The card a click would open gets an accent outline over its frame, and
/// only while the UI names it.
fn a_hovered_card_is_outlined_in_the_accent() {
    for font_size in [13.0, 14.0] {
        hovered_card_outline_at(font_size);
    }
}
}

fn hovered_card_outline_at(font_size: f32) {
    let _serialized = gpu_test_guard();
    let cfg = Config {
        font_size,
        ..gpu_test_config()
    };
    let Some(mut renderer) = crate::visual_parity_tests::renderer(&cfg, 1200, 400).unwrap() else {
        eprintln!("card outline at {font_size} px skipped: no GPU adapter");
        return;
    };
    let (mut cards, snap, nonce) = crate::inline_cards::tests::fixture();
    let poster = kettle_core::ImageData::new_with_budget(
        2,
        1,
        vec![20, 200, 60, 255, 20, 200, 60, 255],
        &kettle_core::GraphicsBudget::previews(),
    );
    cards.set_poster(nonce, poster.as_ref());
    let accent = renderer.ui_accent(&cfg, &cfg.theme);
    // The outermost whole pixels of the card's visible part, which the
    // outline covers whole.
    let ring = |frame: &image::RgbaImage, rect: [f32; 4]| -> (usize, usize) {
        let [x, y, width, height] = rect;
        let (x0, y0) = (x.ceil() as u32, y.ceil() as u32);
        let (x1, y1) = (
            (x + width).floor() as u32 - 1,
            (y + height).floor() as u32 - 1,
        );
        let mut cells = Vec::new();
        for px in x0..=x1 {
            cells.push((px, y0));
            cells.push((px, y1));
        }
        for py in y0..=y1 {
            cells.push((x0, py));
            cells.push((x1, py));
        }
        let lit = cells
            .iter()
            .filter(|(px, py)| {
                let p = frame.get_pixel(*px, *py);
                (p[0], p[1], p[2]) == (accent.r, accent.g, accent.b)
            })
            .count();
        (lit, cells.len())
    };
    let mut view = pane(&snap, 1200, 400);
    view.inline_cards = Some(&cards);
    let plain = capture(&mut renderer, &cfg, &[view], &focused(false));
    let card = renderer.painted_cards()[0];
    let (lit, all) = ring(&plain, card.rect);
    assert!(lit < all, "no outline before the hover");
    let mut overlay = focused(false);
    overlay.card_hover = Some(card);
    let mut view = pane(&snap, 1200, 400);
    view.inline_cards = Some(&cards);
    let hovered = capture(&mut renderer, &cfg, &[view], &overlay);
    let (lit, all) = ring(&hovered, card.rect);
    assert_eq!(lit, all, "the outline rings the card");
    // A hover the UI computed for where the card was, or for another card
    // or pane at the same spot, draws nothing.
    let [x, y, width, height] = card.rect;
    let moved = PaintedCard {
        rect: [x, y + renderer.cell_h, width, height],
        ..card
    };
    let other = PaintedCard {
        nonce: kettle_core::InlineNonce::new([9, 9, 9, 9, 9, 9]).unwrap(),
        ..card
    };
    let elsewhere = PaintedCard {
        pane: card.pane + 1,
        ..card
    };
    for stale in [moved, other, elsewhere] {
        let mut overlay = focused(false);
        overlay.card_hover = Some(stale);
        let mut view = pane(&snap, 1200, 400);
        view.inline_cards = Some(&cards);
        let frame = capture(&mut renderer, &cfg, &[view], &overlay);
        let (lit, all) = ring(&frame, stale.rect);
        assert!(lit < all, "no outline for {stale:?}");
    }
}

parity_scene! {
fn lane_play_control_changes_invalidate_retained_text() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(800, 600) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    let snap = snapshot_of(80, 30, b"");
    let lane = MediaLanePanel {
        focused: false,
        focused_control: None,
        pin_label: None,
        play: Some(MediaLanePlay::Pause),
        play_feedback: None,
        sound: Some(MediaLaneSound::Heard),
        frame: None,
        scrubber: None,
        pane: 1,
        rect: (0.0, 0.0, 800.0, 600.0),
        collapsed: false,
        title: "Video".into(),
        detail: String::new(),
        sender: MediaLaneSender::default(),
        hint: String::new(),
        position: (1, 1),
        page: None,
        document: false,
        image: None,
        status: String::new(),
        canvas: MediaCanvas::Theme,
        open_outside: false,
        open_outside_label: None,
        mode: MediaLaneMode::Rendered,
        source: None,
        copy: false,
        reload: false,
        notice: None,
        view: MediaViewport::FIT,
        tile: None,
        edge: None,
    };
    let mut overlay = focused(false);
    overlay.media_lanes.push(lane);
    capture(&mut renderer, &cfg, &[pane(&snap, 800, 600)], &overlay);
    capture(&mut renderer, &cfg, &[pane(&snap, 800, 600)], &overlay);
    let prepares = renderer.render_uploads().chrome_prepares;
    overlay.media_lanes[0].play = Some(MediaLanePlay::Play);
    capture(&mut renderer, &cfg, &[pane(&snap, 800, 600)], &overlay);
    assert!(
        renderer.render_uploads().chrome_prepares > prepares,
        "switching the retained control buffer must prepare lane text"
    );
    let prepares = renderer.render_uploads().chrome_prepares;
    capture(&mut renderer, &cfg, &[pane(&snap, 800, 600)], &overlay);
    assert_eq!(renderer.render_uploads().chrome_prepares, prepares);
}
}

parity_scene! {
/// A lane's open-outside button is drawn where its geometry puts it, a
/// button cell with its glyph like the close button, and is not there when
/// the lane does not offer it.
fn a_lane_draws_its_open_outside_button_only_when_offered() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(800, 600) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    let snap = snapshot_of(80, 30, b"");
    let viewer = |open_outside| MediaLanePanel {
        focused: false,
        focused_control: None,
        pin_label: None,
        play: None,
        play_feedback: None,
        sound: None,
        frame: None,
        scrubber: None,
        pane: 1,
        rect: (0.0, 0.0, 800.0, 600.0),
        collapsed: false,
        title: "Plot".into(),
        detail: "Image · 4×4".into(),
        sender: MediaLaneSender {
            text: "From this pane".into(),
            program: None,
            signer: None,
            unverified: false,
        },
        hint: "Keys still go to the terminal".into(),
        position: (1, 1),
        page: None,
        document: false,
        image: Some(kettle_core::ImageData::new(4, 4, vec![200; 64]).unwrap()),
        status: String::new(),
        canvas: MediaCanvas::Theme,
        open_outside,
        open_outside_label: None,
        mode: MediaLaneMode::Rendered,
        source: None,
        copy: false,

        reload: false,

        notice: None,
        view: crate::MediaViewport::FIT,
        tile: None,
        edge: None,
    };
    let cell = (renderer.cell_w, renderer.cell_h);
    let text = (renderer.overlay_text_cell_width(), renderer.metrics.line_height);
    let geometry = media_lane_geometry(&viewer(true), cell, text).expect("the lane fits");
    let open = geometry.open_outside.expect("offered");
    // The chip behind a button's glyph, on its row's text line.
    let corner = |frame: &image::RgbaImage, rect: (f32, f32, f32, f32)| {
        let rect = geometry.chip(rect);
        let p = frame.get_pixel(rect.0.ceil() as u32 + 1, rect.1.ceil() as u32 + 1);
        (p[0], p[1], p[2])
    };
    let mut overlay = focused(false);
    overlay.media_lanes = vec![viewer(true)];
    let offered = capture(&mut renderer, &cfg, &[pane(&snap, 800, 600)], &overlay);
    assert_eq!(
        corner(&offered, open),
        corner(&offered, geometry.close),
        "a button cell like close"
    );
    assert!(
        distinct_colors(&offered, [open.0, open.1, open.2, open.3]) > 1,
        "its glyph is drawn"
    );
    let mut overlay = focused(false);
    overlay.media_lanes = vec![viewer(false)];
    let plain = capture(&mut renderer, &cfg, &[pane(&snap, 800, 600)], &overlay);
    assert_ne!(
        corner(&plain, open),
        corner(&plain, geometry.close),
        "no button where none is offered"
    );
    let fallback = &mut overlay.media_lanes[0];
    fallback.image = None;
    fallback.status = "Unsupported file".into();
    let file = capture(&mut renderer, &cfg, &[pane(&snap, 800, 600)], &overlay);
    let (x, y, w, h) = geometry.image_area;
    assert!(
        distinct_colors(&file, [x + w / 2.0 - 20.0, y + h / 2.0 - 56.0, 40.0, 32.0]) > 2,
        "the file icon above the message does not depend on an external action"
    );
    let fallback = &mut overlay.media_lanes[0];
    fallback.rect.2 = 16.0 * text.0;
    fallback.pin_label = Some("Pin".into());
    fallback.open_outside = true;
    fallback.open_outside_label = Some("Show in Folder".into());
    let narrow = media_lane_geometry(fallback, cell, text).unwrap();
    assert!(narrow.open_outside.is_none());
    let button = narrow.open_outside_cta.unwrap();
    let idle = capture(&mut renderer, &cfg, &[pane(&snap, 800, 600)], &overlay);
    overlay.media_lanes[0].focused_control = Some(button);
    let active = capture(&mut renderer, &cfg, &[pane(&snap, 800, 600)], &overlay);
    let x = (button.0 + button.2 / 2.0) as u32;
    let y = button.1 as u32;
    assert_ne!(idle.get_pixel(x, y), active.get_pixel(x, y), "folder button focus ring");
    eprintln!("MEDIA_LANE_GPU_ACCEPTANCE: open-outside button");
}
}

parity_scene! {
/// A gallery's page controls are drawn at the end of the detail line, button
/// cells like close with their glyphs and the counter between; the control
/// with no page that way is drawn in the quieter color.
fn a_lane_draws_a_gallerys_page_controls() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(800, 600) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    let snap = snapshot_of(80, 30, b"");
    let viewer = |page| MediaLanePanel {
        focused: false,
        focused_control: None,
        pin_label: None,
        play: None,
        play_feedback: None,
        sound: None,
        frame: None,
        scrubber: None,
        pane: 1,
        rect: (0.0, 0.0, 800.0, 600.0),
        collapsed: false,
        title: "Plan".into(),
        detail: "Mermaid diagram · 4×4".into(),
        sender: MediaLaneSender {
            text: "You opened this from the pane".into(),
            program: None,
            signer: None,
            unverified: false,
        },
        hint: "Keys still go to the terminal".into(),
        position: (1, 1),
        page,
        document: false,
        image: Some(kettle_core::ImageData::new(4, 4, vec![200; 64]).unwrap()),
        status: String::new(),
        canvas: MediaCanvas::Theme,
        open_outside: false,
        open_outside_label: None,
        mode: MediaLaneMode::Rendered,
        source: None,
        copy: false,
        reload: false,
        notice: None,
        view: crate::MediaViewport::FIT,
        tile: None,
        edge: None,
    };
    let cells = (
        (renderer.cell_w, renderer.cell_h),
        (
            renderer.overlay_text_cell_width(),
            renderer.metrics.line_height,
        ),
    );
    let geometry = media_lane_geometry(&viewer(Some((1, 3))), cells.0, cells.1).unwrap();
    let (previous, counter, next) = (
        geometry.page_previous.expect("a gallery of three"),
        geometry.page_counter.unwrap(),
        geometry.page_next.unwrap(),
    );
    // The chip behind a button's glyph, on its row's text line.
    let corner = |frame: &image::RgbaImage, rect: (f32, f32, f32, f32)| {
        let rect = geometry.chip(rect);
        let p = frame.get_pixel(rect.0.ceil() as u32 + 1, rect.1.ceil() as u32 + 1);
        (p[0], p[1], p[2])
    };
    let area = |rect: (f32, f32, f32, f32)| [rect.0, rect.1, rect.2, rect.3];
    let mut frame = |page| {
        let mut overlay = focused(false);
        overlay.media_lanes = vec![viewer(page)];
        capture(&mut renderer, &cfg, &[pane(&snap, 800, 600)], &overlay)
    };
    let first = frame(Some((1, 3)));
    for (name, rect) in [("previous", previous), ("next", next)] {
        assert_eq!(
            corner(&first, rect),
            corner(&first, geometry.close),
            "{name}: a button cell like close"
        );
        assert!(distinct_colors(&first, area(rect)) > 1, "{name}: its glyph");
    }
    assert!(distinct_colors(&first, area(counter)) > 1, "the counter");
    // On the first page the page before is quiet and the page after is not;
    // on the second both speak.
    let second = frame(Some((2, 3)));
    let pixels = |frame: &image::RgbaImage, rect: (f32, f32, f32, f32)| {
        let (x0, y0) = (rect.0.ceil() as u32, rect.1.ceil() as u32);
        let (x1, y1) = ((rect.0 + rect.2) as u32, (rect.1 + rect.3) as u32);
        (y0..y1)
            .flat_map(|y| (x0..x1).map(move |x| (x, y)))
            .map(|(x, y)| *frame.get_pixel(x, y))
            .collect::<Vec<_>>()
    };
    assert_ne!(
        pixels(&first, previous),
        pixels(&second, previous),
        "the page before is drawn quieter on the first page"
    );
    assert_eq!(
        pixels(&first, next),
        pixels(&second, next),
        "the page after speaks on both"
    );
    let single = frame(Some((1, 1)));
    assert_ne!(
        corner(&single, previous),
        corner(&single, geometry.close),
        "no page controls for one page"
    );
    eprintln!("MEDIA_LANE_GPU_ACCEPTANCE: gallery page controls");
}
}

parity_scene! {
/// A pane's terminal paints nothing outside its rectangle: a snapshot left
/// taller than a terminal that has just shrunk for its preview lane draws no
/// glyph or cell below it, so the lane's share of the pane shows exactly
/// what it would with no text at all.
fn a_terminal_paints_nothing_outside_its_rect() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(320, 240) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    // Reverse-video rows paint cell quads; plain rows paint glyphs alone.
    let text: Vec<u8> = (0..14)
        .flat_map(|row| {
            let reverse = if row % 2 == 0 { "\x1b[7m" } else { "" };
            format!("{reverse}MMMMMMMMMMMMMMMMMMM{row}\x1b[0m\r\n").into_bytes()
        })
        .collect();
    let full = snapshot_of(30, 14, &text);
    let empty = snapshot_of(30, 14, b"");
    let carved = |snap| PaneView {
        terminal: (0.0, 0.0, 320.0, 120.0),
        ..pane(snap, 320, 240)
    };
    let drawn = capture(&mut renderer, &cfg, &[carved(&full)], &focused(false));
    let bare = capture(&mut renderer, &cfg, &[carved(&empty)], &focused(false));
    let ink_above =
        (0..120).any(|y| (0..320).any(|x| drawn.get_pixel(x, y) != bare.get_pixel(x, y)));
    assert!(ink_above, "the text inside the terminal is drawn");
    for y in 121..240 {
        for x in 0..320 {
            assert_eq!(
                drawn.get_pixel(x, y),
                bare.get_pixel(x, y),
                "({x}, {y}) is below the terminal"
            );
        }
    }
}
}

parity_scene! {
/// In source mode a lane shows its source's rows on the pane's background
/// where the image was, and the image not at all; rendered, the image.
fn a_lane_in_source_mode_shows_rows_instead_of_the_image() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(480, 320) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    let snap = snapshot_of(40, 2, b"");
    let view = || PaneView {
        terminal: (0.0, 0.0, 480.0, 40.0),
        ..pane(&snap, 480, 320)
    };
    let red = [255, 0, 0, 255];
    let lane = |mode| MediaLanePanel {
        focused: false,
        focused_control: None,
        pin_label: None,
        play: None,
        play_feedback: None,
        sound: None,
        frame: None,
        scrubber: None,
        pane: 1,
        rect: (0.0, 40.0, 480.0, 280.0),
        collapsed: false,
        title: "flow.mmd".into(),
        detail: "Mermaid diagram · 16×16".into(),
        sender: MediaLaneSender {
            text: "From this pane".into(),
            program: None,
            signer: None,
            unverified: false,
        },
        hint: "Keys still go to the terminal".into(),
        position: (1, 1),
        page: None,
        document: false,
        image: Some(kettle_core::ImageData::new(16, 16, red.repeat(16 * 16)).unwrap()),
        status: String::new(),
        canvas: MediaCanvas::Theme,
        open_outside: false,
        open_outside_label: None,
        mode,
        source: Some(MediaLaneSource {
            rows: vec!["flowchart LR".into(), "  A --> B".into()],
            first_row: 0,
            total_rows: 2,
        }),
        copy: true,

        reload: false,

        notice: None,
        view: crate::MediaViewport::FIT,
        tile: None,
        edge: None,
    };
    let reds = |image: &image::RgbaImage| {
        image
            .pixels()
            .filter(|pixel| pixel[0] > 200 && pixel[1] < 40 && pixel[2] < 40)
            .count()
    };
    let geometry = media_lane_geometry(
        &lane(MediaLaneMode::Source),
        (renderer.cell_w, renderer.cell_h),
        (
            renderer.overlay_text_cell_width(),
            renderer.metrics.line_height,
        ),
    )
    .unwrap();
    let (x, y, _, _) = geometry.image_area;
    let first_row = [
        x,
        y,
        12.0 * renderer.overlay_text_cell_width(),
        renderer.metrics.line_height,
    ];
    let mut shot = |mode| {
        let overlay = Overlay {
            media_lanes: vec![lane(mode)],
            ..focused(false)
        };
        capture(&mut renderer, &cfg, &[view()], &overlay)
    };
    let rendered = shot(MediaLaneMode::Rendered);
    assert!(reds(&rendered) >= 16 * 16, "the image is drawn");
    let source = shot(MediaLaneMode::Source);
    assert_eq!(reds(&source), 0, "the image is not");
    assert!(
        distinct_colors(&source, first_row) > 2,
        "the first source row is drawn"
    );
    let (x, y, w, h) = geometry.chip(geometry.copy.unwrap());
    let (cx, cy) = ((x + w / 2.0).round() as u32, (y + h / 2.0).round() as u32);
    let background = source.get_pixel(cx, cy);
    let ink = |x| source.get_pixel(x, cy)[1].abs_diff(background[1]) > 45;
    assert_eq!(
        (cx - 7..cx + 7).filter(|&x| ink(x) && !ink(x - 1)).count(),
        3,
        "Copy shows both overlapping squares"
    );
}
}

parity_scene! {
/// A zoomed lane draws its image larger, covering its content, and clipped
/// to it: none of it reaches the header, the footer or the terminal.
fn a_zoomed_lane_covers_its_content_and_stays_inside_it() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(480, 320) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    let snap = snapshot_of(40, 2, b"");
    let view = || PaneView {
        terminal: (0.0, 0.0, 480.0, 40.0),
        ..pane(&snap, 480, 320)
    };
    let red = [255, 0, 0, 255];
    let lane = |view| MediaLanePanel {
        focused: false,
        focused_control: None,
        pin_label: None,
        play: None,
        play_feedback: None,
        sound: None,
        frame: None,
        scrubber: None,
        pane: 1,
        rect: (0.0, 40.0, 480.0, 280.0),
        collapsed: false,
        title: "plot.png".into(),
        detail: "Image · 16×16".into(),
        sender: MediaLaneSender {
            text: "From this pane".into(),
            program: None,
            signer: None,
            unverified: false,
        },
        hint: "Keys still go to the terminal".into(),
        position: (1, 1),
        page: None,
        document: false,
        image: Some(kettle_core::ImageData::new(16, 16, red.repeat(16 * 16)).unwrap()),
        status: String::new(),
        canvas: MediaCanvas::Theme,
        open_outside: false,
        open_outside_label: None,
        mode: MediaLaneMode::Rendered,
        source: None,
        copy: true,
        reload: false,
        notice: None,
        view,
        tile: None,
        edge: None,
    };
    let geometry = |view| {
        media_lane_geometry(
            &lane(view),
            (renderer.cell_w, renderer.cell_h),
            (
                renderer.overlay_text_cell_width(),
                renderer.metrics.line_height,
            ),
        )
        .unwrap()
    };
    let fitted = geometry(crate::MediaViewport::FIT);
    let zoom = crate::MediaViewport::FIT.zoomed(32.0, fitted.fit.unwrap(), fitted.content);
    let zoomed = geometry(zoom);
    let (cx, cy, cw, ch) = zoomed.content;
    let overlay = Overlay {
        media_lanes: vec![lane(zoom)],
        ..focused(false)
    };
    let shot = capture(&mut renderer, &cfg, &[view()], &overlay);
    let (mut inside, mut outside) = (0usize, 0usize);
    for (x, y, pixel) in shot.enumerate_pixels() {
        if pixel[0] > 200 && pixel[1] < 40 && pixel[2] < 40 {
            let (x, y) = (x as f32, y as f32);
            if x >= cx && x < cx + cw && y >= cy && y < cy + ch {
                inside += 1;
            } else {
                outside += 1;
            }
        }
    }
    assert_eq!(outside, 0, "nothing past the content");
    let area = (cw * ch) as usize;
    assert!(inside * 100 >= area * 99, "{inside} of {area}: covered");

    // Zoom must sample only the displayed tile, including on retained frames.
    let mut animated = overlay;
    let lane = &mut animated.media_lanes[0];
    lane.play = Some(MediaLanePlay::PauseAnimation);
    let rgba = [[0, 255, 0, 255], [0, 0, 255, 255]].concat();
    lane.frame = Some(MediaLaneFrame {
        sheet: kettle_core::ImageData::new(2, 1, rgba).unwrap(),
        source: (0, 0, 1, 1),
        size: (16, 16),
    });
    for (column, channel) in [(0, 1), (1, 2)] {
        animated.media_lanes[0].frame.as_mut().unwrap().source.0 = column;
        let shot = capture(&mut renderer, &cfg, &[view()], &animated);
        assert_eq!(renderer.failed_animation_panes().next(), None);
        for x in [cx + 2.0, cx + cw / 2.0, cx + cw - 3.0] {
            let pixel = shot.get_pixel(x as u32, (cy + ch / 2.0) as u32);
            assert!(pixel[channel] > 245, "tile {column}, x={x}: {pixel:?}");
        }
    }
}
}

parity_scene! {
/// Sharper pixels covering a zoomed lane's view are drawn instead of its
/// own, never as well; ones that do not cover it are not drawn.
fn a_tile_that_covers_the_view_is_drawn_instead_of_the_image() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(480, 320) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    let snap = snapshot_of(40, 2, b"");
    let view = || PaneView {
        terminal: (0.0, 0.0, 480.0, 40.0),
        ..pane(&snap, 480, 320)
    };
    let (red, blue) = ([255, 0, 0, 255], [0, 0, 255, 255]);
    let lane = |view, tile| MediaLanePanel {
        focused: false,
        focused_control: None,
        pin_label: None,
        play: None,
        play_feedback: None,
        sound: None,
        frame: None,
        scrubber: None,
        pane: 1,
        rect: (0.0, 40.0, 480.0, 280.0),
        collapsed: false,
        title: "plot.png".into(),
        detail: "Image · 16×16".into(),
        sender: MediaLaneSender {
            text: "From this pane".into(),
            program: None,
            signer: None,
            unverified: false,
        },
        hint: "Keys still go to the terminal".into(),
        position: (1, 1),
        page: None,
        document: false,
        image: Some(kettle_core::ImageData::new(16, 16, red.repeat(16 * 16)).unwrap()),
        status: String::new(),
        canvas: MediaCanvas::Theme,
        open_outside: false,
        open_outside_label: None,
        mode: MediaLaneMode::Rendered,
        source: None,
        copy: true,
        reload: false,
        notice: None,
        view,
        tile,
        edge: None,
    };
    let fitted = media_lane_geometry(
        &lane(crate::MediaViewport::FIT, None),
        (renderer.cell_w, renderer.cell_h),
        (
            renderer.overlay_text_cell_width(),
            renderer.metrics.line_height,
        ),
    )
    .unwrap();
    let zoom = crate::MediaViewport::FIT.zoomed(32.0, fitted.fit.unwrap(), fitted.content);
    let tile = |coverage| {
        Some(crate::MediaLaneTile {
            image: kettle_core::ImageData::new(8, 8, blue.repeat(64)).unwrap(),
            coverage,
        })
    };
    let mut shot = |tile| {
        let overlay = Overlay {
            media_lanes: vec![lane(zoom, tile)],
            ..focused(false)
        };
        capture(&mut renderer, &cfg, &[view()], &overlay)
    };
    let count = |image: &image::RgbaImage, want: [u8; 3]| {
        image
            .pixels()
            .filter(|pixel| (0..3).all(|channel| pixel[channel].abs_diff(want[channel]) < 40))
            .count()
    };
    let covering = shot(tile((0.0, 0.0, 1.0, 1.0)));
    assert_eq!(count(&covering, [255, 0, 0]), 0, "the image is not drawn");
    assert!(count(&covering, [0, 0, 255]) > 1000, "the tile is");
    let short = shot(tile((0.49, 0.49, 0.51, 0.51)));
    assert_eq!(
        count(&short, [0, 0, 255]),
        0,
        "a tile short of the view is not"
    );
    assert!(count(&short, [255, 0, 0]) > 1000);
}
}

parity_scene! {
/// A preview lane paints its opaque panel over its share of the pane, with
/// its title, and leaves the terminal beside it as it was.
fn a_preview_lane_paints_its_panel_and_leaves_the_terminal() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(480, 320) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    let snap = snapshot_of(40, 8, b"hello");
    let view = || PaneView {
        terminal: (0.0, 0.0, 480.0, 180.0),
        ..pane(&snap, 480, 320)
    };
    let lane = MediaLanePanel {
        focused: false,
        focused_control: None,
        pin_label: None,
        play: None,
        play_feedback: None,
        sound: None,
        frame: None,
        scrubber: None,
        pane: 1,
        rect: (0.0, 180.0, 480.0, 140.0),
        collapsed: false,
        title: "Plot of the week".into(),
        detail: "Image · 2×2".into(),
        sender: MediaLaneSender {
            text: "From this pane".into(),
            program: None,
            signer: None,
            unverified: false,
        },
        hint: "Keys still go to the terminal".into(),
        position: (1, 1),
        page: None,
        document: false,
        image: Some(kettle_core::ImageData::new(2, 2, vec![255; 16]).unwrap()),
        status: String::new(),
        canvas: MediaCanvas::Theme,
        open_outside: false,
        open_outside_label: None,
        mode: MediaLaneMode::Rendered,
        source: None,
        copy: false,

        reload: false,

        notice: None,
        view: crate::MediaViewport::FIT,
        tile: None,
        edge: None,
    };
    let without = capture(&mut renderer, &cfg, &[view()], &focused(false));
    let overlay = Overlay {
        media_lanes: vec![lane],
        ..focused(false)
    };
    let with = capture(&mut renderer, &cfg, &[view()], &overlay);
    for y in 0..180 {
        for x in 0..480 {
            assert_eq!(
                with.get_pixel(x, y),
                without.get_pixel(x, y),
                "({x}, {y}) is the terminal's"
            );
        }
    }
    let panel = crate::completion_palette(&cfg.theme, cfg.theme.palette[4]).panel_bg;
    let lane_pixels = (182..320)
        .flat_map(|y| (2..480).map(move |x| (x, y)))
        .filter(|&(x, y)| {
            let p = with.get_pixel(x, y);
            (p[0], p[1], p[2]) == (panel.r, panel.g, panel.b)
        })
        .count();
    assert!(
        lane_pixels > 478 * 138 / 2,
        "the panel fills the lane: {lane_pixels}"
    );
    assert!(
        distinct_colors(&with, [8.0, 184.0, 200.0, 24.0]) > 2,
        "the title is drawn"
    );
}
}

parity_scene! {
/// A playing video's lane draws its frame in the item's place and its bar
/// under it: the part played in the accent up to where the video is, the
/// rest in the divider's color.
fn a_playing_lane_draws_its_frame_and_bar() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(480, 320) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    let snap = snapshot_of(40, 8, b"hello");
    let view = || PaneView {
        terminal: (0.0, 0.0, 480.0, 60.0),
        ..pane(&snap, 480, 320)
    };
    let lane = MediaLanePanel {
        focused: false,
        focused_control: None,
        pin_label: None,
        play: Some(crate::MediaLanePlay::Pause),
        play_feedback: None,
        sound: None,
        frame: Some(crate::MediaLaneFrame {
            sheet: kettle_core::ImageData::new(4, 2, [0, 0, 255, 255].repeat(8)).unwrap(),
            source: (0, 0, 4, 2),
            size: (160, 80),
        }),
        scrubber: Some(crate::MediaLaneScrubber {
            seekable: true,
            position_ms: 2000,
            duration_ms: 8000,
            label: "0:02 / 0:08".into(),
        }),
        pane: 1,
        rect: (0.0, 60.0, 480.0, 260.0),
        collapsed: false,
        title: "clip.mp4".into(),
        detail: "Video · 0:08".into(),
        sender: MediaLaneSender {
            text: "From this pane".into(),
            program: None,
            signer: None,
            unverified: false,
        },
        hint: "Keys still go to the terminal".into(),
        position: (1, 1),
        page: None,
        document: false,
        image: Some(kettle_core::ImageData::new(2, 2, vec![255; 16]).unwrap()),
        status: String::new(),
        canvas: MediaCanvas::Theme,
        open_outside: false,
        open_outside_label: None,
        mode: MediaLaneMode::Rendered,
        source: None,
        copy: false,
        reload: false,
        notice: None,
        view: crate::MediaViewport::FIT,
        tile: None,
        edge: None,
    };
    let geometry = media_lane_geometry(
        &lane,
        (renderer.cell_w, renderer.cell_h),
        (
            renderer.overlay_text_cell_width(),
            renderer.metrics.line_height,
        ),
    )
    .expect("the lane fits");
    let bar = geometry.scrubber.expect("a bar under the picture");
    let picture = geometry.image.expect("the frame in the item's place");
    let overlay = Overlay {
        media_lanes: vec![lane],
        ..focused(false)
    };
    let frame = capture(&mut renderer, &cfg, &[view()], &overlay);
    let palette = crate::completion_palette(&cfg.theme, cfg.theme.palette[4]);
    let at = |x: f32, y: f32| {
        let p = frame.get_pixel(x as u32, y as u32);
        (p[0], p[1], p[2])
    };
    let middle = bar.1 + bar.3 / 2.0;
    let accent = (palette.emphasis.r, palette.emphasis.g, palette.emphasis.b);
    let divider = (palette.divider.r, palette.divider.g, palette.divider.b);
    assert_eq!(at(bar.0 + bar.2 * 0.1, middle), accent, "played");
    assert_eq!(at(bar.0 + bar.2 * 0.6, middle), divider, "to come");
    assert_eq!(at(bar.0 + bar.2 * 0.95, middle), divider, "to come");
    let center = at(picture.0 + picture.2 / 2.0, picture.1 + picture.3 / 2.0);
    assert!(
        center.2 > 200 && center.0 < 40,
        "the frame, blue: {center:?}"
    );

    let mut player = overlay;
    player.media_lanes[0].pin_label = Some("Pin".into());
    player.media_lanes[0].rect = (0.0, 0.0, 480.0, 320.0);
    let geometry = media_lane_geometry_scaled(
        &player.media_lanes[0],
        (renderer.cell_w, renderer.cell_h),
        (
            renderer.overlay_text_cell_width(),
            renderer.metrics.line_height,
        ),
        renderer.scale,
    )
    .unwrap();
    let play = geometry.play.unwrap();
    let timeline = geometry.scrubber.unwrap();
    assert!(play.3 >= 44.0 && timeline.3 >= 24.0);
    let painted = capture(&mut renderer, &cfg, &[view()], &player);
    let primary =
        crate::media_transport::paint(&player.media_lanes[0], &geometry, palette, None, false, 1.0)
            .unwrap()
            .shapes[0]
            .fill;
    let fill = [primary[0], primary[1], primary[2]].map(|v| (v * 255.0).round() as i32);
    let mut glyph_pixels = 0;
    for y in (play.1 + play.3 / 2.0 - 10.0) as u32..(play.1 + play.3 / 2.0 + 10.0) as u32 {
        for x in (play.0 + play.2 / 2.0 - 8.0) as u32..(play.0 + play.2 / 2.0 + 8.0) as u32 {
            let pixel = painted.get_pixel(x, y);
            glyph_pixels += usize::from(
                (0..3)
                    .map(|c| (pixel[c] as i32 - fill[c]).abs())
                    .sum::<i32>()
                    > 96,
            );
        }
    }
    assert!(
        glyph_pixels > 20,
        "white Play/Pause icon is visible on the dark player strip"
    );
    for control in [geometry.theater.unwrap(), geometry.fullscreen.unwrap()] {
        let white = (control.1 as u32..(control.1 + control.3) as u32)
            .flat_map(|y| (control.0 as u32..(control.0 + control.2) as u32).map(move |x| (x, y)))
            .filter(|&(x, y)| painted.get_pixel(x, y).0[..3].iter().all(|&v| v > 220))
            .count();
        assert!(white > 30, "display control has a visible vector outline");
        let center = painted.get_pixel(
            (control.0 + control.2 / 2.0) as u32,
            (control.1 + control.3 / 2.0) as u32,
        );
        assert!(
            center.0[..3].iter().all(|&v| v < 40),
            "outlined icons have an open center, not letter glyphs"
        );
    }
    assert!(
        painted
            .get_pixel((play.0 + 3.0) as u32, (play.1 + play.3 / 2.0) as u32)
            .0[..3]
            .iter()
            .all(|&v| v < 40),
        "Play has no accent-filled disc"
    );
    player.media_lanes[0].play = Some(MediaLanePlay::Stop);
    let stop = capture(&mut renderer, &cfg, &[view()], &player);
    assert!(
        stop.get_pixel(
            (play.0 + play.2 / 2.0 + 5.0) as u32,
            (play.1 + play.3 / 2.0 - 5.0) as u32
        )
        .0[..3]
            .iter()
            .all(|&v| v > 220),
        "silent preview advertises Stop with a square"
    );
    player.media_lanes[0].play = Some(MediaLanePlay::Pause);
    player.media_lanes[0].focused_control = Some(play);
    let keyboard_focus = capture(&mut renderer, &cfg, &[view()], &player);
    let edge = keyboard_focus.get_pixel((play.0 + 1.0) as u32, (play.1 + play.3 / 2.0) as u32);
    assert!(
        edge.0[..3].iter().all(|&v| v > 220),
        "keyboard focus is visible above the dark transport"
    );
    player.media_lanes[0].focused_control = None;
    capture(&mut renderer, &cfg, &[view()], &player);
    let prepares = renderer.text_prepares;
    let writes = renderer.rounded_surfaces.upload_counts().buffer_writes;
    player.media_lanes[0].scrubber.as_mut().unwrap().position_ms += 100;
    let progressed = capture(&mut renderer, &cfg, &[view()], &player);
    assert_eq!(
        renderer.text_prepares, prepares,
        "progress-only updates reuse prepared text"
    );
    if renderer.backend() == RendererBackend::Gpu {
        assert!(renderer.rounded_surfaces.upload_counts().buffer_writes > writes);
    }
    player.media_pointer = Some((timeline.0 + timeline.2 / 2.0, timeline.1 + timeline.3 / 2.0));
    let hovered = capture(&mut renderer, &cfg, &[view()], &player);
    let changed = (timeline.1 as u32..(timeline.1 + timeline.3) as u32)
        .flat_map(|y| (timeline.0 as u32..(timeline.0 + timeline.2) as u32).map(move |x| (x, y)))
        .filter(|&(x, y)| progressed.get_pixel(x, y) != hovered.get_pixel(x, y))
        .count();
    assert!(
        changed > 100,
        "thin timeline grows and reveals its thumb on hover"
    );
    assert_eq!(
        renderer.text_prepares, prepares,
        "timeline hover does not reshape text"
    );
    for scale in [1.0, 1.25, 2.0] {
        let mut scaled = crate::visual_parity_tests::renderer_with(
            &cfg,
            (480.0 * scale) as u32,
            (320.0 * scale) as u32,
            scale,
            false,
        )
        .unwrap()
        .unwrap();
        player.media_pointer = None;
        player.media_lanes[0].rect = (0.0, 0.0, 480.0 * scale, 320.0 * scale);
        player.media_lanes[0].play = Some(MediaLanePlay::Play);
        player.media_lanes[0].play_feedback = Some(MediaLanePlay::Play);
        let geometry = media_lane_geometry_scaled(
            &player.media_lanes[0],
            (scaled.cell_w, scaled.cell_h),
            (scaled.overlay_text_cell_width(), scaled.metrics.line_height),
            scale,
        )
        .unwrap();
        let circle = geometry.play_feedback.unwrap().0;
        let rendered = capture(&mut scaled, &cfg, &[view()], &player);
        let white: Vec<_> = (circle.1.floor() as u32..(circle.1 + circle.3).ceil() as u32)
            .flat_map(|y| {
                (circle.0.floor() as u32..(circle.0 + circle.2).ceil() as u32).map(move |x| (x, y))
            })
            .filter(|&(x, y)| rendered.get_pixel(x, y).0[..3].iter().all(|&v| v > 220))
            .collect();
        assert!(white.len() > 20);
        let min_x = white.iter().map(|p| p.0).min().unwrap() as f32;
        let max_x = white.iter().map(|p| p.0).max().unwrap() as f32 + 1.0;
        let min_y = white.iter().map(|p| p.1).min().unwrap() as f32;
        let max_y = white.iter().map(|p| p.1).max().unwrap() as f32 + 1.0;
        assert!(
            ((min_y + max_y) / 2.0 - (circle.1 + circle.3 / 2.0)).abs() < 0.8,
            "central Play is vertically centered at scale {scale}: {min_y}..{max_y} in {circle:?}"
        );
        let offset = ((min_x + max_x) / 2.0 - (circle.0 + circle.2 / 2.0)) / circle.2;
        assert!(
            (0.02..0.065).contains(&offset),
            "central Play has a small rightward optical offset at scale {scale}: {offset}"
        );
        let height = max_y - min_y;
        let expected_height = circle.3 * 0.42;
        // Solid-white coverage omits antialiased edges, with driver-dependent
        // rounding of a pixel per edge and fractional rectangle bounds.
        assert!(
            (height - expected_height).abs() <= 2.5,
            "central Play has consistent visible proportions at scale {scale}: {height} vs {expected_height}"
        );
    }
    for viewer in [false, true] {
        let lane = &mut player.media_lanes[0];
        lane.rect = (0.0, 60.0, 480.0, 260.0);
        lane.pin_label = viewer.then(|| "Pin".into());
        lane.play = Some(MediaLanePlay::PlayAnimation);
        lane.play_feedback = None;
        lane.scrubber = None;
        for _ in 0..2 {
            capture(&mut renderer, &cfg, &[view()], &player);
            assert_eq!(renderer.animation_slots, [(1, viewer, 0)]);
            assert_eq!(renderer.failed_animation_panes().next(), None);
            renderer.discard_hidden_animations();
            assert!(renderer.animation_slots.is_empty() && renderer.last_scene.is_none());
            assert!(if viewer { renderer.viewer_img.is_none() } else { renderer.lane_img.is_none() });
        }
    }
}
}

parity_scene! {
fn disabled_wallpaper_discards_late_worker_frames() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(32, 32) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    cfg.background_type = kettle_config::BackgroundType::Solid;
    for cached in [true, false] {
        renderer.bg_image_cache = cached.then(|| BgImageAnim {
            path: "old".into(),
            blur: 0,
            frames: Vec::new(),
            opaque_frames: Vec::new(),
            gaps: Vec::new(),
            started: std::time::Instant::now(),
            error: None,
            retries: 0,
        });
        renderer.bg_image_pending = Some(("old".into(), 0, 1));
        let (sender, _jobs) = std::sync::mpsc::sync_channel(1);
        let (results, receiver) = std::sync::mpsc::channel();
        renderer.bg_image_worker = Some(BgImageWorker {
            sender,
            receiver,
            busy: Arc::new(std::sync::atomic::AtomicBool::new(true)),
        });
        capture(&mut renderer, &cfg, &[], &focused(false));
        assert!(renderer.bg_image_cache.is_none());
        assert!(
            results
                .send(BgImageResult {
                    path: "old".into(),
                    blur_radius: 0,
                    generation: 1,
                    frames: vec![BgFrame {
                        image: BgImage {
                            width: 1,
                            height: 1,
                            rgba: vec![255; 4],
                        },
                        gap_ms: 0,
                    }],
                    error: None,
                })
                .is_ok()
        );
        capture(&mut renderer, &cfg, &[], &focused(false));
        assert!(renderer.bg_image_pending.is_none());
        assert!(
            renderer
                .bg_image_worker
                .as_ref()
                .unwrap()
                .try_recv()
                .is_none(),
            "disabled backgrounds retained decoded frames"
        );
    }
}
}

parity_scene! {
fn horizontal_translucent_active_surface_matches_terminal_pixels() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(400, 160) else {
        eprintln!("TAB_SURFACE_GPU_SKIP: no adapter");
        return;
    };
    cfg.background_opacity = 0.86;
    cfg.close_button_on_tab = false;
    let snap = snapshot_of(20, 4, b"\x1b[?25l");
    for name in ["TokyoNight Night", "TokyoNight Day"] {
        cfg.theme = kettle_config::Theme::by_name(name);
        for pos in [
            kettle_config::TabBarPos::Top,
            kettle_config::TabBarPos::Bottom,
        ] {
            cfg.tab_bar_pos = pos;
            for in_titlebar in [false, true] {
                let y = if pos == kettle_config::TabBarPos::Bottom {
                    132.0
                } else {
                    0.0
                };
                let mut tabs = TabBar::hidden();
                tabs.y = y;
                tabs.height = 28.0;
                tabs.in_titlebar = in_titlebar;
                tabs.band = (0.0, y, 400.0, 28.0);
                tabs.segments.push(TabSeg {
                    idx: 0,
                    rect: (78.0, y, 160.0, 28.0),
                    title_rect: (86.0, y, 100.0, 28.0),
                    hint: None,
                    close: (0.0, 0.0, 0.0, 0.0),
                    title: String::new(),
                    path: None,
                    active: true,
                    activity: TabActivity::Normal,
                });
                let mut terminal = pane(&snap, 400, 160);
                terminal.rect = (0.0, if y == 0.0 { 28.0 } else { 0.0 }, 400.0, 132.0);
                terminal.terminal = terminal.rect;
                let shot =
                    capture_with_tabs(&mut renderer, &cfg, &[terminal], &focused(false), &tabs);
                let background = shot.get_pixel(300, 80);
                assert_eq!(background[3], (0.86_f32 * 255.0).round() as u8);
                assert_eq!(
                    shot.get_pixel(158, y as u32 + 14),
                    background,
                    "{name}, {pos:?}, titlebar={in_titlebar}: tab and terminal RGBA must match"
                );
            }
        }
    }
    if renderer.backend() == RendererBackend::Gpu {
        eprintln!("TAB_SURFACE_GPU_PASS: {:?}", renderer.gpu().adapter_info());
    }
}
}

parity_scene! {
fn regression_active_close_glyph_contrasts_with_its_tab_surface() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(320, 160) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    cfg.theme = kettle_config::Theme::by_name("Builtin Dark");
    cfg.background_type = kettle_config::BackgroundType::Starfield;
    // The parity passes build separate renderers, so a running starfield
    // clock would draw its stars at a different time in each pass.
    cfg.background_animation = kettle_config::BackgroundAnimation::Off;
    cfg.chrome_background = kettle_config::ChromeBackground::Black;
    let mut tabs = TabBar::hidden();
    tabs.height = 40.0;
    tabs.segments.push(TabSeg {
        idx: 0,
        rect: (0.0, 0.0, 200.0, 40.0),
        title_rect: (0.0, 0.0, 150.0, 40.0),
        hint: None,
        close: (150.0, 0.0, 40.0, 40.0),
        title: "Tab".into(),
        path: None,
        active: true,
        activity: TabActivity::Normal,
    });
    let shot = capture_with_tabs(&mut renderer, &cfg, &[], &focused(false), &tabs);
    let background = shot.get_pixel(156, 6);
    let bg = Rgb::new(background[0], background[1], background[2]);
    let best = (155..185)
        .flat_map(|x| (5..35).map(move |y| (x, y)))
        .map(|(x, y)| {
            let p = shot.get_pixel(x, y);
            color::contrast_ratio(Rgb::new(p[0], p[1], p[2]), bg)
        })
        .fold(1.0_f64, f64::max);
    assert!(best >= 2.9, "painted close glyph: {best:.3}:1");
}
}

parity_scene! {
fn inactive_dark_text_on_white_retains_contrast_at_the_shipped_sizes() {
    let _serialized = gpu_test_guard();
    for mode in [TextRendererMode::Grid, TextRendererMode::Legacy] {
        for size in [13.0, 14.0] {
            let mut cfg = gpu_test_config();
            cfg.font_size = size;
            cfg.text_renderer = mode;
            cfg.show_titlebar = false;
            cfg.theme.background = Rgb::new(255, 255, 255);
            cfg.theme.foreground = Rgb::new(0, 0, 0);
            cfg.unfocused_split_opacity = 0.1;
            cfg.cursor_unfocused_style = kettle_config::CursorUnfocusedStyle::Hidden;
            let Some(mut renderer) = crate::visual_parity_tests::renderer(&cfg, 400, 160).unwrap() else {
                eprintln!("inactive light {mode:?} at {size} px skipped: no GPU adapter");
                return;
            };
            let snap = snapshot_of(20, 4, b"    M");
            let other = snapshot_of(20, 4, b"");
            let mut view = pane(&snap, 200, 160);
            view.focused = false;
            let mut second = pane(&other, 200, 160);
            second.id = 2;
            second.rect.0 = 200.0;
            second.terminal.0 = 200.0;
            let shot = capture(&mut renderer, &cfg, &[view, second], &focused(false));
            let (ox, oy) =
                pane_grid_origin((0.0, 0.0, 200.0, 160.0), (cfg.padding_x, cfg.padding_y));
            let best = (oy as u32..(oy + renderer.cell_h).ceil() as u32)
                .flat_map(|y| {
                    ((ox + 3.0 * renderer.cell_w) as u32
                        ..(ox + 6.0 * renderer.cell_w).ceil() as u32)
                        .map(move |x| (x, y))
                })
                .map(|(x, y)| {
                    let p = shot.get_pixel(x, y);
                    color::contrast_ratio(Rgb::new(p[0], p[1], p[2]), cfg.theme.background)
                })
                .fold(1.0_f64, f64::max);
            assert!(best >= 4.5, "{mode:?} at {size} px: {best:.3}:1");
        }
    }
}
}

parity_scene! {
fn regression_inactive_color_emoji_dim_grid() {
    for size in [13.0, 14.0] {
        inactive_color_emoji_dim(TextRendererMode::Grid, size);
    }
}
}

parity_scene! {
fn regression_inactive_color_emoji_dim_legacy() {
    for size in [13.0, 14.0] {
        inactive_color_emoji_dim(TextRendererMode::Legacy, size);
    }
}
}

fn inactive_color_emoji_dim(mode: TextRendererMode, font_size: f32) {
    let _serialized = gpu_test_guard();
    let mut cfg = gpu_test_config();
    cfg.font_size = font_size;
    cfg.text_renderer = mode;
    // Per-pane titlebars sit over the first row and change color with focus.
    cfg.show_titlebar = false;
    cfg.theme.background = Rgb::new(0, 0, 0);
    cfg.theme.foreground = Rgb::new(255, 255, 255);
    cfg.unfocused_split_opacity = 1.0;
    cfg.inactive_color_offset = 1.0;
    cfg.inactive_bg_color_offset = 1.0;
    // Compare text dimming only: unfocused panes otherwise draw a hollow cursor.
    cfg.cursor_unfocused_style = kettle_config::CursorUnfocusedStyle::Hidden;
    let Some(mut renderer) = crate::visual_parity_tests::renderer(&cfg, 400, 160).unwrap() else {
        eprintln!("inactive {mode:?} text at {font_size} px skipped: no GPU adapter");
        return;
    };
    let snap = snapshot_of(20, 4, "\u{1f600}  M".as_bytes());
    let other = snapshot_of(20, 4, b"");
    let shot = |renderer: &mut Renderer, cfg: &Config, active| {
        let mut view = pane(&snap, 200, 160);
        view.focused = active;
        let mut second = pane(&other, 200, 160);
        second.id = 2;
        second.rect.0 = 200.0;
        second.terminal.0 = 200.0;
        second.focused = !active;
        capture(renderer, cfg, &[view, second], &focused(false))
    };
    let active = shot(&mut renderer, &cfg, true);
    let color_font_available = {
        let Renderer {
            pane_buffers,
            swash,
            font_system,
            ..
        } = &mut renderer;
        pane_buffers[0].layout_runs().any(|run| {
            run.glyphs.iter().any(|glyph| {
                swash
                    .get_image_uncached(font_system, glyph.physical((0.0, 0.0), 1.0).cache_key)
                    .is_some_and(|image| image.content == glyphon::cosmic_text::SwashContent::Color)
            })
        })
    };
    if !color_font_available {
        eprintln!("no color emoji font on this host; skipped");
        return;
    }
    let undimmed = shot(&mut renderer, &cfg, false);
    let (ox, oy) = pane_grid_origin((0.0, 0.0, 200.0, 160.0), (cfg.padding_x, cfg.padding_y));
    let (cw, ch) = (renderer.cell_w, renderer.cell_h);
    let row = |image: &image::RgbaImage| {
        image::imageops::crop_imm(
            image,
            ox as u32,
            oy as u32,
            (8.0 * cw).ceil() as u32,
            ch.ceil() as u32,
        )
        .to_image()
    };
    assert_eq!(
        row(&active),
        row(&undimmed),
        "zero dimming leaves the text unchanged"
    );
    let emoji_pixels: Vec<_> = (oy as u32..(oy + renderer.cell_h) as u32)
        .flat_map(|y| (ox as u32..(ox + 2.0 * renderer.cell_w) as u32).map(move |x| (x, y)))
        .filter(|&(x, y)| {
            let p = active.get_pixel(x, y);
            p[0].max(p[1]).max(p[2]) - p[0].min(p[1]).min(p[2]) > 50
        })
        .collect();
    assert!(emoji_pixels.len() > 10, "fixture must render a color emoji");
    for offsets in [false, true] {
        cfg.unfocused_split_opacity = if offsets { 1.0 } else { 0.1 };
        cfg.inactive_color_offset = if offsets { 0.1 } else { 1.0 };
        let inactive = shot(&mut renderer, &cfg, false);
        let brightness = |image: &image::RgbaImage| -> u64 {
            emoji_pixels
                .iter()
                .map(|&(x, y)| {
                    image.get_pixel(x, y).0[..3]
                        .iter()
                        .map(|&v| u64::from(v))
                        .sum::<u64>()
                })
                .sum()
        };
        assert!(
            brightness(&inactive) < brightness(&active) * 3 / 4,
            "{mode:?} offsets={offsets}: inactive color emoji must dim"
        );
        // Legacy's emoji advance can move the following M off the cell grid.
        let text_x = (ox + 3.0 * cw) as u32;
        let text_end = (ox + 8.0 * cw) as u32;
        let best = (oy as u32..(oy + renderer.cell_h) as u32)
            .flat_map(|y| (text_x..text_end).map(move |x| (x, y)))
            .map(|(x, y)| {
                let p = inactive.get_pixel(x, y);
                color::contrast_ratio(Rgb::new(p[0], p[1], p[2]), cfg.theme.background)
            })
            .fold(1.0_f64, f64::max);
        // Legacy keeps continuous glyph positions, so anti-aliasing can leave
        // no pixel at full coverage; dimming text like a bitmap would fall far
        // below either bound.
        let floor = if mode == TextRendererMode::Grid {
            4.5
        } else {
            4.3
        };
        assert!(best >= floor, "{mode:?} ordinary text: {best:.3}:1");
        assert_eq!(
            inactive,
            shot(&mut renderer, &cfg, false),
            "cached frame retains dimming"
        );
        assert_eq!(
            row(&active),
            row(&shot(&mut renderer, &cfg, true)),
            "focus restores the color emoji"
        );
    }
}

parity_scene! {
fn regression_inactive_decorations_keep_the_glyph_contrast_floor() {
    let _serialized = gpu_test_guard();
    for mode in [TextRendererMode::Grid, TextRendererMode::Legacy] {
        let Some((probe, mut cfg)) = renderer(400, 160) else {
            eprintln!("no GPU adapter on this host; skipped");
            return;
        };
        drop(probe);
        cfg.text_renderer = mode;
        cfg.theme.background = Rgb::new(0, 0, 0);
        cfg.theme.foreground = Rgb::new(255, 255, 255);
        cfg.unfocused_split_opacity = 0.1;
        let mut renderer = crate::visual_parity_tests::renderer(&cfg, 400, 160)
            .unwrap()
            .unwrap();
        let snap = snapshot_of(20, 4, b"\x1b[4;9mM");
        let other = snapshot_of(20, 4, b"");
        let mut view = pane(&snap, 200, 160);
        view.focused = false;
        let mut second = pane(&other, 200, 160);
        second.id = 2;
        second.rect.0 = 200.0;
        second.terminal.0 = 200.0;
        let shot = capture(&mut renderer, &cfg, &[view, second], &focused(false));
        let x = (cfg.padding_x + renderer.cell_w * 0.5) as u32;
        for (name, dy) in [
            ("underline", renderer.cell_h - 2.0),
            ("strikeout", renderer.cell_h * 0.5),
        ] {
            let y = (cfg.padding_y + dy) as u32;
            let best = (y.saturating_sub(1)..=y + 1)
                .map(|y| {
                    let p = shot.get_pixel(x, y);
                    color::contrast_ratio(Rgb::new(p[0], p[1], p[2]), cfg.theme.background)
                })
                .fold(1.0_f64, f64::max);
            assert!(best >= 4.5, "{mode:?} {name}: {best:.3}:1");
        }
    }
}
}

parity_scene! {
fn regression_inactive_images_cards_and_preview_lanes_dim() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(1200, 600) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    cfg.theme.background = Rgb::new(0, 0, 0);
    cfg.unfocused_split_opacity = 0.4;
    let (mut cards, snap, nonce) = crate::inline_cards::tests::fixture();
    let white = kettle_core::ImageData::new(16, 16, vec![255; 16 * 16 * 4]).unwrap();
    cards.set_poster(nonce, Some(&white));
    let images = [kettle_core::Placement {
        abs_line: snap.history_origin + 6,
        col: 30,
        cell_cols: 4,
        cell_rows: 1,
        x_offset_cells: 0.0,
        y_offset_cells: 0.0,
        display_cols: 4.0,
        display_rows: 1.0,
        img: white.clone(),
        source_rect: None,
        source_crop: None,
        id: None,
        placement_id: 0,
        natural_size: false,
        raster_grid_top: None,
        resize_geometry: None,
        z: 0,
    }];
    let lane = MediaLanePanel {
        focused: false,
        focused_control: None,
        pin_label: None,
        play: None,
        play_feedback: None,
        sound: None,
        frame: None,
        scrubber: None,
        pane: 1,
        rect: (0.0, 200.0, 1200.0, 300.0),
        collapsed: false,
        title: "Preview".into(),
        detail: String::new(),
        sender: MediaLaneSender::default(),
        hint: String::new(),
        position: (1, 1),
        page: None,
        document: false,
        image: Some(white),
        status: String::new(),
        canvas: MediaCanvas::Theme,
        open_outside: false,
        open_outside_label: None,
        mode: MediaLaneMode::Rendered,
        source: None,
        copy: false,
        reload: false,
        notice: None,
        view: MediaViewport::FIT,
        tile: None,
        edge: None,
    };
    let geometry = media_lane_geometry(
        &lane,
        (renderer.cell_w, renderer.cell_h),
        (
            renderer.overlay_text_cell_width(),
            renderer.metrics.line_height,
        ),
    )
    .unwrap();
    let (lx, ly, lw, lh) = geometry.image_area;
    let lane_pixel = ((lx + lw * 0.5) as u32, (ly + lh * 0.5) as u32);
    let overlay = Overlay {
        media_lanes: vec![lane],
        ..focused(false)
    };
    let other = snapshot_of(20, 4, b"");
    let shot = |renderer: &mut Renderer, cfg: &Config, active| {
        let mut view = pane(&snap, 1200, 500);
        view.terminal.3 = 200.0;
        view.inline_cards = Some(&cards);
        view.images = &images;
        view.focused = active;
        let mut second = pane(&other, 1200, 100);
        second.id = 2;
        second.rect.1 = 500.0;
        second.terminal.1 = 500.0;
        second.focused = !active;
        capture(renderer, cfg, &[view, second], &overlay)
    };
    let active = shot(&mut renderer, &cfg, true);
    let card = renderer.painted_cards()[0].rect;
    let samples = [
        (
            "inline image",
            (
                (cfg.padding_x + 32.0 * renderer.cell_w) as u32,
                (cfg.padding_y + 6.5 * renderer.cell_h) as u32,
            ),
        ),
        (
            "card poster",
            (
                (card[0] + card[2] * 0.5) as u32,
                (card[1] + card[3] * 0.5) as u32,
            ),
        ),
        ("preview lane", lane_pixel),
    ];
    let mut failures = Vec::new();
    for offsets in [false, true] {
        cfg.unfocused_split_opacity = if offsets { 1.0 } else { 0.4 };
        cfg.inactive_color_offset = if offsets { 0.4 } else { 1.0 };
        let inactive = shot(&mut renderer, &cfg, false);
        for (name, (x, y)) in samples {
            let bright = active.get_pixel(x, y)[0];
            let dim = inactive.get_pixel(x, y)[0];
            assert!(bright > 220, "fixture {name} pixel ({x},{y}) was {bright}");
            if dim >= bright - 20 {
                failures.push(format!("{name} offsets={offsets}: {bright} -> {dim}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("; "));
}
}

parity_scene! {
fn ime_preedit_single_glyph_survives_solid_block_cursor() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(320, 120) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    cfg.cursor_blink = false;
    cfg.theme.cursor = cfg.theme.foreground;
    let snap = snapshot_of(20, 4, b"W\r\x1b[2 q");
    for mode in [TextRendererMode::Grid, TextRendererMode::Legacy] {
        cfg.text_renderer = mode;
        let mut overlay = focused(true);
        overlay.ime_preedit = Some(ImePreedit {
            text: "a".into(),
            row: 0,
            col: 0,
        });
        let glyph = capture(&mut renderer, &cfg, &[pane(&snap, 320, 120)], &overlay);
        overlay.ime_preedit.as_mut().unwrap().text = " ".into();
        let blank = capture(&mut renderer, &cfg, &[pane(&snap, 320, 120)], &overlay);
        let cell = |image: &image::RgbaImage| {
            image::imageops::crop_imm(
                image,
                cfg.padding_x.ceil() as u32,
                cfg.padding_y.ceil() as u32,
                renderer.cell_w.floor() as u32,
                renderer.cell_h.floor() as u32,
            )
            .to_image()
        };
        assert!(
            cell(&glyph) != cell(&blank),
            "composition glyph hidden in {mode:?}"
        );
        assert!(
            cursor_pixels(&blank, &cfg, &snap) > 0,
            "composition caret must remain visible in {mode:?}"
        );
    }
}
}

parity_scene! {
fn ime_preedit_narrow_cells_cover_the_shaped_text() {
    let _serialized = gpu_test_guard();
    let mut cfg = gpu_test_config();
    cfg.cell_width = 0.5;
    let Some(mut renderer) = crate::visual_parity_tests::renderer(&cfg, 320, 120).unwrap() else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    let first = snapshot_of(40, 4, b"WWWWWWWWWWWWWWWW\r");
    let second = snapshot_of(40, 4, b"iiiiiiiiiiiiiiii\r");
    let overlay = Overlay {
        ime_preedit: Some(ImePreedit {
            text: "abcd".into(),
            row: 0,
            col: 0,
        }),
        ..focused(false)
    };
    for mode in [TextRendererMode::Grid, TextRendererMode::Legacy] {
        cfg.text_renderer = mode;
        let a = capture(&mut renderer, &cfg, &[pane(&first, 320, 120)], &overlay);
        let b = capture(&mut renderer, &cfg, &[pane(&second, 320, 120)], &overlay);
        let shaped_width = renderer.ime_buffer.layout_runs().next().unwrap().line_w;
        assert!(shaped_width > 4.0 * renderer.cell_w);
        let x0 = cfg.padding_x.ceil() as u32;
        let y0 = cfg.padding_y.ceil() as u32;
        let x1 = (cfg.padding_x + shaped_width).floor() as u32;
        let y1 = (cfg.padding_y + renderer.cell_h).floor() as u32;
        for y in y0..y1 {
            for x in x0..x1 {
                assert_eq!(
                    a.get_pixel(x, y),
                    b.get_pixel(x, y),
                    "terminal text leaked through shaped IME extent at {x},{y} in {mode:?}"
                );
            }
        }
    }
}
}

parity_scene! {
fn ime_preedit_screenshot_hides_existing_glyphs_and_retains_cursor() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(320, 120) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    cfg.padding_x = 8.0;
    cfg.padding_y = 8.0;
    let first = snapshot_of(20, 4, b"WWWW\r");
    let second = snapshot_of(20, 4, b"iiii\r");
    for mode in [TextRendererMode::Grid, TextRendererMode::Legacy] {
        cfg.text_renderer = mode;
        for cursor in [false, true] {
            let mut overlay = focused(cursor);
            overlay.ime_preedit = Some(ImePreedit {
                text: "abcd".into(),
                row: 0,
                col: 0,
            });
            let a = capture(&mut renderer, &cfg, &[pane(&first, 320, 120)], &overlay);
            let b = capture(&mut renderer, &cfg, &[pane(&second, 320, 120)], &overlay);
            let x0 = cfg.padding_x.ceil() as u32;
            let y0 = cfg.padding_y.ceil() as u32;
            let x1 = (cfg.padding_x + 4.0 * renderer.cell_w).floor() as u32;
            let y1 = (cfg.padding_y + renderer.cell_h).floor() as u32;
            for y in y0..y1 {
                for x in x0..x1 {
                    assert_eq!(
                        a.get_pixel(x, y),
                        b.get_pixel(x, y),
                        "underlying text leaked through IME at {x},{y} in {mode:?}"
                    );
                }
            }
            assert!(
                distinct_colors(
                    &b,
                    [x0 as f32, y0 as f32, (x1 - x0) as f32, (y1 - y0) as f32]
                ) > 2,
                "screenshot must include composition text"
            );
            if cursor {
                assert!(
                    cursor_pixels(&b, &cfg, &second) > 0,
                    "cursor must remain visible over preedit"
                );
            }
            overlay.ime_preedit = None;
            let closed = capture(&mut renderer, &cfg, &[pane(&second, 320, 120)], &overlay);
            assert_ne!(b, closed, "closing composition must repaint its row");
            assert!(!renderer.ime_prepared);
        }
    }
}
}

parity_scene! {
fn grapheme_positive_scalars_do_not_displace_the_next_cell_in_either_renderer() {
    let _serial = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(640, 180) else {
        eprintln!("GRAPHEME_GPU_SKIP: no adapter");
        return;
    };
    cfg.text_renderer = TextRendererMode::Grid;
    let reference = snapshot_of(20, 4, b"\x1b[?2027h  X\x1b[?25l");
    let expected = capture(
        &mut renderer,
        &cfg,
        &[pane(&reference, 640, 180)],
        &focused(false),
    );
    let snap = snapshot_of(
        20,
        4,
        "\x1b[?2027h\u{1f469}\u{200d}\u{1f4bb}X\x1b[?2027l\x1b[?25l".as_bytes(),
    );
    let x = (cfg.padding_x + renderer.cell_w * 2.0).round() as u32;
    let y = cfg.padding_y.round() as u32;
    let width = renderer.cell_w.ceil() as u32;
    let height = renderer.cell_h.ceil() as u32;
    let crop =
        |image: &image::RgbaImage| image::imageops::crop_imm(image, x, y, width, height).to_image();
    let expected_cell = crop(&expected);
    assert!(
        expected_cell
            .pixels()
            .any(|p| *p != *expected_cell.get_pixel(0, 0)),
        "reference X has ink"
    );
    for mode in [TextRendererMode::Grid, TextRendererMode::Legacy] {
        cfg.text_renderer = mode;
        let actual = capture(
            &mut renderer,
            &cfg,
            &[pane(&snap, 640, 180)],
            &focused(false),
        );
        assert!(
            crop(&actual) == expected_cell,
            "{mode:?} must keep X at column 2"
        );
    }
    if renderer.backend() == RendererBackend::Gpu {
        eprintln!("GRAPHEME_GPU_PASS: {:?}", renderer.gpu().adapter_info());
    }
}
}

parity_scene! {
fn emoji_ink_is_fitted_without_changing_grid_widths_or_baselines() {
    let _serial = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(640, 180) else {
        eprintln!("EMOJI_SIZING_GPU_SKIP: no adapter");
        return;
    };
    // Both glyphs are in the bundled font. Restrict the font database so
    // portable pixel coverage cannot accidentally depend on an OS emoji face.
    renderer.font_system =
        FontSystem::new_with_locale_and_db("en-US".into(), fontdb::Database::new());
    load_bundled_font(&mut renderer.font_system, kettle_config::font::REGULAR);
    renderer.text_symbol_family = None;
    for mode in [TextRendererMode::Grid, TextRendererMode::Legacy] {
        cfg.text_renderer = mode;
        for clustered in [false, true] {
            for emoji in ["\u{26a1}", "\u{a9}\u{fe0f}"] {
                let input = format!(
                    "\x1b[?2027{}{}X\x1b[?25l",
                    if clustered { 'h' } else { 'l' },
                    emoji
                );
                let snap = snapshot_of(20, 4, input.as_bytes());
                let _image = capture(
                    &mut renderer,
                    &cfg,
                    &[pane(&snap, 640, 180)],
                    &focused(false),
                );
                let glyph = &renderer.glyph_instances[0];
                let columns = if clustered || emoji.starts_with('\u{26a1}') {
                    2
                } else {
                    1
                };
                // Drawn 1:1, in whole pixels, as large as the cell's emoji
                // box allows at the image's aspect ratio.
                let area = super::fonts::emoji_box((
                    cfg.padding_x,
                    cfg.padding_y,
                    columns as f32 * renderer.cell_w,
                    renderer.cell_h,
                ));
                let [x, y, w, h] =
                    super::fonts::fit_emoji_pixels(area, (glyph.size[0], glyph.size[1]))
                        .expect("the emoji fits its cell");
                assert_eq!(glyph.uv_size, glyph.size, "{mode:?} {clustered} {emoji:?}");
                assert_eq!(
                    glyph.pos,
                    [x as f32, y as f32],
                    "{mode:?} {clustered} {emoji:?}"
                );
                assert_eq!(glyph.size, [w as f32, h as f32]);
                assert_eq!(snap.cells.iter().find(|c| c.c == 'X').unwrap().col, columns);
                let baseline = renderer.pane_buffers[0]
                    .layout_runs()
                    .next()
                    .unwrap()
                    .line_y;
                let _cached = capture(
                    &mut renderer,
                    &cfg,
                    &[pane(&snap, 640, 180)],
                    &focused(false),
                );
                assert_eq!(
                    renderer.pane_buffers[0]
                        .layout_runs()
                        .next()
                        .unwrap()
                        .line_y,
                    baseline
                );
            }
        }
    }
}
}

parity_scene! {
fn grapheme_vs15_prefers_a_monochrome_face() {
    use image::GenericImageView;
    let _serial = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(640, 180) else {
        eprintln!("GRAPHEME_VS15_GPU_SKIP: no adapter");
        return;
    };
    let Some(_) = renderer.text_symbol_family else {
        eprintln!("GRAPHEME_VS15_GPU_SKIP: no text-symbol face");
        return;
    };
    cfg.theme.foreground = Rgb::new(255, 255, 255);
    cfg.theme.background = Rgb::new(0, 0, 0);
    // VS15 after VS16 keeps the widened cluster; VS15 directly after a wide
    // variation base narrows it to one cell, as wcwidth measures it. Either way
    // the text presentation draws with a monochrome face.
    for (sequence, after_x) in [
        ("\u{2764}\u{fe0f}\u{fe0e}", 3),
        ("\u{231a}\u{fe0e}", 2),
        ("\u{1f600}\u{fe0e}", 3),
    ] {
        let text = format!("\x1b[?2027h{sequence}X\x1b[?25l");
        let snap = snapshot_of(20, 4, text.as_bytes());
        assert_eq!(snap.cursor.point.column.0, after_x, "{sequence:?}");
        let frame = capture(
            &mut renderer,
            &cfg,
            &[pane(&snap, 640, 180)],
            &focused(false),
        );
        let cropped = image::imageops::crop_imm(
            &frame,
            cfg.padding_x.round() as u32,
            cfg.padding_y.round() as u32,
            (renderer.cell_w * 2.0).ceil() as u32,
            renderer.cell_h.ceil() as u32,
        );
        let colored = cropped
            .pixels()
            .filter(|(_, _, p)| {
                p.0[..3].iter().max().unwrap() - p.0[..3].iter().min().unwrap() > 30
            })
            .count();
        let ink = cropped
            .pixels()
            .filter(|(_, _, p)| p.0[..3].iter().any(|c| *c > 80))
            .count();
        if renderer.backend() == RendererBackend::Gpu {
            eprintln!(
            "GRAPHEME_VS15_GPU: colored={colored} ink={ink} adapter={:?}",
            renderer.gpu().adapter_info()
        );
        }
        assert!(ink > 0, "text glyph must be visible");
        assert_eq!(
            colored, 0,
            "the last VS15 must override an earlier VS16's colored presentation"
        );
    }
}
}

parity_scene! {
fn grapheme_unsupported_zwj_emoji_uses_one_image_and_keeps_the_next_cell_clear() {
    use super::geometry::GridGlyphCell;
    let _serial = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(640, 180) else {
        eprintln!("GRAPHEME_ZWJ_GPU_SKIP: no adapter");
        return;
    };
    let reference = snapshot_of(20, 4, b"\x1b[?2027h  X\x1b[?25l");
    let expected = capture(
        &mut renderer,
        &cfg,
        &[pane(&reference, 640, 180)],
        &focused(false),
    );
    // Both are Extended_Pictographic, but woman-ZWJ-cat has no joined glyph
    // in the usual platform emoji fonts. It still owns exactly two cells.
    for marks in [String::new(), "\u{301}".repeat(30)] {
        let text = format!("\x1b[?2027h\u{1f469}{marks}\u{200d}\u{1f408}X\x1b[?25l");
        let snap = snapshot_of(20, 4, text.as_bytes());
        let actual = capture(
            &mut renderer,
            &cfg,
            &[pane(&snap, 640, 180)],
            &focused(false),
        );
        let keys: Vec<_> = renderer.pane_buffers[0]
            .layout_runs()
            .flat_map(|r| r.glyphs.iter())
            .filter(|g| {
                GridGlyphCell::from_metadata(g.metadata)
                    .is_some_and(|c| c.column == 0 && c.clustered)
            })
            .map(|g| g.physical((0., 0.), 1.).cache_key)
            .collect();
        let visible = keys
            .iter()
            .filter(|key| {
                renderer
                    .swash
                    .get_image(&mut renderer.font_system, **key)
                    .as_ref()
                    .is_some_and(|i| i.placement.width > 0 && i.placement.height > 0)
            })
            .count();
        if renderer.backend() == RendererBackend::Gpu {
            eprintln!(
            "GRAPHEME_ZWJ_GPU: visible_images={visible} adapter={:?}",
            renderer.gpu().adapter_info()
        );
        }
        assert_eq!(
            visible, 1,
            "unsupported joined emoji must use one replacement, never decomposed images"
        );
        let crop = |i: &image::RgbaImage| {
            image::imageops::crop_imm(
                i,
                (cfg.padding_x + renderer.cell_w * 2.).round() as u32,
                cfg.padding_y.round() as u32,
                renderer.cell_w.ceil() as u32,
                renderer.cell_h.ceil() as u32,
            )
            .to_image()
        };
        assert!(
            crop(&actual) == crop(&expected),
            "cluster must not cover the following X"
        );
    }
}
}

parity_scene! {
/// Mode 2027 flags every printed cell. On the grid renderer a row of single
/// ASCII scalars is shaped as a whole, as with the mode off, and a row with
/// a cluster keeps its cells' places; the legacy renderer, which places a
/// row without them continuously, keeps every grapheme row's cells.
fn grapheme_mode_shapes_ascii_rows_whole_on_the_grid_renderer() {
    use super::geometry::GridGlyphCell;
    let _serial = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(640, 180) else {
        eprintln!("GRAPHEME_ASCII_ROWS_SKIP: no adapter");
        return;
    };
    let snap = snapshot_of(
        20,
        4,
        "\x1b[?2027hstd::cout;\r\ne\u{301}x\x1b[?25l".as_bytes(),
    );
    for (mode, ascii_row_placed) in [
        (TextRendererMode::Grid, false),
        (TextRendererMode::Legacy, true),
    ] {
        cfg.text_renderer = mode;
        let _frame = capture(
            &mut renderer,
            &cfg,
            &[pane(&snap, 640, 180)],
            &focused(false),
        );
        let placed = |line: usize| {
            renderer.pane_buffers[0]
                .layout_runs()
                .filter(|run| run.line_i == line)
                .flat_map(|run| run.glyphs.iter())
                .any(|glyph| GridGlyphCell::from_metadata(glyph.metadata).is_some())
        };
        assert_eq!(placed(0), ascii_row_placed, "{mode:?}: the ASCII row");
        assert!(placed(1), "{mode:?}: the row with a cluster");
    }
}
}

parity_scene! {
/// Mode 2027 flags every printed cell as a grapheme, but only a cell that
/// holds more than one scalar is a cluster to the renderer.
fn grapheme_mode_marks_only_multi_scalar_cells_as_clusters() {
    use super::geometry::GridGlyphCell;
    let _serial = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(640, 180) else {
        eprintln!("GRAPHEME_SINGLE_SCALAR_GPU_SKIP: no adapter");
        return;
    };
    cfg.text_renderer = TextRendererMode::Grid;
    let snap = snapshot_of(20, 4, "\x1b[?2027hstd::cout; e\u{301}\x1b[?25l".as_bytes());
    let _frame = capture(
        &mut renderer,
        &cfg,
        &[pane(&snap, 640, 180)],
        &focused(false),
    );
    let mut cells = std::collections::BTreeMap::new();
    for run in renderer.pane_buffers[0].layout_runs() {
        for glyph in run.glyphs.iter().filter(|_| run.line_i == 0) {
            if let Some(cell) = GridGlyphCell::from_metadata(glyph.metadata) {
                cells.insert(cell.column, cell.clustered);
            }
        }
    }
    eprintln!("GRAPHEME_SINGLE_SCALAR_GPU: cells={cells:?}");
    for column in [0, 3, 4, 9] {
        assert_eq!(
            cells.get(&column),
            Some(&false),
            "column {column} holds one scalar"
        );
    }
    assert_eq!(cells.get(&11), Some(&true), "e + U+0301 is a cluster");
}
}

parity_scene! {
/// A cell holding one scalar draws the same with or without mode 2027: the
/// `::` ligature keeps both colons, and a block cursor over a glyph whose ink
/// overhangs its cell is not narrowed to that cell.
fn grapheme_mode_draws_single_scalar_cells_as_without_it() {
    let _serial = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(640, 180) else {
        eprintln!("GRAPHEME_SINGLE_SCALAR_GPU_SKIP: no adapter");
        return;
    };
    cfg.text_renderer = TextRendererMode::Grid;
    cfg.theme.foreground = Rgb::new(255, 255, 255);
    cfg.theme.background = Rgb::new(0, 0, 0);
    cfg.theme.cursor = Rgb::new(0, 255, 0);
    cfg.theme.cursor_text = Rgb::new(255, 0, 0);
    let frame = |renderer: &mut Renderer, text: &str, cursor: bool| {
        let snap = snapshot_of(20, 4, text.as_bytes());
        let frame = capture(renderer, &cfg, &[pane(&snap, 640, 180)], &focused(cursor));
        if cursor {
            assert!(
                renderer.pending_cursor_glyph.is_some(),
                "{text:?}: block cursor must be exercised"
            );
        }
        frame
    };
    // U+F120 is a Nerd Font icon about 1.7 cells wide in the bundled face.
    for (body, cursor) in [
        ("std::cout;\x1b[?25l", false),
        ("std::cout;\x1b[1;5H\x1b[2 q", true),
        ("\u{f120}   \x1b[1;1H\x1b[2 q", true),
    ] {
        let plain = frame(&mut renderer, &format!("\x1b[?2027l{body}"), cursor);
        if body.starts_with('\u{f120}') {
            // The case only tests something while the icon's ink reaches
            // past its own cell: the next cell holds a space.
            let (cw, ch) = (renderer.cell_w, renderer.cell_h);
            let x0 = (cfg.padding_x + cw).ceil() as u32;
            let x1 = (cfg.padding_x + 2.0 * cw).floor() as u32;
            let (y0, y1) = (cfg.padding_y as u32, (cfg.padding_y + ch) as u32);
            let overhang = (x0..x1)
                .flat_map(|x| (y0..y1).map(move |y| (x, y)))
                .filter(|&(x, y)| plain.get_pixel(x, y).0[..3] != [0, 0, 0])
                .count();
            assert!(overhang > 0, "fixture: U+F120 must overhang its cell");
        }
        let clustered = frame(&mut renderer, &format!("\x1b[?2027h{body}"), cursor);
        let differing = plain
            .pixels()
            .zip(clustered.pixels())
            .filter(|(a, b)| a != b)
            .count();
        eprintln!("GRAPHEME_SINGLE_SCALAR_GPU: {body:?} differing={differing}");
        assert_eq!(differing, 0, "{body:?}: mode 2027 changed the drawing");
    }
}
}

parity_scene! {
fn grapheme_replacement_stays_consistent_under_a_cursor_on_cached_frames() {
    let _serial = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(640, 180) else {
        eprintln!("GRAPHEME_CURSOR_GPU_SKIP: no adapter");
        return;
    };
    let reference = snapshot_of(20, 4, b"\x1b[?2027h  X\x1b[?25l");
    let expected = capture(
        &mut renderer,
        &cfg,
        &[pane(&reference, 640, 180)],
        &focused(false),
    );
    let snap = snapshot_of(
        20,
        4,
        "\x1b[?2027h\u{1f469}\u{200d}\u{1f408}X\x1b[1;1H\x1b[2 q".as_bytes(),
    );
    for repeat in 0..3 {
        let frame = capture(
            &mut renderer,
            &cfg,
            &[pane(&snap, 640, 180)],
            &focused(true),
        );
        assert!(
            renderer.pending_cursor_glyph.is_some(),
            "block cursor must be exercised"
        );
        let keys: Vec<_> = renderer
            .cursor_glyph_buffer
            .layout_runs()
            .flat_map(|r| r.glyphs.iter())
            .map(|g| g.physical((0., 0.), 1.).cache_key)
            .collect();
        let count = keys
            .iter()
            .filter(|key| {
                renderer
                    .swash
                    .get_image_uncached(&mut renderer.font_system, **key)
                    .as_ref()
                    .is_some_and(|i| i.placement.width > 0 && i.placement.height > 0)
            })
            .count();
        assert_eq!(
            count, 1,
            "cursor on frame {repeat} must draw the same single replacement as the pane"
        );
        let crop = |image: &image::RgbaImage| {
            image::imageops::crop_imm(
                image,
                (cfg.padding_x + renderer.cell_w * 2.).round() as u32,
                cfg.padding_y.round() as u32,
                renderer.cell_w.ceil() as u32,
                renderer.cell_h.ceil() as u32,
            )
            .to_image()
        };
        assert!(
            crop(&frame) == crop(&expected),
            "cursor must not overwrite the following cell"
        );
    }
    if renderer.backend() == RendererBackend::Gpu {
        eprintln!(
        "GRAPHEME_CURSOR_GPU_PASS: {:?}",
        renderer.gpu().adapter_info()
    );
    }
}
}

parity_scene! {
fn grapheme_prefixes_keep_the_first_spacing_glyph_visible_in_its_cell() {
    let _serial = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(640, 180) else {
        eprintln!("GRAPHEME_PREFIX_GPU_SKIP: no adapter");
        return;
    };
    cfg.theme.foreground = Rgb::new(255, 255, 255);
    cfg.theme.background = Rgb::new(0, 0, 0);
    // A prepended concatenation mark takes its own cell (wcwidth), so its
    // cluster is two cells wide; a leading virama adds nothing.
    for (prefix, base, after_x) in [
        ("\u{600}", "A", 3),
        ("\u{605}", "A", 3),
        ("\u{70f}", "A", 3),
        ("\u{94d}", "\u{915}", 2),
    ] {
        let reference = snapshot_of(20, 4, format!("\x1b[?2027h{base}X\x1b[?25l").as_bytes());
        let expected = capture(
            &mut renderer,
            &cfg,
            &[pane(&reference, 640, 180)],
            &focused(false),
        );
        let baseline = renderer.pane_buffers[0]
            .layout_runs()
            .next()
            .unwrap()
            .line_y
            .round() as i32;
        let snap = snapshot_of(
            20,
            4,
            format!("\x1b[?2027h{prefix}{base}X\x1b[?25l").as_bytes(),
        );
        assert_eq!(snap.cursor.point.column.0, after_x, "{prefix:?}");
        let actual = capture(
            &mut renderer,
            &cfg,
            &[pane(&snap, 640, 180)],
            &focused(false),
        );
        let delta = renderer.pane_buffers[0]
            .layout_runs()
            .next()
            .unwrap()
            .line_y
            .round() as i32
            - baseline;
        let mut ink = 0;
        let mut retained = 0;
        for y in cfg.padding_y.round() as u32..(cfg.padding_y + renderer.cell_h * 2.).ceil() as u32
        {
            for x in cfg.padding_x.round() as u32..(cfg.padding_x + renderer.cell_w).round() as u32
            {
                if expected.get_pixel(x, y).0[..3].iter().all(|c| *c > 220) {
                    ink += 1;
                    let actual_y = y as i32 + delta;
                    if actual_y >= 0
                        && actual_y < actual.height() as i32
                        && actual.get_pixel(x, actual_y as u32).0[..3]
                            .iter()
                            .all(|c| *c > 180)
                    {
                        retained += 1;
                    }
                }
            }
        }
        eprintln!("GRAPHEME_PREFIX_GPU: prefix={prefix:?} base={base:?} retained={retained}/{ink}");
        assert!(
            ink > 0 && retained * 10 >= ink * 9,
            "prefix displaced or hid the spacing glyph"
        );
    }
    if renderer.backend() == RendererBackend::Gpu {
        eprintln!(
        "GRAPHEME_PREFIX_GPU_PASS: {:?}",
        renderer.gpu().adapter_info()
    );
    }
}
}

parity_scene! {
fn grapheme_prefix_cursor_anchors_the_spacing_glyph_on_cached_frames() {
    let _serial = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(640, 180) else {
        eprintln!("GRAPHEME_PREFIX_CURSOR_GPU_SKIP: no adapter");
        return;
    };
    for (prefix, base) in [
        ("\u{600}", "A"),
        ("\u{605}", "A"),
        ("\u{70f}", "A"),
        ("\u{94d}", "\u{915}"),
    ] {
        let reference = snapshot_of(
            20,
            4,
            format!("\x1b[?2027h{base}X\x1b[1;1H\x1b[2 q").as_bytes(),
        );
        capture(
            &mut renderer,
            &cfg,
            &[pane(&reference, 640, 180)],
            &focused(true),
        );
        let cursor = renderer
            .pending_cursor_glyph
            .as_ref()
            .expect("reference block cursor");
        let glyph = renderer
            .cursor_glyph_buffer
            .layout_runs()
            .flat_map(|r| r.glyphs.iter())
            .find(|g| g.start == 0)
            .unwrap();
        let expected = glyph.physical((cursor.x, 0.), 1.).x;
        let snap = snapshot_of(
            20,
            4,
            format!("\x1b[?2027h{prefix}{base}X\x1b[1;1H\x1b[2 q").as_bytes(),
        );
        for frame in 0..3 {
            capture(
                &mut renderer,
                &cfg,
                &[pane(&snap, 640, 180)],
                &focused(true),
            );
            let cursor = renderer
                .pending_cursor_glyph
                .as_ref()
                .expect("prefixed block cursor");
            let glyph = renderer
                .cursor_glyph_buffer
                .layout_runs()
                .flat_map(|r| r.glyphs.iter())
                .find(|g| g.start <= prefix.len() && prefix.len() < g.end)
                .expect("spacing glyph under cursor");
            assert_eq!(
                glyph.physical((cursor.x, 0.), 1.).x,
                expected,
                "{prefix:?} cursor frame {frame}"
            );
        }
    }
    if renderer.backend() == RendererBackend::Gpu {
        eprintln!(
        "GRAPHEME_PREFIX_CURSOR_GPU_PASS: {:?}",
        renderer.gpu().adapter_info()
    );
    }
}
}

parity_scene! {
fn grapheme_trailing_blank_colors_reuse_the_shaped_row() {
    let _serial = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(320, 120) else {
        eprintln!("GRAPHEME_CACHE_GPU_SKIP: no adapter");
        return;
    };
    let first = snapshot_of(20, 4, b"\x1b[?2027hA     \x1b[?25l");
    let before = capture(
        &mut renderer,
        &cfg,
        &[pane(&first, 320, 120)],
        &focused(false),
    );
    let keys = renderer.pane_line_keys[0].clone();
    let second = snapshot_of(20, 4, b"\x1b[?2027hA\x1b[31m     \x1b[?25l");
    let after = capture(
        &mut renderer,
        &cfg,
        &[pane(&second, 320, 120)],
        &focused(false),
    );
    assert_eq!(renderer.pane_line_keys[0], keys);
    assert_eq!(renderer.pane_buffers[0].lines[0].text(), "A ");
    assert_eq!(
        before, after,
        "changing the foreground of cut blanks has no ink"
    );
}
}

parity_scene! {
fn the_block_cursor_makes_the_same_presentation_choice_as_the_pane() {
    let _serial = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(320, 120) else {
        eprintln!("CURSOR_PRESENTATION_GPU_SKIP: no adapter");
        return;
    };
    let Some(family) = renderer.text_symbol_family else {
        eprintln!("CURSOR_PRESENTATION_GPU_SKIP: no text-symbol face");
        return;
    };
    for qualified in [false, true] {
        let text = format!(
            "\u{23fa}{}\x1b[1G\x1b[2 q",
            if qualified { "\u{fe0f}" } else { "" }
        );
        let snap = snapshot_of(20, 4, text.as_bytes());
        capture(
            &mut renderer,
            &cfg,
            &[pane(&snap, 320, 120)],
            &focused(true),
        );
        let cursor = renderer
            .pending_cursor_glyph
            .as_ref()
            .expect("block cursor");
        assert_eq!(cursor.emoji_qualified, qualified);
        if !qualified {
            assert_eq!(
                cursor.attrs.as_attrs().family,
                glyphon::Family::Name(family)
            );
        }
        // A cell the pane drew from a fitted image (an emoji, or a face's
        // U+23FA wider than its cell) is redrawn from the pane's own images,
        // and the glyphon cursor buffer is not shaped.
        let mut ink = 0;
        if renderer.cursor_emoji_bounds.is_some() {
            let cell = renderer
                .emoji_cells
                .iter()
                .find(|cell| cell.line == 0 && cell.column == 0)
                .expect("the pane's images of the cursor cell");
            for image in &renderer.glyph_instances
                [cell.instances.start as usize..cell.instances.end as usize]
            {
                ink += 1;
                if !qualified {
                    assert_eq!(image.kind, 1, "a monochrome image");
                }
            }
        } else {
            let glyphs: Vec<_> = renderer
                .cursor_glyph_buffer
                .layout_runs()
                .flat_map(|run| run.glyphs.iter())
                .map(|g| g.physical((0., 0.), 1.).cache_key)
                .collect();
            for key in glyphs {
                if let Some(image) = renderer
                    .swash
                    .get_image_uncached(&mut renderer.font_system, key)
                    && image.placement.width > 0
                    && image.placement.height > 0
                {
                    ink += 1;
                    if !qualified {
                        assert_ne!(image.content, glyphon::SwashContent::Color);
                    }
                }
            }
        }
        assert!(ink > 0, "cursor symbol has visible ink");
        let pane = renderer.pane_buffers[0].lines[0].attrs_list().get_span(0);
        if !qualified {
            assert_eq!(pane.family, glyphon::Family::Name(family));
        } else if let Some(emoji) = renderer.emoji_family {
            assert_eq!(pane.family, glyphon::Family::Name(emoji));
            assert_eq!(cursor.attrs.as_attrs().family, glyphon::Family::Name(emoji));
        }
    }
}
}

parity_scene! {
fn a_qualified_text_default_symbol_draws_in_the_colour_emoji_face() {
    let _serial = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(320, 120) else {
        eprintln!("EMOJI_PRESENTATION_GPU_SKIP: no adapter");
        return;
    };
    let Some(family) = renderer.emoji_family else {
        eprintln!("EMOJI_PRESENTATION_GPU_SKIP: no colour-emoji face");
        return;
    };
    // Text faces carry U+2764 and U+263A as monochrome symbols; U+FE0F asks
    // for the emoji, and the cascade alone would pick the text glyph.
    let snap = snapshot_of(
        20,
        4,
        "\u{2764}\u{fe0f} \u{263a}\u{fe0f}\x1b[?25l".as_bytes(),
    );
    capture(
        &mut renderer,
        &cfg,
        &[pane(&snap, 320, 120)],
        &focused(true),
    );
    let line = &renderer.pane_buffers[0].lines[0];
    assert_eq!(
        line.attrs_list().get_span(0).family,
        glyphon::Family::Name(family)
    );
    let keys: Vec<_> = renderer.pane_buffers[0]
        .layout_runs()
        .filter(|run| run.line_i == 0)
        .flat_map(|run| run.glyphs.iter())
        .map(|g| g.physical((0., 0.), 1.).cache_key)
        .collect();
    let colour = keys
        .into_iter()
        .filter(|key| {
            renderer
                .swash
                .get_image_uncached(&mut renderer.font_system, *key)
                .is_some_and(|image| {
                    image.placement.width > 0
                        && image.placement.height > 0
                        && image.content == glyphon::SwashContent::Color
                })
        })
        .count();
    assert_eq!(colour, 2, "both qualified symbols draw in colour");
}
}

parity_scene! {
fn grapheme_cells_do_not_change_other_legacy_rows() {
    let _serial = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(640, 180) else {
        eprintln!("GRAPHEME_LEGACY_GPU_SKIP: no adapter");
        return;
    };
    cfg.text_renderer = TextRendererMode::Legacy;
    cfg.font_ligatures = true;
    let first = snapshot_of(40, 5, b"ffi -> === a\x1b[1mb\x1b[0mc\r\n\x1b[?25l");
    let before = capture(
        &mut renderer,
        &cfg,
        &[pane(&first, 640, 180)],
        &focused(false),
    );
    let second = snapshot_of(
        40,
        5,
        "ffi -> === a\x1b[1mb\x1b[0mc\r\n\x1b[?2027h\u{1f469}\u{200d}\u{1f4bb}\x1b[?25l".as_bytes(),
    );
    let after = capture(
        &mut renderer,
        &cfg,
        &[pane(&second, 640, 180)],
        &focused(false),
    );
    let crop = |image: &image::RgbaImage| {
        image::imageops::crop_imm(
            image,
            cfg.padding_x.round() as u32,
            cfg.padding_y.round() as u32,
            (renderer.cell_w * 20.).ceil() as u32,
            renderer.cell_h.ceil() as u32,
        )
        .to_image()
    };
    assert!(
        crop(&before) == crop(&after),
        "an unrelated Legacy row must retain its pixels when another row gains a grapheme"
    );
}
}

parity_scene! {
fn special_attribute_colors_render_only_when_enabled_and_override_ansi_on_request() {
    use alacritty_terminal::term::cell::Flags;
    use image::GenericImageView;
    let _serial = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(320, 120) else {
        eprintln!("SPECIAL_COLOR_GPU_SKIP: no adapter");
        return;
    };
    cfg.minimum_contrast = 1.0;
    cfg.theme.foreground = Rgb::new(255, 255, 255);
    cfg.theme.background = Rgb::new(0, 0, 0);
    cfg.theme.palette[2] = Rgb::new(0, 255, 0);
    cfg.theme.palette[10] = Rgb::new(0, 255, 0);
    let x = cfg.padding_x.round() as u32;
    let y = cfg.padding_y.round() as u32;
    let width = renderer.cell_w.ceil() as u32;
    let height = renderer.cell_h.ceil() as u32;
    let ink = |frame: &image::RgbaImage, red: bool| {
        image::imageops::crop_imm(frame, x, y, width, height)
            .pixels()
            .filter(|(_, _, p)| {
                let [r, g, b, _] = p.0;
                if red {
                    r > 70 && u16::from(r) > u16::from(g) * 2 && u16::from(r) > u16::from(b) * 2
                } else {
                    g > 70 && u16::from(g) > u16::from(r) * 2 && u16::from(g) > u16::from(b) * 2
                }
            })
            .count()
    };
    for mode in [TextRendererMode::Grid, TextRendererMode::Legacy] {
        cfg.text_renderer = mode;
        let plain = snapshot_of(20, 4, b"\x1b[1mA\x1b[?25l");
        let expected = capture(
            &mut renderer,
            &cfg,
            &[pane(&plain, 320, 120)],
            &focused(false),
        );
        let stored = snapshot_of(20, 4, b"\x1b]5;0;#ff0000\x07\x1b[1mA\x1b[?25l");
        let inactive = capture(
            &mut renderer,
            &cfg,
            &[pane(&stored, 320, 120)],
            &focused(false),
        );
        assert_eq!(
            expected, inactive,
            "{mode:?}: setting a special color must not enable it"
        );
        for (sgr, override_ansi, want_red) in [
            ("1", false, true),
            ("1;32", false, false),
            ("1;32", true, true),
        ] {
            let text = format!(
                "\x1b]5;0;#ff0000\x07\x1b]6;0;1\x07{}\x1b[{sgr}mA\x1b[?25l",
                if override_ansi {
                    "\x1b]106;5;1\x07"
                } else {
                    ""
                }
            );
            let snap = snapshot_of(20, 4, text.as_bytes());
            assert!(
                snap.cells
                    .iter()
                    .find(|c| c.c == 'A')
                    .unwrap()
                    .flags
                    .contains(Flags::BOLD)
            );
            let frame = capture(
                &mut renderer,
                &cfg,
                &[pane(&snap, 320, 120)],
                &focused(false),
            );
            assert!(
                ink(&frame, want_red) > 0,
                "{mode:?}: selected foreground must reach the pixels, SGR={sgr}, expected_red={want_red}, ANSI override={override_ansi}"
            );
        }
        for (index, sgr) in [(0, "1"), (1, "4"), (2, "5"), (3, "7"), (4, "3")] {
            let text =
                format!("\x1b]5;{index};#ff0000\x07\x1b]6;{index};1\x07\x1b[{sgr}mA\x1b[?25l");
            let snap = snapshot_of(20, 4, text.as_bytes());
            let frame = capture(
                &mut renderer,
                &cfg,
                &[pane(&snap, 320, 120)],
                &focused(false),
            );
            assert!(
                ink(&frame, true) > 0,
                "{mode:?}: special color {index} must reach its attribute's glyph"
            );
        }
    }
    if renderer.backend() == RendererBackend::Gpu {
        eprintln!(
        "SPECIAL_COLOR_GPU_PASS: {:?}",
        renderer.gpu().adapter_info()
    );
    }
}
}

parity_scene! {
fn screen_reverse_paints_defaults_preserves_explicit_colors_and_restores_cached_frames() {
    let _serial = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(320, 120) else {
        eprintln!("SCREEN_REVERSE_GPU_SKIP: no adapter");
        return;
    };
    cfg.minimum_contrast = 1.0;
    cfg.theme.foreground = Rgb::new(255, 255, 255);
    cfg.theme.background = Rgb::new(0, 0, 0);
    let x = cfg.padding_x.round() as u32;
    let y = cfg.padding_y.round() as u32;
    let cw = renderer.cell_w;
    let ch = renderer.cell_h;
    let content = b"\x1b[48;2;18;52;86m   \x1b[0mA\x1b[31mR\x1b[0m\r\n\x1b[7m   \x1b[0m\x1b[?25l";
    let sample = |frame: &image::RgbaImage, col: usize, row: usize| {
        *frame.get_pixel(
            x + ((col as f32 + 0.5) * cw) as u32,
            y + ((row as f32 + 0.5) * ch) as u32,
        )
    };
    for mode in [TextRendererMode::Grid, TextRendererMode::Legacy] {
        cfg.text_renderer = mode;
        let normal = snapshot_of(20, 4, content);
        let original = capture(
            &mut renderer,
            &cfg,
            &[pane(&normal, 320, 120)],
            &focused(false),
        );
        let mut reversed = b"\x1b[?5h".to_vec();
        reversed.extend_from_slice(content);
        let reverse = snapshot_of(20, 4, &reversed);
        let flipped = capture(
            &mut renderer,
            &cfg,
            &[pane(&reverse, 320, 120)],
            &focused(false),
        );
        assert_eq!(
            sample(&original, 10, 2).0[..3],
            [0, 0, 0],
            "{mode:?}: initial background"
        );
        assert_eq!(
            sample(&flipped, 10, 2).0[..3],
            [255, 255, 255],
            "{mode:?}: reversed background"
        );
        assert_eq!(
            sample(&original, 1, 0),
            sample(&flipped, 1, 0),
            "{mode:?}: explicit RGB background"
        );
        assert_eq!(
            sample(&flipped, 1, 1).0[..3],
            [0, 0, 0],
            "{mode:?}: SGR inverse composes with screen mode"
        );
        let restored = capture(
            &mut renderer,
            &cfg,
            &[pane(&normal, 320, 120)],
            &focused(false),
        );
        assert_eq!(
            original, restored,
            "{mode:?}: restoring normal mode must restore the frame"
        );
    }
}
}

parity_scene! {
fn toast_redesign_corners_reveal_terminal_while_center_is_opaque() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(800, 600) else {
        return;
    };
    cfg.theme.background = Rgb::new(35, 75, 120);
    cfg.theme.palette[0] = Rgb::new(16, 18, 25);
    let snap = snapshot_of(80, 24, b"");
    let baseline = capture(
        &mut renderer,
        &cfg,
        &[pane(&snap, 800, 600)],
        &Overlay::default(),
    );
    let geometry = update_toast_geometry(
        (800.0, 600.0),
        0.0,
        1.0,
        (
            renderer.overlay_text_cell_width(),
            renderer.overlay_text_line_height(),
        ),
        7,
        "v6.0.0 is available.",
    )
    .unwrap();
    let overlay = Overlay {
        update_toast: Some(UpdateToastOverlay {
            geometry,
            message: "v6.0.0 is available.".into(),
            details: "Details".into(),
            close: "\u{00d7}".into(),
            opacity: 1.0,
            focused: None,
            hovered: None,
            pressed: None,
        }),
        ..Overlay::default()
    };
    let frame = capture(&mut renderer, &cfg, &[pane(&snap, 800, 600)], &overlay);
    let (x, y, w, h) = geometry.rect;
    for (px, py) in [
        (x + 2.0, y + 2.0),
        (x + w - 3.0, y + 2.0),
        (x + 2.0, y + h - 3.0),
        (x + w - 3.0, y + h - 3.0),
    ] {
        let (px, py) = (px.floor() as u32, py.floor() as u32);
        assert_eq!(
            frame.get_pixel(px, py),
            baseline.get_pixel(px, py),
            "transparent rounded corner at {px},{py}"
        );
    }
    let (px, py) = ((x + w * 0.5) as u32, (y + h - 4.0) as u32);
    assert_ne!(frame.get_pixel(px, py), baseline.get_pixel(px, py));
}
}

parity_scene! {
fn toast_redesign_text_focus_fade_and_dismissal_preserve_retained_layers() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(800, 600) else {
        return;
    };
    let snap = snapshot_of(80, 24, b"");
    let panes = [pane(&snap, 800, 600)];
    let baseline = capture(&mut renderer, &cfg, &panes, &Overlay::default());
    let geometry = update_toast_geometry(
        (800.0, 600.0),
        0.0,
        1.0,
        (
            renderer.overlay_text_cell_width(),
            renderer.overlay_text_line_height(),
        ),
        7,
        "v6.0.0 is available.",
    )
    .unwrap();
    let mut overlay = Overlay {
        update_toast: Some(UpdateToastOverlay {
            geometry,
            message: "v6.0.0 is available.".into(),
            details: "Details".into(),
            close: "\u{00d7}".into(),
            opacity: 1.0,
            focused: Some(2),
            hovered: None,
            pressed: None,
        }),
        ..Overlay::default()
    };
    let opaque = capture(&mut renderer, &cfg, &panes, &overlay);
    let uploads = renderer.toast_surfaces.upload_counts();
    assert_eq!(opaque, capture(&mut renderer, &cfg, &panes, &overlay));
    let steady = renderer.toast_surfaces.upload_counts();
    assert_eq!(
        (uploads.buffer_writes, uploads.mapped_writes),
        (steady.buffer_writes, steady.mapped_writes)
    );
    // Text must remain above the opaque surfaces, including both button labels.
    overlay.update_toast.as_mut().unwrap().message.clear();
    overlay.update_toast.as_mut().unwrap().details.clear();
    overlay.update_toast.as_mut().unwrap().close.clear();
    let blank = capture(&mut renderer, &cfg, &panes, &overlay);
    for (x, y, w, h) in [geometry.message, geometry.details, geometry.close] {
        let differences = (y.ceil() as u32..(y + h).floor() as u32)
            .flat_map(|py| (x.ceil() as u32..(x + w).floor() as u32).map(move |px| (px, py)))
            .filter(|&(px, py)| opaque.get_pixel(px, py) != blank.get_pixel(px, py))
            .count();
        assert!(differences > 4, "text hidden by surface at {x},{y}");
    }
    overlay.update_toast.as_mut().unwrap().opacity = 0.5;
    let half = capture(&mut renderer, &cfg, &panes, &overlay);
    assert_ne!(blank, half);
    assert_ne!(baseline, half);
    overlay.update_toast.as_mut().unwrap().opacity = 0.0;
    let transparent = capture(&mut renderer, &cfg, &panes, &overlay);
    assert_eq!(
        baseline, transparent,
        "focused stroke must fade with the toast"
    );
    overlay.update_toast = None;
    assert_eq!(baseline, capture(&mut renderer, &cfg, &panes, &overlay));
}
}

parity_scene! {
fn review_titlebar_editor_paint_and_measurement_share_fitted_metrics() {
    let _serialized = gpu_test_guard();
    let mut cfg = gpu_test_config();
    cfg.font_size = 72.0;
    let Some(mut renderer) = crate::visual_parity_tests::renderer_with(&cfg, 800, 240, 1.0, false).unwrap()
    else {
        eprintln!("titlebar editor paint/measurement check skipped: no GPU adapter");
        return;
    };
    let field = TextFieldOverlay {
        picker_header: false,
        placeholder: String::new(),
        text: "Rename".into(),
        cursor_byte: 3,
        selection: Some((0, 3)),
        horizontal_scroll: 0,
        rect: (78.0, 0.0, 722.0, 28.0),
        prefix: "Title: ".into(),
        hint: "(Enter apply Esc cancel)".into(),
        accent_palette: 3,
    };
    let overlay = Overlay {
        text_field: Some(field.clone()),
        ..focused(true)
    };
    let snap = snapshot_of(20, 2, b"");
    capture(&mut renderer, &cfg, &[pane(&snap, 800, 240)], &overlay);
    // The segment pool keeps unused buffers at default metrics; only the
    // prefix, input and hint segments this field painted are fitted.
    let painted: Vec<_> = renderer
        .search_segment_buffers
        .iter()
        .filter(|buffer| buffer.lines.iter().any(|line| !line.text().is_empty()))
        .collect();
    assert_eq!(painted.len(), 3, "prefix, input and hint segments");
    for buffer in painted {
        assert!(buffer.metrics().font_size <= 28.0);
        assert_eq!(buffer.metrics().line_height, 28.0);
        assert_eq!(buffer.layout_runs().count(), 1);
    }
    let measured = renderer.measure_text_field(&field);
    let cw = text_field_cell_width(
        &field,
        renderer.overlay_text_cell_width(),
        renderer.overlay_text_line_height(),
    );
    assert_eq!(measured.editor, text_field_rects(&field, cw)[1]);
    let painted = text_field::prepare_text_field(
        &mut renderer.font_system,
        &mut renderer.search_segment_buffers[1],
        &field,
        cw / tab_text_scale(28.0, renderer.metrics.line_height),
        renderer.metrics,
        &renderer.font_family,
    );
    assert_eq!(measured, painted);
}
}

parity_scene! {
fn strip_control_and_close_glyphs_draw_larger_than_tab_text() {
    let _serialized = gpu_test_guard();
    let cfg = gpu_test_config();
    let Some(mut renderer) = crate::visual_parity_tests::renderer_with(&cfg, 400, 160, 1.0, false).unwrap()
    else {
        eprintln!("strip control glyph check skipped: no GPU adapter");
        return;
    };
    let snap = snapshot_of(20, 2, b"");
    for in_titlebar in [false, true] {
        let mut tabs = TabBar::hidden();
        tabs.height = 32.0;
        tabs.in_titlebar = in_titlebar;
        tabs.band = (0.0, 0.0, 400.0, 32.0);
        tabs.new_tab_menu = (336.0, 0.0, 32.0, 32.0);
        tabs.new_tab = (368.0, 0.0, 32.0, 32.0);
        tabs.segments.push(TabSeg {
            idx: 0,
            rect: (78.0, 0.0, 160.0, 32.0),
            title_rect: (86.0, 0.0, 100.0, 32.0),
            hint: None,
            close: (0.0, 0.0, 0.0, 0.0),
            title: "shell".into(),
            path: None,
            active: true,
            activity: TabActivity::Normal,
        });
        let mut terminal = pane(&snap, 400, 160);
        terminal.rect = (0.0, 32.0, 400.0, 128.0);
        terminal.terminal = terminal.rect;
        capture_with_tabs(&mut renderer, &cfg, &[terminal], &focused(false), &tabs);
        let text = renderer.tab_buffers[0].metrics().font_size;
        for (glyph, size, scale) in [
            ("+", renderer.tabbar_buffer.metrics().font_size, 1.8),
            ("▾", renderer.new_tab_arrow_buffer.metrics().font_size, 1.8),
            ("×", renderer.tab_close_buffer.metrics().font_size, 1.4),
        ] {
            assert!(
                size >= text * scale,
                "titlebar={in_titlebar}: {glyph} glyph {size} vs tab text {text}"
            );
        }
    }
}
}

parity_scene! {
/// An unfocused window paints no Cmd+N hints: they are for the keyboard in
/// a focused one. Their lane stays reserved, so the title does not move when
/// focus comes and goes.
fn an_unfocused_window_hides_tab_hints_without_moving_titles() {
    let _serialized = gpu_test_guard();
    let cfg = Config {
        background_opacity: 1.0,
        ..gpu_test_config()
    };
    let Some(mut renderer) = crate::visual_parity_tests::renderer_with(&cfg, 480, 160, 1.0, false).unwrap()
    else {
        eprintln!("tab hint visibility skipped: no GPU adapter");
        return;
    };
    let theme = &cfg.theme;
    let snap = snapshot_of(20, 2, b"");
    let mut tabs = TabBar::hidden();
    tabs.height = (renderer.cell_h + 12.0).max(28.0).round();
    tabs.band = (0.0, 0.0, 480.0, tabs.height);
    tabs.new_tab = (440.0, 0.0, tabs.height, tabs.height);
    tabs.new_tab_menu = (400.0, 0.0, tabs.height, tabs.height);
    for idx in 0..2 {
        let rect = (8.0 + idx as f32 * 190.0, 0.0, 190.0, tabs.height);
        let hint = format!("Alt+{}", idx + 1);
        let content = horizontal_tab_content_layout(
            rect,
            true,
            true,
            0.0,
            "shell",
            Some(&hint),
            renderer.cell_w,
        );
        tabs.segments.push(TabSeg {
            idx,
            rect,
            title_rect: content.title,
            hint: content.hint.map(|lane| (lane, hint)),
            close: content.close,
            title: "shell".into(),
            path: None,
            active: idx == 0,
            activity: TabActivity::Normal,
        });
    }
    // The lanes less the tab's accent bar along the top and a margin below.
    let inner = |(x, y, w, h): (f32, f32, f32, f32)| (x, y + 6.0, w, h - 12.0);
    let (hint, _) = tabs.segments[0]
        .hint
        .clone()
        .expect("a 190 px tab has room for its hint");
    let (hint, title) = (inner(hint), inner(tabs.segments[0].title_rect));
    let mut boxes = Vec::new();
    for window_focused in [true, false] {
        let mut terminal = pane(&snap, 480, 160);
        terminal.rect = (0.0, tabs.height, 480.0, 160.0 - tabs.height);
        terminal.terminal = terminal.rect;
        let overlay = Overlay {
            window_focused,
            ..Overlay::default()
        };
        let frame = capture_with_tabs(&mut renderer, &cfg, &[terminal], &overlay, &tabs);
        let hint_ink = glyph_ink(&frame, hint, theme.background);
        assert_eq!(
            hint_ink.is_some(),
            window_focused,
            "focused={window_focused}: hint ink {hint_ink:?}"
        );
        boxes.push(glyph_ink(&frame, title, theme.background).expect("the title is painted"));
    }
    assert_eq!(boxes[0], boxes[1], "the title moved when focus changed");
    for segment in &mut tabs.segments {
        segment.hint = None;
    }
    capture_with_tabs(&mut renderer, &cfg, &[pane(&snap, 480, 160)], &focused(true), &tabs);
    assert!(renderer.tab_hint_buffers.is_empty(), "ordinary tabs retained hint buffers");
}
}

/// The pixel box the ink in `rect` spans against `background`. Ink is any
/// pixel more than 24 levels from the background.
fn glyph_ink(frame: &image::RgbaImage, rect: Rect4, background: Rgb) -> Option<Rect4> {
    let mut bounds: Option<(u32, u32, u32, u32)> = None;
    for y in rect.1.ceil() as u32..((rect.1 + rect.3).floor() as u32).min(frame.height()) {
        for x in rect.0.ceil() as u32..((rect.0 + rect.2).floor() as u32).min(frame.width()) {
            let p = frame.get_pixel(x, y);
            let ink = Rgb::new(p[0], p[1], p[2]);
            let distance = [
                (ink.r, background.r),
                (ink.g, background.g),
                (ink.b, background.b),
            ]
            .map(|(a, b)| a.abs_diff(b))
            .into_iter()
            .max()
            .unwrap_or(0);
            if distance > 24 {
                let b = bounds.get_or_insert((x, y, x, y));
                *b = (b.0.min(x), b.1.min(y), b.2.max(x), b.3.max(y));
            }
        }
    }
    bounds.map(|(x0, y0, x1, y1)| pixel_box(x0, y0, x1, y1))
}

fn pixel_box(x0: u32, y0: u32, x1: u32, y1: u32) -> Rect4 {
    (
        x0 as f32,
        y0 as f32,
        (x1 - x0 + 1) as f32,
        (y1 - y0 + 1) as f32,
    )
}

/// How far the pixels in `rect` move from `background` toward `ink`, the
/// colour the renderer resolved for the glyph drawn there, in linear light:
/// 0 is bare background and 1 a fully covered pixel. The headless target is
/// sRGB and glyphon decodes its colours before blending, so a pixel's share
/// is the glyph's coverage there, however a rasterizer rounds the edges.
/// Returns the largest share and the box of the pixels that reach `edge`.
fn glyph_reach(
    frame: &image::RgbaImage,
    rect: Rect4,
    background: Rgb,
    ink: Rgb,
    edge: f64,
) -> (f64, Option<Rect4>) {
    let from = color::relative_luminance(background);
    let span = color::relative_luminance(ink) - from;
    assert!(
        span.abs() > 1e-3,
        "glyph colour {ink:?} is its background {background:?}"
    );
    let mut reach = f64::MIN;
    let mut bounds: Option<(u32, u32, u32, u32)> = None;
    for y in rect.1.ceil() as u32..((rect.1 + rect.3).floor() as u32).min(frame.height()) {
        for x in rect.0.ceil() as u32..((rect.0 + rect.2).floor() as u32).min(frame.width()) {
            let p = frame.get_pixel(x, y);
            let share = (color::relative_luminance(Rgb::new(p[0], p[1], p[2])) - from) / span;
            reach = reach.max(share);
            if share >= edge {
                let b = bounds.get_or_insert((x, y, x, y));
                *b = (b.0.min(x), b.1.min(y), b.2.max(x), b.3.max(y));
            }
        }
    }
    (
        reach,
        bounds.map(|(x0, y0, x1, y1)| pixel_box(x0, y0, x1, y1)),
    )
}

/// A glyph the renderer resolved to `ink` over `background`: that colour
/// meets `floor` (WCAG rates the colour text is drawn in, not its
/// antialiased edges), and the frame shows the glyph painted in it, solid
/// somewhere and nowhere stronger. Judging the resolved colour keeps a
/// colour that sits on a floor from failing by a rounding step on another
/// GPU's blending; the reach check still catches a glyph drawn in any other
/// role's colour.
fn assert_glyph_painted(
    frame: &image::RgbaImage,
    rect: Rect4,
    (background, ink): (Rgb, Rgb),
    floor: f64,
    what: &str,
) {
    let ratio = color::contrast_ratio(ink, background);
    assert!(
        ratio + 1e-9 >= floor,
        "{what}: resolved {ink:?} reads {ratio:.3}:1 on {background:?}, under {floor}:1"
    );
    let (reach, _) = glyph_reach(frame, rect, background, ink, 1.0);
    assert!(
        GLYPH_SOLID_REACH.contains(&reach),
        "{what}: the strongest pixel reaches {reach:.3} of the way to {ink:?}"
    );
}

/// A tab close button's chip: its square less 5 px a side.
fn close_chip(button: Rect4) -> Rect4 {
    (
        button.0 + 5.0,
        button.1 + 5.0,
        button.2 - 10.0,
        button.3 - 10.0,
    )
}

/// Only a close button's square clips its glyph, so a glyph larger than the
/// chip shows as ink on the chip's edge pixels: a pixel of chip must stay
/// clear on each side. Ink is any pixel a third of the way or more from the
/// chip to the glyph colour.
fn assert_glyph_inside_chip(
    frame: &image::RgbaImage,
    button: Rect4,
    (chip_color, ink): (Rgb, Rgb),
    what: &str,
) {
    let chip = close_chip(button);
    let (_, ink_box) = glyph_reach(frame, chip, chip_color, ink, 0.34);
    let (x, y, w, h) = ink_box.unwrap_or_else(|| panic!("{what}: no glyph on its chip"));
    let (left, top) = (chip.0.ceil(), chip.1.ceil());
    let (right, bottom) = ((chip.0 + chip.2).floor(), (chip.1 + chip.3).floor());
    assert!(
        x > left && y > top && x + w < right && y + h < bottom,
        "{what}: glyph ink {:?} reaches the edge of its chip {chip:?}",
        (x, y, w, h)
    );
}

/// Where a glyph's most covered pixel lands, as a share of its colour. The
/// CPU rasterizes the bundled font, so coverage is the same on every host
/// and these glyphs all have solid pixels (1.0); GPUs differ only in
/// rounding the blend, a step or two of 8-bit sRGB, at most a few hundredths
/// at the darkest colours here. A glyph drawn in another role's colour, at
/// ratio `r` where `e` belongs, lands at `(r - 1) / (e - 1)`: muted text
/// where secondary belongs at 0.58 on a tab and 0.84 on the selected menu
/// row, an unfocused window's primary text where secondary belongs at 1.35.
const GLYPH_SOLID_REACH: std::ops::RangeInclusive<f64> = 0.95..=1.05;

parity_scene! {
/// Inactive tab titles read faint and the strip's controls tiny. Inactive
/// titles now read at AAA in a focused window, and the close, `+`, `▾`, `≡`
/// and header-button glyphs are drawn large enough to find, at 3:1 or
/// better, whole inside the button that takes their clicks.
fn tab_strip_titles_and_controls_are_legible_and_inside_their_buttons() {
    for font_size in [13.0, 14.0] {
        tab_strip_legibility_at(font_size);
    }
}
}

fn tab_strip_legibility_at(font_size: f32) {
    let _serialized = gpu_test_guard();
    let cfg = Config {
        font_size,
        ..gpu_test_config()
    };
    let Some(mut renderer) =
        crate::visual_parity_tests::renderer_with(&cfg, 480, 160, 1.0, false).unwrap()
    else {
        eprintln!("tab strip legibility at {font_size} px skipped: no GPU adapter");
        return;
    };
    let theme = &cfg.theme;
    let strip = resolve_chrome_bg(&cfg, theme, None);
    let snap = snapshot_of(20, 2, b"");
    let line = renderer.metrics.line_height;
    for gnome_header in [false, true] {
        let mut tabs = TabBar::hidden();
        tabs.height = if gnome_header {
            46.0
        } else {
            (renderer.cell_h + 12.0).max(28.0).round()
        };
        tabs.in_titlebar = gnome_header;
        tabs.linux_header = gnome_header;
        tabs.band = (0.0, 0.0, 480.0, tabs.height);
        // GNOME's header centres 28 px buttons, the window's close last.
        let (button_y, side) = if gnome_header {
            (9.0, 28.0)
        } else {
            (0.0, tabs.height)
        };
        let plus_x = 480.0 - 8.0 - side - if gnome_header { 40.0 } else { 0.0 };
        tabs.new_tab = (plus_x, button_y, side, side);
        tabs.new_tab_menu = (plus_x - 4.0 - side, button_y, side, side);
        if gnome_header {
            tabs.window_controls = vec![WindowControlButton {
                action: WindowControl::Close,
                rect: (480.0 - 37.0, button_y, side, side),
                label: String::new(),
                hovered: false,
                pressed: false,
            }];
        }
        for idx in 0..2 {
            let rect = (8.0 + idx as f32 * 160.0, 0.0, 160.0, tabs.height);
            let content = horizontal_tab_content_layout(
                rect,
                true,
                true,
                0.0,
                "shell",
                None,
                renderer.cell_w,
            );
            tabs.segments.push(TabSeg {
                idx,
                rect,
                title_rect: content.title,
                hint: None,
                close: content.close,
                title: "shell".into(),
                path: None,
                active: idx == 0,
                activity: TabActivity::Normal,
            });
        }
        let (inactive_title, mut inactive_close) =
            (tabs.segments[1].title_rect, tabs.segments[1].close);
        if gnome_header {
            // Above the header's 1-pixel hairline, which runs under the tab.
            inactive_close.3 -= 1.0;
        }
        let fg = theme.foreground;
        // The renderer's roles: inactive titles and resting close glyphs are
        // secondary text, the strip's controls primary. An unfocused window
        // dims its glyphs toward the 3:1 floor, but its titles only to the
        // text floor, since they still name the tabs.
        let mut colors = chrome::Colors::default();
        let secondary_floor = chrome::SECONDARY_TEXT_CONTRAST
            .min(color::contrast_ratio(fg, strip))
            .max(chrome::TEXT_CONTRAST);
        let rest_close = colors.secondary(fg, strip);
        for (window_focused, hovered_close) in [(true, false), (false, false), (true, true)] {
            tabs.hovered_close_idx = hovered_close.then_some(1);
            let mut terminal = pane(&snap, 480, 160);
            terminal.rect = (0.0, tabs.height, 480.0, 160.0 - tabs.height);
            terminal.terminal = terminal.rect;
            let overlay = Overlay {
                window_focused,
                ..Overlay::default()
            };
            let frame = capture_with_tabs(&mut renderer, &cfg, &[terminal], &overlay, &tabs);
            let case = format!("header={gnome_header} focused={window_focused}");
            if hovered_close {
                // Hovering lifts the close glyph to full text contrast on its
                // chip, never quieter than at rest.
                let chip = color::over(strip, fg, 0.06, false);
                let lifted = colors.text(fg, chip);
                let hovered = colors.tab_text(lifted, chip, true);
                let floor = color::contrast_ratio(rest_close, strip).max(chrome::TEXT_CONTRAST);
                // Judged on the chip alone: around it is the strip.
                assert_glyph_painted(
                    &frame,
                    close_chip(inactive_close),
                    (chip, hovered),
                    floor,
                    &format!("{case}: hovered ×"),
                );
                assert_glyph_inside_chip(
                    &frame,
                    inactive_close,
                    (chip, hovered),
                    &format!("{case}: hovered ×"),
                );
                continue;
            }
            let (title, secondary, control, floors) = if window_focused {
                (
                    colors.secondary(fg, strip),
                    colors.secondary(fg, strip),
                    colors.text(fg, strip),
                    (secondary_floor, chrome::TEXT_CONTRAST),
                )
            } else {
                (
                    colors.tab_title(fg, strip, color::Backing::opaque(strip), false, false),
                    colors.tab_text(rest_close, strip, false),
                    colors.tab_text(fg, strip, false),
                    (chrome::ICON_CONTRAST, chrome::ICON_CONTRAST),
                )
            };
            assert_glyph_painted(
                &frame,
                inactive_title,
                (strip, title),
                if window_focused {
                    floors.0
                } else {
                    chrome::TEXT_CONTRAST
                },
                &format!("{case}: inactive title"),
            );
            // Smallest ink side, with a pixel to spare for rasterizer edges.
            // At the default 16.25 px line the glyphs were × 6x5, + 10x8,
            // ▾ 6x6, ≡ 8x11 and the window close 12x12 before they grew.
            // The GNOME header's `+` and `≡` are 16-point icons at any font
            // size, 14x14 and 14x12 points of ink.
            let icon = if gnome_header { 12.0 } else { 0.66 * line };
            let mut controls = vec![
                ("×", inactive_close, 0.42 * line, strip, secondary, floors.0),
                ("+", tabs.new_tab, icon, strip, control, floors.1),
                if gnome_header {
                    ("≡", tabs.new_tab_menu, icon, strip, control, floors.1)
                } else {
                    (
                        "▾",
                        tabs.new_tab_menu,
                        0.42 * line,
                        strip,
                        control,
                        floors.1,
                    )
                },
            ];
            if gnome_header {
                // Adwaita's 8-point cross on its disc, judged on the disc.
                let (disc, glyph) = crate::tab_strip::window_control_colors(
                    fg,
                    strip,
                    false,
                    false,
                    window_focused,
                    &mut colors,
                );
                controls.push((
                    "window close",
                    crate::header_icons::window_button_disc(tabs.window_controls[0].rect, 1.0),
                    8.0,
                    disc,
                    glyph,
                    floors.1,
                ));
            }
            for (glyph, button, min_side, background, ink, floor) in controls {
                let (x, y, w, h) = glyph_ink(&frame, button, background)
                    .unwrap_or_else(|| panic!("{case}: {glyph}"));
                assert!(
                    w >= min_side && h >= min_side,
                    "{case}: {glyph} ink {w}x{h} < {min_side}"
                );
                assert_glyph_painted(
                    &frame,
                    button,
                    (background, ink),
                    floor,
                    &format!("{case}: {glyph}"),
                );
                // Nothing clipped: the button is larger than its glyph.
                assert!(
                    x >= button.0 + 2.0
                        && y >= button.1 + 2.0
                        && x + w <= button.0 + button.2 - 2.0
                        && y + h <= button.1 + button.3 - 2.0,
                    "{case}: {glyph} ink {:?} reaches the edge of {button:?}",
                    (x, y, w, h)
                );
            }
        }
    }
}

/// A GNOME header `w` by 46 points at `scale`: a window close button, the
/// main menu `≡` before it and the leading `+`, with `tabs` tabs.
fn gnome_header_tabs(w: f32, scale: f32, tabs: usize) -> TabBar {
    let h = 46.0 * scale;
    let side = 28.0 * scale;
    let y = 9.0 * scale;
    let mut bar = TabBar::hidden();
    bar.height = h;
    bar.in_titlebar = true;
    bar.linux_header = true;
    bar.lone_title = tabs == 1;
    bar.band = (0.0, 0.0, w, h);
    bar.new_tab = (8.0 * scale, y, side, side);
    bar.new_tab_menu = (w - 46.0 * scale - 8.0 * scale - side, y, side, side);
    bar.window_controls = vec![WindowControlButton {
        action: WindowControl::Close,
        rect: (w - 37.0 * scale, y, side, side),
        label: String::new(),
        hovered: false,
        pressed: false,
    }];
    for idx in 0..tabs {
        let rect = if tabs == 1 {
            (120.0 * scale, 0.0, 200.0 * scale, h)
        } else {
            ((40.0 + idx as f32 * 120.0) * scale, 0.0, 120.0 * scale, h)
        };
        bar.segments.push(TabSeg {
            idx,
            rect,
            title_rect: rect,
            hint: None,
            close: (0.0, 0.0, 0.0, 0.0),
            title: String::new(),
            path: None,
            active: idx == 0,
            activity: TabActivity::Normal,
        });
    }
    bar
}

parity_scene! {
/// The GNOME header's `≡` is drawn, not shaped: its ink is the 14 by 12
/// point icon at 1x and 2x whatever the font size, where a font's `≡`
/// grew and shrank with the text. It keeps its glyph's ink colour.
fn gnome_header_menu_icon_keeps_its_size_at_every_font_size() {
    let _serialized = gpu_test_guard();
    for scale in [1.0_f32, 2.0] {
        for font_size in [11.0_f32, 14.0, 20.0] {
            let cfg = Config {
                font_size,
                ..gpu_test_config()
            };
            let (w, h) = ((480.0 * scale) as u32, (160.0 * scale) as u32);
            let Some(mut renderer) =
                crate::visual_parity_tests::renderer_with(&cfg, w, h, scale, false).unwrap()
            else {
                eprintln!("menu icon check skipped: no GPU adapter");
                return;
            };
            let theme = cfg.theme.clone();
            let strip = resolve_chrome_bg(&cfg, &theme, None);
            let tabs = gnome_header_tabs(w as f32, scale, 1);
            let snap = snapshot_of(20, 2, b"");
            let mut terminal = pane(&snap, w, h);
            terminal.rect = (0.0, tabs.height, w as f32, h as f32 - tabs.height);
            terminal.terminal = terminal.rect;
            let overlay = Overlay {
                window_focused: true,
                ..Overlay::default()
            };
            let frame = capture_with_tabs(&mut renderer, &cfg, &[terminal], &overlay, &tabs);
            let case = format!("{scale}x, font {font_size}");
            let button = tabs.new_tab_menu;
            let (_, _, iw, ih) =
                glyph_ink(&frame, button, strip).unwrap_or_else(|| panic!("{case}: no ≡"));
            assert_eq!((iw, ih), (14.0 * scale, 12.0 * scale), "{case}");
            let ink = chrome::Colors::default().tab_text(theme.foreground, strip, true);
            assert_glyph_painted(&frame, button, (strip, ink), chrome::TEXT_CONTRAST, &case);
            // The leading `+` is painted in the rect the pointer and
            // AccessKit use, centred in it; nothing is left beside `≡`.
            let plus = tabs.new_tab;
            let (px, py, pw, ph) =
                glyph_ink(&frame, plus, strip).unwrap_or_else(|| panic!("{case}: no +"));
            assert!(
                ((px + pw * 0.5) - (plus.0 + plus.2 * 0.5)).abs() <= 1.5
                    && ((py + ph * 0.5) - (plus.1 + plus.3 * 0.5)).abs() <= 1.5,
                "{case}: + ink {:?} off the centre of {plus:?}",
                (px, py, pw, ph)
            );
            let tab = tabs.segments[0].rect;
            let beside = (
                tab.0 + tab.2 + 2.0,
                plus.1,
                button.0 - tab.0 - tab.2 - 4.0,
                plus.3,
            );
            assert_eq!(glyph_ink(&frame, beside, strip), None, "{case}: ink by ≡");
        }
    }
}
}

parity_scene! {
/// The GNOME header ends in a hairline that reads apart from the header and
/// the terminal below it, at 1.5:1 against each as painted, in both default
/// themes, focused and unfocused, at 1x and 2x. It stops under the active
/// tab when there are two, which still joins the terminal.
fn gnome_header_hairline_is_painted_in_both_themes_and_focus_states() {
    let _serialized = gpu_test_guard();
    let pixel = |frame: &image::RgbaImage, x: f32, y: f32| {
        let p = frame.get_pixel(x as u32, y as u32);
        Rgb::new(p[0], p[1], p[2])
    };
    for scale in [1.0_f32, 2.0] {
        for theme_name in ["TokyoNight Night", "Kettle Day"] {
            let mut cfg = gpu_test_config();
            cfg.theme = cfg.theme_by_name(theme_name);
            let (w, h) = ((480.0 * scale) as u32, (160.0 * scale) as u32);
            let Some(mut renderer) =
                crate::visual_parity_tests::renderer_with(&cfg, w, h, scale, false).unwrap()
            else {
                eprintln!("header hairline check skipped: no GPU adapter");
                return;
            };
            let snap = snapshot_of(20, 2, b"");
            for tabs in [1, 2] {
                for window_focused in [true, false] {
                    let bar = gnome_header_tabs(w as f32, scale, tabs);
                    let mut terminal = pane(&snap, w, h);
                    terminal.rect = (0.0, bar.height, w as f32, h as f32 - bar.height);
                    terminal.terminal = terminal.rect;
                    let overlay = Overlay {
                        window_focused,
                        ..Overlay::default()
                    };
                    let frame = capture_with_tabs(&mut renderer, &cfg, &[terminal], &overlay, &bar);
                    let case =
                        format!("{theme_name} {scale}x, {tabs} tabs, focused={window_focused}");
                    let row = bar.height - 0.5;
                    let thickness = scale.round();
                    // Empty header space right of the tabs.
                    let x = 400.0 * scale;
                    let line = pixel(&frame, x, row);
                    let header = pixel(&frame, x, bar.height - thickness - 0.5);
                    let canvas = pixel(&frame, x, bar.height + 0.5);
                    for (against, what) in [(header, "header"), (canvas, "terminal")] {
                        let ratio = color::contrast_ratio(line, against);
                        assert!(
                            ratio >= 1.45,
                            "{case}: hairline {line:?} reads {ratio:.2}:1 on the {what} {against:?}"
                        );
                    }
                    for dy in 1..thickness as u32 {
                        assert_eq!(pixel(&frame, x, row - dy as f32), line, "{case}");
                    }
                    let first = bar.segments[0].rect;
                    let under = pixel(&frame, first.0 + first.2 * 0.5, row);
                    // The active tab is a pill floating above the line, so
                    // the line runs under it as under a lone title.
                    assert_eq!(under, line, "{case}: the line runs under the first tab");
                }
            }
        }
    }
}
}

parity_scene! {
/// The size chip is sized from the text it shows, so a font-size caption
/// ("Font size 14 · 80×24") sits whole inside its outline instead of in a
/// chip sized for the bare grid.
fn resize_chip_fits_a_font_size_caption() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(640, 200) else {
        eprintln!("resize chip caption check skipped: no GPU adapter");
        return;
    };
    let snap = snapshot_of(40, 8, b"");
    let accent = cfg.accent_color.unwrap_or(cfg.theme.palette[4]);
    // The chip's outline across its top edge: its left and right ends.
    let outline = |frame: &image::RgbaImage| {
        (0..frame.height())
            .find_map(|y| {
                let xs: Vec<u32> = (0..frame.width())
                    .filter(|&x| {
                        let p = frame.get_pixel(x, y);
                        Rgb::new(p[0], p[1], p[2]) == accent
                    })
                    .collect();
                (xs.len() > 20).then(|| (xs[0], *xs.last().unwrap()))
            })
            .expect("the chip's outline")
    };
    for caption in ["Font size 14 · 80×24", "Tamaño de fuente 14 · 80×24"] {
        let overlay = Overlay {
            resize_overlay: Some((80, 24)),
            resize_overlay_text: Some(caption.into()),
            ..focused(false)
        };
        let frame = capture(&mut renderer, &cfg, &[pane(&snap, 640, 200)], &overlay);
        let (left, right) = outline(&frame);
        let text = caption.chars().count() as f32 * renderer.cell_w;
        assert!(
            (right - left) as f32 >= text,
            "{caption}: chip {left}..{right} is narrower than its {text} px text"
        );
        assert_eq!(renderer.resize_overlay_text, caption);
    }
}
}

parity_scene! {
/// At a large font in a small window a caption wider than the window is
/// drawn smaller, on one line, whole inside a chip inside the window.
fn resize_chip_caption_fits_a_narrow_window_at_a_large_font() {
    let _serialized = gpu_test_guard();
    let mut cfg = gpu_test_config();
    cfg.font_size = 48.0;
    let Some(mut renderer) = crate::visual_parity_tests::renderer_with(&cfg, 480, 240, 1.0, false).unwrap()
    else {
        eprintln!("resize chip fit check skipped: no GPU adapter");
        return;
    };
    let caption = "Tamaño de fuente 48 · 7×3";
    let snap = snapshot_of(7, 3, b"");
    let overlay = Overlay {
        resize_overlay: Some((7, 3)),
        resize_overlay_text: Some(caption.into()),
        ..focused(false)
    };
    let frame = capture(&mut renderer, &cfg, &[pane(&snap, 480, 240)], &overlay);
    assert_eq!(
        renderer.resize_overlay_buffer.layout_runs().count(),
        1,
        "the caption wrapped"
    );
    let width = renderer
        .resize_overlay_buffer
        .layout_runs()
        .map(|run| run.line_w)
        .fold(0.0_f32, f32::max);
    assert!(
        width + 56.0 <= 480.5,
        "caption {width} px does not fit 480 px"
    );
    // The outline's left and right edges are both on screen.
    let accent = cfg.accent_color.unwrap_or(cfg.theme.palette[4]);
    let edges = (0..frame.height()).find_map(|y| {
        let xs: Vec<u32> = (0..frame.width())
            .filter(|&x| {
                let p = frame.get_pixel(x, y);
                Rgb::new(p[0], p[1], p[2]) == accent
            })
            .collect();
        (xs.len() > 20).then(|| (xs[0], *xs.last().unwrap()))
    });
    let (left, right) = edges.expect("the chip's outline");
    assert!(
        left >= 10 && right <= 470,
        "chip {left}..{right} reaches the window edge"
    );
}
}

parity_scene! {
/// A side bar draws its tabs' close glyph from the same enlarged buffer as a
/// top bar, so it grew too. At the default font and a large one the `✕`
/// must stay inside the chip that shows the button (its square less 5 px a
/// side), at rest and hovered, on the active row and an inactive one.
fn side_bar_close_glyph_stays_inside_its_chip() {
    let _serialized = gpu_test_guard();
    for font_size in [Config::default().font_size, 20.0] {
        let mut cfg = gpu_test_config();
        cfg.font_size = font_size;
        cfg.tab_bar_pos = kettle_config::TabBarPos::Left;
        let Some(mut renderer) =
            crate::visual_parity_tests::renderer_with(&cfg, 480, 320, 1.0, false).unwrap()
        else {
            eprintln!("side bar close glyph check skipped: no GPU adapter");
            return;
        };
        let theme = &cfg.theme;
        let strip = resolve_chrome_bg(&cfg, theme, None);
        let strip_w = cfg.tab_bar_width;
        // kettle-ui's side bar row (`tab_bar_height`), its close button the
        // row's trailing square.
        let row = renderer.cell_h + 8.0;
        let mut tabs = TabBar::hidden();
        tabs.height = row;
        tabs.band = (0.0, 0.0, strip_w, 320.0);
        tabs.new_tab = (0.0, 2.0 * row, strip_w, row);
        for idx in 0..2 {
            let y = idx as f32 * row;
            tabs.segments.push(TabSeg {
                idx,
                rect: (0.0, y, strip_w, row),
                title_rect: (8.0, y, strip_w - row - 8.0, row),
                hint: None,
                close: (strip_w - row, y, row, row),
                title: "shell".into(),
                path: None,
                active: idx == 0,
                activity: TabActivity::Normal,
            });
        }
        let snap = snapshot_of(10, 4, b"");
        for hovered in [None, Some(0), Some(1)] {
            tabs.hovered_close_idx = hovered;
            let mut terminal = pane(&snap, 480 - strip_w as u32, 320);
            terminal.rect = (strip_w, 0.0, 480.0 - strip_w, 320.0);
            terminal.terminal = terminal.rect;
            let frame = capture_with_tabs(&mut renderer, &cfg, &[terminal], &focused(false), &tabs);
            let em = renderer.tab_close_buffer.metrics().font_size;
            assert!(
                em >= font_size * 1.4,
                "font {font_size}: the side bar's ✕ is drawn at {em} px"
            );
            for seg in &tabs.segments {
                let is_hovered = hovered == Some(seg.idx);
                let case = format!(
                    "font {font_size}, tab {} {}",
                    seg.idx,
                    if is_hovered { "hovered" } else { "at rest" }
                );
                // The side bar's colours: a dim glyph on a quiet chip at
                // rest, a dark one on the theme red when hovered.
                let mut colors = chrome::Colors::default();
                let chip_color = colors.close_background(
                    theme,
                    theme.background,
                    strip,
                    (seg.active, is_hovered),
                    true,
                );
                let glyph = if is_hovered {
                    theme.cursor_text
                } else {
                    theme.palette[8]
                };
                let ink = colors.tab_text(glyph, chip_color, true);
                // Judged on the chip alone: around it the row's own
                // background can sit as dark as a hovered glyph.
                assert_glyph_painted(
                    &frame,
                    close_chip(seg.close),
                    (chip_color, ink),
                    chrome::TEXT_CONTRAST,
                    &case,
                );
                assert_glyph_inside_chip(&frame, seg.close, (chip_color, ink), &case);
            }
        }
    }
}
}

parity_scene! {
/// A 40 px side bar splits its last row into 20 px `▾` and `+` buttons. At a
/// large font the enlarged glyphs must fit those widths, not just the row's
/// height, or the button clips them.
fn narrow_side_bar_controls_fit_their_half_width_buttons() {
    let _serialized = gpu_test_guard();
    let mut cfg = gpu_test_config();
    cfg.font_size = 30.0;
    cfg.tab_bar_pos = kettle_config::TabBarPos::Left;
    cfg.tab_bar_width = 40.0;
    let Some(mut renderer) = crate::visual_parity_tests::renderer_with(&cfg, 480, 320, 1.0, false).unwrap()
    else {
        eprintln!("side bar control fit check skipped: no GPU adapter");
        return;
    };
    let row = (renderer.cell_h + 8.0).round();
    let mut tabs = TabBar::hidden();
    tabs.height = row;
    tabs.band = (0.0, 0.0, 40.0, 320.0);
    tabs.new_tab_menu = (0.0, row, 20.0, row);
    tabs.new_tab = (20.0, row, 20.0, row);
    tabs.segments.push(TabSeg {
        idx: 0,
        rect: (0.0, 0.0, 40.0, row),
        title_rect: (4.0, 0.0, 32.0, row),
        hint: None,
        close: (0.0, 0.0, 0.0, 0.0),
        title: "sh".into(),
        path: None,
        active: true,
        activity: TabActivity::Normal,
    });
    let snap = snapshot_of(10, 4, b"");
    let mut terminal = pane(&snap, 440, 320);
    terminal.rect = (40.0, 0.0, 440.0, 320.0);
    terminal.terminal = terminal.rect;
    let frame = capture_with_tabs(&mut renderer, &cfg, &[terminal], &focused(false), &tabs);
    let strip = resolve_chrome_bg(&cfg, &cfg.theme, None);
    // The `+` button's left two pixels are the bar's accent cap.
    let (px, py, pw, ph) = tabs.new_tab;
    for (glyph, content) in [
        ("▾", tabs.new_tab_menu),
        ("+", (px + 2.0, py, pw - 2.0, ph)),
    ] {
        let (x, y, w, h) =
            glyph_ink(&frame, content, strip).unwrap_or_else(|| panic!("{glyph} has no ink"));
        assert!(
            x >= content.0 + 1.0
                && y >= content.1 + 1.0
                && x + w <= content.0 + content.2 - 1.0
                && y + h <= content.1 + content.3 - 1.0,
            "{glyph} ink {:?} is clipped by {content:?}",
            (x, y, w, h)
        );
    }
}
}

parity_scene! {
/// Shortcut hints in a menu read at AAA where the theme's text does, on the
/// panel and on the selected row, never clearer than their labels; a
/// disabled row's hint stays as dim as its label.
fn menu_shortcut_hints_read_clearly_and_dim_with_disabled_rows() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(480, 200) else {
        eprintln!("menu shortcut hint check skipped: no GPU adapter");
        return;
    };
    let row = |label: &str, hint: &str, enabled| ContextMenuRow {
        toggle: None,
        swatches: None,
        matched_chars: None,
        label: label.into(),
        separator: false,
        enabled,
        hint: hint.into(),
        ..Default::default()
    };
    let (ax, ay, panel_w) = (40.0, 20.0, 320.0);
    let overlay = Overlay {
        context_menu: Some(ContextMenu {
            status: None,
            picker_header_height: 0.0,
            picker_footer: None,
            anchor: (ax, ay),
            rows: vec![
                row("Copy", "Ctrl+Shift+C", true),
                row("Paste", "", true),
                row("Find", "Ctrl+Shift+F", true),
                row("Select All", "Ctrl+Shift+A", false),
            ],
            highlight: 0,
            scroll_offset: 0,
            panel_w_clamped: panel_w,
            panel_h_clamped: 0.0,
            a11y_label: None,
        }),
        ..focused(false)
    };
    let snap = snapshot_of(20, 4, b"");
    let frame = capture(&mut renderer, &cfg, &[pane(&snap, 480, 200)], &overlay);
    let row_h = menu::row_height(renderer.cell_h);
    let theme = &cfg.theme;
    let fg = theme.foreground;
    let mut colors = chrome::Colors::default();
    // The renderer tints the selected row with the accent in linear light,
    // as the sRGB target blends.
    let selected = colors.surface(theme.background, cfg.resolved_accent(theme), 0.18, true);
    // Labels start right of the selected row's accent rail.
    let lane = |row: f32, left: f32, right: f32| {
        let y = ay + row * row_h;
        (left, y + 1.0, right - left, row_h - 2.0)
    };
    let (label_lane, hint_lane) = (
        (ax + 12.0, ax + panel_w * 0.5),
        (ax + panel_w * 0.5, ax + panel_w - 2.0),
    );
    for (what, index, background, enabled) in [
        ("selected row", 0.0, selected, true),
        ("enabled row", 2.0, theme.background, true),
        ("disabled row", 3.0, theme.background, false),
    ] {
        let (label, hint) = if enabled {
            (
                colors.text(fg, background),
                colors.secondary(fg, background),
            )
        } else {
            let muted = colors.muted(fg, background);
            (muted, muted)
        };
        let hint_floor = if enabled {
            chrome::SECONDARY_TEXT_CONTRAST
                .min(color::contrast_ratio(fg, background))
                .max(chrome::TEXT_CONTRAST)
        } else {
            chrome::TEXT_CONTRAST
        };
        assert_glyph_painted(
            &frame,
            lane(index, label_lane.0, label_lane.1),
            (background, label),
            chrome::TEXT_CONTRAST,
            &format!("{what} label"),
        );
        assert_glyph_painted(
            &frame,
            lane(index, hint_lane.0, hint_lane.1),
            (background, hint),
            hint_floor,
            &format!("{what} hint"),
        );
        let (label, hint) = (
            color::contrast_ratio(label, background),
            color::contrast_ratio(hint, background),
        );
        assert!(
            label >= hint,
            "{what}: label {label:.2}:1 quieter than its hint {hint:.2}:1"
        );
    }
    // A fixed panel keeps its shortcut ink in the same place as the grid narrows.
    let hint = |frame: &image::RgbaImage| {
        image::imageops::crop_imm(frame, 200, (ay + 2.0 * row_h + 1.0) as u32, 158,
            (row_h - 2.0) as u32).to_image()
    };
    let mut narrow = cfg.clone();
    narrow.cell_width = 0.5;
    renderer.set_cell_scale(0.5, cfg.cell_height);
    let narrowed = capture(&mut renderer, &narrow, &[pane(&snap, 480, 200)], &overlay);
    assert!(hint(&frame) == hint(&narrowed), "the shortcut moved when grid cells narrowed");
    // On the same panel a disabled row's hint stays well below an enabled
    // one; the loop proved both are drawn in these colours.
    let panel = theme.background;
    let enabled = color::contrast_ratio(colors.secondary(fg, panel), panel);
    let disabled = color::contrast_ratio(colors.muted(fg, panel), panel);
    assert!(
        disabled + 1.0 < enabled,
        "disabled hint {disabled:.2}:1 vs enabled {enabled:.2}:1"
    );
}
}

parity_scene! {
/// A row's swatches reach the frame in their own colours, above the selected
/// row's tint, and a row without them paints none.
fn menu_row_swatches_paint_their_colours_above_the_selected_row() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(480, 200) else {
        eprintln!("menu swatch paint check skipped: no GPU adapter");
        return;
    };
    let colors: [Rgb; menu::SWATCH_COUNT] = [
        Rgb::new(255, 0, 255),
        Rgb::new(0, 255, 0),
        Rgb::new(255, 128, 0),
        Rgb::new(0, 128, 255),
        Rgb::new(255, 255, 0),
        Rgb::new(0, 255, 255),
        Rgb::new(255, 0, 0),
        Rgb::new(128, 0, 255),
    ];
    let menu = |swatches| ContextMenu {
        status: None,
        picker_header_height: 0.0,
        picker_footer: None,
        anchor: (40.0, 20.0),
        rows: ["Dracula", "Nord"]
            .into_iter()
            .map(|label| ContextMenuRow {
                toggle: None,
                swatches,
                matched_chars: None,
                label: label.into(),
                separator: false,
                enabled: true,
                hint: "dark".into(),
                ..Default::default()
            })
            .collect(),
        highlight: 0,
        scroll_offset: 0,
        panel_w_clamped: 360.0,
        panel_h_clamped: 0.0,
        a11y_label: None,
    };
    let snap = snapshot_of(20, 4, b"");
    let painted =
        overlays::menu_swatch_rects(&menu(Some(colors)), renderer.cell_w, renderer.cell_h);
    assert_eq!(painted.len(), 2 * menu::SWATCH_COUNT);
    for swatches in [Some(colors), None] {
        let overlay = Overlay {
            context_menu: Some(menu(swatches)),
            ..focused(false)
        };
        let frame = capture(&mut renderer, &cfg, &[pane(&snap, 480, 200)], &overlay);
        for ((x, y, w, h), color) in &painted {
            let p = frame.get_pixel((x + w * 0.5) as u32, (y + h * 0.5) as u32);
            let close = [color.r, color.g, color.b]
                .into_iter()
                .zip(p.0)
                .all(|(want, got)| want.abs_diff(got) <= 3);
            assert_eq!(
                close,
                swatches.is_some(),
                "swatch {color:?} at ({x}, {y}) painted {p:?}"
            );
        }
    }
}
}

/// One menu level as the UI projects it: clamped to its natural size.
fn menu_level(
    anchor: (f32, f32),
    labels: &[&str],
    highlight: usize,
    (width, row_h): (f32, f32),
) -> ContextMenu {
    ContextMenu {
        status: None,
        picker_header_height: 0.0,
        picker_footer: None,
        anchor,
        rows: labels
            .iter()
            .map(|label| ContextMenuRow {
                toggle: None,
                swatches: None,
                matched_chars: None,
                label: (*label).into(),
                separator: false,
                enabled: true,
                hint: String::new(),
                ..Default::default()
            })
            .collect(),
        highlight,
        scroll_offset: 0,
        panel_w_clamped: width,
        panel_h_clamped: labels.len() as f32 * row_h,
        a11y_label: None,
    }
}

/// How much darker than `base` a pixel is, summed over its channels.
fn darkening(frame: &image::RgbaImage, (x, y): (u32, u32), base: Rgb) -> i32 {
    let p = frame.get_pixel(x, y);
    [base.r, base.g, base.b]
        .into_iter()
        .zip(p.0)
        .map(|(want, got)| want as i32 - got as i32)
        .sum()
}

parity_scene! {
/// Every open menu level, and a picker's card, is a rounded panel on a soft
/// shadow, with an inset rounded selection in place of a full-width tint and
/// a 2-pixel accent rail. The corners show what lies beneath, the shadow
/// fades out over several pixels and is heavier below the panel, and the
/// selection leaves the row's edges and the panel's edge clear. A picker's
/// query and caret still show in its header. Every check is collected, so a
/// failure lists each property that broke.
fn menu_levels_and_pickers_paint_rounded_panels_on_a_soft_shadow() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(640, 260) else {
        eprintln!("menu chrome check skipped: no GPU adapter");
        return;
    };
    // A light theme makes the faint shadow measurable in 8-bit pixels.
    cfg.theme = kettle_config::Theme::by_name("Builtin Light");
    let theme = cfg.theme.clone();
    let bg = theme.background;
    let row_h = menu::row_height(renderer.cell_h);
    let width = 200.0;
    let parent = menu_level((40.0, 40.0), &["Copy", "Split", "Find"], 1, (width, row_h));
    let child = menu_level((330.0, 40.0 + row_h), &["Right", "Down"], 1, (width, row_h));
    let picker = ContextMenu {
        picker_header_height: 30.0,
        picker_footer: None,
        ..menu_level(
            (40.0, 70.0),
            &["Nord", "Dracula", "Solarized"],
            1,
            (width, row_h),
        )
    };
    let field = TextFieldOverlay {
        picker_header: true,
        placeholder: String::new(),
        text: "dra".into(),
        cursor_byte: 3,
        selection: None,
        horizontal_scroll: 0,
        rect: (48.0, 44.0, width - 16.0, 22.0),
        prefix: String::new(),
        hint: String::new(),
        accent_palette: 4,
    };
    let mut colors = chrome::Colors::default();
    let selected = colors.surface(bg, cfg.resolved_accent(&theme), 0.18, true);
    let snap = snapshot_of(20, 4, b"");
    let menus = Overlay {
        context_menu: Some(child),
        context_menu_parents: vec![parent],
        ..focused(false)
    };
    let pickers = Overlay {
        context_menu: Some(picker),
        text_field: Some(field.clone()),
        ..focused(false)
    };
    let close = |p: &image::Rgba<u8>, c: Rgb| {
        [c.r, c.g, c.b]
            .into_iter()
            .zip(p.0)
            .all(|(want, got)| want.abs_diff(got) <= 2)
    };
    let mut failures = Vec::new();
    for (what, overlay) in [("menu", &menus), ("picker", &pickers)] {
        let frame = capture(&mut renderer, &cfg, &[pane(&snap, 640, 260)], overlay);
        for level in overlay
            .context_menu_parents
            .iter()
            .chain(overlay.context_menu.iter())
        {
            let (x, y, w, h) = level.card_rect();
            let (x0, y0, x1, y1) = (x as u32, y as u32, (x + w) as u32 - 1, (y + h) as u32 - 1);
            let edge = darkening(&frame, (x0 + w as u32 / 2, y0), bg);
            if edge <= 60 {
                failures.push(format!("{what} at {x}: top edge is not drawn ({edge})"));
            }
            for corner in [(x0, y0), (x1, y0), (x0, y1), (x1, y1)] {
                let corner_dark = darkening(&frame, corner, bg);
                if corner_dark >= edge / 2 {
                    failures.push(format!(
                        "{what} at {x}: corner {corner:?} is square ({corner_dark} vs edge {edge})"
                    ));
                }
            }
            // A soft shadow fades out step by step to the right of the panel.
            let mid = y0 + h as u32 / 2;
            let fade: Vec<i32> = [0, 2, 4, 7, 13]
                .into_iter()
                .map(|d| darkening(&frame, (x1 + 1 + d, mid), bg))
                .collect();
            if !(fade.windows(2).all(|pair| pair[0] > pair[1]) && fade[3] > 0 && fade[4] <= 1) {
                failures.push(format!("{what} at {x}: shadow is not a soft fade {fade:?}"));
            }
            let (above, below) = (
                darkening(&frame, (x0 + w as u32 / 2, y0 - 3), bg),
                darkening(&frame, (x0 + w as u32 / 2, y1 + 3), bg),
            );
            if below <= above {
                failures.push(format!(
                    "{what} at {x}: shadow below {below} is not heavier than above {above}"
                ));
            }
            // The selection is inset from the row and rounded: the rail and
            // the row's top edge show the panel, its middle the selection.
            let row_y = level.anchor.1 + level.highlight as f32 * row_h;
            let row_mid = (row_y + row_h * 0.5) as u32;
            let probes = [
                ((x0 + 2, row_mid), bg, "rail"),
                ((x0 + w as u32 / 2, (row_y + 1.0) as u32), bg, "row top"),
                ((x0 + 8, row_mid), selected, "selection"),
                ((x1 - 8, row_mid), selected, "selection end"),
                ((x1 - 2, row_mid), bg, "right edge"),
            ];
            for ((px, py), want, part) in probes {
                let p = frame.get_pixel(px, py);
                if !close(p, want) {
                    failures.push(format!(
                        "{what} at {x}: {part} at ({px}, {py}) is {p:?}, want {want:?}"
                    ));
                }
            }
        }
        if overlay.text_field.is_some() {
            // The query's ink and its caret sit above the picker's card.
            let ink = (44..66)
                .flat_map(|y| (48..160).map(move |x| (x, y)))
                .filter(|&(x, y)| darkening(&frame, (x, y), bg) > 150)
                .count();
            if ink < 20 {
                failures.push(format!("picker: the query is hidden ({ink} ink pixels)"));
            }
            let (cx, cy, cw, ch) = renderer.measure_text_field(&field).caret;
            let caret = frame.get_pixel((cx + cw * 0.5) as u32, (cy + ch * 0.5) as u32);
            if !close(caret, theme.foreground) {
                failures.push(format!("picker: the caret is hidden ({caret:?})"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
}

parity_scene! {
/// A picker's pinned status band sits inside its card, and the shared menu
/// text pass is cut out of every card, so the band's lines must draw with
/// the card's own labels. Each line shows in the secondary text colour; the
/// same band with blank lines stays clean, so the ink is the status text.
fn picker_status_band_text_draws_inside_its_card() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(480, 280) else {
        eprintln!("picker status band check skipped: no GPU adapter");
        return;
    };
    let theme = &cfg.theme;
    let bg = theme.background;
    let row_h = menu::row_height(renderer.cell_h);
    let width = 360.0;
    let text_cell = (
        renderer.overlay_text_cell_width(),
        renderer.overlay_text_line_height(),
    );
    let status = MenuStatus::new(
        "Profiles weren't ready.\nEnter run / Tab select / Esc cancel",
        width,
        text_cell,
    );
    assert!(status.lines.len() >= 2, "{:?}", status.lines);
    let picker = |status: MenuStatus| ContextMenu {
        picker_header_height: 30.0,
        status: Some(status),
        ..menu_level(
            (40.0, 140.0),
            &["Nord", "Dracula", "Solarized"],
            usize::MAX,
            (width, row_h),
        )
    };
    let shown = picker(status);
    let band = shown.status_rect().expect("status band");
    let (cx, cy, cw, ch) = shown.card_rect();
    assert!(
        cy + 30.0 <= band.1
            && band.1 + band.3 <= cy + ch
            && cx <= band.0
            && band.0 + band.2 <= cx + cw,
        "band {band:?} outside card {:?}",
        (cx, cy, cw, ch)
    );
    let status = shown.status.as_ref().expect("status");
    let lines: Vec<Rect4> = (0..status.lines.len())
        .map(|index| status.line_rect(band, index))
        .collect();
    let blank = picker(MenuStatus {
        lines: vec![String::new(); status.lines.len()],
        line_height: status.line_height,
    });
    assert_eq!(blank.status_rect(), Some(band));
    let snap = snapshot_of(20, 4, b"");
    let ink = chrome::Colors::default().secondary(theme.foreground, bg);

    let overlay = Overlay {
        context_menu: Some(shown),
        ..focused(false)
    };
    let frame = capture(&mut renderer, &cfg, &[pane(&snap, 480, 280)], &overlay);
    for (index, &line) in lines.iter().enumerate() {
        assert_glyph_painted(
            &frame,
            line,
            (bg, ink),
            chrome::TEXT_CONTRAST,
            &format!("status line {index}"),
        );
    }

    let overlay = Overlay {
        context_menu: Some(blank),
        ..focused(false)
    };
    let frame = capture(&mut renderer, &cfg, &[pane(&snap, 480, 280)], &overlay);
    for (index, &(x, y, w, h)) in lines.iter().enumerate() {
        let stray = (y as u32..(y + h) as u32)
            .flat_map(|py| (x as u32..(x + w) as u32).map(move |px| (px, py)))
            .filter(|&(px, py)| {
                let p = frame.get_pixel(px, py);
                [bg.r, bg.g, bg.b]
                    .into_iter()
                    .zip(p.0)
                    .any(|(want, got)| want.abs_diff(got) > 2)
            })
            .count();
        assert_eq!(
            stray, 0,
            "blank status line {index} shows {stray} ink pixels"
        );
    }
}
}

parity_scene! {
/// An open menu covers a toast beneath it, panel and labels alike, as it
/// covers the terminal.
fn an_open_menu_covers_a_toast_beneath_it() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(800, 600) else {
        eprintln!("menu over toast check skipped: no GPU adapter");
        return;
    };
    let bg = cfg.theme.background;
    let row_h = menu::row_height(renderer.cell_h);
    let geometry = update_toast_geometry(
        (800.0, 600.0),
        0.0,
        1.0,
        (
            renderer.overlay_text_cell_width(),
            renderer.overlay_text_line_height(),
        ),
        7,
        "v6.0.0 is available.",
    )
    .unwrap();
    let (tx, ty, tw, th) = geometry.rect;
    let rows = ((th + 40.0) / row_h).ceil() as usize;
    let labels = vec![""; rows];
    let menu = menu_level(
        (tx - 20.0, ty - 20.0),
        &labels,
        usize::MAX,
        (tw + 40.0, row_h),
    );
    let overlay = Overlay {
        update_toast: Some(UpdateToastOverlay {
            geometry,
            message: "v6.0.0 is available.".into(),
            details: "Details".into(),
            close: "\u{00d7}".into(),
            opacity: 1.0,
            focused: None,
            hovered: None,
            pressed: None,
        }),
        context_menu: Some(menu),
        ..focused(false)
    };
    let snap = snapshot_of(80, 24, b"");
    let frame = capture(&mut renderer, &cfg, &[pane(&snap, 800, 600)], &overlay);
    let shows: Vec<_> = (ty as u32..(ty + th) as u32)
        .flat_map(|y| (tx as u32..(tx + tw) as u32).map(move |x| (x, y)))
        .filter(|&(x, y)| {
            let p = frame.get_pixel(x, y);
            [bg.r, bg.g, bg.b]
                .into_iter()
                .zip(p.0)
                .any(|(want, got)| want.abs_diff(got) > 2)
        })
        .collect();
    assert!(
        shows.is_empty(),
        "{} toast pixels show through the menu, first at {:?}",
        shows.len(),
        shows.first()
    );
}
}

parity_scene! {
/// A submenu is a layer above its parent: its panel covers the parent's
/// selection and labels where they overlap, and its shadow falls over the
/// parent's labels next to it rather than under them.
fn submenu_covers_its_parents_selection_labels_and_shadowed_edge() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(480, 220) else {
        eprintln!("submenu layering check skipped: no GPU adapter");
        return;
    };
    let bg = cfg.theme.background;
    let row_h = menu::row_height(renderer.cell_h);
    let long = "MMMMMMMMMMMMMMMMMMMMMMMM";
    let parent = || menu_level((40.0, 20.0), &[long, long, long, long], 1, (320.0, row_h));
    // Clamped against the parent, as at a window edge: the child's top sits
    // inside the parent's selected row and its bottom edge eight pixels into
    // the next row's label.
    let child_top = 20.0 + row_h + 8.0;
    let child = menu_level((120.0, child_top), &["A"], usize::MAX, (200.0, row_h));
    let child_bottom = (child_top + row_h) as u32;
    let snap = snapshot_of(20, 4, b"");
    let alone = Overlay {
        context_menu: Some(parent()),
        ..focused(false)
    };
    let nested = Overlay {
        context_menu: Some(child),
        context_menu_parents: vec![parent()],
        ..focused(false)
    };
    let without = capture(&mut renderer, &cfg, &[pane(&snap, 480, 220)], &alone);
    let with = capture(&mut renderer, &cfg, &[pane(&snap, 480, 220)], &nested);
    let luminance = |p: &image::Rgba<u8>| p[0] as u32 + p[1] as u32 + p[2] as u32;
    // Inside the child, clear of its own label, only its panel shows.
    for y in (child_top as u32 + 3)..(20 + 2 * row_h as u32 - 2) {
        for x in 160..312 {
            let p = with.get_pixel(x, y);
            assert!(
                [bg.r, bg.g, bg.b]
                    .into_iter()
                    .zip(p.0)
                    .all(|(want, got)| want.abs_diff(got) <= 2),
                "parent selection or label shows through the submenu at ({x}, {y}): {p:?}"
            );
        }
    }
    // Just below the child, the parent's label ink sits under its shadow.
    let band = |frame: &image::RgbaImage| {
        let mut brightest = 0;
        for y in child_bottom + 1..child_bottom + 6 {
            for x in 128..250 {
                brightest = brightest.max(luminance(frame.get_pixel(x, y)));
            }
        }
        brightest
    };
    let (bare, shadowed) = (band(&without), band(&with));
    assert!(
        bare > luminance(&image::Rgba([bg.r, bg.g, bg.b, 255])) + 120,
        "the parent's label is in the probe band ({bare})"
    );
    assert!(
        shadowed + 12 <= bare,
        "the parent's label paints over the submenu's shadow: {shadowed} vs {bare} unshadowed"
    );
}
}

parity_scene! {
/// A submenu's bordered edge is opaque: where its top edge crosses the
/// parent's selection and its bottom edge the next row's label, the edge
/// rows paint exactly as they do with no parent beneath.
fn submenu_edge_hides_its_parents_selection_and_labels() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(480, 220) else {
        eprintln!("submenu edge check skipped: no GPU adapter");
        return;
    };
    let bg = cfg.theme.background;
    let row_h = menu::row_height(renderer.cell_h);
    let long = "MMMMMMMMMMMMMMMMMMMMMMMM";
    let parent = || menu_level((40.0, 20.0), &[long, long, long, long], 1, (320.0, row_h));
    // Clamped against the parent: the top edge crosses the selected row and
    // the bottom edge the next row's label ink.
    let child_top = 20.0 + row_h + 12.0;
    let child = || menu_level((120.0, child_top), &["A"], usize::MAX, (200.0, row_h));
    let snap = snapshot_of(20, 4, b"");
    let frame = |renderer: &mut Renderer, overlay: &Overlay| {
        capture(renderer, &cfg, &[pane(&snap, 480, 220)], overlay)
    };
    let under = frame(
        &mut renderer,
        &Overlay {
            context_menu: Some(parent()),
            ..focused(false)
        },
    );
    let alone = frame(
        &mut renderer,
        &Overlay {
            context_menu: Some(child()),
            ..focused(false)
        },
    );
    let nested = frame(
        &mut renderer,
        &Overlay {
            context_menu: Some(child()),
            context_menu_parents: vec![parent()],
            ..focused(false)
        },
    );
    // Rows whose pixel centres lie wholly inside the child's top and bottom
    // edges: the border band and the panel just inside it. The columns keep
    // clear of the rounded corners.
    let top = child_top.ceil() as u32;
    let bottom = (child_top + row_h).floor() as u32;
    let rows = [top, top + 1, bottom - 2, bottom - 1];
    let columns = 140..300;
    let differs = |a: &image::Rgba<u8>, b: &image::Rgba<u8>| {
        a.0.iter().zip(b.0).take(3).any(|(x, y)| x.abs_diff(y) > 2)
    };
    // The parent paints something other than the terminal under both edges.
    for (edge, ys) in [("top", &rows[..2]), ("bottom", &rows[2..])] {
        let covered = ys
            .iter()
            .flat_map(|&y| columns.clone().map(move |x| (x, y)))
            .filter(|&(x, y)| differs(under.get_pixel(x, y), &image::Rgba([bg.r, bg.g, bg.b, 255])))
            .count();
        assert!(
            covered > 20,
            "the parent paints nothing under the child's {edge} edge"
        );
    }
    let shows: Vec<_> = rows
        .iter()
        .flat_map(|&y| columns.clone().map(move |x| (x, y)))
        .filter(|&(x, y)| differs(nested.get_pixel(x, y), alone.get_pixel(x, y)))
        .collect();
    assert!(
        shows.is_empty(),
        "{} parent pixels show through the submenu's edge, first at {:?}: {:?} vs {:?} alone",
        shows.len(),
        shows.first(),
        shows.first().map(|&(x, y)| nested.get_pixel(x, y)),
        shows.first().map(|&(x, y)| alone.get_pixel(x, y)),
    );
}
}

parity_scene! {
fn selection_link_and_sgr_decorations_follow_focus_and_split_fills() {
    use alacritty_terminal::selection::SelectionRange;
    use kettle_core::{Column, Line, Point};
    let _serial = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(640, 180) else {
        eprintln!("C09_GPU_SKIP: selected link and decoration colours, no adapter");
        return;
    };
    let mut snap = snapshot_of(
        30,
        4,
        b"\x1b[34;2;4;9;58;2;90;90;90mhttps://example.test\x1b[0m\x1b[?25l",
    );
    snap.selection = Some(SelectionRange::new(
        Point::new(Line(0), Column(0)),
        Point::new(Line(0), Column(29)),
        false,
    ));
    let other = snapshot_of(30, 4, b"\x1b[?25l");
    cfg.show_titlebar = false;
    cfg.unfocused_split_opacity = 0.1;
    // The resting detected-link line is one of the decorations under test,
    // and only `link-underline = always` draws it.
    cfg.link_underline = kettle_config::LinkUnderline::Always;
    for window_focused in [true, false] {
        for split_focused in [true, false] {
            let mut view = pane(&snap, 320, 180);
            view.focused = split_focused;
            let mut sibling = pane(&other, 320, 180);
            sibling.id = 2;
            sibling.focused = !split_focused;
            sibling.rect.0 = 320.0;
            sibling.terminal.0 = 320.0;
            let overlay = Overlay {
                window_focused,
                cursor_visible: false,
                links: vec![LinkRect {
                    col: 0,
                    row: 0,
                    width: 20,
                    hover: false,
                    explicit: false,
                }],
                ..Overlay::default()
            };
            let frame = capture(&mut renderer, &cfg, &[view, sibling], &overlay);
            let fill = super::theme::selection_fill(
                &cfg.theme,
                cfg.theme.background,
                window_focused,
                &mut MinimumContrastCache::default(),
            );
            let expected = super::theme::highlight_colors_cached(
                if window_focused {
                    CellHighlight::Selection
                } else {
                    CellHighlight::InactiveSelection
                },
                &cfg,
                &cfg.theme,
                cfg.theme.palette[4],
                cfg.theme.background,
                &mut MinimumContrastCache::default(),
            )
            .0;
            let attrs = renderer.pane_buffers[0].lines[0].attrs_list().get_span(0);
            assert_eq!(
                attrs.color_opt,
                Some(GColor::rgb(expected.r, expected.g, expected.b))
            );
            assert!(color::contrast_ratio(expected, fill) >= 4.5);
            // Link underlines (the focused pane's overlay) and SGR decorations
            // must survive the highlight fill: the strongest decoration ink in
            // the lower half of the first cell reaches 4.5:1 against it.
            let x = (cfg.padding_x + renderer.cell_w * 0.5) as u32;
            let rows = (cfg.padding_y + renderer.cell_h * 0.5).ceil() as u32
                ..(cfg.padding_y + renderer.cell_h).floor() as u32;
            let rows: Vec<u32> = if split_focused {
                // The link underline owns the bottom pixel row.
                vec![(cfg.padding_y + renderer.cell_h - 1.0).floor() as u32]
            } else {
                rows.collect()
            };
            let ink = rows
                .into_iter()
                .map(|y| {
                    let pixel = frame.get_pixel(x, y);
                    Rgb::new(pixel[0], pixel[1], pixel[2])
                })
                .max_by(|a, b| {
                    color::contrast_ratio(*a, fill).total_cmp(&color::contrast_ratio(*b, fill))
                })
                .expect("cell rows");
            assert!(
                color::contrast_ratio(ink, fill) >= 4.5,
                "{window_focused}/{split_focused}: {ink:?} on {fill:?}"
            );
        }
    }
}
}

parity_scene! {
/// Over a highlight a link underline is drawn like an underline of the
/// highlighted text: in its colour, at the resting 1 px weight, hovered or
/// not. Link blue, the hover accent and the 1.5 px line competed with the
/// fill. The same holds for a focused selection, an unfocused window's
/// selection and a search match, and in both `link-underline` modes; a
/// resting detected link that draws no line off a highlight draws none on
/// one either.
fn link_underlines_over_a_selection_take_the_selected_text_colour() {
    use alacritty_terminal::selection::SelectionRange;
    use kettle_core::{Column, Line, Point};
    let _serial = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(320, 120) else {
        eprintln!("C09_GPU_SKIP: link underlines over a selection, no adapter");
        return;
    };
    cfg.show_titlebar = false;
    cfg.background_opacity = 1.0;
    // A fill the theme already separates, so it is used as is, with white
    // text on it. Link blue and the accent are readable on every fill below
    // too, so only the drawing rule decides which colour an underline over
    // it takes.
    cfg.theme.background = Rgb::new(0, 0, 0);
    cfg.theme.foreground = Rgb::new(255, 255, 255);
    cfg.theme.selection_background = Rgb::new(60, 90, 190);
    cfg.theme.selection_background_user = true;
    cfg.theme.palette[4] = Rgb::new(255, 230, 0);
    let accent = Rgb::new(0, 255, 170);
    renderer.set_accent_override(Some(accent));
    let mut cache = MinimumContrastCache::default();
    assert_eq!(
        super::theme::selection_fill(&cfg.theme, cfg.theme.background, true, &mut cache),
        cfg.theme.selection_background
    );

    // Blank cells, so the lower half of each holds only fill and underline.
    let blank = snapshot_of(20, 2, b"\x1b[?25l");
    let mut selected = snapshot_of(20, 2, b"\x1b[?25l");
    selected.selection = Some(SelectionRange::new(
        Point::new(Line(0), Column(0)),
        Point::new(Line(0), Column(19)),
        false,
    ));
    let match_row = HighlightRect {
        col: 0,
        row: 0,
        width: 20,
        active: false,
    };
    let (cell_w, cell_h) = (renderer.cell_w, renderer.cell_h);
    let near = |c: Rgb, want: Rgb| {
        [(c.r, want.r), (c.g, want.g), (c.b, want.b)]
            .iter()
            .all(|&(a, b)| a.abs_diff(b) <= 2)
    };
    let centre_rows = |from: f32, to: f32| (from - 0.5).ceil() as u32..(to - 0.5).ceil() as u32;
    // The pixel rows in the lower half of a link's cells that hold a colour
    // other than `base`, with those colours.
    let line_rows = |frame: &image::RgbaImage, top: f32, base: Rgb| -> Vec<Vec<Rgb>> {
        centre_rows(top + cell_h * 0.5, top + cell_h)
            .map(|y| {
                centre_rows(cfg.padding_x + 2.0 * cell_w, cfg.padding_x + 10.0 * cell_w)
                    .map(|x| {
                        let pixel = frame.get_pixel(x, y);
                        Rgb::new(pixel[0], pixel[1], pixel[2])
                    })
                    .filter(|&c| !near(c, base))
                    .collect::<Vec<_>>()
            })
            .filter(|inks| !inks.is_empty())
            .collect()
    };
    // The highlighted row's bottom edge three quarters into a pixel, where a
    // 1 px line covers one pixel row and a 1.5 px line two.
    let shift = (0.75 - (cfg.padding_y + cell_h).fract()).rem_euclid(1.0);
    for (highlight_label, highlight, window_focused) in [
        ("focused selection", CellHighlight::Selection, true),
        (
            "unfocused selection",
            CellHighlight::InactiveSelection,
            false,
        ),
        ("search match", CellHighlight::Search(false), true),
    ] {
        let search = matches!(highlight, CellHighlight::Search(_));
        let snap = if search { &blank } else { &selected };
        let (text, fill) = super::theme::highlight_colors_cached(
            highlight,
            &cfg,
            &cfg.theme,
            cfg.theme.foreground,
            cfg.theme.background,
            &mut cache,
        );
        assert_eq!(text, cfg.theme.foreground, "{highlight_label}");
        for ink in [cfg.theme.palette[4], accent] {
            assert!(
                color::contrast_ratio(ink, fill) >= 4.5,
                "{highlight_label}: {ink:?} on {fill:?}"
            );
        }
        for (mode, (label, hover, explicit)) in [
            kettle_config::LinkUnderline::Always,
            kettle_config::LinkUnderline::Hover,
        ]
        .into_iter()
        .flat_map(|mode| {
            [
                ("detected", false, false),
                ("OSC 8", false, true),
                ("hovered", true, false),
            ]
            .map(|case| (mode, case))
        }) {
            let label = format!("{highlight_label}, {mode:?}, {label}");
            cfg.link_underline = mode;
            let link = |row| LinkRect {
                col: 2,
                row,
                width: 8,
                hover,
                explicit,
            };
            let overlay = Overlay {
                window_focused,
                cursor_visible: false,
                links: vec![link(0), link(1)],
                highlights: if search { vec![match_row] } else { Vec::new() },
                ..Overlay::default()
            };
            let mut view = pane(snap, 320, 120);
            view.rect.1 += shift;
            view.terminal.1 += shift;
            let frame = capture(&mut renderer, &cfg, &[view], &overlay);
            let top = cfg.padding_y + shift;

            let rows = line_rows(&frame, top, fill);
            if !hover && !explicit && mode == kettle_config::LinkUnderline::Hover {
                assert!(rows.is_empty(), "{label}: no resting line: {rows:?}");
                let unselected = line_rows(&frame, top + cell_h, cfg.theme.background);
                assert!(unselected.is_empty(), "{label}: {unselected:?}");
                continue;
            }
            assert!(!rows.is_empty(), "{label}: the underline stays drawn");
            assert_eq!(rows.len(), 1, "{label}: a 1 px line covers one pixel row");
            for ink in rows.iter().flatten() {
                assert!(
                    near(*ink, text),
                    "{label}: underline {ink:?} over the highlight, its text is {text:?}"
                );
            }
            // Off the highlight the link keeps its own ink.
            let unselected = line_rows(&frame, top + cell_h, cfg.theme.background);
            assert!(!unselected.is_empty(), "{label}: unselected link drawn");
            assert!(
                unselected.iter().flatten().all(|&ink| !near(ink, text)),
                "{label}: unselected link ink"
            );
        }
    }
}
}

parity_scene! {
/// Detected links (URLs and paths) rest without an underline by default, so
/// a screen of them stays quiet and the hovered link stands out; a UX panel
/// found the always-on lines busy and competing with selections.
/// `link-underline = always` brings the thin dim resting line back. An OSC 8
/// link rests dotted and a hovered link is a solid accent line in both modes,
/// and a reload that changes the mode repaints with no cached line left.
fn detected_links_are_underlined_on_hover_unless_link_underline_is_always() {
    use kettle_config::LinkUnderline;
    let _serial = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(320, 80) else {
        eprintln!("C12_GPU_SKIP: link underline modes, no adapter");
        return;
    };
    assert_eq!(cfg.link_underline, LinkUnderline::Hover);
    cfg.show_titlebar = false;
    cfg.background_opacity = 1.0;
    let accent = Rgb::new(0, 255, 170);
    renderer.set_accent_override(Some(accent));
    let background = cfg.theme.background;
    // Blank cells, so the lower half of each holds only background and line.
    let snap = snapshot_of(20, 1, b"\x1b[?25l");
    let (cell_w, cell_h) = (renderer.cell_w, renderer.cell_h);
    let near = |c: Rgb, want: Rgb| {
        [(c.r, want.r), (c.g, want.g), (c.b, want.b)]
            .iter()
            .all(|&(a, b)| a.abs_diff(b) <= 2)
    };
    let centres = |from: f32, to: f32| (from - 0.5).ceil() as u32..(to - 0.5).ceil() as u32;
    // The bottom edge three quarters into a pixel, where a 1 px line covers
    // one pixel row and the 1.5 px hover line two.
    let shift = (0.75 - (cfg.padding_y + cell_h).fract()).rem_euclid(1.0);
    let top = cfg.padding_y + shift;
    let columns = centres(cfg.padding_x + 2.0 * cell_w, cfg.padding_x + 10.0 * cell_w);
    // Each pixel row in the lower half of the link's cells that holds a line,
    // with the colours and the share of the link's width it covers.
    let mut lines = |cfg: &Config, hover: bool, explicit: bool| -> Vec<(Vec<Rgb>, f32)> {
        let overlay = Overlay {
            window_focused: true,
            cursor_visible: false,
            links: vec![LinkRect {
                col: 2,
                row: 0,
                width: 8,
                hover,
                explicit,
            }],
            ..Overlay::default()
        };
        let mut view = pane(&snap, 320, 80);
        view.rect.1 += shift;
        view.terminal.1 += shift;
        let frame = capture(&mut renderer, cfg, &[view], &overlay);
        centres(top + cell_h * 0.5, top + cell_h)
            .filter_map(|y| {
                let inks: Vec<Rgb> = columns
                    .clone()
                    .map(|x| {
                        let pixel = frame.get_pixel(x, y);
                        Rgb::new(pixel[0], pixel[1], pixel[2])
                    })
                    .filter(|&c| !near(c, background))
                    .collect();
                let share = inks.len() as f32 / columns.len() as f32;
                (!inks.is_empty()).then_some((inks, share))
            })
            .collect()
    };
    let solid = |rows: &[(Vec<Rgb>, f32)]| rows.iter().all(|(_, share)| *share > 0.9);
    let dotted =
        |rows: &[(Vec<Rgb>, f32)]| rows.iter().all(|(_, share)| (0.15..0.6).contains(share));

    // A reload flips the mode on the same renderer, so each frame also shows
    // that nothing of the previous mode's line is kept.
    for mode in [
        LinkUnderline::Hover,
        LinkUnderline::Always,
        LinkUnderline::Hover,
    ] {
        cfg.link_underline = mode;
        let resting = lines(&cfg, false, false);
        if mode == LinkUnderline::Always {
            assert_eq!(resting.len(), 1, "{mode:?}: a thin resting line");
            assert!(solid(&resting), "{mode:?}: the resting line is solid");
            assert!(
                resting[0].0.iter().all(|&ink| !near(ink, accent)),
                "{mode:?}: the resting line is not the hover accent"
            );
        } else {
            assert!(
                resting.is_empty(),
                "{mode:?}: a resting detected link drew {resting:?}"
            );
        }

        let osc8 = lines(&cfg, false, true);
        assert_eq!(osc8.len(), 1, "{mode:?}: OSC 8 rests as a thin line");
        assert!(dotted(&osc8), "{mode:?}: OSC 8 rests dotted: {osc8:?}");

        for explicit in [false, true] {
            let hovered = lines(&cfg, true, explicit);
            assert_eq!(
                hovered.len(),
                2,
                "{mode:?}, {explicit}: the 1.5 px hover line"
            );
            assert!(solid(&hovered), "{mode:?}, {explicit}: hover is solid");
            // The lower row is fully covered, so it carries the accent itself.
            assert!(
                hovered[1].0.iter().all(|&ink| near(ink, accent)),
                "{mode:?}, {explicit}: hover takes the accent: {hovered:?}"
            );
        }
    }
}
}

parity_scene! {
/// A selected cell keeps the selection visible against the background it
/// shows when unselected, including a program-set background and a dimmed
/// split. The row's fill was resolved against the undimmed default background
/// only, so a cell whose SGR background happened to be that fill lost the
/// selection (1:1).
fn a_selected_cell_with_its_own_background_gets_a_fill_that_separates_from_it() {
    use alacritty_terminal::selection::SelectionRange;
    use kettle_core::{Column, Line, Point};
    let _serial = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(640, 120) else {
        eprintln!("C09_GPU_SKIP: selection over cell backgrounds, no adapter");
        return;
    };
    cfg.show_titlebar = false;
    cfg.background_opacity = 1.0;
    cfg.unfocused_split_opacity = 0.1;
    // Explicit user colours retain the fill-only contrast policy.
    cfg.theme.selection_background_user = true;
    let (cell_w, cell_h) = (renderer.cell_w, renderer.cell_h);
    // Cells 0..5 of both rows carry the default selection fill as their own
    // background; only row 0 is selected, so row 1 shows what row 0 would.
    let own = super::theme::selection_fill(
        &cfg.theme,
        cfg.theme.background,
        true,
        &mut MinimumContrastCache::default(),
    );
    let sgr = format!("\x1b[48;2;{};{};{}m", own.r, own.g, own.b);
    let mut snap = snapshot_of(
        20,
        2,
        format!("{sgr}  X  \x1b[0m\r\n{sgr}     \x1b[0m\x1b[?25l").as_bytes(),
    );
    snap.selection = Some(SelectionRange::new(
        Point::new(Line(0), Column(0)),
        Point::new(Line(0), Column(19)),
        false,
    ));
    let other = snapshot_of(20, 2, b"\x1b[?25l");
    for window_focused in [true, false] {
        for split_focused in [true, false] {
            let mut view = pane(&snap, 320, 120);
            view.focused = split_focused;
            let mut sibling = pane(&other, 320, 120);
            sibling.id = 2;
            sibling.focused = !split_focused;
            sibling.rect.0 = 320.0;
            sibling.terminal.0 = 320.0;
            let overlay = Overlay {
                window_focused,
                cursor_visible: false,
                ..Overlay::default()
            };
            let frame = capture(&mut renderer, &cfg, &[view, sibling], &overlay);
            let pixel = |col: f32, row: f32| {
                let p = frame.get_pixel(
                    (cfg.padding_x + (col + 0.5) * cell_w) as u32,
                    (cfg.padding_y + (row + 0.5) * cell_h) as u32,
                );
                Rgb::new(p[0], p[1], p[2])
            };
            let case = format!("window {window_focused}, split {split_focused}");
            // Rounding in the GPU's blend and the colour math.
            let floor = (if window_focused { 3.0 } else { 2.0 }) - 0.1;
            for (col, label) in [(0.0, "own background"), (10.0, "default background")] {
                let (selected, shown) = (pixel(col, 0.0), pixel(col, 1.0));
                assert!(
                    color::contrast_ratio(selected, shown) >= floor,
                    "{case}, {label}: fill {selected:?} beside {shown:?}"
                );
            }
            let attrs = renderer.pane_buffers[0].lines[0].attrs_list().get_span(2);
            let ink = attrs.color_opt.expect("selected text has a colour");
            let ink = Rgb::new(ink.r(), ink.g(), ink.b());
            assert!(
                color::contrast_ratio(ink, pixel(0.0, 0.0)) >= 4.5 - 0.1,
                "{case}: text {ink:?} on {:?}",
                pixel(0.0, 0.0)
            );
        }
    }
}
}

parity_scene! {
/// One selection across program-set backgrounds keeps one fill wherever that
/// fill stands out from the cell's background. Resolving every cell against
/// its own background made a patchwork in TokyoNight Night: an inverse status
/// bar (`#c0caf5`) or a green segment (`#9ece6a`) dropped back to the raw
/// `#283457`, which already separates from them, beside the `#4d64a6` row.
/// A cell the row's fill does not stand out from (`#565f89`, or the fill
/// itself) still gets a fill of its own, and its text follows that fill.
fn a_selection_over_program_backgrounds_keeps_one_fill_where_it_separates() {
    use alacritty_terminal::selection::SelectionRange;
    use kettle_core::{Column, Line, Point};
    let _serial = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(400, 80) else {
        eprintln!("C09_GPU_SKIP: one selection fill across backgrounds, no adapter");
        return;
    };
    cfg.show_titlebar = false;
    cfg.background_opacity = 1.0;
    cfg.theme = cfg.theme_by_name("TokyoNight Night");
    // Explicit user colours retain the fill-only contrast policy.
    cfg.theme.selection_background_user = true;
    let theme = cfg.theme.clone();
    let mut cache = MinimumContrastCache::default();
    let row_fill = |focused: bool, cache: &mut MinimumContrastCache| {
        super::theme::selection_fill(&theme, theme.background, focused, cache)
    };
    assert_eq!(row_fill(true, &mut cache), Rgb::new(0x4d, 0x64, 0xa6));
    // Segments of four cells: the default background, then program-set ones.
    let segments = [
        None,
        Some(Rgb::new(0xc0, 0xca, 0xf5)),
        Some(Rgb::new(0x9e, 0xce, 0x6a)),
        Some(Rgb::new(0x56, 0x5f, 0x89)),
        Some(row_fill(true, &mut cache)),
    ];
    let mut text = String::new();
    for background in segments {
        if let Some(c) = background {
            text.push_str(&format!("\x1b[48;2;{};{};{}m", c.r, c.g, c.b));
        }
        text.push_str(" X  \x1b[0m");
    }
    text.push_str("\x1b[?25l");
    let mut snap = snapshot_of(20, 2, text.as_bytes());
    snap.selection = Some(SelectionRange::new(
        Point::new(Line(0), Column(0)),
        Point::new(Line(0), Column(19)),
        false,
    ));
    let (cell_w, cell_h) = (renderer.cell_w, renderer.cell_h);
    let near = |a: Rgb, b: Rgb| {
        [(a.r, b.r), (a.g, b.g), (a.b, b.b)]
            .iter()
            .all(|&(x, y)| x.abs_diff(y) <= 2)
    };
    for window_focused in [true, false] {
        let overlay = Overlay {
            window_focused,
            cursor_visible: false,
            ..Overlay::default()
        };
        let frame = capture(&mut renderer, &cfg, &[pane(&snap, 400, 80)], &overlay);
        let pixel = |col: usize| {
            let p = frame.get_pixel(
                (cfg.padding_x + (col as f32 + 0.5) * cell_w) as u32,
                (cfg.padding_y + 0.5 * cell_h) as u32,
            );
            Rgb::new(p[0], p[1], p[2])
        };
        let row = row_fill(window_focused, &mut cache);
        let minimum = if window_focused { 3.0 } else { 2.0 };
        let case = if window_focused {
            "focused"
        } else {
            "unfocused"
        };
        for (index, background) in segments.iter().enumerate() {
            let background = background.unwrap_or(theme.background);
            let separates = color::contrast_ratio(row, background) >= minimum;
            // The reviewed cases: the light and bright segments separate from
            // the row's fill, the mid-tone and the fill itself do not.
            assert_eq!(
                separates,
                index < 3,
                "{case}: segment {index} {background:?}"
            );
            // Cells 2 and 3 of a segment are blank: only the fill shows there.
            let fill = pixel(index * 4 + 2);
            assert!(
                near(fill, pixel(index * 4 + 3)),
                "{case}: segment {index} is one fill"
            );
            if separates {
                assert!(
                    near(fill, row),
                    "{case}: {fill:?} over {background:?}, the row's fill is {row:?}"
                );
            } else {
                assert!(!near(fill, row), "{case}: {fill:?} over {background:?}");
                assert!(
                    color::contrast_ratio(fill, background) >= minimum - 0.1,
                    "{case}: {fill:?} over {background:?}"
                );
            }
            let attrs = renderer.pane_buffers[0].lines[0]
                .attrs_list()
                .get_span(index * 4 + 1);
            let ink = attrs.color_opt.expect("selected text has a colour");
            let ink = Rgb::new(ink.r(), ink.g(), ink.b());
            assert!(
                color::contrast_ratio(ink, fill) >= 4.5 - 0.1,
                "{case}: text {ink:?} on {fill:?} over {background:?}"
            );
        }
    }
}
}

parity_scene! {
fn unfocused_window_and_split_cursor_are_steady_and_respect_dectcem() {
    use alacritty_terminal::vte::ansi::CursorShape;
    let _serial = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(400, 160) else {
        eprintln!("C09_GPU_SKIP: unfocused cursor, no adapter");
        return;
    };
    cfg.show_titlebar = false;
    cfg.theme.cursor = Rgb::new(255, 0, 80);
    let mut snap = snapshot_of(20, 4, b"\r");
    for window_focused in [true, false] {
        for pane_focused in [true, false] {
            if window_focused && pane_focused {
                continue;
            }
            let mut view = pane(&snap, 400, 160);
            view.focused = pane_focused;
            let overlay = Overlay {
                window_focused,
                cursor_visible: false,
                ..Overlay::default()
            };
            let off = capture(&mut renderer, &cfg, &[view], &overlay);
            assert!(cursor_pixels(&off, &cfg, &snap) > 10);
            assert!(
                renderer.cursor_quad_range.is_none(),
                "inactive cursor must not blink"
            );
            assert!(
                renderer.pending_cursor_glyph.is_none(),
                "hollow cursor must not invert text"
            );
        }
    }
    snap.cursor.shape = CursorShape::Hidden;
    let off = capture(
        &mut renderer,
        &cfg,
        &[pane(&snap, 400, 160)],
        &Overlay::default(),
    );
    assert_eq!(cursor_pixels(&off, &cfg, &snap), 0);
    cfg.cursor_unfocused_style = kettle_config::CursorUnfocusedStyle::Hidden;
    snap.cursor.shape = CursorShape::Block;
    let off = capture(
        &mut renderer,
        &cfg,
        &[pane(&snap, 400, 160)],
        &Overlay::default(),
    );
    assert_eq!(cursor_pixels(&off, &cfg, &snap), 0);
}
}

parity_scene! {
/// The focused pane's title is bold, the others regular, so which pane has
/// focus does not rest on the titlebar colour alone; moving focus reshapes.
fn the_focused_pane_title_is_bold() {
    let _serial = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(640, 200) else {
        eprintln!("PANE_TITLE_WEIGHT_GPU_SKIP: no adapter");
        return;
    };
    cfg.show_titlebar = true;
    let snap = snapshot_of(20, 4, b"left");
    let other = snapshot_of(20, 4, b"right");
    let weights = |renderer: &mut Renderer, focus_left: bool| {
        let mut left = pane(&snap, 320, 200);
        left.rect = (0.0, 0.0, 320.0, 200.0);
        left.titlebar = Some((0.0, 0.0, 320.0, 24.0));
        left.terminal = (0.0, 24.0, 320.0, 176.0);
        left.title = "left";
        left.focused = focus_left;
        let mut right = pane(&other, 320, 200);
        right.id = 2;
        right.rect = (320.0, 0.0, 320.0, 200.0);
        right.titlebar = Some((320.0, 0.0, 320.0, 24.0));
        right.terminal = (320.0, 24.0, 320.0, 176.0);
        right.title = "right";
        right.focused = !focus_left;
        capture(renderer, &cfg, &[left, right], &focused(true));
        [0, 1].map(|i| {
            renderer.pane_titlebar_buffers[i].lines[0]
                .attrs_list()
                .defaults()
                .weight
        })
    };
    assert_eq!(
        weights(&mut renderer, true),
        [glyphon::Weight::BOLD, glyphon::Weight::NORMAL]
    );
    assert_eq!(
        weights(&mut renderer, false),
        [glyphon::Weight::NORMAL, glyphon::Weight::BOLD]
    );
}
}

/// A live renderer starts with the bundled Regular face alone and loads Bold
/// on demand. Bold chrome (the focused pane's title, a dialog's heading) is
/// a demand: shaped before the face loads, the focused title fell to the
/// nearest bold face the system had, a proportional sans on macOS, while the
/// other titles kept the terminal face. Plain text in one pane still defers.
#[test]
fn bold_chrome_is_shaped_in_the_bundled_bold_face_from_a_cold_start() {
    let _serial = gpu_test_guard();
    let cold = |width, height| {
        let (mut renderer, mut cfg) = renderer(width, height)?;
        cfg.font_family = kettle_config::font::FAMILY.into();
        cfg.show_titlebar = true;
        renderer.font_family = cfg.font_family.clone().into();
        renderer.font_system =
            FontSystem::new_with_locale_and_db("en-US".into(), fontdb::Database::new());
        load_bundled_font(&mut renderer.font_system, kettle_config::font::REGULAR);
        renderer.bundled_style_faces_loaded = false;
        renderer.chrome_style_key = 0;
        Some((renderer, cfg))
    };
    let Some((mut renderer, cfg)) = cold(640, 200) else {
        eprintln!("BOLD_CHROME_GPU_SKIP: no adapter");
        return;
    };
    let snap = snapshot_of(20, 4, b"left");
    let other = snapshot_of(20, 4, b"right");
    capture(
        &mut renderer,
        &cfg,
        &[pane(&snap, 640, 200)],
        &focused(true),
    );
    assert!(
        !renderer.bundled_style_faces_loaded,
        "one plain pane keeps the deferral"
    );

    let mut left = pane(&snap, 320, 200);
    left.rect = (0.0, 0.0, 320.0, 200.0);
    left.titlebar = Some((0.0, 0.0, 320.0, 24.0));
    left.terminal = (0.0, 24.0, 320.0, 176.0);
    left.title = "left";
    left.focused = true;
    let mut right = pane(&other, 320, 200);
    right.id = 2;
    right.rect = (320.0, 0.0, 320.0, 200.0);
    right.titlebar = Some((320.0, 0.0, 320.0, 24.0));
    right.terminal = (320.0, 24.0, 320.0, 176.0);
    right.title = "right";
    right.focused = false;
    capture(&mut renderer, &cfg, &[left, right], &focused(true));
    assert!(renderer.bundled_style_faces_loaded);
    for (index, weight) in [(0, fontdb::Weight::BOLD), (1, fontdb::Weight::NORMAL)] {
        let glyphs: Vec<_> = renderer.pane_titlebar_buffers[index]
            .layout_runs()
            .flat_map(|run| run.glyphs)
            .collect();
        assert!(!glyphs.is_empty());
        for glyph in glyphs {
            let face = renderer.font_system.db().face(glyph.font_id).unwrap();
            assert_eq!(face.weight, weight, "title {index}");
            assert!(
                face.families
                    .iter()
                    .any(|(name, _)| name == kettle_config::font::FAMILY),
                "title {index} in {:?}",
                face.families
            );
        }
    }

    let Some((mut renderer, cfg)) = cold(800, 600) else {
        return;
    };
    let snap = snapshot_of(80, 24, b"terminal context");
    capture(
        &mut renderer,
        &cfg,
        &[pane(&snap, 800, 600)],
        &confirmation_overlay(),
    );
    assert!(
        renderer.bundled_style_faces_loaded,
        "a dialog's bold heading loads the face"
    );
}

parity_scene! {
/// A default-emoji character without U+FE0F asks for the colour face too:
/// on Linux a monochrome symbol face can come first in the cascade. U+FE0E
/// still keeps the text face.
fn default_emoji_without_a_selector_asks_for_the_colour_face() {
    let _serial = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(320, 120) else {
        eprintln!("EMOJI_DEFAULT_GPU_SKIP: no adapter");
        return;
    };
    let Some(family) = renderer.emoji_family else {
        eprintln!("EMOJI_DEFAULT_GPU_SKIP: no colour-emoji face");
        return;
    };
    let snap = snapshot_of(
        20,
        4,
        "\u{1f600} \u{231a} \u{231a}\u{fe0e}\x1b[?25l".as_bytes(),
    );
    capture(
        &mut renderer,
        &cfg,
        &[pane(&snap, 320, 120)],
        &focused(true),
    );
    let attrs = renderer.pane_buffers[0].lines[0].attrs_list().clone();
    let text = renderer.pane_buffers[0].lines[0].text().to_owned();
    let family_at = |needle: &str, nth: usize| {
        let at = text.match_indices(needle).nth(nth).unwrap().0;
        attrs.get_span(at).family
    };
    assert_eq!(family_at("\u{1f600}", 0), glyphon::Family::Name(family));
    assert_eq!(family_at("\u{231a}", 0), glyphon::Family::Name(family));
    assert_ne!(family_at("\u{231a}", 1), glyphon::Family::Name(family));
}
}

/// A program title with a ZWJ sequence, a check mark, a flag, a skin tone,
/// a keycap and a text symbol asking for emoji: the title the 6.0 panel set
/// (C21-H01), plus the keycap and the symbol.
const CHROME_EMOJI_TITLE: &str = "\u{1f469}\u{200d}\u{1f4bb} build \u{2705} \
    \u{1f1ef}\u{1f1f5} \u{1f44d}\u{1f3fd} 1\u{fe0f}\u{20e3} \u{26a0}\u{fe0f} done";

/// The graphemes of `CHROME_EMOJI_TITLE` that are presented as emoji.
const CHROME_EMOJI_GRAPHEMES: [&str; 6] = [
    "\u{1f469}\u{200d}\u{1f4bb}",
    "\u{2705}",
    "\u{1f1ef}\u{1f1f5}",
    "\u{1f44d}\u{1f3fd}",
    "1\u{fe0f}\u{20e3}",
    "\u{26a0}\u{fe0f}",
];

/// The graphemes of `line` that ask for the `emoji` family, checking that
/// each asks for it on every byte, so the whole cluster is shaped in one
/// face, at the face's own regular weight, and keeps the line's other
/// attributes. cosmic-text takes a named family only at exactly the weight
/// asked for, and colour-emoji faces have one weight: a bold title asking
/// for the face in bold was given a bold text face instead.
fn emoji_graphemes_of(line: &glyphon::BufferLine, emoji: &str) -> Vec<String> {
    use unicode_segmentation::UnicodeSegmentation;
    let text = line.text();
    let attrs = line.attrs_list();
    let defaults = attrs.defaults();
    let mut found = Vec::new();
    for (at, grapheme) in text.grapheme_indices(true) {
        let spans: Vec<_> = (at..at + grapheme.len())
            .map(|byte| attrs.get_span(byte))
            .collect();
        let asked = spans
            .iter()
            .filter(|span| span.family == glyphon::Family::Name(emoji))
            .count();
        if asked == 0 {
            continue;
        }
        assert_eq!(asked, spans.len(), "{text:?}: {grapheme:?} is split");
        for span in spans {
            assert_eq!(
                span.weight,
                glyphon::Weight::NORMAL,
                "{text:?}: {grapheme:?} asks for the face in a weight it lacks"
            );
            assert!(
                span.family(defaults.family).weight(defaults.weight) == defaults,
                "{text:?}: {grapheme:?} lost the line's other attributes"
            );
        }
        found.push(grapheme.to_owned());
    }
    found
}

/// A tab strip of two tabs titled `title`, wide enough to hold it whole,
/// with `title` as the tooltip too.
fn emoji_title_tabs(title: &str, width: f32) -> TabBar {
    let mut tabs = TabBar::hidden();
    tabs.height = 32.0;
    tabs.band = (0.0, 0.0, width, tabs.height);
    tabs.tooltip = Some(title.into());
    for idx in 0..2 {
        let rect = (idx as f32 * width / 2.0, 0.0, width / 2.0, tabs.height);
        tabs.segments.push(TabSeg {
            idx,
            rect,
            title_rect: (rect.0 + 8.0, 0.0, rect.2 - 16.0, rect.3),
            hint: None,
            close: (0.0, 0.0, 0.0, 0.0),
            title: title.into(),
            path: None,
            active: idx == 0,
            activity: TabActivity::Normal,
        });
    }
    tabs
}

/// The GNOME header's lone title, `title`, in a lane wide enough for it.
fn emoji_title_header(title: &str, width: f32) -> TabBar {
    let mut tabs = gnome_header_tabs(width, 1.0, 1);
    tabs.segments[0].title = title.into();
    tabs.segments[0].rect = (100.0, 0.0, width - 200.0, tabs.height);
    tabs.segments[0].title_rect = tabs.segments[0].rect;
    tabs
}

parity_scene! {
/// Chrome titles ask for the colour-emoji face on each grapheme presented as
/// emoji, as the grid's rows do, over the whole grapheme. Shaped in the
/// terminal's family alone, the fallback cascade picks each codepoint's
/// face: on Linux FreeSans comes before Noto Color Emoji and has the
/// regional indicators and U+2705, so a flag drew as two boxed letters and
/// a check mark in monochrome. The face named here need not exist: the
/// spans are what the shaper is asked for, whatever fonts the host has.
fn chrome_titles_ask_for_the_colour_emoji_face_on_whole_emoji_graphemes() {
    const EMOJI: &str = "Kettle Fixture Colour Emoji";
    let _serial = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(800, 240) else {
        no_gpu_adapter();
        return;
    };
    // Before the first frame: the chrome caches key on text.
    renderer.emoji_family = Some(EMOJI);
    cfg.show_titlebar = true;
    let snap = snapshot_of(20, 4, b"\x1b[?25l");
    let mut terminal = pane(&snap, 800, 240);
    terminal.rect = (0.0, 32.0, 800.0, 208.0);
    terminal.titlebar = Some((0.0, 32.0, 800.0, 24.0));
    terminal.terminal = (0.0, 56.0, 800.0, 184.0);
    terminal.title = CHROME_EMOJI_TITLE;
    let tabs = emoji_title_tabs(CHROME_EMOJI_TITLE, 800.0);
    capture_with_tabs(&mut renderer, &cfg, &[terminal], &focused(true), &tabs);
    for (name, buffer) in [
        ("the active tab", &renderer.tab_buffers[0]),
        ("a background tab", &renderer.tab_buffers[1]),
        ("the tooltip", &renderer.tab_tooltip_buffer),
        (
            "the focused pane's titlebar",
            &renderer.pane_titlebar_buffers[0],
        ),
    ] {
        let line = &buffer.lines[0];
        assert!(
            line.text().contains(CHROME_EMOJI_TITLE),
            "{name}: the fixture must fit whole: {:?}",
            line.text()
        );
        assert_eq!(
            emoji_graphemes_of(line, EMOJI),
            CHROME_EMOJI_GRAPHEMES,
            "{name}"
        );
    }
    let snap = snapshot_of(20, 4, b"\x1b[?25l");
    let mut terminal = pane(&snap, 800, 240);
    terminal.rect = (0.0, 46.0, 800.0, 194.0);
    terminal.terminal = terminal.rect;
    let header = emoji_title_header(CHROME_EMOJI_TITLE, 800.0);
    capture_with_tabs(&mut renderer, &cfg, &[terminal], &focused(true), &header);
    let line = &renderer.header_title_buffer.lines[0];
    assert_eq!(
        line.text(),
        CHROME_EMOJI_TITLE,
        "the header title fits whole"
    );
    assert_eq!(line.attrs_list().defaults().weight, glyphon::Weight::BOLD);
    assert_eq!(
        emoji_graphemes_of(line, EMOJI),
        CHROME_EMOJI_GRAPHEMES,
        "the header title"
    );
    assert!(
        renderer.header_title_width > 0.0,
        "the header title is measured as it is drawn"
    );
}
}

parity_scene! {
/// With the host's colour-emoji face, a chrome title draws each emoji
/// grapheme exactly as that face shapes it alone, the grid's choice: a flag
/// is the face's one flag glyph (two letter glyphs where the face has no
/// flags, as Segoe UI Emoji), never a text face's boxed letters, in the
/// regular tab titles and in the bold focused pane title and header title.
/// Only graphemes the face itself covers are compared, at least the flag and
/// the check mark. Skipped on a host without such a face.
fn chrome_titles_draw_emoji_in_the_colour_emoji_face() {
    let _serial = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(800, 160) else {
        no_gpu_adapter();
        return;
    };
    let Some(emoji) = renderer.emoji_family else {
        eprintln!("CHROME_EMOJI_FACE_SKIP: no colour-emoji face");
        return;
    };
    // The face's own shaping of each grapheme, the reference: `None` where
    // the face lacks it and shaping fell back to another face, which would
    // make a match prove nothing.
    let mut alone = |grapheme: &str| {
        let mut buffer = TextBuffer::new(&mut renderer.font_system, Metrics::new(16.0, 20.0));
        buffer.set_text(
            grapheme,
            &Attrs::new().family(glyphon::Family::Name(emoji)),
            Shaping::Advanced,
            None,
        );
        buffer.shape_until_scroll(&mut renderer.font_system, false);
        let glyphs: Vec<_> = buffer
            .layout_runs()
            .flat_map(|run| run.glyphs.iter().map(|g| (g.font_id, g.glyph_id)))
            .collect();
        let db = renderer.font_system.db();
        let in_face = |id| {
            db.face(id)
                .is_some_and(|face| face.families.iter().any(|(name, _)| name == emoji))
        };
        (!glyphs.is_empty() && glyphs.iter().all(|&(id, glyph)| glyph != 0 && in_face(id)))
            .then_some(glyphs)
    };
    let reference: Vec<_> = CHROME_EMOJI_GRAPHEMES.map(&mut alone).into();
    for (grapheme, want) in CHROME_EMOJI_GRAPHEMES.iter().zip(&reference) {
        if want.is_none() {
            eprintln!("CHROME_EMOJI_FACE_LACKS: {grapheme:?} in {emoji}");
        }
    }
    for covered in ["\u{2705}", "\u{1f1ef}\u{1f1f5}"] {
        let i = CHROME_EMOJI_GRAPHEMES.iter().position(|g| *g == covered);
        assert!(
            i.is_some_and(|i| reference[i].is_some()),
            "{emoji} must draw {covered:?} itself"
        );
    }
    let reference: Vec<_> = CHROME_EMOJI_GRAPHEMES
        .iter()
        .zip(reference)
        .filter_map(|(grapheme, want)| Some((*grapheme, want?)))
        .collect();
    let shaped = |buffer: &TextBuffer, grapheme: &str| {
        let text = buffer.lines[0].text();
        let at = text.find(grapheme).expect("the grapheme is drawn");
        buffer
            .layout_runs()
            .flat_map(|run| run.glyphs.iter())
            .filter(|g| g.start >= at && g.end <= at + grapheme.len())
            .map(|g| (g.font_id, g.glyph_id))
            .collect::<Vec<_>>()
    };
    let advances = |buffer: &TextBuffer, grapheme: &str| {
        let at = buffer.lines[0].text().find(grapheme).unwrap();
        buffer
            .layout_runs()
            .flat_map(|run| run.glyphs.iter())
            .filter(|g| g.start >= at && g.end <= at + grapheme.len())
            .map(|g| g.w)
            .collect::<Vec<f32>>()
    };
    cfg.show_titlebar = true;
    let snap = snapshot_of(20, 4, b"\x1b[?25l");
    let mut terminal = pane(&snap, 800, 160);
    terminal.rect = (0.0, 32.0, 800.0, 128.0);
    terminal.titlebar = Some((0.0, 32.0, 800.0, 24.0));
    terminal.terminal = (0.0, 56.0, 800.0, 104.0);
    terminal.title = CHROME_EMOJI_TITLE;
    let tabs = emoji_title_tabs(CHROME_EMOJI_TITLE, 800.0);
    capture_with_tabs(&mut renderer, &cfg, &[terminal], &focused(true), &tabs);
    let cell = renderer.overlay_text_cell_width();
    for (grapheme, want) in &reference {
        assert_eq!(
            shaped(&renderer.tab_buffers[0], grapheme),
            *want,
            "{grapheme:?} in a tab title, in {emoji}"
        );
        // The tab strip fits titles by columns of the cell width. One emoji
        // glyph is not a whole number of cells, but it must not draw a cell
        // past the columns it is measured as, or the fitted title overflows.
        // Glyphs without an advance do not count (Apple Color Emoji shapes a
        // keycap and U+26A0 U+FE0F as two); a face with no flags draws two
        // letters, which this does not cover.
        let advances = advances(&renderer.tab_buffers[0], grapheme);
        if advances.iter().filter(|w| **w > 0.0).count() == 1 {
            let drawn: f32 = advances.iter().sum();
            let measured = display_width(grapheme) as f32 * cell;
            assert!(
                drawn <= measured + cell * 0.5,
                "{grapheme:?} draws {drawn} px wide but measures {measured} px, in {emoji}"
            );
        }
        assert_eq!(
            shaped(&renderer.pane_titlebar_buffers[0], grapheme),
            *want,
            "{grapheme:?} in the bold focused pane title, in {emoji}"
        );
    }
    cfg.show_titlebar = false;
    let mut terminal = pane(&snap, 800, 160);
    terminal.rect = (0.0, 46.0, 800.0, 114.0);
    terminal.terminal = terminal.rect;
    let header = emoji_title_header(CHROME_EMOJI_TITLE, 800.0);
    capture_with_tabs(&mut renderer, &cfg, &[terminal], &focused(true), &header);
    for (grapheme, want) in &reference {
        assert_eq!(
            shaped(&renderer.header_title_buffer, grapheme),
            *want,
            "{grapheme:?} in the bold header title, in {emoji}"
        );
    }
    eprintln!("CHROME_EMOJI_FACE_PASS: {emoji}");
}
}

/// A tab or pane title is fitted to its lane in columns of the cell width,
/// and drawn on one line whatever its shaped width. A label that filled its
/// lane exactly could shape a hair wider in floating point, or by an emoji
/// glyph's fraction of a cell, and then wrapped at its last space, losing
/// its tail and the ellipsis to a second line the lane clips.
#[test]
fn chrome_titles_stay_on_one_line_in_every_lane() {
    let _serial = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(800, 200) else {
        no_gpu_adapter();
        return;
    };
    cfg.show_titlebar = true;
    let overlay = focused(true);
    let snap = snapshot_of(20, 4, b"\x1b[?25l");
    let mut wrapped = Vec::new();
    for title in [
        "build log for the nightly release of the project",
        CHROME_EMOJI_TITLE,
    ] {
        for lane in 40..=400 {
            let lane = lane as f32;
            let mut tabs = TabBar::hidden();
            tabs.height = 32.0;
            tabs.band = (0.0, 0.0, 800.0, tabs.height);
            tabs.segments.push(TabSeg {
                idx: 0,
                rect: (0.0, 0.0, lane + 16.0, tabs.height),
                title_rect: (8.0, 0.0, lane, tabs.height),
                hint: None,
                close: (0.0, 0.0, 0.0, 0.0),
                title: title.into(),
                path: None,
                active: true,
                activity: TabActivity::Normal,
            });
            let mut terminal = pane(&snap, 800, 200);
            terminal.rect = (0.0, 32.0, lane, 168.0);
            terminal.titlebar = Some((0.0, 32.0, lane, 24.0));
            terminal.terminal = (0.0, 56.0, lane, 144.0);
            terminal.title = title;
            let _ = renderer
                .render_frame(&[terminal], &tabs, &cfg, &overlay)
                .expect("frame");
            for (name, buffer) in [
                ("tab", &renderer.tab_buffers[0]),
                ("pane", &renderer.pane_titlebar_buffers[0]),
            ] {
                let lines = buffer.layout_runs().count();
                if lines != 1 {
                    wrapped.push(format!(
                        "{name} in a {lane} px lane: {lines} lines of {:?}",
                        buffer.lines[0].text()
                    ));
                }
            }
        }
    }
    assert!(wrapped.is_empty(), "{}", wrapped.join("\n"));
}

parity_scene! {
/// The command palette shapes a row's matched characters in the colour the
/// row's own surface needs, so the selected row's matches read on its
/// accent-tinted fill, and moving the selection reshapes the rows it leaves
/// and enters. Matches are in the bold face, which keeps the row's width.
fn palette_matches_are_shaped_in_their_rows_contrast_checked_color() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(480, 220) else {
        eprintln!("palette match colour check skipped: no GPU adapter");
        return;
    };
    let row_h = menu::row_height(renderer.cell_h);
    let level = |highlight, matches: bool| {
        let mut menu = menu_level(
            (40.0, 20.0),
            &["Split automatically", "Split up"],
            highlight,
            (320.0, row_h),
        );
        for row in &mut menu.rows {
            row.matched_chars = matches.then(|| std::iter::once(0..5).collect());
        }
        menu
    };
    let picker = |highlight| level(highlight, true);
    let theme = &cfg.theme;
    let accent = renderer.ui_accent(&cfg, theme);
    let linear = renderer.config.format.is_srgb();
    let mut colors = chrome::Colors::default();
    let want = [false, true]
        .map(|selected| overlays::menu_match_color(selected, theme, accent, &mut colors, linear));
    assert_ne!(want[0], want[1], "the selected row needs its own colour");
    let snap = snapshot_of(20, 4, b"");
    for highlight in [0, 1, 0] {
        let overlay = Overlay {
            context_menu: Some(picker(highlight)),
            ..focused(false)
        };
        capture(&mut renderer, &cfg, &[pane(&snap, 480, 220)], &overlay);
        for row in 0..2 {
            let expected = want[usize::from(row == highlight)];
            let shaped: Vec<_> = renderer.context_menu_buffers[row]
                .layout_runs()
                .flat_map(|run| run.glyphs.iter().map(|g| (g.start, g.color_opt)))
                .collect();
            assert!(!shaped.is_empty());
            for (start, color) in shaped {
                let matched = (start < 5).then(|| gc(expected));
                assert_eq!(
                    color, matched,
                    "row {row} byte {start} with row {highlight} selected"
                );
            }
        }
    }
    let widths = |renderer: &Renderer| {
        renderer.context_menu_buffers[..2]
            .iter()
            .map(|buffer| buffer.layout_runs().map(|run| run.line_w).sum::<f32>())
            .collect::<Vec<_>>()
    };
    let matched = widths(&renderer);
    let overlay = Overlay {
        context_menu: Some(level(0, false)),
        ..focused(false)
    };
    capture(&mut renderer, &cfg, &[pane(&snap, 480, 220)], &overlay);
    assert_eq!(
        matched,
        widths(&renderer),
        "matched characters keep the row's width"
    );
}
}

parity_scene! {
/// A picker header's key hint reaches the frame in secondary text, the
/// colour `text_field_slot_color` gives the hint slot, not muted grey.
fn a_picker_header_paints_its_key_hint_as_secondary_text() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(640, 260) else {
        eprintln!("PICKER_HEADER_GPU_SKIP: no GPU adapter on this host");
        return;
    };
    cfg.theme = kettle_config::Theme::by_name("Builtin Dark");
    let row_h = menu::row_height(renderer.cell_h);
    let width = 440.0;
    let field = TextFieldOverlay {
        picker_header: true,
        placeholder: String::new(),
        text: String::new(),
        cursor_byte: 0,
        selection: None,
        horizontal_scroll: 0,
        rect: (40.0, 40.0, width, 30.0),
        prefix: "  > ".into(),
        hint: "Esc".into(),
        accent_palette: 5,
    };
    let cw = text_field_cell_width(&field, renderer.cell_w, renderer.cell_h);
    let hint = text_field_rects(&field, cw)[2];
    assert!(hint.2 > 0.0, "the hint has a slot");
    let overlay = Overlay {
        context_menu: Some(ContextMenu {
            picker_header_height: 30.0,
            ..menu_level((40.0, 70.0), &["New tab", "Close tab"], 0, (width, row_h))
        }),
        text_field: Some(field),
        ..focused(false)
    };
    let snap = snapshot_of(20, 4, b"");
    let frame = capture(&mut renderer, &cfg, &[pane(&snap, 640, 260)], &overlay);
    let theme = &cfg.theme;
    let mut colors = chrome::Colors::default();
    let secondary = overlays::picker_header_secondary_color(theme, &mut colors);
    let floor = chrome::SECONDARY_TEXT_CONTRAST
        .min(color::contrast_ratio(theme.foreground, theme.background));
    assert_glyph_painted(
        &frame,
        hint,
        (theme.background, secondary),
        floor,
        "picker key hint",
    );
}
}

parity_scene! {
/// An empty picker query paints its placeholder in the editor slot, in the
/// secondary text colour; typing replaces it, and other fields paint none.
fn an_empty_picker_query_paints_its_placeholder() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(640, 260) else {
        eprintln!("PICKER_HEADER_GPU_SKIP: no GPU adapter on this host");
        return;
    };
    cfg.theme = kettle_config::Theme::by_name("Builtin Dark");
    let row_h = menu::row_height(renderer.cell_h);
    let width = 440.0;
    let picker = || ContextMenu {
        picker_header_height: 30.0,
        ..menu_level((40.0, 70.0), &["New tab", "Close tab"], 0, (width, row_h))
    };
    let field = |text: &str, placeholder: &str| TextFieldOverlay {
        picker_header: true,
        placeholder: placeholder.into(),
        text: text.into(),
        cursor_byte: text.len(),
        selection: None,
        horizontal_scroll: 0,
        rect: (40.0, 40.0, width, 30.0),
        prefix: "  > ".into(),
        hint: String::new(),
        accent_palette: 5,
    };
    let snap = snapshot_of(20, 4, b"");
    // The editor slot's pixels, right of where a caret or one typed glyph sits.
    let slot = |overlay: &Overlay, renderer: &mut Renderer| {
        let frame = capture(renderer, &cfg, &[pane(&snap, 640, 260)], overlay);
        let field = overlay.text_field.as_ref().unwrap();
        let cw = text_field_cell_width(field, renderer.cell_w, renderer.cell_h);
        let (x, y, w, h) = text_field_rects(field, cw)[1];
        let mut pixels = Vec::new();
        for py in y as u32..(y + h) as u32 {
            for px in (x + 4.0 * cw) as u32..(x + w) as u32 {
                pixels.push(frame.get_pixel(px, py).0);
            }
        }
        pixels
    };
    let with = |text: &str, placeholder: &str| Overlay {
        context_menu: Some(picker()),
        text_field: Some(field(text, placeholder)),
        ..focused(false)
    };
    let changed = |a: &[[u8; 4]], b: &[[u8; 4]]| {
        a.iter()
            .zip(b)
            .filter(|(p, q)| {
                p.iter()
                    .zip(q.iter())
                    .map(|(x, y)| (*x as i32 - *y as i32).abs())
                    .sum::<i32>()
                    > 60
            })
            .count()
    };
    let none = slot(&with("", ""), &mut renderer);
    let shown = slot(&with("", "Type a command…"), &mut renderer);
    let typed = slot(&with("x", "Type a command…"), &mut renderer);
    assert!(
        changed(&shown, &none) > 40,
        "placeholder not painted: {} changed pixels",
        changed(&shown, &none)
    );
    assert_eq!(
        changed(&typed, &none),
        0,
        "a typed query hides the placeholder"
    );
}
}

parity_scene! {
/// An unfocused window paints its selection in a neutral grey, the hue a
/// macOS selection takes in an inactive window, so the change of focus shows
/// in the selection's colour and not only its strength.
fn an_unfocused_window_paints_its_selection_grey() {
    use alacritty_terminal::selection::SelectionRange;
    use kettle_core::{Column, Line, Point};
    let _serial = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(320, 120) else {
        eprintln!("C09_GPU_SKIP: unfocused selection colour, no adapter");
        return;
    };
    cfg.show_titlebar = false;
    let mut snap = snapshot_of(30, 4, b"\x1b[?25l");
    snap.selection = Some(SelectionRange::new(
        Point::new(Line(1), Column(0)),
        Point::new(Line(1), Column(20)),
        false,
    ));
    let x = (cfg.padding_x + renderer.cell_w * 5.5) as u32;
    let y = (cfg.padding_y + renderer.cell_h * 1.5) as u32;
    let mut sample = |window_focused: bool| {
        let overlay = Overlay {
            window_focused,
            cursor_visible: false,
            ..Overlay::default()
        };
        let frame = capture(&mut renderer, &cfg, &[pane(&snap, 320, 120)], &overlay);
        let p = frame.get_pixel(x, y);
        Rgb::new(p[0], p[1], p[2])
    };
    let focused = sample(true);
    let unfocused = sample(false);
    assert!(
        focused.r != focused.b,
        "the focused selection keeps the theme's hue: {focused:?}"
    );
    assert!(
        unfocused.r == unfocused.g && unfocused.g == unfocused.b,
        "the unfocused selection is grey: {unfocused:?}"
    );
    assert_ne!(
        unfocused,
        color::resolve_query(257, &cfg.theme, &snap.colors).unwrap_or(cfg.theme.background),
        "the unfocused selection is painted"
    );
}
}

parity_scene! {
/// A see-through window paints the selection worked out against its
/// background as the desktop shows it; a window the OS draws opaque (macOS
/// Reduce Transparency) keeps the one worked out against the theme colour.
fn a_see_through_window_paints_the_selection_measured_as_shown() {
    use super::theme::PaneSelectionFills;
    use alacritty_terminal::selection::SelectionRange;
    use kettle_core::{Column, Line, Point};
    let _serial = gpu_test_guard();
    let mut cfg = gpu_test_config();
    cfg.theme.selection_background_user = true;
    cfg.show_titlebar = false;
    cfg.background_opacity = 0.86;
    let Some(mut renderer) =
        crate::visual_parity_tests::renderer_with(&cfg, 320, 120, 1.0, true).expect("renderer builds")
    else {
        eprintln!("C09_GPU_SKIP: see-through selection colour, no adapter");
        return;
    };
    let mut snap = snapshot_of(30, 4, b"\x1b[?25l");
    snap.selection = Some(SelectionRange::new(
        Point::new(Line(1), Column(0)),
        Point::new(Line(1), Column(20)),
        false,
    ));
    let x = (cfg.padding_x + renderer.cell_w * 5.5) as u32;
    let y = (cfg.padding_y + renderer.cell_h * 1.5) as u32;
    let mut sample = |window_opaque: bool| {
        let overlay = Overlay {
            window_focused: true,
            window_opaque,
            cursor_visible: false,
            ..Overlay::default()
        };
        let frame = capture(&mut renderer, &cfg, &[pane(&snap, 320, 120)], &overlay);
        let p = frame.get_pixel(x, y);
        Rgb::new(p[0], p[1], p[2])
    };
    let background =
        color::resolve_query(257, &cfg.theme, &snap.colors).unwrap_or(cfg.theme.background);
    let fill = |alpha: f64| {
        PaneSelectionFills::new(
            &cfg.theme,
            background,
            alpha,
            &mut MinimumContrastCache::default(),
        )
        .row(true)
    };
    let (see_through, opaque) = (fill(composed_bg_alpha(&cfg)), fill(1.0));
    assert_ne!(
        see_through, opaque,
        "the fixture must differ when see-through"
    );
    assert_eq!(sample(false), see_through);
    assert_eq!(sample(true), opaque);
}
}

parity_scene! {
/// Background tabs and the active tab paint their activity markers beside
/// their titles, at 1x and 2x and in a dark and a light theme: a filled disc
/// for output, a ring once it stopped and a bell when the bell rang, on a
/// background tab and on the active one (a bell in its focused pane). The
/// bell's lip, the empty row under it, its clapper and its dome are sampled
/// where the mask is solid or empty, not at antialiased edges.
fn tab_markers_have_distinct_shapes_on_background_and_active_tabs() {
    let _serialized = gpu_test_guard();
    for scale in [1.0_f32, 2.0] {
        let (width, height) = (480.0 * scale, 120.0 * scale);
        let mut cfg = gpu_test_config();
        cfg.close_button_on_tab = false;
        let Some(mut renderer) =
            crate::visual_parity_tests::renderer_with(&cfg, width as u32, height as u32, scale, false)
                .unwrap()
        else {
            eprintln!("TAB_MARKER_GPU_SKIP: no adapter");
            return;
        };
        let snap = snapshot_of(20, 2, b"\x1b[?25l");
        for name in ["TokyoNight Night", "Kettle Day"] {
            cfg.theme = kettle_config::Theme::by_name(name);
            let strip = resolve_chrome_bg(&cfg, &cfg.theme, None);
            let mut tabs = TabBar::hidden();
            tabs.height = 28.0 * scale;
            tabs.band = (0.0, 0.0, width, tabs.height);
            // The first tab is the active one.
            let kinds = [
                TabActivity::Bell,
                TabActivity::Output,
                TabActivity::Silent,
                TabActivity::Bell,
            ];
            for (idx, activity) in kinds.into_iter().enumerate() {
                let rect = (idx as f32 * 112.0 * scale, 0.0, 112.0 * scale, tabs.height);
                let content = horizontal_tab_content_layout(
                    rect,
                    false,
                    false,
                    activity_lane(activity, scale),
                    "fixture",
                    None,
                    renderer.overlay_text_cell_width(),
                );
                tabs.segments.push(TabSeg {
                    idx,
                    rect,
                    title_rect: content.title,
                    hint: None,
                    close: content.close,
                    title: "fixture".into(),
                    path: None,
                    active: idx == 0,
                    activity,
                });
            }
            let mut terminal = pane(&snap, width as u32, height as u32);
            terminal.rect = (0.0, tabs.height, width, height - tabs.height);
            terminal.terminal = terminal.rect;
            let frame = capture_with_tabs(&mut renderer, &cfg, &[terminal], &focused(false), &tabs);
            for (bi, seg) in tabs.segments.iter().enumerate() {
                // The active tab is the terminal's own surface.
                let bg = if seg.active {
                    cfg.theme.background
                } else {
                    strip
                };
                let painted = |x: f32, y: f32| {
                    let p = frame.get_pixel(x as u32, y as u32);
                    [p[0], p[1], p[2]]
                        .iter()
                        .zip([bg.r, bg.g, bg.b])
                        .any(|(&a, b)| a.abs_diff(b) > 24)
                };
                let (label_left, _) = tab_strip::tab_label_origin(
                    seg.title_rect,
                    &renderer.tab_texts[bi],
                    (renderer.overlay_text_cell_width(), 1.0),
                );
                let case = format!(
                    "{name} at {scale}x, {:?} on {} tab",
                    seg.activity,
                    if seg.active {
                        "the active"
                    } else {
                        "a background"
                    }
                );
                let (x, y, w, h) = tab_strip::activity_marker_rect(
                    seg.rect,
                    seg.title_rect,
                    label_left,
                    seg.activity,
                    scale,
                )
                .unwrap_or_else(|| panic!("{case}: no room for a marker"));
                let rows: Vec<usize> = (0..h as usize)
                    .map(|row| {
                        (0..w as usize)
                            .filter(|&col| painted(x + col as f32, y + row as f32))
                            .count()
                    })
                    .collect();
                let centre = painted(x + w * 0.5, y + h * 0.5);
                match seg.activity {
                    TabActivity::Output => {
                        assert!(centre, "{case}: a filled disc: {rows:?}");
                        assert!(rows[0] < rows[h as usize / 2], "{case}: rounded: {rows:?}");
                    }
                    TabActivity::Silent => {
                        assert!(!centre, "{case}: a ring's centre is the tab: {rows:?}");
                        assert!(rows[0] > 0, "{case}: a ring has a rim: {rows:?}");
                    }
                    TabActivity::Bell => {
                        let n = w as usize;
                        assert_eq!(n, (11.0 * scale).round() as usize, "{case}");
                        let mask = tab_strip::bell_mask(n as u32);
                        let solid =
                            |row: usize| mask[row * n..(row + 1) * n].iter().all(|&c| c == 255);
                        let lip = (0..n).rev().find(|&row| solid(row)).expect("a solid lip");
                        let at = |col: usize, row: usize| painted(x + col as f32, y + row as f32);
                        let mid = n / 2;
                        assert!(at(mid, lip), "{case}: the lip: {rows:?}");
                        assert!(!at(mid, lip + 1), "{case}: the gap under the lip: {rows:?}");
                        assert!(at(mid, n - 1), "{case}: the clapper: {rows:?}");
                        let quarter = n / 4;
                        let shoulder = (0..mid)
                            .find(|&col| mask[quarter * n + col] == 255)
                            .expect("a solid shoulder");
                        assert!(at(shoulder, quarter), "{case}: the dome: {rows:?}");
                        assert!(!at(0, quarter), "{case}: outside the dome: {rows:?}");
                    }
                    TabActivity::Normal => unreachable!(),
                }
                // Nothing is painted between the marker and the title.
                for col in (x + w) as u32..(label_left - 1.0).floor() as u32 {
                    for row in y as u32..(y + h) as u32 {
                        assert!(
                            !painted(col as f32, row as f32),
                            "{case}: ink at {col},{row} in the gap before {label_left}"
                        );
                    }
                }
            }
        }
    }
    eprintln!("TAB_MARKER_GPU_PASS");
}
}

/// A pane `back` lines up from the bottom of `lines` short lines, so the
/// right side of every row is blank, with a command that succeeded near the
/// top of its history and one that failed further down, where the thumb is
/// when 100 of 300 lines back.
fn history_snapshot(cols: usize, rows: usize, lines: usize, back: i32) -> PaneSnapshot {
    let (tx, _rx) = crossbeam_channel::unbounded();
    let proxy = EventProxy::new(tx, std::sync::Arc::new(|| {}));
    let mut term =
        alacritty_terminal::Term::new(TermConfig::default(), &Size { cols, rows }, proxy);
    let bytes: String = (0..lines).map(|line| format!("{line}\r\n")).collect();
    Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new()
        .advance(&mut term, bytes.as_bytes());
    term.scroll_display(alacritty_terminal::grid::Scroll::Delta(back));
    let mut snap = PaneSnapshot::default();
    snap.capture(&term);
    for (row, exit_code) in [(10, 0), (178, 1)] {
        snap.command_marks.push(kettle_core::term::CommandMark {
            row: snap.history_origin + row,
            exit_code,
        });
    }
    snap
}

parity_scene! {
/// A scrolled-back pane paints its jump button where the pointer hits it,
/// in the resolved colours of its state: the edge around it, the fill
/// inside, the rule before its key. At the top of a history that has lost
/// lines it also paints the kept-history label in the button's rest fill.
/// On TokyoNight Night and Kettle Day, at 1x and 2x, at rest, hovered and
/// pressed. The colours are sampled in the button's padding and on its
/// edge, where no glyph is, so the fonts on the host do not matter.
fn a_scrolled_back_pane_paints_its_jump_button_and_kept_history_label() {
    let _serialized = gpu_test_guard();
    let (width, height) = (640_u32, 400_u32);
    let Some((mut renderer, base)) = renderer(width, height) else {
        no_gpu_adapter();
        return;
    };
    // The top of history, with older lines gone.
    let mut snap = history_snapshot(20, 10, 300, i32::MAX);
    snap.command_marks.clear();
    snap.history_origin = 500;
    assert!(snap.display_offset > 0 && snap.display_offset == snap.history_size);
    let linear = renderer.config.format.is_srgb();
    let near = |got: &image::Rgba<u8>, want: kettle_config::Rgb| {
        [got[0], got[1], got[2]]
            .into_iter()
            .zip([want.r, want.g, want.b])
            .all(|(a, b)| (i16::from(a) - i16::from(b)).abs() <= 2)
    };
    // The button's top lands on any fraction of a pixel, as line heights
    // do: each quarter is painted and sampled.
    for (name, nudge) in ["TokyoNight Night", "Kettle Day"]
        .into_iter()
        .flat_map(|name| [0.0_f32, 0.25, 0.5, 0.75].map(|nudge| (name, nudge)))
    {
        for scale in [1.0_f32, 2.0] {
            renderer.set_scale(scale);
            let cfg = Config {
                theme: kettle_config::Theme::by_name(name),
                background_opacity: 1.0,
                ..base.clone()
            };
            let mut panes = [pane(&snap, width, height)];
            panes[0].terminal.3 -= nudge;
            let text_cell = (
                renderer.overlay_text_cell_width(),
                renderer.overlay_text_line_height(),
            );
            let hint = scrollback_pill_hint(&cfg.keybinds);
            let pill = scrollback_pill(
                panes[0].terminal,
                snap.display_offset,
                scale,
                text_cell,
                cfg.scrollbar_width,
                hint.as_deref(),
                &panes[0].tr,
            )
            .expect("a button");
            let rule = pill.hint.as_ref().expect("room for the key").divider;
            let label = kept_history_label(
                panes[0].terminal,
                snap.history_view(),
                scale,
                text_cell,
                cfg.scrollbar_width,
                &panes[0].tr,
            )
            .expect("a label");
            let colors = crate::scrollback::scrollback_button_colors(
                &cfg.theme,
                linear,
                crate::color::Backing::opaque(cfg.theme.background),
            );
            let (x, y, w, h) = pill.rect;
            for (hovered, pressed, state) in [
                (None, None, ScrollbackPillState::Rest),
                (Some(1), None, ScrollbackPillState::Hovered),
                (Some(1), Some(1), ScrollbackPillState::Pressed),
                (None, Some(1), ScrollbackPillState::Rest),
            ] {
                let overlay = Overlay {
                    scrollback_pill_hovered: hovered,
                    scrollback_pill_pressed: pressed,
                    ..focused(false)
                };
                let frame = capture(&mut renderer, &cfg, &panes, &overlay);
                let surface = colors.surface(state);
                let context = format!("{name} scale {scale} top {y} {state:?}");
                let at = |px: f32, py: f32| frame.get_pixel(px as u32, py as u32);
                let middle = y + h / 2.0;
                // In the left padding, inside the edge.
                let fill = at(x + 3.0 * scale, middle);
                assert!(near(fill, surface.fill), "{context}: fill {fill:?}");
                // On the top edge, clear of the rounded corners: the first
                // row whose centre is inside it, wherever the button's
                // fractional top falls.
                let edge = at(x + w / 2.0, (y - 0.5).ceil());
                assert!(near(edge, surface.edge), "{context}: edge {edge:?}");
                let ruled = at(rule.0 + rule.2 / 2.0, rule.1 + rule.3 / 2.0);
                assert!(near(ruled, surface.edge), "{context}: rule {ruled:?}");
                // Just outside the button the terminal shows.
                let outside = at(x - 3.0 * scale, middle);
                assert!(
                    near(outside, cfg.theme.background),
                    "{context}: outside {outside:?}"
                );
                // The label keeps the rest fill whatever the button's state.
                let (lx, ly, _, lh) = label.rect;
                let kept = at(lx + 3.0 * scale, ly + lh / 2.0);
                assert!(near(kept, colors.rest.fill), "{context}: label {kept:?}");
            }
            // At the live bottom neither is painted.
            let live = history_snapshot(20, 10, 300, 0);
            let frame = capture(
                &mut renderer,
                &cfg,
                &[pane(&live, width, height)],
                &focused(false),
            );
            for (px, py) in [
                (x + 3.0 * scale, y + h / 2.0),
                (
                    label.rect.0 + 3.0 * scale,
                    label.rect.1 + label.rect.3 / 2.0,
                ),
            ] {
                let got = frame.get_pixel(px as u32, py as u32);
                assert!(
                    near(got, cfg.theme.background),
                    "{name} scale {scale}: live output shows {got:?}"
                );
            }
        }
    }
    eprintln!("SCROLLBACK_BUTTON_GPU_PASS");
}
}

parity_scene! {
/// Review D20: a pane in vi mode paints its "Vi mode" chip, in the jump
/// button's rest fill, where the chip's layout puts it: the blank top right
/// of a pane whose text is a prompt at the top left. The same pane out of vi
/// mode paints no chip.
fn a_pane_in_vi_mode_paints_its_chip() {
    let _serialized = gpu_test_guard();
    let (width, height) = (640_u32, 400_u32);
    let Some((mut renderer, base)) = renderer(width, height) else {
        no_gpu_adapter();
        return;
    };
    let near = |got: &image::Rgba<u8>, want: kettle_config::Rgb| {
        [got[0], got[1], got[2]]
            .into_iter()
            .zip([want.r, want.g, want.b])
            .all(|(a, b)| (i16::from(a) - i16::from(b)).abs() <= 2)
    };
    let linear = renderer.config.format.is_srgb();
    for scale in [1.0_f32, 2.0] {
        renderer.set_scale(scale);
        let cfg = Config {
            theme: kettle_config::Theme::by_name("TokyoNight Night"),
            background_opacity: 1.0,
            ..base.clone()
        };
        let mut snap = snapshot_of(40, 12, b"$ ls");
        let text_cell = (
            renderer.overlay_text_cell_width(),
            renderer.overlay_text_line_height(),
        );
        let panes = [pane(&snap, width, height)];
        let chip = crate::scrollback::vi_mode_chip(
            panes[0].terminal,
            scale,
            text_cell,
            cfg.scrollbar_width,
            None,
            None,
            |_| false,
            &panes[0].tr,
        )
        .expect("a chip");
        let (x, y, w, h) = chip.rect;
        assert!(x > width as f32 / 2.0 && y < height as f32 / 2.0, "top right: {:?}", chip.rect);
        let fill = crate::scrollback::scrollback_button_colors(
            &cfg.theme,
            linear,
            crate::color::Backing::opaque(cfg.theme.background),
        )
        .rest
        .fill;
        let sample = (x + 3.0 * scale, y + h / 2.0);
        let frame = capture(&mut renderer, &cfg, &panes, &focused(false));
        let got = frame.get_pixel(sample.0 as u32, sample.1 as u32);
        assert!(near(got, cfg.theme.background), "scale {scale}: no chip out of vi mode, {got:?}");
        snap.vi_mode = true;
        let panes = [pane(&snap, width, height)];
        let frame = capture(&mut renderer, &cfg, &panes, &focused(false));
        let got = frame.get_pixel(sample.0 as u32, sample.1 as u32);
        assert!(near(got, fill), "scale {scale}: chip fill {got:?}, want {fill:?}");
        let right = frame.get_pixel((x + w - 3.0 * scale) as u32, sample.1 as u32);
        assert!(near(right, fill), "scale {scale}: chip right {right:?}");
    }
}
}

parity_scene! {
/// The chord the painter shapes for a scrolled-back pane ends inside the
/// button it paints, a pad short of its right edge, with one modifier and
/// with all four, at 1x and 2x. The chord is spelled as this host spells
/// it: on macOS `⌃⌥⇧⌘End`, in the renderer's own fonts.
fn the_painted_chord_ends_inside_the_jump_button() {
    let _serialized = gpu_test_guard();
    let (width, height) = (640_u32, 400_u32);
    let Some((mut renderer, base)) = renderer(width, height) else {
        no_gpu_adapter();
        return;
    };
    let snap = history_snapshot(20, 10, 300, 100);
    for scale in [1.0_f32, 2.0] {
        renderer.set_scale(scale);
        for binding in [
            "keybind = ctrl+end=unbind\nkeybind = ctrl+alt+shift+super+end=scroll_to_bottom\n",
            "keybind = ctrl+end=unbind\nkeybind = super+end=scroll_to_bottom\n",
        ] {
            let cfg = Config {
                keybinds: Config::parse_text(binding).keybinds,
                ..base.clone()
            };
            let panes = [pane(&snap, width, height)];
            capture(&mut renderer, &cfg, &panes, &focused(false));
            let chord = scrollback_pill_hint(&cfg.keybinds).expect("bound");
            let pill = scrollback_pill(
                panes[0].terminal,
                snap.display_offset,
                scale,
                (
                    renderer.overlay_text_cell_width(),
                    renderer.overlay_text_line_height(),
                ),
                cfg.scrollbar_width,
                Some(&chord),
                &panes[0].tr,
            )
            .expect("a button");
            let hint = pill.hint.as_ref().expect("room for the chord");
            // The painter shapes the count, then the chord.
            let shaped: f32 = renderer.scrollback_buffers[1]
                .layout_runs()
                .map(|run| run.line_w)
                .sum();
            assert!(shaped > 0.0, "{chord:?}: nothing shaped");
            let end = hint.text_origin.0 + shaped;
            let limit = pill.rect.0 + pill.rect.2 - 6.0 * scale;
            assert!(
                end <= limit + 0.5,
                "{chord:?} scale {scale}: the chord ends at {end} past the pad at {limit}"
            );
        }
    }
    eprintln!("SCROLLBACK_CHORD_GPU_PASS");
}
}

parity_scene! {
/// A pane with history paints its thumb in a full-height channel as wide as
/// it, in the resolved colours, and command ticks across the whole bar in
/// the colour for what they lie on, channel or thumb: at its resting width
/// at the bottom, and wide once scrolled back. On
/// TokyoNight Night and Kettle Day, at 1x and 2x, painted solid inside a
/// wide padding and as translucent layers over a narrow one. The colours are
/// sampled where no glyph is, so the fonts on the host do not matter.
fn a_pane_with_history_paints_its_thumb_channel_and_ticks() {
    let _serialized = gpu_test_guard();
    let (width, height) = (320_u32, 400_u32);
    let Some((mut renderer, base)) = renderer(width, height) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    let snaps = [
        history_snapshot(20, 20, 300, 100),
        history_snapshot(20, 20, 300, 0),
    ];
    assert!(snaps[0].display_offset > 0 && snaps[0].history_size > snaps[0].display_offset);
    assert!(snaps[1].display_offset == 0 && snaps[1].history_size > 0);
    let linear = renderer.config.format.is_srgb();
    let near = |got: &image::Rgba<u8>, want: kettle_config::Rgb| {
        [got[0], got[1], got[2]]
            .into_iter()
            .zip([want.r, want.g, want.b])
            .all(|(a, b)| (i16::from(a) - i16::from(b)).abs() <= 2)
    };
    for (name, snap) in ["TokyoNight Night", "Kettle Day"]
        .into_iter()
        .flat_map(|name| snaps.iter().map(move |snap| (name, snap)))
    {
        for scale in [1.0_f32, 2.0] {
            renderer.set_scale(scale);
            for padding in [12.0 * scale, 2.0] {
                let cfg = Config {
                    theme: kettle_config::Theme::by_name(name),
                    background_opacity: 1.0,
                    padding_x: padding,
                    ..base.clone()
                };
                let panes = [pane(snap, width, height)];
                let frame = capture(&mut renderer, &cfg, &panes, &focused(false));
                let bar = crate::scrollback::pane_scrollbar_geometry(
                    panes[0].terminal,
                    scale,
                    &cfg,
                    snap.screen_lines,
                    snap.history_size,
                    snap.display_offset,
                    false,
                );
                let back = snap.display_offset;
                let context = format!("{name} scale {scale} padding {padding} back {back}");
                assert_eq!(bar.opaque, padding >= 12.0 * scale, "{context}");
                let colors = crate::scrollback::scrollbar_colors(&cfg.theme, linear);
                let bg = cfg.theme.background;
                let shown = |(ink, alpha): (kettle_config::Rgb, f32)| {
                    crate::color::over(bg, ink, alpha.into(), linear)
                };
                let thumb = shown(colors.thumb(bar.state, bar.opaque));
                let channel = shown(colors.track(bar.state, bar.opaque));
                let (tx, ty, tw, _) = bar.track_rect;
                assert_eq!(tw, if back > 0 { 10.0 } else { 6.0 } * scale, "{context}");
                assert!(bar.channel, "{context}");
                let (_, thumb_y, _, thumb_h) = bar.thumb_rect.expect("a thumb");
                assert!(
                    thumb_y - ty > 8.0 * scale,
                    "{context}: room above the thumb"
                );
                let pixel = |x: f32, y: f32| *frame.get_pixel(x as u32, y as u32);
                let mid_x = tx + tw / 2.0;
                let thumb_px = pixel(mid_x, thumb_y + thumb_h / 2.0);
                assert!(
                    near(&thumb_px, thumb),
                    "{context}: thumb {thumb_px:?} != {thumb:?}"
                );
                // Halfway down to the thumb: clear of both ticks.
                let above = ty + (thumb_y - ty) * 0.5;
                for x in [tx + 0.5, mid_x, tx + tw - 0.5] {
                    let channel_px = pixel(x, above);
                    assert!(
                        near(&channel_px, channel),
                        "{context}: channel at x {x} {channel_px:?} != {channel:?}"
                    );
                }
                let outside = pixel(tx - 1.0, above);
                assert!(near(&outside, bg), "{context}: beside the bar {outside:?}");
                let mut on_thumb = false;
                for mark in &snap.command_marks {
                    let tick = kettle_core::scrollbar::command_tick_rect(
                        panes[0].terminal,
                        (tx, tw),
                        scale,
                        snap.history_origin,
                        snap.history_size + snap.screen_lines,
                        *mark,
                    )
                    .expect("a tick");
                    let [x, y, w, h] = tick;
                    assert_eq!((x, w), (tx, tw), "{context}");
                    let mut pieces = crate::scrollback::tick_pieces(tick, bar.thumb_rect);
                    let (_, on) = pieces.next().expect("a tick piece");
                    assert!(pieces.next().is_none(), "{context}: off the thumb's edges");
                    on_thumb |= on == crate::scrollback::TickSurface::Thumb;
                    let under = match on {
                        crate::scrollback::TickSurface::Channel => channel,
                        crate::scrollback::TickSurface::Thumb => thumb,
                    };
                    let success = mark.exit_code == 0;
                    let (ink, alpha) = colors.tick_paint(bar.state, on, success, bar.opaque);
                    let want = crate::color::over(under, ink, alpha.into(), linear);
                    for x in [x + 0.5, x + w - 0.5] {
                        let got = pixel(x, y + h / 2.0);
                        assert!(
                            near(&got, want),
                            "{context}: {on:?} tick {got:?} != {want:?}"
                        );
                    }
                }
                assert_eq!(on_thumb, back > 0, "{context}: a tick crosses the thumb");
            }
        }
    }
}
}

parity_scene! {
/// The lone GNOME-header title is shaped in the bundled Fira Sans Bold at
/// GNOME's 11 pt title size, whatever the terminal's font, at 1x and 2x: a
/// long title is cut to the widest label its lane holds, ending in an
/// ellipsis, and a short one stays whole.
fn gnome_header_lone_title_is_bundled_bold_sans_fitted_to_its_lane() {
    let _serialized = gpu_test_guard();
    let long = "a window title that a program set, far too long for the header lane";
    for scale in [1.0_f32, 2.0] {
        let cfg = gpu_test_config();
        let (w, h) = ((480.0 * scale) as u32, (160.0 * scale) as u32);
        let Some(mut renderer) =
            crate::visual_parity_tests::renderer_with(&cfg, w, h, scale, false).unwrap()
        else {
            eprintln!("lone header title at {scale}x skipped: no GPU adapter");
            return;
        };
        let snap = snapshot_of(20, 2, b"");
        let lane = (128.0 * scale, 0.0, 184.0 * scale, 46.0 * scale);
        for (title, whole) in [(long, false), ("fixture", true)] {
            let mut tabs = gnome_header_tabs(480.0 * scale, scale, 1);
            tabs.segments[0].title = title.into();
            tabs.segments[0].title_rect = lane;
            let mut terminal = pane(&snap, w, h);
            terminal.rect = (0.0, 46.0 * scale, w as f32, h as f32 - 46.0 * scale);
            terminal.terminal = terminal.rect;
            capture_with_tabs(&mut renderer, &cfg, &[terminal], &Overlay::default(), &tabs);
            let case = format!("{title:?} at {scale}x");
            let buffer = &renderer.header_title_buffer;
            assert!((buffer.metrics().font_size - 14.666_667 * scale).abs() < 0.01);
            let text = buffer.lines[0].text().to_owned();
            let runs: Vec<_> = buffer.layout_runs().collect();
            assert_eq!(runs.len(), 1, "{case}: one line");
            assert!(runs[0].line_w <= lane.2, "{case}: {} wide", runs[0].line_w);
            assert_eq!(renderer.header_title_width, runs[0].line_w, "{case}");
            if whole {
                assert_eq!(text, title, "{case}");
            } else {
                assert!(
                    text.contains('…') && text.len() < title.len(),
                    "{case}: {text:?}"
                );
            }
            for glyph in runs[0].glyphs {
                let face = renderer.font_system.db().face(glyph.font_id).unwrap();
                assert_eq!(face.post_script_name, "FiraSans-Bold", "{case}");
            }
        }
    }
}
}

parity_scene! {
/// The current search match stands apart from the other matches by its
/// fill, so nothing is drawn over its text: the cell's bottom rows, where
/// descenders reach, keep the fill around them. An underline in the match's
/// text colour along the cell bottom hid the descenders in a solid bar and
/// made the text look set low. When the two fills cannot be told apart, the
/// underline is still drawn.
fn the_current_search_match_keeps_its_descender_rows_clear() {
    let _serial = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(320, 120) else {
        eprintln!("current search match descenders skipped: no GPU adapter");
        return;
    };
    cfg.show_titlebar = false;
    cfg.background_opacity = 1.0;
    let snap = snapshot_of(20, 2, b"\x1b[?25lgjpqy gjpqy");
    let overlay = Overlay {
        highlights: vec![HighlightRect {
            col: 0,
            row: 0,
            width: 11,
            active: true,
        }],
        ..focused(false)
    };
    let mut cache = MinimumContrastCache::default();
    let colors = |cfg: &Config, current, cache: &mut MinimumContrastCache| {
        theme::highlight_colors_cached(
            CellHighlight::Search(current),
            cfg,
            &cfg.theme,
            cfg.theme.foreground,
            cfg.theme.background,
            cache,
        )
    };
    let near = |pixel: &image::Rgba<u8>, want: Rgb| {
        [(pixel[0], want.r), (pixel[1], want.g), (pixel[2], want.b)]
            .iter()
            .all(|&(a, b)| a.abs_diff(b) <= 3)
    };
    let centres = |from: f32, to: f32| (from - 0.5).ceil() as u32..(to - 0.5).ceil() as u32;
    let origin = pane_grid_origin((0.0, 0.0, 320.0, 120.0), (cfg.padding_x, cfg.padding_y));
    let bottom = origin.1 + renderer.cell_h;
    // The pixel rows a `2 * scale` px line along the cell bottom covers.
    let rows = centres(bottom - 2.0 * renderer.scale, bottom);
    let columns = centres(origin.0, origin.0 + 11.0 * renderer.cell_w);
    let other_fill = colors(&cfg, false, &mut cache).1;
    for (label, search_background, underlined) in [
        ("theme fills", None, false),
        ("identical fills", Some(other_fill), true),
    ] {
        cfg.search_background = search_background;
        let (ink, fill) = colors(&cfg, true, &mut cache);
        assert!(color::contrast_ratio(ink, fill) >= 4.5, "{label}");
        let frame = capture(&mut renderer, &cfg, &[pane(&snap, 320, 120)], &overlay);
        let (mut inked, mut filled, mut total) = (0, 0, 0);
        for y in rows.clone() {
            for x in columns.clone() {
                let pixel = frame.get_pixel(x, y);
                total += 1;
                inked += usize::from(near(pixel, ink));
                filled += usize::from(near(pixel, fill));
            }
        }
        if underlined {
            assert_eq!(
                inked, total,
                "{label}: the underline marks the current match"
            );
        } else {
            assert!(
                filled * 2 > total,
                "{label}: the bottom rows hold {filled} fill and {inked} ink pixels of \
                 {total}; a line there covers the descenders"
            );
        }
    }
}
}

parity_scene! {
fn titlebar_pill_accent_stays_clear_of_enlarged_title() {
    let _serialized = gpu_test_guard();
    for scale in [1.0_f32, 2.0] {
        for theme_name in ["TokyoNight Night", "Kettle Day"] {
            let mut cfg = gpu_test_config();
            cfg.font_size = 24.0;
            cfg.background_opacity = 1.0;
            cfg.theme = cfg.theme_by_name(theme_name);
            let (w, h) = ((360.0 * scale) as u32, (160.0 * scale) as u32);
            let Some(mut renderer) =
                crate::visual_parity_tests::renderer_with(&cfg, w, h, scale, false).unwrap()
            else {
                eprintln!("enlarged titlebar accent check skipped: no GPU adapter");
                return;
            };
            let band_h = 28.0 * scale;
            let tab_rect = (78.0 * scale, 0.0, 200.0 * scale, band_h);
            let mut tabs = TabBar::hidden();
            tabs.height = band_h;
            tabs.in_titlebar = true;
            tabs.band = (78.0 * scale, 0.0, w as f32 - 78.0 * scale, band_h);
            tabs.segments.push(TabSeg {
                idx: 0,
                rect: tab_rect,
                title_rect: (86.0 * scale, 0.0, 164.0 * scale, band_h),
                hint: None,
                close: (0.0, 0.0, 0.0, 0.0),
                title: "Hgypq".into(),
                path: None,
                active: true,
                activity: TabActivity::Normal,
            });
            let snap = snapshot_of(20, 2, b"");
            let mut terminal = pane(&snap, w, h);
            terminal.rect = (0.0, band_h, w as f32, h as f32 - band_h);
            terminal.terminal = terminal.rect;
            let frame = capture_with_tabs(&mut renderer, &cfg, &[terminal], &focused(true), &tabs);
            let pill = crate::tab_strip::tab_pill_rect(tab_rect, scale);
            let accent = crate::tab_strip::tab_pill_accent_rect(pill, scale, false)
                .expect("titlebar pill accent");
            let case = format!("{theme_name} @{scale}x");
            let above_accent = (pill.0, pill.1, pill.2, (accent.1 - pill.1).max(0.0));
            let ink_box = glyph_ink(&frame, above_accent, cfg.theme.background)
                .unwrap_or_else(|| panic!("{case}: missing title ink above accent"));
            assert!(
                ink_box.1 + ink_box.3 <= accent.1,
                "{case}: title ink {ink_box:?} overlaps accent {accent:?}"
            );
            let ax0 = accent.0.ceil() as u32;
            let ax1 = (accent.0 + accent.2).floor() as u32;
            let ay0 = accent.1.ceil() as u32;
            let ay1 = (accent.1 + accent.3).floor() as u32;
            let accent_px = *frame.get_pixel(ax0, ay0);
            for y in ay0..ay1 {
                for x in ax0..ax1 {
                    assert_eq!(
                        *frame.get_pixel(x, y),
                        accent_px,
                        "{case}: accent pixel disturbed at ({x}, {y}) under enlarged title"
                    );
                }
            }
        }
    }
}
}

parity_scene! {
fn gnome_two_row_header_renders_title_hairlines_and_inset_pills() {
    let _serialized = gpu_test_guard();
    for scale in [1.0_f32, 2.0] {
        for theme_name in ["TokyoNight Night", "Kettle Day"] {
            let mut cfg = gpu_test_config();
            cfg.background_opacity = 1.0;
            cfg.theme = cfg.theme_by_name(theme_name);
            let (w, h) = ((640.0 * scale) as u32, (200.0 * scale) as u32);
            let Some(mut renderer) =
                crate::visual_parity_tests::renderer_with(&cfg, w, h, scale, false).unwrap()
            else {
                eprintln!("two-row gnome header check skipped: no GPU adapter");
                return;
            };
            let header_h = 46.0 * scale;
            let row_h = 36.0 * scale;
            let total_h = header_h + row_h;
            let half_w = w as f32 * 0.5;
            let mut tabs = TabBar::hidden();
            tabs.height = total_h;
            tabs.header_height = header_h;
            tabs.in_titlebar = true;
            tabs.linux_header = true;
            tabs.band = (0.0, 0.0, w as f32, total_h);
            tabs.header_title_rect = Some((100.0 * scale, 0.0, w as f32 - 200.0 * scale, header_h));
            for i in 0..2 {
                let r = (i as f32 * half_w, header_h, half_w, row_h);
                tabs.segments.push(TabSeg {
                    idx: i,
                    rect: r,
                    title_rect: (r.0 + 8.0 * scale, header_h, r.2 - 16.0 * scale, row_h),
                    hint: None,
                    close: (0.0, 0.0, 0.0, 0.0),
                    title: if i == 0 { "active-shell" } else { "second-shell" }.into(),
                    path: None,
                    active: i == 0,
                    activity: TabActivity::Normal,
                });
            }
            let snap = snapshot_of(20, 2, b"");
            let mut terminal = pane(&snap, w, h);
            terminal.rect = (0.0, total_h, w as f32, h as f32 - total_h);
            terminal.terminal = terminal.rect;
            let frame = capture_with_tabs(&mut renderer, &cfg, &[terminal], &focused(true), &tabs);
            let case = format!("{theme_name} @{scale}x");
            assert_eq!(
                renderer.header_title_buffer.lines[0].text(),
                "active-shell",
                "{case}: Row 1 title missing"
            );
            let title_box = tabs.header_title_rect.unwrap();
            let strip = resolve_chrome_bg(&cfg, &cfg.theme, None);
            assert!(
                glyph_ink(&frame, title_box, strip).is_some(),
                "{case}: Row 1 header title ink missing"
            );
            let pill = crate::tab_strip::tab_pill_rect(tabs.segments[0].rect, scale);
            let accent = crate::tab_strip::tab_pill_accent_rect(pill, scale, false).unwrap();
            let px = frame.get_pixel((accent.0 + accent.2 * 0.5) as u32, accent.1 as u32);
            assert_ne!(
                Rgb::new(px[0], px[1], px[2]),
                strip,
                "{case}: Row 2 active pill accent missing"
            );
            let thickness = scale.round();
            let line = crate::tab_strip::header_hairline(strip, cfg.theme.background, cfg.theme.foreground);
            for (label, line_y) in [
                ("row1-row2", (header_h - thickness) as u32),
                ("row2-pane", (total_h - thickness) as u32),
            ] {
                let p = frame.get_pixel(5.min(w - 1), line_y);
                assert_eq!(
                    Rgb::new(p[0], p[1], p[2]),
                    line,
                    "{case}: missing {label} hairline at y={line_y}"
                );
            }
        }
    }
}
}

parity_scene! {
fn modal_focus_renders_unfocused_cursor_without_losing_selection_focus() {
    let _serial = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(400, 160) else {
        eprintln!("MODAL_FOCUS_GPU_SKIP: no GPU adapter");
        return;
    };
    cfg.show_titlebar = false;
    cfg.theme.cursor = Rgb::new(255, 0, 80);
    let snap = snapshot_of(20, 4, b"\r");
    let view = pane(&snap, 400, 160);

    cfg.cursor_unfocused_style = kettle_config::CursorUnfocusedStyle::Hollow;
    let search_open = Overlay {
        window_focused: true,
        cursor_visible: false,
        search: Some(SearchOverlay::default()),
        ..Overlay::default()
    };
    assert!(search_open.modal_owns_focus());
    let hollow = capture(&mut renderer, &cfg, std::slice::from_ref(&view), &search_open);
    assert!(
        cursor_pixels(&hollow, &cfg, &snap) > 10,
        "hollow cursor outline must paint when a modal owns focus"
    );
    assert!(
        renderer.cursor_quad_range.is_none(),
        "modal-unfocused cursor must not blink"
    );
    assert!(
        renderer.pending_cursor_glyph.is_none(),
        "hollow cursor under modal must not invert the underlying glyph"
    );

    cfg.cursor_unfocused_style = kettle_config::CursorUnfocusedStyle::Hidden;
    let hidden = capture(&mut renderer, &cfg, std::slice::from_ref(&view), &search_open);
    assert_eq!(
        cursor_pixels(&hidden, &cfg, &snap),
        0,
        "hidden unfocused style must hide cursor when a modal owns focus"
    );

    let standalone_menu = Overlay {
        window_focused: true,
        cursor_visible: false,
        context_menu: Some(ContextMenu {
            status: None,
            picker_header_height: 0.0,
            picker_footer: None,
            anchor: (80.0, 20.0),
            rows: vec![ContextMenuRow {
                label: "Copy".into(),
                enabled: true,
                ..Default::default()
            }],
            highlight: 0,
            scroll_offset: 0,
            panel_w_clamped: 160.0,
            panel_h_clamped: 0.0,
            a11y_label: None,
        }),
        ..Overlay::default()
    };
    assert!(standalone_menu.modal_owns_focus());
    cfg.cursor_unfocused_style = kettle_config::CursorUnfocusedStyle::Hollow;
    let menu_hollow = capture(
        &mut renderer,
        &cfg,
        std::slice::from_ref(&view),
        &standalone_menu,
    );
    assert!(
        cursor_pixels(&menu_hollow, &cfg, &snap) > 10,
        "standalone context menu must also draw the unfocused hollow cursor"
    );
    assert!(renderer.cursor_quad_range.is_none());
}
}

parity_scene! {
fn search_match_ticks_paint_on_target_pane_scrollbar() {
    let _serial = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(400, 200) else {
        eprintln!("SEARCH_TICKS_GPU_SKIP: no GPU adapter");
        return;
    };
    cfg.show_titlebar = false;
    cfg.scrollbar = kettle_config::ScrollbarMode::Always;
    cfg.theme.accent = Rgb::new(0, 160, 255);
    cfg.theme.palette[3] = Rgb::new(255, 200, 0);
    let mut snap_target = snapshot_of(20, 4, b"a\r\nb\r\nc\r\nd\r\ne\r\nf\r\n");
    snap_target.history_origin = 0;
    let snap_other = snapshot_of(20, 4, b"1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n");

    let mut left = pane(&snap_target, 200, 200);
    left.id = 11;
    left.rect = (0.0, 0.0, 200.0, 200.0);
    left.terminal = (0.0, 0.0, 200.0, 200.0);
    left.focused = true;

    let mut right = pane(&snap_other, 200, 200);
    right.id = 22;
    right.rect = (200.0, 0.0, 200.0, 200.0);
    right.terminal = (200.0, 0.0, 200.0, 200.0);
    right.focused = false;

    let mut base_overlay = Overlay {
        window_focused: true,
        cursor_visible: true,
        search: Some(SearchOverlay {
            target_pane: Some(11),
            ..SearchOverlay::default()
        }),
        ..Overlay::default()
    };
    let baseline = capture(&mut renderer, &cfg, &[left, right], &base_overlay);

    let total = snap_target.history_size + snap_target.screen_lines;
    assert!(total >= 5);
    let tick_row = snap_target.history_origin + 1;
    let focused_row = snap_target.history_origin + 3;
    base_overlay.search = Some(SearchOverlay {
        target_pane: Some(11),
        match_ticks: vec![
            crate::SearchMatchTick {
                row: tick_row,
                focused: false,
            },
            crate::SearchMatchTick {
                row: focused_row,
                focused: true,
            },
        ],
        ..SearchOverlay::default()
    });
    let mut left2 = pane(&snap_target, 200, 200);
    left2.id = 11;
    left2.rect = (0.0, 0.0, 200.0, 200.0);
    left2.terminal = (0.0, 0.0, 200.0, 200.0);
    left2.focused = true;
    let mut right2 = pane(&snap_other, 200, 200);
    right2.id = 22;
    right2.rect = (200.0, 0.0, 200.0, 200.0);
    right2.terminal = (200.0, 0.0, 200.0, 200.0);
    right2.focused = false;
    let left_rect = left2.terminal;
    let right_rect = right2.terminal;
    let with_ticks = capture(&mut renderer, &cfg, &[left2, right2], &base_overlay);

    let count_diff = |rect: (f32, f32, f32, f32)| -> usize {
        let mut changed = 0usize;
        for py in (rect.1 as u32)..((rect.1 + rect.3) as u32) {
            for px in ((rect.0 + rect.2 - 20.0) as u32)..((rect.0 + rect.2) as u32) {
                if baseline.get_pixel(px, py) != with_ticks.get_pixel(px, py) {
                    changed += 1;
                }
            }
        }
        changed
    };
    assert!(
        count_diff(left_rect) > 0,
        "target pane scrollbar must show search match ticks"
    );
    assert_eq!(
        count_diff(right_rect),
        0,
        "other pane scrollbar must not paint search match ticks"
    );
}
}

parity_scene! {
fn prompt_jump_wash_and_exit_status_gutter_bar_render_on_visible_rows() {
    let _serial = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(320, 160) else {
        eprintln!("PROMPT_HIGHLIGHT_GPU_SKIP: no GPU adapter");
        return;
    };
    cfg.show_titlebar = false;
    cfg.padding_x = 12.0;
    cfg.padding_y = 8.0;
    cfg.scrollbar = kettle_config::ScrollbarMode::Never;
    cfg.theme.accent = Rgb::new(0, 140, 255);
    cfg.theme.palette[1] = Rgb::new(240, 60, 60);
    cfg.theme.palette[2] = Rgb::new(60, 220, 90);

    let mut snap = snapshot_of(20, 4, b"cmd-ok\r\ncmd-err\r\n");
    snap.history_origin = 100;
    let base_row = snap.history_origin + snap.history_size as u64;
    let base_view = pane(&snap, 320, 160);
    let baseline = capture(&mut renderer, &cfg, &[base_view], &focused(true));

    snap.command_marks.push(kettle_core::term::CommandMark {
        row: base_row,
        exit_code: 0,
    });
    snap.command_marks.push(kettle_core::term::CommandMark {
        row: base_row + 1,
        exit_code: 1,
    });
    let view = pane(&snap, 320, 160);
    let mut overlay = focused(true);
    overlay.prompt_jump_highlights.push(crate::PromptJumpHighlightOverlay {
        pane: view.id,
        row: base_row,
        alpha: 0.22,
    });
    let highlighted = capture(&mut renderer, &cfg, &[view], &overlay);
    let row0_y = (cfg.padding_y + renderer.cell_h * 0.5) as u32;
    let row1_y = (cfg.padding_y + renderer.cell_h * 1.5) as u32;
    assert_ne!(
        baseline.get_pixel(1, row0_y),
        highlighted.get_pixel(1, row0_y),
        "left gutter must paint exit=0 bar on row 0"
    );
    assert_ne!(
        baseline.get_pixel(1, row1_y),
        highlighted.get_pixel(1, row1_y),
        "left gutter must paint non-zero exit bar on row 1"
    );
    assert_ne!(
        highlighted.get_pixel(1, row0_y),
        highlighted.get_pixel(1, row1_y),
        "exit=0 and non-zero exit gutter bars must use distinct colors"
    );
    let wash_x = (cfg.padding_x + renderer.cell_w * 10.0) as u32;
    assert_ne!(
        baseline.get_pixel(wash_x, row0_y),
        highlighted.get_pixel(wash_x, row0_y),
        "prompt-jump arrival wash must tint the target prompt row"
    );
    assert_eq!(
        baseline.get_pixel(wash_x, row1_y),
        highlighted.get_pixel(wash_x, row1_y),
        "prompt-jump arrival wash must stay confined to the target row"
    );

    // Alternate screen must suppress both the prompt-jump wash and gutter bars.
    let mut alt_snap = snapshot_of(20, 4, b"cmd-ok\r\ncmd-err\r\n");
    alt_snap.history_origin = 100;
    alt_snap.alt_screen = true;
    let alt_row = alt_snap.history_origin + alt_snap.history_size as u64;
    let alt_baseline = capture(
        &mut renderer,
        &cfg,
        &[pane(&alt_snap, 320, 160)],
        &focused(true),
    );
    alt_snap.command_marks.push(kettle_core::term::CommandMark {
        row: alt_row,
        exit_code: 0,
    });
    let mut alt_overlay = focused(true);
    alt_overlay.prompt_jump_highlights.push(crate::PromptJumpHighlightOverlay {
        pane: pane(&alt_snap, 320, 160).id,
        row: alt_row,
        alpha: 0.22,
    });
    let alt_highlighted = capture(&mut renderer, &cfg, &[pane(&alt_snap, 320, 160)], &alt_overlay);
    assert_eq!(alt_baseline.as_raw(), alt_highlighted.as_raw());

    // Zero horizontal padding must clamp the gutter bar so column-0 pixels are untouched.
    cfg.padding_x = 0.0;
    let mut no_pad_snap = snapshot_of(20, 4, b"cmd-ok\r\n");
    no_pad_snap.history_origin = 100;
    let no_pad_row = no_pad_snap.history_origin + no_pad_snap.history_size as u64;
    let no_pad_base = capture(
        &mut renderer,
        &cfg,
        &[pane(&no_pad_snap, 320, 160)],
        &focused(true),
    );
    no_pad_snap.command_marks.push(kettle_core::term::CommandMark {
        row: no_pad_row,
        exit_code: 0,
    });
    let no_pad_marked = capture(
        &mut renderer,
        &cfg,
        &[pane(&no_pad_snap, 320, 160)],
        &focused(true),
    );
    // Zero horizontal padding must clamp the gutter bar so column-0 pixels are
    // untouched (while the right-edge scrollbar command tick still paints).
    assert!(renderer.cell_w * 4.0 < 300.0);
    for y in 0..160 {
        for x in 0..300 {
            assert_eq!(
                no_pad_base.get_pixel(x, y),
                no_pad_marked.get_pixel(x, y),
                "pixel ({x}, {y}) outside the scrollbar track must stay unchanged with padding_x = 0.0"
            );
        }
    }
}
}

fn dense_settings_overlay(row_count: usize) -> SettingsOverlay {
    let rows = (0..row_count)
        .map(|i| SettingsRow {
            label: format!("Setting row {i}"),
            value: if i % 5 == 0 {
                "Automatic".into()
            } else {
                "On".into()
            },
            group: format!("Group {}", i / 4),
            category: 0,
            control: if i % 5 == 0 {
                SettingsControl::Choice
            } else {
                SettingsControl::Toggle(true)
            },
            reset: Some(i % 2 == 1),
            value_cols: 10,
            ..Default::default()
        })
        .collect();
    SettingsOverlay {
        categories: vec![
            "Appearance".into(),
            "Behavior".into(),
            "Tabs".into(),
            "Graphics".into(),
        ],
        label_cols: 18,
        value_cols: 12,
        active_category: 0,
        rows,
        focused_row: 0,
        title: "Settings".into(),
        hints: vec![("Esc".into(), "Close".into())],
        search_placeholder: "Search".into(),
        no_matches: "No matches".into(),
        reset_label: "Reset".into(),
        ..Default::default()
    }
}

parity_scene! {
fn settings_renders_all_cards_and_toggles_past_initial_capacity() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(1100, 960) else {
        return;
    };
    let snap = snapshot_of(80, 24, b"settings backdrop");
    let plain = capture(&mut renderer, &cfg, &[pane(&snap, 1100, 960)], &focused(true));

    let set = dense_settings_overlay(20);
    let (cw, ch) = (
        renderer.overlay_text_cell_width(),
        renderer.overlay_text_line_height(),
    );
    let layout = crate::settings_layout(
        &set,
        (cw, ch),
        (1100.0, 960.0),
        cw,
        renderer.scale,
    );
    assert!(
        layout.rows.len() >= 10,
        "expected >= 10 visible rows so rounded surfaces exceed legacy limit 32, got {}",
        layout.rows.len()
    );

    let mut overlay = focused(true);
    overlay.settings = Some(set);
    let shown = capture(&mut renderer, &cfg, &[pane(&snap, 1100, 960)], &overlay);
    let count = renderer
        .rounded_surfaces
        .uploaded()
        .expect("retained or cpu uploads")
        .count();
    assert!(
        count > 32,
        "expected > 32 rounded surfaces for dense Settings panel, got {count}"
    );

    let (cx, cy, _, _) = layout.content_rect;
    let last_chip = layout.rows.last().expect("visible rows").chip_rect;
    let probe_x = (last_chip.0 + last_chip.2 * 0.5) as u32;
    let probe_y = (last_chip.1 + last_chip.3 * 0.5) as u32;
    assert_ne!(
        plain.get_pixel((cx + 8.0) as u32, (cy + 8.0) as u32),
        shown.get_pixel((cx + 8.0) as u32, (cy + 8.0) as u32),
        "Settings card surface must render even when instance count exceeds 32"
    );
    assert_ne!(
        plain.get_pixel(probe_x, probe_y),
        shown.get_pixel(probe_x, probe_y),
        "last visible Settings control chip/toggle ({ch} line_h) must render"
    );
}
}

parity_scene! {
fn rounded_surface_layer_grows_dynamically_above_default_capacity() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, _cfg)) = renderer(800, 600) else {
        return;
    };
    let make_batch = |n: usize| -> Vec<crate::rounded_surface::RoundedSurface> {
        (0..n)
            .map(|i| crate::rounded_surface::RoundedSurface {
                pos: [(i % 20) as f32 * 30.0, (i / 20) as f32 * 30.0],
                size: [20.0, 20.0],
                fill: [0.2, 0.4, 0.8, 1.0],
                stroke: [1.0, 1.0, 1.0, 1.0],
                params: [4.0, 1.0, 0.0, 0.0],
            })
            .collect()
    };

    let first = crate::rounded_surface::DEFAULT_CAPACITY + 12;
    renderer
        .rounded_surfaces
        .upload(renderer.device.handle(), [800.0, 600.0], &make_batch(first));
    assert_eq!(
        renderer
            .rounded_surfaces
            .uploaded()
            .expect("uploaded instances after first growth")
            .count(),
        first
    );

    let second = (crate::rounded_surface::DEFAULT_CAPACITY * 2) + 44;
    renderer
        .rounded_surfaces
        .upload(renderer.device.handle(), [800.0, 600.0], &make_batch(second));
    assert_eq!(
        renderer
            .rounded_surfaces
            .uploaded()
            .expect("uploaded instances after second growth")
            .count(),
        second
    );

    let over_cap = crate::rounded_surface::MAX_CAPACITY + 1;
    renderer
        .rounded_surfaces
        .upload(renderer.device.handle(), [800.0, 600.0], &make_batch(over_cap));
    let after_cap = renderer
        .rounded_surfaces
        .uploaded()
        .map_or(0, |items| items.count());
    assert_eq!(after_cap, 0, "oversized batch past MAX_CAPACITY must fail closed");
}
}

/// With `minimum-contrast` set, a static screen resolves each cell's colour
/// once: the next frame finds every result the last one computed.
#[test]
fn minimum_contrast_results_last_across_frames() {
    use std::io::Write;
    let _serialized = gpu_test_guard();
    let Some((mut renderer, mut cfg)) = renderer(640, 240) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    cfg.minimum_contrast = 4.5;
    let mut bytes = Vec::new();
    for i in 0..200u32 {
        write!(
            bytes,
            "\x1b[38;2;{};{};90m\x1b[48;2;{};40;{}m\u{2580}",
            i % 256,
            (i * 3) % 256,
            (i * 7) % 256,
            (i * 11) % 256
        )
        .unwrap();
    }
    let snap = snapshot_of(40, 6, &bytes);
    let panes = [pane(&snap, 640, 240)];
    capture(&mut renderer, &cfg, &panes, &focused(false));
    assert!(
        renderer.minimum_contrast_cache.misses >= 200,
        "the first frame resolves every cell: {}",
        renderer.minimum_contrast_cache.misses
    );
    capture(&mut renderer, &cfg, &panes, &focused(false));
    assert_eq!(
        renderer.minimum_contrast_cache.misses, 0,
        "the second frame resolved cells again"
    );
}

/// Narrowed cells (`cell-width = 0.8`) still show a quick-select label whole
/// on one line: chrome text keeps its natural advance, so a buffer only as
/// wide as the label's cells wrapped its last letter below the chip.
#[test]
fn hint_labels_stay_on_one_line_when_cells_are_narrowed() {
    let _serialized = gpu_test_guard();
    let mut cfg = gpu_test_config();
    cfg.cell_width = 0.8;
    let Some(mut renderer) =
        crate::visual_parity_tests::renderer_with(&cfg, 400, 160, 1.0, false).unwrap()
    else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    let snap = snapshot_of(40, 6, b"https://example.com");
    let mut overlay = focused(false);
    overlay.hint_labels = vec![HintLabel {
        row: 0,
        col: 0,
        label: "ab".into(),
        dim: false,
    }];
    capture(&mut renderer, &cfg, &[pane(&snap, 400, 160)], &overlay);
    let runs: Vec<usize> = renderer.hint_buffers[0]
        .layout_runs()
        .map(|run| run.glyphs.len())
        .collect();
    assert_eq!(runs, [2], "the label wrapped");
}

/// A pane title is fitted to its strip in the columns its text is drawn in,
/// whatever `cell-width` does to the grid: never wider than the strip, and
/// not shortened while it fits.
#[test]
fn pane_titlebar_title_fits_its_strip_at_any_cell_width() {
    let _serialized = gpu_test_guard();
    for cell_width in [0.5, 1.0, 1.5] {
        let mut cfg = gpu_test_config();
        cfg.cell_width = cell_width;
        cfg.show_titlebar = true;
        let Some(mut renderer) =
            crate::visual_parity_tests::renderer_with(&cfg, 640, 200, 1.0, false).unwrap()
        else {
            eprintln!("no GPU adapter on this host; skipped");
            return;
        };
        let columns = (320.0 / renderer.overlay_text_cell_width()).floor() as usize;
        let snap = snapshot_of(20, 4, b"x");
        // One title that fits with its size text, one far too long for it.
        let fits = "t".repeat(columns - 12);
        let long = "t".repeat(columns * 2);
        for title in [fits.as_str(), long.as_str()] {
            let mut view = pane(&snap, 640, 200);
            view.rect = (0.0, 0.0, 320.0, 200.0);
            view.titlebar = Some((0.0, 0.0, 320.0, 24.0));
            view.terminal = (0.0, 24.0, 320.0, 176.0);
            view.title = title;
            view.size_cols = 80;
            view.size_rows = 24;
            capture(&mut renderer, &cfg, &[view], &focused(true));
            let run = renderer.pane_titlebar_buffers[0]
                .layout_runs()
                .next()
                .expect("the title is shaped");
            assert!(
                run.line_w <= 320.5,
                "cell-width {cell_width}: {:?} is {} px in a 320 px strip",
                run.text,
                run.line_w
            );
            if title == fits {
                assert!(
                    run.text.contains(title) && run.text.contains("80x24"),
                    "cell-width {cell_width}: {:?} was shortened",
                    run.text
                );
            }
        }
    }
}

/// A pane status and the scrollback chips keep their shaped text while it
/// is unchanged, and a frame that only blinks the cursor prepares no text:
/// a hovered link's status shown while output streams costs nothing.
#[test]
fn pane_status_is_not_reshaped_when_unchanged() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(640, 400) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    let snap = history_snapshot(20, 10, 300, 100);
    let panes = [pane(&snap, 640, 400)];
    let status = PaneStatus {
        rect: (0.0, 380.0, 300.0, 20.0),
        text: "https://example.com/a/long/link".into(),
        description: String::new(),
        target: None,
        link_bounds: None,
        selection_hint: false,
    };
    let overlay = |cursor_visible| Overlay {
        window_focused: true,
        cursor_visible,
        pane_statuses: vec![status.clone()],
        ..Overlay::default()
    };
    capture(&mut renderer, &cfg, &panes, &overlay(true));
    capture(&mut renderer, &cfg, &panes, &overlay(true));
    assert!(
        !renderer.scrollback_buffers.is_empty(),
        "the scrolled-back pane shows its chips"
    );
    // A line keeps its metadata until `set_text` replaces it.
    renderer.pane_status_buffers[0].lines[0].set_metadata(7);
    for buffer in &mut renderer.scrollback_buffers {
        buffer.lines[0].set_metadata(7);
    }
    let prepares = renderer.text_prepares;
    capture(&mut renderer, &cfg, &panes, &overlay(false));
    assert_eq!(
        renderer.pane_status_buffers[0].lines[0].metadata(),
        Some(7),
        "the status was reshaped"
    );
    for buffer in &renderer.scrollback_buffers {
        assert_eq!(
            buffer.lines[0].metadata(),
            Some(7),
            "a scrollback chip was reshaped"
        );
    }
    assert_eq!(renderer.text_prepares, prepares, "a blink prepared text");
    renderer.set_font_family("monospace".into());
    capture(&mut renderer, &cfg, &panes, &overlay(false));
    assert_eq!(renderer.pane_status_buffers[0].lines[0].metadata(), None);
    assert!(
        renderer
            .scrollback_buffers
            .iter()
            .all(|b| b.lines[0].metadata().is_none())
    );
}

parity_scene! {
fn centered_viewer_text_reprepares_when_reveal_settles() {
    let _serialized = gpu_test_guard();
    let Some((mut renderer, cfg)) = renderer(800, 600) else {
        eprintln!("no GPU adapter on this host; skipped");
        return;
    };
    let snap = snapshot_of(80, 30, b"");
    let panes = [pane(&snap, 800, 600)];
    let viewer = MediaLanePanel {
        focused: true,
        focused_control: None,
        pin_label: Some("Pin".into()),
        play: None,
        play_feedback: None,
        sound: None,
        frame: None,
        scrubber: None,
        pane: 1,
        rect: (40.0, 40.0, 720.0, 520.0),
        collapsed: false,
        title: "sample.png".into(),
        detail: "Image · 4×4".into(),
        sender: MediaLaneSender {
            text: "From this pane".into(),
            program: None,
            signer: None,
            unverified: false,
        },
        hint: "Esc closes".into(),
        position: (1, 1),
        page: None,
        document: false,
        image: Some(kettle_core::ImageData::new(4, 4, vec![200; 64]).unwrap()),
        status: String::new(),
        canvas: MediaCanvas::Theme,
        open_outside: true,
        open_outside_label: None,
        mode: MediaLaneMode::Rendered,
        source: None,
        copy: true,
        reload: true,
        notice: None,
        view: crate::MediaViewport::FIT,
        tile: None,
        edge: None,
    };
    let mut partial = focused(false);
    partial.media_viewer_rect = Some(viewer.rect);
    partial.media_lanes = vec![viewer.clone()];
    partial.motion.media_viewer = crate::Reveal {
        opacity: 0.4,
        offset: (0.0, 6.0),
        closing: false,
    };
    capture(&mut renderer, &cfg, &panes, &partial);
    let prepares_partial = renderer.text_prepares;
    let mut settled = partial;
    settled.motion.media_viewer = crate::Reveal::SHOWN;
    capture(&mut renderer, &cfg, &panes, &settled);
    assert!(
        renderer.text_prepares > prepares_partial,
        "viewer text must re-prepare when media_viewer reveal settles to full opacity"
    );
}
}
