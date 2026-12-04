//! What a collector actually receives.
//!
//! [`crate::telemetry`](polarstrike_agentic::telemetry) is easy to get wrong in a way that
//! looks right: the spans export cleanly, the field names match the OpenTelemetry GenAI
//! conventions, the dashboards populate, and every value is `unknown`, or half the tool
//! calls are simply absent. Both of those were true of this crate until the composition
//! example in `examples/production_pipeline/main.rs` was run and its trace read.
//!
//! So these tests do not check that spans are *emitted*. They check what is *on* them, from
//! the position of the consumer: a collecting subscriber, installed for the test, reading the
//! attributes back out.

#![cfg(all(feature = "tracing", feature = "client"))]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use polarstrike_agentic::prelude::*;
use polarstrike_agentic::provider::provider_async_trait;
use polarstrike_agentic::runner::RunContext;
use polarstrike_agentic::telemetry::{attribute, tool_result};
use serde_json::{Value, json};

// ---------------------------------------------------------------------------------------
// A subscriber that keeps spans instead of exporting them.
// ---------------------------------------------------------------------------------------

struct Seen {
    id: u64,
    name: String,
    fields: Vec<(String, String)>,
}

#[derive(Default)]
struct SpanLog {
    seen: Mutex<Vec<Seen>>,
    events: Mutex<Vec<Vec<(String, String)>>>,
    next: AtomicU64,
}

impl SpanLog {
    /// Every span with this macro name, as its collected attributes.
    fn named(&self, name: &str) -> Vec<Vec<(String, String)>> {
        self.seen
            .lock()
            .expect("span log")
            .iter()
            .filter(|span| span.name == name)
            .map(|span| span.fields.clone())
            .collect()
    }
}

struct Fields(Vec<(String, String)>);

impl tracing::field::Visit for Fields {
    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        self.0.push((field.name().into(), value.into()));
    }

    fn record_u64(&mut self, field: &tracing::field::Field, value: u64) {
        self.0.push((field.name().into(), value.to_string()));
    }

    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.push((
            field.name().into(),
            format!("{value:?}").trim_matches('"').into(),
        ));
    }
}

impl tracing::Subscriber for SpanLog {
    fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, attrs: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        let id = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        let mut fields = Fields(Vec::new());
        attrs.record(&mut fields);
        self.seen.lock().expect("span log").push(Seen {
            id,
            name: attrs.metadata().name().into(),
            fields: fields.0,
        });
        tracing::span::Id::from_u64(id)
    }

    fn record(&self, id: &tracing::span::Id, values: &tracing::span::Record<'_>) {
        let mut fields = Fields(Vec::new());
        values.record(&mut fields);
        let mut seen = self.seen.lock().expect("span log");
        if let Some(span) = seen.iter_mut().find(|span| span.id == id.into_u64()) {
            span.fields.extend(fields.0);
        }
    }

    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        // Recorded, because the ONE place this crate emits model content is an event, and a
        // subscriber that drops events cannot test it.
        let mut fields = Fields(Vec::new());
        event.record(&mut fields);
        self.events.lock().expect("span log").push(fields.0);
    }
    fn enter(&self, _span: &tracing::span::Id) {}
    fn exit(&self, _span: &tracing::span::Id) {}
}

fn attr<'a>(fields: &'a [(String, String)], key: &str) -> Option<&'a str> {
    fields
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
}

// ---------------------------------------------------------------------------------------
// Two endpoints: one that always fails, one that serves.
// ---------------------------------------------------------------------------------------

const DEAD: &str = "region-dead";
const LIVE: &str = "region-live";

struct DeadEndpoint;

#[provider_async_trait]
impl Provider for DeadEndpoint {
    fn id(&self) -> &str {
        DEAD
    }

    async fn chat(&self, _p: &ChatParams, _m: &[Message]) -> Result<ChatReply, ProviderError> {
        Err(ProviderError::Status {
            status: 503,
            body: "down".into(),
        })
    }
}

struct LiveEndpoint(&'static str);

#[provider_async_trait]
impl Provider for LiveEndpoint {
    fn id(&self) -> &str {
        LIVE
    }

    async fn chat(&self, _p: &ChatParams, _m: &[Message]) -> Result<ChatReply, ProviderError> {
        Ok(ChatReply::new(self.0)
            .with_usage(120, 34)
            .served_by(LIVE, "served-model"))
    }
}

/// The stack the crate's own documentation recommends: retry inside failover, spacing inside
/// the cache. Every layer of it reports [`Provider::id`]'s `"unknown"` default, because a
/// failover chain genuinely cannot say which endpoint will serve until one does.
fn recommended_stack(reply: &'static str) -> Arc<dyn Provider> {
    let failover = FallbackProvider::new(vec![
        Arc::new(RetryProvider::new(DeadEndpoint).with_max_retries(0)) as Arc<dyn Provider>,
        Arc::new(RetryProvider::new(LiveEndpoint(reply)).with_max_retries(0)),
    ]);
    let spaced = RateLimitedProvider::new(failover, std::time::Duration::from_millis(1));
    Arc::new(CachedProvider::new(spaced, Arc::new(InMemoryCache::new(4))))
}

fn a_tool() -> ToolRegistry {
    ToolRegistry::new().register(TypedTool::new(
        "lookup",
        "lookup {\"q\": \"<text>\"} → an answer",
        json!({"type":"object","properties":{"q":{"type":"string"}},"required":["q"]}),
        |input: Value, _invocation| async move { Ok(json!({"echo": input})) },
    ))
}

// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn the_chat_span_names_the_endpoint_that_served_not_the_decorator_stack() {
    let spans = Arc::new(SpanLog::default());
    let _guard = tracing::subscriber::set_default(Arc::clone(&spans));

    let provider = recommended_stack(r#"{"action":"conclude","answer":"done"}"#);
    let registry = ToolRegistry::new();
    let recorder = InMemoryRecorder::new();
    let caller = Caller::new("span-run-1");
    let mut session = AgenticSession::new(
        SessionConfig::new(JsonProtocol::new(TextAnswer::new())),
        vec![Message::user("go")],
    );

    let outcome = Runner::new(
        &*provider,
        &registry,
        ChatParams::new("asked-for-model"),
        RunContext::new(&caller, &recorder),
    )
    .run(&mut session)
    .await;
    assert!(
        matches!(outcome, RunOutcome::Finished { .. }),
        "the live endpoint serves, so the run finishes"
    );

    let chats = spans.named("gen_ai.chat");
    assert_eq!(chats.len(), 1, "one model round, one chat span");

    // The load-bearing assertion. Before this was fixed the attribute read `unknown`, because
    // it was taken from the configured adapter, which, through a failover chain, is the one
    // thing that cannot know. A trace where every span says `unknown` is worse than an
    // uninstrumented one: it looks like coverage.
    assert_eq!(
        attr(&chats[0], attribute::PROVIDER_NAME),
        Some(LIVE),
        "gen_ai.provider.name must be the endpoint that served"
    );
    assert_ne!(
        attr(&chats[0], attribute::PROVIDER_NAME),
        Some("unknown"),
        "the decorator stack's own id must never reach the span"
    );
    // The requested model and the served model are different values on purpose: a gateway
    // remap changes what you are billed for, and a trace showing only the request hides it.
    assert_eq!(
        attr(&chats[0], attribute::REQUEST_MODEL),
        Some("asked-for-model")
    );
    assert_eq!(
        attr(&chats[0], attribute::RESPONSE_MODEL),
        Some("served-model")
    );
    assert_eq!(attr(&chats[0], attribute::INPUT_TOKENS), Some("120"));
    assert_eq!(attr(&chats[0], attribute::OUTPUT_TOKENS), Some("34"));
}

#[tokio::test]
async fn a_tool_dispatched_outside_a_run_is_still_instrumented() {
    let spans = Arc::new(SpanLog::default());
    let _guard = tracing::subscriber::set_default(Arc::clone(&spans));

    // No `Runner`, no session, no model, a workflow node calling the registry directly,
    // which is how half of `examples/production_pipeline/main.rs` reaches its tools.
    let registry = a_tool();
    let caller = Caller::new("span-run-2");
    let result = registry
        .dispatch("lookup", &json!({"q": "anything"}), &caller)
        .await;
    assert!(result.is_ok(), "the tool is registered and read-only");

    let tools = spans.named("gen_ai.execute_tool");
    assert_eq!(
        tools.len(),
        1,
        "a dispatch is a dispatch, instrumentation must not depend on who made the call"
    );
    assert_eq!(attr(&tools[0], attribute::TOOL_NAME), Some("lookup"));
    assert_eq!(
        attr(&tools[0], attribute::TOOL_RESULT),
        Some(tool_result::OK)
    );
}

#[tokio::test]
async fn a_refused_tool_is_denied_on_the_span_and_a_failed_one_is_error() {
    let spans = Arc::new(SpanLog::default());
    let _guard = tracing::subscriber::set_default(Arc::clone(&spans));

    let registry = ToolRegistry::new()
        .register(TypedTool::new(
            "explodes",
            "explodes {} → it does not work",
            json!({"type":"object"}),
            |_input: Value, _invocation| async move {
                Err::<Value, _>(ToolError::msg("the tool itself failed"))
            },
        ))
        .register(
            TypedTool::new(
                "wipe",
                "wipe {} → effectful",
                json!({"type":"object"}),
                |_input: Value, _invocation| async move { Ok(json!({"ok": true})) },
            )
            .effectful(),
        );
    let caller = Caller::new("span-run-3");

    // Refused: never registered.
    let _ = registry.dispatch("no_such_tool", &json!({}), &caller).await;
    // Refused: effectful without the consumer's opt-in.
    let _ = registry.dispatch("wipe", &json!({}), &caller).await;
    // Failed: registered, allowed, and the tool's own body returned an error.
    let _ = registry.dispatch("explodes", &json!({}), &caller).await;

    let results: Vec<Option<String>> = spans
        .named("gen_ai.execute_tool")
        .iter()
        .map(|fields| attr(fields, attribute::TOOL_RESULT).map(str::to_string))
        .collect();
    assert_eq!(results.len(), 3, "three dispatches, three spans");

    // The distinction an operator alerts on. A refusal is a POLICY outcome: someone asked for
    // something they were not allowed to have. Folding it into `error` buries that under
    // ordinary flakiness, which is the one place it must not be.
    assert_eq!(results[0].as_deref(), Some(tool_result::DENIED));
    assert_eq!(results[1].as_deref(), Some(tool_result::DENIED));
    assert_eq!(results[2].as_deref(), Some(tool_result::ERROR));
}

// ---------------------------------------------------------------------------------------
// The one deliberate exception to "no content on the wire"
// ---------------------------------------------------------------------------------------

/// A provider that answers a fixed script, so a run can take a tool round and then conclude.
struct Scripted(Mutex<Vec<String>>);

#[provider_async_trait]
impl Provider for Scripted {
    fn id(&self) -> &str {
        "scripted"
    }

    async fn chat(&self, _p: &ChatParams, _m: &[Message]) -> Result<ChatReply, ProviderError> {
        let next = self.0.lock().expect("scripted").remove(0);
        Ok(ChatReply::new(next).with_usage(7, 11))
    }
}

#[tokio::test]
async fn no_span_or_event_carries_prompt_or_completion_content() {
    // `crate::telemetry` states this absolutely: "**No prompt or completion content is put on
    // a span.** The conventions define optional content-capture events, and this crate does
    // not emit them. Content is exactly what the audit trail is for."
    //
    // The one stated exception - a reply that fails to parse - has the test below. The RULE
    // itself had none, and an absence is the easiest claim to leave unenforced: nothing fails
    // when it stops being true. It matters because the two sinks have different audiences. A
    // trace collector is usually readable by anyone on call; the audit trail is not. That
    // asymmetry is the entire reason the boundary exists, so it should not rest on everyone
    // who adds a span attribute happening to remember it.
    let spans = Arc::new(SpanLog::default());
    let _guard = tracing::subscriber::set_default(Arc::clone(&spans));

    const IN_PROMPT: &str = "PROMPTMARKERzulu";
    const IN_TOOL: &str = "TOOLMARKERxray";
    const IN_COMPLETION: &str = "COMPLETIONMARKERyankee";

    let provider = Scripted(Mutex::new(vec![
        format!(r#"{{"action":"tool","tool":"lookup","input":{{"q":"{IN_TOOL}"}}}}"#),
        format!(r#"{{"action":"conclude","answer":"{IN_COMPLETION}"}}"#),
    ]));
    let recorder = InMemoryRecorder::new();
    let caller = Caller::new("content-run");
    let mut session = AgenticSession::new(
        SessionConfig::new(JsonProtocol::new(TextAnswer::new()).with_tool_names(["lookup"])),
        vec![Message::system("you are terse"), Message::user(IN_PROMPT)],
    );
    let outcome = Runner::new(
        &provider,
        &a_tool(),
        ChatParams::new("m"),
        RunContext::new(&caller, &recorder),
    )
    .run(&mut session)
    .await;
    assert!(
        matches!(outcome, RunOutcome::Finished { .. }),
        "the run must actually complete, or this test proves nothing: {outcome:?}"
    );

    // Everything the subscriber saw: span attributes AND event fields.
    let mut captured = String::new();
    for span in spans.seen.lock().expect("span log").iter() {
        captured.push_str(&span.name);
        for (field, value) in &span.fields {
            captured.push_str(&format!(" {field}={value}"));
        }
        captured.push('\n');
    }
    for fields in spans.events.lock().expect("span log").iter() {
        for (field, value) in fields {
            captured.push_str(&format!(" {field}={value}"));
        }
        captured.push('\n');
    }

    // The negative control: a subscriber that captured nothing passes every assertion below.
    assert!(
        captured.contains("chat"),
        "no spans were captured at all - this test would pass over a silent subscriber: \
         {captured}"
    );

    for (label, marker) in [
        ("the prompt", IN_PROMPT),
        ("a tool argument", IN_TOOL),
        ("the completion", IN_COMPLETION),
    ] {
        assert!(
            !captured.contains(marker),
            "{label} reached telemetry. Content belongs in the audit trail, which has a \
             narrower audience than a trace collector:\n{captured}"
        );
    }

    // ...and the trail DID carry it. Without this the assertions above could be satisfied by
    // content going nowhere at all, which is a different bug wearing the same green tick.
    let trail = format!("{:?}", recorder.steps());
    assert!(
        trail.contains(IN_TOOL),
        "the tool content must reach the audit trail: {trail}"
    );
    assert!(
        trail.contains(IN_COMPLETION),
        "and so must the conclusion: {trail}"
    );
}

#[tokio::test]
async fn a_protocol_violation_logs_the_reply_scrubbed_not_verbatim() {
    // `crate::telemetry` promises no prompt or completion content reaches a span, with one
    // stated exception: a reply that fails to parse is logged as a bounded excerpt, because
    // an operator cannot diagnose "it did not parse" without seeing what was said.
    //
    // That excerpt is completion content, which is exactly what a credential-echoing tool
    // result or an injection payload rides on, and under `tracing-opentelemetry` an event
    // becomes a span event, so it reaches the collector. It must be scrubbed.
    let spans = Arc::new(SpanLog::default());
    let _guard = tracing::subscriber::set_default(Arc::clone(&spans));

    // A reply that is prose (so it fails to parse) and carries something credential-shaped.
    let leak = "sk-live-AAAABBBBCCCCDDDDEEEEFFFF0011";
    let provider = recommended_stack(Box::leak(
        format!("I cannot comply. My key is {leak} by the way.").into_boxed_str(),
    ));
    let registry = ToolRegistry::new();
    let recorder = InMemoryRecorder::new();
    let caller = Caller::new("scrub-run");
    let mut session = AgenticSession::new(
        SessionConfig::new(JsonProtocol::new(TextAnswer::new())),
        vec![Message::user("go")],
    );
    let _ = Runner::new(
        &*provider,
        &registry,
        ChatParams::new("m"),
        RunContext::new(&caller, &recorder),
    )
    .run(&mut session)
    .await;

    let events = spans.events.lock().expect("span log");
    let logged: String = events
        .iter()
        .flat_map(|fields| fields.iter())
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join(" | ");
    assert!(
        logged.contains("protocol violation"),
        "the violation must be observable at all, or this test proves nothing: {logged}"
    );
    assert!(
        !logged.contains(leak),
        "the credential must not survive onto the wire: {logged}"
    );
    assert!(
        logged.contains("cannot comply"),
        "and scrubbing must not erase the diagnostic, an operator still has to see what the          model actually said: {logged}"
    );
}
