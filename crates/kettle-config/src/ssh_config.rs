//! Host aliases from the user's OpenSSH client config, for the SSH launcher.
//!
//! Only literal `Host` aliases that pass an ASCII allowlist are kept. Bounded
//! `Include` directives are followed at file scope, under an unnegated `Host *`
//! or under `Match all`. The launcher reads the file when it opens. Nothing
//! here is persisted or logged beyond a fixed reason.
//!
//! The same module holds the validators that the `ssh-host` config key, the
//! launcher and the spawn path share, so a target is judged by one rule, and
//! the writers the launcher's Save and Remove rows use. Those edit Kettle's
//! own config; nothing here ever writes the OpenSSH file.

use std::ffi::OsString;
use std::io::Read as _;
use std::path::{Path, PathBuf};

/// Most aliases imported across the config and its includes; later ones set `truncated`.
pub const SSH_ALIAS_CAP: usize = 256;
/// Longest alias kept, in bytes.
pub const SSH_ALIAS_MAX_BYTES: usize = 255;
/// Bytes read across the config and its includes. A longer file is parsed up
/// to its last complete line within this prefix and reported as `truncated`.
pub const SSH_CONFIG_MAX_BYTES: u64 = 256 * 1024;
/// Maximum `Include` nesting depth followed from `~/.ssh/config`.
pub const SSH_INCLUDE_MAX_DEPTH: usize = 4;
/// Maximum number of included files opened from `~/.ssh/config`.
pub const SSH_INCLUDE_MAX_FILES: usize = 32;
/// Maximum directory entries inspected across all `Include` glob expansions.
pub const SSH_INCLUDE_MAX_DIR_ENTRIES: usize = 2048;
/// Longest launcher target, in bytes.
pub const SSH_TARGET_MAX_BYTES: usize = 512;
/// Longest `ssh-host` name, in bytes.
pub const SSH_HOST_NAME_MAX_BYTES: usize = 128;

/// How the launcher names the imported file. A fixed string, never the
/// expanded home directory, so a screenshot does not show the user name.
pub const SSH_CONFIG_DISPLAY_PATH: &str = if cfg!(windows) {
    r"~\.ssh\config"
} else {
    "~/.ssh/config"
};

/// The literal aliases found in an `ssh_config(5)` text.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SshAliases {
    /// Distinct aliases in file order. Two spellings that differ only in ASCII
    /// case are one alias, as OpenSSH matches them; the first spelling stays.
    pub aliases: Vec<String>,
    /// More than [`SSH_ALIAS_CAP`] aliases, or more than
    /// [`SSH_CONFIG_MAX_BYTES`] of file, were present.
    pub truncated: bool,
    /// Skipped `Include` patterns and files, including conditional ones.
    pub includes_skipped: usize,
}

/// Why an existing file was not imported. Every variant displays as a fixed
/// phrase: no path, alias or `io::Error` text, so it is safe to log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SshImportSkip {
    /// The trusted reader answered `InvalidInput`: the path could not be
    /// resolved to a regular file. That covers a directory, FIFO or device,
    /// and also a link chain over its limits or with an unusable target.
    NotRegular,
    /// The trusted reader answered `PermissionDenied`: the file or a folder
    /// above it was refused. That covers a file, link or folder that someone
    /// other than the user, root or an administrator can change, a file with
    /// more than one hard link, a path swapped while it was opened, and a
    /// file the user may not read at all.
    InsecurePermissions,
    /// Any other failure, by kind only.
    Io(std::io::ErrorKind),
}

impl std::fmt::Display for SshImportSkip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotRegular => f.write_str("the path could not be resolved to a regular file"),
            Self::InsecurePermissions => f.write_str("the file or a folder above it was refused"),
            Self::Io(kind) => write!(f, "read failed ({kind:?})"),
        }
    }
}

/// Unicode bidirectional formatting and override code points. They are not
/// `char::is_control()` (general category Cf), but they reorder text on
/// screen, so titles and launcher targets must not carry them.
pub fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{202A}'..='\u{202E}'      // LRE RLE PDF LRO RLO
            | '\u{2066}'..='\u{2069}' // LRI RLI FSI PDI
            | '\u{200E}' | '\u{200F}' // LRM RLM
            | '\u{061C}' // ALM
    )
}

/// A destination the launcher may pass to `ssh` after `--`: not empty, at
/// most [`SSH_TARGET_MAX_BYTES`], not starting with `-`, and free of
/// whitespace, control and bidi formatting characters. A target with a space
/// is one argv element that ssh rejects as a hostname anyway.
pub fn is_valid_ssh_target(target: &str) -> bool {
    !target.is_empty()
        && target.len() <= SSH_TARGET_MAX_BYTES
        && !target.starts_with('-')
        && !target
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || is_bidi_format_char(c))
}

/// A launcher label from `ssh-host = NAME=target`: equal to its own trim, 1 to
/// [`SSH_HOST_NAME_MAX_BYTES`] bytes, no `=`, no control or bidi formatting
/// characters. Interior spaces are allowed; names are labels, not arguments.
pub fn is_valid_ssh_host_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= SSH_HOST_NAME_MAX_BYTES
        && name.trim() == name
        && !name.contains('=')
        && !name
            .chars()
            .any(|c| c.is_control() || is_bidi_format_char(c))
}

/// A `Host` token kept as a launcher row: 1 to [`SSH_ALIAS_MAX_BYTES`] bytes
/// of `[A-Za-z0-9._~+:-]`, not starting with `-`. This rejects pattern syntax
/// (`* ? ! ,`), quotes, `%`, `@` (ssh would split off a user, so the alias is
/// unreachable), whitespace, controls and all non-ASCII text.
fn is_literal_alias(token: &str) -> bool {
    (1..=SSH_ALIAS_MAX_BYTES).contains(&token.len())
        && !token.starts_with('-')
        && token.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'+' | b':' | b'-')
        })
}

/// Split a keyword's arguments as OpenSSH's `argv_split` does: whitespace
/// separates, single or double quotes group, a backslash escapes a quote, a
/// backslash or a space, and an unquoted `#` at a token's start ends the line.
/// `None` for unbalanced quotes, which OpenSSH rejects as a line.
fn split_arguments(arguments: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut chars = arguments.chars().peekable();
    loop {
        while chars.next_if(|c| matches!(c, ' ' | '\t')).is_some() {}
        match chars.peek() {
            None | Some('#') => return Some(tokens),
            Some(_) => {}
        }
        let mut token = String::new();
        let mut quote = None;
        while let Some(c) = chars.next() {
            match (quote, c) {
                (None, ' ' | '\t') => break,
                (None, '"' | '\'') => quote = Some(c),
                (Some(open), c) if c == open => quote = None,
                (_, '\\') => match chars.peek().copied() {
                    Some(next @ ('\\' | '"' | '\'' | ' ')) => {
                        chars.next();
                        token.push(next);
                    }
                    _ => token.push('\\'),
                },
                (_, c) => token.push(c),
            }
        }
        if quote.is_some() {
            return None;
        }
        tokens.push(token);
    }
}

enum ParsedDirective {
    Host(String),
    Include(Option<String>),
}

fn parse_directives(text: &str) -> Vec<ParsedDirective> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut items = Vec::new();
    // Each file starts in the caller's unconditional scope. A new Host or
    // Match replaces the previous condition, even if it names no literal alias.
    let mut unconditional = true;
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let line = line.trim_start_matches([' ', '\t']);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let end = line.find([' ', '\t', '=']).unwrap_or(line.len());
        let (keyword, rest) = line.split_at(end);
        let rest = rest.trim_start_matches([' ', '\t']);
        let rest = rest.strip_prefix('=').unwrap_or(rest);
        if keyword.eq_ignore_ascii_case("include") {
            match split_arguments(rest) {
                Some(tokens) if !tokens.is_empty() => {
                    for token in tokens {
                        items.push(ParsedDirective::Include(unconditional.then_some(token)));
                    }
                }
                _ => items.push(ParsedDirective::Include(None)),
            }
            continue;
        }
        if keyword.eq_ignore_ascii_case("match") {
            unconditional = matches!(split_arguments(rest).as_deref(),
                Some([condition]) if condition.eq_ignore_ascii_case("all"));
            continue;
        }
        if !keyword.eq_ignore_ascii_case("host") {
            continue;
        }
        let tokens = split_arguments(rest).unwrap_or_default();
        unconditional = tokens.iter().any(|token| token == "*")
            && !tokens.iter().any(|token| token.starts_with('!'));
        for token in tokens {
            if is_literal_alias(&token) {
                items.push(ParsedDirective::Host(token));
            }
        }
    }
    items
}

fn push_alias(out: &mut SshAliases, token: String) {
    if out
        .aliases
        .iter()
        .any(|seen| seen.eq_ignore_ascii_case(&token))
    {
        return;
    }
    if out.aliases.len() == SSH_ALIAS_CAP {
        out.truncated = true;
        return;
    }
    out.aliases.push(token);
}

/// Collect literal `Host` aliases in one config text without following includes.
pub fn host_aliases(text: &str) -> SshAliases {
    let mut out = SshAliases::default();
    for item in parse_directives(text) {
        match item {
            ParsedDirective::Host(token) => push_alias(&mut out, token),
            ParsedDirective::Include(_) => out.includes_skipped += 1,
        }
    }
    out
}

/// Match one path segment against a simple OpenSSH `*`/`?` glob pattern.
fn glob_segment_matches(pattern: &str, text: &str) -> bool {
    let (p, t) = (pattern.as_bytes(), text.as_bytes());
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (None, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == b'?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star_p = Some(pi);
            pi += 1;
            star_t = ti;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

/// Expand one `Include` pattern per `ssh_config(5)`: `~/` expands against
/// `home_dir`, relative paths resolve against `ssh_dir` (`~/.ssh`), `*`/`?`
/// globs expand lexicographically, and traversal (`..`) or control characters
/// are refused.
fn expand_include_pattern(
    pattern: &str,
    ssh_dir: &Path,
    home_dir: Option<&Path>,
    file_cap: usize,
    dir_entry_budget: &mut usize,
    budget_exhausted: &mut bool,
) -> Option<Vec<PathBuf>> {
    if pattern.is_empty()
        || pattern.len() > SSH_TARGET_MAX_BYTES
        || pattern.chars().any(char::is_control)
    {
        return None;
    }
    let raw_path = if let Some(rest) = pattern
        .strip_prefix("~/")
        .or_else(|| pattern.strip_prefix(r"~\"))
    {
        home_dir?.join(rest)
    } else {
        let p = Path::new(pattern);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            ssh_dir.join(p)
        }
    };
    let mut base = PathBuf::new();
    let mut segments: Vec<String> = Vec::new();
    for comp in raw_path.components() {
        match comp {
            std::path::Component::Prefix(p) => base.push(p.as_os_str()),
            std::path::Component::RootDir => base.push(comp.as_os_str()),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => return None,
            std::path::Component::Normal(s) => segments.push(s.to_str()?.to_string()),
        }
    }
    if segments.is_empty() {
        return None;
    }
    let mut candidates = vec![base];
    for (index, seg) in segments.iter().enumerate() {
        let last = index + 1 == segments.len();
        if !seg.contains(['*', '?']) {
            for candidate in &mut candidates {
                candidate.push(seg);
            }
            if last && pattern.contains(['*', '?']) {
                candidates.retain(|path| path.is_file());
                candidates.truncate(file_cap);
            }
            continue;
        }
        let mut next = Vec::new();
        'directories: for dir in candidates {
            if *dir_entry_budget == 0 {
                *budget_exhausted = true;
                break;
            }
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut matched = Vec::new();
            for entry in entries {
                if *dir_entry_budget == 0 {
                    *budget_exhausted = true;
                    break;
                }
                *dir_entry_budget -= 1;
                let Ok(entry) = entry else {
                    continue;
                };
                let Ok(name) = entry.file_name().into_string() else {
                    continue;
                };
                // OpenSSH globs skip dotfiles unless the pattern starts with `.`.
                if (!name.starts_with('.') || seg.starts_with('.'))
                    && glob_segment_matches(seg, &name)
                {
                    matched.push(name);
                }
            }
            matched.sort_unstable();
            for name in matched {
                let path = dir.join(name);
                if last && path.is_dir() {
                    continue;
                }
                next.push(path);
                if last && next.len() >= file_cap {
                    break 'directories;
                }
            }
        }
        candidates = next;
        if candidates.is_empty() {
            break;
        }
    }
    Some(candidates)
}

/// `~/.ssh/config` from the environment: `HOME` on Unix and `USERPROFILE` on
/// Windows, the file Win32-OpenSSH reads. A `HOME` exported by Git Bash or
/// MSYS is ignored on Windows, as `Config::default_path_from` ignores it.
/// Empty or non-absolute values give `None`. `windows` is a parameter, and
/// absoluteness is judged by that platform's rule rather than the host's, so
/// both branches are tested on every runner.
pub fn ssh_config_path_from(
    lookup: impl Fn(&str) -> Option<OsString>,
    windows: bool,
) -> Option<PathBuf> {
    let home = lookup(if windows { "USERPROFILE" } else { "HOME" })?;
    let bytes = home.as_encoded_bytes();
    let absolute = if windows {
        let drive = bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'\\' | b'/');
        drive || bytes.starts_with(br"\\")
    } else {
        bytes.starts_with(b"/")
    };
    absolute.then(|| PathBuf::from(home).join(".ssh").join("config"))
}

/// The current user's `~/.ssh/config` path, from the process environment.
pub fn user_ssh_config_path() -> Option<PathBuf> {
    ssh_config_path_from(|key| std::env::var_os(key), cfg!(windows))
}

/// Read and parse the aliases in the file at `path`.
///
/// The open goes through `kettle_state::open_trusted_file_read_following_leaf`,
/// the reader the main config uses: it follows a dotfile-manager symlink only
/// through trusted folders, never blocks on a FIFO, and refuses a file others
/// can change (DACLs on Windows, mode and ACLs on Unix) or one with several
/// hard links. That is stricter than OpenSSH, and fails closed.
///
/// A missing file, or a dangling link to one, is `Ok` with no aliases: not
/// having the file is the normal case. At most [`SSH_CONFIG_MAX_BYTES`] are
/// read; a longer file is parsed up to its last complete line in that prefix.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum SshVisitedKey {
    #[cfg(unix)]
    FileId(u64, u64),
    Path(String),
}

fn ssh_visited_key(file: &std::fs::File, resolved: &Path) -> SshVisitedKey {
    #[cfg(unix)]
    if let Ok(meta) = file.metadata() {
        use std::os::unix::fs::MetadataExt as _;
        return SshVisitedKey::FileId(meta.dev(), meta.ino());
    }
    let _ = file;
    #[cfg(windows)]
    {
        SshVisitedKey::Path(resolved.to_string_lossy().to_ascii_lowercase())
    }
    #[cfg(not(windows))]
    {
        SshVisitedKey::Path(resolved.to_string_lossy().into_owned())
    }
}

pub fn read_host_aliases(path: &Path) -> Result<SshAliases, SshImportSkip> {
    let mut out = SshAliases::default();
    let mut visited: std::collections::HashSet<SshVisitedKey> = std::collections::HashSet::new();
    let mut budget_bytes = SSH_CONFIG_MAX_BYTES;
    let mut files_opened = 0usize;
    let mut dir_entry_budget = SSH_INCLUDE_MAX_DIR_ENTRIES;
    let ssh_dir = path.parent().unwrap_or_else(|| Path::new(""));
    let home_dir = ssh_dir
        .file_name()
        .filter(|name| name.eq_ignore_ascii_case(".ssh"))
        .and_then(|_| ssh_dir.parent());
    read_host_aliases_recursive(
        path,
        ssh_dir,
        home_dir,
        0,
        &mut visited,
        &mut budget_bytes,
        &mut files_opened,
        &mut dir_entry_budget,
        &mut out,
    )?;
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn read_host_aliases_recursive(
    path: &Path,
    ssh_dir: &Path,
    home_dir: Option<&Path>,
    depth: usize,
    visited: &mut std::collections::HashSet<SshVisitedKey>,
    budget_bytes: &mut u64,
    files_opened: &mut usize,
    dir_entry_budget: &mut usize,
    out: &mut SshAliases,
) -> Result<(), SshImportSkip> {
    use std::io::ErrorKind;

    let (file, resolved) = match kettle_state::open_trusted_file_read_following_leaf(path) {
        Ok(opened) => opened,
        Err(error) => {
            return match error.kind() {
                ErrorKind::NotFound => Ok(()),
                ErrorKind::InvalidInput => Err(SshImportSkip::NotRegular),
                ErrorKind::PermissionDenied => Err(SshImportSkip::InsecurePermissions),
                kind => Err(SshImportSkip::Io(kind)),
            };
        }
    };
    if !visited.insert(ssh_visited_key(&file, &resolved)) {
        return Ok(());
    }
    if *budget_bytes == 0 {
        out.truncated = true;
        return Ok(());
    }
    let limit = *budget_bytes;
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| SshImportSkip::Io(error.kind()))?;
    let cut = bytes.len() as u64 > limit;
    if cut {
        bytes.truncate(limit as usize);
        // The last line may have been cut mid-token; drop it.
        let complete = bytes.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
        bytes.truncate(complete);
        *budget_bytes = 0;
        out.truncated = true;
    } else {
        *budget_bytes = budget_bytes.saturating_sub(bytes.len() as u64);
    }
    for item in parse_directives(&String::from_utf8_lossy(&bytes)) {
        match item {
            ParsedDirective::Host(token) => push_alias(out, token),
            ParsedDirective::Include(None) => out.includes_skipped += 1,
            ParsedDirective::Include(Some(pattern)) => {
                if depth >= SSH_INCLUDE_MAX_DEPTH || *files_opened >= SSH_INCLUDE_MAX_FILES {
                    out.includes_skipped += 1;
                    continue;
                }
                let mut budget_exhausted = false;
                let Some(targets) = expand_include_pattern(
                    &pattern,
                    ssh_dir,
                    home_dir,
                    SSH_INCLUDE_MAX_FILES.saturating_sub(*files_opened) + 1,
                    dir_entry_budget,
                    &mut budget_exhausted,
                ) else {
                    out.includes_skipped += 1;
                    continue;
                };
                if budget_exhausted {
                    out.includes_skipped += 1;
                }
                for target in targets {
                    if *files_opened >= SSH_INCLUDE_MAX_FILES {
                        out.includes_skipped += 1;
                        break;
                    }
                    if target.is_dir() {
                        continue;
                    }
                    *files_opened += 1;
                    if read_host_aliases_recursive(
                        &target,
                        ssh_dir,
                        home_dir,
                        depth + 1,
                        visited,
                        budget_bytes,
                        files_opened,
                        dir_entry_budget,
                        out,
                    )
                    .is_err()
                    {
                        out.includes_skipped += 1;
                    }
                }
            }
        }
    }
    Ok(())
}

/// The aliases for the launcher, from the file at `path`. A skipped file
/// yields none. The log lines carry a fixed reason only, never the path, an
/// alias or the `io::Error` text.
pub fn user_ssh_host_aliases(path: &Path) -> SshAliases {
    match read_host_aliases(path) {
        Ok(aliases) => {
            if aliases.truncated {
                log::info!("ssh config import kept a bounded prefix of the Host aliases");
            }
            aliases
        }
        Err(reason) => {
            log::warn!("ssh config import skipped: {reason}");
            SshAliases::default()
        }
    }
}

/// What a Save expects the config file to hold for the name it writes. It is
/// checked against the file as [`upsert_ssh_host`] reads it, under its lock,
/// not against the in-memory copy, which can be older than a hand edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostExpect {
    /// No applied `ssh-host` line has the name, ignoring ASCII case.
    Absent,
    /// The first applied `ssh-host` line with the name connects to exactly
    /// this target.
    Target(String),
}

/// One line of a config text, as the `ssh-host` writers see it.
struct ConfigLine<'a> {
    /// The line with its ending.
    segment: &'a str,
    ending: &'a str,
    /// A `key = value` line in a section Kettle applies.
    applied: bool,
    /// The name and target of an applied `ssh-host` line the parser keeps.
    host: Option<(String, String)>,
}

/// The lines of `text`, and whether its last section is one Kettle applies.
fn config_lines(text: &str) -> (Vec<ConfigLine<'_>>, bool) {
    let mut section = crate::parse::Section::default();
    let lines = text
        .split_inclusive('\n')
        .map(|segment| {
            let (line, ending) = crate::split_line_ending(segment);
            if line.trim().starts_with('[') {
                section.enter(crate::parse::section_header(line.trim()));
                return ConfigLine {
                    segment,
                    ending,
                    applied: false,
                    host: None,
                };
            }
            let applied = section.applies() && crate::parse_line_key(line).is_some();
            ConfigLine {
                segment,
                ending,
                applied,
                host: applied.then(|| ssh_host_entry(line)).flatten(),
            }
        })
        .collect();
    (lines, section.applies())
}

/// The `(name, target)` a single config line declares, when it is an
/// `ssh-host` line whose halves `Config::parse_text` keeps.
fn ssh_host_entry(line: &str) -> Option<(String, String)> {
    let entry = crate::parse::parse(line).into_iter().next()?;
    if entry.key != "ssh-host" {
        return None;
    }
    let (name, target) = entry.value.split_once('=')?;
    let (name, target) = (name.trim(), target.trim());
    (is_valid_ssh_host_name(name) && is_valid_ssh_target(target))
        .then(|| (name.to_string(), target.to_string()))
}

/// The `ssh-host` line for `name` and `target`, refused unless the parser
/// reads it back as exactly that host.
fn ssh_host_line(name: &str, target: &str) -> std::io::Result<String> {
    crate::validate_single_line("ssh host name", name)?;
    crate::validate_single_line("ssh host target", target)?;
    let line = format!("ssh-host = {name}={target}");
    let valid = is_valid_ssh_host_name(name)
        && is_valid_ssh_target(target)
        && crate::Config::parse_text(&line).ssh_hosts == [(name.to_string(), target.to_string())]
        && crate::Config::detect_malformed_values(&line).is_empty();
    if valid {
        Ok(line)
    } else {
        Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "refusing to persist an invalid ssh host",
        ))
    }
}

/// Refuse an edit that would add a malformed value to the file.
fn refuse_new_malformed(existing: &str, out: &str) -> std::io::Result<()> {
    if crate::Config::detect_malformed_values(out).len()
        > crate::Config::detect_malformed_values(existing).len()
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "refusing to persist the ssh host: it would introduce a malformed config value",
        ));
    }
    Ok(())
}

/// Save `ssh-host = {name}={target}` in the config at `path`.
///
/// The first applied `ssh-host` line with `name` (ignoring ASCII case) is
/// replaced in place and any later ones are dropped, so the name means one
/// host. Without one, the line goes after the last applied `ssh-host` line,
/// or else after the last line Kettle applies, so a Terminator section that
/// Kettle ignores cannot swallow it.
///
/// `expect` is checked against the file as read here: a mismatch is
/// `WouldBlock` and the file is not touched. Like the other config writers
/// this is atomic and locked, refuses a change made while it runs, keeps
/// comments, line endings and the encoding, makes a `.bak` on the first
/// write (its path is returned) and refuses to add a malformed value.
///
/// The messages this module composes name no host, target or path. Errors
/// passed up from opening, locking, reading or replacing the file can include
/// its path, so callers that log should log only the `ErrorKind`.
pub fn upsert_ssh_host(
    path: &Path,
    name: &str,
    target: &str,
    expect: &HostExpect,
) -> std::io::Result<PathBuf> {
    let line = ssh_host_line(name, target)?;
    let edit = crate::ConfigEdit::begin(path)?;
    let out = with_ssh_host(&edit.document.text, name, &line, expect)?;
    edit.commit(&out)
}

fn with_ssh_host(
    existing: &str,
    name: &str,
    line: &str,
    expect: &HostExpect,
) -> std::io::Result<String> {
    let (lines, tail_applies) = config_lines(existing);
    let same_name = |config_line: &ConfigLine<'_>| {
        config_line
            .host
            .as_ref()
            .is_some_and(|(host, _)| host.eq_ignore_ascii_case(name))
    };
    let first = lines.iter().position(same_name);
    let current = first.and_then(|index| lines[index].host.as_ref().map(|(_, t)| t.as_str()));
    let expected = match expect {
        HostExpect::Absent => current.is_none(),
        HostExpect::Target(target) => current == Some(target.as_str()),
    };
    if !expected {
        return Err(std::io::Error::new(
            std::io::ErrorKind::WouldBlock,
            "the ssh host changed in the config file since it was shown",
        ));
    }
    let line_ending = crate::preferred_line_ending(existing);
    let last_host = lines
        .iter()
        .rposition(|config_line| config_line.host.is_some());
    let mut out = String::with_capacity(existing.len() + line.len() + 2);
    // The end of the last line Kettle reads, as in `with_keybinds`.
    let mut applied_end = 0;
    for (index, config_line) in lines.iter().enumerate() {
        if Some(index) == first {
            out.push_str(line);
            out.push_str(config_line.ending);
        } else if same_name(config_line) {
            continue;
        } else {
            out.push_str(config_line.segment);
        }
        if first.is_none() && Some(index) == last_host {
            if config_line.ending.is_empty() {
                out.push_str(line_ending);
            }
            out.push_str(line);
            out.push_str(line_ending);
        }
        if config_line.applied {
            applied_end = out.len();
        }
    }
    if first.is_none() && last_host.is_none() {
        let tail = if tail_applies {
            String::new()
        } else {
            out.split_off(applied_end)
        };
        crate::ensure_blank_line_before_append(&mut out, line_ending);
        out.push_str(line);
        out.push_str(line_ending);
        out.push_str(&tail);
    }
    if !out.ends_with('\n') {
        out.push_str(line_ending);
    }
    refuse_new_malformed(existing, &out)?;
    Ok(out)
}

/// Remove the `ssh-host` host `name` (ignoring ASCII case) that connects to
/// exactly `target` from the config at `path`.
///
/// Only applied lines that match both are dropped. With none, the result is
/// `NotFound` and the file is not touched: the host changed by hand since the
/// launcher showed it. Writes as [`upsert_ssh_host`] does.
pub fn remove_ssh_host(path: &Path, name: &str, target: &str) -> std::io::Result<PathBuf> {
    crate::validate_single_line("ssh host name", name)?;
    crate::validate_single_line("ssh host target", target)?;
    let edit = crate::ConfigEdit::begin(path)?;
    let out = without_ssh_host(&edit.document.text, name, target)?;
    edit.commit(&out)
}

fn without_ssh_host(existing: &str, name: &str, target: &str) -> std::io::Result<String> {
    let (lines, _) = config_lines(existing);
    let mut out = String::with_capacity(existing.len());
    let mut removed = false;
    for config_line in &lines {
        if config_line
            .host
            .as_ref()
            .is_some_and(|(host, to)| host.eq_ignore_ascii_case(name) && to == target)
        {
            removed = true;
        } else {
            out.push_str(config_line.segment);
        }
    }
    if !removed {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "the ssh host is not in the config file",
        ));
    }
    refuse_new_malformed(existing, &out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aliases(text: &str) -> Vec<String> {
        host_aliases(text).aliases
    }

    #[test]
    fn host_lines_parse_in_every_keyword_spelling() {
        assert_eq!(
            aliases("Host a b\nHost=eq\nhost = sp\nHOST Up\n\tHost\ttabbed\n"),
            ["a", "b", "eq", "sp", "Up", "tabbed"]
        );
        // `Hostname` and other keywords that start like `Host` are not hosts.
        assert_eq!(
            aliases("Hostname real.example\nHostKeyAlias x\n"),
            Vec::<String>::new()
        );
        assert!(aliases("Host\n").is_empty());
    }

    #[test]
    fn only_literal_aliases_survive_the_allowlist() {
        // Patterns, negations and lists.
        for skipped in ["*", "*.corp", "!bad", "a?c", "a,b"] {
            assert!(
                aliases(&format!("Host {skipped}\n")).is_empty(),
                "{skipped}"
            );
        }
        assert_eq!(aliases("Host prod !bad\n"), ["prod"]);
        assert!(aliases("Host * !x\n").is_empty());
        // Injection, spaces, bidi, user@host, non-ASCII, overlong.
        let long = "a".repeat(256);
        for rejected in [
            "-oProxyCommand=x",
            "\"a b\"",
            "a\u{202E}b",
            "a@b",
            "é",
            "%h",
            long.as_str(),
        ] {
            assert!(
                aliases(&format!("Host {rejected}\n")).is_empty(),
                "{rejected:?} must not become a launcher row"
            );
        }
        // A quoted or escaped group is one token, so its words never leak out.
        assert!(aliases("Host \"a prod b\"\n").is_empty());
        assert!(aliases("Host a\\ prod\n").is_empty());
        assert!(aliases("Host \"unterminated prod\n").is_empty());
        // A wholly quoted literal is unquoted.
        assert_eq!(aliases("Host \"quoted\"\n"), ["quoted"]);
        // The boundary: 255 bytes, `_` and the other allowed punctuation.
        let max = "b".repeat(255);
        assert_eq!(aliases(&format!("Host {max}\n")), [max]);
        assert_eq!(
            aliases("Host my_box web.example:22 a~b c+d\n"),
            ["my_box", "web.example:22", "a~b", "c+d"]
        );
    }

    #[test]
    fn match_blocks_includes_comments_and_line_endings() {
        let parsed = host_aliases(
            "\u{feff}# leading comment\r\n\
             Include config.d/*\r\n\
             Match host foo exec \"true\"\r\n\
             \x20 HostName match.example\r\n\
             \x20 User someone\r\n\
             Host after-match # trailing comment\r\n\
             include other\n\
             Host last\n",
        );
        assert_eq!(parsed.aliases, ["after-match", "last"]);
        assert_eq!(parsed.includes_skipped, 2);
        assert!(!parsed.truncated);
    }

    #[test]
    fn duplicates_fold_ascii_case_and_keep_the_first_spelling() {
        assert_eq!(
            aliases("Host Prod prod\nHost PROD other\n"),
            ["Prod", "other"]
        );
        assert_eq!(aliases("Host b a\nHost b\n"), ["b", "a"]);
    }

    #[test]
    fn alias_count_is_capped() {
        let text: String = (0..300).map(|i| format!("Host h{i}\n")).collect();
        let parsed = host_aliases(&text);
        assert_eq!(parsed.aliases.len(), SSH_ALIAS_CAP);
        assert_eq!(parsed.aliases[255], "h255");
        assert!(parsed.truncated);
    }

    #[test]
    fn targets_and_names_are_validated() {
        for good in [
            "box",
            "me@box.example",
            "me@[::1]:22",
            "ssh://me@h:2222",
            "a=b",
        ] {
            assert!(is_valid_ssh_target(good), "{good}");
        }
        let long = "a".repeat(SSH_TARGET_MAX_BYTES + 1);
        for bad in [
            "",
            "-oProxyCommand=x",
            "-",
            "me@h -p 22",
            "a\tb",
            "x\u{7}",
            "me@\u{202E}x",
            "a\u{2066}b",
            "a\u{a0}b",
            long.as_str(),
        ] {
            assert!(!is_valid_ssh_target(bad), "{bad:?}");
        }
        assert!(is_valid_ssh_target(&"a".repeat(SSH_TARGET_MAX_BYTES)));

        for good in ["box", "my box", "Café", "-dash"] {
            assert!(is_valid_ssh_host_name(good), "{good}");
        }
        let long = "n".repeat(SSH_HOST_NAME_MAX_BYTES + 1);
        for bad in [
            "",
            " box",
            "box ",
            "a=b",
            "a\nb",
            "a\u{202E}b",
            long.as_str(),
        ] {
            assert!(!is_valid_ssh_host_name(bad), "{bad:?}");
        }
        assert!(is_valid_ssh_host_name(&"n".repeat(SSH_HOST_NAME_MAX_BYTES)));
    }

    #[test]
    fn config_path_follows_each_platforms_home_variable() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |key: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| OsString::from(*v))
            }
        };
        let both = env(&[("HOME", "/home/me"), ("USERPROFILE", r"C:\Users\me")]);
        assert_eq!(
            ssh_config_path_from(both, false),
            Some(PathBuf::from("/home/me").join(".ssh").join("config"))
        );
        assert_eq!(
            ssh_config_path_from(both, true),
            Some(PathBuf::from(r"C:\Users\me").join(".ssh").join("config")),
            "Windows reads USERPROFILE and ignores a Git Bash HOME"
        );
        assert_eq!(
            ssh_config_path_from(env(&[("HOME", "/home/me")]), true),
            None
        );
        assert_eq!(
            ssh_config_path_from(env(&[("USERPROFILE", r"\\server\share\me")]), true),
            Some(
                PathBuf::from(r"\\server\share\me")
                    .join(".ssh")
                    .join("config")
            )
        );
        for (key, value, windows) in [
            ("HOME", "", false),
            ("HOME", "relative/home", false),
            ("HOME", r"C:\Users\me", false),
            ("USERPROFILE", "", true),
            ("USERPROFILE", r"Users\me", true),
            ("USERPROFILE", "C:", true),
            ("USERPROFILE", "/home/me", true),
        ] {
            let lookup = move |k: &str| (k == key).then(|| OsString::from(value));
            assert_eq!(
                ssh_config_path_from(lookup, windows),
                None,
                "{key}={value:?}"
            );
        }
    }

    #[test]
    fn skip_reasons_are_fixed_phrases() {
        for skip in [
            SshImportSkip::NotRegular,
            SshImportSkip::InsecurePermissions,
            SshImportSkip::Io(std::io::ErrorKind::NotADirectory),
        ] {
            let text = skip.to_string();
            assert!(!text.contains('/') && !text.contains('\\'), "{text}");
        }
    }

    mod reader {
        use super::super::*;
        /// Import through the logging wrapper and return this thread's lines.
        fn import_logged(path: &Path) -> (SshAliases, Vec<String>) {
            let module = module_path!().trim_end_matches("::tests::reader");
            kettle_test_support::lines_logged(
                |target| target.starts_with(module),
                || user_ssh_host_aliases(path),
            )
        }

        fn assert_private(lines: &[String], home: &Path, needles: &[&str]) {
            let home = home.to_string_lossy();
            for line in lines {
                assert!(
                    !line.contains(home.as_ref()),
                    "a log line names the path: {line}"
                );
                assert!(!line.contains(".ssh"), "a log line names the file: {line}");
                for needle in needles {
                    assert!(
                        !line.contains(needle),
                        "a log line carries {needle:?}: {line}"
                    );
                }
            }
        }

        /// A scratch home with `.ssh` at 0700; never the user's own.
        fn scratch_home(name: &str) -> (kettle_test_support::PrivateTempDir, PathBuf) {
            let home = kettle_test_support::private_tempdir(&format!("kettle-ssh-{name}-"));
            let ssh = home.path().join(".ssh");
            std::fs::create_dir(&ssh).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o700)).unwrap();
            }
            let config = ssh.join("config");
            (home, config)
        }

        fn write_private(path: &Path, bytes: &[u8]) {
            std::fs::write(path, bytes).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
            }
        }

        #[test]
        fn a_missing_file_is_empty_and_silent() {
            let (home, config) = scratch_home("missing");
            let (aliases, lines) = import_logged(&config);
            assert_eq!(aliases, SshAliases::default());
            assert!(lines.is_empty(), "{lines:?}");
            drop(home);
        }

        #[test]
        fn a_private_file_is_imported() {
            let (home, config) = scratch_home("private");
            write_private(&config, b"Host prod staging\n  HostName secret.example\n");
            assert_eq!(
                read_host_aliases(&config).unwrap().aliases,
                ["prod", "staging"]
            );
            drop(home);
        }

        #[test]
        fn includes_follow_only_unconditional_scopes() {
            let (home, config) = scratch_home("scope");
            let ssh = home.path().join(".ssh");
            write_private(
                &ssh.join("private"),
                b"Host db\n  HostName internal.example\n",
            );
            write_private(&ssh.join("common"), b"Host common\n");
            write_private(&ssh.join("shared"), b"Host shared\n");
            write_private(
                &config,
                b"Match originalhost other\n  Include private\n\
                  Match all\n  Include shared\n\
                  Host other\n  Include private\n\
                  Host *\n  Include common\n\
                  Host * !db\n  Include private\n",
            );
            let parsed = read_host_aliases(&config).unwrap();
            assert_eq!(parsed.aliases, ["shared", "other", "common"]);
            assert_eq!(parsed.includes_skipped, 3);
        }

        #[test]
        fn nested_glob_counts_files_instead_of_parent_directories() {
            let (home, config) = scratch_home("nested");
            let profiles = home.path().join(".ssh/profiles");
            for index in 0..=SSH_INCLUDE_MAX_FILES {
                kettle_test_support::create_private_dir_all(&profiles.join(format!("{index:03}")))
                    .unwrap();
            }
            let last = profiles.join("last");
            kettle_test_support::create_private_dir_all(&last).unwrap();
            write_private(&last.join("db.conf"), b"Host db\n");
            for name in ["*.conf", "db.conf"] {
                write_private(&config, format!("Include profiles/*/{name}\n").as_bytes());
                assert_eq!(
                    read_host_aliases(&config).unwrap().aliases,
                    ["db"],
                    "{name}"
                );
            }
        }

        #[test]
        fn glob_keeps_the_first_files_in_lexical_order() {
            let (home, config) = scratch_home("file-cap");
            let ssh = home.path().join(".ssh");
            let names: Vec<_> = (0..=SSH_INCLUDE_MAX_FILES)
                .map(|index| format!("host{index:03}"))
                .collect();
            for name in names.iter().rev() {
                write_private(&ssh.join(name), format!("Host {name}\n").as_bytes());
            }
            write_private(&config, b"Include host*\n");
            let parsed = read_host_aliases(&config).unwrap();
            assert_eq!(parsed.aliases, names[..SSH_INCLUDE_MAX_FILES]);
            assert_eq!(parsed.includes_skipped, 1);
        }

        #[test]
        fn include_directives_follow_relative_globs_tilde_and_stop_cycles() {
            let (home, config) = scratch_home("includes");
            let dot_ssh = home.path().join(".ssh");
            let conf_d = dot_ssh.join("config.d");
            let orb = home.path().join(".orbstack").join("ssh");
            std::fs::create_dir_all(&conf_d).unwrap();
            std::fs::create_dir_all(&orb).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                for dir in [&conf_d, home.path().join(".orbstack").as_path(), &orb] {
                    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
                }
            }
            write_private(
                &conf_d.join("01-work.conf"),
                b"Include config\nHost work-db\n",
            );
            write_private(&conf_d.join("02-home.conf"), b"Host home-nas\n");
            write_private(&orb.join("config"), b"Host orb-linux\n");
            write_private(
                &config,
                b"Include config.d/*.conf ~/.orbstack/ssh/config\nInclude ../escape\nHost main-box\n",
            );
            let parsed = read_host_aliases(&config).unwrap();
            assert_eq!(
                parsed.aliases,
                ["work-db", "home-nas", "orb-linux", "main-box"]
            );
            assert_eq!(parsed.includes_skipped, 1, "parent traversal skipped");
            // Exhausting the directory-entry budget caps glob traversal cleanly.
            let mut tiny_budget = 1usize;
            let mut exhausted = false;
            let _ = expand_include_pattern(
                "config.d/*.conf",
                &dot_ssh,
                Some(home.path()),
                8,
                &mut tiny_budget,
                &mut exhausted,
            );
            assert!(exhausted, "1-entry budget must exhaust on 2-file config.d");
            #[cfg(unix)]
            {
                // An untrusted symlink targeting a valid config must not poison `visited`.
                use std::os::unix::fs::PermissionsExt as _;
                let world_dir = home.path().join("world");
                std::fs::create_dir_all(&world_dir).unwrap();
                std::fs::set_permissions(&world_dir, std::fs::Permissions::from_mode(0o777))
                    .unwrap();
                let bad_link = world_dir.join("bad.conf");
                std::os::unix::fs::symlink(conf_d.join("02-home.conf"), &bad_link).unwrap();
                write_private(
                    &config,
                    format!(
                        "Include {} config.d/02-home.conf\n",
                        bad_link.to_string_lossy()
                    )
                    .as_bytes(),
                );
                let parsed = read_host_aliases(&config).unwrap();
                assert_eq!(parsed.aliases, ["home-nas"]);
                assert_eq!(parsed.includes_skipped, 1);
                // Re-including the same file via a valid symlink deduplicates by file identity.
                let good_link = dot_ssh.join("alias-home.conf");
                std::os::unix::fs::symlink(conf_d.join("02-home.conf"), &good_link).unwrap();
                write_private(&config, b"Include config.d/02-home.conf alias-home.conf\n");
                let parsed = read_host_aliases(&config).unwrap();
                assert_eq!(parsed.aliases, ["home-nas"]);
                assert_eq!(parsed.includes_skipped, 0);
            }
            drop(home);
        }

        #[cfg(unix)]
        #[test]
        fn a_dotfile_link_is_followed_and_a_dangling_one_is_empty() {
            let (home, config) = scratch_home("links");
            let real = home.path().join("dotfiles-ssh-config");
            write_private(&real, b"Host linked\n");
            std::os::unix::fs::symlink(&real, &config).unwrap();
            assert_eq!(read_host_aliases(&config).unwrap().aliases, ["linked"]);

            std::fs::remove_file(&real).unwrap();
            let (aliases, lines) = import_logged(&config);
            assert_eq!(
                aliases,
                SshAliases::default(),
                "a dangling link reads as no file"
            );
            assert!(lines.is_empty(), "{lines:?}");
            drop(home);
        }

        #[test]
        fn an_ssh_folder_that_is_a_file_is_skipped_quietly() {
            let home = kettle_test_support::private_tempdir("kettle-ssh-dotssh-file-");
            let ssh = home.path().join(".ssh");
            write_private(&ssh, b"Host not-a-folder\n");
            let config = ssh.join("config");
            let result = read_host_aliases(&config);
            #[cfg(unix)]
            assert_eq!(
                result,
                Err(SshImportSkip::Io(std::io::ErrorKind::NotADirectory))
            );
            // Windows reports the missing folder as a missing path.
            #[cfg(windows)]
            assert!(
                result.is_err() || result == Ok(SshAliases::default()),
                "{result:?}"
            );
            let (aliases, lines) = import_logged(&config);
            assert!(aliases.aliases.is_empty());
            assert_private(&lines, home.path(), &["not-a-folder"]);
            drop(home);
        }

        #[test]
        fn a_directory_is_not_regular() {
            let (home, config) = scratch_home("directory");
            std::fs::create_dir(&config).unwrap();
            let result = read_host_aliases(&config);
            #[cfg(unix)]
            assert_eq!(result, Err(SshImportSkip::NotRegular));
            #[cfg(windows)]
            assert!(result.is_err(), "{result:?}");
            let (_, lines) = import_logged(&config);
            assert_eq!(lines.len(), 1, "{lines:?}");
            assert_private(&lines, home.path(), &[]);
            drop(home);
        }

        #[test]
        fn an_oversized_file_parses_its_prefix_up_to_the_last_whole_line() {
            let (home, config) = scratch_home("oversized");
            let mut text = String::from("Host first\n");
            let filler = format!("# {}\n", "x".repeat(1021));
            while text.len() + filler.len() <= SSH_CONFIG_MAX_BYTES as usize - 32 {
                text.push_str(&filler);
            }
            // `Host stradd` ends exactly at the cap: the cut alias must not
            // become a row.
            while text.len() < SSH_CONFIG_MAX_BYTES as usize - 12 {
                text.push('#');
            }
            text.push_str("\nHost straddling-the-cap\n");
            while text.len() < 300 * 1024 {
                text.push_str("Host after-cap\n");
            }
            write_private(&config, text.as_bytes());
            let (aliases, lines) = import_logged(&config);
            assert_eq!(aliases.aliases, ["first"]);
            assert!(aliases.truncated);
            assert_eq!(lines.len(), 1, "{lines:?}");
            assert_private(&lines, home.path(), &["first", "stradd", "after-cap"]);
            drop(home);
        }

        #[cfg(unix)]
        #[test]
        fn a_file_others_can_write_is_skipped() {
            use std::os::unix::fs::PermissionsExt as _;
            let (home, config) = scratch_home("insecure");
            write_private(&config, b"Host planted\n");
            std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o666)).unwrap();
            assert_eq!(
                read_host_aliases(&config),
                Err(SshImportSkip::InsecurePermissions)
            );
            let (aliases, lines) = import_logged(&config);
            assert!(aliases.aliases.is_empty());
            assert_eq!(lines.len(), 1, "{lines:?}");
            assert_private(&lines, home.path(), &["planted", "mode", "666"]);
            drop(home);
        }

        #[cfg(windows)]
        #[test]
        fn a_file_whose_dacl_grants_everyone_write_is_skipped() {
            use std::process::{Command, Stdio};
            let (home, config) = scratch_home("dacl");
            write_private(&config, b"Host planted\n");
            assert_eq!(read_host_aliases(&config).unwrap().aliases, ["planted"]);
            assert!(
                Command::new("icacls.exe")
                    .arg(&config)
                    .args(["/grant", "*S-1-1-0:M"])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .unwrap()
                    .success()
            );
            assert_eq!(
                read_host_aliases(&config),
                Err(SshImportSkip::InsecurePermissions)
            );
            drop(home);
        }

        #[cfg(unix)]
        #[test]
        fn a_fifo_is_refused_without_blocking() {
            let (home, config) = scratch_home("fifo");
            let name = std::ffi::CString::new(config.as_os_str().as_encoded_bytes()).unwrap();
            // SAFETY: `name` is a valid NUL-terminated path.
            assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
            let (tx, rx) = std::sync::mpsc::channel();
            let path = config.clone();
            std::thread::spawn(move || tx.send(read_host_aliases(&path)).unwrap());
            let result = rx
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("opening a FIFO must not block");
            assert_eq!(result, Err(SshImportSkip::NotRegular));
            drop(home);
        }
    }

    /// The `ssh-host` writers, against a scratch config file.
    mod writers {
        use super::super::*;
        use std::io::ErrorKind;

        fn scratch(name: &str, bytes: &[u8]) -> (kettle_test_support::PrivateTempDir, PathBuf) {
            let dir = kettle_test_support::private_tempdir(&format!("kettle-ssh-write-{name}-"));
            let path = dir.path().join("config");
            std::fs::write(&path, bytes).unwrap();
            (dir, path)
        }

        fn bak(path: &Path) -> PathBuf {
            path.with_extension("bak")
        }

        fn read(path: &Path) -> String {
            String::from_utf8(std::fs::read(path).unwrap()).unwrap()
        }

        fn hosts(path: &Path) -> Vec<(String, String)> {
            crate::Config::parse_text(&read(path)).ssh_hosts
        }

        fn pair(name: &str, target: &str) -> (String, String) {
            (name.to_string(), target.to_string())
        }

        #[test]
        fn a_new_host_goes_after_the_last_host_keeping_comments_and_crlf() {
            let original = "# kettle\r\nssh-host = box=me@box\r\n\r\n# fonts\r\nfont-size = 13\r\n";
            let (_dir, path) = scratch("append", original.as_bytes());
            let backup =
                upsert_ssh_host(&path, "db", "me@db.example", &HostExpect::Absent).unwrap();
            assert_eq!(
                read(&path),
                "# kettle\r\nssh-host = box=me@box\r\nssh-host = db=me@db.example\r\n\r\n\
                 # fonts\r\nfont-size = 13\r\n"
            );
            assert_eq!(backup.file_name(), bak(&path).file_name());
            assert_eq!(read(&backup), original, "the first write keeps a .bak");
            // A file with no host gets the line at its end, after a blank line.
            let (_dir, path) = scratch("first-host", b"# only a comment\nfont-size = 13");
            upsert_ssh_host(&path, "db", "me@db", &HostExpect::Absent).unwrap();
            assert_eq!(
                read(&path),
                "# only a comment\nfont-size = 13\n\nssh-host = db=me@db\n"
            );
            // A missing file is created.
            let dir = kettle_test_support::private_tempdir("kettle-ssh-write-new-");
            let path = dir.path().join("config");
            upsert_ssh_host(&path, "db", "me@db", &HostExpect::Absent).unwrap();
            assert_eq!(read(&path), "ssh-host = db=me@db\n");
        }

        #[test]
        fn utf16_and_bom_files_keep_their_encoding() {
            let text = "# c\r\nfont-size = 13\r\n";
            let mut utf16 = vec![0xff, 0xfe];
            utf16.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
            let (_dir, path) = scratch("utf16", &utf16);
            upsert_ssh_host(&path, "db", "me@db", &HostExpect::Absent).unwrap();
            let bytes = std::fs::read(&path).unwrap();
            assert_eq!(&bytes[..2], [0xff, 0xfe]);
            let units: Vec<u16> = bytes[2..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes(*pair))
                .collect();
            assert_eq!(
                String::from_utf16(&units).unwrap(),
                "# c\r\nfont-size = 13\r\n\r\nssh-host = db=me@db\r\n"
            );
            assert_eq!(std::fs::read(bak(&path)).unwrap(), utf16);
            let (_dir, path) = scratch("bom", "\u{feff}ssh-host = a=me@a\n".as_bytes());
            upsert_ssh_host(&path, "b", "me@b", &HostExpect::Absent).unwrap();
            assert_eq!(
                read(&path),
                "\u{feff}ssh-host = a=me@a\nssh-host = b=me@b\n"
            );
        }

        /// The first line with the name is rewritten where it stands and later
        /// ones with the same name, in any ASCII case, are dropped.
        #[test]
        fn a_replace_rewrites_in_place_and_drops_later_same_name_lines() {
            let (_dir, path) = scratch(
                "replace",
                b"ssh-host = db=me@old\n# keep\nssh-host = web=me@web\nssh-host = DB=me@older\n",
            );
            upsert_ssh_host(&path, "db", "me@new", &HostExpect::Target("me@old".into())).unwrap();
            assert_eq!(
                read(&path),
                "ssh-host = db=me@new\n# keep\nssh-host = web=me@web\n"
            );
            assert_eq!(hosts(&path), [pair("db", "me@new"), pair("web", "me@web")]);
        }

        /// The precondition is read from the file under the lock. A hand edit
        /// the in-memory list has not seen is never overwritten.
        #[test]
        fn a_stale_expectation_is_refused_and_leaves_the_file_byte_identical() {
            let original = b"font-size = 13\nssh-host = db=me@hand-added\n";
            for (expect, why) in [
                (
                    HostExpect::Absent,
                    "a hand-added host since the last reload",
                ),
                (HostExpect::Target("me@old".into()), "a different target"),
            ] {
                let (_dir, path) = scratch("stale", original);
                let error = upsert_ssh_host(&path, "db", "me@db", &expect).unwrap_err();
                assert_eq!(error.kind(), ErrorKind::WouldBlock, "{why}");
                assert_eq!(std::fs::read(&path).unwrap(), original, "{why}");
                assert!(!bak(&path).exists(), "{why}: nothing was written");
            }
            // Expecting a target for a host the file no longer has.
            let (_dir, path) = scratch("gone", b"font-size = 13\n");
            let error = upsert_ssh_host(&path, "db", "me@db", &HostExpect::Target("me@old".into()))
                .unwrap_err();
            assert_eq!(error.kind(), ErrorKind::WouldBlock);
            assert_eq!(read(&path), "font-size = 13\n");
        }

        #[test]
        fn invalid_names_and_targets_are_refused_before_the_file_is_touched() {
            let original = b"ssh-host = box=me@box\n";
            for (name, target) in [
                ("a=b", "me@h"),
                ("two\nlines", "me@h"),
                ("", "me@h"),
                (" padded", "me@h"),
                ("ok", "-oProxyCommand=x"),
                ("ok", "me@h -p 22"),
                ("ok", "two\nlines"),
                ("ok", ""),
                ("\"quoted", "me@h\""),
            ] {
                let (_dir, path) = scratch("invalid", original);
                let error = upsert_ssh_host(&path, name, target, &HostExpect::Absent).unwrap_err();
                assert_eq!(error.kind(), ErrorKind::InvalidInput, "{name:?}={target:?}");
                assert_eq!(std::fs::read(&path).unwrap(), original);
                assert!(!bak(&path).exists());
                let message = error.to_string();
                assert!(
                    !message.contains("me@h") && !message.contains(path.to_str().unwrap()),
                    "{message}"
                );
            }
        }

        /// A Terminator file: the line goes where Kettle reads it, before a
        /// section Kettle ignores, and a host inside that section is left alone.
        #[test]
        fn terminator_sections_are_respected() {
            let original = "[global_config]\n  font-size = 13\n[layouts]\n  [[default]]\n    ssh-host = db=me@ignored\n";
            let (_dir, path) = scratch("terminator", original.as_bytes());
            upsert_ssh_host(&path, "db", "me@db", &HostExpect::Absent).unwrap();
            assert_eq!(
                read(&path),
                "[global_config]\n  font-size = 13\n\nssh-host = db=me@db\n[layouts]\n  [[default]]\n    ssh-host = db=me@ignored\n"
            );
            assert_eq!(hosts(&path), [pair("db", "me@db")]);
            // The applied line goes; the ignored one stays.
            remove_ssh_host(&path, "db", "me@db").unwrap();
            assert!(read(&path).contains("ssh-host = db=me@ignored"));
            assert!(hosts(&path).is_empty());
        }

        /// A file that already has malformed values can still take a Save, and
        /// keeps them: the writer only refuses to add one.
        #[test]
        fn existing_malformed_lines_are_kept_and_not_counted_against_a_save() {
            let original = "ssh-host = bad=-oProxyCommand=x\nfont-size = huge\n";
            let before = crate::Config::detect_malformed_values(original).len();
            assert!(before >= 2);
            let (_dir, path) = scratch("malformed", original.as_bytes());
            upsert_ssh_host(&path, "bad", "me@good", &HostExpect::Absent).unwrap();
            let after = read(&path);
            assert!(after.starts_with(original), "{after}");
            assert_eq!(crate::Config::detect_malformed_values(&after).len(), before);
            assert_eq!(hosts(&path), [pair("bad", "me@good")]);
        }

        #[test]
        fn remove_drops_only_the_exact_host_and_refuses_a_changed_one() {
            let original = "ssh-host = db=me@db\r\nssh-host = web=me@web\r\nssh-host = DB=me@db\r\nssh-host = db=me@other\r\n";
            let (_dir, path) = scratch("remove", original.as_bytes());
            remove_ssh_host(&path, "db", "me@db").unwrap();
            assert_eq!(
                read(&path),
                "ssh-host = web=me@web\r\nssh-host = db=me@other\r\n"
            );
            assert_eq!(read(&bak(&path)), original);
            for (name, target) in [("db", "me@db"), ("web", "me@changed"), ("nobody", "me@web")] {
                let before = std::fs::read(&path).unwrap();
                let error = remove_ssh_host(&path, name, target).unwrap_err();
                assert_eq!(error.kind(), ErrorKind::NotFound, "{name}={target}");
                assert_eq!(std::fs::read(&path).unwrap(), before);
                assert!(!error.to_string().contains(name));
            }
        }
    }
}
