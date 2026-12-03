//! Render `tab-peek-0ms.png`, `tab-peek-128ms.png`, and `tab-peek-255ms.png`
//! comparing macOS titlebar tabs and Linux GNOME two-row header tabs across the
//! 0-255 ms modifier-hold fade progression.

use std::path::PathBuf;

use kettle_config::{Config, Theme};
use kettle_render::{
    TabActivity, TabBar, TabPeekBadge, TabSeg, WindowControl, WindowControlButton,
    horizontal_tab_content_layout, render_tab_bar_preview_to_png, tab_peek_badge_rect,
};

fn build_strip(
    in_titlebar: bool,
    linux_header: bool,
    scale: f32,
    width: f32,
    alpha: f32,
) -> TabBar {
    let mut bar = TabBar::hidden();
    bar.in_titlebar = in_titlebar;
    bar.linux_header = linux_header;
    bar.band = (
        0.0,
        0.0,
        width,
        if linux_header {
            84.0 * scale
        } else {
            38.0 * scale
        },
    );
    bar.height = bar.band.3;
    bar.header_height = if linux_header { 46.0 * scale } else { 0.0 };

    let tab_y = if linux_header { 46.0 * scale } else { 0.0 };
    let tab_h = 38.0 * scale;
    let lead = if in_titlebar && !linux_header {
        78.0 * scale
    } else {
        8.0 * scale
    };
    let trail = if linux_header {
        8.0 * scale
    } else {
        76.0 * scale
    };
    let usable = (width - lead - trail).max(240.0 * scale);
    let tab_w = usable / 3.0;
    let cell_w = 8.0 * scale;
    let cell = (cell_w, 16.0 * scale);

    if linux_header {
        bar.new_tab = (8.0 * scale, 6.0 * scale, 34.0 * scale, 34.0 * scale);
        bar.search = (
            width - 178.0 * scale,
            6.0 * scale,
            34.0 * scale,
            34.0 * scale,
        );
        bar.new_tab_menu = (
            width - 140.0 * scale,
            6.0 * scale,
            34.0 * scale,
            34.0 * scale,
        );
        bar.window_controls = vec![
            WindowControlButton {
                action: WindowControl::Minimize,
                label: String::new(),
                rect: (
                    width - 102.0 * scale,
                    6.0 * scale,
                    34.0 * scale,
                    34.0 * scale,
                ),
                hovered: false,
                pressed: false,
            },
            WindowControlButton {
                action: WindowControl::Maximize,
                label: String::new(),
                rect: (
                    width - 68.0 * scale,
                    6.0 * scale,
                    34.0 * scale,
                    34.0 * scale,
                ),
                hovered: false,
                pressed: false,
            },
            WindowControlButton {
                action: WindowControl::Close,
                label: String::new(),
                rect: (
                    width - 34.0 * scale,
                    6.0 * scale,
                    34.0 * scale,
                    34.0 * scale,
                ),
                hovered: false,
                pressed: false,
            },
        ];
    } else {
        bar.new_tab = (width - 68.0 * scale, 0.0, 32.0 * scale, tab_h);
        bar.new_tab_menu = (width - 36.0 * scale, 0.0, 28.0 * scale, tab_h);
    }

    let specs = [
        ("~/Repos/kettle/src", true, TabActivity::Normal),
        (
            "long-workspace-build-session-monitor-output",
            false,
            TabActivity::Normal,
        ),
        ("server logs", false, TabActivity::Bell),
    ];

    for (idx, (title, active, activity)) in specs.iter().enumerate() {
        let rect = (lead + idx as f32 * tab_w, tab_y, tab_w, tab_h);
        let content = horizontal_tab_content_layout(
            rect,
            true,
            true,
            if matches!(activity, TabActivity::Normal) {
                0.0
            } else {
                12.0 * scale
            },
            title,
            None,
            cell_w,
        );
        bar.segments.push(TabSeg {
            idx,
            rect,
            title_rect: content.title,
            hint: None,
            close: content.close,
            title: (*title).to_string(),
            path: None,
            active: *active,
            activity: *activity,
        });
        if alpha > 0.0 {
            let label = (idx + 1).to_string();
            if let Some(badge_rect) = tab_peek_badge_rect(rect, true, &label, cell, scale) {
                bar.peek_badges.push(TabPeekBadge {
                    idx,
                    rect: badge_rect,
                    label,
                    alpha,
                });
            }
        }
    }
    bar
}

fn main() -> anyhow::Result<()> {
    let out_dir = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .ok_or_else(|| anyhow::anyhow!("usage: render_tab_peek_frames <out_dir>"))?;
    std::fs::create_dir_all(&out_dir)?;

    let cfg = Config {
        theme: Theme::by_name("TokyoNight Night"),
        ..Default::default()
    };
    let scale = 2.0_f32;
    let width = 1440_u32;
    let wf = width as f32;

    for (ms, alpha) in [(0_u64, 0.0_f32), (128, 128.0 / 255.0), (255, 1.0)] {
        let mac_path = out_dir.join(format!("_mac-{ms}ms.png"));
        let linux_path = out_dir.join(format!("_linux-{ms}ms.png"));
        let mac_bar = build_strip(true, false, scale, wf, alpha);
        let linux_bar = build_strip(true, true, scale, wf, alpha);

        render_tab_bar_preview_to_png(&cfg, &mac_bar, true, width, 120, scale, &mac_path)?;
        render_tab_bar_preview_to_png(&cfg, &linux_bar, true, width, 210, scale, &linux_path)?;

        let mac_img = image::open(&mac_path)?.to_rgba8();
        let linux_img = image::open(&linux_path)?.to_rgba8();
        let gap = 12_u32;
        let mut combined = image::RgbaImage::from_pixel(
            width,
            mac_img.height() + gap + linux_img.height(),
            image::Rgba([18, 19, 26, 255]),
        );
        image::imageops::overlay(&mut combined, &mac_img, 0, 0);
        image::imageops::overlay(
            &mut combined,
            &linux_img,
            0,
            i64::from(mac_img.height() + gap),
        );
        combined.save(out_dir.join(format!("tab-peek-{ms}ms.png")))?;
        let _ = std::fs::remove_file(&mac_path);
        let _ = std::fs::remove_file(&linux_path);
    }

    Ok(())
}
