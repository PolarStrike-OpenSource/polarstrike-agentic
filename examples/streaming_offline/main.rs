//! Token streaming through the production runner: `Runner::run_streamed` surfaces a
//! `RunnerEvent` for every transition, model rounds, token deltas, tool start/finish, and the
//! terminal outcome, which is how a UI shows a bounded, tool-using run live. The scripted
//! provider implements the streaming transport by chunking its reply, the way an SSE adapter
//! yields real deltas; a provider with no streaming transport falls back to the trait default
//! and degrades to ONE delta per round instead of failing. Streaming is presentation only: the
//! loop still parses complete replies, so every kernel guarantee (bounds, fencing, validated
//! conclusion, audit trail) is unchanged.
//!
//! Run it: `cargo run --features "client" --example streaming_offline`
//!
//! **Full explanation: `examples/streaming_offline/README.md`**, what this demonstrates, how it
//! is built, and what it deliberately does not do. Kept there rather than duplicated
//! here, so the two cannot drift apart.

use std::sync::Mutex;

use polarstrike_agentic::prelude::*;
use polarstrike_agentic::tool::tool_async_trait;
use serde_json::{Value, json};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let registry = ToolRegistry::new().register(TideTable);
    // Scope the protocol's leniency to exactly what the registry will dispatch, the
    // builder front door wires this for you; manual wiring must not skip it.
    let protocol =
        JsonProtocol::new(TextAnswer::new()).with_tool_names(registry.dispatchable_names());
    let system = format!(
        "You answer harbor questions using the tide_table tool.\n{}",
        protocol.instructions(&registry.catalog())
    );
    let mut session = AgenticSession::new(
        SessionConfig::new(protocol),
        vec![
            Message::system(system),
            Message::user("When is tonight's high tide at Reykjavik harbor?"),
        ],
    );

    let provider = ScriptedSse::new(vec![
        r#"{"action":"tool","tool":"tide_table","input":{"harbor":"Reykjavik"}}"#,
        r#"{"action":"conclude","answer":"High tide at Reykjavik harbor is 23:41 tonight."}"#,
    ]);
    let caller = Caller::new("streaming-offline-1");
    let recorder = InMemoryRecorder::new();
    let runner = Runner::new(
        &provider,
        &registry,
        ChatParams::new("scripted"),
        RunContext::new(&caller, &recorder),
    );

    let mut deltas = 0usize;
    let mut prose = String::new();
    let outcome = runner
        .run_streamed(&mut session, &mut |event| match event {
            RunnerEvent::ModelRoundStarted => println!("event: model round started"),
            RunnerEvent::TokenDelta(delta) => {
                deltas += 1;
                println!("event: token delta   {delta:?}");
            }
            // The RAW deltas above are what the model literally emits, protocol envelope
            // included, note the first one carries `\"action\"` and `\"conclude\"` before a
            // single word of the answer. THIS is the event a screen should be wired to:
            // the prose decoded out of the partial reply, with the envelope removed.
            RunnerEvent::AnswerDelta(delta) => {
                prose.push_str(&delta);
                println!("event: answer delta  {delta:?}");
            }
            RunnerEvent::ToolStarted { tool } => println!("event: tool started  {tool}"),
            RunnerEvent::ToolFinished { tool, duration_ms } => {
                println!("event: tool finished {tool} ({duration_ms} ms)");
            }
            RunnerEvent::ContextOverBudget { report } => {
                println!("event: context over budget ({report:?})");
            }
            RunnerEvent::Finished => println!("event: finished"),
            RunnerEvent::Stopped { reason } => println!("event: stopped, {reason}"),
            RunnerEvent::Failed => println!("event: failed"),
            // `RunnerEvent` is non-exhaustive: a UI must render unknown events blandly
            // rather than break when the runner learns a new transition.
            _ => println!("event: (a variant newer than this example)"),
        })
        .await;

    println!(
        "
what a UI rendered: {prose}"
    );

    match outcome {
        RunOutcome::Finished { output, usage, .. } => {
            println!("\nconclusion : {output}");
            println!(
                "streamed   : {deltas} delta(s) across {} model round(s), {} tool call(s)",
                usage.model_rounds, usage.tool_invocations
            );
        }
        RunOutcome::Stopped { reason, .. } => println!("stopped honestly: {reason}"),
        RunOutcome::Failed { error, .. } => println!("failed: {error}"),
    }
}

/// The one allow-listed tool. Its result returns as fenced evidence between two model
/// rounds, which is why `ToolStarted`/`ToolFinished` land between the delta bursts.
struct TideTable;

#[tool_async_trait]
impl Tool for TideTable {
    fn name(&self) -> &str {
        "tide_table"
    }
    fn catalog_line(&self) -> String {
        "tide_table {\"harbor\": \"<name>\"} → tonight's high tide for the harbor".into()
    }
    async fn invoke(&self, input: &Value, _context: &ToolContext<'_>) -> Result<Value, ToolError> {
        let harbor = input
            .get("harbor")
            .and_then(Value::as_str)
            .unwrap_or_default();
        Ok(json!({ "harbor": harbor, "high_tide": "23:41" }))
    }
}

/// A scripted provider WITH a streaming transport: it yields its reply in word-sized
/// chunks, the way an SSE adapter yields real deltas. A provider that does not override
/// `chat_streamed` gets the trait default, `chat` plus one whole-reply delta, so
/// `run_streamed` works against every transport and never fails for lack of SSE.
struct ScriptedSse(Mutex<Vec<&'static str>>);

impl ScriptedSse {
    fn new(replies: Vec<&'static str>) -> Self {
        Self(Mutex::new(replies))
    }
}

#[tool_async_trait]
impl Provider for ScriptedSse {
    async fn chat(
        &self,
        _params: &ChatParams,
        _messages: &[Message],
    ) -> Result<ChatReply, ProviderError> {
        let mut replies = self.0.lock().unwrap();
        if replies.is_empty() {
            return Err(ProviderError::Transport("script exhausted".into()));
        }
        Ok(ChatReply::new(replies.remove(0).to_string()).with_usage(10, 5))
    }

    async fn chat_streamed(
        &self,
        params: &ChatParams,
        messages: &[Message],
        on_delta: &mut (dyn for<'a> FnMut(&'a str) + Send),
    ) -> Result<ChatReply, ProviderError> {
        let reply = self.chat(params, messages).await?;
        // `split_inclusive` keeps the separators, so the deltas concatenate back to the
        // exact reply, the same invariant a real SSE stream upholds.
        for chunk in reply.content.split_inclusive(' ') {
            on_delta(chunk);
        }
        Ok(reply)
    }
}
