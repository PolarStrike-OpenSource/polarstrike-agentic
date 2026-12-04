//! A multi-turn conversation held by the driver: the transcript is the state, each turn is one
//! bounded run over it, and the session's own message history, raw protocol-JSON assistant
//! turns and all, is carried forward verbatim. A `TranscriptWindow` keeps the growing chat
//! under a context budget: the contract and the opening turn stay pinned, the newest turns stay
//! verbatim, and the middle is dropped whole behind an explicit marker (never rewritten in
//! place, so a fence is never split open).
//!
//! Run it: `cargo run --features "client" --example chat_history`
//!
//! **Full explanation: `examples/chat_history/README.md`**, what this demonstrates, how it
//! is built, and what it deliberately does not do. Kept there rather than duplicated
//! here, so the two cannot drift apart.

use std::sync::Mutex;

use polarstrike_agentic::context::TranscriptWindow;
use polarstrike_agentic::prelude::*;
use polarstrike_agentic::tool::tool_async_trait;

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let registry = ToolRegistry::new();
    let protocol = JsonProtocol::new(TextAnswer::new());
    let system = format!(
        "You are the observatory's night-shift assistant. Answer briefly.\n{}",
        protocol.instructions(&registry.catalog())
    );

    // One scripted reply per conversation turn, in the raw protocol shape the session
    // stores for assistant turns.
    let provider = Scripted::new(vec![
        r#"{"action":"conclude","answer":"Good evening, Freyja. Noted: you run the night shift."}"#,
        r#"{"action":"conclude","answer":"Logged. The dome drift is benign; watch the mount firmware notice."}"#,
        r#"{"action":"conclude","answer":"You are Freyja, and you run the night shift at the observatory."}"#,
    ]);
    let caller = Caller::new("chat-history-1");
    let recorder = InMemoryRecorder::new();

    // The window's budget is deliberately tiny so the demo compacts: the first two
    // messages (contract + opening turn) are pinned, the newest two stay verbatim, and
    // the middle is eligible to be dropped whole.
    let window = TranscriptWindow::default()
        .with_char_budget(1_500)
        .with_keep_recent(2);
    // Each turn is a fresh session under a fresh default `Bounds` envelope: the budgets
    // bound ONE run, and nothing here bounds the conversation as a whole. The driver
    // owns the cross-turn ceiling, in production, accumulate `outcome.usage()` across
    // turns and tighten `SessionConfig::with_bounds` (or stop) as the conversation spends.
    let runner = Runner::new(
        &provider,
        &registry,
        ChatParams::new("scripted"),
        RunContext::new(&caller, &recorder),
    )
    .with_context_strategy(&window);

    // The REPL: in a real chatbot these arrive from the user; scripting them keeps the
    // example deterministic and offline. The long paste in turn two is what blows the
    // window's budget and forces a compaction pass before turn three's model call.
    let log_paste = format!(
        "Also, here is tonight's raw sensor log so you have it: {}",
        "DOME-SENSOR warn drift=0.03; MOUNT-FW notice pending; ".repeat(24)
    );
    let user_turns = vec![
        "My name is Freyja and I run the night shift at the observatory.".to_string(),
        log_paste,
        "Remind me, who am I, and what do I run?".to_string(),
    ];

    // The driver owns the transcript. The system contract goes in once, up front; the
    // first user turn lands at index 1, inside the window's pinned head.
    let mut transcript = vec![Message::system(system)];
    for user_turn in user_turns {
        println!("you : {}", preview(&user_turn));
        transcript.push(Message::user(user_turn));
        let mut session = AgenticSession::new(
            SessionConfig::new(JsonProtocol::new(TextAnswer::new())),
            transcript,
        );
        match runner.run(&mut session).await {
            RunOutcome::Finished { output, .. } => println!("bot : {output}\n"),
            RunOutcome::Stopped { reason, .. } => println!("bot : (stopped honestly: {reason})\n"),
            RunOutcome::Failed { error, .. } => println!("bot : (failed: {error})\n"),
        }
        // Carry forward what the session itself accumulated, raw protocol-JSON assistant
        // turns and all. Re-injecting the VALIDATED answer as a bare-prose assistant turn
        // would few-shot the model into the exact shape the protocol rejects; the
        // session's own history is the one the next run must see.
        transcript = session.messages().to_vec();
    }

    println!("final transcript ({} message(s)):", transcript.len());
    for message in &transcript {
        println!("  [{:?}] {}", message.role, preview(&message.content));
    }
    let pinned = transcript
        .iter()
        .take(2)
        .any(|m| m.content.contains("Freyja"));
    let compacted = transcript
        .iter()
        .any(|m| m.content.starts_with("[transcript compacted"));
    println!("\npinned opening turn survived every pass : {pinned}");
    println!("window dropped the middle with a marker : {compacted}");
}

/// One display line per message, cut on a character boundary so a multi-byte character
/// is never split.
fn preview(text: &str) -> String {
    match text.char_indices().nth(72) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text.to_string(),
    }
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
        Ok(ChatReply::new(replies.remove(0).to_string()).with_usage(10, 5))
    }
}
