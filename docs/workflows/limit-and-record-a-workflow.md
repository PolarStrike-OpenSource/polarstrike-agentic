<!-- description: Set one budget for all steps together, keep a record of every step, and say who the workflow acts for. -->
<!-- tags: polarstrike-agentic, Workflows -->

# Limit and record a workflow

A workflow multiplies. Ten steps with a model each cost ten times as much as one, and a loop that never ends costs whatever you have. So a workflow has limits of its own, and it can keep its own record. The limits are always on. The record you have to ask for.

## Set the limits

**src/main.rs**

```rust
use polarstrike_agentic::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
struct Text {
    drafts: u32,
}

impl GraphState for Text {
    type Update = u32;

    fn apply(&mut self, drafts: u32) {
        self.drafts = drafts;
    }
}

#[tokio::main]
async fn main() -> Result<(), GraphBuildError> {
    let write = FnNode::new("write", |text: Text| async move {
        Ok::<_, NodeError>(text.drafts + 1)
    });
    let graph = Graph::builder()
        .node(write)
        .entry("write")
        // A reviewer who is never satisfied.
        .conditional("write", |_: &Text| vec!["write".to_string()])
        .build()?;

    let bounds = GraphBounds::default().with_max_node_visits(3);
    let mut session = GraphSession::new(&graph, bounds, Text { drafts: 0 });

    let caller = Caller::new("article-42").with_realm("acme");
    let trail = InMemoryGraphRecorder::new();
    let outcome = GraphRunner::new()
        .with_caller(&caller)
        .with_recorder(&trail)
        .run(&mut session)
        .await;

    if let GraphOutcome::Stopped { reason, state } = outcome {
        println!("stopped after {} drafts: {reason}", state.drafts);
    }
    for record in trail.records() {
        println!("{} {} {:?}", record.seq, record.node, record.kind);
    }
    Ok(())
}
```

**Output**

```text
stopped after 3 drafts: node visit cap reached
1 write Ran
2 write Ran
3 write Ran
4 __graph__ Note
```

The loop has no end of its own, and the workflow ends anyway. You get the reason and the state with everything done so far.

## What each limit stops

| Limit | Default | What it stops |
| --- | --- | --- |
| `max_super_steps` | 50 | A workflow that goes on and on. Steps that run at the same time count as one round. |
| `max_node_visits` | 25 | A loop around one step |
| `max_frontier` | 32 | Too many steps at the same time |
| `wall_clock` | 600 seconds | A workflow that takes too long |
| `max_total_tokens` | 1,000,000 | The tokens of all steps together |
| `max_cost_micros` | 20.00 | The cost of all steps together, if there are prices |

A limit stops the next round, never a result that is already there. A workflow whose last step goes over the budget still ends as `Finished`. A run inside a step also has [its own limits](../concepts/budgets.md).

## Say where the cost comes from

There are two ways to count money, and you choose one:

| You set prices | Then |
| --- | --- |
| On the runs inside the steps, with `Bounds::with_pricing` | The workflow adds up what they report |
| On the workflow, with `GraphBounds::with_pricing` | The workflow calculates the cost itself from the tokens and ignores what the steps report |

With prices on neither side the cost stays zero, and only the token limit protects you.

A step that is a function reports no cost, because the framework cannot see a model call inside your code. If your function calls a model, write a [`Node`](../reference/api/workflow-steps.md) with `run_metered` and report the tokens.

For a limit over many workflows, such as a budget for a month, attach a [spend ledger](../running/spending.md#set-a-limit-across-runs) with `GraphRunner::with_spend_ledger`. Every step that runs a model then asks it first.

## Keep a record

> [!WARNING]
> A workflow keeps no record unless you attach a recorder. A single run always does, so this is easy to miss.

There are two kinds of records, and they answer different questions:

| Record | Answers | Attach with |
| --- | --- | --- |
| Of the workflow | Which step ran when, for how long, and where it failed | `GraphRunner::with_recorder` |
| Of a run inside a step | What the model asked for and which tools it used | `AgenticNode::with_recorder` |

A nested workflow writes to the recorder of the outer one by itself. Its entries carry the name of the step in `scope`.

For your database, implement `GraphRecorder`. It has one method, like the [`Recorder`](../operate/records.md#write-steps-to-your-database) for runs. If it returns an error, the workflow ends, so nothing goes on without its record.

## Say who it acts for

Pass the caller to the runner once, with `.with_caller(&caller)`. Every entry then carries the run id, the realm and the person, and so does each run inside a step. That is how you join the two records.

Permissions are not passed on. A step whose tools need permissions has to receive them on purpose:

```rust,ignore
let refund_step = AgenticNode::new(
    "refund",
    Arc::new(known::ollama()),
    ChatParams::new("llama3.2"),
    TextAnswer::new(),
    |article: &Article| article.text.clone(),
    |outcome, _article: &Article| match outcome {
        RunOutcome::Finished { output, .. } => Change::Draft(output),
        other => Change::Failed(format!("{other:?}")),
    },
)
.registry(registry)
.for_caller_from(|article: &Article| {
    Caller::new(format!("article-{}", article.drafts)).with_permissions(["orders:refund"])
});
```

Use `.for_caller_from(...)` when the caller depends on the state. `.for_caller(...)` sets a fixed one, and then every execution of the workflow looks like the same run. The second time the workflow makes the same call with an effect, it is refused as a repeat.

## Give a step the same protection as a run

A step that runs a model is a run like any other, and it starts with the defaults. If your application scans tool results or shortens long conversations, set that on the step too:

| On an `AgenticNode` | What it sets |
| --- | --- |
| `.with_evidence_scanner(...)`, `.with_output_scanner(...)` | The [scanners](../security/hostile-content.md) |
| `.with_context_strategy(...)` | How a [long conversation](../data/conversations.md#keep-it-within-the-window) is shortened |
| `.with_bounds(...)` | The limits of this run |
| `.with_prompt_version(...)` | The version of the prompt in the record |
| `.with_tool_result_fence(...)`, `.with_budget_nudge(...)` | The markers and the reminder the run uses |

Be careful with `.instructions(...)`, which builds the instructions from the state. Instructions are trusted, and the state can hold text that an earlier step fetched from outside. Put such text into the question with a [`GroundingBuilder`](../data/prompts.md#build-a-prompt-in-parts).

## Watch it run

`run_streamed` reports each event to a closure, for a progress display:

```rust,ignore
let outcome = GraphRunner::new()
    .run_streamed(&mut session, &mut |event| {
        if let GraphEvent::NodeFinished { node, duration_ms } = event {
            println!("{node} took {duration_ms} ms");
        }
    })
    .await;
```

## Drive it yourself

Like a run, a workflow is data and can be moved forward by your own code, one round at a time. `session.start()` tells you which steps to run, and `feed_node_results` takes their updates. Call `drain_records()` each time, because nobody else stores the record then. If you give up, say so with `stop_now(GraphStopReason::Cancelled)`.

[Running a workflow](../reference/api/running-a-workflow.md) in the API reference explains each call.

## Next steps

* [Handle failures in a workflow](handle-failures.md)
* [Keep a record of every step](../operate/records.md)
* [Control spending](../running/spending.md)
