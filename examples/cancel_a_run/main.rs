//! The kill switch: stop a run in flight and leave the trail saying why.
//!
//! A supervisor decides an agent must stop, an incident, a revoked approval, a deployment
//! draining. Dropping the run future stops the work immediately, and that is the right way to
//! stop it. The question this example is about is what the audit trail says afterwards.
//!
//! Dropped on its own, it says nothing: the records end mid-run and a reader cannot tell a
//! cancelled run from a crashed process. `StopReason::Cancelled` exists for that, and reaching
//! it needs a session that outlives the dropped future, which is what
//! `AgenticBuilder::assemble` hands back.
//!
//! Run it: `cargo run --features "client" --example cancel_a_run`
//!
//! **Full explanation: `examples/cancel_a_run/README.md`**, what this demonstrates, how it
//! is built, and what it deliberately does not do. Kept there rather than duplicated here, so
//! the two cannot drift apart.

use std::time::Duration;

use polarstrike_agentic::prelude::*;
use polarstrike_agentic::provider::provider_async_trait;

/// A model that never answers. Standing in for the real thing this exists for: a provider
/// that is slow, wedged, or working on a request nobody wants the answer to any more.
struct NeverAnswers;

#[provider_async_trait]
impl Provider for NeverAnswers {
    fn id(&self) -> &str {
        "never-answers"
    }
    async fn chat(
        &self,
        _params: &ChatParams,
        _messages: &[Message],
    ) -> Result<ChatReply, ProviderError> {
        tokio::time::sleep(Duration::from_secs(3600)).await;
        unreachable!("the supervisor stops this run long before an hour passes")
    }
}

#[tokio::main]
async fn main() {
    let provider = NeverAnswers;
    let caller = Caller::new("incident-4417").with_realm("acme");
    let recorder = InMemoryRecorder::new();

    // `assemble` rather than `ask`: it hands back the session AND the runner instead of
    // driving. Everything the builder does is still done, system prompt, protocol wired to
    // the registry, bounds, only the loop is ours.
    let (mut session, parts) = AgenticBuilder::text(
        &provider,
        ChatParams::new("scripted"),
        RunContext::new(&caller, &recorder),
    )
    .instructions("You are triaging an incident.")
    .assemble(vec![Message::user(
        "summarise every host touched by the intrusion",
    )])
    .expect("the run is wired");
    let runner = parts.runner();

    println!("run started; the model is not answering.");

    // The supervisor. In a real deployment this is a broadcast channel, a signal handler, or
    // an operator's button, anything that resolves when somebody decides to stop.
    let stopped = tokio::select! {
        outcome = runner.run(&mut session) => {
            println!("the run finished on its own: {outcome:?}");
            false
        }
        () = tokio::time::sleep(Duration::from_millis(50)) => {
            println!("supervisor: stop this run.");
            true
        }
    };

    if stopped {
        // The run future is dropped, so the work has already stopped. The session is not
        // dropped, it was borrowed, not owned, so it is still here to record the decision.
        let turn = session.stop_now(StopReason::Cancelled);
        println!("session stopped: {turn:?}");
        println!(
            "is this a budget the run exhausted? {}",
            StopReason::Cancelled.is_budget()
        );
    }

    // Whatever the run emitted, plus the stop, goes to the recorder the same way the runner
    // would have persisted it.
    for step in session.drain_steps() {
        recorder.record(&step).await.expect("in-memory recorder");
    }

    println!();
    println!("--- the trail a reviewer opens ---");
    for step in recorder.steps() {
        println!(
            "  seq {}  {}  {}",
            step.seq,
            step.title,
            step.note.as_deref().unwrap_or("")
        );
    }
    println!();
    println!(
        "Proven: the run stopped immediately, and the trail says a person stopped it rather \
         than simply ending. Without the last record, a cancelled run and a crashed process \
         read the same."
    );
}
