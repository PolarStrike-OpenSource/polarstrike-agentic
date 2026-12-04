//! Capture `tracing` WARN messages emitted while a closure runs. Test-only.
//!
//! This lives in its own module rather than inline in one `mod tests` because **two**
//! runtimes warn about an unfireable cost ceiling, `AgenticSession` at construction and
//! `GraphSession` from observed traffic, and a capture harness pasted into both is the
//! same one-side-of-two drift those warnings exist to expose. One home, both callers.

use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
struct Warnings(Arc<Mutex<Vec<String>>>);

impl tracing::field::Visit for Warnings {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.0
                .lock()
                .expect("captured warnings")
                .push(format!("{value:?}"));
        }
    }
}

struct Capture(Warnings);

impl tracing::Subscriber for Capture {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        if *event.metadata().level() == tracing::Level::WARN {
            let mut sink = self.0.clone();
            event.record(&mut sink);
        }
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

/// Every WARN message `body` emitted, in order.
pub(crate) fn warnings_during(body: impl FnOnce()) -> Vec<String> {
    let captured = Warnings::default();
    tracing::subscriber::with_default(Capture(captured.clone()), body);
    captured.0.lock().expect("captured warnings").clone()
}
