use super::*;
use crate::text_editor::TextEditor;

fn field(kind: ModalKind) -> WindowState {
    let mut ws = WindowState::new(0, Mux::new());
    let editor = TextEditor::from("a\u{301}\u{1f469}\u{200d}\u{1f4bb}\u{65e5}z");
    match kind {
        ModalKind::Palette => ws.palette_input = Some((editor, 3)),
        ModalKind::Theme => {
            ws.theme_picker_input = Some(crate::window_state::ThemePickerState {
                query: editor,
                selected: 3,
                opened_on: "Builtin Dark".into(),
                slot: None,
            })
        }
        ModalKind::Layout => ws.layout_picker_input = Some((editor, 3)),
        ModalKind::GlobalSearch => ws.global_search_input = Some((editor, 3)),
        ModalKind::Ssh => ws.ssh_input = Some((editor, 3)),
        ModalKind::Title => {
            ws.editing_title = Some(TitleEditState {
                input: editor,
                scope: TitleEditScope::Window,
                target: TitleEditTarget::Window,
                bulk: GroupBulkScope::Single,
            })
        }
        ModalKind::SettingsCapture => {
            ws.settings_nav = Some(crate::settings::SettingsNav::default());
            ws.settings_text_edit = Some(crate::settings::SettingsTextEdit {
                key: "background-image",
                buf: editor,
            });
        }
        ModalKind::Settings => ws.settings_nav = Some(crate::settings::SettingsNav::default()),
        ModalKind::Hint => ws.hint_state = Some((Vec::new(), String::new())),
        ModalKind::ContextMenu => {
            ws.context_menu = Some(ContextMenuState {
                origin: crate::app::MenuOrigin::Other,
                anchor: (10.0, 10.0),
                anchor_scale: 1.0,
                items: Vec::new(),
                highlight: 0,
                drill_stack: Vec::new(),
                scroll_offset: 0,
                typeahead_buf: String::new(),
                typeahead_until: None,
            })
        }
        ModalKind::Confirmation => {
            ws.confirm_dialog = Some(ConfirmDialogState {
                heading: String::new(),
                body: String::new(),
                buttons: vec![ConfirmButton::Cancel],
                focus_idx: 0,
                on_confirm: ConfirmAction::ClosePane(1),
                scroll: 0,
                armed_press: None,
                space_pressed: None,
                paste: None,
                dont_ask_again: None,
            })
        }
    }
    ws
}

const FIELDS: [ModalKind; 7] = [
    ModalKind::Palette,
    ModalKind::Theme,
    ModalKind::Layout,
    ModalKind::GlobalSearch,
    ModalKind::Ssh,
    ModalKind::Title,
    ModalKind::SettingsCapture,
];

#[test]
fn modal_backspace_and_paste_edit_the_active_field() {
    for kind in FIELDS {
        let mut ws = field(kind);
        *modal_editor_mut(&mut ws).unwrap() = "a\u{1f469}\u{200d}\u{1f680}".into();
        assert!(modals::edit_modal_text(
            &mut ws,
            &Key::Named(NamedKey::Backspace),
            || panic!("unexpected clipboard read"),
            |_| false
        ));
        assert_eq!(modal_editor(&ws).unwrap().text(), "a", "{kind:?}");
        ws.mods = if cfg!(target_os = "macos") {
            ModifiersState::SUPER
        } else {
            ModifiersState::CONTROL
        };
        assert!(modals::edit_modal_text(
            &mut ws,
            &Key::Character("v".into()),
            || Some("clip".into()),
            |_| false
        ));
        assert_eq!(modal_editor(&ws).unwrap().text(), "aclip", "{kind:?}");
    }
}

#[test]
fn an_accepted_paste_over_the_same_setting_is_an_edit() {
    let (key, mods) = paste_chords()[0].clone();
    let opacity = crate::settings::categories(&[], &[])
        .into_iter()
        .flat_map(|c| c.fields)
        .find(|f| f.key == "background-opacity")
        .unwrap();
    let mut cfg = Config {
        background_opacity: 0.86,
        ..Default::default()
    };
    let original = modals::begin_settings_number_edit(&cfg, &opacity, None).unwrap();
    cfg.background_opacity = 0.65;
    let commit = |ws: &WindowState| {
        modals::classify_number_edit(&cfg, &opacity, ws.settings_text_edit.as_ref().unwrap())
            .unwrap()
    };
    let save = modals::NumberEditCommit::Save(opacity.key, "0.86".into());
    let text = original.buf.text();
    for delayed in [false, true] {
        let mut ws = WindowState::new(0, Mux::new());
        ws.settings_nav = Some(Default::default());
        ws.settings_text_edit = Some(original.clone());
        ws.mods = mods;
        modals::edit_modal_text(&mut ws, &key, || None, |_| false);
        assert_eq!(commit(&ws), modals::NumberEditCommit::Unchanged);
        if delayed {
            modals::paste_into_modal_field(&mut ws, Ok(text.into())).unwrap();
        } else {
            modals::edit_modal_text(&mut ws, &key, || Some(text.into()), |_| false);
        }
        assert_eq!(commit(&ws), save);
        modal_editor_mut(&mut ws).unwrap().undo();
        assert_eq!(commit(&ws), modals::NumberEditCommit::Unchanged);
        modal_editor_mut(&mut ws).unwrap().redo();
        assert_eq!(commit(&ws), save);
    }
}

#[test]
fn review_settings_rejects_oversized_initial_paths() {
    let cap = crate::modal_input::MAX_MODAL_INPUT_BYTES;
    for path in ["x".repeat(cap + 1), "\u{e9}".repeat(cap / 2 + 1)] {
        assert!(
            modals::begin_settings_text_edit("background-image", &path).is_none(),
            "an oversized saved path must not become an empty committable editor"
        );
    }
    for path in [String::new(), "x".repeat(cap), "\u{e9}".repeat(cap / 2)] {
        let edit = modals::begin_settings_text_edit("background-image", &path).unwrap();
        assert_eq!(edit.key, "background-image");
        assert_eq!(edit.buf.text(), path);
        assert_eq!(edit.buf.cursor(), path.len());
    }
}

#[test]
fn review_settings_value_slot_uses_natural_font_width() {
    let set = kettle_render::SettingsOverlay {
        search_query: String::new(),
        search_focused: false,
        search_placeholder: String::new(),
        no_matches: String::new(),
        categories: vec!["Background".into()],
        label_cols: 12,
        value_cols: 20,
        active_category: 0,
        background_page: true,
        rows: vec![kettle_render::SettingsRow {
            description: String::new(),
            category: 0,
            control: kettle_render::SettingsControl::Text,
            label: "Image path".into(),
            value: String::new(),
            disabled: false,
            ..Default::default()
        }],
        focused_row: 0,
        title: "Settings".into(),
        hints: Vec::new(),
        footer_note: None,
        ..Default::default()
    };
    let text_cw = 10.0;
    for scale in [0.5, 1.0, 2.0] {
        let cw = text_cw * scale;
        let layout =
            kettle_render::settings_layout(&set, (cw, 20.0), (1600.0, 600.0), text_cw, 1.0);
        let value = kettle_render::settings_value_rect(&set, cw, 20.0, 1600.0, 600.0, text_cw, 1.0);
        let chip = layout.rows[0].chip_rect;
        // One line of the editor, centred in the chip.
        assert_eq!(
            value,
            (
                chip.0 + 4.0,
                chip.1 + (chip.3 - 20.0) * 0.5,
                chip.2 - 8.0,
                20.0
            )
        );
        assert!(value.2 > 200.0, "text paths need a usable editor width");
    }
}

#[test]
fn review_pointer_cancels_platform_composition_before_moving_caret() {
    use std::cell::{Cell, RefCell};

    for kind in FIELDS {
        let mut ws = field(kind);
        *modal_editor_mut(&mut ws).unwrap() = "ab".into();
        update_ime_preedit(&mut ws, "phrase".into(), None);
        let generation = ws.ime_focus_generation;
        let calls = RefCell::new(Vec::new());
        let allowed = Cell::new(true);
        let platform_phrase = Cell::new(Some("phrase"));
        modals::cancel_modal_pointer_composition(
            &mut ws,
            |value| {
                calls
                    .borrow_mut()
                    .push(if value { "enable" } else { "disable" });
                allowed.set(value);
                // winit 0.30.13 clears its own buffer on disable, but AppKit's
                // input context retains the unfinished phrase across the toggle.
            },
            || {
                assert!(!allowed.get());
                calls.borrow_mut().push("discard");
                platform_phrase.set(None);
            },
        );
        assert_eq!(modal_editor(&ws).unwrap().cursor(), 2);
        assert!(ws.ime_preedit.is_none());
        assert_ne!(ws.ime_focus_generation, generation);
        modal_editor_mut(&mut ws)
            .unwrap()
            .set_cursor_at(crate::text_editor::QueryPoint::Byte(0), false);
        // An uncancelled input method can continue its phrase after the click.
        if let Some(phrase) = platform_phrase.get() {
            update_ime_preedit(&mut ws, phrase.into(), None);
            update_ime_preedit(&mut ws, String::new(), None);
            if take_ime_commit(&mut ws) {
                crate::modal_input::push_text(modal_editor_mut(&mut ws).unwrap(), phrase);
            }
        }
        assert_eq!(modal_editor(&ws).unwrap().text(), "ab", "{kind:?}");
        assert_eq!(
            calls.into_inner(),
            ["disable", "discard", "enable"],
            "{kind:?}: discard the native phrase before re-enabling IME"
        );
        assert!(allowed.get());
        assert!(
            !take_ime_commit(&mut ws),
            "a queued old commit must be dropped"
        );

        // After the platform discards its old phrase, the next composition
        // belongs to the new caret location and commits there normally.
        update_ime_preedit(&mut ws, "new".into(), None);
        update_ime_preedit(&mut ws, String::new(), None);
        assert!(take_ime_commit(&mut ws));
        crate::modal_input::push_text(modal_editor_mut(&mut ws).unwrap(), "new");
        assert_eq!(modal_editor(&ws).unwrap().text(), "newab");
        let generation = ws.ime_focus_generation;
        modals::cancel_modal_pointer_composition(
            &mut ws,
            |_| panic!("no active phrase"),
            || panic!("no native phrase to discard"),
        );
        assert_eq!(ws.ime_focus_generation, generation);
    }
}

#[test]
fn every_modal_field_edits_and_projects_mid_string_composition() {
    for kind in FIELDS {
        let mut ws = field(kind);
        let editor = modal_editor_mut(&mut ws).unwrap();
        editor.move_left(false, false);
        editor.move_left(true, false);
        assert_eq!(editor.selected_text(), Some("\u{65e5}"));
        let preedit = ("\u{4e2d}\u{6587}".to_string(), Some((0, 3)));
        let (text, cursor, selection) = project_modal_editor(editor, Some(&preedit));
        assert_eq!(text, "a\u{301}\u{1f469}\u{200d}\u{1f4bb}\u{4e2d}\u{6587}z");
        assert_eq!(&text[cursor..], "\u{6587}z");
        assert_eq!(selection, None);
        assert_eq!(
            editor.selected_text(),
            Some("\u{65e5}"),
            "projection does not commit"
        );
        editor.insert(&preedit.0, 4096);
        assert_eq!(editor.text(), text);
        editor.move_home(false);
        editor.delete();
        assert!(editor.text().starts_with('\u{1f469}'));
        editor.delete();
        assert_eq!(editor.text(), "\u{4e2d}\u{6587}z");
    }
}

#[test]
fn modal_fields_share_keyboard_commands_and_clipboard_failure_semantics() {
    use winit::keyboard::{Key, NamedKey};
    let shortcut = if cfg!(target_os = "macos") {
        ModifiersState::SUPER
    } else {
        ModifiersState::CONTROL
    };
    let word = if cfg!(target_os = "macos") {
        ModifiersState::ALT
    } else {
        ModifiersState::CONTROL
    };
    for kind in FIELDS {
        let mut ws = field(kind);
        let editor = modal_editor_mut(&mut ws).unwrap();
        let edit = |editor: &mut TextEditor, key: Key, mods, copy_ok| {
            crate::modal_input::edit_key(editor, &key, mods, || Some("one two".into()), |_| copy_ok)
        };
        assert!(edit(editor, Key::Character("a".into()), shortcut, true));
        let original = editor.text().to_string();
        edit(editor, Key::Character("x".into()), shortcut, false);
        assert_eq!(editor.text(), original);
        edit(editor, Key::Character("v".into()), shortcut, true);
        assert_eq!(editor.text(), "one two");
        edit(editor, Key::Named(NamedKey::ArrowLeft), word, false);
        assert_eq!(&editor.text()[editor.cursor()..], "two");
        edit(editor, Key::Named(NamedKey::Delete), word, false);
        assert_eq!(editor.text(), "one ");
        edit(
            editor,
            Key::Named(NamedKey::Home),
            ModifiersState::empty(),
            false,
        );
        edit(
            editor,
            Key::Named(NamedKey::ArrowRight),
            ModifiersState::SHIFT,
            false,
        );
        assert_eq!(editor.selected_text(), Some("o"));
        edit(editor, Key::Character("x".into()), shortcut, true);
        assert_eq!(editor.text(), "ne ");
    }
}

#[test]
fn shared_outside_dispatch_dismisses_each_transient_and_consumes_the_click() {
    for kind in
        FIELDS
            .into_iter()
            .chain([ModalKind::Settings, ModalKind::Hint, ModalKind::ContextMenu])
    {
        for button in [0, 1, 2, 8] {
            let mut ws = field(kind);
            let generation = ws.ime_focus_generation;
            let consumed = dispatch_modal_press(&mut ws, kind, false, button);
            assert_eq!(
                consumed,
                kind != ModalKind::ContextMenu || button != 2,
                "{kind:?}/{button}"
            );
            assert!(modal_editor(&ws).is_none());
            assert!(ws.hint_state.is_none());
            assert!(ws.context_menu.is_none());
            assert_ne!(ws.ime_focus_generation, generation);
            if kind == ModalKind::Title {
                assert!(ws.pending_resize);
            }
            if kind == ModalKind::SettingsCapture {
                assert!(ws.settings_nav.is_some());
            }
        }
    }
}

#[test]
fn inside_presses_keep_fields_and_outside_presses_keep_confirmation() {
    for kind in FIELDS {
        let mut ws = field(kind);
        assert!(!dispatch_modal_press(&mut ws, kind, true, 0));
        assert!(modal_editor(&ws).is_some());
    }
    let mut ws = field(ModalKind::Confirmation);
    assert!(dispatch_modal_press(
        &mut ws,
        ModalKind::Confirmation,
        false,
        0
    ));
    assert!(ws.confirm_dialog.is_some());
}

#[cfg(target_os = "macos")]
#[test]
fn modal_word_editing_uses_physical_option_after_native_masking() {
    for kind in FIELDS {
        for policy in [
            MacosOptionAsAlt::None,
            MacosOptionAsAlt::Left,
            MacosOptionAsAlt::Right,
            MacosOptionAsAlt::Both,
        ] {
            for left in [false, true] {
                for shift in [false, true] {
                    for (key, cursor, expected_cursor, expected_text) in [
                        (NamedKey::ArrowLeft, 7, 4, "one two"),
                        (NamedKey::ArrowRight, 0, 4, "one two"),
                        (NamedKey::Backspace, 7, 4, "one "),
                        (NamedKey::Delete, 0, 0, "two"),
                    ] {
                        let mut ws = field(kind);
                        ws.macos_raw_mods = ModifiersState::ALT;
                        ws.macos_raw_mods.set(ModifiersState::SHIFT, shift);
                        ws.macos_left_option_pressed = left;
                        ws.macos_right_option_pressed = !left;
                        refresh_macos_modifiers(&mut ws, policy);
                        let editor = modal_editor_mut(&mut ws).unwrap();
                        *editor = "one two".into();
                        editor.set_cursor_at(crate::text_editor::QueryPoint::Byte(cursor), false);
                        assert!(modals::edit_modal_text(
                            &mut ws,
                            &Key::Named(key),
                            || None,
                            |_| false
                        ));
                        let editor = modal_editor(&ws).unwrap();
                        assert_eq!(editor.text(), expected_text, "{kind:?}/{policy:?}/{key:?}");
                        assert_eq!(
                            editor.cursor(),
                            expected_cursor,
                            "{kind:?}/{policy:?}/{key:?}"
                        );
                        if shift && matches!(key, NamedKey::ArrowLeft | NamedKey::ArrowRight) {
                            assert_eq!(
                                editor.selection(),
                                Some(cursor.min(expected_cursor)..cursor.max(expected_cursor))
                            );
                        }
                        assert!(!modals::edit_modal_text(
                            &mut ws,
                            &Key::Character("\u{e9}".into()),
                            || None,
                            |_| false
                        ));
                        assert_eq!(
                            ws.mods,
                            macos_effective_modifiers(ws.macos_raw_mods, policy, left, !left)
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn settings_search_focus_transition_ends_composition_and_enter_repeat() {
    use winit::event::ElementState;
    use winit::keyboard::{KeyCode, PhysicalKey};
    let mut ws = WindowState::new(0, Mux::new());
    ws.settings_nav = Some(crate::settings::SettingsNav {
        search_focused: true,
        query: "cursor".into(),
        ..Default::default()
    });
    assert_eq!(modal_editor(&ws).unwrap().text(), "cursor");
    update_ime_preedit(&mut ws, "old phrase".into(), None);
    let owner = top_modal(&ws);
    ws.settings_nav.as_mut().unwrap().search_focused = false;
    let enter = PhysicalKey::Code(KeyCode::Enter);
    remember_closing_key(&mut ws, owner, enter);
    assert!(
        ws.ime_preedit.is_none(),
        "search composition must not reach a result's editor"
    );
    assert!(
        drop_closing_key_repeat(&mut ws.closing_keys, enter, ElementState::Pressed, true),
        "holding Enter after entering results must not toggle a setting"
    );
    assert!(
        !take_ime_commit(&mut ws),
        "the old search commit must be rejected"
    );
}

/// The platform's select-all chord (Cmd+A on macOS, Ctrl+A elsewhere) in a
/// text field selects that field's text, so a bound Select All never reaches
/// the terminal while one is open; the Find bar claims it whichever of its
/// controls has focus.
#[test]
fn select_all_in_find_or_a_text_field_selects_the_field() {
    let shortcut = if cfg!(target_os = "macos") {
        ModifiersState::SUPER
    } else {
        ModifiersState::CONTROL
    };
    for kind in [
        ModalKind::Palette,
        ModalKind::Layout,
        ModalKind::Ssh,
        ModalKind::Title,
    ] {
        let mut ws = field(kind);
        ws.mods = shortcut;
        let len = modal_editor(&ws).unwrap().text().len();
        assert!(
            modals::edit_modal_text(&mut ws, &Key::Character("a".into()), || None, |_| false),
            "{kind:?}"
        );
        assert_eq!(
            modal_editor(&ws).unwrap().selection(),
            Some(0..len),
            "{kind:?}"
        );
    }
    // Find keeps the platform's select-all chord on both platforms: Cmd+A on
    // macOS and Ctrl+A elsewhere (the bar's own select_all then takes it).
    for (mods, macos) in [
        (ModifiersState::SUPER, true),
        (ModifiersState::CONTROL, false),
    ] {
        for editor_focused in [true, false] {
            assert!(
                super::search::search_bar_claims(
                    &Key::Character("a".into()),
                    mods,
                    macos,
                    editor_focused,
                    false
                ),
                "{mods:?} macos={macos} focused={editor_focused}"
            );
        }
    }
}

/// Every modal text field, the Settings search field included, as the key
/// path finds it open.
fn every_field() -> Vec<(String, WindowState)> {
    let mut fields: Vec<_> = FIELDS
        .into_iter()
        .map(|kind| (format!("{kind:?}"), field(kind)))
        .collect();
    let mut search = WindowState::new(0, Mux::new());
    search.settings_nav = Some(crate::settings::SettingsNav {
        search_focused: true,
        query: TextEditor::from("tab"),
        ..Default::default()
    });
    fields.push(("SettingsSearch".into(), search));
    fields
}

/// The platform's paste chords as winit reports them: `Cmd+V` and
/// `Shift+Cmd+V` on macOS, `Ctrl+V` and `Ctrl+Shift+V` elsewhere.
fn paste_chords() -> [(Key, ModifiersState); 2] {
    let shortcut = if cfg!(target_os = "macos") {
        ModifiersState::SUPER
    } else {
        ModifiersState::CONTROL
    };
    [
        (Key::Character("v".into()), shortcut),
        (Key::Character("V".into()), shortcut | ModifiersState::SHIFT),
    ]
}

/// The paste chord reaches every modal field through the shared editor
/// (`modal_editor_key`), ahead of each field's own keys. A clipboard that
/// timed out, or held text over the largest paste, must say so there and
/// leave the field as it was; it used to give the field nothing and say
/// nothing.
#[test]
fn the_paste_chord_in_every_modal_field_says_why_the_clipboard_gave_nothing() {
    use kettle_i18n::Text;
    type Answer = fn() -> Result<String, arboard::Error>;
    let answers: [(Answer, Text); 2] = [
        (
            || Err(arboard::Error::Timeout),
            Text::NotifyBodyClipboardTimeout,
        ),
        (
            || Ok("x".repeat((4 << 20) + 1)),
            Text::NotifyBodyClipboardLimitExceeded,
        ),
    ];
    for (answer, reason) in answers {
        let mut clipboard = crate::clipboard::Clipboard::answering(answer, None);
        for (name, mut ws) in every_field() {
            for (key, mods) in paste_chords() {
                ws.mods = mods;
                let before = modal_editor(&ws).unwrap().text().to_string();
                let edit = modals::edit_modal_field(&mut ws, &key, Some(&mut clipboard));
                assert!(edit.handled, "{name} {key:?}");
                assert_eq!(edit.refused, Some(reason), "{name} {key:?}");
                assert!(edit.later.is_none(), "{name}");
                assert_eq!(modal_editor(&ws).unwrap().text(), before, "{name}");
            }
        }
    }
    // Text pastes at the caret, and an empty or textless clipboard pastes
    // nothing and says nothing.
    let mut clipboard = crate::clipboard::Clipboard::answering(|| Ok("pasted".into()), None);
    let mut empty =
        crate::clipboard::Clipboard::answering(|| Err(arboard::Error::ContentNotAvailable), None);
    for (name, mut ws) in every_field() {
        let (key, mods) = paste_chords()[0].clone();
        ws.mods = mods;
        let before = modal_editor(&ws).unwrap().text().to_string();
        let edit = modals::edit_modal_field(&mut ws, &key, Some(&mut empty));
        assert!(edit.handled && edit.refused.is_none(), "{name}");
        assert_eq!(modal_editor(&ws).unwrap().text(), before, "{name}");
        let edit = modals::edit_modal_field(&mut ws, &key, Some(&mut clipboard));
        assert!(edit.handled && edit.refused.is_none(), "{name}");
        assert!(
            modal_editor(&ws).unwrap().text().contains("pasted"),
            "{name}"
        );
    }
}

/// On macOS a paste the clipboard has not answered in two seconds is left
/// to come later, so a slow answer, such as the user allowing the paste, is
/// not lost. The answer goes into the field it was asked for while that
/// field still has the keyboard, and nowhere once it has gone.
#[test]
fn a_late_clipboard_answer_reaches_the_modal_field_that_asked_for_it() {
    let (release, released) = crossbeam_channel::bounded::<()>(1);
    let mut clipboard = crate::clipboard::Clipboard::answering(
        move || {
            released.recv().map_err(|_| arboard::Error::Timeout)?;
            Ok("allowed".into())
        },
        Some(std::time::Duration::from_secs(30)),
    );
    let mut ws = field(ModalKind::Title);
    let (key, mods) = paste_chords()[0].clone();
    ws.mods = mods;
    let before = modal_editor(&ws).unwrap().text().to_string();
    let edit = modals::edit_modal_field(&mut ws, &key, Some(&mut clipboard));
    assert!(edit.handled && edit.refused.is_none());
    assert_eq!(modal_editor(&ws).unwrap().text(), before);
    let answer = edit.later.expect("the paste is left to come later");
    let modal = top_modal(&ws).unwrap();
    ws.clipboard_wait = Some(ClipboardWait(Wait::Field { modal, answer }));
    // While it waits, the chord does not ask the clipboard again.
    let edit = modals::edit_modal_field(&mut ws, &key, Some(&mut clipboard));
    assert!(edit.handled && edit.refused.is_none() && edit.later.is_none());
    assert!(matches!(
        take_clipboard_answer(&mut ws, std::time::Instant::now(), |_| Vec::new()),
        Some(ClipboardDelivery::Waiting(_))
    ));
    assert!(ws.clipboard_wait.is_some());

    release.send(()).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let text = loop {
        match take_clipboard_answer(&mut ws, std::time::Instant::now(), |_| Vec::new()) {
            Some(ClipboardDelivery::Field(text)) => break text,
            Some(ClipboardDelivery::Waiting(_)) if std::time::Instant::now() < deadline => {
                std::thread::yield_now();
            }
            _ => panic!("the late answer did not reach the field"),
        }
    };
    assert!(ws.clipboard_wait.is_none());
    assert_eq!(modals::paste_into_modal_field(&mut ws, text), Ok(()));
    assert!(modal_editor(&ws).unwrap().text().contains("allowed"));

    // An answer for a field that has closed goes nowhere.
    let (sender, answer) = crate::clipboard::LateAnswer::pending(
        std::time::Instant::now() + std::time::Duration::from_secs(10),
        || Err(arboard::Error::Timeout),
    );
    ws.clipboard_wait = Some(ClipboardWait(Wait::Field { modal, answer }));
    ws.editing_title = None;
    sender.send(Ok("late".into())).unwrap();
    assert!(matches!(
        take_clipboard_answer(&mut ws, std::time::Instant::now(), |_| Vec::new()),
        Some(ClipboardDelivery::Dropped(Some(
            kettle_i18n::Text::NotifyBodyClipboardPasteMoved
        )))
    ));
}

/// Every modal text field shows the I-beam where a press places its caret,
/// as the find bar's editor does: the palette's and each picker's header, title
/// edit and a Settings value between their labels, and open Settings' search
/// box. The press and the cursor share `text_field_press_rect`; the I-beam
/// ranks with the dialog buttons, ahead of the arrow a modal otherwise shows.
#[test]
fn modal_text_fields_show_the_i_beam_where_a_press_places_the_caret() {
    let src = super::production_source()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    for needle in [
        "let reach = self.settings_edit_chip_rect(ws).unwrap_or_else(|| { text_field_press_rect(&field, self.modal_field_cell_width(ws, &field)) }); if press && !rect_contains(reach, x, y) { return false; }",
        "if let Some(chip) = self.settings_edit_chip_rect(ws) { return Some(chip); } let field = self.modal_text_projection(ws)?; Some(text_field_press_rect( &field, self.modal_field_cell_width(ws, &field), ))",
        "let field = self .modal_text_press_rect(ws) .is_some_and(|rect| rect_contains(rect, x, y));",
        "let search = matches!( top_modal(ws), Some(KeyModal::Settings | KeyModal::SettingsSearch) ) && self.settings_pointer_hit(ws, (x, y)) == Some(kettle_render::SettingsHit::Search); (field || search).then_some(CursorIcon::Text)",
        "let modal_text_hover = self.modal_text_hover_icon(ws);",
        ".or(confirm_hover) .or(modal_text_hover) .or(search_hover)",
    ] {
        assert!(src.contains(needle), "{needle}");
    }
}
