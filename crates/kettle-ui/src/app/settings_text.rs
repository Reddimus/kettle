pub(super) fn settings_reset_name(
    tr: &kettle_i18n::Translator,
    cfg: &kettle_config::Config,
    field: Option<&crate::settings::Field>,
) -> String {
    field
        .filter(|f| crate::settings::reset_state(cfg, f).is_some())
        .and_then(|f| {
            crate::settings::default_display(f, tr)
                .map(|value| tr.settings_a11y_reset(tr.text(f.label), &value))
        })
        .unwrap_or_default()
}

/// Whether `saved` would show Kettle in another language than `running`.
/// `os_locale` runs only for `auto`.
pub(super) fn language_change_pending(
    saved: kettle_config::LanguagePreference,
    running: kettle_i18n::Language,
    os_locale: impl FnOnce() -> Option<String>,
) -> bool {
    saved.resolve(os_locale) != running
}

/// A row hint adds dependencies or timing, rather than repeating the control.
/// `blur_unavailable` is the window's own settled answer
/// (`NativeMaterial::blur_state`), the one the Window blur row's
/// description shows.
pub(super) fn settings_footer_note(
    tr: &kettle_i18n::Translator,
    active_gpu: Option<&str>,
    focused_key: Option<&str>,
    blur_unavailable: bool,
    restart_pending: crate::settings::SettingsApply,
    language_pending: bool,
    agent_previews: Option<kettle_i18n::Text>,
) -> Option<String> {
    use kettle_i18n::Text;
    let mut notes = Vec::new();
    if let Some(gpu) = active_gpu {
        notes.push(gpu);
    }
    match focused_key {
        Some(
            "agent-display"
            | "agent-display-claude-code"
            | "agent-display-codex"
            | "agent-display-agy",
        ) => {
            notes.extend(agent_previews.map(|note| tr.text(note)));
        }
        // Where the session cannot blur, the Window blur row already says
        // so; a hint about what blur needs would contradict it.
        Some("window-blur" | "background-opacity") if !blur_unavailable => {
            notes.push(tr.text(Text::SettingsNoteBlur));
        }
        Some("completion-overlay") => notes.push(tr.text(Text::SettingsNoteNewShells)),
        Some(key) if crate::settings::is_keybind_action_key(key) => {
            notes.push(tr.text(Text::SettingsNoteKeybindActions));
        }
        // The Language row's description already says a change waits for a
        // restart; the footer says so only once one is waiting.
        _ => {}
    }
    if language_pending {
        notes.push(tr.text(Text::SettingsNoteLanguagePending));
    }
    match restart_pending {
        crate::settings::SettingsApply::None => {}
        crate::settings::SettingsApply::NewWindow => notes.push(tr.text(Text::SettingsNoteRestart)),
        crate::settings::SettingsApply::Restart => {
            notes.push(tr.text(Text::SettingsNoteGraphicsRestart))
        }
    }
    (!notes.is_empty()).then(|| notes.join("\n"))
}

/// Footer error copy for a background image that failed to load.
pub(super) fn background_image_error_note(err: kettle_render::BgImageError) -> kettle_i18n::Text {
    use kettle_i18n::Text;
    use kettle_render::BgImageError;
    match err {
        BgImageError::NotFound => Text::SettingsNoteBackgroundImageNotFound,
        BgImageError::UnsupportedFormat => Text::SettingsNoteBackgroundImageUnsupported,
        BgImageError::TooLarge => Text::SettingsNoteBackgroundImageTooLarge,
        BgImageError::DecodeFailed => Text::SettingsNoteBackgroundImageFailed,
    }
}

/// Append an extra localized line to an optional Settings footer note.
pub(super) fn append_footer_note(base: Option<String>, extra: Option<&str>) -> Option<String> {
    match (base, extra) {
        (Some(mut base), Some(extra)) if !extra.is_empty() => {
            if !base.is_empty() {
                base.push('\n');
            }
            base.push_str(extra);
            Some(base)
        }
        (None, Some(extra)) if !extra.is_empty() => Some(extra.to_string()),
        (base, _) => base,
    }
}

/// What the Claude Code row's footer says: why new panes get no plugin, or
/// else when the setting applies.
pub(super) fn claude_code_note(
    display_on: bool,
    refusal: Option<crate::agent_plugin::PluginRefusal>,
) -> kettle_i18n::Text {
    use crate::agent_plugin::PluginRefusal;
    use kettle_i18n::Text;
    match refusal {
        Some(PluginRefusal::SideloadDisabled) => Text::SettingsNoteClaudeCodeForbidden,
        Some(PluginRefusal::Translocated) => Text::SettingsNoteClaudeCodeTranslocated,
        Some(
            PluginRefusal::UnnamedExecutable
            | PluginRefusal::UnnamedDirectory
            | PluginRefusal::Unverified,
        ) => Text::SettingsNoteClaudeCodeUnavailable,
        Some(PluginRefusal::Unsupported) => Text::SettingsNoteClaudeCodeUnsupported,
        None if !display_on => Text::SettingsNoteClaudeCodeNeedsPreviews,
        None => Text::SettingsNoteClaudeCodeNewPanes,
    }
}

/// What the Codex row's footer says: why new panes' shells get no `codex`,
/// or else where and when the setting applies.
pub(super) fn codex_note(
    display_on: bool,
    refusal: Option<crate::codex_shell::ShellRefusal>,
) -> kettle_i18n::Text {
    use crate::codex_shell::ShellRefusal;
    use kettle_i18n::Text;
    match refusal {
        Some(ShellRefusal::Translocated) => Text::SettingsNoteCodexTranslocated,
        Some(ShellRefusal::Unavailable) => Text::SettingsNoteCodexUnavailable,
        Some(ShellRefusal::Unsupported) => Text::SettingsNoteCodexUnsupported,
        None if !display_on => Text::SettingsNoteCodexNeedsPreviews,
        None => Text::SettingsNoteCodexNewPanes,
    }
}

/// What the agy previews row's footer says: when agent previews are off,
/// explain that the parent toggle must be on.
pub(super) fn agy_note(display_on: bool) -> Option<kettle_i18n::Text> {
    (!display_on).then_some(kettle_i18n::Text::SettingsNoteCodexNeedsPreviews)
}

/// What the Agent previews row's footer says: the one fact that explains
/// the row's effect right now, most surprising first. `launch_allows` is
/// whether this launch's flags let the row turn display on at all.
pub(super) fn agent_previews_note(
    saved: bool,
    policy: kettle_ctl::CtlPolicy,
    launch_allows: bool,
    server_running: bool,
    start_attempted: bool,
) -> kettle_i18n::Text {
    use kettle_i18n::Text;
    if policy.runs_server() && !server_running && start_attempted {
        Text::SettingsNoteAgentPreviewsUnavailable
    } else if policy.server() == kettle_config::AgentServer::Full {
        Text::SettingsNoteAgentPreviewsFull
    } else if !launch_allows && !policy.display() {
        Text::SettingsNoteAgentPreviewsLaunchOff
    } else if !saved && policy.display() {
        Text::SettingsNoteAgentPreviewsPendingOff
    } else {
        Text::SettingsNoteAgentPreviews
    }
}

/// The Settings panel's title is the open category or "Search results"
/// while a query filters the rows.
pub(super) fn settings_title(
    tr: &kettle_i18n::Translator,
    category: kettle_i18n::Text,
    query: &str,
) -> String {
    let title = if query.is_empty() {
        category
    } else {
        kettle_i18n::Text::SettingsSearchResults
    };
    tr.text(title).to_string()
}

/// The Settings footer: each key followed by what it does, the groups apart
/// by ` · ` as in the picker hints. The keys are the same in every language;
/// the vim keys show when `vim-menu-nav` is on.
pub(super) fn settings_hints(tr: &kettle_i18n::Translator, vim_nav: bool) -> Vec<(String, String)> {
    use kettle_i18n::Text;
    let hints: &[(&str, Text)] = if vim_nav {
        &[
            ("↑↓/jk", Text::SettingsHintField),
            ("←→/hl", Text::SettingsHintChange),
            ("g/G", Text::SettingsHintEnds),
            ("Del", Text::SettingsHintReset),
            ("Tab", Text::SettingsHintCategory),
            ("Esc/q", Text::SettingsHintClose),
        ]
    } else {
        &[
            ("↑↓", Text::SettingsHintField),
            ("←→", Text::SettingsHintChange),
            ("Del", Text::SettingsHintReset),
            ("Tab", Text::SettingsHintCategory),
            ("Esc", Text::SettingsHintClose),
        ]
    };
    hints
        .iter()
        .map(|(keys, what)| (keys.to_string(), tr.text(*what).to_string()))
        .collect()
}

/// The Settings footer while an inline text or numeric editor is open.
pub(super) fn settings_edit_hints(tr: &kettle_i18n::Translator) -> Vec<(String, String)> {
    use kettle_i18n::Text;
    [
        ("Enter", Text::EditHintApply),
        ("Esc", Text::PickerHintCancel),
    ]
    .into_iter()
    .map(|(keys, what)| (keys.to_string(), tr.text(what).to_string()))
    .collect()
}

/// A GPU kind from the renderer's adapter info, in the UI's language. An
/// unknown kind shows as the renderer gave it.
pub(super) fn gpu_kind_text<'a>(tr: &kettle_i18n::Translator, kind: &'a str) -> &'a str {
    use kettle_i18n::Text;
    match kind {
        "Discrete" => tr.text(Text::SettingsGpuKindDiscrete),
        "Integrated" => tr.text(Text::SettingsGpuKindIntegrated),
        "Virtual" => tr.text(Text::SettingsGpuKindVirtual),
        "Software" => tr.text(Text::SettingsGpuKindSoftware),
        "Other" => tr.text(Text::SettingsGpuKindOther),
        kind => kind,
    }
}
