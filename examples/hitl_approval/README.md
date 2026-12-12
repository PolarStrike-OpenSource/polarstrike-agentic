# `hitl_approval`

Human-in-the-loop: a workflow that **pauses for approval before an effectful step**, hands you
a serializable checkpoint, and resumes with the human's decision folded into the state. This
is the graph's `interrupt_before` primitive, a real approval gate, not a pattern you assemble
yourself. The nodes are deterministic closures.

```sh
cargo run --features "client" --example hitl_approval
```

OFFLINE, runs with no network, no keys, no local models.

## What this is for

You have a workflow whose last step changes something real, scales a tier, revokes a key,
issues a refund, and policy says a person signs off first. The sign-off does not arrive in
the next 200 ms. It arrives when somebody reads their queue: an hour later, tomorrow, from a
different machine. This example is the shape of that gap: the run stops *before* the effectful
node, hands you a snapshot that is plain JSON, and continues from that snapshot once a
decision exists.

The workflow here is two nodes, `plan` proposes "scale the web tier from 3 to 10 replicas",
`apply` carries it out, with the gate between them.

## What goes wrong without it

Two failures, and they are different failures.

**The run acts before anyone looked.** An approval bolted on inside a node body is a check the
next author can forget to write on the next effectful node. `interrupt_before` sits on the
graph builder instead, so the gate is part of the wiring rather than part of a body somebody
has to open and read, and `Graph::interrupt_gates`, `to_dot` and `to_mermaid` export it
(a gated node is drawn as a hexagon), so a reviewer approves the gate along with the shape.

**The pause outlives the process that is holding it.** If waiting for a human is an `await` on
a channel, the approval window is bounded by the lifetime of one pod: a deploy, an eviction or
an OOM during the wait loses the run, and whoever eventually clicks approve is approving
nothing. Here the pause point is a `GraphCheckpoint`, state plus position, `Serialize` and
`Deserialize`, so the process that asked the question is allowed to die.

One more detail worth knowing, because it decides how much you have to trust the driver:
`resume_from_interrupt` checks the session's phase *before* it applies the decision. Calling it
on a session that is not paused at a gate returns `GraphSessionError::NotAwaitingHuman` and
folds nothing into the state.

## Reading the output

Four lines, and the first and last are the two that matter.

```
PAUSED before ["apply"] for human review.
proposed change: scale the web tier from 3 to 10 replicas
```

The run stopped between the two nodes. `plan` has run, its update is already folded into the
state, which is why the proposed change is readable, and `apply` has not. The change text is
read out of `checkpoint.state`, not out of a live session object: this is the exact payload you
would put in front of a reviewer.

```
applied = true
```

Printed from the state of the *second* run, built from the deserialized checkpoint. `apply`
only reaches this line because `Ev::Approved` was folded in first; without it the node returns
`NodeError::msg("refused: reached apply without approval")` and the outcome is
`GraphOutcome::Failed`, which the example's fallback arm would print as `unexpected: Failed
{ … }`.

## How it works

The gate is one builder call, and the graph is validated at `build()`, before anything runs:

```rust
.edge("apply", END)
.interrupt_before("apply") // ← pause for a human before the effectful node
.build()
.expect("valid graph");
```

The effectful node also checks the state it was given, so the gate is not the only thing
standing between a plan and a deployment:

```rust
let apply = FnNode::new("apply", |s: Change| async move {
    if s.approved {
        Ok::<_, NodeError>(Ev::Applied)
    } else {
        Err(NodeError::msg("refused: reached apply without approval"))
    }
});
```

The pause surfaces as a terminal outcome carrying a checkpoint, not as a callback the runner
holds open. `GraphOutcome` is deliberately exhaustive. There is no wildcard arm to absorb an
`Interrupted` and treat a paused run as finished:

```rust
GraphOutcome::Interrupted { nodes, checkpoint } => {
    println!("PAUSED before {nodes:?} for human review.");
    println!("proposed change: {}", checkpoint.state.plan);
```

Then the round trip, which is the whole argument for the checkpoint being data:

```rust
let json = serde_json::to_string(&checkpoint).unwrap();
let restored: GraphCheckpoint<Change> = serde_json::from_str(&json).unwrap();

let mut resumed = GraphSession::resume(&graph, GraphBounds::default(), restored);
resumed.resume_from_interrupt(Some(Ev::Approved)).expect("resume");
```

Note what is *not* in `restored`: the `Graph` and the `GraphBounds`. Nodes and edges are code,
re-supplied at `resume`, so a checkpoint written by one build still loads into the next one.
The human's decision arrives as an ordinary `S::Update` (`Ev::Approved`) and goes through the
same reducer as any node result, approving is a state update, not a special case.

Internally the session tracks whether the gate has been cleared for the current frontier, so
resuming does not re-trip the same pause; `feed_node_results` resets that flag, so a *later*
visit to the same gated node pauses again.

## Two layers, because approval happens at both

**Act 1 is the graph.** `interrupt_before` pauses a *workflow* between deterministic steps.
The topology decides where the gate is, and it is the same every run.

**Act 2 is the agentic loop**, and it is the half people assume is missing. Here a **model**
decides it wants an effectful tool, and the gate has to sit between that request and the
dispatch. `AgenticBuilder::ask_gated` takes a closure consulted before every tool call:

```rust,ignore
let suspended = agent(issued.clone())
    .ask_gated("refund my order", &mut |tool, _input| match tool {
        "issue_refund" => ToolGate::Suspend,
        _ => ToolGate::Execute,
    })
    .await;
```

Returning `ToolGate::Suspend` stops the loop with
`GatedBuilderRun::Suspended { tool, input, session, .. }`. The tool has **not** run, the
output prints `effects so far: 0` at exactly that point, and `1` only after approval, which is
the claim worth checking. The session is parked on that turn, so `session.checkpoint()`
serializes and a resumed run lands right back on it.

It hands the session back for a reason. `Runner::run_gated` returns `GatedRun`, which tells you
to checkpoint the session, good advice when you assembled it yourself, and unfollowable from
the builder, which owns the session and would drop it on the way out. A suspension whose parked
run cannot be reached is not a pause; it is a failure with a friendlier name, and it would fail
while holding a tool call a human has not answered yet.

**Both halves go through the front door, including the resume**, and that is the part worth
copying. An approval crosses a process boundary: the run parks, the bytes go to a queue, a
person answers minutes or days later, and by then the runner, the registry and the provider
handle that could drive it are gone. `AgenticBuilder::resume` starts from the bytes:

```rust,ignore
let restored: SessionCheckpoint = serde_json::from_str(&json).unwrap();
match agent(issued.clone()).resume(restored).await { .. }
```

Note that `agent` is **one function called by both halves**. Nothing verifies that a resumed
run was rebuilt like the run it continues, a `SessionCheckpoint` carries the transcript and
the accounting, not a description of the agent that produced them, so there is nothing to
compare against. Defining the agent once is the whole mitigation, and it costs a closure.

A denied approval is not an error. Feed the refusal back as tool evidence and the model
reasons about it as a fact, "the refund was declined, tell the customer why", instead of
the run crashing. `resume_gated` is there for the flow that reaches a second decision;
resuming ungated would run every remaining tool unasked, which quietly discards the property
the first gate established.

## What this does NOT do

The human is a `println!`. There is no reviewer identity, no approval queue, no authorisation
check on who is allowed to send `Ev::Approved`, and no rejection path, the example approves
inline, in the same function, microseconds after pausing. A real deployment supplies all of
that, plus somewhere to put the JSON that is not a local `String`.

There is no audit trail. `GraphRunner::new()` attaches no recorder, so the `NodeRecord`s the
session emits, including the `Interrupted` record naming what it paused before, stay in the
session and ride into `GraphCheckpoint::pending_records` rather than being written anywhere.
`GraphRunner::with_recorder` is what makes them durable, and with one attached a failed write
fails the run.

Act 2's gate is a `match` on the tool name. A real deployment gates on the caller's
permissions, the input's magnitude, or a policy engine, the closure sees both the tool and
its input, which is enough to decide, but the example does not pretend to be a policy.

Nothing here is asserted. The example prints its findings; the two `expect` calls would panic
on a driver-sequencing bug, but the claims themselves, that the run paused *before* `apply`,
that it resumed, that `applied` became true, are printed. If `interrupt_before` silently
stopped gating, the outer `match` would fall to its `other =>` arm and the example would still
exit 0. The recorded output in `expected-output.txt` is what catches that.

## See also

- [`workflow_review`](../workflow_review/README.md), exports the graph a reviewer signs off
  on, gates included, *before* it is allowed to run; the natural companion to this one.
- [`pause_and_resume`](../pause_and_resume/README.md), the same checkpoint-and-resume story
  one level down, at the single-session layer, where the budget carried across the pause is
  asserted rather than printed.
- [Wait for a person in a workflow](../../docs/workflows/wait-for-a-person.md) and
  [Ask a person before an action](../../docs/tools/approvals.md), both kinds of approval in prose.

---

## The files here

| File | What it is |
|---|---|
| `main.rs` | the example itself, the whole thing, no other sources |
| `expected-output.txt` | this example's recorded output |

The recorded output is checked on every push by `scripts/check-examples.py`, which runs
the example and diffs stdout against it (normalising elapsed times and byte counts, which
genuinely vary). That is what stops this example drifting away from what it claims while
still exiting 0. If a change is intended, re-record with
`python scripts/check-examples.py --update` and read the diff it prints before committing.
