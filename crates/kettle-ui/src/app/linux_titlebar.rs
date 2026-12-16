//! Linux client decorations, shared control geometry and compositor gestures.
use super::*;

pub(super) const LINUX_HEADER_HEIGHT: f32 = crate::window_buttons::HEADER_HEIGHT;
/// Dedicated second-row tab strip height beneath a GNOME header bar.
pub(super) const LINUX_TAB_ROW_HEIGHT: f32 = 36.0;
const LINUX_RESIZE_GRIP: f32 = 6.0;

#[cfg(any(test, target_os = "linux"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LinuxFrame {
    Borderless,
    Native,
    Header,
}

#[cfg(any(test, target_os = "linux"))]
impl LinuxFrame {
    pub(super) fn for_desktop(
        cfg: &Config,
        quick: bool,
        wayland: bool,
        desktop: Option<&str>,
    ) -> Self {
        if quick || cfg.borderless {
            Self::Borderless
        } else if wayland
            && cfg.linux_titlebar_style == kettle_config::LinuxTitlebarStyle::Tabs
            && cfg.tab_bar_pos == TabBarPos::Top
            && cfg.tab_bar != TabBarMode::Off
            && desktop_lacks_server_decorations(desktop)
        {
            Self::Header
        } else {
            Self::Native
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn for_backend(cfg: &Config, quick: bool, wayland: bool) -> Self {
        Self::for_desktop(
            cfg,
            quick,
            wayland,
            std::env::var("XDG_CURRENT_DESKTOP").ok().as_deref(),
        )
    }
}

/// Whether Kettle's Linux header renders tabs in a dedicated second row below
/// the header bar (2+ tabs, `tab-bar = always`, or inline title edit).
pub(super) fn linux_two_row_tabs(
    linux_header: bool,
    tabs: usize,
    editing: bool,
    mode: TabBarMode,
    pos: TabBarPos,
) -> bool {
    linux_header && pos == TabBarPos::Top && (tabs > 1 || editing || mode == TabBarMode::Always)
}

/// Desktops whose compositor offers no server-side decorations (Mutter and
/// its relatives), so a Wayland client draws its own frame there. Elsewhere
/// (KWin, wlroots compositors) winit negotiates the compositor's frame.
#[cfg(any(test, target_os = "linux"))]
pub(super) fn desktop_lacks_server_decorations(desktop: Option<&str>) -> bool {
    desktop.is_some_and(|desktop| {
        desktop.split(':').any(|part| {
            matches!(
                part.trim().to_ascii_lowercase().as_str(),
                "gnome" | "gnome-classic" | "gnome-flashback" | "pantheon" | "unity" | "budgie"
            )
        })
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LinuxTitlebarGesture {
    ArmDrag,
    ToggleMaximize,
    WindowMenu,
    Ignore,
}

pub(super) fn linux_titlebar_gesture(button: u8, double: bool) -> LinuxTitlebarGesture {
    match (button, double) {
        (0, true) => LinuxTitlebarGesture::ToggleMaximize,
        (0, false) => LinuxTitlebarGesture::ArmDrag,
        (2, _) => LinuxTitlebarGesture::WindowMenu,
        _ => LinuxTitlebarGesture::Ignore,
    }
}

/// How long after a primary press on the header's title space a second one
/// still counts as a double-click.
pub(super) const LINUX_TITLE_DOUBLE_CLICK: std::time::Duration =
    std::time::Duration::from_millis(400);

fn title_tolerance(ws: &WindowState) -> f32 {
    4.0 * ws
        .window
        .as_ref()
        .map_or(ws.startup_scale, |w| w.scale_factor() as f32)
}

// Mutter takes the pointer even for a stationary move request. Wait for
// motion beyond the double-click tolerance before giving it the press.
pub(super) fn take_linux_title_drag(ws: &mut WindowState, (x, y): (f32, f32)) -> bool {
    if !ws.linux_titlebar || !ws.titlebar_pressed || ws.titlebar_click.is_none() {
        return false;
    }
    let tolerance = title_tolerance(ws);
    ws.titlebar_click
        .take_if(|&mut (_, px, py)| (x - px).abs() > tolerance || (y - py).abs() > tolerance)
        .is_some()
}

/// Whether a press at `(x, y)` at `now` is the second of a double-click on
/// the header: `previous` is the primary press it follows, if any, and
/// `tolerance` how far apart the two may land on each axis.
pub(super) fn linux_title_double_click(
    previous: Option<(std::time::Instant, f32, f32)>,
    now: std::time::Instant,
    (x, y): (f32, f32),
    tolerance: f32,
) -> bool {
    titlebar_double_click(previous, now, (x, y), LINUX_TITLE_DOUBLE_CLICK, tolerance)
}

/// Whether `(x, y)` is on what GNOME treats as the title bar itself: empty
/// header space, or the lone title, which stands for the window's title as
/// it does in a macOS title bar. With two-row headers, only the upper header
/// row is title space; clicks on the lower tab row stay with the tab strip.
pub(super) fn linux_title_space(bar: &TabBar, x: f32, y: f32) -> bool {
    if bar.header_height > 0.0 && y >= bar.tab_row_y() {
        return false;
    }
    empty_titlebar_space(bar, x, y)
        || bar.lone_title
            && rect_contains(bar.band, x, y)
            && !titlebar_button_at(bar, x, y)
            && bar.segments.iter().any(|s| rect_contains(s.rect, x, y))
}

/// What a press in the Linux header acts on, past its resize band.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LinuxHeaderPress {
    /// A minimize, maximize/restore or close button.
    Control(kettle_render::WindowControl),
    /// The title space, with what `button` and `double` make of it there.
    Title(LinuxTitlebarGesture),
}

/// What a press at `(x, y)` with `button` (0 primary, 1 middle, 2
/// secondary) does in the Linux header: a window button, the title space
/// (`linux_title_space`), or `None`, which leaves it to the tab strip.
pub(super) fn linux_header_press(
    bar: &TabBar,
    (x, y): (f32, f32),
    button: u8,
    double: bool,
) -> Option<LinuxHeaderPress> {
    if let Some(action) = window_control_at(bar, x, y) {
        return Some(LinuxHeaderPress::Control(action));
    }
    linux_title_space(bar, x, y)
        .then(|| LinuxHeaderPress::Title(linux_titlebar_gesture(button, double)))
}

pub(super) fn linux_resize_edge(
    size: (u32, u32),
    scale: f32,
    constrained: bool,
    x: f32,
    y: f32,
) -> Option<winit::window::ResizeDirection> {
    use winit::window::ResizeDirection as R;
    let (w, h) = (size.0 as f32, size.1 as f32);
    if constrained || x < 0.0 || y < 0.0 || x >= w || y >= h {
        return None;
    }
    let grip = LINUX_RESIZE_GRIP * scale;
    match (x < grip, x >= w - grip, y < grip, y >= h - grip) {
        (true, _, true, _) => Some(R::NorthWest),
        (_, true, true, _) => Some(R::NorthEast),
        (true, _, _, true) => Some(R::SouthWest),
        (_, true, _, true) => Some(R::SouthEast),
        (true, _, _, _) => Some(R::West),
        (_, true, _, _) => Some(R::East),
        (_, _, true, _) => Some(R::North),
        (_, _, _, true) => Some(R::South),
        _ => None,
    }
}

pub(super) fn linux_resize_cursor(edge: winit::window::ResizeDirection) -> CursorIcon {
    use winit::window::ResizeDirection as R;
    match edge {
        R::North => CursorIcon::NResize,
        R::South => CursorIcon::SResize,
        R::East => CursorIcon::EResize,
        R::West => CursorIcon::WResize,
        R::NorthEast => CursorIcon::NeResize,
        R::NorthWest => CursorIcon::NwResize,
        R::SouthEast => CursorIcon::SeResize,
        R::SouthWest => CursorIcon::SwResize,
    }
}

pub(super) fn window_control_at(
    bar: &TabBar,
    x: f32,
    y: f32,
) -> Option<kettle_render::WindowControl> {
    bar.window_controls
        .iter()
        .find(|b| rect_contains(b.rect, x, y))
        .map(|b| b.action)
}

pub(super) fn window_control_text(action: kettle_render::WindowControl) -> kettle_i18n::Text {
    use kettle_i18n::Text as T;
    use kettle_render::WindowControl as C;
    match action {
        C::Minimize => T::A11yWindowMinimize,
        C::Maximize => T::A11yWindowMaximize,
        C::Restore => T::A11yWindowRestore,
        C::Close => T::A11yWindowClose,
    }
}

impl App {
    pub(super) fn linux_button_layout(
        &self,
        ws: &WindowState,
    ) -> crate::window_buttons::ButtonLayout {
        if ws.linux_titlebar {
            self.system_motion
                .get_or_init(|| crate::motion::SystemMotion::new(self.system_settings_waker()))
                .button_layout()
        } else {
            crate::window_buttons::ButtonLayout {
                left: Vec::new(),
                right: Vec::new(),
            }
        }
    }

    pub(super) fn linux_window_controls(
        &self,
        ws: &WindowState,
        band: Rect,
        preferences: &crate::window_buttons::ButtonLayout,
    ) -> Vec<kettle_render::WindowControlButton> {
        if !ws.linux_titlebar {
            return Vec::new();
        }
        linux_window_control_layout_with_preferences(
            band,
            ws.window.as_ref().is_some_and(|w| w.is_maximized()),
            chrome_pointer(ws),
            ws.pressed_window_control,
            &self.ui_text,
            preferences,
        )
    }

    pub(super) fn linux_resize_at(
        &self,
        ws: &WindowState,
        x: f32,
        y: f32,
    ) -> Option<winit::window::ResizeDirection> {
        if !ws.linux_titlebar {
            return None;
        }
        let window = ws.window.as_ref()?;
        let size = window.inner_size();
        linux_resize_edge(
            (size.width, size.height),
            window.scale_factor() as f32,
            window.is_maximized() || window.fullscreen().is_some() || !window.is_resizable(),
            x,
            y,
        )
    }

    pub(super) fn activate_window_control(
        &mut self,
        ws: &mut WindowState,
        action: kettle_render::WindowControl,
        event_loop: &ActiveEventLoop,
    ) {
        use kettle_render::WindowControl as C;
        if action == C::Close {
            // Ask exactly as the native close button does
            // (`titlebar_close_consults_policy`).
            self.window_event_inner(ws, event_loop, WindowEvent::CloseRequested);
        } else if let Some(window) = &ws.window {
            match action {
                C::Minimize => window.set_minimized(true),
                C::Maximize => window.set_maximized(true),
                C::Restore => window.set_maximized(false),
                C::Close => (),
            }
        }
    }

    pub(super) fn press_linux_chrome(
        &self,
        ws: &mut WindowState,
        bar: &TabBar,
        (x, y): (f32, f32),
        button: u8,
        previous: Option<(std::time::Instant, f32, f32)>,
    ) -> bool {
        if !ws.linux_titlebar {
            return false;
        }
        let now = std::time::Instant::now();
        let double = linux_title_double_click(previous, now, (x, y), title_tolerance(ws));
        let gesture = match linux_header_press(bar, (x, y), button, double) {
            None => return false,
            Some(LinuxHeaderPress::Control(action)) => {
                ws.pressed_window_control = (button == 0).then_some(action);
                if let Some(window) = &ws.window {
                    window.request_redraw();
                }
                return true;
            }
            Some(LinuxHeaderPress::Title(gesture)) => gesture,
        };
        let Some(window) = &ws.window else {
            return true;
        };
        match gesture {
            LinuxTitlebarGesture::ArmDrag => ws.titlebar_click = Some((now, x, y)),
            LinuxTitlebarGesture::ToggleMaximize => window.set_maximized(!window.is_maximized()),
            LinuxTitlebarGesture::WindowMenu => {
                window.show_window_menu(winit::dpi::PhysicalPosition::new(x as i32, y as i32))
            }
            LinuxTitlebarGesture::Ignore => (),
        }
        true
    }
}

/// The window button whose tooltip shows: hovered and not held.
pub(super) fn hovered_window_control_button(
    controls: &[kettle_render::WindowControlButton],
) -> Option<&kettle_render::WindowControlButton> {
    controls.iter().find(|b| b.hovered && !b.pressed)
}

/// The window buttons in the header `band`, laid out as libadwaita does:
/// 34-point targets (a 24-point disc and its padding) 3 points apart, the
/// outermost 7 points from the header's end, centred on its height. A header
/// too narrow for them all shrinks every button evenly
/// ([`ButtonLayout::fit`](crate::window_buttons::ButtonLayout::fit)), so the
/// targets never overlap.
pub(super) fn linux_window_control_layout_with_preferences(
    band: Rect,
    maximized: bool,
    pointer: Option<(f32, f32)>,
    pressed: Option<kettle_render::WindowControl>,
    tr: &kettle_i18n::Translator,
    preferences: &crate::window_buttons::ButtonLayout,
) -> Vec<kettle_render::WindowControlButton> {
    use crate::window_buttons::{HEADER_EDGE, WINDOW_BUTTON, WINDOW_BUTTON_SPACING};
    use kettle_render::{WindowControl as C, WindowControlButton};
    let h = band.3;
    let (unit, _) = preferences.fit(band.2, h);
    let size = (WINDOW_BUTTON * unit).min(h).max(0.0);
    let pitch = (WINDOW_BUTTON + WINDOW_BUTTON_SPACING) * unit;
    let edge = HEADER_EDGE * unit;
    let right = preferences.right.len();
    preferences
        .left
        .iter()
        .enumerate()
        .map(|(i, c)| (band.0 + edge + i as f32 * pitch, *c))
        .chain(preferences.right.iter().enumerate().map(|(i, c)| {
            (
                band.0 + band.2 - edge - size - (right - 1 - i) as f32 * pitch,
                *c,
            )
        }))
        .map(|(left, action)| {
            let action = if maximized && action == C::Maximize {
                C::Restore
            } else {
                action
            };
            let rect = (left, band.1 + (h - size) * 0.5, size, size);
            let hovered = pointer.is_some_and(|(x, y)| rect_contains(rect, x, y));
            WindowControlButton {
                action,
                rect,
                label: tr.text(window_control_text(action)).to_owned(),
                hovered,
                pressed: hovered && pressed == Some(action),
            }
        })
        .collect()
}

#[cfg(any(test, target_os = "linux"))]
pub(super) fn linux_startup_surface_with_header(
    cfg: &Config,
    surface: (u32, u32),
    previous_height: f32,
    scale: f32,
    monitor: Option<StartupMonitor>,
) -> (u32, u32) {
    let chrome_h = if cfg.tab_bar == TabBarMode::Always && cfg.tab_bar_pos == TabBarPos::Top {
        (LINUX_HEADER_HEIGHT + LINUX_TAB_ROW_HEIGHT) * scale
    } else {
        LINUX_HEADER_HEIGHT * scale
    };
    let height = (surface.1 as f32 + chrome_h - previous_height)
        .round()
        .max(1.0);
    let height = if cfg.window_width.is_none() && cfg.window_height.is_none() {
        monitor.map_or(height, |m| {
            height.min((m.logical.1 * STARTUP_MONITOR_HEIGHT_FRACTION * m.scale).floor() as f32)
        })
    } else {
        height
    };
    (surface.0, height.max(1.0) as u32)
}

#[cfg(test)]
pub(super) fn linux_window_control_layout(
    band: Rect,
    maximized: bool,
    pointer: Option<(f32, f32)>,
    pressed: Option<kettle_render::WindowControl>,
    tr: &kettle_i18n::Translator,
) -> Vec<kettle_render::WindowControlButton> {
    linux_window_control_layout_with_preferences(
        band,
        maximized,
        pointer,
        pressed,
        tr,
        &Default::default(),
    )
}

impl App {
    pub(super) fn system_settings_waker(&self) -> kettle_core::Waker {
        let proxy = self.proxy.clone();
        let pending = Arc::new(std::sync::atomic::AtomicBool::new(false));
        Arc::new(move || {
            if !pending.swap(true, std::sync::atomic::Ordering::AcqRel) {
                let _ = proxy.send_event(UserEvent::SystemSettingsChanged(pending.clone()));
            }
        })
    }
}

/// The GNOME header's new-tab `+`, Find button and main menu `≡` in its
/// tab lane.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct LinuxHeaderControls {
    pub(super) menu: Rect,
    pub(super) plus: Rect,
    /// Joined split dropdown next to `+`, collapsed to zero below `520 pt`.
    pub(super) split_menu: Rect,
    /// Find, just before `≡`; a zero rect when the lane has no room for it.
    pub(super) search: Rect,
    /// Room the tabs leave before them, for `+` (and optional split `▾`).
    pub(super) lead: f32,
    /// Room the tabs leave after them, for Find and `≡`.
    pub(super) trail: f32,
}

/// A GNOME header's flat icon button at 1x: libadwaita's 16-point icon
/// and its padding.
pub(super) const LINUX_HEADER_BUTTON: f32 = 34.0;

/// Width of the joined split chevron beside `+` in the GNOME header at 1x.
pub(super) const LINUX_HEADER_SPLIT_MENU_W: f32 = 22.0;

/// Minimum lane width in logical points before the Linux split chevron appears.
pub(super) const LINUX_HEADER_SPLIT_MIN_WIDTH: f32 = 520.0;

/// Between the header's buttons, and between them and the tabs:
/// libadwaita's `border-spacing` in a header's start and end boxes.
pub(super) const LINUX_HEADER_SPACING: f32 = 6.0;

/// Lay out the GNOME header's `+`, Find and `≡` in `band`, the header less
/// its window buttons: 34-point flat buttons centred on the header's
/// height, `+` leading the lane, as GNOME Terminal and Ghostty place it,
/// and `≡` ending it, each 7 points from the lane's edge (libadwaita's
/// header padding), with Find 6 points before `≡`, as GNOME Terminal puts
/// its search button, and the tabs 6 points from the buttons. In a lane too
/// narrow for them all, Find gives way first, since its shortcut still
/// opens Find, then `≡`, as it did when it sat beside `+`; whatever is left
/// is clipped to the lane.
pub(super) fn linux_header_tab_controls(
    band: Rect,
    scale: f32,
    dropdown: bool,
) -> LinuxHeaderControls {
    let side = (LINUX_HEADER_BUTTON * scale).min(band.3).max(0.0);
    let y = band.1 + (band.3 - side) * 0.5;
    let (edge, gap) = (
        crate::window_buttons::HEADER_EDGE * scale,
        LINUX_HEADER_SPACING * scale,
    );
    let end = band.0 + band.2;
    let clip = |r: Rect| {
        let left = r.0.clamp(band.0, end);
        let right = (r.0 + r.2).clamp(left, end);
        (left, r.1, right - left, r.3)
    };
    let plus = clip((band.0 + edge, y, side, side));
    let split_w = LINUX_HEADER_SPLIT_MENU_W * scale;
    let split_menu = if dropdown
        && band.2 >= LINUX_HEADER_SPLIT_MIN_WIDTH * scale
        && plus.2 > 0.0
        && plus.0 + plus.2 + split_w + gap <= end
    {
        clip((plus.0 + plus.2, y, split_w, side))
    } else {
        (0.0, 0.0, 0.0, 0.0)
    };
    let lead_right = plus.0 + plus.2 + split_menu.2;
    let lead = (edge + plus.2 + split_menu.2 + gap).min(band.2);
    let menu = (end - edge - side, y, side, side);
    let menu = if dropdown && menu.0 >= lead_right + gap {
        menu
    } else {
        (0.0, 0.0, 0.0, 0.0)
    };
    let search = (menu.0 - gap - side, y, side, side);
    let search = if menu.2 > 0.0 && search.0 >= lead_right + gap {
        search
    } else {
        (0.0, 0.0, 0.0, 0.0)
    };
    let trail = if menu.2 > 0.0 { side + edge + gap } else { 0.0 }
        + if search.2 > 0.0 { side + gap } else { 0.0 };
    LinuxHeaderControls {
        menu,
        plus,
        split_menu,
        search,
        lead,
        trail: trail.min((band.2 - lead).max(0.0)),
    }
}
