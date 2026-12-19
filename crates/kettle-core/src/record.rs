//! Asciicast v2 session recorder (cargo feature `asciicast`).
//!
//! It lives in kettle-core, the crate that owns the `Terminal`, so it is the
//! ONE shared recorder behind both the GUI's `--record` and `kettle exec
//! --record`. kettle-ui and the bin both enable `kettle-core/asciicast`
//! unconditionally, so recording ships in release builds. The `kettle exec`
//! path is output-only, with no keystroke-privacy surface.
//!
//! Writes an asciicast v2-compatible NDJSON trace that replays in
//! `asciinema play`:
//!
//! - line 1: a `{"version":2,"width":W,"height":H,...}` header
//! - `[t, "o", <utf8>]`   — terminal OUTPUT
//! - `[t, "r", "CxR"]`    — resize
//! - `[t, "m", <json>]`   — kettle UI/UX markers (players ignore them)
//! - `[t, "i", <token>]`  — keystroke tokens, or raw text when opted in
//!
//! The file is owner-only (`0600` on Unix; a protected current-user DACL on
//! Windows) and purely local — kettle never uploads it. Events cross a bounded
//! worker queue: overload or the first I/O error disables capture visibly (a
//! full disk or stalled mount must never crash or freeze the terminal).
//!
//! Privacy: terminal OUTPUT is VERBATIM and cannot be redacted — a terminal
//! can't tell a secret from normal output, so anything printed/echoed on
//! screen lands in cleartext. Review/scrub a `.cast` before sharing it (see
//! docs/RECORDING.md).

use std::fs::File;
use std::io::{Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::persistence::{
    AsyncFileWriter, AsyncWriterStatus, MAX_PERSISTENCE_ITEM_BYTES, PersistenceLimits,
};

/// Test-only control of the next persistence worker started on this thread.
#[cfg(feature = "test-recording")]
pub mod testing {
    pub use crate::persistence::with_test_final_flush_hook;
}

/// Decode as much of `bytes` as possible: valid UTF-8 as is and each invalid
/// run as one U+FFFD, leaving only an incomplete trailing sequence for the next
/// read. Returns the text and the number of bytes it consumed.
///
/// One cursor pass. Draining from the front per invalid run shifts the whole
/// tail each time, which made a read of `0xff` bytes quadratic.
fn decode_lossy_prefix(bytes: &[u8]) -> (String, usize) {
    let mut out = String::new();
    let mut cursor = 0usize;
    let incomplete = loop {
        let rest = &bytes[cursor..];
        if rest.is_empty() {
            break 0;
        }
        match std::str::from_utf8(rest) {
            Ok(s) => {
                out.push_str(s);
                break 0;
            }
            Err(e) => {
                let valid = e.valid_up_to();
                // SAFETY: `valid_up_to` guarantees this prefix is valid UTF-8.
                out.push_str(unsafe { std::str::from_utf8_unchecked(&rest[..valid]) });
                match e.error_len() {
                    // An incomplete trailing sequence waits for the next read.
                    None => break rest.len() - valid,
                    // An invalid run becomes one replacement character.
                    Some(n) => {
                        out.push('\u{FFFD}');
                        cursor += valid + n;
                    }
                }
            }
        }
    };
    (out, bytes.len() - incomplete)
}

/// Decode large PTY reads in bounded pieces before JSON expansion. Invalid or
/// control-heavy bytes can expand several-fold, so admitting the raw read as
/// one queue item would defeat the writer's per-item memory bound.
const RECORD_OUTPUT_CHUNK_BYTES: usize = 16 * 1024;
const _: () = assert!(RECORD_OUTPUT_CHUNK_BYTES * 6 < MAX_PERSISTENCE_ITEM_BYTES);
/// Coalescing complete NDJSON lines reduces syscalls while retaining a modest
/// rollback window when the underlying file reports a partial write.
const CAST_WRITE_BUFFER_BYTES: usize = 256 * 1024;

/// Compatibility callers of `finish` and `Drop` get a bounded lossless close.
/// Liveness-sensitive owners use `begin_finish` and poll `try_finish` instead.
const RECORD_FINISH_TIMEOUT: Duration = Duration::from_secs(2);

/// A single trace stops at an event boundary before growing past 512 MiB.
pub const MAX_RECORD_BYTES: u64 = 512 * 1024 * 1024;

/// Automatic directory recording retains at most 50 Kettle-owned casts.
pub const MAX_RECORD_FILES: usize = 50;

/// Automatic directory recording retains at most 5 GiB of Kettle-owned casts.
pub const MAX_RECORD_DIRECTORY_BYTES: u64 = 5 * 1024 * 1024 * 1024;

/// Smallest accepted per-cast budget. A cast that cannot hold its own header is
/// not a small recording, it is a recorder that refuses to start, so anything
/// under this floor falls back to the default exactly as zero does.
/// `min_record_bytes_clears_the_largest_possible_header` pins the margin.
pub const MIN_RECORD_BYTES: u64 = 1024;

/// Smallest accepted directory budget. Retention deletes oldest-first until the
/// namespace fits, so a bare `record-max-directory-bytes = 500` from someone who
/// meant megabytes would silently delete every completed cast on the next start.
/// A floor well above any plausible unit slip turns that into a rejected config.
pub const MIN_RECORD_DIRECTORY_BYTES: u64 = 1024 * 1024;

// Live retention policy, overridable by config. Process-wide because
// `kettle-config` is a sibling crate and recorders start from call sites with
// no `Config` in hand.
static RECORD_MAX_BYTES: AtomicU64 = AtomicU64::new(MAX_RECORD_BYTES);
static RECORD_MAX_FILES: AtomicUsize = AtomicUsize::new(MAX_RECORD_FILES);
static RECORD_MAX_DIRECTORY_BYTES: AtomicU64 = AtomicU64::new(MAX_RECORD_DIRECTORY_BYTES);

/// Publish the effective retention policy. Always writes, so a reload that
/// drops a key restores the default. A budget under [`MIN_RECORD_BYTES`] or
/// [`MIN_RECORD_DIRECTORY_BYTES`], or a zero count, falls back to the default:
/// the first would leave a recorder that can never start, and the second would
/// make the next start delete every completed cast in the directory.
pub fn configure_limits(max_bytes: u64, max_files: usize, max_directory_bytes: u64) {
    store_limit_u64(
        &RECORD_MAX_BYTES,
        max_bytes,
        MIN_RECORD_BYTES,
        MAX_RECORD_BYTES,
    );
    store_limit_usize(&RECORD_MAX_FILES, max_files, 1, MAX_RECORD_FILES);
    store_limit_u64(
        &RECORD_MAX_DIRECTORY_BYTES,
        max_directory_bytes,
        MIN_RECORD_DIRECTORY_BYTES,
        MAX_RECORD_DIRECTORY_BYTES,
    );
}

fn store_limit_u64(slot: &AtomicU64, requested: u64, floor: u64, fallback: u64) {
    slot.store(
        if requested >= floor {
            requested
        } else {
            fallback
        },
        Ordering::Relaxed,
    );
}

fn store_limit_usize(slot: &AtomicUsize, requested: usize, floor: usize, fallback: usize) {
    slot.store(
        if requested >= floor {
            requested
        } else {
            fallback
        },
        Ordering::Relaxed,
    );
}

/// Largest single cast, in bytes.
pub fn record_max_bytes() -> u64 {
    RECORD_MAX_BYTES.load(Ordering::Relaxed)
}

/// Most Kettle-owned casts retained in a recording directory.
pub fn record_max_files() -> usize {
    RECORD_MAX_FILES.load(Ordering::Relaxed)
}

/// Largest total size of Kettle-owned casts in a recording directory.
pub fn record_max_directory_bytes() -> u64 {
    RECORD_MAX_DIRECTORY_BYTES.load(Ordering::Relaxed)
}

const DIRECTORY_RECORD_PREFIX: &str = "kettle-session-";
const DIRECTORY_RECORD_SUFFIX: &str = ".cast";
static RECORD_SEQUENCE: AtomicU32 = AtomicU32::new(0);

#[cfg(test)]
pub(crate) fn test_tempdir() -> kettle_test_support::PrivateTempDir {
    kettle_test_support::private_tempdir("kettle-core-test-")
}

/// Where a GUI recording should be written.
///
/// Explicit files are overwritten. Directory targets create a private
/// directory as needed, allocate a collision-safe file with `create_new`, and
/// apply the bounded retention policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordingTarget {
    File(PathBuf),
    Directory(PathBuf),
}

/// Observable state of a recorder. Callers keep the recorder alive after a
/// limit or I/O failure so the UI can report why capture stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordStatus {
    Recording,
    LimitReached,
    Overloaded,
    IoError,
}

/// An append-only asciicast writer. One per recording session.
pub struct Recorder {
    writer: AsyncFileWriter,
    start: Instant,
    status: RecordStatus,
    observed_status: RecordStatus,
    bytes_written: u64,
    max_bytes: u64,
    /// When true, record raw typed characters in `i` events.
    /// Default false — bare printables are redacted to a generic class so a
    /// typed password never lands in the trace (`--record-raw-input` opts in).
    raw_input: bool,
    /// Trailing bytes of an INCOMPLETE multibyte UTF-8 sequence carried over to
    /// the next `record_output` chunk, so a codepoint split across two PTY reads
    /// is decoded whole instead of being mangled into U+FFFD on each side.
    utf8_carry: Vec<u8>,
    /// Explicit asynchronous shutdown means `Drop` must detach rather than
    /// waiting; otherwise a stalled sink would be reintroduced through RAII.
    detach_on_drop: bool,
}

impl Recorder {
    /// Open an explicit `path` (truncating only after obtaining its exclusive
    /// lock), write the asciicast header, and start the monotonic clock.
    pub fn start(path: &Path, cols: u16, rows: u16, raw_input: bool) -> std::io::Result<Self> {
        let file = open_private(path)?;
        Self::start_with_file(file, cols, rows, raw_input, record_max_bytes())
    }

    /// Start from a typed target and return the actual output path. Directory
    /// targets are created privately and never truncate an existing cast.
    pub fn start_target(
        target: &RecordingTarget,
        cols: u16,
        rows: u16,
        raw_input: bool,
    ) -> std::io::Result<(Self, PathBuf)> {
        match target {
            RecordingTarget::File(path) => {
                let recorder = Self::start(path, cols, rows, raw_input)?;
                Ok((recorder, path.clone()))
            }
            RecordingTarget::Directory(directory) => {
                let (path, file) = create_unique_private_recording(directory)?;
                if let Err(error) = prepare_private_directory(directory) {
                    kettle_state::discard_created_private_file(file, &path);
                    return Err(error);
                }
                let max_bytes = record_max_bytes();
                let mut writer = ReplaySafeCastWriter::new(file);
                let header_bytes = match write_header(&mut writer, cols, rows, max_bytes) {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        kettle_state::discard_created_private_file(
                            writer.file.into_unlocked(),
                            &path,
                        );
                        return Err(error);
                    }
                };
                // Hold a duplicate handle across thread spawn so a spawn
                // failure still discards only the file we created.
                let cleanup = writer.file.try_clone().ok();
                let recorder = match Self::spawn_writer(
                    Box::new(writer),
                    header_bytes,
                    raw_input,
                    max_bytes,
                    PersistenceLimits::default(),
                ) {
                    Ok(recorder) => recorder,
                    Err(error) => {
                        if let Some(cleanup) = cleanup {
                            kettle_state::discard_created_private_file(cleanup, &path);
                        }
                        return Err(error);
                    }
                };
                drop(cleanup);
                if let Err(error) = prune_recording_directory(
                    directory,
                    record_max_directory_bytes(),
                    record_max_files(),
                ) {
                    log::warn!(
                        "record: could not apply retention in {}: {error}",
                        directory.display()
                    );
                }
                Ok((recorder, path))
            }
        }
    }

    /// Start a GUI recording without touching its target on the caller. Secure
    /// open, locking, retention, header write, flush, and close all remain
    /// ordered on the same bounded persistence worker as later events.
    pub fn start_target_async(
        target: &RecordingTarget,
        cols: u16,
        rows: u16,
        raw_input: bool,
    ) -> std::io::Result<Self> {
        let header = header_line(cols, rows);
        let header_bytes = u64::try_from(header.len() + 1).unwrap_or(u64::MAX);
        // One load: a concurrent reload must not let the check and the stored
        // budget disagree.
        let max_bytes = record_max_bytes();
        if header_bytes > max_bytes {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "recording limit is too small for the asciicast header",
            ));
        }
        let writer = Box::new(LazyTargetCastWriter::new(target.clone()));
        let mut writer = AsyncFileWriter::spawn_with_limits(
            "kettle-record-writer",
            writer,
            PersistenceLimits::default(),
        )?;
        let mut header = header.into_bytes();
        header.push(b'\n');
        writer.try_write(header).map_err(|status| {
            std::io::Error::other(format!(
                "could not admit the asciicast header to the persistence worker: {status:?}"
            ))
        })?;
        Ok(Self {
            writer,
            start: Instant::now(),
            status: RecordStatus::Recording,
            observed_status: RecordStatus::Recording,
            bytes_written: header_bytes,
            max_bytes,
            raw_input,
            utf8_carry: Vec::new(),
            detach_on_drop: false,
        })
    }

    fn start_with_file(
        file: File,
        cols: u16,
        rows: u16,
        raw_input: bool,
        max_bytes: u64,
    ) -> std::io::Result<Self> {
        Self::start_with_writer(
            Box::new(ReplaySafeCastWriter::new(file)),
            cols,
            rows,
            raw_input,
            max_bytes,
            PersistenceLimits::default(),
        )
    }

    fn start_with_writer(
        mut writer: Box<dyn Write + Send>,
        cols: u16,
        rows: u16,
        raw_input: bool,
        max_bytes: u64,
        limits: PersistenceLimits,
    ) -> std::io::Result<Self> {
        let header_bytes = write_header(&mut writer, cols, rows, max_bytes)?;
        Self::spawn_writer(writer, header_bytes, raw_input, max_bytes, limits)
    }

    fn spawn_writer(
        writer: Box<dyn Write + Send>,
        header_bytes: u64,
        raw_input: bool,
        max_bytes: u64,
        limits: PersistenceLimits,
    ) -> std::io::Result<Self> {
        let writer = AsyncFileWriter::spawn_with_limits("kettle-record-writer", writer, limits)?;
        Ok(Self {
            writer,
            start: Instant::now(),
            status: RecordStatus::Recording,
            observed_status: RecordStatus::Recording,
            bytes_written: header_bytes,
            max_bytes,
            raw_input,
            utf8_carry: Vec::new(),
            detach_on_drop: false,
        })
    }

    #[cfg(test)]
    fn start_with_test_writer(
        writer: Box<dyn Write + Send>,
        cols: u16,
        rows: u16,
        raw_input: bool,
        max_bytes: u64,
        limits: PersistenceLimits,
    ) -> std::io::Result<Self> {
        Self::start_with_writer(writer, cols, rows, raw_input, max_bytes, limits)
    }

    /// Whether raw typed characters are captured (vs redacted).
    pub fn raw_input(&self) -> bool {
        self.raw_input
    }

    /// Current capture state for visible UI/status reporting.
    pub fn status(&self) -> RecordStatus {
        match self.writer.status() {
            AsyncWriterStatus::Overloaded => RecordStatus::Overloaded,
            AsyncWriterStatus::IoError => RecordStatus::IoError,
            AsyncWriterStatus::Active | AsyncWriterStatus::Finished => self.status,
        }
    }

    /// Return a state edge once. This lets a polling CLI report a failure that
    /// occurred on the worker after the last output chunk was submitted.
    pub fn take_status_change(&mut self) -> Option<RecordStatus> {
        let current = self.status();
        if current == self.observed_status {
            return None;
        }
        self.observed_status = current;
        Some(current)
    }

    /// Wake a latency-sensitive owner as soon as worker-side I/O fails.
    pub fn set_failure_waker(&mut self, waker: crate::Waker) {
        self.writer.set_failure_waker(waker);
    }

    /// Bytes accepted by the writer, including the asciicast header.
    pub fn bytes_written(&self) -> u64 {
        self.bytes_written
    }

    fn emit(&mut self, code: &str, data: &str) {
        if self.status() != RecordStatus::Recording {
            return;
        }
        if data.len() > MAX_PERSISTENCE_ITEM_BYTES {
            // Markers and input tokens are expected to be tiny. Capping them
            // before JSON escaping prevents one hostile label from allocating
            // without a fixed ceiling outside the bounded writer queue.
            self.writer.stop_overloaded();
            log::warn!("record: event payload exceeded the bounded persistence item size");
            return;
        }
        let secs = self.start.elapsed().as_secs_f64();
        let mut line = event_line(secs, code, data).into_bytes();
        line.push(b'\n');
        let event_bytes = u64::try_from(line.len()).unwrap_or(u64::MAX);
        if self.bytes_written.saturating_add(event_bytes) > self.max_bytes {
            self.stop_at_limit(secs);
            return;
        }
        if self.writer.try_write(line).is_ok() {
            self.bytes_written += event_bytes;
        } else {
            match self.status() {
                RecordStatus::Overloaded => log::warn!(
                    "record: bounded persistence queue filled; capture stopped before dropping an event silently"
                ),
                RecordStatus::IoError => {
                    log::warn!("record: persistence worker failed; disabling the recorder")
                }
                RecordStatus::Recording | RecordStatus::LimitReached => {}
            }
        }
    }

    fn stop_at_limit(&mut self, secs: f64) {
        let mut marker = event_line(
            secs,
            "m",
            &format!("kettle:record_limit bytes={}", self.max_bytes),
        )
        .into_bytes();
        marker.push(b'\n');
        let marker_bytes = u64::try_from(marker.len()).unwrap_or(u64::MAX);
        if self.bytes_written.saturating_add(marker_bytes) <= self.max_bytes {
            if self.writer.try_write(marker).is_err() {
                log::warn!("record: could not admit the size-limit marker");
                return;
            }
            self.bytes_written += marker_bytes;
        }
        self.status = RecordStatus::LimitReached;
        self.writer.request_finish();
        log::warn!(
            "record: {} byte session limit reached; capture stopped at an event boundary",
            self.max_bytes
        );
    }

    /// Compatibility poll. The persistence worker owns the wall-clock flush
    /// deadline, so this performs no filesystem I/O.
    pub fn flush_if_stale(&mut self) {
        let _ = self.writer.try_join();
    }

    /// Always returns `None`. The worker waits for the stale-flush deadline
    /// itself, so the event loop needs no timer wake to perform disk I/O.
    pub fn flush_deadline(&self) -> Option<Instant> {
        None
    }

    /// Record a chunk of terminal OUTPUT (`o`). A multibyte codepoint split
    /// across two PTY reads is carried over and decoded whole (not mangled into
    /// U+FFFD on each side); genuinely-invalid bytes still become U+FFFD so the
    /// trace stays valid asciicast / valid JSON.
    ///
    /// Privacy: this is VERBATIM and cannot be redacted — a terminal can't tell
    /// a secret from normal output, so anything printed/echoed on screen lands
    /// in the trace in cleartext. Review/scrub a `.cast` before sharing it (see
    /// docs/RECORDING.md).
    pub fn record_output(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(RECORD_OUTPUT_CHUNK_BYTES) {
            if self.status() != RecordStatus::Recording {
                break;
            }
            self.record_output_chunk(chunk);
        }
    }

    fn record_output_chunk(&mut self, bytes: &[u8]) {
        if self.status() != RecordStatus::Recording {
            return;
        }
        self.utf8_carry.extend_from_slice(bytes);
        let (out, consumed) = decode_lossy_prefix(&self.utf8_carry);
        self.utf8_carry.drain(..consumed);
        if !out.is_empty() {
            self.emit("o", &out);
        }
    }

    /// Record a grid resize (`r`), data `"<cols>x<rows>"`.
    pub fn record_resize(&mut self, cols: u16, rows: u16) {
        self.emit("r", &format!("{cols}x{rows}"));
    }

    /// Record an `i` event. Callers redact printable text unless raw input is enabled.
    /// Paste uses a marker instead.
    pub fn record_input(&mut self, token: &str) {
        self.emit("i", token);
    }

    /// Record a kettle UI/UX state transition as an `m` marker.
    /// `label` is a short tag like `kettle:tab_add` / `kettle:focus_out` /
    /// `kettle:agent send_text pane=3`. Players that understand markers show
    /// the label; others ignore it. Captures state the PTY output stream can't
    /// (kettle's own tab bar / overlays / focus / agent control), incl.
    /// non-interactive transitions.
    pub fn record_marker(&mut self, label: &str) {
        self.emit("m", label);
    }

    fn queue_tail_and_close(&mut self) {
        if self.writer.finish_requested() {
            return;
        }
        if !self.utf8_carry.is_empty() && self.status() == RecordStatus::Recording {
            let tail = String::from_utf8_lossy(&self.utf8_carry).into_owned();
            self.utf8_carry.clear();
            self.emit("o", &tail);
        }
        self.writer.request_finish();
    }

    /// Hand finalization to the worker without waiting. Liveness-sensitive
    /// owners can keep polling `try_finish`; dropping after this call detaches
    /// a sink that never returns from the operating system.
    pub fn begin_finish(&mut self) {
        self.detach_on_drop = true;
        self.queue_tail_and_close();
    }

    /// Join only after the worker has already exited, so this method never
    /// parks its caller in a filesystem operation.
    pub fn try_finish(&mut self) -> bool {
        self.begin_finish();
        self.writer.try_join()
    }

    /// Flush and join within an explicit bound. The join itself happens only
    /// after `JoinHandle::is_finished`, so a stalled sink consumes the bound but
    /// can never extend it.
    pub fn finish_with_timeout(&mut self, timeout: Duration) -> bool {
        self.detach_on_drop = false;
        self.queue_tail_and_close();
        self.writer.finish_with_timeout(timeout)
    }

    /// Flush any buffered events with the compatibility close bound. Emits any
    /// trailing carried-over bytes (a genuinely-truncated final UTF-8 sequence)
    /// as a U+FFFD so no output is silently dropped at end-of-stream.
    pub fn finish(&mut self) {
        let _ = self.finish_with_timeout(RECORD_FINISH_TIMEOUT);
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        if self.detach_on_drop {
            self.queue_tail_and_close();
            let _ = self.writer.try_join();
        } else {
            self.finish();
        }
    }
}

/// A recording's file, holding the exclusive lock that keeps a second
/// recorder off it. The lock is released explicitly when the recording ends,
/// not only by closing: a child forked meanwhile, such as a new pane's shell
/// between fork and exec, holds a copy of the descriptor, and flock(2)
/// releases a lock its duplicates share only on an explicit unlock or when the
/// last of them closes.
struct LockedCast(Option<File>);

impl LockedCast {
    fn new(file: File) -> Self {
        Self(Some(file))
    }

    /// The file, unlocked, for a caller that disposes of it.
    fn into_unlocked(mut self) -> File {
        let file = self
            .0
            .take()
            .expect("a recording file is present until taken");
        let _ = fs4::FileExt::unlock(&file);
        file
    }
}

impl std::ops::Deref for LockedCast {
    type Target = File;

    fn deref(&self) -> &File {
        self.0
            .as_ref()
            .expect("a recording file is present until taken")
    }
}

impl std::ops::DerefMut for LockedCast {
    fn deref_mut(&mut self) -> &mut File {
        self.0
            .as_mut()
            .expect("a recording file is present until taken")
    }
}

impl Drop for LockedCast {
    fn drop(&mut self) {
        if let Some(file) = &self.0 {
            let _ = fs4::FileExt::unlock(file);
        }
    }
}

/// Buffer complete NDJSON records and roll a failed batch back to its previous
/// file boundary. A short filesystem write must not leave a syntactically
/// invalid tail that makes the otherwise useful trace unreplayable.
struct ReplaySafeCastWriter {
    file: LockedCast,
    pending: Vec<u8>,
    committed_len: u64,
    #[cfg(test)]
    fail_next_write: bool,
}

impl ReplaySafeCastWriter {
    fn new(file: File) -> Self {
        Self {
            file: LockedCast::new(file),
            pending: Vec::with_capacity(CAST_WRITE_BUFFER_BYTES),
            committed_len: 0,
            #[cfg(test)]
            fail_next_write: false,
        }
    }

    fn flush_pending(&mut self) -> std::io::Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        #[cfg(test)]
        let injected = std::mem::take(&mut self.fail_next_write);
        #[cfg(not(test))]
        let injected = false;
        let result = if injected {
            Err(std::io::Error::other("injected recording write failure"))
        } else {
            self.file.write_all(&self.pending)
        };
        if let Err(write_error) = result {
            let repair = self
                .file
                .set_len(self.committed_len)
                .and_then(|()| self.file.seek(std::io::SeekFrom::Start(self.committed_len)))
                .map(|_| ());
            return match repair {
                Ok(()) => Err(write_error),
                Err(repair_error) => Err(std::io::Error::new(
                    write_error.kind(),
                    format!(
                        "recording write failed ({write_error}); could not restore the last JSON boundary ({repair_error})"
                    ),
                )),
            };
        }
        self.committed_len = self
            .committed_len
            .saturating_add(u64::try_from(self.pending.len()).unwrap_or(u64::MAX));
        self.pending.clear();
        Ok(())
    }
}

impl Write for ReplaySafeCastWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.pending.len().saturating_add(bytes.len()) > CAST_WRITE_BUFFER_BYTES {
            self.flush_pending()?;
        }
        self.pending.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.flush_pending()?;
        self.file.flush()
    }
}

/// Defers target access until the persistence worker consumes the header. This
/// keeps a slow recording directory from freezing the GUI event loop while
/// preserving the same private-open, lock, and retention routines.
struct LazyTargetCastWriter {
    target: RecordingTarget,
    writer: Option<ReplaySafeCastWriter>,
    initializing_path: Option<PathBuf>,
}

impl LazyTargetCastWriter {
    fn new(target: RecordingTarget) -> Self {
        Self {
            target,
            writer: None,
            initializing_path: None,
        }
    }

    fn open(&mut self) -> std::io::Result<&mut ReplaySafeCastWriter> {
        if self.writer.is_none() {
            let writer = match &self.target {
                RecordingTarget::File(path) => {
                    let file = open_private(path)?;
                    log::info!("record: secured asynchronous target {}", path.display());
                    ReplaySafeCastWriter::new(file)
                }
                RecordingTarget::Directory(directory) => {
                    let (path, file) = create_unique_private_recording(directory)?;
                    if let Err(error) = prepare_private_directory(directory) {
                        kettle_state::discard_created_private_file(file, &path);
                        return Err(error);
                    }
                    log::info!("record: secured asynchronous target {}", path.display());
                    self.initializing_path = Some(path);
                    ReplaySafeCastWriter::new(file)
                }
            };
            self.writer = Some(writer);
        }
        Ok(self
            .writer
            .as_mut()
            .expect("target writer was initialized above"))
    }
}

impl Write for LazyTargetCastWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let initializing = self
            .writer
            .as_ref()
            .is_none_or(|writer| writer.committed_len == 0);
        let writer = self.open()?;
        let result = writer.write_all(bytes).and_then(|()| {
            if initializing {
                // A created cast must become a valid header-only trace before later
                // events are accepted from the queue; abrupt clean shutdown can
                // then lose a tail without leaving an invalid artifact.
                writer.flush()
            } else {
                Ok(())
            }
        });
        if let Err(error) = result {
            if let Some(path) = self.initializing_path.take()
                && let Some(writer) = self.writer.take()
            {
                kettle_state::discard_created_private_file(writer.file.into_unlocked(), &path);
            }
            return Err(error);
        }
        if self.initializing_path.take().is_some()
            && let RecordingTarget::Directory(directory) = &self.target
            && let Err(error) = prune_recording_directory(
                directory,
                record_max_directory_bytes(),
                record_max_files(),
            )
        {
            log::warn!(
                "record: could not apply retention in {}: {error}",
                directory.display()
            );
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.open()?.flush()
    }
}

fn write_header(
    writer: &mut impl Write,
    cols: u16,
    rows: u16,
    max_bytes: u64,
) -> std::io::Result<u64> {
    let header = header_line(cols, rows);
    let header_bytes = u64::try_from(header.len() + 1).unwrap_or(u64::MAX);
    if header_bytes > max_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "recording limit is too small for the asciicast header",
        ));
    }
    writeln!(writer, "{header}")?;
    writer.flush()?;
    Ok(header_bytes)
}

/// Open `path` for explicit-file recording. Lock before truncating so two
/// launches targeting the same path cannot corrupt an active trace.
fn open_private(path: &Path) -> std::io::Result<File> {
    let mut file = kettle_state::open_private_file(path)?;
    fs4::FileExt::try_lock(&file).map_err(std::io::Error::from)?;
    file.set_len(0)?;
    file.seek(std::io::SeekFrom::Start(0))?;
    Ok(file)
}

fn create_unique_private_recording(directory: &Path) -> std::io::Result<(PathBuf, File)> {
    create_unique_private_recording_before_lock(directory, |_| {})
}

fn create_unique_private_recording_before_lock(
    directory: &Path,
    mut before_lock: impl FnMut(&Path),
) -> std::io::Result<(PathBuf, File)> {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let pid = std::process::id();
    for _ in 0..10_000 {
        let sequence = RECORD_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = directory.join(format!(
            "{DIRECTORY_RECORD_PREFIX}{seconds}-{pid}-{sequence}{DIRECTORY_RECORD_SUFFIX}"
        ));
        match kettle_state::create_private_file_new(&path) {
            Ok(file) => {
                before_lock(&path);
                if let Err(error) = ensure_regular_file(&file, &path)
                    .and_then(|()| fs4::FileExt::try_lock(&file).map_err(std::io::Error::from))
                {
                    // Retention may lock and unlink a file before its creator
                    // locks it. A child forked at that moment (a new pane's
                    // PTY) briefly inherits retention's descriptor and with it
                    // the lock, so the unlinked file reads as locked. Take the
                    // next name, as for the unlocked case below.
                    let unlinked = error.kind() == std::io::ErrorKind::WouldBlock
                        && std::fs::symlink_metadata(&path)
                            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
                    if unlinked {
                        drop(file);
                        continue;
                    }
                    kettle_state::discard_created_private_file(file, &path);
                    return Err(error);
                }
                let current = match std::fs::symlink_metadata(&path) {
                    Ok(current) => current,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error),
                };
                ensure_same_file(&file.metadata()?, &current, &path)?;
                return Ok((path, file));
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "could not allocate a unique recording name after 10000 attempts",
    ))
}

fn prepare_private_directory(directory: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(directory) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "recording directory must not be a symbolic link: {}",
                    directory.display()
                ),
            ));
        }
        Ok(metadata) if !metadata.is_dir() => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotADirectory,
                format!("{} is not a directory", directory.display()),
            ));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!(
                    "private recording directory was not created: {}",
                    directory.display()
                ),
            ));
        }
        Err(error) => return Err(error),
    }

    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    configure_private_directory_open(&mut options);
    let handle = options.open(directory)?;
    if !handle.metadata()?.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotADirectory,
            format!("{} is not a directory", directory.display()),
        ));
    }
    let current = std::fs::symlink_metadata(directory)?;
    if current.file_type().is_symlink() || !current.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "recording directory changed while it was being opened: {}",
                directory.display()
            ),
        ));
    }
    ensure_same_file(&handle.metadata()?, &current, directory)?;
    set_private_directory_mode(&handle)?;
    Ok(())
}

fn ensure_regular_file(file: &File, path: &Path) -> std::io::Result<()> {
    if file.metadata()?.file_type().is_file() {
        return Ok(());
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::InvalidInput,
        format!("recording path is not a regular file: {}", path.display()),
    ))
}

fn configure_private_directory_open(options: &mut std::fs::OpenOptions) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        };
        options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(not(any(unix, windows)))]
    let _ = options;
}

fn set_private_directory_mode(file: &File) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        file.set_permissions(std::fs::Permissions::from_mode(0o700))
    }
    #[cfg(not(unix))]
    {
        let _ = file;
        Ok(())
    }
}

fn ensure_same_file(
    opened: &std::fs::Metadata,
    current: &std::fs::Metadata,
    path: &Path,
) -> std::io::Result<()> {
    if same_file_identity(opened, current) {
        return Ok(());
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::InvalidInput,
        format!(
            "recording path changed while it was open: {}",
            path.display()
        ),
    ))
}

#[cfg(unix)]
fn same_file_identity(left: &std::fs::Metadata, right: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    left.dev() == right.dev() && left.ino() == right.ino()
}

#[cfg(not(unix))]
fn same_file_identity(left: &std::fs::Metadata, right: &std::fs::Metadata) -> bool {
    let left_type = left.file_type();
    let right_type = right.file_type();
    left_type.is_file() == right_type.is_file()
        && left_type.is_dir() == right_type.is_dir()
        && left_type.is_symlink() == right_type.is_symlink()
        && left.len() == right.len()
        && left.modified().ok() == right.modified().ok()
}

#[derive(Debug)]
struct RetentionCandidate {
    path: PathBuf,
    size: u64,
    modified: SystemTime,
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
}

/// Ordered oldest-to-newest by modification time, with the path breaking ties
/// so the order is total and deterministic across runs.
///
/// A `BinaryHeap` of these is a MAX-heap, so its top is the newest entry held —
/// exactly the one to evict when the bounded scan overflows, and exactly the
/// one retention is least likely to want to delete.
impl Ord for RetentionCandidate {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.modified
            .cmp(&other.modified)
            .then_with(|| self.path.cmp(&other.path))
    }
}

impl PartialOrd for RetentionCandidate {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for RetentionCandidate {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == std::cmp::Ordering::Equal
    }
}

impl Eq for RetentionCandidate {}

impl RetentionCandidate {
    /// The ordering key, borrowed. Must stay in step with [`Ord`] or the walk
    /// could revisit or skip entries.
    ///
    /// Borrowed because the scan compares this against the cursor once per
    /// directory entry: cloning the path there would allocate for every entry
    /// on every pass, which is the cost this scan exists to avoid.
    fn key(&self) -> (SystemTime, &Path) {
        (self.modified, self.path.as_path())
    }

    /// The same key, owned, so one pass can carry its cursor to the next.
    /// Taken once per pass rather than once per entry.
    fn owned_key(&self) -> (SystemTime, PathBuf) {
        (self.modified, self.path.clone())
    }

    fn matches(&self, metadata: &std::fs::Metadata) -> bool {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            metadata.dev() == self.device && metadata.ino() == self.inode
        }
        #[cfg(not(unix))]
        {
            metadata.file_type().is_file()
                && metadata.len() == self.size
                && metadata.modified().ok() == Some(self.modified)
        }
    }
}

/// Whether a name matches the grammar this module GENERATES, exactly.
///
/// Matching only the `kettle-session-` prefix and `.cast` suffix is far looser
/// than what is produced and breaks the promise that unrecognized files are
/// left alone. A user's own `kettle-session-important.cast` in the recording
/// directory would qualify, and if it were the oldest, private, regular and
/// unlocked, retention would delete it.
///
/// The generated shape is `kettle-session-<seconds>-<pid>-<sequence>.cast`, so
/// the middle must be exactly three non-empty decimal fields.
///
/// This narrows ownership; it does not prove it. A file that happens to match
/// the grammar exactly is still eligible, and only a provenance manifest could
/// close that. `docs/RECORDING.md` states the rule in those terms rather than
/// promising more than the code delivers.
fn is_generated_record_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix(DIRECTORY_RECORD_PREFIX) else {
        return false;
    };
    let Some(rest) = rest.strip_suffix(DIRECTORY_RECORD_SUFFIX) else {
        return false;
    };
    let mut fields = rest.split('-');
    let parsed = [fields.next(), fields.next(), fields.next()];
    if fields.next().is_some() {
        return false;
    }
    parsed.iter().all(|field| {
        field.is_some_and(|field| !field.is_empty() && field.bytes().all(|b| b.is_ascii_digit()))
    })
}

/// The smallest number of candidates a scan holds in memory.
///
/// Retention only ever deletes from the oldest end, so only the oldest few
/// entries are worth holding. Collecting and sorting every match would cost
/// O(n) memory and O(n log n) time to enforce a 50-file target. A directory
/// with a million matching names would allocate a path and a metadata record
/// for each, at recorder startup, on a liveness-sensitive path.
///
/// This is the floor rather than a fixed size because a scan too small for the
/// overage just means more passes — see [`retention_batch_for`].
const RETENTION_BATCH_MIN: usize = 128;

/// The largest number of candidates a scan holds in memory.
///
/// At roughly a path plus a metadata record each, a full batch is a few hundred
/// kilobytes — bounded regardless of how large the directory has grown, which
/// is the entire point of scanning in batches.
const RETENTION_BATCH_MAX: usize = 4096;

/// How large the next pass should be, given what the last one measured.
///
/// Each pass re-reads the directory, so a batch far smaller than the overage
/// turns one oversized directory into many full scans: clearing a 5,000-file
/// overage 128 at a time is about 40 of them, on a startup path. Sizing the
/// batch to the overage brings that to a handful while keeping memory bounded
/// by [`RETENTION_BATCH_MAX`].
///
/// A byte-only overage produces the floor, which is the right answer: being
/// over on bytes with few files means the files are large, so few deletions
/// clear it.
fn retention_batch_for(total_files: usize, max_files: usize) -> usize {
    total_files
        .saturating_sub(max_files)
        .clamp(RETENTION_BATCH_MIN, RETENTION_BATCH_MAX)
}

/// One bounded pass over the recording directory.
///
/// `oldest` holds at most the requested batch, oldest first. The totals cover
/// EVERY generated cast in the directory, not just the ones held, so the caps
/// stay exact no matter how much the scan had to discard.
struct RetentionScan {
    oldest: Vec<RetentionCandidate>,
    total_bytes: u64,
    total_files: usize,
}

/// Collect the oldest `batch` candidates ordered strictly after `after`, plus
/// the totals over the whole directory.
///
/// A bounded max-heap gives O(K) memory and O(n log K) time: the heap's max is
/// the NEWEST entry held, so pushing past the bound evicts exactly the one
/// least worth keeping.
fn scan_recording_directory(
    directory: &Path,
    after: Option<&(SystemTime, PathBuf)>,
    batch: usize,
) -> std::io::Result<RetentionScan> {
    let mut oldest: std::collections::BinaryHeap<RetentionCandidate> =
        std::collections::BinaryHeap::new();
    let mut total_bytes = 0_u64;
    let mut total_files = 0_usize;
    for entry in std::fs::read_dir(directory)? {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                log::warn!("record: could not inspect a retention entry: {error}");
                continue;
            }
        };
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !is_generated_record_name(name) {
            continue;
        }
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(_) => continue,
        };
        if !file_type.is_file() {
            continue;
        }
        let metadata = match entry.metadata() {
            Ok(metadata) => metadata,
            Err(_) => continue,
        };
        // Every generated cast counts toward the totals, including the ones
        // already examined by an earlier pass. Only the heap is windowed.
        total_bytes = total_bytes.saturating_add(metadata.len());
        total_files = total_files.saturating_add(1);
        let candidate = RetentionCandidate {
            path: entry.path(),
            size: metadata.len(),
            modified: metadata.modified().unwrap_or(UNIX_EPOCH),
            #[cfg(unix)]
            device: {
                use std::os::unix::fs::MetadataExt as _;
                metadata.dev()
            },
            #[cfg(unix)]
            inode: {
                use std::os::unix::fs::MetadataExt as _;
                metadata.ino()
            },
        };
        // Borrowed comparison: cloning the path to build a key here would
        // allocate once per directory entry per pass.
        if after.is_some_and(|(modified, path)| candidate.key() <= (*modified, path.as_path())) {
            continue;
        }
        oldest.push(candidate);
        if oldest.len() > batch {
            // The heap's max is the NEWEST entry held, so this drops exactly
            // the one least likely to be deleted.
            oldest.pop();
        }
    }
    Ok(RetentionScan {
        // Oldest first: `into_sorted_vec` yields ascending order under `Ord`.
        oldest: oldest.into_sorted_vec(),
        total_bytes,
        total_files,
    })
}

fn prune_recording_directory(
    directory: &Path,
    max_bytes: u64,
    max_files: usize,
) -> std::io::Result<()> {
    prune_recording_directory_after_scan(directory, max_bytes, max_files, || {})
}

fn prune_recording_directory_after_scan(
    directory: &Path,
    max_bytes: u64,
    max_files: usize,
    mut after_scan: impl FnMut(),
) -> std::io::Result<()> {
    // Keep this lock file in place so every process serializes on one inode.
    let Some(_retention_lock) =
        kettle_state::ExclusiveFileLock::try_acquire(&directory.join(".kettle-retention.lock"))?
    else {
        return Ok(());
    };
    // Windowing the scan must not narrow what retention is willing to examine.
    // A candidate that is locked, unreadable, or no longer the file the scan
    // saw is skipped for the next oldest, so a batch whose entries are all
    // active has to advance past them, not stop. The cursor is the (modified,
    // path) ordering key of the last candidate examined, so each pass considers
    // strictly newer entries and the walk covers the whole directory in bounded
    // memory.
    let mut after: Option<(SystemTime, PathBuf)> = None;
    let mut total_bytes;
    let mut total_files;
    // The first pass cannot know the overage, so it starts at the floor and
    // every pass after it is sized by what the previous one measured.
    let mut batch = RETENTION_BATCH_MIN;
    loop {
        let scan = scan_recording_directory(directory, after.as_ref(), batch)?;
        after_scan();
        total_bytes = scan.total_bytes;
        total_files = scan.total_files;
        batch = retention_batch_for(total_files, max_files);
        if total_bytes <= max_bytes && total_files <= max_files {
            return Ok(());
        }
        if scan.oldest.is_empty() {
            // Every generated cast has been examined and the caps are still
            // exceeded, so the rest are active or unreadable.
            break;
        }
        for candidate in scan.oldest {
            if total_bytes <= max_bytes && total_files <= max_files {
                return Ok(());
            }
            after = Some(candidate.owned_key());
            let file = match kettle_state::open_existing_private_file(&candidate.path) {
                Ok(file) => file,
                Err(_) => continue,
            };
            if ensure_regular_file(&file, &candidate.path).is_err() {
                continue;
            }
            // A metadata failure here is one unreadable file, not a reason to
            // abandon retention for every other cast in the directory.
            let Ok(metadata) = file.metadata() else {
                continue;
            };
            if !candidate.matches(&metadata) {
                continue;
            }
            match fs4::FileExt::try_lock(&file) {
                Ok(()) => {}
                Err(fs4::TryLockError::WouldBlock) => continue,
                Err(fs4::TryLockError::Error(_)) => continue,
            }
            // Consume the locked handle only after kettle-state has proved the
            // path still names that exact private file. Windows deletes through
            // the object handle; Unix unlinks relative to the verified parent.
            if kettle_state::remove_open_private_file(file, &candidate.path).is_ok() {
                total_bytes = total_bytes.saturating_sub(candidate.size);
                total_files = total_files.saturating_sub(1);
            }
        }
    }
    if total_bytes > max_bytes || total_files > max_files {
        log::warn!(
            "record: retention remains above its limit because active or unreadable casts were preserved (files={total_files}, bytes={total_bytes})"
        );
    }
    Ok(())
}

/// The asciicast v2 header line for a `cols`×`rows` grid. Pure (unit-tested).
fn header_line(cols: u16, rows: u16) -> String {
    format!(
        "{{\"version\":2,\"width\":{cols},\"height\":{rows},\"env\":{{\"TERM\":\"xterm-256color\",\"KETTLE\":\"{}\"}}}}",
        env!("CARGO_PKG_VERSION")
    )
}

/// One asciicast event line `[time, "code", "data"]` with `data` JSON-escaped
/// (control bytes / quotes / newlines handled by `serde_json`). Pure
/// (unit-tested) so the format is verifiable without a file.
fn event_line(time: f64, code: &str, data: &str) -> String {
    let data_json = serde_json::to_string(data).unwrap_or_else(|_| "\"\"".to_string());
    format!("[{time:.6}, \"{code}\", {data_json}]")
}

/// Keep raw input when enabled; otherwise replace each character with a dot.
/// This redacts input events only; recorded terminal output remains verbatim.
pub fn printable_token(text: &str, raw: bool) -> String {
    if raw {
        text.to_string()
    } else {
        "·".repeat(text.chars().count().max(1))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        RETENTION_BATCH_MAX, RETENTION_BATCH_MIN, RecordStatus, Recorder, RecordingTarget,
        event_line, header_line, is_generated_record_name, printable_token,
        prune_recording_directory, retention_batch_for, scan_recording_directory, test_tempdir,
    };
    use crate::persistence::{MAX_PERSISTENCE_ITEM_BYTES, PersistenceLimits};
    use std::io::Write as _;
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::{Duration, Instant};

    #[test]
    fn a_dropped_or_zero_limit_falls_back_to_the_shipped_default() {
        // Local slots, not the statics: the directory tests read those.
        let slot = std::sync::atomic::AtomicU64::new(64 * 1024 * 1024);
        super::store_limit_u64(
            &slot,
            super::MAX_RECORD_BYTES,
            super::MIN_RECORD_BYTES,
            super::MAX_RECORD_BYTES,
        );
        assert_eq!(
            slot.load(std::sync::atomic::Ordering::Relaxed),
            super::MAX_RECORD_BYTES,
            "dropping the key restores the default"
        );
        super::store_limit_u64(&slot, 0, super::MIN_RECORD_BYTES, super::MAX_RECORD_BYTES);
        assert_eq!(
            slot.load(std::sync::atomic::Ordering::Relaxed),
            super::MAX_RECORD_BYTES,
            "zero falls back, never applies"
        );
        // A budget too small to hold the header would stop every recording
        // from starting, so it falls back exactly as zero does.
        super::store_limit_u64(
            &slot,
            super::MIN_RECORD_BYTES - 1,
            super::MIN_RECORD_BYTES,
            super::MAX_RECORD_BYTES,
        );
        assert_eq!(
            slot.load(std::sync::atomic::Ordering::Relaxed),
            super::MAX_RECORD_BYTES,
            "under the floor falls back"
        );
        super::store_limit_u64(
            &slot,
            64 * 1024 * 1024,
            super::MIN_RECORD_BYTES,
            super::MAX_RECORD_BYTES,
        );
        assert_eq!(
            slot.load(std::sync::atomic::Ordering::Relaxed),
            64 * 1024 * 1024,
            "a positive budget lowers the limit"
        );

        let files = std::sync::atomic::AtomicUsize::new(20);
        super::store_limit_usize(&files, 0, 1, super::MAX_RECORD_FILES);
        assert_eq!(
            files.load(std::sync::atomic::Ordering::Relaxed),
            super::MAX_RECORD_FILES
        );
        super::store_limit_usize(&files, 20, 1, super::MAX_RECORD_FILES);
        assert_eq!(files.load(std::sync::atomic::Ordering::Relaxed), 20);
    }

    #[test]
    fn a_unit_slip_directory_budget_cannot_wipe_the_namespace() {
        // `record-max-directory-bytes = 500` from someone who meant 500 MB must
        // fall back, not reach prune_recording_directory and delete every
        // completed cast.
        let slot = std::sync::atomic::AtomicU64::new(super::MAX_RECORD_DIRECTORY_BYTES);
        super::store_limit_u64(
            &slot,
            500,
            super::MIN_RECORD_DIRECTORY_BYTES,
            super::MAX_RECORD_DIRECTORY_BYTES,
        );
        assert_eq!(
            slot.load(std::sync::atomic::Ordering::Relaxed),
            super::MAX_RECORD_DIRECTORY_BYTES,
            "a sub-floor directory budget must not reach retention"
        );
    }

    #[test]
    fn min_record_bytes_clears_the_largest_possible_header() {
        // The floor only means anything if it exceeds every header this crate
        // can emit; u16::MAX on both axes is the widest one.
        let widest = super::header_line(u16::MAX, u16::MAX).len() as u64 + 1;
        assert!(
            super::MIN_RECORD_BYTES > widest,
            "floor {} must clear the {widest}-byte header",
            super::MIN_RECORD_BYTES
        );
    }

    #[derive(Clone)]
    struct ControlledSink {
        shared: Arc<(Mutex<ControlledSinkState>, Condvar)>,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum SinkMode {
        Pass,
        Block,
        Fail,
    }

    struct ControlledSinkState {
        bytes: Vec<u8>,
        mode: SinkMode,
        entered: bool,
        fail_flush: bool,
        /// Counted so a test can prove the worker's timed flush actually runs
        /// while a producer keeps writing, rather than only once the stream
        /// goes idle.
        flushes: usize,
    }

    impl ControlledSink {
        fn new() -> Self {
            Self {
                shared: Arc::new((
                    Mutex::new(ControlledSinkState {
                        bytes: Vec::new(),
                        mode: SinkMode::Pass,
                        entered: false,
                        fail_flush: false,
                        flushes: 0,
                    }),
                    Condvar::new(),
                )),
            }
        }

        fn set_mode(&self, mode: SinkMode) {
            let (state, wake) = &*self.shared;
            let mut state = state.lock().unwrap();
            state.mode = mode;
            state.entered = false;
            wake.notify_all();
        }

        fn wait_until_entered(&self) {
            let (state, wake) = &*self.shared;
            let deadline = Instant::now() + Duration::from_secs(2);
            let mut state = state.lock().unwrap();
            while !state.entered {
                let remaining = deadline.saturating_duration_since(Instant::now());
                assert!(
                    !remaining.is_zero(),
                    "persistence worker never entered the sink"
                );
                let waited = wake.wait_timeout(state, remaining).unwrap();
                state = waited.0;
            }
        }

        fn fail_flush(&self) {
            let (state, _) = &*self.shared;
            state.lock().unwrap().fail_flush = true;
        }

        fn bytes(&self) -> Vec<u8> {
            self.shared.0.lock().unwrap().bytes.clone()
        }

        fn flushes(&self) -> usize {
            self.shared.0.lock().unwrap().flushes
        }
    }

    impl std::io::Write for ControlledSink {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            let (state, wake) = &*self.shared;
            let mut state = state.lock().unwrap();
            loop {
                match state.mode {
                    SinkMode::Pass => {
                        state.bytes.extend_from_slice(bytes);
                        return Ok(bytes.len());
                    }
                    SinkMode::Fail => {
                        state.entered = true;
                        wake.notify_all();
                        return Err(std::io::Error::other("injected persistence failure"));
                    }
                    SinkMode::Block => {
                        state.entered = true;
                        wake.notify_all();
                        state = wake.wait(state).unwrap();
                    }
                }
            }
        }

        fn flush(&mut self) -> std::io::Result<()> {
            let (state, wake) = &*self.shared;
            let mut state = state.lock().unwrap();
            state.flushes += 1;
            wake.notify_all();
            if state.fail_flush {
                state.entered = true;
                wake.notify_all();
                Err(std::io::Error::other("injected flush failure"))
            } else {
                Ok(())
            }
        }
    }

    fn parse_cast(bytes: &[u8]) -> Vec<serde_json::Value> {
        std::str::from_utf8(bytes)
            .expect("cast must be UTF-8")
            .lines()
            .map(|line| serde_json::from_str(line).expect("every cast line must be valid JSON"))
            .collect()
    }

    #[test]
    fn header_is_valid_asciicast_v2_json() {
        let h = header_line(120, 40);
        let v: serde_json::Value = serde_json::from_str(&h).expect("header must be valid JSON");
        assert_eq!(v["version"], 2);
        assert_eq!(v["width"], 120);
        assert_eq!(v["height"], 40);
    }

    #[test]
    fn event_line_is_valid_json_and_escapes_control_bytes() {
        // Output containing a quote, a newline and an ESC must round-trip as a
        // single valid JSON array (no literal newline breaking the NDJSON line).
        let line = event_line(1.5, "o", "he\"llo\n\x1b[0m");
        assert!(
            !line[1..].contains('\n'),
            "control newline must be escaped, not literal: {line}"
        );
        let v: serde_json::Value = serde_json::from_str(&line).expect("event must be valid JSON");
        assert_eq!(v[0], 1.5);
        assert_eq!(v[1], "o");
        assert_eq!(v[2], "he\"llo\n\x1b[0m");
    }

    #[test]
    fn event_time_has_microsecond_precision() {
        let line = event_line(0.123456, "o", "x");
        assert!(line.starts_with("[0.123456, \"o\","), "{line}");
    }

    /// The worker's timed flush must survive a producer that never stops
    /// writing. Once the deadline passes, the computed timeout is zero, and a
    /// zero timeout yields the ready item rather than `Timeout`, so relying on
    /// it starves the flush arm for as long as output keeps arriving. Buffered
    /// data would then sit past the bound and a flush failure would stay
    /// invisible for exactly as long, defeating the visible-failure design.
    #[test]
    fn timed_flush_runs_while_a_producer_keeps_writing() {
        use std::sync::mpsc::{Receiver, Sender, channel};

        struct GatedSink {
            sink: ControlledSink,
            entered: Sender<()>,
            resume: Receiver<()>,
            gated: bool,
        }

        impl std::io::Write for GatedSink {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                let written = self.sink.write(bytes)?;
                if self.gated {
                    self.entered.send(()).map_err(std::io::Error::other)?;
                    self.resume
                        .recv_timeout(Duration::from_secs(2))
                        .map_err(std::io::Error::other)?;
                }
                Ok(written)
            }

            fn flush(&mut self) -> std::io::Result<()> {
                self.gated = true;
                self.sink.flush()
            }
        }

        let sink = ControlledSink::new();
        let (entered_tx, entered_rx) = channel();
        let (resume_tx, resume_rx) = channel();
        let mut recorder = Recorder::start_with_test_writer(
            Box::new(GatedSink {
                sink: sink.clone(),
                entered: entered_tx,
                resume: resume_rx,
                gated: false,
            }),
            80,
            24,
            false,
            super::MAX_RECORD_BYTES,
            PersistenceLimits::default(),
        )
        .unwrap();
        let startup_flushes = sink.flushes();
        let wait_for_write = || {
            entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("persistence worker never entered the gated write");
        };

        recorder.record_output(b"first");
        wait_for_write();
        recorder.record_output(b"second");
        resume_tx.send(()).unwrap();
        wait_for_write();
        recorder.record_output(b"third");
        // The first write made the worker dirty, and the third stays queued
        // while the second write holds the worker across its flush deadline.
        std::thread::sleep(crate::persistence::DEFAULT_FLUSH_INTERVAL * 2);
        resume_tx.send(()).unwrap();
        wait_for_write();
        let flushes_while_busy = sink.flushes();
        resume_tx.send(()).unwrap();

        recorder.finish();
        assert!(
            flushes_while_busy > startup_flushes,
            "the worker never flushed while output kept arriving; \
             a busy producer starves the {:?} bound",
            crate::persistence::DEFAULT_FLUSH_INTERVAL
        );
    }

    #[test]
    fn stalled_sink_never_blocks_recording_caller() {
        let sink = ControlledSink::new();
        let mut recorder = Recorder::start_with_test_writer(
            Box::new(sink.clone()),
            80,
            24,
            false,
            super::MAX_RECORD_BYTES,
            PersistenceLimits::default(),
        )
        .unwrap();
        sink.set_mode(SinkMode::Block);
        recorder.record_output(b"worker enters the injected stall");
        sink.wait_until_entered();

        let started = Instant::now();
        recorder.record_output(b"caller remains live");
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(100),
            "queue admission waited for the stalled sink: {elapsed:?}"
        );

        sink.set_mode(SinkMode::Pass);
        recorder.finish();
        let events = parse_cast(&sink.bytes());
        assert!(events.iter().any(|event| event[2] == "caller remains live"));
    }

    #[test]
    fn asynchronous_finish_and_drop_never_wait_for_stalled_close() {
        let sink = ControlledSink::new();
        let mut recorder = Recorder::start_with_test_writer(
            Box::new(sink.clone()),
            80,
            24,
            false,
            super::MAX_RECORD_BYTES,
            PersistenceLimits::default(),
        )
        .unwrap();
        sink.set_mode(SinkMode::Block);
        recorder.record_output(b"worker remains stalled during shutdown");
        sink.wait_until_entered();

        let started = Instant::now();
        recorder.begin_finish();
        drop(recorder);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "asynchronous close waited for the stalled sink"
        );
        let prefix = parse_cast(&sink.bytes());
        assert_eq!(
            prefix.len(),
            1,
            "an exit while the worker is stalled must leave a valid header-only prefix"
        );
        sink.set_mode(SinkMode::Pass);
    }

    #[test]
    fn zero_bound_finish_marks_a_stalled_sink_without_waiting() {
        let sink = ControlledSink::new();
        let mut recorder = Recorder::start_with_test_writer(
            Box::new(sink.clone()),
            80,
            24,
            false,
            super::MAX_RECORD_BYTES,
            PersistenceLimits::default(),
        )
        .unwrap();
        sink.set_mode(SinkMode::Block);
        recorder.record_output(b"deadline-path output");
        sink.wait_until_entered();

        let started = Instant::now();
        assert!(!recorder.finish_with_timeout(Duration::ZERO));
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "a zero-bound finish waited for the stalled filesystem"
        );
        assert_eq!(recorder.status(), RecordStatus::IoError);
        assert_eq!(parse_cast(&sink.bytes()).len(), 1);
        sink.set_mode(SinkMode::Pass);
    }

    #[test]
    fn overload_stops_capture_visibly_and_keeps_cast_valid() {
        let sink = ControlledSink::new();
        let mut recorder = Recorder::start_with_test_writer(
            Box::new(sink.clone()),
            80,
            24,
            false,
            super::MAX_RECORD_BYTES,
            PersistenceLimits::for_test(1, 1024 * 1024, MAX_PERSISTENCE_ITEM_BYTES),
        )
        .unwrap();
        sink.set_mode(SinkMode::Block);
        recorder.record_output(b"accepted before stall");
        sink.wait_until_entered();
        recorder.record_output(b"accepted in bounded queue");
        recorder.record_output(b"must not be silently dropped");

        assert_eq!(recorder.status(), RecordStatus::Overloaded);
        assert_eq!(
            recorder.take_status_change(),
            Some(RecordStatus::Overloaded),
            "the owner must receive an observable incomplete-trace edge"
        );
        sink.set_mode(SinkMode::Pass);
        recorder.finish();

        let events = parse_cast(&sink.bytes());
        let output: String = events
            .iter()
            .skip(1)
            .filter(|event| event[1] == "o")
            .filter_map(|event| event[2].as_str())
            .collect();
        assert_eq!(
            output, "accepted before stallaccepted in bounded queue",
            "everything admitted before overload must drain, and later output must stop"
        );
    }

    #[test]
    fn failing_sink_is_reported_without_blocking_and_leaves_valid_prefix() {
        let sink = ControlledSink::new();
        let mut recorder = Recorder::start_with_test_writer(
            Box::new(sink.clone()),
            80,
            24,
            false,
            super::MAX_RECORD_BYTES,
            PersistenceLimits::default(),
        )
        .unwrap();
        sink.set_mode(SinkMode::Fail);

        let started = Instant::now();
        recorder.record_output(b"injected write failure");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "record_output waited for an injected write error"
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        while recorder.status() == RecordStatus::Recording && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert_eq!(recorder.status(), RecordStatus::IoError);
        assert_eq!(recorder.take_status_change(), Some(RecordStatus::IoError));
        let events = parse_cast(&sink.bytes());
        assert_eq!(events.len(), 1, "the last committed prefix is the header");
    }

    #[test]
    fn worker_owned_flush_deadline_reports_a_silent_tail_failure() {
        let sink = ControlledSink::new();
        let mut recorder = Recorder::start_with_test_writer(
            Box::new(sink.clone()),
            80,
            24,
            false,
            super::MAX_RECORD_BYTES,
            PersistenceLimits::default(),
        )
        .unwrap();
        let (wake_tx, wake_rx) = std::sync::mpsc::sync_channel(1);
        recorder.set_failure_waker(Arc::new(move || {
            let _ = wake_tx.try_send(());
        }));
        sink.fail_flush();
        recorder.record_output(b"no later event drives a flush");

        wake_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("the worker's precise stale-flush deadline must publish failure");
        assert_eq!(recorder.status(), RecordStatus::IoError);
        let events = parse_cast(&sink.bytes());
        assert!(
            events
                .iter()
                .any(|event| event[2] == "no later event drives a flush")
        );
    }

    #[test]
    fn printable_token_redacts_unless_raw() {
        // Default: each char collapses to a class glyph — count/timing survive,
        // the secret content does not.
        assert_eq!(printable_token("p", false), "·");
        assert_eq!(printable_token("abc", false), "···");
        assert!(
            !printable_token("hunter2", false).contains('h'),
            "redacted token must not leak the typed characters"
        );
        // Raw opt-in: literal characters are kept.
        assert_eq!(printable_token("abc", true), "abc");
    }

    /// A multibyte codepoint split across two
    /// `record_output` chunks must decode whole, not mangle into U+FFFD halves.
    #[test]
    fn record_output_stitches_split_utf8_across_chunks() {
        use std::io::Read;
        let temp = test_tempdir();
        let path = temp.path().join("utf8.cast");
        {
            let mut rec = super::Recorder::start(&path, 80, 24, false).expect("start");
            // "é" = 0xC3 0xA9; "中" = 0xE4 0xB8 0xAD. Split each across chunks.
            rec.record_output(&[b'a', 0xC3]); // 'a' + first byte of 'é'
            rec.record_output(&[0xA9, 0xE4, 0xB8]); // rest of 'é' + first 2 of '中'
            rec.record_output(&[0xAD, b'b']); // last of '中' + 'b'
            rec.finish();
        }
        let mut s = String::new();
        std::fs::File::open(&path)
            .unwrap()
            .read_to_string(&mut s)
            .unwrap();
        // Collect all `o` event payloads, concatenated.
        let joined: String = s
            .lines()
            .skip(1)
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .filter(|v| v[1] == "o")
            .filter_map(|v| v[2].as_str().map(String::from))
            .collect();
        assert_eq!(
            joined, "aé中b",
            "split multibyte codepoints must reassemble whole"
        );
        assert!(
            !joined.contains('\u{FFFD}'),
            "no replacement chars: {joined:?}"
        );
    }

    /// Decoding bytes that are never valid UTF-8 must stay linear. Draining per
    /// invalid run made it quadratic: 1 MiB of `0xff` took 13.3 s against
    /// 26 ms linear. The 2 s bound separates the two by two orders of
    /// magnitude either way. This times the decoder directly, because
    /// `record_output` splits input into 16 KiB pieces, which would hide a
    /// quadratic decoder under the bound.
    #[test]
    fn decoding_an_invalid_utf8_read_is_linear() {
        const LEN: usize = 1024 * 1024;
        let payload = vec![0xff_u8; LEN];
        let started = std::time::Instant::now();
        let (text, consumed) = super::decode_lossy_prefix(&payload);
        let elapsed = started.elapsed();
        assert_eq!(consumed, LEN);
        assert_eq!(
            text.chars().count(),
            LEN,
            "one replacement per invalid byte"
        );
        assert!(
            elapsed < std::time::Duration::from_secs(2),
            "invalid-UTF-8 decoding is not linear: {elapsed:?} for {LEN} bytes"
        );
    }

    /// A read of bytes that are never valid UTF-8 is recorded losslessly: one
    /// replacement per invalid run.
    #[test]
    fn hostile_invalid_utf8_chunk_is_recorded_losslessly() {
        use std::io::Read;

        const CHUNK: usize = 1024 * 1024;
        let temp = test_tempdir();
        let path = temp.path().join("invalid.cast");
        let payload = vec![0xff_u8; CHUNK];
        {
            let mut rec = super::Recorder::start(&path, 80, 24, false).expect("start");
            rec.record_output(&payload);
            rec.finish();
        }

        let mut s = String::new();
        std::fs::File::open(&path)
            .unwrap()
            .read_to_string(&mut s)
            .unwrap();
        let joined: String = s
            .lines()
            .skip(1)
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .filter(|v| v[1] == "o")
            .filter_map(|v| v[2].as_str().map(String::from))
            .collect();

        // The trace stays valid UTF-8 rather than truncating the child's
        // output. The rule is one replacement per invalid *run*, not per byte,
        // and a run can span several bytes. On this input the two coincide.
        // `0xff` can never begin a sequence, so `error_len()` is 1 and every
        // byte is its own run.
        assert_eq!(
            joined.chars().count(),
            CHUNK,
            "each 0xff is its own invalid run, so each must yield one replacement"
        );
        assert!(
            joined.chars().all(|c| c == '\u{FFFD}'),
            "an all-invalid chunk must decode to replacements only"
        );
    }

    /// An incomplete trailing sequence is carried to the next chunk, not
    /// replaced, even when invalid runs precede it in the same chunk.
    #[test]
    fn invalid_runs_and_a_split_codepoint_survive_together() {
        use std::io::Read;
        let temp = test_tempdir();
        let path = temp.path().join("mixed.cast");
        {
            let mut rec = super::Recorder::start(&path, 80, 24, false).expect("start");
            // [valid][invalid][valid][incomplete] in one chunk, then its tail.
            rec.record_output(&[b'a', 0xff, b'b', 0xff, 0xff, b'c', 0xE4, 0xB8]);
            rec.record_output(&[0xAD, b'd']);
            rec.finish();
        }
        let mut s = String::new();
        std::fs::File::open(&path)
            .unwrap()
            .read_to_string(&mut s)
            .unwrap();
        let joined: String = s
            .lines()
            .skip(1)
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .filter(|v| v[1] == "o")
            .filter_map(|v| v[2].as_str().map(String::from))
            .collect();
        assert_eq!(
            joined, "a\u{FFFD}b\u{FFFD}\u{FFFD}c中d",
            "invalid runs replace one-for-one while a split codepoint reassembles"
        );
    }

    #[test]
    fn writes_a_replayable_asciicast_file() {
        use std::io::Read;
        let temp = test_tempdir();
        let path = temp.path().join("replay.cast");
        {
            let mut rec = super::Recorder::start(&path, 80, 24, false).expect("start recorder");
            rec.record_output(b"hello\r\n");
            rec.record_resize(100, 30);
            rec.record_output(b"\x1b[31mred\x1b[0m");
            rec.finish();
        }
        let mut s = String::new();
        std::fs::File::open(&path)
            .unwrap()
            .read_to_string(&mut s)
            .unwrap();
        let mut lines = s.lines();
        let header: serde_json::Value = serde_json::from_str(lines.next().unwrap()).unwrap();
        assert_eq!(header["version"], 2);
        assert_eq!(header["width"], 80);
        assert_eq!(header["height"], 24);
        let events: Vec<serde_json::Value> = lines
            .map(|l| serde_json::from_str(l).expect("each event is valid JSON"))
            .collect();
        assert!(
            events.iter().any(|e| e[1] == "o" && e[2] == "hello\r\n"),
            "output event missing"
        );
        assert!(
            events.iter().any(|e| e[1] == "r" && e[2] == "100x30"),
            "resize event missing"
        );
    }

    #[test]
    fn asynchronous_target_start_is_lossless_and_replayable() {
        let temp = test_tempdir();
        let path = temp.path().join("async-replay.cast");
        let mut recorder =
            Recorder::start_target_async(&RecordingTarget::File(path.clone()), 80, 24, false)
                .unwrap();
        recorder.record_output(b"opening output");
        recorder.record_resize(120, 40);
        recorder.record_output(b"closing output");
        recorder.finish();

        let events = parse_cast(&std::fs::read(&path).unwrap());
        let output: String = events
            .iter()
            .skip(1)
            .filter(|event| event[1] == "o")
            .filter_map(|event| event[2].as_str())
            .collect();
        assert_eq!(output, "opening outputclosing output");
        assert!(
            events
                .iter()
                .any(|event| event[1] == "r" && event[2] == "120x40")
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn asynchronous_target_lock_failure_is_observable() {
        let temp = test_tempdir();
        let path = temp.path().join("async-active.cast");
        let active = Recorder::start(&path, 80, 24, false).unwrap();
        let mut rejected =
            Recorder::start_target_async(&RecordingTarget::File(path), 80, 24, false).unwrap();

        let deadline = Instant::now() + Duration::from_secs(2);
        while rejected.status() == RecordStatus::Recording && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert_eq!(rejected.status(), RecordStatus::IoError);
        assert_eq!(rejected.take_status_change(), Some(RecordStatus::IoError));
        drop(active);
    }

    #[test]
    fn directory_target_creates_unique_locked_private_casts() {
        let temp = test_tempdir();
        let directory = temp.path().join("missing records");
        let target = RecordingTarget::Directory(directory.clone());
        let (first, first_path) = Recorder::start_target(&target, 80, 24, false).unwrap();
        let (second, second_path) = Recorder::start_target(&target, 80, 24, false).unwrap();

        assert_ne!(first_path, second_path);
        assert_eq!(first.status(), RecordStatus::Recording);
        assert_eq!(second.status(), RecordStatus::Recording);
        assert!(first_path.starts_with(&directory));
        assert!(second_path.starts_with(&directory));
        assert!(
            first_path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("kettle-session-")
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&directory).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert_eq!(
                std::fs::metadata(&first_path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn explicit_active_file_is_not_truncated_by_a_second_recorder() {
        let temp = test_tempdir();
        let path = temp.path().join("explicit.cast");
        let mut first = Recorder::start(&path, 80, 24, false).unwrap();
        first.record_output(b"preserve me");
        first.flush_if_stale();

        let error = match Recorder::start(&path, 80, 24, false) {
            Ok(_) => panic!("a second recorder must not acquire an active file"),
            Err(error) => error,
        };
        assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
        drop(first);
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("preserve me")
        );

        let replacement = Recorder::start(&path, 100, 30, false).unwrap();
        drop(replacement);
        assert!(
            !std::fs::read_to_string(&path)
                .unwrap()
                .contains("preserve me"),
            "an inactive explicit target preserves the historical overwrite behavior"
        );
    }

    /// A child forked while a recorder holds its file keeps a copy of the
    /// descriptor until it execs, as a new pane's shell does between fork and
    /// exec. A recorder that stops releases its lock all the same, so the next
    /// recorder on that file starts instead of finding it in use.
    #[cfg(unix)]
    #[test]
    fn a_stopped_recorder_releases_its_lock_while_a_forked_child_holds_the_file() {
        use std::io::{Read as _, Write as _};
        use std::os::fd::AsRawFd as _;
        use std::os::unix::process::CommandExt as _;

        let temp = test_tempdir();
        let path = temp.path().join("forked.cast");
        let first = Recorder::start(&path, 80, 24, false).unwrap();
        let (mut ready_rx, ready_tx) = std::io::pipe().unwrap();
        let (go_rx, mut go_tx) = std::io::pipe().unwrap();
        let (ready, go) = (ready_tx.as_raw_fd(), go_rx.as_raw_fd());
        let mut command = std::process::Command::new("/usr/bin/true");
        // SAFETY: the hook calls only write and read, which are async-signal
        // safe and allocate nothing, on two descriptors the parent keeps open
        // until the child has exec'd.
        unsafe {
            command.pre_exec(move || {
                let mut byte = 0u8;
                let _ = libc::write(ready, (&raw const byte).cast(), 1);
                let _ = libc::read(go, (&raw mut byte).cast(), 1);
                Ok(())
            });
        }
        // `spawn` returns once the child has exec'd, so it runs beside the
        // test, which holds the child between fork and exec meanwhile. The
        // spawner owns the parent's write end of the readiness pipe and drops
        // it once `spawn` returns, so a spawn that fails before the hook runs,
        // as under a process limit, ends the wait below with EOF.
        let spawner = std::thread::spawn(move || {
            let spawned = command.spawn();
            drop(ready_tx);
            spawned.and_then(|mut child| child.wait())
        });
        let mut poll_fd = libc::pollfd {
            fd: ready_rx.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: poll_fd is a live, exclusively writable pollfd and the count
        // is one; sixty seconds only stops a hang.
        let polled = unsafe { libc::poll(&mut poll_fd, 1, 60_000) };
        assert_eq!(polled, 1, "the child never reached its pre_exec hook");
        let mut byte = [0];
        if ready_rx.read(&mut byte).unwrap() == 0 {
            let error = spawner.join().unwrap().unwrap_err();
            panic!("the forked child could not start: {error}");
        }
        drop(first);
        let replacement = Recorder::start(&path, 100, 30, false);
        go_tx.write_all(b"g").unwrap();
        assert!(spawner.join().unwrap().unwrap().success());
        assert!(
            replacement.is_ok(),
            "the stopped recorder's lock stayed with the forked child: {:?}",
            replacement.err()
        );
    }

    #[cfg(unix)]
    #[test]
    fn explicit_recording_refuses_a_symbolic_link_without_touching_its_target() {
        use std::os::unix::fs::symlink;

        let temp = test_tempdir();
        let target = temp.path().join("target.cast");
        let link = temp.path().join("record.cast");
        std::fs::write(&target, b"do not truncate").unwrap();
        symlink(&target, &link).unwrap();

        let error = match Recorder::start(&link, 80, 24, false) {
            Ok(_) => panic!("an explicit recording target must not follow a symlink"),
            Err(error) => error,
        };
        assert!(
            error.raw_os_error() == Some(libc::ELOOP)
                || error.kind() == std::io::ErrorKind::InvalidInput,
            "unexpected error: {error}"
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"do not truncate");
    }

    #[cfg(unix)]
    #[test]
    fn directory_recording_refuses_a_symbolic_link_without_creating_a_cast() {
        use std::os::unix::fs::symlink;

        let temp = test_tempdir();
        let target = temp.path().join("actual");
        let link = temp.path().join("records");
        std::fs::create_dir(&target).unwrap();
        symlink(&target, &link).unwrap();

        let result = Recorder::start_target(&RecordingTarget::Directory(link), 80, 24, false);
        assert!(result.is_err());
        assert_eq!(std::fs::read_dir(target).unwrap().count(), 0);
    }

    #[test]
    fn session_limit_stops_before_a_partial_event() {
        let temp = test_tempdir();
        let path = temp.path().join("bounded.cast");
        let file = super::open_private(&path).unwrap();
        let max_bytes = (header_line(80, 24).len() + 180) as u64;
        let mut recorder = Recorder::start_with_file(file, 80, 24, false, max_bytes).unwrap();
        recorder.record_output(b"small");
        recorder.record_output(&vec![b'x'; 1024]);

        assert_eq!(recorder.status(), RecordStatus::LimitReached);
        assert!(recorder.bytes_written() <= max_bytes);
        drop(recorder);
        let contents = std::fs::read_to_string(path).unwrap();
        assert!(!contents.contains(&"x".repeat(1024)));
        assert!(contents.contains("kettle:record_limit"));
        for line in contents.lines() {
            serde_json::from_str::<serde_json::Value>(line).expect("no partial JSON event");
        }
    }

    #[cfg(unix)]
    #[test]
    fn recording_allocation_retries_if_retention_unlinked_it_before_lock() {
        let temp = test_tempdir();
        let mut other = None;
        let mut retired = None;
        let (path, file) =
            super::create_unique_private_recording_before_lock(temp.path(), |path| {
                if other.is_none() {
                    other = Some(super::create_unique_private_recording(temp.path()).unwrap());
                    prune_recording_directory(temp.path(), u64::MAX, 1).unwrap();
                    assert!(
                        !path.exists(),
                        "retention removed the not-yet-locked recording"
                    );
                    retired = Some(path.to_owned());
                }
            })
            .unwrap();
        assert!(
            path.exists(),
            "a successful recording must retain its directory entry"
        );
        assert_ne!(Some(&path), retired.as_ref());
        super::ensure_same_file(
            &file.metadata().unwrap(),
            &std::fs::metadata(&path).unwrap(),
            &path,
        )
        .unwrap();
        drop(other);
    }

    /// A child forked while retention held its lock keeps that lock after
    /// retention unlinks the file. Allocation must take the next name rather
    /// than fail.
    #[cfg(unix)]
    #[test]
    fn recording_allocation_retries_if_an_unlinked_file_is_still_locked() {
        let temp = test_tempdir();
        let mut lingering = None;
        let (path, _file) =
            super::create_unique_private_recording_before_lock(temp.path(), |path| {
                if lingering.is_none() {
                    let held = std::fs::File::open(path).unwrap();
                    fs4::FileExt::try_lock(&held).unwrap();
                    std::fs::remove_file(path).unwrap();
                    lingering = Some((path.to_owned(), held));
                }
            })
            .unwrap();
        let (retired, _held) = lingering.unwrap();
        assert_ne!(path, retired);
        assert!(path.exists());
    }

    #[test]
    fn failed_managed_header_preserves_completed_recordings() {
        let temp = test_tempdir();
        for index in 0..super::record_max_files() {
            let path = temp.path().join(format!("kettle-session-{index}-1-0.cast"));
            let mut file = kettle_state::create_private_file_new(&path).unwrap();
            writeln!(file, "{}", header_line(80, 24)).unwrap();
        }
        let mut writer =
            super::LazyTargetCastWriter::new(RecordingTarget::Directory(temp.path().to_owned()));
        writer.open().unwrap();
        let paths = std::fs::read_dir(temp.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "cast")
            })
            .collect::<Vec<_>>();
        assert_eq!(
            paths.len(),
            super::record_max_files() + 1,
            "opening an empty replacement must not prune completed casts"
        );
        let new_path = paths
            .iter()
            .find(|path| std::fs::metadata(path).unwrap().len() == 0)
            .unwrap();
        // Windows cleanup needs DELETE access from the original creation handle.
        writer.writer.as_mut().unwrap().fail_next_write = true;
        writer
            .writer
            .as_ref()
            .unwrap()
            .file
            .set_len(0)
            .expect("write failure injection must preserve the writable creation handle");
        assert_eq!(
            writer
                .write_all(format!("{}\n", header_line(80, 24)).as_bytes())
                .unwrap_err()
                .to_string(),
            "injected recording write failure",
        );
        assert!(
            !new_path.exists(),
            "failed initialization must discard the empty cast"
        );
        assert_eq!(
            scan_recording_directory(temp.path(), None, 100)
                .unwrap()
                .total_files,
            super::record_max_files()
        );
    }

    #[test]
    fn overlapping_retention_passes_preserve_the_shared_budget() {
        let temp = test_tempdir();
        for index in 0..3 {
            let path = temp.path().join(format!("kettle-session-{index}-1-0.cast"));
            kettle_state::create_private_file_new(&path).unwrap();
        }
        let mut competed = false;
        super::prune_recording_directory_after_scan(temp.path(), u64::MAX, 2, || {
            if !competed {
                competed = true;
                prune_recording_directory(temp.path(), u64::MAX, 2).unwrap();
            }
        })
        .unwrap();
        assert_eq!(
            scan_recording_directory(temp.path(), None, 10)
                .unwrap()
                .total_files,
            2,
            "overlapping retention passes must delete only the shared overage"
        );
    }

    #[test]
    fn retention_preserves_active_and_preexisting_casts() {
        let temp = test_tempdir();
        let directory = temp.path();
        let legacy = directory.join("session-1718900000.cast");
        std::fs::write(&legacy, b"legacy recording").unwrap();

        let mut owned = Vec::new();
        for index in 0..5 {
            let path = directory.join(format!("kettle-session-{index:03}-1-0.cast"));
            let mut file = kettle_state::create_private_file_new(&path).unwrap();
            file.write_all(&[b'x'; 10]).unwrap();
            owned.push(path);
        }
        let active = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&owned[0])
            .unwrap();
        fs4::FileExt::try_lock(&active).unwrap();

        prune_recording_directory(directory, 100, 2).unwrap();

        assert!(legacy.exists(), "legacy namespace must never be pruned");
        assert!(owned[0].exists(), "an active Kettle cast must be preserved");
        let remaining = owned.iter().filter(|path| path.exists()).count();
        assert_eq!(remaining, 2, "oldest unlocked Kettle casts are pruned");
    }

    /// The generator emits `kettle-session-<u64>-<u32>-<u32>.cast` and nothing
    /// else, so retention must accept exactly that and refuse everything a user
    /// could plausibly leave in the same directory.
    #[test]
    fn only_the_generated_name_shape_is_eligible_for_retention() {
        for name in [
            "kettle-session-1718900000-4242-0.cast",
            "kettle-session-0-0-0.cast",
        ] {
            assert!(is_generated_record_name(name), "{name} is generated");
        }
        for name in [
            // A user's own note file sharing the prefix and suffix.
            "kettle-session-important.cast",
            "kettle-session-backup-copy.cast",
            // Too few fields, too many fields, and an empty field.
            "kettle-session-1718900000-4242.cast",
            "kettle-session-1718900000-4242-0-1.cast",
            "kettle-session--4242-0.cast",
            // Non-decimal fields, including signs and separators the generator
            // cannot produce.
            "kettle-session-1718900000-4242-0x1.cast",
            "kettle-session--1-4242-0.cast",
            "kettle-session-1_718_900_000-4242-0.cast",
            // Right shape, wrong namespace or wrong extension.
            "session-1718900000-4242-0.cast",
            "kettle-session-1718900000-4242-0.cast.bak",
            "kettle-session-1718900000-4242-0.log",
        ] {
            assert!(!is_generated_record_name(name), "{name} is not generated");
        }
    }

    /// Retention deletes; a file it does not recognise must survive even when
    /// it is the oldest thing present and the caps demand a deletion. A bare
    /// prefix/suffix match would delete this file.
    #[test]
    fn retention_never_deletes_a_user_named_cast() {
        let temp = test_tempdir();
        let directory = temp.path();
        let user_file = directory.join("kettle-session-important.cast");
        std::fs::write(&user_file, [b'u'; 4096]).unwrap();

        for index in 0..3 {
            let path = directory.join(format!("kettle-session-{index:03}-1-0.cast"));
            let mut file = kettle_state::create_private_file_new(&path).unwrap();
            file.write_all(&[b'x'; 10]).unwrap();
        }

        // Caps small enough that retention must delete something, and a byte
        // cap the user's file alone blows past.
        prune_recording_directory(directory, 15, 1).unwrap();

        assert!(
            user_file.exists(),
            "a file retention did not generate must never be deleted"
        );
        assert_eq!(
            std::fs::read(&user_file).unwrap().len(),
            4096,
            "the user's file must be untouched, not merely present"
        );
    }

    /// The scan is windowed, and the window must never shrink what retention is
    /// willing to examine. Every entry in the first batch is active here, so a
    /// scan that stopped at the batch boundary would delete nothing at all.
    #[test]
    fn retention_walks_past_a_full_batch_of_active_casts() {
        let temp = test_tempdir();
        let directory = temp.path();

        // Names sort ascending, and the tie-break on equal mtimes is the path,
        // so the locked casts are unambiguously the oldest batch.
        let mut locked = Vec::new();
        for index in 0..RETENTION_BATCH_MIN {
            let path = directory.join(format!("kettle-session-{index:06}-1-0.cast"));
            let mut file = kettle_state::create_private_file_new(&path).unwrap();
            file.write_all(&[b'x'; 10]).unwrap();
            fs4::FileExt::try_lock(&file).unwrap();
            locked.push((path, file));
        }
        let mut prunable = Vec::new();
        for index in RETENTION_BATCH_MIN..RETENTION_BATCH_MIN + 10 {
            let path = directory.join(format!("kettle-session-{index:06}-1-0.cast"));
            let mut file = kettle_state::create_private_file_new(&path).unwrap();
            file.write_all(&[b'x'; 10]).unwrap();
            prunable.push(path);
        }

        prune_recording_directory(directory, u64::MAX, 1).unwrap();

        for (path, _handle) in &locked {
            assert!(path.exists(), "an active cast must be preserved: {path:?}");
        }
        for path in &prunable {
            assert!(
                !path.exists(),
                "a prunable cast beyond the first batch must still be deleted: {path:?}"
            );
        }
    }

    /// The bound is the whole point: a directory far larger than the batch must
    /// still cost O(batch) memory to scan, not O(directory).
    #[test]
    fn a_scan_holds_no_more_than_one_batch() {
        let temp = test_tempdir();
        let total = RETENTION_BATCH_MIN + 40;
        for index in 0..total {
            let path = temp
                .path()
                .join(format!("kettle-session-{index:06}-1-0.cast"));
            std::fs::write(path, [b'x'; 4]).unwrap();
        }

        let scan = scan_recording_directory(temp.path(), None, RETENTION_BATCH_MIN).unwrap();

        assert_eq!(
            scan.oldest.len(),
            RETENTION_BATCH_MIN,
            "the scan must hold at most one batch"
        );
        assert_eq!(
            scan.total_files, total,
            "the totals must cover the whole directory even so"
        );
        assert_eq!(scan.total_bytes, (total * 4) as u64);
        // Windowing must keep the OLDEST, since those are the deletion
        // candidates — keeping an arbitrary subset would delete the wrong files.
        let newest_held = scan.oldest.last().unwrap();
        assert!(
            newest_held.path.ends_with(format!(
                "kettle-session-{:06}-1-0.cast",
                RETENTION_BATCH_MIN - 1
            )),
            "the batch must be the oldest entries, got {:?}",
            newest_held.path
        );
    }

    /// Each pass re-reads the directory, so the batch must track the overage to
    /// avoid many full scans of a large directory on a startup path. It must
    /// still never exceed the memory ceiling that makes batching worthwhile.
    #[test]
    fn the_batch_tracks_the_overage_between_its_floor_and_ceiling() {
        // At or under the cap there is nothing to clear, so the floor stands.
        assert_eq!(retention_batch_for(50, 50), RETENTION_BATCH_MIN);
        assert_eq!(retention_batch_for(10, 50), RETENTION_BATCH_MIN);
        // A small overage still uses the floor rather than a tiny scan.
        assert_eq!(retention_batch_for(60, 50), RETENTION_BATCH_MIN);
        // A large overage is cleared in a handful of passes, not dozens.
        assert_eq!(retention_batch_for(1_050, 50), 1_000);
        // And an enormous one is capped, because bounded memory is the point.
        assert_eq!(retention_batch_for(10_000_000, 50), RETENTION_BATCH_MAX);
    }

    #[test]
    fn retention_enforces_the_byte_cap() {
        let temp = test_tempdir();
        for index in 0..3 {
            let path = temp
                .path()
                .join(format!("kettle-session-{index:03}-1-0.cast"));
            let mut file = kettle_state::create_private_file_new(&path).unwrap();
            file.write_all(&[b'x'; 10]).unwrap();
        }

        prune_recording_directory(temp.path(), 15, 50).unwrap();
        let bytes: u64 = std::fs::read_dir(temp.path())
            .unwrap()
            .map(|entry| entry.unwrap().metadata().unwrap().len())
            .sum();
        assert!(bytes <= 15);
    }
}
