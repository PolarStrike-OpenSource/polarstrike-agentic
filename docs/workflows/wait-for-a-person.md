<!-- description: Stop a workflow before a step, save it while someone decides, and continue it days later in another process. -->
<!-- tags: polarstrike-agentic, Workflows -->

# Wait for a person in a workflow

Some steps need a yes: publishing a text, paying an invoice, restarting a server. Mark the step, and the workflow stops right before it. What you get is plain data that you can store. When the decision is there, the workflow continues where it stopped.

## Stop before a step

**src/main.rs**

```rust
use polarstrike_agentic::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
struct Payment {
    amount: u32,
    approved_by: Option<String>,
    paid: bool,
}

enum Change {
    Amount(u32),
    Approved(String),
    Paid,
}

impl GraphState for Payment {
    type Update = Change;

    fn apply(&mut self, change: Change) {
        match change {
            Change::Amount(amount) => self.amount = amount,
            Change::Approved(person) => self.approved_by = Some(person),
            Change::Paid => self.paid = true,
        }
    }
}

/// One definition, used before and after the decision.
fn payments() -> Result<Graph<Payment>, GraphBuildError> {
    let prepare = FnNode::new("prepare", |_: Payment| async {
        Ok::<_, NodeError>(Change::Amount(180))
    });
    let pay = FnNode::new("pay", |payment: Payment| async move {
        println!("paying {}", payment.amount);
        Ok::<_, NodeError>(Change::Paid)
    });
    Graph::builder()
        .node(prepare)
        .node(pay)
        .entry("prepare")
        .edge("prepare", "pay")
        .edge("pay", END)
        .interrupt_before("pay")
        .build()
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let graph = payments()?;
    let start = Payment {
        amount: 0,
        approved_by: None,
        paid: false,
    };
    let mut session = GraphSession::new(&graph, GraphBounds::default(), start);

    let GraphOutcome::Interrupted { nodes, checkpoint } =
        GraphRunner::new().run(&mut session).await
    else {
        println!("nothing to approve");
        return Ok(());
    };
    println!("waiting before {}: {}", nodes.join(", "), checkpoint.state.amount);

    // Store this. Nothing else has to survive.
    let saved = serde_json::to_string(&checkpoint)?;

    // Later, perhaps in another process, after someone has said yes.
    let graph = payments()?;
    let checkpoint: GraphCheckpoint<Payment> = serde_json::from_str(&saved)?;
    let mut session = GraphSession::resume(&graph, GraphBounds::default(), checkpoint);
    session.resume_from_interrupt(Some(Change::Approved("dana".into())))?;

    if let GraphOutcome::Finished { state } = GraphRunner::new().run(&mut session).await {
        println!("paid: {}, approved by {:?}", state.paid, state.approved_by);
    }
    Ok(())
}
```

**Output**

```text
waiting before pay: 180
paying 180
paid: true, approved by Some("dana")
```

Show the person `checkpoint.state`. It is exactly what the next step will see.

## Pass the decision in

A decision is an ordinary update. It is applied to the state before the step runs.

| The person | You call |
| --- | --- |
| Agrees, and nothing changes | `resume_from_interrupt(None)` |
| Agrees, and you want to keep their name or a correction | `resume_from_interrupt(Some(update))` |
| Declines | Do not continue. Store the decision with the checkpoint. |

If a no should lead somewhere else, for example back to a draft, put a small step behind the stop. It reads the decision from the state, and a conditional edge after it chooses the way.

Remember that an update overwrites. Passing one only to say "continue" can replace what the workflow worked out.

## What carries over a pause

Time, visits, tokens and cost count on. A workflow that had used 500 of its 600 seconds has 100 left, and the days in between are free.

The steps and edges are code and not part of the checkpoint. Build the graph with the same function in both places. A checkpoint written by one version of the crate can be read by [every later 1.x](../reference/stability.md).

## Approve a step inside another workflow

A workflow that waits can be a step of a larger one. Without more, its pause is an error for the outer workflow, because nobody said where the saved state should go. Say it with two closures:

```rust,ignore
let review = SubgraphNode::mapped("review", review_graph, start_review, finish_review)
    // The inner workflow waits: keep its checkpoint in the outer state.
    .on_interrupt(|_nodes, checkpoint, _order| OrderChange::Waiting(Box::new(checkpoint)))
    // The outer workflow comes back with a yes: continue the inner one.
    .resuming_from(|order: &Order| {
        let checkpoint = order.waiting.clone()?;
        order.approved.then(|| (checkpoint, None))
    });
```

The inner checkpoint is now part of the outer state and is saved with it. Let the outer workflow pause as well, by putting `interrupt_before` on the step that comes next.

## Which kind of approval you need

| The decision to act is made by | Use |
| --- | --- |
| Your workflow, between fixed steps | `interrupt_before`, as on this page |
| The model, in the middle of a run | [A gate on its tools](../tools/approvals.md) |

## Next steps

* [Ask a person before an action](../tools/approvals.md)
* [Limit and record a workflow](limit-and-record-a-workflow.md)
* [Build a workflow](build-a-workflow.md)
