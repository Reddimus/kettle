//! What a decoder process may do beyond decoding: start no process of its
//! own. It runs in the worker's process group, which Kettle kills when the
//! worker ends, and counts toward the group's memory limit, so a process it
//! started in another group would escape both.
//!
//! On macOS the decoder's process limit is set to one, so every fork or
//! spawn it attempts fails: the limit counts the user's processes, and the
//! decoder is one of them. Threads are not processes and still work. Root is
//! not bound by the limit, so a decoder is not run as root at all. The
//! worker's Seatbelt profile also denies `setsid` and `setpgid`, so a
//! decoder cannot leave the group itself.
//!
//! On Linux, where threads count against the process limit, a seccomp
//! filter refuses `fork`, `vfork`, a `clone` that is not a thread, `setsid`
//! and `setpgid` with `EPERM`, and `clone3` with `ENOSYS`, which C libraries
//! answer by creating threads with `clone`. The filter needs no privilege
//! (`PR_SET_NO_NEW_PRIVS` comes first), is inherited across `exec`, and a
//! system call made under another architecture's numbering ends the process.
//!
//! A decoder that plays a video for a session also gets a processor-time
//! limit of its own, soft and hard, so one that spins goes when it is
//! spent, whether or not anyone is still reading it.
//!
//! The hook runs in the child between fork and exec and makes only
//! async-signal-safe calls on values built before the fork. If it cannot
//! install the limits or the filter, the spawn fails: a decoder never runs
//! uncontained.
//!
//! The hook makes the spawn a fork. On macOS the fork runs libnotify's own
//! child handler, which aborts the child if another thread was setting
//! libnotify up at that moment, so libnotify is set up before the hook is
//! installed.

use std::process::Command;

/// Make `command`'s process unable to start another, or (on Linux) to leave
/// its process group; with `cpu_seconds`, also unable to use more processor
/// time than that (never more than it would have inherited).
pub(crate) fn contain(command: &mut Command, cpu_seconds: Option<u64>) {
    use std::os::unix::process::CommandExt as _;
    #[cfg(target_os = "macos")]
    macos::set_up_notifications();
    #[cfg(target_os = "linux")]
    let filter = linux::filter();
    let cpu =
        cpu_seconds.map(|seconds| libc::rlim_t::try_from(seconds).unwrap_or(libc::rlim_t::MAX));
    let hook = move || -> std::io::Result<()> {
        if let Some(cpu) = cpu {
            limit_cpu(cpu)?;
        }
        #[cfg(target_os = "linux")]
        linux::install(&filter)?;
        #[cfg(target_os = "macos")]
        macos::no_processes()?;
        Ok(())
    };
    // SAFETY: the hook runs in the forked child before exec. It allocates
    // nothing and takes no lock: it reads a filter built before the fork and
    // makes only prctl, geteuid, getrlimit and setrlimit calls, which are
    // async-signal-safe.
    unsafe { command.pre_exec(hook) };
}

/// Lower the processor-time limit to `seconds`, soft and hard, or to the
/// hard limit inherited when that is lower: it is never raised.
fn limit_cpu(seconds: libc::rlim_t) -> std::io::Result<()> {
    let mut inherited = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `inherited` is a valid rlimit that outlives the call.
    if unsafe { libc::getrlimit(libc::RLIMIT_CPU, &mut inherited) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let value = seconds.min(inherited.rlim_max);
    let limit = libc::rlimit {
        rlim_cur: value,
        rlim_max: value,
    };
    // SAFETY: `limit` is a valid rlimit that outlives the call.
    if unsafe { libc::setrlimit(libc::RLIMIT_CPU, &limit) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
mod macos {
    unsafe extern "C" {
        fn notify_is_valid_token(token: libc::c_int) -> bool;
    }

    /// Set libnotify up in this process, or wait for the thread setting it
    /// up, so no fork can copy it half set up.
    pub(super) fn set_up_notifications() {
        // SAFETY: the call takes an integer and only reads libnotify's own
        // state, which it sets up first if no thread has.
        unsafe { notify_is_valid_token(-1) };
    }

    /// Lower the process limit to one, soft and hard. The limit does not
    /// bind root, so a decoder is never run as root.
    pub(super) fn no_processes() -> std::io::Result<()> {
        if rustix::process::geteuid().as_raw() == 0 {
            return Err(std::io::Error::from_raw_os_error(libc::EPERM));
        }
        let one = libc::rlimit {
            rlim_cur: 1,
            rlim_max: 1,
        };
        // SAFETY: `one` is a valid rlimit that outlives the call.
        if unsafe { libc::setrlimit(libc::RLIMIT_NPROC, &one) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use libc::sock_filter;

    #[cfg(target_arch = "x86_64")]
    const ARCH: u32 = 0xc000_003e; // AUDIT_ARCH_X86_64
    #[cfg(target_arch = "aarch64")]
    const ARCH: u32 = 0xc000_00b7; // AUDIT_ARCH_AARCH64
    /// x32 system calls carry this bit in their number on x86_64.
    #[cfg(target_arch = "x86_64")]
    const X32_SYSCALL_BIT: u32 = 0x4000_0000;

    /// Offsets into `struct seccomp_data`: the call's number, the
    /// architecture, and the low half of its first argument (both supported
    /// architectures are little-endian).
    const NR: u32 = 0;
    const ARCH_OFFSET: u32 = 4;
    const ARG0_LOW: u32 = 16;

    const ALLOW: u32 = libc::SECCOMP_RET_ALLOW;
    const EPERM: u32 = libc::SECCOMP_RET_ERRNO | libc::EPERM as u32;
    const ENOSYS: u32 = libc::SECCOMP_RET_ERRNO | libc::ENOSYS as u32;
    const KILL: u32 = libc::SECCOMP_RET_KILL_PROCESS;

    fn load(offset: u32) -> sock_filter {
        stmt(libc::BPF_LD | libc::BPF_W | libc::BPF_ABS, offset)
    }

    fn ret(action: u32) -> sock_filter {
        stmt(libc::BPF_RET | libc::BPF_K, action)
    }

    fn stmt(code: u32, k: u32) -> sock_filter {
        sock_filter {
            code: code as u16,
            jt: 0,
            jf: 0,
            k,
        }
    }

    fn jump(code: u32, k: u32, jt: u8, jf: u8) -> sock_filter {
        sock_filter {
            code: (libc::BPF_JMP | code | libc::BPF_K) as u16,
            jt,
            jf,
            k,
        }
    }

    /// The system calls refused outright, with the answer each gets.
    fn refused() -> Vec<(i64, u32)> {
        let common = [
            (libc::SYS_clone3, ENOSYS),
            (libc::SYS_setsid, EPERM),
            (libc::SYS_setpgid, EPERM),
        ];
        // aarch64 has no fork or vfork call: its C library forks with clone.
        #[cfg(target_arch = "x86_64")]
        let forks = [(libc::SYS_fork, EPERM), (libc::SYS_vfork, EPERM)];
        #[cfg(not(target_arch = "x86_64"))]
        let forks: [(i64, u32); 0] = [];
        common.into_iter().chain(forks).collect()
    }

    /// The filter, built before the fork. Its shape: check the architecture,
    /// load the call number, refuse the x32 range on x86_64, send `clone` to
    /// the thread check, answer each refused call, allow the rest; the
    /// thread check allows a `clone` with `CLONE_THREAD` and refuses others.
    pub(super) fn filter() -> Vec<sock_filter> {
        let refused = refused();
        let mut program = vec![
            load(ARCH_OFFSET),
            jump(libc::BPF_JEQ, ARCH, 1, 0),
            ret(KILL),
            load(NR),
        ];
        for (number, selector) in [
            (libc::SYS_setpriority, libc::PRIO_PROCESS),
            (libc::SYS_ioprio_set, 1),
        ] {
            program.extend([
                jump(libc::BPF_JEQ, number as u32, 0, 6),
                load(ARG0_LOW),
                jump(libc::BPF_JEQ, selector, 0, 3),
                load(ARG0_LOW + 8),
                jump(libc::BPF_JEQ, 0, 0, 1),
                ret(ALLOW),
                ret(EPERM),
            ]);
        }
        for number in [
            libc::SYS_sched_setscheduler,
            libc::SYS_sched_setparam,
            libc::SYS_sched_setattr,
            libc::SYS_sched_setaffinity,
        ] {
            program.extend([
                jump(libc::BPF_JEQ, number as u32, 0, 4),
                load(ARG0_LOW),
                jump(libc::BPF_JEQ, 0, 0, 1),
                ret(ALLOW),
                ret(EPERM),
            ]);
        }
        #[cfg(target_arch = "x86_64")]
        {
            // Over the x32 range to the refusal just past the main table.
            let to_eperm = (1 + 2 * refused.len() + 1) as u8;
            program.push(jump(libc::BPF_JGE, X32_SYSCALL_BIT, to_eperm, 0));
        }
        // `clone` jumps past the table: one pair per refused call, then the
        // allow, the x86_64 refusal, and lands on the thread check.
        let past_table = (2 * refused.len() + 1 + usize::from(cfg!(target_arch = "x86_64"))) as u8;
        program.push(jump(libc::BPF_JEQ, libc::SYS_clone as u32, past_table, 0));
        for (number, answer) in &refused {
            program.push(jump(libc::BPF_JEQ, *number as u32, 0, 1));
            program.push(ret(*answer));
        }
        program.push(ret(ALLOW));
        #[cfg(target_arch = "x86_64")]
        program.push(ret(EPERM));
        program.extend([
            load(ARG0_LOW),
            jump(libc::BPF_JSET, libc::CLONE_THREAD as u32, 0, 1),
            ret(ALLOW),
            ret(EPERM),
        ]);
        program
    }

    /// Install `filter` on the calling process, after giving up new
    /// privileges, which an unprivileged filter requires.
    pub(super) fn install(filter: &[sock_filter]) -> std::io::Result<()> {
        let program = libc::sock_fprog {
            len: filter.len() as u16,
            filter: filter.as_ptr().cast_mut(),
        };
        let one: libc::c_ulong = 1;
        let zero: libc::c_ulong = 0;
        // SAFETY: PR_SET_NO_NEW_PRIVS reads only its integer arguments,
        // passed at the width the kernel reads.
        if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, one, zero, zero, zero) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mode = libc::SECCOMP_MODE_FILTER as libc::c_ulong;
        // SAFETY: `program` points at `filter`, which outlives the call; the
        // kernel copies the program before it returns.
        if unsafe { libc::prctl(libc::PR_SET_SECCOMP, mode, &program as *const _, zero, zero) } != 0
        {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// Every jump lands inside the program, and the program ends in a
        /// return, so the kernel cannot run off its end.
        #[test]
        fn every_jump_lands_inside_the_filter() {
            let program = filter();
            for (at, instruction) in program.iter().enumerate() {
                if u32::from(instruction.code) & 0x07 == libc::BPF_JMP {
                    for offset in [instruction.jt, instruction.jf] {
                        assert!(at + 1 + usize::from(offset) < program.len(), "{at}");
                    }
                }
            }
            assert_eq!(
                u32::from(program.last().unwrap().code),
                libc::BPF_RET | libc::BPF_K
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;

    /// Set, to the check to make, when this test binary is started again as
    /// the child.
    const CHILD: &str = "KETTLE_CONTAIN_TEST_CHILD";

    /// The child half of the tests below, run in a copy of this test binary:
    /// it reports whether the one thing it was asked to make could be made.
    #[test]
    #[ignore = "run by the tests below as their child"]
    fn contained_child() {
        let Some(check) = std::env::var_os(CHILD) else {
            return;
        };
        let made = match check.to_str() {
            Some("thread") => std::thread::spawn(|| 7).join().ok() == Some(7),
            Some("process") => Command::new("/bin/sh")
                .args(["-c", "exit 0"])
                .stdin(Stdio::null())
                .status()
                .is_ok(),
            // SAFETY: setsid takes no arguments. The child is not a group
            // leader, so only a filter refuses it.
            Some("session") => (unsafe { libc::setsid() }) != -1,
            // SAFETY: setpgid takes no pointers.
            Some("group") => (unsafe { libc::setpgid(0, 0) }) == 0,
            // Whether the processor-time limit is seven seconds, soft and
            // hard.
            Some("cpu-seven") => {
                let mut limit = libc::rlimit {
                    rlim_cur: 0,
                    rlim_max: 0,
                };
                // SAFETY: `limit` is a valid rlimit that outlives the call.
                (unsafe { libc::getrlimit(libc::RLIMIT_CPU, &mut limit) }) == 0
                    && (limit.rlim_cur, limit.rlim_max) == (7, 7)
            }
            #[cfg(target_os = "macos")]
            Some("forks-while-notify-starts") => forks_while_notify_starts(),
            #[cfg(target_os = "linux")]
            Some(raw) => linux_raw(raw),
            _ => false,
        };
        println!("made={made}");
    }

    /// The raw system calls the filter judges by number and flag, each
    /// built to fail in the kernel without creating anything: whether the
    /// answer is the one the check names.
    #[cfg(target_os = "linux")]
    fn linux_raw(check: &str) -> bool {
        let errno = |result: libc::c_long| {
            (result == -1)
                .then(|| std::io::Error::last_os_error().raw_os_error())
                .flatten()
        };
        let zero: libc::c_long = 0;
        if let Some(pid) = check.strip_prefix("priority:") {
            let pid = pid.parse::<u32>().unwrap();
            // SAFETY: the parent keeps this disposable bystander alive and
            // reaps it after reading its nice value.
            return unsafe { libc::setpriority(libc::PRIO_PROCESS, pid, 19) } == 0;
        }
        match check {
            "clone3-enosys" => {
                // SAFETY: a null argument block of size zero is refused before
                // anything is read.
                errno(unsafe { libc::syscall(libc::SYS_clone3, zero, zero) }) == Some(libc::ENOSYS)
            }
            "clone-eperm" => {
                let flags = libc::CLONE_SIGHAND as libc::c_long;
                // SAFETY: CLONE_SIGHAND without CLONE_VM is refused before any
                // process is made.
                errno(unsafe { libc::syscall(libc::SYS_clone, flags, zero, zero, zero, zero) })
                    == Some(libc::EPERM)
            }
            "clone-thread-einval" => {
                let flags = libc::CLONE_THREAD as libc::c_long;
                // SAFETY: CLONE_THREAD without CLONE_SIGHAND is refused before
                // any thread is made; the filter lets it reach the kernel.
                errno(unsafe { libc::syscall(libc::SYS_clone, flags, zero, zero, zero, zero) })
                    == Some(libc::EINVAL)
            }
            "affinity-other-eperm" => {
                // SAFETY: getpid has no preconditions and takes no pointers.
                let pid = unsafe { libc::getpid() } as libc::c_long;
                // SAFETY: a zero-length mask with a null pointer is rejected by
                // the kernel with EINVAL when uncontained; the filter refuses
                // any non-zero pid with EPERM.
                errno(unsafe { libc::syscall(libc::SYS_sched_setaffinity, pid, zero, zero) })
                    == Some(libc::EPERM)
            }
            "affinity-self-einval" => {
                // SAFETY: pid 0 targets the caller; the filter lets it reach
                // the kernel, which rejects a zero-length mask with EINVAL.
                errno(unsafe { libc::syscall(libc::SYS_sched_setaffinity, zero, zero, zero) })
                    == Some(libc::EINVAL)
            }
            #[cfg(target_arch = "x86_64")]
            "x32-eperm" => {
                // SAFETY: getpid in the x32 numbering takes no arguments.
                errno(unsafe { libc::syscall(0x4000_0000 | libc::SYS_getpid) }) == Some(libc::EPERM)
            }
            _ => false,
        }
    }

    /// Whether contained processes forked on other threads all run while
    /// this thread makes the process's first libnotify call.
    #[cfg(target_os = "macos")]
    fn forks_while_notify_starts() -> bool {
        let started = std::sync::Arc::new(std::sync::Barrier::new(9));
        let forkers: Vec<_> = (0..8)
            .map(|_| {
                let started = std::sync::Arc::clone(&started);
                std::thread::spawn(move || {
                    started.wait();
                    (0..4).all(|_| {
                        let mut command = Command::new("/usr/bin/true");
                        command.stdout(Stdio::null()).stderr(Stdio::null());
                        contain(&mut command, None);
                        command.status().is_ok_and(|status| status.success())
                    })
                })
            })
            .collect();
        started.wait();
        macos::set_up_notifications();
        forkers.into_iter().all(|forker| forker.join().unwrap())
    }

    /// Whether the child could make `check`, contained or not.
    fn child_made(check: &str, contained: bool) -> bool {
        child_made_within(check, contained.then_some(None))
    }

    /// Whether the child could make `check`: contained, with a processor
    /// limit or not, when `contained` is given.
    fn child_made_within(check: &str, contained: Option<Option<u64>>) -> bool {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "contain::tests::contained_child",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD, check)
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        if let Some(cpu_seconds) = contained {
            contain(&mut command, cpu_seconds);
        }
        let output = command.output().unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        // The harness prints its own text before the child's on that line.
        let report = text
            .lines()
            .find_map(|line| line.split_once("made=").map(|(_, made)| made.trim()));
        match report {
            Some("true") => true,
            Some("false") => false,
            _ => panic!("no report from the {check} child: {text}"),
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_decoder_cannot_change_an_unrelated_process_priority() {
        for contained in [false, true] {
            let mut bystander = Command::new("/bin/sleep").arg("30").spawn().unwrap();
            let pid = bystander.id();
            // SAFETY: getpriority only reads the live bystander's nice value.
            let before = unsafe { libc::getpriority(libc::PRIO_PROCESS, pid) };
            let made = child_made(&format!("priority:{pid}"), contained);
            // SAFETY: the bystander is still live and getpriority only reads.
            let after = unsafe { libc::getpriority(libc::PRIO_PROCESS, pid) };
            bystander.kill().unwrap();
            bystander.wait().unwrap();
            assert_eq!(made, !contained, "contained={contained}");
            assert_eq!(
                after,
                if contained { before } else { 19 },
                "decoder changed an unrelated process's nice value"
            );
        }
    }

    /// A contained process can make threads but cannot start a process; on
    /// Linux it also cannot leave its session or group, which macOS cannot
    /// prevent without a sandbox. Uncontained, the same child does all four,
    /// so nothing else is refusing them.
    #[test]
    fn contained_processes_start_threads_but_no_process() {
        let linux = cfg!(target_os = "linux");
        for (check, contained) in [
            ("thread", true),
            ("process", false),
            ("session", !linux),
            ("group", !linux),
        ] {
            assert_eq!(child_made(check, true), contained, "{check}, contained");
            assert!(child_made(check, false), "{check}, uncontained");
        }
    }

    /// A contained process forked while another thread starts libnotify
    /// still runs. Each try is a fresh process, the only kind whose first
    /// libnotify call can race a fork, and at least one in five catches a
    /// fork made before libnotify is set up.
    #[cfg(target_os = "macos")]
    #[test]
    fn contained_processes_start_while_libnotify_does() {
        for _ in 0..32 {
            assert!(child_made("forks-while-notify-starts", false));
        }
    }

    /// A playing decoder's processor limit is set, soft and hard, before it
    /// runs; one contained without a limit keeps what it inherits.
    #[test]
    fn a_processor_limit_is_set_before_the_decoder_runs() {
        assert!(child_made_within("cpu-seven", Some(Some(7))));
        assert!(!child_made_within("cpu-seven", Some(None)));
        assert!(!child_made_within("cpu-seven", None));
    }

    /// On Linux the filter answers by number and flag: `clone3` with
    /// `ENOSYS`, a `clone` that is no thread with `EPERM`, while a thread's
    /// `clone` reaches the kernel (which refuses these malformed ones);
    /// x32 numbers are refused on x86_64. Uncontained, the kernel answers,
    /// except that a container runtime's own filter (Docker's default) may
    /// already answer `clone3` with `ENOSYS`, so that one is not asked.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_filter_answers_by_number_and_flag() {
        let mut checks = vec![
            ("clone3-enosys", true, None),
            ("clone-eperm", true, Some(false)),
            ("clone-thread-einval", true, Some(true)),
            ("affinity-other-eperm", true, Some(false)),
            ("affinity-self-einval", true, Some(true)),
        ];
        if cfg!(target_arch = "x86_64") {
            checks.push(("x32-eperm", true, Some(false)));
        }
        for (check, contained, uncontained) in checks {
            assert_eq!(child_made(check, true), contained, "{check}, contained");
            if let Some(uncontained) = uncontained {
                assert_eq!(
                    child_made(check, false),
                    uncontained,
                    "{check}, uncontained"
                );
            }
        }
    }
}
