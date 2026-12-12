# `resilient_workflow`

One flaky step must not kill a long workflow: an overnight invoicing run whose FX-rate service
answers 503 twice, whose risk-feed vendor is down, and whose per-account scoring is a nested
workflow, finishing anyway, with a durable record per node.

```sh
cargo run --features "client" --example resilient_workflow
```

## What this is for

An overnight batch that nobody is watching. Its steps call things that break in ordinary ways:
an FX-rate service that answers 503 under load, a risk-feed vendor whose primary endpoint is
down, and a per-account scoring routine that is really its own workflow you would rather reuse
than paste. The batch has to still be finished by morning.

There is no model in this one on purpose. What flakes here is an external service call, and a
node body is where that call lives.

## What goes wrong without it

**A node error fails a graph fast, by design.** Bare, `fetch_rates` returns an error on its
first attempt and the run is over, the risk feed never runs, scoring never runs, and the
morning report is a stack of nothing. `RetryNode` and `FallbackNode` are the visible failure
policies that stop that, declared where the graph is built so whoever reviews the workflow can
see them.

**A reducer that accumulates what a subgraph already counted.** The scoring subgraph folds a
*count* back into the parent. Writing `self.scored += count` in the reducer would double the
child's own tally, which is why the source assigns:

```rust
// Assigned, not accumulated: the nested workflow folds a COUNT back, and adding
// it to the child's own tally would double it.
Posted::Scored(count) => self.scored = count,
```

**Naming a decorator wrong on the audit trail.** `RetryNode` reports the *wrapped* node's name,
because a decorator is not a node of its own and existing edges must keep working.
`FallbackNode` carries its **own** name, because either body may serve and naming the pair after
the primary would put a body that never ran on the trail.

## Reading the output

The retry is visible only because the node body prints each attempt:

```text
  [fetch_rates]  attempt 1: FX service answered 503
  [fetch_rates]  attempt 2: FX service answered 503
  [fetch_rates]  attempt 3: served USD->EUR 0.9241
```

Three attempts. Now the audit trail for the same run:

```text
  #1 step 0 [Ran] (run)      fetch_rates     <N>ms  node `fetch_rates` ran
  #2 step 1 [Ran] (run)      risk_feed        <N>ms  node `risk_feed` ran
  #1 step 0 [Ran] score_book load_accounts    <N>ms  node `load_accounts` ran
  #2 step 1 [Ran] score_book score_accounts   <N>ms  node `score_accounts` ran
  #3 step 2 [Note] score_book __graph__           -  graph finished at super-step 2
  #3 step 2 [Ran] (run)      score_book       <N>ms  node `score_book` ran
  #4 step 3 [Note] (run)      __graph__           -  graph finished at super-step 3
```

Seven records for a run that made five service calls, across two graphs. Read the third column
first: **two different rows are numbered `#3 step 2`**. `seq` is unique per *graph*, not per
run, and a subgraph runs a graph of its own, so the child restarts at `#1` and its rows sit
beside the parent's carrying the same numbers. Without `scope` naming the layer, one run's
trail cannot be read at all; the key is `(run_id, scope, seq)`.

That is the point of the section the example prints under them:

- `fetch_rates` has **one** `Ran` record, and its duration covers the whole retried call,
  three attempts plus the backoff between them. The driver times `node.run(..)`, and the node it
  is timing *is* the `RetryNode`. Per-attempt detail belongs to the body, which is why the body
  printed it.
- `risk_feed` has **one** `Ran` record under its own name. A served fallback is not
  distinguished in the records, so the state is where the answer lives, the outcome block
  reports ``feed `vendor-mirror` ``.
- `score_book` has **one** `Ran` record, and `load_accounts` and `score_accounts` have their
  own beside it under scope `score_book`. A subgraph inherits the run's recorder, so a nested
  workflow is auditable without being wired up twice. It used to need its own, and forgetting
  that failed nothing: the composition simply left no trace, which is the worst way for an
  audit trail to be wrong.

The line a reader would skim past is in the outcome block: the parent's `accounts` is still `[]`
after a child that loaded three of them. Exactly one update crosses back from a subgraph,
whatever `merge` returns, and this merge returns the count.

## How it works

The retry policy is attached at graph-construction time, not buried in the body:

```rust
let fetch_rates = RetryNode::new(fx_lookup)
    .with_max_retries(3)
    .with_base_delay(Duration::from_millis(20));
```

The fallback pair takes a name of its own, and the two bodies do not:

```rust
let risk_feed = FallbackNode::new("risk_feed", vendor_primary, vendor_mirror);
```

Both then register as ordinary nodes, and the edges reference the names `Node::name()` reports,
`fetch_rates` (forwarded from the wrapped node) and `risk_feed` (the pair's own):

```rust
let graph = Graph::builder()
    .node(fetch_rates)
    .node(risk_feed)
    .node(score_book)
    .entry("fetch_rates")
    .edge("fetch_rates", "risk_feed")
    .edge("risk_feed", "score_book")
    .edge("score_book", END)
    .build()
```

A whole graph runs as one node, with an explicit fold back into the parent:

```rust
let score_book = SubgraphNode::new(
    "score_book",
    Arc::new(scoring),
    |child: Ledger, _parent: &Ledger| Posted::Scored(child.scored),
);
```

And three assertions, because "finished anyway" is the whole claim and a run that quietly
stopped would still have printed a plausible-looking trail:

```rust
assert!(records.iter().any(|record| record.node == "fetch_rates"), ..);
assert!(records.iter().any(|record| record.node == "risk_feed"), ..);
assert_eq!(records.iter().filter(|r| r.node == "fetch_rates").count(), 1, ..);
```

## What this does NOT do

No model, no network. Every node body is a closure that prints and returns; the failures are
scripted (`if attempt < 3 { return Err(..) }`, and a primary vendor that returns `Err` every
time). The 20 ms base delay keeps the example quick, `RetryNode`'s default is 500 ms.

"Durable" here means *audit-first*, not *on disk*. `GraphRunner` persists whatever the last
transition emitted before acting on the next one, and a recorder failure fails the run rather
than letting it continue unaudited. But the recorder is `InMemoryGraphRecorder`, a
`Vec<NodeRecord>` behind a mutex, which dies with the process. A real batch supplies its own
`GraphRecorder` writing somewhere that survives.

The three assertions cover the trail: both decorated nodes appear, and the retried one appears
exactly once. They do **not** assert the outcome. The `FINISHED` line, the merged state, and
`score_book`'s record are printed, not checked, a change that dropped the subgraph's record
would still exit 0, and the recorded output is what catches it.

`RetryNode` retries **every** `NodeError`: the type carries no transient/permanent distinction.
Attach it only where a retry can plausibly change the answer, a deterministic bug simply fails
`1 + max_retries` times, slowly, and then fails the run.

A served fallback leaves no separate mark. If your audit has to show *which* body answered, the
records will not tell you; wire two nodes behind a conditional edge instead, or carry it in the
state as this example does.

## See also

- [`resilient_provider`](../resilient_provider), the same decorator shape one layer down, over
  the transport rather than the workflow; the two share `backoff_delay` so the curves cannot
  drift.
- [Handle failures in a workflow](../../docs/workflows/handle-failures.md), retries and
  fallbacks in prose, and how to find them in the record.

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
