//! Provider fallback chains: try the primary, fall through to the next on failure.
//!
//! Model endpoints go down, rate-limit, and misbehave; a resilient loop should degrade
//! to a secondary (a different region, a cheaper model, a local endpoint) instead of
//! failing the run. Every provider in the chain sees the identical request, the
//! session/protocol layer neither knows nor cares which endpoint answered.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;

use super::{ChatParams, ChatReply, Provider, ProviderError};
use crate::message::Message;

/// An ordered chain of providers; each call walks the chain until one succeeds. A provider
/// that fails is put in **cooldown** and de-prioritized (tried last) for a window, so a
/// downed primary's timeout is not re-paid on every call, but it is still tried as a last
/// resort, so a transient cooldown never hard-fails a call.
///
/// # Examples
///
/// ```
/// use std::sync::Arc;
/// use std::time::Duration;
///
/// use polarstrike_agentic::provider::fallback::FallbackProvider;
/// use polarstrike_agentic::provider::{Provider, known};
///
/// // The local server first; a second one while the first is down.
/// let chain: Vec<Arc<dyn Provider>> = vec![Arc::new(known::ollama()), Arc::new(known::lm_studio())];
/// let provider = FallbackProvider::new(chain).with_cooldown(Duration::from_secs(30));
/// ```
pub struct FallbackProvider {
    chain: Vec<Arc<dyn Provider>>,
    last_served: AtomicUsize,
    cooldown: Duration,
    unhealthy_until: Mutex<Vec<Option<Instant>>>,
}

impl std::fmt::Debug for FallbackProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FallbackProvider")
            .field("providers", &self.chain.len())
            .finish_non_exhaustive()
    }
}

impl FallbackProvider {
    /// A chain in priority order (first = primary).
    ///
    /// # Panics
    ///
    /// On an empty chain, a fallback provider with nothing to call is a construction
    /// bug, not a runtime state.
    pub fn new(chain: Vec<Arc<dyn Provider>>) -> Self {
        assert!(
            !chain.is_empty(),
            "FallbackProvider needs at least one provider"
        );
        let len = chain.len();
        Self {
            chain,
            last_served: AtomicUsize::new(0),
            cooldown: Duration::from_secs(30),
            unhealthy_until: Mutex::new(vec![None; len]),
        }
    }

    /// Override how long a failed provider is de-prioritized before it is tried first again
    /// (default 30 s).
    #[must_use]
    pub fn with_cooldown(mut self, cooldown: Duration) -> Self {
        self.cooldown = cooldown;
        self
    }

    /// The chain index that served the most recent successful call (best-effort under
    /// concurrency; for telemetry, not control flow).
    pub fn last_served(&self) -> usize {
        self.last_served.load(Ordering::Relaxed)
    }
}

impl FallbackProvider {
    /// Healthy providers first, in priority order, then any still in cooldown as a last
    /// resort. No lock is held across an await.
    ///
    /// One body for both entry points, so the plain and streamed paths can never fall over
    /// in different orders, which would make "which provider served this?" depend on
    /// whether the caller happened to stream.
    fn attempt_order(&self) -> Vec<usize> {
        let now = Instant::now();
        let guard = self
            .unhealthy_until
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let (mut healthy, mut cooling): (Vec<usize>, Vec<usize>) = (Vec::new(), Vec::new());
        for index in 0..self.chain.len() {
            match guard[index] {
                Some(until) if until > now => cooling.push(index),
                _ => healthy.push(index),
            }
        }
        healthy.into_iter().chain(cooling).collect()
    }

    /// Mark `index` healthy and remember it as the one that served.
    fn mark_served(&self, index: usize) {
        self.last_served.store(index, Ordering::Relaxed);
        self.unhealthy_until
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())[index] = None;
    }

    /// Cool `index` down from **now**, not from when the attempt started.
    fn mark_failed(&self, index: usize) {
        // From when it FAILED, not when the call started: a snapshot taken before the
        // attempt is already older than this provider's own latency by the time it is
        // written, so a provider that fails by timeout, the case a cooldown exists for,
        // wrote a window that had already expired and was never actually cooled.
        let failed_at = Instant::now();
        self.unhealthy_until
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())[index] = Some(failed_at + self.cooldown);
    }
}

#[async_trait]
impl Provider for FallbackProvider {
    async fn chat(
        &self,
        params: &ChatParams,
        messages: &[Message],
    ) -> Result<ChatReply, ProviderError> {
        let order = self.attempt_order();

        let mut last_error = ProviderError::Transport("empty fallback chain".into());
        for index in order {
            match self.chain[index].chat(params, messages).await {
                Ok(reply) => {
                    self.mark_served(index);
                    return Ok(reply);
                }
                Err(error) => {
                    // Only a fault of the ENDPOINT cools it. A content filter, a safety
                    // block or an input this crate declined to send says nothing about this
                    // provider's health, and cooling for one of them would deprioritize a
                    // perfectly healthy primary for every unrelated request that follows.
                    // The chain still moves on: a sibling may answer what this one would not.
                    if error.indicates_endpoint_fault() {
                        self.mark_failed(index);
                    }
                    last_error = error;
                }
            }
        }
        Err(last_error)
    }

    /// Stream from the first provider that works, and stop falling over the moment the
    /// caller has seen anything.
    ///
    /// Without this override the trait default fired, which calls `self.chat`, so a fallback
    /// chain silently turned every streamed run into a non-streamed one.
    ///
    /// The "only while nothing has been emitted" rule matters more here than anywhere. A
    /// provider that dies after delivering `"The host is "` and then falls over to a second
    /// provider would have that second one start from the beginning, and the caller's sink,
    /// a terminal, a websocket, would render one answer twice, interleaved, from two
    /// different models. Those bytes cannot be un-sent, so once the first delta leaves, this
    /// chain is committed to the provider that sent it.
    async fn chat_streamed(
        &self,
        params: &ChatParams,
        messages: &[Message],
        on_delta: &mut (dyn for<'a> FnMut(&'a str) + Send),
    ) -> Result<ChatReply, ProviderError> {
        let mut last_error = ProviderError::Transport("empty fallback chain".into());
        for index in self.attempt_order() {
            let mut emitted = false;
            let mut watched = |delta: &str| {
                emitted = true;
                on_delta(delta);
            };
            match self.chain[index]
                .chat_streamed(params, messages, &mut watched)
                .await
            {
                Ok(reply) => {
                    self.mark_served(index);
                    return Ok(reply);
                }
                Err(error) => {
                    // Same rule as the plain door: only an endpoint fault cools this entry.
                    if error.indicates_endpoint_fault() {
                        self.mark_failed(index);
                    }
                    last_error = error;
                    if emitted {
                        // Committed. Falling over now would replay the answer from the top
                        // over bytes the caller has already rendered.
                        return Err(last_error);
                    }
                }
            }
        }
        Err(last_error)
    }

    /// The functions **every** member of the chain advertises, in the first member's order.
    ///
    /// A decorator that did not forward this reported "advertises nothing", and
    /// `AgenticBuilder::run` refuses a native-mode run whose provider advertises nothing, so
    /// wrapping a correctly-wired native adapter in a fallback chain made the run fail before
    /// its first model call.
    ///
    /// Every member should have been given the same toolset, and a chain whose members
    /// advertise different sets is a misconfiguration: the model would be told about
    /// different tools depending on which provider happened to be healthy. This reported the
    /// **first** member's set and said the builder's comparison was what surfaced that, but
    /// the comparison only ever saw the first member, so it could not. A chain whose primary
    /// was wired and whose secondary was not passed every check and then, on the failover the
    /// chain exists for, sent a request carrying no functions to a model given no catalog
    /// either: a total outage of the tool path, on the path added to survive an outage.
    ///
    /// The intersection is what the chain can actually promise, so the misconfiguration now
    /// reaches the guard that refuses it, as missing names when the sets merely differ, and
    /// as "advertises no native functions" when a member was never given a toolset at all.
    /// A correctly-wired chain is unaffected: every member has the same set, so the
    /// intersection is that set.
    fn native_tool_names(&self) -> Vec<String> {
        let mut members = self
            .chain
            .iter()
            .map(|provider| provider.native_tool_names());
        let Some(mut shared) = members.next() else {
            return Vec::new();
        };
        for names in members {
            let theirs: std::collections::BTreeSet<String> = names.into_iter().collect();
            shared.retain(|name| theirs.contains(name));
        }
        shared
    }

    async fn list_models(&self) -> Result<Vec<String>, ProviderError> {
        for provider in &self.chain {
            match provider.list_models().await {
                Ok(models) if !models.is_empty() => return Ok(models),
                _ => continue,
            }
        }
        Ok(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chain_advertises_only_what_every_member_will_actually_send() {
        // The failure this closes is quiet and total. `check_native_wiring` compares what the
        // provider advertises against what the run will dispatch, and a chain reported its
        // FIRST member's answer, so a chain whose primary was wired for native tools and
        // whose secondary was not passed every check at startup.
        //
        // Then the primary failed, which is the entire reason the chain exists, and the
        // request went to a member carrying no `tools` at all. In native mode the prompt
        // carries no catalog either, so the model was told about the tools in neither
        // channel: it cannot call one, the run concludes without using any, and nothing
        // anywhere reports a problem. The doc on the method claimed the builder's comparison
        // surfaced this. The comparison only ever saw the member that was correct.
        struct Advertises(&'static [&'static str]);
        #[async_trait]
        impl Provider for Advertises {
            fn id(&self) -> &str {
                "advertises"
            }
            fn native_tool_names(&self) -> Vec<String> {
                self.0.iter().map(|name| (*name).to_string()).collect()
            }
            async fn chat(
                &self,
                _params: &ChatParams,
                _messages: &[Message],
            ) -> Result<ChatReply, ProviderError> {
                unreachable!("this test never calls the model")
            }
        }

        let names =
            |chain: Vec<Arc<dyn Provider>>| FallbackProvider::new(chain).native_tool_names();

        // Agreeing members are unaffected: the intersection is the set.
        assert_eq!(
            names(vec![
                Arc::new(Advertises(&["lookup", "conclude"])),
                Arc::new(Advertises(&["lookup", "conclude"])),
            ]),
            vec!["lookup".to_string(), "conclude".to_string()],
            "a correctly-wired chain must advertise its toolset"
        );

        // A member that was never given a toolset makes the chain advertise nothing, which
        // is the input that makes the builder's refusal fire instead of a false pass.
        assert!(
            names(vec![
                Arc::new(Advertises(&["lookup", "conclude"])),
                Arc::new(Advertises(&[])),
            ])
            .is_empty(),
            "a chain is only as wired as its least-wired member"
        );

        // Sets that merely differ surface as the missing names, which is what the guard's
        // set comparison reports and refuses.
        assert_eq!(
            names(vec![
                Arc::new(Advertises(&["lookup", "conclude"])),
                Arc::new(Advertises(&["conclude"])),
            ]),
            vec!["conclude".to_string()],
            "a name only the primary can serve is not one the chain can promise"
        );

        // Order comes from the first member, not from whichever member happened to be
        // smallest, the value is compared as a set, and a stable order keeps the message a
        // failure prints readable.
        assert_eq!(
            names(vec![
                Arc::new(Advertises(&["a", "b", "c"])),
                Arc::new(Advertises(&["c", "b", "a"])),
            ]),
            vec!["a".to_string(), "b".to_string(), "c".to_string()]
        );
    }

    struct Fail;
    #[async_trait]
    impl Provider for Fail {
        async fn chat(
            &self,
            _params: &ChatParams,
            _messages: &[Message],
        ) -> Result<ChatReply, ProviderError> {
            Err(ProviderError::Status {
                status: 503,
                body: "down".into(),
            })
        }
    }

    struct Serve(&'static str);
    #[async_trait]
    impl Provider for Serve {
        async fn chat(
            &self,
            _params: &ChatParams,
            _messages: &[Message],
        ) -> Result<ChatReply, ProviderError> {
            Ok(ChatReply::new(self.0).with_usage(1, 1))
        }
    }

    /// Refuses its first call with `error`, then serves normally.
    struct RefuseOnce {
        error: fn() -> ProviderError,
        calls: AtomicUsize,
    }

    #[async_trait]
    impl Provider for RefuseOnce {
        async fn chat(
            &self,
            _params: &ChatParams,
            _messages: &[Message],
        ) -> Result<ChatReply, ProviderError> {
            if self.calls.fetch_add(1, Ordering::Relaxed) == 0 {
                return Err((self.error)());
            }
            Ok(ChatReply::new("primary recovered").with_usage(1, 1))
        }
    }

    /// Drive two requests through a chain whose primary refuses the first with `error`,
    /// and report which entry served the SECOND one.
    async fn served_after_one_refusal(error: fn() -> ProviderError) -> usize {
        let chain = FallbackProvider::new(vec![
            Arc::new(RefuseOnce {
                error,
                calls: AtomicUsize::new(0),
            }),
            Arc::new(Serve("secondary")),
        ]);
        let params = ChatParams::new("m");
        let messages = [Message::user("hi")];
        let first = chain.chat(&params, &messages).await.expect("chain answers");
        assert_eq!(
            first.content, "secondary",
            "the first request falls through"
        );
        chain.chat(&params, &messages).await.expect("chain answers");
        chain.last_served()
    }

    #[tokio::test]
    async fn only_a_fault_of_the_endpoint_cools_it() {
        // `mark_failed` puts a provider in a cooldown, so EVERY later request prefers a
        // sibling. That is a statement about the endpoint's health, and it was being made
        // for errors that say nothing about health at all: a content filter is a property of
        // one prompt, identical on the next, from an endpoint that is working perfectly. One
        // filtered reply therefore demoted a healthy primary for the whole cooldown window,
        // and `UnsupportedInput` is worse, this crate raises it BEFORE the call, so the
        // endpoint never answered and was cooled for a request it never saw.
        assert_eq!(
            served_after_one_refusal(|| ProviderError::NoContent {
                reason: "finish_reason=content_filter".into()
            })
            .await,
            0,
            "a content filter is not ill health: the primary must still be preferred"
        );
        assert_eq!(
            served_after_one_refusal(|| ProviderError::UnsupportedInput {
                reason: "url attachment".into()
            })
            .await,
            0,
            "an input this crate refused to send never reached the endpoint"
        );

        // The rule, not only its exception. A chain that cools nothing is not a fallback
        // chain, and these assertions are what stop the fix from being "never cool".
        assert_eq!(
            served_after_one_refusal(|| ProviderError::Transport("connection reset".into())).await,
            1,
            "a transport fault IS ill health: the sibling must be preferred next time"
        );
        assert_eq!(
            served_after_one_refusal(|| ProviderError::Malformed).await,
            1,
            "a provider returning nonsense is worth avoiding, though re-asking would not help"
        );
        assert_eq!(
            served_after_one_refusal(|| ProviderError::Status {
                status: 503,
                body: "down".into()
            })
            .await,
            1,
            "a 5xx is the endpoint's own failure"
        );
    }

    #[tokio::test]
    async fn the_chain_falls_through_to_the_first_healthy_provider() {
        let chain = FallbackProvider::new(vec![Arc::new(Fail), Arc::new(Serve("from secondary"))]);
        let reply = chain
            .chat(&ChatParams::new("m"), &[Message::user("hi")])
            .await
            .unwrap();
        assert_eq!(reply.content, "from secondary");
        assert_eq!(chain.last_served(), 1);
    }

    #[tokio::test]
    async fn a_fully_failed_chain_reports_the_last_error() {
        let chain = FallbackProvider::new(vec![Arc::new(Fail), Arc::new(Fail)]);
        let error = chain
            .chat(&ChatParams::new("m"), &[Message::user("hi")])
            .await
            .unwrap_err();
        assert!(matches!(error, ProviderError::Status { status: 503, .. }));
    }

    struct CountedFail(AtomicUsize);
    #[async_trait]
    impl Provider for CountedFail {
        async fn chat(
            &self,
            _params: &ChatParams,
            _messages: &[Message],
        ) -> Result<ChatReply, ProviderError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(ProviderError::Status {
                status: 503,
                body: "down".into(),
            })
        }
    }

    /// Fails, but only after `delay`, the shape of a hung or blackholed endpoint, which is
    /// the failure a cooldown exists for. Every other double here fails instantaneously.
    struct SlowCountedFail(AtomicUsize, Duration);
    #[async_trait]
    impl Provider for SlowCountedFail {
        async fn chat(
            &self,
            _params: &ChatParams,
            _messages: &[Message],
        ) -> Result<ChatReply, ProviderError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(self.1).await;
            Err(ProviderError::Status {
                status: 503,
                body: "hung".into(),
            })
        }
    }

    #[tokio::test]
    async fn a_slow_failure_is_cooled_from_when_it_failed_not_when_the_call_started() {
        // The cooldown was stamped with an `Instant::now()` taken BEFORE the chain was
        // walked, so the window was already older than the call's own latency by the time it
        // was written. When a provider fails by TIMEOUT, the case the cooldown exists for,
        // the window it writes can already be in the past, and the next call re-pays the
        // full timeout.
        //
        // The shipped defaults make that the norm rather than an edge case: every adapter
        // sets a 120s request timeout while `FallbackProvider::new` defaults the cooldown to
        // 30s, so a hung primary is stamped 90s stale on arrival and is never cooled at all.
        //
        // Scaled down here: a failure that takes longer than the cooldown must still cool.
        let slow = Arc::new(SlowCountedFail(
            AtomicUsize::new(0),
            Duration::from_millis(60),
        ));
        let chain = FallbackProvider::new(vec![
            slow.clone() as Arc<dyn Provider>,
            Arc::new(Serve("secondary")),
        ])
        .with_cooldown(Duration::from_millis(30));

        for _ in 0..3 {
            chain
                .chat(&ChatParams::new("m"), &[Message::user("hi")])
                .await
                .expect("the secondary serves every time");
        }
        assert_eq!(
            slow.0.load(Ordering::SeqCst),
            1,
            "the hung primary must be called once and then cooled, a cooldown stamped from \
             before the call is already expired when the failure is slower than the window"
        );
    }

    #[tokio::test]
    async fn a_failed_primary_is_de_prioritized_during_cooldown() {
        let fail = Arc::new(CountedFail(AtomicUsize::new(0)));
        let chain = FallbackProvider::new(vec![
            fail.clone() as Arc<dyn Provider>,
            Arc::new(Serve("secondary")),
        ]);
        // First call: primary fails once, secondary serves.
        chain
            .chat(&ChatParams::new("m"), &[Message::user("hi")])
            .await
            .unwrap();
        assert_eq!(fail.0.load(Ordering::SeqCst), 1);
        // Second call: the primary is cooling → skipped; the primary is NOT hit again.
        chain
            .chat(&ChatParams::new("m"), &[Message::user("hi")])
            .await
            .unwrap();
        assert_eq!(
            fail.0.load(Ordering::SeqCst),
            1,
            "a cooling primary must be skipped"
        );
        assert_eq!(chain.last_served(), 1);
    }

    /// The cooldown is a WINDOW, not a permanent demotion. Once it lapses the primary has to
    /// be tried first again, or one blip would leave a chain riding its secondary, a
    /// cheaper or more distant endpoint, forever. The default window is 30 s, so this can
    /// only pass if `with_cooldown` was actually honored.
    #[tokio::test]
    async fn a_lapsed_cooldown_restores_the_primary_to_the_front_of_the_chain() {
        let fail = Arc::new(CountedFail(AtomicUsize::new(0)));
        let chain = FallbackProvider::new(vec![
            fail.clone() as Arc<dyn Provider>,
            Arc::new(Serve("secondary")),
        ])
        .with_cooldown(Duration::from_millis(20));
        let params = ChatParams::new("m");
        let messages = [Message::user("hi")];

        chain.chat(&params, &messages).await.unwrap();
        assert_eq!(fail.0.load(Ordering::SeqCst), 1);
        // Still inside the window: the primary's timeout is not re-paid.
        chain.chat(&params, &messages).await.unwrap();
        assert_eq!(fail.0.load(Ordering::SeqCst), 1);

        tokio::time::sleep(Duration::from_millis(40)).await;
        chain.chat(&params, &messages).await.unwrap();
        assert_eq!(
            fail.0.load(Ordering::SeqCst),
            2,
            "a lapsed cooldown must put the primary back at the front"
        );
        assert_eq!(chain.last_served(), 1);
    }

    /// De-prioritized is not removed. A chain whose every member is cooling must still make
    /// the call, a transient cooldown that hard-failed a run would be strictly worse than
    /// having no cooldown at all.
    #[tokio::test]
    async fn a_cooling_provider_is_still_tried_as_a_last_resort() {
        let counted = Arc::new(CountedFail(AtomicUsize::new(0)));
        let chain = FallbackProvider::new(vec![counted.clone() as Arc<dyn Provider>]);
        let params = ChatParams::new("m");
        let messages = [Message::user("hi")];

        assert!(chain.chat(&params, &messages).await.is_err());
        assert!(chain.chat(&params, &messages).await.is_err());
        assert_eq!(
            counted.0.load(Ordering::SeqCst),
            2,
            "a cooling last resort must still be called, not skipped into an empty order"
        );
    }

    /// Refuses to advertise a catalogue at all.
    struct ListingRefused;
    #[async_trait]
    impl Provider for ListingRefused {
        async fn chat(
            &self,
            _params: &ChatParams,
            _messages: &[Message],
        ) -> Result<ChatReply, ProviderError> {
            Err(ProviderError::Transport("down".into()))
        }

        async fn list_models(&self) -> Result<Vec<String>, ProviderError> {
            Err(ProviderError::Transport("catalogue unreachable".into()))
        }
    }

    /// Advertises a fixed catalogue.
    struct ListsModels(&'static [&'static str]);
    #[async_trait]
    impl Provider for ListsModels {
        async fn chat(
            &self,
            _params: &ChatParams,
            _messages: &[Message],
        ) -> Result<ChatReply, ProviderError> {
            Ok(ChatReply::new("ok").with_usage(1, 1))
        }

        async fn list_models(&self) -> Result<Vec<String>, ProviderError> {
            Ok(self.0.iter().map(|model| (*model).to_string()).collect())
        }
    }

    /// `list_models` walks the chain until a member actually advertises something. An empty
    /// catalogue is a degrade, not an answer, a local endpoint that exposes no listing must
    /// not mask the secondary that does, or the console offers the operator no models at all
    /// while a perfectly good chain member is sitting behind it.
    #[tokio::test]
    async fn listing_models_walks_past_refusing_and_silent_chain_members() {
        let chain = FallbackProvider::new(vec![
            Arc::new(ListingRefused),               // errors  -> skipped
            Arc::new(Fail),                         // default -> empty -> skipped
            Arc::new(ListsModels(&["m-a", "m-b"])), // answers
            Arc::new(ListsModels(&["never-reached"])),
        ]);
        assert_eq!(chain.list_models().await.unwrap(), ["m-a", "m-b"]);

        // Nothing in the chain advertises: an empty list, never an error, the caller has
        // one configured model and does not need a catalogue to run it.
        let silent = FallbackProvider::new(vec![
            Arc::new(ListingRefused) as Arc<dyn Provider>,
            Arc::new(Fail),
        ]);
        assert!(silent.list_models().await.unwrap().is_empty());
    }

    /// A chain member that stamps its own attribution.
    struct Attributed(&'static str);
    #[async_trait]
    impl Provider for Attributed {
        fn id(&self) -> &str {
            self.0
        }

        async fn chat(
            &self,
            _params: &ChatParams,
            _messages: &[Message],
        ) -> Result<ChatReply, ProviderError> {
            Ok(ChatReply::new("ok")
                .with_usage(1, 1)
                .served_by(self.0, "m-real"))
        }
    }

    /// A chain is not one transport, so the run record's attribution has to come from the
    /// reply the serving member stamped, a fallback that moved to another vendor entirely
    /// must say so, or "what ran" becomes a configuration guess.
    #[tokio::test]
    async fn a_fallback_reply_names_the_chain_member_that_actually_served() {
        let chain = FallbackProvider::new(vec![
            Arc::new(Fail) as Arc<dyn Provider>,
            Arc::new(Attributed("secondary-transport")),
        ]);
        let reply = chain
            .chat(&ChatParams::new("m"), &[Message::user("hi")])
            .await
            .unwrap();
        assert_eq!(reply.provider, "secondary-transport");
        assert_eq!(reply.model, "m-real");
        // The chain claims no transport id of its own: which member serves is decided per
        // call, so an honest "unknown" beats naming one that may not have run.
        //
        // This is the one `Provider` method a decorator deliberately does NOT forward, and
        // the reason is sharper than "it varies": `mark_failed` does not touch
        // `last_served`, so after a chain that failed end to end, forwarding would name
        // whoever last SUCCEEDED - a member that certainly did not run this time. Telemetry
        // and error text read this, and a confidently wrong transport name is worse there
        // than an absent one. Attribution that must be right comes from `reply.provider`,
        // which the serving member stamps.
        assert_eq!(chain.id(), "unknown");
    }

    /// The health map is bookkeeping, not state the run depends on. A consumer thread that
    /// panicked while holding it must not wedge every later call, all three access paths
    /// (computing the order, marking a failure, clearing on success) recover the poisoned
    /// guard instead of unwrapping it.
    #[tokio::test]
    async fn a_poisoned_health_map_still_serves_the_chain() {
        let chain = Arc::new(FallbackProvider::new(vec![
            Arc::new(Fail) as Arc<dyn Provider>,
            Arc::new(Serve("secondary")),
        ]));
        let holder = Arc::clone(&chain);
        // Panicking under the guard is the only way to poison a std Mutex; the panic message
        // on stderr is expected output for this test.
        let panicked = std::thread::spawn(move || {
            let _guard = holder.unhealthy_until.lock().expect("uncontended");
            panic!("a consumer panicked while marking chain health");
        })
        .join();
        assert!(panicked.is_err(), "the helper thread must have panicked");
        assert!(
            chain.unhealthy_until.is_poisoned(),
            "the health map must actually be poisoned"
        );

        // The primary still fails (failure-marking path) and the secondary still serves
        // (success-clearing path), both under a poisoned lock.
        let reply = chain
            .chat(&ChatParams::new("m"), &[Message::user("hi")])
            .await
            .unwrap();
        assert_eq!(reply.content, "secondary");
        assert_eq!(chain.last_served(), 1);
    }

    /// A chain with nothing to call is a construction bug that must fail loudly at build
    /// time, not degrade into a provider that returns a confusing error on every call.
    #[test]
    #[should_panic(expected = "FallbackProvider needs at least one provider")]
    fn an_empty_chain_is_rejected_at_construction() {
        let _ = FallbackProvider::new(Vec::new());
    }
}
