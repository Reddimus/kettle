//! Private, disposable text sidecar, bound to the exact session topology.

use crate::session::{MAX_RESTORE_PANES, MAX_RESTORE_WINDOWS, Session};
use kettle_core::restore::RestoreRow;
use serde::de::{self, Deserializer, IgnoredAny, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

pub(crate) const MAX_BYTES: usize = 8 * 1024 * 1024;
// JSON envelope, hashes and nested arrays; row budgets account for JSON escaping.
pub(crate) const TEXT_BUDGET: usize = MAX_BYTES - 64 * 1024;

/// The format every save writes: rows of four fields, the last the row's
/// DECSCA runs.
const VERSION: u8 = 2;
/// The format 6.0 pre-release builds wrote. Its rows hold three fields, or
/// four from builds that already saved DECSCA runs; a row without them
/// restores unprotected.
const VERSION_1: u8 = 1;

#[derive(Default, Clone, Serialize)]
pub(crate) struct PaneContent {
    pub remote: bool,
    pub lines: Vec<RestoreRow>,
}

pub(crate) type TabContent = Vec<PaneContent>;
pub(crate) type WindowContent = Vec<TabContent>;

#[derive(Default, Serialize)]
pub(crate) struct ContentSnapshot {
    version: u8,
    session_hash: [u8; 32],
    pub windows: Vec<WindowContent>,
}

/// A content file as read, in any version this build accepts.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedSnapshot {
    version: u8,
    session_hash: [u8; 32],
    windows: Vec<Vec<Vec<SavedPane>>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedPane {
    remote: bool,
    lines: Vec<SavedRow>,
}

/// One saved row, `[text, wrapped, cells]` or `[text, wrapped, cells,
/// protected]`. Any other length is malformed.
struct SavedRow {
    row: RestoreRow,
    /// Whether the file held the row's DECSCA runs.
    protection: bool,
}

impl<'de> Deserialize<'de> for SavedRow {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct RowVisitor;
        impl<'de> Visitor<'de> for RowVisitor {
            type Value = SavedRow;

            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("a saved row of 3 or 4 fields")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<SavedRow, A::Error> {
                let text = seq
                    .next_element()?
                    .ok_or_else(|| de::Error::invalid_length(0, &self))?;
                let wrapped = seq
                    .next_element()?
                    .ok_or_else(|| de::Error::invalid_length(1, &self))?;
                let cells = seq
                    .next_element()?
                    .ok_or_else(|| de::Error::invalid_length(2, &self))?;
                let protected: Option<Vec<(usize, usize)>> = seq.next_element()?;
                if seq.next_element::<IgnoredAny>()?.is_some() {
                    return Err(de::Error::invalid_length(5, &self));
                }
                Ok(SavedRow {
                    protection: protected.is_some(),
                    row: (text, wrapped, cells, protected.unwrap_or_default()),
                })
            }
        }
        deserializer.deserialize_seq(RowVisitor)
    }
}

impl SavedSnapshot {
    /// The snapshot in this build's form. A version 2 row must hold its
    /// DECSCA runs. [`ContentSnapshot::validate`] checks the rows afterwards.
    fn upgrade(self) -> io::Result<ContentSnapshot> {
        let legacy = match self.version {
            VERSION_1 => true,
            VERSION => false,
            _ => return Err(invalid("unknown content snapshot version")),
        };
        let mut windows = Vec::with_capacity(self.windows.len());
        for window in self.windows {
            let mut tabs = Vec::with_capacity(window.len());
            for tab in window {
                let mut panes = Vec::with_capacity(tab.len());
                for pane in tab {
                    let mut lines = Vec::with_capacity(pane.lines.len());
                    for saved in pane.lines {
                        if !legacy && !saved.protection {
                            return Err(invalid("content row without protected runs"));
                        }
                        lines.push(saved.row);
                    }
                    panes.push(PaneContent {
                        remote: pane.remote,
                        lines,
                    });
                }
                tabs.push(panes);
            }
            windows.push(tabs);
        }
        Ok(ContentSnapshot {
            version: VERSION,
            session_hash: self.session_hash,
            windows,
        })
    }
}

/// Everything a content snapshot depends on, read without walking any grid.
///
/// Two saves with equal keys would write the same rows, so the second keeps
/// the file instead (`ContentJob::Keep`). The key is read before the grids
/// are, so output that lands while a snapshot is taken can only make the next
/// key differ, never hide in this one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ContentKey {
    binding: ContentBinding,
    /// Per saved window, in save order: its sequence number and its panes in
    /// snapshot order.
    windows: Vec<(u64, Vec<PaneContentKey>)>,
}

/// What ties a content file to its session, and what the user chose to save.
/// When this changes, the file on disk no longer matches what restore would
/// accept or what the settings allow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ContentBinding {
    session_hash: [u8; 32],
    lines: usize,
    remote: bool,
}

/// What one pane's saved rows depend on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PaneContentKey {
    pub id: u64,
    /// `Terminal::output_generation`: every PTY read and local output.
    pub output: u64,
    /// `Terminal::geometry_generation`: every resize and reflow.
    pub geometry: u64,
    /// Whether the pane saves as remote, which with remote saving off
    /// empties its rows.
    pub remote: bool,
    /// `Pane::remote_output_end`: where a remote session that has ended left
    /// off, which keeps its rows out.
    pub remote_end: Option<u64>,
}

impl ContentKey {
    pub(crate) fn new(
        session_hash: [u8; 32],
        lines: usize,
        remote: bool,
        windows: Vec<(u64, Vec<PaneContentKey>)>,
    ) -> Self {
        Self {
            binding: ContentBinding {
                session_hash,
                lines,
                remote,
            },
            windows,
        }
    }

    pub(crate) fn binding(&self) -> ContentBinding {
        self.binding
    }
}

pub(crate) fn session_hash(session: &Session) -> [u8; 32] {
    struct HashWriter(Sha256);
    impl io::Write for HashWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.update(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    // Live argv can be large; hash the layout without allocating another copy.
    let mut writer = HashWriter(Sha256::new());
    serde_json::to_writer(&mut writer, session).expect("session serializes");
    writer.0.finalize().into()
}

pub(crate) fn path(session_path: &Path) -> PathBuf {
    session_path.with_extension("content")
}

impl ContentSnapshot {
    #[cfg(test)]
    pub fn new(session: &Session, windows: Vec<WindowContent>) -> Self {
        Self::bound(session_hash(session), windows)
    }

    /// A snapshot for the session whose [`session_hash`] is `session_hash`.
    pub(crate) fn bound(session_hash: [u8; 32], windows: Vec<WindowContent>) -> Self {
        Self {
            version: VERSION,
            session_hash,
            windows,
        }
    }

    fn validate(&self, session: &Session) -> io::Result<()> {
        let windows = session.validated_restore_windows().map_err(invalid)?;
        if self.version != VERSION
            || self.session_hash != session_hash(session)
            || self.windows.len() != windows.len()
            || self.windows.len() > MAX_RESTORE_WINDOWS
        {
            return Err(invalid("content snapshot does not match session"));
        }
        let mut panes = 0;
        for (content, window) in self.windows.iter().zip(windows) {
            if content.len() != window.tabs.len() {
                return Err(invalid("content tab count"));
            }
            for (content, tab) in content.iter().zip(window.tabs) {
                if Some(content.len()) != tab.root.bounded_leaf_count(MAX_RESTORE_PANES) {
                    return Err(invalid("content pane count"));
                }
                panes += content.len();
                if panes > MAX_RESTORE_PANES {
                    return Err(invalid("content pane cap"));
                }
                for pane in content {
                    let lines = &pane.lines;
                    if lines.len() > kettle_core::restore::MAX_RESTORE_LINES
                        || !lines.iter().all(kettle_core::restore::valid_row)
                    {
                        return Err(invalid("invalid content row"));
                    }
                }
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn save(&self, session_path: &Path) -> io::Result<()> {
        self.save_if_changed(session_path, &mut None).map(|_| ())
    }

    /// Write this snapshot beside `session_path`, unless the file there is
    /// still the one `written` records and holds exactly these bytes. Returns
    /// whether it wrote. `written` then records this write, or nothing after
    /// a failure.
    pub(crate) fn save_if_changed(
        &self,
        session_path: &Path,
        written: &mut Option<WrittenContent>,
    ) -> io::Result<bool> {
        let destination = path(session_path);
        let bytes = serde_json::to_vec(self).map_err(invalid)?;
        if bytes.len() > MAX_BYTES {
            *written = None;
            return Err(invalid("content snapshot exceeds 8 MiB"));
        }
        let digest: [u8; 32] = Sha256::digest(&bytes).into();
        if written
            .as_ref()
            .is_some_and(|known| known.digest == digest && known.still_at(&destination))
        {
            return Ok(false);
        }
        *written = None;
        if let Some(parent) = destination.parent() {
            kettle_state::create_private_dirs(parent)?;
        }
        kettle_state::atomic_replace(
            &destination,
            &bytes,
            kettle_state::AtomicWriteOptions::PRIVATE,
        )?;
        // A file that cannot be identified is only rewritten next time.
        *written = WrittenContent::of(&destination, digest).ok();
        Ok(true)
    }
}

/// The content file this writer wrote last, and a digest of what it wrote.
///
/// The file is held open, as `SnapshotIdentity` holds `session.json`, so a
/// deleted or replaced file is told apart from the one written even when the
/// path names a new file with the same size and time.
pub(crate) struct WrittenContent {
    identity: crate::session::SnapshotIdentity,
    digest: [u8; 32],
}

impl WrittenContent {
    fn of(destination: &Path, digest: [u8; 32]) -> io::Result<Self> {
        let file = kettle_state::open_trusted_file_read(destination)?;
        Ok(Self {
            identity: crate::session::SnapshotIdentity::of(&file)?,
            digest,
        })
    }

    /// Whether `destination` still names this file, unchanged.
    pub(crate) fn still_at(&self, destination: &Path) -> bool {
        self.identity.matches(destination).unwrap_or(false)
    }
}

/// Whether the content file beside `session_path` is still the one `written`
/// records: what a `Keep` relies on.
pub(crate) fn kept(session_path: &Path, written: Option<&WrittenContent>) -> bool {
    written.is_some_and(|known| known.still_at(&path(session_path)))
}

fn invalid(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

pub(crate) fn load(session_path: &Path, session: &Session) -> Option<ContentSnapshot> {
    match load_result(session_path, session) {
        Ok(snapshot) => Some(snapshot),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => {
            // Do not log parser errors: a serde error can contain private text.
            log::warn!(
                "ignoring invalid session content snapshot ({:?})",
                error.kind()
            );
            None
        }
    }
}

fn load_result(session_path: &Path, session: &Session) -> io::Result<ContentSnapshot> {
    let file = kettle_state::open_existing_private_file(&path(session_path))?;
    if file.metadata()?.len() > MAX_BYTES as u64 {
        return Err(invalid("content file too large"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_BYTES {
        return Err(invalid("content file grew beyond cap"));
    }
    decode(&bytes, session)
}

/// Parse a content file of at most [`MAX_BYTES`] in any version this build
/// reads, and validate it for `session`.
fn decode(bytes: &[u8], session: &Session) -> io::Result<ContentSnapshot> {
    let saved: SavedSnapshot =
        serde_json::from_slice(bytes).map_err(|_| invalid("corrupt content file"))?;
    let snapshot = saved.upgrade()?;
    snapshot.validate(session)?;
    Ok(snapshot)
}

pub(crate) fn remove(session_path: &Path) {
    let destination = path(session_path);
    let result = kettle_state::open_existing_private_file(&destination)
        .and_then(|file| kettle_state::remove_open_private_file(file, &destination));
    if let Err(error) = result
        && error.kind() != io::ErrorKind::NotFound
    {
        log::warn!(
            "could not remove session content snapshot ({:?})",
            error.kind()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{SNode, STab};
    use serde_json::json;

    fn session() -> Session {
        Session {
            tabs: vec![STab {
                root: SNode::Leaf {
                    cwd: None,
                    cmd: vec![],
                    group: None,
                    manual_group: false,
                    departed_window_group: None,
                    window_group: None,
                },
                focus: 0,
                title_override: None,
                zoomed: false,
            }],
            ..Session::default()
        }
    }

    #[test]
    fn saved_group_keys_preserve_the_content_binding() {
        for key in ["departed_window_group", "window_group"] {
            let saved = concat!(
                r#"{"tabs":[{"root":{"Leaf":{"cwd":null,"cmd":[],"group":"Window group 3","#,
                r#""KEY":{"number":3,"owner":1}}},"focus":0,"title_override":null,"zoomed":false}],"#,
                r#""active":0,"theme":null,"windows":[]}"#
            ).replace("KEY", key);
            let session = serde_json::from_str(&saved).unwrap();
            assert_eq!(
                session_hash(&session),
                <[u8; 32]>::from(Sha256::digest(saved))
            );
        }
    }

    #[test]
    fn private_content_round_trip_and_remove() {
        let dir = crate::test_tempdir();
        let path = dir.path().join("session.json");
        let session = session();
        let snapshot = ContentSnapshot::new(
            &session,
            vec![vec![vec![PaneContent {
                remote: false,
                lines: vec![(
                    "\x1b[1;31m世界 e\u{301}\x1b[0m".into(),
                    false,
                    vec![(10, true), (13, true), (14, false), (17, true)],
                    vec![(0, 2), (3, 4)],
                )],
            }]]],
        );
        snapshot.save(&path).unwrap();
        let loaded = load(&path, &session).unwrap();
        assert_eq!(
            loaded.windows[0][0][0].lines,
            snapshot.windows[0][0][0].lines
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(super::path(&path))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        remove(&path);
        assert!(!super::path(&path).exists());
    }

    #[test]
    fn corrupt_oversized_hostile_and_mismatched_content_are_ignored() {
        let dir = crate::test_tempdir();
        let path = dir.path().join("session.json");
        let session = session();
        for bytes in [b"{bad json".to_vec(), vec![b' '; MAX_BYTES + 1]] {
            kettle_state::atomic_replace(
                &super::path(&path),
                &bytes,
                kettle_state::AtomicWriteOptions::PRIVATE,
            )
            .unwrap();
            assert!(load(&path, &session).is_none());
        }
        for line in [
            "\x1b]52;c;evil\x07".into(),
            "x".repeat(kettle_core::restore::MAX_RESTORE_LINE_BYTES + 1),
        ] {
            ContentSnapshot::new(
                &session,
                vec![vec![vec![PaneContent {
                    remote: false,
                    lines: vec![(line, false, vec![], vec![])],
                }]]],
            )
            .save(&path)
            .unwrap();
            assert!(load(&path, &session).is_none());
        }
        // A protected run that reaches past the row's one cell.
        ContentSnapshot::new(
            &session,
            vec![vec![vec![PaneContent {
                remote: false,
                lines: vec![("safe".into(), false, vec![(4, false)], vec![(0, 2)])],
            }]]],
        )
        .save(&path)
        .unwrap();
        assert!(load(&path, &session).is_none());
        ContentSnapshot::new(
            &session,
            vec![vec![vec![PaneContent {
                remote: false,
                lines: vec![("safe".into(), false, vec![], vec![])],
            }]]],
        )
        .save(&path)
        .unwrap();
        let mut different = session;
        different.active = 1;
        assert!(load(&path, &different).is_none());
    }

    #[test]
    fn total_serialized_byte_cap_is_enforced() {
        let dir = crate::test_tempdir();
        let path = dir.path().join("session.json");
        let snapshot = ContentSnapshot::new(
            &session(),
            vec![vec![vec![PaneContent {
                remote: false,
                lines: vec![("x".repeat(MAX_BYTES), false, vec![], vec![])],
            }]]],
        );
        assert!(snapshot.save(&path).is_err());
        assert!(!super::path(&path).exists());
    }

    fn write_private(path: &Path, bytes: &[u8]) {
        kettle_state::atomic_replace(path, bytes, kettle_state::AtomicWriteOptions::PRIVATE)
            .unwrap();
    }

    /// A content file of `version` holding `lines`, raw JSON rows, for
    /// [`session`]'s one pane.
    fn raw_file(version: u8, lines: serde_json::Value) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "version": version,
            "session_hash": session_hash(&session()),
            "windows": [[[{ "remote": false, "lines": lines }]]],
        }))
        .unwrap()
    }

    /// 6.0 pre-release builds wrote version 1, its rows three fields until
    /// DECSCA runs became the fourth. Both restore, a row without runs unprotected, and
    /// the next save writes version 2.
    #[test]
    fn version_1_rows_restore_with_or_without_protected_runs() {
        let dir = crate::test_tempdir();
        let path = dir.path().join("session.json");
        let session = session();
        let text = "\x1b[0;1mab\x1b[0m";
        let cells = vec![(7, false), (8, false)];
        for (lines, protected) in [
            (json!([[text, true, cells]]), vec![]),
            (json!([[text, true, cells, [[1, 2]]]]), vec![(1, 2)]),
        ] {
            write_private(&super::path(&path), &raw_file(1, lines));
            let loaded = load(&path, &session).expect("a version 1 file restores");
            assert_eq!(
                loaded.windows[0][0][0].lines,
                [(text.to_string(), true, cells.clone(), protected)]
            );
            loaded.save(&path).unwrap();
            let saved: serde_json::Value =
                serde_json::from_slice(&std::fs::read(super::path(&path)).unwrap()).unwrap();
            assert_eq!(saved["version"], 2);
            assert_eq!(
                saved["windows"][0][0][0]["lines"][0]
                    .as_array()
                    .unwrap()
                    .len(),
                4
            );
            assert!(load(&path, &session).is_some());
        }
    }

    /// Only the versions this build reads load. A version 2 row holds its
    /// protected runs, a row of any other length is malformed, and version 1
    /// rows get every check version 2 rows do.
    #[test]
    fn unknown_versions_and_malformed_rows_are_ignored() {
        let session = session();
        let three = json!(["ab", false, [[1, false], [2, false]]]);
        let four = json!(["ab", false, [[1, false], [2, false]], [[0, 2]]]);
        assert!(decode(&raw_file(1, json!([three, four])), &session).is_ok());
        assert!(decode(&raw_file(2, json!([four])), &session).is_ok());
        for bytes in [
            raw_file(0, json!([four])),
            raw_file(3, json!([four])),
            raw_file(u8::MAX, json!([three])),
            raw_file(2, json!([three])),
            raw_file(2, json!([four, three])),
            raw_file(1, json!([["ab", false]])),
            raw_file(1, json!([["ab", false, [[1, false]], [], []]])),
            raw_file(2, json!([["ab", false, [], [], "extra"]])),
            raw_file(1, json!([{ "text": "ab" }])),
            raw_file(1, json!(["ab"])),
            raw_file(1, json!([[1, false, []]])),
            raw_file(1, json!([["ab", false, [], [[0, "1"]]]])),
            raw_file(1, json!([["\x1b]52;c;evil\x07", false, []]])),
            raw_file(1, json!([["ab", false, [[1, false], [3, false]]]])),
            raw_file(1, json!([["a\u{e9}", false, [[2, false]]]])),
            raw_file(1, json!([["ab", false, [[1, false]], [[0, 2]]]])),
            raw_file(
                1,
                json!([["ab", false, [[1, false], [2, false]], [[1, 1]]]]),
            ),
        ] {
            assert!(decode(&bytes, &session).is_err());
        }
        let rows = vec![json!(["", false, []]); kettle_core::restore::MAX_RESTORE_LINES];
        assert!(decode(&raw_file(1, json!(rows)), &session).is_ok());
        let mut rows = rows;
        rows.push(json!(["", false, []]));
        assert!(decode(&raw_file(1, json!(rows)), &session).is_err());
    }

    /// The 8 MiB cap holds for a version 1 file as for any other.
    #[test]
    fn version_1_files_keep_the_byte_cap() {
        let dir = crate::test_tempdir();
        let path = dir.path().join("session.json");
        let session = session();
        let mut bytes = raw_file(1, json!([["ab", false, [[1, false], [2, false]]]]));
        bytes.resize(MAX_BYTES, b' ');
        write_private(&super::path(&path), &bytes);
        assert!(load(&path, &session).is_some());
        bytes.push(b' ');
        write_private(&super::path(&path), &bytes);
        assert!(load(&path, &session).is_none());
    }

    /// `testdata/session-restore`: a layout Kettle 5.9.0 saved, the output a
    /// 6.0 preview saved for it in version 1 with three-field rows, and what
    /// this build saves for it.
    const SESSION_5_9_0: &[u8] = include_bytes!("../testdata/session-restore/session-5.9.0.json");
    const CONTENT_V1: &[u8] = include_bytes!("../testdata/session-restore/session-v1.content");
    const CONTENT_V2: &[u8] = include_bytes!("../testdata/session-restore/session-v2.content");

    /// What each of the fixture layout's six panes showed, in order.
    const PANE_OUTPUT: [&str; 6] = [
        "\x1b[1;31mred bold\x1b[0m plain \x1b[38;2;10;20;30;48;5;229mtrue\x1b[0m\r\n\u{4e16}\u{754c} e\u{301} cafe\u{301}\r\nThe quick brown fox jumps over the lazy dog, twice over: the quick brown fox.\r\n",
        "\x1b[4:3;58;5;196mundercurl\x1b[0m\ttab\tstops\r\n\x1b[7minverse\x1b[0m \x1b[9mstrike\x1b[0m \x1b[2;3mdim italic\x1b[0m\r\n",
        "line 1\r\nline 2\r\n\r\nline 4 after a blank\r\n\x1b[94mbright blue\x1b[0m \x1b[5mblink\x1b[0m \x1b[53moverline\x1b[0m\r\n",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\u{754c} wide at the margin\r\n",
        "\u{1f44d}\u{1f3fd} family \u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} flag \u{1f1fa}\u{1f1f8}\r\n",
        "$ tail -f build.log\r\nbuild ok\r\n",
    ];
    /// Added to the last pane's output in the version 2 fixture.
    const PROTECTED_OUTPUT: &str = "\x1b[1\"qkept\x1b[0\"q erased\r\n";

    /// The rows this build saves for a 40 by 6 pane that showed `output`.
    fn fixture_rows(output: &str) -> Vec<RestoreRow> {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};
        let mut term = Term::new(
            Config {
                scrolling_history: 1000,
                grapheme_clustering: true,
                ..Config::default()
            },
            &kettle_core::term::TermSize::new(40, 6),
            VoidListener,
        );
        Processor::<StdSyncHandler>::new().advance(&mut term, output.as_bytes());
        kettle_core::restore::snapshot(&term, 1000, &mut TEXT_BUDGET.clone())
    }

    /// Each row's text without its SGR.
    fn plain(rows: &[RestoreRow]) -> Vec<String> {
        let plain = |mut rest: &str| {
            let mut text = String::new();
            while let Some(start) = rest.find('\x1b') {
                text.push_str(&rest[..start]);
                rest = &rest[start + rest[start..].find('m').unwrap() + 1..];
            }
            text + rest
        };
        rows.iter().map(|row| plain(&row.0)).collect()
    }

    fn fixture_session() -> Session {
        serde_json::from_slice(SESSION_5_9_0).unwrap()
    }

    /// The content this build saves for the fixture layout, its version 2
    /// fixture's when `protected`.
    fn fixture_content(protected: bool) -> ContentSnapshot {
        let session = fixture_session();
        let mut outputs = PANE_OUTPUT.map(String::from);
        if protected {
            outputs[5].push_str(PROTECTED_OUTPUT);
        }
        let mut outputs = outputs.iter();
        let windows = session
            .validated_restore_windows()
            .unwrap()
            .iter()
            .map(|window| {
                window
                    .tabs
                    .iter()
                    .map(|tab| {
                        (0..tab.root.bounded_leaf_count(MAX_RESTORE_PANES).unwrap())
                            .map(|_| PaneContent {
                                remote: false,
                                lines: fixture_rows(outputs.next().unwrap()),
                            })
                            .collect()
                    })
                    .collect()
            })
            .collect();
        assert!(outputs.next().is_none());
        ContentSnapshot::new(&session, windows)
    }

    fn pane_rows(snapshot: &ContentSnapshot) -> Vec<&[RestoreRow]> {
        let panes = snapshot.windows.iter().flatten().flatten();
        panes.map(|pane| pane.lines.as_slice()).collect()
    }

    /// The version 1 fixture, saved by the last build that wrote three-field
    /// rows, restores for the 5.9.0 layout as exactly the rows this build
    /// saves for the same output, and replays.
    #[test]
    fn a_version_1_fixture_restores_as_this_build_saves_it() {
        let dir = crate::test_tempdir();
        let path = dir.path().join("session.json");
        let session = fixture_session();
        write_private(&super::path(&path), CONTENT_V1);
        let loaded = load(&path, &session).expect("the version 1 fixture restores");
        let expected = fixture_content(false);
        assert_eq!(pane_rows(&loaded), pane_rows(&expected));
        assert!(pane_rows(&loaded).iter().any(|rows| rows.len() > 1));
        // A pane that replays them shows the same text, then the divider.
        for rows in pane_rows(&loaded) {
            assert!(rows.iter().all(|row| row.3.is_empty()));
            let replayed = kettle_core::restore::replay(rows, "restored", 40, true).unwrap();
            let mut shown = plain(&fixture_rows(&replayed));
            // The cursor's row, then the divider.
            assert_eq!(shown.pop().as_deref(), Some(""));
            assert_eq!(shown.pop().as_deref(), Some("restored"));
            assert_eq!(shown, plain(rows));
        }
    }

    /// The version 2 fixture is byte for byte what this build writes, with
    /// DECSCA runs, and loads back to the same rows.
    #[test]
    fn the_version_2_fixture_is_what_this_build_writes() {
        let content = fixture_content(true);
        let written = serde_json::to_vec(&content).unwrap();
        assert!(
            written == CONTENT_V2,
            "the writer changed: bump VERSION if old builds cannot read it, then run \
             `cargo test -p kettle-ui --lib write_version_2_fixture -- --ignored`"
        );
        let loaded = decode(CONTENT_V2, &fixture_session()).unwrap();
        assert_eq!(pane_rows(&loaded), pane_rows(&content));
        assert!(
            loaded.windows[1][0][1]
                .lines
                .iter()
                .any(|row| !row.3.is_empty())
        );
    }

    #[test]
    #[ignore = "writes testdata/session-restore/session-v2.content"]
    fn write_version_2_fixture() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("testdata/session-restore/session-v2.content");
        std::fs::write(path, serde_json::to_vec(&fixture_content(true)).unwrap()).unwrap();
    }

    /// Damaged fixtures fail closed: no panic, and whatever still loads
    /// passed validation and replays.
    #[test]
    fn damaged_content_files_fail_closed() {
        let session = fixture_session();
        let mut state = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut loaded = 0;
        for fixture in [CONTENT_V1, CONTENT_V2] {
            for _ in 0..2_000 {
                let mut bytes = fixture.to_vec();
                for _ in 0..=next() % 3 {
                    if bytes.is_empty() {
                        break;
                    }
                    let at = (next() % bytes.len() as u64) as usize;
                    match next() % 4 {
                        0 => bytes[at] = next() as u8,
                        1 => bytes[at] = b"0123456789[],\"-e"[(next() % 16) as usize],
                        2 => {
                            bytes.remove(at);
                        }
                        _ => bytes.truncate(at),
                    }
                }
                if let Ok(snapshot) = decode(&bytes, &session) {
                    loaded += 1;
                    for rows in pane_rows(&snapshot) {
                        if !rows.is_empty() {
                            kettle_core::restore::replay(rows, "restored", 40, true).unwrap();
                        }
                    }
                }
            }
        }
        assert!(loaded > 0, "no damaged file reached validation");
    }

    /// With remote saving off, a remote session's output stays out of the
    /// saved file after the pane narrows or widens. The boundary counted
    /// rows, and a width change rewraps rows, so narrowing moved it into the
    /// middle of the remote output and saved the rest as local. Local output
    /// written after the session ended still saves.
    #[cfg(unix)]
    #[test]
    fn remote_output_stays_unsaved_through_width_changes() {
        use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};
        use std::sync::Arc;
        let cfg = kettle_config::Config {
            restore_scrollback_remote: false,
            restore_scrollback_lines: 1000,
            ..Default::default()
        };
        let saved_text = |mux: &crate::mux::Mux| {
            let content = mux.snapshot_content(&cfg, &mut TEXT_BUDGET.clone());
            let session = mux.snapshot();
            let dir = crate::test_tempdir();
            let path = dir.path().join("session.json");
            ContentSnapshot::new(&session, vec![content])
                .save(&path)
                .unwrap();
            let loaded = load(&path, &session).unwrap();
            let pane = &loaded.windows[0][0][0];
            assert!(!pane.remote);
            pane.lines
                .iter()
                .map(|row| row.0.as_str())
                .collect::<String>()
        };
        for (local, sizes) in [
            (false, &[(10, 4)][..]),
            (true, &[(10, 4)][..]),
            (true, &[(13, 4), (80, 4), (25, 7), (40, 3)][..]),
        ] {
            let mut mux = crate::mux::Mux::new();
            mux.new_tab_with(
                &cfg,
                40,
                4,
                8,
                16,
                Arc::new(|| {}),
                &["/bin/cat".into()],
                None,
            )
            .unwrap();
            let id = mux.active_focus().unwrap();
            let line = "REMOTE_SECRET_ABCDEFGHIJKLMNOPQRSTUVWXYZ\r\n";
            {
                let pane = mux.panes.get_mut(&id).unwrap();
                Processor::<StdSyncHandler>::new().advance(
                    &mut *pane.term.term.lock().unwrap(),
                    line.repeat(3).as_bytes(),
                );
                pane.note_remote_output_ended();
                if local {
                    // Enough to scroll every row the session left on screen.
                    let mut output = String::new();
                    for n in 0..8 {
                        output.push_str(&format!("local {n} {}\r\n", "x".repeat(n * 6)));
                    }
                    Processor::<StdSyncHandler>::new()
                        .advance(&mut *pane.term.term.lock().unwrap(), output.as_bytes());
                }
            }
            let before = saved_text(&mux);
            assert!(!before.contains("REMOTE_SEC"), "{before:?}");
            for &(columns, rows) in sizes {
                let pane = mux.panes.get_mut(&id).unwrap();
                pane.term.resize(columns, rows, 8, 16).unwrap();
                let after = saved_text(&mux);
                assert!(
                    !after.contains("REMOTE_SEC") && !after.contains("RET_"),
                    "{columns}x{rows}: {after:?}"
                );
                if local {
                    // Line 0 went to the row the cursor was on when the
                    // session ended, which stays out with it.
                    for n in 1..8 {
                        let label = format!("local {n} ");
                        assert!(after.contains(&label), "{columns}x{rows}: {after:?}");
                    }
                }
            }
        }
    }
}
