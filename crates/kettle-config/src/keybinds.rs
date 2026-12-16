//! Keybinding model: actions, triggers, Ghostty `keybind = trigger=action`
//! parsing, and the Terminator-compatible default set.

use std::collections::HashMap;

bitflags::bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub struct Mods: u8 {
        const SHIFT = 1;
        const CTRL  = 2;
        const ALT   = 4;
        const SUPER = 8;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    Char(char),
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    Home,
    End,
    Enter,
    Tab,
    /// Edit keys. They let a config bind `Cmd+Backspace`, which macOS uses
    /// for delete-to-line-start.
    Escape,
    Backspace,
    Delete,
    F(u8),
    /// The Menu (Application) key PC keyboards have beside the right Ctrl.
    /// winit reports it as `NamedKey::ContextMenu` on Linux and Windows only.
    Menu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Trigger {
    pub mods: Mods,
    pub key: Key,
}

impl Trigger {
    pub fn new(mods: Mods, key: Key) -> Self {
        // Normalize `Ctrl+Shift+1..9` US-shifted symbols and AppKit's
        // `Shift+Cmd+]`/`[` (`}`/`{`) into one Trigger so config overrides, key
        // events, and Settings always agree.
        let key = match key {
            // Exactly Shift+Cmd: with Option or Ctrl as well, a brace can sit
            // on its own key (German macOS types `{` with Option+8 and `[`
            // with Option+5), so those chords keep their own spelling.
            Key::Char(c @ ('{' | '}')) if mods == Mods::SUPER | Mods::SHIFT => {
                Key::Char(if c == '{' { '[' } else { ']' })
            }
            Key::Char(c) if mods.contains(Mods::CTRL | Mods::SHIFT) => Key::Char(match c {
                '!' => '1',
                '@' => '2',
                '#' => '3',
                '$' => '4',
                '%' => '5',
                '^' => '6',
                '&' => '7',
                '*' => '8',
                '(' => '9',
                _ => c,
            }),
            _ => key,
        };
        Self { mods, key }
    }

    /// Human-readable label, e.g. `Ctrl+Shift+E`, `Alt+Left`, `F5`. macOS
    /// names Alt and Super the way its keyboards do, `Opt` and `Cmd`; a
    /// config accepts either spelling.
    pub fn label(&self) -> String {
        let (alt, super_key) = if cfg!(target_os = "macos") {
            ("Opt", "Cmd")
        } else {
            ("Alt", "Super")
        };
        let mut parts: Vec<String> = Vec::new();
        if self.mods.contains(Mods::CTRL) {
            parts.push("Ctrl".into());
        }
        if self.mods.contains(Mods::ALT) {
            parts.push(alt.into());
        }
        if self.mods.contains(Mods::SHIFT) {
            parts.push("Shift".into());
        }
        if self.mods.contains(Mods::SUPER) {
            parts.push(super_key.into());
        }
        parts.push(match self.key {
            // Keys that `parse_key` accepts as named tokens
            // (`plus`/`minus`/`equal`/`space`) use that name in the label, so
            // `--list-keybinds` shows `Ctrl+Plus` instead of the ambiguous
            // `Ctrl++`, matching how the user types the chord in a config.
            Key::Char('+') => "Plus".into(),
            Key::Char('-') => "Minus".into(),
            Key::Char('=') => "Equal".into(),
            Key::Char(' ') => "Space".into(),
            Key::Char(c) => c.to_ascii_uppercase().to_string(),
            Key::Up => "Up".into(),
            Key::Down => "Down".into(),
            Key::Left => "Left".into(),
            Key::Right => "Right".into(),
            Key::PageUp => "PageUp".into(),
            Key::PageDown => "PageDown".into(),
            Key::Home => "Home".into(),
            Key::End => "End".into(),
            Key::Enter => "Enter".into(),
            Key::Tab => "Tab".into(),
            Key::Escape => "Escape".into(),
            Key::Backspace => "Backspace".into(),
            Key::Delete => "Delete".into(),
            Key::F(n) => format!("F{n}"),
            Key::Menu => "Menu".into(),
        });
        parts.join("+")
    }

    /// Platform notation for GUI shortcuts. Configuration and CLI spelling stay stable.
    pub fn ui_label(&self, macos: bool) -> String {
        if !macos {
            return self.label();
        }
        let mut label = String::new();
        for (modifier, symbol) in [
            (Mods::CTRL, "⌃"),
            (Mods::ALT, "⌥"),
            (Mods::SHIFT, "⇧"),
            (Mods::SUPER, "⌘"),
        ] {
            if self.mods.contains(modifier) {
                label.push_str(symbol);
            }
        }
        let key = Trigger {
            mods: Mods::empty(),
            key: self.key,
        }
        .label();
        label.push_str(&key);
        label
    }

    /// The shortcut in words, for a screen reader: `Shift Command right
    /// bracket` where [`Self::ui_label`] paints `⇧⌘]`. Modifiers come in the
    /// order the label shows them, named as the platform's keyboard names
    /// them, then the key. A letter or digit is said as itself, and so is a
    /// symbol with no word of its own.
    pub fn spoken_label(&self, macos: bool, tr: &kettle_i18n::Translator) -> String {
        use kettle_i18n::Text as T;
        let modifiers: [(Mods, T); 4] = if macos {
            [
                (Mods::CTRL, T::A11yKeyControl),
                (Mods::ALT, T::A11yKeyOption),
                (Mods::SHIFT, T::A11yKeyShift),
                (Mods::SUPER, T::A11yKeyCommand),
            ]
        } else {
            [
                (Mods::CTRL, T::A11yKeyControl),
                (Mods::ALT, T::A11yKeyAlt),
                (Mods::SHIFT, T::A11yKeyShift),
                (Mods::SUPER, T::A11yKeySuper),
            ]
        };
        let mut words: Vec<String> = modifiers
            .into_iter()
            .filter(|(modifier, _)| self.mods.contains(*modifier))
            .map(|(_, word)| tr.text(word).to_string())
            .collect();
        let word = match self.key {
            Key::Char(c) => Some(match c {
                ']' => T::A11yKeyRightBracket,
                '[' => T::A11yKeyLeftBracket,
                ',' => T::A11yKeyComma,
                '.' => T::A11yKeyPeriod,
                '+' => T::A11yKeyPlus,
                '-' => T::A11yKeyMinus,
                '=' => T::A11yKeyEquals,
                '/' => T::A11yKeySlash,
                '\\' => T::A11yKeyBackslash,
                ';' => T::A11yKeySemicolon,
                '\'' => T::A11yKeyApostrophe,
                '`' => T::A11yKeyGrave,
                ' ' => T::A11yKeySpace,
                _ => {
                    words.push(c.to_uppercase().collect());
                    return words.join(" ");
                }
            }),
            Key::Up => Some(T::A11yKeyUp),
            Key::Down => Some(T::A11yKeyDown),
            Key::Left => Some(T::A11yKeyLeft),
            Key::Right => Some(T::A11yKeyRight),
            Key::PageUp => Some(T::A11yKeyPageUp),
            Key::PageDown => Some(T::A11yKeyPageDown),
            Key::Home => Some(T::A11yKeyHome),
            Key::End => Some(T::A11yKeyEnd),
            Key::Enter => Some(T::A11yKeyEnter),
            Key::Tab => Some(T::A11yKeyTab),
            Key::Escape => Some(T::A11yKeyEscape),
            Key::Backspace => Some(T::A11yKeyBackspace),
            Key::Delete => Some(T::A11yKeyDelete),
            Key::Menu => Some(T::A11yKeyMenu),
            Key::F(n) => {
                words.push(format!("F{n}"));
                None
            }
        };
        if let Some(word) = word {
            words.push(tr.text(word).to_string());
        }
        words.join(" ")
    }
}

/// Maximum decoded payload for a `text:` binding. Keystroke-sized on purpose:
/// this stands in for a chord, not a paste, and the bounded-input rule applies
/// to anything on its way to a PTY.
pub(crate) const MAX_SEND_TEXT_BYTES: usize = 256;

/// Decode the payload of a `text:` action. Ghostty's spelling and its escapes.
///
/// Four rules are load-bearing rather than cosmetic:
///
/// * A raw `=` is rejected in favour of `\x3d`. `apply_keybind` splits a
///   `keybind =` line on its LAST `=` and relies on action names never
///   containing one; `apply_exclusive_keybind` and `detect_malformed_values`
///   share that assumption. Requiring the escape keeps all three correct.
/// * `\xHH` stops at `7f`. The payload is a `String`, so admitting a lone
///   `\x80` would put invalid UTF-8 on the way to the PTY. Non-ASCII is
///   written literally instead and encoded as UTF-8.
/// * An unknown escape is an error rather than a literal backslash, so
///   `--check-config` names the bad line instead of quietly sending something
///   the user did not write. Raw control bytes are rejected for the same
///   reason: the config tokenizer trims the value, so they cannot round-trip.
/// * An empty payload returns `None`, leaving `is_unbind_token` to own the
///   empty case and keeping the bare `text:` prefix out of the `from_name`
///   literal census that backs `--list-actions`.
fn parse_send_text_payload(raw: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        let decoded = match c {
            '=' => return None,
            c if (c as u32) < 0x20 || c == '\x7f' => return None,
            '\\' => match chars.next()? {
                '\\' => '\\',
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                'e' => '\x1b',
                'a' => '\x07',
                'b' => '\x08',
                'f' => '\x0c',
                'v' => '\x0b',
                '0' => '\0',
                'x' => {
                    let hi = chars.next()?.to_digit(16)?;
                    let lo = chars.next()?.to_digit(16)?;
                    let value = hi * 16 + lo;
                    if value > 0x7f {
                        return None;
                    }
                    char::from_u32(value)?
                }
                _ => return None,
            },
            c => c,
        };
        out.push(decoded);
        if out.len() > MAX_SEND_TEXT_BYTES {
            return None;
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Render a `text:` payload back in the spelling the user would type it, so
/// that no label, `--list-keybinds` row or conflict dialog ever puts a raw
/// control byte on the user's own terminal.
fn escape_send_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x1b' => out.push_str("\\e"),
            '=' => out.push_str("\\x3d"),
            c if (c as u32) < 0x20 || c == '\x7f' => {
                out.push_str(&format!("\\x{:02x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

/// User-facing label for one `Action`. Most variants use Rust's `Debug`
/// derive (`Copy`, `NewTab`, `SplitRight`, …) — short enough and already
/// matches the binding-table heading style. The exception is parametric
/// variants like `GotoTab(0)` whose Debug form leaks the 0-based internal
/// index; we render the 1-based human form so `kettle --list-keybinds`
/// reads "Goto tab 1" instead of "GotoTab(0)".
pub fn action_label(a: &Action) -> String {
    match a {
        Action::GotoTab(i) => format!("Goto tab {}", i + 1),
        Action::NewTabShell(i) => format!("New tab: dropdown shell {}", i + 1),
        // Never `{:?}` this one: the label reaches `--list-keybinds`, `describe`
        // and the Settings conflict dialog, and a payload like `\x15` must not
        // arrive there as a raw control byte.
        Action::SendText(text) => format!("Send text \"{}\"", escape_send_text(text)),
        other => format!("{other:?}"),
    }
}

/// Dropdown parity: the display label of a trigger bound to `action`
/// in the LIVE map (defaults + user overrides), for right-aligned shortcut
/// hints in menus — a rebind shows the user's actual chord, never a
/// hardcoded string. Deterministic despite the map's iteration order:
/// prefer a trigger whose key is a bare alphanumeric (`Ctrl+Shift+1` over
/// its US-shifted twin `Ctrl+Shift+!`), then the shortest label, then
/// lexicographic. `None` when the action is unbound. [`ui_hint_label`] puts a
/// Cmd chord first on macOS; see [`hint_trigger`].
pub fn hint_label(bindings: &Bindings, action: &Action) -> Option<String> {
    hint_label_for_platform(bindings, action, false)
}

/// Native modifier notation for context-menu and palette hints.
pub fn ui_hint_label(bindings: &Bindings, action: &Action) -> Option<String> {
    hint_label_for_platform(bindings, action, cfg!(target_os = "macos"))
}

pub fn hint_label_for_platform(
    bindings: &Bindings,
    action: &Action,
    macos: bool,
) -> Option<String> {
    hint_trigger(bindings, action, macos).map(|trigger| trigger.ui_label(macos))
}

/// The trigger [`hint_label_for_platform`] shows. With `prefer_command`, the
/// macOS rule, a Cmd chord wins outright: the platform's own shortcut is the
/// one to show, however long it is, so `Ctrl+Tab` bound beside
/// `Shift+Cmd+]` leaves the hint on the Cmd chord. Then a bare alphanumeric
/// key, the shortest label, and lexicographic order (`]` before `}`).
pub fn hint_trigger(bindings: &Bindings, action: &Action, prefer_command: bool) -> Option<Trigger> {
    bindings
        .iter()
        .filter(|(_, a)| *a == action)
        .map(|(t, _)| (t, t.label()))
        .min_by_key(|(t, l)| {
            let alnum = l
                .rsplit('+')
                .next()
                .is_some_and(|k| k.len() == 1 && k.chars().all(|c| c.is_ascii_alphanumeric()));
            let command = prefer_command && t.mods.contains(Mods::SUPER);
            (!command, !alnum, l.len(), l.clone())
        })
        .map(|(trigger, _)| *trigger)
}

/// Human-readable lines for the default keymap, sorted by trigger label —
/// powers `kettle --list-keybinds` (no config) so the binding set is
/// discoverable without reading the source.
pub fn describe_defaults() -> Vec<String> {
    describe(&defaults())
}

/// Human-readable lines for an arbitrary binding map, sorted by trigger
/// label. Used by `kettle --list-keybinds` together with `--config FILE`
/// so the user can introspect their *effective* keymap (defaults +
/// user overrides + unbinds applied) without restarting kettle and
/// inspecting it by hand.
pub fn describe(bindings: &Bindings) -> Vec<String> {
    let mut lines: Vec<(String, String)> = bindings
        .iter()
        .map(|(t, a)| (t.label(), action_label(a)))
        .collect();
    lines.sort();
    // Column width = longest trigger label, with a floor of 16 so the
    // common shorter-default case still has breathing room. Sizing to the
    // longest label keeps the action column aligned in `--list-keybinds`
    // even for `Ctrl+Shift+PageDown` (19 chars). Same shape as
    // `format_ssh_hosts`.
    let width = lines
        .iter()
        .map(|(t, _)| t.len())
        .max()
        .unwrap_or(0)
        .max(16);
    lines
        .into_iter()
        .map(|(t, a)| format!("{t:<width$}  {a}"))
        .collect()
}

/// Every action kettle can bind. Names match Ghostty actions where they exist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Copy,
    Paste,
    /// Select the entire scrollback + screen (keyboard / palette select-all).
    SelectAll,
    /// Extend the selection up to the first line / top of the buffer (Shift+Home).
    SelectToTop,
    /// Extend the selection down to the last line / last cell (Shift+End).
    SelectToBottom,
    NewTab,
    CloseTab,
    NextTab,
    PrevTab,
    MoveTabLeft,
    MoveTabRight,
    SplitRight,
    SplitDown,
    SplitAuto,
    /// Split with the new pane on the left, Ghostty's `new_split:left`.
    SplitLeft,
    /// Split with the new pane above, Ghostty's `new_split:up`.
    SplitUp,
    /// Terminator parity: move the focused pane to sit beside its neighbour in
    /// that direction -- the keyboard route to the rearrangement Terminator
    /// offers by dragging a terminal.
    MovePaneLeft,
    MovePaneRight,
    MovePaneUp,
    MovePaneDown,
    ClosePane,
    CloseWindow,
    NewWindow,
    FocusNext,
    FocusPrev,
    FocusUp,
    FocusDown,
    FocusLeft,
    FocusRight,
    ResizeUp,
    ResizeDown,
    ResizeLeft,
    ResizeRight,
    /// Ghostty `equalize_splits` / Terminator parity: rebalance every split
    /// in the focused tab so each leaf pane gets equal area. Each split node's
    /// ratio becomes `leaves(a) / (leaves(a)+leaves(b))`.
    EqualizeSplits,
    ToggleZoom,
    /// Terminator parity (`key_help`).
    /// Terminator's F1 opens its HTML manual via `open_url`
    /// (xdg-open). kettle opens its README at the canonical
    /// GitHub URL via the `open` crate — the same
    /// `open::that_detached` dispatch path URL clicks already use,
    /// so it works on Linux/macOS/Windows without spawning a
    /// per-platform helper.
    ShowHelp,
    /// Open the command palette listing only the commands that have a
    /// keyboard shortcut, each with its shortcut: a searchable, runnable
    /// shortcut reference (macOS Help > Keyboard Shortcuts).
    ShowKeybinds,
    /// Terminator parity
    /// (`terminatorlib/layoutlauncher.py`). Open the runtime
    /// layout picker — an overlay modal that lists saved
    /// layouts from `<config-dir>/layouts/*.json` (via
    /// `Session::list_layouts`). Type-to-filter; Enter spawns
    /// `kettle --layout NAME` as a new window. Same shape as
    /// the `CommandPalette` overlay; uses
    /// `WindowState::layout_picker_input: Option<(String, usize)>`.
    OpenLayoutPicker,
    SaveLayout,
    LaunchProfile(String),
    OpenProfilesDirectory,
    /// Open the theme picker: type to filter the bundled themes, step through
    /// them by look with the arrows (each previews live), Enter keeps one and
    /// Esc restores the theme it opened on.
    OpenThemePicker,
    /// Open the focused pane's newest media item, or close its open preview.
    OpenMediaShelf,
    /// Quick select for previews: label the image, SVG and Mermaid files the
    /// focused pane names, and preview the one picked.
    PreviewLink,
    /// Preview the file the clipboard names: a
    /// file copied in a file manager, or a copied path or `file://` link.
    PreviewClipboardPath,
    /// Show the next item on the shelf in the focused pane's lane.
    PreviewNext,
    /// Show the previous item on the shelf in the focused pane's lane.
    PreviewPrevious,
    /// Show the next diagram of the gallery the focused pane's lane shows.
    PreviewNextDiagram,
    /// Show the previous diagram of the gallery the focused pane's lane
    /// shows.
    PreviewPreviousDiagram,
    /// Close the focused pane's media preview.
    ClosePreview,
    /// Show the source of the focused pane's preview, or the rendered item
    /// again.
    PreviewSource,
    /// Show the focused pane's preview on its next canvas.
    PreviewCanvas,
    /// Copy what the focused pane's preview shows: its image, or its source.
    PreviewCopy,
    /// Read the focused pane's preview from its file again.
    PreviewReload,
    /// Start or stop a silent preview of the video the focused pane's lane
    /// shows.
    PreviewPlay,
    /// Play the video the focused pane's lane shows, in the lane, or pause
    /// it.
    VideoPlay,
    /// Mute the sound of the video playing in the focused pane's lane, or
    /// let it be heard again.
    VideoMute,
    /// Zoom the focused pane's rendered preview in a step.
    PreviewZoomIn,
    /// Zoom the focused pane's rendered preview out a step.
    PreviewZoomOut,
    /// Show the focused pane's rendered preview fitted to its lane again.
    PreviewFit,
    /// Preview, in the focused pane's lane, the Mermaid diagram on the
    /// clipboard, as `/copy` in Claude Code or Codex puts it there.
    RenderClipboardAsDiagram,
    /// Copy the `codex` function `kettle agent-setup --print` prints, for the
    /// shell new panes start, to add to its startup file.
    CopyAgentSetup,
    /// Preview the Mermaid diagram in the selection, joined back across the
    /// rows its harness wrapped.
    RenderSelectionAsDiagram,
    /// Give the focused pane's preview lane the keyboard until Esc: arrows
    /// move, `+`, `-` and `0` zoom and fit, `c` copies, and every other key
    /// does nothing.
    FocusPreview,
    /// Terminator parity (`key_send_newline`). Writes a literal `\n` to the focused
    /// pane's PTY. Mostly useful for inserting a newline into a
    /// shell line-editor that's otherwise consuming Enter
    /// (e.g. multi-line readline prompts that submit on Enter
    /// but expect explicit `\n` for line continuation).
    SendNewline,
    /// Terminator parity (`key_preferences` /
    /// `key_preferences_keybindings`). Terminator's GUI
    /// Preferences dialog is config-file-driven for kettle, so
    /// the preferences keybind opens the user's config file with
    /// the OS-registered application.
    EditConfig,
    /// Open the in-app **Settings overlay** — a keyboard-navigable
    /// panel of the most-used config keys (font size, theme, scrollbar, bell,
    /// cursor, opacity, …) that persists changes live. Distinct from
    /// `EditConfig` (which opens the raw config file with its default app for the long
    /// tail). This is the "settings menu for non-technical users" surface.
    OpenSettings,
    /// Preferences submenu: runtime-mutable settings. A click in the
    /// Preferences ▸ right-click submenu updates `self.cfg` AND writes the
    /// change atomically to the active config file through
    /// `persist_config_toggle`. Each variant targets one value: enum settings
    /// get one radio row per option, bools one toggle row.
    SetScrollbarAlways,
    SetScrollbarAuto,
    SetScrollbarNever,
    /// Close-confirmation policy radio. The close bar answers the CURRENT
    /// close; standing policy belongs somewhere reversible in the same place
    /// it was set, which is Preferences — not a third button on a destructive
    /// one-line prompt.
    SetAskBeforeClosingAlways,
    SetAskBeforeClosingBusy,
    SetAskBeforeClosingBusyOrMultiple,
    SetAskBeforeClosingMultiple,
    SetAskBeforeClosingNever,
    ToggleCursorBlink,
    ToggleCopyOnSelect,
    SetBellOff,
    SetBellVisual,
    SetBellAttention,
    SetBellBoth,
    ToggleMouseHide,
    /// Terminator parity (`key_scaled_zoom`).
    /// Terminator's "scaled zoom" maximizes the active pane AND
    /// scales the font proportionally so text fills the larger
    /// area. Kettle pairs `Mux::toggle_zoom` with a 1.5× font-size
    /// bump on enter / restore on exit (saved size lives in
    /// `WindowState::scaled_zoom_prev_font_size`).
    ScaledZoom,
    IncreaseFontSize,
    DecreaseFontSize,
    ResetFontSize,
    StartSearch,
    StartGlobalSearch,
    ToggleSearchRegex,
    ToggleBroadcastAll,
    ToggleBroadcastOff,
    /// Toggle broadcast to the focused pane's named group. When the focused
    /// pane has no group, log + no-op. Pressing again with the
    /// same group already set switches to Off (toggle semantics).
    /// Distinct from `ToggleBroadcastAll` (which sets Tab scope).
    ToggleBroadcastGroup,
    /// Window-wide broadcast — every pane in every tab
    /// receives input. Terminator's true `broadcast_all`. Distinct
    /// from the misnamed `ToggleBroadcastAll` which is
    /// actually per-tab.
    ToggleBroadcastWindow,
    /// Toggle broadcast to every pane in the focused tab, whatever
    /// `broadcast-default` says. `broadcast_tab` names `ToggleBroadcastAll`,
    /// the chord's action, whose scope follows `broadcast-default`; this one
    /// always targets the tab. No default binding.
    ToggleBroadcastPanesInTab,
    ToggleQuickTerminal,
    ToggleFullscreen,
    /// Full terminal reset (RIS, `\e c`) of the focused pane's terminal.
    /// Nothing is sent to the program running in it.
    Reset,
    /// Clear scrollback only, NOT the visible screen — `CSI 3 J`
    /// (ANSI `ED 3`). Distinct from `Reset` (RIS, `\e c`) which
    /// wipes the engine to factory defaults. Same chord shape as
    /// kitty / iTerm2 / WezTerm's "Clear Buffer" / "clear_scrollback".
    ClearHistory,
    ScrollPageUp,
    ScrollPageDown,
    ScrollLineUp,
    ScrollLineDown,
    ScrollToTop,
    ScrollToBottom,
    JumpPrevPrompt,
    JumpNextPrompt,
    /// Select the output of one completed shell command, as whole lines: the
    /// command whose output holds the right-clicked row, or else the newest
    /// one. Needs OSC 133 C and D marks; no default chord on any platform.
    SelectCommandOutput,
    /// Toggle vi-mode for the focused pane's scrollback (Alacritty
    /// parity). When on, kettle intercepts keyboard input for
    /// vi-style navigation (h/j/k/l + 0/$ + g/G + visual + yank).
    /// A block cursor shows the vi position; Esc exits.
    ToggleViMode,
    /// Terminator parity (terminatorlib/terminal.py:key_rotate_cw):
    /// rotate the split tree clockwise.
    RotateCw,
    /// Terminator parity: rotate the split tree counter-clockwise.
    RotateCcw,
    /// Terminator parity (key_toggle_scrollbar): runtime
    /// show/hide of the scrollbar without editing config.
    ToggleScrollbar,
    /// Terminator parity (terminal_popup_menu.py "Read only"): toggle
    /// the focused pane's read-only state — user input is dropped while on.
    TogglePaneReadOnly,
    /// Terminator parity (key_edit_window_title): open an
    /// inline overlay to edit the window title (OSC 0/2 equivalent).
    EditWindowTitle,
    /// Terminator parity (key_edit_tab_title): edit the
    /// active tab's title.
    EditTabTitle,
    /// Terminator parity (key_edit_terminal_title): edit
    /// the focused pane's title.
    EditPaneTitle,
    /// Terminator parity (key_insert_number): send the
    /// focused pane's index as text input.
    InsertPaneNumber,
    /// Terminator parity (key_insert_padded): send the
    /// focused pane's index zero-padded.
    InsertPanePadded,
    /// Terminator parity (`insert_term_name.py` plugin):
    /// send the focused pane's title (Pane::title — what the chrome
    /// shows in the per-pane titlebar) as text input. Useful for
    /// scripts that want to label their output by which pane it
    /// came from, or for keyboard-driven copy-the-current-title
    /// workflows.
    InsertPaneName,
    /// Terminator parity (`dir_open.py` plugin →
    /// `CurrDirOpen` menu item): open the focused pane's current
    /// working directory in the OS file manager. Builds a
    /// `file://<cwd>` URI and routes through the existing
    /// `Action::OpenUrl` machinery so the
    /// `is_safe_url` allowlist + custom-url-handler + Lua hook
    /// path all apply consistently — exactly like clicking a
    /// `file://...` hyperlink in pane output.
    OpenCwdInFileManager,
    /// Terminator parity (key_next_profile): cycle to the
    /// next named profile at runtime.
    NextProfile,
    /// Terminator parity (key_previous_profile): cycle to
    /// the previous named profile.
    PrevProfile,
    /// Terminator parity (key_zoom_in_all): increase font
    /// size on every pane (broadcast variant of IncreaseFontSize).
    ZoomInAll,
    /// Terminator parity (key_zoom_out_all): decrease font
    /// size on every pane.
    ZoomOutAll,
    /// Terminator parity (key_zoom_normal_all): reset font
    /// size on every pane.
    ZoomNormalAll,
    /// Terminator parity (key_reset_clear): Reset (RIS)
    /// + ClearHistory composed.
    ResetAndClear,
    /// Runtime toggle between the configured `light-theme` and
    /// `dark-theme`. If the current theme matches `dark_theme`,
    /// switches to `light_theme`; otherwise switches to `dark_theme`.
    /// If neither config key is set the action no-ops (logged at
    /// `warn`). Distinct from `NextTheme` / `PrevTheme` which walk
    /// the full bundled list.
    ToggleLightDark,
    /// Terminator parity (`plugins/logger.py`):
    /// toggle the focused pane's per-pane session log. When off,
    /// opens a new file at `<cache>/kettle/logs/kettle-<unix-secs>-<pid>-<sequence>.log`
    /// and starts tee-ing PTY bytes to it. The log is raw for exact replay
    /// unless `log-strip-ansi` is set.
    /// When on, closes the file. Per-pane state (per-tab and
    /// per-window). No-op + warn when the cache dir can't be created.
    ToggleSessionLog,
    /// Capture the focused pane through the live offscreen-scene screenshot pipeline.
    /// PNG lands at `session_screenshot_path`
    /// (`<cache_dir>/kettle/shots/kettle-<unix-secs>-<pid>-<sequence>.png`).
    TakeScreenshot,
    /// Prompt for a broadcast-group name for the focused pane.
    /// `create_group` is Terminator's name for "prompt for a
    /// group name + assign it to the focused pane." Already wired
    /// as `Action::EditPaneGroup`; `CreateGroup`
    /// is the Terminator-spelled alias.
    CreateGroup,
    /// Terminator parity. Assign every pane in the
    /// focused tab to a named broadcast group. Opens the
    /// title-edit overlay (`EditPaneGroup`) with
    /// `TitleEditScope::Group` + bulk-apply on confirm; also
    /// surfaced via the right-click context menu.
    GroupTab,
    /// Terminator parity. Assign every pane in the
    /// focused window to a named broadcast group. Same wiring as
    /// `GroupTab` but with a window-wide scope.
    GroupWindow,
    /// Terminator parity. Bulk-clear the group on every
    /// pane in the focused tab. Walks
    /// `mux.panes_in_focused_tab()` and clears `pane.group_name`
    /// on each. Same dispatch surface as the right-click
    /// "Ungroup This Tab" entry.
    UngroupTab,
    /// Terminator parity. Bulk-clear the group on every
    /// pane in the focused window.
    UngroupWindow,
    /// Terminator parity (`group_all`, window.py:933): put every pane into the
    /// group named `All`.
    ///
    /// Distinct from [`Action::GroupWindow`], which prompts for a name — this
    /// one is Terminator's fixed-name bulk grouping and needs no input.
    /// Distinct too from [`Action::ToggleBroadcastAll`]: grouping is not
    /// broadcasting. In Terminator you group terminals and then choose to
    /// broadcast to the group, so mapping `group_all` onto a broadcast toggle
    /// would arm input duplication the user never asked for.
    GroupAll,
    /// Terminator parity (`ungroup_all`, window.py:947): clear the group on
    /// every pane. The partner to [`Action::GroupAll`].
    UngroupAll,
    /// Terminator parity (`group_all_toggle`, window.py:940): group every pane
    /// as `All`, or ungroup them if they already are.
    ToggleGroupAll,
    /// Terminator parity (`group_tab_toggle`, window.py:987): group every pane
    /// in this tab under a generated `Tab N` name, or ungroup them if they
    /// already carry one.
    ///
    /// Distinct from [`Action::GroupTab`], which prompts for a name. It is also
    /// a separate variant so imported `group_tab` and `group_tab_toggle` lines
    /// bind different actions; sharing one would let the second line silently
    /// unbind the first.
    ToggleGroupTab,
    /// Terminator parity (`group_win_toggle`, window.py:959): the same for
    /// every pane in the window, under a generated `Window group N`.
    ToggleGroupWindow,
    /// Terminator parity (key_page_up_half): scroll up
    /// half a page.
    ScrollPageUpHalf,
    /// Terminator parity (key_page_down_half): scroll down
    /// half a page.
    ScrollPageDownHalf,
    /// Terminator parity (key_paste_selection): paste the
    /// X11 primary selection (Linux-only; no-op on macOS/Windows).
    PastePrimary,
    /// Terminator parity (key_hide_window): toggle window
    /// visibility in-process. Same effect as `kettle --toggle`
    /// via the remote-control IPC; this is the in-process keybind
    /// equivalent for users who don't want to set up a global hotkey.
    ToggleWindowVisibility,
    /// Move the focused tab to a new window without respawning its panes.
    /// No-op on a single-tab window.
    MoveTabToNewWindow,
    /// Choose an existing window for the active live tab.
    MoveTabToWindow,
    /// Terminator parity (titlebar): open the edit overlay
    /// for the focused pane's broadcast group name. Same shape as
    /// EditPaneTitle but writes to pane.group_name. Enter empty
    /// input → clear the group.
    EditPaneGroup,
    OpenSsh,
    ReloadConfig,
    CommandPalette,
    HintMode,
    NextTheme,
    PrevTheme,
    /// Open the right-click context menu (Copy / Paste / Split Right /
    /// Split Down / Close Pane / New Tab / ...) at the text cursor. A right
    /// click opens it at the click point; Shift+right-click still extends
    /// the selection (xterm convention). Bound to the Menu key off macOS.
    OpenContextMenu,
    /// Restore the most-recently-closed tab (WezTerm /
    /// browser convention). Pops the most recent entry from
    /// `Mux::closed_tabs` (bounded ring of 10) and re-spawns the same
    /// argv + OSC-7 cwd at the same tab index. No-op when the ring is
    /// empty. Unbound by default; `Ctrl+Shift+T`, the WezTerm / Chrome /
    /// Firefox chord for "reopen closed tab," is `NewTab` in kettle.
    UndoCloseTab,
    /// Clone the focused pane's argv + OSC-7 cwd into a
    /// new tab (iTerm2's "Duplicate Tab"). An `ssh box` tab clones to
    /// another `ssh box` tab; a `kettle -e vim file` tab clones to a
    /// second vim. Empty argv falls back to the configured shell.
    DuplicateTab,
    /// Clone the focused pane's argv + OSC-7 cwd into a
    /// right-side split of itself. Same logic as `DuplicateTab` but
    /// the new program lives in the same tab.
    DuplicatePane,
    /// Open the release page for the pending update
    /// banner and dismiss it — the keyboard equivalent of
    /// left-clicking the banner. No-op (debug-logged) when no banner is
    /// showing. Unbound by default: the banner is non-modal so grabbing a
    /// bare key (Enter/Esc) would steal it from the terminal, so keyboard
    /// access is opt-in via this bindable action instead.
    OpenUpdate,
    /// Dismiss the pending update banner without opening
    /// the release page — the keyboard equivalent of right-clicking the
    /// banner. No-op (debug-logged) when no banner is showing. Unbound by
    /// default (see `OpenUpdate`).
    DismissUpdate,
    GotoTab(u8),
    /// Dropdown parity: open the Nth entry of the new-tab `▾` dropdown
    /// (0-based internally; the `new_tab_shell_N` config form is 1-based like
    /// `goto_tab:N`). Windows Terminal's Ctrl+Shift+1..9 profile shortcuts.
    NewTabShell(u8),
    /// Dropdown parity: open the About panel (version + git hash,
    /// update status, GitHub link) — the dropdown's bottom row, mirroring
    /// Windows Terminal's; also reachable from the command palette.
    About,
    /// Write a literal byte string to the focused pane, as though the user had
    /// typed it — which means broadcast carries it to every pane in scope, and
    /// a payload holding `\r` submits a line in each of them. Deliberate: this
    /// action stands in for a keystroke, so it delivers where a keystroke
    /// would. Ghostty's `text:` action, and the only way to give a chord the
    /// Super key holds meaning for: Super has no legacy PTY encoding at all
    /// (`docs/TERMINAL-CLIENT-COMPATIBILITY.md`), so `⌘⌫` reached applications
    /// as nothing until something claimed it. Bound to `\x15` on macOS.
    SendText(String),
}

/// Every accepted action token, in the canonical form the user types in
/// `keybind = …`. One name per row; alias rows are present too (so users
/// who learned Terminator's `go_next` see it here alongside Ghostty's
/// `focus_next`). Sorted for stable output. Parametric forms such as
/// `goto_tab:N` and `text:BYTES` can't be enumerated, so `--list-actions`
/// prints a one-line blurb for each after this list.
///
/// Powers `kettle --list-actions`, the inverse of `Action::from_name`.
/// A `--check-config` pass catches typos at validation time;
/// `--list-actions` is the *forward* discovery for users writing a new
/// keybind from scratch.
///
/// Kept in sync with `Action::from_name` via the test
/// `action_names_round_trip_through_from_name`.
pub fn action_names() -> Vec<&'static str> {
    let mut v: Vec<&'static str> = vec![
        "copy",
        "copy_to_clipboard",
        "paste",
        "paste_from_clipboard",
        "select_all",
        "select_to_top",
        "select_to_bottom",
        "new_tab",
        "close_tab",
        "next_tab",
        "previous_tab",
        "prev_tab",
        // Terminator names (config.py:133-134).
        "cycle_next",
        "cycle_prev",
        "move_tab_left",
        "move_tab_right",
        "new_split:right",
        "split_right",
        "split_vert",
        "new_split:down",
        "split_down",
        "split_horiz",
        "split_auto",
        "new_split:left",
        "split_left",
        "new_split:up",
        "split_up",
        "close_surface",
        "close_pane",
        "close_term",
        "close_window",
        "new_window",
        // Terminator name (config.py:195).
        "new_terminator",
        "focus_next",
        "go_next",
        "focus_prev",
        "go_prev",
        "move_split:left",
        "move_split:right",
        "move_split:up",
        "move_split:down",
        "goto_split:up",
        "go_up",
        "goto_split:down",
        "go_down",
        "goto_split:left",
        "go_left",
        "goto_split:right",
        "go_right",
        "resize_up",
        "resize_down",
        "resize_left",
        "resize_right",
        "equalize_splits",
        "balance_splits",
        "toggle_split_zoom",
        "toggle_zoom",
        "scaled_zoom",
        "help",
        "show_help",
        "show_keybinds",
        "keyboard_shortcuts",
        "send_newline",
        "layout_launcher",
        "open_layout_picker",
        "save_layout",
        "open_profiles_directory",
        "open_theme_picker",
        "open_media_shelf",
        "preview_link",
        "preview_clipboard_path",
        "preview_next",
        "preview_previous",
        "preview_next_page",
        "preview_previous_page",
        "preview_next_diagram",
        "preview_previous_diagram",
        "close_preview",
        "preview_source",
        "preview_canvas",
        "preview_copy",
        "preview_reload",
        "preview_play",
        "video_play",
        "video_mute",
        "preview_zoom_in",
        "preview_zoom_out",
        "preview_fit",
        "focus_preview",
        "render_clipboard_as_diagram",
        "render_selection_as_diagram",
        "copy_agent_setup",
        "preferences",
        "edit_config",
        "settings",
        "open_settings",
        "set_scrollbar_always",
        "set_scrollbar_auto",
        "set_scrollbar_never",
        "set_ask_before_closing_always",
        "set_ask_before_closing_busy",
        "set_ask_before_closing_busy_or_multiple",
        "set_ask_before_closing_multiple",
        "set_ask_before_closing_never",
        "toggle_cursor_blink",
        "toggle_copy_on_select",
        "set_bell_off",
        "set_bell_visual",
        "set_bell_attention",
        "set_bell_both",
        "toggle_mouse_hide",
        "increase_font_size",
        "zoom_in",
        "decrease_font_size",
        "zoom_out",
        "reset_font_size",
        "zoom_normal",
        "toggle_search_regex",
        "start_search",
        "search",
        "start_global_search",
        "global_search",
        "broadcast_all",
        "group_all",
        "broadcast_tab",
        "broadcast-tab",
        "group_all_toggle",
        "group_tab_toggle",
        "group_win_toggle",
        "broadcast_off",
        "ungroup_all",
        // Named-groups runtime broadcast scope.
        "broadcast_group",
        "broadcast-group",
        "toggle_broadcast_group",
        "toggle-broadcast-group",
        "broadcast_window",
        "broadcast-window",
        "toggle_broadcast_window",
        "toggle-broadcast-window",
        "broadcast_panes_in_tab",
        "broadcast-panes-in-tab",
        "toggle_quick_terminal",
        "toggle_fullscreen",
        "full_screen",
        "reset",
        "clear_history",
        "clear_scrollback",
        "clear_buffer",
        "scroll_page_up",
        "scroll_page_down",
        "scroll_line_up",
        "scroll_line_down",
        "scroll_to_top",
        "scroll_to_bottom",
        "jump_to_prompt_prev",
        "prev_prompt",
        "jump_to_prompt_next",
        "next_prompt",
        "select_command_output",
        "new_ssh",
        "ssh",
        "toggle_vi_mode",
        "vi_mode",
        "vi",
        "scrollback_vi",
        // Terminator-parity action names.
        "rotate_cw",
        "rotate_ccw",
        "toggle_scrollbar",
        "toggle_read_only",
        "edit_window_title",
        "edit_tab_title",
        "edit_terminal_title",
        "edit_pane_title",
        "insert_number",
        "insert_padded",
        "insert_pane_number",
        "insert_pane_padded",
        "next_profile",
        "previous_profile",
        "prev_profile",
        "zoom_in_all",
        "zoom_out_all",
        "zoom_normal_all",
        "reset_zoom_all",
        "reset_clear",
        "reset_and_clear",
        // auto_theme.py runtime toggle.
        "toggle_light_dark",
        "toggle-light-dark",
        "toggle_theme_variant",
        "toggle-theme-variant",
        // logger.py runtime tap.
        "toggle_session_log",
        "toggle-session-log",
        "start_logger",
        "start-logger",
        "stop_logger",
        "stop-logger",
        // terminalshot.py runtime trigger.
        "take_screenshot",
        "take-screenshot",
        "terminalshot",
        "screenshot",
        // Named broadcast groups (action surface).
        "create_group",
        "create-group",
        "group_tab",
        "group-tab",
        "group_win",
        "group-win",
        "group_window",
        "group-window",
        "ungroup_tab",
        "ungroup-tab",
        "ungroup_win",
        "ungroup-win",
        "ungroup_window",
        "ungroup-window",
        "page_up_half",
        "page_down_half",
        "scroll_page_up_half",
        "scroll_page_down_half",
        "paste_selection",
        "paste_primary",
        "hide_window",
        "toggle_window",
        "toggle_window_visibility",
        "move_tab_to_window",
        "move_tab_to_new_window",
        "detach_tab",
        "edit_pane_group",
        "edit_group",
        "command_palette",
        "palette",
        "hint_mode",
        "hints",
        "quick_select",
        "context_menu",
        "open_context_menu",
        "undo_close_tab",
        "reopen_tab",
        "restore_tab",
        "duplicate_tab",
        "duplicate_pane",
        "next_theme",
        "prev_theme",
        "previous_theme",
        "reload_config",
        // Keyboard access to the update banner.
        "open_update",
        "open-update",
        "dismiss_update",
        "dismiss-update",
        // Dropdown parity — the About panel.
        "about",
        "show_about",
        "show-about",
        // Pane-name insertion and open-cwd-in-file-manager.
        "insert_name",
        "insert_pane_name",
        "insert_term_name",
        "open_cwd",
        "open_cwd_in_file_manager",
        // Aliases that share an arm with a canonical name above. Users who
        // learned these spellings from Terminator must find them in
        // `--list-actions` too; `action_names_round_trip_through_from_name`
        // derives the accepted set from `from_name` and fails on any omission.
        "bell_attention",
        "bell_both",
        "bell_off",
        "bell_visual",
        "copy_on_select_toggle",
        "cursor_blink_toggle",
        "layout_picker",
        "line_down",
        "line_up",
        "mouse_hide_toggle",
        "move_pane_down",
        "move_pane_left",
        "move_pane_right",
        "move_pane_up",
        "open_config",
        "open_help",
        "page_down",
        "page_up",
        "preferences_keybindings",
        "read_only",
        "scrollbar_always",
        "scrollbar_auto",
        "scrollbar_never",
        "select_to_first_line",
        "select_to_last_line",
        "toggle_pane_read_only",
        "toggle_scaled_zoom",
    ];
    v.sort_unstable();
    v
}

impl Action {
    /// Public so kettle-ui's Lua engine can
    /// translate `kettle.exec_action(name)` strings into Action
    /// variants at drain time. The set of accepted names + their
    /// aliases is the same as the keybind grammar.
    pub fn from_name(s: &str) -> Option<Action> {
        use Action::*;
        // Lowercase before matching so `keybind =
        // ctrl+shift+c = Copy` resolves the same as `... = copy`.
        // Same pattern as `enum_keys_are_case_insensitive`.
        //
        // Hyphens fold to underscores for the same reason the config
        // tokenizer folds them the other way: an action name reaches here in
        // whichever spelling its source uses, and hand-maintaining a dual
        // alias per action does not hold. The tokenizer itself turns
        // Terminator's `new_tab` into `new-tab`, so without this fold a copied
        // `[keybindings]` section would bind nothing. No action is spelled
        // with a hyphen and no underscore twin (pinned by
        // `every_action_name_resolves_in_both_spellings`), so folding this
        // direction cannot shadow one.
        //
        // `text:` is the exception to all of that. Its payload is data, not a
        // name: the folding below would rewrite `text:Hello-World` into
        // `text:hello_world`, so the prefix has to be claimed first and the
        // payload passed through verbatim.
        let trimmed = s.trim_start();
        if let Some(head) = trimmed.get(..5)
            && head.eq_ignore_ascii_case("text:")
        {
            return parse_send_text_payload(&trimmed[5..]).map(SendText);
        }
        let lowered = trimmed.trim_end().to_ascii_lowercase().replace('-', "_");
        Some(match lowered.as_str() {
            "copy_to_clipboard" | "copy" => Copy,
            "paste_from_clipboard" | "paste" => Paste,
            "select_all" | "select-all" => SelectAll,
            "select_to_top" | "select-to-top" | "select_to_first_line" => SelectToTop,
            "select_to_bottom" | "select-to-bottom" | "select_to_last_line" => SelectToBottom,
            "new_tab" => NewTab,
            "close_tab" => CloseTab,
            // `cycle_next` / `cycle_prev` are
            // Terminator's names for "cycle to the next / previous
            // tab" (config.py:133-134, bound to Ctrl+Tab /
            // Ctrl+Shift+Tab). Equivalent semantics to kettle's
            // NextTab / PrevTab. Accept both spellings.
            "next_tab" | "cycle_next" | "cycle-next" => NextTab,
            "previous_tab" | "prev_tab" | "cycle_prev" | "cycle-prev" => PrevTab,
            "move_tab_left" => MoveTabLeft,
            "move_tab_right" => MoveTabRight,
            // Terminator semantics: split_horiz = horizontal divider
            // (panes top/bottom) = our SplitDown; split_vert = vertical
            // divider (panes left/right) = our SplitRight.
            "new_split:right" | "split_right" | "split_vert" => SplitRight,
            "new_split:down" | "split_down" | "split_horiz" => SplitDown,
            "split_auto" => SplitAuto,
            "new_split:left" | "split_left" => SplitLeft,
            "new_split:up" | "split_up" => SplitUp,
            "close_surface" | "close_pane" | "close_term" => ClosePane,
            "close_window" => CloseWindow,
            // Terminator parity: `new_terminator` is
            // Terminator's name for "spawn a new top-level
            // window/instance" (config.py line 195, bound to
            // <Super>i by default). Kettle's `NewWindow` action
            // does the same thing — accept the Terminator spelling
            // so a `keybind = super+i = new_terminator` copied from
            // a Terminator config Just Works.
            "new_window" | "new_terminator" | "new-terminator" => NewWindow,
            "focus_next" | "go_next" => FocusNext,
            "focus_prev" | "go_prev" => FocusPrev,
            "move_split:left" | "move_pane_left" => MovePaneLeft,
            "move_split:right" | "move_pane_right" => MovePaneRight,
            "move_split:up" | "move_pane_up" => MovePaneUp,
            "move_split:down" | "move_pane_down" => MovePaneDown,
            "goto_split:up" | "go_up" => FocusUp,
            "goto_split:down" | "go_down" => FocusDown,
            "goto_split:left" | "go_left" => FocusLeft,
            "goto_split:right" | "go_right" => FocusRight,
            "resize_up" => ResizeUp,
            "resize_down" => ResizeDown,
            "resize_left" => ResizeLeft,
            "resize_right" => ResizeRight,
            "equalize_splits" | "equalize-splits" | "balance_splits" | "balance-splits" => {
                EqualizeSplits
            }
            "toggle_split_zoom" | "toggle_zoom" => ToggleZoom,
            "scaled_zoom" | "scaled-zoom" | "toggle_scaled_zoom" => ScaledZoom,
            "help" | "show_help" | "show-help" | "open_help" | "open-help" => ShowHelp,
            "show_keybinds" | "show-keybinds" | "keyboard_shortcuts" | "keyboard-shortcuts" => {
                ShowKeybinds
            }
            "send_newline" | "send-newline" => SendNewline,
            "layout_launcher" | "layout-launcher" | "open_layout_picker" | "open-layout-picker"
            | "layout_picker" | "layout-picker" => OpenLayoutPicker,
            "save_layout" | "save-layout" => SaveLayout,
            "open_profiles_directory" | "open-profiles-directory" => OpenProfilesDirectory,
            "open_theme_picker" | "open-theme-picker" => OpenThemePicker,
            "open_media_shelf" | "open-media-shelf" => OpenMediaShelf,
            "preview_link" | "preview-link" => PreviewLink,
            "preview_clipboard_path" | "preview-clipboard-path" => PreviewClipboardPath,
            "preview_next" | "preview-next" => PreviewNext,
            "preview_previous" | "preview-previous" => PreviewPrevious,
            // Pages of a PDF or a diagram gallery; the diagram names came first.
            "preview_next_page"
            | "preview-next-page"
            | "preview_next_diagram"
            | "preview-next-diagram" => PreviewNextDiagram,
            "preview_previous_page"
            | "preview-previous-page"
            | "preview_previous_diagram"
            | "preview-previous-diagram" => PreviewPreviousDiagram,
            "close_preview" | "close-preview" => ClosePreview,
            "preview_source" | "preview-source" => PreviewSource,
            "preview_canvas" | "preview-canvas" => PreviewCanvas,
            "preview_copy" | "preview-copy" => PreviewCopy,
            "preview_reload" | "preview-reload" => PreviewReload,
            "preview_play" | "preview-play" => PreviewPlay,
            "video_play" | "video-play" => VideoPlay,
            "video_mute" | "video-mute" => VideoMute,
            "preview_zoom_in" | "preview-zoom-in" => PreviewZoomIn,
            "preview_zoom_out" | "preview-zoom-out" => PreviewZoomOut,
            "preview_fit" | "preview-fit" => PreviewFit,
            "focus_preview" | "focus-preview" => FocusPreview,
            "render_clipboard_as_diagram" | "render-clipboard-as-diagram" => {
                RenderClipboardAsDiagram
            }
            "render_selection_as_diagram" | "render-selection-as-diagram" => {
                RenderSelectionAsDiagram
            }
            "copy_agent_setup" | "copy-agent-setup" => CopyAgentSetup,
            "preferences"
            | "preferences_keybindings"
            | "preferences-keybindings"
            | "edit_config"
            | "edit-config"
            | "open_config"
            | "open-config" => EditConfig,
            "settings" | "open_settings" | "open-settings" => OpenSettings,
            "set_scrollbar_always" | "set-scrollbar-always" | "scrollbar_always" => {
                SetScrollbarAlways
            }
            "set_scrollbar_auto" | "set-scrollbar-auto" | "scrollbar_auto" => SetScrollbarAuto,
            "set_scrollbar_never" | "set-scrollbar-never" | "scrollbar_never" => SetScrollbarNever,
            "set_ask_before_closing_always" | "set-ask-before-closing-always" => {
                SetAskBeforeClosingAlways
            }
            "set_ask_before_closing_busy" | "set-ask-before-closing-busy" => {
                SetAskBeforeClosingBusy
            }
            "set_ask_before_closing_busy_or_multiple"
            | "set-ask-before-closing-busy-or-multiple" => SetAskBeforeClosingBusyOrMultiple,
            "set_ask_before_closing_multiple" | "set-ask-before-closing-multiple" => {
                SetAskBeforeClosingMultiple
            }
            "set_ask_before_closing_never" | "set-ask-before-closing-never" => {
                SetAskBeforeClosingNever
            }
            "toggle_cursor_blink" | "toggle-cursor-blink" | "cursor_blink_toggle" => {
                ToggleCursorBlink
            }
            "toggle_copy_on_select" | "toggle-copy-on-select" | "copy_on_select_toggle" => {
                ToggleCopyOnSelect
            }
            "set_bell_off" | "set-bell-off" | "bell_off" => SetBellOff,
            "set_bell_visual" | "set-bell-visual" | "bell_visual" => SetBellVisual,
            "set_bell_attention" | "set-bell-attention" | "bell_attention" => SetBellAttention,
            "set_bell_both" | "set-bell-both" | "bell_both" => SetBellBoth,
            "toggle_mouse_hide" | "toggle-mouse-hide" | "mouse_hide_toggle" => ToggleMouseHide,
            "increase_font_size" | "zoom_in" => IncreaseFontSize,
            "decrease_font_size" | "zoom_out" => DecreaseFontSize,
            "reset_font_size" | "zoom_normal" => ResetFontSize,
            "start_search" | "search" => StartSearch,
            "start_global_search" | "global_search" => StartGlobalSearch,
            "toggle_search_regex" => ToggleSearchRegex,
            // Terminator's `broadcast_all` is `set_groupsend('all')`
            // (terminal.py:2193-2195), which reaches EVERY terminal, not just
            // the current tab's. `ToggleBroadcastAll` turns on the
            // `broadcast-default` scope, the focused tab by default, so mapping
            // `broadcast_all` to it would let a user believe a command reached
            // every pane when it reached only the focused tab's. Silently
            // narrowing the blast radius is the dangerous direction for a
            // broadcast feature. `ToggleBroadcastWindow` is the window-wide scope.
            "broadcast_all" => ToggleBroadcastWindow,
            // `group_all` GROUPS every terminal (window.py:933); it does not
            // arm broadcasting. `group_all_toggle` is Terminator's toggling
            // partner. It ungroups every pane when the focused pane is already
            // in `All`, and groups them otherwise.
            "group_all" => GroupAll,
            "group_all_toggle" => ToggleGroupAll,
            // Kept reachable under an honest name: this is the per-tab scope.
            // NOT spelled `group_tab` — that is Terminator's "group every
            // terminal in this tab" action and already maps to `GroupTab`.
            "broadcast_tab" | "broadcast-tab" => ToggleBroadcastAll,
            "broadcast_off" => ToggleBroadcastOff,
            "ungroup_all" => UngroupAll,
            "broadcast_group"
            | "broadcast-group"
            | "toggle_broadcast_group"
            | "toggle-broadcast-group" => ToggleBroadcastGroup,
            "broadcast_window"
            | "broadcast-window"
            | "toggle_broadcast_window"
            | "toggle-broadcast-window" => ToggleBroadcastWindow,
            // Always the focused tab. Deliberately not `toggle_broadcast_tab`:
            // every other scope pairs `broadcast_X` with `toggle_broadcast_X`
            // for one action, and `broadcast_tab` is the chord's action.
            "broadcast_panes_in_tab" | "broadcast-panes-in-tab" => ToggleBroadcastPanesInTab,
            // Terminator's `*_toggle` names toggle GROUPING (window.py:959,
            // :987), not broadcasting. Like Terminator, these generate the group
            // name rather than prompting for one.
            "group_tab_toggle" => ToggleGroupTab,
            "group_win_toggle" => ToggleGroupWindow,

            "toggle_quick_terminal" => ToggleQuickTerminal,
            "toggle_fullscreen" | "full_screen" => ToggleFullscreen,
            "reset" => Reset,
            "clear_history" | "clear_scrollback" | "clear_buffer" => ClearHistory,
            // Terminator spells these `page_up`/`page_down`/`line_up`/
            // `line_down` (terminatorlib keybindings); accept both so a verbatim
            // Terminator keybinding config imports cleanly.
            "scroll_page_up" | "page_up" | "page-up" => ScrollPageUp,
            "scroll_page_down" | "page_down" | "page-down" => ScrollPageDown,
            "scroll_line_up" | "line_up" | "line-up" => ScrollLineUp,
            "scroll_line_down" | "line_down" | "line-down" => ScrollLineDown,
            "scroll_to_top" => ScrollToTop,
            "scroll_to_bottom" => ScrollToBottom,
            "jump_to_prompt_prev" | "prev_prompt" => JumpPrevPrompt,
            "jump_to_prompt_next" | "next_prompt" => JumpNextPrompt,
            "select_command_output" => SelectCommandOutput,
            "toggle_vi_mode" | "vi_mode" | "vi" | "scrollback_vi" => ToggleViMode,
            // Terminator-parity actions. Names match
            // terminatorlib/terminal.py:key_<name> + the kebab-case
            // alias.
            "rotate_cw" | "rotate-cw" => RotateCw,
            "rotate_ccw" | "rotate-ccw" => RotateCcw,
            "toggle_scrollbar" | "toggle-scrollbar" => ToggleScrollbar,
            "toggle_read_only"
            | "toggle-read-only"
            | "read_only"
            | "read-only"
            | "toggle_pane_read_only" => TogglePaneReadOnly,
            "edit_window_title" | "edit-window-title" => EditWindowTitle,
            "edit_tab_title" | "edit-tab-title" => EditTabTitle,
            "edit_terminal_title"
            | "edit-terminal-title"
            | "edit_pane_title"
            | "edit-pane-title" => EditPaneTitle,
            "insert_number" | "insert-number" | "insert_pane_number" | "insert-pane-number" => {
                InsertPaneNumber
            }
            "insert_padded" | "insert-padded" | "insert_pane_padded" | "insert-pane-padded" => {
                InsertPanePadded
            }
            "insert_name" | "insert-name" | "insert_pane_name" | "insert-pane-name"
            | "insert_term_name" | "insert-term-name" => InsertPaneName,
            "open_cwd" | "open-cwd" | "open_cwd_in_file_manager" | "open-cwd-in-file-manager" => {
                OpenCwdInFileManager
            }
            "next_profile" | "next-profile" => NextProfile,
            "previous_profile" | "previous-profile" | "prev_profile" | "prev-profile" => {
                PrevProfile
            }
            "zoom_in_all" | "zoom-in-all" => ZoomInAll,
            "zoom_out_all" | "zoom-out-all" => ZoomOutAll,
            "zoom_normal_all" | "zoom-normal-all" | "reset_zoom_all" => ZoomNormalAll,
            "reset_clear" | "reset-clear" | "reset_and_clear" | "reset-and-clear" => ResetAndClear,
            "toggle_light_dark"
            | "toggle-light-dark"
            | "toggle_theme_variant"
            | "toggle-theme-variant" => ToggleLightDark,
            "toggle_session_log" | "toggle-session-log" | "start_logger" | "start-logger"
            | "stop_logger" | "stop-logger" => ToggleSessionLog,
            "take_screenshot" | "take-screenshot" | "terminalshot" | "screenshot" => TakeScreenshot,
            "create_group" | "create-group" => CreateGroup,
            "group_tab" | "group-tab" => GroupTab,
            "group_win" | "group-win" | "group_window" | "group-window" => GroupWindow,
            "ungroup_tab" | "ungroup-tab" => UngroupTab,
            "ungroup_win" | "ungroup-win" | "ungroup_window" | "ungroup-window" => UngroupWindow,
            "page_up_half" | "page-up-half" | "scroll_page_up_half" => ScrollPageUpHalf,
            "page_down_half" | "page-down-half" | "scroll_page_down_half" => ScrollPageDownHalf,
            "paste_selection" | "paste-selection" | "paste_primary" => PastePrimary,
            "hide_window"
            | "hide-window"
            | "toggle_window"
            | "toggle-window"
            | "toggle_window_visibility" => ToggleWindowVisibility,
            "move_tab_to_window" | "move-tab-to-window" => MoveTabToWindow,
            "move_tab_to_new_window" | "move-tab-to-new-window" | "detach_tab" | "detach-tab" => {
                MoveTabToNewWindow
            }
            "edit_pane_group" | "edit-pane-group" | "edit_group" | "edit-group" => EditPaneGroup,
            "new_ssh" | "ssh" => OpenSsh,
            "command_palette" | "palette" => CommandPalette,
            "hint_mode" | "hints" | "quick_select" => HintMode,
            "context_menu" | "open_context_menu" => OpenContextMenu,
            "undo_close_tab" | "reopen_tab" | "restore_tab" => UndoCloseTab,
            "duplicate_tab" => DuplicateTab,
            "duplicate_pane" => DuplicatePane,
            "next_theme" => NextTheme,
            "prev_theme" | "previous_theme" => PrevTheme,
            "reload_config" => ReloadConfig,
            // Keyboard access to the update banner.
            "open_update" | "open-update" => OpenUpdate,
            "dismiss_update" | "dismiss-update" => DismissUpdate,
            // Dropdown parity: the About panel.
            "about" | "show_about" | "show-about" => About,
            // `goto_tab:N` where N is 1-based (Terminator / kitty syntax —
            // "Alt+1 = first tab" is the user mental model). Internally we
            // store the zero-based index so the handler can clamp against
            // `tabs.len()` without an off-by-one dance.
            other => {
                if let Some(rest) = other.strip_prefix("goto_tab:")
                    && let Ok(n) = rest.parse::<u8>()
                    && n >= 1
                {
                    return Some(GotoTab(n - 1));
                }
                // Terminator's `switch_to_tab_N` (1-based, N = 1..=10) — accept
                // it as an alias of `goto_tab:N` so a verbatim Terminator config
                // imports. `switch-to-tab-N` (kebab) is accepted too.
                if let Some(rest) = other
                    .strip_prefix("switch_to_tab_")
                    .or_else(|| other.strip_prefix("switch-to-tab-"))
                    && let Ok(n) = rest.parse::<u8>()
                    && n >= 1
                {
                    return Some(GotoTab(n - 1));
                }
                // Dropdown parity: `new_tab_shell_N` (1-based) opens the
                // Nth new-tab `▾` dropdown entry — Windows Terminal's
                // Ctrl+Shift+N profile shortcuts. Kebab accepted too.
                if let Some(rest) = other
                    .strip_prefix("new_tab_shell_")
                    .or_else(|| other.strip_prefix("new-tab-shell-"))
                    && let Ok(n) = rest.parse::<u8>()
                    && n >= 1
                {
                    return Some(NewTabShell(n - 1));
                }
                return None;
            }
        })
    }
}

fn parse_key(s: &str) -> Option<Key> {
    let l = s.to_ascii_lowercase();
    Some(match l.as_str() {
        "up" => Key::Up,
        "down" => Key::Down,
        "left" => Key::Left,
        "right" => Key::Right,
        "page_up" | "pageup" | "prior" => Key::PageUp,
        "page_down" | "pagedown" | "next" => Key::PageDown,
        "home" => Key::Home,
        "end" => Key::End,
        "enter" | "return" => Key::Enter,
        "tab" => Key::Tab,
        "escape" | "esc" => Key::Escape,
        "backspace" | "bs" => Key::Backspace,
        "delete" | "del" => Key::Delete,
        // `Menu` is the GTK accelerator (and so Terminator) spelling, and
        // `context_menu` Ghostty's.
        "menu" | "context_menu" | "contextmenu" | "apps" => Key::Menu,
        "plus" => Key::Char('+'),
        "minus" => Key::Char('-'),
        "equal" => Key::Char('='),
        "comma" => Key::Char(','),
        "period" => Key::Char('.'),
        "bracketleft" => Key::Char('['),
        "bracketright" => Key::Char(']'),
        "braceleft" => Key::Char('{'),
        "braceright" => Key::Char('}'),
        "semicolon" => Key::Char(';'),
        "colon" => Key::Char(':'),
        "apostrophe" => Key::Char('\''),
        "quotedbl" => Key::Char('"'),
        "grave" => Key::Char('`'),
        "asciitilde" => Key::Char('~'),
        "backslash" => Key::Char('\\'),
        "slash" => Key::Char('/'),
        "question" => Key::Char('?'),
        "exclam" => Key::Char('!'),
        "at" => Key::Char('@'),
        "numbersign" => Key::Char('#'),
        "dollar" => Key::Char('$'),
        "percent" => Key::Char('%'),
        "asciicircum" => Key::Char('^'),
        "ampersand" => Key::Char('&'),
        "asterisk" => Key::Char('*'),
        "parenleft" => Key::Char('('),
        "parenright" => Key::Char(')'),
        "less" => Key::Char('<'),
        "greater" => Key::Char('>'),
        "underscore" => Key::Char('_'),
        "bar" => Key::Char('|'),
        "space" => Key::Char(' '),
        _ => {
            // Only F1..=F12 are real. The winit→Key bridge
            // (app.rs) maps F1..F12 only; F0 and F13+ can never arrive, so a
            // binding to them was silently dead. Reject out-of-range so the
            // user's typo surfaces instead of binding to nothing. (`f13` then
            // falls through and fails the single-char arm → None.)
            if let Some(n) = l.strip_prefix('f')
                && let Ok(num) = n.parse::<u8>()
                && (1..=12).contains(&num)
            {
                return Some(Key::F(num));
            }
            let mut ch = l.chars();
            let c = ch.next()?;
            if ch.next().is_some() {
                return None;
            }
            Key::Char(c)
        }
    })
}

/// Parse a Ghostty trigger such as `ctrl+shift+o`.
/// Rewrite a GTK accelerator into kettle's `+`-separated trigger form.
///
/// Terminator writes every binding as a GTK accelerator (`<Control><Shift>t`,
/// `<Alt>1`), with angle-bracketed modifiers and no separator before the key.
/// kettle splits on `+`, so without this rewrite every keybinding line in a
/// Terminator config would be one unrecognised token and bind nothing, and the
/// ~79 Terminator action-name aliases would be unreachable from a copied file.
///
/// Borrows the input back untouched when it carries no `<`, so kettle's own
/// `ctrl+shift+t` spelling costs nothing extra. This runs for every trigger in
/// every config, and all but imported ones are already in kettle's spelling.
fn normalize_gtk_accelerator(s: &str) -> Option<std::borrow::Cow<'_, str>> {
    if !s.contains('<') {
        return Some(std::borrow::Cow::Borrowed(s));
    }
    let mut parts: Vec<String> = Vec::new();
    let mut rest = s.trim();
    while let Some(open) = rest.find('<') {
        // Anything before a `<` is stray text; GTK accelerators put modifiers
        // first, so treat it as part of the key tail rather than guessing.
        if open > 0 {
            break;
        }
        let Some(close) = rest.find('>') else {
            // No closing `>`, so this is kettle's own grammar, where `<` is an
            // ordinary key (`keybind = <=copy`). Whatever remains becomes the
            // key; a genuine typo like `<Control` then fails at the key parser.
            break;
        };
        let modifier = &rest[open + 1..close];
        if modifier.is_empty() {
            // `<>t` is malformed. Dropping the empty group would bind the bare
            // key `t`, and typing that letter would fire the action instead of
            // reaching the shell. A malformed accelerator must bind NOTHING;
            // the unknown-value diagnostic then names the line.
            return None;
        }
        parts.push(modifier.to_string());
        rest = &rest[close + 1..];
    }
    let key = rest.trim();
    if key.is_empty() {
        // Modifiers with no key (`<Control><Shift>`) is not a chord.
        return None;
    }
    parts.push(key.to_string());
    Some(std::borrow::Cow::Owned(parts.join("+")))
}

pub fn parse_trigger(s: &str) -> Option<Trigger> {
    let trigger = parse_symbolic_trigger(s)?;
    Some(Trigger::new(trigger.mods, trigger.key))
}

/// Global shortcuts resolve symbols against the native keyboard map, without
/// the US number-row aliases used by ordinary keybinding defaults.
pub(crate) fn parse_symbolic_trigger(s: &str) -> Option<Trigger> {
    let s = normalize_gtk_accelerator(s)?;
    let mut mods = Mods::empty();
    let mut key: Option<Key> = None;
    let parts: Vec<&str> = s.split('+').collect();
    let last_idx = parts.len().checked_sub(1)?;
    for (i, part) in parts.iter().enumerate() {
        let lower = part.trim().to_ascii_lowercase();
        // Modifier aliases. The Super-key family is over-covered on
        // purpose: it has different names on every OS / WM / config
        // ecosystem (`super` X11, `cmd`/`command` macOS, `win`/
        // `windows` PC keyboards, `meta` historical X11 / Emacs,
        // `logo` Qt's spelling), and a user copying a chord from
        // their old config shouldn't have to relearn the name kettle
        // happens to call it.
        let added_mod = match lower.as_str() {
            "shift" => {
                mods |= Mods::SHIFT;
                true
            }
            // GTK's accelerator parser accepts `Ctl` as well as `Ctrl` and
            // `Control`, and Terminator configs are written by GTK.
            //
            // `Primary` is GTK's portable spelling, and it is what its own
            // documentation tells people to write. On the Linux desktops
            // Terminator runs on it means Control, so that is what a chord
            // copied out of one of those configs meant when the user wrote it.
            // Mapping it to Control everywhere keeps the binding they had,
            // rather than moving it to a different key on one platform.
            "ctrl" | "control" | "ctl" | "primary" => {
                mods |= Mods::CTRL;
                true
            }
            "alt" | "opt" | "option" => {
                mods |= Mods::ALT;
                true
            }
            "super" | "cmd" | "command" | "win" | "windows" | "meta" | "logo" => {
                mods |= Mods::SUPER;
                true
            }
            _ => false,
        };
        if !added_mod {
            // Strict-mode rejection: a non-modifier in any but the
            // last `+`-separated slot is a typo. Skipping it would turn
            // `cttrl+t` into a plain `t` binding that fires while the user
            // types normally. Returning None lets `--check-config` (which
            // gates triggers via `parse_trigger(..).is_some()` in
            // `detect_malformed_values`) surface the bad line.
            if i != last_idx {
                return None;
            }
            key = parse_key(&lower);
        }
    }
    Some(Trigger { mods, key: key? })
}

pub type Bindings = HashMap<Trigger, Action>;

/// Terminator-compatible defaults (see plan / terminatorlib/config.py).
pub fn defaults() -> Bindings {
    defaults_audit().0
}

/// `defaults()` plus the *ordered* list of every trigger the builder
/// called `bind()` on (including duplicates). The bindings map already
/// has cardinality `<= bind_calls.len()` by HashMap semantics; the
/// test `defaults_has_no_shadow_collisions` asserts equality so a
/// future binding that silently shadows an earlier one fails CI. Pure,
/// allocates one extra Vec; not on the hot path.
pub fn defaults_audit() -> (Bindings, Vec<Trigger>) {
    use Action::*;
    use Key::*;
    let c = Mods::CTRL;
    let cs = Mods::CTRL | Mods::SHIFT;
    let a = Mods::ALT;
    // `su` (Super alone) is used by the non-Windows defaults below. On
    // Windows the broadcast chord is Ctrl+Shift+G (Game Bar owns Win+G), so
    // gate the binding to avoid an unused-variable warning.
    #[cfg(not(windows))]
    let su = Mods::SUPER;
    let sus = Mods::SUPER | Mods::SHIFT;
    let mut m = Bindings::new();
    let mut triggers: Vec<Trigger> = Vec::new();
    let mut bind = |mods: Mods, k: Key, act: Action| {
        let t = Trigger::new(mods, k);
        triggers.push(t);
        m.insert(t, act);
    };
    // Terminator parity: Ctrl+Shift+O = split horizontally (top/bottom),
    // Ctrl+Shift+E = split vertically (left/right).
    bind(cs, Char('o'), SplitDown);
    bind(cs, Char('e'), SplitRight);
    bind(cs, Char('a'), SplitAuto);
    bind(cs, Char('t'), NewTab);
    bind(cs, Char('w'), ClosePane);
    bind(cs, Char('q'), CloseWindow);
    bind(cs, Char('i'), NewWindow);
    bind(cs, Char('n'), FocusNext);
    bind(cs, Char('p'), FocusPrev);
    #[cfg(not(target_os = "macos"))]
    {
        bind(a, Up, FocusUp);
        bind(a, Down, FocusDown);
        bind(a, Left, FocusLeft);
        bind(a, Right, FocusRight);
    }
    #[cfg(target_os = "macos")]
    {
        // Two directional chords, both supported, `Cmd+Opt+Arrow` documented
        // first. It is what iTerm2 ("Select Split Pane") and Ghostty
        // (`super+alt+arrow_left=goto_split:left`) both ship, so a user
        // arriving from either presses it before reading anything. It was
        // unbound here, and an unbound chord fails silently: no movement, no
        // error, no hint that a different one exists.
        //
        // `Ctrl+Cmd+Arrow` stays bound for everyone whose fingers already know
        // it. Unbinding would not hand the chord to something better — a
        // Cmd-bearing chord has no PTY encoding, so it would simply go dead.
        //
        // `Ctrl+Opt+Arrow` is deliberately NOT bound: Ctrl+Option is the
        // default VoiceOver modifier and VO+Arrow moves the VoiceOver cursor.
        // Bare Option+Arrow stays free too, for shell word motion —
        // `macos_option_arrows_reach_the_pty_and_directional_focus_stays_bound`
        // guards both of those.
        let cmd_opt = Mods::ALT | Mods::SUPER;
        let ctrl_cmd = Mods::CTRL | Mods::SUPER;
        for mods in [cmd_opt, ctrl_cmd] {
            bind(mods, Up, FocusUp);
            bind(mods, Down, FocusDown);
            bind(mods, Left, FocusLeft);
            bind(mods, Right, FocusRight);
        }
    }
    // Terminator-style Shift+Arrow split resize, the only resize chord.
    // `Ctrl+Shift+Up/Down` is taken for `ScrollLineUp/Down`, so binding
    // `Ctrl+Shift+Left/Right` to Resize alone would give an inconsistent
    // four-direction map (Up/Down scroll, Left/Right resize). The README and
    // keybind table reflect this.
    let sh = Mods::SHIFT;
    bind(sh, Up, ResizeUp);
    bind(sh, Down, ResizeDown);
    bind(sh, Left, ResizeLeft);
    bind(sh, Right, ResizeRight);
    bind(c, PageDown, NextTab);
    bind(c, PageUp, PrevTab);
    bind(cs, PageDown, MoveTabRight);
    bind(cs, PageUp, MoveTabLeft);
    bind(cs, Char('c'), Copy);
    bind(cs, Char('v'), Paste);
    bind(cs, Char('f'), StartSearch);
    bind(cs | a, Char('f'), StartGlobalSearch);
    // Ctrl+Alt with printable text is Windows AltGr composition.
    #[cfg(not(target_os = "macos"))]
    bind(a, Char('r'), ToggleSearchRegex);
    #[cfg(target_os = "macos")]
    bind(Mods::SUPER | a, Char('r'), ToggleSearchRegex);
    // Font-size zoom: every variant of "Ctrl + the plus/minus area" maps
    // to the same action. The `+` glyph on a US layout *is* `Shift+=` —
    // winit reports the chord as `mods = Ctrl+Shift, key = '+'`, which
    // wouldn't match a bare `Ctrl+Plus` binding. Cover all four sensible
    // combinations so muscle memory works regardless of layout / whether
    // the user thinks of it as `Ctrl++`, `Ctrl+=`, or `Ctrl+Shift+=`.
    bind(c, Char('+'), IncreaseFontSize);
    bind(c, Char('='), IncreaseFontSize);
    bind(cs, Char('+'), IncreaseFontSize);
    bind(cs, Char('='), IncreaseFontSize);
    // Ctrl+Minus needs no Shift, so unlike Ctrl+Plus it has no Shift
    // variant: `Ctrl+Shift+-` is `Ctrl+_`, which is undo in Claude Code, zsh,
    // bash, emacs and nano, and stays theirs.
    bind(c, Char('-'), DecreaseFontSize);
    bind(c, Char('0'), ResetFontSize);
    bind(cs, Char('x'), ToggleZoom);
    bind(cs, Char('r'), Reset);
    // Broadcast toggle. Windows uses Ctrl+Shift+G because Game Bar owns Win+G.
    // macOS uses Ctrl+Cmd+B: Cmd+G / Cmd+Shift+G are Find Next / Previous, and
    // accidentally enabling broadcast from Find would duplicate later input
    // into every pane. Ctrl+Cmd+B has no standard macOS system meaning, keeps
    // the mnemonic, and is free in this map.
    #[cfg(windows)]
    bind(cs, Char('g'), ToggleBroadcastAll);
    #[cfg(all(not(windows), not(target_os = "macos")))]
    bind(su, Char('g'), ToggleBroadcastAll);
    #[cfg(target_os = "macos")]
    bind(Mods::CTRL | Mods::SUPER, Char('b'), ToggleBroadcastAll);
    #[cfg(not(target_os = "macos"))]
    bind(sus, Char('g'), ToggleBroadcastOff);
    #[cfg(target_os = "macos")]
    bind(
        Mods::CTRL | Mods::SHIFT | Mods::SUPER,
        Char('b'),
        ToggleBroadcastOff,
    );
    // Ctrl+Shift+Cmd+I opens the media viewer on the focused pane's latest
    // item (I for image). It is not a standard macOS shortcut, and with all
    // three modifiers no other default here can shadow it; Ctrl+Shift+I
    // stays NewWindow.
    #[cfg(target_os = "macos")]
    bind(
        Mods::CTRL | Mods::SHIFT | Mods::SUPER,
        Char('i'),
        OpenMediaShelf,
    );
    bind(Mods::empty(), F(11), ToggleFullscreen);
    // The Menu key opens the terminal menu, as it does in GNOME Terminal and
    // Terminator; without it the arrows meant for the menu reach the shell.
    // Shift+F10, the other standard menu chord, stays the program's, since
    // full-screen programs use it. Not on macOS: winit never reports the
    // key there, so the binding could not fire.
    #[cfg(not(target_os = "macos"))]
    bind(Mods::empty(), Menu, OpenContextMenu);
    bind(cs, Char('m'), ReloadConfig);
    // Ctrl+, opens the Settings overlay (VS Code / common
    // convention). Ctrl+, is otherwise unused by shells, and the overlay is
    // also reachable from the right-click menu.
    bind(c, Char(','), OpenSettings);
    bind(c, Up, JumpPrevPrompt);
    bind(c, Down, JumpNextPrompt);
    bind(cs, Char('s'), OpenSsh);
    bind(cs, Char('k'), CommandPalette);
    bind(cs, Char('h'), HintMode);
    #[cfg(target_os = "macos")]
    {
        // Native macOS chords are additive: the portable Ctrl+Shift map above
        // remains available for users sharing one config across platforms.
        bind(su, Char('c'), Copy);
        bind(su, Char('v'), Paste);
        bind(su, Char('t'), NewTab);
        bind(su, Char('n'), NewWindow);
        // Cmd+W is Close Tab, as in Apple Terminal. Binding it to ClosePane
        // would silently close only the focused split of a split tab, which is
        // not what the standard close chord means on this platform; panes close
        // with the portable Ctrl+Shift+W.
        bind(su, Char('w'), CloseTab);
        // Cmd+D splits beside and Shift+Cmd+D splits below: the chords iTerm2,
        // Ghostty and Warp share, so a split is where macOS users reach first.
        bind(su, Char('d'), SplitRight);
        bind(sus, Char('d'), SplitDown);
        bind(su, Char('f'), StartSearch);
        bind(sus, Char('f'), StartGlobalSearch);
        // Cmd+K clears the scrollback in Apple Terminal and iTerm2; the command
        // palette keeps its portable Ctrl+Shift+K and gains Shift+Cmd+P, the
        // chord every VS Code user already has in their fingers.
        bind(su, Char('k'), ClearHistory);
        bind(sus, Char('p'), CommandPalette);
        // The tab, window and select-all chords of Terminal, Safari, iTerm2
        // and Ghostty. With Shift held, AppKit reports the shifted glyph (`}`
        // and `{` on a US layout); `Trigger::new` folds that into the
        // bracket, so each chord is one binding a user can rebind or unbind
        // whole.
        bind(sus, Char(']'), NextTab);
        bind(sus, Char('['), PrevTab);
        bind(sus, Char('w'), CloseWindow);
        bind(su, Char('a'), SelectAll);
        bind(su, Char(','), OpenSettings);
        bind(su, Char('='), IncreaseFontSize);
        bind(su, Char('+'), IncreaseFontSize);
        bind(sus, Char('='), IncreaseFontSize);
        bind(sus, Char('+'), IncreaseFontSize);
        bind(su, Char('-'), DecreaseFontSize);
        bind(su, Char('0'), ResetFontSize);
        bind(su, Up, JumpPrevPrompt);
        bind(su, Down, JumpNextPrompt);
        // Cmd+Backspace deletes to the start of the line in every native macOS
        // text field, and Super reaches a terminal application through nothing
        // but the Kitty protocol — so without a binding the chord was simply
        // dead. `\x15` is what Ghostty ships and what iTerm2's Natural Text
        // Editing preset sends: `unix-line-discard` in readline,
        // `kill-whole-line` in zsh's emacs keymap, `i_CTRL-U` in nvim insert
        // mode. A binding rather than an encoder fallback on purpose: it fires
        // whatever the client negotiated, where a fallback would defer to the
        // Kitty protocol and go dead in exactly the TUIs that negotiate it.
        // `keybind = cmd+backspace=unbind` turns it off.
        bind(su, Backspace, SendText("\x15".into()));
        for n in 1u8..=9 {
            bind(su, Char((b'0' + n) as char), GotoTab(n - 1));
        }
    }
    // Ctrl+Shift+Space toggles vi-mode (Alacritty default).
    bind(cs, Char(' '), ToggleViMode);
    bind(Mods::SHIFT, PageUp, ScrollPageUp);
    bind(Mods::SHIFT, PageDown, ScrollPageDown);
    // Ctrl+Shift+Up/Down for line-by-line scrollback. Matches Alacritty's
    // `Ctrl+Shift+Up/Down → ScrollLineUp/Down` and the same chord on kitty
    // (`shift+up/down`, but ctrl-shift conflicts less with shell history
    // navigation than plain shift) and WezTerm (`Ctrl+Shift+UpArrow →
    // ScrollByLine(-1)`).
    bind(cs, Up, ScrollLineUp);
    bind(cs, Down, ScrollLineDown);
    // Shift+Home/End extend the text selection to the top / bottom of the buffer
    // (the AskUbuntu "select all in terminator" gesture). Ctrl+Home / Ctrl+End
    // scroll to the extremes, so both behaviors stay reachable.
    bind(Mods::SHIFT, Home, SelectToTop);
    bind(Mods::SHIFT, End, SelectToBottom);
    bind(c, Home, ScrollToTop);
    bind(c, End, ScrollToBottom);
    // Alt+1..9 jumps to tab 1..9 (kitty / Terminator / Ghostty parity).
    // No-op when the requested tab doesn't exist — the app-side handler
    // already clamps against `tabs.len()`.
    for n in 1u8..=9 {
        bind(a, Char((b'0' + n) as char), GotoTab(n - 1));
    }
    // Dropdown parity (Windows Terminal's Ctrl+Shift+1..9 profile
    // shortcuts): open the Nth new-tab dropdown entry. Trigger::new
    // canonicalizes winit's US-shifted symbols to the digit spelling.
    for n in 1u8..=9 {
        bind(cs, Char((b'0' + n) as char), NewTabShell(n - 1));
    }
    (m, triggers)
}

/// Apply a `keybind = trigger=action` line on top of an existing map.
///
/// The action text `unbind` (also `none`, or empty after the `=`) **removes**
/// the trigger from the map rather than inserting — that's the only way for
/// a user to remove a default like `Ctrl+Shift+C` they want their shell or
/// another tool to receive instead. Matches Ghostty's `unbind` and WezTerm's
/// `DisableDefaultAssignment` / Alacritty's empty-action behavior.
///
/// Returns the trigger when the line bound one, so the config can record it
/// as the user's own (`Config::keybinds_declared`).
pub fn apply_keybind(map: &mut Bindings, value: &str) -> Option<Trigger> {
    if value.is_empty() {
        return None;
    }
    // Split on the LAST `=`, not the first. The trigger can
    // BE the `=` key (a shipped default binding), so `ctrl+==increase_font_size`
    // must parse as trigger `ctrl+=` / action `increase_font_size`. Action text
    // never contains `=` (a `text:` payload spells it `\x3d`), so the final `=`
    // is unambiguously the separator.
    let (trig, act) = value.rsplit_once('=')?;
    let t = parse_trigger(trig)?;
    let act_trim = act.trim();
    if is_unbind_token(act_trim) {
        map.remove(&t);
        return None;
    }
    let a = Action::from_name(act)?;
    map.insert(t, a);
    Some(t)
}

/// Bind `value` (`trigger=action`) as the ONLY chord for that action, dropping
/// any chord already bound to it.
///
/// This is Terminator's `[keybindings]` semantics, and it is deliberately NOT
/// what [`apply_keybind`] does. kettle's own `keybind = trigger=action` grammar
/// is additive on purpose — a user can give one action several chords.
/// Terminator's grammar is the inverse, `action = accelerator`: one accelerator
/// per action, and writing one means "this is the key for this", not "here is
/// another key for this".
///
/// Treating an imported line as additive would leave kettle's stock chord live
/// alongside the imported one. Someone rebinding `new_tab` precisely BECAUSE
/// Ctrl+Shift+T collides with tmux, AstroNvim, or an agent CLI would find the
/// chord still captured after the import.
///
/// Returns the trigger when the line bound one, like [`apply_keybind`].
pub fn apply_exclusive_keybind(map: &mut Bindings, value: &str) -> Option<Trigger> {
    let (trig, act) = value.rsplit_once('=')?;
    let t = parse_trigger(trig)?;
    let act_trim = act.trim();
    if is_unbind_token(act_trim) {
        map.remove(&t);
        return None;
    }
    let a = Action::from_name(act)?;
    // Drop every OTHER chord for this action first. Parameterized actions
    // (`goto_tab:3`) compare by value, so rebinding one tab's chord leaves the
    // other tabs' chords alone.
    map.retain(|existing, bound| *existing == t || *bound != a);
    map.insert(t, a);
    Some(t)
}

/// Remove every chord bound to `action_name`.
///
/// Terminator's `[keybindings]` grammar disables a shortcut by giving it an
/// empty accelerator — its shipped defaults contain several, and its
/// preferences UI writes one when a binding is cleared. Honoring those lines
/// frees kettle's default chord too, so a config can hand it back to tmux,
/// AstroNvim, or an agent CLI.
pub fn unbind_action(map: &mut Bindings, action_name: &str) {
    let Some(a) = Action::from_name(action_name) else {
        return;
    };
    map.retain(|_, bound| *bound != a);
}

/// Recognize the unbind sentinels: empty, `unbind`, `none`, `null`, `false`.
/// Pure so `detect_malformed_values` and `apply_keybind` agree on what's
/// valid action text (a sentinel here means "remove", not "malformed").
pub(crate) fn is_unbind_token(s: &str) -> bool {
    matches!(
        s.to_ascii_lowercase().as_str(),
        "" | "unbind" | "none" | "null" | "false"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn production_source() -> String {
        let production = kettle_test_support::production_source(include_str!("keybinds.rs"));
        assert!(
            !production.contains("fn production_source()"),
            "the production slice retained its own helper"
        );
        assert!(
            !production.contains("#[test]"),
            "the production slice retained a test function"
        );
        assert!(
            !production.contains("#[cfg(test)]"),
            "the production slice retained a test-only item"
        );
        production
    }

    #[test]
    fn review_regression_search_regex_has_a_composition_safe_default() {
        assert_eq!(
            Action::from_name("toggle_search_regex"),
            Some(Action::ToggleSearchRegex)
        );
        let bindings = defaults();
        assert_eq!(
            bindings.get(&Trigger {
                mods: if cfg!(target_os = "macos") {
                    Mods::SUPER | Mods::ALT
                } else {
                    Mods::ALT
                },
                key: Key::Char('r')
            }),
            Some(&Action::ToggleSearchRegex)
        );
    }

    #[test]
    fn diagram_previews_and_agent_setup_parse_without_a_default_shortcut() {
        for (names, action) in [
            (
                ["render_clipboard_as_diagram", "render-clipboard-as-diagram"],
                Action::RenderClipboardAsDiagram,
            ),
            (
                ["render_selection_as_diagram", "render-selection-as-diagram"],
                Action::RenderSelectionAsDiagram,
            ),
            (
                ["copy_agent_setup", "copy-agent-setup"],
                Action::CopyAgentSetup,
            ),
        ] {
            for name in names {
                assert_eq!(Action::from_name(name), Some(action.clone()), "{name}");
            }
            assert!(
                !defaults().values().any(|bound| *bound == action),
                "{action:?} has no default binding"
            );
        }
    }

    /// Only F1..=F12 are real keys (the winit→Key bridge maps no
    /// others), so `parse_key` must reject F0 and F13+ rather than accept a
    /// binding that can never fire.
    #[test]
    fn parse_key_rejects_out_of_range_fkeys() {
        assert_eq!(parse_key("f1"), Some(Key::F(1)));
        assert_eq!(parse_key("f12"), Some(Key::F(12)));
        assert_eq!(parse_key("f0"), None, "F0 is not a real key");
        assert_eq!(parse_key("f13"), None, "F13+ never arrives from winit");
        assert_eq!(parse_key("f255"), None);
    }

    /// `Trigger::label()` must round-trip through `parse_trigger`
    /// for every `Key` variant — the interactive keybind editor uses `label()`
    /// as the config-file serializer (`keybind = <label>=<action>`), so a
    /// non-round-tripping label would persist a binding the parser can't read
    /// back. Covers modifiers, letters, punctuation aliases, named keys, F-keys.
    #[test]
    fn trigger_label_round_trips_through_parse() {
        let cs = Mods::CTRL | Mods::SHIFT;
        let cases = [
            Trigger::new(cs, Key::Char('e')),
            Trigger::new(Mods::CTRL, Key::Char(',')),
            Trigger::new(Mods::ALT, Key::Left),
            Trigger::new(Mods::SUPER | Mods::SHIFT, Key::Char('g')),
            Trigger::new(Mods::CTRL, Key::Char('+')),
            Trigger::new(Mods::CTRL, Key::Char('-')),
            Trigger::new(Mods::CTRL, Key::Char('=')),
            Trigger::new(Mods::empty(), Key::F(5)),
            Trigger::new(cs, Key::PageUp),
            Trigger::new(Mods::ALT, Key::Char('1')),
            Trigger::new(cs, Key::Enter),
            Trigger::new(Mods::CTRL, Key::Up),
            Trigger::new(cs, Key::Char(' ')),
            Trigger::new(Mods::empty(), Key::Menu),
            Trigger::new(Mods::SHIFT, Key::Menu),
        ];
        for t in cases {
            let label = t.label();
            assert_eq!(
                parse_trigger(&label),
                Some(t),
                "label {label:?} did not round-trip back to {t:?}"
            );
        }
    }

    #[test]
    fn trigger_label_formats() {
        let t = Trigger::new(Mods::CTRL | Mods::SHIFT, Key::Char('e'));
        assert_eq!(t.label(), "Ctrl+Shift+E");
        assert_eq!(Trigger::new(Mods::empty(), Key::F(5)).label(), "F5");
        let alt_left = Trigger::new(Mods::ALT, Key::Left).label();
        let super_t = Trigger::new(Mods::SUPER, Key::Char('t')).label();
        if cfg!(target_os = "macos") {
            assert_eq!((alt_left.as_str(), super_t.as_str()), ("Opt+Left", "Cmd+T"));
        } else {
            assert_eq!(
                (alt_left.as_str(), super_t.as_str()),
                ("Alt+Left", "Super+T")
            );
        }
    }

    #[test]
    fn trigger_label_uses_named_tokens_for_plus_minus_equal() {
        // `parse_key` accepts `plus` / `minus` / `equal` as named tokens
        // for the punctuation keys, and `label()` mirrors that. Otherwise
        // `kettle --list-keybinds` would print `Ctrl++` (which `+` is the
        // key?), `Ctrl+-` (looks like a trailing dash) and `Ctrl+=` (looks
        // like an assignment). kitty and Ghostty print `Plus`/`Minus`/`Equal`
        // in their keymaps for the same reason.
        let c = Mods::CTRL;
        assert_eq!(Trigger::new(c, Key::Char('+')).label(), "Ctrl+Plus");
        assert_eq!(Trigger::new(c, Key::Char('-')).label(), "Ctrl+Minus");
        assert_eq!(Trigger::new(c, Key::Char('=')).label(), "Ctrl+Equal");
        assert_eq!(
            Trigger::new(Mods::CTRL | Mods::SHIFT, Key::Char(' ')).label(),
            "Ctrl+Shift+Space"
        );
        // Other punctuation that isn't a named-parse token still uses
        // the raw char (uppercased where applicable).
        assert_eq!(Trigger::new(c, Key::Char(',')).label(), "Ctrl+,");
        assert_eq!(Trigger::new(c, Key::Char('/')).label(), "Ctrl+/");
        // Plain letters unchanged — regression for the existing test.
        assert_eq!(Trigger::new(c, Key::Char('a')).label(), "Ctrl+A");
    }

    #[test]
    fn parse_trigger_accepts_super_aliases_and_rejects_typos() {
        // The Super key has different names in different worlds —
        // `super` (X11), `cmd`/`command` (macOS), `win`/`windows`
        // (Windows), `meta` (historical X11 / Emacs), `logo` (Qt).
        // All map to the same Mods::SUPER bit.
        let s_t = Trigger::new(Mods::SUPER, Key::Char('t'));
        assert_eq!(parse_trigger("super+t"), Some(s_t));
        assert_eq!(parse_trigger("cmd+t"), Some(s_t));
        assert_eq!(parse_trigger("command+t"), Some(s_t));
        assert_eq!(parse_trigger("win+t"), Some(s_t));
        assert_eq!(parse_trigger("windows+t"), Some(s_t));
        assert_eq!(parse_trigger("meta+t"), Some(s_t));
        assert_eq!(parse_trigger("logo+t"), Some(s_t));
        // Case-insensitive (`Ctrl` / `WIN` / `Cmd`).
        assert_eq!(parse_trigger("WIN+T"), Some(s_t));
        // GTK's portable spelling, which is what its own docs tell people to
        // write and what a Terminator config copied off a Linux desktop
        // contains.
        let c_t = Trigger::new(Mods::CTRL, Key::Char('t'));
        assert_eq!(parse_trigger("primary+t"), Some(c_t));
        assert_eq!(parse_trigger("<Primary>t"), Some(c_t));
        assert_eq!(
            parse_trigger("<Primary><Shift>t"),
            Some(Trigger::new(Mods::CTRL | Mods::SHIFT, Key::Char('t')))
        );
        // Multi-modifier still works (regression).
        assert_eq!(
            parse_trigger("ctrl+shift+c"),
            Some(Trigger::new(Mods::CTRL | Mods::SHIFT, Key::Char('c'))),
        );
        // Modifiers can appear in any order before the key.
        assert_eq!(
            parse_trigger("win+ctrl+t"),
            Some(Trigger::new(Mods::SUPER | Mods::CTRL, Key::Char('t'))),
        );
        // Strict rejection: a typo'd modifier name in a non-final
        // position fails the parse, so `--check-config` flags the line
        // as malformed instead of a hidden plain-key binding stomping on
        // normal typing.
        assert_eq!(parse_trigger("cttrl+t"), None);
        assert_eq!(parse_trigger("contorl+t"), None);
        assert_eq!(parse_trigger("supre+t"), None);
        // Bare key (no modifiers) still parses — keybinds like `f5`
        // are legitimate.
        assert_eq!(
            parse_trigger("f5"),
            Some(Trigger::new(Mods::empty(), Key::F(5))),
        );
    }

    #[test]
    fn action_from_name_is_case_insensitive() {
        // Same pattern as `enum_keys_are_case_insensitive`. A capitalized
        // `keybind = ctrl+shift+c = Copy` must bind rather than fall
        // through apply_keybind's silent-skip path.
        use Action::*;
        assert_eq!(Action::from_name("Copy"), Some(Copy));
        assert_eq!(Action::from_name("COPY"), Some(Copy));
        assert_eq!(Action::from_name("copy"), Some(Copy));
        // Multi-word names with underscores too.
        assert_eq!(
            Action::from_name("INCREASE_FONT_SIZE"),
            Some(IncreaseFontSize)
        );
        assert_eq!(Action::from_name("Goto_Split:Up"), Some(FocusUp));
        // Parametric form still works with case variants.
        assert!(matches!(Action::from_name("GOTO_TAB:1"), Some(GotoTab(0))));
        // Surrounding whitespace also trimmed.
        assert_eq!(Action::from_name("  paste  "), Some(Paste));
        // Real typos still return None.
        assert!(Action::from_name("Cpy").is_none());
        // The update-banner actions resolve from both the
        // underscore and hyphen spellings, case-insensitively.
        assert_eq!(Action::from_name("open_update"), Some(OpenUpdate));
        assert_eq!(Action::from_name("OPEN-UPDATE"), Some(OpenUpdate));
        assert_eq!(Action::from_name("dismiss_update"), Some(DismissUpdate));
        assert_eq!(Action::from_name("Dismiss-Update"), Some(DismissUpdate));
    }

    #[test]
    fn unbound_v_modifier_chords_remain_available_to_child() {
        let defaults = defaults();
        assert!(!defaults.contains_key(&Trigger::new(Mods::CTRL, Key::Char('v'))));
        assert!(!defaults.contains_key(&Trigger::new(Mods::ALT, Key::Char('v'))));
        assert!(!defaults.contains_key(&Trigger::new(Mods::CTRL | Mods::ALT, Key::Char('v'))));
        assert_eq!(
            defaults.get(&Trigger::new(Mods::CTRL | Mods::SHIFT, Key::Char('v'))),
            Some(&Action::Paste),
            "Kettle's own paste action remains Ctrl+Shift+V"
        );
    }

    #[test]
    fn readme_documented_chords_are_actually_bound() {
        // These default bindings are documented in the README
        // keybind table. The README is documentation, not source of
        // truth, but a user reading it deserves to find that chord
        // doing what the row claims. Pin each one so a future
        // unbind / rebind catches the docs drift here.
        use Action::*;
        let d = defaults();
        let c = Mods::CTRL;
        let cs = Mods::CTRL | Mods::SHIFT;
        let pairs: &[(Mods, Key, Action)] = &[
            (cs, Key::Char('s'), OpenSsh),
            (cs, Key::Char('k'), CommandPalette),
            (cs, Key::Char('h'), HintMode),
            (cs, Key::Char('a'), SplitAuto),
            (cs, Key::Char('i'), NewWindow),
            (cs, Key::Char('x'), ToggleZoom),
            (c, Key::Up, JumpPrevPrompt),
            (c, Key::Down, JumpNextPrompt),
            (cs, Key::PageUp, MoveTabLeft),
            (cs, Key::PageDown, MoveTabRight),
        ];
        for (mods, k, want) in pairs {
            let trig = Trigger::new(*mods, *k);
            assert_eq!(
                d.get(&trig),
                Some(want),
                "README claims {} → {want:?}; bound to {:?} instead",
                trig.label(),
                d.get(&trig)
            );
        }

        // The list above is portable by construction, so on its own it would
        // still pass if every macOS Cmd default vanished. Pin the documented
        // macOS chords on the leg that actually has them.
        #[cfg(target_os = "macos")]
        {
            let su = Mods::SUPER;
            let sus = Mods::SUPER | Mods::SHIFT;
            let ctrl_cmd = Mods::CTRL | Mods::SUPER;
            let cmd_opt = Mods::ALT | Mods::SUPER;
            let mac_pairs: &[(Mods, Key, Action)] = &[
                (su, Key::Char('c'), Copy),
                (su, Key::Char('v'), Paste),
                (su, Key::Char('t'), NewTab),
                (su, Key::Char('n'), NewWindow),
                (su, Key::Char('w'), CloseTab),
                (su, Key::Char('d'), SplitRight),
                (sus, Key::Char('d'), SplitDown),
                (su, Key::Char('f'), StartSearch),
                (su, Key::Char('k'), ClearHistory),
                (sus, Key::Char('p'), CommandPalette),
                (su, Key::Char(','), OpenSettings),
                (su, Key::Char('0'), ResetFontSize),
                (su, Key::Char('1'), GotoTab(0)),
                (su, Key::Char('9'), GotoTab(8)),
                (ctrl_cmd, Key::Char('b'), ToggleBroadcastAll),
                (ctrl_cmd, Key::Left, FocusLeft),
                (cmd_opt, Key::Left, FocusLeft),
            ];
            for (mods, k, want) in mac_pairs {
                let trig = Trigger::new(*mods, *k);
                assert_eq!(
                    d.get(&trig),
                    Some(want),
                    "README claims {} → {want:?} on macOS; bound to {:?} instead",
                    trig.label(),
                    d.get(&trig)
                );
            }

            // Additive, not replacing: a config shared with Linux/Windows must
            // keep working on this machine too.
            assert_eq!(
                d.get(&Trigger::new(cs, Key::Char('c'))),
                Some(&Copy),
                "the portable Ctrl+Shift+C must stay bound on macOS"
            );
            // Cmd+G is Find Next on macOS; broadcast must never sit there.
            assert!(
                !d.contains_key(&Trigger::new(su, Key::Char('g'))),
                "Cmd+G is the system Find Next chord and must stay unbound"
            );
        }
    }

    #[test]
    fn getting_started_shortcuts_match_defaults() {
        use Action::*;

        let guide = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../docs/GETTING-STARTED.md"
        ));
        let (_, table) = guide
            .split_once("| Action | Shortcut |\n| --- | --- |\n")
            .expect("Getting Started lost its shortcut table");
        let rows = table
            .lines()
            .map(str::trim)
            .take_while(|row| row.starts_with('|'));
        assert!(rows.clone().next().is_some(), "shortcut table is empty");
        let bindings = defaults();

        for row in rows {
            let (label, shortcuts) = row
                .trim_matches('|')
                .split_once('|')
                .unwrap_or_else(|| panic!("invalid shortcut row: {row}"));
            let label = label.trim();
            let actions: &[Action] = match label {
                "Split left / right" => &[SplitRight],
                "Split top / bottom" => &[SplitDown],
                "New tab" => &[NewTab],
                "Close pane" => &[ClosePane],
                "Close tab" => &[CloseTab],
                "Focus pane in direction (Linux)" | "Focus pane in direction (macOS)" => {
                    &[FocusUp, FocusDown, FocusLeft, FocusRight]
                }
                "Cycle panes" => &[FocusNext, FocusPrev],
                "Resize focused split" => &[ResizeUp, ResizeDown, ResizeLeft, ResizeRight],
                "Next / previous tab" => &[NextTab, PrevTab],
                "Search screen + scrollback" => &[StartSearch],
                "Find Across Panes & Tabs" => &[StartGlobalSearch],
                "Settings" => &[OpenSettings],
                "Command palette" => &[CommandPalette],
                _ => panic!("no action mapping for shortcut row: {row}"),
            };

            for group in shortcuts.split(", or ") {
                let platform = if label.ends_with("(macOS)") || group.contains("(macOS)") {
                    "macos"
                } else {
                    "linux"
                };
                // defaults() selects the native keymap. CI runs both platforms.
                let chords: Vec<_> = group.split('`').skip(1).step_by(2).collect();
                let check = |chord: &str, action: &Action| {
                    let trigger = parse_trigger(chord)
                        .unwrap_or_else(|| panic!("invalid chord {chord} in {row}"));
                    if std::env::consts::OS == platform {
                        assert_eq!(bindings.get(&trigger), Some(action), "{chord} in {row}");
                    }
                };
                if actions.len() == 4 {
                    assert!(!chords.is_empty(), "missing arrow chord in {row}");
                    for chord in chords {
                        let prefix = chord
                            .strip_suffix("Arrow")
                            .unwrap_or_else(|| panic!("expected arrow chord in {row}"));
                        for (direction, action) in
                            ["Up", "Down", "Left", "Right"].into_iter().zip(actions)
                        {
                            check(&format!("{prefix}{direction}"), action);
                        }
                    }
                } else {
                    assert_eq!(chords.len(), actions.len(), "wrong chord count in {row}");
                    for (chord, action) in chords.into_iter().zip(actions) {
                        check(chord, action);
                    }
                }
            }
        }
    }

    #[test]
    fn readme_still_documents_how_to_move_between_panes() {
        // Complement to `readme_documented_chords_are_actually_bound`: catch
        // deleted pane-navigation rows inside the "Common keys" table itself.
        const README: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../README.md"));

        let after = README
            .split_once("## Common keys")
            .expect("README lost its Common keys section")
            .1;
        let table = after
            .split_once("\n## ")
            .map_or(after, |(before, _)| before);
        let rows: Vec<&str> = table
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with('|'))
            .collect();
        // A markdown table starts with a header row and a `|---|` separator.
        // Requiring both means an emptied or reformatted-away table fails here
        // rather than passing vacuously with zero rows to search.
        assert!(
            rows.iter()
                .any(|row| row.contains("Action") && row.contains("Key")),
            "README's Common keys table lost its header row"
        );
        assert!(
            rows.iter()
                .any(|row| row.trim_matches('|').trim().starts_with("---")),
            "README's Common keys table lost its separator row"
        );

        for chord in [
            "Alt+Arrow",      // Linux and Windows directional focus
            "Cmd+Opt+Arrow",  // macOS directional focus, iTerm2 and Ghostty
            "Ctrl+Cmd+Arrow", // macOS directional focus, Kettle's original
            "Ctrl+Shift+N",   // the cycle chord that works on every platform
        ] {
            assert!(
                rows.iter().any(|row| row.contains(chord)),
                "the README's Common keys table no longer has a row for {chord}, \
                 so a reader cannot find out how to move between panes"
            );
        }
    }

    /// A shortcut in words, as a screen reader reads it beside a palette
    /// command: modifiers in the label's order, named for the platform, then
    /// the key as a word, a letter or digit as itself.
    #[test]
    fn spoken_label_names_each_key_in_words() {
        use kettle_i18n::{Language, Translator};
        let en = Translator::new(Language::En);
        let es = Translator::new(Language::Es);
        let sus = Mods::SUPER | Mods::SHIFT;
        let next = Trigger::new(sus, Key::Char(']'));
        assert_eq!(next.spoken_label(true, &en), "Shift Command right bracket");
        assert_eq!(next.spoken_label(false, &en), "Shift Super right bracket");
        assert_eq!(
            next.spoken_label(true, &es),
            "Mayúsculas Comando corchete derecho"
        );
        for (trigger, macos, words) in [
            (
                Trigger::new(Mods::CTRL, Key::PageDown),
                true,
                "Control page down",
            ),
            (
                Trigger::new(Mods::CTRL | Mods::SHIFT, Key::Char('e')),
                false,
                "Control Shift E",
            ),
            (Trigger::new(Mods::SUPER, Key::Char('d')), true, "Command D"),
            (Trigger::new(Mods::ALT, Key::Char('1')), true, "Option 1"),
            (Trigger::new(Mods::ALT, Key::Char('1')), false, "Alt 1"),
            (
                Trigger::new(Mods::CTRL | Mods::ALT | Mods::SHIFT | Mods::SUPER, Key::Up),
                true,
                "Control Option Shift Command up arrow",
            ),
            (Trigger::new(Mods::empty(), Key::F(11)), false, "F11"),
            (Trigger::new(Mods::empty(), Key::Menu), false, "menu"),
            (
                Trigger::new(Mods::CTRL, Key::Char(',')),
                false,
                "Control comma",
            ),
            (
                Trigger::new(Mods::CTRL, Key::Char('+')),
                false,
                "Control plus",
            ),
        ] {
            assert_eq!(
                trigger.spoken_label(macos, &en),
                words,
                "{}",
                trigger.label()
            );
            // No glyph or `+` separator is ever read out.
            let spoken = trigger.spoken_label(macos, &es);
            assert!(!spoken.contains(['⌘', '⇧', '⌃', '⌥']), "{spoken}");
        }
        assert_eq!(
            Trigger::new(Mods::CTRL, Key::PageDown).spoken_label(false, &es),
            "Control avanzar página"
        );
        assert_eq!(
            Trigger::new(Mods::SHIFT, Key::Menu).spoken_label(false, &es),
            "Mayúsculas menú"
        );
    }

    #[test]
    fn defaults_has_no_shadow_collisions() {
        // Systemic guard against shadow collisions. They are easy to
        // introduce because `bind()` is `HashMap::insert()`, which lets a
        // second binding for a trigger silently win. `defaults_audit()`
        // returns both the final map AND the ordered list of every trigger
        // the builder bound; map.len() < triggers.len() iff some trigger
        // appears twice. Pin equality so any future duplicate-bind shows up
        // here, with a useful error naming the offender(s).
        let (m, triggers) = defaults_audit();
        if m.len() != triggers.len() {
            // Build the duplicate set so the failure message tells
            // the next developer exactly which trigger shadowed.
            use std::collections::HashMap;
            let mut seen: HashMap<Trigger, usize> = HashMap::new();
            for t in &triggers {
                *seen.entry(*t).or_insert(0) += 1;
            }
            let dups: Vec<String> = seen
                .into_iter()
                .filter(|(_, n)| *n > 1)
                .map(|(t, n)| format!("{} (×{n})", t.label()))
                .collect();
            panic!(
                "shadow collision in defaults(): {} bind() calls but \
                 only {} unique triggers — duplicates: [{}]",
                triggers.len(),
                m.len(),
                dups.join(", ")
            );
        }
    }

    #[test]
    fn broadcast_toggle_default_is_platform_correct() {
        // Win+G is captured by the Windows Game Bar before kettle sees it, and
        // macOS reserves Cmd+G for Find Next. Pin all three platform choices so
        // a future edit cannot silently put broadcast back on a system chord.
        let d = defaults();
        #[cfg(not(target_os = "macos"))]
        let cs = Mods::CTRL | Mods::SHIFT;
        let su = Mods::SUPER;
        #[cfg(target_os = "macos")]
        let ctrl_cmd = Mods::CTRL | Mods::SUPER;
        #[cfg(windows)]
        {
            assert_eq!(
                d.get(&Trigger::new(cs, Key::Char('g'))),
                Some(&Action::ToggleBroadcastAll),
                "on Windows broadcast toggle must be Ctrl+Shift+G (Win+G is Game Bar)"
            );
            assert_eq!(
                d.get(&Trigger::new(su, Key::Char('g'))),
                None,
                "Super+G must NOT be bound on Windows (Game Bar swallows it)"
            );
        }
        #[cfg(all(not(windows), not(target_os = "macos")))]
        {
            assert_eq!(
                d.get(&Trigger::new(su, Key::Char('g'))),
                Some(&Action::ToggleBroadcastAll),
                "off Windows broadcast toggle stays on Super+G"
            );
            assert_eq!(
                d.get(&Trigger::new(cs, Key::Char('g'))),
                None,
                "Ctrl+Shift+G is only the Windows fallback"
            );
        }
        #[cfg(target_os = "macos")]
        {
            assert_eq!(
                d.get(&Trigger::new(ctrl_cmd, Key::Char('b'))),
                Some(&Action::ToggleBroadcastAll),
                "macOS broadcast toggle must avoid the system Find chords"
            );
            assert_eq!(
                d.get(&Trigger::new(su, Key::Char('g'))),
                None,
                "Cmd+G must remain available for Find Next"
            );
            assert_eq!(
                d.get(&Trigger::new(Mods::SUPER | Mods::SHIFT, Key::Char('g'))),
                None,
                "Cmd+Shift+G must remain available for Find Previous"
            );
        }
        #[cfg(not(target_os = "macos"))]
        assert_eq!(
            d.get(&Trigger::new(Mods::SUPER | Mods::SHIFT, Key::Char('g'))),
            Some(&Action::ToggleBroadcastOff),
        );
        #[cfg(target_os = "macos")]
        assert_eq!(
            d.get(&Trigger::new(
                Mods::CTRL | Mods::SHIFT | Mods::SUPER,
                Key::Char('b'),
            )),
            Some(&Action::ToggleBroadcastOff),
        );
    }

    /// The Menu key opens the terminal menu by default where winit reports
    /// it, Linux and Windows, and nowhere else; Shift+F10, the other standard
    /// menu chord, stays the program's.
    #[test]
    fn the_menu_key_opens_the_context_menu_by_default_off_macos() {
        let d = defaults();
        let menu = Trigger::new(Mods::empty(), Key::Menu);
        let opening: Vec<Trigger> = d
            .iter()
            .filter(|(_, action)| **action == Action::OpenContextMenu)
            .map(|(trigger, _)| *trigger)
            .collect();
        #[cfg(not(target_os = "macos"))]
        assert_eq!(opening, [menu], "the Menu key alone opens the menu");
        #[cfg(target_os = "macos")]
        assert!(
            opening.is_empty(),
            "winit never reports the Menu key on macOS: {opening:?}"
        );
        for chord in [
            Trigger::new(Mods::SHIFT, Key::F(10)),
            Trigger::new(Mods::SHIFT, Key::Menu),
            Trigger::new(Mods::CTRL, Key::Menu),
        ] {
            assert_eq!(d.get(&chord), None, "{} reaches the program", chord.label());
        }
        for spelling in ["menu", "Menu", "context_menu", "apps", "<Shift>Menu"] {
            assert_eq!(
                parse_trigger(spelling).map(|t| t.key),
                Some(Key::Menu),
                "{spelling}"
            );
        }
        assert_eq!(
            parse_trigger("shift+menu"),
            Some(Trigger::new(Mods::SHIFT, Key::Menu))
        );
        assert_eq!(menu.label(), "Menu");
    }

    /// `keybind = menu=unbind` gives the Menu key back to the program, and
    /// `--check-config` accepts the line, on every platform, so one config
    /// serves them all. The key can be bound to another action and the menu
    /// to another chord, like any default.
    #[test]
    fn a_config_unbinds_or_moves_the_menu_key() {
        let menu = Trigger::new(Mods::empty(), Key::Menu);
        for line in [
            "keybind = menu=unbind\n",
            "keybind = Menu=none\n",
            "keybind = context_menu=\n",
            "keybind = menu=new_tab\n",
        ] {
            assert_eq!(
                crate::Config::detect_malformed_values(line),
                Vec::<String>::new(),
                "{line}"
            );
        }
        #[cfg(not(target_os = "macos"))]
        assert_eq!(
            crate::Config::parse_text("").keybinds.get(&menu),
            Some(&Action::OpenContextMenu)
        );
        // Bound first, so the unbind has something to remove on macOS too.
        for config in [
            "keybind = menu=unbind\n",
            "keybind = menu=open_context_menu\nkeybind = menu=unbind\n",
        ] {
            let unbound = crate::Config::parse_text(config);
            assert_eq!(unbound.keybinds.get(&menu), None, "{config}");
            assert!(
                unbound
                    .keybinds
                    .values()
                    .all(|action| *action != Action::OpenContextMenu),
                "{config}"
            );
        }
        assert_eq!(
            crate::Config::parse_text("keybind = menu=open_context_menu\n")
                .keybinds
                .get(&menu),
            Some(&Action::OpenContextMenu)
        );

        let moved = crate::Config::parse_text(
            "keybind = menu=new_tab\nkeybind = ctrl+shift+f10=open_context_menu\n",
        );
        assert_eq!(moved.keybinds.get(&menu), Some(&Action::NewTab));
        assert!(moved.keybinds_declared.contains(&menu));
        assert_eq!(
            moved
                .keybinds
                .get(&Trigger::new(Mods::CTRL | Mods::SHIFT, Key::F(10))),
            Some(&Action::OpenContextMenu)
        );
    }

    #[test]
    fn scroll_line_up_down_bound_to_ctrl_shift_arrows() {
        // Alacritty / kitty / WezTerm all bind a chord for line-by-line
        // scrollback navigation; Ctrl+Shift+Up/Down is the most common one
        // across modern terminals.
        //
        // Ctrl+Shift+Arrows therefore do not resize by default; Shift+Arrows
        // is the only resize chord (the README and example config match).
        let d = defaults();
        let cs = Mods::CTRL | Mods::SHIFT;
        assert_eq!(
            d.get(&Trigger::new(cs, Key::Up)),
            Some(&Action::ScrollLineUp)
        );
        assert_eq!(
            d.get(&Trigger::new(cs, Key::Down)),
            Some(&Action::ScrollLineDown)
        );
        // Page-scroll and jump-to-prompt still bound (regression guard;
        // other tests rely on these existing).
        assert!(d.contains_key(&Trigger::new(Mods::SHIFT, Key::PageUp)));
        assert_eq!(
            d.get(&Trigger::new(Mods::CTRL, Key::Up)),
            Some(&Action::JumpPrevPrompt),
            "JumpPrev/Next (Ctrl+Up/Down) must coexist with Ctrl+Shift+Up/Down"
        );
        // Guards against the Ctrl+Shift+Arrows → Resize quartet
        // returning (would silently shadow ScrollLineUp/Down).
        // Shift+Arrows is the only resize chord now.
        assert!(
            !d.contains_key(&Trigger::new(cs, Key::Left)),
            "Ctrl+Shift+Left must NOT be bound (avoid Resize/Scroll inconsistency)"
        );
        assert!(
            !d.contains_key(&Trigger::new(cs, Key::Right)),
            "Ctrl+Shift+Right must NOT be bound (avoid Resize/Scroll inconsistency)"
        );
        for k in [Key::Up, Key::Down, Key::Left, Key::Right] {
            let trig = Trigger::new(Mods::SHIFT, k);
            assert!(
                matches!(
                    d.get(&trig),
                    Some(Action::ResizeUp)
                        | Some(Action::ResizeDown)
                        | Some(Action::ResizeLeft)
                        | Some(Action::ResizeRight)
                ),
                "Shift+{k:?} should map to a Resize action: {:?}",
                d.get(&trig)
            );
        }
    }

    #[test]
    fn shift_home_end_select_and_scroll_moves_to_ctrl() {
        // Shift+Home/End extend the selection to the top / bottom of the
        // buffer, and Ctrl+Home/End scroll there, so both behaviors stay
        // reachable.
        let d = defaults();
        assert_eq!(
            d.get(&Trigger::new(Mods::SHIFT, Key::Home)),
            Some(&Action::SelectToTop)
        );
        assert_eq!(
            d.get(&Trigger::new(Mods::SHIFT, Key::End)),
            Some(&Action::SelectToBottom)
        );
        assert_eq!(
            d.get(&Trigger::new(Mods::CTRL, Key::Home)),
            Some(&Action::ScrollToTop)
        );
        assert_eq!(
            d.get(&Trigger::new(Mods::CTRL, Key::End)),
            Some(&Action::ScrollToBottom)
        );
        // SelectAll is Cmd+A on macOS. Elsewhere it has no default chord:
        // Ctrl+A belongs to the shell and Ctrl+Shift+A splits.
        #[cfg(not(target_os = "macos"))]
        assert!(!d.values().any(|a| *a == Action::SelectAll));
        #[cfg(target_os = "macos")]
        assert_eq!(
            d.iter()
                .filter(|(_, a)| **a == Action::SelectAll)
                .map(|(t, _)| *t)
                .collect::<Vec<_>>(),
            [Trigger::new(Mods::SUPER, Key::Char('a'))]
        );
        // The new tokens parse back through from_name (round-trip).
        assert_eq!(Action::from_name("select_all"), Some(Action::SelectAll));
        assert_eq!(
            Action::from_name("select_to_top"),
            Some(Action::SelectToTop)
        );
        assert_eq!(
            Action::from_name("select-to-bottom"),
            Some(Action::SelectToBottom)
        );
    }

    #[test]
    fn font_size_binds_cover_us_layout_shift_variants() {
        // On a US keyboard the "Ctrl+Plus" chord is actually
        // `Ctrl+Shift+=` (Shift held because `+` lives on `=`). winit
        // reports it as `mods = Ctrl+Shift, key = '+'` — without a
        // Ctrl+Shift+Plus binding the chord did nothing. Same family
        // for Ctrl+Shift+=. Ctrl+Minus needs no Shift, and Ctrl+Shift+- is
        // Ctrl+_ (undo in Claude Code, zsh, bash, emacs, nano), so it and
        // Ctrl+Shift+_ stay unbound and reach the program.
        let d = defaults();
        let c = Mods::CTRL;
        let cs = Mods::CTRL | Mods::SHIFT;
        for (mods, k, expected) in [
            (c, '+', Action::IncreaseFontSize),
            (c, '=', Action::IncreaseFontSize),
            (cs, '+', Action::IncreaseFontSize),
            (cs, '=', Action::IncreaseFontSize),
            (c, '-', Action::DecreaseFontSize),
        ] {
            let t = Trigger::new(mods, Key::Char(k));
            assert_eq!(
                d.get(&t),
                Some(&expected),
                "{t:?} should map to {expected:?}"
            );
        }
        for k in ['-', '_'] {
            let t = Trigger::new(cs, Key::Char(k));
            assert_eq!(
                d.get(&t),
                None,
                "{t:?} is Ctrl+_ (undo) and belongs to the program"
            );
        }
        // The lines TERMINAL-CLIENT-COMPATIBILITY.md gives to get them back.
        let mut m = defaults();
        for line in [
            "ctrl+shift+minus=decrease_font_size",
            "ctrl+shift+_=decrease_font_size",
        ] {
            assert!(apply_keybind(&mut m, line).is_some(), "{line}");
        }
        for k in ['-', '_'] {
            assert_eq!(
                m.get(&Trigger::new(cs, Key::Char(k))),
                Some(&Action::DecreaseFontSize)
            );
        }
        assert_eq!(
            apply_keybind(&mut m, "ctrl+alt+left=resize_left"),
            Some(Trigger::new(Mods::CTRL | Mods::ALT, Key::Left))
        );
    }

    /// Dropdown parity: `new_tab_shell_N` parses like the established
    /// `switch_to_tab_N` shape — 1-based config form, 0-based variant, kebab
    /// alias accepted, 0 rejected.
    #[test]
    fn new_tab_shell_parses_like_switch_to_tab() {
        assert_eq!(
            Action::from_name("new_tab_shell_1"),
            Some(Action::NewTabShell(0))
        );
        assert_eq!(
            Action::from_name("new-tab-shell-9"),
            Some(Action::NewTabShell(8))
        );
        assert_eq!(Action::from_name("new_tab_shell_0"), None);
        assert_eq!(Action::from_name("new_tab_shell_"), None);
        assert_eq!(Action::from_name("about"), Some(Action::About));
        assert_eq!(Action::from_name("show-about"), Some(Action::About));
    }

    /// Dropdown parity: Ctrl+Shift+1..9 must work on a US layout where
    /// winit reports the SHIFTED symbol (the font-zoom precedent) — both the
    /// digit and its symbol map to the same NewTabShell entry.
    #[test]
    fn ctrl_shift_digit_binds_cover_us_layout_shift_variants() {
        let d = defaults();
        let cs = Mods::CTRL | Mods::SHIFT;
        let shifted = ['!', '@', '#', '$', '%', '^', '&', '*', '('];
        for n in 0u8..9 {
            for k in [(b'1' + n) as char, shifted[n as usize]] {
                let t = Trigger::new(cs, Key::Char(k));
                assert_eq!(t.key, Key::Char((b'1' + n) as char));
                assert_eq!(
                    d.get(&t),
                    Some(&Action::NewTabShell(n)),
                    "Ctrl+Shift+{k:?} should open dropdown shell {}",
                    n + 1
                );
            }
        }
    }

    /// Dropdown parity: `hint_label` reverse-lookup — prefers the
    /// alphanumeric spelling of a chord and follows user rebinds.
    #[test]
    fn gui_shortcuts_use_platform_notation_and_live_bindings() {
        for (raw, expected) in [
            ("cmd+v=paste", "⌘V"),
            ("shift+cmd+d=split_down", "⇧⌘D"),
            ("ctrl+shift+a=select_all", "⌃⇧A"),
            ("ctrl+alt+shift+cmd+x=copy", "⌃⌥⇧⌘X"),
        ] {
            let mut bindings = Bindings::new();
            apply_keybind(&mut bindings, raw);
            let (trigger, action) = bindings.iter().next().unwrap();
            assert_eq!(
                hint_label_for_platform(&bindings, action, true).as_deref(),
                Some(expected)
            );
            assert_eq!(
                hint_label_for_platform(&bindings, action, false).as_deref(),
                Some(trigger.label().as_str())
            );
        }
    }

    #[test]
    fn hint_label_prefers_alphanumeric_trigger_and_follows_rebinds() {
        let d = defaults();
        // Both spellings resolve to one trigger; the hint shows the digit.
        assert_eq!(
            hint_label(&d, &Action::NewTabShell(0)).as_deref(),
            Some("Ctrl+Shift+1")
        );
        // Both `Ctrl+,` and the Super chord open Settings; macOS shows its own.
        assert_eq!(
            hint_label(&d, &Action::OpenSettings).as_deref(),
            Some(if cfg!(target_os = "macos") {
                "Cmd+,"
            } else {
                "Ctrl+,"
            })
        );
        // An unbound action yields no hint.
        assert_eq!(hint_label(&d, &Action::OpenUpdate), None);
        // A rebind takes over once the defaults are unbound.
        let mut m = d.clone();
        apply_keybind(&mut m, "ctrl+shift+1=unbind");
        apply_keybind(&mut m, "ctrl+f9=new_tab_shell_1");
        assert_eq!(
            hint_label(&m, &Action::NewTabShell(0)).as_deref(),
            Some("Ctrl+F9")
        );
    }

    #[test]
    fn moving_a_tab_to_an_existing_window_is_discoverable() {
        let action = Action::from_name("move_tab_to_window");
        assert!(action.is_some(), "existing windows need a transfer action");
        assert_eq!(Action::from_name("move-tab-to-window"), action);
        assert!(action_names().contains(&"move_tab_to_window"));
    }

    /// The tab-scope toggle has a name of its own. `broadcast_tab` stays the
    /// chord's action, whose scope follows `broadcast-default`, and the name a
    /// user would guess from the `broadcast_X`/`toggle_broadcast_X` pairs is
    /// not given a second meaning.
    #[test]
    fn the_tab_scope_toggle_cannot_be_mistaken_for_broadcast_tab() {
        for name in ["broadcast_panes_in_tab", "broadcast-panes-in-tab"] {
            assert_eq!(
                Action::from_name(name),
                Some(Action::ToggleBroadcastPanesInTab),
                "{name}"
            );
            assert!(action_names().contains(&name), "{name}");
        }
        for name in ["broadcast_tab", "broadcast-tab"] {
            assert_eq!(Action::from_name(name), Some(Action::ToggleBroadcastAll));
        }
        for name in ["toggle_broadcast_tab", "toggle-broadcast-tab"] {
            assert_eq!(Action::from_name(name), None, "{name}");
        }
        // No default binding: the chord stays `ToggleBroadcastAll`'s.
        assert!(
            !defaults()
                .values()
                .any(|action| *action == Action::ToggleBroadcastPanesInTab)
        );
    }

    /// `select_command_output` survives a round trip through the config in
    /// either spelling: the line Settings saves binds it again on reading,
    /// and `--list-actions` lists it. No platform binds it by default, so
    /// programs keep every chord; none of the default builder's platform
    /// branches names it.
    #[test]
    fn select_command_output_round_trips_through_config_without_a_default_chord() {
        let trigger = parse_trigger("ctrl+alt+o").unwrap();
        for name in ["select_command_output", "select-command-output"] {
            let saved = crate::with_keybinds("", &[("ctrl+alt+o", name)]).unwrap();
            let cfg = crate::Config::parse_text(&saved);
            assert_eq!(
                cfg.keybinds.get(&trigger),
                Some(&Action::SelectCommandOutput),
                "{saved}"
            );
        }
        assert!(action_names().contains(&"select_command_output"));
        assert!(
            !defaults()
                .values()
                .any(|action| *action == Action::SelectCommandOutput)
        );
        let src = production_source();
        let builder = src
            .split("pub fn defaults_audit()")
            .nth(1)
            .expect("default builder");
        let builder = &builder[..builder.find("\n}\n").expect("default builder end")];
        assert!(
            builder.contains("JumpPrevPrompt"),
            "sliced the wrong builder"
        );
        assert!(
            !builder.contains("SelectCommandOutput"),
            "a platform binds select_command_output by default"
        );
    }

    #[test]
    fn action_names_round_trip_through_from_name() {
        // Drift guard: every name `action_names()` lists must parse
        // back to Some(Action) via `from_name`. If a new action lands
        // in `from_name` but no row is added to `action_names`,
        // `kettle --list-actions` will silently omit it; if a row in
        // `action_names` typos a name, `from_name` will return None
        // and the published list ships a useless token. Either way
        // this test fails.
        let names = action_names();
        // Sanity: enumeration is non-trivial. If this drops to 0, the
        // bug is in `action_names`, not in `from_name`.
        assert!(
            names.len() >= 40,
            "expected at least 40 documented actions; got {}",
            names.len()
        );
        for n in &names {
            assert!(
                Action::from_name(n).is_some(),
                "action_names returned {n:?} but from_name rejects it"
            );
        }
        // Reverse guard. `docs/CONFIG.md` promises that `--list-actions` prints
        // *every* accepted alias. Deriving the set from `from_name`'s own arms,
        // rather than a hand-written list, is what makes that promise checkable.
        let listed: std::collections::BTreeSet<String> =
            names.iter().map(|n| n.replace('-', "_")).collect();
        let body = from_name_body();
        let mut accepted: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        let mut hidden: Vec<String> = Vec::new();
        for lit in body.split('"').skip(1).step_by(2) {
            // Parametric prefixes (`goto_tab:`), sentinels (`unbind`) and
            // non-name literals all fail `from_name`, which is the filter.
            if Action::from_name(lit).is_none() {
                continue;
            }
            let normalized = lit.replace('-', "_");
            accepted.insert(normalized.clone());
            if !listed.contains(&normalized) && !hidden.contains(&normalized) {
                hidden.push(normalized);
            }
        }
        // Count DISTINCT names, not literal occurrences. Most arms carry both
        // the underscore and hyphen spelling, so an occurrence count runs ~40%
        // ahead of the real set and a floor set against it would still be met
        // after the extraction silently lost a third of the table. The floor
        // sits just under the current distinct count for the same reason.
        assert!(
            accepted.len() >= 210,
            "only {} distinct accepted names found in from_name — the body \
             extraction is wrong, so this guard would pass vacuously",
            accepted.len()
        );
        // Truncation check. `from_name_body` matches braces without lexing, so
        // a future `// }}` comment could close the body early; the count floor
        // would still pass because the lost arms are at the end. Pin a name
        // from the last arm instead, which no early close can leave in view.
        assert!(
            accepted.contains("show_about"),
            "the extracted from_name body is missing its final arms, so every \
             alias past the truncation point is invisible to this guard"
        );
        assert!(
            hidden.is_empty(),
            "from_name accepts {} name(s) that action_names() omits, so \
             `--list-actions` hides them: {hidden:?}",
            hidden.len()
        );
        // The three parametric forms cannot be listed (N is unbounded), so
        // `--list-actions` prints each as a trailing note instead. Pin all
        // three. Each one that parses needs its note, or the documented
        // "complete set" claim is false.
        assert!(Action::from_name("goto_tab:1").is_some());
        assert!(Action::from_name("switch_to_tab_1").is_some());
        assert!(Action::from_name("new_tab_shell_1").is_some());
        // And `unbind` is intentionally NOT a listed action — it's a
        // sentinel for `apply_keybind`, not a real Action variant.
        assert!(!names.contains(&"unbind"));
        assert!(Action::from_name("unbind").is_none());
    }

    #[test]
    fn describe_reflects_user_overrides_and_unbinds() {
        // Contract: `--list-keybinds --config FILE` should
        // show the *effective* keymap, not the built-in defaults. The
        // pure `describe(&Bindings)` is what powers it; here we drive
        // it directly with a hand-built map to confirm: overrides
        // appear with the override action, unbound triggers don't
        // appear at all, and the output is sorted.
        let mut m = defaults();
        // Override a default to a different action.
        apply_keybind(&mut m, "ctrl+shift+t=close_tab");
        // Unbind another default.
        apply_keybind(&mut m, "ctrl+shift+c=unbind");

        let lines = describe(&m);
        // Override surfaces with the new action label.
        assert!(
            lines
                .iter()
                .any(|l| l.split_whitespace().next() == Some("Ctrl+Shift+T")
                    && l.contains("CloseTab")),
            "override should appear with the new action: {lines:?}"
        );
        // No line should still show Ctrl+Shift+T → NewTab.
        assert!(
            !lines.iter().any(
                |l| l.split_whitespace().next() == Some("Ctrl+Shift+T") && l.contains("NewTab")
            ),
            "stale default should not coexist with override: {lines:?}"
        );
        // Unbound trigger is gone entirely (no Ctrl+Shift+C line).
        assert!(
            !lines
                .iter()
                .any(|l| l.split_whitespace().next() == Some("Ctrl+Shift+C")),
            "unbound trigger should not appear: {lines:?}"
        );
        // Output remains sorted by trigger label.
        let mut sorted = lines.clone();
        sorted.sort();
        assert_eq!(lines, sorted, "describe must return sorted lines");
        // And `describe_defaults` is still just `describe(&defaults())`.
        assert_eq!(describe_defaults(), describe(&defaults()));
    }

    #[test]
    fn describe_column_width_grows_to_fit_longest_trigger() {
        // `Ctrl+Shift+PageDown` (19 chars; move-tab-right) and
        // `Ctrl+Shift+PageUp` (17 chars; move-tab-left) are longer than the
        // 16-char floor. With a fixed 16-char pad their action column lands
        // one or three columns right of every other row, breaking the
        // alignment that makes `--list-keybinds` scannable.
        //
        // Locating the column from output bytes is tricky because a
        // short trigger like `Ctrl+C` (6 chars) gets padded with the
        // remainder as spaces, so the first `  ` (two consecutive
        // spaces) in that line lands *inside* the padding, not at the
        // separator. So check the format contract directly: padded
        // trigger of `width` chars + 2-char separator + action label.
        // Then for every row, byte `longest` is either inside-padding
        // (a space) or the separator's first space, byte `longest+1`
        // is the separator's second space, and byte `longest+2` is
        // the first action char (never a space).
        let lines = describe(&defaults());
        // Default keymap really has `Ctrl+Shift+PageDown` (19 chars).
        let long_row = lines
            .iter()
            .find(|l| l.starts_with("Ctrl+Shift+PageDown "))
            .expect("default has Ctrl+Shift+PageDown");
        let longest = 19usize;
        assert_eq!(
            &long_row[longest..longest + 2],
            "  ",
            "two-space separator should follow the unpadded longest trigger: {long_row:?}"
        );
        for l in &lines {
            // Every row's separator's second space sits at the same byte.
            assert_eq!(
                &l[longest + 1..longest + 2],
                " ",
                "row's column {} should be the separator's second space: {l:?}",
                longest + 1,
            );
            // And every row's action label starts at byte longest+2
            // with no leading space — that's the alignment contract.
            assert_ne!(
                &l[longest + 2..longest + 3],
                " ",
                "row's action column should start at byte {} (no leading space): {l:?}",
                longest + 2,
            );
        }
        // Floor of 16 keeps the short-default case readable. A map with
        // only `Ctrl+C` (6 chars) should still pad to 16, so the action
        // lands at byte 18.
        let short = describe(
            &[(Trigger::new(Mods::CTRL, Key::Char('c')), Action::Copy)]
                .into_iter()
                .collect(),
        );
        assert_eq!(&short[0][16..18], "  ", "short trigger padded to 16");
        assert_eq!(&short[0][18..19], "C", "action 'Copy' at byte 18");
    }

    #[test]
    fn alt_digit_keys_go_to_tab() {
        let d = defaults();
        // Alt+1 → GotoTab(0), …, Alt+9 → GotoTab(8). Every modern terminal
        // binds these (kitty / Terminator / iTerm2 / Ghostty). User mental
        // model is 1-based ("Alt+1 = first tab"); internally we store the
        // zero-based index the handler indexes into `tabs`.
        for n in 1u8..=9 {
            let t = Trigger::new(Mods::ALT, Key::Char((b'0' + n) as char));
            match d.get(&t) {
                Some(Action::GotoTab(i)) => assert_eq!(*i, n - 1, "Alt+{n} → tab {}", n - 1),
                other => panic!("Alt+{n} not bound to GotoTab: {other:?}"),
            }
        }
        // Alt+0 is *not* bound (browsers use Cmd+9 for "last tab" but kitty
        // / Terminator don't bind 0, so neither do we — kept free for the
        // user to bind manually if they want "last tab" semantics).
        let t0 = Trigger::new(Mods::ALT, Key::Char('0'));
        assert!(!d.contains_key(&t0), "Alt+0 should be free");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_cmd_digit_keys_go_to_tab() {
        let d = defaults();
        for n in 1u8..=9 {
            let trigger = Trigger::new(Mods::SUPER, Key::Char((b'0' + n) as char));
            assert_eq!(
                d.get(&trigger),
                Some(&Action::GotoTab(n - 1)),
                "Cmd+{n} must select tab {n}"
            );
        }
    }

    /// The media viewer has a default chord on macOS, beside the palette
    /// entry every platform has, and it shadows nothing.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_opens_the_media_viewer_with_ctrl_shift_cmd_i() {
        let d = defaults();
        let chord = Trigger::new(Mods::CTRL | Mods::SHIFT | Mods::SUPER, Key::Char('i'));
        assert_eq!(d.get(&chord), Some(&Action::OpenMediaShelf));
        assert_eq!(
            d.get(&Trigger::new(Mods::CTRL | Mods::SHIFT, Key::Char('i'))),
            Some(&Action::NewWindow)
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_option_arrows_reach_the_pty_and_directional_focus_stays_bound() {
        let d = defaults();
        for key in [Key::Up, Key::Down, Key::Left, Key::Right] {
            let trigger = Trigger::new(Mods::ALT, key);
            assert!(
                !d.contains_key(&trigger),
                "bare Option+{} must remain available for terminal word motion",
                trigger.label()
            );
        }
        // Ctrl+Option is the VoiceOver modifier and VO+Arrow moves the
        // VoiceOver cursor. Kettle must never claim it.
        for key in [Key::Up, Key::Down, Key::Left, Key::Right] {
            let trigger = Trigger::new(Mods::CTRL | Mods::ALT, key);
            assert!(
                !d.contains_key(&trigger),
                "{} belongs to VoiceOver, not to Kettle",
                trigger.label()
            );
        }
        // Both directional chords are supported. `Cmd+Opt+Arrow` matches iTerm2
        // and Ghostty; `Ctrl+Cmd+Arrow` is what Kettle shipped first.
        let cmd_opt = Mods::ALT | Mods::SUPER;
        let ctrl_cmd = Mods::CTRL | Mods::SUPER;
        for mods in [cmd_opt, ctrl_cmd] {
            for (key, action) in [
                (Key::Up, Action::FocusUp),
                (Key::Down, Action::FocusDown),
                (Key::Left, Action::FocusLeft),
                (Key::Right, Action::FocusRight),
            ] {
                let trigger = Trigger::new(mods, key);
                assert_eq!(
                    d.get(&trigger),
                    Some(&action),
                    "{} must focus the pane in that direction",
                    trigger.label()
                );
            }
        }
    }

    /// Shift+Cmd+] / [ change tabs, Shift+Cmd+W closes the window and Cmd+A
    /// selects all, as in Terminal, Safari, iTerm2 and Ghostty. The brace
    /// AppKit reports with Shift held is the same trigger, and the hint shows
    /// the bracket. These assertions pin the bindings; the Cmd-first hint
    /// rule is pinned by `macos_hint_prefers_the_command_chord_over_a_shorter_one`.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_standard_tab_window_and_select_all_chords_are_bound() {
        let d = defaults();
        let sus = Mods::SUPER | Mods::SHIFT;
        for (trigger, action) in [
            (Trigger::new(sus, Key::Char(']')), Action::NextTab),
            (Trigger::new(sus, Key::Char('}')), Action::NextTab),
            (Trigger::new(sus, Key::Char('[')), Action::PrevTab),
            (Trigger::new(sus, Key::Char('{')), Action::PrevTab),
            (Trigger::new(sus, Key::Char('w')), Action::CloseWindow),
            (Trigger::new(Mods::SUPER, Key::Char('a')), Action::SelectAll),
        ] {
            assert_eq!(d.get(&trigger), Some(&action), "{}", trigger.label());
        }
        for (action, hint) in [
            (Action::NextTab, "⇧⌘]"),
            (Action::PrevTab, "⇧⌘["),
            (Action::CloseWindow, "⇧⌘W"),
            (Action::SelectAll, "⌘A"),
        ] {
            assert_eq!(ui_hint_label(&d, &action).as_deref(), Some(hint));
        }
        // The portable chords stay.
        assert_eq!(
            d.get(&Trigger::new(Mods::CTRL, Key::PageDown)),
            Some(&Action::NextTab)
        );
        assert_eq!(
            d.get(&Trigger::new(Mods::CTRL | Mods::SHIFT, Key::Char('q'))),
            Some(&Action::CloseWindow)
        );
    }

    /// On macOS the hint shows the Cmd chord because it is the Cmd chord, not
    /// because its label happens to be shorter: a shorter Ctrl chord bound to
    /// the same action does not take the hint. Elsewhere the length rule
    /// stands.
    #[test]
    fn macos_hint_prefers_the_command_chord_over_a_shorter_one() {
        let sus = Mods::SUPER | Mods::SHIFT;
        let next = Bindings::from([
            (Trigger::new(Mods::CTRL, Key::Tab), Action::NextTab),
            (Trigger::new(sus, Key::Char('}')), Action::NextTab),
            (Trigger::new(sus, Key::Char(']')), Action::NextTab),
        ]);
        assert_eq!(
            hint_label_for_platform(&next, &Action::NextTab, true).as_deref(),
            Some("⇧⌘]")
        );
        assert_eq!(
            hint_label_for_platform(&next, &Action::NextTab, false).as_deref(),
            Some("Ctrl+Tab")
        );
        // A shorter alphanumeric Ctrl chord does not win either.
        let close = Bindings::from([
            (
                Trigger::new(Mods::CTRL, Key::Char('q')),
                Action::CloseWindow,
            ),
            (Trigger::new(sus, Key::Char('w')), Action::CloseWindow),
        ]);
        assert_eq!(
            hint_label_for_platform(&close, &Action::CloseWindow, true).as_deref(),
            Some("⇧⌘W")
        );
        assert_eq!(
            hint_trigger(&close, &Action::CloseWindow, true),
            Some(Trigger::new(sus, Key::Char('w')))
        );
        assert_eq!(
            hint_label_for_platform(&close, &Action::CloseWindow, false).as_deref(),
            Some("Ctrl+Q")
        );
    }

    /// Shift+Cmd+] and the `}` AppKit reports for it are one trigger, from a
    /// config line, a key event or Settings alike; so are `[` and `{`. A
    /// brace with other modifiers keeps its own spelling.
    #[test]
    fn shift_cmd_brace_and_bracket_are_one_trigger() {
        let sus = Mods::SUPER | Mods::SHIFT;
        assert_eq!(
            Trigger::new(sus, Key::Char('}')),
            Trigger::new(sus, Key::Char(']'))
        );
        assert_eq!(
            Trigger::new(sus, Key::Char('{')),
            Trigger::new(sus, Key::Char('['))
        );
        assert_eq!(
            parse_trigger("cmd+shift+braceright"),
            parse_trigger("cmd+shift+bracketright")
        );
        assert_eq!(
            parse_trigger("super+shift+{"),
            parse_trigger("super+shift+[")
        );
        assert_eq!(
            Trigger::new(Mods::CTRL | Mods::SHIFT, Key::Char('}')).key,
            Key::Char('}')
        );
        assert_eq!(
            Trigger::new(Mods::SUPER, Key::Char('}')).key,
            Key::Char('}')
        );
        for extra in [Mods::ALT, Mods::CTRL] {
            assert_eq!(
                Trigger::new(sus | extra, Key::Char('{')).key,
                Key::Char('{'),
                "{extra:?}"
            );
        }
    }

    /// A user's rebind or unbind of either spelling of Shift+Cmd+] / [ takes
    /// the whole chord: no brace twin keeps the default action alive, the
    /// action's hint falls back to its Ctrl chord, and neither the hint nor
    /// `--list-keybinds` ever shows a brace.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_user_rebind_or_unbind_of_either_bracket_spelling_wins() {
        let sus = Mods::SUPER | Mods::SHIFT;
        for line in describe_defaults() {
            assert!(!line.contains('}') && !line.contains('{'), "{line}");
        }
        for (bracket, brace, action, ctrl_hint) in [
            ("bracketright", "braceright", Action::NextTab, "⌃PageDown"),
            ("bracketleft", "braceleft", Action::PrevTab, "⌃PageUp"),
        ] {
            for spelling in [bracket, brace] {
                for (value, now) in [("new_tab", Some(Action::NewTab)), ("unbind", None)] {
                    let mut m = defaults();
                    apply_keybind(&mut m, &format!("cmd+shift+{spelling}={value}"));
                    let chord = parse_trigger(&format!("cmd+shift+{bracket}")).unwrap();
                    assert_eq!(m.get(&chord), now.as_ref(), "{spelling}={value}");
                    assert!(
                        !m.iter().any(|(t, a)| *a == action && t.mods == sus),
                        "{spelling}={value}: a Shift+Cmd twin still runs {action:?}"
                    );
                    assert_eq!(ui_hint_label(&m, &action).as_deref(), Some(ctrl_hint));
                    assert!(
                        describe(&m)
                            .iter()
                            .all(|l| !l.contains('}') && !l.contains('{'))
                    );
                }
            }
        }
    }

    /// The Cmd-first hint rule changes no default macOS hint: against the old
    /// rule (bare alphanumeric key, then shortest label) on the map without
    /// the new chords, the only hints that differ are the four the new chords
    /// add.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_default_hints_change_only_for_the_new_chords() {
        let new = defaults();
        let sus = Mods::SUPER | Mods::SHIFT;
        let mut old = new.clone();
        for t in [
            Trigger::new(sus, Key::Char(']')),
            Trigger::new(sus, Key::Char('[')),
            Trigger::new(sus, Key::Char('w')),
            Trigger::new(Mods::SUPER, Key::Char('a')),
        ] {
            old.remove(&t);
        }
        let old_rule = |m: &Bindings, action: &Action| {
            m.iter()
                .filter(|(_, a)| *a == action)
                .map(|(t, _)| (t, t.label()))
                .min_by_key(|(_, l)| {
                    let alnum = l.rsplit('+').next().is_some_and(|k| {
                        k.len() == 1 && k.chars().all(|c| c.is_ascii_alphanumeric())
                    });
                    (!alnum, l.len(), l.clone())
                })
                .map(|(t, _)| t.ui_label(true))
        };
        let mut actions: Vec<Action> = new.values().cloned().collect();
        actions.push(Action::SelectAll);
        actions.sort_by_key(|a| format!("{a:?}"));
        actions.dedup();
        let changed: Vec<(String, Option<String>, Option<String>)> = actions
            .iter()
            .filter_map(|action| {
                let (before, after) = (old_rule(&old, action), ui_hint_label(&new, action));
                (before != after).then(|| (format!("{action:?}"), before, after))
            })
            .collect();
        let s = |x: &str| Some(x.to_string());
        assert_eq!(
            changed,
            [
                ("CloseWindow".to_string(), s("⌃⇧Q"), s("⇧⌘W")),
                ("NextTab".to_string(), s("⌃PageDown"), s("⇧⌘]")),
                ("PrevTab".to_string(), s("⌃PageUp"), s("⇧⌘[")),
                ("SelectAll".to_string(), None, s("⌘A")),
            ]
        );
    }

    /// Off macOS, Next tab, Previous tab and Close window keep exactly their
    /// old chords: the new ones are macOS-only.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn non_macos_tab_and_window_chords_are_unchanged() {
        let d = defaults();
        let triggers = |action: Action| {
            let mut t: Vec<String> = d
                .iter()
                .filter(|(_, a)| **a == action)
                .map(|(t, _)| t.label())
                .collect();
            t.sort();
            t
        };
        assert_eq!(triggers(Action::NextTab), ["Ctrl+PageDown"]);
        assert_eq!(triggers(Action::PrevTab), ["Ctrl+PageUp"]);
        assert_eq!(triggers(Action::CloseWindow), ["Ctrl+Shift+Q"]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_default_map_has_no_shadow_collisions() {
        let (bindings, triggers) = defaults_audit();
        assert_eq!(
            bindings.len(),
            triggers.len(),
            "every macOS default trigger must be unique"
        );
    }

    #[test]
    fn apply_keybind_unbind_removes_default() {
        // Default map ships with Ctrl+Shift+C → Copy. A user whose shell
        // wants Ctrl+Shift+C for itself (e.g. some readline kits) removes it
        // with `keybind = ctrl+shift+c = unbind`; aliases are `none` /
        // `null` / `false` / empty (all map to "no action").
        let mut m = defaults();
        let trig = Trigger::new(Mods::CTRL | Mods::SHIFT, Key::Char('c'));
        assert_eq!(m.get(&trig), Some(&Action::Copy), "ships bound by default");

        apply_keybind(&mut m, "ctrl+shift+c=unbind");
        assert!(!m.contains_key(&trig), "unbind removes the entry");

        // Re-bind to confirm map state is still healthy after a removal.
        apply_keybind(&mut m, "ctrl+shift+c=copy");
        assert_eq!(m.get(&trig), Some(&Action::Copy));

        // Every documented alias.
        for tok in ["unbind", "none", "null", "false", ""] {
            let mut mm = defaults();
            apply_keybind(&mut mm, &format!("ctrl+shift+c={tok}"));
            assert!(!mm.contains_key(&trig), "alias {tok:?} should also unbind");
        }

        // Unbind on an *unbound* trigger is a no-op (not an error).
        let mut mm = defaults();
        let unused = Trigger::new(Mods::CTRL | Mods::ALT, Key::Char('§'));
        let before = mm.len();
        apply_keybind(&mut mm, "ctrl+alt+§=unbind");
        assert_eq!(mm.len(), before, "unbinding a free trigger is a no-op");
        let _ = unused;
    }

    /// The `=` key can itself be a trigger (a shipped
    /// default), so a rebind line splits on the LAST `=`, not the first.
    #[test]
    fn apply_keybind_rebinds_the_equals_key() {
        let mut m = defaults();
        let eq = Trigger::new(Mods::CTRL, Key::Char('='));
        // ctrl+= ships as IncreaseFontSize; rebind it to a different action.
        apply_keybind(&mut m, "ctrl+==reset_font_size");
        assert_eq!(
            m.get(&eq),
            Some(&Action::ResetFontSize),
            "ctrl+==reset_font_size must split on the LAST = (trigger ctrl+=)"
        );
        // ctrl+shift+= too (multi-modifier chord ending in the = key).
        apply_keybind(&mut m, "ctrl+shift+==decrease_font_size");
        let eqs = Trigger::new(Mods::CTRL | Mods::SHIFT, Key::Char('='));
        assert_eq!(m.get(&eqs), Some(&Action::DecreaseFontSize));
        // And unbinding it works through the same split.
        apply_keybind(&mut m, "ctrl+==unbind");
        assert!(!m.contains_key(&eq));
    }

    #[test]
    fn is_unbind_token_recognizes_aliases() {
        for tok in ["unbind", "Unbind", "UNBIND", "none", "null", "false", ""] {
            assert!(is_unbind_token(tok), "{tok:?} should be unbind");
        }
        // Anything else is a real action name (or a typo `from_name`
        // will reject — not unbind).
        for tok in ["copy", "no_action", "disabled", "off", "x"] {
            assert!(!is_unbind_token(tok), "{tok:?} should NOT be unbind");
        }
    }

    /// Drift guard. Terminator-spelling aliases for
    /// kettle actions: a config copied verbatim from Terminator
    /// should bind without unknown-key warnings.
    ///   - `new_terminator` → `NewWindow`   (config.py:195)
    ///   - `cycle_next`     → `NextTab`     (config.py:133)
    ///   - `cycle_prev`     → `PrevTab`     (config.py:134)
    #[test]
    fn from_name_accepts_terminator_spelling_aliases() {
        for s in ["new_window", "new_terminator", "new-terminator"] {
            assert!(
                matches!(Action::from_name(s), Some(Action::NewWindow)),
                "alias {s:?} should parse to NewWindow"
            );
        }
        for s in ["next_tab", "cycle_next", "cycle-next"] {
            assert!(
                matches!(Action::from_name(s), Some(Action::NextTab)),
                "alias {s:?} should parse to NextTab"
            );
        }
        for s in ["previous_tab", "prev_tab", "cycle_prev", "cycle-prev"] {
            assert!(
                matches!(Action::from_name(s), Some(Action::PrevTab)),
                "alias {s:?} should parse to PrevTab"
            );
        }
        // A preview pages a PDF as well as a gallery's diagrams; the
        // diagram names came first and still bind.
        for s in [
            "preview_next_page",
            "preview-next-page",
            "preview_next_diagram",
        ] {
            assert!(
                matches!(Action::from_name(s), Some(Action::PreviewNextDiagram)),
                "alias {s:?} should parse to PreviewNextDiagram"
            );
        }
        for s in [
            "preview_previous_page",
            "preview-previous-page",
            "preview_previous_diagram",
        ] {
            assert!(
                matches!(Action::from_name(s), Some(Action::PreviewPreviousDiagram)),
                "alias {s:?} should parse to PreviewPreviousDiagram"
            );
        }
    }

    /// `from_name`'s body, delimited by brace matching rather than by the next
    /// `pub fn`. The looser bound runs past the end of the method and sweeps in
    /// literals from the key-name parser (`ctrl`, `home`, `up`), which the
    /// reverse-coverage guard would then demand `--list-actions` publish as
    /// actions. Asserted below rather than assumed.
    fn from_name_body() -> String {
        let src = production_source();
        let start = src.find("    pub fn from_name(").expect("from_name");
        let open = src[start..].find('{').expect("from_name body") + start;
        let mut depth = 0usize;
        let mut end = None;
        for (offset, ch) in src[open..].char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(open + offset + ch.len_utf8());
                        break;
                    }
                }
                _ => {}
            }
        }
        let body = src[start..end.expect("from_name body is brace-balanced")].to_owned();
        // The key-name parser lives outside this method; if either literal is
        // in the slice the bound ran past `from_name` and every count below is
        // measuring the wrong text.
        assert!(
            !body.contains("\"ctrl\"") && !body.contains("\"pageup\""),
            "from_name body extraction over-ran into the key-name parser"
        );
        body
    }

    /// Every action name must resolve in BOTH spellings.
    ///
    /// The config tokenizer folds `_` to `-` so that Terminator's key
    /// spellings match kettle's hyphenated arms. That fold also rewrites the
    /// action names in a `[keybindings]` section (`new_tab` arrives here as
    /// `new-tab`), while this table is written almost entirely in underscores.
    /// Without the reverse fold in `from_name`, the section would import as
    /// nothing at all. This walks the table to prove there is no name that
    /// works in one spelling only, in either direction.
    #[test]
    fn every_action_name_resolves_in_both_spellings() {
        let body = from_name_body();
        let body = body.as_str();

        let mut checked = 0usize;
        for lit in body.split('"').skip(1).step_by(2) {
            // Only the action-name literals: lowercase words joined by `_`
            // or `-`, which is every arm pattern in the table.
            if lit.is_empty()
                || !lit
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
            {
                continue;
            }
            let Some(expected) = Action::from_name(lit) else {
                continue;
            };
            checked += 1;
            let underscored = lit.replace('-', "_");
            let hyphenated = lit.replace('_', "-");
            assert_eq!(
                Action::from_name(&underscored),
                Some(expected.clone()),
                "{lit:?} must also resolve as {underscored:?}"
            );
            assert_eq!(
                Action::from_name(&hyphenated),
                Some(expected),
                "{lit:?} must also resolve as {hyphenated:?} — the config \
                 tokenizer hands action names over in this spelling"
            );
        }
        assert!(
            checked > 100,
            "expected to walk the whole action table, only saw {checked} names"
        );
    }

    /// Drift guard: Terminator's scroll/tab action spellings parse so
    /// a verbatim Terminator keybinding config imports cleanly.
    #[test]
    fn from_name_accepts_terminator_scroll_and_tab_aliases() {
        assert!(matches!(
            Action::from_name("page_up"),
            Some(Action::ScrollPageUp)
        ));
        assert!(matches!(
            Action::from_name("page_down"),
            Some(Action::ScrollPageDown)
        ));
        assert!(matches!(
            Action::from_name("line_up"),
            Some(Action::ScrollLineUp)
        ));
        assert!(matches!(
            Action::from_name("line_down"),
            Some(Action::ScrollLineDown)
        ));
        // switch_to_tab_N (1-based) == goto_tab:N == GotoTab(N-1).
        assert!(matches!(
            Action::from_name("switch_to_tab_1"),
            Some(Action::GotoTab(0))
        ));
        assert!(matches!(
            Action::from_name("switch_to_tab_9"),
            Some(Action::GotoTab(8))
        ));
        assert!(matches!(
            Action::from_name("switch-to-tab-3"),
            Some(Action::GotoTab(2))
        ));
        // switch_to_tab_0 is invalid (tabs are 1-based, like goto_tab:N).
        assert!(Action::from_name("switch_to_tab_0").is_none());
    }

    /// Drift guard: every alias for `take_screenshot`
    /// parses to `Action::TakeScreenshot`. Terminator's
    /// `terminalshot.py` is the source of the `terminalshot` spelling;
    /// `screenshot` and `take-screenshot` are kettle-style short
    /// forms.
    #[test]
    fn from_name_accepts_take_screenshot_aliases() {
        for s in [
            "take_screenshot",
            "take-screenshot",
            "terminalshot",
            "screenshot",
        ] {
            assert!(
                matches!(Action::from_name(s), Some(Action::TakeScreenshot)),
                "alias {s:?} should parse to TakeScreenshot"
            );
        }
    }

    /// Drift guard: each alias for the open-cwd-in-file-
    /// manager action round-trips. Terminator's `dir_open.py`
    /// plugin only exposes a menu item (no keybind name), so the
    /// kettle-native `open_cwd` short form is the canonical spelling
    /// — the longer forms exist for explicitness in config files
    /// and a `--list-keybinds`-style display.
    #[test]
    fn from_name_accepts_open_cwd_in_file_manager_aliases() {
        for s in [
            "open_cwd",
            "open-cwd",
            "open_cwd_in_file_manager",
            "open-cwd-in-file-manager",
        ] {
            assert!(
                matches!(Action::from_name(s), Some(Action::OpenCwdInFileManager)),
                "alias {s:?} should parse to OpenCwdInFileManager"
            );
        }
    }

    /// Drift guard: every alias the parser accepts for
    /// `insert_pane_name` round-trips to the same Action variant.
    /// Terminator emits the `insert-term-name` signal (with hyphens
    /// AND `term`); kettle's preferred spelling is `insert_pane_name`.
    /// The aliases here let a Terminator-style config keybind work
    /// without renaming.
    #[test]
    fn from_name_accepts_insert_pane_name_aliases() {
        for s in [
            "insert_pane_name",
            "insert-pane-name",
            "insert_name",
            "insert-name",
            "insert_term_name",
            "insert-term-name",
        ] {
            assert!(
                matches!(Action::from_name(s), Some(Action::InsertPaneName)),
                "alias {s:?} should parse to InsertPaneName"
            );
        }
    }

    /// Terminator's `*_toggle` names toggle GROUPING, not broadcasting.
    ///
    /// `window.py:940/959/987` each flip a group assignment; broadcasting to a
    /// group is a separate, later choice. Mapping them to a broadcast toggle
    /// would let one press of an imported grouping key send everything the
    /// user types to every pane at once.
    ///
    /// Each toggle is its OWN action rather than an alias of the non-toggling
    /// one. If two Terminator names resolved to one kettle action, an imported
    /// config containing both would silently unbind the first, since an
    /// imported binding is exclusive per action.
    #[test]
    fn from_name_accepts_terminator_group_toggle_aliases() {
        for (s, want) in [
            ("group_all_toggle", Action::ToggleGroupAll),
            ("group-all-toggle", Action::ToggleGroupAll),
            ("group_tab_toggle", Action::ToggleGroupTab),
            ("group-tab-toggle", Action::ToggleGroupTab),
            ("group_win_toggle", Action::ToggleGroupWindow),
            ("group-win-toggle", Action::ToggleGroupWindow),
        ] {
            assert_eq!(
                Action::from_name(s).as_ref(),
                Some(&want),
                "alias {s:?} should parse to {want:?}"
            );
        }
    }

    /// Drift guard. Terminator's `key_preferences`
    /// and `key_preferences_keybindings` both resolve to
    /// `Action::EditConfig` via the documented aliases.
    #[test]
    fn from_name_accepts_edit_config_aliases() {
        for s in [
            "preferences",
            "preferences_keybindings",
            "preferences-keybindings",
            "edit_config",
            "edit-config",
            "open_config",
            "open-config",
        ] {
            assert!(
                matches!(Action::from_name(s), Some(Action::EditConfig)),
                "alias {s:?} should parse to EditConfig"
            );
        }
    }

    /// Drift guard. Terminator's `send_newline`
    /// keybind name resolves to `Action::SendNewline`.
    #[test]
    fn from_name_accepts_send_newline_aliases() {
        for s in ["send_newline", "send-newline"] {
            assert!(
                matches!(Action::from_name(s), Some(Action::SendNewline)),
                "alias {s:?} should parse to SendNewline"
            );
        }
    }

    /// The keyboard-shortcut list's documented names resolve to
    /// `Action::ShowKeybinds`, and `--list-actions` names it.
    #[test]
    fn from_name_accepts_show_keybinds_aliases() {
        for s in [
            "show_keybinds",
            "show-keybinds",
            "keyboard_shortcuts",
            "keyboard-shortcuts",
        ] {
            assert_eq!(Action::from_name(s), Some(Action::ShowKeybinds), "{s}");
        }
        assert!(action_names().contains(&"show_keybinds"));
    }

    /// Drift guard. Terminator's F1 `key_help`
    /// resolves to `Action::ShowHelp` via the documented aliases.
    #[test]
    fn from_name_accepts_show_help_aliases() {
        for s in ["help", "show_help", "show-help", "open_help", "open-help"] {
            assert!(
                matches!(Action::from_name(s), Some(Action::ShowHelp)),
                "alias {s:?} should parse to ShowHelp"
            );
        }
    }

    /// Drift guard. Terminator's `scaled_zoom` keybind
    /// name (and the spelled aliases) parse to the new
    /// `Action::ScaledZoom` variant — zoom + 1.5× font scale.
    #[test]
    fn from_name_accepts_scaled_zoom_aliases() {
        for s in ["scaled_zoom", "scaled-zoom", "toggle_scaled_zoom"] {
            assert!(
                matches!(Action::from_name(s), Some(Action::ScaledZoom)),
                "alias {s:?} should parse to ScaledZoom"
            );
        }
        // Make sure the new variant didn't accidentally swallow
        // the bare `toggle_zoom` (which must still resolve to the
        // non-font-scaling variant).
        assert!(matches!(
            Action::from_name("toggle_zoom"),
            Some(Action::ToggleZoom)
        ));
    }

    #[test]
    fn from_name_parses_goto_tab_one_based() {
        // `goto_tab:1` is the first tab — 1-based to match the keybind
        // intuition. Internally → GotoTab(0).
        assert!(matches!(
            Action::from_name("goto_tab:1"),
            Some(Action::GotoTab(0))
        ));
        assert!(matches!(
            Action::from_name("goto_tab:9"),
            Some(Action::GotoTab(8))
        ));
        // Zero is rejected (user mental model is 1-based; refuse the
        // ambiguity rather than silently mapping it to GotoTab(0)).
        assert!(Action::from_name("goto_tab:0").is_none());
        // Garbage values → None so unknown-key reporting still kicks in.
        assert!(Action::from_name("goto_tab:abc").is_none());
        assert!(Action::from_name("goto_tab:").is_none());
    }

    #[test]
    fn action_label_renders_goto_tab_with_one_based_index() {
        // `--list-keybinds` reads these labels; Debug-derived
        // `GotoTab(0)` leaks the 0-based internal index — a user looking
        // at the listing would think Alt+1 → tab 0. Use the 1-based
        // human form. Other variants use the Debug derive verbatim so
        // the existing labels (Copy, NewTab, SplitRight, …) don't
        // change.
        assert_eq!(action_label(&Action::GotoTab(0)), "Goto tab 1");
        assert_eq!(action_label(&Action::GotoTab(8)), "Goto tab 9");
        assert_eq!(action_label(&Action::Copy), "Copy");
        assert_eq!(action_label(&Action::SplitRight), "SplitRight");
    }

    #[test]
    fn describe_defaults_is_sorted_and_complete() {
        let lines = describe_defaults();
        assert_eq!(lines.len(), defaults().len(), "one line per binding");
        // Sorted by the (label, action) key.
        let mut sorted = lines.clone();
        sorted.sort();
        assert_eq!(lines, sorted);
        // A known Terminator binding is present and labelled.
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("Ctrl+Shift+E") && l.contains("SplitRight")),
            "expected the Ctrl+Shift+E split binding, got {lines:?}"
        );
    }

    /// `⌘⌫` is bindable only because `Key` has a Backspace variant. Without it,
    /// `parse_trigger` returns `None` and every `cmd+backspace` line in a
    /// config file is a malformed value.
    #[test]
    fn backspace_and_delete_are_bindable_triggers() {
        let sb = Trigger::new(Mods::SUPER, Key::Backspace);
        assert_eq!(parse_trigger("cmd+backspace"), Some(sb));
        assert_eq!(parse_trigger("super+bs"), Some(sb));
        assert_eq!(parse_trigger("CMD+Backspace"), Some(sb));
        let cd = Trigger::new(Mods::CTRL, Key::Delete);
        assert_eq!(parse_trigger("ctrl+delete"), Some(cd));
        assert_eq!(parse_trigger("ctrl+del"), Some(cd));
        // Both keys round-trip through the label, like every other trigger.
        for t in [sb, cd] {
            assert_eq!(parse_trigger(&t.label()), Some(t), "label {}", t.label());
        }
    }

    /// The payload of a `text:` binding is data, not an action name. Three of
    /// these rules exist to keep a payload from breaking something else:
    /// `=` is the `keybind =` separator, `\xHH` past 7f would be invalid UTF-8
    /// on the way to a PTY, and an unrecognized escape has to surface in
    /// `--check-config` rather than be sent as a literal backslash.
    #[test]
    fn send_text_payload_decodes_and_rejects() {
        let text = |s: &str| Action::from_name(s);
        assert_eq!(text("text:\\x15"), Some(Action::SendText("\x15".into())));
        assert_eq!(text("text:\\e[A"), Some(Action::SendText("\x1b[A".into())));
        assert_eq!(
            text("text:\\n\\r\\t\\a\\b\\f\\v\\0\\\\"),
            Some(Action::SendText("\n\r\t\x07\x08\x0c\x0b\0\\".into()))
        );
        // Case and hyphens survive: the folding that normalizes action names
        // must not reach the payload.
        assert_eq!(
            text("text:Hello-World"),
            Some(Action::SendText("Hello-World".into()))
        );
        // Non-ASCII is written literally and encoded as UTF-8.
        assert_eq!(text("text:é"), Some(Action::SendText("é".into())));
        // `TEXT:` is the same prefix; only the payload is case-sensitive.
        assert_eq!(text("TEXT:Ab"), Some(Action::SendText("Ab".into())));
        // `=` must be escaped, because `apply_keybind` splits on the last one.
        assert_eq!(text("text:a=b"), None);
        assert_eq!(text("text:a\\x3db"), Some(Action::SendText("a=b".into())));
        // Rejections.
        assert_eq!(text("text:"), None, "empty payload is not an action");
        assert_eq!(text("text:\\q"), None, "unknown escape");
        assert_eq!(text("text:\\x80"), None, "would be invalid UTF-8");
        assert_eq!(text("text:\\xzz"), None, "not hex");
        assert_eq!(text("text:\\"), None, "truncated escape");
        assert_eq!(text("text:\\x1"), None, "truncated hex escape");
        let long = format!("text:{}", "a".repeat(MAX_SEND_TEXT_BYTES));
        assert!(text(&long).is_some(), "at the cap");
        let too_long = format!("text:{}", "a".repeat(MAX_SEND_TEXT_BYTES + 1));
        assert_eq!(text(&too_long), None, "over the cap");
    }

    /// Two `text:` bindings with different payloads are different actions, so
    /// rebinding one does not silently unbind the other. Same property
    /// `GotoTab(N)` relies on in `apply_exclusive_keybind`.
    #[test]
    fn send_text_payloads_are_independent_bindings() {
        let mut m: Bindings = Bindings::new();
        apply_keybind(&mut m, "ctrl+shift+y=text:\\x01");
        apply_keybind(&mut m, "ctrl+shift+u=text:\\x05");
        assert_eq!(
            m.get(&Trigger::new(Mods::CTRL | Mods::SHIFT, Key::Char('y'))),
            Some(&Action::SendText("\x01".into()))
        );
        assert_eq!(
            m.get(&Trigger::new(Mods::CTRL | Mods::SHIFT, Key::Char('u'))),
            Some(&Action::SendText("\x05".into()))
        );
    }

    /// The label reaches `--list-keybinds`, `describe` and the Settings
    /// conflict dialog — all of which print to the user's own terminal. A
    /// `Debug`-derived label would have put a raw `0x15` there.
    #[test]
    fn send_text_label_never_emits_a_raw_control_byte() {
        let label = action_label(&Action::SendText("\x15".into()));
        assert_eq!(label, r#"Send text "\x15""#);
        for a in [
            Action::SendText("\x1b[A".into()),
            Action::SendText("a\nb\tc\\d=e".into()),
            Action::SendText("\x7f".into()),
        ] {
            let label = action_label(&a);
            assert!(
                !label.chars().any(|c| (c as u32) < 0x20 || c == '\x7f'),
                "label leaked a control byte: {label:?}"
            );
        }
        // And the escaped form is what the user would type back.
        assert_eq!(
            action_label(&Action::SendText("\x1b[A".into())),
            r#"Send text "\e[A""#
        );
    }

    /// `⌘⌫` is documented in the README's Common keys table, and in this repo a
    /// documented chord is a pinned chord.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_binds_command_backspace_to_delete_to_line_start() {
        assert_eq!(
            defaults().get(&Trigger::new(Mods::SUPER, Key::Backspace)),
            Some(&Action::SendText("\x15".into())),
            "Cmd+Backspace must send ^U, as Ghostty and iTerm2's natural-text \
             preset do"
        );
    }

    /// The chord is macOS-native, so it must not appear anywhere else.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn non_macos_defaults_leave_backspace_alone() {
        assert!(
            defaults()
                .keys()
                .all(|t| !matches!(t.key, Key::Backspace | Key::Delete)),
            "Backspace/Delete defaults are macOS-only"
        );
    }
}
