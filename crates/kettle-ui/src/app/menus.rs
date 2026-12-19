//! Context menus, the new-tab menu and the About panel.

use super::*;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum MenuOrigin {
    #[default]
    Other,
    MainMenu,
    NewTab {
        compact: bool,
    },
}

impl MenuOrigin {
    pub(crate) fn is_new_tab(self) -> bool {
        matches!(self, Self::NewTab { .. } | Self::MainMenu)
    }

    pub(super) fn shell_items(
        self,
        shells: Option<&[kettle_core::term::ShellChoice]>,
        profiles: Option<&[String]>,
        tr: &kettle_i18n::Translator,
    ) -> Vec<ContextMenuItem> {
        let mut items = App::shell_menu_items(shells, profiles, tr);
        if matches!(self, Self::NewTab { compact: true })
            && let Some(end) = items.iter().position(|item| {
                matches!(
                    item,
                    ContextMenuItem::Item {
                        action: Action::OpenSettings,
                        ..
                    }
                )
            })
        {
            items.truncate(end);
            if matches!(items.last(), Some(ContextMenuItem::Separator)) {
                items.pop();
            }
        }
        items
    }

    pub(super) fn label(self, tr: &kettle_i18n::Translator) -> Option<String> {
        self.is_new_tab().then(|| {
            tr.text(if self == Self::MainMenu {
                kettle_i18n::Text::A11yMainMenu
            } else {
                kettle_i18n::Text::TabNewOptions
            })
            .to_string()
        })
    }
}

impl ContextMenuState {
    pub(super) fn preview_target(&self) -> Option<PreviewMenuTarget> {
        self.items.iter().find_map(|item| match item {
            ContextMenuItem::Preview { target, .. } => Some(*target),
            _ => None,
        })
    }

    pub(super) fn enter_submenu(&mut self, index: usize) -> bool {
        let nested = match self.items.get(index) {
            Some(ContextMenuItem::Submenu { items, .. }) if !items.is_empty() => items.clone(),
            _ => return false,
        };
        self.drill_stack.push(ContextMenuLevel {
            anchor: self.anchor,
            anchor_scale: self.anchor_scale,
            items: std::mem::replace(&mut self.items, nested),
            highlight: index,
            scroll_offset: self.scroll_offset,
        });
        self.highlight = self
            .items
            .iter()
            .position(item_is_dispatchable)
            .unwrap_or(0);
        self.scroll_offset = 0;
        self.typeahead_buf.clear();
        self.typeahead_until = None;
        true
    }

    pub(super) fn select_parent_row(
        &mut self,
        depth: usize,
        index: usize,
    ) -> Option<ContextMenuClick> {
        if depth >= self.drill_stack.len() {
            return None;
        }
        while self.drill_stack.len() > depth {
            self.leave_submenu();
        }
        self.items
            .get(index)
            .and_then(|item| item_to_click(item, index))
    }

    pub(super) fn leave_submenu(&mut self) -> bool {
        let Some(parent) = self.drill_stack.pop() else {
            return false;
        };
        self.anchor = parent.anchor;
        self.anchor_scale = parent.anchor_scale;
        self.items = parent.items;
        self.highlight = parent.highlight;
        self.scroll_offset = parent.scroll_offset;
        self.typeahead_buf.clear();
        self.typeahead_until = None;
        true
    }
}

pub(super) fn preview_menu_items(
    target: PreviewMenuTarget,
    lane: &kettle_render::MediaLanePanel,
    content_visible: bool,
    outside: Option<crate::media::Outside>,
    tr: kettle_i18n::Translator,
) -> Vec<ContextMenuItem> {
    use kettle_i18n::Text as T;
    use kettle_render::{MediaLaneHit as H, MediaLaneMode as M, MediaLaneSound as S};

    let row = |label, action| ContextMenuItem::Preview {
        label,
        target,
        action,
    };
    // Keep supported actions available when toolbar buttons overflow.
    let video = lane.play.is_some_and(|action| !action.is_animation()) && lane.mode == M::Rendered;
    let pinning = lane.pin_label.is_some();
    let zooms = content_visible && lane.mode == M::Rendered && lane.image.is_some() && !video;
    let mut items = Vec::with_capacity(16);
    if lane.copy {
        let label = if lane.mode == M::Source {
            T::MediaPreviewMenuCopySource
        } else if video {
            T::MediaPreviewMenuCopyFrame
        } else if lane.document {
            T::MediaPreviewMenuCopyPage
        } else {
            T::MediaPreviewMenuCopyImage
        };
        items.push(row(tr.text(label), PreviewMenuAction::Copy(lane.mode)));
    }
    if lane.mode == M::Rendered && lane.source.is_some() {
        items.push(row(
            tr.text(T::MediaPreviewMenuCopySource),
            PreviewMenuAction::Copy(M::Source),
        ));
    }
    if lane.open_outside
        && let Some(outside) = outside
    {
        items.push(row(
            outside.label(&tr),
            PreviewMenuAction::OpenOutside(outside),
        ));
    }
    items.push(ContextMenuItem::Separator);
    let controls = [
        (
            lane.source.is_some(),
            if lane.mode == M::Source {
                T::MediaLaneA11yRendered
            } else {
                T::MediaLaneA11ySource
            },
            H::Mode,
        ),
        (
            content_visible && lane.page.is_some_and(|(index, _)| index > 1),
            if lane.document {
                T::MediaLaneA11yPreviousPage
            } else {
                T::MediaLaneA11yPreviousDiagram
            },
            H::PreviousPage,
        ),
        (
            content_visible && lane.page.is_some_and(|(index, count)| index < count),
            if lane.document {
                T::MediaLaneA11yNextPage
            } else {
                T::MediaLaneA11yNextDiagram
            },
            H::NextPage,
        ),
        (lane.play.is_some(), preview_play_label(lane.play), H::Play),
        (
            lane.sound.is_some(),
            if lane.sound == Some(S::Heard) {
                T::MediaLaneA11yMuteVideo
            } else {
                T::MediaLaneA11yUnmuteVideo
            },
            H::Sound,
        ),
        (video && pinning, T::MediaPreviewMenuTheater, H::Theater),
        (video && pinning, T::PaletteToggleFullscreen, H::Fullscreen),
        (zooms, T::MediaLaneA11yZoomIn, H::ZoomIn),
        (zooms, T::MediaLaneA11yZoomOut, H::ZoomOut),
        (zooms, T::MediaPreviewMenuFit, H::Fit),
    ];
    for (shown, label, hit) in controls {
        if shown {
            let action = match hit {
                H::Play => {
                    let Some(play) = lane.play else { continue };
                    PreviewMenuAction::Play(play)
                }
                H::Sound => {
                    let Some(sound) = lane.sound else { continue };
                    PreviewMenuAction::Sound(sound)
                }
                _ => PreviewMenuAction::Control(hit),
            };
            items.push(row(tr.text(label), action));
        }
    }
    items.push(ContextMenuItem::Separator);
    let (label, action) = if pinning {
        (T::MediaViewerA11yPin, PreviewMenuAction::Control(H::Pin))
    } else if lane.collapsed {
        (T::MediaLaneA11yExpand, PreviewMenuAction::Expanded(true))
    } else {
        (T::MediaLaneA11yCollapse, PreviewMenuAction::Expanded(false))
    };
    items.push(row(tr.text(label), action));
    items.push(row(
        tr.text(T::MediaLaneA11yClose),
        PreviewMenuAction::Control(H::Close),
    ));
    items
}

impl App {
    pub(super) fn preview_menu_target_is_current(
        &self,
        ws: &WindowState,
        target: PreviewMenuTarget,
    ) -> bool {
        preview_item(ws, target.pane)
            .zip(ws.preview_panels.get(&target.pane))
            .is_some_and(|(item, panel)| target.matches(item, panel))
            && self.preview_panel_of(ws, target.pane).is_some()
    }

    pub(super) fn open_preview_menu(
        &mut self,
        ws: &mut WindowState,
        pane: u64,
        at: Option<(f32, f32)>,
    ) -> bool {
        let Some((item, panel)) = preview_item(ws, pane).zip(ws.preview_panels.get(&pane)) else {
            return false;
        };
        let target = PreviewMenuTarget {
            pane,
            item: item.id,
            generation: item.generation,
            mode: lane_mode(item, panel),
        };
        let outside = self.preview_opens_outside(ws, pane);
        let Some(lane) = self.preview_panel_of(ws, pane) else {
            return false;
        };
        let Some(geometry) = self.preview_lane_geometry(ws, &lane) else {
            return false;
        };
        let (x, y) = at.unwrap_or_else(|| {
            let (x, y, w, h) = geometry.content;
            (x + w / 2.0, y + h / 2.0)
        });
        let items = preview_menu_items(target, &lane, geometry.full, outside, self.ui_text);
        self.show_context_menu(ws, items, x, y);
        ws.context_menu.is_some()
    }

    pub(super) fn act_on_preview_menu(
        &mut self,
        ws: &mut WindowState,
        target: PreviewMenuTarget,
        action: PreviewMenuAction,
    ) {
        if !self.preview_menu_target_is_current(ws, target) {
            return;
        }
        match action {
            PreviewMenuAction::Copy(mode) => self.copy_preview_in_mode(ws, target.pane, mode),
            PreviewMenuAction::Control(hit) => self.act_on_preview(ws, target.pane, hit),
            PreviewMenuAction::Expanded(expanded) => {
                self.set_preview_expanded(ws, target.pane, expanded);
            }
            PreviewMenuAction::Play(expected) => {
                if self
                    .preview_panel_of(ws, target.pane)
                    .and_then(|lane| lane.play)
                    == Some(expected)
                {
                    self.act_on_preview(ws, target.pane, kettle_render::MediaLaneHit::Play);
                }
            }
            PreviewMenuAction::Sound(expected) => {
                if self
                    .preview_panel_of(ws, target.pane)
                    .and_then(|lane| lane.sound)
                    == Some(expected)
                {
                    self.act_on_preview(ws, target.pane, kettle_render::MediaLaneHit::Sound);
                }
            }
            PreviewMenuAction::OpenOutside(outside) => {
                if let Some(item) = preview_item(ws, target.pane) {
                    self.open_item_outside(item, outside);
                }
            }
        }
    }

    /// Build the right-click context-menu item list. Each `Item`'s
    /// `enabled` flag is computed from current state: Copy needs a
    /// selection, Select Command Output a right-click on a command's output
    /// (`clicked_row`), the split rows need an unzoomed tab, and Ungroup needs
    /// any pane in the active tab to be in a group. `show_context_menu`
    /// hides most disabled rows. Copy remains visible and dimmed.
    pub(super) fn context_menu_items(
        &mut self,
        ws: &mut WindowState,
        clicked_row: Option<u64>,
    ) -> Vec<ContextMenuItem> {
        let has_group = ws
            .mux
            .tab_pane_ids(ws.mux.active)
            .iter()
            .filter_map(|id| ws.mux.panes.get(id))
            .any(|pane| {
                pane.group_name
                    .as_ref()
                    .is_some_and(|group| !group.is_empty())
            });
        // Terminator parity, terminal_popup_menu.py "Read only":
        // checked while the focused pane drops user input.
        let read_only = ws.mux.focused().map(|p| p.read_only).unwrap_or(false);
        // Terminator parity, terminal_popup_menu.py: the split rows are offered
        // only when NOT zoomed — a zoomed pane is showing alone, so splitting it
        // has nothing to put the new pane beside. The zoom row itself swaps
        // label with the state, the way Terminator's Zoom/Restore pair does.
        let zoomed = ws
            .mux
            .tabs
            .get(ws.mux.active)
            .map(|t| t.zoomed)
            .unwrap_or(false);
        use kettle_i18n::Text as T;
        let tr = self.ui_text;
        let [copy, paste, select_all] = terminal_edit_menu_rows(ws, tr);
        let mut items = vec![
            copy,
            paste,
            select_all,
            // iTerm2, Terminal.app and Konsole keep find and clear one
            // right-click away, not behind a submenu.
            ContextMenuItem::Item {
                label: tr.text(T::MenuFind),
                action: Action::StartSearch,
                enabled: true,
            },
            ContextMenuItem::Item {
                label: tr.text(T::MenuClearScrollback),
                action: Action::ClearHistory,
                enabled: true,
            },
            ContextMenuItem::Separator,
            // `Split Auto` splits along the pane's longer axis — Terminator
            // offers it first because it is the one that needs no decision.
            ContextMenuItem::Item {
                label: tr.text(T::MenuSplitAuto),
                action: Action::SplitAuto,
                enabled: !zoomed,
            },
            // Ghostty's four sides, in its order: Right, Left, Down, Up.
            ContextMenuItem::Item {
                label: tr.text(T::MenuSplitRight),
                action: Action::SplitRight,
                enabled: !zoomed,
            },
            ContextMenuItem::Item {
                label: tr.text(T::MenuSplitLeft),
                action: Action::SplitLeft,
                enabled: !zoomed,
            },
            ContextMenuItem::Item {
                label: tr.text(T::MenuSplitDown),
                action: Action::SplitDown,
                enabled: !zoomed,
            },
            ContextMenuItem::Item {
                label: tr.text(T::MenuSplitUp),
                action: Action::SplitUp,
                enabled: !zoomed,
            },
            ContextMenuItem::DynamicItem {
                label: tr
                    .text(if zoomed { T::MenuRestore } else { T::MenuZoom })
                    .to_string(),
                action: Action::ToggleZoom,
                enabled: true,
                toggle: None,
            },
            ContextMenuItem::Item {
                label: tr.text(T::MenuClosePane),
                action: Action::ClosePane,
                enabled: true,
            },
            ContextMenuItem::Separator,
            ContextMenuItem::Item {
                label: tr.text(T::MenuNewTab),
                action: Action::NewTab,
                enabled: true,
            },
            // Ghostty's Tab and Window submenu rows, flattened.
            ContextMenuItem::Item {
                label: tr.text(T::MenuCloseTab),
                action: Action::CloseTab,
                enabled: true,
            },
            ContextMenuItem::Item {
                label: tr.text(T::MenuNewWindow),
                action: Action::NewWindow,
                enabled: true,
            },
            ContextMenuItem::Item {
                label: tr.text(T::MenuCloseWindow),
                action: Action::CloseWindow,
                enabled: true,
            },
            // Terminator parity, terminal_popup_menu.py "Set Window Title".
            ContextMenuItem::Item {
                label: tr.text(T::MenuSetWindowTitle),
                action: Action::EditWindowTitle,
                enabled: true,
            },
            // The same inline editors the edit_*_title actions open; no
            // double-click opens them.
            ContextMenuItem::Item {
                label: tr.text(T::MenuSetTabTitle),
                action: Action::EditTabTitle,
                enabled: true,
            },
            ContextMenuItem::Item {
                label: tr.text(T::MenuSetPaneTitle),
                action: Action::EditPaneTitle,
                enabled: true,
            },
            ContextMenuItem::Separator,
            // Ghostty's "Reset Terminal": RIS on this pane's terminal.
            ContextMenuItem::Item {
                label: tr.text(T::MenuResetTerminal),
                action: Action::Reset,
                enabled: true,
            },
            read_only_menu_item(read_only, &tr),
            // Right-click entries for the broadcast-group surface. Layered
            // below the close-family + new-tab so they don't
            // hijack muscle memory; users who never use groups
            // see them at the bottom and can ignore.
            ContextMenuItem::Separator,
            ContextMenuItem::Item {
                label: tr.text(T::MenuSetGroup),
                action: Action::CreateGroup,
                enabled: true,
            },
            ContextMenuItem::Item {
                label: tr.text(T::MenuGroupTab),
                action: Action::GroupTab,
                enabled: true,
            },
            ContextMenuItem::Item {
                label: tr.text(T::MenuUngroupTab),
                action: Action::UngroupTab,
                enabled: has_group,
            },
        ];
        // Select Command Output, and Previous and Next Prompt;
        // `grouped_terminal_menu` puts the first after Select All and the
        // jumps after Find.
        if let Some(pane) = ws.mux.focused() {
            items.push(command_output_menu_row(
                clicked_in_output(&pane.term, clicked_row),
                &tr,
            ));
            items.extend(pane_prompt_menu_rows(&pane.term, &tr));
        }
        // The Broadcast Input rows, as radio rows; `grouped_terminal_menu`
        // gathers them into their own submenu.
        let (broadcast, pane_group) = BroadcastKind::of_window(ws);
        items.extend(
            broadcast_rows(self.cfg.broadcast_default, broadcast, pane_group)
                .map(|row| broadcast_menu_item(&row, &tr)),
        );
        items
    }

    /// Terminator parity, `custom_commands.py`: append every
    /// `menu-item = LABEL = CMD` config entry to the context-menu item list,
    /// preceded by a separator. `open_context_menu` calls it after the
    /// built-in items and before the Lua-registered items, matching the
    /// layered priority: kettle's own, then the user's config file, then
    /// their Lua plugins.
    pub(super) fn append_config_menu_items(&self, items: &mut Vec<ContextMenuItem>) {
        if self.cfg.menu_items.is_empty() {
            return;
        }
        items.push(ContextMenuItem::Separator);
        for mi in &self.cfg.menu_items {
            items.push(ContextMenuItem::ConfigItem {
                label: mi.label.clone(),
                command: mi.command.clone(),
            });
        }
    }

    /// Append runtime settings to the Preferences submenu. Each action updates
    /// the live config and persists through `persist_config_toggle`.
    pub(super) fn append_preferences_submenu_items(&self, items: &mut Vec<ContextMenuItem>) {
        items.push(ContextMenuItem::Separator);
        items.push(preferences_submenu(&self.cfg, self.ui_text));
    }

    pub(super) fn append_profile_submenu_items(&self, items: &mut Vec<ContextMenuItem>) {
        append_profile_choices(items, self.profile_inventory.snapshot(), &self.ui_text);
    }

    /// Append a "Theme…" entry that opens the searchable theme picker, which
    /// replaced a submenu of every bundled theme.
    pub(super) fn append_theme_menu_item(&self, items: &mut Vec<ContextMenuItem>) {
        items.push(ContextMenuItem::Separator);
        items.push(ContextMenuItem::Item {
            label: self.ui_text.text(kettle_i18n::Text::MenuThemePicker),
            action: kettle_config::Action::OpenThemePicker,
            enabled: true,
        });
    }

    pub(super) fn append_remote_menu_items(
        &mut self,
        ws: &mut WindowState,
        items: &mut Vec<ContextMenuItem>,
    ) {
        let Some(pane) = ws.mux.focused() else {
            return;
        };
        let Some(ctx) = &pane.remote_context else {
            return;
        };
        // Unreproducible argv suppresses the action. A failed environment
        // capture keeps a refusal action that uses the existing failure notice.
        if let Some(item) = remote_reconnect_item(ctx, &self.ui_text) {
            items.push(ContextMenuItem::Separator);
            items.push(item);
        }
    }

    /// Terminator plugin parity: append every Lua-registered menu item to
    /// the context-menu item list. `open_context_menu` calls it after the
    /// built-in and config-file rows. Each entry's label is shown; clicking
    /// dispatches the registered Lua callback (via
    /// `LuaEngine::invoke_menu_item`).
    pub(super) fn append_lua_menu_items(&self, items: &mut Vec<ContextMenuItem>) {
        if let Some(eng) = &self.lua_engine
            && let Ok(labels) = eng.list_menu_item_labels()
            && !labels.is_empty()
        {
            items.push(ContextMenuItem::Separator);
            for (idx, label) in labels.into_iter().enumerate() {
                items.push(ContextMenuItem::LuaItem {
                    label,
                    lua_idx: idx,
                });
            }
        }
    }

    /// Open the terminal menu, preserving search. Shift+right-click also
    /// offers the file or diagram named by the clipboard (`offer_copied`).
    pub(super) fn open_context_menu(
        &mut self,
        ws: &mut WindowState,
        px: f32,
        py: f32,
        offer_copied: bool,
    ) {
        self.close_modals_for_context_menu(ws);
        // Terminator parity, terminal_popup_menu.py "Open link" /
        // "Copy address": when the right-click landed on a detected
        // hyperlink, lead with the URL rows. The URL is captured NOW — fresh
        // output scrolling the grid between open and click must not retarget
        // the action. `update_links` is keyed so this is a no-op
        // when the viewport hasn't changed since the last scan.
        self.update_links(ws);
        use kettle_i18n::Text as T;
        let tr = self.ui_text;
        // Only offer the rows when the click is INSIDE the
        // focused pane's rect. `cursor_cell` clamps out-of-rect coordinates to
        // the nearest cell (xterm parity — right for mouse reports), which
        // here could surface "Open Link" for a link the user never pointed at
        // (right-click on chrome / another pane mapping into the focused grid).
        let in_focused_pane = self
            .focused_terminal(ws, self.area(ws))
            .is_some_and(|(rx, ry, rw, rh)| px >= rx && px < rx + rw && py >= ry && py < ry + rh);
        let mut items = Vec::new();
        let has_hintable_link = !ws.links.is_empty()
            || self.collect_hints(ws, false).iter().any(|target| {
                matches!(
                    target.what,
                    HintWhat::Text {
                        kind: kettle_core::hints::Kind::Url | kettle_core::hints::Kind::Path,
                        ..
                    }
                )
            });
        append_link_hints_menu_item(&mut items, in_focused_pane && has_hintable_link, tr);
        if in_focused_pane
            && let Some(url) = self.link_at_point(ws, (px, py)).map(|l| l.uri.clone())
        {
            items.extend(link_menu_rows(&url, links_pane(ws), tr));
        }
        // A selection holding a diagram an agent printed offers it, even
        // one whose wraps will turn out not to join: picking it says why.
        let offers_diagram = |result: &Result<Vec<String>, kettle_core::DiagramCopyError>| {
            !matches!(
                result,
                Err(kettle_core::DiagramCopyError::Empty | kettle_core::DiagramCopyError::NoDiagram)
            )
        };
        // Only the user's own click reads a selection or the clipboard: a
        // control client driving the menu gets neither probed.
        let reads = !self.ctl_driving;
        let selection_pane = ws.selecting_pane.or_else(|| ws.mux.active_focus());
        if reads
            && in_focused_pane
            && let Some(pane) = selection_pane
            && offers_diagram(&self.selected_diagram(ws, pane))
        {
            items.push(ContextMenuItem::Item {
                label: tr.text(T::MenuPreviewSelectedDiagram),
                action: kettle_config::Action::RenderSelectionAsDiagram,
                enabled: true,
            });
            items.push(ContextMenuItem::Separator);
        }
        // Shift+right-click also offers the file the clipboard names, and
        // the diagram it holds. Only then is the clipboard read, so a slow
        // clipboard owner never holds up a plain right-click or a menu
        // opened from the keyboard. It is read once, under one paste's
        // deadline, for both rows.
        if reads
            && in_focused_pane
            && offer_copied
            && let Some(pane) = ws.mux.active_focus()
        {
            let peek = self.clipboard_peek(true);
            let file = self.copied_preview_from(&peek, ws, pane).is_some();
            let diagram = offers_diagram(&kettle_core::diagram_sources(
                peek.text.as_deref().unwrap_or_default(),
                None,
            ));
            if file {
                items.push(ContextMenuItem::Item {
                    label: tr.text(T::MenuPreviewCopiedFile),
                    action: kettle_config::Action::PreviewClipboardPath,
                    enabled: true,
                });
            }
            if diagram {
                items.push(ContextMenuItem::Item {
                    label: tr.text(T::MenuPreviewCopiedDiagram),
                    action: kettle_config::Action::RenderClipboardAsDiagram,
                    enabled: true,
                });
            }
            if file || diagram {
                items.push(ContextMenuItem::Separator);
            }
        }
        // The row under the pointer, as a stable id, so output that scrolls
        // the grid before the click cannot retarget Select Command Output.
        let clicked_row = if in_focused_pane {
            // The cell and padding `px_to_point` measures the grid with.
            let cell = ws
                .renderer
                .as_ref()
                .map_or((8.0, 16.0), |r| (r.cell_w, r.cell_h));
            let pad = (self.cfg.padding_x, self.cfg.padding_y);
            self.focused_terminal(ws, self.area(ws)).and_then(|rect| {
                let pane = ws.mux.panes.get(&ws.mux.active_focus()?)?;
                pointer_row_id(&pane.term.term, rect, (px, py), cell, pad)
            })
        } else {
            None
        };
        ws.context_menu_output_row = ws.mux.active_focus().zip(clicked_row);
        items.extend(self.context_menu_items(ws, clicked_row));
        self.append_config_menu_items(&mut items);
        self.append_lua_menu_items(&mut items);
        // Append the remote-session reconnect entry when the focused pane
        // has a detected SSH/Docker/Podman/kubectl context.
        self.append_remote_menu_items(ws, &mut items);
        self.append_theme_menu_item(&mut items);
        // Same machinery for Profile, appended only when
        // ~/.config/kettle/profiles/ has any *.config files.
        self.append_profile_submenu_items(&mut items);
        // Top-level "Settings…" entry opens the full in-app
        // settings overlay (the richer, keyboard-navigable panel). The
        // Preferences ▸ submenu below stays as the quick-toggle surface.
        items.push(ContextMenuItem::Separator);
        items.push(ContextMenuItem::Item {
            label: tr.text(T::MenuSettings),
            action: kettle_config::Action::OpenSettings,
            enabled: true,
        });
        // Preferences submenu: runtime-mutable settings + the Advanced…
        // escape hatch.
        self.append_preferences_submenu_items(&mut items);
        let mut items = grouped_terminal_menu(items, tr);
        let shift_over_tracking = shift_menu_hint_due(ws, offer_copied, in_focused_pane, &self.cfg);
        let (sw, _) = self.context_menu_surface(ws);
        let cw = self.overlay_text_cell_width(ws);
        let info_columns = context_menu_info_columns(sw, cw);
        prepend_mouse_override_row(&mut items, shift_over_tracking, info_columns, tr);
        self.show_context_menu(ws, items, px, py);
    }

    /// The point a terminal menu opened from the keyboard opens over: the
    /// focused pane's text cursor (`text_cursor_menu_point`). Typing hides the
    /// pointer, which may rest over another pane or outside the window, so it
    /// is no guide. `None` without a focused terminal.
    pub(super) fn keyboard_menu_point(&self, ws: &WindowState) -> Option<(f32, f32)> {
        use kettle_core::Dimensions as _;
        let rect = self.focused_terminal(ws, self.area(ws))?;
        let pane = ws.mux.active_focus().and_then(|id| ws.mux.panes.get(&id))?;
        let (cursor, display_offset, grid) = {
            let term = pane.term.term.lock().ok()?;
            // The vi-mode cursor while vi mode is on, which can be in history.
            let point = term.renderable_content().cursor.point;
            let grid = term.grid();
            (
                (point.line.0, point.column.0),
                grid.display_offset(),
                (grid.screen_lines(), grid.columns()),
            )
        };
        let cell = ws
            .renderer
            .as_ref()
            .map_or((8.0, 16.0), |r| (r.cell_w, r.cell_h));
        let pad = (self.cfg.padding_x, self.cfg.padding_y);
        Some(text_cursor_menu_point(
            rect,
            cell,
            pad,
            cursor,
            display_offset,
            grid,
            |row, column| {
                super::links::painted_row_bidi(ws, rect, row)
                    .map_or(column, |map| map.visual(column))
            },
        ))
    }

    /// Preserve search under a terminal menu; close other modals.
    pub(super) fn close_modals_for_context_menu(&mut self, ws: &mut WindowState) {
        if ws.search.open {
            ws.context_menu = None;
        } else {
            self.close_all_modals(ws);
        }
    }

    /// Filter rows, clamp the shared popup and end active pointer gestures.
    pub(super) fn show_context_menu(
        &mut self,
        ws: &mut WindowState,
        items: Vec<ContextMenuItem>,
        px: f32,
        py: f32,
    ) {
        // A menu takes exclusive ownership of pointer motion. Preserve the
        // completed selection itself, but end any gesture that could otherwise
        // keep mutating selection, scrollback, split geometry, or tab layout
        // behind the menu. CursorMoved deliberately preserves the hover-reuse
        // hint, so leaving one of these armed would make the cached snapshot
        // stale without changing output_generation.
        self.finish_selection_gesture(ws);
        ws.context_menu_a11y_label = None;
        ws.scrollbar_drag_offset = None;
        ws.dragging_split = None;
        self.release_held_buttons(ws, |_| true);
        ws.card_press = None;
        ws.scrollback_pill_press = None;
        ws.cancel_button_presses();
        ws.tab_hint_peek.suppress();
        ws.last_mouse_cell = None;
        ws.tab_drag_active = false;
        ws.tab_drag_press = None;
        ws.tab_pressed_idx = None;
        ws.detach_drag = crate::detach::DragState::default();
        ws.drag_press = None;
        ws.pane_drag = None;
        ws.lane_drag = None;
        self.end_lane_resize(ws);
        ws.reuse_pane_snapshots_once = false;
        if self.torn_drag.as_ref().is_some_and(|drag| {
            drag.seq == ws.seq
                || drag.carrier == ws.seq
                || drag.dock.is_some_and(|(seq, _)| seq == ws.seq)
        }) {
            self.abandon_torn_drag(Some(ws));
        }
        super::modals::cancel_active_ime_composition(ws);

        let items = filter_disabled(items);
        let highlight = items.iter().position(item_is_dispatchable).unwrap_or(0);
        let (cw, ch) = self.menu_layout_cell(ws);
        let row_h = kettle_render::menu::row_height(ch);
        let sep_h = kettle_render::menu::SEP_H;
        let natural_h: f32 = items
            .iter()
            .map(|it| match it {
                ContextMenuItem::Separator => sep_h,
                ContextMenuItem::Item { .. }
                | ContextMenuItem::DynamicItem { .. }
                | ContextMenuItem::LuaItem { .. }
                | ContextMenuItem::ConfigItem { .. }
                | ContextMenuItem::ReconnectItem { .. }
                | ContextMenuItem::Submenu { .. }
                | ContextMenuItem::WindowChoice { .. }
                | ContextMenuItem::ProfileChoice { .. }
                | ContextMenuItem::NewTabShell { .. }
                | ContextMenuItem::UrlItem { .. }
                | ContextMenuItem::Media { .. }
                | ContextMenuItem::Preview { .. }
                | ContextMenuItem::CloseOtherTabs { .. }
                | ContextMenuItem::Info { .. } => row_h,
            })
            .sum();
        // As tall as it will be drawn, so placement flips on the real size.
        let (sw, sh) = self.context_menu_surface(ws);
        let panel_h = natural_h.min(context_menu_height_limit(sh, row_h));
        // Dropdown parity: the width budget includes each row's
        // right-aligned shortcut hint (+2 spacer columns) — the same formula
        // the renderer's `menu_row_chars` uses, kept in lockstep.
        let hints = self.menu_item_hints(&items);
        let max_columns = items
            .iter()
            .zip(hints.iter())
            .map(|(item, hint)| context_menu_item_columns(item, hint))
            .max()
            .unwrap_or(0) as f32;
        let panel_w = kettle_render::menu::panel_width(max_columns, cw);
        if !context_menu_surface_can_fit_row((sw, sh), (cw, ch)) {
            ws.context_menu = None;
            if let Some(window) = &ws.window {
                window.request_redraw();
            }
            return;
        }
        let panel = clamp_context_menu_panel((panel_w, panel_h), (sw, sh));
        // A pointer's menu always fits: it slides onto the window.
        let Some(placement) = place_context_menu(MenuAnchor::point(px, py), panel, (sw, sh), row_h)
        else {
            ws.context_menu = None;
            return;
        };
        let anchor = placement.origin;
        // Opened under the pointer, as a right-click opens it.
        let at_pointer = (px, py) == (ws.cursor.x as f32, ws.cursor.y as f32);
        ws.context_menu_session =
            ContextMenuSession::opened(placement.max_h, at_pointer.then_some((px, py)));
        ws.context_menu_session.anchor = Some(MenuAnchor::point(px, py));
        let anchor_scale = ws
            .window
            .as_ref()
            .map(|window| window.scale_factor())
            .unwrap_or(1.0);
        ws.context_menu = Some(ContextMenuState {
            origin: crate::app::MenuOrigin::Other,
            anchor,
            anchor_scale,
            items,
            highlight,
            drill_stack: Vec::new(),
            scroll_offset: 0,
            typeahead_buf: String::new(),
            typeahead_until: None,
        });
        if let Some(w) = &ws.window {
            w.request_redraw();
        }
    }

    /// Place the open menu's own panel for the text line `anchor`, below the
    /// line or above it, never over it (`place_context_menu`). When not one
    /// complete row fits beside the line, the menu closes.
    pub(super) fn place_context_menu_at_line(&self, ws: &mut WindowState, anchor: MenuAnchor) {
        ws.context_menu_session.root_max_h = None;
        let geometry = ws
            .context_menu
            .as_ref()
            .and_then(|menu| match menu.drill_stack.first() {
                Some(level) => {
                    self.context_menu_level_geometry(ws, &level.items, None, level.anchor, true)
                }
                None => self.context_menu_geometry(ws),
            });
        let Some((_, panel)) = geometry else {
            return;
        };
        let (_, cell_h) = self.menu_cell(ws);
        let row_h = kettle_render::menu::row_height(cell_h);
        let surface = self.context_menu_surface(ws);
        let placement = place_context_menu(anchor, panel, surface, row_h);
        if let Some(placement) = placement {
            ws.context_menu_session.root_max_h = placement.max_h;
            ws.context_menu_session.line = true;
            ws.context_menu_session.anchor = Some(anchor);
            if let Some(menu) = ws.context_menu.as_mut()
                && place_menu_root(menu, placement.origin)
            {
                ws.context_menu_session.pointer.cancel_pending();
                ws.accessibility_pending = true;
            }
            self.reclamp_context_menu(ws, surface);
        } else {
            ws.context_menu = None;
        }
        if let Some(window) = &ws.window {
            window.request_redraw();
        }
    }

    /// The text line a menu opened from the keyboard at `point` stays beside.
    pub(super) fn text_line_anchor(&self, ws: &WindowState, (x, y): (f32, f32)) -> MenuAnchor {
        let (_, cell_h) = self.menu_cell(ws);
        MenuAnchor::line(x, y - cell_h * 0.5, y + cell_h * 0.5)
    }

    /// After a resize, place a menu opened from the keyboard beside the text
    /// cursor's line again, wherever the reflow moved it.
    pub(super) fn follow_line_menu(&self, ws: &mut WindowState) {
        if ws.context_menu.is_none() || !ws.context_menu_session.line {
            return;
        }
        if let Some(point) = self.keyboard_menu_point(ws) {
            let line = self.text_line_anchor(ws, point);
            self.place_context_menu_at_line(ws, line);
        }
    }

    /// The surface a menu opens on, in physical pixels.
    fn context_menu_surface(&self, ws: &WindowState) -> (f32, f32) {
        ws.renderer
            .as_ref()
            .map(|r| {
                let (w, h) = r.surface_size();
                (w as f32, h as f32)
            })
            .unwrap_or((800.0, 600.0))
    }

    /// The renderer's FRACTIONAL cell metrics, for menu geometry. `cell_px`
    /// rounds to integers for the PTY grid, but the renderer positions menu
    /// rows with the f32 metrics. The rounded value under-measures the panel
    /// by ~0.5px per row, enough to clip the last row of a 9-row dropdown and
    /// draw a phantom "more rows" scroll marker.
    pub(super) fn menu_cell(&self, ws: &WindowState) -> (f32, f32) {
        ws.renderer
            .as_ref()
            .map(|r| (r.cell_w, r.cell_h))
            .unwrap_or((8.0, 16.0))
    }

    /// Menu glyphs keep their natural advance; rows use the grid height.
    pub(super) fn menu_layout_cell(&self, ws: &WindowState) -> (f32, f32) {
        (self.overlay_text_cell_width(ws), self.menu_cell(ws).1)
    }

    /// Per-row shortcut hints for a menu, from the
    /// LIVE keybind map (a user rebind shows their actual chord). `Item` /
    /// `DynamicItem` rows look up their own Action; the Nth `NewTabShell`
    /// row maps to `Action::NewTabShell(N)` (the Ctrl+Shift+N family).
    /// Everything else gets no hint. Empty string = none.
    pub(super) fn menu_item_hints(&self, items: &[ContextMenuItem]) -> Vec<String> {
        menu_item_hints(&self.cfg.keybinds, items)
    }

    /// The new-tab `▾` dropdown's rows — the detected
    /// shells, then Windows Terminal's bottom section (Settings / Command
    /// palette / Keyboard shortcuts / Help / About) behind a separator. Pure
    /// over the cached shell and profile lists so the menu shape is
    /// unit-testable.
    pub(super) fn new_tab_menu_items(
        shells: &[kettle_core::term::ShellChoice],
        profiles: Option<&[String]>,
        tr: &kettle_i18n::Translator,
    ) -> Vec<ContextMenuItem> {
        use kettle_i18n::Text as T;
        let mut items: Vec<ContextMenuItem> = shells
            .iter()
            .cloned()
            .map(|(label, argv)| ContextMenuItem::NewTabShell { label, argv })
            .collect();
        items.push(ContextMenuItem::Separator);
        items.push(ContextMenuItem::Submenu {
            label: tr.text(T::MenuNewWindowProfile).to_string(),
            items: profile_launch_items(profiles, tr),
        });
        for (label, action) in [
            (T::MenuSaveLayout, Action::SaveLayout),
            (T::MenuOpenLayout, Action::OpenLayoutPicker),
            (T::PaletteOpenSsh, Action::OpenSsh),
        ] {
            items.push(ContextMenuItem::Item {
                label: tr.text(label),
                action,
                enabled: true,
            });
        }
        items.push(ContextMenuItem::Separator);
        items.push(ContextMenuItem::Item {
            label: tr.text(T::MenuSettings),
            action: Action::OpenSettings,
            enabled: true,
        });
        for (label, action) in [
            (T::MenuCommandPalette, Action::CommandPalette),
            (T::MenuKeyboardShortcuts, Action::ShowKeybinds),
            (T::MenuHelp, Action::ShowHelp),
        ] {
            items.push(ContextMenuItem::Item {
                label: tr.text(label),
                action,
                enabled: true,
            });
        }
        items.push(ContextMenuItem::Item {
            label: tr.text(T::MenuAbout),
            action: Action::About,
            enabled: true,
        });
        items
    }

    /// Open the menu of tab `idx` at the pointer `(px, py)`, as a right-click
    /// on the tab does. Its rows act on that tab, whichever tab is active.
    pub(super) fn open_tab_menu(&mut self, ws: &mut WindowState, idx: usize, px: f32, py: f32) {
        // Find stays open under it, as under the terminal's menu.
        self.close_modals_for_context_menu(ws);
        let tab = ws.mux.tab_anchor_panes(idx);
        if tab.is_empty() {
            return;
        }
        let items = tab_menu_items(ws.mux.tabs.len(), self.ui_text);
        self.show_context_menu(ws, items, px, py);
        // Opening a menu resets both, so name and target it afterwards.
        ws.context_menu_session.tab = Some(tab);
        ws.context_menu_a11y_label = Some(
            self.ui_text
                .text(kettle_i18n::Text::MenuA11yTab)
                .to_string(),
        );
    }

    /// Run a tab menu's row on the tab holding the panes `tab`, if it is
    /// still open (`step_tab_menu_row`). Rename and Duplicate bring the tab
    /// forward first, since they show it; moving or closing it leaves the
    /// active tab alone.
    fn act_on_menu_tab(
        &mut self,
        ws: &mut WindowState,
        tab: &[u64],
        dispatch: TabMenuDispatch,
        event_loop: &ActiveEventLoop,
    ) {
        let pre = self.focus_key(ws);
        match step_tab_menu_row(&mut ws.mux, tab, dispatch) {
            TabMenuStep::Gone => {
                // The tab closed while its menu was open. The menu is gone
                // too, and nothing else would repaint it away.
                if let Some(window) = &ws.window {
                    window.request_redraw();
                }
                return;
            }
            TabMenuStep::Close(idx) => {
                // The question the tab's ✕ asks, about this tab.
                let (panes, busy) = tab_close_scope(ws, idx);
                if self.confirm_close(
                    ws,
                    panes,
                    busy,
                    ConfirmAction::CloseTabHolding(ws.mux.tab_anchor_panes(idx)),
                ) {
                    return;
                }
                if ws.mux.close_tab_at(idx) {
                    self.fire_tab_close_event(ws, idx);
                    self.save_session(ws);
                    self.request_window_close(ws.seq);
                    return;
                }
                self.fire_tab_close_event(ws, idx);
                self.note_focus_change(ws, pre);
            }
            TabMenuStep::CloseOthers(idx) => {
                // One question for them all, about everything that would
                // close (`confirm_close`'s rule over the other tabs' panes).
                // The question, and the close, are about these panes only.
                let keep = ws.mux.tab_anchor_panes(idx);
                let others = other_tabs_panes(ws, idx);
                let (panes, busy) = other_tabs_close_scope(ws, idx);
                if panes == 0 {
                    // The other tabs went while the menu was up. The menu
                    // is gone too, and nothing else would repaint it away.
                    if let Some(window) = &ws.window {
                        window.request_redraw();
                    }
                    return;
                }
                if self.confirm_close(
                    ws,
                    panes,
                    busy,
                    ConfirmAction::CloseOtherTabs {
                        keep: keep.clone(),
                        panes: others.clone(),
                    },
                ) {
                    return;
                }
                self.close_other_tabs_now(ws, &keep, &others);
            }
            TabMenuStep::Moved(moved) => {
                if moved {
                    self.save_session(ws);
                }
            }
            TabMenuStep::Run(action) => {
                ws.reveal_active_tab();
                self.note_focus_change(ws, pre);
                self.handle_action(ws, action, event_loop);
            }
        }
        self.resize_all(ws);
        if let Some(window) = &ws.window {
            window.request_redraw();
        }
    }

    /// Close the panes `others` outside the tab holding the panes `keep`,
    /// which becomes the active tab, as Close Other Tabs and its confirmation
    /// do: those it asked about, and none that opened since. Nothing closes
    /// when that tab is gone.
    pub(super) fn close_other_tabs_now(
        &mut self,
        ws: &mut WindowState,
        keep: &[u64],
        others: &[u64],
    ) {
        let pre = self.focus_key(ws);
        if let Some(idx) = ws.mux.tab_index_of_any_pane(keep) {
            for closed in ws.mux.close_tabs_except(idx, others) {
                match closed {
                    crate::mux::BulkClosed::Tab(closed) => self.fire_tab_close_event(ws, closed),
                    crate::mux::BulkClosed::Pane(pane) => self.fire_pane_close_event(ws, pane),
                }
            }
            self.note_focus_change(ws, pre);
            self.save_session(ws);
        }
        if let Some(window) = &ws.window {
            window.request_redraw();
        }
    }

    /// The About panel — version + git hash, update
    /// status, and link rows, reusing the context-menu machinery (Info rows
    /// render dimmed and are not clickable; UrlItem rows copy/open).
    pub(super) fn open_about_panel(&mut self, ws: &mut WindowState) {
        self.close_all_modals(ws);
        use kettle_i18n::Text as T;
        let tr = self.ui_text;
        let v = &self.version_line;
        let mut items = vec![ContextMenuItem::info(format!("kettle {v}"))];
        let facts = crate::update_notice::fact_rows(&self.update_facts, &tr);
        if facts.is_empty() {
            items.push(ContextMenuItem::info(tr.text(T::AboutUpdateUnknown)));
        }
        items.extend(facts.into_iter().map(ContextMenuItem::info));
        items.extend([
            ContextMenuItem::Separator,
            ContextMenuItem::UrlItem {
                label: tr.text(T::AboutCopyVersion),
                url: format!("kettle {v}"),
                how: UrlHow::Copy,
                pane: None,
            },
            ContextMenuItem::UrlItem {
                label: tr.text(T::AboutOpenGithub),
                url: "https://github.com/Reddimus/kettle".to_string(),
                how: UrlHow::Open,
                pane: None,
            },
        ]);
        if let Some(url) = self
            .update_facts
            .release
            .as_ref()
            .and_then(|release| crate::update_notice::release_url(&release.tag))
        {
            items.push(ContextMenuItem::UrlItem {
                label: tr.text(T::AboutOpenRelease),
                url,
                how: UrlHow::Open,
                pane: None,
            });
        }
        let (sw, sh) = ws
            .renderer
            .as_ref()
            .map(|r| {
                let (w, h) = r.surface_size();
                (w as f32, h as f32)
            })
            .unwrap_or((800.0, 600.0));
        self.show_context_menu(ws, items, sw * 0.5 - 140.0, sh * 0.4);
        // Opening a menu clears its name, so name the panel afterwards.
        ws.context_menu_a11y_label = Some(tr.text(T::MenuA11yAbout).to_string());
    }

    pub(super) fn shell_menu_items(
        shells: Option<&[kettle_core::term::ShellChoice]>,
        profiles: Option<&[String]>,
        tr: &kettle_i18n::Translator,
    ) -> Vec<ContextMenuItem> {
        match shells {
            Some(shells) => Self::new_tab_menu_items(shells, profiles, tr),
            None => vec![ContextMenuItem::info(
                tr.text(kettle_i18n::Text::MenuDetectingShells),
            )],
        }
    }

    pub(super) fn shell_menu_is_loading(
        items: &[ContextMenuItem],
        tr: &kettle_i18n::Translator,
    ) -> bool {
        matches!(items, [ContextMenuItem::Info { label, .. }]
            if label == tr.text(kettle_i18n::Text::MenuDetectingShells))
    }

    /// Open the new-tab `▾` dropdown at
    /// `(px, py)` — detected shells (process-cached in kettle-core, prewarmed
    /// at startup) plus the Settings / Command palette / About bottom rows.
    pub(super) fn open_new_tab_menu(&mut self, ws: &mut WindowState, px: f32, py: f32) {
        self.close_all_modals(ws);
        let shells = kettle_core::term::cached_shells();
        let origin = if ws.linux_titlebar {
            MenuOrigin::MainMenu
        } else {
            MenuOrigin::NewTab { compact: false }
        };
        self.show_new_tab_menu(ws, shells.as_deref(), origin, (px, py));
    }

    pub(super) fn open_new_tab_split_menu(&mut self, ws: &mut WindowState, px: f32, py: f32) {
        self.close_all_modals(ws);
        let shells = kettle_core::term::cached_shells();
        self.show_new_tab_menu(
            ws,
            shells.as_deref(),
            MenuOrigin::NewTab { compact: true },
            (px, py),
        );
    }

    pub(super) fn show_new_tab_menu(
        &mut self,
        ws: &mut WindowState,
        shells: Option<&[kettle_core::term::ShellChoice]>,
        origin: MenuOrigin,
        anchor: (f32, f32),
    ) {
        let items = origin.shell_items(shells, self.profile_inventory.snapshot(), &self.ui_text);
        self.show_context_menu(ws, items, anchor.0, anchor.1);
        if let Some(menu) = ws.context_menu.as_mut() {
            menu.origin = origin;
        }
    }

    /// Move the context-menu highlight by `delta` (±1), skipping
    /// `Separator` rows and disabled `Item` rows. Wraps at the ends so
    /// `↑` on the first row jumps to the last enabled row and vice
    /// versa (Chrome / Firefox menu convention). The wrap+skip math lives
    /// in the pure `next_context_menu_highlight`, so it is unit-testable
    /// without App or cursor state.
    pub(super) fn step_context_menu_highlight(&mut self, ws: &mut WindowState, delta: isize) {
        let next = ws
            .context_menu
            .as_ref()
            .map(|m| menu_step(m, &mut ws.context_menu_session.pointer, delta));
        if let Some(next) = next {
            self.set_context_menu_highlight(ws, next);
        }
    }

    /// Move the context-menu highlight to `next` and sync `scroll_offset` so
    /// it stays visible. `step_context_menu_highlight` and the vim-menu-nav
    /// jumps (`g`/`G`, `Ctrl+d`/`Ctrl+u`) share this scroll-window math.
    pub(super) fn set_context_menu_highlight(&mut self, ws: &mut WindowState, next: usize) {
        let Some(((_, _), (_, panel_h))) = self.context_menu_geometry(ws) else {
            return;
        };
        let (_, ch) = self.menu_cell(ws);
        let row_h = kettle_render::menu::row_height(ch);
        let sep_h = kettle_render::menu::SEP_H;
        let Some(menu) = ws.context_menu.as_mut() else {
            return;
        };
        let (_, panel_h) = context_menu_content_geometry(&menu.items, panel_h, row_h, sep_h);
        menu.highlight = next;
        ws.context_menu_session.pointer.keyboard_moved();
        menu.scroll_offset = context_menu_scroll_for_highlight(
            &menu.items,
            menu.scroll_offset,
            next,
            panel_h,
            row_h,
            sep_h,
        );
        ws.reuse_pane_snapshots_once = true;
        if let Some(w) = &ws.window {
            w.request_redraw();
        }
    }

    /// Scroll the context-menu by `delta` rows (positive
    /// = down). Clamped so we can't scroll past the last row that
    /// would still fill the visible window.
    pub(super) fn scroll_context_menu(&mut self, ws: &mut WindowState, delta: isize) {
        let Some(((_, _), (_, panel_h))) = self.context_menu_geometry(ws) else {
            return;
        };
        let (_, ch) = self.menu_cell(ws);
        let row_h = kettle_render::menu::row_height(ch);
        let sep_h = kettle_render::menu::SEP_H;
        let Some(menu) = ws.context_menu.as_mut() else {
            return;
        };
        let (_, panel_h) = context_menu_content_geometry(&menu.items, panel_h, row_h, sep_h);
        let new_off = menu.scroll_offset.saturating_add_signed(delta);
        // Clamp: never scroll past the point where the last visible
        // row is the final item.
        let max_off = context_menu_max_scroll_offset(&menu.items, panel_h, row_h, sep_h);
        let clamped = new_off.min(max_off);
        if clamped != menu.scroll_offset {
            menu.scroll_offset = clamped;
            ws.reuse_pane_snapshots_once = true;
            if let Some(w) = &ws.window {
                w.request_redraw();
            }
        }
    }

    /// Move the menu's hover to whatever the cursor is over right now
    /// (`menu_pointer_moved` decides what that lights). Called from
    /// `CursorMoved`. Requests a redraw only when the hover changed
    /// something, so sub-pixel motion does not churn the GPU.
    pub(super) fn update_menu_highlight_from_cursor(&mut self, ws: &mut WindowState) {
        ws.context_menu_session.pointer.moved_in_window();
        let panels = self.context_menu_panels(ws);
        if let Some(&active) = panels.last()
            && let Some(delta) =
                self.context_menu_scroll_edge_in(ws, ((active.0, active.1), (active.2, active.3)))
        {
            ws.context_menu_session.pointer.cancel_pending();
            self.scroll_context_menu(ws, delta);
            return;
        }
        let hit = self.context_menu_pointer_hit(ws, &panels);
        let at = (ws.cursor.x as f32, ws.cursor.y as f32);
        let Some(menu) = ws.context_menu.as_mut() else {
            return;
        };
        let effect = menu_pointer_moved(
            menu,
            &mut ws.context_menu_session.pointer,
            hit,
            &panels,
            at,
            std::time::Instant::now(),
        );
        self.apply_menu_hover(ws, effect);
    }

    /// The pointer left the window, so it is over no row of the menu.
    pub(super) fn context_menu_pointer_left(&self, ws: &mut WindowState) {
        ws.context_menu_session.pointer.left_window();
        let at = (ws.cursor.x as f32, ws.cursor.y as f32);
        let Some(menu) = ws.context_menu.as_mut() else {
            return;
        };
        let effect = menu_pointer_moved(
            menu,
            &mut ws.context_menu_session.pointer,
            MenuHit::Outside,
            &[],
            at,
            std::time::Instant::now(),
        );
        self.apply_menu_hover(ws, effect);
    }

    /// Look at the hover again when a waiting submenu is due to open or give
    /// way, and return how long until the next such moment. A pointer at
    /// rest sends no events, so only this wake can open its submenu.
    pub(super) fn context_menu_pointer_tick(
        &self,
        ws: &mut WindowState,
        now: std::time::Instant,
    ) -> Option<std::time::Duration> {
        if ws.context_menu.is_none() {
            ws.context_menu_session.pointer.cancel_pending();
            return None;
        }
        if ws
            .context_menu_session
            .pointer
            .deadline()
            .is_some_and(|due| due <= now)
        {
            let panels = self.context_menu_panels(ws);
            // Off the window, the last position in it is no hit.
            let hit = ws
                .context_menu_session
                .pointer
                .due_hit(self.context_menu_pointer_hit(ws, &panels));
            let at = (ws.cursor.x as f32, ws.cursor.y as f32);
            if let Some(menu) = ws.context_menu.as_mut() {
                let effect = menu_pointer_moved(
                    menu,
                    &mut ws.context_menu_session.pointer,
                    hit,
                    &panels,
                    at,
                    now,
                );
                self.apply_menu_hover(ws, effect);
            }
        }
        ws.context_menu_session.pointer.deadline().map(|due| {
            due.saturating_duration_since(now)
                .max(std::time::Duration::from_millis(1))
        })
    }

    /// Carry out what a hover asked for.
    fn apply_menu_hover(&self, ws: &mut WindowState, effect: MenuHoverEffect) {
        match effect {
            MenuHoverEffect::None => return,
            MenuHoverEffect::Redraw => {}
            MenuHoverEffect::OpenSubmenu(index) => self.enter_context_submenu(ws, index),
        }
        ws.reuse_pane_snapshots_once = true;
        if let Some(w) = &ws.window {
            w.request_redraw();
        }
    }

    /// Each open level's panel, the menu itself first and the deepest last.
    fn context_menu_panels(&self, ws: &WindowState) -> Vec<kettle_render::Rect4> {
        let Some(menu) = ws.context_menu.as_ref() else {
            return Vec::new();
        };
        let rect = |((x, y), (w, h)): ((f32, f32), (f32, f32))| (x, y, w, h);
        menu.drill_stack
            .iter()
            .enumerate()
            .filter_map(|(depth, parent)| {
                self.context_menu_level_geometry(ws, &parent.items, None, parent.anchor, depth == 0)
            })
            .chain(self.context_menu_geometry(ws))
            .map(rect)
            .collect()
    }

    /// What the cursor is over in the open menu, given its precomputed `panels`.
    fn context_menu_pointer_hit(
        &self,
        ws: &WindowState,
        panels: &[kettle_render::Rect4],
    ) -> MenuHit {
        let Some(menu) = ws.context_menu.as_ref() else {
            return MenuHit::Outside;
        };
        let (x, y) = (ws.cursor.x as f32, ws.cursor.y as f32);
        let (_, ch) = self.menu_cell(ws);
        let row_h = kettle_render::menu::row_height(ch);
        if let Some(&active) = panels.last()
            && rect_contains(active, x, y)
        {
            return context_menu_row_at(
                &menu.items,
                menu.scroll_offset,
                ((active.0, active.1), (active.2, active.3)),
                (x, y),
                row_h,
            )
            .map_or(MenuHit::Panel { parent_depth: None }, MenuHit::Row);
        }
        let parent_panels = panels
            .len()
            .checked_sub(1)
            .map_or(&[][..], |n| &panels[..n]);
        for (depth, (parent, &panel)) in menu
            .drill_stack
            .iter()
            .zip(parent_panels.iter())
            .enumerate()
            .rev()
        {
            if !rect_contains(panel, x, y) {
                continue;
            }
            return context_menu_row_at(
                &parent.items,
                parent.scroll_offset,
                ((panel.0, panel.1), (panel.2, panel.3)),
                (x, y),
                row_h,
            )
            .map_or(
                MenuHit::Panel {
                    parent_depth: Some(depth),
                },
                |index| MenuHit::ParentRow { depth, index },
            );
        }
        MenuHit::Outside
    }

    /// Dispatch one resolved context-menu selection. The single sink for
    /// mouse clicks, keyboard Enter / Space, and mnemonic / typeahead
    /// activation so all three behave identically.
    ///
    /// Every *leaf* click closes the menu first, then acts. Only
    /// `DrillIntoSubmenu` keeps the menu open — it replaces the visible
    /// level with the submenu's items (parent pushed onto `drill_stack`).
    ///
    /// Callers must not clear `ws.context_menu` before dispatching. The
    /// `DrillIntoSubmenu` arm needs `ws.context_menu.as_mut()`, so an early
    /// clear would dismiss the whole menu instead of drilling in.
    pub(super) fn dispatch_context_menu_click(
        &mut self,
        ws: &mut WindowState,
        click: ContextMenuClick,
        event_loop: &ActiveEventLoop,
    ) {
        self.sync_pane_focus_reports(ws);
        match click {
            ContextMenuClick::ParentRow { depth, index } => {
                let chosen = ws
                    .context_menu
                    .as_mut()
                    .and_then(|menu| menu.select_parent_row(depth, index));
                if let Some(chosen) = chosen {
                    self.dispatch_context_menu_click(ws, chosen, event_loop);
                } else {
                    ws.context_menu_session.pointer.cancel_pending();
                    if let Some(w) = &ws.window {
                        w.request_redraw();
                    }
                }
            }
            // Keep the menu open: swap the visible level for the submenu.
            ContextMenuClick::DrillIntoSubmenu(idx) => {
                self.enter_context_submenu(ws, idx);
                if let Some(w) = &ws.window {
                    w.request_redraw();
                }
            }
            ContextMenuClick::Action(action) => {
                ws.context_menu = None;
                // A tab's menu acts on that tab, not the active one.
                if let Some(tab) = ws.context_menu_session.tab.take()
                    && let Some(dispatch) = tab_menu_dispatch(&action)
                {
                    self.act_on_menu_tab(ws, &tab, dispatch, event_loop);
                    return;
                }
                // From the terminal menu, Select Command Output selects the
                // output under the right-click, captured when the menu opened.
                match (action, ws.context_menu_output_row.take()) {
                    (Action::SelectCommandOutput, Some((pane, row))) => {
                        if let Some(pane) = ws.mux.panes.get(&pane) {
                            select_command_output(&pane.term, Some(row));
                        }
                    }
                    (action, _) => self.handle_action(ws, action, event_loop),
                }
            }
            ContextMenuClick::Media { target, action } => {
                ws.context_menu = None;
                self.act_on_media(ws, target, action);
                if let Some(w) = &ws.window {
                    w.request_redraw();
                }
            }
            ContextMenuClick::Preview { target, action } => {
                ws.context_menu = None;
                self.act_on_preview_menu(ws, target, action);
                if let Some(w) = &ws.window {
                    w.request_redraw();
                }
            }
            ContextMenuClick::LuaMenuItem(idx) => {
                ws.context_menu = None;
                // Invoke the Lua callback + drain any
                // LuaCommands it queued through the canonical helper.
                if let Some(eng) = &self.lua_engine {
                    eng.invoke_menu_item(idx);
                }
                self.drain_lua_hook_commands(ws, "lua menu-item");
            }
            ContextMenuClick::ConfigCommand(command) => {
                ws.context_menu = None;
                // Terminator parity: write `CMD\n` to the PTY.
                // Acts as the user — a read-only pane drops it.
                let mut bytes = command.into_bytes();
                bytes.push(b'\n');
                self.write_focused_terminal_input(ws, &bytes);
            }
            ContextMenuClick::ReconnectRemote(command) => {
                ws.context_menu = None;
                let pre_focus = self.focus_key(ws);
                let geometry = self.prospective_split_geometry(ws, Dir::Horizontal, false);
                let waker = self.waker();
                match reconnect_remote_session(&mut ws.mux, &self.cfg, geometry, waker, command) {
                    Ok(()) => {
                        self.hoover_groups(ws);
                        self.note_focus_change(ws, pre_focus);
                        if ws.window.is_some() {
                            ws.pending_resize = true;
                        } else {
                            self.resize_all(ws);
                        }
                        self.save_session(ws);
                    }
                    Err(error) => report_split_failure("right", &error, &self.ui_text),
                }
                if let Some(window) = &ws.window {
                    window.request_redraw();
                }
            }
            ContextMenuClick::CloseOtherTabs => {
                ws.context_menu = None;
                if let Some(tab) = ws.context_menu_session.tab.take() {
                    self.act_on_menu_tab(ws, &tab, TabMenuDispatch::CloseOthers, event_loop);
                    return;
                }
            }
            ContextMenuClick::MoveTabToWindow { window, panes } => {
                ws.context_menu = None;
                self.move_tab_to_window(ws, window, &panes);
            }
            ContextMenuClick::SetProfile(name) => {
                ws.context_menu = None;
                if let Some(p) = kettle_config::Config::path_for_profile(&name) {
                    self.switch_profile(ws, p);
                }
            }
            ContextMenuClick::NewTabWithArgv(argv) => {
                ws.context_menu = None;
                self.open_tab_with_argv(ws, &argv);
            }
            // Terminator parity: the URL-aware leading rows.
            // Open routes through the `open_url` chain (Lua URL
            // handlers → custom_url_handler → system open, with the
            // `is_safe_url` guard); Copy puts the address on the clipboard.
            ContextMenuClick::Url { url, how, pane } => {
                ws.context_menu = None;
                match how {
                    UrlHow::Copy => {
                        if let Some(cb) = &mut self.clipboard
                            && let Err(e) = cb.set_text(url)
                        {
                            log::warn!("clipboard set_text failed (link address copy): {e}");
                        }
                    }
                    UrlHow::Open => self.open_pane_link(ws, pane, &url),
                    UrlHow::Preview => {
                        if let Some(pane) = pane {
                            self.preview_pane_link(ws, pane, &url);
                        }
                    }
                }
            }
        }
        if ws.context_menu.is_none()
            && let Some(window) = &ws.window
        {
            window.request_redraw();
        }
    }

    pub(super) fn context_menu_scroll_edge(&self, ws: &WindowState) -> Option<isize> {
        let geometry = self.context_menu_geometry(ws)?;
        self.context_menu_scroll_edge_in(ws, geometry)
    }

    fn context_menu_scroll_edge_in(
        &self,
        ws: &WindowState,
        ((x, y), (w, h)): ((f32, f32), (f32, f32)),
    ) -> Option<isize> {
        let menu = ws.context_menu.as_ref()?;
        let (px, py) = (ws.cursor.x as f32, ws.cursor.y as f32);
        if px < x || px >= x + w || py < y || py >= y + h {
            return None;
        }
        let (_, ch) = self.menu_cell(ws);
        let row_h = kettle_render::menu::row_height(ch);
        let (inset, content_h) =
            context_menu_content_geometry(&menu.items, h, row_h, kettle_render::menu::SEP_H);
        if inset <= 0.0 {
            return None;
        }
        if py < y + inset {
            Some(if menu.scroll_offset > 0 { -1 } else { 0 })
        } else if py >= y + inset + content_h {
            let max = context_menu_max_scroll_offset(
                &menu.items,
                content_h,
                row_h,
                kettle_render::menu::SEP_H,
            );
            Some(if menu.scroll_offset < max { 1 } else { 0 })
        } else {
            None
        }
    }

    pub(super) fn context_menu_click_action(
        &self,
        ws: &WindowState,
        bcode: u8,
    ) -> Option<ContextMenuClick> {
        let menu = ws.context_menu.as_ref()?;
        let active = self.context_menu_overlay(ws)?;
        let parents = self.context_menu_parent_overlays(ws);
        let (_, ch) = self.menu_cell(ws);
        context_menu_click_at(
            menu,
            &active,
            &parents,
            (ws.cursor.x as f32, ws.cursor.y as f32),
            kettle_render::menu::row_height(ch),
            bcode,
        )
    }

    /// `(items, anchor, panel_w, panel_h)` snapshot for the click /
    /// hover hit-tests — returned in pixels so callers don't have to
    /// re-derive the layout. `None` when the menu isn't open.
    pub(super) fn context_menu_geometry(
        &self,
        ws: &WindowState,
    ) -> Option<((f32, f32), (f32, f32))> {
        let menu = ws.context_menu.as_ref()?;
        self.context_menu_level_geometry(
            ws,
            &menu.items,
            None,
            menu.anchor,
            menu.drill_stack.is_empty(),
        )
    }

    /// One level's geometry; `root` is the menu's own panel, which may be
    /// held shorter (`ContextMenuSession::root_max_h`). Callers that already
    /// resolved `hints` pass them to avoid a second keybind pass.
    fn context_menu_level_geometry(
        &self,
        ws: &WindowState,
        items: &[ContextMenuItem],
        hints: Option<&[String]>,
        anchor: (f32, f32),
        root: bool,
    ) -> Option<((f32, f32), (f32, f32))> {
        let (cw, ch) = self.menu_layout_cell(ws);
        let row_h = kettle_render::menu::row_height(ch);
        let sep_h = kettle_render::menu::SEP_H;
        // Natural height: sum every row + separator.
        let natural_h: f32 = items
            .iter()
            .map(|it| match it {
                ContextMenuItem::Separator => sep_h,
                _ => row_h,
            })
            .sum();
        // Terminator menu UX: clamp the panel height to the surface so a
        // ~512-entry Theme submenu can't grow off-screen. Reserve 80px of
        // vertical breathing room (40px top + 40px bottom) so the menu
        // doesn't bump into the window edge.
        let (surface_w, surface_h) = ws
            .renderer
            .as_ref()
            .map(|r| {
                let (w, h) = r.surface_size();
                (w as f32, h as f32)
            })
            .unwrap_or((800.0, 600.0));
        if !context_menu_surface_can_fit_row((surface_w, surface_h), (cw, ch)) {
            return None;
        }
        let max_h = context_menu_height_limit(surface_h, row_h);
        let max_h = match ws.context_menu_session.root_max_h {
            Some(cap) if root => max_h.min(cap.max(row_h)),
            _ => max_h,
        };
        let panel_h = natural_h.min(max_h);
        // Dropdown parity: include the right-aligned hint budget —
        // kept in lockstep with `show_context_menu` and the renderer's
        // `menu_row_chars`.
        let owned;
        let hints = match hints {
            Some(hints) => hints,
            None => {
                owned = self.menu_item_hints(items);
                &owned
            }
        };
        let max_columns = items
            .iter()
            .zip(hints.iter())
            .map(|(item, hint)| context_menu_item_columns(item, hint))
            .max()
            .unwrap_or(0) as f32;
        let natural_w = kettle_render::menu::panel_width(max_columns, cw);
        let (panel_w, panel_h) =
            clamp_context_menu_panel((natural_w, panel_h), (surface_w, surface_h));
        Some((anchor, (panel_w, panel_h)))
    }

    /// Keep an already-open menu reachable when a resize or DPI transition
    /// makes its old bottom/right anchor invalid. The menu's natural geometry
    /// is recomputed from the live fractional font metrics before clamping, so
    /// drawing and hit-testing continue to share one anchor.
    pub(super) fn reclamp_context_menu(&self, ws: &mut WindowState, surface: (f32, f32)) {
        let current_scale = ws
            .window
            .as_ref()
            .map(|window| window.scale_factor())
            .unwrap_or(1.0);
        let parents: Vec<_> = ws
            .context_menu
            .as_ref()
            .map(|menu| {
                menu.drill_stack
                    .iter()
                    .enumerate()
                    .filter_map(|(depth, parent)| {
                        let (_, panel) = self.context_menu_level_geometry(
                            ws,
                            &parent.items,
                            None,
                            parent.anchor,
                            depth == 0,
                        )?;
                        let anchor = scale_context_menu_anchor(
                            parent.anchor,
                            parent.anchor_scale,
                            current_scale,
                        );
                        Some(clamp_context_menu_anchor(anchor, panel, surface))
                    })
                    .collect()
            })
            .unwrap_or_default();
        if let Some(menu) = ws.context_menu.as_mut() {
            for (parent, anchor) in menu.drill_stack.iter_mut().zip(parents) {
                parent.anchor = anchor;
                parent.anchor_scale = current_scale;
            }
        }
        let previous_scale = ws
            .context_menu
            .as_ref()
            .map(|menu| menu.anchor_scale)
            .unwrap_or(current_scale);
        let Some((anchor, panel)) = self.context_menu_geometry(ws) else {
            ws.context_menu = None;
            return;
        };
        let anchor = scale_context_menu_anchor(anchor, previous_scale, current_scale);
        let anchor = clamp_context_menu_anchor(anchor, panel, surface);
        let (_, cell_h) = self.menu_cell(ws);
        let row_h = kettle_render::menu::row_height(cell_h);
        let sep_h = kettle_render::menu::SEP_H;
        if let Some(menu) = ws.context_menu.as_mut() {
            let (_, content_h) = context_menu_content_geometry(&menu.items, panel.1, row_h, sep_h);
            menu.anchor = anchor;
            menu.anchor_scale = current_scale;
            menu.scroll_offset = context_menu_scroll_for_highlight(
                &menu.items,
                menu.scroll_offset,
                menu.highlight,
                content_h,
                row_h,
                sep_h,
            );
        }
    }

    /// Build the renderer-side `ContextMenu` slice from the App-side
    /// state. Splits the labels (owned `String`) from the dispatch
    /// actions so the renderer stays Action-agnostic.
    pub(super) fn context_menu_overlay(&self, ws: &WindowState) -> Option<ContextMenu> {
        let menu = ws.context_menu.as_ref()?;
        let mut overlay = self.context_menu_level_overlay(
            ws,
            &menu.items,
            menu.anchor,
            menu.highlight,
            menu.scroll_offset,
            menu.drill_stack.is_empty(),
        )?;
        overlay.highlight = menu_shown_highlight(menu, &ws.context_menu_session.pointer);
        Some(overlay)
    }

    fn context_menu_level_overlay(
        &self,
        ws: &WindowState,
        items: &[ContextMenuItem],
        anchor: (f32, f32),
        highlight: usize,
        scroll_offset: usize,
        root: bool,
    ) -> Option<ContextMenu> {
        // Dropdown parity: per-row shortcut hints from the LIVE keybind
        // map (computed once per level and shared by geometry and rows).
        let hints = self.menu_item_hints(items);
        // Terminator menu UX: pass through the scroll state + clamped panel
        // geometry the renderer needs to draw only the visible slice.
        let (panel_w_clamped, panel_h_clamped) = self
            .context_menu_level_geometry(ws, items, Some(&hints), anchor, root)
            .map(|(_, panel)| panel)
            .unwrap_or((0.0, 0.0));
        let mut rows: Vec<ContextMenuRow> = items
            .iter()
            .zip(hints)
            .map(|(it, hint)| context_menu_row(it, hint))
            .collect();
        let cell_w = self.overlay_text_cell_width(ws);
        let max_row_columns = kettle_render::menu::panel_columns(panel_w_clamped, cell_w);
        for row in &mut rows {
            fit_context_menu_row(row, max_row_columns);
        }
        Some(ContextMenu {
            anchor,
            rows,
            highlight,
            scroll_offset,
            panel_w_clamped,
            panel_h_clamped,
            a11y_label: ws
                .context_menu
                .as_ref()
                .and_then(|m| m.origin.label(&self.ui_text))
                .or_else(|| ws.context_menu_a11y_label.clone()),
            status: None,
            picker_header_height: 0.0,
            picker_footer: None,
        })
    }

    pub(super) fn context_menu_parent_overlays(&self, ws: &WindowState) -> Vec<ContextMenu> {
        ws.context_menu
            .as_ref()
            .map(|menu| {
                menu.drill_stack
                    .iter()
                    .enumerate()
                    .filter_map(|(depth, parent)| {
                        self.context_menu_level_overlay(
                            ws,
                            &parent.items,
                            parent.anchor,
                            parent.highlight,
                            parent.scroll_offset,
                            depth == 0,
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn enter_context_submenu(&self, ws: &mut WindowState, index: usize) {
        let Some((anchor, (width, height))) = self.context_menu_geometry(ws) else {
            return;
        };
        let (_, ch) = self.menu_cell(ws);
        let row_h = kettle_render::menu::row_height(ch);
        let Some(menu) = ws.context_menu.as_mut() else {
            return;
        };
        let (inset, _) =
            context_menu_content_geometry(&menu.items, height, row_h, kettle_render::menu::SEP_H);
        let row_y: f32 = menu
            .items
            .iter()
            .skip(menu.scroll_offset)
            .take(index.saturating_sub(menu.scroll_offset))
            .map(|item| context_menu_item_height(item, row_h, kettle_render::menu::SEP_H))
            .sum();
        if !menu.enter_submenu(index) {
            return;
        }
        ws.context_menu_session.pointer.cancel_pending();
        ws.context_menu_session.pointer.keyboard_moved();
        let surface = ws
            .renderer
            .as_ref()
            .map(|r| r.surface_size())
            .unwrap_or((800, 600));
        let Some((_, child_size)) = self.context_menu_geometry(ws) else {
            return;
        };
        let x = submenu_anchor_x(anchor.0, width, child_size.0, surface.0 as f32);
        if let Some(menu) = ws.context_menu.as_mut() {
            menu.anchor = (x, anchor.1 + inset + row_y);
        }
        self.reclamp_context_menu(ws, (surface.0 as f32, surface.1 as f32));
        ws.accessibility_pending = true;
    }

    /// Esc / `h` semantics: pop a drilled-in submenu back to its parent, or
    /// close the menu when at the top level.
    pub(super) fn context_menu_back(&mut self, ws: &mut WindowState) {
        if step_context_menu_back(ws) {
            let (width, height) = ws
                .renderer
                .as_ref()
                .map(|renderer| renderer.surface_size())
                .unwrap_or((800, 600));
            self.reclamp_context_menu(ws, (width as f32, height as f32));
            if let Some(w) = &ws.window {
                w.request_redraw();
            }
            return;
        }
        self.reset_blink_phase(ws);
    }

    /// Enter / Space / `l` semantics: dispatch the highlighted row through the
    /// shared mapper.
    pub(super) fn context_menu_activate(
        &mut self,
        ws: &mut WindowState,
        event_loop: &ActiveEventLoop,
    ) {
        // Resolve the highlighted row through the shared mapper so Enter /
        // Space dispatches every row type (submenu drill-in, Lua item, config
        // command, theme / profile choice, new-tab ▾ shell). The mapper +
        // dispatcher also own the close-or-keep decision, so a submenu Enter
        // keeps the menu open.
        let chosen = ws
            .context_menu
            .as_ref()
            .and_then(|m| menu_activate_click(m, &ws.context_menu_session.pointer));
        self.reset_blink_phase(ws);
        match chosen {
            Some(click) => self.dispatch_context_menu_click(ws, click, event_loop),
            // Highlight on a non-dispatchable row (shouldn't happen —
            // nav skips them — but close rather than trap the user).
            None => ws.context_menu = None,
        }
    }

    /// Move the context menu's highlight as a list key asks
    /// ([`crate::list_keys::list_move`]): a row (wrapping), a page less one
    /// row, half a page, or the first or last row that runs. Pages stop at
    /// the ends and step off separators in the direction of travel.
    pub(super) fn move_context_menu(
        &mut self,
        ws: &mut WindowState,
        to: crate::list_keys::ListMove,
    ) {
        use crate::list_keys::ListMove;
        let next = match to {
            ListMove::Next => return self.step_context_menu_highlight(ws, 1),
            ListMove::Previous => return self.step_context_menu_highlight(ws, -1),
            ListMove::First => ws
                .context_menu
                .as_ref()
                .and_then(|m| m.items.iter().position(item_is_dispatchable)),
            ListMove::Last => ws
                .context_menu
                .as_ref()
                .and_then(|m| m.items.iter().rposition(item_is_dispatchable)),
            ListMove::PageDown | ListMove::PageUp | ListMove::HalfDown | ListMove::HalfUp => {
                let Some(((_, _), (_, panel_h))) = self.context_menu_geometry(ws) else {
                    return;
                };
                let (_, ch) = self.menu_cell(ws);
                let row_h = kettle_render::menu::row_height(ch);
                let sep_h = kettle_render::menu::SEP_H;
                ws.context_menu.as_ref().map(|m| {
                    let (_, panel_h) =
                        context_menu_content_geometry(&m.items, panel_h, row_h, sep_h);
                    let half = matches!(to, ListMove::HalfDown | ListMove::HalfUp);
                    let rows = context_menu_page_step(
                        &m.items,
                        m.scroll_offset,
                        panel_h,
                        row_h,
                        sep_h,
                        half,
                    );
                    let dir = if matches!(to, ListMove::PageDown | ListMove::HalfDown) {
                        1
                    } else {
                        -1
                    };
                    half_page_menu_target(&m.items, m.highlight, rows, dir)
                })
            }
        };
        if let Some(next) = next {
            self.set_context_menu_highlight(ws, next);
        }
    }

    /// The context menu's `vim-menu-nav` letters that are not list moves:
    /// `h` goes back (or closes) and `l` drills in or runs the row. Returns
    /// `true` when the key was consumed. Called BEFORE the mnemonic/typeahead
    /// catch-all (which eats every bare a–z) so nav letters always navigate;
    /// `assign_mnemonics` reserves the same letters (`VIM_NAV_RESERVED`) so
    /// no row ever points at a key this layer intercepts.
    pub(super) fn context_menu_vim_key(
        &mut self,
        ws: &mut WindowState,
        key: &Key,
        event_loop: &ActiveEventLoop,
    ) -> bool {
        let Key::Character(s) = key else {
            return false;
        };
        if ws.mods.alt_key() || ws.mods.super_key() || ws.mods.control_key() {
            return false;
        }
        // Case-fold so CapsLock can't kill the nav layer (letters arrive
        // uppercased).
        match s.to_ascii_lowercase().as_str() {
            "h" => {
                self.context_menu_back(ws);
                true
            }
            "l" => {
                self.context_menu_activate(ws, event_loop);
                true
            }
            _ => false,
        }
    }

    pub(super) fn context_menu_key(
        &mut self,
        ws: &mut WindowState,
        key: &Key,
        text: Option<&str>,
        event_loop: &ActiveEventLoop,
    ) {
        // Vim navigation intercepts BEFORE the mnemonic/typeahead catch-all
        // below, which would otherwise eat bare `j`/`k`/… as mnemonic or
        // typeahead input. With `vim-menu-nav = false` it is skipped.
        // Keyboard routing while the right-click context menu is open:
        // `Esc` closes (or pops a submenu), `↑/↓` and Tab/Shift+Tab step the
        // highlight (skipping separators + disabled rows), Home/End and the
        // page keys jump, `Enter`/`Space` fire the highlighted action, and
        // bare letters dispatch mnemonics / typeahead. Any other key is swallowed so a stray keypress doesn't
        // leak into the focused pane while the menu is expecting nav input.
        // Keys act at once: a submenu waiting on the pointer's dwell or aim
        // no longer does.
        ws.context_menu_session.pointer.cancel_pending();
        // ↑/↓, Home/End and the page keys move as in every Kettle list, and
        // with vim-menu-nav so do `j`/`k`, `g`/`G` and Ctrl+D/U.
        if let Some(to) = crate::list_keys::list_move(key, ws.mods, self.cfg.vim_menu_nav) {
            self.move_context_menu(ws, to);
            return;
        }
        if self.cfg.vim_menu_nav && self.context_menu_vim_key(ws, key, event_loop) {
            return;
        }
        match key {
            Key::Named(NamedKey::Escape) | Key::Named(NamedKey::ArrowLeft) => {
                self.context_menu_back(ws);
            }
            Key::Named(NamedKey::Tab) => {
                let delta = if ws.mods.shift_key() { -1 } else { 1 };
                self.step_context_menu_highlight(ws, delta);
            }
            Key::Named(NamedKey::ArrowRight) => {
                // Nothing is lit while the pointer is away, so nothing opens.
                if let Some(index) = ws
                    .context_menu
                    .as_ref()
                    .map(|menu| menu_shown_highlight(menu, &ws.context_menu_session.pointer))
                {
                    self.enter_context_submenu(ws, index);
                }
                if let Some(window) = &ws.window {
                    window.request_redraw();
                }
            }
            key if key == &Key::Named(NamedKey::Enter) || confirmation_space_key(key) => {
                self.context_menu_activate(ws, event_loop);
            }
            _ => {
                // Terminator menu UX: mnemonics + typeahead. A single A-Z
                // keystroke dispatches a row whose mnemonic char matches;
                // multi-char accumulates into `typeahead_buf` for
                // prefix-match. Buffer clears after 750ms of inactivity.
                let Some(t) = crate::modal_input::accept_text(text, ws.mods) else {
                    return;
                };
                let mut chars = t.chars();
                let Some(c) = chars.next() else { return };
                if chars.next().is_some() || !c.is_ascii_alphabetic() {
                    // Multi-char text events or non-alpha (digits,
                    // punctuation, IME composition) are ignored.
                    return;
                }
                let lower = c.to_ascii_lowercase();
                let now = std::time::Instant::now();
                // Clear stale typeahead buffer.
                if let Some(menu) = ws.context_menu.as_mut()
                    && menu
                        .typeahead_until
                        .map(|deadline| now > deadline)
                        .unwrap_or(false)
                {
                    menu.typeahead_buf.clear();
                    menu.typeahead_until = None;
                }
                // First key after a long pause: try mnemonic dispatch
                // (single-char). On a hit, dispatch the row + close
                // the menu (matches Win32 / GTK convention). On a
                // miss, accumulate into typeahead.
                // With vim-menu-nav on, the nav letters are reserved. They were
                // intercepted above and must never match a row.
                let reserved: &[char] = if self.cfg.vim_menu_nav {
                    VIM_NAV_RESERVED
                } else {
                    &[]
                };
                let mnemonic_hit = ws.context_menu.as_ref().and_then(|menu| {
                    if !menu.typeahead_buf.is_empty() {
                        return None;
                    }
                    let mn = assign_mnemonics(&menu.items, reserved);
                    mn.iter().enumerate().find_map(|(idx, slot)| {
                        slot.and_then(|(_, ch)| (ch == lower).then_some(idx))
                    })
                });
                if let Some(idx) = mnemonic_hit {
                    // Dispatch the matched row through the same
                    // shared mapper + sink as mouse clicks and Enter / Space,
                    // so a mnemonic reaches every row type (Lua / config /
                    // ▾ shell included) and the close-or-drill decision stays
                    // in one place.
                    let click = ws
                        .context_menu
                        .as_ref()
                        .and_then(|m| m.items.get(idx).and_then(|it| item_to_click(it, idx)));
                    if let Some(click) = click {
                        self.dispatch_context_menu_click(ws, click, event_loop);
                        return;
                    }
                }
                // Typeahead path: accumulate into the buffer, find
                // the first row whose label has this prefix, advance
                // highlight without dispatching.
                let next = ws.context_menu.as_mut().and_then(|menu| {
                    menu.typeahead_buf.push(lower);
                    menu.typeahead_until = Some(now + std::time::Duration::from_millis(750));
                    typeahead_match(&menu.items, &menu.typeahead_buf)
                });
                if let Some(idx) = next {
                    self.set_context_menu_highlight(ws, idx);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(count: usize) -> Vec<ContextMenuItem> {
        (0..count)
            .map(|i| ContextMenuItem::DynamicItem {
                label: format!("Row {i}"),
                action: Action::Paste,
                enabled: true,
                toggle: None,
            })
            .collect()
    }

    fn menu(items: Vec<ContextMenuItem>) -> ContextMenuState {
        ContextMenuState {
            origin: crate::app::MenuOrigin::Other,
            anchor: (0.0, 0.0),
            anchor_scale: 1.0,
            items,
            highlight: 0,
            drill_stack: Vec::new(),
            scroll_offset: 0,
            typeahead_buf: String::new(),
            typeahead_until: None,
        }
    }

    #[test]
    fn submenu_back_restores_each_scrolled_parent() {
        let mut child = rows(20);
        child[17] = ContextMenuItem::Submenu {
            label: "Nested".into(),
            items: vec![
                ContextMenuItem::Separator,
                ContextMenuItem::Item {
                    label: "Disabled",
                    action: Action::Paste,
                    enabled: false,
                },
                ContextMenuItem::Item {
                    label: "Enabled",
                    action: Action::Paste,
                    enabled: true,
                },
            ],
        };
        let mut root = rows(30);
        root[28] = ContextMenuItem::Submenu {
            label: "Preferences".into(),
            items: child,
        };
        let mut menu = menu(root);
        menu.scroll_offset = 20;
        assert!(menu.enter_submenu(28));
        assert_eq!((menu.highlight, menu.scroll_offset), (0, 0));
        menu.scroll_offset = 12;
        assert!(menu.enter_submenu(17));
        assert_eq!((menu.highlight, menu.scroll_offset), (2, 0));
        menu.typeahead_buf = "child".into();
        menu.typeahead_until = Some(std::time::Instant::now());

        assert!(menu.leave_submenu());
        assert_eq!((menu.highlight, menu.scroll_offset), (17, 12));
        assert!(menu.typeahead_buf.is_empty() && menu.typeahead_until.is_none());
        assert_eq!(
            context_menu_scroll_for_highlight(&menu.items, 12, 17, 60.0, 10.0, 2.0),
            12,
        );
        assert!(menu.leave_submenu());
        assert_eq!((menu.highlight, menu.scroll_offset), (28, 20));
        assert_eq!(
            context_menu_scroll_for_highlight(&menu.items, 20, 28, 90.0, 10.0, 2.0),
            20,
        );
        assert!(!menu.leave_submenu());
    }

    #[test]
    fn invalid_submenus_leave_the_current_level_unchanged() {
        let mut items = rows(2);
        items[1] = ContextMenuItem::Submenu {
            label: "Empty".into(),
            items: Vec::new(),
        };
        let mut menu = menu(items);
        menu.highlight = 1;
        menu.scroll_offset = 1;
        menu.typeahead_buf = "parent".into();
        for index in [0, 1, usize::MAX] {
            assert!(!menu.enter_submenu(index));
            assert_eq!(menu.items.len(), 2);
            assert_eq!((menu.highlight, menu.scroll_offset), (1, 1));
            assert_eq!(menu.typeahead_buf, "parent");
            assert!(menu.drill_stack.is_empty());
        }
    }
    #[test]
    fn scroll_strip_viewport_keeps_keyboard_selection_visible() {
        let items = rows(30);
        let (inset, content_h) = context_menu_content_geometry(&items, 200.0, 28.0, 8.0);
        assert_eq!((inset, content_h), (18.0, 164.0));
        for selected in 0..items.len() {
            let offset =
                context_menu_scroll_for_highlight(&items, 0, selected, content_h, 28.0, 8.0);
            let visible = count_rows_fitting(&items, offset, content_h, 28.0, 8.0);
            assert!((offset..offset + visible).contains(&selected));
        }
    }
}

/// What a context-menu click dispatches, such as a kettle Action (built-in
/// items) or a Lua callback index (kettle.add_menu_item entries).
/// The rows a right-click on the link `url` from pane `pane`'s output leads
/// the menu with: open it, preview it in Kettle when it is a local file a lane
/// can show from a pane still known, copy its address, then a separator.
pub(super) fn link_menu_rows(
    url: &str,
    pane: Option<u64>,
    tr: kettle_i18n::Translator,
) -> Vec<ContextMenuItem> {
    use kettle_i18n::Text as T;
    let row = |label: T, how: UrlHow| ContextMenuItem::UrlItem {
        label: tr.text(label),
        url: url.to_string(),
        how,
        pane,
    };
    let previewable = pane.is_some()
        && kettle_core::links::local_file_path(url)
            .is_some_and(|path| previewable_name(&path.to_string_lossy()));
    let mut rows = vec![row(T::MenuOpenLink, UrlHow::Open)];
    if previewable {
        rows.push(row(T::MenuPreviewInKettle, UrlHow::Preview));
    }
    rows.push(row(T::MenuCopyLink, UrlHow::Copy));
    rows.push(ContextMenuItem::Separator);
    rows
}

/// The rows of a tab's menu, for a window of `tabs` tabs. A lone tab has
/// nowhere to move and no other tabs to close.
pub(super) fn tab_menu_items(tabs: usize, tr: kettle_i18n::Translator) -> Vec<ContextMenuItem> {
    use kettle_i18n::Text as T;
    let row = |label, action, enabled| ContextMenuItem::Item {
        label: tr.text(label),
        action,
        enabled,
    };
    let others = tabs > 1;
    let mut items = vec![
        row(T::MenuRenameTab, Action::EditTabTitle, true),
        row(T::MenuDuplicateTab, Action::DuplicateTab, true),
        ContextMenuItem::Separator,
        row(T::MenuMoveTabLeft, Action::MoveTabLeft, others),
        row(T::MenuMoveTabRight, Action::MoveTabRight, others),
        ContextMenuItem::Separator,
        row(T::MenuCloseTab, Action::CloseTab, true),
    ];
    if others {
        items.push(ContextMenuItem::CloseOtherTabs {
            label: tr.text(T::MenuCloseOtherTabs),
        });
    }
    filter_disabled(items)
}

/// The tab whose segment of `bar` holds the point `(x, y)`, for a right-click
/// that opens that tab's menu.
pub(super) fn tab_menu_segment(bar: &TabBar, x: f32, y: f32) -> Option<usize> {
    if !tab_bar_pointer_region_contains(bar, x, y) {
        return None;
    }
    bar.segments
        .iter()
        .find(|segment| rect_contains(segment.rect, x, y))
        .map(|segment| segment.idx)
}

/// How a tab menu's row reaches its tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum TabMenuDispatch {
    /// Close it, asking first as its ✕ does.
    Close,
    /// Close every other tab, asking first as closing them would.
    CloseOthers,
    /// Move it this many places along the bar.
    Move(i32),
    /// Make it the active tab, then run the action.
    Activate(Action),
}

/// What a tab menu's row does once it has found its tab, or that it has not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum TabMenuStep {
    /// The tab is gone: the row does nothing.
    Gone,
    /// Close tab `idx`, asking first as its ✕ does.
    Close(usize),
    /// Close every tab but `idx`, asking first.
    CloseOthers(usize),
    /// The tab was moved, or had nowhere to go.
    Moved(bool),
    /// The tab is the active one now: run the action on it.
    Run(Action),
}

/// Find the tab holding the panes `tab` in `mux`, wherever it has moved
/// since the menu opened, and do the row's part on it: move it, or make it
/// the active tab for an action that shows it. A tab whose panes have all
/// gone is gone, and the row leaves every other tab alone.
pub(super) fn step_tab_menu_row(
    mux: &mut Mux,
    tab: &[u64],
    dispatch: TabMenuDispatch,
) -> TabMenuStep {
    let Some(idx) = mux.tab_index_of_any_pane(tab) else {
        return TabMenuStep::Gone;
    };
    match dispatch {
        TabMenuDispatch::Close => TabMenuStep::Close(idx),
        TabMenuDispatch::CloseOthers => TabMenuStep::CloseOthers(idx),
        TabMenuDispatch::Move(delta) => TabMenuStep::Moved(mux.nudge_tab(idx, delta)),
        TabMenuDispatch::Activate(action) => {
            if idx != mux.active {
                mux.active = idx;
                mux.touch_active_tab_seen();
            }
            TabMenuStep::Run(action)
        }
    }
}

/// Go back one menu level. True if the parent menu stays open.
pub(super) fn step_context_menu_back(ws: &mut WindowState) -> bool {
    ws.context_menu_session.pointer.cancel_pending();
    if ws
        .context_menu
        .as_mut()
        .is_some_and(ContextMenuState::leave_submenu)
    {
        return true;
    }
    ws.context_menu = None;
    false
}

/// Close a tab's menu once its tab is gone, as when its last shell exits,
/// so the popup does not stay up with rows that act on nothing. True when it
/// closed one.
pub(super) fn dismiss_orphaned_tab_menu(ws: &mut WindowState) -> bool {
    let orphaned = ws.context_menu.is_some()
        && ws
            .context_menu_session
            .tab
            .as_deref()
            .is_some_and(|tab| ws.mux.tab_index_of_any_pane(tab).is_none());
    if orphaned {
        ws.context_menu = None;
        ws.context_menu_session.tab = None;
        ws.accessibility_pending = true;
    }
    orphaned
}

/// How a tab's menu runs `action` on its tab; `None` for an action that is
/// not one of its rows.
pub(super) fn tab_menu_dispatch(action: &Action) -> Option<TabMenuDispatch> {
    match action {
        Action::CloseTab => Some(TabMenuDispatch::Close),
        Action::MoveTabLeft => Some(TabMenuDispatch::Move(-1)),
        Action::MoveTabRight => Some(TabMenuDispatch::Move(1)),
        Action::EditTabTitle | Action::DuplicateTab => {
            Some(TabMenuDispatch::Activate(action.clone()))
        }
        _ => None,
    }
}

/// What a link row of the context menu does with its address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UrlHow {
    Open,
    Copy,
    /// Preview the local file it names in the pane's lane.
    Preview,
}

#[derive(Clone)]
pub(super) enum ContextMenuClick {
    ParentRow {
        depth: usize,
        index: usize,
    },
    Action(Action),
    Preview {
        target: PreviewMenuTarget,
        action: PreviewMenuAction,
    },
    /// A media row: what it does, and to which shelf item.
    Media {
        target: MediaTarget,
        action: MediaMenuAction,
    },
    LuaMenuItem(usize),
    /// Terminator parity (`custom_commands.py`): a
    /// `menu-item = LABEL = CMD` config entry. Dispatch writes
    /// `CMD\n` to the focused pane's PTY.
    ConfigCommand(String),
    /// Reopen a detected session in a fresh local pane.
    ReconnectRemote(Option<kettle_remote::SessionCommand>),
    /// Profile picked from the right-click "Profile ▸" submenu.
    /// Dispatch sets `App::config_path` via the profile-path
    /// resolution helper and calls `reload_config`.
    SetProfile(String),
    MoveTabToWindow {
        window: u64,
        panes: Arc<[u64]>,
    },
    /// A tab's menu's Close Other Tabs, on the tab the menu was opened on.
    CloseOtherTabs,
    /// Drill into a `Submenu` row by index. The click handler pushes
    /// the current items onto `drill_stack` + replaces them
    /// with the submenu's items.
    DrillIntoSubmenu(usize),
    /// Open a new tab running an explicit argv (a shell picked from
    /// the new-tab `▾` dropdown). Dispatch calls `Mux::new_tab_with` with the
    /// focused tab's current working directory.
    NewTabWithArgv(Vec<String>),
    /// Terminator parity (terminal_popup_menu.py "Open link" /
    /// "Copy address"): a click on one of the URL-aware leading rows.
    /// `how` says what the row does with the address: open it through the
    /// `open_url` chain (Lua handler → custom_url_handler → system open,
    /// `is_safe_url`-guarded), copy it, or preview the local file it names
    /// in the pane's lane.
    Url {
        url: String,
        how: UrlHow,
        /// The pane whose output held the link; `None` for Kettle's own
        /// links (About).
        pane: Option<u64>,
    },
}

/// The hint of a row that opens a submenu. Screen readers get the row's
/// popup state instead of this sign.
pub(super) const SUBMENU_SIGN: &str = "▸";

/// One entry in the right-click context menu. `Separator` rows render
/// as a thin divider in the menu and are skipped during keyboard nav
/// and click dispatch; `Item` rows carry the action to fire.
#[derive(Clone)]
pub(super) enum ContextMenuItem {
    Item {
        label: &'static str,
        action: Action,
        enabled: bool,
    },
    /// Like `Item` but with an owned `String` label, so dynamic state
    /// markers (radio `● / ○`, check `✓ /  `) can be baked into the
    /// label at build time without leaking memory via `Box::leak`.
    /// Same dispatch surface as `Item` (typed `Action`).
    DynamicItem {
        label: String,
        action: Action,
        enabled: bool,
        /// A check box or radio row's state, which the label's leading
        /// marker paints. `None` for a row that toggles nothing.
        toggle: Option<kettle_render::MenuToggle>,
    },
    Separator,
    /// Terminator plugin parity:
    /// menu item supplied by a Lua plugin via `kettle.add_menu_item(
    /// label, callback)`. Dispatch invokes the registered Lua
    /// callback (looked up by `lua_idx` in the kettle_menu_items
    /// table) instead of an Action.
    LuaItem {
        label: String,
        lua_idx: usize,
    },
    /// Terminator parity (`custom_commands.py`): user-
    /// defined menu entry from a config-file `menu-item = LABEL =
    /// CMD` line. Dispatch writes `command + "\n"` to the focused
    /// PTY. Simpler than `LuaItem` — no callback, just literal
    /// text. Use this for "Run `clear`" / "Open `~/.bashrc` in
    /// `$EDITOR`" / etc.
    ConfigItem {
        label: String,
        command: String,
    },
    ReconnectItem {
        label: String,
        // None keeps an unreadable-environment action available to explain
        // the refusal through the existing split-failure notice.
        command: Option<kettle_remote::SessionCommand>,
    },
    /// A submenu row carries a nested item list; activation replaces the visible
    /// menu level.
    Submenu {
        label: String,
        // Consumed by the drill-in dispatch
        // (`ContextMenuClick::DrillIntoSubmenu`), which pushes the
        // parent items onto `drill_stack` and replaces them with
        // these.
        items: Vec<ContextMenuItem>,
    },
    WindowChoice {
        label: String,
        window: u64,
        panes: Arc<[u64]>,
    },
    /// A profile-choice leaf row used inside a
    /// `Submenu { label: "Profile", … }`. Clicking dispatches
    /// `ContextMenuClick::SetProfile(profile)` which switches the
    /// active profile (`App::config_path` + reload_config).
    ProfileChoice {
        label: String,
        profile: String,
    },
    /// A shell-choice leaf in the new-tab `▾` dropdown. Clicking
    /// dispatches `ContextMenuClick::NewTabWithArgv(argv)` to open a tab
    /// running that shell.
    NewTabShell {
        label: String,
        argv: Vec<String>,
    },
    /// Terminator parity (terminal_popup_menu.py "Open link" /
    /// "Copy address"): URL-aware leading rows, present only when the
    /// right-click landed on a detected hyperlink. The URL is captured at
    /// menu-open time so a subsequent output scroll can't retarget the click.
    /// Clicking dispatches `ContextMenuClick::Url { url, how }`.
    UrlItem {
        label: &'static str,
        url: String,
        how: UrlHow,
        /// The pane whose output held the link, captured with it.
        pane: Option<u64>,
    },
    /// A row of an inline card's menu: open its item in Kettle, or a copy of
    /// it in the permitted image viewer. The card and its item, with the
    /// item's generation, are captured when the menu opens.
    Media {
        label: &'static str,
        target: MediaTarget,
        action: MediaMenuAction,
    },
    /// Actions bound to the preview that opened the menu.
    Preview {
        label: &'static str,
        target: PreviewMenuTarget,
        action: PreviewMenuAction,
    },
    /// A tab's menu's Close Other Tabs, which no action runs: it closes every
    /// other tab of the window, asking first as closing them would.
    CloseOtherTabs {
        label: &'static str,
    },
    /// A static, non-dispatchable information line
    /// (the Shift hint or About panel's version/update rows). Survives
    /// `filter_disabled`, claims no mnemonic, and maps to no click.
    Info {
        label: String,
        /// Paint instructions with the same contrast as shortcut labels.
        secondary: bool,
        /// This line goes on with the sentence of the Info line above it,
        /// one the menu wrapped to its width. Assistive technology reads the
        /// whole sentence as that first line, and skips this one.
        continued: bool,
    },
}

impl ContextMenuItem {
    /// A static information line of its own.
    pub(super) fn info(label: impl Into<String>) -> Self {
        Self::Info {
            label: label.into(),
            secondary: false,
            continued: false,
        }
    }
}

/// The card a media menu row acts on, and the shelf item it showed when the
/// menu opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct MediaTarget {
    pub(super) pane: u64,
    pub(super) nonce: kettle_core::InlineNonce,
    pub(super) item: u64,
    pub(super) generation: u64,
}

/// What a media menu row does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MediaMenuAction {
    /// Open the item in Kettle's viewer.
    View,
    /// Open a copy of it in the permitted image viewer, or of a video in
    /// the permitted video player.
    OpenOutside(crate::media::Outside),
}

/// Replacements and mode changes invalidate this menu's actions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PreviewMenuTarget {
    pub(super) pane: u64,
    pub(super) item: u64,
    pub(super) generation: u64,
    pub(super) mode: kettle_render::MediaLaneMode,
}

impl PreviewMenuTarget {
    pub(super) fn matches(
        self,
        item: &crate::media::ShelfItem,
        panel: &crate::window_state::PreviewPanel,
    ) -> bool {
        panel.item == self.item
            && item.id == self.item
            && item.generation == self.generation
            && lane_mode(item, panel) == self.mode
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PreviewMenuAction {
    Copy(kettle_render::MediaLaneMode),
    Control(kettle_render::MediaLaneHit),
    Expanded(bool),
    Play(kettle_render::MediaLanePlay),
    Sound(kettle_render::MediaLaneSound),
    OpenOutside(crate::media::Outside),
}

/// UI-side context-menu state (Terminator / GNOME / iTerm2 parity).
/// Anchor is the post-clamp panel top-left; rows mirror the renderer's
/// `ContextMenu` slice but carry the live `Action` for dispatch.
pub(crate) struct ContextMenuState {
    pub(crate) origin: MenuOrigin,
    pub(super) anchor: (f32, f32),
    /// DPI scale at which `anchor` was captured. Anchors are physical pixels;
    /// rescale them across monitor transitions before clamping so the menu
    /// keeps the same logical relationship to the pointer.
    pub(super) anchor_scale: f64,
    pub(super) items: Vec<ContextMenuItem>,
    /// Selected dispatchable row; never a separator or disabled row.
    pub(super) highlight: usize,
    /// Parent levels, including the selected submenu and scroll position.
    pub(super) drill_stack: Vec<ContextMenuLevel>,
    /// First visible item in a height-clamped menu.
    pub(super) scroll_offset: usize,
    /// Pending keyboard prefix, cleared after 750ms of inactivity.
    pub(super) typeahead_buf: String,
    /// Deadline after which `typeahead_buf` is cleared
    /// on the next key. `None` when the buffer is empty.
    pub(super) typeahead_until: Option<std::time::Instant>,
}

pub(super) struct ContextMenuLevel {
    pub(super) anchor: (f32, f32),
    pub(super) anchor_scale: f64,
    pub(super) items: Vec<ContextMenuItem>,
    pub(super) highlight: usize,
    pub(super) scroll_offset: usize,
}

/// Letters the menu's vim navigation layer (`vim-menu-nav`) consumes
/// (`g`/`G` first/last, `h` back, `j`/`k` move, `l` activate). While the
/// setting is on, `assign_mnemonics` must not hand any of these to a row.
/// The nav layer intercepts them before mnemonic dispatch, so a row keyed on
/// one would silently lose its hotkey.
pub(super) const VIM_NAV_RESERVED: &[char] = &['g', 'h', 'j', 'k', 'l'];

/// Display-column budget for one context-menu item, kept in lockstep with the
/// row constructed by `context_menu_overlay` and the renderer's
/// `menu_row_chars`. Centralizing this prevents the initial anchor clamp,
/// resize/DPI reclamp, hit testing, ellipsis, and draw width from disagreeing.
pub(super) fn context_menu_item_columns(item: &ContextMenuItem, hint: &str) -> usize {
    let (label, suffix, shows_hint): (&str, &str, bool) = match item {
        ContextMenuItem::Item { label, .. } => (label, "", true),
        ContextMenuItem::DynamicItem { label, .. } => (label, "", true),
        ContextMenuItem::LuaItem { label, .. } => (label, "", false),
        ContextMenuItem::ConfigItem { label, .. }
        | ContextMenuItem::ReconnectItem { label, .. } => (label, "", false),
        ContextMenuItem::Submenu { label, .. } => (label, "", true),
        ContextMenuItem::ProfileChoice { label, .. }
        | ContextMenuItem::WindowChoice { label, .. } => (label, "", false),
        ContextMenuItem::NewTabShell { label, .. } => (label, "", true),
        ContextMenuItem::UrlItem { label, .. } => (label, "", false),
        ContextMenuItem::Media { label, .. } | ContextMenuItem::Preview { label, .. } => {
            (label, "", false)
        }
        ContextMenuItem::Info { label, .. } => (label, "", false),
        ContextMenuItem::CloseOtherTabs { label } => (label, "", false),
        ContextMenuItem::Separator => return 0,
    };
    label.width()
        + suffix.width()
        + if shows_hint && !hint.is_empty() {
            hint.width() + 2
        } else {
            0
        }
}

/// Compute mnemonics for the context-menu rows. For each row, returns
/// `Some((byte_index, char))` where `char` is the first lowercase A-Z
/// letter in the label that hasn't already been claimed by an earlier row,
/// or `None` for rows without any A-Z (separators, choice rows with no
/// label letters, etc.).
///
/// First-letter is the canonical priority (matches GTK / Win32);
/// fall through to subsequent letters only if the first letter is
/// already taken by an earlier row. Pure so the collision rules
/// are unit-tested without spinning up App.
pub(super) fn assign_mnemonics(
    items: &[ContextMenuItem],
    reserved: &[char],
) -> Vec<Option<(usize, char)>> {
    let labels: Vec<&str> = items
        .iter()
        .map(|it| match it {
            ContextMenuItem::Item { label, .. } => *label,
            ContextMenuItem::DynamicItem { label, .. } => label.as_str(),
            ContextMenuItem::LuaItem { label, .. } => label.as_str(),
            ContextMenuItem::ConfigItem { label, .. }
            | ContextMenuItem::ReconnectItem { label, .. } => label.as_str(),
            ContextMenuItem::Submenu { label, .. } => label.as_str(),
            ContextMenuItem::ProfileChoice { label, .. }
            | ContextMenuItem::WindowChoice { label, .. } => label.as_str(),
            ContextMenuItem::NewTabShell { label, .. } => label.as_str(),
            ContextMenuItem::UrlItem { label, .. } => *label,
            ContextMenuItem::Media { label, .. } | ContextMenuItem::Preview { label, .. } => *label,
            // Info rows are non-dispatchable — no mnemonic to claim.
            ContextMenuItem::CloseOtherTabs { label } => label,
            ContextMenuItem::Info { .. } => "",
            ContextMenuItem::Separator => "",
        })
        .collect();
    let mut claimed: std::collections::HashSet<char> = std::collections::HashSet::new();
    let mut out: Vec<Option<(usize, char)>> = vec![None; labels.len()];
    // Two rounds. The stable core rows claim their letters first, then the
    // context-dependent UrlItem rows (present only when the right-click landed
    // on a link) claim from what's left. Otherwise "Open Link" / "Copy Link
    // Address", which lead the menu, would take 'o'/'c' and silently remap
    // muscle-memory mnemonics ('p' would fire Copy instead of Paste).
    let round = |items: &[ContextMenuItem], idx: usize| -> usize {
        usize::from(matches!(
            items[idx],
            ContextMenuItem::UrlItem { .. }
                | ContextMenuItem::Media { .. }
                | ContextMenuItem::Preview { .. }
        ))
    };
    for pass in 0..2 {
        for (i, label) in labels.iter().enumerate() {
            if round(items, i) != pass {
                continue;
            }
            let mut chosen: Option<(usize, char)> = None;
            for (bi, c) in label.char_indices() {
                if !c.is_ascii_alphabetic() {
                    continue;
                }
                let low = c.to_ascii_lowercase();
                // Letters owned by vim-menu-nav are never assignable.
                if reserved.contains(&low) {
                    continue;
                }
                if !claimed.contains(&low) {
                    claimed.insert(low);
                    chosen = Some((bi, low));
                    break;
                }
            }
            out[i] = chosen;
        }
    }
    out
}

/// Match the user's typeahead buffer to a row by
/// case-insensitive prefix on the label. Returns the first
/// dispatchable row whose label (lowercased) starts with `buf`
/// (also lowercased). Separators/empty labels are skipped.
pub(super) fn typeahead_match(items: &[ContextMenuItem], buf: &str) -> Option<usize> {
    if buf.is_empty() {
        return None;
    }
    let needle = buf.to_ascii_lowercase();
    items.iter().position(|it| match it {
        ContextMenuItem::Item {
            label,
            enabled: true,
            ..
        } => label.to_ascii_lowercase().starts_with(&needle),
        ContextMenuItem::DynamicItem {
            label,
            enabled: true,
            ..
        } => label.to_ascii_lowercase().starts_with(&needle),
        ContextMenuItem::LuaItem { label, .. }
        | ContextMenuItem::ConfigItem { label, .. }
        | ContextMenuItem::ReconnectItem { label, .. }
        | ContextMenuItem::Submenu { label, .. }
        | ContextMenuItem::WindowChoice { label, .. }
        | ContextMenuItem::ProfileChoice { label, .. }
        | ContextMenuItem::NewTabShell { label, .. } => {
            label.to_ascii_lowercase().starts_with(&needle)
        }
        ContextMenuItem::UrlItem { label, .. }
        | ContextMenuItem::Media { label, .. }
        | ContextMenuItem::Preview { label, .. }
        | ContextMenuItem::CloseOtherTabs { label } => {
            label.to_ascii_lowercase().starts_with(&needle)
        }
        // Info rows aren't dispatchable, so typeahead skips them.
        _ => false,
    })
}

pub(super) fn context_menu_content_geometry(
    items: &[ContextMenuItem],
    panel_h: f32,
    row_h: f32,
    sep_h: f32,
) -> (f32, f32) {
    let natural_h = items
        .iter()
        .map(|item| context_menu_item_height(item, row_h, sep_h))
        .sum();
    kettle_render::menu::scroll_content(natural_h, panel_h, row_h)
}

/// How many context-menu rows starting at
/// `start` fit within `panel_h` pixels. Separators take `sep_h`,
/// every other row takes `row_h`. Used by `step_context_menu_highlight`
/// and `scroll_context_menu` to keep `scroll_offset` honest when the
/// panel is height-clamped by `context_menu_geometry`. Pure so the
/// arithmetic is drift-guarded without standing up the App.
pub(super) fn count_rows_fitting(
    items: &[ContextMenuItem],
    start: usize,
    panel_h: f32,
    row_h: f32,
    sep_h: f32,
) -> usize {
    let mut used = 0.0_f32;
    let mut count = 0;
    for it in items.iter().skip(start) {
        let h = context_menu_item_height(it, row_h, sep_h);
        if used + h > panel_h {
            break;
        }
        used += h;
        count += 1;
    }
    count
}

pub(super) fn context_menu_page_step(
    items: &[ContextMenuItem],
    offset: usize,
    panel_h: f32,
    row_h: f32,
    sep_h: f32,
    half: bool,
) -> usize {
    // Separators are shorter than items, so the visible count can change
    // as the menu scrolls. Use the first page for both half-page directions.
    let start = if half { 0 } else { offset };
    let visible = count_rows_fitting(items, start, panel_h, row_h, sep_h);
    let (page, half_page) = crate::list_keys::page_rows(visible);
    if half { half_page } else { page }
}

fn context_menu_item_height(item: &ContextMenuItem, row_h: f32, sep_h: f32) -> f32 {
    if matches!(item, ContextMenuItem::Separator) {
        sep_h
    } else {
        row_h
    }
}

/// Earliest suffix that fits through the final row. Scrolling past it would
/// leave avoidable blank space below the menu. This is O(items) even for the
/// 512-entry theme submenu.
pub(super) fn context_menu_max_scroll_offset(
    items: &[ContextMenuItem],
    panel_h: f32,
    row_h: f32,
    sep_h: f32,
) -> usize {
    if items.is_empty() {
        return 0;
    }
    let mut suffix_height = 0.0;
    let mut max_offset = items.len() - 1;
    for candidate in (0..items.len()).rev() {
        let next = suffix_height + context_menu_item_height(&items[candidate], row_h, sep_h);
        if next > panel_h {
            break;
        }
        suffix_height = next;
        max_offset = candidate;
    }
    max_offset
}

pub(super) fn context_menu_scroll_for_highlight(
    items: &[ContextMenuItem],
    current_offset: usize,
    highlight: usize,
    panel_h: f32,
    row_h: f32,
    sep_h: f32,
) -> usize {
    if items.is_empty() {
        return 0;
    }
    let highlight = highlight.min(items.len() - 1);
    let max_offset = context_menu_max_scroll_offset(items, panel_h, row_h, sep_h);
    let mut offset = current_offset.min(max_offset);
    let visible = count_rows_fitting(items, offset, panel_h, row_h, sep_h);
    if highlight < offset {
        offset = highlight;
    } else if highlight >= offset.saturating_add(visible) {
        // Pull back until the highlight is the last fully visible row. This
        // keeps Enter bound to a visible choice after a window/DPI shrink.
        let mut used = 0.0;
        offset = highlight;
        for candidate in (0..=highlight).rev() {
            let next = used + context_menu_item_height(&items[candidate], row_h, sep_h);
            if next > panel_h {
                break;
            }
            used = next;
            offset = candidate;
        }
    }
    offset.min(max_offset)
}

pub(super) fn ellipsize_menu_label(label: &str, max_columns: usize) -> String {
    use unicode_segmentation::UnicodeSegmentation as _;

    if label.width() <= max_columns {
        return label.to_string();
    }
    if max_columns == 0 {
        return String::new();
    }
    if max_columns == 1 {
        return "…".to_string();
    }
    let content_columns = max_columns - 1;
    let mut used: usize = 0;
    let mut output = String::new();
    for grapheme in label.graphemes(true) {
        let width = grapheme.width();
        if used.saturating_add(width) > content_columns {
            break;
        }
        output.push_str(grapheme);
        used += width;
    }
    output.push('…');
    output
}

/// Drop disabled rows from the context menu and collapse the separators
/// they would orphan. Hiding them instead of greying them out matches
/// Terminator / GNOME Terminal, which show only what you can click.
///
/// Three passes:
///   1. drop any disabled `Item` or `DynamicItem`. Other variants (LuaItem,
///      ConfigItem, Submenu, Theme/ProfileChoice, Separator) stay.
///   2. collapse runs of `Separator` to a single one.
///   3. trim leading + trailing separators (orphaned by step 1).
///
/// Pure so the contract is unit-tested without spinning up App.
pub(super) fn filter_disabled(items: Vec<ContextMenuItem>) -> Vec<ContextMenuItem> {
    // Step 1: drop disabled Items.
    let kept: Vec<ContextMenuItem> = items
        .into_iter()
        .filter_map(|item| match item {
            ContextMenuItem::Submenu { label, items } => {
                let items = filter_disabled(items);
                (!items.is_empty()).then_some(ContextMenuItem::Submenu { label, items })
            }
            item => Some(item),
        })
        .filter(|it| {
            // Copy stays, greyed, while nothing is selected: the menu then
            // shows where copying lives, as native menus do.
            matches!(
                it,
                ContextMenuItem::Item {
                    action: Action::Copy,
                    ..
                }
            ) || !matches!(
                it,
                ContextMenuItem::Item { enabled: false, .. }
                    | ContextMenuItem::DynamicItem { enabled: false, .. }
            )
        })
        .collect();
    // Step 2: collapse separator runs. Walk linearly; only push a
    // Separator when the previous pushed item wasn't already one.
    let mut collapsed: Vec<ContextMenuItem> = Vec::with_capacity(kept.len());
    let mut last_was_sep = true; // pretend the "before-start" was a sep so leading sep gets dropped
    for it in kept {
        let is_sep = matches!(it, ContextMenuItem::Separator);
        if is_sep && last_was_sep {
            continue;
        }
        last_was_sep = is_sep;
        collapsed.push(it);
    }
    // Step 3: trim a trailing separator (orphan).
    if let Some(ContextMenuItem::Separator) = collapsed.last() {
        collapsed.pop();
    }
    collapsed
}

/// Terminator menu UX, hover-to-highlight. Walk the
/// vertical pixel layout of a context-menu's rows and return the
/// row index containing `cursor_y`, or `None` if the cursor landed
/// on a separator (visual gap) or beyond the last row. Pure so the
/// arithmetic + the separator-skip contract is unit-tested without
/// standing up an App + a winit window. A `true` item flags a separator (uses
/// `sep_h` instead of `row_h`). Accepting an iterator lets the live pointer path
/// project item kinds without allocating a temporary vector.
pub(crate) fn find_menu_row_y(
    cursor_y: f32,
    anchor_y: f32,
    panel_h: f32,
    row_h: f32,
    sep_h: f32,
    kinds: impl IntoIterator<Item = bool>,
) -> Option<usize> {
    let mut row_y = anchor_y;
    let panel_bottom = anchor_y + panel_h.max(0.0);
    for (idx, is_sep) in kinds.into_iter().enumerate() {
        let h = if is_sep { sep_h } else { row_h };
        // The renderer draws only complete rows. A clamped panel can leave a
        // short blank strip at the bottom; never dispatch the next invisible
        // row through that strip.
        if row_y + h > panel_bottom {
            break;
        }
        if cursor_y >= row_y && cursor_y < row_y + h {
            return if is_sep { None } else { Some(idx) };
        }
        row_y += h;
    }
    None
}

/// The `vim-menu-nav` `Ctrl+d`/`Ctrl+u` half-page target. Moves
/// `current` by `rows` items in `dir` (no wrap — vim half-page semantics
/// clamp at the ends), then snaps to the nearest dispatchable row in the
/// direction of travel (falling back to the other direction so a
/// trailing separator can't strand the highlight). Pure so the
/// clamp+snap math is unit-testable without App state.
pub(super) fn half_page_menu_target(
    items: &[ContextMenuItem],
    current: usize,
    rows: usize,
    dir: isize,
) -> usize {
    if items.is_empty() {
        return current;
    }
    let n = items.len() as isize;
    let step = rows.max(1) as isize;
    let raw = (current as isize + dir * step).clamp(0, n - 1) as usize;
    let scan_down = |from: usize| (from..items.len()).find(|&i| item_is_dispatchable(&items[i]));
    let scan_up = |from: usize| (0..=from).rev().find(|&i| item_is_dispatchable(&items[i]));
    let snapped = if dir > 0 {
        scan_down(raw).or_else(|| scan_up(raw))
    } else {
        scan_up(raw).or_else(|| scan_down(raw))
    };
    snapped.unwrap_or(current)
}

/// Whether keyboard nav can land on `item` and Enter / click can dispatch it.
pub(super) fn item_is_dispatchable(item: &ContextMenuItem) -> bool {
    matches!(
        item,
        ContextMenuItem::Item { enabled: true, .. }
            | ContextMenuItem::DynamicItem { enabled: true, .. }
            | ContextMenuItem::LuaItem { .. }
            | ContextMenuItem::ConfigItem { .. }
            | ContextMenuItem::ReconnectItem { .. }
            // Submenu rows are dispatchable for keyboard
            // nav (↑↓ lands on them); click / Enter drills in.
            | ContextMenuItem::Submenu { .. }
            // Profile choice leaves are the *contents* of a drilled-in
            // Profile ▸ submenu. Without them, keyboard nav inside that
            // submenu could not land on any row or pick a profile.
            | ContextMenuItem::WindowChoice { .. }
            | ContextMenuItem::ProfileChoice { .. }
            // New-tab ▾ shell choices are always clickable + keyboard-
            // navigable.
            | ContextMenuItem::NewTabShell { .. }
            // The URL-aware "Open Link" / "Copy Link Address" rows.
            | ContextMenuItem::UrlItem { .. }
            // A card's or the viewer's media rows.
            | ContextMenuItem::Media { .. }
            | ContextMenuItem::CloseOtherTabs { .. }
            | ContextMenuItem::Preview { .. } // ContextMenuItem::Info is deliberately absent: a static info line
                                              // (About panel) is not highlightable or clickable.
    )
}

/// Map a context-menu row at position `idx` (within the current level)
/// to the click it dispatches. Shared by the mouse hit-test
/// ([`App::context_menu_click_action`]) and the keyboard Enter / Space and
/// mnemonic paths so every dispatchable row type (submenu, Lua,
/// config-command, theme/profile choice, new-tab shell) is reachable
/// identically from mouse and keyboard. One mapper keeps the three input
/// paths from drifting apart.
pub(super) fn item_to_click(item: &ContextMenuItem, idx: usize) -> Option<ContextMenuClick> {
    match item {
        ContextMenuItem::Item {
            action,
            enabled: true,
            ..
        }
        | ContextMenuItem::DynamicItem {
            action,
            enabled: true,
            ..
        } => Some(ContextMenuClick::Action(action.clone())),
        ContextMenuItem::LuaItem { lua_idx, .. } => Some(ContextMenuClick::LuaMenuItem(*lua_idx)),
        ContextMenuItem::ConfigItem { command, .. } => {
            Some(ContextMenuClick::ConfigCommand(command.clone()))
        }
        ContextMenuItem::ReconnectItem { command, .. } => {
            Some(ContextMenuClick::ReconnectRemote(command.clone()))
        }
        ContextMenuItem::Submenu { .. } => Some(ContextMenuClick::DrillIntoSubmenu(idx)),
        ContextMenuItem::WindowChoice { window, panes, .. } => {
            Some(ContextMenuClick::MoveTabToWindow {
                window: *window,
                panes: Arc::clone(panes),
            })
        }
        ContextMenuItem::ProfileChoice { profile, .. } => {
            Some(ContextMenuClick::SetProfile(profile.clone()))
        }
        ContextMenuItem::NewTabShell { argv, .. } => {
            Some(ContextMenuClick::NewTabWithArgv(argv.clone()))
        }
        ContextMenuItem::UrlItem { url, how, pane, .. } => Some(ContextMenuClick::Url {
            url: url.clone(),
            how: *how,
            pane: *pane,
        }),
        ContextMenuItem::Media { target, action, .. } => Some(ContextMenuClick::Media {
            target: *target,
            action: *action,
        }),
        ContextMenuItem::Preview { target, action, .. } => Some(ContextMenuClick::Preview {
            target: *target,
            action: *action,
        }),
        ContextMenuItem::CloseOtherTabs { .. } => Some(ContextMenuClick::CloseOtherTabs),
        ContextMenuItem::Item { enabled: false, .. }
        | ContextMenuItem::DynamicItem { enabled: false, .. }
        | ContextMenuItem::Info { .. }
        | ContextMenuItem::Separator => None,
    }
}

/// Pure: walk the menu item list to find the next enabled, non-
/// separator row index, given a `delta` (±1) and a wrap-around at the
/// list ends. Used by both `↑` and `↓` keyboard nav. Returns `current`
/// unchanged if no enabled rows exist at all (defensive; the menu
/// shouldn't have been opened with zero actionable rows).
pub(super) fn next_context_menu_highlight(
    items: &[ContextMenuItem],
    current: usize,
    delta: isize,
) -> usize {
    if items.is_empty() {
        return current;
    }
    let len = items.len() as isize;
    let step = if delta >= 0 { 1 } else { -1 };
    let mut i = current as isize;
    for _ in 0..len {
        i = (i + step).rem_euclid(len);
        if item_is_dispatchable(&items[i as usize]) {
            return i as usize;
        }
    }
    current
}

/// Pure: clamp the requested panel anchor so the panel of size
/// `(panel_w, panel_h)` stays fully inside a surface of size
/// `(surface_w, surface_h)`. A 4-px screen-edge margin so the panel
/// reads as floating rather than glued to the edge. Right-click near
/// the bottom-right corner therefore flips the menu up-and-left
/// instead of rendering off-screen.
pub(super) fn clamp_context_menu_anchor(
    (req_x, req_y): (f32, f32),
    (panel_w, panel_h): (f32, f32),
    (surface_w, surface_h): (f32, f32),
) -> (f32, f32) {
    let margin = 4.0_f32;
    let max_x = (surface_w - panel_w - margin).max(margin);
    let max_y = (surface_h - panel_h - margin).max(margin);
    let x = req_x.clamp(margin, max_x);
    let y = req_y.clamp(margin, max_y);
    (x, y)
}

/// The tallest a menu's panel is drawn on a surface `surface_h` tall: room to
/// breathe above and below, but never less than one complete row.
pub(super) fn context_menu_height_limit(surface_h: f32, row_h: f32) -> f32 {
    (surface_h - kettle_render::menu::PANEL_BREATHING)
        .max(row_h)
        .min((surface_h - 8.0).max(1.0))
}

pub(super) fn clamp_context_menu_panel(
    (panel_w, panel_h): (f32, f32),
    (surface_w, surface_h): (f32, f32),
) -> (f32, f32) {
    let available_w = (surface_w - 8.0).max(1.0);
    let available_h = (surface_h - 8.0).max(1.0);
    (panel_w.min(available_w), panel_h.min(available_h))
}

pub(super) fn context_menu_surface_can_fit_row(
    (surface_w, surface_h): (f32, f32),
    (cell_w, cell_h): (f32, f32),
) -> bool {
    surface_w.is_finite()
        && surface_h.is_finite()
        && cell_w.is_finite()
        && cell_h.is_finite()
        && surface_w >= 8.0 + kettle_render::menu::H_PAD + cell_w.max(1.0)
        && surface_h >= 8.0 + cell_h.max(1.0) + kettle_render::menu::ROW_PAD
}

pub(super) fn fit_context_menu_row(row: &mut ContextMenuRow, max_columns: usize) {
    if row.separator {
        return;
    }
    // Decorative swatches give way first, so a narrow panel shows the same
    // label and hint as a row without them.
    if row.swatches.is_some() && kettle_render::menu_row_chars(row) > max_columns {
        row.swatches = None;
    }
    let columns = menu_label_columns(&mut row.hint, max_columns, 1);
    let fitted = ellipsize_menu_label(&row.label, columns);
    if fitted != row.label {
        let kept = fitted.chars().count().saturating_sub(1);
        if let Some(ranges) = &mut row.matched_chars {
            ranges.retain_mut(|range| {
                range.end = range.end.min(kept);
                range.start < range.end
            });
        }
    }
    row.label = fitted;
}

pub(super) fn menu_label_columns(hint: &mut String, columns: usize, minimum: usize) -> usize {
    if hint.is_empty() {
        return columns;
    }
    let available = columns.saturating_sub(hint.width() + 2);
    if available < minimum {
        hint.clear();
        return columns;
    }
    available
}

pub(super) fn scale_context_menu_anchor(
    (x, y): (f32, f32),
    previous_scale: f64,
    current_scale: f64,
) -> (f32, f32) {
    if !previous_scale.is_finite()
        || previous_scale <= 0.0
        || !current_scale.is_finite()
        || current_scale <= 0.0
    {
        return (x, y);
    }
    let ratio = (current_scale / previous_scale) as f32;
    (x * ratio, y * ratio)
}

#[derive(Default)]
pub(super) struct PendingShellAction(Option<(u64, usize)>);

impl PendingShellAction {
    pub(super) fn request(
        &mut self,
        window: u64,
        index: usize,
        shells: Option<&[kettle_core::term::ShellChoice]>,
    ) -> Option<Vec<String>> {
        match shells {
            Some(shells) => {
                self.0 = None;
                shells.get(index).map(|(_, argv)| argv.clone())
            }
            None => {
                self.0 = Some((window, index));
                None
            }
        }
    }

    pub(super) fn complete(
        &mut self,
        shells: &[kettle_core::term::ShellChoice],
    ) -> Option<(u64, Vec<String>)> {
        let (window, index) = self.0.take()?;
        shells.get(index).map(|(_, argv)| (window, argv.clone()))
    }
}

/// Whether the terminal menu opening now leads with the Shift hint: Shift
/// opened it (`offer_copied`; a menu opened from the keyboard never has it)
/// inside the focused pane, whose program has the mouse, so a plain
/// right-click would have gone to the program. With `putty-paste-style` on,
/// Shift+right-click pastes rather than opening the menu, so the hint's
/// advice would be wrong and no menu leads with it, however it was opened.
pub(super) fn shift_menu_hint_due(
    ws: &WindowState,
    offer_copied: bool,
    in_focused_pane: bool,
    cfg: &Config,
) -> bool {
    offer_copied
        && in_focused_pane
        && !cfg.putty_paste_style
        && ws
            .mux
            .active_focus()
            .is_some_and(|pane| super::pointer::program_tracks_mouse(ws, pane))
}

/// Lead a grouped terminal menu with the Shift hint, as rows that do
/// nothing, when Shift opened it over a program that has the mouse. The
/// hint can widen the menu and wraps when it reaches the window's width
/// limit, one Info row per line. Every line after the first is
/// marked `continued`, so assistive technology reads the sentence once, whole.
pub(super) fn prepend_mouse_override_row(
    items: &mut Vec<ContextMenuItem>,
    shift_over_tracking: bool,
    columns: usize,
    tr: kettle_i18n::Translator,
) {
    if shift_over_tracking {
        let lines = wrap_menu_info(tr.text(kettle_i18n::Text::MouseOverrideMenuHint), columns);
        let rows = lines
            .into_iter()
            .enumerate()
            .map(|(line, label)| ContextMenuItem::Info {
                label,
                secondary: true,
                continued: line > 0,
            })
            .chain(std::iter::once(ContextMenuItem::Separator));
        items.splice(0..0, rows);
    }
}

/// The widest Info line the menu can fit within the surface.
pub(super) fn context_menu_info_columns(surface_w: f32, cell_w: f32) -> usize {
    let (room, _) = clamp_context_menu_panel((f32::INFINITY, 0.0), (surface_w, 0.0));
    kettle_render::menu::panel_columns(room, cell_w).max(1)
}

/// Break `text` at spaces into lines at most `columns` wide. A word wider
/// than that keeps a line of its own.
pub(super) fn wrap_menu_info(text: &str, columns: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        if !line.is_empty() && line.width() + 1 + word.width() > columns {
            lines.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

pub(super) fn terminal_edit_menu_rows(
    ws: &WindowState,
    tr: kettle_i18n::Translator,
) -> [ContextMenuItem; 3] {
    use kettle_i18n::Text as T;
    let has_selection = ws
        .mux
        .active_focus()
        .and_then(|id| ws.mux.panes.get(&id))
        .and_then(|pane| pane.term.term.lock().ok())
        .is_some_and(|term| {
            term.selection
                .as_ref()
                .is_some_and(|selection| selection.to_range(&term).is_some())
        });
    [
        ContextMenuItem::Item {
            label: tr.text(T::MenuCopy),
            action: Action::Copy,
            enabled: has_selection,
        },
        ContextMenuItem::Item {
            label: tr.text(T::MenuPaste),
            action: Action::Paste,
            enabled: true,
        },
        ContextMenuItem::Item {
            label: tr.text(T::MenuSelectAll),
            action: Action::SelectAll,
            enabled: true,
        },
    ]
}

/// Bound the terminal menu by categories, independently of optional commands.
pub(super) fn grouped_terminal_menu(
    items: Vec<ContextMenuItem>,
    tr: kettle_i18n::Translator,
) -> Vec<ContextMenuItem> {
    use kettle_i18n::Text as T;
    let mut primary = Vec::new();
    let mut groups: [Vec<ContextMenuItem>; 9] = std::array::from_fn(|_| Vec::new());
    for item in items {
        let group = match &item {
            ContextMenuItem::Separator => continue,
            ContextMenuItem::UrlItem { .. }
            | ContextMenuItem::Media { .. }
            | ContextMenuItem::Preview { .. } => None,
            ContextMenuItem::Item { action, .. } | ContextMenuItem::DynamicItem { action, .. } => {
                match action {
                    Action::Copy
                    | Action::Paste
                    | Action::SelectAll
                    | Action::SelectCommandOutput
                    | Action::HintMode
                    | Action::StartSearch
                    | Action::JumpPrevPrompt
                    | Action::JumpNextPrompt
                    | Action::ClearHistory => None,
                    Action::SplitAuto
                    | Action::SplitRight
                    | Action::SplitLeft
                    | Action::SplitDown
                    | Action::SplitUp => Some(0),
                    Action::ToggleZoom
                    | Action::ClosePane
                    | Action::Reset
                    | Action::TogglePaneReadOnly => Some(1),
                    Action::NewTab | Action::CloseTab => Some(2),
                    Action::NewWindow | Action::CloseWindow => Some(3),
                    Action::EditWindowTitle | Action::EditTabTitle | Action::EditPaneTitle => {
                        Some(4)
                    }
                    Action::CreateGroup | Action::GroupTab | Action::UngroupTab => Some(5),
                    Action::ToggleBroadcastOff
                    | Action::ToggleBroadcastAll
                    | Action::ToggleBroadcastPanesInTab
                    | Action::ToggleBroadcastWindow
                    | Action::ToggleBroadcastGroup => Some(6),
                    Action::OpenThemePicker | Action::OpenSettings => Some(7),
                    _ => Some(8),
                }
            }
            ContextMenuItem::Submenu { .. } => Some(7),
            _ => Some(8),
        };
        if let Some(group) = group {
            groups[group].push(item);
        } else {
            primary.push(item);
        }
    }
    // Link actions stay first; terminal clipboard actions follow immediately.
    primary.sort_by_key(|item| match item {
        ContextMenuItem::UrlItem { .. } => 0,
        ContextMenuItem::Item {
            action: Action::Copy,
            ..
        } => 1,
        ContextMenuItem::Item {
            action: Action::Paste,
            ..
        } => 2,
        ContextMenuItem::Item {
            action: Action::SelectAll,
            ..
        } => 3,
        ContextMenuItem::Item {
            action: Action::SelectCommandOutput,
            ..
        } => 4,
        // Find, the prompt jumps and Clear Scrollback close the block, after
        // the hints and any media or preview rows, which keep their old order.
        ContextMenuItem::Item {
            action: Action::StartSearch,
            ..
        } => 6,
        ContextMenuItem::Item {
            action: Action::JumpPrevPrompt,
            ..
        } => 7,
        ContextMenuItem::Item {
            action: Action::JumpNextPrompt,
            ..
        } => 8,
        ContextMenuItem::Item {
            action: Action::ClearHistory,
            ..
        } => 9,
        _ => 5,
    });
    // A divider between the rows about the link under the pointer and the
    // terminal's own clipboard rows.
    if let Some(first_after_links) = primary
        .iter()
        .position(|item| !matches!(item, ContextMenuItem::UrlItem { .. }))
        .filter(|&at| at > 0)
    {
        primary.insert(first_after_links, ContextMenuItem::Separator);
    }
    primary.push(ContextMenuItem::Separator);
    for (label, items) in [
        T::MenuCategorySplit,
        T::MenuCategoryPane,
        T::MenuCategoryTab,
        T::MenuCategoryWindow,
        T::MenuCategoryTitle,
        T::MenuCategoryGroup,
        T::MenuBroadcastInput,
        T::MenuCategoryAppearance,
        T::MenuCategoryCommands,
    ]
    .into_iter()
    .zip(groups)
    {
        let items = filter_disabled(items);
        if !items.is_empty() {
            primary.push(ContextMenuItem::Submenu {
                label: tr.text(label).to_string(),
                items,
            });
        }
    }
    primary
}

pub(super) fn submenu_anchor_x(
    parent_x: f32,
    parent_width: f32,
    child_width: f32,
    surface_width: f32,
) -> f32 {
    if parent_x + parent_width + child_width <= surface_width - 4.0 {
        parent_x + parent_width
    } else {
        (parent_x - child_width).max(4.0)
    }
}

#[cfg(test)]
mod cascading_tests {
    use super::*;

    #[test]
    fn context_menu_submenus_restore_parent_anchor_and_selection() {
        let parent = vec![ContextMenuItem::Submenu {
            label: "Split".into(),
            items: vec![ContextMenuItem::Item {
                label: "Right",
                action: Action::SplitRight,
                enabled: true,
            }],
        }];
        let mut state = ContextMenuState {
            origin: crate::app::MenuOrigin::Other,
            anchor: (40.0, 60.0),
            anchor_scale: 2.0,
            items: parent,
            highlight: 0,
            drill_stack: Vec::new(),
            scroll_offset: 0,
            typeahead_buf: "s".into(),
            typeahead_until: Some(std::time::Instant::now()),
        };
        assert!(state.enter_submenu(0));
        assert_eq!(state.drill_stack.len(), 1);
        assert!(state.typeahead_buf.is_empty());
        assert!(state.typeahead_until.is_none());
        state.anchor = (300.0, 120.0);
        state.anchor_scale = 1.0;
        assert!(state.leave_submenu());
        assert_eq!(state.anchor, (40.0, 60.0));
        assert_eq!(state.anchor_scale, 2.0);
        assert_eq!(state.highlight, 0);
        assert!(!state.leave_submenu());
    }

    #[test]
    fn context_menu_submenus_open_beside_parent_and_flip_at_surface_edge() {
        assert_eq!(submenu_anchor_x(40.0, 200.0, 250.0, 800.0), 240.0);
        assert_eq!(submenu_anchor_x(550.0, 200.0, 250.0, 800.0), 300.0);
        assert_eq!(submenu_anchor_x(4.0, 400.0, 500.0, 800.0), 4.0);
    }
}

/// The renderer's row for one menu item, with `hint` as its shortcut column.
/// The label is the painted text; the renderer stays Action-agnostic.
pub(super) fn context_menu_row(item: &ContextMenuItem, hint: String) -> ContextMenuRow {
    match item {
        ContextMenuItem::Item { label, enabled, .. } => ContextMenuRow {
            toggle: None,
            swatches: None,
            matched_chars: None,
            label: (*label).to_string(),
            separator: false,
            enabled: *enabled,
            hint,
            ..Default::default()
        },
        ContextMenuItem::DynamicItem {
            label,
            enabled,
            toggle,
            ..
        } => ContextMenuRow {
            toggle: *toggle,
            swatches: None,
            matched_chars: None,
            label: label.clone(),
            separator: false,
            enabled: *enabled,
            hint,
            ..Default::default()
        },
        ContextMenuItem::Separator => ContextMenuRow {
            toggle: None,
            swatches: None,
            matched_chars: None,
            label: String::new(),
            separator: true,
            enabled: false,
            hint: String::new(),
            ..Default::default()
        },
        ContextMenuItem::LuaItem { label, .. } => ContextMenuRow {
            toggle: None,
            swatches: None,
            matched_chars: None,
            label: label.clone(),
            separator: false,
            enabled: true,
            hint: String::new(),
            ..Default::default()
        },
        ContextMenuItem::ConfigItem { label, .. }
        | ContextMenuItem::ReconnectItem { label, .. } => ContextMenuRow {
            toggle: None,
            swatches: None,
            matched_chars: None,
            label: label.clone(),
            separator: false,
            enabled: true,
            hint: String::new(),
            ..Default::default()
        },
        ContextMenuItem::Submenu { label, .. } => ContextMenuRow {
            toggle: None,
            swatches: None,
            matched_chars: None,
            // `hint` is "▸": this row opens a submenu.
            label: label.clone(),
            separator: false,
            enabled: true,
            hint,
            ..Default::default()
        },
        // ProfileChoice rows only live inside a Submenu, so they
        // reach menu.items (and this arm) after a drill-in swaps the
        // submenu's items in.
        ContextMenuItem::ProfileChoice { label, .. }
        | ContextMenuItem::WindowChoice { label, .. } => ContextMenuRow {
            toggle: None,
            swatches: None,
            matched_chars: None,
            label: label.clone(),
            separator: false,
            enabled: true,
            hint: String::new(),
            ..Default::default()
        },
        // New-tab ▾ shell choice — a normal clickable row.
        ContextMenuItem::NewTabShell { label, .. } => ContextMenuRow {
            toggle: None,
            swatches: None,
            matched_chars: None,
            label: label.clone(),
            separator: false,
            enabled: true,
            hint,
            ..Default::default()
        },
        // URL-aware leading rows ("Open Link" /
        // "Copy Link Address") — normal clickable rows.
        ContextMenuItem::UrlItem { label, .. } => ContextMenuRow {
            toggle: None,
            swatches: None,
            matched_chars: None,
            label: (*label).to_string(),
            separator: false,
            enabled: true,
            hint: String::new(),
            ..Default::default()
        },
        // A card's media rows — normal clickable rows.
        ContextMenuItem::Media { label, .. } | ContextMenuItem::Preview { label, .. } => {
            ContextMenuRow {
                toggle: None,
                swatches: None,
                matched_chars: None,
                label: (*label).to_string(),
                separator: false,
                enabled: true,
                hint: String::new(),
                ..Default::default()
            }
        }
        ContextMenuItem::CloseOtherTabs { label } => ContextMenuRow {
            toggle: None,
            swatches: None,
            matched_chars: None,
            label: (*label).to_string(),
            separator: false,
            enabled: true,
            hint: String::new(),
            ..Default::default()
        },
        ContextMenuItem::Info {
            label, secondary, ..
        } => ContextMenuRow {
            toggle: None,
            swatches: None,
            matched_chars: None,
            label: label.clone(),
            separator: false,
            enabled: false,
            hint: String::new(),
            informational: *secondary,
            ..Default::default()
        },
    }
}

/// The Preferences submenu: runtime settings as radio groups and check boxes,
/// read from `cfg`, then font size and the Advanced… escape hatch.
pub(super) fn preferences_submenu(
    cfg: &kettle_config::Config,
    tr: kettle_i18n::Translator,
) -> ContextMenuItem {
    use kettle_config::{AskBeforeClosing, BellMode, ScrollbarMode};
    use kettle_i18n::Text as T;
    use kettle_render::MenuToggle::{Check, Radio};
    let row = |toggle, text, action| toggle_menu_item(toggle, tr.text(text), action);
    let mut inner: Vec<ContextMenuItem> = Vec::new();
    // Scrollbar radio.
    let sb = cfg.scrollbar;
    for (mode, text, action) in [
        (
            ScrollbarMode::Always,
            T::MenuPrefScrollbarAlways,
            Action::SetScrollbarAlways,
        ),
        (
            ScrollbarMode::Auto,
            T::MenuPrefScrollbarAuto,
            Action::SetScrollbarAuto,
        ),
        (
            ScrollbarMode::Never,
            T::MenuPrefScrollbarHidden,
            Action::SetScrollbarNever,
        ),
    ] {
        inner.push(row(Radio(sb == mode), text, action));
    }
    inner.push(ContextMenuItem::Separator);
    // Boolean toggles.
    for (on, text, action) in [
        (
            cfg.cursor_blink,
            T::MenuPrefCursorBlink,
            Action::ToggleCursorBlink,
        ),
        (
            cfg.copy_on_select,
            T::MenuPrefCopyOnSelect,
            Action::ToggleCopyOnSelect,
        ),
        (
            cfg.mouse_hide_while_typing,
            T::MenuPrefMouseHide,
            Action::ToggleMouseHide,
        ),
    ] {
        inner.push(row(Check(on), text, action));
    }
    inner.push(ContextMenuItem::Separator);
    // Close-confirmation radio. Each label names what its mode asks
    // about, not which gestures ask: the titlebar close follows its own
    // rule (`titlebar_close_consults_policy`), asking under `always`, under
    // the default `busy` when a program runs, and under `busy-or-multiple`
    // for a one-pane window that runs one, so no label singles out the
    // titlebar.
    let ask_before_closing = cfg.ask_before_closing;
    for (policy, text, action) in [
        (
            AskBeforeClosing::Always,
            T::MenuPrefConfirmAlways,
            Action::SetAskBeforeClosingAlways,
        ),
        (
            AskBeforeClosing::Busy,
            T::MenuPrefConfirmBusy,
            Action::SetAskBeforeClosingBusy,
        ),
        (
            AskBeforeClosing::BusyOrMultiple,
            T::MenuPrefConfirmBusyOrMultiple,
            Action::SetAskBeforeClosingBusyOrMultiple,
        ),
        (
            AskBeforeClosing::MultipleTerminals,
            T::MenuPrefConfirmMultiple,
            Action::SetAskBeforeClosingMultiple,
        ),
        (
            AskBeforeClosing::Never,
            T::MenuPrefConfirmNever,
            Action::SetAskBeforeClosingNever,
        ),
    ] {
        inner.push(row(Radio(ask_before_closing == policy), text, action));
    }
    inner.push(ContextMenuItem::Separator);
    // Bell radio.
    let bell = cfg.bell;
    for (mode, text, action) in [
        (BellMode::Off, T::MenuPrefBellOff, Action::SetBellOff),
        (
            BellMode::Visual,
            T::MenuPrefBellVisual,
            Action::SetBellVisual,
        ),
        (
            BellMode::Attention,
            T::MenuPrefBellAttention,
            Action::SetBellAttention,
        ),
        (BellMode::Both, T::MenuPrefBellBoth, Action::SetBellBoth),
    ] {
        inner.push(row(Radio(bell == mode), text, action));
    }
    inner.push(ContextMenuItem::Separator);
    // Font size +/- (reuse existing actions).
    inner.push(ContextMenuItem::Item {
        label: tr.text(T::MenuPrefFontBigger),
        action: kettle_config::Action::IncreaseFontSize,
        enabled: true,
    });
    inner.push(ContextMenuItem::Item {
        label: tr.text(T::MenuPrefFontSmaller),
        action: kettle_config::Action::DecreaseFontSize,
        enabled: true,
    });
    inner.push(ContextMenuItem::Separator);
    // The Advanced… escape hatch for everything not exposed as a toggle.
    inner.push(ContextMenuItem::Item {
        label: tr.text(T::MenuPrefAdvanced),
        action: kettle_config::Action::EditConfig,
        enabled: true,
    });
    ContextMenuItem::Submenu {
        label: tr.text(T::MenuPreferences).to_string(),
        items: compact_preferences(inner, tr),
    }
}

/// Terminator parity: the per-pane read-only toggle, a check box like the
/// Preferences submenu's. Dispatch goes through the same
/// `Action::TogglePaneReadOnly` the keybind uses.
pub(super) fn read_only_menu_item(
    read_only: bool,
    tr: &kettle_i18n::Translator,
) -> ContextMenuItem {
    toggle_menu_item(
        kettle_render::MenuToggle::Check(read_only),
        tr.text(kettle_i18n::Text::MenuReadOnly),
        Action::TogglePaneReadOnly,
    )
}

/// Per-row shortcut hints for a menu, from the live keybind map `bindings`
/// (see [`App::menu_item_hints`]).
pub(super) fn menu_item_hints(
    bindings: &kettle_config::keybinds::Bindings,
    items: &[ContextMenuItem],
) -> Vec<String> {
    let mut shell_ordinal: u8 = 0;
    items
        .iter()
        .map(|it| match it {
            ContextMenuItem::Item { action, .. } | ContextMenuItem::DynamicItem { action, .. } => {
                kettle_config::keybinds::ui_hint_label(bindings, action).unwrap_or_default()
            }
            // The submenu sign sits in the hint column, right-aligned
            // like a native menu's.
            ContextMenuItem::Submenu { .. } => SUBMENU_SIGN.to_string(),
            ContextMenuItem::NewTabShell { .. } => {
                let h = if shell_ordinal < 9 {
                    kettle_config::keybinds::ui_hint_label(
                        bindings,
                        &Action::NewTabShell(shell_ordinal),
                    )
                    .unwrap_or_default()
                } else {
                    String::new()
                };
                shell_ordinal = shell_ordinal.saturating_add(1);
                h
            }
            _ => String::new(),
        })
        .collect()
}

/// Previous Prompt and Next Prompt, offered only once the pane has a
/// retained OSC 133 prompt mark (`has_prompt`), each enabled when a jump
/// that way would move the view, as the keyboard decides.
pub(super) fn prompt_menu_rows(
    has_prompt: bool,
    claims: &kettle_core::KeyboardClaims,
    tr: &kettle_i18n::Translator,
) -> Vec<ContextMenuItem> {
    use kettle_i18n::Text as T;
    if !has_prompt {
        return Vec::new();
    }
    vec![
        ContextMenuItem::Item {
            label: tr.text(T::MenuPrevPrompt),
            action: Action::JumpPrevPrompt,
            enabled: claims.prompt_above,
        },
        ContextMenuItem::Item {
            label: tr.text(T::MenuNextPrompt),
            action: Action::JumpNextPrompt,
            enabled: claims.prompt_below,
        },
    ]
}

/// [`prompt_menu_rows`] for the pane `term`. Each read takes the term lock
/// and lets it go, so no caller may hold it.
pub(super) fn pane_prompt_menu_rows(
    term: &kettle_core::Terminal,
    tr: &kettle_i18n::Translator,
) -> Vec<ContextMenuItem> {
    prompt_menu_rows(!term.prompt_marks().is_empty(), &term.keyboard_claims(), tr)
}

/// Select Command Output, enabled only when the right-clicked row lies in a
/// completed command's output (`in_output`).
pub(super) fn command_output_menu_row(
    in_output: bool,
    tr: &kettle_i18n::Translator,
) -> ContextMenuItem {
    ContextMenuItem::Item {
        label: tr.text(kettle_i18n::Text::MenuSelectCommandOutput),
        action: Action::SelectCommandOutput,
        enabled: in_output,
    }
}

/// Whether the row the terminal menu opened over, `clicked`, lies in a
/// completed command's output in `term`.
pub(super) fn clicked_in_output(term: &kettle_core::Terminal, clicked: Option<u64>) -> bool {
    clicked.is_some_and(|row| term.command_output_rows(Some(row)).is_some())
}

/// The stable row id under the pointer `pointer` in the pane's `terminal`
/// rect, measured with `cell` and `pad` as `px_to_point` measures it. Its
/// line counts visible rows from the top of the view, whatever the view's
/// scroll, which `viewport_row_id` turns into a stable id.
pub(super) fn pointer_row_id(
    term: &kettle_core::term::SharedTerm,
    terminal: Rect,
    pointer: (f32, f32),
    cell: (f32, f32),
    pad: (f32, f32),
) -> Option<u64> {
    let (_, line, _) = px_to_cell(pointer.0, pointer.1, terminal, cell, pad);
    viewport_row_id(term, usize::try_from(line).ok()?)
}

/// The stable row id of visible row `row` of `term`'s view, while that row
/// is on screen.
pub(super) fn viewport_row_id(term: &kettle_core::term::SharedTerm, row: usize) -> Option<u64> {
    use kettle_core::Dimensions as _;
    let term = term.lock().ok()?;
    let grid = term.grid();
    (row < grid.screen_lines()).then(|| {
        grid.history_origin()
            .saturating_add(grid.history_size() as u64)
            .saturating_sub(grid.display_offset() as u64)
            .saturating_add(row as u64)
    })
}

/// Where a terminal menu opened from the keyboard opens in a pane's
/// `terminal` rect: the middle of the text cursor's cell, where a right-click
/// on the cursor would land, measured with `cell` and `pad` as `px_to_cell`
/// measures it. `cursor` is the cursor's grid (line, column), its line
/// counted from the top of the screen and negative in history, where a
/// vi-mode cursor can be; `grid` is the screen's (rows, columns). A view
/// scrolled back `display_offset` rows shows the cursor that much lower, and
/// a cursor above or below the view is taken at the nearest row shown.
/// `visual` maps the cursor's column on that visible row to the column the
/// row paints it in, which differs on a row drawn in bidi display order.
pub(super) fn text_cursor_menu_point(
    terminal: Rect,
    cell: (f32, f32),
    pad: (f32, f32),
    cursor: (i32, usize),
    display_offset: usize,
    grid: (usize, usize),
    visual: impl FnOnce(usize, usize) -> usize,
) -> (f32, f32) {
    let line =
        i64::from(cursor.0).saturating_add(i64::try_from(display_offset).unwrap_or(i64::MAX));
    let row = usize::try_from(line.max(0))
        .unwrap_or(usize::MAX)
        .min(grid.0.saturating_sub(1));
    let last_column = grid.1.saturating_sub(1);
    let column = visual(row, cursor.1.min(last_column)).min(last_column);
    (
        terminal.0 + pad.0 + (column as f32 + 0.5) * cell.0,
        terminal.1 + pad.1 + (row as f32 + 0.5) * cell.1,
    )
}

/// A Broadcast Input row as a radio row. The right-click menu hides an
/// unavailable row (`filter_disabled`), as it does every other: the Group row
/// goes only while it is unchecked and the focused pane has no group, so the
/// checked row always stays, and the Group category beside it offers Set
/// Group…. The macOS menu bar greys the row instead, as native menus do.
pub(super) fn broadcast_menu_item(
    row: &BroadcastRow,
    tr: &kettle_i18n::Translator,
) -> ContextMenuItem {
    let mut item = toggle_menu_item(
        kettle_render::MenuToggle::Radio(row.checked),
        tr.text(row.kind.text()),
        row.action.clone(),
    );
    if let ContextMenuItem::DynamicItem { enabled, .. } = &mut item {
        *enabled = row.enabled;
    }
    item
}

/// A check box or radio row. The state travels as data for screen readers,
/// and the painted label starts with the state's marker, so the two cannot
/// disagree.
fn toggle_menu_item(
    toggle: kettle_render::MenuToggle,
    text: &str,
    action: Action,
) -> ContextMenuItem {
    ContextMenuItem::DynamicItem {
        label: format!("{}{text}", toggle.marker()),
        action,
        enabled: true,
        toggle: Some(toggle),
    }
}

fn compact_preferences(
    items: Vec<ContextMenuItem>,
    tr: kettle_i18n::Translator,
) -> Vec<ContextMenuItem> {
    use kettle_i18n::Text as T;
    let mut rest = Vec::new();
    let mut groups: [Vec<ContextMenuItem>; 3] = std::array::from_fn(|_| Vec::new());
    for item in items {
        let group = match &item {
            ContextMenuItem::Separator => continue,
            ContextMenuItem::Item { action, .. } | ContextMenuItem::DynamicItem { action, .. } => {
                match action {
                    Action::SetScrollbarAlways
                    | Action::SetScrollbarAuto
                    | Action::SetScrollbarNever => Some(0),
                    Action::SetAskBeforeClosingAlways
                    | Action::SetAskBeforeClosingBusy
                    | Action::SetAskBeforeClosingBusyOrMultiple
                    | Action::SetAskBeforeClosingMultiple
                    | Action::SetAskBeforeClosingNever => Some(1),
                    Action::SetBellOff
                    | Action::SetBellVisual
                    | Action::SetBellAttention
                    | Action::SetBellBoth => Some(2),
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some(group) = group {
            groups[group].push(item);
        } else {
            rest.push(item);
        }
    }
    let mut result = Vec::new();
    for (label, items) in [
        T::SettingsFieldScrollbar,
        T::MenuCategoryCloseConfirmation,
        T::SettingsFieldBell,
    ]
    .into_iter()
    .zip(groups)
    {
        if !items.is_empty() {
            result.push(ContextMenuItem::Submenu {
                label: tr.text(label).to_string(),
                items,
            });
        }
    }
    result.push(ContextMenuItem::Separator);
    result.extend(rest);
    filter_disabled(result)
}

pub(super) fn context_menu_contains_cursor(
    active: &ContextMenu,
    parents: &[ContextMenu],
    (x, y): (f32, f32),
) -> bool {
    std::iter::once(active).chain(parents).any(|panel| {
        rect_contains(
            (
                panel.anchor.0,
                panel.anchor.1,
                panel.panel_w_clamped,
                panel.panel_h_clamped,
            ),
            x,
            y,
        )
    })
}

pub(super) fn context_menu_click_at(
    menu: &ContextMenuState,
    active: &ContextMenu,
    parents: &[ContextMenu],
    cursor: (f32, f32),
    row_h: f32,
    button: u8,
) -> Option<ContextMenuClick> {
    if button != 0 {
        return None;
    }
    let row_at = |items: &[ContextMenuItem], panel: &ContextMenu| {
        context_menu_row_at(
            items,
            panel.scroll_offset,
            (panel.anchor, (panel.panel_w_clamped, panel.panel_h_clamped)),
            cursor,
            row_h,
        )
    };
    // The active panel owns overlapping pixels, including separators and clipped rows.
    if rect_contains(
        (
            active.anchor.0,
            active.anchor.1,
            active.panel_w_clamped,
            active.panel_h_clamped,
        ),
        cursor.0,
        cursor.1,
    ) {
        return row_at(&menu.items, active)
            .and_then(|index| item_to_click(&menu.items[index], index));
    }
    for (depth, (parent, panel)) in menu.drill_stack.iter().zip(parents).enumerate().rev() {
        if rect_contains(
            (
                panel.anchor.0,
                panel.anchor.1,
                panel.panel_w_clamped,
                panel.panel_h_clamped,
            ),
            cursor.0,
            cursor.1,
        ) {
            return row_at(&parent.items, panel)
                .map(|index| ContextMenuClick::ParentRow { depth, index });
        }
    }
    None
}

fn context_menu_row_at(
    items: &[ContextMenuItem],
    scroll_offset: usize,
    ((ax, ay), (width, height)): ((f32, f32), (f32, f32)),
    (x, y): (f32, f32),
    row_h: f32,
) -> Option<usize> {
    if x < ax || x >= ax + width || y < ay || y >= ay + height {
        return None;
    }
    let start = scroll_offset.min(items.len());
    let (inset, content_h) =
        context_menu_content_geometry(items, height, row_h, kettle_render::menu::SEP_H);
    find_menu_row_y(
        y,
        ay + inset,
        content_h,
        row_h,
        kettle_render::menu::SEP_H,
        items[start..]
            .iter()
            .map(|item| matches!(item, ContextMenuItem::Separator)),
    )
    .map(|index| index + start)
}

pub(super) fn append_link_hints_menu_item(
    items: &mut Vec<ContextMenuItem>,
    has_links: bool,
    tr: kettle_i18n::Translator,
) {
    if has_links {
        items.push(ContextMenuItem::Item {
            label: tr.text(kettle_i18n::Text::PaletteHintMode),
            action: Action::HintMode,
            enabled: true,
        });
    }
}
