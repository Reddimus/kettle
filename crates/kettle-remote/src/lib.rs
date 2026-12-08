//! kettle-remote — SSH / Docker / Podman / kubectl session detection.
//!
//! [`detect_ssh`] and [`detect_container`] read one process's argv,
//! [`detect_remote_with`] and [`RemoteScanner`] walk a pane's process tree for
//! them, and [`clone_session_command`] builds the command of the menu item
//! that reconnects to a detected session; the UI words that item. See
//! docs/architecture/subsystems.md, Terminator-parity subsystems, for
//! integration.

// Unsafe code is confined to the macOS libproc walk in `macos.rs`, which
// allows it for that module alone.
#![deny(unsafe_code)]

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod macos;

/// Re-export `sysinfo::System` so a caller can own one (and pass it to
/// `detect_remote_with`) without a direct sysinfo dependency whose version it
/// must track.
pub use sysinfo::System as SysinfoSystem;

/// A detected remote-session context.
///
/// Returned by [`detect_remote`] when the pane's process tree
/// contains a recognized remote-client process (`ssh`, `docker
/// exec`, `podman exec`, `kubectl exec`, `lxc-attach`).
///
/// Drives the `clone_session_command` right-click "Clone session" menu item
/// and the pane-title update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteContext {
    /// SSH session. `host` is the target host (e.g. `box.example.com`);
    /// `user` is the optional username if the argv had `user@host` or `-l user`;
    /// `options` carries the connection options that decide which endpoint the
    /// host name actually resolves to.
    Ssh {
        host: String,
        user: Option<String>,
        options: SshOptions,
    },
    /// Container session (Docker / Podman / kubectl exec / lxc-attach).
    /// `container` is the target name/id from the argv; `options` carries the
    /// client-side context that decides which daemon, cluster, or namespace
    /// that name lives in.
    Container {
        runtime: ContainerRuntime,
        container: String,
        options: ContainerOptions,
    },
}

/// The `ssh` connection options that decide WHICH endpoint a session reached.
///
/// A host name on its own does not identify a service: `ssh -p 2222 -J bastion
/// -i key box` and `ssh box` are two different machines behind one word. The
/// detector therefore carries these alongside the host so
/// [`clone_session_command`] can reproduce the original endpoint instead of a
/// plausible-looking neighbour.
///
/// Values are validated at parse time (same conservative-charset rule as the
/// host/user fields) and passed literally at build time. An endpoint-selecting
/// option that cannot be reproduced sets [`unreproducible`](Self::unreproducible)
/// instead, which suppresses the Reconnect entry entirely.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SshOptions {
    /// Absolute executable path captured from argv or the process snapshot.
    /// Retained because shell startup may supply a PATH Kettle does not have.
    pub executable: Option<String>,
    /// Original client invocation, separate from a resolved multicall binary.
    pub invocation: Option<String>,
    /// `-p PORT` (or the joined `-pPORT`): the port the session connected to.
    pub port: Option<String>,
    /// `-J DESTINATION`: the ProxyJump chain the session tunnelled through. A
    /// reconnect without it either fails or lands on a same-named host in the
    /// local network instead.
    pub jump: Option<String>,
    /// `-i IDENTITY_FILE`: the key the endpoint authenticated. Dropping it can
    /// silently select a different account on the same host.
    pub identity: Option<String>,
    /// `-F CONFIG_FILE`: the config that resolves host aliases, and therefore
    /// what `host` names at all.
    pub config: Option<String>,
    /// An endpoint-selecting option was present that this crate does not
    /// reproduce — `-o ProxyCommand=…` (an arbitrary shell command), `-W`
    /// (the session is a stdio forward, not a shell), or a value that escaped
    /// its charset. The pane still gets a remote title; the Reconnect entry is
    /// dropped rather than pointed somewhere else.
    pub unreproducible: bool,
}

/// The client-side context that decides WHICH daemon, cluster, or namespace an
/// `exec` attached to.
///
/// As with [`SshOptions`], the container name alone is not an endpoint:
/// `docker --context remote exec web` and `docker exec web` are containers on
/// two different machines, and `kubectl -n prod exec api` and `kubectl exec
/// api` are two different pods.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContainerOptions {
    /// Absolute executable path captured from argv or the process snapshot.
    /// Retained because shell startup may supply a PATH Kettle does not have.
    pub executable: Option<String>,
    /// Original client invocation, separate from a resolved multicall binary.
    pub invocation: Option<String>,
    /// Which named connection the client used: Docker `--context`/`-c`,
    /// Podman `--connection`/`-c`, kubectl `--context`.
    pub context: Option<String>,
    /// The daemon / API-server address given directly: Docker `--host`/`-H`,
    /// Podman `--url`, kubectl `--server`/`-s`.
    pub endpoint: Option<String>,
    /// kubectl `--namespace`/`-n`.
    pub namespace: Option<String>,
    /// The file or directory that resolves everything else: Docker `--config`,
    /// kubectl `--kubeconfig`, `lxc-attach --lxcpath`/`-P`.
    pub config: Option<String>,
    /// `kubectl exec --container`/`-c`: which container inside the pod. A pod
    /// is not one shell — reconnecting without this lands in the pod's default
    /// container.
    pub pod_container: Option<String>,
    /// Allowlisted environment from the detected client, with private values.
    pub environment: ConnectionEnvironment,
    /// Environment capture failed; the UI can explain why reconnect is refused.
    pub environment_unavailable: bool,
    /// An endpoint-selecting option was present that this crate does not
    /// reproduce — a credential that must never be re-emitted (`--token`,
    /// `--password`), a selector with no single-flag equivalent, or a value
    /// that escaped its charset. Reconnect is suppressed rather than sent to
    /// the local daemon.
    pub unreproducible: bool,
}

/// Connection variables captured from a client, including explicit absence.
/// Debug output never includes values. Only the detector constructs entries.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ConnectionEnvironment(Vec<(String, Option<String>)>);

impl std::fmt::Debug for ConnectionEnvironment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ConnectionEnvironment(<private>)")
    }
}

impl ConnectionEnvironment {
    /// Apply only the client's allowlisted variables. `None` means remove the
    /// variable even when Kettle or the pane configuration supplies it.
    pub fn iter(&self) -> impl Iterator<Item = (&str, Option<&str>)> {
        self.0
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_deref()))
    }
}

#[cfg(any(unix, test))]
fn connection_environment_names(runtime: ContainerRuntime) -> &'static [&'static str] {
    match runtime {
        ContainerRuntime::Kubectl => &["KUBECONFIG", "HOME"],
        ContainerRuntime::Docker => &[
            "DOCKER_HOST",
            "DOCKER_CONTEXT",
            "DOCKER_CONFIG",
            "DOCKER_TLS_VERIFY",
            "DOCKER_CERT_PATH",
            "HOME",
        ],
        ContainerRuntime::Podman => &["CONTAINER_HOST", "CONTAINER_CONNECTION"],
        ContainerRuntime::Lxc => &[],
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn client_connection_environment_names(argv: &[String]) -> Option<&'static [&'static str]> {
    let runtime = match argv0_basename(argv.first()?).as_str() {
        "docker" => ContainerRuntime::Docker,
        "podman" => ContainerRuntime::Podman,
        "kubectl" => ContainerRuntime::Kubectl,
        _ => return None,
    };
    Some(connection_environment_names(runtime))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn cached_connection_environment(
    environment: Option<&ConnectionEnvironment>,
    names: &[&str],
) -> Option<ConnectionEnvironment> {
    let environment = environment?;
    (environment
        .iter()
        .map(|(name, _)| name)
        .eq(names.iter().copied()))
    .then(|| environment.clone())
}

/// Parse bounded, complete NUL-terminated environment entries without decoding
/// or retaining variables outside the allowlist. Invalid or duplicate selected
/// entries fail closed rather than changing the selected endpoint. These are
/// Unix environments, including colon-separated paths, even in portable tests.
#[cfg(any(unix, test))]
fn parse_connection_environment(bytes: &[u8], names: &[&str]) -> Option<ConnectionEnvironment> {
    if bytes.len() as u64 >= MAX_PROC_FILE_BYTES || (!bytes.is_empty() && !bytes.ends_with(&[0])) {
        return None;
    }
    let mut result =
        ConnectionEnvironment(names.iter().map(|name| ((*name).into(), None)).collect());
    for entry in bytes.split(|&b| b == 0).filter(|entry| !entry.is_empty()) {
        let eq = entry.iter().position(|&b| b == b'=')?;
        if let Some((_, value)) = result
            .0
            .iter_mut()
            .find(|(name, _)| name.as_bytes() == &entry[..eq])
        {
            if value.is_some() {
                return None;
            }
            let text = std::str::from_utf8(&entry[eq + 1..]).ok()?;
            *value = Some(text.to_owned());
        }
    }
    for (name, value) in result.iter() {
        if name == "HOME"
            && value.is_some_and(|value| !connection_path_is_absolute_on(value, false))
        {
            return None;
        }
        let Some(value) = value.filter(|value| !value.is_empty()) else {
            continue;
        };
        let reproducible = match name {
            "KUBECONFIG" => value
                .split(':')
                .all(|path| path.is_empty() || connection_path_is_absolute_on(path, false)),
            "DOCKER_CONFIG" | "DOCKER_CERT_PATH" => connection_path_is_absolute_on(value, false),
            _ => true,
        };
        if !reproducible {
            return None;
        }
    }
    Some(result)
}

/// Which container runtime the detected `docker exec` /
/// `podman exec` / `kubectl exec` / `lxc-attach` command is using.
/// Drives the `clone_session_command` "Clone session" command construction
/// (matches the same argv shape for the new pane).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerRuntime {
    Docker,
    Podman,
    Kubectl,
    Lxc,
}

impl ContainerRuntime {
    /// The runtime's name as a user knows it, the same in every language.
    pub const fn name(self) -> &'static str {
        match self {
            ContainerRuntime::Docker => "docker",
            ContainerRuntime::Podman => "podman",
            ContainerRuntime::Kubectl => "kubectl",
            ContainerRuntime::Lxc => "lxc",
        }
    }
}

/// Process-tree abstraction so the BFS body of
/// [`detect_remote_with`] is testable against a synthetic fixture
/// (two-hop ssh, depth-3 container, closer-wins-on-tie) instead of needing
/// real ssh / docker processes in CI.
///
/// Implementations:
/// - [`sysinfo::System`](https://docs.rs/sysinfo), the cross-platform
///   snapshot used by [`detect_remote_with`].
/// - `LinuxProcessTree` and `macos::MacProcessTree`, the bounded pane-rooted
///   walks behind [`RemoteScanner::refresh_roots`].
/// - `tests::MockProcessTree`, the test fixture.
///
/// The trait is intentionally minimal: five read-only methods +
/// one `refresh`, all `u32`-pid typed (no `sysinfo::Pid` leak).
pub trait ProcessTree {
    /// Refresh the snapshot. The BFS calls this once at the top of
    /// each detection pass so a single-threaded poll loop sees a
    /// consistent process map. For sysinfo this re-reads the OS;
    /// for a fixture this is a no-op.
    fn refresh(&mut self);
    /// Parent PID of `pid`, or `None` if `pid` is missing / has no
    /// parent recorded (top-level / scheduler).
    fn parent_of(&self, pid: u32) -> Option<u32>;
    /// Argv of `pid` as lossy UTF-8 strings, or `None` if the
    /// process is gone or never existed. Lossy is enough because non-UTF-8
    /// argv is exotic and the detectors only read `argv[0]` and flags, which
    /// are ASCII in practice.
    fn argv_of(&self, pid: u32) -> Option<Vec<String>>;
    /// The process's executable path, independent of `argv[0]` and Kettle's PATH.
    fn executable_of(&self, _pid: u32) -> Option<String> {
        None
    }
    /// Read a same-user client's bounded environment, retaining only `names`.
    /// `None` means unavailable or incomplete, never an empty environment.
    fn connection_environment_of(
        &self,
        _pid: u32,
        _names: &[&str],
    ) -> Option<ConnectionEnvironment> {
        None
    }
    /// The working directory of `pid` (lossy UTF-8), or `None` if
    /// unknown. Default `None` so an external impl that can't report a cwd
    /// degrades gracefully (shell-detection just inherits no cwd); the sysinfo
    /// impl overrides it. Used to carry the dir of a detected running shell into
    /// a split.
    fn cwd_of(&self, _pid: u32) -> Option<String> {
        None
    }
    /// All known PIDs in the current snapshot. Used to build the
    /// children-by-parent map exactly once per detection pass.
    fn all_pids(&self) -> Vec<u32>;
}

fn process_tree_refresh_kind() -> sysinfo::ProcessRefreshKind {
    // Newer sysinfo defaults include Linux threads. This snapshot needs
    // process parents, executable paths, argv and cwd, so tasks add no useful data.
    sysinfo::ProcessRefreshKind::nothing()
        .without_tasks()
        .with_exe(sysinfo::UpdateKind::Always)
        .with_cmd(sysinfo::UpdateKind::Always)
        .with_cwd(sysinfo::UpdateKind::Always)
}

#[cfg(test)]
mod process_refresh_policy_tests {
    #[test]
    fn process_snapshot_avoids_thread_enumeration_and_unused_telemetry() {
        let refresh = super::process_tree_refresh_kind();
        assert!(!refresh.tasks());
        assert!(!refresh.cpu());
        assert!(!refresh.memory());
        assert_eq!(refresh.cmd(), sysinfo::UpdateKind::Always);
        assert_eq!(refresh.exe(), sysinfo::UpdateKind::Always);
        assert_eq!(refresh.cwd(), sysinfo::UpdateKind::Always);
    }
}

/// The cross-platform `ProcessTree` impl. Wraps sysinfo's
/// process refresh + `processes()` map behind the trait's u32-pid API.
///
/// Refreshes only executable paths, argv and cwd (not memory / disk / network) for all PIDs
/// and drops processes that exited. sysinfo's internal cache makes this
/// cheap on the second + later calls (~hundreds of µs on a typical
/// 200-process machine).
impl ProcessTree for sysinfo::System {
    fn refresh(&mut self) {
        use sysinfo::ProcessesToUpdate;
        // Request cwd too so `cwd_of` works. It backs the native cwd fallback
        // for tab/window labels when a shell emits no OSC 7/9;9 (stock Windows
        // pwsh/cmd). On Windows sysinfo reads it from the process PEB; it
        // degrades to None for elevated/cross-arch targets.
        let refresh_kind = process_tree_refresh_kind();
        self.refresh_processes_specifics(ProcessesToUpdate::All, true, refresh_kind);
    }

    fn parent_of(&self, pid: u32) -> Option<u32> {
        self.process(sysinfo::Pid::from_u32(pid))
            .and_then(|p| p.parent())
            .map(|p| p.as_u32())
    }

    fn argv_of(&self, pid: u32) -> Option<Vec<String>> {
        // Lossy conversion is fine — non-UTF8 argv is exotic and
        // would still be detected at the exe-name level (the
        // detectors only inspect argv[0]'s last path component +
        // ASCII flags).
        self.process(sysinfo::Pid::from_u32(pid)).map(|p| {
            p.cmd()
                .iter()
                .map(|s| s.to_string_lossy().into_owned())
                .collect()
        })
    }

    fn executable_of(&self, pid: u32) -> Option<String> {
        self.process(sysinfo::Pid::from_u32(pid))?
            .exe()?
            .to_str()
            .map(String::from)
    }

    fn connection_environment_of(&self, pid: u32, names: &[&str]) -> Option<ConnectionEnvironment> {
        #[cfg(target_os = "linux")]
        {
            read_linux_connection_environment(std::path::Path::new("/proc"), pid, names)
        }
        #[cfg(target_os = "macos")]
        {
            macos::read_connection_environment(pid, names)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = (pid, names);
            None
        }
    }

    fn cwd_of(&self, pid: u32) -> Option<String> {
        self.process(sysinfo::Pid::from_u32(pid))
            .and_then(|p| p.cwd())
            .map(|c| c.to_string_lossy().into_owned())
    }

    fn all_pids(&self) -> Vec<u32> {
        self.processes().keys().map(|p| p.as_u32()).collect()
    }
}

/// One process's argv, read on the calling thread.
///
/// For a single question asked at a single moment, such as whether the
/// program that owns a pane's terminal is a shell, where the background
/// snapshot may be older than the job. One bounded read (`/proc/PID/cmdline`
/// on Linux, `KERN_PROCARGS2` on macOS) under the scanner's per-file and
/// per-process caps. `None` for a process that is gone, owned by another
/// user, over a cap, or on a platform without such a read. Callers must not
/// log the result: an argv can hold private data.
pub fn process_argv(pid: u32) -> Option<Vec<String>> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        let dir = std::path::Path::new("/proc").join(pid.to_string());
        let owner = std::fs::metadata(&dir).ok()?.uid();
        if owner != std::fs::metadata("/proc/self").ok()?.uid() {
            return None;
        }
        let ProcFileRead::Complete(bytes) = read_proc_file_charged(&dir.join("cmdline"), &mut 0)
        else {
            return None;
        };
        let parsed = parse_proc_argv(&bytes);
        parsed.complete.then_some(parsed.argv)
    }
    #[cfg(target_os = "macos")]
    {
        macos::read_process_argv(pid)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        None
    }
}

struct EmptyProcessTree;

static EMPTY_PROCESS_TREE: EmptyProcessTree = EmptyProcessTree;

impl ProcessTree for EmptyProcessTree {
    fn refresh(&mut self) {}

    fn parent_of(&self, _pid: u32) -> Option<u32> {
        None
    }

    fn argv_of(&self, _pid: u32) -> Option<Vec<String>> {
        None
    }

    fn all_pids(&self) -> Vec<u32> {
        Vec::new()
    }
}

fn detect_remote_with_init(
    child_pid: u32,
    init: impl FnOnce() -> Option<sysinfo::System>,
) -> Option<RemoteContext> {
    let mut sys = init()?;
    detect_remote_with(child_pid, &mut sys)
}

/// Detect the remote-session context for the pane rooted at `child_pid`.
///
/// Walks the process tree breadth-first from `child_pid` (the process
/// kettle spawned, itself included) and returns the first
/// `detect_ssh` / `detect_container` match, so the closest process wins.
///
/// Returns `None` when:
///   - no process in the tree matches a known remote-client argv
///   - `child_pid` itself is gone (process exited)
///   - sysinfo can't enumerate processes (rare; permission denied
///     on hardened systems)
///
/// Allocates a fresh `sysinfo::System` per call. For repeated polling,
/// prefer [`detect_remote_with`] or [`RemoteScanner`], which reuse their
/// process snapshot across calls.
pub fn detect_remote(child_pid: u32) -> Option<RemoteContext> {
    detect_remote_with_init(child_pid, || sysinfo::System::new().ok())
}

/// Same as [`detect_remote`] but reuses a caller-owned
/// `sysinfo::System`, so repeated calls amortize the process-list refresh
/// (sysinfo's internal cache survives between calls).
pub fn detect_remote_with(child_pid: u32, sys: &mut sysinfo::System) -> Option<RemoteContext> {
    detect_in_tree(child_pid, sys)
}

/// A shared process snapshot for multi-pane polling.
///
/// `detect_remote_with` refreshes the OS-wide process list **and** rebuilds the
/// parent→children index on every call, so calling it once per pane in an
/// N-pane window costs N process walks + N map builds every 200 ms tick.
/// `RemoteScanner` does one refresh ([`refresh`](Self::refresh) or
/// [`refresh_roots`](Self::refresh_roots)) and one index build per tick, then
/// [`detect_root`](Self::detect_root) answers each pane from the shared index
/// (a cheap BFS + cache-hit argv reads).
///
/// `detect_remote` / `detect_remote_with` are kept for one-shot callers and
/// existing tests.
pub struct RemoteScanner {
    sys: Option<sysinfo::System>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    rooted: RootedProcessTree,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    use_rooted: bool,
    index: std::collections::HashMap<u32, Vec<u32>>,
    detect_queue: std::collections::VecDeque<u32>,
    detect_visited: std::collections::HashSet<u32>,
}

impl Default for RemoteScanner {
    fn default() -> Self {
        Self::new()
    }
}

impl RemoteScanner {
    pub fn new() -> Self {
        Self {
            // Initialized lazily on the first full-snapshot refresh so rooted
            // Linux/macOS walks avoid OS-wide setup and snapshot init failure
            // degrades cleanly instead of panicking.
            sys: None,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            rooted: RootedProcessTree::default(),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            use_rooted: false,
            index: std::collections::HashMap::new(),
            detect_queue: std::collections::VecDeque::new(),
            detect_visited: std::collections::HashSet::new(),
        }
    }

    fn refresh_sysinfo_with(&mut self, init: impl FnOnce() -> Option<sysinfo::System>) -> bool {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            self.use_rooted = false;
        }
        if self.sys.is_none() {
            self.sys = init();
        }
        let Some(sys) = self.sys.as_mut() else {
            self.index.clear();
            return false;
        };
        sys.refresh();
        self.index = build_children_index(sys);
        true
    }

    /// Refresh the cross-platform full process snapshot and rebuild the
    /// parent→children index. Preserved for one-shot callers that do not know
    /// their roots; Kettle's app loop uses [`Self::refresh_roots`] instead.
    pub fn refresh(&mut self) {
        let _ = self.refresh_sysinfo_with(|| sysinfo::System::new().ok());
    }

    /// Refresh the process snapshot for the pane roots that will be queried.
    ///
    /// Linux walks only those roots' bounded `/proc/<pid>/task/*/children`
    /// trees, including children created by non-leader threads. macOS walks
    /// the same roots through libproc. Both avoid an OS-wide process walk,
    /// which matters because the app polls on redraw. Other platforms retain
    /// the cross-platform sysinfo snapshot.
    pub fn refresh_roots(&mut self, roots: &[u32]) -> bool {
        self.refresh_roots_within(roots, MAX_PROC_SCAN_DURATION)
    }

    /// [`refresh_roots`](Self::refresh_roots) with a time budget other than
    /// the default. Linux and macOS give up at `budget`; other platforms take
    /// one full snapshot and ignore it.
    pub fn refresh_roots_within(&mut self, roots: &[u32], budget: std::time::Duration) -> bool {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            let complete = self.rooted.refresh_roots_within(roots, budget);
            self.index = build_children_index(&self.rooted);
            self.use_rooted = true;
            complete
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = (roots, budget);
            self.refresh_sysinfo_with(|| sysinfo::System::new().ok())
        }
    }

    /// Whether the last rooted refresh stopped because its time budget ran
    /// out, rather than at a size bound that more time would not lift.
    pub fn last_scan_timed_out(&self) -> bool {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            self.use_rooted && self.rooted.timed_out
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            false
        }
    }

    /// Whether the last [`refresh_roots`](Self::refresh_roots) left `root`'s
    /// pane unresolved: a process under it had an argv past the per-process
    /// caps. The scan still published for every other pane.
    pub fn root_is_partial(&self, root: u32) -> bool {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            self.use_rooted && self.rooted.partial_roots.contains(&root)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = root;
            false
        }
    }

    /// Resolve the remote context for the pane rooted at `child_pid`, using the
    /// index built by the last [`refresh`](Self::refresh). No OS walk, no map
    /// rebuild — safe to call once per pane.
    pub fn detect_root(&mut self, child_pid: u32) -> Option<RemoteContext> {
        self.detect_queue.clear();
        self.detect_visited.clear();
        self.detect_visited.reserve(self.index.len());

        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let tree: &dyn ProcessTree = if self.use_rooted {
            &self.rooted
        } else {
            self.sys
                .as_ref()
                .map_or(&EMPTY_PROCESS_TREE as &dyn ProcessTree, |sys| sys)
        };
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let tree: &dyn ProcessTree = self
            .sys
            .as_ref()
            .map_or(&EMPTY_PROCESS_TREE as &dyn ProcessTree, |sys| sys);

        detect_root_in_index_with_scratch(
            child_pid,
            tree,
            &self.index,
            &mut self.detect_queue,
            &mut self.detect_visited,
        )
    }

    /// The deepest known-shell descendant of the pane rooted at
    /// `child_pid` (its argv + cwd), using the index from the last
    /// [`refresh`](Self::refresh). Lets a Split / Duplicate clone the shell the
    /// user actually entered (e.g. `wsl` typed inside pwsh) instead of the
    /// pane's original launch command. `None` for a plain pane.
    pub fn foreground_shell(&self, child_pid: u32) -> Option<ShellLaunch> {
        find_foreground_shell_in_index(child_pid, self.tree(), &self.index)
    }

    /// Argv for an exact process from the latest bounded snapshot.
    pub fn process(&self, pid: u32) -> Option<ForegroundProcess> {
        let argv = self.tree().argv_of(pid).filter(|argv| !argv.is_empty())?;
        Some(ForegroundProcess { pid, argv })
    }

    /// Closest recognized agent composer beneath a pane root.
    ///
    /// Windows ConPTY does not expose the foreground process group. A composer
    /// often owns the keyboard while also running several helper children, so
    /// choosing the deepest leaf is both ambiguous and wrong. Breadth-first
    /// selection finds the shell's direct composer before any of its helpers.
    /// Multiple direct shell children remain ambiguous and fail closed; the UI
    /// also requires OSC 133 to say a command is running.
    pub fn foreground_composer(&mut self, child_pid: u32) -> Option<ForegroundProcess> {
        self.detect_queue.clear();
        self.detect_visited.clear();
        self.detect_visited.reserve(self.index.len());
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let tree: &dyn ProcessTree = if self.use_rooted {
            &self.rooted
        } else {
            self.sys
                .as_ref()
                .map_or(&EMPTY_PROCESS_TREE as &dyn ProcessTree, |sys| sys)
        };
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let tree: &dyn ProcessTree = self
            .sys
            .as_ref()
            .map_or(&EMPTY_PROCESS_TREE as &dyn ProcessTree, |sys| sys);
        find_foreground_composer_in_index_with_scratch(
            child_pid,
            tree,
            &self.index,
            &mut self.detect_queue,
            &mut self.detect_visited,
        )
    }

    /// The directory of the shell the user is typing into, as `shell_in_chain`
    /// picks it. Backs the native cwd for panes whose shell sends no OSC 7/9;9.
    /// `None` if the OS won't say: elevated, cross-arch, or a WSL relay.
    pub fn shell_cwd(&self, child_pid: u32) -> Option<String> {
        let tree = self.tree();
        tree.cwd_of(shell_in_chain(child_pid, tree, &self.index))
    }

    fn tree(&self) -> &dyn ProcessTree {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if self.use_rooted {
            return &self.rooted;
        }
        self.sys
            .as_ref()
            .map_or(&EMPTY_PROCESS_TREE as &dyn ProcessTree, |sys| sys)
    }
}

/// One pane root submitted to the background remote-context scanner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteProbeTarget {
    pub pid: u32,
    /// Exact PTY foreground process-group leader when the native platform can
    /// report it. `None` asks the worker for the closest recognized composer
    /// beneath the pane root (used by Windows ConPTY).
    pub foreground_pid: Option<u32>,
    /// False for launch shapes whose host cwd is meaningless (for example
    /// `wsl.exe` or `ssh.exe`).
    pub allow_native_cwd: bool,
}

/// Remote and native-cwd state resolved from one consistent process snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteProbe {
    pub remote: Option<RemoteContext>,
    pub native_cwd: Option<String>,
    pub foreground_shell: Option<ShellLaunch>,
    pub foreground_process: Option<ForegroundProcess>,
}

/// Latest complete background scan.
#[derive(Debug, Clone)]
pub struct RemoteProbeSnapshot {
    pub probes: std::sync::Arc<std::collections::HashMap<u32, RemoteProbe>>,
}

/// Coalescing, bounded background owner for [`RemoteScanner`].
///
/// Process enumeration and procfs reads never run on the window event loop.
/// Submitting replaces any queued roots with the newest set and emits at most
/// one wake token. Results likewise replace an unconsumed older snapshot.
/// A Linux or macOS scan that reaches its byte/node/task/deadline ceiling is
/// not published, so a partial hostile subtree cannot erase the last good UI
/// state. A process whose argv exceeds the per-process caps leaves only its
/// own pane out of the published snapshot.
pub struct RemoteScanWorker {
    pending: std::sync::Arc<std::sync::Mutex<Option<Vec<RemoteProbeTarget>>>>,
    latest: std::sync::Arc<std::sync::Mutex<Option<RemoteProbeSnapshot>>>,
    wake: std::sync::mpsc::SyncSender<()>,
}

impl RemoteScanWorker {
    pub fn spawn() -> std::io::Result<Self> {
        Self::spawn_with_notifier(|| {})
    }

    pub fn spawn_with_notifier(notify: impl Fn() + Send + 'static) -> std::io::Result<Self> {
        let pending = std::sync::Arc::new(std::sync::Mutex::new(None));
        let latest = std::sync::Arc::new(std::sync::Mutex::new(None));
        let (wake, wakes) = std::sync::mpsc::sync_channel(1);
        let worker_pending = pending.clone();
        let worker_latest = latest.clone();
        std::thread::Builder::new()
            .name("kettle-remote-scan".into())
            .spawn(move || {
                let mut scanner = RemoteScanner::new();
                let mut roots = Vec::new();
                let mut budget = MAX_PROC_SCAN_DURATION;
                while wakes.recv().is_ok() {
                    loop {
                        let Some(mut targets) = worker_pending
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .take()
                        else {
                            break;
                        };
                        normalize_probe_targets(&mut targets);
                        roots.clear();
                        roots.extend(targets.iter().map(|target| target.pid));
                        let complete = scan_with_retries(&mut budget, |budget| {
                            let complete = scanner.refresh_roots_within(&roots, budget);
                            (complete, scanner.last_scan_timed_out())
                        });
                        if !complete {
                            continue;
                        }
                        let mut probes = std::collections::HashMap::with_capacity(targets.len());
                        for target in targets {
                            // The app keeps a pane's previous state when the
                            // snapshot has no probe for it, so one pane running
                            // a command with an enormous argv does not freeze
                            // every other pane's labels.
                            if scanner.root_is_partial(target.pid) {
                                continue;
                            }
                            let remote = scanner.detect_root(target.pid);
                            let foreground_shell = scanner.foreground_shell(target.pid);
                            let foreground_process = match target.foreground_pid {
                                Some(pid) => scanner.process(pid),
                                None => scanner.foreground_composer(target.pid),
                            };
                            let nested_wsl = foreground_shell.as_ref().is_some_and(|shell| {
                                shell
                                    .argv
                                    .first()
                                    .is_some_and(|argv0| argv0_basename(argv0) == "wsl")
                            });
                            let native_cwd =
                                if target.allow_native_cwd && remote.is_none() && !nested_wsl {
                                    scanner.shell_cwd(target.pid)
                                } else {
                                    None
                                };
                            probes.insert(
                                target.pid,
                                RemoteProbe {
                                    remote,
                                    native_cwd,
                                    foreground_shell,
                                    foreground_process,
                                },
                            );
                        }
                        let probes = std::sync::Arc::new(probes);
                        *worker_latest
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) =
                            Some(RemoteProbeSnapshot { probes });
                        notify();
                    }
                }
            })?;
        Ok(Self {
            pending,
            latest,
            wake,
        })
    }

    pub fn submit(&self, mut targets: Vec<RemoteProbeTarget>) {
        normalize_probe_targets(&mut targets);
        *self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(targets);
        let _ = self.wake.try_send(());
    }

    pub fn take_latest(&self) -> Option<RemoteProbeSnapshot> {
        self.latest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }
}

/// Runs `scan` with `budget`, which returns whether the scan completed and
/// whether it stopped because time ran out. A timed-out scan is retried at once
/// with twice the budget, up to [`MAX_PROC_SCAN_RETRY_DURATION`], and the budget
/// stays raised for the next request until a scan completes. On a loaded
/// machine the default budget can expire on every attempt, and a scan that
/// publishes nothing leaves every pane's label stale. A scan cut short by a
/// size bound is not retried: more time would not finish it.
fn scan_with_retries(
    budget: &mut std::time::Duration,
    mut scan: impl FnMut(std::time::Duration) -> (bool, bool),
) -> bool {
    loop {
        let (complete, timed_out) = scan(*budget);
        if complete {
            *budget = MAX_PROC_SCAN_DURATION;
            return true;
        }
        if !timed_out || *budget >= MAX_PROC_SCAN_RETRY_DURATION {
            return false;
        }
        *budget = (*budget * 2).min(MAX_PROC_SCAN_RETRY_DURATION);
    }
}

fn normalize_probe_targets(targets: &mut Vec<RemoteProbeTarget>) {
    targets.sort_unstable_by_key(|target| target.pid);
    let mut write = 0_usize;
    for read in 0..targets.len() {
        if write != 0 && targets[write - 1].pid == targets[read].pid {
            targets[write - 1].allow_native_cwd &= targets[read].allow_native_cwd;
            if targets[write - 1].foreground_pid != targets[read].foreground_pid {
                targets[write - 1].foreground_pid = None;
            }
        } else {
            targets.swap(write, read);
            write += 1;
        }
    }
    targets.truncate(write.min(MAX_REMOTE_PROBE_TARGETS));
}

#[cfg(any(unix, test))]
const MAX_PROC_FILE_BYTES: u64 = 1 << 20;
const MAX_REMOTE_PROBE_TARGETS: usize = 4096;
#[cfg(any(target_os = "linux", target_os = "macos"))]
const MAX_PROC_TREE_NODES: usize = MAX_REMOTE_PROBE_TARGETS;
#[cfg(target_os = "linux")]
const MAX_PROC_TASKS_PER_PROCESS: usize = 1024;
#[cfg(target_os = "linux")]
const MAX_PROC_TASK_FILE_READS: usize = 1024;
const MAX_PROC_SCAN_DURATION: std::time::Duration = std::time::Duration::from_millis(25);
/// The longest a retried scan may run. The scan has its own thread, so a
/// loaded machine trades a little background time for labels that update.
const MAX_PROC_SCAN_RETRY_DURATION: std::time::Duration = std::time::Duration::from_millis(200);
#[cfg(any(target_os = "linux", target_os = "macos", test))]
const MAX_PROC_ARGS_PER_PROCESS: usize = 256;
#[cfg(any(target_os = "linux", target_os = "macos", test))]
const MAX_PROC_ARG_DECODED_BYTES: usize = 64 * 1024;
/// Aggregate ceiling on Linux cmdline, children and client environment reads,
/// and on whole macOS argument areas (including environments).
/// `MAX_PROC_FILE_BYTES` bounds only a SINGLE file or argument
/// area; without this cap, up to `MAX_PROC_TREE_NODES` (4096) descendants each
/// near that 1 MiB ceiling could retain multiple GiB in `self.entries` and cost
/// multiple GiB of file I/O on one `refresh_roots` tick. Four MiB is generous
/// next to legitimate shell argv/child-list totals and keeps a hostile pane's
/// background scan bounded. The app consumes these snapshots asynchronously;
/// it never performs this walk on the event-loop thread.
#[cfg(any(target_os = "linux", target_os = "macos"))]
const MAX_PROC_TREE_TOTAL_BYTES: u64 = 4 * MAX_PROC_FILE_BYTES;

#[cfg(any(target_os = "linux", test))]
fn parse_proc_children(bytes: &[u8]) -> impl Iterator<Item = u32> + '_ {
    bytes
        .split(|byte| byte.is_ascii_whitespace())
        .filter(|pid| !pid.is_empty())
        .filter_map(|pid| std::str::from_utf8(pid).ok()?.parse().ok())
}

#[cfg(any(target_os = "linux", target_os = "macos", test))]
struct ParsedProcArgv {
    argv: Vec<String>,
    complete: bool,
}

#[cfg(any(target_os = "linux", target_os = "macos", test))]
fn parse_proc_argv(bytes: &[u8]) -> ParsedProcArgv {
    let mut argv = Vec::new();
    let mut decoded_bytes = 0_usize;
    for arg in bytes.split_inclusive(|byte| *byte == 0) {
        let arg = arg.strip_suffix(&[0]).unwrap_or(arg);
        if argv.len() >= MAX_PROC_ARGS_PER_PROCESS {
            return ParsedProcArgv {
                argv,
                complete: false,
            };
        }
        let arg = String::from_utf8_lossy(arg);
        let Some(next_decoded_bytes) = decoded_bytes.checked_add(arg.len()) else {
            return ParsedProcArgv {
                argv,
                complete: false,
            };
        };
        if next_decoded_bytes > MAX_PROC_ARG_DECODED_BYTES {
            return ParsedProcArgv {
                argv,
                complete: false,
            };
        }
        decoded_bytes = next_decoded_bytes;
        argv.push(arg.into_owned());
    }
    ParsedProcArgv {
        argv,
        complete: true,
    }
}

/// Argv from a `KERN_PROCARGS2` buffer: a native-endian `argc`, the
/// executable path, NUL padding, `argc` NUL-terminated arguments, then the
/// environment. See `sysctl_procargsx` in XNU's `bsd/kern/kern_sysctl.c`.
/// `None` means the buffer ended before the last argument, so the argv cannot
/// be trusted.
#[cfg(any(target_os = "macos", test))]
fn kern_procargs2_argv(area: &[u8]) -> Option<&[u8]> {
    let (argc, strings) = area.split_first_chunk::<4>()?;
    let argc = usize::try_from(i32::from_ne_bytes(*argc)).ok()?;
    let path_end = strings.iter().position(|&byte| byte == 0)?;
    let rest = &strings[kern_procargs2_args_start(strings, path_end)?..];
    let mut end = 0;
    for _ in 0..argc {
        let len = rest[end..].iter().position(|&byte| byte == 0)?;
        end += len + 1;
    }
    Some(&rest[..end])
}

/// Environment follows the last argv entry and ends at an empty entry.
/// Missing environment (including kernel redaction) is not a successful read.
#[cfg(any(target_os = "macos", test))]
fn kern_procargs2_environment(area: &[u8], names: &[&str]) -> Option<ConnectionEnvironment> {
    let argv = kern_procargs2_argv(area)?;
    let offset = (argv.as_ptr() as usize).checked_sub(area.as_ptr() as usize)?;
    let tail = area.get(offset + argv.len()..)?;
    if tail.first().is_none_or(|&byte| byte == 0) {
        // An empty/redacted area cannot prove the client had no selectors.
        return None;
    }
    // XNU pads the end of the argument area with NULs. Do not interpret
    // executable/apple strings after the empty environment entry as variables.
    let end = tail
        .windows(2)
        .position(|pair| pair == [0, 0])
        .map(|pos| pos + 1)
        .unwrap_or(tail.len());
    parse_connection_environment(&tail[..end], names)
}

#[cfg(test)]
fn parse_kern_procargs2(area: &[u8]) -> Option<ParsedProcArgv> {
    Some(parse_proc_argv(kern_procargs2_argv(area)?))
}

/// Where the arguments start after the executable path. The kernel pads the
/// path and its NUL to pointer alignment, so an empty `argv[0]` is a real
/// slot rather than more padding; skipping every NUL, as `ps` does, would
/// misread it and shift the last argument into the environment. A layout
/// that does not match falls back to that skip. `None` when the buffer ends
/// inside the padding.
#[cfg(any(target_os = "macos", test))]
fn kern_procargs2_args_start(strings: &[u8], path_end: usize) -> Option<usize> {
    const ALIGN: usize = std::mem::size_of::<usize>();
    let aligned = (path_end + 1).div_ceil(ALIGN) * ALIGN;
    if let Some(padding) = strings.get(path_end..aligned)
        && padding.iter().all(|&byte| byte == 0)
    {
        return Some(aligned);
    }
    if aligned > strings.len() && strings[path_end..].iter().all(|&byte| byte == 0) {
        return Some(strings.len());
    }
    let skip = strings[path_end..].iter().position(|&byte| byte != 0)?;
    Some(path_end + skip)
}

#[cfg(test)]
mod kern_procargs2_tests {
    use super::{MAX_PROC_ARGS_PER_PROCESS, parse_kern_procargs2};

    /// Builds a buffer in the kernel's layout: argc, the exec path and its
    /// NUL padded to pointer alignment, arguments, then environment strings.
    fn area(argc: i32, path: &str, args: &[&str], env: &[&str]) -> Vec<u8> {
        let mut out = argc.to_ne_bytes().to_vec();
        out.extend_from_slice(path.as_bytes());
        out.push(0);
        let align = std::mem::size_of::<usize>();
        while !(out.len() - 4).is_multiple_of(align) {
            out.push(0);
        }
        for value in args.iter().chain(env) {
            out.extend_from_slice(value.as_bytes());
            out.push(0);
        }
        out
    }

    #[test]
    fn reads_connection_environment_after_exactly_argc_arguments() {
        let bytes = area(
            2,
            "/bin/kubectl",
            &["kubectl", "exec"],
            &["KUBECONFIG=/client/config", "SECRET=ignored"],
        );
        let env = super::kern_procargs2_environment(&bytes, &["KUBECONFIG"]).unwrap();
        assert_eq!(
            env.iter().collect::<Vec<_>>(),
            [("KUBECONFIG", Some("/client/config"))]
        );
        let missing = area(2, "/bin/kubectl", &["kubectl", "exec"], &[]);
        assert!(super::kern_procargs2_environment(&missing, &["KUBECONFIG"]).is_none());
        let mut redacted = missing.clone();
        redacted.extend([0; 16]);
        assert!(super::kern_procargs2_environment(&redacted, &["KUBECONFIG"]).is_none());
        let truncated = &bytes[..bytes.len() - 1];
        assert!(super::kern_procargs2_environment(truncated, &["KUBECONFIG"]).is_none());
    }

    #[test]
    fn reads_exactly_argc_arguments_and_ignores_the_environment() {
        let bytes = area(
            3,
            "/bin/zsh",
            &["-zsh", "-l", "-i"],
            &["HOME=/tmp", "SSH_AUTH_SOCK=x"],
        );
        let parsed = parse_kern_procargs2(&bytes).expect("complete area");
        assert!(parsed.complete);
        assert_eq!(parsed.argv, ["-zsh", "-l", "-i"]);
    }

    #[test]
    fn zero_arguments_before_the_environment_parse_as_empty() {
        let parsed = parse_kern_procargs2(&area(0, "/bin/sleep", &[], &["A=b"])).expect("area");
        assert!(parsed.complete);
        assert!(parsed.argv.is_empty());
        let parsed = parse_kern_procargs2(&area(0, "/bin/sleep", &[], &[])).expect("area");
        assert!(parsed.argv.is_empty());
    }

    #[test]
    fn an_empty_first_argument_does_not_pull_in_the_environment() {
        // With `ps`-style NUL skipping, the empty argv[0] looks like padding
        // and the environment entry becomes the last argument.
        let bytes = area(
            3,
            "/usr/bin/ssh",
            &["", "ssh", "host.example"],
            &["SSH=evil"],
        );
        let parsed = parse_kern_procargs2(&bytes).expect("complete area");
        assert!(parsed.complete);
        assert_eq!(parsed.argv, ["", "ssh", "host.example"]);
    }

    #[test]
    fn every_path_length_finds_the_first_argument() {
        for len in 1..=40 {
            let path = format!("/{}", "p".repeat(len - 1));
            let bytes = area(2, &path, &["first", "second"], &["A=b"]);
            let parsed = parse_kern_procargs2(&bytes).expect("complete area");
            assert_eq!(parsed.argv, ["first", "second"], "path length {len}");
        }
    }

    #[test]
    fn unexpected_padding_falls_back_to_skipping_nuls() {
        // Not the kernel's layout: one NUL, then the arguments right away.
        let mut bytes = 2_i32.to_ne_bytes().to_vec();
        bytes.extend_from_slice(b"/bin/sh\0-sh\0-c\0HOME=/\0");
        let parsed = parse_kern_procargs2(&bytes).expect("fallback parse");
        assert_eq!(parsed.argv, ["-sh", "-c"]);
    }

    #[test]
    fn a_buffer_cut_before_the_last_argument_is_rejected() {
        let mut bytes = area(3, "/usr/bin/ssh", &["ssh", "-p22", "host.example"], &[]);
        // The kernel truncates silently to the caller's buffer.
        bytes.truncate(bytes.len() - 3);
        assert!(parse_kern_procargs2(&bytes).is_none());
    }

    #[test]
    fn raw_argv_span_includes_arguments_discarded_by_decoding() {
        let oversized = "x".repeat(super::MAX_PROC_ARG_DECODED_BYTES + 1);
        let args = ["ssh", "-p", oversized.as_str(), "box"];
        let bytes = area(4, "/usr/bin/ssh", &args, &["A=environment"]);
        let raw = super::kern_procargs2_argv(&bytes).unwrap();
        assert_eq!(
            raw.len(),
            args.iter().map(|arg| arg.len() + 1).sum::<usize>()
        );
        let parsed = parse_kern_procargs2(&bytes).expect("complete raw area");
        assert!(!parsed.complete);
        assert_eq!(parsed.argv, ["ssh", "-p"]);
    }

    #[test]
    fn malformed_headers_are_rejected() {
        assert!(parse_kern_procargs2(&[1, 0]).is_none(), "short argc");
        assert!(
            parse_kern_procargs2(&area(-1, "/bin/sh", &[], &[])).is_none(),
            "negative argc"
        );
        let mut no_path_end = 1_i32.to_ne_bytes().to_vec();
        no_path_end.extend_from_slice(b"/bin/sh");
        assert!(
            parse_kern_procargs2(&no_path_end).is_none(),
            "unterminated path"
        );
        assert!(
            parse_kern_procargs2(&area(2, "/bin/sh", &[], &[])).is_none(),
            "missing args"
        );
    }

    #[test]
    fn the_shared_argument_cap_marks_a_long_argv_incomplete() {
        let args: Vec<String> = (0..=MAX_PROC_ARGS_PER_PROCESS)
            .map(|i| format!("a{i}"))
            .collect();
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let argc = i32::try_from(args.len()).expect("argc");
        let parsed = parse_kern_procargs2(&area(argc, "/bin/echo", &args, &[])).expect("area");
        assert!(
            !parsed.complete,
            "argument 257 must mark the argv truncated"
        );
    }
}

/// Starts `sh -c SCRIPT a0 a1 ...` with `extra_args` trailing arguments,
/// detached from the test process, and returns its pid. Other tests use the
/// test process's own pid as a pane root, so no process with a long argv may
/// ever be its descendant: the child waits until its launching shell has
/// exited and it has been reparented to init or launchd, and only then execs
/// with the long argv. The caller kills the pid when done.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) fn spawn_detached_shell(script: &str, extra_args: usize) -> u32 {
    let args: Vec<String> = (0..extra_args).map(|i| format!("a{i}")).collect();
    let launcher = format!(
        "(sleep 0.2; exec /bin/sh -c '{script}' {}) </dev/null >/dev/null 2>&1 & echo $!",
        args.join(" ")
    );
    let output = std::process::Command::new("/bin/sh")
        .args(["-c", &launcher])
        .stdin(std::process::Stdio::null())
        .output()
        .expect("spawn detached shell");
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .expect("detached shell pid")
}

/// Waits until the shell from [`spawn_detached_shell`] has exec'd into
/// `sh -c SCRIPT`, so a scan reads its final argv rather than the launcher's,
/// which is also `sh -c` but with the launcher's script. Reads argv through
/// sysinfo rather than `ps`, which the Nix build sandbox does not have. On
/// Linux sysinfo trims each argument, so the script is compared trimmed.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) fn wait_for_detached_exec(pid: u32, script: &str) {
    let mut processes = sysinfo::System::new().expect("sysinfo System");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        ProcessTree::refresh(&mut processes);
        let argv = processes.argv_of(pid).unwrap_or_default();
        if argv.get(1).is_some_and(|flag| flag == "-c")
            && argv
                .get(2)
                .is_some_and(|command| command.trim() == script.trim())
        {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the detached shell {pid} did not exec within ten seconds"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Stops a shell from [`spawn_detached_shell`] and the command it is waiting
/// on, which would otherwise outlive the test. Signals through sysinfo rather
/// than `pkill` and `/bin/kill`, which the Nix build sandbox does not have.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) fn kill_detached_shell(pid: u32) {
    let mut processes = sysinfo::System::new().expect("sysinfo System");
    ProcessTree::refresh(&mut processes);
    let children = processes
        .all_pids()
        .into_iter()
        .filter(|&child| processes.parent_of(child) == Some(pid));
    for target in children.chain([pid]) {
        if let Some(process) = processes.process(sysinfo::Pid::from_u32(target)) {
            process.kill();
        }
    }
}

/// The pane-rooted process tree for this platform.
#[cfg(target_os = "linux")]
type RootedProcessTree = LinuxProcessTree;
#[cfg(target_os = "macos")]
type RootedProcessTree = macos::MacProcessTree;

#[cfg(target_os = "linux")]
#[derive(Default)]
struct LinuxProcessTree {
    entries: std::collections::HashMap<u32, LinuxProcessEntry>,
    /// Roots whose subtree holds an argv past the per-process caps. Only
    /// those panes keep their previous snapshot; the rest still publish.
    partial_roots: std::collections::HashSet<u32>,
    proc_root: std::path::PathBuf,
    bytes_read: u64,
    task_files_read: usize,
    /// The last walk stopped because its time budget ran out.
    timed_out: bool,
}

#[cfg(target_os = "linux")]
struct LinuxProcessEntry {
    parent: Option<u32>,
    argv: Option<Vec<String>>,
    environment: Option<ConnectionEnvironment>,
}

#[cfg(target_os = "linux")]
impl LinuxProcessTree {
    fn refresh_roots_within(&mut self, roots: &[u32], budget: std::time::Duration) -> bool {
        self.refresh_from_within(std::path::Path::new("/proc"), roots, budget)
    }

    #[cfg(test)]
    fn refresh_from(&mut self, proc_root: &std::path::Path, roots: &[u32]) -> bool {
        self.refresh_from_within(proc_root, roots, MAX_PROC_SCAN_DURATION)
    }

    /// Synchronous procfs walk backing `refresh_roots`, which the remote scan
    /// worker calls at most once per coalesced request. `MAX_PROC_TREE_NODES`
    /// bounds node COUNT and `MAX_PROC_FILE_BYTES` a single file's size, but
    /// neither bounds the SUM of every node's argv/children bytes, so this walk
    /// also enforces `MAX_PROC_TREE_TOTAL_BYTES`. Once the running total reaches
    /// that ceiling, later cmdline/children/environment reads are skipped; the
    /// node and its already-known parent are still recorded. Cwd is read on demand for
    /// the selected foreground process instead of being kept for every entry.
    /// Together these stop a pathological or hostile descendant subtree from
    /// costing multiple GiB of retained memory or synchronous I/O.
    fn refresh_from_within(
        &mut self,
        proc_root: &std::path::Path,
        roots: &[u32],
        budget: std::time::Duration,
    ) -> bool {
        use std::collections::{HashSet, VecDeque};

        let deadline = std::time::Instant::now() + budget;
        self.entries.clear();
        self.partial_roots.clear();
        self.proc_root.clear();
        self.proc_root.push(proc_root);
        let mut queue: VecDeque<_> = roots.iter().copied().map(|pid| (pid, None)).collect();
        let mut scheduled: HashSet<_> = roots.iter().copied().collect();
        let mut root_of = std::collections::HashMap::new();
        let mut total_bytes: u64 = 0;
        let mut task_files_read = 0_usize;
        let mut complete = true;
        while let Some((pid, parent)) = queue.pop_front() {
            // Parents are visited first, so every descendant finds its root.
            let root = parent
                .and_then(|parent| root_of.get(&parent).copied())
                .unwrap_or(pid);
            root_of.insert(pid, root);
            if std::time::Instant::now() >= deadline {
                complete = false;
                break;
            }
            if self.entries.len() >= MAX_PROC_TREE_NODES {
                complete = false;
                continue;
            }
            let process_dir = proc_root.join(pid.to_string());
            let argv = match read_proc_file_charged(&process_dir.join("cmdline"), &mut total_bytes)
            {
                ProcFileRead::Complete(bytes) => {
                    let parsed = parse_proc_argv(&bytes);
                    if !parsed.complete {
                        self.partial_roots.insert(root);
                    }
                    Some(parsed.argv)
                }
                ProcFileRead::Unavailable => None,
                ProcFileRead::Truncated => {
                    self.partial_roots.insert(root);
                    None
                }
                ProcFileRead::Incomplete => {
                    complete = false;
                    None
                }
            };
            let environment = argv.as_deref().and_then(|argv| {
                let names = client_connection_environment_names(argv)?;
                read_linux_connection_environment_charged(
                    proc_root,
                    pid,
                    names,
                    &mut total_bytes,
                    deadline,
                )
            });
            if total_bytes >= MAX_PROC_TREE_TOTAL_BYTES || std::time::Instant::now() >= deadline {
                complete = false;
            }
            let task_dir = process_dir.join("task");
            let mut child_metadata_read = false;
            // Always inspect the leader task first so a process with more than
            // the per-process task cap still preserves the conventional edge.
            let (read, within_limits) = read_proc_task_children(
                &task_dir,
                pid,
                pid,
                &mut total_bytes,
                &mut task_files_read,
                &mut scheduled,
                &mut queue,
                deadline,
            );
            child_metadata_read |= read;
            complete &= within_limits;
            if task_files_read < MAX_PROC_TASK_FILE_READS
                && total_bytes < MAX_PROC_TREE_TOTAL_BYTES
                && std::time::Instant::now() < deadline
            {
                match std::fs::read_dir(&task_dir) {
                    Ok(tasks) => {
                        for (task_entries, task) in tasks.enumerate() {
                            let task = match task {
                                Ok(task) => task,
                                Err(_) => {
                                    complete = false;
                                    break;
                                }
                            };
                            if task_entries >= MAX_PROC_TASKS_PER_PROCESS {
                                complete = false;
                                break;
                            }
                            let Some(task_pid) = task
                                .file_name()
                                .to_str()
                                .and_then(|name| name.parse::<u32>().ok())
                            else {
                                continue;
                            };
                            if task_pid != pid {
                                let (read, within_limits) = read_proc_task_children(
                                    &task_dir,
                                    task_pid,
                                    pid,
                                    &mut total_bytes,
                                    &mut task_files_read,
                                    &mut scheduled,
                                    &mut queue,
                                    deadline,
                                );
                                child_metadata_read |= read;
                                complete &= within_limits;
                            }
                            if task_files_read >= MAX_PROC_TASK_FILE_READS
                                || total_bytes >= MAX_PROC_TREE_TOTAL_BYTES
                                || std::time::Instant::now() >= deadline
                            {
                                complete = false;
                                break;
                            }
                        }
                    }
                    Err(error) if is_proc_unavailable(&error) => {}
                    Err(_) => complete = false,
                }
            }
            // A descendant already named by its parent's bounded `children`
            // file remains useful process-tree structure even when its own
            // metadata disappeared or the aggregate byte budget is spent.
            // Only an unreadable requested root has no authenticated edge to
            // retain.
            if argv.is_none() && !child_metadata_read && parent.is_none() {
                continue;
            }
            self.entries.insert(
                pid,
                LinuxProcessEntry {
                    parent,
                    argv,
                    environment,
                },
            );
        }
        complete &= std::time::Instant::now() < deadline;
        self.bytes_read = total_bytes;
        self.task_files_read = task_files_read;
        self.timed_out = !complete && std::time::Instant::now() >= deadline;
        complete
    }
}

#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
fn read_proc_task_children(
    task_dir: &std::path::Path,
    task_pid: u32,
    parent_pid: u32,
    total_bytes: &mut u64,
    task_files_read: &mut usize,
    scheduled: &mut std::collections::HashSet<u32>,
    queue: &mut std::collections::VecDeque<(u32, Option<u32>)>,
    deadline: std::time::Instant,
) -> (bool, bool) {
    if *task_files_read >= MAX_PROC_TASK_FILE_READS
        || *total_bytes >= MAX_PROC_TREE_TOTAL_BYTES
        || std::time::Instant::now() >= deadline
    {
        return (false, false);
    }
    *task_files_read += 1;
    let path = task_dir.join(task_pid.to_string()).join("children");
    let bytes = match read_proc_file_charged(&path, total_bytes) {
        ProcFileRead::Complete(bytes) => bytes,
        ProcFileRead::Unavailable => return (false, true),
        ProcFileRead::Truncated | ProcFileRead::Incomplete => return (false, false),
    };
    let mut complete = true;
    for child in parse_proc_children(&bytes) {
        if scheduled.len() >= MAX_PROC_TREE_NODES {
            complete = false;
            break;
        }
        if scheduled.insert(child) {
            queue.push_back((child, Some(parent_pid)));
        }
    }
    (true, complete)
}

#[cfg(target_os = "linux")]
enum ProcFileRead {
    Complete(Vec<u8>),
    /// The proc entry disappeared or could not be opened before any bytes were
    /// consumed. Process exit/permission races are normal and do not make the
    /// rest of the snapshot internally partial.
    Unavailable,
    /// A single file reached its cap before the aggregate budget was spent.
    Truncated,
    /// The aggregate budget was spent or a read failed. The scan cannot publish.
    Incomplete,
}

#[cfg(target_os = "linux")]
fn is_proc_unavailable(error: &std::io::Error) -> bool {
    // `<asm-generic/errno-base.h>`: universal across Linux architectures.
    const LINUX_ESRCH: i32 = 3;
    matches!(
        error.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
    ) || error.raw_os_error() == Some(LINUX_ESRCH)
}

#[cfg(target_os = "linux")]
fn read_proc_file_charged(path: &std::path::Path, total_bytes: &mut u64) -> ProcFileRead {
    use std::io::Read;

    let remaining = MAX_PROC_TREE_TOTAL_BYTES.saturating_sub(*total_bytes);
    let limit = remaining.min(MAX_PROC_FILE_BYTES);
    if limit == 0 {
        return ProcFileRead::Incomplete;
    }
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if is_proc_unavailable(&error) => return ProcFileRead::Unavailable,
        Err(_) => return ProcFileRead::Incomplete,
    };
    let mut bytes = Vec::with_capacity(usize::try_from(limit.min(8192)).unwrap_or(8192));
    let mut reader = file.take(limit);
    let result = reader.read_to_end(&mut bytes);
    *total_bytes = total_bytes.saturating_add(bytes.len() as u64);
    if let Err(error) = result {
        if is_proc_unavailable(&error) {
            ProcFileRead::Unavailable
        } else {
            ProcFileRead::Incomplete
        }
    } else if bytes.len() as u64 == limit {
        // EOF is unproven. Keep per-file truncation separate from a spent
        // shared budget, while charging every byte in either case.
        if remaining > MAX_PROC_FILE_BYTES {
            ProcFileRead::Truncated
        } else {
            ProcFileRead::Incomplete
        }
    } else {
        ProcFileRead::Complete(bytes)
    }
}

#[cfg(target_os = "linux")]
impl ProcessTree for LinuxProcessTree {
    fn refresh(&mut self) {}

    fn parent_of(&self, pid: u32) -> Option<u32> {
        self.entries.get(&pid)?.parent
    }

    fn argv_of(&self, pid: u32) -> Option<Vec<String>> {
        self.entries.get(&pid)?.argv.clone()
    }

    fn executable_of(&self, pid: u32) -> Option<String> {
        self.entries.get(&pid)?;
        std::fs::read_link(self.proc_root.join(pid.to_string()).join("exe"))
            .ok()?
            .to_str()
            .map(String::from)
    }

    fn connection_environment_of(&self, pid: u32, names: &[&str]) -> Option<ConnectionEnvironment> {
        cached_connection_environment(self.entries.get(&pid)?.environment.as_ref(), names)
    }

    fn cwd_of(&self, pid: u32) -> Option<String> {
        self.entries.get(&pid)?;
        std::fs::read_link(self.proc_root.join(pid.to_string()).join("cwd"))
            .ok()
            .map(|path| path.to_string_lossy().into_owned())
    }

    fn all_pids(&self) -> Vec<u32> {
        self.entries.keys().copied().collect()
    }
}

#[cfg(target_os = "linux")]
fn read_linux_connection_environment(
    proc_root: &std::path::Path,
    pid: u32,
    names: &[&str],
) -> Option<ConnectionEnvironment> {
    read_linux_connection_environment_charged(
        proc_root,
        pid,
        names,
        &mut 0,
        std::time::Instant::now() + MAX_PROC_SCAN_DURATION,
    )
}

#[cfg(target_os = "linux")]
fn read_linux_connection_environment_charged(
    proc_root: &std::path::Path,
    pid: u32,
    names: &[&str],
    total_bytes: &mut u64,
    deadline: std::time::Instant,
) -> Option<ConnectionEnvironment> {
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;

    let limit = MAX_PROC_TREE_TOTAL_BYTES
        .saturating_sub(*total_bytes)
        .min(MAX_PROC_FILE_BYTES);
    if limit == 0 || std::time::Instant::now() >= deadline {
        return None;
    }
    let uid = std::fs::metadata("/proc/self").ok()?.uid();
    let directory = proc_root.join(pid.to_string());
    if std::fs::metadata(&directory).ok()?.uid() != uid {
        return None;
    }
    let file = std::fs::File::open(directory.join("environ")).ok()?;
    if file.metadata().ok()?.uid() != uid {
        return None;
    }
    let mut bytes = Vec::new();
    let result = file.take(limit).read_to_end(&mut bytes);
    *total_bytes = total_bytes.saturating_add(bytes.len() as u64);
    if result.is_err() || bytes.len() as u64 == limit || std::time::Instant::now() >= deadline {
        return None;
    }
    if std::fs::metadata(&directory).ok()?.uid() != uid {
        return None;
    }
    parse_connection_environment(&bytes, names)
}

/// Generic BFS over any [`ProcessTree`]. Walks descendants
/// of `child_pid` breadth-first; closest descendants checked first
/// so a `bash → docker → ssh` tree resolves to the docker context
/// (the directly-spawned remote client), not the deeper-but-also-
/// matching ssh.
///
/// Private — the public entry points ([`detect_remote`] /
/// [`detect_remote_with`]) wrap it with a sysinfo `&mut System`.
/// Tests call it directly with `MockProcessTree`.
fn detect_in_tree<T: ProcessTree + ?Sized>(child_pid: u32, tree: &mut T) -> Option<RemoteContext> {
    tree.refresh();
    let children_by_parent = build_children_index(tree);
    detect_root_in_index(child_pid, tree, &children_by_parent)
}

/// Group every PID by its parent, so a BFS over descendants is O(N) to build
/// the index plus O(D) to walk. Keys are `u32`, so the same map works for every
/// [`ProcessTree`]. [`RemoteScanner`] builds it **once** per tick instead of
/// once per pane.
fn build_children_index<T: ProcessTree + ?Sized>(
    tree: &T,
) -> std::collections::HashMap<u32, Vec<u32>> {
    let pids = tree.all_pids();
    let mut children_by_parent: std::collections::HashMap<u32, Vec<u32>> =
        std::collections::HashMap::with_capacity(pids.len());
    for pid in &pids {
        if let Some(parent) = tree.parent_of(*pid) {
            children_by_parent.entry(parent).or_default().push(*pid);
        }
    }
    // all_pids() comes from a HashMap, so sibling order is non-deterministic
    // and equal-depth tie-breaks (which shell a Split clones; which remote
    // client the pane title shows) would flap run-to-run. Sort each sibling
    // list so the lowest PID deterministically wins.
    for kids in children_by_parent.values_mut() {
        kids.sort_unstable();
    }
    children_by_parent
}

/// BFS from `child_pid` over a **prebuilt** parent→children index, resolving
/// the closest process (starting with the pane root itself) whose argv matches a
/// known remote client. Does no refresh and no map build — cheap enough to call
/// per pane against a shared index. `argv_of` lookups still go
/// to `tree`, but those hit sysinfo's already-refreshed cache (no OS walk).
///
/// The BFS seeds with `child_pid` itself, so a pane that launched a remote
/// client directly (`command = ssh box`, no shell in between) still gets a
/// [`RemoteContext`] (Reconnect menu, remote pane title). A shell root matches
/// neither detector.
fn detect_root_in_index<T: ProcessTree + ?Sized>(
    child_pid: u32,
    tree: &T,
    children_by_parent: &std::collections::HashMap<u32, Vec<u32>>,
) -> Option<RemoteContext> {
    let mut queue = std::collections::VecDeque::new();
    let mut visited = std::collections::HashSet::with_capacity(children_by_parent.len());
    detect_root_in_index_with_scratch(
        child_pid,
        tree,
        children_by_parent,
        &mut queue,
        &mut visited,
    )
}

fn detect_root_in_index_with_scratch<T: ProcessTree + ?Sized>(
    child_pid: u32,
    tree: &T,
    children_by_parent: &std::collections::HashMap<u32, Vec<u32>>,
    queue: &mut std::collections::VecDeque<u32>,
    visited: &mut std::collections::HashSet<u32>,
) -> Option<RemoteContext> {
    queue.clear();
    visited.clear();
    // BFS from child_pid; closer processes checked first. Loop bound: each pid is
    // enqueued ≤ 1 time (a Pid only has one parent, and `visited` dedupes), so
    // termination is guaranteed even on a cyclic children_by_parent (which
    // shouldn't happen but the bound protects against a future fixture bug).
    // Seed depth 0: the pane root pid itself, so a directly-launched remote
    // client (no shell in between) is considered before its descendants.
    if visited.insert(child_pid) {
        queue.push_back(child_pid);
    }
    while let Some(pid) = queue.pop_front() {
        if let Some(argv) = tree.argv_of(pid)
            && let Some(mut ctx) = detect_ssh(&argv).or_else(|| detect_container(&argv))
        {
            // sshpass is a wrapper; its executable is not the SSH client.
            if argv0_basename(&argv[0]) != "sshpass" {
                let executable = tree.executable_of(pid);
                match &mut ctx {
                    RemoteContext::Ssh { options, .. } => {
                        #[cfg(unix)]
                        {
                            options.invocation = Some(argv[0].clone());
                        }
                        if executable.is_some() {
                            options.executable = executable;
                        }
                    }
                    RemoteContext::Container {
                        runtime, options, ..
                    } => {
                        #[cfg(unix)]
                        {
                            options.invocation = Some(argv[0].clone());
                        }
                        if executable.is_some() {
                            options.executable = executable;
                        }
                        // Windows retains its existing environment behavior.
                        #[cfg(unix)]
                        {
                            let names = connection_environment_names(*runtime);
                            if !names.is_empty() {
                                match tree.connection_environment_of(pid, names) {
                                    Some(environment) => options.environment = environment,
                                    None => {
                                        options.unreproducible = true;
                                        options.environment_unavailable = true;
                                    }
                                }
                            }
                        }
                        #[cfg(not(unix))]
                        let _ = runtime;
                    }
                }
            }
            return Some(ctx);
        }
        if let Some(grand) = children_by_parent.get(&pid) {
            for &gpid in grand {
                if visited.insert(gpid) {
                    queue.push_back(gpid);
                }
            }
        }
    }
    None
}

/// A shell session detected running inside a pane — the argv to
/// relaunch it with and its working directory. Returned by
/// [`RemoteScanner::foreground_shell`] so a Split / Duplicate can reproduce the
/// shell the user is actually in (e.g. they opened pwsh then typed `wsl`) rather
/// than the pane's original launch command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellLaunch {
    pub argv: Vec<String>,
    pub cwd: Option<String>,
}

/// Process identity and argv captured from the bounded background snapshot.
/// Unix pairs this pid with a fresh PTY foreground-group read before using it,
/// while Windows' snapshot selects the closest recognized composer and the UI
/// separately requires a running OSC 133 command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForegroundProcess {
    pub pid: u32,
    pub argv: Vec<String>,
}

/// Whether an argv identifies a composer known to accept Kettle's
/// pre-negotiation modified-Enter fallback.
///
/// Kept beside the process scanner so the Windows BFS and the UI's direct
/// launch check share one allowlist. Unknown programs fail closed to plain
/// Enter until they negotiate a standard keyboard protocol.
pub fn argv_accepts_unnegotiated_modified_enter(argv: &[String]) -> bool {
    let Some(argv0) = argv.first() else {
        return false;
    };
    let known_composer = |name: &str| {
        matches!(
            name,
            "codex" | "claude" | "claude-code" | "gemini" | "gemini-cli" | "opencode"
        )
    };
    if known_composer(&argv0_basename(argv0)) {
        return true;
    }

    // Some distributions are JavaScript entrypoints. Inspect only the
    // runtime's entrypoint, never later command arguments. A named parent is
    // accepted only for generic package entry leaves (`claude-code/cli.js`)
    // installed beneath `node_modules`, so an unrelated project directory
    // called `codex` or `gemini` remains rejected.
    let runtime = argv0_basename(argv0);
    let entrypoint = match runtime.as_str() {
        "node" | "bun" => argv.get(1),
        "deno" if argv.get(1).is_some_and(|arg| arg == "run") => argv.get(2),
        _ => None,
    };
    entrypoint.is_some_and(|entrypoint| {
        let normalized = entrypoint.replace('\\', "/");
        let mut components = normalized.rsplit('/');
        let leaf = components.next().unwrap_or("").to_ascii_lowercase();
        let leaf = leaf
            .strip_suffix(".js")
            .or_else(|| leaf.strip_suffix(".mjs"))
            .or_else(|| leaf.strip_suffix(".cjs"))
            .unwrap_or(&leaf);
        known_composer(leaf)
            || (matches!(leaf, "cli" | "index" | "main" | "bin")
                && components
                    .clone()
                    .any(|component| component.eq_ignore_ascii_case("node_modules"))
                && components
                    .take(2)
                    .any(|component| known_composer(&component.to_ascii_lowercase())))
    })
}

/// Is `prog` (an `argv[0]`) a known interactive shell a split should
/// reproduce? Matched on the basename (path- and `.exe`-insensitive, via
/// [`argv0_basename`]). Deliberately an allowlist — a split should clone
/// `wsl` / `bash` / `pwsh`, but NOT an arbitrary foreground program like `vim`.
fn is_known_shell(prog: &str) -> bool {
    matches!(
        argv0_basename(prog).as_str(),
        "wsl"
            | "bash"
            | "zsh"
            | "fish"
            | "sh"
            | "dash"
            | "ksh"
            | "tcsh"
            | "csh"
            | "pwsh"
            | "powershell"
            | "cmd"
            | "nu"
            | "elvish"
            | "xonsh"
    )
}

/// Is this shell invocation a ONE-SHOT / non-interactive command rather than
/// an interactive session (user-reported on native Ubuntu)? A
/// foreground agent/editor (`claude`/`codex`/`nvim`) routinely spawns transient
/// `sh -c "…"` / `bash -c "…"` helpers; cloning one into a split spawns a shell
/// that runs the command and exits immediately, leaving a blank/dead pane
/// ("new pane but no terminal would load"). Only an interactive shell should be
/// cloned. Matched per shell family because the one-shot flag grammar differs.
/// Long options that consume the argument after them, so that argument is a
/// value rather than the script the shell was told to run.
const SHELL_LONG_OPTIONS_TAKING_A_VALUE: &[&str] = &[
    // bash / zsh
    "--rcfile",
    "--init-file",
    // fish
    "--init-command",
    // nu
    "--config",
    "--env-config",
    "--plugin-config",
];

/// Whether one argument is the flag that carries a command inline.
fn shell_flag_carries_a_command(arg: &str) -> bool {
    arg == "-c"
        || arg == "--command"
        || arg == "--commands"
        || (arg.starts_with('-')
            && !arg.starts_with("--")
            && arg.len() >= 2
            && arg[1..].contains('c'))
}

/// Whether a POSIX shell invocation runs something and exits rather than being
/// one a person is typing into.
///
/// Two shapes do that. `-c` and its spellings carry the command inline. A
/// plain operand is a *script file*: `bash /tmp/hook.sh` runs the file and
/// exits. Agents, git hooks, and installers spawn helpers in exactly that
/// shape, often deleting the script straight after. Treating one as the pane's
/// interactive shell means a split clones it, and the new pane runs a command
/// that has already finished or a script that is already gone. It dies on
/// arrival, which is what "the split never loaded" looks like from the outside.
///
/// Erring toward "runs and exits" is the safe direction. The split then starts
/// the configured shell, which is somewhere to work. The opposite error is a
/// dead pane.
fn posix_shell_runs_and_exits(rest: &[String], bash: bool) -> bool {
    let mut args = rest.iter();
    let mut bash_long_options = bash;
    let mut reads_stdin = false;
    while let Some(arg) = args.next() {
        // Bash accepts one or two hyphens for these names, before short flags.
        if bash_long_options {
            match arg.strip_prefix("--").or_else(|| arg.strip_prefix('-')) {
                Some("rcfile" | "init-file") => {
                    if args.next().is_none() {
                        return true;
                    }
                    continue;
                }
                Some("help" | "version") => return true,
                Some(
                    "debug" | "debugger" | "dump-po-strings" | "dump-strings" | "login"
                    | "noediting" | "noprofile" | "norc" | "posix" | "pretty-print" | "restricted"
                    | "verbose",
                ) => continue,
                _ => bash_long_options = false,
            }
        }
        // After the terminator every remaining word is an operand, and the
        // first operand is the script.
        if arg == "--" {
            return !reads_stdin && args.next().is_some();
        }
        if shell_flag_carries_a_command(arg)
            || (bash
                && arg
                    .strip_prefix('+')
                    .is_some_and(|flags| flags.contains('c')))
        {
            return true;
        }
        // A bare `-` or `+` means "read from stdin", not a script to run.
        if arg == "-" || arg == "+" {
            continue;
        }
        if arg.starts_with('-') || arg.starts_with('+') {
            // `-s` reads commands from stdin, which in a pane is the person
            // typing. Its operands become positional parameters, so `bash -s
            // worker` never names a script. Keep scanning for a later `-c`.
            if !arg.starts_with("--") && arg[1..].contains('s') {
                reads_stdin = true;
            }
            // `--opt=value` carries its own value; `--opt value` eats the next
            // word, as do the single-letter options that name a shell option.
            if !arg.contains('=')
                && (SHELL_LONG_OPTIONS_TAKING_A_VALUE.contains(&arg.as_str())
                    || (arg.len() == 2 && (arg.ends_with('o') || arg.ends_with('O'))))
            {
                args.next();
            }
            continue;
        }
        return !reads_stdin;
    }
    false
}

fn non_posix_shell_runs_and_exits(rest: &[String], shell: &str) -> bool {
    let (value_options, boolean_options, short_values, short_booleans): (
        &[&str],
        &[&str],
        &str,
        &str,
    ) = match shell {
        "fish" => (
            &[
                "init-command",
                "debug",
                "debug-output",
                "features",
                "profile",
                "profile-startup",
            ],
            &["interactive", "login", "no-config", "private"],
            "Cdp",
            "ilNP",
        ),
        "nu" => (
            &[
                "include-path",
                "config",
                "env-config",
                "plugin-config",
                "table-mode",
                "error-style",
                "log-level",
                "log-target",
                "threads",
            ],
            &[
                "interactive",
                "login",
                "no-config-file",
                "no-history",
                "no-std-lib",
            ],
            "I",
            "iln",
        ),
        "elvish" => (
            &["log", "rc", "db", "cpuprofile", "memprofile"],
            &["norc", "nodb", "l"],
            "",
            "",
        ),
        "xonsh" => (
            &["rc", "shell-type", "define"],
            &[
                "interactive",
                "login",
                "no-rc",
                "no-script-cache",
                "cache-everything",
            ],
            "D",
            "il",
        ),
        "tcsh" | "csh" => (&[], &[], "", "bdefilmnqstvVxX"),
        _ => return true,
    };
    let mut args = rest.iter().peekable();
    let mut reads_stdin = false;
    while let Some(arg) = args.next() {
        if arg == "--" {
            return !reads_stdin && args.next().is_some();
        }
        let Some(option) = arg.strip_prefix('-') else {
            return !reads_stdin;
        };
        let (name, joined) = option
            .trim_start_matches('-')
            .split_once('=')
            .map_or((option.trim_start_matches('-'), None), |(name, value)| {
                (name, Some(value))
            });
        if (option.starts_with('-') || shell == "elvish") && value_options.contains(&name) {
            if joined.is_none() {
                if args.next().is_none() {
                    return true;
                }
                // Xonsh's --rc consumes a list of startup files.
                if shell == "xonsh" && name == "rc" {
                    while args.peek().is_some_and(|value| !value.starts_with('-')) {
                        args.next();
                    }
                }
            }
            continue;
        }
        if (option.starts_with('-') || shell == "elvish")
            && boolean_options.contains(&name)
            && joined.is_none()
        {
            continue;
        }
        if option.is_empty() || option.starts_with('-') {
            return true;
        }
        for (index, flag) in option.char_indices() {
            if short_values.contains(flag) {
                if index + flag.len_utf8() == option.len() && args.next().is_none() {
                    return true;
                }
                break;
            }
            if !short_booleans.contains(flag) {
                return true;
            }
            if matches!(shell, "tcsh" | "csh") && matches!(flag, 'i' | 's') {
                reads_stdin = true;
            }
        }
    }
    false
}

fn is_noninteractive_shell(argv: &[String]) -> bool {
    let base = argv0_basename(argv.first().map(String::as_str).unwrap_or(""));
    let rest = argv.get(1..).unwrap_or(&[]);
    match base.as_str() {
        // POSIX-ish: `-c`, a combined short cluster containing `c` (`-ic`,
        // `-lc`), or `--command`/`--commands`. `-i`/`-l`/`-il` stay interactive.
        // The classic POSIX family, where `sh [options] command_file` is
        // standardized, so a bare operand is a script.
        "bash" | "zsh" | "sh" | "dash" | "ksh" => posix_shell_runs_and_exits(rest, base == "bash"),
        "tcsh" | "csh" | "fish" | "nu" | "elvish" | "xonsh" => {
            non_posix_shell_runs_and_exits(rest, &base)
        }
        // PowerShell: -Command / -c, -File, or -EncodedCommand / -e (each
        // prefix-abbreviated, case-insensitive), plus the -ec alias, run and exit
        // unless -NoExit keeps the session open. Tools spawn one-shots as
        // `pwsh -e <base64>`.
        "pwsh" | "powershell" => {
            let norm = |a: &String| {
                a.strip_prefix('-')
                    .or_else(|| a.strip_prefix('/'))
                    .unwrap_or(a)
                    .to_ascii_lowercase()
            };
            // `-NoExit` keeps the session interactive even alongside
            // `-Command`/`-File`, so such an invocation is NOT one-shot. Match its
            // prefix-abbreviations (`-noe`…`-noexit`) without colliding with
            // `-NoLogo`/`-NoProfile` (which differ at the 3rd letter).
            let noexit = rest.iter().any(|a| {
                let s = norm(a);
                s.len() >= 3 && "noexit".starts_with(&s)
            });
            !noexit
                && rest.iter().any(|a| {
                    let s = norm(a);
                    !s.is_empty()
                        && ("command".starts_with(&s)
                            || "file".starts_with(&s)
                            || "encodedcommand".starts_with(&s)
                            || s == "ec")
                })
        }
        // cmd: `/c` runs then exits; `/k` runs then STAYS interactive (allowed).
        "cmd" => rest
            .iter()
            .any(|a| a.eq_ignore_ascii_case("/c") || a.eq_ignore_ascii_case("-c")),
        // wsl: bare or option-only is interactive; a positional command, `-e`,
        // or `--` followed by a command runs and exits.
        "wsl" => wsl_runs_command(rest),
        _ => false,
    }
}

/// Whether a `wsl …` argv tail (everything after `argv[0]`) carries a command to
/// run (→ exits) rather than launching an interactive login shell. Value-taking
/// options (`-d`/`-u`/`--cd`/`--shell-type`) consume their argument so a distro
/// name or directory isn't mistaken for a command — notably kettle's own
/// injected `wsl --cd <dir>` (see `launch_cwd`) stays interactive.
fn wsl_runs_command(rest: &[String]) -> bool {
    let mut i = 0;
    while i < rest.len() {
        let a = rest[i].as_str();
        if a == "--" || a == "-e" || a == "--exec" {
            return i + 1 < rest.len();
        }
        if matches!(
            a,
            "-d" | "--distribution"
                | "--distribution-id"
                | "-u"
                | "--user"
                | "--cd"
                | "--shell-type"
        ) {
            i += 2; // skip the option AND its value
            continue;
        }
        if a.starts_with('-') {
            i += 1; // a boolean flag (e.g. --system)
            continue;
        }
        // `wsl ~` (and `~/…`) selects the home directory for an INTERACTIVE
        // shell, not a command to run — skip it rather than treating it as a
        // one-shot. (`wsl ~` alone then falls through to `false` = interactive.)
        if a == "~" || a.starts_with("~/") || a.starts_with("~\\") {
            i += 1;
            continue;
        }
        return true; // first bare positional = a command to run
    }
    false
}

/// Is `argv` a clonable INTERACTIVE shell? A split clones the
/// pane's detected foreground shell only when this holds; otherwise the caller
/// falls back to the pane's own launch shell, so a split can never spawn a
/// dead/one-shot pane. Public so the UI can assert the same contract at the
/// split boundary.
pub fn shell_launch_is_interactive(argv: &[String]) -> bool {
    argv.first().map(|p| is_known_shell(p)).unwrap_or(false) && !is_noninteractive_shell(argv)
}

/// Find the DEEPEST known-shell descendant of `child_pid` — the shell
/// the user has effectively entered (e.g. `pwsh → wsl.exe`). Returns its argv +
/// cwd to relaunch in a split. BFS by depth; the deepest shell wins (the most
/// nested ≈ the current foreground). `None` when no descendant is a known shell
/// (a plain pane, or one running a non-shell program) — the caller then falls
/// back to cloning the pane's own launch command.
fn find_foreground_shell_in_index<T: ProcessTree + ?Sized>(
    child_pid: u32,
    tree: &T,
    children_by_parent: &std::collections::HashMap<u32, Vec<u32>>,
) -> Option<ShellLaunch> {
    let mut queue: std::collections::VecDeque<(u32, u32)> = std::collections::VecDeque::new();
    let mut visited: std::collections::HashSet<u32> = std::collections::HashSet::new();
    visited.insert(child_pid);
    if let Some(initial) = children_by_parent.get(&child_pid) {
        for &pid in initial {
            if visited.insert(pid) {
                queue.push_back((pid, 1));
            }
        }
    }
    let mut best: Option<(u32, u32)> = None; // (depth, pid) of the deepest shell
    while let Some((pid, depth)) = queue.pop_front() {
        // A candidate must be a known shell AND an INTERACTIVE
        // invocation — a deeper `sh -c "…"` helper (spawned by node/claude/nvim)
        // is rejected so the split never clones a one-shot that exits instantly.
        let is_shell = tree
            .argv_of(pid)
            .map(|a| {
                a.first().map(|p| is_known_shell(p)).unwrap_or(false)
                    && !is_noninteractive_shell(&a)
            })
            .unwrap_or(false);
        if is_shell && best.map(|(d, _)| depth > d).unwrap_or(true) {
            best = Some((depth, pid));
        }
        if let Some(grand) = children_by_parent.get(&pid) {
            for &gpid in grand {
                if visited.insert(gpid) {
                    queue.push_back((gpid, depth + 1));
                }
            }
        }
    }
    let (_, pid) = best?;
    let argv = tree.argv_of(pid).filter(|a| !a.is_empty())?;
    Some(ShellLaunch {
        cwd: tree.cwd_of(pid),
        argv,
    })
}

#[cfg(test)]
fn find_foreground_composer_in_index(
    root: u32,
    tree: &dyn ProcessTree,
    children_by_parent: &std::collections::HashMap<u32, Vec<u32>>,
) -> Option<ForegroundProcess> {
    let mut queue = std::collections::VecDeque::new();
    let mut visited = std::collections::HashSet::new();
    find_foreground_composer_in_index_with_scratch(
        root,
        tree,
        children_by_parent,
        &mut queue,
        &mut visited,
    )
}

fn find_foreground_composer_in_index_with_scratch(
    root: u32,
    tree: &dyn ProcessTree,
    children_by_parent: &std::collections::HashMap<u32, Vec<u32>>,
    queue: &mut std::collections::VecDeque<u32>,
    visited: &mut std::collections::HashSet<u32>,
) -> Option<ForegroundProcess> {
    queue.clear();
    visited.clear();
    visited.reserve(children_by_parent.len());
    visited.insert(root);
    if let Some(argv) = tree.argv_of(root).filter(|argv| !argv.is_empty())
        && argv_accepts_unnegotiated_modified_enter(&argv)
    {
        return Some(ForegroundProcess { pid: root, argv });
    }
    let [first] = children_by_parent.get(&root).map(Vec::as_slice)? else {
        // With no native foreground pid, sibling branches cannot be ordered as
        // foreground/background. Refuse to let a background composer opt an
        // unrelated foreground readline program into modified Enter.
        return None;
    };
    visited.insert(*first);
    queue.push_back(*first);
    while let Some(pid) = queue.pop_front() {
        if let Some(argv) = tree.argv_of(pid).filter(|argv| !argv.is_empty())
            && argv_accepts_unnegotiated_modified_enter(&argv)
        {
            return Some(ForegroundProcess { pid, argv });
        }
        let [child] = children_by_parent.get(&pid).map(Vec::as_slice)? else {
            return None;
        };
        if visited.insert(*child) {
            queue.push_back(*child);
        }
    }
    None
}

/// The shell the user is typing into: the deepest interactive shell on the
/// pane's single chain of processes, else `root`. A program that `chdir`s (an
/// editor's `:cd`, `make -C`, a background job) is never picked. Terminator
/// reads the shell process's own directory too, and so does OSC 7, which the
/// shell sends at its prompt.
///
/// The walk stops at a fork, where the tree alone cannot tell foreground from
/// background, and falls back to `root` on a malformed, cyclic index. Login
/// shells (`-zsh`) count as shells.
fn shell_in_chain<T: ProcessTree + ?Sized>(
    root: u32,
    tree: &T,
    children_by_parent: &std::collections::HashMap<u32, Vec<u32>>,
) -> u32 {
    let is_interactive_shell = |pid: u32| {
        tree.argv_of(pid).is_some_and(|mut argv| {
            // Judge a login shell's `-bash` as `bash` in both checks.
            if let Some(prog) = argv.first_mut() {
                *prog = prog.trim_start_matches('-').to_owned();
            }
            argv.first().is_some_and(|prog| is_known_shell(prog)) && !is_noninteractive_shell(&argv)
        })
    };
    let mut shell = root;
    let mut node = root;
    for _ in 0..=children_by_parent.len() {
        match children_by_parent.get(&node).map(Vec::as_slice) {
            Some([only]) => {
                node = *only;
                if is_interactive_shell(node) {
                    shell = node;
                }
            }
            _ => return shell,
        }
    }
    root
}

/// The production source of this file, excluding test-only items.
#[cfg(test)]
fn production_source() -> String {
    let production = kettle_test_support::production_source(include_str!("lib.rs"));
    assert!(
        !production.contains("fn production_source()"),
        "the production slice retained its own helper"
    );
    assert!(
        !production.contains("#[test]"),
        "the production slice retained a test function"
    );
    assert!(
        !production.contains("#[cfg(test)]"),
        "the production slice retained a test-only item"
    );
    production
}

/// One-shot [`find_foreground_shell_in_index`] over a fresh snapshot
/// (mirrors [`detect_in_tree`]). Test-only — the app uses
/// [`RemoteScanner::foreground_shell`] for the amortized shared-index path.
#[cfg(test)]
fn find_foreground_shell<T: ProcessTree + ?Sized>(
    child_pid: u32,
    tree: &mut T,
) -> Option<ShellLaunch> {
    tree.refresh();
    let children_by_parent = build_children_index(tree);
    find_foreground_shell_in_index(child_pid, tree, &children_by_parent)
}

/// Cross-platform basename of an `argv[0]` for matching against bare command
/// names: drop any `/`- or `\`-separated path, a trailing (case-insensitive)
/// `.exe`, and lowercase the rest.
fn argv0_basename(prog: &str) -> String {
    let base = prog.rsplit(['/', '\\']).next().unwrap_or(prog);
    let lower = base.to_ascii_lowercase();
    lower.strip_suffix(".exe").unwrap_or(&lower).to_string()
}

/// Does `s` contain a control character (newline, carriage return,
/// NUL, tab, ESC, ...)? Reject these in detected fields and again when building
/// a reconnect command, even though the command never passes through a shell.
fn has_control_char(s: &str) -> bool {
    s.chars().any(|c| c.is_control())
}

/// SECURITY: parse-time validation of a field extracted from a descendant
/// process's argv (ssh host, user, or option value; container name or option
/// value) that [`clone_session_command`] later passes to a client. Rejects (returns `false`) any token that is
/// empty, longer than [`MAX_FIELD_LEN`], or holds a character (control chars
/// included) outside a conservative per-field allowlist, so a malformed/hostile
/// token never becomes a [`RemoteContext`] in the first place.
///
/// `extra` is the field-specific set of punctuation permitted on top of the
/// common `[A-Za-z0-9]`. Real SSH hosts (DNS names, IPv4/IPv6, `%`-zone,
/// `[bracketed]` literals) and container names/ids never need shell
/// metacharacters (`;`, `$`, backticks, quotes, `&`, `|`, `<`, `>`, `(`, `)`,
/// spaces, …), so their sets exclude them, which costs nothing and closes the
/// injection surface.
fn field_is_safe(s: &str, extra: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_FIELD_LEN
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || extra.contains(c))
}

/// Longest endpoint field retained from a detected session's argv.
const MAX_FIELD_LEN: usize = 512;

/// SSH host: DNS labels (`a-z0-9.-`), IPv6 literals (`:`, optional `[ ]`
/// brackets and `%zone`), and the `user@host` split already consumed the `@`.
const SSH_HOST_EXTRA: &str = ".-_:%[]";
/// SSH login user: POSIX usernames plus the small set real-world accounts use.
const SSH_USER_EXTRA: &str = ".-_$\\@";
/// SSH ProxyJump destination (`-J`): a host, plus the `user@` prefix and the
/// `,` that separates a multi-hop chain.
const SSH_JUMP_EXTRA: &str = ".-_:%[]@,";
/// A filesystem path given as an option value (`ssh -i`/`-F`, `docker
/// --config`, `kubectl --kubeconfig`, `lxc-attach --lxcpath`). Keep the
/// existing conservative path allowlist; reconnect passes values literally.
const FILE_PATH_EXTRA: &str = "./\\-_~: +@()[]{},=#!%'";
/// Container name/id: Docker/Podman/kubectl/lxc allow `[A-Za-z0-9][A-Za-z0-9_.-]`
/// plus `/` (kubectl `type/name`, registry-qualified refs) and `:` (tags).
const CONTAINER_EXTRA: &str = ".-_:/";
/// A daemon / API-server address (`docker -H`, `podman --url`, `kubectl -s`):
/// `tcp://host:2375`, `unix:///var/run/docker.sock`, `ssh://user@host`.
const CONTAINER_ENDPOINT_EXTRA: &str = ".-_:/@+%[]";

/// Record an endpoint-selecting option value, or — when the value escapes its
/// charset — mark the context unreproducible. Losing the value silently is the
/// one outcome that is not allowed: it would leave a Reconnect that looks
/// right and connects elsewhere.
fn capture_option(slot: &mut Option<String>, unreproducible: &mut bool, value: &str, safe: bool) {
    if safe {
        *slot = Some(value.to_string());
    } else {
        *unreproducible = true;
    }
}

fn capture_first_option(
    slot: &mut Option<String>,
    seen: &mut bool,
    unreproducible: &mut bool,
    value: &str,
    safe: bool,
) {
    if *seen {
        return;
    }
    *seen = true;
    capture_option(slot, unreproducible, value, safe);
}

/// One short-option occurrence pulled out of a `-abc`-style argv token.
struct ShortOption<'a> {
    /// The first value-taking letter in the bundle, if the bundle has one.
    flag: Option<char>,
    /// Its value: the remainder of the token (`-p2222`), or the next argv
    /// element (`-p 2222`). `None` when the bundle ends on a value-taking
    /// letter with nothing left to consume.
    value: Option<&'a str>,
    /// Whether `value` came from the NEXT argv element, so the caller advances
    /// two tokens instead of one.
    consumed_next: bool,
    /// The boolean letters in front of [`flag`](Self::flag) — the whole bundle
    /// when it has no value-taking letter at all. A boolean can still select the
    /// endpoint. `podman -r` selects the remote service, so a caller that read
    /// only the value-taking letter would reconnect to the local socket.
    booleans: &'a str,
}

/// Walk one `-abc` token the way getopt(3) — and Go's pflag, which
/// docker/podman/kubectl use — does: every letter is an option, boolean
/// letters bundle freely (`-it`, `-Nf`), and the first value-taking letter
/// closes the bundle by taking the rest of the token as its value or, failing
/// that, the next argv element.
///
/// Treating a bundle as one opaque token would read `2222` as the destination
/// of `ssh -vp 2222 box` and `sidecar` as the pod in
/// `kubectl exec -itc sidecar pod`.
fn parse_short_bundle<'a>(
    bundle: &'a str,
    next: Option<&'a str>,
    mut takes_value: impl FnMut(char) -> bool,
) -> ShortOption<'a> {
    let mut rest = bundle;
    let mut booleans_len = 0;
    while let Some(flag) = rest.chars().next() {
        rest = &rest[flag.len_utf8()..];
        if !takes_value(flag) {
            booleans_len += flag.len_utf8();
            continue;
        }
        let booleans = &bundle[..booleans_len];
        return if rest.is_empty() {
            ShortOption {
                flag: Some(flag),
                value: next,
                consumed_next: next.is_some(),
                booleans,
            }
        } else {
            ShortOption {
                flag: Some(flag),
                value: Some(rest),
                consumed_next: false,
                booleans,
            }
        };
    }
    ShortOption {
        flag: None,
        value: None,
        consumed_next: false,
        booleans: bundle,
    }
}

/// SSH-session detector. Takes a process's argv (as the process-tree walk
/// supplies it) and returns `Some(Ssh { host, user, options })` if the argv
/// shape matches an `ssh` invocation, else `None`.
///
/// Recognized `argv[0]` values: `ssh`, `sshpass`. (`autossh` is a
/// reasonable extension; deferred to follow-up.)
///
/// Host extraction:
///   - `ssh host`                            → host=host, user=None
///   - `ssh user@host`                       → host=host, user=Some(user)
///   - `ssh ssh://user@host:2222`            → host=host, user=Some(user), port=Some("2222")
///   - `ssh -p 22 user@host`                 → same, port=Some("22")
///   - `ssh -o StrictHostKeyChecking=no host` → host=host
///   - `sshpass -p secret ssh user@host`     → host=host, user=Some(user)
///
/// Parses OpenSSH options on either side of the destination. `--` ends option
/// parsing; operands after the destination belong to the remote command.
/// Endpoint options are captured into [`SshOptions`]; options that cannot be
/// reproduced suppress Reconnect.
///
/// Pure — takes a `&[String]` slice; unit-testable without spawning
/// anything.
pub fn detect_ssh(argv: &[String]) -> Option<RemoteContext> {
    let exe = argv0_basename(argv.first()?);
    if exe != "ssh" && exe != "sshpass" {
        return None;
    }
    // sshpass wraps ssh — find the `ssh` inside its argv.
    //
    // Walk sshpass's OWN known flags from argv[1] and take the first
    // remaining non-flag token as the wrapped command's argv[0]. Scanning the
    // whole argv for a token that basenames to "ssh" would also match a flag
    // VALUE (a password or password-file path literally named "ssh") and
    // discard the real target after it.
    //
    // sshpass(1) short options: `-p password` / `-f filename` / `-d fd` /
    // `-P prompt` each consume exactly one separate value; `-e` (password
    // from the `SSHPASS` env var), `-v`, `-h`, `-V` are boolean.
    let inner_start = if exe == "sshpass" {
        let mut j = 1;
        let inner = loop {
            let a = argv.get(j)?;
            if let Some(stripped) = a.strip_prefix('-')
                && !stripped.is_empty()
            {
                let needs_value = matches!(stripped, "p" | "f" | "d" | "P") && j + 1 < argv.len();
                j += if needs_value { 2 } else { 1 };
                continue;
            }
            break j;
        };
        // The wrapped command must actually be ssh — sshpass can wrap any
        // password-prompting program, but this detector only recognizes the
        // ssh case (the pre-existing contract of this function).
        if argv0_basename(&argv[inner]) != "ssh" {
            return None;
        }
        inner + 1
    } else {
        1
    };
    let mut i = inner_start;
    let mut target: Option<&str> = None;
    // Capture `-l user` so Reconnect / the remote title keep the login user.
    // OpenSSH keeps the first command-line value obtained, so an earlier `-l`
    // also wins over a later target's `user@` component.
    let mut flag_user: Option<String> = None;
    // The remaining endpoint-selecting options travel with the host: `box` on
    // its own is not a service, and a Reconnect that dropped `-p`/`-J`/`-i`
    // would open a session on a different one.
    let mut options = SshOptions::default();
    let mut port_seen = false;
    let mut jump_seen = false;
    let mut config_unreproducible = false;
    let mut options_enabled = true;
    while i < argv.len() {
        let a = &argv[i];
        if options_enabled && a == "--" {
            options_enabled = false;
            i += 1;
            continue;
        }
        if options_enabled && a.starts_with("--") {
            return None; // OpenSSH has no long options.
        }
        let Some(bundle) = a
            .strip_prefix('-')
            .filter(|rest| options_enabled && !rest.is_empty())
        else {
            if target.is_some() {
                break; // The remote command starts at the second operand.
            }
            let (user, host, port) = ssh_destination_parts(a)?;
            target = Some(host);
            if flag_user.is_none() {
                flag_user = user;
            }
            if let Some(port) = port {
                capture_first_option(
                    &mut options.port,
                    &mut port_seen,
                    &mut options.unreproducible,
                    port,
                    true,
                );
            }
            // OpenSSH also parses options after the destination, unless `--`
            // ended option processing. The first login name still wins.
            i += 1;
            continue;
        };
        let short = parse_short_bundle(bundle, argv.get(i + 1).map(String::as_str), |flag| {
            SSH_VALUE_OPTIONS.contains(flag)
        });
        if let (Some(flag), Some(value)) = (short.flag, short.value) {
            match flag {
                'l' => {
                    if flag_user.is_none() {
                        flag_user = Some(value.to_owned());
                    }
                }
                'p' => capture_first_option(
                    &mut options.port,
                    &mut port_seen,
                    &mut options.unreproducible,
                    value,
                    ssh_port_is_safe(value),
                ),
                'J' => capture_first_option(
                    &mut options.jump,
                    &mut jump_seen,
                    &mut options.unreproducible,
                    value,
                    field_is_safe(value, SSH_JUMP_EXTRA),
                ),
                'i' => {
                    // `-i` is the one repeatable endpoint option: OpenSSH tries
                    // every identity it was given, in order. This crate has one
                    // slot, so a second, different key is not reproducible —
                    // re-emitting only the last one can authenticate as a
                    // different account on the same host, which is the exact
                    // outcome `unreproducible` exists to prevent.
                    if options
                        .identity
                        .as_deref()
                        .is_some_and(|first| first != value)
                    {
                        options.unreproducible = true;
                    }
                    capture_option(
                        &mut options.identity,
                        &mut options.unreproducible,
                        value,
                        field_is_safe(value, FILE_PATH_EXTRA),
                    );
                }
                'F' => {
                    // OpenSSH assigns each -F; the final path replaces earlier ones.
                    options.config = None;
                    config_unreproducible = false;
                    capture_option(
                        &mut options.config,
                        &mut config_unreproducible,
                        value,
                        field_is_safe(value, FILE_PATH_EXTRA),
                    );
                }
                'o' => options.unreproducible |= ssh_option_selects_endpoint(value),
                // Source bindings select a route; tags select Match blocks.
                // Stdio forwarding and control sockets can select another endpoint.
                'P' | 'W' | 'S' | 'b' | 'B' => options.unreproducible = true,
                // Everything else (ciphers, forwards, log files) leaves
                // the endpoint where it was.
                _ => {}
            }
        }
        i += if short.consumed_next { 2 } else { 1 };
    }
    options.unreproducible |= config_unreproducible;
    let host = target?.to_owned();
    let user = flag_user;
    if host.is_empty() || host.starts_with('-') {
        return None;
    }
    // SECURITY: reject any host/user that carries a control char, begins with
    // `-` (which OpenSSH would interpret as a flag when spawned), or escapes
    // the conservative per-field charset, so a token that could break out of
    // the auto-executed Reconnect command never becomes a RemoteContext. The
    // reconnect client receives these as literal arguments.
    if !field_is_safe(&host, SSH_HOST_EXTRA) {
        return None;
    }
    if let Some(u) = &user
        && (u.is_empty() || u.starts_with('-') || !field_is_safe(u, SSH_USER_EXTRA))
    {
        return None;
    }
    options.executable = absolute_client_executable(&argv[inner_start - 1]);
    Some(RemoteContext::Ssh {
        host,
        user,
        options,
    })
}

fn ssh_destination_parts(raw: &str) -> Option<(Option<String>, &str, Option<&str>)> {
    let Some(authority) = raw.strip_prefix("ssh://") else {
        return Some(match raw.rsplit_once('@') {
            Some((user, host)) if !user.is_empty() && !host.is_empty() => {
                (Some(user.to_owned()), host, None)
            }
            _ => (None, raw, None),
        });
    };
    // OpenSSH permits an empty URI path, but no remote path, query or fragment.
    let authority = authority.strip_suffix('/').unwrap_or(authority);
    let (user, host_port) = match authority.split_once('@') {
        Some((user, host)) if !user.is_empty() => (Some(ssh_uri_user(user)?), host),
        Some(_) => return None,
        None => (None, authority),
    };
    let (host, port) = if let Some(bracketed) = host_port.strip_prefix('[') {
        let (host, rest) = bracketed.split_once(']')?;
        let port = if rest.is_empty() {
            None
        } else {
            Some(rest.strip_prefix(':')?)
        };
        (host, port)
    } else {
        match host_port.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (host_port, None),
        }
    };
    if let Some(port) = port
        && (!ssh_port_is_safe(port) || port.parse::<u16>().ok()? == 0)
    {
        return None;
    }
    Some((user, host, port))
}

fn ssh_uri_user(raw: &str) -> Option<String> {
    let mut decoded = Vec::with_capacity(raw.len());
    let mut bytes = raw.bytes();
    while let Some(byte) = bytes.next() {
        decoded.push(if byte == b'%' {
            let high = char::from(bytes.next()?).to_digit(16)?;
            let low = char::from(bytes.next()?).to_digit(16)?;
            (high * 16 + low) as u8
        } else {
            byte
        });
    }
    String::from_utf8(decoded).ok()
}

/// OpenSSH's complete set of value-taking single-char options (the ssh(1)
/// synopsis). Every other option letter is a boolean and bundles freely, so
/// `-vp 2222` is `-v` followed by `-p 2222`.
///
/// Getting this set wrong misreads the destination in both directions: a
/// missing letter leaves an option VALUE looking like the host (`-J jump`
/// would reconnect to the bastion), while a spurious one eats the
/// host as a value. `P` is `-P tag`, not the long-removed boolean.
const SSH_VALUE_OPTIONS: &str = "BbcDEeFIiJLlmOoPpQRSWw";

/// A TCP port as `-p` accepts it.
fn ssh_port_is_safe(port: &str) -> bool {
    !port.is_empty() && port.len() <= 5 && port.chars().all(|c| c.is_ascii_digit())
}

/// Does this `-o Keyword=value` decide where the session lands?
///
/// `-o` opens the whole ssh_config grammar on the command line, and a handful
/// of keywords replace the destination outright (`HostName`), tunnel it
/// through another machine (`ProxyCommand`, `ProxyJump`), rewrite the name
/// before it is looked up (`CanonicalizeHostname`), move the port or login, or
/// pick the credential that decides which account the host authenticates
/// (`IdentityFile`, `CertificateFile`, `IdentityAgent` — the `-o` spellings of
/// the same choice `-i` makes). None of them is re-emitted: a `ProxyCommand`
/// value is itself a shell command, and the ones that do have a flag
/// equivalent (`Port`, `User`, `IdentityFile`) resolve against `-p`/`-l`/`-i`
/// by rules subtle enough that guessing is worse than offering nothing. So the
/// Reconnect entry is dropped instead. Keywords that only tune an existing
/// connection (`StrictHostKeyChecking`, `ServerAliveInterval`, …) are ignored,
/// as they always were.
fn ssh_option_selects_endpoint(option: &str) -> bool {
    // ssh hands the `-o` value to its own config reader, so a spelling ssh
    // honours but this reads as some other word lets the bastion be dropped.
    let Some(keyword) = ssh_config_keyword(option) else {
        return false;
    };
    matches!(
        keyword.to_ascii_lowercase().as_str(),
        "hostname"
            | "port"
            | "user"
            | "proxycommand"
            | "proxyjump"
            | "hostkeyalias"
            | "bindaddress"
            | "bindinterface"
            | "remotecommand"
            | "include"
            | "identityfile"
            | "certificatefile"
            | "identityagent"
            | "identitiesonly"
            | "canonicalizehostname"
            | "canonicaldomains"
            | "controlpath"
            | "tag"
    )
}

/// The keyword OpenSSH's `process_config_line` (readconf.c) reads from an
/// ssh_config line, as `ssh -o` passes it one: trailing whitespace dropped,
/// then the first [`ssh_strdelim`] token, or the second when the first is
/// empty (`-o=ProxyJump=x`, `-o " ProxyJump x"`). `None` where ssh ignores
/// the line: no keyword, an unclosed quote, or `#`.
fn ssh_config_keyword(line: &str) -> Option<String> {
    let line = line.trim_end_matches([' ', '\t', '\r', '\n', '\x0c']);
    let (mut keyword, rest) = ssh_strdelim(line)?;
    if keyword.is_empty() {
        keyword = ssh_strdelim(rest?)?.0;
    }
    (!keyword.is_empty() && !keyword.starts_with(['\n', '#'])).then_some(keyword)
}

/// One token as OpenSSH's `strdelim` (misc.c) splits it, with the remainder,
/// `None` once no delimiter is left. A token ends at space, tab, CR, LF or
/// `=`; the remainder skips the whitespace after it, and at most one `=`
/// with its whitespace unless `=` ended the token. A `"` instead drops
/// itself and ends the token at the next `"`, and with no closing quote the
/// whole call fails.
fn ssh_strdelim(s: &str) -> Option<(String, Option<&str>)> {
    const WHITESPACE: [char; 4] = [' ', '\t', '\r', '\n'];
    let Some(at) = s.find([' ', '\t', '\r', '\n', '"', '=']) else {
        return Some((s.to_owned(), None));
    };
    let (head, after) = (&s[..at], &s[at + 1..]);
    if s.as_bytes()[at] == b'"' {
        let close = after.find('"')?;
        let rest = after[close + 1..].trim_start_matches(WHITESPACE);
        return Some((format!("{head}{}", &after[..close]), Some(rest)));
    }
    let mut rest = after.trim_start_matches(WHITESPACE);
    if s.as_bytes()[at] != b'='
        && let Some(equals) = rest.strip_prefix('=')
    {
        rest = equals.trim_start_matches(WHITESPACE);
    }
    Some((head.to_owned(), Some(rest)))
}

/// Detect supported container-exec command lines and retain endpoint-selecting options.
/// Recognizes the four common container-exec argv shapes:
///
///   - `docker exec [-it] <container> <cmd> [args …]`
///   - `podman exec [-it] <container> <cmd> [args …]`
///   - `kubectl exec [-it] <pod> -- <cmd> [args …]`
///     (also `kubectl exec [-it] -n ns <pod> [-c container] -- <cmd>`)
///   - `lxc-attach [-n|--name] <container>`
///
/// The container token is the first non-option argv element after
/// the `exec` / `attach` subcommand (skipping `-flag value` pairs), and the
/// options that name the daemon, cluster, or namespace it lives in are
/// carried in [`ContainerOptions`] — the name alone would reconnect against
/// whatever the client's defaults happen to be.
///
/// Pure — argv-in, `Option<RemoteContext>`-out. Unit-testable.
pub fn detect_container(argv: &[String]) -> Option<RemoteContext> {
    let exe = argv0_basename(argv.first()?);
    let runtime = match exe.as_str() {
        "docker" => ContainerRuntime::Docker,
        "podman" => ContainerRuntime::Podman,
        "kubectl" => ContainerRuntime::Kubectl,
        "lxc-attach" => ContainerRuntime::Lxc,
        _ => return None,
    };
    // The client-side context travels with the name: `web` on the local daemon
    // and `web` under `--context remote` are containers on different machines.
    let mut parse = ContainerParse::default();
    let mut i = 1; // skip argv[0] (the exe)
    if runtime != ContainerRuntime::Lxc {
        // Find the `exec` subcommand, allowing GLOBAL options before it
        // (`kubectl -n ns exec ...`, `docker --context foo exec ...`). Skip
        // those options (and the values of recognized ones) from argv[1], then
        // require the FIRST non-flag token to be exactly "exec". Any other
        // subcommand (`build`, `ps`, `run`, `inspect`, ...) yields `None`, so a
        // later positional that happens to be "exec" (`docker build -t exec .`)
        // is never taken for the subcommand, and the token after it never
        // becomes a container.
        loop {
            let a = argv.get(i)?;
            if let Some(flag) = a.strip_prefix("--") {
                if flag.is_empty() {
                    // Bare "--" before the subcommand isn't meaningful for
                    // any of these CLIs; skip rather than treat as positional.
                    i += 1;
                    continue;
                }
                i += apply_long_option(
                    flag,
                    argv.get(i + 1).map(String::as_str),
                    |name| container_global_option(runtime, name),
                    &mut parse,
                );
                continue;
            }
            if let Some(bundle) = a.strip_prefix('-').filter(|rest| !rest.is_empty()) {
                i += apply_short_option(
                    runtime,
                    bundle,
                    argv.get(i + 1).map(String::as_str),
                    |name| container_global_option(runtime, name),
                    &mut parse,
                );
                continue;
            }
            // First non-flag token: it MUST be the `exec` subcommand — no
            // scanning past it for a later, coincidental match.
            if a != "exec" {
                return None;
            }
            i += 1;
            break;
        }
    }
    // Walk the subcommand's own options. `-it` is a boolean bundle, `-n ns` is
    // kubectl's namespace, `-u user` is a uid inside the container: whichever
    // of those names part of the ENDPOINT is captured, the rest are consumed
    // so their values never pass for the container itself.
    let mut options_enabled = true;
    while i < argv.len() {
        let a = &argv[i];
        if options_enabled && a == "--" {
            // What follows `--` is NOT the same thing for every CLI, and
            // guessing costs an endpoint:
            //
            // - docker/podman: `--` only ends flag parsing. The positionals
            //   after it are still `CONTAINER COMMAND …`, so `docker exec --
            //   web sh` really does name `web` — keep walking.
            // - kubectl: `exec` reads cobra's `ArgsLenAtDash`, and when no
            //   positional preceded the `--` it takes EVERYTHING after it as
            //   the command and the pod from `-f`/stdin instead. `kubectl exec
            //   -f pod.yaml -- sh` runs `sh` in the manifest's pod; reading
            //   past the `--` would make the COMMAND the pod, so the menu would
            //   offer to re-attach to a container called `sh`.
            // - either CLI once the container is known, or once a flag has
            //   said the name lives outside the argv: the rest is the command
            //   the session was running, never an option this walk should read.
            if parse.container.is_some()
                || parse.implicit_name
                || runtime == ContainerRuntime::Kubectl
            {
                break;
            }
            options_enabled = false;
            i += 1;
            continue;
        }
        if options_enabled && let Some(flag) = a.strip_prefix("--") {
            i += apply_long_option(
                flag,
                argv.get(i + 1).map(String::as_str),
                |name| container_exec_option(runtime, name),
                &mut parse,
            );
            continue;
        }
        if options_enabled && let Some(bundle) = a.strip_prefix('-').filter(|rest| !rest.is_empty())
        {
            i += apply_short_option(
                runtime,
                bundle,
                argv.get(i + 1).map(String::as_str),
                |name| container_exec_option(runtime, name),
                &mut parse,
            );
            continue;
        }
        // First non-option positional. For Lxc the lxc-attach form is
        // `lxc-attach -n name`; without `-n` the first positional IS the name.
        // `implicit_name` means an earlier flag already claimed the container
        // slot from outside the argv (`podman exec --latest bash`), so this
        // token is the command, not the name.
        if parse.container.is_none() && !parse.implicit_name {
            parse.container = Some(a.clone());
        } else {
            break;
        }
        // kubectl keeps parsing its own flags past the pod
        // (`kubectl exec pod -c sidecar -- sh`); for the others the token
        // after the container starts the command.
        if runtime != ContainerRuntime::Kubectl {
            break;
        }
        i += 1;
    }
    // The container was named by a manifest file or by "whichever ran last":
    // there is no name in this argv, and inventing one from the command that
    // followed is precisely the defect this walk exists to avoid. A positional
    // alongside such a flag (`kubectl exec pod -f pod.yaml`) is contradictory
    // enough that the CLIs disagree about which wins, so that shape fails
    // closed here too — an absent menu entry, never a guessed one.
    if parse.implicit_name {
        return None;
    }
    // SECURITY: reject an empty container token, a token starting with `-`
    // (which the runtime would parse as a flag), or one that carries a control
    // char or escapes the conservative charset, so it can never become a
    // RemoteContext whose reconnect command the caller spawns directly.
    let container = parse.container?;
    if container.is_empty()
        || container.starts_with('-')
        || !field_is_safe(&container, CONTAINER_EXTRA)
    {
        return None;
    }
    parse.options.executable = absolute_client_executable(&argv[0]);
    Some(RemoteContext::Container {
        runtime,
        container,
        options: parse.options,
    })
}

/// Everything [`detect_container`]'s argv walk accumulates.
///
/// Bundled into one accumulator because the option appliers below have to be
/// able to touch all three: an option can name the endpoint, name the
/// container, or say that the container is named somewhere this detector
/// cannot look.
#[derive(Default)]
struct ContainerParse {
    /// The client-side context that decides which daemon/cluster/namespace the
    /// name resolves in.
    options: ContainerOptions,
    /// The container name — from `lxc-attach -n`/`--name`, or from the first
    /// positional after the subcommand.
    container: Option<String>,
    /// The invocation names its container through something outside the argv:
    /// `kubectl exec -f pod.yaml` reads the pod out of a manifest, and `podman
    /// exec --latest`/`-l` means "whichever container ran last". Both make
    /// every remaining positional part of the COMMAND, so no token here is the
    /// name — and with no name there is nothing to title or reconnect to, so
    /// detection yields `None` rather than a plausible-looking wrong answer.
    implicit_name: bool,
}

/// Where one recognized container-CLI option lands in [`ContainerOptions`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum ContainerOptionSlot {
    Context,
    Endpoint,
    Namespace,
    Config,
    PodContainer,
    /// The container name itself (`lxc-attach -n`/`--name`).
    Name,
    /// The container is named outside the argv — `kubectl exec -f pod.yaml`
    /// (inside the manifest) or `podman exec --latest` (whichever ran last).
    /// See [`ContainerParse::implicit_name`].
    ImplicitName,
    /// Endpoint-selecting, but never reproduced: a credential kettle must not
    /// echo into a command line, or a selector with no single-flag equivalent.
    Unreproducible,
    /// Recognized so that its value is consumed, but it leaves the endpoint
    /// alone (`--user`, `--workdir`, `--log-level`, …).
    Ignored,
}

/// Global options — those before the `exec` subcommand — that decide which
/// daemon or cluster the client talks to. Returns the slot plus whether the
/// option consumes a separate value; `None` means unrecognized, which skips
/// the token without consuming a value (the conservative default this walk has
/// always used for booleans).
fn container_global_option(
    runtime: ContainerRuntime,
    name: &str,
) -> Option<(ContainerOptionSlot, bool)> {
    use ContainerOptionSlot as Slot;
    use ContainerRuntime as Runtime;
    Some(match (runtime, name) {
        // Docker and Podman spell "which daemon" differently, and `-c` means
        // a different flag in each.
        (Runtime::Docker, "context" | "c") => (Slot::Context, true),
        (Runtime::Podman, "connection" | "c") => (Slot::Context, true),
        (Runtime::Docker, "host" | "H") => (Slot::Endpoint, true),
        (Runtime::Docker, "tls" | "tlsverify") => (Slot::Unreproducible, false),
        (Runtime::Podman, "url") => (Slot::Endpoint, true),
        // The config dir holds Docker's current context, so it selects the
        // daemon just as `--context` does.
        (Runtime::Docker, "config") => (Slot::Config, true),
        // `--remote`, and its documented `-r` alias, switch Podman to its
        // default remote service and carry no value, so there is nothing to
        // re-emit. Recognizing only the long spelling would leave
        // `podman -r exec web` reconnecting to the LOCAL socket.
        (Runtime::Podman, "remote" | "r") => (Slot::Unreproducible, false),
        (Runtime::Podman, "root") => (Slot::Unreproducible, true),
        // kubectl: the cluster, the namespace, and the file that resolves both.
        (Runtime::Kubectl, "context") => (Slot::Context, true),
        (Runtime::Kubectl, "server" | "s") => (Slot::Endpoint, true),
        (Runtime::Kubectl, "namespace" | "n") => (Slot::Namespace, true),
        (Runtime::Kubectl, "kubeconfig") => (Slot::Config, true),
        // `--cluster` names an API server inside the kubeconfig with no
        // one-flag equivalent, and a token or password must never be written
        // back out into a command line.
        (Runtime::Kubectl, "cluster" | "token" | "password") => (Slot::Unreproducible, true),
        // `--as-uid` impersonates as `--as` does, and `--tls-server-name`
        // names the certificate the API server must present; a reconnect
        // without either is a different identity or a failed handshake.
        (Runtime::Kubectl, "as-uid" | "tls-server-name") => (Slot::Unreproducible, true),
        // kubectl's profiling and logging flags take a value and move nothing.
        // Like every kubectl global they are accepted after `exec` too, where
        // a missing entry left the value looking like the pod.
        (Runtime::Kubectl, "profile" | "profile-output" | "vmodule" | "log-flush-frequency") => {
            (Slot::Ignored, true)
        }
        // Identity and credential selectors decide WHO the client
        // authenticates as, and therefore which cluster/daemon the same name
        // resolves against. Consuming them silently would turn
        // `kubectl --user prod-admin exec api-0` into a plain
        // `kubectl exec api-0` run as the DEFAULT kubeconfig user, and would
        // strip `docker --tlscacert ... -H tcp://host:2376 exec web` of the TLS
        // material the endpoint needs. None of them is re-emittable (a secret
        // must never be echoed into a command line, and the rest have no
        // single-flag equivalent that resolves the same way), so they suppress
        // the Reconnect entry, as `--token` does.
        //
        // kubectl's `--user` selects the kubeconfig user before or after
        // `exec`; Docker and Podman use it for the container uid after `exec`.
        (
            _,
            "user"
            | "username"
            | "as"
            | "as-group"
            | "certificate-authority"
            | "client-certificate"
            | "client-key"
            | "tlscacert"
            | "tlscert"
            | "tlskey"
            | "identity",
        ) => (Slot::Unreproducible, true),
        // A flag whose very NAME says endpoint, on a runtime whose own arm
        // above did not claim it. There is no mapping to re-emit and no reason
        // to believe the default is the same place, so fail closed instead of
        // consuming it and reconnecting to the local daemon.
        (
            _,
            "host" | "context" | "config" | "namespace" | "connection" | "url" | "server"
            | "kubeconfig" | "cluster",
        ) => (Slot::Unreproducible, true),
        // Recognized only so their values are consumed instead of being
        // mistaken for the subcommand. None of them moves the endpoint.
        (
            _,
            "log-level" | "request-timeout" | "cache-dir" | "root" | "runroot" | "storage-driver"
            | "storage-opt" | "tmpdir" | "runtime" | "l",
        ) => (Slot::Ignored, true),
        _ => return None,
    })
}

/// Options after the `exec` / `attach` subcommand. Same contract as
/// [`container_global_option`].
fn container_exec_option(
    runtime: ContainerRuntime,
    name: &str,
) -> Option<(ContainerOptionSlot, bool)> {
    use ContainerOptionSlot as Slot;
    use ContainerRuntime as Runtime;
    if runtime == Runtime::Kubectl
        && let Some(option) = container_global_option(runtime, name)
    {
        return Some(option);
    }
    Some(match (runtime, name) {
        // `lxc-attach -n NAME` / `--name NAME` IS the container.
        (Runtime::Lxc, "name" | "n") => (Slot::Name, true),
        // A different container root holds a different set of containers.
        (Runtime::Lxc, "lxcpath" | "P") => (Slot::Config, true),
        // `-e` is `--elevated-privileges` here, a boolean — unlike the `-e`
        // that sets an environment variable for docker/podman.
        (Runtime::Lxc, "e") => (Slot::Ignored, false),
        // lxc-attach's remaining value-taking options: `-u`/`--uid`,
        // `-g`/`--gid` and `--pty-log` (short `-L`, in the shared list below)
        // are its own, and `-o`/`--logfile` + `-l`/`--logpriority` come from
        // the option set every lxc-* tool shares. A name missing here is read
        // as a boolean, which leaves its VALUE looking like a positional, so
        // `lxc-attach --uid 1000 -n web` would report the container as `1000`
        // and offer to re-attach to it.
        (
            Runtime::Lxc,
            "uid" | "gid" | "u" | "g" | "pty-log" | "logfile" | "o" | "logpriority" | "l",
        ) => (Slot::Ignored, true),
        // `kubectl exec -f pod.yaml -- sh` takes the pod from a manifest this
        // detector cannot open, and `podman exec --latest`/`-l` takes it from
        // "whichever container ran last". Neither leaves a name in the argv,
        // and both make every following positional part of the COMMAND.
        (Runtime::Kubectl, "filename" | "f") => (Slot::ImplicitName, true),
        (Runtime::Podman, "latest" | "l") => (Slot::ImplicitName, false),
        // A pod is not one shell: `-c`/`--container` picks which of its
        // containers the session entered.
        (Runtime::Kubectl, "container" | "c") => (Slot::PodContainer, true),
        (Runtime::Docker | Runtime::Podman, "user" | "u") => (Slot::Ignored, true),
        // Value-taking options that name something INSIDE the container — a
        // uid, an env file, a working directory. Consumed, never captured. A
        // missing entry here would make `docker exec --env-file vars web`
        // report `vars` as the container.
        (
            _,
            "env"
            | "env-file"
            | "workdir"
            | "detach-keys"
            | "cidfile"
            | "name"
            | "context"
            | "kubeconfig"
            | "namespace"
            | "filename"
            | "pod-running-timeout"
            | "preserve-fds"
            | "preserve-fd"
            | "arch"
            | "namespaces"
            | "set-var"
            | "keep-var"
            | "rcfile"
            | "logfile"
            | "logpriority"
            | "e"
            | "w"
            | "c"
            | "n"
            | "f"
            | "a"
            | "s"
            | "v"
            | "l"
            | "L",
        ) => (Slot::Ignored, true),
        _ => return None,
    })
}

/// Store one recognized option's value in the slot it belongs to, validating
/// it against the charset that slot can safely re-emit.
fn apply_container_option(slot: ContainerOptionSlot, value: &str, parse: &mut ContainerParse) {
    let options = &mut parse.options;
    let unreproducible = &mut options.unreproducible;
    match slot {
        ContainerOptionSlot::Context => capture_option(
            &mut options.context,
            unreproducible,
            value,
            field_is_safe(value, CONTAINER_EXTRA),
        ),
        ContainerOptionSlot::Endpoint => capture_option(
            &mut options.endpoint,
            unreproducible,
            value,
            field_is_safe(value, CONTAINER_ENDPOINT_EXTRA),
        ),
        ContainerOptionSlot::Namespace => capture_option(
            &mut options.namespace,
            unreproducible,
            value,
            field_is_safe(value, CONTAINER_EXTRA),
        ),
        ContainerOptionSlot::Config => capture_option(
            &mut options.config,
            unreproducible,
            value,
            field_is_safe(value, FILE_PATH_EXTRA),
        ),
        ContainerOptionSlot::PodContainer => capture_option(
            &mut options.pod_container,
            unreproducible,
            value,
            field_is_safe(value, CONTAINER_EXTRA),
        ),
        // Validated with the container name itself once parsing finishes.
        ContainerOptionSlot::Name => parse.container = Some(value.to_string()),
        // The value is the manifest that holds the name (`-f pod.yaml`), not
        // the name: consumed, and recorded as "no name in this argv".
        ContainerOptionSlot::ImplicitName => parse.implicit_name = true,
        ContainerOptionSlot::Unreproducible => *unreproducible = true,
        ContainerOptionSlot::Ignored => {}
    }
}

/// Apply one recognized option that carries NO value. Most are inert, but two
/// slots mean something on their own: an endpoint switch with nothing to
/// re-emit (`podman --remote`/`-r`) and an implicit container name (`podman
/// exec --latest`/`-l`).
fn apply_boolean_container_option(slot: ContainerOptionSlot, parse: &mut ContainerParse) {
    match slot {
        ContainerOptionSlot::Unreproducible => parse.options.unreproducible = true,
        ContainerOptionSlot::ImplicitName => parse.implicit_name = true,
        _ => {}
    }
}

/// Apply one `--name` / `--name=value` token, returning how many argv tokens
/// it consumed.
fn apply_long_option(
    flag: &str,
    next: Option<&str>,
    lookup: impl Fn(&str) -> Option<(ContainerOptionSlot, bool)>,
    parse: &mut ContainerParse,
) -> usize {
    let (name, joined) = match flag.split_once('=') {
        Some((name, value)) => (name, Some(value)),
        None => (flag, None),
    };
    // An unrecognized long flag is assumed boolean — most exec flags are
    // (`--privileged`, `--tty`), and consuming a value would swallow the
    // container name.
    let (slot, takes_value) = lookup(name).unwrap_or((ContainerOptionSlot::Ignored, false));
    let (value, consumed) = match (joined, takes_value) {
        (Some(value), _) => (Some(value), 1),
        (None, true) => match next {
            Some(value) => (Some(value), 2),
            None => (None, 1),
        },
        (None, false) => (None, 1),
    };
    match value {
        Some(value) => apply_container_option(slot, value, parse),
        // The boolean form of an endpoint-selecting flag (`podman --remote`)
        // or of an implicit name (`podman exec --latest`).
        None => apply_boolean_container_option(slot, parse),
    }
    consumed
}

/// Apply one `-abc`-style token, returning how many argv tokens it consumed.
fn apply_short_option(
    runtime: ContainerRuntime,
    bundle: &str,
    next: Option<&str>,
    lookup: impl Fn(&str) -> Option<(ContainerOptionSlot, bool)>,
    parse: &mut ContainerParse,
) -> usize {
    let mut probe = [0_u8; 4];
    let short = parse_short_bundle(bundle, next, |flag| {
        lookup(flag.encode_utf8(&mut probe)).is_some_and(|(_, takes_value)| takes_value)
    });
    let mut found = [0_u8; 4];
    // The letters BEFORE the value-taking one are not all inert. `podman -r`
    // and `podman exec -l` each say something about the endpoint with no value
    // attached.
    for flag in short.booleans.chars() {
        if let Some((slot, false)) = lookup(flag.encode_utf8(&mut found)) {
            apply_boolean_container_option(slot, parse);
        }
    }
    if let (Some(flag), Some(value)) = (short.flag, short.value)
        && let Some((slot, _)) = lookup(flag.encode_utf8(&mut found))
    {
        let value = if runtime != ContainerRuntime::Lxc && !short.consumed_next {
            value.strip_prefix('=').unwrap_or(value)
        } else {
            value
        };
        apply_container_option(slot, value, parse);
    }
    if short.consumed_next { 2 } else { 1 }
}

/// A reconnect client and its literal arguments, ready for direct spawning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionCommand {
    pub program: String,
    /// Unix `argv[0]`, when it differs from the executable path.
    pub argv0: Option<String>,
    pub args: Vec<String>,
    pub environment: ConnectionEnvironment,
}

/// Build the command behind the Reconnect menu item.
///
/// Endpoint-selecting options are retained because dropping one can target a
/// different service. Unreproducible sessions return `None`. Every dynamic
/// field is control-free. The caller spawns the program directly with these
/// arguments; no shell parses them.
pub fn clone_session_command(ctx: &RemoteContext) -> Option<SessionCommand> {
    match ctx {
        RemoteContext::Ssh {
            host,
            user,
            options,
        } => {
            if options.unreproducible
                || host.is_empty()
                || host.starts_with('-')
                || has_control_char(host)
            {
                return None;
            }
            if options
                .identity
                .as_deref()
                .is_some_and(|path| !connection_path_is_absolute(path))
                || options
                    .config
                    .as_deref()
                    .is_some_and(|path| path != "none" && !connection_path_is_absolute(path))
            {
                return None;
            }
            let (program, argv0) = session_client_program(
                options.executable.as_deref(),
                options.invocation.as_deref(),
                "ssh",
            )?;
            let mut cmd = SessionCommand {
                program,
                argv0,
                args: Vec::new(),
                environment: ConnectionEnvironment::default(),
            };
            // Fixed order (config, identity, jump, port) so the emitted line is
            // deterministic regardless of how the user happened to type it.
            for (flag, value) in [
                ("-F", &options.config),
                ("-i", &options.identity),
                ("-J", &options.jump),
                ("-p", &options.port),
            ] {
                if let Some(value) = value {
                    push_session_option(&mut cmd, flag, value)?;
                }
            }
            let destination = if let Some(u) = user {
                if u.is_empty() || u.starts_with('-') || has_control_char(u) {
                    return None;
                }
                format!("{u}@{host}")
            } else {
                host.clone()
            };
            cmd.args.push(destination);
            Some(cmd)
        }
        RemoteContext::Container {
            runtime,
            container,
            options,
        } => {
            if options.unreproducible
                || options.environment_unavailable
                || options
                    .config
                    .as_deref()
                    .is_some_and(|path| !connection_path_is_absolute(path))
                || container.is_empty()
                || container.starts_with('-')
                || has_control_char(container)
            {
                return None;
            }
            let program = match runtime {
                ContainerRuntime::Docker => "docker",
                ContainerRuntime::Podman => "podman",
                ContainerRuntime::Kubectl => "kubectl",
                ContainerRuntime::Lxc => "lxc-attach",
            };
            let (program, argv0) = session_client_program(
                options.executable.as_deref(),
                options.invocation.as_deref(),
                program,
            )?;
            let mut cmd = SessionCommand {
                program,
                argv0,
                args: Vec::new(),
                environment: options.environment.clone(),
            };
            // Each runtime spells the same concept differently, so re-emit the
            // flag this runtime understands rather than the one that was typed.
            let globals: &[(&str, &Option<String>)] = match runtime {
                ContainerRuntime::Docker => &[
                    ("--config", &options.config),
                    ("--context", &options.context),
                    ("--host", &options.endpoint),
                ],
                ContainerRuntime::Podman => &[
                    ("--connection", &options.context),
                    ("--url", &options.endpoint),
                ],
                ContainerRuntime::Kubectl => &[
                    ("--kubeconfig", &options.config),
                    ("--context", &options.context),
                    ("--server", &options.endpoint),
                    ("--namespace", &options.namespace),
                ],
                ContainerRuntime::Lxc => &[("--lxcpath", &options.config)],
            };
            for (flag, value) in globals {
                if let Some(value) = value {
                    push_session_option(&mut cmd, flag, value)?;
                }
            }
            match runtime {
                ContainerRuntime::Docker | ContainerRuntime::Podman => {
                    cmd.args
                        .extend(["exec", "-it", container, "/bin/sh"].map(String::from));
                }
                ContainerRuntime::Kubectl => {
                    cmd.args
                        .extend(["exec", "-it", container].map(String::from));
                    if let Some(value) = &options.pod_container {
                        push_session_option(&mut cmd, "-c", value)?;
                    }
                    cmd.args.extend(["--", "/bin/sh"].map(String::from));
                }
                ContainerRuntime::Lxc => cmd.args.extend(["-n", container].map(String::from)),
            }
            Some(cmd)
        }
    }
}

fn connection_path_is_absolute(path: &str) -> bool {
    connection_path_is_absolute_on(path, cfg!(windows))
}

/// Whether `path` names the same file wherever the reconnect shell starts.
/// On Windows a leading `/` or single `\` is relative to the current drive, so only
/// a drive letter with a separator, or a UNC path, qualifies there.
fn connection_path_is_absolute_on(path: &str, windows: bool) -> bool {
    if !windows {
        return path.starts_with('/');
    }
    let bytes = path.as_bytes();
    path.starts_with(r"\\")
        || path.starts_with("//")
        || (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'/' | b'\\'))
}

fn absolute_client_executable(program: &str) -> Option<String> {
    connection_path_is_absolute(program).then(|| program.to_owned())
}

fn session_client_program(
    executable: Option<&str>,
    invocation: Option<&str>,
    fallback: &str,
) -> Option<(String, Option<String>)> {
    let Some(invocation) = invocation else {
        return Some((session_executable(executable, fallback)?, None));
    };
    if invocation.len() > 4096 || has_control_char(invocation) {
        return None;
    }
    if let Some(path) = executable {
        let path = session_executable(Some(path), fallback)?;
        // Linux appends this marker after unlink. Resolve the replacement at
        // the original absolute path while preserving the client argv[0].
        let path = if std::path::Path::new(&path).is_file() {
            path
        } else {
            path.strip_suffix(" (deleted)").unwrap_or(&path).to_owned()
        };
        if std::path::Path::new(&path).is_file() {
            #[cfg(unix)]
            return Some((
                path.clone(),
                (path != invocation).then(|| invocation.to_owned()),
            ));
            #[cfg(not(unix))]
            if argv0_basename(&path) == argv0_basename(invocation) {
                return Some((path, None));
            }
        }
    }
    // A relative invocation is safe as argv[0] above, but cannot be resolved
    // as a fallback program without the original shell's cwd.
    let bare_client =
        !invocation.contains(['/', '\\']) && argv0_basename(invocation) == argv0_basename(fallback);
    (connection_path_is_absolute(invocation) || bare_client).then(|| (invocation.to_owned(), None))
}

fn session_executable(executable: Option<&str>, fallback: &str) -> Option<String> {
    match executable {
        Some(path)
            if path.len() <= 4096
                && !has_control_char(path)
                && connection_path_is_absolute(path) =>
        {
            Some(path.to_owned())
        }
        Some(_) => None,
        None => Some(fallback.to_owned()),
    }
}

fn push_session_option(cmd: &mut SessionCommand, flag: &str, value: &str) -> Option<()> {
    if has_control_char(value) {
        return None;
    }
    cmd.args.extend([flag, value].map(String::from));
    Some(())
}

/// Format a `RemoteContext` as a one-line title string
/// for use in the pane-title surface (Terminator's pattern).
///
///   - `Ssh { user: None, host: "box" }`             → `"ssh box"`
///   - `Ssh { user: Some("me"), host: "box" }`       → `"ssh me@box"`
///   - `Container { runtime: Docker, container: c }` → `"docker: c"`
///   - `Container { runtime: Kubectl, container: c }` → `"kubectl: c"`
///
/// Pure and unit-testable without disk.
pub fn format_remote_title(ctx: &RemoteContext) -> String {
    match ctx {
        RemoteContext::Ssh { host, user, .. } => match user {
            Some(u) => format!("ssh {u}@{host}"),
            None => format!("ssh {host}"),
        },
        RemoteContext::Container {
            runtime, container, ..
        } => format!("{}: {container}", runtime.name()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_paths_are_absolute_only_where_every_shell_agrees() {
        assert!(connection_path_is_absolute_on(
            "/home/me/.ssh/config",
            false
        ));
        assert!(!connection_path_is_absolute_on("ssh.conf", false));
        assert!(connection_path_is_absolute_on(
            "C:\\Users\\me\\.ssh\\config",
            true
        ));
        assert!(connection_path_is_absolute_on(
            "C:/Users/me/.ssh/config",
            true
        ));
        assert!(connection_path_is_absolute_on(
            "\\\\server\\share\\key",
            true
        ));
        assert!(
            !connection_path_is_absolute_on("/ssh.conf", true),
            "a leading slash is relative to the current drive on Windows"
        );
        assert!(!connection_path_is_absolute_on("\\ssh.conf", true));
        assert!(!connection_path_is_absolute_on("C:relative-key", true));
    }

    /// The `Ssh` context a plain `ssh [user@]host` argv must produce: host,
    /// login user, and NO connection options. Comparing against this asserts
    /// both halves — a stray `-p`/`-J`/`-i` capture or an `unreproducible`
    /// verdict fails the equality just as a wrong host would. Shapes that do
    /// carry options spell out `SshOptions` explicitly.
    fn ssh_ctx(host: &str, user: Option<&str>) -> RemoteContext {
        RemoteContext::Ssh {
            host: host.to_string(),
            user: user.map(str::to_string),
            options: SshOptions::default(),
        }
    }

    /// [`ssh_ctx`] as the Unix process scanners report it: they also record
    /// the client's `argv[0]`, here plain `ssh`.
    #[cfg(target_os = "linux")]
    fn scanned_ssh_ctx(host: &str, user: Option<&str>) -> RemoteContext {
        let mut ctx = ssh_ctx(host, user);
        if let RemoteContext::Ssh { options, .. } = &mut ctx {
            options.invocation = Some("ssh".into());
        }
        ctx
    }

    /// The `Container` context an `exec` against the client's default daemon
    /// must produce — no context / endpoint / namespace captured. Same
    /// two-sided assertion as [`ssh_ctx`].
    fn container_ctx(runtime: ContainerRuntime, container: &str) -> RemoteContext {
        RemoteContext::Container {
            runtime,
            container: container.to_string(),
            options: ContainerOptions::default(),
        }
    }

    #[test]
    fn proc_parsers_are_bounded_to_valid_pids_and_preserve_lossy_argv() {
        assert_eq!(
            parse_proc_children(b"12 34\ninvalid 4294967296 56").collect::<Vec<_>>(),
            [12, 34, 56]
        );
        let parsed = parse_proc_argv(b"ssh\0alice@host\0bad-\xff\0\0");
        assert_eq!(parsed.argv, ["ssh", "alice@host", "bad-\u{fffd}", ""]);
        assert!(parsed.complete);

        let exact_arg_count = [b'x', 0]
            .into_iter()
            .cycle()
            .take(MAX_PROC_ARGS_PER_PROCESS * 2)
            .collect::<Vec<_>>();
        let parsed = parse_proc_argv(&exact_arg_count);
        assert_eq!(parsed.argv.len(), MAX_PROC_ARGS_PER_PROCESS);
        assert!(parsed.complete, "an exact count-boundary EOF is complete");

        let one_extra_arg = [b'x', 0]
            .into_iter()
            .cycle()
            .take((MAX_PROC_ARGS_PER_PROCESS + 1) * 2)
            .collect::<Vec<_>>();
        let parsed = parse_proc_argv(&one_extra_arg);
        assert_eq!(parsed.argv.len(), MAX_PROC_ARGS_PER_PROCESS);
        assert!(!parsed.complete, "a dropped argument must mark truncation");

        let exact_decoded = vec![b'x'; MAX_PROC_ARG_DECODED_BYTES];
        let parsed = parse_proc_argv(&exact_decoded);
        assert_eq!(parsed.argv.len(), 1);
        assert!(parsed.complete, "an exact byte-boundary EOF is complete");
        let oversized_decoded = vec![b'x'; MAX_PROC_ARG_DECODED_BYTES + 1];
        let parsed = parse_proc_argv(&oversized_decoded);
        assert!(parsed.argv.is_empty());
        assert!(!parsed.complete);
    }

    #[test]
    fn proc_argv_limit_reports_a_destination_in_argument_257_as_truncated() {
        let mut cmdline = b"ssh\0".to_vec();
        for _ in 0..255 {
            cmdline.extend_from_slice(b"-n\0");
        }
        cmdline.extend_from_slice(b"host.example\0");

        let parsed = parse_proc_argv(&cmdline);
        assert_eq!(parsed.argv.len(), MAX_PROC_ARGS_PER_PROCESS);
        assert!(!parsed.complete);
        assert!(!parsed.argv.iter().any(|arg| arg == "host.example"));
    }

    #[test]
    fn proc_argv_preserves_empty_option_values_and_destination() {
        let parsed = parse_proc_argv(b"docker\0exec\0-it\0--detach-keys\0\0web\0sh\0");
        assert!(parsed.complete);
        assert_eq!(
            parsed.argv,
            ["docker", "exec", "-it", "--detach-keys", "", "web", "sh"]
        );
        let ctx = detect_container(&parsed.argv).expect("docker exec session");
        assert_eq!(ctx, container_ctx(ContainerRuntime::Docker, "web"));
        assert_eq!(
            clone_session_command(&ctx),
            Some(session_command(&[
                "docker", "exec", "-it", "web", "/bin/sh"
            ]))
        );
        assert!(parse_proc_argv(b"").argv.is_empty());
        assert_eq!(parse_proc_argv(b"\0").argv, [""]);
        assert_eq!(
            parse_proc_argv(b"\0first\0\0last\0\0").argv,
            ["", "first", "", "last", ""]
        );
    }

    #[test]
    fn proc_argv_counts_empty_arguments_toward_the_cap() {
        let parsed = parse_proc_argv(&vec![0; MAX_PROC_ARGS_PER_PROCESS]);
        assert_eq!(parsed.argv.len(), MAX_PROC_ARGS_PER_PROCESS);
        assert!(parsed.complete);

        let parsed = parse_proc_argv(&vec![0; MAX_PROC_ARGS_PER_PROCESS + 1]);
        assert_eq!(parsed.argv.len(), MAX_PROC_ARGS_PER_PROCESS);
        assert!(!parsed.complete);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_proc_scanner_reports_a_walk_that_ran_out_of_time() {
        let root = kettle_test_support::private_tempdir("kettle-proc-budget-");
        let dir = root.path().join("10");
        std::fs::create_dir_all(dir.join("task").join("10")).unwrap();
        std::fs::write(dir.join("cmdline"), b"bash\0").unwrap();
        std::fs::write(dir.join("task").join("10").join("children"), b"").unwrap();

        let mut tree = LinuxProcessTree::default();
        assert!(!tree.refresh_from_within(root.path(), &[10], std::time::Duration::ZERO));
        assert!(tree.timed_out, "a walk with no time left says it ran out");
        assert!(tree.refresh_from_within(root.path(), &[10], std::time::Duration::from_secs(60)));
        assert!(!tree.timed_out);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_proc_scanner_walks_only_requested_descendants() {
        use std::os::unix::fs::symlink;

        let root = std::env::temp_dir().join(format!(
            "kettle-proc-tree-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let make_process = |pid: u32, argv: &[u8], children: &[u8]| {
            let dir = root.join(pid.to_string());
            std::fs::create_dir_all(dir.join("task").join(pid.to_string())).unwrap();
            std::fs::write(dir.join("cmdline"), argv).unwrap();
            std::fs::write(
                dir.join("task").join(pid.to_string()).join("children"),
                children,
            )
            .unwrap();
            symlink("/tmp", dir.join("cwd")).unwrap();
        };
        make_process(10, b"bash\0", b"20\n");
        make_process(20, b"ssh\0alice@box.example\0", b"");
        make_process(99, b"docker\0exec\0unrelated\0sh\0", b"");

        let mut tree = LinuxProcessTree::default();
        assert!(tree.refresh_from(&root, &[10]));
        let index = build_children_index(&tree);
        assert_eq!(tree.all_pids().len(), 2);
        assert!(!tree.all_pids().contains(&99));
        assert_eq!(tree.parent_of(20), Some(10));
        assert_eq!(tree.cwd_of(20).as_deref(), Some("/tmp"));
        std::fs::remove_file(root.join("20").join("cwd")).unwrap();
        symlink("/var", root.join("20").join("cwd")).unwrap();
        assert_eq!(
            tree.cwd_of(20).as_deref(),
            Some("/var"),
            "cwd is read only for the chosen foreground pid and stays live between refreshes"
        );
        assert_eq!(
            detect_root_in_index(10, &tree, &index),
            Some(scanned_ssh_ctx("box.example", Some("alice")))
        );

        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_proc_scanner_rejects_an_argv_truncated_before_the_ssh_destination() {
        let root = std::env::temp_dir().join(format!(
            "kettle-proc-tree-argv-truncation-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let process_dir = root.join("10");
        std::fs::create_dir_all(process_dir.join("task/10")).unwrap();
        let mut cmdline = b"ssh\0".to_vec();
        for _ in 0..255 {
            cmdline.extend_from_slice(b"-n\0");
        }
        cmdline.extend_from_slice(b"host.example\0");
        std::fs::write(process_dir.join("cmdline"), cmdline).unwrap();
        std::fs::write(process_dir.join("task/10/children"), b"").unwrap();

        let mut tree = LinuxProcessTree::default();
        assert!(
            tree.refresh_from(&root, &[10]),
            "a long argv under one pane must not hold back the whole scan"
        );
        assert!(
            tree.partial_roots.contains(&10),
            "argv parser truncation must keep this pane from publishing"
        );
        assert!(detect_in_tree(10, &mut tree).is_none());

        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_proc_scanner_isolates_a_long_argv_to_its_own_pane() {
        let root = std::env::temp_dir().join(format!(
            "kettle-proc-tree-partial-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        for (pid, argc) in [(10, 300), (20, 2)] {
            let dir = root.join(pid.to_string());
            std::fs::create_dir_all(dir.join(format!("task/{pid}"))).unwrap();
            let mut cmdline = Vec::new();
            for i in 0..argc {
                cmdline.extend_from_slice(format!("a{i}\0").as_bytes());
            }
            std::fs::write(dir.join("cmdline"), cmdline).unwrap();
            std::fs::write(dir.join(format!("task/{pid}/children")), b"").unwrap();
        }

        let mut tree = LinuxProcessTree::default();
        assert!(tree.refresh_from(&root, &[10, 20]));
        assert!(tree.partial_roots.contains(&10));
        assert!(!tree.partial_roots.contains(&20));
        assert_eq!(tree.argv_of(20), Some(vec!["a0".into(), "a1".into()]));

        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_proc_scanner_follows_children_owned_by_non_leader_tasks() {
        let root = std::env::temp_dir().join(format!(
            "kettle-proc-tree-thread-child-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let root_dir = root.join("10");
        std::fs::create_dir_all(root_dir.join("task/10")).unwrap();
        std::fs::create_dir_all(root_dir.join("task/11")).unwrap();
        std::fs::write(root_dir.join("cmdline"), b"bash\0").unwrap();
        std::fs::write(root_dir.join("task/10/children"), b"").unwrap();
        std::fs::write(root_dir.join("task/11/children"), b"20\n").unwrap();
        let child_dir = root.join("20");
        std::fs::create_dir_all(child_dir.join("task/20")).unwrap();
        std::fs::write(child_dir.join("cmdline"), b"ssh\0threaded.example\0").unwrap();
        std::fs::write(child_dir.join("task/20/children"), b"").unwrap();

        let mut tree = LinuxProcessTree::default();
        assert!(tree.refresh_from(&root, &[10]));
        let index = build_children_index(&tree);
        assert_eq!(tree.parent_of(20), Some(10));
        assert_eq!(
            detect_root_in_index(10, &tree, &index),
            Some(scanned_ssh_ctx("threaded.example", None))
        );

        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_proc_scanner_charges_oversized_files_to_the_aggregate_budget() {
        let root = std::env::temp_dir().join(format!(
            "kettle-proc-tree-oversize-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let scan_root = 10_u32;
        let root_dir = root.join(scan_root.to_string());
        std::fs::create_dir_all(root_dir.join("task").join(scan_root.to_string())).unwrap();
        let children = (20_u32..40)
            .map(|pid| pid.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(root_dir.join("cmdline"), b"bash\0").unwrap();
        std::fs::write(
            root_dir
                .join("task")
                .join(scan_root.to_string())
                .join("children"),
            children,
        )
        .unwrap();
        let oversized = vec![b'x'; MAX_PROC_FILE_BYTES as usize + 1];
        for pid in 20_u32..40 {
            let process_dir = root.join(pid.to_string());
            std::fs::create_dir_all(process_dir.join("task").join(pid.to_string())).unwrap();
            std::fs::write(process_dir.join("cmdline"), &oversized).unwrap();
            std::fs::write(
                process_dir
                    .join("task")
                    .join(pid.to_string())
                    .join("children"),
                b"",
            )
            .unwrap();
        }

        let mut tree = LinuxProcessTree::default();
        assert!(!tree.refresh_from(&root, &[scan_root]));
        assert_eq!(tree.bytes_read, MAX_PROC_TREE_TOTAL_BYTES);
        assert!(
            tree.task_files_read <= MAX_PROC_TASK_FILE_READS,
            "task-file reads must retain their independent operation bound"
        );
        assert!(
            (20_u32..40).all(|pid| tree.argv_of(pid).is_none()),
            "oversized argv must never be parsed or retained"
        );

        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_proc_file_limit_does_not_hide_aggregate_exhaustion() {
        let root = kettle_test_support::private_tempdir("kettle-proc-read-boundary-");
        let path = root.path().join("cmdline");
        std::fs::write(&path, vec![b'x'; MAX_PROC_FILE_BYTES as usize + 1]).unwrap();
        let mut bytes = 0;
        assert!(matches!(
            read_proc_file_charged(&path, &mut bytes),
            ProcFileRead::Truncated,
        ));
        assert_eq!(bytes, MAX_PROC_FILE_BYTES);
        bytes = MAX_PROC_TREE_TOTAL_BYTES - MAX_PROC_FILE_BYTES;
        assert!(matches!(
            read_proc_file_charged(&path, &mut bytes),
            ProcFileRead::Incomplete,
        ));
        assert_eq!(bytes, MAX_PROC_TREE_TOTAL_BYTES);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_oversized_argv_holds_back_only_its_own_root() {
        for child in [false, true] {
            let root = kettle_test_support::private_tempdir("kettle-proc-argv-isolation-");
            let make_process = |pid: u32, argv: &[u8], children: &[u8]| {
                let dir = root.path().join(pid.to_string());
                std::fs::create_dir_all(dir.join("task").join(pid.to_string())).unwrap();
                std::fs::write(dir.join("cmdline"), argv).unwrap();
                std::fs::write(
                    dir.join("task").join(pid.to_string()).join("children"),
                    children,
                )
                .unwrap();
            };
            let oversized = vec![b'x'; MAX_PROC_FILE_BYTES as usize + 1];
            if child {
                make_process(10, b"bash\0", b"11");
                make_process(11, &oversized, b"");
            } else {
                make_process(10, &oversized, b"");
            }
            make_process(20, b"ssh\0healthy.example\0", b"");

            let mut tree = LinuxProcessTree::default();
            assert!(tree.refresh_from(root.path(), &[10, 20]));
            assert!(tree.partial_roots.contains(&10));
            assert!(!tree.partial_roots.contains(&20));
            assert_eq!(
                detect_in_tree(20, &mut tree),
                Some(scanned_ssh_ctx("healthy.example", None)),
            );
            assert!(tree.bytes_read < MAX_PROC_TREE_TOTAL_BYTES);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_oversized_child_lists_still_prevent_publishing() {
        for oversized_children in [false, true] {
            let root = std::env::temp_dir().join(format!(
                "kettle-proc-single-oversize-{}-{}-{}",
                std::process::id(),
                oversized_children,
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            let process_dir = root.join("10");
            std::fs::create_dir_all(process_dir.join("task/10")).unwrap();
            let oversized = vec![b'x'; MAX_PROC_FILE_BYTES as usize + 1];
            std::fs::write(
                process_dir.join("cmdline"),
                if oversized_children {
                    b"bash\0".as_slice()
                } else {
                    &oversized
                },
            )
            .unwrap();
            std::fs::write(
                process_dir.join("task/10/children"),
                if oversized_children {
                    &oversized
                } else {
                    b"".as_slice()
                },
            )
            .unwrap();

            let mut tree = LinuxProcessTree::default();
            assert_eq!(tree.refresh_from(&root, &[10]), !oversized_children);
            assert_eq!(tree.partial_roots.contains(&10), !oversized_children);

            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_proc_scanner_does_not_publish_an_unreadable_task_topology() {
        let root = std::env::temp_dir().join(format!(
            "kettle-proc-bad-task-dir-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let process_dir = root.join("10");
        std::fs::create_dir_all(&process_dir).unwrap();
        std::fs::write(process_dir.join("cmdline"), b"bash\0").unwrap();
        std::fs::write(process_dir.join("task"), b"not a directory").unwrap();

        let mut tree = LinuxProcessTree::default();
        assert!(!tree.refresh_from(&root, &[10]));

        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_proc_scanner_treats_permission_denied_child_as_unavailable() {
        use std::os::unix::fs::PermissionsExt;

        let root = std::env::temp_dir().join(format!(
            "kettle-proc-eacces-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        // Pane 10 runs a normal ssh session; pane 20 has an unreadable child 21.
        let p10_task = root.join("10/task/10");
        let p11 = root.join("11");
        let p20_task = root.join("20/task/20");
        let p21_task = root.join("21/task/21");
        std::fs::create_dir_all(&p10_task).unwrap();
        std::fs::create_dir_all(&p11).unwrap();
        std::fs::create_dir_all(&p20_task).unwrap();
        std::fs::create_dir_all(&p21_task).unwrap();
        std::fs::write(root.join("10/cmdline"), b"bash\0").unwrap();
        std::fs::write(p10_task.join("children"), b"11\n").unwrap();
        std::fs::write(p11.join("cmdline"), b"ssh\0prod\0").unwrap();
        std::fs::write(root.join("20/cmdline"), b"bash\0").unwrap();
        std::fs::write(p20_task.join("children"), b"21\n").unwrap();
        std::fs::write(root.join("21/cmdline"), b"sudo\0").unwrap();
        let locked_children = p21_task.join("children");
        std::fs::write(&locked_children, b"").unwrap();
        std::fs::set_permissions(&locked_children, std::fs::Permissions::from_mode(0o000)).unwrap();

        // Root / CAP_DAC_OVERRIDE bypasses 0o000 permissions; skip if still readable.
        if std::fs::File::open(&locked_children).is_ok() {
            let _ =
                std::fs::set_permissions(&locked_children, std::fs::Permissions::from_mode(0o600));
            let _ = std::fs::remove_dir_all(&root);
            return;
        }

        let mut tree = LinuxProcessTree::default();
        let complete = tree.refresh_from(&root, &[10, 20]);
        std::fs::set_permissions(&locked_children, std::fs::Permissions::from_mode(0o600)).unwrap();
        let p11_argv = tree.entries.get(&11).and_then(|e| e.argv.clone());
        std::fs::remove_dir_all(&root).unwrap();

        assert!(complete, "unreadable child must not fail sibling panes");
        assert_eq!(p11_argv, Some(vec!["ssh".to_string(), "prod".to_string()]));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_proc_task_reads_stop_at_the_operation_budget_even_for_empty_files() {
        let root = std::env::temp_dir().join(format!(
            "kettle-proc-task-budget-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let mut total_bytes = 0_u64;
        let mut task_files_read = 0_usize;
        let mut scheduled = std::collections::HashSet::new();
        let mut queue = std::collections::VecDeque::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);

        for task_pid in 1..=MAX_PROC_TASK_FILE_READS as u32 {
            let (_, within_limits) = read_proc_task_children(
                &root,
                task_pid,
                1,
                &mut total_bytes,
                &mut task_files_read,
                &mut scheduled,
                &mut queue,
                deadline,
            );
            assert!(within_limits);
        }
        let (_, within_limits) = read_proc_task_children(
            &root,
            u32::MAX,
            1,
            &mut total_bytes,
            &mut task_files_read,
            &mut scheduled,
            &mut queue,
            deadline,
        );
        assert!(!within_limits);
        assert_eq!(task_files_read, MAX_PROC_TASK_FILE_READS);
        assert_eq!(total_bytes, 0);

        std::fs::remove_dir_all(root).unwrap();
    }

    /// `refresh_from` must bound the total bytes read across the whole walk,
    /// not just a SINGLE file's size (`MAX_PROC_FILE_BYTES`), or a wide subtree
    /// of large-argv descendants could retain multiple GiB in `entries`. Build
    /// ~40 descendants, each with a near-1-MiB `cmdline` (over
    /// `MAX_PROC_TREE_TOTAL_BYTES` in aggregate, though each passes the
    /// per-file cap), and assert the walk stops accumulating argv bytes well
    /// before the naive `N * per-file-cap` total while still recording every
    /// descendant's parent (structure survives the budget; only the large
    /// payloads are dropped). Cwd stays available through its on-demand procfs
    /// read.
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_proc_scanner_caps_aggregate_argv_bytes_across_the_whole_walk() {
        use std::os::unix::fs::symlink;

        let root = std::env::temp_dir().join(format!(
            "kettle-proc-tree-budget-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        // Just under MAX_PROC_FILE_BYTES (1 MiB) so the per-file cap alone
        // would happily accept every one of these.
        const BLOB_LEN: usize = 1_048_000;
        const N: u32 = 40;
        let scan_root = 1000u32;
        let mut root_children = String::new();
        for pid in 1..=N {
            let dir = root.join(pid.to_string());
            std::fs::create_dir_all(dir.join("task").join(pid.to_string())).unwrap();
            let mut argv = vec![b'x'; BLOB_LEN];
            *argv.last_mut().unwrap() = 0; // NUL-terminate: one argv token.
            std::fs::write(dir.join("cmdline"), &argv).unwrap();
            std::fs::write(dir.join("task").join(pid.to_string()).join("children"), b"").unwrap();
            symlink("/tmp", dir.join("cwd")).unwrap();
            root_children.push_str(&pid.to_string());
            root_children.push('\n');
        }
        let root_dir = root.join(scan_root.to_string());
        std::fs::create_dir_all(root_dir.join("task").join(scan_root.to_string())).unwrap();
        std::fs::write(root_dir.join("cmdline"), b"bash\0").unwrap();
        std::fs::write(
            root_dir
                .join("task")
                .join(scan_root.to_string())
                .join("children"),
            root_children.as_bytes(),
        )
        .unwrap();
        symlink("/tmp", root_dir.join("cwd")).unwrap();

        let mut tree = LinuxProcessTree::default();
        // Exercise the byte ceiling independently of the production time budget.
        assert!(!tree.refresh_from_within(&root, &[scan_root], std::time::Duration::from_secs(5)));

        // Structure survives for every descendant regardless of the aggregate
        // budget, and cwd remains available through an on-demand read.
        for pid in 1..=N {
            assert_eq!(tree.parent_of(pid), Some(scan_root));
            assert_eq!(tree.cwd_of(pid).as_deref(), Some("/tmp"));
        }
        // But the total retained argv payload is capped well below the
        // naive N * BLOB_LEN worst case, and at least one descendant's argv
        // was skipped once the aggregate budget was spent.
        let total_argv_bytes: usize = (1..=N)
            .filter_map(|pid| tree.argv_of(pid))
            .map(|argv| argv.iter().map(|s| s.len()).sum::<usize>())
            .sum();
        assert!(
            total_argv_bytes < (N as usize) * BLOB_LEN,
            "aggregate byte budget did not cap total retained argv bytes: {total_argv_bytes}"
        );
        assert!(
            (1..=N).any(|pid| tree.argv_of(pid).is_none()),
            "expected at least one descendant's argv to be skipped past the aggregate budget"
        );

        std::fs::remove_dir_all(root).unwrap();
    }

    /// Drift guard. `format_remote_title` is the pure
    /// formatter behind the per-pane title update path.
    #[test]
    fn format_remote_title_covers_ssh_and_container_shapes() {
        // SSH without user.
        assert_eq!(
            format_remote_title(&ssh_ctx("box.example.com", None)),
            "ssh box.example.com"
        );
        // SSH with user.
        assert_eq!(
            format_remote_title(&ssh_ctx("box", Some("me"))),
            "ssh me@box"
        );
        // Container — Docker.
        assert_eq!(
            format_remote_title(&container_ctx(ContainerRuntime::Docker, "ubuntu-2204")),
            "docker: ubuntu-2204"
        );
        // Container — Podman.
        assert_eq!(
            format_remote_title(&container_ctx(ContainerRuntime::Podman, "fedora")),
            "podman: fedora"
        );
        // Container — kubectl.
        assert_eq!(
            format_remote_title(&container_ctx(ContainerRuntime::Kubectl, "my-pod-deadbeef")),
            "kubectl: my-pod-deadbeef"
        );
        // Container — LXC.
        assert_eq!(
            format_remote_title(&container_ctx(ContainerRuntime::Lxc, "alpine")),
            "lxc: alpine"
        );
    }

    /// Drift guard. `clone_session_command` is the pure
    /// formatter for the right-click "Reconnect to …" menu entry's
    /// dispatched command.
    #[test]
    fn clone_session_command_for_all_shapes() {
        // Unsafe/control-character fields return None.
        // SSH without user.
        assert_eq!(
            clone_session_command(&ssh_ctx("box", None)),
            Some(session_command(&["ssh", "box"]))
        );
        // SSH with user.
        assert_eq!(
            clone_session_command(&ssh_ctx("box", Some("me"))),
            Some(session_command(&["ssh", "me@box"]))
        );
        // Docker.
        assert_eq!(
            clone_session_command(&container_ctx(ContainerRuntime::Docker, "ubuntu")),
            Some(session_command(&[
                "docker", "exec", "-it", "ubuntu", "/bin/sh"
            ]))
        );
        // Podman.
        assert_eq!(
            clone_session_command(&container_ctx(ContainerRuntime::Podman, "fedora")),
            Some(session_command(&[
                "podman", "exec", "-it", "fedora", "/bin/sh"
            ]))
        );
        // Kubectl (note the `--` separator).
        assert_eq!(
            clone_session_command(&container_ctx(ContainerRuntime::Kubectl, "my-pod")),
            Some(session_command(&[
                "kubectl", "exec", "-it", "my-pod", "--", "/bin/sh"
            ]))
        );
        // LXC.
        assert_eq!(
            clone_session_command(&container_ctx(ContainerRuntime::Lxc, "alpine")),
            Some(session_command(&["lxc-attach", "-n", "alpine"]))
        );
    }

    /// Detection remains conservative; constructed values are passed literally.
    #[test]
    fn clone_session_command_neutralizes_shell_injection() {
        let argv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();

        // --- Layer 1: parse-time rejection ---------------------------------
        // A host carrying a `;`/`$()` shell metachar never becomes a context.
        assert_eq!(detect_ssh(&argv(&["ssh", "h; rm -rf ~"])), None);
        assert_eq!(detect_ssh(&argv(&["ssh", "$(reboot)@h"])), None);
        // A container named `$(reboot)` is likewise rejected at parse time.
        assert_eq!(
            detect_container(&argv(&["docker", "exec", "$(reboot)", "sh"])),
            None
        );
        assert_eq!(detect_container(&argv(&["lxc-attach", "-n", "a;b"])), None);
        // A NEWLINE in the token (worst case — would split into extra exec'd
        // lines) is rejected outright: it can never produce a RemoteContext.
        assert_eq!(detect_ssh(&argv(&["ssh", "h\nrm -rf ~"])), None);
        assert_eq!(
            detect_container(&argv(&["docker", "exec", "c\nreboot", "sh"])),
            None
        );

        // Build-time validation also rejects control characters.
        let cmd =
            clone_session_command(&ssh_ctx("h; rm -rf ~", None)).expect("no control char → Some");
        assert_eq!(cmd, session_command(&["ssh", "h; rm -rf ~"]));
        assert!(
            !cmd.args.iter().any(|arg| has_control_char(arg)),
            "arguments must be control-free: {cmd:?}"
        );

        let cmd = clone_session_command(&container_ctx(ContainerRuntime::Docker, "$(reboot)"))
            .expect("no control char → Some");
        assert_eq!(
            cmd,
            session_command(&["docker", "exec", "-it", "$(reboot)", "/bin/sh"])
        );
        assert!(
            !cmd.args.iter().any(|arg| has_control_char(arg)),
            "container token arguments must be control-free: {cmd:?}"
        );

        // An embedded single quote remains literal.
        let cmd = clone_session_command(&ssh_ctx("a'b", None)).unwrap();
        assert_eq!(cmd, session_command(&["ssh", "a'b"]));

        // A control char (newline) at build time → None (never a multi-line cmd).
        assert_eq!(clone_session_command(&ssh_ctx("h\nrm -rf ~", None)), None);
        assert_eq!(clone_session_command(&ssh_ctx("h", Some("u\nx"))), None);
        assert_eq!(
            clone_session_command(&container_ctx(ContainerRuntime::Kubectl, "p\nx")),
            None
        );
        // Whatever clone_session_command returns, it is always a single line.
        for ctx in [
            ssh_ctx("ok-host", Some("me")),
            container_ctx(ContainerRuntime::Podman, "ok_container"),
        ] {
            if let Some(cmd) = clone_session_command(&ctx) {
                assert!(cmd.args.iter().all(|arg| !arg.contains('\n')));
            }
        }
    }

    #[test]
    fn reconnect_preserves_absolute_client_executable() {
        let argv = |args: &[&str]| args.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let programs = if cfg!(windows) {
            [
                r"C:\custom\podman",
                r"C:\custom tools\docker",
                r"C:\custom\kubectl",
                r"C:\custom\lxc-attach",
            ]
        } else {
            [
                "/opt/homebrew/bin/podman",
                "/custom tools/docker",
                "/custom/kubectl",
                "/custom/lxc-attach",
            ]
        };
        for program in programs {
            let args = if program.ends_with("lxc-attach") {
                argv(&[program, "-n", "web"])
            } else {
                argv(&[program, "exec", "-it", "web", "sh"])
            };
            let context = detect_container(&args).unwrap();
            assert_eq!(clone_session_command(&context).unwrap().program, program);
        }
        let ssh = if cfg!(windows) {
            r"C:\custom\ssh"
        } else {
            "/custom/ssh"
        };
        for args in [
            argv(&[ssh, "box"]),
            argv(&["sshpass", "-p", "secret", ssh, "box"]),
        ] {
            let context = detect_ssh(&args).unwrap();
            assert_eq!(clone_session_command(&context).unwrap().program, ssh);
        }
    }

    #[test]
    fn reconnect_arguments_preserve_shell_metacharacters() {
        let value = "a'\" b % ^ $ !";
        let command = clone_session_command(&RemoteContext::Ssh {
            host: value.into(),
            user: Some(value.into()),
            options: SshOptions {
                jump: Some(value.into()),
                ..SshOptions::default()
            },
        })
        .unwrap();
        assert_eq!(command.program, "ssh");
        assert_eq!(command.args, ["-J", value, &format!("{value}@{value}")]);
        let config = if cfg!(windows) {
            format!("C:\\{value}")
        } else {
            format!("/{value}")
        };
        let command = clone_session_command(&RemoteContext::Container {
            runtime: ContainerRuntime::Kubectl,
            container: value.into(),
            options: ContainerOptions {
                config: Some(config.clone()),
                pod_container: Some(value.into()),
                ..ContainerOptions::default()
            },
        })
        .unwrap();
        assert_eq!(command.program, "kubectl");
        assert_eq!(
            command.args,
            [
                "--kubeconfig",
                &config,
                "exec",
                "-it",
                value,
                "-c",
                value,
                "--",
                "/bin/sh"
            ]
        );
    }

    fn session_command(argv: &[&str]) -> SessionCommand {
        SessionCommand {
            program: argv[0].into(),
            argv0: None,
            args: argv[1..].iter().map(|s| s.to_string()).collect(),
            environment: ConnectionEnvironment::default(),
        }
    }

    /// `ssh -l bob h` must reproduce the login user end to end. Both the remote
    /// title and the Reconnect command render `bob@h`. OpenSSH keeps that first
    /// user even if the later target spells another.
    #[test]
    fn ssh_dash_l_user_reaches_title_and_reconnect() {
        let argv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let ctx = detect_ssh(&argv(&["ssh", "-l", "bob", "h"])).unwrap();
        assert_eq!(ctx, ssh_ctx("h", Some("bob")));
        assert_eq!(format_remote_title(&ctx), "ssh bob@h");
        assert_eq!(
            clone_session_command(&ctx),
            Some(session_command(&["ssh", "bob@h"]))
        );

        // The earlier -l wins over the later target's user@ component.
        let ctx = detect_ssh(&argv(&["ssh", "-l", "bob", "alice@h"])).unwrap();
        assert_eq!(ctx, ssh_ctx("h", Some("bob")));
        assert_eq!(format_remote_title(&ctx), "ssh bob@h");
    }

    /// Drift guard: `detect_remote` returns None for pids that aren't real (or
    /// have no descendants matching a remote-client argv). Spawning a real ssh
    /// here would make CI fragile, and the argv-side detectors (detect_ssh +
    /// detect_container) have their own tests, so this only locks the
    /// no-match contract.
    #[test]
    fn detect_remote_returns_none_for_invalid_pids() {
        // PID 0 is the kernel scheduler on Linux — never has the
        // shape we're looking for. u32::MAX is reserved / unused.
        assert!(detect_remote(0).is_none());
        assert!(detect_remote(u32::MAX).is_none());
    }

    /// Drift guard. `detect_container` walks the four
    /// container-runtime argv shapes.
    #[test]
    fn detect_container_recognizes_docker_podman_kubectl_lxc() {
        let argv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // docker exec -it <container> bash
        assert_eq!(
            detect_container(&argv(&["docker", "exec", "-it", "alpine", "bash"])),
            Some(container_ctx(ContainerRuntime::Docker, "alpine"))
        );
        // podman exec foo sh
        assert_eq!(
            detect_container(&argv(&["podman", "exec", "fedora", "sh"])),
            Some(container_ctx(ContainerRuntime::Podman, "fedora"))
        );
        // kubectl exec -it -n my-ns my-pod -- bash — the namespace is part of
        // the endpoint, so it is carried rather than merely skipped.
        assert_eq!(
            detect_container(&argv(&[
                "kubectl", "exec", "-it", "-n", "my-ns", "my-pod", "--", "bash"
            ])),
            Some(RemoteContext::Container {
                runtime: ContainerRuntime::Kubectl,
                container: "my-pod".into(),
                options: ContainerOptions {
                    namespace: Some("my-ns".into()),
                    ..ContainerOptions::default()
                },
            })
        );
        // lxc-attach -n alpine
        assert_eq!(
            detect_container(&argv(&["lxc-attach", "-n", "alpine"])),
            Some(container_ctx(ContainerRuntime::Lxc, "alpine"))
        );
        // lxc-attach alpine (no -n)
        assert_eq!(
            detect_container(&argv(&["lxc-attach", "alpine"])),
            Some(container_ctx(ContainerRuntime::Lxc, "alpine"))
        );
        // Absolute path.
        assert_eq!(
            detect_container(&argv(&["/usr/bin/docker", "exec", "foo"])),
            Some(RemoteContext::Container {
                runtime: ContainerRuntime::Docker,
                container: "foo".into(),
                options: ContainerOptions {
                    executable: absolute_client_executable("/usr/bin/docker"),
                    ..Default::default()
                },
            })
        );
        // Non-container argv → None.
        assert!(detect_container(&argv(&["docker", "ps"])).is_none());
        assert!(detect_container(&argv(&["docker", "build", "."])).is_none());
        assert!(detect_container(&argv(&["bash"])).is_none());
        assert!(detect_container(&argv(&[])).is_none());
        // docker exec with no container arg → None.
        assert!(detect_container(&argv(&["docker", "exec"])).is_none());
        assert!(detect_container(&argv(&["docker", "exec", "-it"])).is_none());
    }

    #[test]
    fn detect_ssh_retains_uri_destination() {
        let argv = ["ssh", "ssh://alice@server:2222"].map(str::to_owned);
        let context = detect_ssh(&argv).expect("valid SSH URI");
        assert_eq!(
            context,
            RemoteContext::Ssh {
                host: "server".into(),
                user: Some("alice".into()),
                options: SshOptions {
                    port: Some("2222".into()),
                    ..SshOptions::default()
                },
            }
        );
        assert_eq!(format_remote_title(&context), "ssh alice@server");
        assert_eq!(
            clone_session_command(&context),
            Some(session_command(&["ssh", "-p", "2222", "alice@server"]))
        );
    }

    #[test]
    fn detect_ssh_uri_destination_preserves_option_precedence() {
        for (args, user, port) in [
            (
                vec!["ssh", "-l", "bob", "-p", "2200", "ssh://alice@server:2222"],
                "bob",
                "2200",
            ),
            (
                vec!["ssh", "ssh://alice@server:2222", "-l", "bob", "-p", "2200"],
                "alice",
                "2222",
            ),
        ] {
            let argv: Vec<String> = args.into_iter().map(str::to_owned).collect();
            assert_eq!(
                detect_ssh(&argv),
                Some(RemoteContext::Ssh {
                    host: "server".into(),
                    user: Some(user.into()),
                    options: SshOptions {
                        port: Some(port.into()),
                        ..SshOptions::default()
                    },
                })
            );
        }
    }

    #[test]
    fn detect_ssh_uri_destination_validates_authority() {
        for destination in ["ssh://server", "ssh://server/"] {
            assert_eq!(
                detect_ssh(&["ssh".into(), destination.into()]),
                Some(ssh_ctx("server", None))
            );
        }
        assert_eq!(
            detect_ssh(&["ssh".into(), "ssh://al%69ce@server".into()]),
            Some(ssh_ctx("server", Some("alice")))
        );
        assert_eq!(
            detect_ssh(&["ssh".into(), "ssh://alice@[2001:db8::1]:2222/".into()]),
            Some(RemoteContext::Ssh {
                host: "2001:db8::1".into(),
                user: Some("alice".into()),
                options: SshOptions {
                    port: Some("2222".into()),
                    ..SshOptions::default()
                },
            })
        );
        for destination in [
            "ssh://",
            "ssh://alice@",
            "ssh://server:",
            "ssh://server:0",
            "ssh://server:65536",
            "ssh://server:abc",
            "ssh://server/path",
            "ssh://server?query",
            "ssh://server#fragment",
            "ssh://$(reboot)@server",
            "ssh://alice@server\n",
            "ssh://server:22;reboot",
            "ssh://alice%@server",
            "ssh://alice%0a@server",
            "ssh://alice%00@server",
            "ssh://alice%3breboot@server",
            "ssh://alice%ff@server",
            "ssh://alice@[::1",
            "ssh://alice@[::1]:bad",
        ] {
            assert_eq!(
                detect_ssh(&["ssh".into(), destination.into()]),
                None,
                "{destination}"
            );
        }
    }

    /// Drift guard. `detect_ssh` walks argv shapes that
    /// match real-world ssh invocations.
    #[test]
    fn detect_ssh_recognizes_common_argv_shapes() {
        let argv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // ssh host
        assert_eq!(
            detect_ssh(&argv(&["ssh", "box.example.com"])),
            Some(ssh_ctx("box.example.com", None))
        );
        // ssh user@host
        assert_eq!(
            detect_ssh(&argv(&["ssh", "me@box"])),
            Some(ssh_ctx("box", Some("me")))
        );
        // ssh -p 22 user@host — the port is part of the endpoint, so it is
        // carried rather than merely skipped.
        assert_eq!(
            detect_ssh(&argv(&["ssh", "-p", "22", "alice@h.example"])),
            Some(RemoteContext::Ssh {
                host: "h.example".into(),
                user: Some("alice".into()),
                options: SshOptions {
                    port: Some("22".into()),
                    ..SshOptions::default()
                },
            })
        );
        // ssh -o StrictHostKeyChecking=no host — an `-o` that only tunes an
        // existing connection leaves the endpoint alone.
        assert_eq!(
            detect_ssh(&argv(&["ssh", "-o", "StrictHostKeyChecking=no", "h"])),
            Some(ssh_ctx("h", None))
        );
        // ssh -l user host. `-l bob` populates the user so Reconnect and the
        // remote title reproduce `ssh bob@h`.
        assert_eq!(
            detect_ssh(&argv(&["ssh", "-l", "bob", "h"])),
            Some(ssh_ctx("h", Some("bob")))
        );
        // ssh -l bob alice@h — OpenSSH keeps the first obtained user, `bob`.
        assert_eq!(
            detect_ssh(&argv(&["ssh", "-l", "bob", "alice@h"])),
            Some(ssh_ctx("h", Some("bob")))
        );
        // sshpass -p secret ssh user@host
        assert_eq!(
            detect_ssh(&argv(&["sshpass", "-p", "secret", "ssh", "carol@h"])),
            Some(ssh_ctx("h", Some("carol")))
        );
        // Absolute-path argv[0].
        assert_eq!(
            detect_ssh(&argv(&["/usr/bin/ssh", "box"])),
            Some(RemoteContext::Ssh {
                host: "box".into(),
                user: None,
                options: SshOptions {
                    executable: absolute_client_executable("/usr/bin/ssh"),
                    ..Default::default()
                },
            })
        );
        // Non-SSH argv → None.
        assert!(detect_ssh(&argv(&["vim", "ssh.txt"])).is_none());
        assert!(detect_ssh(&argv(&["bash"])).is_none());
        assert!(detect_ssh(&argv(&[])).is_none());
        // ssh with no target (just flags) → None.
        assert!(detect_ssh(&argv(&["ssh", "-V"])).is_none());
    }

    /// Drift guard: `argv[0]` in the Windows shape (a backslash path WITH a
    /// `.exe` extension) must still be recognized. Splitting only on `/` and
    /// keeping `.exe` would leave the whole remote feature dead on Windows 11.
    #[test]
    fn detect_recognizes_windows_argv0_shape() {
        let without_executable = |ctx: Option<RemoteContext>| {
            ctx.map(|mut ctx| {
                match &mut ctx {
                    RemoteContext::Ssh { options, .. } => options.executable = None,
                    RemoteContext::Container { options, .. } => options.executable = None,
                }
                ctx
            })
        };
        let argv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // Windows OpenSSH: backslash path + .exe (+ a capitalized .EXE variant).
        assert_eq!(
            without_executable(detect_ssh(&argv(&[
                r"C:\Windows\System32\OpenSSH\ssh.exe",
                "alice@host"
            ]))),
            Some(ssh_ctx("host", Some("alice")))
        );
        assert_eq!(
            without_executable(detect_ssh(&argv(&["ssh.EXE", "box"]))),
            Some(ssh_ctx("box", None))
        );
        // Docker Desktop on Windows: backslash path + .exe.
        assert_eq!(
            without_executable(detect_container(&argv(&[
                r"C:\Program Files\Docker\Docker\resources\bin\docker.exe",
                "exec",
                "-it",
                "alpine",
                "sh"
            ]))),
            Some(container_ctx(ContainerRuntime::Docker, "alpine"))
        );
        // sshpass wrapping a Windows-path ssh.exe still finds the inner ssh.
        assert_eq!(
            without_executable(detect_ssh(&argv(&[
                "sshpass",
                "-p",
                "secret",
                r"C:\OpenSSH\ssh.exe",
                "carol@h"
            ]))),
            Some(ssh_ctx("h", Some("carol")))
        );
    }

    /// Argv shapes that a naive parse turns into the WRONG reconnect
    /// target/command.
    #[test]
    fn detect_handles_proxyjump_bool_flags_and_global_flags() {
        let argv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // (a) ssh -J jump host → host (not 'jump', the bastion), with the
        // bastion carried so the reconnect still tunnels through it.
        assert_eq!(
            detect_ssh(&argv(&["ssh", "-J", "jump.example", "me@host"])),
            Some(RemoteContext::Ssh {
                host: "host".into(),
                user: Some("me".into()),
                options: SshOptions {
                    jump: Some("jump.example".into()),
                    ..SshOptions::default()
                },
            })
        );
        // Joined -Jjump form is one token; the host still wins.
        assert_eq!(
            detect_ssh(&argv(&["ssh", "-Jjump.example", "host"])),
            Some(RemoteContext::Ssh {
                host: "host".into(),
                user: None,
                options: SshOptions {
                    jump: Some("jump.example".into()),
                    ..SshOptions::default()
                },
            })
        );
        // (b) docker exec --privileged <c> sh → c (not 'sh').
        assert_eq!(
            detect_container(&argv(&["docker", "exec", "--privileged", "alpine", "sh"])),
            Some(container_ctx(ContainerRuntime::Docker, "alpine"))
        );
        // A value-taking long flag still skips its value. `--user` names a
        // uid inside the container, not the endpoint, so nothing is carried.
        assert_eq!(
            detect_container(&argv(&["docker", "exec", "--user", "root", "alpine", "sh"])),
            Some(container_ctx(ContainerRuntime::Docker, "alpine"))
        );
        // (c) global flags before `exec` (kubectl -n ns exec pod) → pod, in
        // that namespace.
        assert_eq!(
            detect_container(&argv(&[
                "kubectl", "-n", "prod", "exec", "my-pod", "--", "sh"
            ])),
            Some(RemoteContext::Container {
                runtime: ContainerRuntime::Kubectl,
                container: "my-pod".into(),
                options: ContainerOptions {
                    namespace: Some("prod".into()),
                    ..ContainerOptions::default()
                },
            })
        );
        assert_eq!(
            detect_container(&argv(&[
                "docker",
                "--context",
                "remote",
                "exec",
                "web",
                "bash"
            ])),
            Some(RemoteContext::Container {
                runtime: ContainerRuntime::Docker,
                container: "web".into(),
                options: ContainerOptions {
                    context: Some("remote".into()),
                    ..ContainerOptions::default()
                },
            })
        );
    }

    #[test]
    fn ssh_scalar_options_follow_client_precedence() {
        let argv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            detect_ssh(&argv(&[
                "ssh",
                "-l",
                "bob",
                "-l",
                "carol",
                "-p",
                "2222",
                "-p22",
                "-J",
                "first-jump",
                "-Jsecond-jump",
                "-F",
                "/first/config",
                "-F/second/config",
                "alice@host"
            ])),
            Some(RemoteContext::Ssh {
                host: "host".into(),
                user: Some("bob".into()),
                options: SshOptions {
                    port: Some("2222".into()),
                    jump: Some("first-jump".into()),
                    config: Some("/second/config".into()),
                    ..SshOptions::default()
                },
            })
        );

        let unsafe_first = detect_ssh(&argv(&[
            "ssh",
            "-F",
            "/bad/$config",
            "-F",
            "/safe/config",
            "host",
        ]))
        .unwrap();
        let RemoteContext::Ssh { options, .. } = unsafe_first else {
            unreachable!();
        };
        assert!(!options.unreproducible);
        assert_eq!(options.config.as_deref(), Some("/safe/config"));
    }

    /// `detect_container` takes the `exec` subcommand only from the first
    /// non-flag token (after global options), never from a scan of the WHOLE
    /// argv. Otherwise a later positional that happens to be "exec" (a build
    /// tag, a k8s object name, ...) passes for the subcommand, and the token
    /// after it becomes a phantom container.
    #[test]
    fn detect_container_does_not_scan_past_the_subcommand_for_a_coincidental_exec() {
        let argv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // `docker build -t exec .` — "exec" is the IMAGE TAG, not a
        // subcommand. Must NOT become a phantom `Container` context.
        assert_eq!(
            detect_container(&argv(&["docker", "build", "-t", "exec", "."])),
            None
        );
        // Same shape for podman / kubectl (any non-"exec" first positional
        // must reject, regardless of a later "exec"-shaped token).
        assert_eq!(
            detect_container(&argv(&["podman", "run", "--name", "exec", "alpine"])),
            None
        );
        assert_eq!(
            detect_container(&argv(&["kubectl", "get", "pods", "exec"])),
            None
        );
        // A container/pod genuinely named "exec" still works when it's the
        // ACTUAL argument to a real `exec` subcommand.
        assert_eq!(
            detect_container(&argv(&["docker", "exec", "exec", "sh"])),
            Some(container_ctx(ContainerRuntime::Docker, "exec"))
        );
    }

    #[test]
    fn ssh_control_socket_suppresses_reconnect() {
        for args in [
            ["ssh", "-S", "/tmp/master", "box"],
            ["ssh", "-o", "ControlPath=/tmp/master", "box"],
            ["ssh", "-o", " controlpath /tmp/master", "box"],
        ] {
            let argv = args.map(String::from);
            let ctx = detect_ssh(&argv).unwrap();
            assert_eq!(format_remote_title(&ctx), "ssh box");
            assert_eq!(
                clone_session_command(&ctx),
                None,
                "{args:?} can use a master's endpoint"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn ssh_windows_shaped_relative_files_suppress_reconnect_on_unix() {
        for path in [r"C:\ssh.conf", r"\\server\key"] {
            let argv = ["ssh", "-i", path, "box"].map(String::from);
            let ctx = detect_ssh(&argv).unwrap();
            assert_eq!(
                clone_session_command(&ctx),
                None,
                "{path} is relative on Unix"
            );
        }
    }

    #[test]
    fn ssh_relative_connection_files_suppress_reconnect() {
        for flag in ["-F", "-i"] {
            for path in ["./ssh.conf", "keys/id", "../key", r"C:relative-key"] {
                let argv = ["ssh", flag, path, "box"].map(String::from);
                let ctx = detect_ssh(&argv).unwrap();
                assert_eq!(format_remote_title(&ctx), "ssh box");
                assert_eq!(
                    clone_session_command(&ctx),
                    None,
                    "{flag} {path} depends on the client's cwd"
                );
            }
        }
    }

    /// A fixture path that is absolute on the host running the test: Windows
    /// reads a leading `/` as relative to the current drive, so it gets one.
    fn host_path(posix: &str) -> String {
        if cfg!(windows) {
            format!("C:{posix}")
        } else {
            posix.to_owned()
        }
    }

    /// The options that decide WHICH host `ssh` reached travel with the host
    /// and come back out. Dropping them would make Reconnect offer plain
    /// `ssh host`, a different service on a different port, reached without
    /// the bastion and authenticated by a different key.
    #[test]
    fn ssh_endpoint_options_are_reproduced_by_the_reconnect_command() {
        let argv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let key = host_path("/home/me/.ssh/id_ed25519");
        let ctx = detect_ssh(&argv(&[
            "ssh",
            "-p",
            "2222",
            "-J",
            "bastion.example",
            "-i",
            &key,
            "box",
        ]))
        .expect("a fully-specified ssh invocation is still an ssh session");
        assert_eq!(
            ctx,
            RemoteContext::Ssh {
                host: "box".into(),
                user: None,
                options: SshOptions {
                    port: Some("2222".into()),
                    jump: Some("bastion.example".into()),
                    identity: Some(key.clone()),
                    ..SshOptions::default()
                },
            }
        );
        assert_eq!(
            clone_session_command(&ctx),
            Some(session_command(&[
                "ssh",
                "-i",
                &key,
                "-J",
                "bastion.example",
                "-p",
                "2222",
                "box"
            ]))
        );

        // The joined spellings of the same options carry exactly as far.
        let joined = detect_ssh(&argv(&[
            "ssh",
            "-p2222",
            "-Jbastion.example",
            &format!("-i{key}"),
            "-lroot",
            "box",
        ]))
        .expect("joined option forms are still an ssh session");
        assert_eq!(
            joined,
            RemoteContext::Ssh {
                host: "box".into(),
                user: Some("root".into()),
                options: SshOptions {
                    port: Some("2222".into()),
                    jump: Some("bastion.example".into()),
                    identity: Some(key.clone()),
                    ..SshOptions::default()
                },
            }
        );
        assert_eq!(
            clone_session_command(&joined),
            Some(session_command(&[
                "ssh",
                "-i",
                &key,
                "-J",
                "bastion.example",
                "-p",
                "2222",
                "root@box"
            ]))
        );

        // `-F` picks the config that resolves the alias, so the alias alone
        // does not name the same machine.
        let conf = host_path("/etc/ssh/work.conf");
        let aliased = detect_ssh(&argv(&["ssh", "-F", &conf, "build"])).unwrap();
        assert_eq!(
            clone_session_command(&aliased),
            Some(session_command(&["ssh", "-F", &conf, "build"]))
        );
    }

    /// ssh parses `-abc` the way getopt does, so a boolean letter in front of
    /// a value-taking one leaves the value in the same token or the next argv
    /// element. Reading the bundle as one opaque token would make
    /// `ssh -vp 2222 box` report the PORT as the host.
    #[test]
    fn ssh_short_option_bundles_do_not_swallow_the_destination() {
        let argv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            detect_ssh(&argv(&["ssh", "-vp", "2222", "box"])),
            Some(RemoteContext::Ssh {
                host: "box".into(),
                user: None,
                options: SshOptions {
                    port: Some("2222".into()),
                    ..SshOptions::default()
                },
            })
        );
        // A bundle of booleans still consumes nothing.
        assert_eq!(
            detect_ssh(&argv(&["ssh", "-tt", "box"])),
            Some(ssh_ctx("box", None))
        );
    }

    #[test]
    fn ssh_options_after_the_destination_keep_the_endpoint_and_user_precedence() {
        let cases: &[(&[&str], &[&str])] = &[
            (&["ssh", "box", "-p", "2222"], &["ssh", "-p", "2222", "box"]),
            (&["ssh", "box", "-l", "bob"], &["ssh", "bob@box"]),
            (&["ssh", "alice@box", "-l", "bob"], &["ssh", "alice@box"]),
            (&["ssh", "-l", "alice", "bob@box"], &["ssh", "alice@box"]),
            (
                &["ssh", "box", "-p2222", "echo", "-Pproduction"],
                &["ssh", "-p", "2222", "box"],
            ),
            (&["ssh", "box", "--", "-Pproduction"], &["ssh", "box"]),
            (&["ssh", "--", "box", "-Pproduction"], &["ssh", "box"]),
        ];
        for (args, expected) in cases {
            let argv = args.iter().map(|s| s.to_string()).collect::<Vec<_>>();
            let context = detect_ssh(&argv).expect("SSH destination");
            assert_eq!(
                clone_session_command(&context),
                Some(session_command(expected)),
                "{args:?}"
            );
        }
    }

    #[test]
    fn ssh_identities_only_with_an_explicit_key_suppresses_reconnect() {
        let key = host_path("/keys/prod");
        for option in [
            "IdentitiesOnly=yes",
            "identitiesonly no",
            "  IDENTITIESONLY = yes",
        ] {
            let argv = ["ssh", "-o", option, "-i", &key, "user@host"].map(String::from);
            let ctx = detect_ssh(&argv).expect("SSH session");
            assert_eq!(format_remote_title(&ctx), "ssh user@host");
            assert_eq!(clone_session_command(&ctx), None, "{option}");
        }
    }

    /// Some options cannot be re-emitted faithfully: an `-o ProxyCommand` is
    /// an arbitrary shell command, `-W` makes the session a stdio forward
    /// rather than a shell, and a path outside the reproducible charset cannot
    /// be quoted back with confidence. The pane still gets its remote title —
    /// only the Reconnect entry goes away, because a Reconnect that silently
    /// skipped the proxy would open a session on a different machine.
    #[test]
    fn ssh_options_that_cannot_be_reproduced_suppress_the_reconnect() {
        let argv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        for unreproducible in [
            &["ssh", "-o", "ProxyCommand=nc -X5 proxy 1080 %h %p", "box"][..],
            &["ssh", "-o", "ProxyJump=bastion.example", "box"],
            &["ssh", "-o", "HostName=10.0.0.9", "box"],
            &["ssh", "-o", "Port=2222", "box"],
            &["ssh", "-P", "production", "box"],
            &["ssh", "-Pproduction", "box"],
            &["ssh", "-vPproduction", "box"],
            &["ssh", "box", "-P", "production"],
            &["ssh", "box", "-Pproduction"],
            &["sshpass", "-e", "ssh", "box", "-vPproduction"],
            &["ssh", "-W", "internal.example:22", "box"],
            // An identity path with a shell metacharacter is not reproduced.
            &["ssh", "-i", "/keys/$(id -u)", "box"],
        ] {
            let ctx = detect_ssh(&argv(unreproducible))
                .unwrap_or_else(|| panic!("{unreproducible:?} is still an ssh session"));
            assert_eq!(
                format_remote_title(&ctx),
                "ssh box",
                "the pane must still be labelled as remote: {unreproducible:?}"
            );
            assert_eq!(
                clone_session_command(&ctx),
                None,
                "no reconnect beats one that lands elsewhere: {unreproducible:?}"
            );
        }

        // Positive controls, in the same shape as the loop above: suppression
        // has to be selective, or "no reconnect beats a wrong one" would be
        // satisfied by never offering one at all.
        for (reproducible, expected) in [
            (
                &["ssh", "-o", "ServerAliveInterval=30", "box"][..],
                &["ssh", "box"][..],
            ),
            (
                &["ssh", "-o", "StrictHostKeyChecking=no", "box"],
                &["ssh", "box"][..],
            ),
            (
                &["ssh", "-p", "2222", "box"],
                &["ssh", "-p", "2222", "box"][..],
            ),
            (
                &["ssh", "-J", "bastion.example", "box"],
                &["ssh", "-J", "bastion.example", "box"][..],
            ),
            (
                &["ssh", "-L", "8080:localhost:80", "box"],
                &["ssh", "box"][..],
            ),
        ] {
            let ctx = detect_ssh(&argv(reproducible))
                .unwrap_or_else(|| panic!("{reproducible:?} is still an ssh session"));
            assert_eq!(
                clone_session_command(&ctx),
                Some(session_command(expected)),
                "{reproducible:?} names one endpoint this crate can rebuild"
            );
        }
        let key = host_path("/keys/id_ed25519");
        let ctx = detect_ssh(&argv(&["ssh", "-i", &key, "box"])).unwrap();
        assert_eq!(
            clone_session_command(&ctx),
            Some(session_command(&["ssh", "-i", &key, "box"])),
            "an absolute identity names one endpoint this crate can rebuild"
        );
    }

    /// `-o` is the whole ssh_config grammar on the command line, so the gate
    /// that decides whether a keyword moves the endpoint has to read keywords
    /// the way OpenSSH does. It must catch the `-o` spellings of choices this
    /// crate already treats as endpoint-defining (`IdentityFile` is `-i` under
    /// another name, and `CanonicalizeHostname` rewrites the destination before
    /// it is looked up). It must also skip the leading whitespace that
    /// `process_config_line` skips, or `-o " ProxyJump=bastion"` yields an
    /// EMPTY keyword, matches nothing, and offers a reconnect that bypasses
    /// the bastion.
    #[test]
    fn ssh_dash_o_keywords_are_read_the_way_openssh_reads_them() {
        let argv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        for suppressed in [
            "IdentityFile=/keys/other_ed25519",
            "CertificateFile=/keys/other-cert.pub",
            "IdentityAgent=/run/other-agent.sock",
            "CanonicalizeHostname=yes",
            "CanonicalDomains=example.com",
            // Leading whitespace, in both the `=` and the space spelling.
            " ProxyJump=bastion.example",
            "\tProxyJump=bastion.example",
            "  HostName=10.0.0.9",
            " HostName 10.0.0.9",
            "ProxyJump bastion.example",
            // ssh skips one leading `=` and any leading CR or LF too, and
            // drops the quotes around a quoted keyword.
            "=ProxyJump=bastion.example",
            " = ProxyJump bastion.example",
            "\nProxyJump=bastion.example",
            "\r\nHostName=10.0.0.9",
            "ProxyJump\rbastion.example",
            "\"ProxyJump\" bastion.example",
            "\"HostName\"=10.0.0.9",
            // A quote ends the keyword and drops itself, and an empty quoted
            // token is skipped like an empty bare one.
            "\"ProxyJump\"bastion.example",
            "Proxy\"Jump\" bastion.example",
            "\"\" ProxyJump=bastion.example",
        ] {
            let ctx = detect_ssh(&argv(&["ssh", "-o", suppressed, "box"]))
                .unwrap_or_else(|| panic!("`-o {suppressed:?}` is still an ssh session"));
            assert_eq!(format_remote_title(&ctx), "ssh box");
            assert_eq!(
                clone_session_command(&ctx),
                None,
                "`-o {suppressed:?}` reaches an endpoint this crate cannot rebuild"
            );
        }
        // The same value attached to the flag: getopt hands ssh
        // `=ProxyJump=bastion.example`, which it reads as ProxyJump.
        for attached in ["-o=ProxyJump=bastion.example", "-o=HostName=10.0.0.9"] {
            let ctx = detect_ssh(&argv(&["ssh", attached, "box"]))
                .unwrap_or_else(|| panic!("`{attached}` is still an ssh session"));
            assert_eq!(format_remote_title(&ctx), "ssh box");
            assert_eq!(clone_session_command(&ctx), None, "`{attached}`");
        }
        // Keywords that only tune the connection keep Reconnect, leading
        // whitespace and all.
        for kept in [
            "ServerAliveInterval=30",
            " StrictHostKeyChecking=no",
            "\tCompression yes",
            "=Compression=yes",
            "\"ServerAliveInterval\" 30",
            // Lines ssh ignores: a second empty token, an unclosed quote.
            "==ProxyJump=bastion.example",
            "\"ProxyJump bastion.example",
            "#ProxyJump bastion.example",
        ] {
            let ctx = detect_ssh(&argv(&["ssh", "-o", kept, "box"])).unwrap();
            assert_eq!(
                clone_session_command(&ctx),
                Some(session_command(&["ssh", "box"])),
                "`-o {kept}` leaves the endpoint where it was"
            );
        }
    }

    /// Windows paths and apostrophes retain their literal argument values.
    #[test]
    fn ordinary_windows_and_posix_paths_keep_the_reconnect_entry() {
        let argv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let windows = detect_ssh(&argv(&[
            "ssh",
            "-i",
            r"C:\Program Files (x86)\OpenSSH\id_ed25519",
            "box",
        ]))
        .expect("a Windows identity path is still an ssh session");
        if cfg!(windows) {
            let cmd = clone_session_command(&windows)
                .expect("an ordinary Windows path keeps the reconnect entry");
            assert_eq!(
                cmd,
                session_command(&[
                    "ssh",
                    "-i",
                    "C:\\Program Files (x86)\\OpenSSH\\id_ed25519",
                    "box"
                ])
            );
            assert!(
                !cmd.args.iter().any(|arg| has_control_char(arg)),
                "the path must remain control-free: {cmd:?}"
            );
        } else {
            assert_eq!(
                clone_session_command(&windows),
                None,
                "a drive-shaped filename is relative on Unix"
            );
        }

        // The same charset drives every path-shaped option, not just `-i`.
        let kubeconfig = detect_container(&argv(&[
            "kubectl",
            "--kubeconfig",
            r"C:\Program Files (x86)\kube\config",
            "exec",
            "api-0",
            "--",
            "sh",
        ]))
        .expect("a Windows kubeconfig path is still a kubectl session");
        if cfg!(windows) {
            assert_eq!(
                clone_session_command(&kubeconfig),
                Some(session_command(&[
                    "kubectl",
                    "--kubeconfig",
                    "C:\\Program Files (x86)\\kube\\config",
                    "exec",
                    "-it",
                    "api-0",
                    "--",
                    "/bin/sh"
                ]))
            );
        } else {
            assert!(clone_session_command(&kubeconfig).is_none());
        }

        // An apostrophe is preserved literally.
        let key = host_path("/home/o'brien/.ssh/id");
        let apostrophe = detect_ssh(&argv(&["ssh", "-i", &key, "box"])).unwrap();
        assert_eq!(
            clone_session_command(&apostrophe),
            Some(session_command(&["ssh", "-i", &key, "box"]))
        );

        // A path that genuinely needs a shell metacharacter is still dropped.
        for hostile in [
            &["ssh", "-i", "/keys/`id -u`", "box"][..],
            &["ssh", "-i", "/keys/$HOME/id", "box"],
            &["ssh", "-i", "/keys/a\"b", "box"],
            &["ssh", "-i", "/keys/a|b", "box"],
        ] {
            assert_eq!(
                clone_session_command(&detect_ssh(&argv(hostile)).unwrap()),
                None,
                "{hostile:?} is not a path this crate re-emits"
            );
        }
    }

    /// Values remain bounded. Distinct repeated identities cannot be reproduced
    /// by retaining only one: the key that authenticated might be another one.
    #[test]
    fn oversized_and_repeated_option_values_suppress_the_reconnect() {
        let argv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let oversized = format!("/keys/{}", "a".repeat(6000));
        let huge = detect_ssh(&argv(&["ssh", "-i", &oversized, "box"]))
            .expect("an oversized identity path is still an ssh session");
        assert_eq!(format_remote_title(&huge), "ssh box");
        assert_eq!(clone_session_command(&huge), None);
        // A field that IS the endpoint never becomes a context at all.
        assert_eq!(
            detect_container(&argv(&["docker", "exec", &"c".repeat(6000), "sh"])),
            None
        );
        assert_eq!(detect_ssh(&argv(&["ssh", &"h".repeat(6000)])), None);

        // Two different identities: one slot cannot carry both.
        let two_keys =
            detect_ssh(&argv(&["ssh", "-i", "/keys/a", "-i", "/keys/b", "box"])).unwrap();
        assert_eq!(format_remote_title(&two_keys), "ssh box");
        assert_eq!(clone_session_command(&two_keys), None);
        // The same identity twice is still one identity.
        let key = host_path("/keys/a");
        let same_key = detect_ssh(&argv(&["ssh", "-i", &key, "-i", &key, "box"])).unwrap();
        assert_eq!(
            clone_session_command(&same_key),
            Some(session_command(&["ssh", "-i", &key, "box"]))
        );
    }

    /// `docker --context remote exec web` runs on another machine entirely;
    /// dropping the context would reconnect against the LOCAL daemon, to
    /// whatever container happens to share the name. Same for podman's
    /// connection, an explicit daemon address, and kubectl's namespace +
    /// in-pod container.
    #[test]
    fn container_client_context_is_reproduced_by_the_reconnect_command() {
        let argv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();

        let docker = detect_container(&argv(&[
            "docker",
            "--context",
            "remote",
            "exec",
            "-it",
            "web",
            "bash",
        ]))
        .unwrap();
        assert_eq!(
            docker,
            RemoteContext::Container {
                runtime: ContainerRuntime::Docker,
                container: "web".into(),
                options: ContainerOptions {
                    context: Some("remote".into()),
                    ..ContainerOptions::default()
                },
            }
        );
        assert_eq!(
            clone_session_command(&docker),
            Some(session_command(&[
                "docker",
                "--context",
                "remote",
                "exec",
                "-it",
                "web",
                "/bin/sh"
            ]))
        );
        // The `--flag=value` spelling of the same option.
        assert_eq!(
            detect_container(&argv(&[
                "docker",
                "--context=remote",
                "exec",
                "web",
                "bash"
            ])),
            Some(docker)
        );

        // An explicit daemon address, in docker's own flag.
        let remote_daemon = detect_container(&argv(&[
            "docker",
            "-H",
            "tcp://build.example:2375",
            "exec",
            "web",
            "sh",
        ]))
        .unwrap();
        assert_eq!(
            clone_session_command(&remote_daemon),
            Some(session_command(&[
                "docker",
                "--host",
                "tcp://build.example:2375",
                "exec",
                "-it",
                "web",
                "/bin/sh"
            ]))
        );

        // Podman names the same concept `--connection`, so that is what comes
        // back out.
        let podman = detect_container(&argv(&[
            "podman",
            "--connection",
            "prod",
            "exec",
            "api",
            "sh",
        ]))
        .unwrap();
        assert_eq!(
            podman,
            RemoteContext::Container {
                runtime: ContainerRuntime::Podman,
                container: "api".into(),
                options: ContainerOptions {
                    context: Some("prod".into()),
                    ..ContainerOptions::default()
                },
            }
        );
        assert_eq!(
            clone_session_command(&podman),
            Some(session_command(&[
                "podman",
                "--connection",
                "prod",
                "exec",
                "-it",
                "api",
                "/bin/sh"
            ]))
        );

        // kubectl: the namespace picks the pod, and `-c` picks which of the
        // pod's containers the shell ran in.
        let kubectl = detect_container(&argv(&[
            "kubectl", "-n", "prod", "exec", "-it", "api-0", "-c", "sidecar", "--", "sh",
        ]))
        .unwrap();
        assert_eq!(
            kubectl,
            RemoteContext::Container {
                runtime: ContainerRuntime::Kubectl,
                container: "api-0".into(),
                options: ContainerOptions {
                    namespace: Some("prod".into()),
                    pod_container: Some("sidecar".into()),
                    ..ContainerOptions::default()
                },
            }
        );
        assert_eq!(
            clone_session_command(&kubectl),
            Some(session_command(&[
                "kubectl",
                "--namespace",
                "prod",
                "exec",
                "-it",
                "api-0",
                "-c",
                "sidecar",
                "--",
                "/bin/sh"
            ]))
        );

        // A kubeconfig defines the clusters every other selector resolves in.
        let kubeconfig_path = host_path("/home/me/.kube/staging");
        let kubeconfig = detect_container(&argv(&[
            "kubectl",
            "--kubeconfig",
            &kubeconfig_path,
            "exec",
            "api-0",
            "--",
            "sh",
        ]))
        .unwrap();
        assert_eq!(
            clone_session_command(&kubeconfig),
            Some(session_command(&[
                "kubectl",
                "--kubeconfig",
                &kubeconfig_path,
                "exec",
                "-it",
                "api-0",
                "--",
                "/bin/sh"
            ]))
        );
    }

    #[test]
    fn container_short_options_accept_joined_equals_values() {
        let cases: &[(&[&str], &[&str])] = &[
            (
                &["docker", "-c=remote", "exec", "web", "sh"],
                &[
                    "docker",
                    "--context",
                    "remote",
                    "exec",
                    "-it",
                    "web",
                    "/bin/sh",
                ],
            ),
            (
                &["podman", "-c=remote", "exec", "web", "sh"],
                &[
                    "podman",
                    "--connection",
                    "remote",
                    "exec",
                    "-it",
                    "web",
                    "/bin/sh",
                ],
            ),
            (
                &[
                    "kubectl",
                    "-n=prod",
                    "exec",
                    "api-0",
                    "-c=sidecar",
                    "--",
                    "sh",
                ],
                &[
                    "kubectl",
                    "--namespace",
                    "prod",
                    "exec",
                    "-it",
                    "api-0",
                    "-c",
                    "sidecar",
                    "--",
                    "/bin/sh",
                ],
            ),
            (
                &[
                    "kubectl",
                    "exec",
                    "-n=prod",
                    "-itc=sidecar",
                    "api-0",
                    "--",
                    "sh",
                ],
                &[
                    "kubectl",
                    "--namespace",
                    "prod",
                    "exec",
                    "-it",
                    "api-0",
                    "-c",
                    "sidecar",
                    "--",
                    "/bin/sh",
                ],
            ),
        ];
        let argv = |args: &[&str]| args.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        for (args, expected) in cases {
            let ctx = detect_container(&argv(args)).expect("container session");
            assert_eq!(
                clone_session_command(&ctx),
                Some(session_command(expected)),
                "{args:?}"
            );
        }
        for args in [
            &["kubectl", "exec", "-n", "=prod", "api-0", "--", "sh"][..],
            &["kubectl", "exec", "-n==prod", "api-0", "--", "sh"],
            &["kubectl", "exec", "-n=", "api-0", "--", "sh"],
            &["lxc-attach", "-P=/srv/lxc", "-n", "web"],
        ] {
            let ctx = detect_container(&argv(args)).expect("container session");
            assert_eq!(clone_session_command(&ctx), None, "{args:?}");
        }
        let ctx = detect_ssh(&argv(&["ssh", "-p=2222", "host"])).expect("SSH session");
        assert_eq!(clone_session_command(&ctx), None);
    }

    /// An option VALUE after the subcommand must never pass for the container,
    /// whether the option is long (`--container sidecar`, `--env-file vars`) or
    /// sits inside a short bundle (`-itc sidecar`).
    #[test]
    fn container_option_values_are_never_read_as_the_container() {
        let argv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // The pod is `api-0`; `sidecar` is which container inside it.
        assert_eq!(
            detect_container(&argv(&[
                "kubectl",
                "exec",
                "--container",
                "sidecar",
                "api-0",
                "--",
                "sh"
            ])),
            Some(RemoteContext::Container {
                runtime: ContainerRuntime::Kubectl,
                container: "api-0".into(),
                options: ContainerOptions {
                    pod_container: Some("sidecar".into()),
                    ..ContainerOptions::default()
                },
            })
        );
        // Same option inside a short bundle.
        assert_eq!(
            detect_container(&argv(&[
                "kubectl", "exec", "-itc", "sidecar", "api-0", "--", "sh"
            ])),
            Some(RemoteContext::Container {
                runtime: ContainerRuntime::Kubectl,
                container: "api-0".into(),
                options: ContainerOptions {
                    pod_container: Some("sidecar".into()),
                    ..ContainerOptions::default()
                },
            })
        );
        // `vars` is an env file, not a container.
        assert_eq!(
            detect_container(&argv(&[
                "docker",
                "exec",
                "--env-file",
                "vars",
                "web",
                "sh"
            ])),
            Some(container_ctx(ContainerRuntime::Docker, "web"))
        );
    }

    /// `lxc-attach` accepts `--name`, `--name=`, and the joined `-n` spelling
    /// of the same option, not only `-n NAME`. An unrecognized long form would
    /// consume the name as an anonymous flag value, leaving the pane with no
    /// remote context.
    #[test]
    fn lxc_attach_name_option_forms_are_all_detected() {
        let argv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        for form in [
            &["lxc-attach", "--name", "web"][..],
            &["lxc-attach", "--name=web"],
            &["lxc-attach", "-nweb"],
            &["lxc-attach", "-n", "web"],
        ] {
            assert_eq!(
                detect_container(&argv(form)),
                Some(container_ctx(ContainerRuntime::Lxc, "web")),
                "{form:?} names container `web`"
            );
        }
        // A non-default container root holds a different set of containers, so
        // it has to come back out with the name.
        let root = host_path("/srv/lxc");
        let rooted = detect_container(&argv(&["lxc-attach", "-P", &root, "-n", "web"])).unwrap();
        assert_eq!(
            rooted,
            RemoteContext::Container {
                runtime: ContainerRuntime::Lxc,
                container: "web".into(),
                options: ContainerOptions {
                    config: Some(root.clone()),
                    ..ContainerOptions::default()
                },
            }
        );
        assert_eq!(
            clone_session_command(&rooted),
            Some(session_command(&[
                "lxc-attach",
                "--lxcpath",
                &root,
                "-n",
                "web"
            ]))
        );
    }

    #[test]
    fn kubectl_inherited_options_after_exec_suppress_reconnect() {
        let argv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        for name in [
            "user",
            "username",
            "cluster",
            "token",
            "password",
            "as",
            "as-group",
            "as-uid",
            "certificate-authority",
            "client-certificate",
            "client-key",
            "tls-server-name",
        ] {
            let flag = format!("--{name}");
            let joined = format!("{flag}=prod-admin");
            for form in [
                &[
                    "kubectl",
                    "exec",
                    flag.as_str(),
                    "prod-admin",
                    "api-0",
                    "--",
                    "sh",
                ][..],
                &["kubectl", "exec", "api-0", joined.as_str(), "--", "sh"],
            ] {
                let ctx = detect_container(&argv(form)).expect("kubectl exec session");
                assert_eq!(format_remote_title(&ctx), "kubectl: api-0");
                assert_eq!(clone_session_command(&ctx), None, "{form:?}");
            }
        }
    }

    #[test]
    fn podman_storage_root_suppresses_reconnect() {
        let argv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        for form in [
            &[
                "podman",
                "--root",
                "/srv/alternate-store",
                "exec",
                "-it",
                "web",
                "sh",
            ][..],
            &[
                "podman",
                "--root=/srv/alternate-store",
                "exec",
                "-it",
                "web",
                "sh",
            ],
        ] {
            let ctx = detect_container(&argv(form)).expect("podman exec session");
            assert_eq!(format_remote_title(&ctx), "podman: web");
            assert_eq!(clone_session_command(&ctx), None, "{form:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn container_reconnect_uses_a_container_shell() {
        for runtime in ["docker", "podman", "kubectl"] {
            let argv = [runtime, "exec", "web", "sh"].map(String::from);
            let command = clone_session_command(&detect_container(&argv).unwrap()).unwrap();
            assert_eq!(command.program, runtime);
            let output = std::process::Command::new("/bin/sh")
                .args([
                    "-c",
                    "for arg do last=$arg; done; printf '%s' \"$last\"",
                    runtime,
                ])
                .args(&command.args)
                .env("SHELL", "/host-only/zsh")
                .output()
                .unwrap();
            assert!(output.status.success());
            assert_eq!(
                String::from_utf8(output.stdout).unwrap(),
                "/bin/sh",
                "{runtime} must not use the host shell"
            );
        }
    }

    #[test]
    fn docker_tls_switches_suppress_reconnect() {
        for flag in ["--tls", "--tlsverify", "--tls=true", "--tlsverify=true"] {
            let argv = [
                "docker",
                flag,
                "-H",
                "tcp://build.example:2376",
                "exec",
                "web",
                "sh",
            ]
            .map(String::from);
            let ctx = detect_container(&argv).unwrap();
            assert_eq!(format_remote_title(&ctx), "docker: web");
            assert_eq!(
                clone_session_command(&ctx),
                None,
                "{flag} needs TLS transport"
            );
        }
    }

    /// A credential can never be echoed back into a command line, and
    /// `podman --remote` has no value to carry. Both still produce a remote
    /// title; both refuse to produce a Reconnect, because the one that could
    /// be built would attach to the local daemon instead.
    #[test]
    fn container_options_that_cannot_be_reproduced_suppress_the_reconnect() {
        let argv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let with_token = detect_container(&argv(&[
            "kubectl",
            "--token",
            "s3cr3t-bearer-token",
            "exec",
            "api-0",
            "--",
            "sh",
        ]))
        .expect("still a kubectl exec session");
        assert_eq!(format_remote_title(&with_token), "kubectl: api-0");
        assert_eq!(clone_session_command(&with_token), None);

        let remote_podman =
            detect_container(&argv(&["podman", "--remote", "exec", "web", "sh"])).unwrap();
        assert_eq!(format_remote_title(&remote_podman), "podman: web");
        assert_eq!(clone_session_command(&remote_podman), None);

        // `-r` is podman's documented short spelling of `--remote`. Gating
        // only the long one reconnected to the LOCAL socket for a session that
        // ran against the remote service.
        for short_remote in [
            &["podman", "-r", "exec", "web", "sh"][..],
            &["podman", "--remote", "exec", "web", "sh"],
        ] {
            let ctx = detect_container(&argv(short_remote)).unwrap();
            assert_eq!(format_remote_title(&ctx), "podman: web");
            assert_eq!(
                clone_session_command(&ctx),
                None,
                "{short_remote:?} ran somewhere the local socket is not"
            );
        }

        // An identity or credential selector decides WHICH account, and often
        // which cluster, the same name resolves against. Dropping it silently
        // would give a reconnect that runs as the DEFAULT kubeconfig user, or
        // one without the TLS material the endpoint needs.
        for credentialed in [
            &[
                "kubectl",
                "--user",
                "prod-admin",
                "exec",
                "api-0",
                "--",
                "sh",
            ][..],
            &["kubectl", "--as", "sre", "exec", "api-0", "--", "sh"],
            &["kubectl", "--as-group", "sre", "exec", "api-0", "--", "sh"],
            &[
                "kubectl",
                "--client-key",
                "/keys/admin.key",
                "exec",
                "api-0",
                "--",
                "sh",
            ],
            &[
                "kubectl",
                "--certificate-authority",
                "/certs/ca.pem",
                "exec",
                "api-0",
                "--",
                "sh",
            ],
        ] {
            let ctx = detect_container(&argv(credentialed))
                .unwrap_or_else(|| panic!("{credentialed:?} is still a kubectl session"));
            assert_eq!(format_remote_title(&ctx), "kubectl: api-0");
            assert_eq!(
                clone_session_command(&ctx),
                None,
                "{credentialed:?} authenticates as someone the bare command would not"
            );
        }
        let tls = detect_container(&argv(&[
            "docker",
            "--tlscacert",
            "/certs/ca.pem",
            "-H",
            "tcp://build.example:2376",
            "exec",
            "web",
            "sh",
        ]))
        .unwrap();
        assert_eq!(format_remote_title(&tls), "docker: web");
        assert_eq!(clone_session_command(&tls), None);

        // A flag whose NAME says endpoint, on a runtime whose own table did not
        // claim it: there is nothing to re-emit and no reason to believe the
        // default is the same place, so it fails closed instead of quietly
        // reconnecting to the local daemon.
        for foreign in [
            &[
                "podman",
                "--host",
                "tcp://build.example:2375",
                "exec",
                "web",
                "sh",
            ][..],
            &["podman", "--context", "remote", "exec", "web", "sh"],
            &[
                "kubectl",
                "--host",
                "https://api.example",
                "exec",
                "api-0",
                "--",
                "sh",
            ],
        ] {
            let ctx = detect_container(&argv(foreign))
                .unwrap_or_else(|| panic!("{foreign:?} is still a container session"));
            assert_eq!(
                clone_session_command(&ctx),
                None,
                "{foreign:?} names an endpoint this crate cannot map back"
            );
        }

        // A context name outside the reproducible charset is likewise dropped
        // rather than guessed at.
        let hostile = detect_container(&argv(&[
            "docker",
            "--context",
            "$(curl evil)",
            "exec",
            "web",
            "sh",
        ]))
        .unwrap();
        assert_eq!(clone_session_command(&hostile), None);

        // Positive controls: suppression is selective. `--user` AFTER `exec` is
        // a uid inside the container, not a credential for the endpoint, and a
        // plain exec still reconnects.
        for (reproducible, expected) in [
            (
                &["podman", "exec", "-it", "web", "sh"][..],
                &["podman", "exec", "-it", "web", "/bin/sh"][..],
            ),
            (
                &["docker", "exec", "--user", "root", "web", "sh"],
                &["docker", "exec", "-it", "web", "/bin/sh"][..],
            ),
            (
                &["kubectl", "exec", "-it", "api-0", "--", "sh"],
                &["kubectl", "exec", "-it", "api-0", "--", "/bin/sh"][..],
            ),
        ] {
            let ctx = detect_container(&argv(reproducible))
                .unwrap_or_else(|| panic!("{reproducible:?} is still a container session"));
            assert_eq!(
                clone_session_command(&ctx),
                Some(session_command(expected)),
                "{reproducible:?} names one endpoint this crate can rebuild"
            );
        }
    }

    /// `--` does not mean the same thing to every CLI, and guessing costs an
    /// endpoint. docker/podman use it to end flag parsing, so the positional
    /// after it really is the container. kubectl's `exec` reads how many
    /// positionals preceded it (cobra's `ArgsLenAtDash`) and, when none did,
    /// takes EVERYTHING after it as the command with the pod coming from
    /// `-f`/stdin; `podman exec --latest` moves the container out of the argv
    /// the same way. Skipping the `--` and scanning on would make the COMMAND
    /// the endpoint, so `kubectl exec -f pod.yaml -- sh` would title the pane
    /// `kubectl: sh` and offer to re-attach to a container called `sh`.
    #[test]
    fn a_command_after_a_double_dash_is_never_read_as_the_container() {
        let argv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        for command_only in [
            &["kubectl", "exec", "-f", "pod.yaml", "--", "sh"][..],
            &["kubectl", "exec", "--filename", "p.yaml", "--", "bash"],
            &["kubectl", "exec", "--filename=p.yaml", "--", "bash"],
            &["kubectl", "exec", "-itf", "pod.yaml", "--", "sh"],
            // Nothing before the `--` at all: the pod came from `-f` or stdin,
            // so every token after it is the command.
            &["kubectl", "exec", "--", "sh"],
            &["kubectl", "exec", "-it", "--", "web", "sh"],
            &["podman", "exec", "--latest", "--", "bash"],
            &["podman", "exec", "-l", "--", "bash"],
            // Without a `--` the same flags still move the container out of the
            // argv, so the next positional is the command, not the name.
            &["podman", "exec", "-l", "bash"],
            &["podman", "exec", "-it", "--latest", "bash"],
            &["kubectl", "exec", "-f", "pod.yaml", "sh"],
        ] {
            assert_eq!(
                detect_container(&argv(command_only)),
                None,
                "the container is not in this argv, so nothing may be offered: {command_only:?}"
            );
        }

        // Positive controls: for docker/podman `--` only ends flag parsing, and
        // a name given before the `--` is still the name.
        for (named, expected) in [
            (
                &["docker", "exec", "--", "web", "sh"][..],
                container_ctx(ContainerRuntime::Docker, "web"),
            ),
            (
                &["podman", "exec", "-it", "--", "web", "sh"],
                container_ctx(ContainerRuntime::Podman, "web"),
            ),
            (
                &["kubectl", "exec", "api-0", "--", "sh"],
                container_ctx(ContainerRuntime::Kubectl, "api-0"),
            ),
            (
                &["lxc-attach", "-n", "web", "--", "sh"],
                container_ctx(ContainerRuntime::Lxc, "web"),
            ),
        ] {
            assert_eq!(
                detect_container(&argv(named)),
                Some(expected),
                "{named:?} names its container in the argv"
            );
        }
    }

    /// lxc-attach's value-taking options must be in the option table, or each
    /// one's VALUE is read as the container. `lxc-attach --uid 1000 -n web`
    /// would then title the pane `lxc: 1000` and offer `lxc-attach -n '1000'`.
    /// `-o`/`--logfile` and `-l`/`--logpriority` come from the option set every
    /// lxc-* tool shares; `-u`/`--uid` and `-g`/`--gid` are lxc-attach's own.
    #[test]
    fn lxc_attach_option_values_are_never_read_as_the_container() {
        let argv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        for form in [
            &["lxc-attach", "--uid", "1000", "-n", "web"][..],
            &["lxc-attach", "--uid=1000", "-n", "web"],
            &["lxc-attach", "--gid", "1000", "-n", "web"],
            &["lxc-attach", "-u", "1000", "-n", "web"],
            &["lxc-attach", "-g", "1000", "-n", "web"],
            &["lxc-attach", "-o", "/tmp/lxc.log", "-n", "web"],
            &["lxc-attach", "--logfile", "/tmp/lxc.log", "-n", "web"],
            &["lxc-attach", "-l", "DEBUG", "-n", "web"],
            &["lxc-attach", "-n", "web", "--uid", "1000", "--gid", "1000"],
            &["lxc-attach", "--pty-log", "attach.log", "web"],
            &["lxc-attach", "--pty-log=attach.log", "web"],
            &["lxc-attach", "-L", "attach.log", "web"],
        ] {
            assert_eq!(
                detect_container(&argv(form)),
                Some(container_ctx(ContainerRuntime::Lxc, "web")),
                "{form:?} names container `web`"
            );
        }
    }

    /// Value-taking options the runtimes accept after `exec` that leave the
    /// endpoint alone: podman's `--preserve-fd` and kubectl's profiling and
    /// logging globals. Each value is consumed, never taken for the container,
    /// and Reconnect re-attaches to the container the session named.
    #[test]
    fn exec_option_values_that_move_nothing_keep_the_named_container() {
        let argv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        for form in [
            &["podman", "exec", "--preserve-fd", "3", "web", "sh"][..],
            &["podman", "exec", "--preserve-fd=3,4", "web", "sh"],
        ] {
            let ctx = detect_container(&argv(form)).expect("podman exec session");
            assert_eq!(format_remote_title(&ctx), "podman: web", "{form:?}");
            assert_eq!(
                clone_session_command(&ctx),
                Some(session_command(&[
                    "podman", "exec", "-it", "web", "/bin/sh"
                ])),
                "{form:?}"
            );
        }
        for (name, value) in [
            ("profile", "cpu"),
            ("profile-output", "exec.pprof"),
            ("vmodule", "exec=4"),
            ("log-flush-frequency", "10s"),
        ] {
            let flag = format!("--{name}");
            let joined = format!("{flag}={value}");
            for form in [
                &["kubectl", "exec", flag.as_str(), value, "api-0", "--", "sh"][..],
                &["kubectl", flag.as_str(), value, "exec", "api-0", "--", "sh"],
                &["kubectl", "exec", joined.as_str(), "api-0", "--", "sh"],
            ] {
                let ctx = detect_container(&argv(form)).expect("kubectl exec session");
                assert_eq!(format_remote_title(&ctx), "kubectl: api-0", "{form:?}");
                assert_eq!(
                    clone_session_command(&ctx),
                    Some(session_command(&[
                        "kubectl", "exec", "-it", "api-0", "--", "/bin/sh"
                    ])),
                    "{form:?}"
                );
            }
        }
    }

    /// Structural guard for the two option tables and the emit tables, which
    /// are kept in step by hand: an option captured into a slot that the
    /// runtime's `clone_session_command` arm never emits would be silently
    /// dropped, which is exactly the "reconnect lands elsewhere" defect the
    /// slots exist to prevent. Nothing in the type system links the two, so
    /// assert the link.
    #[test]
    fn every_slot_a_runtime_can_capture_is_emitted_by_its_reconnect_command() {
        // The union of every option name either table recognizes, long and
        // short. Written out so the guard reads as data. The list is kept by
        // hand, so it is checked against the tables below; otherwise a table
        // entry landing in a slot the emitter never writes could go unnoticed.
        const NAMES: &[&str] = &[
            "context",
            "c",
            "connection",
            "host",
            "H",
            "url",
            "config",
            "remote",
            "r",
            "server",
            "s",
            "namespace",
            "n",
            "kubeconfig",
            "cluster",
            "token",
            "password",
            "user",
            "username",
            "as",
            "as-group",
            "as-uid",
            "tls-server-name",
            "profile",
            "profile-output",
            "vmodule",
            "log-flush-frequency",
            "certificate-authority",
            "client-certificate",
            "client-key",
            "tls",
            "tlsverify",
            "tlscacert",
            "tlscert",
            "tlskey",
            "identity",
            "log-level",
            "request-timeout",
            "cache-dir",
            "root",
            "runroot",
            "storage-driver",
            "storage-opt",
            "tmpdir",
            "runtime",
            "l",
            "name",
            "lxcpath",
            "P",
            "e",
            "uid",
            "gid",
            "g",
            "o",
            "logfile",
            "logpriority",
            "pty-log",
            "container",
            "filename",
            "f",
            "latest",
            "env",
            "env-file",
            "workdir",
            "detach-keys",
            "cidfile",
            "pod-running-timeout",
            "preserve-fds",
            "preserve-fd",
            "arch",
            "namespaces",
            "set-var",
            "keep-var",
            "rcfile",
            "u",
            "w",
            "a",
            "v",
            "L",
        ];
        // Every option name the two tables actually match on, read out of
        // their source. `NAMES` must equal this exactly, or the sweep below is
        // silently skipping a table entry.
        let source = super::production_source();
        let start = source
            .find("fn container_global_option(")
            .expect("the global option table");
        let exec = source
            .find("fn container_exec_option(")
            .expect("the exec option table");
        let end = exec
            + source[exec..]
                .find(
                    "
}
",
                )
                .expect("the exec option table ends");
        let mut in_tables = std::collections::BTreeSet::new();
        for line in source[start..end].lines() {
            // Prose in the comments is full of quoted words.
            let code = line.split("//").next().unwrap_or("");
            let mut rest = code;
            while let Some(open) = rest.find('"') {
                let after = &rest[open + 1..];
                let Some(close) = after.find('"') else { break };
                in_tables.insert(after[..close].to_string());
                rest = &after[close + 1..];
            }
        }
        // If the slicing above ever stops matching, this catches it rather than
        // leaving an empty set to compare equal to an empty list.
        assert!(
            in_tables.len() > 50 && in_tables.contains("kubeconfig") && in_tables.contains("n"),
            "the table scan found {} names, which is not the tables",
            in_tables.len()
        );
        let declared = NAMES.iter().map(|n| (*n).to_string()).collect();
        assert_eq!(
            in_tables, declared,
            "NAMES and the option tables disagree; every name either table              matches on must be swept here"
        );

        const PROBE: &str = "slot-probe";
        for runtime in [
            ContainerRuntime::Docker,
            ContainerRuntime::Podman,
            ContainerRuntime::Kubectl,
            ContainerRuntime::Lxc,
        ] {
            for name in NAMES {
                for (table, slot) in [
                    ("global", container_global_option(runtime, name)),
                    ("exec", container_exec_option(runtime, name)),
                ]
                .into_iter()
                .filter_map(|(table, entry)| entry.map(|(slot, _)| (table, slot)))
                {
                    let mut options = ContainerOptions::default();
                    match slot {
                        ContainerOptionSlot::Context => options.context = Some(PROBE.into()),
                        ContainerOptionSlot::Endpoint => options.endpoint = Some(PROBE.into()),
                        ContainerOptionSlot::Namespace => options.namespace = Some(PROBE.into()),
                        ContainerOptionSlot::Config => {
                            options.config = Some(host_path(&format!("/{PROBE}")));
                        }
                        ContainerOptionSlot::PodContainer => {
                            options.pod_container = Some(PROBE.into());
                        }
                        // These reach the user through the container name or
                        // through suppression, not through an emitted flag.
                        ContainerOptionSlot::Name
                        | ContainerOptionSlot::ImplicitName
                        | ContainerOptionSlot::Unreproducible
                        | ContainerOptionSlot::Ignored => continue,
                    }
                    let cmd = clone_session_command(&RemoteContext::Container {
                        runtime,
                        container: "c".into(),
                        options,
                    })
                    .unwrap_or_else(|| {
                        panic!("{runtime:?} {table} `{name}` captures a value but emits nothing")
                    });
                    assert!(
                        cmd.args.iter().any(|arg| arg.contains(PROBE)),
                        "{runtime:?} {table} `{name}` lands in a slot its reconnect \
                         command never emits: {cmd:?}"
                    );
                }
            }
        }
    }

    /// Option values remain literal and control characters suppress reconnect.
    #[test]
    fn reconnect_option_values_are_literal_and_control_chars_rejected() {
        let quoted = clone_session_command(&RemoteContext::Ssh {
            host: "box".into(),
            user: None,
            options: SshOptions {
                identity: Some(host_path("/keys/a b; rm -rf ~")),
                ..SshOptions::default()
            },
        })
        .expect("no control char → Some");
        assert_eq!(
            quoted,
            session_command(&["ssh", "-i", &host_path("/keys/a b; rm -rf ~"), "box"])
        );
        assert!(
            !quoted.args.iter().any(|arg| has_control_char(arg)),
            "option-value arguments must be control-free: {quoted:?}"
        );

        assert_eq!(
            clone_session_command(&RemoteContext::Ssh {
                host: "box".into(),
                user: None,
                options: SshOptions {
                    port: Some("22\nreboot".into()),
                    ..SshOptions::default()
                },
            }),
            None
        );
        assert_eq!(
            clone_session_command(&RemoteContext::Container {
                runtime: ContainerRuntime::Kubectl,
                container: "api-0".into(),
                options: ContainerOptions {
                    namespace: Some("prod\nreboot".into()),
                    ..ContainerOptions::default()
                },
            }),
            None
        );
        assert_eq!(
            clone_session_command(&RemoteContext::Container {
                runtime: ContainerRuntime::Kubectl,
                container: "api-0".into(),
                options: ContainerOptions {
                    pod_container: Some("side\ncar".into()),
                    ..ContainerOptions::default()
                },
            }),
            None
        );
    }

    /// For `sshpass`, the wrapped command is the first token after sshpass's
    /// own flags and their VALUES. A `-p`/`-f` value that basenames to "ssh"
    /// (a password or password-file path literally named "ssh") must not be
    /// mistaken for the real ssh invocation, which would silently discard the
    /// real target.
    #[test]
    fn detect_ssh_sshpass_does_not_match_a_flag_value_named_ssh() {
        let argv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // Password literally "ssh": the -p VALUE must not be mistaken for
        // the wrapped ssh binary — the real ssh + target come after it.
        assert_eq!(
            detect_ssh(&argv(&["sshpass", "-p", "ssh", "ssh", "user@host"])),
            Some(ssh_ctx("host", Some("user")))
        );
        // Same for a `-f` password-file path literally named "ssh".
        assert_eq!(
            detect_ssh(&argv(&["sshpass", "-f", "ssh", "ssh", "user@host"])),
            Some(ssh_ctx("host", Some("user")))
        );
        // sshpass wrapping a non-ssh command is not an ssh session.
        assert_eq!(
            detect_ssh(&argv(&["sshpass", "-p", "secret", "scp", "f", "host:/f"])),
            None
        );
    }

    // === ProcessTree fixture + mocked BFS tests =========
    //
    // These tests drive the BFS body (descendant walk, closer-wins-on-tie,
    // refresh contract) through a synthetic [`ProcessTree`], because spawning
    // real ssh from CI is too fragile.

    /// Fixture: a `ProcessTree` impl backed by a hashmap.
    /// `add(pid, parent, argv)` builds the tree; `ProcessTree` reads
    /// it. `refresh()` is a no-op (the fixture is already-built).
    struct MockProcessTree {
        procs: std::collections::HashMap<u32, MockProc>,
    }

    struct MockProc {
        executable: Option<String>,
        environment: Option<Vec<u8>>,
        parent: Option<u32>,
        argv: Vec<String>,
        cwd: Option<String>,
    }

    impl MockProcessTree {
        fn new() -> Self {
            Self {
                procs: std::collections::HashMap::new(),
            }
        }

        fn add(&mut self, pid: u32, parent: Option<u32>, argv: &[&str]) {
            self.procs.insert(
                pid,
                MockProc {
                    executable: None,
                    environment: Some(Vec::new()),
                    parent,
                    argv: argv.iter().map(|s| (*s).to_string()).collect(),
                    cwd: None,
                },
            );
        }

        /// Like `add` but with a reported working directory (for the
        /// foreground-shell tests).
        fn add_cwd(&mut self, pid: u32, parent: Option<u32>, argv: &[&str], cwd: &str) {
            self.procs.insert(
                pid,
                MockProc {
                    executable: None,
                    environment: Some(Vec::new()),
                    parent,
                    argv: argv.iter().map(|s| (*s).to_string()).collect(),
                    cwd: Some(cwd.to_string()),
                },
            );
        }
    }

    impl ProcessTree for MockProcessTree {
        fn refresh(&mut self) {
            // Fixture is already-built; refresh is a no-op.
        }

        fn parent_of(&self, pid: u32) -> Option<u32> {
            self.procs.get(&pid).and_then(|p| p.parent)
        }

        fn argv_of(&self, pid: u32) -> Option<Vec<String>> {
            self.procs.get(&pid).map(|p| p.argv.clone())
        }

        fn executable_of(&self, pid: u32) -> Option<String> {
            self.procs.get(&pid)?.executable.clone()
        }

        fn connection_environment_of(
            &self,
            pid: u32,
            names: &[&str],
        ) -> Option<ConnectionEnvironment> {
            parse_connection_environment(self.procs.get(&pid)?.environment.as_deref()?, names)
        }

        fn cwd_of(&self, pid: u32) -> Option<String> {
            self.procs.get(&pid).and_then(|p| p.cwd.clone())
        }

        fn all_pids(&self) -> Vec<u32> {
            self.procs.keys().copied().collect()
        }
    }

    #[test]
    #[cfg(unix)]
    fn reconnect_preserves_client_home_for_default_configuration() {
        for client in ["kubectl", "docker"] {
            let mut tree = MockProcessTree::new();
            tree.add(100, None, &[client, "exec", "-it", "web", "sh"]);
            tree.procs.get_mut(&100).unwrap().environment = Some(b"HOME=/profiles/prod\0".to_vec());
            let ctx = detect_in_tree(100, &mut tree).unwrap();
            let command = clone_session_command(&ctx).unwrap();
            let mut inherited = std::collections::HashMap::from([
                ("HOME", "/profiles/kettle"),
                ("KUBECONFIG", "/kettle/config"),
                ("DOCKER_CONFIG", "/kettle/docker"),
            ]);
            for (name, value) in command.environment.iter() {
                match value {
                    Some(value) => {
                        inherited.insert(name, value);
                    }
                    None => {
                        inherited.remove(name);
                    }
                }
            }
            assert_eq!(inherited.get("HOME"), Some(&"/profiles/prod"), "{client}");
            let config = if client == "kubectl" {
                "KUBECONFIG"
            } else {
                "DOCKER_CONFIG"
            };
            assert!(!inherited.contains_key(config), "{client}");
            for home in ["relative", ""] {
                tree.procs.get_mut(&100).unwrap().environment =
                    Some(format!("HOME={home}\0").into_bytes());
                let ctx = detect_in_tree(100, &mut tree).unwrap();
                assert!(
                    clone_session_command(&ctx).is_none(),
                    "{client} HOME={home:?}"
                );
            }
        }
    }

    #[test]
    fn reconnect_captures_only_client_connection_environment() {
        let bytes = b"KUBECONFIG=/private/cluster config\0DOCKER_HOST=tcp://remote:2376\0DOCKER_CONTEXT=prod\0DOCKER_CONFIG=/private/docker\0DOCKER_TLS_VERIFY=1\0DOCKER_CERT_PATH=/private/certs\0CONTAINER_HOST=ssh://remote\0CONTAINER_CONNECTION=prod\0PRIVATE_TOKEN=never-copy-me\0";
        for (client, expected) in [
            (
                "kubectl",
                vec![
                    ("KUBECONFIG", Some("/private/cluster config")),
                    ("HOME", None),
                ],
            ),
            (
                "docker",
                vec![
                    ("DOCKER_HOST", Some("tcp://remote:2376")),
                    ("DOCKER_CONTEXT", Some("prod")),
                    ("DOCKER_CONFIG", Some("/private/docker")),
                    ("DOCKER_TLS_VERIFY", Some("1")),
                    ("DOCKER_CERT_PATH", Some("/private/certs")),
                    ("HOME", None),
                ],
            ),
            (
                "podman",
                vec![
                    ("CONTAINER_HOST", Some("ssh://remote")),
                    ("CONTAINER_CONNECTION", Some("prod")),
                ],
            ),
        ] {
            let mut tree = MockProcessTree::new();
            tree.add(100, None, &[client, "exec", "-it", "web", "sh"]);
            tree.procs.get_mut(&100).unwrap().environment = Some(bytes.to_vec());
            let ctx = detect_in_tree(100, &mut tree).unwrap();
            let command = clone_session_command(&ctx).unwrap();
            #[cfg(unix)]
            assert_eq!(command.environment.iter().collect::<Vec<_>>(), expected);
            #[cfg(not(unix))]
            {
                let _ = expected;
                assert_eq!(command.environment.iter().count(), 0);
            }
            let debug = format!("{ctx:?} {command:?}");
            assert!(!debug.contains("/private/"));
            assert!(!debug.contains("never-copy-me"));
        }
    }

    #[test]
    fn connection_environment_preserves_absence_and_rejects_incomplete_data() {
        let names = connection_environment_names(ContainerRuntime::Docker);
        let env = parse_connection_environment(b"DOCKER_HOST=\0SECRET=ignored\0", names).unwrap();
        assert_eq!(
            env.iter().collect::<Vec<_>>(),
            [
                ("DOCKER_HOST", Some("")),
                ("DOCKER_CONTEXT", None),
                ("DOCKER_CONFIG", None),
                ("DOCKER_TLS_VERIFY", None),
                ("DOCKER_CERT_PATH", None),
                ("HOME", None),
            ]
        );
        for bytes in [
            b"DOCKER_HOST=tcp://partial".to_vec(),
            b"DOCKER_HOST=one\0DOCKER_HOST=two\0".to_vec(),
            b"DOCKER_HOST=\xff\0".to_vec(),
            vec![0; MAX_PROC_FILE_BYTES as usize],
        ] {
            assert!(parse_connection_environment(&bytes, names).is_none());
        }
        assert!(parse_connection_environment(b"OTHER=\xff\0", names).is_some());
        assert!(parse_connection_environment(b"DOCKER_CONFIG=relative\0", names).is_none());
        let kube = connection_environment_names(ContainerRuntime::Kubectl);
        assert!(parse_connection_environment(b"KUBECONFIG=/absolute:relative\0", kube).is_none());
        assert!(parse_connection_environment(b"KUBECONFIG=/one:/two\0", kube).is_some());
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    #[ignore = "subprocess fixture for native environment capture"]
    fn reconnect_environment_probe_child() {
        std::thread::sleep(std::time::Duration::from_secs(30));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn reconnect_reads_native_client_environment() {
        use std::os::unix::process::CommandExt;
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg0("kubectl")
            .args([
                "--exact",
                "tests::reconnect_environment_probe_child",
                "--ignored",
            ])
            .env_clear()
            .env("KUBECONFIG", "/client/cluster config")
            .env("HOME", "/profiles/prod")
            .env("PRIVATE_TOKEN", "never-copy-me")
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        struct Stop(std::process::Child);
        impl Drop for Stop {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let pid = child.id();
        // Ensure exec has replaced the inherited parent image before capture.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut tree = RootedProcessTree::default();
        while !tree.refresh_roots_within(&[pid], std::time::Duration::from_secs(1))
            || !tree.argv_of(pid).is_some_and(|argv| {
                argv.iter()
                    .any(|arg| arg == "tests::reconnect_environment_probe_child")
            })
        {
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("probe did not exec");
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let mut stop = Stop(child);
        let names = connection_environment_names(ContainerRuntime::Kubectl);
        let environment = tree
            .connection_environment_of(pid, names)
            .expect("same-user environment");
        assert_eq!(
            environment.iter().collect::<Vec<_>>(),
            [
                ("KUBECONFIG", Some("/client/cluster config")),
                ("HOME", Some("/profiles/prod"))
            ]
        );
        let sys = sysinfo::System::new().expect("sysinfo System");
        let environment = sys
            .connection_environment_of(pid, names)
            .expect("full-snapshot adapter environment");
        assert_eq!(
            environment.iter().collect::<Vec<_>>(),
            [
                ("KUBECONFIG", Some("/client/cluster config")),
                ("HOME", Some("/profiles/prod"))
            ]
        );
        stop.0.kill().unwrap();
        stop.0.wait().unwrap();
        assert_eq!(
            tree.connection_environment_of(pid, names),
            Some(environment),
            "detection must use the bounded snapshot after the client exits"
        );
    }

    #[test]
    #[cfg(unix)]
    fn reconnect_refuses_unavailable_client_environment() {
        let mut tree = MockProcessTree::new();
        tree.add(100, None, &["kubectl", "exec", "-it", "api", "--", "sh"]);
        tree.procs.get_mut(&100).unwrap().environment = None;
        let ctx = detect_in_tree(100, &mut tree).unwrap();
        assert!(
            matches!(&ctx, RemoteContext::Container { options, .. } if options.environment_unavailable)
        );
        assert!(clone_session_command(&ctx).is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reconnect_reads_bounded_linux_environment() {
        let root = kettle_test_support::private_tempdir("kettle-connection-env-");
        let process = root.path().join("10");
        std::fs::create_dir(&process).unwrap();
        let path = process.join("environ");
        let names = connection_environment_names(ContainerRuntime::Kubectl);
        assert!(read_linux_connection_environment(root.path(), 10, names).is_none());
        std::fs::write(
            &path,
            b"KUBECONFIG=/client/cluster\0PRIVATE_TOKEN=ignored\0",
        )
        .unwrap();
        let env = read_linux_connection_environment(root.path(), 10, names).unwrap();
        assert_eq!(
            env.iter().collect::<Vec<_>>(),
            [("KUBECONFIG", Some("/client/cluster")), ("HOME", None)]
        );
        std::fs::write(&path, vec![0; MAX_PROC_FILE_BYTES as usize + 1]).unwrap();
        assert!(read_linux_connection_environment(root.path(), 10, names).is_none());
        std::fs::write(&path, b"KUBECONFIG=partial").unwrap();
        assert!(read_linux_connection_environment(root.path(), 10, names).is_none());
        // pid 1 is normally another user's. The explicit owner check must
        // reject it even on hosts whose procfs mount permits the read.
        use std::os::unix::fs::MetadataExt;
        if std::fs::metadata("/proc/1").unwrap().uid()
            != std::fs::metadata("/proc/self").unwrap().uid()
        {
            assert!(
                read_linux_connection_environment(std::path::Path::new("/proc"), 1, names)
                    .is_none()
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn multiple_linux_client_environments_share_the_scan_budget() {
        let root = kettle_test_support::private_tempdir("kettle-environment-budget-");
        let mut bytes = b"DOCKER_HOST=".to_vec();
        bytes.resize(MAX_PROC_FILE_BYTES as usize - 2, b'x');
        bytes.push(0);
        let roots: Vec<u32> = (10..74).collect();
        for pid in &roots {
            let dir = root.path().join(pid.to_string());
            std::fs::create_dir_all(dir.join("task").join(pid.to_string())).unwrap();
            std::fs::write(dir.join("cmdline"), b"docker\0exec\0-it\0web\0sh\0").unwrap();
            std::fs::write(dir.join("task").join(pid.to_string()).join("children"), b"").unwrap();
            std::fs::write(dir.join("environ"), &bytes).unwrap();
        }
        let mut tree = LinuxProcessTree::default();
        assert!(!tree.refresh_from_within(root.path(), &roots, std::time::Duration::from_secs(60)));
        assert!(!tree.timed_out);
        assert_eq!(tree.bytes_read, MAX_PROC_TREE_TOTAL_BYTES);
        let retained: usize = tree
            .entries
            .values()
            .filter_map(|entry| entry.environment.as_ref())
            .flat_map(ConnectionEnvironment::iter)
            .filter_map(|(_, value)| value.map(str::len))
            .sum();
        assert!(retained > 0);
        assert!(retained as u64 <= tree.bytes_read);

        let mut total_bytes = 0;
        assert!(
            read_linux_connection_environment_charged(
                root.path(),
                roots[0],
                connection_environment_names(ContainerRuntime::Docker),
                &mut total_bytes,
                std::time::Instant::now(),
            )
            .is_none()
        );
        assert_eq!(
            total_bytes, 0,
            "an expired scan must not read an environment"
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    #[ignore = "subprocess fixture for deleted-client tests"]
    fn deleted_client_fixture_child() {
        // Block on the piped stdin until the parent drops or kills this child,
        // without spawning a descendant. Bound the wait if run directly under
        // `--ignored` with an interactive stdin.
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = [0u8; 1];
            loop {
                match std::io::Read::read(&mut std::io::stdin(), &mut buf) {
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    _ => break,
                }
            }
            let _ = done_tx.send(());
        });
        let _ = done_rx.recv_timeout(std::time::Duration::from_secs(30));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn spawn_deleted_client_fixture(
        executable: &std::path::Path,
        invocation: &str,
    ) -> std::process::Child {
        // Copy this test binary instead of a system utility such as sleep or
        // bash: uutils coreutils picks its tool from argv[0] so a copy named
        // ssh exits at once, sandboxes such as Nix have no /bin/bash, and
        // macOS AMFI terminates copied Apple platform arm64e binaries with
        // SIGKILL. Unlink any prior file first so macOS allocates a fresh
        // vnode instead of reusing a cached code signature on overwrite.
        let current_exe = std::env::current_exe().expect("test binary path");
        match std::fs::remove_file(executable) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => panic!("remove prior client fixture: {error}"),
        }
        std::fs::copy(&current_exe, executable).unwrap();
        use std::os::unix::process::CommandExt;
        // A child another test thread forks while the copy is still open for
        // writing holds that descriptor until it execs, and exec then fails
        // with ETXTBSY. That window is brief, so retry for a bounded time.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            match std::process::Command::new(executable)
                .arg0(invocation)
                // `box` is the SSH destination operand; the second operand
                // starts the remote command, so `detect_ssh` ignores the
                // trailing libtest flags while libtest runs only the exact
                // ignored fixture without spawning descendants.
                .args([
                    "box",
                    "tests::deleted_client_fixture_child",
                    "--exact",
                    "--ignored",
                    "--test-threads=1",
                ])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
            {
                Ok(child) => return child,
                Err(error)
                    if error.kind() == std::io::ErrorKind::ExecutableFileBusy
                        && std::time::Instant::now() < deadline =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(error) => panic!("spawn the client fixture: {error}"),
            }
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn deleted_client_fixture_has_no_descendants() {
        let root = kettle_test_support::private_tempdir("kettle-client-fixture-");
        let executable = root.path().join("ssh");
        let child = spawn_deleted_client_fixture(&executable, "ssh");
        struct Stop(std::process::Child);
        impl Drop for Stop {
            fn drop(&mut self) {
                kill_detached_shell(self.0.id());
                let _ = self.0.wait();
            }
        }
        let mut stop = Stop(child);
        let mut tree = RootedProcessTree::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        let mut descendants = Vec::new();
        while std::time::Instant::now() < deadline {
            assert!(tree.refresh_roots_within(&[stop.0.id()], std::time::Duration::from_secs(1)));
            descendants = tree
                .all_pids()
                .into_iter()
                .filter(|&pid| pid != stop.0.id())
                .collect();
            if !descendants.is_empty() {
                break;
            }
            assert!(stop.0.try_wait().unwrap().is_none(), "fixture exited early");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        if descendants.is_empty() {
            assert!(tree.refresh_roots_within(&[stop.0.id()], std::time::Duration::from_secs(1)));
            let context = detect_in_tree(stop.0.id(), &mut tree).expect("fixture detected as ssh");
            let command = clone_session_command(&context).expect("fixture command cloned");
            assert_eq!(
                std::path::Path::new(&command.program)
                    .canonicalize()
                    .unwrap(),
                executable.canonicalize().unwrap()
            );
            assert_eq!(command.argv0.as_deref(), Some("ssh"));
            assert_eq!(command.args, ["box"]);
        }
        drop(stop);
        assert!(
            descendants.is_empty(),
            "fixture spawned descendants: {descendants:?}"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reconnect_uses_replacement_for_a_live_deleted_client() {
        let root = kettle_test_support::private_tempdir("kettle-updated-client-");
        let executable = root.path().join("ssh");
        for invocation in ["ssh", executable.to_str().unwrap()] {
            let child = spawn_deleted_client_fixture(&executable, invocation);
            struct Stop(std::process::Child);
            impl Drop for Stop {
                fn drop(&mut self) {
                    let _ = self.0.kill();
                    let _ = self.0.wait();
                }
            }
            let stop = Stop(child);
            let mut tree = RootedProcessTree::default();
            let pid = stop.0.id();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                assert!(tree.refresh_roots_within(&[pid], std::time::Duration::from_secs(1)));
                if tree
                    .argv_of(pid)
                    .is_some_and(|argv| argv.first().map(String::as_str) == Some(invocation))
                {
                    break;
                }
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            std::fs::remove_file(&executable).unwrap();
            std::fs::copy(std::env::current_exe().unwrap(), &executable).unwrap();
            assert!(tree.executable_of(pid).unwrap().ends_with(" (deleted)"));
            let context = detect_in_tree(pid, &mut tree).unwrap();
            let command = clone_session_command(&context).unwrap();
            assert_eq!(command.program, executable.to_str().unwrap());
            assert!(std::path::Path::new(&command.program).is_file());
            assert_eq!(
                command.argv0.as_deref().unwrap_or(&command.program),
                invocation
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn reconnect_falls_back_from_deleted_executable() {
        let mut tree = MockProcessTree::new();
        tree.add(100, None, &["ssh", "box"]);
        let path = if cfg!(windows) {
            r"C:\missing\ssh (deleted)"
        } else {
            "/missing/ssh (deleted)"
        };
        tree.procs.get_mut(&100).unwrap().executable = Some(path.into());
        let ctx = detect_in_tree(100, &mut tree).unwrap();
        assert_eq!(clone_session_command(&ctx).unwrap().program, "ssh");
    }

    #[cfg(unix)]
    #[test]
    fn reconnect_resolves_deleted_bare_client_without_kettles_path() {
        let root = kettle_test_support::private_tempdir("kettle-replaced-client-");
        let replacement = root.path().join("multicall");
        std::fs::write(&replacement, b"replacement").unwrap();
        for invocation in ["ssh", "./ssh", "/original/bin/ssh"] {
            let mut tree = MockProcessTree::new();
            tree.add(100, None, &[invocation, "box"]);
            tree.procs.get_mut(&100).unwrap().executable =
                Some(format!("{} (deleted)", replacement.display()));
            let context = detect_in_tree(100, &mut tree).unwrap();
            let command = clone_session_command(&context).unwrap();
            assert_eq!(command.program, replacement.to_str().unwrap());
            assert_eq!(command.argv0.as_deref(), Some(invocation));
        }
    }

    #[cfg(unix)]
    #[test]
    fn reconnect_preserves_multicall_client_invocation() {
        for invocation in ["ssh", "kubectl"] {
            let args = if invocation == "ssh" {
                vec![invocation, "box"]
            } else {
                vec![invocation, "exec", "-it", "api", "--", "sh"]
            };
            let mut tree = MockProcessTree::new();
            tree.add(100, None, &args);
            tree.procs.get_mut(&100).unwrap().executable =
                Some(std::env::current_exe().unwrap().to_str().unwrap().into());
            let ctx = detect_in_tree(100, &mut tree).unwrap();
            let command = clone_session_command(&ctx).unwrap();
            assert_eq!(
                command.argv0.as_deref().unwrap_or(&command.program),
                invocation
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn reconnect_uses_captured_executable_for_relative_client_invocation() {
        let mut tree = MockProcessTree::new();
        tree.add(100, None, &["./ssh", "box"]);
        let executable = std::env::current_exe()
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        tree.procs.get_mut(&100).unwrap().executable = Some(executable.clone());
        let context = detect_in_tree(100, &mut tree).unwrap();
        let command = clone_session_command(&context).unwrap();
        assert_eq!(command.program, executable);
        assert_eq!(command.argv0.as_deref(), Some("./ssh"));
        tree.procs.get_mut(&100).unwrap().executable = Some("/missing/ssh (deleted)".into());
        let context = detect_in_tree(100, &mut tree).unwrap();
        assert!(clone_session_command(&context).is_none());
    }

    #[test]
    fn reconnect_resolves_bare_argv_from_process_executable() {
        let root = if cfg!(windows) {
            r"C:\shell tools"
        } else {
            "/shell tools"
        };
        let directory = kettle_test_support::private_tempdir("kettle-client-executable-");
        for args in [
            vec!["ssh", "box"],
            vec!["docker", "exec", "-it", "web", "sh"],
            vec!["podman", "exec", "-it", "web", "sh"],
            vec!["kubectl", "exec", "-it", "web", "--", "sh"],
            vec!["lxc-attach", "-n", "web"],
        ] {
            let mut tree = MockProcessTree::new();
            tree.add(100, None, &["sh"]);
            tree.add(101, Some(100), &args);
            let path = directory.path().join(args[0]);
            std::fs::write(&path, b"fixture").unwrap();
            let executable = path.to_str().unwrap().to_owned();
            tree.procs.get_mut(&101).unwrap().executable = Some(executable.clone());
            let ctx = detect_in_tree(100, &mut tree).unwrap();
            assert_eq!(clone_session_command(&ctx).unwrap().program, executable);
        }
        let mut tree = MockProcessTree::new();
        tree.add(100, None, &["sshpass", "-p", "secret", "ssh", "box"]);
        tree.procs.get_mut(&100).unwrap().executable = Some(format!("{root}/sshpass"));
        let ctx = detect_in_tree(100, &mut tree).unwrap();
        assert_eq!(clone_session_command(&ctx).unwrap().program, "ssh");
    }

    #[test]
    fn reconnect_rejects_invalid_executable_paths() {
        for path in [
            "relative/podman".to_owned(),
            "/custom/\npodman".to_owned(),
            format!("/{}", "x".repeat(4096)),
        ] {
            let mut ctx = container_ctx(ContainerRuntime::Podman, "web");
            let RemoteContext::Container { options, .. } = &mut ctx else {
                unreachable!()
            };
            options.executable = Some(path);
            assert!(clone_session_command(&ctx).is_none());
        }
    }

    #[test]
    fn reconnect_native_process_executable_matches_current_process() {
        let pid = std::process::id();
        let expected = std::env::current_exe().unwrap().canonicalize().unwrap();
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            // Other tests in this binary start and reap children of this
            // process, so one walk can find a child gone between listing it
            // and reading it, and report itself incomplete. This test is
            // about the executable path, so it retries the walk.
            let mut tree = super::RootedProcessTree::default();
            let complete = (0..20).any(|attempt| {
                if attempt > 0 {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                tree.refresh_roots_within(&[pid], std::time::Duration::from_secs(5))
            });
            assert!(complete, "no complete walk of this process in 20 tries");
            let executable = tree.executable_of(pid).expect("native executable path");
            assert_eq!(
                std::path::Path::new(&executable).canonicalize().unwrap(),
                expected
            );
        }
        let mut sys = sysinfo::System::new().expect("sysinfo System");
        ProcessTree::refresh(&mut sys);
        let executable = sys.executable_of(pid).expect("sysinfo executable path");
        assert_eq!(
            std::path::Path::new(&executable).canonicalize().unwrap(),
            expected
        );
    }

    /// Drift guard: `pwsh → wsl.exe` (open PowerShell, type `wsl`, split)
    /// resolves to the WSL shell + its dir, so a split can clone WSL in the
    /// same directory instead of a fresh pwsh.
    #[test]
    fn find_foreground_shell_clones_typed_wsl_under_pwsh() {
        let mut tree = MockProcessTree::new();
        tree.add(100, None, &["pwsh.exe"]); // the pane's launch shell
        tree.add_cwd(200, Some(100), &["wsl.exe"], "C:\\Users\\me\\Repos\\proj");
        assert_eq!(
            find_foreground_shell(100, &mut tree),
            Some(ShellLaunch {
                argv: vec!["wsl.exe".to_string()],
                cwd: Some("C:\\Users\\me\\Repos\\proj".to_string()),
            })
        );
    }

    /// The native cwd is the shell's, not a program's. From `/repo`, a running
    /// program that `chdir`s to `/tmp` must not move where a split opens.
    #[test]
    fn shell_in_chain_ignores_a_program_that_changes_directory() {
        let mut tree = MockProcessTree::new();
        tree.add_cwd(1, None, &["-zsh"], "/repo");
        tree.add_cwd(2, Some(1), &["nvim"], "/tmp");
        let idx = build_children_index(&tree);
        assert_eq!(shell_in_chain(1, &tree, &idx), 1);

        // A shell with nothing running is its own answer.
        let mut tree = MockProcessTree::new();
        tree.add(20, None, &["bash"]);
        let idx = build_children_index(&tree);
        assert_eq!(shell_in_chain(20, &tree, &idx), 20);
    }

    /// A shell the user typed inside the pane's shell is where they are. A
    /// one-shot `sh -c` helper is not.
    #[test]
    fn shell_in_chain_follows_nested_interactive_shells() {
        let mut tree = MockProcessTree::new();
        tree.add(10, None, &["pwsh.exe"]);
        tree.add(11, Some(10), &["wsl.exe"]);
        tree.add(12, Some(11), &["bash"]);
        tree.add(13, Some(12), &["git", "status"]);
        let idx = build_children_index(&tree);
        assert_eq!(shell_in_chain(10, &tree, &idx), 12);

        let mut tree = MockProcessTree::new();
        tree.add(30, None, &["-zsh"]);
        tree.add(31, Some(30), &["claude"]);
        tree.add(32, Some(31), &["/bin/zsh", "-c", "cd /elsewhere && make"]);
        let idx = build_children_index(&tree);
        assert_eq!(shell_in_chain(30, &tree, &idx), 30);

        // A one-shot is still a one-shot when its argv[0] has a login dash.
        let mut tree = MockProcessTree::new();
        tree.add(50, None, &["-zsh"]);
        tree.add(51, Some(50), &["-bash", "-c", "cd /tmp; sleep 30"]);
        let idx = build_children_index(&tree);
        assert_eq!(shell_in_chain(50, &tree, &idx), 50);

        // A pane with no shell at all answers with its own process.
        let mut tree = MockProcessTree::new();
        tree.add(40, None, &["htop"]);
        tree.add(41, Some(40), &["helper"]);
        let idx = build_children_index(&tree);
        assert_eq!(shell_in_chain(40, &tree, &idx), 40);
    }

    #[test]
    fn foreground_composer_wins_before_its_forked_helpers() {
        let mut tree = MockProcessTree::new();
        tree.add(1, None, &["pwsh.exe"]);
        let index = build_children_index(&tree);
        assert_eq!(find_foreground_composer_in_index(1, &tree, &index), None);

        tree.add(2, Some(1), &["codex"]);
        let index = build_children_index(&tree);
        assert_eq!(
            find_foreground_composer_in_index(1, &tree, &index),
            Some(ForegroundProcess {
                pid: 2,
                argv: vec!["codex".into()],
            })
        );

        tree.add(4, Some(2), &["codex-code-mode-host"]);
        tree.add(5, Some(2), &["node_repl"]);
        let index = build_children_index(&tree);
        assert_eq!(
            find_foreground_composer_in_index(1, &tree, &index),
            Some(ForegroundProcess {
                pid: 2,
                argv: vec!["codex".into()],
            }),
            "helper forks do not replace the closest composer that owns input"
        );

        tree.add(3, Some(1), &["sleep", "30"]);
        let index = build_children_index(&tree);
        assert_eq!(
            find_foreground_composer_in_index(1, &tree, &index),
            None,
            "multiple shell branches cannot identify foreground versus background"
        );
    }

    #[test]
    fn foreground_composer_rejects_forks_below_nested_shells() {
        let mut tree = MockProcessTree::new();
        tree.add(1, None, &["pwsh.exe"]);
        tree.add(2, Some(1), &["pwsh.exe"]);
        tree.add(3, Some(2), &["claude"]);
        tree.add(4, Some(2), &["python"]);
        let index = build_children_index(&tree);
        assert_eq!(find_foreground_composer_in_index(1, &tree, &index), None);
    }

    #[test]
    fn composer_argv_allowlist_matches_entrypoints_not_parent_project_names() {
        let accepts = |argv: &[&str]| {
            argv_accepts_unnegotiated_modified_enter(
                &argv
                    .iter()
                    .map(|arg| (*arg).to_string())
                    .collect::<Vec<_>>(),
            )
        };
        assert!(accepts(&["Codex.exe"]));
        assert!(accepts(&[
            "node",
            "/usr/local/lib/node_modules/@anthropic-ai/claude-code/cli.js"
        ]));
        assert!(accepts(&[
            "node",
            "/usr/local/lib/node_modules/@google/gemini-cli/dist/index.js"
        ]));
        assert!(!accepts(&["node", "/home/me/src/codex/scripts/repl.js"]));
        assert!(!accepts(&["node", "/home/me/projects/gemini/index.js"]));
        assert!(!accepts(&["node", "/home/me/src/codex/bin/cli.js"]));
        assert!(!accepts(&["node", "/tmp/server.js", "codex"]));
        assert!(!accepts(&["python3"]));
    }

    /// A fork means the tree cannot tell foreground from background, so the
    /// walk stops there. A background job in another branch must never set the
    /// pane's directory.
    #[test]
    fn shell_in_chain_stops_at_a_fork() {
        let mut tree = MockProcessTree::new();
        tree.add(1, None, &["pwsh.exe"]);
        tree.add(2, Some(1), &["bash"]);
        tree.add(3, Some(1), &["sleep", "999"]);
        let idx = build_children_index(&tree);
        assert_eq!(shell_in_chain(1, &tree, &idx), 1);

        // A fork deeper down keeps the last shell above it.
        let mut tree = MockProcessTree::new();
        tree.add(10, None, &["pwsh.exe"]);
        tree.add(11, Some(10), &["bash"]);
        tree.add(12, Some(11), &["zsh"]);
        tree.add(13, Some(11), &["htop"]);
        let idx = build_children_index(&tree);
        assert_eq!(shell_in_chain(10, &tree, &idx), 11);
    }

    #[test]
    fn shell_in_chain_falls_back_to_the_root_on_a_cyclic_index() {
        let mut tree = MockProcessTree::new();
        tree.add(10, None, &["bash"]);
        tree.add(11, None, &["zsh"]);
        let index = std::collections::HashMap::from([(10, vec![11]), (11, vec![10])]);
        assert_eq!(shell_in_chain(10, &tree, &index), 10);
    }

    #[test]
    fn foreground_shell_does_not_reselect_the_root_through_a_cycle() {
        let mut tree = MockProcessTree::new();
        tree.add(10, Some(11), &["bash"]);
        tree.add(11, Some(10), &["sleep", "1"]);
        let index = build_children_index(&tree);
        assert_eq!(find_foreground_shell_in_index(10, &tree, &index), None);
    }

    /// The DEEPEST shell wins (most-nested ≈ current foreground), and
    /// a non-shell foreground (e.g. vim) is never cloned.
    #[test]
    fn find_foreground_shell_picks_deepest_and_ignores_non_shells() {
        // Deepest shell wins: pwsh → wsl → bash → (returns bash).
        let mut tree = MockProcessTree::new();
        tree.add(1, None, &["pwsh.exe"]);
        tree.add(2, Some(1), &["wsl.exe"]);
        tree.add_cwd(3, Some(2), &["bash"], "/home/me");
        assert_eq!(
            find_foreground_shell(1, &mut tree),
            Some(ShellLaunch {
                argv: vec!["bash".to_string()],
                cwd: Some("/home/me".to_string()),
            })
        );

        // A non-shell descendant (vim) is NOT cloned → None (caller falls back).
        let mut tree = MockProcessTree::new();
        tree.add(1, None, &["pwsh.exe"]);
        tree.add(2, Some(1), &["vim", "file.rs"]);
        assert_eq!(find_foreground_shell(1, &mut tree), None);

        // A plain pane with no descendants → None.
        let mut tree = MockProcessTree::new();
        tree.add(1, None, &["pwsh.exe"]);
        assert_eq!(find_foreground_shell(1, &mut tree), None);
    }

    /// A foreground agent/editor (`claude`/`codex`/`nvim`) spawns transient
    /// `sh -c "…"` helpers. The detector must NOT clone a one-shot helper into
    /// a split. A cloned helper runs the command and exits immediately, leaving
    /// a blank/dead pane. With no INTERACTIVE shell descendant, it returns None
    /// so the caller clones the pane's real shell.
    #[test]
    fn foreground_shell_ignores_agent_and_editor_spawned_oneshot_helpers() {
        let mut tree = MockProcessTree::new();
        tree.add(100, None, &["bash", "-l"]); // pane's login shell (BFS starts at its children)
        tree.add(200, Some(100), &["node", "/usr/bin/claude"]); // Claude Code CLI
        tree.add(300, Some(200), &["sh", "-c", "rg --json foo"]); // transient tool helper
        assert_eq!(
            find_foreground_shell(100, &mut tree),
            None,
            "a node-spawned `sh -c` helper must not be cloned into a split"
        );

        let mut tree = MockProcessTree::new();
        tree.add(100, None, &["zsh", "-l"]);
        tree.add(200, Some(100), &["codex", "exec"]);
        tree.add(300, Some(200), &["bash", "-lc", "cargo test -p kettle"]);
        assert_eq!(
            find_foreground_shell(100, &mut tree),
            None,
            "a Codex-spawned `bash -lc` helper must not be cloned into a split"
        );

        let mut tree = MockProcessTree::new();
        tree.add(100, None, &["fish"]);
        tree.add(200, Some(100), &["nvim"]);
        tree.add(300, Some(200), &["fish", "--command", "lazygit"]);
        assert_eq!(
            find_foreground_shell(100, &mut tree),
            None,
            "an editor-spawned one-shot shell helper must not be cloned into a split"
        );
    }

    /// Combined short-flag cluster `-ic` is still one-shot (the `c` runs a
    /// command); `-i`/`-l`/`-il` alone stay interactive (covered in the table).
    #[test]
    fn foreground_shell_ignores_combined_dash_ic_oneshot() {
        let mut tree = MockProcessTree::new();
        tree.add(100, None, &["zsh"]);
        tree.add(200, Some(100), &["nvim"]);
        tree.add(300, Some(200), &["bash", "-ic", "lazygit"]);
        assert_eq!(find_foreground_shell(100, &mut tree), None);
    }

    /// A genuinely interactive nested shell is still detected, and a DEEPER
    /// one-shot helper under it is skipped in favor of the interactive ancestor.
    #[test]
    fn foreground_shell_skips_deeper_oneshot_for_interactive() {
        let mut tree = MockProcessTree::new();
        tree.add(1, None, &["pwsh.exe"]);
        tree.add_cwd(2, Some(1), &["wsl.exe"], "C:\\proj"); // interactive (depth 1)
        tree.add(3, Some(2), &["bash", "-c", "git status"]); // one-shot (depth 2, skipped)
        assert_eq!(
            find_foreground_shell(1, &mut tree),
            Some(ShellLaunch {
                argv: vec!["wsl.exe".to_string()],
                cwd: Some("C:\\proj".to_string()),
            }),
            "the interactive wsl ancestor wins over a deeper one-shot bash -c"
        );
    }

    #[test]
    fn non_posix_shell_script_operands_are_not_cloned() {
        let argv = |args: &[&str]| args.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        for args in [
            &["fish", "/tmp/job.fish"][..],
            &["fish", "-C", "set -x FOO 1", "/tmp/job.fish"],
            &["fish", "--init-command=set -x FOO 1", "/tmp/job.fish"],
            &["fish", "-Cinit", "--", "-job.fish"],
            &["nu", "-I", "/modules", "/tmp/job.nu"],
            &["nu", "--config", "/tmp/config.nu", "/tmp/job.nu"],
            &["elvish", "-log", "/tmp/log", "/tmp/job.elv"],
            &["xonsh", "--shell-type", "readline", "/tmp/job.xsh"],
            &["tcsh", "-f", "/tmp/job.csh"],
            &["csh", "--", "/tmp/job.csh"],
        ] {
            assert!(!shell_launch_is_interactive(&argv(args)), "{args:?}");
            let mut tree = MockProcessTree::new();
            tree.add(100, None, &["bash"]);
            tree.add(200, Some(100), &["nvim"]);
            tree.add(300, Some(200), args);
            assert_eq!(find_foreground_shell(100, &mut tree), None, "{args:?}");
        }
        for args in [
            &["fish", "-C", "echo -c"][..],
            &["fish", "-Cinit"],
            &["nu", "-I/modules"],
            &["nu", "--include-path=/modules"],
            &["elvish", "-log=/tmp/log"],
            &["xonsh", "--rc", "one.xsh", "two.xsh", "-i"],
        ] {
            assert!(shell_launch_is_interactive(&argv(args)), "{args:?}");
        }
        for args in [
            &["fish", "-C"][..],
            &["nu", "-I"],
            &["fish", "--unknown-option"],
            &["elvish", "-compileonly"],
            &["xonsh", "--help"],
        ] {
            assert!(!shell_launch_is_interactive(&argv(args)), "{args:?}");
        }
    }

    /// Truth table for the one-shot predicate across shell families.
    #[test]
    fn is_noninteractive_shell_truth_table() {
        let argv = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // One-shot → rejected.
        for a in [
            &["sh", "-c", "x"][..],
            &["bash", "-c", "x"],
            &["bash", "-lc", "x"],
            &["bash", "-ic", "x"],
            &["zsh", "--command", "x"],
            &["fish", "--command", "x"],
            &["nu", "-c", "x"],
            &["pwsh", "-Command", "x"],
            &["pwsh", "-c", "x"],
            &["pwsh", "-File", "s.ps1"],
            &["powershell.exe", "-co", "x"],
            // -EncodedCommand / -e / -enc run a one-shot.
            &["pwsh", "-EncodedCommand", "AGUA"],
            &["pwsh", "-e", "AGUA"],
            &["pwsh", "-enc", "AGUA"],
            &["cmd", "/c", "x"],
            &["wsl", "ls"],
            &["wsl", "-e", "bash", "-c", "x"],
            &["wsl", "-d", "Ubuntu", "--", "htop"],
            // A script-file operand runs and exits just as surely as `-c`.
            &["bash", "/tmp/hook.sh"],
            &["bash", "-l", "/tmp/hook.sh"],
            &["sh", "--", "/tmp/hook.sh"],
            &["zsh", "script.zsh", "arg"],
            &["ksh", "deploy.ksh"],
        ] {
            assert!(
                is_noninteractive_shell(&argv(a)),
                "{a:?} should be one-shot/non-interactive"
            );
        }
        // Interactive → kept.
        for a in [
            &["bash"][..],
            &["bash", "-i"],
            &["bash", "-l"],
            &["bash", "-il"],
            &["zsh"],
            &["pwsh"],
            &["pwsh", "-NoLogo"],
            // -NoExit keeps the session interactive even with -Command/-File.
            &["pwsh", "-NoExit", "-Command", "x"],
            &["pwsh", "-noe", "-c", "x"],
            &["pwsh", "-NoExit", "-EncodedCommand", "AGUA"],
            // -ExecutionPolicy (-ep/-ex) is NOT one-shot — it shares the leading
            // 'e' with -EncodedCommand but diverges at index 1 ("ex"/"ep" are not
            // a prefix of "encodedcommand"), so a bare `pwsh -ExecutionPolicy
            // Bypass` stays interactive.
            &["pwsh", "-ExecutionPolicy", "Bypass"],
            &["pwsh", "-ep", "Bypass"],
            &["cmd"],
            &["cmd", "/k", "x"],
            &["wsl"],
            &["wsl", "-d", "Ubuntu"],
            &["wsl", "--cd", "/home/me"],
            &["wsl", "--cd", "/home/me", "-d", "Ubuntu"],
            // `~` selects the home dir for an INTERACTIVE
            // shell (not a command); `--distribution-id` takes a GUID value
            // that must be consumed, not mistaken for a command.
            &["wsl", "~"],
            &[
                "wsl",
                "--distribution-id",
                "{12345678-1234-1234-1234-123456789abc}",
            ],
            // Options that take a value: the value is not a script.
            &["bash", "--rcfile", "/etc/bashrc"],
            &["bash", "--rcfile=/etc/bashrc"],
            &["bash", "-O", "extglob"],
            &["zsh", "-o", "vi"],
            &["fish", "--init-command", "set -x FOO 1"],
            // `-` and `-s` read from stdin; neither names a file, and `-s`
            // makes its operands positional parameters.
            &["bash", "-"],
            &["bash", "-s"],
            &["bash", "-s", "worker"],
            &["bash", "--login"],
            // Each shell's value-taking options consume their own operands.
            &["fish", "-C", "init"],
            &["nu", "-I", "/modules"],
            &["elvish", "-log", "/tmp/elvish.log"],
            &["xonsh", "--rc", "rc.xsh"],
            &["xonsh", "--shell-type", "readline"],
            &["tcsh", "-i", "worker"],
            &["csh", "-s", "worker"],
        ] {
            assert!(
                !is_noninteractive_shell(&argv(a)),
                "{a:?} should be interactive"
            );
        }
    }

    #[test]
    fn bash_long_options_are_not_short_flag_clusters() {
        let argv = |args: &[&str]| args.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        for args in [
            &["bash", "-norc", "-i"][..],
            &["bash", "-rcfile", "/etc/bashrc", "-i"],
            &["bash", "-init-file", "/etc/bashrc", "-i"],
            &["bash", "-posix", "-i"],
            &["bash", "-restricted", "-i"],
        ] {
            assert!(shell_launch_is_interactive(&argv(args)), "{args:?}");
            let mut tree = MockProcessTree::new();
            tree.add(1, None, &["zsh"]);
            tree.add(2, Some(1), args);
            assert_eq!(
                find_foreground_shell(1, &mut tree),
                Some(ShellLaunch {
                    argv: argv(args),
                    cwd: None,
                }),
            );
        }
        for args in [
            &["bash", "-norc", "-c", "exit"][..],
            &["bash", "-norc", "-s", "-c", "exit"],
            &["bash", "-norc", "+c", "exit"],
            &["bash", "-posix", "/tmp/hook.sh"],
            &["bash", "-rcfile", "/etc/bashrc", "/tmp/hook.sh"],
            &["bash", "-init-file", "/etc/bashrc", "-lc", "exit"],
            &["bash", "--version"],
            &["bash", "-help"],
            &["bash", "-rcfile"],
            &["bash", "--init-file"],
            &["bash", "-norc", "--", "/tmp/hook.sh"],
            &["zsh", "-rcfile", "/tmp/hook.sh"],
        ] {
            assert!(!shell_launch_is_interactive(&argv(args)), "{args:?}");
        }
    }

    /// A shell running a script file is not the pane's interactive shell.
    ///
    /// Splitting a pane clones its foreground shell. A foreground agent, git
    /// hook or installer routinely spawns `bash /tmp/something.sh` and often
    /// deletes the script immediately. Cloning that argv gives a pane whose
    /// command has already finished, so it appears and is reaped, which is
    /// what "the split never loaded" looks like.
    #[test]
    fn a_shell_running_a_script_file_is_not_interactive() {
        let argv = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(is_noninteractive_shell(&argv(&["bash", "/tmp/hook.sh"])));
        assert!(!shell_launch_is_interactive(&argv(&[
            "bash",
            "/tmp/hook.sh"
        ])));
        // The shell a person is actually typing into keeps its own shape.
        assert!(shell_launch_is_interactive(&argv(&["bash"])));
        assert!(shell_launch_is_interactive(&argv(&["zsh", "-l"])));
    }

    #[cfg(not(unix))]
    fn detected_ssh_ctx(host: &str, user: Option<&str>) -> RemoteContext {
        ssh_ctx(host, user)
    }

    #[cfg(not(unix))]
    fn detected_container_ctx(runtime: ContainerRuntime, container: &str) -> RemoteContext {
        container_ctx(runtime, container)
    }

    #[cfg(unix)]
    fn detected_ssh_ctx(host: &str, user: Option<&str>) -> RemoteContext {
        let mut ctx = ssh_ctx(host, user);
        if let RemoteContext::Ssh { options, .. } = &mut ctx {
            #[cfg(unix)]
            {
                options.invocation = Some("ssh".into());
            }
        }
        ctx
    }

    #[cfg(unix)]
    fn detected_container_ctx(runtime: ContainerRuntime, container: &str) -> RemoteContext {
        let mut ctx = container_ctx(runtime, container);
        if let RemoteContext::Container { options, .. } = &mut ctx {
            #[cfg(unix)]
            {
                options.invocation = Some(runtime.name().into());
            }
            #[cfg(unix)]
            {
                options.environment =
                    parse_connection_environment(b"", connection_environment_names(runtime))
                        .unwrap();
            }
        }
        ctx
    }

    /// Drift guard: ssh as a direct child of the pane's
    /// shell is the most common shape. `detect_in_tree` must reach
    /// it in a single BFS hop.
    #[test]
    fn detect_in_tree_direct_child_ssh() {
        let mut tree = MockProcessTree::new();
        tree.add(100, None, &["bash"]);
        tree.add(200, Some(100), &["ssh", "alice@server.example.com"]);
        assert_eq!(
            detect_in_tree(100, &mut tree),
            Some(detected_ssh_ctx("server.example.com", Some("alice")))
        );
    }

    /// A pane that launches a remote client DIRECTLY (`command = ssh box`, no
    /// intervening shell) has the `ssh` process as its root pid. The BFS must
    /// inspect the root itself (depth 0), not only its children, or the pane
    /// gets no RemoteContext (no Reconnect, no remote title).
    #[test]
    fn detect_in_tree_root_pid_is_ssh() {
        let mut tree = MockProcessTree::new();
        // No shell — the pane's child_pid argv is ssh itself.
        tree.add(100, None, &["ssh", "carol@direct.example.com"]);
        assert_eq!(
            detect_in_tree(100, &mut tree),
            Some(detected_ssh_ctx("direct.example.com", Some("carol")))
        );
    }

    /// Same root-pid detection through the shared-index path that
    /// `RemoteScanner::detect_root` uses, with a directly launched
    /// `docker exec` pane root.
    #[test]
    fn detect_root_in_index_root_pid_is_container() {
        let mut tree = MockProcessTree::new();
        tree.add(100, None, &["docker", "exec", "-it", "api-1", "bash"]);
        tree.refresh();
        let idx = build_children_index(&tree);
        assert_eq!(
            detect_root_in_index(100, &tree, &idx),
            Some(detected_container_ctx(ContainerRuntime::Docker, "api-1"))
        );
    }

    /// Drift guard: the shared-index path (`build_children_index`
    /// once + per-root `detect_root_in_index`) — how `RemoteScanner` amortizes a
    /// multi-pane poll — must answer each root identically to the one-shot
    /// `detect_in_tree`, and one index build must serve several distinct roots.
    #[test]
    fn shared_index_matches_per_pane_detect() {
        let mut tree = MockProcessTree::new();
        // Three independent pane shells: ssh, docker, and a plain local shell.
        tree.add(100, None, &["bash"]);
        tree.add(200, Some(100), &["ssh", "alice@a.example"]);
        tree.add(300, None, &["zsh"]);
        tree.add(400, Some(300), &["docker", "exec", "-it", "web", "sh"]);
        tree.add(500, None, &["fish"]);

        tree.refresh();
        let idx = build_children_index(&tree);
        for root in [100u32, 300, 500] {
            assert_eq!(
                detect_root_in_index(root, &tree, &idx),
                detect_in_tree(root, &mut tree),
                "shared-index result must match one-shot for root {root}"
            );
        }
        // One index build answers all three distinctly.
        assert!(
            detect_root_in_index(100, &tree, &idx).is_some(),
            "ssh root detected"
        );
        assert!(
            detect_root_in_index(300, &tree, &idx).is_some(),
            "docker root detected"
        );
        assert_eq!(
            detect_root_in_index(500, &tree, &idx),
            None,
            "plain local shell → no remote context"
        );
    }

    #[test]
    fn shared_index_detection_reuses_and_resets_bfs_scratch() {
        let mut tree = MockProcessTree::new();
        tree.add(100, None, &["bash"]);
        tree.add(200, Some(100), &["ssh", "alice@a.example"]);
        tree.add(300, None, &["fish"]);
        let index = build_children_index(&tree);
        let mut queue = std::collections::VecDeque::from([999]);
        let mut visited = std::collections::HashSet::from([999]);

        assert_eq!(
            detect_root_in_index_with_scratch(100, &tree, &index, &mut queue, &mut visited,),
            Some(detected_ssh_ctx("a.example", Some("alice")))
        );
        assert!(!visited.contains(&999));

        assert_eq!(
            detect_root_in_index_with_scratch(300, &tree, &index, &mut queue, &mut visited,),
            None
        );
        assert_eq!(visited, std::collections::HashSet::from([300]));
        assert!(queue.is_empty());
    }

    #[test]
    fn background_probe_targets_are_bounded_deduplicated_and_fail_closed() {
        let mut targets = (1..=(MAX_REMOTE_PROBE_TARGETS as u32 + 10))
            .map(|pid| RemoteProbeTarget {
                pid,
                foreground_pid: Some(pid),
                allow_native_cwd: true,
            })
            .collect::<Vec<_>>();
        targets.push(RemoteProbeTarget {
            pid: 7,
            foreground_pid: None,
            allow_native_cwd: false,
        });
        targets.reverse();
        normalize_probe_targets(&mut targets);

        assert_eq!(targets.len(), MAX_REMOTE_PROBE_TARGETS);
        assert!(targets.windows(2).all(|pair| pair[0].pid < pair[1].pid));
        assert_eq!(
            targets.iter().find(|target| target.pid == 7),
            Some(&RemoteProbeTarget {
                pid: 7,
                foreground_pid: None,
                allow_native_cwd: false,
            })
        );
    }

    /// The worker publishes a snapshot for a live process. A scan that runs
    /// out of time is retried with a longer budget, and the test asks again
    /// the way the app's next poll would; sixty seconds only catches a hang.
    /// It probes a `sleep` child rather than this many-threaded test process,
    /// whose own task walk is the slow part on a loaded runner.
    #[test]
    fn background_probe_worker_returns_a_current_process_snapshot() {
        #[cfg(unix)]
        struct Reap(std::process::Child);
        #[cfg(unix)]
        impl Drop for Reap {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        #[cfg(unix)]
        let child = Reap(
            std::process::Command::new("sleep")
                .arg("60")
                .spawn()
                .expect("spawn a probe child"),
        );
        #[cfg(unix)]
        let pid = child.0.id();
        #[cfg(not(unix))]
        let pid = std::process::id();
        let worker = RemoteScanWorker::spawn().unwrap();
        let target = RemoteProbeTarget {
            pid,
            foreground_pid: Some(pid),
            allow_native_cwd: false,
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            worker.submit(vec![target]);
            std::thread::sleep(std::time::Duration::from_millis(50));
            if let Some(snapshot) = worker.take_latest() {
                assert!(snapshot.probes.contains_key(&pid));
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "background remote scan did not publish within a minute"
            );
        }
    }

    #[test]
    fn a_timed_out_scan_is_retried_with_twice_the_budget() {
        let mut budget = MAX_PROC_SCAN_DURATION;
        let mut tried = Vec::new();
        let complete = scan_with_retries(&mut budget, |budget| {
            tried.push(budget.as_millis());
            (budget >= std::time::Duration::from_millis(100), true)
        });
        assert!(complete);
        assert_eq!(tried, [25, 50, 100]);
        assert_eq!(
            budget, MAX_PROC_SCAN_DURATION,
            "a completed scan resets the budget"
        );
    }

    #[test]
    fn a_scan_that_keeps_timing_out_stops_at_the_ceiling_and_starts_there_next_time() {
        let mut budget = MAX_PROC_SCAN_DURATION;
        let mut tried = Vec::new();
        assert!(!scan_with_retries(&mut budget, |budget| {
            tried.push(budget.as_millis());
            (false, true)
        }));
        assert_eq!(tried, [25, 50, 100, 200]);
        tried.clear();
        assert!(!scan_with_retries(&mut budget, |budget| {
            tried.push(budget.as_millis());
            (false, true)
        }));
        assert_eq!(tried, [200], "the next request starts at the raised budget");
    }

    #[test]
    fn a_scan_cut_short_by_a_size_bound_is_not_retried() {
        let mut budget = MAX_PROC_SCAN_DURATION;
        let mut attempts = 0;
        assert!(!scan_with_retries(&mut budget, |_| {
            attempts += 1;
            (false, false)
        }));
        assert_eq!(attempts, 1);
        assert_eq!(budget, MAX_PROC_SCAN_DURATION);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn background_probe_worker_omits_only_the_pane_with_an_oversized_argv() {
        let long = super::spawn_detached_shell("sleep 30; true", 300);
        let short = super::spawn_detached_shell("sleep 30; true", 0);
        struct Stop(u32, u32);
        impl Drop for Stop {
            fn drop(&mut self) {
                super::kill_detached_shell(self.0);
                super::kill_detached_shell(self.1);
            }
        }
        let _cleanup = Stop(long, short);
        // Both must have exec'd into their final argv before the first scan;
        // before that, the long one's argv is still its short launcher's.
        for pid in [long, short] {
            super::wait_for_detached_exec(pid, "sleep 30; true");
        }
        let target = |pid| RemoteProbeTarget {
            pid,
            foreground_pid: None,
            allow_native_cwd: false,
        };
        let worker = RemoteScanWorker::spawn().unwrap();
        // Only catches a hang; a slow scan is retried with a longer budget.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let published = loop {
            worker.submit(vec![target(long), target(short)]);
            std::thread::sleep(std::time::Duration::from_millis(50));
            if let Some(snapshot) = worker.take_latest()
                && snapshot.probes.contains_key(&short)
            {
                break snapshot;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "no snapshot published for the ordinary pane"
            );
        };
        assert!(!published.probes.contains_key(&long));
    }

    /// Drift guard: `ssh-with-credentials` wrappers
    /// (e.g., `sshpass`, `assume-role`, corporate VPN wrappers)
    /// spawn ssh one or more levels deep. The BFS must walk past
    /// the non-matching intermediate process.
    #[test]
    fn detect_in_tree_two_hops_ssh_via_wrapper() {
        let mut tree = MockProcessTree::new();
        tree.add(100, None, &["bash"]);
        tree.add(150, Some(100), &["/usr/local/bin/run-with-creds"]);
        tree.add(200, Some(150), &["ssh", "bob@deep.example"]);
        assert_eq!(
            detect_in_tree(100, &mut tree),
            Some(detected_ssh_ctx("deep.example", Some("bob")))
        );
    }

    /// Drift guard: container exec at depth 3 (shell →
    /// tmux session → window → `docker exec`). Matches the
    /// terminator-parity assumption that a pane can have arbitrary-
    /// depth descendants.
    #[test]
    fn detect_in_tree_container_at_depth_3() {
        let mut tree = MockProcessTree::new();
        tree.add(100, None, &["bash"]);
        tree.add(150, Some(100), &["tmux", "new-session"]);
        tree.add(160, Some(150), &["zsh"]);
        tree.add(
            200,
            Some(160),
            &["docker", "exec", "-it", "ubuntu-2204", "bash"],
        );
        assert_eq!(
            detect_in_tree(100, &mut tree),
            Some(detected_container_ctx(
                ContainerRuntime::Docker,
                "ubuntu-2204"
            ))
        );
    }

    /// Drift guard: when two descendants both match a
    /// remote-client argv, the *closer* (depth-1) wins over the
    /// deeper (depth-2). This pins the BFS-is-breadth-first
    /// contract — a future swap to DFS would silently change
    /// behavior on this tree, breaking which container the right-
    /// click "Reconnect" menu offers.
    #[test]
    fn detect_in_tree_closer_descendant_wins_on_tie() {
        let mut tree = MockProcessTree::new();
        tree.add(100, None, &["bash"]);
        tree.add(200, Some(100), &["docker", "exec", "near", "sh"]);
        tree.add(201, Some(200), &["ssh", "far.example"]);
        assert_eq!(
            detect_in_tree(100, &mut tree),
            Some(detected_container_ctx(ContainerRuntime::Docker, "near"))
        );
    }

    /// Drift guard: when `child_pid` has no entry in the
    /// tree AND nothing claims it as parent, return `None` without
    /// looping forever or panicking.
    #[test]
    fn detect_in_tree_missing_root_returns_none() {
        let mut tree = MockProcessTree::new();
        tree.add(50, Some(40), &["bash"]); // unrelated tree
        tree.add(60, Some(50), &["ssh", "elsewhere"]);
        assert!(detect_in_tree(999, &mut tree).is_none());
    }

    /// Drift guard: an empty tree returns `None`.
    /// Boundary case for the BFS init.
    #[test]
    fn detect_in_tree_empty_tree_returns_none() {
        let mut tree = MockProcessTree::new();
        assert!(detect_in_tree(100, &mut tree).is_none());
    }

    /// Drift guard: descendants that don't match a
    /// remote-client argv return `None` even though the walk
    /// completes successfully. Catches the "grep ssh log.txt"
    /// false-positive class.
    #[test]
    fn detect_in_tree_non_remote_descendants_return_none() {
        let mut tree = MockProcessTree::new();
        tree.add(100, None, &["bash"]);
        tree.add(150, Some(100), &["vim", "file.txt"]);
        tree.add(151, Some(100), &["python", "-c", "print('hi')"]);
        // grep "ssh" is not an ssh client; argv[0] gates the detector.
        tree.add(200, Some(150), &["grep", "ssh", "log.txt"]);
        assert!(detect_in_tree(100, &mut tree).is_none());
    }

    /// Drift guard: a cycle in the parent chain
    /// (impossible in a real OS, but possible in a buggy fixture
    /// or future trait impl) must not loop the BFS forever. The
    /// `visited` set protects against this;
    /// this test fails if someone removes that defensive code.
    #[test]
    fn detect_in_tree_handles_parent_cycle_without_looping() {
        let mut tree = MockProcessTree::new();
        // Pathological: A is parent of B, B is parent of A.
        tree.add(100, Some(200), &["bash"]);
        tree.add(200, Some(100), &["zsh"]);
        // No remote client in the cycle → None, but the test
        // would hang forever pre-`visited` if there's a regression.
        assert!(detect_in_tree(100, &mut tree).is_none());
    }

    #[test]
    fn regression_ssh_configuration_uses_the_last_occurrence() {
        let last = host_path("/last/config");
        for first in [host_path("/first/config"), host_path("/ignored/$config")] {
            let attached = format!("-F{last}");
            let args = ["ssh", "-F", &first, "box", &attached].map(String::from);
            let context = detect_ssh(&args).unwrap();
            let RemoteContext::Ssh { options, .. } = &context else {
                unreachable!()
            };
            assert_eq!(options.config.as_deref(), Some(last.as_str()));
            assert!(!options.unreproducible);
            assert_eq!(
                clone_session_command(&context).unwrap().args,
                ["-F", last.as_str(), "box"]
            );
        }
    }

    #[test]
    fn regression_last_config_does_not_clear_other_unreproducible_options() {
        let safe = host_path("/safe/config");
        let bad = host_path("/bad/$config");
        for args in [
            vec!["ssh", "-F", &safe, "-F", &bad, "box"],
            vec!["ssh", "-o", "HostName=elsewhere", "-F", &safe, "box"],
        ] {
            let args = args.into_iter().map(String::from).collect::<Vec<_>>();
            let context = detect_ssh(&args).unwrap();
            assert!(clone_session_command(&context).is_none(), "{args:?}");
        }
    }

    #[test]
    fn regression_ssh_login_can_contain_an_at_sign() {
        let args = ["ssh", "first.last@corp.example@host"].map(String::from);
        let context = detect_ssh(&args).expect("OpenSSH login with an at sign");
        let RemoteContext::Ssh { host, user, .. } = &context else {
            unreachable!()
        };
        assert_eq!(host, "host");
        assert_eq!(user.as_deref(), Some("first.last@corp.example"));
        assert_eq!(
            clone_session_command(&context).unwrap().args,
            ["first.last@corp.example@host"]
        );
    }

    #[test]
    fn regression_reconnect_retains_binding_and_tag_selection_policy() {
        for args in [
            vec!["ssh", "-b", "127.0.0.2", "box"],
            vec!["ssh", "-B", "eth0", "box"],
            vec!["ssh", "-o", "Tag=prod", "box"],
            vec!["ssh", "-o", " tag prod", "box"],
        ] {
            let args = args.into_iter().map(String::from).collect::<Vec<_>>();
            let context = detect_ssh(&args).unwrap();
            assert!(clone_session_command(&context).is_none(), "{args:?}");
        }
    }

    #[test]
    fn regression_container_reconnect_requires_absolute_config_paths() {
        for runtime in [
            ContainerRuntime::Docker,
            ContainerRuntime::Kubectl,
            ContainerRuntime::Lxc,
        ] {
            for config in ["relative/config", "../other/config", "~/config"] {
                let context = RemoteContext::Container {
                    runtime,
                    container: "web".into(),
                    options: ContainerOptions {
                        config: Some(config.into()),
                        ..Default::default()
                    },
                };
                assert!(
                    clone_session_command(&context).is_none(),
                    "{runtime:?} {config}"
                );
            }
            let absolute = if cfg!(windows) {
                r"C:\settings\config"
            } else {
                "/settings/config"
            };
            let context = RemoteContext::Container {
                runtime,
                container: "web".into(),
                options: ContainerOptions {
                    config: Some(absolute.into()),
                    ..Default::default()
                },
            };
            assert!(
                clone_session_command(&context)
                    .unwrap()
                    .args
                    .contains(&absolute.into())
            );
        }
    }

    #[test]
    fn regression_encoded_command_alias_is_not_an_interactive_shell() {
        for program in ["pwsh", "powershell", "pwsh.exe"] {
            for flag in ["-ec", "-EC", "/ec"] {
                let args = [program, flag, "ZQB4AGkAdAAgADAA"].map(String::from);
                assert!(!shell_launch_is_interactive(&args), "{args:?}");
                let args = [program, "-NoExit", flag, "ZQB4AGkAdAAgADAA"].map(String::from);
                assert!(shell_launch_is_interactive(&args), "{args:?}");
            }
        }
    }

    #[test]
    fn regression_leading_dash_host_user_or_container_is_rejected() {
        for args in [
            ["ssh", "-l", "-F.sshconfig", "box"]
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>(),
            ["ssh", "--", "-F.sshconfig"]
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>(),
            ["docker", "exec", "-it", "--", "-privileged", "/bin/sh"]
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>(),
            ["lxc-attach", "-n", "--privileged"]
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>(),
        ] {
            if args[0] == "ssh" {
                assert!(detect_ssh(&args).is_none(), "{args:?}");
            } else {
                assert!(detect_container(&args).is_none(), "{args:?}");
            }
        }

        for context in [
            RemoteContext::Ssh {
                host: "-F.sshconfig".into(),
                user: None,
                options: SshOptions::default(),
            },
            RemoteContext::Ssh {
                host: String::new(),
                user: None,
                options: SshOptions::default(),
            },
            RemoteContext::Ssh {
                host: "box".into(),
                user: Some("-oProxyCommand=id".into()),
                options: SshOptions::default(),
            },
            RemoteContext::Ssh {
                host: "box".into(),
                user: Some(String::new()),
                options: SshOptions::default(),
            },
            RemoteContext::Container {
                runtime: ContainerRuntime::Docker,
                container: "--privileged".into(),
                options: ContainerOptions::default(),
            },
            RemoteContext::Container {
                runtime: ContainerRuntime::Podman,
                container: String::new(),
                options: ContainerOptions::default(),
            },
        ] {
            assert!(clone_session_command(&context).is_none(), "{context:?}");
        }
    }

    #[test]
    fn detect_remote_returns_none_when_sysinfo_init_fails() {
        assert_eq!(detect_remote_with_init(std::process::id(), || None), None);
    }

    #[test]
    fn remote_scanner_handles_sysinfo_init_failure_and_recovers() {
        let pid = std::process::id();
        let mut scanner = RemoteScanner::new();
        // Before any refresh, queries degrade cleanly without panicking.
        assert_eq!(scanner.detect_root(pid), None);
        assert_eq!(scanner.foreground_shell(pid), None);
        assert_eq!(scanner.process(pid), None);
        assert_eq!(scanner.foreground_composer(pid), None);
        assert_eq!(scanner.shell_cwd(pid), None);

        // Seed stale index state, then simulate a failed sysinfo snapshot init.
        scanner.index.insert(0, vec![pid]);
        assert!(!scanner.refresh_sysinfo_with(|| None));
        assert!(
            scanner.index.is_empty(),
            "failed sysinfo init must clear stale index entries"
        );
        assert_eq!(scanner.detect_root(pid), None);
        assert_eq!(scanner.foreground_shell(pid), None);
        assert_eq!(scanner.process(pid), None);
        assert_eq!(scanner.foreground_composer(pid), None);
        assert_eq!(scanner.shell_cwd(pid), None);

        // A later refresh recovers once sysinfo snapshot creation succeeds.
        assert!(scanner.refresh_sysinfo_with(|| sysinfo::System::new().ok()));
        assert!(scanner.process(pid).is_some());
    }
}
