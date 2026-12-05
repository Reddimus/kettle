//! Persistent notices share the toast painter without changing terminal geometry.
use super::*;
use kettle_render::{UpdateToastGeometry, UpdateToastHit};

#[derive(Debug, PartialEq, Eq)]
enum ToastSource {
    Notice {
        pane: Option<u64>,
        message: String,
        config_path: Option<std::path::PathBuf>,
    },
    Notification {
        source: crate::notification_router::Source,
        digest: u64,
        created: std::time::Instant,
        show: bool,
    },
    Update(crate::update_toast::Claim),
}

#[derive(Debug, PartialEq)]
pub(crate) struct ToastButton {
    source: ToastSource,
    geometry: UpdateToastGeometry,
    hit: UpdateToastHit,
}

impl ToastButton {
    fn at(
        geometry: UpdateToastGeometry,
        (x, y): (f32, f32),
        source: impl FnOnce() -> ToastSource,
    ) -> Option<Self> {
        let hit = geometry.hit_test(x, y)?;
        Some(Self {
            source: source(),
            geometry,
            hit,
        })
    }
}

fn press_toast_target(ws: &mut WindowState, button: u8, target: ToastButton) {
    if button == 0
        && (target.hit != UpdateToastHit::Body
            || matches!(target.source, ToastSource::Notification { .. }))
    {
        ws.toast_press = Some(target);
    }
}

fn release_toast_target(
    ws: &mut WindowState,
    button: u8,
    reached: impl FnOnce(&WindowState) -> Option<ToastButton>,
) -> Option<Option<ToastButton>> {
    let armed = ws.toast_press.take_if(|_| button == 0)?;
    Some(release_button_target(Some(armed), reached(ws)))
}

fn track_toast_target(
    ws: &mut WindowState,
    reached: impl FnOnce(&WindowState) -> Option<ToastButton>,
) {
    if let Some(armed) = ws.toast_press.take() {
        ws.toast_press = release_button_target(Some(armed), reached(ws));
    }
}

fn notice_token(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(64).collect()
}

#[derive(Debug, PartialEq, Eq)]
enum PersistentNoticeAction {
    OpenConfig(Option<std::path::PathBuf>),
    DismissConfig,
    Pane(u64, bool),
}

fn persistent_notice_action(
    pane: Option<u64>,
    primary: bool,
    config_path: Option<&std::path::Path>,
) -> PersistentNoticeAction {
    match (pane, primary) {
        (Some(id), primary) => PersistentNoticeAction::Pane(id, primary),
        (None, true) => PersistentNoticeAction::OpenConfig(config_path.map(ToOwned::to_owned)),
        (None, false) => PersistentNoticeAction::DismissConfig,
    }
}

pub(super) fn config_notice_message(
    path: &std::path::Path,
    entries: &[kettle_config::ConfigDiagnostic],
    tr: &kettle_i18n::Translator,
) -> Option<String> {
    let entries: Vec<_> = entries.iter().collect();
    config_notice_lines(path, &entries, tr, true).map(|lines| tr.config_notice(&lines))
}

/// The body of the desktop notification a reload sends when its malformed
/// values changed (`LoadedConfig::malformed_values`): the lines with an
/// invalid value or no `=`, as the config notice words them, under the
/// notification's own heading. Unknown keys stay in the config notice only,
/// and so does the first word of a line with no `=`: neither is a key Kettle
/// knows, and either can be anything the file holds, so a notification the
/// desktop keeps quotes no text from the file but its name and known keys.
pub(super) fn config_values_ignored_body(
    path: &std::path::Path,
    entries: &[kettle_config::ConfigDiagnostic],
    tr: &kettle_i18n::Translator,
) -> Option<String> {
    let invalid: Vec<_> = entries
        .iter()
        .filter(|entry| {
            !matches!(
                entry.kind,
                kettle_config::ConfigDiagnosticKind::UnknownKey { .. }
            )
        })
        .collect();
    config_notice_lines(path, &invalid, tr, false)
        .map(|lines| tr.notify_body_config_values_ignored(&lines))
}

/// One line per diagnostic, `file:line  key: reason`, for at most three,
/// then how many more there are. Without `line_words`, a malformed line is
/// `file:line  reason`: its first word stands in for a key it does not have.
fn config_notice_lines(
    path: &std::path::Path,
    entries: &[&kettle_config::ConfigDiagnostic],
    tr: &kettle_i18n::Translator,
    line_words: bool,
) -> Option<String> {
    if entries.is_empty() {
        return None;
    }
    let file = notice_token(
        &path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy(),
    );
    let mut lines: Vec<_> = entries
        .iter()
        .take(3)
        .map(|entry| {
            use kettle_config::{ConfigDiagnosticKind as Kind, ConfigValueForm as Form};
            use kettle_i18n::Text as T;
            let key = notice_token(&entry.key);
            let reason = match &entry.kind {
                Kind::UnknownKey {
                    suggestion: Some(key),
                } => tr.config_notice_suggestion(&notice_token(key)),
                Kind::UnknownKey { suggestion: None } => tr.text(T::ConfigNoticeUnknown).into(),
                Kind::InvalidValue {
                    expected: Some(Form::NumberRange { min, max }),
                } => tr.config_notice_number(min, max),
                Kind::InvalidValue {
                    expected: Some(Form::Boolean),
                } => tr.text(T::ConfigNoticeBoolean).into(),
                Kind::InvalidValue { expected: None } => tr.text(T::ConfigNoticeInvalid).into(),
                Kind::MalformedLine {
                    missing_equals: true,
                } => tr.text(T::ConfigNoticeMissingEquals).into(),
                Kind::MalformedLine {
                    missing_equals: false,
                } => tr.text(T::ConfigNoticeMalformed).into(),
            };
            if !line_words && matches!(entry.kind, Kind::MalformedLine { .. }) {
                return format!("{file}:{}  {reason}", entry.line);
            }
            format!("{file}:{}  {key}: {reason}", entry.line)
        })
        .collect();
    if entries.len() > 3 {
        lines.push(tr.config_notice_more((entries.len() - 3) as u64));
    }
    Some(lines.join("\n"))
}

/// The part of a toast at `(x, y)` on `geometry` that a click acts on,
/// numbered as a toast's `focused` is: 1 its details action (Show, Open
/// config), 2 its close, and 0 its body when `body_acts`, as a notification
/// toast's does.
pub(super) fn toast_button_at(
    geometry: &kettle_render::UpdateToastGeometry,
    (x, y): (f32, f32),
    body_acts: bool,
) -> Option<usize> {
    match geometry.hit_test(x, y)? {
        kettle_render::UpdateToastHit::Details => Some(1),
        kettle_render::UpdateToastHit::Close => Some(2),
        kettle_render::UpdateToastHit::Body => body_acts.then_some(0),
    }
}

impl App {
    /// The part of the toast laid out at `geometry` under the real pointer
    /// that a click acts on, which lights; none under a dialog or menu.
    pub(super) fn toast_control_hover(
        &self,
        ws: &WindowState,
        geometry: &kettle_render::UpdateToastGeometry,
        body_acts: bool,
    ) -> Option<usize> {
        if self.non_search_modal_open(ws) {
            return None;
        }
        let pointer = ws.native_pointer?;
        toast_button_at(geometry, (pointer.x as f32, pointer.y as f32), body_acts)
    }

    pub(super) fn toast_control_pressed(
        &self,
        ws: &WindowState,
        geometry: &kettle_render::UpdateToastGeometry,
        hovered: Option<usize>,
    ) -> Option<usize> {
        let armed = ws.toast_press.as_ref()?;
        let part = match armed.hit {
            UpdateToastHit::Body => 0,
            UpdateToastHit::Details => 1,
            UpdateToastHit::Close => 2,
        };
        (armed.geometry.rect == geometry.rect && hovered == Some(part)).then_some(part)
    }

    /// Repaint as the pointer moves onto or off a toast's or notice's
    /// button, so it lights and goes out with it.
    pub(super) fn sync_toast_control_hover(&self, ws: &mut WindowState) {
        let hovered = self
            .persistent_notices(ws)
            .into_iter()
            .map(|(_, toast)| toast)
            .chain(
                self.notification_toast_projection(ws)
                    .map(|view| view.overlay),
            )
            .chain(self.update_toast_projection(ws))
            .find_map(|toast| match toast.hovered {
                Some(0) => Some(toast.geometry.rect),
                Some(1) => Some(toast.geometry.details),
                Some(2) => Some(toast.geometry.close),
                _ => None,
            });
        if hovered != ws.toast_control_hover {
            ws.toast_control_hover = hovered;
            if let Some(window) = &ws.window {
                window.request_redraw();
            }
        }
    }

    pub(super) fn set_config_notice(
        &mut self,
        path: &std::path::Path,
        entries: &[kettle_config::ConfigDiagnostic],
    ) {
        let message = config_notice_message(path, entries, &self.ui_text);
        if message != self.config_notice_last || self.config_notice_path.as_deref() != Some(path) {
            self.config_notice_path = message.as_ref().map(|_| path.to_path_buf());
            self.config_notice = message.clone();
            self.config_notice_last = message;
            for ws in self.windows.values_mut() {
                ws.accessibility_pending = true;
                if let Some(window) = &ws.window {
                    window.request_redraw();
                }
            }
        }
    }

    /// None is the window's config notice; Some(id) is that pane's exit banner.
    pub(super) fn persistent_notices(
        &self,
        ws: &WindowState,
    ) -> Vec<(Option<u64>, kettle_render::UpdateToastOverlay)> {
        if self.pointer_modal_open(ws) {
            return Vec::new();
        }
        let cell = (
            self.overlay_text_cell_width(ws),
            self.overlay_text_line_height(ws),
        );
        let scale = ws
            .window
            .as_ref()
            .map_or(ws.startup_scale, |w| w.scale_factor() as f32);
        let mut notices = Vec::new();
        for (id, partition) in self.pane_layout(ws, self.area(ws)) {
            let mouse_hint = ws.mouse_override_hint.pane() == Some(id);
            let Some(pane) = ws
                .mux
                .panes
                .get(&id)
                .filter(|pane| pane.held || pane.osc52_notice.message.is_some() || mouse_hint)
            else {
                continue;
            };
            let (message, details, close) = if pane.held {
                (
                    pane.exit_code
                        .map(|code| self.ui_text.process_exited(u64::from(code)))
                        .unwrap_or_else(|| {
                            self.ui_text
                                .text(kettle_i18n::Text::ProcessExitPending)
                                .into()
                        }),
                    self.ui_text
                        .text(kettle_i18n::Text::ProcessRestart)
                        .to_string(),
                    self.ui_text
                        .text(kettle_i18n::Text::ProcessClose)
                        .to_string(),
                )
            } else {
                (
                    pane.osc52_notice.message.clone().unwrap_or_else(|| {
                        self.ui_text
                            .text(kettle_i18n::Text::MouseOverrideHint)
                            .into()
                    }),
                    String::new(),
                    self.ui_text
                        .text(kettle_i18n::Text::NoticeDismiss)
                        .to_string(),
                )
            };
            let columns = ((partition.terminal.2 - 12.0 * scale) / cell.0)
                .floor()
                .max(2.0) as usize
                - 1;
            let rows = if pane.held {
                2
            } else {
                kettle_render::toast_text_rows(&message, columns).unwrap_or(1)
            };
            // The exit banner sits under the pane's output; a short session's
            // last lines are at the top, where the banner would hide them.
            let place = if pane.held {
                kettle_render::persistent_notice_geometry_at_bottom
            } else {
                kettle_render::persistent_notice_geometry
            };
            if let Some(geometry) = place(
                partition.terminal,
                cell,
                scale,
                rows,
                details.width(),
                close.width(),
            ) {
                let hovered = self.toast_control_hover(ws, &geometry, false);
                notices.push((
                    Some(id),
                    kettle_render::UpdateToastOverlay {
                        geometry,
                        message,
                        details,
                        close,
                        opacity: 1.0,
                        focused: None,
                        hovered: self.toast_control_hover(ws, &geometry, false),
                        pressed: self.toast_control_pressed(ws, &geometry, hovered),
                    },
                ));
            }
        }
        if let Some(message) = &self.config_notice {
            let area = self.area(ws);
            let width = area.2.min(760.0 * scale);
            let rect = (area.0 + (area.2 - width) * 0.5, area.1, width, area.3);
            let close = self
                .ui_text
                .text(kettle_i18n::Text::NoticeDismiss)
                .to_string();
            let details = self
                .ui_text
                .text(kettle_i18n::Text::ConfigNoticeOpen)
                .to_string();
            let columns = ((width - 12.0 * scale) / cell.0).floor().max(2.0) as usize - 1;
            let rows = kettle_render::toast_text_rows(message, columns).unwrap_or(1);
            if let Some(geometry) = kettle_render::persistent_notice_geometry(
                rect,
                cell,
                scale,
                rows,
                details.width(),
                close.width(),
            ) {
                notices.retain(|(_, toast)| {
                    let a = toast.geometry.rect;
                    let b = geometry.rect;
                    a.0 + a.2 <= b.0 || b.0 + b.2 <= a.0 || a.1 + a.3 <= b.1 || b.1 + b.3 <= a.1
                });
                let hovered = self.toast_control_hover(ws, &geometry, false);
                notices.push((
                    None,
                    kettle_render::UpdateToastOverlay {
                        geometry,
                        message: message.clone(),
                        details,
                        close,
                        opacity: 1.0,
                        focused: None,
                        hovered: self.toast_control_hover(ws, &geometry, false),
                        pressed: self.toast_control_pressed(ws, &geometry, hovered),
                    },
                ));
            }
        }
        notices
    }

    pub(super) fn activate_persistent_notice(
        &mut self,
        ws: &mut WindowState,
        pane: Option<u64>,
        primary: bool,
    ) {
        match persistent_notice_action(pane, primary, self.config_notice_path.as_deref()) {
            PersistentNoticeAction::Pane(id, primary) => {
                let Some(pane) = ws.mux.panes.get_mut(&id) else {
                    return;
                };
                if !pane.held {
                    // Dismiss what the notice showed: the clipboard notice
                    // comes before the Shift hint.
                    if !primary && !pane.osc52_notice.dismiss() {
                        ws.mouse_override_hint.dismiss();
                    }
                } else if primary {
                    let rect = self
                        .pane_layout(ws, self.area(ws))
                        .into_iter()
                        .find(|(pane, _)| *pane == id)
                        .map(|(_, p)| p.terminal);
                    let Some(rect) = rect else {
                        return;
                    };
                    let (cols, rows) = self.grid_of(ws, rect);
                    let geometry = self.pty_geometry_for_grid(ws, cols, rows);
                    match ws.mux.restart_held(id, &self.cfg, geometry, self.waker()) {
                        Ok(true) => {
                            self.close_preview(ws, id);
                            self.media.cards.retire(|card| card.pane == id);
                            ws.seen_output_gen.remove(&id);
                            ws.pane_snapshots.clear();
                            ws.pane_snapshot_keys.clear();
                            ws.reuse_pane_snapshots_once = false;
                            self.resize_all(ws);
                        }
                        Ok(false) => {}
                        Err(error) => log::warn!("cannot restart held pane {id}: {error}"),
                    }
                } else if let Some(pane) = ws.mux.panes.get_mut(&id) {
                    pane.closed = true;
                }
            }
            PersistentNoticeAction::OpenConfig(path) => self.open_config_file(path),
            PersistentNoticeAction::DismissConfig => {
                self.config_notice = None;
                for window in self.windows.values_mut() {
                    window.accessibility_pending = true;
                    if let Some(native) = &window.window {
                        native.request_redraw();
                    }
                }
            }
        }
        ws.accessibility_pending = true;
        if let Some(window) = &ws.window {
            window.request_redraw();
        }
    }

    fn toast_pointer_hit(&self, ws: &WindowState, at: (f32, f32)) -> Option<ToastButton> {
        if self.pointer_modal_open(ws) {
            return None;
        }
        for (pane, toast) in self.persistent_notices(ws).into_iter().rev() {
            if let Some(hit) =
                ToastButton::at(toast.control_geometry(), at, || ToastSource::Notice {
                    pane,
                    message: toast.message,
                    config_path: if pane.is_none() {
                        self.config_notice_path.clone()
                    } else {
                        None
                    },
                })
            {
                return Some(hit);
            }
        }
        if let Some(view) = self.notification_toast_projection(ws)
            && let Some(toast) = ws.notification_toasts.visible()
        {
            return ToastButton::at(view.overlay.control_geometry(), at, || {
                ToastSource::Notification {
                    source: toast.source,
                    digest: toast.digest,
                    created: toast.created,
                    show: view.show,
                }
            });
        }
        let overlay = self.update_toast_projection(ws)?;
        let toast = self.update_toast.as_ref()?;
        ToastButton::at(overlay.geometry, at, || {
            ToastSource::Update(toast.claim.clone())
        })
    }

    pub(super) fn press_toast(&mut self, ws: &mut WindowState, x: f32, y: f32, button: u8) -> bool {
        if let Some(target) = self.toast_pointer_hit(ws, (x, y)) {
            press_toast_target(ws, button, target);
            if ws.toast_press.is_some()
                && let Some(window) = &ws.window
            {
                window.request_redraw();
            }
            return true;
        }
        let mut focus_changed = false;
        if ws.notification_toast_focus.is_some() && self.notification_toast_projection(ws).is_some()
        {
            ws.notification_toast_focus = None;
            focus_changed = true;
        }
        if self.update_toast_focus.is_some() && self.update_toast_projection(ws).is_some() {
            self.update_toast_focus = None;
            focus_changed = true;
        }
        if focus_changed {
            ws.accessibility_pending = true;
            if let Some(window) = &ws.window {
                window.request_redraw();
            }
        }
        false
    }

    pub(super) fn track_toast_press(&self, ws: &mut WindowState) {
        let was_armed = ws.toast_press.is_some();
        track_toast_target(ws, |ws| {
            self.toast_pointer_hit(ws, (ws.cursor.x as f32, ws.cursor.y as f32))
        });
        if was_armed != ws.toast_press.is_some()
            && let Some(window) = &ws.window
        {
            window.request_redraw();
        }
    }

    pub(super) fn release_toast(&mut self, ws: &mut WindowState, button: u8) -> bool {
        let Some(target) = release_toast_target(ws, button, |ws| {
            self.toast_pointer_hit(ws, (ws.cursor.x as f32, ws.cursor.y as f32))
        }) else {
            return false;
        };
        if let Some(target) = target {
            match target.source {
                ToastSource::Notice { pane, .. } => {
                    self.activate_persistent_notice(
                        ws,
                        pane,
                        target.hit == UpdateToastHit::Details,
                    );
                }
                ToastSource::Notification { .. } => {
                    self.activate_notification_toast(ws, target.hit != UpdateToastHit::Close);
                }
                ToastSource::Update(_) => {
                    self.dismiss_update_toast(ws);
                    if target.hit == UpdateToastHit::Details {
                        self.open_about_panel(ws);
                    }
                }
            }
        } else if let Some(window) = &ws.window {
            window.request_redraw();
        }
        true
    }
}

/// The config notice's answer to a key press: `Some(true)` opens the config,
/// `Some(false)` dismisses it. Only while the notice has focus (a screen
/// reader moved it there): the terminal is live under it, so a plain Enter
/// or Escape otherwise belongs to the shell or the program running in it.
pub(super) fn config_notice_key(
    visible: bool,
    focused: bool,
    key: &Key,
    mods: ModifiersState,
) -> Option<bool> {
    (visible && focused)
        .then(|| held_process_key(key, mods))
        .flatten()
}

pub(super) fn held_pane_key(ws: &WindowState, key: &Key) -> Option<(u64, bool)> {
    let id = ws.mux.active_focus()?;
    let pane = ws.mux.panes.get(&id)?;
    if !pane.held {
        return None;
    }
    held_process_key(key, ws.mods).map(|restart| (id, restart))
}

pub(super) fn held_process_key(key: &Key, mods: ModifiersState) -> Option<bool> {
    if !mods.is_empty() {
        return None;
    }
    match key {
        Key::Named(NamedKey::Enter) => Some(true),
        Key::Named(NamedKey::Escape) => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice_geometry() -> UpdateToastGeometry {
        kettle_render::persistent_notice_geometry(
            (0.0, 0.0, 800.0, 600.0),
            (8.0, 16.0),
            1.0,
            2,
            7,
            5,
        )
        .unwrap()
    }

    fn notice_source() -> ToastSource {
        ToastSource::Notice {
            pane: Some(7),
            message: "Process exited".into(),
            config_path: None,
        }
    }

    fn close_target(geometry: UpdateToastGeometry) -> ToastButton {
        let (x, y, width, height) = geometry.close;
        let target =
            ToastButton::at(geometry, (x + width / 2.0, y + height / 2.0), notice_source).unwrap();
        assert_eq!(target.hit, UpdateToastHit::Close);
        target
    }

    #[test]
    fn held_pane_close_activates_once_on_primary_release() {
        let mut ws = WindowState::new(1, Mux::new());
        let geometry = notice_geometry();
        let target = |_: &WindowState| Some(close_target(geometry));
        assert_eq!(release_toast_target(&mut ws, 0, target), None);
        press_toast_target(&mut ws, 1, close_target(geometry));
        assert_eq!(release_toast_target(&mut ws, 0, target), None);

        press_toast_target(&mut ws, 0, close_target(geometry));
        assert_eq!(release_toast_target(&mut ws, 1, target), None);
        assert_eq!(
            release_toast_target(&mut ws, 0, target),
            Some(Some(close_target(geometry)))
        );
        assert_eq!(release_toast_target(&mut ws, 0, target), None);
    }

    #[test]
    fn dragging_off_a_notice_cancels_even_if_the_pointer_returns() {
        let mut ws = WindowState::new(1, Mux::new());
        let geometry = notice_geometry();
        press_toast_target(&mut ws, 0, close_target(geometry));
        track_toast_target(&mut ws, |_| {
            ToastButton::at(geometry, (0.0, 0.0), notice_source)
        });
        assert_eq!(
            release_toast_target(&mut ws, 0, |_| Some(close_target(geometry))),
            None
        );
    }

    #[test]
    fn a_moved_or_replaced_notice_cannot_take_the_release() {
        let mut ws = WindowState::new(1, Mux::new());
        let geometry = notice_geometry();
        let (x, y, width, height) = geometry.close;
        let at = (x + width / 2.0, y + height / 2.0);
        let mut moved = geometry;
        moved.close.0 += 1.0;
        let moved = ToastButton::at(moved, at, notice_source).unwrap();
        let replaced = ToastButton::at(geometry, at, || ToastSource::Notice {
            pane: Some(8),
            message: "Process exited".into(),
            config_path: None,
        })
        .unwrap();
        for reached in [moved, replaced] {
            press_toast_target(&mut ws, 0, close_target(geometry));
            assert_eq!(
                release_toast_target(&mut ws, 0, |_| Some(reached)),
                Some(None)
            );
        }
    }

    #[test]
    fn focus_loss_cursor_exit_and_modal_open_cancel_an_armed_notice() {
        let mut ws = WindowState::new(1, Mux::new());
        let geometry = notice_geometry();
        for cancel in [
            WindowState::release_titlebar_buttons,
            WindowState::leave_tab_bar,
            WindowState::cancel_button_presses,
        ] {
            press_toast_target(&mut ws, 0, close_target(geometry));
            cancel(&mut ws);
            assert_eq!(
                release_toast_target(&mut ws, 0, |_| Some(close_target(geometry))),
                None
            );
        }
    }

    #[test]
    fn only_the_notification_body_arms_and_only_for_that_notification() {
        let mut ws = WindowState::new(1, Mux::new());
        let geometry = notice_geometry();
        let (x, y, width, height) = geometry.message;
        let at = (x + width / 2.0, y + height / 2.0);
        let notice = ToastButton::at(geometry, at, notice_source).unwrap();
        assert_eq!(notice.hit, UpdateToastHit::Body);
        press_toast_target(&mut ws, 0, notice);
        assert!(ws.toast_press.is_none());

        let created = std::time::Instant::now();
        let notification = |created| {
            ToastButton::at(geometry, at, || ToastSource::Notification {
                source: crate::notification_router::Source {
                    window: 1,
                    pane: None,
                },
                digest: 2,
                created,
                show: false,
            })
            .unwrap()
        };
        press_toast_target(&mut ws, 0, notification(created));
        assert_eq!(
            release_toast_target(&mut ws, 0, |_| Some(notification(created))),
            Some(Some(notification(created)))
        );
        press_toast_target(&mut ws, 0, notification(created));
        assert_eq!(
            release_toast_target(&mut ws, 0, |_| {
                Some(notification(created + std::time::Duration::from_secs(1)))
            }),
            Some(None)
        );
    }

    #[test]
    fn config_notice_formats_reasons_in_both_languages_without_value_text() {
        let path = std::path::Path::new("/fixture/kettle.cfg");
        let secret = "FAKE_SECRET_do_not_display";
        let text = format!("font-size = {secret}\nfont-sise = {secret}\nfont-size {secret}\n");
        let loaded = kettle_config::LoadedConfig {
            config: Config::parse_text(&text),
            unknown_keys: Config::parse_collect(&text).1,
            malformed_values: Config::detect_malformed_values(&text),
            text,
        };
        for language in [kettle_i18n::Language::En, kettle_i18n::Language::Es] {
            let tr = kettle_i18n::Translator::new(language);
            let message = config_notice_message(path, &loaded.diagnostics(), &tr).unwrap();
            assert!(message.contains(&format!(
                "kettle.cfg:1  font-size: {}",
                tr.config_notice_number("5", "72")
            )));
            assert!(message.contains(&format!(
                "kettle.cfg:2  font-sise: {}",
                tr.config_notice_suggestion("font-size")
            )));
            assert!(message.contains(&format!(
                "kettle.cfg:3  font-size: {}",
                tr.text(kettle_i18n::Text::ConfigNoticeMissingEquals)
            )));
            assert!(!message.contains(secret));
            assert!(
                !tr.notify_body_config_values_ignored(&message)
                    .contains(secret)
            );
        }
    }

    /// The reload notification has its own heading, so its body is the
    /// skipped lines alone: not the config notice's heading again, and not
    /// the unknown keys its heading does not describe.
    #[test]
    fn config_values_ignored_body_lists_only_skipped_lines_under_its_own_heading() {
        let path = std::path::Path::new("/fixture/kettle.cfg");
        let secret = "FAKE_SECRET_do_not_display";
        let text = format!("font-size = {secret}\nfont-sise = {secret}\nfont-size {secret}\n");
        let loaded = kettle_config::LoadedConfig {
            config: Config::parse_text(&text),
            unknown_keys: Config::parse_collect(&text).1,
            malformed_values: Config::detect_malformed_values(&text),
            text,
        };
        let entries = loaded.diagnostics();
        for language in [kettle_i18n::Language::En, kettle_i18n::Language::Es] {
            let tr = kettle_i18n::Translator::new(language);
            let lines = [
                format!(
                    "kettle.cfg:1  font-size: {}",
                    tr.config_notice_number("5", "72")
                ),
                format!(
                    "kettle.cfg:3  {}",
                    tr.text(kettle_i18n::Text::ConfigNoticeMissingEquals)
                ),
            ]
            .join("\n");
            let body = config_values_ignored_body(path, &entries, &tr);
            assert_eq!(
                body,
                Some(tr.notify_body_config_values_ignored(&lines)),
                "{language:?}"
            );
            assert!(!body.unwrap().contains(secret));
        }
        // A line with no `=` can be pasted text. With the unknown keys left
        // to the config notice it would be the first line shown, so the
        // notification gives its place and reason, never its words.
        let text = format!("typo-a = 1\ntypo-b = 1\ntypo-c = 1\n{secret} pasted text\n");
        let loaded = kettle_config::LoadedConfig {
            config: Config::parse_text(&text),
            unknown_keys: Config::parse_collect(&text).1,
            malformed_values: Config::detect_malformed_values(&text),
            text,
        };
        let tr = kettle_i18n::Translator::default();
        let body = config_values_ignored_body(path, &loaded.diagnostics(), &tr);
        assert_eq!(
            body,
            Some(tr.notify_body_config_values_ignored(&format!(
                "kettle.cfg:4  {}",
                tr.text(kettle_i18n::Text::ConfigNoticeMissingEquals)
            )))
        );
        let notice = config_notice_message(path, &loaded.diagnostics(), &tr).unwrap();
        assert!(
            notice.contains("typo-c") && !notice.contains(secret),
            "{notice}"
        );
        let unknown_only: Vec<_> = entries
            .into_iter()
            .filter(|entry| entry.key == "font-sise")
            .collect();
        assert_eq!(
            config_values_ignored_body(path, &unknown_only, &Default::default()),
            None
        );
    }

    #[test]
    fn config_notice_filters_controls_and_caps_each_untrusted_token() {
        let file = format!("{}\n\tTAIL", "f".repeat(65));
        let entries = [kettle_config::ConfigDiagnostic {
            line: 42,
            key: format!("\u{1b}{}\r\nTAIL", "é".repeat(65)),
            kind: kettle_config::ConfigDiagnosticKind::UnknownKey {
                suggestion: Some("font-size"),
            },
        }];
        let tr = kettle_i18n::Translator::default();
        let message = config_notice_message(std::path::Path::new(&file), &entries, &tr).unwrap();
        assert!(message.contains(&format!("{}:42  {}: ", "f".repeat(64), "é".repeat(64))));
        assert!(!message.contains("TAIL"));
        assert!(!message.contains('\r'));
        assert!(!message.contains('\t'));
        assert!(!message.contains('\u{1b}'));
        assert_eq!(message.lines().count(), 2);
    }

    #[test]
    fn config_notice_actions_open_the_noticed_path_or_dismiss_and_preserve_pane_routing() {
        let path = std::path::Path::new("/fixture/profile with spaces.config");
        assert_eq!(
            persistent_notice_action(None, true, Some(path)),
            PersistentNoticeAction::OpenConfig(Some(path.into()))
        );
        assert_eq!(
            persistent_notice_action(None, false, Some(path)),
            PersistentNoticeAction::DismissConfig
        );
        for primary in [false, true] {
            assert_eq!(
                persistent_notice_action(Some(7), primary, Some(path)),
                PersistentNoticeAction::Pane(7, primary)
            );
        }
        let none = ModifiersState::empty();
        let (enter, escape) = (Key::Named(NamedKey::Enter), Key::Named(NamedKey::Escape));
        // Focused (a screen reader moved there): Enter opens, Escape dismisses.
        assert_eq!(config_notice_key(true, true, &enter, none), Some(true));
        assert_eq!(config_notice_key(true, true, &escape, none), Some(false));
        // Merely visible over a live terminal: the shell gets both keys, so a
        // command typed before the notice was noticed still runs.
        assert_eq!(config_notice_key(true, false, &enter, none), None);
        assert_eq!(config_notice_key(true, false, &escape, none), None);
        assert_eq!(config_notice_key(false, true, &enter, none), None);
        assert_eq!(
            config_notice_key(true, true, &enter, ModifiersState::CONTROL),
            None
        );
        assert_eq!(
            config_notice_key(true, true, &Key::Character("x".into()), none),
            None
        );
    }

    #[test]
    fn config_notice_names_three_source_locations_and_counts_the_rest_in_both_languages() {
        let entries: Vec<_> = (1..=5)
            .map(|line| kettle_config::ConfigDiagnostic {
                line,
                key: format!("key-{line}"),
                kind: kettle_config::ConfigDiagnosticKind::UnknownKey { suggestion: None },
            })
            .collect();
        for language in [kettle_i18n::Language::En, kettle_i18n::Language::Es] {
            let tr = kettle_i18n::Translator::new(language);
            assert!(config_notice_message(std::path::Path::new("config"), &[], &tr).is_none());
            let message =
                config_notice_message(std::path::Path::new("/fixture/config"), &entries, &tr)
                    .unwrap();
            assert!(message.contains("config:1  key-1: "));
            assert!(message.contains("config:3  key-3: "));
            assert!(!message.contains("key-4"));
            assert!(message.contains(&tr.config_notice_more(2)));
        }
    }
}

#[cfg(test)]
#[test]
fn held_process_keys_restart_or_close_only_for_unmodified_enter_and_escape() {
    assert_eq!(
        held_process_key(&Key::Named(NamedKey::Enter), ModifiersState::empty()),
        Some(true)
    );
    assert_eq!(
        held_process_key(&Key::Named(NamedKey::Escape), ModifiersState::empty()),
        Some(false)
    );
    assert_eq!(
        held_process_key(&Key::Character("x".into()), ModifiersState::empty()),
        None
    );
    for mods in [
        ModifiersState::CONTROL,
        ModifiersState::SHIFT,
        ModifiersState::ALT,
        ModifiersState::SUPER,
    ] {
        assert_eq!(held_process_key(&Key::Named(NamedKey::Enter), mods), None);
        assert_eq!(held_process_key(&Key::Named(NamedKey::Escape), mods), None);
    }
}
