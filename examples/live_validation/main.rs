//! LIVE validation against a real local Ollama. This is NOT offline. It exercises the
//! framework end-to-end against real models to close the "only validated with scripted
//! providers" gap: 1. a real tool-using session loop (OpenAI-compat wire → real model → tool →
//! conclusion), 2. real SSE token streaming, 3. real embeddings + semantic recall (the RAG
//! substrate), 4. the graph runtime driving a real `AgenticNode`.
//!
//! Run it: `cargo run --features "client" --example live_validation`
//!
//! **Full explanation: `examples/live_validation/README.md`**, what this demonstrates, how it
//! is built, and what it deliberately does not do. Kept there rather than duplicated
//! here, so the two cannot drift apart.

use std::sync::Arc;

use polarstrike_agentic::prelude::*;
use polarstrike_agentic::tool::tool_async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const OLLAMA: &str = "http://127.0.0.1:11434/v1";
const CHAT_MODEL: &str = "granite4.1:3b";
const EMBED_MODEL: &str = "nomic-embed-text";

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let provider = OpenAiCompat::new(OLLAMA, None);

    // ---- 1. A real tool-using session loop ----
    println!("== 1. Tool-using session loop  (real model: {CHAT_MODEL}) ==");
    let caller = Caller::new("live-validation-1");
    let recorder = InMemoryRecorder::new();
    let outcome = AgenticBuilder::text(
        &provider,
        ChatParams::new(CHAT_MODEL),
        RunContext::new(&caller, &recorder),
    )
    .instructions(
        "You answer with facts obtained from tools. Call population_of for the city, \
             then conclude with just the number.",
    )
    .tool(Population)
    .ask("What is the population of Paris? Use the tool, then answer.")
    .await;
    match &outcome {
        RunOutcome::Finished { output, usage, .. } => {
            println!("   FINISHED → {output}");
            println!(
                "   usage: {} model round(s), {} tool call(s)",
                usage.model_rounds, usage.tool_invocations
            );
        }
        RunOutcome::Stopped { reason, usage, .. } => {
            println!(
                "   STOPPED (honest, not fabricated): {reason}  [{} rounds]",
                usage.model_rounds
            );
        }
        RunOutcome::Failed { error, .. } => println!("   FAILED: {error}"),
    }
    println!("   audit trail ({} real steps):", recorder.steps().len());
    for step in recorder.steps() {
        println!(
            "     #{} [{:?}] {}",
            step.seq,
            step.kind,
            step.note.as_deref().unwrap_or(step.title.as_str())
        );
    }

    // ---- 2. Real SSE token streaming ----
    println!("\n== 2. SSE streaming  (real deltas from {CHAT_MODEL}) ==");
    let mut deltas = 0usize;
    print!("   live stream: ");
    let streamed = provider
        .chat_streamed(
            &ChatParams::new(CHAT_MODEL),
            &[Message::user(
                "Reply with exactly these two words: STREAMING WORKS",
            )],
            &mut |delta: &str| {
                deltas += 1;
                print!("{delta}");
            },
        )
        .await;
    println!();
    match streamed {
        Ok(reply) => println!(
            "   OK, {deltas} incremental delta callback(s); {} completion tokens reported",
            reply.completion_tokens
        ),
        Err(error) => println!("   FAILED: {error}"),
    }

    // ---- 3. Real embeddings + semantic recall ----
    println!("\n== 3. Embeddings + semantic recall  (real model: {EMBED_MODEL}) ==");
    let embedder = OpenAiCompatEmbeddings::new(OLLAMA, None, EMBED_MODEL);
    let memory = VectorMemory::new(embedder);
    let facts = [
        "phishing emails harvest user credentials",
        "the database backup runs nightly at 02:00",
        "TLS certificates rotate every 90 days",
    ];
    let mut ingested = 0usize;
    for fact in facts {
        match memory.remember(MemoryRecord::new(fact)).await {
            Ok(()) => ingested += 1,
            Err(error) => println!("   remember FAILED: {error}"),
        }
    }
    println!("   ingested {ingested} facts (each embedded live)");
    match memory.recall("how do attackers steal passwords", 1).await {
        Ok(hits) if !hits.is_empty() => {
            println!("   query 'how do attackers steal passwords' → best semantic match:");
            println!("     \"{}\"", hits[0].text);
        }
        Ok(_) => println!("   no matches above the score floor"),
        Err(error) => println!("   recall FAILED: {error}"),
    }

    // ---- 4. The graph runtime driving a real AgenticNode ----
    println!("\n== 4. Graph runtime driving a real AgenticNode ==");
    let provider_arc: Arc<dyn Provider> = Arc::new(OpenAiCompat::new(OLLAMA, None));
    let node = AgenticNode::new(
        "answer",
        provider_arc,
        ChatParams::new(CHAT_MODEL),
        TextAnswer::new(),
        |s: &Qa| s.question.clone(),
        |outcome, _s: &Qa| match outcome {
            RunOutcome::Finished { output, .. } => output,
            RunOutcome::Stopped { reason, .. } => format!("(stopped: {reason})"),
            RunOutcome::Failed { error, .. } => format!("(failed: {error})"),
        },
    )
    .instructions_text("Answer in one short sentence.");
    let graph = Graph::builder()
        .node(node)
        .entry("answer")
        .edge("answer", END)
        .build()
        .expect("valid graph");
    let mut session = GraphSession::new(
        &graph,
        GraphBounds::default(),
        Qa {
            question: "In one sentence, what does Rust's ownership model guarantee?".into(),
            answer: String::new(),
        },
    );
    match GraphRunner::new().run(&mut session).await {
        GraphOutcome::Finished { state } => println!("   GRAPH FINISHED → {}", state.answer),
        other => println!("   {other:?}"),
    }

    println!("\n== live validation complete ==");
}

/// A tiny tool the model must call to get the number.
struct Population;

#[tool_async_trait]
impl Tool for Population {
    fn name(&self) -> &str {
        "population_of"
    }
    fn catalog_line(&self) -> String {
        "population_of {\"city\": \"<name>\"} → the city's population as a number".into()
    }
    async fn invoke(&self, input: &Value, _context: &ToolContext<'_>) -> Result<Value, ToolError> {
        let city = input
            .get("city")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let population = match city.to_lowercase() {
            c if c.contains("paris") => 2_100_000,
            c if c.contains("london") => 8_900_000,
            c if c.contains("tokyo") => 13_900_000,
            _ => 1_000_000,
        };
        Ok(json!({ "city": city, "population": population }))
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Qa {
    question: String,
    answer: String,
}

impl GraphState for Qa {
    type Update = String;
    fn apply(&mut self, update: String) {
        self.answer = update;
    }
}
