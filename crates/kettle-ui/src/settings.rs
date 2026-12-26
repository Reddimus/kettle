//! Data model for the keyboard-accessible Settings overlay. It groups common
//! options and writes changes through `App::persist_pref`, so they reload
//! immediately.
//!
//! This module is the **pure** half: the category/field catalogue plus the
//! logic to read a field's current value from a [`Config`] and to compute the
//! next value when the user toggles / cycles / steps it. `app.rs` owns the
//! overlay state, input routing, and persistence; `kettle-render` owns drawing.
//! Keeping the catalogue here (free functions over `&Config`) makes it unit
//! testable without a window or renderer.
//!
//! Every word a user reads is a [`Text`] catalogue key, shown through the
//! caller's [`Translator`]; only proper names ([`Label::Name`]) and config
//! values stay verbatim.

use std::borrow::Cow;

use kettle_config::{
    BellMode, Config, CursorStyle, CursorUnfocusedStyle, FocusMode, ScrollbarMode, UpdatePolicy,
};
use kettle_i18n::{Text, Translator};

/// What a choice shows: catalogue text, or a proper name (a theme, a GPU, a
/// graphics API) that reads the same in every language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Label {
    Text(Text),
    Name(Cow<'static, str>),
}

impl Label {
    pub fn show<'a>(&'a self, tr: &Translator) -> &'a str {
        match self {
            Label::Text(text) => tr.text(*text),
            Label::Name(name) => name,
        }
    }
}

/// A verbatim proper name, for the static choice tables.
const fn name(name: &'static str) -> Label {
    Label::Name(Cow::Borrowed(name))
}

/// Language names are shown in their own language, so a reader can find
/// theirs whatever the UI speaks.
const LANGUAGE_LABELS: &[Label] = &[
    Label::Text(Text::SettingsValueAutomatic),
    name("English"),
    name("Español"),
];

/// Graphics API names are proper names.
const RENDERER_LABELS: &[Label] = &[
    Label::Text(Text::SettingsValueAutomatic),
    name("CPU"),
    name("GPU"),
];

const GPU_BACKEND_LABELS: &[Label] = &[
    Label::Text(Text::SettingsValueAutomatic),
    name("DirectX 12"),
    name("Vulkan"),
    name("Metal"),
    name("OpenGL"),
];

/// How a setting is edited. The overlay maps ←/→ (or Space/Enter) onto these.
#[derive(Debug, Clone)]
pub enum FieldKind {
    /// A boolean. Space, Enter and a click flip it; Left turns it off and
    /// Right on. Persisted as `true` / `false`.
    Toggle,
    /// One of a fixed set of choices. Left/Right cycle. `values[i]` is what's
    /// written to config; `labels[i]` is shown to the user. `None` labels mean
    /// the values are proper names (the theme list) and show verbatim.
    Choice {
        values: &'static [&'static str],
        labels: Option<&'static [Label]>,
    },
    /// Like [`FieldKind::Choice`] but the options are computed at runtime
    /// (owned `Vec<String>`) rather than `&'static`. Used by the GPU picker,
    /// whose options are the GPUs actually detected on this machine.
    /// `values[i]` is the token persisted (and round-tripped through `read`);
    /// `labels[i]` is shown. The rest of the catalogue stays `&'static`.
    ChoiceOwned {
        values: Vec<String>,
        labels: Vec<Label>,
    },
    /// An integer in `[min, max]` stepped by `step`. Optional `suffix` for
    /// display (e.g. "%", "px"): a unit symbol, the same in every language.
    /// Some keys store a different on-disk form than
    /// the displayed integer (e.g. opacity is a 0.0–1.0 float shown as a
    /// percent); `read_number` and `write_number` convert it.
    Number {
        min: i64,
        max: i64,
        step: i64,
        suffix: &'static str,
    },
    /// A process-wide quick-terminal shortcut persisted as a config value.
    Hotkey,
    /// A rebindable keybinding. `action` is the canonical
    /// `Action::from_name` token (e.g. `"split_right"`). The displayed value is
    /// the chord currently bound to that action (reverse-looked-up from
    /// `cfg.keybinds`); activating it enters capture mode and the next chord is
    /// bound to the action live + persisted. `key` is unused for these (they
    /// don't persist via the key=value path; the editor appends a `keybind`
    /// line), so it carries the action name too.
    Keybind { action: &'static str },
    /// A free-text string value (e.g. the `background-image` path).
    /// ←/→ don't cycle it; activating (Enter / Space / click) opens an inline
    /// text prompt pre-filled with the current value, and the typed string is
    /// persisted on submit. The displayed value is the current string (or a
    /// placeholder when empty).
    Text { placeholder: Text },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum HotkeyCapture {
    Cancel,
    Value(Option<kettle_config::keybinds::Trigger>),
    /// Still waiting: a modifier on its own.
    Pending,
    /// Still waiting, after a key without a modifier, which a global
    /// shortcut cannot be.
    Refused,
}

pub(crate) fn capture_hotkey(
    key: Option<kettle_config::keybinds::Key>,
    mods: kettle_config::keybinds::Mods,
) -> HotkeyCapture {
    use kettle_config::keybinds::{Key, Trigger};
    match key {
        Some(Key::Escape) if mods.is_empty() => HotkeyCapture::Cancel,
        Some(Key::Backspace | Key::Delete) if mods.is_empty() => HotkeyCapture::Value(None),
        Some(key) if !mods.is_empty() => HotkeyCapture::Value(Some(Trigger { mods, key })),
        Some(_) => HotkeyCapture::Refused,
        None => HotkeyCapture::Pending,
    }
}

/// One editable setting: a human label, the config key it persists to, and how
/// it's edited.
#[derive(Debug, Clone)]
pub struct Field {
    pub label: Text,
    pub key: &'static str,
    pub kind: FieldKind,
}

/// A named group of fields, shown as one tab/page in the overlay.
#[derive(Debug, Clone)]
pub struct Category {
    pub name: Text,
    pub fields: Vec<Field>,
    pub groups: Vec<(Text, usize)>,
}

/// Description keys stay independent of config tokens and translated labels.
pub fn description(field: &Field) -> Text {
    match field.label {
        Text::QuickTerminalHotkey => Text::QuickTerminalHotkeyDescription,
        Text::QuickTerminalPosition => Text::QuickTerminalPositionDescription,
        Text::QuickTerminalSize => Text::QuickTerminalSizeDescription,
        Text::QuickTerminalAnimation => Text::QuickTerminalAnimationDescription,
        Text::QuickTerminalAutohide => Text::QuickTerminalAutohideDescription,
        Text::SettingsFieldAgentPreviews => Text::SettingsDescriptionFieldAgentPreviews,
        Text::SettingsFieldAgentPreviewsClaudeCode => {
            Text::SettingsDescriptionFieldAgentPreviewsClaudeCode
        }
        Text::SettingsFieldAgentPreviewsCodex => Text::SettingsDescriptionFieldAgentPreviewsCodex,
        Text::SettingsFieldAgentPreviewsAgy => Text::SettingsDescriptionFieldAgentPreviewsAgy,
        Text::SettingsFieldAddKettleToPath => Text::SettingsDescriptionFieldAddKettleToPath,
        Text::SettingsFieldBackgroundAnimation => Text::SettingsDescriptionFieldBackgroundAnimation,
        Text::SettingsFieldBackgroundImage => Text::SettingsDescriptionFieldBackgroundImage,
        Text::SettingsFieldBackgroundOpacity => Text::SettingsDescriptionFieldBackgroundOpacity,
        Text::SettingsFieldBackgroundType => Text::SettingsDescriptionFieldBackgroundType,
        Text::SettingsFieldBell => Text::SettingsDescriptionFieldBell,
        Text::SettingsFieldChromeBackground => Text::SettingsDescriptionFieldChromeBackground,
        Text::SettingsFieldCloseButtonOnTab => Text::SettingsDescriptionFieldCloseButtonOnTab,
        Text::SettingsFieldCompletionOverlay => Text::SettingsDescriptionFieldCompletionOverlay,
        Text::SettingsFieldCopyTrimWhitespace => Text::SettingsDescriptionFieldCopyTrimWhitespace,
        Text::SettingsFieldCursorUnfocusedStyle => {
            Text::SettingsDescriptionFieldCursorUnfocusedStyle
        }
        Text::SettingsFieldCopyOnSelect => Text::SettingsDescriptionFieldCopyOnSelect,
        Text::SettingsFieldPasteProtection => Text::SettingsDescriptionFieldPasteProtection,
        Text::SettingsFieldOsc52 => Text::SettingsDescriptionFieldOsc52,
        Text::SettingsFieldAskBeforeClosing => Text::SettingsDescriptionFieldAskBeforeClosing,
        Text::SettingsFieldCursorBlink => Text::SettingsDescriptionFieldCursorBlink,
        Text::SettingsFieldCursorBlinkTimeout => Text::SettingsDescriptionFieldCursorBlinkTimeout,
        Text::SettingsFieldCursorShape => Text::SettingsDescriptionFieldCursorShape,
        Text::SettingsFieldDetachableTabs => Text::SettingsDescriptionFieldDetachableTabs,
        Text::SettingsFieldFocus => Text::SettingsDescriptionFieldFocus,
        Text::SettingsFieldGraphemeClustering => Text::SettingsDescriptionFieldGraphemeClustering,
        Text::SettingsFieldBuiltinBoxDrawing => Text::SettingsDescriptionFieldBuiltinBoxDrawing,
        Text::SettingsFieldFontFamily => Text::SettingsDescriptionFieldFontFamily,
        Text::SettingsFieldFontSize => Text::SettingsDescriptionFieldFontSize,
        Text::SettingsFieldGpuBackend => Text::SettingsDescriptionFieldGpuBackend,
        Text::SettingsFieldRenderer => Text::SettingsDescriptionFieldRenderer,
        Text::SettingsFieldGpuDevice => Text::SettingsDescriptionFieldGpuDevice,
        Text::SettingsFieldGpuForceSoftware => Text::SettingsDescriptionFieldGpuForceSoftware,
        Text::SettingsFieldGpuPowerPreference => Text::SettingsDescriptionFieldGpuPowerPreference,
        Text::SettingsFieldInvertSearch => Text::SettingsDescriptionFieldInvertSearch,
        Text::SettingsFieldLanguage => Text::SettingsDescriptionFieldLanguage,
        Text::SettingsFieldMouseHideWhileTyping => {
            Text::SettingsDescriptionFieldMouseHideWhileTyping
        }
        Text::SettingsFieldScrollTabbar => Text::SettingsDescriptionFieldScrollTabbar,
        Text::SettingsFieldScrollbackLines => Text::SettingsDescriptionFieldScrollbackLines,
        Text::SettingsFieldScrollbackMemory => Text::SettingsDescriptionFieldScrollbackMemory,
        Text::SettingsFieldScrollbar => Text::SettingsDescriptionFieldScrollbar,
        Text::SettingsFieldScrollbarWidth => Text::SettingsDescriptionFieldScrollbarWidth,
        Text::SettingsFieldSearchCase => Text::SettingsDescriptionFieldSearchCase,
        Text::SettingsFieldSearchWrap => Text::SettingsDescriptionFieldSearchWrap,
        Text::SettingsFieldShowTitlebar => Text::SettingsDescriptionFieldShowTitlebar,
        Text::SettingsFieldTabBar => Text::SettingsDescriptionFieldTabBar,
        Text::SettingsFieldTabBarPosition => Text::SettingsDescriptionFieldTabBarPosition,
        Text::SettingsFieldTabMinWidth => Text::SettingsDescriptionFieldTabMinWidth,
        Text::SettingsFieldTheme => Text::SettingsDescriptionFieldTheme,
        Text::SettingsFieldAppearance => Text::SettingsDescriptionFieldAppearance,
        Text::SettingsFieldMinimumContrast => Text::SettingsDescriptionFieldMinimumContrast,
        Text::SettingsFieldUpdateCheckInterval => Text::SettingsDescriptionFieldUpdateCheckInterval,
        Text::SettingsFieldRestoreSession => Text::SettingsDescriptionFieldRestoreSession,
        Text::SettingsFieldRestoreScrollbackLines => {
            Text::SettingsDescriptionRestoreScrollbackLines
        }
        Text::SettingsFieldRestoreScrollbackRemote => {
            Text::SettingsDescriptionRestoreScrollbackRemote
        }
        Text::SettingsFieldUpdatePolicy => Text::SettingsDescriptionFieldUpdatePolicy,
        Text::SettingsFieldVimMenuNav => Text::SettingsDescriptionFieldVimMenuNav,
        Text::SettingsFieldWindowBlur => Text::SettingsDescriptionFieldWindowBlur,
        Text::SettingsFieldWindowPadding => Text::SettingsDescriptionFieldWindowPadding,
        Text::SettingsKeybindClearScrollback => Text::SettingsDescriptionKeybindClearScrollback,
        Text::SettingsKeybindClosePane => Text::SettingsDescriptionKeybindClosePane,
        Text::SettingsKeybindCloseTab => Text::SettingsDescriptionKeybindCloseTab,
        Text::SettingsKeybindCloseWindow => Text::SettingsDescriptionKeybindCloseWindow,
        Text::SettingsKeybindCommandPalette => Text::SettingsDescriptionKeybindCommandPalette,
        Text::SettingsKeybindCopy => Text::SettingsDescriptionKeybindCopy,
        Text::SettingsKeybindDecreaseFontSize => Text::SettingsDescriptionKeybindDecreaseFontSize,
        Text::SettingsKeybindEqualizeSplits => Text::SettingsDescriptionKeybindEqualizeSplits,
        Text::SettingsKeybindFocusDown => Text::SettingsDescriptionKeybindFocusDown,
        Text::SettingsKeybindFocusLeft => Text::SettingsDescriptionKeybindFocusLeft,
        Text::SettingsKeybindFocusRight => Text::SettingsDescriptionKeybindFocusRight,
        Text::SettingsKeybindFocusUp => Text::SettingsDescriptionKeybindFocusUp,
        Text::SettingsKeybindHintMode => Text::SettingsDescriptionKeybindHintMode,
        Text::SettingsKeybindIncreaseFontSize => Text::SettingsDescriptionKeybindIncreaseFontSize,
        Text::SettingsKeybindJumpNextPrompt => Text::SettingsDescriptionKeybindJumpNextPrompt,
        Text::SettingsKeybindJumpPrevPrompt => Text::SettingsDescriptionKeybindJumpPrevPrompt,
        Text::SettingsKeybindNewSsh => Text::SettingsDescriptionKeybindNewSsh,
        Text::SettingsKeybindNewTab => Text::SettingsDescriptionKeybindNewTab,
        Text::SettingsKeybindNewWindow => Text::SettingsDescriptionKeybindNewWindow,
        Text::SettingsKeybindNextTab => Text::SettingsDescriptionKeybindNextTab,
        Text::SettingsKeybindOpenSettings => Text::SettingsDescriptionKeybindOpenSettings,
        Text::SettingsKeybindOpenThemePicker => Text::SettingsDescriptionKeybindOpenThemePicker,
        Text::SettingsKeybindPaste => Text::SettingsDescriptionKeybindPaste,
        Text::SettingsKeybindPreviousTab => Text::SettingsDescriptionKeybindPreviousTab,
        Text::SettingsKeybindReloadConfig => Text::SettingsDescriptionKeybindReloadConfig,
        Text::SettingsKeybindResetFontSize => Text::SettingsDescriptionKeybindResetFontSize,
        Text::SettingsKeybindSelectAll => Text::SettingsDescriptionKeybindSelectAll,
        Text::SettingsKeybindSplitDown => Text::SettingsDescriptionKeybindSplitDown,
        Text::SettingsKeybindSplitRight => Text::SettingsDescriptionKeybindSplitRight,
        Text::SettingsKeybindStartSearch => Text::SettingsDescriptionKeybindStartSearch,
        Text::SettingsKeybindToggleViMode => Text::SettingsDescriptionKeybindToggleViMode,
        Text::SettingsKeybindToggleZoom => Text::SettingsDescriptionKeybindToggleZoom,
        _ => unreachable!("settings field lacks a description"),
    }
}

/// What this window can do with Window blur, as Settings shows it. Blur is
/// only asked for while it is on, so `Checking` and `Unavailable` always
/// describe a saved On.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BlurState {
    /// Blur is off, shows, or this window system never says it cannot.
    #[default]
    Available,
    /// A Wayland compositor is being asked; the answer comes within half a
    /// second. Settings shows neither On nor Unavailable until it does.
    Checking,
    /// This session cannot blur windows.
    Unavailable,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SettingsApply {
    #[default]
    None,
    NewWindow,
    Restart,
}

/// The settings a renderer is built from, which apply only when Kettle
/// starts: the renderer and the GPU policy, in the tokens Settings writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GraphicsSettings([String; 5]);

impl GraphicsSettings {
    pub(crate) fn of(cfg: &Config) -> Self {
        Self([
            read_choice(cfg, "renderer"),
            read_choice(cfg, "gpu-power-preference"),
            read_choice(cfg, "gpu-backend"),
            read_choice(cfg, "gpu"),
            cfg.gpu_force_software.to_string(),
        ])
    }

    /// What runs after a GPU recovery rebuilt the device from `cfg` on
    /// `adapter` (`software` when it is a CPU adapter). The recovery tiers
    /// pass over the saved pin, backend and power preference, and can
    /// escalate to software, so a saved GPU setting counts as applied only
    /// where the adapter it got honours it; any other keeps what ran
    /// before, and a change to it stays pending. The renderer stays the one
    /// Kettle started with.
    pub(crate) fn after_gpu_rebuild(
        &self,
        cfg: &Config,
        adapter: &kettle_render::GpuAdapterInfo,
        software: bool,
    ) -> Self {
        use kettle_config::{GpuBackend, GpuPowerPreference};
        let saved = Self::of(cfg);
        let honoured = [
            false,
            match cfg.gpu_power_preference {
                GpuPowerPreference::Auto => true,
                GpuPowerPreference::Low => adapter.kind == "Integrated",
                GpuPowerPreference::High => adapter.kind == "Discrete",
            },
            match cfg.gpu_backend {
                GpuBackend::Auto => true,
                GpuBackend::Dx12 => adapter.backend == "DX12",
                GpuBackend::Vulkan => adapter.backend == "Vulkan",
                GpuBackend::Metal => adapter.backend == "Metal",
                GpuBackend::Gl => adapter.backend == "GL",
            },
            read_choice(cfg, "gpu") == "auto"
                || kettle_render::pin_match_rank_fields(
                    adapter.vendor,
                    adapter.device,
                    &adapter.name,
                    cfg,
                ) != u8::MAX,
            software == cfg.gpu_force_software,
        ];
        Self(std::array::from_fn(|index| {
            if honoured[index] {
                saved.0[index].clone()
            } else {
                self.0[index].clone()
            }
        }))
    }
}

/// What the saved settings still wait for in a window: a restart while the
/// graphics settings differ from the ones Kettle `running` started with, or
/// a new window while the window lacks a surface `cfg` needs. It is worked
/// out from the values themselves, so it holds however the change was made
/// and for as long as it is pending, and it goes once a change is undone.
pub(crate) fn pending_apply(
    running: Option<&GraphicsSettings>,
    cfg: &Config,
    surface_lacks: bool,
) -> SettingsApply {
    if running.is_some_and(|running| *running != GraphicsSettings::of(cfg)) {
        SettingsApply::Restart
    } else if surface_lacks {
        SettingsApply::NewWindow
    } else {
        SettingsApply::None
    }
}

/// What a row shows under its label. While the window system cannot blur
/// (`BlurState::Unavailable`), the Window blur row says so, and names the
/// saved setting, instead of describing an effect the window will not show.
/// Search still matches the field's own description.
#[derive(Clone)]
pub(crate) struct RowContext {
    pub blur: BlurState,
    pub quick: Option<crate::quick_terminal::portal::Status>,
    pub gnome: bool,
    pub gpu_discovery_skipped: bool,
}
impl RowContext {
    pub(crate) fn unavailable(&self, field: &Field) -> bool {
        match field.key {
            "window-blur" => self.blur != BlurState::Available,
            "quick-terminal-hotkey" => self.quick.as_ref().is_some_and(|status| {
                !matches!(
                    status,
                    crate::quick_terminal::portal::Status::Registered { .. }
                )
            }),
            _ => false,
        }
    }
}

impl From<BlurState> for RowContext {
    fn from(blur: BlurState) -> Self {
        Self {
            blur,
            quick: None,
            gnome: false,
            gpu_discovery_skipped: false,
        }
    }
}

pub fn row_description(
    field: &Field,
    context: impl Into<RowContext>,
    cfg: &Config,
    tr: &Translator,
) -> String {
    let RowContext {
        blur,
        quick,
        gnome,
        gpu_discovery_skipped,
    } = context.into();
    if let Some(status) = &quick {
        match field.key {
            "quick-terminal-hotkey" => return status.note(tr, gnome),
            "quick-terminal-position" => return tr.text(Text::QuickPortalPosition).into(),
            "quick-terminal-animation" => return tr.text(Text::QuickPortalAnimation).into(),
            "quick-terminal-size" => return tr.text(Text::QuickPortalSize).into(),
            _ => {}
        }
    }
    match field.key {
        "gpu" if gpu_discovery_skipped => {
            tr.text(Text::SettingsNoteGpuDiscoverySkipped).to_string()
        }
        "window-blur" if blur == BlurState::Unavailable => {
            tr.settings_note_blur_unavailable(&read(cfg, field, tr))
        }
        _ => tr.text(description(field)).to_string(),
    }
}

/// What a row's control shows: its value, except that a Window blur switch
/// whose effect this session cannot show (or has not yet decided) says so
/// instead of On.
pub fn row_value(
    field: &Field,
    context: impl Into<RowContext>,
    cfg: &Config,
    tr: &Translator,
) -> String {
    let RowContext {
        blur,
        quick,
        gpu_discovery_skipped,
        ..
    } = context.into();
    if field.key == "quick-terminal-hotkey"
        && let Some(status) = quick
    {
        return status.value(cfg, tr);
    }
    if field.key == "gpu" && gpu_discovery_skipped && read_choice(cfg, "gpu") != "auto" {
        return gpu_pin_identity(cfg);
    }
    match (field.key, blur) {
        ("window-blur", BlurState::Unavailable) => {
            tr.text(Text::SettingsValueUnavailable).to_string()
        }
        ("window-blur", BlurState::Checking) => tr.text(Text::SettingsValueChecking).to_string(),
        _ => read(cfg, field, tr),
    }
}

/// Whether Reset covers `field` (`false` for the theme and GPU pin).
pub fn supports_reset(field: &Field) -> bool {
    default_value(field).is_some() || matches!(field.kind, FieldKind::Keybind { .. })
}

/// Whether Reset covers `field` (`None` where it does not: the theme, the
/// GPU pin, and a row that does not apply now), and if so whether it would
/// change anything.
pub fn reset_state(cfg: &Config, field: &Field) -> Option<bool> {
    if field_disabled(cfg, field.key) {
        return None;
    }
    supports_reset(field).then(|| !holds_default(cfg, field))
}

/// The value a row's Reset restores, as the row shows values.
pub fn default_display(field: &Field, tr: &Translator) -> Option<String> {
    supports_reset(field).then(|| match field.kind {
        FieldKind::Text { .. } => tr.text(Text::SettingsValueNone).to_string(),
        _ => read(&Config::default(), field, tr),
    })
}

/// What a pointer event on a row's Reset chip does. Only a primary click
/// resets; a secondary click or a wheel notch acts on the row as it would
/// anywhere else on it, so the chip never takes a step meant for the value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResetPointer {
    Reset,
    Row,
}

pub fn reset_pointer(is_click: bool, dir: i32) -> ResetPointer {
    if is_click && dir > 0 {
        ResetPointer::Reset
    } else {
        ResetPointer::Row
    }
}

/// Live navigation state while the settings overlay is open
/// (`WindowState::settings_nav`). Indices into `categories()`; values are
/// always read fresh from `Config`, so the overlay reflects external config
/// reloads too.
#[derive(Debug, Clone, Default)]
pub struct SettingsNav {
    pub category: usize,
    pub field: usize,
    /// `true` while the focused Keybind field is waiting for the
    /// user to press a chord to bind. The next non-modifier key press is
    /// captured as the new binding; Esc cancels.
    pub capturing: bool,
    /// This capture refused a key pressed without a modifier; the row says
    /// to add one until the capture ends.
    pub capture_refused: bool,
    pub(crate) query: crate::text_editor::TextEditor,
    pub search_focused: bool,
    /// Query kept in the editor while a category is open. An edit resumes filtering.
    pub(crate) paused_query: Option<String>,
    /// The row focused when the query was first typed. A search left from
    /// its field without moving into a result puts the focus back here.
    pub(crate) search_origin: Option<(usize, usize)>,
    /// Row count measured for the current page key. `0` before Settings
    /// has a layout.
    pub(crate) visible_rows: usize,
    /// Wheel scroll offset (`first_row`); `None` keeps `field` in view.
    pub(crate) scroll_offset: Option<usize>,
}

pub(crate) fn prepare_paging_overlay(
    overlay: &mut kettle_render::SettingsOverlay,
    movement: Option<crate::list_keys::ListMove>,
) {
    use crate::list_keys::ListMove;
    if matches!(movement, Some(ListMove::HalfDown | ListMove::HalfUp)) {
        // Measure the first page so group headings and footer notes near
        // the highlight cannot change the step between presses.
        overlay.focused_row = 0;
        overlay.scroll_offset = None;
        overlay.footer_note = None;
    }
}

/// Fold Spanish precomposed and decomposed accents without changing stored text.
fn search_fold(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .filter_map(|c| {
            Some(match c {
                'á' | 'à' | 'ä' | 'â' => 'a',
                'é' | 'è' | 'ë' | 'ê' => 'e',
                'í' | 'ì' | 'ï' | 'î' => 'i',
                'ó' | 'ò' | 'ö' | 'ô' => 'o',
                'ú' | 'ù' | 'ü' | 'û' => 'u',
                'ñ' => 'n',
                '\u{0300}'..='\u{036f}' => return None,
                c => c,
            })
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SearchRoute {
    Pass,
    Handled,
    Edit,
}

impl SettingsNav {
    /// Focus the row that edits config `key`, in its own category, with no
    /// search in the way. An unknown key leaves the navigation where it is.
    pub(crate) fn focus_key(&mut self, cats: &[Category], key: &str) -> bool {
        let Some((category, field)) = cats.iter().enumerate().find_map(|(category, cat)| {
            let field = cat.fields.iter().position(|field| field.key == key)?;
            Some((category, field))
        }) else {
            return false;
        };
        self.clear_query();
        self.search_focused = false;
        self.capturing = false;
        self.category = category;
        self.field = field;
        self.scroll_offset = None;
        true
    }

    pub(crate) fn apply_hit(
        &mut self,
        cats: &[Category],
        cfg: &Config,
        tr: &Translator,
        hit: kettle_render::SettingsHit,
    ) -> Option<(usize, usize)> {
        match hit {
            kettle_render::SettingsHit::Search => {
                self.focus_search();
                self.capturing = false;
            }
            kettle_render::SettingsHit::Category(index) if index < cats.len() => {
                self.clear_query();
                self.search_focused = false;
                self.category = index;
                self.field = nearest_enabled_field(cfg, &cats[index].fields, self.field, -1);
                self.capturing = false;
                self.scroll_offset = None;
            }
            kettle_render::SettingsHit::Field(index) | kettle_render::SettingsHit::Reset(index) => {
                return self.focus_result(cats, cfg, tr, index);
            }
            _ => {}
        }
        None
    }

    pub(crate) fn search_key(
        &mut self,
        cats: &[Category],
        cfg: &Config,
        tr: &Translator,
        key: &winit::keyboard::Key,
        mods: winit::keyboard::ModifiersState,
        macos: bool,
    ) -> SearchRoute {
        use winit::keyboard::{Key, NamedKey};
        if self.capturing {
            return SearchRoute::Pass;
        }
        let shortcut = if macos {
            mods.super_key()
        } else {
            mods.control_key()
        };
        let find = matches!(key, Key::Character(s) if s.eq_ignore_ascii_case("f"))
            && shortcut
            && !mods.alt_key()
            && !mods.shift_key()
            && if macos {
                !mods.control_key()
            } else {
                !mods.super_key()
            };
        let slash = cfg.vim_menu_nav
            && !self.search_focused
            && !mods.intersects(
                winit::keyboard::ModifiersState::CONTROL
                    | winit::keyboard::ModifiersState::ALT
                    | winit::keyboard::ModifiersState::SUPER,
            )
            && matches!(key, Key::Character(s) if s == "/");
        if find || slash {
            self.focus_search();
            return SearchRoute::Handled;
        }
        if matches!(key, Key::Named(NamedKey::Escape)) {
            if !self.query.is_empty() {
                self.query = Default::default();
                self.scroll_offset = None;
                self.reconcile(cats, cfg, tr);
                return SearchRoute::Handled;
            }
            return SearchRoute::Pass;
        }
        if self.search_focused
            && let Some(next) = category_page_direction(key, mods)
        {
            self.move_category(cats, cfg, next);
            self.search_origin = Some((self.category, self.field));
            self.paused_query = (!self.query.is_empty()).then(|| self.query.text().to_owned());
            return SearchRoute::Handled;
        }
        if self.search_focused {
            if matches!(key, Key::Named(NamedKey::Tab)) && mods.shift_key() {
                self.query = Default::default();
                self.paused_query = None;
                self.scroll_offset = None;
                self.reconcile(cats, cfg, tr);
                self.search_focused = false;
                return SearchRoute::Pass;
            }
            // Ctrl+J or Ctrl+N (`vim-menu-nav`) go down into the results as
            // the Down arrow does; the field keeps every letter.
            let down = crate::list_keys::text_list_move(key, mods, cfg.vim_menu_nav)
                == Some(crate::list_keys::ListMove::Next);
            if down
                || matches!(
                    key,
                    Key::Named(NamedKey::Enter | NamedKey::ArrowDown | NamedKey::Tab)
                )
            {
                self.paused_query = None;
                self.scroll_offset = None;
                self.reconcile(cats, cfg, tr);
                if !self.visible_fields_for(cats, cfg, tr).is_empty() {
                    self.search_focused = false;
                } else if matches!(key, Key::Named(NamedKey::Tab)) {
                    // No result to move into: Tab leaves the search for the
                    // next category after the row the search began on.
                    self.query = Default::default();
                    self.scroll_offset = None;
                    self.reconcile(cats, cfg, tr);
                    self.search_focused = false;
                    return SearchRoute::Pass;
                }
                return SearchRoute::Handled;
            }
            return SearchRoute::Edit;
        }
        if self.filter_query().is_empty() {
            return SearchRoute::Pass;
        }
        let count = self.visible_fields_for(cats, cfg, tr).len();
        if count == 0 {
            return if matches!(key, Key::Named(NamedKey::Tab)) {
                SearchRoute::Pass
            } else {
                SearchRoute::Handled
            };
        }
        let (page, half) = self.page_steps(count);
        let (page, half) = (page as isize, half as isize);
        // Arrows wrap; page moves and jumps stop at the first and last
        // results, as they do on a category's rows. Ctrl+Page Down and
        // Ctrl+Page Up switch category, leaving the search.
        if mods.control_key() && matches!(key, Key::Named(NamedKey::PageDown | NamedKey::PageUp)) {
            return SearchRoute::Pass;
        }
        use crate::list_keys::ListMove;
        let (delta, wrap) = match crate::list_keys::list_move(key, mods, cfg.vim_menu_nav) {
            Some(ListMove::Next) => (1, true),
            Some(ListMove::Previous) => (-1, true),
            Some(ListMove::PageDown) => (page, false),
            Some(ListMove::PageUp) => (-page, false),
            Some(ListMove::Last) => (isize::MAX, false),
            Some(ListMove::First) => (isize::MIN, false),
            Some(ListMove::HalfDown) => (half, false),
            Some(ListMove::HalfUp) => (-half, false),
            None => return SearchRoute::Pass,
        };
        if wrap {
            self.move_result(cats, cfg, tr, delta);
        } else {
            self.page_result(cats, cfg, tr, delta);
        }
        SearchRoute::Handled
    }

    pub(crate) fn filter_query(&self) -> &str {
        let query = self.query.text();
        if self.paused_query.as_deref() == Some(query) {
            ""
        } else {
            query
        }
    }

    /// Test convenience wrapper over [`Self::visible_fields_for`] using default config.
    #[cfg(test)]
    pub fn visible_fields(&self, cats: &[Category], tr: &Translator) -> Vec<(usize, usize)> {
        self.visible_fields_for(cats, &Config::default(), tr)
    }

    /// Stable catalogue identities, grouped in catalogue order during search,
    /// including matching bound chords and `"Unbound"` states against `cfg`.
    pub fn visible_fields_for(
        &self,
        cats: &[Category],
        cfg: &Config,
        tr: &Translator,
    ) -> Vec<(usize, usize)> {
        let query = search_fold(self.filter_query());
        cats.iter()
            .enumerate()
            .flat_map(|(cat, category)| {
                let query = &query;
                category
                    .fields
                    .iter()
                    .enumerate()
                    .filter_map(move |(field, value)| {
                        let matched = if query.is_empty() {
                            cat == self.category
                        } else {
                            let base = [
                                tr.text(value.label),
                                tr.text(description(value)),
                                value.key,
                                if value.key == "gpu" {
                                    "gpu-device-id gpu-vendor-id gpu-name"
                                } else {
                                    ""
                                },
                            ]
                            .iter()
                            .any(|text| search_fold(text).contains(query));
                            base || (is_keybind(value)
                                && (search_fold(&read(cfg, value, tr)).contains(query)
                                    || match &value.kind {
                                        FieldKind::Keybind { action } => {
                                            kettle_config::Action::from_name(action).is_some_and(
                                                |act| {
                                                    cfg.keybinds.iter().any(|(trig, bound)| {
                                                        *bound == act
                                                            && (search_fold(&trig.label())
                                                                .contains(query)
                                                                || search_fold(&trig.ui_label(
                                                                    cfg!(target_os = "macos"),
                                                                ))
                                                                .contains(query))
                                                    })
                                                },
                                            )
                                        }
                                        _ => false,
                                    }))
                        };
                        matched.then_some((cat, field))
                    })
            })
            .collect()
    }

    pub fn reconcile(&mut self, cats: &[Category], cfg: &Config, tr: &Translator) {
        if self.paused_query.as_deref() != Some(self.query.text()) {
            self.paused_query = None;
        }
        let before = (self.category, self.field);
        if self.query.is_empty() {
            // Cleared from its field, the search chose nothing: the focus
            // goes back to where it began, not to a match of a query
            // typed on the way.
            if let Some((category, field)) = self.search_origin.take()
                && self.search_focused
                && cats
                    .get(category)
                    .is_some_and(|cat| field < cat.fields.len())
            {
                (self.category, self.field) = (category, field);
            }
        } else if self.search_origin.is_none() {
            self.search_origin = Some((self.category, self.field));
        }
        let fields = self.visible_fields_for(cats, cfg, tr);
        if !fields.contains(&(self.category, self.field))
            && let Some(&(category, field)) = fields
                .iter()
                .find(|&&(c, f)| !field_disabled(cfg, cats[c].fields[f].key))
                .or(fields.first())
        {
            self.category = category;
            self.field = field;
        }
        if (self.category, self.field) != before || !fields.contains(&(self.category, self.field)) {
            self.capturing = false;
            self.capture_refused = false;
            self.scroll_offset = None;
        }
    }

    pub(crate) fn focused_result<'a>(
        &self,
        cats: &'a [Category],
        fields: &[(usize, usize)],
    ) -> Option<(usize, &'a Field)> {
        let index = fields
            .iter()
            .position(|&identity| identity == (self.category, self.field))?;
        Some((index, &cats[self.category].fields[self.field]))
    }

    /// Pointer row indices always refer to the visible projection, including search.
    pub fn focus_result(
        &mut self,
        cats: &[Category],
        cfg: &Config,
        tr: &Translator,
        index: usize,
    ) -> Option<(usize, usize)> {
        let (category, field) = *self.visible_fields_for(cats, cfg, tr).get(index)?;
        if field_disabled(cfg, cats[category].fields[field].key) {
            return None;
        }
        self.category = category;
        self.field = field;
        self.capturing = false;
        self.search_focused = false;
        Some((category, field))
    }

    pub fn move_result(&mut self, cats: &[Category], cfg: &Config, tr: &Translator, delta: isize) {
        let fields: Vec<_> = self
            .visible_fields_for(cats, cfg, tr)
            .into_iter()
            .filter(|&(c, f)| !field_disabled(cfg, cats[c].fields[f].key))
            .collect();
        if fields.is_empty() {
            return;
        }
        let current = fields
            .iter()
            .position(|pair| *pair == (self.category, self.field))
            .unwrap_or(0);
        let next = (current as isize + delta).rem_euclid(fields.len() as isize) as usize;
        (self.category, self.field) = fields[next];
        self.scroll_offset = None;
    }

    /// Move `delta` results in painted order, as the page in view counts
    /// them, stopping at the first and the last and landing on a result
    /// that applies (see [`page_target`]).
    pub fn page_result(&mut self, cats: &[Category], cfg: &Config, tr: &Translator, delta: isize) {
        let fields = self.visible_fields_for(cats, cfg, tr);
        let applies: Vec<bool> = fields
            .iter()
            .map(|&(c, f)| !field_disabled(cfg, cats[c].fields[f].key))
            .collect();
        let Some(current) = fields
            .iter()
            .position(|pair| *pair == (self.category, self.field))
            .or_else(|| applies.iter().position(|&applies| applies))
        else {
            return;
        };
        let next = page_target(&applies, current, delta);
        if applies[next] {
            (self.category, self.field) = fields[next];
            self.scroll_offset = None;
        }
    }

    /// Move the focused row within its category.
    pub(crate) fn move_focus(&mut self, cats: &[Category], cfg: &Config, to: RowMove) {
        let Some(fields) = cats.get(self.category).map(|cat| &cat.fields[..]) else {
            return;
        };
        let count = fields.len();
        if count == 0 {
            return;
        }
        let field = self.field.min(count - 1);
        let (page_rows, half) = self.page_steps(count);
        let applies: Vec<bool> = fields.iter().map(|f| !field_disabled(cfg, f.key)).collect();
        let page = |delta: usize, down: bool| {
            let delta = delta as isize;
            page_target(&applies, field, if down { delta } else { -delta })
        };
        self.field = match to {
            RowMove::Next => next_enabled_field(cfg, fields, field, 1),
            RowMove::Previous => next_enabled_field(cfg, fields, field, -1),
            // Jumps land on the nearest row that applies, back toward the
            // row they start from, as ↑/↓ skip the others.
            RowMove::First => nearest_enabled_field(cfg, fields, 0, 1),
            RowMove::Last => nearest_enabled_field(cfg, fields, count - 1, -1),
            RowMove::PageDown => page(page_rows, true),
            RowMove::PageUp => page(page_rows, false),
            RowMove::HalfDown => page(half, true),
            RowMove::HalfUp => page(half, false),
        };
        self.scroll_offset = None;
    }

    /// The rows Page Up/Page Down move through `count` rows or results: a
    /// page as the panel shows it, less one row kept for context, as list
    /// views move; and the half page vim's Ctrl+D/Ctrl+U move, measured
    /// from the top without footer notes. Before the panel has a layout,
    /// half the list for both.
    fn page_steps(&self, count: usize) -> (usize, usize) {
        match self.visible_rows {
            0 => {
                let half = (count / 2).max(1);
                (half, half)
            }
            rows => crate::list_keys::page_rows(rows),
        }
    }

    /// Focus the search field. Gaining focus, it notes the row focused now,
    /// a result chosen earlier included, as the one a search cleared from
    /// the field goes back to.
    pub(crate) fn focus_search(&mut self) {
        if !self.search_focused {
            self.search_origin = Some((self.category, self.field));
        }
        self.search_focused = true;
    }

    /// Drop the query, and the row the search began on with it.
    pub(crate) fn clear_query(&mut self) {
        self.query = Default::default();
        self.paused_query = None;
        self.search_origin = None;
        self.scroll_offset = None;
    }

    /// Open the next (or previous) category on its first row, leaving any
    /// search.
    pub(crate) fn switch_category(&mut self, cats: &[Category], cfg: &Config, next: bool) {
        if cats.is_empty() {
            return;
        }
        self.clear_query();
        self.move_category(cats, cfg, next);
    }

    fn move_category(&mut self, cats: &[Category], cfg: &Config, next: bool) {
        if cats.is_empty() {
            return;
        }
        self.category = crate::list_keys::wrap_step(self.category, cats.len(), next);
        self.field = nearest_enabled_field(cfg, &cats[self.category].fields, 0, 1);
        self.scroll_offset = None;
    }
}

/// Where a row key moves the focused Settings row: the move every Kettle
/// list shares.
pub(crate) use crate::list_keys::ListMove as RowMove;

/// A value key on the focused Settings row: ←/→ (and vim `h`/`l`), or
/// Space/Enter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ValueKey {
    /// `-1` for ←, `+1` for →; with Shift, a number takes
    /// [`COARSE_STEPS`] steps at once.
    Step {
        dir: i32,
        coarse: bool,
    },
    Activate,
}

/// How many of its steps a number takes for Shift+←/→.
pub(crate) const COARSE_STEPS: i32 = 10;

/// What a key does on Settings' rows once chord capture and search have
/// passed it on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RowCommand {
    Close,
    Move(RowMove),
    /// `true` for the next category.
    Category(bool),
    Value(ValueKey),
    /// An ASCII digit typed on a numeric row to start inline editing directly.
    TypeDigit(char),
    Reset,
}

fn category_page_direction(
    key: &winit::keyboard::Key,
    mods: winit::keyboard::ModifiersState,
) -> Option<bool> {
    use winit::keyboard::{Key, ModifiersState, NamedKey};
    if mods != ModifiersState::CONTROL {
        return None;
    }
    match key {
        Key::Named(NamedKey::PageDown) => Some(true),
        Key::Named(NamedKey::PageUp) => Some(false),
        _ => None,
    }
}

/// The row command for `key`. The rows move as every Kettle list does
/// ([`crate::list_keys::list_move`]). Tab and Shift+Tab, or Ctrl+Page Down
/// and Ctrl+Page Up as in a tabbed dialog, switch category. With `vim`
/// (`vim-menu-nav`), `h`/`l` change the value and `q` closes.
pub(crate) fn row_command(
    key: &winit::keyboard::Key,
    mods: winit::keyboard::ModifiersState,
    vim: bool,
) -> Option<RowCommand> {
    use winit::keyboard::{Key, NamedKey};
    if let Some(next) = category_page_direction(key, mods) {
        return Some(RowCommand::Category(next));
    }
    if let Some(to) = crate::list_keys::list_move(key, mods, vim) {
        return Some(RowCommand::Move(to));
    }
    if crate::list_keys::vim_quit(key, mods, vim) {
        return Some(RowCommand::Close);
    }
    Some(match key {
        Key::Named(NamedKey::Escape) => RowCommand::Close,
        Key::Named(NamedKey::Tab) => RowCommand::Category(!mods.shift_key()),
        Key::Named(NamedKey::Space | NamedKey::Enter) => RowCommand::Value(ValueKey::Activate),
        Key::Named(NamedKey::ArrowRight) => RowCommand::Value(ValueKey::Step {
            dir: 1,
            coarse: mods.shift_key(),
        }),
        Key::Named(NamedKey::ArrowLeft) => RowCommand::Value(ValueKey::Step {
            dir: -1,
            coarse: mods.shift_key(),
        }),
        Key::Named(NamedKey::Delete | NamedKey::Backspace) => RowCommand::Reset,
        // Typing an ASCII digit on a focused number row opens inline numeric edit.
        Key::Character(text)
            if !mods.alt_key()
                && !mods.super_key()
                && !mods.control_key()
                && text.len() == 1
                && text.as_bytes()[0].is_ascii_digit() =>
        {
            RowCommand::TypeDigit(text.as_bytes()[0] as char)
        }
        // Case-fold so CapsLock can't kill the nav layer.
        Key::Character(text)
            if vim && !mods.alt_key() && !mods.super_key() && !mods.control_key() =>
        {
            match text.to_ascii_lowercase().as_str() {
                "h" => RowCommand::Value(ValueKey::Step {
                    dir: -1,
                    coarse: mods.shift_key(),
                }),
                "l" => RowCommand::Value(ValueKey::Step {
                    dir: 1,
                    coarse: mods.shift_key(),
                }),
                _ => return None,
            }
        }
        _ => return None,
    })
}

/// The direction `settings_adjust` takes for a value key on `field`: the
/// number of steps for a number, which Shift multiplies. `None` where the
/// key leaves the row as it is.
pub(crate) fn value_key_dir(cfg: &Config, field: &Field, key: ValueKey) -> Option<i32> {
    match (&field.kind, key) {
        // ← turns a switch off and → turns it on, the way its knob moves.
        (FieldKind::Toggle, ValueKey::Step { dir, .. }) => {
            (read_bool(cfg, field.key) != (dir > 0)).then_some(dir.signum())
        }
        // Space and Enter open inline numeric editing with the current value
        // highlighted; arrows still step by one (or ten with Shift).
        (FieldKind::Number { .. }, ValueKey::Activate) => Some(0),
        (FieldKind::Number { .. }, ValueKey::Step { dir, coarse: true }) => {
            Some(dir * COARSE_STEPS)
        }
        (_, ValueKey::Step { dir, .. }) => Some(dir),
        (_, ValueKey::Activate) => Some(0),
    }
}

/// State for the inline editor opened by a [`FieldKind::Text`] or
/// [`FieldKind::Number`] row. `key` is the config key to persist on submit;
/// `buf` is the shared grapheme-aware editor. Enter persists + reloads, Esc cancels.
#[derive(Debug, Clone)]
pub struct SettingsTextEdit {
    pub key: &'static str,
    pub(crate) dirty: bool,
    pub(crate) buf: crate::text_editor::TextEditor,
}

impl SettingsTextEdit {
    pub(crate) fn push_text(&mut self, text: &str) {
        self.dirty |= crate::modal_input::push_text(&mut self.buf, text);
    }
}

fn toggle(label: Text, key: &'static str) -> Field {
    Field {
        label,
        key,
        kind: FieldKind::Toggle,
    }
}

fn choice(
    label: Text,
    key: &'static str,
    values: &'static [&'static str],
    labels: &'static [Label],
) -> Field {
    Field {
        label,
        key,
        kind: FieldKind::Choice {
            values,
            labels: Some(labels),
        },
    }
}

/// A runtime-options Choice (see [`FieldKind::ChoiceOwned`]).
fn choice_owned(label: Text, key: &'static str, values: Vec<String>, labels: Vec<Label>) -> Field {
    Field {
        label,
        key,
        kind: FieldKind::ChoiceOwned { values, labels },
    }
}

fn number(
    label: Text,
    key: &'static str,
    min: i64,
    max: i64,
    step: i64,
    suffix: &'static str,
) -> Field {
    Field {
        label,
        key,
        kind: FieldKind::Number {
            min,
            max,
            step,
            suffix,
        },
    }
}

/// A rebindable-keybinding field. `action` is the canonical action
/// token; `label` is the human row label.
fn keybind(label: Text, action: &'static str) -> Field {
    Field {
        label,
        key: action,
        kind: FieldKind::Keybind { action },
    }
}

/// A free-text field (the in-settings image-path entry).
fn text(label: Text, key: &'static str, placeholder: Text) -> Field {
    Field {
        label,
        key,
        kind: FieldKind::Text { placeholder },
    }
}

fn grouped(name: Text, sections: Vec<(Text, Vec<Field>)>) -> Category {
    let mut category = Category {
        name,
        fields: Vec::new(),
        groups: Vec::new(),
    };
    for (heading, fields) in sections {
        category.groups.push((heading, category.fields.len()));
        category.fields.extend(fields);
    }
    category
}

/// The curated catalogue. Covers the settings a typical user actually reaches
/// for; the long tail lives in the config file (right-click Preferences >
/// Advanced...).
///
/// `gpus` are the GPUs detected on this machine as `(token, label)` pairs (the
/// token is what [`read_choice`] round-trips for the `gpu` key — `"auto"` or
/// `"<vendor-hex>:<device-hex>:<name>"`). They populate the Graphics category's
/// device picker; pass `&[]` (e.g. in tests) for just the "Automatic" option.
/// `fonts` are the Font family row's options, from [`font_choices`].
pub fn categories(gpus: &[(String, String)], fonts: &[String]) -> Vec<Category> {
    use Text as T;
    // GPU device options: Automatic first, then each detected GPU by name.
    let mut gpu_values = vec!["auto".to_string()];
    let mut gpu_labels = vec![Label::Text(T::SettingsValueAutomatic)];
    for (val, label) in gpus {
        gpu_values.push(val.clone());
        gpu_labels.push(Label::Name(Cow::Owned(label.clone())));
    }
    vec![
        grouped(
            T::SettingsCategoryAppearance,
            vec![
                (
                    T::SettingsGroupColorsText,
                    vec![
                        // The most popular themes as a cyclable list of
                        // options; ←/→ live-previews each (the settings handler persists
                        // + reloads on every step, so the theme applies instantly). The
                        // full 500+ bundle stays reachable via the right-click Theme
                        // submenu / NextTheme / the `theme =` config line. Theme names
                        // are proper names, shown verbatim.
                        choice(
                            T::SettingsFieldAppearance,
                            "theme-mode",
                            &["auto", "light", "dark", "explicit"],
                            &[
                                Label::Text(T::SettingsValueFollowSystem),
                                Label::Text(T::SettingsValueLightAppearance),
                                Label::Text(T::SettingsValueDarkAppearance),
                                Label::Text(T::SettingsValueFixedTheme),
                            ],
                        ),
                        Field {
                            label: T::SettingsFieldTheme,
                            key: "theme",
                            kind: FieldKind::Choice {
                                values: kettle_config::Theme::POPULAR,
                                labels: None,
                            },
                        },
                        // The theme picker's Contrast button steps the same values.
                        choice(
                            T::SettingsFieldMinimumContrast,
                            "minimum-contrast",
                            &["0", "3", "4.5", "7"],
                            &[
                                Label::Text(T::SettingsValueOff),
                                Label::Name(Cow::Borrowed("3")),
                                Label::Name(Cow::Borrowed("4.5")),
                                Label::Name(Cow::Borrowed("7")),
                            ],
                        ),
                        choice_owned(
                            T::SettingsFieldFontFamily,
                            "font-family",
                            fonts.to_vec(),
                            fonts
                                .iter()
                                .map(|family| Label::Name(Cow::Owned(family.clone())))
                                .collect(),
                        ),
                        number(T::SettingsFieldFontSize, "font-size", 6, 72, 1, "px"),
                    ],
                ),
                (
                    T::SettingsGroupWindow,
                    vec![
                        number(
                            T::SettingsFieldBackgroundOpacity,
                            "background-opacity",
                            20,
                            100,
                            1,
                            "%",
                        ),
                        toggle(T::SettingsFieldWindowBlur, "window-blur"),
                        number(
                            T::SettingsFieldWindowPadding,
                            "window-padding-x",
                            0,
                            40,
                            2,
                            "px",
                        ),
                        toggle(T::SettingsFieldShowTitlebar, "show-titlebar"),
                    ],
                ),
                (
                    T::SettingsGroupCursor,
                    vec![
                        choice(
                            // Use the canonical `cursor-style`
                            // key (CONFIG.md's authoritative spelling) rather than the
                            // `cursor-shape` back-compat alias, so the overlay persists
                            // the canonical line and SETTINGS.md ↔ CONFIG.md ↔ catalogue
                            // agree. Persist `beam`, the legacy alias for `bar`, while
                            // the display label is `Bar`.
                            T::SettingsFieldCursorShape,
                            "cursor-style",
                            &["block", "beam", "underline"],
                            &[
                                Label::Text(T::SettingsValueBlock),
                                Label::Text(T::SettingsValueBar),
                                Label::Text(T::SettingsValueUnderline),
                            ],
                        ),
                        choice(
                            T::SettingsFieldCursorUnfocusedStyle,
                            "cursor-unfocused-style",
                            &["hollow", "hidden", "unchanged"],
                            &[
                                Label::Text(T::SettingsValueHollowCursor),
                                Label::Text(T::SettingsValueHiddenCursor),
                                Label::Text(T::SettingsValueUnchangedCursor),
                            ],
                        ),
                        toggle(T::SettingsFieldCursorBlink, "cursor-blink"),
                        // Seconds without typing before the blink rests on a visible
                        // cursor; 0 blinks indefinitely.
                        number(
                            T::SettingsFieldCursorBlinkTimeout,
                            "cursor-blink-timeout",
                            0,
                            3600,
                            5,
                            "s",
                        ),
                    ],
                ),
            ],
        ),
        Category {
            groups: Vec::new(),
            name: T::SettingsCategoryTextRendering,
            fields: vec![
                toggle(T::SettingsFieldGraphemeClustering, "grapheme-clustering"),
                toggle(T::SettingsFieldBuiltinBoxDrawing, "builtin-box-drawing"),
            ],
        },
        // The Background page. `starfield` is a zero-config animated
        // background; `image` takes a file path (edited inline here).
        // Sub-options below the type are dimmed and skipped when they don't
        // apply to the selected type (see `field_disabled`).
        Category {
            groups: Vec::new(),
            name: T::SettingsCategoryBackground,
            fields: vec![
                choice(
                    T::SettingsFieldBackgroundType,
                    "background-type",
                    &["solid", "image", "starfield", "transparent"],
                    &[
                        Label::Text(T::SettingsValueSolidColor),
                        Label::Text(T::SettingsValueImage),
                        Label::Text(T::SettingsValueStarfield),
                        Label::Text(T::SettingsValueTransparent),
                    ],
                ),
                text(
                    T::SettingsFieldBackgroundImage,
                    "background-image",
                    T::SettingsValueImagePlaceholder,
                ),
                choice(
                    // `always` is listed first because it is the default.
                    T::SettingsFieldBackgroundAnimation,
                    "background-animation",
                    &["always", "when-focused", "off"],
                    &[
                        Label::Text(T::SettingsValueAlways),
                        Label::Text(T::SettingsValueWhenFocused),
                        Label::Text(T::SettingsValueOff),
                    ],
                ),
                choice(
                    T::SettingsFieldChromeBackground,
                    "chrome-background",
                    &["theme", "auto", "black", "white"],
                    &[
                        Label::Text(T::SettingsValueTheme),
                        Label::Text(T::SettingsValueAutomaticFromWallpaper),
                        Label::Text(T::SettingsValueBlack),
                        Label::Text(T::SettingsValueWhite),
                    ],
                ),
            ],
        },
        grouped(
            T::SettingsCategoryBehavior,
            vec![
                (
                    T::SettingsGroupGeneral,
                    vec![
                        choice(
                            T::SettingsFieldLanguage,
                            "language",
                            &["auto", "en", "es"],
                            LANGUAGE_LABELS,
                        ),
                        choice(
                            T::SettingsFieldBell,
                            "bell",
                            &["off", "visual", "attention", "both"],
                            &[
                                Label::Text(T::SettingsValueOff),
                                Label::Text(T::SettingsValueVisualFlash),
                                Label::Text(T::SettingsValueAttention),
                                Label::Text(T::SettingsValueVisualFlashAndAttention),
                            ],
                        ),
                        choice(
                            T::SettingsFieldCompletionOverlay,
                            "completion-overlay",
                            &["auto", "off"],
                            &[
                                Label::Text(T::SettingsValueAutomatic),
                                Label::Text(T::SettingsValueOff),
                            ],
                        ),
                        choice(
                            T::SettingsFieldUpdatePolicy,
                            "update-policy",
                            &["off", "notify", "auto"],
                            &[
                                Label::Text(T::SettingsValueOff),
                                Label::Text(T::SettingsValueNotify),
                                Label::Text(T::SettingsValueInstallAutomatically),
                            ],
                        ),
                        number(
                            T::SettingsFieldUpdateCheckInterval,
                            "update-check-interval-hours",
                            1,
                            720,
                            1,
                            "h",
                        ),
                        choice(
                            T::SettingsFieldAskBeforeClosing,
                            "ask-before-closing",
                            &[
                                "busy",
                                "busy-or-multiple",
                                "multiple-terminals",
                                "always",
                                "never",
                            ],
                            &[
                                Label::Text(T::SettingsValueWhenRunning),
                                Label::Text(T::SettingsValueRunningOrMultiple),
                                Label::Text(T::SettingsValueMultipleTerminals),
                                Label::Text(T::SettingsValueAlways),
                                Label::Text(T::SettingsValueNever),
                            ],
                        ),
                    ],
                ),
                (
                    T::SettingsGroupMouseKeyboard,
                    vec![
                        choice(
                            T::SettingsFieldFocus,
                            "focus",
                            &["click", "sloppy", "system"],
                            &[
                                Label::Text(T::SettingsValueClickToFocus),
                                Label::Text(T::SettingsValueFollowsMouse),
                                Label::Text(T::SettingsValueSystemDefault),
                            ],
                        ),
                        toggle(
                            T::SettingsFieldMouseHideWhileTyping,
                            "mouse-hide-while-typing",
                        ),
                        // hjkl navigation in menus/overlays (default ON).
                        toggle(T::SettingsFieldVimMenuNav, "vim-menu-nav"),
                    ],
                ),
                (
                    T::SettingsGroupScrolling,
                    vec![
                        choice(
                            T::SettingsFieldScrollbar,
                            "scrollbar",
                            &["never", "auto", "always"],
                            &[
                                Label::Text(T::SettingsValueHidden),
                                Label::Text(T::SettingsValueAutomatic),
                                Label::Text(T::SettingsValueAlways),
                            ],
                        ),
                        // Width of the pronounced overlay scrollbar.
                        number(
                            T::SettingsFieldScrollbarWidth,
                            "scrollbar-width",
                            2,
                            40,
                            2,
                            "px",
                        ),
                        number(
                            T::SettingsFieldScrollbackLines,
                            "scrollback",
                            0,
                            100_000,
                            1_000,
                            "",
                        ),
                        number(
                            T::SettingsFieldScrollbackMemory,
                            "scrollback-bytes",
                            0,
                            1024,
                            10,
                            "MB",
                        ),
                    ],
                ),
                (
                    T::SettingsGroupClipboard,
                    vec![
                        toggle(T::SettingsFieldCopyOnSelect, "copy-on-select"),
                        toggle(T::SettingsFieldCopyTrimWhitespace, "copy-trim-whitespace"),
                        // When a text paste asks first. The Confirm paste dialog
                        // links here.
                        choice(
                            T::SettingsFieldPasteProtection,
                            "paste-protection",
                            &["auto", "always", "off"],
                            &[
                                Label::Text(T::SettingsValueAutomatic),
                                Label::Text(T::SettingsValueAlways),
                                Label::Text(T::SettingsValueOff),
                            ],
                        ),
                        // What OSC 52 lets a program in a pane do with the clipboard.
                        choice(
                            T::SettingsFieldOsc52,
                            "osc52",
                            &["off", "copy", "paste", "both"],
                            &[
                                Label::Text(T::SettingsValueOff),
                                Label::Text(T::SettingsValueCopyOnly),
                                Label::Text(T::SettingsValueReadOnly),
                                Label::Text(T::SettingsValueCopyAndRead),
                            ],
                        ),
                    ],
                ),
            ],
        ),
        Category {
            groups: Vec::new(),
            name: T::SettingsCategorySearch,
            fields: vec![
                toggle(T::SettingsFieldSearchWrap, "search-wrap"),
                choice(
                    T::SettingsFieldSearchCase,
                    "search-case-sensitive",
                    &["smart", "always", "never"],
                    &[
                        Label::Text(T::SettingsValueSmart),
                        Label::Text(T::SettingsValueMatchCase),
                        Label::Text(T::SettingsValueIgnoreCase),
                    ],
                ),
                toggle(T::SettingsFieldInvertSearch, "invert-search"),
            ],
        },
        // `tab-bar-position` offers only top/bottom; left/right (vertical bars)
        // stay config-only, as docs/SETTINGS.md says.
        Category {
            groups: Vec::new(),
            name: T::SettingsCategoryTabs,
            fields: vec![
                choice(
                    T::SettingsFieldTabBar,
                    "tab-bar",
                    &["off", "auto", "always"],
                    &[
                        Label::Text(T::SettingsValueHidden),
                        Label::Text(T::SettingsValueAutomaticMultipleTabs),
                        Label::Text(T::SettingsValueAlways),
                    ],
                ),
                choice(
                    T::SettingsFieldTabBarPosition,
                    "tab-bar-position",
                    &["top", "bottom"],
                    &[
                        Label::Text(T::SettingsValueTop),
                        Label::Text(T::SettingsValueBottom),
                    ],
                ),
                number(
                    T::SettingsFieldTabMinWidth,
                    "tab-min-width",
                    40,
                    600,
                    10,
                    "px",
                ),
                toggle(T::SettingsFieldScrollTabbar, "scroll-tabbar"),
                toggle(T::SettingsFieldCloseButtonOnTab, "close-button-on-tab"),
                toggle(T::SettingsFieldDetachableTabs, "detachable-tabs"),
            ],
        },
        Category {
            groups: Vec::new(),
            name: T::SettingsCategoryGraphics,
            fields: vec![
                // CPU or GPU drawing (`renderer`): the CPU on Linux by
                // default. Applies on restart, like the GPU rows below.
                choice(
                    T::SettingsFieldRenderer,
                    "renderer",
                    &["auto", "cpu", "gpu"],
                    RENDERER_LABELS,
                ),
                // Tier A: the power-preference policy (integrated vs discrete).
                // Applies on restart — the renderer/device graph can't hot-swap.
                choice(
                    T::SettingsFieldGpuPowerPreference,
                    "gpu-power-preference",
                    &["auto", "low", "high"],
                    &[
                        Label::Text(T::SettingsValueAutomatic),
                        Label::Text(T::SettingsValueLowPower),
                        Label::Text(T::SettingsValueHighPerformance),
                    ],
                ),
                // Tier B: pin a specific detected GPU (or Automatic).
                choice_owned(T::SettingsFieldGpuDevice, "gpu", gpu_values, gpu_labels),
                // Advanced: backend + software fallback.
                choice(
                    T::SettingsFieldGpuBackend,
                    "gpu-backend",
                    &["auto", "dx12", "vulkan", "metal", "gl"],
                    GPU_BACKEND_LABELS,
                ),
                toggle(T::SettingsFieldGpuForceSoftware, "gpu-force-software"),
            ],
        },
        Category {
            groups: Vec::new(),
            name: T::SettingsCategoryAgents,
            // Display only. Agent control (`agent-server`) stays config-only:
            // it grants reading and typing, and applies at launch.
            fields: vec![
                toggle(T::SettingsFieldAgentPreviews, "agent-display"),
                toggle(
                    T::SettingsFieldAgentPreviewsClaudeCode,
                    "agent-display-claude-code",
                ),
                toggle(T::SettingsFieldAgentPreviewsCodex, "agent-display-codex"),
                toggle(T::SettingsFieldAgentPreviewsAgy, "agent-display-agy"),
                choice(
                    T::SettingsFieldAddKettleToPath,
                    "add-kettle-to-path",
                    &["auto", "off"],
                    &[
                        Label::Text(T::SettingsValueAutomatic),
                        Label::Text(T::SettingsValueOff),
                    ],
                ),
            ],
        },
        grouped(
            T::SettingsCategoryKeybinds,
            vec![
                (
                    T::SettingsGroupPanes,
                    vec![
                        keybind(T::SettingsKeybindSplitRight, "split_right"),
                        keybind(T::SettingsKeybindSplitDown, "split_down"),
                        keybind(T::SettingsKeybindClosePane, "close_pane"),
                        keybind(T::SettingsKeybindToggleZoom, "toggle_zoom"),
                        keybind(T::SettingsKeybindFocusLeft, "goto_split:left"),
                        keybind(T::SettingsKeybindFocusRight, "goto_split:right"),
                        keybind(T::SettingsKeybindFocusUp, "goto_split:up"),
                        keybind(T::SettingsKeybindFocusDown, "goto_split:down"),
                        keybind(T::SettingsKeybindEqualizeSplits, "equalize_splits"),
                    ],
                ),
                (
                    T::SettingsGroupTabs,
                    vec![
                        keybind(T::SettingsKeybindNewTab, "new_tab"),
                        keybind(T::SettingsKeybindCloseTab, "close_tab"),
                        keybind(T::SettingsKeybindNextTab, "next_tab"),
                        keybind(T::SettingsKeybindPreviousTab, "previous_tab"),
                        keybind(T::SettingsKeybindNewWindow, "new_window"),
                        keybind(T::SettingsKeybindCloseWindow, "close_window"),
                    ],
                ),
                (
                    T::SettingsGroupTools,
                    vec![
                        keybind(T::SettingsKeybindStartSearch, "start_search"),
                        keybind(T::SettingsKeybindCommandPalette, "command_palette"),
                        keybind(T::SettingsKeybindOpenSettings, "open_settings"),
                        keybind(T::SettingsKeybindOpenThemePicker, "open_theme_picker"),
                        keybind(T::SettingsKeybindNewSsh, "new_ssh"),
                        keybind(T::SettingsKeybindHintMode, "hint_mode"),
                        keybind(T::SettingsKeybindToggleViMode, "toggle_vi_mode"),
                        keybind(T::SettingsKeybindReloadConfig, "reload_config"),
                    ],
                ),
                (
                    T::SettingsGroupScrolling,
                    vec![
                        keybind(T::SettingsKeybindJumpPrevPrompt, "jump_to_prompt_prev"),
                        keybind(T::SettingsKeybindJumpNextPrompt, "jump_to_prompt_next"),
                        keybind(T::SettingsKeybindClearScrollback, "clear_scrollback"),
                    ],
                ),
                (
                    T::SettingsGroupTextSize,
                    vec![
                        keybind(T::SettingsKeybindIncreaseFontSize, "increase_font_size"),
                        keybind(T::SettingsKeybindDecreaseFontSize, "decrease_font_size"),
                        keybind(T::SettingsKeybindResetFontSize, "reset_font_size"),
                    ],
                ),
                (
                    T::SettingsGroupClipboard,
                    vec![
                        keybind(T::SettingsKeybindCopy, "copy"),
                        keybind(T::SettingsKeybindPaste, "paste"),
                        keybind(T::SettingsKeybindSelectAll, "select_all"),
                    ],
                ),
            ],
        ),
        Category {
            groups: Vec::new(),
            name: T::SettingsCategorySessions,
            fields: vec![
                choice(
                    T::SettingsFieldRestoreSession,
                    "restore-session",
                    &["auto", "true", "false"],
                    &[
                        Label::Text(T::SettingsValueAutomatic),
                        Label::Text(T::SettingsValueOn),
                        Label::Text(T::SettingsValueOff),
                    ],
                ),
                number(
                    T::SettingsFieldRestoreScrollbackLines,
                    "restore-scrollback-lines",
                    0,
                    10_000,
                    100,
                    "",
                ),
                toggle(
                    T::SettingsFieldRestoreScrollbackRemote,
                    "restore-scrollback-remote",
                ),
            ],
        },
        Category {
            groups: Vec::new(),
            name: T::SettingsCategoryQuickTerminal,
            fields: vec![
                Field {
                    label: T::QuickTerminalHotkey,
                    key: "quick-terminal-hotkey",
                    kind: FieldKind::Hotkey,
                },
                choice(
                    T::QuickTerminalPosition,
                    "quick-terminal-position",
                    &["top", "bottom", "left", "right", "center"],
                    &[
                        Label::Text(T::SettingsValueTop),
                        Label::Text(T::SettingsValueBottom),
                        Label::Text(T::SettingsValueLeft),
                        Label::Text(T::SettingsValueRight),
                        Label::Text(T::QuickTerminalCenter),
                    ],
                ),
                number(T::QuickTerminalSize, "quick-terminal-size", 1, 100, 5, "%"),
                toggle(T::QuickTerminalAnimation, "quick-terminal-animation"),
                toggle(T::QuickTerminalAutohide, "quick-terminal-autohide"),
            ],
        },
    ]
}

fn owned_choice_index(cfg: &Config, key: &str, values: &[String]) -> Option<usize> {
    let current = read_choice(cfg, key);
    if key != "gpu" || current == "auto" {
        return values.iter().position(|value| *value == current);
    }
    values
        .iter()
        .enumerate()
        .filter_map(|(index, value)| {
            let mut fields = value.splitn(3, ':');
            let vendor = u32::from_str_radix(fields.next()?, 16).ok()?;
            let device = u32::from_str_radix(fields.next()?, 16).ok()?;
            let rank = kettle_render::pin_match_rank_fields(vendor, device, fields.next()?, cfg);
            (rank != u8::MAX).then_some((rank, index))
        })
        .min()
        .map(|(_, index)| index)
}

/// The Font family row's options: the `installed` families, the bundled
/// default and the `configured` family, sorted by name. The configured family
/// stays listed when it is not installed, so it can be chosen again. Families
/// macOS hides from font menus (a leading `.`) are left out.
pub(crate) fn font_choices<'a>(
    installed: impl IntoIterator<Item = &'a str>,
    configured: &'a str,
) -> Vec<String> {
    let mut families: Vec<String> = installed
        .into_iter()
        .filter(|family| !family.starts_with('.'))
        .chain([kettle_config::font::FAMILY, configured])
        .map(str::to_owned)
        .collect();
    // Family names match case-sensitively, so only exact repeats go.
    families.sort_by_cached_key(|family| (family.to_lowercase(), family.clone()));
    families.dedup();
    families
}

fn gpu_pin_identity(cfg: &Config) -> String {
    if cfg.gpu_name.trim().is_empty() {
        format!("{:04x}:{:04x}", cfg.gpu_vendor_id, cfg.gpu_device_id)
    } else {
        cfg.gpu_name.clone()
    }
}

/// Read a field's current value from `cfg`, formatted for display next to its
/// label (e.g. `"14 px"`, `"Automatic"`, `"On"`) in `tr`'s language. Returns a
/// best-effort string; an unknown key (catalogue/Config drift) yields a
/// fallback such as `"Off"`, `""`, or `"—"` rather than panicking.
pub fn read(cfg: &Config, field: &Field, tr: &Translator) -> String {
    use Text as T;
    if field.key == "theme" {
        return tr.theme_name(&cfg.theme_name).to_string();
    }
    match &field.kind {
        FieldKind::Toggle => {
            let state = if read_bool(cfg, field.key) {
                T::SettingsValueOn
            } else {
                T::SettingsValueOff
            };
            tr.text(state).to_string()
        }
        FieldKind::Choice { values, labels } => {
            let cur = read_choice(cfg, field.key);
            // `labels.get(i)` (not `labels[i]`) so a catalogue entry
            // with mismatched values/labels lengths degrades to the raw value
            // instead of panicking on an out-of-bounds index.
            let shown = values
                .iter()
                .position(|v| *v == cur)
                .and_then(|i| match labels {
                    Some(labels) => labels.get(i).map(|label| label.show(tr)),
                    None => Some(values[i]),
                });
            match shown {
                Some(label) => label.to_string(),
                None => match (field.key, cur.as_str()) {
                    ("tab-bar-position", "left") => tr.text(T::SettingsValueLeft).to_string(),
                    ("tab-bar-position", "right") => tr.text(T::SettingsValueRight).to_string(),
                    _ => cur.clone(),
                },
            }
        }
        FieldKind::ChoiceOwned { values, labels } => owned_choice_index(cfg, field.key, values)
            .and_then(|index| labels.get(index))
            .map(|label| label.show(tr).to_string())
            .unwrap_or_else(|| {
                let cur = read_choice(cfg, field.key);
                if field.key == "gpu" {
                    if cur == "auto" {
                        tr.text(T::SettingsValueAutomatic).to_string()
                    } else {
                        tr.settings_value_not_detected(&gpu_pin_identity(cfg))
                    }
                } else {
                    cur
                }
            }),
        FieldKind::Number { suffix, .. } => {
            let value = read_number(cfg, field.key);
            let zero = if field.key == "scrollback-bytes" {
                cfg.scrollback_bytes == 0
            } else {
                value == 0
            };
            // Showing a zero sentinel as a quantity invites users to impose
            // a finite cap without realising what they give up.
            if let Some(sentinel) = zero_sentinel_text(field.key).filter(|_| zero) {
                tr.text(sentinel).to_string()
            } else if field.key == "scrollback-bytes" && cfg.scrollback_bytes < 1_000_000 {
                // A comparison and a unit symbol: the same in every language.
                "<1 MB".to_string()
            } else {
                format_number(value, suffix)
            }
        }
        FieldKind::Hotkey => cfg
            .quick_terminal_hotkey
            .map(|key| key.label())
            .unwrap_or_else(|| tr.text(T::SettingsValueUnbound).to_string()),
        FieldKind::Keybind { action } => {
            // The chord bound to this action in the effective keymap, chosen
            // as the palette and menus choose it; "Unbound" if none. The
            // keymap's order changes between launches, so a first match would
            // not be stable for an action with several chords.
            match kettle_config::Action::from_name(action) {
                Some(a) => keybind_row_trigger(&cfg.keybinds, &a, cfg!(target_os = "macos"))
                    .map(|trigger| trigger.label())
                    .unwrap_or_else(|| tr.text(T::SettingsValueUnbound).to_string()),
                None => "—".to_string(),
            }
        }
        FieldKind::Text { placeholder } => {
            let v = read_string(cfg, field.key);
            if v.trim().is_empty() {
                tr.text(*placeholder).to_string()
            } else if field.key == "background-image" {
                crate::file_dialog::display_background_path(&v)
            } else {
                v
            }
        }
    }
}

/// The chord a Keybinds row shows for `action`: the one the palette and the
/// menus show, so on macOS a Cmd chord comes first, and every row of the
/// page shows the macOS form beside Cmd chords.
pub(crate) fn keybind_row_trigger(
    bindings: &kettle_config::keybinds::Bindings,
    action: &kettle_config::Action,
    macos: bool,
) -> Option<kettle_config::keybinds::Trigger> {
    kettle_config::keybinds::hint_trigger(bindings, action, macos)
}

/// A number and its unit symbol. Symbols are not translated, and both
/// supported languages separate them the same way.
fn format_number(value: i64, suffix: &str) -> String {
    if suffix.is_empty() || suffix == "%" {
        format!("{value}{suffix}")
    } else {
        format!("{value} {suffix}")
    }
}

/// Stable column widths from every category, including unselected choices,
/// measured in `tr`'s language.
pub fn column_widths(cfg: &Config, cats: &[Category], tr: &Translator) -> (usize, usize) {
    use kettle_render::display_width as width;
    let mut label_cols = 0;
    let mut value_cols = width(tr.text(Text::SettingsPressChord))
        .max(width(tr.text(Text::SettingsCaptureNeedsModifier)));
    for field in cats.iter().flat_map(|cat| &cat.fields) {
        label_cols = label_cols.max(width(tr.text(field.label)));
        value_cols = value_cols.max(field_value_cols(cfg, field, tr));
    }
    (label_cols, value_cols)
}

/// Columns of the widest value `field` can show in `tr`'s language: its
/// current value, every choice, a number's limits, both switch states. The
/// renderer sizes the row's control for it, so the control keeps one width
/// while the value changes; it measures with the renderer's own
/// `display_width`.
pub fn field_value_cols(cfg: &Config, field: &Field, tr: &Translator) -> usize {
    field_value_cols_on(cfg, field, tr, std::env::consts::OS)
}

/// The states a Window blur switch can show on `os` (`std::env::consts::OS`):
/// only Wayland asks its compositor, so only Linux checks, and macOS always
/// blurs.
pub(crate) fn blur_states(os: &str) -> &'static [BlurState] {
    match os {
        "macos" => &[BlurState::Available],
        "windows" => &[BlurState::Available, BlurState::Unavailable],
        _ => &[
            BlurState::Available,
            BlurState::Checking,
            BlurState::Unavailable,
        ],
    }
}

/// [`field_value_cols`] on `os`, which decides the Window blur states.
pub(crate) fn field_value_cols_on(cfg: &Config, field: &Field, tr: &Translator, os: &str) -> usize {
    use kettle_render::display_width as width;
    let mut cols = width(&read(cfg, field, tr));
    match &field.kind {
        FieldKind::Toggle => {
            for value in [Text::SettingsValueOn, Text::SettingsValueOff] {
                cols = cols.max(width(tr.text(value)));
            }
            // The words `row_value` shows instead while this session cannot
            // blur, or is still asking whether it can, where it can show them.
            // Elsewhere the switch keeps every other switch's width.
            if field.key == "window-blur" {
                for state in blur_states(os) {
                    let value = match state {
                        BlurState::Available => continue,
                        BlurState::Checking => Text::SettingsValueChecking,
                        BlurState::Unavailable => Text::SettingsValueUnavailable,
                    };
                    cols = cols.max(width(tr.text(value)));
                }
            }
        }
        FieldKind::Choice { values, labels } => match labels {
            Some(labels) => {
                for label in *labels {
                    cols = cols.max(width(label.show(tr)));
                }
            }
            None => {
                for value in *values {
                    cols = cols.max(width(value));
                }
            }
        },
        FieldKind::ChoiceOwned { labels, .. } => {
            for label in labels {
                cols = cols.max(width(label.show(tr)));
            }
        }
        FieldKind::Number {
            min, max, suffix, ..
        } => {
            cols = cols
                .max(width(&format_number(*min, suffix)))
                .max(width(&format_number(*max, suffix)));
            // The words `read` shows for a sentinel instead of a quantity.
            let words: &[&str] = match field.key {
                "scrollback" => &[tr.text(Text::SettingsValueInfinite)],
                "cursor-blink-timeout" => &[tr.text(Text::SettingsValueNever)],
                "scrollback-bytes" => &[tr.text(Text::SettingsValueNoCap), "<1 MB"],
                _ => &[],
            };
            for word in words {
                cols = cols.max(width(word));
            }
        }
        _ => {}
    }
    cols
}

/// Compute the new on-disk value when the user nudges `field` by `dir`
/// (`+1` = right/increase, `-1` = left/decrease, `0` = toggle/activate).
/// Returns the string to hand to `persist_pref(field.key, _)`.
pub fn next_value(cfg: &Config, field: &Field, dir: i32) -> String {
    match &field.kind {
        FieldKind::Toggle => {
            // Any direction flips a toggle: a click, the wheel, Space. The
            // arrow keys reach here only to move the knob their way
            // (`value_key_dir`).
            (!read_bool(cfg, field.key)).to_string()
        }
        // The theme row steps through the popular themes of the current
        // theme's appearance, in look order, so ←/→ never flips between a
        // light and a dark palette.
        FieldKind::Choice { .. } if field.key == "theme" => {
            kettle_config::Theme::cycle_popular_by_look(&cfg.theme_name, dir >= 0).to_string()
        }
        // A ratio set by hand between two steps (2.5) moves to its neighbour
        // rather than wrapping from the list's start.
        FieldKind::Choice { .. } if field.key == "minimum-contrast" => {
            kettle_render::minimum_contrast_token(kettle_render::step_minimum_contrast(
                cfg.minimum_contrast,
                dir >= 0,
            ))
        }
        FieldKind::Choice { values, .. } => {
            let cur = read_choice(cfg, field.key);
            let idx = values.iter().position(|v| *v == cur).unwrap_or(0) as i32;
            let n = values.len() as i32;
            // dir 0 (activate) advances forward, like a click.
            let step = if dir == 0 { 1 } else { dir };
            let next = (idx + step).rem_euclid(n) as usize;
            values[next].to_string()
        }
        FieldKind::ChoiceOwned { values, .. } => {
            if values.is_empty() {
                return String::new();
            }
            let idx = owned_choice_index(cfg, field.key, values).unwrap_or(0) as i32;
            let n = values.len() as i32;
            let step = if dir == 0 { 1 } else { dir };
            let next = (idx + step).rem_euclid(n) as usize;
            values[next].clone()
        }
        FieldKind::Number {
            min,
            max,
            step,
            suffix,
        } => {
            let cur = read_number(cfg, field.key);
            let delta = if dir == 0 {
                *step
            } else {
                (dir as i64).saturating_mul(*step)
            };
            let stepped = cur.saturating_add(delta);
            // The catalogue exposes a convenient range, but the config grammar
            // accepts wider values. An out-of-range value steps freely, because
            // clamping would snap it to the catalogue boundary and could
            // destructively shrink live scrollback on the first keypress.
            let next = if (*min..=*max).contains(&cur) {
                stepped.clamp(*min, *max)
            } else {
                stepped
            };
            // Where 0 means no limit, a decrease that overshoots stops on the
            // smallest limit, as an overshoot at the top stops on the bound;
            // only a decrease from there or below enters the sentinel.
            let next = if zero_sentinel_text(field.key).is_some()
                && delta < 0
                && cur > *step
                && next < *step
            {
                *step
            } else {
                next
            };
            write_number(field.key, next, suffix)
        }
        // Keybinds don't change via ←/→: activating one enters capture mode in
        // the overlay handler, which binds the next chord directly. No-op here.
        FieldKind::Hotkey | FieldKind::Keybind { .. } => String::new(),
        // Text fields don't cycle: activating opens an inline prompt in the
        // overlay handler. No-op here.
        FieldKind::Text { .. } => String::new(),
    }
}

/// The value `field` has in a config that does not set it, in the token
/// [`next_value`] writes; `None` for rows a reset does not cover: the theme
/// (its picker and light/dark following own it), the GPU pin, and action
/// keybinds (handled by their own conflict-checked reset path).
pub fn default_value(field: &Field) -> Option<String> {
    let defaults = Config::default();
    match &field.kind {
        FieldKind::Toggle => Some(read_bool(&defaults, field.key).to_string()),
        FieldKind::Choice { .. } if field.key == "theme" => None,
        FieldKind::Choice { .. } => Some(read_choice(&defaults, field.key)),
        FieldKind::ChoiceOwned { .. } if field.key != "gpu" => {
            Some(read_choice(&defaults, field.key))
        }
        FieldKind::Number { suffix, .. } => Some(write_number(
            field.key,
            read_number(&defaults, field.key),
            suffix,
        )),
        FieldKind::Hotkey => Some("none".to_string()),
        FieldKind::Text { .. } => Some(String::new()),
        FieldKind::ChoiceOwned { .. } | FieldKind::Keybind { .. } => None,
    }
}

/// The config keys a Reset of `field` removes: the uniform Window padding
/// row writes both axes.
pub(crate) fn reset_keys(field: &Field) -> Vec<&'static str> {
    let mut keys = match field.key {
        "window-padding-x" => vec!["window-padding-x", "window-padding-y"],
        key => vec![key],
    };
    // An older name or a Terminator key that sets the same value goes too.
    keys.extend(kettle_config::compatibility_keys(field.key));
    keys
}

/// The lines a Reset of `field` adds where removing [`reset_keys`] alone
/// does not give its default `value`: both padding axes for Window padding.
pub(crate) fn reset_fallback(field: &Field, value: &str) -> Vec<(&'static str, String)> {
    let keys: &[&'static str] = match field.key {
        "window-padding-x" => &["window-padding-x", "window-padding-y"],
        _ => std::slice::from_ref(&field.key),
    };
    keys.iter().map(|key| (*key, value.to_string())).collect()
}

/// Whether `field` already holds its [`default_value`] in `cfg`.
pub fn holds_default(cfg: &Config, field: &Field) -> bool {
    match &field.kind {
        FieldKind::Toggle => read_bool(cfg, field.key) == read_bool(&Config::default(), field.key),
        FieldKind::Choice { .. } => {
            read_choice(cfg, field.key) == read_choice(&Config::default(), field.key)
        }
        FieldKind::ChoiceOwned { .. } if field.key != "gpu" => {
            read_choice(cfg, field.key) == read_choice(&Config::default(), field.key)
        }
        FieldKind::Hotkey => cfg.quick_terminal_hotkey.is_none(),
        // Unrounded: a 13.4 px font from a `font` line shows as 13 px but is
        // not the 13 px default.
        FieldKind::Number { .. } => {
            let defaults = Config::default();
            exact_number(cfg, field.key) == exact_number(&defaults, field.key)
                && (field.key != "window-padding-x" || cfg.padding_y == defaults.padding_y)
        }
        FieldKind::Keybind { action } => {
            kettle_config::Action::from_name(action).is_some_and(|act| {
                let actual: std::collections::HashSet<_> = cfg
                    .keybinds
                    .iter()
                    .filter(|(_, v)| **v == act)
                    .map(|(t, _)| *t)
                    .collect();
                let default: std::collections::HashSet<_> = kettle_config::keybinds::defaults()
                    .into_iter()
                    .filter_map(|(t, v)| (v == act).then_some(t))
                    .collect();
                actual == default
                    && default
                        .iter()
                        .all(|trig| !cfg.keybinds_declared.contains(trig))
            })
        }
        FieldKind::Text { .. } => read_string(cfg, field.key).trim().is_empty(),
        _ => true,
    }
}

/// A number row's value as the config holds it, before [`read_number`]
/// rounds it for display.
fn exact_number(cfg: &Config, key: &str) -> f64 {
    match key {
        "font-size" => f64::from(cfg.font_size),
        "background-opacity" => f64::from(cfg.background_opacity),
        "window-padding-x" => f64::from(cfg.padding_x),
        "tab-min-width" => f64::from(cfg.tab_min_width),
        "scrollbar-width" => f64::from(cfg.scrollbar_width),
        "scrollback" => cfg.scrollback as f64,
        "scrollback-bytes" => cfg.scrollback_bytes as f64,
        key => read_number(cfg, key) as f64,
    }
}

/// Is this field a rebindable keybinding? The overlay handler uses
/// this to route Enter/Space into chord-capture instead of the value-cycle path.
pub fn is_keybind(field: &Field) -> bool {
    matches!(field.kind, FieldKind::Hotkey | FieldKind::Keybind { .. })
}

/// The canonical action token for a keybind field (for capture +
/// persistence). `None` for non-keybind fields.
pub fn keybind_action(field: &Field) -> Option<&'static str> {
    match field.kind {
        FieldKind::Keybind { action } => Some(action),
        _ => None,
    }
}

/// Whether `key` belongs to one of the configurable rows in Settings > Keybinds.
pub(crate) fn is_keybind_action_key(key: &str) -> bool {
    matches!(
        key,
        "split_right"
            | "split_down"
            | "close_pane"
            | "toggle_zoom"
            | "goto_split:left"
            | "goto_split:right"
            | "goto_split:up"
            | "goto_split:down"
            | "equalize_splits"
            | "new_tab"
            | "close_tab"
            | "next_tab"
            | "previous_tab"
            | "new_window"
            | "close_window"
            | "start_search"
            | "command_palette"
            | "open_settings"
            | "open_theme_picker"
            | "new_ssh"
            | "hint_mode"
            | "toggle_vi_mode"
            | "reload_config"
            | "jump_to_prompt_prev"
            | "jump_to_prompt_next"
            | "clear_scrollback"
            | "increase_font_size"
            | "decrease_font_size"
            | "reset_font_size"
            | "copy"
            | "paste"
            | "select_all"
    )
}

/// A safe localized label for confirmation copy. Payloads and raw action names
/// must never enter a prompt through the debug or CLI action formatter.
pub(crate) fn confirmation_action_label(action: &kettle_config::Action, tr: &Translator) -> String {
    use kettle_config::Action;
    let key = match action {
        Action::SplitRight => Text::SettingsKeybindSplitRight,
        Action::SplitDown => Text::SettingsKeybindSplitDown,
        Action::ClosePane => Text::SettingsKeybindClosePane,
        Action::ToggleZoom => Text::SettingsKeybindToggleZoom,
        Action::FocusLeft => Text::SettingsKeybindFocusLeft,
        Action::FocusRight => Text::SettingsKeybindFocusRight,
        Action::FocusUp => Text::SettingsKeybindFocusUp,
        Action::FocusDown => Text::SettingsKeybindFocusDown,
        Action::EqualizeSplits => Text::SettingsKeybindEqualizeSplits,
        Action::NewTab => Text::SettingsKeybindNewTab,
        Action::CloseTab => Text::SettingsKeybindCloseTab,
        Action::NextTab => Text::SettingsKeybindNextTab,
        Action::PrevTab => Text::SettingsKeybindPreviousTab,
        Action::NewWindow => Text::SettingsKeybindNewWindow,
        Action::CloseWindow => Text::SettingsKeybindCloseWindow,
        Action::StartSearch => Text::SettingsKeybindStartSearch,
        Action::CommandPalette => Text::SettingsKeybindCommandPalette,
        Action::OpenSettings => Text::SettingsKeybindOpenSettings,
        Action::OpenThemePicker => Text::SettingsKeybindOpenThemePicker,
        Action::OpenSsh => Text::SettingsKeybindNewSsh,
        Action::HintMode => Text::SettingsKeybindHintMode,
        Action::ToggleViMode => Text::SettingsKeybindToggleViMode,
        Action::ReloadConfig => Text::SettingsKeybindReloadConfig,
        Action::JumpPrevPrompt => Text::SettingsKeybindJumpPrevPrompt,
        Action::JumpNextPrompt => Text::SettingsKeybindJumpNextPrompt,
        Action::ClearHistory => Text::SettingsKeybindClearScrollback,
        Action::IncreaseFontSize => Text::SettingsKeybindIncreaseFontSize,
        Action::DecreaseFontSize => Text::SettingsKeybindDecreaseFontSize,
        Action::ResetFontSize => Text::SettingsKeybindResetFontSize,
        Action::Copy => Text::SettingsKeybindCopy,
        Action::Paste => Text::SettingsKeybindPaste,
        Action::SelectAll => Text::SettingsKeybindSelectAll,
        Action::SendText(_) => Text::ConfirmActionSendText,
        _ => Text::ConfirmActionCustom,
    };
    tr.text(key).to_string()
}

/// Is this a free-text field (the inline-prompt path entry)? The overlay
/// handler routes Enter / Space / click into a text prompt for these.
pub fn is_text(field: &Field) -> bool {
    matches!(field.kind, FieldKind::Text { .. })
}

/// Is this a numeric field (stepped with `‹`/`›` or edited directly inline)?
pub fn is_number(field: &Field) -> bool {
    matches!(field.kind, FieldKind::Number { .. })
}

/// Initial text placed in the inline editor when editing a [`FieldKind::Number`]
/// row (for example `"86"` for `86%`, `"<1"` for sub-megabyte byte caps, or
/// `"0"` for a zero-sentinel row).
pub fn number_edit_initial(cfg: &Config, field: &Field) -> Option<String> {
    is_number(field).then(|| {
        if field.key == "scrollback-bytes" && (1..1_000_000).contains(&cfg.scrollback_bytes) {
            "<1".to_string()
        } else {
            read_number(cfg, field.key).to_string()
        }
    })
}

/// Whether `new_val` already matches the persisted value of numeric `field`
/// (and, for `window-padding-x`, the mirrored Y padding also matches).
pub fn number_matches_persisted(cfg: &Config, field: &Field, new_val: &str) -> bool {
    let FieldKind::Number { suffix, .. } = field.kind else {
        return false;
    };
    if field.key == "scrollback-bytes" && new_val == "0MB" {
        return cfg.scrollback_bytes == 0;
    }
    write_number(field.key, read_number(cfg, field.key), suffix) == new_val
        && (field.key != "window-padding-x"
            || (cfg.padding_x - cfg.padding_y).abs() <= f32::EPSILON)
}

/// Whether stepping a numeric `field` backward or forward by one step would
/// leave its persisted value unchanged.
pub fn number_step_at_bound(cfg: &Config, field: &Field) -> (bool, bool) {
    if !is_number(field) {
        return (false, false);
    }
    (
        number_matches_persisted(cfg, field, &next_value(cfg, field, -1)),
        number_matches_persisted(cfg, field, &next_value(cfg, field, 1)),
    )
}

/// Parse user-typed text for a [`FieldKind::Number`] row, clamping it into the
/// field's reasonable `[min, max]` bounds and returning the persisted config
/// token. Accepts optional trailing unit suffixes (`%`, `px`, `s`, `h`, `MB`),
/// `,`/`_` thousands separators, decimal commas, and `0.0..=1.0` (including bare
/// `1`) for `background-opacity`.
pub fn parse_number_input(field: &Field, input: &str) -> Option<String> {
    let FieldKind::Number {
        min, max, suffix, ..
    } = field.kind
    else {
        return None;
    };
    let mut trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let suffix_trim = suffix.trim();
    let had_suffix = !suffix_trim.is_empty()
        && trimmed.len() >= suffix_trim.len()
        && trimmed
            .get(trimmed.len() - suffix_trim.len()..)
            .is_some_and(|tail| tail.eq_ignore_ascii_case(suffix_trim));
    if had_suffix {
        trimmed = trimmed[..trimmed.len() - suffix_trim.len()].trim();
    }
    let (sign, rest) = if let Some(rest) = trimmed.strip_prefix('-') {
        ("-", rest)
    } else if let Some(rest) = trimmed.strip_prefix('+') {
        ("+", rest)
    } else {
        ("", trimmed)
    };
    let no_underscore: String = rest.chars().filter(|&c| c != '_').collect();
    if no_underscore.is_empty() {
        return None;
    }
    let normalized = if no_underscore.contains(',') {
        let is_thousands = |s: &str| {
            let mut parts = s.split(',');
            let Some(first) = parts.next() else {
                return false;
            };
            !first.is_empty()
                && first.len() <= 3
                && first.bytes().all(|b| b.is_ascii_digit())
                && first.bytes().any(|b| b != b'0')
                && parts.clone().next().is_some()
                && parts.all(|p| p.len() == 3 && p.bytes().all(|b| b.is_ascii_digit()))
        };
        if let Some((int_part, frac_part)) = no_underscore.split_once('.') {
            if frac_part.contains(',') || !is_thousands(int_part) {
                return None;
            }
            format!("{}.{}", int_part.replace(',', ""), frac_part)
        } else if is_thousands(&no_underscore) {
            no_underscore.replace(',', "")
        } else if let Some((int_part, frac_part)) = no_underscore.split_once(',')
            && !int_part.is_empty()
            && !frac_part.is_empty()
            && !frac_part.contains(',')
        {
            format!("{int_part}.{frac_part}")
        } else {
            return None;
        }
    } else {
        no_underscore
    };
    let mut cleaned = String::with_capacity(sign.len() + normalized.len());
    cleaned.push_str(sign);
    let mut dots = 0usize;
    let mut digits = 0usize;
    for byte in normalized.bytes() {
        match byte {
            b'0'..=b'9' => {
                digits += 1;
                cleaned.push(byte as char);
            }
            b'.' if dots == 0 => {
                dots += 1;
                cleaned.push('.');
            }
            _ => return None,
        }
    }
    if digits == 0 {
        return None;
    }
    let parsed = if dots == 0 {
        let value = match cleaned.parse::<i64>() {
            Ok(value) => value,
            Err(err) => match err.kind() {
                std::num::IntErrorKind::PosOverflow => max,
                std::num::IntErrorKind::NegOverflow => min,
                _ => return None,
            },
        };
        if field.key == "background-opacity" && !had_suffix && value == 1 {
            100
        } else {
            value
        }
    } else {
        let value = cleaned.parse::<f64>().ok()?;
        if !value.is_finite() {
            if value.is_sign_negative() { min } else { max }
        } else {
            let scaled =
                if field.key == "background-opacity" && !had_suffix && (0.0..=1.0).contains(&value)
                {
                    value * 100.0
                } else {
                    value
                };
            if scaled <= min as f64 {
                min
            } else if scaled >= max as f64 {
                max
            } else {
                scaled.round() as i64
            }
        }
    };
    Some(write_number(field.key, parsed.clamp(min, max), suffix))
}

/// Does this row open the theme picker when activated (Enter, Space or a
/// click)? ←/→ and the wheel still step it through looks of one appearance.
pub fn opens_theme_picker(field: &Field) -> bool {
    field.key == "theme"
}

/// Is `key`'s row inapplicable to the current config, so the overlay should DIM
/// it and skip it during nav/click? The image path only matters for `image`,
/// animation and chrome color only matter with a wallpaper (image or
/// starfield), and the blink timeout only matters while the cursor blinks.
pub fn field_disabled(cfg: &Config, key: &str) -> bool {
    use kettle_config::BackgroundType as BT;
    let t = cfg.background_type;
    match key {
        "background-image" => !matches!(t, BT::Image),
        "background-animation" | "chrome-background" => !matches!(t, BT::Image | BT::Starfield),
        "cursor-blink-timeout" => !cfg.cursor_blink,
        _ => false,
    }
}

/// The next field index from `start` stepping by `step` (`+1`/`-1`) that is
/// NOT [`field_disabled`], wrapping around. Lets keyboard nav skip dimmed
/// (inapplicable) rows. Returns `start` if every field is disabled (degenerate).
pub fn next_enabled_field(cfg: &Config, fields: &[Field], start: usize, step: i32) -> usize {
    let n = fields.len();
    if n == 0 {
        return 0;
    }
    let mut idx = start as i32;
    for _ in 0..n {
        idx = (idx + step).rem_euclid(n as i32);
        if !field_disabled(cfg, fields[idx as usize].key) {
            return idx as usize;
        }
    }
    start.min(n - 1)
}

pub(crate) use crate::list_keys::page_target;

/// The row nearest `target` that is not [`field_disabled`], looking first
/// toward `toward` (`+1` down, `-1` up) and then the other way, without
/// wrapping. `target` (clamped) when no row applies.
pub fn nearest_enabled_field(cfg: &Config, fields: &[Field], target: usize, toward: i32) -> usize {
    let Some(last) = fields.len().checked_sub(1) else {
        return 0;
    };
    let target = target.min(last);
    let enabled = |index: &usize| !field_disabled(cfg, fields[*index].key);
    let after = (target..=last).find(enabled);
    let before = (0..=target).rev().find(enabled);
    let (first, second) = if toward >= 0 {
        (after, before)
    } else {
        (before, after)
    };
    first.or(second).unwrap_or(target)
}

// ---- Config readers (string-keyed; the one place catalogue keys meet Config).

pub(crate) fn read_bool(cfg: &Config, key: &str) -> bool {
    match key {
        "quick-terminal-animation" => cfg.quick_terminal_animation,
        "quick-terminal-autohide" => cfg.quick_terminal_autohide,
        "grapheme-clustering" => cfg.grapheme_clustering,
        "builtin-box-drawing" => cfg.builtin_box_drawing,
        "cursor-blink" => cfg.cursor_blink,
        "show-titlebar" => cfg.show_titlebar,
        "window-blur" => cfg.window_blur,
        "restore-scrollback-remote" => cfg.restore_scrollback_remote,
        "copy-on-select" => cfg.copy_on_select,
        "copy-trim-whitespace" => cfg.copy_trim_whitespace,
        "mouse-hide-while-typing" => cfg.mouse_hide_while_typing,
        "vim-menu-nav" => cfg.vim_menu_nav,
        "gpu-force-software" => cfg.gpu_force_software,
        "close-button-on-tab" => cfg.close_button_on_tab,
        "scroll-tabbar" => cfg.scroll_tabbar,
        "detachable-tabs" => cfg.detachable_tabs,
        "search-wrap" => cfg.search_wrap,
        "invert-search" => cfg.invert_search,
        "agent-display" => cfg.agent_display,
        "agent-display-claude-code" => cfg.agent_display_claude_code,
        "agent-display-codex" => cfg.agent_display_codex,
        "agent-display-agy" => cfg.agent_display_agy,
        _ => false,
    }
}

fn read_choice(cfg: &Config, key: &str) -> String {
    match key {
        "quick-terminal-position" => cfg.quick_terminal_position.token().to_string(),
        "language" => cfg.language.token().to_string(),
        "scrollbar" => match cfg.scrollbar {
            ScrollbarMode::Never => "never",
            ScrollbarMode::Auto => "auto",
            ScrollbarMode::Always => "always",
        }
        .to_string(),
        "restore-session" => cfg.restore_session.token().to_string(),
        "paste-protection" => match cfg.paste_protection {
            kettle_config::PasteProtection::Auto => "auto",
            kettle_config::PasteProtection::Always => "always",
            kettle_config::PasteProtection::Off => "off",
        }
        .to_string(),
        "osc52" => match cfg.osc52 {
            kettle_config::Osc52::Off => "off",
            kettle_config::Osc52::Copy => "copy",
            kettle_config::Osc52::Paste => "paste",
            kettle_config::Osc52::Both => "both",
        }
        .to_string(),
        "ask-before-closing" => match cfg.ask_before_closing {
            kettle_config::AskBeforeClosing::Always => "always",
            kettle_config::AskBeforeClosing::Busy => "busy",
            kettle_config::AskBeforeClosing::BusyOrMultiple => "busy-or-multiple",
            kettle_config::AskBeforeClosing::MultipleTerminals => "multiple-terminals",
            kettle_config::AskBeforeClosing::Never => "never",
        }
        .to_string(),
        "update-policy" => match cfg.update_policy {
            UpdatePolicy::Off => "off",
            UpdatePolicy::Notify => "notify",
            UpdatePolicy::Auto => "auto",
        }
        .to_string(),
        "bell" => match cfg.bell {
            BellMode::Off => "off",
            BellMode::Visual => "visual",
            BellMode::Attention => "attention",
            BellMode::Both => "both",
        }
        .to_string(),
        // Keyed on the canonical `cursor-style` (not the `cursor-shape` alias)
        // to match the catalogue field + CONFIG.md.
        "cursor-unfocused-style" => match cfg.cursor_unfocused_style {
            CursorUnfocusedStyle::Hollow => "hollow",
            CursorUnfocusedStyle::Hidden => "hidden",
            CursorUnfocusedStyle::Unchanged => "unchanged",
        }
        .to_string(),
        "cursor-style" => match cfg.cursor_style {
            CursorStyle::Block => "block",
            CursorStyle::Bar => "beam",
            CursorStyle::Underline => "underline",
        }
        .to_string(),
        "focus" => match cfg.focus {
            FocusMode::Click => "click",
            FocusMode::Sloppy => "sloppy",
            FocusMode::System => "system",
        }
        .to_string(),
        "search-case-sensitive" => match cfg.search_case_sensitive {
            kettle_config::SearchCaseSensitivity::Smart => "smart",
            kettle_config::SearchCaseSensitivity::Always => "always",
            kettle_config::SearchCaseSensitivity::Never => "never",
        }
        .to_string(),
        "completion-overlay" => match cfg.completion_overlay {
            kettle_config::CompletionOverlayMode::Auto => "auto",
            kettle_config::CompletionOverlayMode::Off => "off",
        }
        .to_string(),
        "add-kettle-to-path" => match cfg.add_kettle_to_path {
            kettle_config::AddKettleToPath::Auto => "auto",
            kettle_config::AddKettleToPath::Off => "off",
        }
        .to_string(),
        // Background controls.
        "background-type" => match cfg.background_type {
            kettle_config::BackgroundType::Solid => "solid",
            kettle_config::BackgroundType::Image => "image",
            kettle_config::BackgroundType::Starfield => "starfield",
            kettle_config::BackgroundType::Transparent => "transparent",
        }
        .to_string(),
        "background-animation" => match cfg.background_animation {
            kettle_config::BackgroundAnimation::WhenFocused => "when-focused",
            kettle_config::BackgroundAnimation::Always => "always",
            kettle_config::BackgroundAnimation::Off => "off",
        }
        .to_string(),
        "chrome-background" => match cfg.chrome_background {
            kettle_config::ChromeBackground::Theme => "theme",
            kettle_config::ChromeBackground::Auto => "auto",
            kettle_config::ChromeBackground::Black => "black",
            kettle_config::ChromeBackground::White => "white",
        }
        .to_string(),
        "font-family" => cfg.font_family.clone(),
        // The live theme name (canonical bundled casing). When the
        // current theme isn't in the curated POPULAR list, `read`'s Choice arm
        // falls back to showing this raw name, and ←/→ cycles into the list.
        "theme" => cfg.theme_name.clone(),
        "minimum-contrast" => kettle_render::minimum_contrast_token(cfg.minimum_contrast),
        "theme-mode" => match cfg.theme_mode {
            kettle_config::ThemeMode::Auto => "auto",
            kettle_config::ThemeMode::Light => "light",
            kettle_config::ThemeMode::Dark => "dark",
            kettle_config::ThemeMode::Explicit => "explicit",
        }
        .to_string(),
        // Graphics.
        "renderer" => cfg.renderer.as_str().to_string(),
        "gpu-power-preference" => match cfg.gpu_power_preference {
            kettle_config::GpuPowerPreference::Low => "low",
            kettle_config::GpuPowerPreference::High => "high",
            kettle_config::GpuPowerPreference::Auto => "auto",
        }
        .to_string(),
        "gpu-backend" => match cfg.gpu_backend {
            kettle_config::GpuBackend::Auto => "auto",
            kettle_config::GpuBackend::Dx12 => "dx12",
            kettle_config::GpuBackend::Vulkan => "vulkan",
            kettle_config::GpuBackend::Metal => "metal",
            kettle_config::GpuBackend::Gl => "gl",
        }
        .to_string(),
        // The pinned-GPU token, round-tripped against the picker's option
        // values: "<vendor-hex>:<device-hex>:<name>" when pinned, else "auto".
        // Must match the token app.rs builds from a detected GpuAdapterInfo.
        "gpu" => {
            if (cfg.gpu_vendor_id != 0 && cfg.gpu_device_id != 0) || !cfg.gpu_name.trim().is_empty()
            {
                format!(
                    "{:x}:{:x}:{}",
                    cfg.gpu_vendor_id, cfg.gpu_device_id, cfg.gpu_name
                )
            } else {
                "auto".to_string()
            }
        }
        // Tabs category.
        "tab-bar" => match cfg.tab_bar {
            kettle_config::TabBarMode::Off => "off",
            kettle_config::TabBarMode::Auto => "auto",
            kettle_config::TabBarMode::Always => "always",
        }
        .to_string(),
        "tab-bar-position" => match cfg.tab_bar_pos {
            kettle_config::TabBarPos::Top => "top",
            kettle_config::TabBarPos::Bottom => "bottom",
            kettle_config::TabBarPos::Left => "left",
            kettle_config::TabBarPos::Right => "right",
        }
        .to_string(),
        _ => String::new(),
    }
}

fn read_string(cfg: &Config, key: &str) -> String {
    match key {
        "background-image" => cfg.background_image.clone(),
        _ => String::new(),
    }
}

fn read_number(cfg: &Config, key: &str) -> i64 {
    match key {
        "restore-scrollback-lines" => cfg.restore_scrollback_lines as i64,
        "quick-terminal-size" => i64::from(cfg.quick_terminal_size),
        "font-size" => cfg.font_size.round() as i64,
        // opacity is stored 0.0–1.0; the overlay edits it as a percent.
        "background-opacity" => (cfg.background_opacity * 100.0).round() as i64,
        "window-padding-x" => cfg.padding_x.round() as i64,
        // Report the SENTINEL, not the resolved line count. `scrollback` is
        // stored resolved, so infinite reads back as `INFINITE_SCROLLBACK`
        // (10 M), far above this row's 100 000 ceiling, and one arrow press
        // would persist a finite limit. `0` is the config grammar's own
        // spelling of infinite, so round-tripping through it is lossless.
        "scrollback" => {
            if cfg.scrollback >= kettle_config::INFINITE_SCROLLBACK {
                0
            } else {
                cfg.scrollback as i64
            }
        }
        "scrollback-bytes" => (cfg.scrollback_bytes / 1_000_000) as i64,
        "tab-min-width" => cfg.tab_min_width.round() as i64,
        "scrollbar-width" => cfg.scrollbar_width.round() as i64,
        "update-check-interval-hours" => cfg.update_check_interval_hours as i64,
        "cursor-blink-timeout" => cfg.cursor_blink_timeout as i64,
        _ => 0,
    }
}

/// What a number row shows for 0 where 0 is not a quantity but no limit at
/// all: infinite scrollback, no byte cap, a cursor that blinks for ever.
/// `None` on rows whose 0 is an ordinary value.
fn zero_sentinel_text(key: &str) -> Option<Text> {
    match key {
        "scrollback" => Some(Text::SettingsValueInfinite),
        "scrollback-bytes" => Some(Text::SettingsValueNoCap),
        "cursor-blink-timeout" => Some(Text::SettingsValueNever),
        _ => None,
    }
}

/// Convert the stepped integer back into the on-disk string form for `key`.
/// Most keys are plain integers; opacity round-trips through a 0.0–1.0 float.
fn write_number(key: &str, value: i64, _suffix: &str) -> String {
    let value = match key {
        "font-size" => value.clamp(5, 72),
        "background-opacity" => value.clamp(0, 100),
        "window-padding-x" => value.max(0),
        "restore-scrollback-lines" => value.clamp(0, 10_000),
        "scrollback" => value.clamp(0, kettle_config::INFINITE_SCROLLBACK as i64),
        "scrollback-bytes" => {
            value.clamp(0, (kettle_config::MAX_SCROLLBACK_BYTES / 1_000_000) as i64)
        }
        "tab-min-width" => value.clamp(40, 600),
        "scrollbar-width" => value.clamp(2, 40),
        "update-check-interval-hours" => value.clamp(1, u32::MAX as i64),
        "cursor-blink-timeout" => value.clamp(0, 3600),
        "quick-terminal-size" => value.clamp(1, 100),
        _ => value,
    };
    match key {
        "background-opacity" => format!("{:.2}", value as f64 / 100.0),
        "scrollback-bytes" => format!("{}MB", value.max(0)),
        _ => value.to_string(),
    }
}

#[cfg(test)]
#[allow(
    clippy::field_reassign_with_default,
    reason = "stepwise `let mut cfg = Config::default(); cfg.x = …` reads clearer \
              than a full struct literal for a one-field test tweak"
)]
mod tests {
    use super::*;
    use kettle_i18n::Language;

    const EN: Translator = Translator::new(Language::En);
    const ES: Translator = Translator::new(Language::Es);

    #[test]
    fn cursor_and_copy_settings_round_trip_and_explain_selection_gestures() {
        let cats = categories(&[], &[]);
        for key in [
            "cursor-style",
            "cursor-blink",
            "cursor-unfocused-style",
            "copy-trim-whitespace",
        ] {
            let field = cats
                .iter()
                .flat_map(|c| &c.fields)
                .find(|f| f.key == key)
                .unwrap();
            let cfg = Config::default();
            let value = next_value(&cfg, field, 1);
            let edited = Config::parse_text(&format!("{key} = {value}"));
            assert!(Config::detect_malformed_values(&format!("{key} = {value}")).is_empty());
            assert_ne!(read(&cfg, field, &EN), read(&edited, field, &EN));
            assert_ne!(EN.text(field.label), ES.text(field.label));
            assert_ne!(EN.text(description(field)), ES.text(description(field)));
        }
        let field = cats
            .iter()
            .flat_map(|c| &c.fields)
            .find(|f| f.key == "copy-on-select")
            .unwrap();
        for tr in [EN, ES] {
            let help = tr.text(description(field));
            assert!(help.contains("Option/Alt") && help.contains("Shift"));
        }
    }

    #[test]
    fn paste_protection_and_clipboard_access_are_settings_rows() {
        let cats = categories(&[], &[]);
        let behavior = cats
            .iter()
            .find(|cat| cat.name == Text::SettingsCategoryBehavior)
            .expect("a Behavior category");
        let row = |key: &str| {
            behavior
                .fields
                .iter()
                .position(|field| field.key == key)
                .unwrap_or_else(|| panic!("{key} is not a Behavior row"))
        };
        // Beside the copy rows, in the order a paste meets them.
        assert_eq!(row("paste-protection"), row("copy-trim-whitespace") + 1);
        assert_eq!(row("osc52"), row("paste-protection") + 1);
        for (key, label, values, shown) in [
            (
                "paste-protection",
                "Paste protection",
                &["auto", "always", "off"][..],
                &["Automatic", "Always", "Off"][..],
            ),
            (
                "osc52",
                "Clipboard access by programs",
                &["off", "copy", "paste", "both"][..],
                &["Off", "Copy only", "Read only", "Copy and read"][..],
            ),
        ] {
            let field = &behavior.fields[row(key)];
            assert_eq!(EN.text(field.label), label);
            let FieldKind::Choice {
                values: tokens,
                labels: Some(labels),
            } = &field.kind
            else {
                panic!("{key} is a labelled choice")
            };
            assert_eq!(*tokens, values);
            assert_eq!(
                labels.iter().map(|l| l.show(&EN)).collect::<Vec<_>>(),
                shown
            );
            // Every value is one the config accepts and reads back, and the
            // row cycles through all of them and round again.
            let mut cfg = Config::default();
            let start = read_choice(&cfg, key);
            assert_eq!(start, if key == "osc52" { "copy" } else { "auto" });
            let mut seen = vec![start.clone()];
            for _ in 0..values.len() {
                let next = next_value(&cfg, field, 1);
                let line = format!("{key} = {next}");
                assert!(Config::detect_malformed_values(&line).is_empty(), "{line}");
                cfg = Config::parse_text(&line);
                assert_eq!(read_choice(&cfg, key), next);
                assert_eq!(read(&cfg, field, &EN), {
                    let at = values.iter().position(|v| *v == next).unwrap();
                    shown[at]
                });
                seen.push(next);
            }
            assert_eq!(seen.first(), seen.last());
            seen.sort();
            seen.dedup();
            assert_eq!(seen.len(), values.len());
            // A description in each language, and Spanish labels of its own.
            for tr in [EN, ES] {
                assert!(!tr.text(description(field)).is_empty());
            }
            assert_ne!(EN.text(field.label), ES.text(field.label));
            assert_ne!(EN.text(description(field)), ES.text(description(field)));
        }
        assert_eq!(
            ES.text(Text::SettingsFieldPasteProtection),
            "Protección al pegar"
        );
        assert!(
            ES.text(Text::SettingsFieldOsc52)
                .ends_with(" al portapapeles")
        );
        // The config values mean what the labels say.
        let osc52 = |value: &str| Config::parse_text(&format!("osc52 = {value}")).osc52;
        assert!(osc52("copy").can_copy() && !osc52("copy").can_paste());
        assert!(!osc52("paste").can_copy() && osc52("paste").can_paste());
        assert!(osc52("both").can_copy() && osc52("both").can_paste());
        assert!(!osc52("off").can_copy() && !osc52("off").can_paste());
    }

    #[test]
    fn restore_session_settings_has_three_choices() {
        let field = categories(&[], &[])
            .into_iter()
            .flat_map(|c| c.fields)
            .find(|f| f.key == "restore-session")
            .expect("restore session in Settings");
        let FieldKind::Choice { values, .. } = &field.kind else {
            panic!("restore is a choice")
        };
        assert_eq!(*values, &["auto", "true", "false"]);
        for (value, next) in [("auto", "true"), ("true", "false"), ("false", "auto")] {
            let cfg = Config::parse_text(&format!("restore-session = {value}"));
            assert_eq!(read_choice(&cfg, field.key), value);
            assert_eq!(next_value(&cfg, &field, 1), next);
        }
        assert_ne!(EN.text(description(&field)), ES.text(description(&field)));
    }

    #[test]
    fn c08_grapheme_setting_round_trips_in_both_languages() {
        let cats = categories(&[], &[]);
        let cat = cats
            .iter()
            .find(|cat| cat.fields.iter().any(|f| f.key == "grapheme-clustering"))
            .expect("Text/Rendering group must expose grapheme clustering");
        let field = cat
            .fields
            .iter()
            .find(|f| f.key == "grapheme-clustering")
            .unwrap();
        assert_eq!(EN.text(cat.name), "Text / Rendering");
        assert!(!ES.text(description(field)).is_empty());
        assert_ne!(EN.text(description(field)), ES.text(description(field)));
        let cfg = Config::default();
        assert!(read_bool(&cfg, field.key));
        assert_eq!(next_value(&cfg, field, 1), "false");
        let off = Config::parse_text("grapheme-clustering = false");
        assert!(!read_bool(&off, field.key));
        assert_eq!(next_value(&off, field, 1), "true");
    }

    #[test]
    fn builtin_box_drawing_setting_round_trips_in_both_languages() {
        let cats = categories(&[], &[]);
        let cat = cats
            .iter()
            .find(|cat| cat.name == Text::SettingsCategoryTextRendering)
            .expect("Text / Rendering group");
        let field = cat
            .fields
            .iter()
            .find(|f| f.key == "builtin-box-drawing")
            .expect("Text / Rendering exposes built-in box drawing");
        assert!(matches!(field.kind, FieldKind::Toggle));
        assert_eq!(EN.text(field.label), "Built-in box drawing");
        assert_ne!(EN.text(field.label), ES.text(field.label));
        assert_ne!(EN.text(description(field)), ES.text(description(field)));
        let cfg = Config::default();
        assert!(read_bool(&cfg, field.key));
        assert!(holds_default(&cfg, field));
        assert_eq!(next_value(&cfg, field, 1), "false");
        let off = Config::parse_text("builtin-box-drawing = false");
        assert!(!read_bool(&off, field.key));
        assert!(!holds_default(&off, field));
        assert_eq!(next_value(&off, field, 1), "true");
    }

    /// Every row a reset covers writes a token the config accepts, and that
    /// token reads back as the default: after an edit the row is no longer at
    /// its default, and writing the default value brings it back.
    #[test]
    fn reset_writes_each_rows_default_back() {
        for field in categories(&[], &[]).iter().flat_map(|c| &c.fields) {
            let Some(default) = default_value(field) else {
                continue;
            };
            let line = format!("{} = {default}", field.key);
            assert!(Config::detect_malformed_values(&line).is_empty(), "{line}");
            let restored = Config::parse_text(&line);
            assert!(holds_default(&restored, field), "{line}");
            assert_eq!(
                read(&restored, field, &EN),
                read(&Config::default(), field, &EN),
                "{line}"
            );
            let edited = Config::parse_text(&format!(
                "{} = {}",
                field.key,
                next_value(&Config::default(), field, 1)
            ));
            if read(&edited, field, &EN) != read(&Config::default(), field, &EN) {
                assert!(!holds_default(&edited, field), "{}", field.key);
            }
        }
        let theme = categories(&[], &[])
            .into_iter()
            .flat_map(|c| c.fields)
            .find(|f| f.key == "theme")
            .unwrap();
        assert_eq!(default_value(&theme), None);
    }

    /// Reset takes a row's lines out of the config, both padding axes for
    /// the uniform Window padding row, rather than writing the default the
    /// running build has, so a reset row follows the platform's and later
    /// releases' defaults (13 px fonts on macOS, 14 px on Linux).
    #[test]
    fn reset_removes_each_rows_keys() {
        let cats = categories(&[], &[]);
        let field = |key: &str| {
            cats.iter()
                .flat_map(|cat| &cat.fields)
                .find(|field| field.key == key)
                .unwrap()
        };
        assert_eq!(
            reset_keys(field("window-padding-x")),
            ["window-padding-x", "window-padding-y"]
        );
        for key in [
            "font-size",
            "theme-mode",
            "tab-bar-position",
            "cursor-blink",
        ] {
            assert_eq!(reset_keys(field(key)), [key]);
        }
        // Their older names and Terminator keys go with them.
        assert_eq!(reset_keys(field("osc52")), ["osc52", "clipboard"]);
        assert_eq!(
            reset_keys(field("update-policy")),
            ["update-policy", "update-check", "check-for-updates"]
        );
        assert_eq!(
            reset_keys(field("bell")),
            ["bell", "visible-bell", "urgent-bell", "force-no-bell"]
        );
        assert_eq!(
            reset_keys(field("scrollback")),
            ["scrollback", "scrollback-infinite"]
        );
        let dir = kettle_test_support::private_tempdir("kettle-settings-reset-");
        let path = dir.join("config");
        std::fs::write(
            &path,
            "font-size = 20\nwindow-padding-x = 8\nwindow-padding-y = 8\n",
        )
        .unwrap();
        for key in ["font-size", "window-padding-x"] {
            kettle_config::reset_config_setting(&path, &reset_keys(field(key)), &[], |_| true)
                .unwrap();
        }
        let padding = field("window-padding-x");
        assert_eq!(
            reset_fallback(padding, "4"),
            [
                ("window-padding-x", "4".to_string()),
                ("window-padding-y", "4".to_string())
            ]
        );
        assert_eq!(
            reset_fallback(field("font-size"), "13"),
            [("font-size", "13".to_string())]
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, "");
        let cfg = Config::parse_text(&text);
        assert!(holds_default(&cfg, field("font-size")));
        assert!(holds_default(&cfg, field("window-padding-x")));
    }

    /// A number holds its default only at full precision. A `font = Mono
    /// 13.4` line beside `font-size = 18` leaves 13.4 px once Reset removes
    /// the size line; rounded, that read as the 13 px default and Reset
    /// stopped there. Reset now adds the real default after the `font` line,
    /// which keeps its family.
    #[test]
    fn reset_reaches_a_numbers_exact_default() {
        let cats = categories(&[], &[]);
        let field = cats
            .iter()
            .flat_map(|cat| &cat.fields)
            .find(|field| field.key == "font-size")
            .unwrap();
        let near = kettle_config::DEFAULT_FONT_SIZE + 0.4;
        let font = format!("font = Mono {near}\n");
        assert_eq!(
            read(&Config::parse_text(&font), field, &EN),
            read(&Config::default(), field, &EN)
        );
        assert!(!holds_default(&Config::parse_text(&font), field));
        let dir = kettle_test_support::private_tempdir("kettle-settings-reset-exact-");
        let path = dir.join("config");
        std::fs::write(&path, format!("{font}font-size = 18\n")).unwrap();
        let value = default_value(field).unwrap();
        let fallback = reset_fallback(field, &value);
        let fallback: Vec<(&str, &str)> = fallback
            .iter()
            .map(|(key, value)| (*key, value.as_str()))
            .collect();
        kettle_config::reset_config_setting(&path, &reset_keys(field), &fallback, |cfg| {
            holds_default(cfg, field)
        })
        .unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let cfg = Config::parse_text(&text);
        assert_eq!(cfg.font_size, kettle_config::DEFAULT_FONT_SIZE, "{text:?}");
        assert_eq!(cfg.font_family, "Mono");
        assert!(text.starts_with(&font));
    }

    #[test]
    fn default_scrollback_memory_is_64_mb() {
        let cfg = Config::default();
        assert_eq!(cfg.scrollback, 10_000);
        assert_eq!(cfg.scrollback_bytes, 64_000_000);
        let cats = categories(&[], &[]);
        let field = cats
            .iter()
            .flat_map(|cat| &cat.fields)
            .find(|field| field.key == "scrollback-bytes")
            .unwrap();
        assert_eq!(read(&cfg, field, &EN), "64 MB");
    }

    #[test]
    fn quick_terminal_settings_round_trip_and_capture_global_chords() {
        use kettle_config::keybinds::{Key, Mods};
        let cats = categories(&[], &[]);
        let group = cats
            .iter()
            .find(|cat| cat.name == Text::SettingsCategoryQuickTerminal)
            .unwrap();
        assert_eq!(group.fields.len(), 5);
        assert!(is_keybind(&group.fields[0]));
        assert_eq!(
            read(&Config::default(), &group.fields[0], &EN),
            EN.text(Text::SettingsValueUnbound)
        );
        assert_eq!(read(&Config::default(), &group.fields[2], &EN), "40%");
        let cfg = Config::parse_text(
            "quick-terminal-hotkey = cmd+escape\nquick-terminal-position = center\nquick-terminal-size = 70",
        );
        assert_eq!(
            read(&cfg, &group.fields[0], &EN),
            cfg.quick_terminal_hotkey.unwrap().label()
        );
        assert_eq!(
            read(&cfg, &group.fields[1], &ES),
            ES.text(Text::QuickTerminalCenter)
        );
        assert_eq!(read(&cfg, &group.fields[2], &EN), "70%");
        assert_eq!(next_value(&cfg, &group.fields[3], 0), "false");
        assert_eq!(
            capture_hotkey(Some(Key::Escape), Mods::empty()),
            HotkeyCapture::Cancel
        );
        assert_eq!(
            capture_hotkey(Some(Key::Delete), Mods::empty()),
            HotkeyCapture::Value(None)
        );
        assert_eq!(
            capture_hotkey(Some(Key::Char('x')), Mods::empty()),
            HotkeyCapture::Refused,
            "the row says a key without a modifier was refused"
        );
        assert_eq!(
            capture_hotkey(Some(Key::F(5)), Mods::empty()),
            HotkeyCapture::Refused
        );
        assert_eq!(capture_hotkey(None, Mods::CTRL), HotkeyCapture::Pending);
        assert_eq!(
            capture_hotkey(Some(Key::Escape), Mods::SUPER),
            HotkeyCapture::Value(cfg.quick_terminal_hotkey)
        );
        assert!(
            group
                .fields
                .iter()
                .all(|field| EN.text(description(field)) != ES.text(description(field)))
        );
    }

    #[test]
    fn display_choices_use_sentence_case_without_changing_tokens() {
        let mut cfg = Config::default();
        cfg.window_blur = false;
        for cat in categories(&[], &[]) {
            for field in &cat.fields {
                if let FieldKind::Choice { values, labels } = &field.kind {
                    // Only the theme list shows its values verbatim.
                    let Some(labels) = labels else {
                        assert_eq!(field.key, "theme");
                        continue;
                    };
                    assert_eq!(values.len(), labels.len());
                    for (token, label) in values.iter().zip(*labels) {
                        let label = label.show(&EN);
                        // A ratio such as 4.5 has no case to give.
                        assert!(
                            label
                                .chars()
                                .next()
                                .is_some_and(|c| c.is_uppercase() || c.is_ascii_digit()),
                            "{label}"
                        );
                        if *token == "auto" && !matches!(field.key, "update-policy" | "theme-mode")
                        {
                            assert!(label.starts_with("Automatic"), "{}: {label}", field.key);
                        }
                    }
                }
            }
        }
        assert_eq!(
            read(
                &cfg,
                &toggle(Text::SettingsFieldWindowBlur, "window-blur"),
                &EN
            ),
            "Off"
        );
        assert_eq!(
            next_value(
                &cfg,
                &toggle(Text::SettingsFieldWindowBlur, "window-blur"),
                0
            ),
            "true"
        );
    }

    /// Agents → Agent previews and its Claude Code and Codex rows edit
    /// `agent-display`, `agent-display-claude-code` and
    /// `agent-display-codex` as ordinary toggles; its last row chooses
    /// `add-kettle-to-path`, Automatic or Off.
    #[test]
    fn agent_previews_rows_round_trip() {
        let cats = categories(&[], &[]);
        let agents = cats
            .iter()
            .find(|cat| cat.name == Text::SettingsCategoryAgents)
            .expect("Agents category");
        assert_eq!(agents.fields.len(), 5);
        let rows = [
            (
                "agent-display",
                Text::SettingsFieldAgentPreviews,
                (|cfg: &Config| cfg.agent_display) as fn(&Config) -> bool,
            ),
            (
                "agent-display-claude-code",
                Text::SettingsFieldAgentPreviewsClaudeCode,
                |cfg: &Config| cfg.agent_display_claude_code,
            ),
            (
                "agent-display-codex",
                Text::SettingsFieldAgentPreviewsCodex,
                |cfg: &Config| cfg.agent_display_codex,
            ),
            (
                "agent-display-agy",
                Text::SettingsFieldAgentPreviewsAgy,
                |cfg: &Config| cfg.agent_display_agy,
            ),
        ];
        for (field, (key, label, value)) in agents.fields.iter().zip(rows) {
            assert_eq!(field.key, key);
            assert_eq!(field.label, label);
            assert!(matches!(field.kind, FieldKind::Toggle));
            let off = Config::default();
            assert!(!value(&off), "{key} is off by default");
            assert_eq!(read(&off, field, &EN), "Off");
            assert_eq!(next_value(&off, field, 1), "true");
            let on = Config::parse_text(&format!("{} = {}", field.key, next_value(&off, field, 1)));
            assert!(value(&on), "{key}");
            assert_eq!(read(&on, field, &EN), "On");
            assert_eq!(next_value(&on, field, 1), "false");
        }
        let path = &agents.fields[4];
        assert_eq!(path.key, "add-kettle-to-path");
        assert_eq!(path.label, Text::SettingsFieldAddKettleToPath);
        let auto = Config::default();
        assert_eq!(read(&auto, path, &EN), "Automatic");
        assert_eq!(next_value(&auto, path, 1), "off");
        let off = Config::parse_text("add-kettle-to-path = off");
        assert_eq!(read(&off, path, &EN), "Off");
        assert_eq!(next_value(&off, path, 1), "auto");
        // Agent control stays out of Settings: it grants reading and typing.
        assert!(
            cats.iter()
                .flat_map(|cat| &cat.fields)
                .all(|field| field.key != "agent-server")
        );
    }

    #[test]
    fn display_units_have_spaces_and_keep_config_serialization() {
        for (suffix, expected) in [
            ("px", "13 px"),
            ("MB", "13 MB"),
            ("h", "13 h"),
            ("s", "13 s"),
            ("%", "13%"),
            ("", "13"),
        ] {
            assert_eq!(format_number(13, suffix), expected);
        }
        assert_eq!(write_number("scrollback-bytes", 120, "MB"), "120MB");
        assert_eq!(write_number("background-opacity", 99, "%"), "0.99");
    }

    #[test]
    fn column_widths_include_every_category_choice_and_gpu_name() {
        let gpus = [(
            "8086:9a49:GPU".into(),
            "An unusually long detected GPU name (Integrated)".into(),
        )];
        let cats = categories(&gpus, &[]);
        use unicode_width::UnicodeWidthStr;
        // Columns are measured in the language the panel is drawn in.
        for tr in [EN, ES] {
            let (labels, values) = column_widths(&Config::default(), &cats, &tr);
            assert_eq!(
                labels,
                cats.iter()
                    .flat_map(|c| &c.fields)
                    .map(|f| tr.text(f.label).width())
                    .max()
                    .unwrap()
            );
            assert!(values >= gpus[0].1.width());
            assert!(values >= tr.text(Text::SettingsPressChord).width());
        }
        assert_ne!(
            column_widths(&Config::default(), &cats, &EN).0,
            column_widths(&Config::default(), &cats, &ES).0
        );
    }

    #[test]
    fn formatted_values_keep_sentinels_and_saved_gpu_names() {
        let mut cfg = Config::default();
        let cats = categories(&[], &[]);
        let field = |key| {
            cats.iter()
                .flat_map(|cat| &cat.fields)
                .find(|f| f.key == key)
                .unwrap()
        };
        cfg.font_size = 13.0;
        cfg.background_opacity = 0.99;
        cfg.scrollback_bytes = 120_000_000;
        cfg.cursor_blink_timeout = 10;
        cfg.update_check_interval_hours = 24;
        for tr in [&EN, &ES] {
            assert_eq!(read(&cfg, field("font-size"), tr), "13 px");
        }
        assert_eq!(
            EN.text(description(field("font-size"))),
            "Set the terminal font size in logical pixels."
        );
        assert_eq!(
            ES.text(description(field("font-size"))),
            "Ajustar el tamaño de la fuente de la terminal en píxeles lógicos."
        );
        assert_eq!(read(&cfg, field("background-opacity"), &EN), "99%");
        assert_eq!(read(&cfg, field("scrollback-bytes"), &EN), "120 MB");
        assert_eq!(read(&cfg, field("cursor-blink-timeout"), &EN), "10 s");
        assert_eq!(
            read(&cfg, field("update-check-interval-hours"), &EN),
            "24 h"
        );
        cfg.scrollback = kettle_config::INFINITE_SCROLLBACK;
        cfg.scrollback_bytes = 0;
        cfg.cursor_blink_timeout = 0;
        assert_eq!(read(&cfg, field("scrollback"), &EN), "Infinite");
        assert_eq!(read(&cfg, field("scrollback-bytes"), &EN), "No cap");
        assert_eq!(read(&cfg, field("cursor-blink-timeout"), &EN), "Never");
        cfg.scrollback_bytes = 500_000;
        assert_eq!(read(&cfg, field("scrollback-bytes"), &EN), "<1 MB");
        cfg.gpu_name = "llvmpipe (LLVM 19.1.7)".into();
        assert_eq!(
            read(&cfg, field("gpu"), &EN),
            "llvmpipe (LLVM 19.1.7) (not detected)"
        );
        cfg.tab_bar = kettle_config::TabBarMode::Off;
        cfg.scrollbar = ScrollbarMode::Never;
        assert_eq!(read(&cfg, field("tab-bar"), &EN), "Hidden");
        assert_eq!(read(&cfg, field("scrollbar"), &EN), "Hidden");
        assert_eq!(next_value(&cfg, field("tab-bar"), 1), "auto");
        cfg.tab_bar_pos = kettle_config::TabBarPos::Left;
        assert_eq!(read(&cfg, field("tab-bar-position"), &EN), "Left");
    }

    /// The Scrollback row edits a value stored RESOLVED, so infinite reads back
    /// as `INFINITE_SCROLLBACK` (10 M) against a row whose ceiling is 100 000.
    /// A single ←/→ press must not clamp that to 100 000 and persist it,
    /// silently discarding an unlimited history.
    #[test]
    fn stepping_the_scrollback_row_cannot_silently_discard_infinite_history() {
        let mut cfg = Config::default();
        cfg.scrollback = kettle_config::INFINITE_SCROLLBACK;
        let field = number(
            Text::SettingsFieldScrollbackLines,
            "scrollback",
            0,
            100_000,
            1_000,
            "",
        );

        assert_eq!(
            read_number(&cfg, "scrollback"),
            0,
            "infinite must read back as the grammar's own sentinel, not the \
             resolved line count"
        );
        assert_eq!(
            read(&cfg, &field, &EN),
            "Infinite",
            "a bare 0 would invite stepping off infinite without realising it"
        );
        // Stepping DOWN from infinite must stay infinite rather than land on
        // the ceiling.
        assert_eq!(next_value(&cfg, &field, -1), "0");
        // Stepping UP is a deliberate move to a finite limit, which is fine,
        // but it must not jump to the 100 000 ceiling.
        assert_eq!(next_value(&cfg, &field, 1), "1000");

        // A finite value is unaffected.
        cfg.scrollback = 5_000;
        assert_eq!(read_number(&cfg, "scrollback"), 5_000);
        assert_eq!(read(&cfg, &field, &EN), "5000");
        assert_eq!(next_value(&cfg, &field, 1), "6000");

        let bytes = number(
            Text::SettingsFieldScrollbackMemory,
            "scrollback-bytes",
            0,
            1024,
            10,
            "MB",
        );
        cfg.scrollback_bytes = 0;
        assert_eq!(read(&cfg, &bytes, &EN), "No cap");
        assert_eq!(next_value(&cfg, &bytes, -1), "0MB");
        assert_eq!(next_value(&cfg, &bytes, 1), "10MB");

        cfg.scrollback_bytes = 500_000;
        assert_eq!(read(&cfg, &bytes, &EN), "<1 MB");
    }

    /// The Appearance page's minimum-contrast row steps Off, 3, 4.5, 7 and
    /// back to Off, each value a config token that reads back the same; a
    /// ratio set by hand (2.5) shows as it is and steps to its neighbour.
    #[test]
    fn minimum_contrast_row_round_trips_and_keeps_a_hand_set_ratio() {
        let cats = categories(&[], &[]);
        let (index, field) = cats[0]
            .fields
            .iter()
            .enumerate()
            .find(|(_, field)| field.key == "minimum-contrast")
            .expect("an Appearance row");
        assert_eq!(cats[0].fields[index - 1].key, "theme", "right after Theme");
        let mut cfg = Config::default();
        let mut shown = vec![read(&cfg, field, &EN)];
        for _ in 0..4 {
            let token = next_value(&cfg, field, 1);
            cfg = Config::parse_text(&format!("minimum-contrast = {token}"));
            shown.push(read(&cfg, field, &EN));
        }
        assert_eq!(shown, ["Off", "3", "4.5", "7", "Off"]);
        assert_eq!(next_value(&Config::default(), field, -1), "7");
        let hand = Config::parse_text("minimum-contrast = 2.5");
        assert_eq!(read(&hand, field, &EN), "2.5");
        assert_eq!(read(&hand, field, &ES), "2.5");
        assert_eq!(next_value(&hand, field, 1), "3");
        assert_eq!(next_value(&hand, field, -1), "0");
        assert_eq!(
            read(&Config::default(), field, &ES),
            ES.text(Text::SettingsValueOff)
        );
        assert_eq!(default_value(field).as_deref(), Some("0"));
    }

    #[test]
    fn catalogue_keys_are_all_readable() {
        // Every catalogued field must resolve against a default Config (no
        // "—" / drift). This pins the catalogue ↔ Config mapping so renaming
        // a Config field without updating the catalogue fails the build's
        // tests rather than silently showing a blank value.
        let cfg = Config::default();
        // Pass a representative detected-GPU list so the dynamic GPU field is
        // exercised too (not just the empty "Automatic"-only fallback).
        let gpus = [(
            "10de:2191:NVIDIA GeForce GTX 1660 Ti".to_string(),
            "NVIDIA GeForce GTX 1660 Ti (Discrete)".to_string(),
        )];
        for cat in categories(&gpus, &[]) {
            for field in &cat.fields {
                let shown = read(&cfg, field, &EN);
                assert!(
                    !shown.is_empty() && shown != "—",
                    "field '{}' (key {}) read blank/unknown",
                    EN.text(field.label),
                    field.key
                );
            }
        }
    }

    #[test]
    fn stepping_outside_catalogue_ranges_respects_config_domains() {
        let cats = categories(&[], &[]);
        for (key, config, expected) in [
            ("font-size", "font-size = 5", "5"),
            ("background-opacity", "background-opacity = 0", "0.00"),
        ] {
            let cfg = Config::parse_text(config);
            let field = cats
                .iter()
                .flat_map(|cat| &cat.fields)
                .find(|field| field.key == key)
                .unwrap();
            let value = next_value(&cfg, field, -1);
            assert_eq!(
                value, expected,
                "Settings must respect the parser's lower bound for {key}"
            );
            assert!(Config::detect_malformed_values(&format!("{key} = {value}")).is_empty());
        }
    }

    fn font_family_field(fonts: &[String]) -> Field {
        categories(&[], fonts)
            .into_iter()
            .flat_map(|cat| cat.fields)
            .find(|field| field.key == "font-family")
            .unwrap()
    }

    /// The Font family row lists each installed monospaced family once and
    /// the bundled one, sorted by name whatever the case, without the
    /// families macOS hides.
    #[test]
    fn font_family_choices_are_installed_families_and_the_bundled_one() {
        let bundled = kettle_config::font::FAMILY;
        assert_eq!(
            font_choices(["Menlo", ".SF NS Mono", "andale Mono", "Menlo"], "Menlo"),
            ["andale Mono", bundled, "Menlo"]
        );
    }

    /// A step saves a `font-family` line that reads back as the family the
    /// row stepped to.
    #[test]
    fn font_family_row_saves_the_family_it_steps_to() {
        let field = font_family_field(&font_choices(["Menlo"], kettle_config::font::FAMILY));
        let value = next_value(&Config::default(), &field, 1);
        let saved = Config::parse_text(&format!("{} = {value}", field.key));
        assert_eq!(value, "Menlo");
        assert_eq!(read(&saved, &field, &EN), "Menlo");
    }

    /// A configured family that is not installed stays on the row: it shows,
    /// and stepping away and back returns to it rather than losing it.
    #[test]
    fn font_family_row_keeps_an_uninstalled_configured_family() {
        let cfg = Config::parse_text("font-family = Not Installed Mono");
        let field = font_family_field(&font_choices(["Menlo"], &cfg.font_family));
        assert_eq!(read(&cfg, &field, &EN), "Not Installed Mono");
        let away = Config::parse_text(&format!("font-family = {}", next_value(&cfg, &field, 1)));
        assert_eq!(next_value(&away, &field, -1), "Not Installed Mono");
        // Even if the field list was built without the configured family,
        // `read` shows the family name rather than the GPU not-detected fallback,
        // and Reset restores the bundled default.
        let unseeded = font_family_field(&[]);
        assert_eq!(read(&cfg, &unseeded, &EN), "Not Installed Mono");
        assert_eq!(reset_state(&cfg, &unseeded), Some(true));
        assert_eq!(
            default_value(&unseeded).as_deref(),
            Some(kettle_config::font::FAMILY)
        );
        assert_eq!(reset_state(&Config::default(), &unseeded), Some(false));
    }

    #[test]
    fn quick_terminal_hotkey_supports_reset_to_none() {
        let cats = categories(&[], &[]);
        let hotkey = cats
            .iter()
            .flat_map(|c| &c.fields)
            .find(|f| f.key == "quick-terminal-hotkey")
            .unwrap();
        let default_cfg = Config::default();
        assert_eq!(default_value(hotkey).as_deref(), Some("none"));
        assert_eq!(reset_state(&default_cfg, hotkey), Some(false));
        let bound = Config::parse_text("quick-terminal-hotkey = ctrl+shift+space");
        assert_eq!(reset_state(&bound, hotkey), Some(true));
        let cleared = Config::parse_text("quick-terminal-hotkey = none");
        assert_eq!(reset_state(&cleared, hotkey), Some(false));
    }

    #[test]
    fn gpu_labels_resolve_id_only_and_name_only_pins() {
        let gpus = [(
            "10de:2191:NVIDIA GeForce GTX 1660 Ti".into(),
            "NVIDIA GeForce GTX 1660 Ti (Discrete)".into(),
        )];
        let cats = categories(&gpus, &[]);
        let field = cats
            .iter()
            .flat_map(|cat| &cat.fields)
            .find(|field| field.key == "gpu")
            .unwrap();
        for cfg in [
            Config {
                gpu_vendor_id: 0x10de,
                gpu_device_id: 0x2191,
                ..Config::default()
            },
            Config {
                gpu_name: "geforce gtx".into(),
                ..Config::default()
            },
        ] {
            assert_eq!(
                read(&cfg, field, &EN),
                "NVIDIA GeForce GTX 1660 Ti (Discrete)",
                "a detected pin must display the resolved adapter"
            );
            assert_eq!(next_value(&cfg, field, 1), "auto");
        }
    }

    #[test]
    fn gpu_device_choice_round_trips_and_cycles() {
        // The GPU picker's token round-trips through read_choice and the
        // ChoiceOwned cycle, and a pinned GPU shows its label.
        let gpus = [
            (
                "10de:2191:NVIDIA GeForce GTX 1660 Ti".to_string(),
                "NVIDIA GeForce GTX 1660 Ti (Discrete)".to_string(),
            ),
            (
                "8086:9a49:Intel(R) Iris(R) Plus Graphics".to_string(),
                "Intel(R) Iris(R) Plus Graphics (Integrated)".to_string(),
            ),
            (
                "0:0:llvmpipe (LLVM 19.1.7)".to_string(),
                "llvmpipe (LLVM 19.1.7) (Software)".to_string(),
            ),
        ];
        let cats = categories(&gpus, &[]);
        let graphics = cats
            .iter()
            .find(|c| c.name == Text::SettingsCategoryGraphics)
            .expect("Graphics");
        let gpu_field = graphics
            .fields
            .iter()
            .find(|f| f.key == "gpu")
            .expect("gpu field");

        // Default cfg → "auto" token → shows "Automatic".
        let mut cfg = Config::default();
        assert_eq!(read(&cfg, gpu_field, &EN), "Automatic");
        // Cycling forward from auto lands on the first detected GPU's token.
        let next = next_value(&cfg, gpu_field, 1);
        assert_eq!(next, "10de:2191:NVIDIA GeForce GTX 1660 Ti");

        // A pinned NVIDIA cfg reads back the matching label.
        cfg.gpu_vendor_id = 0x10de;
        cfg.gpu_device_id = 0x2191;
        cfg.gpu_name = "NVIDIA GeForce GTX 1660 Ti".to_string();
        assert_eq!(
            read(&cfg, gpu_field, &EN),
            "NVIDIA GeForce GTX 1660 Ti (Discrete)"
        );
        // Cycling forward from NVIDIA → Intel's token.
        assert_eq!(
            next_value(&cfg, gpu_field, 1),
            "8086:9a49:Intel(R) Iris(R) Plus Graphics"
        );

        // A pinned GPU that's no longer detected degrades gracefully.
        cfg.gpu_name = "Phantom GPU 9000".to_string();
        cfg.gpu_vendor_id = 0xdead;
        cfg.gpu_device_id = 0xbeef;
        assert_eq!(
            read(&cfg, gpu_field, &EN),
            "Phantom GPU 9000 (not detected)"
        );

        // Software adapters commonly expose zero PCI ids. Their name remains
        // the pin identity, so Settings must not relabel an active software pin
        // as Automatic after persistence/reload.
        cfg.gpu_vendor_id = 0;
        cfg.gpu_device_id = 0;
        cfg.gpu_name = "llvmpipe (LLVM 19.1.7)".to_string();
        assert_eq!(
            read(&cfg, gpu_field, &EN),
            "llvmpipe (LLVM 19.1.7) (Software)"
        );
        assert_eq!(next_value(&cfg, gpu_field, 1), "auto");
    }

    #[test]
    fn gpu_power_preference_defaults_to_automatic_in_settings() {
        let cats = categories(&[], &[]);
        let graphics = cats
            .iter()
            .find(|c| c.name == Text::SettingsCategoryGraphics)
            .expect("Graphics");
        let pref = graphics
            .fields
            .iter()
            .find(|f| f.key == "gpu-power-preference")
            .expect("gpu-power-preference field");

        assert_eq!(read(&Config::default(), pref, &EN), "Automatic");
        match &pref.kind {
            FieldKind::Choice { values, labels, .. } => {
                assert_eq!(values.first().copied(), Some("auto"));
                let first = labels.and_then(|labels| labels.first());
                assert_eq!(first.map(|label| label.show(&EN)), Some("Automatic"));
            }
            other => panic!("expected GPU preference choice field, got {other:?}"),
        }
    }

    #[test]
    fn background_category_has_starfield_path_and_gating() {
        use kettle_config::BackgroundType as BT;
        let cats = categories(&[], &[]);
        let bg = cats
            .iter()
            .find(|c| c.name == Text::SettingsCategoryBackground)
            .expect("Background category exists");
        // The type choice offers the new zero-config starfield.
        let typef = bg
            .fields
            .iter()
            .find(|f| f.key == "background-type")
            .unwrap();
        match &typef.kind {
            FieldKind::Choice { values, .. } => {
                assert!(values.contains(&"starfield"), "type must offer starfield")
            }
            _ => panic!("background-type must be a Choice"),
        }
        // The image path is an inline-editable Text field.
        let img = bg
            .fields
            .iter()
            .find(|f| f.key == "background-image")
            .unwrap();
        assert!(is_text(img), "image path must be a Text field");

        // Gating by background-type.
        let mut cfg = Config::default();
        cfg.background_type = BT::Solid;
        assert!(field_disabled(&cfg, "background-image"));
        assert!(field_disabled(&cfg, "background-animation"));
        assert!(field_disabled(&cfg, "chrome-background"));
        assert!(!field_disabled(&cfg, "background-type")); // the type row is never gated
        cfg.background_type = BT::Image;
        assert!(!field_disabled(&cfg, "background-image"));
        assert!(!field_disabled(&cfg, "background-animation"));
        assert!(!field_disabled(&cfg, "chrome-background"));
        cfg.background_type = BT::Starfield;
        assert!(field_disabled(&cfg, "background-image")); // no file for a procedural bg
        assert!(!field_disabled(&cfg, "background-animation"));
        assert!(!field_disabled(&cfg, "chrome-background"));
    }

    #[test]
    fn blink_timeout_row_reads_its_seconds_and_dims_without_blink() {
        let appearance = categories(&[], &[])
            .into_iter()
            .find(|c| c.name == Text::SettingsCategoryAppearance)
            .expect("Appearance category");
        assert!(
            appearance
                .fields
                .iter()
                .any(|f| f.key == "cursor-blink-timeout")
        );
        let mut cfg = Config::parse_text("cursor-blink-timeout = 45");
        assert_eq!(read_number(&cfg, "cursor-blink-timeout"), 45);
        assert!(!field_disabled(&cfg, "cursor-blink-timeout"));
        cfg.cursor_blink = false;
        assert!(field_disabled(&cfg, "cursor-blink-timeout"));
        let row = appearance
            .fields
            .iter()
            .find(|f| f.key == "cursor-blink-timeout")
            .expect("timeout row");
        assert_eq!(
            read(&Config::parse_text("cursor-blink-timeout = 10"), row, &EN),
            "10 s"
        );
        assert_eq!(
            read(&Config::parse_text("cursor-blink-timeout = 0"), row, &EN),
            "Never"
        );
    }

    #[test]
    fn next_enabled_field_skips_gated_rows() {
        use kettle_config::BackgroundType as BT;
        let cats = categories(&[], &[]);
        let bg = cats
            .iter()
            .find(|c| c.name == Text::SettingsCategoryBackground)
            .unwrap();
        let n = bg.fields.len();
        let mut cfg = Config::default();
        // Starfield: fields = [type(0), image(1 DISABLED), animation(2), chrome(3)].
        cfg.background_type = BT::Starfield;
        assert_eq!(
            next_enabled_field(&cfg, &bg.fields, 0, 1),
            2,
            "forward from type skips the disabled image path → animation"
        );
        assert_eq!(
            next_enabled_field(&cfg, &bg.fields, 0, -1),
            n - 1,
            "backward from type wraps to chrome"
        );
        // Solid: only the type row is enabled → nav stays put.
        cfg.background_type = BT::Solid;
        assert_eq!(next_enabled_field(&cfg, &bg.fields, 0, 1), 0);
    }

    #[test]
    fn chrome_background_round_trips_through_read_choice() {
        let mut cfg = Config::default();
        cfg.background_type = kettle_config::BackgroundType::Image;
        cfg.chrome_background = kettle_config::ChromeBackground::Auto;
        let f = Field {
            label: Text::SettingsFieldChromeBackground,
            key: "chrome-background",
            kind: FieldKind::Choice {
                values: &["theme", "auto", "black", "white"],
                labels: None,
            },
        };
        assert_eq!(read(&cfg, &f, &EN), "auto");
    }

    /// Drift guard: `keybind_action` extracts the canonical action token the
    /// settings overlay routes into chord-capture (Enter on a keybind row).
    /// Returning the token for the wrong variant would silently break keybind
    /// editing. Pin Some(action) for keybind fields and None for every other
    /// field kind.
    /// An action with several chords shows the same one on every launch, the
    /// one the palette and menus show. The keymap is a `HashMap`, whose order
    /// differs between instances, so a first-match lookup changed from run to
    /// run.
    #[test]
    fn a_keybind_row_shows_one_stable_chord() {
        let row = keybind(Text::SettingsKeybindClosePane, "close_pane");
        let close = kettle_config::Action::from_name("close_pane").unwrap();
        let mut shown = std::collections::BTreeSet::new();
        for _ in 0..64 {
            let mut cfg = Config::default();
            cfg.keybinds.retain(|_, action| *action != close);
            for chord in ["ctrl+shift+w", "super+shift+d", "ctrl+alt+shift+q"] {
                let trigger = kettle_config::keybinds::parse_trigger(chord).unwrap();
                cfg.keybinds.insert(trigger, close.clone());
            }
            let label = read(&cfg, &row, &EN);
            assert_eq!(
                Some(label.clone()),
                kettle_config::keybinds::hint_trigger(
                    &cfg.keybinds,
                    &close,
                    cfg!(target_os = "macos")
                )
                .map(|trigger| trigger.label())
            );
            shown.insert(label);
        }
        // On macOS the Cmd chord wins, as in the menus; elsewhere the
        // shortest label. macOS spells Super as Cmd.
        let stable = if cfg!(target_os = "macos") {
            "Shift+Cmd+D"
        } else {
            "Ctrl+Shift+W"
        };
        assert_eq!(shown.into_iter().collect::<Vec<_>>(), [stable]);
    }

    /// On macOS the Keybinds page shows the Cmd chord the menus show for an
    /// action that also has a Ctrl chord: Previous tab read `Ctrl+PageUp`
    /// beside Next tab's `Shift+Cmd+]`. Elsewhere the shortest label wins.
    #[test]
    fn a_keybind_row_prefers_the_command_chord_on_macos() {
        use kettle_config::keybinds::{Bindings, Mods, parse_trigger};
        let previous = kettle_config::Action::from_name("prev_tab").unwrap();
        let mut bindings = Bindings::new();
        for chord in ["ctrl+pageup", "super+shift+["] {
            bindings.insert(parse_trigger(chord).unwrap(), previous.clone());
        }
        let macos = keybind_row_trigger(&bindings, &previous, true).unwrap();
        assert!(macos.mods.contains(Mods::SUPER), "{macos:?}");
        let other = keybind_row_trigger(&bindings, &previous, false).unwrap();
        assert_eq!(other, parse_trigger("ctrl+pageup").unwrap());
    }

    /// SETTINGS.md names the shortcut each platform opens Settings with:
    /// it said Ctrl+, alone, which on macOS is not bound.
    #[test]
    fn the_settings_guide_names_each_platforms_shortcut() {
        let guide = include_str!("../../../docs/SETTINGS.md");
        let opening = guide.split("\n\n").nth(1).unwrap().replace('\n', " ");
        assert!(
            opening.contains("**Cmd+,** on macOS or **Ctrl+,** elsewhere"),
            "{opening}"
        );
        let open = kettle_config::Action::OpenSettings;
        let bound = kettle_config::keybinds::hint_trigger(
            &Config::default().keybinds,
            &open,
            cfg!(target_os = "macos"),
        )
        .unwrap();
        let shortcut = if cfg!(target_os = "macos") {
            kettle_config::keybinds::Mods::SUPER
        } else {
            kettle_config::keybinds::Mods::CTRL
        };
        assert_eq!(bound.mods, shortcut);
        assert_eq!(bound.key, kettle_config::keybinds::Key::Char(','));
    }

    #[test]
    fn confirmation_action_labels_localize_every_settings_action() {
        for tr in [EN, Translator::new(Language::Es)] {
            for field in categories(&[], &[])
                .iter()
                .flat_map(|category| &category.fields)
            {
                if let Some(token) = keybind_action(field) {
                    let action = kettle_config::Action::from_name(token).unwrap();
                    assert_eq!(
                        confirmation_action_label(&action, &tr),
                        tr.text(field.label)
                    );
                }
            }
            assert_eq!(
                confirmation_action_label(&kettle_config::Action::CloseWindow, &tr),
                tr.text(Text::PaletteCloseWindow)
            );
        }
        assert_eq!(
            confirmation_action_label(&kettle_config::Action::Copy, &Translator::new(Language::Es)),
            "Copiar"
        );
    }

    #[test]
    fn confirmation_action_labels_never_reveal_send_text_payloads() {
        for payload in [
            "private-token-123".to_string(),
            "\x1b[31msecret\n\r\0".to_string(),
            "huge-private-payload".repeat(100_000),
        ] {
            let action = kettle_config::Action::SendText(payload);
            for tr in [EN, Translator::new(Language::Es)] {
                assert_eq!(
                    confirmation_action_label(&action, &tr),
                    tr.text(Text::ConfirmActionSendText)
                );
            }
        }
    }

    #[test]
    fn confirmation_action_labels_use_safe_localized_fallbacks() {
        for tr in [EN, Translator::new(Language::Es)] {
            for action in [
                kettle_config::Action::GotoTab(255),
                kettle_config::Action::NewTabShell(255),
            ] {
                assert_eq!(
                    confirmation_action_label(&action, &tr),
                    tr.text(Text::ConfirmActionCustom)
                );
            }
        }
    }

    #[test]
    fn keybind_action_extracts_token_for_keybind_fields_only() {
        assert_eq!(
            keybind_action(&keybind(Text::SettingsKeybindSplitRight, "split_right")),
            Some("split_right")
        );
        // Empty-token boundary: still Some, just empty (the catalogue never
        // ships one, but the accessor must not special-case it to None).
        assert_eq!(
            keybind_action(&keybind(Text::SettingsKeybindCopy, "")),
            Some("")
        );
        // Non-keybind kinds yield None.
        assert_eq!(
            keybind_action(&toggle(Text::SettingsFieldCursorBlink, "cursor-blink")),
            None
        );
        assert_eq!(
            keybind_action(&choice(
                Text::SettingsFieldScrollbar,
                "scrollbar",
                &["auto"],
                &[Label::Text(Text::SettingsValueAutomatic)],
            )),
            None
        );
        assert_eq!(
            keybind_action(&number(
                Text::SettingsFieldFontSize,
                "font-size",
                6,
                72,
                1,
                "px"
            )),
            None
        );
        // is_keybind agrees with keybind_action on the discriminant.
        assert!(is_keybind(&keybind(Text::SettingsKeybindCopy, "copy")));
        assert!(!is_keybind(&toggle(
            Text::SettingsFieldCursorBlink,
            "cursor-blink"
        )));
    }

    #[test]
    fn toggle_flips() {
        let cfg = Config::default();
        let f = toggle(Text::SettingsFieldCursorBlink, "cursor-blink");
        let before = read_bool(&cfg, "cursor-blink");
        let next = next_value(&cfg, &f, 0);
        assert_eq!(next, (!before).to_string());
    }

    /// The `catalogue_keys_are_all_readable` guard can't catch a missing
    /// `read_bool` arm for a default-ON toggle (the `_ => false` fallback shows
    /// a plausible "off"). Pin the row to its real default so the arm can't
    /// silently go missing.
    #[test]
    fn vim_menu_nav_row_reads_its_real_default() {
        let cfg = Config::default();
        assert!(
            read_bool(&cfg, "vim-menu-nav"),
            "vim-menu-nav defaults ON; the settings row must show it"
        );
        let f = toggle(Text::SettingsFieldVimMenuNav, "vim-menu-nav");
        assert_eq!(read(&cfg, &f, &EN), "On");
        assert_eq!(next_value(&cfg, &f, 0), "false");
    }

    /// ←/→ on the theme row step through popular themes of the current
    /// theme's appearance. The list's own order used to jump from
    /// TokyoNight Moon to the light TokyoNight Day.
    /// Enter, Space or a click on the Theme row opens the theme picker; no
    /// other row does.
    #[test]
    fn only_the_theme_row_opens_the_theme_picker() {
        let openers: Vec<&str> = categories(&[], &[])
            .iter()
            .flat_map(|category| category.fields.iter())
            .filter(|field| opens_theme_picker(field))
            .map(|field| field.key)
            .collect();
        assert_eq!(openers, ["theme"]);
    }

    /// Rows fit the default window; category paging keeps every active
    /// category visible and pointer-accessible in all supported languages.
    #[cfg(debug_assertions)]
    #[test]
    fn the_panel_fits_a_default_window_in_every_language() {
        let cats = categories(&[], &[]);
        let cfg = Config::default();
        for tr in [
            Translator::new(Language::En),
            Translator::new(Language::Es),
            Translator::pseudo(),
        ] {
            let (label_cols, value_cols) = column_widths(&cfg, &cats, &tr);
            let columns = 2 + label_cols + 2 + value_cols;
            assert!(
                columns <= 144,
                "{:?}: rows need {columns} columns",
                tr.language()
            );
            for active in 0..cats.len() {
                let set = kettle_render::SettingsOverlay {
                    categories: cats.iter().map(|cat| tr.text(cat.name).into()).collect(),
                    active_category: active,
                    ..Default::default()
                };
                let layout =
                    kettle_render::settings_layout(&set, (8.0, 16.0), (1152.0, 720.0), 8.0, 1.0);
                let rect = layout.category_rects[active].expect("selected category stays visible");
                assert_eq!(
                    layout.pointer_hit((rect.0 + rect.2 / 2.0, rect.1 + rect.3 / 2.0), None),
                    kettle_render::SettingsHit::Category(active)
                );
            }
        }
    }

    /// The Language row saves `auto`, `en` or `es`, and names each language
    /// in that language whatever the UI speaks.
    #[test]
    fn the_language_row_saves_a_token_and_names_languages_natively() {
        let field = categories(&[], &[])
            .into_iter()
            .flat_map(|category| category.fields)
            .find(|field| field.key == "language")
            .expect("a Language row");
        let mut cfg = Config::default();
        assert_eq!(read_choice(&cfg, "language"), "auto");
        assert_eq!(next_value(&cfg, &field, 1), "en");
        cfg.language = kettle_config::LanguagePreference::Spanish;
        assert_eq!(read_choice(&cfg, "language"), "es");
        assert_eq!(next_value(&cfg, &field, 1), "auto");
        let FieldKind::Choice {
            labels: Some(labels),
            values,
        } = &field.kind
        else {
            panic!("the Language row is a choice");
        };
        for value in values.iter() {
            assert!(kettle_config::LanguagePreference::parse(value).is_some());
        }
        let shown = |tr: Translator| {
            labels
                .iter()
                .map(|label| label.show(&tr).to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            shown(Translator::new(Language::En)),
            ["Automatic", "English", "Español"]
        );
        assert_eq!(
            shown(Translator::new(Language::Es)),
            ["Automático", "English", "Español"]
        );
        assert_eq!(Translator::new(Language::Es).text(field.label), "Idioma");
    }

    #[test]
    fn the_theme_row_never_flips_between_light_and_dark() {
        let row = categories(&[], &[])
            .into_iter()
            .flat_map(|c| c.fields)
            .find(|f| f.key == "theme")
            .unwrap();
        for name in kettle_config::Theme::POPULAR {
            let mut cfg = Config::default();
            cfg.theme_name = name.to_string();
            let dark = kettle_config::Theme::by_name(name).is_dark();
            for dir in [1, -1] {
                let next = next_value(&cfg, &row, dir);
                assert!(
                    kettle_config::Theme::POPULAR.contains(&next.as_str()),
                    "{next}"
                );
                assert_eq!(
                    kettle_config::Theme::by_name(&next).is_dark(),
                    dark,
                    "{name} -> {next}"
                );
            }
        }
    }

    #[test]
    fn choice_cycles_both_directions_and_wraps() {
        let cfg = Config::default(); // scrollbar default = auto
        let f = choice(
            Text::SettingsFieldScrollbar,
            "scrollbar",
            &["never", "auto", "always"],
            &[
                Label::Text(Text::SettingsValueHidden),
                Label::Text(Text::SettingsValueAutomatic),
                Label::Text(Text::SettingsValueAlways),
            ],
        );
        // forward from auto -> always
        assert_eq!(next_value(&cfg, &f, 1), "always");
        // backward from auto -> never
        assert_eq!(next_value(&cfg, &f, -1), "never");
    }

    #[test]
    fn number_steps_and_clamps() {
        let mut cfg = Config::default();
        cfg.font_size = 14.0;
        let f = number(Text::SettingsFieldFontSize, "font-size", 6, 72, 1, "px");
        assert_eq!(next_value(&cfg, &f, 1), "15");
        assert_eq!(next_value(&cfg, &f, -1), "13");
        assert_eq!(read(&cfg, &f, &EN), "14 px");
        // clamp at ceiling
        cfg.font_size = 72.0;
        assert_eq!(next_value(&cfg, &f, 1), "72");
        // clamp at floor
        cfg.font_size = 6.0;
        assert_eq!(next_value(&cfg, &f, -1), "6");

        // Config-valid values outside the catalogue's convenient range step
        // normally; neither arrow may snap them to the nearest boundary.
        cfg.background_opacity = 0.10;
        let opacity = number(
            Text::SettingsFieldBackgroundOpacity,
            "background-opacity",
            20,
            100,
            1,
            "%",
        );
        assert_eq!(next_value(&cfg, &opacity, -1), "0.09");
        assert_eq!(next_value(&cfg, &opacity, 1), "0.11");

        cfg.scrollback = 500_000;
        let scrollback = number(
            Text::SettingsFieldScrollbackLines,
            "scrollback",
            0,
            100_000,
            1_000,
            "",
        );
        assert_eq!(next_value(&cfg, &scrollback, -1), "499000");
        assert_eq!(next_value(&cfg, &scrollback, 1), "501000");

        cfg.scrollback_bytes = 4_000_000_000;
        let bytes = number(
            Text::SettingsFieldScrollbackMemory,
            "scrollback-bytes",
            0,
            1024,
            10,
            "MB",
        );
        assert_eq!(next_value(&cfg, &bytes, -1), "3990MB");
        assert_eq!(next_value(&cfg, &bytes, 1), "4010MB");
        cfg.scrollback_bytes = kettle_config::MAX_SCROLLBACK_BYTES;
        assert!(number_step_at_bound(&cfg, &bytes).1);
        cfg.scrollback_bytes = 500_000;
        assert!(!number_step_at_bound(&cfg, &bytes).0);
        assert_eq!(next_value(&cfg, &bytes, -1), "0MB");
        cfg.scrollback_bytes = 0;
        assert!(number_step_at_bound(&cfg, &bytes).0);

        cfg.update_check_interval_hours = 8_760;
        let updates = number(
            Text::SettingsFieldUpdateCheckInterval,
            "update-check-interval-hours",
            1,
            720,
            1,
            "h",
        );
        assert_eq!(next_value(&cfg, &updates, -1), "8759");
        assert_eq!(next_value(&cfg, &updates, 1), "8761");
    }

    #[test]
    fn opacity_round_trips_percent_to_float() {
        let mut cfg = Config::default();
        cfg.background_opacity = 0.99;
        let f = number(
            Text::SettingsFieldBackgroundOpacity,
            "background-opacity",
            20,
            100,
            1,
            "%",
        );
        assert_eq!(read(&cfg, &f, &EN), "99%");
        assert_eq!(next_value(&cfg, &f, -1), "0.98");
        assert_eq!(next_value(&cfg, &f, 1), "1.00");

        cfg.background_opacity = 1.0;
        assert_eq!(next_value(&cfg, &f, -1), "0.99");
    }
    #[test]
    fn builtin_theme_settings_display_keeps_configuration_identifiers() {
        let field = categories(&[], &[])
            .into_iter()
            .flat_map(|category| category.fields)
            .find(|field| field.key == "theme")
            .unwrap();
        for (identifier, label) in [
            ("Builtin Dark", "Oscuro integrado"),
            ("Builtin Light", "Claro integrado"),
        ] {
            let cfg = Config {
                theme_name: identifier.to_string(),
                ..Config::default()
            };
            assert_eq!(read(&cfg, &field, &ES), label);
            assert_eq!(read_choice(&cfg, "theme"), identifier);
        }
    }
}

#[cfg(test)]
#[path = "settings_nav_tests.rs"]
mod nav_tests;

#[cfg(test)]
mod search_tests {
    use super::*;
    use kettle_i18n::Language;
    use winit::keyboard::{Key, ModifiersState as Mods, NamedKey};
    const EN: Translator = Translator::new(Language::En);
    const ES: Translator = Translator::new(Language::Es);

    fn matches(query: &str, tr: &Translator) -> Vec<(usize, &'static str)> {
        let cats = categories(&[], &[]);
        let nav = SettingsNav {
            query: query.into(),
            ..Default::default()
        };
        nav.visible_fields(&cats, tr)
            .into_iter()
            .map(|(c, f)| (c, cats[c].fields[f].key))
            .collect()
    }

    #[test]
    fn settings_search_matches_labels_descriptions_keys_and_spanish_accents() {
        assert!(
            matches("FONT SIZE", &EN)
                .iter()
                .any(|(_, key)| *key == "font-size")
        );
        assert_eq!(matches("idle seconds", &EN), [(0, "cursor-blink-timeout")]);
        let graphics = categories(&[], &[])
            .iter()
            .position(|cat| cat.name == Text::SettingsCategoryGraphics)
            .unwrap();
        assert_eq!(
            matches("gpu-force-software", &EN),
            [(graphics, "gpu-force-software")]
        );
        assert_eq!(matches("gpu-device-id", &EN), [(graphics, "gpu")]);
        assert_eq!(matches("OPACIDAD", &ES), [(0, "background-opacity")]);
        assert_eq!(matches("tamano de la fuente", &ES), [(0, "font-size")]);
        assert_eq!(
            matches("tamaño de la fuente", &ES),
            matches("taman\u{303}o de la fuente", &ES)
        );
        assert!(matches("no-setting-could-match-this", &EN).is_empty());
    }

    /// Search finds the paste and clipboard rows by what a user would type,
    /// in both languages, and by their config keys.
    #[test]
    fn settings_search_finds_paste_protection_and_clipboard_access() {
        for (tr, query, key) in [
            (EN, "paste", "paste-protection"),
            (ES, "pegar", "paste-protection"),
            (EN, "clipboard", "osc52"),
            (ES, "portapapeles", "osc52"),
            (EN, "osc 52", "osc52"),
            (EN, "paste-protection", "paste-protection"),
        ] {
            assert!(
                matches(query, &tr).iter().any(|(_, found)| *found == key),
                "searching {query:?} does not find {key}"
            );
        }
    }

    #[test]
    fn settings_search_groups_across_categories_in_catalogue_order() {
        let results = matches("terminal", &EN);
        assert!(results.iter().any(|(cat, _)| *cat == 0));
        assert!(results.iter().any(|(cat, _)| *cat == 3));
        assert!(results.windows(2).all(|w| w[0].0 <= w[1].0));
        let cats = categories(&[], &[]);
        let nav = SettingsNav {
            category: 4,
            ..Default::default()
        };
        assert_eq!(nav.visible_fields(&cats, &EN).len(), cats[4].fields.len());
        assert!(
            nav.visible_fields(&cats, &EN)
                .iter()
                .all(|(cat, _)| *cat == 4)
        );
    }

    #[test]
    fn settings_search_category_shortcuts_preserve_focused_query() {
        let cats = categories(&[], &[]);
        let cfg = Config::default();
        let mut nav = SettingsNav::default();
        nav.focus_search();
        nav.query = "font".into();
        nav.reconcile(&cats, &cfg, &EN);
        assert_eq!(nav.category, 0);

        for (key, category) in [(NamedKey::PageDown, 1), (NamedKey::PageUp, 0)] {
            let key = Key::Named(key);
            for mods in [Mods::empty(), Mods::CONTROL | Mods::SHIFT] {
                assert_eq!(
                    nav.search_key(&cats, &cfg, &EN, &key, mods, true),
                    SearchRoute::Edit
                );
            }
            assert_eq!(
                nav.search_key(&cats, &cfg, &EN, &key, Mods::CONTROL, true),
                SearchRoute::Handled
            );
            assert!(nav.search_focused);
            assert_eq!(nav.query.text(), "font");
            assert_eq!(nav.category, category);
            assert_eq!(
                nav.visible_fields_for(&cats, &cfg, &EN),
                (0..cats[category].fields.len())
                    .map(|field| (category, field))
                    .collect::<Vec<_>>()
            );
        }
        nav.query.insert("-size", 64);
        nav.reconcile(&cats, &cfg, &EN);
        assert_eq!(nav.query.text(), "font-size");
        let fields = nav.visible_fields_for(&cats, &cfg, &EN);
        assert_eq!(fields.len(), 1);
        let (category, field) = fields[0];
        assert_eq!(cats[category].fields[field].key, "font-size");
    }

    #[test]
    fn settings_search_keyboard_focus_results_and_two_escapes() {
        let cats = categories(&[], &[]);
        let cfg = Config::default();
        for (macos, chord, other) in [
            (true, Mods::SUPER, Mods::CONTROL),
            (false, Mods::CONTROL, Mods::SUPER),
        ] {
            let mut nav = SettingsNav::default();
            assert_eq!(
                nav.search_key(&cats, &cfg, &EN, &Key::Character("f".into()), other, macos),
                SearchRoute::Pass
            );
            assert_eq!(
                nav.search_key(&cats, &cfg, &EN, &Key::Character("f".into()), chord, macos),
                SearchRoute::Handled
            );
            assert!(nav.search_focused);
            assert_eq!(
                nav.search_key(
                    &cats,
                    &cfg,
                    &EN,
                    &Key::Character("j".into()),
                    Mods::empty(),
                    macos
                ),
                SearchRoute::Edit
            );
            nav.query = "terminal".into();
            nav.reconcile(&cats, &cfg, &EN);
            let first = (nav.category, nav.field);
            assert_eq!(
                nav.search_key(
                    &cats,
                    &cfg,
                    &EN,
                    &Key::Named(NamedKey::ArrowDown),
                    Mods::empty(),
                    macos
                ),
                SearchRoute::Handled
            );
            assert!(!nav.search_focused);
            nav.search_key(
                &cats,
                &cfg,
                &EN,
                &Key::Named(NamedKey::ArrowDown),
                Mods::empty(),
                macos,
            );
            assert_ne!((nav.category, nav.field), first);
            assert_eq!(
                nav.search_key(
                    &cats,
                    &cfg,
                    &EN,
                    &Key::Named(NamedKey::Escape),
                    Mods::empty(),
                    macos
                ),
                SearchRoute::Handled
            );
            assert!(nav.query.is_empty());
            assert_eq!(
                nav.search_key(
                    &cats,
                    &cfg,
                    &EN,
                    &Key::Named(NamedKey::Escape),
                    Mods::empty(),
                    macos
                ),
                SearchRoute::Pass,
                "the normal Settings handler closes on the second Escape"
            );
        }
        let mut nav = SettingsNav::default();
        nav.search_key(
            &cats,
            &cfg,
            &EN,
            &Key::Character("/".into()),
            Mods::empty(),
            false,
        );
        assert!(nav.search_focused);
        nav.search_key(
            &cats,
            &cfg,
            &EN,
            &Key::Named(NamedKey::Enter),
            Mods::empty(),
            false,
        );
        assert!(!nav.search_focused);
        nav.search_focused = false;
        nav.search_key(
            &cats,
            &cfg,
            &EN,
            &Key::Character("/".into()),
            Mods::SHIFT,
            false,
        );
        assert!(
            nav.search_focused,
            "slash can require Shift on a keyboard layout"
        );
        nav.search_focused = false;
        let cfg = Config {
            vim_menu_nav: false,
            ..cfg
        };
        assert_eq!(
            nav.search_key(
                &cats,
                &cfg,
                &EN,
                &Key::Character("/".into()),
                Mods::empty(),
                false
            ),
            SearchRoute::Pass
        );
    }

    #[test]
    fn settings_hits_focus_search_categories_and_filtered_chips() {
        let cats = categories(&[], &[]);
        let cfg = Config::default();
        let mut nav = SettingsNav::default();
        nav.apply_hit(&cats, &cfg, &EN, kettle_render::SettingsHit::Search);
        assert!(nav.search_focused);
        nav.query = "gpu".into();
        let fields = nav.visible_fields(&cats, &EN);
        let index = fields
            .iter()
            .position(|&(c, f)| cats[c].fields[f].key == "gpu-backend")
            .unwrap();
        let target = nav
            .apply_hit(&cats, &cfg, &EN, kettle_render::SettingsHit::Field(index))
            .unwrap();
        assert_eq!(cats[target.0].fields[target.1].key, "gpu-backend");
        assert_eq!((nav.category, nav.field), target);
        assert!(!nav.search_focused);
        let background = cats
            .iter()
            .position(|cat| cat.name == Text::SettingsCategoryBackground)
            .unwrap();
        nav.apply_hit(
            &cats,
            &cfg,
            &EN,
            kettle_render::SettingsHit::Category(background),
        );
        assert_eq!(nav.category, background);
        assert!(nav.query.is_empty());
        let image = cats[background]
            .fields
            .iter()
            .position(|f| f.key == "background-image")
            .unwrap();
        assert!(
            nav.apply_hit(&cats, &cfg, &EN, kettle_render::SettingsHit::Field(image))
                .is_none()
        );
        assert_ne!(nav.field, image, "disabled rows cannot take focus");
    }

    #[test]
    fn settings_pointer_paging_updates_navigation_until_both_ends_are_reachable() {
        let cats = categories(&[], &[]);
        let cfg = Config::default();
        for wheel in [false, true] {
            let mut nav = SettingsNav::default();
            let mut set = kettle_render::SettingsOverlay {
                categories: cats.iter().map(|cat| EN.text(cat.name).into()).collect(),
                ..Default::default()
            };
            for forward in [true, false] {
                for _ in 0..cats.len() {
                    set.active_category = nav.category;
                    let layout =
                        kettle_render::settings_layout(&set, (8.0, 16.0), (800.0, 600.0), 8.0, 1.0);
                    let arrow = if forward {
                        layout.category_next
                    } else {
                        layout.category_previous
                    };
                    let Some((target, rect)) = arrow else {
                        break;
                    };
                    let hit = layout.pointer_hit(
                        (rect.0 + 1.0, rect.1 + 1.0),
                        wheel.then_some(if forward { -1 } else { 1 }),
                    );
                    nav.apply_hit(&cats, &cfg, &EN, hit);
                    assert_eq!(nav.category, target);
                    assert!(nav.field < cats[target].fields.len());
                    set.active_category = nav.category;
                    assert!(
                        kettle_render::settings_layout(&set, (8.0, 16.0), (800.0, 600.0), 8.0, 1.0)
                            .category_rects[target]
                            .is_some()
                    );
                }
                let layout =
                    kettle_render::settings_layout(&set, (8.0, 16.0), (800.0, 600.0), 8.0, 1.0);
                let end = if forward { cats.len() - 1 } else { 0 };
                assert!(layout.category_rects[end].is_some());
            }
        }
    }

    #[test]
    fn settings_every_field_has_short_english_and_spanish_descriptions() {
        for cat in categories(&[], &[]) {
            for field in cat.fields {
                let key = description(&field);
                let en = EN.text(key);
                let es = ES.text(key);
                assert!(!en.is_empty() && !es.is_empty(), "{}", field.key);
                assert!(en.chars().count() <= 70, "{}: {en}", field.key);
                assert!(
                    kettle_render::display_width(es) <= 76,
                    "{}: {es}",
                    field.key
                );
                assert_ne!(en, es, "{}", field.key);
            }
        }
    }

    /// Some sessions cannot blur a window: GNOME, X11 (KDE Plasma's
    /// included) and Windows without its backdrop. The Window blur switch
    /// then reads Unavailable instead of On, and its description says why
    /// and names the saved setting, so neither the switch nor the screen
    /// reader claims an effect the window does not show. While a Wayland
    /// compositor is still being asked it reads Checking, never On first.
    /// Every other row keeps its own value and description.
    #[test]
    fn unavailable_blur_is_explained_beside_its_switch() {
        let cats = categories(&[], &[]);
        let fields: Vec<&Field> = cats.iter().flat_map(|c| &c.fields).collect();
        let blur = fields.iter().find(|f| f.key == "window-blur").unwrap();
        let cfg = Config::default();
        assert!(
            cfg.window_blur,
            "Checking and Unavailable describe a saved On"
        );
        for tr in [EN, ES] {
            assert_eq!(
                row_description(blur, BlurState::Available, &cfg, &tr),
                tr.text(description(blur))
            );
            assert_eq!(
                row_description(blur, BlurState::Checking, &cfg, &tr),
                tr.text(description(blur))
            );
            assert_eq!(
                row_value(blur, BlurState::Available, &cfg, &tr),
                tr.text(Text::SettingsValueOn)
            );
        }
        assert_eq!(
            row_description(blur, BlurState::Unavailable, &cfg, &EN),
            "This session cannot blur; saved setting: On. Opacity still applies."
        );
        for (saved, expected) in [
            (
                true,
                "Esta sesión no desenfoca (guardado: Activado); la opacidad sí se aplica.",
            ),
            (
                false,
                "Esta sesión no desenfoca (guardado: Desactivado); la opacidad sí se aplica.",
            ),
        ] {
            let cfg = Config {
                window_blur: saved,
                ..Config::default()
            };
            let note = row_description(blur, BlurState::Unavailable, &cfg, &ES);
            assert!(kettle_render::display_width(&note) <= 76, "{saved}: {note}");
            assert_eq!(note, expected);
        }
        assert!(
            row_description(blur, BlurState::Unavailable, &cfg, &EN)
                .chars()
                .count()
                <= 75
        );
        assert_eq!(
            row_value(blur, BlurState::Unavailable, &cfg, &EN),
            "Unavailable"
        );
        assert_eq!(
            row_value(blur, BlurState::Unavailable, &cfg, &ES),
            "No disponible"
        );
        assert_eq!(row_value(blur, BlurState::Checking, &cfg, &EN), "Checking…");
        assert_eq!(
            row_value(blur, BlurState::Checking, &cfg, &ES),
            "Comprobando…"
        );
        for field in fields.iter().filter(|f| f.key != "window-blur") {
            for state in [BlurState::Checking, BlurState::Unavailable] {
                assert_eq!(
                    row_description(field, state, &cfg, &EN),
                    EN.text(description(field)),
                    "{}",
                    field.key
                );
                assert_eq!(
                    row_value(field, state, &cfg, &EN),
                    read(&cfg, field, &EN),
                    "{}",
                    field.key
                );
            }
        }
    }

    /// Reset covers a row only where `default_value` does and the row
    /// applies now; it can act only where the value differs from the
    /// default, and it names that default as the row shows values.
    #[test]
    fn reset_state_follows_the_rows_default_and_applicability() {
        let cats = categories(&[], &[]);
        let field = |key: &str| {
            cats.iter()
                .flat_map(|c| &c.fields)
                .find(|f| f.key == key)
                .unwrap()
                .clone()
        };
        let font = field("font-size");
        let mut cfg = Config::default();
        assert_eq!(reset_state(&cfg, &font), Some(false));
        cfg.font_size += 2.0;
        assert_eq!(reset_state(&cfg, &font), Some(true));
        assert_eq!(
            default_display(&font, &EN).as_deref(),
            Some(read(&Config::default(), &font, &EN).as_str())
        );
        assert_eq!(reset_state(&cfg, &field("theme")), None);
        assert_eq!(default_display(&field("theme"), &EN), None);
        // The blink timeout does not apply while the cursor does not blink.
        let timeout = field("cursor-blink-timeout");
        cfg.cursor_blink_timeout += 5;
        assert_eq!(reset_state(&cfg, &timeout), Some(true));
        cfg.cursor_blink = false;
        assert_eq!(reset_state(&cfg, &timeout), None);
    }

    /// Only a primary click on Reset resets. A secondary click or a wheel
    /// notch over the chip acts on its row as anywhere else on it.
    #[test]
    fn only_a_primary_click_on_reset_resets() {
        assert_eq!(reset_pointer(true, 1), ResetPointer::Reset);
        assert_eq!(reset_pointer(true, -1), ResetPointer::Row);
        assert_eq!(reset_pointer(false, 1), ResetPointer::Row);
        assert_eq!(reset_pointer(false, -1), ResetPointer::Row);
    }

    /// A row's control is sized for the widest value it can show in the
    /// UI's language, so stepping it never resizes it.
    #[test]
    fn value_columns_cover_every_value_a_row_can_show() {
        let cats = categories(&[], &[]);
        let cfg = Config::default();
        for tr in [EN, ES] {
            for field in cats.iter().flat_map(|c| &c.fields) {
                let cols = field_value_cols(&cfg, field, &tr);
                for dir in [1, -1] {
                    let mut seen = cfg.clone();
                    for _ in 0..40 {
                        let next = next_value(&seen, field, dir);
                        if next.is_empty() {
                            break;
                        }
                        seen = Config::parse_text(&format!("{} = {next}", field.key));
                        assert!(
                            kettle_render::display_width(&read(&seen, field, &tr)) <= cols,
                            "{:?} {}: {:?} wider than {cols}",
                            tr.language(),
                            field.key,
                            read(&seen, field, &tr)
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod control_size_tests {
    use super::*;
    use kettle_i18n::Language;

    #[test]
    fn description_budget_and_capture_prompts_fit_settings_layout() {
        let cfg = Config::default();
        let cats = categories(&[], &[]);
        let (cw, line) = (8.4_f32, 17.5_f32);
        for language in [Language::En, Language::Es] {
            let tr = Translator::new(language);
            for (prompt, surface) in [Text::SettingsPressChord, Text::SettingsCaptureNeedsModifier]
                .into_iter()
                .flat_map(|prompt| [(1280.0_f32, 820.0_f32), (640.0, 820.0)].map(|s| (prompt, s)))
            {
                let prompt = tr.text(prompt);
                assert!(prompt.contains("Esc"), "{language:?}: {prompt}");
                for field in cats
                    .iter()
                    .flat_map(|cat| &cat.fields)
                    .filter(|f| is_keybind(f))
                {
                    let set = kettle_render::SettingsOverlay {
                        rows: vec![kettle_render::SettingsRow {
                            label: tr.text(field.label).into(),
                            value: prompt.into(),
                            description: tr.text(description(field)).into(),
                            control: kettle_render::SettingsControl::Value,
                            reset: reset_state(&cfg, field),
                            ..Default::default()
                        }],
                        reset_label: tr.text(Text::SettingsResetButton).into(),
                        ..Default::default()
                    };
                    let layout = kettle_render::settings_layout(&set, (cw, line), surface, cw, 1.0);
                    let context = format!("{language:?} {surface:?} {}", field.key);
                    if surface.0 == 1280.0 {
                        let cols = (layout.rows[0].description_rect.2 / cw).floor() as usize;
                        assert!(cols >= 76, "{context}: description has {cols} columns");
                    }
                    let value_rect = kettle_render::settings_value_rect(
                        &set, cw, line, surface.0, surface.1, cw, 1.0,
                    );
                    let cols = (value_rect.2 / cw).floor() as usize;
                    assert!(
                        kettle_render::display_width(prompt) <= cols,
                        "{context}: {prompt} in {cols} columns"
                    );
                }
            }
        }
    }

    /// Each row as the projection builds it, showing its widest value.
    fn widest_rows(cfg: &Config, tr: &Translator) -> Vec<(String, kettle_render::SettingsRow)> {
        categories(&[], &[])
            .iter()
            .flat_map(|c| c.fields.iter())
            .filter(|f| !is_keybind(f) && !is_text(f))
            .map(|f| {
                let cols = field_value_cols(cfg, f, tr);
                let control = match f.kind {
                    FieldKind::Toggle => kettle_render::SettingsControl::Toggle(true),
                    FieldKind::Choice { .. } | FieldKind::ChoiceOwned { .. } => {
                        kettle_render::SettingsControl::Choice
                    }
                    FieldKind::Number { .. } => kettle_render::SettingsControl::Number,
                    _ => kettle_render::SettingsControl::Value,
                };
                (
                    f.key.to_string(),
                    kettle_render::SettingsRow {
                        label: tr.text(f.label).into(),
                        value: "x".repeat(cols),
                        control,
                        value_cols: cols,
                        reset: Some(true),
                        ..Default::default()
                    },
                )
            })
            .collect()
    }

    /// Where blur is always available (macOS), the Window blur switch is as
    /// wide as every other switch, rather than sized for an Unavailable it
    /// cannot show. Elsewhere it keeps room for every state it can show.
    #[test]
    fn window_blur_is_sized_for_the_states_its_platform_shows() {
        let cats = categories(&[], &[]);
        let field = |key: &str| {
            cats.iter()
                .flat_map(|c| &c.fields)
                .find(|f| f.key == key)
                .unwrap()
        };
        let cfg = Config::default();
        for language in [Language::En, Language::Es] {
            let tr = Translator::new(language);
            let switch = field_value_cols_on(&cfg, field("cursor-blink"), &tr, "macos");
            assert_eq!(
                field_value_cols_on(&cfg, field("window-blur"), &tr, "macos"),
                switch,
                "{language:?}"
            );
            for os in ["linux", "windows"] {
                assert!(
                    field_value_cols_on(&cfg, field("window-blur"), &tr, os)
                        >= kettle_render::display_width(tr.text(Text::SettingsValueUnavailable)),
                    "{language:?} {os}"
                );
            }
        }
    }

    /// The Window blur switch keeps one width through every state it can
    /// show here (On, Off, and where they occur Checking… and Unavailable)
    /// in English and Spanish, so a Wayland probe or an unavailable session
    /// never moves its edge or the Reset chip beside it.
    #[test]
    fn window_blur_keeps_one_width_through_its_states() {
        let cats = categories(&[], &[]);
        let blur = cats
            .iter()
            .flat_map(|c| &c.fields)
            .find(|f| f.key == "window-blur")
            .unwrap();
        for language in [Language::En, Language::Es] {
            let tr = Translator::new(language);
            for surface in [(1280.0_f32, 820.0_f32), (640.0, 820.0)] {
                let mut chips = Vec::new();
                for saved in [true, false] {
                    let cfg = Config {
                        window_blur: saved,
                        ..Config::default()
                    };
                    for &state in blur_states(std::env::consts::OS) {
                        let set = kettle_render::SettingsOverlay {
                            rows: vec![kettle_render::SettingsRow {
                                label: tr.text(blur.label).into(),
                                value: row_value(blur, state, &cfg, &tr),
                                control: kettle_render::SettingsControl::Toggle(saved),
                                unavailable: state != BlurState::Available,
                                value_cols: field_value_cols(&cfg, blur, &tr),
                                reset: Some(!saved),
                                ..Default::default()
                            }],
                            reset_label: tr.text(Text::SettingsResetButton).into(),
                            ..Default::default()
                        };
                        let layout =
                            kettle_render::settings_layout(&set, (8.4, 17.5), surface, 8.4, 1.0);
                        chips.push((saved, state, layout.rows[0].chip_rect));
                    }
                }
                let first = chips[0].2;
                for (saved, state, chip) in &chips {
                    assert_eq!(
                        *chip, first,
                        "{language:?} {surface:?} saved {saved} {state:?}"
                    );
                }
            }
        }
    }

    /// Every row's widest value, in English and Spanish, shows whole in the
    /// default window (1280x820 at the 14 px font's 8.4x17.5 cell). In the
    /// narrow one (640x820) it does wherever it fits beside the whole label,
    /// and elsewhere keeps about half the row. Switches hold no words and
    /// keep their one fixed track. Every changed row keeps a Reset chip in
    /// both, its word or its icon.
    #[test]
    fn longest_values_stay_whole_where_they_fit() {
        let cfg = Config::default();
        let (cw, line) = (8.4_f32, 17.5_f32);
        for language in [Language::En, Language::Es] {
            let tr = Translator::new(language);
            for (surface, all_fit) in [((1280.0, 820.0), true), ((640.0, 820.0), false)] {
                for (key, row) in widest_rows(&cfg, &tr) {
                    let set = kettle_render::SettingsOverlay {
                        rows: vec![row.clone()],
                        reset_label: tr.text(Text::SettingsResetButton).into(),
                        ..Default::default()
                    };
                    let layout = kettle_render::settings_layout(&set, (cw, line), surface, cw, 1.0);
                    let geometry = &layout.rows[0];
                    let chip = geometry.chip_rect;
                    let context = format!("{language:?} {surface:?} {key}");
                    assert!(geometry.reset.is_some(), "{context}: no Reset");
                    if let kettle_render::SettingsControl::Toggle(_) = row.control {
                        // A switch shows symbols, not its words: every one is
                        // the same fixed track, whatever its widest value.
                        let (w, h) = kettle_render::settings_switch_size(
                            kettle_render::settings_control_height(line),
                        );
                        assert_eq!((chip.2, chip.3), (w, h), "{context}");
                        continue;
                    }
                    let arrows = if matches!(
                        row.control,
                        kettle_render::SettingsControl::Choice
                            | kettle_render::SettingsControl::Number
                    ) {
                        4
                    } else {
                        0
                    };
                    let need = (row.value_cols + arrows) as f32 * cw;
                    let fits = need <= chip.2 - 8.0 + 0.01;
                    let inner = geometry.rect.2;
                    let label = kettle_render::display_width(&row.label) as f32 * cw;
                    if all_fit || label + 18.0 + need + 20.0 <= inner {
                        assert!(fits, "{context}: {need} in {chip:?}");
                    } else {
                        assert!(chip.2 >= inner * 0.48 - 0.01, "{context}");
                    }
                }
            }
        }
    }

    #[test]
    fn parse_number_input_clamps_accepts_suffixes_and_rejects_junk() {
        let cats = categories(&[], &[]);
        let nums: Vec<_> = cats
            .iter()
            .flat_map(|c| c.fields.iter())
            .filter(|f| is_number(f))
            .collect();
        assert_eq!(nums.len(), 11);
        let field = |key: &str| *nums.iter().find(|f| f.key == key).unwrap();
        for f in &nums {
            let FieldKind::Number {
                min, max, suffix, ..
            } = f.kind
            else {
                unreachable!()
            };
            assert_eq!(
                parse_number_input(f, "-99999999999999999999"),
                Some(write_number(f.key, min, suffix)),
                "{}",
                f.key
            );
            assert_eq!(
                parse_number_input(f, "99999999999999999999"),
                Some(write_number(f.key, max, suffix)),
                "{}",
                f.key
            );
        }
        assert_eq!(write_number("quick-terminal-size", 0, "%"), "1");
        assert_eq!(write_number("quick-terminal-size", 250, "%"), "100");
        let cfg = Config {
            background_opacity: 0.86,
            scrollback: kettle_config::INFINITE_SCROLLBACK,
            scrollback_bytes: 500_000,
            ..Default::default()
        };
        assert_eq!(
            number_edit_initial(&cfg, field("background-opacity")),
            Some("86".into())
        );
        assert_eq!(
            number_edit_initial(&cfg, field("scrollback")),
            Some("0".into())
        );
        assert_eq!(
            number_edit_initial(&cfg, field("scrollback-bytes")),
            Some("<1".into())
        );
        let huge = format!("1{}.0", "0".repeat(400));
        assert_eq!(
            parse_number_input(field("font-size"), &huge),
            Some("72".into())
        );
        assert_eq!(
            parse_number_input(field("font-size"), &format!("-{huge}")),
            Some("6".into())
        );
        assert_eq!(
            number_step_at_bound(
                &Config {
                    background_opacity: 1.0,
                    ..Default::default()
                },
                field("background-opacity")
            ),
            (false, true)
        );
        for (key, raw, want) in [
            ("background-opacity", "85%", Some("0.85")),
            ("background-opacity", "0.85", Some("0.85")),
            ("background-opacity", "1.0", Some("1.00")),
            ("background-opacity", "1", Some("1.00")),
            ("background-opacity", "1%", Some("0.20")),
            ("background-opacity", "0,5", Some("0.50")),
            ("background-opacity", "0,500", Some("0.50")),
            ("background-opacity", "1,0", Some("1.00")),
            ("background-opacity", "0.85%", Some("0.20")),
            ("background-opacity", "0.0", Some("0.20")),
            ("background-opacity", "5", Some("0.20")),
            ("background-opacity", "150", Some("1.00")),
            ("font-size", " 16 PX ", Some("16")),
            ("font-size", "15.6", Some("16")),
            ("font-size", "14,5", Some("15")),
            ("scrollback", "10,000", Some("10000")),
            ("scrollback", "25_000", Some("25000")),
            ("scrollback", "1,000.0", Some("1000")),
            ("scrollback", "1,23,45", None),
            ("scrollback", ",5", None),
            ("scrollback", "0", Some("0")),
            ("scrollback-bytes", "512 mb", Some("512MB")),
            ("cursor-blink-timeout", "45s", Some("45")),
            ("update-check-interval-hours", "24H", Some("24")),
            ("quick-terminal-size", "40%", Some("40")),
            ("background-opacity", "", None),
            ("background-opacity", "%", None),
            ("background-opacity", "abc", None),
            ("background-opacity", "1.0e2", None),
            ("background-opacity", "1..2", None),
            ("background-opacity", "--5", None),
            ("background-opacity", "NaN", None),
        ] {
            assert_eq!(
                parse_number_input(field(key), raw).as_deref(),
                want,
                "{key} <- {raw:?}"
            );
        }
    }
}

#[cfg(test)]
mod restore_scrollback_tests {
    use super::*;

    #[test]
    fn sessions_fields_read_and_edit_output_policy() {
        let tr = Translator::new(kettle_i18n::Language::Es);
        let categories = categories(&[], &[]);
        let sessions = categories
            .iter()
            .find(|cat| cat.name == Text::SettingsCategorySessions)
            .unwrap();
        let cfg =
            Config::parse_text("restore-scrollback-lines = 4321\nrestore-scrollback-remote = true");
        let lines = sessions
            .fields
            .iter()
            .find(|f| f.key == "restore-scrollback-lines")
            .unwrap();
        assert_eq!(read(&cfg, lines, &tr), "4321");
        assert_eq!(write_number(lines.key, -1, ""), "0");
        assert_eq!(write_number(lines.key, 20_000, ""), "10000");
        let remote = sessions
            .fields
            .iter()
            .find(|f| f.key == "restore-scrollback-remote")
            .unwrap();
        assert_eq!(read(&cfg, remote, &tr), tr.text(Text::SettingsValueOn));
        assert_eq!(sessions.fields.len(), 3);
    }

    #[test]
    fn appearance_choices_round_trip_modes_and_localize() {
        let categories = categories(&[], &[]);
        let field = categories
            .iter()
            .flat_map(|category| &category.fields)
            .find(|field| field.key == "theme-mode")
            .unwrap();
        for (mode, next, label) in [
            (kettle_config::ThemeMode::Auto, "light", "Follow system"),
            (kettle_config::ThemeMode::Light, "dark", "Light"),
            (kettle_config::ThemeMode::Dark, "explicit", "Dark"),
            (kettle_config::ThemeMode::Explicit, "auto", "Fixed theme"),
        ] {
            let cfg = Config {
                theme_mode: mode,
                ..Config::default()
            };
            assert_eq!(read(&cfg, field, &Translator::default()), label);
            assert_eq!(next_value(&cfg, field, 1), next);
            let spanish = Translator::new(kettle_i18n::Language::Es);
            assert_ne!(read(&cfg, field, &spanish), label);
        }
    }
}

#[cfg(test)]
mod hierarchy_tests {
    use super::*;

    #[test]
    fn settings_catalogue_sections_keep_every_field_in_order() {
        let cats = categories(&[], &[]);
        for (name, starts, keys) in [
            (
                Text::SettingsCategoryAppearance,
                vec![0, 5, 9],
                vec![
                    "theme-mode",
                    "theme",
                    "minimum-contrast",
                    "font-family",
                    "font-size",
                    "background-opacity",
                    "window-blur",
                    "window-padding-x",
                    "show-titlebar",
                    "cursor-style",
                    "cursor-unfocused-style",
                    "cursor-blink",
                    "cursor-blink-timeout",
                ],
            ),
            (
                Text::SettingsCategoryBehavior,
                vec![0, 6, 9, 13],
                vec![
                    "language",
                    "bell",
                    "completion-overlay",
                    "update-policy",
                    "update-check-interval-hours",
                    "ask-before-closing",
                    "focus",
                    "mouse-hide-while-typing",
                    "vim-menu-nav",
                    "scrollbar",
                    "scrollbar-width",
                    "scrollback",
                    "scrollback-bytes",
                    "copy-on-select",
                    "copy-trim-whitespace",
                    "paste-protection",
                    "osc52",
                ],
            ),
            (
                Text::SettingsCategoryKeybinds,
                vec![0, 9, 15, 23, 26, 29],
                vec![
                    "split_right",
                    "split_down",
                    "close_pane",
                    "toggle_zoom",
                    "goto_split:left",
                    "goto_split:right",
                    "goto_split:up",
                    "goto_split:down",
                    "equalize_splits",
                    "new_tab",
                    "close_tab",
                    "next_tab",
                    "previous_tab",
                    "new_window",
                    "close_window",
                    "start_search",
                    "command_palette",
                    "open_settings",
                    "open_theme_picker",
                    "new_ssh",
                    "hint_mode",
                    "toggle_vi_mode",
                    "reload_config",
                    "jump_to_prompt_prev",
                    "jump_to_prompt_next",
                    "clear_scrollback",
                    "increase_font_size",
                    "decrease_font_size",
                    "reset_font_size",
                    "copy",
                    "paste",
                    "select_all",
                ],
            ),
        ] {
            let cat = cats.iter().find(|cat| cat.name == name).unwrap();
            assert_eq!(
                cat.fields.iter().map(|field| field.key).collect::<Vec<_>>(),
                keys
            );
            assert_eq!(
                cat.groups
                    .iter()
                    .map(|(_, start)| *start)
                    .collect::<Vec<_>>(),
                starts
            );
            for lang in [kettle_i18n::Language::En, kettle_i18n::Language::Es] {
                let tr = Translator::new(lang);
                let names: Vec<_> = cat
                    .groups
                    .iter()
                    .map(|(heading, _)| tr.text(*heading))
                    .collect();
                assert!(
                    names
                        .iter()
                        .all(|name| kettle_render::display_width(name) <= 20)
                );
                assert_eq!(
                    names
                        .iter()
                        .collect::<std::collections::BTreeSet<_>>()
                        .len(),
                    names.len()
                );
            }
            assert_eq!(
                cat.fields
                    .iter()
                    .map(|field| field.key)
                    .collect::<std::collections::BTreeSet<_>>()
                    .len(),
                keys.len()
            );
        }
        assert!(
            cats.iter()
                .filter(|cat| cat.fields.len() <= 6)
                .all(|cat| cat.groups.is_empty())
        );
    }
}

#[cfg(test)]
mod hierarchy_geometry_tests {
    use super::*;
    use kettle_i18n::Language;

    fn appearance(tr: &Translator) -> kettle_render::SettingsOverlay {
        let cats = categories(&[], &[]);
        let cat = &cats[0];
        let cfg = Config::default();
        kettle_render::SettingsOverlay {
            categories: cats.iter().map(|cat| tr.text(cat.name).into()).collect(),
            title: tr.text(cat.name).into(),
            hints: [
                ("↑↓/jk", Text::SettingsHintField),
                ("←→/hl", Text::SettingsHintChange),
                ("g/G", Text::SettingsHintEnds),
                ("Del", Text::SettingsHintReset),
                ("Tab", Text::SettingsHintCategory),
                ("Esc", Text::SettingsHintClose),
            ]
            .into_iter()
            .map(|(key, action)| (key.into(), tr.text(action).into()))
            .collect(),
            reset_label: tr.text(Text::SettingsResetButton).into(),
            rows: cat
                .fields
                .iter()
                .enumerate()
                .map(|(i, field)| kettle_render::SettingsRow {
                    label: tr.text(field.label).into(),
                    description: tr.text(description(field)).into(),
                    value: read(&cfg, field, tr),
                    reset: reset_state(&cfg, field),
                    group: cat
                        .groups
                        .iter()
                        .rev()
                        .find(|(_, first)| *first <= i)
                        .map_or(String::new(), |(heading, _)| tr.text(*heading).into()),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn settings_half_pages_round_trip_and_clamp() {
        use winit::keyboard::{Key, ModifiersState};

        let tr = Translator::new(Language::En);
        let cats = categories(&[], &[]);
        let cfg = Config {
            cursor_blink: true,
            ..Config::default()
        };
        let last = cats[0].fields.len() - 1;
        let mut set = appearance(&tr);
        let mut press = |nav: &mut SettingsNav, key: &str| {
            set.focused_row = nav.field;
            set.footer_note = matches!(
                cats[nav.category].fields[nav.field].key,
                "background-opacity" | "window-blur"
            )
            .then(|| tr.text(Text::SettingsNoteBlur).into());
            let key = Key::Character(key.into());
            let mods = ModifiersState::CONTROL;
            let mut paging = set.clone();
            prepare_paging_overlay(
                &mut paging,
                crate::list_keys::list_move(&key, mods, cfg.vim_menu_nav),
            );
            let layout =
                kettle_render::settings_layout(&paging, (7.8, 16.25), (1304.0, 776.0), 7.8, 1.0);
            nav.visible_rows = layout.rows.len();
            let Some(RowCommand::Move(to)) = row_command(&key, mods, cfg.vim_menu_nav) else {
                panic!("Ctrl+{key:?} must move focus");
            };
            nav.move_focus(&cats, &cfg, to);
            nav.field
        };
        let mut nav = SettingsNav::default();
        for (start, first, middle, second) in [
            (0, "d", 5, "u"),
            (1, "d", 6, "u"),
            (2, "d", 7, "u"),
            (5, "u", 0, "d"),
            (6, "u", 1, "d"),
            (7, "u", 2, "d"),
        ] {
            nav.field = start;
            assert_eq!(press(&mut nav, first), middle, "Ctrl+{first} from {start}");
            assert_eq!(press(&mut nav, second), start, "round trip from {start}");
        }
        nav.field = 1;
        assert_eq!(press(&mut nav, "u"), 0);
        assert_eq!(press(&mut nav, "u"), 0);
        nav.field = last - 1;
        assert_eq!(press(&mut nav, "d"), last);
        assert_eq!(press(&mut nav, "d"), last);
    }

    #[test]
    fn settings_reference_frames_keep_the_catalogue_rows_in_both_languages_and_scales() {
        for language in [Language::En, Language::Es] {
            let tr = Translator::new(language);
            let set = appearance(&tr);
            for (font, frames) in [
                (
                    13.0,
                    [
                        ((1600.0, 968.0), 13),
                        ((1280.0, 820.0), 10),
                        ((640.0, 820.0), 9),
                    ],
                ),
                (
                    14.0,
                    [
                        ((1600.0, 968.0), 12),
                        ((1280.0, 820.0), 10),
                        ((640.0, 820.0), 8),
                    ],
                ),
            ] {
                for (surface, rows) in frames {
                    for scale in [1.0, 2.0] {
                        let layout = kettle_render::settings_layout(
                            &set,
                            (font * 0.6 * scale, font * 1.25 * scale),
                            (surface.0 * scale, surface.1 * scale),
                            font * 0.6 * scale,
                            scale,
                        );
                        assert_eq!(
                            layout.rows.len(),
                            rows,
                            "{language:?} font={font} surface={surface:?} {scale}x"
                        );
                        assert_eq!(layout.groups.len(), if surface.0 == 640.0 { 2 } else { 3 });
                        assert_eq!(layout.sidebar_hints, surface.0 >= 1280.0);
                        if surface.0 == 1280.0 {
                            assert!(
                                (layout.rows[0].description_rect.2 / layout.text_cw).floor()
                                    >= 76.0
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn settings_moved_rows_focus_adjust_reset_and_select_the_right_capture_action() {
        let cats = categories(&[], &[]);
        let tr = Translator::new(Language::En);
        let mut nav = SettingsNav::default();
        let cfg = Config::default();
        for (key, position) in [("show-titlebar", 8), ("toggle_zoom", 3)] {
            assert!(nav.focus_key(&cats, key));
            assert_eq!(nav.field, position);
            let projection = nav.visible_fields(&cats, &tr);
            let index = projection
                .iter()
                .position(|pair| *pair == (nav.category, nav.field))
                .unwrap();
            let focused = nav
                .apply_hit(&cats, &cfg, &tr, kettle_render::SettingsHit::Field(index))
                .unwrap();
            let field = &cats[focused.0].fields[focused.1];
            assert_eq!(field.key, key);
            if key == "show-titlebar" {
                let value = next_value(&cfg, field, 1);
                let changed = Config::parse_text(&format!("{key} = {value}"));
                assert_eq!(read(&changed, field, &tr), tr.text(Text::SettingsValueOff));
                assert_eq!(reset_state(&changed, field), Some(true));
                let reset = nav
                    .apply_hit(
                        &cats,
                        &changed,
                        &tr,
                        kettle_render::SettingsHit::Reset(index),
                    )
                    .unwrap();
                assert_eq!(cats[reset.0].fields[reset.1].key, key);
                let restored =
                    Config::parse_text(&format!("{key} = {}", default_value(field).unwrap()));
                assert_eq!(reset_state(&restored, field), Some(false));
            } else {
                assert!(is_keybind(field));
                assert_eq!(keybind_action(field), Some("toggle_zoom"));
                assert_eq!(reset_state(&cfg, field), Some(false));
                let rebound = Config::parse_text(
                    "keybind = ctrl+shift+x=unbind\nkeybind = ctrl+alt+z=toggle_zoom",
                );
                assert_eq!(reset_state(&rebound, field), Some(true));
                let unbound = Config::parse_text("keybind = ctrl+shift+x=unbind");
                assert_eq!(reset_state(&unbound, field), Some(true));
            }
            nav.query = if key == "show-titlebar" {
                "show-titlebar"
            } else {
                "toggle_zoom"
            }
            .into();
            nav.reconcile(&cats, &cfg, &tr);
            assert_eq!(nav.visible_fields_for(&cats, &cfg, &tr), vec![focused]);
            assert_eq!(nav.focus_result(&cats, &cfg, &tr, 0), Some(focused));
        }
    }

    #[test]
    fn keybinds_search_matches_bound_chords_and_unbound_labels() {
        let cats = categories(&[], &[]);
        let mut nav = SettingsNav::default();
        let default_cfg = Config::default();

        // Default bound chord searches find their action row in EN and ES.
        nav.query = "ctrl+shift+x".into();
        let tr_en = Translator::new(Language::En);
        let hits = nav.visible_fields_for(&cats, &default_cfg, &tr_en);
        assert!(
            hits.iter()
                .any(|&(c, f)| cats[c].fields[f].key == "toggle_zoom"),
            "searching by Ctrl+Shift+X should match toggle_zoom"
        );

        // Custom rebound chord and Unbound label both match live config state.
        let custom_cfg = Config::parse_text(
            "keybind = ctrl+shift+x=unbind\nkeybind = ctrl+alt+z=toggle_zoom\nkeybind = f11=unbind",
        );
        nav.query = if cfg!(target_os = "macos") {
            "ctrl+opt+z"
        } else {
            "ctrl+alt+z"
        }
        .into();
        let custom_hits = nav.visible_fields_for(&cats, &custom_cfg, &tr_en);
        assert!(
            custom_hits
                .iter()
                .any(|&(c, f)| cats[c].fields[f].key == "toggle_zoom")
        );

        let unbound_cfg = Config::parse_text("keybind = ctrl+shift+x=unbind");
        nav.query = "unbound".into();
        let unbound_en = nav.visible_fields_for(&cats, &unbound_cfg, &tr_en);
        assert!(
            unbound_en
                .iter()
                .any(|&(c, f)| cats[c].fields[f].key == "toggle_zoom")
        );

        let tr_es = Translator::new(Language::Es);
        nav.query = "sin asignar".into();
        let unbound_es = nav.visible_fields_for(&cats, &unbound_cfg, &tr_es);
        assert!(
            unbound_es
                .iter()
                .any(|&(c, f)| cats[c].fields[f].key == "toggle_zoom")
        );
    }
}

#[cfg(test)]
mod cpu_gpu_pin_tests {
    use super::*;

    #[test]
    fn cpu_settings_show_the_saved_pin_without_claiming_that_detection_failed() {
        let cfg = Config {
            gpu_name: "Mesa test adapter".to_string(),
            ..Config::default()
        };
        let categories = categories(&[], &[]);
        let field = categories
            .iter()
            .flat_map(|c| &c.fields)
            .find(|f| f.key == "gpu")
            .unwrap();
        let context = RowContext {
            gpu_discovery_skipped: true,
            ..RowContext::from(BlurState::Available)
        };
        let en = Translator::new(kettle_i18n::Language::En);
        let es = Translator::new(kettle_i18n::Language::Es);
        for (tr, note) in [
            (
                &en,
                "GPU discovery was skipped because the CPU renderer is active.",
            ),
            (
                &es,
                "Se omitió la detección de GPU porque el renderizador por CPU está activo.",
            ),
        ] {
            assert_eq!(
                row_value(field, context.clone(), &cfg, tr),
                "Mesa test adapter"
            );
            assert_eq!(row_description(field, context.clone(), &cfg, tr), note);
        }
        assert_eq!(read(&cfg, field, &en), "Mesa test adapter (not detected)");
    }
}

#[cfg(test)]
mod keybind_action_key_tests {
    use super::*;

    #[test]
    fn is_keybind_action_key_matches_exactly_keybind_fields_in_catalogue() {
        for cat in categories(&[], &[]) {
            for field in &cat.fields {
                assert_eq!(
                    is_keybind_action_key(field.key),
                    matches!(field.kind, FieldKind::Keybind { .. }),
                    "mismatch for field {:?}",
                    field.key
                );
            }
        }
    }

    #[test]
    fn redeclared_default_keybind_marks_dirty_and_resets_cleanly() {
        let cats = categories(&[], &[]);
        let field = cats
            .iter()
            .flat_map(|cat| &cat.fields)
            .find(|field| field.key == "goto_split:left")
            .expect("goto_split:left field in Settings");
        let target =
            kettle_config::Action::from_name("goto_split:left").expect("goto_split:left resolves");
        let default_trigger = kettle_config::keybinds::defaults()
            .into_iter()
            .find_map(|(trig, act)| (act == target).then_some(trig))
            .expect("default goto_split:left trigger");

        let explicit = format!("keybind = {}=goto_split:left\n", default_trigger.label());
        let cfg = Config::parse_text(&explicit);
        assert!(cfg.keybinds_declared.contains(&default_trigger));
        assert!(!holds_default(&cfg, field));
        assert_eq!(reset_state(&cfg, field), Some(true));

        let dir = kettle_test_support::private_tempdir("kettle-settings-reset-declared-");
        let path = dir.path().join("config");
        std::fs::write(&path, &explicit).unwrap();
        kettle_config::reset_keybind(&path, "goto_split:left").unwrap();
        let reloaded = Config::parse_text(&std::fs::read_to_string(&path).unwrap());
        assert!(holds_default(&reloaded, field));
        assert_eq!(reset_state(&reloaded, field), Some(false));
    }

    #[test]
    fn ask_before_closing_lives_in_behavior_general_group() {
        let cats = categories(&[], &[]);
        let behavior = cats
            .iter()
            .find(|cat| cat.name == Text::SettingsCategoryBehavior)
            .expect("behavior category");
        let idx = behavior
            .fields
            .iter()
            .position(|field| field.key == "ask-before-closing")
            .expect("ask-before-closing field in behavior");
        let group = behavior
            .groups
            .iter()
            .rev()
            .find(|&&(_, start)| start <= idx)
            .map(|&(name, _)| name);
        assert_eq!(group, Some(Text::SettingsGroupGeneral));
    }

    #[test]
    fn background_image_supports_reset_and_names_gif_formats() {
        let en = Translator::new(kettle_i18n::Language::En);
        let es = Translator::new(kettle_i18n::Language::Es);
        let cats = categories(&[], &[]);
        let bg_cat = cats
            .iter()
            .find(|c| c.name == Text::SettingsCategoryBackground)
            .expect("background category");
        let bg_type = bg_cat
            .fields
            .iter()
            .find(|f| f.key == "background-type")
            .unwrap();
        let bg_file = bg_cat
            .fields
            .iter()
            .find(|f| f.key == "background-image")
            .unwrap();

        let mut cfg = Config::parse_text("background-type = image");
        assert_eq!(read(&cfg, bg_type, &en), "Image / GIF");
        assert_eq!(read(&cfg, bg_type, &es), "Imagen / GIF");
        assert_eq!(read(&cfg, bg_file, &en), "Choose image or GIF\u{2026}");
        assert_eq!(read(&cfg, bg_file, &es), "Elegir imagen o GIF\u{2026}");
        assert_eq!(default_value(bg_file).as_deref(), Some(""));
        assert_eq!(default_display(bg_file, &en).as_deref(), Some("None"));
        assert_eq!(default_display(bg_file, &es).as_deref(), Some("Ninguno"));
        assert!(holds_default(&cfg, bg_file));
        assert_eq!(reset_state(&cfg, bg_file), Some(false));

        cfg.background_image = "/tmp/loop.gif".into();
        assert!(!holds_default(&cfg, bg_file));
        assert_eq!(reset_state(&cfg, bg_file), Some(true));
        assert_eq!(read(&cfg, bg_file, &en), "/tmp/loop.gif");
    }
}
