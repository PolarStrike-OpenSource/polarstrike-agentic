# `mcp_chatbot`

A support chatbot that answers from real MCP tools, over several turns, under a budget.

```sh
cargo run --features "mcp" --example mcp_chatbot
```

## What this is for

A customer support desk. The order lookup and the refund live on an MCP server the desk team
runs, not in your code. A customer asks three questions in a row, and on one of them money
moves. You need turn three to remember turn one, the refund to happen once, `delete_account`
to stay unreachable even though the same server offers it, and the bill for the *conversation*
to be bounded rather than the bill for each turn separately.

Offline: the MCP server and the model are both in-process, so there is no key and nothing to
install. Everything between them, the registry, the budget arithmetic, the recorder, is the
production path.

## What goes wrong without it

**The customer is refunded twice.** The third question is *"I still haven't seen the money,
refund it again"*, and the model does exactly that: it calls `issue_refund` on the same order
a second time. The registry's idempotency ledger is keyed on the run id, the tool name and the
canonical input (`src/tool/mod.rs:902-906`), and the slot is reserved *before* the tool
executes, so a duplicate is refused rather than both firing. The load-bearing detail is that
this example uses **one** `Caller` for all three turns; `main.rs:224-225` says why: *"the
idempotency ledger is keyed by it, which is what makes 'already refunded' hold ACROSS turns
rather than only within one."* A fresh `Caller` per turn gives that guarantee up.

**The conversation has no ceiling, only the turns do.** `Bounds::max_cost_micros` bounds one
run, and each turn here is its own `AgenticSession`. Nothing in the kernel knows the three
runs belong to one customer, so a 2c per-turn ceiling permits an arbitrarily expensive
conversation. That second level is the driver's job, and this example keeps it: turn spend is
summed into `spent_micros` and checked against `CONVERSATION_CEILING_MICROS`.

**A gateway quietly moves you onto a pricier model.** Cost accrues at the rate of the model
each reply *reports* serving it, not the model the configuration named, otherwise every
round after a switch is mispriced.

## Reading the output

The server offers three tools; two become reachable:

```
   admitted: ["desk__issue_refund", "desk__order_status"]  (delete_account was never admitted, so it cannot be called)
```

`dispatchable_names()` is the complete, enumerable answer to "what can this run do?", and
`delete_account` is not in it, not because it was blocked, but because it was never named.

The cost lines are where the model switch shows up:

```
            (turn 1, 2 round(s), this turn 0.04c, conversation 0.04c)
            (turn 2, 2 round(s), this turn 0.90c, conversation 0.94c)
```

Same number of rounds, same token counts (900/120 every reply, fixed by the script). The
twenty-fold jump is entirely the model: turn 1 was served by `desk-mini` at the table default,
turn 2 by `desk-pro`, priced 20× per prompt token and 25× per completion token. The runner
asked for `desk-mini` throughout, `ChatParams::new("desk-mini")` never changes, so a
configured-rate calculation would have reported turn 2 at 0.04c.

The audit trail names who decided each step, and shows the refund attempted twice:

```
   #1  [Invoke] Tool: desk__issue_refund           desk-gateway/desk-pro
   #2  [Finish] Finished                           desk-gateway/desk-pro
   #1  [Invoke] Tool: desk__issue_refund           desk-gateway/desk-pro
```

Sequence numbers restart at `#1` because each turn is a fresh session; the recorder is the
thing that spans them. Two `Invoke` steps for the same refund on the same order.

Then the line that settles it:

```
   refunds actually issued by the server: 1
```

That is `SupportDesk`'s own counter, incremented inside `tools/call`. The second dispatch was
refused by the registry before it reached the transport, so the model asking twice cost the
customer nothing.

## How it works

Admission is per-name, and the two admitted tools are configured differently on purpose:

```rust
let registry = Arc::new(ToolRegistry::new().allow_effectful()
    .register(toolset.admit("order_status").expect("offered")
        .read_only().with_timeout(Duration::from_secs(5)))
    .register(toolset.admit("issue_refund").expect("offered")
        .requiring(["billing.refund"])));
```

`order_status` is declared read-only, so it repeats freely. `issue_refund` keeps the admission
default, `Safety::Effectful`, therefore `Idempotency::Once`, and adds a permission on top.
`delete_account` is simply never mentioned.

Pricing is per-model, over a required default:

```rust
let pricing = PricingTable::flat(Pricing::per_million(150_000, 600_000))
    .with_model("desk-pro", Pricing::per_million(3_000_000, 15_000_000));

let bounds = Bounds::default()
    .with_max_model_rounds(6)
    .with_max_cost_micros(20_000) // 2 cents for the whole conversation
    .with_pricing_table(pricing);
```

The table's default is required by construction, so a model nobody priced bills at a
*declared* rate rather than silently at zero, failing open to free would disable the ceiling
exactly when a gateway serves something unexpected.

One caller, three turns:

```rust
let caller = Caller::new("chat-session-7").with_permissions(["billing.refund"]);
```

This single line is what makes turn three's refund a duplicate rather than a fresh effect, and
what satisfies `issue_refund`'s permission requirement at all three turns.

The driver owns the transcript. That is the whole of "memory" here:

```rust
let mut transcript: Vec<Message> = vec![Message::system("You are a support desk. …")];
// per turn:
transcript.push(Message::user(*question));
let report = window.compact(&mut transcript);
let mut session = AgenticSession::new(config, transcript.clone());
// …after the run:
transcript.push(Message::assistant(&output));
```

Each turn builds a new session from a clone of the transcript. The kernel does no IO and holds
no cross-turn state; continuity is a `Vec<Message>` the driver carries forward.

## What this does NOT do

- **Both halves are in-process.** `SupportDesk` implements `McpTransport` directly, and
  `ScriptedDesk` returns canned strings with fixed token counts (900/120 every round) so the
  budget arithmetic in the recorded output is reproducible. A real deployment swaps in
  `HttpTransport` and a real `Provider`; nothing between them changes.
- **Neither ceiling actually fires.** Per-turn spend peaks at 0.90c against a 2c
  `max_cost_micros`, and the conversation totals 1.84c against a 4c driver ceiling. Both
  branches are written and reachable, but this run does not exercise either,
  `cost_governance` is the example where a money ceiling really stops a run.
- **The `TranscriptWindow` never compacts here.** It is configured with a 1,400-character
  budget and `keep_recent(4)`, but the transcript stays under budget, so no
  `[window compacted …]` line appears in the output. What the window *would* preserve, the
  first two messages pinned, the newest four verbatim, the middle dropped whole rather than
  rewritten, is documented on `TranscriptWindow`, not demonstrated by this run.
  `chat_history` is the example that exercises it.
- **The third answer is scripted text, not a consequence.** *"That refund is already in
  progress, no second refund was issued"* is a canned reply, chosen to read plausibly. What
  is real is the server's counter staying at 1.
- **Idempotency is in-memory and scoped to the run id.** It does not survive a process
  restart, and `ToolRegistry::forget_run` re-opens a retired run's slots. For an effect that
  must never repeat across processes, forward `ToolContext::idempotency_key` to a backend that
  dedupes, see [this guide](../../docs/security/permissions-and-effects.md#let-your-payment-service-check-too).
- **Three things are asserted; the rest is printed.** The assertions cover the server issuing
  exactly one refund, `desk__delete_account` not being dispatchable, and spend having accrued
  at all. The per-turn costs, the model attribution column, the step ordering and the sequence
  numbering are printed, not asserted, the recorded output is what catches a change in those.

## See also

- `mcp_tools`, the admission gate on its own, including the hostile-description and
  forged-catalog-entry cases this server does not attempt.
- `cost_governance`, a money ceiling that actually fires, when a fallback moves the run onto
  a model a hundred times the price of the configured one.
- `chat_history`, the driver-held transcript with the `TranscriptWindow` actually compacting.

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
