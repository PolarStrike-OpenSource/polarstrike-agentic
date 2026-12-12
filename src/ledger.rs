//! A limit that covers many runs, such as a budget for a customer or a month.
//!
//! [`Bounds`](crate::bounds::Bounds) limit one run. A thousand runs of 5.00 each cost 5,000, and
//! each of them stayed within its limit. A [`SpendLedger`] sees them all. It is asked before
//! every model call, so a caller without money left never makes one.
//!
//! This crate has no ledger for a database. Implement the trait over the one you have.

use async_trait::async_trait;

use crate::step::Usage;
use crate::tool::Caller;

/// The answer of a ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LedgerVerdict {
    /// The run may call the model.
    Allow,
    /// The run has to stop. It ends with
    /// [`StopReason::LedgerDenied`](crate::bounds::StopReason::LedgerDenied).
    Deny {
        /// Why, in words for the person who reads the record. Name the limit and its value.
        reason: String,
    },
}

impl LedgerVerdict {
    /// Creates a refusal with a reason.
    pub fn deny(reason: impl Into<String>) -> Self {
        Self::Deny {
            reason: reason.into(),
        }
    }

    /// Returns `true` for `Allow`.
    #[must_use]
    pub const fn is_allowed(&self) -> bool {
        matches!(self, Self::Allow)
    }
}

/// Counts what a caller spends over many runs, and decides whether the next model call may
/// happen.
#[async_trait]
pub trait SpendLedger: Send + Sync {
    /// Adds what was spent since the last call, and answers whether the model may be called.
    ///
    /// It is called before every model call. The first time, the amount is zero. You get the
    /// difference and not the total, so you can add it to a balance as it is.
    ///
    /// Decide what happens if your database does not answer. If you refuse, work stops. If you
    /// allow, nothing is limited until it is back.
    async fn admit(&self, caller: &Caller, since_last_call: Usage) -> LedgerVerdict;

    /// Adds what was spent after the last call of [`admit`](Self::admit). It is called once when
    /// the run ends, however it ended.
    ///
    /// By default it calls [`admit`](Self::admit) and ignores the answer. Write your own if
    /// closing a run is different, for example because you release a reservation.
    async fn settle(&self, caller: &Caller, since_last_call: Usage) {
        let _ = self.admit(caller, since_last_call).await;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    /// A ledger that implements `admit` and NOT `settle`, which is the shape the trait
    /// documents as sufficient.
    #[derive(Default)]
    struct AdmitOnly {
        charged: Mutex<Vec<u64>>,
    }

    #[async_trait]
    impl SpendLedger for AdmitOnly {
        async fn admit(&self, _caller: &Caller, since_last_call: Usage) -> LedgerVerdict {
            self.charged
                .lock()
                .expect("ledger lock")
                .push(since_last_call.total_tokens());
            LedgerVerdict::Allow
        }
    }

    #[tokio::test]
    async fn the_default_settle_charges_through_admit() {
        // The whole reason `settle` exists is that `admit` runs BEFORE a model call, so the
        // final round of every run has no successor to report it. The default delegates, and
        // the doc promises that a ledger writing only `admit` is still charged correctly, a
        // default that quietly stopped delegating would make every such ledger under-count by
        // exactly one round, silently, systematically, and in the direction that costs money.
        //
        // Nothing pinned it: `ledger.rs` shipped with no tests of its own, and the session
        // tests all use ledgers that override `settle`.
        let ledger = AdmitOnly::default();
        let caller = Caller::new("run-1");

        ledger
            .settle(
                &caller,
                Usage {
                    prompt_tokens: 300,
                    completion_tokens: 200,
                    ..Usage::default()
                },
            )
            .await;

        assert_eq!(
            *ledger.charged.lock().expect("ledger lock"),
            vec![500],
            "a settle that charges nothing is a run billed for every round but its last"
        );
    }

    #[test]
    fn a_verdict_says_which_way_it_went_and_a_denial_carries_its_reason() {
        assert!(LedgerVerdict::Allow.is_allowed());

        let denied = LedgerVerdict::deny("realm `acme` has spent 30000 of its month");
        assert!(!denied.is_allowed());
        let LedgerVerdict::Deny { reason } = denied else {
            panic!("deny must produce a denial")
        };
        // The reason is the whole point of the variant: "stopped by a ledger" without which
        // limit, or what it was, leaves an operator nothing to act on.
        assert!(reason.contains("30000"), "{reason}");
    }
}
