//! Multi-realm RAG for a SaaS product: one shared index, and a realm's question can only ever
//! retrieve that realm's own documents, with every retrieved passage citable back to the
//! exact character range of the file it was cut from.
//!
//! Run it: `cargo run --features "client" --example multi_realm_rag`
//!
//! **Full explanation: `examples/multi_realm_rag/README.md`**, what this demonstrates, how it
//! is built, and what it deliberately does not do. Kept there rather than duplicated
//! here, so the two cannot drift apart.

use std::sync::Mutex;

use polarstrike_agentic::content::chunk_text_indexed;
use polarstrike_agentic::prelude::*;
use polarstrike_agentic::retriever::RetrievalFilter;
use polarstrike_agentic::tool::tool_async_trait;
use serde_json::{Value, json};

/// The query every check in this example runs, so the scoping is the only variable.
const QUERY: &str = "refund window days";

/// A realm's source file, held whole so a citation's offsets can be resolved back against
/// the exact text that was chunked.
struct SourceDocument {
    realm: &'static str,
    name: &'static str,
    body: &'static str,
}

/// The two realms' policy files. In a real product these arrive from object storage, one
/// prefix per realm; the isolation problem is identical once they share an index.
const SOURCES: [SourceDocument; 2] = [
    SourceDocument {
        realm: "acme",
        name: "support-policy.md",
        body: "Acme Robotics support policy. Refunds are accepted within 30 days of the \
               invoice date, no questions asked. A refund window extension requires written \
               approval from the account owner. Priority support answers within 4 business \
               hours.",
    },
    SourceDocument {
        realm: "globex",
        name: "support-policy.md",
        body: "Globex Chemical support policy. Refunds are accepted within 7 days of the \
               invoice date and require a returned-goods number. The refund window is not \
               extendable. Standard support answers within 2 business days.",
    },
];

/// One indexed passage: the chunk text plus the `[start, end)` character range it occupies
/// in its source file, the pair that makes a retrieved sentence citable instead of merely
/// quotable.
struct Passage {
    id: String,
    realm: &'static str,
    document: &'static str,
    text: String,
    start: usize,
    end: usize,
    /// What a `RetrievalFilter` matches against. Here it is the realm id and nothing else;
    /// a corpus with richer scoping (classification, product area) adds those tags here.
    tags: Vec<String>,
}

/// The shared index: both realms' passages in one store, kept apart by the filter rather
/// than by separate deployments.
struct RealmCorpus {
    passages: Vec<Passage>,
}

impl RealmCorpus {
    /// Chunk every source file and record where each chunk came from.
    fn ingest(sources: &[SourceDocument]) -> Self {
        let mut passages = Vec::new();
        for source in sources {
            // `chunk_text` would return the same strings with no way to point back at the
            // file; the indexed form carries the offsets a citation needs.
            for chunk in chunk_text_indexed(source.body, 120, 20) {
                passages.push(Passage {
                    id: format!(
                        "{}/{}#chars={}-{}",
                        source.realm, source.name, chunk.start, chunk.end
                    ),
                    realm: source.realm,
                    document: source.name,
                    text: chunk.text,
                    start: chunk.start,
                    end: chunk.end,
                    tags: vec![source.realm.to_string()],
                });
            }
        }
        Self { passages }
    }

    /// Rank by how many query words a passage carries. Deterministic on purpose, so this
    /// example prints the same thing on every machine; a real index ranks by vector
    /// similarity and the scoping below is unchanged.
    fn ranked(&self, query: &str, k: usize, required_tags: &[String]) -> Vec<Document> {
        let needles: Vec<String> = query
            .to_lowercase()
            .split_whitespace()
            .map(str::to_string)
            .collect();
        let mut hits: Vec<(usize, &Passage)> = self
            .passages
            .iter()
            // The restriction is applied while SELECTING, not by trimming the answer
            // afterwards: a post-hoc trim has already read the other realm's rows.
            .filter(|passage| {
                required_tags
                    .iter()
                    .all(|tag| passage.tags.iter().any(|owned| owned == tag))
            })
            .map(|passage| {
                let haystack = passage.text.to_lowercase();
                let score = needles
                    .iter()
                    .filter(|needle| haystack.contains(needle.as_str()))
                    .count();
                (score, passage)
            })
            .filter(|(score, _)| *score > 0)
            .collect();
        // Highest score first. A stable sort keeps source order as the tie-break, so the
        // output is reproducible; `Reverse` expresses the descending order as a key rather
        // than as a hand-written comparator.
        hits.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        hits.into_iter()
            .take(k)
            .map(|(score, passage)| Document {
                id: passage.id.clone(),
                text: passage.text.clone(),
                score: score as f32,
                metadata: json!({
                    "realm": passage.realm,
                    "document": passage.document,
                    "start": passage.start,
                    "end": passage.end,
                }),
            })
            .collect()
    }

    /// Resolve a retrieved passage id back to a quotation lifted from its source file by
    /// the chunk's offsets. This is what makes the citation *checkable*: the quote is
    /// rebuilt from the file, not copied from whatever the model said it read.
    fn cite(&self, id: &str, sources: &[SourceDocument]) -> Option<(&Passage, String)> {
        let passage = self.passages.iter().find(|passage| passage.id == id)?;
        let source = sources
            .iter()
            .find(|source| source.realm == passage.realm && source.name == passage.document)?;
        let quoted: String = source
            .body
            .chars()
            .skip(passage.start)
            .take(passage.end - passage.start)
            .collect();
        Some((passage, quoted))
    }
}

#[tool_async_trait]
impl Retriever for RealmCorpus {
    async fn retrieve(&self, query: &str, k: usize) -> Result<Vec<Document>, RetrieverError> {
        // Unrestricted by construction, correct only for a corpus every caller may read.
        Ok(self.ranked(query, k, &[]))
    }

    async fn retrieve_filtered(
        &self,
        query: &str,
        k: usize,
        filter: &RetrievalFilter,
    ) -> Result<Vec<Document>, RetrieverError> {
        // Implementing this at all is what lets a scoped tool serve this corpus; a backend
        // that leaves it unimplemented refuses instead (see `LegacyIndex` below).
        // `scoped_by_realm` never sends an empty tag set, so isolation cannot be reached
        // through the empty-filter case.
        Ok(self.ranked(query, k, &filter.tags))
    }
}

/// A search index from before the product grew realms: it can rank, but it stores no
/// document owner, so it has no way to honor a filter.
///
/// It therefore does **not** implement `retrieve_filtered`, and the trait's fail-closed
/// default takes over: a filtered call is refused rather than quietly answered unfiltered.
struct LegacyIndex(Vec<Document>);

#[tool_async_trait]
impl Retriever for LegacyIndex {
    async fn retrieve(&self, _query: &str, k: usize) -> Result<Vec<Document>, RetrieverError> {
        Ok(self.0.iter().take(k).cloned().collect())
    }
}

/// A "model": scripted replies, so the example runs with zero network.
struct Scripted(Mutex<Vec<&'static str>>);

#[tool_async_trait]
impl Provider for Scripted {
    async fn chat(
        &self,
        _params: &ChatParams,
        _messages: &[Message],
    ) -> Result<ChatReply, ProviderError> {
        let mut replies = self
            .0
            .lock()
            .expect("the scripted reply queue is only touched by this single-threaded run");
        if replies.is_empty() {
            return Err(ProviderError::Transport("script exhausted".into()));
        }
        Ok(ChatReply::new(replies.remove(0).to_string()).with_usage(40, 20))
    }
}

/// The passage ids a run actually retrieved, read out of the durable audit trail rather
/// than out of the model's prose.
fn retrieved_ids(steps: &[StepRecord]) -> Vec<String> {
    steps
        .iter()
        .filter(|step| step.kind == StepKind::Invoke)
        .filter_map(|step| step.evidence.clone())
        .filter_map(|evidence| evidence.get("items").and_then(Value::as_array).cloned())
        .flatten()
        .filter_map(|item| item.get("id").and_then(Value::as_str).map(str::to_string))
        .collect()
}

/// One line describing what a retrieval returned, how many passages, and whose.
fn summarize(result: &Value) -> String {
    let items: Vec<Value> = result
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut realms: Vec<&str> = items
        .iter()
        .filter_map(|item| item.get("id").and_then(Value::as_str))
        .filter_map(|id| id.split('/').next())
        .collect();
    realms.sort_unstable();
    realms.dedup();
    format!("{} passage(s) from [{}]", items.len(), realms.join(", "))
}

/// Dispatch the retrieval tool exactly as the loop would, but without a model in the way,
/// so what comes back is the boundary's behavior and nothing else.
async fn ask_index(registry: &ToolRegistry, caller: &Caller) -> String {
    match registry
        .dispatch("retrieve", &json!({ "query": QUERY, "k": 4 }), caller)
        .await
    {
        Ok(result) => summarize(&result),
        Err(error) => format!("REFUSED, {error}"),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let index = RealmCorpus::ingest(&SOURCES);

    println!("== ingest: two realms, one shared index ==");
    for source in &SOURCES {
        let count = index
            .passages
            .iter()
            .filter(|passage| passage.realm == source.realm)
            .count();
        println!(
            "  {:<7} {:<18} {count} passage(s)",
            source.realm, source.name
        );
    }
    if let Some(first) = index.passages.first() {
        println!("  a passage id IS the citation: {}", first.id);
    }

    println!();
    println!("== run: realm `acme` asks about the refund window ==");
    let provider = Scripted(Mutex::new(vec![
        r#"{"action":"tool","tool":"retrieve","input":{"query":"refund window days","k":2}}"#,
        r#"{"action":"conclude","answer":"Your refund window is 30 days from the invoice date; extending it needs written approval from the account owner (support-policy.md)."}"#,
    ]));
    // The realm lives on the Caller, the consumer's authority, resolved from the session
    // that made the request. The model never sees it and cannot write it.
    let caller = Caller::new("run-acme-1").with_realm("acme");
    let recorder = InMemoryRecorder::new();
    let outcome = AgenticBuilder::text(
        &provider,
        ChatParams::new("scripted"),
        RunContext::new(&caller, &recorder),
    )
    .instructions(
        "Answer only from the retrieved passages, and name the document you used. \
         Retrieve before you answer.",
    )
    // `.scoped_by_realm()` is the whole isolation guarantee. Without it this identical
    // wiring serves every caller the whole index, see the last line of the next section.
    .tool(RetrievalTool::new(RealmCorpus::ingest(&SOURCES)).scoped_by_realm())
    .ask("How long is our refund window?")
    .await;

    match outcome {
        RunOutcome::Finished { output, usage, .. } => {
            println!("  answer      : {output}");
            println!(
                "  cost        : {} model round(s), {} retrieval(s)",
                usage.model_rounds, usage.tool_invocations
            );
        }
        RunOutcome::Stopped { reason, .. } => println!("  stopped honestly: {reason}"),
        RunOutcome::Failed { error, .. } => println!("  failed: {error}"),
    }

    let steps = recorder.steps();
    for id in retrieved_ids(&steps) {
        match index.cite(&id, &SOURCES) {
            Some((passage, quoted)) => {
                println!(
                    "  citation    : {}/{} chars [{}, {})",
                    passage.realm, passage.document, passage.start, passage.end
                );
                println!("                \"{}\"", quoted.trim());
                // The quote above was rebuilt from the source file by those offsets. If it
                // matches the indexed passage, the citation points at real text.
                println!(
                    "                offsets reproduce the indexed passage: {}",
                    quoted == passage.text
                );
            }
            None => println!("  citation    : {id} is not a passage in this index"),
        }
    }

    // The proof is the recorded evidence, not the model's summary of it.
    let trail = serde_json::to_string(&steps).expect("step records are plain serializable data");
    let leaked: Vec<&str> = ["Globex", "7 days"]
        .into_iter()
        .filter(|marker| trail.contains(marker))
        .collect();
    println!(
        "  isolation   : globex markers in acme's audit trail: {}",
        if leaked.is_empty() {
            "none".to_string()
        } else {
            format!("LEAK, {leaked:?}")
        }
    );

    println!();
    println!("== the boundary, checked without a model in the loop ==");
    let scoped = ToolRegistry::new()
        .register(RetrievalTool::new(RealmCorpus::ingest(&SOURCES)).scoped_by_realm());
    let acme = Caller::new("check-acme").with_realm("acme");
    let globex = Caller::new("check-globex").with_realm("globex");
    println!(
        "  caller acme         : {}",
        ask_index(&scoped, &acme).await
    );
    println!(
        "  caller globex       : {}",
        ask_index(&scoped, &globex).await
    );

    // Fail-closed, half one: the run carries no realm. Answering from the whole index
    // would be exactly the unscoped read the flag exists to prevent.
    let anonymous = Caller::new("check-unscoped");
    println!(
        "  run with no realm   : {}",
        ask_index(&scoped, &anonymous).await
    );

    // Fail-closed, half two: the backend cannot filter. `Retriever::retrieve_filtered`
    // defaults to a refusal rather than delegating to the unfiltered read, a delegation
    // would advertise realm isolation while serving everyone the whole index.
    let legacy = ToolRegistry::new().register(
        RetrievalTool::new(LegacyIndex(vec![Document::new(
            "legacy-1",
            "Refunds are accepted within 30 days of the invoice date.",
        )]))
        .scoped_by_realm(),
    );
    println!(
        "  index cannot filter : {}",
        ask_index(&legacy, &acme).await
    );

    // The contrast, so the mistake is recognizable in review: the same corpus behind a tool
    // that was never scoped hands an acme caller both realms' passages.
    let unscoped = ToolRegistry::new().register(RetrievalTool::new(RealmCorpus::ingest(&SOURCES)));
    println!(
        "  same tool UNSCOPED  : {}   <- what .scoped_by_realm() overrides",
        ask_index(&unscoped, &acme).await
    );

    // Asserted, because "isolated" is the one word here nobody should take on trust. Each
    // answer is re-derived rather than reusing a printed string, so the assertions describe
    // the tools and not the formatting above them.
    let acme_answer = ask_index(&scoped, &acme).await;
    let globex_answer = ask_index(&scoped, &globex).await;
    assert_ne!(
        acme_answer, globex_answer,
        "two realms asking the same question of the same index must not get the same passage"
    );
    assert!(
        !acme_answer.contains("globex") && !globex_answer.contains("acme"),
        "neither realm's answer may carry the other's material"
    );
    for (label, answer) in [
        (
            "no realm on the caller",
            ask_index(&scoped, &anonymous).await,
        ),
        ("backend cannot filter", ask_index(&legacy, &acme).await),
    ] {
        assert!(
            answer.to_lowercase().contains("refused"),
            "{label}: fail-closed must refuse, got {answer:?}"
        );
        assert!(
            !answer.contains("passage(s)"),
            "{label}: a refusal must not also serve passages"
        );
    }
    // And the contrast that makes the point legible: unscoped, the same corpus leaks.
    assert_ne!(
        ask_index(&unscoped, &acme).await,
        acme_answer,
        "the unscoped tool must visibly differ, if it did not, `.scoped_by_realm()` would \
         be proving nothing and this example would be theatre"
    );

    println!();
    println!(
        "Proven: the realm filter came from the run's Caller and never from model-written \
         input, each retrieved passage cites the character range it was cut from, and both \
         fail-closed paths, no realm, no filtering, refuse instead of answering unfiltered."
    );
}
