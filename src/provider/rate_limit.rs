//! Request spacing: a minimum interval between chat calls, over any provider.
//!
//! The polite way to run against rate-limited or fragile endpoints (and the neighborly
//! way to share a local model). Callers serialize on the spacing gate, call *starts*
//! are spaced; concurrent callers queue in arrival order behind the async mutex.

use std::time::Duration;

use async_trait::async_trait;
use tokio::time::Instant;

use super::{ChatParams, ChatReply, Provider, ProviderError};
use crate::message::Message;

/// A minimum-interval spacing wrapper over any provider.
///
/// # Examples
///
/// ```
/// use std::time::Duration;
///
/// use polarstrike_agentic::provider::known;
/// use polarstrike_agentic::provider::rate_limit::RateLimitedProvider;
///
/// // At most one call every 250 ms through this provider, however many runs share it.
/// let provider = RateLimitedProvider::new(known::ollama(), Duration::from_millis(250));
/// ```
pub struct RateLimitedProvider<P> {
    inner: P,
    min_interval: Duration,
    last_start: tokio::sync::Mutex<Option<Instant>>,
}

impl<P> std::fmt::Debug for RateLimitedProvider<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RateLimitedProvider")
            .field("min_interval", &self.min_interval)
            .finish_non_exhaustive()
    }
}

impl<P: Provider> RateLimitedProvider<P> {
    /// Wrap `inner` so successive chat calls start at least `min_interval` apart.
    pub fn new(inner: P, min_interval: Duration) -> Self {
        Self {
            inner,
            min_interval,
            last_start: tokio::sync::Mutex::new(None),
        }
    }
}

impl<P: Provider> RateLimitedProvider<P> {
    /// Wait out the minimum interval since the last round started, then claim this slot.
    ///
    /// One body for both entry points, so the plain and streamed paths can never drift into
    /// pacing differently, the streamed one was, until recently, not pacing at all, because
    /// it did not exist and the trait default routed it through `chat`.
    async fn pace(&self) {
        // Hold the gate through the wait so concurrent callers space out in turn; release it
        // before the actual call so requests may still overlap.
        let mut last = self.last_start.lock().await;
        if let Some(previous) = *last {
            let earliest = previous + self.min_interval;
            let now = Instant::now();
            if earliest > now {
                tokio::time::sleep(earliest - now).await;
            }
        }
        *last = Some(Instant::now());
    }
}

#[async_trait]
impl<P: Provider> Provider for RateLimitedProvider<P> {
    fn id(&self) -> &str {
        // A decorator is not a transport: report the adapter that actually serves.
        self.inner.id()
    }

    async fn chat(
        &self,
        params: &ChatParams,
        messages: &[Message],
    ) -> Result<ChatReply, ProviderError> {
        self.pace().await;
        self.inner.chat(params, messages).await
    }

    async fn chat_streamed(
        &self,
        params: &ChatParams,
        messages: &[Message],
        on_delta: &mut (dyn for<'a> FnMut(&'a str) + Send),
    ) -> Result<ChatReply, ProviderError> {
        // The same permit as `chat`: a streamed round is a round. Without this override the
        // trait default fired, which calls `self.chat`, so the limiter still worked but
        // streaming was silently lost.
        self.pace().await;
        self.inner.chat_streamed(params, messages, on_delta).await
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

    struct Instant0;
    #[async_trait]
    impl Provider for Instant0 {
        async fn chat(
            &self,
            _params: &ChatParams,
            _messages: &[Message],
        ) -> Result<ChatReply, ProviderError> {
            Ok(ChatReply::new("ok").with_usage(0, 0))
        }
    }

    #[tokio::test]
    async fn consecutive_calls_are_spaced_by_the_minimum_interval() {
        let provider = RateLimitedProvider::new(Instant0, Duration::from_millis(40));
        let params = ChatParams::new("m");
        let messages = [Message::user("hi")];

        let started = std::time::Instant::now();
        provider.chat(&params, &messages).await.unwrap();
        provider.chat(&params, &messages).await.unwrap();
        provider.chat(&params, &messages).await.unwrap();
        // Three calls: at least two full intervals of spacing.
        assert!(started.elapsed() >= Duration::from_millis(80));
    }

    /// An inner adapter that reports a real transport id and a catalogue, the two things a
    /// decorator must pass through rather than answer for itself.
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
            Ok(ChatReply::new("ok").with_usage(0, 0))
        }

        async fn list_models(&self) -> Result<Vec<String>, ProviderError> {
            Ok(vec!["m-a".into(), "m-b".into()])
        }
    }

    /// A decorator is not a transport. If `id()` answered "rate_limit", every run behind a
    /// spacing gate would be recorded against the wrapper instead of the endpoint that
    /// served it.
    #[tokio::test]
    async fn the_spacing_decorator_reports_the_inner_adapter_id_and_catalogue() {
        let provider = RateLimitedProvider::new(Inner, Duration::from_secs(30));
        assert_eq!(provider.id(), "inner-transport");

        // A catalogue lookup is not a completion: it passes straight through and must not
        // consume the spacing gate, or listing models would delay the next real call by a
        // full interval for no reason.
        assert_eq!(provider.list_models().await.unwrap(), ["m-a", "m-b"]);
        assert_eq!(provider.list_models().await.unwrap(), ["m-a", "m-b"]);
        assert!(
            provider.last_start.lock().await.is_none(),
            "a catalogue lookup must not arm the spacing gate"
        );
    }

    /// The gate spaces call STARTS, so there is nothing to space before the first one.
    /// Waiting up front would add a full interval of latency to every run for nothing.
    #[tokio::test]
    async fn the_first_call_is_not_delayed_by_the_spacing_gate() {
        let interval = Duration::from_secs(30);
        let provider = RateLimitedProvider::new(Instant0, interval);
        let started = std::time::Instant::now();
        provider
            .chat(&ChatParams::new("m"), &[Message::user("hi")])
            .await
            .unwrap();
        // Bounded by a FRACTION OF THE INTERVAL, not by an absolute wall-clock figure. The
        // property is "this call did not pay the gate", and half an interval proves it as
        // exactly as one second does, while an absolute bound is a latent flake by
        // construction, since a loaded machine can stall past any constant without the code
        // under test doing anything wrong. This was the only assertion of that shape in the
        // crate.
        assert!(
            started.elapsed() < interval / 2,
            "the first call paid the interval up front: {:?}",
            started.elapsed()
        );
        // ...and the gate is armed for the next one.
        assert!(provider.last_start.lock().await.is_some());
    }

    /// The Debug rendering carries the one number an operator needs when a run looks slower
    /// than the endpoint should be, without recursing into the wrapped adapter.
    #[test]
    fn the_debug_rendering_names_the_configured_interval() {
        let rendered = format!(
            "{:?}",
            RateLimitedProvider::new(Instant0, Duration::from_millis(40))
        );
        assert!(
            rendered.starts_with("RateLimitedProvider"),
            "rendered: {rendered}"
        );
        assert!(rendered.contains("40ms"), "rendered: {rendered}");
    }
}
