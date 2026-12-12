<!-- description: Connect several steps into a graph with branches, loops, parallel work, retries and a pause for approval. -->
<!-- tags: polarstrike-agentic, Workflows -->

# Build a workflow

A run lets the model choose the next tool. A workflow is for when you know the steps: draft, review, publish. Each step is a node, and the edges between them are yours. A node can be a plain function, a whole run or another workflow.

## Decide whether you need one

| You have | Use |
| --- | --- |
| One question, some tools, one conclusion | A [run](../concepts/how-a-run-works.md) |
| Fixed steps, some of which ask a model | A workflow |
| A run that sometimes needs a specialist | [Delegation](../tools/delegation.md) |

## Write your first graph

This one drafts a text, reviews it and goes back until the review passes.

**src/main.rs**

```rust
use polarstrike_agentic::prelude::*;
use serde::{Deserialize, Serialize};

/// What the steps share.
#[derive(Clone, Serialize, Deserialize)]
struct Article {
    text: String,
    drafts: u32,
    approved: bool,
}

/// What a step may change.
enum Change {
    Draft(String),
    Review(bool),
}

impl GraphState for Article {
    type Update = Change;

    fn apply(&mut self, change: Change) {
        match change {
            Change::Draft(text) => {
                self.text = text;
                self.drafts += 1;
            }
            Change::Review(approved) => self.approved = approved,
        }
    }
}

#[tokio::main]
async fn main() -> Result<(), GraphBuildError> {
    let draft = FnNode::new("draft", |article: Article| async move {
        let text = format!("Version {} of the article.", article.drafts + 1);
        Ok::<_, NodeError>(Change::Draft(text))
    });
    let review = FnNode::new("review", |article: Article| async move {
        Ok::<_, NodeError>(Change::Review(article.drafts >= 2))
    });

    let graph = Graph::builder()
        .node(draft)
        .node(review)
        .entry("draft")
        .edge("draft", "review")
        .conditional("review", |article: &Article| {
            let next = if article.approved { END } else { "draft" };
            vec![next.to_string()]
        })
        .build()?;

    let start = Article {
        text: String::new(),
        drafts: 0,
        approved: false,
    };
    let mut session = GraphSession::new(&graph, GraphBounds::default(), start);

    match GraphRunner::new().run(&mut session).await {
        GraphOutcome::Finished { state } => println!("{} ({} drafts)", state.text, state.drafts),
        other => println!("did not finish: {other:?}"),
    }
    Ok(())
}
```

**Output**

```text
Version 2 of the article. (2 drafts)
```

A node reads the state and returns an update. It never changes the state itself: `apply` does, in one place. That is what makes parallel steps safe to combine.

`build()` checks the wiring before anything runs. An edge to a node that does not exist, a node with no way out and a node nothing leads to are all errors that name the node.

## Connect the steps

| You want | Write |
| --- | --- |
| One step after another | `.edge("draft", "review")` |
| The end | `.edge("publish", END)` |
| Several steps at the same time | `.fan_out("collect", ["web", "files"])` |
| A choice made while it runs | `.conditional("review", \|state\| vec!["draft".into()])` |
| A pause for a person | `.interrupt_before("publish")` |

Parallel steps join at the next node they share. It runs once, after all of them.

> [!WARNING]
> A node has one outgoing connection. A second `.edge` from the same node replaces the first. Use `.fan_out` to start several steps.

## Use a run as a step

`AgenticNode` is a whole [run](../concepts/how-a-run-works.md) inside a step, with its own tools, limits and conclusion. One closure turns the state into the question, the other turns the outcome into an update.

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
)
.instructions_text("You are a technical writer.")
.for_caller(Caller::new("article-42").with_realm("acme"))
.with_recorder(recorder);
```

Give a run that did not finish its own place in the state, and have your conditional edge check it. If you return an empty draft instead, the next step reviews an empty draft and the graph ends as `Finished`. `Finished` says the graph reached the end, not that every step worked.

Without `.for_caller`, the node has no permissions, and its tools with requirements are refused. [Say who it acts for](limit-and-record-a-workflow.md#say-who-it-acts-for) explains which form to use in a service.

## Reuse a workflow inside another

`SubgraphNode::mapped` runs one graph as a step of another. You say how the outer state becomes the inner one, and how the result comes back:

```rust,ignore
let publish = SubgraphNode::mapped(
    "publish",
    Arc::new(publishing_graph),
    |article: &Article| Publication::from(article.text.clone()),
    |publication, _article| Change::Published(publication.address),
);
```

If both workflows share one state type, `SubgraphNode::new` is shorter. It starts the inner one with a copy of the outer state.

Only the update you return comes back. Everything else the inner workflow wrote into its state stays there.

An inner workflow can also [wait for a person](wait-for-a-person.md#approve-a-step-inside-another-workflow).

## Let someone review the graph first

`graph.to_mermaid()` and `graph.to_dot()` draw the graph as text. Put the result in a pull request, where Mermaid is shown as a picture. Steps that wait for a person have their own shape, and a conditional edge points to a question mark, because its target is only known at run time.

`graph.topology()` and `graph.interrupt_gates()` return the same as data. Use them in a test that fails when a change removes the stop before a payment.

## Start from a ready-made shape

The two shapes people build most often are in `graph::presets`:

* `reflection(maker, critic, done)` repeats two steps until `done` says stop.
* `supervisor(lead, workers, route)` lets one step hand out work until `route` returns `None`.

Both give you an ordinary graph with the same limits. If you need one more edge, build it with `Graph::builder()`.

## What a graph refuses

`build()` returns an error for wiring that would run and do the wrong thing:

| Error | The mistake |
| --- | --- |
| `Empty`, `NoEntry`, `UnknownEntry` | There are no steps, or no known start |
| `UnknownSource`, `UnknownTarget` | An edge names a step that does not exist |
| `DanglingNode` | A step has no way out. Add an edge, or one to `END`. |
| `UnreachableNode` | Nothing leads to a step. Usually a second `.edge` replaced the first. |

It cannot check where a conditional edge leads, because your closure decides that later. A name that does not exist ends the workflow as `Failed` when it gets there.

## Next steps

* [Handle failures in a workflow](handle-failures.md)
* [Wait for a person in a workflow](wait-for-a-person.md)
* [Limit and record a workflow](limit-and-record-a-workflow.md)
