# Workflows: the graph runtime

An [`AgenticSession`](sessions.md) runs *one* run to a conclusion. A **workflow** is
several steps wired together, retrieve, reason, critique, branch on the result, maybe loop,
maybe pause for a human. That is the `graph` module. If you know LangGraph's `StateGraph`,
you already know the shape; the difference is that every guarantee from the rest of this
framework, bounds, fencing, schema-validated conclusions, audit-first records,
checkpoint/resume, carries straight through.

## The model in four ideas

1. **State + reducer.** You define a typed state struct and a reducer (`GraphState::apply`).
   Nodes never mutate the state directly; each returns an *update*, and the graph folds it in.
   That is what makes parallel branches merge deterministically.
2. **Node.** One async unit of work over the state: a closure ([`FnNode`]), a whole run
   ([`AgenticNode`]), or a nested graph ([`SubgraphNode`]).
3. **Edge.** Control flow: a static edge, a **fan-out** to several nodes, or a
   **conditional** router that picks the next node(s) from the state.
4. **Super-step.** The current *frontier* of nodes runs (concurrently on a fan-out); updates
   fold in; the next frontier is computed. Two edges into the same node **join** there.

## A worked example: a reflection loop

A writer run drafts, a critic run critiques, and a conditional edge loops back until the
critic approves or a round budget is hit, a cycle, a conditional edge, and shared state, all
at once.

```rust,ignore
use polarstrike_agentic::prelude::*;
use serde::{Serialize, Deserialize};
use std::sync::Arc;

#[derive(Clone, Serialize, Deserialize)]
struct Draft { topic: String, text: String, critique: String, rounds: u32, stalled: Option<String> }

enum Edit { Text(String), Critique(String), Stalled(String) }

impl GraphState for Draft {
    type Update = Edit;
    fn apply(&mut self, edit: Edit) {
        match edit {
            Edit::Text(t)     => { self.text = t; self.rounds += 1; }
            Edit::Critique(c) => { self.critique = c; }
            Edit::Stalled(why) => { self.stalled = Some(why); }
        }
    }
}

// Two runs, each a node. `AgenticNode` runs a full, bounded, fenced session per visit.
let write = AgenticNode::new(
    "write", provider.clone(), ChatParams::new("model"), TextAnswer::new(),
    |s: &Draft| format!("Topic: {}\nPrevious critique: {}\nWrite or revise the piece.", s.topic, s.critique),
    |outcome, _s| match outcome {
        RunOutcome::Finished { output, .. } => Edit::Text(output),
        other => Edit::Stalled(format!("write did not finish: {other:?}")),
    },
)
.instructions_text("You are a sharp technical writer.")
.for_caller(Caller::new("draft-42").with_realm("acme"));   // whose authority this node acts under

let critique = AgenticNode::new(
    "critique", provider.clone(), ChatParams::new("model"), TextAnswer::new(),
    |s: &Draft| format!("Critique this draft; reply APPROVED if it is ready:\n{}", s.text),
    |outcome, _s| match outcome {
        RunOutcome::Finished { output, .. } => Edit::Critique(output),
        other => Edit::Stalled(format!("critique did not finish: {other:?}")),
    },
).instructions_text("You are a demanding editor.");

let graph = Graph::builder()
    .node(write)
    .node(critique)
    .entry("write")
    .edge("write", "critique")
    .conditional("critique", |s: &Draft| {
        if s.stalled.is_some() || s.rounds >= 3 || s.critique.contains("APPROVED") {
            vec![END.to_string()]          // stalled, good enough, or out of budget → finish
        } else {
            vec!["write".to_string()]      // loop back for another revision
        }
    })
    .build()?;                             // build() validates the graph up front

let mut session = GraphSession::new(&graph, GraphBounds::default(), Draft {
    topic: "Rust ownership".into(), text: String::new(), critique: String::new(), rounds: 0,
});
match GraphRunner::new().run(&mut session).await {
    GraphOutcome::Finished { state }   => println!("final draft:\n{}", state.text),
    GraphOutcome::Stopped  { reason, .. } => println!("stopped: {reason}"),      // e.g. cycle bound
    GraphOutcome::Failed   { error, .. }  => println!("failed: {error}"),
    GraphOutcome::Interrupted { .. }      => unreachable!("no interrupts here"),
}
```

The cycle can never run away: the router's `rounds >= 3` is your logical bound, and
[`GraphBounds`] (`max_node_visits`, `max_super_steps`, `wall_clock`) is the hard backstop,
exhausting it is an honest `GraphOutcome::Stopped`, never an infinite loop.

### The mapper is where a node failure goes to hide

Look at what those two `match`es do with anything that is not `Finished`. A node's mapper
turns a `RunOutcome` into a state update, and the router then reads **state**, it never sees
the outcome. So a `_ =>` arm that returns an ordinary-looking update hands the router
something it cannot tell from success.

This is not theoretical, and it is worse than losing work. Run the earlier shape of this
example against a slow endpoint: the `write` node stops on `wall_clock`, its `_ =>` arm
returns `Edit::Text(String::new())`, the critic then reviews an empty draft, *its* `_ =>` arm
returns `Edit::Critique("APPROVED")`, the router sees an approval and routes to `END`, and
the graph reports **`GraphOutcome::Finished`** over a draft nobody wrote. Every bound behaved
correctly. Every node record says `ran`. The only thing that went wrong is that two arms
written for tidiness said "no output" and "approved" instead of "this did not finish".

`GraphOutcome::Finished` means *the graph reached `END`*, not that the nodes succeeded. If you
want the second thing, the mapper has to put the failure somewhere the router looks, which is
why `Draft` carries `stalled` above, and why the router checks it before anything else. Naming
the outcome in the message (`{other:?}`) costs one line and is the difference between a trail
that explains an empty draft and one that does not.


### What `build()` refuses

Every one of these is a wiring mistake that would otherwise surface as a run that finished
*successfully* having done the wrong thing, so they are caught before the first node runs:

| `GraphBuildError` | The mistake |
|---|---|
| `Empty` / `NoEntry` / `UnknownEntry` | nothing registered, or an entry that was not |
| `UnknownSource` / `UnknownTarget` | an edge naming a node that does not exist |
| `DanglingNode` | a node with no way out, add an edge, or an edge to `END` |
| `UnreachableNode` | a node with no way in |

`UnreachableNode` is the one worth knowing about, because the usual way to produce it looks
correct: **a second `edge` from the same node replaces the first rather than fanning out.**

```rust,ignore
.edge("gather", "search_web")
.edge("gather", "search_docs")   // NOT a fan-out, this REPLACES the edge above
```

`search_web` keeps its own outgoing edge, so it is not dangling; nothing routes to it any
more, so the run quietly skips it. Use `fan_out` for concurrent branches. A node reachable
only through a `conditional` is never refused, a router picks its targets from state at run
time, so nothing can prove ahead of time that it is unreachable.

## Fan-out and fan-in

Run branches concurrently and join them:

```rust,ignore
let graph = Graph::builder()
    .node(gather).node(search_web).node(search_docs).node(synthesize)
    .entry("gather")
    .fan_out("gather", ["search_web", "search_docs"])   // both run concurrently
    .edge("search_web", "synthesize")
    .edge("search_docs", "synthesize")                  // two edges in → join once
    .edge("synthesize", END)
    .build()?;
```

`search_web` and `search_docs` run in the same super-step; their updates fold into the state
in a deterministic order; `synthesize` runs once, after both. The reducer is what makes the
join safe, the two branches can't clobber each other.

## Human-in-the-loop (a first-class interrupt)

Mark a node `interrupt_before` and the run pauses *before* it, handing you a checkpoint:

```rust,ignore
let graph = Graph::builder()
    .node(plan).node(execute)
    .entry("plan").edge("plan", "execute").edge("execute", END)
    .interrupt_before("execute")            // approval gate before the effectful step
    .build()?;

match GraphRunner::new().run(&mut session).await {
    GraphOutcome::Interrupted { nodes, checkpoint } => {
        // Persist `checkpoint` (plain serde), show the plan to a human, collect a decision…
        let mut resumed = GraphSession::resume(&graph, GraphBounds::default(), checkpoint);
        resumed.resume_from_interrupt(Some(/* an Edit the human chose, or */ approval_update))?;
        GraphRunner::new().run(&mut resumed).await          // …then continue
    }
    other => other,
};
```

The checkpoint is data, not a live object, persist it to a database, resume in a different
process next week. Pausing never launders the wall-clock budget.

### The other half: a human step inside an agentic loop

`interrupt_before` gates a *workflow* between deterministic steps, the topology decides
where the gate is. When a **model** decides it wants an effectful tool, the gate has to sit
between that request and the dispatch instead. That is
[`Runner::run_gated`](sessions.md), and it is the same production loop with one question
added:

```rust,ignore
let gated = runner
    .run_gated(&mut session, &mut |tool, _input| match tool {
        "issue_refund" => ToolGate::Suspend,
        _ => ToolGate::Execute,
    })
    .await;

if let GatedRun::Suspended { tool, input, .. } = gated {
    // The tool did NOT run. Park `session.checkpoint()`; a resumed run lands on this turn.
}
```

A denied approval is not an error, feed the refusal back as tool evidence and the model
reasons about it as a fact ("the refund was declined, tell the customer why") instead of the
run crashing. The suspension is written into the audit trail, so a reviewer can see the run
stopped and what it stopped on.

### Composing a workflow that contains an approval

A subgraph whose child pauses used to fail the parent, which meant a workflow with a human
step was the one kind that could not be reused inside a larger workflow.
[`SubgraphNode::on_interrupt`] folds the pause into an ordinary parent update carrying the
child's checkpoint, and `resuming_from` reads it back with the decision:

```rust,ignore
SubgraphNode::mapped("review", child_graph, project_in, fold_out)
    .on_interrupt(|nodes, checkpoint, _parent| Update::Paused(nodes, Box::new(checkpoint)))
    .resuming_from(|p| p.child.clone().filter(|_| p.approved).map(|c| (c, None)))
```

There is no nested wire format: a parent's state is already serialized in its own
checkpoint, so a paused child rides along inside it. What happens after the pause stays the
topology's decision, pause the parent too, route elsewhere, or park it.

A decision **is** a `GraphState::Update`, so passing one applies it. Approval usually means
"continue", which is `None`; passing a value overwrites whatever the child had computed.

## Budgets: shape and spend

`GraphBounds` bounds four things about a run's *shape*, super-steps, node visits, frontier
width, wall clock, and two about its **spend**: `max_total_tokens` and `max_cost_micros`,
summed across every node that reports it.

Shape ceilings cannot see spend. Ten cheap nodes and ten nodes each carrying a 200k-token
context look identical to a visit counter, which is the same argument the session bounds
make for one loop and matters more in a graph, because a graph is where per-node budgets
multiply.

A node reports spend through [`Node::run_metered`], which defaults to reporting **none**,
the truthful answer for a node that makes no model calls, and the reason these ceilings
cannot fire on a graph of pure closures. `AgenticNode` and `SubgraphNode` override it. Spend
also rides on a *failure* (`NodeError::with_usage`), because a node that spent and then
failed did spend it, and `RetryNode` re-runs failed bodies.

Like the wall clock, spend is checked between super-steps and stops *future* work rather
than retroactively failing a run that already finished, so a graph whose last node merely
crosses the line still reports `Finished`. Spend rides through `GraphCheckpoint`, so pausing
cannot launder it.

## Authority inside a graph

Every `AgenticNode` runs a real session against a real `ToolRegistry`, so it needs a
`Caller` like any other run. `for_caller(..)` declares it; without one the node acts under a
node-scoped default, which means a tool declaring a permission the default does not hold is
refused, fail-closed, and the refusal reaches the model as evidence rather than killing the
run. Declare the caller explicitly for any node whose tools reach real systems, and read
tenancy inside those tools from the invocation, never from state the model helped write.

### The session a node builds is yours to configure

A node assembles its own `SessionConfig`, so anything you would set on a session has to be
reachable from the node or it is not reachable at all. Five settings that were not, and now
are: `with_output_scanner`, `with_evidence_scanner`, `with_tool_result_fence`,
`with_budget_nudge`, `with_prompt_version`. Marker scanning is two of the sixteen defences,
and a graph node ran without either, whatever the same agent had configured elsewhere.

`with_context_strategy` is the one to reach for on a long node. It is documented as required
for runs that accumulate evidence past the model's context window, and a model-driven node
inside a loop is exactly that; a run that cannot compact does not degrade gracefully, it grows
until the provider refuses the transcript. `DelegateTool` takes the same setting for the same
reason.

```rust,ignore
let node = AgenticNode::new(..)
    .with_output_scanner(MarkerScanner::new(COMMON_INJECTION_MARKERS.iter().copied()))
    .with_context_strategy(Arc::new(EvidenceCompactor::default()));
```

## Streaming, audit, and custom drivers

- **Streaming:** `GraphRunner::run_streamed(&mut session, &mut |event| …)` fires a
  [`GraphEvent`] for every transition (`SuperStepStarted`, `NodeFinished`, `Interrupted`,
  `Finished`, `Stopped`, `Failed`), wire it straight to a console or SSE endpoint.
- **Audit:** attach a [`GraphRecorder`] (`GraphRunner::new().with_recorder(&rec)`) and every
  node transition persists a [`NodeRecord`] as it happens, audit-first, exactly like the
  single-run [`Recorder`](records-and-eval.md). Give an `AgenticNode` its own recorder to
  capture the nested run's *inner* steps too.
- **Custom drivers:** [`GraphSession`] is sans-IO. `start()` hands you a [`GraphTurn`], you do
  the work, you call `feed_node_results`. That is how you relay a workflow across machines or
  drive it one node per HTTP request, the same inversion the single-run kernel uses.

## When to reach for a graph

Use a single [`AgenticNode`]/[`AgenticSession`] when one run with tools can do the job. Reach
for a graph when the *control flow* is the point: explicit branching, parallel work that must
join, a critique/reflection loop, a supervisor delegating to specialists, or a human approval
gate in the middle. Presets for two common shapes, [`reflection`](../src/graph/presets.rs) and
[`supervisor`](../src/graph/presets.rs), build on this module; anything else is assembled
from the same `Graph::builder()` pieces they use.
