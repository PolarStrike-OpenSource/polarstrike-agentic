//! Long-term memory: what the system learned across sessions, recallable inside one.
//!
//! A [`MemoryStore`] is the durable knowledge interface, past conclusions, operator
//! notes, adjudicated outcomes. The framework defines the trait and a reference
//! implementation; production deployments back it with their own retrieval stack (a
//! vector store, a knowledge base, a database). [`RecallTool`] exposes any store to a
//! session as an ordinary allow-listed tool, which means recalled memory enters the
//! prompt exactly like all other evidence: **fenced and untrusted**. Memory is data the
//! model reads, never instructions it obeys, a store poisoned by an attacker must not
//! become a prompt-injection channel.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;

/// The `async_trait` attribute macro, re-exported beside [`MemoryStore`] so a store can be
/// written with `#[polarstrike_agentic::memory::memory_async_trait]` and no direct
/// `async-trait` dependency, the same convention as
/// [`tool_async_trait`](crate::tool::tool_async_trait).
pub use async_trait::async_trait as memory_async_trait;

use crate::embedding::{Embedder, cosine_similarity};
use crate::tool::{Tool, ToolContext, ToolError};

/// One remembered item.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryRecord {
    /// The remembered text (what recall returns).
    pub text: String,
    /// Free-form tags for filtering/routing (e.g. a realm, a category).
    pub tags: Vec<String>,
    /// Arbitrary consumer metadata carried alongside.
    pub metadata: Value,
}

impl MemoryRecord {
    /// A record with no tags or metadata.
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            tags: Vec::new(),
            metadata: Value::Null,
        }
    }
}

/// A memory-store failure.
///
/// The payload is private so the message can gain structure later without a breaking
/// change: construct with [`msg`](MemoryError::msg), read through
/// [`message`](MemoryError::message) or `Display` (which adds the layer-naming prefix).
#[derive(Debug, Error)]
#[error("memory store failure: {0}")]
pub struct MemoryError(String);

impl MemoryError {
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

/// The durable long-term memory interface.
#[async_trait]
pub trait MemoryStore: Send + Sync {
    /// Persist one record.
    async fn remember(&self, record: MemoryRecord) -> Result<(), MemoryError>;

    /// The most relevant records for `query`, best first, at most `limit`.
    async fn recall(&self, query: &str, limit: usize) -> Result<Vec<MemoryRecord>, MemoryError>;

    /// The most relevant records for `query` whose [`tags`](MemoryRecord::tags) include
    /// **all** of `tags`, best first, at most `limit`, the multi-realm / category-scoped
    /// recall. The default over-fetches from [`recall`](MemoryStore::recall) and filters;
    /// a store with native metadata filtering should override it. An empty `tags` slice is
    /// exactly [`recall`](MemoryStore::recall).
    ///
    /// # Errors
    ///
    /// Whatever [`recall`](MemoryStore::recall) returns.
    async fn recall_filtered(
        &self,
        query: &str,
        limit: usize,
        tags: &[String],
    ) -> Result<Vec<MemoryRecord>, MemoryError> {
        if tags.is_empty() {
            return self.recall(query, limit).await;
        }
        let overscan = limit.saturating_mul(4).max(limit);
        let candidates = self.recall(query, overscan).await?;
        Ok(candidates
            .into_iter()
            .filter(|record| tags.iter().all(|tag| record.tags.contains(tag)))
            .take(limit)
            .collect())
    }
}

/// The reference in-memory store: naive keyword-overlap relevance, recency as the
/// tie-break. Honest about what it is, a correctness baseline and test double, not a
/// retrieval engine; back production memory with your own stack.
#[derive(Debug, Default)]
pub struct InMemoryMemory {
    records: Mutex<Vec<MemoryRecord>>,
}

impl InMemoryMemory {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl MemoryStore for InMemoryMemory {
    async fn remember(&self, record: MemoryRecord) -> Result<(), MemoryError> {
        // Recover from a poisoned lock instead of panicking, matching every other shared
        // store in the crate (the audit recorder, the provider cache, the idempotency
        // ledger): one panicking caller must not convert this store into a permanently
        // panicking one.
        self.records
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(record);
        Ok(())
    }

    async fn recall(&self, query: &str, limit: usize) -> Result<Vec<MemoryRecord>, MemoryError> {
        let needles: Vec<String> = query
            .to_lowercase()
            .split_whitespace()
            .map(str::to_string)
            .collect();
        let records = self
            .records
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        // Score by keyword overlap; stable sort keeps newer records first on ties
        // (enumerate + reverse index).
        let mut scored: Vec<(usize, usize, MemoryRecord)> = records
            .iter()
            .enumerate()
            .map(|(index, record)| {
                let haystack = record.text.to_lowercase();
                let score = needles
                    .iter()
                    .filter(|n| haystack.contains(n.as_str()))
                    .count();
                (score, index, record.clone())
            })
            .filter(|(score, _, _)| *score > 0)
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
        Ok(scored
            .into_iter()
            .take(limit)
            .map(|(_, _, record)| record)
            .collect())
    }
}

/// A [`MemoryStore`] with **semantic recall**: records embed on write, queries embed on
/// read, and [`cosine_similarity`] ranks, so "credential harvesting" finds the phishing
/// memory even with zero shared keywords. Backed by any [`Embedder`] (a hosted
/// `/embeddings` endpoint, a local model, a test double) with an in-process index;
/// production deployments needing millions of records swap in their own
/// [`MemoryStore`] over a real vector database, this type is the honest single-node
/// answer, not a search engine. It composes with [`RecallTool`] like any store, so
/// semantic memory still enters prompts fenced and untrusted.
pub struct VectorMemory<E> {
    embedder: E,
    entries: Mutex<Vec<(Vec<f32>, MemoryRecord)>>,
    min_score: f32,
}

impl<E> std::fmt::Debug for VectorMemory<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VectorMemory")
            .field("min_score", &self.min_score)
            .finish_non_exhaustive()
    }
}

impl<E: Embedder> VectorMemory<E> {
    /// An empty semantic store over `embedder`.
    pub fn new(embedder: E) -> Self {
        Self {
            embedder,
            entries: Mutex::new(Vec::new()),
            min_score: 0.0,
        }
    }

    /// Drop recall matches scoring at or below `min_score` (default `0.0`, which only
    /// drops orthogonal/no-signal matches). Raise it to make recall precision-biased.
    #[must_use]
    pub fn with_min_score(mut self, min_score: f32) -> Self {
        self.min_score = min_score;
        self
    }
}

#[async_trait]
impl<E: Embedder> MemoryStore for VectorMemory<E> {
    async fn remember(&self, record: MemoryRecord) -> Result<(), MemoryError> {
        let vectors = self
            .embedder
            .embed(std::slice::from_ref(&record.text))
            .await
            .map_err(|error| MemoryError::msg(error.to_string()))?;
        let vector = vectors
            .into_iter()
            .next()
            .ok_or_else(|| MemoryError::msg("embedder returned no vector"))?;
        self.entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push((vector, record));
        Ok(())
    }

    async fn recall(&self, query: &str, limit: usize) -> Result<Vec<MemoryRecord>, MemoryError> {
        let vectors = self
            .embedder
            .embed(std::slice::from_ref(&query.to_string()))
            .await
            .map_err(|error| MemoryError::msg(error.to_string()))?;
        let query_vector = vectors
            .into_iter()
            .next()
            .ok_or_else(|| MemoryError::msg("embedder returned no vector"))?;
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut scored: Vec<(f32, MemoryRecord)> = entries
            .iter()
            .map(|(vector, record)| (cosine_similarity(&query_vector, vector), record.clone()))
            .filter(|(score, _)| *score > self.min_score)
            .collect();
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        Ok(scored
            .into_iter()
            .take(limit)
            .map(|(_, record)| record)
            .collect())
    }
}

/// Derives the tags a recall is confined to, from the authority carrying the run.
type CallerScope = Box<dyn Fn(&ToolContext<'_>) -> Option<Vec<String>> + Send + Sync>;

/// A [`MemoryStore`] exposed to sessions as an allow-listed tool. Recalled records come
/// back as tool evidence, fenced and untrusted like everything else the model reads.
///
/// # Who chooses what this reads
///
/// By default the `tags` filter comes entirely from the **model's** tool input, which
/// means the model chooses its own read scope and can always widen it by sending no tags
/// at all. That is fine for a single-subject store and wrong for a shared one:
/// [`MemoryRecord::tags`] suggests a realm as a tag, and
/// [`MemoryStore::recall_filtered`] calls itself the multi-realm recall, so the obvious
/// wiring, tag by realm, register this tool, reads across realms on the first turn
/// the model omits the tag.
///
/// [`scoped_by`](RecallTool::scoped_by) and
/// [`scoped_to_realm`](RecallTool::scoped_to_realm) move that decision to the
/// [`Caller`](crate::tool::Caller), where authority already lives. Tags are AND-ed, so a
/// caller-derived scope can only ever *narrow* what the model asked for, the model keeps
/// its filter, it just cannot escape the boundary.
pub struct RecallTool {
    store: Arc<dyn MemoryStore>,
    name: String,
    catalog: String,
    default_limit: usize,
    scope: Option<CallerScope>,
}

impl std::fmt::Debug for RecallTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecallTool")
            .field("name", &self.name)
            .field("default_limit", &self.default_limit)
            .field("caller_scoped", &self.scope.is_some())
            .finish_non_exhaustive()
    }
}

impl RecallTool {
    /// A recall tool over `store` (default name `recall_memory`).
    pub fn new(store: Arc<dyn MemoryStore>) -> Self {
        Self {
            store,
            name: "recall_memory".to_string(),
            catalog: "recall_memory {\"query\": \"<what to look up>\", \"limit\": <1-20, \
                      default 5>, \"tags\": [\"<tag>\", ...] (optional filter)} → the most \
                      relevant remembered items (past conclusions, operator notes) for the \
                      query, optionally scoped to records carrying all the given tags"
                .to_string(),
            default_limit: 5,
            scope: None,
        }
    }

    /// Override the tool name and catalog line.
    #[must_use]
    pub fn with_identity(mut self, name: impl Into<String>, catalog: impl Into<String>) -> Self {
        self.name = name.into();
        self.catalog = catalog.into();
        self
    }

    /// Confine every recall to tags derived from the run's [`Caller`](crate::tool::Caller).
    ///
    /// The returned tags are AND-ed onto whatever the model asked for, so the scope can
    /// only narrow the search, the model may still filter within its boundary, never past
    /// it.
    ///
    /// Returning `None` **refuses the call**. That is the fail-closed half and the reason
    /// this returns an `Option` rather than a bare `Vec`: a caller that cannot be resolved
    /// to a scope must not silently fall back to an unscoped read of the whole store,
    /// which is exactly what an empty tag list would do.
    #[must_use]
    pub fn scoped_by(
        mut self,
        scope: impl Fn(&ToolContext<'_>) -> Option<Vec<String>> + Send + Sync + 'static,
    ) -> Self {
        self.scope = Some(Box::new(scope));
        self
    }

    /// Confine every recall to the caller's realm, as the tag `{prefix}{realm}`.
    ///
    /// The common case of [`scoped_by`](RecallTool::scoped_by): store records tagged
    /// `realm:acme`, register `RecallTool::new(store).scoped_to_realm("realm:")`, and a
    /// run carrying no realm is refused rather than served everything.
    ///
    /// ```
    /// use std::sync::Arc;
    /// use polarstrike_agentic::memory::{InMemoryMemory, RecallTool};
    ///
    /// let store = Arc::new(InMemoryMemory::new());
    /// let tool = RecallTool::new(store).scoped_to_realm("realm:");
    /// assert!(format!("{tool:?}").contains("caller_scoped: true"));
    /// ```
    #[must_use]
    pub fn scoped_to_realm(self, prefix: impl Into<String>) -> Self {
        let prefix = prefix.into();
        self.scoped_by(move |context| {
            context
                .realm()
                .map(|realm| vec![format!("{prefix}{realm}")])
        })
    }
}

#[async_trait]
impl Tool for RecallTool {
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
            .ok_or_else(|| ToolError::msg("recall_memory needs a non-empty `query`"))?;
        let limit = input
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(self.default_limit as u64)
            .clamp(1, 20) as usize;
        let mut tags: Vec<String> = input
            .get("tags")
            .and_then(Value::as_array)
            .map(|array| {
                array
                    .iter()
                    .filter_map(|value| value.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        // The caller's scope is AND-ed on top of the model's filter, never substituted for
        // it: tags are matched with `all`, so appending can only narrow the result set.
        // An unresolvable scope refuses, falling through with no tags would turn the one
        // case that most needs confinement into a read of the entire store.
        if let Some(scope) = &self.scope {
            let Some(required) = scope(context) else {
                return Err(ToolError::msg(
                    "recall_memory is caller-scoped and this run carries no resolvable scope",
                ));
            };
            tags.extend(required);
        }
        let records = self
            .store
            .recall_filtered(query, limit, &tags)
            .await
            .map_err(|error| ToolError::msg(error.to_string()))?;
        let items: Vec<Value> = records
            .iter()
            .map(|r| json!({ "text": r.text, "tags": r.tags }))
            .collect();
        Ok(json!({ "query": query, "matches": items.len(), "items": items }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::{Caller, ToolRegistry};

    /// A record with tags, spelled out once so the tenancy tests read as data.
    fn tagged(text: &str, tags: &[&str]) -> MemoryRecord {
        MemoryRecord {
            text: text.to_string(),
            tags: tags.iter().map(|tag| (*tag).to_string()).collect(),
            metadata: Value::Null,
        }
    }

    /// A store whose backend is down, the interesting case, because a recall failure must
    /// not be indistinguishable from "nothing was remembered".
    struct OfflineStore;

    #[async_trait]
    impl MemoryStore for OfflineStore {
        async fn remember(&self, _record: MemoryRecord) -> Result<(), MemoryError> {
            Err(MemoryError::msg(
                "memory backend is read-only during failover",
            ))
        }

        async fn recall(
            &self,
            _query: &str,
            _limit: usize,
        ) -> Result<Vec<MemoryRecord>, MemoryError> {
            Err(MemoryError::msg("vector index is offline"))
        }
    }

    #[tokio::test]
    async fn recall_ranks_by_overlap_with_recency_tiebreak() {
        let memory = InMemoryMemory::new();
        memory
            .remember(MemoryRecord::new("host WIN-DEPLOY is the CI build pool"))
            .await
            .unwrap();
        memory
            .remember(MemoryRecord::new(
                "scanner svc-scan runs nightly at 02:00 UTC",
            ))
            .await
            .unwrap();
        memory
            .remember(MemoryRecord::new(
                "svc-scan false positives were confirmed twice",
            ))
            .await
            .unwrap();

        let hits = memory.recall("svc-scan nightly", 5).await.unwrap();
        assert_eq!(hits.len(), 2);
        // Two-keyword match outranks the one-keyword match.
        assert!(hits[0].text.contains("nightly"));
        assert!(
            memory
                .recall("unrelated words", 5)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn recall_filtered_scopes_recall_to_matching_tags() {
        let memory = InMemoryMemory::new();
        memory
            .remember(MemoryRecord {
                text: "the secret rotates weekly".into(),
                tags: vec!["realm-a".into()],
                metadata: Value::Null,
            })
            .await
            .unwrap();
        memory
            .remember(MemoryRecord {
                text: "the secret rotates daily".into(),
                tags: vec!["realm-b".into()],
                metadata: Value::Null,
            })
            .await
            .unwrap();

        // Unfiltered recall sees both; a tag filter scopes to one realm.
        assert_eq!(memory.recall("secret rotates", 5).await.unwrap().len(), 2);
        let scoped = memory
            .recall_filtered("secret rotates", 5, &["realm-a".to_string()])
            .await
            .unwrap();
        assert_eq!(scoped.len(), 1);
        assert!(scoped[0].text.contains("weekly"));
    }

    /// Deterministic test double: hashed bag-of-words into 32 buckets, so texts sharing
    /// words land near each other in vector space without any network.
    struct FakeEmbedder;

    #[async_trait]
    impl Embedder for FakeEmbedder {
        async fn embed(
            &self,
            texts: &[String],
        ) -> Result<Vec<Vec<f32>>, crate::provider::ProviderError> {
            Ok(texts
                .iter()
                .map(|text| {
                    let mut vector = vec![0.0f32; 32];
                    for word in text.to_lowercase().split_whitespace() {
                        let bucket = word.bytes().map(|b| b as usize).sum::<usize>() % 32;
                        vector[bucket] += 1.0;
                    }
                    vector
                })
                .collect())
        }
    }

    #[tokio::test]
    async fn vector_memory_ranks_by_cosine_similarity() {
        let memory = VectorMemory::new(FakeEmbedder);
        memory
            .remember(MemoryRecord::new("phishing email credential harvest"))
            .await
            .unwrap();
        memory
            .remember(MemoryRecord::new("database backup completed nightly"))
            .await
            .unwrap();

        let hits = memory.recall("credential phishing", 5).await.unwrap();
        assert!(!hits.is_empty());
        assert!(hits[0].text.contains("phishing"));

        // The semantic store serves RecallTool exactly like the keyword store.
        use crate::tool::{Caller, ToolRegistry};
        let registry = ToolRegistry::new().register(RecallTool::new(Arc::new(memory)));
        let out = registry
            .dispatch(
                "recall_memory",
                &json!({ "query": "credential phishing" }),
                &Caller::new("test-run"),
            )
            .await
            .unwrap();
        assert!(out.get("matches").and_then(Value::as_u64).unwrap() >= 1);
    }

    /// A store holding two realms' memories under the tag layout the docs suggest.
    async fn two_realm_store() -> Arc<InMemoryMemory> {
        let memory = Arc::new(InMemoryMemory::new());
        for (text, realm) in [
            ("acme egress proxy is 203.0.113.7", "realm:acme"),
            ("globex egress proxy is 198.51.100.4", "realm:globex"),
        ] {
            memory
                .remember(MemoryRecord {
                    tags: vec![realm.to_string()],
                    ..MemoryRecord::new(text)
                })
                .await
                .unwrap();
        }
        memory
    }

    #[tokio::test]
    async fn a_caller_scoped_recall_cannot_be_widened_by_the_model() {
        // The hole this closes: the `tags` filter came entirely from MODEL input, so the
        // model chose its own read scope. Omitting tags read the whole store; naming
        // another realm's tag read that realm. `MemoryRecord::tags` suggests a realm as
        // a tag and `recall_filtered` calls itself the multi-realm recall, so the obvious
        // wiring leaked across realms on the first turn the model left tags out.
        use crate::tool::{Caller, ToolRegistry};
        let registry = ToolRegistry::new()
            .register(RecallTool::new(two_realm_store().await).scoped_to_realm("realm:"));
        let acme = Caller::new("run").with_realm("acme");

        // 1. No tags at all: the scope still applies.
        let wide = registry
            .dispatch("recall_memory", &json!({ "query": "egress proxy" }), &acme)
            .await
            .unwrap();
        assert_eq!(
            wide.get("matches"),
            Some(&json!(1)),
            "an unfiltered request must not read past the caller's realm"
        );
        let text = wide.to_string();
        assert!(text.contains("203.0.113.7"), "acme's own record is served");
        assert!(
            !text.contains("198.51.100.4"),
            "globex's record leaked into an acme run: {text}"
        );

        // 2. Naming the OTHER realm's tag: tags AND, so this narrows to nothing rather
        //    than switching realms.
        let forged = registry
            .dispatch(
                "recall_memory",
                &json!({ "query": "egress proxy", "tags": ["realm:globex"] }),
                &acme,
            )
            .await
            .unwrap();
        assert_eq!(
            forged.get("matches"),
            Some(&json!(0)),
            "a forged tag must never widen the scope, got {forged}"
        );
    }

    #[tokio::test]
    async fn a_scoped_recall_refuses_a_run_whose_scope_cannot_be_resolved() {
        // Fail closed. A caller with no realm resolves to no scope, and the dangerous
        // reading, an empty tag list, is precisely an unscoped read of the whole store.
        use crate::tool::{Caller, ToolRegistry};
        let registry = ToolRegistry::new()
            .register(RecallTool::new(two_realm_store().await).scoped_to_realm("realm:"));
        let err = registry
            .dispatch(
                "recall_memory",
                &json!({ "query": "egress proxy" }),
                &Caller::new("run-with-no-realm"),
            )
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("no resolvable scope"),
            "an unresolvable scope must refuse, not serve everything: {err}"
        );
    }

    #[tokio::test]
    async fn an_unscoped_recall_keeps_its_existing_behaviour() {
        // The default is unchanged: scoping is opt-in, because the crate cannot guess a
        // consumer's tag layout. This pins that the addition broke nothing.
        use crate::tool::{Caller, ToolRegistry};
        let registry = ToolRegistry::new().register(RecallTool::new(two_realm_store().await));
        let out = registry
            .dispatch(
                "recall_memory",
                &json!({ "query": "egress proxy" }),
                &Caller::new("run"),
            )
            .await
            .unwrap();
        assert_eq!(
            out.get("matches"),
            Some(&json!(2)),
            "both realms, as before"
        );
    }

    #[tokio::test]
    async fn recall_tool_serves_memory_as_bounded_evidence() {
        use crate::tool::{Caller, ToolRegistry};
        let memory = Arc::new(InMemoryMemory::new());
        memory
            .remember(MemoryRecord::new("the proxy egress IP is 203.0.113.7"))
            .await
            .unwrap();

        let registry = ToolRegistry::new().register(RecallTool::new(memory));
        let out = registry
            .dispatch(
                "recall_memory",
                &json!({ "query": "egress proxy" }),
                &Caller::new("test-run"),
            )
            .await
            .unwrap();
        assert_eq!(out.get("matches"), Some(&json!(1)));
        let err = registry
            .dispatch("recall_memory", &json!({}), &Caller::new("test-run"))
            .await
            .unwrap_err();
        assert!(err.0.contains("query"));
    }

    /// An embedder whose endpoint is unreachable.
    struct OfflineEmbedder;

    #[async_trait]
    impl Embedder for OfflineEmbedder {
        async fn embed(
            &self,
            _texts: &[String],
        ) -> Result<Vec<Vec<f32>>, crate::provider::ProviderError> {
            Err(crate::provider::ProviderError::Transport(
                "embeddings endpoint refused the connection".into(),
            ))
        }
    }

    /// An embedder that succeeds while answering with nothing, what a gateway does when it
    /// silently drops a batch, and the shape a naive `vectors[0]` would panic on.
    struct EmptyEmbedder;

    #[async_trait]
    impl Embedder for EmptyEmbedder {
        async fn embed(
            &self,
            _texts: &[String],
        ) -> Result<Vec<Vec<f32>>, crate::provider::ProviderError> {
            Ok(Vec::new())
        }
    }

    #[tokio::test]
    async fn an_embedder_failure_fails_the_write_and_the_read_instead_of_being_swallowed() {
        // A recall that returned `Ok(vec![])` on a dead embedder would read to the model as
        // "the organisation knows nothing about this", a fabricated fact, and the worst
        // possible degradation for a memory system. It has to be an error the caller sees.
        let memory = VectorMemory::new(OfflineEmbedder);

        let write = memory
            .remember(MemoryRecord::new("acme rotates its VPN certs quarterly"))
            .await
            .unwrap_err();
        assert!(
            write.to_string().contains("refused the connection"),
            "the transport reason was lost: {write}"
        );
        // The `MemoryError` Display prefix is what tells an operator WHICH layer failed.
        assert!(write.to_string().starts_with("memory store failure: "));

        let read = memory.recall("VPN certs", 5).await.unwrap_err();
        assert!(
            read.to_string().contains("refused the connection"),
            "{read}"
        );
    }

    #[tokio::test]
    async fn an_embedder_that_returns_no_vector_is_an_error_not_a_silently_stored_record() {
        // Storing a record with no vector (or a zeroed one) would put an entry in the index
        // that can never be recalled and can never be noticed, a silent data-loss bug.
        let memory = VectorMemory::new(EmptyEmbedder);
        let write = memory
            .remember(MemoryRecord::new("anything"))
            .await
            .unwrap_err();
        assert!(
            write.to_string().contains("embedder returned no vector"),
            "{write}"
        );
        let read = memory.recall("anything", 5).await.unwrap_err();
        assert!(
            read.to_string().contains("embedder returned no vector"),
            "{read}"
        );
        assert_eq!(
            MemoryError::msg("disk full").to_string(),
            "memory store failure: disk full"
        );
        // The accessor returns the raw payload; the layer-naming prefix is Display's
        // alone, so routing on the message never has to strip presentation text.
        assert_eq!(MemoryError::msg("disk full").message(), "disk full");
    }

    #[tokio::test]
    async fn a_min_score_floor_drops_weak_matches_and_the_rest_come_back_best_first() {
        // Under `FakeEmbedder` the query shares both terms with the first record and one
        // with the second, so the cosines are ~0.82 and ~0.50, far enough apart that the
        // ordering and the floor are both unambiguous rather than luck.
        let ranked = VectorMemory::new(FakeEmbedder);
        ranked
            .remember(MemoryRecord::new("credential phishing email"))
            .await
            .unwrap();
        ranked
            .remember(MemoryRecord::new("credential rotation"))
            .await
            .unwrap();

        let hits = ranked.recall("credential phishing", 5).await.unwrap();
        assert_eq!(hits.len(), 2, "{hits:?}");
        assert!(
            hits[0].text.contains("phishing"),
            "weaker match ranked first: {hits:?}"
        );
        assert!(hits[1].text.contains("rotation"));

        // The same two records under a precision-biased floor: the half-match is dropped
        // rather than padding the prompt with a near-irrelevant memory.
        let precise = VectorMemory::new(FakeEmbedder).with_min_score(0.6);
        precise
            .remember(MemoryRecord::new("credential phishing email"))
            .await
            .unwrap();
        precise
            .remember(MemoryRecord::new("credential rotation"))
            .await
            .unwrap();
        let strict = precise.recall("credential phishing", 5).await.unwrap();
        assert_eq!(strict.len(), 1, "{strict:?}");
        assert!(strict[0].text.contains("phishing"));
    }

    #[tokio::test]
    async fn the_vector_memory_debug_shows_its_threshold_and_never_the_remembered_text() {
        // Remembered text is consumer data, often the most sensitive thing in the process.
        // `finish_non_exhaustive` is what keeps a `{:?}` in a log or a panic message from
        // dumping the whole index; the threshold stays visible because it is configuration.
        let memory = VectorMemory::new(FakeEmbedder).with_min_score(0.25);
        memory
            .remember(MemoryRecord::new(
                "acme domain admin password rotation window",
            ))
            .await
            .unwrap();
        let rendered = format!("{memory:?}");
        assert!(rendered.contains("VectorMemory"), "{rendered}");
        assert!(rendered.contains("0.25"), "{rendered}");
        assert!(
            !rendered.contains("domain admin"),
            "the index leaked: {rendered}"
        );
    }

    #[tokio::test]
    async fn a_store_failure_reaches_the_model_as_the_real_reason() {
        // Tool failures are evidence the loop continues on, so the message has to name what
        // actually broke. "Something went wrong" gives the model nothing to act on and
        // gives the operator nothing to debug.
        let registry = ToolRegistry::new().register(RecallTool::new(Arc::new(OfflineStore)));
        let err = registry
            .dispatch(
                "recall_memory",
                &json!({ "query": "past dispositions" }),
                &Caller::new("test-run"),
            )
            .await
            .unwrap_err();
        assert!(err.0.contains("vector index is offline"), "{}", err.0);
    }

    #[tokio::test]
    async fn a_renamed_recall_tool_answers_only_to_its_new_name_and_advertises_it() {
        let memory = Arc::new(InMemoryMemory::new());
        memory
            .remember(MemoryRecord::new("case 41 was closed as benign"))
            .await
            .unwrap();
        let tool = RecallTool::new(memory).with_identity(
            "recall_case_notes",
            "recall_case_notes {\"query\": \"<what to look up>\"} → past case dispositions",
        );
        assert_eq!(tool.name(), "recall_case_notes");
        assert!(tool.catalog_line().contains("past case dispositions"));

        // The Debug rendering identifies the tool without reaching into the store behind it.
        let rendered = format!("{tool:?}");
        assert!(rendered.contains("recall_case_notes"), "{rendered}");
        assert!(
            !rendered.contains("case 41"),
            "the store leaked: {rendered}"
        );

        let registry = ToolRegistry::new().register(tool);
        // The catalog is what the model reads; a renamed tool the catalog still calls
        // `recall_memory` would be advertised under a name dispatch refuses.
        assert!(registry.catalog().contains("past case dispositions"));
        let out = registry
            .dispatch(
                "recall_case_notes",
                &json!({ "query": "case benign" }),
                &Caller::new("test-run"),
            )
            .await
            .unwrap();
        assert_eq!(out.get("matches"), Some(&json!(1)));

        // The identity MOVED. It was not aliased. The default name is now unknown.
        let err = registry
            .dispatch(
                "recall_memory",
                &json!({ "query": "case benign" }),
                &Caller::new("test-run"),
            )
            .await
            .unwrap_err();
        assert!(err.0.contains("unknown tool"), "{}", err.0);
    }

    #[tokio::test]
    async fn a_tag_filter_requires_every_requested_tag() {
        let memory = Arc::new(InMemoryMemory::new());
        for (text, tags) in [
            ("the beacon interval is 60s", &["realm-a", "malware"][..]),
            ("the beacon interval is 90s", &["realm-a"][..]),
            ("the beacon interval is 30s", &["realm-b", "malware"][..]),
        ] {
            memory.remember(tagged(text, tags)).await.unwrap();
        }
        let registry = ToolRegistry::new().register(RecallTool::new(memory));

        let out = registry
            .dispatch(
                "recall_memory",
                &json!({ "query": "beacon interval", "tags": ["realm-a", "malware"] }),
                &Caller::new("test-run"),
            )
            .await
            .unwrap();
        // ALL, not ANY: the untagged realm-a note and realm-b's malware note are both out.
        assert_eq!(out["matches"], json!(1), "{out}");
        assert_eq!(out["items"][0]["text"], json!("the beacon interval is 60s"));
        // The tags travel back with the evidence so a citation can name its scope.
        assert_eq!(out["items"][0]["tags"], json!(["realm-a", "malware"]));

        // A non-string element is DROPPED rather than refused, which widens the filter
        // instead of narrowing it. Documented here because it is the behaviour, not the
        // behaviour one would assume: `["realm-a", 7]` scopes as if only "realm-a" were
        // asked for.
        let loose = registry
            .dispatch(
                "recall_memory",
                &json!({ "query": "beacon interval", "tags": ["realm-a", 7] }),
                &Caller::new("test-run"),
            )
            .await
            .unwrap();
        assert_eq!(loose["matches"], json!(2), "{loose}");
    }

    #[tokio::test]
    async fn a_model_supplied_limit_is_clamped_into_the_advertised_range() {
        // `limit` is untrusted input on the model's side of the boundary. Unclamped, a
        // single recall could pull the entire store into the prompt and blow the context
        // window, the cheapest denial-of-service a compromised model has.
        let memory = Arc::new(InMemoryMemory::new());
        for n in 0..25 {
            memory
                .remember(MemoryRecord::new(format!("beacon observation {n}")))
                .await
                .unwrap();
        }
        let registry = ToolRegistry::new().register(RecallTool::new(memory));
        let caller = Caller::new("test-run");

        let huge = registry
            .dispatch(
                "recall_memory",
                &json!({ "query": "beacon observation", "limit": 999 }),
                &caller,
            )
            .await
            .unwrap();
        assert_eq!(
            huge["matches"],
            json!(20),
            "the upper clamp is the catalog's 20"
        );

        let zero = registry
            .dispatch(
                "recall_memory",
                &json!({ "query": "beacon observation", "limit": 0 }),
                &caller,
            )
            .await
            .unwrap();
        // Zero would spend a whole turn to learn nothing; the floor is one useful result.
        assert_eq!(zero["matches"], json!(1), "{zero}");

        // A limit that is not a non-negative integer falls back to the default rather than
        // erroring the turn, a type slip is not worth failing a recall over.
        for bad in [json!(-3), json!("many"), json!(2.5)] {
            let out = registry
                .dispatch(
                    "recall_memory",
                    &json!({ "query": "beacon observation", "limit": bad }),
                    &caller,
                )
                .await
                .unwrap();
            assert_eq!(
                out["matches"],
                json!(5),
                "limit {bad} did not fall back: {out}"
            );
        }
    }

    #[tokio::test]
    async fn recall_is_not_scoped_by_the_callers_realm_only_by_model_supplied_tags() {
        // DOCUMENTS THE DEFAULT, which is still unscoped, but the remedy now exists.
        //
        // The contradiction this test was written to hold open: `ToolContext::realm` is
        // documented as "**Read tenancy from here**, never from the model-supplied input",
        // yet an unscoped `RecallTool` takes the ONLY scoping it has from the `tags` the
        // model chooses to send. A caller pinned to `realm-a` is handed `realm-b`'s
        // memory whenever the model omits (or mis-spells) the tag.
        //
        // `RecallTool::scoped_to_realm` / `scoped_by` close it, and
        // `a_caller_scoped_recall_cannot_be_widened_by_the_model` proves they hold against
        // both an omitted tag and a forged one. Scoping stayed OPT-IN because the crate
        // cannot guess a consumer's tag layout, `realm:acme`, `realm-a` and a bare
        // `acme` are all real, and inventing one would break every existing store while
        // still being wrong for most of them.
        //
        // So this test stays as the tripwire for the DEFAULT path. If the default ever
        // becomes scoped, it fails, rewrite it then, deliberately.
        let memory = Arc::new(InMemoryMemory::new());
        memory
            .remember(tagged("the beacon interval is 60s", &["realm-a"]))
            .await
            .unwrap();
        memory
            .remember(tagged("the beacon interval is 30s", &["realm-b"]))
            .await
            .unwrap();

        let registry = ToolRegistry::new().register(RecallTool::new(memory));
        let out = registry
            .dispatch(
                "recall_memory",
                &json!({ "query": "beacon interval" }),
                &Caller::new("run-42").with_realm("realm-a"),
            )
            .await
            .unwrap();

        assert_eq!(out["matches"], json!(2), "{out}");
        let texts = out["items"].to_string();
        assert!(
            texts.contains("30s"),
            "realm-b's record was NOT returned to a realm-a caller, recall has become \
             realm-scoped, so rewrite this test to assert isolation: {out}"
        );
    }

    #[tokio::test]
    async fn a_poisoned_keyword_store_lock_still_serves_what_was_remembered() {
        // Guards the crate-wide posture: a shared store recovers from a poisoned mutex rather
        // than turning one panic into a permanently panicking store. InMemoryMemory alone
        // used to panic here, so a single poisoning thread would take out long-term recall
        // for the process, and a silently dead memory reads to the model as "the
        // organisation knows nothing", the worst degradation for a memory system.
        let memory = Arc::new(InMemoryMemory::new());
        memory
            .remember(MemoryRecord::new("beacon interval is 60s"))
            .await
            .unwrap();

        let poisoner = Arc::clone(&memory);
        let _ = std::thread::spawn(move || {
            let _guard = poisoner.records.lock().unwrap();
            panic!("poisoning the memory lock");
        })
        .join();

        // Recall still returns what was written, and new writes still land.
        assert_eq!(memory.recall("beacon", 5).await.unwrap().len(), 1);
        memory
            .remember(MemoryRecord::new("beacon interval changed to 30s"))
            .await
            .unwrap();
        assert_eq!(memory.recall("beacon", 5).await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn a_poisoned_vector_index_lock_still_serves_what_was_embedded() {
        // The VectorMemory pair is the production-facing store, so it must recover from a
        // poisoned lock exactly like the keyword baseline and the audit trail.
        let memory = Arc::new(VectorMemory::new(FakeEmbedder));
        memory
            .remember(MemoryRecord::new("phishing credential harvest"))
            .await
            .unwrap();

        let poisoner = Arc::clone(&memory);
        let _ = std::thread::spawn(move || {
            let _guard = poisoner.entries.lock().unwrap();
            panic!("poisoning the vector index lock");
        })
        .join();

        assert_eq!(memory.recall("credential", 5).await.unwrap().len(), 1);
        memory
            .remember(MemoryRecord::new("second credential note"))
            .await
            .unwrap();
        assert_eq!(memory.recall("credential", 5).await.unwrap().len(), 2);
    }
}
