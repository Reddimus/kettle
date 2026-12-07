//! `KETTLE_TRACE=<path>` in a `--features profiling` build: record every
//! `kettle::profile` span (`kettle_core::profile_span!`) to `path` as Chrome
//! trace events, which Perfetto (<https://ui.perfetto.dev>) and
//! `chrome://tracing` open. docs/PERFORMANCE.md ("Profiling") lists the spans.
//!
//! Events are buffered and written when a top-level span closes, at most
//! every 100 ms, and on Unix once more when the process exits through
//! `exit`. Elsewhere, or after an abort, the trace may miss its last 100 ms.

use std::cell::Cell;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufWriter, Write as _};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tracing::Subscriber;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id};
use tracing_subscriber::Layer;
use tracing_subscriber::filter::{FilterFn, Filtered};
use tracing_subscriber::layer::Context;
use tracing_subscriber::registry::LookupSpan;

const TARGET: &str = "kettle::profile";
const FLUSH_EVERY: Duration = Duration::from_millis(100);

/// A layer writing closed spans to a trace file.
pub(crate) struct ChromeTrace {
    out: Arc<Mutex<Output>>,
    epoch: Instant,
}

/// The process's trace, for the exit-time flush.
static TRACE: OnceLock<Arc<Mutex<Output>>> = OnceLock::new();

extern "C" fn flush_at_exit() {
    if let Some(out) = TRACE.get()
        && let Ok(mut out) = out.lock()
    {
        let _ = out.file.flush();
    }
}

struct Output {
    file: BufWriter<File>,
    flushed: Instant,
}

/// The `KETTLE_TRACE` layer, filtered to Kettle's profile spans, or `None`
/// when the variable is unset or the file cannot be created.
pub(crate) fn from_env<S>() -> Option<Filtered<ChromeTrace, FilterFn, S>>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    let path = std::env::var_os("KETTLE_TRACE")?;
    match ChromeTrace::create(Path::new(&path)) {
        Ok(trace) => {
            if TRACE.set(trace.out.clone()).is_ok() {
                #[cfg(unix)]
                // SAFETY: `flush_at_exit` is a plain `extern "C"` function
                // that neither unwinds nor calls `exit`.
                unsafe {
                    libc::atexit(flush_at_exit);
                }
            }
            Some(trace.with_filter(FilterFn::new(|meta| meta.target() == TARGET)))
        }
        Err(error) => {
            eprintln!("kettle: KETTLE_TRACE: {error}");
            None
        }
    }
}

impl ChromeTrace {
    fn create(path: &Path) -> std::io::Result<Self> {
        let mut file = BufWriter::with_capacity(1 << 20, File::create(path)?);
        // The JSON array format; its closing bracket is optional.
        file.write_all(b"[\n")?;
        file.flush()?;
        Ok(Self {
            out: Arc::new(Mutex::new(Output {
                file,
                flushed: Instant::now(),
            })),
            epoch: Instant::now(),
        })
    }
}

/// A span's fields as a JSON object body.
struct Args(String);

/// When the span was last entered.
struct Entered(Instant);

impl Visit for Args {
    fn record_u64(&mut self, field: &Field, value: u64) {
        self.push(field, &value.to_string());
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.push(field, &value.to_string());
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.push(field, if value { "true" } else { "false" });
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.push(field, &json_string(value));
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.push(field, &json_string(&format!("{value:?}")));
    }
}

impl Args {
    fn push(&mut self, field: &Field, value: &str) {
        if !self.0.is_empty() {
            self.0.push(',');
        }
        let _ = write!(self.0, "{}:{value}", json_string(field.name()));
    }
}

fn json_string(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string())
}

/// A small, stable number for the calling thread, and whether this is the
/// first time it was asked for.
fn thread_number() -> (u64, bool) {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    thread_local! {
        static NUMBER: Cell<u64> = const { Cell::new(0) };
    }
    NUMBER.with(|number| match number.get() {
        0 => {
            let assigned = NEXT.fetch_add(1, Ordering::Relaxed);
            number.set(assigned);
            (assigned, true)
        }
        assigned => (assigned, false),
    })
}

impl<S> Layer<S> for ChromeTrace
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, ctx: Context<'_, S>) {
        let mut args = Args(String::new());
        attrs.record(&mut args);
        if let Some(span) = ctx.span(id) {
            span.extensions_mut().insert(args);
        }
    }

    fn on_enter(&self, id: &Id, ctx: Context<'_, S>) {
        if let Some(span) = ctx.span(id) {
            span.extensions_mut().replace(Entered(Instant::now()));
        }
    }

    fn on_exit(&self, id: &Id, ctx: Context<'_, S>) {
        let now = Instant::now();
        let Some(span) = ctx.span(id) else {
            return;
        };
        let extensions = span.extensions();
        let Some(Entered(entered)) = extensions.get::<Entered>() else {
            return;
        };
        let start = entered.duration_since(self.epoch).as_secs_f64() * 1e6;
        let duration = now.duration_since(*entered).as_secs_f64() * 1e6;
        let args = extensions.get::<Args>().map_or("", |args| args.0.as_str());
        let (tid, first) = thread_number();
        let pid = std::process::id();
        let mut event = String::new();
        if first {
            let name = std::thread::current()
                .name()
                .map_or_else(|| format!("thread {tid}"), str::to_string);
            let _ = writeln!(
                event,
                "{{\"name\":\"thread_name\",\"ph\":\"M\",\"pid\":{pid},\"tid\":{tid},\
                 \"args\":{{\"name\":{}}}}},",
                json_string(&name)
            );
        }
        let _ = writeln!(
            event,
            "{{\"name\":{},\"cat\":\"kettle\",\"ph\":\"X\",\"ts\":{start:.3},\
             \"dur\":{duration:.3},\"pid\":{pid},\"tid\":{tid},\"args\":{{{args}}}}},",
            json_string(span.name()),
        );
        let top_level = span.parent().is_none();
        drop(extensions);
        let Ok(mut out) = self.out.lock() else {
            return;
        };
        let _ = out.file.write_all(event.as_bytes());
        if top_level && now.duration_since(out.flushed) >= FLUSH_EVERY {
            let _ = out.file.flush();
            out.flushed = now;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing_subscriber::prelude::*;

    #[test]
    fn closed_spans_become_complete_trace_events() {
        let dir = kettle_test_support::private_tempdir("kettle-trace-");
        let path = dir.path().join("trace.json");
        let trace = ChromeTrace::create(&path).expect("trace file");
        let subscriber = tracing_subscriber::registry()
            .with(trace.with_filter(FilterFn::new(|meta| meta.target() == TARGET)));
        tracing::subscriber::with_default(subscriber, || {
            let _outer = tracing::trace_span!(target: TARGET, "outer", bytes = 7u64).entered();
            {
                let _inner = tracing::trace_span!(target: TARGET, "inner").entered();
            }
            let _ignored = tracing::trace_span!(target: "other", "ignored").entered();
        });
        // The layer was dropped with the subscriber; its buffer with it.
        let text = std::fs::read_to_string(&path).expect("trace");
        let body = text.trim_end().trim_end_matches(',');
        let events: Vec<serde_json::Value> =
            serde_json::from_str(&format!("{body}]")).expect("valid trace JSON");
        let names: Vec<&str> = events
            .iter()
            .filter(|event| event["ph"] == "X")
            .map(|event| event["name"].as_str().expect("name"))
            .collect();
        assert_eq!(names, ["inner", "outer"]);
        let outer = events.iter().find(|e| e["name"] == "outer").expect("outer");
        assert_eq!(outer["args"]["bytes"], 7);
        assert!(events.iter().any(|event| event["ph"] == "M"));
    }
}
