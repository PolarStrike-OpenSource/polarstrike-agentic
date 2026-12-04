//! Spend authority that outlives one run.
//!
//! Every ceiling elsewhere in this crate bounds **one** run: [`Bounds`](crate::bounds::Bounds)
//! caps a session's rounds, tokens and cost; [`GraphBounds`](crate::graph::GraphBounds) caps a
//! workflow's. All of them are per-run by construction, and that is the gap this module
//! closes: a thousand runs each finishing *inside* a $5 ceiling spend $5,000, and every one of
//! them honestly reports itself as within budget. Nothing in the crate could see the total,
//! because nothing in the crate outlives a run.
//!
//! A [`SpendLedger`] does. The driver attaches one with
//! [`Runner::with_spend_ledger`](crate::runner::Runner::with_spend_ledger); the runner consults
//! it before **every** model call, including the first, so a caller already over its limit
//! never makes one, and a denial stops the run as an honest
//! [`StopReason::LedgerDenied`](crate::bounds::StopReason::LedgerDenied), never a fabricated
//! conclusion.
//!
//! # It lives in the driver, not the kernel
//!
//! A ledger is IO: a row in a database, a counter in Redis, a call to a metering service. The
//! session is sans-IO and stays that way, so the ledger is consulted by the runner and its
//! verdict enters the session through
//! [`stop_now`](crate::session::AgenticSession::stop_now), the same seam a driver already
//! uses for an external timeout.
//!
//! # The delta, not the total
//!
//! [`SpendLedger::admit`] is handed what the run spent **since the previous call**, not the
//! run's cumulative usage. That is the shape a ledger actually wants: it can charge the delta
//! and answer, with no per-run state of its own. Handing over a cumulative figure would make
//! every implementation keep a `run_id -> last_seen` map just to avoid charging the same
//! tokens on every round, and the implementation that forgot would over-charge silently.
//!
//! The first call carries [`Usage::default`], nothing has been spent yet, and the question
//! being asked is "may this run start at all".
//!
//! And because `admit` runs *before* a call, the last round of a run has no successor to
//! report it. [`SpendLedger::settle`] closes that: one final call when the run ends, whatever
//! its outcome. Without it every run under-counts by exactly its final round, silently, and
//! in the direction that costs money.

use async_trait::async_trait;

use crate::step::Usage;
use crate::tool::Caller;

/// A ledger's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LedgerVerdict {
    /// The run may make the next model call.
    Allow,
    /// The run must stop. The reason is recorded in the audit trail as a driver note and
    /// surfaced to the consumer, because "stopped by a ledger" without which ledger, or
    /// which limit, leaves an operator nothing to act on.
    Deny {
        /// Operator-readable: which limit, and what it was.
        reason: String,
    },
}

impl LedgerVerdict {
    /// Deny with `reason`.
    pub fn deny(reason: impl Into<String>) -> Self {
        Self::Deny {
            reason: reason.into(),
        }
    }

    /// Whether this verdict permits the next model call.
    #[must_use]
    pub const fn is_allowed(&self) -> bool {
        matches!(self, Self::Allow)
    }
}

/// Spend authority for a [`Caller`] across however many runs it makes.
///
/// Read the [module docs](self) first: the argument is the spend **since the last call**, and
/// the first call carries [`Usage::default`].
#[async_trait]
pub trait SpendLedger: Send + Sync {
    /// Charge `since_last_call` to whatever this ledger tracks, then answer whether the run
    /// may make its next model call.
    ///
    /// Consulted before **every** model round, first one included. An implementation that
    /// cannot reach its store should decide deliberately which way to fail, denying stops
    /// real work when a cache blips; allowing means an outage is also a spending outage,
    /// and say which in its own documentation. The trait does not choose for it, because
    /// the right answer differs between a metering service and a hard prepaid credit.
    async fn admit(&self, caller: &Caller, since_last_call: Usage) -> LedgerVerdict;

    /// The run is over; charge whatever it spent after the last [`admit`](SpendLedger::admit).
    ///
    /// **Without this a ledger under-counts every run by its final round.** `admit` is asked
    /// *before* a model call, so the last call has no successor to report it: a two-round run
    /// charges round one and nothing else, and the shortfall is silent, systematic, and in
    /// the direction that costs money. Called exactly once per run, whatever the outcome,
    /// finished, stopped, or failed, because the tokens were spent either way.
    ///
    /// The default delegates to `admit` and discards the verdict, so an implementation that
    /// writes only `admit` is still charged correctly. Override it when settling differs
    /// from admitting, closing a reservation, flushing a batch, or writing a final row.
    /// There is no verdict to return: nothing follows a settle.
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
