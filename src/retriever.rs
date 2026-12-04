//! Retrieval for RAG: fetch reference documents for a query and hand them to a session as
//! **fenced, untrusted evidence**.
//!
//! Retrieval-augmented generation is powerful and dangerous in equal measure: the documents
//! you inject are exactly the channel an attacker uses for indirect prompt injection. This
//! module keeps the augmentation firmly on the *data* side of the trust boundary, a
//! [`RetrievalTool`] returns documents as tool evidence, which the session fences before
//! they ever reach the model. RAG here is retrieval-augmented, not retrieval-*controlled*.
//!
//! Multi-realm corpora stay isolated the same way: [`Retriever::retrieve_filtered`] is
//! fail-closed (a backend that cannot filter refuses rather than answering unfiltered), and
//! [`RetrievalTool::scoped_by_realm`] turns the calling run's realm, never anything the
//! model wrote, into that filter.

use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;

/// The `async_trait` attribute macro, re-exported beside [`Retriever`] so a RAG backend can
/// be written with `#[polarstrike_agentic::retriever::retriever_async_trait]` and no direct
/// `async-trait` dependency, the same convention as
/// [`tool_async_trait`](crate::tool::tool_async_trait).
pub use async_trait::async_trait as retriever_async_trait;

use crate::memory::{MemoryRecord, MemoryStore};
use crate::tool::{Tool, ToolContext, ToolError};

/// One retrieved document.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Document {
    /// A stable identifier (a URL, a chunk id), useful for citations.
    pub id: String,
    /// The document text handed to the model (already chunked to a sensible size).
    pub text: String,
    /// The relevance score, when the backend provides one (`0.0` otherwise).
    pub score: f32,
    /// Arbitrary consumer metadata (source, tags, offsets).
    pub metadata: Value,
}

impl Document {
    /// A document with an id and text (score `0.0`, no metadata).
    pub fn new(id: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            text: text.into(),
            score: 0.0,
            metadata: Value::Null,
        }
    }
}

/// A retrieval failure.
///
/// The payload is private so the message can gain structure later without a breaking
/// change: construct with [`msg`](RetrieverError::msg), read through
/// [`message`](RetrieverError::message) or `Display` (which adds the layer-naming prefix).
#[derive(Debug, Error)]
#[error("retriever failure: {0}")]
pub struct RetrieverError(String);

impl RetrieverError {
    /// A failure with the given message.
    pub fn msg(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    /// The failure message, without the `Display` prefix.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.0
    }
}

/// A constraint on which documents retrieval may return, the channel through which a
/// caller's authority (a realm, a category) reaches the backend as a server-side
/// restriction rather than a post-hoc trim.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetrievalFilter {
    /// Tags a document must **all** carry to be returned (conjunctive, exact match).
    pub tags: Vec<String>,
}

impl RetrievalFilter {
    /// A filter requiring every one of `tags` on each returned document.
    pub fn requiring_tags(tags: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            tags: tags.into_iter().map(Into::into).collect(),
        }
    }
}

/// A source of documents for RAG. Back it with a vector database, a search index, a
/// filesystem, anything. The framework treats everything it returns as untrusted.
#[async_trait]
pub trait Retriever: Send + Sync {
    /// The `k` most relevant documents for `query`, best first.
    ///
    /// # Errors
    ///
    /// [`RetrieverError`] when retrieval fails (backend down, bad query).
    async fn retrieve(&self, query: &str, k: usize) -> Result<Vec<Document>, RetrieverError>;

    /// The `k` most relevant documents for `query` that satisfy `filter`, best first.
    ///
    /// The default **refuses** instead of delegating to [`retrieve`](Retriever::retrieve):
    /// a filter is a security boundary (tenancy, classification), and a backend that
    /// silently ignored one would hand every caller the whole corpus while the call site
    /// believes scoping is in force, the exact cross-realm leak filtering exists to
    /// prevent. A backend that can restrict by tag overrides this; one that cannot stays
    /// fail-closed. An empty filter is still a filtered call, an unrestricted read is
    /// spelled [`retrieve`](Retriever::retrieve).
    ///
    /// # Errors
    ///
    /// [`RetrieverError`] when retrieval fails, and always from the default
    /// implementation (`filtering unsupported by this retriever`).
    async fn retrieve_filtered(
        &self,
        query: &str,
        k: usize,
        filter: &RetrievalFilter,
    ) -> Result<Vec<Document>, RetrieverError> {
        let _ = (query, k, filter);
        Err(RetrieverError::msg(
            "filtering unsupported by this retriever",
        ))
    }
}

/// Adapts any [`MemoryStore`] into a [`Retriever`], so semantic memory
/// ([`VectorMemory`](crate::memory::VectorMemory)) or a keyword store doubles as a RAG
/// backend.
pub struct MemoryRetriever {
    store: Arc<dyn MemoryStore>,
}

impl MemoryRetriever {
    /// A retriever over `store`.
    pub fn new(store: Arc<dyn MemoryStore>) -> Self {
        Self { store }
    }
}

impl std::fmt::Debug for MemoryRetriever {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryRetriever").finish_non_exhaustive()
    }
}

// One mapping for both retrieval paths, so a citation id means the same thing filtered or
// not: `mem-{index}` tracks RANK within the returned view, and the tags ride along as
// metadata so a consumer can show the scope a document came from.
fn documents_from_records(records: Vec<MemoryRecord>) -> Vec<Document> {
    records
        .into_iter()
        .enumerate()
        .map(|(index, record)| Document {
            id: format!("mem-{index}"),
            text: record.text,
            score: 0.0,
            metadata: json!({ "tags": record.tags }),
        })
        .collect()
}

#[async_trait]
impl Retriever for MemoryRetriever {
    async fn retrieve(&self, query: &str, k: usize) -> Result<Vec<Document>, RetrieverError> {
        let records = self
            .store
            .recall(query, k)
            .await
            .map_err(|error| RetrieverError::msg(error.to_string()))?;
        Ok(documents_from_records(records))
    }

    async fn retrieve_filtered(
        &self,
        query: &str,
        k: usize,
        filter: &RetrievalFilter,
    ) -> Result<Vec<Document>, RetrieverError> {
        let records = self
            .store
            .recall_filtered(query, k, &filter.tags)
            .await
            .map_err(|error| RetrieverError::msg(error.to_string()))?;
        Ok(documents_from_records(records))
    }
}

/// A [`Retriever`] exposed to a session as an allow-listed tool: the model asks for context,
/// the retrieved documents come back as tool evidence, **fenced and untrusted** like
/// everything else the model reads. Registering one turns any run into a RAG run.
pub struct RetrievalTool<R: Retriever> {
    retriever: R,
    name: String,
    catalog: String,
    default_k: usize,
    realm_scoped: bool,
}

impl<R: Retriever> RetrievalTool<R> {
    /// A retrieval tool over `retriever` (default name `retrieve`).
    pub fn new(retriever: R) -> Self {
        Self {
            retriever,
            name: "retrieve".to_string(),
            catalog: "retrieve {\"query\": \"<what to look up>\", \"k\": <1-20, default 4>} → \
                      the most relevant reference documents for the query"
                .to_string(),
            default_k: 4,
            realm_scoped: false,
        }
    }

    /// Override the tool name and catalog line.
    #[must_use]
    pub fn with_identity(mut self, name: impl Into<String>, catalog: impl Into<String>) -> Self {
        self.name = name.into();
        self.catalog = catalog.into();
        self
    }

    /// Scope every retrieval to the calling run's realm: the realm on
    /// [`crate::tool::ToolContext`], the trusted side of the boundary, never
    /// the model's input JSON, becomes a required document tag via
    /// [`Retriever::retrieve_filtered`].
    ///
    /// This is an explicit opt-in because it binds two namespaces the framework cannot
    /// conflate for you: it isolates only a corpus whose documents are tagged with the
    /// literal realm id (as [`MemoryRetriever`] over realm-tagged records is). Scoped,
    /// the tool fails closed twice over: a run carrying no realm is refused, and a
    /// retriever that cannot filter refuses through the
    /// [`retrieve_filtered`](Retriever::retrieve_filtered) default. Left unscoped, the
    /// tool serves the whole corpus to every caller, correct for a shared reference
    /// corpus, a cross-realm leak for a multi-realm one.
    #[must_use]
    pub fn scoped_by_realm(mut self) -> Self {
        self.realm_scoped = true;
        self
    }
}

impl<R: Retriever> std::fmt::Debug for RetrievalTool<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RetrievalTool")
            .field("name", &self.name)
            .field("default_k", &self.default_k)
            .field("realm_scoped", &self.realm_scoped)
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl<R: Retriever> Tool for RetrievalTool<R> {
    fn name(&self) -> &str {
        &self.name
    }

    fn catalog_line(&self) -> String {
        self.catalog.clone()
    }

    async fn invoke(&self, input: &Value, context: &ToolContext<'_>) -> Result<Value, ToolError> {
        let query = input
            .get("query")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .ok_or_else(|| ToolError::msg("retrieve needs a non-empty `query`"))?;
        let k = input
            .get("k")
            .and_then(Value::as_u64)
            .unwrap_or(self.default_k as u64)
            .clamp(1, 20) as usize;
        let documents = if self.realm_scoped {
            // Tenancy comes from the caller, never the input: a model can write any
            // realm id it likes, and honoring one would let it choose its own scope.
            let realm = context.realm().ok_or_else(|| {
                ToolError::msg("this retrieval tool is realm-scoped but the run carries no realm")
            })?;
            let filter = RetrievalFilter::requiring_tags([realm]);
            self.retriever.retrieve_filtered(query, k, &filter).await
        } else {
            self.retriever.retrieve(query, k).await
        }
        .map_err(|error| ToolError::msg(error.to_string()))?;
        let items: Vec<Value> = documents
            .iter()
            .map(|d| json!({ "id": d.id, "text": d.text, "score": d.score }))
            .collect();
        Ok(json!({ "query": query, "documents": items.len(), "items": items }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{InMemoryMemory, MemoryRecord};
    use crate::tool::{Caller, ToolRegistry};

    struct StaticDocs(Vec<Document>);
    #[async_trait]
    impl Retriever for StaticDocs {
        async fn retrieve(&self, _query: &str, k: usize) -> Result<Vec<Document>, RetrieverError> {
            Ok(self.0.iter().take(k).cloned().collect())
        }
    }

    #[tokio::test]
    async fn a_retrieval_tool_returns_documents_as_evidence() {
        let retriever = StaticDocs(vec![
            Document::new("doc-1", "Rust has no garbage collector."),
            Document::new("doc-2", "Ownership frees memory deterministically."),
        ]);
        let registry = ToolRegistry::new().register(RetrievalTool::new(retriever));
        let out = registry
            .dispatch(
                "retrieve",
                &json!({ "query": "memory management", "k": 1 }),
                &Caller::new("test-run"),
            )
            .await
            .unwrap();
        assert_eq!(out.get("documents"), Some(&json!(1)));

        // A missing query is an actionable, recoverable error.
        let err = registry
            .dispatch("retrieve", &json!({}), &Caller::new("test-run"))
            .await
            .unwrap_err();
        assert!(err.0.contains("query"));
    }

    #[tokio::test]
    async fn a_memory_store_adapts_into_a_retriever() {
        let memory = InMemoryMemory::new();
        memory
            .remember(MemoryRecord::new("the incident runbook lives at wiki/ir"))
            .await
            .unwrap();
        let retriever = MemoryRetriever::new(Arc::new(memory));
        let docs = retriever.retrieve("incident runbook", 5).await.unwrap();
        assert_eq!(docs.len(), 1);
        assert!(docs[0].text.contains("runbook"));
    }

    /// A retrieval backend that is down, the case that decides whether a RAG failure is
    /// visible or silently becomes "no context found".
    struct OfflineIndex;

    #[async_trait]
    impl Retriever for OfflineIndex {
        async fn retrieve(&self, _query: &str, _k: usize) -> Result<Vec<Document>, RetrieverError> {
            Err(RetrieverError::msg("search index is unreachable"))
        }
    }

    /// A memory store that fails, so the store → retriever error adaptation is exercised.
    struct OfflineMemory;

    #[async_trait]
    impl crate::memory::MemoryStore for OfflineMemory {
        async fn remember(&self, _record: MemoryRecord) -> Result<(), crate::memory::MemoryError> {
            Err(crate::memory::MemoryError::msg("read-only replica"))
        }

        async fn recall(
            &self,
            _query: &str,
            _limit: usize,
        ) -> Result<Vec<MemoryRecord>, crate::memory::MemoryError> {
            Err(crate::memory::MemoryError::msg("vector index is offline"))
        }
    }

    #[tokio::test]
    async fn a_retrieval_failure_reaches_the_model_as_the_real_reason() {
        // A RAG tool that answered `{"documents": 0}` on a dead index would tell the model
        // the corpus contains nothing on the subject, the model would then conclude from
        // an absence that was never measured. The failure has to stay a failure.
        assert_eq!(
            RetrieverError::msg("index is unreachable").to_string(),
            "retriever failure: index is unreachable"
        );
        // The accessor returns the raw payload; the layer-naming prefix is Display's
        // alone, so routing on the message never has to strip presentation text.
        assert_eq!(
            RetrieverError::msg("index is unreachable").message(),
            "index is unreachable"
        );
        let registry = ToolRegistry::new().register(RetrievalTool::new(OfflineIndex));
        let err = registry
            .dispatch(
                "retrieve",
                &json!({ "query": "lateral movement" }),
                &Caller::new("test-run"),
            )
            .await
            .unwrap_err();
        assert!(err.0.contains("search index is unreachable"), "{}", err.0);
    }

    #[tokio::test]
    async fn a_failing_memory_store_surfaces_through_the_retriever_adaptation() {
        // The adapter must carry the store's own diagnosis across the seam; flattening it
        // to a generic retriever error would leave the operator guessing which layer broke.
        let error = MemoryRetriever::new(Arc::new(OfflineMemory))
            .retrieve("anything", 3)
            .await
            .unwrap_err();
        assert!(
            error.to_string().starts_with("retriever failure: "),
            "{error}"
        );
        assert!(
            error.to_string().contains("vector index is offline"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn adapted_documents_carry_rank_ordered_ids_and_the_records_tags() {
        // The id is what a citation points at, so it has to track RANK: `mem-0` must be the
        // best match, not an arbitrary record. The tags ride along as metadata so a
        // consumer can show the scope a document came from.
        let memory = InMemoryMemory::new();
        memory
            .remember(MemoryRecord {
                text: "the incident runbook lives at wiki/ir".into(),
                tags: vec!["realm-a".into(), "runbook".into()],
                metadata: Value::Null,
            })
            .await
            .unwrap();
        memory
            .remember(MemoryRecord::new(
                "the runbook index was last reviewed in March",
            ))
            .await
            .unwrap();

        let docs = MemoryRetriever::new(Arc::new(memory))
            .retrieve("incident runbook", 5)
            .await
            .unwrap();
        assert_eq!(docs.len(), 2);
        assert_eq!(docs[0].id, "mem-0");
        assert_eq!(docs[1].id, "mem-1");
        assert!(docs[0].text.contains("wiki/ir"), "{docs:?}");
        assert_eq!(docs[0].metadata["tags"], json!(["realm-a", "runbook"]));
        // A keyword store has no calibrated score, so 0.0 is the honest answer rather than
        // a fabricated relevance number a consumer might rank or threshold on.
        assert_eq!(docs[0].score, 0.0);
    }

    #[tokio::test]
    async fn retrieval_debug_renderings_name_the_component_without_dumping_content() {
        // Retrieved documents are consumer data, and a `{:?}` of a wired-up tool ends up in
        // spans and panic messages. Both Debug impls are deliberately non-exhaustive.
        let memory = InMemoryMemory::new();
        memory
            .remember(MemoryRecord::new(
                "acme domain admin credentials rotate weekly",
            ))
            .await
            .unwrap();
        let retriever = MemoryRetriever::new(Arc::new(memory));
        let rendered = format!("{retriever:?}");
        assert!(rendered.contains("MemoryRetriever"), "{rendered}");
        assert!(
            !rendered.contains("domain admin"),
            "the store leaked: {rendered}"
        );

        let tool = RetrievalTool::new(StaticDocs(vec![Document::new("doc-1", "secret text")]));
        let rendered = format!("{tool:?}");
        assert!(rendered.contains("RetrievalTool"), "{rendered}");
        // The default `k` is configuration worth seeing when debugging a truncated answer.
        assert!(rendered.contains("default_k: 4"), "{rendered}");
        assert!(
            !rendered.contains("secret text"),
            "the corpus leaked: {rendered}"
        );
    }

    #[tokio::test]
    async fn a_renamed_retrieval_tool_answers_only_to_its_new_name_and_advertises_it() {
        let tool = RetrievalTool::new(StaticDocs(vec![Document::new(
            "kb-7",
            "Egress is denied by default.",
        )]))
        .with_identity(
            "search_kb",
            "search_kb {\"query\": \"<what to look up>\"} → knowledge-base passages",
        );
        assert_eq!(tool.name(), "search_kb");
        assert!(tool.catalog_line().contains("knowledge-base passages"));

        let registry = ToolRegistry::new().register(tool);
        // The catalog is the model's only view of the allow-list: a renamed tool still
        // advertised as `retrieve` would be named in the prompt under a name dispatch
        // refuses.
        assert!(registry.catalog().contains("knowledge-base passages"));
        assert_eq!(registry.dispatchable_names(), vec!["search_kb"]);
        let out = registry
            .dispatch(
                "search_kb",
                &json!({ "query": "egress" }),
                &Caller::new("test-run"),
            )
            .await
            .unwrap();
        assert_eq!(out["documents"], json!(1));

        // The identity MOVED, the default name is no longer dispatchable.
        let err = registry
            .dispatch(
                "retrieve",
                &json!({ "query": "egress" }),
                &Caller::new("test-run"),
            )
            .await
            .unwrap_err();
        assert!(err.0.contains("unknown tool"), "{}", err.0);
    }

    #[tokio::test]
    async fn a_model_supplied_k_is_clamped_into_the_advertised_range() {
        // `k` is untrusted: it comes from the model. Unclamped, `k: 100000` pulls the whole
        // corpus into the prompt, the cheapest context-window exhaustion available.
        let corpus: Vec<Document> = (0..25)
            .map(|n| Document::new(format!("doc-{n}"), format!("passage {n}")))
            .collect();
        let registry = ToolRegistry::new().register(RetrievalTool::new(StaticDocs(corpus)));
        let caller = Caller::new("test-run");

        let huge = registry
            .dispatch(
                "retrieve",
                &json!({ "query": "passage", "k": 999 }),
                &caller,
            )
            .await
            .unwrap();
        assert_eq!(
            huge["documents"],
            json!(20),
            "the upper clamp is the catalog's 20"
        );

        let zero = registry
            .dispatch("retrieve", &json!({ "query": "passage", "k": 0 }), &caller)
            .await
            .unwrap();
        // Zero documents would spend a turn to learn nothing; the floor is one passage.
        assert_eq!(zero["documents"], json!(1), "{zero}");

        // A `k` that is not a non-negative integer falls back to the default rather than
        // failing the turn.
        for bad in [json!(-3), json!("lots"), json!(1.5)] {
            let out = registry
                .dispatch(
                    "retrieve",
                    &json!({ "query": "passage", "k": bad }),
                    &caller,
                )
                .await
                .unwrap();
            assert_eq!(
                out["documents"],
                json!(4),
                "k {bad} did not fall back: {out}"
            );
        }

        // A whitespace-only query is refused: it would retrieve the corpus's arbitrary head
        // and present it to the model as relevant evidence.
        let err = registry
            .dispatch("retrieve", &json!({ "query": "   " }), &caller)
            .await
            .unwrap_err();
        assert!(err.0.contains("non-empty"), "{}", err.0);
    }

    /// Two realms' documents in one store, the corpus shape every isolation test needs.
    async fn two_realm_corpus() -> InMemoryMemory {
        let memory = InMemoryMemory::new();
        memory
            .remember(MemoryRecord {
                text: "the beacon interval is 60s".into(),
                tags: vec!["realm-a".into()],
                metadata: Value::Null,
            })
            .await
            .unwrap();
        memory
            .remember(MemoryRecord {
                text: "the beacon interval is 30s".into(),
                tags: vec!["realm-b".into()],
                metadata: Value::Null,
            })
            .await
            .unwrap();
        memory
    }

    #[tokio::test]
    async fn a_realm_scoped_retrieval_tool_returns_only_the_calling_realms_documents() {
        // Guards the isolation this module used to lack: `RetrievalTool::invoke` once
        // bound its context as `_context`, so a realm-a caller received realm-b's
        // documents. Scoped, the caller's realm, never anything the model wrote into
        // the input, becomes the filter, and the other realm's document must not
        // appear in the output at all.
        let retriever = MemoryRetriever::new(Arc::new(two_realm_corpus().await));
        let registry =
            ToolRegistry::new().register(RetrievalTool::new(retriever).scoped_by_realm());
        let out = registry
            .dispatch(
                "retrieve",
                &json!({ "query": "beacon interval" }),
                &Caller::new("run-42").with_realm("realm-a"),
            )
            .await
            .unwrap();

        assert_eq!(out["documents"], json!(1), "{out}");
        let items = out["items"].to_string();
        assert!(
            items.contains("60s"),
            "realm-a's own document is served: {out}"
        );
        assert!(
            !items.contains("30s"),
            "realm-b's document leaked to a realm-a caller: {out}"
        );
    }

    #[tokio::test]
    async fn a_realm_scoped_tool_refuses_a_run_that_carries_no_realm() {
        // Guards one fail-closed half of scoping: a scoped tool dispatched by an
        // unrealmed run must refuse, answering from the whole corpus would be exactly
        // the unscoped read the flag exists to prevent.
        let retriever = MemoryRetriever::new(Arc::new(two_realm_corpus().await));
        let registry =
            ToolRegistry::new().register(RetrievalTool::new(retriever).scoped_by_realm());
        let err = registry
            .dispatch(
                "retrieve",
                &json!({ "query": "beacon interval" }),
                &Caller::new("run-42"),
            )
            .await
            .unwrap_err();
        assert!(err.0.contains("realm"), "{}", err.0);
    }

    #[tokio::test]
    async fn a_retriever_that_cannot_filter_fails_closed_under_a_scoped_tool() {
        // Guards the other fail-closed half, the trait default. A `Retriever` that never
        // implemented `retrieve_filtered` must refuse a filtered call: a default that
        // silently delegated to `retrieve` would advertise realm scoping while serving
        // the whole corpus, converting an honest gap into a false guarantee.
        let corpus = StaticDocs(vec![Document::new("doc-1", "a shared passage")]);
        let registry = ToolRegistry::new().register(RetrievalTool::new(corpus).scoped_by_realm());
        let err = registry
            .dispatch(
                "retrieve",
                &json!({ "query": "passage" }),
                &Caller::new("run-42").with_realm("realm-a"),
            )
            .await
            .unwrap_err();
        assert!(err.0.contains("filtering unsupported"), "{}", err.0);
    }

    #[tokio::test]
    async fn an_unscoped_tool_still_serves_the_whole_corpus_to_a_realm_scoped_caller() {
        // DOCUMENTS A DELIBERATE DEFAULT, replacing the test that once pinned the leak as
        // unfixable: an un-scoped tool is the shared-corpus mode (public runbooks, vendor
        // docs), and nothing scopes implicitly. Over a multi-realm corpus the
        // `.scoped_by_realm()` call is mandatory, this test is the reminder of what its
        // absence means.
        let retriever = MemoryRetriever::new(Arc::new(two_realm_corpus().await));
        let registry = ToolRegistry::new().register(RetrievalTool::new(retriever));
        let out = registry
            .dispatch(
                "retrieve",
                &json!({ "query": "beacon interval" }),
                &Caller::new("run-42").with_realm("realm-a"),
            )
            .await
            .unwrap();
        assert_eq!(out["documents"], json!(2), "{out}");
    }

    #[tokio::test]
    async fn a_memory_retriever_filters_through_recall_filtered_and_reranks_the_ids() {
        // Guards the adapter seam: the filter is handed to `MemoryStore::recall_filtered`
        //, the store's own filtering primitive, and the surviving documents re-index
        // from `mem-0`, so a citation id stays rank-true within the filtered view.
        let docs = MemoryRetriever::new(Arc::new(two_realm_corpus().await))
            .retrieve_filtered(
                "beacon interval",
                5,
                &RetrievalFilter::requiring_tags(["realm-b"]),
            )
            .await
            .unwrap();
        assert_eq!(docs.len(), 1, "{docs:?}");
        assert!(docs[0].text.contains("30s"), "{docs:?}");
        assert_eq!(docs[0].id, "mem-0");
        assert_eq!(docs[0].metadata["tags"], json!(["realm-b"]));
    }
}
