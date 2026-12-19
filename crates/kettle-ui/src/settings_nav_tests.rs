//! Settings row keys (where each one moves the focused row and what it does
//! to its value) and the panel state they leave.

use super::*;
use kettle_i18n::Language;

const EN: Translator = Translator::new(Language::En);

fn category(cats: &[Category], name: Text) -> usize {
    cats.iter().position(|cat| cat.name == name).unwrap()
}

fn focused(cats: &[Category], nav: &SettingsNav) -> &'static str {
    cats[nav.category].fields[nav.field].key
}

#[test]
fn empty_settings_results_cancel_capture_and_swallow_row_keys() {
    use kettle_config::{Action, Key as BindingKey, Mods, Trigger};
    use winit::keyboard::{Key, ModifiersState, NamedKey};

    let cats = categories(&[], &[]);
    let mut cfg = Config {
        vim_menu_nav: true,
        ..Default::default()
    };
    let trigger = Trigger::new(Mods::CTRL | Mods::SHIFT, BindingKey::Char('x'));
    cfg.keybinds.insert(trigger, Action::HintMode);
    let mut nav = SettingsNav::default();
    assert!(nav.focus_key(&cats, "hint_mode"));
    nav.query = trigger.label().into();
    nav.reconcile(&cats, &cfg, &EN);
    let identity = (nav.category, nav.field);
    assert_eq!(focused(&cats, &nav), "hint_mode");
    assert!(nav.visible_fields_for(&cats, &cfg, &EN).contains(&identity));
    nav.capturing = true;
    nav.capture_refused = true;

    // Removing the matched chord in another window invalidates this capture.
    cfg.keybinds.remove(&trigger);
    nav.reconcile(&cats, &cfg, &EN);
    assert!(nav.visible_fields_for(&cats, &cfg, &EN).is_empty());
    assert!(!nav.capturing);
    assert!(!nav.capture_refused);
    assert!(!nav.search_focused);
    for key in [
        Key::Named(NamedKey::Enter),
        Key::Named(NamedKey::ArrowDown),
        Key::Named(NamedKey::Delete),
        Key::Named(NamedKey::Backspace),
        Key::Character("j".into()),
        Key::Character("k".into()),
        Key::Character("h".into()),
        Key::Character("l".into()),
    ] {
        assert_eq!(
            nav.search_key(&cats, &cfg, &EN, &key, ModifiersState::empty(), false),
            SearchRoute::Handled,
            "{key:?}"
        );
        assert_eq!((nav.category, nav.field), identity);
        assert!(!nav.capturing);
    }
}

/// `G`, `Ctrl+D` and `Ctrl+U` skip rows that do not apply, as ↑/↓ do:
/// "Stop blinking after" while the cursor does not blink, and the wallpaper
/// rows behind a solid background.
#[test]
fn jumps_skip_rows_that_do_not_apply() {
    let cats = categories(&[], &[]);
    let cfg = Config {
        cursor_blink: false,
        ..Config::default()
    };
    let appearance = category(&cats, Text::SettingsCategoryAppearance);
    assert!(field_disabled(&cfg, "cursor-blink-timeout"));
    let mut nav = SettingsNav {
        category: appearance,
        ..Default::default()
    };
    nav.move_focus(&cats, &cfg, RowMove::Last);
    assert_eq!(focused(&cats, &nav), "cursor-blink");
    nav.move_focus(&cats, &cfg, RowMove::First);
    assert_eq!(nav.field, 0);
    for to in [
        RowMove::PageDown,
        RowMove::PageUp,
        RowMove::HalfDown,
        RowMove::HalfUp,
    ] {
        for _ in 0..cats[appearance].fields.len() {
            nav.move_focus(&cats, &cfg, to);
            assert!(
                !field_disabled(&cfg, focused(&cats, &nav)),
                "{to:?} focused {}",
                focused(&cats, &nav)
            );
        }
    }
    assert_eq!(nav.field, 0);
    nav.move_focus(&cats, &cfg, RowMove::PageDown);
    nav.move_focus(&cats, &cfg, RowMove::PageDown);
    assert_eq!(focused(&cats, &nav), "cursor-blink");

    let cfg = Config::default();
    assert_eq!(cfg.background_type, kettle_config::BackgroundType::Solid);
    let background = category(&cats, Text::SettingsCategoryBackground);
    for to in [
        RowMove::Last,
        RowMove::PageDown,
        RowMove::PageUp,
        RowMove::First,
    ] {
        let mut nav = SettingsNav {
            category: background,
            ..Default::default()
        };
        nav.move_focus(&cats, &cfg, to);
        assert_eq!(focused(&cats, &nav), "background-type", "{to:?}");
    }
    // A click on the category keeps the row number it can, not a row that
    // does not apply.
    let mut nav = SettingsNav {
        category: appearance,
        field: 3,
        ..Default::default()
    };
    nav.apply_hit(
        &cats,
        &cfg,
        &EN,
        kettle_render::SettingsHit::Category(background),
    );
    assert_eq!(nav.category, background);
    assert_eq!(focused(&cats, &nav), "background-type");
}

/// Tab opens a category on its first row that applies.
#[test]
fn a_new_category_opens_on_its_first_row_that_applies() {
    let cats = vec![
        Category {
            name: Text::SettingsCategoryAppearance,
            fields: vec![toggle(Text::SettingsFieldCursorBlink, "cursor-blink")],
            groups: Vec::new(),
        },
        Category {
            name: Text::SettingsCategoryBackground,
            fields: vec![
                text(
                    Text::SettingsFieldBackgroundImage,
                    "background-image",
                    Text::SettingsValueImagePlaceholder,
                ),
                toggle(Text::SettingsFieldShowTitlebar, "show-titlebar"),
            ],
            groups: Vec::new(),
        },
    ];
    let cfg = Config::default();
    assert!(field_disabled(&cfg, "background-image"));
    for next in [true, false] {
        let mut nav = SettingsNav::default();
        nav.switch_category(&cats, &cfg, next);
        assert_eq!((nav.category, nav.field), (1, 1));
    }
}

/// Home, End, PageUp and PageDown move as `g`, `G`, Ctrl+U and Ctrl+D do,
/// with or without `vim-menu-nav`; Shift+←/→ (and Shift+h/l) take ten of a
/// number's steps.
#[test]
fn list_keys_move_and_shift_steps_numbers_coarsely() {
    use winit::keyboard::{Key, ModifiersState as Mods, NamedKey};
    for vim in [false, true] {
        for (key, to) in [
            (NamedKey::Home, RowMove::First),
            (NamedKey::End, RowMove::Last),
            (NamedKey::PageUp, RowMove::PageUp),
            (NamedKey::PageDown, RowMove::PageDown),
        ] {
            assert_eq!(
                row_command(&Key::Named(key), Mods::empty(), vim),
                Some(RowCommand::Move(to)),
                "{key:?} vim={vim}"
            );
        }
    }
    let step = |key: &Key, mods| match row_command(key, mods, true) {
        Some(RowCommand::Value(value)) => value,
        other => panic!("{key:?} {mods:?}: {other:?}"),
    };
    let right = Key::Named(NamedKey::ArrowRight);
    let left = Key::Named(NamedKey::ArrowLeft);
    let l = Key::Character("L".into());
    let cats = categories(&[], &[]);
    let field = |key: &str| {
        cats.iter()
            .flat_map(|cat| &cat.fields)
            .find(|field| field.key == key)
            .unwrap()
    };
    let cfg = Config {
        cursor_blink_timeout: 100,
        ..Config::default()
    };
    let timeout = field("cursor-blink-timeout");
    let dir = |key: &Key, mods| value_key_dir(&cfg, timeout, step(key, mods)).unwrap();
    assert_eq!(dir(&right, Mods::empty()), 1);
    assert_eq!(dir(&right, Mods::SHIFT), COARSE_STEPS);
    assert_eq!(dir(&left, Mods::SHIFT), -COARSE_STEPS);
    assert_eq!(dir(&l, Mods::SHIFT), COARSE_STEPS);
    assert_eq!(
        next_value(&cfg, timeout, dir(&right, Mods::SHIFT)),
        "150",
        "ten 5 s steps"
    );
    assert_eq!(next_value(&cfg, timeout, dir(&left, Mods::SHIFT)), "50");
    // A choice moves one choice, Shift or not.
    let bell = field("bell");
    assert_eq!(
        value_key_dir(&cfg, bell, step(&right, Mods::SHIFT)),
        Some(1)
    );
}

/// In search results, Home and End jump to the first and last result that
/// applies, and page moves stop at the ends instead of wrapping.
#[test]
fn list_keys_move_through_search_results() {
    use winit::keyboard::{Key, ModifiersState as Mods, NamedKey};
    let cats = categories(&[], &[]);
    let cfg = Config::default();
    let mut nav = SettingsNav {
        query: "tab".into(),
        ..Default::default()
    };
    nav.reconcile(&cats, &cfg, &EN);
    let results: Vec<_> = nav
        .visible_fields(&cats, &EN)
        .into_iter()
        .filter(|&(c, f)| !field_disabled(&cfg, cats[c].fields[f].key))
        .collect();
    assert!(results.len() > 4);
    for vim in [false, true] {
        let cfg = Config {
            vim_menu_nav: vim,
            ..Config::default()
        };
        let mut press = |key| {
            assert_eq!(
                nav.search_key(&cats, &cfg, &EN, &Key::Named(key), Mods::empty(), false),
                SearchRoute::Handled,
                "{key:?}"
            );
            (nav.category, nav.field)
        };
        assert_eq!(press(NamedKey::End), *results.last().unwrap());
        assert_eq!(press(NamedKey::PageDown), *results.last().unwrap());
        assert_eq!(press(NamedKey::Home), results[0]);
        assert_eq!(press(NamedKey::PageUp), results[0]);
        assert_ne!(press(NamedKey::PageDown), results[0]);
    }
}

/// ← turns a switch off and → turns it on, and neither changes a switch
/// already there; Space and Enter flip it. Space and Enter open inline editing
/// for a number; choices still cycle.
#[test]
fn arrows_set_switches_and_space_activates_numbers() {
    let cats = categories(&[], &[]);
    let field = |key: &str| {
        cats.iter()
            .flat_map(|cat| &cat.fields)
            .find(|field| field.key == key)
            .unwrap()
    };
    let left = ValueKey::Step {
        dir: -1,
        coarse: false,
    };
    let right = ValueKey::Step {
        dir: 1,
        coarse: false,
    };
    let blink = field("cursor-blink");
    for on in [true, false] {
        let cfg = Config {
            cursor_blink: on,
            ..Config::default()
        };
        assert_eq!(value_key_dir(&cfg, blink, right), (!on).then_some(1));
        assert_eq!(value_key_dir(&cfg, blink, left), on.then_some(-1));
        assert_eq!(value_key_dir(&cfg, blink, ValueKey::Activate), Some(0));
        if let Some(dir) = value_key_dir(&cfg, blink, right) {
            assert_eq!(next_value(&cfg, blink, dir), "true");
        }
        if let Some(dir) = value_key_dir(&cfg, blink, left) {
            assert_eq!(next_value(&cfg, blink, dir), "false");
        }
    }
    let cfg = Config::default();
    let opacity = field("background-opacity");
    assert_eq!(value_key_dir(&cfg, opacity, ValueKey::Activate), Some(0));
    assert_eq!(value_key_dir(&cfg, opacity, right), Some(1));
    assert_eq!(value_key_dir(&cfg, opacity, left), Some(-1));
    use winit::keyboard::{Key, ModifiersState};
    for vim in [false, true] {
        assert_eq!(
            row_command(&Key::Character("5".into()), ModifiersState::empty(), vim),
            Some(RowCommand::TypeDigit('5'))
        );
        for mods in [
            ModifiersState::CONTROL,
            ModifiersState::ALT,
            ModifiersState::SUPER,
        ] {
            assert_eq!(
                row_command(&Key::Character("5".into()), mods, vim),
                None,
                "{mods:?}"
            );
        }
    }
    let bell = field("bell");
    assert_eq!(value_key_dir(&cfg, bell, ValueKey::Activate), Some(0));
}

/// A graphics change waits for a restart for as long as the saved value
/// differs from the one Kettle started with, and no longer once it is put
/// back. A surface the window lacks asks for a new window, unless a restart
/// is already pending, which covers it.
#[test]
fn a_pending_restart_lasts_until_the_change_is_undone() {
    let launch = Config::default();
    let running = GraphicsSettings::of(&launch);
    assert_eq!(
        pending_apply(Some(&running), &launch, false),
        SettingsApply::None
    );
    let changed = [
        Config {
            gpu_power_preference: kettle_config::GpuPowerPreference::Low,
            ..Config::default()
        },
        Config {
            gpu_backend: kettle_config::GpuBackend::Gl,
            ..Config::default()
        },
        Config {
            gpu_force_software: !launch.gpu_force_software,
            ..Config::default()
        },
        Config {
            gpu_vendor_id: 0x10de,
            gpu_device_id: 0x2684,
            gpu_name: "GeForce".into(),
            ..Config::default()
        },
        Config::parse_text(if read_choice(&launch, "renderer") == "cpu" {
            "renderer = gpu"
        } else {
            "renderer = cpu"
        }),
    ];
    for cfg in &changed {
        for lacks in [false, true] {
            assert_eq!(
                pending_apply(Some(&running), cfg, lacks),
                SettingsApply::Restart
            );
        }
    }
    assert_eq!(
        pending_apply(Some(&running), &launch, true),
        SettingsApply::NewWindow
    );
    // Before the first renderer there is nothing to restart.
    assert_eq!(pending_apply(None, &changed[0], false), SettingsApply::None);
}

/// A search typed and then cleared from its field, having chosen no
/// result, leaves the focus on the row the search began on, not on a match
/// of a query typed on the way ("q" matches Background opacity). With no
/// results, Tab leaves the search for the next category after that row, as
/// it does from results; Enter and ↓ have nothing to move into.
#[test]
fn a_search_that_chose_nothing_leaves_the_row_it_began_on() {
    use winit::keyboard::{Key, ModifiersState as Mods, NamedKey};
    let cats = categories(&[], &[]);
    let cfg = Config::default();
    let graphics = category(&cats, Text::SettingsCategoryGraphics);
    let start = SettingsNav {
        category: graphics,
        field: 1,
        search_focused: true,
        ..Default::default()
    };
    let type_query = |nav: &mut SettingsNav| {
        for query in ["q", "qqzzxx"] {
            nav.query = query.into();
            nav.reconcile(&cats, &cfg, &EN);
            if query == "q" {
                assert_ne!(nav.category, graphics, "\"q\" focuses a match elsewhere");
            }
        }
        assert!(nav.visible_fields(&cats, &EN).is_empty());
    };
    let press = |nav: &mut SettingsNav, key| {
        nav.search_key(&cats, &cfg, &EN, &Key::Named(key), Mods::empty(), false)
    };

    let mut nav = start.clone();
    type_query(&mut nav);
    for key in [NamedKey::Enter, NamedKey::ArrowDown] {
        assert_eq!(press(&mut nav, key), SearchRoute::Handled);
        assert!(nav.search_focused, "{key:?} has no result to move into");
    }
    assert_eq!(press(&mut nav, NamedKey::Escape), SearchRoute::Handled);
    assert!(nav.query.is_empty());
    assert_eq!((nav.category, nav.field), (graphics, 1));

    let mut nav = start.clone();
    type_query(&mut nav);
    assert_eq!(
        press(&mut nav, NamedKey::Tab),
        SearchRoute::Pass,
        "the row handler opens the next category"
    );
    assert!(!nav.search_focused && nav.query.is_empty());
    assert_eq!((nav.category, nav.field), (graphics, 1));
    nav.switch_category(&cats, &cfg, true);
    assert_eq!(nav.category, graphics + 1);

    // A result moved into stays focused when the query is cleared.
    let mut nav = start;
    nav.query = "font".into();
    nav.reconcile(&cats, &cfg, &EN);
    assert_eq!(press(&mut nav, NamedKey::ArrowDown), SearchRoute::Handled);
    let chosen = (nav.category, nav.field);
    assert_eq!(press(&mut nav, NamedKey::Escape), SearchRoute::Handled);
    assert_eq!((nav.category, nav.field), chosen);
    assert_eq!(focused(&cats, &nav), "font-family");
}

/// A GPU recovery rebuilds the device from the saved config: a saved GPU
/// setting the adapter it got honours runs then, so a force-software change
/// no longer waits for a restart. A renderer change still does, since
/// recovery keeps the renderer Kettle started with.
#[test]
fn a_gpu_recovery_applies_the_saved_gpu_policy() {
    let launch = Config::default();
    let running = GraphicsSettings::of(&launch);
    let software = Config {
        gpu_force_software: !launch.gpu_force_software,
        ..Config::default()
    };
    let got = |software: bool| kettle_render::GpuAdapterInfo {
        name: "Adapter A".into(),
        vendor: 0x10de,
        device: 0x1111,
        kind: if software { "Software" } else { "Discrete" },
        backend: "Vulkan",
    };
    let on = got(software.gpu_force_software);
    assert_eq!(
        pending_apply(Some(&running), &software, false),
        SettingsApply::Restart
    );
    let recovered = running.after_gpu_rebuild(&software, &on, software.gpu_force_software);
    assert_eq!(
        pending_apply(Some(&recovered), &software, false),
        SettingsApply::None
    );
    assert_eq!(
        pending_apply(Some(&recovered), &launch, false),
        SettingsApply::Restart,
        "saving the old value back asks for a restart to undo the recovered one"
    );
    let renderer = Config {
        gpu_force_software: software.gpu_force_software,
        ..Config::parse_text(if read_choice(&launch, "renderer") == "cpu" {
            "renderer = gpu"
        } else {
            "renderer = cpu"
        })
    };
    assert_eq!(
        pending_apply(
            Some(&running.after_gpu_rebuild(&renderer, &on, software.gpu_force_software)),
            &renderer,
            false
        ),
        SettingsApply::Restart
    );
}

/// The recovery tiers pass over a saved pin, backend and power preference,
/// and can escalate to software. A saved change the adapter recovery got
/// does not honour stays pending; one it happens to honour applies.
#[test]
fn a_gpu_recovery_keeps_changes_its_adapter_ignored_pending() {
    use kettle_config::{GpuBackend, GpuPowerPreference};
    let launch = Config::default();
    let running = GraphicsSettings::of(&launch);
    let a = kettle_render::GpuAdapterInfo {
        name: "GPU A".into(),
        vendor: 0x10de,
        device: 0xaaaa,
        kind: "Discrete",
        backend: "Metal",
    };
    let b = kettle_render::GpuAdapterInfo {
        name: "GPU B".into(),
        device: 0xbbbb,
        kind: "Integrated",
        backend: "Vulkan",
        ..a.clone()
    };
    let pinned_b = Config {
        gpu_vendor_id: 0x10de,
        gpu_device_id: 0xbbbb,
        gpu_name: "GPU B".into(),
        ..Config::default()
    };
    let vulkan = Config {
        gpu_backend: GpuBackend::Vulkan,
        ..Config::default()
    };
    let low_power = Config {
        gpu_power_preference: GpuPowerPreference::Low,
        ..Config::default()
    };
    let software = Config {
        gpu_force_software: !launch.gpu_force_software,
        ..Config::default()
    };
    for (saved, what) in [
        (&pinned_b, "a pin to GPU B"),
        (&vulkan, "the Vulkan backend"),
        (&low_power, "low power"),
    ] {
        let recovered = running.after_gpu_rebuild(saved, &a, false);
        assert_eq!(
            pending_apply(Some(&recovered), saved, false),
            SettingsApply::Restart,
            "recovery on GPU A through Metal did not apply {what}"
        );
        let recovered = running.after_gpu_rebuild(saved, &b, false);
        assert_eq!(
            pending_apply(Some(&recovered), saved, false),
            SettingsApply::None,
            "GPU B through Vulkan applies {what}"
        );
    }
    // Software forced by escalation does not apply a saved change back to
    // hardware, and hardware does not apply a saved change to software.
    let back = Config {
        gpu_force_software: launch.gpu_force_software,
        ..Config::default()
    };
    let forced = GraphicsSettings::of(&software);
    let recovered = forced.after_gpu_rebuild(&back, &a, !launch.gpu_force_software);
    assert_eq!(
        pending_apply(Some(&recovered), &back, false),
        SettingsApply::Restart
    );
    let recovered = running.after_gpu_rebuild(&software, &a, launch.gpu_force_software);
    assert_eq!(
        pending_apply(Some(&recovered), &software, false),
        SettingsApply::Restart
    );
}

/// Search focused again after a result was chosen starts from that
/// result: clearing the query then keeps it, rather than going back to
/// the row the first search began on.
#[test]
fn a_search_refocused_after_a_result_keeps_it() {
    use winit::keyboard::{Key, ModifiersState as Mods, NamedKey};
    let cats = categories(&[], &[]);
    let cfg = Config::default();
    let graphics = category(&cats, Text::SettingsCategoryGraphics);
    for macos in [true, false] {
        let find = if macos { Mods::SUPER } else { Mods::CONTROL };
        let mut nav = SettingsNav {
            category: graphics,
            field: 1,
            ..Default::default()
        };
        let press = |nav: &mut SettingsNav, key: Key, mods| {
            nav.search_key(&cats, &cfg, &EN, &key, mods, macos)
        };
        assert_eq!(
            press(&mut nav, Key::Character("f".into()), find),
            SearchRoute::Handled
        );
        nav.query = "font-size".into();
        nav.reconcile(&cats, &cfg, &EN);
        press(&mut nav, Key::Named(NamedKey::Enter), Mods::empty());
        assert!(!nav.search_focused);
        assert_eq!(focused(&cats, &nav), "font-size");
        assert_eq!(
            press(&mut nav, Key::Character("f".into()), find),
            SearchRoute::Handled
        );
        assert!(nav.search_focused);
        assert_eq!(
            press(&mut nav, Key::Named(NamedKey::Escape), Mods::empty()),
            SearchRoute::Handled
        );
        assert!(nav.query.is_empty());
        assert_eq!(focused(&cats, &nav), "font-size", "macos={macos}");
    }
    // A click on the search field does the same.
    let mut nav = SettingsNav {
        category: graphics,
        field: 1,
        query: "font-size".into(),
        ..Default::default()
    };
    nav.search_origin = Some((0, 0));
    nav.reconcile(&cats, &cfg, &EN);
    nav.apply_hit(&cats, &cfg, &EN, kettle_render::SettingsHit::Search);
    nav.query = Default::default();
    nav.reconcile(&cats, &cfg, &EN);
    assert_eq!(focused(&cats, &nav), "font-size");
}

/// Page Down and Page Up move a page as the panel shows it, less one row
/// kept in view, through a category's rows and through search results, and
/// vim's Ctrl+D and Ctrl+U half that, still skipping rows that do not
/// apply. With 73 results and 11 rows in view, Page Down went 0, 40, 72:
/// half the list each time.
#[test]
fn page_keys_move_by_the_rows_in_view() {
    use winit::keyboard::{Key, ModifiersState as Mods, NamedKey};
    assert_eq!(
        row_command(&Key::Named(NamedKey::PageDown), Mods::empty(), true),
        Some(RowCommand::Move(RowMove::PageDown))
    );
    assert_eq!(
        row_command(&Key::Character("d".into()), Mods::CONTROL, true),
        Some(RowCommand::Move(RowMove::HalfDown))
    );
    let cats = categories(&[], &[]);
    let cfg = Config::default();
    let mut nav = SettingsNav {
        query: "o".into(),
        visible_rows: 11,
        ..Default::default()
    };
    nav.reconcile(&cats, &cfg, &EN);
    // Positions in painted order, the rows that do not apply included.
    let results = nav.visible_fields(&cats, &EN);
    assert!(results.len() > 40, "{} results", results.len());
    let mut press = |key: Key, mods| {
        assert_eq!(
            nav.search_key(&cats, &cfg, &EN, &key, mods, false),
            SearchRoute::Handled,
            "{key:?}"
        );
        let at = (nav.category, nav.field);
        results.iter().position(|result| *result == at).unwrap()
    };
    assert_eq!(press(Key::Named(NamedKey::PageDown), Mods::empty()), 10);
    assert_eq!(press(Key::Named(NamedKey::PageDown), Mods::empty()), 20);
    assert_eq!(press(Key::Named(NamedKey::PageUp), Mods::empty()), 10);
    assert_eq!(press(Key::Named(NamedKey::ArrowDown), Mods::empty()), 11);
    // Five rows on is Background image, which does not apply with a solid
    // background; the half page stops on the row before it.
    assert_eq!(press(Key::Character("d".into()), Mods::CONTROL), 15);
    assert_eq!(press(Key::Character("u".into()), Mods::CONTROL), 10);

    let cfg = Config {
        cursor_blink: false,
        ..Config::default()
    };
    let appearance = category(&cats, Text::SettingsCategoryAppearance);
    let mut nav = SettingsNav {
        category: appearance,
        field: 1,
        visible_rows: 4,
        ..Default::default()
    };
    let mut moves = |to| {
        nav.move_focus(&cats, &cfg, to);
        nav.field
    };
    assert_eq!(moves(RowMove::PageDown), 4);
    assert_eq!(moves(RowMove::PageDown), 7);
    assert_eq!(moves(RowMove::HalfDown), 9);
    assert_eq!(
        moves(RowMove::PageDown),
        11,
        "the page ends on a row that does not apply, so it stops before it"
    );
    assert_eq!(moves(RowMove::PageUp), 8);
    assert_eq!(moves(RowMove::HalfUp), 6);
}

/// A page that ends on a row that does not apply, with no row that does
/// between it and the focus, goes on to the next row that applies in the
/// direction of travel, as the arrows do: in a window two rows tall, with
/// Starfield, Page Down and Ctrl+D from Background step over Image file to
/// Animation, and Page Up and Ctrl+U come back. They stayed put.
#[test]
fn a_page_crosses_a_row_that_does_not_apply() {
    let cats = categories(&[], &[]);
    let cfg = Config {
        background_type: kettle_config::BackgroundType::Starfield,
        ..Config::default()
    };
    let background = category(&cats, Text::SettingsCategoryBackground);
    let fields = &cats[background].fields;
    assert!(field_disabled(&cfg, fields[1].key), "{}", fields[1].key);
    assert!(!field_disabled(&cfg, fields[2].key));
    for (down, up) in [
        (RowMove::PageDown, RowMove::PageUp),
        (RowMove::HalfDown, RowMove::HalfUp),
    ] {
        let mut nav = SettingsNav {
            category: background,
            visible_rows: 2,
            ..Default::default()
        };
        nav.move_focus(&cats, &cfg, down);
        assert_eq!(nav.field, 2, "{down:?}");
        nav.move_focus(&cats, &cfg, up);
        assert_eq!(nav.field, 0, "{up:?}");
    }
    // At the ends it stays, and it never lands on a row that does not
    // apply.
    assert_eq!(page_target(&[true, false, false], 0, 1), 0);
    assert_eq!(page_target(&[true, false, true, true], 0, 2), 2);
    assert_eq!(page_target(&[true, true, false, true], 0, 2), 1);
    assert_eq!(page_target(&[true, true, true], 2, 5), 2);
    assert_eq!(page_target(&[false, true, true], 2, -5), 1);
    // A focus a live reload turned off moves on, even at the end: End or
    // Home from it picks the nearest row that applies, back the other way.
    assert_eq!(page_target(&[true, true, false], 2, 5), 1);
    assert_eq!(page_target(&[true, false, false], 1, 5), 0);
    assert_eq!(page_target(&[false, false, true], 0, -5), 2);
}

/// Search results page by painted rows, the ones that do not apply
/// included, as the page in view counts them: with Starfield, query `o` and
/// four rows in view, Page Down from Built-in box drawing goes three rows
/// on to Animation, keeping a row of overlap, rather than three rows that
/// apply on to Interface bar color. Half pages count the same way.
#[test]
fn search_results_page_by_painted_rows() {
    use winit::keyboard::{Key, ModifiersState as Mods, NamedKey};
    let cats = categories(&[], &[]);
    let cfg = Config {
        background_type: kettle_config::BackgroundType::Starfield,
        ..Config::default()
    };
    let mut nav = SettingsNav {
        query: "o".into(),
        visible_rows: 4,
        ..Default::default()
    };
    let results = nav.visible_fields(&cats, &EN);
    let at = |key: &str| {
        results
            .iter()
            .position(|&(c, f)| cats[c].fields[f].key == key)
            .unwrap()
    };
    let start = at("builtin-box-drawing");
    assert!(
        (start + 1..start + 3).any(|i| {
            let (c, f) = results[i];
            field_disabled(&cfg, cats[c].fields[f].key)
        }),
        "a row that does not apply lies within the page"
    );
    let key_at = |nav: &SettingsNav| cats[nav.category].fields[nav.field].key;
    for (key, mods, from, to) in [
        (
            Key::Named(NamedKey::PageDown),
            Mods::empty(),
            "builtin-box-drawing",
            "background-animation",
        ),
        (
            Key::Named(NamedKey::PageUp),
            Mods::empty(),
            "background-animation",
            "builtin-box-drawing",
        ),
        (
            Key::Character("d".into()),
            Mods::CONTROL,
            "builtin-box-drawing",
            "background-type",
        ),
    ] {
        (nav.category, nav.field) = results[at(from)];
        nav.search_key(&cats, &cfg, &EN, &key, mods, false);
        assert_eq!(key_at(&nav), to, "{key:?} from {from}");
    }
}

/// With `vim-menu-nav`, a bare `q` closes Settings as Esc does; without it,
/// or chorded, `q` does nothing. Ctrl+Page Down and Ctrl+Page Up switch
/// category as in a tabbed dialog, with or without the vim layer, while the
/// plain page keys (Shift or not) still page through the rows.
#[test]
fn q_closes_and_ctrl_page_keys_switch_category() {
    use winit::keyboard::{Key, ModifiersState as Mods, NamedKey};
    let q = Key::Character("q".into());
    assert_eq!(
        row_command(&q, Mods::empty(), true),
        Some(RowCommand::Close)
    );
    assert_eq!(
        row_command(&Key::Character("Q".into()), Mods::empty(), true),
        Some(RowCommand::Close),
        "Caps Lock"
    );
    assert_eq!(row_command(&q, Mods::empty(), false), None);
    for mods in [Mods::CONTROL, Mods::ALT, Mods::SUPER] {
        assert_eq!(row_command(&q, mods, true), None, "{mods:?}");
    }
    for vim in [false, true] {
        assert_eq!(
            row_command(&Key::Named(NamedKey::PageDown), Mods::CONTROL, vim),
            Some(RowCommand::Category(true))
        );
        assert_eq!(
            row_command(&Key::Named(NamedKey::PageUp), Mods::CONTROL, vim),
            Some(RowCommand::Category(false))
        );
        assert_eq!(
            row_command(&Key::Named(NamedKey::PageDown), Mods::SHIFT, vim),
            Some(RowCommand::Move(RowMove::PageDown))
        );
        assert_eq!(
            row_command(
                &Key::Named(NamedKey::PageDown),
                Mods::CONTROL | Mods::SHIFT,
                vim
            ),
            Some(RowCommand::Move(RowMove::PageDown))
        );
    }
    // With results listed, the search hands both to the rows: `q` closes,
    // and Ctrl+Page Down leaves the search for the next category.
    let cats = categories(&[], &[]);
    let cfg = Config::default();
    let mut nav = SettingsNav {
        query: "tab".into(),
        ..Default::default()
    };
    nav.reconcile(&cats, &cfg, &EN);
    assert!(!nav.search_focused);
    assert_eq!(
        nav.search_key(&cats, &cfg, &EN, &q, Mods::empty(), false),
        SearchRoute::Pass
    );
    assert_eq!(
        nav.search_key(
            &cats,
            &cfg,
            &EN,
            &Key::Named(NamedKey::PageDown),
            Mods::CONTROL,
            false
        ),
        SearchRoute::Pass
    );
}

/// In the focused search field, Ctrl+J and Ctrl+N (`vim-menu-nav`) move
/// into the results as Down does, while every bare letter, `q`, `j` and `k`
/// included, still types into the query. Without the vim layer the field
/// keeps Ctrl+J and Ctrl+N too.
#[test]
fn the_search_field_keeps_its_letters_and_ctrl_j_enters_the_results() {
    use winit::keyboard::{Key, ModifiersState as Mods};
    let cats = categories(&[], &[]);
    for vim in [false, true] {
        let cfg = Config {
            vim_menu_nav: vim,
            ..Config::default()
        };
        let searching = || {
            let mut nav = SettingsNav {
                query: "tab".into(),
                ..Default::default()
            };
            nav.focus_search();
            nav.reconcile(&cats, &cfg, &EN);
            nav
        };
        for letter in ["q", "j", "k", "g", "/", "h", "l"] {
            let mut nav = searching();
            assert_eq!(
                nav.search_key(
                    &cats,
                    &cfg,
                    &EN,
                    &Key::Character(letter.into()),
                    Mods::empty(),
                    false
                ),
                SearchRoute::Edit,
                "{letter:?} vim={vim}"
            );
            assert!(nav.search_focused);
        }
        for letter in ["j", "n"] {
            let mut nav = searching();
            let route = nav.search_key(
                &cats,
                &cfg,
                &EN,
                &Key::Character(letter.into()),
                Mods::CONTROL,
                false,
            );
            if vim {
                assert_eq!(route, SearchRoute::Handled, "Ctrl+{letter}");
                assert!(!nav.search_focused, "Ctrl+{letter} enters the results");
            } else {
                assert_eq!(route, SearchRoute::Edit, "Ctrl+{letter}");
                assert!(nav.search_focused);
            }
        }
        // Ctrl+K and Ctrl+P have no row above the field to go to.
        let mut nav = searching();
        assert_eq!(
            nav.search_key(
                &cats,
                &cfg,
                &EN,
                &Key::Character("k".into()),
                Mods::CONTROL,
                false
            ),
            SearchRoute::Edit
        );
        assert!(nav.search_focused);
    }
}

#[test]
fn settings_search_shift_tab_returns_to_category_rail_and_ctrl_f_b_page() {
    use winit::keyboard::{Key, ModifiersState as Mods, NamedKey};
    let cats = categories(&[], &[]);
    let cfg = Config::default();

    // Shift+Tab from focused search exits search and passes to category switching.
    let mut nav = SettingsNav {
        category: 2,
        field: 0,
        query: "tab".into(),
        ..Default::default()
    };
    nav.focus_search();
    nav.reconcile(&cats, &cfg, &EN);
    assert!(nav.search_focused);
    assert_eq!(
        nav.search_key(
            &cats,
            &cfg,
            &EN,
            &Key::Named(NamedKey::Tab),
            Mods::SHIFT,
            false
        ),
        SearchRoute::Pass
    );
    assert!(!nav.search_focused);
    assert!(nav.query.is_empty());
    assert_eq!(
        row_command(&Key::Named(NamedKey::Tab), Mods::SHIFT, true),
        Some(RowCommand::Category(false))
    );

    // Ctrl+f / Ctrl+b full-page scroll in Settings when vim-menu-nav is on.
    assert_eq!(
        row_command(&Key::Character("f".into()), Mods::CONTROL, true),
        Some(RowCommand::Move(RowMove::PageDown))
    );
    assert_eq!(
        row_command(&Key::Character("b".into()), Mods::CONTROL, true),
        Some(RowCommand::Move(RowMove::PageUp))
    );
    assert_eq!(
        row_command(&Key::Character("f".into()), Mods::CONTROL, false),
        None
    );
    assert_eq!(
        row_command(&Key::Character("b".into()), Mods::CONTROL, false),
        None
    );
    // On macOS, Cmd+F focuses search while Ctrl+F pages search results down.
    let mut results_nav = SettingsNav {
        query: "o".into(),
        visible_rows: 11,
        ..Default::default()
    };
    results_nav.reconcile(&cats, &cfg, &EN);
    let results = results_nav.visible_fields(&cats, &EN);
    assert_eq!(
        results_nav.search_key(
            &cats,
            &cfg,
            &EN,
            &Key::Character("f".into()),
            Mods::CONTROL,
            true
        ),
        SearchRoute::Handled
    );
    assert!(!results_nav.search_focused);
    let after_down = results
        .iter()
        .position(|r| *r == (results_nav.category, results_nav.field))
        .unwrap();
    assert_eq!(after_down, 10);
    assert_eq!(
        results_nav.search_key(
            &cats,
            &cfg,
            &EN,
            &Key::Character("b".into()),
            Mods::CONTROL,
            false
        ),
        SearchRoute::Handled
    );
    let after_up = results
        .iter()
        .position(|r| *r == (results_nav.category, results_nav.field))
        .unwrap();
    assert_eq!(after_up, 0);
}

/// On the rows whose 0 means no limit (infinite scrollback, no byte cap, a
/// cursor that blinks for ever), a decrease that would overshoot stops on
/// the smallest limit, as one at the top stops on the bound. Only a
/// decrease from there or below enters the sentinel, on purpose. A row whose
/// 0 is an ordinary value still clamps to 0.
#[test]
fn a_decrease_stops_at_the_smallest_limit_before_unlimited() {
    let cats = categories(&[], &[]);
    let field = |key: &str| {
        cats.iter()
            .flat_map(|cat| cat.fields.iter())
            .find(|field| field.key == key)
            .unwrap_or_else(|| panic!("no {key} row"))
    };
    let (lines, bytes, blink) = (
        field("scrollback"),
        field("scrollback-bytes"),
        field("cursor-blink-timeout"),
    );
    let cfg = Config::default();
    // The defaults: 10 000 lines, 64 MB, 10 s.
    assert_eq!(next_value(&cfg, lines, -COARSE_STEPS), "1000");
    assert_eq!(next_value(&cfg, bytes, -COARSE_STEPS), "10MB");
    assert_eq!(next_value(&cfg, blink, -COARSE_STEPS), "5");
    assert_eq!(next_value(&cfg, blink, -1), "5");

    // At the default 64 MB, single steps pass through 14 MB before reaching 10 MB.
    let uneven = Config {
        scrollback_bytes: 14_000_000,
        ..Config::default()
    };
    assert_eq!(next_value(&uneven, bytes, -1), "10MB");

    // From the smallest limit, or below it, a decrease enters the sentinel.
    let at_step = Config {
        scrollback: 1_000,
        scrollback_bytes: 10_000_000,
        cursor_blink_timeout: 5,
        ..Config::default()
    };
    assert_eq!(next_value(&at_step, lines, -1), "0");
    assert_eq!(next_value(&at_step, lines, -COARSE_STEPS), "0");
    assert_eq!(next_value(&at_step, bytes, -1), "0MB");
    assert_eq!(next_value(&at_step, blink, -1), "0");
    let below = Config {
        scrollback_bytes: 4_000_000,
        ..Config::default()
    };
    assert_eq!(next_value(&below, bytes, -1), "0MB");

    // An ordinary number row with a 0 floor keeps clamping to it.
    let padding = field("window-padding-x");
    let padded = Config {
        padding_x: 3.0,
        ..Config::default()
    };
    assert_eq!(next_value(&padded, padding, -COARSE_STEPS), "0");
}
