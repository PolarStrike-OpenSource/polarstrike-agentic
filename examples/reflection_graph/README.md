# `reflection_graph`

A reflection workflow on the graph runtime: a *maker* drafts, a *critic* critiques, and the
graph loops back to the maker until the critic approves, a cycle, a conditional edge, and
typed shared state, wired by the `reflection` preset. Streams its progress events. The nodes
are deterministic closures; swap them for `AgenticNode`s and it is two LLM sessions in a
critique loop.

```sh
cargo run --features "client" --example reflection_graph
```

OFFLINE, runs with no network, no keys, no local models.

---

## What this is for

You have a step whose first output is usually not good enough, a drafted incident summary, a
generated query, a proposed remediation, and a second step that can judge whether it is done.
You want the first step to run again with that judgement in hand, and you want the looping to
be part of the workflow rather than a `while` loop buried in your driver. That is a maker/critic
cycle: two nodes, one conditional edge back to the first.

## What goes wrong without it

A hand-rolled `loop { draft(); if critic_approves() { break } }` around two model calls has no
ceiling other than the condition itself, and the condition is precisely the thing misbehaving
when a critic never approves. Here the loop is a conditional edge and the ceiling is
`GraphBounds`, whose default (`src/graph/session.rs`) is 50 super-steps, 25 visits per node, a
fan-out width of 32, and 600 s of wall clock. Exhausting any of them ends the run as
`GraphOutcome::Stopped { reason, .. }` carrying a `GraphStopReason`, an honest exhaustion the
caller handles, not a hang and not a fabricated "final" draft. The example has an arm for it.

The second failure is why `presets::reflection` returns a `Result` rather than a `Graph`. Nodes
are registered by name, and `GraphBuilder::node` replaces any previous registration under the
same name. A maker and a critic that share a name would therefore compile into a *one-node
self-loop that critiques nothing*, a graph that looks right, builds clean, and never revises.
The preset compares the two names up front and returns `GraphBuildError::NameCollision`
instead; `src/graph/presets.rs` has the test and the reasoning in a comment above it.

## Reading the output

```
SuperStepStarted { super_step: 2, nodes: ["make"] }
```

This is the line to notice. `make` runs a second time, which means the critic did not approve
and the conditional edge routed back to the maker rather than to `END`. The cycle is real, it
is not two nodes run in sequence.

Note also that every frontier here has exactly one member. `nodes` is a list because a fan-out
runs several nodes concurrently in one super-step; a reflection loop is strictly sequential, so
the list never grows.

```
approved after 2 revision(s):
Sentence 1. Sentence 2.
```

`revisions` is incremented by the reducer, once per `Edit::Draft` it folds in, so this count
is the graph's own record of how many times the cycle turned, read back off the shared state
rather than off a counter the maker kept for itself.

## How it works

The state is a struct and the reducer is the only thing that writes to it:

```rust
impl GraphState for Essay {
    type Update = Edit;
    fn apply(&mut self, edit: Edit) {
        match edit {
            Edit::Draft(text) => {
                self.text = text;
                self.revisions += 1;
            }
            Edit::Review { approved } => self.approved = approved,
        }
    }
}
```

Nodes return an `Edit`; they never hand back a mutated `Essay`. That is what keeps the two
concerns apart, the maker cannot forget to bump `revisions`, and the critic's update cannot
clobber the text.

The whole cycle is one preset call:

```rust
let graph = presets::reflection(make, critique, |s: &Essay| s.approved)
    .expect("valid reflection graph");
```

`presets::reflection` (`src/graph/presets.rs`) takes the node names from the nodes themselves
and wires the entry at the maker, a static edge maker → critic, and a conditional edge out of
the critic that returns `[END]` when the predicate reads true and `[maker]` otherwise. The
third argument is that predicate, an ordinary Rust closure over the state, not something the
critic asserts about itself.

The critic's own logic is arithmetic, deliberately:

```rust
let critique = FnNode::new("critique", |s: Essay| async move {
    let sentences = s.text.matches('.').count();
    Ok::<_, NodeError>(Edit::Review { approved: sentences >= 2 })
});
```

The run is driven with the streaming entry point:

```rust
let outcome = GraphRunner::new()
    .run_streamed(&mut session, &mut |event| println!("{event:?}"))
    .await;
```

`run_streamed` invokes the closure on every transition, `SuperStepStarted`, `NodeFinished`,
`Finished`, and the rest of `GraphEvent`. `GraphRunner::run` is the same function with an
empty closure (`src/graph/runner.rs`), so nothing is lost by streaming.

## What this does NOT do

- **There is no model.** Both nodes are `FnNode` closures running in-process. The header says
  swapping in `AgenticNode`s makes this two LLM sessions in a critique loop; nothing here does
  that, so what this example shows is the control flow, not the prompt construction, budget
  or conclusion validation an `AgenticNode` adds around a real session.
- **Convergence here is counting full stops, not judgement.** A real critic is a model and may
  never approve. That run ends on a `GraphBounds` ceiling, which this example prints and does
  not otherwise handle.
- **Nothing is persisted.** `GraphRunner::new()` attaches no recorder (`recorder: None` in
  `src/graph/runner.rs`), so the `NodeRecord`s the session emits stay in the session and are
  never written anywhere. `GraphRunner::new().with_recorder(&sink)` is what makes the run
  audited; a deployment needs that and a durable `GraphRecorder` behind it.
- **The run is not asserted.** The only thing that can fail this example is
  `.expect("valid reflection graph")`, which fires at build time if the preset refuses the
  wiring. The outcome is printed. It prints its findings; it does not assert them, so it will
  not fail if the behaviour changes silently, the recorded output is what catches that.

## See also

- [`../hitl_approval/README.md`](../hitl_approval/README.md), the same graph runtime with the
  other control-flow primitive: a pause before an effectful node, with a serialisable
  checkpoint and a resume.
- [`../../docs/workflows.md`](../../docs/workflows.md), the prose chapter for this module, and
  the same reflection shape written out with two `AgenticNode`s instead of closures.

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
