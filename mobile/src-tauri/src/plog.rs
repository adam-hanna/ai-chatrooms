//! The log of the phone app: the last lines in memory, for the screen "This
//! phone" (the log), never on the disk of the phone (R2).
//!
//! The lines of the network crates (`iroh`, `noq`, `netwatch`, `n0_`) below
//! WARN never pass, as on the desktop (`logging::NET_TARGETS`). No line of
//! this crate holds a key, a token, a message body or a path.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex, PoisonError};

use tracing::field::{Field, Visit};
use tracing::{Event, Level, Metadata, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;

/// The most lines that the log keeps.
pub const MAX_LINES: usize = 500;

/// The most characters of one line.
pub const MAX_LINE_CHARS: usize = 1000;

/// The target prefixes of the network crates.
pub const NET_TARGETS: [&str; 4] = ["iroh", "noq", "netwatch", "n0_"];

/// `true` when the line of `meta` may pass the cap of [`NET_TARGETS`].
pub fn passes(meta: &Metadata<'_>) -> bool {
    *meta.level() <= Level::WARN
        || !NET_TARGETS
            .iter()
            .any(|prefix| meta.target().starts_with(prefix))
}

/// The lines in memory.
#[derive(Clone, Debug, Default)]
pub struct LogBuffer {
    lines: Arc<Mutex<VecDeque<String>>>,
}

impl LogBuffer {
    /// The lines, oldest first.
    pub fn lines(&self) -> Vec<String> {
        self.lines
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .cloned()
            .collect()
    }

    fn push(&self, line: String) {
        let mut lines = self.lines.lock().unwrap_or_else(PoisonError::into_inner);
        if lines.len() >= MAX_LINES {
            lines.pop_front();
        }
        lines.push_back(line);
    }

    /// The layer that writes into this buffer.
    pub fn layer(&self) -> BufferLayer {
        BufferLayer {
            buffer: self.clone(),
        }
    }
}

/// A layer of `tracing` that writes into a [`LogBuffer`].
#[derive(Debug)]
pub struct BufferLayer {
    buffer: LogBuffer,
}

struct Line(String);

impl Visit for Line {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            let _ = write!(self.0, " {value:?}");
        } else {
            let _ = write!(self.0, " {}={value:?}", field.name());
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            let _ = write!(self.0, " {value}");
        } else {
            let _ = write!(self.0, " {}={value:?}", field.name());
        }
    }
}

impl<S: Subscriber> Layer<S> for BufferLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let meta = event.metadata();
        if !passes(meta) {
            return;
        }
        let mut line = Line(format!("{} {}:", meta.level(), meta.target()));
        event.record(&mut line);
        let text: String = line.0.chars().take(MAX_LINE_CHARS).collect();
        self.buffer.push(text);
    }
}

#[cfg(test)]
mod tests {
    use tracing_subscriber::layer::SubscriberExt;

    use super::*;

    #[test]
    fn the_net_lines_below_warn_never_pass_and_the_buffer_is_bounded() {
        // Each network target below WARN gives no line; its WARN line and
        // the lines of the app pass (issue 5.1: the check comes before any
        // fill, so the bound of the buffer cannot hide a line).
        let small = LogBuffer::default();
        let subscriber = tracing_subscriber::registry().with(small.layer());
        tracing::subscriber::with_default(subscriber, || {
            tracing::debug!(target: "iroh::endpoint", "iroh debug line");
            tracing::info!(target: "iroh", "iroh info line");
            tracing::info!(target: "noq_proto", "noq info line");
            tracing::trace!(target: "netwatch::netmon", "netwatch trace line");
            tracing::info!(target: "n0_future", "n0 info line");
            tracing::warn!(target: "iroh::socket", "iroh warn line");
            tracing::info!(target: "aichatrooms_phone", count = 3, "phone line");
            tracing::debug!(target: "aichatrooms_phone", "phone debug line");
        });
        assert_eq!(
            small.lines(),
            vec![
                "WARN iroh::socket: iroh warn line".to_owned(),
                "INFO aichatrooms_phone: phone line count=3".to_owned(),
                "DEBUG aichatrooms_phone: phone debug line".to_owned(),
            ]
        );

        let buffer = LogBuffer::default();
        let subscriber = tracing_subscriber::registry().with(buffer.layer());
        tracing::subscriber::with_default(subscriber, || {
            for index in 0..=MAX_LINES {
                tracing::info!(target: "aichatrooms_phone", index, "fill");
            }
        });
        let lines = buffer.lines();
        assert_eq!(lines.len(), MAX_LINES);
        assert_eq!(lines[0], "INFO aichatrooms_phone: fill index=1");
    }
}
