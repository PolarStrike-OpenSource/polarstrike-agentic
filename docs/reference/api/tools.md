<!-- description: The tool trait, the registry, and who a run acts for. -->
<!-- tags: polarstrike-agentic, API -->

# Tools

`polarstrike_agentic::tool`

Tools, and the registry that decides whether a tool may run.

Four checks stand between the request of a model and your code:

1. The name has to be registered, or declared with [`ToolRegistry::with_fallback`](#with_fallback).
2. A tool that changes something runs only if the registry allows it with [`ToolRegistry::allow_effectful`](#allow_effectful).
3. The [`Caller`](#caller) needs the permissions that the tool asks for.
4. An effect that must happen once is refused the second time within a run.

A refusal is not a crash. The model reads it and can go on.

| Name | What it is for |
| --- | --- |
| [`Tool`](#tool) | Something a model may ask your code to do |
| [`ToolRegistry`](#toolregistry) | The list of tools a run may use |
| [`Caller`](#caller) | Who a run acts for and what that person or service may do |
| [`Safety`](#safety-1) | Whether a tool only reads or also changes something |
| [`Idempotency`](#idempotency-1) | Whether the same call may run twice in one run |
| [`ToolDenial`](#tooldenial) | Why a call did not work, in a form your code can check |
| [`UsageSink`](#usagesink) | Collects what a tool spends on a model |
| [`ToolContext`](#toolcontext) | What a tool receives next to its input: who the run acts for, and which call this is |
| [`Invocation`](#invocation) | A [`ToolContext`](#toolcontext) that owns its values |
| [`Reservation`](#reservation) | The answer of an [`IdempotencyStore`](#idempotencystore) to the question whether a call may run |
| [`IdempotencyStore`](#idempotencystore) | Remembers which effects have happened, in a place that survives a restart |
| [`ToolError`](#toolerror) | Why a tool call failed or was refused |

## Tool

Something a model may ask your code to do.

Implement it for tools that hold a connection or need full control. For a function with a typed input, [`TypedTool`](typed-tools-and-delegates.md#typedtool) is shorter.

### name

```rust,ignore
fn name(&self) -> &str
```

Returns the name the model uses to call the tool.

You have to write it yourself.

### catalog_line

```rust,ignore
fn catalog_line(&self) -> String
```

Returns the line that describes the tool in the system prompt: the fields of the input and what comes back.

The model chooses its tools by this text, so it is worth some care.

You have to write it yourself.

### safety

```rust,ignore
fn safety(&self) -> Safety
```

Returns whether the tool changes something. The default is [`Safety::ReadOnly`](#safety-1).

The framework cannot look into your code. If the tool sends, writes or deletes anything, return [`Safety::Effectful`](#safety-1).

It has a default, so you can leave it out.

### required_permissions

```rust,ignore
fn required_permissions(&self) -> Vec<&str>
```

Returns the permissions the caller needs. The default is none.

They are checked before the tool runs. If one is missing, the model reads which one.

It has a default, so you can leave it out.

### idempotency

```rust,ignore
fn idempotency(&self) -> Idempotency
```

Returns whether the same call may run twice in a run. By default it may if the tool only reads, and may not if it changes something.

It has a default, so you can leave it out.

### timeout

```rust,ignore
fn timeout(&self) -> Duration
```

Returns how long a call may take. The default is 30 seconds.

It has a default, so you can leave it out.

### parameters

```rust,ignore
fn parameters(&self) -> Value
```

Returns the JSON Schema of the input. Only native function calling uses it. The default accepts any object.

It has a default, so you can leave it out.

### invoke

```rust,ignore
async fn invoke(&self, input: &Value, context: &ToolContext<'_>) -> Result<Value, ToolError>
```

Does the work.

`input` was written by a model, so check it. `context` comes from your code, so read the customer and the permissions from there.

**Errors.** Return a [`ToolError`](#toolerror) that says what went wrong and what the model can do about it. The run goes on.

You have to write it yourself.

## ToolRegistry

The list of tools a run may use. Nothing outside this list can run.

### new

```rust,ignore
pub fn new() -> ToolRegistry
```

Creates an empty list. Tools that change something are refused.

### allow_effectful

```rust,ignore
pub fn allow_effectful(self) -> ToolRegistry
```

Allows tools that change something.

### permits_effects

```rust,ignore
pub fn permits_effects(&self) -> bool
```

Returns `true` if a call through this registry can change something. That needs both: effects are allowed, and at least one tool has them.

### with_idempotency_ledger_cap

```rust,ignore
pub fn with_idempotency_ledger_cap(self, per_run_cap: usize) -> ToolRegistry
```

Limits how many calls are remembered per run. The default is 4,096, the minimum 1.

When the limit is reached, further calls with effects are refused. Old entries are never dropped, because a call could then run twice. This applies to the list in memory, not to your own store.

### with_idempotency_store

```rust,ignore
pub fn with_idempotency_store(self, store: Arc<dyn IdempotencyStore>) -> ToolRegistry
```

Remembers calls in your own store, so that a restart does not repeat an effect. It replaces the list in memory and its limits.

### with_tracked_run_cap

```rust,ignore
pub fn with_tracked_run_cap(self, max_runs: usize) -> ToolRegistry
```

Limits how many runs are remembered at the same time. The default is 4,096, the minimum 1.

Each entry contains the input of its call. If your tools receive large inputs, set a lower limit.

### forget_run

```rust,ignore
pub fn forget_run(&self, run_id: &str)
```

Forgets the calls of a run that has ended.

If you keep one registry for the whole life of a service, call this after each run. Otherwise the list fills up, and then calls with effects are refused in every new run. Do not call it for a run that is only paused.

### tracked_runs

```rust,ignore
pub fn tracked_runs(&self) -> usize
```

Returns how many runs are remembered.

Show it in your monitoring. If it only ever grows, a call of [`forget_run`](#forget_run) is missing.

### tracked_run_cap

```rust,ignore
pub const fn tracked_run_cap(&self) -> usize
```

Returns how many runs can be remembered, to compare with [`tracked_runs`](#tracked_runs).

### register

```rust,ignore
pub fn register(self, tool: impl Tool + 'static) -> ToolRegistry
```

Adds a tool. A tool with the same name is replaced.

### with_fallback

```rust,ignore
pub fn with_fallback<I, S>(self, tool: impl Tool + 'static, names: I) -> ToolRegistry
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
```

Sends calls for the names you list to one tool. The name the model used is in the field `tool` of the input.

Use it when a model keeps asking for `nmap` or `curl` although you have one tool that runs commands. List only the names you really offer. All others are still refused.

```rust,ignore
use polarstrike_agentic::tool::{Safety, Tool, ToolContext, ToolError, ToolRegistry};
use serde_json::{Value, json};

struct RunTool;

#[polarstrike_agentic::tool::tool_async_trait]
impl Tool for RunTool {
    fn name(&self) -> &str {
        "run_tool"
    }
    fn catalog_line(&self) -> String {
        "run_tool {\"tool\":\"<name>\"}: the output of the tool".into()
    }
    fn safety(&self) -> Safety {
        Safety::Effectful
    }
    async fn invoke(
        &self,
        input: &Value,
        _context: &ToolContext<'_>,
    ) -> Result<Value, ToolError> {
        Ok(json!({ "ran": input.get("tool").cloned().unwrap_or(Value::Null) }))
    }
}

let registry = ToolRegistry::new()
    .allow_effectful()
    .register(RunTool)
    // Only these names go to run_tool. `rm` does not.
    .with_fallback(RunTool, ["nmap", "httpx", "nuclei"]);

assert_eq!(registry.fallback_names(), vec!["httpx", "nmap", "nuclei"]);
assert_eq!(
    registry.dispatchable_names(),
    vec!["httpx", "nmap", "nuclei", "run_tool"]
);
```

### names

```rust,ignore
pub fn names(&self) -> Vec<&str>
```

Returns the names of the registered tools in alphabetical order.

### fallback_names

```rust,ignore
pub fn fallback_names(&self) -> Vec<&str>
```

Returns the names you listed for the fallback in alphabetical order.

### dispatchable_names

```rust,ignore
pub fn dispatchable_names(&self) -> Vec<&str>
```

Returns every name that can run: the registered tools and the names of the fallback.

Give this list to [`JsonProtocol::with_tool_names`](protocol-and-conclusions.md#with_tool_names). [`AgenticBuilder`](build-and-ask.md#agenticbuilder) does it for you.

### native_specs

```rust,ignore
pub fn native_specs(&self) -> Vec<Value>
```

Returns the registered tools in the form that function calling needs.

The model also needs a way to conclude, so use [`native_toolset`](build-and-ask.md#native_toolset), which adds it.

### catalog

```rust,ignore
pub fn catalog(&self) -> String
```

Returns the description of all tools for the system prompt, one line each.

### dispatch

```rust,ignore
pub async fn dispatch(
    &self,
    name: &str,
    input: &Value,
    caller: &Caller,
) -> Result<Value, ToolError>
```

Checks a call and runs the tool. A [`Runner`](runner-and-outcomes.md#runner) does this for you.

**Errors.** Returns a [`ToolError`](#toolerror) if one of the checks refuses the call, if the tool takes too long, or if it fails. Give it to the model as the result.

### dispatch_reporting

```rust,ignore
pub async fn dispatch_reporting(
    &self,
    name: &str,
    input: &Value,
    caller: &Caller,
    usage: &UsageSink,
) -> Result<Value, ToolError>
```

Does the same as [`dispatch`](#dispatch) and adds what the tool spent on a model to `usage`.

Use it when you drive a session yourself and one of your tools is a [`DelegateTool`](typed-tools-and-delegates.md#delegatetool). With [`dispatch`](#dispatch), that cost would be lost.

**Errors.** Returns the same errors as [`dispatch`](#dispatch).

## Caller

Who a run acts for and what that person or service may do.

Create it from your own sign-in, never from something the model wrote. Every tool receives it.

```rust,ignore
use polarstrike_agentic::tool::Caller;

let caller = Caller::new("run-8f21")
    .with_realm("acme")
    .with_principal("user:dana")
    .with_permissions(["alerts:read", "cases:write"]);

assert!(caller.has_permission("alerts:read"));
assert!(!caller.has_permission("nodes:execute"));
```

### new

```rust,ignore
pub fn new(run_id: impl Into<String>) -> Caller
```

Creates a caller for one run.

The id has to be different for every run. Effects that may happen once are remembered under it. With a fixed id, the second customer would be refused because the first one already made the same call.

### with_realm

```rust,ignore
pub fn with_realm(self, realm: impl Into<String>) -> Caller
```

Sets the customer or workspace the run belongs to. Tools read it from here and never from the input.

### with_principal

```rust,ignore
pub fn with_principal(self, principal: impl Into<String>) -> Caller
```

Sets the person or service the run acts for.

### with_permissions

```rust,ignore
pub fn with_permissions<I, S>(self, permissions: I) -> Caller
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
```

Sets what the run may do. The registry compares it with [`Tool::required_permissions`](#required_permissions).

### run_id

```rust,ignore
pub fn run_id(&self) -> &str
```

Returns the id of the run.

### realm

```rust,ignore
pub fn realm(&self) -> Option<&str>
```

Returns the customer or workspace, if one is set.

### principal

```rust,ignore
pub fn principal(&self) -> Option<&str>
```

Returns the person or service, if one is set.

### permissions

```rust,ignore
pub fn permissions(&self) -> Vec<&str>
```

Returns the permissions in alphabetical order.

### has_permission

```rust,ignore
pub fn has_permission(&self, permission: &str) -> bool
```

Returns `true` if the caller has this permission.

## Safety

Whether a tool only reads or also changes something.

| Case | What it means |
| --- | --- |
| `ReadOnly` | The tool only reads. It may run without further permission of the registry. |
| `Effectful` | The tool changes something. It is refused until the registry allows effects. |

## Idempotency

Whether the same call may run twice in one run.

| Case | What it means |
| --- | --- |
| `Repeatable` | The call can be repeated. This is the default for tools that only read. |
| `Once` | The same call with the same input runs once per run. This is the default for tools that change something. The registry remembers the calls in memory. To keep them across a restart, attach an [`IdempotencyStore`](#idempotencystore), or pass [`ToolContext::idempotency_key`](#idempotency_key) to a service that recognizes repeats. |

## ToolDenial

Why a call did not work, in a form your code can check. The text of the error may change in any version, this does not.

New reasons can be added, so end a `match` with `_`.

| Case | What it means |
| --- | --- |
| `UnknownTool` | There is no tool with this name. |
| `EffectfulNotAllowed` | The tool changes something, and the registry does not allow that. |
| `MissingPermissions(Vec<String>)` | The caller does not have these permissions. Many of them in a short time are worth an alert. |
| `NotRepeatable` | The same call has already run in this run. |
| `LedgerFull` | The registry cannot remember more calls for this run. Release finished runs with [`ToolRegistry::forget_run`](#forget_run). |
| `TimedOut(Duration)` | The tool took too long. Nobody knows whether its effect happened, so a call that may run once is not repeated. |
| `InvalidInput` | The input of the model did not fit. The tool did nothing, so the model can correct the input and call again. |
| `Failed` | The tool returned an error. Unless the error is marked with [`ToolError::retryable`](#retryable), its effect may have happened. |
| `Panicked` | The code of the tool panicked. The run goes on. This is a bug in the tool, reached by an input that the model chose. |

## UsageSink

Collects what a tool spends on a model.

Most tools never need it. [`DelegateTool`](typed-tools-and-delegates.md#delegatetool) uses it, so that the cost of a specialist counts against the limits of the run that called it.

### new

```rust,ignore
pub fn new() -> UsageSink
```

Creates an empty collection.

### total

```rust,ignore
pub fn total(&self) -> Usage
```

Returns everything that was reported so far.

## ToolContext

What a tool receives next to its input: who the run acts for, and which call this is.

The input comes from the model. This comes from your code, so it can be trusted.

### caller

```rust,ignore
pub fn caller(&self) -> &'a Caller
```

Returns who the run acts for.

### report_usage

```rust,ignore
pub fn report_usage(&self, usage: &Usage)
```

Reports what the tool spent on a model. It then counts against the limits of the run.

### realm

```rust,ignore
pub fn realm(&self) -> Option<&'a str>
```

Returns the customer or workspace of the run.

Use this to select data. A model can write any name into its input.

### principal

```rust,ignore
pub fn principal(&self) -> Option<&'a str>
```

Returns the person or service the run acts for.

### run_id

```rust,ignore
pub fn run_id(&self) -> &'a str
```

Returns the id of the run.

### tool

```rust,ignore
pub fn tool(&self) -> &'a str
```

Returns the name the model asked for. A tool that serves several names can tell them apart with it.

### has_permission

```rust,ignore
pub fn has_permission(&self, permission: &str) -> bool
```

Returns `true` if the caller has this permission.

The permissions from [`Tool::required_permissions`](#required_permissions) are already checked. Use this for a check that depends on the input.

### idempotency_key

```rust,ignore
pub fn idempotency_key(&self) -> &'a str
```

Returns a short key that is the same for the same run, tool and input. Pass it to a service that recognizes repeated requests, for example as the header `Idempotency-Key`.

It protects against accidental repeats. It is not a cryptographic hash, so someone who controls the input could create two calls with the same key. If that matters, use [`idempotency_fingerprint`](#idempotency_fingerprint).

### idempotency_fingerprint

```rust,ignore
pub fn idempotency_fingerprint(&self) -> &'a str
```

Returns the run, the tool and the input as one text. Two different calls never have the same one.

It can be long, so it fits a column of a database better than a header. It contains the input of the tool.

### idempotency

```rust,ignore
pub fn idempotency(&self) -> Idempotency
```

Returns whether this call may be repeated.

### to_invocation

```rust,ignore
pub fn to_invocation(&self) -> Invocation
```

Returns a copy that you can keep, for example for a spawned task. [`TypedTool`](typed-tools-and-delegates.md#typedtool) uses it.

## Invocation

A [`ToolContext`](#toolcontext) that owns its values. The function of a [`TypedTool`](typed-tools-and-delegates.md#typedtool) receives it.

| Field | Type | What it holds |
| --- | --- | --- |
| `caller` | `Caller` | Who the run acts for. |
| `tool` | `String` | The name the model asked for. |
| `idempotency_key` | `String` | A key that is the same for the same run, tool and input. |
| `idempotency` | `Idempotency` | Whether this call may be repeated. |

### realm

```rust,ignore
pub fn realm(&self) -> Option<&str>
```

Returns the customer or workspace of the run. Use this to select data, never the input.

### principal

```rust,ignore
pub fn principal(&self) -> Option<&str>
```

Returns the person or service the run acts for.

### run_id

```rust,ignore
pub fn run_id(&self) -> &str
```

Returns the id of the run.

### has_permission

```rust,ignore
pub fn has_permission(&self, permission: &str) -> bool
```

Returns `true` if the caller has this permission.

## Reservation

The answer of an [`IdempotencyStore`](#idempotencystore) to the question whether a call may run.

| Case | What it means |
| --- | --- |
| `Fresh` | The call is new. It is now remembered and may run. |
| `Duplicate` | The same call has already run, or is running at the moment. |
| `RunFull` | No more calls can be remembered for this run. |
| `TooManyRuns` | No more runs can be remembered. |
| `Unavailable { reason }` | The store did not answer. The call is refused, because it might be a repeat. |

| Field | Type | What it holds |
| --- | --- | --- |
| `Unavailable.reason` | `String` | What went wrong. |

## IdempotencyStore

Remembers which effects have happened, in a place that survives a restart.

The registry keeps this list in memory by default. If a process stops right after a payment and the run continues elsewhere, the new process would not know about the payment. Attach a store over your database with [`ToolRegistry::with_idempotency_store`](#with_idempotency_store).

The store replaces the list in memory. It receives the input of the tools as part of `fingerprint`, so protect it like the data itself, and decide yourself when to delete old entries.

### reserve

```rust,ignore
async fn reserve(&self, run_id: &str, fingerprint: &str) -> Reservation
```

Remembers the call if it is new, and answers whether it may run.

Do both in one step, for example with a unique index. If two processes ask at the same time, only one may get [`Reservation::Fresh`](#reservation).

You have to write it yourself.

### release

```rust,ignore
async fn release(&self, run_id: &str, fingerprint: &str)
```

Forgets a call that certainly had no effect, so that it can run again. It is not called after a timeout.

You have to write it yourself.

## ToolError

Why a tool call failed or was refused. The model reads the text, so write what it can do better.

Check [`kind`](#kind) in your code, not the text.

### msg

```rust,ignore
pub fn msg(message: impl Into<String>) -> ToolError
```

Creates an error for a failure in the tool.

The registry assumes that the effect may have happened and refuses the same call a second time. Add [`retryable`](#retryable) if you know that nothing happened.

### invalid_input

```rust,ignore
pub fn invalid_input(message: impl Into<String>) -> ToolError
```

Creates an error for an input that does not fit. Return it before the tool does anything. The model can then correct the input and call again.

### retryable

```rust,ignore
pub fn retryable(self) -> ToolError
```

Says that nothing happened, so the same call may run again. Use it only if you are sure, for example because the request never left the process.

### is_denial

```rust,ignore
pub fn is_denial(&self) -> bool
```

Returns `true` if one of the checks refused the call, and `false` if the tool ran and failed.

Watch these two separately. Many refusals mean that a model asks for things it may not have. Failures are everyday problems.

### kind

```rust,ignore
pub fn kind(&self) -> &ToolDenial
```

Returns the reason in a form your code can check.

### is_retryable

```rust,ignore
pub fn is_retryable(&self) -> bool
```

Returns `true` if another try could work, possibly with a better input.

For a tool that may run once, a timeout also returns `true`, but the registry refuses the same call anyway, because the effect may have happened.

## Next steps

* [Build tools](../../tools/tools.md)
* [Control what a tool may do](../../security/permissions-and-effects.md)
