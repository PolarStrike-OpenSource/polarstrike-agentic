<!-- description: Give a run tools that change things, limited by the permissions of the person behind it and protected from running twice. -->
<!-- tags: polarstrike-agentic, Tools, Security -->

# Control what a tool may do

Looking up an order is harmless. Refunding one is not. Four checks stand between a model's request and your function, and they run in this order every time.

| Check | The call is refused when |
| --- | --- |
| The tool is known | No tool with that name is registered |
| Effects are allowed | The tool changes something and the registry does not allow effects |
| The caller is allowed | The caller lacks a permission the tool asks for |
| It has not run already | A tool with an effect was called with the same input in this run |

A refusal is sent to the model as an error it can read. It never ends the run, and the tool does not run.

Your code decides the last three, and the model only ever supplies the name and the input.

## Give a run a tool with an effect

**src/main.rs**

```rust
use polarstrike_agentic::prelude::*;
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
struct RefundInput {
    order_id: String,
}

#[tokio::main]
async fn main() {
    let refund = TypedTool::new(
        "refund_order",
        "refund_order {\"order_id\": \"<id>\"} refunds the order in full",
        json!({
            "type": "object",
            "properties": { "order_id": { "type": "string" } },
            "required": ["order_id"]
        }),
        |input: RefundInput, invocation| async move {
            // Send the key along, so your payment service can spot a repeat too.
            let key = invocation.idempotency_key;
            Ok(json!({ "refunded": input.order_id, "sent_key": !key.is_empty() }))
        },
    )
    .effectful()
    .requiring(["orders:refund"]);

    let registry = ToolRegistry::new().allow_effectful().register(refund);
    let input = json!({ "order_id": "A-1003" });

    let clerk = Caller::new("ticket-7").with_permissions(["orders:read"]);
    let lead = Caller::new("ticket-7")
        .with_realm("acme")
        .with_principal("user:dana")
        .with_permissions(["orders:read", "orders:refund"]);

    // `dispatch` is what the runner calls for you. Here it shows the checks on their own.
    for (who, caller) in [("clerk", &clerk), ("lead", &lead), ("lead again", &lead)] {
        match registry.dispatch("refund_order", &input, caller).await {
            Ok(result) => println!("{who}: {result}"),
            Err(refusal) => println!("{who}: refused, {:?}", refusal.kind()),
        }
    }
}
```

**Output**

```text
clerk: refused, MissingPermissions(["orders:refund"])
lead: {"refunded":"A-1003","sent_key":true}
lead again: refused, NotRepeatable
```

In an application you pass `registry` to the builder with `.registry(registry)` and the caller through `RunContext`. The checks are the same.

## Say what the tool does

| On the tool | What it means |
| --- | --- |
| `.effectful()` | It changes something. Without this the tool is treated as read-only, and the second and fourth checks have nothing to act on. |
| `.requiring(["..."])` | The permissions a caller must hold. The names are yours. |
| `.with_idempotency(Idempotency::Repeatable)` | The same call may run again, for a tool with an effect that is safe to repeat |

> [!WARNING]
> Declare effects honestly. The framework cannot look inside your function. The one-line `.typed_tool(...)` on the builder always creates a read-only tool, so never use it for something that changes data.

## Build the caller from the request

Create the `Caller` from the person or service that started the run, using the identity you already verified. Never build it from anything the model wrote.

```rust,ignore
let caller = Caller::new(format!("ticket-{}", ticket.id))
    .with_realm(&login.workspace)
    .with_principal(format!("user:{}", login.user))
    .with_permissions(login.permissions.iter().cloned());
```

Choose a run id that is different for every run and the same when that run is resumed. Repeats are tracked by it.

## What counts as a repeat

Two calls are the same when the run, the tool and the input match. The order of the fields in the input does not matter. A different run may do the same thing again.

The place for a call is reserved before your function runs. Two identical calls at the same moment therefore cannot both run. What happens next depends on how the first one ends:

| The call ended with | The same call again |
| --- | --- |
| A result | Refused |
| `ToolError::invalid_input` | Allowed, because nothing happened |
| An error marked `.retryable()` | Allowed, because you said that nothing happened |
| Any other error, a timeout or a panic | Refused, because the refund may have gone through |

## Let your payment service check too

`invocation.idempotency_key` is a short key for exactly this call. Send it to the service that performs the action, for example as an `Idempotency-Key` header. If a request is repeated anywhere on the way, the service can recognize it.

The key is a short checksum, made to catch accidents. Someone who controls the input could in theory find two inputs with the same key, and the second action would then be dropped. If that matters, write the tool as a [`Tool`](../tools/tools.md#write-a-tool-with-state) and send `context.idempotency_fingerprint()` instead. It is longer and cannot collide.

## Tell a refusal from a failure

Your records and alerts should treat these differently. `ToolError::is_denial()` tells you which one you have.

| `kind()` | Meaning | Refusal |
| --- | --- | --- |
| `UnknownTool` | The name is not registered | Yes |
| `EffectfulNotAllowed` | The registry does not allow effects | Yes |
| `MissingPermissions` | The caller lacks the listed permissions | Yes |
| `NotRepeatable` | The same call already ran | Yes |
| `LedgerFull` | Too many runs or calls are being tracked | Yes |
| `InvalidInput` | The model sent input your tool cannot read | No |
| `TimedOut` | The tool took longer than its limit | No |
| `Failed` | Your tool returned an error | No |
| `Panicked` | Your tool has a bug. The run goes on. | No |

Many refusals in a short time mean a model keeps asking for things it may not have. That is worth an alert.

## Survive a restart

By default the registry keeps track in memory. If your process stops after the refund but before the run ends, a new process would not know. Attach a store that every process shares:

**A store in your database**

```rust,ignore
use polarstrike_agentic::tool::tool_async_trait;

struct EffectStore {
    db: Database, // your own pool
}

#[tool_async_trait]
impl IdempotencyStore for EffectStore {
    async fn reserve(&self, run_id: &str, fingerprint: &str) -> Reservation {
        // One INSERT with a unique key on both columns. Never a read followed by a write.
        match self.db.insert_once(run_id, fingerprint).await {
            Ok(true) => Reservation::Fresh,
            Ok(false) => Reservation::Duplicate,
            Err(error) => Reservation::Unavailable {
                reason: error.to_string(),
            },
        }
    }

    async fn release(&self, run_id: &str, fingerprint: &str) {
        self.db.delete(run_id, fingerprint).await;
    }
}

let registry = ToolRegistry::new()
    .allow_effectful()
    .register(refund)
    .with_idempotency_store(Arc::new(EffectStore { db }));
```

If the store cannot answer, the call is refused. An outage is when repeats are most likely, so guessing would be the wrong default. The fingerprint contains the tool's input: hash it first if the input is something you should not keep.

For an effect that must never happen twice, also send `invocation.idempotency_key` to the service that performs it.

## Retire runs in a long-lived service

A registry that lives for days remembers the runs it has seen, up to a cap you can change with `with_tracked_run_cap`. When a run is really over, tell it:

```rust,ignore
registry.forget_run("ticket-7");
println!("still tracking {} runs", registry.tracked_runs());
```

If you never do, the registry eventually refuses the first effect of every new run. Watch `tracked_runs()` and alert well before the cap.

## Next steps

* [Ask a person before an action](../tools/approvals.md)
* [Keep a record of every step](../operate/records.md)
* [Security model](security-model.md)
