//! System motion preferences and explicit user overrides.

#[cfg(any(target_os = "linux", all(test, unix)))]
mod gnome_local;
pub(crate) mod transition;

pub(crate) use transition::Transition;

/// A desktop setting as its watch last read it.
#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reading<T> {
    /// No answer yet: the watcher is still connecting or reading.
    Pending,
    /// No answer to be had: no portal or `gsettings`, one without the key,
    /// a value of the wrong type, or a portal that went away.
    Unavailable,
    Value(T),
}

// Only the Linux chain and the Unix tests of its local GNOME read use these.
#[cfg(any(target_os = "linux", all(test, unix)))]
impl<T> Reading<T> {
    /// This reading, or where it is unavailable, `other`'s.
    pub(crate) fn or_else(self, other: impl FnOnce() -> Self) -> Self {
        match self {
            Self::Unavailable => other(),
            reading => reading,
        }
    }
}

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Preference {
    /// The desktop has not answered yet, and motion waits for it. Each
    /// portal call gives up after two seconds.
    #[default]
    Pending,
    /// The desktop has no motion preference, so motion is allowed.
    Unknown,
    Normal,
    Reduced,
}

#[cfg(any(target_os = "linux", test))]
impl Preference {
    pub(crate) fn from_portal(value: u32) -> Self {
        if value == 1 {
            Self::Reduced
        } else {
            Self::Normal
        }
    }

    /// The portal's `reduced-motion`, falling through to GNOME's
    /// `enable-animations` both when the portal key is unavailable and when
    /// the portal reports `0` ("no preference").
    pub(crate) fn resolve(portal: Reading<u32>, gnome: impl FnOnce() -> Reading<bool>) -> Self {
        match portal {
            Reading::Value(1) => Self::Reduced,
            Reading::Value(0) => match gnome() {
                Reading::Value(false) => Self::Reduced,
                Reading::Value(true) | Reading::Unavailable => Self::Normal,
                Reading::Pending => Self::Pending,
            },
            Reading::Value(value) => Self::from_portal(value),
            Reading::Pending => Self::Pending,
            Reading::Unavailable => match gnome() {
                Reading::Value(true) => Self::Normal,
                Reading::Value(false) => Self::Reduced,
                Reading::Pending => Self::Pending,
                Reading::Unavailable => Self::Unknown,
            },
        }
    }

    /// The Linux preference: the portal's `reduced-motion`; where it has
    /// none, GNOME's `enable-animations` through the portal; and where the
    /// portal has neither, GNOME's own (`gnome_local`), so a session with no
    /// portal still follows GNOME.
    #[cfg(any(target_os = "linux", all(test, unix)))]
    pub(crate) fn linux(
        portal: Reading<u32>,
        gnome_portal: impl FnOnce() -> Reading<bool>,
        gnome_local: impl FnOnce() -> Reading<bool>,
    ) -> Self {
        Self::resolve(portal, || gnome_portal().or_else(gnome_local))
    }

    fn allows(self) -> bool {
        matches!(self, Self::Normal | Self::Unknown)
    }
}

pub(crate) fn allowed(mode: kettle_config::ReduceMotion, system: impl FnOnce() -> bool) -> bool {
    match mode {
        kettle_config::ReduceMotion::On => false,
        kettle_config::ReduceMotion::Off => true,
        kettle_config::ReduceMotion::Auto => system(),
    }
}

/// Standard cubic ease-out curve (`1 - (1 - t)^3`) for short UI transitions.
pub(crate) fn ease_out_cubic(t: f32) -> f32 {
    let clamped = t.clamp(0.0, 1.0);
    1.0 - (1.0 - clamped).powi(3)
}

pub(crate) struct SystemMotion {
    #[cfg(target_os = "linux")]
    watch: crate::portal_settings::Watch,
    #[cfg(target_os = "linux")]
    buttons: crate::portal_settings::ButtonWatch,
    #[cfg(target_os = "linux")]
    icons: crate::portal_settings::IconThemeWatch,
    /// GNOME's `enable-animations`, watched once the portal turns out to
    /// have no `reduced-motion`.
    #[cfg(target_os = "linux")]
    animations: std::sync::OnceLock<crate::portal_settings::AnimationsWatch>,
    /// GNOME's `enable-animations` read with `gsettings`, once neither
    /// portal watch has an answer.
    #[cfg(target_os = "linux")]
    local: std::sync::Mutex<Option<gnome_local::LocalWatch>>,
    #[cfg(target_os = "linux")]
    wake: kettle_core::Waker,
}

impl SystemMotion {
    pub(crate) fn new(wake: kettle_core::Waker) -> Self {
        #[cfg(target_os = "linux")]
        {
            Self {
                watch: crate::portal_settings::Watch::start(wake.clone(), None, "reduced-motion"),
                buttons: crate::portal_settings::ButtonWatch::start(
                    wake.clone(),
                    None,
                    "button-layout",
                ),
                icons: crate::portal_settings::IconThemeWatch::start(
                    wake.clone(),
                    None,
                    "icon-theme",
                ),
                animations: std::sync::OnceLock::new(),
                local: std::sync::Mutex::new(None),
                wake,
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = wake;
            Self {}
        }
    }

    /// Start watching what `allows` will read: GNOME's setting through the
    /// portal as soon as the portal has said it has no `reduced-motion`, and
    /// GNOME's own once the portal has neither, so the first motion after
    /// that does not wait for GNOME's answer.
    pub(crate) fn prepare(&self) {
        #[cfg(target_os = "linux")]
        {
            let portal = self.watch.reading();
            if matches!(portal, Reading::Unavailable | Reading::Value(0)) {
                match self.animations().reading() {
                    Reading::Unavailable => {
                        let _ = self.local_reading();
                    }
                    Reading::Value(_) => self.drop_local(),
                    Reading::Pending => {}
                }
            } else if matches!(portal, Reading::Value(value) if value != 0) {
                self.drop_local();
            }
        }
    }

    /// Deadline when a pending system-motion read stops waiting without a wake.
    pub(crate) fn pending_until(&self, now: std::time::Instant) -> Option<std::time::Instant> {
        #[cfg(target_os = "linux")]
        {
            self.local
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
                .and_then(|local| local.pending_until(now))
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = now;
            None
        }
    }

    #[cfg(target_os = "linux")]
    fn drop_local(&self) {
        let removed = self
            .local
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        drop(removed);
    }

    /// GNOME's own switch, read only in a GNOME session, with the first
    /// `gsettings` on `PATH` that starts, which the reader's thread looks
    /// for.
    #[cfg(target_os = "linux")]
    fn local_reading(&self) -> Reading<bool> {
        let mut local = self
            .local
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        local
            .get_or_insert_with(|| {
                if !gnome_local::gnome_like(std::env::var_os("XDG_CURRENT_DESKTOP").as_deref()) {
                    return gnome_local::LocalWatch::unavailable();
                }
                let path = std::env::var_os("PATH");
                gnome_local::LocalWatch::start(
                    move || {
                        gnome_local::gsettings_candidates(path.as_deref())
                            .map(|file| file.map(gnome_local::gsettings_get))
                    },
                    self.wake.clone(),
                )
            })
            .reading()
    }

    #[cfg(target_os = "linux")]
    fn animations(&self) -> &crate::portal_settings::AnimationsWatch {
        self.animations.get_or_init(|| {
            crate::portal_settings::AnimationsWatch::start(
                self.wake.clone(),
                None,
                "enable-animations",
            )
        })
    }

    pub(crate) fn button_layout(&self) -> crate::window_buttons::ButtonLayout {
        #[cfg(target_os = "linux")]
        {
            self.buttons.button_layout()
        }
        #[cfg(not(target_os = "linux"))]
        {
            Default::default()
        }
    }

    pub(crate) fn is_yaru_icons(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            self.icons.is_yaru()
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }

    pub(crate) fn allows(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            use objc2_app_kit::NSWorkspace;
            if objc2_foundation::MainThreadMarker::new().is_some() {
                // SAFETY: read the shared workspace only on its main thread.
                return !unsafe {
                    NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
                };
            }
            false
        }
        #[cfg(target_os = "linux")]
        {
            Preference::linux(
                self.watch.reading(),
                || self.animations().reading(),
                || self.local_reading(),
            )
            .allows()
        }
        #[cfg(windows)]
        {
            use windows::Win32::UI::WindowsAndMessaging::{
                SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
                SystemParametersInfoW,
            };
            let mut enabled = windows::core::BOOL(0);
            // SAFETY: SPI_GETCLIENTAREAANIMATION writes one BOOL into this live output buffer.
            unsafe {
                SystemParametersInfoW(
                    SPI_GETCLIENTAREAANIMATION,
                    0,
                    Some((&mut enabled as *mut windows::core::BOOL).cast()),
                    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                )
            }
            .is_ok()
                && enabled.as_bool()
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portal_values_follow_the_standard_motion_preference() {
        assert_eq!(Preference::from_portal(0), Preference::Normal);
        assert_eq!(Preference::from_portal(1), Preference::Reduced);
        for value in [2, 3, u32::MAX] {
            assert_eq!(Preference::from_portal(value), Preference::Normal);
        }
    }

    /// A desktop that has no motion preference allows motion. Only an
    /// answer still on its way holds motion back.
    #[test]
    fn a_desktop_without_a_motion_preference_allows_motion() {
        assert!(Preference::Unknown.allows());
        assert!(Preference::Normal.allows());
        assert!(!Preference::Reduced.allows());
        assert!(!Preference::Pending.allows());
        assert_eq!(Preference::default(), Preference::Pending);
        let none = || Reading::Unavailable;
        assert_eq!(
            Preference::resolve(Reading::Unavailable, none),
            Preference::Unknown
        );
        assert!(allowed(kettle_config::ReduceMotion::Auto, || {
            Preference::resolve(Reading::Unavailable, none).allows()
        }));
        assert!(allowed(kettle_config::ReduceMotion::Auto, || {
            Preference::from_portal(0).allows()
        }));
        assert!(!allowed(kettle_config::ReduceMotion::Auto, || {
            Preference::from_portal(1).allows()
        }));
    }

    /// The portal's `reduced-motion = 1` decides immediately; when it is
    /// unavailable or `0` ("no preference"), GNOME's `enable-animations` is
    /// consulted so disabling GNOME animations still reduces motion.
    #[test]
    fn gnome_animations_stand_in_for_a_portal_without_reduced_motion() {
        let unasked = || -> Reading<bool> { panic!("GNOME was asked") };
        assert_eq!(
            Preference::resolve(Reading::Value(1), unasked),
            Preference::Reduced
        );
        assert_eq!(
            Preference::resolve(Reading::Pending, unasked),
            Preference::Pending
        );
        for (gnome, expected) in [
            (Reading::Value(false), Preference::Reduced),
            (Reading::Value(true), Preference::Normal),
            (Reading::Pending, Preference::Pending),
            (Reading::Unavailable, Preference::Normal),
        ] {
            assert_eq!(
                Preference::resolve(Reading::Value(0), || gnome),
                expected,
                "portal=0 gnome={gnome:?}"
            );
        }
        for (gnome, expected) in [
            (Reading::Value(false), Preference::Reduced),
            (Reading::Value(true), Preference::Normal),
            (Reading::Pending, Preference::Pending),
            (Reading::Unavailable, Preference::Unknown),
        ] {
            assert_eq!(
                Preference::resolve(Reading::Unavailable, || gnome),
                expected,
                "{gnome:?}"
            );
        }
    }

    #[test]
    fn explicit_overrides_do_not_query_the_system() {
        assert!(!allowed(kettle_config::ReduceMotion::On, || panic!(
            "queried"
        )));
        assert!(allowed(kettle_config::ReduceMotion::Off, || panic!(
            "queried"
        )));
    }

    #[cfg(unix)]
    #[test]
    fn local_watch_pending_until_clears_past_deadline_or_when_unavailable() {
        use std::time::{Duration, Instant};
        let before = Instant::now();
        std::thread::sleep(Duration::from_millis(1));
        assert_eq!(
            gnome_local::LocalWatch::unavailable().pending_until(before),
            None
        );
        let now = Instant::now();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let watch = gnome_local::LocalWatch::start(
            move || {
                let _ = held.recv_timeout(Duration::from_secs(10));
                None::<std::process::Command>
            },
            std::sync::Arc::new(|| {}),
        );
        let deadline = watch.pending_until(now).expect("pending deadline");
        assert_eq!(watch.pending_until(deadline), None);
        let _ = release.send(());
    }
}
