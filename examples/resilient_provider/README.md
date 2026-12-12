# `resilient_provider`

Keeping a support desk answering while its preferred model region is down: one transport stack,
retry, failover, request spacing, response cache, hardened so a blip is invisible to the
run, an outage costs one failover, and re-opening the same ticket costs nothing.

```sh
cargo run --features "client" --example resilient_provider
```

## What this is for

You run a support desk against a hosted model. The region you prefer starts answering 503, the
network drops the occasional connection, the endpoint wants requests spaced out, and an hour
later the customer re-opens the same ticket. Those are four different problems, and this
example wires the four independent `Provider` decorators that handle them into one stack, then
runs the identical triage through it twice.

## What goes wrong without it

Two mistakes, both easy, both in the source comments.

**Stacking the decorators in the wrong order.** `RetryProvider` is attached to each endpoint
*inside* the chain, not once around it, so a transient reset is absorbed where it happened and
only an endpoint that is genuinely down costs a failover. `RateLimitedProvider` sits *inside*
`CachedProvider`, so a cache hit does not pay the politeness wait it never earned, the run
returns before the spacing gate is reached at all. The example does not run the alternative
orderings; this is the reasoning the code is built on, not a measurement.

**Charging a cache hit against a spend ceiling.** A cache hit carries the *original* call's
token counts. If those were added to the gated totals, a replay served entirely from cache
would exhaust a budget it never spent, the exact inverse of what a cache is for. The session
keeps them in `Usage::cached_tokens`, separate from `prompt_tokens` / `completion_tokens` /
`cost_micros`, which are the three figures the hard ceilings check
(`src/step.rs`, `src/session.rs::feed_model_reply`).

## Reading the output

Run 2 re-opens the same ticket under ceilings far too small to have paid for run 1:

```text
  spent tokens   : 0 prompt + 0 completion = 0   <- what the ceilings gate
  cached tokens  : 6440                              <- reported, never gated
  observed       : 6440   (spent + cached: the figure for capacity planning)
```

Zero against a 3,000-token ceiling; 6,440 tokens observed. The run finishes. Those are the two
numbers `Usage::total_tokens()` and `Usage::observed_tokens()` return, and the ceilings only
see the first.

The transport ledger is the evidence for everything else, and it is read off atomic counters
the two endpoint structs increment on entry:

```text
  primary-region     4 wire call(s), 0 served   HTTP 503 every time; its own retry budget went first, then failover moved on
  secondary-region   4 wire call(s), 3 served   1 transient reset(s) absorbed by retry, which the run never saw
  run 2 added 0 wire call(s) across both endpoints, and skipped the <N>ms spacing wait the cache sits in front of
```

Four calls to a region that served nothing is not a bug: `RetryProvider::new` defaults to three
retries, so the first round costs `1 + 3` attempts before the chain gives up on it. It is then
four and not eight because `FallbackProvider` puts a failed member in cooldown (30 s by default,
not overridden here) and de-prioritises it, the two remaining rounds skip it entirely. On the
standby endpoint, four calls and three replies is the blip: retry absorbed it, and the session
above never saw an error.

The line worth not skimming is the last one. Run 2 added **zero** wire calls, measured by
snapshotting both counters between the runs rather than asserted in prose.

Attribution is identical in both runs:

```text
  served by      : secondary-region/triage-pro
```

Run 2 was served entirely from cache, and still names the endpoint that originally answered,
`CachedProvider::chat` returns `hit.from_cache()`, which sets a flag and leaves
`ChatReply::provider` / `ChatReply::model` alone. Every decorator's `id()` likewise forwards to
`self.inner.id()`, so none of them can answer for the transport underneath.

## How it works

The stack, outermost first:

```text
CachedProvider          identical request → the stored reply, no wire call at all
  RateLimitedProvider   a minimum interval between call STARTS
    FallbackProvider    primary first; a failed endpoint goes into cooldown
      RetryProvider     ... one retry budget PER endpoint
        DownEndpoint        HTTP 503, every call (a region outage)
      RetryProvider
        ScriptedEndpoint    one transient reset, then it serves
```

A retry budget per chain member, not one around the chain:

```rust
let chain = FallbackProvider::new(vec![
    Arc::new(RetryProvider::new(DownEndpoint { .. }).with_base_delay(Duration::from_millis(1)))
        as Arc<dyn Provider>,
    Arc::new(RetryProvider::new(ScriptedEndpoint { .. }).with_base_delay(Duration::from_millis(1)))
        as Arc<dyn Provider>,
]);
```

Spacing inside the cache, and a namespaced key space:

```rust
let cache: Arc<dyn ResponseCache> = Arc::new(InMemoryCache::new(64));
let stack = CachedProvider::new(RateLimitedProvider::new(chain, SPACING), cache)
    .with_namespace("realm-42");
```

The reply names the endpoint, not the wrapper closest to the caller:

```rust
Ok(ChatReply::new(content)
    .with_usage(prompt_tokens, completion_tokens)
    .served_by(SECONDARY, MODEL))
```

Only the budget envelope differs between the two calls, same instructions, same ticket, same
tools:

```rust
let tight = Bounds::default()
    .with_pricing(rate)
    .with_max_total_tokens(TIGHT_TOKENS)   // 3_000
    .with_max_cost_micros(TIGHT_MICROS);   // 5_000
```

And the counterfactual is computed from the script rather than quoted at you: summing the first
two scripted rounds gives 3,700 tokens, which is what a replay would reach by the end of its
second round if `observed_tokens()` were gated instead of `total_tokens()`, past the 3,000
ceiling, before it could answer.

## What this does NOT do

**It asserts nothing.** The file contains no `assert!`, `assert_eq!` or `panic!`, and its
closing line prints the word "proven" about a ledger it only printed. This example demonstrates
its findings; it does not assert them, so it will not fail if the behaviour changes silently,
the recorded output is what catches that.

Both endpoints are in-process structs. `DownEndpoint` returns `ProviderError::Status { status:
503 }` directly and `ScriptedEndpoint` pops a canned outcome off a `Vec`. There is no socket, no
TLS, no real latency, and the retry base delays are set to 1 ms (the `RetryProvider` default is
500 ms). Wall-clock figures here measure the example, not a network.

The cache is `InMemoryCache`, 64 entries, FIFO eviction, and it dies with the process. Sharing a
cache across instances means writing your own `ResponseCache`.

Run 2 is a full cache hit only because the transcript is byte-identical, which is why the tool
belt is deliberately read-only and deterministic. A real desk whose tool results carry a
timestamp or a row count that moves would produce a different transcript on the second round and
miss from there on.

The cache key is namespace + model + temperature + max\_tokens + the serialised transcript
(`cache_key` in `src/provider/cache.rs`). It does **not** include the `Caller`, the two runs
here use different run ids (`resilient-run-1`, `resilient-run-2`) and share entries anyway. One
namespace is used; nothing here exercises a second realm, so this shows the call site, not
cross-realm isolation.

The session's own step records go to `DiscardRecorder`. Nothing you see is the framework's audit
trail, the ledger is hand-rolled `AtomicU32` counters on the two endpoint structs.

## See also

- [`cost_governance`](../cost_governance), the same spend ceilings under the harder case, where
  a fallback moves the run onto a model priced far above the one the configuration named.
- [Survive outages](../../docs/models/resilience.md) and
  [Save money with caching](../../docs/models/caching.md), the same wrappers in prose and the order to
  combine them in.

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
