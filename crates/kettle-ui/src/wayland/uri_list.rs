//! Native Wayland drops and clipboard lists use arboard's Linux URI rules.
use std::path::PathBuf;

pub(super) use arboard::{
    FILE_URI_LIST_MAX_BYTES as MAX_BYTES, FileUriList as UriList,
    classify_file_uri_list as classify,
};

/// The local files of a drop. Anything else refuses the drop.
pub(super) fn parse(bytes: &[u8]) -> Result<Vec<PathBuf>, ()> {
    match classify(bytes) {
        UriList::Local(paths) => Ok(paths),
        UriList::Foreign { .. } | UriList::Empty | UriList::Malformed => Err(()),
    }
}

/// `x-special/gnome-copied-files`: a first line `copy` or `cut`, then a URI
/// list. A cut pastes the same paths; nothing is moved.
pub(crate) fn classify_gnome_copied_files(bytes: &[u8]) -> UriList {
    if bytes.len() > MAX_BYTES {
        return UriList::Malformed;
    }
    let (verb, list) = match bytes.iter().position(|byte| *byte == b'\n') {
        Some(end) => (&bytes[..end], &bytes[end + 1..]),
        None => (bytes, &[][..]),
    };
    match verb.strip_suffix(b"\r").unwrap_or(verb) {
        b"copy" | b"cut" => classify(list),
        _ => UriList::Malformed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gnome_copied_files_is_a_uri_list_after_its_verb_line() {
        let local = UriList::Local(vec![PathBuf::from("/tmp/a b"), PathBuf::from("/tmp/c")]);
        assert_eq!(
            classify_gnome_copied_files(b"copy\nfile:///tmp/a%20b\nfile:///tmp/c"),
            local
        );
        assert_eq!(
            classify_gnome_copied_files(b"cut\r\nfile:///tmp/a%20b\r\nfile:///tmp/c\r\n"),
            local
        );
        assert_eq!(
            classify_gnome_copied_files(b"copy\nsftp://host.invalid/a"),
            UriList::Foreign { local: false }
        );
        assert_eq!(classify_gnome_copied_files(b"copy\n"), UriList::Empty);
        assert_eq!(classify_gnome_copied_files(b"copy"), UriList::Empty);
        for bad in [
            &b"file:///tmp/a\nfile:///tmp/b"[..],
            b"move\nfile:///tmp/a",
            b"\nfile:///tmp/a",
            b"copy\nfile:///tmp/a%GG",
        ] {
            assert_eq!(classify_gnome_copied_files(bad), UriList::Malformed);
        }
    }
}
