//! `ask-before-closing` modes: the default asks about a busy single pane, and
//! every value a config file could already hold keeps its meaning.

use kettle_config::{AskBeforeClosing, Config};

fn parsed(value: &str) -> AskBeforeClosing {
    Config::parse_text(&format!("ask-before-closing = {value}")).ask_before_closing
}

#[test]
fn the_default_is_busy_mode_not_multiple_terminals() {
    let default = Config::default().ask_before_closing;
    assert_eq!(default, AskBeforeClosing::Busy);
    assert_ne!(default, AskBeforeClosing::MultipleTerminals);
    for alias in ["busy", "running", "when-running", "when_running", "BUSY"] {
        assert_eq!(default, parsed(alias), "{alias}");
        assert!(
            Config::detect_malformed_values(&format!("ask-before-closing = {alias}")).is_empty(),
            "{alias}"
        );
    }
    assert_eq!(parsed("busy-or-multiple"), AskBeforeClosing::BusyOrMultiple);
    assert_eq!(parsed("busy_or_multiple"), AskBeforeClosing::BusyOrMultiple);
    assert!(Config::detect_malformed_values("ask-before-closing = busy-or-multiple").is_empty());
    assert!(Config::detect_malformed_values("ask_before_closing = busy_or_multiple").is_empty());
    // Explicit `multiple-terminals` stays distinct from the default.
    assert_ne!(parsed("multiple-terminals"), default);
}

#[test]
fn values_written_before_the_new_mode_parse_as_they_did() {
    for (value, mode) in [
        ("always", AskBeforeClosing::Always),
        ("ALWAYS", AskBeforeClosing::Always),
        ("never", AskBeforeClosing::Never),
        ("multiple", AskBeforeClosing::MultipleTerminals),
        ("multiple-terminals", AskBeforeClosing::MultipleTerminals),
        ("multiple_terminals", AskBeforeClosing::MultipleTerminals),
    ] {
        assert_eq!(parsed(value), mode, "{value}");
        assert!(
            Config::detect_malformed_values(&format!("ask-before-closing = {value}")).is_empty(),
            "{value}"
        );
    }
    assert!(!Config::detect_malformed_values("ask-before-closing = alwyas").is_empty());
}

#[test]
fn never_never_prompts() {
    for scope in [0, 1, 2, 100] {
        assert!(!parsed("never").should_prompt(scope));
    }
}
