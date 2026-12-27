//! Self-update for the macOS application bundle.
//!
//! Windows and Linux replace individual files inside an install prefix. macOS
//! cannot: the code signature seals `kettle.app` as a unit, so a bundle caught
//! half-way through a file-by-file update is one Gatekeeper rejects outright.
//! On Linux a half-applied update still runs the old binary. Here it can mean
//! an app that will not launch at all.
//!
//! So the shape is stage, verify, swap. The replacement is extracted beside the
//! live bundle, checked with Apple's own tooling, and only then exchanged with
//! it in a single atomic operation. Nothing ever writes into the bundle a user
//! is running.
//!
//! Two things make that practical, both verified against a real release
//! archive rather than assumed:
//!
//! - The stapled notarization ticket is `Contents/CodeResources`, an ordinary
//!   1.6 KiB file. It is not an extended attribute, so the plain `zip` reader
//!   this crate already links carries it through intact. `ditto` is needed to
//!   *build* the release archive, not to consume one.
//! - A bundle keeps its seal when renamed, so the staged copy can live under a
//!   scratch name and still verify before it is swapped in.

use std::fs::File;
use std::io::{Cursor, Read as _, Write as _};
use std::os::fd::AsRawFd as _;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::{Digest as _, Sha256};

use crate::feed::{
    AvailableUpdate, FeedClient, UpdateError, require_strict_upgrade, reverify_available_update,
};
use crate::install::{
    ArchivePaths, InstallDisposition, InstallOutcome, MAX_ARCHIVE_ENTRIES, MAX_UNPACKED_BYTES,
    ManagedInstall, unique_suffix, validate_archive_path, verify_sha256_bytes,
    zip_unix_mode_is_safe,
};
use crate::macos_provenance::{
    Leftover, MAX_REPORTED_LEFTOVERS, PREVIOUS_PREFIX, STAGED_PREFIX, Transaction,
    is_previous_name, load_reported, store_reported,
};
use crate::{UPDATE_PUBLIC_KEY, current_target};

/// Signing identity every official build carries.
///
/// Both are read back out of the signature rather than out of `Info.plist`,
/// because a plist is just a file in the bundle and the signature is not.
const BUNDLE_IDENTIFIER: &str = "org.kettle.terminal";
const TEAM_IDENTIFIER: &str = crate::APPLE_TEAM_IDENTIFIER;

/// Both ship with macOS. `stapler` deliberately does not appear here: it
/// arrives with the Xcode command line tools, which an ordinary user has no
/// reason to have installed, so depending on it would make self-update work
/// only on developer machines.
const CODESIGN: &str = "/usr/bin/codesign";
const SPCTL: &str = "/usr/sbin/spctl";

/// `ditto -c -k --keepParent` puts the bundle at the archive root.
const ARCHIVE_ROOT: &str = "kettle.app";

fn resolve_state_root(
    xdg_state_home: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Result<PathBuf, UpdateError> {
    xdg_state_home
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            home.map(|home| PathBuf::from(home).join(".local/state"))
                .filter(|path| path.is_absolute())
        })
        .ok_or_else(|| {
            UpdateError::UnmanagedInstall(
                "neither XDG_STATE_HOME nor HOME is set, so there is nowhere private to \
                 hold the update lock"
                    .to_string(),
            )
        })
}

/// Where per-install update locks live, under the user's private state
/// directory.
///
/// Deliberately *not* beside the bundle. `/Applications` is group-writable, and
/// the lock helper refuses, correctly, to create a private file in a directory
/// an untrusted principal can write. A lock file there would also be litter in
/// a directory that is not ours.
fn update_lock_path(bundle: &Path, state_root: &Path) -> Result<PathBuf, UpdateError> {
    let directory = state_root.join("kettle");
    kettle_state::create_private_dirs(&directory)?;
    // One lock per install: two bundles on the same machine should not
    // serialize against each other, and the name must not leak the path.
    //
    // Callers pass a canonical path. Two spellings of the same bundle would
    // otherwise hash differently and take different locks, which is the one way
    // this scheme can silently stop providing mutual exclusion.
    let digest = hex::encode(&Sha256::digest(bundle.as_os_str().as_encoded_bytes())[..8]);
    Ok(directory.join(format!("update-{digest}.lock")))
}

/// Absent any of these, the archive is not a kettle bundle and extraction fails
/// before anything is swapped. `CodeResources` is the stapled ticket; without it
/// the replacement would install and then fail Gatekeeper on first launch.
const MANDATORY_ENTRIES: [&str; 5] = [
    "Contents/MacOS/kettle",
    "Contents/MacOS/kettle-media-worker",
    "Contents/Info.plist",
    "Contents/CodeResources",
    "Contents/_CodeSignature/CodeResources",
];

/// What a bundle's signature claims about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SignedIdentity {
    pub(crate) identifier: String,
    pub(crate) team: String,
}

impl SignedIdentity {
    /// How to describe this identity in a refusal.
    ///
    /// `codesign` prints the literal `not set` as the team of an ad-hoc
    /// signature, which is what a locally built app has. Interpolating that
    /// verbatim produces "by team not set", so name the actual situation.
    fn describe(&self) -> String {
        if self.team == "not set" || self.team == "-" {
            return format!("ad-hoc signed as {}, with no Developer ID", self.identifier);
        }
        format!("signed as {} by team {}", self.identifier, self.team)
    }
}

/// Checks Apple applies to a bundle.
///
/// This is a trait so tests can substitute it. Neither CI nor a unit test can
/// notarize a synthesized fixture, so the real implementation would reject
/// every test bundle and the staging, swap, and rollback paths would be
/// untestable. The real tooling is exercised by the live macOS release check
/// against a genuinely published archive.
pub(crate) trait SealVerifier {
    /// Read the identity a bundle's signature asserts, and confirm the
    /// signature itself is intact. With `directory`, resolve the bundle from
    /// that held directory in the verifier subprocess.
    fn identity(
        &self,
        bundle: &Path,
        directory: Option<&File>,
    ) -> Result<SignedIdentity, UpdateError>;

    /// Confirm Apple notarized *this* bundle. Separate from [`Self::identity`]
    /// because the two are needed at different strictnesses.
    fn notarized(&self, bundle: &Path, directory: Option<&File>) -> Result<(), UpdateError>;
}

/// The real checks, via the two tools macOS ships.
pub(crate) struct AppleSeal;

impl SealVerifier for AppleSeal {
    fn identity(
        &self,
        bundle: &Path,
        directory: Option<&File>,
    ) -> Result<SignedIdentity, UpdateError> {
        let verified = run(
            CODESIGN,
            &["--verify", "--deep", "--strict", "--"],
            bundle,
            directory,
        )?;
        if !verified.status {
            return Err(UpdateError::UnmanagedInstall(format!(
                "the signature on {} is not intact: {}",
                bundle.display(),
                first_line(&verified.stderr)
            )));
        }
        // `codesign -d` reports on stderr, not stdout.
        let described = run(CODESIGN, &["-dvvv", "--"], bundle, directory)?;
        if !described.status {
            return Err(UpdateError::UnmanagedInstall(format!(
                "{} is not signed: {}",
                bundle.display(),
                first_line(&described.stderr)
            )));
        }
        parse_identity(&described.stderr).ok_or_else(|| {
            UpdateError::UnmanagedInstall(format!(
                "{} carries no bundle identifier and team",
                bundle.display()
            ))
        })
    }

    fn notarized(&self, bundle: &Path, directory: Option<&File>) -> Result<(), UpdateError> {
        let assessed = run(
            SPCTL,
            &["--assess", "--type", "execute", "--"],
            bundle,
            directory,
        )?;
        if assessed.status {
            return Ok(());
        }
        // Re-signing a bundle changes its cdhash, which orphans the stapled
        // ticket but leaves `codesign --verify` happy. Only this check notices.
        Err(UpdateError::UnsafeArchive(format!(
            "{} is not notarized: {}",
            bundle.display(),
            first_line(&assessed.stderr)
        )))
    }
}

struct ToolOutput {
    status: bool,
    stderr: String,
}

fn run(
    tool: &str,
    args: &[&str],
    bundle: &Path,
    directory: Option<&File>,
) -> Result<ToolOutput, UpdateError> {
    let mut command = Command::new(tool);
    command.args(args).arg(bundle);
    if let Some(directory) = directory {
        run_in(&mut command, directory);
    }
    let output = command.output().map_err(|error| {
        UpdateError::Io(std::io::Error::other(format!(
            "could not run {tool}: {error}"
        )))
    })?;
    Ok(ToolOutput {
        status: output.status.success(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

/// Start `command` in `directory`, so it resolves relative paths against the
/// held directory rather than against a pathname someone could rename.
///
/// The caller keeps `directory` open until the command has finished.
fn run_in(command: &mut Command, directory: &File) {
    use std::os::unix::process::CommandExt as _;
    let fd = directory.as_raw_fd();
    // SAFETY: the caller keeps the descriptor open through output(), and
    // fchdir is async-signal-safe. Only the child changes its working
    // directory.
    unsafe {
        command.pre_exec(move || {
            if libc::fchdir(fd) == 0 {
                Ok(())
            } else {
                Err(std::io::Error::last_os_error())
            }
        });
    }
}

fn first_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("no detail reported")
        .to_string()
}

/// Pull `Identifier=` and `TeamIdentifier=` out of `codesign -dvvv` output.
pub(crate) fn parse_identity(described: &str) -> Option<SignedIdentity> {
    let field = |key: &str| {
        described
            .lines()
            .find_map(|line| line.trim().strip_prefix(key).map(str::to_string))
    };
    let identifier = field("Identifier=")?;
    let team = field("TeamIdentifier=")?;
    if identifier.is_empty() || team.is_empty() {
        return None;
    }
    Some(SignedIdentity { identifier, team })
}

/// Reasons a bundle path is owned by something other than kettle's updater.
///
/// Each is a real layout a user can end up in, and each deserves a sentence
/// that says what to do instead of an `EACCES` from three frames down.
fn foreign_owner(bundle: &Path) -> Option<&'static str> {
    let path = bundle.to_string_lossy();
    if path.contains("/AppTranslocation/") {
        return Some(
            "this copy is running from a read-only translocated mount, which macOS does to \
             quarantined apps launched from Downloads; move kettle.app to /Applications and \
             open it once from there",
        );
    }
    if path.contains("/Cellar/") || path.contains("/Caskroom/") {
        return Some("this copy is managed by Homebrew; update it with `brew upgrade`");
    }
    None
}

/// Result of reading the bundle layout off an executable path.
///
/// Split from the ownership checks because it is pure path arithmetic with no
/// IO and no subprocesses, which lets startup use it without paying for a
/// signature verification.
enum BundleShape {
    Bundle(PathBuf),
    NotABundle,
    WrongExtension,
}

/// Walk `<bundle>.app/Contents/MacOS/kettle` back to the bundle.
fn enclosing_bundle(executable: &Path) -> BundleShape {
    let named = |path: Option<&Path>, expected: &str| {
        path.and_then(Path::file_name)
            .and_then(|name| name.to_str())
            .is_some_and(|name| name == expected)
    };
    let macos_dir = executable.parent();
    let contents_dir = macos_dir.and_then(Path::parent);
    let Some(bundle) = contents_dir.and_then(Path::parent) else {
        return BundleShape::NotABundle;
    };
    if !named(Some(executable), "kettle")
        || !named(macos_dir, "MacOS")
        || !named(contents_dir, "Contents")
    {
        return BundleShape::NotABundle;
    }
    if bundle.extension().and_then(|e| e.to_str()) != Some("app") {
        return BundleShape::WrongExtension;
    }
    BundleShape::Bundle(bundle.to_path_buf())
}

/// Bounds for deleting a staging or displaced bundle tree. A kettle.app holds a
/// few dozen entries; these leave two orders of magnitude of headroom while
/// still stopping a walk of something that is plainly not one of ours.
const CLEANUP_LIMITS: kettle_state::TreeRemovalLimits = kettle_state::TreeRemovalLimits {
    max_depth: 32,
    max_entries: 20_000,
};

/// May the sweep delete a leftover with this type and owner?
///
/// A name is not authority to delete. Anyone who can write the enclosing
/// directory can rename someone else's tree to look like our leftover, and a
/// recursive delete would then destroy it using rights they do not have.
/// Ownership is necessary in addition to a private transaction record.
fn leftover_is_removable(is_dir: bool, owner: u32, euid: u32) -> bool {
    is_dir && owner == euid
}

/// Drop update leftovers sitting beside a bundle, if this executable is in one.
///
/// Called at startup. A finished update leaves the bundle it displaced next to
/// the live one, because the process that performed the swap was still reading
/// its own resources out of it. A new process starting is the first moment
/// nothing is running from those bytes, so this is where they go.
///
/// Deliberately cheap: path arithmetic, one lock attempt, and one directory
/// read and bounded private transaction reads. No signature check.
///
/// Takes the update lock first, because otherwise two processes starting while
/// a third is mid-update would delete the staging directory out from under it.
/// A held lock means someone is working; leave their files alone and try again
/// next launch.
///
/// This does not prove that no *older* process is still running from the
/// displaced bundle. Nothing cheap can, and the same is true of the Linux path,
/// which replaces `bin/kettle` while older processes keep their mapped inode. A
/// pre-update window that later reads a resource it never opened may fail; the
/// remedy is to restart after updating.
pub(crate) fn sweep_leftovers_beside(executable: &Path) {
    let Ok(state_root) =
        resolve_state_root(std::env::var_os("XDG_STATE_HOME"), std::env::var_os("HOME"))
    else {
        return;
    };
    sweep_leftovers_beside_with_state_root(executable, &state_root);
}

fn sweep_leftovers_beside_with_state_root(executable: &Path, state_root: &Path) {
    // Canonicalize first. The lock is keyed by the bundle path, and
    // `locate_bundle_install` keys it from a canonical one, so skipping this
    // would let the sweep and a running update take two different locks and
    // stop excluding each other.
    let Ok(executable) = executable.canonicalize() else {
        return;
    };
    let BundleShape::Bundle(bundle) = enclosing_bundle(&executable) else {
        return;
    };
    let Some(parent) = bundle.parent() else {
        return;
    };
    let Ok(lock_path) = update_lock_path(&bundle, state_root) else {
        return;
    };
    sweep_locked(parent, &lock_path);
}

/// The locking half of the startup sweep, with the lock path supplied so tests
/// do not have to write into the real user state directory.
fn sweep_locked(parent: &Path, lock_path: &Path) {
    let lock = kettle_state::ExclusiveFileLock::try_acquire(lock_path);
    if !matches!(lock, Ok(Some(_))) {
        return;
    }
    sweep_interrupted_updates(parent, &lock_path.with_extension("transactions"));
}

/// Can this user create entries in `directory`?
///
/// `Permissions::readonly` answers a different question — whether *nobody* can
/// write — so it calls a root-owned `/Applications` writable for every user on
/// the machine. `access(2)` asks about the caller. The swap is still the
/// authority; this exists so the refusal arrives as a sentence rather than as
/// an `EACCES` from inside a rename.
fn writable(directory: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt as _;
    let Ok(path) = std::ffi::CString::new(directory.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: path is a NUL-terminated CString retained for access; W_OK is a valid mode.
    unsafe { libc::access(path.as_ptr(), libc::W_OK) == 0 }
}

/// [`writable`] for a held directory.
fn writable_held(directory: &File) -> bool {
    // SAFETY: the descriptor is open, "." is NUL-terminated, and W_OK is a
    // valid mode.
    unsafe { libc::faccessat(directory.as_raw_fd(), c".".as_ptr(), libc::W_OK, 0) == 0 }
}

/// Resolve the running executable to the bundle that owns it, and prove the
/// bundle is one of ours.
///
/// The other platforms read an installer-written marker file. macOS has no
/// installer — the documented install is dragging the app to Applications — and
/// a marker cannot be added inside the bundle without breaking its seal. So
/// ownership is proven by the signature instead, which is both already present
/// and considerably harder to forge than a JSON file.
///
/// Notarization is deliberately *not* required here, only a valid signature
/// with the right identity. Requiring it would strand exactly the installs that
/// most need an update, and what matters is that the bundle being installed is
/// notarized, which [`stage_verified_bundle`] enforces.
pub(crate) fn locate_bundle_install(
    executable: &Path,
    verifier: &dyn SealVerifier,
) -> Result<ManagedInstall, UpdateError> {
    let executable = executable.canonicalize().map_err(|error| {
        UpdateError::UnmanagedInstall(format!("cannot resolve {}: {error}", executable.display()))
    })?;

    let bundle = match enclosing_bundle(&executable) {
        BundleShape::Bundle(bundle) => bundle,
        BundleShape::NotABundle => {
            return Err(UpdateError::UnmanagedInstall(
                "expected an application bundle laid out as kettle.app/Contents/MacOS/kettle"
                    .to_string(),
            ));
        }
        BundleShape::WrongExtension => {
            return Err(UpdateError::UnmanagedInstall(
                "the enclosing directory is not an .app bundle".to_string(),
            ));
        }
    };
    if let Some(reason) = foreign_owner(&bundle) {
        return Err(UpdateError::UnmanagedInstall(reason.to_string()));
    }

    let identity = verifier.identity(&bundle, None)?;
    if identity.identifier != BUNDLE_IDENTIFIER || identity.team != TEAM_IDENTIFIER {
        // A locally built app is ad-hoc signed and lands here, which is the
        // same answer Windows and Linux give a `local-dev` marker.
        return Err(UpdateError::UnmanagedInstall(format!(
            "{} is {}, not an official kettle build; rebuild and reinstall it \
             from its source checkout",
            bundle.display(),
            identity.describe()
        )));
    }

    // The swap exchanges two entries in this directory, so that is what has to
    // be writable — not the bundle.
    let parent = bundle.parent().ok_or_else(|| {
        UpdateError::UnmanagedInstall("the bundle has no containing directory".to_string())
    })?;
    if !writable(parent) {
        return Err(UpdateError::UnmanagedInstall(format!(
            "{} is not writable by this user, so the update cannot be swapped in; \
             an app in /Applications normally needs an administrator account",
            parent.display()
        )));
    }

    // macOS has no marker file. The signed `Info.plist` is the closest
    // equivalent: it is the file whose identity the signature attests.
    let marker_path = bundle.join("Contents/Info.plist");
    Ok(ManagedInstall {
        prefix: bundle,
        executable,
        marker_path,
    })
}

/// A private directory to build the replacement bundle in.
///
/// Created `0700` and held open. Both properties matter, and for different
/// attacks. The mode stops anyone else writing into the tree between
/// verification and installation. The descriptor stops anyone redirecting the
/// work by renaming the directory itself, which is possible whenever the
/// enclosing directory is shared: `/Applications` is `drwxrwxr-x root:admin`,
/// so every administrator on the machine can rename entries in it.
struct Staging {
    path: PathBuf,
    directory: File,
    transaction: Transaction,
}

impl Staging {
    /// Create the staging directory beside `parent` and hold it open.
    fn create(parent: &Path, id: &str, records: &Path) -> Result<Self, UpdateError> {
        let path = parent.join(format!("{STAGED_PREFIX}{id}"));
        // 0700 up front rather than a later chmod: there must be no window in
        // which the directory exists and is writable by anyone else.
        let name = c_name(path.file_name().unwrap_or_default())?;
        let parent_fd = open_directory(parent)?;
        let mut transaction = Transaction::create(records, format!("{STAGED_PREFIX}{id}"))?;
        // SAFETY: parent_fd stays open and name is NUL-terminated for mkdirat.
        if unsafe { libc::mkdirat(parent_fd.as_raw_fd(), name.as_ptr(), 0o700) } != 0 {
            let error = std::io::Error::last_os_error();
            let _ = transaction.remove();
            return Err(UpdateError::Io(error));
        }
        let directory = open_directory_at(&parent_fd, &name)?;

        // `mkdirat` and `openat` are two calls, and in a shared parent someone
        // can rename ours aside between them and leave their own directory
        // under the name. Nobody can hand away ownership of a directory they
        // created, so our own uid plus the exact mode we asked for is proof
        // this is the one we made.
        if !staging_is_ours(&directory)? {
            return Err(UpdateError::UnsafeArchive(format!(
                "{} was replaced while it was being created",
                path.display()
            )));
        }
        // Mode bits and ACLs are independent on Darwin, so an inheritable write
        // ACE on the enclosing directory would leave this 0700 tree reachable
        // by whoever it names.
        kettle_state::clear_inherited_acl(&directory)?;

        require_empty_staging(&directory, &path)?;
        transaction.record_identity(&directory.metadata()?)?;

        // An advisory lock on the directory itself, held for as long as this
        // staging area exists. The sweep tries the same lock before deleting
        // anything, which makes "is someone using this?" a property of the
        // directory rather than of a lock file whose location depends on the
        // environment two processes happened to inherit.
        // SAFETY: directory owns this live fd; flock borrows it and the lock
        // is retained by the File stored in Staging.
        if unsafe { libc::flock(directory.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(UpdateError::Io(std::io::Error::last_os_error()));
        }

        directory.sync_all()?;
        parent_fd.sync_all()?;
        Ok(Self {
            path,
            directory,
            transaction,
        })
    }

    /// The staging pathname used by fixtures.
    #[cfg(test)]
    fn bundle(&self) -> PathBuf {
        self.path.join(ARCHIVE_ROOT)
    }

    /// Remove the staging tree through the descriptor held since creation.
    ///
    /// A recursive delete keyed on a pathname is a weapon. If someone renamed
    /// our directory aside and left something else under the name, deleting it
    /// would destroy their file on their behalf, using rights they do not have.
    /// The contents are removed through `self.directory`, which is the tree we
    /// made wherever it now sits, and the name itself is removed only while it
    /// still refers to that tree.
    fn discard(self) {
        let (Some(parent), Some(name)) = (self.path.parent(), self.path.file_name()) else {
            return;
        };
        let Ok(parent) = open_directory(parent) else {
            return;
        };
        if kettle_state::remove_directory_tree_at(&parent, name, &self.directory, CLEANUP_LIMITS)
            .and_then(|()| parent.sync_all())
            .is_ok()
        {
            let _ = self.transaction.remove();
        }
    }
}

/// Refuse a staging directory that already has entries.
///
/// Clearing an inherited ACL only governs children created afterwards: Darwin
/// applies an ACL when a file is made and never revisits it. Between `mkdirat`
/// and the clear, an inheritable ACE could have let somebody else create a
/// child that keeps its own grant. An empty directory at this point means every
/// later child inherits from an ACL-free parent and there is nothing to race.
/// Read through the descriptor, not the pathname, so the answer is about the
/// directory we hold.
fn require_empty_staging(directory: &File, path: &Path) -> Result<(), UpdateError> {
    if kettle_state::directory_is_empty(directory)? {
        return Ok(());
    }
    Err(UpdateError::UnsafeArchive(format!(
        "{} was not empty immediately after being created",
        path.display()
    )))
}

/// Is this open directory the private one we just created?
///
/// Ownership plus the exact mode is enough. Nobody can give away ownership of a
/// directory they created, so a tree that is ours and `0700` cannot have been
/// substituted by another user between `mkdirat` and `openat`.
fn staging_is_ours(directory: &File) -> Result<bool, UpdateError> {
    let stat = directory.metadata()?;
    Ok(stat.is_dir()
        && stat.uid() == rustix::process::geteuid().as_raw()
        && stat.mode() & 0o777 == 0o700)
}

fn c_name(name: &std::ffi::OsStr) -> Result<std::ffi::CString, UpdateError> {
    use std::os::unix::ffi::OsStrExt as _;
    std::ffi::CString::new(name.as_bytes())
        .map_err(|error| UpdateError::UnsafeArchive(error.to_string()))
}

fn open_directory(path: &Path) -> Result<File, UpdateError> {
    use std::os::unix::fs::OpenOptionsExt as _;
    Ok(std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?)
}

/// Open a subdirectory by name, relative to an already-open directory.
///
/// `O_NOFOLLOW` means a symlink planted under this name is an error rather
/// than a redirect, and resolving relative to `directory` means the lookup
/// cannot be moved by renaming any ancestor.
fn open_directory_at(directory: &File, name: &std::ffi::CStr) -> Result<File, UpdateError> {
    use std::os::fd::FromRawFd as _;
    // SAFETY: directory stays open and name is a NUL-terminated CStr
    // retained throughout openat.
    let fd = unsafe {
        libc::openat(
            directory.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(UpdateError::Io(std::io::Error::last_os_error()));
    }
    // SAFETY: Successful openat returned a new fd, whose sole ownership moves to File.
    Ok(unsafe { File::from_raw_fd(fd) })
}

/// Create a subdirectory if it is not already there, and open it.
fn ensure_directory_at(directory: &File, name: &std::ffi::CStr) -> Result<File, UpdateError> {
    // SAFETY: directory stays open and name is NUL-terminated for mkdirat.
    if unsafe { libc::mkdirat(directory.as_raw_fd(), name.as_ptr(), 0o755) } == 0 {
        // Flush the new entry into its parent now. Syncing only the leaf
        // directories at the end would let a power loss after the exchange
        // leave a live bundle missing `Contents` while its children survive,
        // which is an app that cannot launch.
        directory.sync_all()?;
    } else {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::EEXIST) {
            return Err(UpdateError::Io(error));
        }
    }
    let child = open_directory_at(directory, name)?;
    // SAFETY: child owns this live fd throughout fchmod.
    if unsafe { libc::fchmod(child.as_raw_fd(), 0o755) } != 0 {
        return Err(UpdateError::Io(std::io::Error::last_os_error()));
    }
    child.sync_all()?;
    Ok(child)
}

/// Create a new file relative to `directory`, failing if anything is there.
///
/// `O_EXCL` plus `O_NOFOLLOW` means this can only ever create a fresh regular
/// file at that name. It cannot be aimed at an existing file, and it cannot be
/// aimed through a symlink at somebody else's.
fn create_file_at(
    directory: &File,
    name: &std::ffi::CStr,
    mode: libc::mode_t,
) -> Result<File, UpdateError> {
    use std::os::fd::FromRawFd as _;
    // SAFETY: directory stays open and name is NUL-terminated; the O_CREAT
    // call supplies the promoted mode argument and returns a new fd on success.
    let fd = unsafe {
        libc::openat(
            directory.as_raw_fd(),
            name.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            libc::c_uint::from(mode),
        )
    };
    if fd < 0 {
        return Err(UpdateError::Io(std::io::Error::last_os_error()));
    }
    // SAFETY: Successful openat returned a new fd, whose sole ownership moves to File.
    let file = unsafe { File::from_raw_fd(fd) };
    // `openat` masks the mode with the umask, which would leave the bundle's
    // files at whatever the invoking shell happened to set. Say it exactly.
    // SAFETY: file owns this live fd throughout fchmod.
    if unsafe { libc::fchmod(file.as_raw_fd(), mode) } != 0 {
        return Err(UpdateError::Io(std::io::Error::last_os_error()));
    }
    Ok(file)
}

/// Create every component of `relative` as a directory under `root`, and open
/// the last one.
fn ensure_path(root: &File, relative: &Path) -> Result<File, UpdateError> {
    let mut current = root.try_clone()?;
    for component in relative.components() {
        let name = c_name(component.as_os_str())?;
        current = ensure_directory_at(&current, &name)?;
    }
    Ok(current)
}

fn read_archive_entry_bounded(
    entry: &mut impl std::io::Read,
    declared_size: u64,
    remaining: u64,
    path: &Path,
) -> Result<Vec<u8>, UpdateError> {
    let capacity = usize::try_from(declared_size)
        .map_err(|_| UpdateError::UnsafeArchive("entry is too large".into()))?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(capacity).map_err(|error| {
        UpdateError::Io(std::io::Error::other(format!(
            "could not reserve {capacity} bytes for {}: {error}",
            path.display()
        )))
    })?;
    let actual = std::io::Read::by_ref(entry)
        .take(remaining.saturating_add(1))
        .read_to_end(&mut bytes)? as u64;
    if actual != declared_size {
        return Err(UpdateError::UnsafeArchive(format!(
            "{} does not match its declared size ({declared_size} declared, {actual} extracted)",
            path.display()
        )));
    }
    Ok(bytes)
}

/// Extract a verified archive into a staging directory.
///
/// Every write is made relative to a descriptor rather than by pathname, with
/// `O_NOFOLLOW` and `O_EXCL` throughout, so neither a symlink in the archive
/// nor one planted on disk mid-extraction can move a write outside this tree.
/// The archive bytes are already authenticated by the signed manifest's
/// SHA-256 before this runs; these checks are about the filesystem, not the
/// contents.
fn extract_bundle_into(staging: &Staging, archive: &[u8]) -> Result<(), UpdateError> {
    let mut zip = zip::ZipArchive::new(Cursor::new(archive))?;
    if zip.len() > MAX_ARCHIVE_ENTRIES {
        return Err(UpdateError::UnsafeArchive(format!(
            "archive declares {} entries, more than the {MAX_ARCHIVE_ENTRIES} allowed",
            zip.len()
        )));
    }

    let mut seen = ArchivePaths::default();
    let mut unpacked: u64 = 0;
    let mut present: Vec<String> = Vec::new();

    for index in 0..zip.len() {
        let mut entry = zip.by_index(index)?;
        if entry.encrypted() {
            return Err(UpdateError::UnsafeArchive(
                "encrypted archive entry".to_string(),
            ));
        }
        let path = entry.enclosed_name().ok_or_else(|| {
            UpdateError::UnsafeArchive(String::from_utf8_lossy(entry.name_raw()).into_owned())
        })?;
        validate_archive_path(&path)?;

        let is_dir = entry.is_dir();
        if !zip_unix_mode_is_safe(entry.unix_mode(), is_dir) {
            return Err(UpdateError::UnsafeArchive(format!(
                "unsafe mode on {}",
                path.display()
            )));
        }
        seen.insert(&path, is_dir)?;

        // Everything must live under the single `kettle.app` root `ditto`
        // produces. Anything else is a differently shaped archive and not
        // something to guess at.
        let mut components = path.components();
        if components.next().and_then(|c| c.as_os_str().to_str()) != Some(ARCHIVE_ROOT) {
            return Err(UpdateError::UnsafeArchive(format!(
                "{} is outside the {ARCHIVE_ROOT} root",
                path.display()
            )));
        }
        let inside: PathBuf = components.collect();
        if inside.as_os_str().is_empty() {
            continue;
        }

        if is_dir {
            ensure_path(&staging.directory, &path)?;
            continue;
        }
        let declared_size = entry.size();
        let next_unpacked = unpacked.checked_add(declared_size).ok_or_else(|| {
            UpdateError::UnsafeArchive("archive unpacked size overflow".to_string())
        })?;
        if next_unpacked > MAX_UNPACKED_BYTES {
            return Err(UpdateError::UnsafeArchive(
                "archive expands beyond the accepted size".to_string(),
            ));
        }
        let bytes = read_archive_entry_bounded(
            &mut entry,
            declared_size,
            MAX_UNPACKED_BYTES - unpacked,
            &inside,
        )?;
        unpacked = next_unpacked;

        // Honour only the executable bit. Everything else is normalized, so an
        // archive cannot hand a file group- or world-writable permissions.
        let executable = entry.unix_mode().is_some_and(|mode| mode & 0o111 != 0);
        let mode: libc::mode_t = if executable { 0o755 } else { 0o644 };

        let directory = ensure_path(&staging.directory, path.parent().unwrap_or(Path::new("")))?;
        let name = c_name(path.file_name().unwrap_or_default())?;
        let mut file = create_file_at(&directory, &name, mode)?;
        file.write_all(&bytes)?;
        // Flush the contents and the mode before the exchange makes any of it
        // reachable, so a power loss cannot leave a live bundle whose binary
        // is present but not executable.
        file.sync_all()?;
        directory.sync_all()?;

        // `validate_archive_path` admits only `[A-Za-z0-9._-]` per component, so
        // a separator here is always `/` and needs no normalizing.
        present.push(inside.to_string_lossy().into_owned());
    }

    for mandatory in MANDATORY_ENTRIES {
        if !present.iter().any(|found| found == mandatory) {
            return Err(UpdateError::UnsafeArchive(format!(
                "the archive has no {mandatory}"
            )));
        }
    }
    staging.directory.sync_all()?;
    Ok(())
}

/// Extract, then refuse to go further unless Apple vouches for the result.
fn stage_verified_bundle(
    staging: &Staging,
    archive: &[u8],
    verifier: &dyn SealVerifier,
) -> Result<(), UpdateError> {
    extract_bundle_into(staging, archive)?;
    let bundle = Path::new(ARCHIVE_ROOT);
    let identity = verifier.identity(bundle, Some(&staging.directory))?;
    if identity.identifier != BUNDLE_IDENTIFIER || identity.team != TEAM_IDENTIFIER {
        return Err(UpdateError::UnsafeArchive(format!(
            "the downloaded bundle is signed as {} by team {}, not as an official kettle build",
            identity.identifier, identity.team
        )));
    }
    verifier.notarized(bundle, Some(&staging.directory))
}

/// Remove leftovers from interrupted and finished updates.
///
/// A finished update leaves a `.kettle-update-previous-` bundle behind.
/// That is by design: the running process still reads resources out of the
/// bundle it launched from, so the displaced copy is kept until a later run can
/// drop it safely. A crash before the swap leaves a `.kettle-update-staged-`
/// bundle, which was never live and is simply dropped.
///
/// Silent about anything it leaves. Every kettle process runs this, including
/// `--version` and each `kettle ctl` call, so a warning here would open the
/// stderr of every script that runs one (#951). Leftovers without a matching
/// record are [`tidy_leftovers_beside`]'s to prove or to name.
fn sweep_interrupted_updates(parent: &Path, records: &Path) {
    let Ok(parent_dir) = open_directory(parent) else {
        return;
    };
    let transactions = Transaction::load_all(records);
    let euid = rustix::process::geteuid().as_raw();
    for transaction in transactions {
        let mut pending = false;
        for name in transaction.names() {
            // Open the entry relative to the parent descriptor with O_NOFOLLOW,
            // then decide on what was opened. A symlink planted under the name is
            // an error here, and a swap after this point cannot change which tree
            // the removal below walks.
            let c_entry = c_name(std::ffi::OsStr::new(&name)).expect("validated transaction name");
            let candidate = match open_directory_at(&parent_dir, &c_entry) {
                Ok(candidate) => candidate,
                Err(UpdateError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                    continue;
                }
                Err(_) => {
                    pending = true;
                    continue;
                }
            };
            let Ok(metadata) = candidate.metadata() else {
                pending = true;
                continue;
            };
            if !leftover_is_removable(metadata.is_dir(), metadata.uid(), euid)
                || !transaction.matches(&name, &metadata)
            {
                continue;
            }
            // An in-flight staging directory holds an advisory lock on itself for
            // as long as it exists. Asking the directory beats asking a lock file,
            // because two processes can disagree about where lock files live if
            // they inherited different environments, and cannot disagree about
            // this. The lock stays held while the tree is removed.
            let free =
                // SAFETY: `candidate` is an open descriptor owned for this iteration.
                unsafe { libc::flock(candidate.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
            if !free {
                pending = true;
                continue;
            }
            let bundle_metadata = open_directory_at(
                &candidate,
                &c_name(std::ffi::OsStr::new(ARCHIVE_ROOT)).expect("constant bundle name"),
            )
            .and_then(|bundle| Ok(bundle.metadata()?))
            .ok();
            let bundle_matches = transaction.bundle_matches(bundle_metadata.as_ref());
            if bundle_metadata.is_some() && !bundle_matches {
                pending = true;
                continue;
            }
            // Without directory identity or a matching bundle, remove only an
            // empty directory. This also recovers a sweep interrupted after
            // deleting kettle.app but before deleting its enclosing directory.
            let limits = if transaction.has_identity() && bundle_matches {
                CLEANUP_LIMITS
            } else {
                kettle_state::TreeRemovalLimits {
                    max_depth: 0,
                    max_entries: 0,
                }
            };
            if kettle_state::remove_directory_tree_at(
                &parent_dir,
                std::ffi::OsStr::new(&name),
                &candidate,
                limits,
            )
            .is_err()
            {
                pending = true;
            }
        }
        if !pending && parent_dir.sync_all().is_ok() {
            let _ = transaction.remove();
        }
    }
}

/// Bounds a notice: a few full paths say what to look for and where.
const MAX_NOTICE_NAMES: usize = 8;

/// The most entries of the bundle's parent the tidy pass reads. An
/// `/Applications` holds a few hundred.
const MAX_PARENT_ENTRIES: usize = 16_384;

/// Removing only a directory that is already empty.
const EMPTY_ONLY: kettle_state::TreeRemovalLimits = kettle_state::TreeRemovalLimits {
    max_depth: 0,
    max_entries: 0,
};

/// Finish what the startup sweep had to leave beside the bundle, and describe
/// what is still there once.
///
/// The startup sweep removes only leftovers a private transaction record names.
/// A record can be missing for good: 5.6.0 and older wrote none, and the sweep
/// drops a record whose directory no longer matches it. Such a leftover would
/// otherwise stay forever, so this pass may remove a displaced bundle it can
/// prove is an earlier official build (see [`remove_provably_earlier_bundle`]),
/// and returns a notice naming every leftover still there that a previous
/// notice has not already named.
///
/// It runs a signature check and can produce a notice, so only the app and
/// `kettle update` call it, never the startup path every command shares.
pub(crate) fn tidy_leftovers_beside(executable: &Path) -> Option<String> {
    let state_root =
        resolve_state_root(std::env::var_os("XDG_STATE_HOME"), std::env::var_os("HOME")).ok()?;
    let running = semver::Version::parse(env!("CARGO_PKG_VERSION")).ok()?;
    tidy_leftovers_beside_with(executable, &state_root, &AppleSeal, &running)
}

fn tidy_leftovers_beside_with(
    executable: &Path,
    state_root: &Path,
    verifier: &dyn SealVerifier,
    running: &semver::Version,
) -> Option<String> {
    // Canonical for the same reason as the startup sweep: the lock is keyed by
    // the bundle path, and an update keys it from a canonical one.
    let executable = executable.canonicalize().ok()?;
    let BundleShape::Bundle(bundle) = enclosing_bundle(&executable) else {
        return None;
    };
    let parent = bundle.parent()?;
    let lock_path = update_lock_path(&bundle, state_root).ok()?;
    // An update in flight owns everything here until it finishes.
    let Ok(Some(_lock)) = kettle_state::ExclusiveFileLock::try_acquire(&lock_path) else {
        return None;
    };
    tidy_locked(parent, &lock_path, verifier, running)
}

fn tidy_locked(
    parent: &Path,
    lock_path: &Path,
    verifier: &dyn SealVerifier,
    running: &semver::Version,
) -> Option<String> {
    sweep_interrupted_updates(parent, &lock_path.with_extension("transactions"));
    let record = lock_path.with_extension("leftovers");
    let reported = load_reported(&record);
    let running_text = running.to_string();
    // A leftover this build already refused is refused again, so skip the
    // check. One an earlier build refused is checked again: this build may be
    // newer than the bundle the earlier one found too new to remove.
    let refused: &[Leftover] = if reported.checked_by == running_text {
        &reported.refused
    } else {
        &[]
    };
    let proof_root = lock_path.with_extension("proof");
    // A process that died during a proof left its bundle in quarantine: put
    // it back first, so a fresh proof decides what happens to it.
    let stranded = recover_quarantined(&proof_root)
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>();
    let (remaining, refused) = reclaim_leftovers(parent, &proof_root, verifier, running, refused);
    // A notice is due only for a leftover no earlier notice named. One the user
    // deleted just drops out of the record.
    let unreported = remaining
        .iter()
        .any(|leftover| !reported.leftovers.contains(leftover))
        || stranded
            .iter()
            .any(|path| !reported.stranded.contains(path));
    if (remaining != reported.leftovers
        || refused != reported.refused
        || stranded != reported.stranded
        || reported.checked_by != running_text)
        && let Err(error) = store_reported(&record, &running_text, &remaining, &refused, &stranded)
    {
        log::debug!("could not record the update leftover notice: {error}");
    }
    unreported.then(|| leftover_notice(parent, &remaining, &stranded))
}

/// Every update leftover beside the bundle that is still there after trying to
/// remove the provable ones, sorted, except an update's own staging directory
/// while it is in use; and, of those, the ones the proof refused.
///
/// A proof that could not run, because a tool failed to start or a file could
/// not be moved, is not a refusal: the next launch tries it again. A tool that
/// ran and rejected the bundle, such as a broken signature or a version that
/// is not one, refuses it like any other failed check.
fn reclaim_leftovers(
    parent: &Path,
    proof_root: &Path,
    verifier: &dyn SealVerifier,
    running: &semver::Version,
    already_refused: &[Leftover],
) -> (Vec<Leftover>, Vec<Leftover>) {
    let mut remaining = Vec::new();
    let mut refused = Vec::new();
    let Ok(parent_dir) = open_directory(parent) else {
        return (remaining, refused);
    };
    // List the directory held from here on, not whatever the path names next.
    let Ok(names) = kettle_state::directory_entry_names(&parent_dir, MAX_PARENT_ENTRIES) else {
        return (remaining, refused);
    };
    for name in &names {
        if remaining.len() == MAX_REPORTED_LEFTOVERS {
            break;
        }
        let Some(name) = name.to_str() else { continue };
        if !name.starts_with(STAGED_PREFIX) && !name.starts_with(PREVIOUS_PREFIX) {
            continue;
        }
        let Ok(c_entry) = c_name(std::ffi::OsStr::new(name)) else {
            continue;
        };
        let candidate = match open_directory_at(&parent_dir, &c_entry) {
            Ok(candidate) => candidate,
            Err(UpdateError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                continue;
            }
            // A link or a file under the name: name it, never follow or touch
            // it. The identity only keys the notice record.
            Err(_) => {
                if let Ok(metadata) = std::fs::symlink_metadata(parent.join(name)) {
                    remaining.push(Leftover::of(name, &metadata));
                }
                continue;
            }
        };
        let Ok(metadata) = candidate.metadata() else {
            continue;
        };
        // A staging directory holds this lock for as long as an update is
        // using it, whatever lock file that update resolved. Held through
        // removal.
        // SAFETY: `candidate` is an open descriptor owned for this iteration.
        if unsafe { libc::flock(candidate.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            continue;
        }
        let leftover = Leftover::of(name, &metadata);
        // Proof costs a signature check. One that refused this exact
        // directory refuses it again, so do not repeat it at every launch.
        if already_refused.contains(&leftover) {
            refused.push(leftover.clone());
        } else {
            match remove_provably_earlier_bundle(
                parent,
                &parent_dir,
                name,
                &candidate,
                proof_root,
                verifier,
                running,
            ) {
                Ok(true) => continue,
                Ok(false) => refused.push(leftover.clone()),
                Err(UpdateError::Io(error)) => {
                    log::debug!("will check update leftover {name} again: {error}");
                }
                Err(error) => {
                    log::debug!("left update leftover {name} in place: {error}");
                    refused.push(leftover.clone());
                }
            }
        }
        remaining.push(leftover);
    }
    remaining.sort();
    refused.sort();
    (remaining, refused)
}

/// Remove an unrecorded displaced bundle if it is provably an earlier official
/// kettle, and report whether it did.
///
/// A name is not authority to delete (see [`leftover_is_removable`]), and
/// without a transaction record nothing shows an update made this directory.
/// What can be shown is what it holds, and that only someone with this user's
/// rights could have changed it:
///
/// - the name is a displaced bundle's, `.kettle-update-previous-<id>`;
/// - the directory is this user's, mode exactly `0700` and without an extended
///   ACL, as every update since 5.6.0 creates it. Nobody else can reach inside,
///   whoever renamed the directory to where it now sits;
/// - it holds exactly one entry, a `kettle.app` directory of this user's;
/// - that bundle's signature is intact and names kettle's bundle identifier
///   and team, as [`locate_bundle_install`] requires of the live install;
/// - its signed `Info.plist` records a version older than this build.
///
/// `codesign` resolves a bundle by pathname, more than once per check, and
/// every pathname here runs through the shared parent, where an administrator
/// can rename entries. So the bundle is first moved, through the held
/// directory, into a fresh private directory under this user's state root
/// ([`quarantine_bundle`]), and checked and removed there. Every directory on
/// that path belongs to this user or root and nobody else may write it, so
/// only root or this user could swap the bundle while `codesign` and
/// PlistBuddy read it, and its identity is checked against the held
/// descriptor before and after. A bundle that fails goes back where it was.
///
/// The worst a wrong answer can cost is an obsolete official kettle the user
/// owned, not anyone's data. Everything else stays where it is, and the caller
/// names it instead.
fn remove_provably_earlier_bundle(
    parent_path: &Path,
    parent_dir: &File,
    name: &str,
    candidate: &File,
    proof_root: &Path,
    verifier: &dyn SealVerifier,
    running: &semver::Version,
) -> Result<bool, UpdateError> {
    if !is_previous_name(name) {
        return Ok(false);
    }
    // The bundle goes first and the folder after it; a parent this user cannot
    // write would keep the folder, emptied, so leave both.
    if !writable_held(parent_dir) {
        return Ok(false);
    }
    let euid = rustix::process::geteuid().as_raw();
    let metadata = candidate.metadata()?;
    if !metadata.is_dir() || metadata.uid() != euid || metadata.mode() & 0o7777 != 0o700 {
        return Ok(false);
    }
    if kettle_state::has_extended_acl(candidate)? {
        return Ok(false);
    }
    match kettle_state::directory_entry_names(candidate, 1) {
        Ok(names) if matches!(names.as_slice(), [only] if only == ARCHIVE_ROOT) => {}
        Ok(_) => return Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::InvalidData => return Ok(false),
        Err(error) => return Err(error.into()),
    }
    let bundle_name = c_name(std::ffi::OsStr::new(ARCHIVE_ROOT))?;
    let bundle = open_directory_at(candidate, &bundle_name)?;
    let bundle_metadata = bundle.metadata()?;
    if !bundle_metadata.is_dir() || bundle_metadata.uid() != euid {
        return Ok(false);
    }
    let origin = parent_path.join(name);
    let Some(quarantine) = quarantine_bundle(candidate, &bundle, proof_root, &origin)? else {
        return Ok(false);
    };
    let proven = (|| -> Result<bool, UpdateError> {
        let path = quarantine.path.join(ARCHIVE_ROOT);
        let identity = verifier.identity(&path, None)?;
        if identity.identifier != BUNDLE_IDENTIFIER || identity.team != TEAM_IDENTIFIER {
            return Ok(false);
        }
        let version = read_bundle_version(&path.join("Contents/Info.plist"))?;
        // Precedence, not `Ord`: build metadata does not make a release older.
        Ok(version.cmp_precedence(running) == std::cmp::Ordering::Less)
    })();
    // Whatever the checks read must still be the bundle the held descriptor
    // names, or they proved nothing about it.
    let unchanged = require_live_bundle_identity(
        &bundle,
        &quarantine.directory,
        std::ffi::OsStr::new(ARCHIVE_ROOT),
    )
    .is_ok();
    match proven {
        Ok(true) if unchanged => {
            kettle_state::remove_directory_tree_at(
                &quarantine.directory,
                std::ffi::OsStr::new(ARCHIVE_ROOT),
                &bundle,
                CLEANUP_LIMITS,
            )?;
            quarantine.discard();
            kettle_state::remove_directory_tree_at(
                parent_dir,
                std::ffi::OsStr::new(name),
                candidate,
                EMPTY_ONLY,
            )?;
            parent_dir.sync_all()?;
            Ok(true)
        }
        outcome => {
            let held_at = quarantine.path.display().to_string();
            if unchanged {
                quarantine.restore(candidate, &bundle_name)?;
            }
            match outcome {
                Err(error) => Err(error),
                Ok(_) if unchanged => Ok(false),
                // Leave whatever is there now where it is, and say where.
                Ok(_) => Err(UpdateError::Transaction(format!(
                    "the bundle held in {held_at} changed while it was being verified"
                ))),
            }
        }
    }
}

/// A fresh private directory holding a bundle while it is verified.
struct Quarantine {
    root: File,
    name: std::ffi::CString,
    path: PathBuf,
    directory: File,
}

/// Where a quarantined bundle came from, written beside it before it moves,
/// so a later pass can put back a bundle a process that died left there.
#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Origin {
    folder: String,
    device: u64,
    inode: u64,
}

const ORIGIN_RECORD: &str = "origin.json";
const MAX_ORIGIN_BYTES: u64 = 4096;

impl Quarantine {
    /// Put the bundle back in the folder it came from, and drop the directory.
    fn restore(self, candidate: &File, bundle_name: &std::ffi::CStr) -> Result<(), UpdateError> {
        rename_between(&self.directory, bundle_name, candidate, bundle_name)?;
        self.discard();
        Ok(())
    }

    /// Put the bundle back in the folder its origin record names, but only
    /// into that same folder, still this user's private, empty `0700` one.
    fn return_to_origin(self) -> Result<(), UpdateError> {
        let file = kettle_state::open_trusted_file_read(&self.path.join(ORIGIN_RECORD))?;
        let metadata = file.metadata()?;
        let euid = rustix::process::geteuid().as_raw();
        if metadata.uid() != euid
            || metadata.mode() & 0o7777 != 0o600
            || metadata.len() > MAX_ORIGIN_BYTES
        {
            return Err(UpdateError::Transaction(
                "invalid quarantine origin record".into(),
            ));
        }
        let mut bytes = Vec::new();
        (&file).take(MAX_ORIGIN_BYTES).read_to_end(&mut bytes)?;
        let origin: Origin = serde_json::from_slice(&bytes)?;
        let folder = Path::new(&origin.folder);
        let (Some(parent), Some(name)) = (folder.parent(), folder.file_name()) else {
            return Err(UpdateError::Transaction(
                "invalid quarantine origin record".into(),
            ));
        };
        if !folder.is_absolute() || !name.to_str().is_some_and(is_previous_name) {
            return Err(UpdateError::Transaction(
                "invalid quarantine origin record".into(),
            ));
        }
        let parent = open_directory(parent)?;
        let leftover = open_directory_at(&parent, &c_name(name)?)?;
        let held = leftover.metadata()?;
        if (held.dev(), held.ino()) != (origin.device, origin.inode)
            || held.uid() != euid
            || held.mode() & 0o7777 != 0o700
            || kettle_state::has_extended_acl(&leftover)?
            || !kettle_state::directory_is_empty(&leftover)?
        {
            return Err(UpdateError::Transaction(format!(
                "{} is no longer the folder the bundle came from",
                folder.display()
            )));
        }
        let bundle_name = c_name(std::ffi::OsStr::new(ARCHIVE_ROOT))?;
        rename_between(&self.directory, &bundle_name, &leftover, &bundle_name)?;
        self.discard();
        Ok(())
    }

    /// Remove the directory and its origin record, which only succeeds once
    /// nothing else is left in it.
    fn discard(self) {
        let record = c"origin.json";
        // SAFETY: the held directory and the NUL-terminated name are valid.
        unsafe { libc::unlinkat(self.directory.as_raw_fd(), record.as_ptr(), 0) };
        let name = std::ffi::OsStr::from_bytes(self.name.as_bytes());
        let _ =
            kettle_state::remove_directory_tree_at(&self.root, name, &self.directory, EMPTY_ONLY);
    }
}

/// Put back the bundles quarantine still holds, which only a process that
/// died, or a restore that failed, leaves there, and remove empty quarantine
/// directories. Returns where each bundle that could not go back now is, for
/// the notice; nothing in quarantine is ever deleted without a fresh proof.
fn recover_quarantined(proof_root: &Path) -> Vec<PathBuf> {
    let mut stranded = Vec::new();
    let Ok(root) = open_directory(proof_root) else {
        return stranded;
    };
    let Ok(names) = kettle_state::directory_entry_names(&root, MAX_REPORTED_LEFTOVERS) else {
        return stranded;
    };
    for name in names {
        let Ok(c_entry) = c_name(&name) else { continue };
        let (Ok(directory), Ok(root)) = (open_directory_at(&root, &c_entry), root.try_clone())
        else {
            continue;
        };
        if !staging_is_ours(&directory).unwrap_or(false) {
            continue;
        }
        let quarantine = Quarantine {
            root,
            name: c_entry,
            path: proof_root.join(&name),
            directory,
        };
        // Name what cannot be read rather than read it as empty: an empty
        // directory is discarded with its origin record.
        let Ok(entries) = kettle_state::directory_entry_names(&quarantine.directory, 4) else {
            let bundle = quarantine.path.join(ARCHIVE_ROOT);
            stranded.push(if bundle.exists() {
                bundle
            } else {
                quarantine.path.clone()
            });
            continue;
        };
        if !entries.iter().any(|entry| entry == ARCHIVE_ROOT) {
            if entries.iter().all(|entry| entry == ORIGIN_RECORD) {
                quarantine.discard();
            } else {
                stranded.push(quarantine.path.clone());
            }
            continue;
        }
        let bundle = quarantine.path.join(ARCHIVE_ROOT);
        if let Err(error) = quarantine.return_to_origin() {
            log::debug!("cannot return {} to its folder: {error}", bundle.display());
            stranded.push(bundle);
        }
    }
    stranded.sort();
    stranded
}

/// Move `bundle`, held inside `candidate`, into a fresh private directory under
/// `proof_root`, recording `origin` beside it first, or `None` when that cannot
/// be done safely: the state root is on another volume, or a directory on its
/// path is one someone else can write. Nothing moves in either case.
fn quarantine_bundle(
    candidate: &File,
    bundle: &File,
    proof_root: &Path,
    origin: &Path,
) -> Result<Option<Quarantine>, UpdateError> {
    kettle_state::create_private_dirs(proof_root)?;
    let root = open_directory(proof_root)?;
    let candidate_metadata = candidate.metadata()?;
    if root.metadata()?.dev() != candidate_metadata.dev() {
        return Ok(None);
    }
    let Some(folder) = origin.to_str() else {
        return Ok(None);
    };
    let name = c_name(std::ffi::OsStr::new(&unique_suffix()))?;
    // SAFETY: `root` stays open and `name` is NUL-terminated for mkdirat.
    if unsafe { libc::mkdirat(root.as_raw_fd(), name.as_ptr(), 0o700) } != 0 {
        return Err(UpdateError::Io(std::io::Error::last_os_error()));
    }
    let directory = match open_directory_at(&root, &name) {
        Ok(directory) => directory,
        Err(error) => {
            // SAFETY: `root` stays open and `name` is NUL-terminated; this
            // removes only the empty directory just made.
            unsafe { libc::unlinkat(root.as_raw_fd(), name.as_ptr(), libc::AT_REMOVEDIR) };
            return Err(error);
        }
    };
    let path = proof_root.join(std::ffi::OsStr::from_bytes(name.as_bytes()));
    let quarantine = Quarantine {
        root,
        name,
        path,
        directory,
    };
    // Every directory from `/` to this one must be this user's or root's and
    // writable by nobody else, or the paths below are no safer than the
    // shared parent's.
    let private = staging_is_ours(&quarantine.directory)
        .map(|ours| ours && kettle_state::validate_trusted_directory(&quarantine.path).is_ok());
    let recorded = private.and_then(|private| {
        if !private {
            return Ok(false);
        }
        let record = serde_json::to_vec(&Origin {
            folder: folder.to_string(),
            device: candidate_metadata.dev(),
            inode: candidate_metadata.ino(),
        })?;
        Ok(kettle_state::atomic_create_new(
            &quarantine.path.join(ORIGIN_RECORD),
            &record,
            kettle_state::AtomicWriteOptions::PRIVATE,
        )?)
    });
    match recorded {
        Ok(true) => {}
        Ok(false) => {
            quarantine.discard();
            return Ok(None);
        }
        Err(error) => {
            quarantine.discard();
            return Err(error);
        }
    }
    let bundle_name = c_name(std::ffi::OsStr::new(ARCHIVE_ROOT))?;
    if let Err(error) = rename_between(candidate, &bundle_name, &quarantine.directory, &bundle_name)
    {
        quarantine.discard();
        return Err(error);
    }
    if require_live_bundle_identity(
        bundle,
        &quarantine.directory,
        std::ffi::OsStr::new(ARCHIVE_ROOT),
    )
    .is_err()
    {
        // What moved is not what was checked; put it back untouched.
        quarantine.restore(candidate, &bundle_name)?;
        return Ok(None);
    }
    Ok(Some(quarantine))
}

/// `renameat` between two held directories, never replacing an entry.
fn rename_between(
    from: &File,
    from_name: &std::ffi::CStr,
    to: &File,
    to_name: &std::ffi::CStr,
) -> Result<(), UpdateError> {
    unsafe extern "C" {
        fn renameatx_np(
            fromfd: libc::c_int,
            from: *const libc::c_char,
            tofd: libc::c_int,
            to: *const libc::c_char,
            flags: libc::c_uint,
        ) -> libc::c_int;
    }
    const RENAME_EXCL: libc::c_uint = 0x0000_0004;
    // SAFETY: both descriptors stay open and both names are NUL-terminated
    // for the duration of the call.
    if unsafe {
        renameatx_np(
            from.as_raw_fd(),
            from_name.as_ptr(),
            to.as_raw_fd(),
            to_name.as_ptr(),
            RENAME_EXCL,
        )
    } != 0
    {
        return Err(UpdateError::Io(std::io::Error::last_os_error()));
    }
    Ok(())
}

/// The notice for leftovers kettle will not remove: where they are, and that
/// deleting them by hand is safe.
fn leftover_notice(parent: &Path, leftovers: &[Leftover], stranded: &[String]) -> String {
    // The notice goes to a terminal. Anyone who can write the parent chose the
    // names, so show them with everything but printable ASCII escaped. The
    // parent is the user's own install path and may hold any letter, so it only
    // loses control and bidirectional formatting characters, which could
    // carry an escape sequence or reorder the text.
    let escaped = |text: &str, shown: &dyn Fn(char) -> bool| {
        text.chars()
            .flat_map(|character| {
                let keep = shown(character);
                let escape = (!keep).then(|| character.escape_unicode());
                keep.then_some(character)
                    .into_iter()
                    .chain(escape.into_iter().flatten())
            })
            .collect::<String>()
    };
    let ascii = |character: char| character.is_ascii_graphic() || character == ' ';
    let letters = |character: char| {
        !character.is_control()
            && !matches!(
                character,
                '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
            )
    };
    let parent_shown = escaped(&parent.display().to_string(), &letters);
    let mut named = leftovers
        .iter()
        .take(MAX_NOTICE_NAMES)
        .map(|leftover| format!("{parent_shown}/{}", escaped(&leftover.name, &ascii)))
        .collect::<Vec<_>>()
        .join(", ");
    if leftovers.len() > MAX_NOTICE_NAMES {
        named.push_str(&format!(
            ", and {} more in {parent_shown}",
            leftovers.len() - MAX_NOTICE_NAMES,
        ));
    }
    let mut notice = String::new();
    if !leftovers.is_empty() {
        notice.push_str(&format!(
            "Kettle left these folders from earlier updates beside the app because it \
             cannot prove they hold only its own old builds: {named}. Kettle does not use \
             them. Unless you put something there yourself, they are safe to delete by hand. "
        ));
    }
    if !stranded.is_empty() {
        let held = stranded
            .iter()
            .take(MAX_NOTICE_NAMES)
            .map(|path| escaped(path, &letters))
            .collect::<Vec<_>>()
            .join(", ");
        notice.push_str(&format!(
            "Kettle moved these bundles aside to check them and could not put them back: \
             {held}. It has not deleted them; move them back or delete them by hand. "
        ));
    }
    notice.push_str("This notice appears once.");
    notice
}

fn require_live_bundle_upgrade(
    install: &ManagedInstall,
    candidate: &semver::Version,
    verifier: &dyn SealVerifier,
) -> Result<(), UpdateError> {
    let live = locate_bundle_install(&install.executable, verifier)?;
    if live.prefix != install.prefix {
        return Err(UpdateError::UnmanagedInstall(
            "the bundle path changed while updating".into(),
        ));
    }
    let installed = read_bundle_version(&live.marker_path)?;
    require_strict_upgrade(candidate, &installed)
}

fn require_live_bundle_identity(
    directory: &File,
    parent: &File,
    name: &std::ffi::OsStr,
) -> Result<(), UpdateError> {
    let live = open_directory_at(parent, &c_name(name)?)?.metadata()?;
    let held = directory.metadata()?;
    if live.dev() != held.dev() || live.ino() != held.ino() {
        return Err(UpdateError::UpdateLocked);
    }
    Ok(())
}

/// Refuse when `parent` no longer names the directory opened as `held`.
///
/// The exchange is relative to `held`, while the version checks read
/// `parent`'s path. If the folder was moved and another app restored at that
/// path during the download, the update would be installed into the moved
/// folder and reported as applied.
fn require_parent_identity(parent: &Path, held: &File) -> Result<(), UpdateError> {
    let current = std::fs::metadata(parent)?;
    let held = held.metadata()?;
    if current.dev() != held.dev() || current.ino() != held.ino() {
        return Err(UpdateError::UnmanagedInstall(format!(
            "{} was replaced while the update was downloading",
            parent.display()
        )));
    }
    Ok(())
}

fn lock_live_bundle(parent: &File, name: &std::ffi::OsStr) -> Result<File, UpdateError> {
    let directory = open_directory_at(parent, &c_name(name)?)?;
    // SAFETY: directory owns this live fd and retains the flock lock until
    // the returned File is dropped.
    if unsafe { libc::flock(directory.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        let error = std::io::Error::last_os_error();
        return Err(if error.kind() == std::io::ErrorKind::WouldBlock {
            UpdateError::UpdateLocked
        } else {
            error.into()
        });
    }
    // An exchange can displace the directory between open and lock.
    require_live_bundle_identity(&directory, parent, name)?;
    Ok(directory)
}

/// The `CFBundleShortVersionString` an app bundle's `Info.plist` records.
pub(crate) fn read_bundle_version(info_plist: &Path) -> Result<semver::Version, UpdateError> {
    let output = Command::new("/usr/libexec/PlistBuddy")
        .args(["-c", "Print :CFBundleShortVersionString"])
        .arg(info_plist)
        .output()?;
    if !output.status.success() {
        return Err(UpdateError::UnmanagedInstall(format!(
            "cannot read the installed bundle version: {}",
            first_line(&String::from_utf8_lossy(&output.stderr))
        )));
    }
    semver::Version::parse(String::from_utf8_lossy(&output.stdout).trim())
        .map_err(|error| UpdateError::InvalidCurrentVersion(error.to_string()))
}

/// The app bundle `executable` sits in, by path shape alone: no signature
/// check, so it is cheap enough for startup.
pub(crate) fn bundle_of(executable: &Path) -> Option<PathBuf> {
    let executable = executable.canonicalize().ok()?;
    match enclosing_bundle(&executable) {
        BundleShape::Bundle(bundle) => Some(bundle),
        _ => None,
    }
}

/// Download, verify, and swap in a new bundle.
pub(crate) fn install_bundle_update(
    client: &FeedClient,
    update: &AvailableUpdate,
    install: &ManagedInstall,
    verifier: &dyn SealVerifier,
) -> Result<InstallOutcome, UpdateError> {
    reverify_available_update(update, &UPDATE_PUBLIC_KEY, std::time::SystemTime::now())?;
    let state_root =
        resolve_state_root(std::env::var_os("XDG_STATE_HOME"), std::env::var_os("HOME"))?;
    install_bundle_update_with_download(update, install, verifier, &state_root, || {
        client.download_bytes(update)
    })
}

fn install_bundle_update_with_download(
    update: &AvailableUpdate,
    install: &ManagedInstall,
    verifier: &dyn SealVerifier,
    state_root: &Path,
    download: impl FnOnce() -> Result<Vec<u8>, UpdateError>,
) -> Result<InstallOutcome, UpdateError> {
    let running = semver::Version::parse(env!("CARGO_PKG_VERSION"))
        .map_err(|error| UpdateError::InvalidCurrentVersion(error.to_string()))?;
    require_strict_upgrade(&update.version, &running)?;

    let asset = update
        .asset
        .as_ref()
        .ok_or(UpdateError::UnsupportedPlatform)?;
    if current_target() != Some(asset.target.as_str()) {
        return Err(UpdateError::MalformedManifest(
            "selected artifact does not match this platform".to_string(),
        ));
    }

    let bundle = install.prefix.as_path();
    let parent = bundle.parent().ok_or_else(|| {
        UpdateError::UnmanagedInstall("the bundle has no containing directory".to_string())
    })?;
    let lock_path = update_lock_path(bundle, state_root)?;
    let _lock = kettle_state::ExclusiveFileLock::try_acquire(&lock_path)?
        .ok_or(UpdateError::UpdateLocked)?;
    let parent_directory = open_directory(parent)?;
    let live_name = bundle.file_name().ok_or_else(|| {
        UpdateError::UnmanagedInstall("the bundle path has no final component".to_string())
    })?;
    let bundle_lock = lock_live_bundle(&parent_directory, live_name)?;
    require_live_bundle_upgrade(install, &update.version, verifier)?;
    let records = lock_path.with_extension("transactions");
    sweep_interrupted_updates(parent, &records);

    // Held in memory from download through extraction, for the same reason the
    // Linux path does: there is no temporary archive on disk for anyone to
    // swap between the digest check and the read that trusts it.
    let archive = download()?;
    verify_sha256_bytes(&archive, &asset.sha256)?;

    let id = unique_suffix();
    let mut staging = Staging::create(parent, &id, &records)?;
    if let Err(error) = stage_verified_bundle(&staging, &archive, verifier) {
        staging.discard();
        return Err(error);
    }

    if let Err(error) = require_parent_identity(parent, &parent_directory)
        .and_then(|()| require_live_bundle_identity(&bundle_lock, &parent_directory, live_name))
        .and_then(|()| require_live_bundle_upgrade(install, &update.version, verifier))
    {
        staging.discard();
        return Err(error);
    }

    let staged_bundle = open_directory_at(
        &staging.directory,
        &c_name(std::ffi::OsStr::new(ARCHIVE_ROOT))?,
    )?;
    // Either side of a crash during exchange must identify a tree we own.
    // Persist both identities before the exchange can displace any contents.
    if let Err(error) = staging
        .transaction
        .record_exchange(&staged_bundle.metadata()?, &bundle_lock.metadata()?)
    {
        staging.discard();
        return Err(error.into());
    }

    // The source is named relative to the staging descriptor, which was opened
    // when the directory was created. Renaming that directory in the meantime
    // cannot redirect this, and its 0700 mode means nobody else could have put
    // anything under the name being exchanged.
    match kettle_state::swap_directory_entries(
        &staging.directory,
        std::ffi::OsStr::new(ARCHIVE_ROOT),
        &parent_directory,
        live_name,
    ) {
        Ok(()) => {}
        Err(kettle_state::SwapFailure::NotSwapped(error)) => {
            staging.discard();
            return Err(UpdateError::Transaction(format!(
                "could not exchange {} with the verified update: {error}",
                bundle.display()
            )));
        }
        Err(kettle_state::SwapFailure::NotDurable(error)) => {
            // The exchange already happened. Discarding the staging directory
            // here would delete the bundle this process is still running from,
            // and reporting failure would be a lie: the update is installed.
            log::warn!("the macOS bundle update is installed but was not flushed: {error}");
        }
    }

    require_live_bundle_identity(
        &bundle_lock,
        &staging.directory,
        std::ffi::OsStr::new(ARCHIVE_ROOT),
    )
    .map_err(|_| {
        UpdateError::Transaction(
            "the update was exchanged with an unexpected bundle; preserving displaced contents"
                .into(),
        )
    })?;

    // The staging directory now holds the bundle that was live. It is not
    // deleted here: this process still reads its icon and asset catalog out of
    // those bytes, and pulling the directory away from a live app buys nothing.
    // Startup sweeps it once nothing is running from it.
    if let (Some(from_name), Ok(to_name)) = (
        staging.path.file_name().and_then(|name| c_name(name).ok()),
        c_name(std::ffi::OsStr::new(&format!("{PREVIOUS_PREFIX}{id}"))),
    ) {
        let _ = rename_between(&parent_directory, &from_name, &parent_directory, &to_name);
    }

    Ok(InstallOutcome {
        version: update.version.clone(),
        executable: install.executable.clone(),
        disposition: InstallDisposition::Applied,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    #[test]
    fn state_root_resolution_uses_absolute_xdg_then_home() {
        for (xdg, home, expected) in [
            (Some("/xdg-state"), Some("/home/user"), "/xdg-state"),
            (Some("/xdg-state"), None, "/xdg-state"),
            (
                Some("relative/state"),
                Some("/home/user"),
                "/home/user/.local/state",
            ),
            (None, Some("/home/user"), "/home/user/.local/state"),
            (Some(""), Some("/home/user"), "/home/user/.local/state"),
        ] {
            assert_eq!(
                resolve_state_root(xdg.map(Into::into), home.map(Into::into)).unwrap(),
                Path::new(expected),
                "XDG_STATE_HOME={xdg:?}, HOME={home:?}"
            );
        }
        for (xdg, home) in [
            (None, None),
            (Some("relative/state"), None),
            (None, Some("relative/home")),
            (Some(""), Some("")),
        ] {
            let error = resolve_state_root(xdg.map(Into::into), home.map(Into::into)).unwrap_err();
            assert!(
                matches!(
                    error,
                    UpdateError::UnmanagedInstall(ref reason)
                        if reason == "neither XDG_STATE_HOME nor HOME is set, so there is nowhere private to hold the update lock"
                ),
                "XDG_STATE_HOME={xdg:?}, HOME={home:?}: {error:?}"
            );
        }
    }

    fn create_staging(parent: &Path, id: &str) -> Result<Staging, UpdateError> {
        Staging::create(parent, id, &parent.join("update.transactions"))
    }

    fn record_leftover(path: &Path, records: &Path) {
        let name = path.file_name().unwrap().to_str().unwrap();
        let id = name
            .strip_prefix(STAGED_PREFIX)
            .or_else(|| name.strip_prefix(PREVIOUS_PREFIX))
            .unwrap();
        let mut transaction = Transaction::create(records, format!("{STAGED_PREFIX}{id}")).unwrap();
        transaction
            .record_identity(&std::fs::metadata(path).unwrap())
            .unwrap();
    }

    /// Stands in for `codesign` and `spctl`, which cannot vouch for a bundle
    /// nobody notarized. See [`SealVerifier`] for why this seam exists.
    struct StubSeal {
        identity: SignedIdentity,
        notarized: bool,
    }

    impl StubSeal {
        fn official() -> Self {
            Self {
                identity: SignedIdentity {
                    identifier: BUNDLE_IDENTIFIER.into(),
                    team: TEAM_IDENTIFIER.into(),
                },
                notarized: true,
            }
        }

        fn signed_by(identifier: &str, team: &str) -> Self {
            Self {
                identity: SignedIdentity {
                    identifier: identifier.into(),
                    team: team.into(),
                },
                notarized: true,
            }
        }
    }

    impl SealVerifier for StubSeal {
        fn identity(
            &self,
            _bundle: &Path,
            _directory: Option<&File>,
        ) -> Result<SignedIdentity, UpdateError> {
            Ok(self.identity.clone())
        }

        fn notarized(&self, bundle: &Path, _directory: Option<&File>) -> Result<(), UpdateError> {
            if self.notarized {
                return Ok(());
            }
            Err(UpdateError::UnsafeArchive(format!(
                "{} is not notarized",
                bundle.display()
            )))
        }
    }

    /// The mandatory files a real archive carries, keyed by their in-archive path.
    fn bundle_files() -> BTreeMap<String, (Vec<u8>, u32)> {
        [
            ("Contents/MacOS/kettle", b"mach-o".as_slice(), 0o755),
            (
                "Contents/MacOS/kettle-media-worker",
                b"worker".as_slice(),
                0o755,
            ),
            ("Contents/Info.plist", b"<plist/>".as_slice(), 0o644),
            ("Contents/CodeResources", b"s8ch-ticket".as_slice(), 0o644),
            (
                "Contents/_CodeSignature/CodeResources",
                b"<plist>seal</plist>".as_slice(),
                0o644,
            ),
        ]
        .into_iter()
        .map(|(path, bytes, mode)| (format!("{ARCHIVE_ROOT}/{path}"), (bytes.to_vec(), mode)))
        .collect()
    }

    fn zip_from(files: &BTreeMap<String, (Vec<u8>, u32)>) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (path, (bytes, mode)) in files {
            let options = zip::write::SimpleFileOptions::default().unix_permissions(*mode);
            writer.start_file(path, options).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn official_zip() -> Vec<u8> {
        zip_from(&bundle_files())
    }

    #[test]
    fn archive_entry_reader_stops_at_the_remaining_budget() {
        let mut oversized = Cursor::new(vec![b'x'; 32]);
        let error =
            read_archive_entry_bounded(&mut oversized, 4, 4, Path::new("Contents/MacOS/kettle"))
                .unwrap_err();
        assert!(matches!(error, UpdateError::UnsafeArchive(_)));
        assert_eq!(oversized.position(), 5, "read no more than remaining + 1");
    }

    fn mode_of(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    /// Build `<root>/kettle.app/Contents/MacOS/kettle` and hand back the exe.
    fn seed_bundle(root: &Path, name: &str) -> PathBuf {
        let executable = root.join(name).join("Contents/MacOS/kettle");
        std::fs::create_dir_all(executable.parent().unwrap()).unwrap();
        std::fs::write(&executable, b"mach-o").unwrap();
        executable
    }

    #[test]
    fn parse_identity_reads_what_codesign_actually_prints() {
        // Trimmed from real `codesign -dvvv` output, which goes to stderr.
        let described = "Executable=/Applications/kettle.app/Contents/MacOS/kettle\n\
             Identifier=org.kettle.terminal\n\
             Format=app bundle with Mach-O universal (x86_64 arm64)\n\
             Authority=Developer ID Application: Someone (D49LMN8545)\n\
             TeamIdentifier=D49LMN8545\n";
        assert_eq!(
            parse_identity(described),
            Some(SignedIdentity {
                identifier: "org.kettle.terminal".into(),
                team: "D49LMN8545".into(),
            })
        );
        // An unsigned bundle prints neither field.
        assert_eq!(
            parse_identity("Executable=/tmp/x\ncode object is not signed"),
            None
        );
        // A missing team is not a partial success.
        assert_eq!(parse_identity("Identifier=org.kettle.terminal\n"), None);
    }

    #[test]
    fn only_a_real_bundle_layout_is_accepted() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-layout-");
        let root = temp.path();
        let seal = StubSeal::official();

        let good = seed_bundle(root, "kettle.app");
        let install = locate_bundle_install(&good, &seal).unwrap();
        assert!(install.prefix.ends_with("kettle.app"));
        assert!(install.marker_path.ends_with("Contents/Info.plist"));

        // A bare binary on PATH is not a bundle, however it is named.
        let loose = root.join("kettle");
        std::fs::write(&loose, b"mach-o").unwrap();
        let error = locate_bundle_install(&loose, &seal).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("kettle.app/Contents/MacOS/kettle"),
            "{error}"
        );

        // Right depth, wrong extension: a directory that merely looks similar.
        let not_an_app = seed_bundle(root, "kettle.bundle");
        let error = locate_bundle_install(&not_an_app, &seal).unwrap_err();
        assert!(error.to_string().contains("not an .app bundle"), "{error}");
    }

    #[test]
    fn copies_another_tool_owns_are_refused_with_a_next_step() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-owner-");
        let seal = StubSeal::official();

        // Homebrew, both formula and cask layouts.
        for owner in ["Cellar", "Caskroom"] {
            let root = temp.path().join(owner).join("kettle/3.1.1");
            std::fs::create_dir_all(&root).unwrap();
            let executable = seed_bundle(&root, "kettle.app");
            let error = locate_bundle_install(&executable, &seal).unwrap_err();
            assert!(
                error.to_string().contains("brew upgrade"),
                "{owner} should point at Homebrew, got: {error}"
            );
        }

        // Gatekeeper's read-only mount for a quarantined app.
        let translocated = temp.path().join("AppTranslocation/ABC-123/d");
        std::fs::create_dir_all(&translocated).unwrap();
        let executable = seed_bundle(&translocated, "kettle.app");
        let error = locate_bundle_install(&executable, &seal).unwrap_err();
        assert!(error.to_string().contains("translocated"), "{error}");
        assert!(error.to_string().contains("/Applications"), "{error}");
    }

    #[test]
    fn a_bundle_signed_by_anyone_else_is_not_ours() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-identity-");
        let executable = seed_bundle(temp.path(), "kettle.app");

        // A locally built app is ad-hoc signed, and `codesign` reports its team
        // as the literal "not set".
        for adhoc_team in ["-", "not set"] {
            let adhoc = StubSeal::signed_by("org.kettle.terminal", adhoc_team);
            let error = locate_bundle_install(&executable, &adhoc).unwrap_err();
            let message = error.to_string();
            assert!(message.contains("rebuild and reinstall"), "{message}");
            assert!(
                message.contains("ad-hoc signed") && !message.contains("by team"),
                "an ad-hoc bundle should not be described as belonging to a team: {message}"
            );
        }

        // Someone else's app, signed by another team.
        let impostor = StubSeal::signed_by("com.example.other", "ZZZZZZZZZZ");
        let error = locate_bundle_install(&executable, &impostor).unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("not an official kettle build"),
            "{message}"
        );
        assert!(message.contains("team ZZZZZZZZZZ"), "{message}");
    }

    #[test]
    fn extraction_round_trips_a_bundle_and_normalizes_its_modes() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-extract-");
        let staging = create_staging(temp.path(), "1").unwrap();
        extract_bundle_into(&staging, &official_zip()).unwrap();
        let bundle = staging.bundle();

        assert_eq!(
            std::fs::read(bundle.join("Contents/CodeResources")).unwrap(),
            b"s8ch-ticket",
            "the stapled ticket has to survive extraction or the install fails Gatekeeper"
        );
        assert_eq!(
            mode_of(&bundle.join("Contents/MacOS/kettle")),
            0o755,
            "the binary stays executable"
        );
        assert_eq!(mode_of(&bundle.join("Contents/Info.plist")), 0o644);
    }

    #[test]
    fn macos_bundle_requires_both_binaries() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-pair-");
        let mut files = bundle_files();
        files.remove(&format!(
            "{ARCHIVE_ROOT}/Contents/MacOS/kettle-media-worker"
        ));
        let staging = create_staging(temp.path(), "pair").unwrap();
        assert!(extract_bundle_into(&staging, &zip_from(&files)).is_err());
    }

    const UMASK_CHILD: &str = "KETTLE_TEST_UMASK_CHILD";

    #[test]
    fn nothing_in_a_staged_bundle_is_writable_by_anyone_else() {
        // Staged directories must not be writable by group or other. Under
        // `umask 002` a directory created 0777 ends up 0775, so a group member
        // could replace a nominally 0644 file inside an installed bundle and
        // break its seal.
        //
        // Proving that needs a umask set, and a umask is process-wide while
        // cargo runs tests as threads. A mutex would only cover this module,
        // and any test in the binary creating a file at the wrong moment would
        // pick up 0775 and fail somewhere unrelated. So re-run this one test in
        // a child process that owns its umask outright.
        if std::env::var_os(UMASK_CHILD).is_none() {
            let binary = std::env::current_exe().expect("the test binary knows its own path");
            for mask in ["002", "077"] {
                let status = Command::new(&binary)
                    .args([
                        "macos::tests::nothing_in_a_staged_bundle_is_writable_by_anyone_else",
                        "--exact",
                        "--nocapture",
                    ])
                    .env(UMASK_CHILD, mask)
                    .status()
                    .expect("the test binary re-runs");
                assert!(status.success(), "the umask-{mask} child failed");
            }
            return;
        }

        let mask = std::env::var(UMASK_CHILD).unwrap();
        // SAFETY: umask accepts this parsed mode; this test runs in a dedicated
        // child so the process-wide mask change does not affect other tests.
        unsafe { libc::umask(libc::mode_t::from_str_radix(&mask, 8).unwrap()) };
        let temp = kettle_test_support::private_tempdir("kettle-macos-modes-");
        let staging = create_staging(temp.path(), "2").unwrap();
        extract_bundle_into(&staging, &official_zip()).unwrap();

        assert_eq!(
            mode_of(&staging.path),
            0o700,
            "the staging directory is private while the bundle is unverified"
        );
        for relative in ["", "Contents", "Contents/MacOS", "Contents/_CodeSignature"] {
            let directory = staging.bundle().join(relative);
            assert_eq!(
                mode_of(&directory),
                0o755,
                "{} must be traversable by every user without granting write access",
                directory.display()
            );
        }
    }

    /// Access-control entries a path carries, as `ls -lde` reports them.
    fn extended_acl(path: &Path) -> Vec<String> {
        let listing = Command::new("/bin/ls")
            .arg("-lde")
            .arg(path)
            .output()
            .unwrap();
        String::from_utf8_lossy(&listing.stdout)
            .lines()
            .filter(|line| line.contains(" allow ") || line.contains(" deny "))
            .map(|line| line.trim().to_string())
            .collect()
    }

    #[test]
    fn an_inheritable_acl_on_the_parent_does_not_reach_the_staged_bundle() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-acl-");
        let root = temp.path();

        // Darwin ACLs are independent of the mode bits, and they inherit. A
        // directory created 0755 inside a parent carrying this entry is still
        // writable by everyone, so mode bits alone prove nothing.
        let applied = Command::new("/bin/chmod")
            .arg("+a")
            .arg("everyone allow write,file_inherit,directory_inherit")
            .arg(root)
            .status()
            .unwrap();
        assert!(applied.success(), "could not set up the inheritable ACL");
        assert!(
            !extended_acl(root).is_empty(),
            "the parent really carries one"
        );

        let state = kettle_test_support::private_tempdir("kettle-macos-acl-state-");
        let staging = Staging::create(root, "acl", &state.path().join("transactions")).unwrap();
        extract_bundle_into(&staging, &official_zip()).unwrap();

        assert_eq!(
            extended_acl(&staging.path),
            Vec::<String>::new(),
            "the staging directory inherited an access-control entry"
        );
        for relative in ["", "Contents", "Contents/MacOS", "Contents/MacOS/kettle"] {
            let path = staging.bundle().join(relative);
            assert_eq!(
                extended_acl(&path),
                Vec::<String>::new(),
                "{} inherited an access-control entry",
                path.display()
            );
        }
    }

    #[test]
    fn extraction_refuses_archives_that_are_not_a_kettle_bundle() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-refuse-");
        let mut index = 0;
        let mut fresh = || {
            index += 1;
            create_staging(temp.path(), &format!("r{index}")).unwrap()
        };

        // Anything outside the single bundle root, including a sibling the
        // swap would carry into /Applications.
        let mut stray = bundle_files();
        stray.insert("evil.sh".into(), (b"rm -rf".to_vec(), 0o755));
        let error = extract_bundle_into(&fresh(), &zip_from(&stray)).unwrap_err();
        assert!(error.to_string().contains(ARCHIVE_ROOT), "{error}");

        // Traversal is caught before the root check even applies.
        let mut escape = bundle_files();
        escape.insert("kettle.app/../../etc/passwd".into(), (b"x".to_vec(), 0o644));
        assert!(extract_bundle_into(&fresh(), &zip_from(&escape)).is_err());

        // Each mandatory file, dropped one at a time.
        for missing in MANDATORY_ENTRIES {
            let mut files = bundle_files();
            files.remove(&format!("{ARCHIVE_ROOT}/{missing}")).unwrap();
            let error = extract_bundle_into(&fresh(), &zip_from(&files)).unwrap_err();
            assert!(
                error.to_string().contains(missing),
                "dropping {missing} should be named in the error, got: {error}"
            );
        }
    }

    #[test]
    fn extraction_will_not_write_through_a_symlink_left_in_its_way() {
        // The arbitrary-write primitive this closes: if extraction created
        // files by pathname, a symlink planted at a destination name would
        // redirect an authenticated write onto whatever it pointed at.
        let temp = kettle_test_support::private_tempdir("kettle-macos-symlink-");
        let victim = temp.path().join("victim");
        std::fs::write(&victim, b"do not clobber").unwrap();

        let staging = create_staging(temp.path(), "3").unwrap();
        std::fs::create_dir_all(staging.bundle().join("Contents")).unwrap();
        std::os::unix::fs::symlink(&victim, staging.bundle().join("Contents/Info.plist")).unwrap();

        let error = extract_bundle_into(&staging, &official_zip()).unwrap_err();
        assert!(
            matches!(error, UpdateError::Io(_)),
            "expected the create to refuse, got {error:?}"
        );
        assert_eq!(
            std::fs::read(&victim).unwrap(),
            b"do not clobber",
            "the file the symlink pointed at must be untouched"
        );
    }

    #[test]
    fn extraction_refuses_an_archive_with_too_many_entries() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-entries-");
        let staging = create_staging(temp.path(), "4").unwrap();
        let mut files = bundle_files();
        for index in 0..=MAX_ARCHIVE_ENTRIES {
            files.insert(
                format!("{ARCHIVE_ROOT}/Contents/Resources/f{index}.txt"),
                (b"x".to_vec(), 0o644),
            );
        }
        let error = extract_bundle_into(&staging, &zip_from(&files)).unwrap_err();
        assert!(error.to_string().contains("entries"), "{error}");
    }

    #[test]
    fn staging_verification_checks_the_held_tree_after_path_substitution() {
        // The verifier forks before changing directory. Its child can
        // keep another test's staging lock open until exec.
        kettle_test_support::run_alone_in_child(
            "macos::tests::staging_verification_checks_the_held_tree_after_path_substitution",
            check_held_tree,
        );
    }

    fn check_held_tree() {
        struct SubstitutingSeal {
            path: PathBuf,
            fail_identity: bool,
        }
        impl SubstitutingSeal {
            fn check(&self, bundle: &Path, directory: Option<&File>) -> Result<(), UpdateError> {
                if run(
                    "/bin/test",
                    &["-f"],
                    &bundle.join("Contents/invalid-seal"),
                    directory,
                )?
                .status
                {
                    return Err(UpdateError::UnsafeArchive("invalid staged seal".into()));
                }
                Ok(())
            }
        }
        impl SealVerifier for SubstitutingSeal {
            fn identity(
                &self,
                bundle: &Path,
                directory: Option<&File>,
            ) -> Result<SignedIdentity, UpdateError> {
                std::fs::rename(&self.path, self.path.with_extension("moved"))?;
                std::fs::create_dir(&self.path)?;
                seed_bundle(&self.path, ARCHIVE_ROOT);
                if self.fail_identity {
                    self.check(bundle, directory)?;
                }
                StubSeal::official().identity(bundle, directory)
            }
            fn notarized(
                &self,
                bundle: &Path,
                directory: Option<&File>,
            ) -> Result<(), UpdateError> {
                self.check(bundle, directory)
            }
        }
        for fail_identity in [true, false] {
            let temp = kettle_test_support::private_tempdir("kettle-macos-verify-moved-");
            let staging = create_staging(temp.path(), "verify").unwrap();
            let seal = SubstitutingSeal {
                path: staging.path.clone(),
                fail_identity,
            };
            let mut files = bundle_files();
            files.insert(
                format!("{ARCHIVE_ROOT}/Contents/invalid-seal"),
                (b"invalid".to_vec(), 0o644),
            );
            let result = stage_verified_bundle(&staging, &zip_from(&files), &seal);
            assert!(
                matches!(result, Err(UpdateError::UnsafeArchive(ref message)) if message == "invalid staged seal"),
                "verification must reject the extracted tree even when its path names a valid substitute: {result:?}"
            );
        }
    }

    #[test]
    fn staging_refuses_a_bundle_apple_has_not_notarized() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-notarize-");

        // The regression this exists to prevent: re-signing a bundle keeps
        // `codesign --verify` happy while orphaning its stapled ticket, so a
        // signature check alone would install a build Gatekeeper then blocks.
        let unnotarized = StubSeal {
            identity: SignedIdentity {
                identifier: BUNDLE_IDENTIFIER.into(),
                team: TEAM_IDENTIFIER.into(),
            },
            notarized: false,
        };
        let staging = create_staging(temp.path(), "n1").unwrap();
        let error = stage_verified_bundle(&staging, &official_zip(), &unnotarized).unwrap_err();
        assert!(error.to_string().contains("not notarized"), "{error}");

        // A correctly signed but foreign bundle is refused before that.
        let foreign = StubSeal::signed_by("com.example.other", "ZZZZZZZZZZ");
        let staging = create_staging(temp.path(), "n2").unwrap();
        let error = stage_verified_bundle(&staging, &official_zip(), &foreign).unwrap_err();
        assert!(error.to_string().contains("com.example.other"), "{error}");

        let staging = create_staging(temp.path(), "n3").unwrap();
        stage_verified_bundle(&staging, &official_zip(), &StubSeal::official()).unwrap();
    }

    #[test]
    fn a_staging_directory_is_recognised_by_ownership_and_mode() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-ident-");
        let root = temp.path();

        // What `Staging::create` makes.
        let ours = root.join("ours");
        std::fs::create_dir(&ours).unwrap();
        std::fs::set_permissions(&ours, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(staging_is_ours(&open_directory(&ours).unwrap()).unwrap());

        // What an attacker racing between mkdirat and openat would leave: a
        // directory they can still reach. They cannot make it 0700 *and* ours,
        // so the mode alone gives them away.
        let theirs = root.join("theirs");
        std::fs::create_dir(&theirs).unwrap();
        std::fs::set_permissions(&theirs, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(!staging_is_ours(&open_directory(&theirs).unwrap()).unwrap());

        let readable = root.join("readable");
        std::fs::create_dir(&readable).unwrap();
        std::fs::set_permissions(&readable, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!staging_is_ours(&open_directory(&readable).unwrap()).unwrap());
    }

    #[test]
    fn discarding_staging_never_deletes_what_replaced_it() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-discard-");
        let root = temp.path();
        let staging = create_staging(root, "d1").unwrap();

        // Someone moves ours aside and leaves their own tree at that path. A
        // recursive delete keyed on the pathname would destroy it for them,
        // using rights they do not have.
        std::fs::rename(&staging.path, root.join("moved")).unwrap();
        std::fs::create_dir(&staging.path).unwrap();
        std::fs::write(staging.path.join("theirs"), b"not ours to delete").unwrap();

        let planted = staging.path.clone();
        staging.discard();
        assert!(
            planted.join("theirs").exists(),
            "discard must leave a tree that is no longer the one it created"
        );
        let moved = open_directory(&root.join("moved")).unwrap();
        assert!(
            kettle_state::directory_is_empty(&moved).unwrap(),
            "discard empties the tree it created, wherever it was moved"
        );
    }

    #[test]
    fn discarding_staging_retires_its_transaction() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-retire-");
        let root = temp.path();
        let staging = create_staging(root, "discard").unwrap();
        let path = staging.path.clone();
        std::fs::write(path.join("partial"), b"staging").unwrap();

        staging.discard();

        assert!(!path.exists());
        assert!(Transaction::load_all(&root.join("update.transactions")).is_empty());
    }

    #[test]
    fn only_a_directory_owned_by_this_user_is_a_removable_leftover() {
        assert!(leftover_is_removable(true, 501, 501));
        assert!(
            !leftover_is_removable(true, 502, 501),
            "another user's tree renamed to look like ours is not ours to delete"
        );
        assert!(!leftover_is_removable(false, 501, 501));
    }

    #[test]
    fn staging_with_an_entry_at_creation_is_refused() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-empty-");
        let root = temp.path();
        let path = root.join("staging");
        std::fs::create_dir(&path).unwrap();
        let directory = open_directory(&path).unwrap();
        require_empty_staging(&directory, &path).unwrap();

        std::fs::write(path.join("planted"), b"kept its own ACL").unwrap();
        assert!(matches!(
            require_empty_staging(&directory, &path),
            Err(UpdateError::UnsafeArchive(_))
        ));
    }

    #[test]
    fn the_sweep_does_not_follow_a_leftover_named_symlink() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-sweeplink-");
        let root = temp.path();
        let target = root.join("Elsewhere");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("data"), b"keep").unwrap();
        let records = root.join("update.transactions");
        let mut transaction = Transaction::create(&records, format!("{STAGED_PREFIX}7-7")).unwrap();
        transaction
            .record_identity(&std::fs::metadata(&target).unwrap())
            .unwrap();
        std::os::unix::fs::symlink(&target, root.join(".kettle-update-staged-7-7")).unwrap();

        sweep_interrupted_updates(root, &root.join("update.transactions"));

        assert_eq!(std::fs::read(target.join("data")).unwrap(), b"keep");
    }

    #[test]
    fn the_sweep_preserves_unrecorded_matching_directories() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-provenance-");
        let root = temp.path();
        let executable = seed_bundle(root, "kettle.app");
        for prefix in [STAGED_PREFIX, PREVIOUS_PREFIX] {
            let unrelated = root.join(format!("{prefix}unrelated"));
            std::fs::create_dir(&unrelated).unwrap();
            std::fs::write(unrelated.join("private"), b"keep").unwrap();
        }

        sweep_leftovers_beside_with_state_root(&executable, &root.join("state"));

        for prefix in [STAGED_PREFIX, PREVIOUS_PREFIX] {
            assert!(
                root.join(format!("{prefix}unrelated/private")).exists(),
                "an unrecorded matching directory must survive the sweep"
            );
        }
    }

    #[test]
    fn the_sweep_preserves_a_replacement_for_a_recorded_directory() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-replaced-");
        let root = temp.path();
        let staging = create_staging(root, "replaced").unwrap();
        let path = staging.path.clone();
        let identity = staging.directory.metadata().unwrap();
        std::fs::rename(&path, root.join("moved")).unwrap();
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("private"), b"keep").unwrap();
        assert_ne!(std::fs::metadata(&path).unwrap().ino(), identity.ino());
        drop(staging);

        sweep_interrupted_updates(root, &root.join("update.transactions"));

        assert_eq!(std::fs::read(path.join("private")).unwrap(), b"keep");
    }

    #[test]
    fn the_sweep_recovers_crashes_before_directory_creation_and_identity_recording() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-crash-");
        let root = temp.path();
        let records = root.join("update.transactions");
        Transaction::create(&records, format!("{STAGED_PREFIX}missing")).unwrap();
        Transaction::create(&records, format!("{STAGED_PREFIX}created")).unwrap();
        let path = root.join(format!("{STAGED_PREFIX}created"));
        std::fs::create_dir(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();

        sweep_interrupted_updates(root, &records);

        assert!(
            !path.exists(),
            "a recorded creation without identity can be recovered"
        );
        assert!(
            Transaction::load_all(&records).is_empty(),
            "missing directories retire their records"
        );
    }

    #[test]
    fn the_sweep_recovers_interrupted_bundle_deletion_and_reuses_transaction_slots() {
        for prefix in [STAGED_PREFIX, PREVIOUS_PREFIX] {
            let temp = kettle_test_support::private_tempdir("kettle-macos-interrupted-cleanup-");
            let root = temp.path();
            let records = root.join("update.transactions");
            let live = root.join("kettle.app");
            std::fs::create_dir(&live).unwrap();
            let mut leftovers = Vec::new();
            for slot in 0..8 {
                let id = format!("interrupted-{slot}");
                let mut staging = create_staging(root, &id).unwrap();
                std::fs::create_dir(staging.bundle()).unwrap();
                std::fs::write(staging.bundle().join("partial"), b"old bundle").unwrap();
                staging
                    .transaction
                    .record_exchange(
                        &std::fs::metadata(staging.bundle()).unwrap(),
                        &std::fs::metadata(&live).unwrap(),
                    )
                    .unwrap();
                let path = root.join(format!("{prefix}{id}"));
                if prefix == PREVIOUS_PREFIX {
                    std::fs::rename(&staging.path, &path).unwrap();
                }
                drop(staging);
                // Model a sweep killed after removing the bundle, before rmdir.
                std::fs::remove_dir_all(path.join(ARCHIVE_ROOT)).unwrap();
                leftovers.push(path);
            }
            assert!(Transaction::create(&records, format!("{STAGED_PREFIX}overflow")).is_err());

            sweep_interrupted_updates(root, &records);

            for path in leftovers {
                assert!(
                    !path.exists(),
                    "empty leftover survived: {}",
                    path.display()
                );
            }
            assert!(Transaction::load_all(&records).is_empty());
            create_staging(root, "reused").unwrap().discard();
            assert!(live.is_dir());
        }
    }

    #[test]
    fn interrupted_bundle_cleanup_preserves_unexpected_contents() {
        for contents in [
            "file",
            "directory",
            "bundle-file",
            "bundle-symlink",
            "bundle",
        ] {
            let temp = kettle_test_support::private_tempdir("kettle-macos-cleanup-contents-");
            let root = temp.path();
            let records = root.join("update.transactions");
            let live = root.join("kettle.app");
            std::fs::create_dir(&live).unwrap();
            let mut staging = create_staging(root, "interrupted").unwrap();
            std::fs::create_dir(staging.bundle()).unwrap();
            staging
                .transaction
                .record_exchange(
                    &std::fs::metadata(staging.bundle()).unwrap(),
                    &std::fs::metadata(&live).unwrap(),
                )
                .unwrap();
            // Keep the authorized inode allocated so a replacement cannot reuse it.
            std::fs::rename(staging.bundle(), root.join("removed.app")).unwrap();
            let path = staging.path.clone();
            let unexpected = match contents {
                "file" | "directory" => path.join("unexpected"),
                _ => staging.bundle(),
            };
            match contents {
                "file" | "bundle-file" => std::fs::write(&unexpected, b"keep").unwrap(),
                "bundle-symlink" => std::os::unix::fs::symlink(&live, &unexpected).unwrap(),
                _ => {
                    std::fs::create_dir(&unexpected).unwrap();
                    std::fs::write(unexpected.join("private"), b"keep").unwrap();
                }
            }
            drop(staging);

            for _ in 0..2 {
                sweep_interrupted_updates(root, &records);
                assert!(std::fs::symlink_metadata(&unexpected).is_ok(), "{contents}");
                match contents {
                    "file" | "bundle-file" => {
                        assert_eq!(std::fs::read(&unexpected).unwrap(), b"keep");
                    }
                    "bundle-symlink" => assert_eq!(std::fs::read_link(&unexpected).unwrap(), live),
                    _ => assert_eq!(std::fs::read(unexpected.join("private")).unwrap(), b"keep"),
                }
                assert_eq!(Transaction::load_all(&records).len(), 1);
            }
        }
    }

    #[test]
    fn a_record_without_identity_cannot_authorize_recursive_removal() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-pending-");
        let root = temp.path();
        let records = root.join("update.transactions");
        Transaction::create(&records, format!("{STAGED_PREFIX}pending")).unwrap();
        let path = root.join(format!("{STAGED_PREFIX}pending"));
        std::fs::create_dir(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(path.join("private"), b"keep").unwrap();

        sweep_interrupted_updates(root, &records);

        assert_eq!(std::fs::read(path.join("private")).unwrap(), b"keep");
    }

    #[test]
    fn the_sweep_removes_only_update_leftovers() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-sweep-");
        let root = temp.path();
        for name in [
            ".kettle-update-staged-9-9",
            ".kettle-update-previous-9-8",
            "kettle.app",
            "Some Other App.app",
        ] {
            std::fs::create_dir_all(root.join(name)).unwrap();
        }
        for name in [".kettle-update-staged-9-9", ".kettle-update-previous-9-8"] {
            record_leftover(&root.join(name), &root.join("update.transactions"));
        }
        sweep_interrupted_updates(root, &root.join("update.transactions"));

        assert!(root.join("kettle.app").exists(), "the live bundle survives");
        assert!(
            root.join("Some Other App.app").exists(),
            "the sweep runs in /Applications; it must not touch anyone else's app"
        );
        assert!(!root.join(".kettle-update-staged-9-9").exists());
        assert!(!root.join(".kettle-update-previous-9-8").exists());
        assert!(Transaction::load_all(&root.join("update.transactions")).is_empty());
    }

    /// The folder holding the app is moved aside during the download and
    /// another official app restored at its path: the update must not be
    /// exchanged into the moved folder.
    #[test]
    fn a_completed_update_keeps_provenance_until_its_displaced_bundle_is_swept() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-finished-");
        let root = temp.path();
        let seal = StubSeal::official();
        let executable = seed_bundle(root, "kettle.app");
        let install = locate_bundle_install(&executable, &seal).unwrap();
        std::fs::write(
            &install.marker_path,
            format!(
                "<plist version=\"1.0\"><dict><key>CFBundleShortVersionString</key>\
             <string>{}</string></dict></plist>",
                env!("CARGO_PKG_VERSION")
            ),
        )
        .unwrap();
        let archive = official_zip();
        let update = AvailableUpdate {
            version: semver::Version::new(99, 0, 0),
            tag: "v99.0.0".into(),
            release_url: "https://example.invalid/release".into(),
            download_url: None,
            asset: Some(crate::ManifestAsset {
                target: current_target().unwrap().into(),
                name: "kettle-macos-universal.zip".into(),
                size: archive.len() as u64,
                sha256: hex::encode(Sha256::digest(&archive)),
            }),
            signed_manifest: None,
        };
        let state_root = root.join("state");
        let outcome =
            install_bundle_update_with_download(&update, &install, &seal, &state_root, || {
                Ok(archive)
            })
            .unwrap();
        assert_eq!(outcome.disposition, InstallDisposition::Applied);
        let records = update_lock_path(&install.prefix, &state_root)
            .unwrap()
            .with_extension("transactions");
        let transactions = Transaction::load_all(&records);
        assert_eq!(transactions.len(), 1);
        let [staged, previous] = transactions[0].names();
        assert!(!root.join(staged).exists());
        assert!(root.join(&previous).join(ARCHIVE_ROOT).exists());

        sweep_leftovers_beside_with_state_root(&executable, &state_root);

        assert!(!root.join(previous).exists());
        assert!(Transaction::load_all(&records).is_empty());
        assert_eq!(std::fs::read(&executable).unwrap(), b"mach-o");
    }

    #[test]
    fn an_update_preserves_an_unexpected_bundle_displaced_by_the_exchange() {
        struct ReplacingSeal {
            live: PathBuf,
            saved: PathBuf,
            checks: std::cell::Cell<usize>,
        }
        impl SealVerifier for ReplacingSeal {
            fn identity(
                &self,
                bundle: &Path,
                directory: Option<&File>,
            ) -> Result<SignedIdentity, UpdateError> {
                if bundle == self.live {
                    let checks = self.checks.get() + 1;
                    self.checks.set(checks);
                    if checks == 2 {
                        std::fs::rename(&self.live, &self.saved)?;
                        seed_bundle(self.live.parent().unwrap(), "kettle.app");
                        std::fs::copy(
                            self.saved.join("Contents/Info.plist"),
                            self.live.join("Contents/Info.plist"),
                        )?;
                        std::fs::write(self.live.join("unrelated-user-data"), b"must survive")?;
                    }
                }
                StubSeal::official().identity(bundle, directory)
            }
            fn notarized(
                &self,
                bundle: &Path,
                directory: Option<&File>,
            ) -> Result<(), UpdateError> {
                StubSeal::official().notarized(bundle, directory)
            }
        }
        let temp = kettle_test_support::private_tempdir("kettle-macos-displaced-");
        let root = temp.path();
        let executable = seed_bundle(root, "kettle.app");
        let install = locate_bundle_install(&executable, &StubSeal::official()).unwrap();
        std::fs::write(
            &install.marker_path,
            format!(
                "<plist version=\"1.0\"><dict><key>CFBundleShortVersionString</key>\
                 <string>{}</string></dict></plist>",
                env!("CARGO_PKG_VERSION")
            ),
        )
        .unwrap();
        let seal = ReplacingSeal {
            live: install.prefix.clone(),
            saved: root.join("saved.app"),
            checks: std::cell::Cell::new(0),
        };
        let archive = official_zip();
        let update = AvailableUpdate {
            version: semver::Version::new(99, 0, 0),
            tag: "v99.0.0".into(),
            release_url: String::new(),
            download_url: None,
            asset: Some(crate::ManifestAsset {
                target: current_target().unwrap().into(),
                name: "kettle-macos-universal.zip".into(),
                size: archive.len() as u64,
                sha256: hex::encode(Sha256::digest(&archive)),
            }),
            signed_manifest: None,
        };
        let state = root.join("state");
        let result =
            install_bundle_update_with_download(&update, &install, &seal, &state, || Ok(archive));
        assert_eq!(seal.checks.get(), 2);
        let records = update_lock_path(&install.prefix, &state)
            .unwrap()
            .with_extension("transactions");
        let transaction = Transaction::load_all(&records).pop().unwrap();
        let leftover = transaction
            .names()
            .into_iter()
            .map(|name| root.join(name))
            .find(|path| {
                path.join(ARCHIVE_ROOT)
                    .join("unrelated-user-data")
                    .is_file()
            })
            .unwrap();
        sweep_interrupted_updates(root, &records);
        assert_eq!(
            std::fs::read(leftover.join(ARCHIVE_ROOT).join("unrelated-user-data")).ok(),
            Some(b"must survive".to_vec()),
            "sweeping must preserve a displaced bundle that was never locked or authorized"
        );
        assert!(
            result.is_err(),
            "an unexpected displaced bundle must be reported"
        );
    }

    #[test]
    fn an_update_refuses_a_parent_replaced_during_the_download() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-parent-moved-");
        let apps = temp.path().join("Apps");
        std::fs::create_dir(&apps).unwrap();
        let seal = StubSeal::official();
        let executable = seed_bundle(&apps, "kettle.app");
        let install = locate_bundle_install(&executable, &seal).unwrap();
        let plist = format!(
            "<plist version=\"1.0\"><dict>\
             <key>CFBundleShortVersionString</key><string>{}</string>\
             </dict></plist>",
            env!("CARGO_PKG_VERSION")
        );
        std::fs::write(&install.marker_path, &plist).unwrap();
        let archive = official_zip();
        let update = AvailableUpdate {
            version: semver::Version::new(99, 0, 0),
            tag: "v99.0.0".into(),
            release_url: "https://example.invalid/release".into(),
            download_url: None,
            asset: Some(crate::ManifestAsset {
                target: current_target().unwrap().into(),
                name: "kettle-macos-universal.zip".into(),
                size: archive.len() as u64,
                sha256: hex::encode(Sha256::digest(&archive)),
            }),
            signed_manifest: None,
        };
        let moved = temp.path().join("Apps-moved");
        let state_root = temp.path().join("state");
        let result =
            install_bundle_update_with_download(&update, &install, &seal, &state_root, || {
                std::fs::rename(&apps, &moved)?;
                std::fs::create_dir(&apps)?;
                seed_bundle(&apps, "kettle.app");
                std::fs::write(&install.marker_path, &plist)?;
                Ok(archive)
            });
        assert!(
            matches!(result, Err(UpdateError::UnmanagedInstall(_))),
            "an update into a moved folder must be refused: {result:?}"
        );
        assert_eq!(
            std::fs::read_to_string(moved.join("kettle.app/Contents/Info.plist")).unwrap(),
            plist,
            "the moved folder's app must not have been replaced"
        );
    }

    #[test]
    fn bundle_updates_share_a_lock_across_state_homes() {
        for replaced_while_downloading in [false, true] {
            let temp = kettle_test_support::private_tempdir("kettle-macos-bundle-lock-");
            let seal = StubSeal::official();
            let executable = seed_bundle(temp.path(), "kettle.app");
            let install = locate_bundle_install(&executable, &seal).unwrap();
            let plist = format!(
                "<plist version=\"1.0\"><dict>\
                 <key>CFBundleShortVersionString</key><string>{}</string>\
                 </dict></plist>",
                env!("CARGO_PKG_VERSION")
            );
            std::fs::write(&install.marker_path, &plist).unwrap();
            let archive = official_zip();
            let update = AvailableUpdate {
                version: semver::Version::new(99, 0, 0),
                tag: "v99.0.0".into(),
                release_url: "https://example.invalid/release".into(),
                download_url: None,
                asset: Some(crate::ManifestAsset {
                    target: current_target().unwrap().into(),
                    name: "kettle-macos-universal.zip".into(),
                    size: archive.len() as u64,
                    sha256: hex::encode(Sha256::digest(&archive)),
                }),
                signed_manifest: None,
            };
            let state_root_a = temp.path().join("state-a");
            let _state_lock = kettle_state::ExclusiveFileLock::try_acquire(
                &update_lock_path(&install.prefix, &state_root_a).unwrap(),
            )
            .unwrap()
            .unwrap();
            let directory = open_directory(&install.prefix).unwrap();
            if !replaced_while_downloading {
                assert_eq!(
                    // SAFETY: directory owns this live fd for the call and retains the
                    // lock while the update runs.
                    unsafe { libc::flock(directory.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
                    0
                );
            }
            let state_root_b = temp.path().join("state-b");
            let result = install_bundle_update_with_download(
                &update,
                &install,
                &seal,
                &state_root_b,
                || {
                    if replaced_while_downloading {
                        std::fs::rename(&install.prefix, temp.path().join("displaced.app"))?;
                        seed_bundle(temp.path(), "kettle.app");
                        std::fs::write(&install.marker_path, &plist)?;
                    }
                    Ok(archive)
                },
            );
            assert!(
                matches!(result, Err(UpdateError::UpdateLocked)),
                "an update must hold a lock on the current live bundle: {result:?}"
            );
            assert_eq!(
                std::fs::read_to_string(&install.marker_path).unwrap(),
                plist
            );
        }
    }

    #[test]
    fn stale_bundle_update_cannot_replace_a_newer_live_bundle() {
        for advanced_before_lock in [true, false] {
            let temp = kettle_test_support::private_tempdir("kettle-macos-version-");
            let seal = StubSeal::official();
            let executable = seed_bundle(temp.path(), "kettle.app");
            let install = locate_bundle_install(&executable, &seal).unwrap();
            let write_version = |version: &str| {
                std::fs::write(
                    &install.marker_path,
                    format!(
                        "<plist version=\"1.0\"><dict>\
                         <key>CFBundleShortVersionString</key><string>{version}</string>\
                         </dict></plist>"
                    ),
                )
                .unwrap();
            };
            write_version(env!("CARGO_PKG_VERSION"));
            let archive = official_zip();
            let update = AvailableUpdate {
                version: semver::Version::new(99, 0, 0),
                tag: "v99.0.0".into(),
                release_url: "https://example.invalid/release".into(),
                download_url: None,
                asset: Some(crate::ManifestAsset {
                    target: current_target().unwrap().into(),
                    name: "kettle-macos-universal.zip".into(),
                    size: archive.len() as u64,
                    sha256: hex::encode(Sha256::digest(&archive)),
                }),
                signed_manifest: None,
            };

            let state_root = temp.path().join("state");
            if advanced_before_lock {
                let held = kettle_state::ExclusiveFileLock::try_acquire(
                    &update_lock_path(&install.prefix, &state_root).unwrap(),
                )
                .unwrap()
                .unwrap();
                write_version("100.0.0");
                drop(held);
            }
            let error =
                install_bundle_update_with_download(&update, &install, &seal, &state_root, || {
                    assert!(
                        !advanced_before_lock,
                        "a stale update must stop before download"
                    );
                    write_version("100.0.0");
                    Ok(archive)
                })
                .unwrap_err();
            assert!(matches!(
                error,
                UpdateError::Rollback { candidate, installed }
                    if candidate == update.version
                        && installed == semver::Version::new(100, 0, 0)
            ));
            assert!(
                std::fs::read_to_string(&install.marker_path)
                    .unwrap()
                    .contains("<string>100.0.0</string>")
            );
            assert!(std::fs::read_dir(temp.path()).unwrap().all(|entry| {
                !entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(STAGED_PREFIX)
            }));
        }
    }

    #[test]
    fn an_install_in_a_group_writable_directory_can_still_update() {
        // `/Applications` is `drwxrwxr-x root:admin`, and the private-file
        // helper refuses to create a lock in a directory an untrusted principal
        // can write. A lock beside the bundle would make `kettle update` fail
        // before staging anything, in the only install location the docs tell
        // people to use. A private 0700 test directory cannot catch that.
        let temp = kettle_test_support::private_tempdir("kettle-macos-shared-");
        let applications = temp.path().join("Applications");
        std::fs::create_dir_all(&applications).unwrap();
        std::fs::set_permissions(&applications, std::fs::Permissions::from_mode(0o775)).unwrap();
        assert_eq!(mode_of(&applications), 0o775, "the parent really is shared");

        let executable = seed_bundle(&applications, "kettle.app");
        let bundle = locate_bundle_install(&executable, &StubSeal::official())
            .unwrap()
            .prefix;

        let state_root = temp.path().join("state");
        let lock_path =
            update_lock_path(&bundle, &state_root).expect("a private lock path is available");
        assert!(
            !lock_path.starts_with(&applications),
            "the lock must not be created beside the bundle: {}",
            lock_path.display()
        );
        kettle_state::ExclusiveFileLock::try_acquire(&lock_path)
            .expect("a shared parent must not stop the updater taking its lock")
            .expect("the lock is free");
    }

    #[test]
    fn the_sweep_and_the_updater_agree_on_one_lock() {
        // Both key the lock by the bundle path, so they have to normalize it
        // the same way. If one canonicalizes and the other does not, a symlink
        // anywhere above the bundle gives them different locks and the mutual
        // exclusion quietly stops working.
        let temp = kettle_test_support::private_tempdir("kettle-macos-agree-");
        let root = temp.path();
        let real = root.join("real");
        std::fs::create_dir_all(&real).unwrap();
        let executable = seed_bundle(&real, "kettle.app");
        std::os::unix::fs::symlink(&real, root.join("link")).unwrap();

        let leftover = real.join(".kettle-update-previous-1");
        std::fs::create_dir_all(&leftover).unwrap();

        let state_root = root.join("state");
        let canonical = locate_bundle_install(&executable, &StubSeal::official())
            .unwrap()
            .prefix;
        record_leftover(
            &leftover,
            &update_lock_path(&canonical, &state_root)
                .unwrap()
                .with_extension("transactions"),
        );
        // Stand in for an update in flight, holding the lock the updater
        // would hold.
        let held = kettle_state::ExclusiveFileLock::try_acquire(
            &update_lock_path(&canonical, &state_root).unwrap(),
        )
        .unwrap()
        .expect("the lock is free to begin with");

        // Start a process whose executable path reaches the same bundle
        // through a symlink. It must resolve to the same lock, find it
        // held, and leave the in-flight files alone.
        sweep_leftovers_beside_with_state_root(
            &root.join("link/kettle.app/Contents/MacOS/kettle"),
            &state_root,
        );
        assert!(
            leftover.exists(),
            "the sweep took a different lock and deleted files an update was using"
        );

        drop(held);
        sweep_leftovers_beside_with_state_root(
            &root.join("link/kettle.app/Contents/MacOS/kettle"),
            &state_root,
        );
        assert!(!leftover.exists(), "and sweeps once the lock is free");
    }

    #[test]
    fn each_install_gets_its_own_update_lock() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-locks-");
        let state_root = temp.path().join("state");
        let one = update_lock_path(Path::new("/Applications/kettle.app"), &state_root).unwrap();
        let two = update_lock_path(
            Path::new("/Users/someone/Applications/kettle.app"),
            &state_root,
        )
        .unwrap();
        assert_ne!(
            one, two,
            "two installs must not serialize against each other"
        );
        assert_eq!(
            one,
            update_lock_path(Path::new("/Applications/kettle.app"), &state_root).unwrap()
        );
        for path in [&one, &two] {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            assert!(
                !name.contains("Applications"),
                "the lock name should not carry the install path: {name}"
            );
        }
    }

    #[test]
    fn the_startup_sweep_only_runs_inside_a_bundle() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-startup-");
        let root = temp.path();
        let leftover = root.join(".kettle-update-previous-1");
        std::fs::create_dir_all(&leftover).unwrap();

        // A binary that is not inside an .app must not sweep its own directory.
        // Otherwise a `cargo run` from a checkout, or a copy sitting in a
        // downloads folder, would start deleting neighbouring paths.
        let loose = root.join("kettle");
        std::fs::write(&loose, b"mach-o").unwrap();
        let executable = seed_bundle(root, "kettle.app");
        let state_root = root.join("state");
        sweep_leftovers_beside_with_state_root(&loose, &state_root);
        assert!(leftover.exists(), "a non-bundle binary sweeps nothing");

        // From inside the bundle, the sibling leftover goes.
        let bundle = bundle_of(&executable.canonicalize().unwrap()).unwrap();
        record_leftover(
            &leftover,
            &update_lock_path(&bundle, &state_root)
                .unwrap()
                .with_extension("transactions"),
        );
        sweep_leftovers_beside_with_state_root(&executable, &state_root);
        assert!(!leftover.exists());
        assert!(root.join("kettle.app").exists(), "the live bundle survives");
    }

    #[test]
    fn the_startup_sweep_stands_down_while_an_update_is_in_flight() {
        // Two windows opening while a third is mid-update must not delete the
        // staging directory the updater is still filling. There are two
        // independent brakes, and this checks both, because the first one can
        // be defeated by two processes inheriting different environments.
        let temp = kettle_test_support::private_tempdir("kettle-macos-sweeplock-");
        let root = temp.path();
        let staging = create_staging(root, "inflight").unwrap();
        let in_flight = staging.path.clone();
        let lock_path = root.join("update.lock");

        // The process-wide update lock.
        let held = kettle_state::ExclusiveFileLock::try_acquire(&lock_path)
            .unwrap()
            .expect("the lock is free to begin with");
        sweep_locked(root, &lock_path);
        assert!(
            in_flight.exists(),
            "an in-flight staging directory must survive another process starting"
        );
        drop(held);

        // And the directory's own advisory lock, which is the backstop: a
        // process that resolved a different lock path still finds this held.
        sweep_locked(root, &lock_path);
        assert!(
            in_flight.exists(),
            "the staging directory's own lock must stop a sweep that got past the file lock"
        );

        // Once the update is done and the descriptor closes, it goes.
        drop(staging);
        sweep_locked(root, &lock_path);
        assert!(!in_flight.exists(), "and is swept once nothing holds it");
    }

    #[test]
    fn a_swap_exchanges_two_bundles_without_either_disappearing() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-swap-");
        let root = temp.path();
        let staging = create_staging(root, "s1").unwrap();
        let live = root.join("kettle.app");

        std::fs::create_dir_all(staging.bundle().join("Contents/MacOS")).unwrap();
        std::fs::write(staging.bundle().join("Contents/MacOS/kettle"), "new").unwrap();
        std::fs::write(
            staging.bundle().join("Contents/MacOS/kettle-media-worker"),
            "new-worker",
        )
        .unwrap();
        std::fs::create_dir_all(live.join("Contents/MacOS")).unwrap();
        std::fs::write(live.join("Contents/MacOS/kettle"), "old").unwrap();
        std::fs::write(
            live.join("Contents/MacOS/kettle-media-worker"),
            "old-worker",
        )
        .unwrap();

        let parent = open_directory(root).unwrap();
        kettle_state::swap_directory_entries(
            &staging.directory,
            std::ffi::OsStr::new(ARCHIVE_ROOT),
            &parent,
            std::ffi::OsStr::new("kettle.app"),
        )
        .unwrap();

        let read =
            |path: &Path| std::fs::read_to_string(path.join("Contents/MacOS/kettle")).unwrap();
        assert_eq!(read(&live), "new", "the live path now holds the update");
        assert_eq!(
            read(&staging.bundle()),
            "old",
            "and the displaced bundle is still readable, which is what lets a \
             running process keep reading its own resources"
        );
        assert_eq!(
            std::fs::read_to_string(live.join("Contents/MacOS/kettle-media-worker")).unwrap(),
            "new-worker"
        );
        assert_eq!(
            std::fs::read_to_string(staging.bundle().join("Contents/MacOS/kettle-media-worker"))
                .unwrap(),
            "old-worker"
        );
        // The same exchange restores the complete previous pair.
        kettle_state::swap_directory_entries(
            &staging.directory,
            std::ffi::OsStr::new(ARCHIVE_ROOT),
            &parent,
            std::ffi::OsStr::new("kettle.app"),
        )
        .unwrap();
        assert_eq!(read(&live), "old");
        assert_eq!(
            std::fs::read_to_string(live.join("Contents/MacOS/kettle-media-worker")).unwrap(),
            "old-worker"
        );
    }

    #[test]
    fn a_swap_survives_its_staging_directory_being_renamed_away() {
        // The substitution this closes. An attacker who can write the enclosing
        // directory (every administrator, for `/Applications`) renames the
        // staged tree aside after verification and puts their own under the
        // name. Resolving the source against a descriptor taken at creation
        // means the exchange still moves the bytes that were verified.
        let temp = kettle_test_support::private_tempdir("kettle-macos-substitute-");
        let root = temp.path();
        let staging = create_staging(root, "s2").unwrap();
        std::fs::create_dir_all(staging.bundle()).unwrap();
        std::fs::write(staging.bundle().join("marker"), "verified").unwrap();

        let live = root.join("kettle.app");
        std::fs::create_dir_all(&live).unwrap();
        std::fs::write(live.join("marker"), "old").unwrap();

        // Attacker moves ours aside and plants a replacement at the same path.
        let hijack = root.join("attacker-copy");
        std::fs::rename(&staging.path, &hijack).unwrap();
        std::fs::create_dir_all(staging.path.join(ARCHIVE_ROOT)).unwrap();
        std::fs::write(staging.bundle().join("marker"), "malicious").unwrap();

        let parent = open_directory(root).unwrap();
        kettle_state::swap_directory_entries(
            &staging.directory,
            std::ffi::OsStr::new(ARCHIVE_ROOT),
            &parent,
            std::ffi::OsStr::new("kettle.app"),
        )
        .unwrap();

        assert_eq!(
            std::fs::read_to_string(live.join("marker")).unwrap(),
            "verified",
            "the exchange must move the verified tree, not whatever now sits at that path"
        );
    }

    /// The whole path against a genuinely notarized archive, with the real
    /// `codesign` and `spctl` rather than the stub.
    ///
    /// Skipped unless `KETTLE_MACOS_ARCHIVE` points at a published
    /// `kettle-macos-universal.zip`. The bytes are 27 MiB and cannot be
    /// committed, and no synthesized fixture can be notarized, so this is the
    /// only way to exercise [`AppleSeal`] for real. `just macos-update-smoke`
    /// downloads the archive and sets the variable.
    #[test]
    fn a_published_archive_extracts_verifies_and_swaps_for_real() {
        let Ok(archive) = std::env::var("KETTLE_MACOS_ARCHIVE") else {
            // Like the mermaid gate, a missing archive skips locally but
            // fails when `KETTLE_MACOS_ARCHIVE_REQUIRED` is set, so a run that
            // claims to cover this cannot quietly skip.
            assert!(
                std::env::var("KETTLE_MACOS_ARCHIVE_REQUIRED").is_err(),
                "KETTLE_MACOS_ARCHIVE_REQUIRED is set but KETTLE_MACOS_ARCHIVE is not; \
                 the live macOS update check cannot run"
            );
            eprintln!(
                "skipped: set KETTLE_MACOS_ARCHIVE to a published kettle-macos-universal.zip"
            );
            return;
        };
        let archive = std::fs::read(&archive).expect("KETTLE_MACOS_ARCHIVE is readable");
        let temp = kettle_test_support::private_tempdir("kettle-macos-live-");
        let root = temp.path();

        // One extraction stands in for the installed app, the other is the
        // update being staged beside it.
        let installed = create_staging(root, "live-a").unwrap();
        extract_bundle_into(&installed, &archive).unwrap();
        std::fs::rename(installed.bundle(), root.join("kettle.app")).unwrap();
        let live = root.join("kettle.app");

        let staging = create_staging(root, "live-b").unwrap();
        stage_verified_bundle(&staging, &archive, &AppleSeal).expect(
            "a published archive must satisfy codesign and spctl after plain zip extraction",
        );

        // The installed copy must also read as ours, which is what gates
        // `kettle update` on a real machine.
        let install = locate_bundle_install(&live.join("Contents/MacOS/kettle"), &AppleSeal)
            .expect("an extracted release bundle is a managed install");
        assert_eq!(install.prefix, live.canonicalize().unwrap());

        let parent = open_directory(root).unwrap();
        kettle_state::swap_directory_entries(
            &staging.directory,
            std::ffi::OsStr::new(ARCHIVE_ROOT),
            &parent,
            std::ffi::OsStr::new("kettle.app"),
        )
        .unwrap();
        AppleSeal
            .notarized(&live, None)
            .expect("the swapped-in bundle is still notarized");
        assert!(
            live.join("Contents/CodeResources").exists(),
            "the stapled ticket survived extraction and the swap"
        );
    }

    fn info_plist(version: &str) -> String {
        format!(
            "<plist version=\"1.0\"><dict><key>CFBundleShortVersionString</key>\
             <string>{version}</string></dict></plist>"
        )
    }

    /// A displaced bundle as an update leaves one: a private `0700` directory
    /// holding only `kettle.app`, here without any transaction record.
    fn seed_displaced(root: &Path, name: &str, version: &str) -> PathBuf {
        let leftover = root.join(name);
        let contents = leftover.join(ARCHIVE_ROOT).join("Contents");
        std::fs::create_dir_all(contents.join("MacOS")).unwrap();
        std::fs::write(contents.join("MacOS/kettle"), b"mach-o").unwrap();
        std::fs::write(contents.join("Info.plist"), info_plist(version)).unwrap();
        std::fs::set_permissions(&leftover, std::fs::Permissions::from_mode(0o700)).unwrap();
        leftover
    }

    /// Counts signature checks, so a test can see one is not repeated, and
    /// records what each was asked to verify: the bundle path and the
    /// `(device, inode)` of the held directory it resolves against.
    struct CountingSeal {
        inner: StubSeal,
        checks: std::cell::Cell<usize>,
        asked: std::cell::RefCell<Vec<Asked>>,
    }

    /// A bundle path and the `(device, inode)` of the bundle found there.
    type Asked = (PathBuf, Option<(u64, u64)>);

    impl CountingSeal {
        fn new(inner: StubSeal) -> Self {
            Self {
                inner,
                checks: std::cell::Cell::new(0),
                asked: std::cell::RefCell::new(Vec::new()),
            }
        }
    }

    impl SealVerifier for CountingSeal {
        fn identity(
            &self,
            bundle: &Path,
            directory: Option<&File>,
        ) -> Result<SignedIdentity, UpdateError> {
            self.checks.set(self.checks.get() + 1);
            assert!(
                directory.is_none(),
                "the bundle is verified by a private path"
            );
            let verified = std::fs::metadata(bundle).unwrap();
            self.asked
                .borrow_mut()
                .push((bundle.to_path_buf(), Some((verified.dev(), verified.ino()))));
            self.inner.identity(bundle, directory)
        }

        fn notarized(&self, bundle: &Path, directory: Option<&File>) -> Result<(), UpdateError> {
            self.inner.notarized(bundle, directory)
        }
    }

    const RUNNING: semver::Version = semver::Version::new(6, 0, 0);

    /// #951: bundles an update displaced, whose transaction records are gone
    /// (5.6.0 wrote none), are earlier official builds the sweep can prove
    /// are its own, so the app removes them instead of warning forever.
    #[test]
    fn unrecorded_displaced_official_bundles_older_than_this_build_are_removed() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-unrecorded-");
        let root = temp.path();
        let executable = seed_bundle(root, "kettle.app");
        let state_root = root.join("state");
        let leftovers = [
            seed_displaced(
                root,
                ".kettle-update-previous-39483-1793354175937283000",
                "5.6.0",
            ),
            seed_displaced(
                root,
                ".kettle-update-previous-2818-1793827181830941000",
                "5.8.2",
            ),
        ];

        // The startup sweep every command runs still leaves them alone.
        sweep_leftovers_beside_with_state_root(&executable, &state_root);
        assert!(leftovers.iter().all(|leftover| leftover.exists()));
        let identities = leftovers.each_ref().map(|leftover| {
            let metadata = std::fs::metadata(leftover.join(ARCHIVE_ROOT)).unwrap();
            (metadata.dev(), metadata.ino())
        });
        let seal = CountingSeal::new(StubSeal::official());

        let notice = tidy_leftovers_beside_with(&executable, &state_root, &seal, &RUNNING);

        for leftover in &leftovers {
            assert!(!leftover.exists(), "{} survived", leftover.display());
        }
        // Each signature was checked on the held bundle, moved under the
        // private state root where nobody else can rename anything, never by a
        // path through the shared parent.
        let proof_root = state_root.join("kettle");
        let mut verified = Vec::new();
        for (path, identity) in seal.asked.borrow().iter() {
            assert!(path.starts_with(&proof_root), "{}", path.display());
            assert!(!path.starts_with(root.join(".kettle-update-previous-")));
            assert_eq!(path.file_name().unwrap(), ARCHIVE_ROOT);
            verified.push(identity.unwrap());
        }
        verified.sort();
        let mut expected = identities.to_vec();
        expected.sort();
        assert_eq!(verified, expected);
        assert_no_quarantined_bundles(&state_root);
        assert_eq!(notice, None, "nothing is left to name");
        assert_eq!(std::fs::read(&executable).unwrap(), b"mach-o");
    }

    /// Everything the proof cannot establish stays exactly where it is.
    #[test]
    fn a_leftover_that_is_not_provably_an_earlier_official_build_is_kept() {
        let cases: [(&str, StubSeal); 11] = [
            (
                "another team",
                StubSeal::signed_by(BUNDLE_IDENTIFIER, "ZZZZZZZZZZ"),
            ),
            ("ad-hoc", StubSeal::signed_by(BUNDLE_IDENTIFIER, "not set")),
            (
                "another app",
                StubSeal::signed_by("org.example.other", TEAM_IDENTIFIER),
            ),
            ("same version", StubSeal::official()),
            ("newer version", StubSeal::official()),
            ("shared mode", StubSeal::official()),
            ("extra entry", StubSeal::official()),
            ("access list", StubSeal::official()),
            ("bundle link", StubSeal::official()),
            ("no version", StubSeal::official()),
            ("version is not SemVer", StubSeal::official()),
        ];
        for (case, seal) in cases {
            let temp = kettle_test_support::private_tempdir("kettle-macos-unproven-");
            let root = temp.path();
            let executable = seed_bundle(root, "kettle.app");
            let version = match case {
                "same version" => "6.0.0",
                "newer version" => "6.0.1",
                "version is not SemVer" => "5.6",
                _ => "5.6.0",
            };
            let leftover = seed_displaced(root, ".kettle-update-previous-1-1", version);
            match case {
                "shared mode" => {
                    std::fs::set_permissions(&leftover, std::fs::Permissions::from_mode(0o755))
                        .unwrap();
                }
                "extra entry" => std::fs::write(leftover.join("notes.txt"), b"keep").unwrap(),
                "no version" => std::fs::write(
                    leftover.join("kettle.app/Contents/Info.plist"),
                    "<plist version=\"1.0\"><dict></dict></plist>",
                )
                .unwrap(),
                "access list" => assert!(
                    Command::new("/bin/chmod")
                        .arg("+a")
                        .arg("everyone allow list,search")
                        .arg(&leftover)
                        .status()
                        .unwrap()
                        .success()
                ),
                "bundle link" => {
                    std::fs::rename(leftover.join(ARCHIVE_ROOT), root.join("Elsewhere.app"))
                        .unwrap();
                    std::os::unix::fs::symlink(
                        root.join("Elsewhere.app"),
                        leftover.join(ARCHIVE_ROOT),
                    )
                    .unwrap();
                }
                _ => {}
            }

            let notice =
                tidy_leftovers_beside_with(&executable, &root.join("state"), &seal, &RUNNING);

            assert!(leftover.is_dir(), "{case}: the leftover was removed");
            let plist = if case == "bundle link" {
                root.join("Elsewhere.app/Contents/Info.plist")
            } else {
                leftover.join("kettle.app/Contents/Info.plist")
            };
            let expected = if case == "no version" {
                "<plist version=\"1.0\"><dict></dict></plist>".to_string()
            } else {
                info_plist(version)
            };
            assert_eq!(
                std::fs::read_to_string(plist).unwrap(),
                expected,
                "{case}: the bundle was touched"
            );
            if case == "extra entry" {
                assert_eq!(std::fs::read(leftover.join("notes.txt")).unwrap(), b"keep");
            }
            assert_no_quarantined_bundles(&root.join("state"));
            let notice = notice.unwrap_or_else(|| panic!("{case}: nothing named the leftover"));
            assert!(
                notice.contains(&leftover.display().to_string()),
                "{case}: {notice}"
            );
        }
    }

    /// Nothing may be left in a quarantine directory once the pass is over.
    fn assert_no_quarantined_bundles(state_root: &Path) {
        let Ok(entries) = std::fs::read_dir(state_root.join("kettle")) else {
            return;
        };
        for entry in entries {
            let path = entry.unwrap().path();
            if path
                .extension()
                .is_some_and(|extension| extension == "proof")
            {
                let left = std::fs::read_dir(&path).unwrap().count();
                assert_eq!(
                    left,
                    0,
                    "{} still holds a quarantined bundle",
                    path.display()
                );
            }
        }
    }

    /// Swaps the bundle it is asked about for another directory, as root or
    /// this user could, then vouches for whatever is there.
    struct SwappingSeal;

    impl SealVerifier for SwappingSeal {
        fn identity(
            &self,
            bundle: &Path,
            _directory: Option<&File>,
        ) -> Result<SignedIdentity, UpdateError> {
            std::fs::rename(bundle, bundle.with_file_name("verified-aside.app")).unwrap();
            // A plausible bundle, so every later check would pass on it.
            std::fs::create_dir_all(bundle.join("Contents")).unwrap();
            std::fs::write(bundle.join("Contents/Info.plist"), info_plist("5.6.0")).unwrap();
            std::fs::write(bundle.join("decoy"), b"keep").unwrap();
            StubSeal::official().identity(bundle, None)
        }

        fn notarized(&self, _bundle: &Path, _directory: Option<&File>) -> Result<(), UpdateError> {
            Ok(())
        }
    }

    /// The bundle is checked again after its signature: one that changed while
    /// it was being verified is not removed, and neither is what replaced it.
    #[test]
    fn a_bundle_swapped_while_it_is_verified_is_not_removed() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-swapped-");
        let root = temp.path();
        let executable = seed_bundle(root, "kettle.app");
        let state_root = root.join("state");
        let leftover = seed_displaced(root, ".kettle-update-previous-2-2", "5.6.0");

        let notice = tidy_leftovers_beside_with(&executable, &state_root, &SwappingSeal, &RUNNING);

        assert!(leftover.is_dir(), "the leftover folder went");
        let quarantined = std::fs::read_dir(state_root.join("kettle"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "proof")
            })
            .and_then(|proof| std::fs::read_dir(proof).unwrap().next())
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(
            std::fs::read(quarantined.join("kettle.app/decoy")).unwrap(),
            b"keep",
            "what replaced the bundle was removed"
        );
        let verified = quarantined.join("verified-aside.app/Contents/Info.plist");
        assert!(
            verified.exists(),
            "the bundle that was verified was removed after it changed"
        );
        assert_eq!(
            std::fs::read_to_string(verified).unwrap(),
            info_plist("5.6.0")
        );
        assert!(notice.is_some_and(|notice| notice.contains(&leftover.display().to_string())));
    }

    /// Dies where codesign would run, as a force quit or a crash would.
    struct DyingSeal;

    impl SealVerifier for DyingSeal {
        fn identity(
            &self,
            _bundle: &Path,
            _directory: Option<&File>,
        ) -> Result<SignedIdentity, UpdateError> {
            panic!("the process died during the proof");
        }

        fn notarized(&self, _bundle: &Path, _directory: Option<&File>) -> Result<(), UpdateError> {
            Ok(())
        }
    }

    /// Run a pass whose verifier dies, leaving the bundle in quarantine.
    fn die_during_proof(executable: &Path, state_root: &Path) {
        let died = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            tidy_leftovers_beside_with(executable, state_root, &DyingSeal, &RUNNING)
        }));
        assert!(died.is_err());
    }

    /// The bundles quarantine holds, wherever a pass left them.
    fn quarantined_bundles(state_root: &Path) -> Vec<PathBuf> {
        let mut bundles = Vec::new();
        for entry in std::fs::read_dir(state_root.join("kettle")).unwrap() {
            let proof = entry.unwrap().path();
            if proof
                .extension()
                .is_some_and(|extension| extension == "proof")
            {
                for held in std::fs::read_dir(&proof).unwrap() {
                    let bundle = held.unwrap().path().join(ARCHIVE_ROOT);
                    if bundle.exists() {
                        bundles.push(bundle);
                    }
                }
            }
        }
        bundles
    }

    /// A process that dies during the proof leaves the bundle in quarantine.
    /// The next pass puts it back, and a fresh proof decides: an official older
    /// build is removed, anything else is back in its folder and named there.
    #[test]
    fn a_bundle_a_dead_process_left_in_quarantine_goes_back_to_its_folder() {
        for proven in [true, false] {
            let temp = kettle_test_support::private_tempdir("kettle-macos-died-");
            let root = temp.path();
            let executable = seed_bundle(root, "kettle.app");
            let state_root = root.join("state");
            let leftover = seed_displaced(root, ".kettle-update-previous-4-4", "5.6.0");

            die_during_proof(&executable, &state_root);
            assert_eq!(quarantined_bundles(&state_root).len(), 1);
            assert!(!leftover.join(ARCHIVE_ROOT).exists());

            let seal = if proven {
                StubSeal::official()
            } else {
                StubSeal::signed_by(BUNDLE_IDENTIFIER, "not set")
            };
            let notice = tidy_leftovers_beside_with(&executable, &state_root, &seal, &RUNNING);

            assert_no_quarantined_bundles(&state_root);
            if proven {
                assert!(!leftover.exists(), "the fresh proof did not remove it");
                assert_eq!(notice, None);
            } else {
                assert_eq!(
                    std::fs::read_to_string(leftover.join("kettle.app/Contents/Info.plist"))
                        .unwrap(),
                    info_plist("5.6.0"),
                    "the bundle did not go back to its folder"
                );
                assert!(
                    notice.is_some_and(|notice| notice.contains(&leftover.display().to_string()))
                );
            }
        }
    }

    /// A bundle whose folder is gone stays in quarantine, undeleted, and the
    /// notice says where it is, once.
    #[test]
    fn a_quarantined_bundle_that_cannot_go_back_is_named_and_kept() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-stranded-");
        let root = temp.path();
        let executable = seed_bundle(root, "kettle.app");
        let state_root = root.join("state");
        let leftover = seed_displaced(root, ".kettle-update-previous-5-5", "5.6.0");
        die_during_proof(&executable, &state_root);
        // Someone who can write the parent removed the emptied folder.
        std::fs::remove_dir(&leftover).unwrap();
        let [bundle] = quarantined_bundles(&state_root).try_into().unwrap();

        let notice =
            tidy_leftovers_beside_with(&executable, &state_root, &StubSeal::official(), &RUNNING)
                .expect("a stranded bundle is named");

        assert!(notice.contains(&bundle.display().to_string()), "{notice}");
        assert!(
            bundle.join("Contents/Info.plist").exists(),
            "it was deleted without a proof"
        );
        assert_eq!(
            tidy_leftovers_beside_with(&executable, &state_root, &StubSeal::official(), &RUNNING),
            None,
            "the same stranded bundle is named once"
        );
        assert!(bundle.exists());
    }

    /// A bundle a dead process left in quarantine, and the folder it came from.
    fn stranded_bundle(
        prefix: &str,
    ) -> (
        kettle_test_support::PrivateTempDir,
        PathBuf,
        PathBuf,
        PathBuf,
        PathBuf,
    ) {
        let temp = kettle_test_support::private_tempdir(prefix);
        let root = temp.path().to_path_buf();
        let executable = seed_bundle(&root, "kettle.app");
        let state_root = root.join("state");
        let leftover = seed_displaced(&root, ".kettle-update-previous-4-4", "5.6.0");
        die_during_proof(&executable, &state_root);
        let [bundle] = quarantined_bundles(&state_root).try_into().unwrap();
        (temp, executable, state_root, leftover, bundle)
    }

    /// The bundle stayed in quarantine, undeleted, and the notice says where.
    fn assert_kept_and_named(bundle: &Path, folder: &Path, notice: Option<String>) {
        assert!(
            bundle.join("Contents/Info.plist").exists(),
            "the quarantined bundle moved or was deleted"
        );
        assert!(
            !folder.join(ARCHIVE_ROOT).exists(),
            "the bundle went into a folder that is not the one it came from"
        );
        assert!(
            notice
                .as_ref()
                .is_some_and(|notice| notice.contains(&bundle.display().to_string())),
            "{notice:?}"
        );
    }

    /// The folder a bundle goes back to is the one it came from, by device
    /// and inode, not whatever now has its name or the name in the record.
    #[test]
    fn a_quarantined_bundle_goes_back_only_to_the_folder_it_came_from() {
        for case in [
            "recreated under the same name",
            "record names another folder",
        ] {
            let (temp, executable, state_root, leftover, bundle) =
                stranded_bundle("kettle-macos-origin-");
            let target = if case == "recreated under the same name" {
                std::fs::rename(&leftover, temp.path().join("moved-away")).unwrap();
                leftover.clone()
            } else {
                let other = temp.path().join(".kettle-update-previous-7-7");
                let record = bundle.parent().unwrap().join(ORIGIN_RECORD);
                let mut origin: serde_json::Value =
                    serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
                origin["folder"] = other.display().to_string().into();
                std::fs::write(&record, serde_json::to_vec(&origin).unwrap()).unwrap();
                other
            };
            // As private and empty as the original was.
            std::fs::create_dir(&target).unwrap();
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o700)).unwrap();

            let notice = tidy_leftovers_beside_with(
                &executable,
                &state_root,
                &StubSeal::official(),
                &RUNNING,
            );

            assert_kept_and_named(&bundle, &target, notice);
        }
    }

    /// The folder must also still be empty: anything in it now is not the
    /// updater's, and the bundle is not put beside it.
    #[test]
    fn a_quarantined_bundle_does_not_go_back_into_a_folder_that_holds_something() {
        let (_temp, executable, state_root, leftover, bundle) =
            stranded_bundle("kettle-macos-origin-full-");
        std::fs::write(leftover.join("note.txt"), b"mine").unwrap();

        let notice =
            tidy_leftovers_beside_with(&executable, &state_root, &StubSeal::official(), &RUNNING);

        assert_kept_and_named(&bundle, &leftover, notice);
        assert_eq!(std::fs::read(leftover.join("note.txt")).unwrap(), b"mine");
    }

    /// A quarantine directory that cannot be listed is named, and keeps the
    /// record that lets a later pass put its bundle back.
    #[test]
    fn a_quarantine_that_cannot_be_listed_keeps_its_record_and_is_named() {
        let (_temp, executable, state_root, leftover, bundle) =
            stranded_bundle("kettle-macos-origin-unlisted-");
        let held = bundle.parent().unwrap().to_path_buf();
        for index in 0..4 {
            std::fs::write(held.join(format!("extra-{index}")), b"x").unwrap();
        }

        let notice =
            tidy_leftovers_beside_with(&executable, &state_root, &StubSeal::official(), &RUNNING);

        assert!(
            held.join(ORIGIN_RECORD).exists(),
            "the origin record was deleted"
        );
        assert_kept_and_named(&bundle, &leftover, notice);
    }

    #[test]
    fn empty_quarantine_directories_are_removed() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-emptyproof-");
        let root = temp.path();
        let executable = seed_bundle(root, "kettle.app");
        let state_root = root.join("state");
        let bundle = bundle_of(&executable.canonicalize().unwrap()).unwrap();
        let proof = update_lock_path(&bundle, &state_root)
            .unwrap()
            .with_extension("proof");
        let early = proof.join("1-1");
        kettle_state::create_private_dirs(&early).unwrap();

        tidy_leftovers_beside_with(&executable, &state_root, &StubSeal::official(), &RUNNING);

        assert!(!early.exists(), "an empty quarantine directory was kept");
    }

    /// Fails the first check as a tool that cannot start would, then works.
    struct FlakySeal {
        failed: std::cell::Cell<bool>,
    }

    impl SealVerifier for FlakySeal {
        fn identity(
            &self,
            bundle: &Path,
            directory: Option<&File>,
        ) -> Result<SignedIdentity, UpdateError> {
            if !self.failed.replace(true) {
                return Err(UpdateError::Io(std::io::Error::other(
                    "could not run /usr/bin/codesign",
                )));
            }
            StubSeal::official().identity(bundle, directory)
        }

        fn notarized(&self, _bundle: &Path, _directory: Option<&File>) -> Result<(), UpdateError> {
            Ok(())
        }
    }

    /// A proof that could not run is tried again by the same build; only one
    /// that ran and said no is skipped.
    #[test]
    fn a_proof_that_could_not_run_is_tried_again() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-retry-");
        let root = temp.path();
        let executable = seed_bundle(root, "kettle.app");
        let state_root = root.join("state");
        let leftover = seed_displaced(root, ".kettle-update-previous-3-3", "5.6.0");
        let seal = FlakySeal {
            failed: std::cell::Cell::new(false),
        };

        assert!(tidy_leftovers_beside_with(&executable, &state_root, &seal, &RUNNING).is_some());
        assert!(leftover.exists());
        assert_no_quarantined_bundles(&state_root);

        tidy_leftovers_beside_with(&executable, &state_root, &seal, &RUNNING);

        assert!(!leftover.exists(), "the build never checked it again");
    }

    /// The notice names every leftover once, says how to clear it, and comes
    /// back only when a leftover it never named appears.
    #[test]
    fn leftovers_kettle_keeps_are_named_once_per_set() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-notice-");
        let root = temp.path();
        let executable = seed_bundle(root, "kettle.app");
        let state_root = root.join("state");
        let seal = CountingSeal::new(StubSeal::official());
        let current = seed_displaced(root, ".kettle-update-previous-1-1", "6.0.0");
        let staged = seed_displaced(root, ".kettle-update-staged-2-2", "5.6.0");
        // Someone else's name, made to be printed to a terminal.
        let hostile = root.join(".kettle-update-staged-\u{1b}]0;x\u{7}\u{202e}");
        std::fs::create_dir(&hostile).unwrap();
        std::os::unix::fs::symlink(
            root.join("kettle.app"),
            root.join(".kettle-update-previous-3-3"),
        )
        .unwrap();
        let tidy = || tidy_leftovers_beside_with(&executable, &state_root, &seal, &RUNNING);

        let notice = tidy().expect("the first pass names what it keeps");
        for name in [
            ".kettle-update-previous-1-1",
            ".kettle-update-staged-2-2",
            ".kettle-update-previous-3-3",
        ] {
            assert!(
                notice.contains(&root.join(name).display().to_string()),
                "{name} missing from: {notice}"
            );
        }
        assert!(notice.contains("safe to delete"), "{notice}");
        assert!(
            !notice.contains(['\u{1b}', '\u{7}', '\u{202e}']),
            "a leftover's name reached the notice raw: {notice:?}"
        );
        assert!(
            notice.contains(r".kettle-update-staged-\u{1b}]0;x\u{7}\u{202e}"),
            "{notice}"
        );
        std::fs::remove_dir(&hostile).unwrap();
        assert!(current.is_dir() && staged.is_dir());
        assert!(
            std::fs::symlink_metadata(root.join(".kettle-update-previous-3-3"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        let checks = seal.checks.get();
        assert_eq!(
            checks, 1,
            "only the displaced bundle is worth a signature check"
        );

        assert_eq!(tidy(), None, "the same set is not named twice");
        assert_eq!(
            seal.checks.get(),
            checks,
            "a refused leftover is not re-verified at every launch"
        );

        let newer = seed_displaced(root, ".kettle-update-previous-4-4", "6.1.0");
        let notice = tidy().expect("a new leftover earns a notice");
        assert!(notice.contains(&newer.display().to_string()), "{notice}");
        assert!(notice.contains(&current.display().to_string()), "{notice}");

        std::fs::remove_dir_all(&newer).unwrap();
        assert_eq!(tidy(), None, "deleting a leftover is not news");
        std::fs::remove_dir_all(&current).unwrap();
        std::fs::remove_dir_all(&staged).unwrap();
        std::fs::remove_file(root.join(".kettle-update-previous-3-3")).unwrap();
        assert_eq!(tidy(), None);
        let bundle = bundle_of(&executable.canonicalize().unwrap()).unwrap();
        let record = update_lock_path(&bundle, &state_root)
            .unwrap()
            .with_extension("leftovers");
        assert!(!record.exists(), "no record outlives its leftovers");

        // The same name on a new directory is a new leftover.
        let recreated = seed_displaced(root, ".kettle-update-previous-1-1", "6.0.0");
        assert!(tidy().is_some_and(|notice| notice.contains(&recreated.display().to_string())));
    }

    #[test]
    fn a_leftover_an_update_is_using_is_neither_removed_nor_named() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-busy-");
        let root = temp.path();
        let executable = seed_bundle(root, "kettle.app");
        let leftover = seed_displaced(root, ".kettle-update-previous-5-5", "5.6.0");
        let held = open_directory(&leftover).unwrap();
        // SAFETY: `held` owns a live descriptor and keeps the lock until dropped.
        let locked = unsafe { libc::flock(held.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        assert_eq!(locked, 0);

        let notice = tidy_leftovers_beside_with(
            &executable,
            &root.join("state"),
            &StubSeal::official(),
            &RUNNING,
        );

        assert!(leftover.join("kettle.app/Contents/Info.plist").exists());
        assert_eq!(notice, None);

        // The lock alone kept it: once the update lets go, it is removed.
        drop(held);
        tidy_leftovers_beside_with(
            &executable,
            &root.join("state"),
            &StubSeal::official(),
            &RUNNING,
        );
        assert!(!leftover.exists());
    }

    #[test]
    fn tidying_stands_down_while_the_update_lock_is_held() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-tidylock-");
        let root = temp.path();
        let executable = seed_bundle(root, "kettle.app");
        let state_root = root.join("state");
        let leftover = seed_displaced(root, ".kettle-update-previous-6-6", "5.6.0");
        let bundle = bundle_of(&executable.canonicalize().unwrap()).unwrap();
        let held = kettle_state::ExclusiveFileLock::try_acquire(
            &update_lock_path(&bundle, &state_root).unwrap(),
        )
        .unwrap()
        .unwrap();

        let notice =
            tidy_leftovers_beside_with(&executable, &state_root, &StubSeal::official(), &RUNNING);

        assert!(leftover.exists());
        assert_eq!(notice, None);

        drop(held);
        tidy_leftovers_beside_with(&executable, &state_root, &StubSeal::official(), &RUNNING);
        assert!(!leftover.exists(), "the lock alone kept it");
    }

    /// A bundle one build refused as not older is checked again by a newer
    /// build, which can remove it. Only the build that refused it skips it.
    #[test]
    fn a_newer_build_checks_a_leftover_an_older_build_refused() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-recheck-");
        let root = temp.path();
        let executable = seed_bundle(root, "kettle.app");
        let state_root = root.join("state");
        let leftover = seed_displaced(root, ".kettle-update-previous-9-9", "6.0.0");
        let seal = StubSeal::official();

        assert!(tidy_leftovers_beside_with(&executable, &state_root, &seal, &RUNNING).is_some());
        assert!(leftover.exists(), "6.0.0 is not older than 6.0.0");
        let newer = semver::Version::new(6, 1, 0);

        tidy_leftovers_beside_with(&executable, &state_root, &seal, &newer);

        assert!(!leftover.exists(), "6.1.0 never checked what 6.0.0 refused");
    }

    #[test]
    fn build_metadata_does_not_make_a_bundle_older() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-buildmeta-");
        let root = temp.path();
        let executable = seed_bundle(root, "kettle.app");
        let leftover = seed_displaced(root, ".kettle-update-previous-8-8", "6.0.0");
        let running = semver::Version::parse("6.0.0+local").unwrap();

        tidy_leftovers_beside_with(
            &executable,
            &root.join("state"),
            &StubSeal::official(),
            &running,
        );

        assert!(leftover.exists());
    }

    /// The parent is the user's own path: its letters stay, but control and
    /// bidirectional formatting characters are escaped like a name's.
    #[test]
    fn the_notice_escapes_control_characters_in_the_parent_path() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-parent-");
        let parent = temp.path().join("Aplicación\u{1b}[2J\u{202e}");
        std::fs::create_dir(&parent).unwrap();
        let name = ".kettle-update-staged-1-1";
        std::fs::create_dir(parent.join(name)).unwrap();
        let leftover = Leftover::of(name, &std::fs::metadata(parent.join(name)).unwrap());

        let notice = leftover_notice(&parent, &[leftover], &[]);

        assert!(!notice.contains(['\u{1b}', '\u{202e}']), "{notice:?}");
        assert!(
            notice.contains(r"Aplicación\u{1b}[2J\u{202e}/.kettle-update-staged-1-1"),
            "{notice}"
        );
    }

    /// #951: every kettle process, `--version` and each `kettle ctl` call
    /// included, runs the startup sweep. It must not write a line or run a
    /// signature check, however many leftovers it has to leave.
    #[test]
    fn the_startup_sweep_is_silent_and_never_checks_a_signature() {
        let source = kettle_test_support::code_only(&kettle_test_support::production_source(
            include_str!("macos.rs"),
        ));
        for function in [
            "fn sweep_leftovers_beside(",
            "fn sweep_leftovers_beside_with_state_root(",
            "fn sweep_locked(",
            "fn sweep_interrupted_updates(",
        ] {
            let body = source
                .split(function)
                .nth(1)
                .and_then(|rest| rest.split("\n}\n").next())
                .unwrap_or_else(|| panic!("{function} not found"));
            for banned in [
                "log::",
                "eprint",
                "print",
                "warn",
                ".identity(",
                ".notarized(",
                "tidy",
                "AppleSeal",
            ] {
                assert!(!body.contains(banned), "{function} contains {banned:?}");
            }
        }

        let temp = kettle_test_support::private_tempdir("kettle-macos-quiet-");
        let root = temp.path();
        let executable = seed_bundle(root, "kettle.app");
        seed_displaced(root, ".kettle-update-previous-7-7", "5.6.0");
        std::fs::create_dir(root.join(".kettle-update-staged-8-8")).unwrap();
        let ((), lines) = kettle_test_support::lines_logged(
            |_| true,
            || sweep_leftovers_beside_with_state_root(&executable, &root.join("state")),
        );
        assert_eq!(lines, Vec::<String>::new());
    }

    #[test]
    fn rename_between_refuses_to_overwrite_existing_previous_directory() {
        let temp = kettle_test_support::private_tempdir("kettle-macos-rename-excl-");
        let root = temp.path();
        let parent_fd = open_directory(root).unwrap();
        let staged = format!("{STAGED_PREFIX}1-1");
        let previous = format!("{PREVIOUS_PREFIX}1-1");
        std::fs::create_dir(root.join(&staged)).unwrap();
        std::fs::write(root.join(&staged).join("marker"), b"staged").unwrap();
        std::fs::create_dir(root.join(&previous)).unwrap();
        std::fs::write(root.join(&previous).join("marker"), b"existing").unwrap();

        let from = c_name(std::ffi::OsStr::new(&staged)).unwrap();
        let to = c_name(std::ffi::OsStr::new(&previous)).unwrap();
        let err = rename_between(&parent_fd, &from, &parent_fd, &to)
            .expect_err("RENAME_EXCL must refuse overwriting an existing target");
        assert!(
            matches!(err, UpdateError::Io(io_err) if io_err.kind() == std::io::ErrorKind::AlreadyExists)
        );
        assert_eq!(
            std::fs::read(root.join(&staged).join("marker")).unwrap(),
            b"staged"
        );
        assert_eq!(
            std::fs::read(root.join(&previous).join("marker")).unwrap(),
            b"existing"
        );

        let fresh = format!("{PREVIOUS_PREFIX}2-2");
        let fresh_name = c_name(std::ffi::OsStr::new(&fresh)).unwrap();
        rename_between(&parent_fd, &from, &parent_fd, &fresh_name).unwrap();
        assert!(!root.join(&staged).exists());
        assert_eq!(
            std::fs::read(root.join(&fresh).join("marker")).unwrap(),
            b"staged"
        );
    }
}
