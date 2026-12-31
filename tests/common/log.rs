//! What is logged while the tests of a file run, for those that say what a line holds, or that no line holds a secret.

use std::fmt::{Debug, Write as _};
use std::sync::{Mutex, Once, PoisonError};

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

/// Every line the package and the admin logged, at every level: the level, where it was
/// written, and its `field=value` pairs.
static LOGGED: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

struct KeepsTheLog;

struct Line<'a>(&'a mut String);

impl Visit for Line<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        let _ = write!(self.0, "{}={value:?} ", field.name());
    }
}

impl Subscriber for KeepsTheLog {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.is_event()
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut line = format!("{} {} ", event.metadata().level(), event.metadata().target());
        event.record(&mut Line(&mut line));
        // With the thread that wrote it: a test's requests are answered on the test's own thread.
        let thread = std::thread::current().name().unwrap_or_default().to_owned();
        LOGGED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((thread, line));
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

/// Keeps every line logged from here on, for the whole test binary.
pub fn keep_the_log() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| tracing::subscriber::set_global_default(KeepsTheLog).expect("no other log is installed"));
}

/// Every line that was logged, whichever test of a file made it be written: what is read
/// to find a secret in no line at all.
pub fn logged() -> Vec<String> {
    LOGGED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(|(_, line)| line.clone())
        .collect()
}

/// The lines this test's own requests wrote. The tests of a file run side by side, each
/// with a database of its own in which the first person and the first storage have the key 1:
/// a line is another test's as soon as it is found by such a key alone.
pub fn logged_here() -> Vec<String> {
    let here = std::thread::current().name().unwrap_or_default().to_owned();
    LOGGED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|(thread, _)| *thread == here)
        .map(|(_, line)| line.clone())
        .collect()
}
