# `supervisor`

A supervisor multi-session workflow: a supervisor node decides which specialist runs next,
each specialist reports back, and the supervisor loops until the work is done, wired by the
`supervisor` preset. The nodes are deterministic closures; swap them for `AgenticNode`s and it
becomes a real team of LLM sessions.

```sh
cargo run --features "client" --example supervisor
```

OFFLINE, runs with no network, no keys, no local models.

---

## What this is for

An alert lands and the work splits into jobs of different shapes: search the estate for
affected hosts, then write the incident up. Those are different prompts, different tools and
different failure modes, so you do not want one session doing both, you want one place that
decides what happens next, specialists that only do their own job, and control returning to
the decider after each one. That is the supervisor shape: a controller node, N worker nodes,
and a static edge from every worker back to the controller.

## What goes wrong without it

Routing by name is the hazard, and the preset closes two versions of it before a run starts.

Nodes are registered by name, and `GraphBuilder::node` / `add_node` replace any previous
registration under the same name. So a worker named like the supervisor would overwrite the
supervisor's conditional edge with a plain loop-back, the supervisor would stop being in
control of the run while the graph still built and still ran. And two workers sharing a name
means the second silently replaces the first, so the supervisor routes to a name that runs the
wrong body. `presets::supervisor` walks the worker list before building and returns
`GraphBuildError::NameCollision` for either case; both reasons are written out in comments
above the tests in `src/graph/presets.rs`.

The other thing this shape buys is that the routing decision is ordinary Rust. `route` is a
`Fn(&S) -> Option<String>` reading the shared state, and the set of specialists is fixed at
build time by the workers you registered. Whatever a supervisor session contributes reaches
the router by being written into the state first. It does not become a call directly.

## Reading the output

```
SuperStepStarted { super_step: 1, nodes: ["searcher"] }
NodeFinished { node: "searcher", duration_ms: 0 }
SuperStepStarted { super_step: 2, nodes: ["supervisor"] }
```

Control comes back to the supervisor after the worker. That is the `edge(worker, supervisor)`
the preset adds for every worker, the specialist does not choose what happens next.

```
mission complete after 3 assignment(s):
  - found 3 candidate hosts
  - drafted the incident summary
```

Three assignments, two findings. Worth not skimming past: `step` counts supervisor visits, and
the supervisor ran a third time purely to decide there was nothing left to do. On that visit
`route` hit its `_ => None` arm, which the preset maps to `END`, the frontier emptied, and the
run finished.

## How it works

The state carries both a counter and the accumulated results, and the reducer folds each kind
separately:

```rust
impl GraphState for Mission {
    type Update = Progress;
    fn apply(&mut self, update: Progress) {
        match update {
            Progress::Assigned => self.step += 1,
            Progress::Reported(note) => self.findings.push(note),
        }
    }
}
```

Workers are handed over as trait objects:

```rust
let searcher: Arc<dyn Node<Mission>> = Arc::new(FnNode::new("searcher", ...));
```

`presets::supervisor` takes `impl IntoIterator<Item = Arc<dyn Node<S>>>` and registers each one
with `GraphBuilder::add_node`, so the same worker value can be shared rather than rebuilt per
graph.

The router is the whole plan:

```rust
|s: &Mission| match s.step {
    1 => Some("searcher".to_string()),
    2 => Some("writer".to_string()),
    _ => None,
}
```

`presets::supervisor` translates this into the supervisor's conditional edge:
`Some(worker) if worker != END => vec![worker]`, and everything else, including `None`,
to `[END]`. So returning `None` is how a mission ends.

```rust
let graph = presets::supervisor(supervisor_node, vec![searcher, writer], |s: &Mission| ...)
    .expect("valid supervisor graph");
```

The preset returns a `Result`, and this is where the name-collision check above fires.

## What this does NOT do

- **There is no model, and nothing here actually decides.** The supervisor node returns
  `Progress::Assigned` and nothing else; the sequence lives in `route` as a fixed step counter.
  The preset's own documentation describes the intended arrangement, `route` "reads whatever
  decision the supervisor node wrote into the state", and this example does not demonstrate
  that half. What it shows is the wiring: controller → worker → controller, ended by the
  router.
- **Worker names are strings, checked at run time.** A conditional router's targets depend on
  state, so `build()` cannot validate them; a router naming a node that does not exist fails
  the *run* with `GraphError::UnknownNode` (there is a test for exactly this in
  `src/graph/build.rs`). Renaming a worker without renaming it in `route` compiles fine.
- **One specialist at a time.** `route` returns `Option<String>`, a single name, so this
  preset is sequential by construction. Concurrent delegation means building the graph
  directly: `GraphBuilder::conditional` takes `Fn(&S) -> Vec<String>`, and `fan_out` runs
  several nodes in one super-step.
- **Nothing is persisted.** `GraphRunner::new()` attaches no recorder (`recorder: None` in
  `src/graph/runner.rs`), so the `NodeRecord`s the session emits are never written anywhere.
- **The run is not asserted.** The only thing that can fail this example is
  `.expect("valid supervisor graph")` at build time. This example prints its findings; it does
  not assert them, so it will not fail if the behaviour changes silently, the recorded output
  is what catches that.

## See also

- [`../reflection_graph/README.md`](../reflection_graph/README.md), the other preset in
  `src/graph/presets.rs`, and the same cycle-plus-conditional-edge machinery aimed at a
  maker/critic loop instead of delegation.
- [`../../docs/workflows.md`](../../docs/workflows.md), the prose chapter: the four ideas
  behind the runtime, fan-out and fan-in, and the note on declaring a `Caller` for any node
  whose tools reach real systems.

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
