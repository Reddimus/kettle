use super::*;

/// The group name Terminator's `group_all` uses (`window.py:936`, `_('All')`).
///
/// A named constant so the importer, the dispatch, and any future "is
/// everything grouped?" check cannot disagree about the spelling — the name is
/// user-visible in the titlebar pill.
fn kettle_ui_group_all_name() -> &'static str {
    "All"
}

pub(super) fn generated_tab_group_name(
    tab: &mut crate::mux::Tab,
    populated: &HashSet<String>,
) -> String {
    tab.generated_group_name
        .get_or_insert_with(|| {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            loop {
                let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let name = format!("Tab {id}");
                if !populated.contains(&name) {
                    return name;
                }
            }
        })
        .clone()
}

pub(super) fn toggle_group(
    ws: &mut WindowState,
    windows: &std::collections::BTreeMap<u64, WindowState>,
    tab_scope: bool,
) {
    use crate::mux::GroupOrigin;

    let (pane_ids, cached) = if tab_scope {
        let Some(tab) = ws.mux.tabs.get(ws.mux.active) else {
            return;
        };
        (
            tab.root.leaf_ids(),
            tab.generated_group_name
                .clone()
                .map(|name| (name, GroupOrigin::Tab)),
        )
    } else {
        (
            ws.mux.panes.keys().copied().collect(),
            ws.mux
                .generated_window_group
                .map(|group| (group.name(), GroupOrigin::Window(group))),
        )
    };
    // An active group can include deliberately joined panes. An empty toggle
    // can only resume its own moved members and retained broadcasts.
    let reserved: HashSet<_> = windows
        .values()
        .chain(std::iter::once(&*ws))
        .flat_map(|window| window.mux.group_claims())
        .filter(|(name, origin)| {
            cached
                .as_ref()
                .is_none_or(|(saved, owner)| saved != *name || owner != origin)
        })
        .map(|(name, _)| name.to_owned())
        .collect();
    let (name, origin) = if let Some((name, origin)) = cached
        && (!reserved.contains(&name)
            // Older layouts only marked the window. Clearing an intact group
            // doesn't require granting ownership to any pane by name.
            || matches!(origin, GroupOrigin::Window(group) if ws.mux.panes.values().all(|p| {
                p.group_membership() == Some((&name, GroupOrigin::Legacy(group)))
            }))
            || pane_ids.iter().any(|id| {
                ws.mux.panes.get(id).and_then(Pane::group_membership) == Some((&name, origin))
            })) {
        (name, origin)
    } else if tab_scope {
        let tab = &mut ws.mux.tabs[ws.mux.active];
        tab.generated_group_name = None;
        (generated_tab_group_name(tab, &reserved), GroupOrigin::Tab)
    } else {
        let mut number = ws.seq;
        loop {
            let group = crate::session::WindowGroup::Owned {
                number,
                owner: ws.seq,
            };
            let name = group.name();
            // Restore can give a different window the original owner's sequence.
            if !reserved.contains(&name)
                && !windows
                    .values()
                    .any(|w| w.mux.generated_window_group == Some(group))
            {
                ws.mux.generated_window_group = Some(group);
                break (name, GroupOrigin::Window(group));
            }
            number = number.wrapping_add(1);
        }
    };
    let grouped = ws
        .mux
        .focused()
        .is_some_and(|p| p.group_name.as_ref() == Some(&name));
    // A broadcast started on an older pane can resume once the shortcut
    // recognizes and clears its original window group.
    if grouped
        && let GroupOrigin::Window(group) = origin
        && ws.mux.broadcast_origin == GroupOrigin::Legacy(group)
        && matches!(&ws.mux.broadcast, BroadcastScope::Group(target) if target == &name)
    {
        ws.mux.broadcast_origin = origin;
    }
    for id in pane_ids {
        if let Some(p) = ws.mux.panes.get_mut(&id) {
            if grouped {
                p.set_group(None);
            } else {
                p.group_name = Some(name.clone());
                p.group_origin = origin;
            }
        }
    }
}

pub(super) fn group_scope_is_globally_stale(
    autoclean: bool,
    scope: &BroadcastScope,
    populated_groups: &HashSet<&str>,
) -> bool {
    autoclean
        && matches!(scope, BroadcastScope::Group(name) if !populated_groups.contains(name.as_str()))
}

fn any_group_scope_needs_hoover<'a>(windows: impl IntoIterator<Item = &'a WindowState>) -> bool {
    windows.into_iter().any(|window| {
        window.mux.autoclean_groups && matches!(window.mux.broadcast, BroadcastScope::Group(_))
    })
}

/// Group assignment scope for the title-edit overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GroupBulkScope {
    /// Default: just the pane focused when the overlay opens (existing
    /// `EditPaneGroup` / `CreateGroup` behavior).
    #[default]
    Single,
    /// Every pane in the tab active when the overlay opens gets the typed name.
    Tab,
    /// Every pane in every tab.
    Window,
}

/// Which broadcast scope the group chord turns on, from `broadcast-default`.
///
/// Terminator stores this key as the *initial* groupsend mode
/// (`terminator.py`: `groupsend = groupsend_type[config['broadcast_default']]`).
/// kettle reads it as the scope the chord selects instead, because a window
/// that started in `all` would mirror every keystroke into every pane before
/// the user had touched anything.
///
/// For Terminator's own default the two readings are the same thing — its
/// `group` mode with no groups yet assigned sends only to the focused terminal
/// — so the divergence is visible only under `broadcast-default = all`, where
/// kettle waits to be asked. `group` maps to kettle's per-tab broadcast, which
/// is what a kettle "group" has always meant to the chord.
pub(super) fn broadcast_scope_for_default(
    default: kettle_config::BroadcastDefault,
) -> crate::mux::BroadcastScope {
    match default {
        kettle_config::BroadcastDefault::All => crate::mux::BroadcastScope::All,
        kettle_config::BroadcastDefault::Group => crate::mux::BroadcastScope::Tab,
        kettle_config::BroadcastDefault::Off => crate::mux::BroadcastScope::Off,
    }
}

/// The logical font size a font-size action moves the window to from
/// `current`: a step up or down, or back to `configured`, the config's
/// `font-size`. A config without one carries the platform default, so
/// Cmd/Ctrl+0 returns to 13 px on macOS and 14 px elsewhere. Any other action
/// keeps `current`. `set_font_size` clamps the result.
pub(super) fn font_size_after(action: &Action, current: f32, configured: f32) -> f32 {
    match action {
        Action::IncreaseFontSize | Action::ZoomInAll => current + 1.0,
        // A floor of 6 here turned "decrease" at a configured 5 into an
        // increase; the renderer's 5..=72 clamp is the only bound.
        Action::DecreaseFontSize | Action::ZoomOutAll => current - 1.0,
        Action::ResetFontSize | Action::ZoomNormalAll => configured,
        _ => current,
    }
}

/// A split that cannot spawn leaves the layout exactly as it was, so all the
/// user sees is a keystroke that did nothing. That is indistinguishable from a
/// split that appeared and never drew, and a `warn!` line is invisible at the
/// default log level, so the two reports arrive looking identical. Say it out
/// loud instead, the way a failed preference write already does.
pub(crate) fn report_split_failure(
    direction: &str,
    error: &anyhow::Error,
    tr: &kettle_i18n::Translator,
) {
    log::error!("could not split pane ({direction}): {error}");
    fire_notify(
        tr.text(kettle_i18n::Text::NotifyTitleSplitFailed),
        &reconnect_failure_body(error, tr),
    );
}

pub(super) fn take_orphaned_scaled_zoom_font(ws: &mut WindowState) -> Option<f32> {
    if ws.mux.tabs.iter().any(|tab| tab.scaled_zoom_owner) {
        None
    } else {
        ws.scaled_zoom_prev_font_size.take()
    }
}

impl App {
    fn restore_scaled_zoom_font(&mut self, ws: &mut WindowState) {
        if let Some(tab) = ws.mux.tabs.get_mut(ws.mux.active) {
            tab.scaled_zoom_owner = false;
        }
        if let Some(prev) = take_orphaned_scaled_zoom_font(ws)
            && let Some(r) = ws.renderer.as_mut()
        {
            r.set_font_size(prev);
        }
    }

    /// Shared zoom transition for `Action::ToggleZoom` and
    /// `Action::ScaledZoom`. Both actions flip the SAME `ws.mux` zoom flag, so
    /// they must share `ws.scaled_zoom_prev_font_size`. Otherwise a plain
    /// `ToggleZoom` could un-zoom a pane that `ScaledZoom` had enlarged without
    /// restoring the font or clearing the stale baseline, leaving the pane
    /// un-zoomed but oversized and corrupting any later `ScaledZoom` call's
    /// save/restore pairing.
    ///
    /// `scale` is `Some(factor)` for `ScaledZoom`, which bumps the live font by
    /// `factor` on zoom-in and saves the pre-bump size the first time. It is
    /// `None` for plain `ToggleZoom`, which never bumps the font on zoom-in.
    /// Either action, on zoom-*out*, restores the font from
    /// `scaled_zoom_prev_font_size` and clears it if a scaled-zoom baseline is
    /// pending, so the pairing never desyncs whichever action toggled the flag.
    pub(super) fn toggle_zoom_with_scale(&mut self, ws: &mut WindowState, scale: Option<f32>) {
        ws.mux.toggle_zoom();
        let now_zoomed = ws.mux.is_zoomed();
        if now_zoomed {
            if let Some(factor) = scale
                && let Some(r) = ws.renderer.as_mut()
            {
                // Baseline off the LIVE renderer size, not
                // `self.cfg.font_size`. Increase/DecreaseFontSize only
                // call `r.set_font_size` (they never write
                // `cfg.font_size`), so a prior manual zoom left the
                // config value stale — scaling from it would otherwise
                // discard the user's manual zoom on restore.
                let base = *ws
                    .scaled_zoom_prev_font_size
                    .get_or_insert_with(|| r.font_size());
                if let Some(tab) = ws.mux.tabs.get_mut(ws.mux.active) {
                    tab.scaled_zoom_owner = true;
                }
                let new_size = (base * factor).clamp(6.0, 96.0);
                r.set_font_size(new_size);
            }
        } else {
            self.restore_scaled_zoom_font(ws);
        }
        // Grid and pixel geometry must be derived after any scaled-zoom font
        // change. Resizing first would leave the PTY at the previous cell
        // metrics until an unrelated resize event, so TUIs and CSI 14 t would
        // disagree with the pixels actually rendered.
        self.resize_all(ws);
    }

    /// Open a new tab running `argv`, inheriting the focused tab's
    /// current working directory. Shared by the new-tab `▾` dropdown's mouse +
    /// keyboard dispatch. Mirrors the `Action::NewTab` handler's pattern: log
    /// on failure, fire the `TabAdd` plugin event only when a tab was
    /// actually created.
    pub(super) fn open_tab_with_argv(&mut self, ws: &mut WindowState, argv: &[String]) {
        let area = self.area(ws);
        let (cols, rows) = self.grid_of(ws, area);
        let geometry = self.pty_geometry_for_grid(ws, cols, rows);
        let waker = self.waker();
        let cwd = ws
            .mux
            .focused()
            .and_then(|p| p.term.current_dir_or_native());
        // Route through new_tab_with_launch so a WSL ▾-dropdown
        // entry's Linux cwd is carried via `wsl --cd` instead of being dropped
        // (a Windows spawn can't `cd` into a Linux path, so it fell back home).
        match ws
            .mux
            .new_tab_with_launch_geometry(&self.cfg, geometry, waker, argv.to_vec(), cwd)
        {
            Ok(()) => self.fire_tab_add_event(ws),
            Err(e) => log::warn!("could not open shell tab ({argv:?}): {e}"),
        }
    }

    /// Send a broadcast from `ws`, and then to the panes in every OTHER window
    /// that the same scope selects.
    ///
    /// A named broadcast group is a set the user declared, and `group_all`
    /// already spans every window the way Terminator's does. Stopping at the
    /// focused window would reach only part of a cross-window group while the
    /// other window's panes still show the group in their titlebars.
    ///
    /// Scopes that are defined by something window-local (`Tab`, and kettle's
    /// own window-wide `All`) do not walk, so this costs a single enum test
    /// when it does not apply.
    pub(super) fn broadcast_input(
        &mut self,
        ws: &mut WindowState,
        bytes: &[u8],
        scroll_to_bottom: bool,
        input_time: std::time::Instant,
    ) -> PaneInputResult {
        let receipt_pane = Self::media_paste_receipt_owners(ws);
        let before = input_generations(&ws.mux);
        let local = ws
            .mux
            .broadcast_write_delivery(bytes, scroll_to_bottom, receipt_pane);
        Self::dismiss_media_paste_receipt_after_delivery(ws, local);
        let reached = input_recipients(&ws.mux, &before);
        stamp_accepted_input(ws, local, input_time, &reached);
        let mut result = local.result;
        if crate::mux::Mux::scope_crosses_windows(&ws.mux.broadcast) {
            let scope = ws.mux.broadcast.clone();
            for other in self.windows.values_mut() {
                let receipt_pane = Self::media_paste_receipt_owners(other);
                let before = input_generations(&other.mux);
                let delivery = other.mux.broadcast_write_foreign_delivery(
                    &scope,
                    bytes,
                    scroll_to_bottom,
                    receipt_pane,
                );
                if scroll_to_bottom
                    && delivery.accepted
                    && let Some(window) = &other.window
                {
                    window.request_redraw();
                }
                Self::dismiss_media_paste_receipt_after_delivery(other, delivery);
                let reached = input_recipients(&other.mux, &before);
                stamp_accepted_input(other, delivery, input_time, &reached);
                result = result.merge(delivery.result);
            }
        }
        result
    }

    fn populated_groups<'a>(&'a self, ws: Option<&'a WindowState>) -> HashSet<&'a str> {
        ws.into_iter()
            .chain(self.windows.values())
            .flat_map(|window| window.mux.panes.values())
            .filter_map(|pane| pane.group_name.as_deref())
            .collect()
    }

    pub(super) fn hoover_groups(&mut self, ws: &mut WindowState) {
        if !any_group_scope_needs_hoover(std::iter::once(&*ws).chain(self.windows.values())) {
            return;
        }
        let populated = self.populated_groups(Some(ws));
        let reset_current =
            group_scope_is_globally_stale(ws.mux.autoclean_groups, &ws.mux.broadcast, &populated);
        let reset_windows: Vec<u64> = self
            .windows
            .iter()
            .filter_map(|(&seq, target)| {
                group_scope_is_globally_stale(
                    target.mux.autoclean_groups,
                    &target.mux.broadcast,
                    &populated,
                )
                .then_some(seq)
            })
            .collect();
        drop(populated);
        if reset_current {
            self.set_broadcast_scope(ws, BroadcastScope::Off);
        }
        for seq in reset_windows {
            self.set_window_broadcast_scope(seq, BroadcastScope::Off);
        }
    }

    pub(super) fn hoover_mapped_groups(&mut self) {
        if !any_group_scope_needs_hoover(self.windows.values()) {
            return;
        }
        let populated = self.populated_groups(None);
        let reset_windows: Vec<u64> = self
            .windows
            .iter()
            .filter_map(|(&seq, target)| {
                group_scope_is_globally_stale(
                    target.mux.autoclean_groups,
                    &target.mux.broadcast,
                    &populated,
                )
                .then_some(seq)
            })
            .collect();
        drop(populated);
        for seq in reset_windows {
            self.set_window_broadcast_scope(seq, BroadcastScope::Off);
        }
    }

    pub(super) fn open_config_file(&self, path: Option<std::path::PathBuf>) {
        if let Some(path) = path {
            let tr = self.ui_text;
            system_opener::open(path.clone(), move |e| {
                log::warn!("Action::EditConfig: failed to open {}: {e}", path.display());
                fire_notify(
                    tr.text(kettle_i18n::Text::NotifyTitleConfigNotOpened),
                    tr.text(kettle_i18n::Text::NotifyBodyConfigOpenFailed),
                );
            });
        } else {
            log::warn!(
                "Action::EditConfig: no config path resolved \
                 (set $XDG_CONFIG_HOME or pass --config)"
            );
            fire_notify(
                self.ui_text
                    .text(kettle_i18n::Text::NotifyTitleConfigNotOpened),
                self.ui_text.text(kettle_i18n::Text::NotifyBodyConfigNoPath),
            );
        }
    }

    /// Open the in-app Settings overlay on its first row, over nothing else.
    /// An open panel stays as it is: the app menu's Settings… (Cmd+,) on it
    /// keeps its category, row and search, and what sits over it.
    pub(super) fn open_settings(&mut self, ws: &mut WindowState) {
        if ws.settings_nav.is_some() {
            return;
        }
        self.close_all_modals(ws);
        if self.cpu_only {
            // Listing adapters would load a GPU driver into a process that
            // draws on the CPU; the GPU rows keep their configured values.
            self.gpu_choices.clear();
            self.gpu_discovery_pending = false;
        } else if let Some(choices) = crate::gpu_discovery::GPU_DISCOVERY.cached() {
            self.gpu_choices = choices.clone();
            self.gpu_discovery_pending = false;
        } else {
            self.gpu_discovery_pending = true;
            let proxy = self.proxy.clone();
            crate::gpu_discovery::GPU_DISCOVERY.request(
                crate::gpu_discovery::detect_choices,
                move |choices| {
                    let _ = proxy.send_event(UserEvent::GpusDetected(choices));
                },
            );
        }
        self.font_choices = crate::settings::font_choices(
            ws.renderer
                .iter()
                .flat_map(kettle_render::Renderer::monospace_families),
            &self.cfg.font_family,
        );
        ws.settings_nav = Some(crate::settings::SettingsNav::default());
    }

    /// Move an open Settings overlay to the row that edits config `key`.
    pub(super) fn focus_settings_key(&mut self, ws: &mut WindowState, key: &str) {
        if ws.settings_text_edit.is_some() {
            ws.settings_text_edit = None;
            super::modals::cancel_active_ime_composition(ws);
        }
        let categories = crate::settings::categories(&self.gpu_choices, &self.font_choices);
        if let Some(nav) = ws.settings_nav.as_mut() {
            nav.focus_key(&categories, key);
        }
        ws.accessibility_pending = true;
        if let Some(window) = &ws.window {
            window.request_redraw();
        }
    }

    pub(super) fn handle_action(
        &mut self,
        ws: &mut WindowState,
        action: Action,
        event_loop: &ActiveEventLoop,
    ) {
        self.sync_pane_focus_reports(ws);
        let area = self.area(ws);
        let (cols, rows) = self.grid_of(ws, area);
        let tab_geometry = self.pty_geometry_for_grid(ws, cols, rows);
        let horizontal_split_geometry = self.prospective_split_geometry(ws, Dir::Horizontal, false);
        let vertical_split_geometry = self.prospective_split_geometry(ws, Dir::Vertical, false);
        let waker = self.waker();
        // Snapshot the (tab, pane-leaf) the cursor lives in so we can detect
        // any focus change the action causes.
        let pre_focus = self.focus_key(ws);
        let save_session = !matches!(
            action,
            Action::ScrollPageUp
                | Action::ScrollPageDown
                | Action::ScrollPageUpHalf
                | Action::ScrollPageDownHalf
                | Action::ScrollLineUp
                | Action::ScrollLineDown
                | Action::ScrollToTop
                | Action::ScrollToBottom
        );
        match action {
            Action::NewTab => {
                // Fire LuaEvent::TabAdd with the new active tab index (via
                // fire_tab_add_event) only when a tab was actually created, so
                // Lua never hears of a tab that doesn't exist. A PTY-spawn
                // failure is logged.
                match ws.mux.new_tab_geometry(&self.cfg, tab_geometry, waker) {
                    Ok(()) => self.fire_tab_add_event(ws),
                    Err(e) => log::warn!("could not open a new tab (shell spawn failed?): {e}"),
                }
            }
            Action::NewWindow => {
                // Open a real second window in this process, so tabs can move
                // live between windows and all windows share the GPU device. If
                // the window can't be created, fall back to a new tab (degraded
                // but useful).
                if let Err(_unopened) =
                    self.open_window(event_loop, WindowOpen::Fresh { cwd: None }, None, None)
                {
                    match ws.mux.new_tab_geometry(&self.cfg, tab_geometry, waker) {
                        Ok(()) => self.fire_tab_add_event(ws),
                        Err(e) => {
                            log::warn!("new-window fallback: could not open a tab: {e}")
                        }
                    }
                }
            }
            Action::SplitRight | Action::SplitLeft => {
                // Split Left puts the new pane first, as Ghostty's
                // `new_split:left` does.
                let new_first = action == Action::SplitLeft;
                let geometry = if new_first {
                    self.prospective_split_geometry(ws, Dir::Horizontal, true)
                } else {
                    horizontal_split_geometry
                };
                // If the focused pane has entered a shell it launched
                // (e.g. typed `wsl` in pwsh), clone THAT shell + its dir; else
                // clone the pane's own launch command.
                let detected = self.focused_foreground_shell(ws);
                let res = match detected {
                    Some(s) => ws.mux.split_with_geometry(
                        Dir::Horizontal,
                        new_first,
                        &self.cfg,
                        geometry,
                        waker,
                        s.argv,
                        s.cwd,
                    ),
                    None => ws.mux.split_geometry(
                        Dir::Horizontal,
                        new_first,
                        &self.cfg,
                        geometry,
                        waker,
                    ),
                };
                if let Err(e) = res {
                    report_split_failure(
                        if new_first { "left" } else { "right" },
                        &e,
                        &self.ui_text,
                    );
                } else {
                    self.restore_scaled_zoom_font(ws);
                }
            }
            Action::SplitDown | Action::SplitUp | Action::SplitAuto => {
                // `split_auto` cuts along the pane's LONGER axis, the way
                // Terminator does; `split_down` and `split_up` are always
                // vertical, and Split Up puts the new pane first.
                let dir = if action == Action::SplitAuto {
                    self.auto_split_dir(ws)
                } else {
                    Dir::Vertical
                };
                let new_first = action == Action::SplitUp;
                let geometry = if new_first {
                    self.prospective_split_geometry(ws, Dir::Vertical, true)
                } else if dir == Dir::Horizontal {
                    horizontal_split_geometry
                } else {
                    vertical_split_geometry
                };
                let detected = self.focused_foreground_shell(ws);
                let res = match detected {
                    Some(s) => ws.mux.split_with_geometry(
                        dir, new_first, &self.cfg, geometry, waker, s.argv, s.cwd,
                    ),
                    None => ws
                        .mux
                        .split_geometry(dir, new_first, &self.cfg, geometry, waker),
                };
                if let Err(e) = res {
                    report_split_failure(if new_first { "up" } else { "down" }, &e, &self.ui_text);
                } else {
                    self.restore_scaled_zoom_font(ws);
                }
            }
            Action::ClosePane => {
                // Prompt per pane when ask_before_closing = Always, and under
                // the default Busy (and BusyOrMultiple) when a job owns this
                // pane's terminal. MultipleTerminals doesn't prompt (single
                // pane); see `close_needs_prompt` for the matrix. Ghostty
                // `confirm-close-surface` parity: a pane idle at an
                // integrated-shell prompt has no work to lose, so skip the
                // confirm. Plain shells (no OSC 133 marks) never report idle.
                let busy = usize::from(
                    ws.mux
                        .focused()
                        .map(|p| !p.held && !p.term.shell_idle())
                        .unwrap_or(true),
                );
                // Name the pane now — by the time the prompt is answered,
                // "focused" may mean a different one.
                if let Some(target) = ws.mux.active_focus()
                    && self.confirm_close(ws, 1, busy, ConfirmAction::ClosePane(target))
                {
                    return;
                }
                // Capture the focused pane id BEFORE the close —
                // afterward active_focus() returns the promoted sibling.
                let closing_pane = ws.mux.active_focus();
                if let Some(id) = closing_pane {
                    self.fire_pane_close_event(ws, id);
                }
                let was_last = ws.mux.close_focused();
                if was_last {
                    self.request_window_close(ws.seq);
                } else {
                    // Redraw and re-emit the focus event now. The split tree
                    // has collapsed (sibling promoted to root), but the
                    // renderer cache and the PaneFocus event's last-fired pane
                    // id stay stale until something schedules a frame. On
                    // Windows under wgpu DX12 this stale state was reported as
                    // a crash, most likely the tab-bar render path indexing a
                    // removed pane and panicking on its dropped
                    // Arc<Mutex<Terminal>> lock.
                    if let Some(w) = &ws.window {
                        w.request_redraw();
                    }
                    // Fire PaneFocus for the promoted sibling so plugins that
                    // observe focus drop stale per-pane state.
                    self.poll_focus_event(ws);
                }
            }
            Action::CloseTab => {
                // Close the
                // active tab via the modal when ask_before_closing
                // says so. scope_count = leaves in the active tab
                // (panes_in_tab below).
                let (panes_in_tab, busy_in_tab) = tab_close_scope(ws, ws.mux.active);
                if self.confirm_close(
                    ws,
                    panes_in_tab,
                    busy_in_tab,
                    ConfirmAction::CloseTabHolding(ws.mux.tab_anchor_panes(ws.mux.active)),
                ) {
                    return;
                }
                // Capture the active index BEFORE close
                // so the LuaEvent::TabClose payload is meaningful
                // (after close, ws.mux.active points at a
                // different tab), via the shared fire_tab_close_event
                // helper.
                let closing_idx = ws.mux.active;
                if ws.mux.close_tab() {
                    self.request_window_close(ws.seq);
                }
                self.fire_tab_close_event(ws, closing_idx);
            }
            Action::CloseWindow => {
                // Phase 5 of the confirm-dialog design:
                // intercept via the `should_prompt` helper.
                // When ask-before-closing fires, open the modal
                // with on_confirm=CloseWindow; the modal's Confirm
                // dispatch (in the key handler) re-runs the close
                // path below.
                let (scope, busy) = window_close_scope(ws);
                if self.confirm_close(
                    ws,
                    scope,
                    busy,
                    ConfirmAction::CloseWindow {
                        drop_panes: DropPanes::Yes,
                    },
                ) {
                    return;
                }
                // Unlike `CloseTab`, drop *every* tab and pane in this window,
                // not just the focused tab.
                self.close_window_now(ws, DropPanes::Yes);
            }
            Action::NextTab => ws.mux.next_tab(),
            Action::PrevTab => ws.mux.prev_tab(),
            Action::FocusNext => ws.mux.focus_cycle(area, true),
            Action::FocusPrev => ws.mux.focus_cycle(area, false),
            Action::FocusLeft => ws.mux.focus_dir(area, -1, 0),
            Action::FocusRight => ws.mux.focus_dir(area, 1, 0),
            // Terminator rearranges panes by dragging a terminal onto another.
            // This is the same rearrangement addressed by direction: take the
            // focused pane and put it beside whichever pane focus would have
            // moved to, on that side. The neighbour search is the one
            // `goto_split` uses, so the pane lands where you were looking.
            Action::MovePaneLeft
            | Action::MovePaneRight
            | Action::MovePaneUp
            | Action::MovePaneDown => {
                let (dx, dy, dir, before) = match action {
                    Action::MovePaneLeft => (-1, 0, Dir::Horizontal, true),
                    Action::MovePaneRight => (1, 0, Dir::Horizontal, false),
                    Action::MovePaneUp => (0, -1, Dir::Vertical, true),
                    _ => (0, 1, Dir::Vertical, false),
                };
                if let Some(target) = ws.mux.pane_in_direction(area, dx, dy)
                    && let Some(moving) = ws.mux.active_focus()
                    && ws.mux.move_pane_beside(moving, target, dir, before)
                {
                    // The rearrangement changes every pane's rect, so the PTYs
                    // have to hear about it, and the layout is worth keeping.
                    self.resize_all(ws);
                    self.save_session(ws);
                    if let Some(w) = &ws.window {
                        w.request_redraw();
                    }
                }
            }
            Action::FocusUp => ws.mux.focus_dir(area, 0, -1),
            Action::FocusDown => ws.mux.focus_dir(area, 0, 1),
            Action::ResizeLeft => ws.mux.resize_focus(Dir::Horizontal, -0.03),
            Action::ResizeRight => ws.mux.resize_focus(Dir::Horizontal, 0.03),
            Action::ResizeUp => ws.mux.resize_focus(Dir::Vertical, -0.03),
            Action::ResizeDown => ws.mux.resize_focus(Dir::Vertical, 0.03),
            Action::Copy => {
                // Terminator's `smart_copy`:
                //   smart_copy = true  (default) → if no selection, skip
                //     the clipboard write so the existing clipboard
                //     content is preserved. Lets a user Ctrl+Shift+C
                //     without losing a previous copy when they forgot
                //     to highlight first.
                //   smart_copy = false → always trigger the copy. If
                //     there's no selection, write empty — this CLOBBERS
                //     the clipboard. Deliberate UX choice for users who
                //     want Ctrl+Shift+C to consistently mean "the
                //     clipboard now reflects the current selection
                //     (empty or not)" without smart heuristics.
                let selection_text = ws
                    .mux
                    .focused()
                    .and_then(|p| p.term.term.lock().ok())
                    .map(|t| {
                        kettle_core::selection_text_for_copy(
                            &t,
                            16 * 1024 * 1024,
                            self.cfg.copy_trim_whitespace,
                        )
                    })
                    .transpose();
                let selection_text = match selection_text {
                    Ok(text) => text.flatten(),
                    Err(_) => {
                        log::warn!("copy: selection exceeds the 16 MiB limit");
                        return;
                    }
                };
                let payload = match copy_clipboard_decision(selection_text, self.cfg.smart_copy) {
                    Ok(payload) => payload,
                    Err(error) => {
                        log::warn!("copy: could not prepare selection text: {error}");
                        return;
                    }
                };
                let mut copied = false;
                if let Some(s) = payload
                    && let Some(cb) = &mut self.clipboard
                {
                    let had_selection = !s.is_empty();
                    match cb.set_text(s) {
                        Ok(()) => copied = had_selection,
                        Err(error) => log::warn!("clipboard set_text failed (copy): {error}"),
                    }
                }
                // Terminator parity (terminatorlib/config.py:91
                // `clear_select_on_copy`): if the config asked, drop the
                // selection so the user sees the copy "took". Default
                // false matches Terminator's default — the selection
                // stays so re-Copy still works.
                if copied && self.cfg.clear_select_on_copy {
                    self.clear_selection_on_input(ws);
                    if let Some(w) = &ws.window {
                        w.request_redraw();
                    }
                }
            }
            Action::Paste => self.paste_clipboard(ws),
            // The font size is window-wide, so zooming all panes is the same
            // as zooming one.
            Action::IncreaseFontSize
            | Action::DecreaseFontSize
            | Action::ResetFontSize
            | Action::ZoomInAll
            | Action::ZoomOutAll
            | Action::ZoomNormalAll => {
                if let Some(r) = ws.renderer.as_mut() {
                    // Step the logical font size directly. Back-deriving it
                    // from `r.cell_h` (physical px) would double-apply the
                    // scale factor on HiDPI.
                    r.set_font_size(font_size_after(&action, r.font_size(), self.cfg.font_size));
                }
                self.show_font_size_chip(ws);
                // The user changed the font OUTSIDE a scaled-zoom
                // enter/exit, so the saved pre-zoom size is now stale — drop it
                // so a later zoom-out keeps this new chosen size instead of
                // reverting to the old one.
                ws.scaled_zoom_prev_font_size = None;
            }
            Action::ToggleSearchRegex => {
                if ws.search.open {
                    self.activate_search_control(ws, kettle_render::SearchControl::Regex);
                }
            }
            Action::StartSearch => {
                self.open_search(ws);
            }
            Action::ToggleBroadcastAll
            | Action::ToggleBroadcastOff
            | Action::ToggleBroadcastGroup
            | Action::ToggleBroadcastWindow
            | Action::ToggleBroadcastPanesInTab => {
                if !self.apply_broadcast_action(ws, &action) {
                    return;
                }
            }
            Action::ToggleZoom => {
                // A tab with one pane has nothing to expand: entering zoom
                // there would only leave a hidden flag that the first split
                // then silently cleared. A zoomed tab can always leave zoom.
                // ScaledZoom keeps its font step on a single pane.
                if ws.mux.is_zoomed() || ws.mux.active_pane_count() > 1 {
                    // Route through the helper ScaledZoom uses, so un-zooming
                    // via the plain toggle still restores or clears a pending
                    // scaled-zoom font baseline. See `toggle_zoom_with_scale`.
                    self.toggle_zoom_with_scale(ws, None);
                }
            }
            // Ghostty `equalize_splits` parity: rebalance the active tab's
            // split tree to equal pane areas, then push the new geometry into
            // the PTYs.
            Action::EqualizeSplits => {
                if let Some(t) = ws.mux.tabs.get_mut(ws.mux.active) {
                    t.root.equalize();
                }
                self.resize_all(ws);
                self.save_session(ws);
            }
            // Ghostty's `text:` action, and what gives `⌘⌫` something to mean.
            // Unlike the five other text-writing actions this goes through
            // `write_terminal_input` rather than `feed_input`: it stands in for
            // a keystroke, so it should clear the selection, scroll on
            // keystroke and reach every pane of a broadcast, exactly as typing
            // the same bytes would. That helper also invalidates the affected
            // pane's media-paste receipt, which every authored-input route owes.
            Action::SendText(text) => {
                let _ = self.write_terminal_input(ws, text.as_bytes());
            }
            Action::SendNewline => {
                // Terminator parity (`key_send_newline`): write a literal
                // `\n` for shell line-editors that consume Enter normally
                // but expect an explicit `\n` for line continuation
                // (multi-line readline prompts). Typed-input semantics, so
                // read-only drops it.
                self.write_focused_terminal_input(ws, b"\n");
            }
            // Terminator parity (`key_preferences` /
            // `key_preferences_keybindings`). Terminator opens a GUI
            // Preferences dialog; kettle's preferences live in its config file,
            // so the preferences keybind opens that file with the OS's
            // registered handler. If no config file is loaded (kettle started
            // with `--config` pointing at a missing path, or no profile
            // resolved), it falls back to `Config::default_path()`.
            Action::EditConfig => {
                self.open_config_file(
                    self.config_path
                        .clone()
                        .or_else(kettle_config::Config::default_path),
                );
            }
            // Preferences submenu toggles. Each dispatch updates `self.cfg` so
            // the change applies now, and writes `key = value` back to the
            // user's config file via the `persist_config_toggle` helper (atomic
            // temp+rename, comment-preserving, with a first-write backup at
            // `<config>.bak`). Re-opening the menu picks up the new state.
            Action::SetScrollbarAlways => {
                self.cfg.scrollbar = kettle_config::ScrollbarMode::Always;
                self.persist_pref("scrollbar", "always");
            }
            Action::SetScrollbarAuto => {
                self.cfg.scrollbar = kettle_config::ScrollbarMode::Auto;
                self.persist_pref("scrollbar", "auto");
            }
            Action::SetScrollbarNever => {
                self.cfg.scrollbar = kettle_config::ScrollbarMode::Never;
                self.persist_pref("scrollbar", "never");
            }
            // Close-confirmation policy. The confirm bar deliberately does NOT
            // carry a "don't ask again" answer: it decides the close in front
            // of you, while standing policy lives here, where the selected
            // radio IS the feedback and picking another row is the undo.
            Action::SetAskBeforeClosingAlways => {
                self.cfg.ask_before_closing = kettle_config::AskBeforeClosing::Always;
                self.persist_pref("ask-before-closing", "always");
            }
            Action::SetAskBeforeClosingBusy => {
                self.cfg.ask_before_closing = kettle_config::AskBeforeClosing::Busy;
                self.persist_pref("ask-before-closing", "busy");
            }
            Action::SetAskBeforeClosingBusyOrMultiple => {
                self.cfg.ask_before_closing = kettle_config::AskBeforeClosing::BusyOrMultiple;
                self.persist_pref("ask-before-closing", "busy-or-multiple");
            }
            Action::SetAskBeforeClosingMultiple => {
                self.cfg.ask_before_closing = kettle_config::AskBeforeClosing::MultipleTerminals;
                self.persist_pref("ask-before-closing", "multiple-terminals");
            }
            Action::SetAskBeforeClosingNever => {
                self.cfg.ask_before_closing = kettle_config::AskBeforeClosing::Never;
                self.persist_pref("ask-before-closing", "never");
            }
            Action::ToggleCursorBlink => {
                self.cfg.cursor_blink = !self.cfg.cursor_blink;
                ws.mux
                    .set_cursor_defaults(self.cfg.cursor_style, self.cfg.cursor_blink);
                // Turning blink on from the menu after the idle timeout
                // must show it blinking, not rest steady until a keystroke.
                self.reset_blink_phase(ws);
                self.persist_pref(
                    "cursor-blink",
                    if self.cfg.cursor_blink {
                        "true"
                    } else {
                        "false"
                    },
                );
            }
            Action::ToggleCopyOnSelect => {
                self.cfg.copy_on_select = !self.cfg.copy_on_select;
                self.persist_pref(
                    "copy-on-select",
                    if self.cfg.copy_on_select {
                        "true"
                    } else {
                        "false"
                    },
                );
            }
            Action::SetBellOff => {
                self.cfg.bell = kettle_config::BellMode::Off;
                self.persist_pref("bell", "off");
            }
            Action::SetBellVisual => {
                self.cfg.bell = kettle_config::BellMode::Visual;
                self.persist_pref("bell", "visual");
            }
            Action::SetBellAttention => {
                self.cfg.bell = kettle_config::BellMode::Attention;
                self.persist_pref("bell", "attention");
            }
            Action::SetBellBoth => {
                self.cfg.bell = kettle_config::BellMode::Both;
                self.persist_pref("bell", "both");
            }
            Action::ToggleMouseHide => {
                self.cfg.mouse_hide_while_typing = !self.cfg.mouse_hide_while_typing;
                self.persist_pref(
                    "mouse-hide-while-typing",
                    if self.cfg.mouse_hide_while_typing {
                        "true"
                    } else {
                        "false"
                    },
                );
            }
            // Open the README through the same background launcher as URL clicks.
            Action::ShowHelp => {
                let url = "https://github.com/Reddimus/kettle#readme";
                system_opener::open(url, move |e| {
                    log::warn!("Action::ShowHelp: failed to open {url}: {e}");
                });
            }
            // Terminator parity (`key_scaled_zoom`). Toggle pane zoom and scale
            // the font 1.5x so glyphs grow with the enlarged pane, then restore
            // the saved size on exit. `ToggleZoom` shares this save/restore via
            // `toggle_zoom_with_scale`, which reads the post-toggle zoom flag
            // and pairs save/restore through one `Option<f32>`, so mixing the
            // two actions keeps the state in step.
            Action::ScaledZoom => {
                self.toggle_zoom_with_scale(ws, Some(1.5));
            }
            Action::ToggleQuickTerminal => {
                // A dispatch temporarily checks its source window out of the map.
                // Queue the global operation until the epilogue returns it.
                let _ = self.proxy.send_event(UserEvent::ToggleQuickTerminal);
            }
            Action::ToggleFullscreen => {
                if let Some(w) = &ws.window {
                    w.set_fullscreen(if w.fullscreen().is_some() {
                        None
                    } else {
                        Some(Fullscreen::Borderless(None))
                    });
                }
            }
            Action::ClearHistory => {
                // CSI 3 J (ED 3) clears scrollback only and keeps the visible
                // screen and grid state, unlike Reset (`\e c`, RIS), which
                // wipes everything. kitty / iTerm2 / WezTerm all expose this as
                // "Clear Scrollback" or similar. With group input on, clear
                // every pane the user is typing into, in every window the
                // broadcast scope reaches, not just the focused one.
                const CLEAR_SCROLLBACK: &[u8] = b"\x1b[3J";
                if ws.mux.is_broadcast_on() {
                    let targets = ws.mux.broadcast_target_ids();
                    apply_terminal_control(&ws.mux, &targets, CLEAR_SCROLLBACK);
                    if crate::mux::Mux::scope_crosses_windows(&ws.mux.broadcast) {
                        let scope = ws.mux.broadcast.clone();
                        for other in self.windows.values() {
                            let targets = other.mux.foreign_target_ids(&scope);
                            apply_terminal_control(&other.mux, &targets, CLEAR_SCROLLBACK);
                        }
                    }
                } else if let Some(pane_id) = ws.mux.active_focus() {
                    apply_terminal_control(&ws.mux, &[pane_id], CLEAR_SCROLLBACK);
                }
                if let Some(w) = &ws.window {
                    w.request_redraw();
                }
            }
            Action::Reset => {
                // RIS (`ESC c`) full-resets the engine: clears the grid,
                // restores DEC modes to defaults, drops the alt-screen back.
                // The PTY child then sees a fresh prompt next time it draws.
                // Kettle also owns UI state OUTSIDE the engine (selection,
                // scrollback display-offset, and the search, command palette,
                // hint mode and SSH launcher overlays), so sweep that too, or a
                // stale highlight or open modal survives the reset.
                if let Some(pane_id) = ws.mux.active_focus() {
                    // The reset turns mouse reporting off, so a held button's
                    // release goes to the program first.
                    self.release_held_buttons(ws, |held| held.pane == Some(pane_id));
                    apply_terminal_control(&ws.mux, &[pane_id], b"\x1bc");
                }
                self.clear_selection_on_input(ws);
                self.close_all_modals(ws);
                // Reset the blink phase so the cursor shows at once. Otherwise
                // a Reset during the blink-off phase hides the cursor for up to
                // one blink interval, and Reset is the chord users hit to
                // recover a visually-jammed terminal. Shares `reset_blink_phase`
                // with the focus-change and modal-close paths.
                self.reset_blink_phase(ws);
            }
            Action::ScrollPageUp
            | Action::ScrollPageDown
            | Action::ScrollLineUp
            | Action::ScrollLineDown
            | Action::ScrollToTop
            | Action::ScrollToBottom => {
                if let Some(p) = ws.mux.focused()
                    && let Ok(mut t) = p.term.term.lock()
                {
                    t.scroll_display(match action {
                        Action::ScrollPageUp => Scroll::PageUp,
                        Action::ScrollPageDown => Scroll::PageDown,
                        // `Scroll::Delta(+n)` scrolls *back* (toward older
                        // lines) — same sign convention the mouse-wheel
                        // path uses; line-up = +1, line-down = -1.
                        Action::ScrollLineUp => Scroll::Delta(1),
                        Action::ScrollLineDown => Scroll::Delta(-1),
                        Action::ScrollToTop => Scroll::Top,
                        _ => Scroll::Bottom,
                    });
                }
            }
            Action::SelectAll => {
                self.finish_selection_gesture(ws);
                let mut selected = false;
                if let Some(p) = ws.mux.focused()
                    && let Ok(mut t) = p.term.term.lock()
                {
                    kettle_core::select_whole_buffer(&mut t);
                    selected = t.selection.is_some();
                }
                if selected && self.cfg.copy_on_select {
                    self.copy_selection(ws);
                }
            }
            Action::SelectToTop | Action::SelectToBottom => {
                self.finish_selection_gesture(ws);
                // Extend the selection to the first line / last cell of the
                // buffer (the AskUbuntu "select all in terminator" gesture,
                // Shift+Home / Shift+End), then scroll to reveal the new extent.
                let to_top = matches!(action, Action::SelectToTop);
                let mut selected = false;
                if let Some(p) = ws.mux.focused()
                    && let Ok(mut t) = p.term.term.lock()
                {
                    use kettle_core::Dimensions;
                    let (top, bottom) = selection_buffer_bounds(
                        t.grid().history_size(),
                        t.grid().screen_lines(),
                        t.grid().columns(),
                    );
                    let (edge, side) = if to_top {
                        (top, kettle_core::Side::Left)
                    } else {
                        (bottom, kettle_core::Side::Right)
                    };
                    match t.selection.as_mut() {
                        // Grow an existing selection's active end toward the
                        // edge, keeping its anchor (editor-style range growth).
                        Some(sel) => sel.update(edge, side),
                        // No selection yet: anchor at the cursor, extend to edge.
                        None => {
                            let anchor = t.grid().cursor.point;
                            let mut sel = kettle_core::Selection::new(
                                kettle_core::SelectionType::Simple,
                                anchor,
                                kettle_core::Side::Left,
                            );
                            sel.update(edge, side);
                            t.selection = Some(sel);
                        }
                    }
                    selected = t.selection.is_some();
                    t.scroll_display(if to_top { Scroll::Top } else { Scroll::Bottom });
                }
                if selected && self.cfg.copy_on_select {
                    self.copy_selection(ws);
                }
            }
            Action::JumpPrevPrompt | Action::JumpNextPrompt => {
                let prev = matches!(action, Action::JumpPrevPrompt);
                let reduce_motion = !self.motion_allowed();
                if let Some(pane_id) = ws.mux.active_focus()
                    && let Some(p) = ws.mux.panes.get_mut(&pane_id)
                    && let Some(row) = p.term.jump_to_prompt_row(prev)
                {
                    ws.prompt_jump_highlights.insert(
                        pane_id,
                        crate::window_state::PromptJumpHighlight {
                            row,
                            started: std::time::Instant::now(),
                            reduce_motion,
                        },
                    );
                    if let Some(window) = &ws.window {
                        window.request_redraw();
                    }
                }
            }
            // From a chord or the palette: the newest command's output. The
            // terminal menu's row picks its own (`dispatch_context_menu_click`).
            Action::SelectCommandOutput => {
                if let Some(p) = ws.mux.focused() {
                    select_command_output(&p.term, None);
                }
            }
            Action::OpenSsh => {
                self.close_all_modals(ws);
                open_ssh_launcher(
                    ws,
                    &self.cfg,
                    &self.ui_text,
                    kettle_config::ssh_config::user_ssh_config_path,
                );
            }
            Action::CommandPalette | Action::ShowKeybinds => {
                self.close_all_modals(ws);
                ws.palette_bound_only = matches!(action, Action::ShowKeybinds);
                profiles::open_profile_palette(ws, self.profile_inventory.snapshot());
            }
            // Open the in-app settings overlay (Ctrl+, / right-click
            // → Settings / palette "Open settings").
            Action::OpenSettings => self.open_settings(ws),
            Action::SaveLayout => {
                self.close_all_modals(ws);
                ws.editing_title = begin_title_edit(
                    &ws.mux,
                    TitleEditScope::SaveLayout,
                    GroupBulkScope::Single,
                    "",
                );
                ws.pending_resize = true;
            }
            Action::LaunchProfile(name) => {
                super::profiles::launch_profile(&self.profile_launch_gate, name, self.ui_text);
            }
            Action::OpenProfilesDirectory => {
                let path = kettle_config::Config::default_path()
                    .and_then(|p| p.parent().map(|d| d.join("profiles")));
                let tr = self.ui_text;
                if let Some(path) = path {
                    if kettle_state::create_private_dirs(&path).is_ok() {
                        system_opener::open(path, move |_| {
                            fire_notify(
                                tr.text(kettle_i18n::Text::NotifyProfilesFailed),
                                tr.text(kettle_i18n::Text::NotifyProfilesFailedBody),
                            )
                        });
                    } else {
                        fire_notify(
                            tr.text(kettle_i18n::Text::NotifyProfilesFailed),
                            tr.text(kettle_i18n::Text::NotifyProfilesFailedBody),
                        );
                    }
                } else {
                    fire_notify(
                        tr.text(kettle_i18n::Text::NotifyProfilesFailed),
                        tr.text(kettle_i18n::Text::NotifyProfilesFailedBody),
                    );
                }
            }
            Action::OpenLayoutPicker => {
                self.close_all_modals(ws);
                ws.layout_picker_entries = crate::session::Session::list_layouts();
                ws.layout_picker_input = Some((Default::default(), 0));
                reset_picker_view(ws);
            }
            Action::StartGlobalSearch => {
                self.open_global_search(ws);
            }
            Action::OpenThemePicker => self.open_theme_picker(ws),
            Action::OpenMediaShelf => self.open_media_shelf(ws),
            Action::PreviewClipboardPath => self.preview_copied_file(ws),
            Action::FocusPreview => self.focus_preview(ws),
            // The silent preview, labelled as such, never the video itself.
            Action::PreviewPlay => {
                if let Some(pane) = ws.mux.active_focus()
                    && ws.preview_panels.contains_key(&pane)
                {
                    self.toggle_lane_preview(ws, pane);
                }
            }
            Action::RenderClipboardAsDiagram => self.preview_copied_diagram(ws, false),
            Action::RenderSelectionAsDiagram => self.preview_copied_diagram(ws, true),
            Action::CopyAgentSetup => self.copy_agent_setup(),
            Action::PreviewNext
            | Action::PreviewPrevious
            | Action::PreviewNextDiagram
            | Action::PreviewPreviousDiagram
            | Action::ClosePreview
            | Action::PreviewSource
            | Action::PreviewCanvas
            | Action::PreviewCopy
            | Action::PreviewReload
            | Action::VideoPlay
            | Action::VideoMute
            | Action::PreviewZoomIn
            | Action::PreviewZoomOut
            | Action::PreviewFit => {
                if let Some(hit) = lane_action_hit(&action)
                    && let Some(pane) = ws.mux.active_focus()
                    && ws.preview_panels.contains_key(&pane)
                {
                    self.act_on_preview(ws, pane, hit);
                }
            }
            Action::HintMode | Action::PreviewLink => {
                let preview = matches!(action, Action::PreviewLink);
                let targets = self.collect_hints(ws, preview);
                if targets.is_empty() {
                    // Nothing in the pane to label: say so, a notification
                    // for previews and a brief pane status for the plain
                    // quick select. A quick select already open stays as it
                    // was.
                    if preview {
                        let tr = self.ui_text;
                        fire_notify(
                            tr.text(kettle_i18n::Text::NotifyTitlePreviewNothing),
                            tr.text(kettle_i18n::Text::NotifyBodyPreviewNothing),
                        );
                    } else {
                        show_no_hints(ws, std::time::Instant::now());
                    }
                } else {
                    ws.no_hints_notice.dismiss();
                    self.close_all_modals(ws);
                    // The purpose goes with the targets it chose.
                    ws.hint_state = Some((targets, String::new()));
                    ws.hint_preview = preview;
                }
            }
            Action::ToggleViMode => {
                if ws.vi_mode.is_some() {
                    self.exit_vi_mode(ws);
                } else {
                    self.enter_vi_mode(ws);
                }
                if let Some(w) = &ws.window {
                    w.request_redraw();
                }
            }
            Action::OpenContextMenu => {
                if let Some(focus) = ws.preview_focus {
                    self.open_preview_menu(ws, focus.pane, None);
                } else {
                    // Not a click: the menu opens at the text cursor, where
                    // the keyboard is, below or above its line but never over
                    // it.
                    let point = self.keyboard_menu_point(ws);
                    let (px, py) = point.unwrap_or((ws.cursor.x as f32, ws.cursor.y as f32));
                    self.open_context_menu(ws, px, py, false);
                    if let Some(point) = point {
                        let line = self.text_line_anchor(ws, point);
                        self.place_context_menu_at_line(ws, line);
                    }
                }
            }
            Action::UndoCloseTab => {
                let waker = self.waker();
                match ws
                    .mux
                    .undo_close_tab_geometry(&self.cfg, tab_geometry, waker)
                {
                    Ok(true) => {
                        self.resize_all(ws);
                        self.fire_tab_add_event(ws);
                    }
                    Ok(false) => {
                        log::debug!("undo_close_tab: ring is empty, nothing to restore");
                    }
                    Err(e) => log::error!("undo_close_tab failed: {e}"),
                }
            }
            Action::DuplicateTab => {
                let waker = self.waker();
                if let Err(e) =
                    ws.mux
                        .duplicate_focused_tab_geometry(&self.cfg, tab_geometry, waker)
                {
                    log::error!("duplicate_tab failed: {e}");
                } else {
                    self.resize_all(ws);
                    self.fire_tab_add_event(ws);
                }
            }
            Action::DuplicatePane => {
                let waker = self.waker();
                if let Err(e) = ws.mux.duplicate_focused_pane_geometry(
                    crate::mux::Dir::Horizontal,
                    &self.cfg,
                    horizontal_split_geometry,
                    waker,
                ) {
                    log::error!("duplicate_pane failed: {e}");
                } else {
                    self.restore_scaled_zoom_font(ws);
                    self.resize_all(ws);
                }
            }
            Action::NextTheme | Action::PrevTheme => {
                let fwd = matches!(action, Action::NextTheme);
                // Stay with the current theme's appearance, one similar
                // look at a time; switching light and dark is its own action.
                let name = kettle_config::Theme::cycle_by_look(&self.cfg.theme_name, fwd);
                let key = self.theme_pick_key();
                match key {
                    "light-theme" => self.cfg.light_theme = name.to_string(),
                    "dark-theme" => self.cfg.dark_theme = name.to_string(),
                    _ => {}
                }
                self.set_runtime_theme_name(ws, name);
                if !self.persist_pref(key, name) {
                    // Config-governed; notify on failure.
                    fire_notify(
                        self.ui_text
                            .text(kettle_i18n::Text::NotifyTitleThemeNotSaved),
                        self.ui_text.text(kettle_i18n::Text::NotifyBodyNotSaved),
                    );
                }
            }
            Action::ToggleLightDark => self.toggle_light_dark(ws),
            Action::ToggleSessionLog => {
                // Terminator parity (`plugins/logger.py`):
                // toggle the focused pane's session log. This arm computes the
                // path; the persistence worker performs all filesystem I/O.
                // Routed through `Terminal::set_log_path` so secure file
                // preparation, the reader's lock-skip flag, and the bounded
                // writer stay in one transition without filesystem I/O here.
                if let Some(pane) = ws.mux.focused() {
                    if pane.term.log_enabled() {
                        match pane.term.set_log_path(None) {
                            Ok(_) => log::info!("toggle-session-log: stopped"),
                            Err(error) => {
                                log::warn!("toggle-session-log: stop failed: {error}");
                                fire_notify(
                                    self.ui_text
                                        .text(kettle_i18n::Text::NotifyTitleSessionLogError),
                                    self.ui_text
                                        .text(kettle_i18n::Text::NotifyBodySessionLogStopFailed),
                                );
                            }
                        }
                    } else {
                        let secs = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs())
                            .unwrap_or(0);
                        let cache = cache_dir_from_env(|k| std::env::var(k).ok());
                        let path = session_log_path(secs, std::process::id(), cache.as_deref());
                        // Propagate the config's strip-ANSI choice before the
                        // log goes live, so the first admitted read honors it.
                        if let Ok(mut strip) = pane.term.log_strip_ansi.lock() {
                            *strip = self.cfg.log_strip_ansi;
                        }
                        match pane.term.set_log_path(Some(path.clone())) {
                            Ok(_) => log::info!(
                                "toggle-session-log: queued asynchronous open for {}",
                                path.display()
                            ),
                            Err(error) => {
                                log::warn!(
                                    "toggle-session-log: start {} failed: {error}",
                                    path.display()
                                );
                                fire_notify(
                                    self.ui_text
                                        .text(kettle_i18n::Text::NotifyTitleSessionLogError),
                                    self.ui_text
                                        .text(kettle_i18n::Text::NotifyBodySessionLogStartFailed),
                                );
                            }
                        }
                    }
                }
            }
            Action::TakeScreenshot => {
                // Compute the output path, queue the
                // request, then fire a desktop notification so the
                // user knows where to look. Also compute
                // the focused pane's rect at dispatch time so the
                // screenshot crops to just that pane. Computed
                // BEFORE the `&mut ws.renderer` borrow to keep
                // the borrow window narrow.
                let area = self.area(ws);
                let active = ws.mux.active;
                let focus_id = ws.mux.tabs.get(active).map(|t| t.focus).unwrap_or(0);
                let crop = ws
                    .mux
                    .leaves(active, area)
                    .into_iter()
                    .find(|(id, _)| *id == focus_id)
                    .map(|(_, rect)| rect);
                if let Some(renderer) = ws.renderer.as_mut() {
                    let secs = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    let cache = cache_dir_from_env(|k| std::env::var(k).ok());
                    let path = session_screenshot_path(secs, std::process::id(), cache.as_deref());
                    let path_str = path.display().to_string();
                    let proxy = self.proxy.clone();
                    let (completion, receiver) = std::sync::mpsc::channel();
                    let request = kettle_render::ScreenshotRequest {
                        out_path: path,
                        output_policy: kettle_render::ScreenshotOutputPolicy::PrivateState,
                        crop,
                        completion: Some(completion),
                        cancellation: None,
                        recovery_wake: Some(kettle_render::ScreenshotRecoveryWake::new(
                            move || {
                                let _ = proxy.send_event(UserEvent::Wakeup);
                            },
                        )),
                    };
                    if ws.screenshot_completion.is_none()
                        && renderer.set_pending_screenshot(request).is_ok()
                    {
                        ws.screenshot_completion = Some(receiver);
                        log::info!("take_screenshot: queued -> {path_str}");
                        fire_notify(
                            self.ui_text
                                .text(kettle_i18n::Text::NotifyTitleScreenshotQueued),
                            &path_str,
                        );
                    } else {
                        log::warn!("take_screenshot: another capture is in progress");
                        fire_notify(
                            self.ui_text
                                .text(kettle_i18n::Text::NotifyTitleScreenshotBusy),
                            self.ui_text
                                .text(kettle_i18n::Text::NotifyBodyScreenshotWait),
                        );
                    }
                }
            }
            Action::ReloadConfig => self.reload_config_and_background(ws),
            // Terminator's `move_tab` wraps at both ends of the bar; the drag
            // path clamps instead. See `Mux::nudge_active_tab`.
            Action::MoveTabLeft | Action::MoveTabRight => {
                let delta = if action == Action::MoveTabLeft { -1 } else { 1 };
                if ws.mux.nudge_active_tab(delta) {
                    self.save_session(ws);
                }
            }
            Action::NewTabShell(n) => {
                let shells = kettle_core::term::cached_shells();
                if let Some(argv) =
                    self.pending_shell_action
                        .request(ws.seq, n as usize, shells.as_deref())
                {
                    self.open_tab_with_argv(ws, &argv);
                }
            }
            Action::About => self.open_about_panel(ws),
            Action::GotoTab(n) => {
                let i = n as usize;
                if i < ws.mux.tabs.len() {
                    ws.mux.active = i;
                    ws.mux.touch_active_tab_seen();
                    // Even the tab already active, scrolled out of a
                    // title-bar strip, comes back into view.
                    ws.reveal_active_tab();
                }
            }
            // Persistent update actions for bindings and the palette.
            // Both are a debug-logged no-op while no notice is active, so a
            // bound key is harmless the rest of the time.
            Action::OpenUpdate => {
                if !self.open_update_release(ws) {
                    log::debug!("open_update: no update notice is active");
                }
            }
            Action::DismissUpdate => {
                if !self.dismiss_update_notice(ws) {
                    log::debug!("dismiss_update: no update notice is active");
                }
            }
            // Terminator parity: the Edit-title overlay. Each action opens it
            // pre-filled with the current title; Enter applies via the matching
            // setter, Esc cancels. It renders as a thin bar at the top of the
            // window, shaped like the `Action::CommandPalette` overlay.
            Action::EditWindowTitle => {
                self.close_all_modals(ws);
                let pane = ws.mux.active_focus().and_then(|id| ws.mux.panes.get(&id));
                let title = pane.map(|p| p.title.as_str()).unwrap_or("kettle");
                let cwd = pane
                    .and_then(|p| p.term.current_dir_or_native())
                    .unwrap_or_default();
                let initial = match &ws.window_title_override {
                    Some(forced) => super::title::sanitize_title(forced),
                    None => super::title::window_title(
                        &self.cfg.window_title_format,
                        title,
                        &cwd,
                        ws.mux.active + 1,
                    ),
                };
                ws.editing_title = begin_title_edit(
                    &ws.mux,
                    TitleEditScope::Window,
                    GroupBulkScope::Single,
                    &initial,
                );
                ws.pending_resize = true;
                if let Some(w) = &ws.window {
                    w.request_redraw();
                }
            }
            Action::EditTabTitle => {
                self.close_all_modals(ws);
                ws.editing_title = begin_title_edit(
                    &ws.mux,
                    TitleEditScope::Tab,
                    GroupBulkScope::Single,
                    &ws.last_title,
                );
                if self.title_edit_uses_top_bar(ws) {
                    ws.pending_resize = true;
                }
                if let Some(w) = &ws.window {
                    w.request_redraw();
                }
            }
            Action::EditPaneTitle => {
                self.close_all_modals(ws);
                ws.editing_title = begin_title_edit(
                    &ws.mux,
                    TitleEditScope::Pane,
                    GroupBulkScope::Single,
                    &ws.last_title,
                );
                if self.title_edit_uses_top_bar(ws) {
                    ws.pending_resize = true;
                }
                if let Some(w) = &ws.window {
                    w.request_redraw();
                }
            }
            Action::EditPaneGroup | Action::CreateGroup => {
                // Edit the focused pane's
                // broadcast-group name. Empty input → clear the
                // group. Same overlay mechanism as
                // EditPaneTitle. `CreateGroup` (Terminator name)
                // and `EditPaneGroup` (kettle name) share dispatch.
                self.close_all_modals(ws);
                ws.editing_title = begin_title_edit(
                    &ws.mux,
                    TitleEditScope::Group,
                    GroupBulkScope::Single,
                    &ws.last_title,
                );
                ws.pending_resize = true;
                if let Some(w) = &ws.window {
                    w.request_redraw();
                }
            }
            Action::GroupTab | Action::GroupWindow => {
                // Open the
                // title-edit overlay with `bulk` set to Tab/Window
                // so on Apply the typed name writes to every pane
                // in scope.
                self.close_all_modals(ws);
                let bulk = if matches!(action, Action::GroupTab) {
                    GroupBulkScope::Tab
                } else {
                    GroupBulkScope::Window
                };
                ws.editing_title =
                    begin_title_edit(&ws.mux, TitleEditScope::Group, bulk, &ws.last_title);
                ws.pending_resize = true;
                if let Some(w) = &ws.window {
                    w.request_redraw();
                }
            }
            Action::GroupAll | Action::UngroupAll | Action::ToggleGroupAll => {
                // Terminator parity (window.py:933 / :947). `group_all` puts
                // every terminal into a group literally named "All"; there is
                // no prompt, which is what separates it from `GroupWindow`.
                // `ungroup_all` is its partner.
                let all = kettle_ui_group_all_name();
                // `group_all_toggle` asks the INVOKING terminal, not the whole
                // set (window.py:940-945: `if widget.group == 'All'`). Testing
                // "is everything already grouped" instead inverted the answer
                // whenever one sibling had been ungrouped by hand: Terminator
                // ungroups everything, kettle grouped the straggler.
                let group = match action {
                    Action::GroupAll => true,
                    Action::UngroupAll => false,
                    _ => ws.mux.focused().and_then(|p| p.group_name.as_deref()) != Some(all),
                }
                .then(|| all.to_string());
                // Terminator's scope is its whole terminal collection, across
                // every window (`self.terminator.terminals`), so a second
                // kettle window must not be left out.
                for target in std::iter::once(&mut *ws).chain(self.windows.values_mut()) {
                    let pane_ids: Vec<u64> = target.mux.panes.keys().copied().collect();
                    for id in pane_ids {
                        if let Some(p) = target.mux.panes.get_mut(&id) {
                            p.set_group(group.clone());
                        }
                    }
                    if let Some(w) = &target.window {
                        w.request_redraw();
                    }
                }
            }
            Action::ToggleGroupTab | Action::ToggleGroupWindow => {
                toggle_group(ws, &self.windows, matches!(action, Action::ToggleGroupTab));
                if let Some(w) = &ws.window {
                    w.request_redraw();
                }
            }
            Action::UngroupTab | Action::UngroupWindow => {
                // Bulk-
                // clear the group on every pane in scope. No
                // overlay needed — empty input is the "clear"
                // signal, and the action carries the scope.
                let pane_ids: Vec<u64> = if matches!(action, Action::UngroupTab) {
                    ws.mux
                        .tabs
                        .get(ws.mux.active)
                        .map(|t| t.root.leaf_ids())
                        .unwrap_or_default()
                } else {
                    ws.mux.panes.keys().copied().collect()
                };
                for id in pane_ids {
                    if let Some(p) = ws.mux.panes.get_mut(&id) {
                        p.set_group(None);
                    }
                }
                if let Some(w) = &ws.window {
                    w.request_redraw();
                }
            }
            // Terminator parity (terminatorlib/terminal.py:
            // key_next_profile + key_previous_profile): runtime cycle
            // through profile files at <config-dir>/profiles/.
            //
            // Uses the worker's sorted profile cache, finds
            // the current entry by basename match against the loaded
            // config-path, and loads the next/prev. Falls back to
            // log::info when no profiles directory or no entries.
            Action::NextProfile | Action::PrevProfile => {
                let current = self
                    .config_path
                    .as_deref()
                    .and_then(kettle_config::Config::profile_name_from_path);
                match profiles::profile_cycle(
                    self.profile_inventory.snapshot(),
                    current.as_deref(),
                    matches!(action, Action::NextProfile),
                ) {
                    profiles::ProfileCycle::Unavailable => {
                        log::info!("{action:?}: profile discovery is not ready");
                    }
                    profiles::ProfileCycle::Empty => {
                        log::info!(
                            "{action:?}: no profiles in <config-dir>/profiles/ — \
                             create one with `kettle --print-default-config > \
                             ~/.config/kettle/profiles/dev.config`"
                        );
                    }
                    profiles::ProfileCycle::Next(next) => {
                        if let Some(p) = kettle_config::Config::path_for_profile(&next) {
                            self.switch_profile(ws, p);
                        }
                    }
                }
            }

            // Split-tree rotation (Terminator `rotate_cw` / `rotate_ccw`):
            // turn the active tab's whole layout a quarter turn. No-op on a
            // single-pane tab. Rotating changes every pane's rect, so the PTYs
            // have to be resized and the new arrangement saved — a redraw alone
            // would leave every child process believing its old geometry.
            Action::RotateCw | Action::RotateCcw => {
                if ws.mux.rotate_layout(action == Action::RotateCw) {
                    self.restore_scaled_zoom_font(ws);
                    self.resize_all(ws);
                    self.save_session(ws);
                    if let Some(w) = &ws.window {
                        w.request_redraw();
                    }
                }
            }
            // Runtime scrollbar toggle. Cycles
            // ScrollbarMode through Never → Always → Auto → Never.
            // Three-state cycle (vs binary) because Auto is the
            // useful steady state for most users; explicit toggle
            // is for power users with a specific preference. Same
            // shape as the `NextTheme` cycle.
            Action::ToggleScrollbar => {
                use kettle_config::ScrollbarMode::*;
                self.cfg.scrollbar = match self.cfg.scrollbar {
                    Never => Always,
                    Always => Auto,
                    Auto => Never,
                };
                if let Some(w) = &ws.window {
                    w.request_redraw();
                }
            }
            // Terminator parity: toggle the focused pane's read-only
            // state. While on, user input (keystrokes / paste / broadcast) is
            // dropped before it reaches the PTY; the child keeps producing
            // output. A `[RO]` titlebar badge shows the state.
            Action::TogglePaneReadOnly => {
                // A pane turned read-only gets no more input, so a held
                // button's release goes to it first.
                if let Some(pane) = ws.mux.active_focus()
                    && ws.mux.focused().is_some_and(|focused| !focused.read_only)
                {
                    self.release_held_buttons(ws, |held| held.pane == Some(pane));
                }
                let _ = ws.mux.toggle_focused_read_only();
                // The `[RO]` titlebar badge reflects the new state.
                if let Some(w) = &ws.window {
                    w.request_redraw();
                }
            }
            // Insert pane index. Pane index is 1-based
            // (matches Terminator's GotoTab + every user-facing
            // numbering). InsertPanePadded uses 2-digit zero-padded
            // form (Terminator default).
            Action::InsertPaneNumber => {
                let idx = ws
                    .mux
                    .focused_pane_index_in_tab()
                    .map(|i| i + 1)
                    .unwrap_or(1);
                self.write_focused_terminal_input(ws, idx.to_string().as_bytes());
            }
            Action::InsertPanePadded => {
                let idx = ws
                    .mux
                    .focused_pane_index_in_tab()
                    .map(|i| i + 1)
                    .unwrap_or(1);
                self.write_focused_terminal_input(ws, format!("{idx:02}").as_bytes());
            }
            // Terminator parity (`insert_term_name.py`
            // plugin → `InsertTermName` menu item + keybind). Send
            // the focused pane's title (Pane::title — same string
            // the chrome shows in the per-pane titlebar) to the
            // PTY. Useful for scripts that want to label their
            // output by source pane, or for keyboard workflows
            // that re-type the current title into the command line.
            Action::InsertPaneName => {
                if let Some(title) = ws.mux.focused().map(|pane| pane.title.clone()) {
                    self.write_focused_terminal_input(ws, title.as_bytes());
                }
            }
            // Terminator parity (`dir_open.py` plugin → `CurrDirOpen` menu
            // item). Open the focused pane's cwd in the OS file manager by
            // routing `file://<cwd>` through `open_url`, like a clicked
            // `file://` hyperlink, so the `LuaEvent::UrlClicked` dispatch, the
            // `custom_url_handler` config and the `is_safe_url` allowlist
            // (which accepts `file://` without `..`) all apply.
            Action::OpenCwdInFileManager => {
                match ws
                    .mux
                    .focused()
                    .and_then(|p| p.term.current_dir_or_native())
                {
                    // Refuse a non-local OSC 7 cwd before
                    // building/opening the URL (it's untrusted PTY input — a
                    // UNC path would trigger an SMB/NTLM leak on Windows). A
                    // remote pane's directory is on another machine.
                    // The URL is encoded from the path, so a directory with a
                    // space or `#` in its name opens rather than failing the
                    // URL check or naming another folder.
                    Some(cwd) if cwd_is_local(&cwd) => {
                        let pane = ws.mux.active_focus();
                        match kettle_core::links::file_url_for_path(std::path::Path::new(&cwd)) {
                            Some(url) => self.open_pane_link(ws, pane, &url),
                            None => log::warn!(
                                "Action::OpenCwdInFileManager: the cwd has no local file URL"
                            ),
                        }
                    }
                    Some(_) => {
                        log::warn!(
                            "Action::OpenCwdInFileManager: refusing a non-local cwd \
                             reported via OSC 7 (possible UNC/SSRF payload)"
                        );
                    }
                    None => {
                        log::info!("Action::OpenCwdInFileManager: focused pane has no known cwd");
                    }
                }
            }
            // Half-page scroll. Same shape as the
            // ScrollPageUp/Down handler but with half the row count.
            // Pull the row count from the focused pane's grid
            // dimensions (works for any pane size).
            Action::ScrollPageUpHalf | Action::ScrollPageDownHalf => {
                if let Some(p) = ws.mux.focused()
                    && let Ok(mut t) = p.term.term.lock()
                {
                    use kettle_core::Dimensions;
                    let rows = t.screen_lines() as i32;
                    let half = (rows / 2).max(1);
                    let dir = if matches!(action, Action::ScrollPageUpHalf) {
                        half
                    } else {
                        -half
                    };
                    t.scroll_display(Scroll::Delta(dir));
                }
            }
            // Paste the X11 PRIMARY selection (middle-click). On X11
            // PRIMARY is the last mouse-highlighted text, distinct from the
            // CLIPBOARD; `paste_primary` reads PRIMARY on Linux and falls back
            // to the clipboard on Wayland/macOS/Windows. It shares `paste_text`
            // so the `paste-max-bytes` limit, bracketed-paste wrap, and broadcast
            // scoping all match Action::Paste.
            Action::PastePrimary => self.paste_primary(ws),
            // In-process Quake toggle. Same tri-state
            // logic as the `--toggle` remote command:
            //   hidden → show + focus
            //   visible + focused → hide
            //   visible + !focused → focus (don't hide)
            Action::ToggleWindowVisibility => {
                self.toggle_window_visibility(ws);
            }
            // Terminator parity (`detachable_tabs`): move the active tab into a
            // new window.
            Action::MoveTabToWindow => self.open_tab_window_chooser(ws),
            Action::MoveTabToNewWindow => {
                // Move the tab LIVE, in process. Its panes (PTYs, scrollback,
                // running programs) transfer untouched to a brand-new window
                // via detach_tab → open_window(AdoptTab). The deprecated
                // receive-side `--tab-handoff` parsing remains for an old sender
                // caught mid-upgrade.
                if !self.cfg.detachable_tabs {
                    log::info!("move_tab_to_new_window ignored because detachable-tabs = false");
                    return;
                }
                if ws.mux.tabs.len() <= 1 {
                    // Moving a lone tab out of its window is a no-op: you'd
                    // get the same window back.
                    return;
                }
                let closing_idx = ws.mux.active;
                self.release_held_buttons_in_tab(ws, closing_idx);
                let Some(dt) = ws.mux.detach_tab(closing_idx) else {
                    return;
                };
                self.release_focus_report_to(ws, &dt);
                let paste = ws.take_moved_paste_state(&dt.tab, std::time::Instant::now());
                match self
                    .open_window(
                        event_loop,
                        WindowOpen::AdoptTab {
                            tab: dt,
                            source_color: self.tear_off_source_color(ws),
                            font_size: ws.renderer.as_ref().map(|r| r.font_size()),
                            scaled_zoom_prev_font_size: ws.scaled_zoom_prev_font_size,
                            paste: Box::new(paste),
                        },
                        None,
                        None,
                    )
                    .map_err(|open| *open)
                {
                    Ok(_) => {
                        // The tab LEFT this window, so plugins see a tab-close
                        // event.
                        self.fire_tab_close_event(ws, closing_idx);
                        // Agents subscribed to the event feed see moves.
                        self.ctl_broadcast(
                            "tab_moved",
                            None,
                            serde_json::json!({
                                "from_window": ws.seq,
                                "to_window": self.focused_seq,
                                "tab": closing_idx,
                            }),
                        );
                        self.resize_all(ws);
                        if let Some(w) = &ws.window {
                            w.request_redraw();
                        }
                    }
                    Err(WindowOpen::AdoptTab { tab: dt, paste, .. }) => {
                        // Window creation failed — put the live tab back
                        // exactly where it was; nothing is lost.
                        log::warn!(
                            "MoveTabToNewWindow: open_window failed; tab kept in source window"
                        );
                        ws.mux.attach_tab(dt, Some(closing_idx));
                        ws.restore_moved_paste_state(*paste);
                    }
                    Err(_) => unreachable!("open_window returns the WindowOpen it was given"),
                }
            }
            Action::ResetAndClear => {
                // Terminator parity (key_reset_clear): Reset (RIS, \ec) and
                // ClearHistory (CSI 3 J) in one keybind, with Reset's sweep of
                // Kettle's own UI state.
                if let Some(pane_id) = ws.mux.active_focus() {
                    // As for Reset, a held button's release goes first.
                    self.release_held_buttons(ws, |held| held.pane == Some(pane_id));
                    // One request, so a full queue cannot accept RIS but reject
                    // the paired history clear.
                    apply_terminal_control(&ws.mux, &[pane_id], b"\x1bc\x1b[3J");
                }
                self.clear_selection_on_input(ws);
                self.close_all_modals(ws);
                self.reset_blink_phase(ws);
            }
        }
        // If focus moved as a result of the action,
        // land the cursor visible on the new pane right away.
        self.hoover_groups(ws);
        self.note_focus_change(ws, pre_focus);
        // Coalesce into the per-frame flush when a frame is actually coming.
        //
        // This tail runs after EVERY action. Resizing here eagerly meant a
        // queued pair of geometry-affecting actions -- a Lua hook dispatching
        // `EditWindowTitle` then `CommandPalette`, processed before any redraw
        // -- resized twice: shrink, then grow, for a net-zero frame. The user
        // sees nothing, but the PTY child gets two `SIGWINCH`s and vim, tmux or
        // htop redraw for no reason.
        //
        // `save_session` runs immediately below and does NOT depend on this:
        // it records the OS window rect and the split tree, never the PTY grid.
        //
        // With no window there is no frame to flush on, so resize now — a
        // deferred resize that never runs is worse than an eager one that runs
        // twice.
        if ws.window.is_some() {
            ws.pending_resize = true;
        } else {
            self.resize_all(ws);
        }
        if save_session {
            self.save_session(ws);
        }
        if let Some(w) = &ws.window {
            w.request_redraw();
        }
    }
}

/// Select one completed command's output as whole lines, the command whose
/// output holds stable row `at` or with `None` the newest, and scroll its
/// first row into view when it is off screen. `false`, changing nothing, when
/// there is no such output (see
/// [`kettle_core::Terminal::command_output_rows`]).
pub(super) fn select_command_output(term: &kettle_core::Terminal, at: Option<u64>) -> bool {
    term.command_output_rows(at)
        .is_some_and(|rows| select_output_rows(&term.term, rows))
}

/// Select stable row ids `start..end` of `term` as whole rows, except that a
/// last row whose output stops at `end_column` is selected only up to it,
/// and scroll the first into view when it is off screen. `false`, changing
/// nothing, when none of the rows is retained.
pub(super) fn select_output_rows(
    term: &kettle_core::term::SharedTerm,
    kettle_core::term::CommandOutput {
        start,
        end,
        end_column,
    }: kettle_core::term::CommandOutput,
) -> bool {
    use kettle_core::Dimensions as _;
    let Ok(mut t) = term.lock() else {
        return false;
    };
    // The reader may have scrolled since the rows were looked up. Row ids hold
    // still while text moves, so convert under this lock and keep what is
    // retained.
    let grid = t.grid();
    let history = grid.history_size();
    let screen_lines = grid.screen_lines();
    let columns = grid.columns();
    let screen_top = grid.history_origin().saturating_add(history as u64);
    let line = |id: u64| i32::try_from(i128::from(id) - i128::from(screen_top)).ok();
    let (Some(first), Some(last)) = (line(start), line(end.saturating_sub(1))) else {
        return false;
    };
    let first = first.max(-(history as i32));
    let cut = last >= screen_lines as i32;
    let last = last.min(screen_lines as i32 - 1);
    if first > last || columns == 0 {
        return false;
    }
    // The next prompt can follow output with no final newline on its last
    // row; that row's output ends before the column D found the cursor at.
    let last_column = match end_column {
        Some(column) if !cut && column > 0 => column.min(columns) - 1,
        _ => columns - 1,
    };
    // Whole rows, from the first cell of the first to the last of the last.
    // Not `SelectionType::Lines`: the engine ends a copied line selection
    // with a newline, and widens it over a row the next prompt wrapped onto.
    let mut selection = kettle_core::Selection::new(
        kettle_core::SelectionType::Simple,
        kettle_core::Point::new(kettle_core::Line(first), kettle_core::Column(0)),
        kettle_core::Side::Left,
    );
    selection.update(
        kettle_core::Point::new(kettle_core::Line(last), kettle_core::Column(last_column)),
        kettle_core::Side::Right,
    );
    t.selection = Some(selection);
    // Visible lines run from `-offset` down `screen_lines` rows. Off screen,
    // put the first output row at the top of the view.
    let offset = t.grid().display_offset() as i32;
    if first < -offset || first >= screen_lines as i32 - offset {
        let target = (-first).clamp(0, history as i32);
        t.scroll_display(kettle_core::Scroll::Delta(target - offset));
    }
    true
}
