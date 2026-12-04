//! The smallest complete agentic loop: a typed conclusion schema, one typed tool, hard budgets,
//! durable step records, and a scripted "model" driving the production runner. Swap the
//! scripted provider for `OpenAiCompat`/`AnthropicNative` and nothing else changes.
//!
//! Run it: `cargo run --features "client" --example minimal_loop`
//!
//! **Full explanation: `examples/minimal_loop/README.md`**, what this demonstrates, how it
//! is built, and what it deliberately does not do. Kept there rather than duplicated
//! here, so the two cannot drift apart.

use std::sync::Mutex;

use polarstrike_agentic::prelude::*;
use polarstrike_agentic::provider::ProviderError;
use serde::Deserialize;
use serde_json::{Value, json};

/// What a valid conclusion IS for this consumer.
struct WeatherCallSpec;

impl FinishSpec for WeatherCallSpec {
    type Output = String;

    fn contract(&self) -> String {
        "\"call\":\"<your one-line recommendation>\"".to_string()
    }

    fn validate(&self, value: &Value) -> Result<String, String> {
        value
            .get("call")
            .and_then(Value::as_str)
            .map(str::to_string)
            // The reason names the missing contract term and never echoes a
            // model-supplied value, it lands in a trusted, unfenced repair instruction.
            .ok_or_else(|| "the finish object must carry a string `call` field".to_string())
    }
}

/// A typed tool: the input deserializes into a real struct before the handler runs.
#[derive(Deserialize)]
struct ForecastInput {
    city: String,
}

/// A "model": scripted replies, so the example runs with zero network. This is also
/// exactly how the eval module drives offline CI evals of a production loop.
struct Scripted(Mutex<Vec<&'static str>>);

#[polarstrike_agentic::tool::tool_async_trait]
impl Provider for Scripted {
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
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    // 1. The tool belt: allow-listed, typed, read-only by default.
    let forecast = TypedTool::new(
        "forecast",
        "forecast {\"city\": \"<name>\"} → tomorrow's outlook for the city",
        json!({ "type": "object", "properties": { "city": { "type": "string" } }, "required": ["city"] }),
        // The handler receives the caller's authority alongside the typed input,
        // read tenancy from there, never from `input`, which the model wrote.
        |input: ForecastInput, _invocation| async move {
            Ok(json!({ "city": input.city, "outlook": "light rain", "high_c": 14 }))
        },
    );
    let registry = ToolRegistry::new().register(forecast);

    // 2. The session: protocol + budgets + fenced evidence, over an explicit transcript.
    // Scope the protocol's leniency to exactly what the registry will dispatch, the
    // builder front door wires this for you; manual wiring must not skip it. Without the
    // declared names, a real model's bare-verb call ({"action":"forecast","city":…})
    // strikes out as a protocol violation instead of recovering, and the repair prompt
    // loses the allow-list restatement that breaks the invented-tool loop.
    let protocol =
        JsonProtocol::new(WeatherCallSpec).with_tool_names(registry.dispatchable_names());
    let system = format!(
        "You advise on tomorrow's weather. Reply with EXACTLY ONE JSON object.\n{}",
        protocol.instructions(&registry.catalog())
    );
    let mut session = AgenticSession::new(
        SessionConfig::new(protocol),
        vec![
            Message::system(system),
            Message::user("What's the call for Reykjavik tomorrow?"),
        ],
    );

    // 3. The driver: the scripted model asks for the tool, then concludes.
    let provider = Scripted(Mutex::new(vec![
        r#"{"action":"tool","tool":"forecast","input":{"city":"Reykjavik"}}"#,
        r#"{"action":"conclude","call":"Pack a rain shell; 14C with light rain."}"#,
    ]));
    let caller = Caller::new("minimal-loop-1");
    let recorder = InMemoryRecorder::new();
    let runner = Runner::new(
        &provider,
        &registry,
        ChatParams::new("scripted"),
        RunContext::new(&caller, &recorder),
    );

    match runner.run(&mut session).await {
        RunOutcome::Finished { output, usage, .. } => {
            println!("conclusion : {output}");
            println!(
                "usage      : {} rounds, {} tool calls, {} prompt + {} completion tokens",
                usage.model_rounds,
                usage.tool_invocations,
                usage.prompt_tokens,
                usage.completion_tokens
            );
            println!("audit trail:");
            for step in recorder.steps() {
                println!("  #{} [{:?}] {}", step.seq, step.kind, step.title);
            }
        }
        RunOutcome::Stopped { reason, .. } => println!("stopped honestly: {reason}"),
        RunOutcome::Failed { error, .. } => println!("failed: {error}"),
    }
}
