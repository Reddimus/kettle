//! kettle's agent control plane — protocol, transport, discovery, and
//! client.
//!
//! This crate is UI-free and engine-free: it defines the versioned NDJSON wire
//! protocol ([`protocol`]), the local-IPC transport ([`transport`], a Unix
//! socket / Windows named pipe), the server discovery registry ([`discovery`]),
//! and a blocking [`client::Client`]. The GUI hosts the *server* side
//! (kettle-ui) over this transport; `kettle ctl` and `kettle mcp` (the bin)
//! host the client side. Keeping the protocol + transport here is the
//! forward-compat seam for the future `kettle-muxd` daemon
//! (docs/MUX-SERVER-DESIGN.md): the daemon can re-host the same server side and
//! no client changes.

pub mod activation;
pub mod agent_launch;
pub mod client;
pub mod discovery;
#[cfg(any(test, feature = "fuzzing"))]
pub mod fuzzing;
pub mod identity;
pub mod policy;
// Cross-process window-presence registry (Peacock accent dedupe). No
// endpoint, always on, best-effort — see the module docs.
pub mod presence;
pub mod process;
pub mod protocol;
pub mod schema;
pub mod show;
pub mod signing;
pub mod transport;

pub use client::{Client, CtlError};
pub use discovery::{RegistryEntry, registry_dir};
pub use policy::{AgentServer, CtlOverrides, CtlPolicy, SharedCtlPolicy};
pub use protocol::{Event, Request, Response, RpcError, error_codes};

#[cfg(unix)]
pub(crate) const MAX_UNIX_SOCKET_PATH_BYTES: usize = 100;

/// Validate both the native pathname bytes and the UTF-8 string handed to the
/// transport. Invalid UTF-8 expands during `to_string_lossy`, so checking only
/// the native length can still overflow `sockaddr_un.sun_path` after conversion.
#[cfg(unix)]
pub(crate) fn unix_socket_path_fits(path: &std::path::Path) -> bool {
    use std::os::unix::ffi::OsStrExt as _;

    path.as_os_str().as_bytes().len() <= MAX_UNIX_SOCKET_PATH_BYTES
        && path.to_string_lossy().len() <= MAX_UNIX_SOCKET_PATH_BYTES
}

#[cfg(unix)]
pub(crate) fn private_temp_socket_dir() -> std::path::PathBuf {
    private_temp_dir_from(&std::env::temp_dir())
}

#[cfg(unix)]
fn private_temp_dir_from(temp: &std::path::Path) -> std::path::PathBuf {
    let temp = if temp.is_absolute() {
        temp
    } else {
        std::path::Path::new("/tmp")
    };
    // SAFETY: geteuid has no preconditions.
    temp.join(format!("kettle-{}", unsafe { libc::geteuid() }))
}

#[cfg(unix)]
pub(crate) fn length_safe_unix_socket_path(
    file: &str,
    private_temp_dir: &std::path::Path,
) -> std::path::PathBuf {
    let candidate = private_temp_dir.join(file);
    if candidate.is_absolute() && unix_socket_path_fits(&candidate) {
        return candidate;
    }

    // TMPDIR is user-controlled and can itself be too long. Both activation
    // and discovery use this fixed, uid-private second fallback.
    let short = private_temp_dir_from(std::path::Path::new("/tmp")).join(file);
    assert!(
        unix_socket_path_fits(&short),
        "built-in Unix socket fallback exceeds sun_path"
    );
    short
}

pub(crate) fn stable_hash(bytes: impl IntoIterator<Item = u8>) -> u64 {
    bytes.into_iter().fold(0xcbf29ce484222325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    })
}

/// Whether a directory with these attributes is safe to hold a local-IPC
/// endpoint.
///
/// Two arrangements are safe, and the second is easy to miss:
///
/// - owned by us, without group/other writes unless sticky; or
/// - owned by root with the sticky bit set. That is the standard shared
///   temporary directory: world-writable, but the sticky bit stops one user
///   unlinking another's entries, which is exactly the property that matters.
///
/// Anything else -- notably a directory some other unprivileged user created at
/// kettle's predictable, uid-derived endpoint path -- is rejected.
///
/// Rejecting the sticky root would break every Linux system, where
/// `std::env::temp_dir()` IS `/tmp`. macOS does not show the failure, because
/// we own its per-user `$TMPDIR`.
#[cfg(unix)]
pub(crate) fn unix_dir_is_safe_for_endpoint(is_dir: bool, uid: u32, mode: u32) -> bool {
    if !is_dir {
        return false;
    }
    const S_ISVTX: u32 = 0o1000;
    // SAFETY: geteuid has no preconditions.
    if uid == unsafe { libc::geteuid() } {
        return mode & 0o022 == 0 || mode & S_ISVTX != 0;
    }
    uid == 0 && mode & S_ISVTX != 0
}

/// Verify `dir` is a directory safe to hold a control endpoint, creating it if
/// needed.
///
/// Weaker than [`ensure_private_dir`] on purpose. The control socket's parent
/// is whatever endpoint directory the caller resolved, which may be a shared
/// temp root this process legitimately cannot `chmod` -- macOS's per-user
/// `$TMPDIR` returns `EPERM` -- and which is not, and should not be, owned by
/// us. The attack this must stop is another local user pre-creating the
/// predictable, uid-derived endpoint directory and then removing or replacing
/// the socket inside it. See [`unix_dir_is_safe_for_endpoint`].
///
/// Unix-only: the Windows transport uses a named pipe, which has no directory
/// to secure, so an unconditional definition is dead code there and
/// `clippy -D warnings` rejects it.
#[cfg(unix)]
pub(crate) fn ensure_owned_dir(dir: &std::path::Path) -> std::io::Result<()> {
    // Make kettle's own ancestors private on the way in. `CtlServer::start`
    // binds the socket through here BEFORE `discovery::register` repairs
    // anything, so without this an agent-enabled launch on a fresh install
    // would bind under a 0775 `<base>/kettle` and leave a window in which a
    // group peer can rename the endpoint out of it.
    kettle_state::create_private_dirs(dir)?;
    {
        use std::os::unix::fs::MetadataExt as _;

        // No path-based chmod here. `create_private_dirs` above already set the
        // mode through a descriptor, and in the `<tmp>/kettle-<uid>` fallback a
        // path-based chmod is an attack primitive. Creating a NEW name in a
        // sticky /tmp is allowed, so a peer can plant that path as a symlink
        // to a directory they want narrowed. The helper skips the link (ELOOP),
        // but a chmod would follow it and narrow the target before the check
        // below rejects the bind. `symlink_metadata` sees the link itself, so a
        // symlink planted at this path is rejected rather than followed to a
        // directory its owner does control.
        let metadata = std::fs::symlink_metadata(dir)?;
        if !unix_dir_is_safe_for_endpoint(
            metadata.file_type().is_dir(),
            metadata.uid(),
            metadata.mode(),
        ) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "control socket directory {} must be owned by this user and writable by \
                     no one else (`chmod 700` it), or be a sticky directory owned by root",
                    dir.display()
                ),
            ));
        }
    }
    kettle_state::validate_private_file_parent(&dir.join(".kettle-endpoint-trust-check"))
}

pub(crate) fn ensure_private_dir(dir: &std::path::Path) -> std::io::Result<()> {
    kettle_state::create_private_dirs(dir)?;
    if !private_dir_is_valid(dir) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("control directory is not private: {}", dir.display()),
        ));
    }
    Ok(())
}

pub(crate) fn private_dir_is_valid(dir: &std::path::Path) -> bool {
    let Ok(metadata) = std::fs::symlink_metadata(dir) else {
        return false;
    };
    if !metadata.file_type().is_dir() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        // SAFETY: geteuid has no preconditions.
        metadata.uid() == unsafe { libc::geteuid() } && metadata.mode() & 0o077 == 0
    }
    #[cfg(windows)]
    {
        kettle_state::validate_private_directory(dir).is_ok()
    }
}

#[cfg(test)]
pub(crate) fn test_scratch_root() -> std::path::PathBuf {
    #[cfg(windows)]
    {
        std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(std::path::PathBuf::from)
            .expect("Windows tests require LOCALAPPDATA or USERPROFILE")
    }
    #[cfg(not(windows))]
    {
        std::env::temp_dir()
    }
}

#[cfg(test)]
mod private_directory_owner_tests {
    #[cfg(windows)]
    #[test]
    fn a_current_user_owned_directory_with_everyone_write_is_refused() {
        let root = kettle_test_support::private_tempdir("kettle-ctl-directory-dacl");
        let directory = root.path().join("control");
        super::ensure_private_dir(&directory).unwrap();
        assert!(super::private_dir_is_valid(&directory));
        let status = std::process::Command::new("icacls")
            .arg(&directory)
            .args(["/grant", "*S-1-1-0:(W)"])
            .status()
            .expect("grant Everyone write on the fixture");
        assert!(status.success());
        assert!(super::discovery::owned_by_current_user(&directory));
        assert!(
            !super::private_dir_is_valid(&directory),
            "a current-user owner does not make an Everyone-writable directory private"
        );
        assert!(super::ensure_private_dir(&directory).is_err());
    }

    #[test]
    fn discovery_and_presence_share_the_crate_privacy_helpers() {
        let discovery = include_str!("discovery.rs");
        let presence = include_str!("presence.rs");
        assert!(!discovery.contains("fn registry_dir_is_private"));
        assert!(!presence.contains("fn ensure_private_dir"));
        assert!(!presence.contains("fn private_dir_is_valid"));
        assert!(discovery.contains("crate::private_dir_is_valid"));
        assert!(presence.contains("crate::private_dir_is_valid"));
    }
}

/// The `002` umask regression, reproduced rather than reasoned about.
///
/// A permissive umask is process-wide, so these run in a re-executed child (the
/// same shape `kettle-state`'s restrictive-umask test uses) instead of racing
/// every other test in this binary.
#[cfg(all(test, unix))]
mod private_dir_chain_umask_tests {
    use super::{ensure_private_dir, test_scratch_root};
    use kettle_state::create_private_dirs;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::{Path, PathBuf};

    const CHILD_ENV: &str = "KETTLE_CTL_PERMISSIVE_UMASK_CHILD";

    fn mode_of(path: &Path) -> u32 {
        std::fs::symlink_metadata(path)
            .unwrap_or_else(|error| panic!("stat {}: {error}", path.display()))
            .permissions()
            .mode()
            & 0o7777
    }

    fn scratch(tag: &str) -> PathBuf {
        // Deliberately NOT named `kettle-…`: the scratch root stands in for a
        // conventional root, and a name the helper claims would make the test
        // assert against its own fixture.
        let root = test_scratch_root().join(format!(
            "ctl-umask-scratch-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        // The conventional root stands in for `$XDG_RUNTIME_DIR`: created
        // before the umask changes, and expected to survive untouched.
        std::fs::create_dir_all(&root).expect("scratch root");
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).expect("root mode");
        root
    }

    /// Make `root` a directory kettle would put its namespace in.
    ///
    /// `is_kettle_owned_dir_name` requires the parent to be an XDG base or the
    /// temp root, not merely that the name matches — a scratch directory is
    /// neither, so without this these tests would be asserting against a shape
    /// production never produces. Safe here: only the isolated child calls it,
    /// before any thread starts, exactly like the `umask` call below.
    fn make_base(root: &Path) {
        // SAFETY: single-threaded re-executed child, before any spawn.
        unsafe { std::env::set_var("XDG_STATE_HOME", root) };
    }

    fn in_child(name: &str, body: impl FnOnce()) {
        if std::env::var_os(CHILD_ENV).is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name, "--nocapture"])
                .env(CHILD_ENV, "1")
                .status()
                .expect("re-exec the test binary");
            assert!(status.success(), "permissive-umask child failed: {status}");
            return;
        }
        // SAFETY: only the isolated child reaches here, before it starts any
        // application threads.
        unsafe { libc::umask(0o002) };
        body();
    }

    #[test]
    fn a_permissive_umask_cannot_leave_kettles_own_directory_group_writable() {
        in_child(
            "private_dir_chain_umask_tests::\
             a_permissive_umask_cannot_leave_kettles_own_directory_group_writable",
            || {
                let root = scratch("create");
                make_base(&root);
                let owned = root.join("kettle");
                let leaf = owned.join("ctl");

                create_private_dirs(&leaf).expect("create the private chain");

                // The regression: this was 0775, and because kettle-state's
                // verifier walks ancestors, every private path under it failed.
                assert_eq!(mode_of(&owned), 0o700, "kettle's own directory");
                assert_eq!(mode_of(&leaf), 0o700, "the leaf");
                assert_eq!(
                    mode_of(&root),
                    0o755,
                    "the conventional root above kettle's directory is not ours to change"
                );
                let _ = std::fs::remove_dir_all(&root);
            },
        );
    }

    #[test]
    fn an_existing_group_writable_kettle_directory_is_repaired() {
        in_child(
            "private_dir_chain_umask_tests::\
             an_existing_group_writable_kettle_directory_is_repaired",
            || {
                let root = scratch("repair");
                make_base(&root);
                let owned = root.join("kettle");
                // Exactly what an earlier kettle left behind on a 002 umask.
                std::fs::create_dir_all(&owned).expect("pre-existing directory");
                std::fs::set_permissions(&owned, std::fs::Permissions::from_mode(0o775))
                    .expect("pre-existing mode");
                assert_eq!(mode_of(&owned), 0o775);

                ensure_private_dir(&owned.join("instances")).expect("ensure_private_dir");

                assert_eq!(
                    mode_of(&owned),
                    0o700,
                    "an installation that already ran must be repaired, not left broken"
                );
                let _ = std::fs::remove_dir_all(&root);
            },
        );
    }

    #[test]
    fn a_pre_existing_nested_chain_is_repaired_at_every_level() {
        in_child(
            "private_dir_chain_umask_tests::\
             a_pre_existing_nested_chain_is_repaired_at_every_level",
            || {
                let root = scratch("nested-repair");
                make_base(&root);
                let outer = root.join("kettle-1000");
                let middle = outer.join("state");
                let inner = middle.join("kettle");
                let leaf = inner.join("ctl");
                // Exactly what the OLD code left on a no-HOME machine.
                std::fs::create_dir_all(&leaf).expect("pre-existing chain");
                for path in [&outer, &middle, &inner, &leaf] {
                    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o775))
                        .expect("pre-existing mode");
                }

                create_private_dirs(&leaf).expect("repair the nested chain");

                for path in [&outer, &middle, &inner, &leaf] {
                    assert_eq!(
                        mode_of(path),
                        0o700,
                        "{} was left group-writable by the repair",
                        path.display()
                    );
                }
                let _ = std::fs::remove_dir_all(&root);
            },
        );
    }

    #[test]
    fn a_kettle_named_target_repairs_itself_not_just_its_ancestors() {
        in_child(
            "private_dir_chain_umask_tests::\
             a_kettle_named_target_repairs_itself_not_just_its_ancestors",
            || {
                let root = scratch("self-repair");
                make_base(&root);
                // `~/.config/kettle` is passed as the TARGET by the config
                // write-back and the update-check cache, not as a parent.
                let owned = root.join("kettle");
                std::fs::create_dir_all(&owned).expect("pre-existing directory");
                std::fs::set_permissions(&owned, std::fs::Permissions::from_mode(0o775))
                    .expect("pre-existing mode");

                create_private_dirs(&owned).expect("repair the target itself");

                assert_eq!(
                    mode_of(&owned),
                    0o700,
                    "a kettle-named target must repair itself, not only ancestors"
                );
                let _ = std::fs::remove_dir_all(&root);
            },
        );
    }

    /// A dotfile manager can make `~/.config/kettle` a symlink into its own
    /// repository. `O_NOFOLLOW` protects the FINAL component: a link there is
    /// skipped and left to the ownership checks at the call site, rather than
    /// having its target chmodded the way path-based `set_permissions` would.
    ///
    /// An ANCESTOR link resolves like any other path, so the real directory
    /// behind it is repaired. That secures the directory kettle actually uses,
    /// which is what a dotfile-managed tree wants, but it is not "never through
    /// a symlink".
    #[test]
    fn symlink_repair_skips_the_final_component_and_resolves_ancestors() {
        in_child(
            "private_dir_chain_umask_tests::\
             symlink_repair_skips_the_final_component_and_resolves_ancestors",
            || {
                let root = scratch("symlink");
                make_base(&root);
                let real = root.join("elsewhere");
                std::fs::create_dir_all(&real).expect("link target");
                std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o775))
                    .expect("target mode");
                let link = root.join("kettle");
                std::os::unix::fs::symlink(&real, &link).expect("symlink");

                // Not `let _`: a test that ignores the result also passes when
                // the helper simply fails, which proves nothing about symlinks.
                create_private_dirs(&link).expect("a symlinked target is skipped, not an error");

                assert_eq!(
                    mode_of(&real),
                    0o775,
                    "the repair followed a symlink and chmodded its target"
                );
                assert!(
                    std::fs::symlink_metadata(&link)
                        .expect("the link survives")
                        .file_type()
                        .is_symlink(),
                    "the repair replaced the symlink instead of leaving it alone"
                );

                // The same, one level up: `<root>/kettle` a real directory but
                // its parent a link. The walk repairs from the outermost
                // kettle-named component down, so an intermediate link is on
                // that path too.
                let inner_real = root.join("inner-real");
                std::fs::create_dir_all(inner_real.join("kettle")).expect("inner tree");
                std::fs::set_permissions(
                    inner_real.join("kettle"),
                    std::fs::Permissions::from_mode(0o775),
                )
                .expect("inner mode");
                let inner_link = root.join("inner-link");
                std::os::unix::fs::symlink(&inner_real, &inner_link).expect("inner symlink");
                make_base(&inner_link);
                create_private_dirs(&inner_link.join("kettle").join("ctl"))
                    .expect("an intermediate link resolves like any path");
                // O_NOFOLLOW protects the FINAL component only, so the real
                // directory behind an ancestor link IS repaired.
                assert_eq!(
                    mode_of(&inner_real.join("kettle")),
                    0o700,
                    "the real directory behind an ancestor link should be repaired"
                );
                assert!(
                    std::fs::symlink_metadata(&inner_link)
                        .expect("the inner link survives")
                        .file_type()
                        .is_symlink(),
                    "an intermediate symlink was replaced"
                );
                let _ = std::fs::remove_file(&link);
                let _ = std::fs::remove_dir_all(&root);
            },
        );
    }

    /// The no-`HOME` fallback nests two kettle-named directories:
    /// `discovery::registry_dir_from` ends at `<tmp>/kettle-<uid>/state/kettle/ctl`
    /// when `XDG_RUNTIME_DIR`, `XDG_STATE_HOME` and `HOME` are all unset. Fixing
    /// only the immediate parent leaves the OUTER one at the umask's mercy, and
    /// the verifier walks every ancestor — so that path would still be refused,
    /// with a message pointing at a directory the fix had already handled.
    #[test]
    fn every_kettle_named_ancestor_is_private_not_just_the_innermost() {
        in_child(
            "private_dir_chain_umask_tests::\
             every_kettle_named_ancestor_is_private_not_just_the_innermost",
            || {
                let root = scratch("nested");
                make_base(&root);
                let outer = root.join("kettle-1000");
                let middle = outer.join("state");
                let inner = middle.join("kettle");
                let leaf = inner.join("ctl");

                create_private_dirs(&leaf).expect("create the nested private chain");

                for path in [&outer, &middle, &inner, &leaf] {
                    assert_eq!(
                        mode_of(path),
                        0o700,
                        "{} must not be left group-writable",
                        path.display()
                    );
                }
                assert_eq!(mode_of(&root), 0o755, "the conventional root is untouched");
                let _ = std::fs::remove_dir_all(&root);
            },
        );
    }
}

#[cfg(all(test, unix))]
mod endpoint_dir_safety_tests {
    use super::unix_dir_is_safe_for_endpoint;
    use std::path::Path;

    const STICKY_WORLD_WRITABLE: u32 = 0o41777;
    const PLAIN_WORLD_WRITABLE: u32 = 0o40777;

    #[test]
    fn socket_fallback_is_absolute_when_tmpdir_is_relative_or_empty() {
        // SAFETY: geteuid has no preconditions.
        let namespace = format!("kettle-{}", unsafe { libc::geteuid() });
        let expected = Path::new("/tmp").join(&namespace);
        for temp in ["", "rel/tmp"] {
            assert_eq!(super::private_temp_dir_from(Path::new(temp)), expected);
        }
        assert_eq!(
            super::private_temp_dir_from(Path::new("/custom/tmp")),
            Path::new("/custom/tmp").join(namespace)
        );
    }

    #[test]
    fn socket_fallback_rejects_a_relative_candidate_that_fits() {
        let socket = "ctl-test.sock";
        // SAFETY: geteuid has no preconditions.
        let uid = unsafe { libc::geteuid() };
        let expected = Path::new("/tmp").join(format!("kettle-{uid}")).join(socket);
        assert_eq!(
            super::length_safe_unix_socket_path(socket, Path::new("rel/tmp")),
            expected
        );
    }

    #[test]
    fn an_existing_writable_endpoint_directory_is_rejected() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = kettle_test_support::private_tempdir("kettle-ctl-directory-mode-");
        let dir = root.join("custom-endpoints");
        std::fs::create_dir(&dir).unwrap();
        for mode in [0o777, 0o770] {
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).unwrap();
            assert!(
                super::ensure_owned_dir(&dir).is_err(),
                "a non-sticky writable directory must be rejected"
            );
        }
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o1777)).unwrap();
        super::ensure_owned_dir(&dir).expect("a sticky directory we own protects the endpoint");
    }

    #[test]
    fn a_private_endpoint_leaf_requires_safe_ancestors() {
        use std::os::unix::fs::PermissionsExt as _;

        let root = kettle_test_support::private_tempdir("kettle-ctl-ancestor-");
        let shared = root.join("shared");
        let leaf = shared.join("private");
        std::fs::create_dir_all(&leaf).unwrap();
        std::fs::set_permissions(&leaf, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(
            super::ensure_owned_dir(&leaf).is_err(),
            "a private endpoint leaf under a non-sticky writable ancestor must be rejected"
        );
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o1777)).unwrap();
        super::ensure_owned_dir(&leaf).expect("sticky ancestor protects the private leaf");
    }

    #[test]
    fn a_directory_we_own_is_safe() {
        // SAFETY: geteuid has no preconditions.
        let us = unsafe { libc::geteuid() };
        assert!(unix_dir_is_safe_for_endpoint(true, us, 0o40700));
        assert!(!unix_dir_is_safe_for_endpoint(
            true,
            us,
            PLAIN_WORLD_WRITABLE
        ));
    }

    // `std::env::temp_dir()` is `/tmp` on Linux: root-owned and world-writable,
    // but sticky, so no other user can unlink our socket. Rejecting this shape
    // would fail every kettle-ctl test on Linux but not on macOS, whose
    // per-user `$TMPDIR` we own.
    #[test]
    fn the_sticky_shared_temp_root_is_safe() {
        assert!(unix_dir_is_safe_for_endpoint(
            true,
            0,
            STICKY_WORLD_WRITABLE
        ));
    }

    // The actual attack: another unprivileged user pre-creates kettle's
    // predictable, uid-derived endpoint directory.
    #[test]
    fn a_directory_another_user_owns_is_rejected() {
        // SAFETY: geteuid has no preconditions.
        let squatter = unsafe { libc::geteuid() }.wrapping_add(1);
        assert!(!unix_dir_is_safe_for_endpoint(true, squatter, 0o40700));
        assert!(!unix_dir_is_safe_for_endpoint(
            true,
            squatter,
            STICKY_WORLD_WRITABLE
        ));
    }

    // Root-owned but NOT sticky means anyone may unlink our socket.
    #[test]
    fn a_root_owned_directory_without_the_sticky_bit_is_rejected() {
        assert!(!unix_dir_is_safe_for_endpoint(
            true,
            0,
            PLAIN_WORLD_WRITABLE
        ));
    }

    #[test]
    fn a_symlink_or_file_is_rejected() {
        // SAFETY: geteuid has no preconditions.
        let us = unsafe { libc::geteuid() };
        assert!(!unix_dir_is_safe_for_endpoint(false, us, 0o40700));
        assert!(!unix_dir_is_safe_for_endpoint(
            false,
            0,
            STICKY_WORLD_WRITABLE
        ));
    }
}
