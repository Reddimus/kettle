//! Agent-first (A1) e2e: drive the real `kettle` binary's `exec`
//! subcommand under a real PTY and assert the agent-facing contract — piped
//! stdout, exit-code propagation, timeout, stdin forwarding, strip-ansi, and
//! `--json` events. Spawned via `std::process::Command` with piped stdio +
//! `wait`, which is exactly how an MCP client / agent launches it (and the path
//! that works regardless of the Windows GUI subsystem — the OS process handle
//! carries the true exit code, the pipe delivers output on EOF).
//!
//! Soft-skips when no PTY is available in the sandbox (mirrors kettle-core's
//! teardown tests) so CI without a console doesn't red the suite.

#[cfg(any(windows, unix))]
use std::io::BufRead;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn kettle() -> Command {
    Command::new(env!("CARGO_BIN_EXE_kettle"))
}

/// Run `kettle exec <extra…> -- <argv…>`, feeding `stdin_data` if any. Returns
/// (exit_code, stdout, stderr). Kills + fails the test if it runs too long.
fn run_exec(extra: &[&str], argv: &[&str], stdin_data: Option<&[u8]>) -> (i32, String, String) {
    run_exec_with_env(extra, argv, stdin_data, &[])
}

fn run_exec_with_env(
    extra: &[&str],
    argv: &[&str],
    stdin_data: Option<&[u8]>,
    env: &[(&str, &str)],
) -> (i32, String, String) {
    let mut cmd = kettle();
    cmd.arg("exec");
    cmd.args(extra);
    cmd.arg("--");
    cmd.args(argv);
    cmd.envs(env.iter().copied());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    cmd.stdin(if stdin_data.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    let mut child = cmd.spawn().expect("spawn kettle exec");
    if let Some(data) = stdin_data {
        child.stdin.take().unwrap().write_all(data).unwrap();
        // stdin dropped here → EOF to the pump.
    }
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let stdout_reader = std::thread::spawn(move || {
        let mut out = String::new();
        stdout.read_to_string(&mut out).unwrap();
        out
    });
    let stderr_reader = std::thread::spawn(move || {
        let mut err = String::new();
        stderr.read_to_string(&mut err).unwrap();
        err
    });
    // Most callers pass no --timeout, and exec has no default one, so a hung
    // run would otherwise hang the whole test binary.
    let started = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().expect("poll kettle exec") {
            break status;
        }
        if started.elapsed() >= RUN_EXEC_WATCHDOG {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "kettle exec {extra:?} -- {argv:?} exceeded the {RUN_EXEC_WATCHDOG:?} test watchdog"
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    let out = stdout_reader.join().expect("join stdout reader");
    let err = stderr_reader.join().expect("join stderr reader");
    (status.code().unwrap_or(-1), out, err)
}

/// Long enough for the slowest caller on a loaded CI runner, short enough that
/// a hang fails the test instead of the job's time limit.
const RUN_EXEC_WATCHDOG: std::time::Duration = std::time::Duration::from_secs(120);

// Spawn and writer failures also exit 125. Only an allocation failure can skip the test.
fn no_pty(code: i32, err: &str) -> bool {
    code == 125
        && err.lines().any(|line| {
            line.starts_with("kettle exec: cannot start PTY: failed to openpty:")
                || (line.starts_with("kettle exec: cannot start PTY: failed to create ")
                    && line.contains(" console: HRESULT "))
        })
}

#[cfg(windows)]
struct WindowsHandle(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Drop for WindowsHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: WindowsHandle exclusively owns this non-null handle.
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.0);
            }
        }
    }
}

#[cfg(windows)]
fn windows_wide_null(value: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;

    value.encode_wide().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn create_named_event(name: &std::ffi::OsStr) -> std::io::Result<WindowsHandle> {
    use windows_sys::Win32::System::Threading::CreateEventW;

    let name = windows_wide_null(name);
    // SAFETY: the generated name is NUL-terminated and remains live for the
    // call; null security attributes request the documented defaults.
    let handle = unsafe { CreateEventW(std::ptr::null(), 1, 0, name.as_ptr()) };
    if handle.is_null() {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(WindowsHandle(handle))
    }
}

#[cfg(windows)]
fn open_named_event(name: &std::ffi::OsStr) -> std::io::Result<WindowsHandle> {
    use windows_sys::Win32::System::Threading::{OpenEventW, SYNCHRONIZATION_SYNCHRONIZE};

    let name = windows_wide_null(name);
    // SAFETY: the inherited environment value is converted to a
    // NUL-terminated buffer that remains live for the call.
    let handle = unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, 0, name.as_ptr()) };
    if handle.is_null() {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(WindowsHandle(handle))
    }
}

#[cfg(windows)]
fn set_pipe_nowait(handle: &impl std::os::windows::io::AsRawHandle) -> std::io::Result<()> {
    use windows_sys::Win32::System::Pipes::{PIPE_NOWAIT, SetNamedPipeHandleState};

    let mode = PIPE_NOWAIT;
    // SAFETY: `handle` owns a valid pipe handle, `mode` is readable for the
    // call, and the optional collection pointers are intentionally null.
    let configured = unsafe {
        SetNamedPipeHandleState(
            handle.as_raw_handle(),
            &mode,
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    if configured == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Load the nonblocking writer with a fixed `LOAD_BYTES` of stdin, so Kettle's
/// forwarding path is carrying real input when the child emits its query.
///
/// This must not require the pipe to *remain* full. ConPTY buffers input
/// without a bound a test can drive to exhaustion, so a wait for sustained zero
/// progress fails, because every accepted byte restarts its timer.
///
/// The volume must also be fixed rather than "as much as fits in a window".
/// ConPTY echoes this input back, so a variable volume produces a variable
/// output backlog that competes with the caller's bounded wait for the child's
/// query marker and makes that wait nondeterministic. `LOAD_BYTES` fills the
/// default 64 KiB Windows anonymous pipe buffer once, which is enough to prove
/// the writer path was loaded without delaying the observation the test
/// asserts on.
///
/// Zero progress before that point is stronger evidence of the same thing, so it
/// returns early and the caller's floor check still holds.
#[cfg(windows)]
fn saturate_nonblocking_pipe(writer: &mut impl Write) -> Result<usize, String> {
    const LOAD_BYTES: usize = 64 * 1024;

    let chunk = [b'x'; 4096];
    let mut accepted = 0usize;
    while accepted < LOAD_BYTES {
        match writer.write(&chunk) {
            Ok(0) => return Ok(accepted),
            Ok(written) => {
                accepted += written;
            }
            Err(error) => {
                return Err(format!(
                    "stdin pipe failed while loading the writer path after \
                     {accepted} bytes: {error}"
                ));
            }
        }
    }
    Ok(accepted)
}

#[cfg(windows)]
const CONPTY_READY_MARKER: &[u8] = b"CONPTY_BACKPRESSURE_READY";
#[cfg(windows)]
const CONPTY_QUERY_MARKER: &[u8] = b"CONPTY_QUERY_SENT";

#[cfg(windows)]
fn scan_conpty_markers(window: &mut Vec<u8>, chunk: &[u8]) -> (bool, bool) {
    const CARRY: usize = CONPTY_READY_MARKER.len() - 1;

    window.extend_from_slice(chunk);
    let ready = window
        .windows(CONPTY_READY_MARKER.len())
        .any(|candidate| candidate == CONPTY_READY_MARKER);
    let query = window
        .windows(CONPTY_QUERY_MARKER.len())
        .any(|candidate| candidate == CONPTY_QUERY_MARKER);
    if window.len() > CARRY {
        let keep_from = window.len() - CARRY;
        window.copy_within(keep_from.., 0);
        window.truncate(CARRY);
    }
    (ready, query)
}

#[cfg(windows)]
struct BoundedDiagnostic {
    head: Vec<u8>,
    tail: Vec<u8>,
    total: usize,
}

#[cfg(windows)]
impl BoundedDiagnostic {
    const HEAD_CAP: usize = 32 * 1024;
    const TAIL_CAP: usize = 32 * 1024;

    fn new() -> Self {
        Self {
            head: Vec::with_capacity(Self::HEAD_CAP),
            tail: Vec::with_capacity(Self::TAIL_CAP),
            total: 0,
        }
    }

    fn push(&mut self, mut bytes: &[u8]) {
        self.total = self.total.saturating_add(bytes.len());
        if self.head.len() < Self::HEAD_CAP {
            let take = bytes.len().min(Self::HEAD_CAP - self.head.len());
            self.head.extend_from_slice(&bytes[..take]);
            bytes = &bytes[take..];
        }
        if bytes.is_empty() {
            return;
        }
        if bytes.len() >= Self::TAIL_CAP {
            self.tail.clear();
            self.tail
                .extend_from_slice(&bytes[bytes.len() - Self::TAIL_CAP..]);
            return;
        }
        let overflow = self
            .tail
            .len()
            .saturating_add(bytes.len())
            .saturating_sub(Self::TAIL_CAP);
        if overflow != 0 {
            self.tail.drain(..overflow);
        }
        self.tail.extend_from_slice(bytes);
    }

    fn finish(mut self) -> (Vec<u8>, usize) {
        let omitted = self
            .total
            .saturating_sub(self.head.len().saturating_add(self.tail.len()));
        self.head.extend_from_slice(&self.tail);
        (self.head, omitted)
    }
}

fn private_test_scratch_root() -> PathBuf {
    #[cfg(windows)]
    {
        std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .expect("Windows tests require LOCALAPPDATA or USERPROFILE")
    }
    #[cfg(not(windows))]
    {
        std::env::temp_dir()
    }
}

#[cfg(windows)]
const ECHO: [&str; 3] = ["cmd", "/c", "echo"];
#[cfg(unix)]
const ECHO: [&str; 1] = ["echo"];
const CWD_SPAWN_MARKER_ENV: &str = "KETTLE_EXEC_CWD_SPAWN_MARKER";

#[test]
fn cwd_spawn_marker_helper() {
    let Some(marker) = std::env::var_os(CWD_SPAWN_MARKER_ENV) else {
        return;
    };
    std::fs::write(marker, b"spawned").expect("write cwd spawn marker");
}

#[test]
fn exec_rejects_an_explicit_missing_cwd_before_spawn() {
    let scratch = tempfile::tempdir_in(private_test_scratch_root())
        .expect("create invalid-cwd scratch directory");
    let missing = scratch.path().join("missing-directory");
    let marker = scratch.path().join("child-spawned");
    let helper = std::env::current_exe().expect("resolve integration-test helper");
    let (code, out, err) = run_exec_with_env(
        &["--cwd", missing.to_str().unwrap()],
        &[
            helper.to_str().expect("integration-test path is UTF-8"),
            "--exact",
            "cwd_spawn_marker_helper",
            "--nocapture",
            "--test-threads=1",
        ],
        None,
        &[(CWD_SPAWN_MARKER_ENV, marker.to_str().unwrap())],
    );
    assert_eq!(code, 125, "stdout={out:?}; stderr={err:?}");
    assert!(
        err.contains("kettle exec: invalid --cwd:") && err.contains("missing-directory"),
        "missing explicit-cwd diagnostic: {err:?}"
    );
    assert!(!marker.exists(), "invalid --cwd still spawned the child");
}

#[cfg(unix)]
#[test]
fn exec_rejects_an_unsearchable_cwd_before_spawn() {
    use std::os::unix::fs::PermissionsExt as _;

    if rustix::process::geteuid().as_raw() == 0 {
        eprintln!("skipping unsearchable cwd test: root can search the directory");
        return;
    }
    let scratch = tempfile::tempdir_in(private_test_scratch_root()).unwrap();
    let blocked = scratch.path().join("unsearchable");
    std::fs::create_dir(&blocked).unwrap();
    std::fs::set_permissions(&blocked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let (code, out, err) = run_exec(
        &["--cwd", blocked.to_str().unwrap()],
        &["/usr/bin/true"],
        None,
    );
    std::fs::set_permissions(&blocked, std::fs::Permissions::from_mode(0o700)).unwrap();

    assert_eq!(code, 125, "stdout={out:?}; stderr={err:?}");
    let denied = std::io::Error::from_raw_os_error(libc::EACCES);
    assert_eq!(
        err.trim_end(),
        format!(
            "kettle exec: invalid --cwd: {}: {denied}",
            blocked.display()
        ),
    );
}

const CWD_REPORT_ENV: &str = "KETTLE_EXEC_CWD_REPORT";

#[test]
fn cwd_report_helper() {
    let Some(report) = std::env::var_os(CWD_REPORT_ENV) else {
        return;
    };
    let cwd = std::env::current_dir().expect("read the child's directory");
    // Raw bytes, so a directory whose name is not UTF-8 can be reported too.
    std::fs::write(report, cwd.as_os_str().as_encoded_bytes()).expect("write cwd report");
}

#[cfg(unix)]
#[test]
fn exec_accepts_a_relative_search_only_cwd() {
    use std::os::unix::fs::PermissionsExt as _;

    let scratch = tempfile::tempdir_in(private_test_scratch_root()).unwrap();
    let start = scratch.path().join("search-only");
    let report = scratch.path().join("child-cwd");
    std::fs::create_dir(&start).unwrap();
    std::fs::set_permissions(&start, std::fs::Permissions::from_mode(0o100)).unwrap();
    let output = kettle()
        .current_dir(scratch.path())
        .args(["exec", "--cwd", "search-only", "--timeout", "60", "--"])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", "cwd_report_helper"])
        .env(CWD_REPORT_ENV, &report)
        .stdin(Stdio::null())
        .output();
    std::fs::set_permissions(&start, std::fs::Permissions::from_mode(0o700)).unwrap();
    let output = output.expect("run kettle exec");

    let err = String::from_utf8_lossy(&output.stderr);
    if no_pty(output.status.code().unwrap_or(-1), &err) {
        eprintln!("skipping exec_accepts_a_relative_search_only_cwd: no PTY");
        return;
    }
    assert_eq!(output.status.code(), Some(0), "stderr={err:?}");
    assert_eq!(
        std::fs::read(&report).expect("child reported its directory"),
        std::fs::canonicalize(&start)
            .unwrap()
            .as_os_str()
            .as_encoded_bytes(),
    );
}

/// Without `--cwd` the child must start where `kettle exec` was started. The
/// PTY backend starts a child with no directory in `$HOME`, which would run
/// every command there, including MCP `kettle_run` calls without a `cwd`.
#[test]
fn exec_without_cwd_runs_in_the_current_directory() {
    let scratch = tempfile::tempdir_in(private_test_scratch_root())
        .expect("create cwd-inheritance scratch directory");
    let start = scratch.path().join("start");
    std::fs::create_dir(&start).unwrap();
    let report = scratch.path().join("child-cwd");
    let helper = std::env::current_exe().expect("resolve integration-test helper");
    let output = kettle()
        .current_dir(&start)
        .args(["exec", "--timeout", "60", "--"])
        .args([
            helper.to_str().expect("integration-test path is UTF-8"),
            "--exact",
            "cwd_report_helper",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CWD_REPORT_ENV, &report)
        .stdin(Stdio::null())
        .output()
        .expect("run kettle exec");
    let err = String::from_utf8_lossy(&output.stderr);
    if no_pty(output.status.code().unwrap_or(-1), &err) {
        eprintln!("skipping exec_without_cwd_runs_in_the_current_directory: no PTY");
        return;
    }
    assert_eq!(output.status.code(), Some(0), "stderr={err:?}");
    let child_cwd = std::fs::read_to_string(&report).expect("child reported its directory");
    assert_eq!(
        std::fs::canonicalize(&child_cwd).unwrap(),
        std::fs::canonicalize(&start).unwrap(),
        "the child did not start in kettle exec's directory"
    );
}

/// Linux allows directory names that are not UTF-8, so exec must start there
/// instead of rejecting the directory it was started in.
#[cfg(target_os = "linux")]
#[test]
fn exec_runs_in_a_directory_whose_name_is_not_utf8() {
    use std::os::unix::ffi::OsStrExt;

    let scratch = tempfile::tempdir_in(private_test_scratch_root())
        .expect("create non-UTF-8 cwd scratch directory");
    let start = scratch.path().join(std::ffi::OsStr::from_bytes(b"caf\xe9"));
    std::fs::create_dir(&start).unwrap();
    let report = scratch.path().join("child-cwd");
    let helper = std::env::current_exe().expect("resolve integration-test helper");
    let output = kettle()
        .current_dir(&start)
        .args(["exec", "--timeout", "60", "--"])
        .args([
            helper.to_str().expect("integration-test path is UTF-8"),
            "--exact",
            "cwd_report_helper",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CWD_REPORT_ENV, &report)
        .stdin(Stdio::null())
        .output()
        .expect("run kettle exec");
    let err = String::from_utf8_lossy(&output.stderr);
    if no_pty(output.status.code().unwrap_or(-1), &err) {
        eprintln!("skipping exec_runs_in_a_directory_whose_name_is_not_utf8: no PTY");
        return;
    }
    assert_eq!(output.status.code(), Some(0), "stderr={err:?}");
    let reported = std::fs::read(&report).expect("child reported its directory");
    assert_eq!(
        reported,
        std::fs::canonicalize(&start)
            .unwrap()
            .as_os_str()
            .as_bytes(),
        "the child did not start in kettle exec's directory"
    );
}

/// A current directory that was deleted cannot be inherited. Falling back to
/// `$HOME` would run the command somewhere the caller never named, so the run
/// fails before spawning, as an invalid `--cwd` does.
#[cfg(unix)]
#[test]
fn exec_in_a_deleted_directory_fails_before_spawn() {
    let scratch = tempfile::tempdir_in(private_test_scratch_root())
        .expect("create deleted-cwd scratch directory");
    let doomed = scratch.path().join("doomed");
    let marker = scratch.path().join("child-spawned");
    let helper = std::env::current_exe().expect("resolve integration-test helper");
    let output = Command::new("/bin/sh")
        .arg("-c")
        .arg(r#"mkdir "$1" && cd "$1" && rmdir "$1" && shift && exec "$@""#)
        .arg("sh")
        .arg(&doomed)
        .arg(env!("CARGO_BIN_EXE_kettle"))
        .args(["exec", "--timeout", "60", "--"])
        .args([
            helper.to_str().expect("integration-test path is UTF-8"),
            "--exact",
            "cwd_spawn_marker_helper",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CWD_SPAWN_MARKER_ENV, &marker)
        .stdin(Stdio::null())
        .output()
        .expect("run kettle exec from a deleted directory");
    let err = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(125), "stderr={err:?}");
    assert!(
        err.contains("kettle exec: cannot start in the current directory") && err.contains("--cwd"),
        "deleted-cwd diagnostic: {err:?}"
    );
    assert!(
        !marker.exists(),
        "a deleted current directory still spawned the child"
    );
}

/// `kettle exec` must not sleep a fixed turn whenever its output queue is
/// momentarily empty. With an 8 ms sleep and a four-slot queue, each turn would
/// move at most four PTY reads, about 5 KiB on macOS and 16 KiB on Linux, so
/// 32 MiB would take about 90 s on macOS and 16 s on Linux. The bound leaves
/// slow debug CI hosts room, so it catches that polling on macOS only.
/// `--timeout` turns a hang into a failure rather than a stuck test.
#[cfg(unix)]
#[test]
fn exec_streams_a_large_output_without_idle_polling() {
    const SIZE: usize = 32 * 1024 * 1024;
    let script = format!("head -c {SIZE} /dev/zero | tr '\\0' a");
    let started = std::time::Instant::now();
    let (code, out, err) = run_exec(&["--timeout", "60"], &["sh", "-c", &script], None);
    let elapsed = started.elapsed();
    if no_pty(code, &err) {
        eprintln!("skipping exec_streams_a_large_output_without_idle_polling: no PTY");
        return;
    }
    assert_eq!(code, 0, "stderr: {err}");
    assert_eq!(out.bytes().filter(|&byte| byte == b'a').count(), SIZE);
    assert!(
        elapsed < std::time::Duration::from_secs(20),
        "32 MiB through kettle exec took {elapsed:?}"
    );
}

#[test]
fn exec_streams_stdout_and_exits_zero() {
    let mut argv: Vec<&str> = ECHO.to_vec();
    argv.push("agent-marker-7f3");
    // strip-ansi so we assert on clean text (raw includes ConPTY handshake).
    let (code, out, err) = run_exec(&["--strip-ansi"], &argv, None);
    if no_pty(code, &err) {
        eprintln!("skipping exec_streams_stdout_and_exits_zero: no PTY");
        return;
    }
    assert_eq!(code, 0, "stderr: {err}");
    // Print stderr too. Empty stdout is the symptom every candidate cause
    // shares, while stderr can tell "the child produced nothing" from "we
    // stopped reading too early" (for example, "asciicast capture stopped").
    if !out.contains("agent-marker-7f3") {
        // Self-diagnose, because this failure is rare. Did the child produce
        // nothing, or did we stop reading before it did? `--strip-ansi` is on
        // above, so an empty result may also mean the stripper consumed
        // everything. Re-run raw, and report both.
        let (raw_code, raw_out, raw_err) = run_exec(&[], &argv, None);
        panic!(
            "exec produced no marker.\n\
             stripped: code={code} stdout={out:?} stderr={err:?}\n\
             raw retry: code={raw_code} stdout={raw_out:?} stderr={raw_err:?}\n\
             raw retry contained the marker: {}\n\
             If the raw retry DOES contain it, the loss is in this run's read \
             or strip path, not in the child. If it does NOT, the child or the \
             PTY read is the place to look.",
            raw_out.contains("agent-marker-7f3")
        );
    }
}

#[test]
fn exec_propagates_child_exit_code() {
    #[cfg(windows)]
    let argv = ["cmd", "/c", "exit", "3"];
    #[cfg(unix)]
    let argv = ["sh", "-c", "exit 3"];
    let (code, _out, err) = run_exec(&[], &argv, None);
    if no_pty(code, &err) {
        eprintln!("skipping exec_propagates_child_exit_code: no PTY");
        return;
    }
    assert_eq!(code, 3, "exit code must propagate; stderr: {err}");
}

#[test]
fn exec_timeout_returns_124() {
    // A command that would run far longer than the timeout.
    #[cfg(windows)]
    let argv = ["cmd", "/c", "pause"];
    #[cfg(unix)]
    let argv = ["sh", "-c", "sleep 30"];
    let start = Instant::now();
    let (code, _out, err) = run_exec(&["--timeout", "1.0"], &argv, None);
    if no_pty(code, &err) {
        eprintln!("skipping exec_timeout_returns_124: no PTY");
        return;
    }
    assert_eq!(code, 124, "timeout must exit 124; stderr: {err}");
    // Every byte reached the reader, so a delivery warning here would be false
    // and teach callers to ignore the real one.
    assert!(
        !err.contains("stdout was not fully delivered"),
        "a quiet command's timeout reported undelivered output: {err:?}"
    );
    assert!(
        start.elapsed() < Duration::from_secs(15),
        "timeout took too long: {:?}",
        start.elapsed()
    );
}

#[cfg(unix)]
fn assert_child_gone(pid_file: &std::path::Path) {
    let pid: libc::pid_t = std::fs::read_to_string(pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(pid > 1);
    // SAFETY: signal zero only probes the fixture's positive PID.
    let result = unsafe { libc::kill(pid, 0) };
    assert_eq!(result, -1, "child {pid} is still running");
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ESRCH)
    );
}

#[cfg(unix)]
#[test]
fn closed_stderr_preserves_exec_child_cleanup() {
    let scratch = tempfile::tempdir().unwrap();
    let pid = scratch.path().join("pid");
    let argv = [
        "sh",
        "-c",
        r#"echo $$ > "$1"; exec sleep 30"#,
        "sh",
        pid.to_str().unwrap(),
    ];
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let output = kettle()
        .arg("exec")
        .env("RUST_LOG", "debug")
        .args(["--timeout", "1", "--"])
        .args(argv)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(writer)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(124), "exec: {}", output.status);
    assert_child_gone(&pid);
}

#[cfg(target_os = "macos")]
#[test]
fn exec_timeout_stops_same_session_process_groups() {
    use std::os::unix::process::CommandExt as _;

    // SAFETY: probe the system library before spawning a separate group.
    if unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"proc_signal_with_audittoken".as_ptr()) }.is_null()
    {
        eprintln!("SKIP: macOS lacks token-based signaling");
        return;
    }
    if let Some(pid) = std::env::var_os("KETTLE_TEST_GROUP_PID") {
        let mut child = Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap();
        std::fs::write(pid, child.id().to_string()).unwrap();
        child.wait().unwrap();
        return;
    }
    let exe = std::env::current_exe().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let pid = scratch.path().join("pid");
    let (code, out, err) = run_exec_with_env(
        &["--timeout", "1"],
        &[
            exe.to_str().unwrap(),
            "--exact",
            "exec_timeout_stops_same_session_process_groups",
        ],
        None,
        &[("KETTLE_TEST_GROUP_PID", pid.to_str().unwrap())],
    );
    if no_pty(code, &err) {
        eprintln!("skipping exec_timeout_stops_same_session_process_groups: no PTY");
        return;
    }
    assert_eq!(code, 124, "stdout={out:?}; stderr={err:?}");
    assert_child_gone(&pid);
}

#[cfg(target_os = "macos")]
#[test]
fn exec_normal_exit_does_not_time_out_on_background_helper() {
    use std::os::unix::process::CommandExt as _;

    const BG_DIR: &str = "KETTLE_TEST_BG_DIR";
    if let Some(dir) = std::env::var_os(BG_DIR) {
        let _child = Command::new("/bin/sh")
            .args([
                "-c",
                r#"i=0
                while [ -d "$0" ] && [ $i -lt 100 ]; do
                    if [ -f "$0/probe" ]; then : > "$0/reply"; exit; fi
                    sleep 0.1
                    i=$((i+1))
                done"#,
            ])
            .arg(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap();
        std::process::exit(0);
    }

    let exe = std::env::current_exe().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let (code, out, err) = run_exec_with_env(
        &["--timeout", "2"],
        &[
            exe.to_str().unwrap(),
            "--exact",
            "exec_normal_exit_does_not_time_out_on_background_helper",
        ],
        None,
        &[(BG_DIR, scratch.path().to_str().unwrap())],
    );
    if no_pty(code, &err) {
        eprintln!("skipping exec_normal_exit_does_not_time_out_on_background_helper: no PTY");
        return;
    }
    assert_eq!(
        code, 0,
        "normal completion with a closed-fd helper must not time out: stdout={out:?}; stderr={err:?}"
    );
    std::fs::write(scratch.path().join("probe"), []).unwrap();
    let reply = scratch.path().join("reply");
    kettle_test_support::poll_until(Duration::from_secs(2), || reply.is_file().then_some(()))
        .expect("background helper did not acknowledge normal exit");
}

/// A descendant that leaves the PTY session with `setsid` is out of reach of
/// the session teardown. `kettle exec` adopts it as a child subreaper, so the
/// timeout still stops it.
#[cfg(target_os = "linux")]
#[test]
fn exec_timeout_stops_a_descendant_that_left_the_session() {
    use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};

    /// The process's state and start time in clock ticks: /proc stat fields
    /// 3 and 22.
    fn state_and_start(pid: libc::pid_t) -> Option<(char, u64)> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let (_, rest) = stat.rsplit_once(") ")?;
        let mut fields = rest.split_ascii_whitespace();
        let state = fields.next()?.chars().next()?;
        Some((state, fields.nth(18)?.parse().ok()?))
    }

    /// Kills the fixture if it is still running, and nothing else: the PID is
    /// pinned with a pidfd, then its start time is compared, so a PID reused
    /// after the fixture was reaped is left alone.
    struct KillIfStillTheFixture {
        pid: libc::pid_t,
        started: u64,
    }
    impl Drop for KillIfStillTheFixture {
        fn drop(&mut self) {
            // SAFETY: pidfd_open takes a PID and flags and returns a new
            // descriptor or -1.
            let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, self.pid, 0) };
            let Ok(raw) = libc::c_int::try_from(raw) else {
                return;
            };
            if raw < 0 {
                return;
            }
            // SAFETY: pidfd_open returned a new descriptor this test owns.
            let pidfd = unsafe { OwnedFd::from_raw_fd(raw) };
            if state_and_start(self.pid).is_some_and(|(_, started)| started == self.started) {
                // SAFETY: a live pidfd, SIGKILL, ordinary signal semantics.
                unsafe {
                    libc::syscall(
                        libc::SYS_pidfd_send_signal,
                        pidfd.as_raw_fd(),
                        libc::SIGKILL,
                        std::ptr::null::<libc::siginfo_t>(),
                        0,
                    );
                }
            }
        }
    }

    let argv = [
        "sh",
        "-c",
        "setsid sh -c 'echo ESCAPED $$ $(cut -d \" \" -f 22 /proc/$$/stat) END; \
         exec sleep 60' </dev/null & sleep 60",
    ];
    let (code, out, err) = run_exec(&["--timeout", "2", "--strip-ansi"], &argv, None);
    if no_pty(code, &err) {
        eprintln!("skipping exec_timeout_stops_a_descendant_that_left_the_session: no PTY");
        return;
    }
    let (pid, started) = out
        .split("ESCAPED ")
        .nth(1)
        .and_then(|tail| tail.split_once(" END"))
        .and_then(|(fields, _)| {
            let (pid, started) = fields.split_once(' ')?;
            Some((
                pid.parse::<libc::pid_t>().ok()?,
                started.parse::<u64>().ok()?,
            ))
        })
        .unwrap_or_else(|| {
            panic!("fixture did not report its PID; stdout {out:?}, stderr {err:?}")
        });
    let _cleanup = KillIfStillTheFixture { pid, started };
    assert_eq!(code, 124, "a contained timeout exits 124; stderr: {err}");
    let state = state_and_start(pid)
        .filter(|&(_, now)| now == started)
        .map(|(state, _)| state);
    assert!(
        matches!(state, None | Some('Z' | 'X')),
        "the descendant that left the session is still running (state {state:?})"
    );
}

const STDOUT_FLOOD_MARKER_ENV: &str = "KETTLE_EXEC_STDOUT_FLOOD_MARKER";
const STDOUT_FLOOD_EXEC_TIMEOUT: &str = "8.0";
const STDOUT_FLOOD_READY_BUDGET: Duration = Duration::from_secs(4);
const STDOUT_FLOOD_POST_READY_BOUND: Duration = Duration::from_secs(12);
#[cfg(any(windows, target_os = "linux"))]
const STDOUT_FAILURE_PID_ENV: &str = "KETTLE_EXEC_STDOUT_FAILURE_PID";
#[cfg(any(windows, target_os = "linux"))]
const OUTPUT_DELIVERY_EXIT_CODE: i32 = 74;

#[cfg(target_os = "linux")]
const STDOUT_BURST_PID_ENV: &str = "KETTLE_EXEC_STDOUT_BURST_PID";
#[cfg(target_os = "linux")]
const STDOUT_BURST_BYTES_ENV: &str = "KETTLE_EXEC_STDOUT_BURST_BYTES";
#[cfg(target_os = "linux")]
const STDOUT_BURST_CHILD_EXIT_CODE: i32 = 23;
#[cfg(target_os = "linux")]
const STDOUT_BURST_EXEC_TIMEOUT: &str = "8.0";
#[cfg(target_os = "linux")]
const STDOUT_BURST_SETUP_BUDGET: Duration = Duration::from_secs(4);
#[cfg(target_os = "linux")]
const STDOUT_BURST_POST_EXIT_BOUND: Duration = Duration::from_secs(12);

#[cfg(target_os = "linux")]
fn sized_unread_pipe() -> (std::fs::File, Stdio, usize, usize) {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    let mut descriptors = [-1; 2];
    // SAFETY: `descriptors` has room for the two fds written by pipe2.
    if unsafe { libc::pipe2(descriptors.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        panic!(
            "create deterministic unread-stdout pipe: {}",
            std::io::Error::last_os_error()
        );
    }
    // SAFETY: a successful pipe2 returned two distinct owned descriptors.
    let reader = unsafe { OwnedFd::from_raw_fd(descriptors[0]) };
    // SAFETY: Successful pipe2 returned this distinct writer fd, whose
    // sole ownership moves to OwnedFd; the reader owns the other end.
    let writer = unsafe { OwnedFd::from_raw_fd(descriptors[1]) };

    // Shrinking before spawn removes dependence on the host's adaptive pipe
    // sizing and gives the fixture an exact capacity it can preload.
    // SAFETY: sysconf has no pointer arguments and does not mutate Rust state.
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    assert!(page_size > 0, "Linux must report a positive page size");
    let requested_capacity =
        libc::c_int::try_from(page_size).expect("page size must fit Linux fcntl");
    let resized =
        // SAFETY: writer is a live pipe descriptor and F_SETPIPE_SZ takes an int.
        unsafe { libc::fcntl(writer.as_raw_fd(), libc::F_SETPIPE_SZ, requested_capacity) };
    if resized < 0 {
        panic!(
            "shrink deterministic unread-stdout pipe: {}",
            std::io::Error::last_os_error()
        );
    }
    // SAFETY: F_GETPIPE_SZ and fpathconf only inspect the live pipe descriptor.
    let capacity = unsafe { libc::fcntl(reader.as_raw_fd(), libc::F_GETPIPE_SZ) };
    // SAFETY: reader owns a live pipe fd and _PC_PIPE_BUF is a valid
    // fpathconf selector with no pointer arguments.
    let atomic_write = unsafe { libc::fpathconf(reader.as_raw_fd(), libc::_PC_PIPE_BUF) };
    assert!(capacity > 0, "Linux pipe capacity must be positive");
    assert!(atomic_write > 0, "Linux PIPE_BUF must be positive");

    let capacity = usize::try_from(capacity).unwrap();
    let reader = std::fs::File::from(reader);
    let mut writer = std::fs::File::from(writer);
    writer
        .write_all(&vec![b'p'; capacity])
        .expect("preload deterministic unread-stdout pipe");
    assert_eq!(
        unread_pipe_bytes(&reader),
        capacity,
        "preloaded unread-stdout pipe must be full before spawn"
    );

    (
        reader,
        Stdio::from(writer),
        capacity,
        usize::try_from(atomic_write).unwrap(),
    )
}

#[cfg(target_os = "linux")]
fn unread_pipe_bytes(reader: &std::fs::File) -> usize {
    use std::os::fd::AsRawFd;

    let mut available: libc::c_int = 0;
    // SAFETY: FIONREAD writes one c_int to the supplied live pointer.
    if unsafe { libc::ioctl(reader.as_raw_fd(), libc::FIONREAD, &mut available) } != 0 {
        panic!(
            "inspect deterministic unread-stdout pipe: {}",
            std::io::Error::last_os_error()
        );
    }
    usize::try_from(available).expect("Linux FIONREAD cannot report negative bytes")
}

#[cfg(target_os = "linux")]
fn linux_process_has_exited(pid: u32) -> bool {
    let stat = match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return true,
        Err(error) => panic!("read helper process state for pid {pid}: {error}"),
    };
    // The comm field is parenthesized and may itself contain spaces or `)`, so
    // split at the final delimiter before reading the one-byte state field.
    let (_, after_comm) = stat
        .rsplit_once(") ")
        .unwrap_or_else(|| panic!("malformed /proc/{pid}/stat: {stat:?}"));
    matches!(after_comm.as_bytes().first(), Some(b'Z' | b'X' | b'x'))
}

#[cfg(windows)]
fn windows_process_has_exited(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };

    // SAFETY: the fixture published its positive process id. The returned
    // synchronization-only handle is closed before returning.
    let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if process.is_null() {
        return true;
    }
    // SAFETY: OpenProcess returned this live synchronization handle,
    // which remains open throughout the wait.
    let exited = unsafe { WaitForSingleObject(process, 0) } == WAIT_OBJECT_0;
    // SAFETY: OpenProcess transferred this handle to us; this is its only close.
    unsafe { CloseHandle(process) };
    exited
}

#[cfg(any(windows, target_os = "linux"))]
fn stdout_failure_child_has_exited(pid: u32) -> bool {
    #[cfg(windows)]
    {
        windows_process_has_exited(pid)
    }
    #[cfg(target_os = "linux")]
    {
        linux_process_has_exited(pid)
    }
}

#[test]
fn stdout_flood_helper() {
    let Some(marker) = std::env::var_os(STDOUT_FLOOD_MARKER_ENV) else {
        return;
    };
    std::fs::write(marker, b"ready").expect("publish stdout-flood readiness");

    let block = [b'x'; 8192];
    let mut stdout = std::io::stdout().lock();
    loop {
        stdout.write_all(&block).expect("write stdout-flood block");
        stdout.flush().expect("flush stdout-flood block");
    }
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn stdout_until_killed_helper() {
    let Some(pid_path) = std::env::var_os(STDOUT_FAILURE_PID_ENV) else {
        return;
    };
    publish_helper_pid_with(std::path::Path::new(&pid_path), std::process::id(), || {})
        .expect("publish stdout-failure helper pid");
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "STDOUT_FAILURE_HELPER_READY").unwrap();
    stdout.flush().unwrap();
    let block = [b'x'; 8192];
    loop {
        stdout.write_all(&block).unwrap();
        stdout.flush().unwrap();
    }
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn exec_reports_a_broken_stdout_and_reaps_the_child() {
    let scratch = tempfile::tempdir_in(private_test_scratch_root())
        .expect("create stdout-failure scratch directory");
    let pid_path = scratch.path().join("child.pid");
    let helper = std::env::current_exe().expect("resolve integration-test helper");
    let mut cmd = kettle();
    cmd.args([
        "exec",
        "--",
        helper.to_str().expect("integration-test path is UTF-8"),
        "--exact",
        "stdout_until_killed_helper",
        "--nocapture",
        "--test-threads=1",
    ]);
    cmd.env(STDOUT_FAILURE_PID_ENV, &pid_path);
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("spawn stdout-failure exec");
    let stdout = child.stdout.take().expect("piped stdout");
    let (stdout, prefix) = match stdout_failure_readiness(stdout, Duration::from_secs(5)) {
        Ok(ready) => ready,
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            panic!("stdout-failure helper readiness expired");
        }
    };

    // Closing the only read handle makes the next real stdout write fail with
    // BrokenPipe/ERROR_BROKEN_PIPE. This is distinct from a merely stalled
    // reader, which the deadline tests below exercise.
    drop(stdout);
    let watchdog = Instant::now() + Duration::from_secs(10);
    let (status, watchdog_killed) = loop {
        if let Some(status) = child.try_wait().expect("poll stdout-failure exec") {
            break (status, false);
        }
        if Instant::now() >= watchdog {
            child.kill().expect("kill hung stdout-failure exec");
            break (
                child.wait().expect("wait for killed stdout-failure exec"),
                true,
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let mut err = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut err)
        .unwrap();
    let code = status.code().unwrap_or(-1);
    if no_pty(code, &err) {
        eprintln!("skipping exec_reports_a_broken_stdout_and_reaps_the_child: no PTY");
        return;
    }
    assert!(
        pid_path.exists(),
        "helper never became ready; prefix={prefix:?}; stderr={err:?}"
    );
    assert!(
        !watchdog_killed,
        "broken stdout hung Kettle; stderr={err:?}"
    );
    assert_eq!(
        code, OUTPUT_DELIVERY_EXIT_CODE,
        "status={status:?}; stderr={err:?}"
    );
    assert!(
        err.contains("kettle exec: stdout delivery failed:"),
        "missing stdout failure diagnostic: {err:?}"
    );

    let pid = std::fs::read_to_string(&pid_path)
        .unwrap()
        .trim()
        .parse::<u32>()
        .unwrap();
    let reap_deadline = Instant::now() + Duration::from_secs(2);
    while !stdout_failure_child_has_exited(pid) && Instant::now() < reap_deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        stdout_failure_child_has_exited(pid),
        "stdout-producing child {pid} survived delivery failure"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn stdout_burst_then_exit_helper() {
    let Some(pid_path) = std::env::var_os(STDOUT_BURST_PID_ENV) else {
        return;
    };
    let burst_bytes: usize = std::env::var(STDOUT_BURST_BYTES_ENV)
        .expect("stdout-burst byte count")
        .parse()
        .expect("stdout-burst byte count is an integer");
    publish_helper_pid_with(std::path::Path::new(&pid_path), std::process::id(), || {})
        .expect("publish stdout-burst helper pid");

    // This helper must EXIT while its output is still undelivered; that is the
    // premise of `exec_timeout_bounds_stalled_output_after_child_exit` below.
    // Kettle's own stdout is stalled before this process starts, so once
    // Kettle's bounded queues fill it stops draining the PTY, and a blocking
    // `write_all` of the full burst parks here forever: the helper never exits,
    // the setup loop times out, and the test fails having proven nothing. How
    // much Kettle absorbs first depends on how it chunks PTY reads, which makes
    // that failure intermittent.
    //
    // So push what the PTY will accept and then leave. Writing the descriptor
    // directly keeps the accounting honest — Rust's `Stdout` is a `LineWriter`,
    // and this payload has no newlines, so buffered writes would report progress
    // the kernel never took.
    //
    // SAFETY: `fcntl`/`write` address this process's own stdout. The flags are
    // read back before being modified so no unrelated bit is cleared, and the
    // pointer/length pair always describes an initialized prefix of `block`.
    unsafe {
        let flags = libc::fcntl(1, libc::F_GETFL);
        assert!(flags != -1, "read stdout descriptor flags");
        assert!(
            libc::fcntl(1, libc::F_SETFL, flags | libc::O_NONBLOCK) != -1,
            "make the burst descriptor non-blocking"
        );
    }
    let block = [b'x'; 8192];
    let mut remaining = burst_bytes;
    while remaining != 0 {
        let count = remaining.min(block.len());
        // SAFETY: block is initialized and count is at most block.len(); write
        // borrows that readable prefix only for this call on the fixture's stdout.
        let written = unsafe { libc::write(1, block.as_ptr().cast(), count) };
        if written > 0 {
            remaining -= written as usize;
            continue;
        }
        let error = std::io::Error::last_os_error();
        match error.kind() {
            // The PTY will take no more; Kettle is holding what it already has.
            std::io::ErrorKind::WouldBlock => break,
            std::io::ErrorKind::Interrupted => continue,
            _ if written == 0 => break,
            _ => panic!("write finite stdout burst: {error}"),
        }
    }
    std::process::exit(STDOUT_BURST_CHILD_EXIT_CODE);
}

#[test]
fn exec_timeout_survives_an_unread_stdout_pipe() {
    let scratch = tempfile::tempdir_in(private_test_scratch_root())
        .expect("create stdout-backpressure scratch directory");
    let marker = scratch.path().join("child-ready");
    let helper = std::env::current_exe().expect("resolve integration-test helper");
    let mut cmd = kettle();
    cmd.args([
        "exec",
        "--timeout",
        STDOUT_FLOOD_EXEC_TIMEOUT,
        "--",
        helper.to_str().expect("integration-test path is UTF-8"),
        "--exact",
        "stdout_flood_helper",
        "--nocapture",
        "--test-threads=1",
    ]);
    cmd.env(STDOUT_FLOOD_MARKER_ENV, &marker);
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());

    let mut child = cmd.spawn().expect("spawn stdout-backpressured exec");
    // Deliberately retain this read end without consuming it until Kettle has
    // exited. The helper's fixed-size writes must eventually fill this finite
    // OS pipe; unlike ConPTY input, this precondition does not depend on an
    // unbounded downstream buffer ever reporting saturation.
    let mut unread_stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    // Keep setup and the behavior under test in separate timing windows. The
    // parent declares setup failure four seconds before Kettle's timeout can
    // fire; once ready, the helper has at least four seconds to fill the finite
    // unread pipe. Thus exit 124 cannot win the readiness race, and a ready
    // fixture cannot reach the timeout without sustained stdout flooding.
    let ready_deadline = Instant::now() + STDOUT_FLOOD_READY_BUDGET;
    while !marker.exists() && Instant::now() < ready_deadline {
        if child
            .try_wait()
            .expect("poll stdout-backpressured exec")
            .is_some()
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    if !marker.exists() {
        let status = child
            .try_wait()
            .expect("poll unready stdout-backpressured exec")
            .unwrap_or_else(|| {
                child
                    .kill()
                    .expect("kill unready stdout-backpressured exec");
                child
                    .wait()
                    .expect("wait for killed stdout-backpressured exec")
            });
        let mut out = Vec::new();
        unread_stdout.read_to_end(&mut out).unwrap();
        let mut err = String::new();
        stderr.read_to_string(&mut err).unwrap();
        if no_pty(status.code().unwrap_or(-1), &err) {
            eprintln!("skipping exec_timeout_survives_an_unread_stdout_pipe: no PTY");
            return;
        }
        panic!(
            "stdout-flood helper never became ready; status={status:?}; \
             stderr={err:?}; stdout={:?}",
            String::from_utf8_lossy(&out)
        );
    }

    let ready_at = Instant::now();
    let watchdog = ready_at + STDOUT_FLOOD_POST_READY_BOUND;
    let (status, watchdog_killed) = loop {
        if let Some(status) = child.try_wait().expect("poll stdout-backpressured exec") {
            break (status, false);
        }
        if Instant::now() >= watchdog {
            child
                .kill()
                .expect("kill stdout-backpressured exec after watchdog");
            break (
                child
                    .wait()
                    .expect("wait for watchdog-killed stdout-backpressured exec"),
                true,
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let elapsed_after_ready = ready_at.elapsed();
    let mut out = Vec::new();
    unread_stdout.read_to_end(&mut out).unwrap();
    let mut err = String::new();
    stderr.read_to_string(&mut err).unwrap();
    let flood_bytes = out.iter().filter(|&&byte| byte == b'x').count();

    assert!(
        !watchdog_killed,
        "unread stdout suppressed kettle exec timeout for {elapsed_after_ready:?}; \
         stderr={err:?}; buffered stdout bytes={}",
        out.len()
    );
    assert_eq!(
        status.code(),
        Some(124),
        "stdout-backpressured timeout must exit 124; stderr={err:?}"
    );
    assert!(
        err.contains("stdout was not fully delivered before the run stopped"),
        "timeout must retain the abandoned-output warning: {err:?}"
    );
    assert!(
        elapsed_after_ready < STDOUT_FLOOD_POST_READY_BOUND,
        "stdout-backpressured timeout took {elapsed_after_ready:?}"
    );
    assert!(
        flood_bytes >= 1024,
        "stdout-flood helper did not fill the unread pipe: \
         flood bytes={flood_bytes}; buffered stdout bytes={}",
        out.len()
    );
    eprintln!(
        "unread-stdout reproduction: exit={:?}, after_ready={elapsed_after_ready:?}, \
         pipe_buffered_bytes={}, flood_bytes={flood_bytes}",
        status.code(),
        out.len()
    );
}

#[cfg(target_os = "linux")]
#[test]
fn exec_timeout_bounds_stalled_output_after_child_exit() {
    let scratch = tempfile::tempdir_in(private_test_scratch_root())
        .expect("create exited-child stdout-backpressure scratch directory");
    let pid_path = scratch.path().join("child.pid");
    let helper = std::env::current_exe().expect("resolve integration-test helper");
    let (mut unread_stdout, child_stdout, pipe_capacity, pipe_buf) = sized_unread_pipe();

    // Keep the requested 64-128 KiB child burst, but derive the exact count
    // from the pipe Kettle will inherit. The pipe was filled before spawn, so
    // Kettle's first stdout write is deterministically stalled; setup then
    // proves that the finite-burst helper is already a zombie or gone.
    let burst_bytes = (64 * 1024).max(pipe_capacity.saturating_add(pipe_buf));
    assert!(
        (64 * 1024..=128 * 1024).contains(&burst_bytes),
        "derived burst escaped the 64-128 KiB regression window: \
         burst={burst_bytes}, pipe_capacity={pipe_capacity}, PIPE_BUF={pipe_buf}"
    );

    let mut cmd = kettle();
    cmd.args([
        "exec",
        "--timeout",
        STDOUT_BURST_EXEC_TIMEOUT,
        "--",
        helper.to_str().expect("integration-test path is UTF-8"),
        "--exact",
        "stdout_burst_then_exit_helper",
        "--nocapture",
        "--test-threads=1",
    ]);
    cmd.env(STDOUT_BURST_PID_ENV, &pid_path);
    cmd.env(STDOUT_BURST_BYTES_ENV, burst_bytes.to_string());
    cmd.stdin(Stdio::null());
    cmd.stdout(child_stdout);
    cmd.stderr(Stdio::piped());

    let started = Instant::now();
    let mut child = cmd
        .spawn()
        .expect("spawn exited-child stdout-backpressured exec");
    // `Command` retains its configured Stdio so it can be spawned again. Drop
    // that parent-side writer now; otherwise diagnostic `read_to_end` would
    // keep its own custom pipe open after Kettle exits.
    drop(cmd);
    let mut stderr = child.stderr.take().expect("piped stderr");

    let setup_deadline = started + STDOUT_BURST_SETUP_BUDGET;
    let mut helper_pid = None;
    let mut buffered_bytes = 0usize;
    let mut helper_exited = false;
    while Instant::now() < setup_deadline {
        if helper_pid.is_none()
            && let Ok(pid) = std::fs::read_to_string(&pid_path)
        {
            helper_pid = Some(pid.trim().parse::<u32>().expect("helper pid is an integer"));
        }
        buffered_bytes = unread_pipe_bytes(&unread_stdout);
        helper_exited = helper_pid.is_some_and(linux_process_has_exited);
        if helper_exited {
            break;
        }
        if child
            .try_wait()
            .expect("poll exited-child stdout-backpressured exec")
            .is_some()
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    if buffered_bytes != pipe_capacity || !helper_exited {
        let status = child
            .try_wait()
            .expect("poll invalid exited-child fixture")
            .unwrap_or_else(|| {
                child.kill().expect("kill invalid exited-child fixture");
                child.wait().expect("wait for invalid exited-child fixture")
            });
        let mut out = Vec::new();
        unread_stdout.read_to_end(&mut out).unwrap();
        let mut err = String::new();
        stderr.read_to_string(&mut err).unwrap();
        if no_pty(status.code().unwrap_or(-1), &err) {
            eprintln!("skipping exec_timeout_bounds_stalled_output_after_child_exit: no PTY");
            return;
        }
        panic!(
            "exited-child fixture did not establish its prerequisites; \
             status={status:?}; helper_pid={helper_pid:?}; helper_exited={helper_exited}; \
             pipe={buffered_bytes}/{pipe_capacity}; burst={burst_bytes}; \
             stderr={err:?}; stdout={:?}",
            String::from_utf8_lossy(&out)
        );
    }

    let child_exit_observed_at = Instant::now();
    let watchdog = child_exit_observed_at + STDOUT_BURST_POST_EXIT_BOUND;
    let (status, watchdog_killed) = loop {
        if let Some(status) = child
            .try_wait()
            .expect("poll exited-child stdout-backpressured exec")
        {
            break (status, false);
        }
        if Instant::now() >= watchdog {
            child
                .kill()
                .expect("kill hung exited-child stdout-backpressured exec");
            break (
                child
                    .wait()
                    .expect("wait for watchdog-killed exited-child exec"),
                true,
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let elapsed_after_child_exit = child_exit_observed_at.elapsed();
    let buffered_at_exit = unread_pipe_bytes(&unread_stdout);
    let mut out = Vec::new();
    unread_stdout.read_to_end(&mut out).unwrap();
    let mut err = String::new();
    stderr.read_to_string(&mut err).unwrap();

    assert!(
        !watchdog_killed,
        "child exited but unread stdout defeated kettle exec's deadline for \
         {elapsed_after_child_exit:?}; helper_pid={helper_pid:?}; \
         pipe={buffered_at_exit}/{pipe_capacity}; burst={burst_bytes}; \
         stderr={err:?}; stdout bytes={}",
        out.len()
    );
    assert_eq!(
        status.code(),
        Some(124),
        "the operation deadline covers lossless trailing-output delivery; a \
         collected child status cannot turn abandoned output into success; stderr={err:?}"
    );
    assert!(
        err.contains("stdout was not fully delivered before the run stopped"),
        "post-exit deadline must retain the abandoned-output warning: {err:?}"
    );
    assert!(
        elapsed_after_child_exit < STDOUT_BURST_POST_EXIT_BOUND,
        "post-exit output drain took {elapsed_after_child_exit:?}"
    );
    assert_eq!(
        buffered_at_exit, pipe_capacity,
        "the parent never read, so the proven-full stdout pipe must remain full"
    );
    eprintln!(
        "exited-child unread-stdout reproduction: exit={:?}, \
         after_child_exit={elapsed_after_child_exit:?}, \
         pipe={buffered_at_exit}/{pipe_capacity}, burst={burst_bytes}",
        status.code()
    );
}

#[cfg(unix)]
#[test]
fn exec_forwards_piped_stdin() {
    let argv = [
        "sh",
        "-c",
        "IFS= read -r line; printf 'stdin:%s\\n' \"$line\"",
    ];

    let (code, out, err) = run_exec(
        &["--timeout", "5.0", "--strip-ansi"],
        &argv,
        Some(b"agent-stdin-42\n"),
    );
    if no_pty(code, &err) {
        eprintln!("skipping exec_forwards_piped_stdin: no PTY");
        return;
    }
    assert_eq!(code, 0, "stderr: {err}");
    assert!(out.contains("stdin:agent-stdin-42"), "stdout was: {out:?}");
}

#[cfg(windows)]
#[test]
fn exec_forwards_delimited_piped_stdin_through_conpty() {
    let helper = std::env::current_exe().expect("resolve integration-test helper");
    let helper = helper.to_str().expect("integration-test path is UTF-8");
    let argv = [
        helper,
        "--exact",
        "windows_piped_stdin_helper",
        "--nocapture",
        "--test-threads=1",
    ];
    let payload = b"agent-windows-stdin-42\n";
    let (code, out, err) = run_exec_with_env(
        &["--timeout", "5.0", "--strip-ansi"],
        &argv,
        Some(payload),
        &[("KETTLE_EXEC_WINDOWS_STDIN_HELPER", "1")],
    );
    if no_pty(code, &err) {
        eprintln!("skipping exec_forwards_delimited_piped_stdin_through_conpty: no PTY");
        return;
    }
    assert_eq!(code, 0, "stderr: {err}; stdout: {out:?}");
    assert!(
        out.contains("WINDOWS_PIPE_DELIMITED_OK"),
        "native ConPTY child did not receive exact delimited input: {out:?}"
    );
}

#[cfg(windows)]
const CONPTY_LATE_DESCENDANT_ENV: &str = "KETTLE_EXEC_CONPTY_LATE_DESCENDANT";

/// The direct child may exit while a same-console descendant is still alive
/// and able to write. Quiet is not permission to close ConPTY in that state:
/// ClosePseudoConsole sends connected clients a close event and can erase the
/// descendant's promised output while Kettle still reports the parent's zero.
#[cfg(windows)]
#[test]
fn exec_waits_for_a_live_conpty_descendant_before_closing_the_transport() {
    let helper = std::env::current_exe().expect("resolve integration-test helper");
    let helper = helper.to_str().expect("integration-test path is UTF-8");
    let argv = [
        helper,
        "--exact",
        "windows_conpty_late_descendant_helper",
        "--nocapture",
        "--test-threads=1",
    ];
    let started = Instant::now();
    let (code, out, err) = run_exec_with_env(
        &["--timeout", "8.0", "--strip-ansi"],
        &argv,
        None,
        &[(CONPTY_LATE_DESCENDANT_ENV, "parent")],
    );
    if no_pty(code, &err) {
        eprintln!("skipping live ConPTY descendant check: no PTY");
        return;
    }
    assert_eq!(code, 0, "stderr: {err}; stdout: {out:?}");
    assert!(
        out.contains("CONPTY_LATE_DESCENDANT_OUTPUT"),
        "ConPTY closed before the live descendant wrote its tail: {out:?}; stderr: {err:?}"
    );
    assert!(
        started.elapsed() >= Duration::from_millis(1_500),
        "the direct child was mistaken for the complete contained process tree"
    );
}

#[cfg(windows)]
#[test]
// The parent branch must exit without waiting: the outer test verifies that
// Kettle keeps ConPTY open for a same-console descendant after its direct
// child is gone. The descendant is contained and cleaned up by Kettle's Job
// Object; waiting here would erase the lifetime ordering under test.
#[allow(clippy::zombie_processes)]
fn windows_conpty_late_descendant_helper() {
    match std::env::var(CONPTY_LATE_DESCENDANT_ENV).as_deref() {
        Ok("parent") => {
            let mut child = std::process::Command::new(
                std::env::current_exe().expect("resolve descendant helper"),
            );
            child.args([
                "--exact",
                "windows_conpty_late_descendant_helper",
                "--nocapture",
                "--test-threads=1",
            ]);
            child.env(CONPTY_LATE_DESCENDANT_ENV, "child");
            child.spawn().expect("spawn same-console descendant");
        }
        Ok("child") => {
            std::thread::sleep(Duration::from_secs(2));
            println!("CONPTY_LATE_DESCENDANT_OUTPUT");
        }
        _ => {}
    }
}

#[cfg(windows)]
#[test]
fn windows_piped_stdin_helper() {
    if std::env::var_os("KETTLE_EXEC_WINDOWS_STDIN_HELPER").is_none() {
        return;
    }
    let mut input = String::new();
    std::io::stdin()
        .read_line(&mut input)
        .expect("read native ConPTY input through newline");
    assert_eq!(input, "agent-windows-stdin-42\r\n");
    println!("WINDOWS_PIPE_DELIMITED_OK");
}

#[cfg(windows)]
#[test]
fn exec_timeout_closes_a_saturated_conpty_after_a_query() {
    use std::ffi::OsStr;
    use windows_sys::Win32::System::Threading::SetEvent;

    let helper = std::env::current_exe().expect("resolve integration-test helper");
    let helper = helper.to_str().expect("integration-test path is UTF-8");
    let event_name = format!(
        "Local\\kettle-exec-backpressure-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock is after the Unix epoch")
            .as_nanos()
    );
    let release_event =
        create_named_event(OsStr::new(&event_name)).expect("create helper release event");
    let mut cmd = kettle();
    cmd.args([
        "exec",
        "--timeout",
        "8.0",
        "--strip-ansi",
        "--",
        helper,
        "--exact",
        "windows_conpty_backpressure_helper",
        "--nocapture",
        "--test-threads=1",
    ]);
    cmd.env("KETTLE_EXEC_WINDOWS_BACKPRESSURE_EVENT", &event_name);
    cmd.env("RUST_LOG", "kettle::exec=debug");
    cmd.stdin(Stdio::piped());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());

    let started = Instant::now();
    let mut child = cmd.spawn().expect("spawn backpressured ConPTY exec");
    let mut stdin = child.stdin.take().expect("piped stdin");
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
    let (query_tx, query_rx) = std::sync::mpsc::sync_channel(1);
    let stdout_reader = std::thread::spawn(move || {
        let mut diagnostics = BoundedDiagnostic::new();
        let mut marker_window = Vec::with_capacity(4096 + CONPTY_READY_MARKER.len());
        let mut buf = [0u8; 4096];
        let mut ready_sent = false;
        let mut query_sent = false;
        loop {
            let read = stdout.read(&mut buf).unwrap();
            if read == 0 {
                break;
            }
            let bytes = &buf[..read];
            diagnostics.push(bytes);
            let (saw_ready, saw_query) = scan_conpty_markers(&mut marker_window, bytes);
            if !ready_sent && saw_ready {
                let _ = ready_tx.send(());
                ready_sent = true;
            }
            if !query_sent && saw_query {
                let _ = query_tx.send(());
                query_sent = true;
            }
        }
        diagnostics.finish()
    });
    let stderr_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stderr.read_to_end(&mut bytes).unwrap();
        bytes
    });

    if let Err(ready_error) = ready_rx.recv_timeout(Duration::from_secs(4)) {
        drop(stdin);
        let _ = child.kill();
        let status = child.wait().expect("wait for unready ConPTY exec");
        let (out, omitted) = stdout_reader.join().expect("join stdout reader");
        let out = String::from_utf8_lossy(&out).into_owned();
        let err = String::from_utf8_lossy(&stderr_reader.join().expect("join stderr reader"))
            .into_owned();
        if no_pty(status.code().unwrap_or(-1), &err) {
            eprintln!("skipping exec_timeout_closes_a_saturated_conpty_after_a_query: no PTY");
            return;
        }
        panic!(
            "native ConPTY helper never became ready ({ready_error}); stderr: {err}; \
             stdout ({omitted} bytes omitted): {out:?}"
        );
    }

    set_pipe_nowait(&stdin).expect("make kettle stdin pipe nonblocking");
    let saturation = saturate_nonblocking_pipe(&mut stdin);
    // SAFETY: release_event exclusively owns a valid event handle for the
    // duration of this call.
    let event_signaled = unsafe { SetEvent(release_event.0) };
    // Observing the child's query is a precondition, not the behavior under
    // test, so it must not lose a race it does not need to win. In a
    // full-workspace run the helper's write, the ConPTY round trip, and this
    // reader thread all compete for a loaded machine, and one second is too
    // short. Five seconds still proves the query was prompt relative to the
    // eight second `--timeout` this test asserts on.
    let query_observed = query_rx.recv_timeout(Duration::from_secs(5));

    // The failure this guards is UNBOUNDED: a saturated ConPTY can keep Kettle
    // from ever reaching its timeout branch. So the watchdog only has to exceed
    // scheduling delay, not sit close to the 8s deadline. A tight margin such
    // as 4s measures the machine instead of the code and flakes when every
    // core is busy, as in a full-workspace build. The assertions below still
    // prove the deadline fired: Kettle exits on its own, with 124, from its own
    // timeout.
    const WATCHDOG: Duration = Duration::from_secs(30);
    let (status, watchdog_killed) = loop {
        if let Some(status) = child.try_wait().expect("poll backpressured exec") {
            break (status, false);
        }
        if started.elapsed() >= WATCHDOG {
            child.kill().expect("kill stalled kettle exec");
            break (
                child.wait().expect("wait for watchdog-killed kettle exec"),
                true,
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    drop(stdin);
    let (out, omitted) = stdout_reader.join().expect("join stdout reader");
    let out = String::from_utf8_lossy(&out).into_owned();
    let err =
        String::from_utf8_lossy(&stderr_reader.join().expect("join stderr reader")).into_owned();

    if no_pty(status.code().unwrap_or(-1), &err) {
        eprintln!("skipping exec_timeout_closes_a_saturated_conpty_after_a_query: no PTY");
        return;
    }
    assert!(
        !watchdog_killed,
        "saturated ConPTY defeated kettle exec timeout/close; \
         saturation={saturation:?}; query={query_observed:?}; \
         stderr: {err}; stdout ({omitted} bytes omitted): {out:?}"
    );
    let saturated_bytes = saturation.unwrap_or_else(|error| {
        panic!(
            "native stdin did not reach stable ConPTY backpressure: {error}; \
             stderr: {err}; stdout ({omitted} bytes omitted): {out:?}"
        )
    });
    assert!(
        saturated_bytes >= 64 * 1024,
        "fixture accepted too little input to have loaded the writer path: {saturated_bytes}"
    );
    assert_ne!(
        event_signaled,
        0,
        "release saturated-query helper: {}",
        std::io::Error::last_os_error()
    );
    assert!(
        query_observed.is_ok(),
        "native child did not emit its query after saturation \
         ({query_observed:?}); stderr: {err}; \
         stdout ({omitted} bytes omitted): {out:?}"
    );
    assert_eq!(
        status.code(),
        Some(124),
        "timeout lost under native ConPTY backpressure; stderr: {err}; \
         stdout ({omitted} bytes omitted): {out:?}"
    );
    assert!(
        started.elapsed() < WATCHDOG,
        "saturated ConPTY close took {:?}",
        started.elapsed()
    );
}

#[cfg(windows)]
#[test]
fn windows_pipe_nowait_never_blocks_at_capacity() {
    use std::fs::File;
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::System::Pipes::CreatePipe;

    let mut read_handle = std::ptr::null_mut();
    let mut write_handle = std::ptr::null_mut();
    // SAFETY: both output pointers are valid, and a null security descriptor
    // requests the documented default anonymous-pipe attributes.
    let created = unsafe { CreatePipe(&mut read_handle, &mut write_handle, std::ptr::null(), 0) };
    assert_ne!(
        created,
        0,
        "create anonymous byte pipe: {}",
        std::io::Error::last_os_error()
    );
    // SAFETY: CreatePipe succeeded and transferred two unique owned handles.
    // Each is moved into exactly one File and is therefore closed exactly once.
    let mut reader = unsafe { File::from_raw_handle(read_handle) };
    // SAFETY: CreatePipe returned this distinct writer handle, whose sole
    // ownership moves to File; reader owns the other end.
    let mut writer = unsafe { File::from_raw_handle(write_handle) };

    set_pipe_nowait(&writer).expect("enable PIPE_NOWAIT");

    let fill_started = Instant::now();
    let initial = [b'x'; 1024];
    assert_eq!(
        writer.write(&initial).expect("initial nonblocking write"),
        initial.len(),
        "the 1 KiB write quantum must fit in an empty anonymous pipe"
    );
    let mut filled = initial.len();
    loop {
        let call_started = Instant::now();
        let written = writer.write(b"x").expect("nonblocking pipe fill");
        assert!(
            call_started.elapsed() < Duration::from_secs(2),
            "PIPE_NOWAIT write blocked for {:?}",
            call_started.elapsed()
        );
        if written == 0 {
            break;
        }
        filled += written;
        assert!(
            filled < 1024 * 1024,
            "unread pipe accepted an implausibly large payload"
        );
    }
    assert!(
        fill_started.elapsed() < Duration::from_secs(10),
        "pipe saturation took {:?}",
        fill_started.elapsed()
    );

    let (byte_tx, byte_rx) = std::sync::mpsc::sync_channel(1);
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel(0);
    let reader_thread = std::thread::spawn(move || {
        let mut byte = [0u8; 1];
        reader.read_exact(&mut byte).expect("read one pipe byte");
        byte_tx.send(byte).expect("publish read byte");
        release_rx.recv().expect("hold read handle");
    });
    let resumed_at = Instant::now();
    let written = loop {
        let written = writer.write(b"y").expect("nonblocking pipe write");
        if written != 0 {
            break written;
        }
        assert!(
            resumed_at.elapsed() < Duration::from_secs(10),
            "writer never observed the pending pipe read"
        );
        std::thread::yield_now();
    };
    assert_eq!(written, 1);
    assert_eq!(byte_rx.recv().expect("receive read byte"), [b'x']);
    release_tx.send(()).expect("release read handle");
    reader_thread.join().expect("join pipe reader");
}

#[cfg(windows)]
#[test]
fn windows_conpty_backpressure_helper() {
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Threading::WaitForSingleObject;

    let Some(event_name) = std::env::var_os("KETTLE_EXEC_WINDOWS_BACKPRESSURE_EVENT") else {
        return;
    };
    let release_event = open_named_event(&event_name).expect("open helper release event");
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "CONPTY_BACKPRESSURE_READY").unwrap();
    stdout.flush().unwrap();

    // SAFETY: release_event owns a valid event handle and remains live for the
    // complete bounded wait.
    let wait_result = unsafe { WaitForSingleObject(release_event.0, 5_000) };
    assert_eq!(
        wait_result, WAIT_OBJECT_0,
        "parent never confirmed stable ConPTY input saturation"
    );
    stdout.write_all(b"\x1b[5n").unwrap();
    stdout.flush().unwrap();
    writeln!(stdout, "CONPTY_QUERY_SENT").unwrap();
    stdout.flush().unwrap();
    std::thread::sleep(Duration::from_secs(30));
}

#[cfg(unix)]
#[test]
fn exec_preserves_terminal_replies_after_piped_stdin_eof() {
    assert_canonical_eof_case(b"agent-eof-payload");
}

#[cfg(unix)]
#[test]
fn exec_empty_piped_stdin_reaches_eof_and_preserves_terminal_replies() {
    assert_canonical_eof_case(b"");
}

#[cfg(unix)]
#[test]
fn exec_line_terminated_piped_stdin_reaches_eof_without_extra_input() {
    assert_canonical_eof_case(b"agent-line-payload\n");
}

#[cfg(unix)]
fn assert_canonical_eof_case(input: &[u8]) {
    let helper = std::env::current_exe().expect("resolve integration-test helper");
    let helper = helper.to_str().expect("integration-test path is UTF-8");
    let argv = [
        helper,
        "--exact",
        "pty_stdin_eof_then_query_helper",
        "--nocapture",
        "--test-threads=1",
    ];
    let (code, out, err) = run_exec_with_env(
        &["--timeout", "5.0", "--strip-ansi"],
        &argv,
        Some(input),
        &[
            ("KETTLE_EXEC_EOF_QUERY_HELPER", "1"),
            (
                "KETTLE_EXEC_EOF_EXPECTED",
                std::str::from_utf8(input).expect("fixture input is UTF-8"),
            ),
        ],
    );
    if no_pty(code, &err) {
        eprintln!("skipping exec_preserves_terminal_replies_after_piped_stdin_eof: no PTY");
        return;
    }
    assert_eq!(code, 0, "stderr: {err}; stdout: {out:?}");
    assert!(
        out.contains("PTY_EOF_QUERY_OK"),
        "post-EOF terminal query did not complete; stdout: {out:?}"
    );
}

#[cfg(unix)]
#[test]
fn pty_stdin_eof_then_query_helper() {
    if std::env::var_os("KETTLE_EXEC_EOF_QUERY_HELPER").is_none() {
        return;
    }

    let mut input = Vec::new();
    std::io::stdin()
        .read_to_end(&mut input)
        .expect("read forwarded PTY input through EOF");
    let expected = std::env::var("KETTLE_EXEC_EOF_EXPECTED").unwrap();
    assert_eq!(input, expected.as_bytes());

    // Query only after read_to_end observed EOF. This catches Kettle closing
    // the shared Unix PTY master writer, which makes the reply vanish.
    assert_post_eof_terminal_queries("default canonical mode");

    println!("PTY_EOF_QUERY_OK");
}

#[cfg(unix)]
fn stdin_termios() -> libc::termios {
    // SAFETY: termios contains only integers and arrays of integers,
    // all of which admit an all-zero representation.
    let mut termios = unsafe { std::mem::zeroed::<libc::termios>() };
    // SAFETY: termios is exclusive writable output storage; fd 0 is the
    // fixture's stdin and a non-terminal fd causes an error.
    assert_eq!(unsafe { libc::tcgetattr(0, &mut termios) }, 0);
    termios
}

#[cfg(unix)]
fn make_stdin_raw() -> libc::termios {
    let mut termios = stdin_termios();
    let original = termios;
    // SAFETY: tcgetattr initialized termios and cfmakeraw mutates only
    // this exclusive local copy.
    unsafe { libc::cfmakeraw(&mut termios) };
    // SAFETY: termios is initialized by tcgetattr and cfmakeraw and remains
    // readable throughout the call; fd 0 is this fixture's PTY stdin.
    assert_eq!(unsafe { libc::tcsetattr(0, libc::TCSANOW, &termios) }, 0);
    original
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn enable_apple_extproc(fd: libc::c_int) {
    // Darwin masks EXTPROC out of tcsetattr updates. TIOCEXT is the owning
    // interface; libc does not currently expose the public ttycom.h constant.
    const TIOCEXT: libc::c_ulong = 0x8004_7460;
    let enabled: libc::c_int = 1;
    // SAFETY: fd is the fixture's PTY descriptor and TIOCEXT expects the
    // readable c_int stored in enabled for the duration of this call.
    let result = unsafe { libc::ioctl(fd, TIOCEXT, &enabled) };
    assert_eq!(
        result,
        0,
        "TIOCEXT failed: {}",
        std::io::Error::last_os_error()
    );
}

#[cfg(unix)]
fn query_pty(query: &[u8], terminator: &[u8]) -> Vec<u8> {
    std::io::stdout().write_all(query).unwrap();
    std::io::stdout().flush().unwrap();
    let mut response = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(2);
    while !response.ends_with(terminator) && Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let timeout_ms = remaining.as_millis().min(i32::MAX as u128) as i32;
        let mut poll_fd = libc::pollfd {
            fd: 0,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: poll_fd is one exclusive, initialized pollfd; poll receives
        // its element count and a bounded nonnegative timeout.
        if unsafe { libc::poll(&mut poll_fd, 1, timeout_ms) } <= 0 {
            break;
        }
        let mut buf = [0u8; 64];
        // SAFETY: buf is exclusively writable for buf.len() bytes throughout
        // read; fd 0 is the fixture's stdin.
        let n = unsafe { libc::read(0, buf.as_mut_ptr().cast(), buf.len()) };
        if n <= 0 {
            break;
        }
        response.extend_from_slice(&buf[..n as usize]);
    }
    response
}

#[cfg(unix)]
fn assert_post_eof_terminal_queries(context: &str) {
    let original = make_stdin_raw();
    let dsr = query_pty(b"\x1b[5n", b"\x1b[0n");
    assert_eq!(
        dsr, b"\x1b[0n",
        "{context}: invalid DSR response after forwarded stdin EOF"
    );
    let da = query_pty(b"\x1b[c", b"c");
    assert!(
        da.starts_with(b"\x1b[?") && da.ends_with(b"c"),
        "{context}: invalid DA1 response after forwarded stdin EOF: {da:02x?}"
    );
    let da_codes = std::str::from_utf8(&da[3..da.len() - 1])
        .unwrap()
        .split(';')
        .collect::<Vec<_>>();
    assert!(
        !da_codes.contains(&"52"),
        "{context}: headless exec advertised unavailable OSC 52 writes: {da:02x?}"
    );
    let kitty = query_pty(b"\x1b[?u", b"\x1b[?0u");
    assert_eq!(
        kitty, b"\x1b[?0u",
        "{context}: invalid Kitty keyboard response after forwarded stdin EOF"
    );
    // SAFETY: original was returned by tcgetattr and remains readable
    // throughout the call restoring the fixture's stdin attributes.
    let _ = unsafe { libc::tcsetattr(0, libc::TCSANOW, &original) };
}

#[cfg(unix)]
#[test]
fn exec_raw_mode_eof_is_explicit_and_does_not_destroy_terminal_replies() {
    use std::io::BufRead;

    let scratch = tempfile::tempdir_in(private_test_scratch_root())
        .expect("create raw EOF scratch directory");
    let eof_observed = scratch.path().join("eof-observed");
    let helper = std::env::current_exe().expect("resolve integration-test helper");
    let helper = helper.to_str().expect("integration-test path is UTF-8");
    let mut cmd = kettle();
    cmd.args([
        "exec",
        "--timeout",
        "5.0",
        "--strip-ansi",
        "--",
        helper,
        "--exact",
        "pty_raw_eof_then_query_helper",
        "--nocapture",
        "--test-threads=1",
    ]);
    cmd.env("KETTLE_EXEC_RAW_EOF_QUERY_HELPER", &eof_observed);
    cmd.stdin(Stdio::piped());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("spawn kettle exec");
    let stdin = child.stdin.take().expect("piped stdin");
    let mut stdout = std::io::BufReader::new(child.stdout.take().expect("piped stdout"));
    let mut out = String::new();
    loop {
        let mut line = String::new();
        if stdout.read_line(&mut line).unwrap() == 0 {
            break;
        }
        out.push_str(&line);
        if line.contains("RAW_MODE_READY") {
            break;
        }
    }
    if !out.contains("RAW_MODE_READY") {
        drop(stdin);
        let mut err = String::new();
        child
            .stderr
            .take()
            .expect("piped stderr")
            .read_to_string(&mut err)
            .unwrap();
        let status = child.wait().expect("reap helper before readiness");
        if !raw_mode_ready(&out, status.code().unwrap_or(-1), &err) {
            eprintln!("skipping exec_raw_mode_eof_is_explicit: no PTY");
        }
        return;
    }
    drop(stdin);
    let mut stderr = std::io::BufReader::new(child.stderr.take().expect("piped stderr"));
    let mut err = String::new();
    loop {
        let mut line = String::new();
        if stderr.read_line(&mut line).unwrap() == 0 {
            break;
        }
        err.push_str(&line);
        if line.contains("stdin reached EOF but this PTY has no safe EOF signal") {
            std::fs::write(&eof_observed, b"").expect("acknowledge raw EOF");
            break;
        }
    }
    stdout.read_to_string(&mut out).unwrap();
    stderr.read_to_string(&mut err).unwrap();
    let status = child.wait().expect("wait");
    let code = status.code().unwrap_or(-1);
    if no_pty(code, &err) {
        eprintln!("skipping exec_raw_mode_eof_is_explicit: no PTY");
        return;
    }
    assert_eq!(code, 0, "stderr: {err}; stdout: {out:?}");
    assert!(out.contains("PTY_RAW_EOF_QUERY_OK"), "stdout: {out:?}");
    assert!(
        err.contains("stdin reached EOF but this PTY has no safe EOF signal"),
        "missing explicit raw-mode EOF diagnostic: {err:?}"
    );
}

#[cfg(unix)]
#[test]
fn pty_raw_eof_then_query_helper() {
    let Some(eof_observed) = std::env::var_os("KETTLE_EXEC_RAW_EOF_QUERY_HELPER") else {
        return;
    };

    let original = make_stdin_raw();
    println!("RAW_MODE_READY");
    std::io::stdout().flush().unwrap();
    let deadline = Instant::now() + Duration::from_secs(4);
    while !std::path::Path::new(&eof_observed).exists() {
        assert!(Instant::now() < deadline, "raw EOF was not acknowledged");
        std::thread::sleep(Duration::from_millis(1));
    }
    let dsr = query_pty(b"\x1b[5n", b"\x1b[0n");
    let da = query_pty(b"\x1b[c", b"c");
    let kitty = query_pty(b"\x1b[?u", b"\x1b[?0u");
    // SAFETY: original was returned by tcgetattr and remains readable
    // throughout the call restoring the fixture's stdin attributes.
    let _ = unsafe { libc::tcsetattr(0, libc::TCSANOW, &original) };
    assert_eq!(
        dsr, b"\x1b[0n",
        "raw-mode EOF injected input or lost the DSR reply"
    );
    assert!(
        da.starts_with(b"\x1b[?") && da.ends_with(b"c"),
        "raw-mode EOF lost the DA1 reply: {da:02x?}"
    );
    let da_codes = std::str::from_utf8(&da[3..da.len() - 1])
        .unwrap()
        .split(';')
        .collect::<Vec<_>>();
    assert!(
        !da_codes.contains(&"52"),
        "raw-mode headless exec advertised unavailable OSC 52 writes: {da:02x?}"
    );
    assert_eq!(
        kitty, b"\x1b[?0u",
        "raw-mode EOF lost the Kitty keyboard reply"
    );
    println!("PTY_RAW_EOF_QUERY_OK");
}

#[cfg(unix)]
#[test]
fn exec_canonical_eof_follows_live_termios_boundaries() {
    let cases: [(&str, &[u8]); 10] = [
        ("inlcr", b"x\n"),
        ("igncr", b"x\r\r"),
        ("icrnl", b"x\r"),
        ("veol", b"x;"),
        ("veol2", b"x:"),
        ("vlnext", b"abc\x16\n"),
        ("no-iexten-vlnext", b"x\x16\n"),
        ("verase", b"x\x7f"),
        ("vkill", b"abc\x15"),
        ("istrip", &[b'x', 0x84]),
    ];
    for (mode, input) in cases {
        let (code, out, err) = run_synchronized_eof_helper(mode, input);
        if no_pty(code, &err) {
            eprintln!("skipping exec_canonical_eof_follows_live_termios_boundaries: no PTY");
            return;
        }
        assert_eq!(
            code, 0,
            "termios mode {mode}; stderr: {err}; stdout: {out:?}"
        );
        assert!(
            out.contains("PTY_TERMIOS_EOF_QUERY_OK"),
            "termios mode {mode} did not complete cleanly: {out:?}"
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn exec_canonical_eof_follows_live_linux_iuclc() {
    let (code, out, err) = run_synchronized_eof_helper("iuclc", b"xQ");
    if no_pty(code, &err) {
        eprintln!("skipping exec_canonical_eof_follows_live_linux_iuclc: no PTY");
        return;
    }
    assert_eq!(code, 0, "stderr: {err}; stdout: {out:?}");
    assert!(
        out.contains("PTY_TERMIOS_EOF_QUERY_OK"),
        "IUCLC fixture did not complete cleanly: {out:?}"
    );
}

#[cfg(unix)]
fn large_line_delimited_payload() -> Vec<u8> {
    let mut payload = Vec::with_capacity(96 * 1024);
    for index in 0..6_000 {
        payload.extend_from_slice(format!("kettle-line-{index:05}\n").as_bytes());
    }
    assert!(payload.len() > 64 * 1024);
    payload
}

#[cfg(unix)]
#[test]
fn exec_large_canonical_streams_reach_eof_without_unbounded_tracking() {
    let line_delimited = large_line_delimited_payload();
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    let cases = [
        ("large-lines", line_delimited.as_slice()),
        ("large-unterminated", &[b'x'; 70 * 1024][..]),
    ];
    // Darwin's canonical input queue is smaller than the 64 KiB tracking
    // threshold. It drops a delimiter-free record once that queue fills, so
    // the oversized tracker invariant is covered portably by kettle-core's
    // `oversized_record_is_nonempty_without_unbounded_retention` unit test.
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let cases = [("large-lines", line_delimited.as_slice())];
    for (mode, input) in cases {
        let (code, out, err) = run_synchronized_eof_helper(mode, input);
        if no_pty(code, &err) {
            eprintln!(
                "skipping exec_large_canonical_streams_reach_eof_without_unbounded_tracking: no PTY"
            );
            return;
        }
        assert_eq!(
            code, 0,
            "large termios mode {mode}; stderr: {err}; stdout: {out:?}"
        );
        assert!(
            out.contains("PTY_TERMIOS_EOF_QUERY_OK"),
            "large termios mode {mode} did not receive EOF: {out:?}"
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn exec_iutf8_verase_tracks_one_complete_character() {
    let (code, out, err) = run_synchronized_eof_helper("iutf8-verase", "é\u{7f}".as_bytes());
    if no_pty(code, &err) {
        eprintln!("skipping exec_iutf8_verase_tracks_one_complete_character: no PTY");
        return;
    }
    assert_eq!(code, 0, "stderr: {err}; stdout: {out:?}");
    assert!(out.contains("PTY_TERMIOS_EOF_QUERY_OK"), "stdout: {out:?}");
}

#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn exec_linux_vwerase_matches_n_tty_word_boundaries() {
    let (code, out, err) = run_synchronized_eof_helper("linux-vwerase", b"abc-def\x17");
    if no_pty(code, &err) {
        eprintln!("skipping exec_linux_vwerase_matches_n_tty_word_boundaries: no PTY");
        return;
    }
    assert_eq!(code, 0, "stderr: {err}; stdout: {out:?}");
    assert!(
        out.contains("PTY_TERMIOS_EOF_QUERY_OK"),
        "Linux VWERASE fixture did not complete cleanly: {out:?}"
    );
}

#[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
#[test]
fn exec_extproc_eof_is_explicit_and_preserves_terminal_replies() {
    let (code, out, err) = run_synchronized_eof_helper("extproc", b"");
    if no_pty(code, &err) {
        eprintln!("skipping exec_extproc_eof_is_explicit_and_preserves_terminal_replies: no PTY");
        return;
    }
    assert_eq!(code, 0, "stderr: {err}; stdout: {out:?}");
    assert!(
        out.contains("PTY_EXTPROC_EOF_QUERY_OK"),
        "EXTPROC fixture did not preserve terminal replies: {out:?}"
    );
    assert!(
        err.contains("stdin reached EOF but this PTY has no safe EOF signal"),
        "missing explicit EXTPROC EOF diagnostic: {err:?}"
    );
}

#[cfg(unix)]
#[test]
fn exec_timeout_and_query_handling_survive_stdin_backpressure() {
    let (code, out, err, elapsed) = run_backpressured_exec(
        "sleep 0.2; printf '\\033[5n'; sleep 30",
        "0.5",
        8 * 1024 * 1024,
    );
    assert_eq!(
        code, 124,
        "timeout lost under query/stdin backpressure; stderr: {err}; stdout: {out:?}"
    );
    assert!(
        elapsed < Duration::from_secs(10),
        "query/stdin backpressure stalled timeout for {elapsed:?}"
    );
}

#[cfg(unix)]
#[test]
fn exec_preserves_early_child_exit_when_forwarded_input_is_unconsumed() {
    let (code, out, err, elapsed) = run_backpressured_exec("true", "5.0", 8 * 1024 * 1024);
    assert_eq!(
        code, 0,
        "PTY write failure replaced authoritative early exit; stderr: {err}; stdout: {out:?}"
    );
    assert!(
        elapsed < Duration::from_secs(10),
        "early-exit child stalled for {elapsed:?}"
    );
}

#[cfg(unix)]
#[test]
fn exec_query_reply_flood_fails_at_the_bounded_arbiter_queue() {
    let (code, out, err, elapsed) = run_backpressured_exec(
        "i=0; while [ \"$i\" -lt 10000 ]; do printf '\\033[5n'; i=$((i+1)); done; sleep 30",
        "5.0",
        8 * 1024 * 1024,
    );
    assert_eq!(
        code, 125,
        "query flood did not fail closed; stderr: {err}; stdout: {out:?}"
    );
    // One PTY read can publish more queries than the semantic-event bound
    // before the lifecycle thread runs. Otherwise that thread can drain events
    // until the smaller reply bound fills. Scheduling decides which explicit
    // fail-closed queue trips first, so require either bounded diagnostic.
    assert!(
        err.contains("PTY reply queue exceeded its 64-message bound")
            || err.contains("PTY semantic event queue exceeded its 1024-message bound"),
        "missing bounded-queue diagnostic: {err:?}"
    );
    assert!(
        elapsed < Duration::from_secs(10),
        "query flood stalled for {elapsed:?}"
    );
}

/// Without stdin, nothing blocks the reply writer: the child never reads its
/// input, and the tty discards input past its limit instead of blocking. So
/// the replies drain, and whether the 64-reply bound trips depends only on how
/// many queued queries one lifecycle wake services at once. Either way the run
/// must fail closed by its deadline: through the bounded reply queue (125), or
/// by answering every query and stopping at the timeout (124).
#[cfg(unix)]
#[test]
fn exec_query_reply_flood_without_stdin_cannot_defeat_timeout() {
    let (code, out, err, elapsed) = run_no_stdin_exec(
        "i=0; while [ \"$i\" -lt 10000 ]; do printf '\\033[5n'; i=$((i+1)); done; sleep 30",
        "5.0",
    );
    match code {
        125 => assert!(
            err.contains("PTY reply queue exceeded its 64-message bound")
                || err.contains("PTY semantic event queue exceeded its 1024-message bound"),
            "missing bounded-queue diagnostic: {err:?}"
        ),
        124 => assert!(
            out.contains("[0n"),
            "the timeout path should have answered the queries; stdout: {out:?}"
        ),
        _ => panic!("no-stdin query flood did not fail closed; code {code}; stderr: {err}"),
    }
    assert!(
        elapsed < Duration::from_secs(10),
        "no-stdin query flood stalled for {elapsed:?}"
    );
}

#[cfg(unix)]
#[test]
/// Output that repeats state events (bells, titles) is latched, the newest
/// kept, so it cannot fill the event queue: the run reaches its own timeout.
/// It once overflowed the 1,024-message queue and failed with exit 125.
fn exec_semantic_event_flood_is_latched_and_keeps_the_timeout() {
    let helper = std::env::current_exe().expect("resolve integration-test helper");
    let helper = helper.to_str().expect("integration-test path is UTF-8");
    let (code, out, err, elapsed) = run_no_stdin_command(
        &[
            helper,
            "--exact",
            "pty_semantic_event_flood_helper",
            "--nocapture",
            "--test-threads=1",
        ],
        "5.0",
        &[("KETTLE_EXEC_EVENT_FLOOD_HELPER", "1")],
    );
    assert_eq!(
        code, 124,
        "a semantic event flood must run to the timeout; stderr: {err}; stdout: {out:?}"
    );
    assert!(
        !err.contains("event queue"),
        "a latched flood is not a queue failure: {err:?}"
    );
    assert!(
        elapsed < Duration::from_secs(10),
        "semantic event flood stalled for {elapsed:?}"
    );
}

#[cfg(unix)]
#[test]
fn pty_semantic_event_flood_helper() {
    if std::env::var_os("KETTLE_EXEC_EVENT_FLOOD_HELPER").is_none() {
        return;
    }
    // Every bell byte and title is one semantic event, far past the queue's
    // 1,024, whatever the platform's PTY read granularity.
    let mut flood = vec![b'\x07'; 20_000];
    for i in 0..5_000 {
        flood.extend_from_slice(format!("\x1b]0;title {i}\x07").as_bytes());
    }
    std::io::stdout().write_all(&flood).unwrap();
    std::io::stdout().flush().unwrap();
    std::thread::sleep(Duration::from_secs(30));
}

#[cfg(unix)]
fn run_no_stdin_exec(script: &str, timeout: &str) -> (i32, String, String, Duration) {
    run_no_stdin_command(&["sh", "-c", script], timeout, &[])
}

#[cfg(unix)]
fn run_no_stdin_command(
    argv: &[&str],
    timeout: &str,
    env: &[(&str, &str)],
) -> (i32, String, String, Duration) {
    let mut cmd = kettle();
    cmd.args(["exec", "--timeout", timeout, "--strip-ansi", "--"]);
    cmd.args(argv);
    cmd.envs(env.iter().copied());
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    let start = Instant::now();
    let mut child = cmd.spawn().expect("spawn no-stdin kettle exec");
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let stdout_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout.read_to_end(&mut bytes).unwrap();
        bytes
    });
    let stderr_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stderr.read_to_end(&mut bytes).unwrap();
        bytes
    });
    let status = loop {
        if let Some(status) = child.try_wait().expect("poll no-stdin kettle exec") {
            break status;
        }
        if start.elapsed() >= Duration::from_secs(10) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("no-stdin kettle exec exceeded its 10-second test watchdog");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let stdout = stdout_reader.join().expect("join stdout reader");
    let stderr = stderr_reader.join().expect("join stderr reader");
    (
        status.code().unwrap_or(-1),
        String::from_utf8_lossy(&stdout).into_owned(),
        String::from_utf8_lossy(&stderr).into_owned(),
        start.elapsed(),
    )
}

#[cfg(unix)]
fn run_backpressured_exec(
    script: &str,
    timeout: &str,
    payload_bytes: usize,
) -> (i32, String, String, Duration) {
    let mut cmd = kettle();
    cmd.args([
        "exec",
        "--timeout",
        timeout,
        "--strip-ansi",
        "--",
        "sh",
        "-c",
        script,
    ]);
    cmd.stdin(Stdio::piped());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    let start = Instant::now();
    let mut child = cmd.spawn().expect("spawn backpressured kettle exec");
    let mut stdin = child.stdin.take().expect("piped stdin");
    let writer = std::thread::spawn(move || {
        assert!(payload_bytes >= 2);
        let mut payload = vec![b'x'; payload_bytes];
        // BSD PTYs apply canonical backpressure only after a complete record
        // reaches the readable queue. Without this newline, Darwin drops bytes
        // from its full raw queue and reports every drop with IMAXBEL.
        payload[1] = b'\n';
        let _ = stdin.write_all(&payload);
    });
    collect_backpressured_child(child, writer, start, Duration::from_secs(10))
}

#[cfg(unix)]
fn run_synchronized_eof_helper(mode: &str, input: &[u8]) -> (i32, String, String) {
    use std::io::BufRead;

    let helper = std::env::current_exe().expect("resolve integration-test helper");
    let helper = helper.to_str().expect("integration-test path is UTF-8");
    let mut cmd = kettle();
    cmd.args([
        "exec",
        "--timeout",
        "5.0",
        "--strip-ansi",
        "--",
        helper,
        "--exact",
        "pty_custom_termios_eof_helper",
        "--nocapture",
        "--test-threads=1",
    ]);
    cmd.env("KETTLE_EXEC_TERMIOS_EOF_HELPER", mode);
    // The EXTPROC fixture waits for this file, which appears once Kettle has
    // reported the EOF it could not signal.
    let scratch = tempfile::tempdir_in(private_test_scratch_root()).expect("scratch");
    let go = scratch.path().join("go");
    cmd.env("KETTLE_EXEC_EOF_GO", &go);
    cmd.stdin(Stdio::piped());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("spawn kettle exec");
    let stderr = child.stderr.take().expect("piped stderr");
    let stderr_reader = std::thread::spawn(move || {
        let mut err = String::new();
        for line in std::io::BufReader::new(stderr).lines() {
            let line = line.unwrap_or_default();
            if line.contains("this PTY has no safe EOF signal") {
                std::fs::write(&go, b"").expect("signal the fixture");
            }
            err.push_str(&line);
            err.push('\n');
        }
        err
    });
    let mut stdin = child.stdin.take().expect("piped stdin");
    let mut stdout = std::io::BufReader::new(child.stdout.take().expect("piped stdout"));
    let mut out = String::new();
    let mut ready = false;
    loop {
        let mut line = String::new();
        if stdout.read_line(&mut line).unwrap() == 0 {
            break;
        }
        out.push_str(&line);
        if line.contains("TERMIOS_MODE_READY") {
            ready = true;
            break;
        }
    }
    if ready {
        stdin.write_all(input).unwrap();
    }
    drop(stdin);
    stdout.read_to_string(&mut out).unwrap();
    let err = stderr_reader.join().expect("stderr reader");
    let status = child.wait().expect("wait");
    (status.code().unwrap_or(-1), out, err)
}

#[cfg(unix)]
#[test]
fn pty_custom_termios_eof_helper() {
    let Some(mode) = std::env::var_os("KETTLE_EXEC_TERMIOS_EOF_HELPER") else {
        return;
    };
    let mode = mode.to_str().unwrap();

    let mut attrs = stdin_termios();
    attrs.c_lflag |= libc::ICANON | libc::IEXTEN;
    attrs.c_lflag &= !libc::ECHO;
    attrs.c_iflag &= !(libc::IGNCR | libc::ICRNL | libc::INLCR | libc::ISTRIP);
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        attrs.c_iflag &= !libc::IUCLC;
    }
    // SAFETY: fpathconf only queries this fixture's stdin descriptor;
    // _PC_VDISABLE requires no pointer argument.
    let disabled = unsafe { libc::fpathconf(0, libc::_PC_VDISABLE) };
    assert!((0..=u8::MAX as libc::c_long).contains(&disabled));
    attrs.c_cc[libc::VEOL] = disabled as libc::cc_t;
    attrs.c_cc[libc::VEOL2] = disabled as libc::cc_t;
    attrs.c_cc[libc::VERASE] = 0x7f;
    attrs.c_cc[libc::VKILL] = 0x15;
    attrs.c_cc[libc::VLNEXT] = 0x16;
    attrs.c_cc[libc::VWERASE] = 0x17;

    let expected = match mode {
        "inlcr" => {
            attrs.c_iflag |= libc::INLCR;
            b"x\r".to_vec()
        }
        "igncr" => {
            attrs.c_iflag |= libc::IGNCR;
            b"x".to_vec()
        }
        "icrnl" => {
            attrs.c_iflag |= libc::ICRNL;
            b"x\n".to_vec()
        }
        "veol" => {
            attrs.c_cc[libc::VEOL] = b';' as libc::cc_t;
            b"x;".to_vec()
        }
        "veol2" => {
            attrs.c_cc[libc::VEOL2] = b':' as libc::cc_t;
            b"x:".to_vec()
        }
        "vlnext" => b"abc\n".to_vec(),
        "no-iexten-vlnext" => {
            attrs.c_lflag &= !libc::IEXTEN;
            b"x\x16\n".to_vec()
        }
        "verase" | "vkill" => Vec::new(),
        "istrip" => {
            attrs.c_iflag |= libc::ISTRIP;
            b"x".to_vec()
        }
        #[cfg(any(target_os = "linux", target_os = "android"))]
        "iuclc" => {
            attrs.c_iflag |= libc::IUCLC;
            attrs.c_cc[libc::VEOL] = b'q' as libc::cc_t;
            b"xq".to_vec()
        }
        #[cfg(any(target_os = "linux", target_os = "android"))]
        "iutf8-verase" => {
            attrs.c_iflag |= libc::IUTF8;
            Vec::new()
        }
        #[cfg(any(target_os = "linux", target_os = "android"))]
        "linux-vwerase" => b"abc-".to_vec(),
        #[cfg(any(
            target_os = "linux",
            target_os = "android",
            target_os = "macos",
            target_os = "ios",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd",
            target_os = "dragonfly"
        ))]
        "extproc" => {
            attrs.c_lflag |= libc::EXTPROC;
            Vec::new()
        }
        "large-lines" => large_line_delimited_payload(),
        "large-unterminated" => Vec::new(),
        other => panic!("unknown termios fixture: {other}"),
    };
    // SAFETY: attrs was initialized by tcgetattr and only its flag/control
    // fields were modified; it remains readable while configuring the fixture PTY.
    assert_eq!(unsafe { libc::tcsetattr(0, libc::TCSANOW, &attrs) }, 0);
    #[cfg(any(
        target_os = "linux",
        target_os = "android",
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    ))]
    if mode == "extproc" {
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        enable_apple_extproc(0);
        assert_ne!(
            stdin_termios().c_lflag & libc::EXTPROC,
            0,
            "EXTPROC fixture did not enable EXTPROC"
        );
    }
    println!("TERMIOS_MODE_READY");
    std::io::stdout().flush().unwrap();

    #[cfg(any(
        target_os = "linux",
        target_os = "android",
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    ))]
    if mode == "extproc" {
        // Stay alive until the test has seen Kettle report the EOF it could
        // not signal, so a loaded machine cannot let this exit first.
        let go = std::env::var_os("KETTLE_EXEC_EOF_GO").map(PathBuf::from);
        let deadline = Instant::now() + Duration::from_secs(10);
        while go.as_ref().is_some_and(|go| !go.exists()) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_post_eof_terminal_queries("EXTPROC mode");
        println!("PTY_EXTPROC_EOF_QUERY_OK");
        return;
    }

    let mut input = Vec::new();
    std::io::stdin().read_to_end(&mut input).unwrap();
    if mode == "large-unterminated" {
        assert!(
            !input.is_empty() && input.len() <= 70 * 1024 && input.iter().all(|&byte| byte == b'x'),
            "oversized canonical fixture returned invalid input: len={}",
            input.len()
        );
    } else {
        assert_eq!(input, expected, "termios fixture {mode}");
    }
    assert_post_eof_terminal_queries(mode);
    println!("PTY_TERMIOS_EOF_QUERY_OK");
}

#[test]
fn exec_json_emits_start_and_exit_events() {
    let mut argv: Vec<&str> = ECHO.to_vec();
    argv.push("jmark");
    let (code, out, err) = run_exec(&["--json"], &argv, None);
    if no_pty(code, &err) {
        eprintln!("skipping exec_json_emits_start_and_exit_events: no PTY");
        return;
    }
    assert_eq!(code, 0, "stderr: {err}");
    // Each line is a JSON object; assert the start + exit envelope shapes.
    let mut saw_start = false;
    let mut saw_exit = false;
    for line in out.lines() {
        let v: serde_json::Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(_) => continue,
        };
        match v.get("event").and_then(|e| e.as_str()) {
            Some("start") => saw_start = true,
            Some("exit") => {
                saw_exit = true;
                assert_eq!(v.get("code").and_then(|c| c.as_i64()), Some(0));
            }
            _ => {}
        }
    }
    assert!(saw_start, "missing start event; out: {out:?}");
    assert!(saw_exit, "missing exit event; out: {out:?}");
}

#[test]
fn exec_one_column_metadata_uses_effective_pty_geometry() {
    let directory = kettle_test_support::private_tempdir("kettle-exec-geometry-");
    let path = directory.path().join("trace.cast");
    #[cfg(unix)]
    let argv = vec!["sh", "-c", "stty size; printf AB"];
    #[cfg(windows)]
    let argv = {
        let mut argv = ECHO.to_vec();
        argv.push("AB");
        argv
    };
    let (code, out, err) = run_exec(
        &[
            "--cols",
            "1",
            "--rows",
            "24",
            "--record",
            path.to_str().unwrap(),
            "--json",
        ],
        &argv,
        None,
    );
    if no_pty(code, &err) {
        eprintln!("skipping exec_one_column_metadata_uses_effective_pty_geometry: no PTY");
        return;
    }
    assert_eq!(code, 0, "stderr: {err}");
    let cast = std::fs::read_to_string(&path).unwrap();
    let header: serde_json::Value = serde_json::from_str(cast.lines().next().unwrap()).unwrap();
    assert_eq!(header["width"], 2);
    assert_eq!(header["height"], 24);
    let events: Vec<serde_json::Value> = out
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let start = events
        .iter()
        .find(|event| event["event"] == "start")
        .unwrap();
    assert_eq!(start["cols"], 2);
    assert_eq!(start["rows"], 24);
    #[cfg(unix)]
    {
        let output: String = events
            .iter()
            .filter(|event| event["event"] == "output")
            .filter_map(|event| event["data"].as_str())
            .collect();
        assert!(
            output.contains("24 2"),
            "child reported geometry: {output:?}"
        );
    }
}

#[test]
fn exec_record_writes_replayable_asciicast() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = private_test_scratch_root().join(format!(
        "kettle-exec-rec-{}-{nonce}.cast",
        std::process::id()
    ));
    let path_s = path.to_str().unwrap().to_string();
    let mut argv: Vec<&str> = ECHO.to_vec();
    argv.push("recmark-9z");
    let (code, _out, err) = run_exec(&["--record", &path_s, "--strip-ansi"], &argv, None);
    if no_pty(code, &err) {
        eprintln!("skipping exec_record_writes_replayable_asciicast: no PTY");
        let _ = std::fs::remove_file(&path);
        return;
    }
    assert_eq!(code, 0, "stderr: {err}");
    let contents = std::fs::read_to_string(&path).expect("recording file written");
    let mut lines = contents.lines();
    // Header is asciicast v2.
    let header: serde_json::Value = serde_json::from_str(lines.next().unwrap()).unwrap();
    assert_eq!(header["version"], 2);
    let saw_marker = recording_has_marker(lines, "recmark-9z");
    assert!(
        saw_marker,
        "recording missing the child output; file: {contents:?}"
    );
    let _ = std::fs::remove_file(&path);
}

fn raw_mode_ready(out: &str, code: i32, err: &str) -> bool {
    if no_pty(code, err) {
        return false;
    }
    assert!(
        out.contains("RAW_MODE_READY"),
        "raw-mode helper never became ready: {out:?}"
    );
    true
}

#[test]
fn unavailable_pty_is_checked_before_raw_readiness() {
    for reason in [
        "failed to openpty: denied",
        "failed to create pseudo console: HRESULT -1",
    ] {
        let error = format!("kettle exec: cannot start PTY: {reason}");
        assert!(!raw_mode_ready("", 125, &error));
    }
    assert!(!no_pty(
        125,
        "kettle exec: cannot start PTY: Unable to spawn echo"
    ));
    assert!(!no_pty(
        125,
        "kettle exec: cannot start PTY writer arbiter: unavailable"
    ));
}

fn publish_helper_pid_with(
    path: &std::path::Path,
    pid: u32,
    before_write: impl FnOnce(),
) -> std::io::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    before_write();
    file.write_all(pid.to_string().as_bytes())?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[test]
fn helper_pid_is_visible_only_when_complete() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("helper.pid");
    publish_helper_pid_with(&path, 123, || {
        assert!(
            !path.exists(),
            "PID publication must not expose an empty file"
        );
    })
    .unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "123");
}

#[cfg(unix)]
fn collect_backpressured_child(
    mut child: std::process::Child,
    writer: std::thread::JoinHandle<()>,
    start: Instant,
    limit: Duration,
) -> (i32, String, String, Duration) {
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let stdout_reader = std::thread::spawn(move || {
        let mut out = String::new();
        stdout.read_to_string(&mut out).unwrap();
        out
    });
    let stderr_reader = std::thread::spawn(move || {
        let mut err = String::new();
        stderr.read_to_string(&mut err).unwrap();
        err
    });
    let status = loop {
        if let Some(status) = child.try_wait().expect("poll backpressured exec") {
            break status;
        }
        if start.elapsed() >= limit {
            let _ = child.kill();
            let _ = child.wait();
            panic!("backpressured exec exceeded its independent test watchdog");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let out = stdout_reader.join().expect("join stdout reader");
    let err = stderr_reader.join().expect("join stderr reader");
    writer.join().expect("join blocked-stdin writer");
    (status.code().unwrap_or(-1), out, err, start.elapsed())
}

#[cfg(unix)]
#[test]
fn backpressure_watchdog_does_not_depend_on_stdout_eof() {
    let child = std::process::Command::new("sleep")
        .arg("10")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let writer = std::thread::spawn(|| {});
    let start = Instant::now();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        collect_backpressured_child(child, writer, start, Duration::from_millis(50))
    }));
    assert!(
        outcome.is_err() && start.elapsed() < Duration::from_secs(5),
        "independent watchdog must stop a child that keeps stdout open"
    );
}

fn recording_has_marker<'a>(lines: impl Iterator<Item = &'a str>, marker: &str) -> bool {
    let output: String = lines
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|event| event[1] == "o")
        .filter_map(|event| event[2].as_str().map(str::to_owned))
        .collect();
    output.contains(marker)
}

#[test]
fn recording_markers_can_span_output_events() {
    let recording = "[0.0,\"o\",\"recmark-\"]\n[0.1,\"i\",\"ignored\"]\n[0.2,\"o\",\"9z\"]\n";
    assert!(
        recording_has_marker(recording.lines(), "recmark-9z"),
        "recording marker must be found across PTY chunks"
    );
}

/// The internal supervisor uses the in-process capture engine, including its
/// byte-tail cap and startup diagnostics, before writing the captured bytes.
#[cfg(unix)]
#[test]
fn exec_internal_capture_preserves_raw_strip_tail_and_status() {
    for strip in [false, true] {
        let mut flags = vec!["--internal-capture-tail", "--timeout", "10"];
        if strip {
            flags.push("--strip-ansi");
        }
        let (code, output, error) = run_exec(
            &flags,
            &["sh", "-c", "printf '\\033[31mred\\033[0m'; exit 7"],
            None,
        );
        assert_eq!(code, 7, "{error}");
        assert_eq!(output, if strip { "red" } else { "\x1b[31mred\x1b[0m" });
    }
    let (code, output, error) = run_exec(
        &["--internal-capture-tail", "--strip-ansi", "--timeout", "10"],
        &[
            "sh",
            "-c",
            "head -c 1100000 /dev/zero | tr '\\000' x; printf TAIL; exit 9",
        ],
        None,
    );
    assert_eq!(code, 9, "{error}");
    assert_eq!(output.len(), 1024 * 1024);
    assert!(output.ends_with("TAIL"));
    let (code, output, error) = run_exec(
        &["--internal-capture-tail", "--strip-ansi"],
        &["/kettle-test-missing-command"],
        None,
    );
    assert_eq!(code, 125, "{error}");
    assert!(output.contains("cannot start PTY"), "{output}");
}

/// Unix signal handling is also exercised on macOS; escaped-session ownership
/// has separate native Linux coverage in mcp_supervisor.rs.
#[cfg(unix)]
#[test]
fn exec_internal_capture_cancels_during_tail_delivery() {
    use std::os::fd::AsRawFd as _;

    let mut child = kettle()
        .args([
            "exec",
            "--internal-capture-tail",
            "--timeout",
            "20",
            "--",
            "sh",
            "-c",
            "head -c 1100000 /dev/zero | tr '\\000' x; exit 7",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let unread = child.stdout.take().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let mut available: libc::c_int = 0;
        // SAFETY: unread owns the pipe and available is writable integer storage.
        let result = unsafe { libc::ioctl(unread.as_raw_fd(), libc::FIONREAD, &raw mut available) };
        assert_eq!(result, 0);
        if available > 0 {
            // Internal capture emits nothing until the PTY command has exited.
            break;
        }
        if Instant::now() >= deadline || child.try_wait().unwrap().is_some() {
            let _ = child.kill();
            let _ = child.wait();
            panic!("capture never began delivering its final tail");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    // SAFETY: the Child is ours and remains unreaped throughout cancellation.
    assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGTERM) }, 0);
    let deadline = Instant::now() + Duration::from_secs(3);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("cancellation stalled behind the unread capture tail");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(status.code(), Some(130));
}

#[cfg(unix)]
#[test]
fn exec_sigterm_and_sigint_follow_bounded_cancellation() {
    for signal in [libc::SIGTERM, libc::SIGINT] {
        let mut child = kettle()
            .args([
                "exec",
                "--",
                "sh",
                "-c",
                "trap '' HUP; echo READY; exec sleep 2",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let output = child.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move || {
            use std::io::BufRead as _;
            let mut reader = std::io::BufReader::new(output);
            let mut line = String::new();
            let _ = reader.read_line(&mut line);
            let _ = tx.send(line);
        });
        assert!(
            rx.recv_timeout(Duration::from_secs(5))
                .unwrap()
                .contains("READY")
        );
        // SAFETY: the positive PID is our unreaped supervisor, not reusable.
        let sent = unsafe { libc::kill(child.id() as i32, signal) };
        assert_eq!(sent, 0);
        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("signal cancellation hung");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(status.code(), Some(130), "signal {signal}");
    }
}

#[cfg(unix)]
#[test]
fn regression_exec_clipboard_queries_receive_empty_replies() {
    let helper = std::env::current_exe().unwrap();
    let (code, out, err) = run_exec_with_env(
        &["--timeout", "5"],
        &[
            helper.to_str().unwrap(),
            "--exact",
            "clipboard_query_helper",
            "--nocapture",
        ],
        None,
        &[("KETTLE_CLIPBOARD_QUERY_HELPER", "1")],
    );
    if no_pty(code, &err) {
        eprintln!("skipping clipboard query regression: no PTY");
        return;
    }
    assert_eq!(code, 0, "clipboard query did not complete: {out:?}; {err}");
    assert!(out.contains("EMPTY_CLIPBOARD_OK"), "{out:?}");
}

#[cfg(unix)]
#[test]
fn clipboard_query_helper() {
    if std::env::var_os("KETTLE_CLIPBOARD_QUERY_HELPER").is_none() {
        return;
    }
    let original = make_stdin_raw();
    let reply = query_pty(b"\x1b]52;c;?\x07", b"\x07");
    // SAFETY: original is the fixture's initialized stdin termios.
    let _ = unsafe { libc::tcsetattr(0, libc::TCSANOW, &original) };
    assert_eq!(
        reply, b"\x1b]52;c;\x07",
        "clipboard query lost its empty reply"
    );
    println!("EMPTY_CLIPBOARD_OK");
}

#[cfg(any(windows, unix))]
fn stdout_failure_readiness(
    stdout: std::process::ChildStdout,
    limit: Duration,
) -> Result<
    (std::io::BufReader<std::process::ChildStdout>, String),
    std::sync::mpsc::RecvTimeoutError,
> {
    let (sent, received) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut stdout = std::io::BufReader::new(stdout);
        let mut prefix = String::new();
        loop {
            let mut line = String::new();
            if stdout.read_line(&mut line).expect("read helper readiness") == 0 {
                break;
            }
            let ready = line.contains("STDOUT_FAILURE_HELPER_READY");
            prefix.push_str(&line);
            if ready {
                break;
            }
        }
        let _ = sent.send((stdout, prefix));
    });
    received.recv_timeout(limit)
}

#[cfg(unix)]
#[test]
fn regression_readiness_deadline_bounds_silent_stdout() {
    let mut child = Command::new("/bin/sh")
        .args(["-c", "exec sleep 30"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let (sent, received) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let result = stdout_failure_readiness(stdout, Duration::from_millis(50));
        sent.send(result.is_err()).unwrap();
    });
    let result = received.recv_timeout(Duration::from_secs(1));
    let _ = child.kill();
    let _ = child.wait();
    reader.join().unwrap();
    assert_eq!(
        result.ok(),
        Some(true),
        "silent stdout defeated the readiness deadline"
    );
}
