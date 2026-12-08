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
    ConfirmDialogOverlay, ContextMenu, Overlay, OverlayMotion, Reveal, SearchOverlay,
    SettingsOverlay, TextFieldOverlay,
};

use crate::motion::Transition;
use crate::window_state::WindowState;

/// How far, in logical pixels, a menu or picker travels: down into place.
const MENU_TRAVEL: f32 = 8.0;
/// How far Settings travels: up into place.
const SETTINGS_TRAVEL: f32 = 16.0;
/// How far a confirmation dialog travels: up into place.
const CONFIRM_TRAVEL: f32 = 12.0;

/// Which menu is open. A different one in its place opens afresh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MenuKey {
    Context,
    Palette,
    Theme,
    Layout,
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
    /// The find bar's lane height, its travel, as it last showed.
    search_lane: f32,
    menu_shown: Option<MenuShown>,
    settings_shown: Option<(SettingsOverlay, Option<TextFieldOverlay>)>,
    confirm_shown: Option<ConfirmDialogOverlay>,
    search_shown: Option<SearchOverlay>,
}

/// What one frame needs to place its surfaces.
pub(crate) struct Frame {
    pub(crate) now: std::time::Instant,
    pub(crate) motion: bool,
    pub(crate) scale: f32,
    pub(crate) menu: Option<MenuKey>,
    /// The open find bar's lane height.
    pub(crate) search_lane: Option<f32>,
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
        } = *frame;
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
        if self.menu.is_closing()
            && !menu_open
            && let Some(shown) = self.menu_shown.take()
        {
            overlay.context_menu = Some(shown.menu);
            overlay.context_menu_parents = shown.parents;
            if overlay.text_field.is_none() && shown.field.is_some() {
                overlay.text_field = shown.field;
                field_owner = Some(FieldOwner::Menu);
            }
        }
        if self.settings.is_closing()
            && !settings_open
            && let Some((settings, field)) = self.settings_shown.take()
        {
            overlay.settings = Some(settings);
            if overlay.text_field.is_none() && field.is_some() {
                overlay.text_field = field;
                field_owner = Some(FieldOwner::Settings);
            }
        }
        if self.confirm.is_closing() && overlay.confirm_dialog.is_none() {
            overlay.confirm_dialog = self.confirm_shown.take();
        }
        if self.search.is_closing()
            && overlay.search.is_none()
            && let Some(mut search) = self.search_shown.take()
        {
            // The scrollbar's match ticks go with the matches.
            search.match_ticks.clear();
            overlay.search = Some(search);
        }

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
            self.menu_shown = None;
            self.settings_shown = None;
            self.confirm_shown = None;
            self.search_shown = None;
            return;
        }
        let picker = overlay
            .context_menu
            .as_ref()
            .is_some_and(|menu| menu.picker_header_height > 0.0);
        self.menu_shown = overlay.context_menu.take().map(|menu| MenuShown {
            menu,
            parents: std::mem::take(&mut overlay.context_menu_parents),
            field: if picker {
                overlay.text_field.take()
            } else {
                None
            },
        });
        self.settings_shown = overlay
            .settings
            .take()
            .map(|settings| (settings, overlay.text_field.take()));
        self.confirm_shown = overlay.confirm_dialog.take();
        self.search_shown = overlay.search.take();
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
        ] {
            transition.snap();
        }
        self.menu_shown = None;
        self.settings_shown = None;
        self.confirm_shown = None;
        self.search_shown = None;
    }

    #[cfg(test)]
    pub(crate) fn is_active(&self) -> bool {
        [self.menu, self.settings, self.confirm, self.search]
            .into_iter()
            .any(Transition::is_active)
    }
}

#[derive(Clone, Copy)]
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
}
