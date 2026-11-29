//! Rasterize native macOS SF Symbols into coverage masks for Chrome buttons.
#![cfg(target_os = "macos")]

use std::cell::RefCell;

use kettle_render::SymbolMask;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{class, msg_send, msg_send_id};
use objc2_app_kit::NSGraphicsContext;
use objc2_foundation::{MainThreadMarker, NSPoint, NSRect, NSSize, NSString};

const NS_COMPOSITING_OPERATION_SOURCE_OVER: usize = 2;
const MAX_CACHED_SYMBOLS: usize = 16;

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    static NSFontWeightMedium: f64;
    static NSDeviceRGBColorSpace: &'static NSString;
}

type SymbolCacheEntry = ((String, u32, u32), SymbolMask);

thread_local! {
    static SYMBOL_CACHE: RefCell<Vec<SymbolCacheEntry>> =
        const { RefCell::new(Vec::new()) };
}

/// Rasterize `name` (an SF Symbol name such as `"plus"` or `"chevron.down"`) at
/// `size_pt` logical points and `scale` backing scale on the main thread.
pub(crate) fn rasterize_titlebar_symbol(
    name: &str,
    size_pt: f32,
    scale: f32,
) -> Option<SymbolMask> {
    let _mtm = MainThreadMarker::new()?;
    rasterize_symbol_cached(name, size_pt, scale)
}

fn rasterize_symbol_cached(name: &str, size_pt: f32, scale: f32) -> Option<SymbolMask> {
    if name.is_empty()
        || !size_pt.is_finite()
        || size_pt <= 0.0
        || !scale.is_finite()
        || scale <= 0.0
    {
        return None;
    }
    let key = (
        name.to_owned(),
        (size_pt * 10.0).round() as u32,
        (scale * 100.0).round() as u32,
    );
    if let Some(hit) = SYMBOL_CACHE.with(|cache| {
        cache
            .borrow()
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, mask)| mask.clone())
    }) {
        return Some(hit);
    }
    let mask = rasterize_symbol_uncached(name, size_pt, scale)?;
    SYMBOL_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() >= MAX_CACHED_SYMBOLS {
            cache.clear();
        }
        cache.push((key, mask.clone()));
    });
    Some(mask)
}

fn rasterize_symbol_uncached(name: &str, size_pt: f32, scale: f32) -> Option<SymbolMask> {
    let scale = scale.max(1.0);
    let ns_name = NSString::from_str(name);
    // SAFETY: `imageWithSystemSymbolName:accessibilityDescription:` returns an
    // autoreleased template `NSImage` or `nil` if the symbol is unknown.
    let base: Option<Retained<AnyObject>> = unsafe {
        msg_send_id![
            class!(NSImage),
            imageWithSystemSymbolName: &*ns_name,
            accessibilityDescription: Option::<&NSString>::None
        ]
    };
    let base = base?;
    // SAFETY: `NSImageSymbolConfiguration` is an AppKit value class whose
    // factory method accepts finite point size and AppKit font weight.
    let cfg: Option<Retained<AnyObject>> = unsafe {
        msg_send_id![
            class!(NSImageSymbolConfiguration),
            configurationWithPointSize: f64::from(size_pt),
            weight: NSFontWeightMedium
        ]
    };
    let image = cfg
        .and_then(|cfg| {
            // SAFETY: valid symbol image + valid symbol configuration (`-[NSImage imageWithSymbolConfiguration:]`).
            let applied: Option<Retained<AnyObject>> =
                unsafe { msg_send_id![&*base, imageWithSymbolConfiguration: &*cfg] };
            applied
        })
        .unwrap_or(base);

    // SAFETY: `-[NSImage size]` returns the symbol's optical bounds in points.
    let img_size: NSSize = unsafe { msg_send![&*image, size] };
    if img_size.width <= 0.0 || img_size.height <= 0.0 {
        return None;
    }

    let width = ((img_size.width * f64::from(scale)).ceil().max(1.0) as u32).saturating_add(2);
    let height = ((img_size.height * f64::from(scale)).ceil().max(1.0) as u32).saturating_add(2);
    let bytes_per_row = usize::try_from(width).ok()?.checked_mul(4)?;
    let byte_len = bytes_per_row.checked_mul(usize::try_from(height).ok()?)?;

    // SAFETY: allocates an RGBA8 non-planar `NSBitmapImageRep` backed by a
    // framework-owned buffer matching `bytes_per_row * height`.
    let rep: Option<Retained<AnyObject>> = unsafe {
        let alloc = msg_send_id![class!(NSBitmapImageRep), alloc];
        msg_send_id![
            alloc,
            initWithBitmapDataPlanes: std::ptr::null_mut::<*mut u8>(),
            pixelsWide: width as isize,
            pixelsHigh: height as isize,
            bitsPerSample: 8isize,
            samplesPerPixel: 4isize,
            hasAlpha: true,
            isPlanar: false,
            colorSpaceName: NSDeviceRGBColorSpace,
            bytesPerRow: bytes_per_row as isize,
            bitsPerPixel: 32isize
        ]
    };
    let rep = rep?;
    let canvas_pt = NSSize::new(
        f64::from(width) / f64::from(scale),
        f64::from(height) / f64::from(scale),
    );
    // Setting the point size smaller than the pixel dimensions tells AppKit to
    // rasterize at `scale` backing density.
    // SAFETY: `rep` is a live `NSBitmapImageRep`.
    let _: () = unsafe { msg_send![&*rep, setSize: canvas_pt] };

    // SAFETY: `bitmapData` returns the mutable byte buffer (`byte_len` bytes).
    let data_ptr: *mut u8 = unsafe { msg_send![&*rep, bitmapData] };
    if data_ptr.is_null() {
        return None;
    }
    // SAFETY: buffer is owned by `rep` and has at least `byte_len` bytes.
    unsafe { std::ptr::write_bytes(data_ptr, 0, byte_len) };

    // SAFETY: creates a bitmap `NSGraphicsContext` targeting `rep`.
    let ctx: Option<Retained<NSGraphicsContext>> = unsafe {
        msg_send_id![
            class!(NSGraphicsContext),
            graphicsContextWithBitmapImageRep: &*rep
        ]
    };
    let ctx = ctx?;
    // SAFETY: class methods on `NSGraphicsContext` push/pop the thread's
    // graphics state stack around `setCurrentContext:`.
    unsafe {
        let _: () = msg_send![class!(NSGraphicsContext), saveGraphicsState];
        NSGraphicsContext::setCurrentContext(Some(&ctx));
    }

    let dst = NSRect::new(
        NSPoint::new(
            (canvas_pt.width - img_size.width) * 0.5,
            (canvas_pt.height - img_size.height) * 0.5,
        ),
        img_size,
    );
    let zero = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0));
    // SAFETY: `ctx` is current on this thread and `image` is a valid `NSImage`.
    let _: () = unsafe {
        msg_send![
            &*image,
            drawInRect: dst,
            fromRect: zero,
            operation: NS_COMPOSITING_OPERATION_SOURCE_OVER,
            fraction: 1.0f64
        ]
    };
    // SAFETY: flushes the current bitmap context before pixel readback.
    let _: () = unsafe { msg_send![&*ctx, flushGraphics] };
    // SAFETY: balances `+[NSGraphicsContext saveGraphicsState]` above.
    let _: () = unsafe { msg_send![class!(NSGraphicsContext), restoreGraphicsState] };

    // SAFETY: `bytesPerRow` and `bitmapData` belong to `rep` for its lifetime.
    let stride: isize = unsafe { msg_send![&*rep, bytesPerRow] };
    let stride = usize::try_from(stride).ok()?;
    // SAFETY: `bitmapData` belongs to `rep` for its lifetime and stays valid after `flushGraphics`.
    let read_ptr: *const u8 = unsafe { msg_send![&*rep, bitmapData] };
    if read_ptr.is_null() || stride < bytes_per_row {
        return None;
    }
    let mut alpha = Vec::with_capacity((width as usize) * (height as usize));
    for y in 0..height as usize {
        // SAFETY: `y < height` and `stride >= width * 4`.
        let row =
            unsafe { std::slice::from_raw_parts(read_ptr.add(y * stride), width as usize * 4) };
        for x in 0..width as usize {
            alpha.push(row[x * 4 + 3]);
        }
    }
    // Thin diagonal SF Symbols (e.g. 1x `chevron.down`) can peak below full
    // coverage; stretch peak stroke alpha to 255 so ink contrast matches `+`.
    if let Some(max_alpha) = alpha.iter().copied().max()
        && (96..255).contains(&max_alpha)
    {
        let max_u32 = u32::from(max_alpha);
        for a in &mut alpha {
            *a = ((u32::from(*a) * 255 + max_u32 / 2) / max_u32).min(255) as u8;
        }
    }
    Some(SymbolMask {
        width,
        height,
        alpha,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row_span(mask: &SymbolMask, y: u32) -> Option<(u32, u32)> {
        let row = &mask.alpha[(y * mask.width) as usize..((y + 1) * mask.width) as usize];
        let first = row.iter().position(|&a| a >= 64)?;
        let last = row.iter().rposition(|&a| a >= 64)?;
        Some((first as u32, last as u32 + 1))
    }

    #[test]
    fn plus_and_chevron_symbols_rasterize_with_expected_geometry() {
        for scale in [1.0_f32, 2.0] {
            let plus = rasterize_symbol_uncached("plus", 13.0, scale).expect("plus symbol");
            assert!(plus.width >= 10 && plus.height >= 10);
            assert_eq!(plus.alpha.iter().copied().max(), Some(255));

            let chevron = rasterize_symbol_uncached("chevron.down", 10.5, scale)
                .expect("chevron.down symbol");
            assert!(chevron.width >= 8 && chevron.height >= 4);
            assert_eq!(chevron.alpha.iter().copied().max(), Some(255));

            // Verify downward orientation: top half spans wider than the bottom tip.
            let active_rows: Vec<u32> = (0..chevron.height)
                .filter(|&y| row_span(&chevron, y).is_some())
                .collect();
            assert!(active_rows.len() >= 3);
            let top_span = row_span(&chevron, active_rows[0]).unwrap();
            let bot_span = row_span(&chevron, *active_rows.last().unwrap()).unwrap();
            assert!(
                (top_span.1 - top_span.0) > (bot_span.1 - bot_span.0),
                "chevron.down at @{scale}x appears inverted: top={top_span:?} bot={bot_span:?}"
            );
        }
        assert!(rasterize_symbol_uncached("kettle.nonexistent.symbol.id", 13.0, 2.0).is_none());
    }
}
