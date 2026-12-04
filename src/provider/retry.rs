//! Generic retry: transient failures retried with capped exponential backoff, over ANY
//! provider. Complements the adapters' own transport retries (which cover only the
//! connection) by also retrying retryable HTTP statuses, rate limits, gateway blips,
//! overloaded upstreams.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;

use super::{ChatParams, ChatReply, Provider, ProviderError};
use crate::message::Message;

/// HTTP statuses worth **spending a retry attempt on**: timeouts, rate limits, and the
/// transient upstream failures, including 529, which Anthropic returns for "overloaded".
///
/// Public because this policy has a SECOND consumer. Every outbound call an autonomous run
/// depends on needs the same answer to "is this worth trying again", the LLM endpoint and the
/// SIEM the investigation queries alike. A connector that hand-rolls its own list drifts from
/// this one, and the drift shows up as an investigation concluding on evidence it never managed
/// to fetch. One *spending* policy, every outbound wire, which is not the same list as the
/// classifier below.
///
/// # Narrower than [`provider::is_retryable_status`](crate::provider::is_retryable_status)
///
/// The crate has two status policies and they are deliberately different, a distinction that
/// was accidental until it was measured, so it is written down here rather than left to be
/// rediscovered. `provider::is_retryable_status` answers a **classification** question ("could
/// this plausibly succeed later?") and backs
/// [`ProviderError::is_retryable`](crate::provider::ProviderError::is_retryable); it treats
/// every 5xx as transient. This list answers a **spending** question ("is an attempt worth the
/// budget?") and is what [`RetryProvider`] consults.
///
/// They diverge on the permanent 5xx: 501 Not Implemented and 505 HTTP Version Not Supported
/// will answer identically forever, so retrying them burns a run's budget for nothing, and on
/// 409 Conflict, which the classifier admits but which a blind repeat cannot resolve. Anything
/// this list omits still reports `is_retryable() == true`, so a consumer implementing its own
/// backoff can make its own choice.
pub const RETRYABLE_STATUSES: [u16; 7] = [408, 429, 500, 502, 503, 504, 529];

/// Whether an HTTP status is worth a retry, by the policy above.
///
/// **Not** the same predicate as
/// [`provider::is_retryable_status`](crate::provider::is_retryable_status), see
/// [`RETRYABLE_STATUSES`] for why the two differ and which one applies where.
pub fn is_retryable_status(status: u16) -> bool {
    RETRYABLE_STATUSES.contains(&status)
}

/// Capped exponential backoff with equal jitter (half fixed, half spread) for `attempt`,
/// counting from 0. The same curve [`RetryProvider`] uses, exposed so other transports do not
/// invent a different one.
///
/// `jitter` is a caller-supplied fraction in `[0, 1)`; callers with no entropy source can pass
/// `0.5` for the deterministic midpoint.
pub fn backoff_delay(base: Duration, attempt: u32, jitter: f64) -> Duration {
    // Saturating, not panicking. This runs on the FAILURE path, a decorator that crashes
    // while handling an error turns a retryable fault into a dead process, and it is a
    // public function, so `base` is whatever a consumer configured. `Duration * u32` panics
    // on overflow, which a large base backoff reaches long before anything looks absurd.
    let backoff = base
        .checked_mul(2u32.pow(attempt.min(4)))
        .unwrap_or(Duration::MAX);
    // `clamp` does NOT sanitize NaN, `f64::NAN.clamp(0.0, 1.0)` is NaN, and `mul_f64`
    // panics on a non-finite factor. The documented contract is a fraction in `[0, 1)`, so
    // anything outside the reals falls back to the deterministic midpoint the docs offer.
    let jitter = if jitter.is_finite() {
        jitter.clamp(0.0, 1.0)
    } else {
        0.5
    };
    // Multiplying by at most 1.0 cannot exceed `backoff` mathematically, but the conversion
    // through f64 can round up at extreme values, and `mul_f64` panics rather than
    // saturating. Fall back to the unscaled delay instead.
    Duration::try_from_secs_f64(backoff.as_secs_f64() * (0.5 + 0.5 * jitter)).unwrap_or(backoff)
}

/// A per-process starting point for the retry jitter.
///
/// This was a fixed constant, and a fixed constant makes the jitter useless for the thing it
/// is for. Within one process the shared seed advances on every draw, so two concurrent
/// retries do get different delays, which is what the tests saw and why it looked fine. But
/// a thundering herd is not made of calls inside one process; it is made of **replicas**. Ten
/// workers that start, take the same rate limit, and each build a `RetryProvider` from the
/// same constant draw the *same first fraction*, wait the *same* time, and come back at the
/// same instant, the herd the doc above promises to break, arriving on schedule.
///
/// [`RandomState`](std::collections::hash_map::RandomState) is the entropy standard library
/// already carries: it is what makes `HashMap` resistant to collision attacks, seeded from
/// the OS once per process and varied per instance. So this costs no dependency, which is the
/// constraint that produced the constant in the first place.
///
/// Non-zero by construction, xorshift is a fixed point at zero, and a seed of zero would
/// hand every retry the same fraction forever, which is the original defect wearing a
/// different hat.
///
/// Determinism is unaffected where the crate promises it: [`backoff_delay`] is still pure and
/// still takes the fraction as an argument, so a caller who needs a reproducible delay passes
/// one, as `RetryNode` does, with the midpoint, for its own documented reason.
fn process_seed() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u64(0x9E37_79B9_7F4A_7C15);
    hasher.finish().max(1)
}

/// Cap on a server-advertised `Retry-After`, so a hostile or buggy `Retry-After: 999999`
/// cannot wedge a call for days.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(300);

/// A retrying wrapper over any provider.
///
/// # Examples
///
/// ```
/// use std::time::Duration;
///
/// use polarstrike_agentic::provider::known;
/// use polarstrike_agentic::provider::retry::RetryProvider;
///
/// let provider = RetryProvider::new(known::ollama())
///     .with_max_retries(3)
///     .with_base_delay(Duration::from_millis(500));
/// ```
pub struct RetryProvider<P> {
    inner: P,
    max_retries: u32,
    base_delay: Duration,
    jitter_seed: AtomicU64,
}

impl<P> std::fmt::Debug for RetryProvider<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RetryProvider")
            .field("max_retries", &self.max_retries)
            .field("base_delay", &self.base_delay)
            .finish_non_exhaustive()
    }
}

impl<P: Provider> RetryProvider<P> {
    /// Wrap `inner` with the defaults: 3 retries, 500 ms base delay (doubling, capped
    /// at 16× the base).
    pub fn new(inner: P) -> Self {
        Self {
            inner,
            max_retries: 3,
            base_delay: Duration::from_millis(500),
            jitter_seed: AtomicU64::new(process_seed()),
        }
    }

    /// Override the retry count.
    #[must_use]
    pub fn with_max_retries(mut self, max_retries: u32) -> Self {
        self.max_retries = max_retries;
        self
    }

    /// Override the base backoff delay.
    #[must_use]
    pub fn with_base_delay(mut self, base_delay: Duration) -> Self {
        self.base_delay = base_delay;
        self
    }

    fn retryable(error: &ProviderError) -> bool {
        match error {
            ProviderError::Transport(_) => true,
            ProviderError::RateLimited { .. } => true,
            ProviderError::Status { status, .. } => is_retryable_status(*status),
            _ => false,
        }
    }

    /// A pseudo-random fraction in `[0, 1)` from a shared xorshift seed, enough to
    /// decorrelate concurrent retries (thundering-herd mitigation) with no `rand` dependency.
    ///
    /// The seed comes from [`process_seed`], which is the half that makes the claim true.
    /// The xorshift decorrelates *calls*; only a per-process seed decorrelates *processes*,
    /// and a herd is made of processes.
    fn jitter_fraction(&self) -> f64 {
        let mut x = self.jitter_seed.load(Ordering::Relaxed).max(1);
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.jitter_seed.store(x, Ordering::Relaxed);
        ((x >> 11) as f64) / ((1u64 << 53) as f64)
    }
}

#[async_trait]
impl<P: Provider> Provider for RetryProvider<P> {
    fn id(&self) -> &str {
        // A decorator is not a transport: report the adapter that actually serves.
        self.inner.id()
    }

    async fn chat(
        &self,
        params: &ChatParams,
        messages: &[Message],
    ) -> Result<ChatReply, ProviderError> {
        let mut attempt = 0u32;
        loop {
            match self.inner.chat(params, messages).await {
                Ok(reply) => return Ok(reply),
                Err(error) if Self::retryable(&error) && attempt < self.max_retries => {
                    // Honor a server-advertised Retry-After; otherwise capped exponential
                    // backoff with equal jitter (half fixed, half spread).
                    let delay = match &error {
                        ProviderError::RateLimited {
                            retry_after: Some(after),
                            ..
                        } => (*after).min(MAX_RETRY_AFTER),
                        _ => backoff_delay(self.base_delay, attempt, self.jitter_fraction()),
                    };
                    tokio::time::sleep(delay).await;
                    attempt += 1;
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// Retry a STREAMED round, but only while nothing has reached the caller.
    ///
    /// Without this override the trait default fired, which calls `self.chat`, so wrapping
    /// an adapter in retry silently turned every streamed run into a non-streamed one that
    /// delivers its whole answer in a single chunk at the end. Every real deployment wraps in
    /// retry, so that was most of them.
    ///
    /// The "only while nothing has been emitted" rule is the part that needs stating. A
    /// stream that fails after delivering `"The host is "` cannot be retried: the second
    /// attempt starts from the beginning, and the caller's sink, a terminal, a websocket,
    /// would render `The host is The host is benign`. There is no way to un-send those bytes,
    /// so the honest move is to stop retrying the moment the first one leaves. A failure
    /// before any delta is indistinguishable from a failed `chat`, and retries normally.
    async fn chat_streamed(
        &self,
        params: &ChatParams,
        messages: &[Message],
        on_delta: &mut (dyn for<'a> FnMut(&'a str) + Send),
    ) -> Result<ChatReply, ProviderError> {
        let mut attempt = 0u32;
        loop {
            let mut emitted = false;
            let mut watched = |delta: &str| {
                emitted = true;
                on_delta(delta);
            };
            let outcome = self
                .inner
                .chat_streamed(params, messages, &mut watched)
                .await;
            match outcome {
                Ok(reply) => return Ok(reply),
                Err(error) if !emitted && Self::retryable(&error) && attempt < self.max_retries => {
                    let delay = match &error {
                        ProviderError::RateLimited {
                            retry_after: Some(after),
                            ..
                        } => (*after).min(MAX_RETRY_AFTER),
                        _ => backoff_delay(self.base_delay, attempt, self.jitter_fraction()),
                    };
                    tokio::time::sleep(delay).await;
                    attempt += 1;
                }
                Err(error) => return Err(error),
            }
        }
    }

    async fn list_models(&self) -> Result<Vec<String>, ProviderError> {
        self.inner.list_models().await
    }

    /// The inner adapter's advertised functions.
    ///
    /// A decorator that did not forward this reported "advertises nothing", and
    /// `AgenticBuilder::run` refuses a native-mode run whose provider advertises nothing,
    /// so wrapping a correctly-wired native adapter in retry made the run fail before its
    /// first model call. A defaulted trait method is exactly the kind a decorator forgets,
    /// because forgetting compiles.
    fn native_tool_names(&self) -> Vec<String> {
        self.inner.native_tool_names()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_retry_ceiling_is_pinned_to_an_absolute_number() {
        // Pinned to literals, for the reason `provider::tests::
        // the_memory_bounds_are_pinned_to_absolute_numbers` gives: every test that exercises
        // a ceiling derives its fixture FROM the ceiling, so multiplying one by a hundred
        // grows the fixture with it and the suite stays green. The bound moves and nothing
        // measures it. That test pinned three constants in one module; twelve more across
        // the crate were reachable the same way.

        // 5 minutes. `Retry-After` is a number the SERVER chooses, so without this a
        // single header parks a run - and its budget's wall clock - for as long as the
        // server likes.
        assert_eq!(MAX_RETRY_AFTER, Duration::from_secs(300));
    }
    use std::sync::atomic::{AtomicU32, Ordering};

    /// An adapter that streams in four chunks and advertises two native functions,
    /// everything a decorator has to carry through and, before this, did not.
    struct Rich;
    #[async_trait]
    impl Provider for Rich {
        fn id(&self) -> &str {
            "rich"
        }
        async fn chat(
            &self,
            _params: &ChatParams,
            _messages: &[Message],
        ) -> Result<ChatReply, ProviderError> {
            Ok(ChatReply::new("hello world"))
        }
        async fn chat_streamed(
            &self,
            _params: &ChatParams,
            _messages: &[Message],
            on_delta: &mut (dyn for<'a> FnMut(&'a str) + Send),
        ) -> Result<ChatReply, ProviderError> {
            for chunk in ["hel", "lo ", "wor", "ld"] {
                on_delta(chunk);
            }
            Ok(ChatReply::new("hello world"))
        }
        fn native_tool_names(&self) -> Vec<String> {
            vec!["lookup".to_string(), "conclude".to_string()]
        }
    }

    /// Drive `provider` and report `(chunks, advertised names)`.
    async fn through(provider: &dyn Provider) -> (usize, Vec<String>) {
        let mut chunks = 0usize;
        {
            let mut sink = |_: &str| chunks += 1;
            provider
                .chat_streamed(&ChatParams::new("m"), &[], &mut sink)
                .await
                .expect("streams");
        }
        (chunks, provider.native_tool_names())
    }

    #[tokio::test]
    async fn every_decorator_carries_streaming_and_the_native_toolset_through() {
        // `Provider` has defaulted methods so an external implementation still compiles.
        // That is also what makes a DECORATOR that forgets one compile - and both of these
        // were forgotten by all four.
        //
        // Streaming: the default `chat_streamed` calls `self.chat`, so wrapping an adapter
        // in retry (which every real deployment does) silently turned every streamed run
        // into a non-streamed one delivering its whole answer in a single chunk at the end.
        //
        // Native tools: the default returns empty, and `AgenticBuilder::run` refuses a
        // native-mode run whose provider advertises nothing - so wrapping a correctly wired
        // native adapter in ANY decorator made the run fail before its first model call.
        use crate::provider::cache::{CachedProvider, InMemoryCache};
        use crate::provider::fallback::FallbackProvider;
        use crate::provider::rate_limit::RateLimitedProvider;

        let expected: Vec<String> = vec!["lookup".to_string(), "conclude".to_string()];

        // The bare adapter, so the assertions below are measured against something real.
        assert_eq!(through(&Rich).await, (4, expected.clone()));

        let retried = RetryProvider::new(Rich);
        assert_eq!(
            through(&retried).await,
            (4, expected.clone()),
            "retry must carry both through"
        );

        let cached = CachedProvider::new(Rich, std::sync::Arc::new(InMemoryCache::new(8)));
        assert_eq!(
            through(&cached).await,
            (4, expected.clone()),
            "a cache MISS streams through untouched"
        );
        assert_eq!(
            through(&cached).await,
            (1, expected.clone()),
            "and a HIT delivers the whole reply as one delta - the call never happened, so \
             there are no real chunk boundaries to reproduce and inventing some would fake a \
             latency profile the run did not have"
        );

        let limited = RateLimitedProvider::new(Rich, Duration::from_millis(0));
        assert_eq!(
            through(&limited).await,
            (4, expected.clone()),
            "rate limiting must not cost streaming"
        );

        let chained = FallbackProvider::new(vec![std::sync::Arc::new(Rich)]);
        assert_eq!(
            through(&chained).await,
            (4, expected),
            "nor must a fallback chain"
        );
    }

    #[tokio::test]
    async fn a_stream_is_not_retried_once_the_caller_has_seen_anything() {
        // The rule that makes streamed retry safe at all. A stream that fails after
        // delivering "The host is " cannot be retried: the second attempt starts from the
        // beginning and the caller's sink - a terminal, a websocket - renders
        // "The host is The host is benign". Those bytes cannot be un-sent.
        struct DiesMidStream;
        #[async_trait]
        impl Provider for DiesMidStream {
            async fn chat(
                &self,
                _params: &ChatParams,
                _messages: &[Message],
            ) -> Result<ChatReply, ProviderError> {
                Err(ProviderError::Transport("down".into()))
            }
            async fn chat_streamed(
                &self,
                _params: &ChatParams,
                _messages: &[Message],
                on_delta: &mut (dyn for<'a> FnMut(&'a str) + Send),
            ) -> Result<ChatReply, ProviderError> {
                on_delta("The host is ");
                Err(ProviderError::Transport("connection reset".into()))
            }
        }

        let mut seen = String::new();
        {
            let mut sink = |delta: &str| seen.push_str(delta);
            let outcome = RetryProvider::new(DiesMidStream)
                .with_max_retries(5)
                .with_base_delay(Duration::from_millis(0))
                .chat_streamed(&ChatParams::new("m"), &[], &mut sink)
                .await;
            assert!(outcome.is_err(), "the failure is honest, not retried away");
        }
        assert_eq!(
            seen, "The host is ",
            "emitted exactly once: five retries would have rendered it six times"
        );

        // A failure BEFORE any delta is indistinguishable from a failed `chat`, and still
        // retries - the guard is the emission, not streaming itself.
        struct DiesFirst(std::sync::atomic::AtomicU32);
        #[async_trait]
        impl Provider for DiesFirst {
            async fn chat(
                &self,
                _params: &ChatParams,
                _messages: &[Message],
            ) -> Result<ChatReply, ProviderError> {
                unreachable!("the streamed path is under test")
            }
            async fn chat_streamed(
                &self,
                _params: &ChatParams,
                _messages: &[Message],
                on_delta: &mut (dyn for<'a> FnMut(&'a str) + Send),
            ) -> Result<ChatReply, ProviderError> {
                if self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                    return Err(ProviderError::Transport("first attempt down".into()));
                }
                on_delta("recovered");
                Ok(ChatReply::new("recovered"))
            }
        }

        let mut seen = String::new();
        {
            let mut sink = |delta: &str| seen.push_str(delta);
            RetryProvider::new(DiesFirst(std::sync::atomic::AtomicU32::new(0)))
                .with_base_delay(Duration::from_millis(0))
                .chat_streamed(&ChatParams::new("m"), &[], &mut sink)
                .await
                .expect("the second attempt succeeds");
        }
        assert_eq!(seen, "recovered");
    }

    #[test]
    fn two_retry_providers_do_not_back_off_in_lockstep() {
        // The jitter existed to break a thundering herd, and a herd is made of REPLICAS, not
        // of calls inside one process. The seed was a fixed constant, so every instance in
        // every process produced the same sequence: ten workers that start together, take the
        // same rate limit and each build a `RetryProvider` drew the same first fraction,
        // waited the same time, and came back at the same instant.
        //
        // Inside one process the shared seed advances on every draw, so two concurrent
        // retries always did get different delays, which is exactly why this looked fine and
        // why the tests that existed could not see it. What distinguishes the two designs is
        // whether two SEPARATE providers start from the same place.
        let first: Vec<f64> = {
            let provider = RetryProvider::new(AlwaysMalformed);
            (0..4).map(|_| provider.jitter_fraction()).collect()
        };
        let second: Vec<f64> = {
            let provider = RetryProvider::new(AlwaysMalformed);
            (0..4).map(|_| provider.jitter_fraction()).collect()
        };
        assert_ne!(
            first, second,
            "two providers drew the same sequence, so every replica of a service backs off \
             identically and retries in lockstep, which is the herd this jitter is for"
        );

        // And the sequence is still a usable fraction: in `[0, 1)`, and not one repeated
        // value. A seed of zero is an xorshift fixed point and would satisfy the assertion
        // above by accident while handing every retry the same delay forever.
        for value in first.iter().chain(second.iter()) {
            assert!(
                (0.0..1.0).contains(value),
                "the jitter contract is a fraction in [0, 1): {value}"
            );
        }
        let distinct: std::collections::BTreeSet<u64> = first.iter().map(|v| v.to_bits()).collect();
        assert!(
            distinct.len() > 1,
            "one provider drew the same fraction every time, so the seed is a fixed point: \
             {first:?}"
        );
    }

    #[test]
    fn an_absurd_base_or_jitter_backs_off_instead_of_panicking() {
        // `backoff_delay` is public and runs on the FAILURE path, where `base` is whatever a
        // consumer configured. Two panics lived here: `Duration * u32` overflows on a large
        // base, and `mul_f64` panics on a non-finite factor, which `clamp` does not stop,
        // because `f64::NAN.clamp(0.0, 1.0)` is NaN.
        //
        // A retry decorator that crashes while handling an error turns a retryable fault
        // into a dead process, which is strictly worse than waiting too long.
        for base in [
            Duration::from_secs(1),
            Duration::from_secs(u64::MAX / 4),
            Duration::MAX,
        ] {
            for attempt in [0u32, 4, 99] {
                for jitter in [0.0, 0.5, 1.0, f64::NAN, f64::INFINITY, -1.0] {
                    let delay = backoff_delay(base, attempt, jitter);
                    assert!(delay <= Duration::MAX);
                }
            }
        }

        // The ordinary curve is unchanged: half fixed, half jittered, capped at attempt 4.
        let base = Duration::from_secs(1);
        assert_eq!(backoff_delay(base, 0, 0.5), Duration::from_millis(750));
        assert_eq!(backoff_delay(base, 4, 0.5), Duration::from_secs(12));
        assert_eq!(
            backoff_delay(base, 4, 0.5),
            backoff_delay(base, 99, 0.5),
            "the exponent is capped, so a long retry loop cannot grow without bound"
        );
    }

    #[test]
    fn the_retry_policy_is_narrower_than_the_classifier_and_the_gap_is_deliberate() {
        // The crate has TWO public `is_retryable_status` functions with different answers,
        // and `RetryProvider` resolves to this one. That divergence was accidental and
        // undocumented: `ProviderError::is_retryable()` reported 504 as retryable while the
        // retry layer would not spend an attempt on it. 504 is now in the list, and the
        // remaining gap is pinned here so it stays a reviewed decision rather than drift.
        for status in RETRYABLE_STATUSES {
            assert!(is_retryable_status(status), "{status} is the retry policy");
            assert!(
                crate::provider::is_retryable_status(status),
                "{status}: anything worth retrying must also classify as retryable - the                  spending policy can never be BROADER than the classifier"
            );
        }

        // The deliberate gap: classified retryable, not worth an attempt. 501/505 answer
        // identically forever; a blind repeat cannot resolve a 409 conflict.
        for status in [409, 501, 505] {
            assert!(
                crate::provider::is_retryable_status(status),
                "{status} classifies as retryable"
            );
            assert!(
                !is_retryable_status(status),
                "{status} must not consume a retry attempt"
            );
        }

        // And 504 specifically, the one that was simply missing.
        assert!(is_retryable_status(504), "a gateway timeout is transient");
    }

    /// Fails with a retryable status N times, then serves.
    struct FlakyThenServe {
        failures: AtomicU32,
    }

    #[async_trait]
    impl Provider for FlakyThenServe {
        async fn chat(
            &self,
            _params: &ChatParams,
            _messages: &[Message],
        ) -> Result<ChatReply, ProviderError> {
            let remaining = self.failures.load(Ordering::SeqCst);
            if remaining > 0 {
                self.failures.store(remaining - 1, Ordering::SeqCst);
                return Err(ProviderError::Status {
                    status: 429,
                    body: "rate limited".into(),
                });
            }
            Ok(ChatReply::new("served").with_usage(1, 1))
        }
    }

    struct AlwaysMalformed;
    #[async_trait]
    impl Provider for AlwaysMalformed {
        async fn chat(
            &self,
            _params: &ChatParams,
            _messages: &[Message],
        ) -> Result<ChatReply, ProviderError> {
            Err(ProviderError::Malformed)
        }
    }

    #[tokio::test]
    async fn retryable_failures_retry_then_serve() {
        let provider = RetryProvider::new(FlakyThenServe {
            failures: AtomicU32::new(2),
        })
        .with_base_delay(Duration::from_millis(1));
        let reply = provider
            .chat(&ChatParams::new("m"), &[Message::user("hi")])
            .await
            .unwrap();
        assert_eq!(reply.content, "served");
    }

    #[tokio::test]
    async fn non_retryable_failures_surface_immediately() {
        let provider =
            RetryProvider::new(AlwaysMalformed).with_base_delay(Duration::from_millis(1));
        let error = provider
            .chat(&ChatParams::new("m"), &[Message::user("hi")])
            .await
            .unwrap_err();
        assert!(matches!(error, ProviderError::Malformed));
    }

    /// Rate-limits once (with a short `Retry-After`), then serves.
    struct RateLimitedThenServe {
        failures: AtomicU32,
    }
    #[async_trait]
    impl Provider for RateLimitedThenServe {
        async fn chat(
            &self,
            _params: &ChatParams,
            _messages: &[Message],
        ) -> Result<ChatReply, ProviderError> {
            let remaining = self.failures.load(Ordering::SeqCst);
            if remaining > 0 {
                self.failures.store(remaining - 1, Ordering::SeqCst);
                return Err(ProviderError::RateLimited {
                    retry_after: Some(Duration::from_millis(1)),
                    body: "slow down".into(),
                });
            }
            Ok(ChatReply::new("served").with_usage(1, 1))
        }
    }

    #[tokio::test]
    async fn rate_limited_is_retried_honoring_retry_after() {
        let provider = RetryProvider::new(RateLimitedThenServe {
            failures: AtomicU32::new(1),
        })
        .with_base_delay(Duration::from_millis(1));
        let reply = provider
            .chat(&ChatParams::new("m"), &[Message::user("hi")])
            .await
            .unwrap();
        assert_eq!(reply.content, "served");
    }

    /// Fails every time with a DISTINCT transport error, counting the attempts it was given
    /// and advertising a catalogue.
    struct AlwaysTransportFails(AtomicU32);
    #[async_trait]
    impl Provider for AlwaysTransportFails {
        fn id(&self) -> &str {
            "inner-transport"
        }

        async fn chat(
            &self,
            _params: &ChatParams,
            _messages: &[Message],
        ) -> Result<ChatReply, ProviderError> {
            let attempt = self.0.fetch_add(1, Ordering::SeqCst) + 1;
            Err(ProviderError::Transport(format!(
                "attempt {attempt} refused"
            )))
        }

        async fn list_models(&self) -> Result<Vec<String>, ProviderError> {
            Ok(vec!["m-a".into()])
        }
    }

    /// The budget is a hard stop, and it is a budget of RETRIES, not of calls: a permanently
    /// down endpoint costs exactly `1 + max_retries` attempts and no more. What surfaces is
    /// the LAST failure, the first one is stale by the time the run gives up, and the last
    /// is the one an operator reads as the current state of the endpoint.
    #[tokio::test]
    async fn retries_stop_at_the_configured_budget_and_the_last_error_surfaces() {
        let provider = RetryProvider::new(AlwaysTransportFails(AtomicU32::new(0)))
            .with_max_retries(2)
            .with_base_delay(Duration::from_millis(1));

        let error = provider
            .chat(&ChatParams::new("m"), &[Message::user("hi")])
            .await
            .unwrap_err();
        let ProviderError::Transport(message) = &error else {
            panic!("expected the inner transport error to surface, got {error:?}");
        };
        assert_eq!(message, "attempt 3 refused", "the FIRST error surfaced");
        assert_eq!(
            provider.inner.0.load(Ordering::SeqCst),
            3,
            "one initial call plus exactly two retries"
        );

        // A zero budget is one attempt with no backoff at all, not "retry forever" and not
        // "never call".
        let once = RetryProvider::new(AlwaysTransportFails(AtomicU32::new(0))).with_max_retries(0);
        assert!(
            once.chat(&ChatParams::new("m"), &[Message::user("hi")])
                .await
                .is_err()
        );
        assert_eq!(once.inner.0.load(Ordering::SeqCst), 1);
    }

    /// A decorator is not a transport. If `id()` answered "retry", a run that succeeded on
    /// its third attempt would be recorded against the wrapper rather than the endpoint that
    /// finally served it.
    #[tokio::test]
    async fn the_retry_decorator_reports_the_inner_adapter_id_and_catalogue() {
        let provider = RetryProvider::new(AlwaysTransportFails(AtomicU32::new(0)))
            .with_max_retries(5)
            .with_base_delay(Duration::from_millis(7));
        assert_eq!(provider.id(), "inner-transport");

        // A catalogue lookup passes straight through. It must not spend the chat budget.
        assert_eq!(provider.list_models().await.unwrap(), ["m-a"]);
        assert_eq!(provider.inner.0.load(Ordering::SeqCst), 0);

        // The Debug rendering carries the two numbers that explain a slow run.
        let rendered = format!("{provider:?}");
        assert!(
            rendered.starts_with("RetryProvider"),
            "rendered: {rendered}"
        );
        assert!(rendered.contains("max_retries: 5"), "rendered: {rendered}");
        assert!(rendered.contains("7ms"), "rendered: {rendered}");
    }
}
