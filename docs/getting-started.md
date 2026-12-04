# Getting started

New to the framework? Read [The mental model](mental-model.md) first (five minutes). Then
this chapter takes you from a one-liner to a full custom loop, one step at a time.

## The 5-line run (no boilerplate)

The fastest path is `AgenticBuilder::text`, a text-answering run with **no `FinishSpec` to
implement and no prompt to assemble by hand**:

```rust,ignore
use polarstrike_agentic::prelude::*;

// Two things every run must name: whose authority it carries, and where its trail goes.
let caller = Caller::new("tutor-1");
let recorder = InMemoryRecorder::new();

let outcome = AgenticBuilder::text(
    &provider,
    ChatParams::new("gpt-4o-mini"),
    RunContext::new(&caller, &recorder),
)
.instructions("You are a concise, accurate science tutor.")
.ask("Why is the sky blue?")
.await;

match outcome {
    RunOutcome::Finished { output, .. } => println!("{output}"),
    RunOutcome::Stopped { reason, .. }  => println!("stopped: {reason}"),   // honest exhaustion
    RunOutcome::Failed  { error, .. }   => println!("failed: {error}"),     // provider/recorder
}
```

The builder assembles the system prompt (your instructions + the protocol block + the tool
catalog), applies the default `Bounds`, and drives the session, but every guarantee still
holds: the answer is a schema-validated conclusion, the run is bounded, and it stops
honestly rather than fabricating.

The `RunContext` is the one piece with no default. A run that cannot name its authority
cannot check a tool permission, and one that cannot write its trail has no business
acting, so both are constructor arguments and forgetting either is a compile error. When
a run genuinely should not be audited (a doctest, an offline eval), say so with
`DiscardRecorder`, which reads as a decision rather than an omission.

Run the complete offline version now:

```sh
cargo run --example hello_run
```

Swap the provider for `OpenAiCompat::new("http://127.0.0.1:11434/v1", None)` (a local
Ollama), `AnthropicNative::new(base_url, key)`, or `GeminiNative::new(key)`, nothing else
changes.

## Add a tool

Tools are **capability grants**: only registered names dispatch, effectful tools are denied
unless you opt in, every call is checked against the caller's permissions, and every call
runs under a timeout. Add one with `.tool(...)`:

```rust,ignore
let forecast = TypedTool::new(
    "forecast",
    "forecast {\"city\": \"<name>\"} → tomorrow's outlook",
    json!({ "type": "object", "properties": { "city": { "type": "string" } }, "required": ["city"] }),
    // The handler receives the caller's authority alongside the typed input, read
    // tenancy from `invocation`, never from `input`, which the model wrote.
    |input: ForecastInput, _invocation| async move {
        Ok(json!({ "city": input.city, "outlook": "light rain" }))
    },
);

let outcome = AgenticBuilder::text(
    &provider,
    ChatParams::new("model"),
    RunContext::new(&caller, &recorder),
)
.instructions("You advise on weather. Use the forecast tool before answering.")
.tool(forecast)
.ask("What's the call for Reykjavik?")
.await;
```

The input is deserialized into your `ForecastInput` struct *before* your handler runs; a bad
shape comes back to the model as an actionable error, not a panic. The four gates a tool
passes on its way to executing are in [Tools](tools.md#the-four-gates).

## A typed conclusion (when a string isn't enough)

When you need a validated, structured outcome, an enum verdict, a bounded score, required
fields, define a `FinishSpec`. Its two halves live side by side so they cannot drift:
`contract()` is what the model is told; `validate()` is what the framework enforces, and
its `Err` text is what the model is told *next*, when the reply misses.

```rust,ignore
struct Triage;
impl FinishSpec for Triage {
    type Output = (String, f64);                        // (verdict, confidence)
    fn contract(&self) -> String {
        "\"verdict\":\"benign|compromised\",\"confidence\":0.0-1.0".into()
    }
    fn validate(&self, v: &Value) -> Result<(String, f64), String> {
        let verdict = v
            .get("verdict")
            .and_then(Value::as_str)
            .ok_or_else(|| "`verdict` must be a string".to_string())?;
        if !["benign", "compromised"].contains(&verdict) {
            // Name the violated term; never echo the model's value. A driver that asks
            // for `repair_prompt_for` splices this reason into a trusted, UNFENCED
            // instruction, `Runner` does not, but write it as though it will.
            return Err("`verdict` must be one of: benign, compromised".to_string());
        }
        let c = v
            .get("confidence")
            .and_then(Value::as_f64)
            .ok_or_else(|| "`confidence` must be a number".to_string())?;
        if !(0.0..=1.0).contains(&c) {
            return Err("`confidence` must be between 0.0 and 1.0".to_string());
        }
        Ok((verdict.to_string(), c))
    }
}

// Same builder, your spec instead of the text one:
let outcome = AgenticBuilder::new(
    &provider,
    ChatParams::new("model"),
    Triage,
    RunContext::new(&caller, &recorder),
)
.instructions("You triage security hosts.")
.tool(related_alerts)
.with_prompt_version("triage/v3")     // stamped onto every recorded step
.ask("Is host pst-dc compromised?")
.await;
```

A reply that fails `validate()` is a **protocol violation** → bounded repair → an honest
stop. It is never silently accepted.

`validate` returns `Result<Self::Output, String>`, and the `Err` half is the rejection
reason. Be clear about where it goes, because this page said the wrong thing until it was
checked against the code: **on the default path it goes nowhere.** `AgenticSession` repairs
with the context-free `Protocol::repair_prompt`, which restates the contract, so a run driven
by `Runner` re-sends the whole schema rather than naming the term that failed.

The sharper instruction exists, `Protocol::repair_prompt_for(reply)` splices the reason,
truncated, and `JsonProtocol` implements it, but nothing in the crate calls it. It is there
for a driver advancing the session by hand and choosing to pay for the better repair. Write
your reasons as though it will be called, because the cost is nothing and the day someone
wires it up is not the day to find out the reasons were unsafe:

- **Name the contract term**, `` `confidence` must be between 0.0 and 1.0 ``, in words
  the model can act on.
- **Never echo a model-supplied value into the reason.** Where it is spliced, it lands in a
  trusted instruction that is deliberately *unfenced*; echoing the model's own string back
  into it would re-admit untrusted text through the one channel fencing reserves for you.

## Under the hood: drive the session yourself

The builder is a convenience over an explicit, ~10-line assembly. Reach for the manual API
when you need to drive the state machine directly, **split execution, human-in-the-loop
pauses, checkpoint relay**:

```rust,ignore
// Scope the protocol's leniency to exactly what the registry will run, the builder does
// this for you; doing it by hand is one line you should not skip.
let protocol = JsonProtocol::new(Triage).with_tool_names(registry.dispatchable_names());
let system = format!("You triage security hosts.\n{}", protocol.instructions(&registry.catalog()));
let mut session = AgenticSession::new(
    SessionConfig::new(protocol).with_bounds(Bounds::default()),
    vec![Message::system(system), Message::user("Is host pst-dc compromised?")],
);
let runner = Runner::new(
    &provider,
    &registry,
    ChatParams::new("model"),
    RunContext::new(&caller, &recorder),
);
let outcome = runner.run(&mut session).await;
```

Nothing is hidden: the transcript is data you can print at any point, and for trust-tiered
composition (operator context, fenced evidence) use `SystemPromptBuilder` / `GroundingBuilder`
from the `prompt` module.

## Multi-turn

Nothing in the framework retains a transcript between runs, **the driver owns it**. Hold a
`Vec<Message>`, push the next `Message::user(..)`, and pass the whole thing in:
`AgenticBuilder::run(turns)` takes the turns that follow the system message it assembles
for you, and the manual path is `AgenticSession::new(config, transcript)`. After each turn,
carry `session.messages().to_vec()` forward: that history holds the assistant's raw
protocol JSON, and re-injecting the validated answer as bare prose instead would few-shot
the model into the exact shape the protocol rejects.

Each turn is one run under its own `Bounds`, so the budgets bound a *turn*, not the
conversation, accumulate `outcome.usage()` across turns if you want a ceiling on the whole
chat. To keep a growing transcript under a context budget, attach a `TranscriptWindow`
(`use polarstrike_agentic::context::TranscriptWindow;`. It is not in the prelude): the
first two messages stay pinned, the newest N stay verbatim, and the middle is dropped whole
behind a marker rather than rewritten in place.

```sh
cargo run --example chat_history
```

## Where to go next

- The state machine, checkpoints, and human-gated work → [Sessions](sessions.md).
- One-shot "turn this text into a typed struct" → [The protocol](protocol.md#one-shot-extraction).
- Tools in depth (typed, delegation, memory recall) → [Tools](tools.md).
- Quality gates in CI → [Records & eval](records-and-eval.md).
