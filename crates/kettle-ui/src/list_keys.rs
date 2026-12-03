//! The keys that move a selection through a Kettle list: menus, Settings
//! rows and results, and the pickers. One table, so every list answers the
//! same keys and `vim-menu-nav` adds the same letters everywhere.

use winit::keyboard::{Key, ModifiersState, NamedKey};

/// Where a key moves a list's selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ListMove {
    Next,
    Previous,
    First,
    Last,
    /// Page Down and Page Up: a page as the list shows it.
    PageDown,
    PageUp,
    /// vim's Ctrl+D and Ctrl+U: half that.
    HalfDown,
    HalfUp,
}

/// The move for `key` in a list with no text field, where bare letters are
/// free: ↑/↓, Home/End and Page Up/Page Down, and with `vim`
/// (`vim-menu-nav`) `j`/`k`, `g`/`G` and Ctrl+D/Ctrl+U.
///
/// Letters are case-folded so Caps Lock cannot turn the layer off; `g`
/// against `G` follows the physical Shift, so Caps Lock and `g` still go to
/// the first row. A letter chorded with Alt or Command is someone else's
/// (an access key, a shortcut), and moves nothing.
pub(crate) fn list_move(key: &Key, mods: ModifiersState, vim: bool) -> Option<ListMove> {
    Some(match key {
        Key::Named(NamedKey::ArrowDown) => ListMove::Next,
        Key::Named(NamedKey::ArrowUp) => ListMove::Previous,
        Key::Named(NamedKey::Home) => ListMove::First,
        Key::Named(NamedKey::End) => ListMove::Last,
        Key::Named(NamedKey::PageDown) => ListMove::PageDown,
        Key::Named(NamedKey::PageUp) => ListMove::PageUp,
        Key::Character(text) if vim && !mods.alt_key() && !mods.super_key() => {
            match (text.to_ascii_lowercase().as_str(), mods.control_key()) {
                ("j", false) => ListMove::Next,
                ("k", false) => ListMove::Previous,
                ("g", false) if mods.shift_key() => ListMove::Last,
                ("g", false) => ListMove::First,
                ("d", true) => ListMove::HalfDown,
                ("u", true) => ListMove::HalfUp,
                ("f", true) => ListMove::PageDown,
                ("b", true) => ListMove::PageUp,
                _ => return None,
            }
        }
        _ => return None,
    })
}

/// The move for `key` in a list under a text field (the command palette and
/// the theme, layout and SSH pickers): ↑/↓ and Page Up/Page Down, and with
/// `vim` (`vim-menu-nav`) Ctrl+J/Ctrl+K or Ctrl+N/Ctrl+P. Bare letters type
/// into the field, and Home and End move its caret, so neither moves the
/// list.
pub(crate) fn text_list_move(key: &Key, mods: ModifiersState, vim: bool) -> Option<ListMove> {
    match key {
        Key::Named(NamedKey::ArrowDown) => Some(ListMove::Next),
        Key::Named(NamedKey::ArrowUp) => Some(ListMove::Previous),
        Key::Named(NamedKey::PageDown) => Some(ListMove::PageDown),
        Key::Named(NamedKey::PageUp) => Some(ListMove::PageUp),
        Key::Character(text)
            if vim
                && mods.control_key()
                && !mods.alt_key()
                && !mods.super_key()
                && !mods.shift_key() =>
        {
            match text.to_ascii_lowercase().as_str() {
                "j" | "n" => Some(ListMove::Next),
                "k" | "p" => Some(ListMove::Previous),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Whether `key` closes a list overlay under `vim` (`vim-menu-nav`): a bare
/// `q`, as in vim's own pagers. Only overlays where no letter is a mnemonic,
/// a label or typed text ask.
pub(crate) fn vim_quit(key: &Key, mods: ModifiersState, vim: bool) -> bool {
    vim && !mods.intersects(ModifiersState::CONTROL | ModifiersState::ALT | ModifiersState::SUPER)
        && matches!(key, Key::Character(text) if text.eq_ignore_ascii_case("q"))
}

/// Where a page move of `delta` rows from `current` lands among rows in
/// painted order, `applies` saying which of them apply. It aims at
/// `current + delta`, kept in the list; a row there that does not apply
/// gives way to the nearest one that does back toward `current`, so the
/// page keeps its overlap, and failing that to the next one on in the
/// direction of travel, so a row that does not apply never stops it.
/// `current` when no row that applies lies that way.
pub(crate) fn page_target(applies: &[bool], current: usize, delta: isize) -> usize {
    let Some(last) = applies.len().checked_sub(1) else {
        return current;
    };
    let current = current.min(last);
    let target = (current as isize)
        .saturating_add(delta)
        .clamp(0, last as isize) as usize;
    let found = if target > current {
        (current + 1..=target)
            .rev()
            .chain(target + 1..=last)
            .find(|&index| applies[index])
    } else if target < current {
        (target..current)
            .chain((0..target).rev())
            .find(|&index| applies[index])
    } else {
        None
    };
    // A focus that no longer applies (a live reload turned it off) moves on
    // even at the end of the list: to the nearest row that applies, back the
    // other way.
    found
        .or_else(|| {
            if applies[current] {
                None
            } else if delta >= 0 {
                (0..current).rev().find(|&index| applies[index])
            } else {
                (current + 1..=last).find(|&index| applies[index])
            }
        })
        .unwrap_or(current)
}

/// One step from `current` through `count` rows, wrapping at the ends as
/// ↑/↓ do in every Kettle list. `current` for an empty list.
pub(crate) fn wrap_step(current: usize, count: usize, forward: bool) -> usize {
    match count {
        0 => current,
        n if forward => (current.min(n - 1) + 1) % n,
        n => (current.min(n - 1) + n - 1) % n,
    }
}

/// The rows Page Up/Page Down move through a list that shows `visible` of
/// its rows: a page less one row kept for context, as list views move; and
/// the half page vim's Ctrl+D/Ctrl+U move.
pub(crate) fn page_rows(visible: usize) -> (usize, usize) {
    (visible.saturating_sub(1).max(1), (visible / 2).max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: ModifiersState = ModifiersState::empty();
    const SHIFT: ModifiersState = ModifiersState::SHIFT;
    const CTRL: ModifiersState = ModifiersState::CONTROL;
    const ALT: ModifiersState = ModifiersState::ALT;
    const SUPER: ModifiersState = ModifiersState::SUPER;

    fn ch(text: &str) -> Key {
        Key::Character(text.into())
    }

    fn named(key: NamedKey) -> Key {
        Key::Named(key)
    }

    #[test]
    fn list_keys_move_with_or_without_vim_menu_nav() {
        for vim in [false, true] {
            for (key, to) in [
                (NamedKey::ArrowDown, ListMove::Next),
                (NamedKey::ArrowUp, ListMove::Previous),
                (NamedKey::Home, ListMove::First),
                (NamedKey::End, ListMove::Last),
                (NamedKey::PageDown, ListMove::PageDown),
                (NamedKey::PageUp, ListMove::PageUp),
            ] {
                assert_eq!(list_move(&named(key), NONE, vim), Some(to), "{key:?}");
            }
            for key in [NamedKey::Enter, NamedKey::Tab, NamedKey::Escape] {
                assert_eq!(list_move(&named(key), NONE, vim), None, "{key:?}");
            }
        }
    }

    #[test]
    fn vim_letters_move_lists_only_with_vim_menu_nav() {
        let cases = [
            (ch("j"), NONE, ListMove::Next),
            (ch("k"), NONE, ListMove::Previous),
            (ch("g"), NONE, ListMove::First),
            (ch("G"), SHIFT, ListMove::Last),
            (ch("d"), CTRL, ListMove::HalfDown),
            (ch("u"), CTRL, ListMove::HalfUp),
            // Caps Lock: the letter arrives uppercased without Shift.
            (ch("J"), NONE, ListMove::Next),
            (ch("G"), NONE, ListMove::First),
            // Ctrl+Shift+D arrives as "D" and is still half a page down.
            (ch("D"), CTRL | SHIFT, ListMove::HalfDown),
        ];
        for (key, mods, to) in cases {
            assert_eq!(list_move(&key, mods, true), Some(to), "{key:?} {mods:?}");
            assert_eq!(list_move(&key, mods, false), None, "{key:?} {mods:?}");
        }
        for (key, mods) in [
            (ch("j"), ALT),
            (ch("k"), SUPER),
            (ch("j"), CTRL),
            (ch("d"), NONE),
            (ch("u"), NONE),
            (ch("h"), NONE),
            (ch("l"), NONE),
            (ch("q"), NONE),
            (ch("/"), NONE),
        ] {
            assert_eq!(list_move(&key, mods, true), None, "{key:?} {mods:?}");
        }
    }

    /// Letters type into a picker's query and Home/End move its caret; only
    /// arrows, the page keys and, with `vim-menu-nav`, Ctrl+J/K/N/P move.
    #[test]
    fn text_lists_leave_letters_and_caret_keys_to_the_field() {
        for vim in [false, true] {
            assert_eq!(
                text_list_move(&named(NamedKey::ArrowDown), NONE, vim),
                Some(ListMove::Next)
            );
            assert_eq!(
                text_list_move(&named(NamedKey::ArrowUp), NONE, vim),
                Some(ListMove::Previous)
            );
            assert_eq!(
                text_list_move(&named(NamedKey::PageDown), NONE, vim),
                Some(ListMove::PageDown)
            );
            assert_eq!(
                text_list_move(&named(NamedKey::PageUp), NONE, vim),
                Some(ListMove::PageUp)
            );
            for key in [
                named(NamedKey::Home),
                named(NamedKey::End),
                ch("j"),
                ch("k"),
                ch("g"),
                ch("G"),
                ch("q"),
            ] {
                assert_eq!(text_list_move(&key, NONE, vim), None, "{key:?}");
                assert_eq!(text_list_move(&key, SHIFT, vim), None, "{key:?}");
            }
        }
        for (letter, to) in [
            ("j", ListMove::Next),
            ("n", ListMove::Next),
            ("k", ListMove::Previous),
            ("p", ListMove::Previous),
        ] {
            assert_eq!(text_list_move(&ch(letter), CTRL, true), Some(to));
            assert_eq!(
                text_list_move(&ch(&letter.to_ascii_uppercase()), CTRL, true),
                Some(to),
                "Caps Lock {letter}"
            );
            assert_eq!(text_list_move(&ch(letter), CTRL, false), None);
            assert_eq!(text_list_move(&ch(letter), CTRL | ALT, true), None);
            assert_eq!(text_list_move(&ch(letter), CTRL | SUPER, true), None);
            assert_eq!(text_list_move(&ch(letter), CTRL | SHIFT, true), None);
        }
        // Full-page vim paging in non-text lists.
        for (letter, to) in [("f", ListMove::PageDown), ("b", ListMove::PageUp)] {
            assert_eq!(list_move(&ch(letter), CTRL, true), Some(to));
            assert_eq!(
                list_move(&ch(&letter.to_ascii_uppercase()), CTRL, true),
                Some(to)
            );
            assert_eq!(list_move(&ch(letter), CTRL, false), None);
            assert_eq!(list_move(&ch(letter), CTRL | SUPER, true), None);
        }
        // Ctrl+D and Ctrl+U are not a text field's to take.
        assert_eq!(text_list_move(&ch("d"), CTRL, true), None);
        assert_eq!(text_list_move(&ch("u"), CTRL, true), None);
    }

    #[test]
    fn q_quits_only_bare_and_only_with_vim_menu_nav() {
        assert!(vim_quit(&ch("q"), NONE, true));
        assert!(vim_quit(&ch("Q"), NONE, true), "Caps Lock");
        assert!(vim_quit(&ch("Q"), SHIFT, true));
        assert!(!vim_quit(&ch("q"), NONE, false));
        for mods in [CTRL, ALT, SUPER] {
            assert!(!vim_quit(&ch("q"), mods, true), "{mods:?}");
        }
        assert!(!vim_quit(&named(NamedKey::Escape), NONE, true));
    }

    #[test]
    fn wrap_step_wraps_at_both_ends() {
        assert_eq!(wrap_step(0, 3, true), 1);
        assert_eq!(wrap_step(2, 3, true), 0);
        assert_eq!(wrap_step(0, 3, false), 2);
        assert_eq!(wrap_step(1, 3, false), 0);
        assert_eq!(wrap_step(7, 3, true), 0, "a stale index is clamped first");
        assert_eq!(wrap_step(4, 0, true), 4);
    }

    #[test]
    fn page_rows_keep_a_row_of_context() {
        assert_eq!(page_rows(0), (1, 1));
        assert_eq!(page_rows(1), (1, 1));
        assert_eq!(page_rows(2), (1, 1));
        assert_eq!(page_rows(12), (11, 6));
    }
}
