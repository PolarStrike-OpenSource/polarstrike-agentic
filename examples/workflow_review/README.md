# `workflow_review`

Getting a workflow approved BEFORE it is allowed to run: export the exact wiring a reviewer
signs off on, Mermaid, Graphviz DOT, the topology and the approval gates, then run the
reviewed graph and watch it pause at exactly the gate the diagram drew.

```sh
cargo run --features "client" --example workflow_review
```

The workflow is a payments on-call runbook: a triage session reads the alert, a
conditional edge routes on its verdict, and the one step with a side effect, restarting
a service, sits behind an `interrupt_before` gate. The model is scripted, so the same
approved graph runs twice here and the conditional edge goes a different way each time.

---

## What this is for

Somebody has to approve an automated runbook before it is allowed to touch production, and the
thing they approve has to be the thing that actually runs. The wiring is not always in your
source file to show them: a preset or a nested subgraph wires its edges inside the framework,
so approving such a workflow by reading the caller's source would mean reading framework source
too. `Graph::topology`'s own doc comment in `src/graph/build.rs` says exactly that, which is why
the compiled graph exports its own shape, entry node, approval gates, every edge, and a
Mermaid or DOT render, rather than leaving a reviewer to reconstruct it.

## What goes wrong without it

A diagram maintained by hand describes the graph as of whenever someone last remembered to
update it, and nothing fails when it stops being true.

A *generated* diagram that guesses is worse, because it is trusted. The conditional edge in
this runbook lands on `restart_service` in run 1 and on `log_only` in run 2, from the same
approved graph, because the target is a function of a verdict that does not exist until the
run produces it. An export that drew either arrow would show a reviewer something true half
the time, and the half it got wrong is the half with the side effect. `EdgeShape::Conditional`
therefore carries no targets at all, and both renderers draw a dashed edge into an unlabelled
`?`. What *is* fixed at build time, where a run pauses, is drawn, as a hexagon.

The run side has the matching problem: an unexpected model reply must not be able to reach an
effectful branch. `Verdict::from_reply` maps anything other than `"restart"` onto `LogOnly`,
the outcome fold maps a stopped or failed session onto `LogOnly` too, and `incident()` starts
a fresh run at `LogOnly`, so the effectful path is unreachable without a real, recognised
answer.

## Reading the output

```
entry node    : triage
approval gates: ["restart_service"]  (the run pauses BEFORE these)
```

```
  triage           -> ?   conditional: target picked from state at run time
```

Those two lines are the honest asymmetry. The gate is reported by name because
`interrupt_before` is fixed when the graph is built; the router's target is reported as `?`
because it is not.

```
    n1{{"restart_service"}}
    n2 -.-> c2{"?"}
```

The same two facts in the Mermaid render: `{{...}}` is the hexagon (the gate) and `-.->` into
a `?` is the conditional. Node ids follow sorted node order, `topology()` iterates a
`BTreeMap`, so `n0` is `log_only`, `n1` is `restart_service`, `n2` is `triage`.

```
  verdict RestartService; restarted so far = false
```

Run 1's verdict is the effectful one and the effect has not happened. The gate stopped the run
between the decision and the action.

The most decisive thing in this file is a line that is **not** in it. The `restart_service`
node body prints

```rust
println!("       (restart_service ran. This is the step the gate protects)");
```

and that string appears nowhere in `expected-output.txt`. Nothing resumed run 1, so the
effectful body never executed.

```
  note filed: filed a low-priority ticket
```

Run 2 never reached the gate at all, the router sent it down `log_only`, which has no gate
and no side effect.

## How it works

The verdict is a closed Rust enum, and the model's free text is mapped onto it before anything
routes:

```rust
fn from_reply(reply: &str) -> Self {
    match reply.trim().to_ascii_lowercase().as_str() {
        "restart" => Self::RestartService,
        _ => Self::LogOnly,
    }
}
```

The conditional edge reads `s.verdict`, never the reply text.

The triage node is a whole agentic session as one node, and the fold is where "no answer" is
kept distinct from "answered `log`":

```rust
|outcome, _s: &Incident| match outcome {
    RunOutcome::Finished { output, .. } => Step::Triaged(Verdict::from_reply(&output)),
    RunOutcome::Stopped { .. } | RunOutcome::Failed { .. } => Step::Triaged(Verdict::LogOnly),
}
```

An exhausted budget or a transport failure is not a verdict. Both land on the branch that
touches nothing.

The gate is attached to the node, not to a path:

```rust
.conditional("triage", |s: &Incident| match s.verdict {
    Verdict::RestartService => vec!["restart_service".to_string()],
    Verdict::LogOnly => vec!["log_only".to_string()],
})
.edge("restart_service", END)
.edge("log_only", END)
.interrupt_before("restart_service")
```

`GraphSession` filters each computed frontier through `is_interrupt_before`
(`src/graph/session.rs`), so the pause happens whenever `restart_service` is about to run,
regardless of which way the router went to get there.

The export and the runs read the same value:

```rust
println!("approval gates: {:?}  ...", graph.interrupt_gates());
for (from, shape) in graph.topology() { ... }
print!("{}", graph.to_mermaid());
```

`entry()`, `interrupt_gates()`, `topology()`, `to_mermaid()` and `to_dot()` are all methods on
the compiled `Graph`, the same `graph` the two `GraphSession`s below are constructed against.

Both outcomes are checked rather than described:

```rust
other => panic!("the gate must pause run 1 before the effectful node, got {other:?}"),
```

The comment above it in `main.rs` is the reason: *"An 'expected X, got Y' println is not a
check: the example prints its surprise and exits 0, so a graph that stopped routing through
the gate would still look fine."* Both runs' fall-through arms panic.

## What this does NOT do

- **The model is scripted, in-process.** `Scripted` holds a `Mutex<Vec<&'static str>>` and
  hands out one reply per `chat` call, so run 1 consumes `"restart"` and run 2 consumes
  `"log"`. A third run would get `ProviderError::Transport("script exhausted")`, which the
  fold turns into `LogOnly`. `main.rs` states the swap: replace it with `OpenAiCompat` /
  `AnthropicNative` and the wiring below is unchanged.
- **Nothing resumes.** Run 1 stops at the interrupt and the example ends there. Persisting the
  checkpoint, collecting a decision out of band and resuming is the other half, in
  `examples/hitl_approval`.
- **The export is a review artifact, not a control.** Nothing here stores an approval, and
  nothing checks at run time that the graph being run is the graph that was approved. What the
  export does give you is a diff-able artifact: node order is deterministic and both renderers
  are pinned byte-for-byte by unit tests in `src/graph/build.rs`, so a wiring change shows up
  as a diff in review rather than as churn.
- **The assertions cover the outcome VARIANT, not which node.** Run 1's arm matches
  `GraphOutcome::Interrupted { nodes, .. }` and only *prints* `nodes`; it never compares them
  against `["restart_service"]`. A graph that paused before some *other* node would satisfy
  run 1's arm just as well; nothing here reads which node it was.

  Resist the obvious demonstration, though, I reached for it and it is wrong. Gating
  `triage` instead is not a counterexample, because `triage` is the entry node and the
  interrupt filter runs on the very first frontier: *both* runs would pause, and run 2 would
  hit its own `panic!` arm and abort. A real counterexample needs a node on run 2's branch
  that run 2 does not reach. Run 2's half of the check is genuinely the stronger one: the
  gate makes a `Finished` outcome imply `restart_service` never ran, so that panic does pin
  the branch.
  The exported topology and diagrams are printed, not asserted against the run, again, the
  recorded output is what catches a change there.
- **Two examples check their graph outcomes more strictly than this one.**
  `examples/production_pipeline` carries nineteen `assert!`/`panic!` sites, including one on a
  laundered approval; `examples/resilient_workflow` carries three on its trail. This one has
  two.
- **Nothing is persisted.** `GraphRunner::new()` attaches no recorder (`recorder: None` in
  `src/graph/runner.rs`), so the `NodeRecord`s the session emits ride into the checkpoint's
  `pending_records` and are never written anywhere durable.

## See also

- [`../hitl_approval/README.md`](../hitl_approval/README.md), the half this example stops
  short of: persist the checkpoint, apply the human's decision as a state update, resume.
- [`../../docs/workflows.md`](../../docs/workflows.md), the prose chapter, including the
  human-in-the-loop interrupt and the note that pausing never launders the wall-clock budget.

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
