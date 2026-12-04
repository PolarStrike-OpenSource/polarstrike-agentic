//! Incremental step persistence: the audit trail is written as the run happens, not
//! reconstructed after it.
//!
//! A [`Recorder`] is where [`StepRecord`]s go the moment they are emitted, a database,
//! a log, an in-memory sink. The runner's default posture is the strictest one: **if a
//! step cannot be recorded, the run fails honestly** rather than continuing unaudited.
//! An autonomous system that cannot write its audit trail has no business acting.

use std::sync::Mutex;

use async_trait::async_trait;
use thiserror::Error;

/// The `async_trait` attribute macro, re-exported beside [`Recorder`] so an audit sink can
/// be written with `#[polarstrike_agentic::record::record_async_trait]` and no direct
/// `async-trait` dependency, the same convention as
/// [`tool_async_trait`](crate::tool::tool_async_trait).
pub use async_trait::async_trait as record_async_trait;

use crate::step::StepRecord;

/// A step-persistence failure. The message should say what was lost and why.
///
/// The payload is private so the message can gain structure later without a breaking
/// change: construct with [`msg`](RecorderError::msg), read through
/// [`message`](RecorderError::message) or `Display` (which adds the layer-naming prefix).
#[derive(Debug, Error)]
#[error("recorder failure: {0}")]
pub struct RecorderError(String);

impl RecorderError {
    /// A failure with the given message.
    pub fn msg(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    /// The failure message, without the `Display` prefix.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.0
    }
}

/// A durable sink for step records. Implementations own their transactional semantics;
/// the runner records steps one at a time, in emission order.
#[async_trait]
pub trait Recorder: Send + Sync {
    /// Persist one step.
    async fn record(&self, step: &StepRecord) -> Result<(), RecorderError>;
}

/// An in-memory recorder: the reference implementation and the test workhorse.
///
/// **It grows without bound, on purpose.** One `Vec`, appended to for the life of the value,
/// with no cap and no eviction, so a long-lived service that shares one across runs holds
/// every step of every run it has ever driven. That is the wrong failure for a production
/// sink and the right one for this type: an audit trail that silently forgets is worse than
/// one that grows, and the same "refuse, never evict" reasoning that bounds the idempotency
/// ledger says a *record* must never be dropped to make room. So it is not bounded, and this
/// paragraph exists instead.
///
/// Every example in this crate uses it because every example is one run in one process.
/// A service wants a [`Recorder`] that writes somewhere durable, the trait is one method,
/// or [`DiscardRecorder`] where the trail genuinely is not wanted. [`len`](Self::len) reports
/// the growth without cloning the records, which [`steps`](Self::steps) does.
#[derive(Default, Debug)]
pub struct InMemoryRecorder {
    steps: Mutex<Vec<StepRecord>>,
}

impl InMemoryRecorder {
    /// An empty in-memory recorder.
    pub fn new() -> Self {
        Self::default()
    }

    /// How many steps are held, without cloning them.
    ///
    /// [`steps`](Self::steps) clones the whole trail, so a consumer watching an unbounded
    /// buffer for growth would have been doubling it to measure it.
    #[must_use]
    pub fn len(&self) -> usize {
        self.steps
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .len()
    }

    /// Whether nothing has been recorded yet.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// A snapshot of everything recorded so far, in order. A poisoned lock recovers,
    /// records already written are still the honest trail.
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

/// A recorder that throws every step away.
///
/// A [`Recorder`] is a **required** argument to every driver in this crate, so that
/// "this run is not audited" is a decision someone wrote down rather than a default nobody
/// noticed. This type is how you write it down: it is deliberately verbose, deliberately
/// greppable, and named so that it reads as a finding in review.
///
/// Legitimate uses: a doctest, an offline eval harness scoring outcomes rather than
/// trails, a benchmark. It is not appropriate for anything that acts on a real system.
///
/// ```
/// use polarstrike_agentic::record::{DiscardRecorder, Recorder};
/// # async fn demo() {
/// let recorder = DiscardRecorder;
/// // Recording succeeds and stores nothing, honestly, and on purpose.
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
