//! One render in a fresh worker: start it, send Hello, take Ready within the
//! startup deadline, send the job, take one reply within the job's deadline,
//! then stop the worker and its process group. Two threads move the bytes, so
//! no blocked read or write can hold a deadline; the caller's thread watches
//! the clock. A reply counts only once the worker has exited 0 by itself and
//! nothing followed the reply on its stdout.

use std::io::{Read, Write};

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::client::{
    MAX_STUCK_WORKERS, RenderControl, Shared, SpawnedWorker, UnavailableCause, WorkerExit,
    WorkerProcess,
};
use crate::wire::{self, Direction, Frame, MAX_READY_FRAME_BYTES, WireError};
use crate::{
    Animation, BuildId, FailureCode, HandshakeOutcome, Hello, Job, JobKind, MediaKind,
    RenderOutput, Rendered, check_ready,
};

/// How often the caller's thread looks at the worker while it waits for the
/// reader: an exit can come with no frame, when something the worker started
/// still holds its stdout.
pub(crate) const TICK: Duration = Duration::from_millis(25);

/// The signal a kill sends. A worker reaped with any other status ended by
/// itself before the kill landed.
const SIGKILL: i32 = 9;

/// The time each stage may take.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Budgets {
    /// From start (the spawn included) until Ready.
    pub(crate) ready: Duration,
    /// From the job's write until its reply; `None` takes each kind's own.
    pub(crate) render: Option<Duration>,
    /// How long a stopping worker gets to exit, first by itself and then
    /// again after it is killed; and how long the reader gets to pass on
    /// what the pipe held once the worker has exited.
    pub(crate) cleanup: Duration,
    /// The most memory the worker and everything it started may hold.
    pub(crate) footprint_limit: u64,
}

impl Budgets {
    pub(crate) const PRODUCTION: Self = Self {
        ready: Duration::from_secs(5),
        render: None,
        cleanup: Duration::from_millis(250),
        footprint_limit: 768 * 1024 * 1024,
    };

    fn render_deadline(&self, kind: JobKind) -> Duration {
        self.render.unwrap_or_else(|| kind.render_deadline())
    }
}

/// No Ready before the startup deadline, and the worker was killed and
/// reaped: a cold start may be retried once.
pub(crate) struct NeverReady;

enum Event {
    /// The first frame (Ready, or a refusal at startup) and, for a refusal,
    /// whether end of file followed it with nothing between.
    First(Result<Option<Frame>, WireError>, bool),
    /// The reply, and whether end of file followed it with nothing between.
    Reply(Result<Option<Frame>, WireError>, bool),
}

/// Why waiting for the reader brought no event.
pub(crate) enum Wait {
    /// Cancellation or the admission deadline; never a cold-start retry.
    Interrupted,
    /// The deadline passed, or the worker exited and the reader had nothing
    /// more within the cleanup budget.
    Timeout,
    /// The reader thread is gone without a word.
    ReaderGone,
    /// The worker and what it started held more memory than allowed.
    OverFootprint,
    /// A live worker could not be measured.
    Unmeasured,
}

/// How a stopped worker ended.
pub(crate) enum Stopped {
    /// It exited by itself, before any kill.
    Exited(WorkerExit),
    /// It was killed, and reaped.
    Killed,
    /// It was killed and would not exit: it is kept for later reaping and
    /// counted.
    Stuck,
    /// It held more memory than allowed while it was meant to be exiting,
    /// and was killed.
    OverFootprint,
}

impl Stopped {
    pub(crate) fn failure(self) -> FailureCode {
        match self {
            Self::Exited(exit) => exit_failure(exit),
            Self::OverFootprint => FailureCode::RenderResource,
            Self::Killed | Self::Stuck => FailureCode::WorkerUnavailable,
        }
    }
}

enum Work<'a> {
    Render(&'a Job),
    Facts(&'a crate::FileFactsRequest),
}

enum WorkOutput {
    Media(Box<RenderOutput>),
    Facts(crate::FileFactsReply),
}

pub(crate) fn attempt(
    shared: &Arc<Shared>,
    build_id: &BuildId,
    job: &Job,
    budgets: Budgets,
    control: Option<&RenderControl>,
) -> Result<Result<RenderOutput, FailureCode>, NeverReady> {
    attempt_work(shared, build_id, Work::Render(job), budgets, control).map(|result| {
        result.and_then(|output| match output {
            WorkOutput::Media(output) => Ok(*output),
            WorkOutput::Facts(_) => Err(FailureCode::WorkerUnavailable),
        })
    })
}

pub(crate) fn facts_attempt(
    shared: &Arc<Shared>,
    build_id: &BuildId,
    request: &crate::FileFactsRequest,
    budgets: Budgets,
    control: &RenderControl,
) -> Result<Result<crate::FileFactsReply, FailureCode>, NeverReady> {
    attempt_work(
        shared,
        build_id,
        Work::Facts(request),
        budgets,
        Some(control),
    )
    .map(|result| {
        result.and_then(|output| match output {
            WorkOutput::Facts(output) => Ok(output),
            WorkOutput::Media(_) => Err(FailureCode::WorkerUnavailable),
        })
    })
}

fn attempt_work(
    shared: &Arc<Shared>,
    build_id: &BuildId,
    work: Work<'_>,
    budgets: Budgets,
    control: Option<&RenderControl>,
) -> Result<Result<WorkOutput, FailureCode>, NeverReady> {
    if control.is_some_and(|control| control.interrupted(Instant::now())) {
        return Ok(Err(FailureCode::RenderTimeout));
    }
    let hello = Hello {
        build_id: build_id.clone(),
    };
    let (Ok(hello_bytes), Ok(job_bytes)) = (
        wire::encode(&Frame::Hello(hello.clone()), Direction::ParentToWorker),
        match work {
            Work::Render(job) => wire::encode_job(job),
            Work::Facts(request) => wire::encode(
                &Frame::FileFactsRequest(request.clone()),
                Direction::ParentToWorker,
            ),
        },
    ) else {
        return Ok(Err(FailureCode::BadParams));
    };
    let ready_until = Instant::now() + budgets.ready;
    let ready_until = control.map_or(ready_until, |control| control.limit(ready_until));
    let SpawnedWorker {
        process,
        stdin,
        stdout,
    } = match spawn_within(shared, ready_until, budgets, control) {
        Ok(spawned) => spawned,
        Err(code) => return Ok(Err(code)),
    };
    let mut worker = Running::new(process, shared, budgets).interruptible(control);
    let (events, received) = mpsc::channel();
    let (go, job_ready) = mpsc::channel();
    let reply_limit = control.and_then(RenderControl::reply_limit);
    if spawn_reader(stdout, events, reply_limit).is_err()
        || spawn_writer(Arc::clone(shared), stdin, hello_bytes, job_ready).is_err()
    {
        worker.kill();
        return Ok(Err(FailureCode::WorkerUnavailable));
    }

    match worker.next(&received, ready_until, control) {
        Err(Wait::Interrupted) => {
            worker.kill();
            return Ok(Err(FailureCode::RenderTimeout));
        }
        Err(Wait::Timeout) => {
            // An exit with nothing said, even one just before the kill, is
            // not a cold start: it is not retried.
            if let Some(exit) = worker.own_exit() {
                return Ok(Err(exit_failure(exit)));
            }
            return match worker.kill() {
                Stopped::Exited(exit) => Ok(Err(exit_failure(exit))),
                Stopped::Stuck => Ok(Err(FailureCode::RenderTimeout)),
                Stopped::Killed | Stopped::OverFootprint => Err(NeverReady),
            };
        }
        Ok(Event::First(Ok(Some(Frame::Ready(ready))), _)) => {
            if check_ready(&hello, &ready) != HandshakeOutcome::Compatible {
                worker.kill();
                return Ok(Err(FailureCode::RestartRequired));
            }
        }
        Ok(Event::First(Ok(Some(Frame::Failure(failure))), true)) => {
            return Ok(Err(startup_refusal_end(failure.code, worker.stop())));
        }
        Err(Wait::OverFootprint) => {
            worker.kill();
            return Ok(Err(FailureCode::RenderResource));
        }
        Err(Wait::Unmeasured) => {
            worker.kill();
            return Ok(Err(FailureCode::WorkerUnavailable));
        }
        // Another frame, a refusal with more after it, one that did not
        // decode, end of file, or a reader that is gone: the exit says why.
        Ok(_) | Err(Wait::ReaderGone) => return Ok(Err(worker.stop_failure())),
    }

    // The job's deadline starts before the job is written.
    let reply_until = Instant::now()
        + match work {
            Work::Render(job) => budgets.render_deadline(job.kind),
            Work::Facts(_) => Duration::from_millis(500),
        };
    let reply_until = control.map_or(reply_until, |control| control.limit(reply_until));
    if control.is_some_and(|control| control.interrupted(Instant::now())) {
        worker.kill();
        return Ok(Err(FailureCode::RenderTimeout));
    }
    if go.send(job_bytes).is_err() {
        return Ok(Err(worker.stop_failure()));
    }
    Ok(match worker.next(&received, reply_until, control) {
        Err(Wait::Interrupted) => {
            worker.kill();
            Err(FailureCode::RenderTimeout)
        }
        Err(Wait::Timeout) => match worker.own_exit() {
            Some(exit) => Err(exit_failure(exit)),
            None => match worker.kill() {
                // It ended by itself just as the deadline passed: its exit
                // says why.
                Stopped::Exited(exit) => Err(exit_failure(exit)),
                Stopped::OverFootprint => Err(FailureCode::RenderResource),
                Stopped::Killed | Stopped::Stuck => Err(FailureCode::RenderTimeout),
            },
        },
        Ok(Event::Reply(Ok(Some(Frame::Rendered(rendered))), true)) => {
            stop_rendered(&mut worker, work, None, rendered)
                .map(|output| WorkOutput::Media(Box::new(output)))
        }
        Ok(Event::Reply(Ok(Some(Frame::DetectedRendered { kind, rendered })), true)) => {
            stop_rendered(&mut worker, work, Some(kind), rendered)
                .map(|output| WorkOutput::Media(Box::new(output)))
        }
        Ok(Event::Reply(Ok(Some(Frame::FileFactsReply(reply))), true)) => {
            let accepted =
                matches!(work, Work::Facts(request) if request.generation == reply.generation);
            match worker.stop() {
                Stopped::Exited(WorkerExit::Code(0)) if accepted => Ok(WorkOutput::Facts(reply)),
                Stopped::OverFootprint => Err(FailureCode::RenderResource),
                _ => Err(FailureCode::WorkerUnavailable),
            }
        }
        Ok(Event::Reply(Ok(Some(Frame::Failure(failure))), true)) => {
            Err(refusal_end(failure.code, worker.stop()))
        }
        Err(Wait::OverFootprint) => {
            worker.kill();
            Err(FailureCode::RenderResource)
        }
        // A reply longer than the caller's limit, refused before it was held.
        Ok(Event::Reply(Err(WireError::Validation(crate::ValidationError::TooLarge)), _)) => {
            worker.kill();
            Err(FailureCode::RenderResource)
        }
        Err(Wait::Unmeasured) => {
            worker.kill();
            Err(FailureCode::WorkerUnavailable)
        }
        // A second Ready, more after the reply, a reply cut short or that
        // did not decode, or end of file.
        Ok(_) | Err(Wait::ReaderGone) => Err(worker.stop_failure()),
    })
}

fn stop_rendered(
    worker: &mut Running<'_>,
    work: Work<'_>,
    detected: Option<MediaKind>,
    rendered: Rendered,
) -> Result<RenderOutput, FailureCode> {
    match worker.stop() {
        Stopped::Exited(WorkerExit::Code(0)) => {}
        stopped => return Err(stopped.failure()),
    }
    let Work::Render(job) = work else {
        return Err(FailureCode::WorkerUnavailable);
    };
    let kind = MediaKind::for_job(job.kind)
        .or(detected)
        .ok_or(FailureCode::WorkerUnavailable)?;
    let matches_job = match &rendered.animation {
        None => match job.kind {
            JobKind::Animation => false,
            JobKind::Auto => {
                rendered.page.is_none_or(|page| page.index == 0)
                    && rendered.fence_index.is_none_or(|index| index == 0)
            }
            JobKind::PdfPage { index } => rendered.page.is_some_and(|page| page.index == index),
            JobKind::MarkdownDiagrams { index } => rendered.fence_index == Some(index),
            JobKind::MarkdownPage { index } => rendered
                .page
                .is_some_and(|page| page.index == u32::from(index)),
            _ => true,
        },
        Some(Animation::Available) => matches!(job.kind, JobKind::Raster | JobKind::Auto),
        Some(Animation::Frames(_)) => job.kind == JobKind::Animation,
    };
    if !matches_job
        || detected.is_some_and(|actual| actual != kind)
        || rendered.validate_as(kind).is_err()
    {
        return Err(FailureCode::WorkerUnavailable);
    }
    Ok(RenderOutput { kind, rendered })
}

enum SpawnSlot {
    Waiting,
    Done(Result<SpawnedWorker, FailureCode>),
    /// The caller stopped waiting: whatever starts now is the helper's to
    /// kill.
    Abandoned,
}

/// Check and start the worker on a helper thread, so a check or a start that
/// blocks (an executable on a stalled network filesystem) cannot hold the
/// caller past `until`. A worker that starts after that is killed by the
/// helper.
pub(crate) fn spawn_within(
    shared: &Arc<Shared>,
    until: Instant,
    budgets: Budgets,
    control: Option<&RenderControl>,
) -> Result<SpawnedWorker, FailureCode> {
    if control.is_some_and(|control| control.interrupted(Instant::now())) {
        return Err(FailureCode::RenderTimeout);
    }
    // A start that hung once would hang again: while one is outstanding, no
    // other begins, so hung starts cannot pile up.
    if shared.late_spawns.load(Ordering::Acquire) > 0 {
        return Err(FailureCode::WorkerUnavailable);
    }
    // A late start's cleanup may have just left one more stuck worker. It
    // counts that worker before it clears its late start, so read after the
    // line above, the count includes it.
    if shared.stuck.load(Ordering::Acquire) >= MAX_STUCK_WORKERS {
        return Err(FailureCode::WorkerUnavailable);
    }
    let slot = Arc::new((Mutex::new(SpawnSlot::Waiting), Condvar::new()));
    let helper_slot = Arc::clone(&slot);
    let helper_shared = Arc::clone(shared);
    let helper_control = control.cloned();
    let started = std::thread::Builder::new()
        .name("kettle-media-spawn".into())
        .spawn(move || {
            let checked = helper_shared.checked_path();
            let (state, changed) = &*helper_slot;
            if checked.is_ok() {
                // A job interrupted during the check gets no worker, whether
                // or not its caller has looked yet: one that gave up has
                // counted this start as late, and one still waiting hears
                // the job is out of time.
                let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
                if matches!(*state, SpawnSlot::Abandoned) {
                    drop(state);
                    helper_shared.late_spawns.fetch_sub(1, Ordering::AcqRel);
                    return;
                }
                let now = Instant::now();
                if now >= until
                    || helper_control
                        .as_ref()
                        .is_some_and(|control| control.interrupted(now))
                {
                    *state = SpawnSlot::Done(Err(FailureCode::RenderTimeout));
                    changed.notify_one();
                    return;
                }
            }
            let spawned = match checked {
                Ok(path) => helper_shared
                    .platform()
                    .spawn(path)
                    .map_err(|_| FailureCode::WorkerUnavailable),
                Err(UnavailableCause::UnsupportedPlatform) => Err(FailureCode::UnsupportedPlatform),
                Err(_) => Err(FailureCode::WorkerUnavailable),
            };
            let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
            if matches!(*state, SpawnSlot::Abandoned) {
                drop(state);
                if let Ok(late) = spawned {
                    Running::new(late.process, &helper_shared, budgets).kill();
                }
                helper_shared.late_spawns.fetch_sub(1, Ordering::AcqRel);
                return;
            }
            *state = SpawnSlot::Done(spawned);
            changed.notify_one();
        });
    if started.is_err() {
        return Err(FailureCode::WorkerUnavailable);
    }
    let (state, changed) = &*slot;
    let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
    loop {
        match std::mem::replace(&mut *state, SpawnSlot::Waiting) {
            SpawnSlot::Done(result) => return result,
            SpawnSlot::Waiting | SpawnSlot::Abandoned => {}
        }
        let now = Instant::now();
        if now >= until || control.is_some_and(|control| control.interrupted(now)) {
            *state = SpawnSlot::Abandoned;
            shared.late_spawns.fetch_add(1, Ordering::AcqRel);
            return Err(FailureCode::RenderTimeout);
        }
        state = changed
            .wait_timeout(state, (until - now).min(TICK))
            .unwrap_or_else(PoisonError::into_inner)
            .0;
    }
}

/// A worker's own failure code, kept only when a worker can mean it: one
/// that names GUI or agent state is not the worker's to report. A video's
/// container, codec, decoder and sandbox are the worker's: the lane tells
/// the user which one is missing.
pub(crate) fn refusal(code: FailureCode) -> FailureCode {
    use FailureCode::*;
    match code {
        BadParams | TooLarge | FileNotFound | FilePermission | FileNotRegular | FileTooLarge
        | Changed | IndexOutOfRange | UnsupportedMedia | UnsupportedPlatform | RenderTimeout
        | RenderResource | RenderParse | RestartRequired | UnknownMethod | WorkerUnavailable
        | UnsupportedContainer | CodecUnavailable | BackendUnavailable | SandboxUnavailable
        | PdfPasswordRequired => code,
        Busy
        | ExternalOpenUnavailable
        | DisplayDisabled
        | NotInKettle
        | NotInKettlePane
        | DisplayOnly
        | ReadOnly
        | OverBudget => WorkerUnavailable,
    }
}

/// What a refusal before Ready leaves, its worker then stopped as
/// `stopped`: a handshake refusal, from a worker that then exits rather
/// than crashes; otherwise what its end says. A render's and a playback
/// session's alike.
pub(crate) fn startup_refusal_end(code: FailureCode, stopped: Stopped) -> FailureCode {
    match stopped {
        Stopped::Exited(WorkerExit::Code(_)) => startup_refusal(code),
        stopped => stopped.failure(),
    }
}

/// What a refusal after Ready leaves, its worker then stopped as
/// `stopped`: the refusal, from a worker that then exits 0; otherwise what
/// its end says. A render's and a playback session's alike.
pub(crate) fn refusal_end(code: FailureCode, stopped: Stopped) -> FailureCode {
    match stopped {
        Stopped::Exited(WorkerExit::Code(0)) => refusal(code),
        stopped => stopped.failure(),
    }
}

/// A worker's refusal before Ready: before a job or a playback session,
/// only a handshake refusal means anything.
pub(crate) fn startup_refusal(code: FailureCode) -> FailureCode {
    match code {
        FailureCode::RestartRequired | FailureCode::UnknownMethod => code,
        _ => FailureCode::WorkerUnavailable,
    }
}

/// What an exit without a usable reply says.
pub(crate) fn exit_failure(exit: WorkerExit) -> FailureCode {
    match exit {
        // The worker's own watchdog.
        WorkerExit::Code(4) => FailureCode::RenderTimeout,
        // Another build answered.
        WorkerExit::Code(9) => FailureCode::RestartRequired,
        // A CPU, file-size or memory limit, or a crash.
        WorkerExit::Signal(_) => FailureCode::RenderResource,
        WorkerExit::Code(_) | WorkerExit::Lost => FailureCode::WorkerUnavailable,
    }
}

pub(crate) struct Running<'a> {
    memory: Option<[Arc<AtomicU64>; 2]>,
    process: Option<Box<dyn WorkerProcess>>,
    /// The worker's own exit, seen before any kill, and when.
    exited: Option<(WorkerExit, Instant)>,
    /// When the worker is next looked at and measured, on a fixed schedule.
    next_sample: Instant,
    shared: &'a Arc<Shared>,
    budgets: Budgets,
    /// The job owner's cancellation and deadline, which also cut short the
    /// wait for a worker to exit by itself.
    control: Option<RenderControl>,
}

impl<'a> Running<'a> {
    pub(crate) fn new(
        process: Box<dyn WorkerProcess>,
        shared: &'a Arc<Shared>,
        budgets: Budgets,
    ) -> Self {
        Self {
            memory: None,
            process: Some(process),
            exited: None,
            next_sample: Instant::now() + TICK,
            shared,
            budgets,
            control: None,
        }
    }

    /// Paired workers share one footprint budget, sampled on each worker's schedule.
    #[cfg(any(test, target_os = "linux"))]
    pub(crate) fn with_memory(mut self, memory: [Arc<AtomicU64>; 2]) -> Self {
        self.memory = Some(memory);
        self
    }

    fn interruptible(mut self, control: Option<&RenderControl>) -> Self {
        self.control = control.cloned();
        self
    }

    pub(crate) fn own_exit(&self) -> Option<WorkerExit> {
        self.exited.map(|(exit, _)| exit)
    }

    /// The next thing the reader says before `until`, looking at the worker
    /// and measuring its memory meanwhile. Once it has exited, the reader
    /// gets the cleanup budget to pass on what the pipe still held.
    pub(crate) fn next<E>(
        &mut self,
        received: &Receiver<E>,
        until: Instant,
        control: Option<&RenderControl>,
    ) -> Result<E, Wait> {
        loop {
            if control.is_some_and(|control| control.interrupted(Instant::now())) {
                return Err(Wait::Interrupted);
            }
            let limit = match self.exited {
                Some((_, seen)) => until.min(seen + self.budgets.cleanup),
                None => until,
            };
            let now = Instant::now();
            if now >= until {
                return Err(Wait::Timeout);
            }
            if now >= limit {
                // A descheduled caller may resume after the exit grace
                // period with the reader's complete reply already queued.
                return match received.recv_timeout(Duration::ZERO) {
                    Ok(event) => Ok(event),
                    Err(RecvTimeoutError::Disconnected) => Err(Wait::ReaderGone),
                    Err(RecvTimeoutError::Timeout) => Err(Wait::Timeout),
                };
            }
            if now >= self.next_sample {
                self.look();
                self.measure()?;
                // The next tick on the schedule, not a tick after this probe;
                // ticks a slow probe overran are skipped, not made up.
                self.next_sample += TICK;
                let now = Instant::now();
                if self.next_sample <= now {
                    self.next_sample = now + TICK;
                }
                continue;
            }
            match received.recv_timeout(limit.min(self.next_sample) - now) {
                Ok(event) => return Ok(event),
                Err(RecvTimeoutError::Disconnected) => return Err(Wait::ReaderGone),
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }

    /// Note the worker's exit if it has exited by itself (the platform kills
    /// its process group before reaping it, which also frees its pipes).
    fn look(&mut self) {
        if self.exited.is_some() {
            return;
        }
        if let Some(process) = self.process.as_mut()
            && let Ok(Some(exit)) = process.try_wait()
        {
            self.process = None;
            self.exited = Some((exit, Instant::now()));
        }
    }

    /// Measure the worker and what it started, unless it has exited.
    /// Sampling every tick is protection, not proof: an allocation can cross
    /// the limit briefly between samples.
    fn measure(&mut self) -> Result<(), Wait> {
        let Some(process) = self.process.as_mut() else {
            return Ok(());
        };
        match process.footprint() {
            Ok(bytes) => {
                let peer = self.memory.as_ref().map_or(0, |[own, peer]| {
                    own.store(bytes, Ordering::Release);
                    peer.load(Ordering::Acquire)
                });
                if bytes.saturating_add(peer) > self.budgets.footprint_limit {
                    Err(Wait::OverFootprint)
                } else {
                    Ok(())
                }
            }
            // A worker that exited as it was measured is not unmeasurable.
            Err(_) => {
                self.look();
                if self.exited.is_some() {
                    Ok(())
                } else {
                    Err(Wait::Unmeasured)
                }
            }
        }
    }

    /// Let the worker exit by itself within the cleanup budget, as it does
    /// after a reply or a refusal, and kill it if it does not, or at once
    /// when its job is cancelled or out of time meanwhile.
    pub(crate) fn stop(&mut self) -> Stopped {
        if let Some(exit) = self.own_exit() {
            return Stopped::Exited(exit);
        }
        // Waiting for the exit, the memory limit still holds: a worker that
        // replied must not hold more than its share on its way out.
        let until = Instant::now() + self.budgets.cleanup;
        loop {
            // A measurement may have just seen it exit.
            if let Some(exit) = self.own_exit() {
                return Stopped::Exited(exit);
            }
            let Some(process) = self.process.as_mut() else {
                return Stopped::Killed;
            };
            match process.try_wait() {
                Ok(Some(exit)) => {
                    self.process = None;
                    self.exited = Some((exit, Instant::now()));
                    return Stopped::Exited(exit);
                }
                Ok(None) => {}
                Err(_) => break,
            }
            let now = Instant::now();
            if self
                .control
                .as_ref()
                .is_some_and(|control| control.interrupted(now))
            {
                break;
            }
            if now >= self.next_sample {
                match self.measure() {
                    Err(Wait::OverFootprint) => {
                        self.kill();
                        return Stopped::OverFootprint;
                    }
                    Err(_) => {
                        self.kill();
                        return Stopped::Killed;
                    }
                    Ok(()) => {}
                }
                self.next_sample = Instant::now() + TICK;
            }
            if Instant::now() >= until {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        self.kill()
    }

    /// [`Self::stop`] after something went wrong: the failure its exit names,
    /// or `WorkerUnavailable` when it had to be killed.
    pub(crate) fn stop_failure(&mut self) -> FailureCode {
        self.stop().failure()
    }

    /// Kill the worker's process group now and reap it. One that will not
    /// exit within the cleanup budget is kept for later reaping and counted;
    /// enough of those turn media off.
    pub(crate) fn kill(&mut self) -> Stopped {
        let Some(mut process) = self.process.take() else {
            // Already reaped: by its own exit, if one was seen.
            return self.own_exit().map_or(Stopped::Killed, Stopped::Exited);
        };
        // It may have exited by itself a moment ago; that exit is its own.
        if let Ok(Some(exit)) = process.try_wait() {
            self.exited = Some((exit, Instant::now()));
            return Stopped::Exited(exit);
        }
        process.kill();
        match poll(process.as_mut(), self.budgets.cleanup) {
            Some(WorkerExit::Signal(SIGKILL) | WorkerExit::Lost) => Stopped::Killed,
            // Reaped with another status: it ended by itself as the kill went.
            Some(exit) => {
                self.exited = Some((exit, Instant::now()));
                Stopped::Exited(exit)
            }
            None => {
                self.shared.abandon(process);
                Stopped::Stuck
            }
        }
    }
}

impl Drop for Running<'_> {
    /// No path leaves a worker behind unkilled.
    fn drop(&mut self) {
        if self.process.is_some() {
            self.kill();
        }
        if let Some([own, _]) = &self.memory {
            own.store(0, Ordering::Release);
        }
    }
}

/// The worker's exit, if it comes within `budget`.
fn poll(process: &mut dyn WorkerProcess, budget: Duration) -> Option<WorkerExit> {
    let until = Instant::now() + budget;
    loop {
        match process.try_wait() {
            Ok(Some(exit)) => return Some(exit),
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(5)),
            _ => return None,
        }
    }
}

/// Reads the first frame, capped at Ready's size, then the reply, capped at
/// `reply_limit` when the caller set one, checking for end of file after a
/// refusal or the reply.
fn spawn_reader(
    mut stdout: Box<dyn Read + Send>,
    events: Sender<Event>,
    reply_limit: Option<usize>,
) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("kettle-media-read".into())
        .spawn(move || {
            let first = wire::read_frame_within(
                &mut stdout,
                Direction::WorkerToParent,
                MAX_READY_FRAME_BYTES,
            );
            match first {
                Ok(Some(Frame::Ready(_))) => {
                    if events.send(Event::First(first, true)).is_err() {
                        return;
                    }
                }
                Ok(Some(Frame::Failure(_))) => {
                    let clean = at_end(&mut *stdout);
                    let _ = events.send(Event::First(first, clean));
                    return;
                }
                _ => {
                    let _ = events.send(Event::First(first, false));
                    return;
                }
            }
            let most = Direction::WorkerToParent.max_frame_bytes();
            let reply = wire::read_frame_within(
                &mut stdout,
                Direction::WorkerToParent,
                reply_limit.map_or(most, |limit| limit.min(most)),
            );
            let clean = matches!(reply, Ok(Some(_))) && at_end(&mut *stdout);
            let _ = events.send(Event::Reply(reply, clean));
        })
        .map(drop)
}

/// Whether `reader` is at end of file, with nothing more to read.
pub(crate) fn at_end(reader: &mut dyn Read) -> bool {
    let mut byte = [0];
    loop {
        match reader.read(&mut byte) {
            Ok(0) => return true,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            _ => return false,
        }
    }
}

/// Writes Hello, then the job once Ready has matched, then closes stdin. If
/// the attempt ends first, the job never comes and stdin closes anyway. The
/// platform first guards this thread's pipe writes: a worker that has died
/// must turn a write into an error, never a signal that ends Kettle.
fn spawn_writer(
    shared: Arc<Shared>,
    mut stdin: Box<dyn Write + Send>,
    hello: Vec<u8>,
    job: Receiver<Vec<u8>>,
) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("kettle-media-write".into())
        .spawn(move || {
            if shared.platform().guard_pipe_writes().is_err() {
                return;
            }
            if stdin
                .write_all(&hello)
                .and_then(|()| stdin.flush())
                .is_err()
            {
                return;
            }
            if let Ok(job) = job.recv() {
                let _ = stdin.write_all(&job).and_then(|()| stdin.flush());
            }
        })
        .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The worker job is encoded from a borrow; the frame path would clone the
    /// job, source and all, for every attempt.
    #[test]
    fn attempts_encode_the_job_without_cloning_it() {
        let source = include_str!("lifecycle.rs");
        let production = source.split("#[cfg(test)]").next().unwrap();
        assert!(production.contains("wire::encode_job(job)"));
        assert!(!production.contains("Frame::Job(job.clone())"));
    }
    use crate::client::{
        FileIdentity, MAX_STUCK_WORKERS, MediaAvailability, UnavailableCause, WorkerClient,
        WorkerPlatform,
    };
    use crate::{Canvas, Failure, PROTOCOL_VERSION, Ready, Source, Target, Theme, content_digest};
    use std::collections::VecDeque;
    use std::io::{PipeReader, PipeWriter};
    use std::path::Path;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const FAST: Budgets = Budgets {
        ready: Duration::from_millis(300),
        render: Some(Duration::from_millis(300)),
        cleanup: Duration::from_millis(50),
        footprint_limit: 64 * 1024 * 1024,
    };

    fn build_id() -> BuildId {
        BuildId::from_embedded("5.0.0", "ab12").unwrap()
    }

    fn job(bytes: usize) -> Job {
        Job {
            kind: JobKind::Raster,
            source: Source::Bytes(vec![7; bytes]),
            theme: Theme {
                background: [0; 4],
                foreground: [255; 4],
                palette: [[0; 4]; 16],
                accent: [0; 4],
                is_dark: true,
            },
            canvas: Canvas::Theme,
            target: Target {
                width: 1,
                height: 1,
                scale: 1.0,
                crop: None,
            },
            fallback_fonts: vec![],
        }
    }

    fn rendered() -> Rendered {
        Rendered {
            width: 1,
            height: 1,
            rgba: vec![255, 0, 0, 255],
            digest: content_digest(&[7], None).unwrap(),
            layout: crate::RenderLayout {
                source_width: 1.0,
                source_height: 1.0,
                image_in_target: crate::Crop {
                    x: 0,
                    y: 0,
                    width: 1,
                    height: 1,
                },
                result_in_target: crate::Crop {
                    x: 0,
                    y: 0,
                    width: 1,
                    height: 1,
                },
            },
            exact_source: None,
            source_text: vec![],
            fence_sources: vec![],
            fence_count: 0,
            fence_index: None,
            uncovered_scripts: vec![],
            warnings: vec![],
            video: None,
            page: None,
            animation: None,
        }
    }

    /// The fixture as a render of `kind`, its source with it when that
    /// kind is text.
    fn rendered_as(kind: MediaKind) -> Rendered {
        let mut rendered = rendered();
        if kind.exact_source_cap().is_some() {
            rendered.exact_source = Some("<svg/>".into());
        }
        rendered
    }

    fn frame(frame: &Frame) -> Vec<u8> {
        wire::encode(frame, Direction::WorkerToParent).unwrap()
    }

    fn ready(build_id: BuildId) -> Vec<u8> {
        frame(&Frame::Ready(Ready { build_id }))
    }

    fn failure(code: FailureCode) -> Vec<u8> {
        frame(&Frame::Failure(Failure { code }))
    }

    /// How a scripted worker behaves.
    #[derive(Clone)]
    struct Script {
        /// What it writes to stdout once it has read Hello.
        output: Vec<u8>,
        /// Whether it then closes stdout (it exits) or holds it open.
        closes: bool,
        /// How it exits by itself once stdout is closed, if it does.
        exits: Option<WorkerExit>,
        /// Whether a kill ends it.
        killable: bool,
        /// Whether it exits right after its output while something it
        /// started keeps stdout open (until its group is killed).
        exits_holding_stdout: bool,
        /// Whether it exits by itself, with `exits`, just as a kill is sent.
        exits_at_kill: bool,
        /// What measuring its memory says: bytes, or `None` for an error.
        footprint: Option<u64>,
        /// How long after closing stdout it exits.
        exit_delay: Duration,
        /// Whether it exits just as its memory is measured, so the
        /// measurement fails.
        exits_when_measured: bool,
    }

    impl Script {
        fn replies(output: Vec<u8>, exit: WorkerExit) -> Self {
            Self {
                output,
                closes: true,
                exits: Some(exit),
                killable: true,
                exits_holding_stdout: false,
                exits_at_kill: false,
                footprint: Some(1024 * 1024),
                exit_delay: Duration::ZERO,
                exits_when_measured: false,
            }
        }
        fn silent() -> Self {
            Self {
                output: vec![],
                closes: false,
                exits: None,
                killable: true,
                exits_holding_stdout: false,
                exits_at_kill: false,
                footprint: Some(1024 * 1024),
                exit_delay: Duration::ZERO,
                exits_when_measured: false,
            }
        }
        /// Writes `output` and exits with `exit`, leaving stdout open.
        fn exits_holding(output: Vec<u8>, exit: WorkerExit) -> Self {
            Self {
                exits: Some(exit),
                exits_holding_stdout: true,
                ..Self::silent_with(output)
            }
        }
    }

    struct FakeProcess {
        exits: Option<WorkerExit>,
        killable: bool,
        killed: Arc<(Mutex<bool>, std::sync::Condvar)>,
        done: Arc<Mutex<bool>>,
        kills: Arc<AtomicUsize>,
        /// For an unkillable worker: set once it finally exits.
        released: Arc<std::sync::atomic::AtomicBool>,
        reaped: Arc<AtomicUsize>,
        exits_at_kill: bool,
        footprint: Option<u64>,
        exits_when_measured: bool,
    }

    impl FakeProcess {
        /// What a group kill does to the script: whatever holds stdout lets
        /// go.
        fn free_stdout(&self) {
            *self.killed.0.lock().unwrap() = true;
            self.killed.1.notify_all();
        }
    }

    impl WorkerProcess for FakeProcess {
        fn try_wait(&mut self) -> std::io::Result<Option<WorkerExit>> {
            let killed = *self.killed.0.lock().unwrap();
            let exit = if (self.killable && killed)
                || (!self.killable && self.released.load(Ordering::SeqCst))
            {
                Some(WorkerExit::Signal(9))
            } else if *self.done.lock().unwrap() {
                // Reaping an exited worker kills its group first.
                self.free_stdout();
                self.exits
            } else {
                None
            };
            if exit.is_some() {
                self.reaped.fetch_add(1, Ordering::SeqCst);
            }
            Ok(exit)
        }
        fn footprint(&mut self) -> std::io::Result<u64> {
            if self.exits_when_measured {
                *self.done.lock().unwrap() = true;
                return Err(std::io::Error::other("it exited as it was measured"));
            }
            self.footprint
                .ok_or_else(|| std::io::Error::other("cannot measure"))
        }
        fn kill(&mut self) {
            if self.exits_at_kill {
                *self.done.lock().unwrap() = true;
            } else if self.killable {
                self.free_stdout();
            }
            self.kills.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[derive(Default)]
    struct Fake {
        scripts: Mutex<VecDeque<Script>>,
        spawns: AtomicUsize,
        kills: Arc<AtomicUsize>,
        /// How long each spawn and file check take, and how many spawns have
        /// begun.
        spawn_delay: Mutex<Duration>,
        /// Hold a counted spawn until the test lets the client have it.
        handover: Mutex<Option<Receiver<()>>>,
        inspect_delay: Mutex<Duration>,
        /// Cancelled as the file check ends, before its caller can look.
        cancel_on_inspect: Mutex<Option<RenderControl>>,
        spawn_calls: AtomicUsize,
        observed_jobs: Arc<AtomicUsize>,
        released: Arc<std::sync::atomic::AtomicBool>,
        reaped: Arc<AtomicUsize>,
        /// Threads that guarded their pipe writes, and writes from any other.
        guarded: Arc<Mutex<Vec<std::thread::ThreadId>>>,
        unguarded_writes: Arc<AtomicUsize>,
        writers: AtomicUsize,
    }

    /// The worker's stdin, counting writes from a thread that never guarded
    /// its pipe writes.
    struct CheckedStdin {
        inner: PipeWriter,
        guarded: Arc<Mutex<Vec<std::thread::ThreadId>>>,
        unguarded_writes: Arc<AtomicUsize>,
    }

    impl Write for CheckedStdin {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if !self
                .guarded
                .lock()
                .unwrap()
                .contains(&std::thread::current().id())
            {
                self.unguarded_writes.fetch_add(1, Ordering::SeqCst);
            }
            self.inner.write(bytes)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.inner.flush()
        }
    }

    impl Fake {
        fn new(scripts: Vec<Script>) -> Arc<Self> {
            Arc::new(Self {
                scripts: Mutex::new(scripts.into()),
                ..Self::default()
            })
        }
    }

    impl WorkerPlatform for Arc<Fake> {
        fn worker_path(&self) -> Result<&Path, UnavailableCause> {
            Ok(Path::new("/install/kettle-media-worker"))
        }
        fn inspect(&self, _: &Path) -> Result<FileIdentity, UnavailableCause> {
            let delay = *self.inspect_delay.lock().unwrap();
            std::thread::sleep(delay);
            if let Some(control) = self.cancel_on_inspect.lock().unwrap().take() {
                control.cancel();
            }
            Ok(FileIdentity {
                dev: 1,
                ino: 2,
                size: 3,
                mtime_seconds: 4,
                mtime_nanos: 5,
                ctime_seconds: 6,
                ctime_nanos: 7,
            })
        }
        fn verify(&self, _: &Path) -> Result<(), UnavailableCause> {
            Ok(())
        }
        fn guard_pipe_writes(&self) -> std::io::Result<()> {
            self.guarded
                .lock()
                .unwrap()
                .push(std::thread::current().id());
            self.writers.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn spawn(&self, _: &Path) -> std::io::Result<SpawnedWorker> {
            self.spawn_calls.fetch_add(1, Ordering::SeqCst);
            let delay = *self.spawn_delay.lock().unwrap();
            std::thread::sleep(delay);
            self.spawns.fetch_add(1, Ordering::SeqCst);
            if let Some(handover) = self.handover.lock().unwrap().take() {
                handover
                    .recv_timeout(Duration::from_secs(10))
                    .map_err(std::io::Error::other)?;
            }
            let script = self
                .scripts
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(Script::silent);
            let (stdin_reader, stdin_writer) = std::io::pipe()?;
            let (stdout_reader, stdout_writer) = std::io::pipe()?;
            let done = Arc::new(Mutex::new(false));
            let killed = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
            run_script(
                script.clone(),
                stdin_reader,
                stdout_writer,
                Arc::clone(&done),
                Arc::clone(&killed),
                Arc::clone(&self.observed_jobs),
            );
            Ok(SpawnedWorker {
                process: Box::new(FakeProcess {
                    exits: script.exits,
                    killable: script.killable,
                    killed,
                    done,
                    kills: Arc::clone(&self.kills),
                    released: Arc::clone(&self.released),
                    reaped: Arc::clone(&self.reaped),
                    exits_at_kill: script.exits_at_kill,
                    footprint: script.footprint,
                    exits_when_measured: script.exits_when_measured,
                }),
                stdin: Box::new(CheckedStdin {
                    inner: stdin_writer,
                    guarded: Arc::clone(&self.guarded),
                    unguarded_writes: Arc::clone(&self.unguarded_writes),
                }),
                stdout: Box::new(stdout_reader),
            })
        }
    }

    /// The worker's side: read Hello, write the script's output, then close
    /// stdout (and exit), or hold it open until killed, as a hung worker
    /// would. stdin is drained all the while.
    fn run_script(
        script: Script,
        mut stdin: PipeReader,
        mut stdout: PipeWriter,
        done: Arc<Mutex<bool>>,
        killed: Arc<(Mutex<bool>, std::sync::Condvar)>,
        observed_jobs: Arc<AtomicUsize>,
    ) {
        std::thread::spawn(move || {
            let hello = wire::read_frame(&mut stdin, Direction::ParentToWorker);
            if matches!(hello, Ok(Some(Frame::Hello(_)))) {
                let _ = stdout.write_all(&script.output);
            }
            std::thread::spawn(move || {
                while let Ok(Some(frame)) = wire::read_frame(&mut stdin, Direction::ParentToWorker)
                {
                    if matches!(frame, Frame::Job(_)) {
                        observed_jobs.fetch_add(1, Ordering::SeqCst);
                    }
                }
            });
            if script.closes {
                drop(stdout);
                std::thread::sleep(script.exit_delay);
                *done.lock().unwrap() = true;
            } else {
                if script.exits_holding_stdout {
                    *done.lock().unwrap() = true;
                }
                let (lock, changed) = &*killed;
                let mut killed = lock.lock().unwrap();
                while !*killed {
                    killed = changed.wait(killed).unwrap();
                }
                drop(stdout);
            }
        });
    }

    /// A client on `FAST` budgets, for a test that waits out a deadline. A
    /// test whose fake answers at once uses `prompt`: on a loaded runner the
    /// fake's threads can take longer than `FAST`'s 300 ms to run.
    fn client(fake: &Arc<Fake>) -> WorkerClient {
        WorkerClient::with(build_id(), Box::new(Arc::clone(fake)), FAST)
    }

    fn reply(parts: &[Vec<u8>]) -> Vec<u8> {
        parts.concat()
    }

    fn facts_request() -> crate::FileFactsRequest {
        crate::FileFactsRequest {
            generation: 7,
            source: Source::Path {
                path: crate::NativePath::from_path(&std::env::temp_dir().join("report.docx"))
                    .unwrap(),
                authorization: crate::Authorization::ExternalAttested(crate::ExternalAttested {
                    dev: 1,
                    ino: 2,
                }),
            },
        }
    }

    #[test]
    fn file_facts_require_the_requested_generation_and_clean_worker_exit() {
        for generation in [7, 8] {
            let expected = crate::FileFactsReply {
                generation,
                identity: Some(crate::PathIdentity {
                    dev: 1,
                    ino: 2,
                    size: 1234,
                    mtime_seconds: 3,
                    mtime_nanos: 4,
                }),
            };
            let output = reply(&[ready(build_id()), frame(&Frame::FileFactsReply(expected))]);
            let fake = Fake::new(vec![Script::replies(output, WorkerExit::Code(0))]);
            let result = client(&fake).file_facts(
                &facts_request(),
                &RenderControl::with_deadline(Instant::now() + Duration::from_secs(1)),
            );
            if generation == 7 {
                assert_eq!(result, Ok(expected));
            } else {
                assert_eq!(
                    result,
                    Err(crate::client::RenderError::Failure(
                        FailureCode::WorkerUnavailable
                    ))
                );
            }
            assert_eq!(fake.spawns.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn file_facts_kill_a_worker_that_never_answers() {
        let fake = Fake::new(vec![Script::silent_with(ready(build_id()))]);
        let result = client(&fake).file_facts(
            &facts_request(),
            &RenderControl::with_deadline(Instant::now() + Duration::from_millis(80)),
        );
        assert_eq!(
            result,
            Err(crate::client::RenderError::Failure(
                FailureCode::RenderTimeout
            ))
        );
        assert_eq!(fake.kills.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn auto_completion_returns_actual_content_kind_after_clean_worker_exit() {
        for kind in [MediaKind::Raster, MediaKind::Svg] {
            let output = reply(&[
                ready(build_id()),
                frame(&Frame::DetectedRendered {
                    kind,
                    rendered: rendered_as(kind),
                }),
            ]);
            let fake = Fake::new(vec![Script::replies(output, WorkerExit::Code(0))]);
            let mut job = job(1);
            job.kind = JobKind::Auto;
            let output = client(&fake)
                .render_media_with_control(
                    &job,
                    &RenderControl::with_deadline(Instant::now() + Duration::from_secs(1)),
                )
                .unwrap();
            assert_eq!(output.kind, kind);
            assert_eq!(output.rendered, rendered_as(kind));
            assert_eq!(fake.spawns.load(Ordering::SeqCst), 1);
            assert!(fake.reaped.load(Ordering::SeqCst) >= 1);
        }
    }

    #[test]
    fn auto_cannot_succeed_with_an_untyped_legacy_reply() {
        let output = reply(&[ready(build_id()), frame(&Frame::Rendered(rendered()))]);
        let fake = Fake::new(vec![Script::replies(output, WorkerExit::Code(0))]);
        let mut job = job(1);
        job.kind = JobKind::Auto;
        assert_eq!(
            prompt(&fake).render(&job),
            Err(FailureCode::WorkerUnavailable)
        );
        assert_eq!(fake.spawns.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn raster_replies_match_the_requested_poster_or_animation() {
        let thumbnail = JobKind::CachedThumbnail(crate::ThumbnailOf {
            uri_sha256: [0; 32],
            mtime_seconds: 0,
            mtime_nanos: 0,
        });
        let mut poster = rendered();
        poster.animation = Some(Animation::Available);
        let mut sheet = rendered();
        sheet.width = 2;
        sheet.layout.result_in_target.width = 2;
        sheet.rgba.resize(8, 0);
        sheet.animation = Some(Animation::Frames(crate::AnimationFrames {
            columns: 2,
            ends_us: vec![1, 2],
            plays: 0,
        }));
        for typed in [false, true] {
            for (kind, still, available, frames) in [
                (JobKind::Raster, true, true, false),
                (JobKind::Auto, typed, typed, false),
                (thumbnail, true, false, false),
                (JobKind::Animation, false, false, true),
            ] {
                let mut job = job(1);
                job.kind = kind;
                for (result, accepted) in
                    [(&rendered(), still), (&poster, available), (&sheet, frames)]
                {
                    let response = if typed {
                        Frame::DetectedRendered {
                            kind: MediaKind::Raster,
                            rendered: result.clone(),
                        }
                    } else {
                        Frame::Rendered(result.clone())
                    };
                    let output = reply(&[ready(build_id()), frame(&response)]);
                    let fake = Fake::new(vec![Script::replies(output, WorkerExit::Code(0))]);
                    assert_eq!(
                        prompt(&fake).render(&job),
                        accepted
                            .then(|| result.clone())
                            .ok_or(FailureCode::WorkerUnavailable),
                        "{kind:?} {response:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn document_replies_match_the_requested_selection() {
        use JobKind::{Auto, MarkdownDiagrams, MarkdownPage, PdfPage};
        use MediaKind::{Markdown, Pdf};
        let mut page = rendered_as(Markdown);
        let mut diagram = rendered_as(Markdown);
        diagram.fence_sources = vec!["graph TD".into(), "graph LR".into()];
        diagram.fence_count = 2;
        let mut pdf = rendered_as(Pdf);
        for index in [1, 0] {
            page.page = Some(crate::PageOf {
                index: u32::from(index),
                count: 2,
            });
            pdf.page = page.page;
            diagram.fence_index = Some(index);
            for (kind, media, response, accepted) in [
                (Auto, Markdown, &page, index == 0),
                (Auto, Markdown, &diagram, index == 0),
                (Auto, Pdf, &pdf, index == 0),
                (PdfPage { index: 1 }, Pdf, &pdf, index == 1),
                (MarkdownPage { index: 1 }, Markdown, &page, index == 1),
                (
                    MarkdownDiagrams { index: 1 },
                    Markdown,
                    &diagram,
                    index == 1,
                ),
                (MarkdownPage { index }, Markdown, &diagram, false),
                (MarkdownDiagrams { index }, Markdown, &page, false),
            ] {
                let frame_out = if kind == Auto {
                    Frame::DetectedRendered {
                        kind: media,
                        rendered: response.clone(),
                    }
                } else {
                    Frame::Rendered(response.clone())
                };
                let output = reply(&[ready(build_id()), frame(&frame_out)]);
                let fake = Fake::new(vec![Script::replies(output, WorkerExit::Code(0))]);
                let request = Job { kind, ..job(1) };
                assert_eq!(
                    prompt(&fake).render(&request).is_ok(),
                    accepted,
                    "{kind:?} {frame_out:?}"
                );
            }
        }
    }

    #[test]
    fn a_typed_reply_cannot_change_an_explicitly_requested_kind() {
        let output = reply(&[
            ready(build_id()),
            frame(&Frame::DetectedRendered {
                kind: MediaKind::Svg,
                rendered: rendered_as(MediaKind::Svg),
            }),
        ]);
        let fake = Fake::new(vec![Script::replies(output, WorkerExit::Code(0))]);
        assert_eq!(
            prompt(&fake).render(&job(1)),
            Err(FailureCode::WorkerUnavailable)
        );
        assert_eq!(fake.spawns.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn ready_requires_exact_build() {
        let other = BuildId::from_embedded("5.0.0", "cd34").unwrap();
        let fake = Fake::new(vec![Script::silent_with(ready(other))]);
        assert_eq!(
            prompt(&fake).render(&job(1)),
            Err(FailureCode::RestartRequired)
        );
        // Skew is never retried.
        assert_eq!(fake.spawns.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_reply_counts_once_the_worker_exits_cleanly() {
        let output = reply(&[ready(build_id()), frame(&Frame::Rendered(rendered()))]);
        let fake = Fake::new(vec![Script::replies(output, WorkerExit::Code(0))]);
        assert_eq!(prompt(&fake).render(&job(1)), Ok(rendered()));
    }

    fn reaped_worker(shared: &Arc<Shared>, exit: WorkerExit) -> Running<'_> {
        let now = Instant::now();
        Running {
            memory: None,
            process: None,
            exited: Some((exit, now - FAST.cleanup - TICK)),
            next_sample: now + TICK,
            shared,
            budgets: FAST,
            control: None,
        }
    }

    #[test]
    fn a_queued_reply_survives_the_exit_grace_period() {
        let fake = Fake::new(vec![]);
        let client = client(&fake);
        for (exit, expected) in [
            (WorkerExit::Code(0), Ok(rendered())),
            (WorkerExit::Signal(6), Err(FailureCode::RenderResource)),
        ] {
            let mut worker = reaped_worker(&client.shared, exit);
            let (events, received) = mpsc::channel();
            events
                .send(Event::Reply(Ok(Some(Frame::Rendered(rendered()))), true))
                .unwrap();
            // The reader queued the reply while the caller was descheduled
            // past the exit grace period, but inside the render deadline.
            let result = match worker.next(&received, Instant::now() + FAST.ready, None) {
                Ok(Event::Reply(Ok(Some(Frame::Rendered(rendered))), true)) => {
                    stop_rendered(&mut worker, Work::Render(&job(1)), None, rendered)
                        .map(|output| output.rendered)
                }
                _ => Err(worker.stop_failure()),
            };
            assert_eq!(result, expected, "{exit:?}");
        }
    }

    #[test]
    fn the_exit_grace_period_does_not_wait_for_missing_events() {
        let fake = Fake::new(vec![]);
        let client = client(&fake);
        let mut worker = reaped_worker(&client.shared, WorkerExit::Code(0));
        let (_events, received) = mpsc::channel::<Event>();
        assert!(matches!(
            worker.next(&received, Instant::now() + FAST.ready, None),
            Err(Wait::Timeout)
        ));
    }

    #[test]
    fn exit_grace_keeps_deadlines_and_cancellation() {
        let fake = Fake::new(vec![]);
        let client = client(&fake);
        for cancelled in [false, true] {
            let mut worker = reaped_worker(&client.shared, WorkerExit::Code(0));
            let (events, received) = mpsc::channel();
            events.send(()).unwrap();
            let control = RenderControl::default();
            let until = if cancelled {
                control.cancel();
                Instant::now() + FAST.ready
            } else {
                Instant::now()
            };
            let result = worker.next(&received, until, Some(&control));
            if cancelled {
                assert!(matches!(result, Err(Wait::Interrupted)));
            } else {
                assert!(matches!(result, Err(Wait::Timeout)));
            }
            assert_eq!(received.try_recv(), Ok(()));
        }
    }

    #[test]
    fn complete_reply_before_crash_is_discarded() {
        let output = reply(&[ready(build_id()), frame(&Frame::Rendered(rendered()))]);
        for (exit, expected) in [
            (WorkerExit::Signal(6), FailureCode::RenderResource),
            (WorkerExit::Code(1), FailureCode::WorkerUnavailable),
        ] {
            let fake = Fake::new(vec![Script::replies(output.clone(), exit)]);
            assert_eq!(prompt(&fake).render(&job(1)), Err(expected), "{exit:?}");
        }
    }

    #[test]
    fn extra_frame_or_trailing_output_is_rejected() {
        let rendered = frame(&Frame::Rendered(rendered()));
        for extra in [failure(FailureCode::BadParams), vec![0]] {
            let output = reply(&[ready(build_id()), rendered.clone(), extra]);
            let fake = Fake::new(vec![Script::replies(output, WorkerExit::Code(0))]);
            assert_eq!(
                prompt(&fake).render(&job(1)),
                Err(FailureCode::WorkerUnavailable)
            );
        }
        // A second Ready where the reply belongs.
        let output = reply(&[ready(build_id()), ready(build_id())]);
        let fake = Fake::new(vec![Script::replies(output, WorkerExit::Code(0))]);
        assert_eq!(
            prompt(&fake).render(&job(1)),
            Err(FailureCode::WorkerUnavailable)
        );
    }

    #[test]
    fn oversize_header_allocates_no_payload() {
        // A Ready header claiming 50 MB: refused from the header alone, at
        // once, without waiting for (or allocating) a payload.
        let mut header = ready(build_id())[..wire::HEADER_BYTES].to_vec();
        header[7..11].copy_from_slice(&50_000_000u32.to_le_bytes());
        let fake = Fake::new(vec![Script::silent_with(header)]);
        let started = Instant::now();
        assert_eq!(
            prompt(&fake).render(&job(1)),
            Err(FailureCode::WorkerUnavailable)
        );
        assert!(started.elapsed() < PROMPT.ready, "{:?}", started.elapsed());
    }

    #[test]
    fn worker_refusals_keep_only_worker_codes() {
        // (code, as the reply, at startup)
        for (code, as_reply, at_startup) in [
            (
                FailureCode::UnsupportedMedia,
                FailureCode::UnsupportedMedia,
                FailureCode::WorkerUnavailable,
            ),
            (
                FailureCode::PdfPasswordRequired,
                FailureCode::PdfPasswordRequired,
                FailureCode::WorkerUnavailable,
            ),
            (
                FailureCode::UnknownMethod,
                FailureCode::UnknownMethod,
                FailureCode::UnknownMethod,
            ),
            (
                FailureCode::RestartRequired,
                FailureCode::RestartRequired,
                FailureCode::RestartRequired,
            ),
            (
                FailureCode::DisplayDisabled,
                FailureCode::WorkerUnavailable,
                FailureCode::WorkerUnavailable,
            ),
            // A video's container, codec, decoder and sandbox are the
            // worker's to report, in a reply.
            (
                FailureCode::UnsupportedContainer,
                FailureCode::UnsupportedContainer,
                FailureCode::WorkerUnavailable,
            ),
            (
                FailureCode::CodecUnavailable,
                FailureCode::CodecUnavailable,
                FailureCode::WorkerUnavailable,
            ),
            (
                FailureCode::BackendUnavailable,
                FailureCode::BackendUnavailable,
                FailureCode::WorkerUnavailable,
            ),
            (
                FailureCode::SandboxUnavailable,
                FailureCode::SandboxUnavailable,
                FailureCode::WorkerUnavailable,
            ),
            (
                FailureCode::Busy,
                FailureCode::WorkerUnavailable,
                FailureCode::WorkerUnavailable,
            ),
            (
                FailureCode::OverBudget,
                FailureCode::WorkerUnavailable,
                FailureCode::WorkerUnavailable,
            ),
            (
                FailureCode::ReadOnly,
                FailureCode::WorkerUnavailable,
                FailureCode::WorkerUnavailable,
            ),
        ] {
            let fake = Fake::new(vec![
                Script::replies(failure(code), WorkerExit::Code(9)),
                Script::replies(
                    reply(&[ready(build_id()), failure(code)]),
                    WorkerExit::Code(0),
                ),
            ]);
            let client = prompt(&fake);
            assert_eq!(
                client.render(&job(1)),
                Err(at_startup),
                "{code:?} at startup"
            );
            assert_eq!(
                client.render(&job(1)),
                Err(as_reply),
                "{code:?} as the reply"
            );
        }
    }

    #[test]
    fn startup_refusals_must_end_cleanly() {
        for (script, expected) in [
            // More after the refusal.
            (
                Script::replies(
                    reply(&[failure(FailureCode::RestartRequired), vec![0]]),
                    WorkerExit::Code(0),
                ),
                FailureCode::WorkerUnavailable,
            ),
            // A refusal, then a crash rather than an exit.
            (
                Script::replies(failure(FailureCode::RestartRequired), WorkerExit::Signal(6)),
                FailureCode::RenderResource,
            ),
        ] {
            let fake = Fake::new(vec![script]);
            assert_eq!(prompt(&fake).render(&job(1)), Err(expected));
        }
    }

    #[test]
    fn an_exit_is_seen_while_something_holds_stdout() {
        // The worker exits 9 at startup, or crashes after Ready, while a
        // child it started keeps stdout open: the exit decides, at once,
        // with no retry.
        for (script, expected) in [
            (
                Script::exits_holding(vec![], WorkerExit::Code(9)),
                FailureCode::RestartRequired,
            ),
            (
                Script::exits_holding(ready(build_id()), WorkerExit::Signal(11)),
                FailureCode::RenderResource,
            ),
        ] {
            let fake = Fake::new(vec![script]);
            let started = Instant::now();
            assert_eq!(prompt(&fake).render(&job(1)), Err(expected));
            assert!(started.elapsed() < PROMPT.ready, "{:?}", started.elapsed());
            assert_eq!(fake.spawns.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn a_spawn_that_hangs_is_bounded() {
        let fake = Fake::new(vec![Script::silent()]);
        *fake.spawn_delay.lock().unwrap() = FAST.ready * 3;
        let started = Instant::now();
        assert_eq!(
            client(&fake).render(&job(1)),
            Err(FailureCode::RenderTimeout)
        );
        assert!(
            started.elapsed() < FAST.ready * 2,
            "{:?}",
            started.elapsed()
        );
        // The worker that finally starts is killed by the helper.
        let deadline = Instant::now() + Duration::from_secs(10);
        while fake.kills.load(Ordering::SeqCst) == 0 {
            assert!(
                Instant::now() < deadline,
                "the late worker was never killed"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_spawn_still_hanging_blocks_the_next() {
        let output = reply(&[ready(build_id()), frame(&Frame::Rendered(rendered()))]);
        let fake = Fake::new(vec![
            Script::silent(),
            Script::replies(output, WorkerExit::Code(0)),
        ]);
        *fake.spawn_delay.lock().unwrap() = FAST.ready * 3;
        let client = client(&fake);
        assert_eq!(client.render(&job(1)), Err(FailureCode::RenderTimeout));
        // The first start is still hung: no second one begins.
        assert_eq!(client.render(&job(1)), Err(FailureCode::WorkerUnavailable));
        assert_eq!(fake.spawn_calls.load(Ordering::SeqCst), 1);
        // Once it returns (and its worker is killed), starts resume.
        let deadline = Instant::now() + Duration::from_secs(10);
        while fake.kills.load(Ordering::SeqCst) == 0 {
            assert!(
                Instant::now() < deadline,
                "the late worker was never killed"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        *fake.spawn_delay.lock().unwrap() = Duration::ZERO;
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match client.render(&job(1)) {
                Ok(result) => {
                    assert_eq!(result, rendered());
                    break;
                }
                Err(FailureCode::WorkerUnavailable) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn an_exit_as_the_startup_deadline_passes_is_its_own_answer() {
        // Silent until the deadline, then it exits 9 by itself just as the
        // kill goes out: another build, not a cold start to retry.
        let script = Script {
            exits: Some(WorkerExit::Code(9)),
            exits_at_kill: true,
            ..Script::silent()
        };
        let fake = Fake::new(vec![script]);
        assert_eq!(
            client(&fake).render(&job(1)),
            Err(FailureCode::RestartRequired)
        );
        assert_eq!(fake.spawns.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_check_that_hangs_is_bounded() {
        let fake = Fake::new(vec![Script::silent()]);
        *fake.inspect_delay.lock().unwrap() = FAST.ready * 3;
        let client = client(&fake);
        let started = Instant::now();
        assert_eq!(client.render(&job(1)), Err(FailureCode::RenderTimeout));
        assert!(
            started.elapsed() < FAST.ready * 2,
            "{:?}",
            started.elapsed()
        );
        // Still hung: the next render starts no second check.
        assert_eq!(client.render(&job(1)), Err(FailureCode::WorkerUnavailable));
        assert!(
            started.elapsed() < FAST.ready * 2,
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_crash_as_the_reply_deadline_passes_is_its_own_answer() {
        let script = Script {
            exits: Some(WorkerExit::Signal(11)),
            exits_at_kill: true,
            ..Script::silent_with(ready(build_id()))
        };
        let fake = Fake::new(vec![script]);
        assert_eq!(
            client(&fake).render(&job(1)),
            Err(FailureCode::RenderResource)
        );
    }

    #[test]
    fn no_start_once_the_stuck_limit_is_reached() {
        // As a late start's cleanup leaves it: the limit reached, and no late
        // start outstanding. The start itself refuses, whatever the caller
        // read earlier.
        let fake = Fake::new(vec![Script::silent()]);
        let client = client(&fake);
        client
            .shared
            .stuck
            .store(MAX_STUCK_WORKERS, Ordering::SeqCst);
        assert_eq!(
            spawn_within(&client.shared, Instant::now() + FAST.ready, FAST, None).err(),
            Some(FailureCode::WorkerUnavailable)
        );
        assert_eq!(fake.spawn_calls.load(Ordering::SeqCst), 0);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn paired_workers_share_the_footprint_limit_and_retire_accounting() {
        let fake = Fake::new(vec![Script::silent()]);
        let client = client(&fake);
        let spawned = fake.spawn(std::path::Path::new("/worker")).unwrap();
        let own = Arc::new(AtomicU64::new(0));
        let peer = Arc::new(AtomicU64::new(FAST.footprint_limit));
        let mut worker = Running::new(spawned.process, &client.shared, FAST)
            .with_memory([Arc::clone(&own), Arc::clone(&peer)]);
        assert!(matches!(worker.measure(), Err(Wait::OverFootprint)));
        assert_eq!(own.load(Ordering::Acquire), 1024 * 1024);
        peer.store(FAST.footprint_limit - 1024 * 1024, Ordering::Release);
        assert!(worker.measure().is_ok(), "exact aggregate limit is allowed");
        drop(worker);
        assert_eq!(own.load(Ordering::Acquire), 0);
        assert_eq!(fake.kills.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn aggregate_footprint_kills_group() {
        let over = Some(FAST.footprint_limit + 1);
        // Before Ready, and while rendering after it: killed, never retried.
        for script in [
            Script {
                footprint: over,
                ..Script::silent()
            },
            Script {
                footprint: over,
                ..Script::silent_with(ready(build_id()))
            },
        ] {
            let fake = Fake::new(vec![script]);
            let started = Instant::now();
            assert_eq!(
                prompt(&fake).render(&job(1)),
                Err(FailureCode::RenderResource)
            );
            assert!(started.elapsed() < PROMPT.ready, "{:?}", started.elapsed());
            assert_eq!(fake.spawns.load(Ordering::SeqCst), 1);
            assert_eq!(fake.kills.load(Ordering::SeqCst), 1);
        }
        // At the limit is allowed: sampled at it for a whole deadline, the
        // worker ends by the deadline, not the limit.
        let fake = Fake::new(vec![Script {
            footprint: Some(FAST.footprint_limit),
            ..Script::silent_with(ready(build_id()))
        }]);
        assert_eq!(
            client(&fake).render(&job(1)),
            Err(FailureCode::RenderTimeout)
        );
    }

    #[test]
    fn the_limit_holds_while_a_replying_worker_exits() {
        // A full reply and a clean end, then over the limit on its way out
        // before exiting 0 inside the cleanup budget: not a success.
        // Several sampling ticks fit inside its exit, however the earlier
        // samples fell.
        let budgets = Budgets {
            cleanup: Duration::from_millis(500),
            ..FAST
        };
        let output = reply(&[ready(build_id()), frame(&Frame::Rendered(rendered()))]);
        let fake = Fake::new(vec![Script {
            footprint: Some(FAST.footprint_limit + 1),
            exit_delay: Duration::from_millis(300),
            ..Script::replies(output, WorkerExit::Code(0))
        }]);
        let client = WorkerClient::with(build_id(), Box::new(Arc::clone(&fake)), budgets);
        assert_eq!(client.render(&job(1)), Err(FailureCode::RenderResource));
    }

    #[test]
    fn an_exit_seen_while_measuring_keeps_the_reply() {
        // After a complete reply, the worker exits 0 just as a measurement
        // runs, so the measurement fails but sees the exit: the reply stands.
        let output = reply(&[ready(build_id()), frame(&Frame::Rendered(rendered()))]);
        let fake = Fake::new(vec![Script {
            exit_delay: Duration::from_secs(10),
            exits_when_measured: true,
            ..Script::replies(output, WorkerExit::Code(0))
        }]);
        assert_eq!(prompt(&fake).render(&job(1)), Ok(rendered()));
    }

    #[test]
    fn a_kill_after_a_seen_exit_keeps_that_exit() {
        // However a stop ends, a worker whose own exit was already seen and
        // reaped reports that exit, not a kill.
        let fake = Fake::new(vec![Script::replies(vec![], WorkerExit::Code(0))]);
        let shared = Arc::clone(&client(&fake).shared);
        let spawned = fake.spawn(Path::new("/w")).unwrap();
        let mut worker = Running::new(spawned.process, &shared, FAST);
        drop(spawned.stdin);
        let deadline = Instant::now() + Duration::from_secs(10);
        while worker.own_exit().is_none() {
            assert!(Instant::now() < deadline, "the exit was never seen");
            worker.look();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(
            worker.kill(),
            Stopped::Exited(WorkerExit::Code(0))
        ));
    }

    #[test]
    fn a_probe_failure_survives_a_clean_exit_during_cleanup() {
        struct ExitsAfterProbe {
            waits: usize,
            reaped: Arc<AtomicUsize>,
        }

        impl WorkerProcess for ExitsAfterProbe {
            fn try_wait(&mut self) -> std::io::Result<Option<WorkerExit>> {
                self.waits += 1;
                if self.waits < 3 {
                    Ok(None)
                } else {
                    self.reaped.fetch_add(1, Ordering::SeqCst);
                    Ok(Some(WorkerExit::Code(0)))
                }
            }

            fn footprint(&mut self) -> std::io::Result<u64> {
                assert_eq!(self.waits, 1);
                Err(std::io::Error::other("cannot measure"))
            }

            fn kill(&mut self) {
                panic!("the worker already exited");
            }
        }

        let fake = Fake::new(vec![]);
        let client = client(&fake);
        let reaped = Arc::new(AtomicUsize::new(0));
        let process = Box::new(ExitsAfterProbe {
            waits: 0,
            reaped: Arc::clone(&reaped),
        });
        let mut worker = Running::new(process, &client.shared, FAST);
        worker.next_sample = Instant::now();
        assert_eq!(
            stop_rendered(&mut worker, Work::Render(&job(1)), None, rendered())
                .map(|output| output.rendered),
            Err(FailureCode::WorkerUnavailable)
        );
        assert_eq!(reaped.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn footprint_probe_failure_fails_closed() {
        let fake = Fake::new(vec![Script {
            footprint: None,
            ..Script::silent_with(ready(build_id()))
        }]);
        assert_eq!(
            client(&fake).render(&job(1)),
            Err(FailureCode::WorkerUnavailable)
        );
        assert_eq!(fake.kills.load(Ordering::SeqCst), 1);
        assert_eq!(fake.spawns.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn pipe_writes_are_guarded_before_the_first_write() {
        let output = reply(&[ready(build_id()), frame(&Frame::Rendered(rendered()))]);
        let fake = Fake::new(vec![Script::replies(output, WorkerExit::Code(0))]);
        assert_eq!(prompt(&fake).render(&job(1)), Ok(rendered()));
        assert_eq!(fake.guarded.lock().unwrap().len(), 1);
        assert_eq!(fake.unguarded_writes.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn startup_timeout_retries_once() {
        let fake = Fake::new(vec![Script::silent(), Script::silent()]);
        let started = Instant::now();
        assert_eq!(
            client(&fake).render(&job(1)),
            Err(FailureCode::RenderTimeout)
        );
        assert_eq!(fake.spawns.load(Ordering::SeqCst), 2);
        assert!(started.elapsed() >= FAST.ready * 2);
        // A second worker that answers is used.
        let output = reply(&[ready(build_id()), frame(&Frame::Rendered(rendered()))]);
        let fake = Fake::new(vec![
            Script::silent(),
            Script::replies(output, WorkerExit::Code(0)),
        ]);
        assert_eq!(client(&fake).render(&job(1)), Ok(rendered()));
    }

    #[test]
    fn identity_failure_never_retries() {
        // A worker that exits 9 at startup (another build), and one that
        // dies before Ready, are each tried once.
        for (exit, expected) in [
            (WorkerExit::Code(9), FailureCode::RestartRequired),
            (WorkerExit::Code(8), FailureCode::WorkerUnavailable),
            (WorkerExit::Signal(11), FailureCode::RenderResource),
        ] {
            let fake = Fake::new(vec![Script::replies(vec![], exit)]);
            assert_eq!(prompt(&fake).render(&job(1)), Err(expected), "{exit:?}");
            assert_eq!(fake.spawns.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn no_render_retry_after_ready() {
        // Ready, then silence: the job's deadline, once.
        let fake = Fake::new(vec![Script::silent_with(ready(build_id()))]);
        let started = Instant::now();
        assert_eq!(
            client(&fake).render(&job(1)),
            Err(FailureCode::RenderTimeout)
        );
        assert_eq!(fake.spawns.load(Ordering::SeqCst), 1);
        assert!(started.elapsed() < FAST.ready + FAST.render.unwrap() * 2);
    }

    #[test]
    fn partial_stdout_is_deadline_bounded() {
        let whole = frame(&Frame::Rendered(rendered()));
        let output = reply(&[ready(build_id()), whole[..whole.len() / 2].to_vec()]);
        let fake = Fake::new(vec![Script::silent_with(output)]);
        assert_eq!(
            client(&fake).render(&job(1)),
            Err(FailureCode::RenderTimeout)
        );
        assert_eq!(fake.kills.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn expired_cleanup_budget_polls_only_once() {
        struct NeverExits(usize);

        impl WorkerProcess for NeverExits {
            fn try_wait(&mut self) -> std::io::Result<Option<WorkerExit>> {
                self.0 += 1;
                Ok(None)
            }
            fn footprint(&mut self) -> std::io::Result<u64> {
                Ok(0)
            }
            fn kill(&mut self) {}
        }

        let mut process = NeverExits(0);
        assert_eq!(poll(&mut process, Duration::ZERO), None);
        assert_eq!(process.0, 1);
    }

    #[test]
    fn unreapable_child_abandons_without_hanging_shutdown() {
        let unkillable = Script {
            killable: false,
            ..Script::silent()
        };
        let fake = Fake::new(vec![unkillable.clone(), unkillable]);
        let (finished, completion) = mpsc::channel();
        let scenario = std::thread::spawn(move || {
            let client = client(&fake);
            // Never ready, and it will not die: cleanup abandons it without
            // retrying, then a second abandoned child disables media.
            assert_eq!(client.render(&job(1)), Err(FailureCode::RenderTimeout));
            assert_eq!(fake.spawns.load(Ordering::SeqCst), 1);
            assert_eq!(fake.kills.load(Ordering::SeqCst), 1);
            assert_eq!(client.shared.abandoned_count(), 1);
            assert_ne!(
                client.availability(),
                MediaAvailability::Unavailable(UnavailableCause::StuckWorkers)
            );
            second_abandoned_child_disables_media(&client, &fake);
            assert_eq!(fake.kills.load(Ordering::SeqCst), 2);
            finished.send(()).unwrap();
        });
        // The real startup/cleanup budgets remain FAST. This outer watchdog
        // allows CI scheduling delays while still detecting a hanging scenario.
        if matches!(
            completion.recv_timeout(Duration::from_secs(5)),
            Err(RecvTimeoutError::Timeout)
        ) {
            panic!("stuck-worker scenario did not finish within its 5 s watchdog");
        }
        if let Err(payload) = scenario.join() {
            std::panic::resume_unwind(payload);
        }
    }

    /// The second stuck worker turns media off: nothing more is started.
    /// Both are still reaped once they finally exit.
    fn second_abandoned_child_disables_media(client: &WorkerClient, fake: &Arc<Fake>) {
        assert_eq!(client.render(&job(1)), Err(FailureCode::RenderTimeout));
        assert_eq!(
            client.availability(),
            MediaAvailability::Unavailable(UnavailableCause::StuckWorkers)
        );
        assert_eq!(client.render(&job(1)), Err(FailureCode::WorkerUnavailable));
        assert_eq!(fake.spawns.load(Ordering::SeqCst), MAX_STUCK_WORKERS);
        assert_eq!(client.shared.abandoned_count(), 2);
        fake.released.store(true, Ordering::SeqCst);
        client.availability();
        assert_eq!(client.shared.abandoned_count(), 0);
        assert_eq!(fake.reaped.load(Ordering::SeqCst), 2);
        // Media stays off for the life of the process.
        assert_eq!(
            client.availability(),
            MediaAvailability::Unavailable(UnavailableCause::StuckWorkers)
        );
    }

    #[test]
    fn exits_name_their_failures() {
        assert_eq!(
            exit_failure(WorkerExit::Code(4)),
            FailureCode::RenderTimeout
        );
        assert_eq!(
            exit_failure(WorkerExit::Code(9)),
            FailureCode::RestartRequired
        );
        assert_eq!(
            exit_failure(WorkerExit::Signal(24)),
            FailureCode::RenderResource
        );
        assert_eq!(
            exit_failure(WorkerExit::Code(0)),
            FailureCode::WorkerUnavailable
        );
        assert_eq!(
            exit_failure(WorkerExit::Code(2)),
            FailureCode::WorkerUnavailable
        );
        assert_eq!(
            exit_failure(WorkerExit::Lost),
            FailureCode::WorkerUnavailable
        );
    }

    #[test]
    fn production_budgets_match_the_plan() {
        let budgets = Budgets::PRODUCTION;
        assert_eq!(budgets.ready, Duration::from_secs(5));
        assert_eq!(
            budgets.render_deadline(JobKind::Raster),
            Duration::from_secs(2)
        );
        assert_eq!(
            budgets.render_deadline(JobKind::Svg),
            Duration::from_secs(3)
        );
        // An Auto job may turn out to be SVG, so the parent waits as long.
        assert_eq!(
            budgets.render_deadline(JobKind::Auto),
            Duration::from_secs(3)
        );
        assert_eq!(budgets.cleanup, Duration::from_millis(250));
        assert_eq!(budgets.footprint_limit, 768 * 1024 * 1024);
        let _ = PROTOCOL_VERSION;
    }

    /// Budgets no test waits out: a job that ends while a test runs ended
    /// because it was cancelled, not because a deadline passed.
    /// Deadlines an answer given at once beats on any runner, and one that
    /// waits for a deadline does not.
    const PROMPT: Budgets = Budgets {
        ready: Duration::from_secs(5),
        render: Some(Duration::from_secs(5)),
        ..FAST
    };

    fn prompt(fake: &Arc<Fake>) -> WorkerClient {
        WorkerClient::with(build_id(), Box::new(Arc::clone(fake)), PROMPT)
    }

    const PATIENT: Budgets = Budgets {
        ready: Duration::from_secs(60),
        render: Some(Duration::from_secs(60)),
        ..FAST
    };

    fn patient(fake: &Arc<Fake>) -> WorkerClient {
        WorkerClient::with(build_id(), Box::new(Arc::clone(fake)), PATIENT)
    }

    /// `rendering`'s result, which cancellation must bring within seconds.
    fn promptly<T>(rendering: std::thread::ScopedJoinHandle<'_, T>) -> T {
        let until = Instant::now() + Duration::from_secs(5);
        while !rendering.is_finished() {
            assert!(Instant::now() < until, "cancelling did not end the job");
            std::thread::sleep(Duration::from_millis(2));
        }
        rendering.join().unwrap()
    }

    fn wait_for_count(counter: &AtomicUsize, count: usize) {
        let until = Instant::now() + Duration::from_secs(10);
        while counter.load(Ordering::SeqCst) < count {
            assert!(
                Instant::now() < until,
                "worker fixture did not reach count {count}"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn cancelled_or_expired_before_admission_never_starts_a_worker() {
        use crate::client::RenderError;
        let fake = Fake::new(vec![Script::silent()]);
        let client = client(&fake);
        let cancelled = RenderControl::default();
        cancelled.cancel();
        assert_eq!(
            client.render_with_control(&job(1), &cancelled),
            Err(RenderError::Cancelled)
        );
        let expired = RenderControl::with_deadline(Instant::now());
        assert_eq!(
            client.render_with_control(&job(1), &expired),
            Err(RenderError::Failure(FailureCode::RenderTimeout))
        );
        assert_eq!(fake.spawn_calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn cancellation_before_ready_kills_reaps_and_does_not_retry() {
        use crate::client::RenderError;
        let fake = Fake::new(vec![Script::silent()]);
        let client = patient(&fake);
        let control = RenderControl::default();
        std::thread::scope(|scope| {
            let rendering = scope.spawn(|| client.render_with_control(&job(1), &control));
            wait_for_count(&fake.spawns, 1);
            control.cancel();
            assert_eq!(promptly(rendering), Err(RenderError::Cancelled));
        });
        assert_eq!(fake.spawns.load(Ordering::SeqCst), 1);
        assert_eq!(fake.observed_jobs.load(Ordering::SeqCst), 0);
        assert_eq!(fake.kills.load(Ordering::SeqCst), 1);
        assert_eq!(fake.reaped.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn cancellation_after_ready_kills_and_reaps_the_running_job() {
        use crate::client::RenderError;
        let fake = Fake::new(vec![Script::silent_with(ready(build_id()))]);
        let client = patient(&fake);
        let control = RenderControl::default();
        std::thread::scope(|scope| {
            let rendering = scope.spawn(|| client.render_with_control(&job(1), &control));
            wait_for_count(&fake.observed_jobs, 1);
            control.cancel();
            assert_eq!(promptly(rendering), Err(RenderError::Cancelled));
        });
        assert_eq!(fake.spawns.load(Ordering::SeqCst), 1);
        assert_eq!(fake.kills.load(Ordering::SeqCst), 1);
        assert_eq!(fake.reaped.load(Ordering::SeqCst), 1);
    }

    /// A render waiting for the slot another holds gives up at its own
    /// deadline. The one holding it renders until the test cancels it, so
    /// a slow runner cannot end it before the waiter does.
    #[test]
    fn admission_deadline_includes_waiting_for_another_render() {
        use crate::client::RenderError;
        let budgets = Budgets {
            render: Some(Duration::from_secs(5)),
            ..FAST
        };
        let fake = Fake::new(vec![Script::silent_with(ready(build_id()))]);
        let client = WorkerClient::with(build_id(), Box::new(Arc::clone(&fake)), budgets);
        let holder = RenderControl::default();
        std::thread::scope(|scope| {
            let rendering = scope.spawn(|| client.render_with_control(&job(1), &holder));
            wait_for_count(&fake.observed_jobs, 1);
            let control = RenderControl::with_deadline(Instant::now() + Duration::from_millis(50));
            assert_eq!(
                client.render_with_control(&job(1), &control),
                Err(RenderError::Failure(FailureCode::RenderTimeout))
            );
            assert!(
                !rendering.is_finished(),
                "mutex waiter outlived the rendering job"
            );
            assert_eq!(fake.spawn_calls.load(Ordering::SeqCst), 1);
            holder.cancel();
            assert_eq!(rendering.join().unwrap(), Err(RenderError::Cancelled));
        });
    }

    /// The cold retry runs in what the first start left of the one
    /// deadline, not in a startup budget of its own. The margins are wide
    /// so that a loaded runner's slow kill neither leaves the retry no time
    /// nor passes for a reset.
    #[test]
    fn one_admission_deadline_covers_the_cold_retry() {
        use crate::client::RenderError;
        let budgets = Budgets {
            ready: Duration::from_millis(600),
            ..FAST
        };
        let fake = Fake::new(vec![Script::silent(), Script::silent()]);
        let client = WorkerClient::with(build_id(), Box::new(Arc::clone(&fake)), budgets);
        let started = Instant::now();
        // The first start gives up at 600 ms and leaves the retry 300 ms; a
        // retry with its own budget would wait until 1200 ms at the soonest.
        let control =
            RenderControl::with_deadline(started + budgets.ready + Duration::from_millis(300));
        assert_eq!(
            client.render_with_control(&job(1), &control),
            Err(RenderError::Failure(FailureCode::RenderTimeout))
        );
        assert_eq!(fake.spawns.load(Ordering::SeqCst), 2);
        assert_eq!(fake.kills.load(Ordering::SeqCst), 2);
        assert_eq!(fake.reaped.load(Ordering::SeqCst), 2);
        assert!(
            started.elapsed() < budgets.ready * 2,
            "retry reset the admission deadline"
        );
    }

    #[test]
    fn admission_deadline_also_covers_the_final_clean_exit() {
        use crate::client::RenderError;
        let output = reply(&[ready(build_id()), frame(&Frame::Rendered(rendered()))]);
        let fake = Fake::new(vec![Script {
            exit_delay: Duration::from_millis(40),
            ..Script::replies(output, WorkerExit::Code(0))
        }]);
        let client = client(&fake);
        let control = RenderControl::with_deadline(Instant::now() + Duration::from_millis(20));
        assert_eq!(
            client.render_with_control(&job(1), &control),
            Err(RenderError::Failure(FailureCode::RenderTimeout))
        );
        assert_eq!(fake.spawns.load(Ordering::SeqCst), 1);
        assert_eq!(fake.reaped.load(Ordering::SeqCst), 1);
    }

    /// A worker that replied but lingers is killed when its job runs out of
    /// time, not after the whole cleanup budget.
    #[test]
    fn interruption_cuts_short_the_wait_for_a_clean_exit() {
        use crate::client::RenderError;
        let output = reply(&[ready(build_id()), frame(&Frame::Rendered(rendered()))]);
        let fake = Fake::new(vec![Script {
            exit_delay: Duration::from_secs(10),
            ..Script::replies(output, WorkerExit::Code(0))
        }]);
        let client = WorkerClient::with(
            build_id(),
            Box::new(Arc::clone(&fake)),
            Budgets {
                cleanup: Duration::from_secs(5),
                ..PATIENT
            },
        );
        let started = Instant::now();
        let control = RenderControl::with_deadline(started + Duration::from_millis(300));
        assert_eq!(
            client.render_with_control(&job(1), &control),
            Err(RenderError::Failure(FailureCode::RenderTimeout))
        );
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "waited out the cleanup budget"
        );
        assert_eq!(fake.kills.load(Ordering::SeqCst), 1);
        assert_eq!(fake.reaped.load(Ordering::SeqCst), 1);
    }

    /// A job interrupted while the worker file is being checked starts no
    /// worker once the check ends.
    #[test]
    fn interruption_during_the_file_check_starts_no_worker() {
        use crate::client::RenderError;
        let fake = Fake::new(vec![Script::silent()]);
        *fake.inspect_delay.lock().unwrap() = Duration::from_millis(300);
        let client = patient(&fake);
        let control = RenderControl::with_deadline(Instant::now() + Duration::from_millis(50));
        assert_eq!(
            client.render_with_control(&job(1), &control),
            Err(RenderError::Failure(FailureCode::RenderTimeout))
        );
        let until = Instant::now() + Duration::from_secs(10);
        while client.shared.late_spawns.load(Ordering::SeqCst) > 0 {
            assert!(Instant::now() < until, "the check never finished");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(fake.spawn_calls.load(Ordering::SeqCst), 0);
    }

    /// Cancelled as the check ends, while its caller still sleeps between
    /// looks: the helper itself sees it and starts nothing.
    #[test]
    fn cancellation_as_the_file_check_ends_starts_no_worker() {
        use crate::client::RenderError;
        let fake = Fake::new(vec![Script::silent()]);
        let client = patient(&fake);
        let control = RenderControl::default();
        *fake.cancel_on_inspect.lock().unwrap() = Some(control.clone());
        assert_eq!(
            client.render_with_control(&job(1), &control),
            Err(RenderError::Cancelled)
        );
        let until = Instant::now() + Duration::from_secs(10);
        while client.shared.late_spawns.load(Ordering::SeqCst) > 0 {
            assert!(Instant::now() < until, "the check never finished");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(fake.spawn_calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn cancelled_late_spawn_is_reaped_before_new_start_is_admitted() {
        use crate::client::RenderError;
        let fake = Fake::new(vec![Script::silent()]);
        *fake.spawn_delay.lock().unwrap() = FAST.ready * 2;
        let client = patient(&fake);
        let control = RenderControl::default();
        std::thread::scope(|scope| {
            let rendering = scope.spawn(|| client.render_with_control(&job(1), &control));
            wait_for_count(&fake.spawn_calls, 1);
            control.cancel();
            assert_eq!(promptly(rendering), Err(RenderError::Cancelled));
        });
        assert_eq!(client.render(&job(1)), Err(FailureCode::WorkerUnavailable));
        assert_eq!(fake.spawn_calls.load(Ordering::SeqCst), 1);
        wait_for_count(&fake.reaped, 1);
        assert_eq!(fake.kills.load(Ordering::SeqCst), 1);
    }

    /// Once the caller has its worker, cancellation finishes accounting
    /// before the render returns.
    #[test]
    fn cancellation_preserves_abandoned_worker_accounting() {
        use crate::client::RenderError;
        let fake = Fake::new(vec![Script {
            killable: false,
            ..Script::silent()
        }]);
        let client = patient(&fake);
        let control = RenderControl::default();
        std::thread::scope(|scope| {
            let rendering = scope.spawn(|| client.render_with_control(&job(1), &control));
            // The writer starts only after the caller has its worker.
            wait_for_count(&fake.writers, 1);
            control.cancel();
            assert_eq!(promptly(rendering), Err(RenderError::Cancelled));
        });
        assert_eq!(client.shared.late_spawns.load(Ordering::SeqCst), 0);
        assert_eq!(client.shared.abandoned_count(), 1);
        assert_eq!(client.shared.stuck.load(Ordering::SeqCst), 1);
        assert_eq!(fake.kills.load(Ordering::SeqCst), 1);
        fake.released.store(true, Ordering::SeqCst);
        client.availability();
        assert_eq!(client.shared.abandoned_count(), 0);
        assert_eq!(fake.reaped.load(Ordering::SeqCst), 1);
    }

    /// A counted spawn need not be in the caller's hands. Its helper keeps
    /// admission closed until it has killed and accounted for the worker.
    #[test]
    fn cancellation_during_handover_preserves_abandoned_worker_accounting() {
        use crate::client::RenderError;
        let fake = Fake::new(vec![Script {
            killable: false,
            ..Script::silent()
        }]);
        let (handover, held) = mpsc::channel();
        *fake.handover.lock().unwrap() = Some(held);
        let client = patient(&fake);
        let control = RenderControl::default();
        std::thread::scope(|scope| {
            let rendering = scope.spawn(|| client.render_with_control(&job(1), &control));
            wait_for_count(&fake.spawns, 1);
            control.cancel();
            assert_eq!(promptly(rendering), Err(RenderError::Cancelled));
        });
        assert_eq!(client.shared.late_spawns.load(Ordering::SeqCst), 1);
        assert_eq!(client.shared.abandoned_count(), 0);
        assert_eq!(fake.kills.load(Ordering::SeqCst), 0);
        assert_eq!(client.render(&job(1)), Err(FailureCode::WorkerUnavailable));
        assert_eq!(fake.spawn_calls.load(Ordering::SeqCst), 1);
        handover.send(()).unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        while client.shared.late_spawns.load(Ordering::SeqCst) > 0 {
            assert!(Instant::now() < until, "the late start never finished");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(client.shared.abandoned_count(), 1);
        assert_eq!(client.shared.stuck.load(Ordering::SeqCst), 1);
        assert_eq!(fake.kills.load(Ordering::SeqCst), 1);
        fake.released.store(true, Ordering::SeqCst);
        client.availability();
        assert_eq!(client.shared.abandoned_count(), 0);
        assert_eq!(fake.reaped.load(Ordering::SeqCst), 1);
    }

    impl Script {
        /// Writes `output` and then holds stdout open, never exiting.
        fn silent_with(output: Vec<u8>) -> Self {
            Self {
                output,
                ..Self::silent()
            }
        }
    }
}
