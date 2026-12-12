<!-- description: Retry a step that fails for a moment, use a second one when the first is down, and route what did not work to a person. -->
<!-- tags: polarstrike-agentic, Workflows -->

# Handle failures in a workflow

A workflow that runs every night talks to services you do not control. One of them will be down tonight. If nothing is prepared, one failed step ends the whole workflow. This page shows three answers: try again, use something else, or carry the failure to where it can be handled.

## Choose what a failure means

| The step fails because | Use | What happens |
| --- | --- | --- |
| A service is busy for a moment | `RetryNode` | The step runs again after a short wait |
| A service is down and you have another one | `FallbackNode` | The second step takes over |
| The work cannot be done, and the rest can go on without it | Your own state | The step says so, and an edge decides what comes next |
| Nothing after it makes sense | Nothing | The workflow ends as `Failed` with the name of the step |

## Retry, then fall back

In this program, the exchange rates arrive on the second attempt. The rating service never answers, so its mirror does.

**src/main.rs**

```rust
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use polarstrike_agentic::graph::{FallbackNode, RetryNode};
use polarstrike_agentic::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
struct Invoices {
    rate: f64,
    ratings: String,
}

enum News {
    Rate(f64),
    Ratings(&'static str),
}

impl GraphState for Invoices {
    type Update = News;

    fn apply(&mut self, news: News) {
        match news {
            News::Rate(rate) => self.rate = rate,
            News::Ratings(source) => self.ratings = source.into(),
        }
    }
}

#[tokio::main]
async fn main() -> Result<(), GraphBuildError> {
    let attempts = AtomicU32::new(0);
    let fetch_rate = FnNode::new("rate", move |_: Invoices| {
        let attempt = attempts.fetch_add(1, Ordering::Relaxed) + 1;
        async move {
            println!("rate: attempt {attempt}");
            match attempt {
                1 => Err(NodeError::msg("the service is busy")),
                _ => Ok(News::Rate(0.92)),
            }
        }
    });
    let rate = RetryNode::new(fetch_rate)
        .with_max_retries(3)
        .with_base_delay(Duration::from_millis(20));

    let main_service = FnNode::new("main", |_: Invoices| async {
        Err::<News, _>(NodeError::msg("connection refused"))
    });
    let mirror = FnNode::new("mirror", |_: Invoices| async {
        Ok::<_, NodeError>(News::Ratings("the mirror"))
    });
    let ratings = FallbackNode::new("ratings", main_service, mirror);

    let graph = Graph::builder()
        .node(rate)
        .node(ratings)
        .entry("rate")
        .edge("rate", "ratings")
        .edge("ratings", END)
        .build()?;

    let start = Invoices {
        rate: 0.0,
        ratings: String::new(),
    };
    let mut session = GraphSession::new(&graph, GraphBounds::default(), start);
    match GraphRunner::new().run(&mut session).await {
        GraphOutcome::Finished { state } => {
            println!("rate {} and ratings from {}", state.rate, state.ratings);
        }
        GraphOutcome::Failed { error, .. } => println!("failed: {error}"),
        other => println!("{other:?}"),
    }
    Ok(())
}
```

**Output**

```text
rate: attempt 1
rate: attempt 2
rate 0.92 and ratings from the mirror
```

Both wrappers are steps themselves, so you can put a retry inside a fallback. The second service is then asked only when the first has used up its attempts.

## Know how a retry behaves

| | |
| --- | --- |
| How often | 3 retries after the first attempt. Change it with `.with_max_retries(...)`. |
| How long it waits | 500 milliseconds, then twice as long each time, at most 16 times the first wait. Change the start with `.with_base_delay(...)`. |
| What is retried | Every error, also one that will never go away. A wrong password fails four times. |
| Time | Each attempt gets the full time limit of the step, and all of them count toward the time of the workflow |
| Cost | Every attempt counts, the failed ones too |

A step has 300 seconds. Give a function a shorter limit with `FnNode::with_timeout`, so that a service that hangs is noticed early.

> [!WARNING]
> A retry runs the whole step again. Wrap only steps that are safe to repeat, or protect their tools with an [idempotency store](../security/permissions-and-effects.md#survive-a-restart).

## Find a retry in the record

`RetryNode` keeps the name of the step it wraps, so your edges stay as they are. The record has one entry for the step, however many attempts it took. If all attempts fail, the error says how many there were and why the last one failed.

`FallbackNode` has its own name. Its entry does not say which of the two steps answered. If that matters, write it into the state, as the program above does with `ratings`. If both fail, the error contains both reasons.

## Give a failed run its place

A step that is a whole run does not fail when the run stops at a limit. It returns an outcome, and your closure turns it into an update. This is the moment where failures get lost:

**The failure has its own update**

```rust,ignore
let draft = AgenticNode::new(
    "draft",
    Arc::new(known::ollama()),
    ChatParams::new("llama3.2"),
    TextAnswer::new(),
    |article: &Article| format!("Improve this article:\n{}", article.text),
    |outcome, _article: &Article| match outcome {
        RunOutcome::Finished { output, .. } => Change::Draft(output),
        other => Change::Failed(format!("the draft did not finish: {other:?}")),
    },
);
```

Imagine the last arm returned an empty draft. The reviewer would read an empty text, find no mistakes and approve it. The workflow would end as `Finished`, with every limit respected, and nobody would notice that the text was never written.

`Finished` means the workflow reached its end. It does not mean that each step worked. So write the failure into the state, and let a conditional edge look at it first.

## When a step fails for good

The workflow ends as `Failed`. You get the error and the state as it was before the step.

If other steps ran at the same time, they are allowed to finish, and the record shows that they ran. Their updates are not applied. A step that sent an email has sent it, so look at the record before you start the workflow again.

## Next steps

* [Limit and record a workflow](limit-and-record-a-workflow.md)
* [Survive outages of a model](../models/resilience.md)
* [Wait for a person in a workflow](wait-for-a-person.md)
