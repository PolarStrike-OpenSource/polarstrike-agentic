//! Response caching: identical requests answered from a cache, over any provider.
//!
//! Useful for deterministic replay in tests/evals and for cost control on repeated
//! prompts. The cache key covers the model, the sampling parameters, and the full
//! transcript, a cache can never bleed answers across different conversations. Be
//! deliberate about caching at `temperature > 0`: you are trading response diversity
//! for cost, which is usually right for evals and usually wrong for creative use.

use std::collections::{HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use super::{ChatParams, ChatReply, Provider, ProviderError};
use crate::message::Message;

/// A pluggable response cache. Implementations own eviction and persistence.
#[async_trait]
pub trait ResponseCache: Send + Sync {
    /// The cached reply for `key`, if any.
    async fn get(&self, key: &str) -> Option<ChatReply>;

    /// Store a reply under `key`.
    async fn put(&self, key: String, reply: ChatReply);
}

/// The reference cache: bounded, in-memory, FIFO eviction.
#[derive(Debug)]
pub struct InMemoryCache {
    capacity: usize,
    state: Mutex<(HashMap<String, ChatReply>, VecDeque<String>)>,
}

impl InMemoryCache {
    /// A cache holding at most `capacity` replies (oldest evicted first).
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            state: Mutex::new((HashMap::new(), VecDeque::new())),
        }
    }
}

#[async_trait]
impl ResponseCache for InMemoryCache {
    async fn get(&self, key: &str) -> Option<ChatReply> {
        // Poison recovery rather than a panic: a cache is an optimization, and a thread
        // that panicked while holding this lock must not take the whole run with it.
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .0
            .get(key)
            .cloned()
    }

    async fn put(&self, key: String, reply: ChatReply) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if !state.0.contains_key(&key) {
            state.1.push_back(key.clone());
            if state.1.len() > self.capacity
                && let Some(evicted) = state.1.pop_front()
            {
                state.0.remove(&evicted);
            }
        }
        state.0.insert(key, reply);
    }
}

/// A caching wrapper over any provider.
///
/// # Examples
///
/// ```
/// use std::sync::Arc;
///
/// use polarstrike_agentic::provider::cache::{CachedProvider, InMemoryCache};
/// use polarstrike_agentic::provider::known;
///
/// // Identical requests are answered from the cache, and cached replies are never charged.
/// let provider = CachedProvider::new(known::ollama(), Arc::new(InMemoryCache::new(1_000)))
///     .with_namespace("triage-v3");
/// ```
pub struct CachedProvider<P> {
    inner: P,
    cache: Arc<dyn ResponseCache>,
    namespace: String,
}

impl<P> std::fmt::Debug for CachedProvider<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CachedProvider")
            .field("namespace", &self.namespace)
            .finish_non_exhaustive()
    }
}

impl<P: Provider> CachedProvider<P> {
    /// Wrap `inner` with `cache`, in the global (unnamespaced) key space.
    pub fn new(inner: P, cache: Arc<dyn ResponseCache>) -> Self {
        Self {
            inner,
            cache,
            namespace: String::new(),
        }
    }

    /// Partition this wrapper's key space, pass the realm id when one cache instance is
    /// shared across realms.
    ///
    /// The transcript is already part of the key, so a cross-realm hit requires two
    /// realms to send byte-identical transcripts. That is unlikely and not impossible: a
    /// templated system prompt with no realm-specific grounding produces exactly that.
    /// Since the consequence is one realm reading a reply generated for another, the
    /// partition is worth the one line.
    #[must_use]
    pub fn with_namespace(mut self, namespace: impl Into<String>) -> Self {
        self.namespace = namespace.into();
        self
    }
}

/// The cache key: namespace + model + sampling parameters + the full serialized
/// transcript, hashed.
pub(crate) fn cache_key(namespace: &str, params: &ChatParams, messages: &[Message]) -> String {
    let mut hasher = DefaultHasher::new();
    namespace.hash(&mut hasher);
    params.model.hash(&mut hasher);
    params.temperature.map(f64::to_bits).hash(&mut hasher);
    params.max_tokens.hash(&mut hasher);
    // Vendor-specific fields change the reply, reasoning effort, top_p, a thinking budget
    //, so two calls differing only there must not collide. Serialized rather than hashed
    // structurally because `Value` is not `Hash`; `to_string` on a `Map` is key-ordered,
    // so the same params always produce the same bytes.
    params
        .provider_params
        .as_ref()
        .map(std::string::ToString::to_string)
        .hash(&mut hasher);
    serde_json::to_string(messages)
        .unwrap_or_default()
        .hash(&mut hasher);
    // The namespace is also a literal key prefix, not only a hash input: a 64-bit hash
    // collision would otherwise be a cross-realm read, and a prefix makes that
    // impossible rather than improbable.
    format!("{namespace}\u{1f}{:016x}", hasher.finish())
}

#[async_trait]
impl<P: Provider> Provider for CachedProvider<P> {
    fn id(&self) -> &str {
        // A decorator is not a transport: report the adapter that actually serves.
        self.inner.id()
    }

    async fn chat(
        &self,
        params: &ChatParams,
        messages: &[Message],
    ) -> Result<ChatReply, ProviderError> {
        let key = cache_key(&self.namespace, params, messages);
        if let Some(hit) = self.cache.get(&key).await {
            // Marked, because the session must not charge a cache hit's tokens against a
            // spend ceiling, see `ChatReply::served_from_cache`.
            return Ok(hit.from_cache());
        }
        let reply = self.inner.chat(params, messages).await?;
        self.cache.put(key, reply.clone()).await;
        Ok(reply)
    }

    /// Serve a streamed round from the cache when it can, and stream through when it
    /// cannot.
    ///
    /// A hit is delivered as **one delta carrying the whole reply**, which is honest rather
    /// than ideal: the call never happened, so there are no real chunk boundaries to
    /// reproduce, and inventing some would fake a latency profile the run did not have.
    ///
    /// Without this override the trait default fired, which calls `self.chat`, so a cached
    /// provider streamed nothing at all, and a miss lost streaming too.
    async fn chat_streamed(
        &self,
        params: &ChatParams,
        messages: &[Message],
        on_delta: &mut (dyn for<'a> FnMut(&'a str) + Send),
    ) -> Result<ChatReply, ProviderError> {
        let key = cache_key(&self.namespace, params, messages);
        if let Some(hit) = self.cache.get(&key).await {
            let hit = hit.from_cache();
            on_delta(&hit.content);
            return Ok(hit);
        }
        let reply = self.inner.chat_streamed(params, messages, on_delta).await?;
        self.cache.put(key, reply.clone()).await;
        Ok(reply)
    }

    async fn list_models(&self) -> Result<Vec<String>, ProviderError> {
        self.inner.list_models().await
    }

    /// The inner adapter's advertised functions, see
    /// [`RetryProvider::native_tool_names`](crate::provider::retry::RetryProvider).
    fn native_tool_names(&self) -> Vec<String> {
        self.inner.native_tool_names()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    struct Counting(AtomicU32);
    #[async_trait]
    impl Provider for Counting {
        async fn chat(
            &self,
            _params: &ChatParams,
            _messages: &[Message],
        ) -> Result<ChatReply, ProviderError> {
            let n = self.0.fetch_add(1, Ordering::SeqCst) + 1;
            Ok(ChatReply::new(format!("call {n}")).with_usage(1, 1))
        }
    }

    #[tokio::test]
    async fn identical_requests_hit_the_cache_and_different_ones_do_not() {
        let provider =
            CachedProvider::new(Counting(AtomicU32::new(0)), Arc::new(InMemoryCache::new(8)));
        let params = ChatParams::new("m");
        let a = [Message::user("question A")];
        let b = [Message::user("question B")];

        let first = provider.chat(&params, &a).await.unwrap();
        let second = provider.chat(&params, &a).await.unwrap();
        assert_eq!(first.content, "call 1");
        assert_eq!(
            second.content, "call 1",
            "identical request must be served from cache"
        );

        let third = provider.chat(&params, &b).await.unwrap();
        assert_eq!(
            third.content, "call 2",
            "a different transcript is a different key"
        );
    }

    #[tokio::test]
    async fn the_reference_cache_evicts_oldest_beyond_capacity() {
        let cache = InMemoryCache::new(1);
        cache
            .put("a".into(), ChatReply::new("1").with_usage(0, 0))
            .await;
        cache
            .put("b".into(), ChatReply::new("2").with_usage(0, 0))
            .await;
        assert!(cache.get("a").await.is_none(), "oldest entry evicted");
        assert!(cache.get("b").await.is_some());
    }

    /// An inner adapter that reports a real transport id, a catalogue, and full attribution
    ///, the three things a decorator must pass through rather than answer for itself.
    struct Inner;
    #[async_trait]
    impl Provider for Inner {
        fn id(&self) -> &str {
            "inner-transport"
        }

        async fn chat(
            &self,
            _params: &ChatParams,
            _messages: &[Message],
        ) -> Result<ChatReply, ProviderError> {
            Ok(ChatReply::new("served")
                .with_usage(3, 5)
                .served_by("inner-transport", "m-real"))
        }

        async fn list_models(&self) -> Result<Vec<String>, ProviderError> {
            Ok(vec!["m-real".into(), "m-other".into()])
        }
    }

    /// A cache hit must be MARKED. The session enforces a hard token ceiling, and a hit's
    /// counts belong to the original call, charging them a second time would let a fully
    /// cached replay exhaust a budget it never actually spent, inverting the cache's purpose.
    /// Dropping the `from_cache()` stamp would fail this.
    #[tokio::test]
    async fn a_cache_hit_is_marked_and_keeps_the_original_usage_and_attribution() {
        let provider = CachedProvider::new(Inner, Arc::new(InMemoryCache::new(4)));
        let params = ChatParams::new("m");
        let messages = [Message::user("q")];

        let fresh = provider.chat(&params, &messages).await.unwrap();
        assert!(!fresh.served_from_cache, "a first call is not a cache hit");

        let hit = provider.chat(&params, &messages).await.unwrap();
        assert!(
            hit.served_from_cache,
            "a repeat of an identical request must be marked as cached"
        );
        assert_eq!((hit.prompt_tokens, hit.completion_tokens), (3, 5));
        // Attribution survives the cache: the run record still names what actually ran.
        assert_eq!(hit.provider, "inner-transport");
        assert_eq!(hit.model, "m-real");
        assert_eq!(hit.content, fresh.content);
    }

    /// One cache instance shared across realms must never let one realm read a reply
    /// generated for another. The transcript is already part of the key, so a cross-realm
    /// hit needs byte-identical transcripts, which a templated system prompt with no
    /// realm-specific grounding produces exactly. Reverting the namespace to a hash-only
    /// input (dropping the literal prefix) would fail the prefix assertions below.
    #[tokio::test]
    async fn two_namespaces_never_share_a_cache_entry() {
        let shared: Arc<dyn ResponseCache> = Arc::new(InMemoryCache::new(16));
        let realm_a = CachedProvider::new(Counting(AtomicU32::new(0)), Arc::clone(&shared))
            .with_namespace("realm-a");
        let realm_b = CachedProvider::new(Counting(AtomicU32::new(100)), Arc::clone(&shared))
            .with_namespace("realm-b");
        let params = ChatParams::new("m");
        let messages = [Message::user("identical templated prompt")];

        let a_first = realm_a.chat(&params, &messages).await.unwrap();
        assert_eq!(a_first.content, "call 1");
        // A byte-identical request from another realm must reach the endpoint, not the
        // entry realm A just populated.
        let b_first = realm_b.chat(&params, &messages).await.unwrap();
        assert_eq!(
            b_first.content, "call 101",
            "realm B read realm A's cached reply"
        );
        // ...and each realm still gets its OWN entry back on a repeat.
        assert_eq!(
            realm_a.chat(&params, &messages).await.unwrap().content,
            "call 1"
        );
        assert_eq!(
            realm_b.chat(&params, &messages).await.unwrap().content,
            "call 101"
        );

        // The namespace is a literal key PREFIX, not merely one more hash input: a 64-bit
        // hash collision would otherwise be a cross-realm read.
        let key_a = cache_key("realm-a", &params, &messages);
        let key_b = cache_key("realm-b", &params, &messages);
        assert_ne!(key_a, key_b);
        assert!(key_a.starts_with("realm-a\u{1f}"), "key: {key_a}");
        assert!(key_b.starts_with("realm-b\u{1f}"), "key: {key_b}");
        // The global (unnamespaced) key space is a third partition, not a superset of them.
        assert_ne!(cache_key("", &params, &messages), key_a);
    }

    /// A cache that ignored sampling would replay a temperature-0 answer to a
    /// temperature-1 request, or a short answer to one with a raised token cap, a silent
    /// wrong answer rather than a stale one.
    #[test]
    fn the_cache_key_covers_the_model_and_every_sampling_parameter() {
        let messages = [Message::user("q")];
        let base = ChatParams::new("m");
        let baseline = cache_key("t", &base, &messages);

        for varied in [
            ChatParams::new("other-model"),
            ChatParams::new("m").with_temperature(0.9),
            ChatParams::new("m").with_max_tokens(64),
        ] {
            assert_ne!(
                cache_key("t", &varied, &messages),
                baseline,
                "collided on {varied:?}"
            );
        }
        // A different transcript is a different key, and the same one is stable.
        assert_ne!(cache_key("t", &base, &[Message::user("other")]), baseline);
        assert_eq!(cache_key("t", &base, &messages), baseline);
    }

    /// A decorator is not a transport. If `id()` answered "cache", every run record wrapped
    /// in one would name the wrapper instead of the endpoint that served the reply.
    #[tokio::test]
    async fn the_cache_decorator_reports_the_inner_adapter_id_and_catalogue() {
        let provider =
            CachedProvider::new(Inner, Arc::new(InMemoryCache::new(1))).with_namespace("realm-a");
        assert_eq!(provider.id(), "inner-transport");
        // A catalogue is not cacheable content: it passes straight through.
        assert_eq!(provider.list_models().await.unwrap(), ["m-real", "m-other"]);

        // The hand-written Debug names the partition, the one field an operator needs when
        // chasing a cross-realm question, and does not try to render the wrapped adapter.
        let rendered = format!("{provider:?}");
        assert!(
            rendered.starts_with("CachedProvider"),
            "rendered: {rendered}"
        );
        assert!(rendered.contains("realm-a"), "rendered: {rendered}");
    }

    /// A cache is an optimization. A consumer thread that panicked while holding the cache
    /// lock must not take every later call down with it, both halves of the trait recover
    /// the poisoned guard instead of unwrapping it.
    #[tokio::test]
    async fn a_poisoned_cache_lock_still_serves_instead_of_panicking() {
        let cache = Arc::new(InMemoryCache::new(4));
        let holder = Arc::clone(&cache);
        // Panicking while holding the guard is the only way to poison a std Mutex; the
        // panic message on stderr is expected output for this test.
        let panicked = std::thread::spawn(move || {
            let _guard = holder.state.lock().expect("uncontended");
            panic!("a consumer panicked mid-cache-write");
        })
        .join();
        assert!(panicked.is_err(), "the helper thread must have panicked");
        assert!(
            cache.state.is_poisoned(),
            "the lock must actually be poisoned"
        );

        assert!(cache.get("k").await.is_none());
        cache
            .put(
                "k".into(),
                ChatReply::new("after the panic").with_usage(0, 0),
            )
            .await;
        assert_eq!(cache.get("k").await.unwrap().content, "after the panic");
    }

    /// A zero capacity is a configuration mistake, not an instruction to disable the cache
    /// silently, clamping to one keeps the wrapper honest about what it does.
    #[tokio::test]
    async fn a_zero_capacity_cache_still_holds_one_entry() {
        let cache = InMemoryCache::new(0);
        cache
            .put("a".into(), ChatReply::new("1").with_usage(0, 0))
            .await;
        assert_eq!(cache.get("a").await.unwrap().content, "1");
        cache
            .put("b".into(), ChatReply::new("2").with_usage(0, 0))
            .await;
        assert!(cache.get("a").await.is_none(), "clamped to one entry");
        assert_eq!(cache.get("b").await.unwrap().content, "2");
    }

    /// Overwriting an existing key must not enqueue it a second time, or the FIFO would
    /// evict a live entry early and the cache would quietly hold less than its capacity.
    #[tokio::test]
    async fn overwriting_a_key_does_not_consume_a_second_eviction_slot() {
        let cache = InMemoryCache::new(2);
        cache
            .put("a".into(), ChatReply::new("1").with_usage(0, 0))
            .await;
        cache
            .put("a".into(), ChatReply::new("1-updated").with_usage(0, 0))
            .await;
        cache
            .put("b".into(), ChatReply::new("2").with_usage(0, 0))
            .await;
        assert_eq!(cache.get("a").await.unwrap().content, "1-updated");
        assert_eq!(cache.get("b").await.unwrap().content, "2");
    }
}
