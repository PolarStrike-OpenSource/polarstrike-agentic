//! RAG, retrieval-augmented generation, with the retrieved documents kept firmly on the
//! **data** side of the trust boundary: a `RetrievalTool` returns them as tool evidence, which
//! the session fences as untrusted before the model ever sees them. Indirect prompt injection
//! in a poisoned document therefore arrives as data, not instructions.
//!
//! Run it: `cargo run --features "client" --example rag_run`
//!
//! **Full explanation: `examples/rag_run/README.md`**, what this demonstrates, how it
//! is built, and what it deliberately does not do. Kept there rather than duplicated
//! here, so the two cannot drift apart.

use std::sync::Mutex;

use polarstrike_agentic::prelude::*;
use polarstrike_agentic::tool::tool_async_trait;

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let provider = Scripted::new(vec![
        // First the run retrieves context, then it concludes from the fenced documents.
        r#"{"action":"tool","tool":"retrieve","input":{"query":"rust memory model","k":2}}"#,
        r#"{"action":"conclude","answer":"Rust frees memory deterministically through ownership and borrowing; it has no garbage collector."}"#,
    ]);

    let retriever = Corpus(vec![
        Document::new("doc-1", "Rust has no garbage collector."),
        Document::new(
            "doc-2",
            "Ownership and borrowing free memory deterministically at end of scope.",
        ),
    ]);

    let caller = Caller::new("rag-run-1");
    let recorder = InMemoryRecorder::new();
    let outcome = AgenticBuilder::text(
        &provider,
        ChatParams::new("demo-model"),
        RunContext::new(&caller, &recorder),
    )
    .instructions("Answer using ONLY the retrieved documents. Retrieve before you answer.")
    .tool(RetrievalTool::new(retriever))
    .ask("How does Rust manage memory?")
    .await;

    match outcome {
        RunOutcome::Finished { output, usage, .. } => {
            println!("answer: {output}");
            println!(
                "({} model round(s), {} tool call(s))",
                usage.model_rounds, usage.tool_invocations
            );
        }
        RunOutcome::Stopped { reason, .. } => println!("stopped honestly: {reason}"),
        RunOutcome::Failed { error, .. } => println!("failed: {error}"),
    }
}

/// A trivial in-memory retriever. A real one embeds the query and searches a vector store.
struct Corpus(Vec<Document>);

#[tool_async_trait]
impl Retriever for Corpus {
    async fn retrieve(&self, _query: &str, k: usize) -> Result<Vec<Document>, RetrieverError> {
        Ok(self.0.iter().take(k).cloned().collect())
    }
}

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
