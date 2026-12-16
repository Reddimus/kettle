// The one-frame offscreen capture draws on the backend the config chooses
// (`preferred_backend`): the GPU, or the CPU renderer's software raster.
use super::backend::layers::{QuadLayer, RoundedSurfaceLayer};
use super::backend::offscreen::render_offscreen_rgba8;
use super::backend::text::{Cache, TextAtlas, TextRenderer, Viewport};
use super::backend::{DeviceRef, RendererBackend};
use super::{
    Attrs, Config, ContextMenu, ContextMenuRow, Family, FontSystem, GColor, GlyphClip,
    GlyphInstance, GlyphPipeline, Metrics, OUTLINE_BOTTOM_LEFT, OUTLINE_BOTTOM_RIGHT,
    OutlinePipeline, QuadInstance, QuadPipeline, Resolution, Result, Rgb, Shaping, SwashCache,
    Text, TextArea, TextBounds, TextBuffer, TextRendererMode, Translator, Wrap, anyhow,
    bell_flash_alpha, cap_axis_cells, chrome, clamp_font_size, color, composed_bg_alpha,
    context_menu_panel_width, emit_cell_locked_glyphs, gc, imgpipe, live_device_limits,
    load_bundled_font, measure_cell, menu_chrome_quads, pane_outline, rect,
    resolve_headless_adapter, surface_clear_color, unpremultiply_rgba8,
};

pub(crate) fn persist_offscreen_screenshot_with(
    out: &std::path::Path,
    encode: impl FnOnce(&mut std::io::BufWriter<&std::fs::File>) -> Result<()>,
) -> Result<()> {
    use std::io::Write as _;
    let staged = kettle_state::stage_user_selected_file_replace(out)?;
    let mut writer = std::io::BufWriter::new(&*staged);
    encode(&mut writer)?;
    writer.flush()?;
    drop(writer);
    staged.publish()?;
    Ok(())
}

pub(crate) fn screenshot_body_clip(
    x: f32,
    width: f32,
    top: f32,
    bottom: f32,
    caption_top: Option<f32>,
) -> [f32; 4] {
    [
        x,
        top,
        width,
        (caption_top.unwrap_or(bottom).min(bottom) - top).max(0.0),
    ]
}

pub(crate) fn screenshot_text_buffer(
    fonts: &mut FontSystem,
    metrics: Metrics,
    size: (f32, f32),
) -> TextBuffer {
    let mut buffer = TextBuffer::new(fonts, metrics);
    buffer.set_size(Some(size.0), Some(size.1));
    buffer.set_wrap(Wrap::None);
    buffer
}

/// The current crate version in the offscreen demo's compile line.
pub(crate) const SCREENSHOT_DEMO_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Filled and empty cells for a bounded, 32-cell offscreen demo meter.
pub(crate) fn screenshot_meter(value: u32, total: u32) -> (String, String) {
    const CELLS: u64 = 32;
    let filled = if total == 0 {
        0
    } else {
        ((u64::from(value.min(total)) * CELLS + u64::from(total) / 2) / u64::from(total)) as usize
    };
    ("|".repeat(filled), "-".repeat(CELLS as usize - filled))
}

/// Which synthetic scene to render in [`capture_png_with`].
///
/// Every scene is rendered **offscreen** (no window/surface) through kettle's
/// *real* text + quad path (bundled Nerd Font, `glyphon` shaping, the quad
/// and glyph pipelines, the active theme), on the backend the config chooses
/// ([`crate::preferred_backend`]): the GPU, or on Linux by default the CPU
/// renderer, which matches it within 2 per channel and loads no GPU driver. The base frame is a scripted two-pane
/// vertical split under the tab bar (active tab, per-tab `✕`, trailing `+`),
/// with a themed shell session on the left and a monitor-style readout on the
/// right. This synthetic fixture exercises the offscreen text and quad pipelines;
/// it does not capture native window chrome.
///
/// Render the synthetic showcase scene used by offscreen screenshot checks.
/// `kettle --screenshot <out.png>` renders `Default`, the base frame with no overlay.
/// `ContextMenu` adds a synthetic right-click context menu over the pane so the
/// menu's render path can be visually verified without opening the windowed
/// app; it is visible only via the `kettle --screenshot-menu PATH` CLI flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DebugScene {
    /// Existing `--screenshot` behavior.
    #[default]
    Default,
    /// Render with a synthetic right-click context menu open over the
    /// pane. The menu carries a fixed eight-row subset of the live menu
    /// (Copy, Paste, sep, Split Right, Split Down, Close Pane, sep, New
    /// Tab) with the first enabled row highlighted, anchored at a
    /// fixed position so the resulting PNG is byte-deterministic
    /// across runs.
    ContextMenu,
    /// Render an active, partially-scrolled compact overlay scrollbar. Used by
    /// visual regression coverage; it is not exposed as a public CLI mode.
    Scrollbar,
    /// Render the pane at the peak of a visual-bell flash through the same
    /// `bell_flash_alpha` math and quad pipeline the live frame uses, so a
    /// pixel test can measure the shipped lightness step. Not a CLI mode.
    BellFlash,
}

/// Back-compat wrapper for external `capture_png` callers. Always renders
/// [`DebugScene::Default`].
pub fn capture_png(
    cfg: &Config,
    cols: u32,
    rows: u32,
    out: &std::path::Path,
) -> Result<(u32, u32)> {
    capture_png_with(cfg, cols, rows, out, DebugScene::Default)
}

/// Offscreen preview helper rendering one live `TabBar` frame through Kettle's
/// active renderer pipeline into `out`. Used by documentation and visual-panel
/// examples (`render_tab_peek_frames`) without exposing `Overlay::Default`.
#[doc(hidden)]
pub fn render_tab_bar_preview_to_png(
    cfg: &Config,
    tabs: &crate::TabBar,
    focused: bool,
    width: u32,
    height: u32,
    scale: f32,
    out: &std::path::Path,
) -> Result<()> {
    let mut renderer = if crate::preferred_backend(cfg).backend == RendererBackend::Gpu {
        pollster::block_on(async {
            let Ok((instance, adapter)) = resolve_headless_adapter(cfg, "preview-renderer").await
            else {
                return Ok(None);
            };
            let (device, queue) = adapter
                .request_device(&wgpu::DeviceDescriptor {
                    label: Some("kettle-preview-renderer"),
                    required_limits: live_device_limits(adapter.limits()),
                    ..Default::default()
                })
                .await
                .map_err(|e| anyhow!("device: {e:?}"))?;
            super::Renderer::preview_with_device(
                instance, adapter, device, queue, width, height, scale, false, cfg,
            )
            .map(Some)
        })?
    } else {
        None
    };
    if renderer.is_none() {
        renderer = Some(super::Renderer::new_cpu_offscreen(
            width, height, scale, cfg, None,
        )?);
    }
    let mut renderer = renderer.ok_or_else(|| anyhow!("failed to build preview renderer"))?;
    let tr = Translator::new(cfg.language.resolve(kettle_i18n::os_locale));
    let overlay = crate::Overlay {
        text_field: None,
        tr,
        search: None,
        highlights: Vec::new(),
        links: Vec::new(),
        hint_labels: Vec::new(),
        hint_bounds: Vec::new(),
        pane_statuses: Vec::new(),
        ime_preedit: None,
        completion: None,
        media_paste_receipt: None,
        media_lanes: Vec::new(),
        media_viewer_rect: None,
        media_pointer: None,
        media_scrubbing: false,
        card_hover: None,
        ssh_query: None,
        ssh_hint: String::new(),
        ssh_status: None,
        palette_query: None,
        palette_hint: String::new(),
        layout_picker_query: None,
        layout_picker_hint: String::new(),
        global_search_query: None,
        theme_picker_query: None,
        theme_picker_hint: String::new(),
        edit_title: None,
        window_focused: focused,
        window_opaque: false,
        scrollbar_active: false,
        scrollbar_hovered_pane: None,
        scrollback_pill_hovered: None,
        scrollback_pill_pressed: None,
        cursor_visible: false,
        context_menu: None,
        context_menu_parents: Vec::new(),
        confirm_dialog: None,
        settings: None,
        resize_overlay: None,
        resize_overlay_text: None,
        update_toast: None,
        notices: Vec::new(),
        prompt_jump_highlights: Vec::new(),
        scrollbar_ease: Vec::new(),
        pane_drop_hint: None,
        active_split_divider: None,
        picker_scrollbar_active: false,
        motion: crate::OverlayMotion::default(),
    };
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    let (tx, rx) = std::sync::mpsc::channel();
    renderer
        .set_pending_screenshot(crate::ScreenshotRequest {
            out_path: out.to_path_buf(),
            output_policy: crate::ScreenshotOutputPolicy::UserSelected,
            crop: None,
            completion: Some(tx),
            cancellation: None,
            recovery_wake: None,
        })
        .map_err(|_| anyhow!("preview capture request rejected"))?;
    let _ = renderer.render_frame_with_status_and_pre_present(
        &[],
        tabs,
        cfg,
        &overlay,
        &crate::StatusBar::hidden(),
        || {},
    )?;
    rx.recv_timeout(std::time::Duration::from_secs(30))?
        .map_err(|err| anyhow!("{err}"))?;
    Ok(())
}

/// Render a screenshot PNG; returns the **actual** (cols, rows) used after
/// the texture-limit cap so the CLI can report what was rendered
/// rather than what was requested (which can differ when the user asks for
/// more cells than the wgpu 8192-px-per-side limit allows at the active
/// font size).
pub fn capture_png_with(
    cfg: &Config,
    cols: u32,
    rows: u32,
    out: &std::path::Path,
    scene: DebugScene,
) -> Result<(u32, u32)> {
    capture_png_with_annotation(cfg, cols, rows, out, scene, None)
}

/// Offscreen capture with an optional caption on a translucent bottom strip.
/// `None` matches [`capture_png_with`]; `--annotate` supplies text from the CLI.
/// This synthetic fixture does not include native window chrome.
pub fn capture_png_with_annotation(
    cfg: &Config,
    cols: u32,
    rows: u32,
    out: &std::path::Path,
    scene: DebugScene,
    annotation: Option<&str>,
) -> Result<(u32, u32)> {
    // The CPU renderer (Linux's default) needs no adapter, and loads no GPU
    // driver into this process either.
    if crate::preferred_backend(cfg).backend == RendererBackend::Cpu {
        return capture_scene(cfg, cols, rows, out, scene, annotation, DeviceRef::Cpu);
    }
    pollster::block_on(async {
        let (_instance, adapter) = resolve_headless_adapter(cfg, "capture_png").await?;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("kettle-screenshot"),
                required_limits: live_device_limits(adapter.limits()),
                ..Default::default()
            })
            .await
            .map_err(|e| anyhow!("device: {e:?}"))?;
        capture_scene(
            cfg,
            cols,
            rows,
            out,
            scene,
            annotation,
            DeviceRef::gpu(&device, &queue),
        )
    })
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn gl_capture_renders_grid_and_tab_text() {
    let _guard = crate::gpu_tests::gpu_test_guard();
    let instance = crate::gpu::gpu_instance_for_backends(wgpu::Backends::GL);
    let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
        crate::headless_tests::no_gpu_adapter();
        return;
    };
    eprintln!("GL screenshot adapter: {:?}", adapter.get_info());
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: live_device_limits(adapter.limits()),
        ..Default::default()
    }))
    .expect("GL screenshot device");

    let dir = kettle_test_support::private_tempdir("kettle-gl-glyphs-");
    for (text_renderer, scene) in [
        (TextRendererMode::Grid, "gl-grid-text"),
        (TextRendererMode::Legacy, "gl-legacy-text"),
    ] {
        let cfg = Config {
            text_renderer,
            ..Config::default()
        };
        let shot = |name, dev| {
            let out = dir.path().join(name);
            capture_scene(&cfg, 96, 28, &out, DebugScene::Default, None, dev)
                .expect("capture the default scene");
            image::open(out).expect("screenshot PNG").to_rgba8()
        };
        let gpu = shot("gl.png", DeviceRef::gpu(&device, &queue));
        let cpu = shot("cpu.png", DeviceRef::Cpu);
        assert!(crate::visual_parity_tests::compare(scene, 1, &gpu, &cpu));
    }
}

/// A `QuadPipeline::new` on `device`'s backend: a blending quad layer.
fn quad_layer(device: DeviceRef<'_>, format: wgpu::TextureFormat) -> QuadLayer {
    match device {
        DeviceRef::Gpu { device, .. } => QuadLayer::Gpu(QuadPipeline::new(device, format)),
        DeviceRef::Cpu => QuadLayer::cpu_blend(),
    }
}

/// A `RoundedSurfacePipeline::new` on `device`'s backend.
fn rounded_layer(device: DeviceRef<'_>, format: wgpu::TextureFormat) -> RoundedSurfaceLayer {
    match device {
        DeviceRef::Gpu { device, .. } => RoundedSurfaceLayer::Gpu(
            crate::rounded_surface::RoundedSurfacePipeline::new(device, format),
        ),
        DeviceRef::Cpu => RoundedSurfaceLayer::cpu(crate::rounded_surface::DEFAULT_CAPACITY),
    }
}

/// The capture's scene on `dev`; see [`capture_png_with_annotation`].
#[allow(clippy::too_many_arguments)]
fn capture_scene(
    cfg: &Config,
    cols: u32,
    rows: u32,
    out: &std::path::Path,
    scene: DebugScene,
    annotation: Option<&str>,
    dev: DeviceRef<'_>,
) -> Result<(u32, u32)> {
    {
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;

        let mut font_system = FontSystem::new();
        for face in kettle_config::font::all() {
            load_bundled_font(&mut font_system, face);
        }
        let swash_cache = Cache::new(dev);
        let mut atlas = TextAtlas::new(dev, &swash_cache, format);
        let viewport = Viewport::new(dev, &swash_cache);
        let mut text_renderer = TextRenderer::new(&mut atlas, dev);
        let mut swash = SwashCache::new();
        let mut quads = quad_layer(dev, format);
        // Second pipelines for the debug-scene overlays (context menu, bell
        // flash, scrollbar). Allocated unconditionally (small, cheap) so the
        // render pass can always call `draw` / `render` on them; empty uploads
        // are a no-op. Mirrors the live `Renderer`.
        let mut menu_quads_pipe = quad_layer(dev, format);
        let mut menu_surfaces_pipe = rounded_layer(dev, format);
        let mut menu_surfaces = Vec::new();
        let mut menu_text_renderer = TextRenderer::new(&mut atlas, dev);

        let theme = &cfg.theme;
        let fam = cfg.font_family.clone();
        // Same clamp Renderer::new and set_font_size apply.
        // capture_png builds its OWN device + texture chain rather than
        // going through Renderer::new, so the bound has to be repeated
        // here — without it, a `font-size = 500` config + `--screenshot
        // --cols 200` config still walks past the wgpu 8192-px-per-side
        // texture limit and the PNG generator errors out.
        let font_size = clamp_font_size(cfg.font_size);
        let metrics = Metrics::new(font_size, font_size * 1.25);
        let mut measure = TextBuffer::new(&mut font_system, metrics);
        let (cw, ch) = measure_cell(&mut font_system, &mut measure, &fam, metrics);

        let pad = cfg.padding_x.max(8.0);
        let tab_h = ch + 12.0;
        // wgpu's max-texture-per-side is 8192 on every backend / GPU
        // class we care about. The CLI already clamps `--cols ≤ 400` /
        // `--rows ≤ 200`, but at a 72pt clamped font size the
        // cell can be ~35×90px, so 200 rows × 90px = 18000px tall
        // exceeds the limit even without an enormous font config. Cap
        // each side dynamically against the actual cell size so the
        // user never sees a panic about texture dims for any cli /
        // config combination. `cap_axis_cells` is pure (max-px ÷ cell-
        // px minus chrome) so the same arithmetic is unit-tested. Floor
        // at 1 so a degenerate clamp doesn't yield zero-cell PNGs.
        let cols = cap_axis_cells(cols, cw, pad * 2.0);
        let rows = cap_axis_cells(rows, ch, pad * 2.0 + tab_h);
        let body_w = cols as f32 * cw;
        let body_h = rows as f32 * ch;
        let w = (pad * 2.0 + body_w).ceil() as u32;
        let h = (tab_h + body_h + pad * 2.0).ceil() as u32;
        let texture_limit = dev.max_texture_dimension_2d().min(8192);
        if w > texture_limit || h > texture_limit {
            let tr = Translator::new(cfg.language.resolve(kettle_i18n::os_locale));
            return Err(anyhow!(tr.text(Text::ScreenshotDimensionsTooLarge)));
        }
        let (wf, hf) = (w as f32, h as f32);
        let split_x = (wf / 2.0).round();

        let base = Attrs::new().family(Family::Name(&fam));
        let mut q: Vec<QuadInstance> = Vec::new();

        // --- Tab bar (active accent + per-tab ✕ + trailing +).
        //
        // Tab labels are defined once and reused for BOTH the chrome geometry
        // and the text buffer below, so the highlighted segment + separators
        // always line up with the glyphs.
        let tab_text_left = 0.0_f32;
        // This deterministic fixture has synthetic chrome. The tab1/tab2
        // boundary lands on the split centre (`split_x`), so the vertical split
        // divider visually continues it. Only the last tab yields room for the
        // trailing `+` button. Monospace, so a label's pixel width is its char
        // count × `cw`.
        let tabplus_label = "  +  ";
        let plus_w = tabplus_label.chars().count() as f32 * cw;
        // Tab 1 spans [0, split_x]; tab 2 spans [split_x, wf - plus_w].
        let w0 = (split_x - tab_text_left).max(cw).floor();
        let w1 = (wf - plus_w - split_x).max(cw).floor();
        let fill_tab = |title: &str, cols: usize| -> String {
            let head = format!(" {title}");
            let tail = "✕ ";
            let used = head.chars().count() + tail.chars().count();
            let gap = cols.saturating_sub(used);
            format!("{head}{}{tail}", " ".repeat(gap))
        };
        let tab0_label = fill_tab("1: zsh", (w0 / cw).max(1.0) as usize);
        let tab1_label = fill_tab("2: ssh prod", (w1 / cw).max(1.0) as usize);
        q.push(rect(0.0, 0.0, wf, tab_h, theme.palette[8], 1.0));
        // Active tab 0: themed background and a 2px left accent bar.
        // Cascade through the resolved accent so peacock + the theme's
        // signature accent show in --screenshot too.
        let screenshot_accent = cfg.resolved_accent(theme);
        q.push(rect(tab_text_left, 0.0, w0, tab_h, theme.background, 1.0));
        q.push(rect(tab_text_left, 0.0, 2.0, tab_h, screenshot_accent, 1.0));
        // Inactive tab 1: a muted box (slightly lower opacity than the active tab).
        q.push(rect(
            tab_text_left + w0,
            0.0,
            w1,
            tab_h,
            theme.background,
            0.9,
        ));
        // 1px separators at each segment's right edge.
        q.push(rect(
            tab_text_left + w0 - 1.0,
            0.0,
            1.0,
            tab_h,
            theme.background,
            0.5,
        ));
        q.push(rect(
            tab_text_left + w0 + w1 - 1.0,
            0.0,
            1.0,
            tab_h,
            theme.background,
            0.5,
        ));

        // --- Two-pane vertical split with focus border on the left pane.
        q.push(rect(
            split_x - 1.0,
            tab_h,
            2.0,
            hf - tab_h,
            theme.palette[8],
            1.0,
        ));
        // focused_split_color → resolved accent (explicit → Peacock →
        // theme signature), same order as the live renderer.
        let foc = cfg
            .focused_split_color
            .unwrap_or_else(|| cfg.resolved_accent(theme));
        let ly = tab_h;
        let lh = hf - tab_h;
        q.push(rect(0.0, ly, split_x, 1.0, foc, 1.0));
        q.push(rect(0.0, ly + lh - 1.0, split_x, 1.0, foc, 1.0));
        q.push(rect(0.0, ly, 1.0, lh, foc, 1.0));
        q.push(rect(split_x - 1.0, ly, 1.0, lh, foc, 1.0));

        let demo_user = "demo@kettle";
        let demo_directory = "~/projects/demo";
        let cur_row = 6.0;
        let cur_col = (demo_user.len() + demo_directory.len() + 3) as f32;
        q.push(rect(
            pad + cur_col * cw,
            ly + pad + cur_row * ch,
            cw,
            ch,
            theme.cursor,
            1.0,
        ));

        // --- Text buffers (rich, themed spans) -------------------------------
        let p = theme.palette;
        let dim = Attrs::new().family(Family::Name(&fam)).color(gc(p[8]));
        let grn = Attrs::new().family(Family::Name(&fam)).color(gc(p[2]));
        let blu = Attrs::new().family(Family::Name(&fam)).color(gc(p[4]));
        let yel = Attrs::new().family(Family::Name(&fam)).color(gc(p[3]));
        let mag = Attrs::new().family(Family::Name(&fam)).color(gc(p[5]));
        let fg = Attrs::new()
            .family(Family::Name(&fam))
            .color(gc(theme.foreground));

        let mut tab_buf = screenshot_text_buffer(&mut font_system, metrics, (wf, tab_h));
        tab_buf.set_rich_text(
            [
                (tab0_label.as_str(), fg.clone()),
                (tab1_label.as_str(), dim.clone()),
                (tabplus_label, grn.clone()),
            ],
            &base,
            Shaping::Advanced,
            None,
        );
        tab_buf.shape_until_scroll(&mut font_system, false);

        // The demo `cargo test` compile line carries the live crate
        // version — never a hardcoded literal — so the hero /
        // showcase screenshots track the real product version forever.
        let compile_line = format!("kettle v{SCREENSHOT_DEMO_VERSION}\n");
        let mut left = screenshot_text_buffer(&mut font_system, metrics, (split_x - pad, lh));
        left.set_rich_text(
            [
                (demo_user, grn.clone()),
                (":", fg.clone()),
                (demo_directory, blu.clone()),
                // Keep this command short enough that it never wraps even in the
                // narrow showcase split (~50-col left pane) — a wrap would push
                // every line down one and strand the hardcoded `cur_row` cursor
                // on a blank line.
                ("$ cargo test\n", fg.clone()),
                ("   Compiling ", dim.clone()),
                (compile_line.as_str(), dim.clone()),
                ("    Finished ", grn.clone()),
                ("`test` profile [optimized]\n", fg.clone()),
                ("     Running ", grn.clone()),
                ("unittests\n", fg.clone()),
                ("test result: ", fg.clone()),
                ("ok", grn.clone()),
                (". workspace checks passed\n\n", fg.clone()),
                (demo_user, grn.clone()),
                (":", fg.clone()),
                (demo_directory, blu.clone()),
                ("$ ", fg.clone()),
            ],
            &base,
            Shaping::Advanced,
            None,
        );
        left.shape_until_scroll(&mut font_system, false);

        let (cpu_used, cpu_free) = screenshot_meter(37, 100);
        let (memory_used, memory_free) = screenshot_meter(51, 320);
        let mut right = screenshot_text_buffer(&mut font_system, metrics, (wf - split_x - pad, lh));
        right.set_rich_text(
            [
                ("  kettle — cross-platform terminal\n\n", mag.clone()),
                ("CPU ", fg.clone()),
                (cpu_used.as_str(), grn.clone()),
                (cpu_free.as_str(), dim.clone()),
                (" 37%\n", fg.clone()),
                ("MEM ", fg.clone()),
                (memory_used.as_str(), blu.clone()),
                (memory_free.as_str(), dim.clone()),
                (" 5.1/32GiB\n", fg.clone()),
                ("NET ", fg.clone()),
                ("↓ 1.2 MB/s  ↑ 88 KB/s\n\n", dim.clone()),
                ("  GPU: ", fg.clone()),
                ("wgpu", grn.clone()),
                (" · font: ", fg.clone()),
                ("JetBrainsMono NF", blu.clone()),
                ("\n  theme: ", fg.clone()),
                (cfg.theme_name.as_str(), yel.clone()),
                ("\n  splits · tabs · search · settings ✓\n", dim.clone()),
                ("  keybinds · sixel · kitty · OSC 8 ✓", dim.clone()),
            ],
            &base,
            Shaping::Advanced,
            None,
        );
        right.shape_until_scroll(&mut font_system, false);

        // When `annotation` is Some, paint a translucent caption strip (at
        // least 24px tall) across the bottom of the image and render the text
        // in theme.foreground.
        let mut annotate_buf = TextBuffer::new(&mut font_system, metrics);
        let annotate_h = (ch + 8.0).max(24.0);
        if let Some(text) = annotation {
            annotate_buf.set_size(Some(wf - 16.0), Some(annotate_h));
            annotate_buf.set_text(text, &base, Shaping::Advanced, None);
            annotate_buf.shape_until_scroll(&mut font_system, false);
            // Translucent panel + one-px top border.
            q.push(rect(
                0.0,
                hf - annotate_h,
                wf,
                annotate_h,
                theme.background,
                0.92,
            ));
            q.push(rect(0.0, hf - annotate_h, wf, 1.0, theme.palette[8], 1.0));
        }

        // Offscreen pane text follows the configured live text renderer.
        // Shared origins keep Grid and Legacy columns aligned; annotation
        // and menu chrome use glyphon.
        let grid = cfg.text_renderer == TextRendererMode::Grid;
        // (left, top, clip-rect) for each pane body buffer, shared between the
        // glyphon `TextArea`s (Legacy) and the GlyphPipeline emit (Grid) so the
        // two paths can never disagree on placement.
        let tab_origin = (8.0_f32, 6.0_f32);
        let tab_clip = [0.0, 0.0, wf, tab_h];
        let left_origin = (pad, ly + pad);
        let caption_top = annotation.map(|_| hf - annotate_h);
        let left_clip = screenshot_body_clip(0.0, split_x, ly, hf, caption_top);
        let right_origin = (split_x + pad, ly + pad);
        let right_clip = screenshot_body_clip(split_x, wf - split_x, ly, hf, caption_top);

        let mut areas: Vec<TextArea> = Vec::new();
        if !grid {
            areas.push(TextArea {
                buffer: &tab_buf,
                left: tab_origin.0,
                top: tab_origin.1,
                scale: 1.0,
                bounds: TextBounds {
                    left: 0,
                    top: 0,
                    right: w as i32,
                    bottom: tab_h as i32,
                },
                default_color: gc(theme.foreground),
                custom_glyphs: &[],
            });
            areas.push(TextArea {
                buffer: &left,
                left: left_origin.0,
                top: left_origin.1,
                scale: 1.0,
                bounds: TextBounds {
                    left: 0,
                    top: ly as i32,
                    right: split_x as i32,
                    bottom: (left_clip[1] + left_clip[3]) as i32,
                },
                default_color: gc(theme.foreground),
                custom_glyphs: &[],
            });
            areas.push(TextArea {
                buffer: &right,
                left: right_origin.0,
                top: right_origin.1,
                scale: 1.0,
                bounds: TextBounds {
                    left: split_x as i32,
                    top: ly as i32,
                    right: w as i32,
                    bottom: (right_clip[1] + right_clip[3]) as i32,
                },
                default_color: gc(theme.foreground),
                custom_glyphs: &[],
            });
        }
        // Append the annotation TextArea if set. Bottom-
        // anchored — left margin 8 px, text baseline ~4 px above
        // the bottom edge so the descenders don't clip.
        if annotation.is_some() {
            areas.push(TextArea {
                buffer: &annotate_buf,
                left: 8.0,
                top: hf - annotate_h + 4.0,
                scale: 1.0,
                bounds: TextBounds {
                    left: 0,
                    top: (hf - annotate_h) as i32,
                    right: w as i32,
                    bottom: h as i32,
                },
                default_color: gc(theme.foreground),
                custom_glyphs: &[],
            });
        }

        let mut vp = viewport;
        vp.update(
            dev,
            Resolution {
                width: w,
                height: h,
            },
        );
        quads.upload(dev, [wf, hf], &q);
        text_renderer.prepare(dev, &mut font_system, &mut atlas, &vp, areas, &mut swash)?;

        // Grid (default `text-renderer`): emit the pane body buffers through the
        // cell-locked GlyphPipeline — the exact renderer the shipped product
        // uses — so the README imagery isn't a legacy-glyphon misrepresentation.
        // Each buffer's appended instance range gets its own `GlyphClip` so the
        // scissor clips text to its pane, mirroring the live `emit_pane_glyphs`.
        let mut grid_glyphs = match dev {
            DeviceRef::Gpu { device, .. } => GlyphPipeline::new_with_budget(
                device,
                format,
                kettle_core::GraphicsBudget::default(),
            ),
            DeviceRef::Cpu => {
                GlyphPipeline::new_cpu(format, kettle_core::GraphicsBudget::default())
            }
        }
        .ok_or_else(|| anyhow!("graphics budget exhausted while capturing screenshot"))?;
        let mut grid_instances: Vec<GlyphInstance> = Vec::new();
        let mut grid_clips: Vec<GlyphClip> = Vec::new();
        if grid {
            let mut char_starts: Vec<u32> = Vec::new();
            let default_color = gc(theme.foreground);
            for (buf_ref, origin, clip) in [
                (&tab_buf, tab_origin, tab_clip),
                (&left, left_origin, left_clip),
                (&right, right_origin, right_clip),
            ] {
                let start = grid_instances.len() as u32;
                let marks =
                    super::mark_fallback::buffer_shifts(buf_ref, &mut font_system, &mut swash);
                emit_cell_locked_glyphs(
                    &mut grid_instances,
                    buf_ref,
                    &marks,
                    origin,
                    cw,
                    super::GlyphPositioning::Grid(cw),
                    default_color,
                    &mut grid_glyphs,
                    &mut swash,
                    &mut font_system,
                    dev,
                    &mut char_starts,
                    &mut Vec::new(),
                );
                grid_clips.push(GlyphClip {
                    rect: clip,
                    start,
                    count: grid_instances.len() as u32 - start,
                });
            }
            grid_glyphs.upload(dev, [wf, hf], &grid_instances);
        }

        // `DebugScene::ContextMenu`: build a synthetic context menu at
        // a fixed anchor (so the resulting PNG is byte-deterministic)
        // with a fixed eight-row subset of the live `App::context_menu_items`.
        // Quads go through the shared `menu_chrome_quads`
        // helper; text areas are built inline here because the
        // capture-path text-buffer pool is local to this function.
        let mut menu_text_buffers: Vec<TextBuffer> = Vec::new();
        let mut menu_q: Vec<QuadInstance> = Vec::new();
        let mut menu_areas: Vec<TextArea> = Vec::new();
        if scene == DebugScene::ContextMenu {
            // Copy is *disabled* in the synthetic scene because there is no
            // selection (matches the more-common state a user opens the menu
            // in). Highlight starts on Paste (idx 1), the first enabled
            // non-separator row.
            // English catalogue text: the capture must stay byte-identical.
            let tr = Translator::default();
            let rows = vec![
                ContextMenuRow {
                    toggle: None,
                    swatches: None,
                    matched_chars: None,
                    label: tr.text(Text::MenuCopy).into(),
                    separator: false,
                    enabled: false,
                    hint: String::new(),
                    ..Default::default()
                },
                ContextMenuRow {
                    toggle: None,
                    swatches: None,
                    matched_chars: None,
                    label: tr.text(Text::MenuPaste).into(),
                    separator: false,
                    enabled: true,
                    hint: String::new(),
                    ..Default::default()
                },
                ContextMenuRow {
                    toggle: None,
                    swatches: None,
                    matched_chars: None,
                    label: String::new(),
                    separator: true,
                    enabled: false,
                    hint: String::new(),
                    ..Default::default()
                },
                ContextMenuRow {
                    toggle: None,
                    swatches: None,
                    matched_chars: None,
                    label: tr.text(Text::MenuSplitRight).into(),
                    separator: false,
                    enabled: true,
                    hint: String::new(),
                    ..Default::default()
                },
                ContextMenuRow {
                    toggle: None,
                    swatches: None,
                    matched_chars: None,
                    label: tr.text(Text::MenuSplitDown).into(),
                    separator: false,
                    enabled: true,
                    hint: String::new(),
                    ..Default::default()
                },
                ContextMenuRow {
                    toggle: None,
                    swatches: None,
                    matched_chars: None,
                    label: tr.text(Text::MenuClosePane).into(),
                    separator: false,
                    enabled: true,
                    hint: String::new(),
                    ..Default::default()
                },
                ContextMenuRow {
                    toggle: None,
                    swatches: None,
                    matched_chars: None,
                    label: String::new(),
                    separator: true,
                    enabled: false,
                    hint: String::new(),
                    ..Default::default()
                },
                ContextMenuRow {
                    toggle: None,
                    swatches: None,
                    matched_chars: None,
                    label: tr.text(Text::MenuNewTab).into(),
                    separator: false,
                    enabled: true,
                    hint: String::new(),
                    ..Default::default()
                },
            ];
            let menu = ContextMenu {
                // Anchor at a fixed offset from the top-left chrome.
                // Keeps the resulting PNG deterministic regardless of
                // window dimensions (--cols / --rows from CLI).
                anchor: (pad + cw * 2.0, tab_h + pad + ch * 2.0),
                rows,
                highlight: 1,
                // Deterministic screenshot fixture stays unscrolled +
                // unclamped (the harness paints all 8 rows in their
                // natural height).
                scroll_offset: 0,
                panel_w_clamped: 0.0,
                panel_h_clamped: 0.0,
                a11y_label: None,
                status: None,
                picker_header_height: 0.0,
                picker_footer: None,
            };
            menu_surfaces = crate::overlays::menu_level_surfaces(
                &menu,
                theme,
                cfg.resolved_accent(theme),
                (cw, ch),
                1.0,
                &mut chrome::Colors::default(),
                format.is_srgb(),
            );
            menu_q.extend(menu_chrome_quads(
                &menu,
                theme,
                cfg.resolved_accent(theme),
                cw,
                ch,
                &mut chrome::Colors::default(),
            ));

            // Text areas — one TextBuffer per non-separator row.
            // Positioning mirrors the live renderer's menu block.
            let panel_w = context_menu_panel_width(&menu, cw);
            let row_h = crate::overlays::menu::row_height(ch);
            let sep_h = 8.0_f32;
            let (ax, ay) = menu.anchor;
            // Allocate buffers first (one per row, separators get an
            // empty placeholder so indices align with `menu.rows`).
            for row in &menu.rows {
                let mut buf = TextBuffer::new(&mut font_system, metrics);
                if !row.separator {
                    buf.set_metrics(metrics);
                    buf.set_size(Some(panel_w), Some(row_h));
                    buf.set_text(
                        &row.label,
                        &Attrs::new().family(Family::Name(&fam)),
                        Shaping::Advanced,
                        None,
                    );
                    buf.shape_until_scroll(&mut font_system, false);
                }
                menu_text_buffers.push(buf);
            }
            // Second pass: build TextAreas over the freshly-shaped buffers.
            // Every buffer was pushed above, so no push mutates
            // `menu_text_buffers` while `menu_areas` borrows from it.
            let mut row_y = ay;
            for (i, row) in menu.rows.iter().enumerate() {
                if row.separator {
                    row_y += sep_h;
                    continue;
                }
                let background = if i == menu.highlight && row.enabled {
                    color::over(
                        theme.background,
                        cfg.resolved_accent(theme),
                        0.18,
                        format.is_srgb(),
                    )
                } else {
                    theme.background
                };
                let fg = crate::overlays::menu_row_text_color(
                    &menu,
                    row,
                    theme,
                    background,
                    &mut chrome::Colors::default(),
                );
                menu_areas.push(TextArea {
                    buffer: &menu_text_buffers[i],
                    left: ax + 16.0,
                    top: row_y + 6.0,
                    scale: 1.0,
                    bounds: TextBounds {
                        left: ax as i32,
                        top: row_y as i32,
                        right: (ax + panel_w) as i32,
                        bottom: (row_y + row_h) as i32,
                    },
                    default_color: GColor::rgb(fg.r, fg.g, fg.b),
                    custom_glyphs: &[],
                });
                row_y += row_h;
            }
        }
        if scene == DebugScene::BellFlash {
            // The live frame washes the ringing pane's rect under the text;
            // the fixture's pane is the whole body below the tab bar.
            let alpha = bell_flash_alpha(theme, cfg, 1.0);
            if alpha > 0.0 {
                menu_q.push(rect(0.0, tab_h, wf, hf - tab_h, theme.foreground, alpha));
            }
        }
        if scene == DebugScene::Scrollbar {
            // A pane 200 of 400 history lines back, through the live
            // renderer's geometry and colours.
            let terminal = (pad, tab_h + pad, wf - 2.0 * pad, body_h);
            let bar = crate::scrollback::pane_scrollbar_geometry(
                terminal,
                1.0,
                cfg,
                rows as usize,
                400,
                200,
                false,
            );
            let colors = crate::scrollback::scrollbar_colors(theme, format.is_srgb());
            let (x, top, w, h) = bar.track_rect;
            let (ink, alpha) = colors.track(bar.state, bar.opaque);
            let (gap_top, gap_bottom) = bar
                .thumb_rect
                .map_or((top + h, top + h), |(_, y, _, th)| (y, y + th));
            for (from, to) in [(top, gap_top), (gap_bottom, top + h)] {
                if to > from {
                    menu_q.push(rect(x, from, w, to - from, ink, alpha));
                }
            }
            if let Some((x, y, w, h)) = bar.thumb_rect {
                let (ink, alpha) = colors.thumb(bar.state, bar.opaque);
                menu_q.push(rect(x, y, w, h, ink, alpha));
            }
        }
        menu_surfaces_pipe.upload(dev, [wf, hf], &menu_surfaces);
        menu_quads_pipe.upload(dev, [wf, hf], &menu_q);
        menu_text_renderer.prepare(
            dev,
            &mut font_system,
            &mut atlas,
            &vp,
            menu_areas,
            &mut swash,
        )?;

        // Route the clear through composed_bg_alpha so the screenshot honors
        // background-type, background-darkness, and cfg.background_opacity
        // the way the live window does. A hardcoded `a: 1.0` would turn
        // `kettle --screenshot --config /transparent.conf` into an opaque PNG.
        //
        // This target is ours end to end, so it clears premultiplied to match
        // what the pipelines drawing over it expect, and `unpremultiply_rgba8`
        // converts back to the straight alpha PNG stores before the pixels are
        // saved.
        let clear = surface_clear_color(
            theme.background,
            composed_bg_alpha(cfg),
            wgpu::CompositeAlphaMode::PreMultiplied,
        );
        let mut pixels = render_offscreen_rgba8(dev, format, w, h, clear, |pass| {
            quads.draw(pass);
            // Grid mode draws pane body text through the cell-locked pipeline
            // (the `grid_clips` scissor each pane); the `text_renderer` then
            // only carries the annotation chrome. Legacy mode left all pane
            // text in `text_renderer` and `grid_clips` is empty (no-op draw).
            // Same pass order as the live `Renderer::render_frame`: quads,
            // then glyphs.
            grid_glyphs.draw_in_window(
                pass,
                &grid_clips,
                [w, h],
                [0, 0, w.max(1), h.max(1)],
                false,
            );
            text_renderer.render(&atlas, &vp, pass)?;
            // Menu chrome + menu text, same pass order as the live
            // `Renderer::render_frame`. Cheap no-ops for the
            // `DebugScene::Default` path because both uploads are empty.
            menu_surfaces_pipe.draw_range(pass, 0..u32::MAX);
            menu_quads_pipe.draw(pass);
            menu_text_renderer.render(&atlas, &vp, pass)?;
            Ok(())
        })?;

        // The pass composited premultiplied; PNG stores straight alpha. Ask
        // the format which space the multiply happened in rather than assuming
        // the one this function currently picks — the two have to stay in
        // agreement, and a hardcoded answer would go quietly wrong if the
        // capture target ever stopped being sRGB.
        unpremultiply_rgba8(&mut pixels, format.is_srgb());

        let img = image::RgbaImage::from_raw(w, h, pixels)
            .ok_or_else(|| anyhow!("image buffer size mismatch"))?;
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        let output_format = image::ImageFormat::from_path(out)?;
        persist_offscreen_screenshot_with(out, |writer| {
            img.write_to(writer, output_format)
                .map_err(|e| anyhow!("write {}: {e}", out.display()))
        })?;
        Ok((cols, rows))
    }
}

/// Headless GPU validation. Builds the real wgpu pipelines (compiling the
/// WGSL on whatever backend the platform uses — Vulkan/Metal/DX12/GL) and
/// runs one offscreen render pass with no window. CI runs this on Linux,
/// macOS and Windows so the GPU stack is verified on every platform.
///
/// Returns `Ok(false)` when the host has no usable adapter at all (so CI on a
/// GPU-less box is informative, not flaky); `Ok(true)` on success.
pub fn offscreen_selftest() -> anyhow::Result<bool> {
    offscreen_selftest_with_config(&Config::default())
}

/// Config-aware self-test entry point for embedders and focused diagnostics.
/// [`offscreen_selftest`] supplies `Config::default()`; the repository's GPU
/// unit test passes a config derived from it, so the gate never depends on
/// developer configuration.
pub fn offscreen_selftest_with_config(cfg: &Config) -> anyhow::Result<bool> {
    pollster::block_on(async {
        let (_instance, adapter) = match resolve_headless_adapter(cfg, "offscreen_selftest").await {
            Ok(a) => a,
            Err(_) => return Ok(false),
        };
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("kettle-selftest"),
                required_limits: live_device_limits(adapter.limits()),
                ..Default::default()
            })
            .await
            .map_err(|e| anyhow!("device: {e:?}"))?;

        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        // Pipeline construction compiles our WGSL on the active backend —
        // this is the part that historically breaks per-platform.
        let mut quads = QuadPipeline::new(&device, format);
        let mut pane_outlines = OutlinePipeline::new(&device, format);
        let Some(mut imgs) = imgpipe::ImagePipeline::new(&device, format) else {
            return Err(anyhow!(
                "GPU graphics budget exhausted while creating offscreen image pipeline"
            ));
        };
        quads.upload(
            &device,
            &queue,
            [8.0, 8.0],
            &[QuadInstance {
                pos: [0.0, 0.0],
                size: [4.0, 4.0],
                color: [1.0, 0.0, 0.0, 1.0],
            }],
        );
        pane_outlines.upload(
            &device,
            &queue,
            [8.0, 8.0],
            &[pane_outline(
                (0.0, 0.0, 8.0, 8.0),
                Rgb::new(0, 255, 0),
                1.0,
                3.0,
                OUTLINE_BOTTOM_LEFT | OUTLINE_BOTTOM_RIGHT,
            )],
        );
        imgs.upload(&device, &queue, [8.0, 8.0], &[]);

        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("kettle-selftest-target"),
            size: wgpu::Extent3d {
                width: 8,
                height: 8,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
        let mut enc =
            device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("kettle-selftest-pass"),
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
            quads.draw(&mut pass);
            pane_outlines.draw(&mut pass);
            imgs.draw(&mut pass);
        }
        queue.submit(std::iter::once(enc.finish()));
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        Ok(true)
    })
}
