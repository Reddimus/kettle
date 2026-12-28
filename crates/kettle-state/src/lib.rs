//! Shared persistence primitives for Kettle's small local state files.
//!
//! Writes are staged beside their destination, synced, atomically replaced,
//! and followed by a parent-directory sync on platforms that support it.

mod private;
#[cfg(any(target_os = "linux", test))]
mod private_group;
#[cfg(unix)]
mod tree;

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[cfg(all(test, unix))]
std::thread_local! {
    static FILE_GROUP_ERROR: std::cell::Cell<Option<i32>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) fn test_tempdir() -> kettle_test_support::PrivateTempDir {
    kettle_test_support::private_tempdir("kettle-state-test-")
}

#[cfg(unix)]
pub use private::create_user_selected_file_new_at;
#[cfg(windows)]
pub use private::validate_private_directory;
pub use private::{
    CreatedUserSelectedFile, StagedFilePublishError, StagedUserSelectedFile, create_private_dirs,
    create_private_file_new, create_user_selected_file_new, discard_created_private_file,
    discard_created_private_file_checked, is_kettle_owned_dir_name, open_existing_private_file,
    open_private_file, open_private_file_append, open_trusted_file_read,
    open_trusted_file_read_following_leaf, remove_open_private_file, restrict_private_file,
    stage_user_selected_file_new, stage_user_selected_file_replace, truncate_private_file,
    validate_private_file_parent, validate_trusted_directory,
};
#[cfg(target_os = "linux")]
pub use private_group::group_write_is_owner_only;
#[cfg(unix)]
pub use tree::{
    TreeRemovalLimits, directory_entry_names, directory_is_empty,
    open_directory_for_tree_removal_at, remove_directory_tree_at, remove_owned_readonly_tree_at,
};

/// Whether `path` still names the native file held by `file`.
/// This compares identity, not contents; callers coordinate replacements and
/// check size and modification time separately when those matter.
pub fn path_matches_file(file: &File, path: &Path) -> io::Result<bool> {
    private::same_file_identity(file, path)
}

/// Maximum on-disk size of the shared remote-command spool.
///
/// Sender and receiver both enforce this boundary so an accepted append can
/// never make the receiver discard an earlier valid command batch.
pub const MAX_REMOTE_COMMAND_BYTES: u64 = 1 << 20;

/// Return the deterministic sibling lock path for a remote-command spool.
///
/// The `.lock` suffix is appended to the file name without converting it to
/// UTF-8, so sender and receiver agree for every platform-native path. For
/// example, `remote.cmd` maps to `remote.cmd.lock`.
pub fn remote_command_lock_path(path: &Path) -> PathBuf {
    let mut file_name = path.file_name().unwrap_or_default().to_os_string();
    file_name.push(".lock");
    path.with_file_name(file_name)
}

/// Policy for an atomic file replacement.
///
/// Atomic writes refuse symbolic-link destinations and Windows reparse points.
#[derive(Clone, Copy, Debug)]
pub struct AtomicWriteOptions {
    /// Unix mode for a new file, or for every replacement when
    /// `preserve_permissions` is false.
    pub unix_mode: u32,
    /// Preserve permissions from an existing regular destination. On Unix, if
    /// setting its group returns `EPERM`, keep the staged group and owner rwx,
    /// clear special mode bits, and give both non-owner classes only the rwx
    /// bits shared by the original group and other classes.
    pub preserve_permissions: bool,
}

impl AtomicWriteOptions {
    /// Enforced private user state (`0600` on Unix; a protected current-user
    /// DACL on Windows), even when replacing a more permissive legacy file.
    pub const PRIVATE: Self = Self {
        unix_mode: 0o600,
        preserve_permissions: false,
    };

    /// Preserve an existing regular file's permissions according to
    /// [`Self::preserve_permissions`], while creating a new file privately.
    pub const PRESERVE_PERMISSIONS: Self = Self {
        unix_mode: 0o600,
        preserve_permissions: true,
    };
}

impl Default for AtomicWriteOptions {
    fn default() -> Self {
        Self::PRIVATE
    }
}

/// Atomically and durably replace `destination` with `bytes`. An error
/// after the replacement is in place, when its directory cannot be synced,
/// is an error here too; [`atomic_replace_reporting`] tells the two apart.
pub fn atomic_replace(
    destination: &Path,
    bytes: &[u8],
    options: AtomicWriteOptions,
) -> io::Result<()> {
    match atomic_replace_reporting(destination, bytes, options)? {
        Replaced::Durable => Ok(()),
        Replaced::NotDurable(error) => Err(error),
    }
}

/// What a replacement in place still lacks.
#[derive(Debug)]
pub enum Replaced {
    /// In place and its directory synced: it survives a power loss.
    Durable,
    /// In place, so every read from now on sees it, but its directory could
    /// not be synced: a power loss could still bring the old file back.
    NotDurable(io::Error),
}

/// [`atomic_replace`], telling a failure before the replacement is in place
/// (`Err`, `destination` as it was) from a failure to sync its directory
/// once it is (`Ok(Replaced::NotDurable)`).
pub fn atomic_replace_reporting(
    destination: &Path,
    bytes: &[u8],
    options: AtomicWriteOptions,
) -> io::Result<Replaced> {
    atomic_replace_with_sync(destination, bytes, options, private::sync_guarded_parent)
}

fn atomic_replace_with_sync(
    destination: &Path,
    bytes: &[u8],
    options: AtomicWriteOptions,
    sync_parent: impl FnOnce(&private::PrivateParentGuard) -> io::Result<()>,
) -> io::Result<Replaced> {
    let parent = destination.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("destination has no parent: {}", destination.display()),
        )
    })?;
    private::create_private_parent_dirs(destination).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "create verified private parent for {}: {error}",
                destination.display()
            ),
        )
    })?;

    #[cfg(unix)]
    let mut existing_group = None;
    let (destination_exists, mut existing_permissions) = match fs::symlink_metadata(destination) {
        Ok(metadata) => {
            if metadata_is_link_like(&metadata) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "refusing to replace symbolic link: {}",
                        destination.display()
                    ),
                ));
            }
            if !metadata.file_type().is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "destination is not a regular file: {}",
                        destination.display()
                    ),
                ));
            }
            #[cfg(unix)]
            if options.preserve_permissions {
                use std::os::unix::fs::MetadataExt as _;
                existing_group = Some(metadata.gid());
            }
            (
                true,
                options
                    .preserve_permissions
                    .then_some(metadata.permissions()),
            )
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => (false, None),
        Err(error) => return Err(error),
    };

    let parent_guard = private::guard_private_parent(destination).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "guard private parent for {}: {error}",
                destination.display()
            ),
        )
    })?;
    schedule_stale_staged_reap(destination);
    let destination_snapshot = if destination_exists {
        Some(private::capture_destination_dacl(
            destination,
            options.preserve_permissions,
        )?)
    } else {
        None
    };
    if let Some(snapshot) = destination_snapshot.as_ref() {
        if private::preserved_is_encrypted(snapshot) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "refusing to replace encrypted file without preserving EFS: {}",
                    destination.display()
                ),
            ));
        }
        if options.preserve_permissions
            && let Some(permissions) = private::preserved_permissions(snapshot)
        {
            existing_permissions = Some(permissions);
        }
    }
    let (mut staged, staged_path) = create_staged_file(parent, destination).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("create staged file for {}: {error}", destination.display()),
        )
    })?;
    let preparation = (|| {
        staged.write_all(bytes)?;
        staged.flush()?;
        // Publish the replacement only after its final security descriptor
        // and Unix mode are durable on the staged inode. In particular, an
        // executable update must never become visible as the private 0600
        // staging file if power is lost immediately after the rename.
        if options.preserve_permissions
            && let Some(snapshot) = destination_snapshot.as_ref()
        {
            private::apply_preserved_dacl(snapshot, &staged)?;
        }
        #[cfg(unix)]
        if let (Some(group), Some(permissions)) = (existing_group, existing_permissions.as_mut())
            && let Err(error) = set_file_group(&staged, group)
        {
            use std::os::unix::fs::PermissionsExt as _;

            if error.raw_os_error() != Some(libc::EPERM) {
                return Err(error);
            }
            // A non-owner can switch between group and other when the group changes.
            let mode = permissions.mode();
            let shared = (mode >> 3) & mode & 0o7;
            permissions.set_mode((mode & 0o700) | (shared << 3) | shared);
        }
        if let Some(permissions) = existing_permissions.as_ref() {
            staged.set_permissions(permissions.clone())?;
        } else {
            set_unix_mode(&staged, options.unix_mode)?;
        }
        staged.sync_all()
    })();
    if let Err(error) = preparation {
        private::discard_created_private_file(staged, &staged_path);
        return Err(error);
    }
    let publication = (|| {
        parent_guard.verify()?;
        private::publish_staged_replacement(&parent_guard, &staged, &staged_path, destination)
    })();
    if let Err(error) = publication {
        private::discard_created_private_file(staged, &staged_path);
        return Err(error);
    }
    drop(staged);
    Ok(match sync_parent(&parent_guard) {
        Ok(()) => Replaced::Durable,
        Err(error) => Replaced::NotDurable(error),
    })
}

/// Durably create `destination` without replacing an existing path.
///
/// Returns `Ok(true)` when the file was created and `Ok(false)` when another
/// writer won the race. A hard link or a supported atomic no-replace rename
/// publishes the already-synced staged inode on the same filesystem, avoiding
/// a partially written final path.
pub fn atomic_create_new(
    destination: &Path,
    bytes: &[u8],
    options: AtomicWriteOptions,
) -> io::Result<bool> {
    atomic_create_new_with_publish(destination, bytes, options, private::publish_staged_create)
}

fn atomic_create_new_with_publish(
    destination: &Path,
    bytes: &[u8],
    options: AtomicWriteOptions,
    publish: impl FnOnce(
        &private::PrivateParentGuard,
        &File,
        &Path,
        &Path,
    ) -> io::Result<private::CreatedFilePublication>,
) -> io::Result<bool> {
    let parent = destination.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("destination has no parent: {}", destination.display()),
        )
    })?;
    private::create_private_parent_dirs(destination)?;
    match fs::symlink_metadata(destination) {
        Ok(metadata) => {
            if metadata_is_link_like(&metadata) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "refusing to use symbolic link as an existing file: {}",
                        destination.display()
                    ),
                ));
            }
            if !metadata.file_type().is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "existing destination is not a regular file: {}",
                        destination.display()
                    ),
                ));
            }
            return Ok(false);
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }

    let parent_guard = private::guard_private_parent(destination)?;
    schedule_stale_staged_reap(destination);
    let (mut staged, staged_path) = create_staged_file(parent, destination)?;
    let preparation = (|| {
        staged.write_all(bytes)?;
        staged.flush()?;
        set_unix_mode(&staged, options.unix_mode)?;
        staged.sync_all()
    })();
    if let Err(error) = preparation {
        private::discard_created_private_file(staged, &staged_path);
        return Err(error);
    }
    if let Err(error) = parent_guard.verify() {
        private::discard_created_private_file(staged, &staged_path);
        return Err(error);
    }
    let publication = match publish(&parent_guard, &staged, &staged_path, destination) {
        Ok(publication) => publication,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            private::discard_created_private_file(staged, &staged_path);
            return Ok(false);
        }
        Err(error) => {
            private::discard_created_private_file(staged, &staged_path);
            return Err(error);
        }
    };
    let same_file = private::same_file_identity(&staged, destination);
    match publication {
        private::CreatedFilePublication::Linked => {
            private::discard_created_private_file(staged, &staged_path);
        }
        // A rename moved this handle to the destination. In particular, Windows
        // handle-based deletion would now discard the published file itself,
        // even if the post-publication identity check failed.
        private::CreatedFilePublication::Renamed => drop(staged),
    }
    if !same_file? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "created destination does not refer to the staged private file",
        ));
    }
    private::sync_guarded_parent(&parent_guard)?;
    Ok(true)
}

fn metadata_is_link_like(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

        metadata.file_type().is_symlink()
            || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

fn create_staged_file(parent: &Path, destination: &Path) -> io::Result<(File, PathBuf)> {
    let stem = staged_file_stem(destination);
    for _ in 0..128 {
        let nonce = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let path = parent.join(format!(
            ".{stem}.tmp.{}.{}.{}",
            std::process::id(),
            nanos,
            nonce
        ));
        match create_private_file_new(&path) {
            Ok(file) => {
                #[cfg(unix)]
                {
                    if let Err(error) = fs4::FileExt::lock(&file) {
                        private::discard_created_private_file(file, &path);
                        return Err(error);
                    }
                    // A reaper in another PID namespace may have reached the
                    // name before the creation handle acquired its lock.
                    match private::same_file_identity(&file, &path) {
                        Ok(true) => {}
                        Ok(false) => continue,
                        Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                        Err(error) => {
                            private::discard_created_private_file(file, &path);
                            return Err(error);
                        }
                    }
                }
                return Ok((file, path));
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!(
            "could not allocate a unique temporary file beside {}",
            destination.display()
        ),
    ))
}

fn staged_file_stem(destination: &Path) -> String {
    let name = destination
        .file_name()
        .unwrap_or_else(|| std::ffi::OsStr::new("state"));
    if let Some(name) = name.to_str().filter(|name| name.len() <= 64) {
        return name.to_owned();
    }
    // Keep the encoding and hash stable across processes for stale-file reaping.
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in name.as_encoded_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("kettle-{hash:016x}")
}

fn canonical_decimal(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|byte| byte.is_ascii_digit())
        && (value == "0" || !value.starts_with('0'))
}

fn staged_file_creator_pid(name: &str, destination: &Path) -> Option<u32> {
    let prefix = format!(".{}.tmp.", staged_file_stem(destination));
    let suffix = name.strip_prefix(&prefix)?;
    let mut fields = suffix.split('.');
    let pid = fields.next()?;
    let nanos = fields.next()?;
    let sequence = fields.next()?;
    if fields.next().is_some()
        || !canonical_decimal(pid)
        || !canonical_decimal(nanos)
        || !canonical_decimal(sequence)
        || nanos.parse::<u128>().is_err()
        || sequence.parse::<u64>().is_err()
    {
        return None;
    }
    pid.parse::<u32>().ok().filter(|pid| *pid != 0)
}

#[cfg(unix)]
fn process_is_definitely_dead(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: signal 0 performs only an existence/permission probe.
    let result = unsafe { libc::kill(pid, 0) };
    result == -1 && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

#[cfg(windows)]
fn process_is_definitely_dead(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_INVALID_PARAMETER, GetLastError, STILL_ACTIVE,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    // SAFETY: the requested access is query-only and every successful handle
    // is closed below.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        // Access-denied and transient query failures are not proof of death.
        // SAFETY: GetLastError reads only the calling thread's error state.
        return unsafe { GetLastError() } == ERROR_INVALID_PARAMETER;
    }
    let mut exit_code = 0_u32;
    // SAFETY: `process` is live and `exit_code` is writable for the call.
    let queried = unsafe { GetExitCodeProcess(process, &mut exit_code) } != 0;
    // SAFETY: OpenProcess transferred this handle to us.
    unsafe { CloseHandle(process) };
    queried && exit_code != STILL_ACTIVE as u32
}

#[cfg(not(any(unix, windows)))]
fn process_is_definitely_dead(_pid: u32) -> bool {
    false
}

fn reap_stale_staged_files(destination: &Path, parent_guard: &private::PrivateParentGuard) {
    const MAX_SCAN_ATTEMPTS: usize = 512;
    const MAX_REAP: usize = 64;

    let removed =
        private::reap_guarded_children(parent_guard, MAX_SCAN_ATTEMPTS, MAX_REAP, |name| {
            let Some(name) = name.to_str() else {
                return false;
            };
            staged_file_creator_pid(name, destination).is_some_and(process_is_definitely_dead)
        })
        .unwrap_or(0);
    if removed != 0 {
        // Cleanup is best-effort, so a failed sync is ignored. A removal lost
        // to a crash leaves a dead creator's staged file for a later reap.
        let _ = private::sync_guarded_parent(parent_guard);
    }
}

const MAX_TRACKED_REAPER_DESTINATIONS: usize = 256;
const REAPER_QUEUE_CAPACITY: usize = 32;
const REAPER_RESCAN_COOLDOWN: Duration = Duration::from_secs(5 * 60);

#[derive(Default)]
struct ReaperSchedule {
    in_flight: std::collections::HashSet<PathBuf>,
    completed: std::collections::VecDeque<(PathBuf, Instant)>,
}

impl ReaperSchedule {
    fn reserve(&mut self, destination: &Path, now: Instant) -> bool {
        while self.completed.front().is_some_and(|(_, completed_at)| {
            now.saturating_duration_since(*completed_at) >= REAPER_RESCAN_COOLDOWN
        }) {
            self.completed.pop_front();
        }
        if self.in_flight.contains(destination)
            || self
                .completed
                .iter()
                .any(|(completed, _)| completed == destination)
        {
            return false;
        }
        while self.in_flight.len() + self.completed.len() >= MAX_TRACKED_REAPER_DESTINATIONS {
            if self.completed.pop_front().is_none() {
                return false;
            }
        }
        self.in_flight.insert(destination.to_path_buf())
    }

    fn complete(&mut self, destination: &Path, now: Instant) {
        if !self.in_flight.remove(destination) {
            return;
        }
        self.completed
            .retain(|(completed, _)| completed != destination);
        self.completed.push_back((destination.to_path_buf(), now));
        while self.in_flight.len() + self.completed.len() > MAX_TRACKED_REAPER_DESTINATIONS {
            self.completed.pop_front();
        }
    }

    fn cancel(&mut self, destination: &Path) {
        self.in_flight.remove(destination);
    }
}

struct ReaperCompletion<'a> {
    schedule: &'a std::sync::Mutex<ReaperSchedule>,
    destination: PathBuf,
}

impl Drop for ReaperCompletion<'_> {
    fn drop(&mut self) {
        if let Ok(mut schedule) = self.schedule.lock() {
            schedule.complete(&self.destination, Instant::now());
        }
    }
}

fn run_stale_staged_reaper(
    receiver: std::sync::mpsc::Receiver<PathBuf>,
    schedule: &std::sync::Mutex<ReaperSchedule>,
) {
    while let Ok(destination) = receiver.recv() {
        let _completion = ReaperCompletion {
            schedule,
            destination: destination.clone(),
        };
        let Ok(parent_guard) = private::guard_private_parent(&destination) else {
            continue;
        };
        reap_stale_staged_files(&destination, &parent_guard);
    }
}

fn schedule_stale_staged_reap(destination: &Path) {
    use std::sync::{Mutex, OnceLock, mpsc};

    static SCHEDULE: OnceLock<Mutex<ReaperSchedule>> = OnceLock::new();
    static REAPER: OnceLock<Mutex<Option<mpsc::SyncSender<PathBuf>>>> = OnceLock::new();

    let destination =
        std::path::absolute(destination).unwrap_or_else(|_| destination.to_path_buf());
    let schedule = SCHEDULE.get_or_init(|| Mutex::new(ReaperSchedule::default()));
    let Ok(mut state) = schedule.lock() else {
        return;
    };
    if !state.reserve(&destination, Instant::now()) {
        return;
    }
    drop(state);

    let sender_slot = REAPER.get_or_init(|| Mutex::new(None));
    let Ok(mut sender_slot) = sender_slot.lock() else {
        if let Ok(mut state) = schedule.lock() {
            state.cancel(&destination);
        }
        return;
    };
    if sender_slot.is_none() {
        let (sender, receiver) = mpsc::sync_channel::<PathBuf>(REAPER_QUEUE_CAPACITY);
        match std::thread::Builder::new()
            .name("kettle-state-reaper".into())
            .spawn(move || run_stale_staged_reaper(receiver, schedule))
        {
            Ok(_) => *sender_slot = Some(sender),
            Err(_) => {
                if let Ok(mut state) = schedule.lock() {
                    state.cancel(&destination);
                }
                return;
            }
        }
    }
    let result = sender_slot
        .as_ref()
        .expect("reaper sender initialized above")
        .try_send(destination);
    if let Err(error) = result {
        // A saturated/disconnected best-effort worker must never delay the
        // foreground state write. Permit a later call to retry this key.
        let disconnected = matches!(&error, mpsc::TrySendError::Disconnected(_));
        let destination = match error {
            mpsc::TrySendError::Full(destination)
            | mpsc::TrySendError::Disconnected(destination) => destination,
        };
        if disconnected {
            *sender_slot = None;
        }
        if let Ok(mut state) = schedule.lock() {
            state.cancel(&destination);
        }
    }
}

/// Strip any inherited extended ACL from an open file or directory.
///
/// Darwin ACLs are independent of the BSD mode bits, so a directory created
/// `0700` inside a parent carrying an inheritable write ACE is still reachable
/// by whoever that ACE names. Anything that relies on mode bits alone to keep a
/// tree private has to do this too.
///
/// Cheap when there is nothing to remove: the ACL is inspected first, because
/// installing an empty one on an already-clean file still bumps ctime and emits
/// a metadata event.
#[cfg(target_os = "macos")]
pub fn clear_inherited_acl(file: &File) -> io::Result<()> {
    private::unix::macos_acl::clear_extended_acl(file)
}

/// Whether an open file or directory carries any extended ACL entry.
///
/// The read-only counterpart to [`clear_inherited_acl`], for a caller that has
/// to refuse an object someone else may have been granted access to, rather
/// than repair it. Clearing an entry does not undo what it already allowed.
#[cfg(target_os = "macos")]
pub fn has_extended_acl(file: &File) -> io::Result<bool> {
    private::unix::macos_acl::has_any_extended_acl(file)
}

/// Why an atomic exchange did not fully succeed.
///
/// The two cases need different handling and conflating them loses data. A
/// caller that cleans up its staging area on failure must not do so after
/// [`Self::NotDurable`], because by then the exchange has happened and the
/// staged name holds what used to be live.
#[cfg(target_os = "macos")]
#[derive(Debug)]
pub enum SwapFailure {
    /// Nothing moved. Both entries are exactly as they were.
    NotSwapped(io::Error),
    /// The entries were exchanged, but the change could not be flushed. The
    /// swap is visible now and may not survive a power loss.
    NotDurable(io::Error),
}

#[cfg(target_os = "macos")]
impl std::fmt::Display for SwapFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotSwapped(error) => write!(f, "the exchange did not happen: {error}"),
            Self::NotDurable(error) => {
                write!(f, "the exchange happened but was not made durable: {error}")
            }
        }
    }
}

/// Atomically exchange two directory entries, each named relative to an open
/// descriptor for its parent.
///
/// Both entries keep existing; they trade places. That is what makes this
/// usable on a directory sealed as a unit, such as a signed `.app` bundle:
/// there is no instant at which either name refers to a half-written tree, and
/// whatever was live survives under the other name, so a process still running
/// from it keeps working.
///
/// Taking descriptors rather than paths is the security-relevant part. The
/// kernel resolves each name against the descriptor's inode, so an attacker who
/// can rename the *containing directory* between staging and this call cannot
/// redirect the exchange. Callers should hold the source descriptor from the
/// moment they create the directory they are staging into.
///
/// # Errors
///
/// [`SwapFailure::NotSwapped`] carries [`io::ErrorKind::Unsupported`] when the
/// filesystem has no atomic exchange. `RENAME_SWAP` is APFS-only, so a bundle
/// on an HFS+, exFAT, or network volume lands there and the caller can say
/// something better than `ENOTSUP`.
#[cfg(target_os = "macos")]
pub fn swap_directory_entries(
    from_dir: &File,
    from_name: &std::ffi::OsStr,
    to_dir: &File,
    to_name: &std::ffi::OsStr,
) -> Result<(), SwapFailure> {
    use std::ffi::CString;
    use std::os::fd::AsRawFd as _;
    use std::os::unix::ffi::OsStrExt as _;

    // Not in libc: `renameatx_np` is a Darwin extension.
    unsafe extern "C" {
        fn renameatx_np(
            from_dir: libc::c_int,
            from: *const libc::c_char,
            to_dir: libc::c_int,
            to: *const libc::c_char,
            flags: libc::c_uint,
        ) -> libc::c_int;
    }
    const RENAME_SWAP: libc::c_uint = 0x0000_0002;

    let name = |value: &std::ffi::OsStr| {
        CString::new(value.as_bytes()).map_err(|error| {
            SwapFailure::NotSwapped(io::Error::new(io::ErrorKind::InvalidInput, error))
        })
    };
    let (from, to) = (name(from_name)?, name(to_name)?);

    // SAFETY: Both directory Files stay open and both CStrings remain NUL-terminated
    // for the synchronous renameatx_np call; RENAME_SWAP takes no ownership.
    let swapped = unsafe {
        renameatx_np(
            from_dir.as_raw_fd(),
            from.as_ptr(),
            to_dir.as_raw_fd(),
            to.as_ptr(),
            RENAME_SWAP,
        )
    };
    if swapped != 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ENOTSUP) {
            return Err(SwapFailure::NotSwapped(io::Error::new(
                io::ErrorKind::Unsupported,
                "this filesystem has no atomic exchange (RENAME_SWAP needs APFS)",
            )));
        }
        return Err(SwapFailure::NotSwapped(error));
    }
    // The exchange is live from here on. Anything that fails below is a
    // durability problem, never a reason to undo it.
    to_dir.sync_all().map_err(SwapFailure::NotDurable)?;
    if from_dir.as_raw_fd() != to_dir.as_raw_fd() {
        from_dir.sync_all().map_err(SwapFailure::NotDurable)?;
    }
    Ok(())
}

/// An exclusive advisory lock released when this value is dropped.
#[derive(Debug)]
pub struct ExclusiveFileLock {
    file: File,
}

impl ExclusiveFileLock {
    /// Block until an exclusive lock on `path` is acquired.
    ///
    /// A holder that is stuck (suspended, debugger-attached) rather than
    /// crashed keeps every other caller waiting forever with no diagnostic.
    /// Prefer [`Self::acquire_timeout`] where a stuck lock must surface as an
    /// error.
    pub fn acquire(path: &Path) -> io::Result<Self> {
        let file = acquire_file_lock(path, fs4::FileExt::lock)?;
        Ok(Self { file })
    }

    /// Poll for an exclusive lock on `path`, giving up with an
    /// `io::ErrorKind::TimedOut` error once `timeout` elapses instead of
    /// blocking forever.
    pub fn acquire_timeout(path: &Path, timeout: Duration) -> io::Result<Self> {
        poll_with_timeout(path, timeout, Self::try_acquire)
    }

    /// Attempt to acquire an exclusive lock without blocking.
    pub fn try_acquire(path: &Path) -> io::Result<Option<Self>> {
        let file = open_lock_file(path)?;
        match fs4::FileExt::try_lock(&file) {
            Ok(()) => Ok(Some(Self {
                file: verify_locked_file(file, path)?,
            })),
            Err(fs4::TryLockError::WouldBlock) => Ok(None),
            Err(fs4::TryLockError::Error(error)) => Err(error),
        }
    }

    /// Removes the lock file, then releases it. A caller that opened the
    /// file before the removal finds it retired (see [`is_retired_lock`])
    /// instead of locking a file nobody else can see. Removes nothing if
    /// `path` no longer names the locked file. Windows leaves the reusable
    /// lock file in place if the volume cannot retire it with POSIX semantics.
    pub fn remove(self, path: &Path) -> io::Result<()> {
        self.remove_with(path, || {})
    }

    fn remove_with(self, path: &Path, before_retire: impl FnOnce()) -> io::Result<()> {
        if !private::same_file_identity(&self.file, path)? {
            return Err(retired_lock());
        }
        before_retire();
        #[cfg(windows)]
        {
            private::retire_locked_file(&self.file);
            Ok(())
        }
        #[cfg(not(windows))]
        fs::remove_file(path)
    }
}

impl Drop for ExclusiveFileLock {
    fn drop(&mut self) {
        let _ = fs4::FileExt::unlock(&self.file);
    }
}

/// A shared advisory lock released when this value is dropped.
#[derive(Debug)]
pub struct SharedFileLock {
    file: File,
}

impl SharedFileLock {
    /// Block until a shared lock on `path` is acquired.
    ///
    /// This blocks indefinitely; see [`ExclusiveFileLock::acquire`] for why
    /// [`Self::acquire_timeout`] is preferable at call sites that must not
    /// hang forever behind a stuck exclusive holder.
    pub fn acquire(path: &Path) -> io::Result<Self> {
        let file = acquire_file_lock(path, fs4::FileExt::lock_shared)?;
        Ok(Self { file })
    }

    /// As [`ExclusiveFileLock::acquire_timeout`], for a shared lock.
    pub fn acquire_timeout(path: &Path, timeout: Duration) -> io::Result<Self> {
        poll_with_timeout(path, timeout, Self::try_acquire)
    }

    /// Attempt to acquire a shared lock without blocking.
    pub fn try_acquire(path: &Path) -> io::Result<Option<Self>> {
        let file = open_lock_file(path)?;
        match fs4::FileExt::try_lock_shared(&file) {
            Ok(()) => Ok(Some(Self {
                file: verify_locked_file(file, path)?,
            })),
            Err(fs4::TryLockError::WouldBlock) => Ok(None),
            Err(fs4::TryLockError::Error(error)) => Err(error),
        }
    }
}

impl Drop for SharedFileLock {
    fn drop(&mut self) {
        let _ = fs4::FileExt::unlock(&self.file);
    }
}

/// Poll `try_once` with capped exponential backoff until it yields a value,
/// or return a distinct `io::ErrorKind::TimedOut` error once `timeout`
/// elapses. This gives lock callers a bounded wait between `acquire`'s
/// indefinite block and `try_acquire`'s instant failure, so a holder that is
/// stuck rather than crashed surfaces as an error.
fn poll_with_timeout<T>(
    path: &Path,
    timeout: Duration,
    mut try_once: impl FnMut(&Path) -> io::Result<Option<T>>,
) -> io::Result<T> {
    let deadline = Instant::now() + timeout;
    let mut backoff = Duration::from_millis(1);
    loop {
        if let Some(value) = try_once(path)? {
            return Ok(value);
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "timed out after {timeout:?} waiting for a lock on {}",
                    path.display()
                ),
            ));
        }
        std::thread::sleep(backoff.min(deadline - now));
        backoff = (backoff * 2).min(Duration::from_millis(100));
    }
}

fn open_lock_file(path: &Path) -> io::Result<File> {
    #[cfg(windows)]
    {
        private::open_lock_file(path)
    }
    #[cfg(not(windows))]
    {
        open_private_file(path)
    }
}

fn acquire_file_lock(
    path: &Path,
    acquire: impl FnOnce(&File) -> io::Result<()>,
) -> io::Result<File> {
    let file = open_lock_file(path)?;
    acquire(&file)?;
    verify_locked_file(file, path)
}

fn verify_locked_file(file: File, path: &Path) -> io::Result<File> {
    // Uninstall, or a sweep of stale locks, may retire an idle lock while
    // another caller holds its old fd.
    match private::same_file_identity(&file, path) {
        Ok(true) => Ok(file),
        Ok(false) => Err(retired_lock()),
        #[cfg(windows)]
        Err(error) if error.kind() == io::ErrorKind::NotFound => Err(retired_lock()),
        Err(error) => Err(error),
    }
}

/// The lock file a caller opened was removed or replaced before it could be
/// locked. Opening the path again finds the current one.
#[derive(Debug)]
struct RetiredLock;

impl std::fmt::Display for RetiredLock {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("lock path no longer identifies the acquired file")
    }
}

impl std::error::Error for RetiredLock {}

fn retired_lock() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, RetiredLock)
}

/// Whether a lock acquisition failed only because its lock file was retired
/// under it, so retrying is safe, as opposed to a real permission error.
pub fn is_retired_lock(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|inner| inner.is::<RetiredLock>())
}

#[cfg(unix)]
fn set_file_group(file: &File, group: libc::gid_t) -> io::Result<()> {
    use std::os::fd::AsRawFd as _;

    #[cfg(test)]
    if let Some(errno) = FILE_GROUP_ERROR.with(std::cell::Cell::take) {
        return Err(io::Error::from_raw_os_error(errno));
    }

    // SAFETY: file owns a live descriptor; -1 leaves its owner unchanged.
    if unsafe { libc::fchown(file.as_raw_fd(), !0, group) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(unix)]
fn set_unix_mode(file: &File, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    file.set_permissions(fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_unix_mode(_file: &File, _mode: u32) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_retirement_keeps_waiters_out_until_the_file_is_retired() {
        for preexisting in [false, true] {
            let root = test_tempdir();
            let path = root.path().join("lock");
            if preexisting {
                drop(open_private_file(&path).unwrap());
            }
            let lock = ExclusiveFileLock::acquire(&path).unwrap();
            #[cfg(windows)]
            let retirement_supported = supports_posix_retirement(&lock.file);
            #[cfg(not(windows))]
            let retirement_supported = true;
            let waiter = open_lock_file(&path).unwrap();
            lock.remove_with(&path, || {
                assert!(
                    ExclusiveFileLock::try_acquire(&path).unwrap().is_none(),
                    "retirement released the exclusive lock before retiring the file"
                );
            })
            .unwrap();
            if retirement_supported {
                assert_eq!(
                    fs::symlink_metadata(&path).unwrap_err().kind(),
                    io::ErrorKind::NotFound,
                    "remove must retire the name while a waiter still holds the file"
                );
            }
            fs4::FileExt::lock(&waiter).unwrap();
            let result = verify_locked_file(waiter, &path);
            match result {
                Ok(file) => {
                    assert!(!retirement_supported, "waiter acquired a retired lock");
                    fs4::FileExt::unlock(&file).unwrap();
                }
                Err(error) => assert!(
                    is_retired_lock(&error),
                    "waiter saw a non-retryable error: {error}"
                ),
            }
            assert!(ExclusiveFileLock::try_acquire(&path).unwrap().is_some());
        }
    }

    #[cfg(windows)]
    fn supports_posix_retirement(file: &File) -> bool {
        use std::os::windows::io::AsRawHandle as _;
        use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationByHandleW;
        use windows_sys::Win32::System::SystemServices::FILE_SUPPORTS_POSIX_UNLINK_RENAME;

        let mut flags = 0;
        // SAFETY: the handle is live, flags is writable, and unused output
        // buffers are null with zero lengths.
        let result = unsafe {
            GetVolumeInformationByHandleW(
                file.as_raw_handle(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut flags,
                std::ptr::null_mut(),
                0,
            )
        };
        assert_ne!(
            result,
            0,
            "query lock volume: {}",
            io::Error::last_os_error()
        );
        flags & FILE_SUPPORTS_POSIX_UNLINK_RENAME != 0
    }

    #[cfg(unix)]
    #[test]
    fn a_waiter_cannot_acquire_a_retired_lock_inode() {
        for shared in [false, true] {
            for replace in [false, true] {
                let root = test_tempdir();
                let path = root.path().join("lock");
                let result = acquire_file_lock(&path, |file| {
                    if shared {
                        fs4::FileExt::lock_shared(file)?;
                    } else {
                        fs4::FileExt::lock(file)?;
                    }
                    fs::remove_file(&path)?;
                    if replace {
                        drop(open_private_file(&path)?);
                    }
                    Ok(())
                });
                assert!(matches!(
                    result,
                    Err(error) if error.kind() == io::ErrorKind::PermissionDenied
                        && is_retired_lock(&error)
                ));
            }
        }
    }

    /// A full disk fails the write partway: `atomic_replace` returns the
    /// error, leaves the old file as it was, and leaves no staged file
    /// behind. A child process stands in for the disk, with a file-size limit
    /// below the write and `SIGXFSZ` ignored, so the write fails with `EFBIG`.
    #[cfg(unix)]
    #[test]
    fn a_write_that_runs_out_of_room_changes_nothing() {
        const CHILD: &str = "KETTLE_STATE_EFBIG_CHILD";
        if let Some(destination) = std::env::var_os(CHILD) {
            // SAFETY: setrlimit and signal take plain values and affect only
            // this child process, which exits as soon as the write returns.
            unsafe {
                let limit = libc::rlimit {
                    rlim_cur: 4096,
                    rlim_max: 4096,
                };
                assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &limit), 0);
                libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
            }
            let error = atomic_replace(
                Path::new(&destination),
                &vec![b'x'; 64 * 1024],
                AtomicWriteOptions::PRIVATE,
            )
            .expect_err("a write past the file-size limit fails");
            std::process::exit(if error.raw_os_error() == Some(libc::EFBIG) {
                0
            } else {
                3
            });
        }
        let root = test_tempdir();
        let destination = root.path().join("state.json");
        atomic_replace(&destination, b"before", AtomicWriteOptions::PRIVATE).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::a_write_that_runs_out_of_room_changes_nothing",
                "--test-threads=1",
            ])
            .env(CHILD, &destination)
            // Under coverage instrumentation the child would also write its
            // profile at exit, which the same limit truncates, and a truncated
            // profile stops the report from merging.
            .env("LLVM_PROFILE_FILE", "/dev/null")
            .status()
            .unwrap();
        assert!(
            status.success(),
            "the child's write did not fail with EFBIG: {status}"
        );
        assert_eq!(fs::read(&destination).unwrap(), b"before");
        let names: Vec<_> = fs::read_dir(root.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["state.json"], "a staged file was left behind");
    }

    #[test]
    fn a_permission_error_is_not_a_retired_lock() {
        let denied = io::Error::from(io::ErrorKind::PermissionDenied);
        assert!(!is_retired_lock(&denied));
        assert!(is_retired_lock(&retired_lock()));
    }

    /// Unix only for the second half: Windows cannot replace a file another
    /// handle holds open.
    #[cfg(unix)]
    #[test]
    fn removing_a_held_lock_unlinks_only_the_file_it_locked() {
        let root = test_tempdir();
        let path = root.path().join("lock");
        let lock = ExclusiveFileLock::try_acquire(&path).unwrap().unwrap();
        lock.remove(&path).unwrap();
        assert!(!path.exists());

        // A path that now names another file is left alone.
        let lock = ExclusiveFileLock::try_acquire(&path).unwrap().unwrap();
        fs::remove_file(&path).unwrap();
        drop(open_private_file(&path).unwrap());
        let error = lock.remove(&path).unwrap_err();
        assert!(is_retired_lock(&error));
        assert!(path.exists());
    }

    #[test]
    fn remote_command_lock_path_is_a_deterministic_sibling() {
        assert_eq!(
            remote_command_lock_path(Path::new("remote.cmd")),
            PathBuf::from("remote.cmd.lock")
        );
        assert_eq!(
            remote_command_lock_path(Path::new("state/remote")),
            PathBuf::from("state/remote.lock")
        );
        assert_eq!(
            remote_command_lock_path(Path::new("state/a.b.c")),
            PathBuf::from("state/a.b.c.lock")
        );
    }

    fn exited_child_pid() -> u32 {
        for _ in 0..16 {
            #[cfg(windows)]
            let mut child = std::process::Command::new("cmd.exe")
                .args(["/d", "/s", "/c", "exit 0"])
                .spawn()
                .unwrap();
            #[cfg(unix)]
            let mut child = std::process::Command::new("sh")
                .args(["-c", "exit 0"])
                .spawn()
                .unwrap();
            #[cfg(not(any(unix, windows)))]
            compile_error!("stale staged-file tests require process liveness support");

            let pid = child.id();
            child.wait().unwrap();
            if process_is_definitely_dead(pid) {
                return pid;
            }
        }
        panic!("could not obtain an exited, non-reused child pid");
    }

    #[test]
    fn staged_file_name_parser_is_exact_and_canonical() {
        let destination = Path::new("state.json");
        assert_eq!(
            staged_file_creator_pid(".state.json.tmp.42.123456.7", destination),
            Some(42)
        );
        for invalid in [
            ".other.tmp.42.123456.7",
            ".state.json.tmp.0.123456.7",
            ".state.json.tmp.042.123456.7",
            ".state.json.tmp.42.0123456.7",
            ".state.json.tmp.42.123456.07",
            ".state.json.tmp.42.123456",
            ".state.json.tmp.42.123456.7.extra",
            ".state.json.tmp.-1.123456.7",
            ".state.json.tmp.4294967296.123456.7",
        ] {
            assert_eq!(
                staged_file_creator_pid(invalid, destination),
                None,
                "{invalid}"
            );
        }
    }

    #[test]
    fn reaper_schedule_coalesces_in_flight_and_cools_down_completed_paths() {
        let now = Instant::now();
        let destination = Path::new("state/state.json");
        let mut schedule = ReaperSchedule::default();

        assert!(schedule.reserve(destination, now));
        assert!(!schedule.reserve(destination, now));
        schedule.complete(destination, now);
        assert!(!schedule.reserve(
            destination,
            now + REAPER_RESCAN_COOLDOWN - Duration::from_millis(1)
        ));
        let later = now + REAPER_RESCAN_COOLDOWN;
        let other = Path::new("state/other.json");
        assert!(schedule.reserve(destination, later));
        assert!(schedule.reserve(other, later));
        schedule.cancel(destination);
        assert!(schedule.reserve(destination, later));
        assert!(!schedule.reserve(other, later));
    }

    #[test]
    fn reaper_schedule_evicts_old_completions_instead_of_saturating_forever() {
        let now = Instant::now();
        let mut schedule = ReaperSchedule::default();
        for index in 0..(MAX_TRACKED_REAPER_DESTINATIONS + 32) {
            let destination = PathBuf::from(format!("state-{index}.json"));
            assert!(
                schedule.reserve(&destination, now),
                "destination {index} was permanently rejected"
            );
            schedule.complete(&destination, now);
        }

        assert_eq!(schedule.completed.len(), MAX_TRACKED_REAPER_DESTINATIONS);
        assert!(
            schedule
                .completed
                .iter()
                .all(|(path, _)| path != Path::new("state-0.json")),
            "the oldest completed key should be evicted"
        );
    }

    #[test]
    fn reaper_worker_completion_guard_clears_in_flight_after_guard_failure() {
        let root = crate::test_tempdir();
        let destination = root.path().join("missing-parent/state.json");
        let schedule = std::sync::Mutex::new(ReaperSchedule::default());
        let now = Instant::now();
        assert!(schedule.lock().unwrap().reserve(&destination, now));
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        sender.send(destination.clone()).unwrap();
        drop(sender);

        run_stale_staged_reaper(receiver, &schedule);

        let state = schedule.lock().unwrap();
        assert!(!state.in_flight.contains(&destination));
        assert!(
            state
                .completed
                .iter()
                .any(|(completed, _)| completed == &destination)
        );
    }

    #[cfg(unix)]
    #[test]
    fn guarded_reaper_preserves_locked_staging_with_an_unobservable_creator() {
        let dir = crate::test_tempdir();
        let destination = dir.path().join("state.json");
        let dead_pid = exited_child_pid();
        let candidate = dir.path().join(format!(".state.json.tmp.{dead_pid}.1.0"));
        let file = create_private_file_new(&candidate).unwrap();
        fs4::FileExt::lock(&file).unwrap();
        let guard = private::guard_private_parent(&destination).unwrap();
        reap_stale_staged_files(&destination, &guard);
        assert!(
            candidate.exists(),
            "a writer lock must override an unobservable creator PID"
        );
        drop(file);
        // A child another test thread forks while `file` is open shares its
        // open file description, and so its lock, until it execs. The reaper
        // rightly skips a locked file then, so give such a child time to exec.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            reap_stale_staged_files(&destination, &guard);
            if !candidate.exists() || std::time::Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            !candidate.exists(),
            "an abandoned staging file is still reclaimed"
        );

        let (staged, path) = create_staged_file(dir.path(), &destination).unwrap();
        let other = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        assert!(
            matches!(
                fs4::FileExt::try_lock(&other),
                Err(fs4::TryLockError::WouldBlock)
            ),
            "staging writers must hold the lock until publication"
        );
        private::discard_created_private_file(staged, &path);
    }

    #[test]
    fn guarded_reaper_removes_only_exact_dead_creator_staged_files() {
        let dir = crate::test_tempdir();
        let destination = dir.path().join("state.json");
        let dead_pid = exited_child_pid();
        let dead = dir.path().join(format!(".state.json.tmp.{dead_pid}.1.0"));
        let live = dir
            .path()
            .join(format!(".state.json.tmp.{}.1.1", std::process::id()));
        let malformed = dir.path().join(format!(".state.json.tmp.0{dead_pid}.1.2"));
        let directory = dir.path().join(format!(".state.json.tmp.{dead_pid}.1.3"));
        let linked_source = dir.path().join("linked-source");
        let linked = dir.path().join(format!(".state.json.tmp.{dead_pid}.1.4"));

        drop(create_private_file_new(&dead).unwrap());
        drop(create_private_file_new(&live).unwrap());
        drop(create_private_file_new(&malformed).unwrap());
        fs::create_dir(&directory).unwrap();
        drop(create_private_file_new(&linked_source).unwrap());
        fs::hard_link(&linked_source, &linked).unwrap();

        let guard = private::guard_private_parent(&destination).unwrap();
        reap_stale_staged_files(&destination, &guard);

        assert!(!dead.exists(), "the exact dead-creator temp is reclaimed");
        assert!(live.is_file(), "a live creator's temp is never touched");
        assert!(malformed.is_file(), "noncanonical names are never touched");
        assert!(
            directory.is_dir(),
            "nonregular candidates are never touched"
        );
        assert!(linked.is_file(), "multi-link candidates are never touched");
    }

    #[test]
    fn guarded_reaper_caps_attempts_even_when_nothing_is_removed() {
        let dir = crate::test_tempdir();
        let destination = dir.path().join("state.json");
        for index in 0..40 {
            drop(create_private_file_new(&dir.path().join(format!("candidate-{index}"))).unwrap());
        }
        let guard = private::guard_private_parent(&destination).unwrap();
        let inspected = std::cell::Cell::new(0usize);
        let removed = private::reap_guarded_children(&guard, 17, 64, |_| {
            inspected.set(inspected.get() + 1);
            false
        })
        .unwrap();
        assert_eq!(removed, 0);
        assert_eq!(
            inspected.get(),
            17,
            "the scan budget counts attempts, not successful removals"
        );
    }

    #[cfg(unix)]
    #[test]
    fn guarded_reaper_never_follows_a_replaced_parent_path() {
        let root = crate::test_tempdir();
        let live_path = root.path().join("state");
        let destination = live_path.join("state.json");
        private::create_private_parent_dirs(&destination).unwrap();
        let guard = private::guard_private_parent(&destination).unwrap();
        let dead_pid = exited_child_pid();
        let name = format!(".state.json.tmp.{dead_pid}.1.0");
        let displaced_candidate = live_path.join(&name);
        drop(create_private_file_new(&displaced_candidate).unwrap());

        let displaced = root.path().join("displaced");
        fs::rename(&live_path, &displaced).unwrap();
        private::create_private_parent_dirs(&destination).unwrap();
        let replacement_candidate = live_path.join(&name);
        drop(create_private_file_new(&replacement_candidate).unwrap());
        let replacement_sentinel = live_path.join("sentinel");
        drop(create_private_file_new(&replacement_sentinel).unwrap());

        reap_stale_staged_files(&destination, &guard);

        assert!(
            !displaced.join(&name).exists(),
            "the held original directory is the only cleanup target"
        );
        assert!(
            replacement_candidate.is_file(),
            "a matching file in a pathname replacement must remain untouched"
        );
        assert!(replacement_sentinel.is_file());
    }

    #[test]
    fn atomically_creates_and_replaces_private_file() {
        let dir = crate::test_tempdir();
        let path = dir.path().join("state.json");
        atomic_replace(&path, b"one", AtomicWriteOptions::PRIVATE).unwrap();
        atomic_replace(&path, b"two", AtomicWriteOptions::PRIVATE).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        assert!(fs::read_dir(dir.path()).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".tmp.")
        }));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        #[cfg(windows)]
        {
            let file = open_existing_private_file(&path).unwrap();
            assert!(private::has_current_user_only_dacl(&file).unwrap());
            assert!(private::owned_by_current_user(&file).unwrap());
        }
    }

    #[test]
    fn removes_the_exact_locked_private_file() {
        let dir = crate::test_tempdir();
        let path = dir.path().join("expired.cast");
        let mut created = create_private_file_new(&path).unwrap();
        created.write_all(b"recording").unwrap();
        drop(created);

        let file = open_existing_private_file(&path).unwrap();
        fs4::FileExt::try_lock(&file).unwrap();
        remove_open_private_file(file, &path).unwrap();

        assert!(!path.exists());
    }

    #[test]
    fn discards_a_private_file_through_its_creation_handle() {
        let dir = crate::test_tempdir();
        let path = dir.path().join("partial");
        let file = create_private_file_new(&path).unwrap();

        discard_created_private_file(file, &path);

        assert!(!path.exists());
    }

    #[test]
    fn refuses_to_remove_an_open_file_through_a_different_path() {
        let dir = crate::test_tempdir();
        let first = dir.path().join("first.cast");
        let second = dir.path().join("second.cast");
        drop(create_private_file_new(&first).unwrap());
        drop(create_private_file_new(&second).unwrap());

        let file = open_existing_private_file(&first).unwrap();
        let error = remove_open_private_file(file, &second).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(first.exists());
        assert!(second.exists());
    }

    #[cfg(unix)]
    #[test]
    fn atomic_writes_support_long_destination_components() {
        let dir = crate::test_tempdir();
        let path = dir.path().join(format!("{}.json", "x".repeat(235)));
        let backup = path.with_extension("json.bak");
        fs::write(&path, b"before").unwrap();
        assert!(atomic_create_new(&backup, b"before", AtomicWriteOptions::PRIVATE).unwrap());
        atomic_replace(&path, b"after", AtomicWriteOptions::PRESERVE_PERMISSIONS).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"after");
        assert_eq!(fs::read(&backup).unwrap(), b"before");

        let (file, staged_path) = create_staged_file(dir.path(), &path).unwrap();
        let name = staged_path.file_name().unwrap().to_str().unwrap();
        assert!(name.len() <= 255);
        assert_eq!(
            staged_file_creator_pid(name, &path),
            Some(std::process::id())
        );
        assert_eq!(staged_file_creator_pid(name, &backup), None);
        discard_created_private_file(file, &staged_path);
    }

    #[test]
    fn atomic_create_new_never_clobbers_the_first_writer() {
        let dir = crate::test_tempdir();
        let path = dir.path().join("config.bak");
        assert!(atomic_create_new(&path, b"first", AtomicWriteOptions::PRIVATE).unwrap());
        assert!(!atomic_create_new(&path, b"second", AtomicWriteOptions::PRIVATE).unwrap());
        assert_eq!(fs::read(path).unwrap(), b"first");
    }

    // Windows refuses a path rename while the staged handle is open; its
    // handle-based rename has its own test in `private`.
    #[cfg(unix)]
    #[test]
    fn atomic_create_new_keeps_renamed_content_without_a_staging_name() {
        let dir = crate::test_tempdir();
        let path = dir.path().join("default.config");
        assert!(
            atomic_create_new_with_publish(
                &path,
                b"complete config",
                AtomicWriteOptions::PRIVATE,
                |_guard, _staged, source, destination| {
                    fs::rename(source, destination)?;
                    Ok(private::CreatedFilePublication::Renamed)
                },
            )
            .unwrap()
        );
        assert_eq!(fs::read(&path).unwrap(), b"complete config");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn atomic_create_new_refuses_an_existing_directory() {
        let dir = crate::test_tempdir();
        let path = dir.path().join("config.bak");
        fs::create_dir(&path).unwrap();

        let error = atomic_create_new(&path, b"data", AtomicWriteOptions::PRIVATE).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(path.is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn atomic_create_new_refuses_an_existing_symbolic_link() {
        use std::os::unix::fs::symlink;

        let dir = crate::test_tempdir();
        let target = dir.path().join("target");
        let link = dir.path().join("config.bak");
        fs::write(&target, b"original").unwrap();
        symlink(&target, &link).unwrap();

        let error =
            atomic_create_new(&link, b"replacement", AtomicWriteOptions::PRIVATE).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(fs::read(target).unwrap(), b"original");
    }

    /// Once the replacement is in place, failing to sync its directory is
    /// not a failed replacement: every read sees the new bytes, and the
    /// caller hears that they may not survive a power loss.
    /// `atomic_replace` still reports it as an error.
    #[test]
    fn a_directory_sync_failure_after_publication_is_reported_apart() {
        let dir = crate::test_tempdir();
        let path = dir.path().join("config");
        fs::write(&path, b"old").unwrap();
        let replaced = atomic_replace_with_sync(
            &path,
            b"new",
            AtomicWriteOptions::PRESERVE_PERMISSIONS,
            |_| Err(io::Error::other("injected EIO")),
        )
        .unwrap();
        assert!(
            matches!(&replaced, Replaced::NotDurable(error) if error.to_string() == "injected EIO")
        );
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert!(matches!(
            atomic_replace_reporting(&path, b"newer", AtomicWriteOptions::PRESERVE_PERMISSIONS)
                .unwrap(),
            Replaced::Durable
        ));
        assert_eq!(fs::read(&path).unwrap(), b"newer");
    }

    #[test]
    fn atomic_replace_creates_nested_parent_chain() {
        let dir = crate::test_tempdir();
        let path = dir.path().join("one/two/three/state.json");

        atomic_replace(&path, b"state", AtomicWriteOptions::PRIVATE).unwrap();

        assert_eq!(fs::read(path).unwrap(), b"state");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn atomic_replace_accepts_a_held_proc_self_fd_directory() {
        use std::os::fd::AsRawFd as _;

        let dir = crate::test_tempdir();
        let directory = File::open(dir.path()).unwrap();
        let anchored = PathBuf::from(format!(
            "/proc/self/fd/{}/state.json",
            directory.as_raw_fd()
        ));

        atomic_replace(&anchored, b"state", AtomicWriteOptions::PRIVATE).unwrap();

        assert_eq!(fs::read(dir.path().join("state.json")).unwrap(), b"state");
    }

    #[cfg(unix)]
    fn write_config_with_mode(path: &Path, mode: u32) {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

        fs::write(path, b"old").unwrap();
        // macOS clears setgid if the file inherited a group we do not belong to.
        #[cfg(target_os = "macos")]
        std::os::unix::fs::chown(path, None, Some(rustix::process::getegid().as_raw())).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        assert_eq!(fs::metadata(path).unwrap().mode() & 0o7777, mode);
    }

    #[cfg(unix)]
    #[test]
    fn preserves_existing_permissions() {
        use std::os::unix::fs::MetadataExt as _;

        let dir = crate::test_tempdir();
        let path = dir.path().join("config");
        write_config_with_mode(&path, 0o6754);
        let group = fs::metadata(&path).unwrap().gid();

        atomic_replace(&path, b"new", AtomicWriteOptions::PRESERVE_PERMISSIONS).unwrap();

        let metadata = fs::metadata(&path).unwrap();
        assert_eq!(metadata.gid(), group);
        assert_eq!(metadata.mode() & 0o7777, 0o6754);
        assert_eq!(fs::read(&path).unwrap(), b"new");
    }

    #[cfg(unix)]
    #[test]
    fn group_preservation_eperm_restricts_non_owner_permissions() {
        use std::os::unix::fs::MetadataExt as _;

        let dir = crate::test_tempdir();
        let path = dir.path().join("config");

        for (original, expected) in [
            (0o0604, 0o0600),
            (0o0644, 0o0644),
            (0o0640, 0o0600),
            (0o4750, 0o0700),
            (0o2755, 0o0755),
            (0o1746, 0o0744),
        ] {
            write_config_with_mode(&path, original);

            FILE_GROUP_ERROR.with(|error| error.set(Some(libc::EPERM)));
            atomic_replace(&path, b"new", AtomicWriteOptions::PRESERVE_PERMISSIONS).unwrap();

            assert_eq!(fs::read(&path).unwrap(), b"new");
            let actual = fs::metadata(&path).unwrap().mode() & 0o7777;
            assert_eq!(
                actual, expected,
                "mode {original:04o} became {actual:04o} (expected {expected:04o})",
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn group_preservation_eacces_aborts_replacement() {
        use std::os::unix::fs::MetadataExt as _;

        let dir = crate::test_tempdir();
        let path = dir.path().join("config");
        write_config_with_mode(&path, 0o640);

        FILE_GROUP_ERROR.with(|error| error.set(Some(libc::EACCES)));
        let error =
            atomic_replace(&path, b"new", AtomicWriteOptions::PRESERVE_PERMISSIONS).unwrap_err();

        assert_eq!(error.raw_os_error(), Some(libc::EACCES));
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o7777, 0o640);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    fn supplementary_groups_with(
        mut query: impl FnMut(&mut [libc::gid_t]) -> io::Result<usize>,
    ) -> io::Result<Vec<libc::gid_t>> {
        let count = query(&mut [])?;
        let mut groups = vec![0; count];
        if count == 0 {
            return Ok(groups);
        }
        let count = query(&mut groups)?;
        groups.truncate(count);
        Ok(groups)
    }

    #[cfg(unix)]
    #[test]
    fn supplementary_groups_handles_more_than_128_groups() {
        let expected: Vec<libc::gid_t> = (0..257).collect();
        let groups = supplementary_groups_with(|buffer| {
            if buffer.is_empty() {
                return Ok(expected.len());
            }
            if buffer.len() < expected.len() {
                return Err(io::Error::from_raw_os_error(libc::EINVAL));
            }
            buffer[..expected.len()].copy_from_slice(&expected);
            Ok(expected.len())
        })
        .unwrap();
        assert_eq!(groups, expected);
    }

    #[cfg(unix)]
    #[test]
    fn preserves_existing_group() {
        use std::os::fd::AsRawFd as _;
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

        let dir = crate::test_tempdir();
        let path = dir.path().join("config");
        let file = File::create(&path).unwrap();
        let staging_group = file.metadata().unwrap().gid();
        let groups = supplementary_groups_with(|buffer| {
            // SAFETY: buffer has room for the requested number of group IDs;
            // a zero length queries the required count without writing IDs.
            let count = unsafe { libc::getgroups(buffer.len() as _, buffer.as_mut_ptr()) };
            if count < 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(count as usize)
            }
        })
        .unwrap();
        let Some(group) = groups.into_iter().find(|group| *group != staging_group) else {
            eprintln!("skipping: no supplementary group differs from the staging group");
            return;
        };
        // SAFETY: file owns a live descriptor; -1 leaves its owner unchanged.
        assert_eq!(unsafe { libc::fchown(file.as_raw_fd(), !0, group) }, 0);
        file.set_permissions(fs::Permissions::from_mode(0o640))
            .unwrap();

        atomic_replace(&path, b"new", AtomicWriteOptions::PRESERVE_PERMISSIONS).unwrap();

        assert_eq!(
            fs::metadata(&path).unwrap().gid(),
            group,
            "destination group changed"
        );
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o640);
    }

    #[cfg(windows)]
    #[test]
    fn preserves_existing_windows_dacl() {
        let dir = crate::test_tempdir();
        let path = dir.path().join("config");
        fs::write(&path, b"old").unwrap();
        let before = private::dacl_signature(&path).unwrap();

        atomic_replace(&path, b"new", AtomicWriteOptions::PRESERVE_PERMISSIONS).unwrap();

        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert_eq!(private::dacl_signature(&path).unwrap(), before);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symbolic_link_destination() {
        use std::os::unix::fs::symlink;
        let dir = crate::test_tempdir();
        let target = dir.path().join("target");
        let link = dir.path().join("link");
        fs::write(&target, b"old").unwrap();
        symlink(&target, &link).unwrap();
        let error = atomic_replace(&link, b"new", AtomicWriteOptions::PRIVATE).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(fs::read(target).unwrap(), b"old");
    }

    #[test]
    fn exclusive_lock_blocks_other_handles_and_releases_on_drop() {
        let dir = crate::test_tempdir();
        let path = dir.path().join("state.lock");
        let first = ExclusiveFileLock::acquire(&path).unwrap();
        assert!(ExclusiveFileLock::try_acquire(&path).unwrap().is_none());
        drop(first);
        assert!(ExclusiveFileLock::try_acquire(&path).unwrap().is_some());
    }

    #[test]
    fn acquire_timeout_returns_immediately_when_uncontended() {
        let dir = crate::test_tempdir();
        let path = dir.path().join("state.lock");
        let started = Instant::now();
        let lock = ExclusiveFileLock::acquire_timeout(&path, Duration::from_secs(15)).unwrap();
        // No holder was contending, so this must not consume any meaningful
        // slice of the generous timeout budget.
        assert!(started.elapsed() < Duration::from_secs(5));
        drop(lock);
    }

    #[test]
    fn acquire_timeout_gives_up_on_a_stuck_holder_instead_of_hanging() {
        let dir = crate::test_tempdir();
        let path = dir.path().join("state.lock");
        let holder = ExclusiveFileLock::acquire(&path).unwrap();

        let error =
            ExclusiveFileLock::acquire_timeout(&path, Duration::from_millis(50)).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        drop(holder);
        // The lock is genuinely released once the stuck holder goes away.
        assert!(ExclusiveFileLock::try_acquire(&path).unwrap().is_some());
    }

    #[test]
    fn shared_acquire_timeout_gives_up_behind_an_exclusive_holder() {
        let dir = crate::test_tempdir();
        let path = dir.path().join("state.lock");
        let holder = ExclusiveFileLock::acquire(&path).unwrap();

        let error = SharedFileLock::acquire_timeout(&path, Duration::from_millis(50)).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        drop(holder);
    }

    #[test]
    fn shared_locks_coexist_and_block_an_exclusive_lock() {
        let dir = crate::test_tempdir();
        let path = dir.path().join("state.lock");
        let first = SharedFileLock::acquire(&path).unwrap();
        let second = SharedFileLock::try_acquire(&path).unwrap().unwrap();
        assert!(ExclusiveFileLock::try_acquire(&path).unwrap().is_none());
        drop(first);
        assert!(ExclusiveFileLock::try_acquire(&path).unwrap().is_none());
        drop(second);
        assert!(ExclusiveFileLock::try_acquire(&path).unwrap().is_some());
    }

    #[test]
    fn lock_file_refuses_a_directory() {
        let dir = crate::test_tempdir();
        assert!(ExclusiveFileLock::acquire(dir.path()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn lock_file_refuses_a_symbolic_link_without_changing_its_target() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};

        let dir = crate::test_tempdir();
        let target = dir.path().join("do-not-lock");
        let link = dir.path().join("state.lock");
        fs::write(&target, b"sensitive").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
        symlink(&target, &link).unwrap();

        assert!(ExclusiveFileLock::acquire(&link).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"sensitive");
        assert_eq!(
            fs::metadata(target).unwrap().permissions().mode() & 0o777,
            0o644
        );
    }

    #[test]
    fn atomic_create_new_leaves_no_stray_staged_file_beside_the_destination() {
        let dir = crate::test_tempdir();
        let path = dir.path().join("config.bak");
        assert!(atomic_create_new(&path, b"data", AtomicWriteOptions::PRIVATE).unwrap());
        assert!(fs::read_dir(dir.path()).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".tmp.")
        }));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn reports_an_extended_acl_without_changing_it() {
        let root = test_tempdir();
        let directory = root.path().join("acl");
        fs::create_dir(&directory).unwrap();
        let held = File::open(&directory).unwrap();
        assert!(!has_extended_acl(&held).unwrap());
        let applied = std::process::Command::new("/bin/chmod")
            .arg("+a")
            .arg("everyone allow list,search")
            .arg(&directory)
            .status()
            .unwrap();
        assert!(applied.success(), "could not set up the ACL");
        assert!(has_extended_acl(&held).unwrap());
        assert!(
            has_extended_acl(&held).unwrap(),
            "the check left the entry alone"
        );
        clear_inherited_acl(&held).unwrap();
        assert!(!has_extended_acl(&held).unwrap());
    }
}
