//! Dedicated quick-window policy, independent of the desktop and renderer.
use kettle_config::QuickTerminalPosition as Position;
use std::time::{Duration, Instant};

pub(crate) mod hotkey;
pub(crate) mod native;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) mod portal;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// AppKit points on macOS; physical pixels on other platforms.
pub(crate) struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// The screen the quick terminal opens on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Screen {
    pub frame: Rect,
    /// The highest top edge a floating window keeps: below the menu bar on
    /// macOS, which clamps a window that asks to sit higher, and the
    /// screen's own top elsewhere.
    pub top: i32,
}

impl Screen {
    pub(crate) fn whole(frame: Rect) -> Self {
        Self {
            frame,
            top: frame.y,
        }
    }
}

pub(crate) fn window_position(x: i32, y: i32) -> winit::dpi::Position {
    if cfg!(target_os = "macos") {
        winit::dpi::LogicalPosition::new(f64::from(x), f64::from(y)).into()
    } else {
        winit::dpi::PhysicalPosition::new(x, y).into()
    }
}

pub(crate) fn window_size(rect: Rect) -> winit::dpi::Size {
    if cfg!(target_os = "macos") {
        winit::dpi::LogicalSize::new(f64::from(rect.width), f64::from(rect.height)).into()
    } else {
        winit::dpi::PhysicalSize::new(rect.width, rect.height).into()
    }
}

pub(crate) trait GeometryWindow {
    fn move_to(&self, position: winit::dpi::Position);
    fn resize_to(&self, size: winit::dpi::Size);
}

impl GeometryWindow for winit::window::Window {
    fn move_to(&self, position: winit::dpi::Position) {
        self.set_outer_position(position);
    }
    fn resize_to(&self, size: winit::dpi::Size) {
        let _ = self.request_inner_size(size);
    }
}

pub(crate) fn place_window(window: &impl GeometryWindow, rect: Rect, position: (i32, i32)) {
    // AppKit must move to the destination screen before changing content size.
    window.move_to(window_position(position.0, position.1));
    window.resize_to(window_size(rect));
}

pub(crate) fn geometry(screen: Rect, position: Position, percent: u8) -> Rect {
    let fraction = |length: u32| {
        ((u64::from(length) * u64::from(percent.clamp(1, 100))) / 100)
            .max(1)
            .min(u64::from(length)) as u32
    };
    let (width, height) = match position {
        Position::Top | Position::Bottom => (screen.width, fraction(screen.height)),
        Position::Left | Position::Right => (fraction(screen.width), screen.height),
        Position::Center => (fraction(screen.width), fraction(screen.height)),
    };
    let dx = match position {
        Position::Right => screen.width - width,
        Position::Center => (screen.width - width) / 2,
        _ => 0,
    };
    let dy = match position {
        Position::Bottom => screen.height - height,
        Position::Center => (screen.height - height) / 2,
        _ => 0,
    };
    Rect {
        x: screen.x.saturating_add_unsigned(dx),
        y: screen.y.saturating_add_unsigned(dy),
        width,
        height,
    }
}

/// Where the quick window settles. Its top edge stays at or below
/// `screen.top`, where AppKit would put it anyway, so a slide ends on the
/// frame the window really takes.
pub(crate) fn session_geometry(
    screen: Screen,
    position: Position,
    percent: u8,
    wayland: bool,
) -> Rect {
    let mut rect = geometry(
        screen.frame,
        if wayland { Position::Center } else { position },
        percent,
    );
    rect.y = rect.y.max(screen.top);
    rect
}
pub(crate) fn session_maximized(wayland: bool, percent: u8) -> Option<bool> {
    wayland.then_some(percent == 100)
}

pub(crate) trait SizeWindow {
    fn is_maximized(&self) -> bool;
    fn set_maximized(&self, maximized: bool);
    fn request_size(&self, rect: Rect);
}
impl SizeWindow for winit::window::Window {
    fn is_maximized(&self) -> bool {
        self.is_maximized()
    }
    fn set_maximized(&self, maximized: bool) {
        self.set_maximized(maximized);
    }
    fn request_size(&self, rect: Rect) {
        let _ = self.request_inner_size(window_size(rect));
    }
}

#[derive(Default)]
pub(crate) struct WaylandSize {
    pending: Option<(u64, Rect)>,
}
impl WaylandSize {
    pub(crate) fn show(
        &mut self,
        seq: u64,
        window: &impl SizeWindow,
        rect: Option<Rect>,
        maximized: bool,
    ) {
        self.pending = if maximized {
            None
        } else {
            rect.map(|rect| (seq, rect))
        };
        window.set_maximized(maximized);
        if !maximized
            && !window.is_maximized()
            && let Some(rect) = rect
        {
            window.request_size(rect);
        }
    }
    pub(crate) fn configured(&mut self, seq: u64, window: &impl SizeWindow, size: (u32, u32)) {
        let Some((pending_seq, rect)) = self.pending else {
            return;
        };
        if pending_seq != seq || window.is_maximized() || size.0 == 0 || size.1 == 0 {
            return;
        }
        // Wayland ignores a resize until the unmaximized configure arrives.
        self.pending = None;
        if size != (rect.width, rect.height) {
            window.request_size(rect);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Effect {
    Show,
    Hide { return_focus: bool },
    None,
}

#[derive(Default)]
pub(crate) struct Model {
    pub window: Option<u64>,
    pub visible: bool,
    can_return_focus: bool,
}

impl Model {
    pub fn for_startup(quick: bool, window: u64) -> Self {
        // Identity must precede every startup action that can save a session.
        Self {
            window: quick.then_some(window),
            ..Self::default()
        }
    }

    pub fn reveal(&mut self, can_return_focus: bool) -> Effect {
        if self.visible {
            Effect::None
        } else {
            self.visible = true;
            self.can_return_focus = can_return_focus;
            Effect::Show
        }
    }

    pub fn toggle(&mut self, can_return_focus: bool) -> Effect {
        if self.visible {
            self.visible = false;
            Effect::Hide {
                return_focus: std::mem::take(&mut self.can_return_focus),
            }
        } else {
            self.reveal(can_return_focus)
        }
    }

    pub fn focus_lost(&mut self, other_app: bool, autohide: bool) -> Effect {
        if self.visible && other_app && autohide {
            self.visible = false;
            self.can_return_focus = false;
            // The user chose another app. Hiding must not activate an older app.
            Effect::Hide {
                return_focus: false,
            }
        } else {
            Effect::None
        }
    }
}

/// The longest a slide waits for a new window's first frame before it runs
/// anyway, so a window that cannot present yet never holds the slide back.
pub(crate) const SLIDE_FIRST_FRAME_WAIT: Duration = Duration::from_millis(300);

pub(crate) struct Slide {
    pub window: u64,
    created: Instant,
    /// When the slide's clock started: at creation for a window that already
    /// draws, else at the new window's first presented frame.
    start: Option<Instant>,
    from: (i32, i32),
    to: (i32, i32),
    /// The slide starts above the visible top edge (e.g. above macOS's menu
    /// bar). macOS keeps a floating window's top below the menu bar and would
    /// hold it clamped for the whole slide, so the window rides above the
    /// menu bar until it settles ([`SlideWindow::set_lifted`]).
    lifted: bool,
}
impl Slide {
    /// Slide in immediately from `edge` of `screen` to `target`: the window
    /// already has frames to show.
    pub fn new(window: u64, target: Rect, screen: Screen, edge: Position, now: Instant) -> Self {
        let mut slide = Self::for_new_window(window, target, screen, edge, now);
        slide.start = Some(now);
        slide
    }

    /// A slide for a window created for this show. Its clock starts at the
    /// window's first presented frame ([`Slide::first_frame`]), at the latest
    /// [`SLIDE_FIRST_FRAME_WAIT`] after creation, so the motion is not spent
    /// while the window builds its surface and paints nothing.
    pub fn for_new_window(
        window: u64,
        target: Rect,
        screen: Screen,
        edge: Position,
        now: Instant,
    ) -> Self {
        let (x, y) = (target.x, target.y);
        let from = match edge {
            // Wholly above the screen, past the menu bar the window settles
            // below, so the first frame shows none of it.
            Position::Top => (
                x,
                y.min(screen.frame.y).saturating_sub_unsigned(target.height),
            ),
            Position::Bottom => (x, y.saturating_add_unsigned(target.height)),
            Position::Left => (x.saturating_sub_unsigned(target.width), y),
            Position::Right => (x.saturating_add_unsigned(target.width), y),
            Position::Center => (x, y.saturating_sub(24)),
        };
        Self {
            window,
            created: now,
            start: None,
            from,
            to: (x, y),
            lifted: from.1 < screen.top,
        }
    }

    /// The slide's window presented a frame at `at`: start the clock there
    /// unless it already runs. A frame from before this show does not count,
    /// and a frame after the fallback wait clamps to the fallback start so an
    /// already-running slide never jumps backwards.
    pub fn first_frame(&mut self, at: Instant) {
        if self.start.is_none() && at >= self.created {
            let fallback = self.created + SLIDE_FIRST_FRAME_WAIT;
            self.start = Some(at.min(fallback));
        }
    }

    pub fn waiting_for_first_frame(&self) -> bool {
        self.start.is_none()
    }

    pub fn position(&self, now: Instant) -> ((i32, i32), bool) {
        let start = self.start.unwrap_or(self.created + SLIDE_FIRST_FRAME_WAIT);
        if now < start {
            return (self.from, false);
        }
        let t = (now.saturating_duration_since(start).as_secs_f64() / SLIDE.as_secs_f64()).min(1.0);
        let ease = 1.0 - (1.0 - t).powi(3);
        let lerp = |a, b| (f64::from(a) + (f64::from(b) - f64::from(a)) * ease).round() as i32;
        (
            (lerp(self.from.0, self.to.0), lerp(self.from.1, self.to.1)),
            t == 1.0,
        )
    }
}

/// A window a slide moves.
pub(crate) trait SlideWindow: GeometryWindow {
    /// Hold the window above the menu bar while it slides past it, or put it
    /// back at the quick window's floating level.
    fn set_lifted(&self, lifted: bool);
}

impl SlideWindow for winit::window::Window {
    fn set_lifted(&self, lifted: bool) {
        native::set_lifted(self, lifted);
    }
}

/// Put the window on the slide's first frame at `target`'s size. A lifted
/// slide lifts the window first, or AppKit would move it below the menu bar.
pub(crate) fn begin_slide(window: &impl SlideWindow, slide: &Slide, target: Rect) {
    if slide.lifted {
        window.set_lifted(true);
    }
    place_window(window, target, slide.from);
}

/// Move the slide's window to its frame at `now` and say when the next frame
/// is due. Once the window has settled the slide is gone, a lifted window is
/// back at its level, and nothing is due: a settled quick terminal costs no
/// wakeups.
pub(crate) fn step_slide<W: SlideWindow>(
    slide: &mut Option<Slide>,
    window: Option<&W>,
    now: Instant,
) -> Option<Instant> {
    let current = slide.as_ref()?;
    let ((x, y), done) = current.position(now);
    if let Some(window) = window {
        window.move_to(window_position(x, y));
        if done && current.lifted {
            window.set_lifted(false);
        }
    }
    if done {
        *slide = None;
        None
    } else {
        Some(now + FRAME)
    }
}

#[derive(Default)]
pub(crate) struct Runtime {
    pub model: Model,
    pub previous: native::PreviousApp,
    pub previous_window: Option<u64>,
    pub initial_focus: bool,
    pub activation_token: Option<String>,
    pub activation_until: Option<Instant>,
    pub wayland: bool,
    pub slide: Option<Slide>,
    pub size: WaylandSize,
    pub focus_check: Option<Instant>,
    pub hotkey: Option<hotkey::Registration>,
    #[cfg(target_os = "linux")]
    pub portal: Option<portal::Watch>,
    pub portal_wake_pending: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub attempted_hotkey: Option<Option<kettle_config::keybinds::Trigger>>,
}

/// Whether the quick terminal slides: `quick-terminal-animation`, then
/// `reduce-motion` as for any motion Kettle starts on its own, so `off`
/// slides whatever the system says.
pub(crate) fn animation_allowed(
    enabled: bool,
    mode: kettle_config::ReduceMotion,
    system: impl FnOnce() -> bool,
) -> bool {
    enabled && crate::motion::allowed(mode, system)
}

pub(crate) fn can_slide(wayland: bool, allowed: impl FnOnce() -> bool) -> bool {
    !wayland && allowed()
}

pub(crate) const FRAME: Duration = Duration::from_millis(10);
/// How long the quick terminal takes to slide in.
pub(crate) const SLIDE: Duration = Duration::from_millis(150);

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wayland_size_waits_for_unmaximized_configure() {
        use std::cell::{Cell, RefCell};
        struct Window {
            maximized: Cell<bool>,
            size: Cell<(u32, u32)>,
            requests: RefCell<Vec<(u32, u32)>>,
        }
        impl SizeWindow for Window {
            fn is_maximized(&self) -> bool {
                self.maximized.get()
            }
            fn set_maximized(&self, _: bool) {} // A request does not change the last configure.
            fn request_size(&self, rect: Rect) {
                self.requests.borrow_mut().push((rect.width, rect.height));
                if !self.maximized.get() {
                    self.size.set((rect.width, rect.height));
                }
            }
        }
        let window = Window {
            maximized: Cell::new(true),
            size: Cell::new((2000, 1000)),
            requests: Default::default(),
        };
        let mut model = WaylandSize::default();
        let rect = Rect {
            x: 0,
            y: 0,
            width: 800,
            height: 400,
        };
        model.show(7, &window, Some(rect), false);
        assert_eq!(window.size.get(), (2000, 1000));
        model.configured(7, &window, (2000, 1000)); // An older maximized configure.
        window.maximized.set(false);
        window.size.set((1000, 700)); // The compositor restores the pre-maximized size.
        model.configured(8, &window, (1000, 700)); // Another window must not consume it.
        model.configured(7, &window, (1000, 700));
        assert_eq!(window.size.get(), (800, 400));
        let count = window.requests.borrow().len();
        model.configured(7, &window, (800, 400));
        assert_eq!(window.requests.borrow().len(), count);
        window.maximized.set(true);
        model.show(7, &window, Some(rect), false);
        model.show(7, &window, Some(rect), true); // A newer maximize cancels the small size.
        window.maximized.set(false);
        model.configured(7, &window, (1000, 700));
        assert!(model.pending.is_none());
    }

    #[test]
    fn review_quick_cross_dpi_placement_moves_before_resize_without_animation() {
        use std::cell::{Cell, RefCell};
        use winit::dpi::{LogicalPosition, LogicalSize, Position, Size};
        struct Window {
            scale: Cell<f64>,
            calls: RefCell<Vec<&'static str>>,
            position: Cell<LogicalPosition<f64>>,
            size: Cell<LogicalSize<f64>>,
        }
        impl GeometryWindow for Window {
            fn move_to(&self, position: Position) {
                self.calls.borrow_mut().push("move");
                self.position.set(position.to_logical(self.scale.get()));
                self.scale.set(2.0);
            }
            fn resize_to(&self, size: Size) {
                self.calls.borrow_mut().push("resize");
                self.size.set(size.to_logical(self.scale.get()));
            }
        }
        let window = Window {
            scale: Cell::new(1.0),
            calls: RefCell::new(Vec::new()),
            position: Cell::new(LogicalPosition::new(0.0, 0.0)),
            size: Cell::new(LogicalSize::new(1.0, 1.0)),
        };
        let rect = Rect {
            x: 1440,
            y: -100,
            width: 1512,
            height: 392,
        };
        assert!(!animation_allowed(
            false,
            kettle_config::ReduceMotion::Off,
            || true
        ));
        place_window(&window, rect, (rect.x, rect.y));
        assert_eq!(*window.calls.borrow(), ["move", "resize"]);
        #[cfg(target_os = "macos")]
        {
            assert_eq!(window.position.get(), LogicalPosition::new(1440.0, -100.0));
            assert_eq!(window.size.get(), LogicalSize::new(1512.0, 392.0));
        }
        #[cfg(not(target_os = "macos"))]
        assert_eq!(window.size.get(), LogicalSize::new(756.0, 196.0));
    }
    #[test]
    fn every_edge_and_center_fit_small_large_and_offset_screens() {
        for (x, y, width, height) in [
            (0, 0, 1920, 1080),
            (-1280, 120, 1280, 720),
            (0, -2160, 3840, 2160),
            (20, 40, 101, 71),
        ] {
            let screen = Rect {
                x,
                y,
                width,
                height,
            };
            for percent in [1, 40, 75, 100] {
                let w = (width * u32::from(percent) / 100).max(1);
                let h = (height * u32::from(percent) / 100).max(1);
                for (edge, expected) in [
                    (
                        Position::Top,
                        Rect {
                            x,
                            y,
                            width,
                            height: h,
                        },
                    ),
                    (
                        Position::Bottom,
                        Rect {
                            x,
                            y: y + (height - h) as i32,
                            width,
                            height: h,
                        },
                    ),
                    (
                        Position::Left,
                        Rect {
                            x,
                            y,
                            width: w,
                            height,
                        },
                    ),
                    (
                        Position::Right,
                        Rect {
                            x: x + (width - w) as i32,
                            y,
                            width: w,
                            height,
                        },
                    ),
                    (
                        Position::Center,
                        Rect {
                            x: x + ((width - w) / 2) as i32,
                            y: y + ((height - h) / 2) as i32,
                            width: w,
                            height: h,
                        },
                    ),
                ] {
                    assert_eq!(geometry(screen, edge, percent), expected);
                }
            }
        }
    }
    #[test]
    fn toggle_keeps_one_window_and_returns_focus_only_on_explicit_hide() {
        let mut model = Model {
            window: Some(7),
            ..Default::default()
        };
        assert_eq!(model.toggle(true), Effect::Show);
        assert_eq!(model.focus_lost(false, true), Effect::None);
        assert_eq!(model.focus_lost(true, false), Effect::None);
        assert_eq!(model.toggle(false), Effect::Hide { return_focus: true });
        assert_eq!(model.window, Some(7));
        assert_eq!(model.toggle(true), Effect::Show);
        assert_eq!(
            model.focus_lost(true, true),
            Effect::Hide {
                return_focus: false
            }
        );
        assert_eq!(model.focus_lost(true, true), Effect::None);
        assert!(!model.visible);
        assert_eq!(model.toggle(false), Effect::Show);
        assert_eq!(
            model.toggle(false),
            Effect::Hide {
                return_focus: false
            }
        );
    }
    /// The slide follows `reduce-motion` like any other motion: `off`
    /// slides even where the system reduces motion or cannot say.
    #[test]
    fn the_slide_follows_reduce_motion_and_off_always_slides() {
        use kettle_config::ReduceMotion as R;
        assert!(animation_allowed(true, R::Auto, || true));
        assert!(!animation_allowed(true, R::Auto, || false));
        assert!(
            animation_allowed(true, R::Off, || false),
            "reduce-motion = off must slide"
        );
        assert!(animation_allowed(true, R::Off, || panic!("system queried")));
        assert!(!animation_allowed(true, R::On, || panic!("system queried")));
        assert!(!animation_allowed(false, R::Auto, || panic!(
            "system queried"
        )));
    }

    #[test]
    fn slide_reaches_exact_target_and_stays_there() {
        let now = Instant::now();
        let rect = Rect {
            x: -100,
            y: 20,
            width: 1000,
            height: 400,
        };
        let slide = Slide::new(1, rect, Screen::whole(rect), Position::Top, now);
        assert_eq!(slide.position(now), ((-100, -380), false));
        assert_eq!(
            slide.position(now + Duration::from_millis(150)),
            ((-100, 20), true)
        );
        assert_eq!(
            slide.position(now + Duration::from_secs(1)),
            ((-100, 20), true)
        );
    }

    /// A screen laid out like a 1080p Mac's: a 30 pt menu bar above the area
    /// a floating window may reach.
    fn menu_bar_screen(x: i32, y: i32) -> Screen {
        Screen {
            frame: Rect {
                x,
                y,
                width: 1920,
                height: 1080,
            },
            top: y + 30,
        }
    }

    /// The 6.0 render check: at the default top position the window was
    /// asked to slide from one height above y = 0 to y = 0, all of it in the
    /// band macOS clamps to the menu bar's bottom edge, so it sat at its final
    /// frame throughout. The target now is that edge, the start is wholly
    /// above the screen, and the slide lifts the window past the menu bar.
    /// The other edges keep their frames and need no lift.
    #[test]
    fn a_top_slide_starts_above_the_screen_and_settles_below_the_menu_bar() {
        let now = Instant::now();
        for (x, y) in [(0, 0), (-1920, 0), (0, -1080), (1920, 200)] {
            let screen = menu_bar_screen(x, y);
            let frame = screen.frame;
            for percent in [1, 40, 100] {
                let top = session_geometry(screen, Position::Top, percent, false);
                assert_eq!(
                    (top.x, top.y, top.width),
                    (x, y + 30, 1920),
                    "the window settles where macOS lets it, below the menu bar"
                );
                let slide = Slide::new(1, top, screen, Position::Top, now);
                assert!(slide.lifted, "{percent}%: a top slide crosses the menu bar");
                assert_eq!(slide.from, (x, y - top.height as i32));
                assert!(
                    slide.from.1 + top.height as i32 <= frame.y,
                    "the first frame shows none of the window"
                );
                assert_eq!(slide.position(now), (slide.from, false));
                assert_eq!(slide.position(now + SLIDE), ((x, y + 30), true));
                let ys: Vec<i32> = (0..=15)
                    .map(|i| slide.position(now + FRAME * i).0.1)
                    .collect();
                assert!(ys.windows(2).all(|w| w[0] <= w[1]), "it only moves down");
                let mut distinct = ys.clone();
                distinct.dedup();
                assert!(
                    distinct.len() >= 10,
                    "{percent}%: a visible slide, not one jump: {ys:?}"
                );
                assert!(
                    ys.iter().filter(|&&y_now| y_now < y + 30).count() >= 10,
                    "{percent}%: most frames sit above the clamp edge: {ys:?}"
                );
            }
            for edge in [
                Position::Bottom,
                Position::Left,
                Position::Right,
                Position::Center,
            ] {
                let target = session_geometry(screen, edge, 40, false);
                // Full-height side windows start below the menu bar too.
                let mut expected = geometry(frame, edge, 40);
                expected.y = expected.y.max(y + 30);
                assert_eq!(target, expected, "{edge:?} keeps its frame");
                let slide = Slide::new(1, target, screen, edge, now);
                assert!(!slide.lifted, "{edge:?} never crosses the menu bar");
                assert_eq!(slide.position(now + SLIDE), ((target.x, target.y), true));
            }
        }
        // Without a menu bar (other platforms, or one that hides) the window
        // settles at the screen's top, still sliding in from above it.
        let whole = Screen::whole(Rect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        });
        let top = session_geometry(whole, Position::Top, 40, false);
        assert_eq!((top.y, top.height), (0, 432));
        let slide = Slide::new(1, top, whole, Position::Top, now);
        assert_eq!(slide.from, (0, -432));
        assert!(slide.lifted);
        // A full-height window clamps like AppKit clamps it, at every edge.
        let screen = menu_bar_screen(0, 0);
        for edge in [Position::Left, Position::Right, Position::Center] {
            assert_eq!(session_geometry(screen, edge, 100, false).y, 30, "{edge:?}");
        }
        // A tall centered quick terminal starts 24pt above its clamped target
        // (inside the menu bar), so it must lift above the menu bar too.
        let tall_center = session_geometry(screen, Position::Center, 100, false);
        let center_slide = Slide::new(1, tall_center, screen, Position::Center, now);
        assert_eq!(center_slide.from.1, 6);
        assert!(center_slide.lifted);
    }

    #[derive(Default)]
    struct SlidingWindow(std::cell::RefCell<Vec<String>>);
    impl GeometryWindow for SlidingWindow {
        fn move_to(&self, position: winit::dpi::Position) {
            let p = position.to_logical::<f64>(1.0);
            self.0.borrow_mut().push(format!("move {} {}", p.x, p.y));
        }
        fn resize_to(&self, size: winit::dpi::Size) {
            let s = size.to_logical::<f64>(1.0);
            self.0
                .borrow_mut()
                .push(format!("resize {} {}", s.width, s.height));
        }
    }
    impl SlideWindow for SlidingWindow {
        fn set_lifted(&self, lifted: bool) {
            self.0.borrow_mut().push(format!("lifted {lifted}"));
        }
    }

    /// The slide lifts the window before placing it on the first frame, asks
    /// for a frame every [`FRAME`] while it moves, and once settled puts the
    /// window back at its level, clears itself and asks for nothing more, so
    /// a shown quick terminal costs no wakeups. A slide that never crosses
    /// the menu bar never changes the level.
    #[test]
    fn the_slide_lifts_first_steps_each_frame_and_then_stops_waking() {
        let screen = menu_bar_screen(0, 0);
        let start = Instant::now();
        for (edge, lifted) in [(Position::Top, true), (Position::Bottom, false)] {
            let target = session_geometry(screen, edge, 40, false);
            let window = SlidingWindow::default();
            let mut slide = Some(Slide::new(3, target, screen, edge, start));
            begin_slide(&window, slide.as_ref().unwrap(), target);
            let from = slide.as_ref().unwrap().from;
            let mut expected = Vec::new();
            if lifted {
                expected.push("lifted true".to_string());
            }
            expected.push(format!("move {} {}", from.0, from.1));
            expected.push(format!("resize {} {}", target.width, target.height));
            assert_eq!(*window.0.borrow(), expected, "{edge:?}: begin");
            window.0.borrow_mut().clear();

            let mut now = start;
            let mut steps = 0;
            while let Some(due) = step_slide(&mut slide, Some(&window), now) {
                assert_eq!(due, now + FRAME, "{edge:?}: one frame at a time");
                assert!(slide.is_some());
                now = due;
                steps += 1;
                assert!(steps <= 16, "{edge:?}: the slide must settle");
            }
            assert!(
                now >= start + SLIDE && now < start + SLIDE + FRAME,
                "{edge:?}"
            );
            assert!(slide.is_none(), "{edge:?}: settled");
            let calls = window.0.borrow().clone();
            assert_eq!(
                calls.len(),
                steps + 1 + usize::from(lifted),
                "{edge:?}: {calls:?}"
            );
            assert_eq!(
                calls[steps],
                format!("move {} {}", target.x, target.y),
                "{edge:?}: the last frame is the target"
            );
            assert_eq!(
                calls.iter().filter(|c| c.starts_with("lifted")).count(),
                usize::from(lifted),
                "{edge:?}: {calls:?}"
            );
            if lifted {
                assert_eq!(
                    calls.last().unwrap(),
                    "lifted false",
                    "lowered once it settles"
                );
            }
            window.0.borrow_mut().clear();
            assert_eq!(step_slide(&mut slide, Some(&window), now + SLIDE), None);
            assert!(window.0.borrow().is_empty(), "{edge:?}: idle once settled");
        }
        // The window can close mid-slide: the slide still runs out and stops.
        let target = session_geometry(screen, Position::Top, 40, false);
        let mut slide = Some(Slide::new(3, target, screen, Position::Top, start));
        assert!(step_slide::<SlidingWindow>(&mut slide, None, start).is_some());
        assert_eq!(
            step_slide::<SlidingWindow>(&mut slide, None, start + SLIDE),
            None
        );
        assert!(slide.is_none());
    }

    #[test]
    fn a_new_windows_slide_starts_at_its_first_frame() {
        let now = Instant::now();
        let rect = Rect {
            x: 0,
            y: 0,
            width: 1920,
            height: 480,
        };
        let screen = Screen::whole(Rect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        });
        let mut slide = Slide::for_new_window(7, rect, screen, Position::Top, now);
        let first = now + Duration::from_millis(140);
        assert!(slide.waiting_for_first_frame());
        assert_eq!(slide.position(first), ((0, -480), false));
        slide.first_frame(first);
        assert!(!slide.waiting_for_first_frame());
        let (mid, done) = slide.position(first + SLIDE / 2);
        assert!(!done);
        assert!(
            mid.1 > -480 && mid.1 < 0,
            "halfway is between the edge and the target: {mid:?}"
        );
        assert_eq!(slide.position(first + SLIDE), ((0, 0), true));
        // A later frame does not restart a running slide.
        slide.first_frame(first + Duration::from_millis(50));
        assert_eq!(slide.position(first + SLIDE), ((0, 0), true));
    }

    #[test]
    fn a_frame_from_before_the_show_does_not_start_the_slide() {
        let now = Instant::now();
        let rect = Rect {
            x: 0,
            y: 0,
            width: 800,
            height: 400,
        };
        let mut slide = Slide::for_new_window(7, rect, Screen::whole(rect), Position::Bottom, now);
        slide.first_frame(now - Duration::from_millis(5));
        assert!(slide.waiting_for_first_frame());
        assert_eq!(
            slide.position(now + Duration::from_millis(100)),
            ((0, 400), false)
        );
    }

    #[test]
    fn a_slide_without_a_first_frame_runs_after_the_wait_and_ends() {
        let now = Instant::now();
        let rect = Rect {
            x: 10,
            y: 20,
            width: 300,
            height: 200,
        };
        let slide = Slide::for_new_window(7, rect, Screen::whole(rect), Position::Left, now);
        assert_eq!(
            slide.position(now + SLIDE_FIRST_FRAME_WAIT),
            ((-290, 20), false)
        );
        assert_eq!(
            slide.position(now + SLIDE_FIRST_FRAME_WAIT + SLIDE),
            ((10, 20), true)
        );
    }

    #[test]
    fn a_late_first_frame_does_not_rewind_a_fallback_slide() {
        let now = Instant::now();
        let rect = Rect {
            x: 0,
            y: 0,
            width: 1920,
            height: 480,
        };
        let screen = Screen::whole(Rect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        });
        let mut slide = Slide::for_new_window(7, rect, screen, Position::Top, now);
        let late = now + SLIDE_FIRST_FRAME_WAIT + Duration::from_millis(60);
        let (before, done_before) = slide.position(late);
        assert!(!done_before);
        assert!(before.1 > -480 && before.1 < 0);
        slide.first_frame(late);
        let (after, _) = slide.position(late + Duration::from_millis(1));
        assert!(
            after.1 >= before.1,
            "late first frame must not rewind slide: before={before:?} after={after:?}"
        );
        assert_eq!(
            slide.position(now + SLIDE_FIRST_FRAME_WAIT + SLIDE),
            ((0, 0), true)
        );
    }
}
