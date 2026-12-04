//! Split / relay execution, the framework's most unusual property. The reasoning loop is a
//! **sans-IO state machine**, so the model calls can happen *anywhere*: a central authority
//! owns the prompt, tools, validation, budgets, and audit trail, while inference runs on a
//! remote (even air-gapped) worker. The session's `feed_*` calls **are** the relay protocol.
//!
//! Run it: `cargo run --features "client" --example split_relay`
//!
//! **Full explanation: `examples/split_relay/README.md`**, what this demonstrates, how it
//! is built, and what it deliberately does not do. Kept there rather than duplicated
//! here, so the two cannot drift apart.

use polarstrike_agentic::prelude::*;
use serde_json::Value;

struct AnswerSpec;
impl FinishSpec for AnswerSpec {
    type Output = String;
    fn contract(&self) -> String {
        "\"answer\":\"<one word>\"".to_string()
    }
    fn validate(&self, value: &Value) -> Result<String, String> {
        value
            .get("answer")
            .and_then(Value::as_str)
            .map(str::to_string)
            // The reason names the missing contract term and never echoes a
            // model-supplied value, it lands in a trusted, unfenced repair instruction.
            .ok_or_else(|| "the finish object must carry a string `answer` field".to_string())
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    // The CENTRAL authority builds the session: it owns the contract, the bounds, and the
    // audit trail. Inference is the only thing that leaves the building.
    let mut session = AgenticSession::new(
        SessionConfig::new(JsonProtocol::new(AnswerSpec)),
        vec![
            Message::system("You answer in one word."),
            Message::user("What is the capital of France?"),
        ],
    );

    let mut turn = session.start();
    loop {
        match turn {
            Turn::CallModel => {
                // `session.messages()` is exactly what you'd serialize and send to a remote
                // inference worker; the reply is exactly what it sends back.
                let reply = remote_infer(session.messages());
                turn = session
                    .feed_model_reply(ModelReply::new(&reply, 0, 0))
                    .expect("driver sequencing");
            }
            Turn::Finished { output } => {
                println!("answer: {output}");
                break;
            }
            Turn::Stopped { reason } => {
                println!("stopped honestly: {reason}");
                break;
            }
            Turn::RunTools { .. } => unreachable!("this demo registers no tools"),
        }
    }
}

/// Stands in for a remote inference call. In production this is an HTTP request to a worker
/// (or a job on a queue), the session neither knows nor cares where or when it ran.
fn remote_infer(_transcript: &[Message]) -> String {
    r#"{"action":"conclude","answer":"Paris"}"#.to_string()
}
