//! Linux user private group and POSIX access ACL checks for trusted files.
//!
//! Debian, Ubuntu, and Fedora give each local user a primary group with no
//! other members and default to `umask 0002`, leaving user-created files mode
//! `0664` or `0775`. Those group write bits belong to the owner alone only
//! when NSS proves no other non-root account shares the group and no POSIX
//! access ACL grants write access to another user or group.

#[cfg(target_os = "linux")]
use std::fs::{File, Metadata};
#[cfg(target_os = "linux")]
use std::io;
#[cfg(target_os = "linux")]
use std::os::fd::AsRawFd as _;
#[cfg(target_os = "linux")]
use std::os::unix::fs::MetadataExt as _;

/// The owner and group facts the private-group rule reads.
#[derive(Debug, PartialEq, Eq)]
struct GroupFacts<'a> {
    owner_name: &'a [u8],
    owner_primary_gid: u32,
    gid: u32,
    group_name: &'a [u8],
    group_has_members: bool,
    enumeration_is_exhaustive: bool,
}

/// A user private group: the owner's primary group, named after the owner,
/// listing no supplementary members or other non-root primary members.
fn is_private_group(
    facts: &GroupFacts,
    owner: u32,
    accounts: impl Iterator<Item = std::io::Result<(u32, u32)>>,
) -> bool {
    if !facts.enumeration_is_exhaustive
        || facts.owner_primary_gid != facts.gid
        || facts.group_name != facts.owner_name
        || facts.group_has_members
    {
        return false;
    }
    let mut owner_seen = false;
    for (index, account) in accounts.enumerate() {
        if index == 65536 {
            return false;
        }
        let Ok((uid, gid)) = account else {
            return false;
        };
        if gid == facts.gid {
            if uid != owner && uid != 0 {
                return false;
            }
            owner_seen |= uid == owner;
        }
    }
    owner_seen
}

const MAX_NSSWITCH_BYTES: usize = 64 * 1024;

/// A clean `getpwent` EOF proves nothing about providers that omit accounts
/// from enumeration. Only the local enumerating sources can support it, plus
/// `sss` when SSSD's NSS socket and memory caches are absent (the default on
/// stock Ubuntu desktops with `libnss-sss` installed and `sssd` unconfigured).
fn passwd_enumeration_is_exhaustive(
    config: Result<&str, std::io::ErrorKind>,
    sss_inactive: bool,
) -> bool {
    let config = match config {
        Ok(config) => config,
        // A missing file uses glibc's default local files database.
        Err(error) => return error == std::io::ErrorKind::NotFound,
    };
    if config.len() > MAX_NSSWITCH_BYTES || config.contains('\0') {
        return false;
    }
    let mut passwd_seen = false;
    let mut logical = String::new();
    for physical in config.lines() {
        let line = physical.split('#').next().unwrap_or_default();
        if !line
            .bytes()
            .all(|byte| byte.is_ascii_graphic() || byte.is_ascii_whitespace())
        {
            return false;
        }
        let line = line.trim();
        if let Some(line) = line.strip_suffix('\\') {
            logical.push_str(line);
            logical.push(' ');
            continue;
        }
        logical.push_str(line);
        let line = logical.trim();
        if !line.is_empty() {
            let Some((database, sources)) = line.split_once(':') else {
                return false;
            };
            let database = database.trim();
            if !nss_name(database) {
                return false;
            }
            let Some(local) = nss_sources_are_local(sources, sss_inactive) else {
                return false;
            };
            if database == "passwd" {
                if passwd_seen || !local {
                    return false;
                }
                passwd_seen = true;
            }
        }
        logical.clear();
    }
    passwd_seen && logical.is_empty()
}

fn nss_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn nss_sources_are_local(mut sources: &str, sss_inactive: bool) -> Option<bool> {
    let mut source_seen = false;
    let mut all_local = true;
    loop {
        sources = sources.trim_start();
        if sources.is_empty() {
            return source_seen.then_some(all_local);
        }
        if let Some(actions) = sources.strip_prefix('[') {
            if !source_seen {
                return None;
            }
            let (actions, rest) = actions.split_once(']')?;
            if actions.trim().is_empty() {
                return None;
            }
            for action in actions.split_ascii_whitespace() {
                let (status, result) = action.split_once('=')?;
                if !matches!(
                    status.strip_prefix('!').unwrap_or(status),
                    "SUCCESS" | "NOTFOUND" | "UNAVAIL" | "TRYAGAIN"
                ) || !matches!(result, "return" | "continue" | "merge")
                {
                    return None;
                }
            }
            sources = rest;
        } else {
            let end = sources
                .find(|character: char| character.is_ascii_whitespace() || character == '[')
                .unwrap_or(sources.len());
            let source = &sources[..end];
            if !nss_name(source) {
                return None;
            }
            all_local &= matches!(source, "files" | "systemd" | "altfiles" | "extrausers")
                || (sss_inactive && source == "sss");
            source_seen = true;
            sources = &sources[end..];
        }
    }
}

/// Whether group write permission on `file` grants write access only to its
/// owner (and root), because its group is a provable user private group and no
/// POSIX access ACL grants write access to another user or group.
#[cfg(target_os = "linux")]
pub fn group_write_is_owner_only(file: &File, metadata: &Metadata) -> bool {
    private_group_of(metadata.uid(), metadata.gid())
        && access_acl_allows_owner_write(file, metadata)
}

#[cfg(target_os = "linux")]
fn access_acl_allows_owner_write(file: &File, metadata: &Metadata) -> bool {
    // Linux exposes the ACL mask in the group bits; a private owning group
    // does not account for named users and groups covered by that mask.
    let mut acl = vec![0u8; 64 * 1024];
    // SAFETY: the descriptor is live and the buffer has the supplied capacity.
    let size = unsafe {
        libc::fgetxattr(
            file.as_raw_fd(),
            c"system.posix_acl_access".as_ptr(),
            acl.as_mut_ptr().cast(),
            acl.len(),
        )
    };
    if size < 0 {
        return matches!(
            io::Error::last_os_error().raw_os_error(),
            Some(libc::ENODATA | libc::EOPNOTSUPP)
        );
    }
    let size = size as usize;
    if size < 4 || acl[..4] != 2u32.to_le_bytes() || !(size - 4).is_multiple_of(8) {
        return false;
    }
    acl[4..size].as_chunks::<8>().0.iter().all(|entry| {
        let tag = u16::from_le_bytes([entry[0], entry[1]]);
        let permissions = u16::from_le_bytes([entry[2], entry[3]]);
        let id = u32::from_le_bytes([entry[4], entry[5], entry[6], entry[7]]);
        match tag {
            0x02 if permissions & 2 != 0 => id == metadata.uid() || id == 0,
            0x08 if permissions & 2 != 0 => id == metadata.gid(),
            0x01 | 0x02 | 0x04 | 0x08 | 0x10 | 0x20 => true,
            _ => false,
        }
    })
}

/// Whether `libnss_sss` has no NSS pipe or memory cache on disk, so an `sss`
/// entry in `/etc/nsswitch.conf` cannot resolve any accounts.
#[cfg(target_os = "linux")]
fn sss_is_inactive() -> bool {
    let absent = |path| {
        matches!(
            std::fs::symlink_metadata(path),
            Err(error) if error.kind() == io::ErrorKind::NotFound
        )
    };
    absent("/var/lib/sss/pipes/nss")
        && absent("/var/lib/sss/mc/passwd")
        && absent("/var/lib/sss/mc/group")
}

/// [`is_private_group`] for `owner` and `gid` as the system's user and group
/// databases name them. An entry that cannot be read counts as shared.
#[cfg(target_os = "linux")]
fn private_group_of(owner: u32, gid: u32) -> bool {
    use std::io::Read as _;

    let config = (|| -> io::Result<String> {
        let mut config = String::new();
        File::open("/etc/nsswitch.conf")?
            .take(MAX_NSSWITCH_BYTES as u64 + 1)
            .read_to_string(&mut config)?;
        Ok(config)
    })();
    let enumeration_is_exhaustive = passwd_enumeration_is_exhaustive(
        config.as_deref().map_err(io::Error::kind),
        sss_is_inactive(),
    );
    if !enumeration_is_exhaustive {
        return false;
    }
    const BUFFER: usize = 16 * 1024;
    let mut user_buffer = vec![0 as libc::c_char; BUFFER];
    let mut group_buffer = vec![0 as libc::c_char; BUFFER];
    // SAFETY: zeroed POD records the reentrant lookups fill in.
    let mut user: libc::passwd = unsafe { std::mem::zeroed() };
    // SAFETY: libc::group contains only integers and raw pointers, which
    // permit an all-zero representation before getgrgid_r fills it.
    let mut group: libc::group = unsafe { std::mem::zeroed() };
    let mut user_found = std::ptr::null_mut();
    let mut group_found = std::ptr::null_mut();
    // SAFETY: each buffer outlives the records that point into it, and its
    // length is passed alongside it.
    let looked_up = unsafe {
        libc::getpwuid_r(
            owner,
            &mut user,
            user_buffer.as_mut_ptr(),
            BUFFER,
            &mut user_found,
        ) == 0
            && !user_found.is_null()
            && libc::getgrgid_r(
                gid,
                &mut group,
                group_buffer.as_mut_ptr(),
                BUFFER,
                &mut group_found,
            ) == 0
            && !group_found.is_null()
    };
    if !looked_up || user.pw_name.is_null() || group.gr_name.is_null() {
        return false;
    }
    // SAFETY: the lookups succeeded, so the names are NUL-terminated strings
    // in the buffers, and `gr_mem` is a NULL-terminated array or null.
    let (owner_name, group_name, group_has_members) = unsafe {
        (
            std::ffi::CStr::from_ptr(user.pw_name).to_bytes(),
            std::ffi::CStr::from_ptr(group.gr_name).to_bytes(),
            !group.gr_mem.is_null() && !(*group.gr_mem).is_null(),
        )
    };
    static PASSWD: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let Ok(_guard) = PASSWD.lock() else {
        return false;
    };
    struct Passwd;
    impl Drop for Passwd {
        fn drop(&mut self) {
            // SAFETY: the serialized passwd enumeration is finished.
            unsafe { libc::endpwent() };
        }
    }
    // SAFETY: this mutex serializes the process-wide passwd enumeration.
    // setpwent returns nothing and may leave errno set by an NSS module even
    // when it succeeds, so errno is not read here.
    unsafe { libc::setpwent() };
    let _passwd = Passwd;
    let accounts = std::iter::from_fn(|| {
        // SAFETY: the cursor is serialized, errno is thread-local, and the
        // numeric fields are copied before the next call invalidates the record.
        unsafe {
            *libc::__errno_location() = 0;
            let account = libc::getpwent();
            if account.is_null() {
                passwd_end(*libc::__errno_location())
            } else {
                Some(Ok(((*account).pw_uid, (*account).pw_gid)))
            }
        }
    });
    is_private_group(
        &GroupFacts {
            owner_name,
            owner_primary_gid: user.pw_gid,
            gid,
            group_name,
            group_has_members,
            enumeration_is_exhaustive,
        },
        owner,
        accounts,
    )
}

/// What a null `getpwent` means. glibc's NSS modules (files, systemd) report
/// the end of the database with errno left at 0, ENOENT or ESRCH; any other
/// errno is a failed read, which cannot establish that a group is private.
#[cfg(target_os = "linux")]
fn passwd_end(errno: i32) -> Option<io::Result<(u32, u32)>> {
    match errno {
        0 | libc::ENOENT | libc::ESRCH => None,
        error => Some(Err(io::Error::from_raw_os_error(error))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn private() -> GroupFacts<'static> {
        GroupFacts {
            owner_name: b"alice",
            owner_primary_gid: 1000,
            gid: 1000,
            group_name: b"alice",
            group_has_members: false,
            enumeration_is_exhaustive: true,
        }
    }

    #[test]
    fn only_a_user_private_group_counts_as_the_owners() {
        let base = private();
        assert!(is_private_group(
            &base,
            1000,
            [Ok((1000, 1000))].into_iter()
        ));
        for shared in [
            GroupFacts {
                gid: 100,
                ..private()
            },
            GroupFacts {
                group_name: b"staff",
                ..private()
            },
            GroupFacts {
                group_has_members: true,
                ..private()
            },
            GroupFacts {
                owner_primary_gid: 100,
                ..private()
            },
        ] {
            assert!(
                !is_private_group(&shared, 1000, [Ok((1000, 1000))].into_iter()),
                "{shared:?}"
            );
        }
    }

    #[test]
    fn an_omitted_nss_peer_does_not_make_a_primary_group_private() {
        // SSSD can resolve a peer sharing GID 1000 while enumerating only
        // the local owner, even when getpwent reaches a clean EOF.
        for (config, sss_inactive, expected) in [
            ("passwd: files", false, true),
            ("passwd: files systemd", false, true),
            ("passwd: files sss", false, false),
            ("passwd: files systemd sss", false, false),
            ("passwd: files systemd sss", true, true),
            ("passwd: files sss ldap", true, false),
            ("passwd: compat", true, false),
            ("passwd: compat\npasswd_compat: ldap", true, false),
            ("passwd: files compat\npasswd_compat: files", true, false),
            ("passwd: files [NOTFOUND=return] ldap", true, false),
            ("passwd: files winbind", true, false),
            ("passwd: files nis", true, false),
            ("passwd: files unknown", true, false),
            ("passwd: files\npasswd: files", true, false),
        ] {
            let facts = GroupFacts {
                enumeration_is_exhaustive: passwd_enumeration_is_exhaustive(
                    Ok(config),
                    sss_inactive,
                ),
                ..private()
            };
            assert_eq!(
                is_private_group(&facts, 1000, [Ok((1000, 1000))].into_iter()),
                expected,
                "{config:?} (sss_inactive={sss_inactive})"
            );
            assert!(!is_private_group(
                &facts,
                1000,
                [Ok((1000, 1000)), Ok((1001, 1000))].into_iter()
            ));
        }
        for (config, expected) in [
            (Err(std::io::ErrorKind::NotFound), true),
            (Err(std::io::ErrorKind::PermissionDenied), false),
            (Err(std::io::ErrorKind::InvalidData), false),
        ] {
            let facts = GroupFacts {
                enumeration_is_exhaustive: passwd_enumeration_is_exhaustive(config, false),
                ..private()
            };
            assert_eq!(
                is_private_group(&facts, 1000, [Ok((1000, 1000))].into_iter()),
                expected
            );
        }
    }

    #[test]
    fn nsswitch_parser_accepts_only_exhaustive_local_passwd_sources() {
        for config in [
            "passwd: files",
            "  passwd :\tfiles\t systemd  # local accounts\n",
            "# comment\ngroup: files sss\npasswd: files systemd altfiles extrausers",
            "passwd: files # non-ASCII comment: \u{00e9}",
            "passwd: files [NOTFOUND=return] systemd",
            "passwd: files[!UNAVAIL=return SUCCESS=continue] systemd",
            "passwd: files \\\n    systemd\n",
            "passwd: files \\\r\n\t[NOTFOUND=return] \\\r\n extrausers # comment",
        ] {
            assert!(
                passwd_enumeration_is_exhaustive(Ok(config), false),
                "{config:?}"
            );
        }
        for config in [
            "",
            "group: files",
            "passwd: files\npasswd: systemd",
            "passwd: files ldap",
            "passwd: compat",
            "passwd: compat\npasswd_compat: ldap",
            "passwd: files compat\npasswd_compat: files",
            "passwd: sss files",
            "passwd: files [NOTFOUND=return] unknown",
            "passwd: files [NOTFOUND=return] nis",
            "passwd: winbind",
            "passwd:",
            "passwd files",
            "passwd: [NOTFOUND=return] files",
            "passwd: files [NOTFOUND=return",
            "passwd: files []",
            "passwd: files [UNKNOWN=return]",
            "passwd: files [NOTFOUND=unknown]",
            "passwd: files ]",
            "passwd: files \\\n",
            "passwd: files\nmalformed",
            "passwd: files\0",
            "passwd: fil\u{00e9}s",
            "\u{2000}passwd: files",
        ] {
            assert!(
                !passwd_enumeration_is_exhaustive(Ok(config), false),
                "{config:?}"
            );
        }
        let mut bounded = "passwd: files\n#".to_owned();
        bounded.extend(std::iter::repeat_n('x', MAX_NSSWITCH_BYTES - bounded.len()));
        assert!(passwd_enumeration_is_exhaustive(Ok(&bounded), false));
        bounded.push('x');
        assert!(!passwd_enumeration_is_exhaustive(Ok(&bounded), false));
        assert!(passwd_enumeration_is_exhaustive(
            Err(std::io::ErrorKind::NotFound),
            false
        ));
        for kind in [
            std::io::ErrorKind::PermissionDenied,
            std::io::ErrorKind::InvalidData,
            std::io::ErrorKind::Other,
        ] {
            assert!(!passwd_enumeration_is_exhaustive(Err(kind), false));
        }
    }

    #[test]
    fn another_accounts_primary_group_is_not_private() {
        let accounts = [Ok((1000, 1000)), Ok((1001, 1000))];
        assert!(
            !is_private_group(&private(), 1000, accounts.into_iter()),
            "another non-root account shares the owner's primary GID"
        );
    }

    #[test]
    fn primary_group_requires_complete_bounded_account_evidence() {
        assert!(is_private_group(
            &private(),
            1000,
            [Ok((0, 1000)), Ok((1000, 1000)), Ok((1001, 1001))].into_iter()
        ));
        assert!(!is_private_group(&private(), 1000, std::iter::empty()));
        assert!(!is_private_group(
            &private(),
            1000,
            [Ok((1000, 1000)), Err(std::io::Error::other("NSS failure"))].into_iter()
        ));
        assert!(is_private_group(
            &private(),
            1000,
            std::iter::repeat_with(|| Ok((1000, 1000))).take(65536)
        ));
        assert!(!is_private_group(
            &private(),
            1000,
            std::iter::repeat_with(|| Ok((1000, 1000)))
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn passwd_end_of_database_is_not_a_read_failure() {
        // glibc's NSS modules leave ENOENT or ESRCH behind at the end of the
        // database; reading that as a failure made every user private group
        // look shared, and every group-writable file unusable.
        for errno in [0, libc::ENOENT, libc::ESRCH] {
            assert!(super::passwd_end(errno).is_none(), "errno {errno}");
        }
        assert!(matches!(super::passwd_end(libc::EIO), Some(Err(_))));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn access_acl_writers_cannot_use_the_private_group_exception() {
        use std::os::unix::fs::PermissionsExt as _;

        let root = crate::test_tempdir();
        let path = root.path().join("acl-file");
        std::fs::write(&path, b"font-size = 17\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o664)).unwrap();
        let file = File::open(&path).unwrap();
        let metadata = file.metadata().unwrap();
        let other_user = if metadata.uid() == 1 { 2 } else { 1 };
        for (tag, id) in [
            (0x02u16, other_user),
            (0x08, metadata.gid().wrapping_add(1)),
        ] {
            for mask in [7u16, 5] {
                let mut entries = vec![
                    (0x01u16, 7u16, u32::MAX),
                    (0x04, 5, u32::MAX),
                    (0x10, mask, u32::MAX),
                    (0x20, 5, u32::MAX),
                ];
                entries.insert(if tag == 0x02 { 1 } else { 2 }, (tag, 7, id));
                let mut acl = 2u32.to_le_bytes().to_vec();
                for (tag, permissions, id) in entries {
                    acl.extend_from_slice(&tag.to_le_bytes());
                    acl.extend_from_slice(&permissions.to_le_bytes());
                    acl.extend_from_slice(&id.to_le_bytes());
                }
                // SAFETY: the descriptor and ACL buffer remain live for the call.
                let result = unsafe {
                    libc::fsetxattr(
                        file.as_raw_fd(),
                        c"system.posix_acl_access".as_ptr(),
                        acl.as_ptr().cast(),
                        acl.len(),
                        0,
                    )
                };
                if result != 0 {
                    let error = io::Error::last_os_error();
                    if error.raw_os_error() == Some(libc::EOPNOTSUPP) {
                        eprintln!("access ACLs are unsupported; skipped");
                        return;
                    }
                    panic!("install access ACL: {error}");
                }
                let metadata = file.metadata().unwrap();
                assert_eq!(metadata.mode() & 0o020 != 0, mask == 7);
                if mask == 7 {
                    assert!(!access_acl_allows_owner_write(&file, &metadata));
                    let error = crate::open_trusted_file_read(&path).unwrap_err();
                    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
                    assert!(error.to_string().contains("chmod go-w"), "{error}");
                } else {
                    assert!(crate::open_trusted_file_read(&path).is_ok(), "masked grant");
                }
            }
        }
    }
}
