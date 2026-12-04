//! The smallest possible run: a single text answer, **no `FinishSpec` to implement and no
//! manual prompt assembly.** This is the on-ramp.
//!
//! Run it: `cargo run --features "client" --example hello_run`
//!
//! **Full explanation: `examples/hello_run/README.md`**, what this demonstrates, how it
//! is built, and what it deliberately does not do. Kept there rather than duplicated
//! here, so the two cannot drift apart.

use std::sync::Mutex;

use polarstrike_agentic::prelude::*;
use polarstrike_agentic::tool::tool_async_trait;

#[tokio::main(flavor = "current_thread")]
async fn main() {
    // In production: `known::openai(api_key)` (the shortest hosted on-ramp),
    // `OpenAiCompat::new("http://127.0.0.1:11434/v1", None)` (local Ollama),
    // `AnthropicNative::new("https://api.anthropic.com", api_key)` (the base URL is
    // explicit, a gateway goes here), or `GeminiNative::new(api_key)`.
    let provider = Scripted::new(vec![
        r#"{"action":"conclude","answer":"Air scatters short (blue) wavelengths more than long ones (Rayleigh scattering), so the daytime sky looks blue."}"#,
    ]);

    // Who the run acts for, and where its audit trail goes. Both are required,
    // a run that cannot name its authority cannot check a tool permission, and one
    // that cannot write its trail has no business acting.
    let caller = Caller::new("hello-run-1");
    let recorder = InMemoryRecorder::new();

    // The whole run. No trait impl, no prompt splicing, and every guarantee still holds:
    // bounded, schema-checked conclusion (here: a validated string), auditable.
    let outcome = AgenticBuilder::text(
        &provider,
        ChatParams::new("demo-model"),
        RunContext::new(&caller, &recorder),
    )
    .instructions("You are a concise, accurate science tutor.")
    .ask("Why is the sky blue?")
    .await;

    match outcome {
        RunOutcome::Finished { output, usage, .. } => {
            println!("answer: {output}");
            println!("({} model round(s))", usage.model_rounds);
        }
        RunOutcome::Stopped { reason, .. } => println!("stopped honestly: {reason}"),
        RunOutcome::Failed { error, .. } => println!("failed: {error}"),
    }
    println!("({} step(s) recorded)", recorder.steps().len());
}

/// A stand-in provider that replays scripted replies so the example needs no network.
struct Scripted(Mutex<Vec<&'static str>>);

impl Scripted {
    fn new(replies: Vec<&'static str>) -> Self {
        Self(Mutex::new(replies))
    }
}

#[tool_async_trait]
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
        Ok(ChatReply::new(replies.remove(0).to_string()).with_usage(0, 0))
    }
}
