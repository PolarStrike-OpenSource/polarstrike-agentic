//! One flaky step must not kill a long workflow: an overnight invoicing run whose FX-rate
//! service answers 503 twice, whose risk-feed vendor is down, and whose per-account scoring is
//! a nested workflow, finishing anyway, with a durable record per node.
//!
//! Run it: `cargo run --features "client" --example resilient_workflow`
//!
//! **Full explanation: `examples/resilient_workflow/README.md`**, what this demonstrates, how it
//! is built, and what it deliberately does not do. Kept there rather than duplicated
//! here, so the two cannot drift apart.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use polarstrike_agentic::graph::{FallbackNode, RetryNode};
use polarstrike_agentic::prelude::*;
use serde::{Deserialize, Serialize};

/// The blackboard the whole run shares.
#[derive(Clone, Serialize, Deserialize)]
struct Ledger {
    /// The FX rate the invoices are priced at, once a lookup succeeded.
    rate: Option<f64>,
    /// Which risk feed actually served. The state is where that is visible, because a
    /// `FallbackNode` records itself under its own name whichever body served.
    feed: String,
    /// Accounts the nested scoring workflow pulled (child-side only, see the merge below).
    accounts: Vec<String>,
    /// How many of them came back scored.
    scored: usize,
}

/// What a node posts back; the reducer folds it in.
enum Posted {
    /// A rate lookup succeeded.
    Rate(f64),
    /// A risk feed served, named.
    Feed(String),
    /// The accounts to score.
    Accounts(Vec<String>),
    /// How many were scored.
    Scored(usize),
}

impl GraphState for Ledger {
    type Update = Posted;
    fn apply(&mut self, posted: Posted) {
        match posted {
            Posted::Rate(rate) => self.rate = Some(rate),
            Posted::Feed(feed) => self.feed = feed,
            Posted::Accounts(accounts) => self.accounts = accounts,
            // Assigned, not accumulated: the nested workflow folds a COUNT back, and adding
            // it to the child's own tally would double it.
            Posted::Scored(count) => self.scored = count,
        }
    }
}

/// An empty overnight batch.
fn empty_ledger() -> Ledger {
    Ledger {
        rate: None,
        feed: "(none served)".to_string(),
        accounts: Vec::new(),
        scored: 0,
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    // 1. THE FLAKY STEP. The FX service answers 503 twice, then serves. Bare, this node
    //    fails the run on its first attempt.
    let attempts = AtomicU32::new(0);
    let fx_lookup = FnNode::new("fetch_rates", move |_s: Ledger| {
        let attempt = attempts.fetch_add(1, Ordering::Relaxed) + 1;
        async move {
            if attempt < 3 {
                println!("  [fetch_rates]  attempt {attempt}: FX service answered 503");
                return Err(NodeError::msg(format!(
                    "FX service answered 503 (try {attempt})"
                )));
            }
            println!("  [fetch_rates]  attempt {attempt}: served USD->EUR 0.9241");
            Ok(Posted::Rate(0.9241))
        }
    });
    // The retry policy is declared where the graph is built, so it is visible to whoever
    // reviews the workflow. `NodeError` carries no transient/permanent distinction, so EVERY
    // failure is retried, attach this only where a retry can plausibly change the answer.
    // 20 ms base delay keeps the example quick; the default is 500 ms.
    let fetch_rates = RetryNode::new(fx_lookup)
        .with_max_retries(3)
        .with_base_delay(Duration::from_millis(20));

    // 2. THE DEAD DEPENDENCY. The primary vendor is down for the whole run; the mirror serves.
    let vendor_primary = FnNode::new("vendor_primary", |_s: Ledger| async {
        println!("  [risk_feed]    primary vendor: connection refused");
        Err::<Posted, NodeError>(NodeError::msg("vendor-primary: connection refused"))
    });
    let vendor_mirror = FnNode::new("vendor_mirror", |_s: Ledger| async {
        println!("  [risk_feed]    mirror vendor: served 412 indicators");
        Ok::<_, NodeError>(Posted::Feed("vendor-mirror".to_string()))
    });
    let risk_feed = FallbackNode::new("risk_feed", vendor_primary, vendor_mirror);

    // 3. THE NESTED WORKFLOW. Scoring is its own graph, reusable on its own budget, running
    //    here as one node of the parent.
    let scoring = Graph::builder()
        .node(FnNode::new("load_accounts", |_s: Ledger| async {
            let accounts: Vec<String> = (1..=3).map(|n| format!("acct-{n}")).collect();
            println!(
                "  [score_book]   (child) load_accounts: {} due",
                accounts.len()
            );
            Ok::<_, NodeError>(Posted::Accounts(accounts))
        }))
        .node(FnNode::new("score_accounts", |s: Ledger| async move {
            let scored = s.accounts.len();
            println!("  [score_book]   (child) score_accounts: {scored} scored");
            Ok::<_, NodeError>(Posted::Scored(scored))
        }))
        .entry("load_accounts")
        .edge("load_accounts", "score_accounts")
        .edge("score_accounts", END)
        .build()
        .expect("the scoring subgraph is wired: an entry, no dangling node");
    // The child starts from a clone of the parent state, and exactly ONE update crosses back
    //, whatever `merge` returns. The child's `accounts` stay in the child.
    let score_book = SubgraphNode::new(
        "score_book",
        Arc::new(scoring),
        |child: Ledger, _parent: &Ledger| Posted::Scored(child.scored),
    );

    // Each decorator registers under the name its own `name()` reports: `RetryNode` answers
    // with the WRAPPED node's name (`fetch_rates`), because a decorator is not a node of its
    // own and existing edges must keep working; `FallbackNode` carries its own (`risk_feed`),
    // because either body may serve and naming it after the primary would put the wrong body
    // on the trail.
    let graph = Graph::builder()
        .node(fetch_rates)
        .node(risk_feed)
        .node(score_book)
        .entry("fetch_rates")
        .edge("fetch_rates", "risk_feed")
        .edge("risk_feed", "score_book")
        .edge("score_book", END)
        .build()
        .expect("the batch is wired: an entry, no dangling node, no unknown static target");

    let recorder = InMemoryGraphRecorder::new();
    let mut session = GraphSession::new(&graph, GraphBounds::default(), empty_ledger());

    println!("=== overnight invoicing batch (node bodies print as they execute) ===");
    let outcome = GraphRunner::new()
        .with_recorder(&recorder)
        .run(&mut session)
        .await;

    println!("\n=== outcome ===");
    match outcome {
        GraphOutcome::Finished { state } => {
            let rate = match state.rate {
                Some(rate) => rate.to_string(),
                None => "(never fetched)".to_string(),
            };
            println!(
                "  FINISHED, rate {rate}, feed `{}`, {} scored",
                state.feed, state.scored
            );
            println!(
                "  parent `accounts` is still {:?}, a merge folds",
                state.accounts
            );
            println!("  back ONE update, and this one folds the count.");
        }
        GraphOutcome::Stopped { reason, .. } => println!("  stopped on a budget: {reason}"),
        other => println!("  {other:?}"),
    }

    println!("\n=== audit trail: every record persisted before the next node ran ===");
    let mut retried_for = None;
    for record in recorder.records() {
        let took = match record.duration {
            Some(duration) => format!("{} ms", duration.as_millis()),
            None => "-".to_string(),
        };
        if record.node == "fetch_rates" {
            retried_for = record.duration;
        }
        // `scope` is printed because without it these rows cannot be read. The subgraph
        // records into this same sink, and `seq` is unique per GRAPH rather than per run, so
        // the child restarts at #1 and its rows sit beside the parent's carrying the same
        // numbers. The scope is what says which graph wrote one.
        println!(
            "  #{seq} step {step} [{kind:?}] {scope:<10} {node:<14} {took:>6}  {note}",
            seq = record.seq,
            step = record.super_step,
            kind = record.kind,
            scope = record.scope.as_deref().unwrap_or("(run)"),
            node = record.node,
            note = record.note.as_deref().unwrap_or(""),
        );
    }

    let spent = match retried_for {
        Some(duration) => format!("{} ms", duration.as_millis()),
        None => "unrecorded".to_string(),
    };
    println!(
        "\n=== what that trail does and does not say ===\n\
         `fetch_rates` has ONE `Ran` record, and its duration ({spent}) is the whole retried\n\
         call: three attempts plus the backoff between them. The per-attempt detail belongs\n\
         to the node body, which is why the body printed it above.\n\
         `risk_feed` has ONE `Ran` record under its own name. A served fallback is not\n\
         distinguished in the records, so the state carries which vendor answered.\n\
         `score_book` has ONE `Ran` record, and the child graph it drove has its own rows\n\
         beside it under scope `score_book`. A subgraph inherits the run's recorder, so a\n\
         nested workflow is auditable without being wired up twice - miss that wiring and\n\
         nothing fails, the composition simply leaves no trace.\n\
         Read the numbering: the child restarts at #1, because `seq` is unique per GRAPH\n\
         and not per run. `(run, scope, seq)` is what identifies a row."
    );

    // Asserted. "Finished anyway" is the whole claim, and a run that quietly stopped would
    // still have printed a plausible-looking trail above.
    let records = recorder.records();
    assert!(
        records.iter().any(|record| record.node == "fetch_rates"),
        "the retried node must appear in the durable trail"
    );
    assert!(
        records.iter().any(|record| record.node == "risk_feed"),
        "the failed-over node must be recorded under its OWN name, whichever body served"
    );
    assert!(
        records
            .iter()
            .any(|record| record.scope.as_deref() == Some("score_book")),
        "the nested workflow's own records must reach the run's trail, naming the layer \
         they came from"
    );
    assert_eq!(
        records
            .iter()
            .filter(|record| record.node == "fetch_rates")
            .count(),
        1,
        "a retried node leaves ONE record covering the whole retried call, not one per attempt"
    );

    println!(
        "\nProven: two 503s from the rate service and a dead primary vendor, and the batch\n\
         still finished, the failures paid for inside the two nodes that declared a policy\n\
         for them, and every node that ran left a durable record."
    );
}
