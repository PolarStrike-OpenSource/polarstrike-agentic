//! Where the steps of a run are stored.
//!
//! Each step is stored as soon as it happens. If that fails, the run ends, because nothing may
//! go on without a record.

use std::sync::Mutex;

use async_trait::async_trait;
use thiserror::Error;

/// The `async_trait` attribute macro, re-exported beside [`Recorder`] so an audit sink can
/// be written with `#[polarstrike_agentic::record::record_async_trait]` and no direct
/// `async-trait` dependency, the same convention as
/// [`tool_async_trait`](crate::tool::tool_async_trait).
pub use async_trait::async_trait as record_async_trait;

use crate::step::StepRecord;

/// A step could not be stored.
#[derive(Debug, Error)]
#[error("recorder failure: {0}")]
pub struct RecorderError(String);

impl RecorderError {
    /// Creates an error with a message. Say what was lost and why.
    pub fn msg(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    /// Returns the message.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.0
    }
}

/// The place where steps are stored. Implement it over your database.
#[async_trait]
pub trait Recorder: Send + Sync {
    /// Stores one step. The steps of a run arrive one after another, in order.
    ///
    /// If you return an error, the run ends.
    async fn record(&self, step: &StepRecord) -> Result<(), RecorderError>;
}

/// Keeps the steps in memory. Good for tests.
///
/// It never forgets anything, so in a service that runs for a long time it would fill the
/// memory.
#[derive(Default, Debug)]
pub struct InMemoryRecorder {
    steps: Mutex<Vec<StepRecord>>,
}

impl InMemoryRecorder {
    /// Creates an empty one.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns how many steps there are.
    #[must_use]
    pub fn len(&self) -> usize {
        self.steps
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .len()
    }

    /// Returns `true` if there are no steps.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns a copy of all steps in order.
    pub fn steps(&self) -> Vec<StepRecord> {
        self.steps
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }
}

#[async_trait]
impl Recorder for InMemoryRecorder {
    async fn record(&self, step: &StepRecord) -> Result<(), RecorderError> {
        // Poison recovery, consistent with `steps()`: records already written are still
        // the honest trail, and the audit path must not itself panic.
        self.steps
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(step.clone());
        Ok(())
    }
}

/// Stores nothing.
///
/// Every run needs a recorder, so this is how you say that you do not want one. Use it for tests
/// and measurements, not for a run that changes anything.
///
/// ```
/// use polarstrike_agentic::record::{DiscardRecorder, Recorder};
/// # async fn demo() {
/// let recorder = DiscardRecorder;
/// // Every step is accepted, and nothing is stored.
/// # let step = polarstrike_agentic::step::StepRecord::new(
/// #     1, polarstrike_agentic::step::StepKind::Note, "t",
/// # );
/// assert!(recorder.record(&step).await.is_ok());
/// # }
/// ```
#[derive(Debug, Clone, Copy, Default)]
pub struct DiscardRecorder;

#[async_trait]
impl Recorder for DiscardRecorder {
    async fn record(&self, _step: &StepRecord) -> Result<(), RecorderError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    /// The reference recorder keeps **every** record, and that is a decision rather than an
    /// oversight.
    ///
    /// The nearby [`InMemoryCache`](crate::provider::cache::InMemoryCache) is bounded with
    /// FIFO eviction, which is right for a cache: dropping a cached reply costs a round
    /// trip. Dropping an audit record costs the answer to "what did this run do", and the
    /// same "refuse, never evict" reasoning that bounds the idempotency ledger says a record
    /// must never be dropped to make room.
    ///
    /// So the growth is asserted here, where a future "let's cap it at 10,000" has to argue
    /// with a test instead of quietly landing. The remedy for a long-lived service is a
    /// `Recorder` that persists, not a buffer that forgets.
    #[tokio::test]
    async fn the_reference_recorder_keeps_every_record_rather_than_evicting_old_ones() {
        let recorder = InMemoryRecorder::new();
        assert!(recorder.is_empty());

        for seq in 0..5_000u32 {
            recorder
                .record(&step(seq))
                .await
                .expect("the in-memory recorder cannot fail");
        }

        assert_eq!(
            recorder.len(),
            5_000,
            "an audit trail that silently forgets is worse than one that grows"
        );
        // ...and the OLDEST is what a cap would have dropped first, so it is the one worth
        // naming: a run's beginning is where the reason it went wrong usually is.
        let steps = recorder.steps();
        assert_eq!(steps.first().map(|step| step.seq), Some(0));
        assert_eq!(steps.last().map(|step| step.seq), Some(4_999));
        assert!(!recorder.is_empty());
    }

    use super::*;
    use crate::step::{Attribution, StepKind};

    fn step(seq: u32) -> StepRecord {
        StepRecord {
            seq,
            kind: StepKind::Note,
            tool: None,
            title: format!("step {seq}"),
            input: None,
            evidence: None,
            note: None,
            source: "framework".into(),
            duration: None,
            attribution: Some(Attribution::new("m", "p")),
            prompt_version: Some("v1".into()),
            run_id: None,
            realm: None,
            principal: None,
            recorded_at_ms: None,
            scope: None,
        }
    }

    #[tokio::test]
    async fn the_in_memory_recorder_keeps_everything_in_order() {
        let recorder = InMemoryRecorder::new();
        assert!(recorder.steps().is_empty());
        recorder.record(&step(1)).await.unwrap();
        recorder.record(&step(2)).await.unwrap();
        let steps = recorder.steps();
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].seq, 1);
        assert_eq!(steps[1].seq, 2);
        assert_eq!(steps[0].attribution, Some(Attribution::new("m", "p")));
        assert!(format!("{recorder:?}").contains("InMemoryRecorder"));
        assert!(InMemoryRecorder::default().steps().is_empty());
    }

    #[tokio::test]
    async fn a_poisoned_lock_still_yields_the_records_written_so_far() {
        use std::sync::Arc;
        let recorder = Arc::new(InMemoryRecorder::new());
        recorder.record(&step(1)).await.unwrap();

        // Poison the mutex from another thread.
        let poisoner = Arc::clone(&recorder);
        let _ = std::thread::spawn(move || {
            let _guard = poisoner.steps.lock().unwrap();
            panic!("poisoning the audit lock");
        })
        .join();

        // The audit path recovers rather than panicking: what was written is still the
        // honest trail, and new records still land.
        assert_eq!(recorder.steps().len(), 1);
        recorder.record(&step(2)).await.unwrap();
        assert_eq!(recorder.steps().len(), 2);
    }

    #[tokio::test]
    async fn the_discard_recorder_succeeds_and_stores_nothing() {
        let recorder = DiscardRecorder;
        assert!(recorder.record(&step(1)).await.is_ok());
        assert!(DiscardRecorder.record(&step(2)).await.is_ok());
        assert_eq!(format!("{recorder:?}"), "DiscardRecorder");
    }

    #[test]
    fn recorder_errors_say_what_was_lost() {
        assert_eq!(
            RecorderError::msg("disk full").to_string(),
            "recorder failure: disk full"
        );
        // The accessor returns the raw payload; the prefix is Display's alone. A consumer
        // routing on the message must not have to strip presentation text first.
        assert_eq!(RecorderError::msg("disk full").message(), "disk full");
    }
}
