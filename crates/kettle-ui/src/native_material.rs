//! Native window material behind Kettle's transparent render surface.

use std::sync::Arc;
use winit::window::Window;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum BackdropStatus {
    Disabled,
    Active,
    Unavailable,
}

#[cfg(any(target_os = "windows", test))]
fn blend_channel(source: u8, target: u8, source_percent: u16) -> u8 {
    let source_percent = source_percent.min(100);
    let target_percent = 100 - source_percent;
    ((u16::from(source) * source_percent + u16::from(target) * target_percent + 50) / 100) as u8
}

#[cfg(any(target_os = "windows", test))]
fn caption_colors(theme: &kettle_config::Theme) -> (kettle_config::Rgb, kettle_config::Rgb) {
    let surface = kettle_config::Rgb::new(
        blend_channel(theme.foreground.r, theme.background.r, 6),
        blend_channel(theme.foreground.g, theme.background.g, 6),
        blend_channel(theme.foreground.b, theme.background.b, 6),
    );
    let foreground = if contrast_ratio(theme.foreground, surface) >= 4.5 {
        theme.foreground
    } else {
        let black = kettle_config::Rgb::new(0, 0, 0);
        let white = kettle_config::Rgb::new(255, 255, 255);
        if contrast_ratio(white, surface) >= contrast_ratio(black, surface) {
            white
        } else {
            black
        }
    };
    (surface, foreground)
}

#[cfg(any(target_os = "windows", test))]
fn contrast_ratio(a: kettle_config::Rgb, b: kettle_config::Rgb) -> f64 {
    fn luminance(color: kettle_config::Rgb) -> f64 {
        let channel = |value: u8| {
            let value = f64::from(value) / 255.0;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(color.r) + 0.7152 * channel(color.g) + 0.0722 * channel(color.b)
    }
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct MacosMaterialPolicy {
    effect_visible: bool,
    window_opaque: bool,
}

#[cfg(any(target_os = "macos", test))]
fn macos_material_policy(
    window_blur: bool,
    alpha_surface_required: bool,
    reduce_transparency: bool,
) -> MacosMaterialPolicy {
    let translucent = !reduce_transparency && alpha_surface_required;
    let effect_visible = window_blur && translucent;
    MacosMaterialPolicy {
        effect_visible,
        window_opaque: !translucent,
    }
}

#[cfg(any(target_os = "macos", test))]
fn macos_backdrop_status(
    window_blur: bool,
    policy: MacosMaterialPolicy,
    blur_allowed: bool,
) -> BackdropStatus {
    if window_blur && policy.effect_visible && blur_allowed {
        BackdropStatus::Active
    } else {
        // Reduce Transparency deliberately replaces material with an opaque
        // surface, while borderless windows deliberately retain sharp alpha.
        // Neither is a compositor failure, so Settings does not call blur
        // unavailable for either.
        BackdropStatus::Disabled
    }
}

#[cfg(any(target_os = "macos", test))]
fn macos_native_blur_allowed(borderless: bool) -> bool {
    // Preserve the documented sharp-alpha fallback for borderless windows.
    !borderless
}

/// What Settings shows for Window blur. It calls blur unavailable only on a
/// settled "no". The status comes from the last sync, and a Wayland probe
/// may since have found blur, so a found answer overrides it. While the
/// probe still runs or waits to retry, the answer is pending: Settings shows
/// neither On nor Unavailable, so it never shows one and then the other.
/// `wayland` is the probe's answer, `None` where nothing probes (X11,
/// Windows), whose status is already settled.
fn blur_state_for(
    status: BackdropStatus,
    wayland: Option<BlurAnswer>,
) -> crate::settings::BlurState {
    use crate::settings::BlurState;
    if status != BackdropStatus::Unavailable {
        return BlurState::Available;
    }
    match wayland {
        None | Some(BlurAnswer::No) => BlurState::Unavailable,
        Some(BlurAnswer::Yes) => BlurState::Available,
        Some(BlurAnswer::Pending) => BlurState::Checking,
    }
}

/// A Wayland blur probe's answer so far.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
enum BlurAnswer {
    /// Not asked yet, asking, or waiting to retry after a busy probe slot.
    Pending,
    No,
    Yes,
}

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Default)]
struct BlurDiscovery(Arc<std::sync::Mutex<(u64, u8)>>);

#[cfg(any(target_os = "linux", test))]
impl BlurDiscovery {
    fn supported(&self) -> bool {
        self.0.lock().is_ok_and(|state| state.1 == 3)
    }

    /// The probe's answer so far. Only meaningful on Wayland, where
    /// discovery probes; X11 never does. A poisoned lock reads as "no".
    fn answer(&self) -> BlurAnswer {
        match self.0.lock().map(|state| state.1) {
            Ok(3) => BlurAnswer::Yes,
            Ok(0 | 1) => BlurAnswer::Pending,
            _ => BlurAnswer::No,
        }
    }

    fn reset(&self) {
        if let Ok(mut state) = self.0.lock() {
            state.0 = state.0.wrapping_add(1);
            state.1 = 0;
        }
    }

    fn request(
        &self,
        enabled: bool,
        source: impl FnOnce() -> bool + Send + 'static,
        timeout: std::time::Duration,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) {
        if !enabled {
            return;
        }
        let epoch = {
            let Ok(mut state) = self.0.lock() else { return };
            if state.1 != 0 {
                return;
            }
            state.1 = 1;
            state.0
        };
        let state = self.0.clone();
        let started = std::thread::Builder::new()
            .name("kettle-blur-deadline".into())
            .spawn(move || {
                let supported = bounded_blur_probe(source, timeout);
                if let Ok(mut state) = state.lock()
                    && state.0 == epoch
                {
                    state.1 = match supported {
                        Some(true) => 3,
                        Some(false) => 2,
                        None => 0,
                    };
                }
                wake();
            });
        if started.is_err()
            && let Ok(mut state) = self.0.lock()
            && state.0 == epoch
        {
            state.1 = 2;
        }
    }
}

#[cfg(any(target_os = "linux", test))]
fn bounded_blur_probe(
    source: impl FnOnce() -> bool + Send + 'static,
    timeout: std::time::Duration,
) -> Option<bool> {
    static SLOT: (std::sync::Mutex<bool>, std::sync::Condvar) =
        (std::sync::Mutex::new(false), std::sync::Condvar::new());
    let Ok(running) = SLOT.0.lock() else {
        return Some(false);
    };
    let Ok((mut running, _)) = SLOT
        .1
        .wait_timeout_while(running, timeout, |running| *running)
    else {
        return Some(false);
    };
    if *running {
        // Another epoch may still own a timed-out worker. Retry at a bounded
        // cadence instead of caching "unsupported" or spinning the UI wake.
        return None;
    }
    *running = true;
    drop(running);
    struct ProbeSlot;
    impl Drop for ProbeSlot {
        fn drop(&mut self) {
            if let Ok(mut running) = SLOT.0.lock() {
                *running = false;
                SLOT.1.notify_all();
            }
        }
    }
    let slot = ProbeSlot;
    let (answer, result) = std::sync::mpsc::sync_channel(1);
    let started = std::thread::Builder::new()
        .name("kettle-blur-registry".into())
        .spawn(move || {
            let _slot = slot;
            let _ = answer.send(source());
        });
    Some(started.is_ok() && result.recv_timeout(timeout).unwrap_or(false))
}

pub(crate) struct NativeMaterial {
    last_blur: std::cell::Cell<Option<bool>>,
    status: std::cell::Cell<BackdropStatus>,
    #[cfg(not(target_os = "macos"))]
    reported_unavailable: std::cell::Cell<bool>,
    #[cfg(target_os = "macos")]
    native_blur_allowed: bool,
    #[cfg(target_os = "macos")]
    last_reduce_transparency: std::cell::Cell<Option<bool>>,
    #[cfg(target_os = "macos")]
    last_background: std::cell::Cell<Option<kettle_config::Rgb>>,
    #[cfg(target_os = "macos")]
    alpha_surface_required: bool,
    #[cfg(target_os = "macos")]
    checked_at: std::cell::Cell<std::time::Instant>,
    #[cfg(target_os = "macos")]
    accessibility_display_dirty: Arc<std::sync::atomic::AtomicBool>,
    #[cfg(target_os = "macos")]
    notification_center: Option<objc2::rc::Retained<objc2_foundation::NSNotificationCenter>>,
    #[cfg(target_os = "macos")]
    notification_observer: Option<objc2::rc::Retained<objc2_foundation::NSObject>>,
    #[cfg(target_os = "windows")]
    last_caption: std::cell::Cell<Option<(kettle_config::Rgb, kettle_config::Rgb)>>,
    #[cfg(target_os = "linux")]
    linux_wayland: bool,
    #[cfg(target_os = "linux")]
    blur_discovery: BlurDiscovery,
    #[cfg(target_os = "linux")]
    blur_wake: Arc<dyn Fn() + Send + Sync>,
}

impl NativeMaterial {
    pub(crate) fn install(
        window: &Arc<Window>,
        config: &kettle_config::Config,
        proxy: winit::event_loop::EventLoopProxy<crate::app::UserEvent>,
    ) -> Self {
        #[cfg(not(target_os = "linux"))]
        let _ = proxy;
        #[cfg(target_os = "macos")]
        {
            // The window and wgpu surface choose their transparency at creation.
            // Keep the native titlebar on that same decision until a new window
            // is opened, even if a live config reload changes opacity later.
            let alpha_surface_required = kettle_render::window_requires_alpha_surface(config);
            let (notification_center, notification_observer, accessibility_display_dirty) =
                observe_macos_accessibility_display(window);
            let material = Self {
                last_blur: std::cell::Cell::new(None),
                status: std::cell::Cell::new(BackdropStatus::Disabled),
                native_blur_allowed: macos_native_blur_allowed(config.borderless),
                last_reduce_transparency: std::cell::Cell::new(None),
                last_background: std::cell::Cell::new(None),
                alpha_surface_required,
                checked_at: std::cell::Cell::new(
                    std::time::Instant::now() - std::time::Duration::from_secs(1),
                ),
                accessibility_display_dirty,
                notification_center,
                notification_observer,
            };
            material.sync(window, config);
            material
        }
        #[cfg(not(target_os = "macos"))]
        {
            let material = Self {
                last_blur: std::cell::Cell::new(None),
                status: std::cell::Cell::new(BackdropStatus::Disabled),
                reported_unavailable: std::cell::Cell::new(false),
                #[cfg(target_os = "windows")]
                last_caption: std::cell::Cell::new(None),
                #[cfg(target_os = "linux")]
                linux_wayland: linux_is_wayland(window),
                #[cfg(target_os = "linux")]
                blur_discovery: {
                    static DISCOVERY: std::sync::OnceLock<BlurDiscovery> =
                        std::sync::OnceLock::new();
                    DISCOVERY.get_or_init(BlurDiscovery::default).clone()
                },
                #[cfg(target_os = "linux")]
                blur_wake: Arc::new(move || {
                    let _ = proxy.send_event(crate::app::UserEvent::BlurDiscovered);
                }),
            };
            material.sync(window, config);
            material
        }
    }

    pub(crate) fn sync(&self, window: &Window, config: &kettle_config::Config) {
        #[cfg(target_os = "macos")]
        self.sync_macos(window, config);

        #[cfg(target_os = "windows")]
        {
            let caption = caption_colors(&config.theme);
            if self.last_blur.get() != Some(config.window_blur)
                || self.last_caption.get() != Some(caption)
            {
                self.last_blur.set(Some(config.window_blur));
                self.last_caption.set(Some(caption));
                let active = sync_windows_backdrop(window, config.window_blur, caption);
                self.set_status(
                    config.window_blur,
                    if active {
                        BackdropStatus::Active
                    } else {
                        BackdropStatus::Unavailable
                    },
                );
            }
        }

        #[cfg(target_os = "linux")]
        {
            let changed =
                self.last_blur.replace(Some(config.window_blur)) != Some(config.window_blur);
            if changed && !config.window_blur {
                self.blur_discovery.reset();
            }
            self.blur_discovery.request(
                config.window_blur && self.linux_wayland,
                probe_wayland_kwin_blur,
                std::time::Duration::from_millis(500),
                self.blur_wake.clone(),
            );
            let active = config.window_blur
                && linux_blur_policy(self.linux_wayland, self.blur_discovery.supported());
            if changed || (self.status.get() == BackdropStatus::Active) != active {
                window.set_blur(active);
                self.set_status(
                    config.window_blur,
                    if active {
                        BackdropStatus::Active
                    } else {
                        BackdropStatus::Unavailable
                    },
                );
            }
        }

        #[cfg(any(target_os = "freebsd", target_os = "openbsd"))]
        if self.last_blur.replace(Some(config.window_blur)) != Some(config.window_blur) {
            window.set_blur(config.window_blur);
            self.set_status(config.window_blur, BackdropStatus::Active);
        }

        #[cfg(not(any(
            target_os = "macos",
            target_os = "windows",
            target_os = "linux",
            target_os = "freebsd",
            target_os = "openbsd"
        )))]
        let _ = (window, config);
    }

    #[cfg(not(target_os = "macos"))]
    fn set_status(&self, enabled: bool, enabled_status: BackdropStatus) {
        let status = if enabled {
            enabled_status
        } else {
            BackdropStatus::Disabled
        };
        self.status.set(status);
        if status == BackdropStatus::Unavailable && !self.reported_unavailable.replace(true) {
            // Missing blur leaves the configured opacity alone, as blur off
            // does, so GNOME and X11 still show the transparency a user set.
            // Kettle's own Linux default (99%) is what keeps text readable.
            log::warn!("native window backdrop is unavailable; continuing without native blur");
        }
    }

    /// Whether the window system draws this window opaque whatever its
    /// pixels' alpha, so no desktop shows behind it: on macOS under Reduce
    /// Transparency, or when the window was opened without an alpha surface.
    pub(crate) fn window_opaque(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            macos_material_policy(
                false,
                self.alpha_surface_required,
                self.last_reduce_transparency.get().unwrap_or(false),
            )
            .window_opaque
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    /// Whether this window asked for blur that the window system cannot
    /// give (GNOME and X11 on Linux, Windows without its backdrop), or is
    /// still asking a Wayland compositor.
    pub(crate) fn blur_state(&self) -> crate::settings::BlurState {
        #[cfg(target_os = "linux")]
        let wayland = self.linux_wayland.then(|| self.blur_discovery.answer());
        #[cfg(not(target_os = "linux"))]
        let wayland = None;
        blur_state_for(self.status.get(), wayland)
    }

    #[cfg(target_os = "macos")]
    fn sync_macos(&self, window: &Window, config: &kettle_config::Config) {
        let Some(main_thread) = objc2_foundation::MainThreadMarker::new() else {
            return;
        };
        let now = std::time::Instant::now();
        let accessibility_changed = self
            .accessibility_display_dirty
            .swap(false, std::sync::atomic::Ordering::AcqRel);
        let due =
            now.duration_since(self.checked_at.get()) >= std::time::Duration::from_millis(500);
        let blur_changed = self.last_blur.get() != Some(config.window_blur);
        let background_changed = self.last_background.get() != Some(config.theme.background);
        if !accessibility_changed && !due && !blur_changed && !background_changed {
            return;
        }
        self.checked_at.set(now);
        let reduce = macos_reduce_transparency(&main_thread);
        if !blur_changed
            && !background_changed
            && self.last_reduce_transparency.get() == Some(reduce)
        {
            return;
        }
        self.last_blur.set(Some(config.window_blur));
        self.last_background.set(Some(config.theme.background));
        self.last_reduce_transparency.set(Some(reduce));
        let policy = macos_material_policy(config.window_blur, self.alpha_surface_required, reduce);
        // Frame subviews can remove AppKit's light caption on macOS 27.
        // Winit applies blur to the window without changing that hierarchy.
        window.set_blur(policy.effect_visible && self.native_blur_allowed);
        sync_macos_window_background(
            window,
            config.theme.background,
            policy.window_opaque,
            config.theme.is_dark(),
            &main_thread,
        );
        self.status.set(macos_backdrop_status(
            config.window_blur,
            policy,
            self.native_blur_allowed,
        ));
        window.request_redraw();
    }
}

#[cfg(target_os = "macos")]
impl Drop for NativeMaterial {
    fn drop(&mut self) {
        if let (Some(center), Some(observer)) =
            (&self.notification_center, &self.notification_observer)
        {
            // SAFETY: both objects are retained by this material and AppKit's
            // notification API permits removing an observer more than once.
            unsafe { center.removeObserver(observer) };
        }
    }
}

#[cfg(target_os = "macos")]
fn observe_macos_accessibility_display(
    window: &Arc<Window>,
) -> (
    Option<objc2::rc::Retained<objc2_foundation::NSNotificationCenter>>,
    Option<objc2::rc::Retained<objc2_foundation::NSObject>>,
    Arc<std::sync::atomic::AtomicBool>,
) {
    use block2::RcBlock;
    use objc2_app_kit::{NSWorkspace, NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification};
    use objc2_foundation::NSNotification;
    use std::ptr::NonNull;

    let dirty = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let Some(_main_thread) = objc2_foundation::MainThreadMarker::new() else {
        return (None, None, dirty);
    };
    let dirty_for_observer = dirty.clone();
    let weak_window = Arc::downgrade(window);
    // SAFETY: The MainThreadMarker above proves this AppKit singleton is accessed on the main
    // thread.
    let workspace = unsafe { NSWorkspace::sharedWorkspace() };
    // SAFETY: workspace is retained and its notification center is queried on the main thread.
    let center = unsafe { workspace.notificationCenter() };
    let block = RcBlock::new(move |_notification: NonNull<NSNotification>| {
        dirty_for_observer.store(true, std::sync::atomic::Ordering::Release);
        if let Some(window) = weak_window.upgrade() {
            window.request_redraw();
        }
    });
    // SAFETY: registration runs on AppKit's main thread. Passing no operation
    // queue delivers the workspace notification on its posting thread, and the
    // retained token is removed before `NativeMaterial` is dropped.
    let observer = unsafe {
        center.addObserverForName_object_queue_usingBlock(
            Some(NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification),
            None,
            None,
            &block,
        )
    };
    (Some(center), Some(observer), dirty)
}

#[cfg(target_os = "macos")]
fn macos_reduce_transparency(_main_thread: &objc2_foundation::MainThreadMarker) -> bool {
    use objc2_app_kit::NSWorkspace;
    // SAFETY: The supplied MainThreadMarker proves these AppKit queries run on the main thread.
    unsafe { NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceTransparency() }
}

#[cfg(any(target_os = "macos", test))]
fn macos_appearance_name(theme_is_dark: bool) -> &'static str {
    if theme_is_dark {
        "NSAppearanceNameDarkAqua"
    } else {
        "NSAppearanceNameAqua"
    }
}

#[cfg(target_os = "macos")]
fn sync_macos_window_background(
    window: &Window,
    color: kettle_config::Rgb,
    opaque: bool,
    theme_is_dark: bool,
    _main_thread: &objc2_foundation::MainThreadMarker,
) {
    use objc2_app_kit::{NSAppearanceCustomization, NSColor, NSView};
    use winit::raw_window_handle::{HasWindowHandle as _, RawWindowHandle};

    let Ok(handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return;
    };
    // SAFETY: The borrowed winit window keeps its AppKit NSView alive; the caller holds a
    // MainThreadMarker.
    let view: &NSView = unsafe { &*appkit.ns_view.as_ptr().cast::<NSView>() };
    let Some(ns_window) = view.window() else {
        return;
    };
    // SAFETY: The color components are in 0..=1 and this call runs on the AppKit main thread.
    let background = unsafe {
        NSColor::colorWithSRGBRed_green_blue_alpha(
            f64::from(color.r) / 255.0,
            f64::from(color.g) / 255.0,
            f64::from(color.b) / 255.0,
            if opaque { 1.0 } else { 0.0 },
        )
    };
    let name = objc2_foundation::NSString::from_str(macos_appearance_name(theme_is_dark));
    let appearance = objc2_app_kit::NSAppearance::appearanceNamed(&name);
    // SAFETY: The borrowed window and appearance are live on the AppKit main thread.
    unsafe { ns_window.setAppearance(appearance.as_deref()) };
    ns_window.setOpaque(opaque);
    ns_window.setBackgroundColor(Some(&background));
    // Full-size content owns the titlebar pixels; material sync must preserve it.
    let fullsize = ns_window
        .styleMask()
        .contains(objc2_app_kit::NSWindowStyleMask::FullSizeContentView);
    ns_window.setTitlebarAppearsTransparent(fullsize);
}

#[cfg(target_os = "windows")]
fn sync_windows_backdrop(
    window: &Window,
    enabled: bool,
    caption: (kettle_config::Rgb, kettle_config::Rgb),
) -> bool {
    use windows::Win32::Graphics::Dwm::{
        DWMSBT_MAINWINDOW, DWMSBT_NONE, DWMSBT_TRANSIENTWINDOW, DWMWA_CAPTION_COLOR,
        DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
        DwmSetWindowAttribute,
    };
    use winit::raw_window_handle::{HasWindowHandle as _, RawWindowHandle};

    let Ok(handle) = window.window_handle() else {
        return false;
    };
    let RawWindowHandle::Win32(win32) = handle.as_raw() else {
        return false;
    };
    let hwnd = windows::Win32::Foundation::HWND(win32.hwnd.get() as *mut core::ffi::c_void);
    let mut backdrop_applied = false;
    if enabled {
        // Prefer Acrylic for translucent terminal chrome; fall back to Mica
        // when the desktop build or policy declines Acrylic.
        for (value, label) in [
            (DWMSBT_TRANSIENTWINDOW, "acrylic"),
            (DWMSBT_MAINWINDOW, "mica"),
        ] {
            // SAFETY: hwnd comes from the borrowed window; value has the exact type and size
            // for DWMWA_SYSTEMBACKDROP_TYPE.
            match unsafe {
                DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_SYSTEMBACKDROP_TYPE,
                    (&raw const value).cast(),
                    std::mem::size_of_val(&value) as u32,
                )
            } {
                Ok(()) => {
                    backdrop_applied = true;
                    break;
                }
                Err(error) => {
                    log::debug!("native window {label} backdrop unavailable: {error}");
                }
            }
        }
    } else {
        let value = DWMSBT_NONE;
        // SAFETY: hwnd comes from the borrowed window; value has the exact type and size.
        if let Err(error) = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                (&raw const value).cast(),
                std::mem::size_of_val(&value) as u32,
            )
        } {
            log::debug!("native window backdrop clear unavailable: {error}");
        }
    }
    let dark_mode: u32 = u32::from(windows_caption_is_dark(caption.0));
    for (attribute, value, name) in [
        (
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            dark_mode,
            "immersive dark mode",
        ),
        (DWMWA_CAPTION_COLOR, colorref(caption.0), "caption"),
        (DWMWA_TEXT_COLOR, colorref(caption.1), "caption text"),
    ] {
        // SAFETY: hwnd belongs to the borrowed window; value is a live 4-byte DWORD/BOOL/COLORREF
        // of the requested size.
        if let Err(error) = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                attribute,
                (&raw const value).cast(),
                std::mem::size_of_val(&value) as u32,
            )
        } {
            log::debug!("native {name} attribute unavailable: {error}");
        }
    }
    !enabled || backdrop_applied
}

#[cfg(any(target_os = "windows", test))]
fn windows_caption_is_dark(color: kettle_config::Rgb) -> bool {
    contrast_ratio(kettle_config::Rgb::new(255, 255, 255), color)
        > contrast_ratio(kettle_config::Rgb::new(0, 0, 0), color)
}

#[cfg(any(target_os = "windows", test))]
fn colorref(color: kettle_config::Rgb) -> u32 {
    u32::from(color.r) | (u32::from(color.g) << 8) | (u32::from(color.b) << 16)
}

#[cfg(any(target_os = "linux", test))]
fn linux_blur_policy(is_wayland: bool, kwin_blur_advertised: bool) -> bool {
    is_wayland && kwin_blur_advertised
}

#[cfg(target_os = "linux")]
fn linux_is_wayland(window: &Window) -> bool {
    use winit::raw_window_handle::{HasWindowHandle as _, RawWindowHandle};

    window
        .window_handle()
        .is_ok_and(|handle| matches!(handle.as_raw(), RawWindowHandle::Wayland(_)))
}

#[cfg(target_os = "linux")]
fn probe_wayland_kwin_blur() -> bool {
    use std::os::fd::{AsFd as _, AsRawFd as _};
    use wayland_client::{
        Connection, Dispatch, QueueHandle,
        protocol::{wl_callback, wl_registry},
    };

    #[derive(Default)]
    struct RegistryProbe {
        supported: bool,
        done: bool,
    }
    impl Dispatch<wl_registry::WlRegistry, ()> for RegistryProbe {
        fn event(
            state: &mut Self,
            _: &wl_registry::WlRegistry,
            event: wl_registry::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let wl_registry::Event::Global { interface, .. } = event
                && interface == "org_kde_kwin_blur_manager"
            {
                state.supported = true;
            }
        }
    }
    impl Dispatch<wl_callback::WlCallback, ()> for RegistryProbe {
        fn event(
            state: &mut Self,
            _: &wl_callback::WlCallback,
            _: wl_callback::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            state.done = true;
        }
    }

    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
    // A private probe must not consume WAYLAND_SOCKET or mutate the process environment.
    let Some(display) = std::env::var_os("WAYLAND_DISPLAY").map(std::path::PathBuf::from) else {
        return false;
    };
    let path = if display.is_absolute() {
        display
    } else {
        let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from)
        else {
            return false;
        };
        if !runtime.is_absolute() {
            return false;
        }
        runtime.join(display)
    };
    let Ok(socket) = std::os::unix::net::UnixStream::connect(path) else {
        return false;
    };
    let Ok(connection) = Connection::from_socket(socket) else {
        return false;
    };
    let mut queue = connection.new_event_queue::<RegistryProbe>();
    let handle = queue.handle();
    let _registry = connection.display().get_registry(&handle, ());
    let _sync = connection.display().sync(&handle, ());
    let mut state = RegistryProbe::default();
    loop {
        if std::time::Instant::now() >= deadline || queue.dispatch_pending(&mut state).is_err() {
            return false;
        }
        if state.done {
            return state.supported;
        }
        if connection.flush().is_err() {
            return false;
        }
        let Some(read) = queue.prepare_read() else {
            continue;
        };
        let mut poll = libc::pollfd {
            fd: connection.as_fd().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        let millis = remaining.as_millis().min(i32::MAX as u128) as i32;
        // SAFETY: poll points to one initialized descriptor for this helper's connection.
        let ready = unsafe { libc::poll(&mut poll, 1, millis) };
        if ready <= 0 || read.read().is_err() {
            return false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BackdropStatus, BlurAnswer, MacosMaterialPolicy, blur_state_for, caption_colors, colorref,
        contrast_ratio, linux_blur_policy, macos_backdrop_status, macos_material_policy,
        macos_native_blur_allowed, windows_caption_is_dark,
    };
    use crate::settings::BlurState;
    use kettle_config::{BackgroundType, Config};

    static BLUR_PROBE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn followup_busy_blur_probe_retries_after_reset() {
        let _serial = BLUR_PROBE_TEST_LOCK.lock().unwrap();
        let discovery = super::BlurDiscovery::default();
        let (entered, started) = std::sync::mpsc::channel();
        let (release, waiting) = std::sync::mpsc::channel();
        let (wake, woken) = std::sync::mpsc::channel();
        let notify: std::sync::Arc<dyn Fn() + Send + Sync> = std::sync::Arc::new(move || {
            let _ = wake.send(());
        });
        discovery.request(
            true,
            move || {
                entered.send(()).unwrap();
                let _ = waiting.recv();
                true
            },
            std::time::Duration::from_millis(50),
            notify.clone(),
        );
        started
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();
        discovery.reset();
        discovery.request(
            true,
            || true,
            std::time::Duration::from_millis(50),
            notify.clone(),
        );
        // Keep the first worker occupied until both deadlines have elapsed.
        for _ in 0..2 {
            woken
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap();
        }
        assert_eq!(
            blur_state_for(BackdropStatus::Unavailable, Some(discovery.answer())),
            BlurState::Checking,
            "a busy probe slot is a retry, not a Settings answer"
        );
        release.send(()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !discovery.supported() && std::time::Instant::now() < deadline {
            discovery.request(
                true,
                || true,
                std::time::Duration::from_millis(50),
                notify.clone(),
            );
            let _ = woken.recv_timeout(std::time::Duration::from_millis(50));
        }
        assert!(discovery.supported(), "busy is pending, not unsupported");
    }

    #[test]
    fn stalled_blur_discovery_keeps_install_responsive_and_settles_on_no_blur() {
        let _serial = BLUR_PROBE_TEST_LOCK.lock().unwrap();
        let discovery = super::BlurDiscovery::default();
        discovery.request(
            false,
            || panic!("disabled blur must not probe"),
            std::time::Duration::from_millis(20),
            std::sync::Arc::new(|| {}),
        );
        let (release, waiting) = std::sync::mpsc::channel();
        let (entered, started) = std::sync::mpsc::channel();
        let (returned, received) = std::sync::mpsc::channel();
        let (wake, woken) = std::sync::mpsc::channel();
        let checked = discovery.clone();
        let ui = std::thread::spawn(move || {
            checked.request(
                true,
                move || {
                    entered.send(()).unwrap();
                    let _ = waiting.recv();
                    false
                },
                std::time::Duration::from_millis(20),
                std::sync::Arc::new(move || {
                    let _ = wake.send(());
                }),
            );
            returned.send(()).unwrap();
        });
        started
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap();
        let responsive = received
            .recv_timeout(std::time::Duration::from_millis(100))
            .is_ok();
        assert!(!discovery.supported());
        woken
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap();
        discovery.request(
            true,
            || panic!("a timeout must not retry before configuration changes"),
            std::time::Duration::from_millis(20),
            std::sync::Arc::new(|| {}),
        );
        release.send(()).unwrap();
        ui.join().unwrap();
        assert!(
            responsive,
            "Wayland discovery must not block window installation"
        );
        discovery.reset();
        assert!(!discovery.supported());
    }

    /// Settings says blur is unavailable only on a settled "no", and while
    /// the Wayland probe runs it says it is checking: neither On (GNOME would
    /// then flip it to Unavailable) nor Unavailable (KWin would flip it to
    /// On). Once the probe has found blur it is available, even before the
    /// next sync replaces the previous status. A busy retry is covered above.
    #[test]
    fn blur_is_unavailable_only_after_the_probe_answers_no() {
        let _serial = BLUR_PROBE_TEST_LOCK.lock().unwrap();
        let discovery = super::BlurDiscovery::default();
        assert_eq!(
            blur_state_for(BackdropStatus::Unavailable, None),
            BlurState::Unavailable,
            "X11 never probes, so its answer is no"
        );
        let state = || blur_state_for(BackdropStatus::Unavailable, Some(discovery.answer()));
        assert_eq!(state(), BlurState::Checking, "Wayland has not asked yet");
        for found in [false, true] {
            discovery.reset();
            let (entered, started) = std::sync::mpsc::channel();
            let (release, waiting) = std::sync::mpsc::channel::<()>();
            let (wake, woken) = std::sync::mpsc::channel();
            discovery.request(
                true,
                move || {
                    entered.send(()).unwrap();
                    let _ = waiting.recv();
                    found
                },
                std::time::Duration::from_secs(30),
                std::sync::Arc::new(move || {
                    let _ = wake.send(());
                }),
            );
            started
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap();
            assert_eq!(
                state(),
                BlurState::Checking,
                "a running probe is not an answer"
            );
            release.send(()).unwrap();
            woken
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap();
            assert_eq!(discovery.supported(), found);
            assert_eq!(
                state(),
                if found {
                    BlurState::Available
                } else {
                    BlurState::Unavailable
                },
                "probe found blur: {found}"
            );
        }
        for status in [BackdropStatus::Active, BackdropStatus::Disabled] {
            for answer in [None, Some(BlurAnswer::No), Some(BlurAnswer::Pending)] {
                assert_eq!(blur_state_for(status, answer), BlurState::Available);
            }
        }
    }

    #[test]
    fn borderless_macos_windows_keep_visible_alpha_instead_of_covering_metal() {
        assert!(macos_native_blur_allowed(false));
        assert!(
            !macos_native_blur_allowed(true),
            "existing borderless windows keep the sharp-alpha fallback"
        );
        let source = kettle_test_support::production_source(include_str!("native_material.rs"));
        assert!(
            source.contains("native_blur_allowed: macos_native_blur_allowed(config.borderless)"),
            "NativeMaterial::install must apply the borderless safety policy"
        );
    }

    #[test]
    fn macos_material_keeps_the_window_creation_alpha_decision() {
        let source = kettle_test_support::production_source(include_str!("native_material.rs"));
        assert_eq!(
            source
                .matches("kettle_render::window_requires_alpha_surface(config)")
                .count(),
            1,
            "surface transparency must be captured once when the window is installed"
        );
        let sync = source
            .split("fn sync_macos(")
            .nth(1)
            .and_then(|body| body.split("\n    }").next())
            .expect("sync_macos body");
        let normalized = sync.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            normalized.contains(
                "macos_material_policy(config.window_blur, self.alpha_surface_required, reduce)"
            ),
            "live sync must use the alpha decision made with the native window and surface"
        );
        assert!(
            !sync.contains("window_requires_alpha_surface"),
            "an opacity reload cannot change an existing window's surface capabilities"
        );
    }

    #[test]
    fn macos_appearance_matches_the_active_theme_including_auto_overrides() {
        assert_eq!(super::macos_appearance_name(false), "NSAppearanceNameAqua");
        assert_eq!(
            super::macos_appearance_name(true),
            "NSAppearanceNameDarkAqua"
        );
        let source = kettle_test_support::production_source(include_str!("native_material.rs"));
        assert!(source.contains("macos_appearance_name(theme_is_dark)"));
        assert!(source.contains("ns_window.setAppearance(appearance.as_deref())"));
        assert!(source.contains("config.theme.is_dark(),"));
        let titlebar = include_str!("app/titlebar.rs");
        assert!(titlebar.contains("native.setTitlebarAppearsTransparent(tabs)"));
    }

    #[test]
    fn macos_material_distinguishes_blur_alpha_and_accessibility_fallback() {
        assert_eq!(
            macos_material_policy(false, false, false),
            MacosMaterialPolicy {
                effect_visible: false,
                window_opaque: true,
            }
        );
        assert_eq!(
            macos_material_policy(false, true, false),
            MacosMaterialPolicy {
                effect_visible: false,
                window_opaque: false,
            },
            "plain alpha keeps a transparent content surface"
        );
        assert_eq!(
            macos_material_policy(true, false, false),
            MacosMaterialPolicy {
                effect_visible: false,
                window_opaque: true,
            },
            "blur cannot show through a surface whose renderer is fully opaque"
        );
        assert_eq!(
            macos_material_policy(true, true, false),
            MacosMaterialPolicy {
                effect_visible: true,
                window_opaque: false,
            },
            "the documented blur-plus-alpha path needs material behind the content"
        );
        assert_eq!(
            macos_material_policy(false, true, true),
            MacosMaterialPolicy {
                effect_visible: false,
                window_opaque: true,
            },
            "Reduce Transparency restores the theme-colored opaque titlebar without blur"
        );
        assert_eq!(
            macos_material_policy(true, true, true),
            MacosMaterialPolicy {
                effect_visible: false,
                window_opaque: true,
            },
            "Reduce Transparency must disable both blur and translucency"
        );

        let visible = macos_material_policy(true, true, false);
        assert_eq!(
            macos_backdrop_status(true, visible, true),
            BackdropStatus::Active
        );
        assert_eq!(
            macos_backdrop_status(true, visible, false),
            BackdropStatus::Disabled,
            "a borderless window deliberately keeps sharp alpha"
        );
        assert_eq!(
            macos_backdrop_status(true, macos_material_policy(true, true, true), true),
            BackdropStatus::Disabled,
            "Reduce Transparency is a user policy, not a compositor failure"
        );
    }

    #[test]
    fn transparent_background_uses_the_shared_surface_alpha_policy() {
        let config = Config {
            background_type: BackgroundType::Transparent,
            background_opacity: 1.0,
            background_darkness: 0.85,
            ..Config::default()
        };
        let alpha_required = kettle_render::window_requires_alpha_surface(&config);
        assert!(alpha_required);
        assert_eq!(
            macos_material_policy(false, alpha_required, false),
            MacosMaterialPolicy {
                effect_visible: false,
                window_opaque: false,
            }
        );
    }

    #[test]
    fn starfield_stays_opaque_without_a_titlebar_only_material_seam() {
        let config = Config {
            background_type: BackgroundType::Starfield,
            background_opacity: 0.4,
            background_darkness: 0.2,
            ..Config::default()
        };
        let alpha_required = kettle_render::window_requires_alpha_surface(&config);
        assert!(!alpha_required, "the starfield shader fills the surface");
        assert_eq!(
            macos_material_policy(false, alpha_required, false),
            MacosMaterialPolicy {
                effect_visible: false,
                window_opaque: true,
            }
        );
        assert_eq!(
            macos_material_policy(true, alpha_required, false),
            MacosMaterialPolicy {
                effect_visible: false,
                window_opaque: true,
            },
            "an opaque scene must not expose material only in its native titlebar"
        );
    }

    #[test]
    fn caption_surface_is_opaque_theme_chrome_with_readable_text() {
        for theme in [Config::default().theme, {
            let mut theme = Config::default().theme;
            theme.background = kettle_config::Rgb::new(242, 244, 248);
            theme.foreground = kettle_config::Rgb::new(36, 41, 52);
            theme
        }] {
            let (surface, text) = caption_colors(&theme);
            assert_ne!(surface, theme.background, "caption must be visibly raised");
            assert!(
                contrast_ratio(text, surface) >= 4.5,
                "caption text must remain readable against {surface:?}"
            );
        }
    }

    #[test]
    fn windows_colorref_uses_the_dwm_byte_order() {
        assert_eq!(
            colorref(kettle_config::Rgb::new(0x12, 0x34, 0x56)),
            0x563412
        );
    }

    #[test]
    fn windows_caption_is_dark_tracks_theme_luminance() {
        assert!(windows_caption_is_dark(kettle_config::Rgb::new(26, 27, 38)));
        assert!(!windows_caption_is_dark(kettle_config::Rgb::new(
            230, 233, 240
        )));
    }

    #[test]
    fn linux_blur_requires_wayland_and_the_kwin_protocol() {
        assert!(linux_blur_policy(true, true));
        assert!(!linux_blur_policy(true, false));
        assert!(!linux_blur_policy(false, true));
    }

    #[test]
    fn wayland_registry_discovery_is_shared_and_never_round_trips_on_install() {
        let source = kettle_test_support::production_source(include_str!("native_material.rs"));
        assert!(source.contains("std::sync::OnceLock<BlurDiscovery>"));
        assert!(!source.contains("registry_queue_init"));
        assert!(!source.contains(".roundtrip("));
        let install = source
            .split("fn install(")
            .nth(1)
            .unwrap()
            .split("fn sync(")
            .next()
            .unwrap();
        assert!(!install.contains("probe_wayland_kwin_blur"));
        assert!(source.contains("UserEvent::BlurDiscovered"));
    }
}
