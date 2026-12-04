# Tools

A tool is a **capability grant**. The registry treats it like one: four gates stand between
a model's request and a side effect, and each is enforced in code rather than left to a
consumer's convention, because a rule that lives only in a document is a rule that holds
until someone is in a hurry.

## Public items

| Item | Module | What it is |
|---|---|---|
| `Tool` | `tool` | The contract: `name`, `catalog_line`, `safety`, `required_permissions`, `idempotency`, `timeout`, `parameters`, `invoke` |
| `Safety` | `tool` | `ReadOnly` (default) or `Effectful` |
| `Idempotency` | `tool` | `Repeatable` or `Once`, whether an exact repeat may run again |
| `Caller` | `tool` | Who a run acts for: run id, realm, principal, permissions |
| `ToolContext<'_>` | `tool` | What `invoke` receives beside the input, the caller's authority plus this invocation's identity |
| `Invocation` | `tool` | An owned snapshot of a `ToolContext` (`to_invocation`), for a handler that cannot hold the borrow |
| `ToolError` | `tool` | An invocation failure *or* a registry refusal, fed back to the model as evidence |
| `ToolRegistry` | `tool` | Allow-list, catalog rendering, native specs, guarded dispatch |
| `ToolRegistry::register` | `tool` | Add a tool under its own name |
| `ToolRegistry::allow_effectful` | `tool` | The deliberate, visible opt-in for effectful dispatch |
| `ToolRegistry::permits_effects` | `tool` | Whether dispatching from here can cause an effect, what a `DelegateTool` reports as its own `Safety` |
| `ToolRegistry::with_fallback` | `tool` | A fallback **plus the exact set of unregistered names it may serve** |
| `ToolRegistry::dispatchable_names` | `tool` | Every name this registry will run, the list to hand `JsonProtocol::with_tool_names` |
| `ToolRegistry::catalog` | `tool` | The system-prompt catalog block (one line per tool) |
| `ToolRegistry::native_specs` | `tool` | OpenAI-style function specs for native tool-calling |
| `ToolRegistry::dispatch` | `tool` | The four gates, then execution under the tool's timeout |
| `TypedTool<I>` | `tool::typed` | Input deserializes into your struct before the handler runs |
| `TypedTool::derived` | `tool::typed` (`schema` feature) | Input schema derived from the type via schemars |
| `TypedTool::from_handler` | `tool::typed` | No schema at all, the permissive default, and the tool is still yours to configure |
| `DelegateTool<P>` | `tool::delegate` | A whole child session behind the tool contract |
| `RecallTool` | `memory` | A `MemoryStore` behind the tool contract |
| `RetrievalTool<R>` | `retriever` | A `Retriever` behind the tool contract |

### The one-call shortcut is read-only

`AgenticBuilder::typed_tool(name, catalog, handler)` registers a typed tool in one call, with
no schema literal to write. Being one call is what makes it convenient and what makes it
unconfigurable: the tool it builds is `Safety::ReadOnly`, so `Idempotency::Repeatable` applies,
and **neither the effect opt-in nor the at-most-once ledger has anything to act on**. A handler
that moves money registered that way is refused by nothing, and `allow_effectful()` does not
change it, the tool never declared an effect to permit, so a model that asks twice gets two.

For anything effectful, or anything wanting its own timeout, use the same no-schema
constructor and keep the tool in hand:

```rust,ignore
let tool = TypedTool::from_handler("issue_refund", "issue_refund {..}", handler).effectful();
let registry = ToolRegistry::new().allow_effectful().register(tool);
```

Skipping the schema should not cost you the declaration.

## The four gates

Dispatch is one call and four checks, in a fixed order. Note which argument comes from
where, the whole model rests on that split:

```rust,ignore
let evidence = registry
    .dispatch(
        "isolate_host",   // a name, dispatchable only if the consumer allow-listed it
        &input,           // MODEL-supplied, therefore untrusted
        &caller,          // CONSUMER-supplied authority, therefore trusted
    )
    .await;
```

### 1. The allow-list is closed

Only a registered name, or a name explicitly declared in a `with_fallback` scope,
dispatches. There is no path by which a name the consumer never wrote reaches execution,
and `dispatchable_names()` is the complete, enumerable answer to "what can this run do?".

The gate exists because *two* layers used to be able to mint a name the consumer never
approved: the protocol parser turned any unknown verb into a tool call, and a fallback
served every unregistered name. Both are now scoped to declared lists, and
`JsonProtocol::with_tool_names(registry.dispatchable_names())` is what keeps the parser
from ever being more permissive than the registry. `AgenticBuilder` wires those together
for you.

An unknown name is not a crash, the error *names the allow-list*, so a model that
hallucinated a tool can self-correct on the next round without the framework leaking
anything beyond the names it was already told about.

### 2. Effects are opted into

`Safety::Effectful` tools are denied unless the registry declares `.allow_effectful()`.
The default posture of a registry is therefore read-only, and turning the key is one
visible line in one place rather than a property scattered across tool definitions.

Declare safety honestly: the registry cannot inspect your closure. This is the one gate
that rests on the tool author, which is why it is worth reviewing tools like the
capabilities they are.

**One tool does not rest on its author.** A `DelegateTool` is a tool whose body is an entire
other agent, and the registry that agent dispatches from *is* inspectable, so the delegate
declares `Effectful` exactly when its specialist's registry `permits_effects()`, and a parent
must call `allow_effectful()` before it will dispatch one. That acknowledgement grants nothing:
the child's tool names stay off the parent's surface and the child's own registry still decides
which effect runs. It is the parent saying **this agent can cause effects**, which was already
true, and used to be unsayable.

### 3. Authority is carried, not assumed

Every dispatch takes a `Caller`: the run id, the realm, the principal, and the permissions
they hold. A tool declares `required_permissions()`, and the registry refuses the call when
the caller lacks any of them, naming exactly the shortfall, and nothing the caller *does*
hold.

This is the direct mitigation for excessive agency. Before it, a tool received only
model-controlled JSON, so "this tool must never run with more authority than the human who
triggered the run" was a code-review note. Now it is a checked property: the `Caller` is
built by the consumer from the *human or service that started the run*, never from
anything the model produced, and travels into every invocation.

Two consequences worth internalizing:

- **Read tenancy from the context, never from the input.** `context.realm()` came from
  your code; `input["realm"]` came from a model that can write any string it likes.
- **The context is borrowed for the call.** A tool cannot stash a `ToolContext` and act
  later under authority that has since been revoked. `to_invocation()` gives an owned
  snapshot for handlers that need one (boxed futures, notably `TypedTool`), and it confers
  nothing extra, a snapshot used later is stale authority, which is exactly why the
  borrowed form is the default.

### 4. Repeats are governed

A tool declares an `Idempotency`. An effectful tool defaults to `Idempotency::Once`, so the
registry refuses an exact repeat of the same `(run, tool, input)` instead of executing a
side effect twice because the model asked twice, and the refused call genuinely does not
run, rather than running and being reported as a duplicate.

The default direction is deliberate: a tool whose author never thought about retries gets
the behavior that cannot double-charge, double-fire, or double-delete. Opt back to
`Repeatable` explicitly when the effect genuinely is.

The comparison is canonical, so re-ordering an object's keys does not launder a repeat past
the check, and it is **run-scoped**, a different `Caller::new(run_id)` may legitimately
perform the same action again. Alongside it, every invocation carries
`context.idempotency_key()`: a short, stable key for this exact `(run, tool, input)` that you
forward to a backend that dedupes (an `Idempotency-Key` header, a unique column), so a
retry at *any* layer collapses instead of double-executing.

Know what that key is. It is a 128-bit **non-cryptographic** digest, and what it digests is an
input the model chose. That is right for the job it is named for, an accidental retry repeats
the *identical* input, so any deterministic function collapses it, and it is not a defence
against someone steering that input, which in this crate is untrusted by construction. Two
calls sharing a key means the backend answers the second from the first's result: an operation
**suppressed**, not duplicated. The gate above never compares it, that comparison uses the
full identity, so this crate's own at-most-once is unaffected either way.

Where the backend will take the length, forward `context.idempotency_fingerprint()` instead:
it is the `(run, tool, canonical input)` identity itself, so it cannot collide.

**By default that ledger lives in the `ToolRegistry`, so the guarantee lasts as long as the
registry does.** A run that checkpointed and resumed against a fresh registry, a new
process, after a crash, finds its slots open again, and a crash is the likeliest way to get
there, because the effect lands before the record of it does. Attach an `IdempotencyStore`
when a run can outlive the process holding its ledger:

```rust,ignore
let registry = ToolRegistry::new()
    .allow_effectful()
    .register(QuarantineHost)
    .with_idempotency_store(Arc::new(PostgresLedger::new(pool)));
```

The store **replaces** the in-memory map rather than layering over it, two ledgers answering
one question is two places for the answer to differ, and its `reserve` must be atomic
against a concurrent identical call. A store that cannot be reached returns
`Reservation::Unavailable` and the call is **refused**: an at-most-once gate that fails open
is not a gate, and an outage is exactly when retries pile up. The fingerprint it receives
carries the tool's input, so hash it before persisting unless the arguments are something you
would keep anyway.

Nothing retires a run automatically, the registry cannot tell a finished run from a paused
one, and evicting a live one would re-open the double-execution the ledger exists to stop. A
long-lived service **must** call `forget_run` when a run genuinely ends, or the in-memory
ledger fills and every new run's first effectful call is refused. Export `tracked_runs()`
against `tracked_run_cap()` and alarm well below it: the ceiling fails closed, but its first
symptom is refused effects, thousands of runs after the code that forgot to retire them
shipped.

## Refusals are values, not crashes

Every gate returns a `ToolError`, and the loop feeds it to the model as `{"error": …}`
evidence. A denied call is a recoverable turn, the model sees *why* (the allow-list, the
missing permission, the disallowed repeat) and can choose differently, while the run
continues with reduced evidence rather than dying. The same is true of a tool's own
failure and of a timeout: every invocation runs under the tool's `timeout()` (default 30 s;
delegates default to 300 s, because a child session is a whole loop).

**Including a panic**, which used to be the one exception. A tool is third-party code and the
*model* chooses its arguments, so an argument that reaches an `unwrap` is a denial of service
delivered by prompt injection, and it took down whatever task was driving the run. The unwind
is caught and becomes `ToolDenial::Panicked`: evidence like any other failure, named apart from
`Failed` because it means something different to whoever is on call (a bug in the tool, not a
condition the tool anticipated), and treated like a timeout for idempotency, the effect is
unknowable, so an `Idempotency::Once` slot stays burned rather than being handed back.

The payload is scrubbed and bounded before it reaches the model, because a panic message is
assembled from whatever the tool was holding and is not length-limited. The process's panic
hook still fires, so the backtrace still reaches your logs: catching the unwind keeps the run
alive, it does not hide the bug. A host built with `panic = "abort"` still aborts. That is the
host's decision, and there is nothing to catch.

Results are then bounded before entering the prompt (`tool_result_cap_bytes`, with an
explicit truncation marker, never silently clipped JSON) and always fenced as untrusted.

## Writing a tool

```rust,ignore
use polarstrike_agentic::tool::{Safety, Tool, ToolContext, ToolError};
use serde_json::{Value, json};

struct IsolateHost;

#[polarstrike_agentic::tool::tool_async_trait]
impl Tool for IsolateHost {
    fn name(&self) -> &str { "isolate_host" }

    fn catalog_line(&self) -> String {
        "isolate_host {\"host\": \"<name>\"} → the host's new network state".into()
    }

    fn safety(&self) -> Safety { Safety::Effectful }                    // gate 2
    fn required_permissions(&self) -> Vec<&str> { vec!["nodes:execute"] } // gate 3
    // gate 4: Effectful implies `Idempotency::Once`, nothing to declare.

    async fn invoke(&self, input: &Value, context: &ToolContext<'_>) -> Result<Value, ToolError> {
        // `input` is UNTRUSTED: validate it, and fail with something the model can act on.
        let host = input
            .get("host")
            .and_then(Value::as_str)
            .ok_or_else(|| ToolError::msg("`host` is required and must be a string"))?;
        // `context` is TRUSTED: it came from the consumer, not the model.
        let realm = context
            .realm()
            .ok_or_else(|| ToolError::msg("this run is not realm-scoped"))?;
        Ok(json!({
            "host": host,
            "realm": realm,
            "state": "isolated",
            "request_id": context.idempotency_key(),   // forward it to the backend
        }))
    }
}
```

And the registry it dispatches through:

```rust,ignore
let registry = ToolRegistry::new()
    .allow_effectful()                       // gate 2, in one visible place
    .register(IsolateHost);

let caller = Caller::new("investigation-8f21")   // the run id scopes idempotency
    .with_realm("acme")
    .with_principal("user:dana")
    .with_permissions(["alerts:read", "nodes:execute"]);

let evidence = registry
    .dispatch("isolate_host", &json!({ "host": "pst-dc" }), &caller)
    .await;
```

Driving a run through `Runner` or `AgenticBuilder`, you pass the caller once, in the
`RunContext`, and the driver carries it into every dispatch.

## Typed tools

```rust,ignore
#[derive(Deserialize, JsonSchema)]           // JsonSchema only needed for `derived`
struct LookupInput { rule_id: String }

let tool = TypedTool::derived(               // or ::new with an explicit schema Value
    "rule_history",
    "rule_history {\"rule_id\": \"<id>\"} → how this rule was dispositioned",
    |input: LookupInput, invocation| async move {
        Ok(json!({ "rule": input.rule_id, "realm": invocation.realm() }))
    },
)
.requiring(["alerts:read"]);                 // gate 3, declared on the builder
```

The handler always receives the `Invocation` alongside the typed input. There is no
second constructor for "the version that needs authority", because a tool that reads
tenancy out of `I` is reading it from the model. `effectful()`, `with_idempotency(..)` and
`with_timeout(..)` declare the remaining gates.

Malformed input becomes an actionable model-facing error
(``invalid input for `rule_history`: missing field `rule_id` ``), and the schema serves
native tool-calling transports through `Tool::parameters`.

## The fallback scope

`with_fallback(tool, names)` routes a **declared set** of unregistered names to one tool,
with the invoked name injected as `input.tool`:

```rust,ignore
let registry = ToolRegistry::new()
    .allow_effectful()
    .register(RunTool)
    .with_fallback(RunTool, ["nmap", "httpx", "nuclei"]);   // and nothing else

assert_eq!(registry.dispatchable_names(), vec!["httpx", "nmap", "nuclei", "run_tool"]);
```

It exists for a measured failure: weak local models routinely invoke an installed tool by
its bare name (`{"action":"nmap", …}`) instead of wrapping it in a generic run-tool, and a
flat "unknown tool" rejection turns a real engagement into a dead spin. The names list is
what keeps the leniency honest, an earlier design took no names and served *any*
unregistered name, which meant the allow-list existed but admitted everything. Pass the
inventory you actually intend to expose; anything outside it is refused like any other
unknown name, and the fallback is still subject to the other three gates.

## Delegation (multi-session)

`DelegateTool` is deliberately *not* a new orchestration concept, a subordinate is a tool
whose `invoke` builds and drives a **child `AgenticSession`** through its own `Runner`,
with its own provider (a cheaper model, a local endpoint), its own registry (a narrower
belt), and its own `Bounds`. The child's outcome is summarized by your closure into the
evidence handed to the parent; an exhausted child is honest evidence (`{"stopped": …}`),
never a fabricated answer.

The child runs under the **parent's** `Caller`, taken from the invocation context and never
re-declared: delegation is a fan-out of one grant, not a fresh one, so a subordinate can
never hold authority the parent did not. `with_recorder` persists the child's own step
records, so the nested reasoning is auditable rather than only its summary.

Everything that makes one session safe applies transitively, and delegation depth is
bounded by construction, a child's registry only contains what you registered in it.
Hierarchies compose: a delegate's registry may itself contain delegates.
