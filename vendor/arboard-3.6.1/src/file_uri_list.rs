//! `text/uri-list` as a list of local files.
//!
//! One rule serves a drop and a clipboard paste:
//!
//! - **Malformed** refuses the whole list: not UTF-8, over [`MAX_BYTES`], an
//!   entry over 16 KiB or holding a space, control character or backslash,
//!   an entry that is not a URI, or a local `file:` URI that is not exactly
//!   one absolute path (a bad escape, an encoded `/` or NUL, a `..` segment,
//!   a query, a fragment, user information, a port), or more than 32 local
//!   files.
//! - **Foreign** is a well-formed list in which some entry is not a local
//!   file: another scheme (`https:`, `sftp:`, `trash:`) or a `file:` URI on
//!   another host. Kettle types no path from it. A drop refuses it; a paste
//!   uses the clipboard's text instead.
//! - **Local** is a list of nothing but local files, the only kind that
//!   becomes paths.
use std::path::PathBuf;

use crate::common::FILE_URI_LIST_MAX_BYTES as MAX_BYTES;
const MAX_PATHS: usize = 32;
const MAX_URI_BYTES: usize = 16 * 1024;

/// The classification of a Linux clipboard or drop URI list.
#[derive(Debug, PartialEq, Eq)]
pub enum FileUriList {
	/// Only local absolute file paths, in list order.
	Local(Vec<PathBuf>),
	/// `local` says whether some entry did name a local file.
	Foreign { local: bool },
	/// No entry: only comments and blank lines.
	Empty,
	/// A malformed list or a list over a size limit.
	Malformed,
}

/// Classify a `text/uri-list` payload without converting foreign URIs to paths.
pub fn classify_file_uri_list(bytes: &[u8]) -> FileUriList {
	if bytes.len() > MAX_BYTES {
		return FileUriList::Malformed;
	}
	let Ok(body) = std::str::from_utf8(bytes) else {
		return FileUriList::Malformed;
	};
	let mut paths = Vec::new();
	let (mut foreign, mut local, mut too_many) = (false, false, false);
	for line in body.lines().filter(|line| !line.is_empty() && !line.starts_with('#')) {
		match entry(line) {
			Err(()) => return FileUriList::Malformed,
			Ok(None) => foreign = true,
			Ok(Some(path)) => {
				local = true;
				if paths.len() == MAX_PATHS {
					too_many = true;
				} else {
					paths.push(path);
				}
			}
		}
	}
	if foreign {
		FileUriList::Foreign { local }
	} else if too_many {
		FileUriList::Malformed
	} else if paths.is_empty() {
		FileUriList::Empty
	} else {
		FileUriList::Local(paths)
	}
}

/// One entry: a local file's path, `None` for a well-formed URI that is not
/// a local file, or an error for a malformed one.
fn entry(line: &str) -> Result<Option<PathBuf>, ()> {
	if line.len() > MAX_URI_BYTES || line.bytes().any(|b| b <= b' ' || b == 127 || b == b'\\') {
		return Err(());
	}
	let (scheme, rest) = line.split_once(':').ok_or(())?;
	let mut letters = scheme.bytes();
	if !letters.next().is_some_and(|b| b.is_ascii_alphabetic())
		|| !letters.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
		|| rest.is_empty()
	{
		return Err(());
	}
	if !scheme.eq_ignore_ascii_case("file") {
		return url::Url::parse(line).map(|_| None).map_err(|_| ());
	}
	let (host, path) = rest.strip_prefix("//").ok_or(())?.split_once('/').ok_or(())?;
	if path.starts_with('/') || path.contains(['?', '#']) || host.contains(['@', ':']) {
		return Err(());
	}
	if !(host.is_empty() || host.eq_ignore_ascii_case("localhost")) {
		return url::Url::parse(line).map(|_| None).map_err(|_| ());
	}
	// Validate before Url can normalize dot segments or separators.
	let mut decoded = Vec::with_capacity(path.len());
	let mut bytes = path.bytes();
	while let Some(byte) = bytes.next() {
		let byte = if byte == b'%' {
			let hi = (bytes.next().ok_or(())? as char).to_digit(16).ok_or(())?;
			let lo = (bytes.next().ok_or(())? as char).to_digit(16).ok_or(())?;
			let decoded = (hi * 16 + lo) as u8;
			if decoded == b'/' {
				return Err(());
			}
			decoded
		} else {
			byte
		};
		if byte == 0 {
			return Err(());
		}
		decoded.push(byte);
	}
	if decoded.split(|b| *b == b'/').any(|part| part == b"..") {
		return Err(());
	}
	let uri = url::Url::parse(line).map_err(|_| ())?;
	uri.to_file_path().map(Some).map_err(|_| ())
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::os::unix::ffi::OsStringExt;

	fn parse(bytes: &[u8]) -> Result<Vec<PathBuf>, ()> {
		match classify_file_uri_list(bytes) {
			FileUriList::Local(paths) => Ok(paths),
			_ => Err(()),
		}
	}

	#[test]
	fn local_uri_lists_preserve_names_and_ignore_comments() {
		assert_eq!(
			parse(b"# Files\r\nfile:///tmp/a%20b.png\r\nfile://localhost/tmp/%23%25.svg\r\n")
				.unwrap(),
			[PathBuf::from("/tmp/a b.png"), PathBuf::from("/tmp/#%.svg")]
		);
		assert_eq!(
			parse(b"file:///tmp/%FF%0A%5Cz").unwrap(),
			[PathBuf::from(std::ffi::OsString::from_vec(b"/tmp/\xff\n\\z".to_vec()))]
		);
	}

	#[test]
	fn one_bad_uri_refuses_the_whole_drop() {
		for bad in [
			"https://example.invalid/a",
			"file://remote.invalid/a",
			"file://user@localhost/a",
			"file://localhost:123/a",
			"file:///a%00b",
			"file:///a%GG",
			"file:///a%0",
			"file:///a?query",
			"file:///a#fragment",
			"file:////host/a",
			"file:///a/../b",
			"file:///a/%2e%2e/b",
			"file:///a%2Fb",
			"file:///a\\b",
			"file:///a b",
			" file:///a",
		] {
			let bytes = format!("file:///tmp/good\n{bad}\n");
			assert!(parse(bytes.as_bytes()).is_err(), "{bad}");
		}
		assert!(parse(b"file:///tmp/\xff").is_err());
		assert!(parse(b"# No files\n\r\n").is_err());
	}

	#[test]
	fn body_path_count_and_uri_sizes_have_exact_bounds() {
		let list = "file:///tmp/a\n".repeat(MAX_PATHS);
		assert_eq!(parse(list.as_bytes()).unwrap().len(), MAX_PATHS);
		assert!(parse((list + "file:///tmp/b\n").as_bytes()).is_err());
		let uri = format!("file:///{}", "a".repeat(MAX_URI_BYTES - "file:///".len()));
		assert!(parse(uri.as_bytes()).is_ok());
		assert!(parse((uri + "a").as_bytes()).is_err());
		let mut body =
			format!("#{}\nfile:///tmp/a", "x".repeat(MAX_BYTES - 1 - 1 - "file:///tmp/a".len()));
		assert_eq!(body.len(), MAX_BYTES);
		assert!(parse(body.as_bytes()).is_ok());
		body.push('\n');
		assert!(parse(body.as_bytes()).is_err());
	}

	#[test]
	fn a_well_formed_list_that_is_not_all_local_files_is_foreign_not_malformed() {
		for (list, local) in [
			("https://example.invalid/a\r\n", false),
			("sftp://host.invalid/srv/a\n", false),
			("trash:///a\n", false),
			("file://remote.invalid/a\n", false),
			("file:///tmp/a\nhttps://example.invalid/b\n", true),
			("smb://server.invalid/share\nfile://localhost/tmp/a\n", true),
		] {
			assert_eq!(
				classify_file_uri_list(list.as_bytes()),
				FileUriList::Foreign { local },
				"{list:?}"
			);
			assert!(parse(list.as_bytes()).is_err(), "a drop refuses {list:?}");
		}
		assert_eq!(classify_file_uri_list(b"# No files\n\r\n"), FileUriList::Empty);
		assert_eq!(
			classify_file_uri_list(b"file:///tmp/a%20b\r\n"),
			FileUriList::Local(vec![PathBuf::from("/tmp/a b")])
		);
	}

	#[test]
	fn a_malformed_entry_refuses_the_list_whatever_else_it_holds() {
		for bad in [
			"not a uri",
			"no-scheme/path",
			"1http://example.invalid/",
			"http:",
			"https://exa mple.invalid/",
			"file:/tmp/a",
			"file:///a%GG",
			"file:///a/../b",
			"file:///a%2Fb",
			"file:///a%00b",
			"file:///a?query",
			"file://user@localhost/a",
			"file://localhost:123/a",
			"file://user@remote.invalid/a",
			"file:////host/a",
		] {
			for list in [
				format!("{bad}\n"),
				format!("file:///tmp/good\n{bad}\n"),
				format!("https://example.invalid/a\n{bad}\n"),
			] {
				assert_eq!(
					classify_file_uri_list(list.as_bytes()),
					FileUriList::Malformed,
					"{list:?}"
				);
			}
		}
		assert_eq!(classify_file_uri_list(b"file:///tmp/\xff"), FileUriList::Malformed);
		let many = "file:///tmp/a\n".repeat(MAX_PATHS + 1);
		assert_eq!(classify_file_uri_list(many.as_bytes()), FileUriList::Malformed);
		assert_eq!(
			classify_file_uri_list((many + "https://example.invalid/\n").as_bytes()),
			FileUriList::Foreign { local: true },
			"links are not counted as files"
		);
		assert_eq!(
			classify_file_uri_list(&vec![b'#'; MAX_BYTES + 1]),
			FileUriList::Malformed,
			"over the byte cap"
		);
	}

	#[test]
	fn percent_encoded_filename_characters_are_preserved() {
		let file_list = [
			"file:///tmp/bar.log",
			"file:///tmp/test%5C.txt",
			"file:///tmp/foo%3F.png",
			"file:///tmp/white%20space.txt",
		];

		let paths = vec![
			PathBuf::from("/tmp/bar.log"),
			PathBuf::from("/tmp/test\\.txt"),
			PathBuf::from("/tmp/foo?.png"),
			PathBuf::from("/tmp/white space.txt"),
		];
		assert_eq!(parse(file_list.join("\n").as_bytes()).unwrap(), paths);
	}

	#[test]
	fn localhost_uri_names_an_absolute_path() {
		assert_eq!(
			parse(b"file://localhost/tmp/report.pdf\r\n").unwrap(),
			[PathBuf::from("/tmp/report.pdf")]
		);
	}

	#[test]
	fn crlf_terminators_are_removed_before_decoding_filename_bytes() {
		let paths = parse(b"file:///tmp/a%20b.png\r\nfile:///tmp/encoded%0D.txt\r\n").unwrap();
		assert_eq!(paths, [PathBuf::from("/tmp/a b.png"), PathBuf::from("/tmp/encoded\r.txt")]);
		assert_eq!(
			parse(b"file:///tmp/a.png\nfile:///tmp/b.png").unwrap(),
			[PathBuf::from("/tmp/a.png"), PathBuf::from("/tmp/b.png")]
		);
	}
}
