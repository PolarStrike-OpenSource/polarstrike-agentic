# `production_pipeline`

**Everything at once.** If you read one example, read this one: an on-call remediation
pipeline with every part of the crate doing its job in the same run.

```sh
cargo run --features "mcp,tracing" --example production_pipeline
```

OFFLINE, no API key, no network, no MCP server, no collector.

## What this is for

You run on-call automation that is allowed to fix things. A pager alert fires, checkout p99
at 4.1s, errors at 7.4%, and a model is supposed to read the deploy log and the health
endpoint, decide what is wrong, and propose one action. A human then decides whether the
rollback actually happens.

The awkward part is everything around that. The tools belong to the SRE platform's MCP
server, not to you. The region you prefer is mid-outage. And the process that took the
approval is not the process that applies it, because the human took eleven minutes and your
worker was rescheduled in the meantime. This example is that shape end to end: four MCP tools
on two belts, a four-layer transport stack, a graph that pauses before the one node that
changes anything, a JSON checkpoint, and a second process that finishes the job.

## What goes wrong without it

Five specific mistakes, each of which this pipeline is arranged to make structurally
impossible rather than discouraged.

**The model reaches the effectful tool.** The platform offers `drain_cluster` and
`roll_back_deploy` alongside the two diagnostics. If one registry carries all four, then every
defence against the model rolling something back is a sentence in a prompt. Here the triage
node's `ToolRegistry` simply does not contain those names, so the first gate, is this name
registered, refuses before permissions, effect posture or idempotency are even consulted.

**Approval laundering.** `interrupt_before` pauses the graph, but a pause is a scheduling
decision. Anything that resumes the session, a supervisor retrying a failed job, an operator
with a `resume` button, a bug, reaches `remediate` with the same state. If the node trusts
that it was only scheduled because someone approved, the approval is decorative. From the
source: *"`interrupt_before` is the pause; this is the guard, and a guard that trusts the
scheduler is not a guard."*

**Double execution.** An impatient operator hits retry; a flaky supervisor redelivers. A
rollback applied twice is a second outage. `roll_back_deploy` is admitted without
`read_only()`, so it keeps `McpToolset::admit`'s fail-closed default of `Safety::Effectful`,
which makes its idempotency `Once`, which makes the exact repeat inside one run a refusal.

**A default that hides a broken read.** The comment on `text_of` records this happening
during the example's own development: the first draft guessed the raw MCP
`{"content":[{"text":…}]}` shape rather than the `{"result": "<text>"}` that
`McpClient::call_tool` normalises to, read it with `unwrap_or("")`, and so `verify` silently
concluded the service was unhealthy. The demo still ran. `text_of` now panics on a shape it
does not recognise.

**A trace that looks like coverage.** Through a failover chain the configured adapter cannot
know which endpoint will serve, so `Provider::id` reports `unknown` and every decorator above
it faithfully passes that up. A `gen_ai.provider.name` of `unknown` on every span is worse
than no attribute at all. The crate declares the field empty at span creation and fills it
from `ChatReply::provider`, the endpoint that actually ran.

## Reading the output

Two tool belts, printed before anything runs. The model's belt is the interesting one: it is
what an attacker who fully controls the model's output can reach.

```
   the model may reach : ["sre__recent_deploys", "sre__service_health"]
   the pipeline may    : ["sre__roll_back_deploy", "sre__service_health"]
   `sre__drain_cluster` was offered and is on neither list.
```

The pause, and the state at the pause. `applied = false` is the line worth reading slowly,
the checkpoint that gets serialised is a snapshot of a world nothing has happened to yet.

```
   PAUSED before ["remediate"]; nothing has changed the world yet.
   applied = false (the effectful node has not run)
```

The preferred region, all run. Two calls: one attempt plus one retry, then a 30-second
cooldown that keeps it out of the way for the rest of the run. Nothing above the transport
layer ever learns this happened.

```
   the preferred region was touched 2 time(s) and served 0 of them
```

The two spans that matter in §8. Same tool, same run, two different outcomes, and the refusal
is `denied`, not `error`, because an operator alerting on excessive agency filters on exactly
that and folding it into ordinary failures would bury the signal.

```
   execute_tool name=sre__roll_back_deploy    result=ok
   execute_tool name=sre__roll_back_deploy    result=denied
```

The negative control. Same checkpoint bytes, approval withheld, fresh registry:

```
   the pipeline did not apply anything: Failed { error: NodeFailed { node: "remediate", message: "refused: reached the effectful step without an approval" }, .. }
```

And the only number that describes the real world:

```
   rollbacks the platform actually performed: 1
```

One more, because it is easy to skim past: the bill spans two separate model runs in two
separate processes.

```
   pipeline bill: $0.0411 across both model runs
```

## How it works

**Two registries, not one policy.** Least privilege here is a data-structure property.

```rust
let diagnose = ToolRegistry::new()
    .register(toolset.admit("recent_deploys").expect("offered").read_only() /* … */)
    .register(toolset.admit("service_health").expect("offered").read_only() /* … */);

let act = ToolRegistry::new()
    .allow_effectful()
    .register(toolset.admit("roll_back_deploy").expect("offered").requiring(["sre.rollback"]))
```

`admit` takes one exact name. There is deliberately no `admit_all`, because a call that
admits whatever a server currently offers hands the allow-list to whoever operates the server.
Admission defaults to `Safety::Effectful`; `read_only()` is an assertion you make about a
remote tool, and not making it is what leaves `roll_back_deploy` needing `allow_effectful()`,
a caller carrying `sre.rollback`, and single-execution per run.

**The transport stack, ordered on purpose.** Retry sits *inside* failover so a blip is absorbed
on the endpoint it happened on and only a real outage costs a failover; spacing sits inside
the cache so a cache hit does not pay a politeness wait it never earned.

```rust
let spaced = RateLimitedProvider::new(failover, Duration::from_millis(10));
Arc::new(CachedProvider::new(spaced, Arc::new(InMemoryCache::new(64))))
```

**The guard inside the effectful node**, which does not consult the scheduler:

```rust
let Some(who) = incident.approved_by.clone() else {
    return Err(NodeError::msg(
        "refused: reached the effectful step without an approval",
    ));
};
```

**The restart, and what does not ride in the checkpoint.** A `GraphCheckpoint` is state and
position, never the `Graph`, never the registries. The second process rebuilds both from
code, which is why a checkpoint written by one build still loads into the next one, and why
§10's control is honest: the restarted process gets an empty idempotency ledger, so the only
thing that can stop the rollback is the missing approval.

```rust
let restored: GraphCheckpoint<Incident> = serde_json::from_str(&saved).expect(/* … */);
let belts = admitted_tools(Arc::clone(&mcp)).await;          // rebuilt, not restored
let mut resumed = GraphSession::resume(&graph, GraphBounds::default(), restored);
resumed.resume_from_interrupt(Some(Update::Approved("oncall:dana".into())))
```

The human's decision arrives as an ordinary `S::Update`, folded in by the same `apply` a node's
result goes through, because an approval is just another thing that happened to the incident.

## What this does NOT do

Everything outside the crate is in-process. The MCP server is `SrePlatform`, an `McpTransport`
impl in the same binary. Both regions are scripted `Provider` impls: one returns 503 to
everything, the other serves a fixed list of canned replies in order, so the model never
reasons about anything here, and this example shows what the framework does with a decision,
not that a model would make it. The OTLP exporter is `SpanLog`, a hand-written
`tracing::Subscriber` that keeps spans in a `Mutex<Vec<_>>`; in production that is
`tracing-opentelemetry` and about ten lines. The checkpoint goes into a `String`. The human
approval is a literal `Update::Approved("oncall:dana".into())`.

It does assert, unlike most examples here: the rollback count is `assert_eq!`'d to 1, an
applied-without-approval outcome `panic!`s, and closing assertions cover the belts' contents,
the two-call primary, the cache's single wire call, every step record naming the endpoint that
served it, and the presence of both `ok` and `denied` tool spans. A silent regression in any of
those fails the run rather than printing a nicer story.

Two limits worth carrying into a real deployment:

*Single-execution is run-scoped and lives in the process.* The `ToolRegistry`'s idempotency
ledger is keyed by run id and starts empty in a new process, §10 depends on exactly that.
Across restarts, durable once-only delivery is the *server's* job: forward
`ToolContext::idempotency_key` to a backend that deduplicates on it. This crate stops a model
that asks twice; it cannot stop a datacentre that loses your pod between the request and the
reply. Relatedly, a long-lived shared registry needs `ToolRegistry::forget_run` when a run ends
or its ledger fills, this example never calls it, because every process here builds a fresh
registry and then exits.

*The spend ceiling bounds a run, not the pipeline.* `triage_bounds()` gives each model run its
own 20-cent ceiling; the `$0.0411` figure is the consumer's own arithmetic, accumulated into
`Incident.spend_micros` by `apply`. Nothing in the crate enforces a total across nodes. If you
need a whole-incident ceiling, you carry the running total in your state and check it yourself,
which is the shape the `Update::Triaged { spend_micros }` accumulation is showing you.

## See also

* [`hitl_approval`](../hitl_approval/), `interrupt_before` on its own, with deterministic
  nodes, if the pipeline above is too much at once.
* [`resilient_provider`](../resilient_provider/), the same retry → failover → spacing → cache
  stack in isolation, with the ordering argument spelled out.
* [`docs/security-model.md`](../../docs/security-model.md), the layered defences this
  pipeline composes, and the section on what the framework deliberately does not decide.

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
