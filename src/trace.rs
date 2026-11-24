//! Per-request timing for the daemon. Every request collects `name=value` pairs on its own
//! thread; the daemon writes them as one line of `<home>/daemon.log` when the request took
//! `ops::SLOW` or longer, or for every request when its environment has `BEACON_TRACE=1`.
//! Outside a request, every call is one thread-local check.

use std::cell::RefCell;
use std::fmt::{Display, Write};
use std::time::Instant;

thread_local! {
    static LINE: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Starts collecting on this thread.
pub fn begin() {
    LINE.with(|l| *l.borrow_mut() = Some(String::new()));
}

/// What was collected since [`begin`], and stops collecting; `None` when not collecting.
pub fn end() -> Option<String> {
    LINE.with(|l| l.borrow_mut().take())
}

/// Adds ` name=value` while collecting.
pub fn add(name: &str, value: impl Display) {
    LINE.with(|l| {
        if let Some(s) = l.borrow_mut().as_mut() {
            let _ = write!(s, " {name}={value}");
        }
    });
}

/// A stopwatch: each [`Lap::lap`] adds the milliseconds since the previous one (or the start),
/// with one decimal.
pub struct Lap(Instant);

impl Lap {
    pub fn start() -> Lap {
        Lap(Instant::now())
    }

    pub fn lap(&mut self, name: &str) {
        let now = Instant::now();
        let ms = (now - self.0).as_secs_f64() * 1000.0;
        add(name, format_args!("{ms:.1}"));
        self.0 = now;
    }
}
