//! Keyboard and pointer handling for confirmations, Settings, the palette, pickers, hints, vi mode and title editing.

use super::*;

pub(super) fn capture_global_hotkey(
    key: &Key,
    unmodified_key: Option<&Key>,
    physical_mods: ModifiersState,
    effective_mods: ModifiersState,
) -> crate::settings::HotkeyCapture {
    // Composition may consume Option from the effective modifiers while the
    // logical key contains the composed character (for example Option+A).
    let key = if physical_mods.alt_key() && !effective_mods.alt_key() {
        unmodified_key.unwrap_or(key)
    } else {
        key
    };
    crate::settings::capture_hotkey(to_kkey(key), to_mods(physical_mods))
}

// All windows write to the same active profile. A later choice supersedes
// a pending dialog, Wayland transfer or file check in any window.
#[derive(Default)]
pub(super) struct BackgroundEdit {
    generation: u64,
    target: Option<(u64, Option<std::path::PathBuf>)>,
}

impl BackgroundEdit {
    pub(super) fn begin(&mut self, window: u64, profile: &Option<std::path::PathBuf>) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.target = Some((window, profile.clone()));
        self.generation
    }

    pub(super) fn current(
        &self,
        window: u64,
        generation: u64,
        profile: &Option<std::path::PathBuf>,
    ) -> bool {
        self.generation == generation
            && self
                .target
                .as_ref()
                .is_some_and(|(owner, path)| *owner == window && path == profile)
    }

    pub(super) fn finish(
        &mut self,
        window: u64,
        generation: u64,
        profile: &Option<std::path::PathBuf>,
    ) -> bool {
        if !self.current(window, generation, profile) {
            return false;
        }
        self.target = None;
        true
    }

    pub(super) fn image_saved(ws: &mut WindowState) {
        ws.settings_text_edit
            .take_if(|edit| edit.key == "background-image");
    }

    pub(super) fn cancel_path_check(&mut self, ws: &WindowState) {
        if ws
            .settings_text_edit
            .as_ref()
            .is_some_and(|edit| edit.key == "background-image")
        {
            self.cancel(ws.seq);
        }
    }

    pub(super) fn cancel_all(&mut self) {
        self.target = None;
    }

    pub(super) fn cancel(&mut self, window: u64) {
        if self
            .target
            .as_ref()
            .is_some_and(|(owner, _)| *owner == window)
        {
            self.target = None;
        }
    }
}

pub(super) fn settings_accepts_background_drop(ws: &WindowState) -> bool {
    if ws.confirm_dialog.is_some() || ws.theme_picker_input.is_some() || ws.context_menu.is_some() {
        return false;
    }
    if let Some(edit) = &ws.settings_text_edit {
        return edit.key == "background-image";
    }
    ws.settings_nav.as_ref().is_some_and(|nav| {
        nav.filter_query().is_empty()
            && crate::settings::categories(&[], &[])
                .get(nav.category)
                .is_some_and(|cat| cat.name == kettle_i18n::Text::SettingsCategoryBackground)
    })
}

pub(super) fn background_image_focused(
    ws: &WindowState,
    cats: &[crate::settings::Category],
    cfg: &Config,
    tr: &kettle_i18n::Translator,
) -> bool {
    settings_hover_shows(ws)
        && ws.settings_nav.as_ref().is_some_and(|nav| {
            !nav.search_focused
                && nav
                    .focused_result(cats, &nav.visible_fields_for(cats, cfg, tr))
                    .is_some_and(|(_, field)| field.key == "background-image")
        })
}

/// Outcome of inspecting an open inline editor for a numeric Settings row.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum NumberEditCommit {
    Invalid,
    Unchanged,
    Save(&'static str, String),
}

pub(super) fn classify_number_edit(
    cfg: &kettle_config::Config,
    field: &crate::settings::Field,
    edit: &crate::settings::SettingsTextEdit,
) -> Option<NumberEditCommit> {
    if !crate::settings::is_number(field) {
        return None;
    }
    let text = edit.buf.text().trim();
    if !edit.dirty || crate::settings::number_edit_initial(cfg, field).as_deref() == Some(text) {
        return Some(NumberEditCommit::Unchanged);
    }
    Some(match crate::settings::parse_number_input(field, text) {
        Some(val) => NumberEditCommit::Save(field.key, val),
        None => NumberEditCommit::Invalid,
    })
}

pub(super) fn begin_settings_number_edit(
    cfg: &kettle_config::Config,
    field: &crate::settings::Field,
    initial_digit: Option<char>,
) -> Option<crate::settings::SettingsTextEdit> {
    let initial = match initial_digit {
        Some(digit) => digit.to_string(),
        None => crate::settings::number_edit_initial(cfg, field)?,
    };
    let mut edit = begin_settings_text_edit(field.key, &initial)?;
    edit.dirty = initial_digit.is_some();
    if !edit.dirty {
        edit.buf.select_all();
    }
    Some(edit)
}

pub(super) fn begin_settings_text_edit(
    key: &'static str,
    cur: &str,
) -> Option<crate::settings::SettingsTextEdit> {
    if cur.len() > crate::modal_input::MAX_MODAL_INPUT_BYTES {
        log::warn!("setting exceeds the modal editor byte limit; leaving the value unchanged");
        return None;
    }
    Some(crate::settings::SettingsTextEdit {
        key,
        dirty: false,
        buf: cur.into(),
    })
}

pub(super) fn cancel_modal_pointer_composition(
    ws: &mut WindowState,
    mut set_ime_allowed: impl FnMut(bool),
    discard_marked_text: impl FnOnce(),
) {
    if ws.ime_preedit.is_some() {
        end_modal_composition(ws);
        // Moving the caret must also discard the platform's unfinished phrase;
        // otherwise another Preedit would restart it at the new insertion point.
        set_ime_allowed(false);
        discard_marked_text();
        set_ime_allowed(true);
    }
}

pub(super) fn cancel_active_ime_composition(ws: &mut WindowState) {
    if ws.ime_preedit.is_some() {
        let window = ws.window.clone();
        cancel_modal_pointer_composition(
            ws,
            |allowed| {
                if let Some(window) = &window {
                    window.set_ime_allowed(allowed);
                }
            },
            || {
                #[cfg(target_os = "macos")]
                if let Some(window) = &window {
                    discard_native_marked_text(window);
                }
            },
        );
        ws.ime_preedit = None;
    }
}

#[cfg(target_os = "macos")]
fn discard_native_marked_text(window: &winit::window::Window) {
    use objc2_app_kit::NSView;
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let Some(_main_thread) = objc2_foundation::MainThreadMarker::new() else {
        return;
    };
    let Ok(handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return;
    };
    // SAFETY: winit lends a live NSView for this window, and the marker above
    // ensures AppKit is called on the main thread.
    let view = unsafe { &*appkit.ns_view.as_ptr().cast::<NSView>() };
    if let Some(context) = view.inputContext() {
        // winit 0.30.13's IME toggle only clears its own marked-text buffer.
        context.discardMarkedText();
    }
}

fn mark_settings_edit(ws: &mut WindowState) {
    if ws.palette_input.is_none()
        && ws.theme_picker_input.is_none()
        && let Some(edit) = &mut ws.settings_text_edit
    {
        edit.dirty = true;
    }
}

pub(super) fn edit_modal_text(
    ws: &mut WindowState,
    key: &Key,
    read: impl FnMut() -> Option<String>,
    write: impl FnMut(&str) -> bool,
) -> bool {
    let mut mods = ws.mods;
    // Option-as-Alt governs composition, not the editor's word commands.
    if matches!(
        key,
        Key::Named(
            NamedKey::ArrowLeft | NamedKey::ArrowRight | NamedKey::Backspace | NamedKey::Delete
        )
    ) && option_physically_held(ws)
    {
        mods.insert(ModifiersState::ALT);
    }
    let Some(editor) = modal_editor_mut(ws) else {
        return false;
    };
    // Pasting the same text over a selection is still an explicit edit.
    let replacing =
        editor.selection().is_some() && crate::modal_input::is_paste_chord(key.to_text(), mods);
    let handled = crate::modal_input::edit_key(editor, key, mods, read, write);
    if replacing && editor.selection().is_none() {
        mark_settings_edit(ws);
    }
    handled
}

pub(super) fn place_picker_header(
    field: &mut kettle_render::TextFieldOverlay,
    menu: &ContextMenu,
    pending_palette: bool,
) {
    field.rect = menu.header_rect();
    if pending_palette && menu.status.is_none() {
        // The smallest restored windows have room for input and one action
        // only. Keep Escape visible beside long queries; accessibility still
        // exposes the complete pending explanation.
        field.prefix = " Esc ".to_string();
    }
}

impl App {
    /// Shared native/control press dispatch. Returning true owns the entire click.
    pub(super) fn dismiss_modal_outside(&mut self, ws: &mut WindowState, button: u8) -> bool {
        let Some((kind, inside)) = self.modal_press_target(ws) else {
            return false;
        };
        if !inside
            && kind == ModalKind::SettingsCapture
            && button == 0
            && !self.try_commit_settings_number_edit(ws)
        {
            if let Some(window) = &ws.window {
                window.request_redraw();
            }
            return true;
        }
        let consumed = dispatch_modal_press(ws, kind, inside, button);
        if !inside && matches!(kind, ModalKind::Settings | ModalKind::SettingsCapture) {
            self.cancel_background_file_picker(ws);
        }
        if kind == ModalKind::Theme && !inside {
            self.sync_theme_preview(ws);
        }
        consumed
    }

    fn modal_press_target(&self, ws: &WindowState) -> Option<(ModalKind, bool)> {
        let (x, y) = (ws.cursor.x as f32, ws.cursor.y as f32);
        if ws.confirm_dialog.is_some() {
            return Some((ModalKind::Confirmation, false));
        }
        if ws.context_menu.is_some() {
            let inside = self.context_menu_overlay(ws).is_some_and(|menu| {
                super::menus::context_menu_contains_cursor(
                    &menu,
                    &self.context_menu_parent_overlays(ws),
                    (x, y),
                )
            });
            return Some((ModalKind::ContextMenu, inside));
        }
        let kind = if ws.palette_input.is_some() {
            ModalKind::Palette
        } else if ws.theme_picker_input.is_some() {
            ModalKind::Theme
        } else if ws.settings_text_edit.is_some()
            || ws.settings_nav.as_ref().is_some_and(|nav| nav.capturing)
        {
            ModalKind::SettingsCapture
        } else if ws.settings_nav.is_some() {
            ModalKind::Settings
        } else if ws.layout_picker_input.is_some() {
            ModalKind::Layout
        } else if ws.global_search_input.is_some() {
            ModalKind::GlobalSearch
        } else if ws.ssh_input.is_some() {
            ModalKind::Ssh
        } else if ws.editing_title.is_some() {
            ModalKind::Title
        } else if ws.hint_state.is_some() {
            ModalKind::Hint
        } else {
            return None;
        };
        let field_hit = self
            .modal_text_projection(ws)
            .is_some_and(|field| rect_contains(field.rect, x, y));
        let (cw, _) = self.menu_cell(ws);
        let surface = ws
            .renderer
            .as_ref()
            .map(|r| {
                let (w, h) = r.surface_size();
                (w as f32, h as f32)
            })
            .unwrap_or((800.0, 600.0));
        let inside = if matches!(kind, ModalKind::Settings | ModalKind::SettingsCapture) {
            self.settings_overlay_projection(ws).is_some_and(|set| {
                let layout = kettle_render::settings_layout(
                    &set,
                    (cw, self.overlay_text_line_height(ws)),
                    surface,
                    self.overlay_text_cell_width(ws),
                    ws.window
                        .as_ref()
                        .map_or(1.0, |window| window.scale_factor() as f32),
                );
                if kind == ModalKind::Settings {
                    rect_contains(layout.rect, x, y)
                } else {
                    layout
                        .rows
                        .iter()
                        .find(|row| row.index == set.focused_row)
                        .map_or_else(
                            || rect_contains(layout.empty_rect, x, y),
                            |row| {
                                rect_contains(row.rect, x, y)
                                    || row
                                        .reset
                                        .is_some_and(|reset| rect_contains(reset.rect, x, y))
                            },
                        )
                }
            })
        } else {
            field_hit
                || self
                    .picker_menu(ws)
                    // The whole card: the query header, any pinned status band
                    // and the theme picker's footer included.
                    .is_some_and(|menu| rect_contains(menu.card_rect(), x, y))
        };
        Some((kind, inside))
    }

    pub(super) fn modal_text_projection(
        &self,
        ws: &WindowState,
    ) -> Option<kettle_render::TextFieldOverlay> {
        let editor = modal_editor(ws)?;
        let (sw, sh) = ws
            .renderer
            .as_ref()
            .map(|r| {
                let (w, h) = r.surface_size();
                (w as f32, h as f32)
            })
            .unwrap_or((800.0, 600.0));
        let (cw, ch) = self.menu_cell(ws);
        let mut rect = (0.0, (sh - ch - 10.0).max(0.0), sw, ch + 10.0);
        let mut hint = String::new();
        let prefix = if ws.palette_input.is_some() {
            "  \u{2318} ".to_string()
        } else if ws.theme_picker_input.is_some() {
            theme_picker_appearance_prefix(self.theme_picker_key_for(ws), &self.ui_text)
        } else if ws.settings_text_edit.is_some() {
            let set = self.settings_overlay_projection(ws)?;
            rect = kettle_render::settings_value_rect(
                &set,
                cw,
                self.overlay_text_line_height(ws),
                sw,
                sh,
                self.overlay_text_cell_width(ws),
                ws.window
                    .as_ref()
                    .map_or(1.0, |window| window.scale_factor() as f32),
            );
            String::new()
        } else if ws
            .settings_nav
            .as_ref()
            .is_some_and(|nav| nav.search_focused)
        {
            let set = self.settings_overlay_projection(ws)?;
            let r = kettle_render::settings_layout(
                &set,
                (cw, self.overlay_text_line_height(ws)),
                (sw, sh),
                self.overlay_text_cell_width(ws),
                ws.window
                    .as_ref()
                    .map_or(1.0, |window| window.scale_factor() as f32),
            )
            .search_rect;
            let scale = ws
                .window
                .as_ref()
                .map_or(1.0, |window| window.scale_factor() as f32);
            rect = (
                r.0 + 6.0 * scale,
                r.1 + 6.0 * scale,
                (r.2 - 12.0 * scale).max(0.0),
                (r.3 - 12.0 * scale).max(0.0),
            );
            String::new()
        } else if ws.layout_picker_input.is_some() {
            kettle_render::layout_picker_prefix(&self.ui_text)
        } else if ws.global_search_input.is_some() {
            kettle_render::global_search_picker_prefix(&self.ui_text)
        } else if ws.ssh_input.is_some() {
            "  ssh \u{276f} ".to_string()
        } else {
            let state = ws.editing_title.as_ref()?;
            rect = self.title_edit_rect(ws);
            if self.inline_title_edit_rect(ws).is_some() {
                String::new()
            } else {
                kettle_render::title_edit_prefix(title_edit_label(state.scope, &self.ui_text))
            }
        };
        let picker = ws.palette_input.is_some()
            || ws.theme_picker_input.is_some()
            || ws.layout_picker_input.is_some()
            || ws.global_search_input.is_some()
            || ws.ssh_input.is_some();
        // The header of the card the frame paints, from the same layout.
        let picker_menu = if picker {
            Some(self.picker_menu(ws)?)
        } else {
            None
        };
        if ws.settings_text_edit.is_none()
            && !ws
                .settings_nav
                .as_ref()
                .is_some_and(|nav| nav.search_focused)
        {
            use kettle_i18n::Text as T;
            let theme_hints =
                theme_picker_hints(self.theme_picker_key_for(ws), self.theme_pick_key(), true);
            // `None` is the SSH launcher, whose hint has one shared builder.
            let hints: Option<&[(&str, T)]> = if ws.palette_input.is_some() {
                Some(&[
                    ("Enter", T::PickerHintRun),
                    ("Tab/↑↓", T::PickerHintSelect),
                    ("Esc", T::PickerHintCancel),
                ])
            } else if ws.theme_picker_input.is_some() {
                Some(&theme_hints)
            } else if ws.layout_picker_input.is_some() {
                Some(&[
                    ("Enter", T::PickerHintSpawn),
                    ("Tab/↑↓", T::PickerHintSelect),
                    ("Esc", T::PickerHintCancel),
                ])
            } else if ws.global_search_input.is_some() {
                Some(&[
                    ("Enter", T::PickerHintJump),
                    ("Tab/↑↓", T::PickerHintSelect),
                    ("Esc", T::PickerHintCancel),
                ])
            } else if ws.ssh_input.is_some() {
                None
            } else if self.inline_title_edit_rect(ws).is_some() {
                Some(&[][..])
            } else {
                Some(&[("Enter", T::EditHintApply), ("Esc", T::PickerHintCancel)])
            };
            hint = hints.map_or_else(
                || ssh_picker_hint(ssh_header_status_line(ws), &self.ui_text),
                |hints| {
                    if hints.is_empty() {
                        String::new()
                    } else {
                        picker_hint(&self.ui_text, hints)
                    }
                },
            );
        }
        let (text, cursor_byte, selection) = project_modal_editor(editor, ws.ime_preedit.as_ref());
        let placeholder = picker_placeholder(ws, &self.ui_text);
        let mut field = kettle_render::TextFieldOverlay {
            picker_header: picker,
            placeholder,
            text,
            cursor_byte,
            selection,
            rect,
            prefix,
            hint,
            horizontal_scroll: 0,
            accent_palette: if ws.ssh_input.is_some() {
                4
            } else if ws.layout_picker_input.is_some() || ws.global_search_input.is_some() {
                6
            } else if ws.editing_title.is_some() {
                3
            } else {
                5
            },
        };
        if let Some(menu) = &picker_menu {
            place_picker_header(
                &mut field,
                menu,
                ws.palette_input.is_some() && ws.palette_profiles.is_none(),
            );
        }
        let cw = self.modal_field_cell_width(ws, &field);
        // The theme picker's Tab hint is the first part to go in a narrow header.
        if ws.theme_picker_input.is_some() && !field.hint.is_empty() {
            field.hint = theme_picker_header_hint(
                &field,
                cw,
                &self.ui_text,
                self.theme_picker_key_for(ws),
                self.theme_pick_key(),
            );
        }
        let width = kettle_render::text_field_rects(&field, cw)[1].2;
        field.horizontal_scroll = crate::text_editor::TextEditor::visible_scroll_for(
            &field.text,
            field.cursor_byte,
            editor.horizontal_scroll(),
            (width / cw).floor().max(1.0) as usize,
        );
        Some(field)
    }

    fn modal_field_cell_width(
        &self,
        ws: &WindowState,
        field: &kettle_render::TextFieldOverlay,
    ) -> f32 {
        kettle_render::text_field_cell_width(
            field,
            self.overlay_text_cell_width(ws),
            self.overlay_text_line_height(ws),
        )
    }

    pub(super) fn sync_modal_editor_scroll(&self, ws: &mut WindowState) {
        let Some(field) = self.modal_text_projection(ws) else {
            return;
        };
        let cw = self.modal_field_cell_width(ws, &field);
        let width = kettle_render::text_field_rects(&field, cw)[1].2;
        if let Some(editor) = modal_editor_mut(ws) {
            editor.ensure_cursor_visible((width / cw).floor().max(1.0) as usize);
        }
    }

    fn settings_edit_chip_rect(&self, ws: &WindowState) -> Option<Rect> {
        if ws.settings_text_edit.is_none()
            || ws.palette_input.is_some()
            || ws.theme_picker_input.is_some()
        {
            return None;
        }
        let set = self.settings_overlay_projection(ws)?;
        let layout = self.settings_layout_for(ws, &set);
        layout
            .rows
            .iter()
            .find(|row| row.index == set.focused_row)
            .map(|row| row.chip_rect)
    }

    /// Where a press reaches the open modal text field to place its caret
    /// (`modal_text_pointer`), the rect that takes the I-beam.
    pub(super) fn modal_text_press_rect(&self, ws: &WindowState) -> Option<Rect> {
        if let Some(chip) = self.settings_edit_chip_rect(ws) {
            return Some(chip);
        }
        let field = self.modal_text_projection(ws)?;
        Some(text_field_press_rect(
            &field,
            self.modal_field_cell_width(ws, &field),
        ))
    }

    pub(super) fn modal_text_pointer(&self, ws: &mut WindowState, press: bool) -> bool {
        if !press && !ws.dragging_modal_editor {
            return false;
        }
        let Some(mut field) = self.modal_text_projection(ws) else {
            ws.dragging_modal_editor = false;
            return false;
        };
        let (x, y) = (ws.cursor.x as f32, ws.cursor.y as f32);
        let reach = self.settings_edit_chip_rect(ws).unwrap_or_else(|| {
            text_field_press_rect(&field, self.modal_field_cell_width(ws, &field))
        });
        if press && !rect_contains(reach, x, y) {
            return false;
        }
        if ws.ime_preedit.is_some() {
            let window = ws.window.clone();
            cancel_modal_pointer_composition(
                ws,
                |allowed| {
                    if let Some(window) = &window {
                        window.set_ime_allowed(allowed);
                    }
                },
                || {
                    #[cfg(target_os = "macos")]
                    if let Some(window) = &window {
                        discard_native_marked_text(window);
                    }
                },
            );
            let Some(committed) = self.modal_text_projection(ws) else {
                return false;
            };
            field = committed;
        }
        let Some(renderer) = ws.renderer.as_mut() else {
            return false;
        };
        let layout = renderer.measure_text_field(&field);
        let (x, y) = (ws.cursor.x as f32, ws.cursor.y as f32);
        let (ex, ey, ew, eh) = layout.editor;
        if press && !field.picker_header && !(x >= ex && x < ex + ew && y >= ey && y < ey + eh) {
            return false;
        }
        let byte = crate::text_editor::nearest_stop_byte(&layout.stops, x).unwrap_or(0);
        let selecting = !press || ws.mods.shift_key();
        if let Some(editor) = modal_editor_mut(ws) {
            editor.set_cursor_at(crate::text_editor::QueryPoint::Byte(byte), selecting);
        }
        ws.dragging_modal_editor = true;
        ws.accessibility_pending = true;
        if let Some(window) = &ws.window {
            window.request_redraw();
        }
        true
    }

    /// The shared editor's keys for every modal text field. The paste
    /// shortcut (`Cmd+V`, `Ctrl+V`, `Ctrl+Shift+V`) reaches the clipboard
    /// here, before the field's own keys: a paste that brought nothing says
    /// why, and one still waiting for the clipboard is delivered later.
    fn modal_editor_key(&mut self, ws: &mut WindowState, key: &Key) -> bool {
        let Some(editor) = modal_editor(ws) else {
            return false;
        };
        let before = editor.text().to_string();
        let modal = top_modal(ws);
        let edit = edit_modal_field(ws, key, self.clipboard.as_mut());
        if let Some(reason) = edit.refused {
            self.notify_paste_refused(ws, reason);
        }
        if let (Some(answer), Some(modal)) = (edit.later, modal) {
            self.await_clipboard(ws, Wait::Field { modal, answer });
        }
        if edit.handled {
            self.modal_edited(ws, &before);
        }
        edit.handled
    }

    /// What follows an edit of a modal field whose text was `before`.
    pub(super) fn modal_edited(&mut self, ws: &mut WindowState, before: &str) {
        let changed = modal_editor(ws).is_some_and(|editor| editor.text() != before);
        if changed {
            mark_settings_edit(ws);
            self.background_edit.cancel_path_check(ws);
            reset_modal_results(ws);
            if ws.global_search_input.is_some() {
                self.refresh_global_search_hits(ws);
            }
            if let Some(nav) = ws.settings_nav.as_mut().filter(|nav| nav.search_focused) {
                nav.reconcile(
                    &crate::settings::categories(&self.gpu_choices, &self.font_choices),
                    &self.cfg,
                    &self.ui_text,
                );
            }
        }
        ws.accessibility_pending = true;
        self.update_ime_cursor_area(ws);
        if let Some(window) = &ws.window {
            window.request_redraw();
        }
    }

    /// Puts the clipboard's late answer into the modal field it was asked
    /// for, which still has the keyboard, or says why nothing came.
    pub(super) fn modal_paste_answer(
        &mut self,
        ws: &mut WindowState,
        pasted: Result<String, arboard::Error>,
    ) {
        let Some(before) = modal_editor(ws).map(|editor| editor.text().to_string()) else {
            return;
        };
        match paste_into_modal_field(ws, pasted) {
            Ok(()) => self.modal_edited(ws, &before),
            Err(reason) => self.notify_paste_refused(ws, reason),
        }
    }

    pub(super) fn confirmation_layout(
        &self,
        ws: &WindowState,
    ) -> Option<kettle_render::ConfirmDialogLayout> {
        let dialog = ws.confirm_dialog.as_ref()?;
        let overlay = confirm_dialog_overlay(dialog, &self.ui_text);
        let window = ws.window.as_ref()?;
        let size = window.inner_size();
        Some(kettle_render::ConfirmDialogLayout::new(
            (size.width as f32, size.height as f32),
            (
                self.overlay_text_cell_width(ws),
                self.overlay_text_line_height(ws),
            ),
            window.scale_factor() as f32,
            &overlay,
        ))
    }

    pub(super) fn confirm_button_hovered(&self, ws: &WindowState) -> bool {
        self.confirmation_layout(ws).is_some_and(|layout| {
            confirm_dialog_button_hit(&layout, ws.cursor.x as f32, ws.cursor.y as f32).is_some()
        })
    }

    pub(super) fn track_confirm_hover(&mut self, ws: &mut WindowState) {
        self.track_confirm_hover_at(ws, ws.native_pointer);
    }

    pub(super) fn track_confirm_hover_at(
        &mut self,
        ws: &mut WindowState,
        pointer: Option<winit::dpi::PhysicalPosition<f64>>,
    ) {
        let hover = pointer.and_then(|pointer| {
            self.confirmation_layout(ws).and_then(|layout| {
                confirm_dialog_button_hit(&layout, pointer.x as f32, pointer.y as f32)
            })
        });
        if hover != ws.confirm_hover {
            ws.confirm_hover = hover;
            if let Some(window) = &ws.window {
                window.request_redraw();
            }
        }
    }

    pub(super) fn confirm_mouse_press(
        &mut self,
        ws: &mut WindowState,
        _event_loop: &ActiveEventLoop,
        bcode: u8,
    ) -> bool {
        if ws.confirm_dialog.is_none() {
            if bcode == 0 {
                ws.confirm_pointer_release = false;
            }
            return false;
        }
        if bcode == 0 {
            ws.confirm_pointer_release = true;
            let armed = self.confirmation_layout(ws).and_then(|layout| {
                let index =
                    confirm_dialog_button_hit(&layout, ws.cursor.x as f32, ws.cursor.y as f32)?;
                Some((index, layout.stop_rect(index)?))
            });
            if let Some(dialog) = ws.confirm_dialog.as_mut() {
                dialog.armed_press = armed;
                dialog.space_pressed = None;
                if let Some((index, _)) = armed {
                    dialog.focus_idx = index;
                }
            }
        }
        ws.accessibility_pending = true;
        if let Some(window) = &ws.window {
            window.request_redraw();
        }
        true
    }

    pub(super) fn confirm_mouse_release(&mut self, ws: &mut WindowState, bcode: u8) -> bool {
        let captured = bcode == 0 && std::mem::take(&mut ws.confirm_pointer_release);
        if !captured && ws.confirm_dialog.is_none() {
            return false;
        }
        if bcode == 0 {
            let armed = ws
                .confirm_dialog
                .as_mut()
                .and_then(|dialog| dialog.armed_press.take());
            let target = self.confirmation_layout(ws).and_then(|layout| {
                confirm_release_target(armed, &layout, ws.cursor.x as f32, ws.cursor.y as f32)
            });
            if let Some(index) = target {
                self.resolve_confirm_button(ws, index);
            }
        }
        if let Some(window) = &ws.window {
            window.request_redraw();
        }
        true
    }

    pub(super) fn resolve_confirm_button(&mut self, ws: &mut WindowState, index: usize) {
        if toggle_confirm_checkbox(ws, index) {
            ws.wheel.reset();
            ws.lane_wheel.reset();
            ws.accessibility_pending = true;
            if let Some(window) = &ws.window {
                window.request_redraw();
            }
            return;
        }
        let persist_never = ws
            .confirm_dialog
            .as_ref()
            .is_some_and(|d| d.dont_ask_again == Some(true));
        match answer_confirm_stop(ws, index) {
            None => {}
            Some(ConfirmFollowUp::Settings(key)) => {
                self.open_settings(ws);
                self.focus_settings_key(ws, key);
            }
            Some(ConfirmFollowUp::Dispatch(action)) => {
                if should_persist_never_on_confirm(&action, persist_never) {
                    self.cfg.ask_before_closing = kettle_config::AskBeforeClosing::Never;
                    let _ = self.persist_pref("ask-before-closing", "never");
                }
                self.dispatch_confirm_action(ws, action);
            }
        }
        ws.wheel.reset();
        ws.lane_wheel.reset();
        ws.accessibility_pending = true;
    }

    pub(super) fn confirm_cancel_press(&self, ws: &mut WindowState) {
        if let Some(dialog) = ws.confirm_dialog.as_mut() {
            dialog.armed_press = None;
            dialog.space_pressed = None;
        }
    }

    pub(super) fn confirm_scroll(&self, ws: &mut WindowState, delta: isize, focus: bool) {
        let Some(layout) = self.confirmation_layout(ws) else {
            return;
        };
        if let Some(dialog) = ws.confirm_dialog.as_mut() {
            dialog.scroll = if focus {
                layout.scroll_to_button(dialog.focus_idx)
            } else {
                layout
                    .scroll_offset
                    .saturating_add_signed(delta)
                    .min(layout.max_scroll)
            };
            dialog.armed_press = None;
        }
        ws.accessibility_pending = true;
        if let Some(window) = &ws.window {
            window.request_redraw();
        }
    }

    pub(super) fn confirm_space_release(&mut self, ws: &mut WindowState, ui_owned: bool) {
        let target = ws.confirm_dialog.as_mut().and_then(|dialog| {
            confirmation_space_release_target(&mut dialog.space_pressed, dialog.focus_idx, ui_owned)
        });
        if let Some(index) = target {
            self.resolve_confirm_button(ws, index);
        }
        if let Some(window) = &ws.window {
            window.request_redraw();
        }
    }

    pub(super) fn install_confirm_dialog(
        &mut self,
        ws: &mut WindowState,
        dialog: ConfirmDialogState,
    ) {
        // A confirmation takes exclusive pointer ownership just like every
        // other modal. Commit a completed selection before ending its gesture;
        // otherwise the visible highlight survives while copy-on-select is
        // silently lost.
        self.finish_selection_gesture(ws);
        ws.card_press = None;
        ws.scrollback_pill_press = None;
        ws.cancel_button_presses();
        ws.tab_hint_peek.suppress();
        ws.dragging_split = None;
        ws.pane_drag = None;
        // The press that opens a question also owns its later release.
        ws.confirm_pointer_release |= ws
            .held_buttons
            .dragging()
            .is_some_and(|held| held.button == 0);
        // A modal ends the terminal's mouse gesture now. Its physical release
        // is consumed later, so send each program its owed release first.
        self.release_held_buttons(ws, |_| true);
        // And the keyboard, from a preview lane holding it.
        self.exit_preview_focus(ws);
        ws.wheel.reset();
        ws.lane_wheel.reset();
        cancel_active_ime_composition(ws);
        ws.confirm_hover = None;
        ws.confirm_dialog = Some(dialog);
        ws.accessibility_pending = true;
    }

    /// Scan the focused pane's visible grid for quick-select targets and
    /// assign each a short label.
    pub(super) fn collect_hints(&mut self, ws: &mut WindowState, preview: bool) -> Vec<HintTarget> {
        use kettle_core::hints;
        use kettle_core::{Column, Dimensions, Line, Point};
        let Some(pane) = ws.mux.active_focus() else {
            return Vec::new();
        };
        let Some(p) = ws.mux.focused() else {
            return Vec::new();
        };
        let Ok(t) = p.term.term.lock() else {
            return Vec::new();
        };
        let g = t.grid();
        let (rows, cols) = (g.screen_lines(), g.columns());
        // Each card the grid shows is a target too, read from the same grid
        // as the text under the same lock, so a scroll or new output since
        // the last frame moves both alike. It is labelled at its first
        // visible cell; text inside it is its marks, not something to pick.
        let mut snap = kettle_render::PaneSnapshot::default();
        snap.capture_with_card_marks(&t, true);
        let offset = i32::try_from(g.display_offset()).unwrap_or(i32::MAX);
        let last_row = i32::try_from(rows).unwrap_or(i32::MAX).saturating_sub(1);
        let cards: Vec<CardCells> = p
            .inline_cards
            .placements(&snap)
            .into_iter()
            .filter(|card| self.media.cards.item(pane, card.nonce).is_some())
            .filter_map(|card| {
                let top = card.line.checked_add(offset)?;
                let bottom = top.checked_add(i32::from(card.rows).max(1) - 1)?;
                if bottom < 0 || top > last_row || cols == 0 {
                    return None;
                }
                let right = (card.column + usize::from(card.columns).max(1) - 1).min(cols - 1);
                Some((
                    (usize::try_from(top.max(0)).ok()?, card.column.min(cols - 1)),
                    (usize::try_from(bottom.min(last_row)).ok()?, right),
                    card.nonce,
                ))
            })
            .collect();
        // Convert each viewport row to its grid-absolute line so hint detection
        // scans the visible rows (including history when scrolled back), not the
        // active screen. Otherwise a label drawn over a visible URL would open
        // the active-screen URL at the same index. `HintTarget.row` stays
        // viewport-relative for label placement.
        let off = g.display_offset();
        let lines: Vec<i32> = (0..rows)
            .map(|r| {
                let base = viewport_point_to_grid(Point::new(Line(r as i32), Column(0)), off);
                base.line.0
            })
            .collect();
        let links =
            kettle_core::links::links_with_cwd(&t, p.term.current_dir_or_native().as_deref());
        let spans = hint_spans_with_links(hints::detect_rows(g, &lines, cols), &links);
        let ends: std::collections::HashMap<_, _> = spans
            .iter()
            .map(|span| ((span.row, span.start), span.end))
            .collect();
        let mut found = hint_targets_with_cards(spans, &cards);
        // Quick select for previews labels only what a lane can show.
        if preview {
            found.retain(|(_, _, what)| hint_previews(what));
        }
        found.sort_by_key(|(row, col, _)| (std::cmp::Reverse(*row), *col));
        let labels = hints::labels(found.len(), hints::ALPHABET);
        let mut occupied = std::collections::HashSet::new();
        found
            .into_iter()
            .zip(labels)
            .map(|((row, col, what), label)| {
                let end = ends.get(&(row, col)).copied().unwrap_or(col);
                let label_col = if matches!(what, HintWhat::Card(_)) {
                    col
                } else {
                    hint_label_column(col, end, label.len(), cols, |column| {
                        g.with_row(Line(lines[row]), |cells| {
                            let cell = &cells[Column(column)];
                            cell.c == ' '
                                && !occupied.contains(&(row, column))
                                && !cards.iter().any(|((top, left), (bottom, right), _)| {
                                    (*top..=*bottom).contains(&row)
                                        && (*left..=*right).contains(&column)
                                })
                                && cell.hyperlink().is_none()
                                && !cell.flags.contains(kettle_core::Flags::WIDE_CHAR_SPACER)
                        })
                    })
                };
                for column in label_col..label_col.saturating_add(label.len()).min(cols) {
                    occupied.insert((row, column));
                }
                HintTarget {
                    row,
                    col: label_col,
                    label,
                    pane,
                    what,
                }
            })
            .collect()
    }

    /// Whether the focused Settings row is a number, which Left/Right step.
    pub(super) fn settings_row_steps(&self, ws: &WindowState) -> bool {
        let Some(nav) = ws.settings_nav.as_ref() else {
            return false;
        };
        crate::settings::categories(&self.gpu_choices, &self.font_choices)
            .get(nav.category)
            .and_then(|category| category.fields.get(nav.field))
            .is_some_and(|field| matches!(field.kind, crate::settings::FieldKind::Number { .. }))
    }

    /// Build the renderer-side settings projection from the live `settings_nav`
    /// and config. Used by the draw path AND the mouse hit-test, so the
    /// painted panel and the clickable regions are computed from one source.
    /// Live cursor preview state while Settings is showing Appearance or a
    /// cursor preference row without an active text/keybind capture.
    fn settings_cursor_preview_for(
        &self,
        ws: &WindowState,
        nav: &crate::settings::SettingsNav,
        active_name: kettle_i18n::Text,
        focused_key: Option<&str>,
    ) -> Option<kettle_render::SettingsCursorPreview> {
        if ws.theme_picker_input.is_some()
            || ws.settings_text_edit.is_some()
            || nav.search_focused
            || nav.capturing
        {
            return None;
        }
        let is_cursor_key = |key: &str| {
            matches!(
                key,
                "cursor-style" | "cursor-blink" | "cursor-blink-timeout" | "cursor-unfocused-style"
            )
        };
        let on_cursor = (active_name == kettle_i18n::Text::SettingsCategoryAppearance
            && nav.filter_query().is_empty())
            || focused_key.is_some_and(is_cursor_key);
        if !on_cursor {
            return None;
        }
        Some(kettle_render::SettingsCursorPreview {
            style: self.cfg.cursor_style,
            unfocused_style: self.cfg.cursor_unfocused_style,
            blink: self.cfg.cursor_blink,
            blink_on: !self.cfg.cursor_blink || !ws.window_focused || ws.blink_on,
            preview_unfocused: focused_key == Some("cursor-unfocused-style"),
        })
    }

    /// Synchronize [`WindowState::settings_previewing_cursor`] before blink
    /// scheduling or overlay projection so Settings live-previews cursor edits.
    pub(super) fn sync_settings_cursor_preview(&self, ws: &mut WindowState) {
        let Some(nav) = ws.settings_nav.as_ref() else {
            ws.settings_previewing_cursor = false;
            return;
        };
        if ws.theme_picker_input.is_some()
            || ws.settings_text_edit.is_some()
            || nav.search_focused
            || nav.capturing
        {
            ws.settings_previewing_cursor = false;
            return;
        }
        let cats = crate::settings::categories(&self.gpu_choices, &self.font_choices);
        let cat = nav.category.min(cats.len().saturating_sub(1));
        let active_name = cats[cat].name;
        let fields = nav.visible_fields_for(&cats, &self.cfg, &self.ui_text);
        let focused_key = nav.focused_result(&cats, &fields).map(|(_, f)| f.key);
        ws.settings_previewing_cursor = self
            .settings_cursor_preview_for(ws, nav, active_name, focused_key)
            .is_some();
    }

    /// The theme picker hides the panel that opened it, so the preview shows on
    /// the whole window and a click cannot reach a row it covers.
    pub(super) fn settings_overlay_projection(
        &self,
        ws: &WindowState,
    ) -> Option<kettle_render::SettingsOverlay> {
        if ws.theme_picker_input.is_some() {
            return None;
        }
        let nav = ws.settings_nav.as_ref()?;
        let cats = crate::settings::categories(&self.gpu_choices, &self.font_choices);
        let cat = nav.category.min(cats.len().saturating_sub(1));
        let active = &cats[cat];
        let tr = &self.ui_text;
        let (label_cols, value_cols) = crate::settings::column_widths(&self.cfg, &cats, tr);
        let fields = nav.visible_fields_for(&cats, &self.cfg, tr);
        let focused = nav.focused_result(&cats, &fields);
        let focused_field = focused.map(|(_, field)| field);
        let focused_key = focused_field.map(|f| f.key);
        let cursor_preview = self.settings_cursor_preview_for(ws, nav, active.name, focused_key);
        let blur = ws
            .native_material
            .as_ref()
            .map_or_else(Default::default, |material| material.blur_state());
        let blur_unavailable = blur == crate::settings::BlurState::Unavailable;
        let context = crate::settings::RowContext {
            blur,
            quick: self.quick_portal_status(),
            gpu_discovery_skipped: self.cpu_only,
            gnome: std::env::var("XDG_CURRENT_DESKTOP")
                .unwrap_or_default()
                .to_ascii_lowercase()
                .contains("gnome"),
        };
        Some(kettle_render::SettingsOverlay {
            categories: cats.iter().map(|c| tr.text(c.name).to_string()).collect(),
            label_cols,
            value_cols,
            active_category: cat,
            background_page: active.name == kettle_i18n::Text::SettingsCategoryBackground,
            cursor_preview,
            search_query: nav.query.text().to_string(),
            search_paused: nav.filter_query().is_empty() && !nav.query.is_empty(),
            search_focused: nav.search_focused,
            search_placeholder: tr
                .text(kettle_i18n::Text::SettingsSearchPlaceholder)
                .to_string(),
            no_matches: tr.text(kettle_i18n::Text::SettingsNoMatches).to_string(),
            scroll_offset: nav.scroll_offset,
            rows: fields
                .iter()
                .enumerate()
                .map(|(index, &(category, i))| {
                    let f = &cats[category].fields[i];
                    // An open inline text edit for this field shows its
                    // editable buffer + a caret instead of the stored value.
                    let editing = ws
                        .settings_text_edit
                        .as_ref()
                        .is_some_and(|e| e.key == f.key);
                    let value = if f.key == "gpu" && self.gpu_discovery_pending {
                        tr.text(kettle_i18n::Text::SettingsValueDetecting)
                            .to_string()
                    } else if f.key == "background-image" && ws.bg_file_picker.is_some() {
                        tr.text(kettle_i18n::Text::SettingsValueChoosing)
                            .to_string()
                    } else if editing {
                        String::new()
                    } else if nav.capturing && focused.is_some_and(|(row, _)| row == index) {
                        // Capture prompt on the focused keybind row, or why
                        // its last key was refused.
                        tr.text(if nav.capture_refused {
                            kettle_i18n::Text::SettingsCaptureNeedsModifier
                        } else {
                            kettle_i18n::Text::SettingsPressChord
                        })
                        .to_string()
                    } else {
                        crate::settings::row_value(f, context.clone(), &self.cfg, tr)
                    };
                    kettle_render::SettingsRow {
                        label: tr.text(f.label).to_string(),
                        description: crate::settings::row_description(
                            f,
                            context.clone(),
                            &self.cfg,
                            tr,
                        ),
                        category,
                        group: cats[category]
                            .groups
                            .iter()
                            .rev()
                            .find(|(_, start)| *start <= i)
                            .map_or(String::new(), |(heading, _)| tr.text(*heading).to_string()),
                        control: match f.kind {
                            crate::settings::FieldKind::Toggle => {
                                kettle_render::SettingsControl::Toggle(crate::settings::read_bool(
                                    &self.cfg, f.key,
                                ))
                            }
                            crate::settings::FieldKind::Choice { .. }
                            | crate::settings::FieldKind::ChoiceOwned { .. } => {
                                kettle_render::SettingsControl::Choice
                            }
                            crate::settings::FieldKind::Number { .. } => {
                                kettle_render::SettingsControl::Number
                            }
                            crate::settings::FieldKind::Text { .. } => {
                                kettle_render::SettingsControl::Text
                            }
                            _ => kettle_render::SettingsControl::Value,
                        },
                        value,
                        disabled: crate::settings::field_disabled(&self.cfg, f.key)
                            || (f.key == "gpu" && self.gpu_discovery_pending),
                        reset: crate::settings::reset_state(&self.cfg, f),
                        step_at_bound: crate::settings::number_step_at_bound(&self.cfg, f),
                        unavailable: context.unavailable(f),
                        value_cols: if crate::settings::is_keybind(f) {
                            0
                        } else {
                            crate::settings::field_value_cols(&self.cfg, f, tr)
                        },
                        toggle_progress: if self.motion_allowed()
                            && matches!(f.kind, crate::settings::FieldKind::Toggle)
                            && !context.unavailable(f)
                        {
                            let now = std::time::Instant::now();
                            ws.settings_toggle_anims
                                .get(f.key)
                                .and_then(|&(from, to, started)| {
                                    crate::window_state::settings_toggle_value_at(
                                        from, to, started, now,
                                    )
                                })
                        } else {
                            None
                        },
                    }
                })
                .collect(),
            focused_row: focused.map_or(0, |(index, _)| index),
            title: settings_title(tr, active.name, nav.filter_query()),
            hints: if ws.settings_text_edit.is_some() {
                super::settings_text::settings_edit_hints(tr)
            } else {
                settings_hints(tr, self.cfg.vim_menu_nav)
            },
            reset_label: tr.text(kettle_i18n::Text::SettingsResetButton).to_string(),
            // Only the painter shows hover (`settings_hover`).
            hover: None,
            reset_name: settings_reset_name(tr, &self.cfg, focused_field),
            footer_note: {
                let graphics =
                    focused.is_some() && active.name == kettle_i18n::Text::SettingsCategoryGraphics;
                let cpu_presenter = ws
                    .renderer
                    .as_ref()
                    .and_then(kettle_render::Renderer::cpu_presenter_name);
                let active_gpu = graphics.then(|| {
                    if let Some(presenter) = cpu_presenter {
                        return tr.settings_active_renderer_cpu(presenter);
                    }
                    self.gpu
                        .as_ref()
                        .map(|g| {
                            let i = g.adapter_info();
                            let backend = match i.backend {
                                "DX12" => "DirectX 12",
                                "GL" => "OpenGL",
                                backend => backend,
                            };
                            tr.settings_active_gpu(&i.name, gpu_kind_text(tr, i.kind), backend)
                        })
                        .unwrap_or_else(|| {
                            tr.text(kettle_i18n::Text::SettingsActiveGpuInitializing)
                                .to_string()
                        })
                });
                let base_note = settings_footer_note(
                    tr,
                    active_gpu.as_deref(),
                    focused_key,
                    blur_unavailable,
                    crate::settings::pending_apply(
                        self.running_graphics.as_ref(),
                        &self.cfg,
                        ws.surface_caps
                            .lacks_for(&self.cfg, blur != crate::settings::BlurState::Unavailable),
                    ),
                    self.language_change_pending(),
                    match focused_key {
                        Some("agent-display-claude-code") => Some(claude_code_note(
                            self.agent_previews_live(),
                            crate::agent_plugin::refusal(),
                        )),
                        Some("agent-display-codex") => Some(codex_note(
                            self.agent_previews_live(),
                            crate::codex_shell::refusal(),
                        )),
                        Some("agent-display-agy") => agy_note(self.agent_previews_live()),
                        _ => Some(self.agent_previews_note()),
                    },
                );
                let bg_error = (active.name == kettle_i18n::Text::SettingsCategoryBackground
                    || focused_key == Some("background-image"))
                .then(|| {
                    (self.cfg.background_type == kettle_config::BackgroundType::Image
                        && !self.cfg.background_image.trim().is_empty())
                    .then(|| {
                        ws.renderer
                            .as_ref()
                            .and_then(|r| r.bg_image_error(&self.cfg.background_image))
                            .map(|err| tr.text(background_image_error_note(err)))
                    })
                    .flatten()
                })
                .flatten();
                append_footer_note(base_note, bg_error)
            },
        })
    }

    /// The Settings layout this window paints and hit-tests.
    fn settings_layout_for(
        &self,
        ws: &WindowState,
        set: &kettle_render::SettingsOverlay,
    ) -> kettle_render::SettingsLayout {
        let (cw, _) = self.menu_cell(ws);
        let (sw, sh) = ws
            .renderer
            .as_ref()
            .map(|r| {
                let (w, h) = r.surface_size();
                (w as f32, h as f32)
            })
            .unwrap_or((800.0, 600.0));
        kettle_render::settings_layout(
            set,
            (cw, self.overlay_text_line_height(ws)),
            (sw, sh),
            self.overlay_text_cell_width(ws),
            ws.window
                .as_ref()
                .map_or(1.0, |window| window.scale_factor() as f32),
        )
    }

    /// What the window's own pointer is over in Settings, for its hover
    /// feedback alone: the keyboard focus never follows it. `None` while
    /// [`settings_hover_shows`] says no, and for a pointer outside the
    /// window or one a control client moves.
    pub(super) fn settings_hover(
        &self,
        ws: &WindowState,
        set: &kettle_render::SettingsOverlay,
    ) -> Option<kettle_render::SettingsHover> {
        if ws.settings_scrollbar_drag.is_some() {
            return Some(kettle_render::SettingsHover::Scrollbar);
        }
        let pointer = ws.native_pointer.filter(|_| settings_hover_shows(ws))?;
        self.settings_layout_for(ws, set)
            .hover_at(set, (pointer.x as f32, pointer.y as f32))
    }

    /// Repaint Settings when the pointer moves onto or off a row, choice,
    /// Reset or category, compared with the hover last painted, which a
    /// redraw for a key or a scroll under a still pointer also sets. Only
    /// the paint changes. Returns the computed hover so `CursorMoved` can
    /// reuse it for cursor-icon sync without projecting Settings twice.
    pub(super) fn track_settings_hover(
        &mut self,
        ws: &mut WindowState,
    ) -> Option<kettle_render::SettingsHover> {
        let hover = self
            .settings_overlay_projection(ws)
            .and_then(|set| self.settings_hover(ws, &set));
        if hover != ws.settings_hover {
            ws.reuse_pane_snapshots_once = true;
            if let Some(window) = &ws.window {
                window.request_redraw();
            }
        }
        hover
    }

    /// Handle a mouse interaction with the settings overlay. `dir` is
    /// the adjust direction for a field (left-click `+1`, right-click `-1`,
    /// wheel `±1`); a category-tab hit switches category. `is_click` (vs a wheel)
    /// makes a hit OUTSIDE the panel close settings and makes inert hits consume
    /// the event; a wheel outside/inert is left for the modal swallow so a stray
    /// scroll can't dismiss the panel. Returns `true` if the event was consumed.
    pub(super) fn drag_settings_scrollbar(&mut self, ws: &mut WindowState) -> bool {
        let Some(grab_offset) = ws.settings_scrollbar_drag else {
            return false;
        };
        if ws.settings_nav.is_none() {
            ws.settings_scrollbar_drag = None;
            return false;
        }
        let Some(set) = self.settings_overlay_projection(ws) else {
            return true;
        };
        let layout = self.settings_layout_for(ws, &set);
        if let Some(sb) = kettle_render::settings_scrollbar_geometry(&layout, set.rows.len()) {
            let next = kettle_render::settings_scrollbar_offset_for_y(
                &sb,
                ws.cursor.y as f32,
                grab_offset,
            );
            if let Some(nav) = ws.settings_nav.as_mut()
                && nav.scroll_offset != Some(next)
            {
                nav.scroll_offset = Some(next);
                ws.accessibility_pending = true;
                if let Some(window) = &ws.window {
                    window.request_redraw();
                }
            }
        }
        true
    }

    pub(super) fn settings_mouse(
        &mut self,
        ws: &mut WindowState,
        dir: i32,
        is_click: bool,
    ) -> bool {
        if ws.settings_nav.is_none() {
            return false;
        }
        if ws.settings_text_edit.is_some()
            || ws.settings_nav.as_ref().is_some_and(|nav| nav.capturing)
        {
            if is_click {
                // Keep unsaved inline text intact when secondary-clicking
                // inside the active text editor box (including chip padding).
                if ws.settings_text_edit.is_some()
                    && dir < 0
                    && self.modal_text_press_rect(ws).is_some_and(|rect| {
                        rect_contains(rect, ws.cursor.x as f32, ws.cursor.y as f32)
                    })
                {
                    return true;
                }
                // Primary-clicking the focused row's Reset button while editing
                // discards the draft and resets the row instead of saving it.
                let reset_row = (dir > 0 && ws.settings_text_edit.is_some())
                    .then(|| self.settings_overlay_projection(ws))
                    .flatten()
                    .and_then(|set| {
                        let layout = self.settings_layout_for(ws, &set);
                        match layout.pointer_hit((ws.cursor.x as f32, ws.cursor.y as f32), None) {
                            kettle_render::SettingsHit::Reset(idx) if idx == set.focused_row => {
                                Some(idx)
                            }
                            _ => None,
                        }
                    });
                self.background_edit.cancel_path_check(ws);
                if reset_row.is_none() && dir > 0 && !self.try_commit_settings_number_edit(ws) {
                    if let Some(w) = &ws.window {
                        w.request_redraw();
                    }
                    return true;
                }
                ws.settings_text_edit = None;
                if let Some(nav) = ws.settings_nav.as_mut() {
                    nav.capturing = false;
                    nav.capture_refused = false;
                }
                cancel_active_ime_composition(ws);
                end_modal_composition(ws);
                if let Some(idx) = reset_row {
                    let cats = crate::settings::categories(&self.gpu_choices, &self.font_choices);
                    let identity = ws.settings_nav.as_mut().and_then(|nav| {
                        nav.apply_hit(
                            &cats,
                            &self.cfg,
                            &self.ui_text,
                            kettle_render::SettingsHit::Reset(idx),
                        )
                    });
                    if let Some((cat, fld)) = identity {
                        self.settings_reset(ws, &cats, cat, fld);
                    }
                }
                ws.accessibility_pending = true;
            }
            if let Some(w) = &ws.window {
                w.request_redraw();
            }
            return true;
        }
        let Some(set) = self.settings_overlay_projection(ws) else {
            return false;
        };
        let (mx, my) = (ws.cursor.x as f32, ws.cursor.y as f32);
        let layout = self.settings_layout_for(ws, &set);
        if is_click
            && dir > 0
            && let Some(sb) = kettle_render::settings_scrollbar_geometry(&layout, set.rows.len())
            && rect_contains(sb.hit_track, mx, my)
        {
            let on_thumb = my >= sb.thumb.1 && my <= sb.thumb.1 + sb.thumb.3;
            let grab_offset = if on_thumb {
                my - sb.thumb.1
            } else {
                sb.thumb.3 * 0.5
            };
            ws.settings_scrollbar_drag = Some(grab_offset);
            if !on_thumb {
                let next = kettle_render::settings_scrollbar_offset_for_y(&sb, my, grab_offset);
                if let Some(nav) = ws.settings_nav.as_mut() {
                    nav.scroll_offset = Some(next);
                    ws.accessibility_pending = true;
                }
            }
            if let Some(window) = &ws.window {
                window.request_redraw();
            }
            return true;
        }
        if !is_click && rect_contains(layout.content_rect, mx, my) && layout.max_first > 0 {
            if let Some(nav) = ws.settings_nav.as_mut() {
                let cur = nav.scroll_offset.unwrap_or(layout.first_row);
                let next = cur
                    .saturating_add_signed(-(dir.signum() as isize))
                    .min(layout.max_first);
                if next != cur || nav.scroll_offset != Some(next) {
                    nav.scroll_offset = Some(next);
                    ws.accessibility_pending = true;
                    if let Some(window) = &ws.window {
                        window.request_redraw();
                    }
                }
            }
            return true;
        }
        // Off a primary click, the Reset chip is part of its row.
        let hit = match layout.pointer_hit((mx, my), (!is_click).then_some(dir)) {
            kettle_render::SettingsHit::Reset(index)
                if crate::settings::reset_pointer(is_click, dir)
                    == crate::settings::ResetPointer::Row =>
            {
                kettle_render::SettingsHit::Field(index)
            }
            hit => hit,
        };
        if ws
            .settings_nav
            .as_ref()
            .is_some_and(|nav| nav.search_focused)
            && !matches!(
                hit,
                kettle_render::SettingsHit::Search | kettle_render::SettingsHit::Inert
            )
        {
            let window = ws.window.clone();
            cancel_modal_pointer_composition(
                ws,
                |allowed| {
                    if let Some(window) = &window {
                        window.set_ime_allowed(allowed);
                    }
                },
                || {
                    #[cfg(target_os = "macos")]
                    if let Some(window) = &window {
                        discard_native_marked_text(window);
                    }
                },
            );
        }
        match hit {
            kettle_render::SettingsHit::Outside => {
                if !is_click {
                    return false; // let a stray wheel fall through to the swallow
                }
                self.cancel_background_file_picker(ws);
                ws.settings_nav = None;
            }
            kettle_render::SettingsHit::Inert => {
                if !is_click {
                    return false;
                }
            }
            hit
            @ (kettle_render::SettingsHit::Search | kettle_render::SettingsHit::Category(_)) => {
                if (is_click || matches!(hit, kettle_render::SettingsHit::Category(_)))
                    && let Some(nav) = ws.settings_nav.as_mut()
                {
                    nav.apply_hit(
                        &crate::settings::categories(&self.gpu_choices, &self.font_choices),
                        &self.cfg,
                        &self.ui_text,
                        hit,
                    );
                }
            }
            kettle_render::SettingsHit::Reset(_) => {
                // Focus the row and reset it; it never cycles. At its default
                // (a disabled chip) the click only focuses the row.
                let cats = crate::settings::categories(&self.gpu_choices, &self.font_choices);
                let identity = ws
                    .settings_nav
                    .as_mut()
                    .and_then(|nav| nav.apply_hit(&cats, &self.cfg, &self.ui_text, hit));
                if let Some((cat, f)) = identity {
                    if let Some(nav) = ws.settings_nav.as_mut() {
                        nav.capturing = false;
                    }
                    self.settings_reset(ws, &cats, cat, f);
                }
            }
            kettle_render::SettingsHit::Field(visible_idx) => {
                // A chevron steps the way it points, whichever button
                // pressed it; elsewhere a right click steps back.
                let choice_dir = if is_click {
                    layout.choice_click_direction(&set, visible_idx, (mx, my))
                } else {
                    None
                };
                let blocked_step = is_click
                    && choice_dir.is_none()
                    && set.rows.get(visible_idx).is_some_and(|data| data.steps())
                    && layout
                        .rows
                        .iter()
                        .find(|row| row.index == visible_idx)
                        .is_some_and(|row| {
                            [-1, 1]
                                .into_iter()
                                .any(|d| rect_contains(row.choice_step_rect(d), mx, my))
                        });
                let chip_hit = layout
                    .rows
                    .iter()
                    .find(|row| row.index == visible_idx)
                    .is_some_and(|row| rect_contains(row.chip_rect, mx, my));
                let cats = crate::settings::categories(&self.gpu_choices, &self.font_choices);
                let identity = ws.settings_nav.as_mut().and_then(|nav| {
                    nav.apply_hit(
                        &cats,
                        &self.cfg,
                        &self.ui_text,
                        kettle_render::SettingsHit::Field(visible_idx),
                    )
                });
                if let Some((cat, f)) = identity {
                    let key = cats[cat].fields[f].key;
                    // A dimmed/inapplicable row is a no-op (but consumes the click).
                    if !crate::settings::field_disabled(&self.cfg, key)
                        && !(key == "gpu" && self.gpu_discovery_pending)
                    {
                        if let Some(nav) = ws.settings_nav.as_mut() {
                            nav.field = f;
                            nav.capturing = false;
                        }
                        let pointer = SettingsFieldPointer {
                            is_click,
                            dir,
                            choice_dir,
                            chip_hit,
                        };
                        if !blocked_step
                            && let Some(dir) =
                                settings_field_pointer_dir(&cats[cat].fields[f], pointer)
                        {
                            self.settings_adjust(ws, &cats, cat, f, dir);
                        }
                    }
                }
            }
        }
        ws.accessibility_pending = true;
        self.update_ime_cursor_area(ws);
        if let Some(w) = &ws.window {
            w.request_redraw();
        }
        true
    }

    /// Raise the `ask-before-closing` prompt if the policy calls for one.
    ///
    /// Returns `true` when the prompt is up and the caller must abandon its
    /// close, `false` when the close should go ahead untouched. Every close
    /// ACTION routes through here so none of them can drift out of step: the
    /// tab-bar ✕, middle-click, and the three close actions all ask the same
    /// question the same way.
    ///
    /// The titlebar ✕ and Alt+F4 are the exception. They are OS window-destroy
    /// requests rather than Kettle commands, so `WindowEvent::CloseRequested`
    /// reaches this only when [`titlebar_close_consults_policy`] allows it:
    /// under `always` or the default `busy`, or for a one-pane window under
    /// `busy-or-multiple`.
    pub(super) fn confirm_close(
        &mut self,
        ws: &mut WindowState,
        scope: usize,
        busy: usize,
        on_confirm: ConfirmAction,
    ) -> bool {
        let panes = panes_in_close_scope(ws, &on_confirm);
        let configured_shell = self.cfg.shell.as_deref();
        // Lazy PTY sample across all closed panes; short-circuits on the first busy pane.
        let sample = std::cell::OnceCell::new();
        let sample_job = || -> (LonePaneJob, Option<u32>) {
            *sample.get_or_init(|| {
                close_scope_job(
                    panes.iter().map(|id| ws.mux.panes.get(id)),
                    |pane| pane.held,
                    |pane| sample_lone_pane_job(&pane.term, pane.path_argv(), configured_shell),
                    |pane| pane.term.shell_idle(),
                )
            })
        };
        let prompt =
            close_needs_prompt(self.cfg.ask_before_closing, scope, busy, || sample_job().0);
        if !prompt {
            return false;
        }
        // Program name only (never args, never logged).
        #[cfg(unix)]
        let program = if scope == 1 {
            sample_job().1.and_then(|pid| {
                busy_program_label(
                    pid,
                    kettle_remote::process_argv,
                    &read_etc_shells(),
                    configured_shell,
                )
            })
        } else {
            None
        };
        #[cfg(not(unix))]
        let program: Option<String> = None;
        let body = close_dialog_body(&self.ui_text, &on_confirm, scope, program.as_deref());
        use kettle_i18n::Text;
        let (title, affirmative) = match &on_confirm {
            ConfirmAction::CloseWindow { .. } => (
                Text::ConfirmTitleCloseWindow,
                Text::ConfirmButtonCloseWindow,
            ),
            ConfirmAction::CloseTabHolding(_) => {
                (Text::ConfirmTitleCloseTab, Text::ConfirmButtonCloseTab)
            }
            ConfirmAction::CloseOtherTabs { .. } => (
                Text::ConfirmTitleCloseOtherTabs,
                Text::ConfirmButtonCloseOtherTabs,
            ),
            ConfirmAction::ClosePane(_) => {
                (Text::ConfirmTitleClosePane, Text::ConfirmButtonClosePane)
            }
            ConfirmAction::RebindKeybind { .. }
            | ConfirmAction::ResetKeybind { .. }
            | ConfirmAction::Paste { .. }
            | ConfirmAction::ReplaceSshHost { .. }
            | ConfirmAction::RemoveSshHost { .. } => return false,
        };
        self.close_all_modals(ws);
        self.install_confirm_dialog(
            ws,
            ConfirmDialogState {
                heading: self.ui_text.text(title).to_string(),
                body,
                buttons: vec![
                    ConfirmButton::Cancel,
                    ConfirmButton::Confirm {
                        label: self.ui_text.text(affirmative).to_string(),
                        destructive: true,
                    },
                ],
                focus_idx: 0, // Cancel — safe default.
                on_confirm,
                scroll: 0,
                armed_press: None,
                space_pressed: None,
                paste: None,
                dont_ask_again: Some(false),
            },
        );
        if let Some(w) = &ws.window {
            w.request_redraw();
        }
        true
    }

    /// Carry out the accepted confirmation action. Only a paste can end in
    /// another question: one whose recipient left bracketed paste since the
    /// question was asked (`text_paste_dispatch`).
    pub(super) fn dispatch_confirm_action(&mut self, ws: &mut WindowState, action: ConfirmAction) {
        self.dispatch_confirm_action_arms(ws, action);
        self.hoover_groups(ws);
        // Resize, as `handle_action`'s tail does for every keybind and menu
        // action. A confirmed pane or tab close collapses the layout, and
        // without this the surviving PTYs keep their old rows and columns, so
        // the shell draws into part of its pane with dead space around it and
        // typing does not heal it.
        //
        // It lives here rather than in the arms so a new arm cannot forget it.
        // A window on its way out has nothing left to resize.
        if !self.window_close_pending(ws.seq) {
            self.resize_all(ws);
        }
    }

    pub(super) fn cancel_confirm_dialog(&mut self, ws: &mut WindowState) {
        cancel_confirm_dialog_in(ws);
    }

    pub(super) fn dispatch_confirm_action_arms(
        &mut self,
        ws: &mut WindowState,
        action: ConfirmAction,
    ) {
        match action {
            ConfirmAction::CloseWindow { drop_panes } => {
                // Carries the requester's intent: confirming a `close_window`
                // action must still clear the session, and confirming a
                // titlebar close must still leave it restorable. Without this
                // the answer depended on whether the prompt happened to
                // appear.
                self.close_window_now(ws, drop_panes);
            }
            ConfirmAction::CloseTabHolding(panes) => {
                // Re-resolve the tab now: the prompt may have been on screen
                // for a while, and an exiting shell can drop a tab and shift
                // every index after it. `None` means the tab this prompt was
                // about is already gone, so there is nothing left to close.
                let Some(idx) = ws.mux.tab_index_of_any_pane(&panes) else {
                    if let Some(w) = &ws.window {
                        w.request_redraw();
                    }
                    return;
                };
                let last = ws.mux.close_tab_at(idx);
                self.fire_tab_close_event(ws, idx);
                self.save_session(ws);
                if last {
                    self.request_window_close(ws.seq);
                    return;
                }
                if let Some(w) = &ws.window {
                    w.request_redraw();
                }
            }
            ConfirmAction::CloseOtherTabs { keep, panes } => {
                self.close_other_tabs_now(ws, &keep, &panes);
            }
            ConfirmAction::ClosePane(target) => {
                // Close the pane the PROMPT was about, not whatever happens to
                // be focused now. While the prompt was up the target's own
                // shell may have exited and promoted a sibling into focus —
                // confirming then closed the sibling, which can be a tmux or
                // agent session the user never selected. A target that is
                // already gone means there is nothing left to close.
                // Re-focusing the target moves the ACTIVE TAB to wherever it
                // lives. If the user changed tabs while the prompt was up (the
                // ctl API can, even with a modal on screen), snapping them back
                // to the closed pane's tab is not something they asked for —
                // so remember where they were and put them back.
                let viewing = ws.mux.tab_anchor_panes(ws.mux.active);
                if !ws.mux.focus_pane(target) {
                    if let Some(w) = &ws.window {
                        w.request_redraw();
                    }
                    return;
                }
                self.fire_pane_close_event(ws, target);
                let was_last = ws.mux.close_focused();
                // Resolve the viewed tab again after a removal shifts indices.
                if let Some(viewing) = ws.mux.tab_index_of_any_pane(&viewing) {
                    ws.mux.active = viewing;
                }
                // Honor close_focused()'s return like the
                // keybind ClosePane path — `true` means the last pane closed,
                // so exit; otherwise redraw the collapsed layout (the renderer
                // cache + focus id are stale until a frame is scheduled).
                if was_last {
                    self.save_session(ws);
                    self.request_window_close(ws.seq);
                    return;
                }
                self.save_session(ws);
                if let Some(w) = &ws.window {
                    w.request_redraw();
                }
            }
            // One snapshot of the recipients' modes judges the answer and
            // encodes the paste (`text_paste_dispatch`).
            answer @ ConfirmAction::Paste { .. } => self.answer_text_paste(ws, answer),
            ConfirmAction::RebindKeybind {
                trig,
                act,
                action_name,
            } => {
                self.apply_keybind_rebind(trig, act, action_name);
                self.reconcile_settings_nav(ws);
                ws.accessibility_pending = true;
                if let Some(window) = &ws.window {
                    window.request_redraw();
                }
            }
            ConfirmAction::ResetKeybind { action_name } => {
                self.perform_reset_keybind(ws, action_name);
            }
            action @ (ConfirmAction::ReplaceSshHost { .. }
            | ConfirmAction::RemoveSshHost { .. }) => {
                self.run_ssh_host_confirm(ws, action);
            }
        }
    }

    /// Route a key through the same confirmation state machine used by real
    /// winit keyboard events. Unsupported keys are swallowed by the modal.
    pub(super) fn confirm_dialog_key(
        &mut self,
        ws: &mut WindowState,
        key: &Key,
        _event_loop: &ActiveEventLoop,
    ) {
        let layout = self.confirmation_layout(ws);
        let Some(outcome) = ws.confirm_dialog.as_ref().map(|dialog| {
            confirm_key_outcome(
                dialog,
                key,
                ws.mods,
                ConfirmKeyContext {
                    vim_menu_nav: self.cfg.vim_menu_nav,
                    stacked: layout.as_ref().is_some_and(|layout| layout.stacked),
                    macos: cfg!(target_os = "macos"),
                },
            )
        }) else {
            return;
        };
        match outcome {
            ConfirmKeyOutcome::Ignore => return,
            ConfirmKeyOutcome::Arm => {
                if let Some(dialog) = ws.confirm_dialog.as_mut() {
                    dialog.space_pressed = Some(dialog.focus_idx);
                    dialog.armed_press = None;
                }
            }
            ConfirmKeyOutcome::Activate(index) => self.resolve_confirm_button(ws, index),
            ConfirmKeyOutcome::Focus(index) => {
                if let Some(dialog) = ws.confirm_dialog.as_mut() {
                    dialog.focus_idx = index;
                    dialog.space_pressed = None;
                    dialog.armed_press = None;
                }
                self.confirm_scroll(ws, 0, true);
            }
            ConfirmKeyOutcome::Scroll(scroll) => {
                let page = layout.as_ref().map_or(1, |layout| {
                    (layout.body_rect.3 / layout.body_line).floor().max(1.0) as isize
                });
                let delta = match scroll {
                    ConfirmScroll::Lines(lines) => lines,
                    ConfirmScroll::Pages(pages) => pages.saturating_mul(page),
                    ConfirmScroll::HalfPages(halves) => halves.saturating_mul((page / 2).max(1)),
                    ConfirmScroll::Start => isize::MIN,
                    ConfirmScroll::End => isize::MAX,
                };
                self.confirm_scroll(ws, delta, false);
            }
            ConfirmKeyOutcome::Cancel => self.cancel_confirm_dialog(ws),
        }
        ws.accessibility_pending = true;
        if let Some(window) = &ws.window {
            window.request_redraw();
        }
    }

    pub(super) fn confirm_wheel(&self, ws: &mut WindowState, lines: i32) -> bool {
        let Some(layout) = self.confirmation_layout(ws) else {
            return false;
        };
        let viewport = if layout.whole_scroll {
            layout.rect
        } else {
            layout.body_rect
        };
        if rect_contains(viewport, ws.cursor.x as f32, ws.cursor.y as f32) {
            self.confirm_scroll(ws, lines.saturating_neg() as isize, false);
        }
        true
    }

    /// Key handling for the title-edit overlay (`Edit tab/window/pane title`
    /// and `Edit pane group`). Esc cancels, Enter applies via
    /// [`Self::apply_title_edit`]; editing and clipboard commands use the shared
    /// editor, and printable input replaces the selection or inserts at the caret.
    ///
    /// Shared by the `KeyboardInput` arm and `dispatch_ui_key`, so end-to-end
    /// tests type into this modal through the same rules as a real keystroke.
    pub(super) fn title_edit_key(&mut self, ws: &mut WindowState, key: &Key, text: Option<&str>) {
        if self.modal_editor_key(ws, key) {
            return;
        }
        match key {
            Key::Named(NamedKey::Escape) => {
                // The chrome strip `tab_bar_h` materialised for this modal
                // disappears now, so the content rectangle changes and the PTYs
                // must follow it.
                ws.editing_title = None;
                ws.pending_resize = true;
            }
            Key::Named(NamedKey::Enter) => {
                self.apply_title_edit(ws);
            }
            _ => {
                if let Some(s) = crate::modal_input::accept_text(text, ws.mods)
                    && let Some(state) = ws.editing_title.as_mut()
                {
                    crate::modal_input::push_text(&mut state.input, s);
                }
            }
        }
    }

    /// Command-palette key handling: fuzzy-filter as you type, `Tab`/`↑↓`
    /// to move the selection, `Enter` to run it, `Esc` to cancel.
    /// Quick-select hint key handling: type the label of a target to act on
    /// it (open URLs, copy paths/hashes/IPs); `Esc` cancels.
    /// Vi-mode key dispatcher backed by alacritty_terminal's native vi cursor
    /// and selection. The engine owns scrollback/reflow coordinates and keeps
    /// them stable as output rotates or evicts history.
    pub(super) fn vi_mode_key(&mut self, ws: &mut WindowState, key: &Key, text: Option<&str>) {
        if matches!(key, Key::Named(NamedKey::Escape)) {
            self.exit_vi_mode(ws);
            return;
        }
        let Some(owner) = ws.vi_mode else {
            return;
        };
        let Some(pane) = ws.mux.panes.get(&owner.pane_id) else {
            ws.vi_mode = None;
            return;
        };
        let mut term = pane
            .term
            .term
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !term.mode().contains(kettle_core::TermMode::VI) {
            drop(term);
            ws.vi_mode = None;
            return;
        }

        {
            use kettle_core::Dimensions as _;
            if let Some(lines) = vi_scroll_lines(key, ws.mods, term.screen_lines()) {
                // The cursor keeps its place on screen as the view scrolls,
                // as in vim and Alacritty.
                let cursor = term.vi_mode_cursor.scroll(&*term, lines);
                term.vi_mode_cursor = cursor;
                term.scroll_display(kettle_core::Scroll::Delta(lines));
                return;
            }
        }
        let ch = crate::modal_input::accept_text(text, ws.mods)
            .and_then(|s| s.chars().next())
            .unwrap_or('\0');
        let motion = match (ch, key) {
            ('h', _) | ('\0', Key::Named(NamedKey::ArrowLeft)) => Some(kettle_core::ViMotion::Left),
            ('l', _) | ('\0', Key::Named(NamedKey::ArrowRight)) => {
                Some(kettle_core::ViMotion::Right)
            }
            ('k', _) | ('\0', Key::Named(NamedKey::ArrowUp)) => Some(kettle_core::ViMotion::Up),
            ('j', _) | ('\0', Key::Named(NamedKey::ArrowDown)) => Some(kettle_core::ViMotion::Down),
            ('0', _) | ('\0', Key::Named(NamedKey::Home)) => Some(kettle_core::ViMotion::First),
            ('^', _) => Some(kettle_core::ViMotion::FirstOccupied),
            ('$', _) | ('\0', Key::Named(NamedKey::End)) => Some(kettle_core::ViMotion::Last),
            ('H', _) => Some(kettle_core::ViMotion::High),
            ('M', _) => Some(kettle_core::ViMotion::Middle),
            ('L', _) => Some(kettle_core::ViMotion::Low),
            ('b', _) => Some(kettle_core::ViMotion::WordLeft),
            ('w', _) => Some(kettle_core::ViMotion::WordRight),
            ('e', _) => Some(kettle_core::ViMotion::WordRightEnd),
            ('B', _) => Some(kettle_core::ViMotion::SemanticLeft),
            ('W', _) => Some(kettle_core::ViMotion::SemanticRight),
            ('E', _) => Some(kettle_core::ViMotion::SemanticRightEnd),
            ('%', _) => Some(kettle_core::ViMotion::Bracket),
            ('{', _) => Some(kettle_core::ViMotion::ParagraphUp),
            ('}', _) => Some(kettle_core::ViMotion::ParagraphDown),
            _ => None,
        };
        if let Some(motion) = motion {
            term.vi_motion(motion);
            return;
        }

        if let Some(kind) = vi_visual_kind(key, ch, ws.mods) {
            let cursor = term.vi_mode_cursor.point;
            let visual = toggle_vi_visual(&mut term.selection, owner.visual, kind, cursor);
            if let Some(state) = ws.vi_mode.as_mut() {
                state.visual = visual;
            }
            return;
        }

        match ch {
            'g' => {
                use kettle_core::Dimensions as _;
                let point = kettle_core::Point::new(term.topmost_line(), kettle_core::Column(0));
                term.vi_goto_point(point);
            }
            'G' => {
                use kettle_core::Dimensions as _;
                let point = kettle_core::Point::new(term.bottommost_line(), kettle_core::Column(0));
                term.vi_goto_point(point);
            }
            'y' => {
                let yanked = if owner.visual {
                    match kettle_core::selection_text_for_copy(
                        &term,
                        16 * 1024 * 1024,
                        self.cfg.copy_trim_whitespace,
                    ) {
                        Ok(text) => text.unwrap_or_default(),
                        Err(_) => {
                            log::warn!("vi-mode yank: selection exceeds the 16 MiB limit");
                            return;
                        }
                    }
                } else {
                    String::new()
                };
                drop(term);
                let yanked = match kettle_core::scrub_card_markers(yanked) {
                    Ok(text) => text,
                    Err(error) => {
                        log::warn!("vi-mode yank: could not prepare text: {error}");
                        return;
                    }
                };
                if !yanked.is_empty() {
                    let Some(clip) = self.clipboard.as_mut() else {
                        log::warn!(
                            "vi-mode yank: clipboard unavailable (selection of {} bytes not copied)",
                            yanked.len()
                        );
                        return;
                    };
                    if let Err(error) = clip.set_text(yanked) {
                        log::warn!("vi-mode yank: clipboard set_text failed: {error}");
                        return;
                    }
                }
                let Ok(mut term) = pane.term.term.lock() else {
                    return;
                };
                term.selection = None;
                term.toggle_vi_mode();
                drop(term);
                ws.vi_mode = None;
            }
            _ => {}
        }
    }

    pub(super) fn hint_key(&mut self, ws: &mut WindowState, key: &Key, text: Option<&str>) {
        match key {
            Key::Named(NamedKey::Escape) => {
                ws.hint_state = None;
                self.reset_blink_phase(ws);
            }
            Key::Named(NamedKey::Backspace) => {
                if let Some((_, typed)) = ws.hint_state.as_mut() {
                    typed.pop();
                }
            }
            _ => {
                let Some(ch) = crate::modal_input::accept_text(text, ws.mods)
                    .and_then(|t| t.chars().next())
                    .filter(|c| c.is_ascii_alphabetic())
                    .map(|c| c.to_ascii_lowercase())
                else {
                    return;
                };
                // Extend the typed prefix only if it still matches a label.
                let chosen = {
                    let Some((targets, typed)) = ws.hint_state.as_mut() else {
                        return;
                    };
                    let cand = format!("{typed}{ch}");
                    if targets.iter().any(|t| t.label.starts_with(&cand)) {
                        *typed = cand;
                    }
                    let exact: Vec<&HintTarget> =
                        targets.iter().filter(|t| t.label == *typed).collect();
                    (exact.len() == 1).then(|| exact[0].clone())
                };
                if let Some(h) = chosen {
                    ws.hint_state = None;
                    // A label typed with Shift picks the other action. The
                    // modifier, not the letter's case, so Caps Lock is not Shift.
                    let alternate = ws.mods.shift_key();
                    self.act_hint(ws, &h, alternate);
                }
            }
        }
    }

    pub(super) fn act_hint(&mut self, ws: &mut WindowState, h: &HintTarget, alternate: bool) {
        // Quick select for previews previews what was picked, its pane's
        // gate permitting, from the pane's own directory.
        if std::mem::take(&mut ws.hint_preview) {
            if !hint_previews(&h.what) {
                return;
            }
            if let HintWhat::Text { kind, text, .. } = &h.what {
                let url = match kind {
                    kettle_core::hints::Kind::Url => Some(text.clone()),
                    _ => hint_path_url(
                        text,
                        ws.mux
                            .panes
                            .get(&h.pane)
                            .and_then(|pane| pane.term.current_dir_or_native())
                            .as_deref(),
                        crate::mux::home_dir_string().as_deref(),
                    ),
                };
                let tr = self.ui_text;
                match url {
                    Some(url) => self.preview_pane_link(ws, h.pane, &url),
                    None => fire_notify(
                        tr.text(kettle_i18n::Text::NotifyTitlePreviewFailed),
                        tr.text(kettle_i18n::Text::NotifyBodyPreviewUnplaced),
                    ),
                }
            }
            return;
        }
        let (kind, text, bounded) = match &h.what {
            // A card opens its item in the viewer, Shift or not.
            HintWhat::Card(nonce) => {
                self.open_card(ws, h.pane, *nonce);
                return;
            }
            HintWhat::Text {
                kind,
                text,
                bounded,
            } => (*kind, text, *bounded),
        };
        let pane = ws.mux.panes.get(&h.pane);
        // A pane that exited took its directory with it, so nothing local can
        // be resolved for it, and a remote pane's paths name files elsewhere.
        // Behind a multiplexer the path opens once the user confirms (see
        // `open_pane_link`).
        let remote = matches!(pane.map(pane_path_origin), None | Some(PathOrigin::Remote));
        let action = hint_action(kind, alternate, remote || !bounded);
        let path_url = match action {
            HintAction::OpenPath => hint_path_url(
                text,
                pane.and_then(|pane| pane.term.current_dir_or_native())
                    .as_deref(),
                crate::mux::home_dir_string().as_deref(),
            ),
            _ => None,
        };
        match (action, path_url) {
            // Route through open_pane_link so a hint honors the pane's origin,
            // the URL safety check, Lua URL handlers and the custom URL
            // handler, like a click.
            (HintAction::OpenUrl, _) => self.open_pane_link(ws, Some(h.pane), text),
            (HintAction::OpenPath, Some(url)) => self.open_pane_link(ws, Some(h.pane), &url),
            // A path Kettle will not open (a climb with `..`, an unknown base,
            // any path on Windows) is copied instead, as for a plain label.
            (HintAction::OpenPath, None) | (HintAction::Copy, _) => {
                if let Some(cb) = self.clipboard.as_mut()
                    && let Err(e) = cb.set_text(text.clone())
                {
                    // Log instead of silently swallowing.
                    log::warn!("clipboard set_text failed (hint copy): {e}");
                }
            }
        }
    }

    pub(super) fn palette_key(
        &mut self,
        ws: &mut WindowState,
        key: &Key,
        text: Option<&str>,
        event_loop: &ActiveEventLoop,
    ) {
        note_picker_keys(ws);
        if self.modal_editor_key(ws, key) {
            return;
        }
        let cmds = palette_view_entries(
            self.update_notice().as_ref(),
            &self.ui_text,
            ws.palette_profiles.as_deref(),
            self.cfg.broadcast_default,
            &self.cfg.keybinds,
            ws.palette_bound_only,
        );
        // ↑/↓ and the page keys, and with `vim-menu-nav` Ctrl+J/K (or the
        // telescope/fzf Ctrl+N/P), move the selection while bare letters
        // keep typing into the query.
        let list = crate::list_keys::text_list_move(key, ws.mods, self.cfg.vim_menu_nav);
        let Some((q, sel)) = ws.palette_input.as_mut() else {
            return;
        };
        match key {
            Key::Named(NamedKey::Escape) => {
                ws.palette_input = None;
                self.reset_blink_phase(ws);
            }
            // Tab and Shift+Tab step as ↓ and ↑ do.
            Key::Named(NamedKey::Tab) => {
                let n = kettle_config::palette::rank_entries(q, &cmds, &self.ui_text).len();
                *sel = crate::list_keys::wrap_step(*sel, n, !ws.mods.shift_key());
            }
            _ if list.is_some() => {
                use crate::list_keys::ListMove;
                if let Some(page @ (ListMove::PageDown | ListMove::PageUp)) = list {
                    self.page_picker(ws, page == ListMove::PageDown);
                } else {
                    let n = kettle_config::palette::rank_entries(q, &cmds, &self.ui_text).len();
                    *sel = crate::list_keys::wrap_step(*sel, n, list == Some(ListMove::Next));
                }
            }
            Key::Named(NamedKey::Enter) => {
                let action = palette_enter_action(q, *sel, &cmds, &self.ui_text);
                ws.palette_input = None;
                if let Some(a) = action {
                    self.handle_action(ws, a, event_loop);
                }
            }
            _ => {
                if let Some(t) = crate::modal_input::accept_text(text, ws.mods)
                    && crate::modal_input::push_text(q, t)
                {
                    *sel = 0;
                }
            }
        }
    }

    /// Apply a Settings-captured keybind rebind live and persist it.
    /// `action_name` is the config token (`Action::from_name`'s input,
    /// e.g. `"copy"`) for the action `act` already decodes to.
    ///
    /// A rebind REPLACES the action's binding, so this first drops every
    /// OTHER chord currently mapped to `act` (else the Keybinds row could show
    /// a stale chord, since the display scans the `keybinds` HashMap
    /// non-deterministically). It persists an `unbind` for each dropped chord
    /// before the new `bind`, so a reload doesn't resurrect the old chord
    /// alongside the new one.
    ///
    /// Shared by the direct (no-conflict) rebind path and
    /// `ConfirmAction::RebindKeybind`, so the two paths can never diverge. A
    /// chord already bound to a DIFFERENT action goes through a confirm dialog
    /// first instead of being stolen silently.
    pub(super) fn apply_keybind_rebind(
        &mut self,
        trig: Trigger,
        act: Action,
        action_name: &str,
    ) -> bool {
        let path = self
            .config_path
            .clone()
            .or_else(kettle_config::Config::default_path);
        let applied = apply_keybind_rebind_with(
            &mut self.cfg,
            path.as_deref(),
            &self.ui_text,
            trig,
            act,
            action_name,
        );
        if applied {
            self.sync_macos_menu(None);
        }
        applied
    }

    pub(super) fn apply_keybind_unbind(&mut self, act: Action) -> bool {
        let path = self
            .config_path
            .clone()
            .or_else(kettle_config::Config::default_path);
        let applied = apply_keybind_unbind_with(&mut self.cfg, path.as_deref(), &self.ui_text, act);
        if applied {
            self.sync_macos_menu(None);
        }
        applied
    }

    pub(super) fn reconcile_settings_nav(&mut self, ws: &mut WindowState) {
        let cats = crate::settings::categories(&self.gpu_choices, &self.font_choices);
        if let Some(nav) = ws.settings_nav.as_mut() {
            nav.reconcile(&cats, &self.cfg, &self.ui_text);
        }
        for other in self.windows.values_mut() {
            if let Some(nav) = other.settings_nav.as_mut() {
                nav.reconcile(&cats, &self.cfg, &self.ui_text);
                other.accessibility_pending = true;
                if let Some(window) = &other.window {
                    window.request_redraw();
                }
            }
        }
    }

    /// Keyboard routing while the settings overlay is open.
    /// ↑/↓ move between fields, Tab/Shift+Tab switch category, ←/→ change the
    /// focused field's value, Space/Enter activate (toggle / cycle forward),
    /// Esc closes. Every change persists to the config file via `persist_pref`
    /// and reloads live, so the effect is immediate (matching the right-click
    /// Preferences toggles).
    pub(super) fn settings_key(
        &mut self,
        ws: &mut WindowState,
        key: &Key,
        unmodified_key: Option<&Key>,
        _event_loop: &ActiveEventLoop,
    ) {
        let cats = crate::settings::categories(&self.gpu_choices, &self.font_choices);
        if cats.is_empty() {
            self.cancel_background_file_picker(ws);
            ws.settings_nav = None;
            return;
        }
        let Some(nav) = ws.settings_nav.as_mut() else {
            return;
        };
        let mut cat = nav.category.min(cats.len() - 1);
        let mut fld = nav.field;
        let field_count = cats[cat].fields.len();
        if field_count == 0 {
            return;
        }
        if fld >= field_count {
            fld = field_count - 1;
        }
        if nav.capturing && !nav.filter_query().is_empty() {
            let fields = nav.visible_fields_for(&cats, &self.cfg, &self.ui_text);
            if nav.focused_result(&cats, &fields).is_none() {
                nav.capturing = false;
                nav.capture_refused = false;
            }
        }
        let capturing = nav.capturing;

        // Chord-capture mode — the focused Keybind field is waiting
        // for the user to press a chord. Esc cancels. A bare modifier press maps
        // to `None` via `to_kkey`, so we simply stay in capture until a real key
        // arrives. Any other chord is bound to the action live AND appended to
        // the config file so it survives restart.
        if capturing && cats[cat].fields[fld].key == "quick-terminal-hotkey" {
            use crate::settings::HotkeyCapture;
            match capture_global_hotkey(key, unmodified_key, held_modifiers(ws), ws.mods) {
                HotkeyCapture::Pending => return,
                HotkeyCapture::Refused => {
                    self.refuse_settings_chord(ws);
                    return;
                }
                HotkeyCapture::Cancel => {}
                HotkeyCapture::Value(trigger) => {
                    let value =
                        trigger.map_or_else(|| "none".to_string(), |trigger| trigger.label());
                    if self.persist_pref("quick-terminal-hotkey", &value) {
                        self.cfg.quick_terminal_hotkey = trigger;
                        self.reconcile_quick_hotkey();
                    } else {
                        fire_notify(
                            self.ui_text
                                .text(kettle_i18n::Text::NotifyTitleSettingNotSaved),
                            self.ui_text
                                .text(kettle_i18n::Text::NotifyBodySettingNotApplied),
                        );
                    }
                }
            }
            if let Some(nav) = ws.settings_nav.as_mut() {
                nav.capturing = false;
            }
            return;
        }
        if capturing {
            if matches!(key, Key::Named(NamedKey::Escape)) {
                if let Some(n) = ws.settings_nav.as_mut() {
                    n.capturing = false;
                }
                return;
            }
            if matches!(key, Key::Named(NamedKey::Backspace | NamedKey::Delete))
                && to_mods(ws.mods).is_empty()
            {
                if let Some(action) = crate::settings::keybind_action(&cats[cat].fields[fld])
                    && let Some(act) = Action::from_name(action)
                {
                    self.apply_keybind_unbind(act);
                }
                if let Some(n) = ws.settings_nav.as_mut() {
                    n.capturing = false;
                    n.capture_refused = false;
                }
                self.reconcile_settings_nav(ws);
                ws.accessibility_pending = true;
                if let Some(window) = &ws.window {
                    window.request_redraw();
                }
                return;
            }
            if let Some(kk) = to_kkey(key) {
                let mods = to_mods(ws.mods);
                // Refuse a modifier-less binding to a
                // text/essential key — it would shadow that key in normal typing
                // everywhere, persisted, with no in-overlay unbind. Stay in
                // capture mode and tell the user instead of soft-bricking.
                if !keybind_chord_is_safe(mods, kk) {
                    self.refuse_settings_chord(ws);
                    return;
                }
                let mut direct_rebind = false;
                if let Some(action) = crate::settings::keybind_action(&cats[cat].fields[fld])
                    && let Some(act) = Action::from_name(action)
                {
                    let trig = Trigger::new(mods, kk);
                    // A chord already bound to a DIFFERENT action must not be
                    // stolen silently, since the old action's ONLY binding
                    // could vanish with no warning and no undo path. Like the
                    // modifier-safety check above, route it through a confirm
                    // dialog instead of applying it; Cancel is the safe default.
                    if let Some(stolen_from) =
                        self.cfg.keybinds.get(&trig).filter(|v| **v != act).cloned()
                    {
                        let target = act.clone();
                        self.install_confirm_dialog(
                            ws,
                            keybind_conflict_dialog(
                                &trig.label(),
                                &stolen_from,
                                &target,
                                &self.ui_text,
                                ConfirmAction::RebindKeybind {
                                    trig,
                                    act,
                                    action_name: action,
                                },
                            ),
                        );
                    } else {
                        self.apply_keybind_rebind(trig, act, action);
                        direct_rebind = true;
                    }
                }
                if let Some(n) = ws.settings_nav.as_mut() {
                    n.capturing = false;
                }
                if direct_rebind {
                    self.reconcile_settings_nav(ws);
                    ws.accessibility_pending = true;
                    if let Some(window) = &ws.window {
                        window.request_redraw();
                    }
                }
            }
            return;
        }

        if self.settings_search_key(ws, key, None) {
            return;
        }

        // Chord-capture mode (handled above) already consumed the key, so
        // capturing a chord like bare `j` (refused anyway) or `Ctrl+d` still
        // reaches the capture branch. Search may have moved the row.
        let Some(nav) = ws.settings_nav.as_mut() else {
            return;
        };
        cat = nav.category.min(cats.len() - 1);
        fld = nav.field.min(cats[cat].fields.len().saturating_sub(1));
        (nav.category, nav.field) = (cat, fld);
        let row_visible = nav.filter_query().is_empty()
            || nav
                .visible_fields_for(&cats, &self.cfg, &self.ui_text)
                .contains(&(cat, fld));
        use crate::settings::RowCommand;
        // `dispatch_ui_key` sends Space as a character.
        let command = if confirmation_space_key(key) {
            Some(RowCommand::Value(crate::settings::ValueKey::Activate))
        } else {
            crate::settings::row_command(key, ws.mods, self.cfg.vim_menu_nav)
        };
        match command {
            Some(RowCommand::Close) => {
                self.cancel_background_file_picker(ws);
                ws.settings_nav = None;
                self.reset_blink_phase(ws);
            }
            Some(RowCommand::Move(to)) => nav.move_focus(&cats, &self.cfg, to),
            Some(RowCommand::Category(next)) => nav.switch_category(&cats, &self.cfg, next),
            Some(RowCommand::Value(value)) if row_visible => {
                // Shift+Enter on a Text row opens the inline path editor
                // directly for power users who want to type or paste a path.
                let field = &cats[cat].fields[fld];
                if value == crate::settings::ValueKey::Activate
                    && ws.mods.shift_key()
                    && crate::settings::is_text(field)
                    && !crate::settings::field_disabled(&self.cfg, field.key)
                {
                    self.open_settings_text_edit(ws, field.key);
                } else if let Some(dir) = crate::settings::value_key_dir(&self.cfg, field, value) {
                    self.settings_adjust(ws, &cats, cat, fld, dir);
                }
            }
            Some(RowCommand::TypeDigit(digit)) if row_visible => {
                let field = &cats[cat].fields[fld];
                if crate::settings::is_number(field)
                    && !crate::settings::field_disabled(&self.cfg, field.key)
                {
                    self.open_settings_number_edit(ws, field, Some(digit));
                }
            }
            Some(RowCommand::Reset) if row_visible => self.settings_reset(ws, &cats, cat, fld),
            Some(RowCommand::Value(_) | RowCommand::TypeDigit(_) | RowCommand::Reset) | None => {}
        }
    }

    /// A chord capture refused a key without a modifier and goes on
    /// waiting. The row says so, and assistive technology reads it from the
    /// row's value; a window not in front, where nobody sees the row, also
    /// gets a desktop notification.
    fn refuse_settings_chord(&mut self, ws: &mut WindowState) {
        if let Some(nav) = ws.settings_nav.as_mut() {
            nav.capture_refused = true;
        }
        if !ws.window_focused {
            fire_notify(
                self.ui_text
                    .text(kettle_i18n::Text::NotifyTitleKeybindNeedsModifier),
                self.ui_text
                    .text(kettle_i18n::Text::NotifyBodyKeybindModifier),
            );
        }
        ws.accessibility_pending = true;
        if let Some(window) = &ws.window {
            window.request_redraw();
        }
    }

    /// Search owns text only while focused; results use catalogue identities.
    pub(super) fn settings_search_key(
        &mut self,
        ws: &mut WindowState,
        key: &Key,
        text: Option<&str>,
    ) -> bool {
        if ws.settings_text_edit.is_some() {
            return false;
        }
        let movement = crate::list_keys::list_move(key, ws.mods, self.cfg.vim_menu_nav);
        let visible_rows = self.settings_overlay_projection(ws).map_or(0, |mut set| {
            crate::settings::prepare_paging_overlay(&mut set, movement);
            self.settings_layout_for(ws, &set).rows.len()
        });
        let Some(nav) = ws.settings_nav.as_mut() else {
            return false;
        };
        nav.visible_rows = visible_rows;
        let cats = crate::settings::categories(&self.gpu_choices, &self.font_choices);
        match nav.search_key(
            &cats,
            &self.cfg,
            &self.ui_text,
            key,
            ws.mods,
            cfg!(target_os = "macos"),
        ) {
            crate::settings::SearchRoute::Pass => return false,
            crate::settings::SearchRoute::Edit => {
                if !self.modal_editor_key(ws, key)
                    && let Some(text) = crate::modal_input::accept_text(text, ws.mods)
                {
                    crate::modal_input::push_text(
                        &mut ws.settings_nav.as_mut().unwrap().query,
                        text,
                    );
                }
                ws.settings_nav
                    .as_mut()
                    .unwrap()
                    .reconcile(&cats, &self.cfg, &self.ui_text);
            }
            crate::settings::SearchRoute::Handled => {
                if matches!(key, Key::Named(NamedKey::Escape)) {
                    end_modal_composition(ws);
                }
            }
        }
        ws.accessibility_pending = true;
        self.update_ime_cursor_area(ws);
        true
    }

    /// ←/→ (`dir = ±1`) or Space/Enter (`dir = 0`) on the focused settings
    /// row. Keybind rows enter chord-capture on activate (±1 no-ops); value
    /// rows persist the stepped value, mirror padding, and live-reload.
    /// vim-menu-nav's `h`/`l` share this exact code path.
    pub(super) fn settings_adjust(
        &mut self,
        ws: &mut WindowState,
        cats: &[crate::settings::Category],
        cat: usize,
        fld: usize,
        dir: i32,
    ) {
        let field = &cats[cat].fields[fld];
        // A gated/inapplicable row never changes (it's drawn dimmed).
        if crate::settings::field_disabled(&self.cfg, field.key)
            || (field.key == "gpu" && self.gpu_discovery_pending)
        {
            return;
        }
        if field.key == "quick-terminal-hotkey" && dir == 0 && self.quick_portal_action(ws, false) {
            return;
        }
        if crate::settings::is_keybind(field) {
            // Activate on a keybind row → enter chord-capture; ←/→ no-op.
            if dir == 0
                && let Some(n) = ws.settings_nav.as_mut()
            {
                n.category = cat;
                n.field = fld;
                n.capturing = true;
                n.capture_refused = false;
            }
            return;
        }
        if dir == 0 && crate::settings::opens_theme_picker(field) {
            self.open_theme_picker(ws);
            return;
        }
        if dir == 0 && crate::settings::is_number(field) {
            if let Some(n) = ws.settings_nav.as_mut() {
                n.category = cat;
                n.field = fld;
            }
            self.open_settings_number_edit(ws, field, None);
            return;
        }
        // A Text row (`background-image`) opens the native OS file picker on
        // activate (dir 0), falling back to the inline prompt if no OS chooser
        // is available; ←/→ no-op. A gated/disabled Text row cannot be edited.
        if crate::settings::is_text(field) {
            if dir == 0 && !crate::settings::field_disabled(&self.cfg, field.key) {
                if let Some(n) = ws.settings_nav.as_mut() {
                    n.category = cat;
                    n.field = fld;
                }
                if field.key == "background-image" {
                    self.open_background_file_picker(ws);
                } else {
                    self.open_settings_text_edit(ws, field.key);
                }
            }
            return;
        }
        // Scope the cfg borrow so reload_config (&mut self) is free.
        let toggle_key = matches!(field.kind, crate::settings::FieldKind::Toggle)
            .then(|| (field.key, crate::settings::read_bool(&self.cfg, field.key)));
        let (key_str, new_val) = {
            (
                if field.key == "theme" {
                    self.theme_pick_key()
                } else {
                    field.key
                },
                crate::settings::next_value(&self.cfg, field, dir),
            )
        };
        if crate::settings::number_matches_persisted(&self.cfg, field, &new_val) {
            return;
        }
        self.settings_store(ws, key_str, new_val);
        if let Some((key, prev_on)) = toggle_key {
            let next_on = crate::settings::read_bool(&self.cfg, key);
            if next_on != prev_on {
                self.record_settings_toggle_anim(ws, key, prev_on, next_on);
            }
        }
    }

    pub(super) fn record_settings_toggle_anim(
        &self,
        ws: &mut WindowState,
        key: &'static str,
        prev_on: bool,
        next_on: bool,
    ) {
        if !self.motion_allowed() {
            ws.settings_toggle_anims.remove(key);
            return;
        }
        let now = std::time::Instant::now();
        let start = ws
            .settings_toggle_anims
            .get(key)
            .and_then(|&(from, to, started)| {
                crate::window_state::settings_toggle_value_at(from, to, started, now)
            })
            .unwrap_or(if prev_on { 1.0 } else { 0.0 });
        let target = if next_on { 1.0 } else { 0.0 };
        ws.settings_toggle_anims.insert(key, (start, target, now));
        if let Some(window) = &ws.window {
            window.request_redraw();
        }
    }

    fn quick_portal_action(&mut self, ws: &mut WindowState, clear: bool) -> bool {
        use crate::quick_terminal::portal::Action;
        let Some(status) = self.quick_portal_status() else {
            return false;
        };
        let handled =
            crate::quick_terminal::portal::settings_action(&status, clear, |action| match action {
                Action::Capture => {}
                Action::Clear => {
                    if self.persist_pref("quick-terminal-hotkey", "none") {
                        self.cfg.quick_terminal_hotkey = None;
                        self.reconcile_quick_hotkey();
                    }
                }
                Action::Retry => {
                    self.reconcile_quick_hotkey();
                    #[cfg(target_os = "linux")]
                    if let Some(portal) = &self.quick_terminal.portal {
                        portal.retry();
                    }
                }
                Action::Configure =>
                {
                    #[cfg(target_os = "linux")]
                    if let Some(portal) = &self.quick_terminal.portal {
                        portal.configure();
                    }
                }
                Action::None => {}
            });
        if !handled {
            return false;
        }
        ws.accessibility_pending = true;
        if let Some(window) = &ws.window {
            window.request_redraw();
        }
        true
    }

    /// Reset the focused Settings row to the value a config that does not set
    /// it would give: its lines leave the config file, so the row follows the
    /// default from then on, as it changes between releases and platforms.
    /// Where another line still decides the value, the default is written
    /// after it in the same edit. One atomic edit, then a reload: a failed
    /// save leaves the file and the value as they were.
    pub(super) fn settings_reset(
        &mut self,
        ws: &mut WindowState,
        cats: &[crate::settings::Category],
        cat: usize,
        fld: usize,
    ) {
        let field = &cats[cat].fields[fld];
        if crate::settings::field_disabled(&self.cfg, field.key)
            || crate::settings::holds_default(&self.cfg, field)
        {
            return;
        }
        if matches!(field.key, "background-image" | "background-type") {
            self.cancel_background_file_picker(ws);
            self.background_edit.cancel_all();
        }
        if field.key == "quick-terminal-hotkey" && self.quick_portal_action(ws, true) {
            return;
        }
        if let Some(action) = crate::settings::keybind_action(field) {
            self.reset_keybind_field(ws, action);
            return;
        }
        let Some(value) = crate::settings::default_value(field) else {
            return;
        };
        let fallback = crate::settings::reset_fallback(field, &value);
        let fallback: Vec<(&str, &str)> = fallback
            .iter()
            .map(|(key, value)| (*key, value.as_str()))
            .collect();
        let toggle_key = matches!(field.kind, crate::settings::FieldKind::Toggle)
            .then(|| (field.key, crate::settings::read_bool(&self.cfg, field.key)));
        match self.reset_pref(&crate::settings::reset_keys(field), &fallback, |cfg| {
            crate::settings::holds_default(cfg, field)
        }) {
            Ok(ResetSaved::Unchanged) => {}
            // The file changed, so the reset applies, whether or not its
            // directory could be synced.
            Ok(saved) => {
                self.reload_config(ws);
                if saved == ResetSaved::NotDurable {
                    fire_notify(
                        self.ui_text
                            .text(kettle_i18n::Text::NotifyTitleSettingNotDurable),
                        self.ui_text
                            .text(kettle_i18n::Text::NotifyBodySettingNotDurable),
                    );
                }
            }
            Err(()) => fire_notify(
                self.ui_text
                    .text(kettle_i18n::Text::NotifyTitleSettingNotSaved),
                self.ui_text
                    .text(kettle_i18n::Text::NotifyBodySettingNotApplied),
            ),
        }
        if matches!(
            field.key,
            "cursor-style" | "cursor-blink" | "cursor-blink-timeout" | "cursor-unfocused-style"
        ) {
            self.reset_blink_phase(ws);
        }
        if let Some((key, prev_on)) = toggle_key {
            let next_on = crate::settings::read_bool(&self.cfg, key);
            if next_on != prev_on {
                self.record_settings_toggle_anim(ws, key, prev_on, next_on);
            }
        }
    }

    fn reset_keybind_field(&mut self, ws: &mut WindowState, action_name: &'static str) {
        if let Some(dialog) =
            keybind_reset_conflict_dialog(&self.cfg.keybinds, &self.ui_text, action_name)
        {
            self.install_confirm_dialog(ws, dialog);
            return;
        }
        self.perform_reset_keybind(ws, action_name);
    }

    fn perform_reset_keybind(&mut self, ws: &mut WindowState, action_name: &'static str) {
        let Some(path) = self
            .config_path
            .clone()
            .or_else(kettle_config::Config::default_path)
        else {
            fire_notify(
                self.ui_text
                    .text(kettle_i18n::Text::NotifyTitleSettingNotSaved),
                self.ui_text
                    .text(kettle_i18n::Text::NotifyBodySettingNotApplied),
            );
            return;
        };
        match kettle_config::reset_keybind(&path, action_name) {
            Ok(None) => {}
            Ok(Some(saved)) => {
                self.reload_config(ws);
                if saved.not_durable.is_some() {
                    fire_notify(
                        self.ui_text
                            .text(kettle_i18n::Text::NotifyTitleSettingNotDurable),
                        self.ui_text
                            .text(kettle_i18n::Text::NotifyBodySettingNotDurable),
                    );
                }
            }
            Err(_) => fire_notify(
                self.ui_text
                    .text(kettle_i18n::Text::NotifyTitleSettingNotSaved),
                self.ui_text
                    .text(kettle_i18n::Text::NotifyBodySettingNotApplied),
            ),
        }
    }

    /// Reset the selected Settings row, as Delete does: what the Reset
    /// button in the accessibility tree does. Nothing while search, a chord
    /// capture or an inline edit holds the keyboard, as for Delete.
    pub(super) fn settings_reset_selected(&mut self, ws: &mut WindowState) {
        let Some((cat, fld, query_empty)) = ws
            .settings_nav
            .as_ref()
            .filter(|nav| !nav.search_focused && !nav.capturing)
            .map(|nav| (nav.category, nav.field, nav.filter_query().is_empty()))
        else {
            return;
        };
        if ws.settings_text_edit.is_some() || ws.theme_picker_input.is_some() {
            return;
        }
        let cats = crate::settings::categories(&self.gpu_choices, &self.font_choices);
        let visible = query_empty
            || ws.settings_nav.as_ref().is_some_and(|nav| {
                nav.visible_fields_for(&cats, &self.cfg, &self.ui_text)
                    .contains(&(cat, fld))
            });
        if visible
            && cats
                .get(cat)
                .is_some_and(|category| fld < category.fields.len())
        {
            self.settings_reset(ws, &cats, cat, fld);
        }
        ws.accessibility_pending = true;
        if let Some(window) = &ws.window {
            window.request_redraw();
        }
    }

    /// Edit `slot`'s theme in the open theme picker (see
    /// `switch_theme_picker_slot`) and preview it now: a screen reader's
    /// click arrives as a user event, which skips `window_event`'s preview
    /// sync.
    pub(super) fn switch_theme_slot(
        &mut self,
        ws: &mut WindowState,
        slot: kettle_render::ThemeSlot,
    ) {
        let active = self.theme_pick_key();
        let Some(state) = ws.theme_picker_input.as_mut() else {
            return;
        };
        if switch_theme_picker_slot(state, &self.cfg, active, slot, &self.ui_text) {
            // The list changed: what a hover selected before is gone.
            note_picker_keys(ws);
            self.sync_theme_preview(ws);
            ws.accessibility_pending = true;
            if let Some(window) = &ws.window {
                window.request_redraw();
            }
        }
    }

    /// The theme picker's contrast button: step `minimum-contrast` to the
    /// next listed ratio and save it, as the Settings row does. It is not part
    /// of the picker's preview, so Esc leaves it as set.
    pub(super) fn step_picker_contrast(&mut self, ws: &mut WindowState) {
        let next = kettle_render::step_minimum_contrast(self.cfg.minimum_contrast, true);
        self.settings_store(
            ws,
            "minimum-contrast",
            kettle_render::minimum_contrast_token(next),
        );
        ws.accessibility_pending = true;
        if let Some(window) = &ws.window {
            window.request_redraw();
        }
    }

    /// Persist `new_val` for `key_str` from Settings, with the companion keys
    /// and restart notes some settings need, then reload. Returns whether the
    /// primary config write succeeded.
    fn settings_store(&mut self, ws: &mut WindowState, key_str: &str, new_val: String) -> bool {
        if matches!(key_str, "background-type" | "background-image") {
            self.cancel_background_file_picker(ws);
            self.background_edit.cancel_all();
        }
        // Freezing the active palette must survive a reload, including a config
        // that still has a different fixed theme from before system following.
        if key_str == "theme-mode"
            && new_val == "explicit"
            && !self.persist_pref("theme", &self.cfg.theme_name)
        {
            fire_notify(
                self.ui_text
                    .text(kettle_i18n::Text::NotifyTitleSettingNotSaved),
                self.ui_text
                    .text(kettle_i18n::Text::NotifyBodySettingNotApplied),
            );
            return false;
        }
        // The GPU device picker is one row but persists THREE keys
        // (vendor/device/name). "auto" clears the pin; "<vendor>:<device>:<name>"
        // sets it. GPU changes apply on the NEXT launch (the wgpu device/surface
        // graph can't hot-swap and every window shares one adapter), so the
        // footer asks for a restart (`settings::pending_apply`) instead of the
        // renderer being rebuilt live.
        if key_str == "gpu" {
            // Fold all three `persist_pref` results together (false on an
            // unexpected `new_val` shape). A partial or total write failure
            // (read-only config, momentarily locked file, no write permission)
            // must not claim "restart to apply" when the pin never reached
            // disk and would silently revert to auto on the next launch.
            let saved = if new_val == "auto" {
                let a = self.persist_pref("gpu-vendor-id", "0");
                let b = self.persist_pref("gpu-device-id", "0");
                let c = self.persist_pref("gpu-name", "");
                a && b && c
            } else if let Some((v, rest)) = new_val.split_once(':')
                && let Some((d, name)) = rest.split_once(':')
            {
                let a = self.persist_pref("gpu-vendor-id", &format!("0x{v}"));
                let b = self.persist_pref("gpu-device-id", &format!("0x{d}"));
                let c = self.persist_pref("gpu-name", name);
                a && b && c
            } else {
                false
            };
            if !saved {
                fire_notify(
                    self.ui_text
                        .text(kettle_i18n::Text::NotifyTitleSettingNotSaved),
                    self.ui_text
                        .text(kettle_i18n::Text::NotifyBodySettingNotApplied),
                );
            }
            self.reload_config(ws);
            return saved;
        }
        let saved = self.persist_pref(key_str, &new_val);
        if !saved {
            fire_notify(
                self.ui_text
                    .text(kettle_i18n::Text::NotifyTitleSettingNotSaved),
                self.ui_text
                    .text(kettle_i18n::Text::NotifyBodySettingNotApplied),
            );
            return false;
        }
        // The single "Window padding" control sets *uniform* padding, so
        // mirror the value to the Y axis. Leaving `window-padding-y` at its
        // default gives visibly lopsided padding.
        //
        // Report a failed mirror write like the general path above. The X
        // write can succeed while this one fails (e.g. the config file becomes
        // read-only or briefly locked between the two calls), which would
        // leave lopsided padding after restart with no error shown.
        if key_str == "window-padding-x" && !self.persist_pref("window-padding-y", &new_val) {
            fire_notify(
                self.ui_text
                    .text(kettle_i18n::Text::NotifyTitleSettingNotSaved),
                self.ui_text
                    .text(kettle_i18n::Text::NotifyBodyPaddingPartial),
            );
        }
        // The renderer and the remaining GPU policy keys (power preference /
        // backend / force-software) also only take effect on restart. Winit's
        // alpha-capable window attribute is fixed at creation: renderer colors
        // and the surface's alpha mode reload immediately, so only a change
        // this window was not created able to show (an opaque window turning
        // translucent, or blur turned on) needs a new window. The footer works
        // both out from the reloaded config (`settings::pending_apply`).
        self.reload_config(ws);
        if matches!(
            key_str,
            "cursor-style" | "cursor-blink" | "cursor-blink-timeout" | "cursor-unfocused-style"
        ) {
            self.reset_blink_phase(ws);
        }
        // A theme pick needs no `save_session()`. `persist_pref` above durably
        // writes the config `theme =` line, the single source of truth on restart.
        true
    }

    /// Open the inline editor for a numeric row. Clicking or pressing Enter/Space
    /// pre-fills and highlights the current value so typing replaces it; typing
    /// a digit directly seeds the buffer with that digit.
    pub(super) fn open_settings_number_edit(
        &mut self,
        ws: &mut WindowState,
        field: &crate::settings::Field,
        initial_digit: Option<char>,
    ) {
        if let Some(nav) = ws.settings_nav.as_mut() {
            nav.scroll_offset = None;
        }
        ws.settings_text_edit = begin_settings_number_edit(&self.cfg, field, initial_digit);
        self.finish_settings_number_edit(ws);
    }

    fn settings_number_edit_commit(&self, ws: &WindowState) -> Option<NumberEditCommit> {
        let edit = ws.settings_text_edit.as_ref()?;
        let cats = crate::settings::categories(&self.gpu_choices, &self.font_choices);
        let field = cats
            .iter()
            .flat_map(|cat| cat.fields.iter())
            .find(|field| field.key == edit.key && crate::settings::is_number(field))?;
        if crate::settings::field_disabled(&self.cfg, field.key) {
            return Some(NumberEditCommit::Unchanged);
        }
        classify_number_edit(&self.cfg, field, edit)
    }

    fn finish_settings_number_edit(&self, ws: &mut WindowState) {
        ws.accessibility_pending = true;
        self.update_ime_cursor_area(ws);
        if let Some(w) = &ws.window {
            w.request_redraw();
        }
    }

    /// Commit a changed, valid numeric inline edit when clicking away. Returns
    /// `false` only when persisting the new value failed so callers keep the
    /// editor open to retry.
    fn try_commit_settings_number_edit(&mut self, ws: &mut WindowState) -> bool {
        if let Some(NumberEditCommit::Save(key, val)) = self.settings_number_edit_commit(ws) {
            return self.settings_store(ws, key, val);
        }
        true
    }

    /// Handle `Enter` for an active numeric inline edit. Returns `true` if the
    /// active edit belonged to a numeric field.
    fn handle_settings_number_enter(&mut self, ws: &mut WindowState) -> bool {
        let Some(commit) = self.settings_number_edit_commit(ws) else {
            return false;
        };
        match commit {
            NumberEditCommit::Invalid => {
                if let Some(edit) = ws.settings_text_edit.as_mut() {
                    edit.buf.select_all();
                }
                if let Some(w) = &ws.window {
                    w.request_redraw();
                }
            }
            NumberEditCommit::Unchanged => {
                ws.settings_text_edit = None;
                self.finish_settings_number_edit(ws);
            }
            NumberEditCommit::Save(key, val) => {
                if self.settings_store(ws, key, val) {
                    ws.settings_text_edit = None;
                    self.finish_settings_number_edit(ws);
                }
            }
        }
        true
    }

    /// Open the inline text prompt for a [`crate::settings::FieldKind::Text`]
    /// row, pre-filled with the current config value.
    pub(super) fn open_settings_text_edit(&mut self, ws: &mut WindowState, key: &'static str) {
        let cur = match key {
            "background-image" => {
                self.cancel_background_file_picker(ws);
                self.background_edit.cancel_all();
                self.cfg.background_image.clone()
            }
            _ => String::new(),
        };
        if let Some(nav) = ws.settings_nav.as_mut() {
            nav.scroll_offset = None;
        }
        ws.settings_text_edit = begin_settings_text_edit(key, &cur);
        if let Some(w) = &ws.window {
            w.request_redraw();
        }
    }

    /// Launch the native OS file explorer for Settings > Background > Image or
    /// GIF file. Falls back to [`Self::open_settings_text_edit`] when no OS
    /// chooser can be opened (for example headless or portal-less sessions).
    pub(super) fn open_background_file_picker(&mut self, ws: &mut WindowState) {
        if ws.bg_file_picker.is_some() {
            return;
        }
        let generation = self.background_edit.begin(ws.seq, &self.config_path);
        let request = crate::file_dialog::FilePickerRequest {
            title: self
                .ui_text
                .text(kettle_i18n::Text::FileDialogBackgroundTitle)
                .to_string(),
            filter_images_label: self
                .ui_text
                .text(kettle_i18n::Text::FileDialogBackgroundFilterImages)
                .to_string(),
            filter_all_label: self
                .ui_text
                .text(kettle_i18n::Text::FileDialogBackgroundFilterAll)
                .to_string(),
            initial_dir: crate::file_dialog::initial_directory(&self.cfg.background_image),
        };
        let active = crate::file_dialog::open_background_picker(
            ws.seq,
            generation,
            ws.window.as_ref(),
            #[cfg(target_os = "linux")]
            self.wayland.as_mut(),
            request,
            self.proxy.clone(),
        );
        if let Some(active) = active {
            ws.bg_file_picker = Some(active);
            ws.accessibility_pending = true;
            if let Some(w) = &ws.window {
                w.request_redraw();
            }
        } else {
            self.open_settings_text_edit(ws, "background-image");
        }
    }

    /// Cancel an active native file picker for `ws` and release any Wayland
    /// exported parent handle.
    pub(super) fn cancel_background_file_picker(&mut self, ws: &mut WindowState) {
        self.background_edit.cancel(ws.seq);
        self.release_background_file_picker(ws);
    }

    fn release_background_file_picker(&mut self, ws: &mut WindowState) {
        if let Some(mut active) = ws.bg_file_picker.take() {
            active.cancel();
            #[cfg(target_os = "linux")]
            if let Some(id) = active.wayland_export_id.take()
                && let Some(bridge) = self.wayland.as_mut()
            {
                bridge.unexport_parent(id);
            }
            ws.accessibility_pending = true;
        }
    }

    /// Consume the asynchronous result from the OS background file picker.
    pub(super) fn finish_background_file_picker(
        &mut self,
        ws: &mut WindowState,
        generation: u64,
        result: crate::file_dialog::FilePickerResult,
    ) {
        if ws
            .bg_file_picker
            .as_ref()
            .is_none_or(|active| active.generation != generation)
        {
            return;
        }
        // A Wayland drop can supersede the dialog before its paths arrive.
        self.release_background_file_picker(ws);
        if let Some(w) = &ws.window {
            w.request_redraw();
        }
        if !self
            .background_edit
            .finish(ws.seq, generation, &self.config_path)
            || ws.settings_nav.is_none()
            || crate::settings::field_disabled(&self.cfg, "background-image")
        {
            return;
        }
        match result {
            crate::file_dialog::FilePickerResult::Selected(path) => {
                self.check_background_image(ws, path, false);
            }
            crate::file_dialog::FilePickerResult::Cancelled => {}
            crate::file_dialog::FilePickerResult::Unavailable => {
                let cats = crate::settings::categories(&self.gpu_choices, &self.font_choices);
                if background_image_focused(ws, &cats, &self.cfg, &self.ui_text) {
                    self.open_settings_text_edit(ws, "background-image");
                }
            }
        }
    }

    pub(super) fn check_background_image(
        &mut self,
        ws: &mut WindowState,
        path: std::path::PathBuf,
        from_drop: bool,
    ) {
        // A network volume can block metadata indefinitely.
        static CHECKS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        self.cancel_background_file_picker(ws);
        let window_seq = ws.seq;
        let generation = self.background_edit.begin(window_seq, &self.config_path);
        let proxy = self.proxy.clone();
        if let Some(slot) = take_opener_slot(&CHECKS, 4)
            && std::thread::Builder::new()
                .name("kettle-background-file".into())
                .spawn(move || {
                    let _slot = slot;
                    let stored = crate::file_dialog::validate_picked_path(&path).ok();
                    let _ = proxy.send_event(UserEvent::BackgroundImageChecked {
                        window_seq,
                        generation,
                        stored,
                        from_drop,
                    });
                })
                .is_ok()
        {
            return;
        }
        self.finish_background_image_check(ws, generation, None, from_drop);
    }

    pub(super) fn finish_background_image_check(
        &mut self,
        ws: &mut WindowState,
        generation: u64,
        stored: Option<String>,
        from_drop: bool,
    ) {
        if !self
            .background_edit
            .finish(ws.seq, generation, &self.config_path)
            || ws.settings_nav.is_none()
            || (from_drop && !settings_accepts_background_drop(ws))
            || (!from_drop && crate::settings::field_disabled(&self.cfg, "background-image"))
        {
            return;
        }
        let Some(stored) = stored else {
            fire_notify(
                self.ui_text
                    .text(kettle_i18n::Text::NotifyTitleBackgroundImageRejected),
                self.ui_text
                    .text(kettle_i18n::Text::NotifyBodyBackgroundImageInvalid),
            );
            return;
        };
        let saved = if from_drop && self.cfg.background_type != kettle_config::BackgroundType::Image
        {
            self.persist_prefs(&[("background-type", "image"), ("background-image", &stored)])
        } else {
            self.persist_pref("background-image", &stored)
        };
        if !saved {
            fire_notify(
                self.ui_text
                    .text(kettle_i18n::Text::NotifyTitleSettingNotSaved),
                self.ui_text
                    .text(kettle_i18n::Text::NotifyBodySettingNotApplied),
            );
            return;
        }
        BackgroundEdit::image_saved(ws);
        self.reload_config_and_background(ws);
    }

    /// Keyboard routing while the settings inline text prompt is open.
    /// Esc cancels, Enter persists and reloads; editing commands use the shared editor.
    pub(super) fn settings_text_key(
        &mut self,
        ws: &mut WindowState,
        key: &Key,
        text: Option<&str>,
    ) {
        self.background_edit.cancel_path_check(ws);
        if self.modal_editor_key(ws, key) {
            return;
        }
        match key {
            Key::Named(NamedKey::Escape) => {
                ws.settings_text_edit = None;
                self.finish_settings_number_edit(ws);
            }
            Key::Named(NamedKey::Enter) => {
                if self.handle_settings_number_enter(ws) {
                    return;
                }
                if let Some(e) = ws.settings_text_edit.as_ref() {
                    let val = e.buf.trim().to_string();
                    if !self.persist_pref(e.key, &val) {
                        fire_notify(
                            self.ui_text
                                .text(kettle_i18n::Text::NotifyTitleSettingNotSaved),
                            self.ui_text
                                .text(kettle_i18n::Text::NotifyBodySettingNotApplied),
                        );
                        return;
                    }
                    let background = e.key == "background-image";
                    ws.settings_text_edit = None;
                    if background {
                        self.background_edit.cancel_all();
                        self.reload_config_and_background(ws);
                    } else {
                        self.reload_config(ws);
                    }
                }
            }
            _ => {
                if let Some(t) = crate::modal_input::accept_text(text, ws.mods)
                    && let Some(e) = ws.settings_text_edit.as_mut()
                {
                    e.push_text(t);
                    if let Some(w) = &ws.window {
                        w.request_redraw();
                    }
                }
            }
        }
    }

    /// Open Find Across Splits & Tabs, carrying over any active Find bar query.
    pub(super) fn open_global_search(&mut self, ws: &mut WindowState) {
        let initial = if ws.search.open {
            ws.search.query().to_string()
        } else {
            String::new()
        };
        self.close_all_modals(ws);
        let mut editor = crate::text_editor::TextEditor::default();
        if !initial.is_empty() {
            let _ = editor.replace_all(&initial, crate::modal_input::MAX_MODAL_INPUT_BYTES);
            editor.select_all();
        }
        ws.global_search_input = Some((editor, 0));
        ws.global_search_query.clear();
        ws.global_search_hits.clear();
        self.refresh_global_search_hits(ws);
        reset_picker_view(ws);
        if let Some(w) = &ws.window {
            w.request_redraw();
        }
    }

    pub(super) fn refresh_global_search_hits(&self, ws: &mut WindowState) {
        let Some((editor, sel)) = ws.global_search_input.as_mut() else {
            ws.global_search_hits.clear();
            ws.global_search_query.clear();
            return;
        };
        let query = editor.text().to_string();
        if query == ws.global_search_query {
            return;
        }
        ws.global_search_query = query.clone();
        ws.global_search_hits = collect_window_search_hits(
            &ws.mux,
            &query,
            self.cfg.search_case_sensitive,
            &self.ui_text,
        );
        *sel = 0;
    }

    fn activate_global_search_hit(
        &mut self,
        ws: &mut WindowState,
        hit: crate::window_state::GlobalSearchHit,
        query: String,
    ) {
        let pre = self.focus_key(ws);
        let Some(hidden) = focus_global_search_hit(&mut ws.mux, hit.pane_id) else {
            ws.global_search_query.clear();
            self.refresh_global_search_hits(ws);
            if let Some(w) = &ws.window {
                w.request_redraw();
            }
            return;
        };
        self.note_focus_change(ws, pre);
        self.sync_window_title(ws);
        if hidden {
            self.toggle_zoom_with_scale(ws, None);
        }
        let previous = std::mem::take(&mut ws.global_search_hits);
        ws.search_queries.insert(hit.pane_id, query);
        self.open_search(ws);
        ws.search.regex = false;
        ws.search.note_edit(std::time::Instant::now());
        ws.search.anchor = global_search_anchor(ws, &previous, hit, &self.ui_text);
        if ws.search.anchor.is_none() {
            self.open_global_search(ws);
            return;
        }
        self.update_search(ws);
        if let Some(w) = &ws.window {
            w.request_redraw();
        }
    }

    pub(super) fn global_search_key(
        &mut self,
        ws: &mut WindowState,
        key: &Key,
        text: Option<&str>,
    ) {
        note_picker_keys(ws);
        if self.modal_editor_key(ws, key) {
            self.refresh_global_search_hits(ws);
            return;
        }
        let list = crate::list_keys::text_list_move(key, ws.mods, self.cfg.vim_menu_nav);
        if let Some(
            page @ (crate::list_keys::ListMove::PageDown | crate::list_keys::ListMove::PageUp),
        ) = list
        {
            self.page_picker(ws, page == crate::list_keys::ListMove::PageDown);
            return;
        }
        let Some((_, sel)) = ws.global_search_input.as_mut() else {
            return;
        };
        let n = ws.global_search_hits.len();
        match key {
            Key::Named(NamedKey::Escape) => {
                ws.global_search_input = None;
                ws.global_search_hits.clear();
                ws.global_search_query.clear();
                self.reset_blink_phase(ws);
            }
            Key::Named(NamedKey::Tab) => {
                *sel = crate::list_keys::wrap_step(*sel, n, !ws.mods.shift_key());
            }
            _ if list.is_some() => {
                *sel = crate::list_keys::wrap_step(
                    *sel,
                    n,
                    list == Some(crate::list_keys::ListMove::Next),
                );
            }
            Key::Named(NamedKey::Enter) => {
                let picked = ws.global_search_hits.get(*sel).cloned();
                let query = ws
                    .global_search_input
                    .as_ref()
                    .map(|(q, _)| q.text().to_string())
                    .unwrap_or_default();
                if let Some(hit) = picked {
                    self.activate_global_search_hit(ws, hit, query);
                }
            }
            _ => {
                if let Some(s) = crate::modal_input::accept_text(text, ws.mods)
                    && let Some((q, _)) = ws.global_search_input.as_mut()
                    && crate::modal_input::push_text(q, s)
                {
                    self.refresh_global_search_hits(ws);
                }
            }
        }
    }

    /// Terminator parity, `layoutlauncher.py`:
    /// keyboard routing while the layout picker overlay is open.
    /// Same shape as `palette_key` but ranks against
    /// the names captured when it opened and dispatches by spawning
    /// `kettle --layout NAME` as a new window.
    pub(super) fn layout_picker_key(
        &mut self,
        ws: &mut WindowState,
        key: &Key,
        text: Option<&str>,
    ) {
        note_picker_keys(ws);
        if self.modal_editor_key(ws, key) {
            return;
        }
        // As in the palette: ↑/↓, the page keys and, with `vim-menu-nav`,
        // Ctrl+J/K/N/P move the selection; bare letters keep typing into
        // the filter.
        let list = crate::list_keys::text_list_move(key, ws.mods, self.cfg.vim_menu_nav);
        if let Some(
            page @ (crate::list_keys::ListMove::PageDown | crate::list_keys::ListMove::PageUp),
        ) = list
        {
            self.page_picker(ws, page == crate::list_keys::ListMove::PageDown);
            return;
        }
        let layouts = &ws.layout_picker_entries;
        let Some((q, sel)) = ws.layout_picker_input.as_mut() else {
            return;
        };
        match key {
            Key::Named(NamedKey::Escape) => {
                ws.layout_picker_input = None;
                self.reset_blink_phase(ws);
            }
            // Tab and Shift+Tab step as ↓ and ↑ do.
            Key::Named(NamedKey::Tab) => {
                let n = rank_layouts(q, layouts).len();
                *sel = crate::list_keys::wrap_step(*sel, n, !ws.mods.shift_key());
            }
            _ if list.is_some() => {
                let n = rank_layouts(q, layouts).len();
                *sel = crate::list_keys::wrap_step(
                    *sel,
                    n,
                    list == Some(crate::list_keys::ListMove::Next),
                );
            }
            Key::Named(NamedKey::Enter) => {
                let ranked = rank_layouts(q, layouts);
                let name = ranked.get(*sel).map(|&i| layouts[i].clone());
                ws.layout_picker_input = None;
                ws.accessibility_pending = true;
                if let Some(window) = &ws.window {
                    window.request_redraw();
                }
                if let Some(name) = name {
                    let exe = std::env::current_exe()
                        .unwrap_or_else(|_| std::path::PathBuf::from("kettle"));
                    // The layout opens as its own Kettle process, alive as
                    // long as its windows, so its reaper waits that long. It
                    // is spawned on the reaper's thread: if that thread cannot
                    // start, no child is left unreaped. Not capped, as trigger
                    // commands are: each is one deliberate pick.
                    if let Err(error) = std::thread::Builder::new()
                        .name("kettle-layout".into())
                        .spawn(move || {
                            if let Err(error) = std::process::Command::new(&exe)
                                .arg("--layout")
                                .arg(&name)
                                .stdin(std::process::Stdio::null())
                                .stdout(std::process::Stdio::null())
                                .stderr(std::process::Stdio::null())
                                .spawn()
                                .and_then(|mut child| child.wait())
                            {
                                log::warn!(
                                    "layout picker: spawn/wait `kettle --layout {name}`: {error}"
                                );
                            }
                        })
                    {
                        log::warn!("layout picker: reaper failed to start: {error}");
                    }
                }
            }
            _ => {
                if let Some(t) = crate::modal_input::accept_text(text, ws.mods)
                    && crate::modal_input::push_text(q, t)
                {
                    *sel = 0;
                }
            }
        }
    }

    /// Whether the saved `language` would show Kettle in another language than
    /// this process's, which keeps the one it started with.
    pub(super) fn language_change_pending(&self) -> bool {
        language_change_pending(
            self.cfg.language,
            self.ui_text.language(),
            kettle_i18n::os_locale,
        )
    }

    /// Open the theme picker on the current theme. Opened from Settings, the
    /// picker sits over the panel, which comes back when the picker closes.
    pub(super) fn open_theme_picker(&mut self, ws: &mut WindowState) {
        let settings = ws.settings_nav.take();
        self.close_all_modals(ws);
        ws.settings_nav = settings;
        let live = (self.cfg.theme_name.clone(), self.cfg.theme.clone());
        if let Some((name, theme)) = begin_theme_picker_session(ws, &mut self.windows, live) {
            self.set_runtime_theme_state(ws, name, theme);
        }
    }

    /// The theme picker's keys. Moving the selection previews that theme (see
    /// `sync_theme_preview`); Enter keeps it and Esc restores the theme the
    /// picker opened on.
    pub(super) fn theme_picker_key(&mut self, ws: &mut WindowState, key: &Key, text: Option<&str>) {
        note_picker_keys(ws);
        if self.modal_editor_key(ws, key) {
            return;
        }
        let save_key = self.theme_picker_key_for(ws);
        // ↑/↓, the page keys and, with `vim-menu-nav`, Ctrl+J/K/N/P move
        // the selection; bare letters keep typing into the filter.
        let list = crate::list_keys::text_list_move(key, ws.mods, self.cfg.vim_menu_nav);
        if let Some(
            page @ (crate::list_keys::ListMove::PageDown | crate::list_keys::ListMove::PageUp),
        ) = list
        {
            self.page_picker(ws, page == crate::list_keys::ListMove::PageDown);
            return;
        }
        let Some(state) = ws.theme_picker_input.as_mut() else {
            return;
        };
        let count = |state: &crate::window_state::ThemePickerState| {
            theme_picker_matches(&state.query, &state.opened_on, &self.ui_text).len()
        };
        let step = |state: &mut crate::window_state::ThemePickerState, forward: bool, n: usize| {
            if n > 0 {
                state.selected = if forward {
                    (state.selected + 1) % n
                } else {
                    (state.selected + n - 1) % n
                };
            }
        };
        match key {
            Key::Named(NamedKey::Escape) => {
                ws.theme_picker_input = None;
                self.reset_blink_phase(ws);
            }
            // Tab switches sides when the picker has them (see `theme_picker_tab`).
            Key::Named(NamedKey::Tab) => match theme_picker_tab(save_key, ws.mods.shift_key()) {
                ThemePickerTab::Side(slot) => self.switch_theme_slot(ws, slot),
                ThemePickerTab::Row { forward } => {
                    let n = count(state);
                    step(state, forward, n);
                }
            },
            _ if list.is_some() => {
                let n = count(state);
                step(state, list == Some(crate::list_keys::ListMove::Next), n);
            }
            Key::Named(NamedKey::Enter) => {
                let pick = theme_picker_selection(state, &self.ui_text);
                let plan = theme_commit_plan(state, &self.cfg, self.theme_active_dark());
                ws.theme_picker_input = None;
                if let Some(name) = pick {
                    self.commit_theme(ws, name, plan);
                }
            }
            _ => {
                if let Some(t) = crate::modal_input::accept_text(text, ws.mods)
                    && crate::modal_input::push_text(&mut state.query, t)
                {
                    state.selected = 0;
                }
            }
        }
    }

    /// Save `name` under `plan.key`. A pick for the side the window wears
    /// is kept: dropping the preview's baseline makes the post-event
    /// `sync_theme_preview` keep it instead of restoring the theme the picker
    /// opened on. A pick for the other side is only saved, and the baseline
    /// puts the window back on the theme it wore.
    pub(super) fn commit_theme(&mut self, ws: &mut WindowState, name: &str, plan: ThemeCommitPlan) {
        let key = plan.key;
        match key {
            "light-theme" => self.cfg.light_theme = name.to_string(),
            "dark-theme" => self.cfg.dark_theme = name.to_string(),
            _ => {}
        }
        if !plan.restore_active {
            ws.theme_preview = None;
            self.set_runtime_theme_name(ws, name);
        } else {
            // Put the window's theme back now, not at the next window event:
            // Enter can come from a control or remote command.
            self.sync_theme_preview(ws);
        }
        // Theme is config-governed, so persist it to the config file, not the
        // session. A session-pinned theme would OVERRIDE the config/compile-time
        // default on restore, so neither a default change nor a fresh-config
        // user would see the new theme. Notify if the write fails so the pick
        // isn't silently lost on the next launch.
        if !self.persist_pref(key, name) {
            fire_notify(
                self.ui_text
                    .text(kettle_i18n::Text::NotifyTitleThemeNotSaved),
                self.ui_text.text(kettle_i18n::Text::NotifyBodyNotSaved),
            );
        }
    }

    pub(super) fn ssh_key(&mut self, ws: &mut WindowState, key: &Key, text: Option<&str>) {
        note_picker_keys(ws);
        if self.modal_editor_key(ws, key) {
            return;
        }
        // One step over `ssh_rows`, the list the painter and pointer use.
        let step = |ws: &mut WindowState, hosts: &[(String, String)], down: bool| {
            if let Some((query, selected)) = ws.ssh_input.as_mut() {
                let rows = ssh_rows(query, hosts, &ws.ssh_imported);
                *selected = ssh_step_selection(&rows, *selected, down);
            }
        };
        // ↑/↓ and, with `vim-menu-nav`, Ctrl+J/K/N/P step; the page keys
        // jump among the hosts. Bare letters keep typing the target.
        match crate::list_keys::text_list_move(key, ws.mods, self.cfg.vim_menu_nav) {
            Some(crate::list_keys::ListMove::PageDown) => return self.page_picker(ws, true),
            Some(crate::list_keys::ListMove::PageUp) => return self.page_picker(ws, false),
            Some(to) => {
                return step(
                    ws,
                    &self.cfg.ssh_hosts,
                    to == crate::list_keys::ListMove::Next,
                );
            }
            None => {}
        }
        match key {
            Key::Named(NamedKey::Escape) => {
                ws.ssh_input = None;
                self.reset_blink_phase(ws);
            }
            Key::Named(NamedKey::Tab) => {
                // Complete to the highlighted host or alias, not merely the
                // first fuzzy result, so keyboard navigation and the input line
                // cannot disagree about what Enter will connect to.
                if let Some((query, selected)) = ws.ssh_input.as_mut()
                    && let Some(name) =
                        ssh_completion(query, *selected, &self.cfg.ssh_hosts, &ws.ssh_imported)
                {
                    query.replace_all(&name, crate::modal_input::MAX_MODAL_INPUT_BYTES);
                    *selected = 0;
                }
            }
            Key::Named(NamedKey::Enter) => match take_ssh_enter(ws, &self.cfg.ssh_hosts) {
                Some(SshEnter::Connect(target)) => {
                    let area = self.area(ws);
                    let (cols, rows) = self.grid_of(ws, area);
                    let geometry = self.pty_geometry_for_grid(ws, cols, rows);
                    match ws
                        .mux
                        .new_ssh_tab_geometry(&self.cfg, geometry, self.waker(), &target)
                    {
                        Ok(_) => self.fire_tab_add_event(ws),
                        Err(e) => log::error!("ssh launch failed: {e}"),
                    }
                    self.resize_all(ws);
                    self.save_session(ws);
                }
                Some(SshEnter::Save(target)) => self.begin_ssh_host_save(ws, &target),
                Some(SshEnter::Remove { name, target }) => {
                    self.confirm_ssh_host_removal(ws, name, target);
                }
                // An invalid typed target leaves the launcher open on the row
                // that explains it; an empty launcher has closed.
                Some(SshEnter::Invalid) | None => {}
            },
            _ => {
                // Modifier filtering, control-character filtering and the byte
                // cap all live in `modal_input` now, shared with the palette,
                // the title editors, the layout picker and the Settings prompt.
                if let Some(t) = crate::modal_input::accept_text(text, ws.mods)
                    && let Some((query, selected)) = ws.ssh_input.as_mut()
                    && crate::modal_input::push_text(query, t)
                {
                    *selected = 0;
                }
            }
        }
    }
}

/// Named keys handled by the confirmation-dialog state machine. Lifted out
/// of winit's `NamedKey` so the pure helper isn't coupled to a UI
/// framework type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmKey {
    Escape,
    Enter,
    Tab,
    ShiftTab,
    Left,
    Right,
    Up,
    Down,
    /// `y` (with `vim-menu-nav`): answer the dialog's QUESTION with yes,
    /// regardless of which button is focused.
    Yes,
    /// `n` (with `vim-menu-nav`): dismiss without dispatching.
    No,
}

/// Outcome of a key press in the confirm dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmKeyResult {
    /// Activate exactly the focused button, including alternate paste actions.
    Activate(usize),
    /// Update `focus_idx` to the new value + redraw.
    Move(usize),
    /// Scroll the body by this many lines.
    Scroll(isize),
    /// Dispatch `on_confirm` + close the modal.
    Confirm,
    /// Close the modal without dispatching.
    Cancel,
    /// Key wasn't a nav key for the modal — caller can pass through
    /// or ignore (we suppress non-nav input while a modal is open).
    Ignore,
}

/// Whether the pointer's hover shows in Settings: not while a chord capture
/// or an inline edit holds the input, where a click does nothing, nor under
/// a dialog, a menu or the theme picker.
pub(super) fn settings_hover_shows(ws: &WindowState) -> bool {
    ws.settings_nav.as_ref().is_some_and(|nav| !nav.capturing)
        && ws.settings_text_edit.is_none()
        && ws.confirm_dialog.is_none()
        && ws.context_menu.is_none()
        && ws.theme_picker_input.is_none()
}

/// How much a close of the tab at `idx` would take: `(panes, busy)`.
///
/// `busy` counts only panes that are NOT sitting idle at an integrated-shell
/// prompt — an idle prompt has no work to lose. A pane with no shell
/// integration cannot prove it is idle, so it reports busy and the prompt
/// still fires; the same goes for a missing tab, where prompting is the
/// conservative answer.
pub(super) fn tab_close_scope(ws: &WindowState, idx: usize) -> (usize, usize) {
    let Some(tab) = ws.mux.tabs.get(idx) else {
        return (1, 1);
    };
    let ids = tab.root.leaf_ids();
    let busy = ids
        .iter()
        .filter(|id| {
            ws.mux
                .panes
                .get(id)
                .map(|p| !p.held && !p.term.shell_idle())
                .unwrap_or(true)
        })
        .count();
    (ids.len(), busy)
}

/// The panes of every tab but `keep`: what Close Other Tabs asks about, and
/// all it may close.
pub(super) fn other_tabs_panes(ws: &WindowState, keep: usize) -> Vec<u64> {
    ws.mux
        .tabs
        .iter()
        .enumerate()
        .filter(|&(idx, _)| idx != keep)
        .flat_map(|(_, tab)| tab.root.leaf_ids())
        .collect()
}

/// How much closing every tab but `keep` would take: `(panes, busy)` across
/// the others, as [`tab_close_scope`] counts each.
pub(super) fn other_tabs_close_scope(ws: &WindowState, keep: usize) -> (usize, usize) {
    (0..ws.mux.tabs.len())
        .filter(|&idx| idx != keep)
        .map(|idx| tab_close_scope(ws, idx))
        .fold((0, 0), |(panes, busy), (p, b)| (panes + p, busy + b))
}

/// How much closing this whole window would take: `(panes, busy)` across
/// every tab. Same idle rule as [`tab_close_scope`].
pub(super) fn window_close_scope(ws: &WindowState) -> (usize, usize) {
    (
        ws.mux.panes.len(),
        ws.mux
            .panes
            .values()
            .filter(|p| !p.held && !p.term.shell_idle())
            .count(),
    )
}

/// Whether a close raises the `ask-before-closing` question.
///
/// The count rule comes first. `busy == 0` is the all-idle skip: nothing is
/// running, so there is nothing to lose. The single-vs-multiple decision then
/// uses the TOTAL scope, not the busy count, so a 3-pane tab with one busy
/// pane still prompts under `multiple-terminals` instead of silently taking
/// all three.
///
/// `busy` comes from OSC 133, which counts every shell without integration as
/// busy, so it cannot tell a `sleep 600` from an idle prompt. `busy` and
/// `busy-or-multiple` therefore also ask [`close_scope_job`] through
/// `any_job`, called only for them, so the syscalls run only when they
/// matter.
pub(super) fn close_needs_prompt(
    policy: kettle_config::AskBeforeClosing,
    scope: usize,
    busy: usize,
    any_job: impl FnOnce() -> LonePaneJob,
) -> bool {
    if busy > 0 && policy.should_prompt(scope) {
        return true;
    }
    policy.asks_for_busy() && any_job() == LonePaneJob::Busy
}

/// Whether the titlebar ✕ or Alt+F4 consults `ask-before-closing`.
/// `Busy` (default) samples actual PTY foreground jobs across all panes in
/// `confirm_close`, so idle multi-pane windows close immediately.
pub(super) fn titlebar_close_consults_policy(
    policy: kettle_config::AskBeforeClosing,
    scope: usize,
) -> bool {
    use kettle_config::AskBeforeClosing;
    matches!(policy, AskBeforeClosing::Always | AskBeforeClosing::Busy)
        || (scope == 1 && policy == AskBeforeClosing::BusyOrMultiple)
}

/// What the PTY says about a pane a close would take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LonePaneJob {
    /// A program other than an idle interactive shell owns the terminal: a
    /// job the shell started, or the pane's own program when that is not an
    /// interactive shell (`vim`, `ssh`, a script).
    Busy,
    /// An interactive shell owns it at its prompt, or the pane's program has
    /// already exited.
    Idle,
    /// The PTY could not say: always on Windows (ConPTY has no foreground
    /// process group), and on Unix when the PTY or the child cannot be
    /// queried, as once the child is gone. [`close_pane_job`] then decides
    /// from OSC 133.
    Unknown,
}

/// One pane's answer for a close: the PTY's verdict, or, when the PTY cannot
/// say, OSC 133's. Such a pane counts as running unless integration shows its
/// shell idle at a prompt, the rule the `busy` count applies to every pane,
/// so `busy` never closes a pane silently unless something shows it idle.
pub(super) fn close_pane_job(
    sampled: LonePaneJob,
    shell_idle: impl FnOnce() -> bool,
) -> LonePaneJob {
    match sampled {
        LonePaneJob::Unknown if shell_idle() => LonePaneJob::Idle,
        LonePaneJob::Unknown => LonePaneJob::Busy,
        known => known,
    }
}

/// What the panes a close would take say together, with the pid behind the
/// first busy verdict. `Busy` as soon as one pane is ([`close_pane_job`]),
/// sampling no further; `Idle` when every pane is idle or held; `Unknown`
/// when the scope holds no live pane, so nothing would be lost. `None` is a
/// pane id the window no longer has.
pub(super) fn close_scope_job<P>(
    panes: impl IntoIterator<Item = Option<P>>,
    held: impl Fn(&P) -> bool,
    mut sample: impl FnMut(&P) -> (LonePaneJob, Option<u32>),
    shell_idle: impl Fn(&P) -> bool,
) -> (LonePaneJob, Option<u32>) {
    let mut live = false;
    for pane in panes.into_iter().flatten() {
        live = true;
        if held(&pane) {
            continue;
        }
        let (job, pid) = sample(&pane);
        if close_pane_job(job, || shell_idle(&pane)) == LonePaneJob::Busy {
            return (LonePaneJob::Busy, pid);
        }
    }
    if live {
        (LonePaneJob::Idle, None)
    } else {
        (LonePaneJob::Unknown, None)
    }
}

/// The close question's body. When one pane would close and the program it
/// would stop is known, the body names that program; otherwise it is the
/// general wording for the scope. The same string is measured, painted and
/// read to screen readers.
///
/// Accepted limitations: a script shows as its interpreter (`bash` for
/// `./deploy.sh`), a pipeline is named after its first command (`cat` for
/// `cat f | less`), the text is not refreshed if the job exits while the
/// question is open, and "closing stops it" is wrong for a program that
/// ignores SIGHUP.
pub(super) fn close_dialog_body(
    tr: &kettle_i18n::Translator,
    action: &ConfirmAction,
    scope: usize,
    program: Option<&str>,
) -> String {
    use kettle_i18n::Text;
    if let Some(program) = program
        && scope == 1
    {
        return tr.confirm_close_running(program);
    }
    let consequence = tr.text(Text::ConfirmCloseConsequences);
    if matches!(action, ConfirmAction::ClosePane(_)) {
        consequence.to_string()
    } else {
        let scope_label = if scope == 2 {
            tr.text(Text::ConfirmCloseBothPanes).to_string()
        } else {
            tr.confirm_close_scope(scope as u64)
        };
        format!("{scope_label} {consequence}")
    }
}

/// The name a close question shows for a program: `argv[0]`'s base name, cut
/// at the first space or `:` (programs that rewrite `argv[0]`, such as
/// `postgres: user db host idle`, put private detail after it), with control
/// and bidirectional characters ending it, invisible ones gone, at most 64
/// characters and 32 columns. `None` when nothing visible is left. `argv[0]`
/// is untrusted: the program sets it.
#[cfg(any(unix, test))]
pub(super) fn close_program_label(argv0: &str) -> Option<String> {
    // Enough for any real program name; a base character can otherwise
    // carry hundreds of combining marks in one column.
    const MAX_NAME_CHARS: usize = 64;
    let name = argv0.strip_prefix('-').unwrap_or(argv0);
    // Rewritten process titles can contain paths and URLs after the name.
    let name = name.split_once(": ").map_or(name, |(exe, _)| exe);
    let first = name.split(char::is_whitespace).next().unwrap_or("");
    let name = if first.contains(['/', '\\']) {
        name.split_once(" (").map_or(name, |(exe, _)| exe)
    } else {
        first
    };
    let name = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let name: String = super::title::sanitize_title(name)
        .chars()
        .filter(|&c| !is_invisible_in_a_name(c))
        .collect();
    let name = name
        .split(|c: char| c.is_whitespace() || c == ':')
        .next()
        .unwrap_or("")
        .trim();
    if crate::text_editor::display_width(name) == 0 {
        return None;
    }
    let mut capped: String = name.chars().take(MAX_NAME_CHARS).collect();
    if capped.len() < name.len() {
        capped.push('…');
    }
    Some(super::menus::ellipsize_menu_label(&capped, 32))
}

/// Characters that draw nothing in a program name, so a program could use
/// them to hide or pad what the question shows: every
/// Default_Ignorable_Code_Point (DerivedCoreProperties.txt) and format
/// character (General_Category Cf) as of Unicode 16.0, and U+2800 BRAILLE
/// PATTERN BLANK, which has width but no ink. The Hangul fillers U+115F,
/// U+1160, U+3164 and U+FFA0 are blank with width too, and are
/// default-ignorable.
#[cfg(any(unix, test))]
fn is_invisible_in_a_name(c: char) -> bool {
    matches!(
        u32::from(c),
        0x00AD
            | 0x034F
            | 0x0600..=0x0605
            | 0x061C
            | 0x06DD
            | 0x070F
            | 0x0890..=0x0891
            | 0x08E2
            | 0x115F..=0x1160
            | 0x17B4..=0x17B5
            | 0x180B..=0x180F
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0x2800
            | 0x3164
            | 0xFE00..=0xFE0F
            | 0xFEFF
            | 0xFFA0
            | 0xFFF0..=0xFFFB
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0000..=0xE0FFF
    )
}

/// The program a busy lone pane would stop, by name, or `None` for a shell
/// (an interactive shell running integration's command is still the shell),
/// for a process whose `argv` cannot be read, and for a name with nothing
/// visible. Only `argv[0]` is used; the arguments may hold secrets.
#[cfg(any(unix, test))]
pub(super) fn busy_program_label(
    pid: u32,
    read_argv: impl Fn(u32) -> Option<Vec<String>>,
    etc_shells: &str,
    configured_shell: Option<&str>,
) -> Option<String> {
    let argv = read_argv(pid)?;
    if argv_is_interactive_shell(&argv, etc_shells, configured_shell) {
        return None;
    }
    close_program_label(argv.first()?)
}

/// The process a busy lone pane's verdict came from: the pane's own child
/// when its group owns the terminal, the foreground group's leader when
/// another group does (the job, or for a pipeline its first command).
#[cfg(any(unix, test))]
pub(super) fn busy_job_pid(
    job: kettle_core::ForegroundJob,
    decided: LonePaneJob,
    child: Option<u32>,
) -> Option<u32> {
    use kettle_core::ForegroundJob;
    match (decided, job) {
        (LonePaneJob::Busy, ForegroundJob::Child) => child,
        (LonePaneJob::Busy, ForegroundJob::Other(leader)) => Some(leader),
        _ => None,
    }
}

/// The pane a one-pane close would take, named by the confirm action so it is
/// the pane the gesture pointed at.
#[cfg(test)]
pub(super) fn lone_pane_in_scope(
    ws: &WindowState,
    scope: usize,
    on_confirm: &ConfirmAction,
) -> Option<u64> {
    if scope != 1 {
        return None;
    }
    let panes = panes_in_close_scope(ws, on_confirm);
    match panes.as_slice() {
        [id] => Some(*id),
        _ => None,
    }
}

/// Panes that `on_confirm` would close.
pub(super) fn panes_in_close_scope(ws: &WindowState, on_confirm: &ConfirmAction) -> Vec<u64> {
    match on_confirm {
        ConfirmAction::ClosePane(id) => vec![*id],
        ConfirmAction::CloseTabHolding(anchor) => ws
            .mux
            .tab_index_of_any_pane(anchor)
            .and_then(|idx| ws.mux.tabs.get(idx))
            .map(|tab| tab.root.leaf_ids())
            .unwrap_or_else(|| anchor.clone()),
        ConfirmAction::CloseOtherTabs { panes, .. } => panes.clone(),
        ConfirmAction::CloseWindow { .. } => ws.mux.panes.keys().copied().collect(),
        ConfirmAction::RebindKeybind { .. }
        | ConfirmAction::ResetKeybind { .. }
        | ConfirmAction::Paste { .. }
        | ConfirmAction::ReplaceSshHost { .. }
        | ConfirmAction::RemoveSshHost { .. } => Vec::new(),
    }
}

/// Sample, at close time, whether a program other than an idle interactive
/// shell owns the pane's terminal.
///
/// "The child" is the pane's spawned process: a shell, a program started
/// with `-e` or a profile command (`vim`, `ssh`, a script), or a wrapper such
/// as `login -pfl`, `/usr/bin/env` or a custom script. Both the PTY's
/// foreground process group and the child's group are read now, from the PTY
/// and the kernel; the background process snapshot is not used, because it
/// can predate a job started a second ago.
///
/// When the child's group owns the terminal, the pane is idle only when the
/// child is an interactive shell and, if OSC 133 integration has marked a
/// prompt in this pane, the shell is at its prompt. Otherwise the child is
/// the program itself, or a non-interactive wrapper running commands in its
/// own group, and closing the pane ends it. The child's current argv is read
/// for this, so an `env zsh` launch that became `zsh` is a shell and a shell
/// that ran `exec vim` is not; the launch argv stands in when it cannot be
/// read.
///
/// When another group owns the terminal and the child is an interactive
/// shell, that group is a job. A wrapper that does not `exec` leaves the real
/// shell as its child, and an interactive shell puts itself in a process
/// group of its own, so the groups differ while the shell sits at its prompt.
/// For such a child, the pane is still idle when the foreground group's
/// leader is a login shell (`argv[0]` starting with `-`) or an interactive
/// shell, by basename in `/etc/shells` or the configured `shell`, and, when
/// OSC 133 integration has marked a prompt in this pane, the shell is at its
/// prompt. A shell running a script or a `-c` command is a job.
///
/// Windows keeps the old behaviour: ConPTY has no foreground process group.
///
/// Alongside the verdict comes, when it is busy, the pid whose program it is
/// ([`busy_job_pid`]), both from one sample of the PTY's foreground group.
pub(super) fn sample_lone_pane_job(
    term: &kettle_core::Terminal,
    launch_argv: &[String],
    configured_shell: Option<&str>,
) -> (LonePaneJob, Option<u32>) {
    #[cfg(unix)]
    {
        let integration_running = term.shell_integration_seen() && !term.shell_at_prompt();
        let shells = std::cell::OnceCell::new();
        let etc_shells = || shells.get_or_init(read_etc_shells).as_str();
        let job = term.foreground_job();
        let decided = classify_lone_pane_job(
            job,
            integration_running,
            || {
                let live = term.child_pid().and_then(kettle_remote::process_argv);
                let argv = live.as_deref().unwrap_or(launch_argv);
                argv_is_interactive_shell(argv, etc_shells(), configured_shell)
            },
            |leader| {
                kettle_remote::process_argv(leader).is_some_and(|argv| {
                    argv_is_interactive_shell(&argv, etc_shells(), configured_shell)
                })
            },
        );
        (decided, busy_job_pid(job, decided, term.child_pid()))
    }
    #[cfg(not(unix))]
    {
        let _ = (term, launch_argv, configured_shell);
        (LonePaneJob::Unknown, None)
    }
}

/// The pure decision behind [`sample_lone_pane_job`]. `child_is_shell` says whether
/// the pane's spawned child is an interactive shell; `leader_is_shell` runs
/// only for a foreground group that is not the child's, under a child that
/// is not a shell.
#[cfg(any(unix, test))]
pub(super) fn classify_lone_pane_job(
    job: kettle_core::ForegroundJob,
    integration_running: bool,
    child_is_shell: impl FnOnce() -> bool,
    leader_is_shell: impl FnOnce(u32) -> bool,
) -> LonePaneJob {
    use kettle_core::ForegroundJob;
    match job {
        ForegroundJob::Unknown => LonePaneJob::Unknown,
        // The child owns the terminal. It is the prompt only when it is an
        // interactive shell that integration, if any, shows at its prompt;
        // otherwise it is the program (`vim`, `ssh`, a script) or a
        // non-interactive wrapper running its commands in its own group.
        ForegroundJob::Child => {
            if !integration_running && child_is_shell() {
                LonePaneJob::Idle
            } else {
                LonePaneJob::Busy
            }
        }
        // The spawned child is the shell, so any other group is a job.
        ForegroundJob::Other(_) if child_is_shell() => LonePaneJob::Busy,
        ForegroundJob::Other(_) if integration_running => LonePaneJob::Busy,
        ForegroundJob::Other(leader) if leader_is_shell(leader) => LonePaneJob::Idle,
        ForegroundJob::Other(_) => LonePaneJob::Busy,
    }
}

/// Whether `argv` is an interactive shell: a login shell, or a program named
/// in `/etc/shells`, by the configured `shell` or among the shells Kettle
/// knows, that runs no script or `-c` command.
#[cfg(any(unix, test))]
pub(super) fn argv_is_interactive_shell(
    argv: &[String],
    etc_shells: &str,
    configured_shell: Option<&str>,
) -> bool {
    fn basename(path: &str) -> &str {
        path.rsplit('/').next().unwrap_or(path)
    }
    let Some(argv0) = argv.first() else {
        return false;
    };
    let login = argv0.starts_with('-');
    let name = basename(argv0.strip_prefix('-').unwrap_or(argv0));
    if name.is_empty() {
        return false;
    }
    let listed = etc_shells
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .any(|line| basename(line) == name);
    let configured = configured_shell.is_some_and(|shell| basename(shell.trim()) == name);
    // The known-shell check also reads the flags, so `bash script.sh` and
    // `sh -c '...'` are jobs even though bash and sh are shells.
    let mut named = argv.to_vec();
    named[0] = name.to_string();
    let known_interactive = kettle_remote::shell_launch_is_interactive(&named);
    if login || listed || configured {
        // A shell Kettle cannot parse the flags of counts only when bare.
        argv.len() == 1 || known_interactive
    } else {
        known_interactive
    }
}

/// `/etc/shells`, bounded; empty when it cannot be read.
#[cfg(unix)]
pub(super) fn read_etc_shells() -> String {
    use std::io::Read;
    const MAX_ETC_SHELLS_BYTES: u64 = 64 * 1024;
    let mut text = String::new();
    if let Ok(file) = std::fs::File::open("/etc/shells") {
        let _ = file.take(MAX_ETC_SHELLS_BYTES).read_to_string(&mut text);
    }
    text
}

/// The focus stops of a confirmation and how its buttons are laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ConfirmStops {
    pub buttons: usize,
    /// A link sits above the buttons. Its stop is `buttons`, and it comes
    /// first in focus order, as it does on screen.
    pub link: bool,
    /// A "Don't ask again" checkbox sits between the link and the buttons.
    /// Its stop is the one after the link's (`buttons + link`).
    pub checkbox: bool,
    /// The buttons are stacked in one column instead of sharing a row.
    pub stacked: bool,
}

/// Pure helper that maps a (current_focus, num_buttons,
/// key) tuple to the next action for the confirm-dialog state
/// machine: a dialog of buttons in one row and nothing else, which is what
/// the tests of the plain state machine drive. The key handler calls
/// [`confirm_stop_keypress`] with the dialog's real arrangement.
#[cfg(test)]
pub(super) fn confirm_dialog_keypress(
    current_focus: usize,
    num_buttons: usize,
    key: ConfirmKey,
) -> ConfirmKeyResult {
    confirm_stop_keypress(
        current_focus,
        ConfirmStops {
            buttons: num_buttons,
            link: false,
            checkbox: false,
            stacked: false,
        },
        key,
    )
}

/// [`confirm_dialog_keypress`] for any arrangement of stops.
///
/// Focus order is what is on screen: the link, the checkbox, then the
/// buttons. Tab and Shift+Tab walk it and wrap. Left and Right walk it and
/// stop at the ends. Up and Down do the same wherever something sits above or
/// below: always in a stack of buttons, and between the link, the checkbox
/// and the row under them. Only a plain row of buttons has nothing vertical
/// to reach, so there Up and Down scroll the body, as PageUp, PageDown, Home
/// and End do in every dialog. Enter on the checkbox activates it, which
/// toggles it.
pub(super) fn confirm_stop_keypress(
    current_focus: usize,
    stops: ConfirmStops,
    key: ConfirmKey,
) -> ConfirmKeyResult {
    let num_buttons = stops.buttons;
    if num_buttons == 0 {
        return ConfirmKeyResult::Cancel;
    }
    // The stops above the buttons, in focus order: the link, the checkbox.
    let lead = usize::from(stops.link) + usize::from(stops.checkbox);
    let count = num_buttons + lead;
    let checkbox_stop = num_buttons + usize::from(stops.link);
    // Position in focus order, and the stop at a position.
    let position = if stops.link && current_focus == num_buttons {
        0
    } else if stops.checkbox && current_focus == checkbox_stop {
        usize::from(stops.link)
    } else {
        current_focus.min(num_buttons - 1) + lead
    };
    let stop_at = |position: usize| {
        if stops.link && position == 0 {
            num_buttons
        } else if stops.checkbox && position == usize::from(stops.link) {
            checkbox_stop
        } else {
            position - lead
        }
    };
    let previous = || {
        if position == 0 {
            ConfirmKeyResult::Ignore
        } else {
            ConfirmKeyResult::Move(stop_at(position - 1))
        }
    };
    let next = || {
        if position + 1 >= count {
            ConfirmKeyResult::Ignore
        } else {
            ConfirmKeyResult::Move(stop_at(position + 1))
        }
    };
    match key {
        ConfirmKey::Escape => ConfirmKeyResult::Cancel,
        ConfirmKey::Enter => {
            if current_focus < count {
                ConfirmKeyResult::Activate(current_focus)
            } else {
                ConfirmKeyResult::Cancel
            }
        }
        ConfirmKey::Tab => ConfirmKeyResult::Move(stop_at((position + 1) % count)),
        ConfirmKey::ShiftTab => ConfirmKeyResult::Move(stop_at((position + count - 1) % count)),
        ConfirmKey::Left => previous(),
        ConfirmKey::Right => next(),
        ConfirmKey::Up | ConfirmKey::Down if stops.stacked => {
            if key == ConfirmKey::Up {
                previous()
            } else {
                next()
            }
        }
        // A row under a link or checkbox: Up climbs to the stop just above
        // it from any button, and Down from the last stop above returns to
        // the first button, the safe one.
        ConfirmKey::Up if lead > 0 => {
            if position == 0 {
                ConfirmKeyResult::Ignore
            } else {
                ConfirmKeyResult::Move(stop_at(position.min(lead) - 1))
            }
        }
        ConfirmKey::Down if lead > 0 => {
            if position < lead {
                ConfirmKeyResult::Move(stop_at(position + 1))
            } else {
                ConfirmKeyResult::Ignore
            }
        }
        ConfirmKey::Up => ConfirmKeyResult::Scroll(-1),
        ConfirmKey::Down => ConfirmKeyResult::Scroll(1),
        // `y`/`n` (`vim-menu-nav`) answer the dialog directly. Unlike Enter,
        // which fires the FOCUSED button, `y` is an explicit answer to the
        // question, so focus is irrelevant.
        ConfirmKey::Yes => ConfirmKeyResult::Confirm,
        ConfirmKey::No => ConfirmKeyResult::Cancel,
    }
}

/// How far a key scrolls a confirmation's body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ConfirmScroll {
    Lines(isize),
    /// Whole pages of the visible body; the handler knows the page size.
    Pages(isize),
    /// Half pages, as vim's Ctrl+D and Ctrl+U move.
    HalfPages(isize),
    Start,
    End,
}

/// What a key press in a confirmation does. `confirm_dialog_key` only carries
/// it out, so every rule about keys lives in [`confirm_key_outcome`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ConfirmKeyOutcome {
    /// Space went down on the focused stop; its release activates it.
    Arm,
    Activate(usize),
    Focus(usize),
    Scroll(ConfirmScroll),
    Cancel,
    Ignore,
}

/// What a key press depends on beside the dialog and the key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ConfirmKeyContext {
    pub vim_menu_nav: bool,
    /// The buttons are stacked, from the dialog's resolved layout.
    pub stacked: bool,
    pub macos: bool,
}

/// The whole key map of a confirmation, as a function of the dialog, the
/// logical key and the modifiers.
///
/// A bare letter never sends a raw paste. Access keys need Alt. Under
/// `vim-menu-nav`, `n` and `q` cancel, `h` and `l` move focus, `j` and `k`
/// act as Down and Up, `g`/`G` and Ctrl+U/Ctrl+D scroll the body to its
/// ends and by half pages, and `y` answers yes only where yes cannot be the
/// unfiltered text: see [`ConfirmDialogState::yes_button`].
pub(super) fn confirm_key_outcome(
    dialog: &ConfirmDialogState,
    key: &Key,
    mods: winit::keyboard::ModifiersState,
    context: ConfirmKeyContext,
) -> ConfirmKeyOutcome {
    let chorded = mods.control_key() || mods.alt_key() || mods.super_key();
    if confirmation_space_key(key) {
        return if chorded {
            ConfirmKeyOutcome::Ignore
        } else {
            ConfirmKeyOutcome::Arm
        };
    }
    // An access key answers before anything else reads the letter.
    if let Some(index) = confirm_access_key_target(dialog, key, mods, context.macos) {
        return ConfirmKeyOutcome::Activate(index);
    }
    let key = match key {
        Key::Named(NamedKey::PageUp) => {
            return ConfirmKeyOutcome::Scroll(ConfirmScroll::Pages(-1));
        }
        Key::Named(NamedKey::PageDown) => {
            return ConfirmKeyOutcome::Scroll(ConfirmScroll::Pages(1));
        }
        Key::Named(NamedKey::Home) => return ConfirmKeyOutcome::Scroll(ConfirmScroll::Start),
        Key::Named(NamedKey::End) => return ConfirmKeyOutcome::Scroll(ConfirmScroll::End),
        Key::Named(NamedKey::Escape) => ConfirmKey::Escape,
        Key::Named(NamedKey::Enter) => ConfirmKey::Enter,
        Key::Named(NamedKey::Tab) if mods.shift_key() => ConfirmKey::ShiftTab,
        Key::Named(NamedKey::Tab) => ConfirmKey::Tab,
        Key::Named(NamedKey::ArrowLeft) => ConfirmKey::Left,
        Key::Named(NamedKey::ArrowRight) => ConfirmKey::Right,
        Key::Named(NamedKey::ArrowUp) => ConfirmKey::Up,
        Key::Named(NamedKey::ArrowDown) => ConfirmKey::Down,
        Key::Character(letter) if context.vim_menu_nav && !chorded => {
            match letter.to_ascii_lowercase().as_str() {
                "y" => ConfirmKey::Yes,
                "n" | "q" => ConfirmKey::No,
                "h" => ConfirmKey::Left,
                "l" => ConfirmKey::Right,
                "j" => ConfirmKey::Down,
                "k" => ConfirmKey::Up,
                "g" if mods.shift_key() => return ConfirmKeyOutcome::Scroll(ConfirmScroll::End),
                "g" => return ConfirmKeyOutcome::Scroll(ConfirmScroll::Start),
                _ => return ConfirmKeyOutcome::Ignore,
            }
        }
        Key::Character(letter)
            if context.vim_menu_nav
                && mods.control_key()
                && !mods.alt_key()
                && !mods.super_key()
                && !mods.shift_key() =>
        {
            return match letter.to_ascii_lowercase().as_str() {
                "d" => ConfirmKeyOutcome::Scroll(ConfirmScroll::HalfPages(1)),
                "u" => ConfirmKeyOutcome::Scroll(ConfirmScroll::HalfPages(-1)),
                "f" => ConfirmKeyOutcome::Scroll(ConfirmScroll::Pages(1)),
                "b" => ConfirmKeyOutcome::Scroll(ConfirmScroll::Pages(-1)),
                _ => ConfirmKeyOutcome::Ignore,
            };
        }
        _ => return ConfirmKeyOutcome::Ignore,
    };
    let stops = ConfirmStops {
        buttons: dialog.buttons.len(),
        link: dialog.link_stop().is_some(),
        checkbox: dialog.checkbox_stop().is_some(),
        stacked: context.stacked,
    };
    match confirm_stop_keypress(dialog.focus_idx, stops, key) {
        ConfirmKeyResult::Move(index) => ConfirmKeyOutcome::Focus(index),
        ConfirmKeyResult::Scroll(lines) => ConfirmKeyOutcome::Scroll(ConfirmScroll::Lines(lines)),
        ConfirmKeyResult::Activate(index) => ConfirmKeyOutcome::Activate(index),
        ConfirmKeyResult::Confirm => dialog
            .yes_button()
            .map_or(ConfirmKeyOutcome::Ignore, ConfirmKeyOutcome::Activate),
        ConfirmKeyResult::Cancel => ConfirmKeyOutcome::Cancel,
        ConfirmKeyResult::Ignore => ConfirmKeyOutcome::Ignore,
    }
}

/// What activating a focus stop does.
#[derive(Debug, Clone)]
pub(super) enum ConfirmStopAction {
    Cancel,
    /// The Settings link of a paste question: Cancel, then Settings on the
    /// Paste protection row. It carries no paste, so it can deliver none.
    PasteSettings,
    Dispatch(ConfirmAction),
}

/// The action of focus stop `index`: a button, or the link one past them.
/// `None` for an index that is no stop.
pub(super) fn confirm_stop_action(
    dialog: &ConfirmDialogState,
    index: usize,
) -> Option<ConfirmStopAction> {
    if dialog.link_stop() == Some(index) {
        return Some(ConfirmStopAction::PasteSettings);
    }
    match dialog.buttons.get(index)? {
        ConfirmButton::Cancel => Some(ConfirmStopAction::Cancel),
        ConfirmButton::Confirm { .. }
        | ConfirmButton::PasteOneLine { .. }
        | ConfirmButton::PasteWithoutControls { .. } => {
            confirmation_button_action(dialog, index).map(ConfirmStopAction::Dispatch)
        }
    }
}

/// Toggles the optional "Don't ask again" checkbox when `index` targets it.
pub(super) fn toggle_confirm_checkbox(ws: &mut WindowState, index: usize) -> bool {
    let Some(dialog) = ws
        .confirm_dialog
        .as_mut()
        .filter(|d| d.checkbox_stop() == Some(index))
    else {
        return false;
    };
    dialog.dont_ask_again = Some(!dialog.dont_ask_again.unwrap_or(false));
    dialog.armed_press = None;
    dialog.space_pressed = None;
    true
}

/// Whether confirming `action` should persist `ask-before-closing = never`.
pub(super) fn should_persist_never_on_confirm(
    action: &ConfirmAction,
    dont_ask_checked: bool,
) -> bool {
    dont_ask_checked
        && matches!(
            action,
            ConfirmAction::CloseWindow { .. }
                | ConfirmAction::CloseTabHolding(_)
                | ConfirmAction::CloseOtherTabs { .. }
                | ConfirmAction::ClosePane(_)
        )
}

/// What the app still does after a stop has answered the question.
#[derive(Debug)]
pub(super) enum ConfirmFollowUp {
    /// Open Settings on the row that edits this config key.
    Settings(&'static str),
    /// Carry out the chosen action.
    Dispatch(ConfirmAction),
}

/// Answer the open question with focus stop `index`, as far as the window
/// goes: the dialog closes, and with it whatever its answer does not carry.
/// Cancel and the Settings link carry nothing, so no paste can follow them;
/// the link then opens Settings on the Paste protection row. `None` when no
/// question is open, `index` is no stop, or nothing is left to do.
pub(super) fn answer_confirm_stop(ws: &mut WindowState, index: usize) -> Option<ConfirmFollowUp> {
    let action = ws
        .confirm_dialog
        .as_ref()
        .and_then(|dialog| confirm_stop_action(dialog, index))?;
    cancel_confirm_dialog_in(ws);
    match action {
        ConfirmStopAction::Cancel => None,
        ConfirmStopAction::PasteSettings => Some(ConfirmFollowUp::Settings("paste-protection")),
        ConfirmStopAction::Dispatch(action) => Some(ConfirmFollowUp::Dispatch(action)),
    }
}

/// Dismiss a confirmation without its action: the whole of Cancel. The
/// dialog owns its pending action (a paste's text, target and broadcast
/// consent), so dropping it discards them. The paste queue is not touched:
/// input that came ready while the question was open was already refused
/// (see `confirmation_refuses_queued_input`), and what is still waiting is
/// delivered or refused on its own terms afterwards.
pub(super) fn cancel_confirm_dialog_in(ws: &mut WindowState) {
    ws.confirm_dialog = None;
    ws.confirm_hover = None;
    ws.wheel.reset();
    ws.lane_wheel.reset();
    ws.accessibility_pending = true;
}

/// Whether a confirmation shows and answers access keys (Alt and a letter).
/// macOS has no such convention, so its dialogs have none.
pub(super) fn confirm_access_keys(macos: bool) -> bool {
    !macos
}

/// The stop an Alt+letter press activates. Only the character the keyboard
/// layout produced is compared: a key's place on a US keyboard is never used,
/// since on another Latin layout that place belongs to a different letter and
/// could pick a button the user did not name. `None` unless Alt alone (Shift
/// allowed) is held.
pub(super) fn confirm_access_key_target(
    dialog: &ConfirmDialogState,
    key: &Key,
    mods: winit::keyboard::ModifiersState,
    macos: bool,
) -> Option<usize> {
    if !confirm_access_keys(macos) || !mods.alt_key() || mods.control_key() || mods.super_key() {
        return None;
    }
    let Key::Character(letter) = key else {
        return None;
    };
    dialog.access_key_stop(letter)
}

/// The text a confirmation button shows. Painting and hit testing both use it,
/// so a click lands on what is drawn in every language.
fn confirm_button_label<'a>(button: &'a ConfirmButton, tr: &kettle_i18n::Translator) -> &'a str {
    match button {
        ConfirmButton::Cancel => tr.text(kettle_i18n::Text::ConfirmButtonCancel),
        ConfirmButton::Confirm { label, .. }
        | ConfirmButton::PasteOneLine { label }
        | ConfirmButton::PasteWithoutControls { label } => label.as_str(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ConfirmAccessibilityAction {
    Focus(usize),
    Activate(usize),
    Scroll(isize),
}

pub(super) fn confirmation_accessibility_action(
    target: NodeId,
    action: AccessibilityAction,
    count: usize,
) -> Option<ConfirmAccessibilityAction> {
    if let Some(index) = accessibility_confirm_button_index(target) {
        if index >= count {
            return None;
        }
        return match action {
            AccessibilityAction::Focus => Some(ConfirmAccessibilityAction::Focus(index)),
            AccessibilityAction::Click => Some(ConfirmAccessibilityAction::Activate(index)),
            _ => None,
        };
    }
    if target == accessibility_modal_id(1, 0) {
        return match action {
            AccessibilityAction::ScrollUp => Some(ConfirmAccessibilityAction::Scroll(-1)),
            AccessibilityAction::ScrollDown => Some(ConfirmAccessibilityAction::Scroll(1)),
            _ => None,
        };
    }
    None
}

pub(super) fn confirm_dialog_overlay(
    dialog: &ConfirmDialogState,
    tr: &kettle_i18n::Translator,
) -> kettle_render::ConfirmDialogOverlay {
    let paste = dialog.paste.as_deref();
    kettle_render::ConfirmDialogOverlay {
        heading: dialog.heading.clone(),
        body: dialog.body.clone(),
        buttons: dialog
            .buttons
            .iter()
            .enumerate()
            .map(|(index, button)| {
                let destructive = button.destructive();
                kettle_render::ConfirmDialogButton {
                    label: confirm_button_label(button, tr).to_string(),
                    destructive,
                    // A paste question marks one choice as recommended; the
                    // others that are not destructive stay neutral.
                    neutral: paste.is_some_and(|paste| paste.recommended != index) && !destructive,
                    access_key: paste
                        .and_then(|paste| paste.access_keys.get(index))
                        .copied()
                        .flatten(),
                }
            })
            .collect(),
        focus_idx: dialog.focus_idx,
        hover_idx: None,
        pressed_idx: dialog.space_pressed,
        scroll: dialog.scroll,
        detail: paste.map(|paste| paste.detail.clone()),
        dont_ask_again: dialog.dont_ask_again,
        dont_ask_again_label: dialog
            .dont_ask_again
            .map(|_| tr.text(kettle_i18n::Text::ConfirmDontAskAgain).to_string()),
        dont_ask_again_hovered: false,
        link_hovered: false,
    }
}

/// The focus stop under the pointer: a button, the link at
/// `ConfirmDialogLayout::link_stop`, or the checkbox at `checkbox_stop`.
pub(super) fn confirm_dialog_button_hit(
    layout: &kettle_render::ConfirmDialogLayout,
    px: f32,
    py: f32,
) -> Option<usize> {
    layout
        .buttons
        .iter()
        .position(|&rect| rect_contains(rect, px, py))
        .or_else(|| {
            let link = layout.link_stop()?;
            rect_contains(layout.stop_rect(link)?, px, py).then_some(link)
        })
        .or_else(|| {
            let checkbox = layout.checkbox_stop()?;
            rect_contains(layout.stop_rect(checkbox)?, px, py).then_some(checkbox)
        })
}

pub(super) fn confirmation_space_key(key: &Key) -> bool {
    key == &Key::Named(NamedKey::Space) || matches!(key, Key::Character(text) if text == " ")
}

pub(super) fn confirmation_space_release_target(
    armed: &mut Option<usize>,
    focused: usize,
    ui_owned: bool,
) -> Option<usize> {
    armed.take().filter(|index| ui_owned && *index == focused)
}

pub(super) fn confirm_release_target(
    armed: Option<(usize, (f32, f32, f32, f32))>,
    layout: &kettle_render::ConfirmDialogLayout,
    px: f32,
    py: f32,
) -> Option<usize> {
    let armed = armed?;
    let reached = confirm_dialog_button_hit(layout, px, py)
        .and_then(|index| layout.stop_rect(index).map(|rect| (index, rect)));
    release_button_target(Some(armed), reached).map(|(index, _)| index)
}

/// Vi-mode UI ownership. Cursor, viewport following, and selection coordinates
/// live in alacritty_terminal's `Term`; that engine rotates them with output,
/// history eviction, and reflow. Keeping only the owning pane id and visual
/// state here prevents a second coordinate model from drifting.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ViState {
    pub(super) pane_id: u64,
    pub(super) visual: bool,
}

/// Whether a window close should also empty the mux before the session is
/// saved.
///
/// `close_window` means "this window is finished" and saves an empty session so
/// the next launch starts fresh. The titlebar ✕ / Alt+F4 means "put this away"
/// and leaves the session restorable. Both close the window and differ only in
/// what the next launch shows. That must not depend on whether the
/// `ask-before-closing` prompt appeared in between, so the confirm action
/// carries this choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropPanes {
    Yes,
    No,
}

/// Deferred actions for close confirmation and keybind conflicts.
#[allow(clippy::enum_variant_names)] // close-family prefix is intentional
#[derive(Debug, Clone)]
pub enum ConfirmAction {
    /// Consent applies only to the original pane or unchanged broadcast scope.
    Paste {
        target: Option<u64>,
        text: String,
        broadcast: crate::mux::BroadcastScope,
        recipients: Vec<u64>,
        /// The question was asked for a recipient with bracketed paste off,
        /// so it described every control as reaching the program.
        unbracketed: bool,
    },
    /// Close the entire window (every tab + every pane).
    ///
    /// `drop_panes` carries the requester's intent through the prompt, so
    /// confirming does what the gesture would have done unprompted.
    CloseWindow { drop_panes: DropPanes },
    /// Close whichever tab holds any of these panes.
    ///
    /// Every tab close routes through here, including the focused-tab one.
    /// A prompt can sit unanswered for as long as the user takes, and in that
    /// time a shell exiting renumbers the tabs — so "the tab at index N" and
    /// "the focused tab" both stop meaning what they meant when the prompt
    /// went up. Naming the tab by the panes it held is stable across that; an
    /// empty resolution means the tab is already gone.
    CloseTabHolding(Vec<u64>),
    /// Close Other Tabs, from the menu of the tab holding any of the panes
    /// `keep`: close `panes`, the other tabs' panes the question was about,
    /// and nothing that opened while it was on screen, a tab or a split. Both
    /// are named by pane ids for the same reason as `CloseTabHolding`.
    CloseOtherTabs { keep: Vec<u64>, panes: Vec<u64> },
    /// Close this specific pane.
    ///
    /// Carries the id for the same reason: while the prompt is up, the
    /// focused pane can change — the target's own shell exiting promotes a
    /// sibling into focus — and confirming would then close the sibling, which
    /// may be a tmux or agent session the user never selected.
    ClosePane(u64),
    /// Finish a Settings keybind rebind that would otherwise silently steal
    /// a chord already bound to a different action. Once the user confirms
    /// the reassignment, applies via `App::apply_keybind_rebind`, the same
    /// call as the direct (no-conflict) rebind path.
    RebindKeybind {
        trig: Trigger,
        act: Action,
        action_name: &'static str,
    },
    /// Finish a Settings keybind reset that would reclaim a default chord
    /// currently bound to a different action.
    ResetKeybind { action_name: &'static str },
    /// Save `new_target` under the existing SSH host `name`, which the
    /// launcher showed connecting to `old_target`. The write refuses if the
    /// file no longer holds `old_target` for the name.
    ReplaceSshHost {
        name: String,
        old_target: String,
        new_target: String,
    },
    /// Remove the configured SSH host `name` that connects to `target`.
    RemoveSshHost { name: String, target: String },
}

/// Buttons in a confirmation. Close and rebind questions use Cancel/Confirm;
/// paste questions also offer one-line and control-removing alternatives.
#[derive(Debug, Clone)]
pub enum ConfirmButton {
    PasteWithoutControls {
        label: String,
    },
    PasteOneLine {
        label: String,
    },
    /// Dismiss the modal without action. Always the safe default.
    Cancel,
    /// Dispatch the dialog's action using destructive or ordinary styling.
    Confirm {
        label: String,
        destructive: bool,
    },
}

impl ConfirmButton {
    /// Whether the button carries the warning colour.
    ///
    /// One arm per variant avoids an AArch64 code-generation fault in rustc
    /// stable 1.99.1 and 1.100.0, and nightly 1.102.0 (LLVM 23), at
    /// `opt-level` 1 (dev and test builds) or `s`. Read in a projecting
    /// closure, `matches!(button, Self::Confirm { destructive: true, .. })`
    /// was lowered to `lsr #63` of the tag word and a `bic` of the flag byte
    /// with it, not to a select: for the other variants the flag came back as
    /// the low byte of their label's length with bit 0 cleared. The MIR and
    /// LLVM IR are right and no `unsafe` is involved. The detector is
    /// `every_paste_button_projects_its_own_flag_and_sends_its_own_text`,
    /// on arm64 hosts. Upstream issue: none filed yet.
    pub(super) fn destructive(&self) -> bool {
        match self {
            Self::Confirm { destructive, .. } => *destructive,
            Self::Cancel | Self::PasteOneLine { .. } | Self::PasteWithoutControls { .. } => false,
        }
    }
}

/// Live state for an open confirm dialog. `focus_idx`
/// points into `buttons` and the renderer / keyboard nav follow it.
#[derive(Debug, Clone)]
pub struct ConfirmDialogState {
    pub heading: String,
    pub body: String,
    pub buttons: Vec<ConfirmButton>,
    /// The focused stop: a button, or `buttons.len()` for the Settings link
    /// of a paste question.
    pub focus_idx: usize,
    pub on_confirm: ConfirmAction,
    pub scroll: usize,
    pub armed_press: Option<(usize, (f32, f32, f32, f32))>,
    pub space_pressed: Option<usize>,
    /// What only a paste question has: its preview, findings, policy link,
    /// access keys and recommended choice.
    pub paste: Option<Box<PasteQuestion>>,
    /// Close confirmations show a "Don't ask again" checkbox (`Some(checked)`).
    pub dont_ask_again: Option<bool>,
}

/// The parts of a Confirm paste dialog beyond a heading, a body and buttons.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteQuestion {
    /// The preview, summary, findings and policy line as the renderer shows
    /// them, and the question as assistive technology reads it. Private like
    /// the pasted text: never logged or sent over ctl.
    pub detail: kettle_render::ConfirmDialogDetail,
    /// One access key per button, in button order; all `None` where the
    /// platform has no access keys.
    pub access_keys: Vec<Option<char>>,
    /// The button `y` chooses under `vim-menu-nav`, and the only one drawn in
    /// the accent colour: the sanitised paste when the text has controls.
    pub recommended: usize,
}

impl ConfirmDialogState {
    /// The focus stop of the Settings link, one past the last button.
    pub(super) fn link_stop(&self) -> Option<usize> {
        self.paste
            .as_ref()
            .filter(|paste| !paste.detail.link.is_empty())
            .map(|_| self.buttons.len())
    }

    /// Focus stop of the optional "Don't ask again" checkbox.
    pub(super) fn checkbox_stop(&self) -> Option<usize> {
        self.dont_ask_again
            .map(|_| self.buttons.len() + usize::from(self.link_stop().is_some()))
    }

    /// Buttons, link, and optional checkbox.
    pub(super) fn stop_count(&self) -> usize {
        self.buttons.len()
            + usize::from(self.link_stop().is_some())
            + usize::from(self.dont_ask_again.is_some())
    }

    /// The button a bare `y` (`vim-menu-nav`) answers with, if any.
    ///
    /// A bare letter can be typed ahead of the dialog, so in a paste question
    /// it must not choose anything that can run on its own. `y` takes the
    /// recommended choice only when that is the sanitising one, and only when
    /// the sanitised text cannot run a line: every recipient has bracketed
    /// paste on, or the text has no line break left. Otherwise, and when the
    /// recommended choice is the plain Paste, `y` does nothing: Enter on the
    /// focused button or the access key chooses. Any other confirmation keeps
    /// `y` on its affirmative button.
    pub(super) fn yes_button(&self) -> Option<usize> {
        let Some(paste) = &self.paste else {
            return self
                .buttons
                .iter()
                .position(|button| matches!(button, ConfirmButton::Confirm { .. }));
        };
        let index = paste.recommended;
        if !matches!(
            self.buttons.get(index),
            Some(ConfirmButton::PasteWithoutControls { .. })
        ) {
            return None;
        }
        let ConfirmAction::Paste {
            text, unbracketed, ..
        } = confirmation_button_action(self, index)?
        else {
            return None;
        };
        // Outside bracketed paste each line break arrives as Enter.
        (!unbracketed || !text.contains(['\n', '\r'])).then_some(index)
    }

    /// The stop whose access key is `letter`, compared without case.
    pub(super) fn access_key_stop(&self, letter: &str) -> Option<usize> {
        let paste = self.paste.as_ref()?;
        let same = |key: &Option<char>| {
            key.is_some_and(|key| {
                key.to_lowercase()
                    .eq(letter.chars().flat_map(char::to_lowercase))
            })
        };
        paste.access_keys.iter().position(same).or_else(|| {
            self.link_stop()
                .filter(|_| same(&paste.detail.link_access_key))
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ModalKind {
    ContextMenu,
    Palette,
    Theme,
    Layout,
    GlobalSearch,
    Ssh,
    Title,
    Hint,
    SettingsCapture,
    Settings,
    Confirmation,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OutsidePress {
    Keep,
    DismissConsume,
    DismissForward,
}
fn outside_press_policy(kind: ModalKind, inside: bool, button: u8) -> OutsidePress {
    if inside || kind == ModalKind::Confirmation {
        OutsidePress::Keep
    } else if kind == ModalKind::ContextMenu && button == 2 {
        OutsidePress::DismissForward
    } else {
        OutsidePress::DismissConsume
    }
}

/// Mutation sink shared by native and control pointer dispatch.
pub(super) fn dispatch_modal_press(
    ws: &mut WindowState,
    kind: ModalKind,
    inside: bool,
    button: u8,
) -> bool {
    if kind == ModalKind::Confirmation {
        return true;
    }
    let action = outside_press_policy(kind, inside, button);
    if action == OutsidePress::Keep {
        return false;
    }
    match kind {
        ModalKind::ContextMenu => ws.context_menu = None,
        ModalKind::Palette => ws.palette_input = None,
        ModalKind::Theme => ws.theme_picker_input = None,
        ModalKind::Layout => ws.layout_picker_input = None,
        ModalKind::GlobalSearch => {
            ws.global_search_input = None;
            ws.global_search_hits.clear();
            ws.global_search_query.clear();
        }
        ModalKind::Ssh => ws.ssh_input = None,
        ModalKind::Title => {
            ws.editing_title = None;
            ws.pending_resize = true;
        }
        ModalKind::Hint => ws.hint_state = None,
        ModalKind::SettingsCapture => {
            ws.settings_text_edit = None;
            if let Some(nav) = &mut ws.settings_nav {
                nav.capturing = false;
            }
        }
        ModalKind::Settings => ws.settings_nav = None,
        ModalKind::Confirmation => return false,
    }
    ws.dragging_modal_editor = false;
    if ws.ime_preedit.is_some()
        && let Some(window) = &ws.window
    {
        window.set_ime_allowed(false);
        #[cfg(target_os = "macos")]
        discard_native_marked_text(window);
        window.set_ime_allowed(true);
    }
    end_modal_composition(ws);
    ws.accessibility_pending = true;
    if let Some(window) = &ws.window {
        window.request_redraw();
    }
    action == OutsidePress::DismissConsume
}

pub(super) fn project_modal_editor(
    editor: &crate::text_editor::TextEditor,
    preedit: Option<&(String, Option<(usize, usize)>)>,
) -> (String, usize, Option<(usize, usize)>) {
    let mut text = editor.text().to_string();
    let mut cursor = editor.cursor();
    let mut selection = editor.selection().map(|r| (r.start, r.end));
    if let Some((preedit, focus)) = preedit {
        let range = editor.selection().unwrap_or(cursor..cursor);
        text.replace_range(range.clone(), preedit);
        cursor = range.start + ime_preedit_focus(preedit, *focus);
        selection = None;
    }
    (text, cursor, selection)
}

/// What the open picker's empty query field says it is for: the command
/// palette's placeholder, or nothing for the other pickers. The renderer
/// fits and paints this same translated string.
pub(super) fn picker_placeholder(ws: &WindowState, tr: &kettle_i18n::Translator) -> String {
    if ws.palette_input.is_some() {
        tr.text(if ws.palette_bound_only {
            kettle_i18n::Text::PickerPlaceholderShortcuts
        } else {
            kettle_i18n::Text::PickerPlaceholderCommand
        })
        .to_string()
    } else if ws.global_search_input.is_some() {
        tr.text(kettle_i18n::Text::PickerPlaceholderFindAll)
            .to_string()
    } else {
        String::new()
    }
}

/// Where a press reaches `field` to place its caret: anywhere on a picker's
/// header, else only the editor slot between its prefix and its hint. `cw` is
/// the field's own cell width (`text_field_cell_width`).
pub(super) fn text_field_press_rect(field: &kettle_render::TextFieldOverlay, cw: f32) -> Rect {
    if field.picker_header {
        field.rect
    } else {
        kettle_render::text_field_rects(field, cw)[1]
    }
}

pub(super) fn modal_editor(ws: &WindowState) -> Option<&crate::text_editor::TextEditor> {
    if ws.confirm_dialog.is_some() || ws.context_menu.is_some() {
        return None;
    }
    if let Some((editor, _)) = &ws.palette_input {
        Some(editor)
    } else if let Some(state) = &ws.theme_picker_input {
        Some(&state.query)
    } else if let Some(state) = &ws.settings_text_edit {
        Some(&state.buf)
    } else if let Some(nav) = ws.settings_nav.as_ref().filter(|nav| nav.search_focused) {
        Some(&nav.query)
    } else if let Some((editor, _)) = &ws.layout_picker_input {
        Some(editor)
    } else if let Some((editor, _)) = &ws.global_search_input {
        Some(editor)
    } else if let Some((editor, _)) = &ws.ssh_input {
        Some(editor)
    } else {
        ws.editing_title.as_ref().map(|state| &state.input)
    }
}

pub(super) fn modal_editor_mut(
    ws: &mut WindowState,
) -> Option<&mut crate::text_editor::TextEditor> {
    if ws.confirm_dialog.is_some() || ws.context_menu.is_some() {
        return None;
    }
    if let Some((editor, _)) = &mut ws.palette_input {
        Some(editor)
    } else if let Some(state) = &mut ws.theme_picker_input {
        Some(&mut state.query)
    } else if let Some(state) = &mut ws.settings_text_edit {
        Some(&mut state.buf)
    } else if let Some(nav) = ws.settings_nav.as_mut().filter(|nav| nav.search_focused) {
        Some(&mut nav.query)
    } else if let Some((editor, _)) = &mut ws.layout_picker_input {
        Some(editor)
    } else if let Some((editor, _)) = &mut ws.global_search_input {
        Some(editor)
    } else if let Some((editor, _)) = &mut ws.ssh_input {
        Some(editor)
    } else {
        ws.editing_title.as_mut().map(|state| &mut state.input)
    }
}

pub(super) fn reset_modal_results(ws: &mut WindowState) {
    if let Some((_, selected)) = ws.palette_input.as_mut() {
        *selected = 0;
    }
    if let Some(state) = ws.theme_picker_input.as_mut() {
        state.selected = 0;
    }
    if let Some((_, selected)) = ws.layout_picker_input.as_mut() {
        *selected = 0;
    }
    if let Some((_, selected)) = ws.global_search_input.as_mut() {
        *selected = 0;
    }
    if let Some((_, selected)) = ws.ssh_input.as_mut() {
        *selected = 0;
    }
}

fn keybind_save_outcome(
    result: std::io::Result<Option<kettle_config::ConfigSaved>>,
    op: &str,
) -> KeybindSaveOutcome {
    match result {
        Ok(Some(saved)) if saved.not_durable.is_some() => KeybindSaveOutcome::NotDurable,
        Ok(_) => KeybindSaveOutcome::Saved,
        Err(e) => {
            log::warn!("{op} failed: {e}");
            KeybindSaveOutcome::Failed
        }
    }
}

pub(super) fn persist_keybind_rebind_outcome(
    path: Option<&std::path::Path>,
    stale: &[String],
    label: &str,
    action_name: &str,
) -> KeybindSaveOutcome {
    let Some(path) = path else {
        log::warn!(
            "apply_keybind_rebind: no config path resolved \
             (set $XDG_CONFIG_HOME or pass --config)"
        );
        return KeybindSaveOutcome::Failed;
    };

    keybind_save_outcome(
        kettle_config::rebind_keybind_reporting(path, stale, label, action_name).map(Some),
        &format!("rebind_keybind({label}={action_name})"),
    )
}

#[cfg(test)]
pub(super) fn persist_keybind_rebind(
    path: Option<&std::path::Path>,
    stale: &[String],
    label: &str,
    action_name: &str,
) -> bool {
    matches!(
        persist_keybind_rebind_outcome(path, stale, label, action_name),
        KeybindSaveOutcome::Saved | KeybindSaveOutcome::NotDurable
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum KeybindSaveOutcome {
    Saved,
    NotDurable,
    Failed,
}

pub(super) fn persist_keybind_unbind_outcome(
    path: Option<&std::path::Path>,
    stale: &[String],
) -> KeybindSaveOutcome {
    let Some(path) = path else {
        log::warn!(
            "apply_keybind_unbind: no config path resolved \
             (set $XDG_CONFIG_HOME or pass --config)"
        );
        return KeybindSaveOutcome::Failed;
    };

    keybind_save_outcome(
        kettle_config::unbind_keybinds(path, stale),
        &format!("unbind_keybinds({stale:?})"),
    )
}

#[cfg(test)]
pub(super) fn persist_keybind_unbind(path: Option<&std::path::Path>, stale: &[String]) -> bool {
    matches!(
        persist_keybind_unbind_outcome(path, stale),
        KeybindSaveOutcome::Saved | KeybindSaveOutcome::NotDurable
    )
}

fn finish_keybind_save(
    ui_text: &kettle_i18n::Translator,
    outcome: KeybindSaveOutcome,
    apply_live: impl FnOnce(),
) -> bool {
    match outcome {
        KeybindSaveOutcome::Failed => {
            fire_notify(
                ui_text.text(kettle_i18n::Text::NotifyTitleKeybindNotSaved),
                ui_text.text(kettle_i18n::Text::NotifyBodySettingNotApplied),
            );
            false
        }
        KeybindSaveOutcome::Saved | KeybindSaveOutcome::NotDurable => {
            apply_live();
            if outcome == KeybindSaveOutcome::NotDurable {
                fire_notify(
                    ui_text.text(kettle_i18n::Text::NotifyTitleSettingNotDurable),
                    ui_text.text(kettle_i18n::Text::NotifyBodySettingNotDurable),
                );
            }
            true
        }
    }
}

pub(super) fn apply_keybind_rebind_outcome(
    cfg: &mut kettle_config::Config,
    ui_text: &kettle_i18n::Translator,
    outcome: KeybindSaveOutcome,
    trig: Trigger,
    act: Action,
) -> bool {
    finish_keybind_save(ui_text, outcome, || {
        cfg.keybinds.retain(|_, v| *v != act);
        cfg.keybinds.insert(trig, act);
        cfg.keybinds_declared.insert(trig);
    })
}

pub(super) fn apply_keybind_rebind_with(
    cfg: &mut kettle_config::Config,
    path: Option<&std::path::Path>,
    ui_text: &kettle_i18n::Translator,
    trig: Trigger,
    act: Action,
    action_name: &str,
) -> bool {
    let label = trig.label();
    let stale: Vec<String> = cfg
        .keybinds
        .iter()
        .filter(|(t, v)| **v == act && **t != trig)
        .map(|(t, _)| t.label())
        .collect();
    // Persist first so live keybinds and the macOS menu bar never drift ahead
    // of disk when the config write fails or is rejected.
    let outcome = persist_keybind_rebind_outcome(path, &stale, &label, action_name);
    apply_keybind_rebind_outcome(cfg, ui_text, outcome, trig, act)
}

pub(super) fn apply_keybind_unbind_with(
    cfg: &mut kettle_config::Config,
    path: Option<&std::path::Path>,
    ui_text: &kettle_i18n::Translator,
    act: Action,
) -> bool {
    let mut stale: Vec<String> = cfg
        .keybinds
        .iter()
        .filter(|(_, v)| **v == act)
        .map(|(t, _)| t.label())
        .collect();
    stale.sort();
    if stale.is_empty() {
        return true;
    }
    let outcome = persist_keybind_unbind_outcome(path, &stale);
    finish_keybind_save(ui_text, outcome, || {
        cfg.keybinds.retain(|t, v| {
            if *v == act {
                cfg.keybinds_declared.insert(*t);
                false
            } else {
                true
            }
        });
    })
}

fn keybind_conflict_dialog(
    chord_label: &str,
    stolen_from: &Action,
    target: &Action,
    ui_text: &kettle_i18n::Translator,
    on_confirm: ConfirmAction,
) -> ConfirmDialogState {
    let stolen_name = crate::settings::confirmation_action_label(stolen_from, ui_text);
    let new_name = crate::settings::confirmation_action_label(target, ui_text);
    let body = if stolen_name == new_name {
        ui_text
            .text(kettle_i18n::Text::ConfirmRebindGeneric)
            .to_string()
    } else {
        ui_text.confirm_rebind_body(&stolen_name, &new_name)
    };
    ConfirmDialogState {
        heading: ui_text.confirm_rebind_title(chord_label),
        body,
        buttons: vec![
            ConfirmButton::Cancel,
            ConfirmButton::Confirm {
                label: ui_text
                    .text(kettle_i18n::Text::ConfirmButtonReassign)
                    .to_string(),
                destructive: false,
            },
        ],
        focus_idx: 0,
        scroll: 0,
        armed_press: None,
        space_pressed: None,
        paste: None,
        dont_ask_again: None,
        on_confirm,
    }
}

pub(super) fn keybind_reset_conflict_dialog(
    keybinds: &kettle_config::Bindings,
    ui_text: &kettle_i18n::Translator,
    action_name: &'static str,
) -> Option<ConfirmDialogState> {
    let act = Action::from_name(action_name)?;
    let mut conflicts: Vec<(String, Action)> = kettle_config::keybinds::defaults()
        .into_iter()
        .filter(|(_, default_act)| *default_act == act)
        .filter_map(|(trig, _)| {
            keybinds
                .get(&trig)
                .filter(|bound| **bound != act)
                .map(|bound| (trig.label(), bound.clone()))
        })
        .collect();
    conflicts.sort_by(|a, b| a.0.cmp(&b.0));
    if conflicts.is_empty() {
        return None;
    }
    if conflicts.len() == 1 {
        let (chord_label, stolen_from) = conflicts.into_iter().next()?;
        return Some(keybind_conflict_dialog(
            &chord_label,
            &stolen_from,
            &act,
            ui_text,
            ConfirmAction::ResetKeybind { action_name },
        ));
    }
    let chords = conflicts
        .iter()
        .map(|(label, _)| label.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let new_name = crate::settings::confirmation_action_label(&act, ui_text);
    let lines: Vec<String> = conflicts
        .iter()
        .map(|(chord_label, stolen_from)| {
            let stolen_name = crate::settings::confirmation_action_label(stolen_from, ui_text);
            if stolen_name == new_name {
                format!(
                    "{chord_label}: {}",
                    ui_text.text(kettle_i18n::Text::ConfirmRebindGeneric)
                )
            } else {
                ui_text.confirm_rebind(chord_label, &stolen_name, &new_name)
            }
        })
        .collect();
    Some(ConfirmDialogState {
        heading: ui_text.confirm_rebind_title(&chords),
        body: lines.join("\n"),
        buttons: vec![
            ConfirmButton::Cancel,
            ConfirmButton::Confirm {
                label: ui_text
                    .text(kettle_i18n::Text::ConfirmButtonReassign)
                    .to_string(),
                destructive: false,
            },
        ],
        focus_idx: 0,
        scroll: 0,
        armed_press: None,
        space_pressed: None,
        paste: None,
        dont_ask_again: None,
        on_confirm: ConfirmAction::ResetKeybind { action_name },
    })
}

/// The modal surfaces `dispatch_ui_key` can drive, in the precedence the
/// real `KeyboardInput` arm applies.
///
/// An enum rather than strings so the dispatch `match` is exhaustive: adding a
/// variant without routing it fails to compile. That is *not* a guarantee that
/// a new modal added to the key handler reaches this enum at all — nothing
/// forces that, which is what
/// `the_control_plane_modal_order_matches_the_real_key_handler` is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TextModal {
    Confirm,
    ContextMenu,
    Hint,
    Palette,
    ThemePicker,
    SettingsText,
    Settings,
    LayoutPicker,
    GlobalSearch,
    Ssh,
    TitleEdit,
    Search,
    Preview,
}

impl TextModal {
    /// Stable wire spelling, reported by `dispatch_ui_key`.
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Confirm => "confirm",
            Self::ContextMenu => "context_menu",
            Self::Hint => "hint_mode",
            Self::Palette => "palette",
            Self::ThemePicker => "theme_picker",
            Self::SettingsText => "settings_text",
            Self::Settings => "settings",
            Self::LayoutPicker => "layout_picker",
            Self::GlobalSearch => "global_search",
            Self::Ssh => "ssh",
            Self::TitleEdit => "title_edit",
            Self::Search => "search",
            Self::Preview => "preview",
        }
    }
}

/// The supported surface owned by the same modal as a real key event.
pub(super) fn open_text_modal(ws: &WindowState) -> Option<TextModal> {
    Some(match top_modal(ws)? {
        KeyModal::ConfirmDialog => TextModal::Confirm,
        KeyModal::ContextMenu => TextModal::ContextMenu,
        KeyModal::ViMode => return None,
        KeyModal::Hint => TextModal::Hint,
        KeyModal::Palette => TextModal::Palette,
        KeyModal::ThemePicker => TextModal::ThemePicker,
        KeyModal::SettingsText => TextModal::SettingsText,
        KeyModal::SettingsCapture | KeyModal::SettingsSearch | KeyModal::Settings => {
            TextModal::Settings
        }
        KeyModal::LayoutPicker => TextModal::LayoutPicker,
        KeyModal::GlobalSearch => TextModal::GlobalSearch,
        KeyModal::Ssh => TextModal::Ssh,
        KeyModal::TitleEdit => TextModal::TitleEdit,
        KeyModal::Search => TextModal::Search,
        KeyModal::Preview => TextModal::Preview,
    })
}

impl App {
    pub(super) fn exit_vi_mode(&mut self, ws: &mut WindowState) {
        let Some(state) = ws.vi_mode.take() else {
            return;
        };
        if let Some(pane) = ws.mux.panes.get(&state.pane_id) {
            let mut term = pane
                .term
                .term
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            term.selection = None;
            if term.mode().contains(kettle_core::TermMode::VI) {
                term.toggle_vi_mode();
            }
        }
    }

    pub(super) fn enter_vi_mode(&mut self, ws: &mut WindowState) {
        self.close_all_modals(ws);
        let Some(pane_id) = ws.mux.active_focus() else {
            return;
        };
        let Some(pane) = ws.mux.panes.get(&pane_id) else {
            return;
        };
        let mut term = pane
            .term
            .term
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        term.selection = None;
        if !term.mode().contains(kettle_core::TermMode::VI) {
            term.toggle_vi_mode();
        }
        drop(term);
        ws.vi_mode = Some(ViState {
            pane_id,
            visual: false,
        });
    }

    /// Close every modal overlay (search bar, command palette, settings,
    /// layout picker, hint mode, SSH launcher, context menu, title edit,
    /// vi mode, confirm dialog). Modal-opening actions call it first to avoid
    /// stacking two visible modals. A palette opened over the SSH launcher
    /// would render both, with only the palette capturing keys.
    pub(super) fn close_all_modals(&mut self, ws: &mut WindowState) {
        if let Some(open) = ws.preview_overlay {
            self.close_preview(ws, open.pane);
        }
        // Opening or switching a modal takes pointer ownership. End a terminal
        // selection drag here so later motion cannot keep extending or
        // autoscrolling behind Command Palette, Settings, SSH, or title edit.
        self.finish_selection_gesture(ws);
        // Cancel presses under the modal even if it closes before the release.
        ws.card_press = None;
        ws.scrollback_pill_press = None;
        ws.cancel_button_presses();
        ws.tab_hint_peek.suppress();
        ws.dragging_split = None;
        ws.pane_drag = None;
        // The modal that opens takes the keyboard from a preview lane, even
        // if it closes again before the event loop looks.
        self.exit_preview_focus(ws);
        // A live title edit materialises a chrome strip (see `tab_bar_h`), so
        // dropping it here changes the content rectangle. Resize only when it
        // was actually open -- this runs before every other modal opens, and an
        // unconditional resize would fire on all 17 call sites for nothing.
        let title_edit_was_open = ws.editing_title.is_some();
        self.close_search(ws);
        end_modal_composition(ws);
        ws.palette_input = None;
        ws.settings_nav = None;
        // Also drop any open inline settings text prompt (the image-path
        // editor) and cancel an active OS file picker so neither lingers after
        // the panel closes / reopens.
        ws.settings_text_edit = None;
        self.cancel_background_file_picker(ws);
        ws.layout_picker_input = None;
        ws.global_search_input = None;
        ws.global_search_hits.clear();
        ws.global_search_query.clear();
        ws.theme_picker_input = None;
        ws.hint_state = None;
        ws.ssh_input = None;
        ws.context_menu = None;
        ws.editing_title = None;
        ws.dragging_modal_editor = false;
        // Vi mode is backed by per-terminal engine state, so closing the modal
        // must clear both the UI owner and TermMode::VI.
        self.exit_vi_mode(ws);
        // The confirm dialog ("Close this pane?", "Quit?") is a modal too.
        // Leaving it up would render two overlays with ambiguous key focus.
        // Clearing it here is safe because no confirm opener calls
        // close_all_modals after installing its dialog.
        self.cancel_confirm_dialog(ws);
        if title_edit_was_open {
            ws.pending_resize = true;
        }
    }

    /// `true` while a modal owns the whole pointer surface. This is
    /// `any_modal_open` minus the search bar: the bar reserves its own lane
    /// below the grid and leaves the grid mouse-interactive, so it must not
    /// swallow pointer events the way the palette, settings, hints, SSH
    /// launcher, title editor, vi mode, or a confirm dialog do. Keyboard
    /// routing, focus-follows-mouse, and file drops keep using
    /// `any_modal_open`, because search does own the keyboard.
    pub(super) fn pointer_modal_open(&self, ws: &WindowState) -> bool {
        modal_owns_pointer(ws)
    }

    /// Every modal that owns the keyboard and more: the search bar as well
    /// as those that own the pointer too. A preview lane holding the
    /// keyboard is not one: the pointer, the wheel and file drops still work
    /// everywhere else.
    pub(super) fn any_modal_open(&self, ws: &WindowState) -> bool {
        ws.search.open || self.pointer_modal_open(ws)
    }

    /// Every modal except the search bar. The one list both
    /// `any_modal_open` and `pointer_modal_open` derive from, so the two
    /// cannot drift apart on anything but search.
    pub(super) fn non_search_modal_open(&self, ws: &WindowState) -> bool {
        non_search_modal(ws)
    }
}

/// `App::pointer_modal_open`, for code that has only the window.
pub(super) fn modal_owns_pointer(ws: &WindowState) -> bool {
    non_search_modal(ws) || ws.preview_overlay.is_some()
}

/// `App::non_search_modal_open`, for code that has only the window.
pub(super) fn non_search_modal(ws: &WindowState) -> bool {
    ws.palette_input.is_some()
        || ws.settings_nav.is_some()
        || ws.layout_picker_input.is_some()
        || ws.global_search_input.is_some()
        || ws.theme_picker_input.is_some()
        || ws.hint_state.is_some()
        || ws.ssh_input.is_some()
        || ws.context_menu.is_some()
        || ws.editing_title.is_some()
        || ws.vi_mode.is_some()
        // The confirm dialog is a modal too. Its keys have a dedicated
        // priority branch, but mouse, scroll, and cursor gating read this
        // list. Without it, clicks fall through to the terminal behind a
        // "Quit?" / "Close pane?" prompt.
        || ws.confirm_dialog.is_some()
}

pub(super) fn confirmation_button_action(
    dialog: &ConfirmDialogState,
    index: usize,
) -> Option<ConfirmAction> {
    let button = dialog.buttons.get(index)?;
    match button {
        ConfirmButton::Cancel => None,
        ConfirmButton::Confirm { .. } => Some(dialog.on_confirm.clone()),
        ConfirmButton::PasteOneLine { .. } | ConfirmButton::PasteWithoutControls { .. } => {
            let mut action = dialog.on_confirm.clone();
            let ConfirmAction::Paste { text, .. } = &mut action else {
                return None;
            };
            *text = if matches!(button, ConfirmButton::PasteWithoutControls { .. }) {
                crate::paste_safety::without_controls(text)
            } else {
                paste_as_one_line(text)
            };
            Some(action)
        }
    }
}

/// The selection a vi-mode visual key makes: `v` by character, `V` by line
/// and Ctrl-v a block, as in Vim. `ch` is the key's accepted text, which is
/// `'\0'` while Ctrl is held, so Ctrl-v is read from the key itself, in
/// either case for Caps Lock. Ctrl+Shift+V, the Linux and Windows paste
/// chord, is not a block key.
pub(super) fn vi_visual_kind(
    key: &Key,
    ch: char,
    mods: winit::keyboard::ModifiersState,
) -> Option<kettle_core::SelectionType> {
    use kettle_core::SelectionType;
    match ch {
        'v' => return Some(SelectionType::Simple),
        'V' => return Some(SelectionType::Lines),
        _ => {}
    }
    let ctrl_v = mods.control_key()
        && !mods.shift_key()
        && !mods.alt_key()
        && !mods.super_key()
        && matches!(key, Key::Character(c) if c.eq_ignore_ascii_case("v") || c == "\u{16}");
    ctrl_v.then_some(SelectionType::Block)
}

/// How many lines a vi-mode scroll key moves the view and the vi cursor
/// together, counted up as `Scroll::Delta` counts them: Ctrl+U and Ctrl+D
/// half a screen of `screen_lines`, Ctrl+B or Page Up and Ctrl+F or Page
/// Down a whole one, as in vim. `None` for any other key.
pub(super) fn vi_scroll_lines(
    key: &Key,
    mods: winit::keyboard::ModifiersState,
    screen_lines: usize,
) -> Option<i32> {
    let screen = i32::try_from(screen_lines).unwrap_or(i32::MAX).max(1);
    let half = (screen / 2).max(1);
    if mods.alt_key() || mods.super_key() {
        return None;
    }
    match key {
        Key::Named(NamedKey::PageUp) if !mods.control_key() => Some(screen),
        Key::Named(NamedKey::PageDown) if !mods.control_key() => Some(-screen),
        // Some platforms report a Control chord as its C0 character.
        Key::Character(c) if mods.control_key() && !mods.shift_key() => {
            match c.to_ascii_lowercase().as_str() {
                "u" | "\u{15}" => Some(half),
                "d" | "\u{4}" => Some(-half),
                "b" | "\u{2}" => Some(screen),
                "f" | "\u{6}" => Some(-screen),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Start, switch or end vi mode's visual selection at the vi `cursor`, and
/// return whether visual mode is on afterwards. The key for the kind already
/// shown ends it; another kind's key turns the same selection into that kind,
/// keeping both of its ends.
pub(super) fn toggle_vi_visual(
    selection: &mut Option<kettle_core::Selection>,
    visual: bool,
    kind: kettle_core::SelectionType,
    cursor: kettle_core::Point,
) -> bool {
    match selection.as_mut() {
        Some(current) if visual && current.ty == kind => {
            *selection = None;
            false
        }
        Some(current) if visual => {
            current.ty = kind;
            // Each kind puts the anchor sides on different edges.
            current.include_all();
            true
        }
        _ => {
            let mut started = kettle_core::Selection::new(kind, cursor, kettle_core::Side::Left);
            started.update(cursor, kettle_core::Side::Right);
            *selection = Some(started);
            true
        }
    }
}

/// What a modal field takes from the clipboard's text: the text, nothing, or
/// why nothing came, which the user is told. Text larger than the largest
/// paste is refused unread, and a clipboard that did not answer in time
/// gave none; an empty or textless clipboard pastes nothing quietly.
pub(super) fn field_paste(
    pasted: Result<String, arboard::Error>,
) -> Result<Option<String>, kettle_i18n::Text> {
    match pasted {
        Ok(text) => Ok((!text.is_empty()).then_some(text)),
        Err(arboard::Error::LimitExceeded) => {
            Err(kettle_i18n::Text::NotifyBodyClipboardLimitExceeded)
        }
        Err(arboard::Error::Timeout) => Err(kettle_i18n::Text::NotifyBodyClipboardTimeout),
        Err(_) => Ok(None),
    }
}

/// [`field_paste`] of a read, with a failed read logged. The log names the
/// error only, never clipboard text.
fn field_text(pasted: Result<String, arboard::Error>) -> Result<Option<String>, kettle_i18n::Text> {
    if let Err(error) = &pasted {
        log::warn!("modal paste: clipboard read failed: {error}");
    }
    field_paste(pasted)
}

/// Puts a paste's text into the open modal field, as the shared editor's
/// paste does. `Err` is why nothing came, for the user.
pub(super) fn paste_into_modal_field(
    ws: &mut WindowState,
    pasted: Result<String, arboard::Error>,
) -> Result<(), kettle_i18n::Text> {
    if let Some(text) = field_text(pasted)?
        && let Some(editor) = modal_editor_mut(ws)
        && editor
            .insert(&text, crate::modal_input::MAX_MODAL_INPUT_BYTES)
            .changed
    {
        mark_settings_edit(ws);
    }
    Ok(())
}

/// What the shared editor did with a key in a modal field.
pub(super) struct ModalFieldEdit {
    pub handled: bool,
    /// Why a paste brought nothing, for the user.
    pub refused: Option<kettle_i18n::Text>,
    /// A paste whose clipboard answer is still to come.
    pub later: Option<crate::clipboard::LateAnswer<Result<String, arboard::Error>>>,
}

/// Runs `key` through the open modal field's shared editor, with the
/// clipboard for its Copy, Cut and Paste. This is where the paste shortcut
/// reads the clipboard for every modal field: a read that failed or timed
/// out comes back as `refused`, and one whose answer is still to come as
/// `later`. While another paste waits, the clipboard is not asked again.
pub(super) fn edit_modal_field<F: crate::clipboard::SelectionFallback>(
    ws: &mut WindowState,
    key: &Key,
    clipboard: Option<&mut crate::clipboard::Clipboard<F>>,
) -> ModalFieldEdit {
    let waiting = ws.clipboard_wait.is_some();
    let clipboard = std::cell::RefCell::new(clipboard);
    let refused = std::cell::Cell::new(None);
    let later = std::cell::Cell::new(None);
    let handled = edit_modal_text(
        ws,
        key,
        || {
            if waiting {
                return None;
            }
            match clipboard.borrow_mut().as_mut()?.text_for_user() {
                crate::clipboard::UserRead::Now(pasted) => {
                    field_text(pasted).unwrap_or_else(|reason| {
                        refused.set(Some(reason));
                        None
                    })
                }
                crate::clipboard::UserRead::Later(answer) => {
                    later.set(Some(answer));
                    None
                }
            }
        },
        |text| {
            clipboard
                .borrow_mut()
                .as_mut()
                .is_some_and(|cb| cb.set_text(text.to_string()).is_ok())
        },
    );
    ModalFieldEdit {
        handled,
        refused: refused.take(),
        later: later.take(),
    }
}

/// A pointer event on a focused, applicable Settings field.
#[derive(Clone, Copy, Debug)]
pub(super) struct SettingsFieldPointer {
    /// A press, not a wheel notch.
    pub(super) is_click: bool,
    /// The press's or the notch's own direction: `1` for a primary click or
    /// a notch down, `-1` for a secondary click or a notch up.
    pub(super) dir: i32,
    /// The step zone a primary click landed in on a stepping choice: `-1`
    /// on its `‹`, `1` on its `›` ([`kettle_render::SettingsLayout::choice_click_direction`]).
    pub(super) choice_dir: Option<i32>,
    /// The event landed inside the field's value chip.
    pub(super) chip_hit: bool,
}

/// What a pointer event on a Settings field does: `Some(dir)` adjusts it
/// with `dir` (`0` activates), `None` only focuses it.
///
/// Keybind and text rows activate on a click (capture, or the inline
/// prompt); a wheel just focuses them. A click on the Theme row opens the
/// theme picker, except on its chevrons, which step the theme as on any
/// other choice. On a number row, chevrons step, a primary click starts
/// inline editing, and a secondary click steps back. A wheel never flips a
/// switch, and steps another value only inside its chip.
pub(super) fn settings_field_pointer_dir(
    field: &crate::settings::Field,
    pointer: SettingsFieldPointer,
) -> Option<i32> {
    let SettingsFieldPointer {
        is_click,
        dir,
        choice_dir,
        chip_hit,
    } = pointer;
    if crate::settings::is_keybind(field) || crate::settings::is_text(field) {
        return is_click.then_some(0);
    }
    if !is_click {
        let toggle = matches!(field.kind, crate::settings::FieldKind::Toggle);
        return (!toggle && chip_hit).then_some(dir);
    }
    match choice_dir {
        Some(step) => Some(step),
        None if crate::settings::opens_theme_picker(field) => Some(0),
        None if crate::settings::is_number(field) => Some(if dir > 0 { 0 } else { -1 }),
        None => Some(dir),
    }
}

#[cfg(test)]
mod text_field_press_tests {
    use super::text_field_press_rect;

    /// A picker's whole header places the caret; title edit and a Settings
    /// value take a press only between their prefix and hint.
    #[test]
    fn a_press_reaches_a_picker_header_whole_and_a_field_between_its_labels() {
        let mut field = kettle_render::TextFieldOverlay {
            picker_header: false,
            placeholder: String::new(),
            text: "query".into(),
            cursor_byte: 0,
            selection: None,
            horizontal_scroll: 0,
            rect: (100.0, 20.0, 400.0, 24.0),
            prefix: "Tab: ".into(),
            hint: "Esc".into(),
            accent_palette: 3,
        };
        assert_eq!(
            text_field_press_rect(&field, 10.0),
            kettle_render::text_field_rects(&field, 10.0)[1]
        );
        // The hint keeps a two-column gap at the field's right edge.
        assert_eq!(
            text_field_press_rect(&field, 10.0),
            (150.0, 20.0, 300.0, 24.0)
        );
        field.picker_header = true;
        assert_eq!(text_field_press_rect(&field, 10.0), field.rect);
    }
}
