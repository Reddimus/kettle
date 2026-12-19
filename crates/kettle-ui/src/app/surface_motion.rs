//! Open and close transitions for the window's overlay surfaces: the picker
//! or context menu, Settings, the confirmation dialog and the find bar.
//!
//! Each frame compares what the overlay projection shows with what the last
//! frame showed. An open eases the surface in from part of the way there; a
//! close keeps drawing what the surface last showed, easing it out, while
//! input already goes wherever it goes with the surface closed. The renderer
//! applies the resulting [`kettle_render::Reveal`]s after layout, so hit
//! tests, accessibility and layout never see them.

use kettle_render::{
    ConfirmDialogOverlay, ContextMenu, MediaLanePanel, Overlay, OverlayMotion, Rect4, Reveal,
    SearchOverlay, SettingsOverlay, TextFieldOverlay,
};

use crate::motion::Transition;
use crate::window_state::WindowState;

/// How far, in logical pixels, a menu or picker travels: down into place.
const MENU_TRAVEL: f32 = 8.0;
/// How far Settings travels: up into place.
const SETTINGS_TRAVEL: f32 = 16.0;
/// How far a confirmation dialog travels: up into place.
const CONFIRM_TRAVEL: f32 = 12.0;
/// How far the centered floating media viewer travels: up into place.
const MEDIA_VIEWER_TRAVEL: f32 = 10.0;

/// Which menu is open. A different one in its place opens afresh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MenuKey {
    Context,
    Palette,
    Theme,
    Layout,
    GlobalSearch,
    Ssh,
}

impl MenuKey {
    pub(crate) fn of(ws: &WindowState) -> Option<Self> {
        if ws.context_menu.is_some() {
            Some(Self::Context)
        } else if ws.palette_input.is_some() {
            Some(Self::Palette)
        } else if ws.theme_picker_input.is_some() {
            Some(Self::Theme)
        } else if ws.layout_picker_input.is_some() {
            Some(Self::Layout)
        } else if ws.global_search_input.is_some() {
            Some(Self::GlobalSearch)
        } else if ws.ssh_input.is_some() {
            Some(Self::Ssh)
        } else {
            None
        }
    }
}

/// What the open menu drew: every level, and a picker's query field.
struct MenuShown {
    menu: ContextMenu,
    parents: Vec<ContextMenu>,
    field: Option<TextFieldOverlay>,
}

/// The window's surface transitions, and what each surface last drew.
#[derive(Default)]
pub(crate) struct SurfaceMotion {
    menu: Transition,
    menu_key: Option<MenuKey>,
    settings: Transition,
    confirm: Transition,
    search: Transition,
    media_viewer: Transition,
    media_viewer_fullscreen: bool,
    /// The find bar's lane height, its travel, as it last showed.
    search_lane: f32,
    menu_shown: Option<MenuShown>,
    settings_shown: Option<(SettingsOverlay, Option<TextFieldOverlay>)>,
    confirm_shown: Option<ConfirmDialogOverlay>,
    search_shown: Option<SearchOverlay>,
    media_viewer_shown: Option<(MediaLanePanel, Rect4)>,
    field_owner: Option<FieldOwner>,
    /// The horizontal tab strip's reflow when a tab opens or closes.
    pub(crate) tabs: TabMotion,
}

/// What one frame needs to place its surfaces.
pub(crate) struct Frame {
    pub(crate) now: std::time::Instant,
    pub(crate) motion: bool,
    pub(crate) scale: f32,
    pub(crate) menu: Option<MenuKey>,
    /// The open find bar's lane height.
    pub(crate) search_lane: Option<f32>,
    /// Whether the active media viewer fills the window in fullscreen mode.
    pub(crate) media_viewer_fullscreen: bool,
}

impl SurfaceMotion {
    /// Follow this frame's `overlay`: start a transition at each surface
    /// that opened or closed, put back what a closing surface last drew,
    /// and set every surface's reveal.
    pub(crate) fn apply(&mut self, overlay: &mut Overlay, frame: &Frame) {
        let Frame {
            now,
            motion,
            scale,
            menu: menu_key,
            search_lane,
            media_viewer_fullscreen,
        } = *frame;
        self.media_viewer_fullscreen = media_viewer_fullscreen;
        if let Some(lane) = search_lane {
            self.search_lane = lane;
        }

        let menu_open = overlay.context_menu.is_some();
        let key = menu_key.filter(|_| menu_open);
        if key.is_some() && self.menu_key.is_some() && key != self.menu_key {
            self.menu.reopen(now, motion);
            self.menu_shown = None;
        } else {
            self.menu.sync(menu_open, now, motion);
        }
        self.menu_key = key;
        self.settings.sync(overlay.settings.is_some(), now, motion);
        self.confirm
            .sync(overlay.confirm_dialog.is_some(), now, motion);
        self.search.sync(overlay.search.is_some(), now, motion);
        let viewer_open = !media_viewer_fullscreen
            && overlay.media_viewer_rect.is_some()
            && overlay
                .media_lanes
                .iter()
                .any(|lane| lane.pin_label.is_some());
        if media_viewer_fullscreen {
            self.media_viewer.snap();
            self.media_viewer_shown = None;
        } else {
            self.media_viewer.sync(viewer_open, now, motion);
        }

        let picker_open = overlay
            .context_menu
            .as_ref()
            .is_some_and(|menu| menu.picker_header_height > 0.0);
        let settings_open = overlay.settings.is_some();
        let mut field_owner = if picker_open {
            Some(FieldOwner::Menu)
        } else if settings_open {
            Some(FieldOwner::Settings)
        } else {
            None
        };
        if self.menu.is_closing() && !menu_open {
            if let Some(shown) = self.menu_shown.take() {
                overlay.context_menu = Some(shown.menu);
                overlay.context_menu_parents = shown.parents;
                if overlay.text_field.is_none() && shown.field.is_some() {
                    overlay.text_field = shown.field;
                    field_owner = Some(FieldOwner::Menu);
                }
            } else {
                self.menu.snap();
            }
        }
        if self.settings.is_closing() && !settings_open {
            if let Some((settings, field)) = self.settings_shown.take() {
                overlay.settings = Some(settings);
                if overlay.text_field.is_none() && field.is_some() {
                    overlay.text_field = field;
                    field_owner = Some(FieldOwner::Settings);
                }
            } else {
                self.settings.snap();
            }
        }
        if self.confirm.is_closing() && overlay.confirm_dialog.is_none() {
            if let Some(confirm) = self.confirm_shown.take() {
                overlay.confirm_dialog = Some(confirm);
            } else {
                self.confirm.snap();
            }
        }
        if self.search.is_closing() && overlay.search.is_none() {
            if let Some(mut search) = self.search_shown.take() {
                // The scrollbar's match ticks go with the matches.
                search.match_ticks.clear();
                overlay.search = Some(search);
            } else {
                self.search.snap();
            }
        }
        if self.media_viewer.is_closing() && !viewer_open {
            if let Some((lane, rect)) = self.media_viewer_shown.take()
                && !overlay.media_lanes.iter().any(|l| l.pane == lane.pane)
            {
                overlay.media_lanes.push(lane);
                overlay.media_viewer_rect = Some(rect);
            } else {
                // When nothing was kept or the viewer was pinned into a lane
                // for the same pane, do not replay the closing modal.
                self.media_viewer.snap();
            }
        }
        self.field_owner = if motion { field_owner } else { None };

        let reveal = |transition: Transition, travel: (f32, f32)| {
            let shown = transition.shown(now);
            let rest = 1.0 - shown;
            Reveal {
                opacity: shown,
                offset: (travel.0 * rest, travel.1 * rest),
                closing: transition.is_closing(),
            }
        };
        let menu = reveal(self.menu, (0.0, -MENU_TRAVEL * scale));
        let settings = reveal(self.settings, (0.0, SETTINGS_TRAVEL * scale));
        overlay.motion = OverlayMotion {
            menu,
            settings,
            confirm: reveal(self.confirm, (0.0, CONFIRM_TRAVEL * scale)),
            search: reveal(self.search, (0.0, self.search_lane)),
            media_viewer: reveal(self.media_viewer, (0.0, MEDIA_VIEWER_TRAVEL * scale)),
            text_field: match field_owner {
                Some(FieldOwner::Menu) => menu,
                Some(FieldOwner::Settings) => settings,
                None => Reveal::SHOWN,
            },
        };
    }

    /// Keep what `overlay` drew, for a close to fade out. Moved, not copied:
    /// the frame is done with it. Nothing is kept without `motion`.
    pub(crate) fn keep(&mut self, overlay: &mut Overlay, motion: bool) {
        if !motion {
            self.field_owner = None;
            self.menu_shown = None;
            self.settings_shown = None;
            self.confirm_shown = None;
            self.search_shown = None;
            self.media_viewer_shown = None;
            return;
        }
        let field_owner = self.field_owner.take();
        self.menu_shown = overlay.context_menu.take().map(|menu| MenuShown {
            menu,
            parents: std::mem::take(&mut overlay.context_menu_parents),
            field: (field_owner == Some(FieldOwner::Menu))
                .then(|| overlay.text_field.take())
                .flatten(),
        });
        self.settings_shown = overlay.settings.take().map(|settings| {
            (
                settings,
                (field_owner == Some(FieldOwner::Settings))
                    .then(|| overlay.text_field.take())
                    .flatten(),
            )
        });
        self.confirm_shown = overlay.confirm_dialog.take();
        self.search_shown = overlay.search.take();
        self.media_viewer_shown = (!self.media_viewer_fullscreen)
            .then(|| {
                overlay.media_viewer_rect.take().and_then(|rect| {
                    let index = overlay
                        .media_lanes
                        .iter()
                        .position(|lane| lane.pin_label.is_some())?;
                    Some((overlay.media_lanes.remove(index), rect))
                })
            })
            .flatten();
    }

    /// Advance every transition at `now`, returning `(needs_redraw,
    /// next_wake)`. Settled surfaces need neither.
    pub(crate) fn poll(
        &mut self,
        now: std::time::Instant,
        motion: bool,
    ) -> (bool, Option<std::time::Instant>) {
        let mut redraw = false;
        let mut wake: Option<std::time::Instant> = None;
        for transition in [
            &mut self.menu,
            &mut self.settings,
            &mut self.confirm,
            &mut self.search,
            &mut self.media_viewer,
            &mut self.tabs.transition,
        ] {
            let (due, next) = transition.poll(now, motion);
            redraw |= due;
            if let Some(next) = next {
                wake = Some(wake.map_or(next, |current| current.min(next)));
            }
        }
        (redraw, wake)
    }

    /// End every transition where it is headed, and forget what the
    /// surfaces showed: the window stopped drawing.
    pub(crate) fn snap(&mut self) {
        for transition in [
            &mut self.menu,
            &mut self.settings,
            &mut self.confirm,
            &mut self.search,
            &mut self.media_viewer,
            &mut self.tabs.transition,
        ] {
            transition.snap();
        }
        self.tabs.drawn.clear();
        self.field_owner = None;
        self.menu_shown = None;
        self.settings_shown = None;
        self.confirm_shown = None;
        self.search_shown = None;
        self.media_viewer_shown = None;
    }

    #[cfg(test)]
    pub(crate) fn is_active(&self) -> bool {
        [
            self.menu,
            self.settings,
            self.confirm,
            self.search,
            self.media_viewer,
            self.tabs.transition,
        ]
        .into_iter()
        .any(Transition::is_active)
    }
}

/// The horizontal tab strip's reflow when a tab opens or closes. Every tab
/// moves and resizes from where the last frame drew it to its new place, a
/// new tab grows in from the tab before it, and the tabs after a closed one
/// close the gap. A tab is known by its focused pane, which an open or a
/// close elsewhere in the strip leaves alone.
#[derive(Default)]
pub(crate) struct TabMotion {
    transition: Transition,
    /// Each tab's `(key, x, width)` when the reflow started.
    from: Vec<(u64, f32, f32)>,
    /// Each tab's `(key, x, width)` as the last frame drew it.
    drawn: Vec<(u64, f32, f32)>,
}

impl TabMotion {
    /// Before a frame: start a reflow from where the last frame drew the
    /// tabs when their number changed since. Nothing to start from (the
    /// strip was hidden) starts nothing.
    pub(crate) fn sync(&mut self, tabs: usize, now: std::time::Instant, motion: bool) {
        if !motion {
            self.transition.snap();
        } else if !self.drawn.is_empty() && tabs != self.drawn.len() {
            std::mem::swap(&mut self.from, &mut self.drawn);
            self.transition.reopen(now, true);
        }
    }

    /// After laying out a frame's strip: remember where each tab is drawn.
    /// Reuses its storage, so a settled strip allocates nothing.
    pub(crate) fn remember(&mut self, tabs: impl Iterator<Item = (u64, kettle_render::Rect4)>) {
        self.drawn.clear();
        self.drawn
            .extend(tabs.map(|(key, rect)| (key, rect.0, rect.2)));
    }

    /// Forget the strip: it is hidden, vertical, or not drawn.
    pub(crate) fn forget(&mut self) {
        self.transition.snap();
        self.drawn.clear();
    }

    /// Where the tab `key` laid out at `x` and `width` is drawn at `now`.
    /// `previous` carries the tab before it, drawn and laid out, as
    /// `(drawn right edge, laid-out right edge)`. A tab parked out of view
    /// is not moved.
    pub(crate) fn place(
        &self,
        key: u64,
        (x, width): (f32, f32),
        parked: f32,
        now: std::time::Instant,
        previous: &mut Option<(f32, f32)>,
    ) -> (f32, f32) {
        if !self.transition.is_active() || x == parked {
            *previous = None;
            return (x, width);
        }
        let k = self.transition.shown(now);
        let lerp = |from: f32, to: f32| from + (to - from) * k;
        let placed = match self.from.iter().find(|tab| tab.0 == key) {
            Some(&(_, from_x, from_w)) if from_x != parked => {
                (lerp(from_x, x), lerp(from_w, width))
            }
            Some(_) => (x, width),
            // A new tab grows from the right edge of the tab before it,
            // keeping the gap the layout puts between them.
            None => (
                previous.map_or(x, |(drawn, laid_out)| drawn + (x - laid_out)),
                width * k,
            ),
        };
        *previous = Some((placed.0 + placed.1, x + width));
        placed
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FieldOwner {
    Menu,
    Settings,
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::motion::transition::{CLOSE, FRAME, OPEN};

    fn menu(picker: bool) -> ContextMenu {
        ContextMenu {
            status: None,
            picker_header_height: if picker { 40.0 } else { 0.0 },
            picker_footer: None,
            anchor: (10.0, 10.0),
            rows: Vec::new(),
            highlight: 0,
            scroll_offset: 0,
            panel_w_clamped: 0.0,
            panel_h_clamped: 0.0,
            a11y_label: None,
        }
    }

    fn field() -> TextFieldOverlay {
        TextFieldOverlay {
            picker_header: true,
            placeholder: String::new(),
            text: "query".into(),
            cursor_byte: 5,
            selection: None,
            horizontal_scroll: 0,
            rect: (0.0, 0.0, 100.0, 20.0),
            prefix: String::new(),
            hint: String::new(),
            accent_palette: 4,
        }
    }

    fn at(now: Instant, motion: bool, menu: Option<MenuKey>) -> Frame {
        Frame {
            now,
            motion,
            scale: 2.0,
            menu,
            search_lane: None,
            media_viewer_fullscreen: false,
        }
    }

    /// What one frame draws: its reveals, whether a menu and Settings are
    /// drawn, and whether a modal holds the keyboard.
    struct Drawn {
        motion: OverlayMotion,
        menu: bool,
        field: bool,
        settings: bool,
        owns_focus: bool,
    }

    fn draw(surfaces: &mut SurfaceMotion, mut overlay: Overlay, frame: &Frame) -> Drawn {
        surfaces.apply(&mut overlay, frame);
        let drawn = Drawn {
            motion: overlay.motion,
            menu: overlay.context_menu.is_some(),
            field: overlay.text_field.is_some(),
            settings: overlay.settings.is_some(),
            owns_focus: overlay.modal_owns_focus(),
        };
        surfaces.keep(&mut overlay, frame.motion);
        drawn
    }

    fn with_menu(picker: bool) -> Overlay {
        Overlay {
            context_menu: Some(menu(picker)),
            text_field: picker.then(field),
            ..Overlay::default()
        }
    }

    #[test]
    fn a_menu_eases_in_on_its_first_frame_and_out_after_it_closes() {
        let t0 = Instant::now();
        let mut surfaces = SurfaceMotion::default();
        let key = Some(MenuKey::Context);
        let open = draw(&mut surfaces, with_menu(false), &at(t0, true, key));
        // The first frame shows the menu, part of the way down into place.
        assert!(open.menu && open.owns_focus);
        assert!((0.5..1.0).contains(&open.motion.menu.opacity));
        assert!(open.motion.menu.offset.1 < 0.0);
        assert!(!open.motion.menu.closing);
        assert!(open.motion.settings.is_shown() || !open.settings);
        assert_eq!(surfaces.poll(t0, true), (false, Some(t0 + FRAME)));

        let t1 = t0 + OPEN;
        assert_eq!(surfaces.poll(t1, true), (true, None));
        let settled = draw(&mut surfaces, with_menu(false), &at(t1, true, key));
        assert_eq!(settled.motion.menu, Reveal::SHOWN);
        assert_eq!(surfaces.poll(t1, true), (false, None));

        // Closed: the window draws what the menu showed, fading, and the
        // keyboard is already back with the terminal.
        let t2 = t1 + Duration::from_secs(1);
        let closing = draw(&mut surfaces, Overlay::default(), &at(t2, true, None));
        assert!(closing.menu && !closing.owns_focus);
        assert!(closing.motion.menu.closing);
        assert!((0.5..1.0).contains(&closing.motion.menu.opacity));
        assert!(surfaces.is_active());

        let t3 = t2 + CLOSE;
        assert_eq!(surfaces.poll(t3, true), (true, None));
        let gone = draw(&mut surfaces, Overlay::default(), &at(t3, true, None));
        assert!(!gone.menu);
        assert!(!gone.motion.menu.closing);
        // Settled: no frame, no timer.
        assert!(!surfaces.is_active());
        assert_eq!(
            surfaces.poll(t3 + Duration::from_secs(5), true),
            (false, None)
        );
    }

    #[test]
    fn reduced_motion_snaps_open_and_closed_and_keeps_nothing() {
        let t0 = Instant::now();
        let mut surfaces = SurfaceMotion::default();
        let key = Some(MenuKey::Palette);
        let open = draw(&mut surfaces, with_menu(true), &at(t0, false, key));
        assert_eq!(open.motion.menu, Reveal::SHOWN);
        assert_eq!(open.motion.text_field, Reveal::SHOWN);
        assert_eq!(surfaces.poll(t0, false), (false, None));
        assert!(surfaces.menu_shown.is_none());
        let closed = draw(&mut surfaces, Overlay::default(), &at(t0, false, None));
        assert!(!closed.menu && !closed.field);
        assert!(!surfaces.is_active());
        assert_eq!(surfaces.poll(t0, false), (false, None));
    }

    #[test]
    fn a_pickers_query_field_moves_and_fades_with_it() {
        let t0 = Instant::now();
        let mut surfaces = SurfaceMotion::default();
        let key = Some(MenuKey::Palette);
        let open = draw(&mut surfaces, with_menu(true), &at(t0, true, key));
        assert_eq!(open.motion.text_field, open.motion.menu);
        let t1 = t0 + OPEN;
        surfaces.poll(t1, true);
        draw(&mut surfaces, with_menu(true), &at(t1, true, key));
        let closing = draw(&mut surfaces, Overlay::default(), &at(t1, true, None));
        assert!(closing.menu && closing.field);
        assert!(closing.motion.text_field.closing);
        assert_eq!(closing.motion.text_field, closing.motion.menu);
    }

    #[test]
    fn another_menu_in_the_same_place_opens_afresh() {
        let t0 = Instant::now();
        let mut surfaces = SurfaceMotion::default();
        draw(
            &mut surfaces,
            with_menu(true),
            &at(t0, true, Some(MenuKey::Palette)),
        );
        let t1 = t0 + OPEN;
        surfaces.poll(t1, true);
        let settled = draw(
            &mut surfaces,
            with_menu(true),
            &at(t1, true, Some(MenuKey::Palette)),
        );
        assert_eq!(settled.motion.menu, Reveal::SHOWN);
        let theme = draw(
            &mut surfaces,
            with_menu(true),
            &at(t1, true, Some(MenuKey::Theme)),
        );
        assert!(theme.motion.menu.opacity < 1.0 && !theme.motion.menu.closing);
    }

    #[test]
    fn settings_rise_into_place_and_keep_their_field_as_they_close() {
        let t0 = Instant::now();
        let mut surfaces = SurfaceMotion::default();
        let settings = || Overlay {
            settings: Some(SettingsOverlay::default()),
            text_field: Some(field()),
            ..Overlay::default()
        };
        let open = draw(&mut surfaces, settings(), &at(t0, true, None));
        assert!(open.motion.settings.offset.1 > 0.0);
        assert_eq!(open.motion.text_field, open.motion.settings);
        assert!(open.owns_focus);
        let t1 = t0 + OPEN;
        surfaces.poll(t1, true);
        draw(&mut surfaces, settings(), &at(t1, true, None));
        let closing = draw(&mut surfaces, Overlay::default(), &at(t1, true, None));
        assert!(closing.settings && closing.field && !closing.owns_focus);
        assert!(closing.motion.settings.closing);
    }

    fn lane(pin_label: Option<&str>, rect: Rect4) -> MediaLanePanel {
        MediaLanePanel {
            pin_label: pin_label.map(str::to_string),
            focused: false,
            focused_control: None,
            pane: 1,
            rect,
            collapsed: false,
            title: "card".into(),
            detail: "image".into(),
            sender: kettle_render::MediaLaneSender::default(),
            hint: String::new(),
            position: (1, 1),
            page: None,
            document: false,
            image: None,
            status: String::new(),
            canvas: kettle_render::MediaCanvas::Theme,
            open_outside: false,
            open_outside_label: None,
            mode: kettle_render::MediaLaneMode::Rendered,
            source: None,
            copy: false,
            reload: false,
            notice: None,
            view: kettle_render::MediaViewport::default(),
            tile: None,
            edge: None,
            play: None,
            play_feedback: None,
            sound: None,
            frame: None,
            scrubber: None,
        }
    }

    #[test]
    fn centered_media_viewer_eases_in_out_and_snaps_on_pin_or_reduced_motion() {
        let t0 = Instant::now();
        let mut surfaces = SurfaceMotion::default();
        let viewer_overlay = || Overlay {
            media_viewer_rect: Some((80.0, 60.0, 640.0, 480.0)),
            media_lanes: vec![lane(Some("Pin"), (80.0, 60.0, 640.0, 480.0))],
            ..Overlay::default()
        };
        let open = draw(&mut surfaces, viewer_overlay(), &at(t0, true, None));
        assert!(open.motion.media_viewer.opacity < 1.0 && open.motion.media_viewer.offset.1 > 0.0);
        let t1 = t0 + OPEN;
        surfaces.poll(t1, true);
        let settled = draw(&mut surfaces, viewer_overlay(), &at(t1, true, None));
        assert_eq!(settled.motion.media_viewer, Reveal::SHOWN);
        // Closing animates the remembered viewer out cleanly.
        let mut closing = Overlay::default();
        surfaces.apply(&mut closing, &at(t1, true, None));
        assert!(closing.motion.media_viewer.closing);
        assert!(closing.media_viewer_rect.is_some() && closing.media_lanes.len() == 1);
        surfaces.keep(&mut closing, true);
        // Pinning into a pane lane snaps instead of playing a closing animation.
        let t2 = t1 + CLOSE;
        surfaces.poll(t2, true);
        draw(&mut surfaces, viewer_overlay(), &at(t2, true, None));
        let t3 = t2 + OPEN;
        surfaces.poll(t3, true);
        draw(&mut surfaces, viewer_overlay(), &at(t3, true, None));
        let mut pinned = Overlay {
            media_lanes: vec![lane(None, (0.0, 300.0, 800.0, 260.0))],
            ..Overlay::default()
        };
        surfaces.apply(&mut pinned, &at(t3, true, None));
        assert!(!pinned.motion.media_viewer.closing);
        assert!(pinned.media_viewer_rect.is_none());
        for opening in [false, true] {
            let mut reduced = SurfaceMotion::default();
            if opening {
                draw(&mut reduced, viewer_overlay(), &at(t3, true, None));
            }
            let snapped = draw(&mut reduced, viewer_overlay(), &at(t3 + FRAME, false, None));
            assert_eq!(snapped.motion.media_viewer, Reveal::SHOWN);
            assert!(!reduced.is_active());
        }
    }

    const PARKED: f32 = -100_000.0;

    /// Lay out `tabs` (key, x, width) through `motion` at `now`, as the
    /// strip does: in order, each after the one before it.
    fn lay_out(motion: &TabMotion, tabs: &[(u64, f32, f32)], now: Instant) -> Vec<(f32, f32)> {
        let mut previous = None;
        tabs.iter()
            .map(|&(key, x, w)| motion.place(key, (x, w), PARKED, now, &mut previous))
            .collect()
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.01
    }

    #[test]
    fn a_new_tab_grows_in_after_the_last_and_the_others_make_room() {
        let t0 = Instant::now();
        let mut motion = TabMotion::default();
        let two = [(1, 0.0, 300.0), (2, 300.0, 300.0)];
        motion.remember(two.iter().map(|&(key, x, w)| (key, (x, 0.0, w, 30.0))));
        // Unchanged, the strip is where the layout puts it.
        motion.sync(2, t0, true);
        assert_eq!(
            lay_out(&motion, &two, t0),
            vec![(0.0, 300.0), (300.0, 300.0)]
        );

        let three = [(1, 0.0, 200.0), (2, 200.0, 200.0), (3, 400.0, 200.0)];
        motion.sync(3, t0, true);
        let first = lay_out(&motion, &three, t0);
        // The new tab shows on the input's own frame, already part grown,
        // flush against the tab before it, and the strip still ends at its
        // end.
        let (x, w) = first[2];
        assert!(w > 100.0 && w < 200.0, "{w}");
        assert!(close(x, first[1].0 + first[1].1));
        assert!(close(x + w, 600.0));
        // The others are part of the way to their new widths.
        assert!(first[0].1 < 300.0 && first[0].1 > 200.0);

        let settled = t0 + crate::motion::transition::OPEN;
        let mut surfaces = SurfaceMotion {
            tabs: motion,
            ..SurfaceMotion::default()
        };
        assert_eq!(surfaces.poll(settled, true), (true, None));
        assert_eq!(
            lay_out(&surfaces.tabs, &three, settled),
            vec![(0.0, 200.0), (200.0, 200.0), (400.0, 200.0)]
        );
        assert_eq!(surfaces.poll(settled, true), (false, None));
    }

    #[test]
    fn the_tabs_after_a_closed_one_close_the_gap() {
        let t0 = Instant::now();
        let mut motion = TabMotion::default();
        let three = [(1, 0.0, 120.0), (2, 120.0, 120.0), (3, 240.0, 120.0)];
        motion.remember(three.iter().map(|&(key, x, w)| (key, (x, 0.0, w, 30.0))));
        let two = [(1, 0.0, 120.0), (3, 120.0, 120.0)];
        motion.sync(2, t0, true);
        let first = lay_out(&motion, &two, t0);
        assert_eq!(first[0], (0.0, 120.0));
        // The third tab slides left from where it was, not all at once.
        assert!(first[1].0 > 120.0 && first[1].0 < 240.0, "{:?}", first[1]);
        let later = lay_out(&motion, &two, t0 + Duration::from_millis(60));
        assert!(later[1].0 < first[1].0);
    }

    #[test]
    fn tabs_snap_under_reduced_motion_and_parked_tabs_stay_put() {
        let t0 = Instant::now();
        let mut motion = TabMotion::default();
        let two = [(1, 0.0, 300.0), (2, 300.0, 300.0)];
        motion.remember(two.iter().map(|&(key, x, w)| (key, (x, 0.0, w, 30.0))));
        let three = [(1, 0.0, 200.0), (2, PARKED, 200.0), (3, 200.0, 200.0)];
        motion.sync(3, t0, false);
        assert_eq!(
            lay_out(&motion, &three, t0),
            vec![(0.0, 200.0), (PARKED, 200.0), (200.0, 200.0)]
        );
        motion.sync(3, t0, true);
        motion.remember(two.iter().map(|&(key, x, w)| (key, (x, 0.0, w, 30.0))));
        motion.sync(3, t0, true);
        let placed = lay_out(&motion, &three, t0);
        assert_eq!(placed[1], (PARKED, 200.0));
        motion.remember(three.iter().map(|&(key, x, w)| (key, (x, 0.0, w, 30.0))));
        motion.sync(3, t0, false);
        assert!(!motion.transition.is_active());
        // A hidden strip has nothing to reflow from.
        motion.forget();
        motion.sync(5, t0, true);
        assert!(!motion.transition.is_active());
    }

    #[test]
    fn a_window_that_stops_drawing_forgets_its_closing_surfaces() {
        let t0 = Instant::now();
        let mut surfaces = SurfaceMotion::default();
        let key = Some(MenuKey::Context);
        draw(&mut surfaces, with_menu(false), &at(t0, true, key));
        surfaces.snap();
        assert!(!surfaces.is_active());
        let closed = draw(&mut surfaces, Overlay::default(), &at(t0, true, None));
        assert!(!closed.menu);
    }

    #[test]
    fn closing_picker_does_not_steal_settings_text_field() {
        let t0 = Instant::now();
        let mut surfaces = SurfaceMotion::default();
        let key = Some(MenuKey::Palette);
        draw(&mut surfaces, with_menu(true), &at(t0, true, key));
        let t1 = t0 + OPEN;
        surfaces.poll(t1, true);
        draw(&mut surfaces, with_menu(true), &at(t1, true, key));

        let mut settings_field = field();
        settings_field.text = "settings".into();
        let mut overlay = Overlay {
            settings: Some(SettingsOverlay::default()),
            text_field: Some(settings_field),
            ..Overlay::default()
        };
        surfaces.apply(&mut overlay, &at(t1, true, None));
        assert!(overlay.context_menu.is_some());
        assert_eq!(overlay.motion.text_field, overlay.motion.settings);
        surfaces.keep(&mut overlay, true);
        assert!(surfaces.field_owner.is_none());
        assert!(
            surfaces
                .menu_shown
                .as_ref()
                .is_some_and(|m| m.field.is_none())
        );
        assert_eq!(
            surfaces
                .settings_shown
                .as_ref()
                .and_then(|(_, f)| f.as_ref())
                .map(|f| f.text.as_str()),
            Some("settings")
        );
        let closing = draw(
            &mut surfaces,
            Overlay::default(),
            &at(t1 + FRAME, true, None),
        );
        assert!(closing.settings && closing.field);
    }

    #[test]
    fn forget_and_empty_closing_transitions_snap_immediately() {
        let t0 = Instant::now();
        let mut tabs = TabMotion::default();
        tabs.remember([(1, (0.0, 0.0, 100.0, 20.0)), (2, (100.0, 0.0, 100.0, 20.0))].into_iter());
        tabs.sync(3, t0, true);
        assert!(tabs.transition.is_active());
        tabs.forget();
        assert!(!tabs.transition.is_active());

        for opened in [
            with_menu(false),
            Overlay {
                settings: Some(SettingsOverlay::default()),
                ..Overlay::default()
            },
            Overlay {
                confirm_dialog: Some(ConfirmDialogOverlay::default()),
                ..Overlay::default()
            },
            Overlay {
                media_viewer_rect: Some((0.0, 0.0, 100.0, 100.0)),
                media_lanes: vec![lane(Some("Pin"), (0.0, 0.0, 100.0, 100.0))],
                ..Overlay::default()
            },
        ] {
            let mut surfaces = SurfaceMotion::default();
            draw(&mut surfaces, opened, &at(t0, true, Some(MenuKey::Context)));
            surfaces.snap();
            let closed = draw(
                &mut surfaces,
                Overlay::default(),
                &at(t0 + FRAME, true, None),
            );
            assert!(!closed.menu && !closed.settings && !surfaces.is_active());
        }
    }
}
